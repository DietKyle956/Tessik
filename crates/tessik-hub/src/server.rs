//! Loopback HTTP API server for the Tessik Hub.
//!
//! The server binds exclusively to `127.0.0.1` and enforces, in order, an
//! exact `Host` header, the exact `Origin` allowlist, bearer authentication
//! (except `GET /api/meta`), the 1 MiB body cap, and JSON-only mutation
//! content types. No CORS headers, cookies, or query-string tokens exist.

use std::collections::BTreeMap;
use std::io;
use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::{RawQuery, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use subtle::ConstantTimeEq;
use tessik_contract::{
    ErrorBody, ErrorCode, ErrorEnvelope, Event, EventsResponse, MetaResponse, PROTOCOL_VERSION,
    Sequence, Settings, Snapshot,
};
use tessik_store::{EventsQuery, Store, StoredEvent};
use time::OffsetDateTime;
use time::format_description::{self, OwnedFormatItem};

/// Maximum HTTP request body size accepted by the Hub (1 MiB).
const BODY_LIMIT_BYTES: usize = 1_048_576;
/// Default number of events returned by `GET /api/events`.
const DEFAULT_EVENTS_LIMIT: u32 = 100;
/// Maximum number of events returned by `GET /api/events`.
const MAX_EVENTS_LIMIT: u32 = 500;
/// Exact production Tauri origins accepted in addition to a configured dev
/// origin.
const PRODUCTION_ORIGINS: [&str; 2] = ["tauri://localhost", "http://tauri.localhost"];
/// Fixed UTC millisecond format for contract timestamps.
static TIMESTAMP_FORMAT: LazyLock<Option<OwnedFormatItem>> = LazyLock::new(|| {
    format_description::parse_owned::<2>(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
    )
    .ok()
});

#[derive(Clone)]
struct AppState {
    hub_name: String,
    token: String,
    dev_origin: Option<String>,
    expected_host: String,
    store: Store,
}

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
    token: String,
    dev_origin: Option<String>,
    store: Store,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let state = AppState {
        hub_name,
        token,
        dev_origin,
        expected_host: format!("127.0.0.1:{port}"),
        store,
    };

    // Layers run in reverse registration order: last added is outermost.
    let app = Router::new()
        .route("/api/meta", get(meta))
        .route("/api/snapshot", get(snapshot))
        .route("/api/events", get(events))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_content_type,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), limit_body))
        .layer(middleware::from_fn_with_state(state.clone(), enforce_auth))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_origin,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), enforce_host))
        .with_state(state);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

async fn meta(State(state): State<AppState>) -> Json<MetaResponse> {
    Json(MetaResponse {
        hub_name: state.hub_name.clone(),
        protocol_version: PROTOCOL_VERSION.to_string(),
    })
}

async fn snapshot(State(state): State<AppState>) -> Response {
    let store = state.store.clone();
    let data = match tokio::task::spawn_blocking(move || store.snapshot()).await {
        Ok(Ok(data)) => data,
        _ => return error_response(ErrorCode::Internal, "internal error"),
    };

    let seq = match Sequence::try_from(data.seq) {
        Ok(seq) => seq,
        Err(_) => return error_response(ErrorCode::Internal, "internal error"),
    };
    let settings = match settings_from_raw(&data.settings) {
        Ok(settings) => settings,
        Err(()) => return error_response(ErrorCode::Internal, "internal error"),
    };

    Json(Snapshot {
        protocol_version: PROTOCOL_VERSION.to_string(),
        record_id: data.record_id,
        seq,
        hub_name: state.hub_name.clone(),
        projects: Vec::new(),
        tasks: Vec::new(),
        drones: Vec::new(),
        sessions: Vec::new(),
        cards: Vec::new(),
        settings,
        devices: Vec::new(),
        standing_directions: Vec::new(),
    })
    .into_response()
}

async fn events(State(state): State<AppState>, RawQuery(raw_query): RawQuery) -> Response {
    let query = match parse_events_query(raw_query.as_deref()) {
        Ok(query) => query,
        Err(message) => return error_response(ErrorCode::InvalidCommand, message),
    };

    let store = state.store.clone();
    let stored = match tokio::task::spawn_blocking(move || store.events(&query)).await {
        Ok(Ok(stored)) => stored,
        _ => return error_response(ErrorCode::Internal, "internal error"),
    };

    let mut events = Vec::with_capacity(stored.len());
    for stored_event in stored {
        match event_from_stored(stored_event) {
            Ok(event) => events.push(event),
            Err(()) => return error_response(ErrorCode::Internal, "internal error"),
        }
    }

    Json(EventsResponse { events }).into_response()
}

fn settings_from_raw(raw: &BTreeMap<String, serde_json::Value>) -> Result<Settings, ()> {
    match raw.get("hub_name") {
        None => Ok(Settings::default()),
        Some(serde_json::Value::String(value)) => Ok(Settings {
            hub_name: Some(value.clone()),
        }),
        Some(_) => Err(()),
    }
}

fn parse_events_query(raw_query: Option<&str>) -> Result<EventsQuery, &'static str> {
    let mut query = EventsQuery {
        limit: DEFAULT_EVENTS_LIMIT,
        ..EventsQuery::default()
    };
    let Some(raw_query) = raw_query else {
        return Ok(query);
    };
    if raw_query.is_empty() {
        return Ok(query);
    }

    let mut limit: Option<u32> = None;
    for pair in raw_query.split('&') {
        let (raw_key, raw_value) = pair.split_once('=').ok_or("invalid query")?;
        let key = decode_query_component(raw_key).ok_or("invalid query")?;
        let value = decode_query_component(raw_value).ok_or("invalid query")?;

        match key.as_str() {
            "afterSeq" => {
                if query.after_seq.is_some() {
                    return Err("invalid query");
                }
                let parsed = parse_unsigned(&value).ok_or("invalid query")?;
                if parsed > u64::from(Sequence::MAX) {
                    return Err("invalid query");
                }
                query.after_seq = Some(parsed);
            }
            "beforeSeq" => {
                if query.before_seq.is_some() {
                    return Err("invalid query");
                }
                let parsed = parse_unsigned(&value).ok_or("invalid query")?;
                if parsed > u64::from(Sequence::MAX) {
                    return Err("invalid query");
                }
                query.before_seq = Some(parsed);
            }
            "limit" => {
                if limit.is_some() {
                    return Err("invalid query");
                }
                let parsed = parse_unsigned(&value).ok_or("invalid limit")?;
                let parsed = u32::try_from(parsed).map_err(|_| "invalid limit")?;
                if parsed == 0 || parsed > MAX_EVENTS_LIMIT {
                    return Err("invalid limit");
                }
                limit = Some(parsed);
            }
            "projectId" => {
                if query.project_id.is_some() {
                    return Err("invalid query");
                }
                query.project_id = Some(value);
            }
            "taskId" => {
                if query.task_id.is_some() {
                    return Err("invalid query");
                }
                query.task_id = Some(value);
            }
            "droneId" => {
                if query.drone_id.is_some() {
                    return Err("invalid query");
                }
                query.drone_id = Some(value);
            }
            "cardId" => {
                if query.card_id.is_some() {
                    return Err("invalid query");
                }
                query.card_id = Some(value);
            }
            "sessionId" => {
                if query.session_id.is_some() {
                    return Err("invalid query");
                }
                query.session_id = Some(value);
            }
            _ => return Err("invalid query"),
        }
    }

    if let Some(limit) = limit {
        query.limit = limit;
    }
    Ok(query)
}

fn parse_unsigned(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok()
}

fn decode_query_component(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' => {
                if index + 2 >= bytes.len() {
                    return None;
                }
                let high = hex_value(bytes[index + 1])?;
                let low = hex_value(bytes[index + 2])?;
                out.push((high << 4) | low);
                index += 3;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn event_from_stored(stored: StoredEvent) -> Result<Event, ()> {
    let seq = Sequence::try_from(stored.seq).map_err(|_| ())?;
    let created_at = format_timestamp_ms(stored.created_at_ms).ok_or(())?;
    Ok(Event {
        seq,
        event_type: stored.event_type,
        actor: stored.actor,
        created_at,
        refs: stored.refs,
        payload: stored.payload,
    })
}

fn format_timestamp_ms(millis: i64) -> Option<String> {
    if millis < 0 {
        return None;
    }
    let nanos = i128::from(millis).checked_mul(1_000_000)?;
    let timestamp = OffsetDateTime::from_unix_timestamp_nanos(nanos).ok()?;
    let format = TIMESTAMP_FORMAT.as_ref()?;
    timestamp.format(format).ok()
}

async fn enforce_host(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let mut hosts = req.headers().get_all(HOST).iter();
    let valid = match (hosts.next(), hosts.next()) {
        (Some(value), None) => value.as_bytes() == state.expected_host.as_bytes(),
        _ => false,
    };

    if !valid {
        return error_response(ErrorCode::Forbidden, "invalid host");
    }

    next.run(req).await
}

async fn enforce_origin(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let mut origins = req.headers().get_all(ORIGIN).iter();
    let valid = match (origins.next(), origins.next()) {
        (None, _) => true,
        (Some(value), None) => {
            let bytes = value.as_bytes();
            PRODUCTION_ORIGINS
                .iter()
                .any(|allowed| bytes == allowed.as_bytes())
                || state
                    .dev_origin
                    .as_deref()
                    .is_some_and(|allowed| bytes == allowed.as_bytes())
        }
        (Some(_), Some(_)) => false,
    };

    if !valid {
        return error_response(ErrorCode::Forbidden, "invalid origin");
    }

    next.run(req).await
}

async fn enforce_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if req.uri().path() == "/api/meta" {
        return next.run(req).await;
    }

    let mut values = req.headers().get_all(AUTHORIZATION).iter();
    let valid = match (values.next(), values.next()) {
        (Some(value), None) => match value.as_bytes().strip_prefix(b"Bearer ") {
            Some(presented) => bool::from(presented.ct_eq(state.token.as_bytes())),
            None => false,
        },
        _ => false,
    };

    if !valid {
        return error_response(ErrorCode::Unauthorized, "unauthorized");
    }

    next.run(req).await
}

async fn limit_body(req: Request, next: Next) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return error_response(ErrorCode::InvalidCommand, "request body too large");
        }
    };
    let req = Request::from_parts(parts, Body::from(bytes));
    next.run(req).await
}

async fn enforce_content_type(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let is_mutation = matches!(
        method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );

    if is_mutation && req.uri().path() != "/api/meta" {
        let mut values = req.headers().get_all(CONTENT_TYPE).iter();
        let valid = match (values.next(), values.next()) {
            (Some(value), None) => value.to_str().is_ok_and(is_json_media_type),
            _ => false,
        };
        if !valid {
            return error_response(
                ErrorCode::InvalidCommand,
                "content-type must be application/json",
            );
        }
    }

    next.run(req).await
}

fn is_json_media_type(value: &str) -> bool {
    value
        .split(';')
        .next()
        .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("application/json"))
}

async fn not_found() -> Response {
    error_response(ErrorCode::NotFound, "not found")
}

async fn method_not_allowed() -> Response {
    error_response(ErrorCode::InvalidCommand, "method not allowed")
}

fn error_response(code: ErrorCode, message: &str) -> Response {
    let status = status_for_code(&code);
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

fn status_for_code(code: &ErrorCode) -> StatusCode {
    match code {
        ErrorCode::InvalidCommand => StatusCode::BAD_REQUEST,
        ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorCode::Forbidden => StatusCode::FORBIDDEN,
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::Conflict => StatusCode::CONFLICT,
        ErrorCode::ProtocolIncompatible => StatusCode::UPGRADE_REQUIRED,
        ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
