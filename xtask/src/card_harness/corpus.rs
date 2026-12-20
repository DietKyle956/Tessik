//! Sandboxed frame containment corpus fixtures.
//!
//! The manifest and body files live under `contract/fixtures/containment` and
//! are shared with Desktop and Neural Lace tests. Loading resolves that
//! directory from the crate root at runtime rather than duplicating fixture
//! data in Rust.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};
use tessik_contract::{
    BRIDGE_COLLECT_TIMEOUT_MS, BRIDGE_DOCUMENT_ID_MAX_BYTES, BRIDGE_DRAFT_MAX_CHARS,
    BRIDGE_KEY_MAX_BYTES, BRIDGE_RESIZE_HEIGHT_MAX, BRIDGE_WATCHDOG_MAX_MISSED,
    BRIDGE_WATCHDOG_PING_INTERVAL_MS, CARD_BRIDGE_VALUE_MAX_BYTES, CARD_EXPAND_STATE_MAX_BYTES,
};

const MANIFEST_FILE: &str = "manifest.json";
const SUPPORTED_VERSION: u32 = 1;
const KNOWN_KINDS: &[&str] = &["scripted", "data-only"];
const KNOWN_EXPECTATIONS: &[&str] = &["mount-ok", "mount-reject"];
const KNOWN_REJECT_REASONS: &[&str] = &[
    "external_body_reference",
    "body_media_not_allowed",
    "body_has_scripts",
];

/// Loaded containment corpus manifest and its fixture bodies.
#[derive(Debug, Clone, PartialEq)]
pub struct CorpusManifest {
    /// Manifest schema version.
    pub version: u32,
    /// Every fixture with its body loaded from the shared corpus directory.
    pub fixtures: Vec<CorpusFixture>,
    /// Host orchestration scenario configurations consumed by the corpus page.
    pub scenarios: Vec<CorpusScenario>,
}

/// One fixture from the shared containment corpus.
#[derive(Debug, Clone, PartialEq)]
pub struct CorpusFixture {
    /// Stable fixture identifier used by mounts and reports.
    pub id: String,
    /// Bridge document identifier assembled into the frame document.
    pub document_id: String,
    /// Either `scripted` or `data-only`.
    pub kind: String,
    /// Exact body source loaded from the shared fixtures directory.
    pub body: String,
    /// Either `mount-ok` or `mount-reject`.
    pub expect: String,
    /// Expected typed refusal reason for statically rejected fixtures.
    pub reject_reason: Option<String>,
    /// Manifest-relative path of the body file.
    pub body_file: String,
    /// Scenario ids that consume this fixture.
    pub scenarios: Vec<String>,
    /// Optional declared bridge surface for host orchestration.
    pub surface: Option<Value>,
    /// Optional initial named answers for host orchestration.
    pub answers: Option<Value>,
    /// Optional initial named draft values for host orchestration.
    pub draft: Option<Value>,
    /// Optional initial host find query for isolation checks.
    pub find_query: Option<String>,
    /// Optional host orchestration options.
    pub options: Option<Value>,
}

impl CorpusFixture {
    /// Returns whether the fixture is a scripted frame document.
    pub fn is_scripted(&self) -> bool {
        self.kind == "scripted"
    }

    /// Returns whether the fixture is a data-only frame document.
    pub fn is_data_only(&self) -> bool {
        self.kind == "data-only"
    }

    /// Returns whether the fixture is expected to mount.
    pub fn is_mount_ok(&self) -> bool {
        self.expect == "mount-ok"
    }
}

/// One host orchestration scenario from the manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct CorpusScenario {
    /// Stable scenario identifier reported by the corpus page.
    pub id: String,
    /// Scenario handler kind.
    pub kind: String,
    /// Fixture ids the scenario consumes.
    pub fixtures: Vec<String>,
    /// Original scenario JSON object embedded in the host config.
    pub config: Value,
}

/// Failure loading or serializing the containment corpus manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorpusError {
    /// Reading `manifest.json` failed.
    ManifestRead {
        /// Manifest path that failed.
        path: String,
        /// Underlying read error message.
        message: String,
    },
    /// The manifest JSON was malformed or had wrong field types.
    ManifestParse(String),
    /// The manifest parsed but violated corpus structure or trust rules.
    ManifestInvalid(String),
    /// Reading one fixture body file failed.
    BodyRead {
        /// Fixture whose body could not be loaded.
        fixture_id: String,
        /// Body path that failed.
        path: String,
        /// Underlying read error message.
        message: String,
    },
    /// Serializing the host config JSON failed.
    ConfigSerialize(String),
}

impl fmt::Display for CorpusError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ManifestRead { path, message } => {
                write!(
                    formatter,
                    "failed to read containment manifest at {path}: {message}"
                )
            }
            Self::ManifestParse(message) => {
                write!(formatter, "failed to parse containment manifest: {message}")
            }
            Self::ManifestInvalid(message) => {
                write!(formatter, "containment manifest is invalid: {message}")
            }
            Self::BodyRead {
                fixture_id,
                path,
                message,
            } => write!(
                formatter,
                "failed to read containment body for fixture `{fixture_id}` at {path}: {message}"
            ),
            Self::ConfigSerialize(message) => {
                write!(
                    formatter,
                    "failed to serialize containment host config: {message}"
                )
            }
        }
    }
}

impl std::error::Error for CorpusError {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    version: u32,
    fixtures: Vec<RawFixture>,
    scenarios: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawFixture {
    id: String,
    document_id: String,
    kind: String,
    body_file: String,
    expect: String,
    #[serde(default)]
    reject_reason: Option<String>,
    #[serde(default)]
    scenarios: Vec<String>,
    #[serde(default)]
    surface: Option<Value>,
    #[serde(default)]
    answers: Option<Value>,
    #[serde(default)]
    draft: Option<Value>,
    #[serde(default)]
    find_query: Option<String>,
    #[serde(default)]
    options: Option<Value>,
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("contract")
        .join("fixtures")
        .join("containment")
}

impl CorpusManifest {
    /// Load and validate the shared containment corpus from the repository.
    pub fn load() -> Result<Self, CorpusError> {
        Self::load_from(&fixtures_root())
    }

    /// Load and validate a containment corpus from an explicit directory.
    pub fn load_from(dir: &Path) -> Result<Self, CorpusError> {
        let manifest_path = dir.join(MANIFEST_FILE);
        let text =
            fs::read_to_string(&manifest_path).map_err(|error| CorpusError::ManifestRead {
                path: manifest_path.display().to_string(),
                message: error.to_string(),
            })?;
        let raw: RawManifest = serde_json::from_str(&text)
            .map_err(|error| CorpusError::ManifestParse(error.to_string()))?;
        if raw.version != SUPPORTED_VERSION {
            return Err(CorpusError::ManifestInvalid(format!(
                "unsupported manifest version {}",
                raw.version
            )));
        }

        let scenarios = parse_scenarios(raw.scenarios)?;
        let scenario_ids: BTreeSet<String> = scenarios
            .iter()
            .map(|scenario| scenario.id.clone())
            .collect();
        let scenario_fixtures: BTreeMap<String, BTreeSet<String>> = scenarios
            .iter()
            .map(|scenario| {
                (
                    scenario.id.clone(),
                    scenario.fixtures.iter().cloned().collect(),
                )
            })
            .collect();

        let mut fixtures = Vec::with_capacity(raw.fixtures.len());
        let mut fixture_ids = BTreeSet::new();
        let mut fixture_scenarios = BTreeMap::new();
        for raw_fixture in raw.fixtures {
            let id = raw_fixture.id;
            if id.is_empty() {
                return Err(CorpusError::ManifestInvalid(
                    "fixture id must not be empty".to_string(),
                ));
            }
            if !fixture_ids.insert(id.clone()) {
                return Err(CorpusError::ManifestInvalid(format!(
                    "duplicate fixture id `{id}`"
                )));
            }
            validate_document_id(&id, &raw_fixture.document_id)?;
            if !KNOWN_KINDS.contains(&raw_fixture.kind.as_str()) {
                return Err(CorpusError::ManifestInvalid(format!(
                    "fixture `{id}` has unknown kind `{}`",
                    raw_fixture.kind
                )));
            }
            if !KNOWN_EXPECTATIONS.contains(&raw_fixture.expect.as_str()) {
                return Err(CorpusError::ManifestInvalid(format!(
                    "fixture `{id}` has unknown expect `{}`",
                    raw_fixture.expect
                )));
            }
            if let Some(reason) = raw_fixture.reject_reason.as_deref() {
                if !KNOWN_REJECT_REASONS.contains(&reason) {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "fixture `{id}` has unknown rejectReason `{reason}`"
                    )));
                }
                if raw_fixture.expect == "mount-ok" {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "fixture `{id}` declares a rejectReason while expecting mount-ok"
                    )));
                }
            }
            validate_relative_body_path(&id, &raw_fixture.body_file)?;
            if raw_fixture.scenarios.is_empty() {
                return Err(CorpusError::ManifestInvalid(format!(
                    "fixture `{id}` must reference at least one scenario"
                )));
            }
            let mut seen_scenarios = BTreeSet::new();
            for scenario_id in &raw_fixture.scenarios {
                if !seen_scenarios.insert(scenario_id.clone()) {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "fixture `{id}` repeats scenario `{scenario_id}`"
                    )));
                }
                if !scenario_ids.contains(scenario_id) {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "fixture `{id}` references unknown scenario `{scenario_id}`"
                    )));
                }
                let listed = scenario_fixtures
                    .get(scenario_id)
                    .is_some_and(|fixtures| fixtures.contains(&id));
                if !listed {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "scenario `{scenario_id}` does not list fixture `{id}`"
                    )));
                }
            }
            let body_path = dir.join(&raw_fixture.body_file);
            let body = fs::read_to_string(&body_path).map_err(|error| CorpusError::BodyRead {
                fixture_id: id.clone(),
                path: body_path.display().to_string(),
                message: error.to_string(),
            })?;
            fixture_scenarios.insert(id.clone(), seen_scenarios);
            fixtures.push(CorpusFixture {
                id,
                document_id: raw_fixture.document_id,
                kind: raw_fixture.kind,
                body,
                expect: raw_fixture.expect,
                reject_reason: raw_fixture.reject_reason,
                body_file: raw_fixture.body_file,
                scenarios: raw_fixture.scenarios,
                surface: raw_fixture.surface,
                answers: raw_fixture.answers,
                draft: raw_fixture.draft,
                find_query: raw_fixture.find_query,
                options: raw_fixture.options,
            });
        }

        for scenario in &scenarios {
            if scenario.fixtures.is_empty() {
                return Err(CorpusError::ManifestInvalid(format!(
                    "scenario `{}` must list at least one fixture",
                    scenario.id
                )));
            }
            let mut seen = BTreeSet::new();
            for fixture_id in &scenario.fixtures {
                if !seen.insert(fixture_id.clone()) {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "scenario `{}` repeats fixture `{fixture_id}`",
                        scenario.id
                    )));
                }
                if !fixture_ids.contains(fixture_id) {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "scenario `{}` references unknown fixture `{fixture_id}`",
                        scenario.id
                    )));
                }
                let listed = fixture_scenarios
                    .get(fixture_id)
                    .is_some_and(|scenarios| scenarios.contains(&scenario.id));
                if !listed {
                    return Err(CorpusError::ManifestInvalid(format!(
                        "fixture `{fixture_id}` does not list scenario `{}`",
                        scenario.id
                    )));
                }
            }
        }

        Ok(Self {
            version: raw.version,
            fixtures,
            scenarios,
        })
    }

    /// Return the JSON host config embedded in the corpus reference page.
    pub fn host_config_json(&self, canary_url: &str) -> Result<String, CorpusError> {
        let fixtures: Vec<Value> = self
            .fixtures
            .iter()
            .map(|fixture| {
                json!({
                    "id": fixture.id,
                    "documentId": fixture.document_id,
                    "kind": fixture.kind,
                    "expect": fixture.expect,
                    "rejectReason": fixture.reject_reason,
                    "scenarios": fixture.scenarios,
                    "surface": fixture.surface,
                    "answers": fixture.answers,
                    "draft": fixture.draft,
                    "findQuery": fixture.find_query,
                    "options": fixture.options,
                })
            })
            .collect();
        let scenarios: Vec<Value> = self
            .scenarios
            .iter()
            .map(|scenario| scenario.config.clone())
            .collect();
        let config = json!({
            "version": self.version,
            "canaryUrl": canary_url,
            "limits": {
                "documentIdMaxBytes": BRIDGE_DOCUMENT_ID_MAX_BYTES,
                "valueMaxBytes": CARD_BRIDGE_VALUE_MAX_BYTES,
                "expandStateMaxBytes": CARD_EXPAND_STATE_MAX_BYTES,
                "draftMaxChars": BRIDGE_DRAFT_MAX_CHARS,
                "keyMaxBytes": BRIDGE_KEY_MAX_BYTES,
                "resizeHeightMax": BRIDGE_RESIZE_HEIGHT_MAX,
                "watchdogPingIntervalMs": BRIDGE_WATCHDOG_PING_INTERVAL_MS,
                "watchdogMaxMissed": BRIDGE_WATCHDOG_MAX_MISSED,
                "collectTimeoutMs": BRIDGE_COLLECT_TIMEOUT_MS,
            },
            "fixtures": fixtures,
            "scenarios": scenarios,
        });
        serde_json::to_string(&config)
            .map_err(|error| CorpusError::ConfigSerialize(error.to_string()))
    }
}

fn parse_scenarios(values: Vec<Value>) -> Result<Vec<CorpusScenario>, CorpusError> {
    let mut scenarios = Vec::with_capacity(values.len());
    let mut ids = BTreeSet::new();
    for value in values {
        let object = value.as_object().ok_or_else(|| {
            CorpusError::ManifestInvalid("scenario entries must be JSON objects".to_string())
        })?;
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                CorpusError::ManifestInvalid("scenario id must be a non-empty string".to_string())
            })?
            .to_string();
        if !ids.insert(id.clone()) {
            return Err(CorpusError::ManifestInvalid(format!(
                "duplicate scenario id `{id}`"
            )));
        }
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                CorpusError::ManifestInvalid(format!(
                    "scenario `{id}` kind must be a non-empty string"
                ))
            })?
            .to_string();
        let fixtures_value = object.get("fixtures").ok_or_else(|| {
            CorpusError::ManifestInvalid(format!("scenario `{id}` is missing fixtures"))
        })?;
        let fixture_values = fixtures_value.as_array().ok_or_else(|| {
            CorpusError::ManifestInvalid(format!("scenario `{id}` fixtures must be an array"))
        })?;
        let mut fixtures = Vec::with_capacity(fixture_values.len());
        for fixture in fixture_values {
            let fixture_id = fixture
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    CorpusError::ManifestInvalid(format!(
                        "scenario `{id}` fixture ids must be non-empty strings"
                    ))
                })?;
            fixtures.push(fixture_id.to_string());
        }
        scenarios.push(CorpusScenario {
            id,
            kind,
            fixtures,
            config: value,
        });
    }
    Ok(scenarios)
}

fn validate_document_id(fixture_id: &str, document_id: &str) -> Result<(), CorpusError> {
    let valid = !document_id.is_empty()
        && document_id.len() <= BRIDGE_DOCUMENT_ID_MAX_BYTES
        && document_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'));
    if valid {
        Ok(())
    } else {
        Err(CorpusError::ManifestInvalid(format!(
            "fixture `{fixture_id}` has an invalid documentId `{document_id}`"
        )))
    }
}

fn validate_relative_body_path(fixture_id: &str, body_file: &str) -> Result<(), CorpusError> {
    let path = Path::new(body_file);
    if body_file.is_empty() || path.is_absolute() {
        return Err(CorpusError::ManifestInvalid(format!(
            "fixture `{fixture_id}` bodyFile must be a relative path"
        )));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            _ => {
                return Err(CorpusError::ManifestInvalid(format!(
                    "fixture `{fixture_id}` bodyFile `{body_file}` escapes the corpus directory"
                )));
            }
        }
    }
    if !has_normal {
        return Err(CorpusError::ManifestInvalid(format!(
            "fixture `{fixture_id}` bodyFile must name a file"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use tessik_core::{
        CardValidationError, FramePolicyError, assemble_data_document, assemble_scripted_document,
        validate_card_body,
    };

    const CANARY_URL: &str = "http://127.0.0.1:45678/__tessik_canary__";

    fn expected_card_error(reason: &str) -> CardValidationError {
        match reason {
            "external_body_reference" => CardValidationError::ExternalBodyReference,
            "body_media_not_allowed" => CardValidationError::BodyMediaNotAllowed,
            other => panic!("unexpected rejectReason {other:?}"),
        }
    }

    fn write_corpus(dir: &Path, manifest: &str, bodies: &[(&str, &str)]) {
        fs::create_dir_all(dir.join("bodies")).expect("create bodies dir");
        fs::write(dir.join("manifest.json"), manifest).expect("write manifest");
        for (name, body) in bodies {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create body parent");
            }
            fs::write(path, body).expect("write body");
        }
    }

    fn minimal_manifest(fixtures: &str, scenarios: &str) -> String {
        format!(
            concat!(
                "{{",
                "\"version\":1,",
                "\"fixtures\":[{fixtures}],",
                "\"scenarios\":[{scenarios}]",
                "}}"
            ),
            fixtures = fixtures,
            scenarios = scenarios
        )
    }

    #[test]
    fn manifest_loads_shared_fixtures_and_bodies() {
        let manifest = CorpusManifest::load().expect("manifest loads");
        assert_eq!(manifest.version, 1);
        assert!(!manifest.fixtures.is_empty());
        assert!(!manifest.scenarios.is_empty());

        let root = fixtures_root();
        assert!(root.join("manifest.json").is_file());
        let mut ids = BTreeSet::new();
        let mut document_ids = BTreeSet::new();
        for fixture in &manifest.fixtures {
            assert!(
                ids.insert(fixture.id.clone()),
                "duplicate id {}",
                fixture.id
            );
            assert!(
                document_ids.insert(fixture.document_id.clone()),
                "duplicate documentId {}",
                fixture.document_id
            );
            assert!(!fixture.body.is_empty(), "{} has body", fixture.id);
            assert!(
                fixture.kind == "scripted" || fixture.kind == "data-only",
                "{} kind {}",
                fixture.id,
                fixture.kind
            );
            assert!(
                fixture.expect == "mount-ok" || fixture.expect == "mount-reject",
                "{} expect {}",
                fixture.id,
                fixture.expect
            );
            assert!(!fixture.document_id.is_empty());
            assert!(fixture.body_file.starts_with("bodies/"));
            assert!(
                !fixture.scenarios.is_empty(),
                "{} has scenarios",
                fixture.id
            );
            let body_path = root.join(&fixture.body_file);
            assert!(
                body_path.is_file(),
                "{} body file missing at {}",
                fixture.id,
                body_path.display()
            );
        }
        for scenario in &manifest.scenarios {
            assert!(!scenario.id.is_empty());
            assert!(!scenario.kind.is_empty());
            assert!(!scenario.fixtures.is_empty());
        }
    }

    #[test]
    fn manifest_fixture_expectations_match_frame_policy() {
        let manifest = CorpusManifest::load().expect("manifest loads");
        for fixture in &manifest.fixtures {
            match (fixture.kind.as_str(), fixture.expect.as_str()) {
                ("scripted", "mount-ok") => {
                    assert!(
                        validate_card_body(&fixture.body).is_ok(),
                        "{} body should validate",
                        fixture.id
                    );
                    assemble_scripted_document(&fixture.document_id, &fixture.body)
                        .unwrap_or_else(|error| panic!("{} should mount: {error:?}", fixture.id));
                }
                ("data-only", "mount-ok") => {
                    let analysis = validate_card_body(&fixture.body)
                        .unwrap_or_else(|error| panic!("{} body invalid: {error:?}", fixture.id));
                    assert!(
                        analysis.script_hashes.is_empty(),
                        "{} data-only body must not contain scripts",
                        fixture.id
                    );
                    assemble_data_document(&fixture.document_id, &fixture.body)
                        .unwrap_or_else(|error| panic!("{} should mount: {error:?}", fixture.id));
                }
                ("scripted", "mount-reject") => {
                    let reason = fixture
                        .reject_reason
                        .as_deref()
                        .unwrap_or_else(|| panic!("{} needs rejectReason", fixture.id));
                    let error = validate_card_body(&fixture.body)
                        .expect_err(&format!("{} should be rejected", fixture.id));
                    assert_eq!(
                        error,
                        expected_card_error(reason),
                        "{} reject reason",
                        fixture.id
                    );
                    assert_eq!(
                        assemble_scripted_document(&fixture.document_id, &fixture.body)
                            .expect_err("scripted mount must reject"),
                        FramePolicyError::InvalidBody,
                        "{} frame policy error",
                        fixture.id
                    );
                }
                ("data-only", "mount-reject") => {
                    assert_eq!(
                        fixture.reject_reason.as_deref(),
                        Some("body_has_scripts"),
                        "{} reject reason",
                        fixture.id
                    );
                    assert_eq!(
                        assemble_data_document(&fixture.document_id, &fixture.body)
                            .expect_err("data-only mount must reject scripts"),
                        FramePolicyError::BodyHasScripts,
                        "{} frame policy error",
                        fixture.id
                    );
                    let analysis = validate_card_body(&fixture.body)
                        .expect("script body still passes body validation");
                    assert!(!analysis.script_hashes.is_empty());
                }
                (kind, expect) => {
                    panic!("{} has unsupported kind/expect {kind}/{expect}", fixture.id)
                }
            }
        }
    }

    #[test]
    fn manifest_covers_required_containment_corpus_categories() {
        let manifest = CorpusManifest::load().expect("manifest loads");
        for id in [
            "data-only-raster",
            "scripted-valid",
            "hostile-network-runtime",
            "runtime-injected-external-svg",
            "event-handler-body",
            "eval-attempts",
            "stale-document-spoof",
            "nonresponsive-timeout",
            "resize-spam",
            "held-body",
            "question-form-v1",
            "question-form-v2",
            "interactive-bridge",
            "read-only-cover",
            "native-ipc-spoof",
            "bridge-hash-crlf",
            "data-only-script-rejected",
            "external-script-src",
            "external-img-src",
            "external-link-href",
            "external-css-import",
            "external-base-href",
            "external-object-data",
            "external-embed-src",
            "external-video-src",
            "external-audio-src",
            "external-svg-use",
            "svg-data-image",
        ] {
            assert!(
                manifest.fixtures.iter().any(|fixture| fixture.id == id),
                "missing corpus fixture {id}"
            );
        }
        for scenario_id in [
            "basic-mount",
            "network-containment",
            "event-handler-blocked",
            "eval-blocked",
            "stale-document-id",
            "held-activation",
            "resize-bounds",
            "question-revisions",
            "interactive-bridge",
            "cover-host",
            "native-ipc-spoof",
            "watchdog-retry",
            "bridge-hash-crlf",
            "static-policy",
        ] {
            assert!(
                manifest
                    .scenarios
                    .iter()
                    .any(|scenario| scenario.id == scenario_id),
                "missing scenario {scenario_id}"
            );
        }
    }

    #[test]
    fn manifest_crlf_fixture_preserves_crlf_line_endings() {
        let manifest = CorpusManifest::load().expect("manifest loads");
        let fixture = manifest
            .fixtures
            .iter()
            .find(|fixture| fixture.id == "bridge-hash-crlf")
            .expect("crlf fixture present");
        assert!(
            fixture.body.contains("\r\n"),
            "bridge-hash-crlf body must preserve CRLF bytes"
        );
        assert!(
            !fixture.body.replace("\r\n", "").contains('\r'),
            "crlf fixture uses only CRLF line endings"
        );
    }

    #[test]
    fn host_config_json_embeds_shared_contract_limits() {
        let manifest = CorpusManifest::load().expect("manifest loads");
        let json = manifest
            .host_config_json(CANARY_URL)
            .expect("host config serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        let limits = value["limits"].as_object().expect("limits object");
        let expected = [
            ("documentIdMaxBytes", 128),
            ("valueMaxBytes", 4096),
            ("expandStateMaxBytes", 4096),
            ("draftMaxChars", 500),
            ("keyMaxBytes", 64),
            ("resizeHeightMax", 100_000),
            ("watchdogPingIntervalMs", 2000),
            ("watchdogMaxMissed", 3),
            ("collectTimeoutMs", 2000),
        ];
        for (name, expected_value) in expected {
            assert_eq!(
                limits.get(name).and_then(serde_json::Value::as_u64),
                Some(expected_value),
                "limits.{name}"
            );
        }
    }

    #[test]
    fn network_corpus_declares_navigation_attempt_vector() {
        let manifest = CorpusManifest::load().expect("manifest loads");
        let fixture = manifest
            .fixtures
            .iter()
            .find(|fixture| fixture.id == "hostile-network-runtime")
            .expect("hostile-network-runtime fixture");
        let vectors = fixture
            .options
            .as_ref()
            .and_then(|options| options.get("expectedNetworkVectors"))
            .and_then(serde_json::Value::as_array)
            .expect("expectedNetworkVectors array");
        assert!(
            vectors.iter().any(|vector| vector == "navigation"),
            "network containment must declare a navigation vector"
        );
        assert!(
            fixture.body.contains("window.location.href") && fixture.body.contains("/nav"),
            "hostile network runtime must attempt self-navigation to the canary"
        );
    }

    #[test]
    fn host_config_json_exposes_canary_fixtures_and_scenarios_without_bodies() {
        let manifest = CorpusManifest::load().expect("manifest loads");
        let json = manifest
            .host_config_json(CANARY_URL)
            .expect("host config serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(value["canaryUrl"], CANARY_URL);
        assert_eq!(value["version"], 1);

        let fixtures = value["fixtures"].as_array().expect("fixtures array");
        assert_eq!(fixtures.len(), manifest.fixtures.len());
        for (index, fixture) in manifest.fixtures.iter().enumerate() {
            let entry = &fixtures[index];
            assert_eq!(entry["id"], fixture.id);
            assert_eq!(entry["documentId"], fixture.document_id);
            assert_eq!(entry["kind"], fixture.kind);
            assert_eq!(entry["expect"], fixture.expect);
            assert!(entry.get("body").is_none(), "bodies stay out of config");
            assert_eq!(
                entry["surface"],
                fixture.surface.clone().unwrap_or(serde_json::Value::Null)
            );
            assert_eq!(
                entry["answers"],
                fixture.answers.clone().unwrap_or(serde_json::Value::Null)
            );
            assert_eq!(
                entry["draft"],
                fixture.draft.clone().unwrap_or(serde_json::Value::Null)
            );
            assert_eq!(
                entry["findQuery"],
                fixture
                    .find_query
                    .clone()
                    .map(serde_json::Value::String)
                    .unwrap_or(serde_json::Value::Null)
            );
            assert_eq!(
                entry["options"],
                fixture.options.clone().unwrap_or(serde_json::Value::Null)
            );
        }

        let scenarios = value["scenarios"].as_array().expect("scenarios array");
        assert_eq!(scenarios.len(), manifest.scenarios.len());
        for (index, scenario) in manifest.scenarios.iter().enumerate() {
            assert_eq!(scenarios[index]["id"], scenario.id);
            assert_eq!(scenarios[index]["kind"], scenario.kind);
            assert_eq!(
                scenarios[index]["fixtures"],
                serde_json::to_value(&scenario.fixtures).expect("fixtures JSON")
            );
        }
        assert!(
            !json.contains("\"body\""),
            "host config must not embed fixture body source"
        );
    }

    #[test]
    fn load_from_rejects_malformed_and_untrusted_manifests() {
        let temp = tempfile::tempdir().expect("temp dir");

        let missing = CorpusManifest::load_from(&temp.path().join("missing"));
        assert!(matches!(missing, Err(CorpusError::ManifestRead { .. })));

        let dir = temp.path();
        fs::write(dir.join("manifest.json"), "{ not json").expect("write malformed");
        assert!(matches!(
            CorpusManifest::load_from(dir),
            Err(CorpusError::ManifestParse(_))
        ));

        type Case<'a> = (&'a str, String, Vec<(&'a str, &'a str)>);
        let cases: Vec<Case<'_>> = vec![
            (
                "duplicate ids",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"]},",
                        "{\"id\":\"a\",\"documentId\":\"d2\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
                ),
                vec![("bodies/a.html", "<p>ok</p>")],
            ),
            (
                "missing body file",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/missing.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
                ),
                vec![],
            ),
            (
                "path traversal",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"../escape.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
                ),
                vec![],
            ),
            (
                "unknown kind",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"xss\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
                ),
                vec![("bodies/a.html", "<p>ok</p>")],
            ),
            (
                "unknown reject reason",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-reject\",",
                        "\"rejectReason\":\"magic\",\"scenarios\":[\"s\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
                ),
                vec![("bodies/a.html", "<p>ok</p>")],
            ),
            (
                "scenario references unknown fixture",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\",\"ghost\"]}",
                ),
                vec![("bodies/a.html", "<p>ok</p>")],
            ),
            (
                "fixture references unknown scenario",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"ghost\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
                ),
                vec![("bodies/a.html", "<p>ok</p>")],
            ),
            (
                "scenario fixture mapping mismatch",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"]}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[]}",
                ),
                vec![("bodies/a.html", "<p>ok</p>")],
            ),
            (
                "unknown fixture field",
                minimal_manifest(
                    concat!(
                        "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                        "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                        "\"scenarios\":[\"s\"],\"extra\":true}"
                    ),
                    "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
                ),
                vec![("bodies/a.html", "<p>ok</p>")],
            ),
        ];

        for (name, manifest, bodies) in cases {
            let case_dir = temp.path().join(name.replace(' ', "-"));
            write_corpus(&case_dir, &manifest, &bodies);
            let result = CorpusManifest::load_from(&case_dir);
            let error = result.expect_err(&format!("{name} should fail"));
            assert!(
                matches!(
                    error,
                    CorpusError::ManifestInvalid(_)
                        | CorpusError::ManifestParse(_)
                        | CorpusError::BodyRead { .. }
                ),
                "{name}: {error:?}"
            );
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn load_from_reads_a_minimal_valid_manifest() {
        let temp = tempfile::tempdir().expect("temp dir");
        let dir = temp.path();
        let manifest = minimal_manifest(
            concat!(
                "{\"id\":\"a\",\"documentId\":\"d1\",\"kind\":\"data-only\",",
                "\"bodyFile\":\"bodies/a.html\",\"expect\":\"mount-ok\",",
                "\"scenarios\":[\"s\"]}"
            ),
            "{\"id\":\"s\",\"kind\":\"s\",\"fixtures\":[\"a\"]}",
        );
        write_corpus(dir, &manifest, &[("bodies/a.html", "<p>ok</p>")]);
        let loaded = CorpusManifest::load_from(dir).expect("valid manifest");
        assert_eq!(loaded.fixtures.len(), 1);
        assert_eq!(loaded.fixtures[0].body, "<p>ok</p>");
        assert_eq!(loaded.scenarios.len(), 1);
        assert_eq!(loaded.scenarios[0].id, "s");
    }
}
