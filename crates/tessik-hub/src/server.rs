//! Loopback HTTP API server for the Tessik Hub.
//!
//! The server binds exclusively to `127.0.0.1` and enforces, in order, an
//! exact `Host` header, the exact `Origin` allowlist, an optional protocol
//! major-version match on HTTP requests, bearer authentication (except
//! `GET /api/meta`), the 1 MiB body cap, and JSON-only mutation content types.
//! No CORS headers, cookies, or query-string tokens exist.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use crate::provider_keys::ProviderKeyVerificationTransport;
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
    AnswerCard, Card, CardAnswer, CardEffect, CardMessage, CardMessagesResponse, CardRevision,
    CardSnapshot, ClearProjectCurvedBinding, ClearRoleOverride, Command, CommandRequest,
    CommandResponse, CommandResult, CreateProject, CreateRepository, ErrorBody, ErrorCode,
    ErrorDetails, ErrorEnvelope, Event, EventsResponse, HubNameSet, MarkCardRead, MetaResponse,
    ModelRole, PROTOCOL_VERSION, PROTOCOL_VERSION_HEADER, ProjectKind, ProjectsResponse, Provider,
    RemoveProviderKey, RemoveRepository, ReplyToCard, RepositoriesResponse, Repository,
    RepositoryDetail, RepositoryKind, RoleAssignment, Sequence, SetProjectCurvedBinding,
    SetProjectDefaultRepo, SetRoleOverride, Settings, Snapshot, TurnCutoff, UpdateProject,
    UpdateRepository, VerifyProviderKey, WithdrawCard, protocol_major_matches,
};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{
    Artifact, CardActionSource, CardEffectExecutionPlan, CardEffectHostFacts,
    DEFAULT_CARD_MESSAGES_LIMIT, DEFAULT_EVENTS_LIMIT, MAX_CARD_MESSAGES_LIMIT, MAX_EVENTS_LIMIT,
    MAX_HTTP_BODY_BYTES, PreparedNewSession, ProjectValidationError, RepositoryValidationError,
    Secret, SessionRecord, SessionTarget, ValidatedNewRepository, ValidatedRepositoryUpdate,
    VerificationRequest, VerificationTransportFailure, card_effect_cutoff_id,
    default_role_assignment, new_repository_id, normalize_effect_error_message,
    parse_model_role_overrides, provider_key_account, repin_role_assignment, resolve_model_roles,
    validate_clear_curved_binding, validate_command_id, validate_create_project, validate_hub_name,
    validate_provider_key, validate_remove_repository, validate_role_override,
    validate_role_override_role, validate_set_curved_binding, validate_set_project_default_repo,
    validate_update_project, verification_for_result,
};
use tessik_store::{
    AnswerCardInput, AnswerCardPreparation, CardAnswerOutcome, CardMessagesQuery,
    ClearProjectCurvedBindingInput, ClearRoleOverrideInput, CommandOutcome, CreateProjectInput,
    CreateRepositoryInput, EventsQuery, MarkCardReadInput, ProviderKeyRecoveryInput,
    ProviderKeyStatusInput, ProviderKeyStatusOutcome, RemoveRepositoryInput, ReplyCardInput,
    SetProjectCurvedBindingInput, SetProjectDefaultRepoInput, SetRoleOverrideInput, Store,
    StoreError, StoredCard, StoredCardMessage, StoredCardRevision, StoredEvent, UpdateProjectInput,
    UpdateRepositoryInput, WithdrawCardInput,
};
use time::OffsetDateTime;
use time::format_description::{self, OwnedFormatItem};

use crate::artifacts::ArtifactStore;
use crate::cutoffs::{TurnCutoffError, TurnCutoffService, TurnRetryControl};
use crate::effects::{HostEffectContext, HostEffectError, HostEffectExecutor, HostEffectHandler};
use crate::error::HubError;
use crate::logging::{HubLogger, RequestId};
use crate::provider_status::{KeychainPresence, keychain_presence, project_provider_status};
use crate::publisher::EventPublisher;
use crate::runtime::RuntimeState;
use crate::session_roles::{RoleChangeOutcome, SessionRoleRegistry};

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
    /// Hub home path used to clean up managed Repository directories.
    pub(crate) home: PathBuf,
    pub(crate) artifacts: ArtifactStore,
    pub(crate) publisher: EventPublisher,
    pub(crate) logger: Arc<HubLogger>,
    pub(crate) effect_handler: Arc<dyn HostEffectHandler>,
    pub(crate) effect_executor: Arc<dyn HostEffectExecutor>,
    pub(crate) runtime: RuntimeState,
    pub(crate) keychain: Arc<dyn Keychain + Send + Sync>,
    /// Injected provider key verification transport seam.
    pub(crate) provider_keys: Arc<dyn ProviderKeyVerificationTransport>,
    /// Runtime registry of chat Sessions and their role targets.
    pub(crate) session_roles: Arc<SessionRoleRegistry>,
    /// Cut-off recovery service sharing the Hub publisher and command lock.
    pub(crate) turn_cutoffs: TurnCutoffService,
    /// Serializes command commit and broadcast so concurrent commands publish
    /// in ascending sequence order with gap-free WebSocket handoff.
    pub(crate) command_lock: Arc<tokio::sync::Mutex<()>>,
    /// Test-only seam that makes the next event publish attempt fail.
    #[cfg(test)]
    pub(crate) fail_next_publish: Arc<std::sync::atomic::AtomicBool>,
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
    /// Hub home path used to clean up managed Repository directories.
    pub home: PathBuf,
    pub artifacts: ArtifactStore,
    pub logger: Arc<HubLogger>,
    pub effect_handler: Arc<dyn HostEffectHandler>,
    pub effect_executor: Arc<dyn HostEffectExecutor>,
    /// OMP runtime availability resolved once from the cached startup probe.
    pub runtime: RuntimeState,
    /// Keychain seam used to derive provider `configured` presence.
    pub keychain: Arc<dyn Keychain + Send + Sync>,
    /// Provider key verification transport seam.
    pub provider_keys: Arc<dyn ProviderKeyVerificationTransport>,
    /// Runtime registry of chat Sessions and their role targets.
    pub session_roles: Arc<SessionRoleRegistry>,
    /// Optional injected post-commit retry/compact control for turn cut-offs.
    pub turn_retry_control: Option<Arc<dyn TurnRetryControl>>,
}

/// Serve the Hub HTTP API on `listener` until `shutdown` resolves.
pub async fn serve(
    listener: tokio::net::TcpListener,
    params: ServeParams,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let publisher = EventPublisher::new(EVENT_PUBLISHER_CAPACITY);
    let command_lock = Arc::new(tokio::sync::Mutex::new(()));
    let mut turn_cutoffs = TurnCutoffService::new(
        params.store.clone(),
        publisher.clone(),
        Some(Arc::clone(&params.keychain)),
    )
    .with_command_lock(Arc::clone(&command_lock));
    if let Some(control) = params.turn_retry_control {
        turn_cutoffs = turn_cutoffs.with_retry_control(control);
    }
    let state = AppState {
        boot_hub_name: params.hub_name,
        token: params.token,
        dev_origin: params.dev_origin,
        expected_host: format!("127.0.0.1:{}", params.port),
        store: params.store,
        home: params.home,
        artifacts: params.artifacts,
        publisher,
        logger: params.logger,
        effect_handler: params.effect_handler,
        effect_executor: params.effect_executor,
        runtime: params.runtime,
        keychain: params.keychain,
        provider_keys: params.provider_keys,
        session_roles: params.session_roles,
        turn_cutoffs,
        command_lock,
        #[cfg(test)]
        fail_next_publish: Arc::new(std::sync::atomic::AtomicBool::new(false)),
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
        .route("/api/projects", get(projects))
        .route("/api/projects/{projectId}", get(project_detail))
        .route("/api/repositories", get(repositories))
        .route("/api/repositories/{repoId}", get(repository_detail))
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
        projects: data.projects,
        tasks: Vec::new(),
        drones: Vec::new(),
        sessions: data.sessions,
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

/// Authenticated full Project list ordered by the store. Projects carry no
/// secrets; tokens never live on a Project row (ADR 0012).
async fn projects(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let store = state.store.clone();
    let listed = match tokio::task::spawn_blocking(move || store.list_projects()).await {
        Ok(Ok(projects)) => projects,
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    Json(ProjectsResponse { projects: listed }).into_response()
}

/// One Project by identifier; unknown ids return the uniform `not_found`
/// envelope with no internal detail.
async fn project_detail(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    Path(project_id): Path<String>,
) -> Response {
    let store = state.store.clone();
    let project = match tokio::task::spawn_blocking(move || store.project_by_id(&project_id)).await
    {
        Ok(Ok(Some(project))) => project,
        Ok(Ok(None)) => return error_response(ErrorCode::NotFound, "not found", &request_id),
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    Json(project).into_response()
}

/// Authenticated full Repository list ordered by the store.
async fn repositories(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let store = state.store.clone();
    let listed = match tokio::task::spawn_blocking(move || store.list_repositories()).await {
        Ok(Ok(repositories)) => repositories,
        _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
    };
    Json(RepositoriesResponse {
        repositories: listed,
    })
    .into_response()
}

/// One Repository by identifier as a flat detail projection; unknown ids
/// return the uniform `not_found` envelope with no internal detail.
async fn repository_detail(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    Path(repo_id): Path<String>,
) -> Response {
    let store = state.store.clone();
    let repository =
        match tokio::task::spawn_blocking(move || store.repository_by_id(&repo_id)).await {
            Ok(Ok(repository)) => repository,
            Ok(Err(StoreError::NotFound)) | Ok(Err(StoreError::InvalidInput(_))) => {
                return error_response(ErrorCode::NotFound, "not found", &request_id);
            }
            _ => return error_response(ErrorCode::Internal, "internal error", &request_id),
        };
    Json(repository_detail_value(repository)).into_response()
}

fn repository_detail_value(repository: Repository) -> RepositoryDetail {
    let local_path = match repository.kind {
        RepositoryKind::Local => repository.local_path,
        RepositoryKind::Github => None,
    };
    RepositoryDetail {
        id: repository.id,
        project_id: repository.project_id,
        name: repository.name,
        kind: repository.kind,
        github_slug: repository.github_slug,
        github_remote_url: repository.github_remote_url,
        local_path,
        integration_branch: repository.integration_branch,
        release_branch: repository.release_branch,
        checks: repository.checks,
        github_required_checks: repository.github_required_checks,
        risky_paths: repository.risky_paths,
    }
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

/// Command failure carrying the stable contract code, a sanitized
/// payload-free message, and optional safe structured details for domain
/// refusals such as the personal Project lock (ADR 0012). Details hold only
/// safe field tokens; they never echo user input, paths, bodies, prompts, or
/// secrets (CODING_STANDARDS). Tuple fields keep the `(code, message)` shape
/// of the historical error channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandError(pub ErrorCode, pub String, pub Option<Box<ErrorDetails>>);

impl From<(ErrorCode, String)> for CommandError {
    fn from((code, message): (ErrorCode, String)) -> Self {
        Self(code, message, None)
    }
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
        Err(error) => error_response_with_details(&error, &request_id),
    }
}

async fn execute_command(
    state: &AppState,
    request: CommandRequest,
) -> Result<CommandResponse, CommandError> {
    let command_id = request.command_id;
    validate_command_id(&command_id)
        .map_err(|error| (ErrorCode::InvalidCommand, error.message().to_string()))?;
    let payload_hash = payload_hash(&request.command)
        .ok_or((ErrorCode::Internal, "internal error".to_string()))?;

    // Repository commands validate local git state and filesystem paths
    // before committing. Replay a committed receipt first so retries return
    // the stored result or conflict without depending on that mutable state.
    if matches!(
        &request.command,
        Command::CreateRepository(_)
            | Command::UpdateRepository(_)
            | Command::RemoveRepository(_)
            | Command::SetProjectDefaultRepo(_)
    ) && let Some(response) =
        replay_repository_receipt(state, &command_id, &payload_hash).await?
    {
        return Ok(response);
    }

    let mut validated_role_override: Option<(ModelRole, RoleAssignment)> = None;
    let mut validated_clear_role: Option<ModelRole> = None;
    let mut validated_create_repository: Option<ValidatedNewRepository> = None;
    let mut validated_update_repository: Option<ValidatedRepositoryUpdate> = None;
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
        Command::SaveProviderKey(payload) => {
            validate_provider_key_provider(payload.provider)?;
            validate_provider_key(payload.provider, &payload.key)
                .map_err(|error| (ErrorCode::InvalidCommand, error.message().to_string()))?;
        }
        Command::RemoveProviderKey(RemoveProviderKey { provider })
        | Command::VerifyProviderKey(VerifyProviderKey { provider }) => {
            validate_provider_key_provider(*provider)?;
        }
        // Project validation runs before the command lock so typed refusals
        // (including the personal-project lock and its refused-setting token)
        // are deterministic. The store revalidates inside its atomic writer
        // transaction, so this pre-pass never weakens a commit-time check;
        // an unknown project id falls through to the store's not_found.
        Command::CreateProject(CreateProject {
            key,
            name,
            autonomy,
        }) => {
            validate_create_project(key, name, autonomy.as_deref())
                .map_err(project_validation_failure)?;
        }
        Command::UpdateProject(UpdateProject {
            project_id,
            name,
            autonomy,
        }) => {
            if let Some(kind) = project_kind_for(state, project_id).await {
                validate_update_project(kind, name.as_deref(), autonomy.as_deref())
                    .map_err(project_validation_failure)?;
            }
        }
        Command::SetProjectCurvedBinding(SetProjectCurvedBinding {
            project_id,
            curved_base_url,
            curved_project_key,
        }) => {
            if let Some(kind) = project_kind_for(state, project_id).await {
                validate_set_curved_binding(kind, curved_base_url, curved_project_key)
                    .map_err(project_validation_failure)?;
            }
        }
        Command::ClearProjectCurvedBinding(ClearProjectCurvedBinding { project_id }) => {
            if let Some(kind) = project_kind_for(state, project_id).await {
                validate_clear_curved_binding(kind).map_err(project_validation_failure)?;
            }
        }
        Command::CreateRepository(input) => {
            validated_create_repository =
                Some(validate_create_repository_command(state, input.clone()).await?);
        }
        Command::UpdateRepository(input) => {
            validated_update_repository =
                validate_update_repository_command(state, input.clone()).await?;
        }
        Command::RemoveRepository(RemoveRepository { repo_id }) => {
            validate_remove_repository_command(state, repo_id.clone()).await?;
        }
        Command::SetProjectDefaultRepo(SetProjectDefaultRepo {
            project_id,
            repo_id,
        }) => {
            validate_set_project_default_repo_command(state, project_id.clone(), repo_id.clone())
                .await?;
        }
    }

    match request.command {
        // Provider key commands perform keychain and network work outside the
        // global command lock; only their store commit and event publish take it.
        Command::SaveProviderKey(mut payload) => {
            let provider = payload.provider;
            let key = std::mem::take(&mut payload.key);
            let secret = Secret::new(key);
            drop(payload);
            execute_save_provider_key(state, command_id, payload_hash, provider, secret)
                .await
                .map_err(CommandError::from)
        }
        Command::RemoveProviderKey(RemoveProviderKey { provider }) => {
            execute_remove_provider_key(state, command_id, payload_hash, provider)
                .await
                .map_err(CommandError::from)
        }
        Command::VerifyProviderKey(VerifyProviderKey { provider }) => {
            execute_verify_provider_key(state, command_id, payload_hash, provider)
                .await
                .map_err(CommandError::from)
        }
        // Answer-card preparation probes the keychain and prepares host effects
        // outside the global command lock; only the atomic store commit and event
        // publish take it.
        Command::AnswerCard(AnswerCard {
            card_id,
            action_id,
            answers,
        }) => execute_answer_card(
            state,
            command_id,
            payload_hash,
            card_id,
            action_id,
            answers.unwrap_or_default(),
        )
        .await
        .map_err(CommandError::from),
        command => {
            // Held across commit and publication so concurrent commands broadcast in
            // ascending sequence order, keeping WebSocket live handoff gap-free.
            let _command_guard = state.command_lock.lock().await;
            let created_at_ms =
                current_epoch_ms().ok_or((ErrorCode::Internal, "internal error".to_string()))?;

            match command {
                Command::SetHubName(HubNameSet { hub_name }) => {
                    execute_set_hub_name(state, command_id, payload_hash, hub_name, created_at_ms)
                        .await
                        .map_err(CommandError::from)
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
                    .map_err(CommandError::from)
                }
                Command::ClearRoleOverride(_) => {
                    let role = validated_clear_role
                        .ok_or((ErrorCode::Internal, "internal error".to_string()))?;
                    execute_clear_role_override(
                        state,
                        command_id,
                        payload_hash,
                        role,
                        created_at_ms,
                    )
                    .await
                    .map_err(CommandError::from)
                }
                Command::WithdrawCard(WithdrawCard { card_id }) => {
                    execute_withdraw_card(state, command_id, payload_hash, card_id, created_at_ms)
                        .await
                        .map_err(CommandError::from)
                }
                Command::ReplyToCard(ReplyToCard { card_id, body }) => execute_reply_to_card(
                    state,
                    command_id,
                    payload_hash,
                    card_id,
                    body,
                    created_at_ms,
                )
                .await
                .map_err(CommandError::from),
                Command::MarkCardRead(MarkCardRead { card_id }) => {
                    execute_mark_card_read(state, command_id, payload_hash, card_id, created_at_ms)
                        .await
                        .map_err(CommandError::from)
                }
                Command::AnswerCard(_)
                | Command::SaveProviderKey(_)
                | Command::RemoveProviderKey(_)
                | Command::VerifyProviderKey(_) => Err(CommandError(
                    ErrorCode::Internal,
                    "internal error".to_string(),
                    None,
                )),
                Command::CreateProject(CreateProject {
                    key,
                    name,
                    autonomy,
                }) => {
                    execute_create_project(
                        state,
                        command_id,
                        payload_hash,
                        key,
                        name,
                        autonomy,
                        created_at_ms,
                    )
                    .await
                }
                Command::UpdateProject(UpdateProject {
                    project_id,
                    name,
                    autonomy,
                }) => {
                    execute_update_project(
                        state,
                        command_id,
                        payload_hash,
                        project_id,
                        name,
                        autonomy,
                        created_at_ms,
                    )
                    .await
                }
                Command::SetProjectCurvedBinding(SetProjectCurvedBinding {
                    project_id,
                    curved_base_url,
                    curved_project_key,
                }) => {
                    execute_set_project_curved_binding(
                        state,
                        command_id,
                        payload_hash,
                        project_id,
                        curved_base_url,
                        curved_project_key,
                        created_at_ms,
                    )
                    .await
                }
                Command::ClearProjectCurvedBinding(ClearProjectCurvedBinding { project_id }) => {
                    execute_clear_project_curved_binding(
                        state,
                        command_id,
                        payload_hash,
                        project_id,
                        created_at_ms,
                    )
                    .await
                }
                Command::CreateRepository(_) => {
                    let validated = validated_create_repository.ok_or_else(command_internal)?;
                    execute_create_repository(
                        state,
                        command_id,
                        payload_hash,
                        validated,
                        created_at_ms,
                    )
                    .await
                }
                Command::UpdateRepository(input) => {
                    execute_update_repository(
                        state,
                        command_id,
                        payload_hash,
                        input,
                        validated_update_repository,
                        created_at_ms,
                    )
                    .await
                }
                Command::RemoveRepository(RemoveRepository { repo_id }) => {
                    execute_remove_repository(
                        state,
                        command_id,
                        payload_hash,
                        repo_id,
                        created_at_ms,
                    )
                    .await
                }
                Command::SetProjectDefaultRepo(SetProjectDefaultRepo {
                    project_id,
                    repo_id,
                }) => {
                    execute_set_project_default_repo(
                        state,
                        command_id,
                        payload_hash,
                        project_id,
                        repo_id,
                        created_at_ms,
                    )
                    .await
                }
            }
        }
    }
}

const PROVIDER_KEY_PROVIDER_MESSAGE: &str =
    "provider key commands require provider deepseek or zai";
const PROVIDER_KEY_CONFLICT_MESSAGE: &str = "commandId already used with a different payload";
const PROVIDER_KEY_RECOVERY_CONFLICT_MESSAGE: &str =
    "provider key recovery conflicts with current cutoff or card state";

fn validate_provider_key_provider(provider: Provider) -> Result<(), (ErrorCode, String)> {
    if provider_key_account(provider).is_some() {
        Ok(())
    } else {
        Err((
            ErrorCode::InvalidCommand,
            PROVIDER_KEY_PROVIDER_MESSAGE.to_string(),
        ))
    }
}

fn map_keychain_error(error: KeychainError) -> (ErrorCode, String) {
    match error {
        KeychainError::Unavailable => (ErrorCode::KeychainUnavailable, error.message().to_string()),
        _ => (ErrorCode::KeychainFailure, error.message().to_string()),
    }
}

async fn lookup_provider_key_receipt(
    state: &AppState,
    command_id: &str,
    payload_hash: &str,
) -> Result<Option<CommandResult>, (ErrorCode, String)> {
    let store = state.store.clone();
    let lookup_id = command_id.to_string();
    let lookup_hash = payload_hash.to_string();
    match tokio::task::spawn_blocking(move || {
        store.lookup_command_receipt(&lookup_id, &lookup_hash)
    })
    .await
    {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(StoreError::Conflict)) => Err((
            ErrorCode::Conflict,
            PROVIDER_KEY_CONFLICT_MESSAGE.to_string(),
        )),
        _ => Err((ErrorCode::Internal, "internal error".to_string())),
    }
}

fn map_provider_key_recovery_plan_error(error: TurnCutoffError) -> (ErrorCode, String) {
    match error {
        TurnCutoffError::Conflict => (
            ErrorCode::Conflict,
            "turn cutoff conflicts with current state".to_string(),
        ),
        _ => (ErrorCode::Internal, "internal error".to_string()),
    }
}

async fn commit_provider_key_status(
    state: &AppState,
    input: ProviderKeyStatusInput,
    recovery: ProviderKeyRecoveryInput,
    command_id: String,
) -> Result<(CommandResponse, bool), (ErrorCode, String)> {
    let store = state.store.clone();
    // Acquire the global command lock only for the store commit and the
    // post-commit publish; keychain, network, and recovery planning happen
    // before this. Provider status plus matching auth recovery commit in one
    // store transaction.
    let (outcome, committed) = {
        let _command_guard = state.command_lock.lock().await;
        let outcome = match tokio::task::spawn_blocking(move || {
            store.provider_key_status_with_recovery(input, recovery)
        })
        .await
        {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(StoreError::Conflict)) => {
                return Err((
                    ErrorCode::Conflict,
                    PROVIDER_KEY_CONFLICT_MESSAGE.to_string(),
                ));
            }
            Ok(Err(StoreError::RecoveryConflict)) => {
                return Err((
                    ErrorCode::Conflict,
                    PROVIDER_KEY_RECOVERY_CONFLICT_MESSAGE.to_string(),
                ));
            }
            _ => return Err((ErrorCode::Internal, "internal error".to_string())),
        };

        let tessik_store::CommandOutcome {
            result,
            committed_events,
        } = outcome;
        let committed = !committed_events.is_empty();
        publish_committed_events(state, committed_events)?;
        (result, committed)
    };

    Ok((
        CommandResponse {
            command_id,
            result: outcome,
        },
        committed,
    ))
}

enum ProviderKeyVerificationWork {
    Save { secret: Secret },
    Verify,
}

async fn execute_provider_key_verification(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    provider: Provider,
    work: ProviderKeyVerificationWork,
) -> Result<CommandResponse, (ErrorCode, String)> {
    if let Some(result) = lookup_provider_key_receipt(state, &command_id, &payload_hash).await? {
        return Ok(CommandResponse { command_id, result });
    }

    let account = provider_key_account(provider)
        .ok_or((ErrorCode::Internal, "internal error".to_string()))?;

    let (secret, is_save) = match work {
        ProviderKeyVerificationWork::Save { secret } => {
            let keychain = Arc::clone(&state.keychain);
            let stored = tokio::task::spawn_blocking(move || {
                let result = keychain.store(account, &secret);
                result.map(|()| secret)
            })
            .await;
            let secret = match stored {
                Ok(Ok(secret)) => secret,
                Ok(Err(error)) => return Err(map_keychain_error(error)),
                Err(_) => {
                    return Err((
                        ErrorCode::KeychainFailure,
                        "keychain store failed".to_string(),
                    ));
                }
            };
            (secret, true)
        }
        ProviderKeyVerificationWork::Verify => {
            let keychain = Arc::clone(&state.keychain);
            match tokio::task::spawn_blocking(move || keychain.load(account)).await {
                Ok(Ok(secret)) => (secret, false),
                Ok(Err(KeychainError::NotFound)) => {
                    let completed_at_ms = current_epoch_ms()
                        .ok_or((ErrorCode::Internal, "internal error".to_string()))?;
                    let input = ProviderKeyStatusInput {
                        command_id: command_id.clone(),
                        payload_hash,
                        provider,
                        outcome: ProviderKeyStatusOutcome::MissingKey,
                        completed_at_ms,
                    };
                    return commit_provider_key_status(
                        state,
                        input,
                        ProviderKeyRecoveryInput::None,
                        command_id,
                    )
                    .await
                    .map(|(response, _)| response);
                }
                Ok(Err(error)) => return Err(map_keychain_error(error)),
                Err(_) => {
                    return Err((
                        ErrorCode::KeychainFailure,
                        "keychain load failed".to_string(),
                    ));
                }
            }
        }
    };

    state.logger.register_secret(secret.clone());
    let request = VerificationRequest::new(provider, secret)
        .map_err(|error| (ErrorCode::InvalidCommand, error.message().to_string()))?;
    let transport = Arc::clone(&state.provider_keys);
    let verification_result =
        match tokio::task::spawn_blocking(move || transport.verify(&request)).await {
            Ok(result) => result,
            Err(_) => Err(VerificationTransportFailure::Other),
        };
    let verification = verification_for_result(verification_result);
    let completed_at_ms =
        current_epoch_ms().ok_or((ErrorCode::Internal, "internal error".to_string()))?;
    let outcome = if is_save {
        ProviderKeyStatusOutcome::Saved { verification }
    } else {
        ProviderKeyStatusOutcome::Verified { verification }
    };
    let recovery_plan = state
        .turn_cutoffs
        .plan_provider_key_recovery(provider, verification, completed_at_ms)
        .await
        .map_err(map_provider_key_recovery_plan_error)?;
    let recovery = recovery_plan.store_recovery_input();
    let input = ProviderKeyStatusInput {
        command_id: command_id.clone(),
        payload_hash,
        provider,
        outcome,
        completed_at_ms,
    };
    let (response, committed) =
        commit_provider_key_status(state, input, recovery, command_id).await?;
    if committed {
        // The combined commit released the shared command lock; post-commit
        // retries run outside it and only for a fresh commit, never on replay.
        if let Err(error) = state
            .turn_cutoffs
            .apply_committed_provider_key_recovery(recovery_plan)
        {
            let account = provider_key_account(provider).unwrap_or("unknown");
            let _ = state
                .logger
                .log_turn_cutoff_recovery_error(account, error.message());
        }
    }
    Ok(response)
}

async fn execute_save_provider_key(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    provider: Provider,
    secret: Secret,
) -> Result<CommandResponse, (ErrorCode, String)> {
    execute_provider_key_verification(
        state,
        command_id,
        payload_hash,
        provider,
        ProviderKeyVerificationWork::Save { secret },
    )
    .await
}

async fn execute_verify_provider_key(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    provider: Provider,
) -> Result<CommandResponse, (ErrorCode, String)> {
    execute_provider_key_verification(
        state,
        command_id,
        payload_hash,
        provider,
        ProviderKeyVerificationWork::Verify,
    )
    .await
}

async fn execute_remove_provider_key(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    provider: Provider,
) -> Result<CommandResponse, (ErrorCode, String)> {
    if let Some(result) = lookup_provider_key_receipt(state, &command_id, &payload_hash).await? {
        return Ok(CommandResponse { command_id, result });
    }

    let account = provider_key_account(provider)
        .ok_or((ErrorCode::Internal, "internal error".to_string()))?;
    let keychain = Arc::clone(&state.keychain);
    match tokio::task::spawn_blocking(move || keychain.delete(account)).await {
        Ok(Ok(())) | Ok(Err(KeychainError::NotFound)) => {}
        Ok(Err(error)) => return Err(map_keychain_error(error)),
        Err(_) => {
            return Err((
                ErrorCode::KeychainFailure,
                "keychain delete failed".to_string(),
            ));
        }
    }

    let completed_at_ms =
        current_epoch_ms().ok_or((ErrorCode::Internal, "internal error".to_string()))?;
    let input = ProviderKeyStatusInput {
        command_id: command_id.clone(),
        payload_hash,
        provider,
        outcome: ProviderKeyStatusOutcome::Removed,
        completed_at_ms,
    };
    commit_provider_key_status(state, input, ProviderKeyRecoveryInput::None, command_id)
        .await
        .map(|(response, _)| response)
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
    let target = session_target_for_assignment(state, role, &assignment);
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

    let changed = !outcome.committed_events.is_empty();
    publish_committed_events(state, outcome.committed_events)?;

    if changed && let Some(target) = target {
        notify_role_changed(
            Arc::clone(&state.logger),
            Arc::clone(&state.session_roles),
            role,
            target,
        )
        .await;
    }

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
    let default_assignment = default_role_assignment(role);
    let target = session_target_for_assignment(state, role, &default_assignment);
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

    let changed = !outcome.committed_events.is_empty();
    publish_committed_events(state, outcome.committed_events)?;

    if changed && let Some(target) = target {
        notify_role_changed(
            Arc::clone(&state.logger),
            Arc::clone(&state.session_roles),
            role,
            target,
        )
        .await;
    }

    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

/// Convert a validated role assignment into a Session target, logging a
/// sanitized error and skipping notification if conversion ever fails.
fn session_target_for_assignment(
    state: &AppState,
    role: ModelRole,
    assignment: &RoleAssignment,
) -> Option<SessionTarget> {
    match SessionTarget::from_role_assignment(role, assignment) {
        Ok(target) => Some(target),
        Err(_) => {
            let _ = state
                .logger
                .log_session_role_notify_error(role.as_str(), "target_conversion_failed");
            None
        }
    }
}

/// Notify running Sessions of a committed role change without failing the
/// command on per-session outcomes or join errors. Typed outcomes are logged
/// as sanitized facts; TES-80 owns durable cut-off classification for them.
async fn notify_role_changed(
    logger: Arc<HubLogger>,
    session_roles: Arc<SessionRoleRegistry>,
    role: ModelRole,
    target: SessionTarget,
) {
    let results =
        match tokio::task::spawn_blocking(move || session_roles.on_role_changed(role, &target))
            .await
        {
            Ok(results) => results,
            Err(error) => {
                let reason = if error.is_panic() {
                    "notification_panicked"
                } else {
                    "notification_cancelled"
                };
                let _ = logger.log_session_role_notify_error(role.as_str(), reason);
                return;
            }
        };
    for result in results {
        let (level, variant, provider) = role_change_log_fields(result.outcome);
        let _ = logger.log_session_role_change(
            level,
            result.role.as_str(),
            &result.session_key,
            variant,
            provider,
        );
    }
}

fn role_change_log_fields(
    outcome: RoleChangeOutcome,
) -> (&'static str, &'static str, Option<&'static str>) {
    match outcome {
        RoleChangeOutcome::Unchanged => ("info", "unchanged", None),
        RoleChangeOutcome::Applied => ("info", "applied", None),
        RoleChangeOutcome::Respawned => ("info", "respawned", None),
        RoleChangeOutcome::Deferred => ("info", "deferred", None),
        RoleChangeOutcome::AuthMissing { provider } => {
            ("warn", "auth_missing", Some(provider.as_str()))
        }
        RoleChangeOutcome::Failed => ("warn", "failed", None),
    }
}

async fn execute_answer_card(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    card_id: String,
    action_id: String,
    answers: Vec<CardAnswer>,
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

    let mut host_facts = CardEffectHostFacts::default();
    let mut prepared_new_session: Option<PreparedNewSession> = None;
    if let Some(effect) = &plan.effect {
        let (cutoff, session) = match card_effect_cutoff_id(effect) {
            Some(cutoff_id) => load_effect_cutoff_and_session(state, cutoff_id).await?,
            None => (None, None),
        };
        let context = HostEffectContext {
            card_id: plan.card_id.clone(),
            revision_id: plan.revision_id.clone(),
            answers: plan.answers.clone(),
            cutoff,
            session,
        };

        if let CardEffect::UseOtherProvider(payload) = effect {
            let presence =
                keychain_presence(Arc::clone(&state.keychain), Some(Arc::clone(&state.logger)))
                    .await;
            host_facts.other_provider_configured = presence.configured(payload.provider);
            host_facts.other_provider_assignment =
                repin_role_assignment(payload.target_role, payload.provider).ok();
        }

        match prepare_host_effect(state, effect, &context).await {
            HostEffectInvocation::Gate(Ok(())) => {}
            HostEffectInvocation::Gate(Err(error)) => {
                host_facts.host_failure =
                    Some(redacted_host_failure_message(state, error.message()));
            }
            HostEffectInvocation::Prepared(Ok(prepared)) => {
                host_facts.prepared_new_session = Some(prepared.clone());
                prepared_new_session = Some(prepared);
            }
            HostEffectInvocation::Prepared(Err(error)) => {
                host_facts.host_failure =
                    Some(redacted_host_failure_message(state, error.message()));
            }
        }
    }

    let created_at_ms = match current_epoch_ms() {
        Some(timestamp) => timestamp,
        None => {
            discard_if_prepared(state, prepared_new_session).await;
            return Err((ErrorCode::Internal, "internal error".to_string()));
        }
    };
    let input = AnswerCardInput {
        command_id: command_id.clone(),
        payload_hash,
        card_id: plan.card_id,
        action_id: plan.action_id,
        answers: plan.answers,
        source: CardActionSource::HostChrome,
        host_facts,
        created_at_ms,
    };
    let store = state.store.clone();
    enum AnswerCommitFailure {
        Store(StoreError),
        Join,
    }
    let commit_result = {
        let _command_guard = state.command_lock.lock().await;
        match tokio::task::spawn_blocking(move || store.answer_card(input)).await {
            Ok(Ok(outcome)) => {
                let CardAnswerOutcome {
                    result,
                    committed_events,
                    effect_plan,
                    committed,
                } = outcome;
                let publish_result = publish_committed_events(state, committed_events);
                Ok((result, effect_plan, committed, publish_result))
            }
            Ok(Err(error)) => Err(AnswerCommitFailure::Store(error)),
            Err(_) => Err(AnswerCommitFailure::Join),
        }
    };

    let (result, effect_plan, committed, publish_result) = match commit_result {
        Ok(committed_answer) => committed_answer,
        Err(AnswerCommitFailure::Store(error)) => {
            discard_if_prepared(state, prepared_new_session).await;
            return Err(map_card_command_store_error(error));
        }
        Err(AnswerCommitFailure::Join) => {
            discard_if_prepared(state, prepared_new_session).await;
            return Err((ErrorCode::Internal, "internal error".to_string()));
        }
    };

    // Every prepared generation is claimed by exactly one path: a committed
    // execution plan hands it to the post-commit executor, while every other
    // outcome discards it. Discard before surfacing a publish error so a
    // no-plan publish failure never leaks a prepared resource.
    if !committed || effect_plan.is_none() {
        discard_if_prepared(state, prepared_new_session).await;
    }
    // External host work runs once after a committed transaction even when
    // event publication fails; the publish error is still returned afterward.
    if committed
        && let Some(plan) = effect_plan.as_ref()
        && plan_requires_external_execution(plan)
    {
        execute_post_commit_effect(state, plan).await;
    }
    // A committed provider switch re-pins one chat role: notify every running
    // Session of that role through the registry, mirroring the direct role
    // override commands. This covers both the cutoff-bound and the cutoff-free
    // plan shapes; replay commits nothing, so it never notifies.
    if committed
        && let Some(plan) = effect_plan.as_ref()
        && let Some((role, assignment)) = role_override_from_plan(plan)
        && let Some(target) = session_target_for_assignment(state, role, &assignment)
    {
        notify_role_changed(
            Arc::clone(&state.logger),
            Arc::clone(&state.session_roles),
            role,
            target,
        )
        .await;
    }
    publish_result?;

    Ok(CommandResponse { command_id, result })
}

/// Redact a host handler failure message with the Hub logger redactor, then
/// trim/cap it. Static safe messages pass through unchanged.
fn redacted_host_failure_message(state: &AppState, message: &str) -> String {
    let redacted = state.logger.redact_text(message);
    normalize_effect_error_message(&redacted)
}

enum HostEffectInvocation {
    Gate(Result<(), HostEffectError>),
    Prepared(Result<PreparedNewSession, HostEffectError>),
}

async fn load_effect_cutoff_and_session(
    state: &AppState,
    cutoff_id: &str,
) -> Result<(Option<TurnCutoff>, Option<SessionRecord>), (ErrorCode, String)> {
    let store = state.store.clone();
    let lookup_cutoff_id = cutoff_id.to_string();
    let cutoff =
        match tokio::task::spawn_blocking(move || store.get_turn_cutoff(&lookup_cutoff_id)).await {
            Ok(Ok(cutoff)) => cutoff,
            Ok(Err(StoreError::InvalidInput(_))) => None,
            _ => return Err((ErrorCode::Internal, "internal error".to_string())),
        };
    let Some(cutoff) = cutoff else {
        return Ok((None, None));
    };
    let store = state.store.clone();
    let session_id = cutoff.session_id.clone();
    let session = match tokio::task::spawn_blocking(move || store.get_session(&session_id)).await {
        Ok(Ok(session)) => session,
        _ => return Err((ErrorCode::Internal, "internal error".to_string())),
    };
    Ok((Some(cutoff), session))
}

fn invoke_host_effect_handler(
    handler: &dyn HostEffectHandler,
    effect: &CardEffect,
    context: &HostEffectContext,
) -> HostEffectInvocation {
    match effect {
        CardEffect::OpenProviderSettings(payload) => {
            HostEffectInvocation::Gate(handler.open_provider_settings(payload, context))
        }
        CardEffect::RetryTurn(payload) => {
            HostEffectInvocation::Gate(handler.retry_turn(payload, context))
        }
        CardEffect::UseOtherProvider(payload) => {
            HostEffectInvocation::Gate(handler.use_other_provider(payload, context))
        }
        CardEffect::StartNewSession(payload) => {
            HostEffectInvocation::Prepared(handler.start_new_session(payload, context))
        }
    }
}

async fn prepare_host_effect(
    state: &AppState,
    effect: &CardEffect,
    context: &HostEffectContext,
) -> HostEffectInvocation {
    let handler = Arc::clone(&state.effect_handler);
    let is_start_new_session = matches!(effect, CardEffect::StartNewSession(_));
    let effect = effect.clone();
    let context = context.clone();
    match tokio::task::spawn_blocking(move || {
        invoke_host_effect_handler(handler.as_ref(), &effect, &context)
    })
    .await
    {
        Ok(invocation) => invocation,
        Err(_) => {
            let failure = HostEffectError::new("host effect handler unavailable");
            if is_start_new_session {
                HostEffectInvocation::Prepared(Err(failure))
            } else {
                HostEffectInvocation::Gate(Err(failure))
            }
        }
    }
}

async fn discard_if_prepared(state: &AppState, prepared: Option<PreparedNewSession>) {
    let Some(prepared) = prepared else {
        return;
    };
    let handler = Arc::clone(&state.effect_handler);
    let _ = tokio::task::spawn_blocking(move || handler.discard_prepared(&prepared)).await;
}

fn plan_requires_external_execution(plan: &CardEffectExecutionPlan) -> bool {
    !matches!(
        plan,
        CardEffectExecutionPlan::OpenProviderSettings { .. }
            | CardEffectExecutionPlan::OverrideRole { .. }
    )
}

fn effect_plan_kind(plan: &CardEffectExecutionPlan) -> &'static str {
    match plan {
        CardEffectExecutionPlan::OpenProviderSettings { .. } => "open_provider_settings",
        CardEffectExecutionPlan::RetryTurn { .. } => "retry_turn",
        CardEffectExecutionPlan::UseOtherProvider { .. }
        | CardEffectExecutionPlan::OverrideRole { .. } => "use_other_provider",
        CardEffectExecutionPlan::StartNewSession { .. } => "start_new_session",
    }
}

/// Extract the committed role re-pin carried by a provider-switch plan.
///
/// Both the cutoff-bound [`CardEffectExecutionPlan::UseOtherProvider`] and
/// the cutoff-free [`CardEffectExecutionPlan::OverrideRole`] re-pin one chat
/// role; every other plan mutates no role and yields `None`.
fn role_override_from_plan(plan: &CardEffectExecutionPlan) -> Option<(ModelRole, RoleAssignment)> {
    match plan {
        CardEffectExecutionPlan::UseOtherProvider {
            role, assignment, ..
        } => Some((*role, assignment.clone())),
        CardEffectExecutionPlan::OverrideRole { role, assignment } => {
            Some((*role, assignment.clone()))
        }
        CardEffectExecutionPlan::OpenProviderSettings { .. }
        | CardEffectExecutionPlan::RetryTurn { .. }
        | CardEffectExecutionPlan::StartNewSession { .. } => None,
    }
}

async fn execute_post_commit_effect(state: &AppState, plan: &CardEffectExecutionPlan) {
    let executor = Arc::clone(&state.effect_executor);
    let plan_for_execution = plan.clone();
    let result =
        match tokio::task::spawn_blocking(move || executor.execute(&plan_for_execution)).await {
            Ok(result) => result,
            Err(_) => Err(HostEffectError::new("host effect executor unavailable")),
        };
    if let Err(error) = result {
        let _ = state
            .logger
            .log_host_effect_error(effect_plan_kind(plan), error.message());
    }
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

/// Maps a `tessik-core` Project validation refusal onto the command error
/// surface, keeping the stable code, sanitized message, and safe structured
/// field details together. The personal-project lock routes through the
/// shared constructor so its static message stays byte-identical to the
/// store-mapped path and the contract fixture; every other refusal carries
/// the core message verbatim.
fn project_validation_failure(error: ProjectValidationError) -> CommandError {
    match &error {
        ProjectValidationError::PersonalProjectLocked { field } => personal_project_locked(field),
        other => CommandError(other.code(), other.message(), other.details().map(Box::new)),
    }
}

/// Resolves the stored Project kind for hub-side pre-validation so typed
/// refusals are deterministic before the command lock. Unknown ids and store
/// failures return `None`, leaving the atomic store transaction as the
/// authoritative checker whose not_found or typed refusal still applies.
async fn project_kind_for(state: &AppState, project_id: &str) -> Option<ProjectKind> {
    let store = state.store.clone();
    let lookup_id = project_id.to_string();
    match tokio::task::spawn_blocking(move || store.project_by_id(&lookup_id)).await {
        Ok(Ok(Some(project))) => Some(project.kind),
        _ => None,
    }
}

/// Message for Project store conflicts. A reused command id with a different
/// payload and a duplicate Project key both surface as [`StoreError::Conflict`]
/// from the atomic writer transaction, so one neutral sanitized message covers
/// both without leaking which check fired.
const PROJECT_COMMAND_CONFLICT_MESSAGE: &str = "project command conflicts with current state";
/// Safe static message for the personal Project lock refusal; the refused
/// setting travels in the structured field detail instead of the message.
const PROJECT_LOCKED_MESSAGE: &str = "personal project is locked";

/// Builds the personal-Project lock refusal shared by the hub-side
/// pre-validation and the store-mapped path: the stable dedicated code, the
/// static sanitized message byte-identical to the contract fixture, and the
/// machine-readable token of the refused setting in `details.field`. The
/// message cannot be derived from the underlying errors: `tessik-core`
/// appends a per-field prose suffix the fixture does not allow.
fn personal_project_locked(field: &str) -> CommandError {
    CommandError(
        ErrorCode::PersonalProjectLocked,
        PROJECT_LOCKED_MESSAGE.to_string(),
        Some(Box::new(ErrorDetails {
            field: Some(field.to_string()),
            ..ErrorDetails::default()
        })),
    )
}

/// Maps a Project store refusal onto the contract surface: the personal
/// Project lock keeps its dedicated code plus the machine-readable token of
/// the refused setting, unknown Projects stay `not_found`, atomic conflicts
/// stay `conflict`, and every other store refusal is a sanitized invalid
/// command whose message already comes from `tessik-core`. Nothing here
/// echoes user input or internal paths.
fn map_project_store_error(error: StoreError) -> CommandError {
    match error {
        StoreError::PersonalProjectLocked { field } => personal_project_locked(field),
        StoreError::NotFound => CommandError(ErrorCode::NotFound, "not found".to_string(), None),
        StoreError::Conflict => CommandError(
            ErrorCode::Conflict,
            PROJECT_COMMAND_CONFLICT_MESSAGE.to_string(),
            None,
        ),
        StoreError::InvalidInput(message) => CommandError(ErrorCode::InvalidCommand, message, None),
        _ => CommandError(ErrorCode::Internal, "internal error".to_string(), None),
    }
}

/// Runs one Project command's blocking store commit, maps a store refusal
/// onto the contract surface via [`map_project_store_error`], and publishes
/// the committed events. Receipt replay, key uniqueness, the row, its
/// durable event, and the receipt all share the store writer's single
/// transaction; callers only build their typed input.
async fn commit_project_command(
    state: &AppState,
    command_id: String,
    commit: impl FnOnce(Store) -> Result<CommandOutcome, StoreError> + Send + 'static,
) -> Result<CommandResponse, CommandError> {
    let store = state.store.clone();
    let outcome = match tokio::task::spawn_blocking(move || commit(store)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => return Err(map_project_store_error(error)),
        Err(_) => {
            return Err(CommandError(
                ErrorCode::Internal,
                "internal error".to_string(),
                None,
            ));
        }
    };
    publish_committed_events(state, outcome.committed_events)?;
    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

/// Commits one validated `create_project` command through the store writer;
/// receipt replay, key uniqueness, the row, its durable `project_created`
/// event, and the receipt share one transaction.
async fn execute_create_project(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    key: String,
    name: String,
    autonomy: Option<String>,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = CreateProjectInput {
        command_id: command_id.clone(),
        payload_hash,
        key,
        name,
        autonomy,
        created_at_ms,
    };
    commit_project_command(state, command_id, move |store| store.create_project(input)).await
}

/// Commits one `update_project` command; the store rechecks the stored kind
/// so the personal-project lock outranks payload errors atomically.
async fn execute_update_project(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    project_id: String,
    name: Option<String>,
    autonomy: Option<String>,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = UpdateProjectInput {
        command_id: command_id.clone(),
        payload_hash,
        project_id,
        name,
        autonomy,
        created_at_ms,
    };
    commit_project_command(state, command_id, move |store| store.update_project(input)).await
}

/// Commits one `set_project_curved_binding` command; the raw base URL is
/// normalized to its HTTPS origin by core validation inside the store.
async fn execute_set_project_curved_binding(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    project_id: String,
    curved_base_url: String,
    curved_project_key: String,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = SetProjectCurvedBindingInput {
        command_id: command_id.clone(),
        payload_hash,
        project_id,
        curved_base_url,
        curved_project_key,
        created_at_ms,
    };
    commit_project_command(state, command_id, move |store| {
        store.set_project_curved_binding(input)
    })
    .await
}

/// Commits one `clear_project_curved_binding` command; clearing an unbound
/// Project stays an idempotent success storing only the receipt.
async fn execute_clear_project_curved_binding(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    project_id: String,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = ClearProjectCurvedBindingInput {
        command_id: command_id.clone(),
        payload_hash,
        project_id,
        created_at_ms,
    };
    commit_project_command(state, command_id, move |store| {
        store.clear_project_curved_binding(input)
    })
    .await
}

fn command_internal() -> CommandError {
    CommandError(ErrorCode::Internal, "internal error".to_string(), None)
}

fn command_not_found() -> CommandError {
    CommandError(ErrorCode::NotFound, "not found".to_string(), None)
}

/// Maps a `tessik-core` Repository validation refusal onto the command error
/// surface, keeping its stable code, payload-free message, and safe
/// structured details. The personal-Project lock routes through the shared
/// constructor so its static message stays byte-identical.
fn repository_validation_failure(error: RepositoryValidationError) -> CommandError {
    match &error {
        RepositoryValidationError::PersonalProjectLocked { field } => {
            personal_project_locked(field)
        }
        other => CommandError(
            other.code(),
            other.message().to_string(),
            other.details().map(Box::new),
        ),
    }
}

/// Message for Repository store conflicts, covering duplicate names and a
/// reused command id carrying a different payload with one neutral sanitized
/// message.
const REPOSITORY_COMMAND_CONFLICT_MESSAGE: &str = "repository command conflicts with current state";

fn map_repository_store_error(error: StoreError) -> CommandError {
    match error {
        StoreError::PersonalProjectLocked { field } => personal_project_locked(field),
        StoreError::RepositoryValidation(error) => repository_validation_failure(error),
        StoreError::NotFound => command_not_found(),
        StoreError::Conflict => CommandError(
            ErrorCode::Conflict,
            REPOSITORY_COMMAND_CONFLICT_MESSAGE.to_string(),
            None,
        ),
        StoreError::InvalidInput(message) => CommandError(ErrorCode::InvalidCommand, message, None),
        _ => command_internal(),
    }
}

async fn validate_create_repository_command(
    state: &AppState,
    input: CreateRepository,
) -> Result<ValidatedNewRepository, CommandError> {
    let store = state.store.clone();
    let joined = tokio::task::spawn_blocking(move || {
        let project = match store.project_by_id(&input.project_id) {
            Ok(Some(project)) => project,
            Ok(None) => return Err(command_not_found()),
            Err(error) => return Err(map_repository_store_error(error)),
        };
        let id = new_repository_id();
        crate::repository::LocalGit
            .validate_create(project.kind, id, &input)
            .map_err(repository_validation_failure)
    })
    .await;
    match joined {
        Ok(result) => result,
        Err(_) => Err(command_internal()),
    }
}

async fn validate_update_repository_command(
    state: &AppState,
    input: UpdateRepository,
) -> Result<Option<ValidatedRepositoryUpdate>, CommandError> {
    let store = state.store.clone();
    let joined = tokio::task::spawn_blocking(move || {
        let current = match store.repository_by_id(&input.repo_id) {
            Ok(repository) => repository,
            Err(StoreError::NotFound) => return Ok(None),
            Err(error) => return Err(map_repository_store_error(error)),
        };
        let project = match store.project_by_id(&current.project_id) {
            Ok(Some(project)) => project,
            Ok(None) => return Ok(None),
            Err(error) => return Err(map_repository_store_error(error)),
        };
        crate::repository::LocalGit
            .validate_update(project.kind, &current, &input)
            .map(Some)
            .map_err(repository_validation_failure)
    })
    .await;
    match joined {
        Ok(result) => result,
        Err(_) => Err(command_internal()),
    }
}

async fn validate_remove_repository_command(
    state: &AppState,
    repo_id: String,
) -> Result<(), CommandError> {
    let store = state.store.clone();
    let joined = tokio::task::spawn_blocking(move || {
        let current = match store.repository_by_id(&repo_id) {
            Ok(repository) => repository,
            Err(StoreError::NotFound) => return Ok(()),
            Err(error) => return Err(map_repository_store_error(error)),
        };
        let project = match store.project_by_id(&current.project_id) {
            Ok(Some(project)) => project,
            Ok(None) => return Ok(()),
            Err(error) => return Err(map_repository_store_error(error)),
        };
        validate_remove_repository(project.kind, &repo_id).map_err(repository_validation_failure)
    })
    .await;
    match joined {
        Ok(result) => result,
        Err(_) => Err(command_internal()),
    }
}

async fn validate_set_project_default_repo_command(
    state: &AppState,
    project_id: String,
    repo_id: Option<String>,
) -> Result<(), CommandError> {
    let store = state.store.clone();
    let joined = tokio::task::spawn_blocking(move || {
        let project = match store.project_by_id(&project_id) {
            Ok(Some(project)) => project,
            Ok(None) => return Err(command_not_found()),
            Err(error) => return Err(map_repository_store_error(error)),
        };
        validate_set_project_default_repo(project.kind, repo_id)
            .map_err(repository_validation_failure)
    })
    .await;
    match joined {
        Ok(result) => result,
        Err(_) => Err(command_internal()),
    }
}

async fn replay_repository_receipt(
    state: &AppState,
    command_id: &str,
    payload_hash: &str,
) -> Result<Option<CommandResponse>, CommandError> {
    let store = state.store.clone();
    let lookup_id = command_id.to_string();
    let lookup_hash = payload_hash.to_string();
    let outcome = match tokio::task::spawn_blocking(move || {
        store.replay_command_receipt(&lookup_id, &lookup_hash)
    })
    .await
    {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => return Err(map_repository_store_error(error)),
        Err(_) => return Err(command_internal()),
    };
    Ok(outcome.map(|outcome| CommandResponse {
        command_id: command_id.to_string(),
        result: outcome.result,
    }))
}

async fn commit_repository_command(
    state: &AppState,
    command_id: String,
    commit: impl FnOnce(Store) -> Result<CommandOutcome, StoreError> + Send + 'static,
) -> Result<CommandResponse, CommandError> {
    let store = state.store.clone();
    let outcome = match tokio::task::spawn_blocking(move || commit(store)).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => return Err(map_repository_store_error(error)),
        Err(_) => return Err(command_internal()),
    };
    publish_committed_events(state, outcome.committed_events).map_err(CommandError::from)?;
    Ok(CommandResponse {
        command_id,
        result: outcome.result,
    })
}

async fn execute_create_repository(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    validated: ValidatedNewRepository,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = CreateRepositoryInput {
        command_id: command_id.clone(),
        payload_hash,
        project_id: validated.project_id,
        id: validated.id,
        name: validated.name,
        kind: validated.kind,
        github_slug: validated.github_slug,
        github_remote_url: validated.github_remote_url,
        local_path: validated.local_path,
        integration_branch: Some(validated.integration_branch),
        release_branch: validated.release_branch,
        checks: Some(validated.checks),
        github_required_checks: Some(validated.github_required_checks),
        risky_paths: Some(validated.risky_paths),
        created_at_ms,
    };
    commit_repository_command(state, command_id, move |store| {
        store.create_repository(input)
    })
    .await
}

async fn execute_update_repository(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    raw: UpdateRepository,
    validated: Option<ValidatedRepositoryUpdate>,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = match validated {
        Some(validated) => UpdateRepositoryInput {
            command_id: command_id.clone(),
            payload_hash,
            repo_id: validated.repo_id,
            name: validated.name,
            integration_branch: validated.integration_branch,
            release_branch: validated.release_branch,
            checks: validated.checks,
            github_required_checks: validated.github_required_checks,
            risky_paths: validated.risky_paths,
            created_at_ms,
        },
        None => UpdateRepositoryInput {
            command_id: command_id.clone(),
            payload_hash,
            repo_id: raw.repo_id,
            name: raw.name,
            integration_branch: raw.integration_branch,
            release_branch: raw.release_branch,
            checks: raw.checks,
            github_required_checks: raw.github_required_checks,
            risky_paths: raw.risky_paths,
            created_at_ms,
        },
    };
    commit_repository_command(state, command_id, move |store| {
        store.update_repository(input)
    })
    .await
}

async fn execute_remove_repository(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    repo_id: String,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = RemoveRepositoryInput {
        command_id: command_id.clone(),
        payload_hash,
        repo_id: repo_id.clone(),
        created_at_ms,
    };
    let response = commit_repository_command(state, command_id, move |store| {
        store.remove_repository(input)
    })
    .await?;
    let removed_id = match &response.result {
        CommandResult::RepositoryRemoved(repository) => repository.id.clone(),
        _ => repo_id,
    };
    let home = state.home.clone();
    let logger = Arc::clone(&state.logger);
    // Cleanup runs after the commit and only touches the Hub-managed tree;
    // a failure must never turn a committed removal into an error or touch
    // the stored local source path.
    match tokio::task::spawn_blocking(move || {
        crate::repository::remove_managed_repository(&home, &removed_id)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(_)) | Err(_) => {
            let _ = logger
                .log_host_effect_error("repository_cleanup", "managed repository cleanup failed");
        }
    }
    Ok(response)
}

async fn execute_set_project_default_repo(
    state: &AppState,
    command_id: String,
    payload_hash: String,
    project_id: String,
    repo_id: Option<String>,
    created_at_ms: i64,
) -> Result<CommandResponse, CommandError> {
    let input = SetProjectDefaultRepoInput {
        command_id: command_id.clone(),
        payload_hash,
        project_id,
        repo_id,
        created_at_ms,
    };
    commit_repository_command(state, command_id, move |store| {
        store.set_project_default_repo(input)
    })
    .await
}

fn publish_committed_events(
    state: &AppState,
    committed_events: Vec<StoredEvent>,
) -> Result<(), (ErrorCode, String)> {
    #[cfg(test)]
    if state
        .fail_next_publish
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        return Err((ErrorCode::Internal, "internal error".to_string()));
    }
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
    let mut canonical = serde_json::to_string(command).ok()?;
    let digest = Sha256::digest(canonical.as_bytes());
    zeroize::Zeroize::zeroize(&mut canonical);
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

async fn settings_for_state(
    state: &AppState,
    raw: &BTreeMap<String, serde_json::Value>,
) -> Result<Settings, ()> {
    let presence =
        keychain_presence(Arc::clone(&state.keychain), Some(Arc::clone(&state.logger))).await;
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
            "repoId" => {
                if query.repo_id.is_some() {
                    return Err("invalid query");
                }
                query.repo_id = Some(value);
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

/// Builds a plain command error envelope; the single-envelope builder is
/// [`error_response_with_details`], which this delegates to with no details
/// so detail-less envelopes stay byte-identical to the legacy shape.
fn error_response(code: ErrorCode, message: &str, request_id: &RequestId) -> Response {
    error_response_with_details(&CommandError(code, message.to_string(), None), request_id)
}

/// Renders the one [`CommandError`] envelope surface with its optional safe
/// structured details. Used directly where domain refusals carry field
/// tokens, such as the personal Project lock, and by [`error_response`] for
/// every other command error.
fn error_response_with_details(error: &CommandError, request_id: &RequestId) -> Response {
    let CommandError(code, message, details) = error;
    let status = status_for_code(code);
    let envelope = ErrorEnvelope {
        error: ErrorBody {
            code: code.clone(),
            message: message.clone(),
            request_id: Some(request_id.as_str().to_string()),
            retryable: false,
            details: details.as_deref().cloned(),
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
        ErrorCode::KeychainUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::KeychainFailure => StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::PersonalProjectLocked => StatusCode::CONFLICT,
        ErrorCode::MissingBranch => StatusCode::CONFLICT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tempfile::tempdir;
    use tessik_contract::{
        ActorKind, CARD_EFFECT_ERROR_MAX_BYTES, CardActionAuthoring, CardAnswered,
        CardAnsweredPayload, CardAuthor, CardAuthoring, CardEffectFailure,
        CardEffectOpenProviderSettings, CardEffectRetryTurn, CardEffectStartNewSession,
        CardEffectSucceeded, CardEffectUseOtherProvider, CardRead, CardReplied,
        CardRepliedWakePayload, CardResolutionResult, CardStatus, CommandResult, CutoffKind,
        EVENT_CARD_ANSWERED, EVENT_CARD_CREATED, EVENT_CARD_READ, EVENT_CARD_REPLIED,
        EVENT_CARD_REVISED, EVENT_HUB_NAME_SET, EVENT_MODEL_ROLE_CHANGED, EVENT_SESSION_RENEWED,
        EVENT_TURN_CUTOFF_DISMISSED, EVENT_TURN_CUTOFF_OPENED, EVENT_TURN_CUTOFF_RESOLVED,
        EventActor, EventPayload, ModelRole, Provider, ProviderStatus, ProviderVerification,
        RoleAssignment, SaveProviderKey, SessionKind, ThinkingLevel, TurnCutoffStatus, WakeKind,
        WakePayload, WakeRecipient,
    };
    use tessik_core::{
        CardAuthorScope, CardEffectExecutionPlan, CardIds, CardRevisionChange, MemoryKeychain,
        OpenSessionRecord, PreparedNewSession, SessionRecord, SessionRowStatus,
    };
    use tessik_store::OpenTurnCutoffInput;

    use crate::effects::{
        HostEffectExecutor, UnavailableHostEffectExecutor, UnavailableHostEffectHandler,
    };

    #[derive(Debug, Clone, PartialEq)]
    struct CapturedVerification {
        method: String,
        url: String,
        auth_header_name: String,
        auth_header_prefix: String,
        auth_header_value: String,
        non_secret_headers: Vec<(String, String)>,
        timeout: std::time::Duration,
        max_discarded_body_bytes: usize,
        follows_redirects: bool,
        validates_certificates: bool,
        uses_proxy_override: bool,
    }

    struct ScriptedTransport {
        captures: Mutex<Vec<CapturedVerification>>,
        results: Mutex<std::collections::VecDeque<Result<u16, VerificationTransportFailure>>>,
        default: Result<u16, VerificationTransportFailure>,
    }

    impl ScriptedTransport {
        fn new() -> Self {
            Self {
                captures: Mutex::new(Vec::new()),
                results: Mutex::new(std::collections::VecDeque::new()),
                default: Ok(200),
            }
        }

        fn with_default(default: Result<u16, VerificationTransportFailure>) -> Self {
            Self {
                captures: Mutex::new(Vec::new()),
                results: Mutex::new(std::collections::VecDeque::new()),
                default,
            }
        }

        fn push_result(&self, result: Result<u16, VerificationTransportFailure>) {
            self.results.lock().expect("lock results").push_back(result);
        }

        fn captures(&self) -> Vec<CapturedVerification> {
            self.captures.lock().expect("lock captures").clone()
        }
    }

    impl ProviderKeyVerificationTransport for ScriptedTransport {
        fn verify(
            &self,
            request: &VerificationRequest,
        ) -> Result<u16, VerificationTransportFailure> {
            let auth = request.auth_header();
            self.captures
                .lock()
                .expect("lock captures")
                .push(CapturedVerification {
                    method: request.method().to_string(),
                    url: request.url().to_string(),
                    auth_header_name: auth.0.to_string(),
                    auth_header_prefix: request.auth_header_prefix().to_string(),
                    auth_header_value: auth.1.expose_secret().to_string(),
                    non_secret_headers: request
                        .non_secret_headers()
                        .iter()
                        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                        .collect(),
                    timeout: request.timeout(),
                    max_discarded_body_bytes: request.max_discarded_body_bytes(),
                    follows_redirects: request.follows_redirects(),
                    validates_certificates: request.validates_certificates(),
                    uses_proxy_override: request.uses_proxy_override(),
                });
            let mut results = self.results.lock().expect("lock results");
            results.pop_front().unwrap_or(self.default)
        }
    }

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
        test_state_with_components(
            dir,
            effect_handler,
            Arc::new(UnavailableHostEffectExecutor),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        )
    }

    fn test_state_with_components(
        dir: &tempfile::TempDir,
        effect_handler: Arc<dyn HostEffectHandler>,
        effect_executor: Arc<dyn HostEffectExecutor>,
        keychain: Arc<dyn Keychain + Send + Sync>,
    ) -> (AppState, Store) {
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let state = test_state_from_store(
            dir,
            store.clone(),
            effect_handler,
            effect_executor,
            keychain,
        );
        (state, store)
    }

    fn test_state_from_store(
        dir: &tempfile::TempDir,
        store: Store,
        effect_handler: Arc<dyn HostEffectHandler>,
        effect_executor: Arc<dyn HostEffectExecutor>,
        keychain: Arc<dyn Keychain + Send + Sync>,
    ) -> AppState {
        let logger = Arc::new(HubLogger::open(dir.path()).expect("open test logger"));
        let publisher = EventPublisher::new(EVENT_PUBLISHER_CAPACITY);
        let command_lock = Arc::new(tokio::sync::Mutex::new(()));
        let turn_cutoffs = TurnCutoffService::new(
            store.clone(),
            publisher.clone(),
            Some(Arc::clone(&keychain)),
        )
        .with_command_lock(Arc::clone(&command_lock));
        AppState {
            boot_hub_name: "Tessik".to_string(),
            token: "token".to_string(),
            dev_origin: None,
            expected_host: "127.0.0.1:0".to_string(),
            store: store.clone(),
            home: dir.path().to_path_buf(),
            artifacts: ArtifactStore::new(dir.path(), store),
            publisher,
            logger,
            effect_handler,
            effect_executor,
            runtime: test_runtime(),
            keychain,
            provider_keys: Arc::new(ScriptedTransport::new()),
            session_roles: Arc::new(SessionRoleRegistry::new()),
            turn_cutoffs,
            command_lock,
            fail_next_publish: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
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

    fn hash(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn open_test_session(store: &Store, session_id: &str, session_dir: &str) -> SessionRecord {
        store
            .open_session(OpenSessionRecord {
                id: session_id.to_string(),
                kind: SessionKind::Mind,
                drone_id: None,
                session_dir: session_dir.to_string(),
                native_session_file: format!("native-{session_id}.jsonl"),
                stamp: hash('a'),
                prompt_hash: hash('b'),
                tools_hash: hash('c'),
                cwd: "/work".to_string(),
                created_at_ms: 1_700_000_000_000,
            })
            .expect("open test session")
    }

    fn open_recovery_cutoff_card(
        store: &Store,
        session: &SessionRecord,
        cutoff_id: &str,
        card_id: &str,
        revision_id: &str,
        action_id: &str,
        effect: CardEffect,
    ) -> TurnCutoff {
        let authoring = CardAuthoring {
            project_id: Some(entity(710)),
            task_id: Some(entity(711)),
            drone_id: None,
            session_id: Some(session.id.clone()),
            title: "Recover".to_string(),
            body: "Choose how to continue.".to_string(),
            actions: vec![
                test_action(action_id, "Recover", true, Some(effect)),
                test_action("decline", "Decline", false, None),
            ],
            evidence: None,
        };
        let input = OpenTurnCutoffInput {
            session_id: session.id.clone(),
            project_id: Some(entity(710)),
            task_id: Some(entity(711)),
            drone_id: None,
            kind: CutoffKind::ContextOverflow,
            stop_reason: "error".to_string(),
            error_status: Some(400),
            error_id: Some(0x0080_0000),
            retryable: Some(false),
            failed_message_id: Some("msg-user-failed".to_string()),
            card_id: Some(card_id.to_string()),
            role: None,
            provider: None,
            created_at_ms: 1_700_000_001_000,
        };
        store
            .open_turn_cutoff_with_card(
                cutoff_id,
                input,
                &CardAuthorScope::Host,
                &authoring,
                CardIds {
                    card_id: card_id.to_string(),
                    revision_id: revision_id.to_string(),
                },
            )
            .expect("open cutoff with recovery card")
            .cutoff
    }

    fn prepared_new_session_for(
        session: &SessionRecord,
        new_id: &str,
        created_at_ms: i64,
    ) -> PreparedNewSession {
        PreparedNewSession {
            previous_session_id: session.id.clone(),
            id: new_id.to_string(),
            kind: session.kind,
            session_dir: session.session_dir.clone(),
            native_session_file: format!("native-{new_id}.jsonl"),
            stamp: hash('d'),
            prompt_hash: hash('e'),
            tools_hash: hash('f'),
            cwd: session.cwd.clone(),
            created_at_ms,
        }
    }

    fn zai_mind_assignment() -> RoleAssignment {
        RoleAssignment {
            provider: Provider::Zai,
            model_id: "glm-5.3-flashx".to_string(),
            thinking_level: Some(ThinkingLevel::High),
        }
    }

    fn event_types(store: &Store) -> Vec<String> {
        store
            .events(&EventsQuery {
                limit: 100,
                ..EventsQuery::default()
            })
            .expect("read events")
            .into_iter()
            .map(|event| event.event_type)
            .collect()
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

    type HandlerHook = Box<dyn Fn() + Send + Sync>;
    type ExecutorHook =
        Box<dyn Fn(&CardEffectExecutionPlan) -> Result<(), HostEffectError> + Send + Sync>;

    struct RecordingHandler {
        calls: Mutex<Vec<(EffectCall, CardEffect, HostEffectContext)>>,
        failure: Option<String>,
        prepared: Mutex<Option<PreparedNewSession>>,
        start_new_session_hook: Mutex<Option<HandlerHook>>,
        discard_calls: Mutex<Vec<PreparedNewSession>>,
    }

    impl RecordingHandler {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                failure: None,
                prepared: Mutex::new(None),
                start_new_session_hook: Mutex::new(None),
                discard_calls: Mutex::new(Vec::new()),
            }
        }

        fn failing(message: &str) -> Self {
            Self {
                failure: Some(message.to_string()),
                ..Self::new()
            }
        }

        fn with_prepared(self, prepared: PreparedNewSession) -> Self {
            self.set_prepared(prepared);
            self
        }

        fn set_prepared(&self, prepared: PreparedNewSession) {
            *self.prepared.lock().expect("lock prepared") = Some(prepared);
        }

        fn with_start_new_session_hook(self, hook: HandlerHook) -> Self {
            *self.start_new_session_hook.lock().expect("lock start hook") = Some(hook);
            self
        }

        fn calls(&self) -> Vec<(EffectCall, CardEffect, HostEffectContext)> {
            self.calls.lock().expect("lock calls").clone()
        }

        fn discard_calls(&self) -> Vec<PreparedNewSession> {
            self.discard_calls
                .lock()
                .expect("lock discard calls")
                .clone()
        }

        fn record(
            &self,
            call: EffectCall,
            effect: CardEffect,
            context: &HostEffectContext,
        ) -> Result<(), HostEffectError> {
            self.calls
                .lock()
                .expect("lock calls")
                .push((call, effect, context.clone()));
            match &self.failure {
                Some(message) => Err(HostEffectError::new(message.clone())),
                None => Ok(()),
            }
        }
    }

    impl HostEffectHandler for RecordingHandler {
        fn open_provider_settings(
            &self,
            effect: &CardEffectOpenProviderSettings,
            context: &HostEffectContext,
        ) -> Result<(), HostEffectError> {
            self.record(
                EffectCall::OpenProviderSettings,
                CardEffect::OpenProviderSettings(effect.clone()),
                context,
            )
        }

        fn retry_turn(
            &self,
            effect: &CardEffectRetryTurn,
            context: &HostEffectContext,
        ) -> Result<(), HostEffectError> {
            self.record(
                EffectCall::RetryTurn,
                CardEffect::RetryTurn(effect.clone()),
                context,
            )
        }

        fn use_other_provider(
            &self,
            effect: &CardEffectUseOtherProvider,
            context: &HostEffectContext,
        ) -> Result<(), HostEffectError> {
            self.record(
                EffectCall::UseOtherProvider,
                CardEffect::UseOtherProvider(effect.clone()),
                context,
            )
        }

        fn start_new_session(
            &self,
            effect: &CardEffectStartNewSession,
            context: &HostEffectContext,
        ) -> Result<PreparedNewSession, HostEffectError> {
            self.record(
                EffectCall::StartNewSession,
                CardEffect::StartNewSession(effect.clone()),
                context,
            )?;
            if let Some(hook) = self
                .start_new_session_hook
                .lock()
                .expect("lock start hook")
                .as_ref()
            {
                hook();
            }
            self.prepared
                .lock()
                .expect("lock prepared")
                .clone()
                .ok_or_else(|| HostEffectError::new("new session was not prepared"))
        }

        fn discard_prepared(&self, prepared: &PreparedNewSession) {
            self.discard_calls
                .lock()
                .expect("lock discard calls")
                .push(prepared.clone());
        }
    }

    struct PanicKeychain;

    impl Keychain for PanicKeychain {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            panic!("keychain must not be probed on replay");
        }

        fn load(&self, _account: &str) -> Result<Secret, KeychainError> {
            panic!("keychain must not be probed on replay");
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            panic!("keychain must not be probed on replay");
        }
    }

    struct RecordingExecutor {
        calls: Mutex<Vec<CardEffectExecutionPlan>>,
        failure: Option<String>,
        hook: Option<ExecutorHook>,
    }

    impl RecordingExecutor {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                failure: None,
                hook: None,
            }
        }

        fn failing(message: &str) -> Self {
            Self {
                failure: Some(message.to_string()),
                ..Self::new()
            }
        }

        fn with_hook(hook: ExecutorHook) -> Self {
            Self {
                hook: Some(hook),
                ..Self::new()
            }
        }

        fn calls(&self) -> Vec<CardEffectExecutionPlan> {
            self.calls.lock().expect("lock executor calls").clone()
        }
    }

    impl HostEffectExecutor for RecordingExecutor {
        fn execute(&self, plan: &CardEffectExecutionPlan) -> Result<(), HostEffectError> {
            self.calls
                .lock()
                .expect("lock executor calls")
                .push(plan.clone());
            if let Some(hook) = self.hook.as_ref() {
                hook(plan)?;
            }
            match &self.failure {
                Some(message) => Err(HostEffectError::new(message.clone())),
                None => Ok(()),
            }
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
        let memory_keychain = Arc::new(MemoryKeychain::new());
        memory_keychain
            .store("zai", &Secret::new("test-zai-key"))
            .expect("seed zai key");
        let keychain: Arc<dyn Keychain + Send + Sync> = memory_keychain;
        let handler = Arc::new(RecordingHandler::new());
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) =
            test_state_with_components(&dir, handler.clone(), executor.clone(), keychain);

        // Action ids deliberately name a different effect than the typed
        // payload they carry, proving dispatch uses the payload variant only.
        let open_card_id = entity(230);
        let open_revision_id = entity(231);
        let open_effect = CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings {
            provider: Provider::Deepseek,
        });
        seed_card(
            &store,
            CardAuthorScope::Host,
            &open_card_id,
            &open_revision_id,
            vec![test_action(
                "action-retry-turn",
                "Open settings",
                true,
                Some(open_effect.clone()),
            )],
            1_700_000_000_000,
        );

        let retry_session = open_test_session(&store, &entity(210), "session-dispatch-retry");
        let retry_cutoff_id = entity(220);
        let retry_card_id = entity(232);
        let retry_revision_id = entity(233);
        let retry_effect = CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: retry_cutoff_id.clone(),
        });
        let retry_cutoff = open_recovery_cutoff_card(
            &store,
            &retry_session,
            &retry_cutoff_id,
            &retry_card_id,
            &retry_revision_id,
            "action-open-provider-settings",
            retry_effect.clone(),
        );

        let use_session = open_test_session(&store, &entity(211), "session-dispatch-use");
        let use_cutoff_id = entity(221);
        let use_card_id = entity(234);
        let use_revision_id = entity(235);
        let use_effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::Drone,
            provider: Provider::Zai,
            cutoff_id: Some(use_cutoff_id.clone()),
        });
        let use_cutoff = open_recovery_cutoff_card(
            &store,
            &use_session,
            &use_cutoff_id,
            &use_card_id,
            &use_revision_id,
            "action-start-new-session",
            use_effect.clone(),
        );

        let start_session = open_test_session(&store, &entity(212), "session-dispatch-start");
        let start_cutoff_id = entity(222);
        let start_card_id = entity(236);
        let start_revision_id = entity(237);
        let start_effect = CardEffect::StartNewSession(CardEffectStartNewSession {
            cutoff_id: start_cutoff_id.clone(),
        });
        let start_cutoff = open_recovery_cutoff_card(
            &store,
            &start_session,
            &start_cutoff_id,
            &start_card_id,
            &start_revision_id,
            "action-use-other-provider",
            start_effect.clone(),
        );
        let new_session_id = entity(238);
        let prepared = prepared_new_session_for(&start_session, &new_session_id, 1_700_000_002_000);
        handler.set_prepared(prepared.clone());

        let open_answers = vec![CardAnswer {
            name: "q".to_string(),
            value: "v0".to_string(),
        }];
        let response = execute_command(
            &state,
            answer_command(
                "cmd-effect-0",
                &open_card_id,
                "action-retry-turn",
                Some(open_answers.clone()),
            ),
        )
        .await
        .expect("open provider settings commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&open_card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: open_effect.clone()
            })
        );
        assert!(executor.calls().is_empty());

        let retry_answers = vec![CardAnswer {
            name: "q".to_string(),
            value: "v1".to_string(),
        }];
        execute_command(
            &state,
            answer_command(
                "cmd-effect-1",
                &retry_card_id,
                "action-open-provider-settings",
                Some(retry_answers.clone()),
            ),
        )
        .await
        .expect("retry turn commits");
        assert_eq!(
            store
                .card_resolution(&retry_card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_effect.clone()
            })
        );

        let use_answers = vec![CardAnswer {
            name: "q".to_string(),
            value: "v2".to_string(),
        }];
        execute_command(
            &state,
            answer_command(
                "cmd-effect-2",
                &use_card_id,
                "action-start-new-session",
                Some(use_answers.clone()),
            ),
        )
        .await
        .expect("use other provider commits");
        assert_eq!(
            store
                .card_resolution(&use_card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: use_effect.clone()
            })
        );

        let start_answers = vec![CardAnswer {
            name: "q".to_string(),
            value: "v3".to_string(),
        }];
        execute_command(
            &state,
            answer_command(
                "cmd-effect-3",
                &start_card_id,
                "action-use-other-provider",
                Some(start_answers.clone()),
            ),
        )
        .await
        .expect("start new session commits");
        assert_eq!(
            store
                .card_resolution(&start_card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: start_effect.clone()
            })
        );

        let calls = handler.calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(
            calls,
            vec![
                (
                    EffectCall::OpenProviderSettings,
                    open_effect,
                    HostEffectContext {
                        card_id: open_card_id.clone(),
                        revision_id: open_revision_id.clone(),
                        answers: open_answers,
                        cutoff: None,
                        session: None,
                    }
                ),
                (
                    EffectCall::RetryTurn,
                    retry_effect,
                    HostEffectContext {
                        card_id: retry_card_id.clone(),
                        revision_id: retry_revision_id,
                        answers: retry_answers,
                        cutoff: Some(retry_cutoff),
                        session: Some(retry_session.clone()),
                    }
                ),
                (
                    EffectCall::UseOtherProvider,
                    use_effect,
                    HostEffectContext {
                        card_id: use_card_id.clone(),
                        revision_id: use_revision_id,
                        answers: use_answers,
                        cutoff: Some(use_cutoff),
                        session: Some(use_session.clone()),
                    }
                ),
                (
                    EffectCall::StartNewSession,
                    start_effect,
                    HostEffectContext {
                        card_id: start_card_id.clone(),
                        revision_id: start_revision_id,
                        answers: start_answers,
                        cutoff: Some(start_cutoff),
                        session: Some(start_session.clone()),
                    }
                ),
            ]
        );

        assert_eq!(
            executor.calls(),
            vec![
                CardEffectExecutionPlan::RetryTurn {
                    session_id: retry_session.id.clone(),
                },
                CardEffectExecutionPlan::UseOtherProvider {
                    session_id: use_session.id.clone(),
                    role: ModelRole::Drone,
                    assignment: zai_mind_assignment(),
                },
                CardEffectExecutionPlan::StartNewSession {
                    previous_session_id: start_session.id.clone(),
                    session_id: new_session_id,
                    session_dir: start_session.session_dir.clone(),
                },
            ]
        );
        assert!(handler.discard_calls().is_empty());
    }

    #[tokio::test]
    async fn failing_host_effect_is_stored_once_and_replay_skips_handler() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::failing("   "));
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) = test_state_with_components(
            &dir,
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let mut receiver = state.publisher.subscribe();

        let session = open_test_session(&store, &entity(302), "session-fail");
        let card_id = entity(300);
        let revision_id = entity(301);
        let cutoff_id = entity(303);
        let effect = CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.clone(),
        });
        let cutoff = open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "retry",
            effect.clone(),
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
                effect: effect.clone(),
                message: "effect failed".to_string(),
            })
        );
        assert_eq!(handler.calls().len(), 1);
        assert_eq!(handler.calls()[0].0, EffectCall::RetryTurn);
        assert_eq!(handler.calls()[0].1, effect);
        assert_eq!(handler.calls()[0].2.cutoff, Some(cutoff));
        assert_eq!(handler.calls()[0].2.session, Some(session));
        assert!(executor.calls().is_empty());
        let event = receiver.try_recv().expect("card_answered published");
        assert_eq!(event.event_type, EVENT_CARD_ANSWERED);
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(
            store
                .get_turn_cutoff(&cutoff_id)
                .expect("cutoff")
                .expect("present")
                .status,
            TurnCutoffStatus::Open
        );

        let replay = execute_command(
            &state,
            answer_command("cmd-fail-1", &card_id, "retry", None),
        )
        .await
        .expect("replay returns stored failure");
        assert_eq!(replay, response);
        assert_eq!(handler.calls().len(), 1);
        assert!(executor.calls().is_empty());
        assert!(matches!(
            receiver.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.snapshot().expect("snapshot").seq, 3);
        let resolution = store
            .card_resolution(&card_id)
            .expect("read resolution")
            .expect("resolution recorded");
        assert_eq!(
            resolution.result,
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect,
                message: "effect failed".to_string(),
            })
        );
    }

    #[tokio::test]
    async fn open_provider_settings_leaves_cutoff_open() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::new());
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) = test_state_with_components(
            &dir,
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );

        let card_id = entity(320);
        let revision_id = entity(321);
        let session_id = entity(322);
        let provider = CardEffectOpenProviderSettings {
            provider: Provider::Deepseek,
        };
        let effect = CardEffect::OpenProviderSettings(provider.clone());
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            vec![test_action(
                "open-settings",
                "Open Settings",
                true,
                Some(effect.clone()),
            )],
            1_700_000_000_000,
        );
        store
            .open_session(OpenSessionRecord {
                id: session_id.clone(),
                kind: SessionKind::Mind,
                drone_id: None,
                session_dir: "session-open-settings".to_string(),
                native_session_file: "native-open-settings.jsonl".to_string(),
                stamp: "a".repeat(64),
                prompt_hash: "b".repeat(64),
                tools_hash: "c".repeat(64),
                cwd: "/work".to_string(),
                created_at_ms: 1_700_000_000_000,
            })
            .expect("open session");
        let cutoff = store
            .open_turn_cutoff(OpenTurnCutoffInput {
                session_id: session_id.clone(),
                project_id: Some(entity(323)),
                task_id: Some(entity(324)),
                drone_id: None,
                kind: CutoffKind::AuthMissing,
                stop_reason: "error".to_string(),
                error_status: None,
                error_id: None,
                retryable: Some(false),
                failed_message_id: Some(entity(325)),
                card_id: Some(card_id.clone()),
                role: None,
                provider: None,
                created_at_ms: 1_700_000_000_001,
            })
            .expect("open cutoff");

        let answers = vec![CardAnswer {
            name: "q".to_string(),
            value: "v".to_string(),
        }];
        let response = execute_command(
            &state,
            answer_command(
                "cmd-open-settings",
                &card_id,
                "open-settings",
                Some(answers.clone()),
            ),
        )
        .await
        .expect("effect answer commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));

        let calls = handler.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, EffectCall::OpenProviderSettings);
        assert_eq!(calls[0].1, effect);
        assert_eq!(
            calls[0].2,
            HostEffectContext {
                card_id: card_id.clone(),
                revision_id: revision_id.clone(),
                answers,
                cutoff: None,
                session: None,
            }
        );
        assert!(executor.calls().is_empty());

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
        assert_eq!(card.status, CardStatus::Answered);

        let open_cutoff = store
            .get_open_turn_cutoff(&session_id)
            .expect("read open cutoff")
            .expect("cutoff stays open");
        assert_eq!(open_cutoff.id, cutoff.cutoff.id);
        assert_eq!(open_cutoff.status, TurnCutoffStatus::Open);
        assert_eq!(open_cutoff.resolved_at, None);
        assert_eq!(open_cutoff.card_id, Some(card_id));

        let events = store
            .events(&EventsQuery {
                limit: 100,
                ..EventsQuery::default()
            })
            .expect("read events");
        assert!(
            events.iter().all(|event| {
                event.event_type != EVENT_TURN_CUTOFF_RESOLVED
                    && event.event_type != EVENT_TURN_CUTOFF_DISMISSED
            }),
            "open_provider_settings must not resolve or dismiss a cutoff"
        );
    }

    #[tokio::test]
    async fn retry_turn_commits_before_executor_and_replay_skips_handler_and_executor() {
        let dir = tempdir().expect("create tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let session = open_test_session(&store, &entity(400), "session-retry-executor");
        let cutoff_id = entity(401);
        let card_id = entity(402);
        let revision_id = entity(403);
        let effect = CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.clone(),
        });
        let cutoff = open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "recover",
            effect.clone(),
        );

        type ObservedRetry = (Option<CardStatus>, Option<TurnCutoffStatus>, Vec<String>);
        let observed = Arc::new(Mutex::new(None::<ObservedRetry>));
        let hook_store = store.clone();
        let hook_card = card_id.clone();
        let hook_cutoff = cutoff_id.clone();
        let hook_observed = Arc::clone(&observed);
        let executor = Arc::new(RecordingExecutor::with_hook(Box::new(move |_plan| {
            let card = hook_store
                .card_by_id(&hook_card)
                .expect("read card")
                .expect("card present");
            let cutoff = hook_store
                .get_turn_cutoff(&hook_cutoff)
                .expect("read cutoff")
                .expect("cutoff present");
            let events = hook_store
                .events(&EventsQuery {
                    limit: 100,
                    ..EventsQuery::default()
                })
                .expect("read events")
                .into_iter()
                .map(|event| event.event_type)
                .collect();
            *hook_observed.lock().expect("lock observed") =
                Some((Some(card.status), Some(cutoff.status), events));
            Ok(())
        })));
        let handler = Arc::new(RecordingHandler::new());
        let state = test_state_from_store(
            &dir,
            store.clone(),
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let mut receiver = state.publisher.subscribe();

        let response = execute_command(
            &state,
            answer_command("cmd-retry-exec", &card_id, "recover", None),
        )
        .await
        .expect("retry turn commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: effect.clone()
            })
        );
        assert_eq!(
            executor.calls(),
            vec![CardEffectExecutionPlan::RetryTurn {
                session_id: session.id.clone(),
            }]
        );
        let observed = observed
            .lock()
            .expect("lock observed")
            .clone()
            .expect("executor observed committed state");
        assert_eq!(observed.0, Some(CardStatus::Answered));
        assert_eq!(observed.1, Some(TurnCutoffStatus::Resolved));
        assert_eq!(
            observed.2,
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
                EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            ]
        );

        let calls = handler.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, EffectCall::RetryTurn);
        assert_eq!(calls[0].1, effect);
        assert_eq!(calls[0].2.cutoff, Some(cutoff));
        assert_eq!(calls[0].2.session, Some(session));

        let published = drain_published_events(&mut receiver);
        assert_eq!(
            published
                .iter()
                .map(|event| event.event_type.as_str())
                .collect::<Vec<_>>(),
            vec![EVENT_CARD_ANSWERED, EVENT_TURN_CUTOFF_RESOLVED]
        );

        let replay = execute_command(
            &state,
            answer_command("cmd-retry-exec", &card_id, "recover", None),
        )
        .await
        .expect("replay returns stored result");
        assert_eq!(replay, response);
        assert_eq!(handler.calls().len(), 1);
        assert_eq!(executor.calls().len(), 1);
        assert!(drain_published_events(&mut receiver).is_empty());
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
                EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn use_other_provider_configured_commits_override_cutoff_and_calls_executor() {
        let dir = tempdir().expect("create tempdir");
        let memory_keychain = Arc::new(MemoryKeychain::new());
        memory_keychain
            .store("zai", &Secret::new("test-zai-key"))
            .expect("seed zai key");
        let keychain: Arc<dyn Keychain + Send + Sync> = memory_keychain;
        let handler = Arc::new(RecordingHandler::new());
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) =
            test_state_with_components(&dir, handler.clone(), executor.clone(), keychain);

        // A running Mind Session pinned to the DeepSeek default must be
        // notified when the committed switch re-pins it to z.AI.
        let control = Arc::new(RecordingRoleControl::default());
        state
            .session_roles
            .register(
                crate::session_roles::SessionRegistration {
                    session_key: "mind-session".to_string(),
                    role: ModelRole::Mind,
                    target: SessionTarget {
                        provider: Provider::Deepseek,
                        model_id: "deepseek-v4-flash".to_string(),
                        thinking_level: ThinkingLevel::High,
                    },
                },
                Arc::clone(&control) as Arc<dyn crate::session_roles::SessionRoleControl>,
            )
            .expect("register mind session");

        let session = open_test_session(&store, &entity(410), "session-switch-configured");
        let cutoff_id = entity(411);
        let card_id = entity(412);
        let revision_id = entity(413);
        let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::Mind,
            provider: Provider::Zai,
            cutoff_id: Some(cutoff_id.clone()),
        });
        let cutoff = open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "recover",
            effect.clone(),
        );

        let response = execute_command(
            &state,
            answer_command("cmd-switch-configured", &card_id, "recover", None),
        )
        .await
        .expect("provider switch commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: effect.clone()
            })
        );
        let calls = handler.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, EffectCall::UseOtherProvider);
        assert_eq!(calls[0].1, effect);
        assert_eq!(calls[0].2.cutoff, Some(cutoff));
        assert_eq!(calls[0].2.session, Some(session.clone()));

        let assignment = zai_mind_assignment();
        assert_eq!(
            executor.calls(),
            vec![CardEffectExecutionPlan::UseOtherProvider {
                session_id: session.id.clone(),
                role: ModelRole::Mind,
                assignment: assignment.clone(),
            }]
        );
        assert_eq!(
            control.applies(),
            vec![SessionTarget {
                provider: Provider::Zai,
                model_id: "glm-5.3-flashx".to_string(),
                thinking_level: ThinkingLevel::High,
            }],
            "committed cutoff-bound switch notifies the role registry"
        );
        let snapshot = store.snapshot().expect("snapshot");
        let roles = snapshot
            .settings
            .get("model_roles")
            .expect("model role override written");
        assert_eq!(
            roles.get("mind"),
            Some(&serde_json::to_value(&assignment).expect("assignment json"))
        );
        let stored_cutoff = store
            .get_turn_cutoff(&cutoff_id)
            .expect("cutoff")
            .expect("present");
        assert_eq!(stored_cutoff.status, TurnCutoffStatus::Resolved);
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
                EVENT_MODEL_ROLE_CHANGED.to_string(),
                EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            ]
        );

        drop(state);
        let replay_handler = Arc::new(RecordingHandler::new());
        let replay_executor = Arc::new(RecordingExecutor::new());
        let replay_state = test_state_from_store(
            &dir,
            store.clone(),
            replay_handler.clone(),
            replay_executor.clone(),
            Arc::new(PanicKeychain),
        );
        let replay = execute_command(
            &replay_state,
            answer_command("cmd-switch-configured", &card_id, "recover", None),
        )
        .await
        .expect("replay skips keychain probe and returns stored result");
        assert_eq!(replay, response);
        assert!(replay_handler.calls().is_empty());
        assert!(replay_executor.calls().is_empty());
    }

    #[derive(Default)]
    struct RecordingRoleControl {
        applies: Mutex<Vec<SessionTarget>>,
    }

    impl RecordingRoleControl {
        fn applies(&self) -> Vec<SessionTarget> {
            self.applies.lock().expect("lock applies").clone()
        }
    }

    impl crate::session_roles::SessionRoleControl for RecordingRoleControl {
        fn is_idle(&self) -> bool {
            true
        }

        fn apply_role_target(
            &self,
            target: &SessionTarget,
        ) -> Result<tessik_agent::SessionTargetOutcome, crate::session_roles::RoleApplyError>
        {
            self.applies
                .lock()
                .expect("lock applies")
                .push(target.clone());
            Ok(tessik_agent::SessionTargetOutcome::Applied)
        }
    }

    #[tokio::test]
    async fn use_other_provider_without_cutoff_commits_role_override_only() {
        let dir = tempdir().expect("create tempdir");
        let memory_keychain = Arc::new(MemoryKeychain::new());
        memory_keychain
            .store("zai", &Secret::new("test-zai-key"))
            .expect("seed zai key");
        let keychain: Arc<dyn Keychain + Send + Sync> = memory_keychain;
        let handler = Arc::new(RecordingHandler::new());
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) =
            test_state_with_components(&dir, handler.clone(), executor.clone(), keychain);

        // A running Special Circumstances Session currently pinned to the
        // conflicting DeepSeek default must be notified of the re-pin.
        let control = Arc::new(RecordingRoleControl::default());
        state
            .session_roles
            .register(
                crate::session_roles::SessionRegistration {
                    session_key: "sc-session".to_string(),
                    role: ModelRole::SpecialCircumstances,
                    target: SessionTarget {
                        provider: Provider::Deepseek,
                        model_id: "deepseek-v4-flash".to_string(),
                        thinking_level: ThinkingLevel::High,
                    },
                },
                Arc::clone(&control) as Arc<dyn crate::session_roles::SessionRoleControl>,
            )
            .expect("register special circumstances session");

        // The provider-conflict Card offers a null-cutoff re-pin of the
        // review role onto z.AI; no cut-off or Session row exists.
        let card_id = entity(460);
        let revision_id = entity(461);
        let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::SpecialCircumstances,
            provider: Provider::Zai,
            cutoff_id: None,
        });
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            vec![test_action(
                "use-other",
                "Use z.AI",
                true,
                Some(effect.clone()),
            )],
            1_700_000_000_000,
        );

        let response = execute_command(
            &state,
            answer_command("cmd-switch-no-cutoff", &card_id, "use-other", None),
        )
        .await
        .expect("role override commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: effect.clone()
            })
        );

        // The handler gates the effect with no cutoff and no Session context.
        let calls = handler.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, EffectCall::UseOtherProvider);
        assert_eq!(calls[0].1, effect);
        assert_eq!(calls[0].2.cutoff, None);
        assert_eq!(calls[0].2.session, None);

        // A role-only override never reaches the post-commit executor.
        assert!(executor.calls().is_empty());

        // Exactly card_answered plus model_role_changed join the seeded
        // card_created: no cutoff opens or resolves.
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
                EVENT_MODEL_ROLE_CHANGED.to_string(),
            ]
        );

        // The sparse role override re-pins the review role to the z.AI
        // default, and no cut-off row exists anywhere.
        let assignment = RoleAssignment {
            provider: Provider::Zai,
            model_id: "glm-5.3-flashx".to_string(),
            thinking_level: Some(ThinkingLevel::High),
        };
        let snapshot = store.snapshot().expect("snapshot");
        let roles = snapshot
            .settings
            .get("model_roles")
            .expect("model role override written");
        assert_eq!(
            roles.get("special_circumstances"),
            Some(&serde_json::to_value(&assignment).expect("assignment json"))
        );
        assert!(
            store
                .list_open_turn_cutoffs()
                .expect("open cutoffs")
                .is_empty(),
            "cutoff-free answer must not create a cut-off"
        );

        // The running Special Circumstances Session was notified of the
        // committed re-pin.
        assert_eq!(
            control.applies(),
            vec![SessionTarget {
                provider: Provider::Zai,
                model_id: "glm-5.3-flashx".to_string(),
                thinking_level: ThinkingLevel::High,
            }]
        );

        drop(state);
        let replay_handler = Arc::new(RecordingHandler::new());
        let replay_executor = Arc::new(RecordingExecutor::new());
        let replay_state = test_state_from_store(
            &dir,
            store.clone(),
            replay_handler.clone(),
            replay_executor.clone(),
            Arc::new(PanicKeychain),
        );
        let replay = execute_command(
            &replay_state,
            answer_command("cmd-switch-no-cutoff", &card_id, "use-other", None),
        )
        .await
        .expect("replay skips keychain probe and returns stored result");
        assert_eq!(replay, response);
        assert!(replay_handler.calls().is_empty());
        assert!(replay_executor.calls().is_empty());
        assert_eq!(control.applies().len(), 1, "replay must not re-notify");
        assert_eq!(
            event_types(&store).len(),
            3,
            "replay must not commit new events"
        );
    }

    #[tokio::test]
    async fn use_other_provider_unconfigured_and_unavailable_keychain_record_effect_failed() {
        let keychains: [(&str, Arc<dyn Keychain + Send + Sync>); 2] = [
            ("unconfigured", Arc::new(MemoryKeychain::new())),
            (
                "unavailable",
                Arc::new(crate::keychain::OsKeychain::unavailable()),
            ),
        ];
        for (label, keychain) in keychains {
            let dir = tempdir().expect("create tempdir");
            let handler = Arc::new(RecordingHandler::new());
            let executor = Arc::new(RecordingExecutor::new());
            let (state, store) =
                test_state_with_components(&dir, handler.clone(), executor.clone(), keychain);

            let session = open_test_session(&store, &entity(420), "session-switch-failed");
            let cutoff_id = entity(421);
            let card_id = entity(422);
            let revision_id = entity(423);
            let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                target_role: ModelRole::Mind,
                provider: Provider::Zai,
                cutoff_id: Some(cutoff_id.clone()),
            });
            let cutoff = open_recovery_cutoff_card(
                &store,
                &session,
                &cutoff_id,
                &card_id,
                &revision_id,
                "recover",
                effect.clone(),
            );

            let response = execute_command(
                &state,
                answer_command(&format!("cmd-switch-{label}"), &card_id, "recover", None),
            )
            .await
            .expect("failed effect still commits");
            assert!(matches!(response.result, CommandResult::CardAnswered(_)));
            assert_eq!(
                store
                    .card_resolution(&card_id)
                    .expect("resolution")
                    .expect("present")
                    .result,
                CardResolutionResult::EffectFailed(CardEffectFailure {
                    effect: effect.clone(),
                    message: "provider is not configured".to_string(),
                }),
                "case {label}"
            );
            let calls = handler.calls();
            assert_eq!(calls.len(), 1, "case {label}");
            assert_eq!(calls[0].0, EffectCall::UseOtherProvider, "case {label}");
            assert_eq!(calls[0].2.cutoff, Some(cutoff), "case {label}");
            assert_eq!(calls[0].2.session, Some(session), "case {label}");
            assert!(executor.calls().is_empty(), "case {label}");
            assert!(
                !store
                    .snapshot()
                    .expect("snapshot")
                    .settings
                    .contains_key("model_roles"),
                "case {label}"
            );
            assert_eq!(
                store
                    .get_turn_cutoff(&cutoff_id)
                    .expect("cutoff")
                    .expect("present")
                    .status,
                TurnCutoffStatus::Open,
                "case {label}"
            );
            assert_eq!(
                event_types(&store),
                vec![
                    EVENT_CARD_CREATED.to_string(),
                    EVENT_TURN_CUTOFF_OPENED.to_string(),
                    EVENT_CARD_ANSWERED.to_string(),
                ],
                "case {label}"
            );
        }
    }

    #[tokio::test]
    async fn start_new_session_renews_session_dismisses_cutoff_and_calls_executor() {
        let dir = tempdir().expect("create tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let session = open_test_session(&store, &entity(430), "session-renew");
        let cutoff_id = entity(431);
        let card_id = entity(432);
        let revision_id = entity(433);
        let new_session_id = entity(434);
        let effect = CardEffect::StartNewSession(CardEffectStartNewSession {
            cutoff_id: cutoff_id.clone(),
        });
        let cutoff = open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "start-new",
            effect.clone(),
        );
        let prepared = prepared_new_session_for(&session, &new_session_id, 1_700_000_002_000);

        type ObservedRenewal = (
            Option<SessionRowStatus>,
            Option<SessionRowStatus>,
            Option<TurnCutoffStatus>,
        );
        let observed = Arc::new(Mutex::new(None::<ObservedRenewal>));
        let hook_store = store.clone();
        let hook_old = session.id.clone();
        let hook_new = new_session_id.clone();
        let hook_cutoff = cutoff_id.clone();
        let hook_observed = Arc::clone(&observed);
        let executor = Arc::new(RecordingExecutor::with_hook(Box::new(move |_plan| {
            let old = hook_store
                .get_session(&hook_old)
                .expect("read old session")
                .expect("old session present");
            let new = hook_store
                .get_session(&hook_new)
                .expect("read new session")
                .expect("new session present");
            let cutoff = hook_store
                .get_turn_cutoff(&hook_cutoff)
                .expect("read cutoff")
                .expect("cutoff present");
            *hook_observed.lock().expect("lock observed") =
                Some((Some(old.status), Some(new.status), Some(cutoff.status)));
            Ok(())
        })));
        let handler = Arc::new(RecordingHandler::new().with_prepared(prepared.clone()));
        let state = test_state_from_store(
            &dir,
            store.clone(),
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let mut receiver = state.publisher.subscribe();

        let response = execute_command(
            &state,
            answer_command("cmd-start-new", &card_id, "start-new", None),
        )
        .await
        .expect("start new session commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: effect.clone()
            })
        );
        let calls = handler.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, EffectCall::StartNewSession);
        assert_eq!(calls[0].1, effect);
        assert_eq!(calls[0].2.cutoff, Some(cutoff));
        assert_eq!(calls[0].2.session, Some(session.clone()));
        assert!(handler.discard_calls().is_empty());

        assert_eq!(
            executor.calls(),
            vec![CardEffectExecutionPlan::StartNewSession {
                previous_session_id: session.id.clone(),
                session_id: new_session_id.clone(),
                session_dir: session.session_dir.clone(),
            }]
        );
        let observed =
            (*observed.lock().expect("lock observed")).expect("executor observed committed state");
        assert_eq!(observed.0, Some(SessionRowStatus::Closed));
        assert_eq!(observed.1, Some(SessionRowStatus::Open));
        assert_eq!(observed.2, Some(TurnCutoffStatus::Dismissed));

        let old_session = store
            .get_session(&session.id)
            .expect("old session")
            .expect("present");
        assert_eq!(old_session.status, SessionRowStatus::Closed);
        assert!(old_session.closed_at_ms.is_some());
        let new_session = store
            .get_session(&new_session_id)
            .expect("new session")
            .expect("present");
        assert_eq!(new_session.status, SessionRowStatus::Open);
        assert_eq!(
            new_session.native_session_file,
            prepared.native_session_file
        );
        assert_eq!(new_session.session_dir, prepared.session_dir);
        let stored_cutoff = store
            .get_turn_cutoff(&cutoff_id)
            .expect("cutoff")
            .expect("present");
        assert_eq!(stored_cutoff.status, TurnCutoffStatus::Dismissed);
        assert!(stored_cutoff.resolved_at.is_some());

        let events = event_types(&store);
        assert_eq!(
            events,
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
                EVENT_SESSION_RENEWED.to_string(),
                EVENT_TURN_CUTOFF_DISMISSED.to_string(),
            ]
        );
        let stored_events = store
            .events(&EventsQuery {
                limit: 100,
                ..EventsQuery::default()
            })
            .expect("read events");
        let renewed = stored_events
            .iter()
            .find(|event| event.event_type == EVENT_SESSION_RENEWED)
            .expect("session_renewed event present");
        assert_eq!(
            renewed.payload.fields.get("previousSessionId"),
            Some(&serde_json::json!(session.id))
        );
        assert_eq!(
            renewed.payload.fields.get("sessionId"),
            Some(&serde_json::json!(new_session_id))
        );
        assert_eq!(
            renewed.payload.fields.get("reason"),
            Some(&serde_json::json!("context_overflow"))
        );
        let published = drain_published_events(&mut receiver);
        assert_eq!(
            published
                .iter()
                .map(|event| event.event_type.as_str())
                .collect::<Vec<_>>(),
            vec![
                EVENT_CARD_ANSWERED,
                EVENT_SESSION_RENEWED,
                EVENT_TURN_CUTOFF_DISMISSED
            ]
        );
    }

    #[tokio::test]
    async fn start_new_session_publish_failure_executes_plan_once_and_replay_does_not_replay() {
        let dir = tempdir().expect("create tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let session = open_test_session(&store, &entity(435), "session-renew-publish-fail");
        let cutoff_id = entity(436);
        let card_id = entity(437);
        let revision_id = entity(438);
        let new_session_id = entity(439);
        let effect = CardEffect::StartNewSession(CardEffectStartNewSession {
            cutoff_id: cutoff_id.clone(),
        });
        open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "start-new",
            effect.clone(),
        );
        let prepared = prepared_new_session_for(&session, &new_session_id, 1_700_000_002_000);
        let handler = Arc::new(RecordingHandler::new().with_prepared(prepared));
        let executor = Arc::new(RecordingExecutor::new());
        let state = test_state_from_store(
            &dir,
            store.clone(),
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let mut receiver = state.publisher.subscribe();
        state
            .fail_next_publish
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let command = answer_command("cmd-start-publish-fail", &card_id, "start-new", None);
        let error = execute_command(&state, command.clone())
            .await
            .expect_err("publish failure surfaces after commit");
        assert_eq!(
            error,
            CommandError(ErrorCode::Internal, "internal error".to_string(), None)
        );
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: effect.clone(),
            })
        );
        assert_eq!(handler.calls().len(), 1);
        assert!(handler.discard_calls().is_empty());
        assert_eq!(
            executor.calls(),
            vec![CardEffectExecutionPlan::StartNewSession {
                previous_session_id: session.id.clone(),
                session_id: new_session_id.clone(),
                session_dir: session.session_dir.clone(),
            }]
        );
        assert_eq!(
            store
                .get_session(&session.id)
                .expect("old session")
                .expect("present")
                .status,
            SessionRowStatus::Closed
        );
        assert_eq!(
            store
                .get_session(&new_session_id)
                .expect("new session")
                .expect("present")
                .status,
            SessionRowStatus::Open
        );
        assert_eq!(
            store
                .get_turn_cutoff(&cutoff_id)
                .expect("cutoff")
                .expect("present")
                .status,
            TurnCutoffStatus::Dismissed
        );
        let committed_events = event_types(&store);
        assert_eq!(
            committed_events,
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
                EVENT_SESSION_RENEWED.to_string(),
                EVENT_TURN_CUTOFF_DISMISSED.to_string(),
            ]
        );
        assert!(drain_published_events(&mut receiver).is_empty());

        let replay = execute_command(&state, command)
            .await
            .expect("replay returns stored committed answer");
        assert!(matches!(replay.result, CommandResult::CardAnswered(_)));
        assert_eq!(handler.calls().len(), 1);
        assert!(handler.discard_calls().is_empty());
        assert_eq!(executor.calls().len(), 1);
        assert_eq!(event_types(&store), committed_events);
        assert!(drain_published_events(&mut receiver).is_empty());
    }

    #[tokio::test]
    async fn start_new_session_handler_failure_records_effect_failed_atomically() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::failing("  host refused preparation  "));
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) = test_state_with_components(
            &dir,
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let session = open_test_session(&store, &entity(440), "session-prepare-failed");
        let cutoff_id = entity(441);
        let card_id = entity(442);
        let revision_id = entity(443);
        let effect = CardEffect::StartNewSession(CardEffectStartNewSession {
            cutoff_id: cutoff_id.clone(),
        });
        let cutoff = open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "start-new",
            effect.clone(),
        );

        let response = execute_command(
            &state,
            answer_command("cmd-start-fail", &card_id, "start-new", None),
        )
        .await
        .expect("failed effect still commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect: effect.clone(),
                message: "host refused preparation".to_string(),
            })
        );
        let calls = handler.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, EffectCall::StartNewSession);
        assert_eq!(calls[0].2.cutoff, Some(cutoff));
        assert_eq!(calls[0].2.session, Some(session.clone()));
        assert!(handler.discard_calls().is_empty());
        assert!(executor.calls().is_empty());
        assert_eq!(
            store
                .get_turn_cutoff(&cutoff_id)
                .expect("cutoff")
                .expect("present")
                .status,
            TurnCutoffStatus::Open
        );
        assert_eq!(
            store
                .get_session(&session.id)
                .expect("session")
                .expect("present")
                .status,
            SessionRowStatus::Open
        );
        assert_eq!(store.snapshot().expect("snapshot").sessions.len(), 1);
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
            ]
        );

        let replay = execute_command(
            &state,
            answer_command("cmd-start-fail", &card_id, "start-new", None),
        )
        .await
        .expect("replay returns stored failure");
        assert_eq!(replay, response);
        assert_eq!(handler.calls().len(), 1);
        assert_eq!(event_types(&store).len(), 3);
    }

    #[tokio::test]
    async fn start_new_session_store_refusal_discards_prepared_and_writes_nothing() {
        let dir = tempdir().expect("create tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let session = open_test_session(&store, &entity(450), "session-refused");
        let cutoff_id = entity(451);
        let card_id = entity(452);
        let revision_id = entity(453);
        let new_session_id = entity(454);
        let effect = CardEffect::StartNewSession(CardEffectStartNewSession {
            cutoff_id: cutoff_id.clone(),
        });
        open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "start-new",
            effect,
        );
        let prepared = prepared_new_session_for(&session, &new_session_id, 1_700_000_002_000);

        let hook_store = store.clone();
        let hook_card = card_id.clone();
        let handler = Arc::new(
            RecordingHandler::new()
                .with_prepared(prepared.clone())
                .with_start_new_session_hook(Box::new(move || {
                    hook_store
                        .withdraw_card(&CardAuthorScope::Host, &hook_card, 1_700_000_003_000)
                        .expect("withdraw card during preparation");
                })),
        );
        let executor = Arc::new(RecordingExecutor::new());
        let state = test_state_from_store(
            &dir,
            store.clone(),
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );

        let command = answer_command("cmd-start-refused", &card_id, "start-new", None);
        let command_hash = payload_hash(&command.command).expect("payload hash");
        let error = execute_command(&state, command)
            .await
            .expect_err("withdrawn card refuses answer after preparation");
        assert_eq!(error.0, ErrorCode::Conflict);
        assert_eq!(error.1, "card is not open");
        assert_eq!(handler.calls().len(), 1);
        assert_eq!(handler.discard_calls(), vec![prepared]);
        assert!(executor.calls().is_empty());
        assert!(
            store
                .card_resolution(&card_id)
                .expect("resolution lookup")
                .is_none()
        );
        assert_eq!(
            store
                .lookup_command_receipt("cmd-start-refused", &command_hash)
                .expect("receipt lookup"),
            None
        );
        assert_eq!(
            store
                .card_by_id(&card_id)
                .expect("card")
                .expect("present")
                .status,
            CardStatus::Withdrawn
        );
        assert!(
            store
                .get_session(&new_session_id)
                .expect("new session lookup")
                .is_none()
        );
        let events = event_types(&store);
        assert!(!events.contains(&EVENT_CARD_ANSWERED.to_string()));
        assert!(!events.contains(&EVENT_SESSION_RENEWED.to_string()));
    }

    #[tokio::test]
    async fn start_new_session_effect_failed_after_preparation_discards_prepared() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::new());
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) = test_state_with_components(
            &dir,
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let session = open_test_session(&store, &entity(450), "session-invalid-prepared");
        let cutoff_id = entity(451);
        let card_id = entity(452);
        let revision_id = entity(453);
        let new_session_id = entity(454);
        let effect = CardEffect::StartNewSession(CardEffectStartNewSession {
            cutoff_id: cutoff_id.clone(),
        });
        let cutoff = open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "start-new",
            effect.clone(),
        );
        let mut prepared = prepared_new_session_for(&session, &new_session_id, 1_700_000_002_000);
        prepared.session_dir = "other-session-dir".to_string();
        handler.set_prepared(prepared.clone());

        let response = execute_command(
            &state,
            answer_command("cmd-start-invalid-prepared", &card_id, "start-new", None),
        )
        .await
        .expect("failed effect still commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect,
                message: "renewal session directory must match previous session directory"
                    .to_string(),
            })
        );
        assert_eq!(handler.discard_calls(), vec![prepared]);
        assert!(executor.calls().is_empty());
        assert_eq!(
            store
                .get_turn_cutoff(&cutoff_id)
                .expect("cutoff")
                .expect("present"),
            cutoff
        );
        assert!(
            store
                .get_session(&new_session_id)
                .expect("session")
                .is_none()
        );
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn post_commit_executor_failure_logs_sanitized_and_restart_replay_executes_nothing() {
        let dir = tempdir().expect("create tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let session = open_test_session(&store, &entity(460), "session-executor-failure");
        let cutoff_id = entity(461);
        let card_id = entity(462);
        let revision_id = entity(463);
        let effect = CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.clone(),
        });
        open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "recover",
            effect.clone(),
        );
        let handler = Arc::new(RecordingHandler::new());
        let executor = Arc::new(RecordingExecutor::failing(
            "  executor failed with secret-marker-123  ",
        ));
        let state = test_state_from_store(
            &dir,
            store.clone(),
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        state
            .logger
            .register_secret(Secret::new("secret-marker-123"));
        let mut receiver = state.publisher.subscribe();

        let command = answer_command("cmd-executor-fail", &card_id, "recover", None);
        let response = execute_command(&state, command.clone())
            .await
            .expect("executor failure does not fail committed command");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded { effect })
        );
        assert_eq!(
            store
                .get_turn_cutoff(&cutoff_id)
                .expect("cutoff")
                .expect("present")
                .status,
            TurnCutoffStatus::Resolved
        );
        assert_eq!(handler.calls().len(), 1);
        assert_eq!(executor.calls().len(), 1);
        let published = drain_published_events(&mut receiver);
        assert_eq!(
            published
                .iter()
                .map(|event| event.event_type.as_str())
                .collect::<Vec<_>>(),
            vec![EVENT_CARD_ANSWERED, EVENT_TURN_CUTOFF_RESOLVED]
        );

        let log_text = std::fs::read_to_string(
            dir.path()
                .join("logs")
                .join(crate::logging::ACTIVE_LOG_NAME),
        )
        .expect("read hub log");
        let log_line = log_text
            .lines()
            .find(|line| line.contains("host_effect_error"))
            .expect("host_effect_error log line");
        assert!(log_line.contains("\"effect\":\"retry_turn\""), "{log_line}");
        assert!(log_line.contains("executor failed with"), "{log_line}");
        assert!(!log_line.contains("secret-marker-123"), "{log_line}");
        assert!(log_line.contains("[redacted]"), "{log_line}");

        let events_before_replay = event_types(&store);
        let resolution_id = store
            .card_resolution(&card_id)
            .expect("resolution")
            .expect("present")
            .resolution_id;

        drop(state);
        let restart_handler = Arc::new(RecordingHandler::new());
        let restart_executor = Arc::new(RecordingExecutor::new());
        let restarted_state = test_state_from_store(
            &dir,
            store.clone(),
            restart_handler.clone(),
            restart_executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let replay = execute_command(&restarted_state, command)
            .await
            .expect("replay returns stored result after restart");
        assert_eq!(replay, response);
        assert!(restart_handler.calls().is_empty());
        assert!(restart_executor.calls().is_empty());
        assert_eq!(event_types(&store), events_before_replay);
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .resolution_id,
            resolution_id
        );
    }

    #[tokio::test]
    async fn unavailable_host_effect_handler_records_effect_failed_atomically() {
        let dir = tempdir().expect("create tempdir");
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) = test_state_with_components(
            &dir,
            Arc::new(UnavailableHostEffectHandler),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let session = open_test_session(&store, &entity(470), "session-unavailable");
        let cutoff_id = entity(471);
        let card_id = entity(472);
        let revision_id = entity(473);
        let effect = CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.clone(),
        });
        open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "recover",
            effect.clone(),
        );

        let response = execute_command(
            &state,
            answer_command("cmd-unavailable", &card_id, "recover", None),
        )
        .await
        .expect("failed effect still commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        assert_eq!(
            store
                .card_resolution(&card_id)
                .expect("resolution")
                .expect("present")
                .result,
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect,
                message: "host effect handler unavailable".to_string(),
            })
        );
        assert!(executor.calls().is_empty());
        assert_eq!(
            store
                .get_turn_cutoff(&cutoff_id)
                .expect("cutoff")
                .expect("present")
                .status,
            TurnCutoffStatus::Open
        );
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_ANSWERED.to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn host_effect_handler_failure_redacts_secrets_patterns_and_paths() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::failing(
            "  handler failed reading /home/private/tessik/state.db with \
             Authorization: Bearer bearer-handler-marker, api_key=api-handler-marker, \
             sk-live-handler-marker-123 and loaded-handler-marker-456  ",
        ));
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) = test_state_with_components(
            &dir,
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        state
            .logger
            .register_secret(Secret::new("loaded-handler-marker-456"));
        let session = open_test_session(&store, &entity(474), "session-handler-redaction");
        let cutoff_id = entity(475);
        let card_id = entity(476);
        let revision_id = entity(477);
        let effect = CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.clone(),
        });
        open_recovery_cutoff_card(
            &store,
            &session,
            &cutoff_id,
            &card_id,
            &revision_id,
            "recover",
            effect,
        );

        let response = execute_command(
            &state,
            answer_command("cmd-handler-redaction", &card_id, "recover", None),
        )
        .await
        .expect("failed effect still commits");
        assert!(matches!(response.result, CommandResult::CardAnswered(_)));
        let stored = store
            .card_resolution(&card_id)
            .expect("resolution")
            .expect("present")
            .result;
        let CardResolutionResult::EffectFailed(failure) = stored else {
            panic!("expected effect failed resolution, got {stored:?}");
        };
        let message = failure.message;
        for marker in [
            "/home/private/tessik/state.db",
            "bearer-handler-marker",
            "api-handler-marker",
            "sk-live-handler-marker-123",
            "loaded-handler-marker-456",
        ] {
            assert!(!message.contains(marker), "leaked {marker} in {message}");
        }
        assert!(
            message.contains("handler failed reading [redacted]"),
            "{message}"
        );
        assert!(message.contains("[redacted]"), "{message}");
        assert!(executor.calls().is_empty());

        let response_json = serde_json::to_string(&response).expect("serialize response");
        let mut event_json = String::new();
        for event in store
            .events(&EventsQuery {
                limit: 100,
                ..EventsQuery::default()
            })
            .expect("read events")
        {
            let wire = event_from_stored(event).expect("event wire");
            event_json.push_str(&serde_json::to_string(&wire).expect("serialize event"));
        }
        let log_text = std::fs::read_to_string(
            dir.path()
                .join("logs")
                .join(crate::logging::ACTIVE_LOG_NAME),
        )
        .expect("read hub log");
        for marker in [
            "/home/private/tessik/state.db",
            "bearer-handler-marker",
            "api-handler-marker",
            "sk-live-handler-marker-123",
            "loaded-handler-marker-456",
        ] {
            assert!(!response_json.contains(marker), "response leaked {marker}");
            assert!(!event_json.contains(marker), "events leaked {marker}");
            assert!(!log_text.contains(marker), "log leaked {marker}");
        }
    }

    #[tokio::test]
    async fn answer_card_refuses_stale_effect_revision_and_non_host_effect_cards() {
        let dir = tempdir().expect("create tempdir");
        let handler = Arc::new(RecordingHandler::new());
        let executor = Arc::new(RecordingExecutor::new());
        let (state, store) = test_state_with_components(
            &dir,
            handler.clone(),
            executor.clone(),
            Arc::new(crate::keychain::OsKeychain::unavailable()),
        );
        let card_id = entity(480);
        let revision_id = entity(481);
        let new_revision_id = entity(482);
        let effect = CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings {
            provider: Provider::Deepseek,
        });
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            vec![test_action(
                "recover",
                "Recover",
                true,
                Some(effect.clone()),
            )],
            1_700_000_000_000,
        );
        store
            .revise_card(
                &CardAuthorScope::Host,
                &card_id,
                &new_revision_id,
                &CardRevisionChange {
                    title: None,
                    body: Some("Revised body".to_string()),
                    actions: Some(vec![test_action("other", "Other", true, None)]),
                    evidence: None,
                },
                1_700_000_001_000,
            )
            .expect("revise card");

        let stale = execute_command(
            &state,
            answer_command("cmd-stale-revision", &card_id, "recover", None),
        )
        .await
        .expect_err("stale revision action is refused");
        assert_eq!(stale.0, ErrorCode::InvalidCommand);
        assert_eq!(stale.1, "card action was not found on the current revision");
        assert!(handler.calls().is_empty());
        assert!(executor.calls().is_empty());
        assert_eq!(
            store
                .card_by_id(&card_id)
                .expect("card")
                .expect("present")
                .status,
            CardStatus::Open
        );
        assert!(
            store
                .card_resolution(&card_id)
                .expect("resolution lookup")
                .is_none()
        );
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_CARD_CREATED.to_string(),
                EVENT_CARD_REVISED.to_string(),
            ]
        );

        let mind_authoring = CardAuthoring {
            project_id: None,
            task_id: None,
            drone_id: None,
            session_id: None,
            title: "Non-host effect".to_string(),
            body: "Must be refused".to_string(),
            actions: vec![test_action("recover", "Recover", true, Some(effect))],
            evidence: None,
        };
        let error = store
            .emit_card(
                &CardAuthorScope::Mind,
                &mind_authoring,
                CardIds {
                    card_id: entity(483),
                    revision_id: entity(484),
                },
                1_700_000_002_000,
            )
            .expect_err("non-host effect-bearing card is refused");
        match error {
            StoreError::InvalidInput(message) => assert_eq!(
                message,
                "only host-authored cards may declare action effects"
            ),
            other => panic!("unexpected store error {other:?}"),
        }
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
                Err(KeychainError::NotFound)
            }
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn keychain_presence_probes_present_accounts_and_unavailable_seam() {
        let dir = tempdir().expect("create tempdir");
        let logger = Arc::new(HubLogger::open(dir.path()).expect("open test logger"));
        let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(FakeKeychain {
            accounts: vec!["deepseek"],
            unavailable: false,
        });
        let presence = keychain_presence(keychain, Some(Arc::clone(&logger))).await;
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
        let presence = keychain_presence(unavailable_keychain, Some(logger)).await;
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

    fn save_provider_key_command(
        command_id: &str,
        provider: Provider,
        key: &str,
    ) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::SaveProviderKey(SaveProviderKey {
                provider,
                key: key.to_string(),
            }),
        }
    }

    fn remove_provider_key_command(command_id: &str, provider: Provider) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::RemoveProviderKey(RemoveProviderKey { provider }),
        }
    }

    fn verify_provider_key_command(command_id: &str, provider: Provider) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::VerifyProviderKey(VerifyProviderKey { provider }),
        }
    }

    fn provider_state_with(
        dir: &tempfile::TempDir,
        keychain: Arc<dyn Keychain + Send + Sync>,
        transport: Arc<ScriptedTransport>,
    ) -> (AppState, Store) {
        let (mut state, store) = test_state(dir);
        state.keychain = keychain;
        state.provider_keys = transport;
        (state, store)
    }

    struct CountingKeychain {
        inner: tessik_core::MemoryKeychain,
        store_calls: Mutex<usize>,
        load_calls: Mutex<usize>,
        delete_calls: Mutex<usize>,
    }

    impl CountingKeychain {
        fn new() -> Self {
            Self {
                inner: tessik_core::MemoryKeychain::new(),
                store_calls: Mutex::new(0),
                load_calls: Mutex::new(0),
                delete_calls: Mutex::new(0),
            }
        }

        fn counts(&self) -> (usize, usize, usize) {
            (
                *self.store_calls.lock().expect("store calls"),
                *self.load_calls.lock().expect("load calls"),
                *self.delete_calls.lock().expect("delete calls"),
            )
        }
    }

    impl Keychain for CountingKeychain {
        fn store(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
            *self.store_calls.lock().expect("store calls") += 1;
            self.inner.store(account, secret)
        }

        fn load(&self, account: &str) -> Result<Secret, KeychainError> {
            *self.load_calls.lock().expect("load calls") += 1;
            self.inner.load(account)
        }

        fn delete(&self, account: &str) -> Result<(), KeychainError> {
            *self.delete_calls.lock().expect("delete calls") += 1;
            self.inner.delete(account)
        }
    }

    struct ErrorKeychain {
        error: KeychainError,
    }

    impl Keychain for ErrorKeychain {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            Err(self.error)
        }

        fn load(&self, _account: &str) -> Result<Secret, KeychainError> {
            Err(self.error)
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Err(self.error)
        }
    }

    #[tokio::test]
    async fn save_provider_key_sends_exact_requests_and_commits_sanitized_status() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(tessik_core::MemoryKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );
        let deepseek_key = "notarealdeepseekkey";
        let zai_key = "notarealzaikey";

        let deepseek = execute_command(
            &state,
            save_provider_key_command("cmd-save-ds", Provider::Deepseek, deepseek_key),
        )
        .await
        .expect("save deepseek");
        assert_eq!(
            deepseek.result,
            CommandResult::ProviderKeySaved(ProviderStatus {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Verified,
            })
        );
        let captures = transport.captures();
        assert_eq!(captures.len(), 1);
        let captured = &captures[0];
        assert_eq!(captured.method, "GET");
        assert_eq!(captured.url, "https://api.deepseek.com/models");
        assert_eq!(captured.auth_header_name, "authorization");
        assert_eq!(captured.auth_header_prefix, "Bearer ");
        assert_eq!(captured.auth_header_value, format!("Bearer {deepseek_key}"));
        assert!(captured.non_secret_headers.is_empty());
        assert_eq!(captured.timeout, std::time::Duration::from_secs(10));
        assert_eq!(captured.max_discarded_body_bytes, 16 * 1024);
        assert!(!captured.follows_redirects);
        assert!(captured.validates_certificates);
        assert!(!captured.uses_proxy_override);
        assert!(!captured.url.contains(deepseek_key));
        assert!(
            captured
                .non_secret_headers
                .iter()
                .all(|(name, value)| !name.contains(deepseek_key) && !value.contains(deepseek_key))
        );

        let zai = execute_command(
            &state,
            save_provider_key_command("cmd-save-zai", Provider::Zai, zai_key),
        )
        .await
        .expect("save zai");
        assert_eq!(
            zai.result,
            CommandResult::ProviderKeySaved(ProviderStatus {
                provider: Provider::Zai,
                configured: true,
                verification: ProviderVerification::Verified,
            })
        );
        let captures = transport.captures();
        assert_eq!(captures.len(), 2);
        let captured = &captures[1];
        assert_eq!(captured.method, "GET");
        assert_eq!(captured.url, "https://api.z.ai/api/anthropic/v1/models");
        assert_eq!(captured.auth_header_name, "x-api-key");
        assert_eq!(captured.auth_header_prefix, "");
        assert_eq!(captured.auth_header_value, zai_key);
        assert_eq!(
            captured.non_secret_headers,
            vec![("anthropic-version".to_string(), "2023-06-01".to_string())]
        );
        assert_eq!(captured.timeout, std::time::Duration::from_secs(10));
        assert_eq!(captured.max_discarded_body_bytes, 16 * 1024);
        assert!(!captured.follows_redirects);
        assert!(captured.validates_certificates);
        assert!(!captured.uses_proxy_override);
        assert!(!captured.url.contains(zai_key));

        assert_eq!(
            keychain
                .load("deepseek")
                .expect("deepseek key retained")
                .expose_secret(),
            deepseek_key
        );
        assert_eq!(
            keychain
                .load("zai")
                .expect("zai key retained")
                .expose_secret(),
            zai_key
        );

        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 2);
        assert!(!snapshot.settings.contains_key("model_roles"));
        let raw_status = snapshot
            .settings
            .get("provider_status")
            .expect("provider status setting");
        assert!(raw_status["deepseek"]["checkedAt"].is_i64());
        assert!(raw_status["zai"]["checkedAt"].is_i64());
        let serialized = serde_json::to_string(raw_status).expect("serialize raw status");
        assert!(!serialized.contains(deepseek_key));
        assert!(!serialized.contains(zai_key));

        let settings = settings_from_raw(
            &snapshot.settings,
            KeychainPresence {
                present: [true, true],
                unavailable: false,
            },
        )
        .expect("project status");
        assert_eq!(
            settings.provider_status,
            vec![
                ProviderStatus {
                    provider: Provider::Deepseek,
                    configured: true,
                    verification: ProviderVerification::Verified,
                },
                ProviderStatus {
                    provider: Provider::Zai,
                    configured: true,
                    verification: ProviderVerification::Verified,
                },
            ]
        );
        let events = store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("events");
        assert_eq!(events.len(), 2);
        for (event, provider) in events.iter().zip([Provider::Deepseek, Provider::Zai]) {
            assert_eq!(event.event_type, "provider_status_changed");
            assert_eq!(
                event.payload,
                EventPayload::from_provider_status_changed(
                    &tessik_contract::ProviderStatusChangedPayload {
                        provider,
                        configured: true,
                        verification: ProviderVerification::Verified,
                    }
                )
            );
            assert_eq!(
                raw_status[provider.as_str()]["checkedAt"].as_i64(),
                Some(event.created_at_ms),
                "settings checkedAt must equal the committed event createdAt"
            );
            let wire_event = event_from_stored(event.clone()).expect("event wire");
            let event_json = serde_json::to_string(&wire_event).expect("serialize event");
            assert!(!event_json.contains(deepseek_key));
            assert!(!event_json.contains(zai_key));
            assert!(!event_json.contains("checkedAt"));
        }
    }

    #[tokio::test]
    async fn provider_key_save_maps_statuses_and_retains_rejected_key() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(tessik_core::MemoryKeychain::new());
        let transport = Arc::new(ScriptedTransport::with_default(Ok(401)));
        let (state, store) = provider_state_with(
            &dir,
            Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );
        let key = "notarealrejectedkey";

        let rejected = execute_command(
            &state,
            save_provider_key_command("cmd-rejected", Provider::Deepseek, key),
        )
        .await
        .expect("save rejected");
        assert_eq!(
            rejected.result,
            CommandResult::ProviderKeySaved(ProviderStatus {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Rejected,
            })
        );
        assert_eq!(
            keychain
                .load("deepseek")
                .expect("key retained")
                .expose_secret(),
            key
        );

        let timeout_transport = Arc::new(ScriptedTransport::with_default(Err(
            VerificationTransportFailure::Timeout,
        )));
        let mut state_timeout = state.clone();
        state_timeout.provider_keys = timeout_transport;
        let unverified = execute_command(
            &state_timeout,
            save_provider_key_command("cmd-timeout", Provider::Zai, "zai-timeout-key"),
        )
        .await
        .expect("save timeout");
        assert_eq!(
            unverified.result,
            CommandResult::ProviderKeySaved(ProviderStatus {
                provider: Provider::Zai,
                configured: true,
                verification: ProviderVerification::Unverified,
            })
        );
        assert_eq!(
            keychain.load("zai").expect("zai retained").expose_secret(),
            "zai-timeout-key"
        );
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(
            snapshot.settings.get("provider_status"),
            Some(&serde_json::json!({
                "deepseek": {"verification": "rejected", "checkedAt": snapshot_checked_at(&snapshot, "deepseek")},
                "zai": {"verification": "unverified", "checkedAt": snapshot_checked_at(&snapshot, "zai")},
            }))
        );
    }

    fn snapshot_checked_at(snapshot: &tessik_store::SnapshotData, account: &str) -> i64 {
        snapshot
            .settings
            .get("provider_status")
            .and_then(|value| value.get(account))
            .and_then(|entry| entry.get("checkedAt"))
            .and_then(serde_json::Value::as_i64)
            .expect("checkedAt integer")
    }

    #[tokio::test]
    async fn provider_key_verify_missing_key_skips_network_and_commits_receipt_only() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(tessik_core::MemoryKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            keychain as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );

        let response = execute_command(
            &state,
            verify_provider_key_command("cmd-verify-missing", Provider::Deepseek),
        )
        .await
        .expect("verify missing");
        assert_eq!(
            response.result,
            CommandResult::ProviderKeyVerified(ProviderStatus {
                provider: Provider::Deepseek,
                configured: false,
                verification: ProviderVerification::Unverified,
            })
        );
        assert!(transport.captures().is_empty());
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 0);
        assert!(!snapshot.settings.contains_key("provider_status"));
        assert!(
            store
                .events(&EventsQuery {
                    limit: 10,
                    ..EventsQuery::default()
                })
                .expect("events")
                .is_empty()
        );

        let replay = execute_command(
            &state,
            verify_provider_key_command("cmd-verify-missing", Provider::Deepseek),
        )
        .await
        .expect("replay verify missing");
        assert_eq!(replay.result, response.result);
        assert!(transport.captures().is_empty());
        assert_eq!(store.snapshot().expect("snapshot").seq, 0);

        let conflict = execute_command(
            &state,
            verify_provider_key_command("cmd-verify-missing", Provider::Zai),
        )
        .await
        .expect_err("conflicting payload");
        assert_eq!(conflict.0, ErrorCode::Conflict);
        assert_eq!(conflict.1, PROVIDER_KEY_CONFLICT_MESSAGE);
        assert!(transport.captures().is_empty());
    }

    #[tokio::test]
    async fn provider_key_verify_existing_verifies_and_remove_clears_checked_at() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(tessik_core::MemoryKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );
        execute_command(
            &state,
            save_provider_key_command("cmd-save-existing", Provider::Deepseek, "sk-existing"),
        )
        .await
        .expect("save");
        assert_eq!(
            store
                .snapshot()
                .expect("snapshot")
                .settings
                .get("provider_status")
                .and_then(|v| v.get("deepseek"))
                .and_then(|v| v.get("verification"))
                .and_then(serde_json::Value::as_str),
            Some("verified")
        );

        transport.push_result(Ok(403));
        let verified = execute_command(
            &state,
            verify_provider_key_command("cmd-verify-existing", Provider::Deepseek),
        )
        .await
        .expect("verify existing");
        assert_eq!(
            verified.result,
            CommandResult::ProviderKeyVerified(ProviderStatus {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Rejected,
            })
        );
        assert_eq!(transport.captures().len(), 2);
        assert_eq!(
            keychain
                .load("deepseek")
                .expect("key retained")
                .expose_secret(),
            "sk-existing"
        );
        assert_eq!(store.snapshot().expect("snapshot").seq, 2);

        let removed = execute_command(
            &state,
            remove_provider_key_command("cmd-remove-existing", Provider::Deepseek),
        )
        .await
        .expect("remove");
        assert_eq!(
            removed.result,
            CommandResult::ProviderKeyRemoved(ProviderStatus {
                provider: Provider::Deepseek,
                configured: false,
                verification: ProviderVerification::Unverified,
            })
        );
        assert!(matches!(
            keychain.load("deepseek"),
            Err(KeychainError::NotFound)
        ));
        let snapshot = store.snapshot().expect("snapshot after remove");
        assert_eq!(snapshot.seq, 3);
        assert_eq!(
            snapshot.settings.get("provider_status"),
            Some(&serde_json::json!({
                "deepseek": {"verification": "unverified"}
            }))
        );
        let events = store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("events");
        assert_eq!(events.len(), 3);
        assert_eq!(
            events[2].payload,
            EventPayload::from_provider_status_changed(
                &tessik_contract::ProviderStatusChangedPayload {
                    provider: Provider::Deepseek,
                    configured: false,
                    verification: ProviderVerification::Unverified,
                }
            )
        );

        let replay_remove = execute_command(
            &state,
            remove_provider_key_command("cmd-remove-existing", Provider::Deepseek),
        )
        .await
        .expect("replay remove");
        assert_eq!(replay_remove.result, removed.result);
        assert_eq!(store.snapshot().expect("snapshot replay").seq, 3);
        assert_eq!(transport.captures().len(), 2);
    }

    #[tokio::test]
    async fn provider_key_replay_skips_keychain_and_network_and_conflicts() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(CountingKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );

        let first = execute_command(
            &state,
            save_provider_key_command("cmd-replay-save", Provider::Deepseek, "sk-first"),
        )
        .await
        .expect("first save");
        assert_eq!(keychain.counts(), (1, 0, 0));
        assert_eq!(transport.captures().len(), 1);
        assert_eq!(store.snapshot().expect("snapshot").seq, 1);

        let replay = execute_command(
            &state,
            save_provider_key_command("cmd-replay-save", Provider::Deepseek, "sk-first"),
        )
        .await
        .expect("replay save");
        assert_eq!(replay.result, first.result);
        assert_eq!(keychain.counts(), (1, 0, 0));
        assert_eq!(transport.captures().len(), 1);
        assert_eq!(store.snapshot().expect("snapshot").seq, 1);

        let conflict = execute_command(
            &state,
            save_provider_key_command("cmd-replay-save", Provider::Deepseek, "sk-second"),
        )
        .await
        .expect_err("conflicting payload");
        assert_eq!(conflict.0, ErrorCode::Conflict);
        assert_eq!(keychain.counts(), (1, 0, 0));
        assert_eq!(transport.captures().len(), 1);
        assert_eq!(store.snapshot().expect("snapshot").seq, 1);
        assert_eq!(
            keychain
                .load("deepseek")
                .expect("original key")
                .expose_secret(),
            "sk-first"
        );
    }

    #[tokio::test]
    async fn provider_key_commit_separates_recovery_conflict_from_receipt_conflict() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(tessik_core::MemoryKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );

        // Seed an open auth cut-off with its linked recovery Card, then resolve
        // it directly so a planned resolution for it goes stale before commit.
        let session_id = entity(70);
        store
            .open_session(OpenSessionRecord {
                id: session_id.clone(),
                kind: SessionKind::Mind,
                drone_id: None,
                session_dir: "stale-recovery-session".to_string(),
                native_session_file: "native-stale.jsonl".to_string(),
                stamp: std::iter::repeat_n('a', 64).collect(),
                prompt_hash: std::iter::repeat_n('b', 64).collect(),
                tools_hash: std::iter::repeat_n('c', 64).collect(),
                cwd: "/work".to_string(),
                created_at_ms: 1_700_000_000_000,
            })
            .expect("open session");
        let cutoff_id = entity(71);
        let card_ids = CardIds {
            card_id: entity(72),
            revision_id: entity(73),
        };
        let cutoff_input = OpenTurnCutoffInput {
            session_id: session_id.clone(),
            project_id: None,
            task_id: None,
            drone_id: None,
            kind: CutoffKind::AuthMissing,
            stop_reason: "error".to_string(),
            error_status: None,
            error_id: None,
            retryable: None,
            failed_message_id: None,
            card_id: Some(card_ids.card_id.clone()),
            role: Some(ModelRole::Mind),
            provider: Some(Provider::Deepseek),
            created_at_ms: 1_700_000_000_000,
        };
        let authoring = CardAuthoring {
            project_id: None,
            task_id: None,
            drone_id: None,
            session_id: Some(session_id.clone()),
            title: "Add your DeepSeek key".to_string(),
            body: "Tessik can't use DeepSeek because no API key is saved.".to_string(),
            actions: vec![test_action(
                "open_settings",
                "Open Settings",
                true,
                Some(CardEffect::OpenProviderSettings(
                    CardEffectOpenProviderSettings {
                        provider: Provider::Deepseek,
                    },
                )),
            )],
            evidence: None,
        };
        store
            .open_turn_cutoff_with_card(
                &cutoff_id,
                cutoff_input,
                &CardAuthorScope::Host,
                &authoring,
                card_ids.clone(),
            )
            .expect("open cutoff with card");
        store
            .resolve_turn_cutoff(&cutoff_id, 1_700_000_010_000)
            .expect("resolve seeded cutoff");

        // A fresh commandId whose planned recovery targets the already-resolved
        // cut-off is a recovery state conflict, never the commandId payload
        // conflict message.
        let stale_input = ProviderKeyStatusInput {
            command_id: "cmd-stale-recovery".to_string(),
            payload_hash: "stale-recovery-hash".to_string(),
            provider: Provider::Deepseek,
            outcome: ProviderKeyStatusOutcome::Verified {
                verification: ProviderVerification::Verified,
            },
            completed_at_ms: 1_700_000_010_000,
        };
        let error = commit_provider_key_status(
            &state,
            stale_input,
            ProviderKeyRecoveryInput::ResolveCutoffs {
                resolved_at_ms: 1_700_000_010_000,
                cutoff_ids: vec![cutoff_id.clone()],
            },
            "cmd-stale-recovery".to_string(),
        )
        .await
        .expect_err("stale recovery must refuse the combined commit");
        assert_eq!(error.0, ErrorCode::Conflict);
        assert_eq!(error.1, PROVIDER_KEY_RECOVERY_CONFLICT_MESSAGE);
        assert_ne!(error.1, PROVIDER_KEY_CONFLICT_MESSAGE);
        assert!(
            store
                .lookup_command_receipt("cmd-stale-recovery", "stale-recovery-hash")
                .expect("receipt lookup")
                .is_none(),
            "a refused recovery must leave no receipt"
        );
        assert!(
            !store
                .snapshot()
                .expect("snapshot")
                .settings
                .contains_key("provider_status"),
            "a refused recovery must write no provider status"
        );

        // A reused commandId carrying a different payload remains the accurate
        // receipt payload conflict.
        let first_input = ProviderKeyStatusInput {
            command_id: "cmd-reuse-payload".to_string(),
            payload_hash: "first-payload-hash".to_string(),
            provider: Provider::Deepseek,
            outcome: ProviderKeyStatusOutcome::Verified {
                verification: ProviderVerification::Verified,
            },
            completed_at_ms: 1_700_000_020_000,
        };
        let (response, committed) = commit_provider_key_status(
            &state,
            first_input.clone(),
            ProviderKeyRecoveryInput::None,
            "cmd-reuse-payload".to_string(),
        )
        .await
        .expect("first commit stores the receipt");
        assert!(committed);
        let conflicting_input = ProviderKeyStatusInput {
            payload_hash: "second-payload-hash".to_string(),
            ..first_input
        };
        let conflict = commit_provider_key_status(
            &state,
            conflicting_input,
            ProviderKeyRecoveryInput::None,
            "cmd-reuse-payload".to_string(),
        )
        .await
        .expect_err("different payload under one command id must conflict");
        assert_eq!(conflict.0, ErrorCode::Conflict);
        assert_eq!(conflict.1, PROVIDER_KEY_CONFLICT_MESSAGE);
        assert_eq!(
            store
                .lookup_command_receipt("cmd-reuse-payload", "first-payload-hash")
                .expect("receipt lookup"),
            Some(response.result)
        );
    }

    #[tokio::test]
    async fn provider_key_commands_reject_non_chat_provider_and_invalid_keys() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(CountingKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );
        let sentinel = "sk-invalid-sentinel-77";

        for command in [
            save_provider_key_command("cmd-local-save", Provider::LocalJev, sentinel),
            remove_provider_key_command("cmd-local-remove", Provider::LocalJev),
            verify_provider_key_command("cmd-local-verify", Provider::LocalJev),
        ] {
            let error = execute_command(&state, command)
                .await
                .expect_err("local_jev refused");
            assert_eq!(error.0, ErrorCode::InvalidCommand);
            assert_eq!(error.1, PROVIDER_KEY_PROVIDER_MESSAGE);
            assert!(!error.1.contains(sentinel));
        }

        let oversized = "x".repeat(4097);
        for key in ["", "   ", "bad\nkey", oversized.as_str()] {
            let error = execute_command(
                &state,
                save_provider_key_command("cmd-bad-key", Provider::Deepseek, key),
            )
            .await
            .expect_err("invalid key refused");
            assert_eq!(error.0, ErrorCode::InvalidCommand);
            assert!(!error.1.contains(sentinel));
            if !key.is_empty() {
                assert!(!error.1.contains(key));
            }
        }
        assert_eq!(keychain.counts(), (0, 0, 0));
        assert!(transport.captures().is_empty());
        assert_eq!(store.snapshot().expect("snapshot").seq, 0);
        assert!(
            store
                .events(&EventsQuery {
                    limit: 10,
                    ..EventsQuery::default()
                })
                .expect("events")
                .is_empty()
        );
        assert_eq!(
            store
                .lookup_command_receipt("cmd-local-save", "anything")
                .expect("no receipt"),
            None
        );
    }

    #[tokio::test]
    async fn provider_key_commands_surface_typed_keychain_errors() {
        let dir = tempdir().expect("create tempdir");
        let unavailable: Arc<dyn Keychain + Send + Sync> = Arc::new(ErrorKeychain {
            error: KeychainError::Unavailable,
        });
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) =
            provider_state_with(&dir, Arc::clone(&unavailable), Arc::clone(&transport));

        for command in [
            save_provider_key_command("cmd-unavail-save", Provider::Deepseek, "sk-x"),
            remove_provider_key_command("cmd-unavail-remove", Provider::Deepseek),
            verify_provider_key_command("cmd-unavail-verify", Provider::Deepseek),
        ] {
            let error = execute_command(&state, command)
                .await
                .expect_err("keychain unavailable");
            assert_eq!(error.0, ErrorCode::KeychainUnavailable);
            assert_eq!(error.1, "keychain unavailable");
        }
        assert_eq!(store.snapshot().expect("snapshot").seq, 0);
        assert!(transport.captures().is_empty());

        let store_failure = Arc::new(ErrorKeychain {
            error: KeychainError::Store,
        });
        let mut store_failure_state = state.clone();
        store_failure_state.keychain = store_failure;
        let save_error = execute_command(
            &store_failure_state,
            save_provider_key_command("cmd-fail-save", Provider::Deepseek, "sk-x"),
        )
        .await
        .expect_err("store failure");
        assert_eq!(save_error.0, ErrorCode::KeychainFailure);

        let delete_failure = Arc::new(ErrorKeychain {
            error: KeychainError::Delete,
        });
        let mut delete_failure_state = state.clone();
        delete_failure_state.keychain = delete_failure;
        let delete_error = execute_command(
            &delete_failure_state,
            remove_provider_key_command("cmd-fail-delete", Provider::Deepseek),
        )
        .await
        .expect_err("delete failure");
        assert_eq!(delete_error.0, ErrorCode::KeychainFailure);

        let load_failure = Arc::new(ErrorKeychain {
            error: KeychainError::Load,
        });
        let mut load_failure_state = state;
        load_failure_state.keychain = load_failure;
        let verify_error = execute_command(
            &load_failure_state,
            verify_provider_key_command("cmd-fail-load", Provider::Deepseek),
        )
        .await
        .expect_err("load failure");
        assert_eq!(verify_error.0, ErrorCode::KeychainFailure);
        assert_eq!(store.snapshot().expect("snapshot").seq, 0);
        assert!(transport.captures().is_empty());
    }

    #[tokio::test]
    async fn provider_key_remove_missing_key_is_idempotent_success() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(tessik_core::MemoryKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            keychain as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );

        let removed = execute_command(
            &state,
            remove_provider_key_command("cmd-remove-missing", Provider::Deepseek),
        )
        .await
        .expect("removing a missing key is idempotent");
        assert_eq!(
            removed.result,
            CommandResult::ProviderKeyRemoved(ProviderStatus {
                provider: Provider::Deepseek,
                configured: false,
                verification: ProviderVerification::Unverified,
            })
        );
        assert!(transport.captures().is_empty());
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 1);
        assert_eq!(
            snapshot.settings.get("provider_status"),
            Some(&serde_json::json!({
                "deepseek": {"verification": "unverified"}
            }))
        );
        let events = store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "provider_status_changed");

        let replay = execute_command(
            &state,
            remove_provider_key_command("cmd-remove-missing", Provider::Deepseek),
        )
        .await
        .expect("replay remove missing");
        assert_eq!(replay.result, removed.result);
        assert_eq!(store.snapshot().expect("snapshot replay").seq, 1);
    }

    #[tokio::test]
    async fn provider_key_verify_missing_matches_snapshot_projection() {
        let dir = tempdir().expect("create tempdir");
        let keychain = Arc::new(tessik_core::MemoryKeychain::new());
        let transport = Arc::new(ScriptedTransport::new());
        let (state, store) = provider_state_with(
            &dir,
            keychain as Arc<dyn Keychain + Send + Sync>,
            Arc::clone(&transport),
        );
        store
            .set_setting(
                "provider_status",
                r#"{"zai":{"verification":"rejected","checkedAt":5}}"#,
                5,
            )
            .expect("seed stored verification");

        let response = execute_command(
            &state,
            verify_provider_key_command("cmd-verify-projected", Provider::Zai),
        )
        .await
        .expect("verify missing");
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 0);
        assert_eq!(
            snapshot.settings.get("provider_status"),
            Some(&serde_json::json!({
                "zai": {"verification": "rejected", "checkedAt": 5}
            }))
        );
        let settings =
            settings_from_raw(&snapshot.settings, KeychainPresence::default()).expect("project");
        let projected = settings
            .provider_status
            .iter()
            .find(|entry| entry.provider == Provider::Zai)
            .expect("zai projection");
        assert_eq!(
            response.result,
            CommandResult::ProviderKeyVerified(projected.clone())
        );
        assert_eq!(
            projected,
            &ProviderStatus {
                provider: Provider::Zai,
                configured: false,
                verification: ProviderVerification::Rejected,
            }
        );
        assert!(transport.captures().is_empty());
        assert!(
            store
                .events(&EventsQuery {
                    limit: 10,
                    ..EventsQuery::default()
                })
                .expect("events")
                .is_empty()
        );
    }

    struct BlockingTransport {
        entered: std::sync::mpsc::Sender<()>,
        release: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl ProviderKeyVerificationTransport for BlockingTransport {
        fn verify(
            &self,
            _request: &VerificationRequest,
        ) -> Result<u16, VerificationTransportFailure> {
            self.entered.send(()).expect("signal verification entered");
            let (lock, condvar) = &*self.release;
            let mut released = lock.lock().expect("lock release");
            while !*released {
                released = condvar.wait(released).expect("wait release");
            }
            Ok(200)
        }
    }

    fn release_blocking_transport(release: &Arc<(Mutex<bool>, std::sync::Condvar)>) {
        let (lock, condvar) = &**release;
        let mut released = lock.lock().expect("lock release");
        *released = true;
        condvar.notify_all();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provider_key_verification_does_not_hold_global_command_lock() {
        let dir = tempdir().expect("create tempdir");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let transport = Arc::new(BlockingTransport {
            entered: entered_tx,
            release: Arc::clone(&release),
        });
        let (mut state, store) = test_state(&dir);
        state.keychain = Arc::new(tessik_core::MemoryKeychain::new());
        state.provider_keys = transport;

        let save_state = state.clone();
        let save_handle = tokio::spawn(async move {
            execute_command(
                &save_state,
                save_provider_key_command("cmd-lock-save", Provider::Deepseek, "sk-lock-key"),
            )
            .await
        });
        tokio::task::spawn_blocking(move || {
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("verification entered")
        })
        .await
        .expect("entered task");

        let name_result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            execute_command(&state, test_command("cmd-lock-name", "Lock Independent")),
        )
        .await;
        let before_release = current_epoch_ms().expect("clock");
        release_blocking_transport(&release);
        let save = save_handle
            .await
            .expect("join save")
            .expect("save provider key");

        let name = name_result
            .expect("non-provider command must not wait on command_lock during verification")
            .expect("set hub name");
        assert_eq!(
            name.result,
            CommandResult::HubNameSet(HubNameSet {
                hub_name: "Lock Independent".to_string(),
            })
        );
        assert_eq!(
            save.result,
            CommandResult::ProviderKeySaved(ProviderStatus {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Verified,
            })
        );
        let events = store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("events");
        assert_eq!(events.len(), 2);
        let save_event = events
            .iter()
            .find(|event| event.event_type == "provider_status_changed")
            .expect("provider status event");
        assert!(
            save_event.created_at_ms >= before_release,
            "checkedAt/event timestamp must be captured after verification work completes"
        );
        assert_eq!(
            snapshot_checked_at(&store.snapshot().expect("snapshot"), "deepseek"),
            save_event.created_at_ms
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_same_command_id_replay_returns_stored_result_and_publishes_one_event() {
        let dir = tempdir().expect("create tempdir");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let transport = Arc::new(BlockingTransport {
            entered: entered_tx,
            release: Arc::clone(&release),
        });
        let (mut state, store) = test_state(&dir);
        state.keychain = Arc::new(tessik_core::MemoryKeychain::new());
        state.provider_keys = transport;
        let mut publisher_rx = state.publisher.subscribe();

        let first_state = state.clone();
        let first_handle = tokio::spawn(async move {
            execute_command(
                &first_state,
                save_provider_key_command("cmd-concurrent", Provider::Deepseek, "sk-concurrent"),
            )
            .await
        });
        let second_state = state.clone();
        let second_handle = tokio::spawn(async move {
            execute_command(
                &second_state,
                save_provider_key_command("cmd-concurrent", Provider::Deepseek, "sk-concurrent"),
            )
            .await
        });
        tokio::task::spawn_blocking(move || {
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("first verification entered");
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("second verification entered");
        })
        .await
        .expect("entered tasks");
        release_blocking_transport(&release);

        let first = first_handle.await.expect("join first").expect("first save");
        let second = second_handle
            .await
            .expect("join second")
            .expect("second save");
        assert_eq!(first.result, second.result);
        assert_eq!(
            first.result,
            CommandResult::ProviderKeySaved(ProviderStatus {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Verified,
            })
        );
        let events = store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "provider_status_changed");
        assert_eq!(store.snapshot().expect("snapshot").seq, 1);

        let published = publisher_rx.try_recv().expect("one published event");
        assert_eq!(published.event_type, "provider_status_changed");
        assert!(matches!(
            publisher_rx.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn keychain_presence_registers_loaded_secret_with_logger() {
        let dir = tempdir().expect("create tempdir");
        let logger = Arc::new(HubLogger::open(dir.path()).expect("open test logger"));
        let sentinel = "sk-presence-redacted-sentinel";
        struct StaticKeychain {
            secret: String,
        }
        impl Keychain for StaticKeychain {
            fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
                Ok(())
            }
            fn load(&self, account: &str) -> Result<Secret, KeychainError> {
                if account == "deepseek" {
                    Ok(Secret::new(self.secret.clone()))
                } else {
                    Err(KeychainError::NotFound)
                }
            }
            fn delete(&self, _account: &str) -> Result<(), KeychainError> {
                Ok(())
            }
        }
        let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(StaticKeychain {
            secret: sentinel.to_string(),
        });
        let presence = keychain_presence(keychain, Some(Arc::clone(&logger))).await;
        assert!(presence.configured(Provider::Deepseek));
        logger
            .log_http_request(
                &RequestId::generate(),
                "GET",
                &format!("/api/probe/{sentinel}"),
                200,
            )
            .expect("write log");
        let log_text =
            std::fs::read_to_string(dir.path().join("logs").join("hub.log")).expect("read log");
        assert!(!log_text.contains(sentinel));
        assert!(log_text.contains("[redacted]"));
    }

    fn run_test_git(path: &std::path::Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Tessik Test")
            .env("GIT_AUTHOR_EMAIL", "tessik-test@example.com")
            .env("GIT_COMMITTER_NAME", "Tessik Test")
            .env("GIT_COMMITTER_EMAIL", "tessik-test@example.com")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_test_git_repo(path: &std::path::Path, branch: &str) {
        std::fs::create_dir_all(path).expect("create repo dir");
        run_test_git(path, &["init", "-b", branch]);
        run_test_git(path, &["commit", "--allow-empty", "-m", "init"]);
    }

    fn create_test_project(store: &Store, command_id: &str, key: &str) -> String {
        let outcome = store
            .create_project(CreateProjectInput {
                command_id: command_id.to_string(),
                payload_hash: format!("hash-{command_id}"),
                key: key.to_string(),
                name: format!("{key} Project"),
                autonomy: None,
                created_at_ms: 1_700_000_000_000,
            })
            .expect("create project");
        match outcome.result {
            CommandResult::ProjectCreated(project) => project.id,
            other => panic!("unexpected project result: {other:?}"),
        }
    }

    fn create_repository_request(
        command_id: &str,
        project_id: &str,
        name: &str,
        path: &str,
    ) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::CreateRepository(CreateRepository {
                project_id: project_id.to_string(),
                name: name.to_string(),
                kind: RepositoryKind::Local,
                github_slug: None,
                github_remote_url: None,
                local_path: Some(path.to_string()),
                integration_branch: None,
                release_branch: None,
                checks: None,
                github_required_checks: None,
                risky_paths: None,
            }),
        }
    }

    fn update_repository_request(
        command_id: &str,
        repo_id: &str,
        name: &str,
        integration_branch: &str,
        release_branch: Option<&str>,
    ) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::UpdateRepository(UpdateRepository {
                repo_id: repo_id.to_string(),
                name: name.to_string(),
                integration_branch: integration_branch.to_string(),
                release_branch: release_branch.map(str::to_string),
                checks: Vec::new(),
                github_required_checks: Vec::new(),
                risky_paths: Vec::new(),
            }),
        }
    }

    fn remove_repository_request(command_id: &str, repo_id: &str) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::RemoveRepository(RemoveRepository {
                repo_id: repo_id.to_string(),
            }),
        }
    }

    fn set_default_repo_request(
        command_id: &str,
        project_id: &str,
        repo_id: Option<&str>,
    ) -> CommandRequest {
        CommandRequest {
            command_id: command_id.to_string(),
            command: Command::SetProjectDefaultRepo(SetProjectDefaultRepo {
                project_id: project_id.to_string(),
                repo_id: repo_id.map(str::to_string),
            }),
        }
    }

    fn repository_id_from(response: &CommandResponse) -> String {
        match &response.result {
            CommandResult::RepositoryCreated(repository) => repository.id.clone(),
            other => panic!("expected repository_created, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn repository_create_replay_precedes_local_git_validation_and_publishes_nothing() {
        let dir = tempdir().expect("tempdir");
        let (state, store) = test_state(&dir);
        let project_id = create_test_project(&store, "cmd-project-create-replay", "ACME");
        let repo_path = dir.path().join("source-repo");
        init_test_git_repo(&repo_path, "working");
        let path_text = repo_path.to_str().expect("utf8 path").to_string();
        let request =
            create_repository_request("cmd-create-replay", &project_id, "acme", &path_text);
        let mut receiver = state.publisher.subscribe();
        let first = execute_command(&state, request.clone())
            .await
            .expect("first create commits");
        let _ = repository_id_from(&first);
        let events_after_first = event_types(&store);
        assert_eq!(
            events_after_first
                .iter()
                .filter(|event_type| event_type.as_str() == "repository_created")
                .count(),
            1
        );
        assert_eq!(drain_published_events(&mut receiver).len(), 1);

        std::fs::remove_dir_all(&repo_path).expect("remove local source");
        let replay = execute_command(&state, request.clone())
            .await
            .expect("replay succeeds after local source removal");
        assert_eq!(replay, first);
        assert_eq!(event_types(&store), events_after_first);
        assert!(drain_published_events(&mut receiver).is_empty());

        let mut conflicting = request;
        if let Command::CreateRepository(input) = &mut conflicting.command {
            input.name = "other-name".to_string();
        }
        let error = execute_command(&state, conflicting)
            .await
            .expect_err("different payload under one command id conflicts");
        assert_eq!(error.0, ErrorCode::Conflict);
        assert_eq!(error.1, REPOSITORY_COMMAND_CONFLICT_MESSAGE);
        assert_eq!(event_types(&store), events_after_first);
        assert!(drain_published_events(&mut receiver).is_empty());
    }

    #[tokio::test]
    async fn repository_update_replay_precedes_branch_and_source_validation() {
        let dir = tempdir().expect("tempdir");
        let (state, store) = test_state(&dir);
        let project_id = create_test_project(&store, "cmd-project-update-replay", "ACME");
        let repo_path = dir.path().join("source-repo");
        init_test_git_repo(&repo_path, "working");
        run_test_git(&repo_path, &["branch", "release"]);
        let path_text = repo_path.to_str().expect("utf8 path").to_string();
        let created = execute_command(
            &state,
            create_repository_request("cmd-create-update-replay", &project_id, "acme", &path_text),
        )
        .await
        .expect("create repository");
        let repo_id = repository_id_from(&created);
        let update = update_repository_request(
            "cmd-update-replay",
            &repo_id,
            "acme-renamed",
            "release",
            None,
        );
        let mut receiver = state.publisher.subscribe();
        let first = execute_command(&state, update.clone())
            .await
            .expect("first update commits");
        assert!(matches!(first.result, CommandResult::RepositoryUpdated(_)));
        let events_after_first = event_types(&store);
        assert_eq!(drain_published_events(&mut receiver).len(), 1);

        run_test_git(&repo_path, &["branch", "-D", "release"]);
        let branch_replay = execute_command(&state, update.clone())
            .await
            .expect("replay succeeds after branch removal");
        assert_eq!(branch_replay, first);
        assert_eq!(event_types(&store), events_after_first);
        assert!(drain_published_events(&mut receiver).is_empty());

        std::fs::remove_dir_all(&repo_path).expect("remove local source");
        let source_replay = execute_command(&state, update.clone())
            .await
            .expect("replay succeeds after source removal");
        assert_eq!(source_replay, first);
        assert_eq!(event_types(&store), events_after_first);
        assert!(drain_published_events(&mut receiver).is_empty());

        let conflicting = update_repository_request(
            "cmd-update-replay",
            &repo_id,
            "different-name",
            "working",
            None,
        );
        let error = execute_command(&state, conflicting)
            .await
            .expect_err("different payload under one command id conflicts");
        assert_eq!(error.0, ErrorCode::Conflict);
        assert_eq!(error.1, REPOSITORY_COMMAND_CONFLICT_MESSAGE);
        assert_eq!(event_types(&store), events_after_first);
        assert!(drain_published_events(&mut receiver).is_empty());
    }

    #[tokio::test]
    async fn repository_remove_and_default_replay_after_state_changes() {
        let dir = tempdir().expect("tempdir");
        let (state, store) = test_state(&dir);
        let project_id = create_test_project(&store, "cmd-project-replay-state", "ACME");
        let repo_path = dir.path().join("source-repo");
        init_test_git_repo(&repo_path, "working");
        let path_text = repo_path.to_str().expect("utf8 path").to_string();
        let created = execute_command(
            &state,
            create_repository_request("cmd-create-remove-replay", &project_id, "acme", &path_text),
        )
        .await
        .expect("create repository");
        let repo_id = repository_id_from(&created);

        let set_default =
            set_default_repo_request("cmd-default-replay", &project_id, Some(repo_id.as_str()));
        let mut receiver = state.publisher.subscribe();
        let first_default = execute_command(&state, set_default.clone())
            .await
            .expect("set default commits");
        let events_after_default = event_types(&store);
        assert_eq!(drain_published_events(&mut receiver).len(), 1);

        // Clear the default and remove the Repository, then retry the original
        // set-default command: replay returns the stored result without
        // re-applying state.
        execute_command(
            &state,
            set_default_repo_request("cmd-default-clear", &project_id, None),
        )
        .await
        .expect("clear default");
        let remove = remove_repository_request("cmd-remove-replay", &repo_id);
        let first_remove = execute_command(&state, remove.clone())
            .await
            .expect("remove commits");
        assert!(matches!(
            first_remove.result,
            CommandResult::RepositoryRemoved(_)
        ));
        drain_published_events(&mut receiver);
        let events_after_remove = event_types(&store);

        let default_replay = execute_command(&state, set_default)
            .await
            .expect("default replay succeeds after Repository removal");
        assert_eq!(default_replay, first_default);
        let remove_replay = execute_command(&state, remove)
            .await
            .expect("remove replay succeeds after deletion");
        assert_eq!(remove_replay, first_remove);
        assert_eq!(event_types(&store), events_after_remove);
        assert!(drain_published_events(&mut receiver).is_empty());
        let projects = store.list_projects().expect("list projects");
        let project = projects
            .iter()
            .find(|project| project.id == project_id)
            .expect("project");
        assert_eq!(project.default_repo_id, None);
        assert!(events_after_remove.len() >= events_after_default.len());
    }

    #[tokio::test]
    async fn repository_commands_refuse_empty_ids_as_typed_invalid_command_without_writes() {
        let dir = tempdir().expect("tempdir");
        let (state, store) = test_state(&dir);
        let project_id = create_test_project(&store, "cmd-project-empty-ids", "ACME");
        let baseline_events = event_types(&store);
        let cases = [
            (
                create_repository_request("cmd-empty-create-project", "", "repo", "/tmp/repo"),
                "project id must not be empty",
            ),
            (
                set_default_repo_request("cmd-empty-default-project", "", Some("repo-1")),
                "project id must not be empty",
            ),
            (
                update_repository_request("cmd-empty-update-repo", "", "repo", "working", None),
                "repository id must not be empty",
            ),
            (
                remove_repository_request("cmd-empty-remove-repo", ""),
                "repository id must not be empty",
            ),
            (
                set_default_repo_request("cmd-empty-default-repo", &project_id, Some("")),
                "repository id must not be empty",
            ),
        ];
        let mut receiver = state.publisher.subscribe();
        for (request, expected_message) in cases {
            let error = execute_command(&state, request)
                .await
                .expect_err("empty id must be refused");
            assert_eq!(error.0, ErrorCode::InvalidCommand);
            assert_eq!(error.1, expected_message);
            assert_eq!(status_for_code(&error.0), StatusCode::BAD_REQUEST);
            assert!(error.2.is_none());
        }
        assert_eq!(event_types(&store), baseline_events);
        assert!(store.list_repositories().expect("repositories").is_empty());
        assert!(drain_published_events(&mut receiver).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn repository_remove_cleanup_failure_does_not_fail_committed_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().expect("tempdir");
        let (state, store) = test_state(&dir);
        let project_id = create_test_project(&store, "cmd-project-cleanup-failure", "ACME");
        let repo_path = dir.path().join("user-source");
        init_test_git_repo(&repo_path, "working");
        let sentinel = repo_path.join("keep.txt");
        std::fs::write(&sentinel, b"keep-source").expect("write source sentinel");
        let path_text = repo_path.to_str().expect("utf8 path").to_string();
        let created = execute_command(
            &state,
            create_repository_request(
                "cmd-create-cleanup-failure",
                &project_id,
                "acme",
                &path_text,
            ),
        )
        .await
        .expect("create repository");
        let repo_id = repository_id_from(&created);
        let managed_dir = dir.path().join("repos").join(&repo_id);
        std::fs::create_dir_all(managed_dir.join("nested")).expect("create managed dir");
        std::fs::write(managed_dir.join("nested").join("file"), b"managed")
            .expect("write managed file");
        let repos_root = dir.path().join("repos");
        std::fs::set_permissions(&repos_root, std::fs::Permissions::from_mode(0o000))
            .expect("deny repos root");

        let remove = remove_repository_request("cmd-remove-cleanup-failure", &repo_id);
        let response = execute_command(&state, remove.clone())
            .await
            .expect("committed removal succeeds despite cleanup failure");
        let CommandResult::RepositoryRemoved(removed) = &response.result else {
            panic!("expected repository_removed");
        };
        assert_eq!(removed.id, repo_id);

        std::fs::set_permissions(&repos_root, std::fs::Permissions::from_mode(0o700))
            .expect("restore repos root");
        assert!(store.repository_by_id(&repo_id).is_err());
        assert_eq!(
            std::fs::read(&sentinel).expect("source sentinel"),
            b"keep-source"
        );
        assert!(repo_path.join(".git").is_dir());
        assert!(managed_dir.exists());
        let log_text =
            std::fs::read_to_string(dir.path().join("logs").join("hub.log")).expect("read hub log");
        assert!(log_text.contains("\"level\":\"warn\""));
        assert!(log_text.contains("repository_cleanup"));
        assert!(!log_text.contains(&path_text));

        let replay = execute_command(&state, remove)
            .await
            .expect("replay returns committed result");
        assert_eq!(replay, response);
    }

    #[test]
    fn repository_refusals_map_typed_codes_messages_and_details() {
        let remove_locked = repository_validation_failure(
            tessik_core::validate_remove_repository(ProjectKind::Personal, "repo-1").unwrap_err(),
        );
        assert_eq!(remove_locked.0, ErrorCode::PersonalProjectLocked);
        assert_eq!(remove_locked.1, PROJECT_LOCKED_MESSAGE);
        assert_eq!(
            remove_locked
                .2
                .as_deref()
                .and_then(|details| details.field.as_deref()),
            Some("repository")
        );

        let default_locked = repository_validation_failure(
            tessik_core::validate_set_project_default_repo(
                ProjectKind::Personal,
                Some("repo-1".to_string()),
            )
            .unwrap_err(),
        );
        assert_eq!(default_locked.0, ErrorCode::PersonalProjectLocked);
        assert_eq!(default_locked.1, PROJECT_LOCKED_MESSAGE);
        assert_eq!(
            default_locked
                .2
                .as_deref()
                .and_then(|details| details.field.as_deref()),
            Some("defaultRepoId")
        );

        let create_locked = repository_validation_failure(
            tessik_core::validate_create_repository(
                ProjectKind::Personal,
                "repo-1".to_string(),
                &CreateRepository {
                    project_id: "project-1".to_string(),
                    name: "repo".to_string(),
                    kind: RepositoryKind::Local,
                    github_slug: None,
                    github_remote_url: None,
                    local_path: Some("/tmp/not-a-repo".to_string()),
                    integration_branch: None,
                    release_branch: None,
                    checks: None,
                    github_required_checks: None,
                    risky_paths: None,
                },
            )
            .unwrap_err(),
        );
        assert_eq!(create_locked.0, ErrorCode::PersonalProjectLocked);
        assert_eq!(
            create_locked
                .2
                .as_deref()
                .and_then(|details| details.field.as_deref()),
            Some("repository")
        );

        let missing = map_repository_store_error(StoreError::RepositoryValidation(
            RepositoryValidationError::MissingBranch {
                repo_id: "repo-1".to_string(),
                branch: "release".to_string(),
            },
        ));
        assert_eq!(missing.0, ErrorCode::MissingBranch);
        assert_eq!(missing.1, "branch does not exist");
        let details = missing.2.as_deref().expect("missing branch details");
        assert_eq!(details.repo_id.as_deref(), Some("repo-1"));
        assert_eq!(details.branch.as_deref(), Some("release"));
        assert_eq!(status_for_code(&missing.0), StatusCode::CONFLICT);

        let is_default = map_repository_store_error(StoreError::RepositoryValidation(
            RepositoryValidationError::RepositoryIsDefault {
                repo_id: "repo-1".to_string(),
            },
        ));
        assert_eq!(is_default.0, ErrorCode::Conflict);
        assert_eq!(is_default.1, "repository is the project default");
        let details = is_default.2.as_deref().expect("default details");
        assert_eq!(details.repo_id.as_deref(), Some("repo-1"));
        assert_eq!(details.field.as_deref(), Some("defaultRepoId"));

        let store_locked = map_repository_store_error(StoreError::PersonalProjectLocked {
            field: "repository",
        });
        assert_eq!(store_locked.0, ErrorCode::PersonalProjectLocked);
        assert_eq!(store_locked.1, PROJECT_LOCKED_MESSAGE);
        assert_eq!(
            store_locked
                .2
                .as_deref()
                .and_then(|details| details.field.as_deref()),
            Some("repository")
        );

        let conflict = map_repository_store_error(StoreError::Conflict);
        assert_eq!(conflict.0, ErrorCode::Conflict);
        assert_eq!(conflict.1, REPOSITORY_COMMAND_CONFLICT_MESSAGE);
        assert!(conflict.2.is_none());

        let not_found = map_repository_store_error(StoreError::NotFound);
        assert_eq!(not_found.0, ErrorCode::NotFound);
        assert_eq!(not_found.1, "not found");
        assert!(not_found.2.is_none());
    }
}
