//! LaunchPlan: fixed ADR-0004 argument vector, sanitized environment, and the
//! narrow provider-key handoff at spawn (ADR 0004, 0005, 0011).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::redaction::Redactor;
use tessik_core::secret::Secret;

use crate::launch::LaunchError;
use crate::launch::environment::{HostEnvironment, build_child_environment};
use crate::launch::hook::{ExtraExtensionHook, LaunchContext, NO_EXTRA_EXTENSION_HOOK};
use crate::launch::profile::{SessionModel, SessionProfile};
use crate::launch::session::PreparedSession;
use crate::omp::VerifiedOmpBinary;
use crate::rpc::connection::RpcConnection;
use crate::rpc::limits::RpcLimits;

/// Fixed ADR-0004 launch path and model inputs shared by Session launch and
/// the startup capability probe.
pub(crate) struct LaunchArgPaths<'a> {
    pub cwd: &'a Path,
    pub native_session_dir: &'a Path,
    pub prompt_path: &'a Path,
    pub overlay_path: &'a Path,
    pub model: &'a SessionModel,
    pub profile: SessionProfile,
}

/// Build the fixed ADR-0004 argument vector for one OMP launch, including the
/// profile's built-in tool arguments and optional resume path.
pub(crate) fn build_launch_args(
    paths: &LaunchArgPaths<'_>,
    resume: Option<&Path>,
) -> Result<Vec<OsString>, LaunchError> {
    paths.model.validate()?;
    let mut args: Vec<OsString> = vec![
        OsString::from("--mode"),
        OsString::from("rpc"),
        OsString::from("--no-ui"),
        OsString::from("--cwd"),
        paths.cwd.as_os_str().to_os_string(),
        OsString::from("--session-dir"),
        paths.native_session_dir.as_os_str().to_os_string(),
        OsString::from("--system-prompt"),
        paths.prompt_path.as_os_str().to_os_string(),
        OsString::from("--model"),
        OsString::from(paths.model.cli_model_arg()),
        OsString::from("--thinking"),
        OsString::from(paths.model.thinking_level.as_str()),
        OsString::from("--approval-mode"),
        OsString::from("yolo"),
        OsString::from("--no-extensions"),
        OsString::from("--no-skills"),
        OsString::from("--no-rules"),
        OsString::from("--no-lsp"),
        OsString::from("--no-pty"),
        OsString::from("--config"),
        paths.overlay_path.as_os_str().to_os_string(),
    ];

    for tool_arg in paths.profile.tool_args() {
        args.push(OsString::from(tool_arg));
    }

    if let Some(resume) = resume {
        args.push(OsString::from("--resume"));
        args.push(resume.as_os_str().to_os_string());
    }

    Ok(args)
}

/// Plan that turns a prepared Session into a sanitized child command and
/// spawns its RPC connection with the selected provider key.
///
/// The plan never stores a provider key; the key is loaded from the keychain
/// only inside [`LaunchPlan::spawn`].
pub struct LaunchPlan<'a> {
    prepared: &'a PreparedSession,
    host: &'a HostEnvironment,
    resume: Option<&'a Path>,
    extension_hook: &'a dyn ExtraExtensionHook,
    ambient: Option<BTreeMap<OsString, OsString>>,
}

impl<'a> LaunchPlan<'a> {
    /// Construct a launch plan with an explicit resume path and extension
    /// hook.
    pub fn new(
        prepared: &'a PreparedSession,
        host: &'a HostEnvironment,
        resume: Option<&'a Path>,
        extension_hook: &'a dyn ExtraExtensionHook,
    ) -> Self {
        Self {
            prepared,
            host,
            resume,
            extension_hook,
            ambient: None,
        }
    }

    /// Construct a default V1 plan: no resume and the no-op extension hook.
    pub fn with_defaults(prepared: &'a PreparedSession, host: &'a HostEnvironment) -> Self {
        Self::new(prepared, host, None, &NO_EXTRA_EXTENSION_HOOK)
    }

    /// Construct a default-hook plan with an explicit resume path.
    pub fn with_resume(
        prepared: &'a PreparedSession,
        host: &'a HostEnvironment,
        resume: Option<&'a Path>,
    ) -> Self {
        Self::new(prepared, host, resume, &NO_EXTRA_EXTENSION_HOOK)
    }

    /// Override the ambient environment snapshot read by [`Self::command`].
    ///
    /// Production uses the current process environment; supplying an explicit
    /// map keeps command-env tests deterministic.
    pub fn with_ambient(mut self, ambient: BTreeMap<OsString, OsString>) -> Self {
        self.ambient = Some(ambient);
        self
    }

    /// Prepared Session this plan launches.
    pub fn prepared(&self) -> &PreparedSession {
        self.prepared
    }

    /// Host identity and delivery environment.
    pub fn host(&self) -> &HostEnvironment {
        self.host
    }

    /// Optional native session file passed with `--resume`.
    pub fn resume(&self) -> Option<&Path> {
        self.resume
    }

    /// Build the fully sanitized child command.
    ///
    /// The program is `binary.path`, there is no shell, the cwd is the
    /// prepared Session cwd, the environment is cleared and replaced with
    /// [`build_child_environment`], and arguments follow the exact ADR-0004
    /// order. The provider key is inserted only into the child environment
    /// and is never placed in argv or error text.
    pub fn command(
        &self,
        binary: &VerifiedOmpBinary,
        provider_key: &Secret,
    ) -> Result<Command, LaunchError> {
        let prepared = self.prepared;
        prepared.model().validate()?;
        let paths = prepared.paths();

        let mut args = build_launch_args(
            &LaunchArgPaths {
                cwd: prepared.cwd(),
                native_session_dir: &paths.native_session_dir,
                prompt_path: &paths.prompt_path,
                overlay_path: &paths.overlay_path,
                model: prepared.model(),
                profile: *prepared.profile(),
            },
            self.resume,
        )?;

        let context = LaunchContext {
            paths,
            cwd: prepared.cwd(),
            profile: prepared.profile(),
            model: prepared.model(),
            resume: self.resume,
            host: self.host,
        };
        let extra_args = self
            .extension_hook
            .extra_args(&context)
            .map_err(|_| LaunchError::HookFailed)?;
        for arg in extra_args {
            validate_extra_arg(&arg)?;
            args.push(arg);
        }

        reject_secret_in_args(&args, provider_key)?;

        let ambient: BTreeMap<OsString, OsString> = match &self.ambient {
            Some(ambient) => ambient.clone(),
            None => std::env::vars_os().collect(),
        };
        let env =
            build_child_environment(&ambient, self.host, paths, prepared.model(), provider_key)?;

        let mut command = Command::new(binary.path.as_os_str());
        command.current_dir(prepared.cwd());
        command.env_clear();
        command.envs(env);
        command.args(args);
        Ok(command)
    }

    /// Load only the selected provider key, build the child command, and spawn
    /// the piped RPC connection.
    ///
    /// Missing or unavailable keys map to typed redacted errors with no
    /// provider switch. The keychain backend is scoped to
    /// `KEYCHAIN_SERVICE`; the account is `model.provider_account()`. The
    /// loaded [`Secret`] is registered with `redactor` so child stderr logs
    /// replace it with `[redacted]`, and never reaches argv or diagnostics.
    pub fn spawn(
        &self,
        binary: &VerifiedOmpBinary,
        keychain: &dyn Keychain,
        limits: RpcLimits,
        mut redactor: Redactor,
    ) -> Result<RpcConnection, LaunchError> {
        let model = self.prepared.model();
        model.validate()?;
        let provider_key =
            keychain
                .load(model.provider_account())
                .map_err(|error| match error {
                    KeychainError::NotFound => LaunchError::MissingProviderKey {
                        provider: model.provider,
                    },
                    KeychainError::Unavailable => LaunchError::KeychainUnavailable {
                        provider: model.provider,
                    },
                    other => LaunchError::KeychainFailure {
                        provider: model.provider,
                        error: other,
                    },
                })?;
        let command = self.command(binary, &provider_key)?;
        redactor.register_secret(provider_key.clone());
        drop(provider_key);
        RpcConnection::spawn(command, limits, redactor).map_err(LaunchError::Rpc)
    }
}

fn validate_extra_arg(arg: &OsString) -> Result<(), LaunchError> {
    let bytes = arg.as_encoded_bytes();
    if bytes.contains(&0) || bytes == b"--api-key" || bytes.starts_with(b"--api-key=") {
        return Err(LaunchError::ForbiddenArgument);
    }
    Ok(())
}

fn reject_secret_in_args(args: &[OsString], provider_key: &Secret) -> Result<(), LaunchError> {
    let needle = provider_key.expose_secret().as_bytes();
    if needle.is_empty() {
        return Ok(());
    }
    for arg in args {
        let bytes = arg.as_encoded_bytes();
        if bytes.windows(needle.len()).any(|window| window == needle) {
            return Err(LaunchError::SecretInArguments);
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::launch::profile::{SessionModel, SessionProfile};
    use crate::launch::session::{SessionRequest, prepare_session};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use tempfile::TempDir;
    use tessik_contract::Provider;
    use tessik_core::keychain::{Keychain, KeychainError};

    const SECRET_SENTINEL: &str = "sk-test-launch-secret-sentinel";

    fn prepared_mind(dir: &TempDir) -> PreparedSession {
        let tessik_home = dir.path().join("tessik-home");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let request = SessionRequest::new(
            &tessik_home,
            "sess-launch",
            SessionProfile::mind(),
            model,
            "system prompt",
            None,
        );
        prepare_session(&request).unwrap()
    }

    fn prepared_drone(dir: &TempDir) -> PreparedSession {
        let tessik_home = dir.path().join("tessik-home");
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let request = SessionRequest::new(
            &tessik_home,
            "drone-launch",
            SessionProfile::drone(),
            model,
            "system prompt",
            Some(&worktree),
        );
        prepare_session(&request).unwrap()
    }

    fn binary() -> VerifiedOmpBinary {
        VerifiedOmpBinary {
            path: PathBuf::from("/opt/omp/18.12.6/omp"),
            version: "18.12.6".to_string(),
            capabilities: crate::omp::OmpCapabilities {
                native_mid_turn_steering: true,
            },
        }
    }

    fn ambient() -> BTreeMap<OsString, OsString> {
        BTreeMap::from([
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("LANG"), OsString::from("C.UTF-8")),
            (OsString::from("TMPDIR"), OsString::from("/tmp")),
            (OsString::from("LC_ALL"), OsString::from("C")),
            (
                OsString::from("SSH_AUTH_SOCK"),
                OsString::from("/tmp/agent.sock"),
            ),
            (
                OsString::from("OMP_AUTH_BROKER_TOKEN"),
                OsString::from("ambient-token"),
            ),
            (
                OsString::from("PI_CONFIG_FILES"),
                OsString::from("/evil.yaml"),
            ),
            (
                OsString::from("XDG_CONFIG_HOME"),
                OsString::from("/tmp/xdg"),
            ),
            (
                OsString::from("HTTP_PROXY"),
                OsString::from("http://proxy.invalid"),
            ),
            (
                OsString::from("OTEL_EXPORTER_OTLP_ENDPOINT"),
                OsString::from("http://otel.invalid"),
            ),
            (
                OsString::from("ZAI_API_KEY"),
                OsString::from("ambient-other-key"),
            ),
            (OsString::from("HOME"), OsString::from("/home/ambient")),
        ])
    }

    fn host() -> HostEnvironment {
        HostEnvironment {
            git_author_name: Some("Tessik".to_string()),
            git_author_email: Some("tessik@example.test".to_string()),
            git_committer_name: Some("Tessik".to_string()),
            git_committer_email: None,
            delivery_env: BTreeMap::from([(
                OsString::from("TESSIK_DELIVERY_SAFE"),
                OsString::from("1"),
            )]),
        }
    }

    fn args_as_strings(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_str().unwrap().to_string())
            .collect()
    }

    fn env_map(command: &Command) -> BTreeMap<OsString, OsString> {
        command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_os_string(),
                    value
                        .unwrap_or_else(|| panic!("env {key:?} has no value"))
                        .to_os_string(),
                )
            })
            .collect()
    }

    #[test]
    fn mind_command_has_exact_args_and_sanitized_env() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_mind(&dir);
        let host = host();
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(ambient());
        let key = Secret::new(SECRET_SENTINEL);
        let command = plan.command(&binary(), &key).unwrap();

        assert_eq!(command.get_program(), OsStr::new("/opt/omp/18.12.6/omp"));
        assert_eq!(command.get_current_dir(), Some(prepared.cwd()));

        let paths = prepared.paths();
        let expected_args: Vec<String> = vec![
            "--mode".into(),
            "rpc".into(),
            "--no-ui".into(),
            "--cwd".into(),
            prepared.cwd().to_string_lossy().into_owned(),
            "--session-dir".into(),
            paths.native_session_dir.to_string_lossy().into_owned(),
            "--system-prompt".into(),
            paths.prompt_path.to_string_lossy().into_owned(),
            "--model".into(),
            "deepseek/deepseek-v4-flash".into(),
            "--thinking".into(),
            "high".into(),
            "--approval-mode".into(),
            "yolo".into(),
            "--no-extensions".into(),
            "--no-skills".into(),
            "--no-rules".into(),
            "--no-lsp".into(),
            "--no-pty".into(),
            "--config".into(),
            paths.overlay_path.to_string_lossy().into_owned(),
            "--no-tools".into(),
        ];
        assert_eq!(args_as_strings(&command), expected_args);
        assert!(
            !args_as_strings(&command)
                .iter()
                .any(|arg| arg.contains(SECRET_SENTINEL))
        );
        assert!(
            !args_as_strings(&command)
                .iter()
                .any(|arg| arg == "--api-key")
        );

        let expected_env = BTreeMap::from([
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("LANG"), OsString::from("C.UTF-8")),
            (OsString::from("TMPDIR"), OsString::from("/tmp")),
            (OsString::from("LC_ALL"), OsString::from("C")),
            (OsString::from("TESSIK_DELIVERY_SAFE"), OsString::from("1")),
            (OsString::from("GIT_AUTHOR_NAME"), OsString::from("Tessik")),
            (
                OsString::from("GIT_AUTHOR_EMAIL"),
                OsString::from("tessik@example.test"),
            ),
            (
                OsString::from("GIT_COMMITTER_NAME"),
                OsString::from("Tessik"),
            ),
            (
                OsString::from("HOME"),
                paths.home.as_os_str().to_os_string(),
            ),
            (
                OsString::from("PI_CODING_AGENT_DIR"),
                paths.coding_agent_dir.as_os_str().to_os_string(),
            ),
            (OsString::from("PI_CONFIG_DIR"), OsString::from(".omp")),
            (
                OsString::from("DEEPSEEK_API_KEY"),
                OsString::from(SECRET_SENTINEL),
            ),
        ]);
        assert_eq!(env_map(&command), expected_env);
        assert!(!env_map(&command).contains_key(OsStr::new("SSH_AUTH_SOCK")));
        assert!(!env_map(&command).contains_key(OsStr::new("ZAI_API_KEY")));
        assert!(!env_map(&command).contains_key(OsStr::new("HOME_AMBIENT")));
    }

    #[test]
    fn drone_command_has_exact_tool_allowlist_and_worktree_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_drone(&dir);
        let host = HostEnvironment::default();
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(ambient());
        let key = Secret::new(SECRET_SENTINEL);
        let command = plan.command(&binary(), &key).unwrap();
        let paths = prepared.paths();
        let expected_args: Vec<String> = vec![
            "--mode".into(),
            "rpc".into(),
            "--no-ui".into(),
            "--cwd".into(),
            prepared.cwd().to_string_lossy().into_owned(),
            "--session-dir".into(),
            paths.native_session_dir.to_string_lossy().into_owned(),
            "--system-prompt".into(),
            paths.prompt_path.to_string_lossy().into_owned(),
            "--model".into(),
            "deepseek/deepseek-v4-flash".into(),
            "--thinking".into(),
            "high".into(),
            "--approval-mode".into(),
            "yolo".into(),
            "--no-extensions".into(),
            "--no-skills".into(),
            "--no-rules".into(),
            "--no-lsp".into(),
            "--no-pty".into(),
            "--config".into(),
            paths.overlay_path.to_string_lossy().into_owned(),
            "--tools".into(),
            "read,bash,edit,write".into(),
        ];
        assert_eq!(args_as_strings(&command), expected_args);
        assert_eq!(command.get_current_dir(), Some(prepared.cwd()));
        assert_ne!(prepared.cwd(), paths.scratch_cwd.as_path());
        assert!(!env_map(&command).contains_key(OsStr::new("GIT_AUTHOR_NAME")));
    }

    #[test]
    fn resume_is_optional_and_precedes_hook_args() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_mind(&dir);
        let host = HostEnvironment::default();
        let resume = prepared.paths().native_session_dir.join("native.jsonl");
        let key = Secret::new(SECRET_SENTINEL);
        let command = LaunchPlan::with_resume(&prepared, &host, Some(&resume))
            .with_ambient(BTreeMap::new())
            .command(&binary(), &key)
            .unwrap();
        let args = args_as_strings(&command);
        let expecting_resume: Vec<String> =
            vec!["--resume".into(), resume.to_string_lossy().into_owned()];
        assert!(args.ends_with(&expecting_resume));
        assert!(!args.contains(&"--extension".to_string()));
    }

    struct FakeHook {
        args: Vec<OsString>,
        seen: Mutex<Option<(PathBuf, Option<PathBuf>, bool)>>,
        fail: bool,
    }

    impl FakeHook {
        fn new(args: Vec<OsString>, fail: bool) -> Self {
            Self {
                args,
                seen: Mutex::new(None),
                fail,
            }
        }

        fn taken(&self) -> Option<(PathBuf, Option<PathBuf>, bool)> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl ExtraExtensionHook for FakeHook {
        fn extra_args(&self, context: &LaunchContext<'_>) -> Result<Vec<OsString>, String> {
            *self.seen.lock().unwrap() = Some((
                context.paths.prompt_path.clone(),
                context.resume.map(Path::to_path_buf),
                context.profile.is_mind(),
            ));
            if self.fail {
                Err("hook-secret-sentinel-error".to_string())
            } else {
                Ok(self.args.clone())
            }
        }
    }

    #[test]
    fn hook_seam_default_adds_no_args_and_fake_hook_appends_after_resume() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_drone(&dir);
        let host = HostEnvironment::default();
        let resume = prepared.paths().native_session_dir.join("native.jsonl");
        let key = Secret::new(SECRET_SENTINEL);

        let default_plan = LaunchPlan::with_defaults(&prepared, &host);
        let default_command = default_plan.command(&binary(), &key).unwrap();
        let default_args = args_as_strings(&default_command);
        assert!(
            default_args.ends_with(&["--tools".to_string(), "read,bash,edit,write".to_string()])
        );

        let hook = FakeHook::new(
            vec![
                OsString::from("--extension"),
                OsString::from("/tmp/reviewed-hook.ts"),
            ],
            false,
        );
        let command = LaunchPlan::new(&prepared, &host, Some(&resume), &hook)
            .with_ambient(BTreeMap::new())
            .command(&binary(), &key)
            .unwrap();
        let args = args_as_strings(&command);
        let expected_tail: Vec<String> = vec![
            "--tools".into(),
            "read,bash,edit,write".into(),
            "--resume".into(),
            resume.to_string_lossy().into_owned(),
            "--extension".into(),
            "/tmp/reviewed-hook.ts".into(),
        ];
        assert!(args.ends_with(&expected_tail));
        let seen = hook.taken().unwrap();
        assert_eq!(seen.0, prepared.paths().prompt_path);
        assert_eq!(seen.1, Some(resume));
        assert!(!seen.2);

        // Hook failure is typed and its message is discarded.
        let failing = FakeHook::new(Vec::new(), true);
        let error = LaunchPlan::new(&prepared, &host, None, &failing)
            .with_ambient(BTreeMap::new())
            .command(&binary(), &key)
            .unwrap_err();
        assert!(matches!(error, LaunchError::HookFailed));
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("hook-secret-sentinel-error"));
    }

    #[test]
    fn hook_cannot_smuggle_api_key_flag_or_secret_value() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_mind(&dir);
        let host = HostEnvironment::default();
        let key = Secret::new(SECRET_SENTINEL);

        let api_key_hook = FakeHook::new(
            vec![OsString::from("--api-key"), OsString::from("value")],
            false,
        );
        let error = LaunchPlan::new(&prepared, &host, None, &api_key_hook)
            .with_ambient(BTreeMap::new())
            .command(&binary(), &key)
            .unwrap_err();
        assert!(matches!(error, LaunchError::ForbiddenArgument));

        let secret_hook = FakeHook::new(
            vec![OsString::from(format!("--extension={SECRET_SENTINEL}"))],
            false,
        );
        let error = LaunchPlan::new(&prepared, &host, None, &secret_hook)
            .with_ambient(BTreeMap::new())
            .command(&binary(), &key)
            .unwrap_err();
        assert!(matches!(error, LaunchError::SecretInArguments));
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(SECRET_SENTINEL));
    }

    struct TestKeychain {
        loaded: RefCell<Vec<String>>,
        result: Result<Secret, KeychainError>,
    }

    impl Keychain for TestKeychain {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            Ok(())
        }

        fn load(&self, account: &str) -> Result<Secret, KeychainError> {
            self.loaded.borrow_mut().push(account.to_string());
            self.result.clone()
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Ok(())
        }
    }

    #[test]
    fn spawn_missing_key_is_typed_redacted_and_loads_only_selected_provider() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_mind(&dir);
        let host = HostEnvironment::default();
        let plan = LaunchPlan::with_defaults(&prepared, &host);
        let keychain = TestKeychain {
            loaded: RefCell::new(Vec::new()),
            result: Err(KeychainError::NotFound),
        };
        let error = plan
            .spawn(
                &binary(),
                &keychain,
                RpcLimits::default(),
                Redactor::default(),
            )
            .err()
            .expect("missing key must fail before spawn");
        assert_eq!(
            error,
            LaunchError::MissingProviderKey {
                provider: Provider::Deepseek
            }
        );
        assert_eq!(*keychain.loaded.borrow(), vec!["deepseek".to_string()]);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(SECRET_SENTINEL));
        assert!(rendered.contains("deepseek"));

        let unavailable = TestKeychain {
            loaded: RefCell::new(Vec::new()),
            result: Err(KeychainError::Unavailable),
        };
        let error = plan
            .spawn(
                &binary(),
                &unavailable,
                RpcLimits::default(),
                Redactor::default(),
            )
            .err()
            .unwrap();
        assert_eq!(
            error,
            LaunchError::KeychainUnavailable {
                provider: Provider::Deepseek
            }
        );

        let zai_prepared = {
            let tessik_home = dir.path().join("zai-home");
            let worktree = dir.path().join("zai-worktree");
            std::fs::create_dir_all(&worktree).unwrap();
            let model = SessionModel::new(Provider::Zai, "glm-5.3-flashx", "high").unwrap();
            let request = SessionRequest::new(
                &tessik_home,
                "zai-sess",
                SessionProfile::drone(),
                model,
                "prompt",
                Some(&worktree),
            );
            prepare_session(&request).unwrap()
        };
        let zai_plan = LaunchPlan::with_defaults(&zai_prepared, &host);
        let zai_keychain = TestKeychain {
            loaded: RefCell::new(Vec::new()),
            result: Err(KeychainError::NotFound),
        };
        let error = zai_plan
            .spawn(
                &binary(),
                &zai_keychain,
                RpcLimits::default(),
                Redactor::default(),
            )
            .err()
            .unwrap();
        assert_eq!(
            error,
            LaunchError::MissingProviderKey {
                provider: Provider::Zai
            }
        );
        assert_eq!(*zai_keychain.loaded.borrow(), vec!["zai".to_string()]);

        let load_failure = TestKeychain {
            loaded: RefCell::new(Vec::new()),
            result: Err(KeychainError::Load),
        };
        let error = plan
            .spawn(
                &binary(),
                &load_failure,
                RpcLimits::default(),
                Redactor::default(),
            )
            .err()
            .unwrap();
        assert_eq!(
            error,
            LaunchError::KeychainFailure {
                provider: Provider::Deepseek,
                error: KeychainError::Load,
            }
        );
    }

    #[test]
    fn spawn_drops_secret_from_errors_when_binary_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_mind(&dir);
        let host = HostEnvironment::default();
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(BTreeMap::new());
        let keychain = TestKeychain {
            loaded: RefCell::new(Vec::new()),
            result: Ok(Secret::new(SECRET_SENTINEL)),
        };
        let missing_binary = VerifiedOmpBinary {
            path: dir.path().join("does-not-exist-omp"),
            version: "18.12.6".to_string(),
            capabilities: crate::omp::OmpCapabilities {
                native_mid_turn_steering: true,
            },
        };
        let error = plan
            .spawn(
                &missing_binary,
                &keychain,
                RpcLimits::default(),
                Redactor::default(),
            )
            .err()
            .expect("missing binary must fail spawn");
        assert!(matches!(error, LaunchError::Rpc(_)));
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(SECRET_SENTINEL));
    }

    #[test]
    fn plan_does_not_store_secret_in_debug_or_fields() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared_mind(&dir);
        let debug = format!("{prepared:?}");
        assert!(!debug.contains(SECRET_SENTINEL));
        let host = HostEnvironment::default();
        let plan = LaunchPlan::with_defaults(&prepared, &host);
        assert_eq!(plan.prepared().paths(), prepared.paths());
        assert!(plan.resume().is_none());
        assert!(std::ptr::eq(plan.host(), &host));
    }
}
