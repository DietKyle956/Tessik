//! Loopback HTTP API server for the Tessik Hub.
//!
//! The server binds exclusively to `127.0.0.1` and enforces an exact `Host`
//! header matching `127.0.0.1:<actual port>` on every request, including
//! unknown paths and methods. `GET /api/meta` is unauthenticated; no CORS
//! headers or token/record data are exposed.

use std::future::Future;
use std::io;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::HOST;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use tessik_contract::{ErrorBody, ErrorCode, ErrorEnvelope, MetaResponse, PROTOCOL_VERSION};

/// Bind a loopback TCP listener on `127.0.0.1:<port>` and return it together
/// with the actual bound port (useful when `port` is `0`).
pub async fn bind_loopback(port: u16) -> io::Result<(tokio::net::TcpListener, u16)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let actual_port = listener.local_addr()?.port();
    Ok((listener, actual_port))
}

/// Serve the Hub HTTP API on `listener` until `shutdown` resolves.
///
/// `port` must be the actual port the listener is bound to; it is used to
/// validate the exact `Host` header on every request.
pub async fn serve(
    listener: tokio::net::TcpListener,
    port: u16,
    hub_name: String,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let expected_host = format!("127.0.0.1:{port}");

    let app = Router::new()
        .route("/api/meta", get(meta))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn(move |req, next| {
            let expected_host = expected_host.clone();
            async move { enforce_host(expected_host, req, next).await }
        }))
        .with_state(hub_name);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

async fn meta(State(hub_name): State<String>) -> Json<MetaResponse> {
    Json(MetaResponse {
        hub_name,
        protocol_version: PROTOCOL_VERSION.to_string(),
    })
}

async fn enforce_host(expected_host: String, req: Request, next: Next) -> Response {
    let mut hosts = req.headers().get_all(HOST).iter();
    let valid = match (hosts.next(), hosts.next()) {
        (Some(value), None) => value.as_bytes() == expected_host.as_bytes(),
        _ => false,
    };

    if !valid {
        return error_response(StatusCode::FORBIDDEN, ErrorCode::Forbidden, "invalid host");
    }

    next.run(req).await
}

async fn not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
}

async fn method_not_allowed() -> Response {
    error_response(
        StatusCode::METHOD_NOT_ALLOWED,
        ErrorCode::InvalidCommand,
        "method not allowed",
    )
}

fn error_response(status: StatusCode, code: ErrorCode, message: &str) -> Response {
    let envelope = ErrorEnvelope {
        error: ErrorBody {
            code,
            message: message.to_string(),
            request_id: None,
            retryable: false,
        },
    };
    (status, Json(envelope)).into_response()
}
