use super::{Arc, Duration, StatusCode, Token, spawn_blocking, token::Credentials};
use std::collections::VecDeque;
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex, OwnedMutexGuard, Semaphore};
use tokio::time::{Instant, timeout_at};

#[cfg(test)]
mod tests;

const TTL: Duration = Duration::from_secs(30);
const WINDOW: Duration = Duration::from_secs(60);
const AUTH_WAIT: Duration = Duration::from_secs(5);
const MAX_WAITERS: usize = 32;
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

pub(super) struct Auth {
    cache: Arc<Mutex<Cache>>,
    waiters: Semaphore,
}

struct Cache {
    token: Token,
    credentials: Option<Credentials>,
    last_good_bearer: String,
    loaded: Instant,
    failures: VecDeque<Instant>,
    accepted: VecDeque<Instant>,
}

fn full(times: &mut VecDeque<Instant>, limit: usize) -> bool {
    while times.front().is_some_and(|at| at.elapsed() >= WINDOW) {
        times.pop_front();
    }
    times.len() >= limit
}

impl Cache {
    fn replace(&mut self, new: Credentials) {
        if !bool::from(
            self.last_good_bearer
                .as_bytes()
                .ct_eq(new.bearer.as_bytes()),
        ) {
            self.last_good_bearer.clone_from(&new.bearer);
            self.accepted.clear();
        }
        self.credentials = Some(new);
    }

    fn reject(&mut self, status: StatusCode) -> StatusCode {
        if full(&mut self.failures, 30) {
            return StatusCode::TOO_MANY_REQUESTS;
        }
        self.failures.push_back(Instant::now());
        status
    }
}

impl Auth {
    pub async fn new(token: Token) -> anyhow::Result<Self> {
        let loaded = Instant::now();
        let (token, credentials) = timeout_at(
            loaded + AUTH_WAIT,
            spawn_blocking(move || token.credentials().map(|v| (token, v))),
        )
        .await???;
        Ok(Self {
            cache: Arc::new(Mutex::new(Cache {
                token,
                last_good_bearer: credentials.bearer.clone(),
                credentials: Some(credentials),
                loaded,
                failures: VecDeque::new(),
                accepted: VecDeque::new(),
            })),
            waiters: Semaphore::new(MAX_WAITERS),
        })
    }

    async fn cache(&self, deadline: Instant) -> Result<OwnedMutexGuard<Cache>, StatusCode> {
        let mut cache = match self.cache.clone().try_lock_owned() {
            Ok(cache) => cache,
            Err(_) => {
                // Covers only the wait for the lock, not a refresh this caller then starts.
                let _slot = self.waiters.try_acquire().map_err(|_| UNAVAILABLE)?;
                timeout_at(deadline, self.cache.clone().lock_owned())
                    .await
                    .map_err(|_| UNAVAILABLE)?
            }
        };
        if cache.loaded.elapsed() >= TTL {
            // The blocking job owns the lock even if its HTTP client disconnects.
            let loaded = Instant::now();
            cache = timeout_at(
                deadline,
                spawn_blocking(move || {
                    // A failed read also spends this TTL's lookup. Drop the stale credentials first,
                    // so that not even a panicking read can leave them behind.
                    cache.loaded = loaded;
                    cache.credentials = None;
                    let credentials = cache.token.credentials().map_err(|_| UNAVAILABLE)?;
                    cache.replace(credentials);
                    Ok::<_, StatusCode>(cache)
                }),
            )
            .await
            .map_err(|_| UNAVAILABLE)?
            .map_err(|_| UNAVAILABLE)??;
        }
        if cache.loaded.elapsed() >= TTL {
            return Err(UNAVAILABLE);
        }
        Ok(cache)
    }

    pub async fn bearer(&self, candidate: Option<&str>) -> Result<(), StatusCode> {
        let mut cache = self.cache(Instant::now() + AUTH_WAIT).await?;
        let credentials = cache.credentials.as_ref().ok_or(UNAVAILABLE)?;
        if !candidate.is_some_and(|v| bool::from(credentials.bearer.as_bytes().ct_eq(v.as_bytes())))
        {
            return Err(cache.reject(StatusCode::UNAUTHORIZED));
        }
        if full(&mut cache.accepted, 120) {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        cache.accepted.push_back(Instant::now());
        Ok(())
    }

    pub async fn bootstrap(&self, code: Option<&str>) -> Result<String, StatusCode> {
        let deadline = Instant::now() + AUTH_WAIT;
        let mut cache = self.cache(deadline).await?;
        let credentials = cache.credentials.as_mut().ok_or(UNAVAILABLE)?;
        let Some(code) = code.filter(|candidate| {
            credentials
                .bootstrap
                .as_ref()
                .is_some_and(|record| record.matches(candidate))
        }) else {
            return Err(cache.reject(StatusCode::NOT_FOUND));
        };
        // Even a stale match gets only one locked recheck per refresh.
        credentials.bootstrap = None;
        let code = code.to_owned();
        timeout_at(
            deadline,
            spawn_blocking(move || match cache.token.consume(&code) {
                Ok(Some(value)) => {
                    cache.replace(Credentials {
                        bearer: value.clone(),
                        bootstrap: None,
                    });
                    Ok(value)
                }
                Ok(None) => Err(cache.reject(StatusCode::NOT_FOUND)),
                Err(_) => Err(UNAVAILABLE),
            }),
        )
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?
    }
}

#[tokio::test(start_paused = true)]
async fn authenticated_request_limit_expires_after_one_window() {
    use nunchi_providers::keychain::MemoryStore;
    let store = Arc::new(MemoryStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let value = issuer.issue(false, false).unwrap();
    let auth = Auth::new(Token::new("alpha".into(), store).unwrap())
        .await
        .unwrap();
    for _ in 0..120 {
        auth.bearer(Some(&value)).await.unwrap()
    }
    assert_eq!(
        auth.bearer(Some(&value)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(
        auth.bearer(Some(&value)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    auth.bearer(Some(&value)).await.unwrap();
}
