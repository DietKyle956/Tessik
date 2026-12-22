use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tessik_agent::omp::{OmpCapabilities, OmpManifest, OmpManifestError};
use xtask::omp_manifest::{
    DirectoryAssetSource, ManifestUpdate, OmpManifestCheckError, ReleaseAssetSource, ReleaseSpec,
    build_manifest_from_release, record_probed_capability, render_manifest, update_manifest,
    verify_manifest,
};

const MANIFEST_RELATIVE_PATH: &str = "resources/omp/manifest.json";

const TARGET_ASSETS: [(&str, &str); 5] = [
    ("aarch64-apple-darwin", "omp-darwin-arm64"),
    ("aarch64-unknown-linux-gnu", "omp-linux-arm64"),
    ("x86_64-apple-darwin", "omp-darwin-x64"),
    ("x86_64-pc-windows-msvc", "omp-windows-x64.exe"),
    ("x86_64-unknown-linux-gnu", "omp-linux-x64"),
];

fn hash(fill: char) -> String {
    std::iter::repeat_n(fill, 64).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn valid_manifest_value() -> Value {
    json!({
        "version": "18.12.6",
        "protocol": 1,
        "targets": {
            "aarch64-apple-darwin": {
                "url": "https://example.com/omp-darwin-arm64",
                "sha256": hash('a'),
            },
            "aarch64-unknown-linux-gnu": {
                "url": "https://example.com/omp-linux-arm64",
                "sha256": hash('b'),
            },
            "x86_64-apple-darwin": {
                "url": "https://example.com/omp-darwin-x64",
                "sha256": hash('c'),
            },
            "x86_64-pc-windows-msvc": {
                "url": "https://example.com/omp-windows-x64.exe",
                "sha256": hash('d'),
            },
            "x86_64-unknown-linux-gnu": {
                "url": "https://example.com/omp-linux-x64",
                "sha256": hash('e'),
            },
        },
        "capabilities": {
            "native_mid_turn_steering": true,
        },
    })
}

fn render_value(value: &Value) -> String {
    let mut rendered = serde_json::to_string_pretty(value).expect("serialize manifest fixture");
    rendered.push('\n');
    rendered
}

fn manifest_path(root: &Path) -> PathBuf {
    root.join(MANIFEST_RELATIVE_PATH)
}

fn write_manifest(root: &Path, json: &str) {
    let path = manifest_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create manifest directory");
    }
    fs::write(path, json).expect("write manifest fixture");
}

fn fixture_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().expect("create tempdir");
    write_manifest(repo.path(), &render_value(&valid_manifest_value()));
    repo
}

fn write_asset(assets_dir: &Path, asset: &str, bytes: &[u8]) {
    fs::create_dir_all(assets_dir).expect("create assets directory");
    fs::write(assets_dir.join(asset), bytes).expect("write release asset");
}

fn write_all_assets(assets_dir: &Path) -> BTreeMap<&'static str, Vec<u8>> {
    let mut assets = BTreeMap::new();
    for (target, asset) in TARGET_ASSETS {
        let bytes = format!("standalone omp asset for {target} ({asset})").into_bytes();
        write_asset(assets_dir, asset, &bytes);
        assets.insert(asset, bytes);
    }
    assets
}

fn run_xtask(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(root)
        .output()
        .expect("spawn xtask binary")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, current: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(current).expect("read directory") {
            let entry = entry.expect("read directory entry");
            let path = entry.path();
            if path.is_dir() {
                visit(root, &path, files);
            } else {
                let relative = path.strip_prefix(root).expect("strip root").to_path_buf();
                files.insert(relative, fs::read(&path).expect("read file"));
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn check_accepts_valid_manifest_without_mutating_files() {
    let repo = fixture_repo();
    let root = repo.path();
    let before = snapshot_tree(root);

    let output = run_xtask(root, &["omp-manifest", "--check"]);
    assert!(
        output.status.success(),
        "omp-manifest --check rejected valid manifest: {}",
        stderr(&output)
    );
    let stdout = stdout(&output);
    assert!(stdout.contains("version 18.12.6"), "stdout:\n{stdout}");
    for (target, _) in TARGET_ASSETS {
        assert!(
            stdout.contains(target),
            "missing target {target}:\n{stdout}"
        );
    }
    assert!(stdout.contains("absent"), "stdout:\n{stdout}");
    assert_eq!(snapshot_tree(root), before, "--check mutated the repo");
}

#[test]
fn check_accepts_committed_repository_manifest_without_mutating_it() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask crate lives under repository root");
    let manifest = manifest_path(repo_root);
    let before = fs::read(&manifest).expect("read committed OMP manifest");

    let output = run_xtask(repo_root, &["omp-manifest", "--check"]);
    assert!(
        output.status.success(),
        "committed OMP manifest failed `omp-manifest --check`: {}",
        stderr(&output)
    );

    let report = stdout(&output);
    assert!(report.contains("version 18.12.6"), "stdout:\n{report}");
    for (target, _) in TARGET_ASSETS {
        assert!(
            report.contains(target),
            "missing target {target} in real manifest report:\n{report}"
        );
    }
    assert_eq!(
        fs::read(&manifest).expect("read committed OMP manifest after check"),
        before,
        "omp-manifest --check mutated the committed manifest"
    );
}

#[test]
fn check_rejects_missing_manifest() {
    let repo = tempfile::tempdir().expect("create tempdir");
    let output = run_xtask(repo.path(), &["omp-manifest", "--check"]);
    assert!(!output.status.success());
    let stderr = stderr(&output);
    assert!(
        stderr.contains("xtask:") && stderr.contains(MANIFEST_RELATIVE_PATH),
        "stderr:\n{stderr}"
    );
}

#[test]
fn check_rejects_malformed_json_and_malformed_entries() {
    let cases: Vec<(&str, String, &str)> = vec![
        (
            "malformed json",
            "{ \"version\": ".to_string(),
            "invalid OMP manifest JSON",
        ),
        (
            "empty version",
            render_value(&{
                let mut value = valid_manifest_value();
                value["version"] = json!("");
                value
            }),
            "invalid OMP manifest version",
        ),
        (
            "non-string version",
            render_value(&{
                let mut value = valid_manifest_value();
                value["version"] = json!(18);
                value
            }),
            "invalid OMP manifest version",
        ),
        (
            "non-integer protocol",
            render_value(&{
                let mut value = valid_manifest_value();
                value["protocol"] = json!("1");
                value
            }),
            "invalid OMP manifest field `protocol`",
        ),
        (
            "malformed hash",
            render_value(&{
                let mut value = valid_manifest_value();
                value["targets"]["x86_64-unknown-linux-gnu"]["sha256"] = json!("not-a-hash");
                value
            }),
            "invalid SHA-256",
        ),
        (
            "uppercase hash",
            render_value(&{
                let mut value = valid_manifest_value();
                value["targets"]["x86_64-unknown-linux-gnu"]["sha256"] = json!(hash('A'));
                value
            }),
            "invalid SHA-256",
        ),
        (
            "malformed url",
            render_value(&{
                let mut value = valid_manifest_value();
                value["targets"]["x86_64-unknown-linux-gnu"]["url"] =
                    json!("ftp://example.com/omp");
                value
            }),
            "invalid URL",
        ),
        (
            "malformed capability",
            render_value(&{
                let mut value = valid_manifest_value();
                value["capabilities"]["native_mid_turn_steering"] = json!("yes");
                value
            }),
            "capabilities.native_mid_turn_steering",
        ),
        (
            "unknown capability",
            render_value(&{
                let mut value = valid_manifest_value();
                value["capabilities"]["extra"] = json!(true);
                value
            }),
            "unknown field `capabilities.extra`",
        ),
    ];

    for (name, json, expected) in cases {
        let repo = fixture_repo();
        let root = repo.path();
        write_manifest(root, &json);
        let before = snapshot_tree(root);
        let output = run_xtask(root, &["omp-manifest", "--check"]);
        assert!(
            !output.status.success(),
            "{name}: check accepted malformed manifest"
        );
        let stderr = stderr(&output);
        assert!(
            stderr.contains("xtask:") && stderr.contains(expected),
            "{name}: stderr missing `{expected}`:\n{stderr}"
        );
        assert_eq!(snapshot_tree(root), before, "{name}: check mutated files");
    }
}

#[test]
fn check_rejects_missing_unknown_and_duplicate_targets() {
    let repo = fixture_repo();
    let root = repo.path();

    let mut missing_value = valid_manifest_value();
    missing_value["targets"]
        .as_object_mut()
        .expect("targets object")
        .remove("aarch64-unknown-linux-gnu");
    write_manifest(root, &render_value(&missing_value));
    let output = run_xtask(root, &["omp-manifest", "--check"]);
    assert!(!output.status.success());
    let stderr_text = stderr(&output);
    assert!(
        stderr_text.contains("missing required target `aarch64-unknown-linux-gnu`"),
        "stderr:\n{stderr_text}"
    );

    let mut unknown_value = valid_manifest_value();
    unknown_value["targets"]["riscv64gc-unknown-linux-gnu"] = json!({
        "url": "https://example.com/omp-riscv64",
        "sha256": hash('f'),
    });
    write_manifest(root, &render_value(&unknown_value));
    let output = run_xtask(root, &["omp-manifest", "--check"]);
    assert!(!output.status.success());
    let stderr_text = stderr(&output);
    assert!(
        stderr_text.contains("unknown target `riscv64gc-unknown-linux-gnu`"),
        "stderr:\n{stderr_text}"
    );

    let valid = render_value(&valid_manifest_value());
    let needle = "\"x86_64-unknown-linux-gnu\": {";
    let duplicate = valid.replacen(
        needle,
        &format!(
            "\"x86_64-unknown-linux-gnu\": {{\"url\": \"https://example.com/dup\", \"sha256\": \"{}\"}},\n    {needle}",
            hash('9')
        ),
        1,
    );
    assert_ne!(duplicate, valid, "duplicate fixture replacement failed");
    write_manifest(root, &duplicate);
    let output = run_xtask(root, &["omp-manifest", "--check"]);
    assert!(!output.status.success());
    let stderr_text = stderr(&output);
    assert!(
        stderr_text.contains("duplicate key") && stderr_text.contains("x86_64-unknown-linux-gnu"),
        "stderr:\n{stderr_text}"
    );
}

#[test]
fn check_verifies_staged_binaries_and_rejects_checksum_mismatches() {
    let repo = fixture_repo();
    let root = repo.path();

    let linux_binary = b"pinned linux standalone binary bytes";
    let linux_path = root.join("resources/omp/x86_64-unknown-linux-gnu/omp");
    fs::create_dir_all(linux_path.parent().expect("linux parent")).expect("create linux dir");
    fs::write(&linux_path, linux_binary).expect("write linux binary");

    let mut value = valid_manifest_value();
    value["targets"]["x86_64-unknown-linux-gnu"]["sha256"] = json!(hash('e'));
    write_manifest(root, &render_value(&value));
    let output = run_xtask(root, &["omp-manifest", "--check"]);
    assert!(!output.status.success());
    let stderr_text = stderr(&output);
    assert!(
        stderr_text.contains("checksum mismatch")
            && stderr_text.contains("x86_64-unknown-linux-gnu")
            && stderr_text.contains(&hash('e')),
        "stderr:\n{stderr_text}"
    );

    let linux_hash = sha256_hex(linux_binary);
    value["targets"]["x86_64-unknown-linux-gnu"]["sha256"] = json!(linux_hash);

    let windows_binary = b"pinned windows standalone binary bytes";
    let windows_path = root.join("resources/omp/x86_64-pc-windows-msvc/omp.exe");
    fs::create_dir_all(windows_path.parent().expect("windows parent")).expect("create windows dir");
    fs::write(&windows_path, windows_binary).expect("write windows binary");
    value["targets"]["x86_64-pc-windows-msvc"]["sha256"] = json!(sha256_hex(windows_binary));
    write_manifest(root, &render_value(&value));

    let output = run_xtask(root, &["omp-manifest", "--check"]);
    assert!(
        output.status.success(),
        "check rejected matching staged binaries: {}",
        stderr(&output)
    );
    let stdout = stdout(&output);
    assert!(
        stdout.contains("x86_64-unknown-linux-gnu: checksum verified"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("x86_64-pc-windows-msvc: checksum verified"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("aarch64-apple-darwin: binary absent"),
        "stdout:\n{stdout}"
    );

    // The public verification seam agrees with the CLI and never mutates files.
    let before = snapshot_tree(root);
    let report = verify_manifest(root).expect("verify fixture manifest");
    assert_eq!(report.version, "18.12.6");
    assert_eq!(report.targets.len(), 5);
    assert_eq!(snapshot_tree(root), before);
}

#[test]
fn update_writes_deterministic_manifest_from_local_assets() {
    let repo = fixture_repo();
    let root = repo.path();
    let mut existing = valid_manifest_value();
    existing["protocol"] = json!(7);
    existing["capabilities"]["native_mid_turn_steering"] = json!(false);
    write_manifest(root, &render_value(&existing));

    let assets_dir = tempfile::tempdir().expect("create assets tempdir");
    let assets = write_all_assets(assets_dir.path());

    let output = run_xtask(
        root,
        &[
            "omp-manifest",
            "--update",
            "--version",
            "19.0.0",
            "--assets-dir",
            assets_dir.path().to_str().expect("assets path"),
        ],
    );
    assert!(
        output.status.success(),
        "omp-manifest --update failed: {}",
        stderr(&output)
    );
    let first = fs::read_to_string(manifest_path(root)).expect("read updated manifest");
    assert!(first.ends_with('\n'), "manifest must end with newline");

    let parsed: Value = serde_json::from_str(&first).expect("updated manifest is JSON");
    assert_eq!(parsed["version"], json!("19.0.0"));
    assert_eq!(parsed["protocol"], json!(7));
    assert_eq!(
        parsed["capabilities"]["native_mid_turn_steering"],
        json!(false)
    );
    assert_eq!(
        parsed
            .as_object()
            .expect("root object")
            .keys()
            .collect::<Vec<_>>(),
        vec!["capabilities", "protocol", "targets", "version"],
        "unexpected JSON fields"
    );

    let mut expected_order: Vec<&str> = TARGET_ASSETS.iter().map(|(target, _)| *target).collect();
    expected_order.sort_unstable();
    let mut rendered_targets: Vec<&str> = parsed["targets"]
        .as_object()
        .expect("targets object")
        .keys()
        .map(String::as_str)
        .collect();
    rendered_targets.sort_unstable();
    assert_eq!(rendered_targets, expected_order);

    let mut cursor = 0usize;
    for target in expected_order {
        let position = first
            .find(&format!("\"{target}\":"))
            .expect("target in manifest text");
        assert!(position >= cursor, "target {target} is out of sorted order");
        cursor = position;
        let target_object = parsed["targets"][target]
            .as_object()
            .expect("target object");
        assert_eq!(
            target_object.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["sha256", "url"]
        );
        let asset = TARGET_ASSETS
            .iter()
            .find(|(candidate, _)| *candidate == target)
            .map(|(_, asset)| *asset)
            .expect("asset mapping");
        assert_eq!(
            target_object["url"],
            json!(format!(
                "https://github.com/can1357/oh-my-pi/releases/download/v19.0.0/{asset}"
            ))
        );
        assert_eq!(target_object["sha256"], json!(sha256_hex(&assets[asset])));
    }

    let field_positions = [
        "\"version\"",
        "\"protocol\"",
        "\"targets\"",
        "\"capabilities\"",
    ]
    .map(|field| first.find(field).expect("field in manifest"));
    assert!(field_positions.windows(2).all(|pair| pair[0] < pair[1]));

    let second = run_xtask(
        root,
        &[
            "omp-manifest",
            "--update",
            "--version",
            "19.0.0",
            "--assets-dir",
            assets_dir.path().to_str().expect("assets path"),
        ],
    );
    assert!(second.status.success(), "{}", stderr(&second));
    assert_eq!(
        fs::read_to_string(manifest_path(root)).expect("read manifest"),
        first,
        "update is not deterministic"
    );

    let check = run_xtask(root, &["omp-manifest", "--check"]);
    assert!(
        check.status.success(),
        "check rejected updated manifest: {}",
        stderr(&check)
    );
    assert!(
        stdout(&check).contains("version 19.0.0"),
        "stdout:\n{}",
        stdout(&check)
    );
}

#[test]
fn update_creates_missing_manifest_and_fails_closed_on_malformed_existing_or_missing_asset() {
    let assets_dir = tempfile::tempdir().expect("create assets tempdir");
    write_all_assets(assets_dir.path());

    let repo = tempfile::tempdir().expect("create tempdir");
    let root = repo.path();
    let output = run_xtask(
        root,
        &[
            "omp-manifest",
            "--update",
            "--version",
            "20.1.0",
            "--assets-dir",
            assets_dir.path().to_str().expect("assets path"),
        ],
    );
    assert!(
        output.status.success(),
        "update should bootstrap missing manifest: {}",
        stderr(&output)
    );
    let created = OmpManifest::load_from(&manifest_path(root)).expect("load created manifest");
    assert_eq!(created.version, "20.1.0");
    assert_eq!(created.protocol, 1);
    assert!(created.capabilities.native_mid_turn_steering);

    // Missing asset fails closed and leaves the manifest untouched.
    fs::remove_file(assets_dir.path().join("omp-linux-x64")).expect("remove asset");
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let output = run_xtask(
        root,
        &[
            "omp-manifest",
            "--update",
            "--version",
            "21.0.0",
            "--assets-dir",
            assets_dir.path().to_str().expect("assets path"),
        ],
    );
    assert!(!output.status.success());
    let stderr_text = stderr(&output);
    assert!(
        stderr_text.contains("omp-linux-x64") && stderr_text.contains("x86_64-unknown-linux-gnu"),
        "stderr:\n{stderr_text}"
    );
    assert_eq!(
        fs::read(manifest_path(root)).expect("read manifest after"),
        before,
        "failed update modified the manifest"
    );

    // Malformed existing manifest is refused rather than overwritten.
    write_manifest(root, "{ not json");
    let output = run_xtask(
        root,
        &[
            "omp-manifest",
            "--update",
            "--version",
            "22.0.0",
            "--assets-dir",
            assets_dir.path().to_str().expect("assets path"),
        ],
    );
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(manifest_path(root)).expect("read malformed manifest"),
        "{ not json"
    );
}

#[test]
fn update_seam_accepts_injected_release_content_source() {
    struct MemorySource {
        assets: BTreeMap<String, Vec<u8>>,
    }

    impl ReleaseAssetSource for MemorySource {
        fn read_asset(&self, asset_name: &str) -> Result<Vec<u8>, String> {
            self.assets
                .get(asset_name)
                .cloned()
                .ok_or_else(|| format!("missing injected asset {asset_name}"))
        }
    }

    let mut assets = BTreeMap::new();
    for (target, asset) in TARGET_ASSETS {
        assets.insert(
            asset.to_string(),
            format!("injected bytes for {target}").into_bytes(),
        );
    }
    let spec = ReleaseSpec {
        version: "23.4.5".to_string(),
        protocol: 3,
        capabilities: OmpCapabilities {
            native_mid_turn_steering: true,
        },
    };
    let rendered = build_manifest_from_release(&spec, &MemorySource { assets })
        .expect("build manifest from injected source");
    let manifest = OmpManifest::parse_json(&rendered).expect("rendered manifest validates");
    assert_eq!(manifest.version, "23.4.5");
    assert_eq!(manifest.protocol, 3);
    assert!(manifest.capabilities.native_mid_turn_steering);
    assert_eq!(manifest.targets.len(), 5);
    for (target, asset) in TARGET_ASSETS {
        let target_entry = &manifest.targets[target];
        assert_eq!(
            target_entry.url,
            format!("https://github.com/can1357/oh-my-pi/releases/download/v23.4.5/{asset}")
        );
        assert_eq!(
            target_entry.sha256,
            sha256_hex(format!("injected bytes for {target}").as_bytes())
        );
    }

    let error = build_manifest_from_release(
        &spec,
        &MemorySource {
            assets: BTreeMap::new(),
        },
    )
    .expect_err("missing injected asset must fail");
    let message = error.to_string();
    assert!(
        message.contains("omp-darwin-arm64") && message.contains("aarch64-apple-darwin"),
        "error:\n{message}"
    );

    // Unit-level seam also validates release metadata strictly.
    let bad_spec = ReleaseSpec {
        version: "bad version".to_string(),
        protocol: 3,
        capabilities: OmpCapabilities {
            native_mid_turn_steering: true,
        },
    };
    let mut all_assets = BTreeMap::new();
    for (target, asset) in TARGET_ASSETS {
        all_assets.insert(
            asset.to_string(),
            format!("injected bytes for {target}").into_bytes(),
        );
    }
    let error = build_manifest_from_release(&bad_spec, &MemorySource { assets: all_assets })
        .expect_err("invalid version must fail");
    assert!(error.to_string().contains("version"), "{error}");
}

#[test]
fn update_writes_through_public_library_seam() {
    let repo = fixture_repo();
    let root = repo.path();
    let assets_dir = tempfile::tempdir().expect("create assets tempdir");
    write_all_assets(assets_dir.path());

    let update = ManifestUpdate {
        version: "24.0.0".to_string(),
        assets_source: Box::new(DirectoryAssetSource::new(assets_dir.path())),
    };
    let manifest = update_manifest(root, &update).expect("update manifest");
    assert_eq!(manifest.version, "24.0.0");
    let on_disk = OmpManifest::load_from(&manifest_path(root)).expect("load manifest");
    assert_eq!(on_disk, manifest);
}

#[test]
fn record_probed_capability_preserves_pins_and_verify_manifest_still_checks_hashes() {
    let repo = fixture_repo();
    let root = repo.path();

    let linux_binary = b"pinned linux standalone binary bytes";
    let linux_path = root.join("resources/omp/x86_64-unknown-linux-gnu/omp");
    fs::create_dir_all(linux_path.parent().expect("linux parent")).expect("create linux dir");
    fs::write(&linux_path, linux_binary).expect("write linux binary");

    let mut value = valid_manifest_value();
    value["targets"]["x86_64-unknown-linux-gnu"]["sha256"] = json!(sha256_hex(linux_binary));
    write_manifest(root, &render_value(&value));

    let original = OmpManifest::load_from(&manifest_path(root)).expect("load original manifest");
    assert!(original.capabilities.native_mid_turn_steering);
    assert_eq!(original.targets.len(), 5);

    let recorded = record_probed_capability(root, true).expect("record true capability");
    assert!(recorded.capabilities.native_mid_turn_steering);
    assert_eq!(recorded.version, original.version);
    assert_eq!(recorded.protocol, original.protocol);
    assert_eq!(recorded.targets, original.targets);

    let first = fs::read_to_string(manifest_path(root)).expect("read manifest after true");
    assert_eq!(first, render_manifest(&recorded));
    assert!(first.ends_with('\n'));
    let field_positions = [
        "\"version\"",
        "\"protocol\"",
        "\"targets\"",
        "\"capabilities\"",
    ]
    .map(|field| first.find(field).expect("field present in manifest"));
    assert!(field_positions.windows(2).all(|pair| pair[0] < pair[1]));

    let recorded_false = record_probed_capability(root, false).expect("record false capability");
    assert!(!recorded_false.capabilities.native_mid_turn_steering);
    assert_eq!(recorded_false.version, original.version);
    assert_eq!(recorded_false.protocol, original.protocol);
    assert_eq!(recorded_false.targets, original.targets);
    assert_eq!(recorded_false.targets.len(), 5);

    let second = fs::read_to_string(manifest_path(root)).expect("read manifest after false");
    assert_eq!(second, render_manifest(&recorded_false));
    assert_ne!(second, first);
    assert!(second.ends_with('\n'));
    let second_positions = [
        "\"version\"",
        "\"protocol\"",
        "\"targets\"",
        "\"capabilities\"",
    ]
    .map(|field| second.find(field).expect("field present in manifest"));
    assert!(second_positions.windows(2).all(|pair| pair[0] < pair[1]));

    let recorded_again = record_probed_capability(root, true).expect("record true again");
    assert_eq!(recorded_again, recorded);
    assert_eq!(
        fs::read_to_string(manifest_path(root)).expect("read manifest after toggling back"),
        first,
        "recording the same capability is not deterministic"
    );

    let report = verify_manifest(root).expect("verify manifest after recording");
    assert_eq!(report.version, original.version);
    assert_eq!(report.protocol, original.protocol);
    assert!(report.native_mid_turn_steering);
    assert_eq!(report.targets.len(), 5);
    let linux = report
        .targets
        .iter()
        .find(|target| target.target == "x86_64-unknown-linux-gnu")
        .expect("linux target report");
    assert!(matches!(
        &linux.binary,
        xtask::omp_manifest::BinaryStatus::Verified { path } if path == &linux_path
    ));
    for other in report
        .targets
        .iter()
        .filter(|target| target.target != "x86_64-unknown-linux-gnu")
    {
        assert!(matches!(
            &other.binary,
            xtask::omp_manifest::BinaryStatus::Absent { .. }
        ));
    }

    fs::write(&linux_path, b"tampered binary bytes").expect("tamper staged binary");
    let error =
        verify_manifest(root).expect_err("checksum mismatch must still fail after recording");
    assert!(matches!(
        error,
        OmpManifestCheckError::ChecksumMismatch { .. }
    ));
}

#[test]
fn record_probed_capability_fails_closed_on_missing_or_malformed_manifest() {
    let missing = tempfile::tempdir().expect("create tempdir");
    let error = record_probed_capability(missing.path(), false).expect_err("missing manifest");
    match &error {
        OmpManifestCheckError::Manifest(OmpManifestError::Read { path, .. }) => {
            assert_eq!(path, &manifest_path(missing.path()));
        }
        other => panic!("expected Manifest(Read), got {other:?}"),
    }
    assert_eq!(
        missing.path().join(MANIFEST_RELATIVE_PATH),
        manifest_path(missing.path())
    );
    assert!(
        snapshot_tree(missing.path()).is_empty(),
        "failed missing-manifest record left files behind"
    );

    let malformed_cases = [
        (
            "malformed json",
            "{ not json".to_string(),
            "invalid OMP manifest JSON",
        ),
        (
            "unknown root field",
            render_value(&{
                let mut value = valid_manifest_value();
                value["extra"] = json!(true);
                value
            }),
            "unknown field `extra`",
        ),
        (
            "malformed capability",
            render_value(&{
                let mut value = valid_manifest_value();
                value["capabilities"]["native_mid_turn_steering"] = json!("yes");
                value
            }),
            "capabilities.native_mid_turn_steering",
        ),
    ];

    for (name, json, expected_message) in malformed_cases {
        let repo = fixture_repo();
        let root = repo.path();
        write_manifest(root, &json);
        let before = snapshot_tree(root);

        let error = record_probed_capability(root, true).expect_err(name);
        assert!(
            matches!(&error, OmpManifestCheckError::Manifest(_)),
            "{name}: expected Manifest error, got {error:?}"
        );
        let message = error.to_string();
        assert!(
            message.contains(expected_message),
            "{name}: error missing `{expected_message}`: {message}"
        );
        assert_eq!(
            snapshot_tree(root),
            before,
            "{name}: failed record mutated files"
        );
    }

    let repo = fixture_repo();
    let root = repo.path();
    let mut value = valid_manifest_value();
    value["targets"]["x86_64-unknown-linux-gnu"]["sha256"] = json!("not-a-hash");
    write_manifest(root, &render_value(&value));
    let before = snapshot_tree(root);
    let error = record_probed_capability(root, true).expect_err("invalid target hash");
    assert!(matches!(
        &error,
        OmpManifestCheckError::Manifest(OmpManifestError::InvalidTargetSha256 { .. })
    ));
    assert_eq!(snapshot_tree(root), before);
}

#[test]
fn record_probed_capability_round_trips_through_agent_manifest_parser() {
    let repo = fixture_repo();
    let root = repo.path();

    let recorded = record_probed_capability(root, false).expect("record false capability");
    let raw = fs::read_to_string(manifest_path(root)).expect("read recorded manifest");
    let parsed = OmpManifest::parse_json(&raw).expect("parse_json accepts recorded manifest");
    let loaded =
        OmpManifest::load_from(&manifest_path(root)).expect("load_from accepts recorded manifest");

    assert_eq!(parsed, recorded);
    assert_eq!(loaded, recorded);
    assert!(!loaded.capabilities.native_mid_turn_steering);
    assert_eq!(loaded.version, "18.12.6");
    assert_eq!(loaded.protocol, 1);
    assert_eq!(loaded.targets.len(), 5);
    for (target, _) in TARGET_ASSETS {
        assert!(
            loaded.targets.contains_key(target),
            "recorded manifest missing target {target}"
        );
    }
}

#[test]
fn usage_errors_exit_two_with_usage_on_stderr() {
    let repo = fixture_repo();
    let root = repo.path();
    let cases: [&[&str]; 10] = [
        &["omp-manifest"],
        &["omp-manifest", "--check", "extra"],
        &["omp-manifest", "--update"],
        &["omp-manifest", "--update", "--version", "1.0.0"],
        &[
            "omp-manifest",
            "--update",
            "--assets-dir",
            root.to_str().expect("root"),
        ],
        &["omp-manifest", "--update", "--version"],
        &[
            "omp-manifest",
            "--update",
            "--version",
            "1.0.0",
            "--assets-dir",
        ],
        &[
            "omp-manifest",
            "--update",
            "--version",
            "1.0.0",
            "--assets-dir",
            root.to_str().expect("root"),
            "extra",
        ],
        &[
            "omp-manifest",
            "--update",
            "--version",
            "1.0.0",
            "--version",
            "2.0.0",
            "--assets-dir",
            root.to_str().expect("root"),
        ],
        &["omp-manifest", "--unknown"],
    ];

    for args in cases {
        let output = run_xtask(root, args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "args {args:?} did not exit 2: stderr={}",
            stderr(&output)
        );
        let stderr_text = stderr(&output);
        assert!(
            stderr_text.contains("usage: xtask"),
            "args {args:?} missing usage:\n{stderr_text}"
        );
    }
}
