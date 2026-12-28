//! Session ledger domain types, validation, and identifier generation
//! (ADR 0004).
//!
//! The ledger persists one row per Session generation. Renewal closes the
//! previous row and inserts a new open row under the same Session directory,
//! recording the durable `session_renewed` fact in the store's transaction.

use tessik_contract::{
    EntityId, EventActor, EventPayload, EventRefs, SessionKind, SessionRenewedReason,
    SessionRenewedResumeFailure,
};
use uuid::Uuid;

/// Persisted lifecycle state of a Session row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRowStatus {
    /// The Session generation is current.
    Open,
    /// A renewed Session generation replaced this one.
    Closed,
}

impl SessionRowStatus {
    /// Canonical lowercase storage label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }

    /// Parse a stored lowercase lifecycle label.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }
}

/// Parse a stored lowercase Session kind label.
pub fn parse_session_kind(raw: &str) -> Option<SessionKind> {
    match raw {
        "mind" => Some(SessionKind::Mind),
        "drone" => Some(SessionKind::Drone),
        _ => None,
    }
}

/// One persisted Session generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: EntityId,
    pub kind: SessionKind,
    pub drone_id: Option<EntityId>,
    pub session_dir: String,
    pub native_session_file: String,
    pub stamp: String,
    pub prompt_hash: String,
    pub tools_hash: String,
    pub cwd: String,
    pub status: SessionRowStatus,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub closed_at_ms: Option<i64>,
}

/// Input for opening a new open Session row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSessionRecord {
    pub id: EntityId,
    pub kind: SessionKind,
    pub drone_id: Option<EntityId>,
    pub session_dir: String,
    pub native_session_file: String,
    pub stamp: String,
    pub prompt_hash: String,
    pub tools_hash: String,
    pub cwd: String,
    pub created_at_ms: i64,
}

/// Input for renewing an open Session generation under a new session id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenewSessionRecord {
    pub previous_session_id: EntityId,
    pub id: EntityId,
    pub kind: SessionKind,
    pub session_dir: String,
    pub native_session_file: String,
    pub stamp: String,
    pub prompt_hash: String,
    pub tools_hash: String,
    pub cwd: String,
    pub reason: SessionRenewedReason,
    /// Typed cause of a failed resume retried as a fresh Session; `None` when
    /// renewal was not caused by a failed resume.
    pub resume_failure: Option<SessionRenewedResumeFailure>,
    pub created_at_ms: i64,
}

/// Durable event committed by an atomic Session renewal.
///
/// Mirrors the store's committed event record without coupling the pure
/// domain layer to persistence types.
#[derive(Debug, Clone, PartialEq)]
pub struct RenewSessionCommittedEvent {
    pub seq: u64,
    pub event_type: String,
    pub actor: EventActor,
    pub created_at_ms: i64,
    pub refs: EventRefs,
    pub payload: EventPayload,
}

/// Result of an atomic Session renewal.
///
/// `committed_events` carries every event committed in the renewal
/// transaction (`session_renewed` and any dismissed open turn cut-off) in
/// commit order, for post-commit publication by the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct RenewSessionOutcome {
    pub previous: SessionRecord,
    pub current: SessionRecord,
    pub committed_events: Vec<RenewSessionCommittedEvent>,
}

/// Sanitized Session ledger failure.
///
/// Display text never contains SQL, filesystem paths, prompts, or secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionLedgerError {
    /// The referenced Session does not exist.
    NotFound,
    /// Renewal targets a Session that is not open.
    PreviousNotOpen,
    /// The new Session id already exists.
    DuplicateId,
    /// Renewal reused the previous Session id.
    SessionIdUnchanged,
    /// Renewal changed the Session directory.
    SessionDirMismatch,
    /// Session id was empty or contained control characters.
    InvalidId,
    /// Drone id was empty or contained control characters.
    InvalidDroneId,
    /// Session directory was not a single safe path component.
    InvalidSessionDir,
    /// Native Session file reference was empty or contained control characters.
    InvalidNativeSessionFile,
    /// Stamp was not 64 lowercase hex characters.
    InvalidStamp,
    /// Prompt hash was not 64 lowercase hex characters.
    InvalidPromptHash,
    /// Tools hash was not 64 lowercase hex characters.
    InvalidToolsHash,
    /// Working directory reference was empty or contained control characters.
    InvalidCwd,
    /// A Session timestamp was negative or out of order.
    InvalidTimestamp,
    /// Session status and closed timestamp disagreed.
    InvalidStatus,
    /// Stored Session data was corrupt.
    Corrupt,
    /// Session storage was unavailable.
    Unavailable,
}

impl SessionLedgerError {
    /// Human-readable sanitized message for this failure.
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotFound => "session not found",
            Self::PreviousNotOpen => "previous session is not open",
            Self::DuplicateId => "session id already exists",
            Self::SessionIdUnchanged => "renewal session id must differ from previous session id",
            Self::SessionDirMismatch => {
                "renewal session directory must match previous session directory"
            }
            Self::InvalidId => "session id is invalid",
            Self::InvalidDroneId => "session drone id is invalid",
            Self::InvalidSessionDir => "session directory must be a single safe path component",
            Self::InvalidNativeSessionFile => "session file reference is invalid",
            Self::InvalidStamp => "session stamp must be 64 lowercase hex characters",
            Self::InvalidPromptHash => "session prompt hash must be 64 lowercase hex characters",
            Self::InvalidToolsHash => "session tools hash must be 64 lowercase hex characters",
            Self::InvalidCwd => "session working directory is invalid",
            Self::InvalidTimestamp => "session timestamp is invalid",
            Self::InvalidStatus => "session status is inconsistent",
            Self::Corrupt => "session record is corrupt",
            Self::Unavailable => "session storage is unavailable",
        }
    }
}

impl std::fmt::Display for SessionLedgerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for SessionLedgerError {}

/// Durable Session seam shared by the store and host services.
pub trait SessionLedger: Send + Sync {
    fn get_session(&self, id: &str) -> Result<Option<SessionRecord>, SessionLedgerError>;

    fn get_open_session_by_dir(
        &self,
        session_dir: &str,
    ) -> Result<Option<SessionRecord>, SessionLedgerError>;

    fn open_session(&self, record: OpenSessionRecord) -> Result<SessionRecord, SessionLedgerError>;

    fn renew_session(
        &self,
        renewal: RenewSessionRecord,
    ) -> Result<RenewSessionOutcome, SessionLedgerError>;
}

/// Generate a new Session identifier as a lowercase UUIDv7 string.
pub fn new_session_id() -> EntityId {
    Uuid::now_v7().to_string()
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn has_control(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn validate_reference(
    value: &str,
    empty_error: SessionLedgerError,
    invalid_error: SessionLedgerError,
) -> Result<(), SessionLedgerError> {
    if value.is_empty() {
        return Err(empty_error);
    }
    if has_control(value) {
        return Err(invalid_error);
    }
    Ok(())
}

/// Validate a Session id text reference.
pub fn validate_session_id(id: &str) -> Result<(), SessionLedgerError> {
    validate_reference(
        id,
        SessionLedgerError::InvalidId,
        SessionLedgerError::InvalidId,
    )
}

/// Validate that a Session directory is one safe path component.
pub fn validate_session_dir(session_dir: &str) -> Result<(), SessionLedgerError> {
    if session_dir.is_empty()
        || session_dir == "."
        || session_dir == ".."
        || session_dir
            .chars()
            .any(|ch| ch.is_control() || ch == '/' || ch == '\\')
    {
        return Err(SessionLedgerError::InvalidSessionDir);
    }
    Ok(())
}

/// Validate a 64-character lowercase hex digest.
pub fn validate_session_hash(
    value: &str,
    error: SessionLedgerError,
) -> Result<(), SessionLedgerError> {
    if valid_hash(value) {
        Ok(())
    } else {
        Err(error)
    }
}

trait CommonSessionFields {
    fn id(&self) -> &str;
    fn drone_id(&self) -> Option<&str>;
    fn session_dir(&self) -> &str;
    fn native_session_file(&self) -> &str;
    fn stamp(&self) -> &str;
    fn prompt_hash(&self) -> &str;
    fn tools_hash(&self) -> &str;
    fn cwd(&self) -> &str;
}

impl CommonSessionFields for SessionRecord {
    fn id(&self) -> &str {
        &self.id
    }

    fn drone_id(&self) -> Option<&str> {
        self.drone_id.as_deref()
    }

    fn session_dir(&self) -> &str {
        &self.session_dir
    }

    fn native_session_file(&self) -> &str {
        &self.native_session_file
    }

    fn stamp(&self) -> &str {
        &self.stamp
    }

    fn prompt_hash(&self) -> &str {
        &self.prompt_hash
    }

    fn tools_hash(&self) -> &str {
        &self.tools_hash
    }

    fn cwd(&self) -> &str {
        &self.cwd
    }
}

impl CommonSessionFields for OpenSessionRecord {
    fn id(&self) -> &str {
        &self.id
    }

    fn drone_id(&self) -> Option<&str> {
        self.drone_id.as_deref()
    }

    fn session_dir(&self) -> &str {
        &self.session_dir
    }

    fn native_session_file(&self) -> &str {
        &self.native_session_file
    }

    fn stamp(&self) -> &str {
        &self.stamp
    }

    fn prompt_hash(&self) -> &str {
        &self.prompt_hash
    }

    fn tools_hash(&self) -> &str {
        &self.tools_hash
    }

    fn cwd(&self) -> &str {
        &self.cwd
    }
}

impl CommonSessionFields for RenewSessionRecord {
    fn id(&self) -> &str {
        &self.id
    }

    fn drone_id(&self) -> Option<&str> {
        None
    }

    fn session_dir(&self) -> &str {
        &self.session_dir
    }

    fn native_session_file(&self) -> &str {
        &self.native_session_file
    }

    fn stamp(&self) -> &str {
        &self.stamp
    }

    fn prompt_hash(&self) -> &str {
        &self.prompt_hash
    }

    fn tools_hash(&self) -> &str {
        &self.tools_hash
    }

    fn cwd(&self) -> &str {
        &self.cwd
    }
}

fn validate_common_fields<T: CommonSessionFields>(fields: &T) -> Result<(), SessionLedgerError> {
    validate_session_id(fields.id())?;
    if let Some(drone_id) = fields.drone_id() {
        validate_reference(
            drone_id,
            SessionLedgerError::InvalidDroneId,
            SessionLedgerError::InvalidDroneId,
        )?;
    }
    validate_session_dir(fields.session_dir())?;
    validate_reference(
        fields.native_session_file(),
        SessionLedgerError::InvalidNativeSessionFile,
        SessionLedgerError::InvalidNativeSessionFile,
    )?;
    validate_session_hash(fields.stamp(), SessionLedgerError::InvalidStamp)?;
    validate_session_hash(fields.prompt_hash(), SessionLedgerError::InvalidPromptHash)?;
    validate_session_hash(fields.tools_hash(), SessionLedgerError::InvalidToolsHash)?;
    validate_reference(
        fields.cwd(),
        SessionLedgerError::InvalidCwd,
        SessionLedgerError::InvalidCwd,
    )?;
    Ok(())
}

/// Validate a new Session row before opening it.
pub fn validate_open_session_record(record: &OpenSessionRecord) -> Result<(), SessionLedgerError> {
    validate_common_fields(record)?;
    if record.created_at_ms < 0 {
        return Err(SessionLedgerError::InvalidTimestamp);
    }
    Ok(())
}

/// Validate renewal input before the store loads the previous row.
pub fn validate_renew_session_record(
    renewal: &RenewSessionRecord,
) -> Result<(), SessionLedgerError> {
    validate_session_id(&renewal.previous_session_id)?;
    validate_common_fields(renewal)?;
    if renewal.id == renewal.previous_session_id {
        return Err(SessionLedgerError::SessionIdUnchanged);
    }
    if renewal.created_at_ms < 0 {
        return Err(SessionLedgerError::InvalidTimestamp);
    }
    Ok(())
}

/// Validate a fully materialized Session row, including lifecycle consistency.
pub fn validate_session_record(record: &SessionRecord) -> Result<(), SessionLedgerError> {
    validate_common_fields(record)?;
    if record.created_at_ms < 0 || record.updated_at_ms < record.created_at_ms {
        return Err(SessionLedgerError::InvalidTimestamp);
    }
    match record.status {
        SessionRowStatus::Open => {
            if record.closed_at_ms.is_some() {
                return Err(SessionLedgerError::InvalidStatus);
            }
        }
        SessionRowStatus::Closed => match record.closed_at_ms {
            Some(closed_at_ms) if closed_at_ms >= record.created_at_ms => {}
            _ => return Err(SessionLedgerError::InvalidStatus),
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn open_record() -> OpenSessionRecord {
        OpenSessionRecord {
            id: "s1".to_string(),
            kind: SessionKind::Mind,
            drone_id: None,
            session_dir: "session-1".to_string(),
            native_session_file: "native.jsonl".to_string(),
            stamp: hash('a'),
            prompt_hash: hash('b'),
            tools_hash: hash('c'),
            cwd: "/tmp/work".to_string(),
            created_at_ms: 1000,
        }
    }

    #[test]
    fn new_session_id_is_lowercase_uuid_v7() {
        let id = new_session_id();
        assert_eq!(id, id.to_ascii_lowercase());
        let parsed = Uuid::parse_str(&id).expect("session id is a UUID");
        assert_eq!(parsed.get_version_num(), 7);
    }

    #[test]
    fn open_record_validation_accepts_well_formed_input() {
        assert_eq!(validate_open_session_record(&open_record()), Ok(()));
    }

    #[test]
    fn open_record_validation_rejects_unsafe_directories() {
        for dir in ["", ".", "..", "a/b", "a\\b", "bad\nname", "nul\0"] {
            let mut record = open_record();
            record.session_dir = dir.to_string();
            assert_eq!(
                validate_open_session_record(&record),
                Err(SessionLedgerError::InvalidSessionDir),
                "dir {dir:?}"
            );
        }
    }

    #[test]
    fn open_record_validation_rejects_bad_hashes_and_fields() {
        let mut record = open_record();
        record.stamp = "A".repeat(64);
        assert_eq!(
            validate_open_session_record(&record),
            Err(SessionLedgerError::InvalidStamp)
        );
        let mut record = open_record();
        record.prompt_hash = "b".repeat(63);
        assert_eq!(
            validate_open_session_record(&record),
            Err(SessionLedgerError::InvalidPromptHash)
        );
        let mut record = open_record();
        record.tools_hash = "g".repeat(64);
        assert_eq!(
            validate_open_session_record(&record),
            Err(SessionLedgerError::InvalidToolsHash)
        );
        let mut record = open_record();
        record.id = String::new();
        assert_eq!(
            validate_open_session_record(&record),
            Err(SessionLedgerError::InvalidId)
        );
        let mut record = open_record();
        record.cwd = "bad\0cwd".to_string();
        assert_eq!(
            validate_open_session_record(&record),
            Err(SessionLedgerError::InvalidCwd)
        );
        let mut record = open_record();
        record.native_session_file = String::new();
        assert_eq!(
            validate_open_session_record(&record),
            Err(SessionLedgerError::InvalidNativeSessionFile)
        );
        let mut record = open_record();
        record.created_at_ms = -1;
        assert_eq!(
            validate_open_session_record(&record),
            Err(SessionLedgerError::InvalidTimestamp)
        );
    }

    #[test]
    fn record_validation_checks_status_and_closed_at_consistency() {
        let record = SessionRecord {
            id: "s1".to_string(),
            kind: SessionKind::Mind,
            drone_id: None,
            session_dir: "session-1".to_string(),
            native_session_file: "native.jsonl".to_string(),
            stamp: hash('a'),
            prompt_hash: hash('b'),
            tools_hash: hash('c'),
            cwd: "/tmp/work".to_string(),
            status: SessionRowStatus::Open,
            created_at_ms: 1000,
            updated_at_ms: 1000,
            closed_at_ms: None,
        };
        assert_eq!(validate_session_record(&record), Ok(()));
        let mut invalid = record.clone();
        invalid.closed_at_ms = Some(1001);
        assert_eq!(
            validate_session_record(&invalid),
            Err(SessionLedgerError::InvalidStatus)
        );
        let mut closed = record.clone();
        closed.status = SessionRowStatus::Closed;
        assert_eq!(
            validate_session_record(&closed),
            Err(SessionLedgerError::InvalidStatus)
        );
        closed.closed_at_ms = Some(1000);
        assert_eq!(validate_session_record(&closed), Ok(()));
        closed.updated_at_ms = 999;
        assert_eq!(
            validate_session_record(&closed),
            Err(SessionLedgerError::InvalidTimestamp)
        );
    }

    #[test]
    fn renew_record_rejects_reused_previous_id() {
        let renewal = RenewSessionRecord {
            previous_session_id: "s1".to_string(),
            id: "s1".to_string(),
            kind: SessionKind::Mind,
            session_dir: "session-1".to_string(),
            native_session_file: "native.jsonl".to_string(),
            stamp: hash('a'),
            prompt_hash: hash('b'),
            tools_hash: hash('c'),
            cwd: "/tmp/work".to_string(),
            reason: SessionRenewedReason::PromptChanged,
            resume_failure: None,
            created_at_ms: 1000,
        };
        assert_eq!(
            validate_renew_session_record(&renewal),
            Err(SessionLedgerError::SessionIdUnchanged)
        );
    }

    #[test]
    fn renew_record_validation_accepts_optional_resume_failure() {
        let mut renewal = RenewSessionRecord {
            previous_session_id: "s1".to_string(),
            id: "s2".to_string(),
            kind: SessionKind::Mind,
            session_dir: "session-1".to_string(),
            native_session_file: "native.jsonl".to_string(),
            stamp: hash('a'),
            prompt_hash: hash('b'),
            tools_hash: hash('c'),
            cwd: "/tmp/work".to_string(),
            reason: SessionRenewedReason::PromptChanged,
            resume_failure: Some(SessionRenewedResumeFailure::ReportedFileMismatch),
            created_at_ms: 1000,
        };
        assert_eq!(validate_renew_session_record(&renewal), Ok(()));
        renewal.resume_failure = None;
        assert_eq!(validate_renew_session_record(&renewal), Ok(()));
    }

    #[test]
    fn errors_display_sanitized_messages() {
        assert_eq!(
            SessionLedgerError::InvalidSessionDir.to_string(),
            "session directory must be a single safe path component"
        );
        assert!(!SessionLedgerError::Corrupt.to_string().contains("SELECT"));
    }
}
