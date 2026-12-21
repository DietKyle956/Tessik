//! Pure resume-stamp computation, renewal reason classification, and native
//! OMP session file validation/ref resolution (ADR 0004).
//!
//! Nothing here touches launch state, keys, or untrusted diagnostics. Stamp
//! inputs are exactly the system prompt, the Session profile's built-in tool
//! allowlist and kind, and the normalized host tool surface.

use std::fmt;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use tessik_contract::{SessionKind, SessionRenewedReason};

use crate::omp::sha256_hex;
use crate::rpc::schema::canonical_json;

use super::profile::SessionProfile;

/// Maximum number of bytes read from the first line of a native session file.
const MAX_NATIVE_HEADER_BYTES: usize = 64 * 1024;

/// Typed failure while canonicalizing the resume stamp inputs.
///
/// Errors carry only an input index and a static reason; host tool content is
/// never formatted into a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeStampError {
    /// A host tool definition at `index` is not a supported shape.
    InvalidHostTool { index: usize, reason: &'static str },
    /// A host tool definition at `index` repeats a previously seen name.
    DuplicateHostTool { index: usize },
}

impl fmt::Display for ResumeStampError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHostTool { index, reason } => {
                write!(
                    formatter,
                    "invalid host tool definition at index {index}: {reason}"
                )
            }
            Self::DuplicateHostTool { index } => {
                write!(formatter, "duplicate host tool name at index {index}")
            }
        }
    }
}

impl std::error::Error for ResumeStampError {}

/// Canonical hashes over the resume-relevant Session inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeStamp {
    /// Lowercase hex SHA-256 over the full canonical stamp surface.
    pub stamp: String,
    /// Lowercase hex SHA-256 over the raw `system_prompt` UTF-8 bytes.
    pub prompt_hash: String,
    /// Lowercase hex SHA-256 over the canonical tool surface.
    pub tools_hash: String,
}

/// Compute the resume stamp for a Session.
///
/// Canonical format (compact JSON, object keys sorted recursively, no extra
/// whitespace):
///
/// * `prompt_hash = sha256_hex(system_prompt.as_bytes())` (raw prompt bytes,
///   not JSON-encoded).
/// * The built-in surface is `profile.builtin_tools()` sorted ascending
///   lexicographically as JSON strings.
/// * The host tool surface is each definition normalized to exactly
///   `{"name": <non-empty string>, "description": <string>, "parameters":
///   <JSON object>}`; extra fields are ignored. Definitions are sorted
///   ascending by `name` and duplicate names are rejected. Parameter object
///   keys are canonical-sorted recursively by `canonical_json`.
/// * `tools_hash = sha256_hex(canonical_json({"builtins": [...],
///   "hostTools": [...]}).as_bytes())`.
/// * `stamp = sha256_hex(canonical_json({"builtins": [...],
///   "hostTools": [...], "kind": kind.as_str(), "prompt": system_prompt})
///   .as_bytes())`.
///
/// The working directory and any dynamic or guidance text outside the prompt
/// and tool surface do not participate.
pub fn compute_resume_stamp(
    system_prompt: &str,
    profile: &SessionProfile,
    host_tools: &[Value],
) -> Result<ResumeStamp, ResumeStampError> {
    let mut builtins: Vec<&'static str> = profile.builtin_tools().to_vec();
    builtins.sort_unstable();

    struct NormalizedTool<'a> {
        name: &'a str,
        description: &'a str,
        parameters: &'a Value,
    }

    let mut normalized: Vec<NormalizedTool<'_>> = Vec::with_capacity(host_tools.len());
    let mut seen_names: Vec<&str> = Vec::with_capacity(host_tools.len());
    for (index, definition) in host_tools.iter().enumerate() {
        let object = definition
            .as_object()
            .ok_or(ResumeStampError::InvalidHostTool {
                index,
                reason: "definition must be a JSON object",
            })?;
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or(ResumeStampError::InvalidHostTool {
                index,
                reason: "name must be a non-empty string",
            })?;
        let description = object.get("description").and_then(Value::as_str).ok_or(
            ResumeStampError::InvalidHostTool {
                index,
                reason: "description must be a string",
            },
        )?;
        let parameters = object
            .get("parameters")
            .filter(|parameters| parameters.is_object())
            .ok_or(ResumeStampError::InvalidHostTool {
                index,
                reason: "parameters must be a JSON object",
            })?;
        if seen_names.contains(&name) {
            return Err(ResumeStampError::DuplicateHostTool { index });
        }
        seen_names.push(name);
        normalized.push(NormalizedTool {
            name,
            description,
            parameters,
        });
    }
    normalized.sort_by(|left, right| left.name.cmp(right.name));

    let host_tools_json: Vec<Value> = normalized
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
            })
        })
        .collect();
    let builtins_json: Vec<Value> = builtins.iter().map(|name| json!(name)).collect();

    let tools_surface = json!({
        "builtins": builtins_json,
        "hostTools": host_tools_json,
    });
    let tools_hash = sha256_hex(canonical_json(&tools_surface).as_bytes());

    let stamp_surface = json!({
        "builtins": builtins_json,
        "hostTools": host_tools_json,
        "kind": profile.kind().as_str(),
        "prompt": system_prompt,
    });
    let stamp = sha256_hex(canonical_json(&stamp_surface).as_bytes());
    let prompt_hash = sha256_hex(system_prompt.as_bytes());

    Ok(ResumeStamp {
        stamp,
        prompt_hash,
        tools_hash,
    })
}

/// Persisted resume state compared against a freshly computed [`ResumeStamp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredResumeState<'a> {
    pub stamp: &'a str,
    pub prompt_hash: &'a str,
    pub tools_hash: &'a str,
    pub kind: SessionKind,
    pub cwd: &'a str,
}

/// Result of inspecting a persisted native OMP session file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeFileStatus {
    Valid,
    Missing,
    Corrupt,
}

/// Classify why a Session needs renewal, if any.
///
/// Deterministic precedence:
///
/// 1. Kind mismatch -> [`SessionRenewedReason::ToolsChanged`].
/// 2. `prompt_hash` mismatch -> [`SessionRenewedReason::PromptChanged`].
/// 3. `tools_hash` mismatch -> [`SessionRenewedReason::ToolsChanged`].
/// 4. `cwd` mismatch -> [`SessionRenewedReason::WorktreeChanged`].
/// 5. Combined `stamp` mismatch with identical components ->
///    [`SessionRenewedReason::ToolsChanged`] (an inconsistent stored stamp
///    fails closed).
/// 6. Native file status: missing -> [`SessionRenewedReason::FileMissing`],
///    corrupt -> [`SessionRenewedReason::FileCorrupt`], valid -> `None`.
pub fn classify_renewal(
    stored: &StoredResumeState<'_>,
    current: &ResumeStamp,
    current_kind: SessionKind,
    current_cwd: &str,
    native_file: NativeFileStatus,
) -> Option<SessionRenewedReason> {
    if stored.kind != current_kind {
        return Some(SessionRenewedReason::ToolsChanged);
    }
    if stored.prompt_hash != current.prompt_hash {
        return Some(SessionRenewedReason::PromptChanged);
    }
    if stored.tools_hash != current.tools_hash {
        return Some(SessionRenewedReason::ToolsChanged);
    }
    if stored.cwd != current_cwd {
        return Some(SessionRenewedReason::WorktreeChanged);
    }
    if stored.stamp != current.stamp {
        return Some(SessionRenewedReason::ToolsChanged);
    }
    match native_file {
        NativeFileStatus::Missing => Some(SessionRenewedReason::FileMissing),
        NativeFileStatus::Corrupt => Some(SessionRenewedReason::FileCorrupt),
        NativeFileStatus::Valid => None,
    }
}

/// Inspect a persisted native OMP session file.
///
/// Missing paths (including dangling symlinks' targets, resolved through
/// `symlink_metadata` only for the final path) report
/// [`NativeFileStatus::Missing`]. Symlinks, directories, non-regular files,
/// unreadable files, empty files, malformed JSON, oversized headers (over
/// 64 KiB), or a header that is not a one-line JSON object with
/// `type == "session"` and a non-empty string `id` report
/// [`NativeFileStatus::Corrupt`]. Later JSONL lines are not inspected.
pub fn inspect_native_session_file(path: &Path) -> NativeFileStatus {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return NativeFileStatus::Missing;
        }
        Err(_) => return NativeFileStatus::Corrupt,
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return NativeFileStatus::Corrupt;
    }
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return NativeFileStatus::Corrupt,
    };
    let mut reader = io::BufReader::new(file);
    let mut header = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(_) => return NativeFileStatus::Corrupt,
        };
        if available.is_empty() {
            break;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map(|index| index + 1).unwrap_or(available.len());
        if header.len() + take > MAX_NATIVE_HEADER_BYTES {
            return NativeFileStatus::Corrupt;
        }
        header.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            break;
        }
    }
    let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(&header) else {
        return NativeFileStatus::Corrupt;
    };
    if object.get("type").and_then(Value::as_str) != Some("session") {
        return NativeFileStatus::Corrupt;
    }
    match object.get("id").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => NativeFileStatus::Valid,
        _ => NativeFileStatus::Corrupt,
    }
}

/// Typed failure from resolving or validating native session file references.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeFileRefError {
    /// The session directory is not a single safe path component.
    InvalidSessionDir,
    /// The stored TESSIK_HOME-relative reference is malformed or unsafe.
    InvalidStoredRef,
    /// The reported session file path is not direct child of the expected
    /// native session directory.
    InvalidReportedPath,
    /// The reported session file path resolves through a symlink.
    Symlink,
}

impl fmt::Display for NativeFileRefError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSessionDir => formatter.write_str("invalid session directory component"),
            Self::InvalidStoredRef => {
                formatter.write_str("invalid stored native session file reference")
            }
            Self::InvalidReportedPath => {
                formatter.write_str("invalid reported native session file path")
            }
            Self::Symlink => formatter.write_str("native session file path is a symlink"),
        }
    }
}

impl std::error::Error for NativeFileRefError {}

fn is_safe_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch == '\0' || ch.is_control())
}

fn is_safe_jsonl_filename(value: &str) -> bool {
    is_safe_component(value) && value.ends_with(".jsonl") && value.len() > ".jsonl".len()
}

/// Returns true when an absolute reported path contains an empty path segment
/// produced by repeated or trailing separators.
///
/// Windows accepts both `/` and `\` as separators and allows a leading `\\`
/// for UNC and verbatim prefixes; any other repeated separator makes the
/// reported string non-canonical and is rejected. On Unix only `/` separates
/// components.
fn has_redundant_separator(reported: &str) -> bool {
    #[cfg(windows)]
    let start = {
        if let Some(rest) = reported.strip_prefix("\\\\") {
            if rest.starts_with('/') || rest.starts_with('\\') {
                return true;
            }
            2
        } else {
            0
        }
    };
    #[cfg(not(windows))]
    let start = 0;
    let is_separator = |ch: char| ch == '/' || (cfg!(windows) && ch == '\\');
    let mut previous_was_separator = false;
    for ch in reported[start..].chars() {
        if is_separator(ch) {
            if previous_was_separator {
                return true;
            }
            previous_was_separator = true;
        } else {
            previous_was_separator = false;
        }
    }
    false
}

/// Resolve a stored native session reference to a path under `tessik_home`.
///
/// The stored reference format is exactly
/// `sessions/<session_dir>/omp/<filename>.jsonl`, where every component is
/// single, safe, and relative (no absolute paths, `.`, `..`, backslashes,
/// NUL, control characters, or extra components).
pub fn resolve_native_session_file(
    tessik_home: &Path,
    session_dir: &str,
    stored_ref: &str,
) -> Result<PathBuf, NativeFileRefError> {
    if !is_safe_component(session_dir) {
        return Err(NativeFileRefError::InvalidSessionDir);
    }
    if stored_ref.is_empty()
        || stored_ref.starts_with('/')
        || stored_ref.contains('\\')
        || stored_ref.chars().any(|ch| ch == '\0' || ch.is_control())
        || Path::new(stored_ref).is_absolute()
    {
        return Err(NativeFileRefError::InvalidStoredRef);
    }
    let components: Vec<&str> = stored_ref.split('/').collect();
    if components.len() != 4
        || components[0] != "sessions"
        || components[1] != session_dir
        || components[2] != "omp"
        || !is_safe_jsonl_filename(components[3])
    {
        return Err(NativeFileRefError::InvalidStoredRef);
    }
    Ok(tessik_home.join(stored_ref))
}

/// Validate the absolute session file path reported by OMP `get_state` and
/// return its normalized stored reference.
///
/// The reported path must be absolute, use native path syntax (single
/// separators outside a leading Windows UNC/verbatim prefix), have no `.`/`..`
/// components, no NUL or control characters, and name a direct `.jsonl` child
/// of `<tessik_home>/sessions/<session_dir>/omp`. The final filename must be
/// a single safe component (no `/` or `\`). Parent directories are compared
/// after canonicalization so tempdir/macOS symlink prefixes and Windows
/// canonical `\\?\` prefixes compare consistently. An existing symlink at the
/// reported path is rejected; a file that does not exist yet is accepted. The
/// returned format is `sessions/<session_dir>/omp/<filename>` with `/`
/// separators on every platform.
pub fn stored_native_file_ref(
    tessik_home: &Path,
    session_dir: &str,
    reported_session_file: &str,
) -> Result<String, NativeFileRefError> {
    if !is_safe_component(session_dir) {
        return Err(NativeFileRefError::InvalidSessionDir);
    }
    if reported_session_file.is_empty()
        || reported_session_file.ends_with('/')
        || reported_session_file.ends_with('\\')
        || reported_session_file
            .chars()
            .any(|ch| ch == '\0' || ch.is_control())
        || has_redundant_separator(reported_session_file)
    {
        return Err(NativeFileRefError::InvalidReportedPath);
    }
    let reported = Path::new(reported_session_file);
    if !reported.is_absolute() {
        return Err(NativeFileRefError::InvalidReportedPath);
    }
    if reported
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return Err(NativeFileRefError::InvalidReportedPath);
    }
    let file_name = reported
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_safe_jsonl_filename(name))
        .ok_or(NativeFileRefError::InvalidReportedPath)?;
    let parent = reported
        .parent()
        .ok_or(NativeFileRefError::InvalidReportedPath)?;

    let expected_parent = tessik_home.join("sessions").join(session_dir).join("omp");
    let expected_canonical =
        fs::canonicalize(&expected_parent).map_err(|_| NativeFileRefError::InvalidReportedPath)?;
    let parent_canonical =
        fs::canonicalize(parent).map_err(|_| NativeFileRefError::InvalidReportedPath)?;
    if parent_canonical != expected_canonical {
        return Err(NativeFileRefError::InvalidReportedPath);
    }

    match fs::symlink_metadata(reported) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(NativeFileRefError::Symlink);
            }
            if !metadata.is_file() {
                return Err(NativeFileRefError::InvalidReportedPath);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(NativeFileRefError::InvalidReportedPath),
    }

    Ok(format!("sessions/{session_dir}/omp/{file_name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    /// Independently computed with `printf '%s' '<canonical>' | sha256sum`.
    const KNOWN_PROMPT_HASH: &str =
        "4649cf9d91f0d594feef8c7e0df9527cbf4592724d29fe7ccdbb0f785bde5326";
    const KNOWN_TOOLS_HASH: &str =
        "ba025da49261e2e11e9b75ea7f92d14f39d7402a8f54f40cd44251cccce30d2d";
    const KNOWN_STAMP: &str = "7dcbc15c221f3aa8906aeb3810bab0fef87d38610f7c111ce1ff893ac5475f4b";

    fn search_tool() -> Value {
        json!({
            "name": "search",
            "description": "Run a query",
            "parameters": {
                "type": "object",
                "required": ["q"],
                "properties": {"q": {"type": "string"}},
            },
        })
    }

    #[test]
    fn resume_stamp_matches_independent_known_good_vectors() {
        let profile = SessionProfile::drone();
        let stamp = compute_resume_stamp("You are a drone.", &profile, &[search_tool()]).unwrap();
        assert_eq!(stamp.prompt_hash, KNOWN_PROMPT_HASH);
        assert_eq!(stamp.tools_hash, KNOWN_TOOLS_HASH);
        assert_eq!(stamp.stamp, KNOWN_STAMP);
        // Lowercase hex SHA-256.
        assert_eq!(stamp.stamp.len(), 64);
        assert!(
            stamp
                .stamp
                .chars()
                .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
        );
    }

    #[test]
    fn resume_stamp_is_order_invariant_for_tools_and_parameter_keys() {
        let profile = SessionProfile::drone();
        let base = compute_resume_stamp("prompt", &profile, &[search_tool()]).unwrap();

        let reordered = compute_resume_stamp(
            "prompt",
            &profile,
            &[json!({
                "parameters": {
                    "properties": {"q": {"type": "string"}},
                    "required": ["q"],
                    "type": "object",
                },
                "description": "Run a query",
                "name": "search",
            })],
        )
        .unwrap();
        assert_eq!(base.tools_hash, reordered.tools_hash);
        assert_eq!(base.stamp, reordered.stamp);

        let alpha = json!({"name": "alpha", "description": "A", "parameters": {"b": 1, "a": 2}});
        let beta = json!({"name": "beta", "description": "B", "parameters": {}});
        let first_order =
            compute_resume_stamp("p", &profile, &[alpha.clone(), beta.clone()]).unwrap();
        let second_order = compute_resume_stamp("p", &profile, &[beta, alpha]).unwrap();
        assert_eq!(first_order.tools_hash, second_order.tools_hash);
        assert_eq!(first_order.stamp, second_order.stamp);
    }

    #[test]
    fn resume_stamp_ignores_extra_host_tool_fields() {
        let profile = SessionProfile::drone();
        let plain = compute_resume_stamp("prompt", &profile, &[search_tool()]).unwrap();
        let mut extended = search_tool();
        extended["unexpected"] = json!({"ignored": true});
        extended["schemaHash"] = json!("ignored");
        let with_extra = compute_resume_stamp("prompt", &profile, &[extended]).unwrap();
        assert_eq!(plain, with_extra);
    }

    #[test]
    fn resume_stamp_changes_with_prompt_tools_and_kind() {
        let drone = SessionProfile::drone();
        let mind = SessionProfile::mind();
        let base = compute_resume_stamp("prompt", &drone, &[search_tool()]).unwrap();

        let prompt_changed =
            compute_resume_stamp("other prompt", &drone, &[search_tool()]).unwrap();
        assert_ne!(base.prompt_hash, prompt_changed.prompt_hash);
        assert_eq!(base.tools_hash, prompt_changed.tools_hash);
        assert_ne!(base.stamp, prompt_changed.stamp);

        let mut tool = search_tool();
        tool["description"] = json!("Different");
        let tools_changed = compute_resume_stamp("prompt", &drone, &[tool]).unwrap();
        assert_eq!(base.prompt_hash, tools_changed.prompt_hash);
        assert_ne!(base.tools_hash, tools_changed.tools_hash);
        assert_ne!(base.stamp, tools_changed.stamp);

        let mut params_changed_tool = search_tool();
        params_changed_tool["parameters"]["required"] = json!([]);
        let params_changed =
            compute_resume_stamp("prompt", &drone, &[params_changed_tool]).unwrap();
        assert_ne!(base.tools_hash, params_changed.tools_hash);

        let kind_changed = compute_resume_stamp("prompt", &mind, &[search_tool()]).unwrap();
        assert_eq!(base.prompt_hash, kind_changed.prompt_hash);
        assert_ne!(base.tools_hash, kind_changed.tools_hash);
        assert_ne!(base.stamp, kind_changed.stamp);
    }

    #[test]
    fn resume_stamp_rejects_invalid_and_duplicate_host_tools() {
        let profile = SessionProfile::drone();
        let invalid_inputs = [
            vec![json!("not an object")],
            vec![json!({"description": "d", "parameters": {}})],
            vec![json!({"name": "", "description": "d", "parameters": {}})],
            vec![json!({"name": 7, "description": "d", "parameters": {}})],
            vec![json!({"name": "t", "parameters": {}})],
            vec![json!({"name": "t", "description": 1, "parameters": {}})],
            vec![json!({"name": "t", "description": "d"})],
            vec![json!({"name": "t", "description": "d", "parameters": []})],
        ];
        for input in invalid_inputs {
            let error = compute_resume_stamp("prompt", &profile, &input).unwrap_err();
            assert!(
                matches!(error, ResumeStampError::InvalidHostTool { .. }),
                "{error:?}"
            );
        }
        let duplicate =
            compute_resume_stamp("prompt", &profile, &[search_tool(), search_tool()]).unwrap_err();
        assert!(matches!(
            duplicate,
            ResumeStampError::DuplicateHostTool { index: 1 }
        ));
    }

    fn sample_stamp() -> ResumeStamp {
        compute_resume_stamp("prompt", &SessionProfile::drone(), &[search_tool()]).unwrap()
    }

    #[test]
    fn classify_renewal_covers_every_reason_and_precedence() {
        let current = sample_stamp();
        let stored = StoredResumeState {
            stamp: &current.stamp,
            prompt_hash: &current.prompt_hash,
            tools_hash: &current.tools_hash,
            kind: SessionKind::Drone,
            cwd: "/work",
        };
        assert_eq!(
            classify_renewal(
                &stored,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Valid
            ),
            None
        );
        assert_eq!(
            classify_renewal(
                &stored,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Missing
            ),
            Some(SessionRenewedReason::FileMissing)
        );
        assert_eq!(
            classify_renewal(
                &stored,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Corrupt
            ),
            Some(SessionRenewedReason::FileCorrupt)
        );
        // Kind mismatch wins over prompt mismatch.
        let mut kind_mismatch = stored;
        kind_mismatch.kind = SessionKind::Mind;
        kind_mismatch.prompt_hash = "other";
        assert_eq!(
            classify_renewal(
                &kind_mismatch,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Missing
            ),
            Some(SessionRenewedReason::ToolsChanged)
        );
        // Prompt mismatch wins over tools mismatch and cwd mismatch.
        let mut prompt_mismatch = stored;
        prompt_mismatch.prompt_hash = "other";
        prompt_mismatch.tools_hash = "other";
        prompt_mismatch.cwd = "/elsewhere";
        assert_eq!(
            classify_renewal(
                &prompt_mismatch,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Missing
            ),
            Some(SessionRenewedReason::PromptChanged)
        );
        // Tools mismatch wins over cwd mismatch.
        let mut tools_mismatch = stored;
        tools_mismatch.tools_hash = "other";
        tools_mismatch.cwd = "/elsewhere";
        assert_eq!(
            classify_renewal(
                &tools_mismatch,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Corrupt
            ),
            Some(SessionRenewedReason::ToolsChanged)
        );
        // Cwd mismatch is WorktreeChanged, not stamp inconsistency.
        let mut cwd_mismatch = stored;
        cwd_mismatch.cwd = "/elsewhere";
        assert_eq!(
            classify_renewal(
                &cwd_mismatch,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Missing
            ),
            Some(SessionRenewedReason::WorktreeChanged)
        );
        // Identical components but stale combined stamp fails closed.
        let mut stamp_mismatch = stored;
        stamp_mismatch.stamp = "stale";
        assert_eq!(
            classify_renewal(
                &stamp_mismatch,
                &current,
                SessionKind::Drone,
                "/work",
                NativeFileStatus::Missing
            ),
            Some(SessionRenewedReason::ToolsChanged)
        );
    }

    #[test]
    fn inspect_native_session_file_accepts_valid_header_and_rejects_corrupt_shapes() {
        let dir = tempdir().unwrap();
        let valid = dir.path().join("valid.jsonl");
        fs::write(
            &valid,
            "{\"type\":\"session\",\"id\":\"standin-native-1\",\"cwd\":\"/w\"}\n{\"type\":\"message\"}\n",
        )
        .unwrap();
        assert_eq!(inspect_native_session_file(&valid), NativeFileStatus::Valid);

        assert_eq!(
            inspect_native_session_file(&dir.path().join("missing.jsonl")),
            NativeFileStatus::Missing
        );

        let empty = dir.path().join("empty.jsonl");
        fs::write(&empty, "").unwrap();
        assert_eq!(
            inspect_native_session_file(&empty),
            NativeFileStatus::Corrupt
        );

        let malformed = dir.path().join("malformed.jsonl");
        fs::write(&malformed, "{not json}\n").unwrap();
        assert_eq!(
            inspect_native_session_file(&malformed),
            NativeFileStatus::Corrupt
        );

        for (name, content) in [
            ("wrong-type.jsonl", "{\"type\":\"other\",\"id\":\"x\"}\n"),
            ("missing-type.jsonl", "{\"id\":\"x\"}\n"),
            ("missing-id.jsonl", "{\"type\":\"session\"}\n"),
            ("empty-id.jsonl", "{\"type\":\"session\",\"id\":\"\"}\n"),
            ("number-id.jsonl", "{\"type\":\"session\",\"id\":7}\n"),
            ("array-header.jsonl", "[\"session\"]\n"),
        ] {
            let path = dir.path().join(name);
            fs::write(&path, content).unwrap();
            assert_eq!(
                inspect_native_session_file(&path),
                NativeFileStatus::Corrupt,
                "{name}"
            );
        }

        let oversized = dir.path().join("oversized.jsonl");
        let padding = "x".repeat(MAX_NATIVE_HEADER_BYTES + 16);
        fs::write(
            &oversized,
            format!("{{\"type\":\"session\",\"id\":\"{padding}\"}}\n"),
        )
        .unwrap();
        assert_eq!(
            inspect_native_session_file(&oversized),
            NativeFileStatus::Corrupt
        );

        let directory = dir.path().join("dir.jsonl");
        fs::create_dir(&directory).unwrap();
        assert_eq!(
            inspect_native_session_file(&directory),
            NativeFileStatus::Corrupt
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let target = dir.path().join("target.jsonl");
            fs::write(&target, "{\"type\":\"session\",\"id\":\"x\"}\n").unwrap();
            let link = dir.path().join("link.jsonl");
            symlink(&target, &link).unwrap();
            assert_eq!(
                inspect_native_session_file(&link),
                NativeFileStatus::Corrupt
            );
        }
    }

    #[test]
    fn resolve_native_session_file_accepts_canonical_and_rejects_unsafe_refs() {
        let home = PathBuf::from("/tmp/tessik-home");
        let expected = home.join("sessions/s1/omp/native-1.jsonl");
        assert_eq!(
            resolve_native_session_file(&home, "s1", "sessions/s1/omp/native-1.jsonl").unwrap(),
            expected
        );

        let bad_session_dirs = ["", ".", "..", "a/b", "a\\b", "a\0b", "a\nb"];
        for session_dir in bad_session_dirs {
            assert_eq!(
                resolve_native_session_file(&home, session_dir, "sessions/s1/omp/n.jsonl"),
                Err(NativeFileRefError::InvalidSessionDir),
                "{session_dir:?}"
            );
        }

        let bad_refs = [
            "",
            "/sessions/s1/omp/n.jsonl",
            "sessions/s1/omp/n.jsonl/",
            "sessions/s1/omp/../n.jsonl",
            "sessions/s1/omp/./n.jsonl",
            "sessions/s1/omp/sub/n.jsonl",
            "sessions/s2/omp/n.jsonl",
            "sessions/s1/other/n.jsonl",
            "Sessions/s1/omp/n.jsonl",
            "sessions\\s1\\omp\\n.jsonl",
            "sessions/s1/omp/n.txt",
            "sessions/s1/omp/.jsonl",
            "sessions/s1/omp/\u{0}n.jsonl",
            "sessions/s1/omp/n\n.jsonl",
            "sessions//omp/n.jsonl",
        ];
        for stored_ref in bad_refs {
            assert_eq!(
                resolve_native_session_file(&home, "s1", stored_ref),
                Err(NativeFileRefError::InvalidStoredRef),
                "{stored_ref:?}"
            );
        }
    }

    #[test]
    fn stored_native_file_ref_accepts_direct_children_and_rejects_unsafe_paths() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let parent = home.join("sessions/s1/omp");
        fs::create_dir_all(&parent).unwrap();
        let existing = parent.join("native-1.jsonl");
        fs::write(&existing, "{\"type\":\"session\",\"id\":\"x\"}\n").unwrap();

        let reported = existing.to_string_lossy().into_owned();
        assert_eq!(
            stored_native_file_ref(&home, "s1", &reported).unwrap(),
            "sessions/s1/omp/native-1.jsonl"
        );
        // Not-yet-materialized file is allowed.
        let future = parent.join("native-2.jsonl");
        assert_eq!(
            stored_native_file_ref(&home, "s1", &future.to_string_lossy()).unwrap(),
            "sessions/s1/omp/native-2.jsonl"
        );

        for session_dir in ["", ".", "..", "a/b", "a\\b"] {
            assert_eq!(
                stored_native_file_ref(&home, session_dir, &reported),
                Err(NativeFileRefError::InvalidSessionDir)
            );
        }

        let wrong_parent = home.join("sessions/s2/omp");
        fs::create_dir_all(&wrong_parent).unwrap();
        let wrong = wrong_parent.join("native-1.jsonl");
        fs::write(&wrong, "{}\n").unwrap();
        let deep_dir = parent.join("sub");
        fs::create_dir_all(&deep_dir).unwrap();
        let deep = deep_dir.join("native-1.jsonl");
        fs::write(&deep, "{}\n").unwrap();

        let bad_reported = [
            "relative/path.jsonl".to_string(),
            existing
                .with_file_name("native.txt")
                .to_string_lossy()
                .into_owned(),
            parent.join(".jsonl").to_string_lossy().into_owned(),
            parent
                .join("..")
                .join("x.jsonl")
                .to_string_lossy()
                .into_owned(),
            format!(
                "{}/../omp/native-1.jsonl",
                home.join("sessions/s1").display()
            ),
            format!("{}\\\\native-1.jsonl", parent.display()),
            format!("{}", parent.join("native-1.jsonl").display()) + "/",
            wrong.to_string_lossy().into_owned(),
            deep.to_string_lossy().into_owned(),
            existing
                .to_string_lossy()
                .into_owned()
                .replace("native-1.jsonl", "n\u{0}.jsonl"),
        ];
        for reported in bad_reported {
            assert_eq!(
                stored_native_file_ref(&home, "s1", &reported),
                Err(NativeFileRefError::InvalidReportedPath),
                "{reported:?}"
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = parent.join("native-link.jsonl");
            symlink(&existing, &link).unwrap();
            assert_eq!(
                stored_native_file_ref(&home, "s1", &link.to_string_lossy()),
                Err(NativeFileRefError::Symlink)
            );
        }
    }
}
