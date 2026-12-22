//! Pinned standalone OMP manifest parsing and strict validation.
//!
//! The manifest pins exactly one OMP release for every supported target. It is
//! a strict authoring boundary: unknown fields, duplicate JSON object keys,
//! missing targets, malformed URLs, malformed SHA-256 values, and malformed
//! capability flags are all refused before any binary resolution happens
//! (ADR 0004, ADR 0011).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use crate::omp::sha256_hex;

/// Repository and bundle path of the pinned OMP manifest.
pub const OMP_MANIFEST_PATH: &str = "resources/omp/manifest.json";

/// Exact raw bytes of the pinned manifest embedded at build time.
pub const PINNED_OMP_MANIFEST_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../resources/omp/manifest.json"
));

/// Supported OMP standalone binary target triples.
pub const SUPPORTED_TARGETS: [&str; 5] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
];

/// Validated pinned OMP manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OmpManifest {
    /// Pinned OMP version, without the `omp/` prefix.
    pub version: String,
    /// Pinned OMP RPC handshake protocol version.
    ///
    /// This is the `protocolVersion` the pinned child advertises in its `ready`
    /// frame before negotiation. Under ADR 0004 the pinned binary must report
    /// protocol `1` while listing `2` in `supportedProtocolVersions`; the
    /// adapter then requires `negotiate_protocol { protocolVersion: 2 }`.
    /// Protocol v2 is mandatory and there is no fallback to v1.
    pub protocol: u32,
    /// Per-target standalone binary download metadata.
    pub targets: BTreeMap<String, OmpTarget>,
    /// Capability flags probed for the pinned binary.
    pub capabilities: OmpCapabilities,
}

/// Download metadata for one supported target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OmpTarget {
    /// HTTP or HTTPS URL of the pinned standalone binary.
    pub url: String,
    /// Lowercase hex SHA-256 digest of the pinned standalone binary.
    pub sha256: String,
}

/// Probed capability flags for the pinned binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmpCapabilities {
    /// Whether the pinned binary supports native mid-turn steering.
    pub native_mid_turn_steering: bool,
}

/// Strict OMP manifest failure with stable descriptive messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OmpManifestError {
    /// The manifest file could not be read.
    Read { path: PathBuf, message: String },
    /// The manifest text is not valid JSON.
    InvalidJson(String),
    /// A JSON object repeated a key.
    DuplicateKey(String),
    /// A required field is absent.
    MissingField(String),
    /// A field is not part of the strict schema.
    UnknownField(String),
    /// The pinned version is empty or malformed.
    InvalidVersion(String),
    /// A field has the wrong type or value shape.
    InvalidField { field: String, reason: String },
    /// A supported target is absent from `targets`.
    MissingTarget(String),
    /// `targets` contains a target outside the supported set.
    UnknownTarget(String),
    /// A target download URL is not a well-formed HTTP(S) URL.
    InvalidTargetUrl { target: String, url: String },
    /// A target SHA-256 is not exactly 64 lowercase hexadecimal characters.
    InvalidTargetSha256 { target: String, value: String },
}

impl fmt::Display for OmpManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, message } => {
                write!(
                    formatter,
                    "failed to read OMP manifest {}: {message}",
                    path.display()
                )
            }
            Self::InvalidJson(message) => {
                write!(formatter, "invalid OMP manifest JSON: {message}")
            }
            Self::DuplicateKey(key) => {
                write!(formatter, "OMP manifest contains duplicate key `{key}`")
            }
            Self::MissingField(field) => {
                write!(
                    formatter,
                    "OMP manifest is missing required field `{field}`"
                )
            }
            Self::UnknownField(field) => {
                write!(formatter, "OMP manifest contains unknown field `{field}`")
            }
            Self::InvalidVersion(value) => {
                write!(formatter, "invalid OMP manifest version `{value}`")
            }
            Self::InvalidField { field, reason } => {
                write!(formatter, "invalid OMP manifest field `{field}`: {reason}")
            }
            Self::MissingTarget(target) => {
                write!(
                    formatter,
                    "OMP manifest is missing required target `{target}`"
                )
            }
            Self::UnknownTarget(target) => {
                write!(formatter, "OMP manifest contains unknown target `{target}`")
            }
            Self::InvalidTargetUrl { target, url } => {
                write!(formatter, "invalid URL `{url}` for OMP target `{target}`")
            }
            Self::InvalidTargetSha256 { target, value } => {
                write!(
                    formatter,
                    "invalid SHA-256 `{value}` for OMP target `{target}`"
                )
            }
        }
    }
}

impl std::error::Error for OmpManifestError {}

/// Validated pinned manifest together with the lowercase hex SHA-256 of the
/// exact raw manifest bytes that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedOmpManifest {
    /// Parsed and strictly validated manifest.
    pub manifest: OmpManifest,
    /// Lowercase hex SHA-256 over the exact raw manifest bytes.
    pub sha256: String,
}

impl OmpManifest {
    /// Parse and strictly validate manifest JSON.
    pub fn parse_json(json: &str) -> Result<Self, OmpManifestError> {
        let value = parse_strict_json(json)?;
        validate_manifest(&value)
    }

    /// Load and strictly validate a manifest file.
    pub fn load_from(path: &Path) -> Result<Self, OmpManifestError> {
        let bytes = std::fs::read(path).map_err(|error| OmpManifestError::Read {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        let text = String::from_utf8(bytes).map_err(|_| {
            OmpManifestError::InvalidJson("manifest is not valid UTF-8".to_string())
        })?;
        Self::parse_json(&text)
    }
}

/// Parse raw manifest bytes and return the manifest plus the SHA-256 of the
/// exact bytes as supplied.
pub fn load_manifest_bytes(bytes: &[u8]) -> Result<LoadedOmpManifest, OmpManifestError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| OmpManifestError::InvalidJson("manifest is not valid UTF-8".to_string()))?;
    let manifest = OmpManifest::parse_json(text)?;
    Ok(LoadedOmpManifest {
        manifest,
        sha256: sha256_hex(bytes),
    })
}

/// Load raw manifest bytes from `path`, parse, validate, and hash the exact
/// bytes read.
pub fn load_manifest_file(path: &Path) -> Result<LoadedOmpManifest, OmpManifestError> {
    let bytes = std::fs::read(path).map_err(|error| OmpManifestError::Read {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    load_manifest_bytes(&bytes)
}

/// Load and validate the build-embedded pinned manifest.
pub fn load_pinned_manifest() -> Result<LoadedOmpManifest, OmpManifestError> {
    load_manifest_bytes(PINNED_OMP_MANIFEST_BYTES)
}

const ROOT_FIELDS: [&str; 4] = ["version", "protocol", "targets", "capabilities"];

fn validate_manifest(value: &Value) -> Result<OmpManifest, OmpManifestError> {
    let object = value
        .as_object()
        .ok_or_else(|| OmpManifestError::InvalidField {
            field: "manifest".to_string(),
            reason: "must be a JSON object".to_string(),
        })?;

    for key in object.keys() {
        if !ROOT_FIELDS.contains(&key.as_str()) {
            return Err(OmpManifestError::UnknownField(key.clone()));
        }
    }

    let version = match object.get("version") {
        None => return Err(OmpManifestError::MissingField("version".to_string())),
        Some(Value::String(version)) if is_valid_version(version) => version.clone(),
        Some(Value::String(version)) => {
            return Err(OmpManifestError::InvalidVersion(version.clone()));
        }
        Some(other) => return Err(OmpManifestError::InvalidVersion(other.to_string())),
    };

    let protocol = match object.get("protocol") {
        None => return Err(OmpManifestError::MissingField("protocol".to_string())),
        Some(value) => value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| OmpManifestError::InvalidField {
                field: "protocol".to_string(),
                reason: "must be an unsigned 32-bit integer".to_string(),
            })?,
    };

    let targets = match object.get("targets") {
        None => return Err(OmpManifestError::MissingField("targets".to_string())),
        Some(value) => validate_targets(value)?,
    };

    let capabilities = match object.get("capabilities") {
        None => return Err(OmpManifestError::MissingField("capabilities".to_string())),
        Some(value) => validate_capabilities(value)?,
    };

    Ok(OmpManifest {
        version,
        protocol,
        targets,
        capabilities,
    })
}

fn validate_targets(value: &Value) -> Result<BTreeMap<String, OmpTarget>, OmpManifestError> {
    let object = value
        .as_object()
        .ok_or_else(|| OmpManifestError::InvalidField {
            field: "targets".to_string(),
            reason: "must be an object".to_string(),
        })?;

    for key in object.keys() {
        if !SUPPORTED_TARGETS.contains(&key.as_str()) {
            return Err(OmpManifestError::UnknownTarget(key.clone()));
        }
    }

    let mut targets = BTreeMap::new();
    for target in SUPPORTED_TARGETS {
        let Some(value) = object.get(target) else {
            return Err(OmpManifestError::MissingTarget(target.to_string()));
        };
        let prefix = format!("targets.{target}");
        let target_object = value
            .as_object()
            .ok_or_else(|| OmpManifestError::InvalidField {
                field: prefix.clone(),
                reason: "must be an object".to_string(),
            })?;

        for key in target_object.keys() {
            if !matches!(key.as_str(), "url" | "sha256") {
                return Err(OmpManifestError::UnknownField(format!("{prefix}.{key}")));
            }
        }

        let url = match target_object.get("url") {
            None => return Err(OmpManifestError::MissingField(format!("{prefix}.url"))),
            Some(Value::String(url)) if is_valid_http_url(url) => url.clone(),
            Some(Value::String(url)) => {
                return Err(OmpManifestError::InvalidTargetUrl {
                    target: target.to_string(),
                    url: url.clone(),
                });
            }
            Some(other) => {
                return Err(OmpManifestError::InvalidTargetUrl {
                    target: target.to_string(),
                    url: other.to_string(),
                });
            }
        };

        let sha256 = match target_object.get("sha256") {
            None => return Err(OmpManifestError::MissingField(format!("{prefix}.sha256"))),
            Some(Value::String(sha256)) if is_valid_sha256(sha256) => sha256.clone(),
            Some(Value::String(sha256)) => {
                return Err(OmpManifestError::InvalidTargetSha256 {
                    target: target.to_string(),
                    value: sha256.clone(),
                });
            }
            Some(other) => {
                return Err(OmpManifestError::InvalidTargetSha256 {
                    target: target.to_string(),
                    value: other.to_string(),
                });
            }
        };

        targets.insert(target.to_string(), OmpTarget { url, sha256 });
    }
    Ok(targets)
}

fn validate_capabilities(value: &Value) -> Result<OmpCapabilities, OmpManifestError> {
    let object = value
        .as_object()
        .ok_or_else(|| OmpManifestError::InvalidField {
            field: "capabilities".to_string(),
            reason: "must be an object".to_string(),
        })?;

    for key in object.keys() {
        if key != "native_mid_turn_steering" {
            return Err(OmpManifestError::UnknownField(format!(
                "capabilities.{key}"
            )));
        }
    }

    let steering = match object.get("native_mid_turn_steering") {
        None => {
            return Err(OmpManifestError::MissingField(
                "capabilities.native_mid_turn_steering".to_string(),
            ));
        }
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(OmpManifestError::InvalidField {
                field: "capabilities.native_mid_turn_steering".to_string(),
                reason: "must be a boolean".to_string(),
            });
        }
    };

    Ok(OmpCapabilities {
        native_mid_turn_steering: steering,
    })
}

fn is_valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version.as_bytes()[0].is_ascii_alphanumeric()
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+' | b'_'))
}

fn is_valid_http_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    if rest.is_empty()
        || rest.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        || rest.contains('\\')
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && !authority.starts_with(':')
}

fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse_strict_json(json: &str) -> Result<Value, OmpManifestError> {
    let duplicate = Rc::new(RefCell::new(None));
    let mut deserializer = serde_json::Deserializer::from_str(json);
    let parsed = StrictSeed {
        path: String::new(),
        duplicate: Rc::clone(&duplicate),
    }
    .deserialize(&mut deserializer);
    match parsed {
        Ok(value) => {
            deserializer
                .end()
                .map_err(|error| OmpManifestError::InvalidJson(error.to_string()))?;
            Ok(value)
        }
        Err(error) => {
            if let Some(key) = duplicate.borrow_mut().take() {
                Err(OmpManifestError::DuplicateKey(key))
            } else {
                Err(OmpManifestError::InvalidJson(error.to_string()))
            }
        }
    }
}

fn join_path(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_string()
    } else {
        format!("{parent}.{key}")
    }
}

fn index_path(parent: &str, index: usize) -> String {
    format!("{parent}[{index}]")
}

struct StrictSeed {
    path: String,
    duplicate: Rc<RefCell<Option<String>>>,
}

impl<'de> DeserializeSeed<'de> for StrictSeed {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictVisitor {
            path: self.path,
            duplicate: self.duplicate,
        })
    }
}

struct StrictVisitor {
    path: String,
    duplicate: Rc<RefCell<Option<String>>>,
}

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| E::custom("JSON number is not finite"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(Value::String(value))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        let mut index = 0usize;
        while let Some(value) = sequence.next_element_seed(StrictSeed {
            path: index_path(&self.path, index),
            duplicate: Rc::clone(&self.duplicate),
        })? {
            values.push(value);
            index += 1;
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut object = Map::new();
        let mut seen = HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let child_path = join_path(&self.path, &key);
            if !seen.insert(key.clone()) {
                *self.duplicate.borrow_mut() = Some(child_path.clone());
                return Err(de::Error::custom(format!("duplicate key `{child_path}`")));
            }
            let value = map.next_value_seed(StrictSeed {
                path: child_path,
                duplicate: Rc::clone(&self.duplicate),
            })?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}
