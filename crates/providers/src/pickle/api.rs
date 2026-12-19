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
use reqwest::{Method, RequestBuilder, Url};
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

impl From<ApiError> for ProviderError {
    fn from(err: ApiError) -> Self {
        match err {
            ApiError::Suspended { .. } | ApiError::LoginBlocked { .. } => ProviderError::Blocked {
                reason: err.to_string(),
            },
            _ => ProviderError::Failed(err.to_string()),
        }
    }
}

pub(crate) struct Api {
    http: reqwest::Client,
    base: Url,
    version: String,
    build: String,
    launch_id: String,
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
        })
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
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
        let body = response.text().await.unwrap_or_default();
        let json = serde_json::from_str::<Value>(&body).ok();
        let code = json.as_ref().and_then(|json| short_field(json, ERROR_KEYS));
        if status < 400 {
            tracing::debug!(%method, path, status, "pickle http");
        } else {
            tracing::warn!(%method, path, status, code = code.as_deref().unwrap_or("-"), "pickle http");
        }
        classify(status, html || json.is_none(), code, json)
    }
}

const ERROR_KEYS: &[&str] = &["detail", "error", "code", "type", "reason"];

fn classify(
    status: u16,
    not_json: bool,
    code: Option<String>,
    json: Option<Value>,
) -> Result<Value, ApiError> {
    static SUSPENSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)suspend|banned|block|restrict|captcha|warning|locked|disabled|terminated|limit",
        )
        .expect("suspension rule")
    });
    static LOGIN_GATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)app_proof|attest|device_check|integrity").expect("login gate rule")
    });
    if (200..300).contains(&status) {
        return json.ok_or(ApiError::Malformed("the body is not JSON"));
    }
    if let Some(code) = code.as_ref().filter(|code| LOGIN_GATE.is_match(code)) {
        return Err(ApiError::LoginBlocked { code: code.clone() });
    }
    if let Some(code) = code.as_ref().filter(|code| SUSPENSION.is_match(code)) {
        return Err(ApiError::Suspended {
            status,
            code: code.clone(),
        });
    }
    match status {
        403 if not_json => Err(ApiError::Outdated),
        401 => Err(ApiError::LoginRequired),
        _ => Err(ApiError::Status {
            status,
            method: json
                .as_ref()
                .and_then(|json| short_field(json, &["method"])),
            code,
        }),
    }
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
        let code = |text: &str| Some(text.to_owned());
        assert!(matches!(
            classify(403, false, code("account_suspended"), Some(json!({}))),
            Err(ApiError::Suspended { status: 403, .. })
        ));
        assert!(matches!(
            classify(429, false, code("rate_limited"), Some(json!({}))),
            Err(ApiError::Suspended { .. })
        ));
        assert!(matches!(
            classify(403, true, None, None),
            Err(ApiError::Outdated)
        ));
        assert!(matches!(
            classify(401, false, code("session_not_found"), Some(json!({}))),
            Err(ApiError::LoginRequired)
        ));
        for gate in [
            "app_proof_required",
            "Attestation_Invalid",
            "integrity_limit",
        ] {
            assert!(matches!(
                classify(401, false, code(gate), Some(json!({}))),
                Err(ApiError::LoginBlocked { code: c }) if c == gate
            ));
        }
        let taken = json!({"detail": "phone_taken", "method": "kakao"});
        assert!(matches!(
            classify(409, false, short_field(&taken, ERROR_KEYS), Some(taken)),
            Err(ApiError::Status { status: 409, code: Some(c), method: Some(m) })
                if c == "phone_taken" && m == "kakao"
        ));
        assert_eq!(
            short_field(
                &json!({"detail": "your number 010 0000 0000 is wrong"}),
                ERROR_KEYS
            ),
            None
        );
    }
}
