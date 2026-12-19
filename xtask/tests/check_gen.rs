use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use xtask::{
    BRIDGE_CORE_OUTPUT, BRIDGE_GENERATED_HEADER, BRIDGE_SOURCE, BRIDGE_SWIFT_OUTPUT,
    BRIDGE_TS_OUTPUT, CONTRACT_SWIFT_OUTPUT, CONTRACT_TS_OUTPUT, GENERATED_HEADER,
};

const TEST_BRIDGE_SCRIPT: &str = "(()=>{globalThis.__tessikBridgeTest=\"</script>\";})();\n";
const TEST_BRIDGE_SHA256: &str = "56f8fe2a5c645c0eb956db0b2ecbf659d7858b5e69b74f311e3b5f799bda4101";
const TEST_BRIDGE_BASE64: &str =
    "KCgpPT57Z2xvYmFsVGhpcy5fX3Rlc3Npa0JyaWRnZVRlc3Q9Ijwvc2NyaXB0PiI7fSkoKTsK";

fn write_bridge_source(root: &Path, script: &str) {
    let path = root.join(BRIDGE_SOURCE);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create bridge source directory");
    }
    fs::write(path, script).expect("write bridge source");
}

const FIXTURE_LIB_RS: &str = r#"#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct Greeting {
    pub message: String,
    pub display_name: String,
}

#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ServerFrameKind {
    Greeting,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct GreetingFrame {
    pub kind: ServerFrameKind,
    pub message: String,
}
"#;

fn run_xtask(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(root)
        .output()
        .expect("spawn xtask binary")
}

fn fixture_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("create tempdir");
    let src = dir.path().join("crates/tessik-contract/src");
    fs::create_dir_all(&src).expect("create contract source directory");
    fs::write(src.join("lib.rs"), FIXTURE_LIB_RS).expect("write contract source");
    write_bridge_source(dir.path(), TEST_BRIDGE_SCRIPT);
    dir
}

#[test]
fn gen_writes_contract_outputs_and_check_gen_detects_and_recovers_drift() {
    let repo = fixture_repo();
    let root = repo.path();

    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen failed to generate outputs: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let ts_path = root.join(CONTRACT_TS_OUTPUT);
    let swift_path = root.join(CONTRACT_SWIFT_OUTPUT);
    let ts = fs::read_to_string(&ts_path).expect("read generated TypeScript");
    let swift = fs::read_to_string(&swift_path).expect("read generated Swift");

    let header = format!("{GENERATED_HEADER}\n\n");
    assert!(ts.starts_with(&header), "TS header missing:\n{ts}");
    assert!(
        ts.contains("export interface Greeting {"),
        "TypeScript Greeting interface missing from output:\n{ts}"
    );
    assert!(
        ts.contains("displayName: string;"),
        "TypeScript renamed displayName field missing:\n{ts}"
    );
    assert!(
        ts.contains("export function decodeGreeting("),
        "TypeScript generated decoder missing:\n{ts}"
    );
    assert!(
        ts.contains("export function encodeGreeting("),
        "TypeScript generated encoder missing:\n{ts}"
    );
    assert!(
        ts.contains("canonicalJson("),
        "TypeScript canonical JSON runtime missing:\n{ts}"
    );
    assert!(
        ts.contains("export function dispatchServerFrame("),
        "TypeScript generated server-frame dispatch missing:\n{ts}"
    );
    assert!(
        ts.contains("export type ServerFrameOutcome ="),
        "TypeScript generated dispatch outcome type missing:\n{ts}"
    );
    assert!(swift.starts_with(&header), "no Swift header:\n{swift}");
    assert!(
        swift.contains("public struct Greeting: Codable {"),
        "Swift Greeting struct type missing:\n{swift}"
    );
    assert!(
        swift.contains("public let displayName: String"),
        "Swift renamed field missing:\n{swift}"
    );
    assert!(
        swift.contains("public func decodeGreeting("),
        "Swift generated decoder missing:\n{swift}"
    );
    assert!(
        swift.contains("public func encodeGreeting("),
        "Swift generated encoder missing:\n{swift}"
    );
    assert!(
        swift.contains("public enum ContractWire {"),
        "Swift generated contract wire runtime missing:\n{swift}"
    );
    assert!(
        swift.contains("public func dispatchServerFrame("),
        "Swift generated server-frame dispatch missing:\n{swift}"
    );
    assert!(
        swift.contains("public enum ContractServerFrameOutcome {"),
        "Swift generated dispatch outcome type missing:\n{swift}"
    );

    let output = run_xtask(root, &["check-gen"]);
    assert!(
        output.status.success(),
        "xtask check-gen failed on fresh output: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    fs::write(&ts_path, "corrupted\n").expect("corrupt generated TypeScript");
    let output = run_xtask(root, &["check-gen"]);
    assert!(!output.status.success(), "check-gen accepted drift");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(CONTRACT_TS_OUTPUT),
        "check-gen did not report the drifted output path on stderr:\n{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&ts_path).expect("read corrupted TypeScript"),
        "corrupted\n",
        "check-gen rewrote drifted output"
    );

    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen did not restore output: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run_xtask(root, &["check-gen"]);
    assert!(
        output.status.success(),
        "xtask check-gen failed after restore: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    fs::remove_file(&swift_path).expect("delete generated Swift");
    let output = run_xtask(root, &["check-gen"]);
    assert!(!output.status.success(), "check-gen accepted missing");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(CONTRACT_SWIFT_OUTPUT),
        "check-gen did not report the missing output path on stderr:\n{stderr}"
    );
    assert!(!swift_path.exists(), "check-gen recreated file");

    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen did not recreate output: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run_xtask(root, &["check-gen"]);
    assert!(
        output.status.success(),
        "xtask check-gen failed after recreate: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn unknown_command_prints_usage_and_fails_without_writing() {
    let repo = fixture_repo();
    let root = repo.path();

    let output = run_xtask(root, &["unknown"]);
    assert!(!output.status.success(), "unknown command succeeded");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("usage:"),
        "unknown command did not print usage text to stderr:\n{stderr}"
    );
    assert!(!root.join(CONTRACT_TS_OUTPUT).exists());
    assert!(!root.join(CONTRACT_SWIFT_OUTPUT).exists());
}

#[test]
fn gen_emits_deterministic_bridge_pins_and_check_gen_detects_drift_without_writing() {
    let repo = fixture_repo();
    let root = repo.path();

    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen failed to generate bridge outputs: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let core_path = root.join(BRIDGE_CORE_OUTPUT);
    let ts_path = root.join(BRIDGE_TS_OUTPUT);
    let swift_path = root.join(BRIDGE_SWIFT_OUTPUT);
    let core = fs::read_to_string(&core_path).expect("read generated Rust bridge pin");
    let ts = fs::read_to_string(&ts_path).expect("read generated TypeScript bridge pin");
    let swift = fs::read_to_string(&swift_path).expect("read generated Swift bridge pin");

    let header = format!("{BRIDGE_GENERATED_HEADER}\n\n");
    assert!(
        core.starts_with(&header),
        "Rust bridge header missing:\n{core}"
    );
    assert!(ts.starts_with(&header), "TS bridge header missing:\n{ts}");
    assert!(
        swift.starts_with(&header),
        "Swift bridge header missing:\n{swift}"
    );

    assert!(core.contains(
        "pub const FRAME_BRIDGE_SCRIPT: &str = include_str!(\"../../../resources/bridge/bridge.js\");"
    ));
    assert!(core.contains(&format!(
        "pub const FRAME_BRIDGE_SHA256: &str =\n    \"{TEST_BRIDGE_SHA256}\";"
    )));
    assert!(ts.contains(&format!(
        "export const FRAME_BRIDGE_SHA256: string = \"{TEST_BRIDGE_SHA256}\";"
    )));
    assert!(
        ts.contains("<\\/script>"),
        "TS source string did not escape </script:\n{ts}"
    );
    assert!(
        !ts.contains("</script>"),
        "TS source contains a raw </script sequence:\n{ts}"
    );
    assert!(swift.contains(&format!(
        "public static let frameBridgeSha256 = \"{TEST_BRIDGE_SHA256}\""
    )));
    assert!(swift.contains(&format!(
        "public static let frameBridgeScriptBase64 = \"{TEST_BRIDGE_BASE64}\""
    )));
    assert!(swift.contains("public static var frameBridgeScript: String {"));

    let second = run_xtask(root, &["gen"]);
    assert!(
        second.status.success(),
        "second xtask gen failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        fs::read(&core_path).expect("read core pin"),
        core.as_bytes()
    );
    assert_eq!(fs::read(&ts_path).expect("read TS pin"), ts.as_bytes());
    assert_eq!(
        fs::read(&swift_path).expect("read Swift pin"),
        swift.as_bytes()
    );

    let check = run_xtask(root, &["check-gen"]);
    assert!(
        check.status.success(),
        "xtask check-gen failed on fresh bridge outputs: {}",
        String::from_utf8_lossy(&check.stderr)
    );

    // Editing a generated pin must be reported as drift without rewriting it.
    let edited_core = core.replace(TEST_BRIDGE_SHA256, &"0".repeat(64));
    assert_ne!(edited_core, core);
    fs::write(&core_path, &edited_core).expect("edit generated Rust pin");
    let check = run_xtask(root, &["check-gen"]);
    assert!(!check.status.success(), "check-gen accepted edited pin");
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        stderr.contains(BRIDGE_CORE_OUTPUT),
        "check-gen did not report drifted Rust pin path:\n{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&core_path).expect("read edited pin"),
        edited_core,
        "check-gen rewrote edited pin"
    );
    let restore = run_xtask(root, &["gen"]);
    assert!(
        restore.status.success(),
        "xtask gen did not restore edited pin: {}",
        String::from_utf8_lossy(&restore.stderr)
    );

    // Changing the bridge text without regenerating must fail check-gen.
    write_bridge_source(
        root,
        "(()=>{globalThis.__tessikBridgeTest=\"changed\";})();\n",
    );
    let check = run_xtask(root, &["check-gen"]);
    assert!(
        !check.status.success(),
        "check-gen accepted changed bridge source"
    );
    let stderr = String::from_utf8_lossy(&check.stderr);
    for path in [BRIDGE_CORE_OUTPUT, BRIDGE_TS_OUTPUT, BRIDGE_SWIFT_OUTPUT] {
        assert!(
            stderr.contains(path),
            "check-gen did not report drifted path {path}:\n{stderr}"
        );
    }
    assert_eq!(
        fs::read(&core_path).expect("read core pin"),
        core.as_bytes(),
        "check-gen rewrote bridge output"
    );
}

#[test]
fn missing_or_non_utf8_bridge_source_errors_fail_closed() {
    let repo = fixture_repo();
    let root = repo.path();
    let bridge_path = root.join(BRIDGE_SOURCE);
    fs::remove_file(&bridge_path).expect("remove bridge source");

    let output = run_xtask(root, &["gen"]);
    assert!(
        !output.status.success(),
        "gen accepted missing bridge source"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("filesystem error at") && stderr.contains(BRIDGE_SOURCE),
        "missing bridge source error missing:\n{stderr}"
    );
    assert!(!root.join(BRIDGE_CORE_OUTPUT).exists());
    assert!(!root.join(BRIDGE_TS_OUTPUT).exists());
    assert!(!root.join(BRIDGE_SWIFT_OUTPUT).exists());

    fs::create_dir_all(bridge_path.parent().expect("bridge parent")).expect("create bridge dir");
    fs::write(&bridge_path, [0xff_u8, 0xfe, 0x00]).expect("write invalid utf8 bridge source");
    let output = run_xtask(root, &["gen"]);
    assert!(
        !output.status.success(),
        "gen accepted non-UTF-8 bridge source"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("filesystem error at") && stderr.contains(BRIDGE_SOURCE),
        "non-UTF-8 bridge source error missing:\n{stderr}"
    );
    assert!(!root.join(BRIDGE_CORE_OUTPUT).exists());
    assert!(!root.join(BRIDGE_TS_OUTPUT).exists());
    assert!(!root.join(BRIDGE_SWIFT_OUTPUT).exists());
}
