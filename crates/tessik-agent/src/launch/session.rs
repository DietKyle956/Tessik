//! Per-Session paths and fail-closed filesystem preparation (ADR 0004, 0011).
//!
//! Every directory under `<TESSIK_HOME>` prepared here is `0700`, every
//! managed file is `0600`, symlinks and wrong-owner paths are refused before
//! writing, and the normalized transcript is append-only (never truncated).
//! Non-Unix owner-only enforcement is unavailable and fails closed with
//! [`LaunchError::OwnerOnlyUnsupported`], matching the Hub home pattern.

use std::fs;
use std::path::{Path, PathBuf};

use tessik_contract::{SessionEvent, SessionKind};

use crate::launch::LaunchError;
use crate::launch::overlay::SessionOverlay;
use crate::launch::profile::{SessionModel, SessionProfile};

/// Absolute managed paths for one Session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPaths {
    /// `<TESSIK_HOME>/sessions/<id>`.
    pub session_root: PathBuf,
    /// `<TESSIK_HOME>/sessions/<id>/omp`.
    pub native_session_dir: PathBuf,
    /// `<TESSIK_HOME>/sessions/<id>/transcript.jsonl`.
    pub transcript_path: PathBuf,
    /// `<TESSIK_HOME>/omp/sessions/<id>`.
    pub omp_session_dir: PathBuf,
    /// `<TESSIK_HOME>/omp/sessions/<id>/home`.
    pub home: PathBuf,
    /// `<home>/.omp/agent`.
    pub coding_agent_dir: PathBuf,
    /// `<home>/system-prompt.md`.
    pub prompt_path: PathBuf,
    /// `<home>/config-overlay.yaml`.
    pub overlay_path: PathBuf,
    /// `<home>/cwd` neutral scratch directory for Mind Sessions.
    pub scratch_cwd: PathBuf,
}

impl SessionPaths {
    /// Derive all absolute Session paths from an absolute `tessik_home` and a
    /// validated single-component `session_id`.
    pub fn for_session(tessik_home: &Path, session_id: &str) -> Result<Self, LaunchError> {
        validate_session_id(session_id)?;
        if !tessik_home.is_absolute() {
            return Err(LaunchError::InvalidPath {
                path: tessik_home.to_path_buf(),
                reason: "TESSIK_HOME must be absolute",
            });
        }
        if tessik_home.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(LaunchError::InvalidPath {
                path: tessik_home.to_path_buf(),
                reason: "path contains a NUL byte",
            });
        }

        let session_root = tessik_home.join("sessions").join(session_id);
        let native_session_dir = session_root.join("omp");
        let transcript_path = session_root.join("transcript.jsonl");
        let omp_session_dir = tessik_home.join("omp").join("sessions").join(session_id);
        let home = omp_session_dir.join("home");
        let coding_agent_dir = home.join(".omp").join("agent");
        let prompt_path = home.join("system-prompt.md");
        let overlay_path = home.join("config-overlay.yaml");
        let scratch_cwd = home.join("cwd");

        Ok(Self {
            session_root,
            native_session_dir,
            transcript_path,
            omp_session_dir,
            home,
            coding_agent_dir,
            prompt_path,
            overlay_path,
            scratch_cwd,
        })
    }
}

/// Whether a normalized Session event belongs in the persisted app-owned
/// transcript rather than only in the ephemeral live stream (ADR 0004).
pub fn is_persisted_transcript_event(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::UserMessage(_)
            | SessionEvent::AssistantMessage(_)
            | SessionEvent::ToolCallStarted(_)
            | SessionEvent::ToolCallFinished(_)
            | SessionEvent::TurnFailed(_)
            | SessionEvent::ContextCompacted(_)
            | SessionEvent::ModelChanged(_)
            | SessionEvent::Notice(_)
    )
}

/// Append persisted normalized Session events to the Session transcript as
/// compact single-line JSONL records, returning how many were written.
///
/// Live-only events are filtered out. Every persisted event is serialized
/// before any filesystem mutation, so a serialization failure writes nothing.
/// All persisted lines are appended in one `O_NOFOLLOW` append-only write and
/// flush after ensuring the Session root directory is `0700` and the
/// transcript file is `0600` (ADR 0004, 0011).
pub fn append_transcript_events(
    paths: &SessionPaths,
    events: &[SessionEvent],
) -> Result<usize, LaunchError> {
    let mut payload = String::new();
    let mut count = 0usize;
    for event in events {
        if !is_persisted_transcript_event(event) {
            continue;
        }
        let mut line =
            serde_json::to_string(event).map_err(|_| LaunchError::TranscriptSerialization)?;
        line.push('\n');
        payload.push_str(&line);
        count += 1;
    }
    if count == 0 {
        return Ok(0);
    }

    #[cfg(unix)]
    {
        ensure_transcript_root(&paths.session_root)?;
        append_managed_file(&paths.transcript_path, payload.as_bytes())?;
        Ok(count)
    }
    #[cfg(not(unix))]
    {
        let _ = (paths, payload);
        Err(LaunchError::OwnerOnlyUnsupported)
    }
}

/// Append one persisted normalized Session event to the Session transcript as
/// a compact single-line JSONL record.
///
/// Live-only events return `Ok(false)` and touch nothing. Persisted events are
/// appended with `O_NOFOLLOW` and no truncation after ensuring the Session root
/// directory is `0700` and the transcript file is `0600` (ADR 0004, 0011).
pub fn append_transcript_event(
    paths: &SessionPaths,
    event: &SessionEvent,
) -> Result<bool, LaunchError> {
    Ok(append_transcript_events(paths, std::slice::from_ref(event))? > 0)
}

/// Inputs required to prepare one isolated Session.
#[derive(Debug, Clone)]
pub struct SessionRequest<'a> {
    /// Absolute Hub state home (`TESSIK_HOME`).
    pub tessik_home: &'a Path,
    /// Single safe path component identifying the Session.
    pub session_id: &'a str,
    /// Mind or Drone profile.
    pub profile: SessionProfile,
    /// Validated model selection.
    pub model: SessionModel,
    /// Static system prompt written to `<home>/system-prompt.md`.
    pub system_prompt: &'a str,
    /// Existing absolute worktree directory required for a Drone Session;
    /// must be absent for a Mind Session.
    pub drone_cwd: Option<&'a Path>,
    /// Optional Drone entity id linked to a Drone Session row. `None` is
    /// allowed; when present it must be non-empty with no control characters.
    pub drone_id: Option<&'a str>,
}

impl<'a> SessionRequest<'a> {
    /// Construct a Session request; `model` accepts an owned [`SessionModel`]
    /// or a reference to one.
    pub fn new(
        tessik_home: &'a Path,
        session_id: &'a str,
        profile: SessionProfile,
        model: impl Into<SessionModel>,
        system_prompt: &'a str,
        drone_cwd: Option<&'a Path>,
    ) -> Self {
        Self {
            tessik_home,
            session_id,
            profile,
            model: model.into(),
            system_prompt,
            drone_cwd,
            drone_id: None,
        }
    }

    /// Attach or clear the optional Drone entity id for this Session.
    pub fn with_drone_id(mut self, drone_id: Option<&'a str>) -> Self {
        self.drone_id = drone_id;
        self
    }
}

/// A fully prepared isolated Session with its directories, files, and strict
/// overlay written on disk. Contains no provider key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSession {
    paths: SessionPaths,
    cwd: PathBuf,
    profile: SessionProfile,
    model: SessionModel,
    overlay: SessionOverlay,
    overlay_yaml: String,
}

impl PreparedSession {
    /// Absolute managed Session paths.
    pub fn paths(&self) -> &SessionPaths {
        &self.paths
    }

    /// Child working directory: neutral scratch cwd for Mind, worktree for
    /// Drone.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Session profile (built-in tools and compaction defaults).
    pub fn profile(&self) -> &SessionProfile {
        &self.profile
    }

    /// Validated Session model selection.
    pub fn model(&self) -> &SessionModel {
        &self.model
    }

    /// Typed strict overlay written to `paths.overlay_path`.
    pub fn overlay(&self) -> &SessionOverlay {
        &self.overlay
    }

    /// Rendered deterministic overlay YAML written to disk.
    pub fn overlay_yaml(&self) -> &str {
        &self.overlay_yaml
    }

    /// Replace the prepared model selection and rewrite the strict overlay
    /// when the rendered overlay changes.
    ///
    /// Validation runs before any filesystem mutation or state change. On
    /// Unix the overlay file is rewritten through the same owner-only
    /// fail-closed file boundary used by Session preparation after
    /// re-validating the Session home directory. Non-Unix platforms fail
    /// closed with [`LaunchError::OwnerOnlyUnsupported`] when the overlay
    /// must be rewritten.
    pub fn update_model(&mut self, model: SessionModel) -> Result<(), LaunchError> {
        model.validate()?;
        let overlay = SessionOverlay::for_session(&self.profile, &model);
        let overlay_yaml = overlay.render_yaml();
        if overlay != self.overlay {
            #[cfg(unix)]
            {
                ensure_owned_dir(&self.paths.home)?;
                write_managed_file(&self.paths.overlay_path, overlay_yaml.as_bytes())?;
                self.overlay = overlay;
                self.overlay_yaml = overlay_yaml;
            }
            #[cfg(not(unix))]
            {
                let _ = overlay_yaml;
                return Err(LaunchError::OwnerOnlyUnsupported);
            }
        }
        self.model = model;
        Ok(())
    }
}

/// Validate one Session id as a single safe path component.
///
/// Rejects empty ids, `.`, `..`, `/` and `\` separators, NUL, and control
/// characters.
pub fn validate_session_id(session_id: &str) -> Result<(), LaunchError> {
    if session_id.is_empty()
        || session_id == "."
        || session_id == ".."
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains('\0')
        || session_id.chars().any(char::is_control)
    {
        return Err(LaunchError::InvalidSessionId);
    }
    Ok(())
}

/// Validate and prepare all managed directories and files for a Session.
///
/// Input validation happens before any write. On Unix all existing managed
/// paths are preflighted (type, symlink, and owner) before creation; every
/// directory is enforced to `0700` and every managed file to `0600`. The
/// transcript is created or opened append-only and is never truncated.
pub fn prepare_session<'a, R>(request: R) -> Result<PreparedSession, LaunchError>
where
    R: std::borrow::Borrow<SessionRequest<'a>>,
{
    let request = request.borrow();
    prepare_session_for_dir_key(request, request.session_id)
}

/// Validate and prepare all managed directories and files for a Session using
/// `session_dir` as the stable on-disk Session directory key.
///
/// The request's `session_id` is still validated as a Session identifier, but
/// the managed paths derive from `session_dir` so a renewed Session generation
/// keeps the same directory, transcript, and OMP session home.
pub fn prepare_session_for_dir_key<'a, R>(
    request: R,
    session_dir: &str,
) -> Result<PreparedSession, LaunchError>
where
    R: std::borrow::Borrow<SessionRequest<'a>>,
{
    let request = request.borrow();
    validate_session_id(request.session_id)?;
    validate_session_id(session_dir)?;
    request.model.validate()?;
    let paths = SessionPaths::for_session(request.tessik_home, session_dir)?;

    let cwd = match request.profile.kind() {
        SessionKind::Mind => {
            if request.drone_cwd.is_some() {
                return Err(LaunchError::UnexpectedDroneCwd);
            }
            paths.scratch_cwd.clone()
        }
        SessionKind::Drone => {
            let Some(cwd) = request.drone_cwd else {
                return Err(LaunchError::MissingDroneCwd);
            };
            validate_drone_cwd(cwd)?;
            cwd.to_path_buf()
        }
    };

    #[cfg(unix)]
    {
        prepare_session_unix(request, &paths, &cwd)
    }
    #[cfg(not(unix))]
    {
        let _ = (&paths, &cwd);
        Err(LaunchError::OwnerOnlyUnsupported)
    }
}

fn validate_drone_cwd(cwd: &Path) -> Result<(), LaunchError> {
    if !cwd.is_absolute() {
        return Err(LaunchError::InvalidCwd {
            path: cwd.to_path_buf(),
            reason: "must be absolute",
        });
    }
    if cwd.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(LaunchError::InvalidCwd {
            path: cwd.to_path_buf(),
            reason: "contains a NUL byte",
        });
    }
    match fs::symlink_metadata(cwd) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(LaunchError::InvalidCwd {
                    path: cwd.to_path_buf(),
                    reason: "must not be a symlink",
                });
            }
            if !meta.is_dir() {
                return Err(LaunchError::InvalidCwd {
                    path: cwd.to_path_buf(),
                    reason: "not a directory",
                });
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(LaunchError::InvalidCwd {
                path: cwd.to_path_buf(),
                reason: "does not exist",
            })
        }
        Err(_) => Err(LaunchError::InvalidCwd {
            path: cwd.to_path_buf(),
            reason: "cannot be inspected",
        }),
    }
}

#[cfg(unix)]
fn prepare_session_unix(
    request: &SessionRequest<'_>,
    paths: &SessionPaths,
    cwd: &Path,
) -> Result<PreparedSession, LaunchError> {
    let tessik_home = request.tessik_home;
    let config_root = paths.home.join(".omp");
    let managed_dirs = [
        tessik_home.to_path_buf(),
        tessik_home.join("sessions"),
        paths.session_root.clone(),
        paths.native_session_dir.clone(),
        tessik_home.join("omp"),
        tessik_home.join("omp").join("sessions"),
        paths.omp_session_dir.clone(),
        paths.home.clone(),
        config_root,
        paths.coding_agent_dir.clone(),
        paths.scratch_cwd.clone(),
    ];
    let managed_files = [
        paths.prompt_path.clone(),
        paths.overlay_path.clone(),
        paths.transcript_path.clone(),
    ];

    // Preflight every existing managed path before any mutation so unsafe
    // entries fail closed without partial writes.
    for directory in &managed_dirs {
        preflight_existing(directory, EntryKind::Directory)?;
    }
    for file in &managed_files {
        preflight_existing(file, EntryKind::File)?;
    }

    let overlay = SessionOverlay::for_session(&request.profile, &request.model);
    let overlay_yaml = overlay.render_yaml();

    for directory in &managed_dirs {
        ensure_owned_dir(directory)?;
    }
    write_managed_file(&paths.prompt_path, request.system_prompt.as_bytes())?;
    write_managed_file(&paths.overlay_path, overlay_yaml.as_bytes())?;
    ensure_append_only_file(&paths.transcript_path)?;

    Ok(PreparedSession {
        paths: paths.clone(),
        cwd: cwd.to_path_buf(),
        profile: request.profile,
        model: request.model.clone(),
        overlay,
        overlay_yaml,
    })
}

#[cfg(unix)]
#[derive(Clone, Copy)]
enum EntryKind {
    Directory,
    File,
}

#[cfg(unix)]
fn preflight_existing(path: &Path, kind: EntryKind) -> Result<(), LaunchError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(LaunchError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "a symlink",
                });
            }
            match kind {
                EntryKind::Directory if !meta.is_dir() => {
                    return Err(LaunchError::UnsafePath {
                        path: path.to_path_buf(),
                        reason: "not a directory",
                    });
                }
                EntryKind::File if !meta.is_file() => {
                    return Err(LaunchError::UnsafePath {
                        path: path.to_path_buf(),
                        reason: "not a regular file",
                    });
                }
                _ => {}
            }
            ensure_owner(path, &meta)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error("inspect managed path", path, error)),
    }
}

#[cfg(unix)]
fn ensure_transcript_root(session_root: &Path) -> Result<(), LaunchError> {
    if let Some(sessions_dir) = session_root.parent() {
        if let Some(tessik_home) = sessions_dir.parent() {
            ensure_owned_dir(tessik_home)?;
        }
        ensure_owned_dir(sessions_dir)?;
    }
    ensure_owned_dir(session_root)
}

#[cfg(unix)]
fn ensure_owned_dir(path: &Path) -> Result<(), LaunchError> {
    use std::os::unix::fs::DirBuilderExt;

    match fs::symlink_metadata(path) {
        Ok(meta) => validate_dir_metadata(path, &meta)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let meta = fs::symlink_metadata(path)
                        .map_err(|error| io_error("inspect directory", path, error))?;
                    validate_dir_metadata(path, &meta)?;
                }
                Err(error) => return Err(io_error("create directory", path, error)),
            }
        }
        Err(error) => return Err(io_error("inspect directory", path, error)),
    }

    let metadata =
        fs::symlink_metadata(path).map_err(|error| io_error("inspect directory", path, error))?;
    validate_dir_metadata(path, &metadata)?;
    set_directory_mode(path, 0o700)
}

#[cfg(unix)]
fn validate_dir_metadata(path: &Path, meta: &fs::Metadata) -> Result<(), LaunchError> {
    if meta.file_type().is_symlink() {
        return Err(LaunchError::UnsafePath {
            path: path.to_path_buf(),
            reason: "a symlink",
        });
    }
    if !meta.is_dir() {
        return Err(LaunchError::UnsafePath {
            path: path.to_path_buf(),
            reason: "not a directory",
        });
    }
    ensure_owner(path, meta)
}

#[cfg(unix)]
fn set_directory_mode(path: &Path, mode: u32) -> Result<(), LaunchError> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| io_error("set directory mode", path, error))?;
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| io_error("verify directory mode", path, error))?;
    let actual = metadata.permissions().mode() & 0o777;
    if actual != mode {
        return Err(LaunchError::InsecureMode {
            path: path.to_path_buf(),
            mode: actual,
        });
    }
    Ok(())
}

#[cfg(unix)]
fn open_managed_file(path: &Path, for_write: bool) -> Result<fs::File, LaunchError> {
    use std::os::unix::fs::OpenOptionsExt;

    // Validate any existing entry before opening; O_NOFOLLOW closes the race
    // against a symlink swapped into the path.
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(LaunchError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "a symlink",
                });
            }
            if !meta.is_file() {
                return Err(LaunchError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "not a regular file",
                });
            }
            ensure_owner(path, &meta)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error("inspect managed file", path, error)),
    }

    let mut options = fs::OpenOptions::new();
    options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
    let operation = if for_write {
        options.create(true).write(true).truncate(true);
        "open managed file"
    } else {
        options.create(true).append(true);
        "open transcript"
    };
    let file = options
        .open(path)
        .map_err(|error| io_error(operation, path, error))?;

    let metadata = file
        .metadata()
        .map_err(|error| io_error("inspect managed file", path, error))?;
    if !metadata.is_file() {
        return Err(LaunchError::UnsafePath {
            path: path.to_path_buf(),
            reason: "not a regular file",
        });
    }
    ensure_owner(path, &metadata)?;
    Ok(file)
}

#[cfg(unix)]
fn enforce_file_mode(path: &Path, file: &fs::File) -> Result<(), LaunchError> {
    use std::os::unix::fs::PermissionsExt;

    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| io_error("set file mode", path, error))?;
    let metadata = file
        .metadata()
        .map_err(|error| io_error("verify file mode", path, error))?;
    let actual = metadata.permissions().mode() & 0o777;
    if actual != 0o600 {
        return Err(LaunchError::InsecureMode {
            path: path.to_path_buf(),
            mode: actual,
        });
    }
    Ok(())
}

#[cfg(unix)]
fn write_managed_file(path: &Path, contents: &[u8]) -> Result<(), LaunchError> {
    use std::io::Write as _;

    let mut file = open_managed_file(path, true)?;
    enforce_file_mode(path, &file)?;
    file.write_all(contents)
        .map_err(|error| io_error("write managed file", path, error))?;
    file.flush()
        .map_err(|error| io_error("flush managed file", path, error))?;
    Ok(())
}

#[cfg(unix)]
fn ensure_append_only_file(path: &Path) -> Result<(), LaunchError> {
    let file = open_managed_file(path, false)?;
    enforce_file_mode(path, &file)?;
    Ok(())
}

#[cfg(unix)]
fn append_managed_file(path: &Path, contents: &[u8]) -> Result<(), LaunchError> {
    use std::io::Write as _;

    let mut file = open_managed_file(path, false)?;
    enforce_file_mode(path, &file)?;
    file.write_all(contents)
        .map_err(|error| io_error("append transcript", path, error))?;
    file.flush()
        .map_err(|error| io_error("flush transcript", path, error))?;
    Ok(())
}

#[cfg(unix)]
fn ensure_owner(path: &Path, meta: &fs::Metadata) -> Result<(), LaunchError> {
    use std::os::unix::fs::MetadataExt;

    let current = nix::unistd::geteuid().as_raw();
    if meta.uid() != current {
        return Err(LaunchError::UnsafePath {
            path: path.to_path_buf(),
            reason: "not owned by the current user",
        });
    }
    Ok(())
}

#[cfg(unix)]
fn io_error(operation: &'static str, path: &Path, error: std::io::Error) -> LaunchError {
    LaunchError::Io {
        operation,
        path: path.to_path_buf(),
        kind: error.kind(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessik_contract::Provider;

    #[test]
    fn session_paths_derive_absolute_managed_locations() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("tessik-state");
        let paths = SessionPaths::for_session(&home, "sess-42").unwrap();
        assert_eq!(paths.session_root, home.join("sessions").join("sess-42"));
        assert_eq!(paths.native_session_dir, paths.session_root.join("omp"));
        assert_eq!(
            paths.transcript_path,
            paths.session_root.join("transcript.jsonl")
        );
        assert_eq!(
            paths.omp_session_dir,
            home.join("omp").join("sessions").join("sess-42")
        );
        assert_eq!(paths.home, paths.omp_session_dir.join("home"));
        assert_eq!(
            paths.coding_agent_dir,
            paths.home.join(".omp").join("agent")
        );
        assert_eq!(paths.prompt_path, paths.home.join("system-prompt.md"));
        assert_eq!(paths.overlay_path, paths.home.join("config-overlay.yaml"));
        assert_eq!(paths.scratch_cwd, paths.home.join("cwd"));
        assert!(paths.session_root.is_absolute());
        assert!(paths.omp_session_dir.is_absolute());
    }

    #[test]
    fn session_paths_refuse_relative_home_and_unsafe_ids() {
        let relative = Path::new("relative-home");
        assert!(matches!(
            SessionPaths::for_session(relative, "sess"),
            Err(LaunchError::InvalidPath { .. })
        ));
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("tessik-state");
        for id in ["", ".", "..", "a/b", "a\\b", "nul\0id", "line\nbreak"] {
            assert!(matches!(
                SessionPaths::for_session(&home, id),
                Err(LaunchError::InvalidSessionId)
            ));
        }
    }

    #[test]
    fn model_constructor_and_reference_into_request_work() {
        let dir = tempfile::tempdir().unwrap();
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let home = dir.path().join("tessik-state");
        let request = SessionRequest::new(
            &home,
            "sess",
            SessionProfile::mind(),
            &model,
            "prompt",
            None,
        );
        assert_eq!(request.model, model);

        #[cfg(unix)]
        {
            let tessik_home = dir.path().join("owned-request");
            let owned_request = SessionRequest::new(
                &tessik_home,
                "sess-owned",
                SessionProfile::mind(),
                model,
                "prompt",
                None,
            );
            let prepared = prepare_session(owned_request).unwrap();
            assert_eq!(
                prepared.paths().session_root,
                tessik_home.join("sessions").join("sess-owned")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn update_model_validates_rewrites_overlay_and_keeps_prepared_state_consistent() {
        let dir = tempfile::tempdir().unwrap();
        let tessik_home = dir.path().join("tessik-state");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let request = SessionRequest::new(
            &tessik_home,
            "sess-update-model",
            SessionProfile::mind(),
            &model,
            "prompt",
            None,
        );
        let mut prepared = prepare_session(&request).unwrap();
        let updated = SessionModel::new(Provider::Deepseek, "deepseek-v4-pro", "low").unwrap();

        prepared.update_model(updated.clone()).unwrap();
        assert_eq!(prepared.model(), &updated);
        assert!(prepared.overlay_yaml().contains("deepseek/deepseek-v4-pro"));
        let on_disk = fs::read_to_string(&prepared.paths().overlay_path).unwrap();
        assert_eq!(on_disk, prepared.overlay_yaml());

        let invalid = SessionModel {
            provider: Provider::Deepseek,
            model_id: "deepseek v4".to_string(),
            thinking_level: tessik_contract::ThinkingLevel::Low,
        };
        assert_eq!(
            prepared.update_model(invalid),
            Err(LaunchError::InvalidModel)
        );
        assert_eq!(prepared.model(), &updated);
        assert_eq!(
            fs::read_to_string(&prepared.paths().overlay_path).unwrap(),
            on_disk
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn prepare_session_fails_closed_without_owner_only_support() {
        let dir = tempfile::tempdir().unwrap();
        let tessik_home = dir.path().join("tessik-state");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let request = SessionRequest::new(
            &tessik_home,
            "sess-fail-closed",
            SessionProfile::mind(),
            &model,
            "prompt",
            None,
        );
        assert!(matches!(
            prepare_session(&request),
            Err(LaunchError::OwnerOnlyUnsupported)
        ));
        assert!(!tessik_home.exists());
    }
}
