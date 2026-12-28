use std::fs;
use std::path::PathBuf;

use tessik_contract::{
    CARD_CHECKS_MAX, CARD_EVIDENCE_TEXT_MAX_BYTES, CARD_PICTURES_MAX, CardAction,
    CardActionAuthoring, CardAuthor, CardAuthoring, CardCheck, CardCheckAuthoring, CardEffect,
    CardEffectRetryTurn, CardEvidence, CardEvidenceAuthoring, CardPicture, CardPictureAuthoring,
    CardPictures, CardPicturesAuthoring, CardStatus, CheckFact, CheckSource, CheckStatus,
};
use tessik_core::{
    CardAuthorScope, CardIds, CardRevisionChange, CardRevisionView, CardValidationError, emit_card,
    parse_card_authoring_json, project_check_facts, revise_card, validate_card_evidence,
    validate_check_fact,
};

const CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
const REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000102";
const TASK_ID: &str = "0190d8f0-0000-7000-8000-000000000004";
const DRONE_ID: &str = "0190d8f0-0000-7000-8000-000000000005";
const REPO_ID: &str = "0190d8f0-0000-7000-8000-000000000310";
const ARTIFACT_BEFORE: &str = "0190d8f0-0000-7000-8000-000000000201";
const ARTIFACT_AFTER: &str = "0190d8f0-0000-7000-8000-000000000202";
const ARTIFACT_LOG: &str = "0190d8f0-0000-7000-8000-000000000203";
const FACT_ID: &str = "0190d8f0-0000-7000-8000-000000000301";
const CUTOFF_ID: &str = "0190d8f0-0000-7000-8000-000000000901";
const CREATED_AT_MS: i64 = 1_790_000_000_000;

fn retry_turn() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

fn ids() -> CardIds {
    CardIds {
        card_id: CARD_ID.to_string(),
        revision_id: REVISION_ID.to_string(),
    }
}

fn authoring() -> CardAuthoring {
    CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Evidence card".to_string(),
        body: "Body".to_string(),
        actions: Vec::new(),
        evidence: None,
    }
}

fn evidence_authoring() -> CardEvidenceAuthoring {
    CardEvidenceAuthoring {
        what_changed: "Changed".to_string(),
        verified: "Verified".to_string(),
        risk: "Low".to_string(),
        not_done: "Nothing".to_string(),
        pictures: CardPicturesAuthoring::default(),
        checks: Vec::new(),
    }
}

fn picture(artifact_id: &str, caption: &str, alt: &str, is_new: Option<bool>) -> CardPicture {
    CardPicture {
        artifact_id: artifact_id.to_string(),
        caption: caption.to_string(),
        alt: alt.to_string(),
        is_new,
    }
}

fn evidence(what_changed: &str, verified: &str, risk: &str, not_done: &str) -> CardEvidence {
    CardEvidence {
        what_changed: what_changed.to_string(),
        verified: verified.to_string(),
        risk: risk.to_string(),
        not_done: not_done.to_string(),
        pictures: CardPictures {
            before: Vec::new(),
            after: Vec::new(),
        },
        checks: Vec::new(),
    }
}

fn check_fact() -> CheckFact {
    CheckFact {
        id: FACT_ID.to_string(),
        repo_id: REPO_ID.to_string(),
        task_id: None,
        drone_id: None,
        commit_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
        source: CheckSource::Local,
        name: "cargo test -p tessik-core".to_string(),
        status: CheckStatus::Passed,
        summary: "All core tests passed".to_string(),
        external_id: None,
        log_artifact_id: Some(ARTIFACT_LOG.to_string()),
        change_ref: None,
        observed_at: "2026-12-20T10:15:30.000Z".to_string(),
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures")
        .join(name)
}

#[test]
fn emit_card_preserves_host_evidence_verbatim_and_maps_picture_and_check_fields() {
    let mut authoring = authoring();
    let mut evidence = evidence_authoring();
    evidence.what_changed = "  Kept spacing\nverbatim  ".to_string();
    evidence.pictures = CardPicturesAuthoring {
        before: vec![CardPictureAuthoring {
            artifact_id: ARTIFACT_BEFORE.to_string(),
            caption: "Before".to_string(),
            alt: "Before alt".to_string(),
            is_new: None,
        }],
        after: vec![CardPictureAuthoring {
            artifact_id: ARTIFACT_AFTER.to_string(),
            caption: "After".to_string(),
            alt: "After alt".to_string(),
            is_new: Some(true),
        }],
    };
    evidence.checks = vec![CardCheckAuthoring {
        name: "cargo test".to_string(),
        status: CheckStatus::Passed,
        summary: Some("ok".to_string()),
        log_artifact_id: Some(ARTIFACT_LOG.to_string()),
    }];
    authoring.evidence = Some(evidence);

    let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
        .expect("host evidence must emit");
    let stored = emitted
        .card
        .evidence
        .as_ref()
        .expect("evidence stored on card");
    assert_eq!(stored.what_changed, "  Kept spacing\nverbatim  ");
    assert_eq!(stored.verified, "Verified");
    assert_eq!(stored.risk, "Low");
    assert_eq!(stored.not_done, "Nothing");
    assert_eq!(
        stored.pictures,
        CardPictures {
            before: vec![picture(ARTIFACT_BEFORE, "Before", "Before alt", None)],
            after: vec![picture(ARTIFACT_AFTER, "After", "After alt", Some(true))],
        }
    );
    assert_eq!(
        stored.checks,
        vec![CardCheck {
            name: "cargo test".to_string(),
            status: CheckStatus::Passed,
            summary: Some("ok".to_string()),
            log_artifact_id: Some(ARTIFACT_LOG.to_string()),
        }]
    );

    let payload = emitted.event_payload();
    let encoded = serde_json::to_value(&payload).expect("payload encodes");
    assert!(encoded.get("evidence").is_none());

    let snapshot = stored.snapshot();
    assert_eq!(snapshot.pictures, stored.pictures);
    assert_eq!(snapshot.checks, stored.checks);
    let encoded_snapshot = serde_json::to_value(&snapshot).expect("snapshot encodes");
    for narrative in ["whatChanged", "verified", "risk", "notDone"] {
        assert!(
            encoded_snapshot.get(narrative).is_none(),
            "snapshot evidence must omit {narrative}"
        );
    }
}

#[test]
fn emit_card_accepts_evidence_at_exact_limits() {
    let max_text = "x".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES);
    let mut authoring = authoring();
    let mut evidence = evidence_authoring();
    evidence.what_changed = max_text.clone();
    evidence.verified = max_text.clone();
    evidence.risk = max_text.clone();
    evidence.not_done = max_text.clone();
    evidence.pictures = CardPicturesAuthoring {
        before: (0..CARD_PICTURES_MAX / 2)
            .map(|_| CardPictureAuthoring {
                artifact_id: ARTIFACT_BEFORE.to_string(),
                caption: max_text.clone(),
                alt: max_text.clone(),
                is_new: None,
            })
            .collect(),
        after: (0..CARD_PICTURES_MAX / 2)
            .map(|_| CardPictureAuthoring {
                artifact_id: ARTIFACT_AFTER.to_string(),
                caption: max_text.clone(),
                alt: max_text.clone(),
                is_new: Some(false),
            })
            .collect(),
    };
    evidence.checks = (0..CARD_CHECKS_MAX)
        .map(|index| {
            let prefix = format!("check-{index}-");
            CardCheckAuthoring {
                name: format!(
                    "{prefix}{}",
                    "n".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES - prefix.len())
                ),
                status: CheckStatus::Passed,
                summary: Some(max_text.clone()),
                log_artifact_id: Some(ARTIFACT_LOG.to_string()),
            }
        })
        .collect();
    authoring.evidence = Some(evidence);

    emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
        .expect("evidence at exact bounds must emit");
}

type EvidenceTextSetter = fn(&mut CardEvidence, &str);

#[test]
fn evidence_text_empty_whitespace_and_oversized_are_refused() {
    let cases: [(&str, EvidenceTextSetter); 4] = [
        ("what_changed", |evidence, value| {
            evidence.what_changed = value.to_string()
        }),
        ("verified", |evidence, value| {
            evidence.verified = value.to_string()
        }),
        ("risk", |evidence, value| evidence.risk = value.to_string()),
        ("not_done", |evidence, value| {
            evidence.not_done = value.to_string()
        }),
    ];
    for (name, set) in cases {
        for blank in ["", "   ", "\n\t "] {
            let mut value = evidence("C", "V", "R", "N");
            set(&mut value, blank);
            assert_eq!(
                validate_card_evidence(&value, CardAuthor::Host),
                Err(CardValidationError::EmptyEvidenceText),
                "{name} blank {blank:?}"
            );
        }

        let mut oversized = evidence("C", "V", "R", "N");
        set(
            &mut oversized,
            &"x".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES + 1),
        );
        assert_eq!(
            validate_card_evidence(&oversized, CardAuthor::Host),
            Err(CardValidationError::EvidenceTextTooLong),
            "{name} oversized ascii"
        );

        // Multi-byte text is measured in bytes, not characters.
        let multibyte = "é".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES / 2 + 1);
        assert!(multibyte.chars().count() <= CARD_EVIDENCE_TEXT_MAX_BYTES);
        assert!(multibyte.len() > CARD_EVIDENCE_TEXT_MAX_BYTES);
        let mut oversized = evidence("C", "V", "R", "N");
        set(&mut oversized, &multibyte);
        assert_eq!(
            validate_card_evidence(&oversized, CardAuthor::Host),
            Err(CardValidationError::EvidenceTextTooLong),
            "{name} oversized multibyte"
        );
    }

    let mut authoring = authoring();
    let mut value = evidence_authoring();
    value.risk = "  ".to_string();
    authoring.evidence = Some(value);
    assert_eq!(
        emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::EmptyEvidenceText
    );
}

#[test]
fn picture_bounds_artifact_ids_and_is_new_rule_are_enforced() {
    let host = CardAuthor::Host;

    let mut value = evidence("C", "V", "R", "N");
    value.pictures.before = vec![picture("not-a-uuid", "Caption", "Alt", None)];
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::InvalidArtifactId)
    );

    for caption in ["", "   ", "\n"] {
        let mut value = evidence("C", "V", "R", "N");
        value.pictures.after = vec![picture(ARTIFACT_AFTER, caption, "Alt", None)];
        assert_eq!(
            validate_card_evidence(&value, host),
            Err(CardValidationError::EmptyPictureCaption)
        );
    }

    let mut value = evidence("C", "V", "R", "N");
    value.pictures.after = vec![picture(
        ARTIFACT_AFTER,
        &"c".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES + 1),
        "Alt",
        None,
    )];
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::PictureCaptionTooLong)
    );

    for alt in ["", "   ", "\t"] {
        let mut value = evidence("C", "V", "R", "N");
        value.pictures.after = vec![picture(ARTIFACT_AFTER, "Caption", alt, None)];
        assert_eq!(
            validate_card_evidence(&value, host),
            Err(CardValidationError::EmptyPictureAlt)
        );
    }

    let mut value = evidence("C", "V", "R", "N");
    value.pictures.after = vec![picture(
        ARTIFACT_AFTER,
        "Caption",
        &"a".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES + 1),
        None,
    )];
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::PictureAltTooLong)
    );

    for is_new in [Some(true), Some(false)] {
        let mut value = evidence("C", "V", "R", "N");
        value.pictures.before = vec![picture(ARTIFACT_BEFORE, "Caption", "Alt", is_new)];
        assert_eq!(
            validate_card_evidence(&value, host),
            Err(CardValidationError::IsNewOnBeforePicture)
        );
    }

    let mut value = evidence("C", "V", "R", "N");
    value.pictures.after = vec![
        picture(ARTIFACT_AFTER, "Caption", "Alt", Some(true)),
        picture(ARTIFACT_AFTER, "Caption", "Alt", Some(false)),
        picture(ARTIFACT_AFTER, "Caption", "Alt", None),
    ];
    validate_card_evidence(&value, host).expect("after pictures may carry isNew");

    let mut value = evidence("C", "V", "R", "N");
    value.pictures.before = (0..CARD_PICTURES_MAX / 2)
        .map(|_| picture(ARTIFACT_BEFORE, "Caption", "Alt", None))
        .collect();
    value.pictures.after = (0..=CARD_PICTURES_MAX / 2)
        .map(|_| picture(ARTIFACT_AFTER, "Caption", "Alt", Some(true)))
        .collect();
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::TooManyPictures)
    );

    let mut authoring = authoring();
    let mut value = evidence_authoring();
    value.pictures.before = vec![CardPictureAuthoring {
        artifact_id: ARTIFACT_BEFORE.to_string(),
        caption: "Before".to_string(),
        alt: "Alt".to_string(),
        is_new: Some(true),
    }];
    authoring.evidence = Some(value);
    assert_eq!(
        emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::IsNewOnBeforePicture
    );
}

#[test]
fn check_bounds_and_checks_author_gate_are_enforced() {
    let host = CardAuthor::Host;
    let mind = CardAuthor::Mind;
    let drone = CardAuthor::Drone;

    let mut value = evidence("C", "V", "R", "N");
    value.checks = (0..=CARD_CHECKS_MAX)
        .map(|index| CardCheck {
            name: format!("check-{index}"),
            status: CheckStatus::Passed,
            summary: None,
            log_artifact_id: None,
        })
        .collect();
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::TooManyChecks)
    );

    for name in ["", "   ", "\n"] {
        let mut value = evidence("C", "V", "R", "N");
        value.checks = vec![CardCheck {
            name: name.to_string(),
            status: CheckStatus::Passed,
            summary: None,
            log_artifact_id: None,
        }];
        assert_eq!(
            validate_card_evidence(&value, host),
            Err(CardValidationError::EmptyCheckName)
        );
    }

    let mut value = evidence("C", "V", "R", "N");
    value.checks = vec![CardCheck {
        name: "n".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES + 1),
        status: CheckStatus::Passed,
        summary: None,
        log_artifact_id: None,
    }];
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::CheckNameTooLong)
    );

    let mut value = evidence("C", "V", "R", "N");
    value.checks = vec![CardCheck {
        name: "ci".to_string(),
        status: CheckStatus::Failed,
        summary: Some("s".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES + 1)),
        log_artifact_id: None,
    }];
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::CheckSummaryTooLong)
    );

    let mut value = evidence("C", "V", "R", "N");
    value.checks = vec![CardCheck {
        name: "ci".to_string(),
        status: CheckStatus::Skipped,
        summary: None,
        log_artifact_id: Some("not-a-uuid".to_string()),
    }];
    assert_eq!(
        validate_card_evidence(&value, host),
        Err(CardValidationError::InvalidLogArtifactId)
    );

    let mut value = evidence("C", "V", "R", "N");
    value.checks = vec![CardCheck {
        name: "ci".to_string(),
        status: CheckStatus::Passed,
        summary: None,
        log_artifact_id: Some(ARTIFACT_LOG.to_string()),
    }];
    validate_card_evidence(&value, host).expect("host may declare checks");
    for author in [mind, drone] {
        assert_eq!(
            validate_card_evidence(&value, author),
            Err(CardValidationError::ChecksNotAllowedForAuthor)
        );
    }
    value.checks.clear();
    validate_card_evidence(&value, mind).expect("mind may carry empty checks");
    validate_card_evidence(&value, drone).expect("drone may carry empty checks");

    let mut authoring = authoring();
    let mut value = evidence_authoring();
    value.checks = vec![CardCheckAuthoring {
        name: "ci".to_string(),
        status: CheckStatus::Passed,
        summary: None,
        log_artifact_id: None,
    }];
    authoring.evidence = Some(value);
    assert_eq!(
        emit_card(&CardAuthorScope::Mind, &authoring, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::ChecksNotAllowedForAuthor
    );
    let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
        .expect("host evidence checks must emit");
    assert_eq!(emitted.card.evidence.expect("stored").checks.len(), 1);
}

#[test]
fn parse_card_authoring_json_strictly_validates_nested_evidence_shape() {
    let valid = r#"{"title":"With evidence","body":"Body","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"before":[],"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","caption":"After","alt":"After alt","isNew":true}]},"checks":[{"name":"ci","status":"passed","summary":"ok","logArtifactId":"0190d8f0-0000-7000-8000-000000000203"}]}}"#;
    let parsed = parse_card_authoring_json(valid).expect("valid evidence JSON parses");
    let evidence = parsed.evidence.expect("evidence parsed");
    assert_eq!(evidence.what_changed, "C");
    assert_eq!(evidence.checks[0].status, CheckStatus::Passed);
    assert_eq!(
        evidence.checks[0].log_artifact_id.as_deref(),
        Some(ARTIFACT_LOG)
    );

    let minimal = parse_card_authoring_json(
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N"}}"#,
    )
    .expect("pictures and checks default to empty");
    let evidence = minimal.evidence.expect("evidence parsed");
    assert!(evidence.pictures.before.is_empty());
    assert!(evidence.checks.is_empty());

    let null_evidence = parse_card_authoring_json(r#"{"title":"T","body":"B","evidence":null}"#)
        .expect("null evidence is treated as absent");
    assert_eq!(null_evidence.evidence, None);

    let unknown_cases = [
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","future":1}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"before":[],"after":[],"future":1}}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","caption":"C","alt":"A","future":1}]}}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","checks":[{"name":"ci","status":"passed","future":1}]}}"#,
    ];
    for json in unknown_cases {
        assert_eq!(
            parse_card_authoring_json(json),
            Err(CardValidationError::UnknownAuthoringField),
            "json: {json}"
        );
    }

    let missing_cases = [
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R"}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","caption":"C"}]}}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","alt":"A"}]}}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","checks":[{"name":"ci"}]}}"#,
    ];
    for json in missing_cases {
        assert_eq!(
            parse_card_authoring_json(json),
            Err(CardValidationError::MissingAuthoringField),
            "json: {json}"
        );
    }

    assert_eq!(
        parse_card_authoring_json(
            r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","checks":[{"name":"ci","status":"flaky"}]}}"#
        ),
        Err(CardValidationError::UnknownCheckStatus)
    );

    for json in [
        r#"{"title":"T","body":"B","evidence":"nope"}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":"nope"}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","checks":"nope"}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","caption":"C","alt":"A","isNew":"yes"}]}}}"#,
    ] {
        assert_eq!(
            parse_card_authoring_json(json),
            Err(CardValidationError::MalformedAuthoring),
            "json: {json}"
        );
    }
}

#[test]
fn revision_replaces_or_retains_evidence_and_refuses_invalid_evidence_atomically() {
    let current_actions = [CardAction {
        id: "reply".to_string(),
        label: "Reply".to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: None,
    }];
    let evidence_a = evidence("Changed A", "Verified A", "Risk A", "Not done A");
    let evidence_b = evidence("Changed B", "Verified B", "Risk B", "Not done B");

    let host_view = CardRevisionView {
        status: CardStatus::Open,
        author: CardAuthor::Host,
        task_id: None,
        drone_id: None,
        title: "Title",
        actions: &current_actions,
        body: "body",
        evidence: Some(&evidence_a),
    };

    let replace = CardRevisionChange {
        title: Some("New title".to_string()),
        body: None,
        actions: None,
        evidence: Some(evidence_b.clone()),
    };
    let plan = revise_card(host_view, &CardAuthorScope::Host, &replace)
        .expect("evidence replacement must plan");
    assert_eq!(plan.title, "New title");
    assert_eq!(plan.evidence, Some(evidence_b.clone()));

    let retain = CardRevisionChange {
        title: None,
        body: None,
        actions: None,
        evidence: None,
    };
    let plan = revise_card(host_view, &CardAuthorScope::Host, &retain)
        .expect("omitted evidence must be retained");
    assert_eq!(plan.evidence, Some(evidence_a.clone()));

    let empty_view = CardRevisionView {
        evidence: None,
        ..host_view
    };
    let plan = revise_card(empty_view, &CardAuthorScope::Host, &retain)
        .expect("absent evidence stays absent");
    assert_eq!(plan.evidence, None);

    let mut invalid = evidence("Changed", "Verified", "Risk", "Not done");
    invalid.risk = "   ".to_string();
    let bad_change = CardRevisionChange {
        title: Some("Valid title".to_string()),
        body: Some("Valid body".to_string()),
        actions: None,
        evidence: Some(invalid),
    };
    assert_eq!(
        revise_card(host_view, &CardAuthorScope::Host, &bad_change),
        Err(CardValidationError::EmptyEvidenceText)
    );

    let mut with_checks = evidence("Changed", "Verified", "Risk", "Not done");
    with_checks.checks = vec![CardCheck {
        name: "ci".to_string(),
        status: CheckStatus::Passed,
        summary: None,
        log_artifact_id: None,
    }];
    let mind_view = CardRevisionView {
        author: CardAuthor::Mind,
        ..host_view
    };
    let mind_change = CardRevisionChange {
        title: None,
        body: None,
        actions: None,
        evidence: Some(with_checks.clone()),
    };
    assert_eq!(
        revise_card(mind_view, &CardAuthorScope::Mind, &mind_change),
        Err(CardValidationError::ChecksNotAllowedForAuthor)
    );

    let host_checks_change = CardRevisionChange {
        title: None,
        body: None,
        actions: None,
        evidence: Some(with_checks),
    };
    let plan = revise_card(host_view, &CardAuthorScope::Host, &host_checks_change)
        .expect("host revision may carry checks");
    assert_eq!(plan.evidence.expect("evidence").checks.len(), 1);

    for status in [CardStatus::Answered, CardStatus::Withdrawn] {
        let view = CardRevisionView {
            status,
            ..host_view
        };
        assert_eq!(
            revise_card(view, &CardAuthorScope::Host, &replace),
            Err(CardValidationError::CardNotOpen)
        );
    }

    let wrong_author_change = CardRevisionChange {
        title: Some("New".to_string()),
        body: None,
        actions: Some(vec![CardActionAuthoring {
            effect: Some(retry_turn()),
            ..CardActionAuthoring {
                id: "retry".to_string(),
                label: "Retry".to_string(),
                default: Some(true),
                danger: None,
                declines: None,
                effect: None,
            }
        }]),
        evidence: None,
    };
    assert_eq!(
        revise_card(host_view, &CardAuthorScope::Mind, &wrong_author_change),
        Err(CardValidationError::NotCardAuthor)
    );
}

#[test]
fn check_fact_validation_and_projection_are_deterministic() {
    let fact = check_fact();
    validate_check_fact(&fact).expect("valid check fact");

    let mut invalid = fact.clone();
    invalid.id = "not-a-uuid".to_string();
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::InvalidCheckFactId)
    );
    let mut invalid = fact.clone();
    invalid.repo_id = "not-a-uuid".to_string();
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::InvalidCheckFactId)
    );
    let mut invalid = fact.clone();
    invalid.task_id = Some("not-a-uuid".to_string());
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::InvalidCheckFactId)
    );
    let mut invalid = fact.clone();
    invalid.drone_id = Some("not-a-uuid".to_string());
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::InvalidCheckFactId)
    );
    let mut invalid = fact.clone();
    invalid.commit_sha = "   ".to_string();
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::EmptyCommitSha)
    );
    let mut invalid = fact.clone();
    invalid.name = " ".to_string();
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::EmptyCheckName)
    );
    let mut invalid = fact.clone();
    invalid.name = "n".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES + 1);
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::CheckNameTooLong)
    );
    let mut invalid = fact.clone();
    invalid.summary = "s".repeat(CARD_EVIDENCE_TEXT_MAX_BYTES + 1);
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::CheckSummaryTooLong)
    );
    let mut invalid = fact.clone();
    invalid.log_artifact_id = Some("not-a-uuid".to_string());
    assert_eq!(
        validate_check_fact(&invalid),
        Err(CardValidationError::InvalidLogArtifactId)
    );

    let mut second = fact.clone();
    second.id = "0190d8f0-0000-7000-8000-000000000302".to_string();
    second.source = CheckSource::Github;
    second.name = "CI / build".to_string();
    second.status = CheckStatus::Failed;
    second.summary = String::new();
    second.external_id = Some("check-run:1".to_string());
    second.change_ref = Some("owner/repo#42".to_string());
    second.task_id = Some(TASK_ID.to_string());
    second.drone_id = Some(DRONE_ID.to_string());

    let projected =
        project_check_facts(&[fact.clone(), second.clone()]).expect("valid facts project");
    assert_eq!(
        projected,
        vec![
            CardCheck {
                name: fact.name.clone(),
                status: CheckStatus::Passed,
                summary: Some(fact.summary.clone()),
                log_artifact_id: Some(ARTIFACT_LOG.to_string()),
            },
            CardCheck {
                name: "CI / build".to_string(),
                status: CheckStatus::Failed,
                summary: None,
                log_artifact_id: Some(ARTIFACT_LOG.to_string()),
            },
        ]
    );

    let raw = fs::read_to_string(fixture_path("check_fact_local.json"))
        .expect("check fact fixture exists");
    let fixture: CheckFact = serde_json::from_str(&raw).expect("fixture decodes");
    let projected = project_check_facts(&[fixture]).expect("fixture fact projects");
    assert_eq!(projected.len(), 1);
    assert_eq!(projected[0].name, "cargo test -p tessik-core");
    assert_eq!(
        projected[0].summary.as_deref(),
        Some("All core tests passed")
    );

    let too_many: Vec<CheckFact> = (0..=CARD_CHECKS_MAX)
        .map(|index| {
            let mut value = fact.clone();
            value.id = format!("0190d8f0-0000-7000-8000-0000000003{index:02}");
            value
        })
        .collect();
    assert_eq!(
        project_check_facts(&too_many),
        Err(CardValidationError::TooManyChecks)
    );
    assert_eq!(
        project_check_facts(&[invalid]),
        Err(CardValidationError::InvalidLogArtifactId)
    );
}
