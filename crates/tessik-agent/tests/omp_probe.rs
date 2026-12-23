//! Acceptance tests for the TES-72 pinned manifest loader, owner-only probe
//! cache, and credential-free isolated OMP scratch startup probe.

use std::fs;
use std::path::Path;

use tessik_agent::omp::{
    OMP_MANIFEST_PATH, OmpManifestError, OwnerOnlyError, PINNED_OMP_MANIFEST_BYTES,
    ProbeCacheError, load_manifest_bytes, load_manifest_file, load_pinned_manifest,
    probe_cache_path, sha256_hex,
};

/// Compact valid manifest whose exact raw-byte SHA-256 was computed
/// independently with `printf '%s' ... | sha256sum`.
const KNOWN_MANIFEST_JSON: &str = r#"{"version":"18.12.6","protocol":1,"targets":{"aarch64-apple-darwin":{"url":"https://example.test/omp","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},"aarch64-unknown-linux-gnu":{"url":"https://example.test/omp","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},"x86_64-apple-darwin":{"url":"https://example.test/omp","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},"x86_64-pc-windows-msvc":{"url":"https://example.test/omp","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},"x86_64-unknown-linux-gnu":{"url":"https://example.test/omp","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}},"capabilities":{"native_mid_turn_steering":true}}"#;
const KNOWN_MANIFEST_SHA256: &str =
    "dcffda1577f3bde1a52cd595f9c1afc9ad7bc97d45c5f07082136261d485e13f";

#[test]
fn manifest_bytes_loader_hashes_exact_raw_bytes_with_known_vector() {
    let loaded = load_manifest_bytes(KNOWN_MANIFEST_JSON.as_bytes()).expect("valid manifest");
    assert_eq!(loaded.sha256, KNOWN_MANIFEST_SHA256);
    assert_eq!(loaded.manifest.version, "18.12.6");
    assert!(loaded.manifest.capabilities.native_mid_turn_steering);

    let spaced = format!("{KNOWN_MANIFEST_JSON}\n");
    let loaded_spaced = load_manifest_bytes(spaced.as_bytes()).expect("valid spaced manifest");
    assert_ne!(loaded_spaced.sha256, KNOWN_MANIFEST_SHA256);
    assert_eq!(loaded_spaced.sha256, sha256_hex(spaced.as_bytes()));
    assert_eq!(loaded_spaced.manifest, loaded.manifest);
}

#[test]
fn manifest_file_loader_hashes_raw_file_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manifest.json");
    let bytes = format!("{KNOWN_MANIFEST_JSON}\n");
    fs::write(&path, bytes.as_bytes()).unwrap();

    let loaded = load_manifest_file(&path).expect("load manifest file");
    assert_eq!(loaded.sha256, sha256_hex(bytes.as_bytes()));
    assert_eq!(loaded.manifest.version, "18.12.6");
}

#[test]
fn manifest_loader_keeps_strict_validation() {
    let error = load_manifest_bytes(b"{").expect_err("truncated JSON must fail");
    assert!(matches!(error, OmpManifestError::InvalidJson(_)));

    let mut value: serde_json::Value = serde_json::from_str(KNOWN_MANIFEST_JSON).unwrap();
    value["unexpected"] = serde_json::json!(true);
    let error =
        load_manifest_bytes(value.to_string().as_bytes()).expect_err("unknown field must fail");
    assert_eq!(
        error,
        OmpManifestError::UnknownField("unexpected".to_string())
    );
}

#[test]
fn pinned_manifest_bytes_are_embedded_from_repository_resource() {
    let loaded = load_pinned_manifest().expect("embedded pinned manifest parses");
    assert_eq!(loaded.manifest.version, "18.12.6");
    assert!(loaded.manifest.capabilities.native_mid_turn_steering);
    assert_eq!(loaded.sha256, sha256_hex(PINNED_OMP_MANIFEST_BYTES));

    let repo_manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(OMP_MANIFEST_PATH);
    let repo_bytes = fs::read(&repo_manifest).expect("repository manifest is readable");
    assert_eq!(PINNED_OMP_MANIFEST_BYTES, repo_bytes.as_slice());
    assert_eq!(loaded.sha256, sha256_hex(&repo_bytes));
}

#[test]
fn probe_cache_path_requires_lowercase_hex_sha_and_absolute_home() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("tessik-home");
    let sha = "a".repeat(64);
    assert_eq!(
        probe_cache_path(&home, &sha).expect("valid key"),
        home.join("omp").join(format!("probe-{sha}.json"))
    );
    for bad in [
        String::new(),
        "abc".to_string(),
        "A".repeat(64),
        "g".repeat(64),
        "../escape".to_string(),
        "a".repeat(65),
    ] {
        assert_eq!(
            probe_cache_path(&home, &bad).expect_err("invalid sha must fail"),
            ProbeCacheError::InvalidManifestSha256
        );
    }
    assert_eq!(
        probe_cache_path(Path::new("relative"), &sha).expect_err("relative home must fail"),
        ProbeCacheError::OwnerOnly(OwnerOnlyError::InvalidPath {
            reason: "must be absolute"
        })
    );
}

#[cfg(unix)]
mod unix {
    use super::*;

    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, MutexGuard};
    use std::time::Duration;

    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tessik_agent::launch::{LaunchError, SessionModel};
    use tessik_agent::omp::{
        LoadedOmpManifest, OmpBinaryError, OmpCapabilities, OwnerOnlyError, PROBE_HOST_TOOL_NAME,
        ProbeCacheEntry, ProbeCacheError, ProbeError, ProbeErrorKind, ProbeReport,
        ProbeTempHomeError, SUPPORTED_TARGETS, ScratchProbeReport, StartupProbeRequest,
        VerifiedOmpBinary, current_target, load_manifest_bytes, probe_host_tool_definition,
        read_probe_cache, run_scratch_probe, run_startup_probe, write_probe_cache,
    };
    use tessik_agent::rpc::error::{
        CapabilityMismatchDetail, HandshakeStage, ProtocolFailure, RpcFailure,
    };
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::rpc::schema::canonical_schema_hash;
    use tessik_contract::Provider;

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const SENTINEL_KEY: &str = "sk-probe-sentinel-never-reach-child-7c1e";
    const RUNTIME_INJECTED_ENV_KEYS: &[&str] = &[
        "__LLVM_PROFILE_RT_INIT_ONCE",
        "__CF_USER_TEXT_ENCODING",
        // The test-only /bin/sh wrapper re-exports SHLVL/PWD after exec.
        "SHLVL",
        "PWD",
    ];

    fn shell_quote(path: &Path) -> String {
        let raw = path.to_string_lossy();
        format!("'{}'", raw.replace('\'', "'\\''"))
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set mode");
    }

    /// Unix file descriptors are shared across threads, so a child forked by a
    /// concurrent test while another test still holds its wrapper script open
    /// for writing can make `execve` fail transiently with `ETXTBSY`. Serialize
    /// wrapper writes against spawns so the test harness never races itself.
    static PROBE_EXEC_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn probe_exec_lock() -> MutexGuard<'static, ()> {
        PROBE_EXEC_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    struct ProbeFixture {
        _dir: TempDir,
        tessik_home: PathBuf,
        hub_exe: PathBuf,
        wrapper_path: PathBuf,
        observation_path: PathBuf,
        spawn_log: PathBuf,
        loaded: LoadedOmpManifest,
        ambient: BTreeMap<OsString, OsString>,
        steering: bool,
    }

    impl ProbeFixture {
        fn new(scenario: Value, steering: bool, version_output: &str) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().to_path_buf();
            let tessik_home = root.join("tessik-state");
            let bin_dir = root.join("bin");
            fs::create_dir_all(&bin_dir).expect("bin dir");
            set_mode(&bin_dir, 0o700);
            let hub_exe = bin_dir.join("tessik-hub");
            let observation_path = root.join("observation.json");
            let spawn_log = root.join("spawn.log");
            let scenario_path = root.join("scenario.json");

            let mut scenario = scenario;
            let object = scenario.as_object_mut().expect("scenario object");
            object.insert(
                "observationPath".to_string(),
                json!(observation_path.to_string_lossy()),
            );
            object.entry("observePaths").or_insert_with(|| {
                json!([
                    {"name": "overlay", "path": "config-overlay.yaml"},
                    {"name": "cwd", "path": "cwd"},
                    {"name": "ompConfig", "path": ".omp"},
                    {"name": "ompAgent", "path": ".omp/agent"},
                ])
            });
            let mut scenario_bytes = serde_json::to_vec(&scenario).expect("encode scenario");
            scenario_bytes.push(b'\n');
            fs::write(&scenario_path, &scenario_bytes).expect("write scenario");
            set_mode(&scenario_path, 0o600);

            let script = format!(
                "#!/bin/sh\n\
                 case \"$1\" in\n\
                   --version) printf 'omp/{version_output}\\n'; exit 0;;\n\
                 esac\n\
                 unset PWD SHLVL\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\"; done < {scenario} > \"$HOME/standin-scenario.json\"\n\
                 printf 'spawn\\n' >> {spawn_log}\n\
                 exec {standin} \"$@\"\n",
                scenario = shell_quote(&scenario_path),
                spawn_log = shell_quote(&spawn_log),
                standin = shell_quote(Path::new(STANDIN_PATH)),
            );
            let wrapper_path = bin_dir.join("omp-wrapper");
            {
                let _guard = probe_exec_lock();
                fs::write(&wrapper_path, script.as_bytes()).expect("write wrapper");
                set_mode(&wrapper_path, 0o700);
            }
            let wrapper_hash = sha256_hex(script.as_bytes());

            let mut targets = serde_json::Map::new();
            for target in SUPPORTED_TARGETS {
                targets.insert(
                    target.to_string(),
                    json!({
                        "url": format!("https://example.test/omp/{OMP_VERSION}/{target}/omp"),
                        "sha256": wrapper_hash,
                    }),
                );
            }
            let manifest_value = json!({
                "version": OMP_VERSION,
                "protocol": 1,
                "targets": Value::Object(targets),
                "capabilities": { "native_mid_turn_steering": steering },
            });
            let manifest_json = manifest_value.to_string();
            let loaded =
                load_manifest_bytes(manifest_json.as_bytes()).expect("test manifest valid");

            let mut ambient = BTreeMap::new();
            for (key, value) in [
                ("PATH", "/usr/bin:/bin"),
                ("LANG", "en_US.UTF-8"),
                ("LC_ALL", "C.UTF-8"),
                ("TMPDIR", "/tmp"),
                ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
                ("DEEPSEEK_API_KEY", SENTINEL_KEY),
                ("ZAI_API_KEY", "sk-ambient-zai-sentinel"),
                ("OPENAI_API_KEY", "sk-ambient-openai-sentinel"),
                ("OMP_AUTH_BROKER_TOKEN", "broker-token-sentinel"),
                ("PI_CONFIG_FILES", "/evil.yaml"),
                ("XDG_CONFIG_HOME", "/tmp/xdg"),
                ("HTTP_PROXY", "http://proxy.invalid"),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://otel.invalid"),
                ("HOME", "/home/ambient"),
            ] {
                ambient.insert(OsString::from(key), OsString::from(value));
            }

            Self {
                _dir: dir,
                tessik_home,
                hub_exe,
                wrapper_path,
                observation_path,
                spawn_log,
                loaded,
                ambient,
                steering,
            }
        }

        fn model() -> SessionModel {
            SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("model")
        }

        fn run_with(
            &self,
            limits: RpcLimits,
            override_path: Option<&Path>,
            ambient: &BTreeMap<OsString, OsString>,
            target: Option<&str>,
        ) -> Result<ProbeReport, ProbeError> {
            let request = StartupProbeRequest::new(
                &self.loaded,
                &self.tessik_home,
                &self.hub_exe,
                Self::model(),
                limits,
            )
            .with_override_path(override_path)
            .with_ambient(Some(ambient))
            .with_target(target);
            let _guard = probe_exec_lock();
            run_startup_probe(request)
        }

        fn run(&self, limits: RpcLimits) -> Result<ProbeReport, ProbeError> {
            self.run_with(
                limits,
                Some(&self.wrapper_path),
                &self.ambient,
                current_target(),
            )
        }

        fn run_loaded(
            &self,
            loaded: &LoadedOmpManifest,
            limits: RpcLimits,
        ) -> Result<ProbeReport, ProbeError> {
            let request = StartupProbeRequest::new(
                loaded,
                &self.tessik_home,
                &self.hub_exe,
                Self::model(),
                limits,
            )
            .with_override_path(Some(&self.wrapper_path))
            .with_ambient(Some(&self.ambient))
            .with_target(current_target());
            let _guard = probe_exec_lock();
            run_startup_probe(request)
        }

        fn manifest_variant(&self, steering: bool, suffix: &str) -> LoadedOmpManifest {
            let value = json!({
                "version": self.loaded.manifest.version,
                "protocol": self.loaded.manifest.protocol,
                "targets": self.loaded.manifest.targets,
                "capabilities": { "native_mid_turn_steering": steering },
            });
            let mut raw = value.to_string();
            raw.push_str(suffix);
            load_manifest_bytes(raw.as_bytes()).expect("variant manifest valid")
        }

        fn create_omp_dirs(&self) {
            fs::create_dir_all(self.tessik_home.join("omp")).expect("create omp dirs");
            set_mode(&self.tessik_home, 0o700);
            set_mode(&self.tessik_home.join("omp"), 0o700);
        }

        fn omp_dir(&self) -> PathBuf {
            self.tessik_home.join("omp")
        }

        fn cache_path(&self) -> PathBuf {
            self.omp_dir()
                .join(format!("probe-{}.json", self.loaded.sha256))
        }

        fn spawn_count(&self) -> usize {
            fs::read_to_string(&self.spawn_log)
                .map(|text| text.lines().count())
                .unwrap_or(0)
        }

        fn read_observation(&self) -> Value {
            let bytes = fs::read(&self.observation_path).unwrap_or_else(|error| {
                panic!(
                    "failed to read observation {}: {error}",
                    self.observation_path.display()
                )
            });
            serde_json::from_slice(&bytes).expect("observation is valid JSON")
        }
    }

    fn control_commands(observation: &Value) -> &Vec<Value> {
        observation["lifecycle"]["controlCommands"]
            .as_array()
            .expect("controlCommands array")
    }

    fn control_types(observation: &Value) -> Vec<&str> {
        control_commands(observation)
            .iter()
            .map(|command| {
                command["type"]
                    .as_str()
                    .expect("control command type is a string")
            })
            .collect()
    }

    fn observed_env_keys(observation: &Value) -> Vec<String> {
        observation["envKeys"]
            .as_array()
            .expect("envKeys array")
            .iter()
            .map(|key| key.as_str().expect("envKey string").to_string())
            .filter(|key| !RUNTIME_INJECTED_ENV_KEYS.contains(&key.as_str()))
            .collect()
    }

    fn observed_path<'a>(observation: &'a Value, name: &str) -> &'a Value {
        observation["observedPaths"]
            .as_array()
            .expect("observedPaths array")
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("observed path `{name}` missing: {observation}"))
    }

    fn expected_env_keys() -> Vec<String> {
        let mut keys = vec![
            "HOME",
            "LANG",
            "LC_ALL",
            "PATH",
            "PI_CODING_AGENT_DIR",
            "PI_CONFIG_DIR",
            "TMPDIR",
        ];
        keys.sort();
        keys.into_iter().map(str::to_string).collect()
    }

    fn assert_no_probe_leftovers(fixture: &ProbeFixture) {
        let omp_dir = fixture.omp_dir();
        if omp_dir.is_dir() {
            let mut entries: Vec<String> = fs::read_dir(&omp_dir)
                .expect("read omp dir")
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            entries.sort();
            assert!(
                entries.is_empty(),
                "failed probe left entries under omp dir: {entries:?}"
            );
        }
        assert!(
            !fixture.cache_path().exists(),
            "failed probe must not write a cache entry"
        );
    }

    #[cfg(target_os = "linux")]
    fn pid_alive(pid: u32) -> bool {
        match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit_once(") ")
                .and_then(|(_, rest)| rest.chars().next())
                .is_some_and(|state| state != 'Z' && state != 'X'),
            Err(_) => false,
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn pid_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn assert_observation_child_dead(fixture: &ProbeFixture) {
        if !fixture.observation_path.exists() {
            return;
        }
        let observation = fixture.read_observation();
        if let Some(pid) = observation["pid"].as_u64() {
            let pid = u32::try_from(pid).expect("pid fits u32");
            assert!(
                !pid_alive(pid),
                "probe child pid {pid} stayed alive after failure"
            );
        }
        if let Some(home) = observation["envValues"]["HOME"].as_str() {
            assert!(
                !Path::new(home).exists(),
                "probe home {home} was not cleaned up after failure"
            );
        }
    }

    #[test]
    fn successful_startup_probe_spawns_isolated_credential_free_standin_and_cleans_home() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );

        let report = fixture
            .run(RpcLimits::default())
            .expect("startup probe succeeds");
        assert_eq!(report.manifest_sha256, fixture.loaded.sha256);
        assert_eq!(report.omp_version, OMP_VERSION);
        assert_eq!(
            report.capabilities,
            OmpCapabilities {
                native_mid_turn_steering: true,
            }
        );
        assert!(!report.cached);

        let observation = fixture.read_observation();
        let argv: Vec<String> = observation["argv"]
            .as_array()
            .expect("argv array")
            .iter()
            .map(|arg| arg.as_str().expect("argv string").to_string())
            .collect();
        assert!(
            argv.windows(2)
                .any(|pair| pair == ["--model", "deepseek/deepseek-v4-flash"])
        );
        assert!(argv.iter().any(|arg| arg == "--no-tools"));
        assert!(
            !argv
                .iter()
                .any(|arg| arg == "--api-key" || arg.starts_with("--api-key="))
        );
        assert!(!argv.iter().any(|arg| arg.contains(SENTINEL_KEY)));
        assert!(!argv.iter().any(|arg| arg.contains("sk-ambient")));

        let flags = &observation["flags"];
        assert_eq!(flags["mode"], "rpc");
        assert_eq!(flags["model"], "deepseek/deepseek-v4-flash");
        assert_eq!(flags["thinking"], "high");
        assert_eq!(flags["approvalMode"], "yolo");
        assert_eq!(flags["noUi"], true);
        assert_eq!(flags["noTools"], true);
        assert_eq!(flags["noExtensions"], true);
        assert_eq!(flags["noSkills"], true);
        assert_eq!(flags["noRules"], true);
        assert_eq!(flags["noLsp"], true);
        assert_eq!(flags["noPty"], true);
        assert!(observation["unknownArgs"].as_array().unwrap().is_empty());

        assert_eq!(
            control_types(&observation),
            [
                "negotiate_protocol",
                "get_state",
                "set_host_tools",
                "get_state",
            ]
        );
        assert!(control_commands(&observation).iter().all(|command| {
            command["type"] != "steer"
                && command["type"] != "follow_up"
                && command["type"] != "prompt"
        }));
        let tools = control_commands(&observation)[2]["tools"]
            .as_array()
            .expect("set_host_tools tools array");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0], probe_host_tool_definition());
        assert_eq!(tools[0]["name"], PROBE_HOST_TOOL_NAME);

        let env_keys = observed_env_keys(&observation);
        assert_eq!(env_keys, expected_env_keys());
        assert!(!env_keys.iter().any(|key| {
            key.contains("API_KEY")
                || key.contains("TOKEN")
                || key.contains("SECRET")
                || key == "SSH_AUTH_SOCK"
                || key.starts_with("OMP_")
                || key.starts_with("XDG_")
                || key.contains("PROXY")
                || key.contains("OTEL")
        }));
        assert_eq!(
            observation["envKeyHashes"]
                .as_object()
                .expect("envKeyHashes object")
                .len(),
            0
        );
        let env_values = &observation["envValues"];
        let home = env_values["HOME"].as_str().expect("HOME value");
        let pi_agent = env_values["PI_CODING_AGENT_DIR"]
            .as_str()
            .expect("PI_CODING_AGENT_DIR value");
        assert_eq!(env_values["PI_CONFIG_DIR"], ".omp");
        assert_eq!(env_values["PATH"], "/usr/bin:/bin");
        assert_ne!(home, "/home/ambient");
        let home_path = Path::new(home);
        assert!(home_path.starts_with(fixture.omp_dir()));
        let probe_root = home_path.parent().expect("probe root parent");
        assert_eq!(probe_root.parent(), Some(fixture.omp_dir().as_path()));
        assert!(
            probe_root
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("probe-tmp-"))
        );
        assert_eq!(
            Path::new(pi_agent).strip_prefix(home_path).unwrap(),
            Path::new(".omp/agent")
        );

        let observed_home = observed_path(&observation, "home");
        assert_eq!(observed_home["path"], home);
        assert_eq!(observed_home["exists"], true);
        assert_eq!(observed_home["isDir"], true);
        assert_eq!(observed_home["mode"], "0700");

        let prompt = observed_path(&observation, "systemPrompt");
        assert_eq!(prompt["isFile"], true);
        assert_eq!(prompt["mode"], "0600");
        assert_eq!(prompt["exists"], true);

        let session_dir = observed_path(&observation, "sessionDir");
        assert_eq!(session_dir["isDir"], true);
        assert_eq!(session_dir["mode"], "0700");

        for (name, is_file) in [
            ("overlay", true),
            ("cwd", false),
            ("ompConfig", false),
            ("ompAgent", false),
        ] {
            let entry = observed_path(&observation, name);
            assert_eq!(entry["exists"], true, "path `{name}` must exist");
            assert_eq!(entry["isFile"], is_file, "path `{name}` file kind");
            assert_eq!(entry["isDir"], !is_file, "path `{name}` dir kind");
            assert_eq!(entry["mode"], if is_file { "0600" } else { "0700" });
        }

        assert_eq!(fixture.spawn_count(), 1);
        assert!(
            !home_path.exists(),
            "temporary probe home must be cleaned up"
        );

        let cache_path = fixture.cache_path();
        let cache_meta = fs::metadata(&cache_path).expect("cache file exists");
        assert_eq!(cache_meta.permissions().mode() & 0o777, 0o600);
        let cached_json: Value =
            serde_json::from_slice(&fs::read(&cache_path).expect("read cache"))
                .expect("cache JSON");
        assert_eq!(cached_json["manifest_sha256"], fixture.loaded.sha256);
        assert_eq!(cached_json["omp_version"], OMP_VERSION);
        assert_eq!(
            cached_json["capabilities"]["native_mid_turn_steering"],
            fixture.steering
        );

        let mut entries: Vec<String> = fs::read_dir(fixture.omp_dir())
            .expect("read omp dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            vec![format!("probe-{}.json", fixture.loaded.sha256)]
        );
    }

    #[test]
    fn cached_probe_is_reused_for_same_manifest_sha_without_resolution_or_respawn() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let first = fixture.run(RpcLimits::default()).expect("first probe");
        assert!(!first.cached);
        assert_eq!(fixture.spawn_count(), 1);

        // Remove the override binary: a cache hit must not resolve or spawn it.
        fs::remove_file(&fixture.wrapper_path).expect("remove wrapper");
        let second = fixture
            .run(RpcLimits::default())
            .expect("cached probe succeeds without binary");
        assert!(second.cached);
        assert_eq!(second.manifest_sha256, first.manifest_sha256);
        assert_eq!(second.omp_version, first.omp_version);
        assert_eq!(second.capabilities, first.capabilities);
        assert_eq!(fixture.spawn_count(), 1);

        let cache_meta = fs::metadata(fixture.cache_path()).expect("cache file exists");
        assert_eq!(cache_meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn changed_manifest_bytes_miss_cache_and_reprobe() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let first = fixture.run(RpcLimits::default()).expect("first probe");
        assert!(!first.cached);
        assert_eq!(fixture.spawn_count(), 1);

        let spaced = fixture.manifest_variant(true, "\n");
        assert_ne!(spaced.sha256, fixture.loaded.sha256);
        assert_eq!(spaced.manifest, fixture.loaded.manifest);
        let second = fixture
            .run_loaded(&spaced, RpcLimits::default())
            .expect("changed sha probe");
        assert!(!second.cached);
        assert_eq!(second.manifest_sha256, spaced.sha256);
        assert_eq!(fixture.spawn_count(), 2);
        assert!(
            fixture
                .omp_dir()
                .join(format!("probe-{}.json", spaced.sha256))
                .exists()
        );

        let cached_again = fixture
            .run_loaded(&spaced, RpcLimits::default())
            .expect("second load cached");
        assert!(cached_again.cached);
        assert_eq!(fixture.spawn_count(), 2);
    }

    #[test]
    fn steering_capability_comes_from_manifest_without_any_steer_probe() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            false,
            OMP_VERSION,
        );
        let report = fixture.run(RpcLimits::default()).expect("probe succeeds");
        assert!(!report.capabilities.native_mid_turn_steering);
        let observation = fixture.read_observation();
        assert_eq!(
            control_types(&observation),
            [
                "negotiate_protocol",
                "get_state",
                "set_host_tools",
                "get_state",
            ]
        );
        assert!(control_commands(&observation).iter().all(|command| {
            command["type"] != "steer"
                && command["type"] != "follow_up"
                && command["type"] != "prompt"
        }));
    }

    #[test]
    fn corrupt_cache_json_is_treated_as_miss_and_overwritten() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let first = fixture.run(RpcLimits::default()).expect("first probe");
        assert!(!first.cached);
        assert_eq!(fixture.spawn_count(), 1);

        let cache_path = fixture.cache_path();
        fs::write(&cache_path, b"{not valid json").expect("corrupt cache");
        set_mode(&cache_path, 0o600);

        let second = fixture
            .run(RpcLimits::default())
            .expect("re-probe succeeds");
        assert!(!second.cached);
        assert_eq!(fixture.spawn_count(), 2);
        let entry: ProbeCacheEntry =
            serde_json::from_slice(&fs::read(&cache_path).expect("read cache"))
                .expect("overwritten cache is valid");
        assert_eq!(entry.manifest_sha256, fixture.loaded.sha256);
        assert_eq!(entry.omp_version, OMP_VERSION);
        assert_eq!(
            entry.capabilities,
            OmpCapabilities {
                native_mid_turn_steering: true,
            }
        );
    }

    #[test]
    fn cache_entry_mismatching_loaded_manifest_is_a_miss_and_overwritten() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let _ = fixture.run(RpcLimits::default()).expect("first probe");
        assert_eq!(fixture.spawn_count(), 1);

        let stale = ProbeCacheEntry {
            manifest_sha256: fixture.loaded.sha256.clone(),
            omp_version: "0.0.0".to_string(),
            capabilities: OmpCapabilities {
                native_mid_turn_steering: false,
            },
        };
        let mut bytes = serde_json::to_vec(&stale).unwrap();
        bytes.push(b'\n');
        fs::write(fixture.cache_path(), bytes).unwrap();
        set_mode(&fixture.cache_path(), 0o600);
        assert_eq!(
            read_probe_cache(&fixture.tessik_home, &fixture.loaded).unwrap(),
            None
        );

        let second = fixture
            .run(RpcLimits::default())
            .expect("re-probe succeeds");
        assert!(!second.cached);
        assert_eq!(fixture.spawn_count(), 2);
        let entry = read_probe_cache(&fixture.tessik_home, &fixture.loaded)
            .unwrap()
            .expect("valid cache entry");
        assert_eq!(entry.omp_version, OMP_VERSION);
        assert_eq!(entry.capabilities, fixture.loaded.manifest.capabilities);
    }

    #[test]
    fn cache_symlink_refused_typed_without_spawn() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        fixture.create_omp_dirs();
        let target = fixture
            .tessik_home
            .parent()
            .expect("fixture parent")
            .join("cache-target.json");
        fs::write(&target, b"{}").expect("write symlink target");
        set_mode(&target, 0o600);
        let cache_path = fixture.cache_path();
        std::os::unix::fs::symlink(&target, &cache_path).expect("symlink cache");

        let error = fixture
            .run(RpcLimits::default())
            .expect_err("symlink refused");
        assert_eq!(
            error,
            ProbeError::Cache(ProbeCacheError::OwnerOnly(OwnerOnlyError::UnsafePath {
                path: cache_path,
                reason: "a symlink",
            }))
        );
        assert_eq!(error.kind(), ProbeErrorKind::Cache);
        assert_eq!(error.reason(), "cache");
        assert_eq!(fixture.spawn_count(), 0);
        assert_eq!(fs::read(&target).expect("target readable"), b"{}");
    }

    #[test]
    fn cache_wrong_mode_refused_typed_without_spawn() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        fixture.create_omp_dirs();
        let cache_path = fixture.cache_path();
        fs::write(&cache_path, b"{}").expect("write cache");
        set_mode(&cache_path, 0o644);

        let error = fixture
            .run(RpcLimits::default())
            .expect_err("wrong mode refused");
        assert_eq!(
            error,
            ProbeError::Cache(ProbeCacheError::OwnerOnly(OwnerOnlyError::InsecureMode {
                path: cache_path,
                mode: 0o644,
            }))
        );
        assert_eq!(fixture.spawn_count(), 0);
    }

    #[test]
    fn write_probe_cache_validates_keys_dirs_and_modes() {
        let dir = tempfile::tempdir().unwrap();
        let caps = OmpCapabilities {
            native_mid_turn_steering: true,
        };
        let valid_entry = ProbeCacheEntry {
            manifest_sha256: "a".repeat(64),
            omp_version: OMP_VERSION.to_string(),
            capabilities: caps.clone(),
        };

        let bad_entry = ProbeCacheEntry {
            manifest_sha256: "NOT-A-SHA".to_string(),
            omp_version: OMP_VERSION.to_string(),
            capabilities: caps,
        };
        assert_eq!(
            write_probe_cache(&dir.path().join("home"), &bad_entry).unwrap_err(),
            ProbeCacheError::InvalidManifestSha256
        );
        assert_eq!(
            write_probe_cache(Path::new("relative-home"), &valid_entry).unwrap_err(),
            ProbeCacheError::OwnerOnly(OwnerOnlyError::InvalidPath {
                reason: "must be absolute"
            })
        );

        let symlink_home = dir.path().join("symlink-home");
        fs::create_dir(&symlink_home).unwrap();
        set_mode(&symlink_home, 0o700);
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        set_mode(&outside, 0o700);
        std::os::unix::fs::symlink(&outside, symlink_home.join("omp")).unwrap();
        assert_eq!(
            write_probe_cache(&symlink_home, &valid_entry).unwrap_err(),
            ProbeCacheError::OwnerOnly(OwnerOnlyError::UnsafePath {
                path: symlink_home.join("omp"),
                reason: "a symlink",
            })
        );

        let wrong_mode_home = dir.path().join("wrong-mode-home");
        let wrong_mode_omp = wrong_mode_home.join("omp");
        fs::create_dir_all(&wrong_mode_omp).unwrap();
        set_mode(&wrong_mode_home, 0o700);
        set_mode(&wrong_mode_omp, 0o700);
        let wrong_mode_cache =
            wrong_mode_omp.join(format!("probe-{}.json", valid_entry.manifest_sha256));
        fs::write(&wrong_mode_cache, b"{}").unwrap();
        set_mode(&wrong_mode_cache, 0o640);
        assert_eq!(
            write_probe_cache(&wrong_mode_home, &valid_entry).unwrap_err(),
            ProbeCacheError::OwnerOnly(OwnerOnlyError::InsecureMode {
                path: wrong_mode_cache.clone(),
                mode: 0o640,
            })
        );
        let entries: Vec<_> = fs::read_dir(&wrong_mode_omp)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![wrong_mode_cache.file_name().unwrap()]);

        let good_home = dir.path().join("good-home");
        write_probe_cache(&good_home, &valid_entry).expect("cache write succeeds");
        let cache_path = probe_cache_path(&good_home, &valid_entry.manifest_sha256).unwrap();
        let meta = fs::metadata(&cache_path).expect("cache metadata");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let omp_meta = fs::metadata(good_home.join("omp")).expect("omp dir metadata");
        assert_eq!(omp_meta.permissions().mode() & 0o777, 0o700);
        let home_meta = fs::metadata(&good_home).expect("home metadata");
        assert_eq!(home_meta.permissions().mode() & 0o777, 0o700);
        let stored: ProbeCacheEntry =
            serde_json::from_slice(&fs::read(&cache_path).unwrap()).unwrap();
        assert_eq!(stored, valid_entry);
    }

    #[test]
    fn probe_fails_closed_on_tool_surface_and_tool_names_mismatches() {
        let mut overrides = serde_json::Map::new();
        overrides.insert(PROBE_HOST_TOOL_NAME.to_string(), json!("deadbeef"));
        let cases = vec![
            (
                json!({
                    "getState": {
                        "statefulTools": true,
                        "omitHostTools": [PROBE_HOST_TOOL_NAME],
                    },
                }),
                ProbeError::Rpc(RpcFailure::CapabilityMismatch {
                    detail: CapabilityMismatchDetail::MissingTool {
                        name: PROBE_HOST_TOOL_NAME.to_string(),
                    },
                }),
                ProbeErrorKind::DumpTools,
            ),
            (
                json!({
                    "getState": {
                        "statefulTools": true,
                        "builtinTools": [{"name": "bash"}],
                    },
                }),
                ProbeError::Rpc(RpcFailure::CapabilityMismatch {
                    detail: CapabilityMismatchDetail::UnexpectedBuiltin {
                        name: "bash".to_string(),
                    },
                }),
                ProbeErrorKind::DumpTools,
            ),
            (
                json!({
                    "getState": {"statefulTools": true},
                    "setHostTools": {"toolNames": ["wrong_tool"]},
                }),
                ProbeError::Rpc(RpcFailure::CapabilityMismatch {
                    detail: CapabilityMismatchDetail::ToolNamesMismatch {
                        expected: vec![PROBE_HOST_TOOL_NAME.to_string()],
                        actual: vec!["wrong_tool".to_string()],
                    },
                }),
                ProbeErrorKind::ToolNames,
            ),
            (
                json!({
                    "getState": {
                        "statefulTools": true,
                        "schemaHashOverrides": Value::Object(overrides),
                    },
                }),
                ProbeError::Rpc(RpcFailure::CapabilityMismatch {
                    detail: CapabilityMismatchDetail::SchemaHashMismatch {
                        tool: PROBE_HOST_TOOL_NAME.to_string(),
                        expected: canonical_schema_hash(&probe_host_tool_definition()),
                        actual: Some("deadbeef".to_string()),
                    },
                }),
                ProbeErrorKind::SchemaHash,
            ),
        ];

        for (scenario, expected, expected_kind) in cases {
            let fixture = ProbeFixture::new(scenario, true, OMP_VERSION);
            let error = fixture
                .run(RpcLimits::default())
                .expect_err("capability mismatch must fail");
            assert_eq!(error, expected);
            assert_eq!(error.kind(), expected_kind);
            assert_eq!(fixture.spawn_count(), 1);
            assert_no_probe_leftovers(&fixture);
            assert_observation_child_dead(&fixture);
        }
    }

    #[test]
    fn probe_fails_closed_on_protocol_refusals_and_ready_frame_errors() {
        let cases = vec![
            (
                json!({
                    "readyFrame": {
                        "type": "ready",
                        "protocolVersion": 2,
                        "supportedProtocolVersions": [1, 2],
                    },
                }),
                ProbeError::Rpc(RpcFailure::Protocol {
                    failure: ProtocolFailure::ReadyProtocolVersion {
                        expected: 1,
                        actual: Some(2),
                    },
                }),
                ProbeErrorKind::HandshakeReady,
            ),
            (
                json!({
                    "readyFrame": {
                        "type": "ready",
                        "protocolVersion": 1,
                        "supportedProtocolVersions": [1],
                    },
                }),
                ProbeError::Rpc(RpcFailure::Protocol {
                    failure: ProtocolFailure::ReadySupportedVersions { required: 2 },
                }),
                ProbeErrorKind::HandshakeReady,
            ),
            (
                json!({"negotiate": {"reply": "refuse"}}),
                ProbeError::Rpc(RpcFailure::Protocol {
                    failure: ProtocolFailure::NegotiationRefused,
                }),
                ProbeErrorKind::HandshakeNegotiate,
            ),
            (
                json!({"getState": {"reply": "refuse"}}),
                ProbeError::Rpc(RpcFailure::Protocol {
                    failure: ProtocolFailure::ControlRefused {
                        command: "get_state",
                    },
                }),
                ProbeErrorKind::HandshakeGetState,
            ),
            (
                json!({"setHostTools": {"reply": "refuse"}}),
                ProbeError::Rpc(RpcFailure::Protocol {
                    failure: ProtocolFailure::ControlRefused {
                        command: "set_host_tools",
                    },
                }),
                ProbeErrorKind::HandshakeSetHostTools,
            ),
        ];

        for (scenario, expected, expected_kind) in cases {
            let fixture = ProbeFixture::new(scenario, true, OMP_VERSION);
            let error = fixture
                .run(RpcLimits::default())
                .expect_err("protocol refusal must fail");
            assert_eq!(error, expected);
            assert_eq!(error.kind(), expected_kind);
            assert_eq!(fixture.spawn_count(), 1);
            assert_no_probe_leftovers(&fixture);
            assert_observation_child_dead(&fixture);
        }
    }

    #[test]
    fn probe_times_out_at_each_handshake_stage_with_small_limits() {
        let timeout = Duration::from_millis(150);
        let ready_limits = RpcLimits {
            ready_timeout: timeout,
            ..RpcLimits::default()
        };
        let control_limits = RpcLimits {
            control_command_timeout: timeout,
            ..RpcLimits::default()
        };
        let cases = vec![
            (
                json!({"emitReady": false}),
                ready_limits,
                HandshakeStage::Ready,
            ),
            (
                json!({"negotiate": {"reply": "ignore"}}),
                control_limits.clone(),
                HandshakeStage::NegotiateProtocol,
            ),
            (
                json!({"getState": {"reply": "ignore"}}),
                control_limits.clone(),
                HandshakeStage::GetState,
            ),
            (
                json!({"setHostTools": {"reply": "ignore"}}),
                control_limits,
                HandshakeStage::SetHostTools,
            ),
        ];

        for (scenario, limits, stage) in cases {
            let fixture = ProbeFixture::new(scenario, true, OMP_VERSION);
            let error = fixture
                .run(limits)
                .expect_err("handshake timeout must fail");
            assert_eq!(
                error,
                ProbeError::Rpc(RpcFailure::HandshakeTimeout { stage, timeout })
            );
            assert_eq!(error.kind(), ProbeErrorKind::Timeout);
            assert_eq!(error.reason(), "timeout");
            assert_eq!(fixture.spawn_count(), 1);
            assert_no_probe_leftovers(&fixture);
            assert_observation_child_dead(&fixture);
        }
    }

    #[test]
    fn probe_binary_resolution_and_version_failures_are_typed() {
        let missing_fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let missing_path = missing_fixture.tessik_home.with_file_name("missing-omp");
        let error = missing_fixture
            .run_with(
                RpcLimits::default(),
                Some(&missing_path),
                &missing_fixture.ambient,
                current_target(),
            )
            .expect_err("missing binary must fail");
        assert_eq!(
            error,
            ProbeError::Binary(OmpBinaryError::Missing { path: missing_path })
        );
        assert_eq!(error.kind(), ProbeErrorKind::BinaryResolution);
        assert_eq!(missing_fixture.spawn_count(), 0);
        assert_no_probe_leftovers(&missing_fixture);

        let hash_fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let target = current_target().expect("supported test target");
        let expected_hash = hash_fixture
            .loaded
            .manifest
            .targets
            .get(target)
            .expect("manifest target")
            .sha256
            .clone();
        let tampered = b"#!/bin/sh\nexit 0\n";
        {
            let _guard = probe_exec_lock();
            fs::write(&hash_fixture.wrapper_path, tampered).expect("tamper wrapper");
            set_mode(&hash_fixture.wrapper_path, 0o700);
        }
        let error = hash_fixture
            .run(RpcLimits::default())
            .expect_err("hash mismatch must fail");
        assert_eq!(
            error,
            ProbeError::Binary(OmpBinaryError::ChecksumMismatch {
                expected: expected_hash,
                actual: sha256_hex(tampered),
            })
        );
        assert_eq!(error.kind(), ProbeErrorKind::BinaryResolution);
        assert_eq!(hash_fixture.spawn_count(), 0);
        assert_no_probe_leftovers(&hash_fixture);

        let version_fixture =
            ProbeFixture::new(json!({"getState": {"statefulTools": true}}), true, "99.0.0");
        let error = version_fixture
            .run(RpcLimits::default())
            .expect_err("version mismatch must fail");
        assert_eq!(
            error,
            ProbeError::Binary(OmpBinaryError::VersionMismatch {
                expected: format!("omp/{OMP_VERSION}"),
                actual: "omp/99.0.0".to_string(),
            })
        );
        assert_eq!(error.kind(), ProbeErrorKind::BinaryVersion);
        assert_eq!(version_fixture.spawn_count(), 0);
        assert_no_probe_leftovers(&version_fixture);

        let target_fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let error = target_fixture
            .run_with(
                RpcLimits::default(),
                Some(&target_fixture.wrapper_path),
                &target_fixture.ambient,
                Some("wasm32-unknown-unknown"),
            )
            .expect_err("unsupported target must fail");
        assert_eq!(
            error,
            ProbeError::UnsupportedTarget {
                target: "wasm32-unknown-unknown".to_string(),
            }
        );
        assert_eq!(error.kind(), ProbeErrorKind::UnsupportedTarget);
        assert_eq!(target_fixture.spawn_count(), 0);
        assert_no_probe_leftovers(&target_fixture);
    }

    #[test]
    fn startup_probe_uses_ambient_tessik_omp_bin_when_override_absent() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let mut ambient = fixture.ambient.clone();
        ambient.insert(
            OsString::from("TESSIK_OMP_BIN"),
            fixture.wrapper_path.as_os_str().to_os_string(),
        );
        let report = fixture
            .run_with(RpcLimits::default(), None, &ambient, current_target())
            .expect("probe resolves ambient override");
        assert!(!report.cached);
        assert_eq!(fixture.spawn_count(), 1);
        let observation = fixture.read_observation();
        let env_keys = observed_env_keys(&observation);
        assert_eq!(env_keys, expected_env_keys());
        assert!(!env_keys.iter().any(|key| key == "TESSIK_OMP_BIN"));
    }

    #[test]
    fn scratch_probe_public_api_is_credential_free_and_does_not_write_cache() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let binary = VerifiedOmpBinary {
            path: fixture.wrapper_path.clone(),
            version: OMP_VERSION.to_string(),
            capabilities: OmpCapabilities {
                native_mid_turn_steering: true,
            },
        };
        let report = {
            let _guard = probe_exec_lock();
            run_scratch_probe(
                &binary,
                &fixture.tessik_home,
                &ProbeFixture::model(),
                &RpcLimits::default(),
                Some(&fixture.ambient),
            )
        }
        .expect("scratch probe succeeds");
        assert_eq!(
            report,
            ScratchProbeReport {
                omp_version: OMP_VERSION.to_string(),
                capabilities: OmpCapabilities {
                    native_mid_turn_steering: true,
                },
            }
        );
        assert_eq!(fixture.spawn_count(), 1);
        assert_no_probe_leftovers(&fixture);
        let observation = fixture.read_observation();
        assert_eq!(
            control_types(&observation),
            [
                "negotiate_protocol",
                "get_state",
                "set_host_tools",
                "get_state",
            ]
        );
        assert_eq!(observed_env_keys(&observation), expected_env_keys());
    }

    #[test]
    fn probe_launch_failure_is_typed_and_does_not_create_temp_home() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        let bad_model = SessionModel {
            provider: Provider::Deepseek,
            model_id: String::new(),
            thinking_level: tessik_contract::ThinkingLevel::High,
        };
        let request = StartupProbeRequest::new(
            &fixture.loaded,
            &fixture.tessik_home,
            &fixture.hub_exe,
            bad_model,
            RpcLimits::default(),
        )
        .with_override_path(Some(&fixture.wrapper_path))
        .with_ambient(Some(&fixture.ambient))
        .with_target(current_target());
        let error = {
            let _guard = probe_exec_lock();
            run_startup_probe(request)
        }
        .expect_err("invalid model must fail");
        assert_eq!(error, ProbeError::Launch(LaunchError::InvalidModel));
        assert_eq!(error.kind(), ProbeErrorKind::Launch);
        assert_eq!(fixture.spawn_count(), 0);
        assert_no_probe_leftovers(&fixture);
    }

    #[test]
    fn scratch_probe_temp_home_failure_is_typed() {
        let fixture = ProbeFixture::new(
            json!({"getState": {"statefulTools": true}}),
            true,
            OMP_VERSION,
        );
        fs::write(&fixture.tessik_home, b"not a directory").expect("write file home");
        set_mode(&fixture.tessik_home, 0o600);
        let binary = VerifiedOmpBinary {
            path: fixture.wrapper_path.clone(),
            version: OMP_VERSION.to_string(),
            capabilities: OmpCapabilities {
                native_mid_turn_steering: true,
            },
        };
        let error = run_scratch_probe(
            &binary,
            &fixture.tessik_home,
            &ProbeFixture::model(),
            &RpcLimits::default(),
            Some(&fixture.ambient),
        )
        .expect_err("file home must fail");
        assert_eq!(
            error,
            ProbeError::TempHome(ProbeTempHomeError::OwnerOnly(OwnerOnlyError::UnsafePath {
                path: fixture.tessik_home.clone(),
                reason: "not a directory",
            }))
        );
        assert_eq!(error.kind(), ProbeErrorKind::TempHome);
        assert_eq!(error.reason(), "temp_home");
        assert_eq!(fixture.spawn_count(), 0);
    }

    #[test]
    fn probe_accepts_missing_session_file_in_get_state() {
        let fixture = ProbeFixture::new(
            json!({
                "omitSessionFile": true,
                "getState": {"statefulTools": true},
            }),
            true,
            OMP_VERSION,
        );
        let report = fixture
            .run(RpcLimits::default())
            .expect("probe accepts missing sessionFile");
        assert_eq!(report.omp_version, OMP_VERSION);
        assert_eq!(fixture.spawn_count(), 1);
        let observation = fixture.read_observation();
        assert_eq!(
            control_types(&observation),
            [
                "negotiate_protocol",
                "get_state",
                "set_host_tools",
                "get_state",
            ]
        );
        let mut entries: Vec<String> = fs::read_dir(fixture.omp_dir())
            .expect("read omp dir")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(
            entries,
            vec![format!("probe-{}.json", fixture.loaded.sha256)]
        );
    }

    #[test]
    fn probe_error_display_is_sanitized() {
        let fixture = ProbeFixture::new(
            json!({
                "getState": {"statefulTools": true},
                "setHostTools": {"toolNames": ["wrong_tool"]},
            }),
            true,
            OMP_VERSION,
        );
        let error = fixture
            .run(RpcLimits::default())
            .expect_err("tool names mismatch must fail");
        let rendered = error.to_string();
        assert!(rendered.contains("tool names mismatch"));
        assert!(!rendered.contains(SENTINEL_KEY));
        assert!(!rendered.contains("sk-ambient"));
        assert!(!rendered.contains("broker-token"));
        assert!(!rendered.contains("Tessik OMP startup capability probe"));
        assert!(!rendered.contains("system-prompt.md"));
        assert_eq!(error.kind(), ProbeErrorKind::ToolNames);
        assert_eq!(error.reason(), "tool_names");
    }
}
