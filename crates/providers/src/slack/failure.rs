//! How a Slack call can fail, when to try again, and what to tell the user.

use std::future::Future;
use std::time::Duration;

use nunchi_core::provider::ProviderError;
use reqwest::header::{HeaderMap, RETRY_AFTER};

/// For a rate-limited response without a usable `Retry-After`.
const DEFAULT_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
pub(super) enum Failure {
    /// The request never reached Slack.
    Unreachable,
    /// Slack may or may not have acted on the request.
    Unknown(String),
    RateLimited(Duration),
    /// Slack answered with this error code.
    Refused(String),
}

pub(super) fn explain(failure: Failure) -> ProviderError {
    ProviderError::Failed(match failure {
        Failure::Unreachable => "cannot connect to Slack".into(),
        Failure::Unknown(why) => format!("Slack request failed: {why}"),
        Failure::RateLimited(wait) => {
            format!("Slack rate limit; try again in {} seconds", wait.as_secs())
        }
        Failure::Refused(code) => match code.as_str() {
            "invalid_auth"
            | "not_authed"
            | "account_inactive"
            | "token_revoked"
            | "token_expired"
            | "not_allowed_token_type" => {
                format!(
                    "Slack rejected the bot token ({code}): run `nunchi login slack` with a valid one"
                )
            }
            "missing_scope" => format!(
                "the Slack app lacks a permission ({code}): add chat:write and \
                     groups:history (channels:history for a public channel), reinstall the app, \
                     then run `nunchi login slack`"
            ),
            "channel_not_found" | "not_in_channel" | "no_permission" => format!(
                "the nunchi bot cannot use slack_channel ({code}): check the id and invite \
                     the bot to the channel"
            ),
            _ => format!("Slack refused the request: {code}"),
        },
    }.into())
}

pub(super) fn retry_after(headers: &HeaderMap) -> Duration {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .filter(|seconds| *seconds > 0)
        .map_or(DEFAULT_WAIT, Duration::from_secs)
}

/// Waits out rate limits for as long as the caller lets it run, and repeats other failures that
/// may pass at most `retries` times.
pub(super) async fn retrying<T, F, Fut>(retries: u32, mut call: F) -> Result<T, Failure>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, Failure>>,
{
    let mut failed = 0;
    loop {
        let wait = match call().await {
            Err(Failure::RateLimited(wait)) => wait,
            Err(Failure::Unreachable | Failure::Unknown(_)) if failed < retries => {
                failed += 1;
                Duration::from_secs(1 << (failed - 1))
            }
            result => return result,
        };
        tokio::time::sleep(wait).await;
    }
}
