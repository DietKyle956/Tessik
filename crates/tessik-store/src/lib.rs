//! Persistence layer of Tessik.
//!
//! `tessik-store` exclusively owns SQLite and hand-written SQL, one writer
//! thread with a read-only pool, commit-then-emit transactions, and embedded
//! forward-only migrations under `<TESSIK_HOME>/hub.db`. Domain validation
//! stays in `tessik-core`; store methods execute validated commands and
//! queries (ADR 0001, 0002, 0003, 0011).

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter};
use tessik_contract::{
    ActorKind, AutonomyLevel, CardAction, CardAnswer, CardAnswered, CardAnsweredPayload,
    CardAnsweredWakePayload, CardAuthor, CardAuthoring, CardEffectFailure, CardEffectSucceeded,
    CardEvidence, CardRead, CardReplied, CardRepliedWakePayload, CardResolution,
    CardResolutionResult, CardRevisedPayload, CardStatus, CardWithdrawn, CardWithdrawnPayload,
    CommandResult, CreateRepository, CutoffKind, EVENT_CARD_ANSWERED, EVENT_CARD_CREATED,
    EVENT_CARD_READ, EVENT_CARD_REPLIED, EVENT_CARD_REVISED, EVENT_CARD_WITHDRAWN,
    EVENT_HUB_NAME_SET, EVENT_MODEL_ROLE_CHANGED, EVENT_PROJECT_CREATED,
    EVENT_PROJECT_CURVED_BINDING_CHANGED, EVENT_PROJECT_DEFAULT_REPO_CHANGED,
    EVENT_PROJECT_UPDATED, EVENT_PROVIDER_STATUS_CHANGED, EVENT_REPOSITORY_CREATED,
    EVENT_REPOSITORY_REMOVED, EVENT_REPOSITORY_UPDATED, EVENT_SESSION_RENEWED,
    EVENT_TURN_CUTOFF_DISMISSED, EVENT_TURN_CUTOFF_OPENED, EVENT_TURN_CUTOFF_RESOLVED,
    EVENT_USAGE_RECORDED, EventActor, EventPayload, EventRefs, HubNameSet, ModelRole,
    ModelRoleChangedPayload, Project, ProjectCreatedPayload, ProjectCurvedBindingChangedPayload,
    ProjectDefaultRepoChangedPayload, ProjectKind, ProjectSnapshot, ProjectUpdatedPayload,
    Provider, ProviderStatusChangedPayload, ProviderVerification, RepoCheck, Repository,
    RepositoryCreatedPayload, RepositoryKind, RepositoryRemovedPayload, RepositorySummary,
    RepositoryUpdatedPayload, RiskyPathGlob, RoleAssignment, RoleOverrideCleared, RoleOverrideSet,
    Sequence, SessionRenewedPayload, SessionSnapshot, TurnCutoff, TurnCutoffDismissedPayload,
    TurnCutoffOpenedPayload, TurnCutoffResolvedPayload, TurnCutoffStatus, UpdateRepository,
    UsageRecordedPayload, Wake, WakeKind, WakePayload, WakeRecipient, WakeStatus,
};
use tessik_core::{
    Artifact, ArtifactLink, CardActionSource, CardAnswerPlan, CardAnswerView, CardAuthorScope,
    CardEffectExecutionPlan, CardEffectHostFacts, CardEffectPlanOutcome, CardIds, CardReplyView,
    CardResolutionError, CardRevisionChange, CardRevisionView, CardValidationError,
    CardWithdrawView, EmittedCard, NewArtifact, OpenSessionRecord, PERSONAL_PROJECT_KEY,
    PROVIDER_KEY_ACCOUNTS, ProjectValidationError, RecordUsageInput, RenewSessionCommittedEvent,
    RenewSessionOutcome, RenewSessionRecord, RepositoryValidationError, SessionLedger,
    SessionLedgerError, SessionRecord, SessionRowStatus, build_new_session_renewal,
    card_actions_reference_cutoff, card_effect_cutoff_id, emit_card as core_emit_card,
    new_card_message_id, new_card_resolution_id, new_project_id, new_turn_cutoff_id,
    new_usage_record_id, new_wake_id, normalize_effect_error_message, parse_model_role_overrides,
    parse_session_kind, plan_card_answer, plan_card_author_reply, plan_card_effect,
    plan_card_withdraw, provider_key_account, provider_status_for, revise_card as core_revise_card,
    validate_artifact, validate_artifact_link, validate_card_message_body,
    validate_clear_curved_binding, validate_create_project, validate_create_repository,
    validate_open_session_record, validate_remove_repository, validate_renew_session_record,
    validate_resolution_result, validate_session_dir, validate_session_id, validate_session_record,
    validate_set_curved_binding, validate_set_project_default_repo, validate_update_project,
    validate_update_repository, validate_usage_record_input, validate_usage_reference,
};
use time::OffsetDateTime;
use time::format_description::{self, OwnedFormatItem};
use uuid::Uuid;

/// Meta key holding the stable record identity generated with the database.
pub const META_RECORD_ID: &str = "record_id";

/// Meta key holding the clean-shutdown marker.
pub const META_CLEAN_SHUTDOWN: &str = "clean_shutdown";

/// Latest schema version understood by this binary.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 12;

/// Settings key holding sanitized provider verification status.
const PROVIDER_STATUS_SETTING_KEY: &str = "provider_status";

const READ_POOL_SIZE: usize = 4;

struct Migration {
    version: u32,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: include_str!("../migrations/0001_baseline.sql"),
    },
    Migration {
        version: 2,
        sql: include_str!("../migrations/0002_cards.sql"),
    },
    Migration {
        version: 3,
        sql: include_str!("../migrations/0003_cards_resolution.sql"),
    },
    Migration {
        version: 4,
        sql: include_str!("../migrations/0004_card_freeze.sql"),
    },
    Migration {
        version: 5,
        sql: include_str!("../migrations/0005_card_evidence.sql"),
    },
    Migration {
        version: 6,
        sql: include_str!("../migrations/0006_card_threads_read_state.sql"),
    },
    Migration {
        version: 7,
        sql: include_str!("../migrations/0007_sessions.sql"),
    },
    Migration {
        version: 8,
        sql: include_str!("../migrations/0008_turn_cutoffs.sql"),
    },
    Migration {
        version: 9,
        sql: include_str!("../migrations/0009_turn_cutoff_context.sql"),
    },
    Migration {
        version: 10,
        sql: include_str!("../migrations/0010_usage_events.sql"),
    },
    Migration {
        version: 11,
        sql: include_str!("../migrations/0011_projects.sql"),
    },
    Migration {
        version: 12,
        sql: include_str!("../migrations/0012_repositories.sql"),
    },
];

/// Fixed UTC millisecond format for contract timestamp fields.
static TIMESTAMP_FORMAT: LazyLock<Option<OwnedFormatItem>> = LazyLock::new(|| {
    format_description::parse_owned::<2>(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
    )
    .ok()
});

fn format_timestamp_ms(millis: i64) -> Result<String, StoreError> {
    if millis < 0 {
        return Err(StoreError::Corrupt);
    }
    let nanos = i128::from(millis)
        .checked_mul(1_000_000)
        .ok_or(StoreError::Corrupt)?;
    let timestamp =
        OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(|_| StoreError::Corrupt)?;
    let format = TIMESTAMP_FORMAT.as_ref().ok_or(StoreError::Corrupt)?;
    timestamp.format(format).map_err(|_| StoreError::Corrupt)
}

/// Atomically read snapshot data from the store.
#[derive(Debug)]
pub struct SnapshotData {
    pub record_id: String,
    pub seq: u64,
    pub settings: BTreeMap<String, serde_json::Value>,
    pub cards: Vec<StoredCard>,
    pub sessions: Vec<SessionSnapshot>,
    pub projects: Vec<ProjectSnapshot>,
}

/// Event to append to the durable log.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub event_type: String,
    pub actor: EventActor,
    pub created_at_ms: i64,
    pub refs: EventRefs,
    pub payload: EventPayload,
}

/// Event read back from the durable log.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub seq: u64,
    pub event_type: String,
    pub actor: EventActor,
    pub created_at_ms: i64,
    pub refs: EventRefs,
    pub payload: EventPayload,
}

/// Current Card state read back from the store, without its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCard {
    pub id: String,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub session_id: Option<String>,
    pub author: CardAuthor,
    pub title: String,
    pub status: CardStatus,
    pub current_revision_id: String,
    pub actions: Vec<CardAction>,
    pub evidence: Option<CardEvidence>,
    pub read_at_ms: Option<i64>,
    pub answered_at_ms: Option<i64>,
    pub withdrawn_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Immutable Card body revision read back from the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCardRevision {
    pub revision_id: String,
    pub card_id: String,
    pub body: String,
    pub sha256: String,
    pub revision_number: u64,
    pub created_at_ms: i64,
}

/// Result of emitting a Card and its committed durable event.
#[derive(Debug, Clone, PartialEq)]
pub struct CardOutcome {
    pub card: StoredCard,
    pub revision: StoredCardRevision,
    pub committed_events: Vec<StoredEvent>,
}

/// Result of withdrawing a Card and its committed durable event.
#[derive(Debug, Clone, PartialEq)]
pub struct CardWithdrawOutcome {
    pub card: StoredCard,
    pub committed_events: Vec<StoredEvent>,
}

/// Validated input for committing one `withdraw_card` view command.
#[derive(Debug, Clone, PartialEq)]
pub struct WithdrawCardInput {
    pub command_id: String,
    pub payload_hash: String,
    pub card_id: String,
    pub created_at_ms: i64,
}

/// Validated input for committing one `answer_card` command.
#[derive(Debug, Clone, PartialEq)]
pub struct AnswerCardInput {
    pub command_id: String,
    pub payload_hash: String,
    pub card_id: String,
    pub action_id: String,
    pub answers: Vec<CardAnswer>,
    pub source: CardActionSource,
    pub host_facts: CardEffectHostFacts,
    pub created_at_ms: i64,
}

/// Result of committing one `answer_card` command.
#[derive(Debug, Clone, PartialEq)]
pub struct CardAnswerOutcome {
    pub result: CommandResult,
    pub committed_events: Vec<StoredEvent>,
    /// Ephemeral host operation to execute after commit; present only on a
    /// live first commit whose typed effect succeeded.
    pub effect_plan: Option<CardEffectExecutionPlan>,
    /// Whether this call committed new state rather than replaying a receipt.
    pub committed: bool,
}

/// Validated input for opening one durable turn cut-off.
///
/// The store generates the UUIDv7 cut-off id and never classifies failures;
/// callers pass the already classified kind plus the raw typed adapter
/// fields. `failed_message_id` references the normalized transcript user
/// message and never carries its body. `role` and `provider` are store-only
/// recovery context recorded for re-pinning; they never travel on the wire
/// or in events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTurnCutoffInput {
    pub session_id: String,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub kind: CutoffKind,
    pub stop_reason: String,
    pub error_status: Option<u16>,
    pub error_id: Option<u64>,
    pub retryable: Option<bool>,
    pub failed_message_id: Option<String>,
    pub card_id: Option<String>,
    /// Store-only model role context for recovery re-pinning; absent when
    /// unknown.
    pub role: Option<ModelRole>,
    /// Store-only chat-provider context for recovery re-pinning; absent when
    /// unknown.
    pub provider: Option<Provider>,
    pub created_at_ms: i64,
}

/// Result of committing one turn cut-off state change with its durable event.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCutoffOutcome {
    pub cutoff: TurnCutoff,
    pub committed_events: Vec<StoredEvent>,
}

/// One open turn cut-off with its persisted store-only role and provider
/// context. The context is never part of the wire [`TurnCutoff`] type or of
/// any event payload.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenTurnCutoff {
    pub cutoff: TurnCutoff,
    pub role: Option<ModelRole>,
    pub provider: Option<Provider>,
}

/// Usage ledger row read back from the store (ADR 0005).
///
/// Absent cost, reasoning, and context values are `None`; a measured zero
/// stays a zero so the two never collapse into each other. OMP rows carry
/// their Session and message references; reserved Sub-Mind rows keep both
/// `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    /// Ledger row id (UUIDv7).
    pub id: String,
    /// Session the assistant message belongs to; absent for Sub-Mind rows.
    pub session_id: Option<String>,
    /// Normalized assistant message id; absent for Sub-Mind rows.
    pub message_id: Option<String>,
    /// Project scope recorded when the caller has it.
    pub project_id: Option<String>,
    /// Task scope recorded when the caller has it.
    pub task_id: Option<String>,
    /// Drone scope recorded when the caller has it.
    pub drone_id: Option<String>,
    /// Model role the usage is attributed to.
    pub role: ModelRole,
    /// Sub-Mind typed-question purpose; absent for every other row.
    pub purpose: Option<String>,
    /// Provider that served the request.
    pub provider: Provider,
    /// Model id that served the request.
    pub model_id: String,
    /// Input tokens consumed by the request.
    pub input_tokens: u64,
    /// Output tokens produced by the model.
    pub output_tokens: u64,
    /// Tokens read from the provider prompt cache.
    pub cache_read_tokens: u64,
    /// Tokens written to the provider prompt cache.
    pub cache_write_tokens: u64,
    /// Total tokens reported by the provider.
    pub total_tokens: u64,
    /// Reasoning tokens when reported; `None` when absent.
    pub reasoning_tokens: Option<u64>,
    /// Context window tokens when reported; `None` when absent.
    pub context_tokens: Option<u64>,
    /// Input cost in USD when reported; `None` when absent.
    pub cost_input_usd: Option<f64>,
    /// Output cost in USD when reported; `None` when absent.
    pub cost_output_usd: Option<f64>,
    /// Cache-read cost in USD when reported; `None` when absent.
    pub cost_cache_read_usd: Option<f64>,
    /// Cache-write cost in USD when reported; `None` when absent.
    pub cost_cache_write_usd: Option<f64>,
    /// Total cost in USD when reported; `None` when absent.
    pub cost_total_usd: Option<f64>,
    /// Row creation timestamp in UTC epoch milliseconds.
    pub created_at_ms: i64,
}

/// Result of recording one usage ledger row with its compact event.
///
/// A fresh observation commits the row plus one `usage_recorded` event; a
/// duplicate message-end observation returns the existing row with no new
/// committed event.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecordOutcome {
    /// The stored row: freshly written, or existing on a duplicate.
    pub usage: UsageRecord,
    /// Events committed by this call; empty for a duplicate observation.
    pub committed_events: Vec<StoredEvent>,
    /// Whether this call committed a new row and event.
    pub committed: bool,
}

/// Caller-supplied update to the linked recovery Card when recording one
/// provider key verification rejection (ADR 0005). The store never authors
/// wording; the caller supplies title, body, and actions. The transaction
/// selects the applicable change from the linked Card's actual current status
/// and refuses a mismatch: [`AuthRejectionCardChange::ReviseOpenCard`] applies
/// while the Card is open, revising it in place under the same id, and
/// [`AuthRejectionCardChange::AuthorReplacementCard`] applies once the Card is
/// terminal, authoring a replacement host Card and relinking the cut-off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthRejectionCardChange {
    /// Revise the linked open Card in place with a new immutable revision.
    ReviseOpenCard {
        revision_id: String,
        change: CardRevisionChange,
    },
    /// Author a replacement host Card because the linked Card is terminal.
    AuthorReplacementCard {
        authoring: CardAuthoring,
        ids: CardIds,
    },
}

/// Validated input for recording one provider key verification rejection
/// against an open auth cut-off (ADR 0005).
///
/// `created_at_ms` timestamps the Card revision or replacement; the cut-off
/// stays open awaiting a verified key, so it is never used to resolve the
/// cut-off. The cut-off kind flips to `auth_rejected` inside the transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRejectionInput {
    pub cutoff_id: String,
    pub created_at_ms: i64,
    pub card: AuthRejectionCardChange,
}

/// Auth cut-off recovery applied in the same writer transaction as a provider
/// key status command (ADR 0005, TES-84).
///
/// Recovery work is only valid alongside a provider key outcome with the
/// matching verification result: `ResolveCutoffs` requires a `Verified`
/// outcome and `RejectCutoffs` requires a `Rejected` outcome. `MissingKey`,
/// `Removed`, and `Unverified` outcomes accept only `None` or empty recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderKeyRecoveryInput {
    /// No cut-off recovery accompanies the provider key status command.
    None,
    /// Resolve every listed open auth cut-off and emit `turn_cutoff_resolved`.
    ResolveCutoffs {
        resolved_at_ms: i64,
        cutoff_ids: Vec<String>,
    },
    /// Apply each auth rejection to its matching open auth cut-off and emit
    /// the Card revision or creation event.
    RejectCutoffs { rejections: Vec<AuthRejectionInput> },
}

/// Result of preparing an `answer_card` command against the read-only pool.
#[derive(Debug, Clone, PartialEq)]
pub enum AnswerCardPreparation {
    /// The command id already has a stored receipt; no write is needed.
    Replay(CommandResult),
    /// The answer is valid and ready to commit through the writer thread.
    Ready(CardAnswerPlan),
}

/// Filters and pagination for a Card thread read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardMessagesQuery {
    pub after: Option<String>,
    pub before: Option<String>,
    pub limit: usize,
}

/// Immutable Card thread message read back from the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCardMessage {
    pub id: String,
    pub card_id: String,
    pub author: CardAuthor,
    pub body: String,
    pub created_at_ms: i64,
}

/// One page of a Card thread's ordered messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardMessagesPage {
    pub messages: Vec<StoredCardMessage>,
    pub has_more: bool,
}

/// Validated input for committing one View `reply_to_card` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyCardInput {
    pub command_id: String,
    pub payload_hash: String,
    pub card_id: String,
    pub body: String,
    pub created_at_ms: i64,
}

/// Validated input for committing one `mark_card_read` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkCardReadInput {
    pub command_id: String,
    pub payload_hash: String,
    pub card_id: String,
    pub created_at_ms: i64,
}

/// Validated input for committing one `set_role_override` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetRoleOverrideInput {
    pub command_id: String,
    pub payload_hash: String,
    pub role: ModelRole,
    pub assignment: RoleAssignment,
    pub created_at_ms: i64,
}

/// Validated input for committing one `clear_role_override` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearRoleOverrideInput {
    pub command_id: String,
    pub payload_hash: String,
    pub role: ModelRole,
    pub created_at_ms: i64,
}

/// Validated input for committing one `create_project` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateProjectInput {
    pub command_id: String,
    pub payload_hash: String,
    /// Raw uppercase key candidate; core validates grammar and the
    /// PERSONAL reservation.
    pub key: String,
    /// Display name; core enforces non-emptiness.
    pub name: String,
    /// Raw autonomy spelling; absent selects the `open_pr` default.
    pub autonomy: Option<String>,
    pub created_at_ms: i64,
}

/// Validated input for committing one `update_project` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateProjectInput {
    pub command_id: String,
    pub payload_hash: String,
    pub project_id: String,
    /// Replacement display name; core enforces non-emptiness.
    pub name: Option<String>,
    /// Replacement autonomy spelling; only canonical wire forms are accepted.
    pub autonomy: Option<String>,
    pub created_at_ms: i64,
}

/// Validated input for committing one `set_project_curved_binding`
/// command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetProjectCurvedBindingInput {
    pub command_id: String,
    pub payload_hash: String,
    pub project_id: String,
    /// Raw HTTPS base URL; core normalizes it to an origin.
    pub curved_base_url: String,
    /// Curved project key matching the Project-key grammar.
    pub curved_project_key: String,
    pub created_at_ms: i64,
}

/// Validated input for committing one `clear_project_curved_binding`
/// command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearProjectCurvedBindingInput {
    pub command_id: String,
    pub payload_hash: String,
    pub project_id: String,
    pub created_at_ms: i64,
}

/// Validated input for committing one `create_repository` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRepositoryInput {
    pub command_id: String,
    pub payload_hash: String,
    pub project_id: String,
    /// Caller-generated Repository identifier; must be non-empty.
    pub id: String,
    /// Raw display name; core enforces non-emptiness.
    pub name: String,
    /// Repository kind; core refuses unsupported kinds.
    pub kind: RepositoryKind,
    /// Nullable GitHub `owner/repo` slug.
    pub github_slug: Option<String>,
    /// Nullable canonical GitHub remote URL.
    pub github_remote_url: Option<String>,
    /// Local source path for local Repositories; core enforces an absolute
    /// path and refuses it for GitHub kinds.
    pub local_path: Option<String>,
    /// Integration branch; absent selects the `working` default.
    pub integration_branch: Option<String>,
    /// Nullable optional release branch.
    pub release_branch: Option<String>,
    /// Local check commands; absent defaults to empty.
    pub checks: Option<Vec<RepoCheck>>,
    /// GitHub required check names; absent defaults to empty.
    pub github_required_checks: Option<Vec<String>>,
    /// Risky-path globs; absent defaults to empty.
    pub risky_paths: Option<Vec<RiskyPathGlob>>,
    pub created_at_ms: i64,
}

/// Validated input for committing one full-replacement `update_repository`
/// command. Kind, Project ownership, local path, and GitHub source identity
/// are immutable and never appear here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRepositoryInput {
    pub command_id: String,
    pub payload_hash: String,
    pub repo_id: String,
    pub name: String,
    pub integration_branch: String,
    pub release_branch: Option<String>,
    pub checks: Vec<RepoCheck>,
    pub github_required_checks: Vec<String>,
    pub risky_paths: Vec<RiskyPathGlob>,
    pub created_at_ms: i64,
}

/// Validated input for committing one `remove_repository` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveRepositoryInput {
    pub command_id: String,
    pub payload_hash: String,
    pub repo_id: String,
    pub created_at_ms: i64,
}

/// Validated input for committing one `set_project_default_repo` command.
/// An absent `repo_id` clears the default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetProjectDefaultRepoInput {
    pub command_id: String,
    pub payload_hash: String,
    pub project_id: String,
    pub repo_id: Option<String>,
    pub created_at_ms: i64,
}

/// Result of ensuring the single personal Project exists (ADR 0012).
#[derive(Debug, Clone, PartialEq)]
pub struct EnsurePersonalProjectOutcome {
    /// The personal Project row: freshly seeded or pre-existing.
    pub project: Project,
    /// Whether this call committed a new row and event.
    pub committed: bool,
    /// Events committed by this call; empty when the row already existed.
    pub committed_events: Vec<StoredEvent>,
}

/// Explicit outcome committed by one provider key status command.
///
/// Each variant fixes the sanitized status, whether a durable event and
/// setting write are required, and the result variant, so no field
/// combination can contradict itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKeyStatusOutcome {
    /// Save completed and verified; records the key as configured with the
    /// verification result.
    Saved { verification: ProviderVerification },
    /// Verify completed against a present key; records the verification
    /// result.
    Verified { verification: ProviderVerification },
    /// Verify found no stored key; commits only the receipt and returns an
    /// unconfigured, unverified status.
    MissingKey,
    /// Remove completed; resets the status to unconfigured and unverified.
    Removed,
}

/// Validated input for committing one provider key status command.
///
/// `completed_at_ms` is captured after keychain/transport work completes and
/// becomes the single timestamp for `checkedAt` (when written), the durable
/// event's `created_at`, and the command receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderKeyStatusInput {
    pub command_id: String,
    pub payload_hash: String,
    pub provider: Provider,
    pub outcome: ProviderKeyStatusOutcome,
    pub completed_at_ms: i64,
}

/// Validated input for one agent-authored Card thread reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorReplyCardInput {
    pub author: CardAuthorScope,
    pub card_id: String,
    pub body: String,
    pub created_at_ms: i64,
}

/// Filters and pagination for event history reads.
#[derive(Debug, Clone, Default)]
pub struct EventsQuery {
    pub after_seq: Option<u64>,
    pub before_seq: Option<u64>,
    pub limit: u32,
    pub project_id: Option<String>,
    pub repo_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub card_id: Option<String>,
    pub session_id: Option<String>,
}

/// Result of an executed command with any events committed by it.
#[derive(Debug)]
pub struct CommandOutcome {
    pub result: CommandResult,
    pub committed_events: Vec<StoredEvent>,
}

/// Store failure with sanitized display text.
#[derive(Debug)]
pub enum StoreError {
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
    Corrupt,
    MigrationFailed {
        version: u32,
    },
    NewerSchema {
        found: u32,
        supported: u32,
    },
    Closed,
    WriterStopped,
    Conflict,
    /// A planned provider key recovery item could not be applied because its
    /// cut-off or linked Card changed between planning and commit. Within
    /// [`Store::provider_key_status_with_recovery`], [`Self::Conflict`] means
    /// a reused command id carried a different receipt payload, while this
    /// variant marks the recovery-state conflict; nothing was written for
    /// either. Elsewhere in the store [`Self::Conflict`] also refuses other
    /// conflicting operations such as duplicate open cut-offs, so it is not
    /// limited to receipt payloads.
    RecoveryConflict,
    CardNotOpen,
    Forbidden,
    NotFound,
    InvalidInput(String),
    Session(SessionLedgerError),
    /// An enumerated mutation targeted the locked personal Project
    /// (ADR 0012); the refusal carries the machine-readable token of the
    /// refused setting and writes no receipt, state, or event.
    PersonalProjectLocked {
        /// Machine-readable token of the refused setting.
        field: &'static str,
    },
    /// A Repository command failed tessik-core validation or a store-level
    /// Repository precondition. Carries the typed refusal so callers can
    /// surface its stable contract code (`missing_branch`, `conflict`, ...)
    /// and safe structured details (`repoId`, `branch`, `field`) without
    /// losing them.
    RepositoryValidation(RepositoryValidationError),
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("store I/O error"),
            Self::Sqlite(_) => formatter.write_str("store database error"),
            Self::Corrupt => formatter.write_str("store database is corrupt"),
            Self::MigrationFailed { version } => {
                write!(formatter, "database migration {version} failed")
            }
            Self::NewerSchema { found, supported } => write!(
                formatter,
                "database schema version {found} is newer than supported version {supported}"
            ),
            Self::Closed => formatter.write_str("store is closed"),
            Self::WriterStopped => formatter.write_str("store writer is not running"),
            Self::Conflict => formatter.write_str("command id conflict"),
            Self::RecoveryConflict => formatter.write_str("provider key recovery state conflict"),
            Self::CardNotOpen => formatter.write_str("card is not open"),
            Self::Forbidden => formatter.write_str("forbidden"),
            Self::NotFound => formatter.write_str("not found"),
            Self::InvalidInput(reason) => write!(formatter, "invalid store input: {reason}"),
            Self::Session(error) => write!(formatter, "session error: {error}"),
            Self::PersonalProjectLocked { .. } => formatter.write_str("personal project is locked"),
            Self::RepositoryValidation(error) => write!(formatter, "repository error: {error}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sqlite(error) => Some(error),
            Self::Corrupt
            | Self::MigrationFailed { .. }
            | Self::NewerSchema { .. }
            | Self::Closed
            | Self::WriterStopped
            | Self::Conflict
            | Self::RecoveryConflict
            | Self::CardNotOpen
            | Self::Forbidden
            | Self::NotFound
            | Self::InvalidInput(_)
            | Self::PersonalProjectLocked { .. } => None,
            Self::RepositoryValidation(error) => Some(error),
            Self::Session(_) => None,
        }
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// Cloneable handle to the single writer thread and read-only pool.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    read_pool: ReadPool,
    writer: Mutex<WriterState>,
    prior_clean_shutdown: bool,
}

struct WriterState {
    sender: Sender<WriterCommand>,
    join: Option<JoinHandle<()>>,
    closed: bool,
}

impl SessionLedger for Store {
    fn get_session(&self, id: &str) -> Result<Option<SessionRecord>, SessionLedgerError> {
        Store::get_session(self, id).map_err(session_ledger_error)
    }

    fn get_open_session_by_dir(
        &self,
        session_dir: &str,
    ) -> Result<Option<SessionRecord>, SessionLedgerError> {
        Store::get_open_session_by_dir(self, session_dir).map_err(session_ledger_error)
    }

    fn open_session(&self, record: OpenSessionRecord) -> Result<SessionRecord, SessionLedgerError> {
        Store::open_session(self, record).map_err(session_ledger_error)
    }

    fn renew_session(
        &self,
        renewal: RenewSessionRecord,
    ) -> Result<RenewSessionOutcome, SessionLedgerError> {
        Store::renew_session(self, renewal).map_err(session_ledger_error)
    }
}

fn session_ledger_error(error: StoreError) -> SessionLedgerError {
    match error {
        StoreError::Session(error) => error,
        StoreError::NotFound => SessionLedgerError::NotFound,
        StoreError::Conflict => SessionLedgerError::DuplicateId,
        StoreError::Corrupt => SessionLedgerError::Corrupt,
        _ => SessionLedgerError::Unavailable,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnCutoffTransition {
    Resolve,
    Dismiss,
}

struct TurnCutoffTransitionDetails {
    target_status: TurnCutoffStatus,
    event_type: &'static str,
    payload: EventPayload,
}

impl TurnCutoffTransition {
    fn details(self, cutoff_id: &str, current: &TurnCutoff) -> TurnCutoffTransitionDetails {
        match self {
            Self::Resolve => {
                let target_status = TurnCutoffStatus::Resolved;
                TurnCutoffTransitionDetails {
                    target_status,
                    event_type: EVENT_TURN_CUTOFF_RESOLVED,
                    payload: EventPayload::from_turn_cutoff_resolved(&TurnCutoffResolvedPayload {
                        cutoff_id: cutoff_id.to_string(),
                        session_id: current.session_id.clone(),
                        kind: current.kind,
                        status: target_status,
                    }),
                }
            }
            Self::Dismiss => {
                let target_status = TurnCutoffStatus::Dismissed;
                TurnCutoffTransitionDetails {
                    target_status,
                    event_type: EVENT_TURN_CUTOFF_DISMISSED,
                    payload: EventPayload::from_turn_cutoff_dismissed(
                        &TurnCutoffDismissedPayload {
                            cutoff_id: cutoff_id.to_string(),
                            session_id: current.session_id.clone(),
                            kind: current.kind,
                            status: target_status,
                        },
                    ),
                }
            }
        }
    }
}

enum WriterCommand {
    Append {
        event: NewEvent,
        reply: Sender<Result<u64, StoreError>>,
    },
    SetSetting {
        key: String,
        value_json: String,
        updated_at_ms: i64,
        reply: Sender<Result<(), StoreError>>,
    },
    SetHubName {
        command_id: String,
        payload_hash: String,
        hub_name: String,
        created_at_ms: i64,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    SetRoleOverride {
        input: SetRoleOverrideInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    ClearRoleOverride {
        input: ClearRoleOverrideInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    ProviderKeyStatus {
        input: ProviderKeyStatusInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    ProviderKeyStatusWithRecovery {
        input: ProviderKeyStatusInput,
        recovery: ProviderKeyRecoveryInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    EmitCard {
        emitted: Box<EmittedCard>,
        reply: Sender<Result<CardOutcome, StoreError>>,
    },
    AnswerCard {
        input: AnswerCardInput,
        reply: Sender<Result<CardAnswerOutcome, StoreError>>,
    },
    ReviseCard {
        author: CardAuthorScope,
        card_id: String,
        revision_id: String,
        change: CardRevisionChange,
        created_at_ms: i64,
        reply: Sender<Result<CardOutcome, StoreError>>,
    },
    WithdrawCard {
        author: CardAuthorScope,
        card_id: String,
        created_at_ms: i64,
        reply: Sender<Result<CardWithdrawOutcome, StoreError>>,
    },
    WithdrawCardCommand {
        input: WithdrawCardInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    ReplyCard {
        input: ReplyCardInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    MarkCardRead {
        input: MarkCardReadInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    AuthorReplyCard {
        input: AuthorReplyCardInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    InsertArtifact {
        artifact: NewArtifact,
        reply: Sender<Result<Artifact, StoreError>>,
    },
    LinkArtifact {
        link: ArtifactLink,
        reply: Sender<Result<(), StoreError>>,
    },
    DeleteArtifact {
        id: String,
        reply: Sender<Result<bool, StoreError>>,
    },
    OpenSession {
        record: OpenSessionRecord,
        reply: Sender<Result<SessionRecord, StoreError>>,
    },
    OpenTurnCutoff {
        input: OpenTurnCutoffInput,
        reply: Sender<Result<TurnCutoffOutcome, StoreError>>,
    },
    OpenTurnCutoffWithCard {
        cutoff_id: String,
        input: OpenTurnCutoffInput,
        emitted: Box<EmittedCard>,
        reply: Sender<Result<TurnCutoffOutcome, StoreError>>,
    },
    AttachTurnCutoffCard {
        cutoff_id: String,
        emitted: Box<EmittedCard>,
        reply: Sender<Result<TurnCutoffOutcome, StoreError>>,
    },
    TransitionTurnCutoff {
        cutoff_id: String,
        transition: TurnCutoffTransition,
        resolved_at_ms: i64,
        reply: Sender<Result<TurnCutoffOutcome, StoreError>>,
    },
    RecordUsage {
        input: RecordUsageInput,
        reply: Sender<Result<UsageRecordOutcome, StoreError>>,
    },
    RenewSession {
        renewal: RenewSessionRecord,
        reply: Sender<Result<RenewSessionOutcome, StoreError>>,
    },
    EnsurePersonalProject {
        created_at_ms: i64,
        reply: Sender<Result<EnsurePersonalProjectOutcome, StoreError>>,
    },
    CreateProject {
        input: CreateProjectInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    UpdateProject {
        input: UpdateProjectInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    SetProjectCurvedBinding {
        input: SetProjectCurvedBindingInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    ClearProjectCurvedBinding {
        input: ClearProjectCurvedBindingInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    CreateRepository {
        input: CreateRepositoryInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    UpdateRepository {
        input: UpdateRepositoryInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    RemoveRepository {
        input: RemoveRepositoryInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    SetProjectDefaultRepo {
        input: SetProjectDefaultRepoInput,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    Close {
        reply: Sender<Result<(), StoreError>>,
    },
    Shutdown,
}

impl Store {
    /// Opens or creates the database, runs migrations, and starts the store's
    /// writer thread and read pool.
    pub fn open(db_path: &Path) -> Result<Store, StoreError> {
        if database_has_content(db_path)? {
            preflight_existing_database(db_path)?;
        }

        let mut writer_conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        let found = read_user_version(&writer_conn)?;
        if found > SUPPORTED_SCHEMA_VERSION {
            return Err(StoreError::NewerSchema {
                found,
                supported: SUPPORTED_SCHEMA_VERSION,
            });
        }

        configure_writer_pragmas(&writer_conn)?;
        apply_migrations(&mut writer_conn, MIGRATIONS)?;
        let prior_clean_shutdown = initialize_meta(&mut writer_conn)?;

        let read_pool = ReadPool::open(db_path, READ_POOL_SIZE)?;
        let (sender, receiver) = mpsc::channel();
        let join = thread::Builder::new()
            .name("tessik-store-writer".to_string())
            .spawn(move || writer_loop(writer_conn, receiver))?;

        Ok(Store {
            inner: Arc::new(Inner {
                read_pool,
                writer: Mutex::new(WriterState {
                    sender,
                    join: Some(join),
                    closed: false,
                }),
                prior_clean_shutdown,
            }),
        })
    }

    /// Reads record id, current sequence, and settings from one read
    /// transaction.
    pub fn snapshot(&self) -> Result<SnapshotData, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let tx = conn.transaction()?;

        let record_id: String = tx.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_RECORD_ID],
            |row| row.get(0),
        )?;
        let seq_raw: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
            row.get(0)
        })?;
        let seq = u64::try_from(seq_raw)
            .map_err(|_| StoreError::InvalidInput("invalid event sequence".to_string()))?;

        let mut settings = BTreeMap::new();
        {
            let mut stmt = tx.prepare("SELECT key, value_json FROM settings ORDER BY key ASC")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (key, value_json) = row?;
                let value = serde_json::from_str::<serde_json::Value>(&value_json)
                    .map_err(|_| StoreError::InvalidInput("invalid setting JSON".to_string()))?;
                settings.insert(key, value);
            }
        }
        let cards = query_cards(&tx)?;
        let sessions = query_session_snapshots(&tx)?;
        let mut projects = Vec::new();
        for project in query_projects(&tx)? {
            let repositories = query_repository_summaries_for_project(&tx, &project.id)?;
            projects.push(project_to_snapshot(project, repositories));
        }
        tx.commit()?;

        Ok(SnapshotData {
            record_id,
            seq,
            settings,
            cards,
            sessions,
            projects,
        })
    }

    /// Reads durable events matching the filters in ascending sequence order.
    pub fn events(&self, query: &EventsQuery) -> Result<Vec<StoredEvent>, StoreError> {
        let mut sql = String::from(
            "SELECT seq, type, actor, created_at, project_id, task_id, drone_id, card_id, \
             session_id, repo_id, payload_json FROM events",
        );
        let mut clauses: Vec<&str> = Vec::with_capacity(8);
        let mut values: Vec<Value> = Vec::with_capacity(8);

        // SQLite seq is i64-backed, so values at or above i64::MAX as an
        // `after_seq` lower bound match no rows. Clamping to i64::MAX keeps
        // the read-pool closed check in the normal query path.
        if let Some(after_seq) = query.after_seq {
            let threshold = after_seq.min(i64::MAX as u64) as i64;
            clauses.push("seq > ?");
            values.push(Value::Integer(threshold));
        }
        // Because seq is i64-backed, a `before_seq` above i64::MAX matches
        // every row, so no upper-bound filter is needed.
        if let Some(before_seq) = query.before_seq
            && before_seq <= i64::MAX as u64
        {
            clauses.push("seq < ?");
            values.push(Value::Integer(before_seq as i64));
        }
        if let Some(project_id) = &query.project_id {
            clauses.push("project_id = ?");
            values.push(Value::Text(project_id.clone()));
        }
        if let Some(repo_id) = &query.repo_id {
            clauses.push("repo_id = ?");
            values.push(Value::Text(repo_id.clone()));
        }
        if let Some(task_id) = &query.task_id {
            clauses.push("task_id = ?");
            values.push(Value::Text(task_id.clone()));
        }
        if let Some(drone_id) = &query.drone_id {
            clauses.push("drone_id = ?");
            values.push(Value::Text(drone_id.clone()));
        }
        if let Some(card_id) = &query.card_id {
            clauses.push("card_id = ?");
            values.push(Value::Text(card_id.clone()));
        }
        if let Some(session_id) = &query.session_id {
            clauses.push("session_id = ?");
            values.push(Value::Text(session_id.clone()));
        }

        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY seq ASC LIMIT ?");
        values.push(Value::Integer(i64::from(query.limit)));

        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            Ok(RawEventRow {
                seq: row.get::<_, i64>(0)?,
                event_type: row.get::<_, String>(1)?,
                actor: row.get::<_, String>(2)?,
                created_at_ms: row.get::<_, i64>(3)?,
                project_id: row.get::<_, Option<String>>(4)?,
                task_id: row.get::<_, Option<String>>(5)?,
                drone_id: row.get::<_, Option<String>>(6)?,
                card_id: row.get::<_, Option<String>>(7)?,
                session_id: row.get::<_, Option<String>>(8)?,
                repo_id: row.get::<_, Option<String>>(9)?,
                payload_json: row.get::<_, String>(10)?,
            })
        })?;

        let mut events = Vec::new();
        for row in rows {
            events.push(row?.into_stored()?);
        }
        Ok(events)
    }

    /// Appends one event through the writer thread and returns its assigned
    /// sequence number after commit.
    pub fn append_event(&self, event: NewEvent) -> Result<u64, StoreError> {
        if event.event_type.is_empty() {
            return Err(StoreError::InvalidInput(
                "event type must not be empty".to_string(),
            ));
        }
        if event.created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "event timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::Append { event, reply })
    }

    /// Upserts one JSON setting through the writer thread.
    pub fn set_setting(
        &self,
        key: &str,
        value_json: &str,
        updated_at_ms: i64,
    ) -> Result<(), StoreError> {
        if key.is_empty() {
            return Err(StoreError::InvalidInput(
                "setting key must not be empty".to_string(),
            ));
        }
        if updated_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "setting timestamp must not be negative".to_string(),
            ));
        }
        if serde_json::from_str::<serde_json::Value>(value_json).is_err() {
            return Err(StoreError::InvalidInput(
                "setting value must be valid JSON".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::SetSetting {
            key: key.to_string(),
            value_json: value_json.to_string(),
            updated_at_ms,
            reply,
        })
    }

    /// Executes a validated `set_hub_name` command through the writer thread.
    pub fn set_hub_name(
        &self,
        command_id: &str,
        payload_hash: &str,
        hub_name: &str,
        created_at_ms: i64,
    ) -> Result<CommandOutcome, StoreError> {
        if command_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "command id must not be empty".to_string(),
            ));
        }
        if payload_hash.is_empty() {
            return Err(StoreError::InvalidInput(
                "payload hash must not be empty".to_string(),
            ));
        }
        if created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "command timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::SetHubName {
            command_id: command_id.to_string(),
            payload_hash: payload_hash.to_string(),
            hub_name: hub_name.to_string(),
            created_at_ms,
            reply,
        })
    }

    /// Executes a validated `set_role_override` command through the writer thread.
    pub fn set_role_override(
        &self,
        input: SetRoleOverrideInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_command_input(&input.command_id, &input.payload_hash, input.created_at_ms)?;
        self.roundtrip_writer(|reply| WriterCommand::SetRoleOverride { input, reply })
    }

    /// Executes a validated `clear_role_override` command through the writer thread.
    pub fn clear_role_override(
        &self,
        input: ClearRoleOverrideInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_command_input(&input.command_id, &input.payload_hash, input.created_at_ms)?;
        self.roundtrip_writer(|reply| WriterCommand::ClearRoleOverride { input, reply })
    }

    /// Executes a validated provider key status command through the writer
    /// thread, atomically committing the sanitized `provider_status` setting,
    /// optional durable `provider_status_changed` event, and command receipt.
    pub fn provider_key_status(
        &self,
        input: ProviderKeyStatusInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_provider_key_status_input(&input)?;
        self.roundtrip_writer(|reply| WriterCommand::ProviderKeyStatus { input, reply })
    }

    /// Executes a provider key status command together with its matching auth
    /// cut-off recovery through one writer transaction: the sanitized
    /// `provider_status` setting, optional `provider_status_changed` event,
    /// cut-off resolutions or auth-rejection Card changes and events, and the
    /// command receipt commit atomically. Replays return the stored result
    /// with no events and ignore `recovery`. An invalid recovery envelope
    /// ([`StoreError::InvalidInput`]) or a planned recovery item whose cut-off
    /// or linked Card changed after planning ([`StoreError::RecoveryConflict`])
    /// rolls back the entire transaction; a reused command id carrying a
    /// different payload hash returns [`StoreError::Conflict`].
    pub fn provider_key_status_with_recovery(
        &self,
        input: ProviderKeyStatusInput,
        recovery: ProviderKeyRecoveryInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_provider_key_status_input(&input)?;
        self.roundtrip_writer(|reply| WriterCommand::ProviderKeyStatusWithRecovery {
            input,
            recovery,
            reply,
        })
    }

    /// Looks up a stored command receipt before side-effecting work.
    ///
    /// Replays return the stored result; a different payload hash for the same
    /// command id returns [`StoreError::Conflict`].
    pub fn lookup_command_receipt(
        &self,
        command_id: &str,
        payload_hash: &str,
    ) -> Result<Option<CommandResult>, StoreError> {
        if command_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "command id must not be empty".to_string(),
            ));
        }
        if payload_hash.is_empty() {
            return Err(StoreError::InvalidInput(
                "payload hash must not be empty".to_string(),
            ));
        }
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        lookup_command_receipt(conn, command_id, payload_hash)
    }

    /// Preflights a stored command receipt before state-dependent Hub
    /// validation.
    ///
    /// A matching command id and payload hash returns the stored
    /// [`CommandOutcome`] with no committed events, so callers return the
    /// recorded result without re-applying the command or publishing events.
    /// A different payload hash for the same command id returns
    /// [`StoreError::Conflict`].
    pub fn replay_command_receipt(
        &self,
        command_id: &str,
        payload_hash: &str,
    ) -> Result<Option<CommandOutcome>, StoreError> {
        Ok(self
            .lookup_command_receipt(command_id, payload_hash)?
            .map(|result| CommandOutcome {
                result,
                committed_events: Vec::new(),
            }))
    }

    /// Validates and emits a Card with its immutable first revision and
    /// durable `card_created` event through the writer thread.
    pub fn emit_card(
        &self,
        author: &CardAuthorScope,
        authoring: &CardAuthoring,
        ids: CardIds,
        created_at_ms: i64,
    ) -> Result<CardOutcome, StoreError> {
        let emitted = core_emit_card(author, authoring, ids, created_at_ms)
            .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
        self.roundtrip_writer(|reply| WriterCommand::EmitCard {
            emitted: Box::new(emitted),
            reply,
        })
    }

    /// Checks command receipt idempotency and validates an `answer_card`
    /// request against the current Card without writing anything.
    pub fn prepare_answer_card(
        &self,
        command_id: &str,
        payload_hash: &str,
        card_id: &str,
        action_id: &str,
        answers: &[CardAnswer],
        source: CardActionSource,
    ) -> Result<AnswerCardPreparation, StoreError> {
        if command_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "command id must not be empty".to_string(),
            ));
        }
        if payload_hash.is_empty() {
            return Err(StoreError::InvalidInput(
                "payload hash must not be empty".to_string(),
            ));
        }

        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let tx = conn.transaction()?;

        if let Some(result) = lookup_command_receipt(&tx, command_id, payload_hash)? {
            return Ok(AnswerCardPreparation::Replay(result));
        }

        let raw = tx
            .query_row(
                "SELECT id, project_id, task_id, drone_id, session_id, author, title, status, \
                 current_revision_id, actions_json, evidence_json, read_at, answered_at, withdrawn_at, \
                 created_at, updated_at FROM cards WHERE id = ?1",
                params![card_id],
                raw_card_from_row,
            )
            .optional()?;
        let card = match raw {
            Some(raw) => raw.into_stored()?,
            None => return Err(StoreError::NotFound),
        };

        let plan = plan_card_answer(
            CardAnswerView {
                card_id: &card.id,
                status: card.status,
                author: card.author,
                current_revision_id: &card.current_revision_id,
                actions: &card.actions,
                source,
            },
            action_id,
            answers,
        )
        .map_err(map_resolution_error)?;
        Ok(AnswerCardPreparation::Ready(plan))
    }

    /// Commits one validated `answer_card` command atomically with its
    /// resolution, typed effect, events, wake (when the author is an agent),
    /// and receipt.
    pub fn answer_card(&self, input: AnswerCardInput) -> Result<CardAnswerOutcome, StoreError> {
        if input.command_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "command id must not be empty".to_string(),
            ));
        }
        if input.payload_hash.is_empty() {
            return Err(StoreError::InvalidInput(
                "payload hash must not be empty".to_string(),
            ));
        }
        if input.created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "command timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::AnswerCard { input, reply })
    }

    /// Revises an open Card in one transaction, appending an immutable
    /// revision row, updating the Card's current content, and committing a
    /// compact `card_revised` event. Prior revisions are never edited.
    pub fn revise_card(
        &self,
        author: &CardAuthorScope,
        card_id: &str,
        revision_id: &str,
        change: &CardRevisionChange,
        created_at_ms: i64,
    ) -> Result<CardOutcome, StoreError> {
        if card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        if revision_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card revision id must not be empty".to_string(),
            ));
        }
        if created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "card timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::ReviseCard {
            author: author.clone(),
            card_id: card_id.to_string(),
            revision_id: revision_id.to_string(),
            change: change.clone(),
            created_at_ms,
            reply,
        })
    }

    /// Withdraws an open Card authored by the given scope, committing the
    /// terminal status transition and compact `card_withdrawn` event in one
    /// transaction. No command receipt is recorded for shared authoring.
    pub fn withdraw_card(
        &self,
        author: &CardAuthorScope,
        card_id: &str,
        created_at_ms: i64,
    ) -> Result<CardWithdrawOutcome, StoreError> {
        if card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        if created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "card timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::WithdrawCard {
            author: author.clone(),
            card_id: card_id.to_string(),
            created_at_ms,
            reply,
        })
    }

    /// Commits one View `withdraw_card` command atomically with its terminal
    /// Card transition, compact `card_withdrawn` event, and command receipt.
    /// View commands act as the Host author scope.
    pub fn withdraw_card_command(
        &self,
        input: WithdrawCardInput,
    ) -> Result<CommandOutcome, StoreError> {
        if input.command_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "command id must not be empty".to_string(),
            ));
        }
        if input.payload_hash.is_empty() {
            return Err(StoreError::InvalidInput(
                "payload hash must not be empty".to_string(),
            ));
        }
        if input.card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        if input.created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "command timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::WithdrawCardCommand { input, reply })
    }

    /// Reads one ordered page of a Card's immutable thread messages.
    pub fn card_messages(
        &self,
        card_id: &str,
        query: &CardMessagesQuery,
    ) -> Result<CardMessagesPage, StoreError> {
        if card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        if query.limit == 0 {
            return Err(StoreError::InvalidInput(
                "card message limit must be positive".to_string(),
            ));
        }
        let limit = i64::try_from(query.limit).map_err(|_| {
            StoreError::InvalidInput("card message limit is out of range".to_string())
        })?;
        let fetch_limit = limit.checked_add(1).ok_or_else(|| {
            StoreError::InvalidInput("card message limit is out of range".to_string())
        })?;

        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let card_exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM cards WHERE id = ?1",
                params![card_id],
                |row| row.get(0),
            )
            .optional()?;
        if card_exists.is_none() {
            return Err(StoreError::NotFound);
        }

        let after_cursor = match &query.after {
            Some(cursor) => Some(resolve_message_cursor(conn, card_id, cursor)?),
            None => None,
        };
        let before_cursor = match &query.before {
            Some(cursor) => Some(resolve_message_cursor(conn, card_id, cursor)?),
            None => None,
        };

        let mut sql = String::from(
            "SELECT id, card_id, author, body, created_at FROM card_messages WHERE card_id = ?",
        );
        let mut values: Vec<Value> = vec![Value::Text(card_id.to_string())];
        if let Some((created_at, id)) = &after_cursor {
            sql.push_str(" AND (created_at > ? OR (created_at = ? AND id > ?))");
            values.push(Value::Integer(*created_at));
            values.push(Value::Integer(*created_at));
            values.push(Value::Text(id.clone()));
        }
        if let Some((created_at, id)) = &before_cursor {
            sql.push_str(" AND (created_at < ? OR (created_at = ? AND id < ?))");
            values.push(Value::Integer(*created_at));
            values.push(Value::Integer(*created_at));
            values.push(Value::Text(id.clone()));
        }
        sql.push_str(" ORDER BY created_at ASC, id ASC LIMIT ?");
        values.push(Value::Integer(fetch_limit));

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), raw_message_from_row)?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(row?.into_stored()?);
        }
        let has_more = messages.len() > query.limit;
        if has_more {
            messages.truncate(query.limit);
        }
        Ok(CardMessagesPage { messages, has_more })
    }

    /// Executes a validated View `reply_to_card` command through the writer
    /// thread, appending the message, compact event, wake (for agent authors),
    /// and receipt in one transaction.
    pub fn reply_card(&self, input: ReplyCardInput) -> Result<CommandOutcome, StoreError> {
        validate_command_envelope(&input.command_id, &input.payload_hash, &input.card_id)?;
        if input.created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "command timestamp must not be negative".to_string(),
            ));
        }
        validate_card_message_body(&input.body)
            .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;

        self.roundtrip_writer(|reply| WriterCommand::ReplyCard { input, reply })
    }

    /// Executes one `mark_card_read` command through the writer thread.
    pub fn mark_card_read(&self, input: MarkCardReadInput) -> Result<CommandOutcome, StoreError> {
        validate_command_envelope(&input.command_id, &input.payload_hash, &input.card_id)?;
        if input.created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "command timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::MarkCardRead { input, reply })
    }

    /// Appends an agent-authored reply into a Card thread through the writer
    /// thread, committing the message and compact event in one transaction.
    pub fn author_reply_card(
        &self,
        input: AuthorReplyCardInput,
    ) -> Result<CommandOutcome, StoreError> {
        if input.card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        if input.created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "card timestamp must not be negative".to_string(),
            ));
        }

        self.roundtrip_writer(|reply| WriterCommand::AuthorReplyCard { input, reply })
    }

    /// Reads the single immutable resolution recorded for a Card.
    pub fn card_resolution(&self, card_id: &str) -> Result<Option<CardResolution>, StoreError> {
        if card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let raw = conn
            .query_row(
                "SELECT resolution_id, card_id, revision_id, action_id, answers_json, \
                 result_json, created_at FROM card_resolutions WHERE card_id = ?1",
                params![card_id],
                raw_resolution_from_row,
            )
            .optional()?;
        match raw {
            Some(raw) => Ok(Some(raw.into_stored()?)),
            None => Ok(None),
        }
    }

    /// Reads durable Wakes addressed to a Card in deterministic order.
    pub fn wakes_for_card(&self, card_id: &str) -> Result<Vec<Wake>, StoreError> {
        if card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let mut stmt = conn.prepare(
            "SELECT id, recipient, kind, payload_json, project_id, task_id, drone_id, card_id, \
             session_id, status, batch_id, created_at, delivered_at, acknowledged_at \
             FROM wakes WHERE card_id = ?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![card_id], raw_wake_from_row)?;
        let mut wakes = Vec::new();
        for row in rows {
            wakes.push(row?.into_stored()?);
        }
        Ok(wakes)
    }

    /// Reads one Card by id through the read-only pool.
    pub fn card_by_id(&self, card_id: &str) -> Result<Option<StoredCard>, StoreError> {
        if card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let raw = conn
            .query_row(
                "SELECT id, project_id, task_id, drone_id, session_id, author, title, status, \
                 current_revision_id, actions_json, evidence_json, read_at, answered_at, withdrawn_at, \
                 created_at, updated_at FROM cards WHERE id = ?1",
                params![card_id],
                raw_card_from_row,
            )
            .optional()?;
        match raw {
            Some(raw) => Ok(Some(raw.into_stored()?)),
            None => Ok(None),
        }
    }

    /// Reads one immutable body revision scoped to its Card through the
    /// read-only pool.
    pub fn card_revision(
        &self,
        card_id: &str,
        revision_id: &str,
    ) -> Result<Option<StoredCardRevision>, StoreError> {
        if card_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card id must not be empty".to_string(),
            ));
        }
        if revision_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "card revision id must not be empty".to_string(),
            ));
        }
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let raw = conn
            .query_row(
                "SELECT revision_id, card_id, body, sha256, revision_number, created_at \
                 FROM card_revisions WHERE card_id = ?1 AND revision_id = ?2",
                params![card_id, revision_id],
                raw_card_revision_from_row,
            )
            .optional()?;
        match raw {
            Some(raw) => Ok(Some(raw.into_stored()?)),
            None => Ok(None),
        }
    }

    /// Validates and inserts artifact metadata through the writer thread,
    /// returning the stored record with its caller-supplied id.
    pub fn insert_artifact(&self, artifact: NewArtifact) -> Result<Artifact, StoreError> {
        validate_artifact(&artifact)
            .map_err(|error| StoreError::InvalidInput(error.to_string()))?;
        self.roundtrip_writer(|reply| WriterCommand::InsertArtifact { artifact, reply })
    }

    /// Reads one artifact by id through the read-only pool.
    pub fn artifact_by_id(&self, id: &str) -> Result<Option<Artifact>, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let artifact = conn
            .query_row(
                "SELECT id, sha256, byte_size, media_type, original_filename, created_at \
                 FROM artifacts WHERE id = ?1",
                params![id],
                artifact_from_row,
            )
            .optional()?;
        Ok(artifact)
    }

    /// Reads one artifact by its sha256 digest through the read-only pool.
    pub fn artifact_by_sha256(&self, sha256: &str) -> Result<Option<Artifact>, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let artifact = conn
            .query_row(
                "SELECT id, sha256, byte_size, media_type, original_filename, created_at \
                 FROM artifacts WHERE sha256 = ?1",
                params![sha256],
                artifact_from_row,
            )
            .optional()?;
        Ok(artifact)
    }

    /// Links an artifact to an owning record through the writer thread.
    pub fn link_artifact(&self, link: ArtifactLink) -> Result<(), StoreError> {
        validate_artifact_link(&link)
            .map_err(|error| StoreError::InvalidInput(error.to_string()))?;
        self.roundtrip_writer(|reply| WriterCommand::LinkArtifact { link, reply })
    }

    /// Reads the artifact's links in deterministic owner and role order.
    pub fn artifact_links(&self, artifact_id: &str) -> Result<Vec<ArtifactLink>, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let mut stmt = conn.prepare(
            "SELECT artifact_id, owner_type, owner_id, role FROM artifact_links \
             WHERE artifact_id = ?1 ORDER BY owner_type ASC, owner_id ASC, role ASC",
        )?;
        let rows = stmt.query_map(params![artifact_id], |row| {
            Ok(ArtifactLink {
                artifact_id: row.get(0)?,
                owner_type: row.get(1)?,
                owner_id: row.get(2)?,
                role: row.get(3)?,
            })
        })?;
        let mut links = Vec::new();
        for row in rows {
            links.push(row?);
        }
        Ok(links)
    }

    /// Lists unlinked artifacts created strictly before `cutoff_ms`, ordered
    /// by creation time then id.
    pub fn unreferenced_artifacts_before(
        &self,
        cutoff_ms: i64,
    ) -> Result<Vec<Artifact>, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let mut stmt = conn.prepare(
            "SELECT a.id, a.sha256, a.byte_size, a.media_type, a.original_filename, a.created_at \
             FROM artifacts a \
             WHERE a.created_at < ?1 \
             AND NOT EXISTS (SELECT 1 FROM artifact_links l WHERE l.artifact_id = a.id) \
             ORDER BY a.created_at ASC, a.id ASC",
        )?;
        let rows = stmt.query_map(params![cutoff_ms], artifact_from_row)?;
        let mut artifacts = Vec::new();
        for row in rows {
            artifacts.push(row?);
        }
        Ok(artifacts)
    }

    /// Deletes artifact metadata only when it has no links, returning whether
    /// a row was removed.
    pub fn delete_artifact(&self, id: &str) -> Result<bool, StoreError> {
        self.roundtrip_writer(|reply| WriterCommand::DeleteArtifact {
            id: id.to_string(),
            reply,
        })
    }

    /// Reads one Session row by id through the read-only pool, including
    /// closed rows.
    pub fn get_session(&self, id: &str) -> Result<Option<SessionRecord>, StoreError> {
        validate_session_id(id).map_err(StoreError::Session)?;
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let raw = conn
            .query_row(
                "SELECT id, kind, drone_id, session_dir, native_session_file, stamp, \
                 prompt_hash, tools_hash, cwd, status, created_at, updated_at, closed_at \
                 FROM sessions WHERE id = ?1",
                params![id],
                raw_session_from_row,
            )
            .optional()?;
        raw.map(RawSessionRow::into_record).transpose()
    }

    /// Reads the current open Session row for a session directory through the
    /// read-only pool, ignoring closed rows.
    pub fn get_open_session_by_dir(
        &self,
        session_dir: &str,
    ) -> Result<Option<SessionRecord>, StoreError> {
        validate_session_dir(session_dir).map_err(StoreError::Session)?;
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        let raw = conn
            .query_row(
                "SELECT id, kind, drone_id, session_dir, native_session_file, stamp, \
                 prompt_hash, tools_hash, cwd, status, created_at, updated_at, closed_at \
                 FROM sessions WHERE session_dir = ?1 AND status = 'open'",
                params![session_dir],
                raw_session_from_row,
            )
            .optional()?;
        match raw {
            Some(raw) => raw.into_record().map(Some),
            None => Ok(None),
        }
    }

    /// Validates and inserts one new open Session row through the writer
    /// thread.
    pub fn open_session(&self, record: OpenSessionRecord) -> Result<SessionRecord, StoreError> {
        validate_open_session_record(&record).map_err(StoreError::Session)?;
        self.roundtrip_writer(|reply| WriterCommand::OpenSession { record, reply })
    }

    /// Atomically closes the previous open Session, inserts the new open
    /// Session, records the durable `session_renewed` event, and dismisses
    /// any open turn cut-off for the previous Session.
    ///
    /// Returns every committed event in commit order for post-commit
    /// publication.
    pub fn renew_session(
        &self,
        renewal: RenewSessionRecord,
    ) -> Result<RenewSessionOutcome, StoreError> {
        validate_renew_session_record(&renewal).map_err(StoreError::Session)?;
        self.roundtrip_writer(|reply| WriterCommand::RenewSession { renewal, reply })
    }

    /// Atomically inserts one open turn cut-off row and its Activity-visible
    /// `turn_cutoff_opened` event through the writer thread.
    ///
    /// A duplicate open cut-off for the same Session is refused with
    /// [`StoreError::Conflict`] and writes or emits nothing. The affected
    /// Session row is never mutated; pause derives from the open row.
    pub fn open_turn_cutoff(
        &self,
        input: OpenTurnCutoffInput,
    ) -> Result<TurnCutoffOutcome, StoreError> {
        validate_open_turn_cutoff_input(&input)?;
        self.roundtrip_writer(|reply| WriterCommand::OpenTurnCutoff { input, reply })
    }

    /// Atomically opens a turn cut-off with the caller-supplied cutoff id and
    /// emits a new host Card in the same transaction.
    ///
    /// The Card, its first revision, and the `card_created` event commit
    /// before the cut-off row and its `turn_cutoff_opened` event, so the
    /// committed event order is deterministic. `input.card_id` must equal the
    /// emitted Card id. A duplicate open cut-off for the same Session rolls
    /// back the Card and both events with [`StoreError::Conflict`].
    pub fn open_turn_cutoff_with_card(
        &self,
        cutoff_id: &str,
        input: OpenTurnCutoffInput,
        author: &CardAuthorScope,
        authoring: &CardAuthoring,
        ids: CardIds,
    ) -> Result<TurnCutoffOutcome, StoreError> {
        validate_turn_cutoff_reference("cutoff id", cutoff_id)?;
        validate_open_turn_cutoff_input(&input)?;
        if let Some(input_card_id) = &input.card_id
            && input_card_id != &ids.card_id
        {
            return Err(StoreError::InvalidInput(
                "turn cutoff card id must match the emitted Card".to_string(),
            ));
        }
        let emitted = core_emit_card(author, authoring, ids, input.created_at_ms)
            .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
        self.roundtrip_writer(|reply| WriterCommand::OpenTurnCutoffWithCard {
            cutoff_id: cutoff_id.to_string(),
            input,
            emitted: Box::new(emitted),
            reply,
        })
    }

    /// Atomically emits a new host Card and links its id onto an existing
    /// open turn cut-off, committing the `card_created` event in the same
    /// transaction.
    ///
    /// Missing cut-offs return [`StoreError::NotFound`]; resolved, dismissed,
    /// or already-linked cut-offs return [`StoreError::Conflict`] with no
    /// Card or event written.
    pub fn attach_card_to_turn_cutoff(
        &self,
        cutoff_id: &str,
        author: &CardAuthorScope,
        authoring: &CardAuthoring,
        ids: CardIds,
        created_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, StoreError> {
        validate_turn_cutoff_reference("cutoff id", cutoff_id)?;
        let emitted = core_emit_card(author, authoring, ids, created_at_ms)
            .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
        format_timestamp_ms(created_at_ms).map_err(|_| {
            StoreError::InvalidInput("turn cutoff card timestamp is out of range".to_string())
        })?;
        self.roundtrip_writer(|reply| WriterCommand::AttachTurnCutoffCard {
            cutoff_id: cutoff_id.to_string(),
            emitted: Box::new(emitted),
            reply,
        })
    }

    /// Atomically transitions an open turn cut-off to `resolved`, sets
    /// `resolved_at`, and emits the Activity-visible `turn_cutoff_resolved`
    /// event. Only an open row may transition; repeated or invalid transitions
    /// are refused without emitting an event.
    pub fn resolve_turn_cutoff(
        &self,
        cutoff_id: &str,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, StoreError> {
        self.transition_turn_cutoff(cutoff_id, TurnCutoffTransition::Resolve, resolved_at_ms)
    }

    /// Atomically transitions an open turn cut-off to `dismissed`, sets
    /// `resolved_at`, and emits the Activity-visible `turn_cutoff_dismissed`
    /// event. Only an open row may transition; repeated or invalid transitions
    /// are refused without emitting an event.
    pub fn dismiss_turn_cutoff(
        &self,
        cutoff_id: &str,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, StoreError> {
        self.transition_turn_cutoff(cutoff_id, TurnCutoffTransition::Dismiss, resolved_at_ms)
    }

    fn transition_turn_cutoff(
        &self,
        cutoff_id: &str,
        transition: TurnCutoffTransition,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, StoreError> {
        validate_turn_cutoff_reference("cutoff id", cutoff_id)?;
        validate_turn_cutoff_resolved_at(resolved_at_ms)?;
        self.roundtrip_writer(|reply| WriterCommand::TransitionTurnCutoff {
            cutoff_id: cutoff_id.to_string(),
            transition,
            resolved_at_ms,
            reply,
        })
    }

    /// Reads the open turn cut-off for a Session through the read-only pool.
    pub fn get_open_turn_cutoff(&self, session_id: &str) -> Result<Option<TurnCutoff>, StoreError> {
        validate_turn_cutoff_reference("session id", session_id)?;
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        query_turn_cutoff(conn, "session_id = ?1 AND status = 'open'", session_id)
    }

    /// Reads one turn cut-off row by id through the read-only pool.
    pub fn get_turn_cutoff(&self, cutoff_id: &str) -> Result<Option<TurnCutoff>, StoreError> {
        validate_turn_cutoff_reference("cutoff id", cutoff_id)?;
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        query_turn_cutoff(conn, "id = ?1", cutoff_id)
    }

    /// Reads every open turn cut-off with its persisted store-only role and
    /// provider context through the read-only pool, ordered by creation time
    /// and id. Resolved and dismissed cut-offs are excluded.
    pub fn list_open_turn_cutoffs(&self) -> Result<Vec<OpenTurnCutoff>, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        query_open_turn_cutoffs(conn)
    }

    /// Whether a Session is paused by an open turn cut-off row.
    ///
    /// Pause derives strictly from the open `turn_cutoffs` row; Session status
    /// remains `open` or `closed`.
    pub fn session_is_paused(&self, session_id: &str) -> Result<bool, StoreError> {
        Ok(self.get_open_turn_cutoff(session_id)?.is_some())
    }

    /// Records one idempotent usage ledger row with its compact
    /// `usage_recorded` event through the writer thread (ADR 0005).
    ///
    /// The row and its event commit together in one writer transaction. A
    /// duplicate message-end observation for an existing `(session_id,
    /// message_id)` returns the stored row and commits no new event. The
    /// store generates the UUIDv7 row id; role, provider, and model
    /// attribution come from the caller's resolved Session model and role.
    /// Absent cost, reasoning, and context values stay NULL; measured zeros
    /// stay zero. Reserved Sub-Mind rows keep both references NULL and are
    /// never deduplicated against each other; V1 emits none from the
    /// runtime. Invalid input is refused with [`StoreError::InvalidInput`]
    /// and writes nothing.
    pub fn record_usage(&self, input: RecordUsageInput) -> Result<UsageRecordOutcome, StoreError> {
        validate_record_usage_input(&input)?;
        self.roundtrip_writer(|reply| WriterCommand::RecordUsage { input, reply })
    }

    /// Reads one usage ledger row by its `(session_id, message_id)` key
    /// through the read-only pool, without writing or emitting events.
    ///
    /// Absent cost, reasoning, and context values come back as `None` and a
    /// measured zero stays a zero, matching the committed row. An unknown
    /// `(session_id, message_id)` pair returns `Ok(None)`. Malformed
    /// references (empty or containing control characters) are refused with
    /// [`StoreError::InvalidInput`] through the core domain rule before the
    /// read runs, and write nothing.
    pub fn usage_record_by_message(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<Option<UsageRecord>, StoreError> {
        validate_usage_reference(session_id)
            .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
        validate_usage_reference(message_id)
            .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
        let mut pooled = self.inner.read_pool.checkout()?;
        let conn = pooled.connection();
        query_usage_record_by_message(conn, session_id, message_id)
    }

    /// Ensures the single personal Project exists (ADR 0002 startup order,
    /// ADR 0012). Idempotent: the first call seeds the locked PERSONAL
    /// Project with its host `project_created` event in one writer
    /// transaction; repeated calls and restarts return the stored row
    /// without writing or emitting anything.
    pub fn ensure_personal_project(
        &self,
        created_at_ms: i64,
    ) -> Result<EnsurePersonalProjectOutcome, StoreError> {
        if created_at_ms < 0 {
            return Err(StoreError::InvalidInput(
                "project timestamp must not be negative".to_string(),
            ));
        }
        self.roundtrip_writer(|reply| WriterCommand::EnsurePersonalProject {
            created_at_ms,
            reply,
        })
    }

    /// Executes a validated `create_project` command through the writer
    /// thread, committing the row, its durable `project_created` event,
    /// and the command receipt in one transaction. A duplicate key is a
    /// [`StoreError::Conflict`] that writes nothing.
    pub fn create_project(&self, input: CreateProjectInput) -> Result<CommandOutcome, StoreError> {
        validate_command_input(&input.command_id, &input.payload_hash, input.created_at_ms)?;
        self.roundtrip_writer(|reply| WriterCommand::CreateProject { input, reply })
    }

    /// Executes a validated `update_project` command through the writer
    /// thread. The personal Project refuses autonomy changes with a typed
    /// [`StoreError::PersonalProjectLocked`] refusal that writes no
    /// receipt, state, or event.
    pub fn update_project(&self, input: UpdateProjectInput) -> Result<CommandOutcome, StoreError> {
        validate_project_mutation(
            &input.command_id,
            &input.payload_hash,
            &input.project_id,
            input.created_at_ms,
        )?;
        self.roundtrip_writer(|reply| WriterCommand::UpdateProject { input, reply })
    }

    /// Executes a validated `set_project_curved_binding` command through
    /// the writer thread. tessik-core normalizes the base URL to its
    /// HTTPS origin form before storage; tokens never live on the row.
    pub fn set_project_curved_binding(
        &self,
        input: SetProjectCurvedBindingInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_project_mutation(
            &input.command_id,
            &input.payload_hash,
            &input.project_id,
            input.created_at_ms,
        )?;
        self.roundtrip_writer(|reply| WriterCommand::SetProjectCurvedBinding { input, reply })
    }

    /// Executes a validated `clear_project_curved_binding` command through
    /// the writer thread. Clearing an unbound Project is an idempotent
    /// success that stores the receipt without an event or row change.
    pub fn clear_project_curved_binding(
        &self,
        input: ClearProjectCurvedBindingInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_project_mutation(
            &input.command_id,
            &input.payload_hash,
            &input.project_id,
            input.created_at_ms,
        )?;
        self.roundtrip_writer(|reply| WriterCommand::ClearProjectCurvedBinding { input, reply })
    }

    /// Reads every Project through the read-only pool, ordered by
    /// creation time then id.
    pub fn list_projects(&self) -> Result<Vec<Project>, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        query_projects(pooled.connection())
    }

    /// Reads one Project by id through the read-only pool. An unknown id
    /// returns `None`; malformed stored rows map to [`StoreError::Corrupt`].
    pub fn project_by_id(&self, id: &str) -> Result<Option<Project>, StoreError> {
        if id.is_empty() {
            return Err(StoreError::InvalidInput(
                "project id must not be empty".to_string(),
            ));
        }
        let mut pooled = self.inner.read_pool.checkout()?;
        query_project_by_id(pooled.connection(), id)
    }

    /// Executes a validated `create_repository` command through the writer
    /// thread, committing the Repository row, its ordered policy children,
    /// the durable `repository_created` event, and the command receipt in one
    /// transaction. The caller supplies the Repository id; an empty id is
    /// refused before the writer runs. Personal Projects, duplicate
    /// project/name pairs, and invalid payloads write nothing.
    pub fn create_repository(
        &self,
        input: CreateRepositoryInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_repository_target(
            &input.command_id,
            &input.payload_hash,
            "project id",
            &input.project_id,
            input.created_at_ms,
        )?;
        if input.id.is_empty() {
            return Err(StoreError::InvalidInput(
                "repository id must not be empty".to_string(),
            ));
        }
        self.roundtrip_writer(|reply| WriterCommand::CreateRepository { input, reply })
    }

    /// Executes a validated full-replacement `update_repository` command
    /// through the writer thread. Kind, Project, local path, and GitHub
    /// source identity stay immutable.
    pub fn update_repository(
        &self,
        input: UpdateRepositoryInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_repository_target(
            &input.command_id,
            &input.payload_hash,
            "repository id",
            &input.repo_id,
            input.created_at_ms,
        )?;
        self.roundtrip_writer(|reply| WriterCommand::UpdateRepository { input, reply })
    }

    /// Executes a validated `remove_repository` command through the writer
    /// thread. The store never touches the filesystem or the local source
    /// path; the default-Repository refusal and foreign-key restrictions are
    /// enforced atomically.
    pub fn remove_repository(
        &self,
        input: RemoveRepositoryInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_repository_target(
            &input.command_id,
            &input.payload_hash,
            "repository id",
            &input.repo_id,
            input.created_at_ms,
        )?;
        self.roundtrip_writer(|reply| WriterCommand::RemoveRepository { input, reply })
    }

    /// Executes a validated `set_project_default_repo` command through the
    /// writer thread. `repo_id: None` clears the default.
    pub fn set_project_default_repo(
        &self,
        input: SetProjectDefaultRepoInput,
    ) -> Result<CommandOutcome, StoreError> {
        validate_repository_target(
            &input.command_id,
            &input.payload_hash,
            "project id",
            &input.project_id,
            input.created_at_ms,
        )?;
        if let Some(repo_id) = &input.repo_id
            && repo_id.is_empty()
        {
            return Err(StoreError::InvalidInput(
                "repository id must not be empty".to_string(),
            ));
        }
        self.roundtrip_writer(|reply| WriterCommand::SetProjectDefaultRepo { input, reply })
    }

    /// Reads every Repository through the read-only pool, ordered by
    /// creation time then id, with each Repository's ordered policy lists.
    pub fn list_repositories(&self) -> Result<Vec<Repository>, StoreError> {
        let mut pooled = self.inner.read_pool.checkout()?;
        query_repositories(pooled.connection())
    }

    /// Reads one Repository by id through the read-only pool. An empty id is
    /// refused; an unknown id is [`StoreError::NotFound`]; malformed stored
    /// rows map to [`StoreError::Corrupt`].
    pub fn repository_by_id(&self, id: &str) -> Result<Repository, StoreError> {
        if id.is_empty() {
            return Err(StoreError::InvalidInput(
                "repository id must not be empty".to_string(),
            ));
        }
        let mut pooled = self.inner.read_pool.checkout()?;
        load_repository_from_connection(pooled.connection(), id)
    }

    fn roundtrip_writer<T>(
        &self,
        command: impl FnOnce(Sender<Result<T, StoreError>>) -> WriterCommand,
    ) -> Result<T, StoreError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        {
            let state = lock_mutex(&self.inner.writer);
            if state.closed {
                return Err(StoreError::Closed);
            }
            state
                .sender
                .send(command(reply_tx))
                .map_err(|_| StoreError::WriterStopped)?;
        }

        match reply_rx.recv() {
            Ok(result) => result,
            Err(_) => Err(StoreError::WriterStopped),
        }
    }

    /// Whether the clean-shutdown marker was present when this store opened.
    pub fn prior_clean_shutdown(&self) -> bool {
        self.inner.prior_clean_shutdown
    }

    /// Marks a clean shutdown, stops the writer thread, and closes the read
    /// pool. Repeated calls succeed.
    pub fn close_clean(&self) -> Result<(), StoreError> {
        let mut state = lock_mutex(&self.inner.writer);
        if state.closed {
            return Ok(());
        }
        state.closed = true;
        self.inner.read_pool.close();

        let (reply_tx, reply_rx) = mpsc::channel();
        if state
            .sender
            .send(WriterCommand::Close { reply: reply_tx })
            .is_err()
        {
            let join = state.join.take();
            drop(state);
            if let Some(handle) = join {
                let _ = handle.join();
            }
            return Err(StoreError::WriterStopped);
        }

        let reply = reply_rx.recv();
        let joined = match state.join.take() {
            Some(handle) => handle.join().is_ok(),
            None => true,
        };
        drop(state);

        let result = match reply {
            Ok(result) => result,
            Err(_) => Err(StoreError::WriterStopped),
        };
        if !joined {
            return Err(StoreError::WriterStopped);
        }
        result
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let join = {
            let state = self
                .writer
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            if !state.closed {
                state.closed = true;
                let _ = state.sender.send(WriterCommand::Shutdown);
            }
            state.join.take()
        };
        self.read_pool.close();
        if let Some(handle) = join {
            let _ = handle.join();
        }
    }
}

struct RawEventRow {
    seq: i64,
    event_type: String,
    actor: String,
    created_at_ms: i64,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    card_id: Option<String>,
    session_id: Option<String>,
    repo_id: Option<String>,
    payload_json: String,
}

impl RawEventRow {
    fn into_stored(self) -> Result<StoredEvent, StoreError> {
        let seq = u64::try_from(self.seq)
            .map_err(|_| StoreError::InvalidInput("invalid event sequence".to_string()))?;
        let actor: EventActor = serde_json::from_str(&self.actor)
            .map_err(|_| StoreError::InvalidInput("invalid event actor".to_string()))?;
        let payload: EventPayload = serde_json::from_str(&self.payload_json)
            .map_err(|_| StoreError::InvalidInput("invalid event payload".to_string()))?;
        Ok(StoredEvent {
            seq,
            event_type: self.event_type,
            actor,
            created_at_ms: self.created_at_ms,
            refs: EventRefs {
                project_id: self.project_id,
                task_id: self.task_id,
                drone_id: self.drone_id,
                card_id: self.card_id,
                session_id: self.session_id,
                repo_id: self.repo_id,
            },
            payload,
        })
    }
}

struct RawCardRow {
    id: String,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    session_id: Option<String>,
    author: String,
    title: String,
    status: String,
    current_revision_id: String,
    actions_json: String,
    evidence_json: Option<String>,
    read_at_ms: Option<i64>,
    answered_at_ms: Option<i64>,
    withdrawn_at_ms: Option<i64>,
    created_at_ms: i64,
    updated_at_ms: i64,
}

fn raw_card_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawCardRow> {
    Ok(RawCardRow {
        id: row.get(0)?,
        project_id: row.get(1)?,
        task_id: row.get(2)?,
        drone_id: row.get(3)?,
        session_id: row.get(4)?,
        author: row.get(5)?,
        title: row.get(6)?,
        status: row.get(7)?,
        current_revision_id: row.get(8)?,
        actions_json: row.get(9)?,
        evidence_json: row.get(10)?,
        read_at_ms: row.get(11)?,
        answered_at_ms: row.get(12)?,
        withdrawn_at_ms: row.get(13)?,
        created_at_ms: row.get(14)?,
        updated_at_ms: row.get(15)?,
    })
}

impl RawCardRow {
    fn into_stored(self) -> Result<StoredCard, StoreError> {
        let author = parse_card_author(&self.author)?;
        let status = parse_card_status(&self.status)?;
        let actions: Vec<CardAction> =
            serde_json::from_str(&self.actions_json).map_err(|_| StoreError::Corrupt)?;
        let evidence = self
            .evidence_json
            .as_deref()
            .map(|json| serde_json::from_str::<CardEvidence>(json).map_err(|_| StoreError::Corrupt))
            .transpose()?;
        Ok(StoredCard {
            id: self.id,
            project_id: self.project_id,
            task_id: self.task_id,
            drone_id: self.drone_id,
            session_id: self.session_id,
            author,
            title: self.title,
            status,
            current_revision_id: self.current_revision_id,
            actions,
            evidence,
            read_at_ms: self.read_at_ms,
            answered_at_ms: self.answered_at_ms,
            withdrawn_at_ms: self.withdrawn_at_ms,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        })
    }
}

struct RawCardRevisionRow {
    revision_id: String,
    card_id: String,
    body: String,
    sha256: String,
    revision_number: i64,
    created_at_ms: i64,
}

fn raw_card_revision_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawCardRevisionRow> {
    Ok(RawCardRevisionRow {
        revision_id: row.get(0)?,
        card_id: row.get(1)?,
        body: row.get(2)?,
        sha256: row.get(3)?,
        revision_number: row.get(4)?,
        created_at_ms: row.get(5)?,
    })
}

impl RawCardRevisionRow {
    fn into_stored(self) -> Result<StoredCardRevision, StoreError> {
        if self.revision_number < 1 || self.sha256.len() != 64 {
            return Err(StoreError::Corrupt);
        }
        let revision_number =
            u64::try_from(self.revision_number).map_err(|_| StoreError::Corrupt)?;
        Ok(StoredCardRevision {
            revision_id: self.revision_id,
            card_id: self.card_id,
            body: self.body,
            sha256: self.sha256,
            revision_number,
            created_at_ms: self.created_at_ms,
        })
    }
}

struct RawResolutionRow {
    resolution_id: String,
    card_id: String,
    revision_id: String,
    action_id: String,
    answers_json: String,
    result_json: String,
    created_at_ms: i64,
}

fn raw_resolution_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawResolutionRow> {
    Ok(RawResolutionRow {
        resolution_id: row.get(0)?,
        card_id: row.get(1)?,
        revision_id: row.get(2)?,
        action_id: row.get(3)?,
        answers_json: row.get(4)?,
        result_json: row.get(5)?,
        created_at_ms: row.get(6)?,
    })
}

impl RawResolutionRow {
    fn into_stored(self) -> Result<CardResolution, StoreError> {
        let answers: Vec<CardAnswer> =
            serde_json::from_str(&self.answers_json).map_err(|_| StoreError::Corrupt)?;
        let result: CardResolutionResult =
            serde_json::from_str(&self.result_json).map_err(|_| StoreError::Corrupt)?;
        Ok(CardResolution {
            resolution_id: self.resolution_id,
            card_id: self.card_id,
            revision_id: self.revision_id,
            action_id: self.action_id,
            answers,
            result,
            created_at: format_timestamp_ms(self.created_at_ms)?,
        })
    }
}

struct RawCardMessageRow {
    id: String,
    card_id: String,
    author: String,
    body: String,
    created_at_ms: i64,
}

fn raw_message_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawCardMessageRow> {
    Ok(RawCardMessageRow {
        id: row.get(0)?,
        card_id: row.get(1)?,
        author: row.get(2)?,
        body: row.get(3)?,
        created_at_ms: row.get(4)?,
    })
}

impl RawCardMessageRow {
    fn into_stored(self) -> Result<StoredCardMessage, StoreError> {
        Ok(StoredCardMessage {
            id: self.id,
            card_id: self.card_id,
            author: parse_card_author(&self.author)?,
            body: self.body,
            created_at_ms: self.created_at_ms,
        })
    }
}

struct RawWakeRow {
    id: String,
    recipient: String,
    kind: String,
    payload_json: String,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    card_id: Option<String>,
    session_id: Option<String>,
    status: String,
    batch_id: Option<String>,
    created_at_ms: i64,
    delivered_at_ms: Option<i64>,
    acknowledged_at_ms: Option<i64>,
}

fn raw_wake_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawWakeRow> {
    Ok(RawWakeRow {
        id: row.get(0)?,
        recipient: row.get(1)?,
        kind: row.get(2)?,
        payload_json: row.get(3)?,
        project_id: row.get(4)?,
        task_id: row.get(5)?,
        drone_id: row.get(6)?,
        card_id: row.get(7)?,
        session_id: row.get(8)?,
        status: row.get(9)?,
        batch_id: row.get(10)?,
        created_at_ms: row.get(11)?,
        delivered_at_ms: row.get(12)?,
        acknowledged_at_ms: row.get(13)?,
    })
}

impl RawWakeRow {
    fn into_stored(self) -> Result<Wake, StoreError> {
        let recipient = parse_wake_recipient(&self.recipient)?;
        if recipient == WakeRecipient::Drone && self.drone_id.is_none() {
            return Err(StoreError::Corrupt);
        }
        let kind = parse_wake_kind(&self.kind)?;
        let status = parse_wake_status(&self.status)?;
        let payload: WakePayload =
            serde_json::from_str(&self.payload_json).map_err(|_| StoreError::Corrupt)?;
        Ok(Wake {
            id: self.id,
            recipient,
            kind,
            payload,
            refs: EventRefs {
                project_id: self.project_id,
                task_id: self.task_id,
                drone_id: self.drone_id,
                card_id: self.card_id,
                session_id: self.session_id,
                repo_id: None,
            },
            status,
            batch_id: self.batch_id,
            created_at: format_timestamp_ms(self.created_at_ms)?,
            delivered_at: self.delivered_at_ms.map(format_timestamp_ms).transpose()?,
            acknowledged_at: self
                .acknowledged_at_ms
                .map(format_timestamp_ms)
                .transpose()?,
        })
    }
}

fn parse_wake_recipient(raw: &str) -> Result<WakeRecipient, StoreError> {
    match raw {
        "mind" => Ok(WakeRecipient::Mind),
        "drone" => Ok(WakeRecipient::Drone),
        _ => Err(StoreError::Corrupt),
    }
}

fn wake_recipient_str(recipient: WakeRecipient) -> &'static str {
    match recipient {
        WakeRecipient::Mind => "mind",
        WakeRecipient::Drone => "drone",
    }
}

fn parse_wake_kind(raw: &str) -> Result<WakeKind, StoreError> {
    match raw {
        "drone_report" => Ok(WakeKind::DroneReport),
        "drone_failed" => Ok(WakeKind::DroneFailed),
        "drone_cancelled" => Ok(WakeKind::DroneCancelled),
        "drone_card" => Ok(WakeKind::DroneCard),
        "card_answered" => Ok(WakeKind::CardAnswered),
        "card_replied" => Ok(WakeKind::CardReplied),
        _ => Err(StoreError::Corrupt),
    }
}

fn wake_kind_str(kind: WakeKind) -> &'static str {
    match kind {
        WakeKind::DroneReport => "drone_report",
        WakeKind::DroneFailed => "drone_failed",
        WakeKind::DroneCancelled => "drone_cancelled",
        WakeKind::DroneCard => "drone_card",
        WakeKind::CardAnswered => "card_answered",
        WakeKind::CardReplied => "card_replied",
    }
}

fn parse_wake_status(raw: &str) -> Result<WakeStatus, StoreError> {
    match raw {
        "pending" => Ok(WakeStatus::Pending),
        "delivered" => Ok(WakeStatus::Delivered),
        "acknowledged" => Ok(WakeStatus::Acknowledged),
        _ => Err(StoreError::Corrupt),
    }
}

fn map_resolution_error(error: CardResolutionError) -> StoreError {
    match error {
        CardResolutionError::CardNotOpen => StoreError::CardNotOpen,
        other => StoreError::InvalidInput(other.message().to_string()),
    }
}

fn map_card_author_error(error: CardValidationError) -> StoreError {
    match error {
        CardValidationError::CardNotOpen => StoreError::CardNotOpen,
        CardValidationError::NotCardAuthor
        | CardValidationError::InvalidDroneScope
        | CardValidationError::AgentAuthorRequired => StoreError::Forbidden,
        other => StoreError::InvalidInput(other.message().to_string()),
    }
}

fn validate_command_envelope(
    command_id: &str,
    payload_hash: &str,
    card_id: &str,
) -> Result<(), StoreError> {
    if command_id.is_empty() {
        return Err(StoreError::InvalidInput(
            "command id must not be empty".to_string(),
        ));
    }
    if payload_hash.is_empty() {
        return Err(StoreError::InvalidInput(
            "payload hash must not be empty".to_string(),
        ));
    }
    if card_id.is_empty() {
        return Err(StoreError::InvalidInput(
            "card id must not be empty".to_string(),
        ));
    }
    Ok(())
}

fn resolve_message_cursor(
    conn: &Connection,
    card_id: &str,
    message_id: &str,
) -> Result<(i64, String), StoreError> {
    let cursor: Option<(i64, String)> = conn
        .query_row(
            "SELECT created_at, id FROM card_messages WHERE card_id = ?1 AND id = ?2",
            params![card_id, message_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    cursor.ok_or_else(|| StoreError::InvalidInput("unknown card message cursor".to_string()))
}

fn load_card_in_tx(
    tx: &rusqlite::Transaction<'_>,
    card_id: &str,
) -> Result<StoredCard, StoreError> {
    let raw = tx
        .query_row(
            "SELECT id, project_id, task_id, drone_id, session_id, author, title, status, \
             current_revision_id, actions_json, evidence_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at FROM cards WHERE id = ?1",
            params![card_id],
            raw_card_from_row,
        )
        .optional()?;
    match raw {
        Some(raw) => raw.into_stored(),
        None => Err(StoreError::NotFound),
    }
}

fn insert_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    event_type: &str,
    actor: &EventActor,
    refs: &EventRefs,
    payload: &EventPayload,
    created_at_ms: i64,
) -> Result<u64, StoreError> {
    let actor_json = serde_json::to_string(actor)
        .map_err(|_| StoreError::InvalidInput("event actor is not serializable".to_string()))?;
    let payload_json = serde_json::to_string(payload)
        .map_err(|_| StoreError::InvalidInput("event payload is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO events (type, actor, project_id, task_id, drone_id, card_id, session_id, \
         repo_id, payload_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            event_type,
            actor_json,
            refs.project_id.as_deref(),
            refs.task_id.as_deref(),
            refs.drone_id.as_deref(),
            refs.card_id.as_deref(),
            refs.session_id.as_deref(),
            refs.repo_id.as_deref(),
            payload_json,
            created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    let seq_raw = tx.last_insert_rowid();
    u64::try_from(seq_raw)
        .map_err(|_| StoreError::InvalidInput("invalid event sequence".to_string()))
}

fn card_event_actor(author: CardAuthor) -> EventActor {
    let kind = match author {
        CardAuthor::Host => ActorKind::Host,
        CardAuthor::Mind => ActorKind::Mind,
        CardAuthor::Drone => ActorKind::Drone,
    };
    EventActor { kind }
}

fn card_event_refs(card: &StoredCard) -> EventRefs {
    EventRefs {
        project_id: card.project_id.clone(),
        task_id: card.task_id.clone(),
        drone_id: card.drone_id.clone(),
        card_id: Some(card.id.clone()),
        session_id: card.session_id.clone(),
        repo_id: None,
    }
}

fn parse_card_author(raw: &str) -> Result<CardAuthor, StoreError> {
    match raw {
        "mind" => Ok(CardAuthor::Mind),
        "drone" => Ok(CardAuthor::Drone),
        "host" => Ok(CardAuthor::Host),
        _ => Err(StoreError::Corrupt),
    }
}

fn parse_card_status(raw: &str) -> Result<CardStatus, StoreError> {
    match raw {
        "open" => Ok(CardStatus::Open),
        "answered" => Ok(CardStatus::Answered),
        "withdrawn" => Ok(CardStatus::Withdrawn),
        _ => Err(StoreError::Corrupt),
    }
}

fn card_author_str(author: CardAuthor) -> &'static str {
    match author {
        CardAuthor::Mind => "mind",
        CardAuthor::Drone => "drone",
        CardAuthor::Host => "host",
    }
}

fn card_status_str(status: CardStatus) -> &'static str {
    match status {
        CardStatus::Open => "open",
        CardStatus::Answered => "answered",
        CardStatus::Withdrawn => "withdrawn",
    }
}

fn query_cards(conn: &Connection) -> Result<Vec<StoredCard>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, project_id, task_id, drone_id, session_id, author, title, status, \
         current_revision_id, actions_json, evidence_json, read_at, answered_at, withdrawn_at, created_at, \
         updated_at FROM cards ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map([], raw_card_from_row)?;
    let mut cards = Vec::new();
    for row in rows {
        cards.push(row?.into_stored()?);
    }
    Ok(cards)
}

struct ReadPool {
    state: Mutex<ReadPoolState>,
    available: Condvar,
}

struct ReadPoolState {
    connections: Vec<Connection>,
    closed: bool,
}

impl ReadPool {
    fn open(db_path: &Path, size: usize) -> Result<Self, StoreError> {
        let mut connections = Vec::with_capacity(size);
        for _ in 0..size {
            let conn = open_reader_connection(db_path)?;
            connections.push(conn);
        }
        Ok(Self {
            state: Mutex::new(ReadPoolState {
                connections,
                closed: false,
            }),
            available: Condvar::new(),
        })
    }

    fn checkout(&self) -> Result<PooledConnection<'_>, StoreError> {
        let mut state = lock_mutex(&self.state);
        loop {
            if state.closed {
                return Err(StoreError::Closed);
            }
            if let Some(conn) = state.connections.pop() {
                drop(state);
                return Ok(PooledConnection {
                    pool: self,
                    conn: Some(conn),
                });
            }
            state = self
                .available
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn checkin(&self, conn: Connection) {
        let mut state = lock_mutex(&self.state);
        if !state.closed {
            state.connections.push(conn);
        }
        drop(state);
        self.available.notify_all();
    }

    fn close(&self) {
        let mut state = lock_mutex(&self.state);
        state.closed = true;
        state.connections.clear();
        drop(state);
        self.available.notify_all();
    }
}

struct PooledConnection<'a> {
    pool: &'a ReadPool,
    conn: Option<Connection>,
}

impl PooledConnection<'_> {
    fn connection(&mut self) -> &mut Connection {
        self.conn
            .as_mut()
            .expect("pooled connection is held until drop")
    }
}

impl Drop for PooledConnection<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.checkin(conn);
        }
    }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn configure_writer_pragmas(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

fn configure_reader_pragmas(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "PRAGMA query_only = ON;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

fn open_reader_connection(db_path: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    configure_reader_pragmas(&conn)?;
    Ok(conn)
}

fn read_user_version(conn: &Connection) -> Result<u32, StoreError> {
    let raw: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    u32::try_from(raw).map_err(|_| StoreError::InvalidInput("invalid schema version".to_string()))
}

fn database_has_content(db_path: &Path) -> Result<bool, StoreError> {
    match std::fs::metadata(db_path) {
        Ok(metadata) => Ok(metadata.len() > 0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(StoreError::Io(error)),
    }
}

/// Runs all validation on a read-only connection before the writer opens the
/// database, so corrupt or newer-schema databases are refused with zero
/// mutation.
fn preflight_existing_database(db_path: &Path) -> Result<(), StoreError> {
    let probe = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| StoreError::Corrupt)?;
    let found = read_user_version(&probe).map_err(|_| StoreError::Corrupt)?;
    if found > SUPPORTED_SCHEMA_VERSION {
        return Err(StoreError::NewerSchema {
            found,
            supported: SUPPORTED_SCHEMA_VERSION,
        });
    }

    if !read_clean_shutdown_marker(&probe)? {
        check_database_integrity(&probe)?;
    }
    Ok(())
}

fn read_clean_shutdown_marker(conn: &Connection) -> Result<bool, StoreError> {
    let meta_table_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| StoreError::Corrupt)?;
    if meta_table_count == 0 {
        return Ok(false);
    }

    let marker: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_CLEAN_SHUTDOWN],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| StoreError::Corrupt)?;
    Ok(marker.is_some())
}

fn check_database_integrity(conn: &Connection) -> Result<(), StoreError> {
    let mut statement = conn
        .prepare("PRAGMA integrity_check")
        .map_err(|_| StoreError::Corrupt)?;
    let mut rows = statement.query([]).map_err(|_| StoreError::Corrupt)?;
    let mut saw_result = false;
    while let Some(row) = rows.next().map_err(|_| StoreError::Corrupt)? {
        saw_result = true;
        let result: String = row.get(0).map_err(|_| StoreError::Corrupt)?;
        if result != "ok" {
            return Err(StoreError::Corrupt);
        }
    }
    if saw_result {
        Ok(())
    } else {
        Err(StoreError::Corrupt)
    }
}

fn apply_migrations(conn: &mut Connection, migrations: &[Migration]) -> Result<(), StoreError> {
    for (index, migration) in migrations.iter().enumerate() {
        let expected = u32::try_from(index + 1)
            .map_err(|_| StoreError::InvalidInput("too many migrations".to_string()))?;
        if migration.version != expected {
            return Err(StoreError::InvalidInput(
                "migrations must be consecutively numbered from 1".to_string(),
            ));
        }
    }

    let supported = migrations.last().map_or(0, |migration| migration.version);
    let mut current = read_user_version(conn)?;
    if current > supported {
        return Err(StoreError::NewerSchema {
            found: current,
            supported,
        });
    }

    for migration in migrations {
        if migration.version <= current {
            continue;
        }
        if migration.version != current + 1 {
            return Err(StoreError::InvalidInput(
                "migration sequence gap".to_string(),
            ));
        }
        let version = migration.version;
        let applied: Result<(), StoreError> = (|| {
            let tx = conn.transaction()?;
            tx.execute_batch(migration.sql)?;
            tx.execute_batch(&format!("PRAGMA user_version = {version};"))?;
            tx.commit()?;
            Ok(())
        })();
        if applied.is_err() {
            return Err(StoreError::MigrationFailed { version });
        }
        current = version;
    }
    Ok(())
}

fn initialize_meta(conn: &mut Connection) -> Result<bool, StoreError> {
    let tx = conn.transaction()?;
    let record_id: Option<String> = tx
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_RECORD_ID],
            |row| row.get(0),
        )
        .optional()?;
    if record_id.is_none() {
        let generated = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            params![META_RECORD_ID, generated],
        )?;
    }

    let clean_shutdown: Option<String> = tx
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_CLEAN_SHUTDOWN],
            |row| row.get(0),
        )
        .optional()?;
    if clean_shutdown.is_some() {
        tx.execute(
            "DELETE FROM meta WHERE key = ?1",
            params![META_CLEAN_SHUTDOWN],
        )?;
    }
    tx.commit()?;
    Ok(clean_shutdown.is_some())
}

fn writer_loop(mut conn: Connection, receiver: Receiver<WriterCommand>) {
    let close_reply = loop {
        match receiver.recv() {
            Ok(WriterCommand::Append { event, reply }) => {
                let _ = reply.send(insert_event(&mut conn, event));
            }
            Ok(WriterCommand::SetSetting {
                key,
                value_json,
                updated_at_ms,
                reply,
            }) => {
                let _ = reply.send(upsert_setting(&mut conn, &key, &value_json, updated_at_ms));
            }
            Ok(WriterCommand::SetHubName {
                command_id,
                payload_hash,
                hub_name,
                created_at_ms,
                reply,
            }) => {
                let _ = reply.send(set_hub_name_command(
                    &mut conn,
                    &command_id,
                    &payload_hash,
                    &hub_name,
                    created_at_ms,
                ));
            }
            Ok(WriterCommand::SetRoleOverride { input, reply }) => {
                let _ = reply.send(set_role_override_command(&mut conn, input));
            }
            Ok(WriterCommand::ClearRoleOverride { input, reply }) => {
                let _ = reply.send(clear_role_override_command(&mut conn, input));
            }
            Ok(WriterCommand::ProviderKeyStatus { input, reply }) => {
                let _ = reply.send(provider_key_status_command(&mut conn, input));
            }
            Ok(WriterCommand::ProviderKeyStatusWithRecovery {
                input,
                recovery,
                reply,
            }) => {
                let _ = reply.send(provider_key_status_with_recovery_command(
                    &mut conn, input, recovery,
                ));
            }
            Ok(WriterCommand::EmitCard { emitted, reply }) => {
                let _ = reply.send(emit_card_command(&mut conn, *emitted));
            }
            Ok(WriterCommand::AnswerCard { input, reply }) => {
                let _ = reply.send(answer_card_command(&mut conn, input));
            }
            Ok(WriterCommand::ReviseCard {
                author,
                card_id,
                revision_id,
                change,
                created_at_ms,
                reply,
            }) => {
                let _ = reply.send(revise_card_command(
                    &mut conn,
                    &author,
                    &card_id,
                    &revision_id,
                    &change,
                    created_at_ms,
                ));
            }
            Ok(WriterCommand::WithdrawCard {
                author,
                card_id,
                created_at_ms,
                reply,
            }) => {
                let _ = reply.send(withdraw_card_authoring_command(
                    &mut conn,
                    &author,
                    &card_id,
                    created_at_ms,
                ));
            }
            Ok(WriterCommand::WithdrawCardCommand { input, reply }) => {
                let _ = reply.send(withdraw_card_command(&mut conn, input));
            }
            Ok(WriterCommand::ReplyCard { input, reply }) => {
                let _ = reply.send(reply_card_command(&mut conn, input));
            }
            Ok(WriterCommand::MarkCardRead { input, reply }) => {
                let _ = reply.send(mark_card_read_command(&mut conn, input));
            }
            Ok(WriterCommand::AuthorReplyCard { input, reply }) => {
                let _ = reply.send(author_reply_card_command(&mut conn, input));
            }
            Ok(WriterCommand::InsertArtifact { artifact, reply }) => {
                let _ = reply.send(insert_artifact(&mut conn, artifact));
            }
            Ok(WriterCommand::LinkArtifact { link, reply }) => {
                let _ = reply.send(link_artifact(&mut conn, link));
            }
            Ok(WriterCommand::DeleteArtifact { id, reply }) => {
                let _ = reply.send(delete_artifact(&mut conn, &id));
            }
            Ok(WriterCommand::OpenSession { record, reply }) => {
                let _ = reply.send(open_session_command(&mut conn, record));
            }
            Ok(WriterCommand::OpenTurnCutoff { input, reply }) => {
                let _ = reply.send(open_turn_cutoff_command(&mut conn, input));
            }
            Ok(WriterCommand::OpenTurnCutoffWithCard {
                cutoff_id,
                input,
                emitted,
                reply,
            }) => {
                let _ = reply.send(open_turn_cutoff_with_card_command(
                    &mut conn, cutoff_id, input, *emitted,
                ));
            }
            Ok(WriterCommand::AttachTurnCutoffCard {
                cutoff_id,
                emitted,
                reply,
            }) => {
                let _ = reply.send(attach_card_to_turn_cutoff_command(
                    &mut conn, cutoff_id, *emitted,
                ));
            }
            Ok(WriterCommand::TransitionTurnCutoff {
                cutoff_id,
                transition,
                resolved_at_ms,
                reply,
            }) => {
                let _ = reply.send(transition_turn_cutoff_command(
                    &mut conn,
                    &cutoff_id,
                    transition,
                    resolved_at_ms,
                ));
            }
            Ok(WriterCommand::RecordUsage { input, reply }) => {
                let _ = reply.send(record_usage_command(&mut conn, input));
            }
            Ok(WriterCommand::EnsurePersonalProject {
                created_at_ms,
                reply,
            }) => {
                let _ = reply.send(ensure_personal_project_command(&mut conn, created_at_ms));
            }
            Ok(WriterCommand::CreateProject { input, reply }) => {
                let _ = reply.send(create_project_command(&mut conn, input));
            }
            Ok(WriterCommand::UpdateProject { input, reply }) => {
                let _ = reply.send(update_project_command(&mut conn, input));
            }
            Ok(WriterCommand::SetProjectCurvedBinding { input, reply }) => {
                let _ = reply.send(set_project_curved_binding_command(&mut conn, input));
            }
            Ok(WriterCommand::ClearProjectCurvedBinding { input, reply }) => {
                let _ = reply.send(clear_project_curved_binding_command(&mut conn, input));
            }
            Ok(WriterCommand::CreateRepository { input, reply }) => {
                let _ = reply.send(create_repository_command(&mut conn, input));
            }
            Ok(WriterCommand::UpdateRepository { input, reply }) => {
                let _ = reply.send(update_repository_command(&mut conn, input));
            }
            Ok(WriterCommand::RemoveRepository { input, reply }) => {
                let _ = reply.send(remove_repository_command(&mut conn, input));
            }
            Ok(WriterCommand::SetProjectDefaultRepo { input, reply }) => {
                let _ = reply.send(set_project_default_repo_command(&mut conn, input));
            }
            Ok(WriterCommand::RenewSession { renewal, reply }) => {
                let _ = reply.send(renew_session_command(&mut conn, renewal));
            }
            Ok(WriterCommand::Close { reply }) => {
                let result = mark_clean_shutdown(&mut conn);
                break Some((reply, result));
            }
            Ok(WriterCommand::Shutdown) | Err(_) => break None,
        }
    };
    drop(conn);
    if let Some((reply, result)) = close_reply {
        let _ = reply.send(result);
    }
}

fn lookup_command_receipt(
    conn: &Connection,
    command_id: &str,
    payload_hash: &str,
) -> Result<Option<CommandResult>, StoreError> {
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT payload_hash, result_json FROM command_receipts WHERE command_id = ?1",
            params![command_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match existing {
        Some((stored_hash, result_json)) => {
            if stored_hash != payload_hash {
                return Err(StoreError::Conflict);
            }
            let result: CommandResult = serde_json::from_str(&result_json)
                .map_err(|_| StoreError::InvalidInput("invalid command result JSON".to_string()))?;
            Ok(Some(result))
        }
        None => Ok(None),
    }
}

fn closed_card_write_error(error: rusqlite::Error) -> StoreError {
    match error {
        rusqlite::Error::SqliteFailure(err, _)
            if err.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            StoreError::CardNotOpen
        }
        other => StoreError::Sqlite(other),
    }
}

fn constraint_write_error(error: rusqlite::Error) -> StoreError {
    match error {
        rusqlite::Error::SqliteFailure(err, _)
            if err.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            StoreError::Conflict
        }
        other => StoreError::Sqlite(other),
    }
}

fn artifact_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Artifact> {
    Ok(Artifact {
        id: row.get(0)?,
        sha256: row.get(1)?,
        byte_size: row.get(2)?,
        media_type: row.get(3)?,
        original_filename: row.get(4)?,
        created_at_ms: row.get(5)?,
    })
}

fn insert_artifact(conn: &mut Connection, artifact: NewArtifact) -> Result<Artifact, StoreError> {
    conn.execute(
        "INSERT INTO artifacts (id, sha256, byte_size, media_type, original_filename, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            artifact.id,
            artifact.sha256,
            artifact.byte_size,
            artifact.media_type,
            artifact.original_filename,
            artifact.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    Ok(Artifact {
        id: artifact.id,
        sha256: artifact.sha256,
        byte_size: artifact.byte_size,
        media_type: artifact.media_type,
        original_filename: artifact.original_filename,
        created_at_ms: artifact.created_at_ms,
    })
}

fn link_artifact(conn: &mut Connection, link: ArtifactLink) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO artifact_links (artifact_id, owner_type, owner_id, role) \
         VALUES (?1, ?2, ?3, ?4)",
        params![link.artifact_id, link.owner_type, link.owner_id, link.role],
    )
    .map_err(constraint_write_error)?;
    Ok(())
}

fn delete_artifact(conn: &mut Connection, id: &str) -> Result<bool, StoreError> {
    let deleted = conn
        .execute(
            "DELETE FROM artifacts WHERE id = ?1 \
             AND NOT EXISTS (SELECT 1 FROM artifact_links WHERE artifact_id = artifacts.id)",
            params![id],
        )
        .map_err(constraint_write_error)?;
    Ok(deleted > 0)
}

fn insert_emitted_card_in_tx(
    tx: &rusqlite::Transaction<'_>,
    emitted: EmittedCard,
) -> Result<(StoredCard, StoredCardRevision, StoredEvent), StoreError> {
    let actor = emitted.event_actor();
    let refs = emitted.event_refs();
    let payload = EventPayload::from_card_created(&emitted.event_payload());
    let EmittedCard {
        card: new_card,
        revision: new_revision,
        ..
    } = emitted;

    let actions_json = serde_json::to_string(&new_card.actions)
        .map_err(|_| StoreError::InvalidInput("card actions are not serializable".to_string()))?;
    let evidence_json = match &new_card.evidence {
        Some(evidence) => Some(serde_json::to_string(evidence).map_err(|_| {
            StoreError::InvalidInput("card evidence is not serializable".to_string())
        })?),
        None => None,
    };
    let revision_number_u64 = u64::from(new_revision.revision_number);
    let revision_number = i64::try_from(revision_number_u64).map_err(|_| {
        StoreError::InvalidInput("card revision number is out of range".to_string())
    })?;

    let card = StoredCard {
        id: new_card.id.clone(),
        project_id: new_card.project_id.clone(),
        task_id: new_card.task_id.clone(),
        drone_id: new_card.drone_id.clone(),
        session_id: new_card.session_id.clone(),
        author: new_card.author,
        title: new_card.title.clone(),
        status: new_card.status,
        current_revision_id: new_card.current_revision_id.clone(),
        actions: new_card.actions,
        evidence: new_card.evidence,
        read_at_ms: None,
        answered_at_ms: None,
        withdrawn_at_ms: None,
        created_at_ms: new_card.created_at_ms,
        updated_at_ms: new_card.updated_at_ms,
    };
    let revision = StoredCardRevision {
        revision_id: new_revision.revision_id.clone(),
        card_id: new_revision.card_id.clone(),
        body: new_revision.body.clone(),
        sha256: new_revision.sha256.clone(),
        revision_number: revision_number_u64,
        created_at_ms: new_revision.created_at_ms,
    };

    tx.execute(
        "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, status, \
         current_revision_id, actions_json, evidence_json, read_at, answered_at, withdrawn_at, \
         created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, \
         NULL, NULL, ?12, ?13)",
        params![
            card.id,
            card.project_id,
            card.task_id,
            card.drone_id,
            card.session_id,
            card_author_str(card.author),
            card.title,
            card_status_str(card.status),
            card.current_revision_id,
            actions_json,
            evidence_json,
            card.created_at_ms,
            card.updated_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    tx.execute(
        "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
         created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            revision.revision_id,
            revision.card_id,
            revision.body,
            revision.sha256,
            revision_number,
            revision.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    let seq = insert_event_in_tx(
        tx,
        EVENT_CARD_CREATED,
        &actor,
        &refs,
        &payload,
        card.created_at_ms,
    )?;
    let event = StoredEvent {
        seq,
        event_type: EVENT_CARD_CREATED.to_string(),
        actor,
        created_at_ms: card.created_at_ms,
        refs,
        payload,
    };
    Ok((card, revision, event))
}

fn emit_card_command(
    conn: &mut Connection,
    emitted: EmittedCard,
) -> Result<CardOutcome, StoreError> {
    let tx = conn.transaction()?;
    let (card, revision, event) = insert_emitted_card_in_tx(&tx, emitted)?;
    tx.commit()?;
    Ok(CardOutcome {
        card,
        revision,
        committed_events: vec![event],
    })
}

fn answer_card_command(
    conn: &mut Connection,
    input: AnswerCardInput,
) -> Result<CardAnswerOutcome, StoreError> {
    let tx = conn.transaction()?;

    if let Some(result) = lookup_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(CardAnswerOutcome {
            result,
            committed_events: Vec::new(),
            effect_plan: None,
            committed: false,
        });
    }

    let card = load_card_in_tx(&tx, &input.card_id)?;
    let plan = plan_card_answer(
        CardAnswerView {
            card_id: &card.id,
            status: card.status,
            author: card.author,
            current_revision_id: &card.current_revision_id,
            actions: &card.actions,
            source: input.source,
        },
        &input.action_id,
        &input.answers,
    )
    .map_err(map_resolution_error)?;

    let mut planned_cutoff: Option<(TurnCutoff, i64)> = None;
    let mut effect_plan: Option<CardEffectExecutionPlan> = None;
    let resolution_result = match &plan.effect {
        None => CardResolutionResult::ReplyChoice,
        Some(effect) => {
            let loaded = match card_effect_cutoff_id(effect) {
                Some(cutoff_id) => query_turn_cutoff_with_created_at(&tx, "id = ?1", cutoff_id)?,
                None => None,
            };
            let session = match &loaded {
                Some((cutoff, _)) => load_session_opt_in_tx(&tx, &cutoff.session_id)?,
                None => None,
            };
            let outcome = plan_card_effect(
                effect,
                &card.id,
                card.session_id.as_deref(),
                loaded.as_ref().map(|(cutoff, _)| cutoff),
                session.as_ref(),
                &input.host_facts,
            );
            planned_cutoff = loaded;
            match outcome {
                CardEffectPlanOutcome::Failed { message } => {
                    CardResolutionResult::EffectFailed(CardEffectFailure {
                        effect: effect.clone(),
                        message: normalize_effect_error_message(&message),
                    })
                }
                CardEffectPlanOutcome::Succeeded(plan) => {
                    let duplicate_session_id = match &plan {
                        CardEffectExecutionPlan::StartNewSession { session_id, .. } => tx
                            .query_row(
                                "SELECT 1 FROM sessions WHERE id = ?1",
                                params![session_id],
                                |row| row.get::<_, i64>(0),
                            )
                            .optional()?
                            .is_some(),
                        _ => false,
                    };
                    if duplicate_session_id {
                        CardResolutionResult::EffectFailed(CardEffectFailure {
                            effect: effect.clone(),
                            message: normalize_effect_error_message(
                                SessionLedgerError::DuplicateId.message(),
                            ),
                        })
                    } else {
                        effect_plan = Some(plan);
                        CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                            effect: effect.clone(),
                        })
                    }
                }
            }
        }
    };
    validate_resolution_result(plan.effect.as_ref(), &resolution_result)
        .map_err(map_resolution_error)?;

    let resolution_id = new_card_resolution_id();
    let answers_json = serde_json::to_string(&plan.answers)
        .map_err(|_| StoreError::InvalidInput("card answers are not serializable".to_string()))?;
    let result_json = serde_json::to_string(&resolution_result).map_err(|_| {
        StoreError::InvalidInput("card resolution result is not serializable".to_string())
    })?;
    // The resolution is inserted while the Card is still open so terminal Card
    // freeze triggers accept the legitimate answer transition.
    tx.execute(
        "INSERT INTO card_resolutions (resolution_id, card_id, revision_id, action_id, \
         answers_json, result_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            resolution_id,
            card.id,
            plan.revision_id,
            plan.action_id,
            answers_json,
            result_json,
            input.created_at_ms,
        ],
    )
    .map_err(closed_card_write_error)?;

    let updated = tx
        .execute(
            "UPDATE cards SET status = 'answered', answered_at = ?1, updated_at = ?1 \
             WHERE id = ?2 AND status = 'open'",
            params![input.created_at_ms, card.id],
        )
        .map_err(constraint_write_error)?;
    if updated != 1 {
        return Err(StoreError::CardNotOpen);
    }

    let refs = card_event_refs(&card);
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let payload = EventPayload::from_card_answered(&CardAnsweredPayload {
        card_id: card.id.clone(),
        revision_id: plan.revision_id.clone(),
        action_id: plan.action_id.clone(),
        resolution_id: resolution_id.clone(),
        status: CardStatus::Answered,
    });
    let seq = insert_event_in_tx(
        &tx,
        EVENT_CARD_ANSWERED,
        &actor,
        &refs,
        &payload,
        input.created_at_ms,
    )?;
    let mut committed_events = vec![StoredEvent {
        seq,
        event_type: EVENT_CARD_ANSWERED.to_string(),
        actor,
        created_at_ms: input.created_at_ms,
        refs: refs.clone(),
        payload,
    }];

    let wake_recipient = match card.author {
        CardAuthor::Mind => Some(WakeRecipient::Mind),
        CardAuthor::Drone => {
            if card.drone_id.is_none() {
                return Err(StoreError::Corrupt);
            }
            Some(WakeRecipient::Drone)
        }
        CardAuthor::Host => None,
    };
    if let Some(recipient) = wake_recipient {
        let wake_id = new_wake_id();
        let wake_payload = WakePayload::CardAnswered(CardAnsweredWakePayload {
            card_id: card.id.clone(),
            revision_id: plan.revision_id.clone(),
            action_id: plan.action_id.clone(),
            resolution_id: resolution_id.clone(),
            answers: plan.answers.clone(),
            result: resolution_result.clone(),
        });
        let wake_payload_json = serde_json::to_string(&wake_payload).map_err(|_| {
            StoreError::InvalidInput("wake payload is not serializable".to_string())
        })?;
        tx.execute(
            "INSERT INTO wakes (id, recipient, kind, payload_json, project_id, task_id, \
             drone_id, card_id, session_id, status, batch_id, created_at, delivered_at, \
             acknowledged_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', NULL, \
             ?10, NULL, NULL)",
            params![
                wake_id,
                wake_recipient_str(recipient),
                wake_kind_str(WakeKind::CardAnswered),
                wake_payload_json,
                refs.project_id,
                refs.task_id,
                refs.drone_id,
                refs.card_id,
                refs.session_id,
                input.created_at_ms,
            ],
        )
        .map_err(constraint_write_error)?;
    }

    if let Some(execution_plan) = &effect_plan {
        match execution_plan {
            CardEffectExecutionPlan::OpenProviderSettings { .. } => {}
            CardEffectExecutionPlan::RetryTurn { .. } => {
                let (cutoff, created_at_ms) = planned_cutoff.as_ref().ok_or(StoreError::Corrupt)?;
                let (_, resolved_event) = transition_turn_cutoff_in_tx(
                    &tx,
                    cutoff,
                    *created_at_ms,
                    TurnCutoffTransition::Resolve,
                    input.created_at_ms,
                )?;
                committed_events.push(resolved_event);
            }
            CardEffectExecutionPlan::UseOtherProvider {
                role, assignment, ..
            } => {
                let (cutoff, created_at_ms) = planned_cutoff.as_ref().ok_or(StoreError::Corrupt)?;
                let role_event =
                    apply_role_override_in_tx(&tx, *role, assignment, input.created_at_ms)?;
                committed_events.push(role_event);
                let (_, resolved_event) = transition_turn_cutoff_in_tx(
                    &tx,
                    cutoff,
                    *created_at_ms,
                    TurnCutoffTransition::Resolve,
                    input.created_at_ms,
                )?;
                committed_events.push(resolved_event);
            }
            CardEffectExecutionPlan::OverrideRole { role, assignment } => {
                // Cutoff-free `use_other_provider`: apply the role override
                // only. No cutoff is planned, resolved, or dismissed, and no
                // Session row changes.
                let role_event =
                    apply_role_override_in_tx(&tx, *role, assignment, input.created_at_ms)?;
                committed_events.push(role_event);
            }
            CardEffectExecutionPlan::StartNewSession { .. } => {
                let prepared = input
                    .host_facts
                    .prepared_new_session
                    .as_ref()
                    .ok_or(StoreError::Corrupt)?;
                let renewal = build_new_session_renewal(prepared).map_err(StoreError::Session)?;
                let (_, _, events) = renew_session_in_tx(&tx, &renewal)?;
                committed_events.extend(events);
            }
        }
    }

    let result = CommandResult::CardAnswered(CardAnswered {
        card_id: card.id.clone(),
        resolution_id: resolution_id.clone(),
    });
    let receipt_json = serde_json::to_string(&result)
        .map_err(|_| StoreError::InvalidInput("command result is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            input.command_id,
            input.payload_hash,
            receipt_json,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;

    tx.commit()?;

    Ok(CardAnswerOutcome {
        result,
        committed_events,
        effect_plan,
        committed: true,
    })
}

fn revise_card_command(
    conn: &mut Connection,
    author: &CardAuthorScope,
    card_id: &str,
    revision_id: &str,
    change: &CardRevisionChange,
    created_at_ms: i64,
) -> Result<CardOutcome, StoreError> {
    let tx = conn.transaction()?;
    let (card, revision, card_event) =
        revise_card_content_in_tx(&tx, author, card_id, revision_id, change, created_at_ms)?;
    let mut committed_events = vec![card_event];
    if let Some((cutoff, cutoff_created_at_ms)) =
        query_turn_cutoff_with_created_at(&tx, "card_id = ?1 AND status = 'open'", &card.id)?
        && !card_actions_reference_cutoff(&card.actions, &cutoff.id)
    {
        let (_, dismissed_event) = transition_turn_cutoff_in_tx(
            &tx,
            &cutoff,
            cutoff_created_at_ms,
            TurnCutoffTransition::Dismiss,
            created_at_ms,
        )?;
        committed_events.push(dismissed_event);
    }
    tx.commit()?;
    Ok(CardOutcome {
        card,
        revision,
        committed_events,
    })
}

fn dismiss_open_cutoff_for_card_in_tx(
    tx: &rusqlite::Transaction<'_>,
    card_id: &str,
    dismissed_at_ms: i64,
) -> Result<Option<StoredEvent>, StoreError> {
    let Some((cutoff, created_at_ms)) =
        query_turn_cutoff_with_created_at(tx, "card_id = ?1 AND status = 'open'", card_id)?
    else {
        return Ok(None);
    };
    let (_, event) = transition_turn_cutoff_in_tx(
        tx,
        &cutoff,
        created_at_ms,
        TurnCutoffTransition::Dismiss,
        dismissed_at_ms,
    )?;
    Ok(Some(event))
}

fn withdraw_card_in_tx(
    tx: &rusqlite::Transaction<'_>,
    author: &CardAuthorScope,
    card_id: &str,
    created_at_ms: i64,
) -> Result<(StoredCard, Vec<StoredEvent>), StoreError> {
    let raw = tx
        .query_row(
            "SELECT id, project_id, task_id, drone_id, session_id, author, title, status, \
             current_revision_id, actions_json, evidence_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at FROM cards WHERE id = ?1",
            params![card_id],
            raw_card_from_row,
        )
        .optional()?;
    let mut card = match raw {
        Some(raw) => raw.into_stored()?,
        None => return Err(StoreError::NotFound),
    };

    plan_card_withdraw(
        CardWithdrawView {
            status: card.status,
            author: card.author,
            task_id: card.task_id.as_deref(),
            drone_id: card.drone_id.as_deref(),
        },
        author,
    )
    .map_err(map_card_author_error)?;

    let refs = card_event_refs(&card);
    let actor = card_event_actor(card.author);
    let updated = tx
        .execute(
            "UPDATE cards SET status = 'withdrawn', withdrawn_at = ?1, updated_at = ?1 \
             WHERE id = ?2 AND status = 'open'",
            params![created_at_ms, card.id],
        )
        .map_err(constraint_write_error)?;
    if updated != 1 {
        return Err(StoreError::CardNotOpen);
    }

    let payload = EventPayload::from_card_withdrawn(&CardWithdrawnPayload {
        card_id: card.id.clone(),
        revision_id: card.current_revision_id.clone(),
        title: card.title.clone(),
        status: CardStatus::Withdrawn,
    });
    let actor_json = serde_json::to_string(&actor)
        .map_err(|_| StoreError::InvalidInput("event actor is not serializable".to_string()))?;
    let payload_json = serde_json::to_string(&payload)
        .map_err(|_| StoreError::InvalidInput("event payload is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO events (type, actor, project_id, task_id, drone_id, card_id, session_id, \
         payload_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            EVENT_CARD_WITHDRAWN,
            actor_json,
            refs.project_id,
            refs.task_id,
            refs.drone_id,
            refs.card_id,
            refs.session_id,
            payload_json,
            created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    let seq_raw = tx.last_insert_rowid();
    let seq = u64::try_from(seq_raw)
        .map_err(|_| StoreError::InvalidInput("invalid event sequence".to_string()))?;

    card.status = CardStatus::Withdrawn;
    card.withdrawn_at_ms = Some(created_at_ms);
    card.updated_at_ms = created_at_ms;
    let mut committed_events = vec![StoredEvent {
        seq,
        event_type: EVENT_CARD_WITHDRAWN.to_string(),
        actor,
        created_at_ms,
        refs,
        payload,
    }];
    if let Some(dismissed_event) = dismiss_open_cutoff_for_card_in_tx(tx, &card.id, created_at_ms)?
    {
        committed_events.push(dismissed_event);
    }
    Ok((card, committed_events))
}

fn withdraw_card_authoring_command(
    conn: &mut Connection,
    author: &CardAuthorScope,
    card_id: &str,
    created_at_ms: i64,
) -> Result<CardWithdrawOutcome, StoreError> {
    let tx = conn.transaction()?;
    let (card, committed_events) = withdraw_card_in_tx(&tx, author, card_id, created_at_ms)?;
    tx.commit()?;
    Ok(CardWithdrawOutcome {
        card,
        committed_events,
    })
}

fn withdraw_card_command(
    conn: &mut Connection,
    input: WithdrawCardInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;

    if let Some(result) = lookup_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(CommandOutcome {
            result,
            committed_events: Vec::new(),
        });
    }

    let (card, committed_events) = withdraw_card_in_tx(
        &tx,
        &CardAuthorScope::Host,
        &input.card_id,
        input.created_at_ms,
    )?;
    let result = CommandResult::CardWithdrawn(CardWithdrawn { card_id: card.id });
    let receipt_json = serde_json::to_string(&result)
        .map_err(|_| StoreError::InvalidInput("command result is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            input.command_id,
            input.payload_hash,
            receipt_json,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    tx.commit()?;

    Ok(CommandOutcome {
        result,
        committed_events,
    })
}

fn reply_card_command(
    conn: &mut Connection,
    input: ReplyCardInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;

    if let Some(result) = lookup_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(CommandOutcome {
            result,
            committed_events: Vec::new(),
        });
    }

    let card = load_card_in_tx(&tx, &input.card_id)?;
    let message_id = new_card_message_id();
    tx.execute(
        "INSERT INTO card_messages (id, card_id, author, body, created_at) \
         VALUES (?1, ?2, 'host', ?3, ?4)",
        params![message_id, card.id, input.body, input.created_at_ms],
    )
    .map_err(constraint_write_error)?;

    let refs = card_event_refs(&card);
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let payload = EventPayload::from_card_replied(&card.id, &message_id, card.status);
    let seq = insert_event_in_tx(
        &tx,
        EVENT_CARD_REPLIED,
        &actor,
        &refs,
        &payload,
        input.created_at_ms,
    )?;

    let wake_recipient = match card.author {
        CardAuthor::Mind => Some(WakeRecipient::Mind),
        CardAuthor::Drone => {
            if card.drone_id.is_none() {
                return Err(StoreError::Corrupt);
            }
            Some(WakeRecipient::Drone)
        }
        CardAuthor::Host => None,
    };
    if let Some(recipient) = wake_recipient {
        let wake_id = new_wake_id();
        let wake_payload = WakePayload::CardReplied(CardRepliedWakePayload {
            card_id: card.id.clone(),
            message_id: message_id.clone(),
            author: CardAuthor::Host,
        });
        let wake_payload_json = serde_json::to_string(&wake_payload).map_err(|_| {
            StoreError::InvalidInput("wake payload is not serializable".to_string())
        })?;
        tx.execute(
            "INSERT INTO wakes (id, recipient, kind, payload_json, project_id, task_id, \
             drone_id, card_id, session_id, status, batch_id, created_at, delivered_at, \
             acknowledged_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', NULL, \
             ?10, NULL, NULL)",
            params![
                wake_id,
                wake_recipient_str(recipient),
                wake_kind_str(WakeKind::CardReplied),
                wake_payload_json,
                refs.project_id.as_deref(),
                refs.task_id.as_deref(),
                refs.drone_id.as_deref(),
                refs.card_id.as_deref(),
                refs.session_id.as_deref(),
                input.created_at_ms,
            ],
        )
        .map_err(constraint_write_error)?;
    }

    let result = CommandResult::CardReplied(CardReplied {
        card_id: card.id.clone(),
        message_id: message_id.clone(),
    });
    let receipt_json = serde_json::to_string(&result)
        .map_err(|_| StoreError::InvalidInput("command result is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            input.command_id,
            input.payload_hash,
            receipt_json,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    tx.commit()?;

    Ok(CommandOutcome {
        result,
        committed_events: vec![StoredEvent {
            seq,
            event_type: EVENT_CARD_REPLIED.to_string(),
            actor,
            created_at_ms: input.created_at_ms,
            refs,
            payload,
        }],
    })
}

fn mark_card_read_command(
    conn: &mut Connection,
    input: MarkCardReadInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;

    if let Some(result) = lookup_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(CommandOutcome {
            result,
            committed_events: Vec::new(),
        });
    }

    let card = load_card_in_tx(&tx, &input.card_id)?;
    let mut committed_events = Vec::new();
    if card.read_at_ms.is_none() {
        let updated = tx
            .execute(
                "UPDATE cards SET read_at = ?1 WHERE id = ?2 AND read_at IS NULL",
                params![input.created_at_ms, card.id],
            )
            .map_err(constraint_write_error)?;
        if updated != 1 {
            return Err(StoreError::Corrupt);
        }
        let refs = card_event_refs(&card);
        let actor = EventActor {
            kind: ActorKind::Host,
        };
        let payload = EventPayload::from_card_read(&card.id, card.status);
        let seq = insert_event_in_tx(
            &tx,
            EVENT_CARD_READ,
            &actor,
            &refs,
            &payload,
            input.created_at_ms,
        )?;
        committed_events.push(StoredEvent {
            seq,
            event_type: EVENT_CARD_READ.to_string(),
            actor,
            created_at_ms: input.created_at_ms,
            refs,
            payload,
        });
    }

    let result = CommandResult::CardRead(CardRead {
        card_id: card.id.clone(),
    });
    let receipt_json = serde_json::to_string(&result)
        .map_err(|_| StoreError::InvalidInput("command result is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            input.command_id,
            input.payload_hash,
            receipt_json,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    tx.commit()?;

    Ok(CommandOutcome {
        result,
        committed_events,
    })
}

fn author_reply_card_command(
    conn: &mut Connection,
    input: AuthorReplyCardInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    let card = load_card_in_tx(&tx, &input.card_id)?;
    plan_card_author_reply(
        CardReplyView {
            author: card.author,
            task_id: card.task_id.as_deref(),
            drone_id: card.drone_id.as_deref(),
        },
        &input.author,
        &input.body,
    )
    .map_err(map_card_author_error)?;

    let message_id = new_card_message_id();
    let message_author = input.author.author();
    tx.execute(
        "INSERT INTO card_messages (id, card_id, author, body, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            message_id,
            card.id,
            card_author_str(message_author),
            input.body,
            input.created_at_ms
        ],
    )
    .map_err(constraint_write_error)?;

    let refs = card_event_refs(&card);
    let actor = card_event_actor(message_author);
    let payload = EventPayload::from_card_replied(&card.id, &message_id, card.status);
    let seq = insert_event_in_tx(
        &tx,
        EVENT_CARD_REPLIED,
        &actor,
        &refs,
        &payload,
        input.created_at_ms,
    )?;
    tx.commit()?;

    let result = CommandResult::CardReplied(CardReplied {
        card_id: card.id,
        message_id,
    });
    Ok(CommandOutcome {
        result,
        committed_events: vec![StoredEvent {
            seq,
            event_type: EVENT_CARD_REPLIED.to_string(),
            actor,
            created_at_ms: input.created_at_ms,
            refs,
            payload,
        }],
    })
}

fn insert_event(conn: &mut Connection, event: NewEvent) -> Result<u64, StoreError> {
    let actor_json = serde_json::to_string(&event.actor)
        .map_err(|_| StoreError::InvalidInput("event actor is not serializable".to_string()))?;
    let payload_json = serde_json::to_string(&event.payload)
        .map_err(|_| StoreError::InvalidInput("event payload is not serializable".to_string()))?;

    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO events (type, actor, project_id, task_id, drone_id, card_id, session_id, \
         repo_id, payload_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            event.event_type,
            actor_json,
            event.refs.project_id,
            event.refs.task_id,
            event.refs.drone_id,
            event.refs.card_id,
            event.refs.session_id,
            event.refs.repo_id,
            payload_json,
            event.created_at_ms,
        ],
    )?;
    let seq = tx.last_insert_rowid();
    tx.commit()?;
    u64::try_from(seq).map_err(|_| StoreError::InvalidInput("invalid event sequence".to_string()))
}

fn upsert_setting(
    conn: &mut Connection,
    key: &str,
    value_json: &str,
    updated_at_ms: i64,
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, \
         updated_at = excluded.updated_at",
        params![key, value_json, updated_at_ms],
    )?;
    tx.commit()?;
    Ok(())
}

fn set_hub_name_command(
    conn: &mut Connection,
    command_id: &str,
    payload_hash: &str,
    hub_name: &str,
    created_at_ms: i64,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT payload_hash, result_json FROM command_receipts WHERE command_id = ?1",
            params![command_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    if let Some((stored_hash, result_json)) = existing {
        if stored_hash != payload_hash {
            return Err(StoreError::Conflict);
        }
        let result: CommandResult = serde_json::from_str(&result_json)
            .map_err(|_| StoreError::InvalidInput("invalid command result JSON".to_string()))?;
        return Ok(CommandOutcome {
            result,
            committed_events: Vec::new(),
        });
    }

    let hub_name_set = HubNameSet {
        hub_name: hub_name.to_string(),
    };
    let result = CommandResult::HubNameSet(hub_name_set.clone());
    let result_json = serde_json::to_string(&result)
        .map_err(|_| StoreError::InvalidInput("command result is not serializable".to_string()))?;
    let setting_json = serde_json::to_string(hub_name)
        .map_err(|_| StoreError::InvalidInput("hub name is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, \
         updated_at = excluded.updated_at",
        params!["hub_name", setting_json, created_at_ms],
    )?;

    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let actor_json = serde_json::to_string(&actor)
        .map_err(|_| StoreError::InvalidInput("event actor is not serializable".to_string()))?;
    let payload = EventPayload::from_hub_name_set(&hub_name_set);
    let payload_json = serde_json::to_string(&payload)
        .map_err(|_| StoreError::InvalidInput("event payload is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO events (type, actor, project_id, task_id, drone_id, card_id, session_id, \
         payload_json, created_at) VALUES (?1, ?2, NULL, NULL, NULL, NULL, NULL, ?3, ?4)",
        params![EVENT_HUB_NAME_SET, actor_json, payload_json, created_at_ms],
    )?;
    let seq_raw = tx.last_insert_rowid();
    let seq = u64::try_from(seq_raw)
        .map_err(|_| StoreError::InvalidInput("invalid event sequence".to_string()))?;

    tx.execute(
        "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![command_id, payload_hash, result_json, created_at_ms],
    )?;
    tx.commit()?;

    Ok(CommandOutcome {
        result,
        committed_events: vec![StoredEvent {
            seq,
            event_type: EVENT_HUB_NAME_SET.to_string(),
            actor,
            created_at_ms,
            refs: EventRefs::default(),
            payload,
        }],
    })
}

fn validate_command_input(
    command_id: &str,
    payload_hash: &str,
    created_at_ms: i64,
) -> Result<(), StoreError> {
    if command_id.is_empty() {
        return Err(StoreError::InvalidInput(
            "command id must not be empty".to_string(),
        ));
    }
    if payload_hash.is_empty() {
        return Err(StoreError::InvalidInput(
            "payload hash must not be empty".to_string(),
        ));
    }
    if created_at_ms < 0 {
        return Err(StoreError::InvalidInput(
            "command timestamp must not be negative".to_string(),
        ));
    }
    Ok(())
}

fn load_sparse_model_roles(
    tx: &rusqlite::Transaction<'_>,
) -> Result<serde_json::Map<String, serde_json::Value>, StoreError> {
    let value_json: Option<String> = tx
        .query_row(
            "SELECT value_json FROM settings WHERE key = 'model_roles'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(value_json) = value_json else {
        return Ok(serde_json::Map::new());
    };
    let value: serde_json::Value = serde_json::from_str(&value_json)
        .map_err(|_| StoreError::InvalidInput("stored model roles are malformed".to_string()))?;
    let object = value.as_object().ok_or_else(|| {
        StoreError::InvalidInput(
            tessik_core::ModelRoleValidationError::MalformedOverrides
                .message()
                .to_string(),
        )
    })?;
    parse_model_role_overrides(Some(&value))
        .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
    Ok(object.clone())
}

fn upsert_sparse_model_roles(
    tx: &rusqlite::Transaction<'_>,
    map: &serde_json::Map<String, serde_json::Value>,
    updated_at_ms: i64,
) -> Result<(), StoreError> {
    let value_json = serde_json::to_string(&serde_json::Value::Object(map.clone()))
        .map_err(|_| StoreError::InvalidInput("model roles are not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, \
         updated_at = excluded.updated_at",
        params!["model_roles", value_json, updated_at_ms],
    )?;
    Ok(())
}

fn replay_command_receipt(
    tx: &rusqlite::Transaction<'_>,
    command_id: &str,
    payload_hash: &str,
) -> Result<Option<CommandOutcome>, StoreError> {
    Ok(
        lookup_command_receipt(tx, command_id, payload_hash)?.map(|result| CommandOutcome {
            result,
            committed_events: Vec::new(),
        }),
    )
}

fn commit_command_with_events(
    tx: rusqlite::Transaction<'_>,
    command_id: &str,
    payload_hash: &str,
    created_at_ms: i64,
    result: CommandResult,
    committed_events: Vec<StoredEvent>,
) -> Result<CommandOutcome, StoreError> {
    let result_json = serde_json::to_string(&result)
        .map_err(|_| StoreError::InvalidInput("command result is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![command_id, payload_hash, result_json, created_at_ms],
    )?;
    tx.commit()?;

    Ok(CommandOutcome {
        result,
        committed_events,
    })
}

fn commit_command_with_optional_event(
    tx: rusqlite::Transaction<'_>,
    command_id: &str,
    payload_hash: &str,
    created_at_ms: i64,
    result: CommandResult,
    event: Option<(&str, EventPayload)>,
) -> Result<CommandOutcome, StoreError> {
    let committed_events = if let Some((event_type, event_payload)) = event {
        let actor = EventActor {
            kind: ActorKind::Host,
        };
        let refs = EventRefs::default();
        let seq = insert_event_in_tx(
            &tx,
            event_type,
            &actor,
            &refs,
            &event_payload,
            created_at_ms,
        )?;
        vec![StoredEvent {
            seq,
            event_type: event_type.to_string(),
            actor,
            created_at_ms,
            refs,
            payload: event_payload,
        }]
    } else {
        Vec::new()
    };
    commit_command_with_events(
        tx,
        command_id,
        payload_hash,
        created_at_ms,
        result,
        committed_events,
    )
}

fn apply_role_override_in_tx(
    tx: &rusqlite::Transaction<'_>,
    role: ModelRole,
    assignment: &RoleAssignment,
    updated_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let mut map = load_sparse_model_roles(tx)?;
    let assignment_value = serde_json::to_value(assignment)
        .map_err(|_| StoreError::InvalidInput("role assignment is not serializable".to_string()))?;
    map.insert(role.as_str().to_string(), assignment_value);
    upsert_sparse_model_roles(tx, &map, updated_at_ms)?;

    let payload = ModelRoleChangedPayload {
        role,
        provider: Some(assignment.provider),
        model_id: Some(assignment.model_id.clone()),
        thinking_level: assignment.thinking_level,
    };
    let event_payload = EventPayload::from_model_role_changed(&payload);
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let refs = EventRefs::default();
    let seq = insert_event_in_tx(
        tx,
        EVENT_MODEL_ROLE_CHANGED,
        &actor,
        &refs,
        &event_payload,
        updated_at_ms,
    )?;
    Ok(StoredEvent {
        seq,
        event_type: EVENT_MODEL_ROLE_CHANGED.to_string(),
        actor,
        created_at_ms: updated_at_ms,
        refs,
        payload: event_payload,
    })
}

fn set_role_override_command(
    conn: &mut Connection,
    input: SetRoleOverrideInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }

    let role_event =
        apply_role_override_in_tx(&tx, input.role, &input.assignment, input.created_at_ms)?;
    let result = CommandResult::RoleOverrideSet(RoleOverrideSet {
        role: input.role,
        assignment: input.assignment.clone(),
    });
    let result_json = serde_json::to_string(&result)
        .map_err(|_| StoreError::InvalidInput("command result is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![
            input.command_id,
            input.payload_hash,
            result_json,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    tx.commit()?;
    Ok(CommandOutcome {
        result,
        committed_events: vec![role_event],
    })
}

fn clear_role_override_command(
    conn: &mut Connection,
    input: ClearRoleOverrideInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }

    let mut map = load_sparse_model_roles(&tx)?;
    let event_payload = if map.remove(input.role.as_str()).is_some() {
        upsert_sparse_model_roles(&tx, &map, input.created_at_ms)?;
        let payload = ModelRoleChangedPayload {
            role: input.role,
            provider: None,
            model_id: None,
            thinking_level: None,
        };
        Some(EventPayload::from_model_role_changed(&payload))
    } else {
        None
    };

    let result = CommandResult::RoleOverrideCleared(RoleOverrideCleared { role: input.role });
    commit_command_with_optional_event(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        event_payload.map(|payload| (EVENT_MODEL_ROLE_CHANGED, payload)),
    )
}

fn validate_provider_key_status_input(input: &ProviderKeyStatusInput) -> Result<(), StoreError> {
    validate_command_input(
        &input.command_id,
        &input.payload_hash,
        input.completed_at_ms,
    )?;
    if provider_key_account(input.provider).is_none() {
        return Err(StoreError::InvalidInput(
            "provider key commands require provider deepseek or zai".to_string(),
        ));
    }
    Ok(())
}

fn validate_auth_rejection_input(input: &AuthRejectionInput) -> Result<(), StoreError> {
    validate_turn_cutoff_reference("cutoff id", &input.cutoff_id)?;
    if input.created_at_ms < 0 {
        return Err(StoreError::InvalidInput(
            "turn cutoff timestamp must not be negative".to_string(),
        ));
    }
    format_timestamp_ms(input.created_at_ms).map_err(|_| {
        StoreError::InvalidInput("turn cutoff timestamp is out of range".to_string())
    })?;
    match &input.card {
        AuthRejectionCardChange::ReviseOpenCard { revision_id, .. } => {
            if revision_id.is_empty() {
                return Err(StoreError::InvalidInput(
                    "card revision id must not be empty".to_string(),
                ));
            }
        }
        AuthRejectionCardChange::AuthorReplacementCard { ids, .. } => {
            if ids.card_id.is_empty() || ids.revision_id.is_empty() {
                return Err(StoreError::InvalidInput(
                    "replacement card ids must not be empty".to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn validate_turn_cutoff_resolved_at(resolved_at_ms: i64) -> Result<(), StoreError> {
    if resolved_at_ms < 0 {
        return Err(StoreError::InvalidInput(
            "turn cutoff resolved timestamp must not be negative".to_string(),
        ));
    }
    format_timestamp_ms(resolved_at_ms).map_err(|_| {
        StoreError::InvalidInput("turn cutoff resolved timestamp is out of range".to_string())
    })?;
    Ok(())
}

fn provider_key_outcome_verification(
    outcome: ProviderKeyStatusOutcome,
) -> Option<ProviderVerification> {
    match outcome {
        ProviderKeyStatusOutcome::Saved { verification }
        | ProviderKeyStatusOutcome::Verified { verification } => Some(verification),
        ProviderKeyStatusOutcome::MissingKey | ProviderKeyStatusOutcome::Removed => None,
    }
}

fn validate_provider_key_recovery_input(
    outcome: ProviderKeyStatusOutcome,
    recovery: &ProviderKeyRecoveryInput,
) -> Result<(), StoreError> {
    match recovery {
        ProviderKeyRecoveryInput::None => Ok(()),
        ProviderKeyRecoveryInput::ResolveCutoffs {
            resolved_at_ms,
            cutoff_ids,
        } => {
            validate_turn_cutoff_resolved_at(*resolved_at_ms)?;
            for cutoff_id in cutoff_ids {
                validate_turn_cutoff_reference("cutoff id", cutoff_id)?;
            }
            if !cutoff_ids.is_empty()
                && provider_key_outcome_verification(outcome)
                    != Some(ProviderVerification::Verified)
            {
                return Err(StoreError::InvalidInput(
                    "verified recovery requires a verified provider key outcome".to_string(),
                ));
            }
            Ok(())
        }
        ProviderKeyRecoveryInput::RejectCutoffs { rejections } => {
            if !rejections.is_empty()
                && provider_key_outcome_verification(outcome)
                    != Some(ProviderVerification::Rejected)
            {
                return Err(StoreError::InvalidInput(
                    "rejected recovery requires a rejected provider key outcome".to_string(),
                ));
            }
            for rejection in rejections {
                validate_auth_rejection_input(rejection)?;
            }
            Ok(())
        }
    }
}

/// Maps a recovery-phase store refusal onto the typed recovery-state conflict:
/// a race against the current cut-off or linked Card state surfaces as
/// [`StoreError::RecoveryConflict`] and never as a receipt payload
/// [`StoreError::Conflict`]. Every other failure passes through unchanged.
fn recovery_store_error(error: StoreError) -> StoreError {
    match error {
        StoreError::Conflict | StoreError::CardNotOpen => StoreError::RecoveryConflict,
        other => other,
    }
}

fn parse_stored_provider_verification(
    entry: &serde_json::Value,
) -> Result<ProviderVerification, StoreError> {
    let malformed = || StoreError::InvalidInput("stored provider status is malformed".to_string());
    let object = entry.as_object().ok_or_else(malformed)?;
    match object.get("verification") {
        None | Some(serde_json::Value::Null) => Ok(ProviderVerification::Unverified),
        Some(serde_json::Value::String(value)) => {
            ProviderVerification::parse(value).ok_or_else(malformed)
        }
        Some(_) => Err(malformed()),
    }
}

fn provider_status_entry(
    verification: ProviderVerification,
    checked_at_ms: Option<i64>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut entry = serde_json::Map::new();
    entry.insert(
        "verification".to_string(),
        serde_json::Value::String(verification.as_str().to_string()),
    );
    if let Some(checked_at_ms) = checked_at_ms {
        entry.insert(
            "checkedAt".to_string(),
            serde_json::Value::Number(checked_at_ms.into()),
        );
    }
    entry
}

fn sanitize_stored_provider_entry(
    entry: &serde_json::Value,
    verification: ProviderVerification,
) -> serde_json::Map<String, serde_json::Value> {
    let checked_at_ms = match entry.get("checkedAt") {
        Some(serde_json::Value::Number(number)) => number.as_i64().filter(|&millis| millis >= 0),
        _ => None,
    };
    provider_status_entry(verification, checked_at_ms)
}

fn load_provider_status_map(
    tx: &rusqlite::Transaction<'_>,
) -> Result<serde_json::Map<String, serde_json::Value>, StoreError> {
    let value_json: Option<String> = tx
        .query_row(
            "SELECT value_json FROM settings WHERE key = ?1",
            params![PROVIDER_STATUS_SETTING_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let Some(value_json) = value_json else {
        return Ok(serde_json::Map::new());
    };
    let value: serde_json::Value = serde_json::from_str(&value_json)
        .map_err(|_| StoreError::InvalidInput("stored provider status is malformed".to_string()))?;
    let object = value.as_object().ok_or_else(|| {
        StoreError::InvalidInput("stored provider status is malformed".to_string())
    })?;
    let mut sanitized = serde_json::Map::new();
    for &(_, account) in &PROVIDER_KEY_ACCOUNTS {
        let Some(entry) = object.get(account) else {
            continue;
        };
        let verification = parse_stored_provider_verification(entry)?;
        sanitized.insert(
            account.to_string(),
            serde_json::Value::Object(sanitize_stored_provider_entry(entry, verification)),
        );
    }
    Ok(sanitized)
}

fn stored_provider_verification(
    tx: &rusqlite::Transaction<'_>,
    account: &str,
) -> Result<ProviderVerification, StoreError> {
    let map = load_provider_status_map(tx)?;
    match map.get(account) {
        None => Ok(ProviderVerification::Unverified),
        Some(entry) => parse_stored_provider_verification(entry),
    }
}

fn upsert_provider_status(
    tx: &rusqlite::Transaction<'_>,
    map: &serde_json::Map<String, serde_json::Value>,
    updated_at_ms: i64,
) -> Result<(), StoreError> {
    let value_json = serde_json::to_string(&serde_json::Value::Object(map.clone()))
        .map_err(|_| StoreError::InvalidInput("provider status is not serializable".to_string()))?;
    tx.execute(
        "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, \
         updated_at = excluded.updated_at",
        params![PROVIDER_STATUS_SETTING_KEY, value_json, updated_at_ms],
    )?;
    Ok(())
}

fn provider_key_status_in_tx(
    tx: &rusqlite::Transaction<'_>,
    input: &ProviderKeyStatusInput,
) -> Result<(CommandResult, Option<StoredEvent>), StoreError> {
    let (status, checked_at_ms, write_status) = match input.outcome {
        ProviderKeyStatusOutcome::Saved { verification } => (
            provider_status_for(input.provider, true, false, verification),
            Some(input.completed_at_ms),
            true,
        ),
        ProviderKeyStatusOutcome::Verified { verification } => (
            provider_status_for(input.provider, true, false, verification),
            Some(input.completed_at_ms),
            true,
        ),
        ProviderKeyStatusOutcome::MissingKey => {
            let account = provider_key_account(input.provider).ok_or_else(|| {
                StoreError::InvalidInput(
                    "provider key commands require provider deepseek or zai".to_string(),
                )
            })?;
            let stored = stored_provider_verification(tx, account)?;
            (
                provider_status_for(input.provider, false, false, stored),
                None,
                false,
            )
        }
        ProviderKeyStatusOutcome::Removed => (
            provider_status_for(
                input.provider,
                false,
                false,
                ProviderVerification::Unverified,
            ),
            None,
            true,
        ),
    };

    let event = if write_status {
        let mut map = load_provider_status_map(tx)?;
        let account = provider_key_account(input.provider).ok_or_else(|| {
            StoreError::InvalidInput(
                "provider key commands require provider deepseek or zai".to_string(),
            )
        })?;
        map.insert(
            account.to_string(),
            serde_json::Value::Object(provider_status_entry(status.verification, checked_at_ms)),
        );
        upsert_provider_status(tx, &map, input.completed_at_ms)?;
        let payload = ProviderStatusChangedPayload {
            provider: status.provider,
            configured: status.configured,
            verification: status.verification,
        };
        let event_payload = EventPayload::from_provider_status_changed(&payload);
        let actor = EventActor {
            kind: ActorKind::Host,
        };
        let refs = EventRefs::default();
        let seq = insert_event_in_tx(
            tx,
            EVENT_PROVIDER_STATUS_CHANGED,
            &actor,
            &refs,
            &event_payload,
            input.completed_at_ms,
        )?;
        Some(StoredEvent {
            seq,
            event_type: EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            actor,
            created_at_ms: input.completed_at_ms,
            refs,
            payload: event_payload,
        })
    } else {
        None
    };
    let result = match input.outcome {
        ProviderKeyStatusOutcome::Saved { .. } => CommandResult::ProviderKeySaved(status.clone()),
        ProviderKeyStatusOutcome::Verified { .. } | ProviderKeyStatusOutcome::MissingKey => {
            CommandResult::ProviderKeyVerified(status.clone())
        }
        ProviderKeyStatusOutcome::Removed => CommandResult::ProviderKeyRemoved(status.clone()),
    };
    Ok((result, event))
}

fn provider_key_status_command(
    conn: &mut Connection,
    input: ProviderKeyStatusInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let (result, event) = provider_key_status_in_tx(&tx, &input)?;
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.completed_at_ms,
        result,
        event.into_iter().collect(),
    )
}

fn provider_key_status_with_recovery_command(
    conn: &mut Connection,
    input: ProviderKeyStatusInput,
    recovery: ProviderKeyRecoveryInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    validate_provider_key_recovery_input(input.outcome, &recovery)?;

    let (result, status_event) = provider_key_status_in_tx(&tx, &input)?;
    let mut committed_events = Vec::new();
    if let Some(event) = status_event {
        committed_events.push(event);
    }
    match recovery {
        ProviderKeyRecoveryInput::None => {}
        ProviderKeyRecoveryInput::ResolveCutoffs {
            resolved_at_ms,
            cutoff_ids,
        } => {
            for cutoff_id in &cutoff_ids {
                let outcome = transition_open_turn_cutoff_in_tx(
                    &tx,
                    cutoff_id,
                    TurnCutoffTransition::Resolve,
                    resolved_at_ms,
                )
                .map_err(recovery_store_error)?;
                committed_events.extend(outcome.committed_events);
            }
        }
        ProviderKeyRecoveryInput::RejectCutoffs { rejections } => {
            for rejection in rejections {
                let event =
                    record_auth_rejection_in_tx(&tx, rejection).map_err(recovery_store_error)?;
                committed_events.push(event);
            }
        }
    }
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.completed_at_ms,
        result,
        committed_events,
    )
}

struct RawSessionRow {
    id: String,
    kind: String,
    drone_id: Option<String>,
    session_dir: String,
    native_session_file: String,
    stamp: String,
    prompt_hash: String,
    tools_hash: String,
    cwd: String,
    status: String,
    created_at_ms: i64,
    updated_at_ms: i64,
    closed_at_ms: Option<i64>,
}

fn raw_session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSessionRow> {
    Ok(RawSessionRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        drone_id: row.get(2)?,
        session_dir: row.get(3)?,
        native_session_file: row.get(4)?,
        stamp: row.get(5)?,
        prompt_hash: row.get(6)?,
        tools_hash: row.get(7)?,
        cwd: row.get(8)?,
        status: row.get(9)?,
        created_at_ms: row.get(10)?,
        updated_at_ms: row.get(11)?,
        closed_at_ms: row.get(12)?,
    })
}

impl RawSessionRow {
    fn into_record(self) -> Result<SessionRecord, StoreError> {
        let kind = parse_session_kind(&self.kind).ok_or(StoreError::Corrupt)?;
        let status = SessionRowStatus::parse(&self.status).ok_or(StoreError::Corrupt)?;
        let record = SessionRecord {
            id: self.id,
            kind,
            drone_id: self.drone_id,
            session_dir: self.session_dir,
            native_session_file: self.native_session_file,
            stamp: self.stamp,
            prompt_hash: self.prompt_hash,
            tools_hash: self.tools_hash,
            cwd: self.cwd,
            status,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            closed_at_ms: self.closed_at_ms,
        };
        validate_session_record(&record).map_err(|_| StoreError::Corrupt)?;
        Ok(record)
    }
}

fn load_session_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
) -> Result<SessionRecord, StoreError> {
    load_session_opt_in_tx(tx, id)?.ok_or(StoreError::NotFound)
}

fn load_session_opt_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
) -> Result<Option<SessionRecord>, StoreError> {
    let raw = tx
        .query_row(
            "SELECT id, kind, drone_id, session_dir, native_session_file, stamp, \
             prompt_hash, tools_hash, cwd, status, created_at, updated_at, closed_at \
             FROM sessions WHERE id = ?1",
            params![id],
            raw_session_from_row,
        )
        .optional()?;
    raw.map(RawSessionRow::into_record).transpose()
}

const MAX_U53: u64 = (1u64 << 53) - 1;

const TURN_CUTOFF_SELECT_COLUMNS: &str = "id, session_id, project_id, task_id, drone_id, kind, \
     stop_reason, error_status, error_id, retryable, failed_message_id, card_id, status, \
     created_at, resolved_at, role, provider";

/// OMP error bitmask stored in `turn_cutoffs.error_id`. The contract exposes
/// the U53 wire integer under the `Sequence` alias.
type ErrorIdU53 = Sequence;

fn prefixed_turn_cutoff_select_columns(alias: &str) -> String {
    format!(
        "{alias}.{}",
        TURN_CUTOFF_SELECT_COLUMNS.replace(", ", &format!(", {alias}."))
    )
}

fn validate_turn_cutoff_reference(label: &str, value: &str) -> Result<(), StoreError> {
    if value.is_empty() {
        return Err(StoreError::InvalidInput(format!(
            "{label} must not be empty"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(StoreError::InvalidInput(format!(
            "{label} must not contain control characters"
        )));
    }
    Ok(())
}

fn validate_optional_turn_cutoff_reference(
    label: &str,
    value: &Option<String>,
) -> Result<(), StoreError> {
    match value {
        Some(value) => validate_turn_cutoff_reference(label, value),
        None => Ok(()),
    }
}

fn validate_open_turn_cutoff_input(input: &OpenTurnCutoffInput) -> Result<(), StoreError> {
    validate_turn_cutoff_reference("session id", &input.session_id)?;
    validate_optional_turn_cutoff_reference("project id", &input.project_id)?;
    validate_optional_turn_cutoff_reference("task id", &input.task_id)?;
    validate_optional_turn_cutoff_reference("drone id", &input.drone_id)?;
    validate_optional_turn_cutoff_reference("failed message id", &input.failed_message_id)?;
    validate_optional_turn_cutoff_reference("card id", &input.card_id)?;
    if let Some(provider) = input.provider
        && !provider.is_chat()
    {
        return Err(StoreError::InvalidInput(
            "turn cutoff provider must be a chat provider".to_string(),
        ));
    }
    if input.created_at_ms < 0 {
        return Err(StoreError::InvalidInput(
            "turn cutoff timestamp must not be negative".to_string(),
        ));
    }
    format_timestamp_ms(input.created_at_ms).map_err(|_| {
        StoreError::InvalidInput("turn cutoff timestamp is out of range".to_string())
    })?;
    if let Some(error_id) = input.error_id
        && error_id > MAX_U53
    {
        return Err(StoreError::InvalidInput(
            "turn cutoff error id exceeds U53 range".to_string(),
        ));
    }
    Ok(())
}

fn validate_stored_turn_cutoff_reference(value: &str) -> Result<(), StoreError> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn validate_stored_optional_turn_cutoff_reference(
    value: &Option<String>,
) -> Result<(), StoreError> {
    match value {
        Some(value) => validate_stored_turn_cutoff_reference(value),
        None => Ok(()),
    }
}

fn error_id_from_u64(value: u64) -> Result<ErrorIdU53, StoreError> {
    ErrorIdU53::try_from(value)
        .map_err(|_| StoreError::InvalidInput("turn cutoff error id exceeds U53 range".to_string()))
}

fn stored_error_id_from_db(value: i64) -> Result<ErrorIdU53, StoreError> {
    let value = u64::try_from(value).map_err(|_| StoreError::Corrupt)?;
    ErrorIdU53::try_from(value).map_err(|_| StoreError::Corrupt)
}

struct RawTurnCutoffRow {
    id: String,
    session_id: String,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    kind: String,
    stop_reason: String,
    error_status: Option<i64>,
    error_id: Option<i64>,
    retryable: Option<i64>,
    failed_message_id: Option<String>,
    card_id: Option<String>,
    status: String,
    created_at_ms: i64,
    resolved_at_ms: Option<i64>,
    role: Option<String>,
    provider: Option<String>,
}

impl RawTurnCutoffRow {
    fn from_row_after_id(
        row: &rusqlite::Row<'_>,
        id: String,
        offset: usize,
    ) -> rusqlite::Result<Self> {
        Ok(Self {
            id,
            session_id: row.get(offset)?,
            project_id: row.get(offset + 1)?,
            task_id: row.get(offset + 2)?,
            drone_id: row.get(offset + 3)?,
            kind: row.get(offset + 4)?,
            stop_reason: row.get(offset + 5)?,
            error_status: row.get(offset + 6)?,
            error_id: row.get(offset + 7)?,
            retryable: row.get(offset + 8)?,
            failed_message_id: row.get(offset + 9)?,
            card_id: row.get(offset + 10)?,
            status: row.get(offset + 11)?,
            created_at_ms: row.get(offset + 12)?,
            resolved_at_ms: row.get(offset + 13)?,
            role: row.get(offset + 14)?,
            provider: row.get(offset + 15)?,
        })
    }

    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let id = row.get(0)?;
        Self::from_row_after_id(row, id, 1)
    }

    fn into_turn_cutoff(self) -> Result<TurnCutoff, StoreError> {
        validate_stored_turn_cutoff_reference(&self.id)?;
        validate_stored_turn_cutoff_reference(&self.session_id)?;
        validate_stored_optional_turn_cutoff_reference(&self.project_id)?;
        validate_stored_optional_turn_cutoff_reference(&self.task_id)?;
        validate_stored_optional_turn_cutoff_reference(&self.drone_id)?;
        validate_stored_optional_turn_cutoff_reference(&self.failed_message_id)?;
        validate_stored_optional_turn_cutoff_reference(&self.card_id)?;
        let kind = CutoffKind::parse(&self.kind).ok_or(StoreError::Corrupt)?;
        let status = TurnCutoffStatus::parse(&self.status).ok_or(StoreError::Corrupt)?;
        let error_status = self
            .error_status
            .map(|value| u16::try_from(value).map_err(|_| StoreError::Corrupt))
            .transpose()?;
        let error_id = self.error_id.map(stored_error_id_from_db).transpose()?;
        let retryable = self
            .retryable
            .map(|value| match value {
                0 => Ok(false),
                1 => Ok(true),
                _ => Err(StoreError::Corrupt),
            })
            .transpose()?;
        if self.created_at_ms < 0 {
            return Err(StoreError::Corrupt);
        }
        match (status, self.resolved_at_ms) {
            (TurnCutoffStatus::Open, None) => {}
            (TurnCutoffStatus::Open, Some(_)) => return Err(StoreError::Corrupt),
            (TurnCutoffStatus::Resolved | TurnCutoffStatus::Dismissed, Some(resolved_at_ms))
                if resolved_at_ms >= self.created_at_ms => {}
            (TurnCutoffStatus::Resolved | TurnCutoffStatus::Dismissed, _) => {
                return Err(StoreError::Corrupt);
            }
        }
        let created_at = format_timestamp_ms(self.created_at_ms)?;
        let resolved_at = self.resolved_at_ms.map(format_timestamp_ms).transpose()?;
        Ok(TurnCutoff {
            id: self.id,
            session_id: self.session_id,
            project_id: self.project_id,
            task_id: self.task_id,
            drone_id: self.drone_id,
            kind,
            stop_reason: self.stop_reason,
            error_status,
            error_id,
            retryable,
            failed_message_id: self.failed_message_id,
            card_id: self.card_id,
            status,
            created_at,
            resolved_at,
        })
    }

    /// Parses the persisted store-only role context. Unknown values are
    /// corruption because the schema CHECK bounds written values.
    fn stored_role(&self) -> Result<Option<ModelRole>, StoreError> {
        match self.role.as_deref() {
            Some(value) => ModelRole::parse(value).ok_or(StoreError::Corrupt).map(Some),
            None => Ok(None),
        }
    }

    /// Parses the persisted store-only provider context. Cut-offs belong to
    /// chat Sessions, so unknown values and non-chat providers are corruption;
    /// the schema CHECK bounds written values to the chat vocabularies.
    fn stored_provider(&self) -> Result<Option<Provider>, StoreError> {
        match self.provider.as_deref() {
            Some(value) => {
                let provider = Provider::parse(value).ok_or(StoreError::Corrupt)?;
                if !provider.is_chat() {
                    return Err(StoreError::Corrupt);
                }
                Ok(Some(provider))
            }
            None => Ok(None),
        }
    }
}

struct RawSessionCutoffJoinRow {
    session_id: String,
    session_kind: String,
    cutoff: Option<RawTurnCutoffRow>,
}

fn raw_session_cutoff_join_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<RawSessionCutoffJoinRow> {
    let session_id = row.get(0)?;
    let session_kind = row.get(1)?;
    let cutoff_id: Option<String> = row.get(2)?;
    let cutoff = cutoff_id
        .map(|id| RawTurnCutoffRow::from_row_after_id(row, id, 3))
        .transpose()?;
    Ok(RawSessionCutoffJoinRow {
        session_id,
        session_kind,
        cutoff,
    })
}

fn query_turn_cutoff_row(
    conn: &Connection,
    filter: &str,
    param: &str,
) -> Result<Option<RawTurnCutoffRow>, StoreError> {
    let sql = format!("SELECT {TURN_CUTOFF_SELECT_COLUMNS} FROM turn_cutoffs WHERE {filter}");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt
        .query_row(params![param], RawTurnCutoffRow::from_row)
        .optional()?)
}

fn query_turn_cutoff(
    conn: &Connection,
    filter: &str,
    param: &str,
) -> Result<Option<TurnCutoff>, StoreError> {
    query_turn_cutoff_row(conn, filter, param)?
        .map(RawTurnCutoffRow::into_turn_cutoff)
        .transpose()
}

fn query_turn_cutoff_with_created_at(
    conn: &Connection,
    filter: &str,
    param: &str,
) -> Result<Option<(TurnCutoff, i64)>, StoreError> {
    let Some(raw) = query_turn_cutoff_row(conn, filter, param)? else {
        return Ok(None);
    };
    let created_at_ms = raw.created_at_ms;
    let cutoff = raw.into_turn_cutoff()?;
    Ok(Some((cutoff, created_at_ms)))
}

fn query_open_turn_cutoffs(conn: &Connection) -> Result<Vec<OpenTurnCutoff>, StoreError> {
    let sql = format!(
        "SELECT {TURN_CUTOFF_SELECT_COLUMNS} FROM turn_cutoffs \
         WHERE status = 'open' ORDER BY created_at ASC, id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], RawTurnCutoffRow::from_row)?;
    let mut open_cutoffs = Vec::new();
    for row in rows {
        let raw = row?;
        let role = raw.stored_role()?;
        let provider = raw.stored_provider()?;
        let cutoff = raw.into_turn_cutoff()?;
        if cutoff.status != TurnCutoffStatus::Open {
            return Err(StoreError::Corrupt);
        }
        open_cutoffs.push(OpenTurnCutoff {
            cutoff,
            role,
            provider,
        });
    }
    Ok(open_cutoffs)
}

fn query_session_snapshots(conn: &Connection) -> Result<Vec<SessionSnapshot>, StoreError> {
    let sql = format!(
        "SELECT s.id, s.kind, {} \
         FROM sessions s \
         LEFT JOIN turn_cutoffs c ON c.session_id = s.id AND c.status = 'open' \
         ORDER BY s.created_at ASC, s.id ASC",
        prefixed_turn_cutoff_select_columns("c")
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], raw_session_cutoff_join_from_row)?;
    let mut sessions = Vec::new();
    for row in rows {
        let row = row?;
        let kind = parse_session_kind(&row.session_kind).ok_or(StoreError::Corrupt)?;
        let open_cutoff = match row.cutoff {
            Some(raw) => {
                let cutoff = raw.into_turn_cutoff()?;
                if cutoff.status != TurnCutoffStatus::Open || cutoff.session_id != row.session_id {
                    return Err(StoreError::Corrupt);
                }
                Some(cutoff)
            }
            None => None,
        };
        sessions.push(SessionSnapshot {
            id: row.session_id,
            kind,
            paused: open_cutoff.is_some(),
            open_cutoff,
        });
    }
    Ok(sessions)
}

fn insert_open_turn_cutoff_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    input: &OpenTurnCutoffInput,
) -> Result<(TurnCutoff, StoredEvent), StoreError> {
    let created_at = format_timestamp_ms(input.created_at_ms)?;
    let error_id = input.error_id.map(error_id_from_u64).transpose()?;
    let error_id_db = error_id
        .map(|value| {
            i64::try_from(u64::from(value)).map_err(|_| {
                StoreError::InvalidInput("turn cutoff error id exceeds U53 range".to_string())
            })
        })
        .transpose()?;
    let retryable_db = input.retryable.map(i64::from);
    tx.execute(
        "INSERT INTO turn_cutoffs (id, session_id, project_id, task_id, drone_id, kind, \
         stop_reason, error_status, error_id, retryable, failed_message_id, card_id, status, \
         created_at, resolved_at, role, provider) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'open', ?13, NULL, ?14, ?15)",
        params![
            id,
            input.session_id,
            input.project_id,
            input.task_id,
            input.drone_id,
            input.kind.as_str(),
            input.stop_reason,
            input.error_status,
            error_id_db,
            retryable_db,
            input.failed_message_id,
            input.card_id,
            input.created_at_ms,
            input.role.map(ModelRole::as_str),
            input.provider.map(Provider::as_str),
        ],
    )
    .map_err(constraint_write_error)?;
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let refs = EventRefs {
        project_id: input.project_id.clone(),
        task_id: input.task_id.clone(),
        drone_id: input.drone_id.clone(),
        card_id: input.card_id.clone(),
        session_id: Some(input.session_id.clone()),
        repo_id: None,
    };
    let opened = TurnCutoffOpenedPayload {
        cutoff_id: id.to_string(),
        session_id: input.session_id.clone(),
        kind: input.kind,
        status: TurnCutoffStatus::Open,
        stop_reason: input.stop_reason.clone(),
        error_status: input.error_status,
        error_id,
        retryable: input.retryable,
        failed_message_id: input.failed_message_id.clone(),
        card_id: input.card_id.clone(),
    };
    let payload = EventPayload::from_turn_cutoff_opened(&opened);
    let seq = insert_event_in_tx(
        tx,
        EVENT_TURN_CUTOFF_OPENED,
        &actor,
        &refs,
        &payload,
        input.created_at_ms,
    )?;
    let cutoff = TurnCutoff {
        id: id.to_string(),
        session_id: input.session_id.clone(),
        project_id: input.project_id.clone(),
        task_id: input.task_id.clone(),
        drone_id: input.drone_id.clone(),
        kind: input.kind,
        stop_reason: input.stop_reason.clone(),
        error_status: input.error_status,
        error_id,
        retryable: input.retryable,
        failed_message_id: input.failed_message_id.clone(),
        card_id: input.card_id.clone(),
        status: TurnCutoffStatus::Open,
        created_at,
        resolved_at: None,
    };
    let event = StoredEvent {
        seq,
        event_type: EVENT_TURN_CUTOFF_OPENED.to_string(),
        actor,
        created_at_ms: input.created_at_ms,
        refs,
        payload,
    };
    Ok((cutoff, event))
}

fn open_turn_cutoff_command(
    conn: &mut Connection,
    input: OpenTurnCutoffInput,
) -> Result<TurnCutoffOutcome, StoreError> {
    let tx = conn.transaction()?;
    let id = new_turn_cutoff_id();
    let (cutoff, event) = insert_open_turn_cutoff_in_tx(&tx, &id, &input)?;
    tx.commit()?;
    Ok(TurnCutoffOutcome {
        cutoff,
        committed_events: vec![event],
    })
}

fn open_turn_cutoff_with_card_command(
    conn: &mut Connection,
    cutoff_id: String,
    mut input: OpenTurnCutoffInput,
    emitted: EmittedCard,
) -> Result<TurnCutoffOutcome, StoreError> {
    let card_id = emitted.card.id.clone();
    input.card_id = Some(card_id);
    let tx = conn.transaction()?;
    let (_card, _revision, card_event) = insert_emitted_card_in_tx(&tx, emitted)?;
    let (cutoff, opened_event) = insert_open_turn_cutoff_in_tx(&tx, &cutoff_id, &input)?;
    tx.commit()?;
    Ok(TurnCutoffOutcome {
        cutoff,
        committed_events: vec![card_event, opened_event],
    })
}

fn attach_card_to_turn_cutoff_command(
    conn: &mut Connection,
    cutoff_id: String,
    emitted: EmittedCard,
) -> Result<TurnCutoffOutcome, StoreError> {
    let tx = conn.transaction()?;
    let raw = query_turn_cutoff_row(&tx, "id = ?1", &cutoff_id)?.ok_or(StoreError::NotFound)?;
    let mut current = raw.into_turn_cutoff()?;
    if current.status != TurnCutoffStatus::Open || current.card_id.is_some() {
        return Err(StoreError::Conflict);
    }
    let (card, _revision, card_event) = insert_emitted_card_in_tx(&tx, emitted)?;
    let updated = tx
        .execute(
            "UPDATE turn_cutoffs SET card_id = ?2 \
             WHERE id = ?1 AND status = 'open' AND card_id IS NULL",
            params![cutoff_id, card.id],
        )
        .map_err(constraint_write_error)?;
    if updated != 1 {
        return Err(StoreError::Conflict);
    }
    current.card_id = Some(card.id);
    tx.commit()?;
    Ok(TurnCutoffOutcome {
        cutoff: current,
        committed_events: vec![card_event],
    })
}

fn transition_turn_cutoff_in_tx(
    tx: &rusqlite::Transaction<'_>,
    current: &TurnCutoff,
    created_at_ms: i64,
    transition: TurnCutoffTransition,
    resolved_at_ms: i64,
) -> Result<(TurnCutoff, StoredEvent), StoreError> {
    if current.status != TurnCutoffStatus::Open {
        return Err(StoreError::Conflict);
    }
    if resolved_at_ms < created_at_ms {
        return Err(StoreError::InvalidInput(
            "turn cutoff resolved timestamp precedes creation".to_string(),
        ));
    }
    let resolved_at = format_timestamp_ms(resolved_at_ms)?;
    let TurnCutoffTransitionDetails {
        target_status,
        event_type,
        payload,
    } = transition.details(&current.id, current);
    let updated = tx
        .execute(
            "UPDATE turn_cutoffs SET status = ?2, resolved_at = ?3 \
             WHERE id = ?1 AND status = 'open'",
            params![current.id, target_status.as_str(), resolved_at_ms],
        )
        .map_err(constraint_write_error)?;
    if updated != 1 {
        return Err(StoreError::Conflict);
    }
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let refs = EventRefs {
        project_id: current.project_id.clone(),
        task_id: current.task_id.clone(),
        drone_id: current.drone_id.clone(),
        card_id: current.card_id.clone(),
        session_id: Some(current.session_id.clone()),
        repo_id: None,
    };
    let seq = insert_event_in_tx(tx, event_type, &actor, &refs, &payload, resolved_at_ms)?;
    let cutoff = TurnCutoff {
        status: target_status,
        resolved_at: Some(resolved_at),
        ..current.clone()
    };
    let event = StoredEvent {
        seq,
        event_type: event_type.to_string(),
        actor,
        created_at_ms: resolved_at_ms,
        refs,
        payload,
    };
    Ok((cutoff, event))
}

fn transition_open_turn_cutoff_in_tx(
    tx: &rusqlite::Transaction<'_>,
    cutoff_id: &str,
    transition: TurnCutoffTransition,
    resolved_at_ms: i64,
) -> Result<TurnCutoffOutcome, StoreError> {
    let raw = query_turn_cutoff_row(tx, "id = ?1", cutoff_id)?.ok_or(StoreError::NotFound)?;
    let created_at_ms = raw.created_at_ms;
    let current = raw.into_turn_cutoff()?;
    let (cutoff, event) =
        transition_turn_cutoff_in_tx(tx, &current, created_at_ms, transition, resolved_at_ms)?;
    Ok(TurnCutoffOutcome {
        cutoff,
        committed_events: vec![event],
    })
}

fn transition_turn_cutoff_command(
    conn: &mut Connection,
    cutoff_id: &str,
    transition: TurnCutoffTransition,
    resolved_at_ms: i64,
) -> Result<TurnCutoffOutcome, StoreError> {
    let tx = conn.transaction()?;
    let outcome = transition_open_turn_cutoff_in_tx(&tx, cutoff_id, transition, resolved_at_ms)?;
    tx.commit()?;
    Ok(outcome)
}

fn validate_record_usage_input(input: &RecordUsageInput) -> Result<(), StoreError> {
    validate_usage_record_input(input)
        .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
    format_timestamp_ms(input.created_at_ms)
        .map_err(|_| StoreError::InvalidInput("usage timestamp is out of range".to_string()))?;
    Ok(())
}

/// Records one idempotent usage ledger row inside the writer transaction.
///
/// A duplicate message-end observation for an existing `(session_id,
/// message_id)` returns the stored row and commits nothing. Reserved Sub-Mind
/// rows keep both references NULL and are never deduplicated; each call
/// records one row. A fresh observation inserts the row and its compact
/// `usage_recorded` event together, so a failed event insert rolls the row
/// back with the transaction.
fn record_usage_in_tx(
    tx: &rusqlite::Transaction<'_>,
    input: RecordUsageInput,
) -> Result<UsageRecordOutcome, StoreError> {
    if let (Some(session_id), Some(message_id)) =
        (input.session_id.as_deref(), input.message_id.as_deref())
        && let Some(existing) = query_usage_record_by_message(tx, session_id, message_id)?
    {
        return Ok(UsageRecordOutcome {
            usage: existing,
            committed_events: Vec::new(),
            committed: false,
        });
    }
    let id = new_usage_record_id();
    insert_usage_record_in_tx(tx, &id, &input)?;
    let usage = query_usage_record_by_id(tx, &id)?.ok_or(StoreError::Corrupt)?;
    let event = insert_usage_recorded_event_in_tx(tx, &id, &input)?;
    Ok(UsageRecordOutcome {
        usage,
        committed_events: vec![event],
        committed: true,
    })
}

fn record_usage_command(
    conn: &mut Connection,
    input: RecordUsageInput,
) -> Result<UsageRecordOutcome, StoreError> {
    let tx = conn.transaction()?;
    let outcome = record_usage_in_tx(&tx, input)?;
    tx.commit()?;
    Ok(outcome)
}

const USAGE_SELECT_COLUMNS: &str = "id, session_id, message_id, project_id, task_id, drone_id, \
     role, purpose, provider, model_id, input_tokens, output_tokens, cache_read_tokens, \
     cache_write_tokens, total_tokens, reasoning_tokens, context_tokens, cost_input_usd, \
     cost_output_usd, cost_cache_read_usd, cost_cache_write_usd, cost_total_usd, created_at";

struct RawUsageRow {
    id: String,
    session_id: Option<String>,
    message_id: Option<String>,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    role: String,
    purpose: Option<String>,
    provider: String,
    model_id: String,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    total_tokens: i64,
    reasoning_tokens: Option<i64>,
    context_tokens: Option<i64>,
    cost_input_usd: Option<f64>,
    cost_output_usd: Option<f64>,
    cost_cache_read_usd: Option<f64>,
    cost_cache_write_usd: Option<f64>,
    cost_total_usd: Option<f64>,
    created_at_ms: i64,
}

impl RawUsageRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            session_id: row.get(1)?,
            message_id: row.get(2)?,
            project_id: row.get(3)?,
            task_id: row.get(4)?,
            drone_id: row.get(5)?,
            role: row.get(6)?,
            purpose: row.get(7)?,
            provider: row.get(8)?,
            model_id: row.get(9)?,
            input_tokens: row.get(10)?,
            output_tokens: row.get(11)?,
            cache_read_tokens: row.get(12)?,
            cache_write_tokens: row.get(13)?,
            total_tokens: row.get(14)?,
            reasoning_tokens: row.get(15)?,
            context_tokens: row.get(16)?,
            cost_input_usd: row.get(17)?,
            cost_output_usd: row.get(18)?,
            cost_cache_read_usd: row.get(19)?,
            cost_cache_write_usd: row.get(20)?,
            cost_total_usd: row.get(21)?,
            created_at_ms: row.get(22)?,
        })
    }

    /// Parses the stored row into a typed [`UsageRecord`]. Unknown roles,
    /// providers, negative counts, and half-set Session/message pairs are
    /// corruption because the schema CHECK constraints bound written values.
    fn into_usage_record(self) -> Result<UsageRecord, StoreError> {
        validate_stored_usage_reference(&self.id)?;
        validate_stored_optional_usage_reference(&self.session_id)?;
        validate_stored_optional_usage_reference(&self.message_id)?;
        validate_stored_optional_usage_reference(&self.project_id)?;
        validate_stored_optional_usage_reference(&self.task_id)?;
        validate_stored_optional_usage_reference(&self.drone_id)?;
        validate_stored_optional_usage_reference(&self.purpose)?;
        if (self.session_id.is_none()) != (self.message_id.is_none()) {
            return Err(StoreError::Corrupt);
        }
        let role = ModelRole::parse(&self.role).ok_or(StoreError::Corrupt)?;
        let provider = Provider::parse(&self.provider).ok_or(StoreError::Corrupt)?;
        validate_stored_usage_reference(&self.model_id)?;
        let input_tokens = u64::try_from(self.input_tokens).map_err(|_| StoreError::Corrupt)?;
        let output_tokens = u64::try_from(self.output_tokens).map_err(|_| StoreError::Corrupt)?;
        let cache_read_tokens =
            u64::try_from(self.cache_read_tokens).map_err(|_| StoreError::Corrupt)?;
        let cache_write_tokens =
            u64::try_from(self.cache_write_tokens).map_err(|_| StoreError::Corrupt)?;
        let total_tokens = u64::try_from(self.total_tokens).map_err(|_| StoreError::Corrupt)?;
        let reasoning_tokens = self
            .reasoning_tokens
            .map(u64::try_from)
            .transpose()
            .map_err(|_| StoreError::Corrupt)?;
        let context_tokens = self
            .context_tokens
            .map(u64::try_from)
            .transpose()
            .map_err(|_| StoreError::Corrupt)?;
        if self.created_at_ms < 0 {
            return Err(StoreError::Corrupt);
        }
        Ok(UsageRecord {
            id: self.id,
            session_id: self.session_id,
            message_id: self.message_id,
            project_id: self.project_id,
            task_id: self.task_id,
            drone_id: self.drone_id,
            role,
            purpose: self.purpose,
            provider,
            model_id: self.model_id,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            total_tokens,
            reasoning_tokens,
            context_tokens,
            cost_input_usd: self.cost_input_usd,
            cost_output_usd: self.cost_output_usd,
            cost_cache_read_usd: self.cost_cache_read_usd,
            cost_cache_write_usd: self.cost_cache_write_usd,
            cost_total_usd: self.cost_total_usd,
            created_at_ms: self.created_at_ms,
        })
    }
}

/// A stored usage reference must satisfy the domain reference rule in
/// tessik-core; any refusal means the stored bytes drifted from both the
/// schema CHECK constraints and the typed write boundary, so it maps to corruption.
fn validate_stored_usage_reference(value: &str) -> Result<(), StoreError> {
    validate_usage_reference(value).map_err(|_| StoreError::Corrupt)
}

fn validate_stored_optional_usage_reference(value: &Option<String>) -> Result<(), StoreError> {
    match value {
        Some(value) => validate_stored_usage_reference(value),
        None => Ok(()),
    }
}

fn query_usage_record_by_message(
    conn: &Connection,
    session_id: &str,
    message_id: &str,
) -> Result<Option<UsageRecord>, StoreError> {
    let sql = format!(
        "SELECT {USAGE_SELECT_COLUMNS} FROM usage_events WHERE session_id = ?1 AND message_id = ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query_map(params![session_id, message_id], RawUsageRow::from_row)?;
    match rows.next() {
        Some(row) => Ok(Some(row?.into_usage_record()?)),
        None => Ok(None),
    }
}

fn query_usage_record_by_id(
    conn: &Connection,
    id: &str,
) -> Result<Option<UsageRecord>, StoreError> {
    let sql = format!("SELECT {USAGE_SELECT_COLUMNS} FROM usage_events WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query_map(params![id], RawUsageRow::from_row)?;
    match rows.next() {
        Some(row) => Ok(Some(row?.into_usage_record()?)),
        None => Ok(None),
    }
}

fn usage_token_db(tokens: u64) -> Result<i64, StoreError> {
    i64::try_from(tokens).map_err(|_| {
        StoreError::InvalidInput("usage token count exceeds storage range".to_string())
    })
}

fn insert_usage_record_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    input: &RecordUsageInput,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO usage_events (id, session_id, message_id, project_id, task_id, drone_id, \
         role, purpose, provider, model_id, input_tokens, output_tokens, cache_read_tokens, \
         cache_write_tokens, total_tokens, reasoning_tokens, context_tokens, cost_input_usd, \
         cost_output_usd, cost_cache_read_usd, cost_cache_write_usd, cost_total_usd, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
         ?18, ?19, ?20, ?21, ?22, ?23)",
        params![
            id,
            input.session_id,
            input.message_id,
            input.project_id,
            input.task_id,
            input.drone_id,
            input.role.as_str(),
            input.purpose,
            input.provider.as_str(),
            input.model_id,
            usage_token_db(input.usage.input_tokens.into())?,
            usage_token_db(input.usage.output_tokens.into())?,
            usage_token_db(input.usage.cache_read_tokens.into())?,
            usage_token_db(input.usage.cache_write_tokens.into())?,
            usage_token_db(input.usage.total_tokens.into())?,
            input
                .usage
                .reasoning_tokens
                .map(|tokens| usage_token_db(tokens.into()))
                .transpose()?,
            input
                .usage
                .context_tokens
                .map(|tokens| usage_token_db(tokens.into()))
                .transpose()?,
            input.usage.cost_input_usd,
            input.usage.cost_output_usd,
            input.usage.cost_cache_read_usd,
            input.usage.cost_cache_write_usd,
            input.usage.cost_total_usd,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    Ok(())
}

fn insert_usage_recorded_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    input: &RecordUsageInput,
) -> Result<StoredEvent, StoreError> {
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let refs = EventRefs {
        project_id: input.project_id.clone(),
        task_id: input.task_id.clone(),
        drone_id: input.drone_id.clone(),
        card_id: None,
        session_id: input.session_id.clone(),
        repo_id: None,
    };
    let payload = EventPayload::from_usage_recorded(&UsageRecordedPayload {
        usage_id: id.to_string(),
        role: input.role,
        provider: input.provider,
        model_id: input.model_id.clone(),
        message_id: input.message_id.clone(),
        purpose: input.purpose.clone(),
        input_tokens: input.usage.input_tokens,
        output_tokens: input.usage.output_tokens,
        cache_read_tokens: input.usage.cache_read_tokens,
        cache_write_tokens: input.usage.cache_write_tokens,
        total_tokens: input.usage.total_tokens,
        reasoning_tokens: input.usage.reasoning_tokens,
        context_tokens: input.usage.context_tokens,
        cost_input_usd: input.usage.cost_input_usd,
        cost_output_usd: input.usage.cost_output_usd,
        cost_cache_read_usd: input.usage.cost_cache_read_usd,
        cost_cache_write_usd: input.usage.cost_cache_write_usd,
        cost_total_usd: input.usage.cost_total_usd,
    });
    let seq = insert_event_in_tx(
        tx,
        EVENT_USAGE_RECORDED,
        &actor,
        &refs,
        &payload,
        input.created_at_ms,
    )?;
    Ok(StoredEvent {
        seq,
        event_type: EVENT_USAGE_RECORDED.to_string(),
        actor,
        created_at_ms: input.created_at_ms,
        refs,
        payload,
    })
}

/// Record one provider key verification rejection against an open auth cut-off
/// in a single writer transaction (ADR 0005): flip the cut-off kind to
/// `auth_rejected` and ensure the linked recovery Card carries the caller-supplied
/// wording. While the linked Card is still open, revise it in place and commit
/// `card_revised`; once it is terminal (answered or withdrawn), author a replacement
/// host Card, relink the cut-off to it, and commit `card_created`. The actual
/// linked-Card status selects the path inside the transaction; a change that
/// disagrees with reality is refused with no write. Only the one Card event is
/// emitted; the silent kind flip adds no cut-off event.
fn record_auth_rejection_in_tx(
    tx: &rusqlite::Transaction<'_>,
    input: AuthRejectionInput,
) -> Result<StoredEvent, StoreError> {
    // The cut-off must exist, still be open, and be an auth cut-off.
    let raw =
        query_turn_cutoff_row(tx, "id = ?1", &input.cutoff_id)?.ok_or(StoreError::NotFound)?;
    let current = raw.into_turn_cutoff()?;
    if current.status != TurnCutoffStatus::Open {
        return Err(StoreError::Conflict);
    }
    if !matches!(
        current.kind,
        CutoffKind::AuthMissing | CutoffKind::AuthRejected
    ) {
        return Err(StoreError::InvalidInput(
            "turn cutoff kind is not an auth cut-off".to_string(),
        ));
    }

    // Recovery rewords the linked Card or replaces it, so a resolvable linked
    // Card must exist.
    let linked_card_id = current.card_id.as_deref().ok_or(StoreError::NotFound)?;
    let linked_card = load_card_in_tx(tx, linked_card_id)?;
    let linked_card_is_open = linked_card.status == CardStatus::Open;

    // The actual linked-Card status selects the update; refuse mismatches so a
    // repeated rejection never emits a duplicate Card over an open one.
    let (card, _revision, card_event) = match &input.card {
        AuthRejectionCardChange::ReviseOpenCard {
            revision_id,
            change,
        } => {
            if !linked_card_is_open {
                return Err(StoreError::CardNotOpen);
            }
            revise_card_content_in_tx(
                tx,
                &CardAuthorScope::Host,
                linked_card.id.as_str(),
                revision_id.as_str(),
                change,
                input.created_at_ms,
            )?
        }
        AuthRejectionCardChange::AuthorReplacementCard { authoring, ids } => {
            if linked_card_is_open {
                return Err(StoreError::Conflict);
            }
            let emitted = core_emit_card(
                &CardAuthorScope::Host,
                authoring,
                ids.clone(),
                input.created_at_ms,
            )
            .map_err(|error| StoreError::InvalidInput(error.message().to_string()))?;
            insert_emitted_card_in_tx(tx, emitted)?
        }
    };

    // Flip the kind silently and relink onto the replacement Card when one was
    // authored. The open-status guard keeps the write race-safe.
    let mut updated = current.clone();
    updated.kind = CutoffKind::AuthRejected;
    if matches!(
        input.card,
        AuthRejectionCardChange::AuthorReplacementCard { .. }
    ) {
        updated.card_id = Some(card.id.clone());
    }
    let updated_rows = tx
        .execute(
            "UPDATE turn_cutoffs SET kind = ?2, card_id = ?3 \
             WHERE id = ?1 AND status = 'open'",
            params![
                input.cutoff_id,
                CutoffKind::AuthRejected.as_str(),
                updated.card_id
            ],
        )
        .map_err(constraint_write_error)?;
    if updated_rows != 1 {
        return Err(StoreError::Conflict);
    }

    Ok(card_event)
}

/// Revise an open Card's content in place inside one transaction: append the
/// immutable revision row, update the Card's current title, actions, and
/// evidence, and insert the compact `card_revised` event. Shared by
/// [`revise_card_command`], which dismisses a superseded open cut-off, and auth
/// rejection recovery, which keeps the cut-off open. Returns the updated Card,
/// its new revision, and the committed event.
fn revise_card_content_in_tx(
    tx: &rusqlite::Transaction<'_>,
    author: &CardAuthorScope,
    card_id: &str,
    revision_id: &str,
    change: &CardRevisionChange,
    created_at_ms: i64,
) -> Result<(StoredCard, StoredCardRevision, StoredEvent), StoreError> {
    let raw = tx
        .query_row(
            "SELECT id, project_id, task_id, drone_id, session_id, author, title, status, \
             current_revision_id, actions_json, evidence_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at FROM cards WHERE id = ?1",
            params![card_id],
            raw_card_from_row,
        )
        .optional()?;
    let mut card = match raw {
        Some(raw) => raw.into_stored()?,
        None => return Err(StoreError::NotFound),
    };
    let current_body: String = tx
        .query_row(
            "SELECT body FROM card_revisions WHERE card_id = ?1 AND revision_id = ?2",
            params![card.id, card.current_revision_id],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    let plan = core_revise_card(
        CardRevisionView {
            status: card.status,
            author: card.author,
            task_id: card.task_id.as_deref(),
            drone_id: card.drone_id.as_deref(),
            title: &card.title,
            actions: &card.actions,
            body: &current_body,
            evidence: card.evidence.as_ref(),
        },
        author,
        change,
    )
    .map_err(map_card_author_error)?;
    let max_revision_number: i64 = tx.query_row(
        "SELECT COALESCE(MAX(revision_number), 0) FROM card_revisions WHERE card_id = ?1",
        params![card.id],
        |row| row.get(0),
    )?;
    let next_revision_number = max_revision_number.checked_add(1).ok_or_else(|| {
        StoreError::InvalidInput("card revision number is out of range".to_string())
    })?;
    let revision_number = u64::try_from(next_revision_number).map_err(|_| {
        StoreError::InvalidInput("card revision number is out of range".to_string())
    })?;
    let actions_json = serde_json::to_string(&plan.actions)
        .map_err(|_| StoreError::InvalidInput("card actions are not serializable".to_string()))?;
    let evidence_json = match &plan.evidence {
        Some(evidence) => Some(serde_json::to_string(evidence).map_err(|_| {
            StoreError::InvalidInput("card evidence is not serializable".to_string())
        })?),
        None => None,
    };
    tx.execute(
        "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
         created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            revision_id,
            card.id,
            plan.body,
            plan.sha256,
            next_revision_number,
            created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    let updated = tx
        .execute(
            "UPDATE cards SET title = ?1, actions_json = ?2, evidence_json = ?3, \
             current_revision_id = ?4, updated_at = ?5 WHERE id = ?6 AND status = 'open'",
            params![
                plan.title,
                actions_json,
                evidence_json,
                revision_id,
                created_at_ms,
                card.id,
            ],
        )
        .map_err(constraint_write_error)?;
    if updated != 1 {
        return Err(StoreError::CardNotOpen);
    }
    let refs = card_event_refs(&card);
    let actor = card_event_actor(card.author);
    let payload = EventPayload::from_card_revised(&CardRevisedPayload {
        card_id: card.id.clone(),
        revision_id: revision_id.to_string(),
        title: plan.title.clone(),
        status: CardStatus::Open,
    });
    let seq = insert_event_in_tx(
        tx,
        EVENT_CARD_REVISED,
        &actor,
        &refs,
        &payload,
        created_at_ms,
    )?;
    let event = StoredEvent {
        seq,
        event_type: EVENT_CARD_REVISED.to_string(),
        actor,
        created_at_ms,
        refs,
        payload,
    };
    card.title = plan.title;
    card.actions = plan.actions;
    card.evidence = plan.evidence;
    card.status = CardStatus::Open;
    card.current_revision_id = revision_id.to_string();
    card.updated_at_ms = created_at_ms;
    let revision = StoredCardRevision {
        revision_id: revision_id.to_string(),
        card_id: card.id.clone(),
        body: plan.body,
        sha256: plan.sha256,
        revision_number,
        created_at_ms,
    };
    Ok((card, revision, event))
}

struct NewSessionRow<'a> {
    id: &'a str,
    kind: tessik_contract::SessionKind,
    drone_id: Option<&'a str>,
    session_dir: &'a str,
    native_session_file: &'a str,
    stamp: &'a str,
    prompt_hash: &'a str,
    tools_hash: &'a str,
    cwd: &'a str,
    created_at_ms: i64,
}

impl<'a> NewSessionRow<'a> {
    fn from_open_record(record: &'a OpenSessionRecord) -> Self {
        Self {
            id: &record.id,
            kind: record.kind,
            drone_id: record.drone_id.as_deref(),
            session_dir: &record.session_dir,
            native_session_file: &record.native_session_file,
            stamp: &record.stamp,
            prompt_hash: &record.prompt_hash,
            tools_hash: &record.tools_hash,
            cwd: &record.cwd,
            created_at_ms: record.created_at_ms,
        }
    }

    fn from_renewal(renewal: &'a RenewSessionRecord, drone_id: Option<&'a str>) -> Self {
        Self {
            id: &renewal.id,
            kind: renewal.kind,
            drone_id,
            session_dir: &renewal.session_dir,
            native_session_file: &renewal.native_session_file,
            stamp: &renewal.stamp,
            prompt_hash: &renewal.prompt_hash,
            tools_hash: &renewal.tools_hash,
            cwd: &renewal.cwd,
            created_at_ms: renewal.created_at_ms,
        }
    }
}

fn insert_session_row_in_tx(
    tx: &rusqlite::Transaction<'_>,
    row: NewSessionRow<'_>,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO sessions (id, kind, drone_id, session_dir, native_session_file, stamp, \
         prompt_hash, tools_hash, cwd, status, created_at, updated_at, closed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'open', ?10, ?10, NULL)",
        params![
            row.id,
            row.kind.as_str(),
            row.drone_id,
            row.session_dir,
            row.native_session_file,
            row.stamp,
            row.prompt_hash,
            row.tools_hash,
            row.cwd,
            row.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    Ok(())
}

fn open_session_command(
    conn: &mut Connection,
    record: OpenSessionRecord,
) -> Result<SessionRecord, StoreError> {
    let tx = conn.transaction()?;
    insert_session_row_in_tx(&tx, NewSessionRow::from_open_record(&record))?;
    tx.commit()?;
    Ok(SessionRecord {
        id: record.id,
        kind: record.kind,
        drone_id: record.drone_id,
        session_dir: record.session_dir,
        native_session_file: record.native_session_file,
        stamp: record.stamp,
        prompt_hash: record.prompt_hash,
        tools_hash: record.tools_hash,
        cwd: record.cwd,
        status: SessionRowStatus::Open,
        created_at_ms: record.created_at_ms,
        updated_at_ms: record.created_at_ms,
        closed_at_ms: None,
    })
}

fn renew_session_in_tx(
    tx: &rusqlite::Transaction<'_>,
    renewal: &RenewSessionRecord,
) -> Result<(SessionRecord, SessionRecord, Vec<StoredEvent>), StoreError> {
    let previous = load_session_in_tx(tx, &renewal.previous_session_id)?;
    if previous.status != SessionRowStatus::Open {
        return Err(StoreError::Session(SessionLedgerError::PreviousNotOpen));
    }
    if renewal.session_dir != previous.session_dir {
        return Err(StoreError::Session(SessionLedgerError::SessionDirMismatch));
    }
    if renewal.created_at_ms < previous.created_at_ms {
        return Err(StoreError::Session(SessionLedgerError::InvalidTimestamp));
    }
    let existing: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM sessions WHERE id = ?1",
            params![renewal.id],
            |row| row.get(0),
        )
        .optional()?;
    if existing.is_some() {
        return Err(StoreError::Session(SessionLedgerError::DuplicateId));
    }

    let updated = tx
        .execute(
            "UPDATE sessions SET status = 'closed', updated_at = ?2, closed_at = ?3 \
             WHERE id = ?1 AND status = 'open'",
            params![previous.id, renewal.created_at_ms, renewal.created_at_ms],
        )
        .map_err(constraint_write_error)?;
    if updated != 1 {
        return Err(StoreError::Session(SessionLedgerError::PreviousNotOpen));
    }

    insert_session_row_in_tx(
        tx,
        NewSessionRow::from_renewal(renewal, previous.drone_id.as_deref()),
    )?;

    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let refs = EventRefs {
        project_id: None,
        task_id: None,
        drone_id: previous.drone_id.clone(),
        card_id: None,
        session_id: Some(renewal.id.clone()),
        repo_id: None,
    };
    let payload = EventPayload::from_session_renewed(&SessionRenewedPayload {
        previous_session_id: renewal.previous_session_id.clone(),
        session_id: renewal.id.clone(),
        reason: renewal.reason,
        resume_failure: renewal.resume_failure,
    });
    let seq = insert_event_in_tx(
        tx,
        EVENT_SESSION_RENEWED,
        &actor,
        &refs,
        &payload,
        renewal.created_at_ms,
    )?;
    let mut committed_events = vec![StoredEvent {
        seq,
        event_type: EVENT_SESSION_RENEWED.to_string(),
        actor,
        created_at_ms: renewal.created_at_ms,
        refs,
        payload,
    }];

    if let Some((cutoff, created_at_ms)) =
        query_turn_cutoff_with_created_at(tx, "session_id = ?1 AND status = 'open'", &previous.id)?
    {
        let (_, dismissed_event) = transition_turn_cutoff_in_tx(
            tx,
            &cutoff,
            created_at_ms,
            TurnCutoffTransition::Dismiss,
            renewal.created_at_ms,
        )?;
        committed_events.push(dismissed_event);
    }

    let previous_closed = SessionRecord {
        status: SessionRowStatus::Closed,
        updated_at_ms: renewal.created_at_ms,
        closed_at_ms: Some(renewal.created_at_ms),
        ..previous
    };
    let current = SessionRecord {
        id: renewal.id.clone(),
        kind: renewal.kind,
        drone_id: previous_closed.drone_id.clone(),
        session_dir: renewal.session_dir.clone(),
        native_session_file: renewal.native_session_file.clone(),
        stamp: renewal.stamp.clone(),
        prompt_hash: renewal.prompt_hash.clone(),
        tools_hash: renewal.tools_hash.clone(),
        cwd: renewal.cwd.clone(),
        status: SessionRowStatus::Open,
        created_at_ms: renewal.created_at_ms,
        updated_at_ms: renewal.created_at_ms,
        closed_at_ms: None,
    };
    Ok((previous_closed, current, committed_events))
}

fn renew_session_command(
    conn: &mut Connection,
    renewal: RenewSessionRecord,
) -> Result<RenewSessionOutcome, StoreError> {
    let tx = conn.transaction()?;
    let (previous, current, stored_events) = renew_session_in_tx(&tx, &renewal)?;
    tx.commit()?;
    let committed_events = stored_events
        .into_iter()
        .map(renewal_committed_event)
        .collect();
    Ok(RenewSessionOutcome {
        previous,
        current,
        committed_events,
    })
}

fn renewal_committed_event(event: StoredEvent) -> RenewSessionCommittedEvent {
    RenewSessionCommittedEvent {
        seq: event.seq,
        event_type: event.event_type,
        actor: event.actor,
        created_at_ms: event.created_at_ms,
        refs: event.refs,
        payload: event.payload,
    }
}

/// Display name of the seeded personal Project (ADR 0012 fixtures).
const PERSONAL_PROJECT_NAME: &str = "Personal";

/// Validates the command envelope shared by the row-targeting Project
/// commands before the writer thread runs.
fn validate_project_mutation(
    command_id: &str,
    payload_hash: &str,
    project_id: &str,
    created_at_ms: i64,
) -> Result<(), StoreError> {
    validate_command_input(command_id, payload_hash, created_at_ms)?;
    if project_id.is_empty() {
        return Err(StoreError::InvalidInput(
            "project id must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// Maps a tessik-core Project validation refusal onto a store error. The
/// personal-project lock keeps its dedicated variant so callers can render
/// the stable `personal_project_locked` code with the refused-setting
/// token; every other refusal is an invalid input whose sanitized message
/// comes from tessik-core.
fn map_project_validation_error(error: ProjectValidationError) -> StoreError {
    match error {
        ProjectValidationError::PersonalProjectLocked { field } => {
            StoreError::PersonalProjectLocked { field }
        }
        other => StoreError::InvalidInput(other.message().to_string()),
    }
}

const PROJECT_SELECT_COLUMNS: &str = "id, key, name, kind, autonomy, default_repo_id, \
     created_at, updated_at, curved_base_url, curved_project_key";

struct RawProjectRow {
    id: String,
    key: String,
    name: String,
    kind: String,
    autonomy: String,
    default_repo_id: Option<String>,
    created_at_ms: i64,
    updated_at_ms: i64,
    curved_base_url: Option<String>,
    curved_project_key: Option<String>,
}

impl RawProjectRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            key: row.get(1)?,
            name: row.get(2)?,
            kind: row.get(3)?,
            autonomy: row.get(4)?,
            default_repo_id: row.get(5)?,
            created_at_ms: row.get(6)?,
            updated_at_ms: row.get(7)?,
            curved_base_url: row.get(8)?,
            curved_project_key: row.get(9)?,
        })
    }

    /// Parses the stored row into the typed [`Project`]. Unknown kinds or
    /// autonomy levels, half-set Curved bindings, and unusable timestamps
    /// are corruption because the schema CHECK constraints bound written
    /// values.
    fn into_project(self) -> Result<Project, StoreError> {
        let kind = ProjectKind::parse(&self.kind).ok_or(StoreError::Corrupt)?;
        let autonomy = AutonomyLevel::parse(&self.autonomy).ok_or(StoreError::Corrupt)?;
        if (self.curved_base_url.is_none()) != (self.curved_project_key.is_none()) {
            return Err(StoreError::Corrupt);
        }
        let created_at = format_timestamp_ms(self.created_at_ms)?;
        let updated_at = format_timestamp_ms(self.updated_at_ms)?;
        Ok(Project {
            id: self.id,
            key: self.key,
            name: self.name,
            kind,
            autonomy,
            default_repo_id: self.default_repo_id,
            created_at,
            updated_at,
            curved_base_url: self.curved_base_url,
            curved_project_key: self.curved_project_key,
        })
    }
}

fn project_to_snapshot(project: Project, repositories: Vec<RepositorySummary>) -> ProjectSnapshot {
    ProjectSnapshot {
        id: project.id,
        key: project.key,
        name: project.name,
        kind: project.kind,
        autonomy: project.autonomy,
        default_repo_id: project.default_repo_id,
        created_at: project.created_at,
        updated_at: project.updated_at,
        curved_base_url: project.curved_base_url,
        curved_project_key: project.curved_project_key,
        repositories,
    }
}

fn query_projects(conn: &Connection) -> Result<Vec<Project>, StoreError> {
    let sql =
        format!("SELECT {PROJECT_SELECT_COLUMNS} FROM projects ORDER BY created_at ASC, id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], RawProjectRow::from_row)?;
    let mut projects = Vec::new();
    for row in rows {
        projects.push(row?.into_project()?);
    }
    Ok(projects)
}

fn query_project_by_id(conn: &Connection, id: &str) -> Result<Option<Project>, StoreError> {
    query_project_row(conn, id)?
        .map(RawProjectRow::into_project)
        .transpose()
}

fn query_project_row(conn: &Connection, id: &str) -> Result<Option<RawProjectRow>, StoreError> {
    let sql = format!("SELECT {PROJECT_SELECT_COLUMNS} FROM projects WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt
        .query_row(params![id], RawProjectRow::from_row)
        .optional()?)
}

fn load_project_in_tx(tx: &rusqlite::Transaction<'_>, id: &str) -> Result<Project, StoreError> {
    query_project_row(tx, id)?
        .map(RawProjectRow::into_project)
        .transpose()?
        .ok_or(StoreError::NotFound)
}

fn project_key_exists_in_tx(tx: &rusqlite::Transaction<'_>, key: &str) -> Result<bool, StoreError> {
    let found: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM projects WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

struct NewProjectRow<'a> {
    id: &'a str,
    key: &'a str,
    name: &'a str,
    kind: ProjectKind,
    autonomy: AutonomyLevel,
    created_at_ms: i64,
}

/// Inserts one fresh Project row with a NULL default repository and no
/// Curved binding; both arrive with their own subsystem specifications.
fn insert_project_row_in_tx(
    tx: &rusqlite::Transaction<'_>,
    row: NewProjectRow<'_>,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO projects (id, key, name, kind, autonomy, default_repo_id, \
         created_at, updated_at, curved_base_url, curved_project_key) \
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?6, NULL, NULL)",
        params![
            row.id,
            row.key,
            row.name,
            row.kind.as_str(),
            row.autonomy.as_str(),
            row.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    Ok(())
}

fn project_event_refs(project_id: &str) -> EventRefs {
    EventRefs {
        project_id: Some(project_id.to_string()),
        ..EventRefs::default()
    }
}

fn project_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    event_type: &str,
    payload: &EventPayload,
    project_id: &str,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let refs = project_event_refs(project_id);
    let seq = insert_event_in_tx(tx, event_type, &actor, &refs, payload, created_at_ms)?;
    Ok(StoredEvent {
        seq,
        event_type: event_type.to_string(),
        actor,
        created_at_ms,
        refs,
        payload: payload.clone(),
    })
}

fn insert_project_created_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    project: &Project,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let payload = EventPayload::from_project_created(&ProjectCreatedPayload {
        key: project.key.clone(),
        name: project.name.clone(),
        kind: project.kind,
        autonomy: project.autonomy,
    });
    project_event_in_tx(
        tx,
        EVENT_PROJECT_CREATED,
        &payload,
        &project.id,
        created_at_ms,
    )
}

fn insert_project_updated_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    project: &Project,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let payload = EventPayload::from_project_updated(&ProjectUpdatedPayload {
        key: project.key.clone(),
        name: project.name.clone(),
        autonomy: project.autonomy,
    });
    project_event_in_tx(
        tx,
        EVENT_PROJECT_UPDATED,
        &payload,
        &project.id,
        created_at_ms,
    )
}

fn insert_project_curved_binding_changed_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    project: &Project,
    curved_base_url: Option<String>,
    curved_project_key: Option<String>,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let payload =
        EventPayload::from_project_curved_binding_changed(&ProjectCurvedBindingChangedPayload {
            key: project.key.clone(),
            curved_base_url,
            curved_project_key,
        });
    project_event_in_tx(
        tx,
        EVENT_PROJECT_CURVED_BINDING_CHANGED,
        &payload,
        &project.id,
        created_at_ms,
    )
}

/// Seeds the single personal Project inside one writer transaction
/// (ADR 0002 startup order, ADR 0012). An existing personal row ends the
/// command as a no-op with no writes; the partial unique index backs the
/// exactly-once invariant.
fn ensure_personal_project_command(
    conn: &mut Connection,
    created_at_ms: i64,
) -> Result<EnsurePersonalProjectOutcome, StoreError> {
    let tx = conn.transaction()?;
    let existing_id: Option<String> = tx
        .query_row(
            "SELECT id FROM projects WHERE kind = 'personal'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing_id) = existing_id {
        let project = load_project_in_tx(&tx, &existing_id)?;
        return Ok(EnsurePersonalProjectOutcome {
            project,
            committed: false,
            committed_events: Vec::new(),
        });
    }
    let id = new_project_id();
    insert_project_row_in_tx(
        &tx,
        NewProjectRow {
            id: &id,
            key: PERSONAL_PROJECT_KEY,
            name: PERSONAL_PROJECT_NAME,
            kind: ProjectKind::Personal,
            autonomy: AutonomyLevel::LocalMerge,
            created_at_ms,
        },
    )?;
    let project = load_project_in_tx(&tx, &id)?;
    let event = insert_project_created_event_in_tx(&tx, &project, created_at_ms)?;
    tx.commit()?;
    Ok(EnsurePersonalProjectOutcome {
        project,
        committed: true,
        committed_events: vec![event],
    })
}

/// Commits one `create_project` command: receipt replay, core validation,
/// store-level key uniqueness, the row, the durable `project_created`
/// event, and the receipt all share one writer transaction.
fn create_project_command(
    conn: &mut Connection,
    input: CreateProjectInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let validated = validate_create_project(&input.key, &input.name, input.autonomy.as_deref())
        .map_err(map_project_validation_error)?;
    // Store-level uniqueness: a key that already exists in another row
    // conflicts atomically (tessik-core leaves this check to the store).
    if project_key_exists_in_tx(&tx, &validated.key)? {
        return Err(StoreError::Conflict);
    }
    let id = new_project_id();
    insert_project_row_in_tx(
        &tx,
        NewProjectRow {
            id: &id,
            key: &validated.key,
            name: &validated.name,
            kind: ProjectKind::Standard,
            autonomy: validated.autonomy,
            created_at_ms: input.created_at_ms,
        },
    )?;
    let project = load_project_in_tx(&tx, &id)?;
    let event = insert_project_created_event_in_tx(&tx, &project, input.created_at_ms)?;
    let result = CommandResult::ProjectCreated(project);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

/// Commits one `update_project` command against the stored kind, refusing
/// locked personal mutations before any write.
fn update_project_command(
    conn: &mut Connection,
    input: UpdateProjectInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let raw = query_project_row(&tx, &input.project_id)?.ok_or(StoreError::NotFound)?;
    let created_at_ms = raw.created_at_ms;
    let updated_at_ms = raw.updated_at_ms;
    let current = raw.into_project()?;
    let validated = validate_update_project(
        current.kind,
        input.name.as_deref(),
        input.autonomy.as_deref(),
    )
    .map_err(map_project_validation_error)?;
    // `updated_at` never moves backwards: refuse anything older than
    // creation or the row's current update.
    if input.created_at_ms < created_at_ms.max(updated_at_ms) {
        return Err(StoreError::InvalidInput(
            "project timestamp precedes creation or last update".to_string(),
        ));
    }
    let name = validated.name.unwrap_or_else(|| current.name.clone());
    let autonomy = validated.autonomy.unwrap_or(current.autonomy);
    tx.execute(
        "UPDATE projects SET name = ?2, autonomy = ?3, updated_at = ?4 WHERE id = ?1",
        params![
            input.project_id,
            name,
            autonomy.as_str(),
            input.created_at_ms
        ],
    )
    .map_err(constraint_write_error)?;
    let project = load_project_in_tx(&tx, &input.project_id)?;
    let event = insert_project_updated_event_in_tx(&tx, &project, input.created_at_ms)?;
    let result = CommandResult::ProjectUpdated(project);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

/// Commits one `set_project_curved_binding` command; rebinding over an
/// existing binding replaces it (allowed overwrite).
fn set_project_curved_binding_command(
    conn: &mut Connection,
    input: SetProjectCurvedBindingInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let raw = query_project_row(&tx, &input.project_id)?.ok_or(StoreError::NotFound)?;
    let created_at_ms = raw.created_at_ms;
    let updated_at_ms = raw.updated_at_ms;
    let current = raw.into_project()?;
    let validated = validate_set_curved_binding(
        current.kind,
        &input.curved_base_url,
        &input.curved_project_key,
    )
    .map_err(map_project_validation_error)?;
    // `updated_at` never moves backwards: refuse anything older than
    // creation or the row's current update.
    if input.created_at_ms < created_at_ms.max(updated_at_ms) {
        return Err(StoreError::InvalidInput(
            "project timestamp precedes creation or last update".to_string(),
        ));
    }
    tx.execute(
        "UPDATE projects SET curved_base_url = ?2, curved_project_key = ?3, \
         updated_at = ?4 WHERE id = ?1",
        params![
            input.project_id,
            &validated.base_url,
            &validated.project_key,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    let project = load_project_in_tx(&tx, &input.project_id)?;
    let event = insert_project_curved_binding_changed_event_in_tx(
        &tx,
        &project,
        Some(validated.base_url),
        Some(validated.project_key),
        input.created_at_ms,
    )?;
    let result = CommandResult::ProjectCurvedBindingChanged(project);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

/// Commits one `clear_project_curved_binding` command. Clearing an
/// unbound Project stays an idempotent success: the receipt is stored and
/// the current row returned, but no event or row change occurs.
fn clear_project_curved_binding_command(
    conn: &mut Connection,
    input: ClearProjectCurvedBindingInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let raw = query_project_row(&tx, &input.project_id)?.ok_or(StoreError::NotFound)?;
    let created_at_ms = raw.created_at_ms;
    let updated_at_ms = raw.updated_at_ms;
    let current = raw.into_project()?;
    validate_clear_curved_binding(current.kind).map_err(map_project_validation_error)?;
    // `updated_at` never moves backwards: refuse anything older than
    // creation or the row's current update.
    if input.created_at_ms < created_at_ms.max(updated_at_ms) {
        return Err(StoreError::InvalidInput(
            "project timestamp precedes creation or last update".to_string(),
        ));
    }
    if current.curved_base_url.is_none() && current.curved_project_key.is_none() {
        let result = CommandResult::ProjectCurvedBindingChanged(current);
        return commit_command_with_optional_event(
            tx,
            &input.command_id,
            &input.payload_hash,
            input.created_at_ms,
            result,
            None,
        );
    }
    tx.execute(
        "UPDATE projects SET curved_base_url = NULL, curved_project_key = NULL, \
         updated_at = ?2 WHERE id = ?1",
        params![input.project_id, input.created_at_ms],
    )
    .map_err(constraint_write_error)?;
    let project = load_project_in_tx(&tx, &input.project_id)?;
    let event = insert_project_curved_binding_changed_event_in_tx(
        &tx,
        &project,
        None,
        None,
        input.created_at_ms,
    )?;
    let result = CommandResult::ProjectCurvedBindingChanged(project);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

/// Validates the command envelope shared by Repository commands before the
/// writer thread runs.
fn validate_repository_target(
    command_id: &str,
    payload_hash: &str,
    target_label: &str,
    target_id: &str,
    created_at_ms: i64,
) -> Result<(), StoreError> {
    validate_command_input(command_id, payload_hash, created_at_ms)?;
    if target_id.is_empty() {
        return Err(StoreError::InvalidInput(format!(
            "{target_label} must not be empty"
        )));
    }
    Ok(())
}

/// Maps a tessik-core Repository validation refusal onto a store error. The
/// personal-Project lock keeps its dedicated variant so callers render the
/// stable `personal_project_locked` code with the refused-setting token;
/// every other refusal keeps its typed core error so callers can surface the
/// contract code and safe structured details.
fn map_repository_validation_error(error: RepositoryValidationError) -> StoreError {
    match error {
        RepositoryValidationError::PersonalProjectLocked { field } => {
            StoreError::PersonalProjectLocked { field }
        }
        other => StoreError::RepositoryValidation(other),
    }
}

const REPOSITORY_SELECT_COLUMNS: &str = "id, project_id, name, kind, github_slug, \
     github_remote_url, local_path, integration_branch, release_branch, created_at, updated_at";

struct RawRepositoryRow {
    id: String,
    project_id: String,
    name: String,
    kind: String,
    github_slug: Option<String>,
    github_remote_url: Option<String>,
    local_path: Option<String>,
    integration_branch: String,
    release_branch: Option<String>,
    created_at_ms: i64,
    updated_at_ms: i64,
}

impl RawRepositoryRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            project_id: row.get(1)?,
            name: row.get(2)?,
            kind: row.get(3)?,
            github_slug: row.get(4)?,
            github_remote_url: row.get(5)?,
            local_path: row.get(6)?,
            integration_branch: row.get(7)?,
            release_branch: row.get(8)?,
            created_at_ms: row.get(9)?,
            updated_at_ms: row.get(10)?,
        })
    }

    /// Parses the stored row into the typed [`Repository`] without policy
    /// lists. Unknown kinds and kind/source shape mismatches are corruption
    /// because the schema CHECK constraints bound written values.
    fn into_repository(self) -> Result<Repository, StoreError> {
        let kind = RepositoryKind::parse(&self.kind).ok_or(StoreError::Corrupt)?;
        let shape_ok = match kind {
            RepositoryKind::Local => {
                self.local_path.is_some()
                    && self.github_slug.is_none()
                    && self.github_remote_url.is_none()
            }
            RepositoryKind::Github => {
                self.local_path.is_none()
                    && self.github_slug.is_some()
                    && self.github_remote_url.is_some()
            }
        };
        if !shape_ok {
            return Err(StoreError::Corrupt);
        }
        Ok(Repository {
            id: self.id,
            project_id: self.project_id,
            name: self.name,
            kind,
            github_slug: self.github_slug,
            github_remote_url: self.github_remote_url,
            local_path: self.local_path,
            integration_branch: self.integration_branch,
            release_branch: self.release_branch,
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
        })
    }
}

fn query_repository_row(
    conn: &Connection,
    id: &str,
) -> Result<Option<RawRepositoryRow>, StoreError> {
    let sql = format!("SELECT {REPOSITORY_SELECT_COLUMNS} FROM repositories WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    Ok(stmt
        .query_row(params![id], RawRepositoryRow::from_row)
        .optional()?)
}

fn attach_repository_policies(
    conn: &Connection,
    mut repository: Repository,
) -> Result<Repository, StoreError> {
    {
        let mut stmt = conn.prepare(
            "SELECT name, command FROM repository_checks WHERE repo_id = ?1 \
             ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![repository.id], |row| {
            Ok(RepoCheck {
                name: row.get(0)?,
                command: row.get(1)?,
            })
        })?;
        repository.checks = rows.collect::<Result<Vec<_>, _>>()?;
    }
    {
        let mut stmt = conn.prepare(
            "SELECT name FROM repository_required_checks WHERE repo_id = ?1 \
             ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![repository.id], |row| row.get::<_, String>(0))?;
        repository.github_required_checks = rows.collect::<Result<Vec<_>, _>>()?;
    }
    {
        let mut stmt = conn.prepare(
            "SELECT glob FROM repository_risky_paths WHERE repo_id = ?1 ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![repository.id], |row| row.get::<_, String>(0))?;
        repository.risky_paths = rows.collect::<Result<Vec<_>, _>>()?;
    }
    Ok(repository)
}

fn load_repository_from_connection(conn: &Connection, id: &str) -> Result<Repository, StoreError> {
    let raw = query_repository_row(conn, id)?.ok_or(StoreError::NotFound)?;
    attach_repository_policies(conn, raw.into_repository()?)
}

fn load_repository_in_tx(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
) -> Result<Repository, StoreError> {
    load_repository_from_connection(tx, id)
}

fn query_repositories(conn: &Connection) -> Result<Vec<Repository>, StoreError> {
    let sql = format!(
        "SELECT {REPOSITORY_SELECT_COLUMNS} FROM repositories ORDER BY created_at ASC, id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], RawRepositoryRow::from_row)?;
    let mut repositories = Vec::new();
    for row in rows {
        let repository = row?.into_repository()?;
        repositories.push(attach_repository_policies(conn, repository)?);
    }
    Ok(repositories)
}

fn query_repositories_for_project(
    conn: &Connection,
    project_id: &str,
) -> Result<Vec<Repository>, StoreError> {
    let sql = format!(
        "SELECT {REPOSITORY_SELECT_COLUMNS} FROM repositories WHERE project_id = ?1 \
         ORDER BY created_at ASC, id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![project_id], RawRepositoryRow::from_row)?;
    let mut repositories = Vec::new();
    for row in rows {
        let repository = row?.into_repository()?;
        repositories.push(attach_repository_policies(conn, repository)?);
    }
    Ok(repositories)
}

fn repository_summary(repository: Repository) -> RepositorySummary {
    RepositorySummary {
        id: repository.id,
        project_id: repository.project_id,
        name: repository.name,
        kind: repository.kind,
        github_slug: repository.github_slug,
        github_remote_url: repository.github_remote_url,
        integration_branch: repository.integration_branch,
        release_branch: repository.release_branch,
        checks: repository.checks,
        github_required_checks: repository.github_required_checks,
        risky_paths: repository.risky_paths,
    }
}

fn query_repository_summaries_for_project(
    conn: &Connection,
    project_id: &str,
) -> Result<Vec<RepositorySummary>, StoreError> {
    Ok(query_repositories_for_project(conn, project_id)?
        .into_iter()
        .map(repository_summary)
        .collect())
}

fn repository_name_exists_in_tx(
    tx: &rusqlite::Transaction<'_>,
    project_id: &str,
    name: &str,
    exclude_id: Option<&str>,
) -> Result<bool, StoreError> {
    let found: Option<i64> = match exclude_id {
        Some(exclude_id) => tx
            .query_row(
                "SELECT 1 FROM repositories WHERE project_id = ?1 AND name = ?2 AND id <> ?3",
                params![project_id, name, exclude_id],
                |row| row.get(0),
            )
            .optional()?,
        None => tx
            .query_row(
                "SELECT 1 FROM repositories WHERE project_id = ?1 AND name = ?2",
                params![project_id, name],
                |row| row.get(0),
            )
            .optional()?,
    };
    Ok(found.is_some())
}

fn insert_repository_row_in_tx(
    tx: &rusqlite::Transaction<'_>,
    repository: &Repository,
    created_at_ms: i64,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO repositories (id, project_id, name, kind, github_slug, \
         github_remote_url, local_path, integration_branch, release_branch, \
         created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        params![
            repository.id,
            repository.project_id,
            repository.name,
            repository.kind.as_str(),
            repository.github_slug,
            repository.github_remote_url,
            repository.local_path,
            repository.integration_branch,
            repository.release_branch,
            created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    Ok(())
}

fn repository_policy_position(index: usize) -> Result<i64, StoreError> {
    i64::try_from(index)
        .map_err(|_| StoreError::InvalidInput("repository policy list is too long".to_string()))
}

fn insert_repository_policies_in_tx(
    tx: &rusqlite::Transaction<'_>,
    repo_id: &str,
    checks: &[RepoCheck],
    required_checks: &[String],
    risky_paths: &[RiskyPathGlob],
) -> Result<(), StoreError> {
    for (index, check) in checks.iter().enumerate() {
        let position = repository_policy_position(index)?;
        tx.execute(
            "INSERT INTO repository_checks (repo_id, position, name, command) \
             VALUES (?1, ?2, ?3, ?4)",
            params![repo_id, position, check.name, check.command],
        )
        .map_err(constraint_write_error)?;
    }
    for (index, name) in required_checks.iter().enumerate() {
        let position = repository_policy_position(index)?;
        tx.execute(
            "INSERT INTO repository_required_checks (repo_id, position, name) \
             VALUES (?1, ?2, ?3)",
            params![repo_id, position, name],
        )
        .map_err(constraint_write_error)?;
    }
    for (index, glob) in risky_paths.iter().enumerate() {
        let position = repository_policy_position(index)?;
        tx.execute(
            "INSERT INTO repository_risky_paths (repo_id, position, glob) \
             VALUES (?1, ?2, ?3)",
            params![repo_id, position, glob],
        )
        .map_err(constraint_write_error)?;
    }
    Ok(())
}

fn replace_repository_policies_in_tx(
    tx: &rusqlite::Transaction<'_>,
    repo_id: &str,
    checks: &[RepoCheck],
    required_checks: &[String],
    risky_paths: &[RiskyPathGlob],
) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM repository_checks WHERE repo_id = ?1",
        params![repo_id],
    )?;
    tx.execute(
        "DELETE FROM repository_required_checks WHERE repo_id = ?1",
        params![repo_id],
    )?;
    tx.execute(
        "DELETE FROM repository_risky_paths WHERE repo_id = ?1",
        params![repo_id],
    )?;
    insert_repository_policies_in_tx(tx, repo_id, checks, required_checks, risky_paths)
}

fn repository_event_refs(project_id: &str, repo_id: &str) -> EventRefs {
    EventRefs {
        project_id: Some(project_id.to_string()),
        repo_id: Some(repo_id.to_string()),
        ..EventRefs::default()
    }
}

fn repository_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    event_type: &str,
    payload: &EventPayload,
    project_id: &str,
    repo_id: &str,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let actor = EventActor {
        kind: ActorKind::Host,
    };
    let refs = repository_event_refs(project_id, repo_id);
    let seq = insert_event_in_tx(tx, event_type, &actor, &refs, payload, created_at_ms)?;
    Ok(StoredEvent {
        seq,
        event_type: event_type.to_string(),
        actor,
        created_at_ms,
        refs,
        payload: payload.clone(),
    })
}

fn insert_repository_created_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    repository: &Repository,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let payload = EventPayload::from_repository_created(&RepositoryCreatedPayload {
        name: repository.name.clone(),
        kind: repository.kind,
        integration_branch: repository.integration_branch.clone(),
        release_branch: repository.release_branch.clone(),
    });
    repository_event_in_tx(
        tx,
        EVENT_REPOSITORY_CREATED,
        &payload,
        &repository.project_id,
        &repository.id,
        created_at_ms,
    )
}

fn insert_repository_updated_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    repository: &Repository,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let payload = EventPayload::from_repository_updated(&RepositoryUpdatedPayload {
        name: repository.name.clone(),
        integration_branch: repository.integration_branch.clone(),
        release_branch: repository.release_branch.clone(),
    });
    repository_event_in_tx(
        tx,
        EVENT_REPOSITORY_UPDATED,
        &payload,
        &repository.project_id,
        &repository.id,
        created_at_ms,
    )
}

fn insert_repository_removed_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    repository: &Repository,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let payload = EventPayload::from_repository_removed(&RepositoryRemovedPayload {
        name: repository.name.clone(),
    });
    repository_event_in_tx(
        tx,
        EVENT_REPOSITORY_REMOVED,
        &payload,
        &repository.project_id,
        &repository.id,
        created_at_ms,
    )
}

fn insert_project_default_repo_event_in_tx(
    tx: &rusqlite::Transaction<'_>,
    project: &Project,
    default_repo_id: Option<&str>,
    created_at_ms: i64,
) -> Result<StoredEvent, StoreError> {
    let payload =
        EventPayload::from_project_default_repo_changed(&ProjectDefaultRepoChangedPayload {
            key: project.key.clone(),
            default_repo_id: default_repo_id.map(str::to_string),
        });
    project_event_in_tx(
        tx,
        EVENT_PROJECT_DEFAULT_REPO_CHANGED,
        &payload,
        &project.id,
        created_at_ms,
    )
}

/// Commits one `create_repository` command: receipt replay, project load,
/// core validation, project/name uniqueness, the row, ordered policy child
/// rows, the durable `repository_created` event, and the receipt all share
/// one writer transaction.
fn create_repository_command(
    conn: &mut Connection,
    input: CreateRepositoryInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let project = load_project_in_tx(&tx, &input.project_id)?;
    let contract_input = CreateRepository {
        project_id: input.project_id.clone(),
        name: input.name.clone(),
        kind: input.kind,
        github_slug: input.github_slug.clone(),
        github_remote_url: input.github_remote_url.clone(),
        local_path: input.local_path.clone(),
        integration_branch: input.integration_branch.clone(),
        release_branch: input.release_branch.clone(),
        checks: input.checks.clone(),
        github_required_checks: input.github_required_checks.clone(),
        risky_paths: input.risky_paths.clone(),
    };
    let validated = validate_create_repository(project.kind, input.id.clone(), &contract_input)
        .map_err(map_repository_validation_error)?;
    if repository_name_exists_in_tx(&tx, &validated.project_id, &validated.name, None)? {
        return Err(StoreError::Conflict);
    }
    let repository = Repository {
        id: validated.id.clone(),
        project_id: validated.project_id.clone(),
        name: validated.name.clone(),
        kind: validated.kind,
        github_slug: validated.github_slug.clone(),
        github_remote_url: validated.github_remote_url.clone(),
        local_path: validated.local_path.clone(),
        integration_branch: validated.integration_branch.clone(),
        release_branch: validated.release_branch.clone(),
        checks: Vec::new(),
        github_required_checks: Vec::new(),
        risky_paths: Vec::new(),
    };
    insert_repository_row_in_tx(&tx, &repository, input.created_at_ms)?;
    insert_repository_policies_in_tx(
        &tx,
        &repository.id,
        &validated.checks,
        &validated.github_required_checks,
        &validated.risky_paths,
    )?;
    let repository = load_repository_in_tx(&tx, &repository.id)?;
    let event = insert_repository_created_event_in_tx(&tx, &repository, input.created_at_ms)?;
    let result = CommandResult::RepositoryCreated(repository);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

/// Commits one full-replacement `update_repository` command. Kind, Project
/// ownership, local path, and GitHub source identity are immutable; the row's
/// mutable settings and ordered policy children are replaced together with
/// the durable event and receipt.
fn update_repository_command(
    conn: &mut Connection,
    input: UpdateRepositoryInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let raw = query_repository_row(&tx, &input.repo_id)?.ok_or(StoreError::NotFound)?;
    let project_id = raw.project_id.clone();
    let created_at_ms = raw.created_at_ms;
    let updated_at_ms = raw.updated_at_ms;
    let current = attach_repository_policies(&tx, raw.into_repository()?)?;
    let project = load_project_in_tx(&tx, &project_id)?;
    let contract_input = UpdateRepository {
        repo_id: input.repo_id.clone(),
        name: input.name.clone(),
        integration_branch: input.integration_branch.clone(),
        release_branch: input.release_branch.clone(),
        checks: input.checks.clone(),
        github_required_checks: input.github_required_checks.clone(),
        risky_paths: input.risky_paths.clone(),
    };
    let validated = validate_update_repository(project.kind, &current, &contract_input)
        .map_err(map_repository_validation_error)?;
    // `updated_at` never moves backwards: refuse anything older than
    // creation or the row's current update.
    if input.created_at_ms < created_at_ms.max(updated_at_ms) {
        return Err(StoreError::InvalidInput(
            "repository timestamp precedes creation or last update".to_string(),
        ));
    }
    if repository_name_exists_in_tx(&tx, &project_id, &validated.name, Some(&input.repo_id))? {
        return Err(StoreError::Conflict);
    }
    tx.execute(
        "UPDATE repositories SET name = ?2, integration_branch = ?3, \
         release_branch = ?4, updated_at = ?5 WHERE id = ?1",
        params![
            input.repo_id,
            validated.name,
            validated.integration_branch,
            validated.release_branch,
            input.created_at_ms,
        ],
    )
    .map_err(constraint_write_error)?;
    replace_repository_policies_in_tx(
        &tx,
        &input.repo_id,
        &validated.checks,
        &validated.github_required_checks,
        &validated.risky_paths,
    )?;
    let repository = load_repository_in_tx(&tx, &input.repo_id)?;
    let event = insert_repository_updated_event_in_tx(&tx, &repository, input.created_at_ms)?;
    let result = CommandResult::RepositoryUpdated(repository);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

/// Commits one `remove_repository` command. The store never touches the
/// filesystem or local source path; policy children cascade, the default
/// Repository is refused with structured details, and any future restricting
/// foreign key fails closed to [`StoreError::Conflict`].
fn remove_repository_command(
    conn: &mut Connection,
    input: RemoveRepositoryInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let raw = query_repository_row(&tx, &input.repo_id)?.ok_or(StoreError::NotFound)?;
    let project_id = raw.project_id.clone();
    let created_at_ms = raw.created_at_ms;
    let updated_at_ms = raw.updated_at_ms;
    let repository = attach_repository_policies(&tx, raw.into_repository()?)?;
    let project = load_project_in_tx(&tx, &project_id)?;
    validate_remove_repository(project.kind, &input.repo_id)
        .map_err(map_repository_validation_error)?;
    if project.default_repo_id.as_deref() == Some(input.repo_id.as_str()) {
        return Err(map_repository_validation_error(
            RepositoryValidationError::RepositoryIsDefault {
                repo_id: input.repo_id.clone(),
            },
        ));
    }
    if input.created_at_ms < created_at_ms.max(updated_at_ms) {
        return Err(StoreError::InvalidInput(
            "repository timestamp precedes creation or last update".to_string(),
        ));
    }
    tx.execute(
        "DELETE FROM repositories WHERE id = ?1",
        params![input.repo_id],
    )
    .map_err(constraint_write_error)?;
    let event = insert_repository_removed_event_in_tx(&tx, &repository, input.created_at_ms)?;
    let result = CommandResult::RepositoryRemoved(repository);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

/// Commits one `set_project_default_repo` command. Mirroring the Curved
/// binding convention, clearing an already-unset default is an idempotent
/// success that stores only the receipt, while setting a default (even to the
/// same Repository) updates `updated_at` and emits the event.
fn set_project_default_repo_command(
    conn: &mut Connection,
    input: SetProjectDefaultRepoInput,
) -> Result<CommandOutcome, StoreError> {
    let tx = conn.transaction()?;
    if let Some(outcome) = replay_command_receipt(&tx, &input.command_id, &input.payload_hash)? {
        return Ok(outcome);
    }
    let raw = query_project_row(&tx, &input.project_id)?.ok_or(StoreError::NotFound)?;
    let created_at_ms = raw.created_at_ms;
    let updated_at_ms = raw.updated_at_ms;
    let current = raw.into_project()?;
    validate_set_project_default_repo(current.kind, input.repo_id.clone())
        .map_err(map_repository_validation_error)?;
    if let Some(repo_id) = &input.repo_id {
        let belongs = query_repository_row(&tx, repo_id)?
            .map(|row| row.project_id == current.id)
            .unwrap_or(false);
        if !belongs {
            return Err(map_repository_validation_error(
                RepositoryValidationError::DefaultRepoNotInProject,
            ));
        }
    }
    // `updated_at` never moves backwards: refuse anything older than
    // creation or the row's current update.
    if input.created_at_ms < created_at_ms.max(updated_at_ms) {
        return Err(StoreError::InvalidInput(
            "project timestamp precedes creation or last update".to_string(),
        ));
    }
    if input.repo_id.is_none() && current.default_repo_id.is_none() {
        let result = CommandResult::ProjectDefaultRepoChanged(current);
        return commit_command_with_optional_event(
            tx,
            &input.command_id,
            &input.payload_hash,
            input.created_at_ms,
            result,
            None,
        );
    }
    tx.execute(
        "UPDATE projects SET default_repo_id = ?2, updated_at = ?3 WHERE id = ?1",
        params![input.project_id, input.repo_id, input.created_at_ms],
    )
    .map_err(constraint_write_error)?;
    let project = load_project_in_tx(&tx, &input.project_id)?;
    let event = insert_project_default_repo_event_in_tx(
        &tx,
        &project,
        project.default_repo_id.as_deref(),
        input.created_at_ms,
    )?;
    let result = CommandResult::ProjectDefaultRepoChanged(project);
    commit_command_with_events(
        tx,
        &input.command_id,
        &input.payload_hash,
        input.created_at_ms,
        result,
        vec![event],
    )
}

fn mark_clean_shutdown(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO meta (key, value) VALUES (?1, '1') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![META_CLEAN_SHUTDOWN],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tessik_contract::ProviderStatus;

    fn pragma_i64(conn: &Connection, pragma: &str) -> i64 {
        conn.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))
            .expect("pragma query")
    }

    fn pragma_text(conn: &Connection, pragma: &str) -> String {
        conn.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))
            .expect("pragma query")
    }

    fn table_exists(conn: &Connection, table: &str) -> bool {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                rusqlite::params![table],
                |row| row.get(0),
            )
            .expect("schema query");
        count == 1
    }

    #[test]
    fn writer_connection_sets_required_pragmas() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("hub.db");
        let conn = Connection::open(&path).expect("open");
        configure_writer_pragmas(&conn).expect("configure writer");

        assert_eq!(pragma_text(&conn, "journal_mode"), "wal");
        assert_eq!(pragma_i64(&conn, "synchronous"), 1);
        assert_eq!(pragma_i64(&conn, "foreign_keys"), 1);
        assert_eq!(pragma_i64(&conn, "busy_timeout"), 5000);
    }

    #[test]
    fn reader_connection_is_read_only_with_required_pragmas() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("hub.db");
        let writer = Connection::open(&path).expect("open writer");
        configure_writer_pragmas(&writer).expect("configure writer");
        writer
            .execute_batch(
                "CREATE TABLE sample (id INTEGER PRIMARY KEY); INSERT INTO sample VALUES (1);",
            )
            .expect("seed");

        let reader = open_reader_connection(&path).expect("open reader");
        assert_eq!(pragma_i64(&reader, "query_only"), 1);
        assert_eq!(pragma_i64(&reader, "foreign_keys"), 1);
        assert_eq!(pragma_i64(&reader, "busy_timeout"), 5000);
        assert_eq!(pragma_text(&reader, "journal_mode"), "wal");
        assert!(reader.execute("INSERT INTO sample VALUES (2)", []).is_err());
        drop(reader);
        drop(writer);
    }

    #[test]
    fn embedded_migrations_match_supported_version() {
        assert_eq!(
            MIGRATIONS.last().map(|migration| migration.version),
            Some(SUPPORTED_SCHEMA_VERSION)
        );
        let baseline = MIGRATIONS[0].sql.to_ascii_uppercase();
        assert!(!baseline.contains("BEGIN"));
        assert!(!baseline.contains("COMMIT"));
    }

    #[test]
    fn migrations_apply_in_order_and_track_user_version() {
        let mut conn = Connection::open_in_memory().expect("memory");
        let migrations = [
            Migration {
                version: 1,
                sql: "CREATE TABLE alpha (id INTEGER PRIMARY KEY);",
            },
            Migration {
                version: 2,
                sql: "CREATE TABLE beta (id INTEGER PRIMARY KEY);",
            },
        ];

        apply_migrations(&mut conn, &migrations).expect("migrate");

        assert_eq!(read_user_version(&conn).expect("version"), 2);
        assert!(table_exists(&conn, "alpha"));
        assert!(table_exists(&conn, "beta"));
    }

    #[test]
    fn failed_migration_rolls_back_and_preserves_previous_version() {
        let mut conn = Connection::open_in_memory().expect("memory");
        let migrations = [
            Migration {
                version: 1,
                sql: "CREATE TABLE alpha (id INTEGER PRIMARY KEY);",
            },
            Migration {
                version: 2,
                sql: "CREATE TABLE beta (id INTEGER PRIMARY KEY); CREATE TABLE broken (;",
            },
        ];

        let error = apply_migrations(&mut conn, &migrations).expect_err("migration must fail");
        match error {
            StoreError::MigrationFailed { version } => assert_eq!(version, 2),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(read_user_version(&conn).expect("version"), 1);
        assert!(table_exists(&conn, "alpha"));
        assert!(!table_exists(&conn, "beta"));
    }

    #[test]
    fn failed_first_migration_leaves_version_zero() {
        let mut conn = Connection::open_in_memory().expect("memory");
        let migrations = [Migration {
            version: 1,
            sql: "CREATE TABLE alpha (id INTEGER PRIMARY KEY); INVALID SQL",
        }];

        let error = apply_migrations(&mut conn, &migrations).expect_err("migration must fail");
        match error {
            StoreError::MigrationFailed { version } => assert_eq!(version, 1),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(read_user_version(&conn).expect("version"), 0);
        assert!(!table_exists(&conn, "alpha"));
    }

    #[test]
    fn out_of_order_migrations_are_refused_without_mutation() {
        let mut conn = Connection::open_in_memory().expect("memory");
        let migrations = [Migration {
            version: 2,
            sql: "CREATE TABLE alpha (id INTEGER PRIMARY KEY);",
        }];

        let error = apply_migrations(&mut conn, &migrations).expect_err("migration must fail");
        assert!(matches!(error, StoreError::InvalidInput(_)));
        assert_eq!(read_user_version(&conn).expect("version"), 0);
        assert!(!table_exists(&conn, "alpha"));
    }

    fn provider_status_input(
        command_id: &str,
        payload_hash: &str,
        provider: Provider,
        outcome: ProviderKeyStatusOutcome,
        completed_at_ms: i64,
    ) -> ProviderKeyStatusInput {
        ProviderKeyStatusInput {
            command_id: command_id.to_string(),
            payload_hash: payload_hash.to_string(),
            provider,
            outcome,
            completed_at_ms,
        }
    }

    #[test]
    fn provider_key_status_commits_sanitized_setting_event_and_receipt() {
        let dir = tempdir().expect("tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        store
            .set_setting(
                "provider_status",
                r#"{
                    "deepseek":{"verification":"verified","checkedAt":10,"apiKey":"LEAK"},
                    "zai":{"verification":"rejected","checkedAt":20,"extra":"drop"},
                    "local_jev":{"verification":"verified","checkedAt":1},
                    "unknown":{"verification":"verified"},
                    "list":[1,2,3]
                }"#,
                5,
            )
            .expect("seed existing provider status");

        let outcome = store
            .provider_key_status(provider_status_input(
                "cmd-save-provider",
                "hash-save-provider",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Verified,
                },
                1_500,
            ))
            .expect("save provider status");

        let expected_status = ProviderStatus {
            provider: Provider::Deepseek,
            configured: true,
            verification: ProviderVerification::Verified,
        };
        assert_eq!(
            outcome.result,
            CommandResult::ProviderKeySaved(expected_status)
        );
        let expected_event = StoredEvent {
            seq: 1,
            event_type: EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            actor: EventActor {
                kind: ActorKind::Host,
            },
            created_at_ms: 1_500,
            refs: EventRefs::default(),
            payload: EventPayload::from_provider_status_changed(&ProviderStatusChangedPayload {
                provider: Provider::Deepseek,
                configured: true,
                verification: ProviderVerification::Verified,
            }),
        };
        assert_eq!(outcome.committed_events, vec![expected_event.clone()]);

        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(
            snapshot.settings.get("provider_status"),
            Some(&serde_json::json!({
                "deepseek": {"verification": "verified", "checkedAt": 1_500},
                "zai": {"verification": "rejected", "checkedAt": 20}
            }))
        );
        assert_eq!(
            snapshot.settings["provider_status"]["deepseek"]["checkedAt"]
                .as_i64()
                .expect("checkedAt"),
            expected_event.created_at_ms,
            "checkedAt and event createdAt must share the completion timestamp"
        );
        let stored_json = serde_json::to_string(
            snapshot
                .settings
                .get("provider_status")
                .expect("provider status setting"),
        )
        .expect("serialize provider status");
        for forbidden in ["LEAK", "local_jev", "unknown", "list", "apiKey", "extra"] {
            assert!(
                !stored_json.contains(forbidden),
                "stored provider status leaked {forbidden}: {stored_json}"
            );
        }
        assert_eq!(
            store
                .events(&EventsQuery {
                    limit: 10,
                    ..EventsQuery::default()
                })
                .expect("events"),
            vec![expected_event]
        );
        assert_eq!(
            store
                .lookup_command_receipt("cmd-save-provider", "hash-save-provider")
                .expect("receipt lookup"),
            Some(outcome.result.clone())
        );
        assert!(matches!(
            store.lookup_command_receipt("cmd-save-provider", "other-hash"),
            Err(StoreError::Conflict)
        ));
        store.close_clean().expect("close clean");
        let conn = Connection::open(dir.path().join("hub.db")).expect("reopen db");
        let receipt_created_at: i64 = conn
            .query_row(
                "SELECT created_at FROM command_receipts WHERE command_id = ?1",
                params!["cmd-save-provider"],
                |row| row.get(0),
            )
            .expect("receipt created_at");
        assert_eq!(
            receipt_created_at, 1_500,
            "receipt must share the completion timestamp"
        );
    }

    #[test]
    fn provider_key_remove_clears_checked_at_and_replays_without_writes() {
        let dir = tempdir().expect("tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        store
            .provider_key_status(provider_status_input(
                "cmd-save",
                "hash-save",
                Provider::Zai,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                100,
            ))
            .expect("save");
        let removed = store
            .provider_key_status(provider_status_input(
                "cmd-remove",
                "hash-remove",
                Provider::Zai,
                ProviderKeyStatusOutcome::Removed,
                200,
            ))
            .expect("remove");
        assert_eq!(
            removed.result,
            CommandResult::ProviderKeyRemoved(ProviderStatus {
                provider: Provider::Zai,
                configured: false,
                verification: ProviderVerification::Unverified,
            })
        );
        assert_eq!(removed.committed_events.len(), 1);
        assert_eq!(removed.committed_events[0].created_at_ms, 200);
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(
            snapshot.settings.get("provider_status"),
            Some(&serde_json::json!({
                "zai": {"verification": "unverified"}
            }))
        );
        assert_eq!(snapshot.seq, 2);

        let replay = store
            .provider_key_status(provider_status_input(
                "cmd-save",
                "hash-save",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Unverified,
                },
                999,
            ))
            .expect("replay");
        assert_eq!(
            replay.result,
            CommandResult::ProviderKeySaved(ProviderStatus {
                provider: Provider::Zai,
                configured: true,
                verification: ProviderVerification::Rejected,
            })
        );
        assert!(replay.committed_events.is_empty());
        assert!(matches!(
            store.provider_key_status(provider_status_input(
                "cmd-save",
                "different",
                Provider::Zai,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Verified,
                },
                100,
            )),
            Err(StoreError::Conflict)
        ));
        assert_eq!(store.snapshot().expect("snapshot replay").seq, 2);
        store.close_clean().expect("close clean");
    }

    #[test]
    fn provider_key_verify_missing_key_commits_receipt_only() {
        let dir = tempdir().expect("tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        let outcome = store
            .provider_key_status(provider_status_input(
                "cmd-verify-missing",
                "hash-verify-missing",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::MissingKey,
                300,
            ))
            .expect("verify missing");
        assert_eq!(
            outcome.result,
            CommandResult::ProviderKeyVerified(ProviderStatus {
                provider: Provider::Deepseek,
                configured: false,
                verification: ProviderVerification::Unverified,
            })
        );
        assert!(outcome.committed_events.is_empty());
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 0);
        assert!(!snapshot.settings.contains_key("provider_status"));
        assert_eq!(
            store
                .lookup_command_receipt("cmd-verify-missing", "hash-verify-missing")
                .expect("lookup"),
            Some(outcome.result)
        );
        store.close_clean().expect("close clean");
    }

    #[test]
    fn provider_key_verify_missing_matches_snapshot_projection_without_writes() {
        let dir = tempdir().expect("tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        store
            .set_setting(
                "provider_status",
                r#"{"deepseek":{"verification":"rejected","checkedAt":5}}"#,
                5,
            )
            .expect("seed stored verification");
        let outcome = store
            .provider_key_status(provider_status_input(
                "cmd-verify-missing-projected",
                "hash-verify-missing-projected",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::MissingKey,
                400,
            ))
            .expect("verify missing");
        assert_eq!(
            outcome.result,
            CommandResult::ProviderKeyVerified(ProviderStatus {
                provider: Provider::Deepseek,
                configured: false,
                verification: ProviderVerification::Rejected,
            }),
            "missing verify must match the snapshot projection of stored verification"
        );
        assert!(outcome.committed_events.is_empty());
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 0);
        assert_eq!(
            snapshot.settings.get("provider_status"),
            Some(&serde_json::json!({
                "deepseek": {"verification": "rejected", "checkedAt": 5}
            })),
            "missing verify must not rewrite stored settings"
        );
        store.close_clean().expect("close clean");
    }

    #[test]
    fn provider_key_status_refuses_malformed_stored_settings_and_invalid_inputs() {
        let dir = tempdir().expect("tempdir");
        let store = Store::open(&dir.path().join("hub.db")).expect("open store");
        store
            .set_setting("provider_status", r#"{"deepseek":"SENTINEL"}"#, 1)
            .expect("seed malformed");
        let error = store
            .provider_key_status(provider_status_input(
                "cmd-bad-stored",
                "hash-bad-stored",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Verified,
                },
                100,
            ))
            .expect_err("malformed stored provider status must refuse");
        assert!(matches!(error, StoreError::InvalidInput(_)));
        assert_eq!(store.snapshot().expect("snapshot").seq, 0);
        store
            .set_setting("provider_status", r#"{}"#, 2)
            .expect("reset setting");

        for input in [
            provider_status_input(
                "",
                "hash",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Unverified,
                },
                1,
            ),
            provider_status_input(
                "cmd",
                "",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Unverified,
                },
                1,
            ),
            provider_status_input(
                "cmd",
                "hash",
                Provider::Deepseek,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Unverified,
                },
                -1,
            ),
            provider_status_input(
                "cmd",
                "hash",
                Provider::LocalJev,
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Unverified,
                },
                1,
            ),
        ] {
            assert!(matches!(
                store.provider_key_status(input),
                Err(StoreError::InvalidInput(_))
            ));
        }
        assert!(matches!(
            store.lookup_command_receipt("", "hash"),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            store.lookup_command_receipt("cmd", ""),
            Err(StoreError::InvalidInput(_))
        ));
        assert_eq!(store.snapshot().expect("snapshot unchanged").seq, 0);
        store.close_clean().expect("close clean");
    }

    #[test]
    fn newer_database_version_is_refused_by_runner() {
        let mut conn = Connection::open_in_memory().expect("memory");
        conn.execute_batch("PRAGMA user_version = 3;")
            .expect("set version");
        let migrations = [
            Migration {
                version: 1,
                sql: "CREATE TABLE alpha (id INTEGER PRIMARY KEY);",
            },
            Migration {
                version: 2,
                sql: "CREATE TABLE beta (id INTEGER PRIMARY KEY);",
            },
        ];

        let error = apply_migrations(&mut conn, &migrations).expect_err("must refuse newer schema");
        match error {
            StoreError::NewerSchema { found, supported } => {
                assert_eq!(found, 3);
                assert_eq!(supported, 2);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(read_user_version(&conn).expect("version"), 3);
        assert!(!table_exists(&conn, "alpha"));
        assert!(!table_exists(&conn, "beta"));
    }
}
