use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use nunchi_core::provider::{OutboundTask, ProviderError};
use nunchi_core::text::ExternalText;
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};

use super::Settings;

const MAX_BYTES: usize = 4 << 20;
const OFFLINE: &str = "dots-bridge is not running";
// HTTP Host for TrustedHostMiddleware; the connection only uses the Unix socket.
const MESSAGES: &str = "http://127.0.0.1/api/messages";

#[derive(Deserialize)]
pub struct Subscription {
    pub id: ExternalText,
    pub channel: ExternalText,
    pub expires_at: ExternalText,
}

#[derive(Deserialize)]
struct Subscriptions {
    subscriptions: Vec<Subscription>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum DeliveryStatus {
    Queued,
    Delivering,
    Accepted,
    Failed,
    Cancelled,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ReplyStatus {
    Pending,
    Replied,
    Expired,
    Cancelled,
}

#[derive(Deserialize)]
pub(super) struct Status {
    pub delivery_status: Option<DeliveryStatus>,
    pub reply_status: Option<ReplyStatus>,
    pub error: Option<String>,
    pub superseded_by: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Saved {
    request_id: String,
    #[serde(flatten)]
    pub status: Status,
}

#[derive(Deserialize)]
struct Page {
    messages: Vec<Message>,
}

#[derive(Deserialize)]
pub(super) struct Message {
    pub sequence: u64,
    #[serde(flatten)]
    pub content: Content,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum Content {
    Progress { text: String },
    Reply { text: String },
    Cancel { superseded_by: String },
}

fn connection(error: reqwest::Error) -> ProviderError {
    ProviderError::Failed(if error.is_connect() {
        OFFLINE.into()
    } else {
        "dots-bridge connection failed".into()
    })
}

async fn decode<T: DeserializeOwned>(
    response: Response,
    expected: StatusCode,
) -> Result<T, ProviderError> {
    if response.status() != expected {
        return Err(ProviderError::Failed(
            match response.status() {
                StatusCode::CONFLICT => conflict(&bounded_body(response).await?),
                StatusCode::UNAUTHORIZED => {
                    "dots-bridge rejected the API key: restart nunchi dots serve".into()
                }
                status => format!("dots-bridge returned HTTP {}", status.as_u16()),
            }
            .into(),
        ));
    }
    serde_json::from_slice(&bounded_body(response).await?)
        .map_err(|_| ProviderError::Failed("invalid dots-bridge response".into()))
}

fn conflict(body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Conflict {
        code: String,
    }
    match serde_json::from_slice::<Conflict>(body) {
        Ok(Conflict { code }) if code == "no_subscription" => {
            "no active dots subscription: ask the dot to subscribe to app.message.created".into()
        }
        Ok(Conflict { code })
            if (1..=64).contains(&code.len())
                && code
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') =>
        {
            format!("dots-bridge returned HTTP 409: {code}")
        }
        Ok(_) | Err(_) => "dots-bridge returned HTTP 409".into(),
    }
}

async fn bounded_body(mut response: Response) -> Result<Vec<u8>, ProviderError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(connection)? {
        if chunk.len() > MAX_BYTES.saturating_sub(body.len()) {
            return Err(ProviderError::Failed(
                "dots-bridge response too large".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(super) struct Bridge<'a> {
    http: Client,
    key: String,
    socket: &'a Path,
}

impl<'a> Bridge<'a> {
    pub fn new(settings: &'a Settings, key: String) -> Result<Self, ProviderError> {
        let http = Client::builder()
            .no_proxy()
            .unix_socket(settings.socket.as_path())
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(3))
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|_| ProviderError::Failed("cannot initialize dots-bridge client".into()))?;
        Ok(Self {
            http,
            key,
            socket: &settings.socket,
        })
    }

    // A delayed Keychain prompt, retry, or poll can span a sidecar restart.
    fn check_socket(&self) -> Result<(), ProviderError> {
        let unsafe_parent = || {
            ProviderError::Failed(
                "dots socket parent must be owned by the current user with mode 0700".into(),
            )
        };
        let parent = self.socket.parent().ok_or_else(unsafe_parent)?;
        let meta = parent.symlink_metadata().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => ProviderError::Failed(OFFLINE.into()),
            _ => unsafe_parent(),
        })?;
        if !meta.is_dir()
            || meta.uid() != rustix::process::getuid().as_raw()
            || meta.mode() & 0o7777 != 0o700
        {
            return Err(unsafe_parent());
        }
        if self.socket.is_symlink() {
            return Err(ProviderError::Failed(
                super::KeyError::UnsafeSocket.to_string().into(),
            ));
        }
        Ok(())
    }

    pub async fn post(&self, task: &OutboundTask, channel: &str) -> Result<Saved, ProviderError> {
        let body = serde_json::json!({
            "text": task.prompt, "channel": channel, "idempotency_key": task.id,
            "metadata": {"nunchi_task": task.id}
        });
        let mut retries = 3;
        loop {
            self.check_socket()?;
            let result = self
                .http
                .post(MESSAGES)
                .bearer_auth(&self.key)
                .json(&body)
                .send()
                .await;
            match result {
                Ok(response) => return decode(response, StatusCode::ACCEPTED).await,
                Err(err)
                    if retries > 0
                        && (err.is_connect() || err.is_timeout() || err.is_request())
                        && err.status().is_none() =>
                {
                    retries -= 1;
                }
                Err(err) => return Err(connection(err)),
            }
        }
    }

    pub fn endpoint(saved: &Saved) -> Result<String, ProviderError> {
        let id = &saved.request_id;
        if id.is_empty()
            || id.len() > 200
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        {
            return Err(ProviderError::Failed(
                "invalid dots-bridge request id".into(),
            ));
        }
        Ok(format!("{MESSAGES}/{id}"))
    }

    async fn get<T: DeserializeOwned>(&self, url: &str) -> Result<T, ProviderError> {
        let mut retries = 3;
        loop {
            self.check_socket()?;
            let result = self.http.get(url).bearer_auth(&self.key).send().await;
            match result {
                Ok(response) => return decode(response, StatusCode::OK).await,
                Err(err) if retries > 0 && err.status().is_none() => retries -= 1,
                Err(err) => return Err(connection(err)),
            }
        }
    }

    pub async fn status(&self, endpoint: &str) -> Result<Status, ProviderError> {
        self.get(endpoint).await
    }

    pub async fn subscriptions(&self) -> Result<Vec<Subscription>, ProviderError> {
        let page: Subscriptions = self.get("http://127.0.0.1/api/subscriptions").await?;
        Ok(page.subscriptions)
    }

    pub async fn responses(
        &self,
        endpoint: &str,
        after: u64,
    ) -> Result<Vec<Message>, ProviderError> {
        // Four worst-case escaped 64k replies fit the bounded decoder.
        let page: Page = self
            .get(&format!("{endpoint}/responses?after={after}&limit=4"))
            .await?;
        Ok(page.messages)
    }
}
