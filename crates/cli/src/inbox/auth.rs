use super::{Arc, Duration, StatusCode, Token, spawn_blocking};
use std::collections::VecDeque;
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use tokio::time::Instant;

#[cfg(test)]
mod tests;

const TTL: Duration = Duration::from_secs(30);
const WINDOW: Duration = Duration::from_secs(60);
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

pub(super) struct Auth(Arc<Mutex<Cache>>);

struct Cache {
    token: Token,
    value: String,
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
    fn replace(&mut self, value: String, loaded: Instant) {
        if !bool::from(self.value.as_bytes().ct_eq(value.as_bytes())) {
            self.accepted.clear();
        }
        self.value = value;
        self.loaded = loaded;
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
        let (token, value) = spawn_blocking(move || token.load().map(|v| (token, v))).await??;
        Ok(Self(Arc::new(Mutex::new(Cache {
            token,
            value,
            loaded,
            failures: VecDeque::new(),
            accepted: VecDeque::new(),
        }))))
    }

    pub async fn bearer(&self, candidate: Option<&str>) -> Result<(), StatusCode> {
        let mut cache = self.0.clone().lock_owned().await;
        let Some(candidate) = candidate.filter(|v| v.len() == 43) else {
            return Err(cache.reject(StatusCode::UNAUTHORIZED));
        };
        if cache.loaded.elapsed() >= TTL && !full(&mut cache.failures, 30) {
            // The blocking job owns the lock even if its HTTP client disconnects.
            let loaded = Instant::now();
            cache = spawn_blocking(move || {
                let value = cache.token.load().map_err(|_| cache.reject(UNAVAILABLE))?;
                cache.replace(value, loaded);
                Ok::<_, StatusCode>(cache)
            })
            .await
            .map_err(|_| UNAVAILABLE)??;
        }
        if !bool::from(cache.value.as_bytes().ct_eq(candidate.as_bytes())) {
            return Err(cache.reject(StatusCode::UNAUTHORIZED));
        }
        if full(&mut cache.accepted, 120) {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        cache.accepted.push_back(Instant::now());
        Ok(())
    }

    pub async fn bootstrap(&self, code: Option<&str>) -> Result<String, StatusCode> {
        let mut cache = self.0.clone().lock_owned().await;
        if full(&mut cache.failures, 30) {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let Some(code) = code.filter(|v| v.len() == 43).map(str::to_owned) else {
            return Err(cache.reject(StatusCode::NOT_FOUND));
        };
        let loaded = Instant::now();
        spawn_blocking(move || match cache.token.consume(&code) {
            Ok(Some(value)) => {
                cache.replace(value.clone(), loaded);
                Ok(value)
            }
            Ok(None) => Err(cache.reject(StatusCode::NOT_FOUND)),
            Err(_) => Err(cache.reject(UNAVAILABLE)),
        })
        .await
        .map_err(|_| UNAVAILABLE)?
    }
}

#[tokio::test(start_paused = true)]
async fn sliding_limits_expire_and_failed_bootstraps_gate_keychain_refresh() {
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
    tokio::time::advance(Duration::from_secs(60)).await;
    auth.bearer(Some(&value)).await.unwrap();
    let new = issuer.issue(true, false).unwrap();
    let path = issuer.issue(false, true).unwrap();
    let code = path.strip_prefix("/v1/bootstrap/").unwrap();
    for _ in 0..30 {
        assert!(matches!(
            auth.bootstrap(Some(&value)).await,
            Err(StatusCode::NOT_FOUND)
        ))
    }
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
    assert_eq!(
        auth.bearer(Some(&new)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    );
    assert!(matches!(
        auth.bootstrap(Some(code)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    ));
    tokio::time::advance(Duration::from_secs(30)).await;
    auth.bearer(Some(&new)).await.unwrap();
    assert_eq!(
        auth.bearer(Some(&value)).await,
        Err(StatusCode::UNAUTHORIZED)
    );
    assert!(auth.bootstrap(Some(code)).await.unwrap() == new);
}
