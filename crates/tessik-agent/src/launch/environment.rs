//! Minimal child environment construction and provider key injection
//! (ADR 0004, 0005, 0011).
//!
//! The child environment starts empty and receives only:
//! - an exact ambient allowlist (`PATH`, `LANG`, standard `LC_*`, `TMPDIR`);
//! - validated host delivery environment entries;
//! - host-supplied git author/committer identity;
//! - launcher-owned `HOME`, `PI_CODING_AGENT_DIR`, `PI_CONFIG_DIR`;
//! - exactly the selected provider's key variable.
//!
//! Ambient `SSH_AUTH_SOCK`, `OMP_*`, `PI_*`, `XDG_*`, proxies, telemetry,
//! auth-broker, provider keys, and every other variable are dropped.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use tessik_core::secret::Secret;

use crate::launch::{LaunchError, SessionModel, SessionPaths};

/// Ambient environment variables preserved verbatim when present.
pub const ALLOWED_AMBIENT_ENV_KEYS: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
    "TMPDIR",
];

/// Launcher-owned child home variable.
pub const HOME_ENV: &str = "HOME";
/// Launcher-owned OMP agent directory variable.
pub const PI_CODING_AGENT_DIR_ENV: &str = "PI_CODING_AGENT_DIR";
/// Launcher-owned OMP config directory variable.
pub const PI_CONFIG_DIR_ENV: &str = "PI_CONFIG_DIR";
/// Launcher-owned OMP config directory name.
pub const PI_CONFIG_DIR_VALUE: &str = ".omp";

/// Host-supplied git identity and non-secret delivery environment.
///
/// Every git identity field is optional; a variable is inserted only when its
/// field is `Some`. `delivery_env` entries are validated before insertion and
/// rejected when they name reserved, credential-like, telemetry, proxy, or
/// launcher-owned variables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostEnvironment {
    /// Host git author name (`GIT_AUTHOR_NAME`) when present.
    pub git_author_name: Option<String>,
    /// Host git author email (`GIT_AUTHOR_EMAIL`) when present.
    pub git_author_email: Option<String>,
    /// Host git committer name (`GIT_COMMITTER_NAME`) when present.
    pub git_committer_name: Option<String>,
    /// Host git committer email (`GIT_COMMITTER_EMAIL`) when present.
    pub git_committer_email: Option<String>,
    /// Validated extra host delivery variables.
    pub delivery_env: BTreeMap<OsString, OsString>,
}

impl HostEnvironment {
    /// Construct a host environment with required identity values and no
    /// committer email or delivery variables.
    pub fn new(
        git_author_name: impl Into<String>,
        git_author_email: impl Into<String>,
        git_committer_name: impl Into<String>,
    ) -> Self {
        Self {
            git_author_name: Some(git_author_name.into()),
            git_author_email: Some(git_author_email.into()),
            git_committer_name: Some(git_committer_name.into()),
            git_committer_email: None,
            delivery_env: BTreeMap::new(),
        }
    }

    /// Set the optional committer email.
    pub fn with_committer_email(mut self, email: impl Into<String>) -> Self {
        self.git_committer_email = Some(email.into());
        self
    }

    /// Add one delivery environment entry.
    pub fn with_delivery_env(
        mut self,
        key: impl Into<OsString>,
        value: impl Into<OsString>,
    ) -> Self {
        self.delivery_env.insert(key.into(), value.into());
        self
    }
}

/// Build the sanitized child environment for one Session.
///
/// The returned map contains the preserved allowlist, validated delivery
/// environment, host git identity, launcher-owned `HOME` /
/// `PI_CODING_AGENT_DIR` / `PI_CONFIG_DIR`, and only the selected provider
/// key variable. Every other ambient variable is absent.
pub fn build_child_environment(
    ambient: &BTreeMap<OsString, OsString>,
    host: &HostEnvironment,
    paths: &SessionPaths,
    model: &SessionModel,
    provider_key: &Secret,
) -> Result<BTreeMap<OsString, OsString>, LaunchError> {
    let mut env = build_base_environment(ambient, &paths.home, &paths.coding_agent_dir, model)?;

    // Insert validated host delivery variables before host git identity and
    // launcher-owned values so those authoritative entries cannot be
    // shadowed.
    for (key, value) in &host.delivery_env {
        let name = key
            .to_str()
            .ok_or_else(|| LaunchError::InvalidDeliveryEnv {
                name: key.to_string_lossy().into_owned(),
                reason: "variable name must be valid UTF-8",
            })?;
        validate_delivery_name(name)?;
        if os_contains_nul(value.as_os_str()) {
            return Err(LaunchError::InvalidDeliveryEnv {
                name: name.to_string(),
                reason: "value contains a NUL byte",
            });
        }
        env.insert(key.clone(), value.clone());
    }

    insert_optional_host_identity(&mut env, "GIT_AUTHOR_NAME", host.git_author_name.as_deref())?;
    insert_optional_host_identity(
        &mut env,
        "GIT_AUTHOR_EMAIL",
        host.git_author_email.as_deref(),
    )?;
    insert_optional_host_identity(
        &mut env,
        "GIT_COMMITTER_NAME",
        host.git_committer_name.as_deref(),
    )?;
    insert_optional_host_identity(
        &mut env,
        "GIT_COMMITTER_EMAIL",
        host.git_committer_email.as_deref(),
    )?;

    // Exactly one provider key variable, selected by the Session model.
    env.insert(
        OsString::from(model.provider_env_var()),
        OsString::from(provider_key.expose_secret()),
    );

    Ok(env)
}

/// Build the sanitized child environment for the credential-free startup
/// probe: the same ambient allowlist plus launcher-owned `HOME`,
/// `PI_CODING_AGENT_DIR`, and `PI_CONFIG_DIR`, with no host delivery
/// variables and no provider key variable of any kind.
pub(crate) fn build_probe_environment(
    ambient: &BTreeMap<OsString, OsString>,
    home: &Path,
    coding_agent_dir: &Path,
    model: &SessionModel,
) -> Result<BTreeMap<OsString, OsString>, LaunchError> {
    build_base_environment(ambient, home, coding_agent_dir, model)
}

fn build_base_environment(
    ambient: &BTreeMap<OsString, OsString>,
    home: &Path,
    coding_agent_dir: &Path,
    model: &SessionModel,
) -> Result<BTreeMap<OsString, OsString>, LaunchError> {
    model.validate()?;
    let mut env = BTreeMap::new();

    for (key, value) in ambient {
        let Some(name) = key.to_str() else {
            continue;
        };
        if ALLOWED_AMBIENT_ENV_KEYS.contains(&name) && !os_contains_nul(value.as_os_str()) {
            env.insert(key.clone(), value.clone());
        }
    }

    env.insert(OsString::from(HOME_ENV), home.as_os_str().to_os_string());
    env.insert(
        OsString::from(PI_CODING_AGENT_DIR_ENV),
        coding_agent_dir.as_os_str().to_os_string(),
    );
    env.insert(
        OsString::from(PI_CONFIG_DIR_ENV),
        OsString::from(PI_CONFIG_DIR_VALUE),
    );

    Ok(env)
}

fn insert_optional_host_identity(
    env: &mut BTreeMap<OsString, OsString>,
    name: &'static str,
    value: Option<&str>,
) -> Result<(), LaunchError> {
    let Some(value) = value else {
        return Ok(());
    };
    if value.as_bytes().contains(&0) {
        return Err(LaunchError::InvalidHostEnvironment {
            name,
            reason: "value contains a NUL byte",
        });
    }
    env.insert(OsString::from(name), OsString::from(value));
    Ok(())
}

fn os_contains_nul(value: &OsStr) -> bool {
    value.as_encoded_bytes().contains(&0)
}

fn validate_delivery_name(name: &str) -> Result<(), LaunchError> {
    if name.is_empty() {
        return Err(LaunchError::InvalidDeliveryEnv {
            name: name.to_string(),
            reason: "variable name is empty",
        });
    }
    if name.contains('=') || name.contains('\0') {
        return Err(LaunchError::InvalidDeliveryEnv {
            name: name.to_string(),
            reason: "variable name contains a forbidden character",
        });
    }
    if forbidden_delivery_name_reason(name).is_some() {
        return Err(LaunchError::ForbiddenDeliveryEnv {
            name: name.to_string(),
        });
    }
    Ok(())
}

fn forbidden_delivery_name_reason(name: &str) -> Option<&'static str> {
    let upper = name.to_ascii_uppercase();

    if matches!(
        upper.as_str(),
        "HOME" | "PI_CODING_AGENT_DIR" | "PI_CONFIG_DIR"
    ) {
        return Some("launcher-owned variable");
    }
    if matches!(
        upper.as_str(),
        "SSH_AUTH_SOCK"
            | "DEEPSEEK_API_KEY"
            | "ZAI_API_KEY"
            | "LD_PRELOAD"
            | "LD_LIBRARY_PATH"
            | "BASH_ENV"
            | "ENV"
            | "GIT_ASKPASS"
            | "SSH_ASKPASS"
            | "NODE_OPTIONS"
            | "PYTHONSTARTUP"
    ) {
        return Some("forbidden variable");
    }
    if upper.starts_with("OMP_") {
        return Some("reserved OMP variable");
    }
    if upper.starts_with("PI_") {
        return Some("reserved PI variable");
    }
    if upper.starts_with("XDG_") {
        return Some("reserved XDG variable");
    }
    if upper.starts_with("OTEL_") || upper.contains("TELEMETRY") {
        return Some("telemetry variable");
    }
    if upper.contains("PROXY") {
        return Some("proxy variable");
    }
    if upper.contains("AUTH_BROKER") || upper.contains("AUTHBROKER") {
        return Some("auth-broker variable");
    }
    if upper.starts_with("SSH_") {
        return Some("SSH variable");
    }
    if upper.starts_with("LD_") || upper.starts_with("DYLD_") || upper.starts_with("AWS_") {
        return Some("ambient runtime/credential variable");
    }
    if upper.contains("API_KEY")
        || upper.contains("APIKEY")
        || upper.contains("ACCESS_KEY")
        || upper.contains("PRIVATE_KEY")
    {
        return Some("provider/credential variable");
    }
    if upper.ends_with("_TOKEN")
        || upper.contains("_TOKEN_")
        || upper.ends_with("_SECRET")
        || upper.contains("_SECRET_")
        || upper.contains("PASSWORD")
        || upper.ends_with("_PASSWD")
        || upper.contains("CREDENTIAL")
    {
        return Some("credential variable");
    }
    if upper.ends_with("_AUTH") || upper.contains("ASKPASS") {
        return Some("credential variable");
    }
    if upper.contains("CONFIG_DIR") {
        return Some("ambient config-root variable");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::{SessionProfile, SessionRequest, prepare_session};
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;
    use tessik_contract::Provider;

    const SECRET_SENTINEL: &str = "sk-test-env-secret-sentinel";

    fn paths(home: &Path) -> SessionPaths {
        SessionPaths::for_session(home, "session-1").unwrap()
    }

    fn ambient_map() -> BTreeMap<OsString, OsString> {
        let mut ambient = BTreeMap::new();
        for key in ALLOWED_AMBIENT_ENV_KEYS {
            ambient.insert(OsString::from(*key), OsString::from(format!("value-{key}")));
        }
        for key in [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "SSH_AUTH_SOCK",
            "OMP_AUTH_BROKER_URL",
            "OMP_AUTH_BROKER_TOKEN",
            "PI_CONFIG_FILES",
            "XDG_CONFIG_HOME",
            "HTTP_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "NO_PROXY",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "DEEPSEEK_API_KEY",
            "ZAI_API_KEY",
            "OPENAI_API_KEY",
            "HOME",
            "PWD",
            "USER",
            "LANGX",
            "LC_NOT_REAL",
        ] {
            ambient.insert(OsString::from(key), OsString::from("ambient-forbidden"));
        }
        ambient
    }

    fn host_env() -> HostEnvironment {
        HostEnvironment {
            git_author_name: Some("Tessik Author".to_string()),
            git_author_email: Some("author@tessik.test".to_string()),
            git_committer_name: Some("Tessik Committer".to_string()),
            git_committer_email: None,
            delivery_env: BTreeMap::from([(
                OsString::from("TESSIK_DELIVERY_SAFE"),
                OsString::from("delivery-value"),
            )]),
        }
    }

    #[test]
    fn environment_is_exact_allowlist_plus_git_delivery_launcher_and_selected_key() {
        let dir = tempfile::tempdir().unwrap();
        let tessik_home = dir.path().join("state");
        let paths = paths(&tessik_home);
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let key = Secret::new(SECRET_SENTINEL);
        let env =
            build_child_environment(&ambient_map(), &host_env(), &paths, &model, &key).unwrap();

        let mut expected = BTreeMap::<OsString, OsString>::new();
        for allowed in ALLOWED_AMBIENT_ENV_KEYS {
            expected.insert(
                OsString::from(*allowed),
                OsString::from(format!("value-{allowed}")),
            );
        }
        expected.insert(
            OsString::from("TESSIK_DELIVERY_SAFE"),
            OsString::from("delivery-value"),
        );
        expected.insert(
            OsString::from("GIT_AUTHOR_NAME"),
            OsString::from("Tessik Author"),
        );
        expected.insert(
            OsString::from("GIT_AUTHOR_EMAIL"),
            OsString::from("author@tessik.test"),
        );
        expected.insert(
            OsString::from("GIT_COMMITTER_NAME"),
            OsString::from("Tessik Committer"),
        );
        expected.insert(
            OsString::from("HOME"),
            paths.home.as_os_str().to_os_string(),
        );
        expected.insert(
            OsString::from("PI_CODING_AGENT_DIR"),
            paths.coding_agent_dir.as_os_str().to_os_string(),
        );
        expected.insert(OsString::from("PI_CONFIG_DIR"), OsString::from(".omp"));
        expected.insert(
            OsString::from("DEEPSEEK_API_KEY"),
            OsString::from(SECRET_SENTINEL),
        );

        assert_eq!(env, expected);
        assert!(!env.contains_key(OsStr::new("ZAI_API_KEY")));
        assert!(!env.contains_key(OsStr::new("SSH_AUTH_SOCK")));
        assert!(!env.contains_key(OsStr::new("OMP_AUTH_BROKER_TOKEN")));
        assert!(!env.contains_key(OsStr::new("HTTP_PROXY")));
        assert!(!env.contains_key(OsStr::new("OTEL_EXPORTER_OTLP_ENDPOINT")));
        assert!(!env.contains_key(OsStr::new("GIT_COMMITTER_EMAIL")));
        assert!(!env.contains_key(OsStr::new("PWD")));
    }

    #[test]
    fn zai_model_injects_only_zai_key() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir.path().join("state"));
        let model = SessionModel::new(Provider::Zai, "glm-5.3-flashx", "high").unwrap();
        let key = Secret::new("zai-sentinel");
        let env = build_child_environment(
            &ambient_map(),
            &HostEnvironment::default(),
            &paths,
            &model,
            &key,
        )
        .unwrap();
        assert_eq!(
            env.get(OsStr::new("ZAI_API_KEY")).map(OsString::as_os_str),
            Some(OsStr::new("zai-sentinel"))
        );
        assert!(!env.contains_key(OsStr::new("DEEPSEEK_API_KEY")));
        assert!(!env.contains_key(OsStr::new("GIT_AUTHOR_NAME")));
        assert!(!env.contains_key(OsStr::new("GIT_COMMITTER_EMAIL")));
    }

    #[test]
    fn all_forbidden_delivery_names_are_refused_without_leaking_values() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir.path().join("state"));
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let key = Secret::new("key-sentinel");
        for name in [
            "SSH_AUTH_SOCK",
            "HOME",
            "PI_CODING_AGENT_DIR",
            "PI_CONFIG_DIR",
            "OMP_AUTH_BROKER_URL",
            "PI_CONFIG_FILES",
            "XDG_CONFIG_HOME",
            "HTTP_PROXY",
            "https_proxy",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "OMP_AUTH_BROKER_TOKEN",
            "DEEPSEEK_API_KEY",
            "ZAI_API_KEY",
            "OPENAI_API_KEY",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "MY_PASSWORD",
            "SOME_CREDENTIAL",
        ] {
            let host = HostEnvironment {
                delivery_env: BTreeMap::from([(
                    OsString::from(name),
                    OsString::from("delivery-secret-sentinel"),
                )]),
                ..HostEnvironment::default()
            };
            let error =
                build_child_environment(&BTreeMap::new(), &host, &paths, &model, &key).unwrap_err();
            assert!(
                matches!(error, LaunchError::ForbiddenDeliveryEnv { .. }),
                "{name} was not refused: {error:?}"
            );
            let rendered = format!("{error} {error:?}");
            assert!(
                !rendered.contains("delivery-secret-sentinel"),
                "{name} leaked value"
            );
        }
    }

    #[test]
    fn safe_delivery_env_is_injected_and_cannot_override_provider_key_or_home() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir.path().join("state"));
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let key = Secret::new("key-sentinel");
        let host = HostEnvironment {
            git_author_name: Some("Host Author".into()),
            git_author_email: Some("host@tessik.test".into()),
            git_committer_name: Some("Host Committer".into()),
            git_committer_email: Some("committer@tessik.test".into()),
            delivery_env: BTreeMap::from([
                (OsString::from("GIT_CONFIG_NOSYSTEM"), OsString::from("1")),
                (
                    OsString::from("GIT_AUTHOR_NAME"),
                    OsString::from("Delivery Author"),
                ),
            ]),
        };
        let env = build_child_environment(&BTreeMap::new(), &host, &paths, &model, &key).unwrap();
        assert_eq!(
            env.get(OsStr::new("GIT_CONFIG_NOSYSTEM"))
                .map(OsString::as_os_str),
            Some(OsStr::new("1"))
        );
        // Host identity is authoritative over delivery_env collisions.
        assert_eq!(
            env.get(OsStr::new("GIT_AUTHOR_NAME"))
                .map(OsString::as_os_str),
            Some(OsStr::new("Host Author"))
        );
        assert_eq!(
            env.get(OsStr::new("GIT_COMMITTER_EMAIL"))
                .map(OsString::as_os_str),
            Some(OsStr::new("committer@tessik.test"))
        );
        assert_eq!(
            env.get(OsStr::new("HOME")).map(OsString::as_os_str),
            Some(paths.home.as_os_str())
        );
        assert_eq!(
            env.get(OsStr::new("DEEPSEEK_API_KEY"))
                .map(OsString::as_os_str),
            Some(OsStr::new("key-sentinel"))
        );
    }

    #[test]
    fn malformed_delivery_names_and_values_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir.path().join("state"));
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let key = Secret::new("key-sentinel");
        for name in ["", "A=B", "BAD\0NAME"] {
            let host = HostEnvironment {
                delivery_env: BTreeMap::from([(OsString::from(name), OsString::from("value"))]),
                ..HostEnvironment::default()
            };
            assert!(matches!(
                build_child_environment(&BTreeMap::new(), &host, &paths, &model, &key),
                Err(LaunchError::InvalidDeliveryEnv { .. })
            ));
        }
        let host = HostEnvironment {
            delivery_env: BTreeMap::from([(
                OsString::from("SAFE_NAME"),
                OsString::from("bad\0value"),
            )]),
            ..HostEnvironment::default()
        };
        assert!(matches!(
            build_child_environment(&BTreeMap::new(), &host, &paths, &model, &key),
            Err(LaunchError::InvalidDeliveryEnv { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn prepare_session_creates_managed_tree_with_owner_only_modes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let tessik_home = dir.path().join("tessik-home");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let request = SessionRequest::new(
            &tessik_home,
            "sess-1",
            SessionProfile::mind(),
            &model,
            "system prompt body",
            None,
        );
        let prepared = prepare_session(&request).unwrap();
        let paths = prepared.paths();

        for directory in [
            tessik_home.as_path(),
            &tessik_home.join("sessions"),
            &paths.session_root,
            &paths.native_session_dir,
            &tessik_home.join("omp"),
            &tessik_home.join("omp").join("sessions"),
            &paths.omp_session_dir,
            &paths.home,
            &paths.home.join(".omp"),
            &paths.coding_agent_dir,
            &paths.scratch_cwd,
        ] {
            let metadata = std::fs::symlink_metadata(directory).unwrap();
            assert!(metadata.is_dir(), "{} not dir", directory.display());
            assert_eq!(
                metadata.permissions().mode() & 0o777,
                0o700,
                "{} mode",
                directory.display()
            );
        }
        for file in [
            &paths.prompt_path,
            &paths.overlay_path,
            &paths.transcript_path,
        ] {
            let metadata = std::fs::symlink_metadata(file).unwrap();
            assert!(metadata.is_file(), "{} not file", file.display());
            assert_eq!(
                metadata.permissions().mode() & 0o777,
                0o600,
                "{} mode",
                file.display()
            );
        }
        assert_eq!(
            std::fs::read_to_string(&paths.prompt_path).unwrap(),
            "system prompt body"
        );
        assert_eq!(
            std::fs::read_to_string(&paths.overlay_path).unwrap(),
            prepared.overlay_yaml()
        );
        assert_eq!(std::fs::read(&paths.transcript_path).unwrap(), b"");
        assert_eq!(prepared.cwd(), paths.scratch_cwd.as_path());
    }

    #[cfg(unix)]
    #[test]
    fn prepare_session_preserves_existing_transcript_and_refuses_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let tessik_home = dir.path().join("tessik-home");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let request = SessionRequest::new(
            &tessik_home,
            "sess-transcript",
            SessionProfile::mind(),
            &model,
            "prompt",
            None,
        );
        let prepared = prepare_session(&request).unwrap();
        let paths = prepared.paths().clone();
        std::fs::write(&paths.transcript_path, "existing-line\n").unwrap();
        let _ = std::fs::set_permissions(
            &paths.transcript_path,
            std::fs::Permissions::from_mode(0o644),
        );

        let prepared_again = prepare_session(&request).unwrap();
        assert_eq!(
            std::fs::read_to_string(&paths.transcript_path).unwrap(),
            "existing-line\n"
        );
        assert_eq!(prepared_again.paths(), &paths);
        assert_eq!(
            std::fs::symlink_metadata(&paths.transcript_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        // File symlink at prompt path is refused and the target is untouched.
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "victim").unwrap();
        std::fs::remove_file(&paths.prompt_path).unwrap();
        symlink(&victim, &paths.prompt_path).unwrap();
        assert!(matches!(
            prepare_session(&request),
            Err(LaunchError::UnsafePath { .. })
        ));
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "victim");

        // Directory symlink at the session root is refused.
        let fresh_home = dir.path().join("fresh-home");
        let sessions = fresh_home.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let other = dir.path().join("elsewhere");
        std::fs::create_dir_all(&other).unwrap();
        symlink(&other, sessions.join("sess-link")).unwrap();
        let fresh_request = SessionRequest::new(
            &fresh_home,
            "sess-link",
            SessionProfile::mind(),
            &model,
            "prompt",
            None,
        );
        assert!(matches!(
            prepare_session(&fresh_request),
            Err(LaunchError::UnsafePath { .. })
        ));
        assert!(!other.join("omp").exists());
    }

    #[test]
    fn prepare_session_validates_ids_cwd_profile_and_model_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let tessik_home = dir.path().join("tessik-home");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        for session_id in ["", ".", "..", "a/b", "a\\b", "has\0nul", "control\nid"] {
            let request = SessionRequest::new(
                &tessik_home,
                session_id,
                SessionProfile::mind(),
                &model,
                "prompt",
                None,
            );
            assert!(
                matches!(
                    prepare_session(&request),
                    Err(LaunchError::InvalidSessionId)
                ),
                "id {session_id:?} not refused"
            );
        }
        assert!(!tessik_home.exists());

        // Mind rejects a supplied Drone cwd.
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let mind_with_cwd = SessionRequest::new(
            &tessik_home,
            "mind-1",
            SessionProfile::mind(),
            &model,
            "prompt",
            Some(&worktree),
        );
        assert!(matches!(
            prepare_session(&mind_with_cwd),
            Err(LaunchError::UnexpectedDroneCwd)
        ));

        // Drone requires an existing absolute directory.
        let drone_missing = SessionRequest::new(
            &tessik_home,
            "drone-1",
            SessionProfile::drone(),
            &model,
            "prompt",
            None,
        );
        assert!(matches!(
            prepare_session(&drone_missing),
            Err(LaunchError::MissingDroneCwd)
        ));
        let relative = PathBuf::from("relative-worktree");
        let drone_relative = SessionRequest::new(
            &tessik_home,
            "drone-2",
            SessionProfile::drone(),
            &model,
            "prompt",
            Some(&relative),
        );
        assert!(matches!(
            prepare_session(&drone_relative),
            Err(LaunchError::InvalidCwd { .. })
        ));
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        let drone_file = SessionRequest::new(
            &tessik_home,
            "drone-3",
            SessionProfile::drone(),
            &model,
            "prompt",
            Some(&file),
        );
        assert!(matches!(
            prepare_session(&drone_file),
            Err(LaunchError::InvalidCwd { .. })
        ));

        let drone_ok = SessionRequest::new(
            &tessik_home,
            "drone-4",
            SessionProfile::drone(),
            &model,
            "prompt",
            Some(&worktree),
        );
        #[cfg(unix)]
        {
            let prepared = prepare_session(&drone_ok).unwrap();
            assert_eq!(prepared.cwd(), worktree.as_path());
            assert_eq!(
                prepared.profile().kind(),
                tessik_contract::SessionKind::Drone
            );
        }
        #[cfg(not(unix))]
        assert!(matches!(
            prepare_session(&drone_ok),
            Err(LaunchError::OwnerOnlyUnsupported)
        ));

        // Invalid model constructed through public fields still fails closed.
        let invalid_model = SessionModel {
            provider: Provider::LocalJev,
            model_id: "jev-1.14".to_string(),
            thinking_level: tessik_contract::ThinkingLevel::High,
        };
        let invalid_request = SessionRequest {
            tessik_home: &tessik_home,
            session_id: "bad-model",
            profile: SessionProfile::mind(),
            model: invalid_model,
            system_prompt: "prompt",
            drone_cwd: None,
            drone_id: None,
        };
        assert!(matches!(
            prepare_session(&invalid_request),
            Err(LaunchError::UnsupportedProvider(Provider::LocalJev))
        ));
    }

    #[test]
    fn host_identity_nul_is_refused_and_secret_never_formats_in_errors() {
        let dir: TempDir = tempfile::tempdir().unwrap();
        let tessik_home = dir.path().join("state");
        let paths = paths(&tessik_home);
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let key = Secret::new(SECRET_SENTINEL);
        let host = HostEnvironment {
            git_author_name: Some("bad\0name".into()),
            ..HostEnvironment::default()
        };
        let error =
            build_child_environment(&BTreeMap::new(), &host, &paths, &model, &key).unwrap_err();
        assert!(matches!(error, LaunchError::InvalidHostEnvironment { .. }));
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(SECRET_SENTINEL));
    }
}
