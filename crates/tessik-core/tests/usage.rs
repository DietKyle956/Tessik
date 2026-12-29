use std::collections::BTreeSet;

use serde_json::json;
use tessik_contract::{ModelRole, Provider, SessionUsage};
use tessik_core::{
    RecordUsageInput, UsageRecordValidationError, new_usage_record_id, validate_usage_record_input,
};

const CREATED_AT_MS: i64 = 1_700_000_000_000;

fn usage(input_tokens: u64, output_tokens: u64) -> SessionUsage {
    serde_json::from_value(json!({
        "inputTokens": input_tokens,
        "outputTokens": output_tokens,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
        "totalTokens": input_tokens + output_tokens,
    }))
    .expect("usage literal must decode")
}

fn omp_input() -> RecordUsageInput {
    RecordUsageInput {
        session_id: Some("018f0000-0000-7000-8000-000000000001".to_string()),
        message_id: Some("018f0000-0000-7000-8000-000000000002".to_string()),
        project_id: Some("018f0000-0000-7000-8000-000000000003".to_string()),
        task_id: Some("018f0000-0000-7000-8000-000000000004".to_string()),
        drone_id: Some("018f0000-0000-7000-8000-000000000005".to_string()),
        role: ModelRole::Drone,
        purpose: None,
        provider: Provider::Deepseek,
        model_id: "deepseek-v4-flash".to_string(),
        usage: usage(1200, 340),
        created_at_ms: CREATED_AT_MS,
    }
}

fn sub_mind_input() -> RecordUsageInput {
    RecordUsageInput {
        session_id: None,
        message_id: None,
        project_id: None,
        task_id: None,
        drone_id: None,
        role: ModelRole::SubMind,
        purpose: Some("classify_dispatch".to_string()),
        provider: Provider::LocalJev,
        model_id: "jev-1.14".to_string(),
        usage: usage(50, 10),
        created_at_ms: CREATED_AT_MS,
    }
}

#[test]
fn new_usage_record_id_generates_distinct_lowercase_uuidv7_ids() {
    let mut ids = BTreeSet::new();
    for _ in 0..64 {
        let id = new_usage_record_id();
        assert_eq!(id.len(), 36, "id must be a canonical UUID string");
        assert!(
            id.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'-'),
            "id must be lowercase hex with dashes: {id}"
        );
        assert_eq!(
            id.as_bytes()[14],
            b'7',
            "id must carry the UUIDv7 version nibble: {id}"
        );
        ids.insert(id);
    }
    assert_eq!(ids.len(), 64, "ids must be distinct");
}

#[test]
fn validate_accepts_omp_and_reserved_sub_mind_shapes() {
    assert_eq!(validate_usage_record_input(&omp_input()), Ok(()));

    let mut mind = omp_input();
    mind.role = ModelRole::Mind;
    mind.provider = Provider::Zai;
    mind.model_id = "glm-5.3-flashx".to_string();
    mind.purpose = None;
    assert_eq!(validate_usage_record_input(&mind), Ok(()));

    assert_eq!(validate_usage_record_input(&sub_mind_input()), Ok(()));

    // Reserved Sub-Mind rows may omit the typed-question purpose.
    let mut without_purpose = sub_mind_input();
    without_purpose.purpose = None;
    assert_eq!(validate_usage_record_input(&without_purpose), Ok(()));

    // Absent costs stay absent and measured zeros stay zero; both are valid.
    let mut measured_zero = omp_input();
    measured_zero.usage.cost_total_usd = Some(0.0);
    measured_zero.usage.input_tokens = 0_u64.try_into().unwrap();
    assert_eq!(validate_usage_record_input(&measured_zero), Ok(()));
}

#[test]
fn validate_refuses_mismatched_or_unattributed_rows() {
    let mut session_only = omp_input();
    session_only.message_id = None;
    assert_eq!(
        validate_usage_record_input(&session_only),
        Err(UsageRecordValidationError::MismatchedSessionMessage)
    );

    let mut message_only = omp_input();
    message_only.session_id = None;
    assert_eq!(
        validate_usage_record_input(&message_only),
        Err(UsageRecordValidationError::MismatchedSessionMessage)
    );

    let mut empty_session = omp_input();
    empty_session.session_id = Some(String::new());
    assert_eq!(
        validate_usage_record_input(&empty_session),
        Err(UsageRecordValidationError::EmptyReference)
    );

    let mut control_message = omp_input();
    control_message.message_id = Some("bad\nmessage".to_string());
    assert_eq!(
        validate_usage_record_input(&control_message),
        Err(UsageRecordValidationError::ControlCharacterReference)
    );

    let mut scoped_empty = omp_input();
    scoped_empty.project_id = Some(String::new());
    assert_eq!(
        validate_usage_record_input(&scoped_empty),
        Err(UsageRecordValidationError::EmptyReference)
    );

    let mut scoped_control = omp_input();
    scoped_control.task_id = Some("bad\ttask".to_string());
    assert_eq!(
        validate_usage_record_input(&scoped_control),
        Err(UsageRecordValidationError::ControlCharacterReference)
    );
}

#[test]
fn validate_enforces_role_provider_and_purpose_coupling() {
    let mut sub_mind_with_session = sub_mind_input();
    sub_mind_with_session.session_id = Some("018f0000-0000-7000-8000-000000000001".to_string());
    sub_mind_with_session.message_id = Some("018f0000-0000-7000-8000-000000000002".to_string());
    assert_eq!(
        validate_usage_record_input(&sub_mind_with_session),
        Err(UsageRecordValidationError::SubMindSessionReference)
    );

    let mut omp_without_session = omp_input();
    omp_without_session.session_id = None;
    omp_without_session.message_id = None;
    assert_eq!(
        validate_usage_record_input(&omp_without_session),
        Err(UsageRecordValidationError::OmpRoleMissingSessionReference)
    );

    let mut sub_mind_chat_provider = sub_mind_input();
    sub_mind_chat_provider.provider = Provider::Deepseek;
    assert_eq!(
        validate_usage_record_input(&sub_mind_chat_provider),
        Err(UsageRecordValidationError::SubMindProviderRequired)
    );

    let mut chat_with_jev = omp_input();
    chat_with_jev.provider = Provider::LocalJev;
    assert_eq!(
        validate_usage_record_input(&chat_with_jev),
        Err(UsageRecordValidationError::ChatProviderRequired)
    );

    let mut purpose_on_chat = omp_input();
    purpose_on_chat.purpose = Some("classify_dispatch".to_string());
    assert_eq!(
        validate_usage_record_input(&purpose_on_chat),
        Err(UsageRecordValidationError::PurposeOutsideSubMind)
    );
}

#[test]
fn validate_enforces_model_id_and_numeric_bounds() {
    let mut empty_model = omp_input();
    empty_model.model_id = String::new();
    let error = validate_usage_record_input(&empty_model).expect_err("empty model id");
    assert_eq!(error, UsageRecordValidationError::EmptyModelId);
    assert_eq!(error.message(), "modelId must not be empty");

    let mut oversized_model = omp_input();
    oversized_model.model_id = "m".repeat(129);
    let error = validate_usage_record_input(&oversized_model).expect_err("oversized model id");
    assert_eq!(error, UsageRecordValidationError::OversizedModelId);
    assert_eq!(error.message(), "modelId must be at most 128 bytes");

    let mut spaced_model = omp_input();
    spaced_model.model_id = "deepseek v4".to_string();
    let error = validate_usage_record_input(&spaced_model).expect_err("spaced model id");
    assert_eq!(error, UsageRecordValidationError::InvalidModelId);
    assert_eq!(
        error.message(),
        "modelId must not contain whitespace or control characters"
    );

    let mut negative_cost = omp_input();
    negative_cost.usage.cost_input_usd = Some(-0.01);
    assert_eq!(
        validate_usage_record_input(&negative_cost),
        Err(UsageRecordValidationError::InvalidCost)
    );

    let mut nan_cost = omp_input();
    nan_cost.usage.cost_total_usd = Some(f64::NAN);
    assert_eq!(
        validate_usage_record_input(&nan_cost),
        Err(UsageRecordValidationError::InvalidCost)
    );

    let mut infinite_cost = omp_input();
    infinite_cost.usage.cost_output_usd = Some(f64::INFINITY);
    assert_eq!(
        validate_usage_record_input(&infinite_cost),
        Err(UsageRecordValidationError::InvalidCost)
    );

    let mut negative_time = omp_input();
    negative_time.created_at_ms = -1;
    assert_eq!(
        validate_usage_record_input(&negative_time),
        Err(UsageRecordValidationError::NegativeTimestamp)
    );
}
