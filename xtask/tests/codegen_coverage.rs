use std::error::Error as StdError;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use xtask::{
    BRIDGE_CONSTANTS_TS_OUTPUT, BRIDGE_CORE_OUTPUT, BRIDGE_SOURCE, BRIDGE_SWIFT_OUTPUT,
    BRIDGE_TS_OUTPUT, CONTRACT_SOURCE_DIR, CONTRACT_SWIFT_OUTPUT, CONTRACT_TS_OUTPUT, Error,
    GENERATED_HEADER, GeneratedFile, Generator, GeneratorRegistry, run_gen,
};

const MINIMAL_SOURCE: &str = r##"#[typeshare]
pub struct Minimal {
    pub value: String,
}
"##;

const TYPE_SHAPES_LIB_RS: &str = r##"#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum StatusKind {
    Ready,
    #[serde(rename = "line\nquote\"slash\\cr\rEnd")]
    Weird,
    NotReady,
}

#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Bad,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub retryable: bool,
    pub extra_bool: bool,
    pub extra_i8: i8,
    pub extra_i16: i16,
    pub extra_i32: i32,
    pub extra_i54: I54,
    pub extra_u8: u8,
    pub extra_u16: u16,
    pub extra_u32: u32,
    pub extra_u53: U53,
    pub extra_f32: f32,
    pub extra_f64: f64,
    pub extra_vec: Vec<Option<String>>,
    pub extra_array: [u8; 3],
    pub extra_slice: &'static [u8],
    pub extra_unit: (),
    pub extra_maybe: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_skipped: Option<Vec<String>>,
    pub extra_shape: Shape,
    pub extra_enum: StatusKind,
}

#[typeshare]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum Shape {
    Empty,
    Point(i32),
    Label {
        #[serde(rename = "displayName")]
        name: String,
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hidden: Option<String>,
        tags: Vec<String>,
    },
}

#[typeshare]
pub type Names = Vec<String>;

#[typeshare]
pub type MaybeId = Option<String>;

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct NumberShapes {
    /// doc comment: with colon
    #[serde(rename = "renamedText")]
    pub text_value: String,
    pub flag: bool,
    pub letter: char,
    pub tiny: i8,
    pub small: i16,
    pub medium: i32,
    pub big: I54,
    pub u_tiny: u8,
    pub u_small: u16,
    pub u_medium: u32,
    pub seq: U53,
    pub single: f32,
    pub double: f64,
    pub list: Vec<String>,
    pub nested: Vec<Option<u8>>,
    pub buf: [u8; 4],
    pub slice: &'static [u8],
    pub nothing: (),
    pub maybe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maybe_skipped: Option<String>,
    pub kind: StatusKind,
    pub shape: Shape,
    pub names: Names,
    pub maybe_id: MaybeId,
    #[serde(rename = "class")]
    pub class_name: String,
}
"##;

const TYPE_SHAPES_NESTED_RS: &str = r##"#[typeshare]
pub struct OneLine { pub value: String }

#[typeshare]
struct PrivateStruct {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[typeshare]
pub struct PrivateFields {
    value: String,
}
"##;

const FRAME_EDGE_SOURCE: &str = r##"#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ClientFrameKind {
    Hello,
    Missing,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct HelloFrame {
    pub kind: ClientFrameKind,
    pub value: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct MissingFrame {
    pub name: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct OtherFrame {
    pub kind: ClientFrameKind,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct Loose {
    pub kind: ClientFrameKind,
}

#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ServerFrameKind {
    Event,
    Error,
    ResyncRequired,
    Stream,
    Welcome,
    Orphan,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct EventFrame {
    pub kind: ServerFrameKind,
    pub payload: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorFrame {
    pub kind: ServerFrameKind,
    pub message: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ResyncRequiredFrame {
    pub kind: ServerFrameKind,
    pub reason: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct OrphanFrame {
    pub name: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub seq: U53,
    pub event_type: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct BetaEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub value: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct AlphaEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub value: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct NoTypeEvent {
    pub name: String,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct PlainStruct {
    pub value: String,
}
"##;

const FALLBACK_EVENT_SOURCE: &str = r##"#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct PingEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub value: String,
}
"##;

const UNIT_TAGGED_ENUM_SOURCE: &str = r##"#[typeshare]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum UnitTaggedEffect {
    First,
    Second,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct EffectHolder {
    pub effect: UnitTaggedEffect,
}
"##;

const KEYWORD_NAMED_ALGEBRAIC_ENUM_SOURCE: &str = r##"#[typeshare]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum KeywordEnvelope {
    Init(KeywordInit),
    Default,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct KeywordInit {
    pub value: String,
}
"##;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask crate lives under the workspace root")
        .to_path_buf()
}

fn run_xtask(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(root)
        .output()
        .expect("spawn xtask binary")
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_xtask_failure(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "xtask unexpectedly succeeded with stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    stderr_text(output)
}

fn copy_dir_recursive(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create destination directory");
    for entry in fs::read_dir(source).expect("read source directory") {
        let entry = entry.expect("read source entry");
        let file_type = entry.file_type().expect("read source entry type");
        let target = destination.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy source file");
        }
    }
}

fn write_contract_source(root: &Path, relative: &str, source: &str) {
    let path = root.join(CONTRACT_SOURCE_DIR).join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create contract source directory");
    }
    fs::write(path, source).expect("write contract source");
}

const MINIMAL_BRIDGE_SOURCE: &str = "(()=>{globalThis.__tessikBridgeFixture=true;})();\n";

const FIXTURE_CARD_CONSTANTS_RS: &str = "\
pub const CARD_BRIDGE_VALUE_MAX_BYTES: usize = 4_096;\n\
pub const CARD_EXPAND_STATE_MAX_BYTES: usize = 4_096;\n\
pub const CARD_PENDING_READS_MAX: usize = 16;\n\
pub const CARD_ACTIONS_MAX: usize = 4;\n\
pub const CARD_QUESTIONS_MAX: usize = 64;\n";

const FIXTURE_BRIDGE_CONSTANTS_RS: &str = "\
pub const BRIDGE_PROTOCOL_VERSION: &str = \"1.0.0\";\n\
pub const BRIDGE_DOCUMENT_ID_MAX_BYTES: usize = 128;\n\
pub const BRIDGE_CONTROL_NAME_MAX_BYTES: usize = 128;\n\
pub const BRIDGE_ACTION_ID_MAX_BYTES: usize = 128;\n\
pub const BRIDGE_REQUEST_ID_MAX_BYTES: usize = 128;\n\
pub const BRIDGE_COLLECT_TIMEOUT_MS: u64 = 2_000;\n\
pub const BRIDGE_MAX_DECLARED_READS: usize = 64;\n\
pub const BRIDGE_MAX_EXPAND_PARTS: usize = 64;\n\
pub const BRIDGE_MAX_OPENER_ARTIFACTS: usize = 64;\n\
pub const BRIDGE_MAX_OPENER_LINKS: usize = 64;\n\
pub const BRIDGE_FIND_WORDS_MAX: usize = 256;\n\
pub const BRIDGE_FIND_WORD_MAX_BYTES: usize = 128;\n\
pub const BRIDGE_FIND_MARKS_MAX: usize = 256;\n\
pub const BRIDGE_FIND_PAGE_INDEX_MAX: u32 = 10_000;\n\
pub const BRIDGE_FIND_OFFSET_MAX: u32 = 1_000_000;\n\
pub const BRIDGE_FIND_COUNT_MAX: u32 = 10_000;\n\
pub const BRIDGE_KEY_MAX_BYTES: usize = 64;\n\
pub const BRIDGE_DRAFT_MAX_CHARS: usize = 500;\n\
pub const BRIDGE_MAX_ANSWERS: usize = 64;\n\
pub const BRIDGE_MAX_DRAFT_ENTRIES: usize = 64;\n\
pub const BRIDGE_MAX_ACTION_IDS: usize = 4;\n\
pub const BRIDGE_TEXT_SCALE_MIN: u32 = 50;\n\
pub const BRIDGE_TEXT_SCALE_MAX: u32 = 300;\n\
pub const BRIDGE_RESIZE_HEIGHT_MAX: u32 = 100_000;\n\
pub const BRIDGE_WATCHDOG_PING_INTERVAL_MS: u64 = 2_000;\n\
pub const BRIDGE_WATCHDOG_MAX_MISSED: u32 = 3;\n";

fn write_bridge_source(root: &Path) {
    let path = root.join(BRIDGE_SOURCE);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create bridge source directory");
    }
    fs::write(path, MINIMAL_BRIDGE_SOURCE).expect("write bridge source");
}

fn fixture_repo(source: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("create tempdir");
    write_contract_source(dir.path(), "lib.rs", source);
    write_contract_source(dir.path(), "card.rs", FIXTURE_CARD_CONSTANTS_RS);
    write_contract_source(dir.path(), "bridge.rs", FIXTURE_BRIDGE_CONSTANTS_RS);
    write_bridge_source(dir.path());
    dir
}

fn gen_and_read(root: &Path) -> (String, String) {
    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen failed: {}",
        stderr_text(&output)
    );
    let ts = fs::read_to_string(root.join(CONTRACT_TS_OUTPUT)).expect("read generated TypeScript");
    let swift = fs::read_to_string(root.join(CONTRACT_SWIFT_OUTPUT)).expect("read generated Swift");
    (ts, swift)
}

#[test]
fn real_contract_sources_generate_full_runtime_and_are_deterministic() {
    let source = workspace_root().join(CONTRACT_SOURCE_DIR);
    let repo = tempfile::tempdir().expect("create tempdir");
    let destination = repo.path().join(CONTRACT_SOURCE_DIR);
    copy_dir_recursive(&source, &destination);
    assert!(
        destination.join("lib.rs").is_file(),
        "real contract source was not copied"
    );
    fs::create_dir_all(
        repo.path()
            .join(BRIDGE_SOURCE)
            .parent()
            .expect("bridge parent"),
    )
    .expect("create bridge source directory");
    fs::copy(
        workspace_root().join(BRIDGE_SOURCE),
        repo.path().join(BRIDGE_SOURCE),
    )
    .expect("copy real bridge source");

    let output = run_xtask(repo.path(), &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen failed on the real contract: {}",
        stderr_text(&output)
    );
    let ts_path = repo.path().join(CONTRACT_TS_OUTPUT);
    let swift_path = repo.path().join(CONTRACT_SWIFT_OUTPUT);
    let first_ts = fs::read_to_string(&ts_path).expect("read generated TypeScript");
    let first_swift = fs::read_to_string(&swift_path).expect("read generated Swift");
    let header = format!("{GENERATED_HEADER}\n\n");

    assert!(first_ts.starts_with(&header), "TS header missing");
    assert!(first_swift.starts_with(&header), "Swift header missing");

    assert!(first_ts.contains("export interface MetaResponse {"));
    assert!(first_ts.contains("export function decodeSequence(input: unknown): Sequence {"));
    assert!(first_ts.contains("return expectU53(value, \"Sequence\");"));
    assert!(first_ts.contains("export function encodeSequence(value: Sequence): string {"));
    assert!(
        first_ts.contains("export function decodeStreamPayload(input: unknown): StreamPayload {")
    );
    assert!(first_ts.contains("return decodeEventPayloadValue(value, \"StreamPayload\");"));
    assert!(first_ts.contains("const ERROR_CODE_WIRE_VALUES: ReadonlySet<string> = new Set(["));
    assert!(first_ts.contains("\"invalid_command\""));
    assert!(first_ts.contains("\"protocol_incompatible\""));
    assert!(first_ts.contains("export function decodeErrorCode(input: unknown): ErrorCode {"));
    assert!(first_ts.contains("export function decodeErrorBody("));
    assert!(
        first_ts.contains("export function decodeMetaResponse(input: unknown): MetaResponse {")
    );
    assert!(
        first_ts
            .contains("export function decodeProjectSnapshot(input: unknown): ProjectSnapshot {")
    );
    assert!(first_ts.contains(
        "function decodeProjectSnapshotValue(input: unknown, path: string): ProjectSnapshot {"
    ));
    assert!(first_ts.contains(
        "return decodeProjectSnapshotValue(parseJsonInput(input), \"ProjectSnapshot\");"
    ));
    assert!(
        first_ts.contains(
            "return canonicalJson(decodeProjectSnapshotValue(value, \"ProjectSnapshot\"))"
        )
    );
    assert!(first_ts.contains("decodeProjectKindValue(raw3, fieldPath(path, \"kind\"));"));
    assert!(first_ts.contains("decodeAutonomyLevelValue(raw4, fieldPath(path, \"autonomy\"));"));
    assert!(first_ts.contains("result[\"curvedProjectKey\"] = raw9 === undefined || raw9 === null ? null : expectString(raw9, fieldPath(path, \"curvedProjectKey\"));"));
    assert!(!first_ts.contains("return {} as unknown as ProjectSnapshot;"));
    assert!(first_ts.contains("export function decodeSnapshot(input: unknown): Snapshot {"));
    assert!(first_ts.contains("export function decodeEvent(input: unknown): Event {"));
    assert!(first_ts.contains("export function decodeEventRefs(input: unknown): EventRefs {"));
    assert!(first_ts.contains("result[\"projectId\"] = raw0 === undefined || raw0 === null ? null : expectString(raw0, fieldPath(path, \"projectId\"));"));
    assert!(first_ts.contains("if (raw0 !== undefined && raw0 !== null) {"));
    assert!(
        first_ts
            .contains("result[\"hubName\"] = expectString(raw0, fieldPath(path, \"hubName\"));")
    );
    assert!(first_ts.contains("expectArray(raw4, fieldPath(path, \"projects\")).map((item, index) => decodeProjectSnapshotValue(item, indexPath(fieldPath(path, \"projects\"), index)))"));
    assert!(first_ts.contains("export function decodeCommand(input: unknown): Command {"));
    assert!(first_ts.contains(
        "const content = decodeHubNameSetValue(value[\"content\"], fieldPath(path, \"content\"));"
    ));
    assert!(
        first_ts.contains("export function decodeCommandResult(input: unknown): CommandResult {")
    );

    assert!(first_ts.contains("export interface GenericErrorBody {"));
    assert!(first_ts.contains("requestId?: string;"));
    assert!(first_ts.contains("export type ErrorDispatchOutcome ="));
    assert!(
        first_ts.contains("export function dispatchError(input: unknown): ErrorDispatchOutcome {")
    );
    assert!(first_ts.contains(
        "function dispatchErrorObject(object: Record<string, unknown>): ErrorDispatchOutcome {"
    ));
    assert!(first_ts.contains("if (ERROR_CODE_WIRE_VALUES.has(code)) {"));
    assert!(first_ts.contains("error_body_decode_failed"));

    assert!(first_ts.contains("export type EventDispatchOutcome ="));
    assert!(first_ts.contains("eventType: \"hub_name_set\"; event: HubNameSetEvent"));
    assert!(
        first_ts.contains("export function dispatchEvent(input: unknown): EventDispatchOutcome {")
    );
    assert!(first_ts.contains("decodeHubNameSetEventValue(object, \"Event\")"));

    assert!(first_ts.contains(
        "export type ClientFrame = HelloFrame | SubscribeStreamFrame | UnsubscribeStreamFrame;"
    ));
    assert!(
        first_ts
            .contains("export function dispatchClientFrame(input: unknown): ClientFrameOutcome {")
    );
    assert!(first_ts.contains("frame: decodeHelloFrameValue(object, \"ClientFrame\")"));
    assert!(first_ts.contains("unknown_client_frame_kind"));

    assert!(first_ts.contains("export type ServerFrame = ErrorFrame | EventFrame | ResyncRequiredFrame | StreamFrame | WelcomeFrame;"));
    assert!(first_ts.contains("export type ServerFrameOutcome ="));
    assert!(
        first_ts
            .contains("export function dispatchServerFrame(input: unknown): ServerFrameOutcome {")
    );
    assert!(first_ts.contains("dispatchEvent(eventValue)"));
    assert!(first_ts.contains("dispatchError(errorValue)"));
    assert!(first_ts.contains("kind: \"generic_error\", error: errorOutcome.error"));
    assert!(first_ts.contains("frame: decodeWelcomeFrameValue(object, \"ServerFrame\")"));
    assert!(first_ts.contains("unknown_server_frame_kind"));

    assert!(first_ts.contains("export type CommandDispatchOutcome ="));
    assert!(
        first_ts
            .contains("export function dispatchCommand(input: unknown): CommandDispatchOutcome {")
    );
    assert!(first_ts.contains("export type CommandResultDispatchOutcome ="));
    assert!(first_ts.contains(
        "export function dispatchCommandResult(input: unknown): CommandResultDispatchOutcome {"
    ));
    assert!(first_ts.contains("commandResult_decode_failed"));

    assert!(first_swift.contains("public struct ContractWireCodingKey: CodingKey, Sendable {"));
    assert!(first_swift.contains("public enum ContractWire {"));
    assert!(first_swift.contains("public struct MetaResponse: Codable {"));
    assert!(
        first_swift
            .contains("public func decodeMetaResponse(_ data: Data) throws -> MetaResponse {")
    );
    assert!(
        first_swift.contains(
            "public func encodeMetaResponseJSON(_ value: MetaResponse) throws -> String {"
        )
    );
    assert!(
        first_swift.contains("public func decodeErrorCode(_ data: Data) throws -> ErrorCode {")
    );
    assert!(first_swift.contains("public struct EventRefs: Codable {"));
    assert!(
        first_swift
            .contains("try container.encodeNil(forKey: ContractWireCodingKey(\"projectId\"))")
    );
    assert!(first_swift.contains("public func decodeCommand(_ data: Data) throws -> Command {"));

    assert!(first_swift.contains("public struct GenericErrorBody: Codable {"));
    assert!(first_swift.contains("public let requestId: String?"));
    assert!(first_swift.contains("public enum ContractErrorOutcome {"));
    assert!(
        first_swift.contains("public func dispatchError(_ data: Data) -> ContractErrorOutcome {")
    );
    assert!(first_swift.contains(
        "public func dispatchErrorObject(_ object: [String: Any]) -> ContractErrorOutcome {"
    ));
    assert!(first_swift.contains("ErrorCode(rawValue: code) != nil"));

    assert!(first_swift.contains("public enum ContractEventOutcome {"));
    assert!(first_swift.contains("case hubNameSet(HubNameSetEvent)"));
    assert!(first_swift.contains("public var eventType: String? {"));
    assert!(first_swift.contains(
        "public func dispatchEventObject(_ object: [String: Any]) -> ContractEventOutcome {"
    ));
    assert!(first_swift.contains("decode(HubNameSetEvent.self"));

    assert!(first_swift.contains("public enum ContractClientFrameOutcome {"));
    assert!(first_swift.contains("case hello(HelloFrame)"));
    assert!(first_swift.contains("case subscribeStream(SubscribeStreamFrame)"));
    assert!(first_swift.contains("case unsubscribeStream(UnsubscribeStreamFrame)"));
    assert!(
        first_swift.contains(
            "public func dispatchClientFrame(_ data: Data) -> ContractClientFrameOutcome {"
        )
    );
    assert!(
        first_swift.contains(
            "public func dispatchClientFrame(json: String) -> ContractClientFrameOutcome {"
        )
    );

    assert!(first_swift.contains("public enum ContractServerFrameOutcome {"));
    assert!(first_swift.contains("case event(EventFrame, ContractEventOutcome)"));
    assert!(first_swift.contains("case error(ErrorFrame)"));
    assert!(first_swift.contains("case genericError(GenericErrorBody)"));
    assert!(first_swift.contains("case resyncRequired(ResyncRequiredFrame)"));
    assert!(first_swift.contains("case stream(StreamFrame)"));
    assert!(first_swift.contains("case welcome(WelcomeFrame)"));
    assert!(
        first_swift.contains(
            "public func dispatchServerFrame(_ data: Data) -> ContractServerFrameOutcome {"
        )
    );
    assert!(
        first_swift.contains(
            "public func dispatchServerFrame(json: String) -> ContractServerFrameOutcome {"
        )
    );

    assert!(first_swift.contains("public enum ContractCommandOutcome {"));
    assert!(first_swift.contains("case command(Command)"));
    assert!(
        first_swift
            .contains("public func dispatchCommand(_ data: Data) -> ContractCommandOutcome {")
    );
    assert!(
        first_swift
            .contains("public func dispatchCommand(json: String) -> ContractCommandOutcome {")
    );
    assert!(first_swift.contains("public enum ContractCommandResultOutcome {"));
    assert!(first_swift.contains("case result(CommandResult)"));
    assert!(first_swift.contains(
        "public func dispatchCommandResult(_ data: Data) -> ContractCommandResultOutcome {"
    ));
    assert!(first_swift.contains(
        "public func dispatchCommandResult(json: String) -> ContractCommandResultOutcome {"
    ));

    let second = run_xtask(repo.path(), &["gen"]);
    assert!(
        second.status.success(),
        "second xtask gen failed: {}",
        stderr_text(&second)
    );
    assert_eq!(
        fs::read_to_string(&ts_path).expect("read regenerated TypeScript"),
        first_ts,
        "second gen changed TypeScript output"
    );
    assert_eq!(
        fs::read_to_string(&swift_path).expect("read regenerated Swift"),
        first_swift,
        "second gen changed Swift output"
    );

    let check = run_xtask(repo.path(), &["check-gen"]);
    assert!(
        check.status.success(),
        "xtask check-gen failed on deterministic output: {}",
        stderr_text(&check)
    );
}

#[test]
fn type_shapes_and_metadata_drive_runtime_generation() {
    let repo = fixture_repo(TYPE_SHAPES_LIB_RS);
    write_contract_source(repo.path(), "nested/deeper.rs", TYPE_SHAPES_NESTED_RS);
    let src_root = repo.path().join(CONTRACT_SOURCE_DIR);
    fs::write(src_root.join("notes.txt"), "not rust\n").expect("write non-rs source");
    fs::create_dir_all(src_root.join("nested/empty")).expect("create empty nested dir");

    let (ts, swift) = gen_and_read(repo.path());
    let header = format!("{GENERATED_HEADER}\n\n");
    assert!(ts.starts_with(&header), "TS header missing");
    assert!(swift.starts_with(&header), "Swift header missing");

    assert!(ts.contains("const STATUS_KIND_WIRE_VALUES: ReadonlySet<string> = new Set(["));
    assert!(ts.contains("\"ready\""));
    assert!(ts.contains("\"not_ready\""));
    assert!(ts.contains("line\\nquote"));
    assert!(ts.contains("slash\\\\cr"));
    assert!(ts.contains("line\\nquote\\\"slash\\\\cr\\rEnd\""));
    assert!(ts.contains("export function decodeStatusKind(input: unknown): StatusKind {"));
    assert!(ts.contains("export function encodeStatusKind(value: StatusKind): string {"));

    assert!(ts.contains("export function decodeNumberShapes(input: unknown): NumberShapes {"));
    assert!(ts.contains(
        "function decodeNumberShapesValue(input: unknown, path: string): NumberShapes {"
    ));
    assert!(ts.contains(
        "result[\"renamedText\"] = expectString(raw0, fieldPath(path, \"renamedText\"));"
    ));
    assert!(ts.contains("expectString(raw2, fieldPath(path, \"letter\"))"));
    assert!(ts.contains("expectNumber(raw3, fieldPath(path, \"tiny\"))"));
    assert!(ts.contains("expectU53(raw10, fieldPath(path, \"seq\"))"));
    assert!(ts.contains("expectArray(raw13, fieldPath(path, \"list\")).map((item, index) => expectString(item, indexPath(fieldPath(path, \"list\"), index)))"));
    assert!(ts.contains("item === undefined || item === null ? null : expectNumber(item, indexPath(fieldPath(path, \"nested\"), index))"));
    assert!(ts.contains("expectArray(raw15, fieldPath(path, \"buf\"))"));
    assert!(ts.contains("expectArray(raw16, fieldPath(path, \"slice\"))"));
    assert!(ts.contains("expectNull(raw17, fieldPath(path, \"nothing\"))"));
    assert!(ts.contains("result[\"maybe\"] = raw18 === undefined || raw18 === null ? null : expectString(raw18, fieldPath(path, \"maybe\"));"));
    assert!(ts.contains("if (raw19 !== undefined && raw19 !== null) {"));
    assert!(ts.contains(
        "result[\"maybeSkipped\"] = expectString(raw19, fieldPath(path, \"maybeSkipped\"));"
    ));
    assert!(
        ts.contains("result[\"kind\"] = decodeStatusKindValue(raw20, fieldPath(path, \"kind\"));")
    );
    assert!(
        ts.contains("result[\"shape\"] = decodeShapeValue(raw21, fieldPath(path, \"shape\"));")
    );
    assert!(ts.contains("expectArray(raw22, fieldPath(path, \"names\"))"));
    assert!(ts.contains("result[\"maybeId\"] = (raw23 === undefined || raw23 === null ? null : expectString(raw23, fieldPath(path, \"maybeId\")));"));
    assert!(ts.contains("result[\"class\"] = expectString(raw24, fieldPath(path, \"class\"));"));

    assert!(ts.contains("export function decodeNames(input: unknown): Names {"));
    assert!(ts.contains("return expectArray(value, \"Names\").map((item, index) => expectString(item, indexPath(\"Names\", index)));"));
    assert!(ts.contains("export function decodeMaybeId(input: unknown): MaybeId {"));
    assert!(ts.contains(
        "return (value === undefined || value === null ? null : expectString(value, \"MaybeId\"));"
    ));
    assert!(ts.contains("export function encodeNames(value: Names): string {"));
    assert!(ts.contains("export function encodeMaybeId(value: MaybeId): string {"));

    assert!(ts.contains("export function decodeShape(input: unknown): Shape {"));
    assert!(ts.contains("const tag = expectString(value[\"type\"], fieldPath(path, \"type\"));"));
    assert!(ts.contains("return { \"type\": \"empty\" } as unknown as Shape;"));
    assert!(ts.contains(
        "const content = expectNumber(value[\"content\"], fieldPath(path, \"content\"));"
    ));
    assert!(ts.contains(
        "const contentValue = expectRecord(value[\"content\"], fieldPath(path, \"content\"));"
    ));
    assert!(ts.contains("content[\"displayName\"] = expectString(raw0, fieldPath(fieldPath(path, \"content\"), \"displayName\"));"));
    assert!(ts.contains("content[\"note\"] = raw1 === undefined || raw1 === null ? null : expectString(raw1, fieldPath(fieldPath(path, \"content\"), \"note\"));"));
    assert!(ts.contains("content[\"tags\"] = expectArray(raw3, fieldPath(fieldPath(path, \"content\"), \"tags\")).map((item, index) => expectString(item, indexPath(fieldPath(fieldPath(path, \"content\"), \"tags\"), index)));"));
    assert!(ts.contains("unknown Shape tag"));

    assert!(ts.contains("export interface GenericErrorBody {"));
    assert!(ts.contains("requestId?: string;"));
    assert!(ts.contains("extraMaybe: number | null;"));
    assert!(ts.contains("extraSkipped?: string[];"));
    assert!(ts.contains("extraUnit: null;"));
    assert!(ts.contains("extraShape: Shape;"));
    assert!(ts.contains("extraEnum: StatusKind;"));
    assert!(
        ts.contains(
            "expectBoolean(object[\"extraBool\"], fieldPath(\"ErrorBody\", \"extraBool\"))"
        )
    );

    assert!(ts.contains("export function decodeOneLine(input: unknown): OneLine {"));
    assert!(ts.contains("export function decodePrivateStruct(input: unknown): PrivateStruct {"));
    assert!(ts.contains("result[\"note\"] = expectString(raw1, fieldPath(path, \"note\"));"));
    assert!(ts.contains("export function decodePrivateFields(input: unknown): PrivateFields {"));

    assert!(swift.contains("public struct NumberShapes: Codable {"));
    assert!(
        swift.contains(
            "try container.encode(self.`class`, forKey: ContractWireCodingKey(\"class\"))"
        )
    );
    assert!(swift.contains("if let value = self.maybe {"));
    assert!(swift.contains("try container.encodeNil(forKey: ContractWireCodingKey(\"maybe\"))"));
    assert!(swift.contains("try container.encodeIfPresent(self.maybeSkipped, forKey: ContractWireCodingKey(\"maybeSkipped\"))"));

    assert!(swift.contains("public struct GenericErrorBody: Codable {"));
    assert!(swift.contains("public let requestId: String?"));
    assert!(swift.contains("public let extraI8: Int"));
    assert!(swift.contains("public let extraI54: Int64"));
    assert!(swift.contains("public let extraU53: UInt64"));
    assert!(swift.contains("public let extraF32: Double"));
    assert!(swift.contains("public let extraVec: [String?]"));
    assert!(swift.contains("public let extraArray: [Int]"));
    assert!(swift.contains("public let extraUnit: Void"));
    assert!(swift.contains("public let extraMaybe: Int?"));
    assert!(swift.contains("public func decodeOneLine(_ data: Data) throws -> OneLine {"));
    assert!(
        swift.contains("public func decodePrivateStruct(_ data: Data) throws -> PrivateStruct {")
    );
    assert!(
        swift.contains("public func decodePrivateFields(_ data: Data) throws -> PrivateFields {")
    );

    let check = run_xtask(repo.path(), &["check-gen"]);
    assert!(
        check.status.success(),
        "xtask check-gen failed on type-shape output: {}",
        stderr_text(&check)
    );
}

#[test]
fn unit_variant_tagged_enums_generate_wire_objects_and_reject_unknown_tags() {
    let repo = fixture_repo(UNIT_TAGGED_ENUM_SOURCE);
    let (ts, swift) = gen_and_read(repo.path());

    assert!(!ts.contains("__TypeshareUnitTaggedEnumMarker"));
    assert!(!swift.contains("__TypeshareUnitTaggedEnumMarker"));

    assert!(ts.contains("export type UnitTaggedEffect ="));
    assert!(ts.contains("| { type: \"first\", content?: undefined }"));
    assert!(ts.contains("| { type: \"second\", content?: undefined }"));
    assert!(ts.contains("return { \"type\": \"first\" } as unknown as UnitTaggedEffect;"));
    assert!(ts.contains("return { \"type\": \"second\" } as unknown as UnitTaggedEffect;"));
    assert!(ts.contains("throw new ContractDecodeError(`${path}: unknown UnitTaggedEffect tag"));
    assert!(ts.contains(
        "result[\"effect\"] = decodeUnitTaggedEffectValue(raw0, fieldPath(path, \"effect\"));"
    ));

    assert!(swift.contains("public enum UnitTaggedEffect: Codable {"));
    assert!(swift.contains("\tcase first\n"));
    assert!(swift.contains("\tcase second\n"));
    assert!(swift.contains("try container.encode(CodingKeys.first, forKey: .type)"));
    assert!(swift.contains("try container.encode(CodingKeys.second, forKey: .type)"));
    assert!(swift.contains("throw DecodingError.typeMismatch(UnitTaggedEffect.self"));

    let check = run_xtask(repo.path(), &["check-gen"]);
    assert!(
        check.status.success(),
        "xtask check-gen failed on unit-tagged enum output: {}",
        stderr_text(&check)
    );
}

#[test]
fn swift_keyword_named_algebraic_enum_cases_are_escaped_in_codable_body() {
    let repo = fixture_repo(KEYWORD_NAMED_ALGEBRAIC_ENUM_SOURCE);
    let (_ts, swift) = gen_and_read(repo.path());

    assert!(swift.contains("public enum KeywordEnvelope: Codable {"));
    assert!(swift.contains("\tcase `init`(KeywordInit)"));
    assert!(swift.contains("\tcase `default`\n"));
    assert!(swift.contains("\t\t\tcase .`init`:"));
    assert!(swift.contains("self = .`init`(content)"));
    assert!(swift.contains("\t\tcase .`init`(let content):"));
    assert!(swift.contains("try container.encode(CodingKeys.`init`, forKey: .type)"));
    assert!(swift.contains("\t\t\tcase .`default`:"));
    assert!(swift.contains("self = .`default`\n"));
    assert!(swift.contains("try container.encode(CodingKeys.`default`, forKey: .type)"));
    assert!(!swift.contains("case .init"));
    assert!(!swift.contains("CodingKeys.init"));
    assert!(!swift.contains("case .default"));
    assert!(!swift.contains("CodingKeys.default"));
}

#[test]
fn frame_and_event_derivation_handle_edge_cases() {
    let repo = fixture_repo(FRAME_EDGE_SOURCE);
    let (ts, swift) = gen_and_read(repo.path());

    assert!(ts.contains("export type ClientFrame = HelloFrame;"));
    assert!(
        ts.contains("export function dispatchClientFrame(input: unknown): ClientFrameOutcome {")
    );
    assert!(ts.contains("case \"hello\":"));
    assert!(ts.contains("frame: decodeHelloFrameValue(object, \"ClientFrame\")"));
    assert!(!ts.contains("frame: decodeMissingFrameValue(object, \"ClientFrame\")"));
    assert!(!ts.contains("frame: decodeOtherFrameValue(object, \"ClientFrame\")"));
    assert!(!ts.contains("frame: decodeLooseValue(object, \"ClientFrame\")"));

    assert!(
        ts.contains("export type ServerFrame = ErrorFrame | EventFrame | ResyncRequiredFrame;")
    );
    assert!(ts.contains("| { kind: \"event\"; frame: EventFrame }"));
    assert!(ts.contains(
        "return { kind: \"event\", frame: decodeEventFrameValue(object, \"ServerFrame\") }"
    ));
    assert!(ts.contains(
        "return { kind: \"error\", frame: decodeErrorFrameValue(object, \"ServerFrame\") }"
    ));
    assert!(!ts.contains("eventOutcome"));
    assert!(!ts.contains("generic_error"));
    assert!(!ts.contains("export type ErrorDispatchOutcome"));
    assert!(!ts.contains("export interface GenericErrorBody"));

    assert!(ts.contains("const eventTypeValue = object[\"eventType\"];"));
    assert!(ts.contains("case \"alpha\":"));
    assert!(ts.contains("decodeAlphaEventValue(object, \"Event\")"));
    assert!(ts.contains("case \"beta\":"));
    assert!(ts.contains("decodeBetaEventValue(object, \"Event\")"));
    assert!(ts.contains("eventType: \"alpha\"; event: AlphaEvent"));
    assert!(ts.contains("eventType: \"beta\"; event: BetaEvent"));
    assert!(!ts.contains("event: NoTypeEvent"));
    assert!(!ts.contains("event: PlainStruct"));

    assert!(swift.contains("public enum ContractClientFrameOutcome {"));
    assert!(swift.contains("case hello(HelloFrame)"));
    assert!(!swift.contains("case missing("));
    assert!(swift.contains("public enum ContractServerFrameOutcome {"));
    assert!(swift.contains("case event(EventFrame)"));
    assert!(swift.contains("case error(ErrorFrame)"));
    assert!(swift.contains("case resyncRequired(ResyncRequiredFrame)"));
    assert!(!swift.contains("genericError"));
    assert!(!swift.contains("ContractErrorOutcome"));
    assert!(swift.contains("case alpha(AlphaEvent)"));
    assert!(swift.contains("case beta(BetaEvent)"));
    assert!(swift.contains("guard let eventType = object[\"eventType\"] as? String else {"));
}

#[test]
fn event_dispatch_defaults_to_type_field_without_event_struct() {
    let repo = fixture_repo(FALLBACK_EVENT_SOURCE);
    let (ts, swift) = gen_and_read(repo.path());

    assert!(ts.contains("export type EventDispatchOutcome ="));
    assert!(ts.contains("eventType: \"ping\"; event: PingEvent"));
    assert!(ts.contains("const eventTypeValue = object[\"type\"];"));
    assert!(ts.contains("case \"ping\":"));
    assert!(ts.contains("decodePingEventValue(object, \"Event\")"));
    assert!(!ts.contains("export function dispatchClientFrame("));
    assert!(!ts.contains("export function dispatchServerFrame("));
    assert!(!ts.contains("export function dispatchCommand("));
    assert!(!ts.contains("export function dispatchCommandResult("));

    assert!(swift.contains("public enum ContractEventOutcome {"));
    assert!(swift.contains("case ping(PingEvent)"));
    assert!(swift.contains("guard let eventType = object[\"type\"] as? String else {"));
    assert!(!swift.contains("public func dispatchClientFrame("));
    assert!(!swift.contains("public func dispatchServerFrame("));
    assert!(!swift.contains("public func dispatchCommand("));
    assert!(!swift.contains("public func dispatchCommandResult("));
}

#[test]
fn error_field_detection_requires_every_error_body_field() {
    let cases: [(&str, &str); 4] = [
        (
            "missing_message",
            r##"#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Bad,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: ErrorCode,
}
"##,
        ),
        (
            "missing_retryable",
            r##"#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Bad,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}
"##,
        ),
        (
            "missing_request_id",
            r##"#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Bad,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
}

#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ServerFrameKind {
    Error,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorFrame {
    pub kind: ServerFrameKind,
    pub error: ErrorBody,
}
"##,
        ),
        (
            "missing_code_and_error_code",
            r##"#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub message: String,
    pub retryable: bool,
    pub request_id: Option<String>,
}

#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ServerFrameKind {
    Error,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct ErrorFrame {
    pub kind: ServerFrameKind,
    pub error: ErrorBody,
}
"##,
        ),
    ];

    for (name, source) in cases {
        let repo = fixture_repo(source);
        let (ts, swift) = gen_and_read(repo.path());

        assert!(
            !ts.contains("export interface GenericErrorBody"),
            "{name}: unexpected generic error interface"
        );
        assert!(
            !ts.contains("export type ErrorDispatchOutcome"),
            "{name}: unexpected error dispatch"
        );
        assert!(
            !swift.contains("public struct GenericErrorBody"),
            "{name}: unexpected Swift generic error struct"
        );
        assert!(
            !swift.contains("public enum ContractErrorOutcome"),
            "{name}: unexpected Swift error outcome"
        );

        if name == "missing_request_id" || name == "missing_code_and_error_code" {
            assert!(
                ts.contains("export type ServerFrame = ErrorFrame;"),
                "{name}: server frame missing"
            );
            assert!(
                ts.contains("return { kind: \"error\", frame: decodeErrorFrameValue(object, \"ServerFrame\") }"),
                "{name}: error frame did not fall back to direct decode"
            );
            assert!(
                !ts.contains("generic_error"),
                "{name}: generic error outcome should be absent"
            );
            assert!(
                swift.contains("case error(ErrorFrame)"),
                "{name}: Swift error frame missing"
            );
            assert!(
                !swift.contains("genericError"),
                "{name}: Swift generic error case should be absent"
            );
        }
    }
}

#[test]
fn missing_empty_and_malformed_contract_sources_are_reported() {
    let repo = tempfile::tempdir().expect("create tempdir");
    let output = run_xtask(repo.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("contract source directory not found:"),
        "missing source directory error missing:\n{stderr}"
    );
    assert!(
        stderr.contains(CONTRACT_SOURCE_DIR),
        "missing source directory error did not name the source directory:\n{stderr}"
    );

    let src = repo.path().join(CONTRACT_SOURCE_DIR);
    fs::create_dir_all(src.join("nested/empty")).expect("create empty source tree");
    fs::write(src.join("notes.txt"), "not rust\n").expect("write non-rs file");
    let output = run_xtask(repo.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("no #[typeshare] types found under"),
        "empty source error missing:\n{stderr}"
    );

    fs::write(
        src.join("lib.rs"),
        "pub struct Unannotated {\n    pub value: String,\n}\n",
    )
    .expect("write unannotated source");
    let output = run_xtask(repo.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("no #[typeshare] types found under"),
        "unannotated source error missing:\n{stderr}"
    );

    fs::write(src.join("lib.rs"), [0xff_u8, 0xfe, 0x00]).expect("write invalid utf8 source");
    let output = run_xtask(repo.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("filesystem error at") && stderr.contains("lib.rs"),
        "non-UTF-8 source error missing:\n{stderr}"
    );

    fs::write(
        src.join("lib.rs"),
        "#[typeshare]\npub struct Broken {\n    pub value: String\n",
    )
    .expect("write syntactically invalid source");
    let output = run_xtask(repo.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("failed to parse") && stderr.contains("lib.rs"),
        "syntax error report missing:\n{stderr}"
    );

    fs::write(
        src.join("lib.rs"),
        r##"#[typeshare]
pub struct Unsupported {
    pub count: u64,
}

#[typeshare]
pub struct Flattened {
    #[serde(flatten)]
    pub nested: String,
}
"##,
    )
    .expect("write typeshare diagnostic source");
    let output = run_xtask(repo.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("failed to parse") && stderr.contains("lib.rs"),
        "parser diagnostic report missing:\n{stderr}"
    );
    assert!(!repo.path().join(CONTRACT_TS_OUTPUT).exists());
    assert!(!repo.path().join(CONTRACT_SWIFT_OUTPUT).exists());
}

#[test]
fn unsupported_contract_shapes_report_generation_errors() {
    let cases: [(&str, &str, &[&str]); 4] = [
        (
            "map",
            r##"use std::collections::HashMap;

#[typeshare]
pub struct MapHolder {
    pub lookup: HashMap<String, String>,
}
"##,
            &[
                "failed to generate TypeScript output",
                "non-string map fields",
            ],
        ),
        (
            "unknown_type",
            r##"#[typeshare]
pub struct UnknownHolder {
    pub ghost: MissingType,
}
"##,
            &[
                "failed to generate TypeScript output",
                "unknown contract type",
                "MissingType",
            ],
        ),
        (
            "generic_type",
            r##"#[typeshare]
pub struct GenericHolder {
    pub wrapped: Wrapper<String>,
}
"##,
            &[
                "failed to generate TypeScript output",
                "generic contract type",
                "Wrapper",
            ],
        ),
        (
            "swift_date_time",
            r##"#[typeshare]
pub struct TimeHolder {
    pub when: OffsetDateTime,
}
"##,
            &["failed to generate Swift output"],
        ),
    ];

    for (name, source, expected) in cases {
        let repo = fixture_repo(source);
        let output = run_xtask(repo.path(), &["gen"]);
        let stderr = assert_xtask_failure(&output);
        for needle in expected {
            assert!(
                stderr.contains(needle),
                "{name}: expected {needle:?} in stderr:\n{stderr}"
            );
        }
        assert!(!repo.path().join(CONTRACT_TS_OUTPUT).exists());
        assert!(!repo.path().join(CONTRACT_SWIFT_OUTPUT).exists());
    }
}

#[test]
fn generation_and_check_gen_filesystem_errors_are_reported() {
    let parent_blocked = fixture_repo(MINIMAL_SOURCE);
    fs::write(parent_blocked.path().join("desktop"), "blocked").expect("block output parent");
    let output = run_xtask(parent_blocked.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("filesystem error at") && stderr.contains("desktop"),
        "create_dir_all error missing:\n{stderr}"
    );

    let write_blocked = fixture_repo(MINIMAL_SOURCE);
    let ts_output_path = write_blocked.path().join(CONTRACT_TS_OUTPUT);
    fs::create_dir_all(&ts_output_path).expect("create directory at generated file path");
    let output = run_xtask(write_blocked.path(), &["gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("filesystem error at") && stderr.contains(CONTRACT_TS_OUTPUT),
        "write error missing:\n{stderr}"
    );
    assert!(!write_blocked.path().join(CONTRACT_SWIFT_OUTPUT).exists());

    let read_blocked = fixture_repo(MINIMAL_SOURCE);
    let (_, _) = gen_and_read(read_blocked.path());
    let ts_path = read_blocked.path().join(CONTRACT_TS_OUTPUT);
    fs::remove_file(&ts_path).expect("remove generated TypeScript");
    fs::create_dir(&ts_path).expect("replace generated TypeScript with directory");
    let output = run_xtask(read_blocked.path(), &["check-gen"]);
    let stderr = assert_xtask_failure(&output);
    assert!(
        stderr.contains("filesystem error at") && stderr.contains(CONTRACT_TS_OUTPUT),
        "check-gen read error missing:\n{stderr}"
    );
}

struct StaticGenerator {
    files: Vec<GeneratedFile>,
}

impl Generator for StaticGenerator {
    fn generate(&self, _repo_root: &Path) -> Result<Vec<GeneratedFile>, Error> {
        Ok(self.files.clone())
    }
}

struct ErrorGenerator;

impl Generator for ErrorGenerator {
    fn generate(&self, _repo_root: &Path) -> Result<Vec<GeneratedFile>, Error> {
        Err(Error::Generate {
            language: "Test",
            source: io::Error::other("boom"),
        })
    }
}

#[test]
fn registry_reports_duplicate_outputs_and_error_variants_expose_sources() {
    let repo = tempfile::tempdir().expect("create tempdir");
    let duplicate = PathBuf::from("out/duplicate.txt");
    let mut registry = GeneratorRegistry::new();
    registry.register(Box::new(StaticGenerator {
        files: vec![GeneratedFile {
            path: duplicate.clone(),
            contents: b"first".to_vec(),
        }],
    }));
    registry.register(Box::new(StaticGenerator {
        files: vec![GeneratedFile {
            path: duplicate.clone(),
            contents: b"second".to_vec(),
        }],
    }));

    let err = registry
        .generate_all(repo.path())
        .expect_err("duplicate output should fail");
    assert!(matches!(&err, Error::DuplicateOutput { path } if path == &duplicate));
    assert_eq!(
        err.to_string(),
        format!("multiple generators produce {}", duplicate.display())
    );
    assert!(StdError::source(&err).is_none());
    assert!(
        !repo.path().join(&duplicate).exists(),
        "generate_all must not write generated files"
    );

    let mut failing = GeneratorRegistry::new();
    failing.register(Box::new(ErrorGenerator));
    let err = run_gen(repo.path(), &failing).expect_err("generator error should propagate");
    assert_eq!(err.to_string(), "failed to generate Test output: boom");
    assert!(StdError::source(&err).is_some());

    let io_error = || io::Error::other("io");
    let errors = [
        (
            Error::Io {
                path: PathBuf::from("a"),
                source: io_error(),
            },
            true,
        ),
        (
            Error::MissingSourceDirectory {
                path: PathBuf::from("b"),
            },
            false,
        ),
        (
            Error::EmptyContractSource {
                path: PathBuf::from("c"),
            },
            false,
        ),
        (
            Error::Parse {
                path: PathBuf::from("d"),
                message: "bad".to_string(),
            },
            false,
        ),
        (
            Error::Generate {
                language: "Swift",
                source: io_error(),
            },
            true,
        ),
        (
            Error::DuplicateOutput {
                path: PathBuf::from("e"),
            },
            false,
        ),
    ];
    for (err, has_source) in errors {
        assert_eq!(
            StdError::source(&err).is_some(),
            has_source,
            "source mismatch for {err}"
        );
        assert!(!err.to_string().is_empty());
    }
}

#[test]
fn real_bridge_source_generates_deterministic_pins() {
    let repo = fixture_repo(MINIMAL_SOURCE);
    let source = workspace_root().join(BRIDGE_SOURCE);
    let bridge_path = repo.path().join(BRIDGE_SOURCE);
    fs::copy(&source, &bridge_path).expect("copy real bridge source");
    let bridge_bytes = fs::read(&bridge_path).expect("read real bridge source");

    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(&bridge_bytes);
    let mut expected_hash = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut expected_hash, "{byte:02x}").expect("format hash");
    }

    let output = run_xtask(repo.path(), &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen failed on real bridge source: {}",
        stderr_text(&output)
    );
    let paths = [
        BRIDGE_CORE_OUTPUT,
        BRIDGE_TS_OUTPUT,
        BRIDGE_SWIFT_OUTPUT,
        BRIDGE_CONSTANTS_TS_OUTPUT,
    ];
    let first: Vec<Vec<u8>> = paths
        .iter()
        .map(|path| fs::read(repo.path().join(path)).expect("read generated bridge output"))
        .collect();
    let core = String::from_utf8(first[0].clone()).expect("utf8 core pin");
    let ts = String::from_utf8(first[1].clone()).expect("utf8 TS pin");
    let swift = String::from_utf8(first[2].clone()).expect("utf8 Swift pin");
    let constants = String::from_utf8(first[3].clone()).expect("utf8 bridge constants");
    assert!(core.contains(&format!(
        "pub const FRAME_BRIDGE_SHA256: &str =\n    \"{expected_hash}\";"
    )));
    assert!(ts.contains(&format!(
        "export const FRAME_BRIDGE_SHA256: string = \"{expected_hash}\";"
    )));
    assert!(swift.contains(&format!(
        "public static let frameBridgeSha256 = \"{expected_hash}\""
    )));
    assert!(constants.contains("export const BRIDGE_PROTOCOL_VERSION: string = \"1.0.0\";"));
    assert!(constants.contains("export const BRIDGE_VALUE_MAX_BYTES: number = 4096;"));
    assert!(constants.contains("export const BRIDGE_MAX_ACTION_IDS: number = 4;"));
    assert!(constants.contains("export const BRIDGE_REQUEST_ID_MAX_BYTES: number = 128;"));
    assert!(constants.contains("export const BRIDGE_COLLECT_TIMEOUT_MS: number = 2000;"));
    assert!(constants.contains("export const BRIDGE_QUESTIONS_MAX: number = 64;"));
    assert!(constants.contains("export const BRIDGE_PENDING_READS_MAX: number = 16;"));
    assert!(constants.contains("export const BRIDGE_EXPAND_STATE_MAX_BYTES: number = 4096;"));
    assert!(constants.contains("export const BRIDGE_MAX_DECLARED_READS: number = 64;"));
    assert!(constants.contains("export const BRIDGE_MAX_EXPAND_PARTS: number = 64;"));
    assert!(constants.contains("export const BRIDGE_MAX_OPENER_ARTIFACTS: number = 64;"));
    assert!(constants.contains("export const BRIDGE_MAX_OPENER_LINKS: number = 64;"));
    assert!(constants.contains("export const BRIDGE_FIND_WORDS_MAX: number = 256;"));
    assert!(constants.contains("export const BRIDGE_FIND_WORD_MAX_BYTES: number = 128;"));
    assert!(constants.contains("export const BRIDGE_FIND_MARKS_MAX: number = 256;"));
    assert!(constants.contains("export const BRIDGE_FIND_PAGE_INDEX_MAX: number = 10000;"));
    assert!(constants.contains("export const BRIDGE_FIND_OFFSET_MAX: number = 1000000;"));
    assert!(constants.contains("export const BRIDGE_FIND_COUNT_MAX: number = 10000;"));
    assert!(constants.contains("export const BRIDGE_KEY_MAX_BYTES: number = 64;"));

    let second = run_xtask(repo.path(), &["gen"]);
    assert!(
        second.status.success(),
        "second xtask gen failed: {}",
        stderr_text(&second)
    );
    for (path, expected) in paths.iter().zip(&first) {
        assert_eq!(
            &fs::read(repo.path().join(path)).expect("read regenerated bridge output"),
            expected,
            "{path} changed between generations"
        );
    }
    let check = run_xtask(repo.path(), &["check-gen"]);
    assert!(
        check.status.success(),
        "xtask check-gen failed on deterministic bridge outputs: {}",
        stderr_text(&check)
    );
}
