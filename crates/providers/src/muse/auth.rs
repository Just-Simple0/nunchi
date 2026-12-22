//! Ported from oheasy `rust/src/muse/auth.rs` and `rust/src/cookies.rs`
//! (`parse_pasted`) at 4017930. MIT License, Copyright (c) 2026 fivetaku.
//! See THIRD_PARTY_NOTICES.md.

use std::error::Error as _;
use std::time::Duration;

use nunchi_core::provider::EventSink;
use reqwest::{Client, Method, RequestBuilder, Url};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use tokio_rustls::rustls;
use tracing::instrument::WithSubscriber;

use super::{MuseError, refusal};

pub const BASE: &str = "https://muse.ai";
pub const DEFAULT_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/153.0.0.0 Safari/537.36";

pub fn clean_cookie(raw: &str) -> Result<String, MuseError> {
    if raw.contains(['\r', '\n', '\0']) {
        return Err(MuseError::new("bad_input", "expected one Cookie line"));
    }
    let raw = raw.trim();
    let line = raw
        .split_once(':')
        .filter(|(k, _)| k.eq_ignore_ascii_case("cookie"))
        .map_or(raw, |(_, v)| v);
    let mut values = line.split(';').filter_map(|part| {
        let (key, value) = part.split_once('=')?;
        (key.trim() == "hatch_sess").then(|| value.trim())
    });
    let value = values
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(MuseError::login)?;
    if values.next().is_some() || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(MuseError::new("bad_input", "invalid session cookie"));
    }
    Ok(format!("hatch_sess={value}"))
}

pub struct Auth {
    client: Client,
    base: Url,
    cookie: String,
    pub user_agent: String,
}

pub struct Access {
    token: String,
    pub vm: String,
    name: String,
}

impl Auth {
    pub fn new(base: &Url, cookie: &str, user_agent: &str) -> Result<Self, MuseError> {
        if user_agent.trim().is_empty() || user_agent.chars().any(char::is_control) {
            return Err(MuseError::new("bad_input", "invalid user agent"));
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .pool_max_idle_per_host(1)
            .build()
            .map_err(network)?;
        Ok(Self {
            client,
            base: base.clone(),
            cookie: clean_cookie(cookie)?,
            user_agent: user_agent.into(),
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let mut url = self.base.clone();
        url.set_path(path);
        self.client
            .request(method, url)
            .header("User-Agent", &self.user_agent)
            .header("Origin", BASE)
            .header("Referer", "https://muse.ai/")
            .header("Sec-Fetch-Site", "same-origin")
            .header("Sec-Fetch-Mode", "cors")
            .header("Sec-Fetch-Dest", "empty")
            .header("Accept", "application/json")
            .header("Cookie", &self.cookie)
    }

    pub async fn validate(&self, sink: Option<&EventSink>) -> Result<Access, MuseError> {
        let check = self
            .request(Method::POST, "/api/auth/check")
            .header("Content-Type", "application/json")
            .body("");
        let response = send(check, sink).await?;
        let token = field(&response, "access_token").ok_or_else(MuseError::login)?;
        let session = timeout(Duration::from_secs(40), async {
            loop {
                let request = self.request(Method::GET, "/api/session").bearer_auth(token);
                match send(request, sink).await {
                    Ok(v) if field(&v, "vm_id").is_some() => return Ok(v),
                    Ok(_) => {}
                    Err(e) if e.kind == "vm_unavailable" => {}
                    Err(e) => return Err(e),
                }
                sleep(Duration::from_secs(3)).await;
            }
        })
        .await
        .map_err(|_| unavailable())??;
        let vm = field(&session, "vm_id")
            .filter(|id| valid_id(id) && !id.contains(token) && !id.contains(self.cookie_value()))
            .ok_or_else(|| MuseError::new("protocol", "invalid VM id"))?;
        let name = field(&session, "vm_name")
            .or_else(|| field(&session, "vmName"))
            .filter(|id| valid_id(id))
            .unwrap_or(vm);
        Ok(Access {
            token: token.into(),
            vm: vm.into(),
            name: name.into(),
        })
    }

    pub async fn hatch(
        &self,
        access: &Access,
        sink: Option<&EventSink>,
    ) -> Result<String, MuseError> {
        let request = self.request(Method::POST,"/api/hatch/token").bearer_auth(&access.token)
            .json(&json!({"vmAddress":format!("wss://{}.metaaivm.com/",access.vm),"vmName":access.name}));
        let response = send(request, sink).await?;
        let hatch = field(&response, "token")
            .ok_or_else(|| MuseError::new("protocol", "missing hatch token"))?;
        if access.vm.contains(hatch) {
            return Err(MuseError::new("protocol", "invalid VM id"));
        }
        Ok(hatch.to_owned())
    }

    pub async fn wake(&self, access: &Access, sink: &EventSink) -> Result<(), MuseError> {
        let request = self
            .request(Method::POST, "/api/hatch/vm/wake")
            .bearer_auth(&access.token)
            .json(&json!({"vm_id":access.vm,"retry_count":0}));
        send(request, Some(sink)).await.map(|_| ())
    }

    pub(super) fn credentials<'a>(&'a self, access: &'a Access) -> [&'a str; 2] {
        [&access.token, self.cookie_value()]
    }

    fn cookie_value(&self) -> &str {
        self.cookie
            .strip_prefix("hatch_sess=")
            .unwrap_or(&self.cookie)
    }
}

fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn field<'a>(json: &'a Value, key: &str) -> Option<&'a str> {
    json.get(key)?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn network(err: reqwest::Error) -> MuseError {
    let mut cause = err.source();
    while let Some(error) = cause {
        if matches!(
            error.downcast_ref::<rustls::Error>(),
            Some(rustls::Error::InvalidCertificate(_))
        ) || error.to_string().contains("invalid peer certificate")
        {
            return MuseError::new("tls_cert", "untrusted certificate");
        }
        cause = error.source();
    }
    MuseError::new("network", "HTTP request failed")
}

fn unavailable() -> MuseError {
    MuseError::new("vm_unavailable", "VM not ready")
}

async fn send(request: RequestBuilder, sink: Option<&EventSink>) -> Result<Value, MuseError> {
    if let Some(sink) = sink {
        super::session::check_route(sink).await?;
    }
    let mut response = request
        .send()
        .with_subscriber(tracing::subscriber::NoSubscriber::default())
        .await
        .map_err(network)?;
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len().saturating_add(chunk.len()) <= 1024 * 1024 => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            Err(_) if (200..300).contains(&status) => {
                return Err(MuseError::new("network", "HTTP body read failed"));
            }
            Ok(Some(_)) if (200..300).contains(&status) => {
                return Err(MuseError::new("forbidden", "auth body exceeds 1 MiB"));
            }
            Ok(Some(_)) | Err(_) => {
                return Err(refusal::auth_response(status, &bytes)
                    .err()
                    .unwrap_or_else(|| MuseError::new("protocol", "invalid HTTP body")));
            }
        }
    }
    refusal::auth_response(status, &bytes)
}
