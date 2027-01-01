use std::time::Duration;

use nunchi_core::provider::ProviderError;
use nunchi_core::text::ExternalText;
use reqwest::{RequestBuilder, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};

use super::Settings;
use super::blocks::plain;
use super::failure::{Failure, explain, retry_after, retrying};
use super::thread::Snapshot;

pub(super) const PRODUCTION: &str = "https://slack.com";
const MAX_BYTES: usize = 4 << 20;
/// Keeps a page of long messages, which repeat their text in `blocks`, below `MAX_BYTES`.
const PAGE: &str = "50";
const MAX_PAGES: usize = 40;
const RETRIES: u32 = 5;

#[derive(Deserialize)]
struct Status {
    ok: bool,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Posted {
    ts: String,
    #[serde(default)]
    split_message_timestamps: Vec<String>,
}

#[derive(Deserialize)]
struct Page {
    messages: Vec<Message>,
    #[serde(default)]
    response_metadata: Metadata,
}

#[derive(Deserialize)]
struct Message {
    ts: String,
    user: Option<String>,
    /// Slack sets it on everything an app posts, never on what a person types.
    app_id: Option<String>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    blocks: serde_json::Value,
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(default)]
    next_cursor: String,
}

/// Who the bot token belongs to.
#[derive(Deserialize)]
pub(super) struct Identity {
    pub team: ExternalText,
    pub user: ExternalText,
    pub user_id: String,
}

/// Intentionally not Debug: it holds the token.
pub(super) struct Client {
    http: reqwest::Client,
    base: Url,
    token: String,
}

impl Client {
    pub fn new(base: &Url, token: String) -> Result<Self, ProviderError> {
        let mut http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5));
        if base.scheme() == "http" {
            // A loopback test server; a proxy from the environment must not see the traffic.
            http = http.no_proxy();
        }
        Ok(Self {
            http: http
                .build()
                .map_err(|_| ProviderError::Failed("cannot initialize the Slack client".into()))?,
            base: base.clone(),
            token,
        })
    }

    fn url(&self, method: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(&format!("/api/{method}"));
        url
    }

    async fn call<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, Failure> {
        let mut response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|err| {
                if err.is_connect() {
                    Failure::Unreachable
                } else {
                    Failure::Unknown("no response".into())
                }
            })?;
        let wait = retry_after(response.headers());
        match response.status() {
            StatusCode::OK => {}
            StatusCode::TOO_MANY_REQUESTS => return Err(Failure::RateLimited(wait)),
            status => return Err(Failure::Unknown(format!("HTTP {}", status.as_u16()))),
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Failure::Unknown("connection lost".into()))?
        {
            if chunk.len() > MAX_BYTES - body.len() {
                return Err(Failure::Unknown("response too large".into()));
            }
            body.extend_from_slice(&chunk);
        }
        let invalid = |_| Failure::Unknown("invalid response".into());
        let status: Status = serde_json::from_slice(&body).map_err(invalid)?;
        if status.ok {
            return serde_json::from_slice(&body).map_err(invalid);
        }
        let code = status.error.filter(|code| {
            (1..=64).contains(&code.len())
                && code
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        });
        Err(match code.as_deref() {
            Some("ratelimited" | "rate_limited") => Failure::RateLimited(wait),
            // Slack documents that part of the operation may have succeeded.
            Some(
                code @ ("internal_error"
                | "fatal_error"
                | "service_unavailable"
                | "request_timeout"),
            ) => Failure::Unknown(code.into()),
            Some(code) => Failure::Refused(code.into()),
            None => Failure::Unknown("invalid response".into()),
        })
    }

    /// Posts one message and returns its timestamp. Only a rate limit, which Slack applies before
    /// posting, is waited out; anything unclear is never sent again.
    pub async fn post(&self, channel: &str, text: &str) -> Result<String, ProviderError> {
        let body = serde_json::json!({
            "channel": channel, "text": text, "unfurl_links": false, "unfurl_media": false
        });
        let posted: Posted = retrying(0, || {
            self.call(self.http.post(self.url("chat.postMessage")).json(&body))
        })
        .await
        .map_err(|failure| match failure {
            Failure::Unknown(why) => ProviderError::Failed(
                format!(
                    "Slack did not confirm the message ({why}); it may have been posted, so check \
                 the Slack channel before sending the task again"
                )
                .into(),
            ),
            other => explain(other),
        })?;
        if !posted.split_message_timestamps.is_empty() {
            return Err(ProviderError::Failed(
                "Slack split the task into several messages; check the Slack channel and send a \
                 shorter task"
                    .into(),
            ));
        }
        Ok(posted.ts)
    }

    /// Every message the assistant wrote in the thread. The whole thread is read each time because
    /// an edit does not move a message.
    pub async fn thread(&self, settings: &Settings, ts: &str) -> Result<Snapshot, ProviderError> {
        let mut found = Snapshot::new();
        let mut cursor = String::new();
        for _ in 0..MAX_PAGES {
            let mut url = self.url("conversations.replies");
            url.query_pairs_mut().extend_pairs([
                ("channel", settings.channel.as_str()),
                ("ts", ts),
                ("limit", PAGE),
            ]);
            if !cursor.is_empty() {
                url.query_pairs_mut().append_pair("cursor", &cursor);
            }
            let page: Page = retrying(RETRIES, || self.call(self.http.get(url.clone())))
                .await
                .map_err(explain)?;
            for message in page.messages {
                // The first message is the task itself.
                if message.ts == ts
                    || message.user.as_deref() != Some(&settings.user)
                    || message.app_id.as_deref() != Some(&settings.app)
                {
                    continue;
                }
                let text = plain(&message.text, message.blocks);
                if !text.trim().is_empty() {
                    found.insert(message.ts, text);
                }
            }
            cursor = page.response_metadata.next_cursor;
            if cursor.is_empty() {
                return Ok(found);
            }
        }
        Err(ProviderError::Failed(
            "the Slack thread is too long to read".into(),
        ))
    }

    pub async fn identity(&self) -> Result<Identity, ProviderError> {
        self.call(self.http.post(self.url("auth.test")))
            .await
            .map_err(explain)
    }
}
