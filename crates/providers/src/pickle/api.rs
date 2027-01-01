//! HTTP client for Pickle's private app backend: the app header profile and the
//! classification of failures into suspension, login, profile and plain errors.
//!
//! Header profile, paths and error codes ported from oheasy `rust/src/api.rs` and
//! `skills/oheasy/references/protocol.md` at commit 90356628 (MIT License,
//! Copyright (c) 2026 fivetaku); oheasy took the header facts from junhoyeo/openpickle
//! (MIT). See THIRD_PARTY_NOTICES.md.

use std::sync::LazyLock;
use std::time::Duration;

use nunchi_core::provider::ProviderError;
use regex::Regex;
use reqwest::{Method, RequestBuilder, Response, Url};
use serde_json::Value;

use super::settings::Settings;
use super::text::scrub;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Pickle signalled a suspension or restriction (HTTP {status}, `{code}`)")]
    Suspended { status: u16, code: String },
    #[error("login required: run `nunchi login pickle`")]
    LoginRequired,
    #[error(
        "Pickle now requires an app proof for new logins (`{code}`), so the private route is \
         login-blocked (docs/plan.md switch rule 2); see docs/providers/pickle.md"
    )]
    LoginBlocked { code: String },
    #[error(
        "Pickle's CDN rejected the app profile (HTML 403): update app_version/app_build \
         under [agents.pickle] in config.toml"
    )]
    Outdated,
    #[error("Pickle returned HTTP {status} `{}`", code.as_deref().unwrap_or("-"))]
    Status {
        status: u16,
        code: Option<String>,
        method: Option<String>,
    },
    #[error("Pickle request failed: {0}")]
    Transport(String),
    #[error("unexpected Pickle response: {0}")]
    Malformed(&'static str),
    #[error("{0}")]
    Session(String),
}

impl ApiError {
    /// A failure that says nothing about the account or the request, so a read may be repeated.
    pub(crate) fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Transport(_)
                | Self::Status {
                    status: 502..=504,
                    ..
                }
        )
    }
}

impl From<ApiError> for ProviderError {
    fn from(err: ApiError) -> Self {
        match err {
            ApiError::Suspended { .. } | ApiError::LoginBlocked { .. } => ProviderError::Blocked {
                reason: err.to_string().into(),
            },
            _ => ProviderError::Failed(err.to_string().into()),
        }
    }
}

const MAX_BODY: usize = 16 << 20;

pub(crate) struct Api {
    http: reqwest::Client,
    base: Url,
    version: String,
    build: String,
    launch_id: String,
    retry_pause: Duration,
}

impl Api {
    pub(crate) fn new(settings: &Settings) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| ApiError::Transport(err.without_url().to_string()))?;
        Ok(Self {
            http,
            base: settings.base_url.clone(),
            version: settings.app_version.clone(),
            build: settings.app_build.clone(),
            launch_id: uuid::Uuid::now_v7().to_string(),
            retry_pause: settings.poll_interval,
        })
    }

    pub(crate) fn retry_pause(&self) -> Duration {
        self.retry_pause
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn base(&self) -> &Url {
        &self.base
    }

    /// A request to `path` (which may carry a query) with the iOS app header profile.
    pub(crate) fn request(&self, method: Method, path: &str, auth: Option<&str>) -> RequestBuilder {
        let url = format!("{}{}", self.base.as_str().trim_end_matches('/'), path);
        let mut request = self.http.request(method, url);
        for (name, value) in [
            (
                "User-Agent",
                format!("Pickle/{} CFNetwork/3860.700.1 Darwin/25.6.0", self.build),
            ),
            ("Accept-Language", "ko-KR,ko;q=0.9".into()),
            ("X-Client-Version", self.version.clone()),
            ("X-Client-Build", self.build.clone()),
            ("X-Client-Launch-Id", self.launch_id.clone()),
            ("X-Client-Platform", "ios".into()),
            ("X-Client-Timezone", "Asia/Seoul".into()),
            ("X-Pickle-Language", "ko".into()),
            ("X-Pickle-Language-Source", "device_language".into()),
            ("X-Pickle-Device-Region", "KR".into()),
            ("X-Pickle-Store-Country-Resolved", "true".into()),
            ("X-Pickle-Storefront-Country", "KOR".into()),
            ("X-Pickle-Sign-In-Flow", "2".into()),
            ("X-Pickle-Onboarding-Flow", "4".into()),
        ] {
            request = request.header(name, value);
        }
        if let Some(jwt) = auth {
            request = request.bearer_auth(jwt);
        }
        request
    }

    /// Sends the request and returns the JSON body of a 2xx response.
    pub(crate) async fn send(&self, request: RequestBuilder) -> Result<Value, ApiError> {
        let request = request
            .build()
            .map_err(|err| ApiError::Transport(err.without_url().to_string()))?;
        let (method, path) = (request.method().clone(), request.url().path().to_owned());
        let response = match self.http.execute(request).await {
            Ok(response) => response,
            Err(err) => {
                tracing::warn!(%method, path, "pickle request failed to send");
                return Err(ApiError::Transport(scrub(&err.without_url().to_string())));
            }
        };
        let status = response.status().as_u16();
        let html = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/html"));
        let body = match read_body(response).await {
            Err(err) if status < 400 => return Err(err),
            // A refusal is still classified, by its status alone.
            read => read.unwrap_or_default(),
        };
        let json = serde_json::from_str::<Value>(&String::from_utf8_lossy(&body)).ok();
        if status < 400 {
            tracing::debug!(%method, path, status, "pickle http");
        } else {
            let code = json.as_ref().and_then(error_code);
            tracing::warn!(%method, path, status, code = code.as_deref().unwrap_or("-"), "pickle http");
        }
        classify(status, html, json)
    }
}

/// The whole body, unless it breaks off or is larger than [`MAX_BODY`].
pub(super) async fn read_body(mut response: Response) -> Result<Vec<u8>, ApiError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| ApiError::Transport(scrub(&err.without_url().to_string())))?
    {
        if chunk.len() > MAX_BODY - body.len() {
            return Err(ApiError::Malformed("the body is larger than 16 MiB"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

const ERROR_KEYS: &[&str] = &["detail", "error", "code", "type", "reason"];
/// Statuses that may mean the account or the client is being held back. Only the
/// codes in [`BENIGN`] keep another meaning; everything else on them is a block signal.
const GATED: &[u16] = &[401, 403, 423, 429, 451];
const SESSION_GONE: &str = "session_not_found";
const PHONE_TAKEN: &str = "phone_taken";

/// The first word in `text` that signals a suspension, restriction or warning.
pub(crate) fn suspension_word(text: &str) -> Option<&str> {
    static SUSPENSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)suspend|banned|block|restrict|captcha|warning|locked|disabled|terminated|limit|정지|제한|차단|경고",
        )
        .expect("suspension rule")
    });
    SUSPENSION.find(text).map(|word| word.as_str())
}

/// Fails closed: an unrecognised refusal turns the route off, because a false alarm costs
/// a confirmation while a missed suspension risks the account.
fn classify(status: u16, html: bool, json: Option<Value>) -> Result<Value, ApiError> {
    static LOGIN_GATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)app_proof|attest|device_check|integrity").expect("login gate rule")
    });
    if (200..300).contains(&status) {
        return json.ok_or(ApiError::Malformed("the body is not JSON"));
    }
    let Some(json) = json else {
        return Err(match status {
            403 if html => ApiError::Outdated,
            _ if GATED.contains(&status) => ApiError::Suspended {
                status,
                code: "non-JSON body".into(),
            },
            _ => ApiError::Status {
                status,
                code: None,
                method: None,
            },
        });
    };
    let code = error_code(&json);
    // The surfaced code is a short identifier or the rule's own match, never free text.
    let words = words(&json);
    if let Some(word) = LOGIN_GATE.find(&words) {
        return Err(ApiError::LoginBlocked {
            code: code.unwrap_or_else(|| word.as_str().to_owned()),
        });
    }
    if let Some(word) = suspension_word(&words) {
        return Err(ApiError::Suspended {
            status,
            code: code.unwrap_or_else(|| word.to_owned()),
        });
    }
    match (status, code.as_deref()) {
        (401, Some(SESSION_GONE)) => Err(ApiError::LoginRequired),
        (_, Some(PHONE_TAKEN)) => Err(ApiError::Status {
            status,
            method: short_field(&json, &["method"]),
            code,
        }),
        _ if GATED.contains(&status) => Err(ApiError::Suspended {
            status,
            code: code.unwrap_or_else(|| "-".into()),
        }),
        _ => Err(ApiError::Status {
            status,
            method: short_field(&json, &["method"]),
            code,
        }),
    }
}

/// The error code at the top level or nested under `error`, e.g. `{"error": {"code": ..}}`.
fn error_code(json: &Value) -> Option<String> {
    short_field(json, ERROR_KEYS).or_else(|| short_field(json.get("error")?, ERROR_KEYS))
}

/// Every key and string value in the body, so a signal anywhere in it is seen.
fn words(json: &Value) -> String {
    fn collect(value: &Value, out: &mut String) {
        match value {
            Value::String(text) => {
                out.push_str(text);
                out.push('\n');
            }
            Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
            Value::Object(fields) => {
                for (key, item) in fields {
                    out.push_str(key);
                    out.push('\n');
                    collect(item, out);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
    let mut out = String::new();
    collect(json, &mut out);
    out
}

/// The first of `keys` holding a short identifier; anything longer may be free text
/// carrying personal data, so it is never surfaced.
fn short_field(json: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        let text = json.get(*key)?.as_str()?;
        (text.len() <= 40
            && text
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || "_-.".contains(ch)))
        .then(|| text.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failures_are_classified_by_status_and_code() {
        let detail = |text: &str| Some(json!({ "detail": text }));
        assert!(matches!(
            classify(403, false, detail("account_suspended")),
            Err(ApiError::Suspended { status: 403, .. })
        ));
        assert!(matches!(
            classify(429, false, detail("rate_limited")),
            Err(ApiError::Suspended { .. })
        ));
        assert!(matches!(classify(403, true, None), Err(ApiError::Outdated)));
        assert!(matches!(
            classify(401, false, detail("session_not_found")),
            Err(ApiError::LoginRequired)
        ));
        for gate in [
            "app_proof_required",
            "Attestation_Invalid",
            "integrity_limit",
        ] {
            assert!(matches!(
                classify(401, false, detail(gate)),
                Err(ApiError::LoginBlocked { code: c }) if c == gate
            ));
        }
        let taken = json!({"detail": "phone_taken", "method": "kakao"});
        assert!(matches!(
            classify(409, false, Some(taken)),
            Err(ApiError::Status { status: 409, code: Some(c), method: Some(m) })
                if c == "phone_taken" && m == "kakao"
        ));
        assert!(matches!(
            classify(500, false, detail("oops")),
            Err(ApiError::Status { status: 500, .. })
        ));
    }

    #[test]
    fn unrecognised_refusals_fail_closed_as_blocks() {
        for (status, body) in [
            (403, json!({"detail": "forbidden"})),
            (401, json!({"detail": "unknown_reason"})),
            (401, json!({})),
            (429, json!({})),
            (423, json!({"message": "try later"})),
            (451, json!(null)),
        ] {
            let result = classify(status, false, Some(body.clone()));
            assert!(
                matches!(result, Err(ApiError::Suspended { status: s, .. }) if s == status),
                "{status} {body}"
            );
            assert!(matches!(
                ProviderError::from(result.unwrap_err()),
                ProviderError::Blocked { .. }
            ));
        }
        // Non-JSON refusals other than the CDN's HTML 403.
        assert!(matches!(
            classify(403, false, None),
            Err(ApiError::Suspended { status: 403, .. })
        ));
        assert!(matches!(
            classify(429, true, None),
            Err(ApiError::Suspended { status: 429, .. })
        ));
        // Nested codes and signals hidden in free text are seen, but free text is not surfaced.
        assert!(matches!(
            classify(400, false, Some(json!({"error": {"code": "account_locked"}}))),
            Err(ApiError::Suspended { code: c, .. }) if c == "account_locked"
        ));
        assert!(matches!(
            classify(401, false, Some(json!({"error": {"code": "app_proof_required"}}))),
            Err(ApiError::LoginBlocked { code: c }) if c == "app_proof_required"
        ));
        assert!(matches!(
            classify(400, false, Some(json!({"message": "Your account was Suspended for 010 0000 0000"}))),
            Err(ApiError::Suspended { code: c, .. }) if c == "Suspend"
        ));
        assert!(matches!(
            classify(
                401,
                false,
                Some(json!({"detail": "session_not_found", "hint": "account restricted"}))
            ),
            Err(ApiError::Suspended { .. })
        ));
        for (body, word) in [
            (json!({"message": "계정이 정지되었습니다"}), "정지"),
            (json!({"detail": {"msg": "이용 제한"}}), "제한"),
            (json!({"message": "접근 차단"}), "차단"),
            (json!({"notice": "약관 위반 경고"}), "경고"),
        ] {
            assert!(
                matches!(classify(400, false, Some(body.clone())), Err(ApiError::Suspended { code: c, .. }) if c == word),
                "{body}"
            );
        }
        assert_eq!(
            short_field(
                &json!({"detail": "your number 010 0000 0000 is wrong"}),
                ERROR_KEYS
            ),
            None
        );
    }
}
