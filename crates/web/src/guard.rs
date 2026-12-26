//! Request checks and response headers that apply to every route.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};

use crate::auth::same;
use crate::{ANSWER_WITHIN, App, Lang, views};
use axum::Extension;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
     connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

const HEADERS: [(&str, &str); 6] = [
    ("content-security-policy", CSP),
    ("cache-control", "no-store"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    // Not `no-referrer`: that makes browsers send `Origin: null` on form posts.
    ("referrer-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
];

pub(crate) fn protect(router: Router<Arc<App>>, app: Arc<App>) -> Router {
    router
        .layer(middleware::from_fn_with_state(app.clone(), same_origin))
        .layer(middleware::map_response(add_headers))
        .with_state(app)
}

async fn add_headers(mut response: Response) -> Response {
    for (name, value) in HEADERS {
        response.headers_mut().insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    response
}

/// The single value of `name`; a repeated header counts as no value.
fn only(headers: &HeaderMap, name: impl header::AsHeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// Refuses requests made under another name (DNS rebinding, a forwarding proxy) or by
/// another website.
async fn same_origin(State(app): State<Arc<App>>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    if only(headers, header::HOST) != Some(&app.secrets.authority) {
        return StatusCode::MISDIRECTED_REQUEST.into_response();
    }
    let fetched_elsewhere = headers.contains_key("sec-fetch-site")
        && !matches!(
            only(headers, "sec-fetch-site"),
            Some("same-origin" | "none")
        );
    let changes_state = !matches!(*request.method(), Method::GET | Method::HEAD);
    let foreign_post = changes_state && only(headers, header::ORIGIN) != Some(&app.secrets.origin);
    if fetched_elsewhere || foreign_post {
        return StatusCode::FORBIDDEN.into_response();
    }
    let lang = app.lang.unwrap_or_else(|| Lang::browser(headers));
    request.extensions_mut().insert(lang);
    next.run(request).await
}

/// Answers in the daemon's place when it does not. A send keeps running in its own task, so
/// the page reports it as unconfirmed rather than failed.
pub(crate) async fn deadline(
    Extension(lang): Extension<Lang>,
    request: Request,
    next: Next,
) -> Response {
    let fragment = request.uri().path().starts_with("/part/");
    match tokio::time::timeout(ANSWER_WITHIN, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            let body = if fragment {
                views::silent_notice(lang)
            } else {
                views::silent_page(lang)
            };
            (StatusCode::GATEWAY_TIMEOUT, body).into_response()
        }
    }
}

/// Lets only the logged-in browser through, before any body is read or the daemon asked.
pub(crate) async fn session(
    State(app): State<Arc<App>>,
    Extension(lang): Extension<Lang>,
    request: Request,
    next: Next,
) -> Response {
    let opened = app
        .login
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .opened();
    let holds_cookie = request
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name == app.secrets.cookie && same(&app.secrets.session, value));
    if !(opened && holds_cookie) {
        return (
            StatusCode::UNAUTHORIZED,
            lang.t("로그인이 필요해", "Sign in required"),
        )
            .into_response();
    }
    next.run(request).await
}
