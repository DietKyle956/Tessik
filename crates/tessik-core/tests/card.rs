use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use tessik_contract::{
    ActorKind, CARD_ACTION_LABEL_MAX_CHARS, CARD_ACTIONS_MAX, CARD_BODY_MAX_BYTES,
    CARD_TITLE_MAX_CHARS, Card, CardAction, CardActionAuthoring, CardAuthor, CardAuthoring,
    CardCreatedPayload, CardEffect, CardEffectOpenProviderSettings, CardEffectRetryTurn,
    CardEffectStartNewSession, CardEffectUseOtherProvider, CardStatus, EventActor, EventRefs,
    ModelRole, Provider, Sequence,
};
use tessik_core::{
    CardAuthorScope, CardIds, CardValidationError, card_actions_reference_cutoff,
    card_effect_cutoff_id, emit_card, emit_card_from_json, frame_action_ids, new_card_id,
    new_card_ids, new_card_revision_id, parse_card_authoring_json,
};
use uuid::Uuid;

const PROJECT_ID: &str = "0190d8f0-0000-7000-8000-000000000003";
const TASK_ID: &str = "0190d8f0-0000-7000-8000-000000000004";
const DRONE_ID: &str = "0190d8f0-0000-7000-8000-000000000005";
const SESSION_ID: &str = "0190d8f0-0000-7000-8000-000000000002";
const CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
const REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000102";
const CUTOFF_ID: &str = "0190d8f0-0000-7000-8000-000000000901";
const CREATED_AT_MS: i64 = 1_790_000_000_000;

fn retry_turn() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

fn open_settings(provider: Provider) -> CardEffect {
    CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings { provider })
}

const SHA256_HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn ids() -> CardIds {
    CardIds {
        card_id: CARD_ID.to_string(),
        revision_id: REVISION_ID.to_string(),
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures/invalid")
        .join(name)
}

fn read_invalid_fixture(name: &str) -> String {
    fs::read_to_string(fixture_path(name))
        .unwrap_or_else(|error| panic!("failed to read fixture {name}: {error}"))
}

fn minimal_authoring(title: &str, body: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: title.to_string(),
        body: body.to_string(),
        actions: Vec::new(),
        evidence: None,
    }
}

fn action(id: &str, label: &str, default: Option<bool>) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default,
        danger: None,
        declines: None,
        effect: None,
    }
}

#[test]
fn host_decision_card_emits_stamped_card_revision_and_event_facts() {
    let authoring = CardAuthoring {
        project_id: Some(PROJECT_ID.to_string()),
        task_id: Some(TASK_ID.to_string()),
        drone_id: Some(DRONE_ID.to_string()),
        session_id: Some(SESSION_ID.to_string()),
        title: "Could not reach DeepSeek".to_string(),
        body: "hello".to_string(),
        actions: vec![
            CardActionAuthoring {
                id: "action_retry".to_string(),
                label: "Try again".to_string(),
                default: None,
                danger: Some(false),
                declines: Some(false),
                effect: Some(retry_turn()),
            },
            CardActionAuthoring {
                id: "action_wait".to_string(),
                label: "Keep waiting".to_string(),
                default: Some(true),
                danger: None,
                declines: None,
                effect: None,
            },
        ],
        evidence: None,
    };

    let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
        .expect("host decision card must emit");

    assert_eq!(emitted.card.id, CARD_ID);
    assert_eq!(emitted.card.project_id.as_deref(), Some(PROJECT_ID));
    assert_eq!(emitted.card.task_id.as_deref(), Some(TASK_ID));
    assert_eq!(emitted.card.drone_id.as_deref(), Some(DRONE_ID));
    assert_eq!(emitted.card.session_id.as_deref(), Some(SESSION_ID));
    assert_eq!(emitted.card.author, CardAuthor::Host);
    assert_eq!(emitted.card.title, "Could not reach DeepSeek");
    assert_eq!(emitted.card.status, CardStatus::Open);
    assert_eq!(emitted.card.current_revision_id, REVISION_ID);
    assert_eq!(emitted.card.created_at_ms, CREATED_AT_MS);
    assert_eq!(emitted.card.updated_at_ms, CREATED_AT_MS);
    assert_eq!(
        emitted.card.actions,
        vec![
            CardAction {
                id: "action_retry".to_string(),
                label: "Try again".to_string(),
                default: None,
                danger: Some(false),
                declines: Some(false),
                effect: Some(retry_turn()),
            },
            CardAction {
                id: "action_wait".to_string(),
                label: "Keep waiting".to_string(),
                default: Some(true),
                danger: None,
                declines: None,
                effect: None,
            },
        ]
    );

    assert_eq!(emitted.revision.revision_id, REVISION_ID);
    assert_eq!(emitted.revision.card_id, CARD_ID);
    assert_eq!(emitted.revision.body, "hello");
    assert_eq!(emitted.revision.sha256, SHA256_HELLO);
    assert_eq!(emitted.revision.revision_number, Sequence::from(1u32));
    assert_eq!(u64::from(emitted.revision.revision_number), 1);
    assert_eq!(emitted.revision.created_at_ms, CREATED_AT_MS);

    let expected_payload = CardCreatedPayload {
        card_id: CARD_ID.to_string(),
        revision_id: REVISION_ID.to_string(),
        title: "Could not reach DeepSeek".to_string(),
        status: CardStatus::Open,
    };
    assert_eq!(emitted.created_payload, expected_payload);
    assert_eq!(emitted.event_payload(), expected_payload);
    assert_eq!(
        emitted.event_actor(),
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(
        emitted.event_refs(),
        EventRefs {
            project_id: Some(PROJECT_ID.to_string()),
            task_id: Some(TASK_ID.to_string()),
            drone_id: Some(DRONE_ID.to_string()),
            card_id: Some(CARD_ID.to_string()),
            session_id: Some(SESSION_ID.to_string()),
            repo_id: None,
        }
    );
}

#[test]
fn mind_note_has_empty_actions_and_emits_with_empty_revision_space() {
    let authoring = minimal_authoring("Plan ready", "");
    let emitted = emit_card(&CardAuthorScope::Mind, &authoring, ids(), CREATED_AT_MS)
        .expect("mind note must emit");

    assert_eq!(emitted.card.author, CardAuthor::Mind);
    assert_eq!(emitted.card.status, CardStatus::Open);
    assert!(emitted.card.actions.is_empty());
    assert_eq!(emitted.revision.body, "");
    assert_eq!(emitted.revision.sha256, SHA256_EMPTY);
    assert_eq!(emitted.event_actor().kind, ActorKind::Mind);
    assert_eq!(emitted.event_refs().card_id.as_deref(), Some(CARD_ID));
    assert!(emitted.event_refs().project_id.is_none());
    assert_eq!(emitted.created_payload.title, "Plan ready");
    assert_eq!(emitted.created_payload.status, CardStatus::Open);
}

#[test]
fn mind_decision_with_effect_free_actions_emits() {
    let mut authoring = minimal_authoring("Pick a branch", "hello");
    authoring.actions = vec![
        action("yes", "Use main", Some(true)),
        CardActionAuthoring {
            declines: Some(true),
            ..action("no", "Keep working", None)
        },
    ];

    let emitted = emit_card(&CardAuthorScope::Mind, &authoring, ids(), CREATED_AT_MS)
        .expect("effect-free mind decision must emit");

    assert_eq!(emitted.card.author, CardAuthor::Mind);
    assert_eq!(emitted.card.actions.len(), 2);
    assert!(
        emitted
            .card
            .actions
            .iter()
            .all(|action| action.effect.is_none())
    );
    assert_eq!(emitted.card.actions[0].default, Some(true));
    assert_eq!(emitted.card.actions[1].declines, Some(true));
    assert_eq!(emitted.revision.sha256, SHA256_HELLO);
}

#[test]
fn drone_card_requires_and_stamps_matching_task_and_drone_scope() {
    let scope = CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    };
    let authoring = CardAuthoring {
        project_id: Some(PROJECT_ID.to_string()),
        task_id: Some(TASK_ID.to_string()),
        drone_id: Some(DRONE_ID.to_string()),
        session_id: None,
        title: "Drone question".to_string(),
        body: "Body".to_string(),
        actions: vec![action("reply", "Reply", Some(true))],
        evidence: None,
    };

    let emitted = emit_card(&scope, &authoring, ids(), CREATED_AT_MS)
        .expect("matching drone scope must emit");

    assert_eq!(emitted.card.author, CardAuthor::Drone);
    assert_eq!(emitted.card.task_id.as_deref(), Some(TASK_ID));
    assert_eq!(emitted.card.drone_id.as_deref(), Some(DRONE_ID));
    assert_eq!(emitted.event_actor().kind, ActorKind::Drone);
    assert_eq!(
        emitted.event_refs(),
        EventRefs {
            project_id: Some(PROJECT_ID.to_string()),
            task_id: Some(TASK_ID.to_string()),
            drone_id: Some(DRONE_ID.to_string()),
            card_id: Some(CARD_ID.to_string()),
            session_id: None,
            repo_id: None,
        }
    );
}

#[test]
fn valid_authoring_json_parses_and_emits() {
    let json = format!(
        r#"{{"projectId":"{PROJECT_ID}","taskId":"{TASK_ID}","droneId":null,"sessionId":"{SESSION_ID}","title":"Check","body":"<p>Body</p>","actions":[{{"id":"action_open","label":"Open Settings","default":true,"danger":false,"declines":false,"effect":{{"type":"open_provider_settings","content":{{"provider":"deepseek"}}}}}}]}}"#
    );
    let authoring = parse_card_authoring_json(&json).expect("valid authoring must parse");
    assert_eq!(authoring.project_id.as_deref(), Some(PROJECT_ID));
    assert_eq!(authoring.task_id.as_deref(), Some(TASK_ID));
    assert_eq!(authoring.drone_id, None);
    assert_eq!(authoring.session_id.as_deref(), Some(SESSION_ID));
    assert_eq!(authoring.actions.len(), 1);
    assert_eq!(
        authoring.actions[0].effect,
        Some(open_settings(Provider::Deepseek))
    );

    let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
        .expect("valid parsed authoring must emit");
    assert_eq!(emitted.card.author, CardAuthor::Host);
    assert_eq!(emitted.card.id, CARD_ID);

    let minimal_json = r#"{"title":"Note","body":""}"#;
    let emitted = emit_card_from_json(&CardAuthorScope::Mind, minimal_json, ids(), CREATED_AT_MS)
        .expect("minimal authoring must parse and emit");
    assert_eq!(emitted.card.author, CardAuthor::Mind);
    assert!(emitted.card.actions.is_empty());
    assert_eq!(emitted.revision.body, "");
}

#[test]
fn all_four_effect_kinds_parse_and_emit_for_host() {
    let effects = [
        (
            "open_provider_settings",
            r#"{"provider":"deepseek"}"#.to_string(),
            open_settings(Provider::Deepseek),
        ),
        (
            "retry_turn",
            format!(r#"{{"cutoffId":"{CUTOFF_ID}"}}"#),
            retry_turn(),
        ),
        (
            "use_other_provider",
            format!(r#"{{"targetRole":"drone","provider":"zai","cutoffId":"{CUTOFF_ID}"}}"#),
            CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                target_role: ModelRole::Drone,
                provider: Provider::Zai,
                cutoff_id: Some(CUTOFF_ID.to_string()),
            }),
        ),
        (
            "start_new_session",
            format!(r#"{{"cutoffId":"{CUTOFF_ID}"}}"#),
            CardEffect::StartNewSession(CardEffectStartNewSession {
                cutoff_id: CUTOFF_ID.to_string(),
            }),
        ),
    ];
    for (wire, content, effect) in effects {
        let json = format!(
            r#"{{"title":"T","body":"B","actions":[{{"id":"a","label":"A","default":true,"effect":{{"type":"{wire}","content":{content}}}}}]}}"#
        );
        let authoring = parse_card_authoring_json(&json)
            .unwrap_or_else(|error| panic!("effect {wire} must parse: {error}"));
        assert_eq!(authoring.actions[0].effect, Some(effect.clone()));
        let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
            .unwrap_or_else(|error| panic!("effect {wire} must emit: {error}"));
        assert_eq!(emitted.card.actions[0].effect, Some(effect));
    }
}

#[test]
fn schema_refused_fixtures_return_typed_parse_errors() {
    let cases = [
        (
            "card_missing_title.json",
            CardValidationError::MissingAuthoringField,
        ),
        (
            "card_note_with_actions.json",
            CardValidationError::UnknownAuthoringField,
        ),
        (
            "card_unknown_effect.json",
            CardValidationError::UnknownEffectKind,
        ),
        (
            "card_unknown_flag.json",
            CardValidationError::UnknownAuthoringField,
        ),
        (
            "card_caller_author.json",
            CardValidationError::UnknownAuthoringField,
        ),
        (
            "card_evidence_missing_text.json",
            CardValidationError::MissingAuthoringField,
        ),
        (
            "card_evidence_picture_missing_alt.json",
            CardValidationError::MissingAuthoringField,
        ),
        (
            "card_evidence_picture_missing_caption.json",
            CardValidationError::MissingAuthoringField,
        ),
        (
            "card_evidence_unknown_check_status.json",
            CardValidationError::UnknownCheckStatus,
        ),
        (
            "card_evidence_unknown_field.json",
            CardValidationError::UnknownAuthoringField,
        ),
        (
            "card_evidence_picture_unknown_field.json",
            CardValidationError::UnknownAuthoringField,
        ),
        (
            "card_evidence_check_unknown_field.json",
            CardValidationError::UnknownAuthoringField,
        ),
    ];

    for (name, expected) in cases {
        let raw = read_invalid_fixture(name);
        assert_eq!(
            parse_card_authoring_json(&raw),
            Err(expected),
            "unexpected parse result for {name}"
        );
        assert_eq!(
            emit_card_from_json(&CardAuthorScope::Host, &raw, ids(), CREATED_AT_MS).unwrap_err(),
            expected,
            "emit_card_from_json must propagate parse error for {name}"
        );
    }
}

#[test]
fn semantic_refused_fixtures_parse_then_fail_emit_with_typed_errors() {
    let drone_scope = CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    };
    let cases: [(&str, &CardAuthorScope, CardValidationError); 25] = [
        (
            "card_oversized_title.json",
            &CardAuthorScope::Host,
            CardValidationError::TitleTooLong,
        ),
        (
            "card_oversized_body.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyTooLong,
        ),
        (
            "card_duplicate_action_ids.json",
            &CardAuthorScope::Host,
            CardValidationError::DuplicateActionId,
        ),
        (
            "card_zero_defaults.json",
            &CardAuthorScope::Host,
            CardValidationError::InvalidDefaultCount,
        ),
        (
            "card_multiple_defaults.json",
            &CardAuthorScope::Host,
            CardValidationError::InvalidDefaultCount,
        ),
        (
            "card_too_many_actions.json",
            &CardAuthorScope::Host,
            CardValidationError::TooManyActions,
        ),
        (
            "card_oversized_label.json",
            &CardAuthorScope::Host,
            CardValidationError::LabelTooLong,
        ),
        (
            "card_agent_effect.json",
            &CardAuthorScope::Mind,
            CardValidationError::EffectNotAllowedForAuthor,
        ),
        (
            "card_invalid_drone_scope.json",
            &drone_scope,
            CardValidationError::InvalidDroneScope,
        ),
        (
            "card_disallowed_svg_media.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyMediaNotAllowed,
        ),
        (
            "card_disallowed_html_media.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyMediaNotAllowed,
        ),
        (
            "card_disallowed_xml_media.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyMediaNotAllowed,
        ),
        (
            "card_disallowed_pdf_media.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyMediaNotAllowed,
        ),
        (
            "card_disallowed_audio_media.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyMediaNotAllowed,
        ),
        (
            "card_disallowed_video_media.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyMediaNotAllowed,
        ),
        (
            "card_disallowed_font_media.json",
            &CardAuthorScope::Host,
            CardValidationError::BodyMediaNotAllowed,
        ),
        (
            "card_external_media.json",
            &CardAuthorScope::Host,
            CardValidationError::ExternalBodyReference,
        ),
        (
            "card_external_script.json",
            &CardAuthorScope::Host,
            CardValidationError::ExternalBodyReference,
        ),
        (
            "card_too_many_scripts.json",
            &CardAuthorScope::Host,
            CardValidationError::TooManyBodyScripts,
        ),
        (
            "card_evidence_empty_text.json",
            &CardAuthorScope::Host,
            CardValidationError::EmptyEvidenceText,
        ),
        (
            "card_evidence_oversized_text.json",
            &CardAuthorScope::Host,
            CardValidationError::EvidenceTextTooLong,
        ),
        (
            "card_evidence_is_new_on_before.json",
            &CardAuthorScope::Host,
            CardValidationError::IsNewOnBeforePicture,
        ),
        (
            "card_evidence_too_many_pictures.json",
            &CardAuthorScope::Host,
            CardValidationError::TooManyPictures,
        ),
        (
            "card_evidence_too_many_checks.json",
            &CardAuthorScope::Host,
            CardValidationError::TooManyChecks,
        ),
        (
            "card_evidence_agent_checks.json",
            &CardAuthorScope::Mind,
            CardValidationError::ChecksNotAllowedForAuthor,
        ),
    ];

    for (name, scope, expected) in cases {
        let raw = read_invalid_fixture(name);
        let authoring = parse_card_authoring_json(&raw)
            .unwrap_or_else(|error| panic!("{name} must parse before core validation: {error}"));
        let error = emit_card(scope, &authoring, ids(), CREATED_AT_MS)
            .expect_err("core-invalid fixture must be refused");
        assert_eq!(error, expected, "unexpected emit error for {name}");
    }
}

#[test]
fn strict_parse_refuses_unknown_fields_missing_fields_and_wrong_types() {
    let unknown_top_level = [
        r#"{"title":"T","body":"B","futureField":1}"#,
        r#"{"title":"T","body":"B","author":"host"}"#,
        r#"{"title":"T","body":"B","kind":"note"}"#,
        r#"{"title":"T","body":"B","note":true}"#,
    ];
    for json in unknown_top_level {
        assert_eq!(
            parse_card_authoring_json(json),
            Err(CardValidationError::UnknownAuthoringField),
            "json: {json}"
        );
    }

    let json = r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"urgent":true}]}"#;
    assert_eq!(
        parse_card_authoring_json(json),
        Err(CardValidationError::UnknownAuthoringField),
        "json: {json}"
    );

    assert_eq!(
        parse_card_authoring_json(
            r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"type":"future_effect","content":{}}}]}"#
        ),
        Err(CardValidationError::UnknownEffectKind)
    );

    for json in [
        r#"{"body":"Missing title"}"#,
        r#"{"title":"Missing body"}"#,
        r#"{"title":"T","body":"B","actions":[{"label":"Missing id"}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a"}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","effect":{}}]}"#,
    ] {
        assert_eq!(
            parse_card_authoring_json(json),
            Err(CardValidationError::MissingAuthoringField),
            "json: {json}"
        );
    }

    for json in [
        r#"{not json"#,
        r#"[]"#,
        r#""text""#,
        r#"{"title":5,"body":"B"}"#,
        r#"{"title":"T","body":"B","actions":"nope"}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":"yes"}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","effect":"nope"}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","effect":{"type":1}}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","effect":{"type":"retry_turn","content":"nope"}}]}"#,
    ] {
        assert_eq!(
            parse_card_authoring_json(json),
            Err(CardValidationError::MalformedAuthoring),
            "json: {json}"
        );
    }

    let null_effect = parse_card_authoring_json(
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":null}]}"#,
    )
    .expect("explicit null effect is treated as absent");
    assert_eq!(null_effect.actions[0].effect, None);
}

#[test]
fn strict_parse_requires_exact_effect_wire_shape_and_payload_fields() {
    let parse_effect = |effect: &str| {
        parse_card_authoring_json(&format!(
            r#"{{"title":"T","body":"B","actions":[{{"id":"a","label":"A","default":true,"effect":{effect}}}]}}"#
        ))
    };

    let cases = [
        (
            r#"{"type":"open_provider_settings","content":{"provider":"deepseek"}}"#.to_string(),
            open_settings(Provider::Deepseek),
        ),
        (
            format!(r#"{{"type":"retry_turn","content":{{"cutoffId":"{CUTOFF_ID}"}}}}"#),
            retry_turn(),
        ),
        (
            format!(
                r#"{{"type":"use_other_provider","content":{{"targetRole":"drone","provider":"zai","cutoffId":"{CUTOFF_ID}"}}}}"#
            ),
            CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                target_role: ModelRole::Drone,
                provider: Provider::Zai,
                cutoff_id: Some(CUTOFF_ID.to_string()),
            }),
        ),
        (
            format!(r#"{{"type":"start_new_session","content":{{"cutoffId":"{CUTOFF_ID}"}}}}"#),
            CardEffect::StartNewSession(CardEffectStartNewSession {
                cutoff_id: CUTOFF_ID.to_string(),
            }),
        ),
    ];
    for (effect_json, expected) in cases {
        let parsed = parse_effect(&effect_json)
            .unwrap_or_else(|error| panic!("effect {effect_json} must parse: {error}"));
        assert_eq!(parsed.actions[0].effect, Some(expected));
    }

    assert_eq!(
        parse_effect(r#"{"type":"future_effect","content":{}}"#),
        Err(CardValidationError::UnknownEffectKind)
    );
    for json in [
        r#"{"content":{"provider":"deepseek"}}"#,
        r#"{"type":"open_provider_settings"}"#,
        r#"{"type":"retry_turn"}"#,
        r#"{"type":"use_other_provider"}"#,
        r#"{"type":"start_new_session"}"#,
        r#"{"type":"open_provider_settings","content":{}}"#,
        r#"{"type":"retry_turn","content":{}}"#,
        r#"{"type":"start_new_session","content":{}}"#,
        r#"{"type":"use_other_provider","content":{"provider":"zai","cutoffId":"id"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","cutoffId":"id"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","provider":"zai"}}"#,
    ] {
        assert_eq!(
            parse_effect(json),
            Err(CardValidationError::MissingAuthoringField),
            "effect: {json}"
        );
    }

    for json in [
        r#"{"type":"retry_turn","content":{"cutoffId":"id"},"future":1}"#,
        r#"{"type":"retry_turn","content":{"cutoffId":"id","extra":1}}"#,
        r#"{"type":"open_provider_settings","content":{"provider":"deepseek","extra":1}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","provider":"zai","cutoffId":"id","extra":1}}"#,
        r#"{"type":"start_new_session","content":{"cutoffId":"id","extra":1}}"#,
    ] {
        assert_eq!(
            parse_effect(json),
            Err(CardValidationError::UnknownAuthoringField),
            "effect: {json}"
        );
    }

    for json in [
        r#"{"type":"retry_turn","content":null}"#,
        r#"{"type":"retry_turn","content":[]}"#,
        r#"{"type":"retry_turn","content":{"cutoffId":7}}"#,
        r#"{"type":"open_provider_settings","content":{"provider":7}}"#,
        r#"{"type":"open_provider_settings","content":{"provider":"local"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":7,"provider":"zai","cutoffId":"id"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"unknown","provider":"zai","cutoffId":"id"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","provider":7,"cutoffId":"id"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","provider":"unknown","cutoffId":"id"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","provider":"zai","cutoffId":7}}"#,
        r#"{"type":"start_new_session","content":{"cutoffId":7}}"#,
    ] {
        assert_eq!(
            parse_effect(json),
            Err(CardValidationError::MalformedAuthoring),
            "effect: {json}"
        );
    }
}

#[test]
fn effect_cutoff_ids_require_valid_uuids() {
    let cutoff_effects = |cutoff_id: &str| {
        [
            CardEffect::RetryTurn(CardEffectRetryTurn {
                cutoff_id: cutoff_id.to_string(),
            }),
            CardEffect::StartNewSession(CardEffectStartNewSession {
                cutoff_id: cutoff_id.to_string(),
            }),
            CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                target_role: ModelRole::Mind,
                provider: Provider::Deepseek,
                cutoff_id: Some(cutoff_id.to_string()),
            }),
        ]
    };

    let action_for = |effect: CardEffect| CardActionAuthoring {
        id: "action".to_string(),
        label: "Action".to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: Some(effect),
    };

    for cutoff_id in [
        "",
        "   ",
        "not-a-uuid",
        "0190d8f0-0000-7000-8000-00000000090Z",
    ] {
        for effect in cutoff_effects(cutoff_id) {
            let authoring = CardAuthoring {
                actions: vec![action_for(effect)],
                ..minimal_authoring("Title", "Body")
            };
            assert_eq!(
                emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS),
                Err(CardValidationError::InvalidEffectCutoffId),
                "cutoff id {cutoff_id:?} must be refused"
            );
        }
    }

    for effect in cutoff_effects(CUTOFF_ID) {
        let authoring = CardAuthoring {
            actions: vec![action_for(effect)],
            ..minimal_authoring("Title", "Body")
        };
        emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
            .expect("valid UUID cutoff id must emit");
    }

    for cutoff_id in ["", "   ", "id", "not-a-uuid"] {
        let json_effects = [
            format!(r#"{{"type":"retry_turn","content":{{"cutoffId":"{cutoff_id}"}}}}"#),
            format!(r#"{{"type":"start_new_session","content":{{"cutoffId":"{cutoff_id}"}}}}"#),
            format!(
                r#"{{"type":"use_other_provider","content":{{"targetRole":"mind","provider":"deepseek","cutoffId":"{cutoff_id}"}}}}"#
            ),
        ];
        for effect in json_effects {
            let json = format!(
                r#"{{"title":"T","body":"B","actions":[{{"id":"a","label":"A","default":true,"effect":{effect}}}]}}"#
            );
            assert_eq!(
                parse_card_authoring_json(&json),
                Err(CardValidationError::MalformedAuthoring),
                "cutoff id {cutoff_id:?} must be refused: {json}"
            );
        }
    }

    for effect in [
        format!(r#"{{"type":"retry_turn","content":{{"cutoffId":"{CUTOFF_ID}"}}}}"#),
        format!(r#"{{"type":"start_new_session","content":{{"cutoffId":"{CUTOFF_ID}"}}}}"#),
        format!(
            r#"{{"type":"use_other_provider","content":{{"targetRole":"mind","provider":"deepseek","cutoffId":"{CUTOFF_ID}"}}}}"#
        ),
    ] {
        let json = format!(
            r#"{{"title":"T","body":"B","actions":[{{"id":"a","label":"A","default":true,"effect":{effect}}}]}}"#
        );
        parse_card_authoring_json(&json).expect("valid UUID cutoff id must parse");
    }
}

#[test]
fn null_cutoff_use_other_provider_emits_without_cutoff_reference() {
    let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::SpecialCircumstances,
        provider: Provider::Zai,
        cutoff_id: None,
    });
    assert_eq!(card_effect_cutoff_id(&effect), None);

    let action = CardAction {
        id: "review".to_string(),
        label: "Review".to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: Some(effect.clone()),
    };
    assert!(
        !card_actions_reference_cutoff(std::slice::from_ref(&action), CUTOFF_ID),
        "a null-cutoff action must not reference any cutoff"
    );

    let authoring = CardAuthoring {
        actions: vec![CardActionAuthoring {
            id: "review".to_string(),
            label: "Review".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(effect.clone()),
        }],
        ..minimal_authoring("Review", "Body")
    };
    let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), CREATED_AT_MS)
        .expect("null-cutoff use other provider must emit");
    assert_eq!(emitted.card.actions[0].effect, Some(effect));

    // A string cutoff id still extracts and references the cutoff.
    let referenced = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::SpecialCircumstances,
        provider: Provider::Zai,
        cutoff_id: Some(CUTOFF_ID.to_string()),
    });
    assert_eq!(card_effect_cutoff_id(&referenced), Some(CUTOFF_ID));
    let referencing_action = CardAction {
        id: "review".to_string(),
        label: "Review".to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: Some(referenced),
    };
    assert!(card_actions_reference_cutoff(
        std::slice::from_ref(&referencing_action),
        CUTOFF_ID
    ));
}

#[test]
fn authoring_accepts_null_cutoff_only_for_use_other_provider() {
    let json = r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"type":"use_other_provider","content":{"targetRole":"special_circumstances","provider":"zai","cutoffId":null}}}]}"#
        .to_string();
    let parsed = parse_card_authoring_json(&json)
        .unwrap_or_else(|error| panic!("null cutoffId must parse: {error}"));
    assert_eq!(
        parsed.actions[0].effect,
        Some(CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::SpecialCircumstances,
            provider: Provider::Zai,
            cutoff_id: None,
        }))
    );
    emit_card_from_json(&CardAuthorScope::Host, &json, ids(), CREATED_AT_MS)
        .expect("host card with null cutoffId must emit");

    // The cutoffId key stays required even when null is allowed.
    let missing_cutoff = r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"type":"use_other_provider","content":{"targetRole":"special_circumstances","provider":"zai"}}}]}"#
        .to_string();
    assert_eq!(
        parse_card_authoring_json(&missing_cutoff),
        Err(CardValidationError::MissingAuthoringField),
        "use_other_provider must refuse a missing cutoffId key"
    );

    // retry_turn and start_new_session keep requiring a non-null cutoffId.
    for wire in ["retry_turn", "start_new_session"] {
        let json = format!(
            r#"{{"title":"T","body":"B","actions":[{{"id":"a","label":"A","default":true,"effect":{{"type":"{wire}","content":{{"cutoffId":null}}}}}}]}}"#
        );
        assert_eq!(
            parse_card_authoring_json(&json),
            Err(CardValidationError::MalformedAuthoring),
            "{wire} must refuse a null cutoffId"
        );
    }
}

#[test]
fn title_body_label_and_action_bounds_are_enforced() {
    let host = CardAuthorScope::Host;

    for title in ["", "   "] {
        let error = emit_card(
            &host,
            &minimal_authoring(title, "Body"),
            ids(),
            CREATED_AT_MS,
        )
        .unwrap_err();
        assert_eq!(error, CardValidationError::EmptyTitle);
    }

    let max_title = "é".repeat(CARD_TITLE_MAX_CHARS);
    assert_eq!(max_title.chars().count(), CARD_TITLE_MAX_CHARS);
    emit_card(
        &host,
        &minimal_authoring(&max_title, "Body"),
        ids(),
        CREATED_AT_MS,
    )
    .expect("title at char limit must emit");
    let too_long_title = "é".repeat(CARD_TITLE_MAX_CHARS + 1);
    assert_eq!(
        emit_card(
            &host,
            &minimal_authoring(&too_long_title, "Body"),
            ids(),
            CREATED_AT_MS,
        )
        .unwrap_err(),
        CardValidationError::TitleTooLong
    );

    let max_body = "é".repeat(CARD_BODY_MAX_BYTES / 2);
    assert_eq!(max_body.len(), CARD_BODY_MAX_BYTES);
    emit_card(
        &host,
        &minimal_authoring("T", &max_body),
        ids(),
        CREATED_AT_MS,
    )
    .expect("body at byte limit must emit");
    let too_long_body = format!("{max_body}x");
    assert_eq!(too_long_body.len(), CARD_BODY_MAX_BYTES + 1);
    assert_eq!(
        emit_card(
            &host,
            &minimal_authoring("T", &too_long_body),
            ids(),
            CREATED_AT_MS,
        )
        .unwrap_err(),
        CardValidationError::BodyTooLong
    );

    let mut empty_id = minimal_authoring("T", "B");
    empty_id.actions = vec![action("   ", "Label", Some(true))];
    assert_eq!(
        emit_card(&host, &empty_id, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::EmptyActionId
    );

    let mut empty_label = minimal_authoring("T", "B");
    empty_label.actions = vec![action("a", "  ", Some(true))];
    assert_eq!(
        emit_card(&host, &empty_label, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::EmptyLabel
    );

    let max_label = "é".repeat(CARD_ACTION_LABEL_MAX_CHARS);
    let mut ok_label = minimal_authoring("T", "B");
    ok_label.actions = vec![action("a", &max_label, Some(true))];
    emit_card(&host, &ok_label, ids(), CREATED_AT_MS).expect("label at char limit must emit");
    let mut long_label = minimal_authoring("T", "B");
    long_label.actions = vec![action(
        "a",
        &"é".repeat(CARD_ACTION_LABEL_MAX_CHARS + 1),
        Some(true),
    )];
    assert_eq!(
        emit_card(&host, &long_label, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::LabelTooLong
    );

    for label in ["Line\nBreak", "Tab\there", "Bell\u{0007}"] {
        let mut invalid = minimal_authoring("T", "B");
        invalid.actions = vec![action("a", label, Some(true))];
        assert_eq!(
            emit_card(&host, &invalid, ids(), CREATED_AT_MS).unwrap_err(),
            CardValidationError::InvalidLabelText,
            "label: {label:?}"
        );
    }

    let mut unicode_label = minimal_authoring("T", "B");
    unicode_label.actions = vec![action("a", "Oui, café 日本", Some(true))];
    emit_card(&host, &unicode_label, ids(), CREATED_AT_MS)
        .expect("ordinary Unicode labels must remain valid");
}

#[test]
fn frame_action_ids_excludes_effect_bearing_actions_and_preserves_order() {
    let actions = vec![
        CardAction {
            id: "reply".to_string(),
            label: "Reply".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: None,
        },
        CardAction {
            id: "retry".to_string(),
            label: "Retry".to_string(),
            default: Some(true),
            danger: Some(false),
            declines: None,
            effect: Some(retry_turn()),
        },
        CardAction {
            id: "choose".to_string(),
            label: "Choose".to_string(),
            default: None,
            danger: None,
            declines: Some(true),
            effect: None,
        },
        CardAction {
            id: "settings".to_string(),
            label: "Settings".to_string(),
            default: None,
            danger: None,
            declines: None,
            effect: Some(open_settings(Provider::Zai)),
        },
    ];
    assert_eq!(
        frame_action_ids(&actions),
        vec!["reply".to_string(), "choose".to_string()]
    );
}

#[test]
fn frame_action_ids_for_notes_and_empty_actions_is_empty() {
    let note = Card {
        id: CARD_ID.to_string(),
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        author: CardAuthor::Mind,
        title: "Note".to_string(),
        status: CardStatus::Open,
        current_revision_id: REVISION_ID.to_string(),
        actions: Vec::new(),
        evidence: None,
        read_at: None,
        answered_at: None,
        withdrawn_at: None,
        created_at: "2026-12-20T00:00:00.000Z".to_string(),
        updated_at: "2026-12-20T00:00:00.000Z".to_string(),
    };
    assert!(frame_action_ids(&note.actions).is_empty());
    assert!(frame_action_ids(&[]).is_empty());
}

#[test]
fn action_ids_defaults_and_effect_author_gates_are_enforced() {
    let host = CardAuthorScope::Host;
    let mind = CardAuthorScope::Mind;
    let drone = CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    };

    let mut duplicate = minimal_authoring("T", "B");
    duplicate.actions = vec![
        action("same", "One", Some(true)),
        action("same", "Two", None),
    ];
    assert_eq!(
        emit_card(&host, &duplicate, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::DuplicateActionId
    );

    for actions in [
        vec![action("one", "One", None), action("two", "Two", None)],
        vec![
            action("one", "One", Some(true)),
            action("two", "Two", Some(true)),
        ],
        vec![action("one", "One", Some(false))],
    ] {
        let mut invalid = minimal_authoring("T", "B");
        invalid.actions = actions;
        assert_eq!(
            emit_card(&host, &invalid, ids(), CREATED_AT_MS).unwrap_err(),
            CardValidationError::InvalidDefaultCount
        );
    }

    let mut max_actions = minimal_authoring("T", "B");
    max_actions.actions = (0..CARD_ACTIONS_MAX)
        .map(|index| {
            action(
                &format!("a{index}"),
                &format!("Action {index}"),
                (index == 0).then_some(true),
            )
        })
        .collect();
    emit_card(&host, &max_actions, ids(), CREATED_AT_MS)
        .expect("four actions with one default must emit");

    let mut too_many = minimal_authoring("T", "B");
    too_many.actions = (0..=CARD_ACTIONS_MAX)
        .map(|index| {
            action(
                &format!("a{index}"),
                &format!("Action {index}"),
                (index == 0).then_some(true),
            )
        })
        .collect();
    assert_eq!(
        emit_card(&host, &too_many, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::TooManyActions
    );

    let mut with_effect = minimal_authoring("T", "B");
    with_effect.actions = vec![CardActionAuthoring {
        effect: Some(retry_turn()),
        ..action("retry", "Try again", Some(true))
    }];
    assert_eq!(
        emit_card(&mind, &with_effect, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::EffectNotAllowedForAuthor
    );

    let mut scoped_effect = with_effect.clone();
    scoped_effect.task_id = Some(TASK_ID.to_string());
    scoped_effect.drone_id = Some(DRONE_ID.to_string());
    assert_eq!(
        emit_card(&drone, &scoped_effect, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::EffectNotAllowedForAuthor
    );

    let mut scoped_effect_free = scoped_effect;
    scoped_effect_free.actions = vec![action("reply", "Reply", Some(true))];
    let emitted = emit_card(&drone, &scoped_effect_free, ids(), CREATED_AT_MS)
        .expect("effect-free drone action must emit");
    assert_eq!(emitted.card.author, CardAuthor::Drone);
}

#[test]
fn scope_references_drone_scope_ids_and_timestamps_are_validated() {
    let host = CardAuthorScope::Host;
    for (field, value) in [
        ("projectId", ""),
        ("taskId", "not-a-uuid"),
        ("droneId", "123"),
        ("sessionId", "0190d8f0-0000-7000-8000-00000000000g"),
    ] {
        let json = format!(r#"{{"title":"T","body":"B","{field}":"{value}"}}"#);
        let authoring = parse_card_authoring_json(&json).expect("parse ignores scope content");
        assert_eq!(
            emit_card(&host, &authoring, ids(), CREATED_AT_MS).unwrap_err(),
            CardValidationError::InvalidScopeReference,
            "{field}={value:?}"
        );
    }

    let drone = CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    };
    let mismatch_cases = [
        CardAuthoring {
            task_id: None,
            drone_id: Some(DRONE_ID.to_string()),
            ..minimal_authoring("T", "B")
        },
        CardAuthoring {
            task_id: Some(TASK_ID.to_string()),
            drone_id: None,
            ..minimal_authoring("T", "B")
        },
        CardAuthoring {
            task_id: Some(PROJECT_ID.to_string()),
            drone_id: Some(DRONE_ID.to_string()),
            ..minimal_authoring("T", "B")
        },
        CardAuthoring {
            task_id: Some(TASK_ID.to_string()),
            drone_id: Some(PROJECT_ID.to_string()),
            ..minimal_authoring("T", "B")
        },
    ];
    for authoring in mismatch_cases {
        assert_eq!(
            emit_card(&drone, &authoring, ids(), CREATED_AT_MS).unwrap_err(),
            CardValidationError::InvalidDroneScope
        );
    }

    let invalid_scope = CardAuthorScope::Drone {
        task_id: "not-a-uuid".to_string(),
        drone_id: DRONE_ID.to_string(),
    };
    let matching = CardAuthoring {
        task_id: Some(TASK_ID.to_string()),
        drone_id: Some(DRONE_ID.to_string()),
        ..minimal_authoring("T", "B")
    };
    assert_eq!(
        emit_card(&invalid_scope, &matching, ids(), CREATED_AT_MS).unwrap_err(),
        CardValidationError::InvalidScopeReference
    );

    assert_eq!(
        emit_card(&host, &minimal_authoring("T", "B"), ids(), -1).unwrap_err(),
        CardValidationError::InvalidTimestamp
    );
    emit_card(&host, &minimal_authoring("T", "B"), ids(), 0).expect("zero timestamp is valid");

    let invalid_ids = [
        CardIds {
            card_id: String::new(),
            revision_id: REVISION_ID.to_string(),
        },
        CardIds {
            card_id: "not-a-uuid".to_string(),
            revision_id: REVISION_ID.to_string(),
        },
        CardIds {
            card_id: CARD_ID.to_string(),
            revision_id: "not-a-uuid".to_string(),
        },
    ];
    for invalid in invalid_ids {
        assert_eq!(
            emit_card(&host, &minimal_authoring("T", "B"), invalid, CREATED_AT_MS).unwrap_err(),
            CardValidationError::InvalidIds
        );
    }
}

#[test]
fn wire_decoding_ignores_unknown_fields_while_authoring_parse_is_strict() {
    let card_json = format!(
        r#"{{"id":"{CARD_ID}","projectId":null,"taskId":null,"droneId":null,"sessionId":null,"author":"host","title":"T","status":"open","currentRevisionId":"{REVISION_ID}","actions":[{{"id":"a","label":"A","default":true,"urgent":true}}],"readAt":null,"answeredAt":null,"withdrawnAt":null,"createdAt":"2026-12-16T16:50:20.617Z","updatedAt":"2026-12-16T16:50:20.617Z","futureField":1}}"#
    );
    let card: Card = serde_json::from_str(&card_json).expect("wire Card decoding ignores unknowns");
    assert_eq!(card.id, CARD_ID);
    assert_eq!(card.actions[0].id, "a");

    assert_eq!(
        parse_card_authoring_json(
            r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"urgent":true}]}"#
        ),
        Err(CardValidationError::UnknownAuthoringField)
    );
    assert_eq!(
        parse_card_authoring_json(r#"{"title":"T","body":"B","futureField":1}"#),
        Err(CardValidationError::UnknownAuthoringField)
    );
}

#[test]
fn new_card_id_helpers_produce_unique_uuidv7_strings() {
    let mut seen = BTreeSet::new();
    for _ in 0..64 {
        let base = new_card_id();
        let revision = new_card_revision_id();
        for id in [&base, &revision] {
            let parsed = Uuid::parse_str(id).expect("generated id parses as UUID");
            assert_eq!(parsed.get_version_num(), 7);
            assert_eq!(parsed.get_variant(), uuid::Variant::RFC4122);
            assert_eq!(id.as_bytes()[14], b'7');
            assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
            assert!(seen.insert(id.to_string()), "generated ids must be unique");
        }
    }

    let pair = new_card_ids();
    for id in [&pair.card_id, &pair.revision_id] {
        let parsed = Uuid::parse_str(id).expect("pair id parses as UUID");
        assert_eq!(parsed.get_version_num(), 7);
    }
    assert_ne!(pair.card_id, pair.revision_id);
}

#[test]
fn card_validation_error_messages_are_non_empty_and_displayed() {
    let errors = [
        CardValidationError::UnknownAuthoringField,
        CardValidationError::MissingAuthoringField,
        CardValidationError::MalformedAuthoring,
        CardValidationError::UnknownEffectKind,
        CardValidationError::EmptyTitle,
        CardValidationError::TitleTooLong,
        CardValidationError::BodyTooLong,
        CardValidationError::BodyMediaNotAllowed,
        CardValidationError::ExternalBodyReference,
        CardValidationError::TooManyBodyScripts,
        CardValidationError::EmptyActionId,
        CardValidationError::DuplicateActionId,
        CardValidationError::EmptyLabel,
        CardValidationError::LabelTooLong,
        CardValidationError::InvalidLabelText,
        CardValidationError::TooManyActions,
        CardValidationError::InvalidDefaultCount,
        CardValidationError::EffectNotAllowedForAuthor,
        CardValidationError::InvalidScopeReference,
        CardValidationError::InvalidDroneScope,
        CardValidationError::InvalidTimestamp,
        CardValidationError::InvalidIds,
        CardValidationError::EmptyEvidenceText,
        CardValidationError::EvidenceTextTooLong,
        CardValidationError::EmptyPictureCaption,
        CardValidationError::PictureCaptionTooLong,
        CardValidationError::EmptyPictureAlt,
        CardValidationError::PictureAltTooLong,
        CardValidationError::TooManyPictures,
        CardValidationError::IsNewOnBeforePicture,
        CardValidationError::TooManyChecks,
        CardValidationError::EmptyCheckName,
        CardValidationError::CheckNameTooLong,
        CardValidationError::CheckSummaryTooLong,
        CardValidationError::InvalidArtifactId,
        CardValidationError::InvalidLogArtifactId,
        CardValidationError::ChecksNotAllowedForAuthor,
        CardValidationError::UnknownCheckStatus,
        CardValidationError::InvalidCheckFactId,
        CardValidationError::EmptyCommitSha,
    ];
    for error in errors {
        assert!(!error.message().is_empty());
        assert_eq!(error.to_string(), error.message());
        let as_error: &dyn std::error::Error = &error;
        assert_eq!(as_error.to_string(), error.message());
    }
}
