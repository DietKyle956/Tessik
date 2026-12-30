//! Pure Project validation matrix per ADR 0012 and the TES-26 testing
//! decisions: key grammar boundaries, the non-empty name rule, canonical
//! autonomy wire values, Curved origin normalization, personal-lock refusals, and the
//! canonical invalid command fixtures consumed from the contract crate.

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use tessik_contract::{AutonomyLevel, Command, CommandRequest, ErrorCode, ProjectKind};
use tessik_core::{
    PERSONAL_PROJECT_KEY, ProjectValidationError, ValidatedCurvedBinding, ValidatedNewProject,
    ValidatedProjectUpdate, new_project_id, normalize_curved_base_url, parse_autonomy_level,
    validate_clear_curved_binding, validate_create_project, validate_set_curved_binding,
    validate_update_project,
};

fn invalid_fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures/invalid")
        .join(name)
}

fn read_invalid_fixture(name: &str) -> String {
    fs::read_to_string(invalid_fixture_path(name))
        .unwrap_or_else(|error| panic!("failed to read fixture {name}: {error}"))
}

fn create_project_from_fixture(name: &str) -> tessik_contract::CreateProject {
    let raw = read_invalid_fixture(name);
    let request: CommandRequest = serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("fixture {name} must decode: {error}"));
    match request.command {
        Command::CreateProject(payload) => payload,
        other => panic!("fixture {name} must carry create_project, got {other:?}"),
    }
}

fn set_binding_from_fixture(name: &str) -> tessik_contract::SetProjectCurvedBinding {
    let raw = read_invalid_fixture(name);
    let request: CommandRequest = serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("fixture {name} must decode: {error}"));
    match request.command {
        Command::SetProjectCurvedBinding(payload) => payload,
        other => panic!("fixture {name} must carry set_project_curved_binding, got {other:?}"),
    }
}

fn update_project_from_fixture(name: &str) -> tessik_contract::UpdateProject {
    let raw = read_invalid_fixture(name);
    let request: CommandRequest = serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("fixture {name} must decode: {error}"));
    match request.command {
        Command::UpdateProject(payload) => payload,
        other => panic!("fixture {name} must carry update_project, got {other:?}"),
    }
}

// --- Identifier generation --------------------------------------------------

#[test]
fn new_project_id_is_lowercase_uuid_v7() {
    // Domain-layer identifier generation follows the same pattern as the
    // other entities: lowercase UUIDv7 strings, unique across calls.
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..64 {
        let id = new_project_id();
        assert_eq!(id, id.to_ascii_lowercase());
        let parsed = uuid::Uuid::parse_str(&id).expect("project id parses as a UUID");
        assert_eq!(parsed.get_version_num(), 7);
        assert!(seen.insert(id), "project ids must be unique");
    }
}

// --- Project-key grammar -----------------------------------------------

#[test]
fn create_accepts_two_character_key_boundary() {
    let validated = validate_create_project("AB", "Acme", None).expect("2-char key accepted");
    assert_eq!(
        validated,
        ValidatedNewProject {
            key: "AB".to_string(),
            name: "Acme".to_string(),
            autonomy: AutonomyLevel::OpenPr,
        }
    );
}

#[test]
fn create_accepts_ten_character_key_boundary() {
    assert!(validate_create_project("ABCDEFGHIJ", "Acme", None).is_ok());
    assert!(validate_create_project("TES91OPS", "Ops", None).is_ok());
}

#[test]
fn create_rejects_empty_and_whitespace_keys() {
    assert_eq!(
        validate_create_project("", "Acme", None),
        Err(ProjectValidationError::KeyEmpty)
    );
    assert_eq!(
        validate_create_project("   ", "Acme", None),
        Err(ProjectValidationError::KeyEmpty)
    );
}

#[test]
fn create_rejects_one_character_key() {
    assert_eq!(
        validate_create_project("A", "Short", None),
        Err(ProjectValidationError::KeyInvalid)
    );
}

#[test]
fn create_rejects_eleven_character_key() {
    assert_eq!(
        validate_create_project("ABCDEFGHIJK", "Long", None),
        Err(ProjectValidationError::KeyInvalid)
    );
}

#[test]
fn create_rejects_lowercase_and_mixed_case_keys() {
    assert_eq!(
        validate_create_project("acme", "Lower", None),
        Err(ProjectValidationError::KeyInvalid)
    );
    assert_eq!(
        validate_create_project("AbC", "Mixed", None),
        Err(ProjectValidationError::KeyInvalid)
    );
}

#[test]
fn create_rejects_digit_first_keys() {
    assert_eq!(
        validate_create_project("1ABC", "Digit", None),
        Err(ProjectValidationError::KeyInvalid)
    );
    assert_eq!(
        validate_create_project("9", "Digit", None),
        Err(ProjectValidationError::KeyInvalid)
    );
}

#[test]
fn create_rejects_hyphen_space_and_underscore_keys() {
    for key in ["AB-CD", "AB CD", "AB_CD", "AB.CD"] {
        assert_eq!(
            validate_create_project(key, "Bad", None),
            Err(ProjectValidationError::KeyInvalid),
            "key {key:?} violates the grammar"
        );
    }
}

#[test]
fn create_rejects_non_ascii_keys() {
    assert_eq!(
        validate_create_project("\u{c4}BC", "Umlaut", None),
        Err(ProjectValidationError::KeyInvalid)
    );
    assert_eq!(
        validate_create_project("\u{c9}", "Single", None),
        Err(ProjectValidationError::KeyInvalid)
    );
}

#[test]
fn create_rejects_reserved_personal_key_with_typed_details() {
    let error = validate_create_project(PERSONAL_PROJECT_KEY, "Reserved", None)
        .expect_err("PERSONAL is reserved");
    assert_eq!(error, ProjectValidationError::KeyReservedPersonal);
    assert_eq!(error.code(), ErrorCode::InvalidCommand);
    assert_eq!(error.field(), Some("key"));
    assert!(
        error.message().contains(PERSONAL_PROJECT_KEY),
        "message must name the reserved key: {}",
        error.message()
    );
}

#[test]
fn personal_reservation_is_an_exact_match() {
    // Lowercase "personal" violates the grammar first; the reservation only
    // applies to the exact uppercase key.
    assert_eq!(
        validate_create_project("personal", "Lower", None),
        Err(ProjectValidationError::KeyInvalid)
    );
    // Padded variants never reach the reservation check.
    assert_eq!(
        validate_create_project(" PERSONAL ", "Padded", None),
        Err(ProjectValidationError::KeyInvalid)
    );
}

#[test]
fn key_errors_take_precedence_over_name_errors() {
    assert_eq!(
        validate_create_project("", "", None),
        Err(ProjectValidationError::KeyEmpty)
    );
}

// --- Project name rule ---------------------------------------------------

#[test]
fn name_has_no_upper_bound() {
    // ADR 0012 specifies no length bound on the display name; only the
    // non-empty rule remains. Long names survive both create and update,
    // including multi-byte scalars counted per character rather than byte.
    let long = "a".repeat(4096);
    assert!(validate_create_project("ACME", &long, None).is_ok());
    let accented = "\u{e9}".repeat(4096);
    assert!(validate_update_project(ProjectKind::Standard, Some(&accented), None).is_ok());
}

#[test]
fn name_rejects_empty_and_whitespace_only() {
    assert_eq!(
        validate_create_project("ACME", "", None),
        Err(ProjectValidationError::NameEmpty)
    );
    assert_eq!(
        validate_create_project("ACME", "   \t ", None),
        Err(ProjectValidationError::NameEmpty)
    );
}

// --- Autonomy vocabulary --------------------------------------------------

#[test]
fn parse_autonomy_accepts_wire_values() {
    assert_eq!(parse_autonomy_level("ask"), Ok(AutonomyLevel::Ask));
    assert_eq!(
        parse_autonomy_level("local_merge"),
        Ok(AutonomyLevel::LocalMerge)
    );
    assert_eq!(parse_autonomy_level("open_pr"), Ok(AutonomyLevel::OpenPr));
}

#[test]
fn parse_autonomy_rejects_prose_spellings() {
    // Prose spellings are documentation vocabulary; the command wire accepts
    // only the canonical snake_case values (ADR 0012).
    assert_eq!(
        parse_autonomy_level("local-merge"),
        Err(ProjectValidationError::AutonomyUnknown)
    );
    assert_eq!(
        parse_autonomy_level("open-pr"),
        Err(ProjectValidationError::AutonomyUnknown)
    );
}

#[test]
fn parse_autonomy_rejects_everything_else() {
    for raw in [
        "AUTO",
        "Open_PR",
        "LocalMerge",
        "",
        "open pr",
        "automatic",
        "local.merge",
        " ask",
        "ask ",
        "\tmind",
    ] {
        assert_eq!(
            parse_autonomy_level(raw),
            Err(ProjectValidationError::AutonomyUnknown),
            "autonomy {raw:?} is not a canonical wire value"
        );
    }
}

#[test]
fn create_defaults_autonomy_to_open_pr_when_absent() {
    let validated = validate_create_project("ACME", "Acme", None).expect("valid create");
    assert_eq!(validated.autonomy, AutonomyLevel::default());
    assert_eq!(validated.autonomy, AutonomyLevel::OpenPr);
}

#[test]
fn create_returns_the_parsed_autonomy() {
    let validated =
        validate_create_project("ACME", "Acme", Some("local_merge")).expect("wire autonomy");
    assert_eq!(validated.autonomy, AutonomyLevel::LocalMerge);
    let validated = validate_create_project("ACME", "Acme", Some("ask")).expect("wire autonomy");
    assert_eq!(validated.autonomy, AutonomyLevel::Ask);
}

// --- Curved base URL normalization ----------------------------------------

#[test]
fn normalize_accepts_and_canonicalizes_https_origins() {
    // Identity.
    assert_eq!(
        normalize_curved_base_url("https://curv3d.duckdns.org").as_deref(),
        Ok("https://curv3d.duckdns.org")
    );
    // Case-insensitive scheme and host, lowercased output.
    assert_eq!(
        normalize_curved_base_url("HTTPS://TRACKER.Example.COM").as_deref(),
        Ok("https://tracker.example.com")
    );
    // A single trailing slash is stripped.
    assert_eq!(
        normalize_curved_base_url("https://tracker.example.com/").as_deref(),
        Ok("https://tracker.example.com")
    );
    // The default https port disappears; custom ports survive.
    assert_eq!(
        normalize_curved_base_url("https://tracker.example.com:443").as_deref(),
        Ok("https://tracker.example.com")
    );
    assert_eq!(
        normalize_curved_base_url("https://tracker.example.com:8443").as_deref(),
        Ok("https://tracker.example.com:8443")
    );
    // Single-label hosts are valid.
    assert_eq!(
        normalize_curved_base_url("https://localhost").as_deref(),
        Ok("https://localhost")
    );
    // Surrounding ASCII whitespace from pastes is trimmed.
    assert_eq!(
        normalize_curved_base_url("  https://tracker.example.com\t").as_deref(),
        Ok("https://tracker.example.com")
    );
}

#[test]
fn normalize_rejects_non_https_structures() {
    for raw in [
        "http://tracker.example.com",
        "ftp://tracker.example.com",
        "tracker.example.com",
        "",
        "   ",
        "https:/tracker.example.com",
        "garbage",
    ] {
        assert_eq!(
            normalize_curved_base_url(raw),
            Err(ProjectValidationError::CurvedBaseUrlInvalid),
            "URL {raw:?} is not an absolute https origin"
        );
    }
}

#[test]
fn normalize_refuses_multibyte_inputs_without_panicking() {
    // Byte offset 8 lands inside a multi-byte character for these inputs:
    // the prefix cut must refuse with a typed error instead of panicking on
    // a non-boundary slice.
    for raw in ["https:\u{1f600}", "https:/\u{e9}x", "HTTPS:/\u{1f600}"] {
        assert_eq!(
            normalize_curved_base_url(raw),
            Err(ProjectValidationError::CurvedBaseUrlInvalid),
            "multibyte input {raw:?} must be refused"
        );
    }
}

#[test]
fn normalize_rejects_userinfo() {
    // Secrets never live in URLs; userinfo fails closed.
    assert_eq!(
        normalize_curved_base_url("https://user:pass@tracker.example.com"),
        Err(ProjectValidationError::CurvedBaseUrlInvalid)
    );
    assert_eq!(
        normalize_curved_base_url("https://@tracker.example.com"),
        Err(ProjectValidationError::CurvedBaseUrlInvalid)
    );
}

#[test]
fn normalize_rejects_invalid_ports() {
    for raw in [
        "https://tracker.example.com:",
        "https://tracker.example.com:0",
        "https://tracker.example.com:0443",
        "https://tracker.example.com:65536",
        "https://tracker.example.com:99999",
        "https://tracker.example.com:abc",
        "https://tracker.example.com:-1",
        "https://tracker.example.com:443:444",
        "https://tracker.example.com:99999999999999999999",
    ] {
        assert_eq!(
            normalize_curved_base_url(raw),
            Err(ProjectValidationError::CurvedBaseUrlInvalid),
            "port form {raw:?} must be refused"
        );
    }
}

#[test]
fn normalize_rejects_invalid_hosts() {
    for raw in [
        "https://",
        "https:///tracker.example.com",
        "https://-tracker.example.com",
        "https://tracker-.example.com",
        "https://tra..cker.example.com",
        "https://.tracker.example.com",
        "https://tracker.example.com.",
        "https://ho st",
        "https://ho\tst",
        "https://h\u{f6}st",
        "https://[::1]",
        "https://track%65r.example.com",
        "https://under_score.example.com",
    ] {
        assert_eq!(
            normalize_curved_base_url(raw),
            Err(ProjectValidationError::CurvedBaseUrlInvalid),
            "host form {raw:?} must be refused"
        );
    }
}

#[test]
fn normalize_rejects_paths_queries_and_fragments() {
    // Origin-form input only: anything beyond an optional trailing slash is
    // refused rather than silently truncated.
    for raw in [
        "https://tracker.example.com/api/v1",
        "https://tracker.example.com/a",
        "https://tracker.example.com//x",
        "https://tracker.example.com?q=1",
        "https://tracker.example.com#frag",
        "https://tracker.example.com:8443/some/path",
    ] {
        assert_eq!(
            normalize_curved_base_url(raw),
            Err(ProjectValidationError::CurvedBaseUrlInvalid),
            "non-origin URL {raw:?} must be refused"
        );
    }
}

// --- Curved binding commands ---------------------------------------------

#[test]
fn curved_project_key_follows_the_project_key_grammar() {
    assert!(
        validate_set_curved_binding(ProjectKind::Standard, "https://tracker.example.com", "TES")
            .is_ok()
    );
    for key in [
        "tes",
        "",
        "T",
        "TESSAKIOS ELEVEN CHARACTERS TOO LONG!!",
        "TE-S",
        "1TE",
        "T\u{e9}s",
    ] {
        assert_eq!(
            validate_set_curved_binding(ProjectKind::Standard, "https://tracker.example.com", key),
            Err(ProjectValidationError::CurvedProjectKeyInvalid),
            "curved key {key:?} violates the grammar"
        );
    }
}

#[test]
fn set_binding_normalizes_the_pair_for_storage() {
    let validated = validate_set_curved_binding(
        ProjectKind::Standard,
        "HTTPS://Tracker.Example.COM:443/",
        "TES",
    )
    .expect("valid binding");
    assert_eq!(
        validated,
        ValidatedCurvedBinding {
            base_url: "https://tracker.example.com".to_string(),
            project_key: "TES".to_string(),
        }
    );
}

#[test]
fn set_binding_on_personal_project_is_locked() {
    let error =
        validate_set_curved_binding(ProjectKind::Personal, "https://tracker.example.com", "TES")
            .expect_err("personal projects cannot bind");
    assert_eq!(
        error,
        ProjectValidationError::PersonalProjectLocked {
            field: "curvedBinding"
        }
    );
    assert_eq!(error.code(), ErrorCode::PersonalProjectLocked);
    assert_eq!(error.field(), Some("curvedBinding"));
}

#[test]
fn clear_binding_locks_personal_but_is_idempotent_elsewhere() {
    assert_eq!(
        validate_clear_curved_binding(ProjectKind::Personal),
        Err(ProjectValidationError::PersonalProjectLocked {
            field: "curvedBinding"
        })
    );
    assert_eq!(validate_clear_curved_binding(ProjectKind::Standard), Ok(()));
}

// --- Update rules -----------------------------------------------------------

#[test]
fn update_allows_personal_name_changes() {
    // The ADR 0012 refusal enumeration covers key/kind/autonomy/binding/
    // default-repo changes on the personal Project, not its display name.
    let validated = validate_update_project(ProjectKind::Personal, Some("My Workspace"), None)
        .expect("personal name change allowed");
    assert_eq!(
        validated,
        ValidatedProjectUpdate {
            name: Some("My Workspace".to_string()),
            autonomy: None,
        }
    );
}

#[test]
fn update_refuses_personal_autonomy_changes() {
    let error =
        validate_update_project(ProjectKind::Personal, None, Some("open_pr")).expect_err("locked");
    assert_eq!(
        error,
        ProjectValidationError::PersonalProjectLocked { field: "autonomy" }
    );
    // The lock wins even when a mutable name rides along.
    let error = validate_update_project(ProjectKind::Personal, Some("Renamed"), Some("ask"))
        .expect_err("locked");
    assert_eq!(
        error,
        ProjectValidationError::PersonalProjectLocked { field: "autonomy" }
    );
}

#[test]
fn update_requires_at_least_one_mutable_field() {
    assert_eq!(
        validate_update_project(ProjectKind::Standard, None, None),
        Err(ProjectValidationError::UpdateRequiresField)
    );
    assert_eq!(
        validate_update_project(ProjectKind::Personal, None, None),
        Err(ProjectValidationError::UpdateRequiresField)
    );
}

#[test]
fn update_validates_provided_fields() {
    let validated = validate_update_project(
        ProjectKind::Standard,
        Some("Acme Refined"),
        Some("local_merge"),
    )
    .expect("valid update");
    assert_eq!(
        validated,
        ValidatedProjectUpdate {
            name: Some("Acme Refined".to_string()),
            autonomy: Some(AutonomyLevel::LocalMerge),
        }
    );
    assert_eq!(
        validate_update_project(ProjectKind::Standard, Some(""), None),
        Err(ProjectValidationError::NameEmpty)
    );
    assert_eq!(
        validate_update_project(ProjectKind::Standard, None, Some("automatic")),
        Err(ProjectValidationError::AutonomyUnknown)
    );
}

// --- Error surface -------------------------------------------------------------

#[test]
fn refusals_map_to_stable_contract_codes() {
    let cases: [(ProjectValidationError, ErrorCode); 7] = [
        (ProjectValidationError::KeyEmpty, ErrorCode::InvalidCommand),
        (
            ProjectValidationError::KeyInvalid,
            ErrorCode::InvalidCommand,
        ),
        (
            ProjectValidationError::KeyReservedPersonal,
            ErrorCode::InvalidCommand,
        ),
        (ProjectValidationError::NameEmpty, ErrorCode::InvalidCommand),
        (
            ProjectValidationError::AutonomyUnknown,
            ErrorCode::InvalidCommand,
        ),
        (
            ProjectValidationError::CurvedBaseUrlInvalid,
            ErrorCode::InvalidCommand,
        ),
        (
            ProjectValidationError::PersonalProjectLocked { field: "autonomy" },
            ErrorCode::PersonalProjectLocked,
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(error.code(), expected, "{error}");
    }
    let encoded = serde_json::to_value(ErrorCode::PersonalProjectLocked).expect("encodes");
    assert_eq!(encoded, serde_json::json!("personal_project_locked"));
}

#[test]
fn details_carry_safe_field_tokens() {
    assert_eq!(
        ProjectValidationError::KeyInvalid.details(),
        Some(tessik_contract::ErrorDetails {
            field: Some("key".to_string()),
            ..tessik_contract::ErrorDetails::default()
        })
    );
    assert_eq!(ProjectValidationError::NameEmpty.field(), Some("name"));
    assert_eq!(
        ProjectValidationError::AutonomyUnknown.field(),
        Some("autonomy")
    );
    assert_eq!(
        ProjectValidationError::CurvedBaseUrlInvalid.field(),
        Some("curvedBaseUrl")
    );
    assert_eq!(
        ProjectValidationError::CurvedProjectKeyInvalid.field(),
        Some("curvedProjectKey")
    );
    assert_eq!(
        ProjectValidationError::PersonalProjectLocked {
            field: "curvedBinding"
        }
        .field(),
        Some("curvedBinding")
    );
    assert_eq!(ProjectValidationError::UpdateRequiresField.field(), None);
    assert_eq!(ProjectValidationError::UpdateRequiresField.details(), None);
}

#[test]
fn messages_are_stable_and_never_echo_input() {
    let injected = "zz-injection-probe";
    let error = validate_create_project(injected, injected, None).expect_err("refused");
    let message = error.message();
    assert!(
        !message.contains(injected),
        "message leaked input: {message}"
    );
    assert_eq!(message, ProjectValidationError::KeyInvalid.message());
    assert_eq!(
        ProjectValidationError::KeyEmpty.message(),
        "project key must not be empty"
    );
    assert_eq!(
        ProjectValidationError::NameEmpty.message(),
        "project name must not be empty"
    );
    assert_eq!(
        ProjectValidationError::PersonalProjectLocked { field: "autonomy" }.message(),
        "personal project is locked: autonomy cannot be changed"
    );
    assert_eq!(
        ProjectValidationError::UpdateRequiresField.message(),
        "project update requires name or autonomy"
    );
}

#[test]
fn display_matches_message_and_error_trait_impls() {
    let error = ProjectValidationError::KeyReservedPersonal;
    assert_eq!(error.to_string(), error.message());
    fn assert_error<E: Error>(_: &E) {}
    assert_error(&error);
}

// --- Canonical invalid fixtures ---------------------------------------------

#[test]
fn invalid_create_fixtures_run_typed_refusals() {
    let cases = [
        ("project_key_empty.json", ProjectValidationError::KeyEmpty),
        (
            "project_key_too_short.json",
            ProjectValidationError::KeyInvalid,
        ),
        (
            "project_key_too_long.json",
            ProjectValidationError::KeyInvalid,
        ),
        (
            "project_key_lowercase.json",
            ProjectValidationError::KeyInvalid,
        ),
        (
            "project_key_digit_first.json",
            ProjectValidationError::KeyInvalid,
        ),
        (
            "project_key_hyphen.json",
            ProjectValidationError::KeyInvalid,
        ),
        (
            "project_key_reserved_personal.json",
            ProjectValidationError::KeyReservedPersonal,
        ),
        ("project_name_empty.json", ProjectValidationError::NameEmpty),
        (
            "project_autonomy_unknown.json",
            ProjectValidationError::AutonomyUnknown,
        ),
        (
            "project_autonomy_prose_alias.json",
            ProjectValidationError::AutonomyUnknown,
        ),
    ];
    for (name, expected) in cases {
        let payload = create_project_from_fixture(name);
        assert_eq!(
            validate_create_project(&payload.key, &payload.name, payload.autonomy.as_deref()),
            Err(expected.clone()),
            "fixture {name} must produce {expected}"
        );
    }
}

#[test]
fn invalid_update_fixtures_run_typed_refusals() {
    let payload = update_project_from_fixture("project_update_empty.json");
    assert_eq!(
        validate_update_project(
            ProjectKind::Standard,
            payload.name.as_deref(),
            payload.autonomy.as_deref()
        ),
        Err(ProjectValidationError::UpdateRequiresField),
        "fixture project_update_empty.json must produce UpdateRequiresField"
    );
}

#[test]
fn invalid_binding_fixtures_run_typed_refusals() {
    let cases = [
        (
            "project_set_curved_binding_http_url.json",
            ProjectValidationError::CurvedBaseUrlInvalid,
        ),
        (
            "project_set_curved_binding_bad_key.json",
            ProjectValidationError::CurvedProjectKeyInvalid,
        ),
        (
            "project_set_curved_binding_userinfo.json",
            ProjectValidationError::CurvedBaseUrlInvalid,
        ),
    ];
    for (name, expected) in cases {
        let payload = set_binding_from_fixture(name);
        assert_eq!(
            validate_set_curved_binding(
                ProjectKind::Standard,
                &payload.curved_base_url,
                &payload.curved_project_key,
            ),
            Err(expected.clone()),
            "fixture {name} must produce {expected}"
        );
    }
}
