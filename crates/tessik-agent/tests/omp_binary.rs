use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use tessik_agent::omp::OmpLaunch;
use tessik_agent::omp::{
    OmpBinary, OmpBinaryError, OmpManifest, ResolutionInputs, SUPPORTED_TARGETS, prepare_from_env,
    resolve_from_env,
};

const VERSION: &str = "18.12.6";
#[cfg(windows)]
const TARGET: &str = "x86_64-pc-windows-msvc";
#[cfg(not(windows))]
const TARGET: &str = "x86_64-unknown-linux-gnu";
#[cfg(windows)]
const OMP_EXECUTABLE: &str = "omp.exe";
#[cfg(not(windows))]
const OMP_EXECUTABLE: &str = "omp";
#[cfg(windows)]
const EXE_SUFFIX: &str = ".exe";
#[cfg(not(windows))]
const EXE_SUFFIX: &str = "";

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn manifest_with_hash(hash: &str) -> OmpManifest {
    let mut targets = serde_json::Map::new();
    for target in SUPPORTED_TARGETS {
        targets.insert(
            target.to_string(),
            json!({
                "url": format!("https://example.test/omp/{VERSION}/{target}/omp"),
                "sha256": hash,
            }),
        );
    }
    let value = json!({
        "version": VERSION,
        "protocol": 1,
        "targets": serde_json::Value::Object(targets),
        "capabilities": { "native_mid_turn_steering": true },
    });
    OmpManifest::parse_json(&value.to_string()).expect("valid test manifest")
}

fn write_regular(path: &Path, content: &[u8], mode: u32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = mode;
}

fn resolve(
    manifest: &OmpManifest,
    override_path: Option<&Path>,
    home: &Path,
    hub_exe: &Path,
    target: &str,
) -> Result<tessik_agent::omp::VerifiedOmpBinary, OmpBinaryError> {
    OmpBinary::resolve(&ResolutionInputs {
        manifest,
        override_path,
        tessik_home: home,
        hub_exe,
        target,
    })
}

#[cfg(unix)]
fn prepare<'a>(
    manifest: &'a OmpManifest,
    override_path: Option<&'a Path>,
    home: &'a Path,
    hub_exe: &'a Path,
    target: &'a str,
) -> Result<OmpLaunch, OmpBinaryError> {
    OmpLaunch::prepare(&ResolutionInputs {
        manifest,
        override_path,
        tessik_home: home,
        hub_exe,
        target,
    })
}

#[test]
fn resolves_cached_binary_under_tessik_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"pinned fake omp binary";
    let manifest = manifest_with_hash(&sha256_hex(content));
    let cached = home.join("omp").join(VERSION).join(OMP_EXECUTABLE);
    write_regular(&cached, content, 0o700);

    let resolved = resolve(
        &manifest,
        None,
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect("resolve cached binary");

    assert_eq!(resolved.path, cached);
    assert_eq!(resolved.version, VERSION);
    assert!(resolved.capabilities.native_mid_turn_steering);
}

#[test]
fn carries_manifest_capabilities_from_resolver() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"pinned fake omp binary";
    let hash = sha256_hex(content);
    let mut targets = serde_json::Map::new();
    for target in SUPPORTED_TARGETS {
        targets.insert(
            target.to_string(),
            json!({
                "url": format!("https://example.test/omp/{VERSION}/{target}/omp"),
                "sha256": hash,
            }),
        );
    }
    let value = json!({
        "version": VERSION,
        "protocol": 1,
        "targets": serde_json::Value::Object(targets),
        "capabilities": { "native_mid_turn_steering": false },
    });
    let manifest = OmpManifest::parse_json(&value.to_string()).expect("valid test manifest");
    let cached = home.join("omp").join(VERSION).join(OMP_EXECUTABLE);
    write_regular(&cached, content, 0o700);

    let resolved = resolve(
        &manifest,
        None,
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect("resolve cached binary");

    assert_eq!(
        resolved.capabilities,
        tessik_agent::omp::OmpCapabilities {
            native_mid_turn_steering: false,
        }
    );
}

#[test]
fn explicit_override_wins_and_is_hash_verified() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let override_path = dir
        .path()
        .join("dev")
        .join(format!("omp-override{EXE_SUFFIX}"));
    let override_content = b"override omp binary";
    let manifest = manifest_with_hash(&sha256_hex(override_content));

    // Cached binary exists but does not match; override must still win.
    let cached = home.join("omp").join(VERSION).join(OMP_EXECUTABLE);
    write_regular(&cached, b"different cached bytes", 0o700);
    write_regular(&override_path, override_content, 0o700);

    let resolved = resolve(
        &manifest,
        Some(&override_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect("resolve override binary");
    assert_eq!(resolved.path, override_path);
    assert_eq!(resolved.version, VERSION);
}

#[test]
fn override_checksum_mismatch_refuses_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let override_path = dir
        .path()
        .join("dev")
        .join(format!("omp-override{EXE_SUFFIX}"));
    let expected_content = b"expected omp binary";
    let expected_hash = sha256_hex(expected_content);
    let manifest = manifest_with_hash(&expected_hash);

    // A valid cached binary exists; a mismatched override must not fall back to it.
    let cached = home.join("omp").join(VERSION).join(OMP_EXECUTABLE);
    write_regular(&cached, expected_content, 0o700);
    write_regular(&override_path, b"tampered override bytes", 0o700);

    let error = resolve(
        &manifest,
        Some(&override_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect_err("mismatched override must fail");
    assert_eq!(
        error,
        OmpBinaryError::ChecksumMismatch {
            expected: expected_hash,
            actual: sha256_hex(b"tampered override bytes"),
        }
    );
}

#[test]
fn missing_override_refuses_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"cached omp binary";
    let manifest = manifest_with_hash(&sha256_hex(content));
    let cached = home.join("omp").join(VERSION).join(OMP_EXECUTABLE);
    write_regular(&cached, content, 0o700);
    let missing_override = dir
        .path()
        .join("dev")
        .join(format!("absent-omp{EXE_SUFFIX}"));

    let error = resolve(
        &manifest,
        Some(&missing_override),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect_err("missing override must fail");
    assert_eq!(
        error,
        OmpBinaryError::Missing {
            path: missing_override
        }
    );
}

#[test]
fn resolves_bundled_binary_sibling_to_hub() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"bundled sibling omp";
    let manifest = manifest_with_hash(&sha256_hex(content));
    let hub_exe = dir.path().join("bin").join("tessik-hub");
    let bundled = dir
        .path()
        .join("bin")
        .join("omp")
        .join(TARGET)
        .join(OMP_EXECUTABLE);
    write_regular(&bundled, content, 0o700);

    let resolved = resolve(&manifest, None, &home, &hub_exe, TARGET).expect("bundled binary");
    assert_eq!(resolved.path, bundled);
    assert_eq!(resolved.version, VERSION);
}

#[test]
fn resolves_bundled_binary_in_macos_resources() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let target = "aarch64-apple-darwin";
    let content = b"bundled macos omp";
    let manifest = manifest_with_hash(&sha256_hex(content));
    let hub_exe = dir.path().join("App.app/Contents/MacOS/tessik-hub");
    let bundled = dir
        .path()
        .join("App.app/Contents/Resources/omp")
        .join(target)
        .join("omp");
    write_regular(&bundled, content, 0o700);

    let resolved = resolve(&manifest, None, &home, &hub_exe, target);
    if cfg!(windows) {
        // Windows host verification requires a Windows executable extension,
        // so a non-Windows name is located by the macOS layout and rejected.
        assert_eq!(
            resolved.expect_err("non-Windows executable rejected on Windows host"),
            OmpBinaryError::NotExecutable { path: bundled }
        );
    } else {
        let resolved = resolved.expect("bundled binary");
        assert_eq!(resolved.path, bundled);
    }
}

#[test]
fn resolves_bundled_windows_executable_name() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let target = "x86_64-pc-windows-msvc";
    let content = b"bundled windows omp";
    let manifest = manifest_with_hash(&sha256_hex(content));
    let hub_exe = dir.path().join("win").join("tessik-hub.exe");
    let bundled = dir
        .path()
        .join("win")
        .join("omp")
        .join(target)
        .join("omp.exe");
    write_regular(&bundled, content, 0o700);

    let resolved = resolve(&manifest, None, &home, &hub_exe, target).expect("bundled binary");
    assert_eq!(resolved.path, bundled);
}

#[test]
fn cached_missing_falls_back_to_bundled() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"bundled fallback omp";
    let manifest = manifest_with_hash(&sha256_hex(content));
    let hub_exe = dir.path().join("bin").join("tessik-hub");
    let bundled = dir
        .path()
        .join("bin")
        .join("omp")
        .join(TARGET)
        .join(OMP_EXECUTABLE);
    write_regular(&bundled, content, 0o700);

    let resolved = resolve(&manifest, None, &home, &hub_exe, TARGET).expect("bundled fallback");
    assert_eq!(resolved.path, bundled);
}

#[test]
fn cached_checksum_mismatch_refuses_without_bundled_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let expected_content = b"expected bundled omp";
    let expected_hash = sha256_hex(expected_content);
    let manifest = manifest_with_hash(&expected_hash);
    let hub_exe = dir.path().join("bin").join("tessik-hub");
    let bundled = dir
        .path()
        .join("bin")
        .join("omp")
        .join(TARGET)
        .join(OMP_EXECUTABLE);
    write_regular(&bundled, expected_content, 0o700);
    let cached = home.join("omp").join(VERSION).join(OMP_EXECUTABLE);
    let cached_content = b"corrupt cached omp";
    write_regular(&cached, cached_content, 0o700);

    let error = resolve(&manifest, None, &home, &hub_exe, TARGET)
        .expect_err("corrupt cached binary must fail closed");
    assert_eq!(
        error,
        OmpBinaryError::ChecksumMismatch {
            expected: expected_hash,
            actual: sha256_hex(cached_content),
        }
    );
}

#[test]
fn missing_all_candidates_returns_missing_for_bundled_path() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let manifest = manifest_with_hash(&"a".repeat(64));
    let hub_exe = dir.path().join("bin").join("tessik-hub");
    let bundled = dir
        .path()
        .join("bin")
        .join("omp")
        .join(TARGET)
        .join(OMP_EXECUTABLE);

    let error = resolve(&manifest, None, &home, &hub_exe, TARGET).expect_err("no binary");
    assert_eq!(error, OmpBinaryError::Missing { path: bundled });
}

#[test]
fn unsupported_target_is_rejected_before_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"valid bytes";
    let manifest = manifest_with_hash(&sha256_hex(content));
    let override_path = dir.path().join("omp");
    write_regular(&override_path, content, 0o700);

    let error = resolve(
        &manifest,
        Some(&override_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        "riscv64-unknown-linux-gnu",
    )
    .expect_err("unsupported target");
    assert_eq!(
        error,
        OmpBinaryError::UnsupportedTarget {
            target: "riscv64-unknown-linux-gnu".to_string(),
        }
    );
}

#[test]
fn missing_manifest_target_entry_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"valid bytes";
    let mut manifest = manifest_with_hash(&sha256_hex(content));
    manifest.targets.remove(TARGET);
    let override_path = dir.path().join("omp");
    write_regular(&override_path, content, 0o700);

    let error = resolve(
        &manifest,
        Some(&override_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect_err("missing target entry");
    assert_eq!(
        error,
        OmpBinaryError::MissingManifestTarget {
            target: TARGET.to_string(),
        }
    );
}

#[test]
fn no_implicit_path_or_ambient_layout_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let content = b"ambient omp binary";
    let manifest = manifest_with_hash(&sha256_hex(content));
    // A binary in the home root (wrong layout) must not be discovered.
    write_regular(&home.join("omp"), content, 0o700);
    let hub_exe = dir.path().join("bin").join("tessik-hub");
    let error = resolve(&manifest, None, &home, &hub_exe, TARGET).expect_err("no fallback");
    assert!(matches!(error, OmpBinaryError::Missing { .. }));
}

#[cfg(unix)]
mod unix_permissions {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::symlink;

    fn manifest_for(content: &[u8]) -> OmpManifest {
        manifest_with_hash(&sha256_hex(content))
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let hub = dir.path().join("bin").join("tessik-hub");
        (dir, home, hub)
    }

    #[test]
    fn unreadable_binary_is_rejected() {
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let (dir, home, hub) = fixture();
        let content = b"unreadable omp";
        let manifest = manifest_for(content);
        let path = dir.path().join("omp-unreadable");
        write_regular(&path, content, 0o100);

        let error =
            resolve(&manifest, Some(&path), &home, &hub, TARGET).expect_err("unreadable binary");
        assert!(matches!(error, OmpBinaryError::Unreadable { .. }));
    }

    #[test]
    fn non_executable_binary_is_rejected() {
        let (dir, home, hub) = fixture();
        let content = b"non executable omp";
        let manifest = manifest_for(content);
        let path = dir.path().join("omp-noexec");
        write_regular(&path, content, 0o600);

        let error = resolve(&manifest, Some(&path), &home, &hub, TARGET)
            .expect_err("non-executable binary");
        assert_eq!(error, OmpBinaryError::NotExecutable { path });
    }

    #[test]
    fn group_or_world_writable_binary_is_rejected() {
        let (dir, home, hub) = fixture();
        let content = b"writable omp";
        let manifest = manifest_for(content);
        for (name, mode) in [("omp-group-writable", 0o720), ("omp-world-writable", 0o702)] {
            let path = dir.path().join(name);
            write_regular(&path, content, mode);
            let error =
                resolve(&manifest, Some(&path), &home, &hub, TARGET).expect_err("writable binary");
            assert_eq!(error, OmpBinaryError::WritableByOthers { path });
        }
    }

    #[test]
    fn symlink_binary_is_rejected_as_not_regular_file() {
        let (dir, home, hub) = fixture();
        let content = b"symlinked omp";
        let manifest = manifest_for(content);
        let target = dir.path().join("omp-real");
        write_regular(&target, content, 0o700);
        let link = dir.path().join("omp-link");
        symlink(&target, &link).unwrap();

        let error =
            resolve(&manifest, Some(&link), &home, &hub, TARGET).expect_err("symlink binary");
        assert_eq!(error, OmpBinaryError::NotRegularFile { path: link });
    }

    #[test]
    fn directory_binary_is_rejected_as_not_regular_file() {
        let (dir, home, hub) = fixture();
        let manifest = manifest_with_hash(&"a".repeat(64));
        let path = dir.path().join("omp-dir");
        fs::create_dir(&path).unwrap();

        let error =
            resolve(&manifest, Some(&path), &home, &hub, TARGET).expect_err("directory binary");
        assert_eq!(error, OmpBinaryError::NotRegularFile { path });
    }

    #[test]
    fn checksum_mismatch_reports_expected_and_actual() {
        let (dir, home, hub) = fixture();
        let expected_content = b"expected omp";
        let expected_hash = sha256_hex(expected_content);
        let manifest = manifest_with_hash(&expected_hash);
        let path = dir.path().join("omp-wrong-hash");
        let actual_content = b"different omp";
        write_regular(&path, actual_content, 0o700);

        let error =
            resolve(&manifest, Some(&path), &home, &hub, TARGET).expect_err("checksum mismatch");
        assert_eq!(
            error,
            OmpBinaryError::ChecksumMismatch {
                expected: expected_hash,
                actual: sha256_hex(actual_content),
            }
        );
    }

    #[test]
    fn foreign_owned_binary_is_rejected_when_available() {
        let candidate = Path::new("/usr/bin/env");
        let Ok(meta) = fs::symlink_metadata(candidate) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return;
        }
        if meta.uid() == nix::unistd::geteuid().as_raw() {
            return;
        }
        let (_dir, home, hub) = fixture();
        let manifest = manifest_with_hash(&"a".repeat(64));
        let error = resolve(&manifest, Some(candidate), &home, &hub, TARGET)
            .expect_err("foreign-owned binary");
        assert_eq!(
            error,
            OmpBinaryError::WrongOwner {
                path: candidate.to_path_buf()
            }
        );
    }
}

#[cfg(unix)]
fn fake_probe_script(output: &str, log_path: &Path, exit_code: u32) -> Vec<u8> {
    let output = output.replace('\'', "'\\''");
    format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\nif [ \"$#\" -ne 1 ] || [ \"$1\" != \"--version\" ]; then exit 11; fi\nprintf '{}'\nexit {}\n",
        log_path.display(),
        output,
        exit_code
    )
    .into_bytes()
}

#[cfg(unix)]
#[test]
fn prepare_success_probes_only_version_and_trims_line_ending() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let log_path = dir.path().join("probe.log");
    let script_path = dir.path().join("fake-omp");
    let script = fake_probe_script("omp/18.12.6\\r\\n", &log_path, 0);
    let manifest = manifest_with_hash(&sha256_hex(&script));
    write_regular(&script_path, &script, 0o700);

    let launch = prepare(
        &manifest,
        Some(&script_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect("prepare fake omp");
    assert_eq!(launch.binary().path, script_path);
    assert_eq!(launch.binary().version, VERSION);
    let logged = fs::read_to_string(&log_path).expect("probe invocation log");
    assert_eq!(logged, "--version\n");
}

#[cfg(unix)]
#[test]
fn prepare_rejects_version_mismatch_with_typed_error() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let log_path = dir.path().join("probe.log");
    let script_path = dir.path().join("fake-omp");
    let script = fake_probe_script("omp/99.0.0\\n", &log_path, 0);
    let manifest = manifest_with_hash(&sha256_hex(&script));
    write_regular(&script_path, &script, 0o700);

    let error = prepare(
        &manifest,
        Some(&script_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect_err("version mismatch");
    assert_eq!(
        error,
        OmpBinaryError::VersionMismatch {
            expected: format!("omp/{VERSION}"),
            actual: "omp/99.0.0".to_string(),
        }
    );
    let logged = fs::read_to_string(&log_path).expect("probe invocation log");
    assert_eq!(logged, "--version\n");
}

#[cfg(unix)]
#[test]
fn prepare_rejects_extra_output_after_version() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let log_path = dir.path().join("probe.log");
    let script_path = dir.path().join("fake-omp");
    let script = fake_probe_script("omp/18.12.6 \\n", &log_path, 0);
    let manifest = manifest_with_hash(&sha256_hex(&script));
    write_regular(&script_path, &script, 0o700);

    let error = prepare(
        &manifest,
        Some(&script_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect_err("extra output mismatch");
    assert_eq!(
        error,
        OmpBinaryError::VersionMismatch {
            expected: format!("omp/{VERSION}"),
            actual: format!("omp/{VERSION} "),
        }
    );
}

#[cfg(unix)]
#[test]
fn prepare_reports_probe_failure_on_nonzero_exit() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let log_path = dir.path().join("probe.log");
    let script_path = dir.path().join("fake-omp");
    let script = fake_probe_script("omp/18.12.6\\n", &log_path, 3);
    let manifest = manifest_with_hash(&sha256_hex(&script));
    write_regular(&script_path, &script, 0o700);

    let error = prepare(
        &manifest,
        Some(&script_path),
        &home,
        &dir.path().join("bin").join("tessik-hub"),
        TARGET,
    )
    .expect_err("probe failure");
    assert!(matches!(error, OmpBinaryError::VersionProbeFailed { .. }));
    let logged = fs::read_to_string(&log_path).expect("probe invocation log");
    assert_eq!(logged, "--version\n");
}

#[test]
fn binary_error_display_is_descriptive() {
    let error = OmpBinaryError::VersionMismatch {
        expected: "omp/18.12.6".to_string(),
        actual: "omp/19.0.0".to_string(),
    };
    let text = error.to_string();
    assert!(text.contains("omp/18.12.6"));
    assert!(text.contains("omp/19.0.0"));
    let as_error: &dyn std::error::Error = &error;
    assert_eq!(as_error.to_string(), text);
}

fn spawn_from_env_child(mode: &str, configure: impl FnOnce(&mut Command)) {
    let exe = std::env::current_exe().expect("test executable");
    let mut command = Command::new(exe);
    command
        .arg("--exact")
        .arg("from_env_child")
        .arg("--nocapture")
        .env("TESSIK_AGENT_TEST_CHILD", mode)
        .env_remove("TESSIK_OMP_BIN")
        .env_remove("TESSIK_HOME")
        .env_remove("TESSIK_AGENT_TEST_HASH");
    configure(&mut command);
    let output = command.output().expect("run child test");
    assert!(
        output.status.success(),
        "child `{mode}` failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn from_env_child() {
    let Ok(mode) = std::env::var("TESSIK_AGENT_TEST_CHILD") else {
        return;
    };
    let hash = std::env::var("TESSIK_AGENT_TEST_HASH").unwrap_or_else(|_| "a".repeat(64));
    let manifest = manifest_with_hash(&hash);
    let home = std::env::var_os("TESSIK_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("unused-home"));
    let hub = home.join("tessik-hub");

    match mode.as_str() {
        "no_path" => {
            let error =
                resolve_from_env(&manifest, &hub).expect_err("PATH must never be consulted");
            assert!(matches!(error, OmpBinaryError::Missing { .. }), "{error:?}");
            let error =
                prepare_from_env(&manifest, &hub).expect_err("PATH must never be consulted");
            assert!(matches!(error, OmpBinaryError::Missing { .. }), "{error:?}");
        }
        "override" => {
            let override_path =
                PathBuf::from(std::env::var_os("TESSIK_OMP_BIN").expect("override env set"));
            let resolved = resolve_from_env(&manifest, &hub).expect("override resolves");
            assert_eq!(resolved.path, override_path);
            let launch = prepare_from_env(&manifest, &hub).expect("override prepares");
            assert_eq!(launch.binary().path, override_path);
        }
        "home_unset" => {
            let error = resolve_from_env(&manifest, &hub).expect_err("home required");
            assert_eq!(error, OmpBinaryError::TessikHomeUnset);
        }
        other => panic!("unknown child mode {other}"),
    }
}

#[cfg(unix)]
#[test]
fn from_env_never_consults_path() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path_dir = dir.path().join("path-bin");
    let home = dir.path().join("home");
    fs::create_dir_all(&path_dir).unwrap();
    fs::create_dir_all(&home).unwrap();
    let ambient = path_dir.join("omp");
    let content = b"ambient path omp";
    fs::write(&ambient, content).unwrap();
    fs::set_permissions(&ambient, fs::Permissions::from_mode(0o700)).unwrap();

    spawn_from_env_child("no_path", |command| {
        command
            .env("PATH", &path_dir)
            .env("TESSIK_HOME", &home)
            .env("TESSIK_AGENT_TEST_HASH", sha256_hex(content));
    });
}

#[cfg(unix)]
#[test]
fn from_env_reads_override_without_home() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("probe.log");
    let override_path = dir.path().join("override-omp");
    let script = fake_probe_script("omp/18.12.6\\n", &log_path, 0);
    fs::write(&override_path, &script).unwrap();
    fs::set_permissions(&override_path, fs::Permissions::from_mode(0o700)).unwrap();

    spawn_from_env_child("override", |command| {
        command
            .env("TESSIK_OMP_BIN", &override_path)
            .env("TESSIK_AGENT_TEST_HASH", sha256_hex(&script));
    });
    let logged = fs::read_to_string(&log_path).expect("probe invocation log");
    assert_eq!(logged, "--version\n");
}

#[test]
fn from_env_requires_tessik_home_without_override() {
    spawn_from_env_child("home_unset", |command| {
        command.env_remove("TESSIK_HOME");
    });
}

#[test]
fn shared_sha256_helper_matches_known_vector() {
    assert_eq!(
        tessik_agent::omp::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}
