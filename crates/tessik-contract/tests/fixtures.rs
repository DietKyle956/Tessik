use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tessik_contract::{
    ACTIVITY_VISIBLE_EVENT_TYPES, ActorKind, AnswerCard, AssistantBlock, AutonomyLevel,
    BRIDGE_ACTION_ID_MAX_BYTES, BRIDGE_COLLECT_TIMEOUT_MS, BRIDGE_CONTROL_NAME_MAX_BYTES,
    BRIDGE_DOCUMENT_ID_MAX_BYTES, BRIDGE_DRAFT_MAX_CHARS, BRIDGE_FIND_COUNT_MAX,
    BRIDGE_FIND_MARKS_MAX, BRIDGE_FIND_OFFSET_MAX, BRIDGE_FIND_PAGE_INDEX_MAX,
    BRIDGE_FIND_WORD_MAX_BYTES, BRIDGE_FIND_WORDS_MAX, BRIDGE_KEY_MAX_BYTES, BRIDGE_MAX_ACTION_IDS,
    BRIDGE_MAX_ANSWERS, BRIDGE_MAX_DECLARED_READS, BRIDGE_MAX_DRAFT_ENTRIES,
    BRIDGE_MAX_EXPAND_PARTS, BRIDGE_MAX_OPENER_ARTIFACTS, BRIDGE_MAX_OPENER_LINKS,
    BRIDGE_PROTOCOL_VERSION, BRIDGE_REQUEST_ID_MAX_BYTES, BRIDGE_RESIZE_HEIGHT_MAX,
    BRIDGE_TEXT_SCALE_MAX, BRIDGE_TEXT_SCALE_MIN, BRIDGE_WATCHDOG_MAX_MISSED,
    BRIDGE_WATCHDOG_PING_INTERVAL_MS, BridgeActionRaise, BridgeActivate, BridgeCollect,
    BridgeCollected, BridgeControlValue, BridgeDeclaredSurface, BridgeDirection, BridgeEnvelope,
    BridgeExpandRequest, BridgeFindMarks, BridgeFindPage, BridgeInit, BridgeKeyOffer,
    BridgeOpenerKind, BridgeOpenerRequest, BridgePing, BridgePong, BridgeReadText,
    BridgeReadTextResult, BridgeReady, BridgeResize, BridgeTheme, BridgeThemeChange,
    BridgeValidationError, CARD_ACTION_LABEL_MAX_CHARS, CARD_ACTIONS_MAX, CARD_BODY_MAX_BYTES,
    CARD_BODY_SCRIPTS_MAX, CARD_BRIDGE_VALUE_MAX_BYTES, CARD_CHECKS_MAX,
    CARD_EFFECT_ERROR_MAX_BYTES, CARD_EVIDENCE_TEXT_MAX_BYTES, CARD_EXPAND_STATE_MAX_BYTES,
    CARD_MESSAGE_BODY_MAX_BYTES, CARD_MOUNTED_FRAMES_MAX, CARD_PENDING_READS_MAX,
    CARD_PICTURES_MAX, CARD_QUESTIONS_MAX, CARD_TITLE_MAX_CHARS, Card, CardAction,
    CardActionAuthoring, CardAnswer, CardAnswered, CardAnsweredEvent, CardAnsweredPayload,
    CardAnsweredWakePayload, CardAuthor, CardAuthoring, CardCheck, CardCreatedEvent, CardEffect,
    CardEffectFailure, CardEffectOpenProviderSettings, CardEffectRetryTurn,
    CardEffectStartNewSession, CardEffectSucceeded, CardEffectUseOtherProvider, CardEvidence,
    CardEvidenceAuthoring, CardEvidenceSnapshot, CardMessage, CardMessagesResponse, CardPicture,
    CardPictures, CardRead, CardReadEvent, CardReadPayload, CardReplied, CardRepliedEvent,
    CardRepliedPayload, CardRepliedWakePayload, CardResolution, CardResolutionResult,
    CardRevisedEvent, CardRevisedPayload, CardRevision, CardSnapshot, CardStatus, CardWithdrawn,
    CardWithdrawnEvent, CardWithdrawnPayload, CheckFact, CheckSource, CheckStatus,
    ClearProjectCurvedBinding, ClearRoleOverride, ClientFrame, ClientFrameKind, Command,
    CommandRequest, CommandResponse, CommandResult, CreateProject, CreateRepository, CutoffKind,
    EVENT_CARD_ANSWERED, EVENT_CARD_CREATED, EVENT_CARD_READ, EVENT_CARD_REPLIED,
    EVENT_CARD_REVISED, EVENT_CARD_WITHDRAWN, EVENT_HUB_NAME_SET, EVENT_MODEL_ROLE_CHANGED,
    EVENT_PROJECT_CREATED, EVENT_PROJECT_CURVED_BINDING_CHANGED,
    EVENT_PROJECT_DEFAULT_REPO_CHANGED, EVENT_PROJECT_UPDATED, EVENT_PROVIDER_STATUS_CHANGED,
    EVENT_REPOSITORY_CREATED, EVENT_REPOSITORY_REMOVED, EVENT_REPOSITORY_UPDATED,
    EVENT_SESSION_RENEWED, EVENT_TURN_CUTOFF_DISMISSED, EVENT_TURN_CUTOFF_OPENED,
    EVENT_TURN_CUTOFF_RESOLVED, EVENT_USAGE_RECORDED, ErrorBody, ErrorCode, ErrorDetails,
    ErrorEnvelope, ErrorFrame, Event, EventActor, EventFrame, EventPayload, EventRefs,
    EventsResponse, FRAME_CSP_BASE_URI, FRAME_CSP_DEFAULT_SRC, FRAME_CSP_FONT_SRC,
    FRAME_CSP_FORM_ACTION, FRAME_CSP_IMG_SRC, FRAME_CSP_STYLE_SRC, FRAME_FONTS_ORIGIN,
    FRAME_PARENT_FRAME_SRC, FRAME_PATH_TOKEN_BYTES, FRAME_RUNTIME_ORIGIN, FRAME_SANDBOX,
    HelloFrame, HubNameSet, HubNameSetEvent, MarkCardRead, MetaResponse, ModelRole,
    ModelRoleAssignments, ModelRoleChangedEvent, ModelRoleChangedPayload, ModelRoleOverrides,
    NoticeLevel, PROTOCOL_VERSION, Project, ProjectCreatedEvent, ProjectCreatedPayload,
    ProjectCurvedBindingChangedEvent, ProjectCurvedBindingChangedPayload,
    ProjectDefaultRepoChangedEvent, ProjectDefaultRepoChangedPayload, ProjectKind, ProjectSnapshot,
    ProjectUpdatedEvent, ProjectUpdatedPayload, ProjectsResponse, Provider, ProviderStatus,
    ProviderStatusChangedEvent, ProviderStatusChangedPayload, ProviderVerification,
    RemoveProviderKey, RemoveRepository, ReplyToCard, RepoCheck, RepositoriesResponse, Repository,
    RepositoryCreatedEvent, RepositoryCreatedPayload, RepositoryDetail, RepositoryKind,
    RepositoryRemovedEvent, RepositoryRemovedPayload, RepositorySummary, RepositoryUpdatedEvent,
    RepositoryUpdatedPayload, ResyncReason, ResyncRequiredFrame, RoleAssignment,
    RoleOverrideCleared, RoleOverrideSet, SESSION_ARGUMENTS_JSON_MAX_BYTES,
    SESSION_ERROR_MESSAGE_MAX_BYTES, SESSION_RESULT_JSON_MAX_BYTES, SaveProviderKey, Sequence,
    ServerFrame, ServerFrameKind, SessionActiveMessage, SessionAssistantMessage,
    SessionContextCompacted, SessionDelta, SessionEvent, SessionKind, SessionModelChanged,
    SessionNotice, SessionPendingTool, SessionProcessExited, SessionRenewedEvent,
    SessionRenewedPayload, SessionRenewedReason, SessionRenewedResumeFailure, SessionSnapshot,
    SessionSnapshotPayload, SessionStatusPayload, SessionStatusState, SessionSteeringUpdated,
    SessionTextBlock, SessionThinkingBlock, SessionToolCallFinished, SessionToolCallStarted,
    SessionTruncationMarker, SessionTurnFailed, SessionUsage, SessionUserMessage,
    SetProjectCurvedBinding, SetProjectDefaultRepo, SetRoleOverride, Settings, Snapshot,
    StreamFrame, StreamTopic, StreamTopicKind, SubMindAnswer, SubMindOutcome, SubMindReason,
    SubscribeStreamFrame, ThinkingLevel, ToolOrigin, TurnCutoff, TurnCutoffDismissedEvent,
    TurnCutoffDismissedPayload, TurnCutoffOpenedEvent, TurnCutoffOpenedPayload,
    TurnCutoffResolvedEvent, TurnCutoffResolvedPayload, TurnCutoffStatus, UnsubscribeStreamFrame,
    UpdateProject, UpdateRepository, UsageRecordedEvent, UsageRecordedPayload, VerifyProviderKey,
    WS_CLOSE_FORBIDDEN, WS_CLOSE_PROTOCOL_INCOMPATIBLE, WS_CLOSE_UNAUTHORIZED, Wake, WakeKind,
    WakePayload, WakeRecipient, WakeStatus, WelcomeFrame, WithdrawCard, bridge_direction,
    parse_bridge_envelope_strict, parse_protocol_major, protocol_major_matches,
    validate_bridge_envelope,
};
use typeshare::U53;

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures")
        .join(name)
}

fn read_fixture(name: &str) -> String {
    fs::read_to_string(fixture_path(name)).expect("fixture must exist")
}

fn fixture_trimmed(name: &str) -> String {
    let raw = read_fixture(name);
    raw.strip_suffix('\n')
        .expect("fixture ends with newline")
        .to_string()
}

fn invalid_fixture_path(name: &str) -> PathBuf {
    fixture_path("invalid").join(name)
}

fn read_invalid_fixture(name: &str) -> String {
    fs::read_to_string(invalid_fixture_path(name)).expect("invalid fixture must exist")
}

fn invalid_fixture_names() -> BTreeSet<String> {
    fs::read_dir(fixture_path("invalid"))
        .expect("invalid fixture directory must exist")
        .map(|entry| {
            entry
                .expect("invalid fixture entry")
                .file_name()
                .into_string()
                .expect("fixture name is UTF-8")
        })
        .filter(|name| name.ends_with(".json"))
        .collect()
}

fn fixture_value(name: &str) -> serde_json::Value {
    serde_json::from_str(&fixture_trimmed(name)).expect("fixture must be valid JSON")
}

fn decode_fixture<T: DeserializeOwned>(name: &str) -> T {
    serde_json::from_str(&fixture_trimmed(name)).expect("fixture must decode")
}

fn sequence(value: u64) -> Sequence {
    Sequence::try_from(value).expect("seq fits in 53 bits")
}

fn assert_round_trip<T>(name: &str) -> T
where
    T: DeserializeOwned + Serialize,
{
    let raw = read_fixture(name);
    let trimmed = raw.strip_suffix('\n').expect("fixture ends with newline");
    assert!(!trimmed.contains('\n'), "fixture {name} must be one line");
    let decoded: T = serde_json::from_str(trimmed).expect("fixture must decode");
    let encoded = serde_json::to_string(&decoded).expect("value must encode");
    assert_eq!(encoded, trimmed, "round-trip mismatch for {name}");
    decoded
}

/// Snapshot and event structs do not declare fields in fixture key order, so
/// canonicalize through `serde_json::Value` (whose object keys are sorted)
/// before comparing against the sorted-key fixture.
fn assert_canonical_round_trip<T>(name: &str) -> T
where
    T: DeserializeOwned + Serialize,
{
    let raw = read_fixture(name);
    let trimmed = raw.strip_suffix('\n').expect("fixture ends with newline");
    assert!(!trimmed.contains('\n'), "fixture {name} must be one line");
    let decoded: T = serde_json::from_str(trimmed).expect("fixture must decode");
    let value = serde_json::to_value(&decoded).expect("value must encode");
    let encoded = serde_json::to_string(&value).expect("value must encode");
    assert_eq!(encoded, trimmed, "canonical round-trip mismatch for {name}");
    decoded
}

#[test]
fn meta_fixture_round_trips_and_matches_literals() {
    let meta: MetaResponse = assert_round_trip("meta.json");
    assert_eq!(meta.hub_name, "Tessik");
    assert_eq!(meta.protocol_version, "1.0.0");
    assert_eq!(meta.protocol_version, PROTOCOL_VERSION);
}

#[test]
fn error_fixture_round_trips_and_matches_literals() {
    let envelope: ErrorEnvelope = assert_round_trip("error.json");
    assert_eq!(
        envelope,
        ErrorEnvelope {
            error: ErrorBody {
                code: ErrorCode::InvalidCommand,
                message: "command is invalid".to_string(),
                request_id: Some("0190d8f0-0000-7000-8000-000000000000".to_string()),
                retryable: false,
                details: None,
            },
        }
    );
}

#[test]
fn error_without_request_id_fixture_round_trips_and_matches_literals() {
    let envelope: ErrorEnvelope = assert_round_trip("error_without_request_id.json");
    assert_eq!(
        envelope,
        ErrorEnvelope {
            error: ErrorBody {
                code: ErrorCode::RateLimited,
                message: "too many requests".to_string(),
                request_id: None,
                retryable: true,
                details: None,
            },
        }
    );
}

#[test]
fn unknown_json_fields_are_ignored_on_decode() {
    let meta: MetaResponse = serde_json::from_str(
        r#"{"hubName":"Tessik","protocolVersion":"1.0.0","futureField":{"nested":true}}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        meta,
        MetaResponse {
            hub_name: "Tessik".to_string(),
            protocol_version: "1.0.0".to_string(),
        }
    );

    let envelope: ErrorEnvelope = serde_json::from_str(
        r#"{"error":{"code":"conflict","message":"already exists","requestId":"0190d8f0-0000-7000-8000-000000000000","retryable":false,"extra":"ignored"},"extraTop":1}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        envelope,
        ErrorEnvelope {
            error: ErrorBody {
                code: ErrorCode::Conflict,
                message: "already exists".to_string(),
                request_id: Some("0190d8f0-0000-7000-8000-000000000000".to_string()),
                retryable: false,
                details: None,
            },
        }
    );
}

#[test]
fn every_error_code_maps_between_variant_and_wire_string() {
    let table = [
        (ErrorCode::InvalidCommand, "invalid_command"),
        (ErrorCode::Unauthorized, "unauthorized"),
        (ErrorCode::Forbidden, "forbidden"),
        (ErrorCode::NotFound, "not_found"),
        (ErrorCode::Conflict, "conflict"),
        (ErrorCode::ProtocolIncompatible, "protocol_incompatible"),
        (ErrorCode::RateLimited, "rate_limited"),
        (ErrorCode::UnsupportedTopic, "unsupported_topic"),
        (ErrorCode::SubscriptionLimit, "subscription_limit"),
        (ErrorCode::RangeNotSatisfiable, "range_not_satisfiable"),
        (ErrorCode::Internal, "internal"),
        (ErrorCode::RuntimeUnavailable, "runtime_unavailable"),
        (ErrorCode::KeychainUnavailable, "keychain_unavailable"),
        (ErrorCode::KeychainFailure, "keychain_failure"),
        (ErrorCode::PersonalProjectLocked, "personal_project_locked"),
        (ErrorCode::MissingBranch, "missing_branch"),
    ];

    for (code, wire) in table {
        let value = serde_json::to_value(&code).expect("must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ErrorCode = serde_json::from_value(value).expect("must deserialize");
        assert_eq!(decoded, code);
    }
}

#[test]
fn snapshot_fixture_round_trips_and_matches_literals() {
    let snapshot: Snapshot = assert_canonical_round_trip("snapshot.json");
    assert_eq!(snapshot.protocol_version, "1.0.0");
    assert_eq!(snapshot.protocol_version, PROTOCOL_VERSION);
    assert_eq!(snapshot.record_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        snapshot.seq,
        Sequence::try_from(0_u64).expect("seq fits in 53 bits")
    );
    assert_eq!(snapshot.hub_name, "Tessik");
    assert!(snapshot.projects.is_empty());
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.drones.is_empty());
    assert!(snapshot.sessions.is_empty());
    assert!(snapshot.cards.is_empty());
    assert!(snapshot.devices.is_empty());
    assert!(snapshot.standing_directions.is_empty());
    let deepseek_high = RoleAssignment {
        provider: Provider::Deepseek,
        model_id: "deepseek-v4-flash".to_string(),
        thinking_level: Some(ThinkingLevel::High),
    };
    let zai_high = RoleAssignment {
        provider: Provider::Zai,
        model_id: "glm-5.3-flashx".to_string(),
        thinking_level: Some(ThinkingLevel::High),
    };
    assert_eq!(
        snapshot.settings,
        Settings {
            hub_name: None,
            model_roles: Some(ModelRoleAssignments {
                mind: deepseek_high.clone(),
                drone: deepseek_high,
                special_circumstances: zai_high,
            }),
            model_role_overrides: ModelRoleOverrides::default(),
            provider_status: vec![
                ProviderStatus {
                    provider: Provider::Deepseek,
                    configured: false,
                    verification: ProviderVerification::Unverified,
                },
                ProviderStatus {
                    provider: Provider::Zai,
                    configured: false,
                    verification: ProviderVerification::Unverified,
                },
            ],
        }
    );
    let settings_value = serde_json::to_value(&snapshot.settings).expect("settings must encode");
    assert_eq!(
        serde_json::to_string(&settings_value).expect("settings must encode"),
        concat!(
            r#"{"modelRoleOverrides":{},"#,
            r#""modelRoles":{"#,
            r#""drone":{"modelId":"deepseek-v4-flash","provider":"deepseek","thinkingLevel":"high"},"#,
            r#""mind":{"modelId":"deepseek-v4-flash","provider":"deepseek","thinkingLevel":"high"},"#,
            r#""specialCircumstances":{"modelId":"glm-5.3-flashx","provider":"zai","thinkingLevel":"high"}},"#,
            r#""providerStatus":[{"configured":false,"provider":"deepseek","verification":"unverified"},"#,
            r#"{"configured":false,"provider":"zai","verification":"unverified"}]}"#,
        )
    );
}

#[test]
fn settings_decode_absent_additive_fields_and_ignore_unknown_fields() {
    let mut snapshot_value = fixture_value("snapshot.json");
    snapshot_value["settings"] = serde_json::json!({});
    snapshot_value["futureSnapshotField"] = serde_json::json!(true);
    let snapshot: Snapshot = serde_json::from_value(snapshot_value)
        .expect("empty settings must decode for older payloads");
    assert_eq!(snapshot.settings, Settings::default());

    let settings: Settings =
        serde_json::from_str(r#"{"hubName":"Tessik","unknownSetting":{"nested":true}}"#)
            .expect("unknown settings fields must be ignored");
    assert_eq!(
        settings,
        Settings {
            hub_name: Some("Tessik".to_string()),
            ..Settings::default()
        }
    );
    assert_eq!(
        serde_json::to_string(&Settings::default()).expect("settings must encode"),
        r#"{"modelRoleOverrides":{},"providerStatus":[]}"#
    );
}

#[test]
fn role_assignment_fixture_round_trips_and_matches_literals() {
    let assignment: RoleAssignment = assert_canonical_round_trip("role_assignment.json");
    assert_eq!(
        assignment,
        RoleAssignment {
            provider: Provider::Deepseek,
            model_id: "deepseek-v4-flash".to_string(),
            thinking_level: Some(ThinkingLevel::High),
        }
    );
    assert_eq!(
        serde_json::to_string(&assignment).expect("assignment must encode"),
        r#"{"provider":"deepseek","modelId":"deepseek-v4-flash","thinkingLevel":"high"}"#
    );
}

#[test]
fn role_assignment_sub_mind_fixture_round_trips_and_matches_literals() {
    let assignment: RoleAssignment = assert_canonical_round_trip("role_assignment_sub_mind.json");
    assert_eq!(
        assignment,
        RoleAssignment {
            provider: Provider::LocalJev,
            model_id: "jev-1.14".to_string(),
            thinking_level: None,
        }
    );
    let encoded = serde_json::to_string(&assignment).expect("assignment must encode");
    assert_eq!(encoded, r#"{"provider":"local_jev","modelId":"jev-1.14"}"#);
    assert!(!encoded.contains("thinkingLevel"));
}

#[test]
fn sub_mind_answer_answered_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_answered.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "allow".to_string(),
            outcome: SubMindOutcome::Answered,
            reason: None,
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(encoded, r#"{"value":"allow","outcome":"answered"}"#);
    assert!(!encoded.contains("reason"));
}

#[test]
fn sub_mind_answer_abstained_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_abstained.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "abstain".to_string(),
            outcome: SubMindOutcome::Abstained,
            reason: Some(SubMindReason::ProviderUnavailable),
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(
        encoded,
        r#"{"value":"abstain","outcome":"abstained","reason":"provider_unavailable"}"#
    );
}

#[test]
fn sub_mind_answer_failed_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_failed.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "abstain".to_string(),
            outcome: SubMindOutcome::Failed,
            reason: Some(SubMindReason::Schema),
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(
        encoded,
        r#"{"value":"abstain","outcome":"failed","reason":"schema"}"#
    );
}

#[test]
fn sub_mind_answer_no_model_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_no_model.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "abstain".to_string(),
            outcome: SubMindOutcome::Abstained,
            reason: Some(SubMindReason::NoModel),
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(
        encoded,
        r#"{"value":"abstain","outcome":"abstained","reason":"no-model"}"#
    );
}

#[test]
fn sub_mind_answer_timeout_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_timeout.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "abstain".to_string(),
            outcome: SubMindOutcome::Abstained,
            reason: Some(SubMindReason::Timeout),
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(
        encoded,
        r#"{"value":"abstain","outcome":"abstained","reason":"timeout"}"#
    );
}

#[test]
fn sub_mind_answer_rate_limited_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_rate_limited.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "abstain".to_string(),
            outcome: SubMindOutcome::Abstained,
            reason: Some(SubMindReason::RateLimited),
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(
        encoded,
        r#"{"value":"abstain","outcome":"abstained","reason":"rate_limited"}"#
    );
}

#[test]
fn sub_mind_answer_key_rejected_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_key_rejected.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "abstain".to_string(),
            outcome: SubMindOutcome::Abstained,
            reason: Some(SubMindReason::KeyRejected),
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(
        encoded,
        r#"{"value":"abstain","outcome":"abstained","reason":"key-rejected"}"#
    );
}

#[test]
fn sub_mind_answer_aborted_fixture_round_trips_and_matches_literals() {
    let answer: SubMindAnswer = assert_canonical_round_trip("sub_mind_answer_aborted.json");
    assert_eq!(
        answer,
        SubMindAnswer {
            value: "abstain".to_string(),
            outcome: SubMindOutcome::Abstained,
            reason: Some(SubMindReason::Aborted),
        }
    );
    let encoded = serde_json::to_string(&answer).expect("answer must encode");
    assert_eq!(
        encoded,
        r#"{"value":"abstain","outcome":"abstained","reason":"aborted"}"#
    );
}

#[test]
fn sub_mind_enums_map_between_variant_and_wire_string() {
    let outcomes = [
        (SubMindOutcome::Answered, "answered"),
        (SubMindOutcome::Abstained, "abstained"),
        (SubMindOutcome::Failed, "failed"),
    ];
    for (variant, wire) in outcomes {
        assert_eq!(variant.as_str(), wire);
        assert_eq!(SubMindOutcome::parse(wire), Some(variant));
        assert_eq!(wire.parse::<SubMindOutcome>(), Ok(variant));
        let value = serde_json::to_value(variant).expect("outcome must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: SubMindOutcome =
            serde_json::from_value(value).expect("outcome must deserialize");
        assert_eq!(decoded, variant);
    }
    assert_eq!(SubMindOutcome::parse("future_outcome"), None);
    assert!("future_outcome".parse::<SubMindOutcome>().is_err());

    let reasons = [
        (SubMindReason::NoModel, "no-model"),
        (SubMindReason::ProviderUnavailable, "provider_unavailable"),
        (SubMindReason::Timeout, "timeout"),
        (SubMindReason::RateLimited, "rate_limited"),
        (SubMindReason::KeyRejected, "key-rejected"),
        (SubMindReason::Schema, "schema"),
        (SubMindReason::Aborted, "aborted"),
    ];
    for (variant, wire) in reasons {
        assert_eq!(variant.as_str(), wire);
        assert_eq!(SubMindReason::parse(wire), Some(variant));
        assert_eq!(wire.parse::<SubMindReason>(), Ok(variant));
        let value = serde_json::to_value(variant).expect("reason must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: SubMindReason =
            serde_json::from_value(value).expect("reason must deserialize");
        assert_eq!(decoded, variant);
    }
    assert_eq!(SubMindReason::parse("future_reason"), None);
    assert!("future_reason".parse::<SubMindReason>().is_err());
}

#[test]
fn model_role_assignments_fixture_round_trips_and_matches_literals() {
    let assignments: ModelRoleAssignments =
        assert_canonical_round_trip("model_role_assignments.json");
    assert_eq!(
        assignments.mind,
        RoleAssignment {
            provider: Provider::Deepseek,
            model_id: "deepseek-v4-flash".to_string(),
            thinking_level: Some(ThinkingLevel::High),
        }
    );
    assert_eq!(assignments.drone, assignments.mind);
    assert_eq!(
        assignments.special_circumstances,
        RoleAssignment {
            provider: Provider::Zai,
            model_id: "glm-5.3-flashx".to_string(),
            thinking_level: Some(ThinkingLevel::High),
        }
    );
}

#[test]
fn model_role_overrides_fixture_round_trips_and_matches_literals() {
    let overrides: ModelRoleOverrides = assert_canonical_round_trip("model_role_overrides.json");
    assert_eq!(overrides.mind, None);
    assert_eq!(
        overrides.drone,
        Some(RoleAssignment {
            provider: Provider::Zai,
            model_id: "glm-5.3-flashx".to_string(),
            thinking_level: Some(ThinkingLevel::High),
        })
    );
    assert_eq!(overrides.special_circumstances, None);
    assert_eq!(
        serde_json::to_string(&overrides).expect("overrides must encode"),
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#
    );
}

#[test]
fn provider_status_fixture_round_trips_and_matches_literals() {
    let status: ProviderStatus = assert_canonical_round_trip("provider_status.json");
    assert_eq!(
        status,
        ProviderStatus {
            provider: Provider::Deepseek,
            configured: true,
            verification: ProviderVerification::Verified,
        }
    );
}

#[test]
fn set_role_override_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("set_role_override_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::SetRoleOverride(SetRoleOverride {
            role: "special_circumstances".to_string(),
            provider: "zai".to_string(),
            model_id: Some("glm-5.3-flashx".to_string()),
            thinking_level: Some("high".to_string()),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"set_role_override","content":{"role":"special_circumstances","provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#
    );
}

#[test]
fn clear_role_override_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("clear_role_override_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::ClearRoleOverride(ClearRoleOverride {
            role: "mind".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"clear_role_override","content":{"role":"mind"}}"#
    );
}

#[test]
fn role_override_set_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("role_override_set_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::RoleOverrideSet(RoleOverrideSet {
            role: ModelRole::SpecialCircumstances,
            assignment: RoleAssignment {
                provider: Provider::Zai,
                model_id: "glm-5.3-flashx".to_string(),
                thinking_level: Some(ThinkingLevel::High),
            },
        })
    );
    assert_eq!(
        serde_json::to_string(&response.result).expect("result must encode"),
        r#"{"type":"role_override_set","content":{"role":"special_circumstances","assignment":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}}"#
    );
}

#[test]
fn role_override_cleared_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse =
        assert_canonical_round_trip("role_override_cleared_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::RoleOverrideCleared(RoleOverrideCleared {
            role: ModelRole::Mind,
        })
    );
    assert_eq!(
        serde_json::to_string(&response.result).expect("result must encode"),
        r#"{"type":"role_override_cleared","content":{"role":"mind"}}"#
    );
}

#[test]
fn model_role_changed_event_fixture_round_trips_and_matches_literals() {
    let event: ModelRoleChangedEvent = assert_canonical_round_trip("model_role_changed_event.json");
    assert_eq!(event.seq, sequence(1));
    assert_eq!(event.event_type, EVENT_MODEL_ROLE_CHANGED);
    assert_eq!(event.event_type, "model_role_changed");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(
        event.payload,
        ModelRoleChangedPayload {
            role: ModelRole::SpecialCircumstances,
            provider: Some(Provider::Zai),
            model_id: Some("glm-5.3-flashx".to_string()),
            thinking_level: Some(ThinkingLevel::High),
        }
    );
}

#[test]
fn model_role_changed_cleared_event_fixture_round_trips_and_matches_literals() {
    let event: ModelRoleChangedEvent =
        assert_canonical_round_trip("model_role_changed_cleared_event.json");
    assert_eq!(event.seq, sequence(2));
    assert_eq!(event.event_type, EVENT_MODEL_ROLE_CHANGED);
    assert_eq!(event.event_type, "model_role_changed");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:51:00.000Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(
        event.payload,
        ModelRoleChangedPayload {
            role: ModelRole::Mind,
            provider: None,
            model_id: None,
            thinking_level: None,
        }
    );
}

#[test]
fn save_provider_key_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("save_provider_key_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::SaveProviderKey(SaveProviderKey {
            provider: Provider::Deepseek,
            key: "fixture-provider-key-value".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"save_provider_key","content":{"provider":"deepseek","key":"fixture-provider-key-value"}}"#
    );
}

#[test]
fn remove_provider_key_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("remove_provider_key_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::RemoveProviderKey(RemoveProviderKey {
            provider: Provider::Zai,
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"remove_provider_key","content":{"provider":"zai"}}"#
    );
}

#[test]
fn verify_provider_key_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("verify_provider_key_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::VerifyProviderKey(VerifyProviderKey {
            provider: Provider::Deepseek,
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"verify_provider_key","content":{"provider":"deepseek"}}"#
    );
}

#[test]
fn provider_key_saved_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("provider_key_saved_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::ProviderKeySaved(ProviderStatus {
            provider: Provider::Deepseek,
            configured: true,
            verification: ProviderVerification::Verified,
        })
    );
    assert_eq!(
        serde_json::to_string(&response.result).expect("result must encode"),
        r#"{"type":"provider_key_saved","content":{"provider":"deepseek","configured":true,"verification":"verified"}}"#
    );
}

#[test]
fn provider_key_removed_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse =
        assert_canonical_round_trip("provider_key_removed_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::ProviderKeyRemoved(ProviderStatus {
            provider: Provider::Zai,
            configured: false,
            verification: ProviderVerification::Unverified,
        })
    );
    assert_eq!(
        serde_json::to_string(&response.result).expect("result must encode"),
        r#"{"type":"provider_key_removed","content":{"provider":"zai","configured":false,"verification":"unverified"}}"#
    );
}

#[test]
fn provider_key_verified_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse =
        assert_canonical_round_trip("provider_key_verified_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::ProviderKeyVerified(ProviderStatus {
            provider: Provider::Zai,
            configured: true,
            verification: ProviderVerification::Verified,
        })
    );
    assert_eq!(
        serde_json::to_string(&response.result).expect("result must encode"),
        r#"{"type":"provider_key_verified","content":{"provider":"zai","configured":true,"verification":"verified"}}"#
    );
}

#[test]
fn provider_status_changed_event_fixture_round_trips_and_matches_literals() {
    let event: ProviderStatusChangedEvent =
        assert_canonical_round_trip("provider_status_changed_event.json");
    assert_eq!(event.seq, sequence(3));
    assert_eq!(event.event_type, EVENT_PROVIDER_STATUS_CHANGED);
    assert_eq!(event.event_type, "provider_status_changed");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:54:00.000Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(
        event.payload,
        ProviderStatusChangedPayload {
            provider: Provider::Deepseek,
            configured: true,
            verification: ProviderVerification::Verified,
        }
    );
}

#[test]
fn provider_status_changed_removed_event_fixture_round_trips_and_matches_literals() {
    let event: ProviderStatusChangedEvent =
        assert_canonical_round_trip("provider_status_changed_removed_event.json");
    assert_eq!(event.seq, sequence(4));
    assert_eq!(event.event_type, EVENT_PROVIDER_STATUS_CHANGED);
    assert_eq!(event.event_type, "provider_status_changed");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:55:00.000Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(
        event.payload,
        ProviderStatusChangedPayload {
            provider: Provider::Zai,
            configured: false,
            verification: ProviderVerification::Unverified,
        }
    );
}

#[test]
fn event_payload_from_provider_status_changed_produces_sanitized_fields() {
    let payload = EventPayload::from_provider_status_changed(&ProviderStatusChangedPayload {
        provider: Provider::Deepseek,
        configured: true,
        verification: ProviderVerification::Verified,
    });
    assert_eq!(payload.fields.len(), 3);
    assert_eq!(
        serde_json::to_string(&payload).expect("payload must encode"),
        r#"{"configured":true,"provider":"deepseek","verification":"verified"}"#
    );

    let removed = EventPayload::from_provider_status_changed(&ProviderStatusChangedPayload {
        provider: Provider::Zai,
        configured: false,
        verification: ProviderVerification::Unverified,
    });
    assert_eq!(
        serde_json::to_string(&removed).expect("payload must encode"),
        r#"{"configured":false,"provider":"zai","verification":"unverified"}"#
    );
}

#[test]
fn generic_event_decodes_provider_status_changed_fixtures_preserving_payload() {
    let event: Event = decode_fixture("provider_status_changed_event.json");
    assert_eq!(event.event_type, "provider_status_changed");
    assert_eq!(
        event.payload,
        EventPayload::from_provider_status_changed(&ProviderStatusChangedPayload {
            provider: Provider::Deepseek,
            configured: true,
            verification: ProviderVerification::Verified,
        })
    );

    let removed: Event = decode_fixture("provider_status_changed_removed_event.json");
    assert_eq!(removed.event_type, "provider_status_changed");
    assert_eq!(
        removed.payload,
        EventPayload::from_provider_status_changed(&ProviderStatusChangedPayload {
            provider: Provider::Zai,
            configured: false,
            verification: ProviderVerification::Unverified,
        })
    );
}

#[test]
fn save_provider_key_debug_redacts_key_while_serializing_wire_data() {
    let payload = SaveProviderKey {
        provider: Provider::Deepseek,
        key: "fixture-provider-key-value".to_string(),
    };
    let debug = format!("{payload:?}");
    assert!(debug.contains("[redacted]"));
    assert!(!debug.contains("fixture-provider-key-value"));
    assert_eq!(
        debug,
        r#"SaveProviderKey { provider: Deepseek, key: "[redacted]" }"#
    );

    let command = Command::SaveProviderKey(payload.clone());
    let command_debug = format!("{command:?}");
    assert!(command_debug.contains("[redacted]"));
    assert!(!command_debug.contains("fixture-provider-key-value"));

    assert_eq!(
        serde_json::to_string(&payload).expect("payload must encode"),
        r#"{"provider":"deepseek","key":"fixture-provider-key-value"}"#
    );
}

#[test]
fn provider_key_wire_types_tolerate_unknown_fields_on_decode() {
    let mut save_command = fixture_value("save_provider_key_command.json");
    save_command["futureRequestField"] = serde_json::json!(true);
    save_command["command"]["futureCommandField"] = serde_json::json!("ignored");
    save_command["command"]["content"]["futureContentField"] = serde_json::json!(1);
    let decoded: CommandRequest =
        serde_json::from_value(save_command).expect("unknown save_provider_key fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<CommandRequest>("save_provider_key_command.json")
    );

    let mut remove_command = fixture_value("remove_provider_key_command.json");
    remove_command["futureRequestField"] = serde_json::json!(true);
    remove_command["command"]["content"]["futureContentField"] = serde_json::json!(1);
    let decoded: CommandRequest = serde_json::from_value(remove_command)
        .expect("unknown remove_provider_key fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<CommandRequest>("remove_provider_key_command.json")
    );

    let mut verify_command = fixture_value("verify_provider_key_command.json");
    verify_command["futureRequestField"] = serde_json::json!(true);
    verify_command["command"]["content"]["futureContentField"] = serde_json::json!(1);
    let decoded: CommandRequest = serde_json::from_value(verify_command)
        .expect("unknown verify_provider_key fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<CommandRequest>("verify_provider_key_command.json")
    );

    for name in [
        "provider_key_saved_response.json",
        "provider_key_removed_response.json",
        "provider_key_verified_response.json",
    ] {
        let mut response = fixture_value(name);
        response["futureResponseField"] = serde_json::json!(true);
        response["result"]["futureResultField"] = serde_json::json!(true);
        response["result"]["content"]["futureContentField"] = serde_json::json!(true);
        let decoded: CommandResponse = serde_json::from_value(response)
            .expect("unknown provider key response fields must decode");
        assert_eq!(decoded, decode_fixture::<CommandResponse>(name));
    }

    for name in [
        "provider_status_changed_event.json",
        "provider_status_changed_removed_event.json",
    ] {
        let mut event = fixture_value(name);
        event["futureEventField"] = serde_json::json!(true);
        event["actor"]["futureActorField"] = serde_json::json!(true);
        event["refs"]["futureRefId"] = serde_json::json!("ignored");
        event["payload"]["futurePayloadField"] = serde_json::json!(true);
        let decoded: ProviderStatusChangedEvent = serde_json::from_value(event)
            .expect("unknown provider_status_changed fields must decode");
        assert_eq!(decoded, decode_fixture::<ProviderStatusChangedEvent>(name));
    }
}

#[test]
fn role_override_wire_types_tolerate_unknown_fields_on_decode() {
    let mut set_command = fixture_value("set_role_override_command.json");
    set_command["futureRequestField"] = serde_json::json!(true);
    set_command["command"]["futureCommandField"] = serde_json::json!("ignored");
    set_command["command"]["content"]["futureContentField"] = serde_json::json!(1);
    let decoded: CommandRequest =
        serde_json::from_value(set_command).expect("unknown set_role_override fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<CommandRequest>("set_role_override_command.json")
    );

    let mut clear_command = fixture_value("clear_role_override_command.json");
    clear_command["futureRequestField"] = serde_json::json!(true);
    clear_command["command"]["content"]["futureContentField"] = serde_json::json!(1);
    let decoded: CommandRequest = serde_json::from_value(clear_command)
        .expect("unknown clear_role_override fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<CommandRequest>("clear_role_override_command.json")
    );

    let mut set_response = fixture_value("role_override_set_response.json");
    set_response["futureResponseField"] = serde_json::json!(true);
    set_response["result"]["futureResultField"] = serde_json::json!(true);
    set_response["result"]["content"]["futureContentField"] = serde_json::json!(true);
    set_response["result"]["content"]["assignment"]["futureAssignmentField"] =
        serde_json::json!(true);
    let decoded: CommandResponse =
        serde_json::from_value(set_response).expect("unknown role_override_set fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<CommandResponse>("role_override_set_response.json")
    );

    let mut cleared_response = fixture_value("role_override_cleared_response.json");
    cleared_response["futureResponseField"] = serde_json::json!(true);
    cleared_response["result"]["content"]["futureContentField"] = serde_json::json!(true);
    let decoded: CommandResponse = serde_json::from_value(cleared_response)
        .expect("unknown role_override_cleared fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<CommandResponse>("role_override_cleared_response.json")
    );

    let mut set_event = fixture_value("model_role_changed_event.json");
    set_event["futureEventField"] = serde_json::json!(true);
    set_event["actor"]["futureActorField"] = serde_json::json!(true);
    set_event["refs"]["futureRefId"] = serde_json::json!("ignored");
    set_event["payload"]["futurePayloadField"] = serde_json::json!(true);
    let decoded: ModelRoleChangedEvent =
        serde_json::from_value(set_event).expect("unknown model_role_changed fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<ModelRoleChangedEvent>("model_role_changed_event.json")
    );

    let mut cleared_event = fixture_value("model_role_changed_cleared_event.json");
    cleared_event["futureEventField"] = serde_json::json!(true);
    cleared_event["payload"]["futurePayloadField"] = serde_json::json!(true);
    let decoded: ModelRoleChangedEvent = serde_json::from_value(cleared_event)
        .expect("unknown cleared model_role_changed fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<ModelRoleChangedEvent>("model_role_changed_cleared_event.json")
    );
}

#[test]
fn role_enums_map_between_variant_and_wire_string() {
    let roles = [
        (ModelRole::Mind, "mind"),
        (ModelRole::Drone, "drone"),
        (ModelRole::SpecialCircumstances, "special_circumstances"),
        (ModelRole::SubMind, "sub_mind"),
    ];
    for (variant, wire) in roles {
        assert_eq!(variant.as_str(), wire);
        assert_eq!(ModelRole::parse(wire), Some(variant));
        assert_eq!(wire.parse::<ModelRole>(), Ok(variant));
        let value = serde_json::to_value(variant).expect("role must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ModelRole = serde_json::from_value(value).expect("role must deserialize");
        assert_eq!(decoded, variant);
    }
    assert_eq!(ModelRole::parse("future_role"), None);
    assert!("future_role".parse::<ModelRole>().is_err());

    let levels = [
        (ThinkingLevel::Off, "off"),
        (ThinkingLevel::Minimal, "minimal"),
        (ThinkingLevel::Low, "low"),
        (ThinkingLevel::Medium, "medium"),
        (ThinkingLevel::High, "high"),
        (ThinkingLevel::Xhigh, "xhigh"),
        (ThinkingLevel::Max, "max"),
        (ThinkingLevel::Auto, "auto"),
    ];
    for (variant, wire) in levels {
        assert_eq!(variant.as_str(), wire);
        assert_eq!(ThinkingLevel::parse(wire), Some(variant));
        assert_eq!(wire.parse::<ThinkingLevel>(), Ok(variant));
        let value = serde_json::to_value(variant).expect("thinking level must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ThinkingLevel =
            serde_json::from_value(value).expect("thinking level must deserialize");
        assert_eq!(decoded, variant);
    }
    assert_eq!(ThinkingLevel::parse("future_level"), None);
    assert!("future_level".parse::<ThinkingLevel>().is_err());

    let verifications = [
        (ProviderVerification::Verified, "verified"),
        (ProviderVerification::Rejected, "rejected"),
        (ProviderVerification::Unverified, "unverified"),
    ];
    for (variant, wire) in verifications {
        assert_eq!(variant.as_str(), wire);
        assert_eq!(ProviderVerification::parse(wire), Some(variant));
        assert_eq!(wire.parse::<ProviderVerification>(), Ok(variant));
        let value = serde_json::to_value(variant).expect("verification must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ProviderVerification =
            serde_json::from_value(value).expect("verification must deserialize");
        assert_eq!(decoded, variant);
    }
    assert_eq!(ProviderVerification::parse("future_verification"), None);
    assert!(
        "future_verification"
            .parse::<ProviderVerification>()
            .is_err()
    );

    let providers = [
        (Provider::Deepseek, "deepseek"),
        (Provider::Zai, "zai"),
        (Provider::LocalJev, "local_jev"),
    ];
    for (variant, wire) in providers {
        assert_eq!(variant.as_str(), wire);
        assert_eq!(Provider::parse(wire), Some(variant));
        assert_eq!(wire.parse::<Provider>(), Ok(variant));
        let value = serde_json::to_value(variant).expect("provider must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: Provider = serde_json::from_value(value).expect("provider must deserialize");
        assert_eq!(decoded, variant);
    }
    assert_eq!(Provider::parse("future_provider"), None);
    assert!("future_provider".parse::<Provider>().is_err());
    assert!(Provider::Deepseek.is_chat());
    assert!(Provider::Zai.is_chat());
    assert!(!Provider::LocalJev.is_chat());
}

#[test]
fn events_fixture_round_trips_and_matches_literals() {
    let response: EventsResponse = assert_canonical_round_trip("events.json");
    assert_eq!(response.events.len(), 1);
    let event = &response.events[0];
    assert_eq!(
        event.seq,
        Sequence::try_from(1_u64).expect("seq fits in 53 bits")
    );
    assert_eq!(event.event_type, "example_event");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.actor.kind, ActorKind::Host);
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(event.refs.project_id, None);
    assert_eq!(event.refs.task_id, None);
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(event.refs.card_id, None);
    assert_eq!(event.refs.session_id, None);
    assert_eq!(event.payload, EventPayload::empty());
}

#[test]
fn command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::SetHubName(HubNameSet {
            hub_name: "Studio".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"set_hub_name","content":{"hubName":"Studio"}}"#
    );
}

#[test]
fn command_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("command_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::HubNameSet(HubNameSet {
            hub_name: "Studio".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&response.result).expect("result must encode"),
        r#"{"type":"hub_name_set","content":{"hubName":"Studio"}}"#
    );
}

#[test]
fn hub_name_set_event_fixture_round_trips_and_matches_literals() {
    let event: HubNameSetEvent = assert_canonical_round_trip("hub_name_set_event.json");
    assert_eq!(
        event.seq,
        Sequence::try_from(1_u64).expect("seq fits in 53 bits")
    );
    assert_eq!(event.event_type, EVENT_HUB_NAME_SET);
    assert_eq!(event.event_type, "hub_name_set");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(event.refs.project_id, None);
    assert_eq!(event.refs.task_id, None);
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(event.refs.card_id, None);
    assert_eq!(event.refs.session_id, None);
    assert_eq!(
        event.payload,
        HubNameSet {
            hub_name: "Studio".to_string(),
        }
    );
}

#[test]
fn event_payload_from_hub_name_set_produces_single_hub_name_field() {
    let payload = EventPayload::from_hub_name_set(&HubNameSet {
        hub_name: "Studio".to_string(),
    });
    assert_eq!(payload.fields.len(), 1);
    assert_eq!(
        payload.fields.get("hubName"),
        Some(&serde_json::Value::String("Studio".to_string()))
    );
    assert_eq!(
        serde_json::to_string(&payload).expect("payload must encode"),
        r#"{"hubName":"Studio"}"#
    );
}

#[test]
fn event_payload_from_model_role_changed_produces_set_and_clear_fields() {
    let set_payload = EventPayload::from_model_role_changed(&ModelRoleChangedPayload {
        role: ModelRole::SpecialCircumstances,
        provider: Some(Provider::Zai),
        model_id: Some("glm-5.3-flashx".to_string()),
        thinking_level: Some(ThinkingLevel::High),
    });
    assert_eq!(set_payload.fields.len(), 4);
    assert_eq!(
        serde_json::to_string(&set_payload).expect("payload must encode"),
        r#"{"modelId":"glm-5.3-flashx","provider":"zai","role":"special_circumstances","thinkingLevel":"high"}"#
    );

    let cleared_payload = EventPayload::from_model_role_changed(&ModelRoleChangedPayload {
        role: ModelRole::Mind,
        provider: None,
        model_id: None,
        thinking_level: None,
    });
    assert_eq!(cleared_payload.fields.len(), 1);
    assert_eq!(
        serde_json::to_string(&cleared_payload).expect("payload must encode"),
        r#"{"role":"mind"}"#
    );
}

#[test]
fn generic_event_decodes_model_role_changed_fixtures_preserving_payload() {
    let event: Event = decode_fixture("model_role_changed_event.json");
    assert_eq!(event.event_type, "model_role_changed");
    assert_eq!(
        event.payload,
        EventPayload::from_model_role_changed(&ModelRoleChangedPayload {
            role: ModelRole::SpecialCircumstances,
            provider: Some(Provider::Zai),
            model_id: Some("glm-5.3-flashx".to_string()),
            thinking_level: Some(ThinkingLevel::High),
        })
    );

    let cleared: Event = decode_fixture("model_role_changed_cleared_event.json");
    assert_eq!(cleared.event_type, "model_role_changed");
    assert_eq!(
        cleared.payload,
        EventPayload::from_model_role_changed(&ModelRoleChangedPayload {
            role: ModelRole::Mind,
            provider: None,
            model_id: None,
            thinking_level: None,
        })
    );
}

#[test]
fn generic_event_decodes_hub_name_set_fixture_preserving_payload() {
    let raw = read_fixture("hub_name_set_event.json");
    let trimmed = raw.strip_suffix('\n').expect("fixture ends with newline");
    let event: Event = serde_json::from_str(trimmed).expect("fixture must decode");
    assert_eq!(event.event_type, "hub_name_set");
    assert_eq!(
        event.payload.fields.get("hubName"),
        Some(&serde_json::Value::String("Studio".to_string()))
    );
    assert_eq!(
        event.payload,
        EventPayload::from_hub_name_set(&HubNameSet {
            hub_name: "Studio".to_string(),
        })
    );
}

#[test]
fn session_renewed_event_fixture_round_trips_and_matches_literals() {
    let event: SessionRenewedEvent = assert_canonical_round_trip("session_renewed_event.json");
    assert_eq!(event.seq, sequence(6));
    assert_eq!(event.event_type, EVENT_SESSION_RENEWED);
    assert_eq!(event.event_type, "session_renewed");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:53:00.000Z");
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.drone_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000005")
    );
    assert_eq!(event.refs.card_id, None);
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000802")
    );
    assert_eq!(
        event.payload,
        SessionRenewedPayload {
            previous_session_id: "0190d8f0-0000-7000-8000-000000000801".to_string(),
            session_id: "0190d8f0-0000-7000-8000-000000000802".to_string(),
            reason: SessionRenewedReason::FileMissing,
            resume_failure: None,
        }
    );

    let value = fixture_value("session_renewed_event.json");
    assert_eq!(
        value["payload"],
        serde_json::json!({
            "previousSessionId": "0190d8f0-0000-7000-8000-000000000801",
            "reason": "file_missing",
            "sessionId": "0190d8f0-0000-7000-8000-000000000802",
        })
    );
}

#[test]
fn session_renewed_context_overflow_event_fixture_round_trips_and_matches_literals() {
    let event: SessionRenewedEvent =
        assert_canonical_round_trip("session_renewed_context_overflow_event.json");
    assert_eq!(event.seq, sequence(8));
    assert_eq!(event.event_type, EVENT_SESSION_RENEWED);
    assert_eq!(event.created_at, "2026-12-16T16:56:00.000Z");
    assert_eq!(
        event.payload,
        SessionRenewedPayload {
            previous_session_id: "0190d8f0-0000-7000-8000-000000000801".to_string(),
            session_id: "0190d8f0-0000-7000-8000-000000000802".to_string(),
            reason: SessionRenewedReason::ContextOverflow,
            resume_failure: None,
        }
    );
    assert_eq!(
        fixture_value("session_renewed_context_overflow_event.json")["payload"],
        serde_json::json!({
            "previousSessionId": "0190d8f0-0000-7000-8000-000000000801",
            "reason": "context_overflow",
            "sessionId": "0190d8f0-0000-7000-8000-000000000802",
        })
    );
}

#[test]
fn session_renewed_wire_values_match_documented_values() {
    let kind_cases: [(SessionKind, &str); 2] =
        [(SessionKind::Mind, "mind"), (SessionKind::Drone, "drone")];
    for (kind, wire) in kind_cases {
        assert_eq!(kind.as_str(), wire);
        assert_eq!(
            serde_json::to_string(&kind).expect("kind encodes"),
            format!("\"{wire}\"")
        );
        assert_eq!(
            serde_json::from_str::<SessionKind>(&format!("\"{wire}\"")).expect("kind decodes"),
            kind
        );
    }

    let reason_cases: [(SessionRenewedReason, &str); 6] = [
        (SessionRenewedReason::PromptChanged, "prompt_changed"),
        (SessionRenewedReason::ToolsChanged, "tools_changed"),
        (SessionRenewedReason::WorktreeChanged, "worktree_changed"),
        (SessionRenewedReason::FileMissing, "file_missing"),
        (SessionRenewedReason::FileCorrupt, "file_corrupt"),
        (SessionRenewedReason::ContextOverflow, "context_overflow"),
    ];
    for (reason, wire) in reason_cases {
        assert_eq!(reason.as_str(), wire);
        assert_eq!(
            serde_json::to_string(&reason).expect("reason encodes"),
            format!("\"{wire}\"")
        );
        assert_eq!(
            serde_json::from_str::<SessionRenewedReason>(&format!("\"{wire}\""))
                .expect("reason decodes"),
            reason
        );
    }
    assert!(
        serde_json::from_str::<SessionRenewedReason>("\"future_reason\"").is_err(),
        "unknown renewal reasons must be rejected"
    );

    let overflow_payload = SessionRenewedPayload {
        previous_session_id: "0190d8f0-0000-7000-8000-000000000801".to_string(),
        session_id: "0190d8f0-0000-7000-8000-000000000802".to_string(),
        reason: SessionRenewedReason::ContextOverflow,
        resume_failure: None,
    };
    let overflow_value =
        serde_json::to_value(&overflow_payload).expect("context overflow payload encodes");
    assert_eq!(
        overflow_value,
        serde_json::json!({
            "previousSessionId": "0190d8f0-0000-7000-8000-000000000801",
            "sessionId": "0190d8f0-0000-7000-8000-000000000802",
            "reason": "context_overflow",
        })
    );
    let overflow_decoded: SessionRenewedPayload =
        serde_json::from_value(overflow_value).expect("context overflow payload decodes");
    assert_eq!(overflow_decoded, overflow_payload);

    let failure_cases: [(SessionRenewedResumeFailure, &str); 22] = [
        (
            SessionRenewedResumeFailure::ReportedFileMismatch,
            "reported_file_mismatch",
        ),
        (
            SessionRenewedResumeFailure::ReportedFileInvalid,
            "reported_file_invalid",
        ),
        (
            SessionRenewedResumeFailure::ReportedFileSymlink,
            "reported_file_symlink",
        ),
        (
            SessionRenewedResumeFailure::StoredFileRefInvalid,
            "stored_file_ref_invalid",
        ),
        (
            SessionRenewedResumeFailure::ProviderKeyMissing,
            "provider_key_missing",
        ),
        (
            SessionRenewedResumeFailure::KeychainUnavailable,
            "keychain_unavailable",
        ),
        (
            SessionRenewedResumeFailure::KeychainFailure,
            "keychain_failure",
        ),
        (
            SessionRenewedResumeFailure::LaunchConfigInvalid,
            "launch_config_invalid",
        ),
        (
            SessionRenewedResumeFailure::LaunchEnvironmentInvalid,
            "launch_environment_invalid",
        ),
        (
            SessionRenewedResumeFailure::LaunchHookFailed,
            "launch_hook_failed",
        ),
        (
            SessionRenewedResumeFailure::LaunchArgumentsRejected,
            "launch_arguments_rejected",
        ),
        (
            SessionRenewedResumeFailure::LaunchIoFailed,
            "launch_io_failed",
        ),
        (
            SessionRenewedResumeFailure::ResumeStampInvalid,
            "resume_stamp_invalid",
        ),
        (SessionRenewedResumeFailure::RpcFraming, "rpc_framing"),
        (
            SessionRenewedResumeFailure::RpcQueueOverflow,
            "rpc_queue_overflow",
        ),
        (
            SessionRenewedResumeFailure::RpcCommandTimeout,
            "rpc_command_timeout",
        ),
        (
            SessionRenewedResumeFailure::RpcProcessExited,
            "rpc_process_exited",
        ),
        (SessionRenewedResumeFailure::RpcIo, "rpc_io"),
        (SessionRenewedResumeFailure::RpcDisposed, "rpc_disposed"),
        (
            SessionRenewedResumeFailure::RpcCapabilityMismatch,
            "rpc_capability_mismatch",
        ),
        (SessionRenewedResumeFailure::RpcProtocol, "rpc_protocol"),
        (
            SessionRenewedResumeFailure::RpcHandshakeTimeout,
            "rpc_handshake_timeout",
        ),
    ];
    for (failure, wire) in failure_cases {
        assert_eq!(failure.as_str(), wire);
        assert_eq!(
            serde_json::to_string(&failure).expect("resume failure encodes"),
            format!("\"{wire}\"")
        );
        assert_eq!(
            serde_json::from_str::<SessionRenewedResumeFailure>(&format!("\"{wire}\""))
                .expect("resume failure decodes"),
            failure
        );
    }
    assert!(
        serde_json::from_str::<SessionRenewedResumeFailure>("\"future_failure\"").is_err(),
        "unknown resume failure causes must be rejected"
    );
}

#[test]
fn session_renewed_event_tolerates_unknown_fields_on_decode() {
    let mut value = fixture_value("session_renewed_event.json");
    value["futureEventField"] = serde_json::json!(true);
    value["actor"]["futureActorField"] = serde_json::json!("ignored");
    value["refs"]["futureRefId"] = serde_json::json!("0190d8f0-0000-7000-8000-000000000099");
    value["payload"]["futurePayloadField"] = serde_json::json!(["ignored"]);
    let event: SessionRenewedEvent = serde_json::from_value(value)
        .expect("unknown session_renewed event fields must be ignored");
    assert_eq!(
        event,
        decode_fixture::<SessionRenewedEvent>("session_renewed_event.json")
    );
}

#[test]
fn event_payload_from_session_renewed_produces_compact_fields() {
    let payload = EventPayload::from_session_renewed(&SessionRenewedPayload {
        previous_session_id: "0190d8f0-0000-7000-8000-000000000801".to_string(),
        session_id: "0190d8f0-0000-7000-8000-000000000802".to_string(),
        reason: SessionRenewedReason::PromptChanged,
        resume_failure: None,
    });
    assert_eq!(payload.fields.len(), 3);
    assert_eq!(
        payload.fields.get("previousSessionId"),
        Some(&serde_json::json!("0190d8f0-0000-7000-8000-000000000801"))
    );
    assert_eq!(
        payload.fields.get("sessionId"),
        Some(&serde_json::json!("0190d8f0-0000-7000-8000-000000000802"))
    );
    assert_eq!(
        payload.fields.get("reason"),
        Some(&serde_json::json!("prompt_changed"))
    );
    assert!(
        !payload.fields.contains_key("resumeFailure"),
        "absent resume_failure must stay absent"
    );
    assert_eq!(
        serde_json::to_string(&payload).expect("payload must encode"),
        r#"{"previousSessionId":"0190d8f0-0000-7000-8000-000000000801","reason":"prompt_changed","sessionId":"0190d8f0-0000-7000-8000-000000000802"}"#
    );

    let failed_resume_payload = EventPayload::from_session_renewed(&SessionRenewedPayload {
        previous_session_id: "0190d8f0-0000-7000-8000-000000000801".to_string(),
        session_id: "0190d8f0-0000-7000-8000-000000000802".to_string(),
        reason: SessionRenewedReason::FileCorrupt,
        resume_failure: Some(SessionRenewedResumeFailure::ReportedFileMismatch),
    });
    assert_eq!(failed_resume_payload.fields.len(), 4);
    assert_eq!(
        failed_resume_payload.fields.get("resumeFailure"),
        Some(&serde_json::json!("reported_file_mismatch"))
    );
    assert_eq!(
        serde_json::to_string(&failed_resume_payload).expect("payload must encode"),
        r#"{"previousSessionId":"0190d8f0-0000-7000-8000-000000000801","reason":"file_corrupt","resumeFailure":"reported_file_mismatch","sessionId":"0190d8f0-0000-7000-8000-000000000802"}"#
    );
}

#[test]
fn session_renewed_resume_failure_event_fixture_round_trips_and_matches_literals() {
    let event: SessionRenewedEvent =
        assert_canonical_round_trip("session_renewed_resume_failure_event.json");
    assert_eq!(event.seq, sequence(7));
    assert_eq!(event.event_type, EVENT_SESSION_RENEWED);
    assert_eq!(event.created_at, "2026-12-16T16:54:00.000Z");
    assert_eq!(
        event.payload,
        SessionRenewedPayload {
            previous_session_id: "0190d8f0-0000-7000-8000-000000000801".to_string(),
            session_id: "0190d8f0-0000-7000-8000-000000000802".to_string(),
            reason: SessionRenewedReason::FileCorrupt,
            resume_failure: Some(SessionRenewedResumeFailure::ReportedFileMismatch),
        }
    );

    let value = fixture_value("session_renewed_resume_failure_event.json");
    assert_eq!(
        value["payload"],
        serde_json::json!({
            "previousSessionId": "0190d8f0-0000-7000-8000-000000000801",
            "reason": "file_corrupt",
            "resumeFailure": "reported_file_mismatch",
            "sessionId": "0190d8f0-0000-7000-8000-000000000802",
        })
    );
}

#[test]
fn session_renewed_resume_failure_event_tolerates_unknown_fields_on_decode() {
    let mut value = fixture_value("session_renewed_resume_failure_event.json");
    value["futureEventField"] = serde_json::json!(true);
    value["payload"]["futurePayloadField"] = serde_json::json!(["ignored"]);
    let event: SessionRenewedEvent = serde_json::from_value(value)
        .expect("unknown session_renewed resume failure fields must be ignored");
    assert_eq!(
        event,
        decode_fixture::<SessionRenewedEvent>("session_renewed_resume_failure_event.json")
    );
}

#[test]
fn generic_event_decodes_session_renewed_resume_failure_fixture_preserving_payload() {
    let event: SessionRenewedEvent = decode_fixture("session_renewed_resume_failure_event.json");
    let generic: Event = decode_fixture("session_renewed_resume_failure_event.json");
    assert_eq!(generic.event_type, EVENT_SESSION_RENEWED);
    assert_eq!(generic.refs, event.refs);
    assert_eq!(
        generic.payload,
        EventPayload::from_session_renewed(&event.payload)
    );
    assert_eq!(
        generic.payload.fields.get("resumeFailure"),
        Some(&serde_json::Value::String(
            "reported_file_mismatch".to_string()
        ))
    );
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(
            &fixture_value("session_renewed_resume_failure_event.json")["payload"]
        )
        .expect("fixture payload must encode")
    );
}

#[test]
fn generic_event_decodes_session_renewed_fixture_preserving_payload() {
    let event: SessionRenewedEvent = decode_fixture("session_renewed_event.json");
    let generic: Event = decode_fixture("session_renewed_event.json");
    assert_eq!(generic.seq, sequence(6));
    assert_eq!(generic.event_type, EVENT_SESSION_RENEWED);
    assert_eq!(generic.event_type, "session_renewed");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:53:00.000Z");
    assert_eq!(generic.refs, event.refs);
    assert_eq!(
        generic.payload,
        EventPayload::from_session_renewed(&event.payload)
    );
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("session_renewed_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn session_renewed_is_not_part_of_session_event_union() {
    let error = serde_json::from_str::<SessionEvent>(r#"{"type":"session_renewed","content":{}}"#)
        .expect_err("session_renewed must not decode as a normalized SessionEvent");
    assert!(
        error.to_string().contains("session_renewed"),
        "unknown tag error should name session_renewed: {error}"
    );
}

#[test]
fn ws_hello_fixture_round_trips_and_matches_literals() {
    let frame: HelloFrame = assert_canonical_round_trip("ws_hello.json");
    assert_eq!(frame.kind, ClientFrameKind::Hello);
    assert_eq!(frame.after_seq, sequence(1234));
    assert_eq!(frame.protocol_version, PROTOCOL_VERSION);
    assert_eq!(frame.record_id, "0190d8f0-0000-7000-8000-000000000000");

    let union: ClientFrame = decode_fixture("ws_hello.json");
    assert_eq!(union, ClientFrame::Hello(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("hello frame must encode"),
        serde_json::json!({
            "afterSeq": 1234,
            "kind": "hello",
            "protocolVersion": "1.0.0",
            "recordId": "0190d8f0-0000-7000-8000-000000000000",
        })
    );
}

#[test]
fn ws_welcome_fixture_round_trips_and_matches_literals() {
    let frame: WelcomeFrame = assert_canonical_round_trip("ws_welcome.json");
    assert_eq!(frame.kind, ServerFrameKind::Welcome);
    assert_eq!(frame.protocol_version, PROTOCOL_VERSION);
    assert_eq!(frame.record_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(frame.seq, sequence(1234));

    let union: ServerFrame = decode_fixture("ws_welcome.json");
    assert_eq!(union, ServerFrame::Welcome(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("welcome frame must encode"),
        serde_json::json!({
            "kind": "welcome",
            "protocolVersion": "1.0.0",
            "recordId": "0190d8f0-0000-7000-8000-000000000000",
            "seq": 1234,
        })
    );
}

#[test]
fn ws_event_fixture_round_trips_and_matches_literals() {
    let frame: EventFrame = assert_canonical_round_trip("ws_event.json");
    assert_eq!(frame.kind, ServerFrameKind::Event);
    assert_eq!(frame.event.seq, sequence(1235));
    assert_eq!(frame.event.event_type, "example_event");
    assert_eq!(
        frame.event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(frame.event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        frame.event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        frame.event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        frame.event.refs.drone_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000005")
    );
    assert_eq!(
        frame.event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000006")
    );
    assert_eq!(
        frame.event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(frame.event.payload, EventPayload::empty());

    let union: ServerFrame = decode_fixture("ws_event.json");
    assert_eq!(union, ServerFrame::Event(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("event frame must encode"),
        fixture_value("ws_event.json")
    );
}

#[test]
fn ws_error_fixture_round_trips_and_matches_literals() {
    let frame: ErrorFrame = assert_canonical_round_trip("ws_error.json");
    assert_eq!(frame.kind, ServerFrameKind::Error);
    assert_eq!(frame.error.code, ErrorCode::ProtocolIncompatible);
    assert_eq!(frame.error.message, "protocol version incompatible");
    assert_eq!(
        frame.error.request_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000000")
    );
    assert!(!frame.error.retryable);

    let union: ServerFrame = decode_fixture("ws_error.json");
    assert_eq!(union, ServerFrame::Error(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("error frame must encode"),
        fixture_value("ws_error.json")
    );
}

#[test]
fn ws_resync_required_fixture_round_trips_and_matches_literals() {
    let frame: ResyncRequiredFrame = assert_canonical_round_trip("ws_resync_required.json");
    assert_eq!(frame.kind, ServerFrameKind::ResyncRequired);
    assert_eq!(frame.reason, ResyncReason::RecordMismatch);

    let union: ServerFrame = decode_fixture("ws_resync_required.json");
    assert_eq!(union, ServerFrame::ResyncRequired(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("resync_required frame must encode"),
        serde_json::json!({
            "kind": "resync_required",
            "reason": "record_mismatch",
        })
    );
}

#[test]
fn ws_subscribe_stream_fixture_round_trips_and_matches_literals() {
    let frame: SubscribeStreamFrame = assert_canonical_round_trip("ws_subscribe_stream.json");
    assert_eq!(frame.kind, ClientFrameKind::SubscribeStream);
    assert_eq!(frame.stream_id, "0190d8f0-0000-7000-8000-000000000001");
    assert_eq!(
        frame.topic,
        StreamTopic::Session {
            session_id: "0190d8f0-0000-7000-8000-000000000002".to_string(),
        }
    );

    let union: ClientFrame = decode_fixture("ws_subscribe_stream.json");
    assert_eq!(union, ClientFrame::SubscribeStream(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("subscribe_stream frame must encode"),
        serde_json::json!({
            "kind": "subscribe_stream",
            "streamId": "0190d8f0-0000-7000-8000-000000000001",
            "topic": {
                "kind": "session",
                "sessionId": "0190d8f0-0000-7000-8000-000000000002",
            },
        })
    );
}

#[test]
fn ws_unsubscribe_stream_fixture_round_trips_and_matches_literals() {
    let frame: UnsubscribeStreamFrame = assert_canonical_round_trip("ws_unsubscribe_stream.json");
    assert_eq!(frame.kind, ClientFrameKind::UnsubscribeStream);
    assert_eq!(frame.stream_id, "0190d8f0-0000-7000-8000-000000000001");

    let union: ClientFrame = decode_fixture("ws_unsubscribe_stream.json");
    assert_eq!(union, ClientFrame::UnsubscribeStream(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("unsubscribe_stream frame must encode"),
        serde_json::json!({
            "kind": "unsubscribe_stream",
            "streamId": "0190d8f0-0000-7000-8000-000000000001",
        })
    );
}

#[test]
fn ws_stream_fixture_round_trips_and_matches_literals() {
    let frame: StreamFrame = assert_canonical_round_trip("ws_stream.json");
    assert_eq!(frame.kind, ServerFrameKind::Stream);
    assert_eq!(frame.stream_id, "0190d8f0-0000-7000-8000-000000000001");
    assert_eq!(frame.stream_seq, sequence(1));
    assert_eq!(frame.payload, EventPayload::empty());

    let union: ServerFrame = decode_fixture("ws_stream.json");
    assert_eq!(union, ServerFrame::Stream(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("stream frame must encode"),
        serde_json::json!({
            "kind": "stream",
            "payload": {},
            "streamId": "0190d8f0-0000-7000-8000-000000000001",
            "streamSeq": 1,
        })
    );
}

#[test]
fn ws_frames_tolerate_unknown_fields_on_decode() {
    let hello: ClientFrame = serde_json::from_str(
        r#"{"afterSeq":1234,"kind":"hello","protocolVersion":"1.0.0","recordId":"0190d8f0-0000-7000-8000-000000000000","futureField":{"nested":true}}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        hello,
        ClientFrame::Hello(HelloFrame {
            after_seq: sequence(1234),
            kind: ClientFrameKind::Hello,
            protocol_version: "1.0.0".to_string(),
            record_id: "0190d8f0-0000-7000-8000-000000000000".to_string(),
        })
    );

    let error: ServerFrame = serde_json::from_str(
        r#"{"error":{"code":"protocol_incompatible","message":"protocol version incompatible","requestId":"0190d8f0-0000-7000-8000-000000000000","retryable":false,"extra":"ignored"},"kind":"error","extraTop":1}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        error,
        ServerFrame::Error(ErrorFrame {
            error: ErrorBody {
                code: ErrorCode::ProtocolIncompatible,
                message: "protocol version incompatible".to_string(),
                request_id: Some("0190d8f0-0000-7000-8000-000000000000".to_string()),
                retryable: false,
                details: None,
            },
            kind: ServerFrameKind::Error,
        })
    );
}

#[test]
fn ws_unknown_frame_kind_is_rejected() {
    assert!(serde_json::from_str::<ClientFrame>(r#"{"kind":"welcome"}"#).is_err());
    assert!(serde_json::from_str::<ServerFrame>(r#"{"kind":"hello"}"#).is_err());
    assert!(serde_json::from_str::<ClientFrame>(r#"{"afterSeq":0}"#).is_err());
}

#[test]
fn every_resync_reason_maps_between_variant_and_wire_string() {
    let table = [
        (ResyncReason::RecordMismatch, "record_mismatch"),
        (ResyncReason::InvalidCursor, "invalid_cursor"),
        (ResyncReason::CursorOutOfRange, "cursor_out_of_range"),
        (ResyncReason::GapDetected, "gap_detected"),
    ];

    for (reason, wire) in table {
        let value = serde_json::to_value(reason).expect("must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ResyncReason = serde_json::from_value(value).expect("must deserialize");
        assert_eq!(decoded, reason);
    }

    assert_eq!(
        serde_json::to_value(StreamTopicKind::Session).expect("must serialize"),
        serde_json::Value::String("session".to_string())
    );
}

#[test]
fn ws_close_codes_match_documented_values() {
    assert_eq!(WS_CLOSE_PROTOCOL_INCOMPATIBLE, 4400);
    assert_eq!(WS_CLOSE_UNAUTHORIZED, 4401);
    assert_eq!(WS_CLOSE_FORBIDDEN, 4403);
}

#[test]
fn protocol_major_parsing_and_compatibility_match_documented_values() {
    assert_eq!(parse_protocol_major(PROTOCOL_VERSION), Some(1));
    assert_eq!(parse_protocol_major("1.0.0"), Some(1));
    assert_eq!(parse_protocol_major("1.9.9"), Some(1));
    assert_eq!(parse_protocol_major("2.0.0"), Some(2));
    assert_eq!(parse_protocol_major("10.2.3"), Some(10));

    for invalid in [
        "", "1", "1.0", "1.0.0.0", "a.0.0", "1..0", "1.0.x", " 1.0.0", "-1.0.0",
    ] {
        assert_eq!(parse_protocol_major(invalid), None, "invalid: {invalid:?}");
        assert!(!protocol_major_matches(invalid), "invalid: {invalid:?}");
    }

    assert!(protocol_major_matches("1.0.0"));
    assert!(protocol_major_matches("1.5.2"));
    assert!(!protocol_major_matches("0.9.9"));
    assert!(!protocol_major_matches("2.0.0"));
}

fn open_provider_settings_effect() -> CardEffect {
    CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings {
        provider: Provider::Deepseek,
    })
}

fn retry_turn_effect() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

fn use_other_provider_effect() -> CardEffect {
    CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::Drone,
        provider: Provider::Zai,
        cutoff_id: Some(CUTOFF_ID.to_string()),
    })
}

fn use_other_provider_special_circumstances_effect() -> CardEffect {
    CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::SpecialCircumstances,
        provider: Provider::Zai,
        cutoff_id: None,
    })
}

fn start_new_session_effect() -> CardEffect {
    CardEffect::StartNewSession(CardEffectStartNewSession {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

#[test]
fn card_fixture_round_trips_and_matches_literals() {
    let card: Card = assert_canonical_round_trip("card.json");
    assert_eq!(card.id, "0190d8f0-0000-7000-8000-000000000101");
    assert_eq!(
        card.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        card.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(card.drone_id, None);
    assert_eq!(
        card.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(card.title, "Could not reach DeepSeek");
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(
        card.current_revision_id,
        "0190d8f0-0000-7000-8000-000000000102"
    );
    assert_eq!(card.evidence, None);
    assert_eq!(card.read_at, None);
    assert_eq!(card.answered_at, None);
    assert_eq!(card.withdrawn_at, None);
    assert_eq!(card.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(card.updated_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(card.actions.len(), 2);

    let effect_action = &card.actions[0];
    assert_eq!(effect_action.id, "action_retry");
    assert_eq!(effect_action.label, "Try again");
    assert_eq!(effect_action.default, None);
    assert_eq!(effect_action.danger, Some(false));
    assert_eq!(effect_action.declines, Some(false));
    assert_eq!(effect_action.effect, Some(retry_turn_effect()));

    let reply_action = &card.actions[1];
    assert_eq!(reply_action.id, "action_wait");
    assert_eq!(reply_action.label, "Keep waiting");
    assert_eq!(reply_action.default, Some(true));
    assert_eq!(reply_action.danger, None);
    assert_eq!(reply_action.declines, None);
    assert_eq!(reply_action.effect, None);

    // Non-empty actions make this fixture a decision.
    assert!(!card.actions.is_empty());

    let value = serde_json::to_value(&card).expect("card must encode");
    let object = value.as_object().expect("card encodes as object");
    assert!(!object.contains_key("kind"));
    assert!(!object.contains_key("body"));
    assert!(!object.contains_key("evidence"));
}

#[test]
fn card_note_fixture_round_trips_and_matches_literals() {
    let card: Card = assert_canonical_round_trip("card_note.json");
    assert_eq!(card.id, "0190d8f0-0000-7000-8000-000000000111");
    assert_eq!(card.author, CardAuthor::Mind);
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.title, "Plan ready");
    assert_eq!(card.read_at.as_deref(), Some("2026-12-16T16:52:00.000Z"));
    assert_eq!(card.answered_at, None);
    assert_eq!(card.withdrawn_at, None);
    assert_eq!(card.drone_id, None);
    assert_eq!(card.session_id, None);
    assert_eq!(card.evidence, None);
    assert!(card.actions.is_empty());
    // Empty actions make this fixture a note.
}

#[test]
fn card_revision_fixture_round_trips_and_matches_literals() {
    let revision: CardRevision = assert_canonical_round_trip("card_revision.json");
    assert_eq!(revision.revision_id, "0190d8f0-0000-7000-8000-000000000102");
    assert_eq!(revision.card_id, "0190d8f0-0000-7000-8000-000000000101");
    assert_eq!(revision.body, "<p>Try again when ready.</p>");
    assert_eq!(
        revision.sha256,
        "4a8f86f0736c35aa5f61fb30e6f12374fab3bf969893c539e087f499cfa6962a"
    );
    assert_eq!(revision.revision_number, sequence(1));
    assert_eq!(revision.created_at, "2026-12-16T16:50:20.617Z");
}

#[test]
fn card_revision_media_scripts_fixture_round_trips_and_matches_literals() {
    let revision: CardRevision = assert_canonical_round_trip("card_revision_media_scripts.json");
    assert_eq!(revision.revision_id, "0190d8f0-0000-7000-8000-000000000132");
    assert_eq!(revision.card_id, "0190d8f0-0000-7000-8000-000000000131");
    assert_eq!(
        revision.sha256,
        "8575d72b0cfc5fb2b3a7209893bbbd56c0db0575183e063704fd19fe5eebd934"
    );
    assert_eq!(revision.revision_number, sequence(2));
    assert_eq!(revision.created_at, "2026-12-16T16:55:00.000Z");
    for media in [
        "data:image/png;base64,",
        "data:image/jpeg;base64,",
        "data:image/gif;base64,",
        "data:image/webp;base64,",
    ] {
        assert!(revision.body.contains(media), "missing {media}");
    }
    assert_eq!(revision.body.matches("<script>").count(), 2);
    assert!(!revision.body.contains('\r'));
    assert_eq!(
        revision.body,
        r#"<img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="><img src="data:image/jpeg;base64,/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q=="><img src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"><img src="data:image/webp;base64,UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA"><script>console.log("one");</script><script>const x = 1 + 1;</script>"#
    );
}

#[test]
fn card_action_fixture_round_trips_and_matches_literals() {
    let action: CardAction = assert_canonical_round_trip("card_action.json");
    assert_eq!(action.id, "action_open_settings");
    assert_eq!(action.label, "Open Settings");
    assert_eq!(action.default, Some(true));
    assert_eq!(action.danger, Some(false));
    assert_eq!(action.declines, Some(false));
    assert_eq!(action.effect, Some(open_provider_settings_effect()));
}

#[test]
fn card_effect_fixture_round_trips_and_matches_literals() {
    let effect: CardEffect = assert_canonical_round_trip("card_effect.json");
    assert_eq!(effect, retry_turn_effect());
    assert_eq!(
        serde_json::to_string(&effect).expect("effect must encode"),
        r#"{"type":"retry_turn","content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}"#
    );
}

#[test]
fn card_effect_use_other_provider_fixture_round_trips_and_matches_literals() {
    let effect: CardEffect = assert_canonical_round_trip("card_effect_use_other_provider.json");
    assert_eq!(effect, use_other_provider_special_circumstances_effect());
    assert_eq!(
        serde_json::to_string(&effect).expect("effect must encode"),
        r#"{"type":"use_other_provider","content":{"targetRole":"special_circumstances","provider":"zai","cutoffId":null}}"#
    );
}

#[test]
fn use_other_provider_null_cutoff_special_circumstances_round_trips() {
    // TES-85: `use_other_provider` accepts a null cutoff for role-override-only
    // re-pinning (special_circumstances) with no paused-turn retry. The null
    // encodes as an explicit `"cutoffId":null`.
    let wire = r#"{"type":"use_other_provider","content":{"cutoffId":null,"provider":"zai","targetRole":"special_circumstances"}}"#;
    let effect: CardEffect = serde_json::from_str(wire).expect("null cutoffId must decode");
    assert_eq!(effect, use_other_provider_special_circumstances_effect());
    let encoded = serde_json::to_string(&effect).expect("effect must encode");
    assert_eq!(
        encoded,
        r#"{"type":"use_other_provider","content":{"targetRole":"special_circumstances","provider":"zai","cutoffId":null}}"#
    );

    // A missing `cutoffId` decodes to `None` (like other nullable wire fields)
    // and re-encodes as the explicit null.
    let absent = r#"{"type":"use_other_provider","content":{"provider":"zai","targetRole":"special_circumstances"}}"#;
    let decoded_absent: CardEffect =
        serde_json::from_str(absent).expect("absent cutoffId must decode to None");
    assert_eq!(
        decoded_absent,
        use_other_provider_special_circumstances_effect()
    );
    assert_eq!(
        serde_json::to_string(&decoded_absent).expect("effect must encode"),
        encoded
    );
}

#[test]
fn card_snapshot_fixture_round_trips_and_matches_literals() {
    let snapshot: CardSnapshot = assert_canonical_round_trip("card_snapshot.json");
    assert_eq!(snapshot.id, "0190d8f0-0000-7000-8000-000000000121");
    assert_eq!(snapshot.project_id, None);
    assert_eq!(snapshot.task_id, None);
    assert_eq!(snapshot.drone_id, None);
    assert_eq!(snapshot.session_id, None);
    assert_eq!(snapshot.author, CardAuthor::Host);
    assert_eq!(snapshot.title, "Snapshot card");
    assert_eq!(snapshot.status, CardStatus::Open);
    assert_eq!(
        snapshot.current_revision_id,
        "0190d8f0-0000-7000-8000-000000000122"
    );
    assert_eq!(snapshot.actions.len(), 1);
    assert_eq!(snapshot.actions[0].id, "action_acknowledge");
    assert_eq!(snapshot.actions[0].default, Some(true));
    assert_eq!(snapshot.evidence, None);
    assert_eq!(snapshot.read_at, None);
    assert_eq!(snapshot.answered_at, None);
    assert_eq!(snapshot.withdrawn_at, None);
    assert_eq!(snapshot.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(snapshot.updated_at, "2026-12-16T16:50:20.617Z");

    let value = serde_json::to_value(&snapshot).expect("snapshot must encode");
    let object = value.as_object().expect("snapshot encodes as object");
    assert!(!object.contains_key("kind"));
    assert!(!object.contains_key("body"));
    assert!(
        !object.contains_key("evidence"),
        "absent snapshot evidence is omitted"
    );
}

#[test]
fn card_evidence_fixture_round_trips_and_matches_literals() {
    let evidence: CardEvidence = assert_canonical_round_trip("card_evidence.json");
    assert_eq!(
        evidence.what_changed,
        "Added typed Card evidence and check projection"
    );
    assert_eq!(evidence.verified, "Rust contract and core tests pass");
    assert_eq!(
        evidence.risk,
        "Low; additive fields with absent-by-default encoding"
    );
    assert_eq!(evidence.not_done, "Desktop and iOS host chrome rendering");
    assert_eq!(
        evidence.pictures,
        CardPictures {
            before: vec![CardPicture {
                artifact_id: "0190d8f0-0000-7000-8000-000000000201".to_string(),
                caption: "Before".to_string(),
                alt: "Card without evidence".to_string(),
                is_new: None,
            }],
            after: vec![CardPicture {
                artifact_id: "0190d8f0-0000-7000-8000-000000000202".to_string(),
                caption: "After".to_string(),
                alt: "Card showing evidence rows".to_string(),
                is_new: Some(true),
            }],
        }
    );
    assert_eq!(
        evidence.checks,
        vec![
            CardCheck {
                name: "cargo test -p tessik-core".to_string(),
                status: CheckStatus::Passed,
                summary: Some("All core tests passed".to_string()),
                log_artifact_id: Some("0190d8f0-0000-7000-8000-000000000203".to_string()),
            },
            CardCheck {
                name: "swift test".to_string(),
                status: CheckStatus::Skipped,
                summary: Some("Updated in a later unit".to_string()),
                log_artifact_id: None,
            },
        ]
    );

    let snapshot = evidence.snapshot();
    assert_eq!(snapshot.pictures, evidence.pictures);
    assert_eq!(snapshot.checks, evidence.checks);
}

#[test]
fn card_with_evidence_fixture_round_trips_and_matches_literals() {
    let card: Card = assert_canonical_round_trip("card_with_evidence.json");
    let evidence: CardEvidence = decode_fixture("card_evidence.json");
    assert_eq!(card.id, "0190d8f0-0000-7000-8000-000000000101");
    assert_eq!(card.evidence, Some(evidence));
    assert_eq!(card.actions.len(), 2);
    assert_eq!(card.actions[0].effect, Some(retry_turn_effect()));
}

#[test]
fn card_snapshot_with_evidence_fixture_round_trips_and_matches_literals() {
    let snapshot: CardSnapshot = assert_canonical_round_trip("card_snapshot_with_evidence.json");
    let full: CardEvidence = decode_fixture("card_evidence.json");
    let evidence: CardEvidenceSnapshot = snapshot.evidence.clone().expect("snapshot evidence");
    assert_eq!(evidence.pictures, full.pictures);
    assert_eq!(evidence.checks, full.checks);
    assert_eq!(evidence, full.snapshot());

    let value = serde_json::to_value(&snapshot).expect("snapshot must encode");
    let encoded_evidence = value["evidence"]
        .as_object()
        .expect("snapshot evidence encodes as object");
    assert!(encoded_evidence.contains_key("pictures"));
    assert!(encoded_evidence.contains_key("checks"));
    for narrative in ["whatChanged", "verified", "risk", "notDone"] {
        assert!(
            !encoded_evidence.contains_key(narrative),
            "snapshot evidence must omit {narrative}"
        );
    }
}

#[test]
fn check_fact_local_fixture_round_trips_and_matches_literals() {
    let fact: CheckFact = assert_canonical_round_trip("check_fact_local.json");
    assert_eq!(fact.id, "0190d8f0-0000-7000-8000-000000000301");
    assert_eq!(fact.repo_id, "0190d8f0-0000-7000-8000-000000000310");
    assert_eq!(fact.task_id, None);
    assert_eq!(fact.drone_id, None);
    assert_eq!(fact.commit_sha, "0123456789abcdef0123456789abcdef01234567");
    assert_eq!(fact.source, CheckSource::Local);
    assert_eq!(fact.name, "cargo test -p tessik-core");
    assert_eq!(fact.status, CheckStatus::Passed);
    assert_eq!(fact.summary, "All core tests passed");
    assert_eq!(fact.external_id, None);
    assert_eq!(
        fact.log_artifact_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000203")
    );
    assert_eq!(fact.change_ref, None);
    assert_eq!(fact.observed_at, "2026-12-20T10:15:30.000Z");

    let raw = fixture_trimmed("check_fact_local.json");
    assert!(raw.contains(r#""taskId":null"#));
    assert!(raw.contains(r#""droneId":null"#));
    assert!(!raw.contains("externalId"));
    assert!(!raw.contains("changeRef"));
}

#[test]
fn check_fact_github_fixture_round_trips_and_matches_literals() {
    let fact: CheckFact = assert_canonical_round_trip("check_fact_github.json");
    assert_eq!(fact.id, "0190d8f0-0000-7000-8000-000000000302");
    assert_eq!(
        fact.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        fact.drone_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000005")
    );
    assert_eq!(fact.source, CheckSource::Github);
    assert_eq!(fact.status, CheckStatus::Failed);
    assert_eq!(fact.external_id.as_deref(), Some("check-run:98765"));
    assert_eq!(
        fact.log_artifact_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000203")
    );
    assert_eq!(fact.change_ref.as_deref(), Some("owner/repo#42"));
    assert_eq!(fact.observed_at, "2026-12-20T11:00:00.000Z");
}

#[test]
fn check_status_and_source_wire_values_match_documented_values() {
    let statuses = [
        (CheckStatus::Passed, "passed"),
        (CheckStatus::Failed, "failed"),
        (CheckStatus::Skipped, "skipped"),
        (CheckStatus::Running, "running"),
        (CheckStatus::Unknown, "unknown"),
    ];
    for (status, wire) in statuses {
        let value = serde_json::to_value(status).expect("status must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: CheckStatus = serde_json::from_value(value).expect("status must deserialize");
        assert_eq!(decoded, status);
    }
    for invalid in [r#""future""#, r#""Passed""#, r#""""#, "1", "null"] {
        assert!(
            serde_json::from_str::<CheckStatus>(invalid).is_err(),
            "invalid check status must fail: {invalid}"
        );
    }

    let sources = [
        (CheckSource::Local, "local"),
        (CheckSource::Github, "github"),
    ];
    for (source, wire) in sources {
        let value = serde_json::to_value(source).expect("source must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: CheckSource = serde_json::from_value(value).expect("source must deserialize");
        assert_eq!(decoded, source);
    }
    for invalid in [r#""future""#, r#""GitHub""#, r#""""#, "1", "null"] {
        assert!(
            serde_json::from_str::<CheckSource>(invalid).is_err(),
            "invalid check source must fail: {invalid}"
        );
    }

    let mut fact_value = fixture_value("check_fact_local.json");
    fact_value["status"] = serde_json::json!("flaky");
    assert!(
        serde_json::from_value::<CheckFact>(fact_value).is_err(),
        "CheckFact must refuse an unknown check status"
    );
    let mut fact_value = fixture_value("check_fact_local.json");
    fact_value["source"] = serde_json::json!("gitlab");
    assert!(
        serde_json::from_value::<CheckFact>(fact_value).is_err(),
        "CheckFact must refuse an unknown check source"
    );
    let mut fact_value = fixture_value("check_fact_local.json");
    fact_value
        .as_object_mut()
        .expect("object")
        .remove("summary");
    assert!(
        serde_json::from_value::<CheckFact>(fact_value).is_err(),
        "CheckFact summary is required"
    );
}

#[test]
fn card_evidence_wire_types_tolerate_unknown_fields_on_decode() {
    let mut card_value = fixture_value("card_with_evidence.json");
    card_value["evidence"]["futureEvidenceField"] = serde_json::json!(1);
    card_value["evidence"]["pictures"]["after"][0]["futurePictureField"] = serde_json::json!(2);
    card_value["evidence"]["checks"][0]["futureCheckField"] = serde_json::json!(3);
    let card: Card = serde_json::from_value(card_value).expect("unknown evidence fields ignored");
    assert_eq!(card, decode_fixture::<Card>("card_with_evidence.json"));

    let mut snapshot_value = fixture_value("card_snapshot_with_evidence.json");
    snapshot_value["evidence"]["whatChanged"] = serde_json::json!("ignored narrative");
    snapshot_value["evidence"]["futureEvidenceField"] = serde_json::json!(true);
    snapshot_value["evidence"]["pictures"]["before"][0]["futurePictureField"] =
        serde_json::json!(1);
    snapshot_value["evidence"]["checks"][0]["futureCheckField"] = serde_json::json!(1);
    let snapshot: CardSnapshot =
        serde_json::from_value(snapshot_value).expect("unknown snapshot evidence fields ignored");
    assert_eq!(
        snapshot,
        decode_fixture::<CardSnapshot>("card_snapshot_with_evidence.json")
    );

    let mut fact_value = fixture_value("check_fact_local.json");
    fact_value["futureCheckFactField"] = serde_json::json!("ignored");
    let fact: CheckFact =
        serde_json::from_value(fact_value).expect("unknown check fact fields ignored");
    assert_eq!(fact, decode_fixture::<CheckFact>("check_fact_local.json"));

    let mut evidence_value = fixture_value("card_evidence.json");
    evidence_value["futureEvidenceField"] = serde_json::json!({"nested": true});
    let evidence: CardEvidence =
        serde_json::from_value(evidence_value).expect("unknown evidence fields ignored");
    assert_eq!(
        evidence,
        decode_fixture::<CardEvidence>("card_evidence.json")
    );
}

#[test]
fn events_and_revisions_carry_no_evidence() {
    for name in [
        "card_created_event.json",
        "card_revised_event.json",
        "card_answered_event.json",
        "card_withdrawn_event.json",
        "card_replied_event.json",
        "card_read_event.json",
    ] {
        let value = fixture_value(name);
        let payload = value["payload"].as_object().expect("event payload object");
        assert!(!payload.contains_key("evidence"), "{name}");
        assert!(!payload.contains_key("body"), "{name}");
        assert!(!payload.contains_key("thread"), "{name}");
        let serialized = serde_json::to_string(&value).expect("event encodes");
        assert!(!serialized.contains("evidence"), "{name}");
        assert!(!serialized.contains("\"body\""), "{name}");
        assert!(!serialized.contains("thread"), "{name}");
    }

    let revision: CardRevision = decode_fixture("card_revision.json");
    let value = serde_json::to_value(&revision).expect("revision encodes");
    assert!(value.get("evidence").is_none());
}

#[test]
fn card_created_event_fixture_round_trips_and_matches_literals() {
    let event: CardCreatedEvent = assert_canonical_round_trip("card_created_event.json");
    assert_eq!(event.seq, sequence(1));
    assert_eq!(event.event_type, EVENT_CARD_CREATED);
    assert_eq!(event.event_type, "card_created");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(
        event.payload.card_id,
        "0190d8f0-0000-7000-8000-000000000101"
    );
    assert_eq!(
        event.payload.revision_id,
        "0190d8f0-0000-7000-8000-000000000102"
    );
    assert_eq!(event.payload.title, "Could not reach DeepSeek");
    assert_eq!(event.payload.status, CardStatus::Open);
}

#[test]
fn card_wire_types_tolerate_unknown_fields_on_decode() {
    let card_value = fixture_value("card.json");
    let mut mutated = card_value.clone();
    mutated["kind"] = serde_json::json!("decision");
    mutated["body"] = serde_json::json!("ignored");
    mutated["futureCardField"] = serde_json::json!({"nested": true});
    mutated["actions"][0]["futureActionField"] = serde_json::json!(true);
    mutated["actions"][0]["effect"]["futureEffectField"] = serde_json::json!("ignored");
    mutated["actions"][0]["effect"]["content"]["futureContentField"] = serde_json::json!("ignored");
    let card: Card = serde_json::from_value(mutated).expect("unknown card fields must be ignored");
    assert_eq!(
        card,
        decode_fixture::<Card>("card.json"),
        "unknown fields must not change decoded Card"
    );

    let mut revision_value = fixture_value("card_revision.json");
    revision_value["futureRevisionField"] = serde_json::json!([1, 2, 3]);
    let revision: CardRevision =
        serde_json::from_value(revision_value).expect("unknown revision fields must be ignored");
    assert_eq!(
        revision,
        decode_fixture::<CardRevision>("card_revision.json")
    );

    let effect: CardEffect = serde_json::from_str(
        r#"{"type":"retry_turn","content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901","futureContentField":{"ignored":true}},"futureEffectField":{"ignored":true}}"#,
    )
    .expect("unknown effect fields must be ignored");
    assert_eq!(effect, retry_turn_effect());

    let mut action_value = fixture_value("card_action.json");
    action_value["futureActionFlag"] = serde_json::json!("ignored");
    action_value["effect"]["futureEffectField"] = serde_json::json!(1);
    action_value["effect"]["content"]["futureContentField"] = serde_json::json!(2);
    let action: CardAction =
        serde_json::from_value(action_value).expect("unknown action fields must be ignored");
    assert_eq!(action, decode_fixture::<CardAction>("card_action.json"));

    let mut snapshot_value = fixture_value("card_snapshot.json");
    snapshot_value["futureSnapshotField"] = serde_json::json!(true);
    snapshot_value["actions"][0]["futureActionField"] = serde_json::json!("ignored");
    let snapshot: CardSnapshot =
        serde_json::from_value(snapshot_value).expect("unknown snapshot fields must be ignored");
    assert_eq!(
        snapshot,
        decode_fixture::<CardSnapshot>("card_snapshot.json")
    );

    let mut event_value = fixture_value("card_created_event.json");
    event_value["futureEventField"] = serde_json::json!(1);
    event_value["actor"]["futureActorField"] = serde_json::json!("ignored");
    event_value["refs"]["futureRefId"] = serde_json::json!("ignored");
    event_value["payload"]["futurePayloadField"] = serde_json::json!(true);
    let event: CardCreatedEvent =
        serde_json::from_value(event_value).expect("unknown event fields must be ignored");
    assert_eq!(
        event,
        decode_fixture::<CardCreatedEvent>("card_created_event.json")
    );
}

#[test]
fn card_has_no_kind_field_and_actions_derive_decision_or_note() {
    let mut value = fixture_value("card.json");
    value["kind"] = serde_json::json!("note");
    let decoded: Card = serde_json::from_value(value).expect("kind field must be ignored");
    assert_eq!(decoded, decode_fixture::<Card>("card.json"));

    // Exhaustive destructuring proves Card has exactly these wire fields and
    // no `kind` or `body` field.
    let Card {
        id: _,
        project_id: _,
        task_id: _,
        drone_id: _,
        session_id: _,
        author: _,
        title: _,
        status: _,
        current_revision_id: _,
        actions: _,
        evidence: _,
        read_at: _,
        answered_at: _,
        withdrawn_at: _,
        created_at: _,
        updated_at: _,
    } = decoded.clone();

    let encoded = serde_json::to_value(&decoded).expect("card must encode");
    assert!(!encoded.as_object().expect("object").contains_key("kind"));

    let decision = decode_fixture::<Card>("card.json");
    let note = decode_fixture::<Card>("card_note.json");
    assert!(!decision.actions.is_empty());
    assert!(note.actions.is_empty());
}

#[test]
fn card_author_and_status_wire_strings_match_documented_values() {
    let authors = [
        (CardAuthor::Mind, "mind"),
        (CardAuthor::Drone, "drone"),
        (CardAuthor::Host, "host"),
    ];
    for (author, wire) in authors {
        let value = serde_json::to_value(author).expect("author must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: CardAuthor = serde_json::from_value(value).expect("author must deserialize");
        assert_eq!(decoded, author);
    }

    let statuses = [
        (CardStatus::Open, "open"),
        (CardStatus::Answered, "answered"),
        (CardStatus::Withdrawn, "withdrawn"),
    ];
    for (status, wire) in statuses {
        let value = serde_json::to_value(status).expect("status must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: CardStatus = serde_json::from_value(value).expect("status must deserialize");
        assert_eq!(decoded, status);
    }
}

#[test]
fn card_effect_variants_map_between_variant_and_wire_object() {
    let cases = [
        (
            open_provider_settings_effect(),
            r#"{"content":{"provider":"deepseek"},"type":"open_provider_settings"}"#,
            r#"{"type":"open_provider_settings","content":{"provider":"deepseek"}}"#,
        ),
        (
            retry_turn_effect(),
            r#"{"content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"},"type":"retry_turn"}"#,
            r#"{"type":"retry_turn","content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}"#,
        ),
        (
            use_other_provider_effect(),
            r#"{"content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901","provider":"zai","targetRole":"drone"},"type":"use_other_provider"}"#,
            r#"{"type":"use_other_provider","content":{"targetRole":"drone","provider":"zai","cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}"#,
        ),
        (
            use_other_provider_special_circumstances_effect(),
            r#"{"content":{"cutoffId":null,"provider":"zai","targetRole":"special_circumstances"},"type":"use_other_provider"}"#,
            r#"{"type":"use_other_provider","content":{"targetRole":"special_circumstances","provider":"zai","cutoffId":null}}"#,
        ),
        (
            start_new_session_effect(),
            r#"{"content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"},"type":"start_new_session"}"#,
            r#"{"type":"start_new_session","content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}"#,
        ),
    ];
    for (effect, fixture_wire, serde_wire) in cases {
        let decoded: CardEffect = serde_json::from_str(fixture_wire)
            .unwrap_or_else(|error| panic!("effect must decode: {fixture_wire}: {error}"));
        assert_eq!(decoded, effect);
        let encoded = serde_json::to_string(&effect).expect("effect must encode");
        assert_eq!(encoded, serde_wire);
        let decoded_from_serde: CardEffect =
            serde_json::from_str(&encoded).expect("effect must decode");
        assert_eq!(decoded_from_serde, effect);
        let value = serde_json::to_value(&effect).expect("effect must serialize");
        let expected: serde_json::Value =
            serde_json::from_str(fixture_wire).expect("fixture wire is valid JSON");
        assert_eq!(value, expected);
    }

    for invalid in [
        r#"{"type":"future_effect"}"#,
        r#"{"type":"retry_turn_extra"}"#,
        r#"{"type":1}"#,
        r#"{}"#,
        r#"{"content":{}}"#,
        r#"{"type":"retry_turn"}"#,
        r#"{"type":"retry_turn","content":{}}"#,
        r#"{"type":"open_provider_settings"}"#,
        r#"{"type":"open_provider_settings","content":{}}"#,
        r#"{"type":"open_provider_settings","content":{"provider":"bogus"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","provider":"zai","cutoffId":7}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"drone","cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}"#,
        r#"{"type":"use_other_provider","content":{"provider":"zai","cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}"#,
        r#"{"type":"use_other_provider","content":{"targetRole":"citizen","provider":"zai","cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}"#,
        r#"{"type":"start_new_session"}"#,
        r#"{"type":"start_new_session","content":{}}"#,
    ] {
        assert!(
            serde_json::from_str::<CardEffect>(invalid).is_err(),
            "invalid effect must fail: {invalid}"
        );
    }
}

#[test]
fn generic_event_decodes_card_created_fixture_preserving_payload() {
    let event: CardCreatedEvent = decode_fixture("card_created_event.json");
    let generic: Event = decode_fixture("card_created_event.json");
    assert_eq!(generic.seq, sequence(1));
    assert_eq!(generic.event_type, EVENT_CARD_CREATED);
    assert_eq!(generic.event_type, "card_created");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(generic.refs, event.refs);

    let payload = EventPayload::from_card_created(&event.payload);
    assert_eq!(payload.fields.len(), 4);
    assert_eq!(
        payload.fields.get("cardId"),
        Some(&serde_json::Value::String(event.payload.card_id.clone()))
    );
    assert_eq!(
        payload.fields.get("revisionId"),
        Some(&serde_json::Value::String(
            event.payload.revision_id.clone()
        ))
    );
    assert_eq!(
        payload.fields.get("title"),
        Some(&serde_json::Value::String(event.payload.title.clone()))
    );
    assert_eq!(
        payload.fields.get("status"),
        Some(&serde_json::Value::String("open".to_string()))
    );
    assert_eq!(generic.payload, payload);
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("card_created_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn card_limit_constants_match_documented_values() {
    assert_eq!(CARD_BODY_MAX_BYTES, 65_536);
    assert_eq!(CARD_TITLE_MAX_CHARS, 200);
    assert_eq!(CARD_ACTION_LABEL_MAX_CHARS, 120);
    assert_eq!(CARD_ACTIONS_MAX, 4);
    assert_eq!(CARD_PICTURES_MAX, 12);
    assert_eq!(CARD_CHECKS_MAX, 32);
    assert_eq!(CARD_MESSAGE_BODY_MAX_BYTES, 8_192);
    assert_eq!(CARD_EVIDENCE_TEXT_MAX_BYTES, 4_096);
    assert_eq!(CARD_BODY_SCRIPTS_MAX, 32);
    assert_eq!(CARD_QUESTIONS_MAX, 64);
    assert_eq!(CARD_PENDING_READS_MAX, 16);
    assert_eq!(CARD_BRIDGE_VALUE_MAX_BYTES, 4_096);
    assert_eq!(CARD_EXPAND_STATE_MAX_BYTES, 4_096);
    assert_eq!(CARD_MOUNTED_FRAMES_MAX, 8);
    assert_eq!(CARD_EFFECT_ERROR_MAX_BYTES, 1024);
}

#[test]
fn frame_containment_constants_match_documented_values() {
    assert_eq!(FRAME_SANDBOX, "allow-scripts");
    assert_eq!(FRAME_CSP_DEFAULT_SRC, "'none'");
    assert_eq!(FRAME_CSP_STYLE_SRC, "'unsafe-inline'");
    assert_eq!(FRAME_CSP_IMG_SRC, "data:");
    assert_eq!(FRAME_CSP_FONT_SRC, "tessik-frame://fonts");
    assert_eq!(FRAME_CSP_BASE_URI, "'none'");
    assert_eq!(FRAME_CSP_FORM_ACTION, "'none'");
    assert_eq!(FRAME_PARENT_FRAME_SRC, "http://127.0.0.1:*");
    assert_eq!(FRAME_RUNTIME_ORIGIN, "tessik-frame://runtime");
    assert_eq!(FRAME_FONTS_ORIGIN, "tessik-frame://fonts");
    assert_eq!(FRAME_PATH_TOKEN_BYTES, 32);
    assert_eq!(FRAME_PATH_TOKEN_BYTES * 8, 256);
    assert!(!FRAME_SANDBOX.contains("allow-same-origin"));
}

#[test]
fn protocol_version_is_unchanged_and_independent_of_limits() {
    assert_eq!(PROTOCOL_VERSION, "1.0.0");
    let parts: Vec<u64> = PROTOCOL_VERSION
        .split('.')
        .map(|part| part.parse::<u64>().expect("protocol version part"))
        .collect();
    assert_eq!(parts, vec![1, 0, 0]);
    assert_eq!(parse_protocol_major(PROTOCOL_VERSION), Some(1));

    let limits = [
        CARD_BODY_MAX_BYTES,
        CARD_TITLE_MAX_CHARS,
        CARD_ACTION_LABEL_MAX_CHARS,
        CARD_ACTIONS_MAX,
        CARD_PICTURES_MAX,
        CARD_CHECKS_MAX,
        CARD_MESSAGE_BODY_MAX_BYTES,
        CARD_EVIDENCE_TEXT_MAX_BYTES,
        CARD_BODY_SCRIPTS_MAX,
        CARD_QUESTIONS_MAX,
        CARD_PENDING_READS_MAX,
        CARD_BRIDGE_VALUE_MAX_BYTES,
        CARD_EXPAND_STATE_MAX_BYTES,
        CARD_MOUNTED_FRAMES_MAX,
    ];
    for limit in limits {
        let limit_text = limit.to_string();
        assert!(!PROTOCOL_VERSION.contains(&limit_text));
        let limit_u64 = u64::try_from(limit).expect("limit fits u64");
        assert!(!parts.contains(&limit_u64));
    }
}

#[test]
fn card_authoring_accepts_adr_0007_shape_and_refuses_unknown_fields() {
    let valid = r#"{"projectId":"0190d8f0-0000-7000-8000-000000000003","taskId":"0190d8f0-0000-7000-8000-000000000004","droneId":null,"sessionId":"0190d8f0-0000-7000-8000-000000000002","title":"Check","body":"<p>Body</p>","actions":[{"id":"action_open","label":"Open Settings","default":true,"danger":false,"declines":false,"effect":{"content":{"provider":"deepseek"},"type":"open_provider_settings"}}]}"#;
    let authoring: CardAuthoring =
        serde_json::from_str(valid).expect("ADR 0007 emit_card shape must parse");
    assert_eq!(
        authoring.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        authoring.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(authoring.drone_id, None);
    assert_eq!(
        authoring.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(authoring.title, "Check");
    assert_eq!(authoring.body, "<p>Body</p>");
    assert_eq!(authoring.actions.len(), 1);
    let action: &CardActionAuthoring = &authoring.actions[0];
    assert_eq!(action.id, "action_open");
    assert_eq!(action.label, "Open Settings");
    assert_eq!(action.default, Some(true));
    assert_eq!(action.danger, Some(false));
    assert_eq!(action.declines, Some(false));
    assert_eq!(action.effect, Some(open_provider_settings_effect()));

    let minimal: CardAuthoring = serde_json::from_str(r#"{"title":"Note","body":"Text"}"#)
        .expect("actions must default to empty list");
    assert_eq!(minimal.project_id, None);
    assert_eq!(minimal.task_id, None);
    assert_eq!(minimal.drone_id, None);
    assert_eq!(minimal.session_id, None);
    assert!(minimal.actions.is_empty());

    // Strict schema boundary: unknown fields (including caller-supplied
    // author/kind/note and unknown action flags), unknown effect kinds,
    // missing required fields, wrong types, and malformed JSON all fail here.
    for invalid in [
        r#"{"title":"T","body":"B","author":"host"}"#,
        r#"{"title":"T","body":"B","kind":"note"}"#,
        r#"{"title":"T","body":"B","note":true}"#,
        r#"{"title":"T","body":"B","futureField":1}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"urgent":true}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"type":"future_effect"}}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"type":"retry_turn"}}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"type":"retry_turn","content":{}}}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"content":{"provider":"bogus"},"type":"open_provider_settings"}}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"content":{"provider":"zai","targetRole":"drone","cutoffId":7},"type":"use_other_provider"}}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"content":{},"type":"start_new_session"}}]}"#,
        r#"{"body":"B"}"#,
        r#"{"title":"T"}"#,
        r#"{"title":"T","body":"B","actions":"nope"}"#,
        r#"{not json"#,
    ] {
        let error = serde_json::from_str::<CardAuthoring>(invalid)
            .expect_err("strict authoring schema must refuse input");
        assert!(!error.to_string().is_empty());
    }
}

#[test]
fn card_evidence_authoring_accepts_strict_shape_and_refuses_unknown_fields() {
    let valid = r#"{"title":"With evidence","body":"<p>Body</p>","actions":[],"evidence":{"whatChanged":"Changed","verified":"Verified","risk":"Low","notDone":"Nothing","pictures":{"before":[{"artifactId":"0190d8f0-0000-7000-8000-000000000201","caption":"Before","alt":"Before alt"}],"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","caption":"After","alt":"After alt","isNew":true}]},"checks":[{"name":"cargo test","status":"passed","summary":"ok","logArtifactId":"0190d8f0-0000-7000-8000-000000000203"}]}}"#;
    let authoring: CardAuthoring =
        serde_json::from_str(valid).expect("strict evidence authoring must parse");
    let evidence: &CardEvidenceAuthoring = authoring.evidence.as_ref().expect("evidence present");
    assert_eq!(evidence.what_changed, "Changed");
    assert_eq!(evidence.verified, "Verified");
    assert_eq!(evidence.risk, "Low");
    assert_eq!(evidence.not_done, "Nothing");
    assert_eq!(evidence.pictures.before.len(), 1);
    assert_eq!(evidence.pictures.after.len(), 1);
    assert_eq!(evidence.pictures.after[0].is_new, Some(true));
    assert_eq!(evidence.checks.len(), 1);
    assert_eq!(evidence.checks[0].name, "cargo test");
    assert_eq!(evidence.checks[0].status, CheckStatus::Passed);

    let minimal: CardAuthoring = serde_json::from_str(
        r#"{"title":"Note","body":"Text","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N"}}"#,
    )
    .expect("pictures and checks default to empty");
    let evidence = minimal.evidence.expect("evidence present");
    assert!(evidence.pictures.before.is_empty());
    assert!(evidence.pictures.after.is_empty());
    assert!(evidence.checks.is_empty());

    for invalid in [
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","futureEvidenceField":1}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","caption":"C","alt":"A","futurePictureField":true}]}}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","checks":[{"name":"ci","status":"passed","futureCheckField":true}]}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R"}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","caption":"C"}]}}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","pictures":{"after":[{"artifactId":"0190d8f0-0000-7000-8000-000000000202","alt":"A"}]}}}"#,
        r#"{"title":"T","body":"B","evidence":{"whatChanged":"C","verified":"V","risk":"R","notDone":"N","checks":[{"name":"ci","status":"flaky"}]}}"#,
    ] {
        let error = serde_json::from_str::<CardAuthoring>(invalid)
            .expect_err("invalid evidence authoring must be refused");
        assert!(!error.to_string().is_empty());
    }
}

#[test]
fn invalid_authoring_fixtures_are_split_between_schema_and_core_refusals() {
    // Refused at the strict schema parse boundary by `CardAuthoring` /
    // `CardActionAuthoring` (missing required field, unknown field, or
    // unknown effect tag).
    let schema_refused = [
        "card_missing_title.json",
        "card_note_with_actions.json",
        "card_unknown_effect.json",
        "card_unknown_flag.json",
        "card_caller_author.json",
        "card_evidence_missing_text.json",
        "card_evidence_picture_missing_alt.json",
        "card_evidence_picture_missing_caption.json",
        "card_evidence_unknown_check_status.json",
        "card_evidence_unknown_field.json",
        "card_evidence_picture_unknown_field.json",
        "card_evidence_check_unknown_field.json",
    ];
    // Parse cleanly as `CardAuthoring` and are refused by `tessik-core`
    // semantic validation (bounds, action ids, defaults, effect author gate,
    // drone scope, evidence bounds, checks author gate).
    let core_refused = [
        "card_oversized_title.json",
        "card_oversized_body.json",
        "card_duplicate_action_ids.json",
        "card_zero_defaults.json",
        "card_multiple_defaults.json",
        "card_too_many_actions.json",
        "card_oversized_label.json",
        "card_agent_effect.json",
        "card_invalid_drone_scope.json",
        "card_disallowed_svg_media.json",
        "card_disallowed_html_media.json",
        "card_disallowed_xml_media.json",
        "card_disallowed_pdf_media.json",
        "card_disallowed_audio_media.json",
        "card_disallowed_video_media.json",
        "card_disallowed_font_media.json",
        "card_external_media.json",
        "card_external_script.json",
        "card_too_many_scripts.json",
        "card_evidence_empty_text.json",
        "card_evidence_oversized_text.json",
        "card_evidence_is_new_on_before.json",
        "card_evidence_too_many_pictures.json",
        "card_evidence_too_many_checks.json",
        "card_evidence_agent_checks.json",
    ];

    for name in schema_refused {
        let raw = read_invalid_fixture(name);
        serde_json::from_str::<serde_json::Value>(&raw)
            .unwrap_or_else(|error| panic!("{name} must still be valid JSON: {error}"));
        let error = serde_json::from_str::<CardAuthoring>(&raw)
            .expect_err("schema-layer invalid fixture must fail parse");
        assert!(!error.to_string().is_empty(), "{name}");
    }

    for name in core_refused {
        let raw = read_invalid_fixture(name);
        serde_json::from_str::<serde_json::Value>(&raw)
            .unwrap_or_else(|error| panic!("{name} must be valid JSON: {error}"));
        let authoring: CardAuthoring = serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("{name} must parse for core validation: {error}"));
        match name {
            "card_oversized_title.json" => {
                assert!(authoring.title.chars().count() > CARD_TITLE_MAX_CHARS);
            }
            "card_oversized_body.json" => {
                assert!(authoring.body.len() > CARD_BODY_MAX_BYTES);
            }
            "card_duplicate_action_ids.json" => {
                let ids: BTreeSet<&str> = authoring
                    .actions
                    .iter()
                    .map(|action| action.id.as_str())
                    .collect();
                assert!(ids.len() < authoring.actions.len());
            }
            "card_zero_defaults.json" => {
                assert_eq!(
                    authoring
                        .actions
                        .iter()
                        .filter(|action| action.default == Some(true))
                        .count(),
                    0
                );
            }
            "card_multiple_defaults.json" => {
                assert_eq!(
                    authoring
                        .actions
                        .iter()
                        .filter(|action| action.default == Some(true))
                        .count(),
                    2
                );
            }
            "card_too_many_actions.json" => {
                assert!(authoring.actions.len() > CARD_ACTIONS_MAX);
            }
            "card_oversized_label.json" => {
                assert!(
                    authoring
                        .actions
                        .iter()
                        .any(|action| action.label.chars().count() > CARD_ACTION_LABEL_MAX_CHARS)
                );
            }
            "card_agent_effect.json" => {
                assert_eq!(
                    authoring
                        .actions
                        .first()
                        .and_then(|action| action.effect.as_ref()),
                    Some(&retry_turn_effect())
                );
            }
            "card_invalid_drone_scope.json" => {
                assert!(authoring.drone_id.is_some());
                assert!(authoring.task_id.is_none());
            }
            "card_disallowed_svg_media.json" => {
                assert!(authoring.body.contains("data:image/svg+xml"));
            }
            "card_disallowed_html_media.json" => {
                assert!(authoring.body.contains("data:text/html"));
            }
            "card_disallowed_xml_media.json" => {
                assert!(authoring.body.contains("data:application/xml"));
            }
            "card_disallowed_pdf_media.json" => {
                assert!(authoring.body.contains("data:application/pdf"));
            }
            "card_disallowed_audio_media.json" => {
                assert!(authoring.body.contains("data:audio/mpeg"));
            }
            "card_disallowed_video_media.json" => {
                assert!(authoring.body.contains("data:video/mp4"));
            }
            "card_disallowed_font_media.json" => {
                assert!(authoring.body.contains("data:font/woff2"));
            }
            "card_external_media.json" => {
                assert!(authoring.body.contains("src=\"https://"));
            }
            "card_external_script.json" => {
                assert!(authoring.body.contains("<script src=\"https://"));
            }
            "card_too_many_scripts.json" => {
                assert!(authoring.body.matches("<script").count() > CARD_BODY_SCRIPTS_MAX);
            }
            "card_evidence_empty_text.json" => {
                let evidence = authoring.evidence.as_ref().expect("evidence present");
                assert!(evidence.what_changed.trim().is_empty());
            }
            "card_evidence_oversized_text.json" => {
                let evidence = authoring.evidence.as_ref().expect("evidence present");
                assert!(evidence.verified.len() > CARD_EVIDENCE_TEXT_MAX_BYTES);
            }
            "card_evidence_is_new_on_before.json" => {
                let evidence = authoring.evidence.as_ref().expect("evidence present");
                assert!(evidence.pictures.before.iter().any(|p| p.is_new.is_some()));
            }
            "card_evidence_too_many_pictures.json" => {
                let evidence = authoring.evidence.as_ref().expect("evidence present");
                assert!(
                    evidence.pictures.before.len() + evidence.pictures.after.len()
                        > CARD_PICTURES_MAX
                );
            }
            "card_evidence_too_many_checks.json" => {
                let evidence = authoring.evidence.as_ref().expect("evidence present");
                assert!(evidence.checks.len() > CARD_CHECKS_MAX);
            }
            "card_evidence_agent_checks.json" => {
                let evidence = authoring.evidence.as_ref().expect("evidence present");
                assert!(!evidence.checks.is_empty());
            }
            other => panic!("unclassified core-refused fixture: {other}"),
        }
    }

    // Wire-decodable Project command envelopes whose raw contents
    // `tessik-core` validation refuses; semantic refusals are asserted in
    // `crates/tessik-core/tests/projects.rs`.
    let project_core_refused = [
        "project_key_empty.json",
        "project_key_too_short.json",
        "project_key_too_long.json",
        "project_key_lowercase.json",
        "project_key_digit_first.json",
        "project_key_hyphen.json",
        "project_key_reserved_personal.json",
        "project_name_empty.json",
        "project_autonomy_unknown.json",
        "project_autonomy_prose_alias.json",
        "project_update_empty.json",
        "project_set_curved_binding_http_url.json",
        "project_set_curved_binding_bad_key.json",
        "project_set_curved_binding_userinfo.json",
    ];

    for name in project_core_refused {
        let raw = read_invalid_fixture(name);
        let value: serde_json::Value = serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("{name} must still be valid JSON: {error}"));
        let request: CommandRequest = serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("{name} must decode as a command envelope: {error}"));
        // Raw-string payloads carry the offending value verbatim to core, so
        // the re-encoded command must equal the fixture's subtree exactly.
        assert_eq!(
            serde_json::to_value(&request.command).expect("command must encode"),
            value["command"],
            "{name} command subtree must survive decode unchanged"
        );
        match (
            &request.command,
            name.starts_with("project_set_curved_binding"),
        ) {
            (Command::CreateProject(_), false) | (Command::UpdateProject(_), false) => {}
            (Command::SetProjectCurvedBinding(_), true)
            | (Command::ClearProjectCurvedBinding(_), true) => {}
            (other, _) => panic!("{name} decoded to unexpected command family: {other:?}"),
        }
    }

    let expected: BTreeSet<String> = schema_refused
        .iter()
        .chain(core_refused.iter())
        .chain(project_core_refused.iter())
        .map(|name| (*name).to_string())
        .collect();
    let actual = invalid_fixture_names();
    assert_eq!(actual, expected);
}

const BRIDGE_FIXTURE_NAMES: [&str; 17] = [
    "bridge_ready.json",
    "bridge_init.json",
    "bridge_theme.json",
    "bridge_resize.json",
    "bridge_activate.json",
    "bridge_ping.json",
    "bridge_pong.json",
    "bridge_collect.json",
    "bridge_collected.json",
    "bridge_action.json",
    "bridge_read_text.json",
    "bridge_read_text_result.json",
    "bridge_expand_request.json",
    "bridge_find_page.json",
    "bridge_find_marks.json",
    "bridge_key_offer.json",
    "bridge_opener_request.json",
];

const BRIDGE_DOCUMENT_ID: &str = "0190d8f0-0000-7000-8000-000000000102";

fn bridge_content(name: &str) -> serde_json::Value {
    fixture_value(name)["content"].clone()
}

fn bridge_init_json(content: serde_json::Value) -> String {
    serde_json::json!({ "type": "init", "content": content }).to_string()
}

fn bridge_ready_json(content: serde_json::Value) -> String {
    serde_json::json!({ "type": "ready", "content": content }).to_string()
}

fn bridge_resize_json(content: serde_json::Value) -> String {
    serde_json::json!({ "type": "resize", "content": content }).to_string()
}

fn bridge_envelope_json(tag: &str, content: serde_json::Value) -> String {
    serde_json::json!({ "type": tag, "content": content }).to_string()
}

fn strict_error(input: &str) -> BridgeValidationError {
    parse_bridge_envelope_strict(input).expect_err("strict bridge parse must fail")
}

#[test]
fn bridge_ready_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_ready.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Ready(BridgeReady {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            protocol_version: "1.0.0".to_string(),
        })
    );
}

#[test]
fn bridge_init_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_init.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Init(BridgeInit {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            theme: BridgeTheme::Dark,
            text_scale: Some(100),
            answers: vec![BridgeControlValue {
                name: "q1".to_string(),
                value: "Yes".to_string(),
            }],
            draft: vec![BridgeControlValue {
                name: "q2".to_string(),
                value: "draft".to_string(),
            }],
            surface: BridgeDeclaredSurface {
                action_ids: vec!["approve".to_string()],
                questions: vec!["q1".to_string(), "q2".to_string()],
                reads: vec!["read-1".to_string()],
                expand_parts: vec!["part-1".to_string()],
                opener_artifacts: vec!["artifact-1".to_string()],
                opener_external_links: vec!["https://example.com/docs".to_string()],
                opener_draft_insertion: true,
            },
            expand_state: Some("part-1".to_string()),
            held: true,
        })
    );
}

#[test]
fn bridge_theme_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_theme.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Theme(BridgeThemeChange {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            theme: BridgeTheme::Dark,
        })
    );
}

#[test]
fn bridge_resize_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_resize.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Resize(BridgeResize {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            height: 640,
        })
    );
}

#[test]
fn bridge_activate_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_activate.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Activate(BridgeActivate {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
        })
    );
}

#[test]
fn bridge_ping_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_ping.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Ping(BridgePing {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
        })
    );
}

#[test]
fn bridge_pong_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_pong.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Pong(BridgePong {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
        })
    );
}

#[test]
fn bridge_collect_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_collect.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Collect(BridgeCollect {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            request_id: "req-1".to_string(),
        })
    );
}

#[test]
fn bridge_collected_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_collected.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Collected(BridgeCollected {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            request_id: "req-1".to_string(),
            values: vec![
                BridgeControlValue {
                    name: "q1".to_string(),
                    value: "Yes".to_string(),
                },
                BridgeControlValue {
                    name: "q2".to_string(),
                    value: "draft".to_string(),
                },
            ],
        })
    );
}

#[test]
fn bridge_action_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_action.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::Action(BridgeActionRaise {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            action_id: "approve".to_string(),
            value: "confirm".to_string(),
        })
    );
}

#[test]
fn bridge_read_text_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_read_text.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::ReadText(BridgeReadText {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            request_id: "req-2".to_string(),
            target_id: "read-1".to_string(),
        })
    );
}

#[test]
fn bridge_read_text_result_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_read_text_result.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::ReadTextResult(BridgeReadTextResult {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            request_id: "req-2".to_string(),
            target_id: "read-1".to_string(),
            text: "Read text".to_string(),
        })
    );
}

#[test]
fn bridge_expand_request_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_expand_request.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::ExpandRequest(BridgeExpandRequest {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            part_id: "part-1".to_string(),
            state: "expanded".to_string(),
        })
    );
}

#[test]
fn bridge_find_page_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_find_page.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::FindPage(BridgeFindPage {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            page_index: 1,
            words: vec!["alpha".to_string(), "beta".to_string()],
        })
    );
}

#[test]
fn bridge_find_marks_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_find_marks.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::FindMarks(BridgeFindMarks {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            page_index: 1,
            marks: vec![10, 240],
            count: 2,
        })
    );
}

#[test]
fn bridge_key_offer_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_key_offer.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::KeyOffer(BridgeKeyOffer {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            key: "k".to_string(),
            code: "KeyK".to_string(),
            ctrl_key: true,
            alt_key: false,
            shift_key: true,
            meta_key: false,
        })
    );
}

#[test]
fn bridge_opener_request_fixture_round_trips_and_matches_literals() {
    let envelope: BridgeEnvelope = assert_canonical_round_trip("bridge_opener_request.json");
    assert_eq!(
        envelope,
        BridgeEnvelope::OpenerRequest(BridgeOpenerRequest {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            kind: BridgeOpenerKind::ArtifactViewer,
            value: "artifact-1".to_string(),
        })
    );
}

#[test]
fn bridge_opener_kind_wire_values_match_documented_values() {
    for (kind, wire) in [
        (BridgeOpenerKind::ArtifactViewer, "artifact_viewer"),
        (BridgeOpenerKind::DraftInsertion, "draft_insertion"),
        (BridgeOpenerKind::ExternalLink, "external_link"),
    ] {
        assert_eq!(
            serde_json::to_value(kind).expect("opener kind must encode"),
            serde_json::Value::String(wire.to_string())
        );
        let decoded: BridgeOpenerKind =
            serde_json::from_value(serde_json::json!(wire)).expect("opener kind must decode");
        assert_eq!(decoded, kind);
    }
    assert!(serde_json::from_value::<BridgeOpenerKind>(serde_json::json!("future_kind")).is_err());
}

#[test]
fn bridge_strict_parse_accepts_all_valid_fixtures() {
    for name in BRIDGE_FIXTURE_NAMES {
        let trimmed = fixture_trimmed(name);
        let strict = parse_bridge_envelope_strict(&trimmed)
            .unwrap_or_else(|error| panic!("{name} must pass strict parse: {error}"));
        assert_eq!(strict, decode_fixture::<BridgeEnvelope>(name), "{name}");
        validate_bridge_envelope(&strict)
            .unwrap_or_else(|error| panic!("{name} must pass validation: {error}"));
    }
}

#[test]
fn bridge_strict_parse_accepts_init_without_optional_text_scale() {
    let input = bridge_init_json(serde_json::json!({
        "documentId": BRIDGE_DOCUMENT_ID,
        "theme": "light",
        "answers": [],
        "draft": [],
        "surface": {
            "actionIds": [],
            "questions": [],
            "reads": [],
            "expandParts": [],
            "openerArtifacts": [],
            "openerExternalLinks": [],
            "openerDraftInsertion": false,
        },
        "held": false,
    }));
    let envelope = parse_bridge_envelope_strict(&input)
        .expect("optional textScale and expandState may be absent");
    assert_eq!(
        envelope,
        BridgeEnvelope::Init(BridgeInit {
            document_id: BRIDGE_DOCUMENT_ID.to_string(),
            theme: BridgeTheme::Light,
            text_scale: None,
            answers: Vec::new(),
            draft: Vec::new(),
            surface: BridgeDeclaredSurface {
                action_ids: Vec::new(),
                questions: Vec::new(),
                reads: Vec::new(),
                expand_parts: Vec::new(),
                opener_artifacts: Vec::new(),
                opener_external_links: Vec::new(),
                opener_draft_insertion: false,
            },
            expand_state: None,
            held: false,
        })
    );
    let encoded = serde_json::to_value(&envelope).expect("envelope must encode");
    let content = encoded["content"].as_object().expect("content");
    assert!(!content.contains_key("textScale"));
    assert!(!content.contains_key("expandState"));
}

#[test]
fn bridge_strict_and_serde_accept_init_with_explicit_null_optional_fields() {
    let mut content = bridge_content("bridge_init.json");
    content["textScale"] = serde_json::Value::Null;
    content["expandState"] = serde_json::Value::Null;
    let input = bridge_init_json(content);
    let expected = BridgeEnvelope::Init(BridgeInit {
        document_id: BRIDGE_DOCUMENT_ID.to_string(),
        theme: BridgeTheme::Dark,
        text_scale: None,
        answers: vec![BridgeControlValue {
            name: "q1".to_string(),
            value: "Yes".to_string(),
        }],
        draft: vec![BridgeControlValue {
            name: "q2".to_string(),
            value: "draft".to_string(),
        }],
        surface: BridgeDeclaredSurface {
            action_ids: vec!["approve".to_string()],
            questions: vec!["q1".to_string(), "q2".to_string()],
            reads: vec!["read-1".to_string()],
            expand_parts: vec!["part-1".to_string()],
            opener_artifacts: vec!["artifact-1".to_string()],
            opener_external_links: vec!["https://example.com/docs".to_string()],
            opener_draft_insertion: true,
        },
        expand_state: None,
        held: true,
    });

    let strict = parse_bridge_envelope_strict(&input)
        .expect("strict parser must accept null optional fields");
    assert_eq!(strict, expected);
    validate_bridge_envelope(&strict).expect("null optional fields decode as absent");

    let serde_decoded: BridgeEnvelope =
        serde_json::from_str(&input).expect("standard serde must accept null optional fields");
    assert_eq!(serde_decoded, expected);

    let encoded = serde_json::to_value(&serde_decoded).expect("envelope must encode");
    let content = encoded["content"].as_object().expect("content");
    assert!(!content.contains_key("textScale"));
    assert!(!content.contains_key("expandState"));
}

#[test]
fn bridge_theme_wire_values_match_documented_values() {
    for (theme, wire) in [(BridgeTheme::Dark, "dark"), (BridgeTheme::Light, "light")] {
        assert_eq!(
            serde_json::to_value(&theme).expect("theme must encode"),
            serde_json::Value::String(wire.to_string())
        );
        let decoded: BridgeTheme =
            serde_json::from_value(serde_json::json!(wire)).expect("theme must decode");
        assert_eq!(decoded, theme);
    }
    assert!(serde_json::from_value::<BridgeTheme>(serde_json::json!("future_theme")).is_err());
}

#[test]
fn bridge_strict_parse_rejects_structural_errors() {
    assert!(matches!(
        strict_error("{"),
        BridgeValidationError::MalformedJson(_)
    ));
    assert_eq!(strict_error("[]"), BridgeValidationError::NonObjectEnvelope);
    assert_eq!(
        strict_error(r#"{"type":"future","content":{}}"#),
        BridgeValidationError::UnknownMessageTag("future".to_string())
    );

    let mut unknown_top = fixture_value("bridge_ready.json");
    unknown_top["extra"] = serde_json::json!(1);
    assert_eq!(
        strict_error(&unknown_top.to_string()),
        BridgeValidationError::UnknownTopLevelField("extra".to_string())
    );

    let mut unknown_content = bridge_content("bridge_ready.json");
    unknown_content["extra"] = serde_json::json!(1);
    assert_eq!(
        strict_error(&bridge_ready_json(unknown_content)),
        BridgeValidationError::UnknownContentField {
            variant: "ready".to_string(),
            field: "extra".to_string(),
        }
    );

    assert_eq!(
        strict_error(r#"{"type":"ready"}"#),
        BridgeValidationError::MissingTopLevelField("content".to_string())
    );
    assert_eq!(
        strict_error(r#"{"content":{}}"#),
        BridgeValidationError::MissingTopLevelField("type".to_string())
    );
    assert_eq!(
        strict_error(r#"{"type":"ready","content":{"documentId":"d"}}"#),
        BridgeValidationError::MissingContentField {
            variant: "ready".to_string(),
            field: "protocolVersion".to_string(),
        }
    );
    assert!(matches!(
        strict_error(r#"{"type":"ready","content":"nope"}"#),
        BridgeValidationError::InvalidField(_)
    ));
    assert!(matches!(
        strict_error(r#"{"type":1,"content":{}}"#),
        BridgeValidationError::InvalidField(_)
    ));
    assert!(matches!(
        strict_error(r#"{"type":"ready","content":{"documentId":"d","protocolVersion":1}}"#),
        BridgeValidationError::InvalidField(_)
    ));
    assert!(matches!(
        strict_error(&bridge_init_json(serde_json::json!({
            "documentId": BRIDGE_DOCUMENT_ID,
            "theme": "future_theme",
            "answers": [],
            "draft": [],
            "surface": {
                "actionIds": [],
                "questions": [],
                "reads": [],
                "expandParts": [],
                "openerArtifacts": [],
                "openerExternalLinks": [],
                "openerDraftInsertion": false,
            },
            "held": false,
        }))),
        BridgeValidationError::InvalidField(_)
    ));

    let mut nested_unknown = bridge_content("bridge_init.json");
    nested_unknown["answers"][0]["extra"] = serde_json::json!(true);
    assert_eq!(
        strict_error(&bridge_init_json(nested_unknown)),
        BridgeValidationError::UnknownNestedField {
            path: "init.answers[0]".to_string(),
            field: "extra".to_string(),
        }
    );

    let mut draft_unknown = bridge_content("bridge_init.json");
    draft_unknown["draft"][0]["extra"] = serde_json::json!(true);
    assert_eq!(
        strict_error(&bridge_init_json(draft_unknown)),
        BridgeValidationError::UnknownNestedField {
            path: "init.draft[0]".to_string(),
            field: "extra".to_string(),
        }
    );

    let mut missing_answer_field = bridge_content("bridge_init.json");
    missing_answer_field["answers"][0]
        .as_object_mut()
        .expect("answer object")
        .remove("value");
    assert_eq!(
        strict_error(&bridge_init_json(missing_answer_field)),
        BridgeValidationError::MissingNestedField {
            path: "init.answers[0]".to_string(),
            field: "value".to_string(),
        }
    );
}

#[test]
fn bridge_strict_parse_requires_exact_content_fields_for_all_fixtures() {
    for name in BRIDGE_FIXTURE_NAMES {
        let value = fixture_value(name);
        let tag = value["type"].as_str().expect("type").to_string();
        let content = value["content"].as_object().expect("content").clone();
        for key in content.keys() {
            if tag == "init" && (key == "textScale" || key == "expandState") {
                continue;
            }
            let mut mutated = value.clone();
            mutated["content"]
                .as_object_mut()
                .expect("content")
                .remove(key);
            assert_eq!(
                strict_error(&mutated.to_string()),
                BridgeValidationError::MissingContentField {
                    variant: tag.clone(),
                    field: key.clone(),
                },
                "{name}: missing {key}"
            );
        }

        let mut mutated = value;
        mutated["content"]["extra"] = serde_json::json!(true);
        assert_eq!(
            strict_error(&mutated.to_string()),
            BridgeValidationError::UnknownContentField {
                variant: tag,
                field: "extra".to_string(),
            },
            "{name}: unknown content field"
        );
    }
}

#[test]
fn bridge_strict_parse_validates_document_id_on_every_variant() {
    for name in BRIDGE_FIXTURE_NAMES {
        let mut value = fixture_value(name);
        value["content"]["documentId"] = serde_json::json!("");
        assert_eq!(
            strict_error(&value.to_string()),
            BridgeValidationError::DocumentIdEmpty,
            "{name}: empty documentId"
        );

        let mut value = fixture_value(name);
        value["content"]["documentId"] =
            serde_json::json!("d".repeat(BRIDGE_DOCUMENT_ID_MAX_BYTES + 1));
        assert_eq!(
            strict_error(&value.to_string()),
            BridgeValidationError::DocumentIdTooLong {
                bytes: BRIDGE_DOCUMENT_ID_MAX_BYTES + 1,
            },
            "{name}: oversized documentId"
        );
    }
}

#[test]
fn bridge_strict_parse_rejects_underscore_and_wrong_case_tags() {
    for tag in [
        "init_surface",
        "readText",
        "read-text",
        "expandRequest",
        "findPage",
        "findMarks",
        "keyOffer",
        "openerRequest",
        "bridge_init",
        "collect_",
    ] {
        let input = serde_json::json!({ "type": tag, "content": {} }).to_string();
        assert_eq!(
            strict_error(&input),
            BridgeValidationError::UnknownMessageTag(tag.to_string())
        );
    }
}

#[test]
fn bridge_strict_parse_rejects_document_and_protocol_bounds() {
    let mut content = bridge_content("bridge_ready.json");
    content["documentId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_ready_json(content)),
        BridgeValidationError::DocumentIdEmpty
    );

    let mut content = bridge_content("bridge_ready.json");
    let oversized_id = "a".repeat(BRIDGE_DOCUMENT_ID_MAX_BYTES + 1);
    content["documentId"] = serde_json::json!(oversized_id);
    assert_eq!(
        strict_error(&bridge_ready_json(content)),
        BridgeValidationError::DocumentIdTooLong {
            bytes: BRIDGE_DOCUMENT_ID_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_ready.json");
    content["protocolVersion"] = serde_json::json!("1.0");
    assert_eq!(
        strict_error(&bridge_ready_json(content)),
        BridgeValidationError::ProtocolVersionInvalid("1.0".to_string())
    );

    let mut content = bridge_content("bridge_ready.json");
    content["protocolVersion"] = serde_json::json!("not-a-version");
    assert_eq!(
        strict_error(&bridge_ready_json(content)),
        BridgeValidationError::ProtocolVersionInvalid("not-a-version".to_string())
    );

    let mut content = bridge_content("bridge_ready.json");
    content["protocolVersion"] = serde_json::json!("2.0.0");
    assert_eq!(
        strict_error(&bridge_ready_json(content)),
        BridgeValidationError::ProtocolVersionIncompatible("2.0.0".to_string())
    );

    // Any same-major protocol version is accepted.
    let mut content = bridge_content("bridge_ready.json");
    content["protocolVersion"] = serde_json::json!("1.9.9");
    assert!(parse_bridge_envelope_strict(&bridge_ready_json(content)).is_ok());
}

#[test]
fn bridge_strict_parse_rejects_init_bounds() {
    let mut content = bridge_content("bridge_init.json");
    content["textScale"] = serde_json::json!(BRIDGE_TEXT_SCALE_MIN - 1);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TextScaleOutOfRange(BRIDGE_TEXT_SCALE_MIN - 1)
    );

    let mut content = bridge_content("bridge_init.json");
    content["textScale"] = serde_json::json!(BRIDGE_TEXT_SCALE_MAX + 1);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TextScaleOutOfRange(BRIDGE_TEXT_SCALE_MAX + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    let answers: Vec<serde_json::Value> = (0..=BRIDGE_MAX_ANSWERS)
        .map(|index| serde_json::json!({ "name": format!("q{index}"), "value": "v" }))
        .collect();
    content["answers"] = serde_json::json!(answers);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyAnswers(BRIDGE_MAX_ANSWERS + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    content["answers"] = serde_json::json!([
        { "name": "dup", "value": "a" },
        { "name": "dup", "value": "b" },
    ]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateAnswerName("dup".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_value = "x".repeat(CARD_BRIDGE_VALUE_MAX_BYTES + 1);
    content["answers"] = serde_json::json!([
        { "name": "q1", "value": oversized_value },
    ]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::AnswerValueTooLarge {
            name: "q1".to_string(),
            bytes: CARD_BRIDGE_VALUE_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["answers"] = serde_json::json!([{ "name": "", "value": "a" }]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ControlNameEmpty
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_name = "n".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1);
    content["answers"] = serde_json::json!([
        { "name": oversized_name, "value": "a" },
    ]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ControlNameTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    let draft: Vec<serde_json::Value> = (0..=BRIDGE_MAX_DRAFT_ENTRIES)
        .map(|index| serde_json::json!({ "name": format!("d{index}"), "value": "v" }))
        .collect();
    content["draft"] = serde_json::json!(draft);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyDraftEntries(BRIDGE_MAX_DRAFT_ENTRIES + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    let too_long_draft = "é".repeat(BRIDGE_DRAFT_MAX_CHARS + 1);
    content["draft"] = serde_json::json!([
        { "name": "d1", "value": too_long_draft },
    ]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DraftValueTooLong {
            name: "d1".to_string(),
            chars: BRIDGE_DRAFT_MAX_CHARS + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["draft"] = serde_json::json!([
        { "name": "dup", "value": "a" },
        { "name": "dup", "value": "b" },
    ]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateDraftName("dup".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    content["draft"] = serde_json::json!([{ "name": "", "value": "a" }]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ControlNameEmpty
    );

    let mut content = bridge_content("bridge_init.json");
    content["draft"] = serde_json::json!([{ "name": oversized_name, "value": "a" }]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ControlNameTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    let action_ids: Vec<String> = (0..=BRIDGE_MAX_ACTION_IDS)
        .map(|index| format!("action{index}"))
        .collect();
    content["surface"]["actionIds"] = serde_json::json!(action_ids);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyActionIds(BRIDGE_MAX_ACTION_IDS + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["actionIds"] = serde_json::json!([""]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ActionIdEmpty
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_action = "a".repeat(BRIDGE_ACTION_ID_MAX_BYTES + 1);
    content["surface"]["actionIds"] = serde_json::json!([oversized_action]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ActionIdTooLong {
            bytes: BRIDGE_ACTION_ID_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["actionIds"] = serde_json::json!(["approve", "approve"]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateActionId("approve".to_string())
    );
}

#[test]
fn bridge_strict_parse_rejects_declared_surface_bounds_and_undeclared_controls() {
    let mut content = bridge_content("bridge_init.json");
    content["surface"]["extra"] = serde_json::json!(true);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::UnknownNestedField {
            path: "init.surface".to_string(),
            field: "extra".to_string(),
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]
        .as_object_mut()
        .expect("surface object")
        .remove("reads");
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::MissingNestedField {
            path: "init.surface".to_string(),
            field: "reads".to_string(),
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"] = serde_json::json!("nope");
    assert!(matches!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::InvalidField(_)
    ));

    let mut content = bridge_content("bridge_init.json");
    let questions: Vec<String> = (0..=CARD_QUESTIONS_MAX)
        .map(|index| format!("q{index}"))
        .collect();
    content["surface"]["questions"] = serde_json::json!(questions);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyQuestions(CARD_QUESTIONS_MAX + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["questions"] = serde_json::json!([""]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::QuestionEmpty
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_question = "q".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1);
    content["surface"]["questions"] = serde_json::json!([oversized_question]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::QuestionTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["questions"] = serde_json::json!(["q1", "q1"]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateQuestion("q1".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    let reads: Vec<String> = (0..=BRIDGE_MAX_DECLARED_READS)
        .map(|index| format!("read{index}"))
        .collect();
    content["surface"]["reads"] = serde_json::json!(reads);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyReads(BRIDGE_MAX_DECLARED_READS + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["reads"] = serde_json::json!([""]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ReadIdEmpty
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_read = "r".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1);
    content["surface"]["reads"] = serde_json::json!([oversized_read]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ReadIdTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["reads"] = serde_json::json!(["read-1", "read-1"]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateReadId("read-1".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    let expand_parts: Vec<String> = (0..=BRIDGE_MAX_EXPAND_PARTS)
        .map(|index| format!("part{index}"))
        .collect();
    content["surface"]["expandParts"] = serde_json::json!(expand_parts);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyExpandParts(BRIDGE_MAX_EXPAND_PARTS + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["expandParts"] = serde_json::json!([""]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ExpandPartIdEmpty
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_part = "p".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1);
    content["surface"]["expandParts"] = serde_json::json!([oversized_part]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ExpandPartIdTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["expandParts"] = serde_json::json!(["part-1", "part-1"]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateExpandPartId("part-1".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    let opener_artifacts: Vec<String> = (0..=BRIDGE_MAX_OPENER_ARTIFACTS)
        .map(|index| format!("artifact{index}"))
        .collect();
    content["surface"]["openerArtifacts"] = serde_json::json!(opener_artifacts);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyOpenerArtifacts(BRIDGE_MAX_OPENER_ARTIFACTS + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["openerArtifacts"] = serde_json::json!([""]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::OpenerArtifactEmpty
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_artifact = "a".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1);
    content["surface"]["openerArtifacts"] = serde_json::json!([oversized_artifact]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::OpenerArtifactTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["openerArtifacts"] = serde_json::json!(["artifact-1", "artifact-1"]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateOpenerArtifact("artifact-1".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    let opener_links: Vec<String> = (0..=BRIDGE_MAX_OPENER_LINKS)
        .map(|index| format!("https://example.com/{index}"))
        .collect();
    content["surface"]["openerExternalLinks"] = serde_json::json!(opener_links);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::TooManyOpenerLinks(BRIDGE_MAX_OPENER_LINKS + 1)
    );

    let mut content = bridge_content("bridge_init.json");
    let oversized_link = format!(
        "https://example.com/{}",
        "a".repeat(CARD_BRIDGE_VALUE_MAX_BYTES)
    );
    content["surface"]["openerExternalLinks"] = serde_json::json!([oversized_link]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::OpenerLinkTooLong {
            bytes: CARD_BRIDGE_VALUE_MAX_BYTES + 20,
        }
    );

    for invalid_link in [
        "ftp://example.com",
        "javascript:alert(1)",
        "https://",
        "https:///path",
        "https://user@example.com",
        "https://example.com/a b",
        "https://example.com/\u{0007}",
    ] {
        let mut content = bridge_content("bridge_init.json");
        content["surface"]["openerExternalLinks"] = serde_json::json!([invalid_link]);
        assert_eq!(
            strict_error(&bridge_init_json(content)),
            BridgeValidationError::UnsafeExternalLink(invalid_link.to_string())
        );
    }

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["openerExternalLinks"] =
        serde_json::json!(["https://example.com/docs", "https://example.com/docs"]);
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::DuplicateOpenerLink("https://example.com/docs".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    content["surface"]["openerDraftInsertion"] = serde_json::json!("yes");
    assert!(matches!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::InvalidField(_)
    ));

    let mut content = bridge_content("bridge_init.json");
    content["expandState"] = serde_json::json!("s".repeat(CARD_EXPAND_STATE_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::ExpandStateTooLarge {
            bytes: CARD_EXPAND_STATE_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_init.json");
    content["answers"][0]["name"] = serde_json::json!("undeclared");
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::UndeclaredAnswerName("undeclared".to_string())
    );

    let mut content = bridge_content("bridge_init.json");
    content["draft"][0]["name"] = serde_json::json!("undeclared");
    assert_eq!(
        strict_error(&bridge_init_json(content)),
        BridgeValidationError::UndeclaredDraftName("undeclared".to_string())
    );
}

#[test]
fn bridge_strict_parse_rejects_collect_collected_and_action_bounds() {
    let mut content = bridge_content("bridge_collect.json");
    content["requestId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("collect", content)),
        BridgeValidationError::RequestIdEmpty
    );

    let mut content = bridge_content("bridge_collect.json");
    content["requestId"] = serde_json::json!("r".repeat(BRIDGE_REQUEST_ID_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("collect", content)),
        BridgeValidationError::RequestIdTooLong {
            bytes: BRIDGE_REQUEST_ID_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_collected.json");
    content["requestId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::RequestIdEmpty
    );

    let mut content = bridge_content("bridge_collected.json");
    let values: Vec<serde_json::Value> = (0..=CARD_QUESTIONS_MAX)
        .map(|index| serde_json::json!({ "name": format!("q{index}"), "value": "v" }))
        .collect();
    content["values"] = serde_json::json!(values);
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::TooManyCollectedValues(CARD_QUESTIONS_MAX + 1)
    );

    let mut content = bridge_content("bridge_collected.json");
    content["values"] = serde_json::json!([
        { "name": "q1", "value": "a" },
        { "name": "q1", "value": "b" },
    ]);
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::DuplicateCollectedName("q1".to_string())
    );

    let mut content = bridge_content("bridge_collected.json");
    content["values"] = serde_json::json!([{ "name": "", "value": "a" }]);
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::ControlNameEmpty
    );

    let mut content = bridge_content("bridge_collected.json");
    let oversized_name = "n".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1);
    content["values"] = serde_json::json!([{ "name": oversized_name, "value": "a" }]);
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::ControlNameTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_collected.json");
    content["values"] = serde_json::json!([
        { "name": "q1", "value": "v".repeat(CARD_BRIDGE_VALUE_MAX_BYTES + 1) },
    ]);
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::CollectedValueTooLarge {
            name: "q1".to_string(),
            bytes: CARD_BRIDGE_VALUE_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_collected.json");
    content["values"][0]["extra"] = serde_json::json!(true);
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::UnknownNestedField {
            path: "collected.values[0]".to_string(),
            field: "extra".to_string(),
        }
    );

    let mut content = bridge_content("bridge_collected.json");
    content["values"][0]
        .as_object_mut()
        .expect("value object")
        .remove("name");
    assert_eq!(
        strict_error(&bridge_envelope_json("collected", content)),
        BridgeValidationError::MissingNestedField {
            path: "collected.values[0]".to_string(),
            field: "name".to_string(),
        }
    );

    let mut content = bridge_content("bridge_action.json");
    content["actionId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("action", content)),
        BridgeValidationError::ActionIdEmpty
    );

    let mut content = bridge_content("bridge_action.json");
    content["actionId"] = serde_json::json!("a".repeat(BRIDGE_ACTION_ID_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("action", content)),
        BridgeValidationError::ActionIdTooLong {
            bytes: BRIDGE_ACTION_ID_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_action.json");
    content["value"] = serde_json::json!("v".repeat(CARD_BRIDGE_VALUE_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("action", content)),
        BridgeValidationError::ActionValueTooLarge {
            bytes: CARD_BRIDGE_VALUE_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_action.json");
    content["value"] = serde_json::json!("v".repeat(CARD_BRIDGE_VALUE_MAX_BYTES));
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("action", content)).is_ok());
}

#[test]
fn bridge_strict_parse_rejects_read_text_bounds() {
    let mut content = bridge_content("bridge_read_text.json");
    content["requestId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("read_text", content)),
        BridgeValidationError::RequestIdEmpty
    );

    let mut content = bridge_content("bridge_read_text.json");
    content["requestId"] = serde_json::json!("r".repeat(BRIDGE_REQUEST_ID_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("read_text", content)),
        BridgeValidationError::RequestIdTooLong {
            bytes: BRIDGE_REQUEST_ID_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_read_text.json");
    content["targetId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("read_text", content)),
        BridgeValidationError::TargetIdEmpty
    );

    let mut content = bridge_content("bridge_read_text.json");
    content["targetId"] = serde_json::json!("t".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("read_text", content)),
        BridgeValidationError::TargetIdTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_read_text_result.json");
    content["requestId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("read_text_result", content)),
        BridgeValidationError::RequestIdEmpty
    );

    let mut content = bridge_content("bridge_read_text_result.json");
    content["targetId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("read_text_result", content)),
        BridgeValidationError::TargetIdEmpty
    );

    let mut content = bridge_content("bridge_read_text_result.json");
    content["text"] = serde_json::json!("x".repeat(CARD_BRIDGE_VALUE_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("read_text_result", content)),
        BridgeValidationError::ReadTextTooLarge {
            bytes: CARD_BRIDGE_VALUE_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_read_text_result.json");
    content["text"] = serde_json::json!("x".repeat(CARD_BRIDGE_VALUE_MAX_BYTES));
    assert!(
        parse_bridge_envelope_strict(&bridge_envelope_json("read_text_result", content)).is_ok()
    );
}

#[test]
fn bridge_strict_parse_rejects_expand_request_bounds() {
    let mut content = bridge_content("bridge_expand_request.json");
    content["partId"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("expand_request", content)),
        BridgeValidationError::ExpandPartIdEmpty
    );

    let mut content = bridge_content("bridge_expand_request.json");
    content["partId"] = serde_json::json!("p".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("expand_request", content)),
        BridgeValidationError::ExpandPartIdTooLong {
            bytes: BRIDGE_CONTROL_NAME_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_expand_request.json");
    content["state"] = serde_json::json!("s".repeat(CARD_EXPAND_STATE_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("expand_request", content)),
        BridgeValidationError::ExpandStateTooLarge {
            bytes: CARD_EXPAND_STATE_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_expand_request.json");
    content["state"] = serde_json::json!("s".repeat(CARD_EXPAND_STATE_MAX_BYTES));
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("expand_request", content)).is_ok());
}

#[test]
fn bridge_strict_parse_rejects_find_bounds() {
    let mut content = bridge_content("bridge_find_page.json");
    content["pageIndex"] = serde_json::json!(BRIDGE_FIND_PAGE_INDEX_MAX + 1);
    assert_eq!(
        strict_error(&bridge_envelope_json("find_page", content)),
        BridgeValidationError::PageIndexTooLarge(BRIDGE_FIND_PAGE_INDEX_MAX + 1)
    );

    let mut content = bridge_content("bridge_find_page.json");
    let words: Vec<String> = (0..=BRIDGE_FIND_WORDS_MAX)
        .map(|index| format!("w{index}"))
        .collect();
    content["words"] = serde_json::json!(words);
    assert_eq!(
        strict_error(&bridge_envelope_json("find_page", content)),
        BridgeValidationError::TooManyFindWords(BRIDGE_FIND_WORDS_MAX + 1)
    );

    let mut content = bridge_content("bridge_find_page.json");
    content["words"] = serde_json::json!(["alpha", "w".repeat(BRIDGE_FIND_WORD_MAX_BYTES + 1)]);
    assert_eq!(
        strict_error(&bridge_envelope_json("find_page", content)),
        BridgeValidationError::FindWordTooLong {
            index: 1,
            bytes: BRIDGE_FIND_WORD_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_find_page.json");
    content["pageIndex"] = serde_json::json!(BRIDGE_FIND_PAGE_INDEX_MAX);
    content["words"] = serde_json::json!(["", "w".repeat(BRIDGE_FIND_WORD_MAX_BYTES)]);
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("find_page", content)).is_ok());

    let mut content = bridge_content("bridge_find_marks.json");
    content["pageIndex"] = serde_json::json!(BRIDGE_FIND_PAGE_INDEX_MAX + 1);
    assert_eq!(
        strict_error(&bridge_envelope_json("find_marks", content)),
        BridgeValidationError::PageIndexTooLarge(BRIDGE_FIND_PAGE_INDEX_MAX + 1)
    );

    let mut content = bridge_content("bridge_find_marks.json");
    content["marks"] = serde_json::json!(
        (0..=BRIDGE_FIND_MARKS_MAX)
            .map(|index| index as u32)
            .collect::<Vec<u32>>()
    );
    assert_eq!(
        strict_error(&bridge_envelope_json("find_marks", content)),
        BridgeValidationError::TooManyFindMarks(BRIDGE_FIND_MARKS_MAX + 1)
    );

    let mut content = bridge_content("bridge_find_marks.json");
    content["marks"] = serde_json::json!([10, BRIDGE_FIND_OFFSET_MAX + 1]);
    assert_eq!(
        strict_error(&bridge_envelope_json("find_marks", content)),
        BridgeValidationError::FindMarkOffsetTooLarge {
            index: 1,
            value: BRIDGE_FIND_OFFSET_MAX + 1,
        }
    );

    let mut content = bridge_content("bridge_find_marks.json");
    content["count"] = serde_json::json!(BRIDGE_FIND_COUNT_MAX + 1);
    assert_eq!(
        strict_error(&bridge_envelope_json("find_marks", content)),
        BridgeValidationError::FindCountTooLarge(BRIDGE_FIND_COUNT_MAX + 1)
    );

    let mut content = bridge_content("bridge_find_marks.json");
    content["pageIndex"] = serde_json::json!(BRIDGE_FIND_PAGE_INDEX_MAX);
    content["marks"] = serde_json::json!([0, BRIDGE_FIND_OFFSET_MAX]);
    content["count"] = serde_json::json!(BRIDGE_FIND_COUNT_MAX);
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("find_marks", content)).is_ok());
}

#[test]
fn bridge_strict_parse_rejects_key_offer_bounds() {
    let mut content = bridge_content("bridge_key_offer.json");
    content["key"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("key_offer", content)),
        BridgeValidationError::KeyEmpty
    );

    let mut content = bridge_content("bridge_key_offer.json");
    content["key"] = serde_json::json!("k".repeat(BRIDGE_KEY_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("key_offer", content)),
        BridgeValidationError::KeyTooLong {
            bytes: BRIDGE_KEY_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_key_offer.json");
    content["code"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("key_offer", content)),
        BridgeValidationError::KeyCodeEmpty
    );

    let mut content = bridge_content("bridge_key_offer.json");
    content["code"] = serde_json::json!("c".repeat(BRIDGE_KEY_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("key_offer", content)),
        BridgeValidationError::KeyCodeTooLong {
            bytes: BRIDGE_KEY_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_key_offer.json");
    content["ctrlKey"] = serde_json::json!("yes");
    assert!(matches!(
        strict_error(&bridge_envelope_json("key_offer", content)),
        BridgeValidationError::InvalidField(_)
    ));

    let mut content = bridge_content("bridge_key_offer.json");
    content["key"] = serde_json::json!("k".repeat(BRIDGE_KEY_MAX_BYTES));
    content["code"] = serde_json::json!("c".repeat(BRIDGE_KEY_MAX_BYTES));
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("key_offer", content)).is_ok());
}

#[test]
fn bridge_strict_parse_rejects_opener_request_bounds() {
    let mut content = bridge_content("bridge_opener_request.json");
    content["value"] = serde_json::json!("");
    assert_eq!(
        strict_error(&bridge_envelope_json("opener_request", content)),
        BridgeValidationError::OpenerValueEmpty
    );

    let mut content = bridge_content("bridge_opener_request.json");
    content["value"] = serde_json::json!("v".repeat(CARD_BRIDGE_VALUE_MAX_BYTES + 1));
    assert_eq!(
        strict_error(&bridge_envelope_json("opener_request", content)),
        BridgeValidationError::OpenerValueTooLarge {
            bytes: CARD_BRIDGE_VALUE_MAX_BYTES + 1,
        }
    );

    let mut content = bridge_content("bridge_opener_request.json");
    content["kind"] = serde_json::json!("future_kind");
    assert!(matches!(
        strict_error(&bridge_envelope_json("opener_request", content)),
        BridgeValidationError::InvalidField(_)
    ));

    for invalid_link in [
        "ftp://example.com",
        "javascript:alert(1)",
        "https://",
        "https://user@example.com",
        "https://example.com/a b",
    ] {
        let mut content = bridge_content("bridge_opener_request.json");
        content["kind"] = serde_json::json!("external_link");
        content["value"] = serde_json::json!(invalid_link);
        assert_eq!(
            strict_error(&bridge_envelope_json("opener_request", content)),
            BridgeValidationError::UnsafeExternalLink(invalid_link.to_string())
        );
    }

    let mut content = bridge_content("bridge_opener_request.json");
    content["kind"] = serde_json::json!("external_link");
    content["value"] = serde_json::json!("https://example.com/docs");
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("opener_request", content)).is_ok());

    let mut content = bridge_content("bridge_opener_request.json");
    content["kind"] = serde_json::json!("draft_insertion");
    content["value"] = serde_json::json!("unsent words");
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("opener_request", content)).is_ok());

    let mut content = bridge_content("bridge_opener_request.json");
    content["value"] = serde_json::json!("v".repeat(CARD_BRIDGE_VALUE_MAX_BYTES));
    assert!(parse_bridge_envelope_strict(&bridge_envelope_json("opener_request", content)).is_ok());
}

#[test]
fn bridge_strict_parse_rejects_resize_height_bound() {
    let mut content = bridge_content("bridge_resize.json");
    content["height"] = serde_json::json!(BRIDGE_RESIZE_HEIGHT_MAX + 1);
    assert_eq!(
        strict_error(&bridge_resize_json(content)),
        BridgeValidationError::ResizeHeightTooLarge(BRIDGE_RESIZE_HEIGHT_MAX + 1)
    );

    let mut content = bridge_content("bridge_resize.json");
    content["height"] = serde_json::json!(BRIDGE_RESIZE_HEIGHT_MAX);
    assert!(parse_bridge_envelope_strict(&bridge_resize_json(content)).is_ok());
}

#[test]
fn bridge_standard_serde_decode_ignores_unknown_fields() {
    for name in BRIDGE_FIXTURE_NAMES {
        let mut value = fixture_value(name);
        value["futureEnvelopeField"] = serde_json::json!({ "ignored": true });
        value["content"]["futureContentField"] = serde_json::json!("ignored");
        let decoded: BridgeEnvelope =
            serde_json::from_value(value.clone()).unwrap_or_else(|error| {
                panic!("{name} standard decode must ignore unknown fields: {error}")
            });
        assert_eq!(decoded, decode_fixture::<BridgeEnvelope>(name), "{name}");

        let from_str: BridgeEnvelope = serde_json::from_str(&value.to_string())
            .unwrap_or_else(|error| panic!("{name} from_str must ignore unknown fields: {error}"));
        assert_eq!(from_str, decoded, "{name}");
    }

    let mut init = fixture_value("bridge_init.json");
    init["content"]["answers"][0]["futureAnswerField"] = serde_json::json!(true);
    init["content"]["draft"][0]["futureDraftField"] = serde_json::json!(true);
    init["content"]["surface"]["futureSurfaceField"] = serde_json::json!(true);
    let decoded: BridgeEnvelope = serde_json::from_value(init)
        .expect("standard wire decode must ignore unknown nested fields");
    assert_eq!(
        decoded,
        decode_fixture::<BridgeEnvelope>("bridge_init.json")
    );

    let mut collected = fixture_value("bridge_collected.json");
    collected["content"]["values"][0]["futureValueField"] = serde_json::json!(true);
    let decoded: BridgeEnvelope = serde_json::from_value(collected)
        .expect("standard wire decode must ignore unknown collected entry fields");
    assert_eq!(
        decoded,
        decode_fixture::<BridgeEnvelope>("bridge_collected.json")
    );
}

#[test]
fn bridge_direction_maps_all_variants() {
    let document_id = BRIDGE_DOCUMENT_ID.to_string();
    let init = BridgeInit {
        document_id: document_id.clone(),
        theme: BridgeTheme::Dark,
        text_scale: None,
        answers: Vec::new(),
        draft: Vec::new(),
        surface: BridgeDeclaredSurface {
            action_ids: Vec::new(),
            questions: Vec::new(),
            reads: Vec::new(),
            expand_parts: Vec::new(),
            opener_artifacts: Vec::new(),
            opener_external_links: Vec::new(),
            opener_draft_insertion: false,
        },
        expand_state: None,
        held: false,
    };
    let cases = [
        (
            BridgeEnvelope::Ready(BridgeReady {
                document_id: document_id.clone(),
                protocol_version: BRIDGE_PROTOCOL_VERSION.to_string(),
            }),
            BridgeDirection::ChildToHost,
        ),
        (BridgeEnvelope::Init(init), BridgeDirection::HostToChild),
        (
            BridgeEnvelope::Theme(BridgeThemeChange {
                document_id: document_id.clone(),
                theme: BridgeTheme::Light,
            }),
            BridgeDirection::HostToChild,
        ),
        (
            BridgeEnvelope::Resize(BridgeResize {
                document_id: document_id.clone(),
                height: 1,
            }),
            BridgeDirection::ChildToHost,
        ),
        (
            BridgeEnvelope::Activate(BridgeActivate {
                document_id: document_id.clone(),
            }),
            BridgeDirection::HostToChild,
        ),
        (
            BridgeEnvelope::Ping(BridgePing {
                document_id: document_id.clone(),
            }),
            BridgeDirection::HostToChild,
        ),
        (
            BridgeEnvelope::Pong(BridgePong {
                document_id: document_id.clone(),
            }),
            BridgeDirection::ChildToHost,
        ),
        (
            BridgeEnvelope::Collect(BridgeCollect {
                document_id: document_id.clone(),
                request_id: "req-1".to_string(),
            }),
            BridgeDirection::HostToChild,
        ),
        (
            BridgeEnvelope::Collected(BridgeCollected {
                document_id: document_id.clone(),
                request_id: "req-1".to_string(),
                values: Vec::new(),
            }),
            BridgeDirection::ChildToHost,
        ),
        (
            BridgeEnvelope::Action(BridgeActionRaise {
                document_id: document_id.clone(),
                action_id: "approve".to_string(),
                value: "confirm".to_string(),
            }),
            BridgeDirection::ChildToHost,
        ),
        (
            BridgeEnvelope::ReadText(BridgeReadText {
                document_id: document_id.clone(),
                request_id: "req-2".to_string(),
                target_id: "read-1".to_string(),
            }),
            BridgeDirection::ChildToHost,
        ),
        (
            BridgeEnvelope::ReadTextResult(BridgeReadTextResult {
                document_id: document_id.clone(),
                request_id: "req-2".to_string(),
                target_id: "read-1".to_string(),
                text: "Read text".to_string(),
            }),
            BridgeDirection::HostToChild,
        ),
        (
            BridgeEnvelope::ExpandRequest(BridgeExpandRequest {
                document_id: document_id.clone(),
                part_id: "part-1".to_string(),
                state: "expanded".to_string(),
            }),
            BridgeDirection::ChildToHost,
        ),
        (
            BridgeEnvelope::FindPage(BridgeFindPage {
                document_id: document_id.clone(),
                page_index: 1,
                words: vec!["alpha".to_string()],
            }),
            BridgeDirection::ChildToHost,
        ),
        (
            BridgeEnvelope::FindMarks(BridgeFindMarks {
                document_id: document_id.clone(),
                page_index: 1,
                marks: vec![10, 240],
                count: 2,
            }),
            BridgeDirection::HostToChild,
        ),
        (
            BridgeEnvelope::KeyOffer(BridgeKeyOffer {
                document_id: document_id.clone(),
                key: "k".to_string(),
                code: "KeyK".to_string(),
                ctrl_key: true,
                alt_key: false,
                shift_key: true,
                meta_key: false,
            }),
            BridgeDirection::HostToChild,
        ),
        (
            BridgeEnvelope::OpenerRequest(BridgeOpenerRequest {
                document_id: document_id.clone(),
                kind: BridgeOpenerKind::ArtifactViewer,
                value: "artifact-1".to_string(),
            }),
            BridgeDirection::ChildToHost,
        ),
    ];
    for (envelope, expected) in cases {
        assert_eq!(bridge_direction(&envelope), expected, "{envelope:?}");
        assert!(validate_bridge_envelope(&envelope).is_ok());
    }
}

#[test]
fn bridge_limit_constants_match_documented_values() {
    assert_eq!(BRIDGE_PROTOCOL_VERSION, "1.0.0");
    assert_eq!(BRIDGE_PROTOCOL_VERSION, PROTOCOL_VERSION);
    assert_eq!(BRIDGE_DOCUMENT_ID_MAX_BYTES, 128);
    assert_eq!(BRIDGE_CONTROL_NAME_MAX_BYTES, 128);
    assert_eq!(BRIDGE_ACTION_ID_MAX_BYTES, 128);
    assert_eq!(BRIDGE_DRAFT_MAX_CHARS, 500);
    assert_eq!(BRIDGE_MAX_ANSWERS, 64);
    assert_eq!(BRIDGE_MAX_ANSWERS, CARD_QUESTIONS_MAX);
    assert_eq!(BRIDGE_MAX_DRAFT_ENTRIES, 64);
    assert_eq!(BRIDGE_MAX_DRAFT_ENTRIES, CARD_QUESTIONS_MAX);
    assert_eq!(BRIDGE_MAX_ACTION_IDS, 4);
    assert_eq!(BRIDGE_MAX_ACTION_IDS, CARD_ACTIONS_MAX);
    assert_eq!(BRIDGE_TEXT_SCALE_MIN, 50);
    assert_eq!(BRIDGE_TEXT_SCALE_MAX, 300);
    assert_eq!(BRIDGE_RESIZE_HEIGHT_MAX, 100_000);
    assert_eq!(BRIDGE_WATCHDOG_PING_INTERVAL_MS, 2_000);
    assert_eq!(BRIDGE_WATCHDOG_MAX_MISSED, 3);
    assert_eq!(BRIDGE_REQUEST_ID_MAX_BYTES, 128);
    assert_eq!(BRIDGE_COLLECT_TIMEOUT_MS, 2_000);
    assert_eq!(BRIDGE_MAX_DECLARED_READS, 64);
    assert_eq!(BRIDGE_MAX_EXPAND_PARTS, 64);
    assert_eq!(BRIDGE_MAX_OPENER_ARTIFACTS, 64);
    assert_eq!(BRIDGE_MAX_OPENER_LINKS, 64);
    assert_eq!(BRIDGE_FIND_WORDS_MAX, 256);
    assert_eq!(BRIDGE_FIND_WORD_MAX_BYTES, 128);
    assert_eq!(BRIDGE_FIND_MARKS_MAX, 256);
    assert_eq!(BRIDGE_FIND_PAGE_INDEX_MAX, 10_000);
    assert_eq!(BRIDGE_FIND_OFFSET_MAX, 1_000_000);
    assert_eq!(BRIDGE_FIND_COUNT_MAX, 10_000);
    assert_eq!(BRIDGE_KEY_MAX_BYTES, 64);
    assert_eq!(CARD_BRIDGE_VALUE_MAX_BYTES, 4_096);
    assert_eq!(CARD_EXPAND_STATE_MAX_BYTES, 4_096);
    assert_eq!(CARD_PENDING_READS_MAX, 16);
    assert_eq!(CARD_QUESTIONS_MAX, 64);
}

#[test]
fn bridge_validation_error_display_messages_are_stable() {
    let cases = [
        (
            BridgeValidationError::NonObjectEnvelope,
            "bridge envelope must be a JSON object",
        ),
        (
            BridgeValidationError::MissingTopLevelField("content".to_string()),
            "bridge envelope is missing top-level field `content`",
        ),
        (
            BridgeValidationError::UnknownTopLevelField("extra".to_string()),
            "bridge envelope has unknown top-level field `extra`",
        ),
        (
            BridgeValidationError::UnknownMessageTag("future".to_string()),
            "unknown bridge message tag `future`",
        ),
        (
            BridgeValidationError::MissingContentField {
                variant: "ready".to_string(),
                field: "protocolVersion".to_string(),
            },
            "bridge `ready` content is missing field `protocolVersion`",
        ),
        (
            BridgeValidationError::UnknownContentField {
                variant: "ready".to_string(),
                field: "extra".to_string(),
            },
            "bridge `ready` content has unknown field `extra`",
        ),
        (
            BridgeValidationError::UnknownNestedField {
                path: "init.answers[0]".to_string(),
                field: "extra".to_string(),
            },
            "bridge init.answers[0] has unknown field `extra`",
        ),
        (
            BridgeValidationError::DocumentIdEmpty,
            "bridge documentId must not be empty",
        ),
        (
            BridgeValidationError::DocumentIdTooLong { bytes: 129 },
            "bridge documentId is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::ProtocolVersionInvalid("1.0".to_string()),
            "bridge protocolVersion `1.0` is not a valid major.minor.patch version",
        ),
        (
            BridgeValidationError::ProtocolVersionIncompatible("2.0.0".to_string()),
            "bridge protocolVersion `2.0.0` is not compatible with 1.0.0",
        ),
        (
            BridgeValidationError::TextScaleOutOfRange(49),
            "bridge textScale 49 is outside 50..=300",
        ),
        (
            BridgeValidationError::TooManyAnswers(65),
            "bridge answers has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::ControlNameEmpty,
            "bridge control name must not be empty",
        ),
        (
            BridgeValidationError::ControlNameTooLong { bytes: 129 },
            "bridge control name is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::DuplicateAnswerName("q1".to_string()),
            "duplicate bridge answer name `q1`",
        ),
        (
            BridgeValidationError::AnswerValueTooLarge {
                name: "q1".to_string(),
                bytes: 4097,
            },
            "bridge answer `q1` value is too large: 4097 bytes exceeds 4096 bytes",
        ),
        (
            BridgeValidationError::TooManyDraftEntries(65),
            "bridge draft has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::DuplicateDraftName("d1".to_string()),
            "duplicate bridge draft name `d1`",
        ),
        (
            BridgeValidationError::DraftValueTooLong {
                name: "d1".to_string(),
                chars: 501,
            },
            "bridge draft `d1` value is too long: 501 characters exceeds 500 characters",
        ),
        (
            BridgeValidationError::TooManyActionIds(5),
            "bridge actionIds has 5 entries, exceeding the maximum of 4",
        ),
        (
            BridgeValidationError::ActionIdEmpty,
            "bridge actionId must not be empty",
        ),
        (
            BridgeValidationError::ActionIdTooLong { bytes: 129 },
            "bridge actionId is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::DuplicateActionId("approve".to_string()),
            "duplicate bridge actionId `approve`",
        ),
        (
            BridgeValidationError::ResizeHeightTooLarge(100_001),
            "bridge resize height 100001 exceeds the maximum of 100000",
        ),
        (
            BridgeValidationError::MissingNestedField {
                path: "init.surface".to_string(),
                field: "reads".to_string(),
            },
            "bridge init.surface is missing field `reads`",
        ),
        (
            BridgeValidationError::TooManyQuestions(65),
            "bridge surface questions has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::QuestionEmpty,
            "bridge question name must not be empty",
        ),
        (
            BridgeValidationError::QuestionTooLong { bytes: 129 },
            "bridge question name is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::DuplicateQuestion("q1".to_string()),
            "duplicate bridge question `q1`",
        ),
        (
            BridgeValidationError::TooManyReads(65),
            "bridge surface reads has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::ReadIdEmpty,
            "bridge read id must not be empty",
        ),
        (
            BridgeValidationError::ReadIdTooLong { bytes: 129 },
            "bridge read id is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::DuplicateReadId("read-1".to_string()),
            "duplicate bridge read id `read-1`",
        ),
        (
            BridgeValidationError::TooManyExpandParts(65),
            "bridge surface expandParts has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::ExpandPartIdEmpty,
            "bridge expand part id must not be empty",
        ),
        (
            BridgeValidationError::ExpandPartIdTooLong { bytes: 129 },
            "bridge expand part id is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::DuplicateExpandPartId("part-1".to_string()),
            "duplicate bridge expand part id `part-1`",
        ),
        (
            BridgeValidationError::TooManyOpenerArtifacts(65),
            "bridge surface openerArtifacts has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::OpenerArtifactEmpty,
            "bridge opener artifact id must not be empty",
        ),
        (
            BridgeValidationError::OpenerArtifactTooLong { bytes: 129 },
            "bridge opener artifact id is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::DuplicateOpenerArtifact("artifact-1".to_string()),
            "duplicate bridge opener artifact `artifact-1`",
        ),
        (
            BridgeValidationError::TooManyOpenerLinks(65),
            "bridge surface openerExternalLinks has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::OpenerLinkTooLong { bytes: 4097 },
            "bridge opener external link is too long: 4097 bytes exceeds 4096 bytes",
        ),
        (
            BridgeValidationError::DuplicateOpenerLink("https://example.com".to_string()),
            "duplicate bridge opener external link `https://example.com`",
        ),
        (
            BridgeValidationError::UnsafeExternalLink("ftp://example.com".to_string()),
            "bridge external link `ftp://example.com` is not a safe http(s) URL",
        ),
        (
            BridgeValidationError::ExpandStateTooLarge { bytes: 4097 },
            "bridge expandState is too large: 4097 bytes exceeds 4096 bytes",
        ),
        (
            BridgeValidationError::UndeclaredAnswerName("q1".to_string()),
            "bridge answer `q1` is not declared in surface questions",
        ),
        (
            BridgeValidationError::UndeclaredDraftName("q1".to_string()),
            "bridge draft `q1` is not declared in surface questions",
        ),
        (
            BridgeValidationError::RequestIdEmpty,
            "bridge requestId must not be empty",
        ),
        (
            BridgeValidationError::RequestIdTooLong { bytes: 129 },
            "bridge requestId is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::TooManyCollectedValues(65),
            "bridge collected values has 65 entries, exceeding the maximum of 64",
        ),
        (
            BridgeValidationError::DuplicateCollectedName("q1".to_string()),
            "duplicate bridge collected name `q1`",
        ),
        (
            BridgeValidationError::CollectedValueTooLarge {
                name: "q1".to_string(),
                bytes: 4097,
            },
            "bridge collected `q1` value is too large: 4097 bytes exceeds 4096 bytes",
        ),
        (
            BridgeValidationError::ActionValueTooLarge { bytes: 4097 },
            "bridge action value is too large: 4097 bytes exceeds 4096 bytes",
        ),
        (
            BridgeValidationError::TargetIdEmpty,
            "bridge targetId must not be empty",
        ),
        (
            BridgeValidationError::TargetIdTooLong { bytes: 129 },
            "bridge targetId is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::ReadTextTooLarge { bytes: 4097 },
            "bridge read_text text is too large: 4097 bytes exceeds 4096 bytes",
        ),
        (
            BridgeValidationError::PageIndexTooLarge(10_001),
            "bridge pageIndex 10001 exceeds the maximum of 10000",
        ),
        (
            BridgeValidationError::TooManyFindWords(257),
            "bridge find_page words has 257 entries, exceeding the maximum of 256",
        ),
        (
            BridgeValidationError::FindWordTooLong {
                index: 1,
                bytes: 129,
            },
            "bridge find_page words[1] is too long: 129 bytes exceeds 128 bytes",
        ),
        (
            BridgeValidationError::TooManyFindMarks(257),
            "bridge find_marks marks has 257 entries, exceeding the maximum of 256",
        ),
        (
            BridgeValidationError::FindMarkOffsetTooLarge {
                index: 1,
                value: 1_000_001,
            },
            "bridge find_marks marks[1] offset 1000001 exceeds the maximum of 1000000",
        ),
        (
            BridgeValidationError::FindCountTooLarge(10_001),
            "bridge find_marks count 10001 exceeds the maximum of 10000",
        ),
        (
            BridgeValidationError::KeyEmpty,
            "bridge key_offer key must not be empty",
        ),
        (
            BridgeValidationError::KeyTooLong { bytes: 65 },
            "bridge key_offer key is too long: 65 bytes exceeds 64 bytes",
        ),
        (
            BridgeValidationError::KeyCodeEmpty,
            "bridge key_offer code must not be empty",
        ),
        (
            BridgeValidationError::KeyCodeTooLong { bytes: 65 },
            "bridge key_offer code is too long: 65 bytes exceeds 64 bytes",
        ),
        (
            BridgeValidationError::OpenerValueEmpty,
            "bridge opener_request value must not be empty",
        ),
        (
            BridgeValidationError::OpenerValueTooLarge { bytes: 4097 },
            "bridge opener_request value is too large: 4097 bytes exceeds 4096 bytes",
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(error.to_string(), expected);
    }
    assert!(
        BridgeValidationError::MalformedJson("expected value".to_string())
            .to_string()
            .starts_with("malformed bridge envelope JSON: ")
    );
    assert!(
        BridgeValidationError::InvalidField("bad field".to_string())
            .to_string()
            .starts_with("invalid bridge envelope field: ")
    );
}

#[test]
fn answer_card_command_fixture_round_trips_without_answers() {
    let request: CommandRequest = assert_canonical_round_trip("answer_card_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::AnswerCard(AnswerCard {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            action_id: "action_wait".to_string(),
            answers: None,
        })
    );
    let encoded = serde_json::to_string(&request.command).expect("command must encode");
    assert_eq!(
        encoded,
        r#"{"type":"answer_card","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101","actionId":"action_wait"}}"#
    );
    assert!(!encoded.contains("answers"));
}

#[test]
fn answer_card_command_answers_fixture_round_trips() {
    let request: CommandRequest = assert_canonical_round_trip("answer_card_command_answers.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::AnswerCard(AnswerCard {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            action_id: "action_wait".to_string(),
            answers: Some(vec![CardAnswer {
                name: "q1".to_string(),
                value: "Yes".to_string(),
            }]),
        })
    );
    let encoded = serde_json::to_string(&request.command).expect("command must encode");
    assert_eq!(
        encoded,
        r#"{"type":"answer_card","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101","actionId":"action_wait","answers":[{"name":"q1","value":"Yes"}]}}"#
    );
}

#[test]
fn card_answered_response_fixture_round_trips() {
    let response: CommandResponse = assert_canonical_round_trip("card_answered_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::CardAnswered(CardAnswered {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            resolution_id: "0190d8f0-0000-7000-8000-000000000103".to_string(),
        })
    );
    let encoded = serde_json::to_string(&response.result).expect("result must encode");
    assert_eq!(
        encoded,
        r#"{"type":"card_answered","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101","resolutionId":"0190d8f0-0000-7000-8000-000000000103"}}"#
    );
}

#[test]
fn card_resolution_reply_fixture_round_trips() {
    let resolution: CardResolution = assert_canonical_round_trip("card_resolution_reply.json");
    assert_eq!(
        resolution.resolution_id,
        "0190d8f0-0000-7000-8000-000000000103"
    );
    assert_eq!(resolution.card_id, "0190d8f0-0000-7000-8000-000000000101");
    assert_eq!(
        resolution.revision_id,
        "0190d8f0-0000-7000-8000-000000000102"
    );
    assert_eq!(resolution.action_id, "action_wait");
    assert_eq!(
        resolution.answers,
        vec![CardAnswer {
            name: "q1".to_string(),
            value: "Yes".to_string(),
        }]
    );
    assert_eq!(resolution.result, CardResolutionResult::ReplyChoice);
    assert_eq!(resolution.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        serde_json::to_string(&resolution.result).expect("result must encode"),
        r#"{"type":"reply_choice"}"#
    );
}

#[test]
fn card_resolution_effect_succeeded_fixture_round_trips() {
    let resolution: CardResolution =
        assert_canonical_round_trip("card_resolution_effect_succeeded.json");
    assert_eq!(resolution.action_id, "action_retry");
    assert!(resolution.answers.is_empty());
    assert_eq!(
        resolution.result,
        CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
            effect: retry_turn_effect(),
        })
    );
    assert_eq!(
        serde_json::to_string(&resolution.result).expect("result must encode"),
        r#"{"type":"effect_succeeded","content":{"effect":{"type":"retry_turn","content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}}}"#
    );
}

#[test]
fn card_resolution_effect_failed_fixture_round_trips() {
    let resolution: CardResolution =
        assert_canonical_round_trip("card_resolution_effect_failed.json");
    assert_eq!(resolution.action_id, "action_retry");
    assert!(resolution.answers.is_empty());
    assert_eq!(
        resolution.result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect: use_other_provider_effect(),
            message: "provider is not configured".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&resolution.result).expect("result must encode"),
        r#"{"type":"effect_failed","content":{"effect":{"type":"use_other_provider","content":{"targetRole":"drone","provider":"zai","cutoffId":"0190d8f0-0000-7000-8000-000000000901"}},"message":"provider is not configured"}}"#
    );
}

#[test]
fn card_answered_event_fixture_round_trips_and_matches_literals() {
    let event: CardAnsweredEvent = assert_canonical_round_trip("card_answered_event.json");
    assert_eq!(event.seq, sequence(2));
    assert_eq!(event.event_type, EVENT_CARD_ANSWERED);
    assert_eq!(event.event_type, "card_answered");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(
        event.payload,
        CardAnsweredPayload {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            revision_id: "0190d8f0-0000-7000-8000-000000000102".to_string(),
            action_id: "action_wait".to_string(),
            resolution_id: "0190d8f0-0000-7000-8000-000000000103".to_string(),
            status: CardStatus::Answered,
        }
    );
}

#[test]
fn wake_card_answered_fixture_round_trips_and_matches_literals() {
    let wake: Wake = assert_canonical_round_trip("wake_card_answered.json");
    assert_eq!(wake.id, "0190d8f0-0000-7000-8000-000000000201");
    assert_eq!(wake.recipient, WakeRecipient::Mind);
    assert_eq!(wake.kind, WakeKind::CardAnswered);
    assert_eq!(wake.status, WakeStatus::Pending);
    assert_eq!(wake.batch_id, None);
    assert_eq!(wake.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(wake.delivered_at, None);
    assert_eq!(wake.acknowledged_at, None);
    assert_eq!(
        wake.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        wake.payload,
        WakePayload::CardAnswered(CardAnsweredWakePayload {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            revision_id: "0190d8f0-0000-7000-8000-000000000102".to_string(),
            action_id: "action_wait".to_string(),
            resolution_id: "0190d8f0-0000-7000-8000-000000000103".to_string(),
            answers: vec![CardAnswer {
                name: "q1".to_string(),
                value: "Yes".to_string(),
            }],
            result: CardResolutionResult::ReplyChoice,
        })
    );
    assert_eq!(
        serde_json::to_string(&wake.payload).expect("wake payload must encode"),
        r#"{"type":"card_answered","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101","revisionId":"0190d8f0-0000-7000-8000-000000000102","actionId":"action_wait","resolutionId":"0190d8f0-0000-7000-8000-000000000103","answers":[{"name":"q1","value":"Yes"}],"result":{"type":"reply_choice"}}}"#
    );
    let value = serde_json::to_value(&wake).expect("wake must encode");
    let object = value.as_object().expect("wake encodes as object");
    for key in ["batchId", "deliveredAt", "acknowledgedAt"] {
        assert_eq!(object.get(key), Some(&serde_json::Value::Null), "{key}");
    }
}

#[test]
fn card_answer_wire_types_tolerate_unknown_fields_on_decode() {
    let mut command_value = fixture_value("answer_card_command_answers.json");
    command_value["futureRequestField"] = serde_json::json!(true);
    command_value["command"]["futureCommandField"] = serde_json::json!("ignored");
    command_value["command"]["content"]["futureContentField"] = serde_json::json!(42);
    command_value["command"]["content"]["answers"][0]["futureAnswerField"] =
        serde_json::json!(true);
    let command: CommandRequest = serde_json::from_value(command_value)
        .expect("unknown answer_card command fields must be ignored");
    assert_eq!(
        command,
        decode_fixture::<CommandRequest>("answer_card_command_answers.json")
    );

    let mut response_value = fixture_value("card_answered_response.json");
    response_value["futureResponseField"] = serde_json::json!(true);
    response_value["result"]["futureResultField"] = serde_json::json!("ignored");
    response_value["result"]["content"]["futureContentField"] = serde_json::json!(42);
    let response: CommandResponse = serde_json::from_value(response_value)
        .expect("unknown card_answered response fields must be ignored");
    assert_eq!(
        response,
        decode_fixture::<CommandResponse>("card_answered_response.json")
    );

    let mut reply_value = fixture_value("card_resolution_reply.json");
    reply_value["futureResolutionField"] = serde_json::json!(true);
    reply_value["answers"][0]["futureAnswerField"] = serde_json::json!("ignored");
    reply_value["result"]["futureResultField"] = serde_json::json!("ignored");
    let reply: CardResolution = serde_json::from_value(reply_value)
        .expect("unknown reply resolution fields must be ignored");
    assert_eq!(
        reply,
        decode_fixture::<CardResolution>("card_resolution_reply.json")
    );

    let mut succeeded_value = fixture_value("card_resolution_effect_succeeded.json");
    succeeded_value["futureResolutionField"] = serde_json::json!(1);
    succeeded_value["result"]["futureResultField"] = serde_json::json!("ignored");
    succeeded_value["result"]["content"]["futureContentField"] = serde_json::json!(true);
    succeeded_value["result"]["content"]["effect"]["futureEffectField"] =
        serde_json::json!("ignored");
    succeeded_value["result"]["content"]["effect"]["content"]["futureEffectContentField"] =
        serde_json::json!("ignored");
    let succeeded: CardResolution = serde_json::from_value(succeeded_value)
        .expect("unknown succeeded resolution fields must be ignored");
    assert_eq!(
        succeeded,
        decode_fixture::<CardResolution>("card_resolution_effect_succeeded.json")
    );

    let mut failed_value = fixture_value("card_resolution_effect_failed.json");
    failed_value["result"]["content"]["futureContentField"] = serde_json::json!(true);
    failed_value["result"]["content"]["effect"]["content"]["futureEffectContentField"] =
        serde_json::json!("ignored");
    let failed: CardResolution = serde_json::from_value(failed_value)
        .expect("unknown failed resolution fields must be ignored");
    assert_eq!(
        failed,
        decode_fixture::<CardResolution>("card_resolution_effect_failed.json")
    );

    let mut event_value = fixture_value("card_answered_event.json");
    event_value["futureEventField"] = serde_json::json!(1);
    event_value["actor"]["futureActorField"] = serde_json::json!("ignored");
    event_value["refs"]["futureRefId"] = serde_json::json!("ignored");
    event_value["payload"]["futurePayloadField"] = serde_json::json!(true);
    let event: CardAnsweredEvent = serde_json::from_value(event_value)
        .expect("unknown card_answered event fields must be ignored");
    assert_eq!(
        event,
        decode_fixture::<CardAnsweredEvent>("card_answered_event.json")
    );

    let mut wake_value = fixture_value("wake_card_answered.json");
    wake_value["futureWakeField"] = serde_json::json!(true);
    wake_value["refs"]["futureRefId"] = serde_json::json!("ignored");
    wake_value["payload"]["futurePayloadField"] = serde_json::json!("ignored");
    wake_value["payload"]["content"]["futureContentField"] = serde_json::json!(42);
    wake_value["payload"]["content"]["answers"][0]["futureAnswerField"] = serde_json::json!(true);
    wake_value["payload"]["content"]["result"]["futureResultField"] = serde_json::json!("ignored");
    let wake: Wake =
        serde_json::from_value(wake_value).expect("unknown wake fields must be ignored");
    assert_eq!(wake, decode_fixture::<Wake>("wake_card_answered.json"));
}

#[test]
fn card_resolution_result_wire_values_match_documented_tags() {
    let cases = [
        (
            CardResolutionResult::ReplyChoice,
            r#"{"type":"reply_choice"}"#,
        ),
        (
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_turn_effect(),
            }),
            r#"{"type":"effect_succeeded","content":{"effect":{"type":"retry_turn","content":{"cutoffId":"0190d8f0-0000-7000-8000-000000000901"}}}}"#,
        ),
        (
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect: use_other_provider_effect(),
                message: "provider is not configured".to_string(),
            }),
            r#"{"type":"effect_failed","content":{"effect":{"type":"use_other_provider","content":{"targetRole":"drone","provider":"zai","cutoffId":"0190d8f0-0000-7000-8000-000000000901"}},"message":"provider is not configured"}}"#,
        ),
    ];
    for (result, wire) in cases {
        assert_eq!(
            serde_json::to_string(&result).expect("result must encode"),
            wire
        );
        let decoded: CardResolutionResult = serde_json::from_str(wire).expect("result must decode");
        assert_eq!(decoded, result);
    }

    for invalid in [
        r#"{"type":"future_result"}"#,
        r#"{"type":"effect_succeeded"}"#,
        r#"{"type":"effect_succeeded","content":{"effect":{"type":"retry_turn"}}}"#,
        r#"{"type":"effect_failed","content":{"effect":{"type":"retry_turn"},"message":"failed"}}"#,
        r#"{"type":1}"#,
        r#"{}"#,
    ] {
        assert!(
            serde_json::from_str::<CardResolutionResult>(invalid).is_err(),
            "invalid resolution result must fail: {invalid}"
        );
    }
}

#[test]
fn wake_unit_enums_and_payload_map_documented_wire_values() {
    let recipients = [
        (WakeRecipient::Mind, "mind"),
        (WakeRecipient::Drone, "drone"),
    ];
    for (value, wire) in recipients {
        assert_eq!(
            serde_json::to_value(value).expect("recipient must serialize"),
            serde_json::Value::String(wire.to_string())
        );
        let decoded: WakeRecipient =
            serde_json::from_value(serde_json::json!(wire)).expect("recipient must decode");
        assert_eq!(decoded, value);
    }

    let kinds = [
        (WakeKind::DroneReport, "drone_report"),
        (WakeKind::DroneFailed, "drone_failed"),
        (WakeKind::DroneCancelled, "drone_cancelled"),
        (WakeKind::DroneCard, "drone_card"),
        (WakeKind::CardAnswered, "card_answered"),
        (WakeKind::CardReplied, "card_replied"),
    ];
    for (value, wire) in kinds {
        assert_eq!(
            serde_json::to_value(value).expect("kind must serialize"),
            serde_json::Value::String(wire.to_string())
        );
        let decoded: WakeKind =
            serde_json::from_value(serde_json::json!(wire)).expect("kind must decode");
        assert_eq!(decoded, value);
    }

    let statuses = [
        (WakeStatus::Pending, "pending"),
        (WakeStatus::Delivered, "delivered"),
        (WakeStatus::Acknowledged, "acknowledged"),
    ];
    for (value, wire) in statuses {
        assert_eq!(
            serde_json::to_value(value).expect("status must serialize"),
            serde_json::Value::String(wire.to_string())
        );
        let decoded: WakeStatus =
            serde_json::from_value(serde_json::json!(wire)).expect("status must decode");
        assert_eq!(decoded, value);
    }

    let payload = WakePayload::CardAnswered(CardAnsweredWakePayload {
        card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
        revision_id: "0190d8f0-0000-7000-8000-000000000102".to_string(),
        action_id: "action_wait".to_string(),
        resolution_id: "0190d8f0-0000-7000-8000-000000000103".to_string(),
        answers: vec![CardAnswer {
            name: "q1".to_string(),
            value: "Yes".to_string(),
        }],
        result: CardResolutionResult::ReplyChoice,
    });
    let encoded = serde_json::to_string(&payload).expect("wake payload must encode");
    let decoded: WakePayload = serde_json::from_str(&encoded).expect("wake payload must decode");
    assert_eq!(decoded, payload);
    for invalid in [
        r#"{"type":"future_wake"}"#,
        r#"{"type":"card_answered"}"#,
        r#"{"type":1}"#,
        r#"{}"#,
    ] {
        assert!(
            serde_json::from_str::<WakePayload>(invalid).is_err(),
            "invalid wake payload must fail: {invalid}"
        );
    }
}

#[test]
fn generic_event_decodes_card_answered_fixture_preserving_payload() {
    let event: CardAnsweredEvent = decode_fixture("card_answered_event.json");
    let generic: Event = decode_fixture("card_answered_event.json");
    assert_eq!(generic.seq, sequence(2));
    assert_eq!(generic.event_type, EVENT_CARD_ANSWERED);
    assert_eq!(generic.event_type, "card_answered");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(generic.refs, event.refs);

    let payload = EventPayload::from_card_answered(&event.payload);
    assert_eq!(payload.fields.len(), 5);
    assert_eq!(
        payload.fields.get("cardId"),
        Some(&serde_json::Value::String(event.payload.card_id.clone()))
    );
    assert_eq!(
        payload.fields.get("revisionId"),
        Some(&serde_json::Value::String(
            event.payload.revision_id.clone()
        ))
    );
    assert_eq!(
        payload.fields.get("actionId"),
        Some(&serde_json::Value::String(event.payload.action_id.clone()))
    );
    assert_eq!(
        payload.fields.get("resolutionId"),
        Some(&serde_json::Value::String(
            event.payload.resolution_id.clone()
        ))
    );
    assert_eq!(
        payload.fields.get("status"),
        Some(&serde_json::Value::String("answered".to_string()))
    );
    assert_eq!(generic.payload, payload);
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("card_answered_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn withdraw_card_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("withdraw_card_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::WithdrawCard(WithdrawCard {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
        })
    );
    let encoded = serde_json::to_string(&request.command).expect("command must encode");
    assert_eq!(
        encoded,
        r#"{"type":"withdraw_card","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101"}}"#
    );
}

#[test]
fn card_withdrawn_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("card_withdrawn_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::CardWithdrawn(CardWithdrawn {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
        })
    );
    let encoded = serde_json::to_string(&response.result).expect("result must encode");
    assert_eq!(
        encoded,
        r#"{"type":"card_withdrawn","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101"}}"#
    );
}

#[test]
fn card_revised_event_fixture_round_trips_and_matches_literals() {
    let event: CardRevisedEvent = assert_canonical_round_trip("card_revised_event.json");
    assert_eq!(event.seq, sequence(2));
    assert_eq!(event.event_type, EVENT_CARD_REVISED);
    assert_eq!(event.event_type, "card_revised");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(
        event.payload,
        CardRevisedPayload {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            revision_id: "0190d8f0-0000-7000-8000-000000000102".to_string(),
            title: "Could not reach DeepSeek".to_string(),
            status: CardStatus::Open,
        }
    );
}

#[test]
fn card_withdrawn_event_fixture_round_trips_and_matches_literals() {
    let event: CardWithdrawnEvent = assert_canonical_round_trip("card_withdrawn_event.json");
    assert_eq!(event.seq, sequence(3));
    assert_eq!(event.event_type, EVENT_CARD_WITHDRAWN);
    assert_eq!(event.event_type, "card_withdrawn");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(
        event.payload,
        CardWithdrawnPayload {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            revision_id: "0190d8f0-0000-7000-8000-000000000102".to_string(),
            title: "Could not reach DeepSeek".to_string(),
            status: CardStatus::Withdrawn,
        }
    );
}

#[test]
fn generic_event_decodes_card_revised_fixture_preserving_payload() {
    let event: CardRevisedEvent = decode_fixture("card_revised_event.json");
    let generic: Event = decode_fixture("card_revised_event.json");
    assert_eq!(generic.seq, sequence(2));
    assert_eq!(generic.event_type, EVENT_CARD_REVISED);
    assert_eq!(generic.event_type, "card_revised");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(generic.refs, event.refs);

    let payload = EventPayload::from_card_revised(&event.payload);
    assert_eq!(payload.fields.len(), 4);
    assert_eq!(
        payload.fields.get("cardId"),
        Some(&serde_json::Value::String(event.payload.card_id.clone()))
    );
    assert_eq!(
        payload.fields.get("revisionId"),
        Some(&serde_json::Value::String(
            event.payload.revision_id.clone()
        ))
    );
    assert_eq!(
        payload.fields.get("title"),
        Some(&serde_json::Value::String(event.payload.title.clone()))
    );
    assert_eq!(
        payload.fields.get("status"),
        Some(&serde_json::Value::String("open".to_string()))
    );
    assert_eq!(generic.payload, payload);
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("card_revised_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn generic_event_decodes_card_withdrawn_fixture_preserving_payload() {
    let event: CardWithdrawnEvent = decode_fixture("card_withdrawn_event.json");
    let generic: Event = decode_fixture("card_withdrawn_event.json");
    assert_eq!(generic.seq, sequence(3));
    assert_eq!(generic.event_type, EVENT_CARD_WITHDRAWN);
    assert_eq!(generic.event_type, "card_withdrawn");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(generic.refs, event.refs);

    let payload = EventPayload::from_card_withdrawn(&event.payload);
    assert_eq!(payload.fields.len(), 4);
    assert_eq!(
        payload.fields.get("cardId"),
        Some(&serde_json::Value::String(event.payload.card_id.clone()))
    );
    assert_eq!(
        payload.fields.get("revisionId"),
        Some(&serde_json::Value::String(
            event.payload.revision_id.clone()
        ))
    );
    assert_eq!(
        payload.fields.get("title"),
        Some(&serde_json::Value::String(event.payload.title.clone()))
    );
    assert_eq!(
        payload.fields.get("status"),
        Some(&serde_json::Value::String("withdrawn".to_string()))
    );
    assert_eq!(generic.payload, payload);
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("card_withdrawn_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn card_message_fixture_round_trips_and_matches_literals() {
    let message: CardMessage = assert_canonical_round_trip("card_message.json");
    assert_eq!(message.id, "0190d8f0-0000-7000-8000-000000000104");
    assert_eq!(message.card_id, "0190d8f0-0000-7000-8000-000000000101");
    assert_eq!(message.author, CardAuthor::Host);
    assert_eq!(message.body, "Retrying with the other provider.");
    assert_eq!(message.created_at, "2026-12-16T16:51:00.000Z");
}

#[test]
fn card_messages_response_fixture_round_trips_and_matches_literals() {
    let response: CardMessagesResponse = assert_canonical_round_trip("card_messages_response.json");
    assert!(!response.has_more);
    assert_eq!(response.messages.len(), 1);
    let expected: CardMessage = decode_fixture("card_message.json");
    assert_eq!(response.messages[0], expected);
}

#[test]
fn reply_to_card_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("reply_to_card_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::ReplyToCard(ReplyToCard {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            body: "Retrying with the other provider.".to_string(),
        })
    );
    let encoded = serde_json::to_string(&request.command).expect("command must encode");
    assert_eq!(
        encoded,
        r#"{"type":"reply_to_card","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101","body":"Retrying with the other provider."}}"#
    );
}

#[test]
fn card_replied_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("card_replied_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::CardReplied(CardReplied {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            message_id: "0190d8f0-0000-7000-8000-000000000104".to_string(),
        })
    );
    let encoded = serde_json::to_string(&response.result).expect("result must encode");
    assert_eq!(
        encoded,
        r#"{"type":"card_replied","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101","messageId":"0190d8f0-0000-7000-8000-000000000104"}}"#
    );
}

#[test]
fn mark_card_read_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("mark_card_read_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::MarkCardRead(MarkCardRead {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
        })
    );
    let encoded = serde_json::to_string(&request.command).expect("command must encode");
    assert_eq!(
        encoded,
        r#"{"type":"mark_card_read","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101"}}"#
    );
}

#[test]
fn card_read_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("card_read_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::CardRead(CardRead {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
        })
    );
    let encoded = serde_json::to_string(&response.result).expect("result must encode");
    assert_eq!(
        encoded,
        r#"{"type":"card_read","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101"}}"#
    );
}

#[test]
fn card_replied_event_fixture_round_trips_and_matches_literals() {
    let event: CardRepliedEvent = assert_canonical_round_trip("card_replied_event.json");
    assert_eq!(event.seq, sequence(4));
    assert_eq!(event.event_type, EVENT_CARD_REPLIED);
    assert_eq!(event.event_type, "card_replied");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:51:00.000Z");
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(
        event.payload,
        CardRepliedPayload {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            message_id: "0190d8f0-0000-7000-8000-000000000104".to_string(),
            status: CardStatus::Open,
        }
    );
}

#[test]
fn card_read_event_fixture_round_trips_and_matches_literals() {
    let event: CardReadEvent = assert_canonical_round_trip("card_read_event.json");
    assert_eq!(event.seq, sequence(5));
    assert_eq!(event.event_type, EVENT_CARD_READ);
    assert_eq!(event.event_type, "card_read");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:52:00.000Z");
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(
        event.payload,
        CardReadPayload {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            status: CardStatus::Open,
        }
    );
}

#[test]
fn wake_card_replied_fixture_round_trips_and_matches_literals() {
    let wake: Wake = assert_canonical_round_trip("wake_card_replied.json");
    assert_eq!(wake.id, "0190d8f0-0000-7000-8000-000000000202");
    assert_eq!(wake.recipient, WakeRecipient::Mind);
    assert_eq!(wake.kind, WakeKind::CardReplied);
    assert_eq!(wake.status, WakeStatus::Pending);
    assert_eq!(wake.batch_id, None);
    assert_eq!(wake.created_at, "2026-12-16T16:51:00.000Z");
    assert_eq!(wake.delivered_at, None);
    assert_eq!(wake.acknowledged_at, None);
    assert_eq!(
        wake.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        wake.payload,
        WakePayload::CardReplied(CardRepliedWakePayload {
            card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
            message_id: "0190d8f0-0000-7000-8000-000000000104".to_string(),
            author: CardAuthor::Host,
        })
    );
    assert_eq!(
        serde_json::to_string(&wake.payload).expect("wake payload must encode"),
        r#"{"type":"card_replied","content":{"cardId":"0190d8f0-0000-7000-8000-000000000101","messageId":"0190d8f0-0000-7000-8000-000000000104","author":"host"}}"#
    );
    let value = fixture_value("wake_card_replied.json");
    let content = value["payload"]["content"]
        .as_object()
        .expect("wake payload content is an object");
    for forbidden in ["body", "thread", "evidence"] {
        assert!(
            !content.contains_key(forbidden),
            "wake card_replied {}",
            forbidden
        );
    }
}

#[test]
fn generic_event_decodes_card_replied_fixture_preserving_payload() {
    let event: CardRepliedEvent = decode_fixture("card_replied_event.json");
    let generic: Event = decode_fixture("card_replied_event.json");
    assert_eq!(generic.seq, sequence(4));
    assert_eq!(generic.event_type, EVENT_CARD_REPLIED);
    assert_eq!(generic.event_type, "card_replied");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:51:00.000Z");
    assert_eq!(generic.refs, event.refs);

    let payload = EventPayload::from_card_replied(
        &event.payload.card_id,
        &event.payload.message_id,
        event.payload.status,
    );
    assert_eq!(payload.fields.len(), 3);
    assert_eq!(
        payload.fields.get("cardId"),
        Some(&serde_json::Value::String(event.payload.card_id.clone()))
    );
    assert_eq!(
        payload.fields.get("messageId"),
        Some(&serde_json::Value::String(event.payload.message_id.clone()))
    );
    assert_eq!(
        payload.fields.get("status"),
        Some(&serde_json::Value::String("open".to_string()))
    );
    assert_eq!(generic.payload, payload);
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("card_replied_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn generic_event_decodes_card_read_fixture_preserving_payload() {
    let event: CardReadEvent = decode_fixture("card_read_event.json");
    let generic: Event = decode_fixture("card_read_event.json");
    assert_eq!(generic.seq, sequence(5));
    assert_eq!(generic.event_type, EVENT_CARD_READ);
    assert_eq!(generic.event_type, "card_read");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:52:00.000Z");
    assert_eq!(generic.refs, event.refs);

    let payload = EventPayload::from_card_read(&event.payload.card_id, event.payload.status);
    assert_eq!(payload.fields.len(), 2);
    assert_eq!(
        payload.fields.get("cardId"),
        Some(&serde_json::Value::String(event.payload.card_id.clone()))
    );
    assert_eq!(
        payload.fields.get("status"),
        Some(&serde_json::Value::String("open".to_string()))
    );
    assert_eq!(generic.payload, payload);
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("card_read_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn activity_visible_event_types_match_visible_card_event_fixtures() {
    assert_eq!(
        ACTIVITY_VISIBLE_EVENT_TYPES,
        &[
            EVENT_CARD_CREATED,
            EVENT_CARD_ANSWERED,
            EVENT_CARD_WITHDRAWN,
            EVENT_TURN_CUTOFF_OPENED,
            EVENT_TURN_CUTOFF_RESOLVED,
            EVENT_TURN_CUTOFF_DISMISSED
        ]
    );

    let visible_types: BTreeSet<String> = [
        "card_created_event.json",
        "card_answered_event.json",
        "card_withdrawn_event.json",
        "turn_cutoff_opened_event.json",
        "turn_cutoff_resolved_event.json",
        "turn_cutoff_dismissed_event.json",
    ]
    .into_iter()
    .map(|name| decode_fixture::<Event>(name).event_type)
    .collect();
    let declared_types: BTreeSet<&str> = ACTIVITY_VISIBLE_EVENT_TYPES.iter().copied().collect();
    let fixture_types: BTreeSet<&str> = visible_types.iter().map(String::as_str).collect();
    assert_eq!(declared_types, fixture_types);

    for name in [
        "card_revised_event.json",
        "card_replied_event.json",
        "card_read_event.json",
        "hub_name_set_event.json",
        "model_role_changed_event.json",
        "model_role_changed_cleared_event.json",
        "provider_status_changed_event.json",
        "provider_status_changed_removed_event.json",
        "session_renewed_event.json",
        "session_renewed_resume_failure_event.json",
        "session_renewed_context_overflow_event.json",
        "usage_recorded_event.json",
        "usage_recorded_event_absent_optional.json",
    ] {
        let event_type = decode_fixture::<Event>(name).event_type;
        assert!(
            !ACTIVITY_VISIBLE_EVENT_TYPES.contains(&event_type.as_str()),
            "{name} must stay out of Activity"
        );
    }
}

#[test]
fn card_reply_and_read_wire_types_tolerate_unknown_fields_on_decode() {
    let mut message_value = fixture_value("card_message.json");
    message_value["futureMessageField"] = serde_json::json!(true);
    let message: CardMessage =
        serde_json::from_value(message_value).expect("unknown card message fields must be ignored");
    assert_eq!(message, decode_fixture::<CardMessage>("card_message.json"));

    let mut response_value = fixture_value("card_messages_response.json");
    response_value["futureResponseField"] = serde_json::json!(true);
    response_value["messages"][0]["futureMessageField"] = serde_json::json!("ignored");
    let response: CardMessagesResponse = serde_json::from_value(response_value)
        .expect("unknown card messages response fields must be ignored");
    assert_eq!(
        response,
        decode_fixture::<CardMessagesResponse>("card_messages_response.json")
    );

    let mut reply_command_value = fixture_value("reply_to_card_command.json");
    reply_command_value["futureRequestField"] = serde_json::json!(true);
    reply_command_value["command"]["futureCommandField"] = serde_json::json!("ignored");
    reply_command_value["command"]["content"]["futureContentField"] = serde_json::json!(1);
    let reply_command: CommandRequest = serde_json::from_value(reply_command_value)
        .expect("unknown reply_to_card command fields must be ignored");
    assert_eq!(
        reply_command,
        decode_fixture::<CommandRequest>("reply_to_card_command.json")
    );

    let mut read_command_value = fixture_value("mark_card_read_command.json");
    read_command_value["futureRequestField"] = serde_json::json!(true);
    read_command_value["command"]["content"]["futureContentField"] = serde_json::json!(1);
    let read_command: CommandRequest = serde_json::from_value(read_command_value)
        .expect("unknown mark_card_read command fields must be ignored");
    assert_eq!(
        read_command,
        decode_fixture::<CommandRequest>("mark_card_read_command.json")
    );

    let mut reply_response_value = fixture_value("card_replied_response.json");
    reply_response_value["futureResponseField"] = serde_json::json!(true);
    reply_response_value["result"]["futureResultField"] = serde_json::json!("ignored");
    reply_response_value["result"]["content"]["futureContentField"] = serde_json::json!(1);
    let reply_response: CommandResponse = serde_json::from_value(reply_response_value)
        .expect("unknown card_replied response fields must be ignored");
    assert_eq!(
        reply_response,
        decode_fixture::<CommandResponse>("card_replied_response.json")
    );

    let mut read_response_value = fixture_value("card_read_response.json");
    read_response_value["futureResponseField"] = serde_json::json!(true);
    read_response_value["result"]["content"]["futureContentField"] = serde_json::json!(1);
    let read_response: CommandResponse = serde_json::from_value(read_response_value)
        .expect("unknown card_read response fields must be ignored");
    assert_eq!(
        read_response,
        decode_fixture::<CommandResponse>("card_read_response.json")
    );

    let mut replied_event_value = fixture_value("card_replied_event.json");
    replied_event_value["futureEventField"] = serde_json::json!(true);
    replied_event_value["actor"]["futureActorField"] = serde_json::json!("ignored");
    replied_event_value["refs"]["futureRefId"] = serde_json::json!("ignored");
    replied_event_value["payload"]["futurePayloadField"] = serde_json::json!(true);
    let replied_event: CardRepliedEvent = serde_json::from_value(replied_event_value)
        .expect("unknown card_replied event fields must be ignored");
    assert_eq!(
        replied_event,
        decode_fixture::<CardRepliedEvent>("card_replied_event.json")
    );

    let mut read_event_value = fixture_value("card_read_event.json");
    read_event_value["futureEventField"] = serde_json::json!(true);
    read_event_value["payload"]["futurePayloadField"] = serde_json::json!(true);
    let read_event: CardReadEvent = serde_json::from_value(read_event_value)
        .expect("unknown card_read event fields must be ignored");
    assert_eq!(
        read_event,
        decode_fixture::<CardReadEvent>("card_read_event.json")
    );

    let mut wake_value = fixture_value("wake_card_replied.json");
    wake_value["futureWakeField"] = serde_json::json!(true);
    wake_value["payload"]["futurePayloadField"] = serde_json::json!("ignored");
    wake_value["payload"]["content"]["futureContentField"] = serde_json::json!(42);
    let wake: Wake =
        serde_json::from_value(wake_value).expect("unknown wake fields must be ignored");
    assert_eq!(wake, decode_fixture::<Wake>("wake_card_replied.json"));
}

#[test]
fn session_user_message_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_user_message.json");
    assert_eq!(
        event,
        SessionEvent::UserMessage(SessionUserMessage {
            message_id: "0190d8f0-0000-7000-8000-000000000301".to_string(),
            text: "Summarize the current task status.".to_string(),
            steering: false,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "user_message");
    assert!(value.get("content").is_some());
    assert!(value.get("payload").is_none());
}

#[test]
fn session_model_changed_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_model_changed.json");
    assert_eq!(
        event,
        SessionEvent::ModelChanged(SessionModelChanged {
            provider: Provider::Deepseek,
            model_id: "deepseek-v4-flash".to_string(),
            thinking_level: None,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "model_changed");
    assert_eq!(value["content"]["provider"], "deepseek");
    assert_eq!(value["content"]["modelId"], "deepseek-v4-flash");
    assert!(value["content"].get("thinkingLevel").is_none());
    assert!(!read_fixture("session_model_changed.json").contains("thinkingLevel"));
}

#[test]
fn session_model_changed_thinking_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_model_changed_thinking.json");
    assert_eq!(
        event,
        SessionEvent::ModelChanged(SessionModelChanged {
            provider: Provider::Deepseek,
            model_id: "deepseek-v4-flash".to_string(),
            thinking_level: Some(ThinkingLevel::Low),
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "model_changed");
    assert_eq!(value["content"]["provider"], "deepseek");
    assert_eq!(value["content"]["modelId"], "deepseek-v4-flash");
    assert_eq!(value["content"]["thinkingLevel"], "low");
}

#[test]
fn session_notice_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_notice.json");
    assert_eq!(
        event,
        SessionEvent::Notice(SessionNotice {
            level: NoticeLevel::Warning,
            message: "Context compaction is approaching.".to_string(),
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "notice");
    assert_eq!(value["content"]["level"], "warning");
}

#[test]
fn session_enums_map_between_variant_and_wire_string() {
    let providers = [
        (Provider::Deepseek, "deepseek"),
        (Provider::Zai, "zai"),
        (Provider::LocalJev, "local_jev"),
    ];
    for (variant, wire) in providers {
        assert_eq!(variant.as_str(), wire);
        assert_eq!(Provider::parse(wire), Some(variant));
        assert_eq!(wire.parse::<Provider>(), Ok(variant));
        let value = serde_json::to_value(variant).expect("provider must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: Provider = serde_json::from_value(value).expect("provider must deserialize");
        assert_eq!(decoded, variant);
    }
    assert_eq!(Provider::parse("future_provider"), None);
    assert!("future_provider".parse::<Provider>().is_err());
    assert!(Provider::Deepseek.is_chat());
    assert!(Provider::Zai.is_chat());
    assert!(!Provider::LocalJev.is_chat());

    let origins = [
        (ToolOrigin::BuiltIn, "built_in"),
        (ToolOrigin::Host, "host"),
    ];
    for (variant, wire) in origins {
        let value = serde_json::to_value(variant).expect("origin must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ToolOrigin = serde_json::from_value(value).expect("origin must deserialize");
        assert_eq!(decoded, variant);
    }

    let levels = [
        (NoticeLevel::Info, "info"),
        (NoticeLevel::Warning, "warning"),
        (NoticeLevel::Error, "error"),
    ];
    for (variant, wire) in levels {
        let value = serde_json::to_value(variant).expect("level must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: NoticeLevel = serde_json::from_value(value).expect("level must deserialize");
        assert_eq!(decoded, variant);
    }

    let states = [
        (SessionStatusState::Idle, "idle"),
        (SessionStatusState::Busy, "busy"),
        (SessionStatusState::Compacting, "compacting"),
        (SessionStatusState::Exited, "exited"),
    ];
    for (variant, wire) in states {
        let value = serde_json::to_value(variant).expect("state must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: SessionStatusState =
            serde_json::from_value(value).expect("state must deserialize");
        assert_eq!(decoded, variant);
    }
}

#[test]
fn session_event_ignores_unknown_fields_and_rejects_unknown_tags() {
    let mut value = fixture_value("session_user_message.json");
    value["futureEventField"] = serde_json::json!(true);
    value["content"]["futureContentField"] = serde_json::json!({"ignored": true});
    let decoded: SessionEvent =
        serde_json::from_value(value).expect("unknown session event fields must be ignored");
    assert_eq!(
        decoded,
        decode_fixture::<SessionEvent>("session_user_message.json")
    );

    for invalid in [
        r#"{"type":"future_event","content":{}}"#,
        r#"{"type":"message_end","content":{}}"#,
        r#"{"type":"tool_execution_start","content":{}}"#,
        r#"{"content":{},"type":"agent_start"}"#,
        r#"{"type":1,"content":{}}"#,
        r#"{}"#,
    ] {
        assert!(
            serde_json::from_str::<SessionEvent>(invalid).is_err(),
            "unknown or malformed session event must fail: {invalid}"
        );
    }
}

fn u53(value: u64) -> U53 {
    U53::try_from(value).expect("value fits in 53 bits")
}

#[test]
fn session_assistant_message_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_assistant_message.json");
    let expected = SessionEvent::AssistantMessage(SessionAssistantMessage {
        message_id: "0190d8f0-0000-7000-8000-000000000302".to_string(),
        blocks: vec![
            AssistantBlock::Text(SessionTextBlock {
                text: "I reviewed the failing test.".to_string(),
            }),
            AssistantBlock::Thinking(SessionThinkingBlock {
                thinking: "First check the fixture bytes.".to_string(),
            }),
        ],
        stop_reason: "stop".to_string(),
        usage: Some(SessionUsage {
            input_tokens: u53(1200),
            output_tokens: u53(340),
            cache_read_tokens: u53(100),
            cache_write_tokens: u53(50),
            total_tokens: u53(1690),
            reasoning_tokens: Some(u53(80)),
            context_tokens: Some(u53(2048)),
            cost_input_usd: Some(0.0012),
            cost_output_usd: Some(0.0034),
            cost_cache_read_usd: Some(0.0001),
            cost_cache_write_usd: Some(0.0002),
            cost_total_usd: Some(0.0049),
        }),
    });
    assert_eq!(event, expected);
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "assistant_message");
    assert_eq!(
        value["content"]["messageId"],
        "0190d8f0-0000-7000-8000-000000000302"
    );
    assert_eq!(value["content"]["stopReason"], "stop");
    assert_eq!(value["content"]["blocks"][0]["type"], "text");
    assert_eq!(
        value["content"]["blocks"][0]["content"]["text"],
        "I reviewed the failing test."
    );
    assert_eq!(value["content"]["blocks"][1]["type"], "thinking");
    assert_eq!(
        value["content"]["blocks"][1]["content"]["thinking"],
        "First check the fixture bytes."
    );
    assert_eq!(value["content"]["usage"]["costTotalUsd"], 0.0049);
}

#[test]
fn session_usage_without_cost_keeps_optional_fields_absent() {
    let event: SessionEvent =
        assert_canonical_round_trip("session_assistant_message_usage_without_cost.json");
    let SessionEvent::AssistantMessage(message) = &event else {
        panic!("fixture must decode as assistant_message");
    };
    let usage = message.usage.as_ref().expect("fixture carries usage");
    assert_eq!(usage.input_tokens, 100_u64);
    assert_eq!(usage.output_tokens, 25_u64);
    assert_eq!(usage.cache_read_tokens, 0_u64);
    assert_eq!(usage.cache_write_tokens, 0_u64);
    assert_eq!(usage.total_tokens, 125_u64);
    assert_eq!(usage.reasoning_tokens, None);
    assert_eq!(usage.context_tokens, None);
    assert_eq!(usage.cost_input_usd, None);
    assert_eq!(usage.cost_output_usd, None);
    assert_eq!(usage.cost_cache_read_usd, None);
    assert_eq!(usage.cost_cache_write_usd, None);
    assert_eq!(usage.cost_total_usd, None);

    let value = serde_json::to_value(&event).expect("event must serialize");
    let usage_value = &value["content"]["usage"];
    assert!(usage_value.get("reasoningTokens").is_none());
    assert!(usage_value.get("contextTokens").is_none());
    assert!(usage_value.get("costInputUsd").is_none());
    assert!(usage_value.get("costOutputUsd").is_none());
    assert!(usage_value.get("costCacheReadUsd").is_none());
    assert!(usage_value.get("costCacheWriteUsd").is_none());
    assert!(usage_value.get("costTotalUsd").is_none());
    assert!(!read_fixture("session_assistant_message_usage_without_cost.json").contains("cost"));
}

#[test]
fn session_assistant_message_without_usage_omits_usage_key() {
    let event: SessionEvent =
        assert_canonical_round_trip("session_assistant_message_without_usage.json");
    let SessionEvent::AssistantMessage(message) = &event else {
        panic!("fixture must decode as assistant_message");
    };
    assert_eq!(message.usage, None);
    assert_eq!(message.blocks.len(), 2);
    assert_eq!(
        message.blocks[0],
        AssistantBlock::Thinking(SessionThinkingBlock {
            thinking: "Drafting the response.".to_string(),
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert!(value["content"].get("usage").is_none());
}

#[test]
fn session_usage_preserves_explicit_zero_cost_and_requires_token_fields() {
    let wire = r#"{"content":{"blocks":[],"messageId":"0190d8f0-0000-7000-8000-000000000305","stopReason":"stop","usage":{"cacheReadTokens":0,"cacheWriteTokens":0,"costTotalUsd":0,"inputTokens":0,"outputTokens":0,"totalTokens":0}},"type":"assistant_message"}"#;
    let event: SessionEvent = serde_json::from_str(wire).expect("explicit zero usage must decode");
    let SessionEvent::AssistantMessage(message) = event else {
        panic!("must decode as assistant_message");
    };
    let usage = message.usage.expect("usage present");
    assert_eq!(usage.cost_total_usd, Some(0.0));
    assert_eq!(usage.cost_input_usd, None);
    let encoded = serde_json::to_string(&usage).expect("usage must serialize");
    assert!(encoded.contains(r#""costTotalUsd":0.0"#));
    assert!(!encoded.contains("costInputUsd"));

    let missing_required = r#"{"content":{"blocks":[],"messageId":"0190d8f0-0000-7000-8000-000000000306","stopReason":"stop","usage":{"cacheReadTokens":0,"cacheWriteTokens":0,"inputTokens":0,"outputTokens":0}},"type":"assistant_message"}"#;
    assert!(
        serde_json::from_str::<SessionEvent>(missing_required).is_err(),
        "usage without totalTokens must fail"
    );
}

#[test]
fn session_tool_call_started_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_tool_call_started.json");
    assert_eq!(
        event,
        SessionEvent::ToolCallStarted(SessionToolCallStarted {
            tool_call_id: "0190d8f0-0000-7000-8000-000000000401".to_string(),
            tool_name: "read".to_string(),
            arguments_json: r#"{"path":"crates/tessik-contract/src/lib.rs"}"#.to_string(),
            origin: ToolOrigin::BuiltIn,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "tool_call_started");
    assert_eq!(value["content"]["origin"], "built_in");
    assert!(value["content"].get("truncated").is_none());
    let arguments: serde_json::Value =
        serde_json::from_str(value["content"]["argumentsJson"].as_str().expect("string"))
            .expect("argumentsJson is JSON");
    assert_eq!(arguments["path"], "crates/tessik-contract/src/lib.rs");
}

#[test]
fn session_tool_call_started_truncated_fixture_uses_typed_marker() {
    let event: SessionEvent =
        assert_canonical_round_trip("session_tool_call_started_truncated.json");
    let SessionEvent::ToolCallStarted(started) = &event else {
        panic!("fixture must decode as tool_call_started");
    };
    assert_eq!(started.tool_call_id, "0190d8f0-0000-7000-8000-000000000402");
    assert_eq!(started.tool_name, "edit");
    assert_eq!(started.origin, ToolOrigin::BuiltIn);
    let marker: SessionTruncationMarker =
        serde_json::from_str(&started.arguments_json).expect("argumentsJson is a typed marker");
    assert_eq!(
        marker,
        SessionTruncationMarker {
            truncated: true,
            limit_bytes: u53(262_144),
            original_bytes: u53(524_288),
        }
    );
    assert_eq!(started.arguments_json, marker.to_json_string());
    assert!(
        marker.original_bytes > u53(262_144),
        "truncated fixture original bytes must exceed the cap"
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert!(value["content"].get("truncated").is_none());
}

#[test]
fn session_tool_call_finished_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_tool_call_finished.json");
    assert_eq!(
        event,
        SessionEvent::ToolCallFinished(SessionToolCallFinished {
            tool_call_id: "0190d8f0-0000-7000-8000-000000000401".to_string(),
            tool_name: "read".to_string(),
            is_error: false,
            result_json: r#"{"bytes":42,"path":"README.md"}"#.to_string(),
            truncated: false,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "tool_call_finished");
    assert_eq!(value["content"]["truncated"], false);
    let result: serde_json::Value =
        serde_json::from_str(value["content"]["resultJson"].as_str().expect("string"))
            .expect("resultJson is JSON");
    assert_eq!(result["path"], "README.md");
    assert!(
        serde_json::from_str::<SessionTruncationMarker>(
            value["content"]["resultJson"].as_str().expect("string")
        )
        .is_err()
    );
}

#[test]
fn session_tool_call_finished_truncated_fixture_uses_typed_marker() {
    let event: SessionEvent =
        assert_canonical_round_trip("session_tool_call_finished_truncated.json");
    assert_eq!(
        event,
        SessionEvent::ToolCallFinished(SessionToolCallFinished {
            tool_call_id: "0190d8f0-0000-7000-8000-000000000403".to_string(),
            tool_name: "bash".to_string(),
            is_error: false,
            result_json: r#"{"limitBytes":262144,"originalBytes":1048576,"truncated":true}"#
                .to_string(),
            truncated: true,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["content"]["truncated"], true);
    let marker: SessionTruncationMarker =
        serde_json::from_str(value["content"]["resultJson"].as_str().expect("string"))
            .expect("resultJson is a typed marker");
    assert!(marker.truncated);
    assert_eq!(marker.limit_bytes, 262_144_u64);
    assert_eq!(marker.original_bytes, 1_048_576_u64);
}

#[test]
fn session_truncation_constants_and_marker_shape_match_contract() {
    assert_eq!(SESSION_ARGUMENTS_JSON_MAX_BYTES, 262_144);
    assert_eq!(SESSION_RESULT_JSON_MAX_BYTES, 262_144);
    assert_eq!(SESSION_ERROR_MESSAGE_MAX_BYTES, 4_096);

    let marker = SessionTruncationMarker {
        truncated: true,
        limit_bytes: u53(262_144),
        original_bytes: u53(524_288),
    };
    let expected = r#"{"limitBytes":262144,"originalBytes":524288,"truncated":true}"#;
    assert_eq!(marker.to_json_string(), expected);
    let value = serde_json::to_value(marker).expect("marker must serialize");
    assert_eq!(value["limitBytes"], 262_144);
    assert_eq!(value["originalBytes"], 524_288);
    assert_eq!(value["truncated"], true);
    assert!(
        serde_json::from_value::<SessionTruncationMarker>(value)
            .expect("marker must deserialize")
            .truncated
    );
}

#[test]
fn session_turn_failed_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_turn_failed.json");
    assert_eq!(
        event,
        SessionEvent::TurnFailed(SessionTurnFailed {
            message_id: Some("0190d8f0-0000-7000-8000-000000000501".to_string()),
            stop_reason: "error".to_string(),
            error_status: Some(429),
            error_id: Some(u53(64)),
            retryable: Some(true),
            error_message: Some("provider rejected request for key [redacted]".to_string()),
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "turn_failed");
    assert_eq!(value["content"]["errorStatus"], 429);
    assert_eq!(value["content"]["errorId"], 64);
    assert_eq!(value["content"]["retryable"], true);
    assert!(
        value["content"]["errorMessage"]
            .as_str()
            .expect("errorMessage string")
            .contains("[redacted]")
    );
}

#[test]
fn session_turn_failed_minimal_fixture_preserves_absent_optionals() {
    let event: SessionEvent = assert_canonical_round_trip("session_turn_failed_minimal.json");
    assert_eq!(
        event,
        SessionEvent::TurnFailed(SessionTurnFailed {
            message_id: None,
            stop_reason: "error".to_string(),
            error_status: None,
            error_id: None,
            retryable: None,
            error_message: None,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    let content = value["content"].as_object().expect("content object");
    assert_eq!(content.len(), 1);
    assert_eq!(content.get("stopReason"), Some(&serde_json::json!("error")));
    for absent in [
        "messageId",
        "errorStatus",
        "errorId",
        "retryable",
        "errorMessage",
    ] {
        assert!(content.get(absent).is_none(), "{absent} must be absent");
    }
}

#[test]
fn session_context_compacted_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_context_compacted.json");
    assert_eq!(
        event,
        SessionEvent::ContextCompacted(SessionContextCompacted {
            reason: Some("context_threshold".to_string()),
            action: Some("compact".to_string()),
            tokens_before: Some(u53(240_000)),
            tokens_after: Some(u53(96_000)),
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "context_compacted");
    assert_eq!(value["content"]["action"], "compact");
    assert_eq!(value["content"]["reason"], "context_threshold");
    assert_eq!(value["content"]["tokensBefore"], 240_000);
    assert_eq!(value["content"]["tokensAfter"], 96_000);
}

#[test]
fn session_context_compacted_minimal_fixture_preserves_absent_optionals() {
    let event: SessionEvent = assert_canonical_round_trip("session_context_compacted_minimal.json");
    assert_eq!(
        event,
        SessionEvent::ContextCompacted(SessionContextCompacted {
            reason: None,
            action: None,
            tokens_before: None,
            tokens_after: None,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["content"], serde_json::json!({}));
    for absent in ["reason", "action", "tokensBefore", "tokensAfter"] {
        assert!(
            value["content"].get(absent).is_none(),
            "{absent} must be absent"
        );
    }
}

#[test]
fn session_delta_fixtures_round_trip_and_match_literals() {
    let assistant: SessionEvent = assert_canonical_round_trip("session_assistant_delta.json");
    assert_eq!(
        assistant,
        SessionEvent::AssistantDelta(SessionDelta {
            message_id: "0190d8f0-0000-7000-8000-000000000601".to_string(),
            delta: "The test ".to_string(),
        })
    );
    let value = serde_json::to_value(&assistant).expect("event must serialize");
    assert_eq!(value["type"], "assistant_delta");
    assert_eq!(value["content"]["delta"], "The test ");

    let thinking: SessionEvent = assert_canonical_round_trip("session_thinking_delta.json");
    assert_eq!(
        thinking,
        SessionEvent::ThinkingDelta(SessionDelta {
            message_id: "0190d8f0-0000-7000-8000-000000000602".to_string(),
            delta: "Check the contract ".to_string(),
        })
    );
    let value = serde_json::to_value(&thinking).expect("event must serialize");
    assert_eq!(value["type"], "thinking_delta");
    assert_eq!(value["content"]["delta"], "Check the contract ");
}

#[test]
fn session_steering_updated_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_steering_updated.json");
    assert_eq!(
        event,
        SessionEvent::SteeringUpdated(SessionSteeringUpdated {
            queued_steering: 0,
            queued_follow_up: 2,
            live_steered: 1,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "steering_updated");
    assert_eq!(value["content"]["queuedSteering"], 0);
    assert_eq!(value["content"]["queuedFollowUp"], 2);
    assert_eq!(value["content"]["liveSteered"], 1);
}

#[test]
fn session_status_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_status.json");
    assert_eq!(
        event,
        SessionEvent::SessionStatus(SessionStatusPayload {
            state: SessionStatusState::Busy,
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "session_status");
    assert_eq!(value["content"]["state"], "busy");
}

#[test]
fn session_process_exited_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_process_exited.json");
    assert_eq!(
        event,
        SessionEvent::ProcessExited(SessionProcessExited { exit_code: Some(7) })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "process_exited");
    assert_eq!(value["content"]["exitCode"], 7);
    assert!(value.get("payload").is_none());
}

#[test]
fn session_process_exited_without_exit_code_fixture_omits_exit_code() {
    let event: SessionEvent =
        assert_canonical_round_trip("session_process_exited_without_exit_code.json");
    assert_eq!(
        event,
        SessionEvent::ProcessExited(SessionProcessExited { exit_code: None })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "process_exited");
    assert_eq!(value["content"], serde_json::json!({}));
    assert!(
        value["content"].get("exitCode").is_none(),
        "absent exitCode must stay absent"
    );
}

#[test]
fn session_snapshot_fixture_round_trips_and_matches_literals() {
    let event: SessionEvent = assert_canonical_round_trip("session_snapshot.json");
    assert_eq!(
        event,
        SessionEvent::SessionSnapshot(SessionSnapshotPayload {
            state: SessionStatusState::Busy,
            active_message: Some(SessionActiveMessage {
                message_id: "0190d8f0-0000-7000-8000-000000000701".to_string(),
                blocks: vec![AssistantBlock::Text(SessionTextBlock {
                    text: "Working on the task.".to_string(),
                })],
            }),
            pending_tools: vec![SessionPendingTool {
                tool_call_id: "0190d8f0-0000-7000-8000-000000000702".to_string(),
                tool_name: "bash".to_string(),
            }],
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "session_snapshot");
    assert_eq!(
        value["content"]["activeMessage"]["messageId"],
        "0190d8f0-0000-7000-8000-000000000701"
    );
    assert_eq!(value["content"]["pendingTools"][0]["toolName"], "bash");
    assert_eq!(value["content"]["state"], "busy");
}

#[test]
fn session_snapshot_idle_fixture_omits_active_message_and_empty_tools() {
    let event: SessionEvent = assert_canonical_round_trip("session_snapshot_idle.json");
    assert_eq!(
        event,
        SessionEvent::SessionSnapshot(SessionSnapshotPayload {
            state: SessionStatusState::Idle,
            active_message: None,
            pending_tools: Vec::new(),
        })
    );
    let value = serde_json::to_value(&event).expect("event must serialize");
    assert_eq!(value["type"], "session_snapshot");
    assert_eq!(value["content"]["state"], "idle");
    assert_eq!(value["content"]["pendingTools"], serde_json::json!([]));
    assert!(value["content"].get("activeMessage").is_none());
}

const SESSION_FIXTURE_NAMES: [&str; 23] = [
    "session_user_message.json",
    "session_assistant_message.json",
    "session_assistant_message_usage_without_cost.json",
    "session_assistant_message_without_usage.json",
    "session_tool_call_started.json",
    "session_tool_call_started_truncated.json",
    "session_tool_call_finished.json",
    "session_tool_call_finished_truncated.json",
    "session_turn_failed.json",
    "session_turn_failed_minimal.json",
    "session_context_compacted.json",
    "session_context_compacted_minimal.json",
    "session_model_changed.json",
    "session_model_changed_thinking.json",
    "session_notice.json",
    "session_assistant_delta.json",
    "session_thinking_delta.json",
    "session_steering_updated.json",
    "session_status.json",
    "session_process_exited.json",
    "session_process_exited_without_exit_code.json",
    "session_snapshot.json",
    "session_snapshot_idle.json",
];

#[test]
fn every_session_fixture_round_trips_and_ignores_unknown_fields() {
    for name in SESSION_FIXTURE_NAMES {
        let event: SessionEvent = assert_canonical_round_trip(name);
        let encoded = serde_json::to_value(&event).expect("event must serialize");
        let object = encoded.as_object().expect("event is a JSON object");
        assert_eq!(object.len(), 2, "{name} must carry only type and content");
        assert!(object.get("type").is_some(), "{name} must carry type");
        assert!(object.get("content").is_some(), "{name} must carry content");
        assert!(
            object.get("payload").is_none(),
            "{name} must not nest payload"
        );

        let mut value = fixture_value(name);
        value["futureEventField"] = serde_json::json!(true);
        if let Some(content) = value.get_mut("content").and_then(|v| v.as_object_mut()) {
            content.insert(
                "futureContentField".to_string(),
                serde_json::json!({"ignored": true}),
            );
        }
        let decoded: SessionEvent = serde_json::from_value(value)
            .unwrap_or_else(|error| panic!("{name} must ignore unknown fields: {error}"));
        assert_eq!(decoded, decode_fixture::<SessionEvent>(name));
    }
}

const CUTOFF_ID: &str = "0190d8f0-0000-7000-8000-000000000901";
const CUTOFF_SESSION_ID: &str = "0190d8f0-0000-7000-8000-000000000902";
const CUTOFF_FAILED_MESSAGE_ID: &str = "0190d8f0-0000-7000-8000-000000000911";
const CUTOFF_CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000913";

fn rate_limited_opened_payload() -> TurnCutoffOpenedPayload {
    TurnCutoffOpenedPayload {
        cutoff_id: CUTOFF_ID.to_string(),
        session_id: CUTOFF_SESSION_ID.to_string(),
        kind: CutoffKind::RateLimited,
        status: TurnCutoffStatus::Open,
        stop_reason: "error".to_string(),
        error_status: Some(429),
        error_id: Some(u53(524_288)),
        retryable: Some(true),
        failed_message_id: Some(CUTOFF_FAILED_MESSAGE_ID.to_string()),
        card_id: Some(CUTOFF_CARD_ID.to_string()),
    }
}

fn resolved_cutoff_payload() -> TurnCutoffResolvedPayload {
    TurnCutoffResolvedPayload {
        cutoff_id: CUTOFF_ID.to_string(),
        session_id: CUTOFF_SESSION_ID.to_string(),
        kind: CutoffKind::RateLimited,
        status: TurnCutoffStatus::Resolved,
    }
}

fn dismissed_cutoff_payload() -> TurnCutoffDismissedPayload {
    TurnCutoffDismissedPayload {
        cutoff_id: CUTOFF_ID.to_string(),
        session_id: CUTOFF_SESSION_ID.to_string(),
        kind: CutoffKind::RateLimited,
        status: TurnCutoffStatus::Dismissed,
    }
}

#[test]
fn turn_cutoff_fixture_round_trips_and_matches_literals() {
    let cutoff: TurnCutoff = assert_canonical_round_trip("turn_cutoff.json");
    assert_eq!(cutoff.id, CUTOFF_ID);
    assert_eq!(cutoff.session_id, CUTOFF_SESSION_ID);
    assert_eq!(
        cutoff.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        cutoff.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(cutoff.drone_id, None);
    assert_eq!(cutoff.kind, CutoffKind::RateLimited);
    assert_eq!(cutoff.stop_reason, "error");
    assert_eq!(cutoff.error_status, Some(429));
    assert_eq!(cutoff.error_id, Some(u53(524_288)));
    assert_eq!(cutoff.retryable, Some(true));
    assert_eq!(
        cutoff.failed_message_id.as_deref(),
        Some(CUTOFF_FAILED_MESSAGE_ID)
    );
    assert_eq!(cutoff.card_id.as_deref(), Some(CUTOFF_CARD_ID));
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(cutoff.created_at, "2026-12-16T16:56:00.000Z");
    assert_eq!(cutoff.resolved_at, None);
}

#[test]
fn cutoff_wire_values_round_trip() {
    let kinds = [
        (CutoffKind::AuthMissing, "auth_missing"),
        (CutoffKind::AuthRejected, "auth_rejected"),
        (CutoffKind::RateLimited, "rate_limited"),
        (CutoffKind::ContextOverflow, "context_overflow"),
        (CutoffKind::NetworkTransient, "network_transient"),
        (CutoffKind::Unknown, "unknown"),
    ];
    for (kind, wire) in kinds {
        assert_eq!(kind.as_str(), wire);
        assert_eq!(CutoffKind::parse(wire), Some(kind));
        assert_eq!(wire.parse::<CutoffKind>(), Ok(kind));
        let value = serde_json::to_value(kind).expect("kind must encode");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: CutoffKind = serde_json::from_value(value).expect("kind must decode");
        assert_eq!(decoded, kind);
    }
    assert_eq!(CutoffKind::parse("future_kind"), None);
    assert!("future_kind".parse::<CutoffKind>().is_err());

    let statuses = [
        (TurnCutoffStatus::Open, "open"),
        (TurnCutoffStatus::Resolved, "resolved"),
        (TurnCutoffStatus::Dismissed, "dismissed"),
    ];
    for (status, wire) in statuses {
        assert_eq!(status.as_str(), wire);
        assert_eq!(TurnCutoffStatus::parse(wire), Some(status));
        assert_eq!(wire.parse::<TurnCutoffStatus>(), Ok(status));
        let value = serde_json::to_value(status).expect("status must encode");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: TurnCutoffStatus = serde_json::from_value(value).expect("status must decode");
        assert_eq!(decoded, status);
    }
    assert_eq!(TurnCutoffStatus::parse("future_status"), None);
    assert!("future_status".parse::<TurnCutoffStatus>().is_err());
}

#[test]
fn turn_cutoff_opened_event_fixture_round_trips_and_matches_literals() {
    let event: TurnCutoffOpenedEvent = assert_canonical_round_trip("turn_cutoff_opened_event.json");
    assert_eq!(event.seq, sequence(8));
    assert_eq!(event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(event.event_type, "turn_cutoff_opened");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:56:00.000Z");
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.drone_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000005")
    );
    assert_eq!(event.refs.session_id.as_deref(), Some(CUTOFF_SESSION_ID));
    assert_eq!(event.refs.card_id.as_deref(), Some(CUTOFF_CARD_ID));
    assert_eq!(event.payload, rate_limited_opened_payload());
}

#[test]
fn turn_cutoff_resolved_event_fixture_round_trips_and_matches_literals() {
    let event: TurnCutoffResolvedEvent =
        assert_canonical_round_trip("turn_cutoff_resolved_event.json");
    assert_eq!(event.seq, sequence(9));
    assert_eq!(event.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(event.event_type, "turn_cutoff_resolved");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:57:00.000Z");
    assert_eq!(event.payload, resolved_cutoff_payload());
}

#[test]
fn turn_cutoff_dismissed_event_fixture_round_trips_and_matches_literals() {
    let event: TurnCutoffDismissedEvent =
        assert_canonical_round_trip("turn_cutoff_dismissed_event.json");
    assert_eq!(event.seq, sequence(10));
    assert_eq!(event.event_type, EVENT_TURN_CUTOFF_DISMISSED);
    assert_eq!(event.event_type, "turn_cutoff_dismissed");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:58:00.000Z");
    assert_eq!(event.payload, dismissed_cutoff_payload());
}

#[test]
fn event_payload_from_turn_cutoff_events_produces_compact_fields() {
    let opened = EventPayload::from_turn_cutoff_opened(&rate_limited_opened_payload());
    assert_eq!(opened.fields.len(), 10);
    assert_eq!(
        serde_json::to_string(&opened).expect("payload must encode"),
        concat!(
            r#"{"cardId":"0190d8f0-0000-7000-8000-000000000913","#,
            r#""cutoffId":"0190d8f0-0000-7000-8000-000000000901","#,
            r#""errorId":524288,"errorStatus":429,"#,
            r#""failedMessageId":"0190d8f0-0000-7000-8000-000000000911","#,
            r#""kind":"rate_limited","retryable":true,"#,
            r#""sessionId":"0190d8f0-0000-7000-8000-000000000902","#,
            r#""status":"open","stopReason":"error"}"#
        )
    );

    let minimal = TurnCutoffOpenedPayload {
        cutoff_id: CUTOFF_ID.to_string(),
        session_id: CUTOFF_SESSION_ID.to_string(),
        kind: CutoffKind::AuthMissing,
        status: TurnCutoffStatus::Open,
        stop_reason: "error".to_string(),
        error_status: None,
        error_id: None,
        retryable: None,
        failed_message_id: None,
        card_id: None,
    };
    assert_eq!(
        serde_json::to_string(&EventPayload::from_turn_cutoff_opened(&minimal))
            .expect("payload must encode"),
        concat!(
            r#"{"cutoffId":"0190d8f0-0000-7000-8000-000000000901","#,
            r#""kind":"auth_missing","#,
            r#""sessionId":"0190d8f0-0000-7000-8000-000000000902","#,
            r#""status":"open","stopReason":"error"}"#
        )
    );

    assert_eq!(
        serde_json::to_string(&EventPayload::from_turn_cutoff_resolved(
            &resolved_cutoff_payload()
        ))
        .expect("payload must encode"),
        concat!(
            r#"{"cutoffId":"0190d8f0-0000-7000-8000-000000000901","#,
            r#""kind":"rate_limited","#,
            r#""sessionId":"0190d8f0-0000-7000-8000-000000000902","#,
            r#""status":"resolved"}"#
        )
    );

    assert_eq!(
        serde_json::to_string(&EventPayload::from_turn_cutoff_dismissed(
            &dismissed_cutoff_payload()
        ))
        .expect("payload must encode"),
        concat!(
            r#"{"cutoffId":"0190d8f0-0000-7000-8000-000000000901","#,
            r#""kind":"rate_limited","#,
            r#""sessionId":"0190d8f0-0000-7000-8000-000000000902","#,
            r#""status":"dismissed"}"#
        )
    );
}

#[test]
fn generic_event_decodes_turn_cutoff_fixtures_preserving_payload() {
    let opened: Event = decode_fixture("turn_cutoff_opened_event.json");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        opened.payload,
        EventPayload::from_turn_cutoff_opened(&rate_limited_opened_payload())
    );

    let resolved: Event = decode_fixture("turn_cutoff_resolved_event.json");
    assert_eq!(resolved.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(
        resolved.payload,
        EventPayload::from_turn_cutoff_resolved(&resolved_cutoff_payload())
    );

    let dismissed: Event = decode_fixture("turn_cutoff_dismissed_event.json");
    assert_eq!(dismissed.event_type, EVENT_TURN_CUTOFF_DISMISSED);
    assert_eq!(
        dismissed.payload,
        EventPayload::from_turn_cutoff_dismissed(&dismissed_cutoff_payload())
    );
}

#[test]
fn turn_cutoff_wire_types_tolerate_unknown_fields_on_decode() {
    let mut cutoff = fixture_value("turn_cutoff.json");
    cutoff["futureCutoffField"] = serde_json::json!(true);
    let decoded: TurnCutoff =
        serde_json::from_value(cutoff).expect("unknown cutoff fields must decode");
    assert_eq!(decoded, decode_fixture::<TurnCutoff>("turn_cutoff.json"));

    let mut opened = fixture_value("turn_cutoff_opened_event.json");
    opened["futureEventField"] = serde_json::json!(true);
    opened["actor"]["futureActorField"] = serde_json::json!("ignored");
    opened["refs"]["futureRefId"] = serde_json::json!("0190d8f0-0000-7000-8000-000000000099");
    opened["payload"]["futurePayloadField"] = serde_json::json!(true);
    let decoded: TurnCutoffOpenedEvent =
        serde_json::from_value(opened).expect("unknown opened fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<TurnCutoffOpenedEvent>("turn_cutoff_opened_event.json")
    );

    let mut resolved = fixture_value("turn_cutoff_resolved_event.json");
    resolved["futureEventField"] = serde_json::json!(true);
    resolved["payload"]["futurePayloadField"] = serde_json::json!(true);
    let decoded: TurnCutoffResolvedEvent =
        serde_json::from_value(resolved).expect("unknown resolved fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<TurnCutoffResolvedEvent>("turn_cutoff_resolved_event.json")
    );

    let mut dismissed = fixture_value("turn_cutoff_dismissed_event.json");
    dismissed["futureEventField"] = serde_json::json!(true);
    dismissed["payload"]["futurePayloadField"] = serde_json::json!(true);
    let decoded: TurnCutoffDismissedEvent =
        serde_json::from_value(dismissed).expect("unknown dismissed fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<TurnCutoffDismissedEvent>("turn_cutoff_dismissed_event.json")
    );
}

#[test]
fn session_snapshot_wire_shape_exposes_derived_pause_state() {
    let cutoff_value = fixture_value("turn_cutoff.json");
    let paused_value = serde_json::json!({
        "id": CUTOFF_SESSION_ID,
        "kind": "drone",
        "paused": true,
        "openCutoff": cutoff_value,
    });
    let paused: SessionSnapshot =
        serde_json::from_value(paused_value.clone()).expect("paused SessionSnapshot must decode");
    assert_eq!(paused.id, CUTOFF_SESSION_ID);
    assert_eq!(paused.kind, SessionKind::Drone);
    assert!(paused.paused);
    assert_eq!(
        paused.open_cutoff.as_ref().map(|cutoff| cutoff.id.as_str()),
        Some(CUTOFF_ID)
    );
    assert_eq!(
        serde_json::to_value(&paused).expect("snapshot must encode"),
        paused_value
    );

    let idle_value = serde_json::json!({
        "id": "0190d8f0-0000-7000-8000-000000000903",
        "kind": "mind",
        "paused": false,
        "openCutoff": null,
    });
    let idle: SessionSnapshot =
        serde_json::from_value(idle_value.clone()).expect("idle SessionSnapshot must decode");
    assert_eq!(idle.kind, SessionKind::Mind);
    assert!(!idle.paused);
    assert_eq!(idle.open_cutoff, None);
    assert_eq!(
        serde_json::to_value(&idle).expect("snapshot must encode"),
        idle_value
    );
}

fn full_usage_recorded_payload() -> UsageRecordedPayload {
    UsageRecordedPayload {
        usage_id: "0190d8f0-0000-7000-8000-000000000501".to_string(),
        role: ModelRole::Drone,
        provider: Provider::Deepseek,
        model_id: "deepseek-v4-flash".to_string(),
        message_id: Some("0190d8f0-0000-7000-8000-000000000302".to_string()),
        purpose: None,
        input_tokens: u53(1200),
        output_tokens: u53(340),
        cache_read_tokens: u53(100),
        cache_write_tokens: u53(50),
        total_tokens: u53(1690),
        reasoning_tokens: Some(u53(80)),
        context_tokens: Some(u53(2048)),
        cost_input_usd: Some(0.0012),
        cost_output_usd: Some(0.0034),
        cost_cache_read_usd: Some(0.0001),
        cost_cache_write_usd: Some(0.0002),
        cost_total_usd: Some(0.0049),
    }
}

fn absent_optional_usage_recorded_payload() -> UsageRecordedPayload {
    UsageRecordedPayload {
        usage_id: "0190d8f0-0000-7000-8000-000000000502".to_string(),
        role: ModelRole::Mind,
        provider: Provider::Deepseek,
        model_id: "deepseek-v4-flash".to_string(),
        message_id: Some("0190d8f0-0000-7000-8000-000000000303".to_string()),
        purpose: None,
        input_tokens: u53(100),
        output_tokens: u53(25),
        cache_read_tokens: u53(0),
        cache_write_tokens: u53(0),
        total_tokens: u53(125),
        reasoning_tokens: None,
        context_tokens: None,
        cost_input_usd: None,
        cost_output_usd: None,
        cost_cache_read_usd: None,
        cost_cache_write_usd: None,
        cost_total_usd: None,
    }
}

#[test]
fn usage_recorded_event_fixture_round_trips_and_matches_literals() {
    let event: UsageRecordedEvent = assert_canonical_round_trip("usage_recorded_event.json");
    assert_eq!(event.seq, sequence(1));
    assert_eq!(event.event_type, EVENT_USAGE_RECORDED);
    assert_eq!(event.event_type, "usage_recorded");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:54:00.000Z");
    assert_eq!(
        event.refs,
        EventRefs {
            project_id: Some("0190d8f0-0000-7000-8000-000000000003".to_string()),
            task_id: Some("0190d8f0-0000-7000-8000-000000000004".to_string()),
            drone_id: Some("0190d8f0-0000-7000-8000-000000000005".to_string()),
            card_id: None,
            session_id: Some("0190d8f0-0000-7000-8000-000000000902".to_string()),
            repo_id: None,
        }
    );
    assert_eq!(event.payload, full_usage_recorded_payload());
}

#[test]
fn usage_recorded_event_absent_optional_fixture_keeps_absent_and_zero_distinct() {
    let event: UsageRecordedEvent =
        assert_canonical_round_trip("usage_recorded_event_absent_optional.json");
    assert_eq!(event.seq, sequence(2));
    assert_eq!(event.event_type, EVENT_USAGE_RECORDED);
    assert_eq!(event.created_at, "2026-12-16T16:54:30.000Z");
    assert_eq!(event.payload, absent_optional_usage_recorded_payload());

    let value = serde_json::to_value(&event).expect("event must serialize");
    let payload_value = &value["payload"];
    assert!(payload_value.get("reasoningTokens").is_none());
    assert!(payload_value.get("contextTokens").is_none());
    assert!(payload_value.get("costInputUsd").is_none());
    assert!(payload_value.get("costOutputUsd").is_none());
    assert!(payload_value.get("costCacheReadUsd").is_none());
    assert!(payload_value.get("costCacheWriteUsd").is_none());
    assert!(payload_value.get("costTotalUsd").is_none());
    // Measured zeros stay zero on the wire.
    assert_eq!(payload_value["cacheReadTokens"], 0);
    assert_eq!(payload_value["cacheWriteTokens"], 0);
    assert!(!read_fixture("usage_recorded_event_absent_optional.json").contains("cost"));
}

#[test]
fn usage_recorded_payload_preserves_explicit_zero_cost() {
    let wire = r#"{"actor":{"kind":"host"},"createdAt":"2026-12-16T16:55:00.000Z","payload":{"cacheReadTokens":0,"cacheWriteTokens":0,"costTotalUsd":0,"inputTokens":0,"messageId":"0190d8f0-0000-7000-8000-000000000304","modelId":"deepseek-v4-flash","outputTokens":0,"provider":"deepseek","role":"mind","totalTokens":0,"usageId":"0190d8f0-0000-7000-8000-000000000503"},"refs":{"cardId":null,"droneId":null,"projectId":null,"sessionId":null,"taskId":null},"seq":3,"type":"usage_recorded"}"#;
    let event: UsageRecordedEvent =
        serde_json::from_str(wire).expect("explicit zero usage must decode");
    assert_eq!(event.payload.cost_total_usd, Some(0.0));
    assert_eq!(event.payload.cost_input_usd, None);
    assert_eq!(event.payload.input_tokens, 0_u64);
    let encoded = serde_json::to_string(&event.payload).expect("payload must serialize");
    assert!(encoded.contains(r#""costTotalUsd":0.0"#));
    assert!(!encoded.contains("costInputUsd"));
}

#[test]
fn usage_recorded_payload_projects_purpose_only_when_present() {
    // A reserved Sub-Mind event carries its typed-question purpose; the
    // payload is the only place purpose travels on the wire.
    let wire = r#"{"actor":{"kind":"host"},"createdAt":"2026-12-16T16:56:00.000Z","payload":{"cacheReadTokens":0,"cacheWriteTokens":0,"inputTokens":7,"modelId":"jev-1.14","outputTokens":3,"provider":"local_jev","purpose":"classify_dispatch","role":"sub_mind","totalTokens":10,"usageId":"0190d8f0-0000-7000-8000-000000000504"},"refs":{"cardId":null,"droneId":null,"projectId":null,"sessionId":null,"taskId":null},"seq":4,"type":"usage_recorded"}"#;
    let event: UsageRecordedEvent =
        serde_json::from_str(wire).expect("sub-mind usage payload must decode");
    assert_eq!(event.payload.role, ModelRole::SubMind);
    assert_eq!(event.payload.purpose.as_deref(), Some("classify_dispatch"));
    assert_eq!(event.payload.message_id, None);

    // The compact projection carries purpose when present and omits it when
    // absent, matching the wire contract.
    let projected = EventPayload::from_usage_recorded(&event.payload);
    assert_eq!(
        projected.fields["purpose"],
        serde_json::json!("classify_dispatch")
    );
    assert_eq!(projected.fields.len(), 10);

    let absent = EventPayload::from_usage_recorded(&absent_optional_usage_recorded_payload());
    assert!(!absent.fields.contains_key("purpose"));

    // A serialized Sub-Mind payload keeps purpose; an OMP payload omits it.
    let encoded = serde_json::to_string(&event.payload).expect("payload must serialize");
    assert!(encoded.contains(r#""purpose":"classify_dispatch""#));
    let omp_encoded =
        serde_json::to_string(&full_usage_recorded_payload()).expect("payload must serialize");
    assert!(!omp_encoded.contains("purpose"));
}

#[test]
fn event_payload_from_usage_recorded_omits_absent_optionals() {
    let payload = EventPayload::from_usage_recorded(&full_usage_recorded_payload());
    assert_eq!(payload.fields.len(), 17);
    assert_eq!(
        payload.fields["usageId"],
        serde_json::json!("0190d8f0-0000-7000-8000-000000000501")
    );
    assert_eq!(payload.fields["role"], serde_json::json!("drone"));
    assert_eq!(payload.fields["provider"], serde_json::json!("deepseek"));
    assert_eq!(payload.fields["inputTokens"], serde_json::json!(1200));
    assert_eq!(payload.fields["reasoningTokens"], serde_json::json!(80));
    assert_eq!(payload.fields["contextTokens"], serde_json::json!(2048));
    assert_eq!(payload.fields["costTotalUsd"], serde_json::json!(0.0049));

    let absent = EventPayload::from_usage_recorded(&absent_optional_usage_recorded_payload());
    assert_eq!(absent.fields.len(), 10);
    assert!(!absent.fields.contains_key("reasoningTokens"));
    assert!(!absent.fields.contains_key("contextTokens"));
    assert!(!absent.fields.contains_key("costInputUsd"));
    assert!(!absent.fields.contains_key("costOutputUsd"));
    assert!(!absent.fields.contains_key("costCacheReadUsd"));
    assert!(!absent.fields.contains_key("costCacheWriteUsd"));
    assert!(!absent.fields.contains_key("costTotalUsd"));
    assert_eq!(absent.fields["cacheReadTokens"], serde_json::json!(0));
}

#[test]
fn generic_event_decodes_usage_recorded_fixture_preserving_payload() {
    let event: Event = decode_fixture("usage_recorded_event.json");
    assert_eq!(event.event_type, "usage_recorded");
    assert_eq!(
        event.payload,
        EventPayload::from_usage_recorded(&full_usage_recorded_payload())
    );
}

#[test]
fn usage_recorded_wire_types_tolerate_unknown_fields_on_decode() {
    let mut event = fixture_value("usage_recorded_event.json");
    event["futureEventField"] = serde_json::json!(true);
    event["actor"]["futureActorField"] = serde_json::json!("ignored");
    event["refs"]["futureRefId"] = serde_json::json!("ignored");
    event["payload"]["futurePayloadField"] = serde_json::json!(true);
    let decoded: UsageRecordedEvent =
        serde_json::from_value(event).expect("unknown usage fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<UsageRecordedEvent>("usage_recorded_event.json")
    );
}

// ---- TES-91 project contract slice -------------------------------------

const PROJECT_ID_PERSONAL: &str = "0190d8f0-0000-7000-8000-000000000001";
const PROJECT_ID_ACME: &str = "0190d8f0-0000-7000-8000-000000000003";
const PROJECT_ID_BETA: &str = "0190d8f0-0000-7000-8000-000000000006";
const PROJECT_TIMESTAMP: &str = "2026-12-30T09:00:00.000Z";

#[test]
fn projects_response_fixture_round_trips_and_matches_literals() {
    let response: ProjectsResponse = assert_canonical_round_trip("projects_response.json");
    assert_eq!(response.projects.len(), 3);

    let personal = &response.projects[0];
    assert_eq!(personal.id, PROJECT_ID_PERSONAL);
    assert_eq!(personal.key, "PERSONAL");
    assert_eq!(personal.name, "Personal");
    assert_eq!(personal.kind, ProjectKind::Personal);
    assert_eq!(personal.autonomy, AutonomyLevel::LocalMerge);
    assert_eq!(personal.default_repo_id, None);
    assert_eq!(personal.created_at, PROJECT_TIMESTAMP);
    assert_eq!(personal.updated_at, PROJECT_TIMESTAMP);
    assert_eq!(personal.curved_base_url, None);
    assert_eq!(personal.curved_project_key, None);

    let acme = &response.projects[1];
    assert_eq!(acme.id, PROJECT_ID_ACME);
    assert_eq!(acme.key, "ACME");
    assert_eq!(acme.name, "Acme Operations");
    assert_eq!(acme.kind, ProjectKind::Standard);
    assert_eq!(acme.autonomy, AutonomyLevel::OpenPr);
    assert_eq!(acme.default_repo_id, None);
    assert_eq!(acme.curved_base_url, None);
    assert_eq!(acme.curved_project_key, None);

    let beta = &response.projects[2];
    assert_eq!(beta.id, PROJECT_ID_BETA);
    assert_eq!(beta.key, "BETA");
    assert_eq!(beta.kind, ProjectKind::Standard);
    assert_eq!(beta.autonomy, AutonomyLevel::LocalMerge);
    assert_eq!(
        beta.curved_base_url.as_deref(),
        Some("https://tracker.example.com")
    );
    assert_eq!(beta.curved_project_key.as_deref(), Some("TES"));
}

#[test]
fn project_snapshot_fixture_round_trips_and_matches_literals() {
    let snapshot: ProjectSnapshot = assert_canonical_round_trip("project_snapshot.json");
    assert_eq!(snapshot.id, PROJECT_ID_ACME);
    assert_eq!(snapshot.key, "ACME");
    assert_eq!(snapshot.name, "Acme Operations");
    assert_eq!(snapshot.kind, ProjectKind::Standard);
    assert_eq!(snapshot.autonomy, AutonomyLevel::OpenPr);
    assert_eq!(snapshot.default_repo_id, None);
    assert_eq!(snapshot.created_at, PROJECT_TIMESTAMP);
    assert_eq!(snapshot.updated_at, PROJECT_TIMESTAMP);
    assert_eq!(snapshot.curved_base_url, None);
    assert_eq!(snapshot.curved_project_key, None);
    assert!(snapshot.repositories.is_empty());
}

#[test]
fn project_kind_and_autonomy_wire_values_match_documented_values() {
    let kinds = [
        (ProjectKind::Personal, "personal"),
        (ProjectKind::Standard, "standard"),
    ];
    for (kind, wire) in kinds {
        assert_eq!(kind.as_str(), wire);
        assert_eq!(
            serde_json::to_value(kind).expect("kind must serialize"),
            serde_json::Value::String(wire.to_string())
        );
        assert_eq!(ProjectKind::parse(wire), Some(kind));
        assert_eq!(
            serde_json::from_value::<ProjectKind>(serde_json::Value::String(wire.to_string()))
                .expect("kind must deserialize"),
            kind
        );
    }

    let autonomy = [
        (AutonomyLevel::Ask, "ask"),
        (AutonomyLevel::LocalMerge, "local_merge"),
        (AutonomyLevel::OpenPr, "open_pr"),
    ];
    for (level, wire) in autonomy {
        assert_eq!(level.as_str(), wire);
        assert_eq!(
            serde_json::to_value(level).expect("autonomy must serialize"),
            serde_json::Value::String(wire.to_string())
        );
        assert_eq!(AutonomyLevel::parse(wire), Some(level));
        assert_eq!(
            serde_json::from_value::<AutonomyLevel>(serde_json::Value::String(wire.to_string()))
                .expect("autonomy must deserialize"),
            level
        );
    }

    // The ADR default is `open-pr`; the contract parse stays wire-strict, so
    // `tessik-core` refuses prose spellings on the command wire.
    assert_eq!(AutonomyLevel::default(), AutonomyLevel::OpenPr);
    assert_eq!(AutonomyLevel::parse("open-pr"), None);
    assert_eq!(AutonomyLevel::parse("LOCAL_MERGE"), None);
}

#[test]
fn project_wire_types_tolerate_unknown_fields_on_decode() {
    let mut value = fixture_value("projects_response.json");
    value["futureResponseField"] = serde_json::json!(true);
    value["projects"][0]["futureProjectField"] = serde_json::json!("ignored");
    let decoded: ProjectsResponse =
        serde_json::from_value(value).expect("unknown project fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<ProjectsResponse>("projects_response.json")
    );

    let mut snapshot_value = fixture_value("project_snapshot.json");
    snapshot_value["futureSnapshotField"] = serde_json::json!(true);
    let snapshot: ProjectSnapshot =
        serde_json::from_value(snapshot_value).expect("unknown snapshot fields must decode");
    assert_eq!(
        snapshot,
        decode_fixture::<ProjectSnapshot>("project_snapshot.json")
    );
}

#[test]
fn error_personal_project_locked_fixture_round_trips_and_matches_literals() {
    let envelope: ErrorEnvelope = assert_canonical_round_trip("error_personal_project_locked.json");
    assert_eq!(
        envelope.error.code,
        ErrorCode::PersonalProjectLocked,
        "additive personal lock code must map to its wire string"
    );
    assert_eq!(envelope.error.message, "personal project is locked");
    assert_eq!(envelope.error.request_id, None);
    assert!(!envelope.error.retryable);
    assert_eq!(
        envelope.error.details,
        Some(ErrorDetails {
            field: Some("autonomy".to_string()),
            ..ErrorDetails::default()
        })
    );
}

#[test]
fn error_personal_project_locked_curved_binding_fixture_round_trips_and_matches_literals() {
    // Both binding commands emit this identical lock body; the field token
    // distinguishes it from the autonomy lock fixture above.
    let envelope: ErrorEnvelope =
        assert_canonical_round_trip("error_personal_project_locked_curved_binding.json");
    assert_eq!(envelope.error.code, ErrorCode::PersonalProjectLocked);
    assert_eq!(envelope.error.message, "personal project is locked");
    assert_eq!(envelope.error.request_id, None);
    assert!(!envelope.error.retryable);
    assert_eq!(
        envelope.error.details,
        Some(ErrorDetails {
            field: Some("curvedBinding".to_string()),
            ..ErrorDetails::default()
        })
    );
}

#[test]
fn error_missing_branch_fixture_round_trips_and_matches_literals() {
    let envelope: ErrorEnvelope = assert_canonical_round_trip("error_missing_branch.json");
    assert_eq!(envelope.error.code, ErrorCode::MissingBranch);
    assert_eq!(envelope.error.message, "branch does not exist");
    assert_eq!(envelope.error.request_id, None);
    assert!(!envelope.error.retryable);
    assert_eq!(
        envelope.error.details,
        Some(ErrorDetails {
            repo_id: Some("0190d8f0-0000-7000-8000-000000000310".to_string()),
            branch: Some("release".to_string()),
            ..ErrorDetails::default()
        })
    );
    assert_eq!(envelope.error.details.as_ref().unwrap().field, None);
}

fn assert_error_fixture_literals(
    name: &str,
    code: ErrorCode,
    message: &str,
    details: Option<ErrorDetails>,
) {
    let envelope: ErrorEnvelope = assert_canonical_round_trip(name);
    assert_eq!(envelope.error.code, code, "{name} code");
    assert_eq!(envelope.error.message, message, "{name} message");
    assert_eq!(envelope.error.request_id, None, "{name} requestId");
    assert!(!envelope.error.retryable, "{name} retryable");
    assert_eq!(envelope.error.details, details, "{name} details");
}

#[test]
fn repository_validation_error_fixtures_round_trip_and_match_literals() {
    let field_only = |field: &str| {
        Some(ErrorDetails {
            field: Some(field.to_string()),
            ..ErrorDetails::default()
        })
    };
    let cases = [
        (
            "error_invalid_repository_name.json",
            "repository name must not be empty",
            "name",
        ),
        (
            "error_repository_kind_unsupported.json",
            "repository kind is not supported",
            "kind",
        ),
        (
            "error_local_path_required.json",
            "local repository requires a local path",
            "localPath",
        ),
        (
            "error_local_path_not_absolute.json",
            "local path must be absolute",
            "localPath",
        ),
        (
            "error_local_path_not_found.json",
            "local path does not exist",
            "localPath",
        ),
        (
            "error_local_path_not_git_repository.json",
            "local path is not a git repository",
            "localPath",
        ),
        (
            "error_integration_branch_invalid.json",
            "integration branch is not a valid branch name",
            "integrationBranch",
        ),
        (
            "error_release_branch_invalid.json",
            "release branch is not a valid branch name",
            "releaseBranch",
        ),
        (
            "error_branches_must_differ.json",
            "integration and release branches must differ",
            "releaseBranch",
        ),
        (
            "error_check_name_empty.json",
            "check name must not be empty",
            "checks",
        ),
        (
            "error_check_command_empty.json",
            "check command must not be empty",
            "checks",
        ),
        (
            "error_check_name_duplicate.json",
            "check names must be unique",
            "checks",
        ),
        ("error_too_many_checks.json", "too many checks", "checks"),
        (
            "error_required_check_empty.json",
            "required check name must not be empty",
            "githubRequiredChecks",
        ),
        (
            "error_required_check_duplicate.json",
            "required check names must be unique",
            "githubRequiredChecks",
        ),
        (
            "error_too_many_required_checks.json",
            "too many required checks",
            "githubRequiredChecks",
        ),
        (
            "error_risky_path_invalid.json",
            "risky path must be a relative glob",
            "riskyPaths",
        ),
        (
            "error_too_many_risky_paths.json",
            "too many risky paths",
            "riskyPaths",
        ),
        (
            "error_default_repo_not_in_project.json",
            "default repository must belong to the project",
            "defaultRepoId",
        ),
        (
            "error_github_slug_unexpected.json",
            "local repository must not set a github slug",
            "githubSlug",
        ),
        (
            "error_github_remote_url_unexpected.json",
            "local repository must not set a github remote URL",
            "githubRemoteUrl",
        ),
    ];
    for (name, message, field) in cases {
        assert_error_fixture_literals(name, ErrorCode::InvalidCommand, message, field_only(field));
    }
}

#[test]
fn error_personal_project_locked_repository_fixtures_round_trip_and_match_literals() {
    for (name, field) in [
        (
            "error_personal_project_locked_repository.json",
            "repository",
        ),
        (
            "error_personal_project_locked_default_repo_id.json",
            "defaultRepoId",
        ),
    ] {
        assert_error_fixture_literals(
            name,
            ErrorCode::PersonalProjectLocked,
            "personal project is locked",
            Some(ErrorDetails {
                field: Some(field.to_string()),
                ..ErrorDetails::default()
            }),
        );
    }
}

#[test]
fn error_repository_is_default_fixture_round_trips_and_matches_literals() {
    assert_error_fixture_literals(
        "error_repository_is_default.json",
        ErrorCode::Conflict,
        "repository is the project default",
        Some(ErrorDetails {
            repo_id: Some(REPO_ID_LOCAL.to_string()),
            field: Some("defaultRepoId".to_string()),
            ..ErrorDetails::default()
        }),
    );
}

#[test]
fn error_body_details_are_omitted_when_absent() {
    // Existing error fixtures stay byte-identical: an absent `details` never
    // serializes, and decoding without the key yields `None`.
    let raw = read_fixture("error.json");
    let trimmed = raw.strip_suffix('\n').expect("fixture ends with newline");
    let envelope: ErrorEnvelope = serde_json::from_str(trimmed).expect("error fixture must decode");
    assert_eq!(envelope.error.details, None);
    let encoded = serde_json::to_string(&envelope).expect("envelope must encode");
    assert_eq!(encoded, trimmed, "error.json round-trip must stay exact");
    assert!(!encoded.contains("details"));

    let bare = ErrorBody {
        code: ErrorCode::Conflict,
        message: "already exists".to_string(),
        request_id: None,
        retryable: false,
        details: None,
    };
    let encoded = serde_json::to_value(&bare).expect("body must encode");
    assert_eq!(
        serde_json::to_string(&encoded).expect("body must encode"),
        r#"{"code":"conflict","message":"already exists","retryable":false}"#
    );
}

#[test]
fn error_details_carry_only_safe_optional_fields() {
    let full = ErrorDetails {
        repo_id: Some("0190d8f0-0000-7000-8000-000000000005".to_string()),
        branch: Some("working".to_string()),
        path: Some(".tessik/project.json".to_string()),
        field: Some("checks".to_string()),
        verification: Some(ProviderVerification::Rejected),
    };
    assert_eq!(
        serde_json::to_string(&full).expect("details must encode"),
        r#"{"repoId":"0190d8f0-0000-7000-8000-000000000005","branch":"working","path":".tessik/project.json","field":"checks","verification":"rejected"}"#
    );

    let mut value = fixture_value("error_personal_project_locked.json");
    value["error"]["details"]["futureDetailField"] = serde_json::json!(true);
    let decoded: ErrorEnvelope =
        serde_json::from_value(value).expect("unknown detail fields must decode");
    assert_eq!(
        decoded.error.details,
        Some(ErrorDetails {
            field: Some("autonomy".to_string()),
            ..ErrorDetails::default()
        })
    );
}

#[test]
fn create_project_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("create_project_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::CreateProject(CreateProject {
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            autonomy: Some("open_pr".to_string()),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"create_project","content":{"key":"ACME","name":"Acme Operations","autonomy":"open_pr"}}"#
    );

    // An omitted autonomy stays absent on the wire so core applies its default.
    let minimal = CreateProject {
        key: "OK".to_string(),
        name: "Ok".to_string(),
        autonomy: None,
    };
    assert_eq!(
        serde_json::to_value(&minimal).expect("payload must encode"),
        serde_json::json!({"key": "OK", "name": "Ok"})
    );
}

#[test]
fn update_project_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("update_project_command.json");
    assert_eq!(
        request.command,
        Command::UpdateProject(UpdateProject {
            project_id: "0190d8f0-0000-7000-8000-000000000003".to_string(),
            name: Some("Acme Refined".to_string()),
            autonomy: Some("ask".to_string()),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"update_project","content":{"projectId":"0190d8f0-0000-7000-8000-000000000003","name":"Acme Refined","autonomy":"ask"}}"#
    );
}

#[test]
fn set_project_curved_binding_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest =
        assert_canonical_round_trip("set_project_curved_binding_command.json");
    assert_eq!(
        request.command,
        Command::SetProjectCurvedBinding(SetProjectCurvedBinding {
            project_id: "0190d8f0-0000-7000-8000-000000000006".to_string(),
            curved_base_url: "https://tracker.example.com".to_string(),
            curved_project_key: "TES".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"set_project_curved_binding","content":{"projectId":"0190d8f0-0000-7000-8000-000000000006","curvedBaseUrl":"https://tracker.example.com","curvedProjectKey":"TES"}}"#
    );
}

#[test]
fn clear_project_curved_binding_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest =
        assert_canonical_round_trip("clear_project_curved_binding_command.json");
    assert_eq!(
        request.command,
        Command::ClearProjectCurvedBinding(ClearProjectCurvedBinding {
            project_id: "0190d8f0-0000-7000-8000-000000000006".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"clear_project_curved_binding","content":{"projectId":"0190d8f0-0000-7000-8000-000000000006"}}"#
    );
}

#[test]
fn project_created_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("project_created_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::ProjectCreated(Project {
            id: "0190d8f0-0000-7000-8000-000000000003".to_string(),
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            kind: ProjectKind::Standard,
            autonomy: AutonomyLevel::OpenPr,
            default_repo_id: None,
            created_at: "2026-12-30T09:00:00.000Z".to_string(),
            updated_at: "2026-12-30T09:00:00.000Z".to_string(),
            curved_base_url: None,
            curved_project_key: None,
        })
    );
    let encoded = serde_json::to_value(&response.result).expect("result must encode");
    assert_eq!(encoded["type"], serde_json::json!("project_created"));
}

#[test]
fn project_updated_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("project_updated_response.json");
    assert_eq!(
        response.result,
        CommandResult::ProjectUpdated(Project {
            id: "0190d8f0-0000-7000-8000-000000000003".to_string(),
            key: "ACME".to_string(),
            name: "Acme Refined".to_string(),
            kind: ProjectKind::Standard,
            autonomy: AutonomyLevel::Ask,
            default_repo_id: None,
            created_at: "2026-12-30T09:00:00.000Z".to_string(),
            updated_at: "2026-12-30T09:05:00.000Z".to_string(),
            curved_base_url: None,
            curved_project_key: None,
        })
    );
    let encoded = serde_json::to_value(&response.result).expect("result must encode");
    assert_eq!(encoded["type"], serde_json::json!("project_updated"));
}

#[test]
fn project_curved_binding_changed_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse =
        assert_canonical_round_trip("project_curved_binding_changed_response.json");
    assert_eq!(
        response.result,
        CommandResult::ProjectCurvedBindingChanged(Project {
            id: "0190d8f0-0000-7000-8000-000000000006".to_string(),
            key: "BETA".to_string(),
            name: "Beta Program".to_string(),
            kind: ProjectKind::Standard,
            autonomy: AutonomyLevel::LocalMerge,
            default_repo_id: None,
            created_at: "2026-12-30T09:00:00.000Z".to_string(),
            updated_at: "2026-12-30T09:10:00.000Z".to_string(),
            curved_base_url: Some("https://tracker.example.com".to_string()),
            curved_project_key: Some("TES".to_string()),
        })
    );
    let encoded = serde_json::to_value(&response.result).expect("result must encode");
    assert_eq!(
        encoded["type"],
        serde_json::json!("project_curved_binding_changed")
    );
}

#[test]
fn project_created_event_fixture_round_trips_and_matches_literals() {
    let event: ProjectCreatedEvent = assert_canonical_round_trip("project_created_event.json");
    assert_eq!(event.seq, sequence(7));
    assert_eq!(event.event_type, EVENT_PROJECT_CREATED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(
        event.payload,
        ProjectCreatedPayload {
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            kind: ProjectKind::Standard,
            autonomy: AutonomyLevel::OpenPr,
        }
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );

    // The generic envelope carries the same flat payload fields; the
    // constructor mirrors the fixture exactly.
    let generic: Event = decode_fixture("project_created_event.json");
    assert_eq!(generic.event_type, EVENT_PROJECT_CREATED);
    assert_eq!(
        generic.payload,
        EventPayload::from_project_created(&event.payload),
        "constructor must mirror the fixture payload"
    );
}

#[test]
fn project_updated_event_fixture_round_trips_and_matches_literals() {
    let event: ProjectUpdatedEvent = assert_canonical_round_trip("project_updated_event.json");
    assert_eq!(event.seq, sequence(8));
    assert_eq!(event.event_type, EVENT_PROJECT_UPDATED);
    assert_eq!(
        event.payload,
        ProjectUpdatedPayload {
            key: "ACME".to_string(),
            name: "Acme Refined".to_string(),
            autonomy: AutonomyLevel::Ask,
        }
    );
    let generic: Event = decode_fixture("project_updated_event.json");
    assert_eq!(
        generic.payload,
        EventPayload::from_project_updated(&event.payload),
        "constructor must mirror the fixture payload"
    );
}

#[test]
fn project_curved_binding_changed_event_fixtures_round_trip_and_document_both_shapes() {
    let set: ProjectCurvedBindingChangedEvent =
        assert_canonical_round_trip("project_curved_binding_changed_event.json");
    assert_eq!(set.seq, sequence(9));
    assert_eq!(set.event_type, EVENT_PROJECT_CURVED_BINDING_CHANGED);
    assert_eq!(
        set.payload,
        ProjectCurvedBindingChangedPayload {
            key: "BETA".to_string(),
            curved_base_url: Some("https://tracker.example.com".to_string()),
            curved_project_key: Some("TES".to_string()),
        }
    );

    // A cleared binding omits both binding keys, matching the cleared
    // `model_role_changed` convention.
    let cleared: ProjectCurvedBindingChangedEvent =
        assert_canonical_round_trip("project_curved_binding_cleared_event.json");
    assert_eq!(cleared.seq, sequence(10));
    assert_eq!(cleared.event_type, EVENT_PROJECT_CURVED_BINDING_CHANGED);
    assert_eq!(cleared.payload.key, "BETA");
    assert_eq!(cleared.payload.curved_base_url, None);
    assert_eq!(cleared.payload.curved_project_key, None);

    let set_generic: Event = decode_fixture("project_curved_binding_changed_event.json");
    assert_eq!(
        set_generic.payload,
        EventPayload::from_project_curved_binding_changed(&set.payload)
    );
    let cleared_generic: Event = decode_fixture("project_curved_binding_cleared_event.json");
    assert_eq!(
        cleared_generic.payload,
        EventPayload::from_project_curved_binding_changed(&cleared.payload)
    );
    assert_eq!(
        cleared_generic.payload.fields.len(),
        1,
        "cleared payload carries only the key"
    );
}

#[test]
fn project_events_stay_out_of_activity_visible_types() {
    for event_type in [
        EVENT_PROJECT_CREATED,
        EVENT_PROJECT_UPDATED,
        EVENT_PROJECT_CURVED_BINDING_CHANGED,
        EVENT_PROJECT_DEFAULT_REPO_CHANGED,
        EVENT_REPOSITORY_CREATED,
        EVENT_REPOSITORY_UPDATED,
        EVENT_REPOSITORY_REMOVED,
    ] {
        assert!(
            !ACTIVITY_VISIBLE_EVENT_TYPES.contains(&event_type),
            "{event_type} is a timeline-only setup event and must stay out of Activity"
        );
    }
}

#[test]
fn project_command_result_and_event_wire_types_tolerate_unknown_fields_on_decode() {
    let request: CommandRequest = serde_json::from_str(
        r#"{"command":{"content":{"autonomy":"open_pr","futureField":true,"key":"ACME","name":"Acme Operations"},"type":"create_project"},"commandId":"0190d8f0-0000-7000-8000-000000000000","extraTop":1}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        request.command,
        Command::CreateProject(CreateProject {
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            autonomy: Some("open_pr".to_string()),
        })
    );

    let response: CommandResponse = serde_json::from_str(
        r#"{"commandId":"0190d8f0-0000-7000-8000-000000000000","result":{"content":{"autonomy":"open_pr","createdAt":"2026-12-30T09:00:00.000Z","curvedBaseUrl":null,"curvedProjectKey":null,"defaultRepoId":null,"futureField":1,"id":"0190d8f0-0000-7000-8000-000000000003","key":"ACME","kind":"standard","name":"Acme Operations","updatedAt":"2026-12-30T09:00:00.000Z"},"type":"project_created"}}"#,
    )
    .expect("unknown fields must be ignored");
    assert!(matches!(response.result, CommandResult::ProjectCreated(_)));

    let event: Event = serde_json::from_str(
        r#"{"actor":{"kind":"host","futureActor":true},"createdAt":"2026-12-30T09:00:00.000Z","payload":{"autonomy":"open_pr","futurePayload":1,"key":"ACME","kind":"standard","name":"Acme Operations"},"refs":{"cardId":null,"droneId":null,"projectId":"0190d8f0-0000-7000-8000-000000000003","sessionId":null,"taskId":null},"seq":7,"type":"project_created"}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        event
            .payload
            .fields
            .get("key")
            .and_then(serde_json::Value::as_str),
        Some("ACME")
    );
}

// ---- TES-92 repository contract slice -----------------------------------

const REPO_ID_LOCAL: &str = "0190d8f0-0000-7000-8000-000000000310";
const REPO_ID_GITHUB: &str = "0190d8f0-0000-7000-8000-000000000311";
const REPO_CHECK_COMMAND: &str = "cargo test -p acme-core";

fn repo_check(name: &str) -> RepoCheck {
    RepoCheck {
        name: name.to_string(),
        command: REPO_CHECK_COMMAND.to_string(),
    }
}

fn local_repository_fixture() -> Repository {
    Repository {
        id: REPO_ID_LOCAL.to_string(),
        project_id: PROJECT_ID_ACME.to_string(),
        name: "acme-app".to_string(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        local_path: Some("/home/citizen/projects/acme-app".to_string()),
        integration_branch: "working".to_string(),
        release_branch: None,
        checks: vec![repo_check("unit")],
        github_required_checks: vec![],
        risky_paths: vec![
            ".github/workflows/**".to_string(),
            "**/migrations/**".to_string(),
        ],
    }
}

fn updated_repository_fixture() -> Repository {
    Repository {
        name: "acme-app-renamed".to_string(),
        integration_branch: "main".to_string(),
        ..local_repository_fixture()
    }
}

#[test]
fn repository_kind_wire_values_match_documented_values() {
    let kinds = [
        (RepositoryKind::Local, "local"),
        (RepositoryKind::Github, "github"),
    ];
    for (kind, wire) in kinds {
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.to_string(), wire);
        assert_eq!(
            serde_json::to_value(kind).expect("kind must serialize"),
            serde_json::Value::String(wire.to_string())
        );
        assert_eq!(RepositoryKind::parse(wire), Some(kind));
        assert_eq!(wire.parse::<RepositoryKind>(), Ok(kind));
        assert_eq!(
            serde_json::from_value::<RepositoryKind>(serde_json::Value::String(wire.to_string()))
                .expect("kind must deserialize"),
            kind
        );
    }
    assert_eq!(RepositoryKind::parse("LOCAL"), None);
    assert_eq!(RepositoryKind::parse("remote"), None);
    assert!("unknown".parse::<RepositoryKind>().is_err());
}

#[test]
fn repository_fixture_round_trips_and_matches_literals() {
    let repository: Repository = assert_canonical_round_trip("repository.json");
    assert_eq!(repository, local_repository_fixture());
    let raw = fixture_value("repository.json");
    assert!(
        raw.get("githubSlug").is_none(),
        "absent GitHub slug must be omitted"
    );
    assert!(
        raw.get("githubRemoteUrl").is_none(),
        "absent GitHub remote URL must be omitted"
    );
    assert_eq!(
        raw["localPath"],
        serde_json::json!("/home/citizen/projects/acme-app")
    );
    assert_eq!(raw["releaseBranch"], serde_json::Value::Null);
}

#[test]
fn repository_detail_fixture_round_trips_and_matches_literals() {
    let detail: RepositoryDetail = assert_canonical_round_trip("repository_detail.json");
    let expected = local_repository_fixture();
    assert_eq!(detail.id, expected.id);
    assert_eq!(detail.project_id, expected.project_id);
    assert_eq!(detail.name, expected.name);
    assert_eq!(detail.kind, expected.kind);
    assert_eq!(detail.github_slug, None);
    assert_eq!(detail.github_remote_url, None);
    assert_eq!(detail.local_path, expected.local_path);
    assert_eq!(detail.integration_branch, expected.integration_branch);
    assert_eq!(detail.release_branch, None);
    assert_eq!(detail.checks, expected.checks);
    assert_eq!(detail.github_required_checks, Vec::<String>::new());
    assert_eq!(detail.risky_paths, expected.risky_paths);
}

#[test]
fn repositories_response_fixture_round_trips_and_matches_literals() {
    let response: RepositoriesResponse = assert_canonical_round_trip("repositories_response.json");
    assert_eq!(response.repositories.len(), 2);
    assert_eq!(response.repositories[0], local_repository_fixture());

    let github = &response.repositories[1];
    assert_eq!(github.id, REPO_ID_GITHUB);
    assert_eq!(github.project_id, PROJECT_ID_ACME);
    assert_eq!(github.name, "acme-app-github");
    assert_eq!(github.kind, RepositoryKind::Github);
    assert_eq!(github.github_slug.as_deref(), Some("acme/acme-app"));
    assert_eq!(
        github.github_remote_url.as_deref(),
        Some("https://github.com/acme/acme-app.git")
    );
    assert_eq!(github.local_path, None);
    assert_eq!(github.integration_branch, "working");
    assert_eq!(github.release_branch.as_deref(), Some("main"));
    assert_eq!(github.checks, vec![repo_check("unit")]);
    assert_eq!(
        github.github_required_checks,
        vec!["CI / build".to_string()]
    );
    assert_eq!(github.risky_paths, vec![".github/workflows/**".to_string()]);
}

#[test]
fn repository_summary_omits_local_path_and_optional_github_fields() {
    let summary = RepositorySummary {
        id: REPO_ID_LOCAL.to_string(),
        project_id: PROJECT_ID_ACME.to_string(),
        name: "acme-app".to_string(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        integration_branch: "working".to_string(),
        release_branch: None,
        checks: vec![repo_check("unit")],
        github_required_checks: vec![],
        risky_paths: vec![".github/workflows/**".to_string()],
    };
    let value = serde_json::to_value(&summary).expect("summary must encode");
    assert!(value.get("localPath").is_none());
    assert!(value.get("githubSlug").is_none());
    assert!(value.get("githubRemoteUrl").is_none());
    assert_eq!(value["releaseBranch"], serde_json::Value::Null);
    assert_eq!(value["integrationBranch"], "working");
    assert_eq!(
        value["riskyPaths"],
        serde_json::json!([".github/workflows/**"])
    );
}

#[test]
fn create_repository_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("create_repository_command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::CreateRepository(CreateRepository {
            project_id: PROJECT_ID_ACME.to_string(),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some("/home/citizen/projects/acme-app".to_string()),
            integration_branch: Some("working".to_string()),
            release_branch: None,
            checks: Some(vec![repo_check("unit")]),
            github_required_checks: Some(vec![]),
            risky_paths: Some(vec![
                ".github/workflows/**".to_string(),
                "**/migrations/**".to_string(),
            ]),
        })
    );

    // Omitted optional fields stay absent on the wire so core applies its
    // defaults and treats absent lists as empty.
    let minimal = CreateRepository {
        project_id: PROJECT_ID_ACME.to_string(),
        name: "local-repo".to_string(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        local_path: Some("/tmp/local-repo".to_string()),
        integration_branch: None,
        release_branch: None,
        checks: None,
        github_required_checks: None,
        risky_paths: None,
    };
    assert_eq!(
        serde_json::to_value(&minimal).expect("payload must encode"),
        serde_json::json!({
            "projectId": PROJECT_ID_ACME,
            "name": "local-repo",
            "kind": "local",
            "localPath": "/tmp/local-repo",
        })
    );
}

#[test]
fn update_repository_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("update_repository_command.json");
    assert_eq!(
        request.command,
        Command::UpdateRepository(UpdateRepository {
            repo_id: REPO_ID_LOCAL.to_string(),
            name: "acme-app-renamed".to_string(),
            integration_branch: "main".to_string(),
            release_branch: None,
            checks: vec![repo_check("unit")],
            github_required_checks: vec![],
            risky_paths: vec![
                ".github/workflows/**".to_string(),
                "**/migrations/**".to_string(),
            ],
        })
    );
    let encoded = serde_json::to_value(&request.command).expect("command must encode");
    assert_eq!(encoded["type"], "update_repository");
    assert_eq!(encoded["content"]["releaseBranch"], serde_json::Value::Null);
}

#[test]
fn remove_repository_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("remove_repository_command.json");
    assert_eq!(
        request.command,
        Command::RemoveRepository(RemoveRepository {
            repo_id: REPO_ID_LOCAL.to_string(),
        })
    );
    let encoded = serde_json::to_value(&request.command).expect("command must encode");
    assert_eq!(encoded["type"], "remove_repository");
}

#[test]
fn set_project_default_repo_command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest =
        assert_canonical_round_trip("set_project_default_repo_command.json");
    assert_eq!(
        request.command,
        Command::SetProjectDefaultRepo(SetProjectDefaultRepo {
            project_id: PROJECT_ID_ACME.to_string(),
            repo_id: Some(REPO_ID_LOCAL.to_string()),
        })
    );
    let encoded = serde_json::to_value(&request.command).expect("command must encode");
    assert_eq!(encoded["type"], "set_project_default_repo");

    // An absent repoId clears the Project default and stays off the wire.
    let clear = SetProjectDefaultRepo {
        project_id: PROJECT_ID_ACME.to_string(),
        repo_id: None,
    };
    assert_eq!(
        serde_json::to_value(&clear).expect("payload must encode"),
        serde_json::json!({ "projectId": PROJECT_ID_ACME })
    );
}

#[test]
fn repository_created_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("repository_created_response.json");
    assert_eq!(
        response.result,
        CommandResult::RepositoryCreated(local_repository_fixture())
    );
    let encoded = serde_json::to_value(&response.result).expect("result must encode");
    assert_eq!(encoded["type"], "repository_created");
}

#[test]
fn repository_updated_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("repository_updated_response.json");
    assert_eq!(
        response.result,
        CommandResult::RepositoryUpdated(updated_repository_fixture())
    );
    let encoded = serde_json::to_value(&response.result).expect("result must encode");
    assert_eq!(encoded["type"], "repository_updated");
}

#[test]
fn repository_removed_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("repository_removed_response.json");
    assert_eq!(
        response.result,
        CommandResult::RepositoryRemoved(local_repository_fixture())
    );
    let encoded = serde_json::to_value(&response.result).expect("result must encode");
    assert_eq!(encoded["type"], "repository_removed");
}

#[test]
fn project_default_repo_changed_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse =
        assert_canonical_round_trip("project_default_repo_changed_response.json");
    assert_eq!(
        response.result,
        CommandResult::ProjectDefaultRepoChanged(Project {
            id: PROJECT_ID_ACME.to_string(),
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            kind: ProjectKind::Standard,
            autonomy: AutonomyLevel::OpenPr,
            default_repo_id: Some(REPO_ID_LOCAL.to_string()),
            created_at: PROJECT_TIMESTAMP.to_string(),
            updated_at: "2026-12-30T09:20:00.000Z".to_string(),
            curved_base_url: None,
            curved_project_key: None,
        })
    );
    let encoded = serde_json::to_value(&response.result).expect("result must encode");
    assert_eq!(encoded["type"], "project_default_repo_changed");
}

#[test]
fn project_default_repo_changed_event_fixture_round_trips_and_matches_literals() {
    let event: ProjectDefaultRepoChangedEvent =
        assert_canonical_round_trip("project_default_repo_changed_event.json");
    assert_eq!(event.seq, sequence(11));
    assert_eq!(event.event_type, EVENT_PROJECT_DEFAULT_REPO_CHANGED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-30T09:20:00.000Z");
    assert_eq!(
        event.payload,
        ProjectDefaultRepoChangedPayload {
            key: "ACME".to_string(),
            default_repo_id: Some(REPO_ID_LOCAL.to_string()),
        }
    );
    assert_eq!(event.refs.project_id.as_deref(), Some(PROJECT_ID_ACME));
    assert_eq!(event.refs.repo_id, None);
    let raw = fixture_value("project_default_repo_changed_event.json");
    assert!(raw["refs"].get("repoId").is_none());

    let generic: Event = decode_fixture("project_default_repo_changed_event.json");
    assert_eq!(
        generic.payload,
        EventPayload::from_project_default_repo_changed(&event.payload)
    );

    let cleared = ProjectDefaultRepoChangedPayload {
        key: "ACME".to_string(),
        default_repo_id: None,
    };
    let cleared_payload = EventPayload::from_project_default_repo_changed(&cleared);
    assert_eq!(cleared_payload.fields.len(), 1);
    assert_eq!(cleared_payload.fields.get("defaultRepoId"), None);
    assert_eq!(
        serde_json::to_value(&cleared).expect("cleared payload encodes"),
        serde_json::json!({ "key": "ACME" })
    );
}

#[test]
fn repository_created_event_fixture_round_trips_and_matches_literals() {
    let event: RepositoryCreatedEvent =
        assert_canonical_round_trip("repository_created_event.json");
    assert_eq!(event.seq, sequence(12));
    assert_eq!(event.event_type, EVENT_REPOSITORY_CREATED);
    assert_eq!(
        event.payload,
        RepositoryCreatedPayload {
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            integration_branch: "working".to_string(),
            release_branch: None,
        }
    );
    assert_eq!(event.refs.project_id.as_deref(), Some(PROJECT_ID_ACME));
    assert_eq!(event.refs.repo_id.as_deref(), Some(REPO_ID_LOCAL));
    let raw = fixture_value("repository_created_event.json");
    assert_eq!(raw["refs"]["repoId"], REPO_ID_LOCAL);

    let generic: Event = decode_fixture("repository_created_event.json");
    assert_eq!(
        generic.payload,
        EventPayload::from_repository_created(&event.payload)
    );

    let with_release = RepositoryCreatedPayload {
        release_branch: Some("main".to_string()),
        ..event.payload
    };
    let payload = EventPayload::from_repository_created(&with_release);
    assert_eq!(
        payload
            .fields
            .get("releaseBranch")
            .and_then(serde_json::Value::as_str),
        Some("main")
    );
    assert_eq!(
        serde_json::to_value(&with_release).expect("payload encodes")["releaseBranch"],
        "main"
    );
}

#[test]
fn repository_updated_event_fixture_round_trips_and_matches_literals() {
    let event: RepositoryUpdatedEvent =
        assert_canonical_round_trip("repository_updated_event.json");
    assert_eq!(event.seq, sequence(13));
    assert_eq!(event.event_type, EVENT_REPOSITORY_UPDATED);
    assert_eq!(
        event.payload,
        RepositoryUpdatedPayload {
            name: "acme-app-renamed".to_string(),
            integration_branch: "main".to_string(),
            release_branch: None,
        }
    );
    assert_eq!(event.refs.project_id.as_deref(), Some(PROJECT_ID_ACME));
    assert_eq!(event.refs.repo_id.as_deref(), Some(REPO_ID_LOCAL));

    let generic: Event = decode_fixture("repository_updated_event.json");
    assert_eq!(
        generic.payload,
        EventPayload::from_repository_updated(&event.payload)
    );
    assert_eq!(generic.payload.fields.get("releaseBranch"), None);
}

#[test]
fn repository_removed_event_fixture_round_trips_and_matches_literals() {
    let event: RepositoryRemovedEvent =
        assert_canonical_round_trip("repository_removed_event.json");
    assert_eq!(event.seq, sequence(14));
    assert_eq!(event.event_type, EVENT_REPOSITORY_REMOVED);
    assert_eq!(
        event.payload,
        RepositoryRemovedPayload {
            name: "acme-app".to_string(),
        }
    );
    assert_eq!(event.refs.project_id.as_deref(), Some(PROJECT_ID_ACME));
    assert_eq!(event.refs.repo_id.as_deref(), Some(REPO_ID_LOCAL));

    let generic: Event = decode_fixture("repository_removed_event.json");
    assert_eq!(
        generic.payload,
        EventPayload::from_repository_removed(&event.payload)
    );
}

#[test]
fn legacy_event_fixtures_keep_repo_id_absent() {
    for name in [
        "project_created_event.json",
        "project_updated_event.json",
        "project_curved_binding_changed_event.json",
        "project_curved_binding_cleared_event.json",
        "usage_recorded_event.json",
    ] {
        let value = fixture_value(name);
        assert!(
            value["refs"].get("repoId").is_none(),
            "{name} must not gain a repoId ref key"
        );
    }
}

#[test]
fn repository_wire_types_tolerate_unknown_fields_on_decode() {
    let mut value = fixture_value("repositories_response.json");
    value["futureResponseField"] = serde_json::json!(true);
    value["repositories"][0]["futureRepoField"] = serde_json::json!("ignored");
    value["repositories"][0]["checks"][0]["futureCheckField"] = serde_json::json!(1);
    let decoded: RepositoriesResponse =
        serde_json::from_value(value).expect("unknown repository fields must decode");
    assert_eq!(
        decoded,
        decode_fixture::<RepositoriesResponse>("repositories_response.json")
    );

    let mut event_value = fixture_value("repository_created_event.json");
    event_value["futureEventField"] = serde_json::json!(true);
    event_value["refs"]["futureRefId"] = serde_json::json!("ignored");
    event_value["payload"]["futurePayloadField"] = serde_json::json!(true);
    let decoded_event: RepositoryCreatedEvent =
        serde_json::from_value(event_value).expect("unknown repository event fields must decode");
    assert_eq!(
        decoded_event,
        decode_fixture::<RepositoryCreatedEvent>("repository_created_event.json")
    );
}
