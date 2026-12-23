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
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Extension, Path, RawQuery, Request, State};
use axum::http::header::{
    ACCEPT_RANGES, AUTHORIZATION, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH,
    CONTENT_RANGE, CONTENT_TYPE, ETAG, HOST, ORIGIN, RANGE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tessik_contract::{
    AnswerCard, CARD_EFFECT_ERROR_MAX_BYTES, Card, CardAnswer, CardEffect, CardEffectFailure,
    CardEffectSucceeded, CardMessage, CardMessagesResponse, CardResolutionResult, CardRevision,
    CardSnapshot, ClearRoleOverride, Command, CommandRequest, CommandResponse, ErrorBody,
    ErrorCode, ErrorEnvelope, Event, EventsResponse, HubNameSet, MarkCardRead, MetaResponse,
    ModelRole, PROTOCOL_VERSION, PROTOCOL_VERSION_HEADER, Provider, ProviderStatus,
    ProviderVerification, ReplyToCard, RoleAssignment, Sequence, SetRoleOverride, Settings,
    Snapshot, WithdrawCard, protocol_major_matches,
};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{
    Artifact, CardActionSource, DEFAULT_CARD_MESSAGES_LIMIT, DEFAULT_EVENTS_LIMIT,
    MAX_CARD_MESSAGES_LIMIT, MAX_EVENTS_LIMIT, MAX_HTTP_BODY_BYTES, parse_model_role_overrides,
    resolve_model_roles, validate_command_id, validate_hub_name, validate_role_override,
    validate_role_override_role,
};
use tessik_store::{
    AnswerCardInput, AnswerCardPreparation, CardMessagesQuery, ClearRoleOverrideInput, EventsQuery,
    MarkCardReadInput, ReplyCardInput, SetRoleOverrideInput, Store, StoreError, StoredCard,
    StoredCardMessage, StoredCardRevision, StoredEvent, WithdrawCardInput,
};
use time::OffsetDateTime;
use time::format_description::{self, OwnedFormatItem};

use crate::artifacts::ArtifactStore;
use crate::effects::{HostEffectContext, HostEffectError, HostEffectHandler};
use crate::error::HubError;
use crate::logging::{HubLogger, RequestId};
use crate::publisher::EventPublisher;
use crate::runtime::RuntimeState;

/// Exact production Tauri origins accepted in addition to a configured dev
/// origin.
const PRODUCTION_ORIGINS: [&str; 2] = ["tauri://localhost", "http://tauri.localhost"];
/// Chat providers in projection order together with their keychain accounts.
const CHAT_PROVIDERS: [(Provider, &str); 2] = [
    (Provider::Deepseek, Provider::Deepseek.as_str()),
    (Provider::Zai, Provider::Zai.as_str()),
];
const CHAT_PROVIDER_COUNT: usize = CHAT_PROVIDERS.len();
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
    pub(crate) artifacts: ArtifactStore,
    pub(crate) publisher: EventPublisher,
    pub(crate) logger: Arc<HubLogger>,
    pub(crate) effect_handler: Arc<dyn HostEffectHandler>,
    pub(crate) runtime: RuntimeState,
    pub(crate) keychain: Arc<dyn Keychain + Send + Sync>,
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
    pub artifacts: ArtifactStore,
    pub logger: Arc<HubLogger>,
    pub effect_handler: Arc<dyn HostEffectHandler>,
    /// OMP runtime availability resolved once from the cached startup probe.
    pub runtime: RuntimeState,
    /// Keychain seam used to derive provider `configured` presence.
    pub keychain: Arc<dyn Keychain + Send + Sync>,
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
        artifacts: params.artifacts,
        publisher: EventPublisher::new(EVENT_PUBLISHER_CAPACITY),
        logger: params.logger,
        effect_handler: params.effect_handler,
        runtime: params.runtime,
        keychain: params.keychain,
        command_lock: Arc::new(tokio::sync::Mutex::new(())),
    };
    state
        .logger
        .log_runtime_probe(&state.runtime)
        .map_err(|err| io::Error::other(err.to_string()))?;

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
        .route("/api/cards/{cardId}/messages", get(card_messages))
        .route("/api/artifacts/{artifactId}", get(artifact))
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
    let hub_name = match stored_hub_name(&data.settings) {
        Ok(Some(name)) => name,
        Ok(None) => state.boot_hub_name.clone(),
        Err(()) => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };

    Json(MetaResponse {
        hub_name,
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
    let settings = match settings_for_state(&state, &data.settings).await {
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

async fn card_messages(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let Path(card_id) = match path {
        Ok(path) => path,
        Err(_) => return error_response(ErrorCode::NotFound, "not found", &request_id),
    };
    let query = match parse_card_messages_query(raw_query.as_deref()) {
        Ok(query) => query,
        Err(message) => {
            return error_response(ErrorCode::InvalidCommand, message, &request_id);
        }
    };

    let store = state.store.clone();
    let stored =
        match tokio::task::spawn_blocking(move || store.card_messages(&card_id, &query)).await {
            Ok(Ok(page)) => page,
            Ok(Err(StoreError::NotFound)) => {
                return error_response(ErrorCode::NotFound, "not found", &request_id);
            }
            Ok(Err(StoreError::InvalidInput(message))) => {
                return error_response(ErrorCode::InvalidCommand, &message, &request_id);
            }
            _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
        };

    let mut messages = Vec::with_capacity(stored.messages.len());
    for stored_message in stored.messages {
        match card_message_from_stored(stored_message) {
            Ok(message) => messages.push(message),
            Err(()) => {
                return error_response(ErrorCode::Internal, "internal error", &request_id);
            }
        }
    }

    Json(CardMessagesResponse {
        messages,
        has_more: stored.has_more,
    })
    .into_response()
}

/// Longest accepted artifact identifier path segment.
const ARTIFACT_ID_MAX_LEN: usize = 128;

enum ArtifactRangeOutcome {
    Full,
    Partial { start: u64, end_inclusive: u64 },
    Unsatisfiable,
}

async fn artifact(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    path: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
) -> Response {
    let Path(artifact_id) = match path {
        Ok(path) => path,
        Err(_) => return error_response(ErrorCode::NotFound, "not found", &request_id),
    };
    if !valid_artifact_id(&artifact_id) {
        return error_response(ErrorCode::NotFound, "not found", &request_id);
    }

    let metadata = {
        let store = state.artifacts.clone();
        let lookup_id = artifact_id.clone();
        match tokio::task::spawn_blocking(move || store.metadata_by_id(&lookup_id)).await {
            Ok(Ok(metadata)) => metadata,
            Ok(Err(error)) => return artifact_error_response(error, &request_id),
            Err(_) => return error_response(ErrorCode::Internal, "internal error", &request_id),
        }
    };

    let Ok(total_len) = u64::try_from(metadata.byte_size) else {
        return error_response(ErrorCode::Internal, "internal error", &request_id);
    };
    let Some(content_type) = artifact_content_type(&metadata) else {
        return error_response(ErrorCode::Internal, "internal error", &request_id);
    };
    let filename = artifact_disposition(&metadata.original_filename);
    let disposition = match HeaderValue::from_str(&filename) {
        Ok(value) => value,
        Err(_) => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", metadata.sha256)) else {
        return error_response(ErrorCode::Internal, "internal error", &request_id);
    };

    match requested_artifact_range(&headers, total_len) {
        ArtifactRangeOutcome::Unsatisfiable => unsatisfiable_range_response(total_len, &request_id),
        ArtifactRangeOutcome::Full => {
            let store = state.artifacts.clone();
            let verified =
                match tokio::task::spawn_blocking(move || store.read_verified_by_id(&artifact_id))
                    .await
                {
                    Ok(Ok(verified)) => verified,
                    Ok(Err(error)) => return artifact_error_response(error, &request_id),
                    Err(_) => {
                        return error_response(ErrorCode::Internal, "internal error", &request_id);
                    }
                };
            build_artifact_response(
                StatusCode::OK,
                verified.bytes,
                content_type,
                disposition,
                etag,
                None,
                &request_id,
            )
        }
        ArtifactRangeOutcome::Partial {
            start,
            end_inclusive,
        } => {
            let store = state.artifacts.clone();
            let verified = match tokio::task::spawn_blocking(move || {
                store.read_verified_range_by_id(&artifact_id, start, end_inclusive)
            })
            .await
            {
                Ok(Ok(verified)) => verified,
                Ok(Err(error)) => return artifact_error_response(error, &request_id),
                Err(_) => {
                    return error_response(ErrorCode::Internal, "internal error", &request_id);
                }
            };
            let content_range = format!(
                "bytes {}-{}/{}",
                verified.start, verified.end_inclusive, verified.total_bytes
            );
            build_artifact_response(
                StatusCode::PARTIAL_CONTENT,
                verified.bytes,
                content_type,
                disposition,
                etag,
                Some(content_range),
                &request_id,
            )
        }
    }
}

fn valid_artifact_id(artifact_id: &str) -> bool {
    !artifact_id.is_empty()
        && artifact_id.len() <= ARTIFACT_ID_MAX_LEN
        && artifact_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn artifact_error_response(error: HubError, request_id: &RequestId) -> Response {
    match error {
        HubError::ArtifactNotFound(_) => {
            error_response(ErrorCode::NotFound, "not found", request_id)
        }
        _ => error_response(ErrorCode::Internal, "internal error", request_id),
    }
}

fn artifact_content_type(metadata: &Artifact) -> Option<HeaderValue> {
    let media_type = metadata.media_type.as_str();
    if media_type.trim().is_empty()
        || media_type
            .bytes()
            .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
    {
        return None;
    }
    HeaderValue::from_str(media_type).ok()
}

fn artifact_disposition(original_filename: &str) -> String {
    let mut sanitized = String::with_capacity(original_filename.len());
    for ch in original_filename.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | ' ' | '(' | ')' | '+') {
            sanitized.push(ch);
        } else {
            sanitized.push('_');
        }
    }
    let trimmed = sanitized.trim();
    let name = if trimmed.is_empty() {
        "artifact"
    } else {
        trimmed
    };
    format!("attachment; filename=\"{name}\"")
}

fn requested_artifact_range(headers: &HeaderMap, total_len: u64) -> ArtifactRangeOutcome {
    let mut values = headers.get_all(RANGE).iter();
    match (values.next(), values.next()) {
        (None, _) => ArtifactRangeOutcome::Full,
        (Some(value), None) => match value.to_str() {
            Ok(raw) => parse_byte_range(raw, total_len),
            Err(_) => ArtifactRangeOutcome::Unsatisfiable,
        },
        (Some(_), Some(_)) => ArtifactRangeOutcome::Unsatisfiable,
    }
}

fn parse_byte_range(raw: &str, total_len: u64) -> ArtifactRangeOutcome {
    let raw = raw.trim();
    if raw.len() < 6 || !raw.as_bytes()[..6].eq_ignore_ascii_case(b"bytes=") {
        return ArtifactRangeOutcome::Unsatisfiable;
    }
    let remainder = &raw[6..];
    if remainder.contains(',') {
        return ArtifactRangeOutcome::Unsatisfiable;
    }
    let Some((start_text, end_text)) = remainder.split_once('-') else {
        return ArtifactRangeOutcome::Unsatisfiable;
    };
    let start_text = start_text.trim();
    let end_text = end_text.trim();
    if start_text.is_empty() {
        let Some(suffix_len) = parse_range_digits(end_text) else {
            return ArtifactRangeOutcome::Unsatisfiable;
        };
        if suffix_len == 0 || total_len == 0 {
            return ArtifactRangeOutcome::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix_len);
        return ArtifactRangeOutcome::Partial {
            start,
            end_inclusive: total_len - 1,
        };
    }
    let Some(start) = parse_range_digits(start_text) else {
        return ArtifactRangeOutcome::Unsatisfiable;
    };
    if start >= total_len {
        return ArtifactRangeOutcome::Unsatisfiable;
    }
    let end_inclusive = if end_text.is_empty() {
        total_len - 1
    } else {
        let Some(end) = parse_range_digits(end_text) else {
            return ArtifactRangeOutcome::Unsatisfiable;
        };
        if end < start {
            return ArtifactRangeOutcome::Unsatisfiable;
        }
        end.min(total_len - 1)
    };
    ArtifactRangeOutcome::Partial {
        start,
        end_inclusive,
    }
}

fn parse_range_digits(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

fn unsatisfiable_range_response(total_len: u64, request_id: &RequestId) -> Response {
    let mut response = error_response(
        ErrorCode::RangeNotSatisfiable,
        "range not satisfiable",
        request_id,
    );
    if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
        response.headers_mut().insert(CONTENT_RANGE, value);
    }
    response
}

fn build_artifact_response(
    status: StatusCode,
    body: Vec<u8>,
    content_type: HeaderValue,
    disposition: HeaderValue,
    etag: HeaderValue,
    content_range: Option<String>,
    request_id: &RequestId,
) -> Response {
    let Ok(content_length) = HeaderValue::from_str(&body.len().to_string()) else {
        return error_response(ErrorCode::Internal, "internal error", request_id);
    };
    let content_range = match content_range {
        Some(range) => match HeaderValue::from_str(&range) {
            Ok(value) => Some(value),
            Err(_) => return error_response(ErrorCode::Internal, "internal error", request_id),
        },
        None => None,
    };

    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, content_type);
    headers.insert(CONTENT_DISPOSITION, disposition);
    headers.insert(ETAG, etag);
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(CONTENT_LENGTH, content_length);
    if let Some(content_range) = content_range {
        headers.insert(CONTENT_RANGE, content_range);
    }
    response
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
        Err((code, message)) => error_response(code, &message, &request_id),
    }
}

async fn execute_command(
    state: &AppState,
    request: CommandRequest,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let command_id = request.command_id;
    validate_command_id(&command_id)
        .map_err(|error| (ErrorCode::InvalidCommand, error.message().to_string()))?;

    let mut validated_role_override: Option<(ModelRole, RoleAssignment)> = None;
    let mut validated_clear_role: Option<ModelRole> = None;
    match &request.command {
        Command::SetHubName(HubNameSet { hub_name }) => {
            validate_hub_name(hub_name)
                .map_err(|error| (ErrorCode::InvalidCommand, error.message().to_string()))?;
        }
        Command::SetRoleOverride(SetRoleOverride {
            role,
            provider,
            model_id,
            thinking_level,
        }) => {
            validated_role_override = Some(
                validate_role_override(
                    role,
                    provider,
                    model_id.as_deref(),
                    thinking_level.as_deref(),
                )
                .map_err(|error| (ErrorCode::InvalidCommand, error.message().to_string()))?,
            );
        }
        Command::ClearRoleOverride(ClearRoleOverride { role }) => {
            validated_clear_role = Some(
                validate_role_override_role(role)
                    .map_err(|error| (ErrorCode::InvalidCommand, error.message().to_string()))?,
            );
        }
        Command::AnswerCard(AnswerCard { .. }) => {}
        Command::WithdrawCard(WithdrawCard { .. }) => {}
        Command::ReplyToCard(ReplyToCard { .. }) => {}
        Command::MarkCardRead(MarkCardRead { .. }) => {}
    }

    // Held across commit and publication so concurrent commands broadcast in
    // ascending sequence order, keeping WebSocket live handoff gap-free.
    let _command_guard = state.command_lock.lock().await;

    let payload_hash = payload_hash(&request.command)
        .ok_or((ErrorCode::Internal, "internal error".to_string()))?;
    let created_at_ms =
        current_epoch_ms().ok_or((ErrorCode::Internal, "internal error".to_string()))?;

    match request.command {
        Command::SetHubName(HubNameSet { hub_name }) => {
            execute_set_hub_name(state, command_id, payload_hash, hub_name, created_at_ms).await
        }
        Command::SetRoleOverride(_) => {
            let (role, assignment) = validated_role_override
                .ok_or((ErrorCode::Internal, "internal error".to_string()))?;
            execute_set_role_override(
                state,
                command_id,
                payload_hash,
                role,
                assignment,
                created_at_ms,
            )
            .await
        }
        Command::ClearRoleOverride(_) => {
            let role =
                validated_clear_role.ok_or((ErrorCode::Internal, "internal error".to_string()))?;
            execute_clear_role_override(state, command_id, payload_hash, role, created_at_ms).await
        }
        Command::AnswerCard(AnswerCard {
            card_id,
            action_id,
            answers,
        }) => {
            execute_answer_card(
                state,
                command_id,
                payload_hash,
                card_id,
                action_id,
                answers.unwrap_or_default(),
                created_at_ms,
            )
            .await
        }
        Command::WithdrawCard(WithdrawCard { card_id }) => {
            execute_withdraw_card(state, command_id, payload_hash, card_id, created_at_ms).await
        }
        Command::ReplyToCard(ReplyToCard { card_id, body }) => {
            execute_reply_to_card(
                state,
                command_id,
                payload_hash,
                card_id,
                body,
                created_at_ms,
            )
            .await
        }
        Command::MarkCardRead(MarkCardRead { card_id }) => {
            execute_mark_card_read(state, command_id, payload_hash, card_id, created_at_ms).await
        }
    }
}

async fn execute_set_hub_name(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    hub_name: String,
    created_at_ms: i64,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let store = state.store.clone();
    let store_command_id = command_id.clone();
    let outcome = match tokio::task::spawn_blocking(move || {
        store.set_hub_name(&store_command_id, &payload_hash, &hub_name, created_at_ms)
    })
    .await
    {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(StoreError::Conflict)) => {
            return Err((
                ErrorCode::Conflict,
                "commandId already used with a different payload".to_string(),
            ));
        }
        _ => return Err((ErrorCode::Internal, "internal error".to_string())),
    };

    publish_committed_events(state, outcome.committed_events)?;

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

async fn execute_set_role_override(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    role: ModelRole,
    assignment: RoleAssignment,
    created_at_ms: i64,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let input = SetRoleOverrideInput {
        command_id: command_id.clone(),
        payload_hash,
        role,
        assignment,
        created_at_ms,
    };
    let store = state.store.clone();
    let outcome = match tokio::task::spawn_blocking(move || store.set_role_override(input)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(StoreError::Conflict)) => {
            return Err((
                ErrorCode::Conflict,
                "commandId already used with a different payload".to_string(),
            ));
        }
        _ => return Err((ErrorCode::Internal, "internal error".to_string())),
    };

    publish_committed_events(state, outcome.committed_events)?;

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

async fn execute_clear_role_override(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    role: ModelRole,
    created_at_ms: i64,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let input = ClearRoleOverrideInput {
        command_id: command_id.clone(),
        payload_hash,
        role,
        created_at_ms,
    };
    let store = state.store.clone();
    let outcome = match tokio::task::spawn_blocking(move || store.clear_role_override(input)).await
    {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(StoreError::Conflict)) => {
            return Err((
                ErrorCode::Conflict,
                "commandId already used with a different payload".to_string(),
            ));
        }
        _ => return Err((ErrorCode::Internal, "internal error".to_string())),
    };

    publish_committed_events(state, outcome.committed_events)?;

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

async fn execute_answer_card(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    card_id: String,
    action_id: String,
    answers: Vec<CardAnswer>,
    created_at_ms: i64,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let store = state.store.clone();
    let prepare_command_id = command_id.clone();
    let prepare_payload_hash = payload_hash.clone();
    let prepare_answers = answers.clone();
    let preparation = match tokio::task::spawn_blocking(move || {
        store.prepare_answer_card(
            &prepare_command_id,
            &prepare_payload_hash,
            &card_id,
            &action_id,
            &prepare_answers,
            CardActionSource::HostChrome,
        )
    })
    .await
    {
        Ok(Ok(preparation)) => preparation,
        Ok(Err(error)) => return Err(map_card_command_store_error(error)),
        Err(_) => return Err((ErrorCode::Internal, "internal error".to_string())),
    };

    let plan = match preparation {
        AnswerCardPreparation::Replay(result) => {
            return Ok(CommandResponse { command_id, result });
        }
        AnswerCardPreparation::Ready(plan) => plan,
    };

    let result = match plan.effect {
        None => CardResolutionResult::ReplyChoice,
        Some(effect) => {
            let context = HostEffectContext {
                card_id: plan.card_id.clone(),
                revision_id: plan.revision_id.clone(),
                action_id: plan.action_id.clone(),
                answers: plan.answers.clone(),
            };
            match dispatch_host_effect(state.effect_handler.as_ref(), effect, &context) {
                Ok(()) => CardResolutionResult::EffectSucceeded(CardEffectSucceeded { effect }),
                Err(error) => CardResolutionResult::EffectFailed(CardEffectFailure {
                    effect,
                    message: normalize_effect_error_message(error.message()),
                }),
            }
        }
    };

    let input = AnswerCardInput {
        command_id: command_id.clone(),
        payload_hash,
        card_id: plan.card_id,
        action_id: plan.action_id,
        answers: plan.answers,
        source: CardActionSource::HostChrome,
        result,
        created_at_ms,
    };
    let store = state.store.clone();
    let outcome = match tokio::task::spawn_blocking(move || store.answer_card(input)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => return Err(map_card_command_store_error(error)),
        Err(_) => return Err((ErrorCode::Internal, "internal error".to_string())),
    };

    publish_committed_events(state, outcome.committed_events)?;

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

fn map_card_command_store_error(error: StoreError) -> (ErrorCode, String) {
    match error {
        StoreError::Conflict => (
            ErrorCode::Conflict,
            "commandId already used with a different payload".to_string(),
        ),
        StoreError::CardNotOpen => (ErrorCode::Conflict, "card is not open".to_string()),
        StoreError::Forbidden => (ErrorCode::Forbidden, "forbidden".to_string()),
        StoreError::NotFound => (ErrorCode::NotFound, "not found".to_string()),
        StoreError::InvalidInput(message) => (ErrorCode::InvalidCommand, message),
        _ => (ErrorCode::Internal, "internal error".to_string()),
    }
}

async fn execute_withdraw_card(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    card_id: String,
    created_at_ms: i64,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let input = WithdrawCardInput {
        command_id: command_id.clone(),
        payload_hash,
        card_id,
        created_at_ms,
    };
    let store = state.store.clone();
    let outcome =
        match tokio::task::spawn_blocking(move || store.withdraw_card_command(input)).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(error)) => return Err(map_card_command_store_error(error)),
            Err(_) => return Err((ErrorCode::Internal, "internal error".to_string())),
        };

    publish_committed_events(state, outcome.committed_events)?;

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

async fn execute_reply_to_card(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    card_id: String,
    body: String,
    created_at_ms: i64,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let input = ReplyCardInput {
        command_id: command_id.clone(),
        payload_hash,
        card_id,
        body,
        created_at_ms,
    };
    let store = state.store.clone();
    let outcome = match tokio::task::spawn_blocking(move || store.reply_card(input)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => return Err(map_card_command_store_error(error)),
        Err(_) => return Err((ErrorCode::Internal, "internal error".to_string())),
    };

    publish_committed_events(state, outcome.committed_events)?;

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

async fn execute_mark_card_read(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    card_id: String,
    created_at_ms: i64,
) -> Result<CommandResponse, (ErrorCode, String)> {
    let input = MarkCardReadInput {
        command_id: command_id.clone(),
        payload_hash,
        card_id,
        created_at_ms,
    };
    let store = state.store.clone();
    let outcome = match tokio::task::spawn_blocking(move || store.mark_card_read(input)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => return Err(map_card_command_store_error(error)),
        Err(_) => return Err((ErrorCode::Internal, "internal error".to_string())),
    };

    publish_committed_events(state, outcome.committed_events)?;

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

fn dispatch_host_effect(
    handler: &dyn HostEffectHandler,
    effect: CardEffect,
    context: &HostEffectContext,
) -> Result<(), HostEffectError> {
    match effect {
        CardEffect::OpenProviderSettings => handler.open_provider_settings(context),
        CardEffect::RetryTurn => handler.retry_turn(context),
        CardEffect::UseOtherProvider => handler.use_other_provider(context),
        CardEffect::StartNewSession => handler.start_new_session(context),
    }
}

fn normalize_effect_error_message(message: &str) -> String {
    const FALLBACK: &str = "effect failed";
    if message.is_empty() {
        return FALLBACK.to_string();
    }
    if message.len() <= CARD_EFFECT_ERROR_MAX_BYTES {
        return message.to_string();
    }
    let mut end = CARD_EFFECT_ERROR_MAX_BYTES;
    while end > 0 && !message.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        return FALLBACK.to_string();
    }
    message[..end].to_string()
}

fn publish_committed_events(
    state: &AppState,
    committed_events: Vec<StoredEvent>,
) -> Result<(), (ErrorCode, String)> {
    let mut events = Vec::with_capacity(committed_events.len());
    for stored_event in committed_events {
        let event = event_from_stored(stored_event)
            .map_err(|()| (ErrorCode::Internal, "internal error".to_string()))?;
        events.push(event);
    }
    for event in events {
        state.publisher.publish(event);
    }
    Ok(())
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

/// Provider key presence derived from the injected keychain seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeychainPresence {
    present: [bool; CHAT_PROVIDER_COUNT],
    unavailable: bool,
}

impl Default for KeychainPresence {
    fn default() -> Self {
        Self {
            present: [false; CHAT_PROVIDER_COUNT],
            unavailable: false,
        }
    }
}

impl KeychainPresence {
    fn unavailable() -> Self {
        Self {
            present: [false; CHAT_PROVIDER_COUNT],
            unavailable: true,
        }
    }

    fn configured(self, provider: Provider) -> bool {
        if self.unavailable {
            return false;
        }
        CHAT_PROVIDERS
            .iter()
            .position(|&(candidate, _)| candidate == provider)
            .is_some_and(|index| self.present[index])
    }
}

/// Probe keychain presence for the chat providers without blocking the async
/// runtime or touching secret values beyond `load`.
fn probe_keychain(keychain: &(dyn Keychain + Send + Sync)) -> KeychainPresence {
    fn probe(keychain: &(dyn Keychain + Send + Sync), account: &str) -> (bool, bool) {
        match keychain.load(account) {
            Ok(_) => (true, false),
            Err(KeychainError::Unavailable) => (false, true),
            Err(_) => (false, false),
        }
    }

    let mut present = [false; CHAT_PROVIDER_COUNT];
    let mut unavailable = false;
    for (index, &(_, account)) in CHAT_PROVIDERS.iter().enumerate() {
        let (found, probe_unavailable) = probe(keychain, account);
        present[index] = found;
        unavailable |= probe_unavailable;
    }
    if unavailable {
        KeychainPresence::unavailable()
    } else {
        KeychainPresence {
            present,
            unavailable: false,
        }
    }
}

/// Probe provider key presence off the async worker threads.
///
/// On Linux the OS keychain backend uses a blocking client that drives its own
/// Tokio runtime; calling it from an async worker panics with a nested-runtime
/// error, and a caught panic would silently project `configured = false`.
async fn keychain_presence(keychain: Arc<dyn Keychain + Send + Sync>) -> KeychainPresence {
    match tokio::task::spawn_blocking(move || probe_keychain(keychain.as_ref())).await {
        Ok(presence) => presence,
        Err(_) => KeychainPresence::unavailable(),
    }
}

async fn settings_for_state(
    state: &AppState,
    raw: &BTreeMap<String, serde_json::Value>,
) -> Result<Settings, ()> {
    let presence = keychain_presence(Arc::clone(&state.keychain)).await;
    settings_from_raw(raw, presence)
}

fn stored_hub_name(raw: &BTreeMap<String, serde_json::Value>) -> Result<Option<String>, ()> {
    match raw.get("hub_name") {
        None => Ok(None),
        Some(serde_json::Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(()),
    }
}

fn settings_from_raw(
    raw: &BTreeMap<String, serde_json::Value>,
    presence: KeychainPresence,
) -> Result<Settings, ()> {
    let hub_name = stored_hub_name(raw)?;
    let model_role_overrides =
        parse_model_role_overrides(raw.get("model_roles")).map_err(|_| ())?;
    let model_roles = resolve_model_roles(&model_role_overrides).map_err(|_| ())?;
    let provider_status = project_provider_status(raw.get("provider_status"), presence)?;
    Ok(Settings {
        hub_name,
        model_roles: Some(model_roles),
        model_role_overrides,
        provider_status,
    })
}

fn project_provider_status(
    raw: Option<&serde_json::Value>,
    presence: KeychainPresence,
) -> Result<Vec<ProviderStatus>, ()> {
    let entries = match raw {
        None => None,
        Some(serde_json::Value::Object(entries)) => Some(entries),
        Some(_) => return Err(()),
    };
    let mut statuses = Vec::with_capacity(CHAT_PROVIDER_COUNT);
    for &(provider, account) in &CHAT_PROVIDERS {
        let stored = match entries.and_then(|entries| entries.get(account)) {
            None => ProviderVerification::Unverified,
            Some(entry) => parse_provider_verification(entry)?,
        };
        let verification = if presence.unavailable {
            ProviderVerification::Unverified
        } else {
            stored
        };
        statuses.push(ProviderStatus {
            provider,
            configured: presence.configured(provider),
            verification,
        });
    }
    Ok(statuses)
}

fn parse_provider_verification(entry: &serde_json::Value) -> Result<ProviderVerification, ()> {
    let object = entry.as_object().ok_or(())?;
    match object.get("verification") {
        None | Some(serde_json::Value::Null) => Ok(ProviderVerification::Unverified),
        Some(serde_json::Value::String(verification)) => match verification.as_str() {
            "verified" => Ok(ProviderVerification::Verified),
            "rejected" => Ok(ProviderVerification::Rejected),
            "unverified" => Ok(ProviderVerification::Unverified),
            _ => Err(()),
        },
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

fn parse_card_messages_query(raw_query: Option<&str>) -> Result<CardMessagesQuery, &'static str> {
    let mut query = CardMessagesQuery {
        after: None,
        before: None,
        limit: DEFAULT_CARD_MESSAGES_LIMIT,
    };
    let Some(raw_query) = raw_query else {
        return Ok(query);
    };
    if raw_query.is_empty() {
        return Ok(query);
    }

    let mut limit: Option<usize> = None;
    for pair in raw_query.split('&') {
        let (raw_key, raw_value) = pair.split_once('=').ok_or("invalid query")?;
        let key = decode_query_component(raw_key).ok_or("invalid query")?;
        let value = decode_query_component(raw_value).ok_or("invalid query")?;

        match key.as_str() {
            "after" => {
                if query.after.is_some() || value.is_empty() {
                    return Err("invalid query");
                }
                query.after = Some(value);
            }
            "before" => {
                if query.before.is_some() || value.is_empty() {
                    return Err("invalid query");
                }
                query.before = Some(value);
            }
            "limit" => {
                if limit.is_some() {
                    return Err("invalid query");
                }
                let parsed = parse_unsigned(&value).ok_or("invalid limit")?;
                let parsed = usize::try_from(parsed).map_err(|_| "invalid limit")?;
                if parsed == 0 || parsed > MAX_CARD_MESSAGES_LIMIT {
                    return Err("invalid limit");
                }
                limit = Some(parsed);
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
        evidence: stored.evidence,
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
        evidence: stored.evidence.as_ref().map(|evidence| evidence.snapshot()),
        read_at: optional_timestamp_ms(stored.read_at_ms)?,
        answered_at: optional_timestamp_ms(stored.answered_at_ms)?,
        withdrawn_at: optional_timestamp_ms(stored.withdrawn_at_ms)?,
        created_at: format_timestamp_ms(stored.created_at_ms).ok_or(())?,
        updated_at: format_timestamp_ms(stored.updated_at_ms).ok_or(())?,
    })
}

fn card_message_from_stored(stored: StoredCardMessage) -> Result<CardMessage, ()> {
    Ok(CardMessage {
        id: stored.id,
        card_id: stored.card_id,
        author: stored.author,
        body: stored.body,
        created_at: format_timestamp_ms(stored.created_at_ms).ok_or(())?,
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
        ErrorCode::RangeNotSatisfiable => StatusCode::RANGE_NOT_SATISFIABLE,
        ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::RuntimeUnavailable => StatusCode::SERVICE_UNAVAILABLE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tempfile::tempdir;
    use tessik_contract::{
        ActorKind, CardActionAuthoring, CardAnswered, CardAnsweredPayload, CardAuthor,
        CardAuthoring, CardRead, CardReplied, CardRepliedWakePayload, CardStatus, CommandResult,
        EVENT_CARD_ANSWERED, EVENT_CARD_READ, EVENT_CARD_REPLIED, EVENT_HUB_NAME_SET, EventActor,
        EventPayload, WakeKind, WakePayload, WakeRecipient,
    };
    use tessik_core::{CardAuthorScope, CardIds};

    use crate::effects::UnavailableHostEffectHandler;

    fn test_command(command_id: &str, hub_name: &str) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::SetHubName(HubNameSet {
                hub_name: hub_name.to_string(),
            }),
        }
    }

    fn test_state(dir: &tempfile::TempDir) -> (AppState, Store) {
        test_state_with_handler(dir, Arc::new(UnavailableHostEffectHandler))
    }

    fn test_state_with_handler(
        dir: &tempfile::TempDir,
        effect_handler: Arc<dyn HostEffectHandler>,
    ) -> (AppState, Store) {
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let logger = Arc::new(HubLogger::open(dir.path()).expect("open test logger"));
        let state = AppState {
            boot_hub_name: "Tessik".to_string(),
            token: "token".to_string(),
            dev_origin: None,
            expected_host: "127.0.0.1:0".to_string(),
            store: store.clone(),
            artifacts: ArtifactStore::new(dir.path(), store.clone()),
            publisher: EventPublisher::new(EVENT_PUBLISHER_CAPACITY),
            logger,
            effect_handler,
            runtime: test_runtime(),
            keychain: Arc::new(crate::keychain::OsKeychain::unavailable()),
            command_lock: Arc::new(tokio::sync::Mutex::new(())),
        };
        (state, store)
    }

    fn test_runtime() -> RuntimeState {
        RuntimeState::Available(crate::runtime::RuntimeInfo {
            manifest_sha256: "a".repeat(64),
            omp_version: "18.12.6".to_string(),
            capabilities: tessik_agent::omp::OmpCapabilities {
                native_mid_turn_steering: false,
            },
            cached: true,
        })
    }

    fn entity(n: u128) -> String {
        format!("018f0000-0000-7000-8000-{n:012x}")
    }

    fn test_action(
        id: &str,
        label: &str,
        default: bool,
        effect: Option<CardEffect>,
    ) -> CardActionAuthoring {
        CardActionAuthoring {
            id: id.to_string(),
            label: label.to_string(),
            default: Some(default),
            danger: None,
            declines: None,
            effect,
        }
    }

    fn seed_card(
        store: &Store,
        author: CardAuthorScope,
        card_id: &str,
        revision_id: &str,
        actions: Vec<CardActionAuthoring>,
        created_at_ms: i64,
    ) {
        let authoring = CardAuthoring {
            project_id: None,
            task_id: None,
            drone_id: None,
            session_id: None,
            title: "Test card".to_string(),
            body: "Card body".to_string(),
            actions,
            evidence: None,
        };
        store
            .emit_card(
                &author,
                &authoring,
                CardIds {
                    card_id: card_id.to_string(),
                    revision_id: revision_id.to_string(),
                },
                created_at_ms,
            )
            .expect("emit test card");
    }

    fn answer_command(
        command_id: &str,
        card_id: &str,
        action_id: &str,
        answers: Option<Vec<CardAnswer>>,
    ) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::AnswerCard(AnswerCard {
                card_id: card_id.to_string(),
                action_id: action_id.to_string(),
                answers,
            }),
        }
    }

    fn reply_command(command_id: &str, card_id: &str, body: &str) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::ReplyToCard(ReplyToCard {
                card_id: card_id.to_string(),
                body: body.to_string(),
            }),
        }
    }

    fn mark_read_command(command_id: &str, card_id: &str) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::MarkCardRead(MarkCardRead {
                card_id: card_id.to_string(),
            }),
        }
    }

    fn drain_published_events(
        receiver: &mut tokio::sync::broadcast::Receiver<Event>,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            events.push(event);
        }
        events
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum EffectCall {
        OpenProviderSettings,
        RetryTurn,
        UseOtherProvider,
        StartNewSession,
    }

    struct RecordingHandler {
        calls: Mutex<Vec<(EffectCall, HostEffectContext)>>,
        failure: Option<String>,
    }

    impl RecordingHandler {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                failure: None,
            }
        }

        fn failing(message: &str) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                failure: Some(message.to_string()),
            }
        }

        fn calls(&self) -> Vec<(EffectCall, HostEffectContext)> {
            self.calls.lock().expect("lock calls").clone()
        }

        fn record(
            &self,
            call: EffectCall,
            context: &HostEffectContext,
        ) -> Result<(), HostEffectError> {
            self.calls
                .lock()
                .expect("lock calls")
                .push((call, context.clone()));
            match &self.failure {
                Some(message) => Err(HostEffectError::new(message.clone())),
                None => Ok(()),
            }
        }
    }

    impl HostEffectHandler for RecordingHandler {
        fn open_provider_settings(
            &self,
            context: &HostEffectContext,
        ) -> Result<(), HostEffectError> {
            self.record(EffectCall::OpenProviderSettings, context)
        }

        fn retry_turn(&self, context: &HostEffectContext) -> Result<(), HostEffectError> {
            self.record(EffectCall::RetryTurn, context)
        }

        fn use_other_provider(&self, context: &HostEffectContext) -> Result<(), HostEffectError> {
            self.record(EffectCall::UseOtherProvider, context)
        }

        fn start_new_session(&self, context: &HostEffectContext) -> Result<(), HostEffectError> {
            self.record(EffectCall::StartNewSession, context)
        }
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

    #[tokio::test]
    async fn answer_effect_free_mind_card_commits_and_replays_idempotently() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::new());
        let (state, store) = test_state_with_handler(&dir, handler.clone());
        let mut receiver = state.publisher.subscribe();

        let card_id = entity(10);
        let revision_id = entity(11);
        seed_card(
            &store,
            CardAuthorScope::Mind,
            &card_id,
            &revision_id,
            vec![
                test_action("yes", "Yes", true, None),
                test_action("no", "No", false, None),
            ],
            1_700_000_000_000,
        );
        let answers = vec![CardAnswer {
            name: "q1".to_string(),
            value: "Yes".to_string(),
        }];

        let response = execute_command(
            &state,
            answer_command("cmd-answer-1", &card_id, "yes", Some(answers.clone())),
        )
        .await
        .expect("answer succeeds");
        assert_eq!(response.command_id, "cmd-answer-1");
        let CommandResult::CardAnswered(CardAnswered {
            card_id: answered_card_id,
            resolution_id,
        }) = &response.result
        else {
            panic!("expected card answered result");
        };
        assert_eq!(answered_card_id, &card_id);
        assert!(!resolution_id.is_empty());

        let event = receiver.try_recv().expect("card_answered event published");
        assert_eq!(event.event_type, EVENT_CARD_ANSWERED);
        assert_eq!(u64::from(event.seq), 2);
        assert_eq!(
            event.payload,
            EventPayload::from_card_answered(&CardAnsweredPayload {
                card_id: card_id.clone(),
                revision_id: revision_id.clone(),
                action_id: "yes".to_string(),
                resolution_id: resolution_id.clone(),
                status: tessik_contract::CardStatus::Answered,
            })
        );
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert!(handler.calls().is_empty());

        let snapshot = store.snapshot().expect("snapshot after answer");
        assert_eq!(snapshot.seq, 2);
        let card = store
            .card_by_id(&card_id)
            .expect("read card")
            .expect("card exists");
        assert_eq!(card.status, tessik_contract::CardStatus::Answered);
        assert!(card.answered_at_ms.is_some());
        let resolution = store
            .card_resolution(&card_id)
            .expect("read resolution")
            .expect("resolution recorded");
        assert_eq!(&resolution.resolution_id, resolution_id);
        assert_eq!(resolution.card_id, card_id);
        assert_eq!(resolution.revision_id, revision_id);
        assert_eq!(resolution.action_id, "yes");
        assert_eq!(resolution.answers, answers);
        assert_eq!(resolution.result, CardResolutionResult::ReplyChoice);
        let wakes = store.wakes_for_card(&card_id).expect("read wakes");
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].recipient, WakeRecipient::Mind);
        assert_eq!(wakes[0].kind, WakeKind::CardAnswered);

        let replay = execute_command(
            &state,
            answer_command("cmd-answer-1", &card_id, "yes", Some(answers)),
        )
        .await
        .expect("replay returns stored result");
        assert_eq!(replay, response);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.snapshot().expect("snapshot after replay").seq, 2);
        assert_eq!(store.wakes_for_card(&card_id).expect("wakes").len(), 1);
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("resolution exists")
                .resolution_id,
            *resolution_id
        );

        let conflict = execute_command(
            &state,
            answer_command("cmd-answer-2", &card_id, "yes", None),
        )
        .await
        .expect_err("different command id conflicts on answered card");
        assert_eq!(conflict.0, ErrorCode::Conflict);
        assert_eq!(conflict.1, "card is not open");
        let payload_conflict =
            execute_command(&state, answer_command("cmd-answer-1", &card_id, "no", None))
                .await
                .expect_err("same command id with different payload conflicts");
        assert_eq!(payload_conflict.0, ErrorCode::Conflict);
        assert_eq!(
            payload_conflict.1,
            "commandId already used with a different payload"
        );
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.snapshot().expect("snapshot after conflicts").seq, 2);
        assert_eq!(store.wakes_for_card(&card_id).expect("wakes").len(), 1);
    }

    #[tokio::test]
    async fn answer_note_card_is_refused_without_writes() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::new());
        let (state, store) = test_state_with_handler(&dir, handler.clone());
        let mut receiver = state.publisher.subscribe();

        let card_id = entity(20);
        seed_card(
            &store,
            CardAuthorScope::Mind,
            &card_id,
            &entity(21),
            Vec::new(),
            1_700_000_000_000,
        );

        let error = execute_command(&state, answer_command("cmd-note-1", &card_id, "yes", None))
            .await
            .expect_err("note card cannot be answered");
        assert_eq!(error.0, ErrorCode::InvalidCommand);
        assert_eq!(error.1, "note cards cannot be answered");
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert!(handler.calls().is_empty());
        assert_eq!(store.snapshot().expect("snapshot").seq, 1);
        let card = store
            .card_by_id(&card_id)
            .expect("read card")
            .expect("card exists");
        assert_eq!(card.status, tessik_contract::CardStatus::Open);
        assert!(card.answered_at_ms.is_none());
        assert!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .is_none()
        );
        assert!(store.wakes_for_card(&card_id).expect("wakes").is_empty());
    }

    #[tokio::test]
    async fn answer_card_dispatches_host_effects_by_typed_variant() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::new());
        let (state, store) = test_state_with_handler(&dir, handler.clone());

        let cases = [
            (
                "action-unknown-name",
                CardEffect::OpenProviderSettings,
                EffectCall::OpenProviderSettings,
            ),
            (
                "action-another-name",
                CardEffect::RetryTurn,
                EffectCall::RetryTurn,
            ),
            (
                "action-third-name",
                CardEffect::UseOtherProvider,
                EffectCall::UseOtherProvider,
            ),
            (
                "action-fourth-name",
                CardEffect::StartNewSession,
                EffectCall::StartNewSession,
            ),
        ];

        for (index, &(action_id, effect, _call)) in cases.iter().enumerate() {
            let card_id = entity(200 + index as u128 * 2);
            let revision_id = entity(201 + index as u128 * 2);
            seed_card(
                &store,
                CardAuthorScope::Host,
                &card_id,
                &revision_id,
                vec![test_action(action_id, "Choose", true, Some(effect))],
                1_700_000_000_000 + index as i64 * 100,
            );
            let answers = vec![CardAnswer {
                name: "q".to_string(),
                value: format!("v{index}"),
            }];
            let response = execute_command(
                &state,
                answer_command(
                    &format!("cmd-effect-{index}"),
                    &card_id,
                    action_id,
                    Some(answers.clone()),
                ),
            )
            .await
            .expect("effect answer commits");
            assert!(matches!(response.result, CommandResult::CardAnswered(_)));
            let resolution = store
                .card_resolution(&card_id)
                .expect("read resolution")
                .expect("resolution recorded");
            assert_eq!(
                resolution.result,
                CardResolutionResult::EffectSucceeded(CardEffectSucceeded { effect })
            );
            let card = store
                .card_by_id(&card_id)
                .expect("read card")
                .expect("card exists");
            assert_eq!(card.status, tessik_contract::CardStatus::Answered);
            assert!(store.wakes_for_card(&card_id).expect("wakes").is_empty());
        }

        let calls = handler.calls();
        assert_eq!(calls.len(), cases.len());
        for (index, &(action_id, _effect, expected_call)) in cases.iter().enumerate() {
            let card_id = entity(200 + index as u128 * 2);
            let revision_id = entity(201 + index as u128 * 2);
            assert_eq!(calls[index].0, expected_call);
            assert_eq!(
                calls[index].1,
                HostEffectContext {
                    card_id,
                    revision_id,
                    action_id: action_id.to_string(),
                    answers: vec![CardAnswer {
                        name: "q".to_string(),
                        value: format!("v{index}"),
                    }],
                }
            );
        }
    }

    #[tokio::test]
    async fn failing_host_effect_is_stored_once_and_replay_skips_handler() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::failing(""));
        let (state, store) = test_state_with_handler(&dir, handler.clone());
        let mut receiver = state.publisher.subscribe();

        let card_id = entity(300);
        let revision_id = entity(301);
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            vec![test_action(
                "retry",
                "Retry",
                true,
                Some(CardEffect::RetryTurn),
            )],
            1_700_000_000_000,
        );

        let response = execute_command(
            &state,
            answer_command("cmd-fail-1", &card_id, "retry", None),
        )
        .await
        .expect("failed effect still commits resolution");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        let resolution = store
            .card_resolution(&card_id)
            .expect("read resolution")
            .expect("resolution recorded");
        assert_eq!(
            resolution.result,
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect: CardEffect::RetryTurn,
                message: "effect failed".to_string(),
            })
        );
        assert_eq!(handler.calls().len(), 1);
        let event = receiver.try_recv().expect("card_answered published");
        assert_eq!(event.event_type, EVENT_CARD_ANSWERED);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));

        let replay = execute_command(
            &state,
            answer_command("cmd-fail-1", &card_id, "retry", None),
        )
        .await
        .expect("replay returns stored failure");
        assert_eq!(replay, response);
        assert_eq!(handler.calls().len(), 1);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.snapshot().expect("snapshot").seq, 2);
        let resolution = store
            .card_resolution(&card_id)
            .expect("read resolution")
            .expect("resolution recorded");
        assert_eq!(
            resolution.result,
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect: CardEffect::RetryTurn,
                message: "effect failed".to_string(),
            })
        );
    }

    #[test]
    fn effect_error_messages_are_normalized() {
        assert_eq!(normalize_effect_error_message(""), "effect failed");
        assert_eq!(normalize_effect_error_message("boom"), "boom");

        let long_ascii = "x".repeat(CARD_EFFECT_ERROR_MAX_BYTES + 64);
        let normalized = normalize_effect_error_message(&long_ascii);
        assert_eq!(normalized.len(), CARD_EFFECT_ERROR_MAX_BYTES);

        let long_unicode = "é".repeat(CARD_EFFECT_ERROR_MAX_BYTES);
        let normalized = normalize_effect_error_message(&long_unicode);
        assert!(!normalized.is_empty());
        assert!(normalized.len() <= CARD_EFFECT_ERROR_MAX_BYTES);
        assert!(normalized.is_char_boundary(normalized.len()));
    }

    #[test]
    fn parse_card_messages_query_is_strict() {
        let defaults = parse_card_messages_query(None).expect("default query");
        assert_eq!(defaults.after, None);
        assert_eq!(defaults.before, None);
        assert_eq!(defaults.limit, DEFAULT_CARD_MESSAGES_LIMIT);
        let empty = parse_card_messages_query(Some("")).expect("empty query");
        assert_eq!(empty.limit, DEFAULT_CARD_MESSAGES_LIMIT);

        let parsed = parse_card_messages_query(Some("after=msg-a&before=msg-b&limit=2"))
            .expect("parsed query");
        assert_eq!(parsed.after.as_deref(), Some("msg-a"));
        assert_eq!(parsed.before.as_deref(), Some("msg-b"));
        assert_eq!(parsed.limit, 2);

        let max = format!("limit={MAX_CARD_MESSAGES_LIMIT}");
        assert_eq!(
            parse_card_messages_query(Some(&max))
                .expect("max limit")
                .limit,
            MAX_CARD_MESSAGES_LIMIT
        );
        let over = format!("limit={}", MAX_CARD_MESSAGES_LIMIT + 1);
        let bad_queries = [
            ("foo=1", "invalid query"),
            ("after=a&after=b", "invalid query"),
            ("before=a&before=b", "invalid query"),
            ("after=", "invalid query"),
            ("before=", "invalid query"),
            ("after=%zz", "invalid query"),
            ("before=%", "invalid query"),
            ("after", "invalid query"),
            ("limit=2&limit=3", "invalid query"),
            ("limit=0", "invalid limit"),
            (over.as_str(), "invalid limit"),
            ("limit=abc", "invalid limit"),
            ("limit=-1", "invalid limit"),
            ("limit=", "invalid limit"),
        ];
        for (query, expected) in bad_queries {
            match parse_card_messages_query(Some(query)) {
                Ok(_) => panic!("expected {query:?} to be rejected"),
                Err(message) => assert_eq!(message, expected, "query {query:?}"),
            }
        }
    }

    #[tokio::test]
    async fn reply_to_card_commits_compact_event_wakes_author_and_replays_idempotently() {
        let dir = tempdir().expect("create tempdir");
        let (state, store) = test_state(&dir);
        let mut receiver = state.publisher.subscribe();

        let mind_card_id = entity(500);
        let mind_revision_id = entity(501);
        seed_card(
            &store,
            CardAuthorScope::Mind,
            &mind_card_id,
            &mind_revision_id,
            vec![test_action("approve", "Approve", true, None)],
            1_700_000_000_000,
        );
        let host_card_id = entity(510);
        seed_card(
            &store,
            CardAuthorScope::Host,
            &host_card_id,
            &entity(511),
            Vec::new(),
            1_700_000_000_000,
        );
        let drone_card_id = entity(520);
        let drone_task_id = entity(530);
        let drone_id = entity(531);
        let drone_authoring = CardAuthoring {
            project_id: None,
            task_id: Some(drone_task_id.clone()),
            drone_id: Some(drone_id.clone()),
            session_id: None,
            title: "Drone test card".to_string(),
            body: "Card body".to_string(),
            actions: Vec::new(),
            evidence: None,
        };
        store
            .emit_card(
                &CardAuthorScope::Drone {
                    task_id: drone_task_id,
                    drone_id,
                },
                &drone_authoring,
                CardIds {
                    card_id: drone_card_id.clone(),
                    revision_id: entity(521),
                },
                1_700_000_000_000,
            )
            .expect("emit drone card");
        drain_published_events(&mut receiver);

        let response = execute_command(
            &state,
            reply_command("cmd-reply-1", &mind_card_id, "hello mind"),
        )
        .await
        .expect("reply on open mind card");
        let CommandResult::CardReplied(CardReplied {
            card_id: replied_card_id,
            message_id,
        }) = &response.result
        else {
            panic!("expected card_replied result");
        };
        assert_eq!(replied_card_id, &mind_card_id);
        assert!(!message_id.is_empty());

        let events = drain_published_events(&mut receiver);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, EVENT_CARD_REPLIED);
        assert_eq!(
            events[0].payload,
            EventPayload::from_card_replied(&mind_card_id, message_id, CardStatus::Open)
        );
        assert_eq!(
            events[0]
                .payload
                .fields
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["cardId", "messageId", "status"]
        );
        let payload_json =
            serde_json::to_string(&events[0].payload).expect("serialize reply payload");
        assert!(!payload_json.contains("hello mind"));
        assert_eq!(
            events[0].refs.card_id.as_deref(),
            Some(mind_card_id.as_str())
        );

        let card = store
            .card_by_id(&mind_card_id)
            .expect("read card")
            .expect("card exists");
        assert_eq!(card.status, CardStatus::Open);
        assert!(card.read_at_ms.is_none());

        let query = CardMessagesQuery {
            after: None,
            before: None,
            limit: DEFAULT_CARD_MESSAGES_LIMIT,
        };
        let page = store
            .card_messages(&mind_card_id, &query)
            .expect("read messages");
        assert!(!page.has_more);
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].id, *message_id);
        assert_eq!(page.messages[0].card_id, mind_card_id);
        assert_eq!(page.messages[0].author, CardAuthor::Host);
        assert_eq!(page.messages[0].body, "hello mind");
        assert!(page.messages[0].created_at_ms >= 1_700_000_000_000);

        let wakes = store.wakes_for_card(&mind_card_id).expect("read wakes");
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].recipient, WakeRecipient::Mind);
        assert_eq!(wakes[0].kind, WakeKind::CardReplied);
        assert_eq!(
            wakes[0].payload,
            WakePayload::CardReplied(CardRepliedWakePayload {
                card_id: mind_card_id.clone(),
                message_id: message_id.clone(),
                author: CardAuthor::Host,
            })
        );
        assert_eq!(
            wakes[0].refs.card_id.as_deref(),
            Some(mind_card_id.as_str())
        );

        let replay = execute_command(
            &state,
            reply_command("cmd-reply-1", &mind_card_id, "hello mind"),
        )
        .await
        .expect("replay reply");
        assert_eq!(replay, response);
        assert!(drain_published_events(&mut receiver).is_empty());
        assert_eq!(store.snapshot().expect("snapshot").seq, 4);
        assert_eq!(
            store
                .card_messages(&mind_card_id, &query)
                .expect("messages after replay")
                .messages
                .len(),
            1
        );
        assert_eq!(store.wakes_for_card(&mind_card_id).expect("wakes").len(), 1);

        let payload_conflict = execute_command(
            &state,
            reply_command("cmd-reply-1", &mind_card_id, "different body"),
        )
        .await
        .expect_err("same command id with different body conflicts");
        assert_eq!(payload_conflict.0, ErrorCode::Conflict);
        assert_eq!(
            payload_conflict.1,
            "commandId already used with a different payload"
        );
        assert!(drain_published_events(&mut receiver).is_empty());

        execute_command(
            &state,
            answer_command("cmd-answer-closed", &mind_card_id, "approve", None),
        )
        .await
        .expect("answer mind card");
        drain_published_events(&mut receiver);

        let closed_response = execute_command(
            &state,
            reply_command("cmd-reply-closed", &mind_card_id, "reply after close"),
        )
        .await
        .expect("reply on answered card");
        let CommandResult::CardReplied(CardReplied {
            message_id: closed_message_id,
            ..
        }) = &closed_response.result
        else {
            panic!("expected card_replied result");
        };
        let closed_events = drain_published_events(&mut receiver);
        assert_eq!(closed_events.len(), 1);
        assert_eq!(closed_events[0].event_type, EVENT_CARD_REPLIED);
        assert_eq!(
            closed_events[0].payload,
            EventPayload::from_card_replied(&mind_card_id, closed_message_id, CardStatus::Answered)
        );
        assert_eq!(
            store
                .card_by_id(&mind_card_id)
                .expect("read card")
                .expect("card exists")
                .status,
            CardStatus::Answered
        );
        assert_eq!(
            store
                .card_messages(&mind_card_id, &query)
                .expect("messages after closed reply")
                .messages
                .len(),
            2
        );
        assert_eq!(
            store
                .wakes_for_card(&mind_card_id)
                .expect("wakes")
                .iter()
                .filter(|wake| wake.kind == WakeKind::CardReplied)
                .count(),
            2
        );

        let host_response = execute_command(
            &state,
            reply_command("cmd-reply-host", &host_card_id, "host reply"),
        )
        .await
        .expect("reply on host card");
        assert!(matches!(
            host_response.result,
            CommandResult::CardReplied(CardReplied { .. })
        ));
        let host_events = drain_published_events(&mut receiver);
        assert_eq!(host_events.len(), 1);
        assert_eq!(host_events[0].event_type, EVENT_CARD_REPLIED);
        assert!(
            store
                .wakes_for_card(&host_card_id)
                .expect("host wakes")
                .is_empty()
        );

        let drone_response = execute_command(
            &state,
            reply_command("cmd-reply-drone", &drone_card_id, "drone reply"),
        )
        .await
        .expect("reply on drone card");
        let CommandResult::CardReplied(CardReplied {
            message_id: drone_message_id,
            ..
        }) = &drone_response.result
        else {
            panic!("expected card_replied result");
        };
        drain_published_events(&mut receiver);
        let drone_wakes = store.wakes_for_card(&drone_card_id).expect("drone wakes");
        assert_eq!(drone_wakes.len(), 1);
        assert_eq!(drone_wakes[0].recipient, WakeRecipient::Drone);
        assert_eq!(drone_wakes[0].kind, WakeKind::CardReplied);
        assert_eq!(
            drone_wakes[0].payload,
            WakePayload::CardReplied(CardRepliedWakePayload {
                card_id: drone_card_id.clone(),
                message_id: drone_message_id.clone(),
                author: CardAuthor::Host,
            })
        );

        let missing = execute_command(
            &state,
            reply_command("cmd-reply-missing", &entity(999), "nobody"),
        )
        .await
        .expect_err("unknown card is not found");
        assert_eq!(missing.0, ErrorCode::NotFound);
        assert_eq!(missing.1, "not found");

        let empty = execute_command(
            &state,
            reply_command("cmd-reply-empty", &host_card_id, "   "),
        )
        .await
        .expect_err("blank body is refused");
        assert_eq!(empty.0, ErrorCode::InvalidCommand);

        let oversized_body = "a".repeat(8193);
        let oversized = execute_command(
            &state,
            reply_command("cmd-reply-oversized", &host_card_id, &oversized_body),
        )
        .await
        .expect_err("oversized body is refused");
        assert_eq!(oversized.0, ErrorCode::InvalidCommand);
        assert!(drain_published_events(&mut receiver).is_empty());
    }

    #[tokio::test]
    async fn mark_card_read_sets_read_at_once_and_replays_idempotently() {
        let dir = tempdir().expect("create tempdir");
        let (state, store) = test_state(&dir);
        let mut receiver = state.publisher.subscribe();

        let card_id = entity(600);
        let revision_id = entity(601);
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            Vec::new(),
            1_700_000_000_000,
        );
        let second_card_id = entity(610);
        seed_card(
            &store,
            CardAuthorScope::Host,
            &second_card_id,
            &entity(611),
            Vec::new(),
            1_700_000_000_000,
        );
        drain_published_events(&mut receiver);

        let card = store
            .card_by_id(&card_id)
            .expect("read card")
            .expect("card exists");
        assert!(card.read_at_ms.is_none());
        let snapshot = store.snapshot().expect("snapshot before read");
        assert!(
            snapshot
                .cards
                .iter()
                .find(|card| card.id == card_id)
                .expect("card in snapshot")
                .read_at_ms
                .is_none()
        );

        let response = execute_command(&state, mark_read_command("cmd-read-1", &card_id))
            .await
            .expect("mark read");
        assert_eq!(
            response.result,
            CommandResult::CardRead(CardRead {
                card_id: card_id.clone(),
            })
        );
        let events = drain_published_events(&mut receiver);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, EVENT_CARD_READ);
        assert_eq!(
            events[0].payload,
            EventPayload::from_card_read(&card_id, CardStatus::Open)
        );
        assert_eq!(
            events[0]
                .payload
                .fields
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["cardId", "status"]
        );
        let payload_json =
            serde_json::to_string(&events[0].payload).expect("serialize read payload");
        assert!(!payload_json.contains("body"));
        assert_eq!(events[0].refs.card_id.as_deref(), Some(card_id.as_str()));

        let read_card = store
            .card_by_id(&card_id)
            .expect("read card")
            .expect("card exists");
        let read_at = read_card.read_at_ms.expect("readAt is set");
        assert!(read_at >= 1_700_000_000_000);
        let snapshot = store.snapshot().expect("snapshot after read");
        let snapshot_card = snapshot
            .cards
            .iter()
            .find(|card| card.id == card_id)
            .expect("card in snapshot");
        assert_eq!(snapshot_card.read_at_ms, Some(read_at));
        let seq_after_read = snapshot.seq;

        let replay = execute_command(&state, mark_read_command("cmd-read-1", &card_id))
            .await
            .expect("replay mark read");
        assert_eq!(replay, response);
        assert!(drain_published_events(&mut receiver).is_empty());
        assert_eq!(
            store.snapshot().expect("snapshot after replay").seq,
            seq_after_read
        );
        assert_eq!(
            store
                .card_by_id(&card_id)
                .expect("read card")
                .expect("card exists")
                .read_at_ms,
            Some(read_at)
        );

        let second = execute_command(&state, mark_read_command("cmd-read-2", &card_id))
            .await
            .expect("second mark read is idempotent");
        assert_eq!(
            second.result,
            CommandResult::CardRead(CardRead {
                card_id: card_id.clone(),
            })
        );
        assert!(drain_published_events(&mut receiver).is_empty());
        assert_eq!(
            store.snapshot().expect("snapshot after second read").seq,
            seq_after_read
        );
        assert_eq!(
            store
                .card_by_id(&card_id)
                .expect("read card")
                .expect("card exists")
                .read_at_ms,
            Some(read_at)
        );

        let payload_conflict =
            execute_command(&state, mark_read_command("cmd-read-1", &second_card_id))
                .await
                .expect_err("reused command id with different card conflicts");
        assert_eq!(payload_conflict.0, ErrorCode::Conflict);
        assert_eq!(
            payload_conflict.1,
            "commandId already used with a different payload"
        );
        assert!(
            store
                .card_by_id(&second_card_id)
                .expect("read card")
                .expect("card exists")
                .read_at_ms
                .is_none()
        );
        assert!(drain_published_events(&mut receiver).is_empty());

        let missing = execute_command(&state, mark_read_command("cmd-read-missing", "nope"))
            .await
            .expect_err("unknown card is not found");
        assert_eq!(missing.0, ErrorCode::NotFound);
        assert_eq!(missing.1, "not found");
    }

    #[tokio::test]
    async fn answer_card_refuses_unknown_and_stale_actions() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::new());
        let (state, store) = test_state_with_handler(&dir, handler.clone());
        let mut receiver = state.publisher.subscribe();

        let card_id = entity(400);
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &entity(401),
            vec![test_action("approve", "Approve", true, None)],
            1_700_000_000_000,
        );

        let unknown = execute_command(
            &state,
            answer_command("cmd-unknown", &card_id, "missing", None),
        )
        .await
        .expect_err("unknown action refused");
        assert_eq!(unknown.0, ErrorCode::InvalidCommand);
        assert_eq!(
            unknown.1,
            "card action was not found on the current revision"
        );
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.snapshot().expect("snapshot after unknown").seq, 1);
        let card = store
            .card_by_id(&card_id)
            .expect("read card")
            .expect("card exists");
        assert_eq!(card.status, tessik_contract::CardStatus::Open);

        execute_command(
            &state,
            answer_command("cmd-approve", &card_id, "approve", None),
        )
        .await
        .expect("valid action answers card");
        let _ = receiver.try_recv().expect("card_answered published");

        let stale = execute_command(
            &state,
            answer_command("cmd-stale", &card_id, "approve", None),
        )
        .await
        .expect_err("stale action refused on answered card");
        assert_eq!(stale.0, ErrorCode::Conflict);
        assert_eq!(stale.1, "card is not open");
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.snapshot().expect("snapshot after stale").seq, 2);
    }

    fn seeded_raw_settings(
        dir: &tempfile::TempDir,
        seeds: &[(&str, &str)],
    ) -> BTreeMap<String, serde_json::Value> {
        let store = Store::open(&dir.path().join("settings.db")).expect("open settings store");
        for (key, value) in seeds {
            store
                .set_setting(key, value, 1_797_439_820_617)
                .expect("seed setting");
        }
        let raw = store.snapshot().expect("snapshot seeded settings").settings;
        store.close_clean().expect("close settings store");
        raw
    }

    fn fake_provider_status_entries(kind: Provider) -> ProviderStatus {
        ProviderStatus {
            provider: kind,
            configured: false,
            verification: ProviderVerification::Unverified,
        }
    }

    #[test]
    fn settings_projection_always_resolves_default_roles_and_provider_entries() {
        let dir = tempdir().expect("create tempdir");
        let raw = seeded_raw_settings(&dir, &[]);
        let settings =
            settings_from_raw(&raw, KeychainPresence::default()).expect("project defaults");

        assert_eq!(settings.hub_name, None);
        assert_eq!(
            settings.model_role_overrides,
            tessik_contract::ModelRoleOverrides::default()
        );
        let roles = settings
            .model_roles
            .as_ref()
            .expect("model roles always resolved");
        assert_eq!(roles.mind.provider, Provider::Deepseek);
        assert_eq!(roles.mind.model_id, "deepseek-v4-flash");
        assert_eq!(
            roles.mind.thinking_level,
            Some(tessik_contract::ThinkingLevel::High)
        );
        assert_eq!(roles.drone.provider, Provider::Deepseek);
        assert_eq!(roles.drone.model_id, "deepseek-v4-flash");
        assert_eq!(
            roles.drone.thinking_level,
            Some(tessik_contract::ThinkingLevel::High)
        );
        assert_eq!(roles.special_circumstances.provider, Provider::Zai);
        assert_eq!(roles.special_circumstances.model_id, "glm-5.3-flashx");
        assert_eq!(
            roles.special_circumstances.thinking_level,
            Some(tessik_contract::ThinkingLevel::High)
        );
        assert_eq!(
            settings.provider_status,
            vec![
                fake_provider_status_entries(Provider::Deepseek),
                fake_provider_status_entries(Provider::Zai),
            ]
        );
    }

    #[test]
    fn settings_projection_merges_sparse_overrides_with_defaults() {
        let dir = tempdir().expect("create tempdir");
        let raw = seeded_raw_settings(
            &dir,
            &[(
                "model_roles",
                r#"{"mind":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"low"}}"#,
            )],
        );
        let settings =
            settings_from_raw(&raw, KeychainPresence::default()).expect("project override");
        let roles = settings
            .model_roles
            .as_ref()
            .expect("model roles always resolved");

        assert_eq!(roles.mind.provider, Provider::Zai);
        assert_eq!(roles.mind.model_id, "glm-5.3-flashx");
        assert_eq!(
            roles.mind.thinking_level,
            Some(tessik_contract::ThinkingLevel::Low)
        );
        assert_eq!(roles.drone.provider, Provider::Deepseek);
        assert_eq!(roles.drone.model_id, "deepseek-v4-flash");
        assert_eq!(roles.special_circumstances.provider, Provider::Zai);
        assert_eq!(
            settings
                .model_role_overrides
                .mind
                .as_ref()
                .expect("mind override")
                .provider,
            Provider::Zai
        );
        assert!(settings.model_role_overrides.drone.is_none());
        assert!(
            settings
                .model_role_overrides
                .special_circumstances
                .is_none()
        );
    }

    #[test]
    fn settings_projection_sanitizes_provider_status_and_hides_internal_fields() {
        let dir = tempdir().expect("create tempdir");
        let raw = seeded_raw_settings(
            &dir,
            &[(
                "provider_status",
                r#"{
                    "deepseek":{"verification":"verified","checkedAt":1797439820617,"apiKey":"SECRET-KEY"},
                    "zai":{"verification":"rejected","checkedAt":"2026-12-16T16:50:20.617Z"},
                    "local_jev":{"verification":"verified","checkedAt":1},
                    "unknown":{"verification":"malformed-is-ignored"}
                }"#,
            )],
        );
        let presence = KeychainPresence {
            present: [true, false],
            unavailable: false,
        };
        let settings = settings_from_raw(&raw, presence).expect("project provider status");

        assert_eq!(settings.provider_status.len(), 2);
        assert_eq!(
            settings.provider_status[0],
            ProviderStatus {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Verified,
            }
        );
        assert_eq!(
            settings.provider_status[1],
            ProviderStatus {
                provider: Provider::Zai,
                configured: false,
                verification: ProviderVerification::Rejected,
            }
        );

        let projected = serde_json::to_string(&settings).expect("serialize settings");
        for forbidden in [
            "checkedAt",
            "local_jev",
            "sub_mind",
            "apiKey",
            "SECRET-KEY",
            "unknown",
        ] {
            assert!(
                !projected.contains(forbidden),
                "projected settings leaked {forbidden}: {projected}"
            );
        }
    }

    #[test]
    fn settings_projection_forces_unverified_when_keychain_unavailable() {
        let dir = tempdir().expect("create tempdir");
        let raw = seeded_raw_settings(
            &dir,
            &[(
                "provider_status",
                r#"{"deepseek":{"verification":"verified","checkedAt":1},"zai":{"verification":"verified","checkedAt":2}}"#,
            )],
        );
        let settings = settings_from_raw(&raw, KeychainPresence::unavailable())
            .expect("project unavailable keychain");
        assert_eq!(
            settings.provider_status,
            vec![
                fake_provider_status_entries(Provider::Deepseek),
                fake_provider_status_entries(Provider::Zai),
            ]
        );
    }

    #[test]
    fn settings_projection_defaults_missing_or_null_verification_to_unverified() {
        let dir = tempdir().expect("create tempdir");
        let raw = seeded_raw_settings(
            &dir,
            &[(
                "provider_status",
                r#"{"deepseek":{},"zai":{"verification":null,"checkedAt":1}}"#,
            )],
        );
        let settings = settings_from_raw(&raw, KeychainPresence::default())
            .expect("missing verification defaults to unverified");
        assert_eq!(
            settings.provider_status,
            vec![
                fake_provider_status_entries(Provider::Deepseek),
                fake_provider_status_entries(Provider::Zai),
            ]
        );
    }

    #[test]
    fn stored_hub_name_ignores_unrelated_malformed_settings() {
        let dir = tempdir().expect("create tempdir");
        let raw = seeded_raw_settings(
            &dir,
            &[
                ("hub_name", "\"Meta Hub\""),
                ("model_roles", r#""SENTINEL""#),
                ("provider_status", r#"{"deepseek":"SENTINEL"}"#),
            ],
        );
        assert_eq!(stored_hub_name(&raw), Ok(Some("Meta Hub".to_string())));

        let absent = BTreeMap::new();
        assert_eq!(stored_hub_name(&absent), Ok(None));

        let mut wrong_type = BTreeMap::new();
        wrong_type.insert("hub_name".to_string(), serde_json::json!(42));
        assert_eq!(stored_hub_name(&wrong_type), Err(()));
    }

    #[test]
    fn settings_projection_rejects_malformed_persisted_settings() {
        let cases = [
            ("model_roles", r#""SENTINEL""#),
            (
                "model_roles",
                r#"{"mind":{"provider":"SENTINEL","modelId":"m","thinkingLevel":"high"}}"#,
            ),
            (
                "model_roles",
                r#"{"mind":{"provider":"deepseek","modelId":"SENTINEL","thinkingLevel":"bogus"}}"#,
            ),
            ("provider_status", r#""SENTINEL""#),
            ("provider_status", r#"{"deepseek":"SENTINEL"}"#),
            ("provider_status", r#"{"deepseek":{"verification":42}}"#),
            (
                "provider_status",
                r#"{"deepseek":{"verification":"SENTINEL"}}"#,
            ),
            (
                "provider_status",
                r#"{"zai":{"verification":"SENTINEL","checkedAt":1}}"#,
            ),
        ];
        for (key, value) in cases {
            let dir = tempdir().expect("create tempdir");
            let raw = seeded_raw_settings(&dir, &[(key, value)]);
            assert_eq!(
                settings_from_raw(&raw, KeychainPresence::default()),
                Err(()),
                "malformed {key} setting must fail projection"
            );
        }
    }

    struct FakeKeychain {
        accounts: Vec<&'static str>,
        unavailable: bool,
    }

    impl Keychain for FakeKeychain {
        fn store(
            &self,
            _account: &str,
            _secret: &tessik_core::Secret,
        ) -> Result<(), KeychainError> {
            Ok(())
        }

        fn load(&self, account: &str) -> Result<tessik_core::Secret, KeychainError> {
            if self.unavailable {
                return Err(KeychainError::Unavailable);
            }
            if self.accounts.contains(&account) {
                Ok(tessik_core::Secret::new("present"))
            } else {
                Err(KeychainError::Load)
            }
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn keychain_presence_probes_present_accounts_and_unavailable_seam() {
        let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(FakeKeychain {
            accounts: vec!["deepseek"],
            unavailable: false,
        });
        let presence = keychain_presence(keychain).await;
        assert_eq!(
            presence,
            KeychainPresence {
                present: [true, false],
                unavailable: false,
            }
        );
        let raw = BTreeMap::new();
        let settings = settings_from_raw(&raw, presence).expect("project presence");
        assert!(settings.provider_status[0].configured);
        assert!(!settings.provider_status[1].configured);

        let unavailable_keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(FakeKeychain {
            accounts: vec!["deepseek", "zai"],
            unavailable: true,
        });
        let presence = keychain_presence(unavailable_keychain).await;
        assert_eq!(presence, KeychainPresence::unavailable());
        let settings = settings_from_raw(&raw, presence).expect("project unavailable");
        assert_eq!(
            settings.provider_status,
            vec![
                fake_provider_status_entries(Provider::Deepseek),
                fake_provider_status_entries(Provider::Zai),
            ]
        );
    }
}
