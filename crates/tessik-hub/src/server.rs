//! Loopback HTTP API server for the Tessik Hub.
//!
//! The server binds exclusively to `127.0.0.1` and enforces, in order, an
//! exact `Host` header, the exact `Origin` allowlist, an optional protocol
//! major-version match on HTTP requests, bearer authentication (except
//! `GET /api/meta`), the 1 MiB body cap, and JSON-only mutation content types.
//! No CORS headers, cookies, or query-string tokens exist.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, RawQuery, Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tessik_contract::{
    Card, CardRevision, CardSnapshot, Command, CommandRequest, CommandResponse, ErrorBody,
    ErrorCode, ErrorEnvelope, Event, EventsResponse, HubNameSet, MetaResponse, PROTOCOL_VERSION,
    PROTOCOL_VERSION_HEADER, Sequence, Settings, Snapshot, protocol_major_matches,
};
use tessik_core::{
    DEFAULT_EVENTS_LIMIT, MAX_EVENTS_LIMIT, MAX_HTTP_BODY_BYTES, validate_command_id,
    validate_hub_name,
};
use tessik_store::{EventsQuery, Store, StoreError, StoredCard, StoredCardRevision, StoredEvent};
use time::OffsetDateTime;
use time::format_description::{self, OwnedFormatItem};

use crate::logging::{HubLogger, RequestId};
use crate::publisher::EventPublisher;

/// Exact production Tauri origins accepted in addition to a configured dev
/// origin.
const PRODUCTION_ORIGINS: [&str; 2] = ["tauri://localhost", "http://tauri.localhost"];
/// Broadcast channel capacity for committed event fan-out.
const EVENT_PUBLISHER_CAPACITY: usize = 1024;
/// Fixed UTC millisecond format for contract timestamps.
static TIMESTAMP_FORMAT: LazyLock<Option<OwnedFormatItem>> = LazyLock::new(|| {
    format_description::parse_owned::<2>(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
    )
    .ok()
});

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) boot_hub_name: String,
    pub(crate) token: String,
    pub(crate) dev_origin: Option<String>,
    pub(crate) expected_host: String,
    pub(crate) store: Store,
    pub(crate) publisher: EventPublisher,
    pub(crate) logger: Arc<HubLogger>,
    /// Serializes command commit and broadcast so concurrent commands publish
    /// in ascending sequence order with gap-free WebSocket handoff.
    pub(crate) command_lock: Arc<tokio::sync::Mutex<()>>,
}

/// Bind a loopback TCP listener on `127.0.0.1:<port>` and return it together
/// with the actual bound port (useful when `port` is `0`).
pub async fn bind_loopback(port: u16) -> io::Result<(tokio::net::TcpListener, u16)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let actual_port = listener.local_addr()?.port();
    Ok((listener, actual_port))
}

/// Configuration for [`serve`].
pub struct ServeParams {
    /// Actual port the listener is bound to; used to validate the exact
    /// `Host` header on every request.
    pub port: u16,
    pub hub_name: String,
    pub token: String,
    pub dev_origin: Option<String>,
    pub store: Store,
    pub logger: Arc<HubLogger>,
}

/// Serve the Hub HTTP API on `listener` until `shutdown` resolves.
pub async fn serve(
    listener: tokio::net::TcpListener,
    params: ServeParams,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let state = AppState {
        boot_hub_name: params.hub_name,
        token: params.token,
        dev_origin: params.dev_origin,
        expected_host: format!("127.0.0.1:{}", params.port),
        store: params.store,
        publisher: EventPublisher::new(EVENT_PUBLISHER_CAPACITY),
        logger: params.logger,
        command_lock: Arc::new(tokio::sync::Mutex::new(())),
    };

    // Layers run in reverse registration order: last added is outermost.
    let app = Router::new()
        .route("/api/meta", get(meta))
        .route("/api/snapshot", get(snapshot))
        .route("/api/events", get(events))
        .route("/api/cards/{cardId}", get(card_detail))
        .route(
            "/api/cards/{cardId}/revisions/{revisionId}",
            get(card_revision),
        )
        .route("/api/commands", post(commands))
        .route("/ws", get(crate::ws::ws_handler))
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
            enforce_protocol_version,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_origin,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), enforce_host))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_context,
        ))
        .with_state(state);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

async fn request_context(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let request_id = RequestId::generate();
    req.extensions_mut().insert(request_id.clone());
    let method = req.method().as_str().to_owned();
    // Store only the path; query strings are deliberately never logged.
    let path = req.uri().path().to_owned();
    let response = next.run(req).await;
    let status = response.status().as_u16();
    let _ = state
        .logger
        .log_http_request(&request_id, &method, &path, status);
    response
}

fn request_id_from_request(req: &Request) -> RequestId {
    req.extensions()
        .get::<RequestId>()
        .cloned()
        .unwrap_or_else(RequestId::generate)
}

async fn meta(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let store = state.store.clone();
    let data = match tokio::task::spawn_blocking(move || store.snapshot()).await {
        Ok(Ok(data)) => data,
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    let settings = match settings_from_raw(&data.settings) {
        Ok(settings) => settings,
        Err(()) => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };

    Json(MetaResponse {
        hub_name: effective_hub_name(&state.boot_hub_name, &settings),
        protocol_version: PROTOCOL_VERSION.to_string(),
    })
    .into_response()
}

async fn snapshot(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let store = state.store.clone();
    let data = match tokio::task::spawn_blocking(move || store.snapshot()).await {
        Ok(Ok(data)) => data,
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };

    let seq = match Sequence::try_from(data.seq) {
        Ok(seq) => seq,
        Err(_) => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    let settings = match settings_from_raw(&data.settings) {
        Ok(settings) => settings,
        Err(()) => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    let mut cards = Vec::with_capacity(data.cards.len());
    for stored_card in data.cards {
        match card_snapshot_from_stored(stored_card) {
            Ok(card) => cards.push(card),
            Err(()) => return error_response(ErrorCode::Internal, "internal error", &request_id),
        }
    }

    Json(Snapshot {
        protocol_version: PROTOCOL_VERSION.to_string(),
        record_id: data.record_id,
        seq,
        hub_name: effective_hub_name(&state.boot_hub_name, &settings),
        projects: Vec::new(),
        tasks: Vec::new(),
        drones: Vec::new(),
        sessions: Vec::new(),
        cards,
        settings,
        devices: Vec::new(),
        standing_directions: Vec::new(),
    })
    .into_response()
}

async fn events(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let query = match parse_events_query(raw_query.as_deref()) {
        Ok(query) => query,
        Err(message) => {
            return error_response(ErrorCode::InvalidCommand, message, &request_id);
        }
    };

    let store = state.store.clone();
    let stored = match tokio::task::spawn_blocking(move || store.events(&query)).await {
        Ok(Ok(stored)) => stored,
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };

    let mut events = Vec::with_capacity(stored.len());
    for stored_event in stored {
        match event_from_stored(stored_event) {
            Ok(event) => events.push(event),
            Err(()) => {
                return error_response(ErrorCode::Internal, "internal error", &request_id);
            }
        }
    }

    Json(EventsResponse { events }).into_response()
}

async fn card_detail(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    Path(card_id): Path<String>,
) -> Response {
    let store = state.store.clone();
    let stored = match tokio::task::spawn_blocking(move || store.card_by_id(&card_id)).await {
        Ok(Ok(Some(card))) => card,
        Ok(Ok(None)) => return error_response(ErrorCode::NotFound, "not found", &request_id),
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    match card_from_stored(stored) {
        Ok(card) => Json(card).into_response(),
        Err(()) => error_response(ErrorCode::Internal, "internal error", &request_id),
    }
}

async fn card_revision(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    Path((card_id, revision_id)): Path<(String, String)>,
) -> Response {
    let store = state.store.clone();
    let stored = match tokio::task::spawn_blocking(move || {
        store.card_revision(&card_id, &revision_id)
    })
    .await
    {
        Ok(Ok(Some(revision))) => revision,
        Ok(Ok(None)) => return error_response(ErrorCode::NotFound, "not found", &request_id),
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    match revision_from_stored(stored) {
        Ok(revision) => Json(revision).into_response(),
        Err(()) => error_response(ErrorCode::Internal, "internal error", &request_id),
    }
}

fn effective_hub_name(boot_hub_name: &str, settings: &Settings) -> String {
    settings
        .hub_name
        .clone()
        .unwrap_or_else(|| boot_hub_name.to_string())
}

async fn commands(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    payload: Result<Json<CommandRequest>, JsonRejection>,
) -> Response {
    let Json(request) = match payload {
        Ok(payload) => payload,
        Err(_) => {
            return error_response(
                ErrorCode::InvalidCommand,
                "invalid command request",
                &request_id,
            );
        }
    };

    match execute_command(&state, request).await {
        Ok(response) => Json(response).into_response(),
        Err((code, message)) => error_response(code, message, &request_id),
    }
}

async fn execute_command(
    state: &AppState,
    request: CommandRequest,
) -> Result<CommandResponse, (ErrorCode, &'static str)> {
    let command_id = request.command_id;
    validate_command_id(&command_id)
        .map_err(|error| (ErrorCode::InvalidCommand, error.message()))?;

    let hub_name = match &request.command {
        Command::SetHubName(HubNameSet { hub_name }) => hub_name.clone(),
    };
    validate_hub_name(&hub_name).map_err(|error| (ErrorCode::InvalidCommand, error.message()))?;

    // Held across commit and publication so concurrent commands broadcast in
    // ascending sequence order, keeping WebSocket live handoff gap-free.
    let _command_guard = state.command_lock.lock().await;

    let payload_hash =
        payload_hash(&request.command).ok_or((ErrorCode::Internal, "internal error"))?;
    let created_at_ms = current_epoch_ms().ok_or((ErrorCode::Internal, "internal error"))?;

    let store = state.store.clone();
    let store_command_id = command_id.clone();
    let store_hub_name = hub_name;
    let outcome = match tokio::task::spawn_blocking(move || {
        store.set_hub_name(
            &store_command_id,
            &payload_hash,
            &store_hub_name,
            created_at_ms,
        )
    })
    .await
    {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(StoreError::Conflict)) => {
            return Err((
                ErrorCode::Conflict,
                "commandId already used with a different payload",
            ));
        }
        _ => return Err((ErrorCode::Internal, "internal error")),
    };

    let mut events = Vec::with_capacity(outcome.committed_events.len());
    for stored_event in outcome.committed_events {
        let event = event_from_stored(stored_event)
            .map_err(|()| (ErrorCode::Internal, "internal error"))?;
        events.push(event);
    }
    for event in events {
        state.publisher.publish(event);
    }

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

fn payload_hash(command: &Command) -> Option<String> {
    let canonical = serde_json::to_string(command).ok()?;
    let digest = Sha256::digest(canonical.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Some(encoded)
}

fn current_epoch_ms() -> Option<i64> {
    let now = OffsetDateTime::now_utc();
    let millis = now.unix_timestamp_nanos() / 1_000_000;
    i64::try_from(millis).ok()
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

pub(crate) fn event_from_stored(stored: StoredEvent) -> Result<Event, ()> {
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

fn card_from_stored(stored: StoredCard) -> Result<Card, ()> {
    Ok(Card {
        id: stored.id,
        project_id: stored.project_id,
        task_id: stored.task_id,
        drone_id: stored.drone_id,
        session_id: stored.session_id,
        author: stored.author,
        title: stored.title,
        status: stored.status,
        current_revision_id: stored.current_revision_id,
        actions: stored.actions,
        read_at: optional_timestamp_ms(stored.read_at_ms)?,
        answered_at: optional_timestamp_ms(stored.answered_at_ms)?,
        withdrawn_at: optional_timestamp_ms(stored.withdrawn_at_ms)?,
        created_at: format_timestamp_ms(stored.created_at_ms).ok_or(())?,
        updated_at: format_timestamp_ms(stored.updated_at_ms).ok_or(())?,
    })
}

fn card_snapshot_from_stored(stored: StoredCard) -> Result<CardSnapshot, ()> {
    Ok(CardSnapshot {
        id: stored.id,
        project_id: stored.project_id,
        task_id: stored.task_id,
        drone_id: stored.drone_id,
        session_id: stored.session_id,
        author: stored.author,
        title: stored.title,
        status: stored.status,
        current_revision_id: stored.current_revision_id,
        actions: stored.actions,
        read_at: optional_timestamp_ms(stored.read_at_ms)?,
        answered_at: optional_timestamp_ms(stored.answered_at_ms)?,
        withdrawn_at: optional_timestamp_ms(stored.withdrawn_at_ms)?,
        created_at: format_timestamp_ms(stored.created_at_ms).ok_or(())?,
        updated_at: format_timestamp_ms(stored.updated_at_ms).ok_or(())?,
    })
}

fn revision_from_stored(stored: StoredCardRevision) -> Result<CardRevision, ()> {
    Ok(CardRevision {
        revision_id: stored.revision_id,
        card_id: stored.card_id,
        body: stored.body,
        sha256: stored.sha256,
        revision_number: Sequence::try_from(stored.revision_number).map_err(|_| ())?,
        created_at: format_timestamp_ms(stored.created_at_ms).ok_or(())?,
    })
}

fn optional_timestamp_ms(millis: Option<i64>) -> Result<Option<String>, ()> {
    match millis {
        None => Ok(None),
        Some(millis) => format_timestamp_ms(millis).map(Some).ok_or(()),
    }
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

fn is_ws_path(path: &str) -> bool {
    path == "/ws"
}

pub(crate) fn host_header_valid(headers: &HeaderMap, expected_host: &str) -> bool {
    let mut hosts = headers.get_all(HOST).iter();
    match (hosts.next(), hosts.next()) {
        (Some(value), None) => value.as_bytes() == expected_host.as_bytes(),
        _ => false,
    }
}

pub(crate) fn origin_header_valid(headers: &HeaderMap, dev_origin: Option<&str>) -> bool {
    let mut origins = headers.get_all(ORIGIN).iter();
    match (origins.next(), origins.next()) {
        (None, _) => true,
        (Some(value), None) => {
            let bytes = value.as_bytes();
            PRODUCTION_ORIGINS
                .iter()
                .any(|allowed| bytes == allowed.as_bytes())
                || dev_origin.is_some_and(|allowed| bytes == allowed.as_bytes())
        }
        (Some(_), Some(_)) => false,
    }
}

pub(crate) fn authorization_header_valid(headers: &HeaderMap, token: &str) -> bool {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => match value.as_bytes().strip_prefix(b"Bearer ") {
            Some(presented) => bool::from(presented.ct_eq(token.as_bytes())),
            None => false,
        },
        _ => false,
    }
}

async fn enforce_host(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if is_ws_path(req.uri().path()) {
        return next.run(req).await;
    }

    if !host_header_valid(req.headers(), &state.expected_host) {
        let request_id = request_id_from_request(&req);
        return error_response(ErrorCode::Forbidden, "invalid host", &request_id);
    }

    next.run(req).await
}

async fn enforce_origin(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if is_ws_path(req.uri().path()) {
        return next.run(req).await;
    }

    if !origin_header_valid(req.headers(), state.dev_origin.as_deref()) {
        let request_id = request_id_from_request(&req);
        return error_response(ErrorCode::Forbidden, "invalid origin", &request_id);
    }

    next.run(req).await
}

async fn enforce_protocol_version(req: Request, next: Next) -> Response {
    if is_ws_path(req.uri().path()) {
        return next.run(req).await;
    }

    let mut values = req.headers().get_all(PROTOCOL_VERSION_HEADER).iter();
    let compatible = match (values.next(), values.next()) {
        (None, _) => true,
        (Some(value), None) => value.to_str().is_ok_and(protocol_major_matches),
        (Some(_), Some(_)) => false,
    };
    if !compatible {
        let request_id = request_id_from_request(&req);
        let message =
            format!("protocol version incompatible; Hub protocol version is {PROTOCOL_VERSION}");
        return error_response(ErrorCode::ProtocolIncompatible, &message, &request_id);
    }

    next.run(req).await
}

async fn enforce_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if is_ws_path(req.uri().path()) || req.uri().path() == "/api/meta" {
        return next.run(req).await;
    }

    if !authorization_header_valid(req.headers(), &state.token) {
        let request_id = request_id_from_request(&req);
        return error_response(ErrorCode::Unauthorized, "unauthorized", &request_id);
    }

    next.run(req).await
}

async fn limit_body(req: Request, next: Next) -> Response {
    if is_ws_path(req.uri().path()) {
        return next.run(req).await;
    }

    let request_id = request_id_from_request(&req);
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_HTTP_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return error_response(
                ErrorCode::InvalidCommand,
                "request body too large",
                &request_id,
            );
        }
    };
    let req = Request::from_parts(parts, Body::from(bytes));
    next.run(req).await
}

async fn enforce_content_type(req: Request, next: Next) -> Response {
    if is_ws_path(req.uri().path()) {
        return next.run(req).await;
    }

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
            let request_id = request_id_from_request(&req);
            return error_response(
                ErrorCode::InvalidCommand,
                "content-type must be application/json",
                &request_id,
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

async fn not_found(Extension(request_id): Extension<RequestId>) -> Response {
    error_response(ErrorCode::NotFound, "not found", &request_id)
}

async fn method_not_allowed(Extension(request_id): Extension<RequestId>) -> Response {
    error_response(ErrorCode::InvalidCommand, "method not allowed", &request_id)
}

fn error_response(code: ErrorCode, message: &str, request_id: &RequestId) -> Response {
    let status = status_for_code(&code);
    let envelope = ErrorEnvelope {
        error: ErrorBody {
            code,
            message: message.to_string(),
            request_id: Some(request_id.as_str().to_string()),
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
        ErrorCode::UnsupportedTopic => StatusCode::BAD_REQUEST,
        ErrorCode::SubscriptionLimit => StatusCode::BAD_REQUEST,
        ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tessik_contract::{ActorKind, CommandResult, EVENT_HUB_NAME_SET, EventActor, EventPayload};

    fn test_command(command_id: &str, hub_name: &str) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::SetHubName(HubNameSet {
                hub_name: hub_name.to_string(),
            }),
        }
    }

    fn test_state(dir: &tempfile::TempDir) -> (AppState, Store) {
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let logger = Arc::new(HubLogger::open(dir.path()).expect("open test logger"));
        let state = AppState {
            boot_hub_name: "Tessik".to_string(),
            token: "token".to_string(),
            dev_origin: None,
            expected_host: "127.0.0.1:0".to_string(),
            store: store.clone(),
            publisher: EventPublisher::new(EVENT_PUBLISHER_CAPACITY),
            logger,
            command_lock: Arc::new(tokio::sync::Mutex::new(())),
        };
        (state, store)
    }

    #[tokio::test]
    async fn set_hub_name_commits_publishes_and_replays_idempotently() {
        let dir = tempdir().expect("create tempdir");
        let (state, store) = test_state(&dir);
        let mut receiver = state.publisher.subscribe();

        let response = execute_command(&state, test_command("cmd-1", "Studio"))
            .await
            .expect("command succeeds");
        assert_eq!(response.command_id, "cmd-1");
        assert_eq!(
            response.result,
            CommandResult::HubNameSet(HubNameSet {
                hub_name: "Studio".to_string(),
            })
        );

        let event = receiver.try_recv().expect("one committed event published");
        let snapshot = store.snapshot().expect("snapshot after command");
        assert_eq!(snapshot.seq, 1);
        assert_eq!(u64::from(event.seq), snapshot.seq);
        assert_eq!(event.event_type, EVENT_HUB_NAME_SET);
        assert_eq!(
            event.actor,
            EventActor {
                kind: ActorKind::Host
            }
        );
        assert_eq!(
            event.payload,
            EventPayload::from_hub_name_set(&HubNameSet {
                hub_name: "Studio".to_string(),
            })
        );
        assert_eq!(
            snapshot.settings.get("hub_name"),
            Some(&serde_json::Value::String("Studio".to_string()))
        );
        let stored = store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("read committed event");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].seq, 1);
        assert_eq!(stored[0].event_type, "hub_name_set");
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));

        let replay = execute_command(&state, test_command("cmd-1", "Studio"))
            .await
            .expect("replay returns stored result");
        assert_eq!(replay, response);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.snapshot().expect("snapshot after replay").seq, 1);

        let conflict = execute_command(&state, test_command("cmd-1", "Other"))
            .await
            .expect_err("different payload conflicts");
        assert_eq!(conflict.0, ErrorCode::Conflict);
        assert_eq!(
            conflict.1,
            "commandId already used with a different payload"
        );
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        let snapshot = store.snapshot().expect("snapshot after conflict");
        assert_eq!(snapshot.seq, 1);
        assert_eq!(
            snapshot.settings.get("hub_name"),
            Some(&serde_json::Value::String("Studio".to_string()))
        );

        let empty_id = execute_command(&state, test_command("   ", "Other"))
            .await
            .expect_err("blank command id rejected");
        assert_eq!(empty_id.0, ErrorCode::InvalidCommand);
        assert_eq!(empty_id.1, "commandId must not be empty");
        let empty_name = execute_command(&state, test_command("cmd-2", "  "))
            .await
            .expect_err("blank hub name rejected");
        assert_eq!(empty_name.0, ErrorCode::InvalidCommand);
        assert_eq!(empty_name.1, "hub name must not be empty");
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        let snapshot = store
            .snapshot()
            .expect("snapshot after validation failures");
        assert_eq!(snapshot.seq, 1);
        assert_eq!(
            snapshot.settings.get("hub_name"),
            Some(&serde_json::Value::String("Studio".to_string()))
        );
    }
}
