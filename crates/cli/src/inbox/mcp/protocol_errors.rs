//! rmcp refuses a call whose parameters it cannot read before any tool runs. Its error quotes what
//! was sent, which can be the text of a request, so the client gets a fixed text instead.
use axum::Json;
use axum::body::to_bytes;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use rmcp::model::{ErrorCode, JsonRpcError};

/// Passes on every other response as it is. The id and the code of an error stay.
pub(super) async fn without_input(response: Response) -> Response {
    let kind = response.headers().get(CONTENT_TYPE);
    if kind.is_none_or(|kind| kind != "application/json") {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    // Already in memory: rmcp writes a JSON response in one piece.
    let Ok(body) = to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    // A result is not an error, so this only skips over it.
    let error = serde_json::from_slice(&body).ok();
    let Some(error) = error.and_then(reworded) else {
        return Response::from_parts(parts, body.into());
    };
    parts.headers.remove(CONTENT_LENGTH);
    (parts, Json(error)).into_response()
}

/// `None` for an error that quotes nothing.
fn reworded(mut reply: JsonRpcError) -> Option<JsonRpcError> {
    let error = &mut reply.error;
    // Without data it is one of rmcp's own texts, such as that there is no such tool.
    let message = if error.code == ErrorCode::INVALID_PARAMS && error.data.is_some() {
        "send the tool's `name` and `arguments`, a JSON object that matches its input schema"
    } else if error.code == ErrorCode::METHOD_NOT_FOUND {
        "this server has no such method"
    } else {
        return None;
    };
    error.message = message.into();
    error.data = None;
    Some(reply)
}
