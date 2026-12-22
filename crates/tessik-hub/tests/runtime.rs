//! Integration tests for the Hub-owned OMP runtime startup state.
//!
//! These exercise the public `tessik_hub::runtime` seam: typed unavailable
//! mapping, probe failure handling, and per-manifest-SHA cache reuse.

use tessik_agent::omp::ProbeErrorKind;
use tessik_contract::ErrorCode;
use tessik_hub::runtime::{RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};

#[test]
fn unavailable_carries_typed_code_and_sanitized_display() {
    let unavailable = RuntimeUnavailable {
        reason: RuntimeUnavailableReason::from(ProbeErrorKind::ToolNames),
    };
    assert_eq!(unavailable.reason.as_str(), "tool_names");
    assert_eq!(unavailable.as_str(), "tool_names");
    assert_eq!(unavailable.code(), ErrorCode::RuntimeUnavailable);
    let display = unavailable.to_string();
    assert_eq!(display, "OMP runtime unavailable: tool_names");
    assert!(!display.contains('/'));
    assert!(!display.contains('\\'));
}

#[test]
fn runtime_state_availability_exposes_matching_side() {
    let unavailable = RuntimeState::Unavailable(RuntimeUnavailable {
        reason: RuntimeUnavailableReason::ManifestInvalid,
    });
    let error = unavailable
        .availability()
        .expect_err("unavailable state must return Err");
    assert_eq!(error.reason, RuntimeUnavailableReason::ManifestInvalid);
    assert_eq!(error.reason.as_str(), "manifest_invalid");
    assert_eq!(error.code(), ErrorCode::RuntimeUnavailable);
}

#[cfg(unix)]
mod unix {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tessik_agent::launch::SessionModel;
    use tessik_agent::omp::{
        LoadedOmpManifest, ProbeCacheEntry, ProbeErrorKind, SUPPORTED_TARGETS, StartupProbeRequest,
        current_target, load_manifest_bytes, probe_cache_path, sha256_hex, write_probe_cache,
    };
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_contract::{ErrorCode, Provider};
    use tessik_hub::runtime::{
        RuntimeInfo, RuntimeUnavailableReason, initialize_runtime_from_request,
    };

    const OMP_VERSION: &str = "18.12.6";

    fn manifest_bytes(target_sha256: &str, steering: bool) -> String {
        let mut targets = serde_json::Map::new();
        for target in SUPPORTED_TARGETS {
            targets.insert(
                target.to_string(),
                json!({
                    "url": format!("https://example.test/omp/{OMP_VERSION}/{target}/omp"),
                    "sha256": target_sha256,
                }),
            );
        }
        json!({
            "version": OMP_VERSION,
            "protocol": 1,
            "targets": Value::Object(targets),
            "capabilities": { "native_mid_turn_steering": steering },
        })
        .to_string()
    }

    fn load_manifest(target_sha256: &str, steering: bool, suffix: &str) -> LoadedOmpManifest {
        let mut raw = manifest_bytes(target_sha256, steering);
        raw.push_str(suffix);
        load_manifest_bytes(raw.as_bytes()).expect("valid test manifest")
    }

    fn probe_model() -> SessionModel {
        SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("probe model")
    }

    fn ambient() -> BTreeMap<OsString, OsString> {
        let mut env = BTreeMap::new();
        env.insert(OsString::from("PATH"), OsString::from("/usr/bin:/bin"));
        env.insert(OsString::from("LANG"), OsString::from("C.UTF-8"));
        env
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path)
            .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()))
            .permissions()
            .mode()
            & 0o777
    }

    fn assert_no_probe_temp_dirs(home: &Path) {
        let omp_dir = home.join("omp");
        let entries = match fs::read_dir(&omp_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(err) => panic!("read_dir {}: {err}", omp_dir.display()),
        };
        let names: Vec<String> = entries
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            names.iter().all(|name| !name.starts_with("probe-tmp-")),
            "probe temp dirs left behind under {}: {names:?}",
            omp_dir.display()
        );
    }

    struct Fixture {
        dir: TempDir,
        home: PathBuf,
        hub_exe: PathBuf,
        missing_binary: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path();
            let home = root.join("home");
            let hub_exe = root.join("bin").join("tessik-hub");
            let missing_binary = root.join("missing-omp");
            Self {
                dir,
                home,
                hub_exe,
                missing_binary,
            }
        }

        fn request<'a>(
            &'a self,
            loaded: &'a LoadedOmpManifest,
            override_path: &'a Path,
            ambient: &'a BTreeMap<OsString, OsString>,
            limits: RpcLimits,
        ) -> StartupProbeRequest<'a> {
            StartupProbeRequest::new(loaded, &self.home, &self.hub_exe, probe_model(), limits)
                .with_override_path(Some(override_path))
                .with_ambient(Some(ambient))
                .with_target(current_target())
        }
    }

    #[test]
    fn missing_binary_maps_to_typed_runtime_unavailable() {
        let fixture = Fixture::new();
        let loaded = load_manifest(&"a".repeat(64), false, "");
        let ambient = ambient();
        let request = fixture.request(
            &loaded,
            &fixture.missing_binary,
            &ambient,
            RpcLimits::default(),
        );

        let state = initialize_runtime_from_request(request);
        let unavailable = state
            .availability()
            .expect_err("missing OMP binary must make runtime unavailable");
        assert_eq!(
            unavailable.reason,
            RuntimeUnavailableReason::from(ProbeErrorKind::BinaryResolution)
        );
        assert_eq!(unavailable.reason.as_str(), "binary_resolution");
        assert_eq!(unavailable.code(), ErrorCode::RuntimeUnavailable);
        let display = unavailable.to_string();
        assert_eq!(display, "OMP runtime unavailable: binary_resolution");
        assert!(
            !display.contains(&fixture.missing_binary.to_string_lossy().to_string()),
            "display leaked path: {display}"
        );
        assert_no_probe_temp_dirs(&fixture.home);
        let _ = &fixture.dir;
    }

    #[test]
    fn failed_handshake_maps_to_typed_unavailable_and_cleans_probe_home() {
        let fixture = Fixture::new();
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then printf 'omp/{OMP_VERSION}\\n'; exit 0; fi\n\
             exit 1\n"
        );
        let script_path = fixture.dir.path().join("fake-omp");
        fs::write(&script_path, script.as_bytes()).expect("write script");
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700)).expect("chmod script");
        let loaded = load_manifest(&sha256_hex(script.as_bytes()), false, "");
        let ambient = ambient();
        let limits = RpcLimits {
            ready_timeout: Duration::from_secs(2),
            control_command_timeout: Duration::from_secs(2),
            abort_command_timeout: Duration::from_secs(1),
            ..Default::default()
        };
        let request = fixture.request(&loaded, &script_path, &ambient, limits);

        let state = initialize_runtime_from_request(request);
        let unavailable = state
            .availability()
            .expect_err("failed probe handshake must make runtime unavailable");
        assert_eq!(
            unavailable.reason,
            RuntimeUnavailableReason::from(ProbeErrorKind::Rpc)
        );
        assert_eq!(unavailable.reason.as_str(), "rpc");
        assert_eq!(unavailable.code(), ErrorCode::RuntimeUnavailable);
        assert_no_probe_temp_dirs(&fixture.home);
        let cache_path = probe_cache_path(&fixture.home, &loaded.sha256)
            .expect("valid cache path for loaded manifest");
        assert!(
            !cache_path.exists(),
            "failed probe must not write a cache entry"
        );
    }

    #[test]
    fn cached_outcome_is_reused_per_manifest_sha_without_binary_resolution() {
        let fixture = Fixture::new();
        let loaded = load_manifest(&"b".repeat(64), false, "");
        let entry = ProbeCacheEntry {
            manifest_sha256: loaded.sha256.clone(),
            omp_version: loaded.manifest.version.clone(),
            capabilities: loaded.manifest.capabilities.clone(),
        };
        write_probe_cache(&fixture.home, &entry).expect("seed probe cache");

        let cache_path = probe_cache_path(&fixture.home, &loaded.sha256).expect("cache path");
        assert!(cache_path.is_file(), "cache file must exist");
        assert_eq!(mode_of(&cache_path), 0o600);
        assert_eq!(mode_of(&fixture.home.join("omp")), 0o700);
        assert_eq!(mode_of(&fixture.home), 0o700);

        let ambient = ambient();
        for _ in 0..2 {
            let request = fixture.request(
                &loaded,
                &fixture.missing_binary,
                &ambient,
                RpcLimits::default(),
            );
            let state = initialize_runtime_from_request(request);
            let info = state
                .availability()
                .expect("cache hit must avoid binary resolution");
            assert_eq!(
                info,
                &RuntimeInfo {
                    manifest_sha256: loaded.sha256.clone(),
                    omp_version: loaded.manifest.version.clone(),
                    capabilities: loaded.manifest.capabilities.clone(),
                    cached: true,
                }
            );
        }
        assert_eq!(mode_of(&cache_path), 0o600);
        assert_no_probe_temp_dirs(&fixture.home);

        let changed = load_manifest(&"b".repeat(64), false, "\n");
        assert_ne!(
            changed.sha256, loaded.sha256,
            "changed manifest bytes must have a distinct SHA"
        );
        let request = fixture.request(
            &changed,
            &fixture.missing_binary,
            &ambient,
            RpcLimits::default(),
        );
        let state = initialize_runtime_from_request(request);
        let unavailable = state
            .availability()
            .expect_err("changed manifest SHA must miss the old cache entry");
        assert_eq!(
            unavailable.reason,
            RuntimeUnavailableReason::from(ProbeErrorKind::BinaryResolution)
        );
        assert_eq!(unavailable.code(), ErrorCode::RuntimeUnavailable);
    }
}
