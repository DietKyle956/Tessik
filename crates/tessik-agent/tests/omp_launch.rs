//! Real-spawn acceptance tests for TES-64 Session launch isolation, environment
//! sanitization, single-key handoff, fixed launch arguments, strict overlay,
//! and the unused extra-extension hook seam.
//!
//! These tests use the real `tessik-omp-standin` child through
//! `LaunchPlan::spawn` and inspect its observation file instead of mocking the
//! child process.

#[cfg(unix)]
mod unix {
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use tessik_agent::launch::{
        ExtraExtensionHook, HostEnvironment, LaunchContext, LaunchError, LaunchPlan,
        NO_EXTRA_EXTENSION_HOOK, NoExtraExtensionHook, PreparedSession, SessionLiveness,
        SessionModel, SessionPaths, SessionProfile, SessionRequest, prepare_session,
    };
    use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::rpc::{DisposeOptions, DisposeTiming};
    use tessik_contract::{Provider, SessionKind};
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::redaction::Redactor;
    use tessik_core::secret::Secret;

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";

    const DEEPSEEK_MODEL_ID: &str = "deepseek-v4-flash";
    const ZAI_MODEL_ID: &str = "glm-5.3-flashx";
    const THINKING: &str = "high";

    const DEEPSEEK_SENTINEL: &str = "sk-deepseek-launch-sentinel-4f8a2c91d7";
    const ZAI_SENTINEL: &str = "sk-zai-launch-sentinel-b7e13d05a2";

    const AMBIENT_DEEPSEEK_KEY: &str = "sk-ambient-deepseek-must-not-reach-child";
    const AMBIENT_ZAI_KEY: &str = "sk-ambient-zai-must-not-reach-child";
    const AMBIENT_OPENAI_KEY: &str = "sk-ambient-openai-must-not-reach-child";
    const AMBIENT_ANTHROPIC_KEY: &str = "sk-ambient-anthropic-must-not-reach-child";
    const BROKER_TOKEN_SENTINEL: &str = "auth-broker-token-sentinel-c31d9e";

    const ALLOWED_AMBIENT: &[(&str, &str)] = &[
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("LANG", "en_US.UTF-8"),
        ("LC_ALL", "C.UTF-8"),
        ("LC_CTYPE", "C.UTF-8"),
        ("LC_MESSAGES", "C"),
        ("LC_NUMERIC", "C"),
        ("LC_TIME", "C"),
        ("LC_COLLATE", "C"),
        ("LC_MONETARY", "C"),
        ("TMPDIR", "/tmp/tessik-test-tmp"),
    ];

    const ALWAYS_FORBIDDEN_AMBIENT_KEYS: &[&str] = &[
        "SSH_AUTH_SOCK",
        "OMP_HOME",
        "PI_CONFIG_FILES",
        "PI_CUSTOM",
        "XDG_CONFIG_HOME",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "Http_Proxy",
        "https_proxy",
        "All_Proxy",
        "no_proxy",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "TES_SOCKET",
        "BROKER_TOKEN",
    ];

    const EXPECTED_DISABLED_PROVIDERS: &[&str] = &[
        "agent-plugins",
        "agents",
        "agents-md",
        "builtin-defaults",
        "claude",
        "claude-md",
        "claude-plugins",
        "cline",
        "codex",
        "cursor",
        "custom-context",
        "gemini",
        "github",
        "mcp-json",
        "native",
        "omp-managed",
        "omp-plugins",
        "opencode",
        "skillshare",
        "ssh-json",
        "vscode",
        "windsurf",
    ];

    const EXPECTED_MODEL_ROLES: &[&str] = &[
        "default",
        "smol",
        "slow",
        "vision",
        "plan",
        "commit",
        "tiny",
        "memory",
        "task",
        "advisor",
        "widget",
        "image",
        "web",
        "speech",
        "dictation",
        "judge",
    ];

    const HOST_DELIVERY_KEYS: &[(&str, &str)] = &[
        ("TESSIK_DELIVERY_CHANNEL", "test-channel"),
        ("TESSIK_TASK_REF", "TES-64"),
    ];

    fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
        let guard = tempfile::tempdir().expect("tempdir");
        let base = fs::canonicalize(guard.path()).expect("canonicalize tempdir");
        (guard, base)
    }

    fn path_string(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn standin_binary() -> VerifiedOmpBinary {
        VerifiedOmpBinary {
            path: PathBuf::from(STANDIN_PATH),
            version: OMP_VERSION.to_string(),
            capabilities: OmpCapabilities {
                native_mid_turn_steering: true,
            },
        }
    }

    fn deepseek_model() -> SessionModel {
        SessionModel::new(Provider::Deepseek, DEEPSEEK_MODEL_ID, THINKING).expect("deepseek model")
    }

    fn zai_model() -> SessionModel {
        SessionModel::new(Provider::Zai, ZAI_MODEL_ID, THINKING).expect("zai model")
    }

    fn minimal_ambient() -> BTreeMap<OsString, OsString> {
        BTreeMap::from([
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("LANG"), OsString::from("C.UTF-8")),
            (OsString::from("TMPDIR"), OsString::from("/tmp")),
        ])
    }

    fn ambient_with_forbidden() -> BTreeMap<OsString, OsString> {
        let mut ambient = BTreeMap::new();
        for (key, value) in ALLOWED_AMBIENT {
            ambient.insert(OsString::from(*key), OsString::from(*value));
        }
        let forbidden = [
            ("SSH_AUTH_SOCK", "/tmp/ssh-agent.sock"),
            ("OMP_HOME", "/ambient/omp"),
            ("PI_CONFIG_FILES", "/ambient/pi.yaml"),
            ("PI_CUSTOM", "ambient-pi"),
            ("XDG_CONFIG_HOME", "/ambient/xdg"),
            ("HTTP_PROXY", "http://proxy.invalid:8080"),
            ("HTTPS_PROXY", "https://proxy.invalid:8443"),
            ("ALL_PROXY", "socks5://proxy.invalid:1080"),
            ("NO_PROXY", "localhost"),
            ("Http_Proxy", "http://mixed-proxy.invalid"),
            ("https_proxy", "http://mixed-proxy-two.invalid"),
            ("All_Proxy", "socks5://mixed-proxy.invalid"),
            ("no_proxy", "example.test"),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://otel.invalid"),
            ("TES_SOCKET", "/tmp/tessik-broker.sock"),
            ("BROKER_TOKEN", BROKER_TOKEN_SENTINEL),
            ("HOME", "/ambient/home"),
            ("GIT_AUTHOR_NAME", "Ambient Author"),
            ("GIT_AUTHOR_EMAIL", "ambient-author@example.test"),
            ("GIT_COMMITTER_NAME", "Ambient Committer"),
            ("DEEPSEEK_API_KEY", AMBIENT_DEEPSEEK_KEY),
            ("ZAI_API_KEY", AMBIENT_ZAI_KEY),
            ("OPENAI_API_KEY", AMBIENT_OPENAI_KEY),
            ("ANTHROPIC_API_KEY", AMBIENT_ANTHROPIC_KEY),
        ];
        for (key, value) in forbidden {
            ambient.insert(OsString::from(key), OsString::from(value));
        }
        ambient
    }

    fn test_host() -> HostEnvironment {
        let mut host =
            HostEnvironment::new("Host Author", "host-author@example.test", "Host Committer")
                .with_committer_email("host-committer@example.test");
        for (key, value) in HOST_DELIVERY_KEYS {
            host = host.with_delivery_env(*key, *value);
        }
        host
    }

    fn expected_env_keys(provider_env_var: &str) -> Vec<String> {
        let mut keys: BTreeSet<String> = ALLOWED_AMBIENT
            .iter()
            .map(|(name, _)| (*name).to_string())
            .collect();
        for name in [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "HOME",
            "PI_CODING_AGENT_DIR",
            "PI_CONFIG_DIR",
        ] {
            keys.insert(name.to_string());
        }
        for (name, _) in HOST_DELIVERY_KEYS {
            keys.insert((*name).to_string());
        }
        keys.insert(provider_env_var.to_string());
        keys.into_iter().collect()
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(64);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        !needle.is_empty()
            && haystack
                .windows(needle.len())
                .any(|window| window == needle)
    }

    struct FakeKeychain {
        entries: Mutex<BTreeMap<String, Secret>>,
        load_error: Option<KeychainError>,
        loaded: Mutex<Vec<String>>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            Self {
                entries: Mutex::new(BTreeMap::new()),
                load_error: None,
                loaded: Mutex::new(Vec::new()),
            }
        }

        fn with_key(self, account: &str, value: &str) -> Self {
            self.entries
                .lock()
                .expect("lock entries")
                .insert(account.to_string(), Secret::new(value));
            self
        }

        fn with_load_error(mut self, error: KeychainError) -> Self {
            self.load_error = Some(error);
            self
        }

        fn loaded_accounts(&self) -> Vec<String> {
            self.loaded.lock().expect("lock loaded").clone()
        }
    }

    impl Keychain for FakeKeychain {
        fn store(&self, account: &str, secret: &Secret) -> Result<(), KeychainError> {
            self.entries
                .lock()
                .expect("lock entries")
                .insert(account.to_string(), secret.clone());
            Ok(())
        }

        fn load(&self, account: &str) -> Result<Secret, KeychainError> {
            self.loaded
                .lock()
                .expect("lock loaded")
                .push(account.to_string());
            if let Some(error) = self.load_error {
                return Err(error);
            }
            self.entries
                .lock()
                .expect("lock entries")
                .get(account)
                .cloned()
                .ok_or(KeychainError::NotFound)
        }

        fn delete(&self, account: &str) -> Result<(), KeychainError> {
            self.entries
                .lock()
                .expect("lock entries")
                .remove(account)
                .map(|_| ())
                .ok_or(KeychainError::NotFound)
        }
    }

    fn write_scenario(paths: &SessionPaths, scenario: Value) {
        let path = paths.home.join("standin-scenario.json");
        let bytes = serde_json::to_vec_pretty(&scenario).expect("serialize scenario");
        fs::write(&path, bytes).expect("write scenario");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("scenario mode");
    }

    fn read_observation(path: &Path) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(bytes) = fs::read(path)
                && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "observation file was not written: {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn spawn_observed(
        plan: &LaunchPlan<'_>,
        keychain: &FakeKeychain,
        paths: &SessionPaths,
    ) -> Value {
        let connection = plan
            .spawn(
                &standin_binary(),
                keychain,
                RpcLimits::default(),
                Redactor::default(),
            )
            .expect("spawn stand-in child");
        let outcome = connection.dispose_gracefully(DisposeOptions {
            send_abort: false,
            timing: DisposeTiming {
                graceful_wait: Duration::from_secs(5),
                kill_wait: Duration::from_secs(2),
            },
        });
        assert!(
            outcome.exited && !outcome.leftover_warning,
            "stand-in child did not exit cleanly: {outcome:?}"
        );
        assert_eq!(
            outcome.status_code,
            Some(0),
            "stand-in child exited with failure: {outcome:?}"
        );
        let observation = read_observation(&paths.home.join("standin-observation.json"));
        assert!(
            observation["lifecycle"]["started"].is_object(),
            "stand-in did not record start: {observation}"
        );
        assert_eq!(
            observation["lifecycle"]["exited"]["code"], 0,
            "stand-in did not record clean exit: {observation}"
        );
        observation
    }

    fn command_args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn command_env(command: &Command) -> BTreeMap<String, String> {
        command
            .get_envs()
            .map(|(key, value)| {
                let key = key.to_string_lossy().into_owned();
                let value = value
                    .unwrap_or_else(|| panic!("explicitly set env variable {key} has no value"))
                    .to_string_lossy()
                    .into_owned();
                (key, value)
            })
            .collect()
    }

    fn observation_argv(observation: &Value) -> Vec<String> {
        observation["argv"]
            .as_array()
            .expect("observation argv array")
            .iter()
            .map(|value| value.as_str().expect("argv string").to_string())
            .collect()
    }

    fn observation_env_keys(observation: &Value) -> Vec<String> {
        observation["envKeys"]
            .as_array()
            .expect("observation envKeys array")
            .iter()
            .map(|value| value.as_str().expect("envKey string").to_string())
            .collect()
    }

    /// Runtime-injected internal variables that can appear in a child's raw
    /// environment despite env_clear: the LLVM profile runtime adds
    /// `__LLVM_PROFILE_RT_INIT_ONCE` under cargo llvm-cov, and macOS adds
    /// `__CF_USER_TEXT_ENCODING`. Neither is launcher-controlled.
    const RUNTIME_INJECTED_ENV_KEYS: &[&str] =
        &["__LLVM_PROFILE_RT_INIT_ONCE", "__CF_USER_TEXT_ENCODING"];

    fn assert_observed_env_matches_expected(observation: &Value, provider_env_var: &str) {
        let observed: Vec<String> = observation_env_keys(observation)
            .into_iter()
            .filter(|key| !RUNTIME_INJECTED_ENV_KEYS.contains(&key.as_str()))
            .collect();
        assert_eq!(observed, expected_env_keys(provider_env_var));
    }

    fn expected_args(
        cwd: &Path,
        paths: &SessionPaths,
        model: &str,
        thinking: &str,
        profile_tools: &[&str],
        resume: Option<&Path>,
        extra: &[&str],
    ) -> Vec<String> {
        let mut args = vec![
            "--mode".to_string(),
            "rpc".to_string(),
            "--no-ui".to_string(),
            "--cwd".to_string(),
            path_string(cwd),
            "--session-dir".to_string(),
            path_string(&paths.native_session_dir),
            "--system-prompt".to_string(),
            path_string(&paths.prompt_path),
            "--model".to_string(),
            model.to_string(),
            "--thinking".to_string(),
            thinking.to_string(),
            "--approval-mode".to_string(),
            "yolo".to_string(),
            "--no-extensions".to_string(),
            "--no-skills".to_string(),
            "--no-rules".to_string(),
            "--no-lsp".to_string(),
            "--no-pty".to_string(),
            "--config".to_string(),
            path_string(&paths.overlay_path),
        ];
        args.extend(profile_tools.iter().map(|arg| (*arg).to_string()));
        if let Some(resume) = resume {
            args.push("--resume".to_string());
            args.push(path_string(resume));
        }
        args.extend(extra.iter().map(|arg| (*arg).to_string()));
        args
    }

    fn assert_dir_mode(path: &Path, expected: u32) {
        let metadata = fs::symlink_metadata(path).expect("stat directory");
        assert!(metadata.is_dir(), "{} is not a directory", path.display());
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            expected,
            "directory {} mode",
            path.display()
        );
    }

    fn assert_file_mode(path: &Path, expected: u32) {
        let metadata = fs::symlink_metadata(path).expect("stat file");
        assert!(
            metadata.is_file(),
            "{} is not a regular file",
            path.display()
        );
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            expected,
            "file {} mode",
            path.display()
        );
    }

    fn assert_managed_modes(tessik_home: &Path, prepared: &PreparedSession) {
        let paths = prepared.paths();
        let directories = [
            tessik_home.to_path_buf(),
            tessik_home.join("sessions"),
            paths.session_root.clone(),
            paths.native_session_dir.clone(),
            tessik_home.join("omp"),
            tessik_home.join("omp").join("sessions"),
            paths.omp_session_dir.clone(),
            paths.home.clone(),
            paths.home.join(".omp"),
            paths.coding_agent_dir.clone(),
            paths.scratch_cwd.clone(),
        ];
        for directory in &directories {
            assert_dir_mode(directory, 0o700);
        }
        for file in [
            &paths.prompt_path,
            &paths.overlay_path,
            &paths.transcript_path,
        ] {
            assert_file_mode(file, 0o600);
        }
    }

    fn assert_observed_path(
        observation: &Value,
        name: &str,
        expected_path: &Path,
        is_dir: bool,
        expected_mode: &str,
    ) {
        let entries = observation["observedPaths"]
            .as_array()
            .expect("observedPaths array");
        let entry = entries
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("missing observed path {name}: {entries:#?}"));
        let expected_string = path_string(expected_path);
        assert_eq!(
            entry["path"].as_str(),
            Some(expected_string.as_str()),
            "observed path {name}"
        );
        assert_eq!(entry["exists"].as_bool(), Some(true), "observed {name}");
        assert_eq!(entry["isDir"].as_bool(), Some(is_dir), "observed {name}");
        assert_eq!(entry["isFile"].as_bool(), Some(!is_dir), "observed {name}");
        assert_eq!(
            entry["mode"].as_str(),
            Some(expected_mode),
            "observed {name} mode"
        );
    }

    fn assert_common_flags(
        observation: &Value,
        prepared: &PreparedSession,
        expected_model: &str,
        expected_thinking: &str,
    ) {
        let paths = prepared.paths();
        let flags = &observation["flags"];
        assert_eq!(flags["mode"].as_str(), Some("rpc"));
        assert_eq!(
            observation["cwd"].as_str(),
            Some(path_string(prepared.cwd()).as_str()),
            "child cwd"
        );
        assert_eq!(
            flags["cwd"].as_str(),
            Some(path_string(prepared.cwd()).as_str())
        );
        assert_eq!(
            flags["sessionDir"].as_str(),
            Some(path_string(&paths.native_session_dir).as_str())
        );
        assert_eq!(
            flags["systemPrompt"].as_str(),
            Some(path_string(&paths.prompt_path).as_str())
        );
        assert_eq!(flags["model"].as_str(), Some(expected_model));
        assert_eq!(flags["thinking"].as_str(), Some(expected_thinking));
        assert_eq!(flags["approvalMode"].as_str(), Some("yolo"));
        assert_eq!(
            flags["config"].as_str(),
            Some(path_string(&paths.overlay_path).as_str())
        );
        for flag in [
            "noUi",
            "noExtensions",
            "noSkills",
            "noRules",
            "noLsp",
            "noPty",
        ] {
            assert_eq!(flags[flag].as_bool(), Some(true), "flag {flag}");
        }
        assert_eq!(
            observation["repeatedArgs"].as_array().map(Vec::len),
            Some(0),
            "fixed flags must not repeat"
        );
    }

    fn assert_strict_overlay(prepared: &PreparedSession) {
        let paths = prepared.paths();
        let overlay = prepared.overlay();
        let selector = format!("deepseek/{DEEPSEEK_MODEL_ID}");

        assert_eq!(overlay.marketplace_auto_update, "off");
        assert!(!overlay.mcp_enable_project_config);
        assert!(!overlay.telemetry_otlp_export_enabled);

        assert!(!overlay.skills_enabled);
        assert!(!overlay.skills_enable_skill_commands);
        assert!(!overlay.skills_enable_codex_user);
        assert!(!overlay.skills_enable_claude_user);
        assert!(!overlay.skills_enable_claude_project);
        assert!(!overlay.skills_enable_pi_user);
        assert!(!overlay.skills_enable_pi_project);
        assert!(!overlay.skills_enable_agents_user);
        assert!(!overlay.skills_enable_agents_project);
        assert!(overlay.skills_custom_directories.is_empty());
        assert!(overlay.extensions.is_empty());

        assert_eq!(
            overlay.enabled_providers,
            vec!["deepseek".to_string(), "zai".to_string()]
        );
        let mut disabled = overlay.disabled_providers.clone();
        disabled.sort();
        let mut expected_disabled: Vec<String> = EXPECTED_DISABLED_PROVIDERS
            .iter()
            .map(|provider| (*provider).to_string())
            .collect();
        expected_disabled.sort();
        assert_eq!(disabled, expected_disabled);

        assert!(!overlay.retry_enabled);
        assert!(!overlay.retry_model_fallback);
        assert!(overlay.retry_fallback_chains.is_empty());

        assert_eq!(overlay.model_roles.len(), EXPECTED_MODEL_ROLES.len());
        for role in EXPECTED_MODEL_ROLES {
            assert_eq!(
                overlay.model_roles.get(*role).map(String::as_str),
                Some(selector.as_str()),
                "model role {role} must be pinned"
            );
        }
        for role in overlay.model_roles.keys() {
            assert!(
                EXPECTED_MODEL_ROLES.contains(&role.as_str()),
                "unexpected model role {role}"
            );
        }

        assert!(overlay.compaction_enabled);
        assert_eq!(overlay.compaction_threshold_tokens, 250_000);
        assert_eq!(overlay.compaction_threshold_percent, -1);

        let yaml = prepared.overlay_yaml();
        let on_disk = fs::read(&paths.overlay_path).expect("read overlay file");
        assert_eq!(
            String::from_utf8(on_disk).expect("overlay utf8"),
            yaml,
            "on-disk overlay must match rendered overlay"
        );
        assert_file_mode(&paths.overlay_path, 0o600);

        let assert_block = |block: &str| {
            assert!(
                yaml.contains(block),
                "overlay YAML missing expected block:\n{block}\n--- actual ---\n{yaml}"
            );
        };
        assert_block("marketplace:\n  autoUpdate: \"off\"\n");
        assert_block("mcp:\n  enableProjectConfig: false\n");
        assert_block("telemetry:\n  otlpExportEnabled: false\n");
        assert_block(
            "skills:\n  enabled: false\n  enableSkillCommands: false\n  enableCodexUser: false\n  enableClaudeUser: false\n  enableClaudeProject: false\n  enablePiUser: false\n  enablePiProject: false\n  enableAgentsUser: false\n  enableAgentsProject: false\n  customDirectories: []\n",
        );
        assert_block("extensions: []\n");
        assert_block("enabledProviders:\n  - deepseek\n  - zai\n");
        let mut disabled_block = String::from("disabledProviders:\n");
        for provider in EXPECTED_DISABLED_PROVIDERS {
            disabled_block.push_str(&format!("  - {provider}\n"));
        }
        assert_block(&disabled_block);
        assert_block("retry:\n  enabled: false\n  modelFallback: false\n  fallbackChains: {}\n");
        let mut sorted_roles = EXPECTED_MODEL_ROLES.to_vec();
        sorted_roles.sort_unstable();
        let mut roles_block = String::from("modelRoles:\n");
        for role in sorted_roles {
            roles_block.push_str(&format!("  {role}: \"{selector}\"\n"));
        }
        assert_block(&roles_block);
        assert_block(
            "compaction:\n  enabled: true\n  thresholdTokens: 250000\n  thresholdPercent: -1\n",
        );
    }

    fn assert_absent_in_tree(root: &Path, needle: &str) {
        let needle_bytes = needle.as_bytes();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).expect("read dir") {
                let entry = entry.expect("dir entry");
                let path = entry.path();
                let file_type = entry.file_type().expect("file type");
                if file_type.is_dir() {
                    stack.push(path);
                } else if file_type.is_file() {
                    let bytes = fs::read(&path).expect("read file");
                    assert!(
                        !contains_bytes(&bytes, needle_bytes),
                        "secret plaintext leaked into {}",
                        path.display()
                    );
                }
            }
        }
    }

    fn assert_no_sentinel_in_text(text: &str, sentinel: &str, context: &str) {
        assert!(
            !text.contains(sentinel),
            "secret plaintext leaked into {context}"
        );
    }

    #[test]
    fn mind_filesystem_layout_modes_and_spawn() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home");
        let session_id = "mind-filesystem";
        let session_root = tessik_home.join("sessions").join(session_id);
        let transcript_path = session_root.join("transcript.jsonl");
        fs::create_dir_all(transcript_path.parent().expect("transcript parent"))
            .expect("create existing session root");
        fs::write(&transcript_path, b"{\"event\":\"preexisting\"}\n").expect("write transcript");
        fs::set_permissions(&transcript_path, fs::Permissions::from_mode(0o644))
            .expect("loose transcript mode");

        let model = deepseek_model();
        let system_prompt = "# Tessik Mind\nStatic system prompt content.\n";
        let request = SessionRequest::new(
            &tessik_home,
            session_id,
            SessionProfile::mind(),
            model,
            system_prompt,
            None,
        );
        let prepared = prepare_session(&request).expect("prepare mind session");

        let paths = prepared.paths();
        assert_eq!(paths.session_root, session_root);
        assert_eq!(paths.native_session_dir, session_root.join("omp"));
        assert_eq!(paths.transcript_path, transcript_path);
        assert_eq!(
            paths.omp_session_dir,
            tessik_home.join("omp").join("sessions").join(session_id)
        );
        assert_eq!(paths.home, paths.omp_session_dir.join("home"));
        assert_eq!(
            paths.coding_agent_dir,
            paths.home.join(".omp").join("agent")
        );
        assert_eq!(paths.prompt_path, paths.home.join("system-prompt.md"));
        assert_eq!(paths.overlay_path, paths.home.join("config-overlay.yaml"));
        assert_eq!(paths.scratch_cwd, paths.home.join("cwd"));
        assert_eq!(prepared.cwd(), paths.scratch_cwd.as_path());
        assert_eq!(prepared.profile().kind(), SessionKind::Mind);

        assert_eq!(
            fs::read(&transcript_path).expect("read transcript"),
            b"{\"event\":\"preexisting\"}\n",
            "prepare_session must not truncate an existing transcript"
        );
        assert_eq!(
            fs::read(&paths.prompt_path).expect("read prompt"),
            system_prompt.as_bytes()
        );

        write_scenario(
            paths,
            json!({
                "observePaths": [
                    {"name": "overlayPath", "path": path_string(&paths.overlay_path)},
                    {"name": "transcriptPath", "path": path_string(&paths.transcript_path)},
                    {"name": "sessionRoot", "path": path_string(&paths.session_root)},
                    {"name": "scratchCwd", "path": path_string(&paths.scratch_cwd)},
                    {"name": "codingAgentDir", "path": path_string(&paths.coding_agent_dir)},
                    {"name": "ompSessionDir", "path": path_string(&paths.omp_session_dir)},
                    {"name": "nativeSessionDir", "path": path_string(&paths.native_session_dir)},
                    {"name": "tessikHome", "path": path_string(&tessik_home)}
                ]
            }),
        );

        let host = test_host();
        let keychain = FakeKeychain::new().with_key("deepseek", DEEPSEEK_SENTINEL);
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(minimal_ambient());
        let observation = spawn_observed(&plan, &keychain, paths);

        assert_eq!(keychain.loaded_accounts(), vec!["deepseek".to_string()]);
        assert_common_flags(
            &observation,
            &prepared,
            &format!("deepseek/{DEEPSEEK_MODEL_ID}"),
            THINKING,
        );
        assert_eq!(observation["flags"]["noTools"].as_bool(), Some(true));
        assert!(observation["flags"]["tools"].is_null());
        assert!(observation["flags"]["resume"].is_null());
        let argv = observation_argv(&observation);
        assert!(argv.iter().any(|arg| arg == "--no-tools"));
        assert!(!argv.iter().any(|arg| arg == "--tools"));

        let values = &observation["envValues"];
        assert_eq!(
            values["HOME"].as_str(),
            Some(path_string(&paths.home).as_str())
        );
        assert_eq!(
            values["PI_CODING_AGENT_DIR"].as_str(),
            Some(path_string(&paths.coding_agent_dir).as_str())
        );
        assert_eq!(values["PI_CONFIG_DIR"].as_str(), Some(".omp"));
        assert_eq!(values["PATH"].as_str(), Some("/usr/bin:/bin"));
        assert_eq!(values["LANG"].as_str(), Some("C.UTF-8"));
        assert_eq!(values["TMPDIR"].as_str(), Some("/tmp"));

        assert_managed_modes(&tessik_home, &prepared);
        assert_eq!(
            fs::read(&transcript_path).expect("read transcript"),
            b"{\"event\":\"preexisting\"}\n"
        );
        assert_eq!(
            fs::read(&paths.prompt_path).expect("read prompt"),
            system_prompt.as_bytes()
        );
        assert_eq!(
            fs::read_to_string(&paths.overlay_path).expect("read overlay"),
            prepared.overlay_yaml()
        );

        assert_observed_path(&observation, "home", &paths.home, true, "0700");
        assert_observed_path(
            &observation,
            "systemPrompt",
            &paths.prompt_path,
            false,
            "0600",
        );
        assert_observed_path(
            &observation,
            "sessionDir",
            &paths.native_session_dir,
            true,
            "0700",
        );
        assert_observed_path(
            &observation,
            "overlayPath",
            &paths.overlay_path,
            false,
            "0600",
        );
        assert_observed_path(
            &observation,
            "transcriptPath",
            &paths.transcript_path,
            false,
            "0600",
        );
        assert_observed_path(
            &observation,
            "sessionRoot",
            &paths.session_root,
            true,
            "0700",
        );
        assert_observed_path(&observation, "scratchCwd", &paths.scratch_cwd, true, "0700");
        assert_observed_path(
            &observation,
            "codingAgentDir",
            &paths.coding_agent_dir,
            true,
            "0700",
        );
        assert_observed_path(
            &observation,
            "ompSessionDir",
            &paths.omp_session_dir,
            true,
            "0700",
        );
        assert_observed_path(
            &observation,
            "nativeSessionDir",
            &paths.native_session_dir,
            true,
            "0700",
        );
        assert_observed_path(&observation, "tessikHome", &tessik_home, true, "0700");
    }

    #[test]
    fn omp_logs_stay_only_under_isolated_session_home() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-logs");
        let ambient_home = base.join("ambient-home");
        let ambient_tmp = base.join("ambient-tmp");
        let ambient_xdg_config = base.join("ambient-xdg-config");
        let ambient_xdg_state = base.join("ambient-xdg-state");
        let ambient_xdg_data = base.join("ambient-xdg-data");
        let ambient_xdg_cache = base.join("ambient-xdg-cache");
        let ambient_omp = base.join("ambient-omp");
        let worktree = base.join("worktree-logs");
        for dir in [
            &ambient_home,
            &ambient_tmp,
            &ambient_xdg_config,
            &ambient_xdg_state,
            &ambient_xdg_data,
            &ambient_xdg_cache,
            &ambient_omp,
            &worktree,
        ] {
            fs::create_dir_all(dir).expect("create ambient dir");
        }
        let session_id = "drone-log-confinement";
        let request = SessionRequest::new(
            &tessik_home,
            session_id,
            SessionProfile::drone(),
            deepseek_model(),
            "# Log confinement prompt\n",
            Some(&worktree),
        );
        let prepared = prepare_session(&request).expect("prepare session");
        let paths = prepared.paths();
        write_scenario(paths, json!({"writeHomeLog": true}));

        let mut ambient = minimal_ambient();
        ambient.insert(
            OsString::from("HOME"),
            OsString::from(path_string(&ambient_home)),
        );
        ambient.insert(
            OsString::from("TMPDIR"),
            OsString::from(path_string(&ambient_tmp)),
        );
        for (name, dir) in [
            ("XDG_CONFIG_HOME", &ambient_xdg_config),
            ("XDG_STATE_HOME", &ambient_xdg_state),
            ("XDG_DATA_HOME", &ambient_xdg_data),
            ("XDG_CACHE_HOME", &ambient_xdg_cache),
            ("OMP_HOME", &ambient_omp),
        ] {
            ambient.insert(OsString::from(name), OsString::from(path_string(dir)));
        }
        let mut host = test_host();
        // Under cargo llvm-cov the instrumented stand-in writes a default
        // profile into its cwd when LLVM_PROFILE_FILE is absent. The launcher
        // drops ambient variables by design, so pass the profile path through
        // the host delivery allowlist to keep coverage output out of the
        // worktree confinement check.
        if let Some(profile_file) = std::env::var_os("LLVM_PROFILE_FILE") {
            let profile_file = PathBuf::from(profile_file);
            let profile_file = if profile_file.is_absolute() {
                profile_file
            } else {
                std::env::current_dir()
                    .expect("read test cwd")
                    .join(profile_file)
            };
            host = host.with_delivery_env("LLVM_PROFILE_FILE", profile_file);
        }
        let keychain = FakeKeychain::new().with_key("deepseek", DEEPSEEK_SENTINEL);
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(ambient);
        let observation = spawn_observed(&plan, &keychain, paths);

        assert_eq!(
            paths.home,
            tessik_home
                .join("omp")
                .join("sessions")
                .join(session_id)
                .join("home")
        );
        assert!(
            paths
                .home
                .starts_with(tessik_home.join("omp").join("sessions")),
            "isolated home escaped session root: {}",
            paths.home.display()
        );
        assert!(
            !paths.home.starts_with(&ambient_home) && !paths.home.starts_with(&worktree),
            "isolated home must not live under ambient home or worktree"
        );
        assert_eq!(
            observation["envValues"]["HOME"].as_str(),
            Some(path_string(&paths.home).as_str())
        );
        assert_eq!(
            observation["envValues"]["PI_CODING_AGENT_DIR"].as_str(),
            Some(path_string(&paths.coding_agent_dir).as_str())
        );
        assert_eq!(
            observation["envValues"]["PI_CONFIG_DIR"].as_str(),
            Some(".omp")
        );
        // ADR 0011 refines ADR 0004: TMPDIR stays in the minimal preserved
        // environment while SSH_AUTH_SOCK and XDG/config roots are removed.
        assert_eq!(
            observation["envValues"]["TMPDIR"].as_str(),
            Some(path_string(&ambient_tmp).as_str())
        );
        assert!(
            paths.coding_agent_dir.starts_with(&paths.home),
            "OMP agent dir escaped isolated home: {}",
            paths.coding_agent_dir.display()
        );
        let observed_env = observation_env_keys(&observation);
        for forbidden in [
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "OMP_HOME",
        ] {
            assert!(
                !observed_env.iter().any(|key| key == forbidden),
                "ambient log/config root {forbidden} reached child environment"
            );
        }

        let log_path = paths.home.join(".omp").join("logs").join("omp.log");
        assert_eq!(
            fs::read_to_string(&log_path).expect("read isolated OMP log"),
            "tessik-standin-omp-log\n"
        );
        assert_dir_mode(&paths.home.join(".omp").join("logs"), 0o700);
        assert_file_mode(&log_path, 0o600);
        assert!(
            paths.home.join("standin-observation.json").is_file(),
            "stand-in observation must live in the isolated home"
        );

        let mut omp_logs = Vec::new();
        let mut pending_dirs = vec![base.clone()];
        while let Some(dir) = pending_dirs.pop() {
            for entry in fs::read_dir(&dir).expect("walk log confinement tree") {
                let entry = entry.expect("walk entry");
                let path = entry.path();
                if entry.file_type().expect("walk file type").is_dir() {
                    pending_dirs.push(path);
                } else if path.file_name().and_then(|name| name.to_str()) == Some("omp.log") {
                    omp_logs.push(path);
                }
            }
        }
        assert_eq!(
            omp_logs,
            vec![log_path.clone()],
            "OMP logs must exist only under the isolated session home"
        );

        for empty_dir in [
            &ambient_home,
            &ambient_tmp,
            &ambient_xdg_config,
            &ambient_xdg_state,
            &ambient_xdg_data,
            &ambient_xdg_cache,
            &ambient_omp,
            &worktree,
        ] {
            assert!(
                fs::read_dir(empty_dir)
                    .expect("read ambient dir")
                    .next()
                    .is_none(),
                "ambient location received OMP files: {}",
                empty_dir.display()
            );
        }
        assert!(
            !tessik_home.join("logs").exists(),
            "OMP child wrote to the Hub log directory"
        );
        assert_absent_in_tree(&paths.home, DEEPSEEK_SENTINEL);
        assert_absent_in_tree(&tessik_home, DEEPSEEK_SENTINEL);
        assert_managed_modes(&tessik_home, &prepared);
    }

    #[test]
    fn drone_filesystem_layout_modes_and_spawn() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-drone");
        let worktree = base.join("worktree");
        fs::create_dir_all(&worktree).expect("create worktree");
        let worktree = fs::canonicalize(&worktree).expect("canonicalize worktree");
        let session_id = "drone-filesystem";
        let model = deepseek_model();
        let system_prompt = "# Tessik Drone\nStatic drone prompt.\n";
        let request = SessionRequest::new(
            &tessik_home,
            session_id,
            SessionProfile::drone(),
            model,
            system_prompt,
            Some(&worktree),
        );
        let prepared = prepare_session(&request).expect("prepare drone session");
        let paths = prepared.paths();
        assert_eq!(prepared.profile().kind(), SessionKind::Drone);
        assert_eq!(prepared.cwd(), worktree.as_path());
        assert_eq!(paths.scratch_cwd, paths.home.join("cwd"));
        assert_eq!(
            fs::read(&paths.prompt_path).expect("read prompt"),
            system_prompt.as_bytes()
        );

        write_scenario(
            paths,
            json!({
                "observePaths": [
                    {"name": "overlayPath", "path": path_string(&paths.overlay_path)},
                    {"name": "transcriptPath", "path": path_string(&paths.transcript_path)},
                    {"name": "scratchCwd", "path": path_string(&paths.scratch_cwd)},
                    {"name": "codingAgentDir", "path": path_string(&paths.coding_agent_dir)}
                ]
            }),
        );

        let host = test_host();
        let keychain = FakeKeychain::new().with_key("deepseek", DEEPSEEK_SENTINEL);
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(minimal_ambient());
        let observation = spawn_observed(&plan, &keychain, paths);

        assert_common_flags(
            &observation,
            &prepared,
            &format!("deepseek/{DEEPSEEK_MODEL_ID}"),
            THINKING,
        );
        assert_eq!(observation["flags"]["noTools"].as_bool(), Some(false));
        assert_eq!(
            observation["flags"]["tools"].as_str(),
            Some("read,bash,edit,write")
        );
        let argv = observation_argv(&observation);
        let tools_pair = ["--tools".to_string(), "read,bash,edit,write".to_string()];
        assert!(
            argv.windows(2).any(|window| window == tools_pair),
            "Drone argv must contain exact --tools allowlist: {argv:?}"
        );
        assert!(!argv.iter().any(|arg| arg == "--no-tools"));

        let values = &observation["envValues"];
        assert_eq!(
            values["HOME"].as_str(),
            Some(path_string(&paths.home).as_str())
        );
        assert_managed_modes(&tessik_home, &prepared);
        assert_eq!(
            fs::read(&paths.transcript_path).expect("read transcript"),
            Vec::<u8>::new(),
            "new transcript starts empty"
        );
        assert_observed_path(&observation, "home", &paths.home, true, "0700");
        assert_observed_path(
            &observation,
            "systemPrompt",
            &paths.prompt_path,
            false,
            "0600",
        );
        assert_observed_path(
            &observation,
            "sessionDir",
            &paths.native_session_dir,
            true,
            "0700",
        );
        assert_observed_path(
            &observation,
            "overlayPath",
            &paths.overlay_path,
            false,
            "0600",
        );
        assert_observed_path(
            &observation,
            "transcriptPath",
            &paths.transcript_path,
            false,
            "0600",
        );
        assert_observed_path(&observation, "scratchCwd", &paths.scratch_cwd, true, "0700");
        assert_observed_path(
            &observation,
            "codingAgentDir",
            &paths.coding_agent_dir,
            true,
            "0700",
        );
    }

    #[test]
    fn profile_liveness_policies_are_typed_and_preserve_tools_and_compaction() {
        let mind = SessionProfile::mind();
        assert_eq!(mind.liveness(), SessionLiveness::HubLifetime);
        assert!(mind.is_mind());
        assert!(!mind.is_drone());
        assert_eq!(mind.tool_args(), &["--no-tools"]);
        assert_eq!(mind.compaction().threshold_tokens, 250_000);

        let drone = SessionProfile::drone();
        assert_eq!(drone.liveness(), SessionLiveness::DroneActive);
        assert!(drone.is_drone());
        assert!(!drone.is_mind());
        assert_eq!(drone.tool_args(), &["--tools", "read,bash,edit,write"]);
        assert_eq!(drone.compaction(), mind.compaction());
    }

    #[test]
    fn profiles_reject_invalid_cwd_combinations() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-cwd");
        let worktree = base.join("worktree-cwd");
        fs::create_dir_all(&worktree).expect("create worktree");
        let model = deepseek_model();

        let mind_with_cwd = SessionRequest::new(
            &tessik_home,
            "mind-with-cwd",
            SessionProfile::mind(),
            model.clone(),
            "prompt",
            Some(&worktree),
        );
        assert_eq!(
            prepare_session(&mind_with_cwd).expect_err("Mind rejects drone cwd"),
            LaunchError::UnexpectedDroneCwd
        );

        let drone_without_cwd = SessionRequest::new(
            &tessik_home,
            "drone-without-cwd",
            SessionProfile::drone(),
            model.clone(),
            "prompt",
            None,
        );
        assert_eq!(
            prepare_session(&drone_without_cwd).expect_err("Drone requires cwd"),
            LaunchError::MissingDroneCwd
        );

        let relative = Path::new("relative/worktree");
        let drone_relative = SessionRequest::new(
            &tessik_home,
            "drone-relative",
            SessionProfile::drone(),
            model.clone(),
            "prompt",
            Some(relative),
        );
        match prepare_session(&drone_relative).expect_err("Drone rejects relative cwd") {
            LaunchError::InvalidCwd { path, reason } => {
                assert_eq!(path, relative);
                assert_eq!(reason, "must be absolute");
            }
            other => panic!("unexpected error for relative Drone cwd: {other:?}"),
        }

        let missing = base.join("missing-worktree");
        assert!(!missing.exists());
        let drone_missing = SessionRequest::new(
            &tessik_home,
            "drone-missing",
            SessionProfile::drone(),
            model,
            "prompt",
            Some(&missing),
        );
        match prepare_session(&drone_missing).expect_err("Drone rejects missing cwd") {
            LaunchError::InvalidCwd { path, reason } => {
                assert_eq!(path, missing);
                assert_eq!(reason, "does not exist");
            }
            other => panic!("unexpected error for missing Drone cwd: {other:?}"),
        }

        assert!(
            !tessik_home.exists(),
            "rejected Session preparation must not create state"
        );
    }

    #[test]
    fn environment_sanitization_and_single_key_handoff() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-env");
        let host = test_host();
        let ambient = ambient_with_forbidden();
        let binary = standin_binary();

        // Mind Session with the DeepSeek provider key.
        let mind_model = deepseek_model();
        let mind_request = SessionRequest::new(
            &tessik_home,
            "mind-env",
            SessionProfile::mind(),
            mind_model,
            "mind prompt",
            None,
        );
        let mind = prepare_session(&mind_request).expect("prepare mind env session");
        write_scenario(mind.paths(), json!({}));
        let mind_keychain = FakeKeychain::new()
            .with_key("deepseek", DEEPSEEK_SENTINEL)
            .with_key("zai", ZAI_SENTINEL);
        let mind_plan = LaunchPlan::with_defaults(&mind, &host).with_ambient(ambient.clone());
        let mind_secret = Secret::new(DEEPSEEK_SENTINEL);

        let mind_command = mind_plan
            .command(&binary, &mind_secret)
            .expect("build mind command");
        assert_eq!(
            Path::new(mind_command.get_program()),
            binary.path.as_path(),
            "program must be the verified OMP binary directly"
        );
        let mind_args = command_args(&mind_command);
        for arg in &mind_args {
            assert_no_sentinel_in_text(arg, DEEPSEEK_SENTINEL, "mind argv");
            assert_no_sentinel_in_text(arg, ZAI_SENTINEL, "mind argv");
        }
        assert!(
            !mind_args
                .iter()
                .any(|arg| arg == "--api-key" || arg.starts_with("--api-key="))
        );
        let mind_env = command_env(&mind_command);
        assert_eq!(
            mind_env.keys().cloned().collect::<Vec<_>>(),
            expected_env_keys("DEEPSEEK_API_KEY")
        );
        assert_eq!(
            mind_env.get("DEEPSEEK_API_KEY").map(String::as_str),
            Some(DEEPSEEK_SENTINEL)
        );
        assert!(!mind_env.contains_key("ZAI_API_KEY"));
        assert!(!mind_env.contains_key("OPENAI_API_KEY"));
        assert!(!mind_env.contains_key("ANTHROPIC_API_KEY"));
        for forbidden in ALWAYS_FORBIDDEN_AMBIENT_KEYS {
            assert!(
                !mind_env.contains_key(*forbidden),
                "forbidden ambient variable {forbidden} reached child env"
            );
        }
        assert_eq!(
            mind_env.get("HOME").map(String::as_str),
            Some(path_string(&mind.paths().home).as_str())
        );
        assert_eq!(
            mind_env.get("PI_CODING_AGENT_DIR").map(String::as_str),
            Some(path_string(&mind.paths().coding_agent_dir).as_str())
        );
        assert_eq!(
            mind_env.get("PI_CONFIG_DIR").map(String::as_str),
            Some(".omp")
        );
        assert_eq!(
            mind_env.get("GIT_AUTHOR_NAME").map(String::as_str),
            Some("Host Author")
        );
        assert_eq!(
            mind_env.get("GIT_AUTHOR_EMAIL").map(String::as_str),
            Some("host-author@example.test")
        );
        assert_eq!(
            mind_env.get("GIT_COMMITTER_NAME").map(String::as_str),
            Some("Host Committer")
        );
        assert_eq!(
            mind_env.get("GIT_COMMITTER_EMAIL").map(String::as_str),
            Some("host-committer@example.test")
        );
        for (key, value) in HOST_DELIVERY_KEYS {
            assert_eq!(mind_env.get(*key).map(String::as_str), Some(*value));
        }
        for (key, value) in ALLOWED_AMBIENT {
            assert_eq!(mind_env.get(*key).map(String::as_str), Some(*value));
        }
        assert!(
            !mind_env.values().any(|value| value == AMBIENT_DEEPSEEK_KEY
                || value == AMBIENT_ZAI_KEY
                || value == AMBIENT_OPENAI_KEY
                || value == AMBIENT_ANTHROPIC_KEY
                || value == BROKER_TOKEN_SENTINEL),
            "ambient credential values must not reach child env"
        );
        let deepseek_env_hits: Vec<String> = mind_env
            .iter()
            .filter(|(_, value)| value.contains(DEEPSEEK_SENTINEL))
            .map(|(key, _)| key.clone())
            .collect();
        assert_eq!(deepseek_env_hits, vec!["DEEPSEEK_API_KEY".to_string()]);
        assert!(mind_env.values().all(|value| !value.contains(ZAI_SENTINEL)));

        let mind_observation = spawn_observed(&mind_plan, &mind_keychain, mind.paths());
        assert_eq!(
            mind_keychain.loaded_accounts(),
            vec!["deepseek".to_string()],
            "only the active provider account may be loaded"
        );
        assert_observed_env_matches_expected(&mind_observation, "DEEPSEEK_API_KEY");
        for forbidden in ALWAYS_FORBIDDEN_AMBIENT_KEYS {
            assert!(
                !observation_env_keys(&mind_observation)
                    .iter()
                    .any(|key| key == forbidden),
                "forbidden ambient variable {forbidden} appeared in child environment"
            );
        }
        let mind_values = &mind_observation["envValues"];
        assert_eq!(
            mind_values["HOME"].as_str(),
            Some(path_string(&mind.paths().home).as_str())
        );
        assert_eq!(
            mind_values["PI_CODING_AGENT_DIR"].as_str(),
            Some(path_string(&mind.paths().coding_agent_dir).as_str())
        );
        assert_eq!(mind_values["PI_CONFIG_DIR"].as_str(), Some(".omp"));
        for (key, value) in ALLOWED_AMBIENT {
            assert_eq!(
                mind_values[*key].as_str(),
                Some(*value),
                "observed ambient value for {key}"
            );
        }
        let mind_hashes = mind_observation["envKeyHashes"]
            .as_object()
            .expect("envKeyHashes object");
        assert_eq!(
            mind_hashes.len(),
            1,
            "exactly one provider key hash may be observed: {mind_hashes:?}"
        );
        assert_eq!(
            mind_hashes.get("DEEPSEEK_API_KEY").and_then(Value::as_str),
            Some(sha256_hex(DEEPSEEK_SENTINEL.as_bytes()).as_str())
        );
        assert!(!mind_hashes.contains_key("ZAI_API_KEY"));
        for arg in observation_argv(&mind_observation) {
            assert_no_sentinel_in_text(&arg, DEEPSEEK_SENTINEL, "mind child argv");
            assert_no_sentinel_in_text(&arg, ZAI_SENTINEL, "mind child argv");
        }
        assert_absent_in_tree(&tessik_home, DEEPSEEK_SENTINEL);
        assert_absent_in_tree(&tessik_home, ZAI_SENTINEL);

        // Drone Session with the z.AI provider key.
        let worktree = base.join("drone-env-worktree");
        fs::create_dir_all(&worktree).expect("create worktree");
        let worktree = fs::canonicalize(&worktree).expect("canonicalize worktree");
        let drone_model = zai_model();
        let drone_request = SessionRequest::new(
            &tessik_home,
            "drone-env",
            SessionProfile::drone(),
            drone_model,
            "drone prompt",
            Some(&worktree),
        );
        let drone = prepare_session(&drone_request).expect("prepare drone env session");
        write_scenario(drone.paths(), json!({}));
        let drone_keychain = FakeKeychain::new()
            .with_key("deepseek", DEEPSEEK_SENTINEL)
            .with_key("zai", ZAI_SENTINEL);
        let drone_plan = LaunchPlan::with_defaults(&drone, &host).with_ambient(ambient.clone());
        let drone_secret = Secret::new(ZAI_SENTINEL);

        let drone_command = drone_plan
            .command(&binary, &drone_secret)
            .expect("build drone command");
        assert_eq!(
            Path::new(drone_command.get_program()),
            binary.path.as_path()
        );
        let drone_args = command_args(&drone_command);
        for arg in &drone_args {
            assert_no_sentinel_in_text(arg, DEEPSEEK_SENTINEL, "drone argv");
            assert_no_sentinel_in_text(arg, ZAI_SENTINEL, "drone argv");
        }
        assert!(
            !drone_args
                .iter()
                .any(|arg| arg == "--api-key" || arg.starts_with("--api-key="))
        );
        let drone_env = command_env(&drone_command);
        assert_eq!(
            drone_env.keys().cloned().collect::<Vec<_>>(),
            expected_env_keys("ZAI_API_KEY")
        );
        assert_eq!(
            drone_env.get("ZAI_API_KEY").map(String::as_str),
            Some(ZAI_SENTINEL)
        );
        assert!(!drone_env.contains_key("DEEPSEEK_API_KEY"));
        assert!(!drone_env.contains_key("OPENAI_API_KEY"));
        assert!(!drone_env.contains_key("ANTHROPIC_API_KEY"));
        for forbidden in ALWAYS_FORBIDDEN_AMBIENT_KEYS {
            assert!(!drone_env.contains_key(*forbidden));
        }
        let zai_env_hits: Vec<String> = drone_env
            .iter()
            .filter(|(_, value)| value.contains(ZAI_SENTINEL))
            .map(|(key, _)| key.clone())
            .collect();
        assert_eq!(zai_env_hits, vec!["ZAI_API_KEY".to_string()]);
        assert!(
            drone_env
                .values()
                .all(|value| !value.contains(DEEPSEEK_SENTINEL))
        );

        let drone_observation = spawn_observed(&drone_plan, &drone_keychain, drone.paths());
        assert_eq!(
            drone_keychain.loaded_accounts(),
            vec!["zai".to_string()],
            "only the active provider account may be loaded"
        );
        assert_observed_env_matches_expected(&drone_observation, "ZAI_API_KEY");
        let drone_values = &drone_observation["envValues"];
        assert_eq!(
            drone_values["HOME"].as_str(),
            Some(path_string(&drone.paths().home).as_str())
        );
        assert_eq!(
            drone_values["PI_CODING_AGENT_DIR"].as_str(),
            Some(path_string(&drone.paths().coding_agent_dir).as_str())
        );
        assert_eq!(drone_values["PI_CONFIG_DIR"].as_str(), Some(".omp"));
        for (key, value) in ALLOWED_AMBIENT {
            assert_eq!(
                drone_values[*key].as_str(),
                Some(*value),
                "observed ambient value for {key}"
            );
        }
        let drone_hashes = drone_observation["envKeyHashes"]
            .as_object()
            .expect("envKeyHashes object");
        assert_eq!(drone_hashes.len(), 1);
        assert_eq!(
            drone_hashes.get("ZAI_API_KEY").and_then(Value::as_str),
            Some(sha256_hex(ZAI_SENTINEL.as_bytes()).as_str())
        );
        assert!(!drone_hashes.contains_key("DEEPSEEK_API_KEY"));
        assert_eq!(
            drone_observation["flags"]["model"].as_str(),
            Some(format!("zai/{ZAI_MODEL_ID}").as_str())
        );
        assert_eq!(
            drone_observation["flags"]["tools"].as_str(),
            Some("read,bash,edit,write")
        );
        for arg in observation_argv(&drone_observation) {
            assert_no_sentinel_in_text(&arg, DEEPSEEK_SENTINEL, "drone child argv");
            assert_no_sentinel_in_text(&arg, ZAI_SENTINEL, "drone child argv");
        }
        assert_absent_in_tree(&tessik_home, DEEPSEEK_SENTINEL);
        assert_absent_in_tree(&tessik_home, ZAI_SENTINEL);
    }

    #[test]
    fn missing_unavailable_key_and_local_jev_fail_without_spawn() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-errors");
        let host = test_host();
        let binary = standin_binary();
        let model = deepseek_model();
        let request = SessionRequest::new(
            &tessik_home,
            "error-session",
            SessionProfile::mind(),
            model,
            "prompt",
            None,
        );
        let prepared = prepare_session(&request).expect("prepare error session");
        write_scenario(prepared.paths(), json!({}));
        let observation_path = prepared.paths().home.join("standin-observation.json");

        let missing_keychain = FakeKeychain::new().with_key("zai", ZAI_SENTINEL);
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(minimal_ambient());
        let missing = plan
            .spawn(
                &binary,
                &missing_keychain,
                RpcLimits::default(),
                Redactor::default(),
            )
            .err()
            .expect("missing provider key must fail");
        assert_eq!(
            missing,
            LaunchError::MissingProviderKey {
                provider: Provider::Deepseek
            }
        );
        assert_eq!(missing.auth_missing_provider(), Some(Provider::Deepseek));
        assert_eq!(
            missing_keychain.loaded_accounts(),
            vec!["deepseek".to_string()],
            "missing key must not switch accounts or providers"
        );
        assert!(
            !observation_path.exists(),
            "missing key must fail before spawning the child"
        );
        let missing_display = missing.to_string();
        let missing_debug = format!("{missing:?}");
        assert_no_sentinel_in_text(&missing_display, ZAI_SENTINEL, "missing-key Display output");
        assert_no_sentinel_in_text(&missing_debug, ZAI_SENTINEL, "missing-key Debug output");
        assert!(missing_display.contains("deepseek"));

        let unavailable_keychain = FakeKeychain::new()
            .with_key("deepseek", DEEPSEEK_SENTINEL)
            .with_load_error(KeychainError::Unavailable);
        let unavailable = plan
            .spawn(
                &binary,
                &unavailable_keychain,
                RpcLimits::default(),
                Redactor::default(),
            )
            .err()
            .expect("unavailable keychain must fail");
        assert_eq!(
            unavailable,
            LaunchError::KeychainUnavailable {
                provider: Provider::Deepseek
            }
        );
        assert_eq!(
            unavailable.auth_missing_provider(),
            Some(Provider::Deepseek)
        );
        let keychain_failure = LaunchError::KeychainFailure {
            provider: Provider::Deepseek,
            error: KeychainError::Load,
        };
        assert_eq!(keychain_failure.auth_missing_provider(), None);
        assert_eq!(
            unavailable_keychain.loaded_accounts(),
            vec!["deepseek".to_string()]
        );
        assert!(
            !observation_path.exists(),
            "keychain unavailable must fail before spawning the child"
        );
        let unavailable_display = unavailable.to_string();
        let unavailable_debug = format!("{unavailable:?}");
        assert_no_sentinel_in_text(
            &unavailable_display,
            DEEPSEEK_SENTINEL,
            "unavailable-keychain Display output",
        );
        assert_no_sentinel_in_text(
            &unavailable_debug,
            DEEPSEEK_SENTINEL,
            "unavailable-keychain Debug output",
        );

        let local_jev_error = SessionModel::new(Provider::LocalJev, "jev-1.14", "high")
            .expect_err("LocalJev rejected");
        assert_eq!(
            local_jev_error,
            LaunchError::UnsupportedProvider(Provider::LocalJev)
        );
        let direct_local = SessionModel {
            provider: Provider::LocalJev,
            model_id: "jev-1.14".to_string(),
            thinking_level: tessik_contract::ThinkingLevel::High,
        };
        assert_eq!(
            direct_local.validate(),
            Err(LaunchError::UnsupportedProvider(Provider::LocalJev))
        );
        let local_home = base.join("tessik-home-local-jev");
        let local_request = SessionRequest::new(
            &local_home,
            "local-jev",
            SessionProfile::mind(),
            direct_local,
            "prompt",
            None,
        );
        assert_eq!(
            prepare_session(&local_request).expect_err("LocalJev Session rejected"),
            LaunchError::UnsupportedProvider(Provider::LocalJev)
        );
        assert!(!local_home.exists());
    }

    #[test]
    fn mind_fixed_arguments_and_strict_overlay() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-mind-args");
        let host = test_host();
        let binary = standin_binary();
        let model = deepseek_model();
        let request = SessionRequest::new(
            &tessik_home,
            "mind-args",
            SessionProfile::mind(),
            model,
            "mind prompt",
            None,
        );
        let prepared = prepare_session(&request).expect("prepare mind session");
        write_scenario(prepared.paths(), json!({}));
        let paths = prepared.paths();
        let model_arg = format!("deepseek/{DEEPSEEK_MODEL_ID}");
        let expected = expected_args(
            prepared.cwd(),
            paths,
            &model_arg,
            THINKING,
            &["--no-tools"],
            None,
            &[],
        );

        let keychain = FakeKeychain::new().with_key("deepseek", DEEPSEEK_SENTINEL);
        let plan = LaunchPlan::with_defaults(&prepared, &host).with_ambient(minimal_ambient());
        let secret = Secret::new(DEEPSEEK_SENTINEL);
        let command = plan.command(&binary, &secret).expect("build command");
        assert_eq!(
            Path::new(command.get_program()),
            binary.path.as_path(),
            "no shell wrapper may wrap the verified binary"
        );
        assert_eq!(command_args(&command), expected);
        assert!(
            !command_args(&command).iter().any(|arg| {
                arg == "-c" || arg == "/bin/sh" || arg == "sh" || arg == "--api-key"
            })
        );

        let observation = spawn_observed(&plan, &keychain, paths);
        assert_eq!(observation_argv(&observation), expected);
        assert_common_flags(&observation, &prepared, &model_arg, THINKING);
        assert_eq!(observation["flags"]["noTools"].as_bool(), Some(true));
        assert!(observation["flags"]["tools"].is_null());
        assert!(observation["flags"]["resume"].is_null());
        assert_eq!(observation["unknownArgs"].as_array().map(Vec::len), Some(0));
        assert_strict_overlay(&prepared);
    }

    #[test]
    fn drone_fixed_arguments_resume_and_identical_strict_overlay() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-drone-args");
        let worktree = base.join("drone-worktree");
        fs::create_dir_all(&worktree).expect("create worktree");
        let worktree = fs::canonicalize(&worktree).expect("canonicalize worktree");
        let host = test_host();
        let binary = standin_binary();
        let model = deepseek_model();

        let mind_request = SessionRequest::new(
            &tessik_home,
            "mind-overlay-compare",
            SessionProfile::mind(),
            model.clone(),
            "mind prompt",
            None,
        );
        let mind = prepare_session(&mind_request).expect("prepare mind session");
        let drone_request = SessionRequest::new(
            &tessik_home,
            "drone-args",
            SessionProfile::drone(),
            model,
            "drone prompt",
            Some(&worktree),
        );
        let drone = prepare_session(&drone_request).expect("prepare drone session");
        write_scenario(drone.paths(), json!({}));
        let paths = drone.paths();
        let resume = paths.native_session_dir.join("drone-native-session.jsonl");
        let model_arg = format!("deepseek/{DEEPSEEK_MODEL_ID}");
        let expected = expected_args(
            drone.cwd(),
            paths,
            &model_arg,
            THINKING,
            &["--tools", "read,bash,edit,write"],
            Some(&resume),
            &[],
        );

        let keychain = FakeKeychain::new().with_key("deepseek", DEEPSEEK_SENTINEL);
        let plan =
            LaunchPlan::with_resume(&drone, &host, Some(&resume)).with_ambient(minimal_ambient());
        let secret = Secret::new(DEEPSEEK_SENTINEL);
        let command = plan.command(&binary, &secret).expect("build command");
        assert_eq!(Path::new(command.get_program()), binary.path.as_path());
        assert_eq!(command_args(&command), expected);
        assert!(
            !command_args(&command)
                .iter()
                .any(|arg| arg == "--no-tools" || arg == "--api-key")
        );

        let observation = spawn_observed(&plan, &keychain, paths);
        assert_eq!(observation_argv(&observation), expected);
        assert_common_flags(&observation, &drone, &model_arg, THINKING);
        assert_eq!(observation["flags"]["noTools"].as_bool(), Some(false));
        assert_eq!(
            observation["flags"]["tools"].as_str(),
            Some("read,bash,edit,write")
        );
        assert_eq!(
            observation["flags"]["resume"].as_str(),
            Some(path_string(&resume).as_str())
        );
        assert_eq!(
            observation["cwd"].as_str(),
            Some(path_string(&worktree).as_str())
        );
        assert_eq!(observation["unknownArgs"].as_array().map(Vec::len), Some(0));
        let resume_pair = ["--resume".to_string(), path_string(&resume)];
        assert!(
            observation_argv(&observation)
                .windows(2)
                .any(|window| window == resume_pair),
            "resume arguments must be exact and ordered"
        );

        assert_strict_overlay(&drone);
        assert_strict_overlay(&mind);
        assert_eq!(mind.overlay(), drone.overlay());
        assert_eq!(mind.overlay_yaml(), drone.overlay_yaml());
        assert_eq!(
            fs::read(&mind.paths().overlay_path).expect("read mind overlay"),
            fs::read(&drone.paths().overlay_path).expect("read drone overlay"),
            "Mind and Drone strict overlay files must be identical for the same model"
        );
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct CapturedContext {
        paths: SessionPaths,
        cwd: PathBuf,
        profile: SessionProfile,
        model: SessionModel,
        resume: Option<PathBuf>,
        host: HostEnvironment,
    }

    struct RecordingHook {
        args: Vec<OsString>,
        captured: Mutex<Option<CapturedContext>>,
    }

    impl RecordingHook {
        fn new(args: Vec<OsString>) -> Self {
            Self {
                args,
                captured: Mutex::new(None),
            }
        }

        fn returning(args: &[&str]) -> Self {
            Self::new(args.iter().map(OsString::from).collect())
        }

        fn captured(&self) -> Option<CapturedContext> {
            self.captured.lock().expect("lock captured").clone()
        }
    }

    impl ExtraExtensionHook for RecordingHook {
        fn extra_args(&self, context: &LaunchContext<'_>) -> Result<Vec<OsString>, String> {
            *self.captured.lock().expect("lock captured") = Some(CapturedContext {
                paths: context.paths.clone(),
                cwd: context.cwd.to_path_buf(),
                profile: *context.profile,
                model: context.model.clone(),
                resume: context.resume.map(Path::to_path_buf),
                host: context.host.clone(),
            });
            Ok(self.args.clone())
        }
    }

    struct FailingHook {
        message: String,
    }

    impl ExtraExtensionHook for FailingHook {
        fn extra_args(&self, _context: &LaunchContext<'_>) -> Result<Vec<OsString>, String> {
            Err(self.message.clone())
        }
    }

    fn call_extra_hook(
        hook: &dyn ExtraExtensionHook,
        context: &LaunchContext<'_>,
    ) -> Result<Vec<OsString>, String> {
        hook.extra_args(context)
    }

    #[test]
    fn extra_extension_hook_appends_safe_args_without_loading_extensions() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-hook");
        let host = test_host();
        let binary = standin_binary();
        let model = deepseek_model();
        let request = SessionRequest::new(
            &tessik_home,
            "hook-session",
            SessionProfile::mind(),
            model,
            "hook prompt",
            None,
        );
        let prepared = prepare_session(&request).expect("prepare hook session");
        write_scenario(prepared.paths(), json!({}));
        let paths = prepared.paths();
        let resume = paths.native_session_dir.join("resume-native.jsonl");
        let model_arg = format!("deepseek/{DEEPSEEK_MODEL_ID}");

        let context = LaunchContext {
            paths,
            cwd: prepared.cwd(),
            profile: prepared.profile(),
            model: prepared.model(),
            resume: Some(&resume),
            host: &host,
        };
        assert!(
            call_extra_hook(&NoExtraExtensionHook, &context)
                .expect("default hook")
                .is_empty()
        );
        assert!(
            call_extra_hook(&NO_EXTRA_EXTENSION_HOOK, &context)
                .expect("shared default hook")
                .is_empty()
        );

        let keychain = FakeKeychain::new().with_key("deepseek", DEEPSEEK_SENTINEL);
        let secret = Secret::new(DEEPSEEK_SENTINEL);

        let default_plan =
            LaunchPlan::with_defaults(&prepared, &host).with_ambient(minimal_ambient());
        let default_expected = expected_args(
            prepared.cwd(),
            paths,
            &model_arg,
            THINKING,
            &["--no-tools"],
            None,
            &[],
        );
        let default_command = default_plan
            .command(&binary, &secret)
            .expect("default command");
        assert_eq!(
            command_args(&default_command),
            default_expected,
            "default hook must add no extra arguments"
        );

        let hook = RecordingHook::returning(&["--extension-safe-flag", "safe-extension-value"]);
        let plan =
            LaunchPlan::new(&prepared, &host, Some(&resume), &hook).with_ambient(minimal_ambient());
        let expected = expected_args(
            prepared.cwd(),
            paths,
            &model_arg,
            THINKING,
            &["--no-tools"],
            Some(&resume),
            &["--extension-safe-flag", "safe-extension-value"],
        );
        let command = plan.command(&binary, &secret).expect("hooked command");
        let args = command_args(&command);
        assert_eq!(args, expected);
        let no_extensions_position = args
            .iter()
            .position(|arg| arg == "--no-extensions")
            .expect("--no-extensions must remain present");
        let hook_position = args
            .iter()
            .position(|arg| arg == "--extension-safe-flag")
            .expect("hook argument present");
        let resume_position = args
            .iter()
            .position(|arg| arg == "--resume")
            .expect("resume argument present");
        assert!(no_extensions_position < hook_position);
        assert!(resume_position < hook_position);
        assert_eq!(
            &args[args.len() - 2..],
            &[
                "--extension-safe-flag".to_string(),
                "safe-extension-value".to_string()
            ],
            "hook args must be appended last"
        );

        let observation = spawn_observed(&plan, &keychain, paths);
        assert_eq!(observation_argv(&observation), expected);
        assert_eq!(
            observation["flags"]["noExtensions"].as_bool(),
            Some(true),
            "--no-extensions must remain active with a hook"
        );
        assert_eq!(
            observation["flags"]["resume"].as_str(),
            Some(path_string(&resume).as_str())
        );
        assert_eq!(
            observation["unknownArgs"]
                .as_array()
                .expect("unknownArgs array")
                .iter()
                .map(|value| value.as_str().expect("unknown arg string").to_string())
                .collect::<Vec<_>>(),
            vec![
                "--extension-safe-flag".to_string(),
                "safe-extension-value".to_string()
            ],
            "child must receive hook args verbatim after fixed args"
        );
        assert!(
            prepared.overlay().extensions.is_empty(),
            "V1 hook must not load an extension file"
        );
        assert!(
            observation_argv(&observation)
                .iter()
                .all(|arg| !arg.contains("extension.ts"))
        );

        let captured = hook.captured().expect("hook context captured");
        assert_eq!(captured.paths, *paths);
        assert_eq!(captured.cwd, prepared.cwd());
        assert_eq!(captured.profile, *prepared.profile());
        assert_eq!(captured.model, *prepared.model());
        assert_eq!(captured.resume.as_deref(), Some(resume.as_path()));
        assert_eq!(captured.host, host);
    }

    #[test]
    fn extra_extension_hook_rejects_forbidden_and_secret_arguments() {
        let (_guard, base) = canonical_tempdir();
        let tessik_home = base.join("tessik-home-hook-reject");
        let host = test_host();
        let binary = standin_binary();
        let model = deepseek_model();
        let request = SessionRequest::new(
            &tessik_home,
            "hook-reject",
            SessionProfile::mind(),
            model,
            "hook prompt",
            None,
        );
        let prepared = prepare_session(&request).expect("prepare hook reject session");
        let secret = Secret::new(DEEPSEEK_SENTINEL);

        for forbidden in [
            vec!["--api-key".to_string()],
            vec![format!("--api-key={DEEPSEEK_SENTINEL}")],
        ] {
            let hook = RecordingHook::new(forbidden.iter().map(OsString::from).collect());
            let plan =
                LaunchPlan::new(&prepared, &host, None, &hook).with_ambient(minimal_ambient());
            assert_eq!(
                plan.command(&binary, &secret)
                    .expect_err("forbidden --api-key hook arg"),
                LaunchError::ForbiddenArgument
            );
        }

        for leaking in [
            vec![format!("--extension-config={DEEPSEEK_SENTINEL}")],
            vec![DEEPSEEK_SENTINEL.to_string()],
        ] {
            let hook = RecordingHook::new(leaking.iter().map(OsString::from).collect());
            let plan =
                LaunchPlan::new(&prepared, &host, None, &hook).with_ambient(minimal_ambient());
            let error = plan
                .command(&binary, &secret)
                .expect_err("secret-bearing hook arg");
            assert_eq!(error, LaunchError::SecretInArguments);
            assert_no_sentinel_in_text(&error.to_string(), DEEPSEEK_SENTINEL, "command error");
            assert_no_sentinel_in_text(&format!("{error:?}"), DEEPSEEK_SENTINEL, "command debug");
        }

        let failing = FailingHook {
            message: format!("hook exploded with {DEEPSEEK_SENTINEL}"),
        };
        let plan =
            LaunchPlan::new(&prepared, &host, None, &failing).with_ambient(minimal_ambient());
        let error = plan.command(&binary, &secret).expect_err("failing hook");
        assert_eq!(error, LaunchError::HookFailed);
        let display = error.to_string();
        let debug = format!("{error:?}");
        for text in [&display, &debug] {
            assert_no_sentinel_in_text(text, DEEPSEEK_SENTINEL, "hook failure output");
            assert!(
                !text.contains("hook exploded"),
                "hook-provided prose must be discarded"
            );
        }
    }
}

#[cfg(not(unix))]
mod non_unix {
    use tessik_agent::launch::{
        LaunchError, SessionModel, SessionProfile, SessionRequest, prepare_session,
    };
    use tessik_contract::Provider;

    #[test]
    fn prepare_session_reports_owner_only_unsupported_on_non_unix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tessik_home = dir.path().join("tessik-home");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high")
            .expect("valid model");
        let request = SessionRequest::new(
            &tessik_home,
            "mind-non-unix",
            SessionProfile::mind(),
            model,
            "prompt",
            None,
        );
        let error = prepare_session(&request).expect_err("owner-only unsupported");
        assert_eq!(error, LaunchError::OwnerOnlyUnsupported);
    }
}
