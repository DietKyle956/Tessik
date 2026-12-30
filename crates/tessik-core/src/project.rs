//! Pure Project validation (ADR 0012).
//!
//! Clock-free, filesystem-free, network-free validators for the Project
//! command surface: key grammar and the PERSONAL reservation, name bounds,
//! autonomy vocabulary parsing, Curved origin normalization, and the
//! personal-Project lock. Refusals carry stable contract error codes and
//! safe structured field details; messages never echo user input or leak
//! internals (CODING_STANDARDS). Store-level uniqueness checks (a key that
//! already exists in another row) remain a store concern.

use std::fmt;

use tessik_contract::{AutonomyLevel, ErrorCode, ErrorDetails, ProjectKind};

/// Reserved key of the seeded personal Project (ADR 0012).
pub const PERSONAL_PROJECT_KEY: &str = "PERSONAL";

/// Maximum character count of a Project display name.
///
/// ADR 0012 leaves the name unbounded in prose; this mirrors the card-title
/// display-name convention so both human-facing labels share one bound.
pub const PROJECT_NAME_MAX_CHARS: usize = 200;

/// Typed refusal from a Project validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectValidationError {
    /// The key was empty or whitespace-only.
    KeyEmpty,
    /// The key violated the `^[A-Z][A-Z0-9]{1,9}$` grammar.
    KeyInvalid,
    /// The reserved PERSONAL key was requested through a standard scope.
    KeyReservedPersonal,
    /// The name was empty or whitespace-only.
    NameEmpty,
    /// The name exceeded [`PROJECT_NAME_MAX_CHARS`] characters.
    NameTooLong,
    /// The autonomy spelling matched neither wire nor prose vocabulary.
    AutonomyUnknown,
    /// The Curved base URL was not an absolute HTTPS origin-form URL.
    CurvedBaseUrlInvalid,
    /// The Curved project key violated the Project-key grammar.
    CurvedProjectKeyInvalid,
    /// An enumerated mutation targeted the locked personal Project.
    PersonalProjectLocked {
        /// Machine-readable token of the refused setting.
        field: &'static str,
    },
    /// The update carried no mutable field.
    UpdateRequiresField,
}

impl ProjectValidationError {
    /// Stable contract error code for this refusal.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::PersonalProjectLocked { .. } => ErrorCode::PersonalProjectLocked,
            _ => ErrorCode::InvalidCommand,
        }
    }

    /// Safe structured field token identifying what was refused, if any.
    pub fn field(&self) -> Option<&'static str> {
        match self {
            Self::KeyEmpty | Self::KeyInvalid | Self::KeyReservedPersonal => Some("key"),
            Self::NameEmpty | Self::NameTooLong => Some("name"),
            Self::AutonomyUnknown => Some("autonomy"),
            Self::CurvedBaseUrlInvalid => Some("curvedBaseUrl"),
            Self::CurvedProjectKeyInvalid => Some("curvedProjectKey"),
            Self::PersonalProjectLocked { field } => Some(field),
            Self::UpdateRequiresField => None,
        }
    }

    /// Safe structured details for the contract `ErrorBody.details` slot.
    pub fn details(&self) -> Option<ErrorDetails> {
        self.field().map(|field| ErrorDetails {
            field: Some(field.to_string()),
            ..ErrorDetails::default()
        })
    }

    /// Human-readable safe message. Never echoes user input, internal paths,
    /// bodies, prompts, tokens, or secrets.
    pub fn message(&self) -> String {
        match self {
            Self::KeyEmpty => "project key must not be empty".to_string(),
            Self::KeyInvalid => {
                "project key must be 2-10 uppercase letters or digits starting with a letter"
                    .to_string()
            }
            Self::KeyReservedPersonal => {
                format!("project key {PERSONAL_PROJECT_KEY} is reserved for the personal project")
            }
            Self::NameEmpty => "project name must not be empty".to_string(),
            Self::NameTooLong => {
                format!("project name must be at most {PROJECT_NAME_MAX_CHARS} characters")
            }
            Self::AutonomyUnknown => {
                "autonomy must be one of ask, local_merge, open_pr".to_string()
            }
            Self::CurvedBaseUrlInvalid => {
                "curved base URL must be an https origin such as https://tracker.example.com"
                    .to_string()
            }
            Self::CurvedProjectKeyInvalid => {
                "curved project key must be 2-10 uppercase letters or digits starting with a letter"
                    .to_string()
            }
            Self::PersonalProjectLocked { field } => {
                format!("personal project is locked: {field} cannot be changed")
            }
            Self::UpdateRequiresField => "project update requires name or autonomy".to_string(),
        }
    }
}

impl fmt::Display for ProjectValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ProjectValidationError {}

/// Validated inputs ready for a store insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedNewProject {
    /// Grammar-checked, non-reserved uppercase key.
    pub key: String,
    /// Bounded display name exactly as supplied.
    pub name: String,
    /// Parsed autonomy level including the `open_pr` default.
    pub autonomy: AutonomyLevel,
}

/// Validated mutable fields of a Project update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedProjectUpdate {
    /// Replacement name when provided.
    pub name: Option<String>,
    /// Parsed replacement autonomy when provided.
    pub autonomy: Option<AutonomyLevel>,
}

/// Normalized Curved binding values ready for storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedCurvedBinding {
    /// HTTPS origin form of the supplied base URL.
    pub base_url: String,
    /// Grammar-checked Curved project key.
    pub project_key: String,
}

/// Whether a key satisfies the immutable Project-key grammar
/// `^[A-Z][A-Z0-9]{1,9}$`. Hand-rolled because the workspace carries no
/// regex dependency.
fn key_is_grammar_valid(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_uppercase() => {}
        _ => return false,
    }
    let mut len = 1usize;
    for c in chars {
        len += 1;
        if len > 10 {
            return false;
        }
        if !(c.is_ascii_uppercase() || c.is_ascii_digit()) {
            return false;
        }
    }
    len >= 2
}

fn validate_name(name: &str) -> Result<(), ProjectValidationError> {
    if name.trim().is_empty() {
        return Err(ProjectValidationError::NameEmpty);
    }
    if name.chars().count() > PROJECT_NAME_MAX_CHARS {
        return Err(ProjectValidationError::NameTooLong);
    }
    Ok(())
}

/// Parse the raw autonomy spelling from a command payload.
///
/// Accepts the canonical wire values (`ask`, `local_merge`, `open_pr`) and
/// their documented prose spellings (`ask`, `local-merge`, `open-pr`).
/// Matching is exact and lowercase: case variants, padding, and other
/// aliases are refused. An absent payload field selects
/// [`AutonomyLevel::default`] at the caller.
pub fn parse_autonomy_level(raw: &str) -> Result<AutonomyLevel, ProjectValidationError> {
    match raw {
        "ask" => Ok(AutonomyLevel::Ask),
        "local_merge" | "local-merge" => Ok(AutonomyLevel::LocalMerge),
        "open_pr" | "open-pr" => Ok(AutonomyLevel::OpenPr),
        _ => Err(ProjectValidationError::AutonomyUnknown),
    }
}

/// Validate a `create_project` payload. Checks run key, then name, then
/// autonomy so refusals are deterministic; the resolved values are returned
/// for the store insert. Commands always create standard Projects: the
/// personal Project is seeded once at startup (ADR 0002), which is why the
/// PERSONAL key is refused here. Validation inspects the given name; any
/// trimming or normalization for storage belongs to the caller.
pub fn validate_create_project(
    key: &str,
    name: &str,
    autonomy: Option<&str>,
) -> Result<ValidatedNewProject, ProjectValidationError> {
    if key.trim().is_empty() {
        return Err(ProjectValidationError::KeyEmpty);
    }
    if !key_is_grammar_valid(key) {
        return Err(ProjectValidationError::KeyInvalid);
    }
    if key == PERSONAL_PROJECT_KEY {
        return Err(ProjectValidationError::KeyReservedPersonal);
    }
    validate_name(name)?;
    let autonomy = match autonomy {
        None => Ok(AutonomyLevel::default()),
        Some(raw) => parse_autonomy_level(raw),
    }?;
    Ok(ValidatedNewProject {
        key: key.to_string(),
        name: name.to_string(),
        autonomy,
    })
}

/// Validate an `update_project` payload against the Project's current kind.
///
/// The personal Project refuses autonomy changes with a typed
/// `personal_project_locked` refusal; the ADR 0012 enumeration lists
/// key/kind/autonomy/binding/default-repo changes as refused while the
/// display name stays editable within the same bounds. Key and kind are
/// immutable and never appear in the payload; repository concerns belong to
/// the repository subsystem specification. An update carrying no mutable
/// field is refused rather than silently succeeding.
pub fn validate_update_project(
    current_kind: ProjectKind,
    name: Option<&str>,
    autonomy: Option<&str>,
) -> Result<ValidatedProjectUpdate, ProjectValidationError> {
    if current_kind == ProjectKind::Personal && autonomy.is_some() {
        return Err(ProjectValidationError::PersonalProjectLocked { field: "autonomy" });
    }
    if name.is_none() && autonomy.is_none() {
        return Err(ProjectValidationError::UpdateRequiresField);
    }
    if let Some(name) = name {
        validate_name(name)?;
    }
    let autonomy = match autonomy {
        Some(raw) => Some(parse_autonomy_level(raw)?),
        None => None,
    };
    Ok(ValidatedProjectUpdate {
        name: name.map(str::to_string),
        autonomy,
    })
}

/// Normalize a raw Curved base URL to its stored HTTPS origin form.
///
/// Surrounding ASCII whitespace is trimmed. The URL must be absolute with
/// an HTTPS scheme (matched case-insensitively), an origin-form authority
/// (userinfo forbidden), a valid DNS hostname (ASCII letters, digits,
/// hyphens, and dots; every label non-empty and without leading or trailing
/// hyphens), and an optional port of 1-65535 using digits only with no
/// leading zeros. The default https port disappears from the output and
/// hosts are lowercased. Anything beyond an optional single trailing slash
/// (deeper paths, query, fragment, IPv6 literals, percent-encoding) is
/// refused rather than silently truncated.
pub fn normalize_curved_base_url(raw: &str) -> Result<String, ProjectValidationError> {
    let invalid = || Err(ProjectValidationError::CurvedBaseUrlInvalid);
    let trimmed = raw.trim_matches(|c: char| c.is_ascii_whitespace());
    let rest = match strip_https_prefix(trimmed) {
        Some(rest) => rest,
        None => return invalid(),
    };
    // Origin form only: the authority plus at most a single trailing slash.
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if !(path.is_empty() || path == "/") || authority.is_empty() || authority.contains('@') {
        return invalid();
    }
    let (host, port_raw) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return invalid();
    }
    for label in host.split('.') {
        if label.is_empty() || label.starts_with('-') || label.ends_with('-') {
            return invalid();
        }
    }
    let mut port: Option<u16> = None;
    if let Some(raw_port) = port_raw {
        if raw_port.is_empty()
            || !raw_port.chars().all(|c| c.is_ascii_digit())
            || (raw_port.len() > 1 && raw_port.starts_with('0'))
        {
            return invalid();
        }
        let value: u32 = raw_port
            .parse()
            .map_err(|_| ProjectValidationError::CurvedBaseUrlInvalid)?;
        if value == 0 || value > 65535 {
            return invalid();
        }
        port = Some(value as u16);
    }
    let host = host.to_ascii_lowercase();
    Ok(match port {
        None | Some(443) => format!("https://{host}"),
        Some(value) => format!("https://{host}:{value}"),
    })
}

fn strip_https_prefix(value: &str) -> Option<&str> {
    const PREFIX: &str = "https://";
    if value.len() < PREFIX.len() {
        return None;
    }
    let (head, rest) = value.split_at(PREFIX.len());
    head.eq_ignore_ascii_case(PREFIX).then_some(rest)
}

/// Validate a `set_project_curved_binding` payload against the Project's
/// current kind. The lock runs first so the most specific refusal wins,
/// then the base URL normalizes to its origin, then the Curved project key
/// follows the Project-key grammar in the Curved namespace. The PERSONAL
/// reservation does not apply here: it guards Tessik's own Project keys,
/// not keys on a bound Curved instance.
pub fn validate_set_curved_binding(
    current_kind: ProjectKind,
    base_url: &str,
    project_key: &str,
) -> Result<ValidatedCurvedBinding, ProjectValidationError> {
    if current_kind == ProjectKind::Personal {
        return Err(ProjectValidationError::PersonalProjectLocked {
            field: "curvedBinding",
        });
    }
    let base_url = normalize_curved_base_url(base_url)?;
    if !key_is_grammar_valid(project_key) {
        return Err(ProjectValidationError::CurvedProjectKeyInvalid);
    }
    Ok(ValidatedCurvedBinding {
        base_url,
        project_key: project_key.to_string(),
    })
}

/// Validate a `clear_project_curved_binding` against the current kind.
/// Clearing an unbound standard Project stays an idempotent success.
pub fn validate_clear_curved_binding(
    current_kind: ProjectKind,
) -> Result<(), ProjectValidationError> {
    if current_kind == ProjectKind::Personal {
        return Err(ProjectValidationError::PersonalProjectLocked {
            field: "curvedBinding",
        });
    }
    Ok(())
}
