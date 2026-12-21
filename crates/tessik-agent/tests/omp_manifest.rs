use serde_json::{Value, json};
use tessik_agent::omp::{
    OMP_MANIFEST_PATH, OmpCapabilities, OmpManifest, OmpManifestError, OmpTarget, SUPPORTED_TARGETS,
};

const VALID_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SAMPLE_TARGET: &str = "x86_64-unknown-linux-gnu";

fn valid_value() -> Value {
    let mut targets = serde_json::Map::new();
    for target in SUPPORTED_TARGETS {
        targets.insert(
            target.to_string(),
            json!({
                "url": format!("https://example.test/omp/18.12.6/{target}/omp"),
                "sha256": VALID_HASH,
            }),
        );
    }
    json!({
        "version": "18.12.6",
        "protocol": 1,
        "targets": Value::Object(targets),
        "capabilities": { "native_mid_turn_steering": true },
    })
}

fn parse(value: &Value) -> Result<OmpManifest, OmpManifestError> {
    OmpManifest::parse_json(&value.to_string())
}

fn parse_err(value: &Value) -> OmpManifestError {
    parse(value).expect_err("manifest must be rejected")
}

fn target_object_mut(value: &mut Value) -> &mut serde_json::Map<String, Value> {
    value["targets"][SAMPLE_TARGET]
        .as_object_mut()
        .expect("sampled target object")
}

#[test]
fn constants_match_spec() {
    assert_eq!(OMP_MANIFEST_PATH, "resources/omp/manifest.json");
    assert_eq!(
        SUPPORTED_TARGETS,
        [
            "aarch64-apple-darwin",
            "x86_64-apple-darwin",
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "x86_64-pc-windows-msvc",
        ]
    );
}

#[test]
fn parses_valid_manifest() {
    let manifest = parse(&valid_value()).expect("valid manifest");
    assert_eq!(manifest.version, "18.12.6");
    assert_eq!(manifest.protocol, 1);
    assert_eq!(manifest.targets.len(), SUPPORTED_TARGETS.len());
    for target in SUPPORTED_TARGETS {
        let entry = manifest.targets.get(target).expect("target entry");
        assert_eq!(
            entry.url,
            format!("https://example.test/omp/18.12.6/{target}/omp")
        );
        assert_eq!(entry.sha256, VALID_HASH);
    }
    assert_eq!(
        manifest.capabilities,
        OmpCapabilities {
            native_mid_turn_steering: true
        }
    );
    let entry = manifest.targets.get("aarch64-unknown-linux-gnu").unwrap();
    assert_eq!(
        entry,
        &OmpTarget {
            url: "https://example.test/omp/18.12.6/aarch64-unknown-linux-gnu/omp".to_string(),
            sha256: VALID_HASH.to_string(),
        }
    );
}

#[test]
fn loads_manifest_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manifest.json");
    std::fs::write(&path, valid_value().to_string()).unwrap();
    let manifest = OmpManifest::load_from(&path).expect("load manifest");
    assert_eq!(manifest.version, "18.12.6");
}

#[test]
fn load_from_missing_file_is_read_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.json");
    let error = OmpManifest::load_from(&path).expect_err("missing manifest must fail");
    assert!(matches!(error, OmpManifestError::Read { .. }));
    assert!(error.to_string().contains("missing.json"));
}

#[test]
fn invalid_json_is_rejected() {
    let error = OmpManifest::parse_json("{").expect_err("truncated JSON");
    assert!(matches!(error, OmpManifestError::InvalidJson(_)));

    let error = OmpManifest::parse_json("{} trailing").expect_err("trailing data");
    assert!(matches!(error, OmpManifestError::InvalidJson(_)));
}

#[test]
fn duplicate_root_key_is_rejected() {
    let valid = valid_value().to_string();
    let duplicate = valid.replacen(
        "\"version\":\"18.12.6\"",
        "\"version\":\"18.12.6\",\"version\":\"18.12.6\"",
        1,
    );
    assert_ne!(valid, duplicate, "raw duplicate injection must apply");
    let error = OmpManifest::parse_json(&duplicate).expect_err("duplicate key");
    assert_eq!(error, OmpManifestError::DuplicateKey("version".to_string()));
}

#[test]
fn duplicate_target_key_is_rejected() {
    let valid = valid_value().to_string();
    let original = format!("\"url\":\"https://example.test/omp/18.12.6/{SAMPLE_TARGET}/omp\"");
    let duplicate = valid.replacen(
        &original,
        "\"url\":\"https://first.example/omp\",\"url\":\"https://second.example/omp\"",
        1,
    );
    assert_ne!(valid, duplicate);
    let error = OmpManifest::parse_json(&duplicate).expect_err("duplicate nested key");
    assert_eq!(
        error,
        OmpManifestError::DuplicateKey(format!("targets.{SAMPLE_TARGET}.url"))
    );
}

#[test]
fn duplicate_target_entry_key_is_rejected() {
    let target = "aarch64-apple-darwin";
    let valid = valid_value().to_string();
    let target_value = json!({
        "url": format!("https://example.test/omp/18.12.6/{target}/omp"),
        "sha256": VALID_HASH,
    })
    .to_string();
    let entry = format!("\"{target}\":{target_value}");
    assert!(valid.contains(&entry));
    let duplicate = valid.replacen(&entry, &format!("{entry},{entry}"), 1);
    let error = OmpManifest::parse_json(&duplicate).expect_err("duplicate target key");
    assert_eq!(
        error,
        OmpManifestError::DuplicateKey(format!("targets.{target}"))
    );
}

#[test]
fn unknown_and_missing_root_fields_are_rejected() {
    let mut value = valid_value();
    value["extra"] = json!(true);
    let error = parse_err(&value);
    assert_eq!(error, OmpManifestError::UnknownField("extra".to_string()));

    for field in ["version", "protocol", "targets", "capabilities"] {
        let mut value = valid_value();
        value.as_object_mut().unwrap().remove(field);
        let error = parse_err(&value);
        assert_eq!(error, OmpManifestError::MissingField(field.to_string()));
    }
}

#[test]
fn malformed_version_is_rejected() {
    for bad in ["", "18.12 6", "v18/12", ".18.12"] {
        let mut value = valid_value();
        value["version"] = json!(bad);
        let error = parse_err(&value);
        assert_eq!(error, OmpManifestError::InvalidVersion(bad.to_string()));
    }

    let mut value = valid_value();
    value["version"] = json!(18);
    let error = parse_err(&value);
    assert!(matches!(error, OmpManifestError::InvalidVersion(_)));
}

#[test]
fn malformed_protocol_is_rejected() {
    for bad in [
        json!("1"),
        json!(1.5),
        json!(-1),
        json!(u64::from(u32::MAX) + 1),
    ] {
        let mut value = valid_value();
        value["protocol"] = bad;
        let error = parse_err(&value);
        assert_eq!(
            error,
            OmpManifestError::InvalidField {
                field: "protocol".to_string(),
                reason: "must be an unsigned 32-bit integer".to_string(),
            }
        );
    }
}

#[test]
fn malformed_targets_container_is_rejected() {
    let mut value = valid_value();
    value["targets"] = json!([]);
    let error = parse_err(&value);
    assert!(matches!(
        error,
        OmpManifestError::InvalidField { ref field, .. } if field == "targets"
    ));
}

#[test]
fn unknown_and_missing_targets_are_rejected() {
    let mut value = valid_value();
    value["targets"]["riscv64-unknown-linux-gnu"] = json!({
        "url": "https://example.test/omp",
        "sha256": VALID_HASH,
    });
    let error = parse_err(&value);
    assert_eq!(
        error,
        OmpManifestError::UnknownTarget("riscv64-unknown-linux-gnu".to_string())
    );

    for target in SUPPORTED_TARGETS {
        let mut value = valid_value();
        value["targets"].as_object_mut().unwrap().remove(target);
        let error = parse_err(&value);
        assert_eq!(error, OmpManifestError::MissingTarget(target.to_string()));
    }
}

#[test]
fn unknown_and_missing_target_fields_are_rejected() {
    let mut value = valid_value();
    target_object_mut(&mut value).insert("size".to_string(), json!(1));
    let error = parse_err(&value);
    assert_eq!(
        error,
        OmpManifestError::UnknownField(format!("targets.{SAMPLE_TARGET}.size"))
    );

    for field in ["url", "sha256"] {
        let mut value = valid_value();
        target_object_mut(&mut value).remove(field);
        let error = parse_err(&value);
        assert_eq!(
            error,
            OmpManifestError::MissingField(format!("targets.{SAMPLE_TARGET}.{field}"))
        );
    }
}

#[test]
fn malformed_target_urls_are_rejected() {
    for bad in [
        "ftp://example.test/omp",
        "https://",
        "http:///omp",
        "https://example.test/omp with space",
        "example.test/omp",
    ] {
        let mut value = valid_value();
        target_object_mut(&mut value).insert("url".to_string(), json!(bad));
        let error = parse_err(&value);
        assert_eq!(
            error,
            OmpManifestError::InvalidTargetUrl {
                target: SAMPLE_TARGET.to_string(),
                url: bad.to_string(),
            }
        );
    }

    let mut value = valid_value();
    target_object_mut(&mut value).insert("url".to_string(), json!(42));
    let error = parse_err(&value);
    assert!(matches!(error, OmpManifestError::InvalidTargetUrl { .. }));
}

#[test]
fn malformed_target_sha256_is_rejected() {
    let bad_values = [
        VALID_HASH.to_uppercase(),
        VALID_HASH[..63].to_string(),
        format!("{VALID_HASH}0"),
        "g".repeat(64),
    ];
    for bad in &bad_values {
        let mut value = valid_value();
        target_object_mut(&mut value).insert("sha256".to_string(), json!(bad));
        let error = parse_err(&value);
        assert_eq!(
            error,
            OmpManifestError::InvalidTargetSha256 {
                target: SAMPLE_TARGET.to_string(),
                value: bad.clone(),
            }
        );
    }

    let mut value = valid_value();
    target_object_mut(&mut value).insert("sha256".to_string(), json!(7));
    let error = parse_err(&value);
    assert!(matches!(
        error,
        OmpManifestError::InvalidTargetSha256 { .. }
    ));
}

#[test]
fn malformed_capabilities_are_rejected() {
    let mut value = valid_value();
    value.as_object_mut().unwrap().remove("capabilities");
    assert_eq!(
        parse_err(&value),
        OmpManifestError::MissingField("capabilities".to_string())
    );

    let mut value = valid_value();
    value["capabilities"] = json!([]);
    assert!(matches!(
        parse_err(&value),
        OmpManifestError::InvalidField { ref field, .. } if field == "capabilities"
    ));

    let mut value = valid_value();
    value["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("native_mid_turn_steering");
    assert_eq!(
        parse_err(&value),
        OmpManifestError::MissingField("capabilities.native_mid_turn_steering".to_string())
    );

    let mut value = valid_value();
    value["capabilities"]["native_mid_turn_steering"] = json!("yes");
    let error = parse_err(&value);
    assert_eq!(
        error,
        OmpManifestError::InvalidField {
            field: "capabilities.native_mid_turn_steering".to_string(),
            reason: "must be a boolean".to_string(),
        }
    );

    let mut value = valid_value();
    value["capabilities"]["native_self_update"] = json!(true);
    assert_eq!(
        parse_err(&value),
        OmpManifestError::UnknownField("capabilities.native_self_update".to_string())
    );
}

#[test]
fn manifest_error_is_std_error_with_descriptive_display() {
    let error = OmpManifestError::InvalidTargetUrl {
        target: SAMPLE_TARGET.to_string(),
        url: "ftp://example.test".to_string(),
    };
    let text = error.to_string();
    assert!(text.contains(SAMPLE_TARGET));
    assert!(text.contains("ftp://example.test"));
    let as_error: &dyn std::error::Error = &error;
    assert_eq!(as_error.to_string(), text);
}
