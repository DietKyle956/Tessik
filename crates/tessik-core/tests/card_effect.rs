use tessik_contract::{
    CARD_EFFECT_ERROR_MAX_BYTES, CardAction, CardEffect, CardEffectOpenProviderSettings,
    CardEffectRetryTurn, CardEffectStartNewSession, CardEffectUseOtherProvider, CutoffKind,
    ModelRole, Provider, RoleAssignment, SessionKind, ThinkingLevel, TurnCutoff, TurnCutoffStatus,
};
use tessik_core::{
    CardEffectExecutionPlan, CardEffectHostFacts, CardEffectPlanOutcome, PreparedNewSession,
    SessionRecord, SessionRowStatus, build_new_session_renewal, card_actions_reference_cutoff,
    card_effect_cutoff_id, normalize_effect_error_message, plan_card_effect,
};

const CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
const SESSION_ID: &str = "0190d8f0-0000-7000-8000-000000000201";
const CUTOFF_ID: &str = "0190d8f0-0000-7000-8000-000000000901";
const NEW_SESSION_ID: &str = "0190d8f0-0000-7000-8000-000000000202";
const SESSION_DIR: &str = "session-1";

fn hash(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn open_settings(provider: Provider) -> CardEffect {
    CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings { provider })
}

fn retry_turn(cutoff_id: &str) -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: cutoff_id.to_string(),
    })
}

fn use_other_provider(target_role: ModelRole, provider: Provider) -> CardEffect {
    CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role,
        provider,
        cutoff_id: Some(CUTOFF_ID.to_string()),
    })
}

fn use_other_provider_without_cutoff(target_role: ModelRole, provider: Provider) -> CardEffect {
    CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role,
        provider,
        cutoff_id: None,
    })
}

fn start_new_session() -> CardEffect {
    CardEffect::StartNewSession(CardEffectStartNewSession {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

fn open_cutoff() -> TurnCutoff {
    TurnCutoff {
        id: CUTOFF_ID.to_string(),
        session_id: SESSION_ID.to_string(),
        project_id: None,
        task_id: None,
        drone_id: None,
        kind: CutoffKind::RateLimited,
        stop_reason: "error".to_string(),
        error_status: Some(429),
        error_id: None,
        retryable: Some(false),
        failed_message_id: None,
        card_id: Some(CARD_ID.to_string()),
        status: TurnCutoffStatus::Open,
        created_at: "2026-12-16T16:53:00.000Z".to_string(),
        resolved_at: None,
    }
}

fn open_session() -> SessionRecord {
    SessionRecord {
        id: SESSION_ID.to_string(),
        kind: SessionKind::Mind,
        drone_id: None,
        session_dir: SESSION_DIR.to_string(),
        native_session_file: "native-one.jsonl".to_string(),
        stamp: hash('a'),
        prompt_hash: hash('b'),
        tools_hash: hash('c'),
        cwd: "/tmp/work".to_string(),
        status: SessionRowStatus::Open,
        created_at_ms: 1000,
        updated_at_ms: 1000,
        closed_at_ms: None,
    }
}

fn prepared_new_session() -> PreparedNewSession {
    PreparedNewSession {
        previous_session_id: SESSION_ID.to_string(),
        id: NEW_SESSION_ID.to_string(),
        kind: SessionKind::Mind,
        session_dir: SESSION_DIR.to_string(),
        native_session_file: "native-two.jsonl".to_string(),
        stamp: hash('a'),
        prompt_hash: hash('b'),
        tools_hash: hash('c'),
        cwd: "/tmp/work".to_string(),
        created_at_ms: 2000,
    }
}

fn assignment(provider: Provider, model_id: &str) -> RoleAssignment {
    RoleAssignment {
        provider,
        model_id: model_id.to_string(),
        thinking_level: Some(ThinkingLevel::High),
    }
}

fn action(id: &str, effect: Option<CardEffect>) -> CardAction {
    CardAction {
        id: id.to_string(),
        label: id.to_string(),
        default: None,
        danger: None,
        declines: None,
        effect,
    }
}

#[test]
fn open_provider_settings_plans_for_chat_providers() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts::default();
    for provider in [Provider::Deepseek, Provider::Zai] {
        assert_eq!(
            plan_card_effect(
                &open_settings(provider),
                CARD_ID,
                Some(SESSION_ID),
                Some(&cutoff),
                Some(&session),
                &facts,
            ),
            CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::OpenProviderSettings {
                provider
            })
        );
    }
}

#[test]
fn open_provider_settings_refuses_non_chat_provider_before_host_failure() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts {
        host_failure: Some("host unavailable".to_string()),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &open_settings(Provider::LocalJev),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "provider settings require a chat provider".to_string()
        }
    );
}

#[test]
fn host_failure_fails_effect_without_mutation() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts {
        host_failure: Some("host unavailable".to_string()),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &open_settings(Provider::Deepseek),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "host unavailable".to_string()
        }
    );
}

#[test]
fn retry_turn_plans_for_open_linked_cutoff_and_open_session() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts::default();
    let expected = CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::RetryTurn {
        session_id: SESSION_ID.to_string(),
    });
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        expected
    );
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            None,
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        expected
    );
}

#[test]
fn retry_turn_refuses_invalid_cutoff_preconditions() {
    let session = open_session();
    let facts = CardEffectHostFacts::default();
    let plan = |cutoff: Option<&TurnCutoff>, card_session_id: Option<&str>| {
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            card_session_id,
            cutoff,
            Some(&session),
            &facts,
        )
    };
    assert_eq!(
        plan(None, Some(SESSION_ID)),
        CardEffectPlanOutcome::Failed {
            message: "cutoff not found".to_string()
        }
    );

    let mut wrong_id = open_cutoff();
    wrong_id.id = "0190d8f0-0000-7000-8000-000000000902".to_string();
    assert_eq!(
        plan(Some(&wrong_id), Some(SESSION_ID)),
        CardEffectPlanOutcome::Failed {
            message: "cutoff does not match the effect".to_string()
        }
    );

    for status in [TurnCutoffStatus::Resolved, TurnCutoffStatus::Dismissed] {
        let mut closed = open_cutoff();
        closed.status = status;
        assert_eq!(
            plan(Some(&closed), Some(SESSION_ID)),
            CardEffectPlanOutcome::Failed {
                message: "cutoff is not open".to_string()
            }
        );
    }

    let mut unlinked = open_cutoff();
    unlinked.card_id = None;
    assert_eq!(
        plan(Some(&unlinked), Some(SESSION_ID)),
        CardEffectPlanOutcome::Failed {
            message: "cutoff is not linked to this card".to_string()
        }
    );
    let mut other_card = open_cutoff();
    other_card.card_id = Some("0190d8f0-0000-7000-8000-000000000102".to_string());
    assert_eq!(
        plan(Some(&other_card), Some(SESSION_ID)),
        CardEffectPlanOutcome::Failed {
            message: "cutoff is not linked to this card".to_string()
        }
    );

    let mut other_session = open_cutoff();
    other_session.session_id = "0190d8f0-0000-7000-8000-000000000202".to_string();
    assert_eq!(
        plan(Some(&other_session), Some(SESSION_ID)),
        CardEffectPlanOutcome::Failed {
            message: "cutoff session does not match the card session".to_string()
        }
    );
}

#[test]
fn retry_turn_refuses_missing_or_closed_session() {
    let cutoff = open_cutoff();
    let facts = CardEffectHostFacts::default();
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            None,
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "session not found".to_string()
        }
    );

    let mut wrong_session = open_session();
    wrong_session.id = NEW_SESSION_ID.to_string();
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&wrong_session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "session does not match the cutoff".to_string()
        }
    );

    let mut closed_session = open_session();
    closed_session.status = SessionRowStatus::Closed;
    closed_session.closed_at_ms = Some(2000);
    closed_session.updated_at_ms = 2000;
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&closed_session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "session is not open".to_string()
        }
    );
}

#[test]
fn host_failure_applies_to_retry_after_cutoff_and_session_checks() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts {
        host_failure: Some("host unavailable".to_string()),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "host unavailable".to_string()
        }
    );
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            None,
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "cutoff not found".to_string()
        }
    );
}

fn use_other_provider_facts(provider: Provider, model_id: &str) -> CardEffectHostFacts {
    CardEffectHostFacts {
        other_provider_configured: true,
        other_provider_assignment: Some(assignment(provider, model_id)),
        ..CardEffectHostFacts::default()
    }
}

#[test]
fn use_other_provider_plans_repinned_chat_role_defaults() {
    let cutoff = open_cutoff();
    let session = open_session();
    let cases = [
        (ModelRole::Mind, Provider::Zai, "glm-5.3-flashx"),
        (ModelRole::Drone, Provider::Deepseek, "deepseek-v4-flash"),
        (
            ModelRole::SpecialCircumstances,
            Provider::Deepseek,
            "deepseek-v4-flash",
        ),
    ];
    for (role, provider, model_id) in cases {
        let facts = use_other_provider_facts(provider, model_id);
        assert_eq!(
            plan_card_effect(
                &use_other_provider(role, provider),
                CARD_ID,
                Some(SESSION_ID),
                Some(&cutoff),
                Some(&session),
                &facts,
            ),
            CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::UseOtherProvider {
                session_id: SESSION_ID.to_string(),
                role,
                assignment: assignment(provider, model_id),
            })
        );
    }
}

#[test]
fn use_other_provider_requires_configured_other_provider() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts {
        other_provider_configured: false,
        other_provider_assignment: Some(assignment(Provider::Zai, "glm-5.3-flashx")),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &use_other_provider(ModelRole::Drone, Provider::Zai),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "provider is not configured".to_string()
        }
    );
}

#[test]
fn use_other_provider_host_failure_precedes_host_facts() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts {
        other_provider_configured: false,
        host_failure: Some("host unavailable".to_string()),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &use_other_provider(ModelRole::Drone, Provider::Zai),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "host unavailable".to_string()
        }
    );
}

#[test]
fn use_other_provider_refuses_non_chat_provider_and_role() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = use_other_provider_facts(Provider::LocalJev, "jev-1.14");
    assert_eq!(
        plan_card_effect(
            &use_other_provider(ModelRole::Drone, Provider::LocalJev),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "use other provider requires a chat provider".to_string()
        }
    );

    let facts = use_other_provider_facts(Provider::Zai, "glm-5.3-flashx");
    assert_eq!(
        plan_card_effect(
            &use_other_provider(ModelRole::SubMind, Provider::Zai),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "target role must be a chat role".to_string()
        }
    );
}

#[test]
fn use_other_provider_requires_present_valid_matching_default_assignment() {
    let cutoff = open_cutoff();
    let session = open_session();
    let plan = |facts: &CardEffectHostFacts| {
        plan_card_effect(
            &use_other_provider(ModelRole::Mind, Provider::Zai),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            facts,
        )
    };

    let mut missing = use_other_provider_facts(Provider::Zai, "glm-5.3-flashx");
    missing.other_provider_assignment = None;
    assert_eq!(
        plan(&missing),
        CardEffectPlanOutcome::Failed {
            message: "other provider assignment is not available".to_string()
        }
    );

    let invalid = CardEffectHostFacts {
        other_provider_configured: true,
        other_provider_assignment: Some(RoleAssignment {
            provider: Provider::Zai,
            model_id: "glm-5.3-flashx".to_string(),
            thinking_level: None,
        }),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan(&invalid),
        CardEffectPlanOutcome::Failed {
            message: "chat model roles require a thinking level".to_string()
        }
    );

    let mismatch = use_other_provider_facts(Provider::Deepseek, "deepseek-v4-flash");
    assert_eq!(
        plan(&mismatch),
        CardEffectPlanOutcome::Failed {
            message: "other provider assignment does not match the selected provider".to_string()
        }
    );

    let non_default = use_other_provider_facts(Provider::Zai, "custom-model");
    assert_eq!(
        plan(&non_default),
        CardEffectPlanOutcome::Failed {
            message: "other provider assignment does not match the role default".to_string()
        }
    );
}

#[test]
fn null_cutoff_use_other_provider_plans_special_circumstances_override() {
    let facts = use_other_provider_facts(Provider::Zai, "glm-5.3-flashx");
    assert_eq!(
        plan_card_effect(
            &use_other_provider_without_cutoff(ModelRole::SpecialCircumstances, Provider::Zai,),
            CARD_ID,
            None,
            None,
            None,
            &facts,
        ),
        CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::OverrideRole {
            role: ModelRole::SpecialCircumstances,
            assignment: assignment(Provider::Zai, "glm-5.3-flashx"),
        })
    );

    // A card Session id is not a substitute for a cutoff or Session record.
    assert_eq!(
        plan_card_effect(
            &use_other_provider_without_cutoff(ModelRole::SpecialCircumstances, Provider::Zai,),
            CARD_ID,
            Some(SESSION_ID),
            None,
            None,
            &facts,
        ),
        CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::OverrideRole {
            role: ModelRole::SpecialCircumstances,
            assignment: assignment(Provider::Zai, "glm-5.3-flashx"),
        })
    );
}

#[test]
fn null_cutoff_use_other_provider_refuses_non_special_roles() {
    let facts = use_other_provider_facts(Provider::Zai, "glm-5.3-flashx");
    for role in [ModelRole::Mind, ModelRole::Drone, ModelRole::SubMind] {
        assert_eq!(
            plan_card_effect(
                &use_other_provider_without_cutoff(role, Provider::Zai),
                CARD_ID,
                None,
                None,
                None,
                &facts,
            ),
            CardEffectPlanOutcome::Failed {
                message: "null cutoff use other provider requires the special_circumstances role"
                    .to_string()
            },
            "role {role:?} must be refused without a cutoff"
        );
    }
}

#[test]
fn null_cutoff_use_other_provider_enforces_host_and_assignment_facts() {
    let override_effect =
        use_other_provider_without_cutoff(ModelRole::SpecialCircumstances, Provider::Zai);

    // Host failure precedes every other fact check.
    let facts = CardEffectHostFacts {
        host_failure: Some("host unavailable".to_string()),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(&override_effect, CARD_ID, None, None, None, &facts),
        CardEffectPlanOutcome::Failed {
            message: "host unavailable".to_string()
        }
    );

    // Even a wrong target role reports the host failure first.
    let drone_effect = use_other_provider_without_cutoff(ModelRole::Drone, Provider::Zai);
    assert_eq!(
        plan_card_effect(&drone_effect, CARD_ID, None, None, None, &facts),
        CardEffectPlanOutcome::Failed {
            message: "host unavailable".to_string()
        }
    );

    let mut unconfigured = use_other_provider_facts(Provider::Zai, "glm-5.3-flashx");
    unconfigured.other_provider_configured = false;
    assert_eq!(
        plan_card_effect(&override_effect, CARD_ID, None, None, None, &unconfigured),
        CardEffectPlanOutcome::Failed {
            message: "provider is not configured".to_string()
        }
    );

    let mut missing = use_other_provider_facts(Provider::Zai, "glm-5.3-flashx");
    missing.other_provider_assignment = None;
    assert_eq!(
        plan_card_effect(&override_effect, CARD_ID, None, None, None, &missing),
        CardEffectPlanOutcome::Failed {
            message: "other provider assignment is not available".to_string()
        }
    );

    let mismatch = use_other_provider_facts(Provider::Deepseek, "deepseek-v4-flash");
    assert_eq!(
        plan_card_effect(&override_effect, CARD_ID, None, None, None, &mismatch),
        CardEffectPlanOutcome::Failed {
            message: "other provider assignment does not match the selected provider".to_string()
        }
    );

    let non_default = use_other_provider_facts(Provider::Zai, "custom-model");
    assert_eq!(
        plan_card_effect(&override_effect, CARD_ID, None, None, None, &non_default),
        CardEffectPlanOutcome::Failed {
            message: "other provider assignment does not match the role default".to_string()
        }
    );
}

#[test]
fn use_other_provider_runs_cutoff_and_session_checks_first() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = use_other_provider_facts(Provider::Zai, "glm-5.3-flashx");
    assert_eq!(
        plan_card_effect(
            &use_other_provider(ModelRole::Drone, Provider::Zai),
            CARD_ID,
            Some(SESSION_ID),
            None,
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "cutoff not found".to_string()
        }
    );
    let mut closed_session = open_session();
    closed_session.status = SessionRowStatus::Closed;
    closed_session.closed_at_ms = Some(2000);
    closed_session.updated_at_ms = 2000;
    assert_eq!(
        plan_card_effect(
            &use_other_provider(ModelRole::Drone, Provider::Zai),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&closed_session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "session is not open".to_string()
        }
    );
}

fn prepared_facts(prepared: Option<PreparedNewSession>) -> CardEffectHostFacts {
    CardEffectHostFacts {
        prepared_new_session: prepared,
        ..CardEffectHostFacts::default()
    }
}

#[test]
fn start_new_session_plans_with_valid_prepared_session() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = prepared_facts(Some(prepared_new_session()));
    assert_eq!(
        plan_card_effect(
            &start_new_session(),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::StartNewSession {
            previous_session_id: SESSION_ID.to_string(),
            session_id: NEW_SESSION_ID.to_string(),
            session_dir: SESSION_DIR.to_string(),
        })
    );
}

#[test]
fn start_new_session_requires_prepared_session_and_applies_host_failure_first() {
    let cutoff = open_cutoff();
    let session = open_session();
    assert_eq!(
        plan_card_effect(
            &start_new_session(),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &prepared_facts(None),
        ),
        CardEffectPlanOutcome::Failed {
            message: "new session was not prepared".to_string()
        }
    );

    let facts = CardEffectHostFacts {
        host_failure: Some("host unavailable".to_string()),
        prepared_new_session: None,
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &start_new_session(),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "host unavailable".to_string()
        }
    );
}

#[test]
fn start_new_session_validates_prepared_session_against_previous_session() {
    let cutoff = open_cutoff();
    let session = open_session();
    let plan = |prepared: PreparedNewSession| {
        plan_card_effect(
            &start_new_session(),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &prepared_facts(Some(prepared)),
        )
    };

    let mut wrong_previous = prepared_new_session();
    wrong_previous.previous_session_id = NEW_SESSION_ID.to_string();
    assert_eq!(
        plan(wrong_previous),
        CardEffectPlanOutcome::Failed {
            message: "new session does not replace the cutoff session".to_string()
        }
    );

    let mut wrong_kind = prepared_new_session();
    wrong_kind.kind = SessionKind::Drone;
    assert_eq!(
        plan(wrong_kind),
        CardEffectPlanOutcome::Failed {
            message: "new session kind must match the previous session".to_string()
        }
    );

    let mut wrong_dir = prepared_new_session();
    wrong_dir.session_dir = "session-2".to_string();
    assert_eq!(
        plan(wrong_dir),
        CardEffectPlanOutcome::Failed {
            message: "renewal session directory must match previous session directory".to_string()
        }
    );

    let mut reused_id = prepared_new_session();
    reused_id.id = SESSION_ID.to_string();
    assert_eq!(
        plan(reused_id),
        CardEffectPlanOutcome::Failed {
            message: "renewal session id must differ from previous session id".to_string()
        }
    );

    let mut negative_timestamp = prepared_new_session();
    negative_timestamp.created_at_ms = -1;
    assert_eq!(
        plan(negative_timestamp),
        CardEffectPlanOutcome::Failed {
            message: "session timestamp is invalid".to_string()
        }
    );

    let mut earlier_timestamp = prepared_new_session();
    earlier_timestamp.created_at_ms = 999;
    assert_eq!(
        plan(earlier_timestamp),
        CardEffectPlanOutcome::Failed {
            message: "new session timestamp precedes the previous session".to_string()
        }
    );

    let mut bad_stamp = prepared_new_session();
    bad_stamp.stamp = "A".repeat(64);
    assert_eq!(
        plan(bad_stamp),
        CardEffectPlanOutcome::Failed {
            message: "session stamp must be 64 lowercase hex characters".to_string()
        }
    );

    let mut empty_file = prepared_new_session();
    empty_file.native_session_file = String::new();
    assert_eq!(
        plan(empty_file),
        CardEffectPlanOutcome::Failed {
            message: "session file reference is invalid".to_string()
        }
    );
}

#[test]
fn start_new_session_runs_cutoff_and_session_checks_before_prepared_facts() {
    let session = open_session();
    let facts = prepared_facts(None);
    assert_eq!(
        plan_card_effect(
            &start_new_session(),
            CARD_ID,
            Some(SESSION_ID),
            None,
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "cutoff not found".to_string()
        }
    );
    let cutoff = open_cutoff();
    let mut closed_session = open_session();
    closed_session.status = SessionRowStatus::Closed;
    closed_session.closed_at_ms = Some(2000);
    closed_session.updated_at_ms = 2000;
    assert_eq!(
        plan_card_effect(
            &start_new_session(),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&closed_session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "session is not open".to_string()
        }
    );
}

#[test]
fn normalize_effect_error_message_trims_and_falls_back_when_empty() {
    assert_eq!(normalize_effect_error_message(""), "effect failed");
    assert_eq!(normalize_effect_error_message("  \n\t "), "effect failed");
    assert_eq!(normalize_effect_error_message("  boom  "), "boom");
    let at_limit = "x".repeat(CARD_EFFECT_ERROR_MAX_BYTES);
    assert_eq!(normalize_effect_error_message(&at_limit), at_limit);
}

#[test]
fn normalize_effect_error_message_caps_at_char_boundary() {
    let over_ascii = "x".repeat(CARD_EFFECT_ERROR_MAX_BYTES + 64);
    let normalized = normalize_effect_error_message(&over_ascii);
    assert_eq!(normalized.len(), CARD_EFFECT_ERROR_MAX_BYTES);
    assert!(normalized.chars().all(|ch| ch == 'x'));

    let multibyte = "é".repeat(CARD_EFFECT_ERROR_MAX_BYTES);
    let normalized = normalize_effect_error_message(&multibyte);
    assert_eq!(normalized.len(), CARD_EFFECT_ERROR_MAX_BYTES);
    assert_eq!(normalized.chars().count(), CARD_EFFECT_ERROR_MAX_BYTES / 2);

    let boundary = format!("a{}", "é".repeat(600));
    let normalized = normalize_effect_error_message(&boundary);
    assert_eq!(normalized.len(), CARD_EFFECT_ERROR_MAX_BYTES - 1);
    assert_eq!(normalized.chars().count(), 1 + 511);
    assert!(normalized.starts_with('a'));
}

#[test]
fn host_failure_messages_are_normalized() {
    let cutoff = open_cutoff();
    let session = open_session();
    let facts = CardEffectHostFacts {
        host_failure: Some("  host unavailable  ".to_string()),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "host unavailable".to_string()
        }
    );

    let facts = CardEffectHostFacts {
        host_failure: Some("   ".to_string()),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &open_settings(Provider::Deepseek),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "effect failed".to_string()
        }
    );

    let facts = CardEffectHostFacts {
        host_failure: Some("y".repeat(CARD_EFFECT_ERROR_MAX_BYTES + 10)),
        ..CardEffectHostFacts::default()
    };
    assert_eq!(
        plan_card_effect(
            &retry_turn(CUTOFF_ID),
            CARD_ID,
            Some(SESSION_ID),
            Some(&cutoff),
            Some(&session),
            &facts,
        ),
        CardEffectPlanOutcome::Failed {
            message: "y".repeat(CARD_EFFECT_ERROR_MAX_BYTES)
        }
    );
}

#[test]
fn card_actions_reference_cutoff_matches_typed_effect_payloads() {
    let referenced = [
        action("retry", Some(retry_turn(CUTOFF_ID))),
        action(
            "other",
            Some(use_other_provider(ModelRole::Drone, Provider::Zai)),
        ),
        action("new", Some(start_new_session())),
    ];
    for action in &referenced {
        assert!(
            card_actions_reference_cutoff(std::slice::from_ref(action), CUTOFF_ID),
            "action {} must reference the cutoff",
            action.id
        );
    }
    assert!(card_actions_reference_cutoff(&referenced, CUTOFF_ID));

    let other_cutoff = "0190d8f0-0000-7000-8000-000000000902";
    let unreferenced = [
        action("none", None),
        action("settings", Some(open_settings(Provider::Deepseek))),
        action("other-retry", Some(retry_turn(other_cutoff))),
    ];
    for action in &unreferenced {
        assert!(
            !card_actions_reference_cutoff(std::slice::from_ref(action), CUTOFF_ID),
            "action {} must not reference the cutoff",
            action.id
        );
    }
    assert!(!card_actions_reference_cutoff(&unreferenced, CUTOFF_ID));
    assert!(!card_actions_reference_cutoff(&[], CUTOFF_ID));
}

#[test]
fn card_effect_cutoff_id_extracts_typed_effect_cutoff() {
    assert_eq!(
        card_effect_cutoff_id(&retry_turn(CUTOFF_ID)),
        Some(CUTOFF_ID)
    );
    assert_eq!(
        card_effect_cutoff_id(&use_other_provider(ModelRole::Drone, Provider::Zai)),
        Some(CUTOFF_ID)
    );
    assert_eq!(card_effect_cutoff_id(&start_new_session()), Some(CUTOFF_ID));
    assert_eq!(
        card_effect_cutoff_id(&open_settings(Provider::Deepseek)),
        None
    );
}

#[test]
fn build_new_session_renewal_constructs_and_validates_renewal() {
    let renewal = build_new_session_renewal(&prepared_new_session()).expect("valid renewal");
    assert_eq!(renewal.previous_session_id, SESSION_ID);
    assert_eq!(renewal.id, NEW_SESSION_ID);
    assert_eq!(renewal.kind, SessionKind::Mind);
    assert_eq!(renewal.session_dir, SESSION_DIR);
    assert_eq!(renewal.created_at_ms, 2000);

    let mut invalid = prepared_new_session();
    invalid.id = SESSION_ID.to_string();
    assert_eq!(
        build_new_session_renewal(&invalid),
        Err(tessik_core::SessionLedgerError::SessionIdUnchanged)
    );
}
