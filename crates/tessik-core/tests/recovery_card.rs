use tessik_contract::{
    CardAction, CardActionAuthoring, CardAuthor, CardEffect, CardEffectOpenProviderSettings,
    CardEffectRetryTurn, CardEffectStartNewSession, CardEffectUseOtherProvider, CutoffKind,
    ModelRole, Provider,
};
use tessik_core::{
    CardAuthorScope, CardIds, CardValidationError, ProviderConflictCardInput, RecoveryCardInput,
    emit_card, other_chat_provider, provider_conflict_card_authoring, provider_display_name,
    recovery_card_authoring,
};

const PROJECT_ID: &str = "0190d8f0-0000-7000-8000-000000000003";
const TASK_ID: &str = "0190d8f0-0000-7000-8000-000000000004";
const DRONE_ID: &str = "0190d8f0-0000-7000-8000-000000000005";
const SESSION_ID: &str = "0190d8f0-0000-7000-8000-000000000002";
const CUTOFF_ID: &str = "0190d8f0-0000-7000-8000-000000000901";
const CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
const REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000102";

fn ids() -> CardIds {
    CardIds {
        card_id: CARD_ID.to_string(),
        revision_id: REVISION_ID.to_string(),
    }
}

fn input(
    kind: CutoffKind,
    provider: Provider,
    target_role: ModelRole,
    other_provider_configured: bool,
) -> RecoveryCardInput<'static> {
    RecoveryCardInput {
        kind,
        cutoff_id: CUTOFF_ID,
        session_id: SESSION_ID,
        project_id: Some(PROJECT_ID),
        task_id: Some(TASK_ID),
        drone_id: Some(DRONE_ID),
        provider,
        target_role,
        other_provider_configured,
    }
}

fn retry_turn() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

fn start_new_session() -> CardEffect {
    CardEffect::StartNewSession(CardEffectStartNewSession {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

fn open_settings(provider: Provider) -> CardEffect {
    CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings { provider })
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

fn conflict_input(
    special_circumstances_provider: Provider,
    other_provider_configured: bool,
) -> ProviderConflictCardInput<'static> {
    ProviderConflictCardInput {
        project_id: Some(PROJECT_ID),
        task_id: Some(TASK_ID),
        drone_id: Some(DRONE_ID),
        special_circumstances_provider,
        other_provider_configured,
    }
}

fn expected_action(
    id: &str,
    label: &str,
    default: bool,
    effect: CardEffect,
) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default: default.then_some(true),
        danger: None,
        declines: None,
        effect: Some(effect),
    }
}

#[test]
fn provider_display_names_are_human_readable_and_wire_values_stay_canonical() {
    assert_eq!(provider_display_name(Provider::Deepseek), "DeepSeek");
    assert_eq!(provider_display_name(Provider::Zai), "z.AI");
    let local = provider_display_name(Provider::LocalJev);
    assert!(!local.is_empty());
    assert_eq!(local, local.trim());

    assert_eq!(other_chat_provider(Provider::Deepseek), Some(Provider::Zai));
    assert_eq!(other_chat_provider(Provider::Zai), Some(Provider::Deepseek));
    assert_eq!(other_chat_provider(Provider::LocalJev), None);

    let effect = use_other_provider(ModelRole::Drone, Provider::Zai);
    assert_eq!(
        serde_json::to_value(&effect).expect("effect serializes"),
        serde_json::json!({
            "type": "use_other_provider",
            "content": {
                "targetRole": "drone",
                "provider": "zai",
                "cutoffId": CUTOFF_ID,
            },
        })
    );
}

#[test]
fn auth_missing_card_uses_provider_display_name_and_open_settings_action() {
    for (provider, display) in [(Provider::Deepseek, "DeepSeek"), (Provider::Zai, "z.AI")] {
        let authoring = recovery_card_authoring(&input(
            CutoffKind::AuthMissing,
            provider,
            ModelRole::Mind,
            false,
        ));
        assert_eq!(authoring.title, format!("Add your {display} key"));
        assert_eq!(
            authoring.body,
            format!(
                "Tessik can't use {display} because no API key is saved. Add one in Settings; \
                 the unfinished turn will run again once the key is verified."
            )
        );
        assert_eq!(
            authoring.actions,
            vec![expected_action(
                "action_open_settings",
                "Open Settings",
                true,
                open_settings(provider),
            )]
        );
    }
}

#[test]
fn auth_rejected_card_uses_provider_display_name_and_replace_key_action() {
    for (provider, display) in [(Provider::Deepseek, "DeepSeek"), (Provider::Zai, "z.AI")] {
        let authoring = recovery_card_authoring(&input(
            CutoffKind::AuthRejected,
            provider,
            ModelRole::Drone,
            false,
        ));
        assert_eq!(authoring.title, format!("Your {display} key was rejected"));
        assert_eq!(
            authoring.body,
            format!(
                "{display} did not accept the saved API key. Replace it in Settings; \
                 the unfinished turn will run again once the key is verified."
            )
        );
        assert_eq!(
            authoring.actions,
            vec![expected_action(
                "action_open_settings",
                "Replace key",
                true,
                open_settings(provider),
            )]
        );
    }
}

#[test]
fn rate_limited_card_offers_other_provider_only_when_configured() {
    let authoring = recovery_card_authoring(&input(
        CutoffKind::RateLimited,
        Provider::Deepseek,
        ModelRole::Mind,
        true,
    ));
    assert_eq!(authoring.title, "DeepSeek is limiting requests");
    assert_eq!(
        authoring.body,
        "The provider paused new work for now. You can try the turn again, or use z.AI for this role."
    );
    assert_eq!(
        authoring.actions,
        vec![
            expected_action("action_retry", "Try again", true, retry_turn()),
            expected_action(
                "action_use_other_provider",
                "Use z.AI",
                false,
                use_other_provider(ModelRole::Mind, Provider::Zai),
            ),
        ]
    );
    assert_eq!(authoring.actions[0].default, Some(true));
    assert_ne!(authoring.actions[1].default, Some(true));

    let authoring = recovery_card_authoring(&input(
        CutoffKind::RateLimited,
        Provider::Zai,
        ModelRole::SpecialCircumstances,
        true,
    ));
    assert_eq!(authoring.title, "z.AI is limiting requests");
    assert_eq!(
        authoring.body,
        "The provider paused new work for now. You can try the turn again, or use DeepSeek for this role."
    );
    assert_eq!(
        authoring.actions,
        vec![
            expected_action("action_retry", "Try again", true, retry_turn()),
            expected_action(
                "action_use_other_provider",
                "Use DeepSeek",
                false,
                use_other_provider(ModelRole::SpecialCircumstances, Provider::Deepseek),
            ),
        ]
    );

    let unconfigured = recovery_card_authoring(&input(
        CutoffKind::RateLimited,
        Provider::Deepseek,
        ModelRole::Drone,
        false,
    ));
    assert_eq!(
        unconfigured.actions,
        vec![expected_action(
            "action_retry",
            "Try again",
            true,
            retry_turn(),
        )]
    );
    assert_eq!(unconfigured.title, "DeepSeek is limiting requests");

    let local = recovery_card_authoring(&input(
        CutoffKind::RateLimited,
        Provider::LocalJev,
        ModelRole::SubMind,
        true,
    ));
    assert_eq!(local.title, "local JEV is limiting requests");
    assert_eq!(
        local.body,
        "The provider paused new work for now. You can try the turn again."
    );
    assert_eq!(
        local.actions,
        vec![expected_action(
            "action_retry",
            "Try again",
            true,
            retry_turn(),
        )]
    );
}

#[test]
fn provider_conflict_card_offers_other_provider_when_configured() {
    for (provider, other) in [
        (Provider::Deepseek, Provider::Zai),
        (Provider::Zai, Provider::Deepseek),
    ] {
        let authoring = provider_conflict_card_authoring(&conflict_input(provider, true))
            .expect("chat providers author a provider-conflict Card");
        assert_eq!(authoring.title, "The review needs a different provider");
        assert_eq!(
            authoring.body,
            format!(
                "Tessik can't start this review because the review and the reviewed Drone both \
                 use {}, and a review must run on a provider other than the reviewed Drone's. \
                 Use {} for this review instead.",
                provider_display_name(provider),
                provider_display_name(other)
            )
        );
        assert_eq!(
            authoring.actions,
            vec![expected_action(
                "action_use_other_provider",
                &format!("Use {}", provider_display_name(other)),
                true,
                use_other_provider_without_cutoff(ModelRole::SpecialCircumstances, other),
            )]
        );
        assert_eq!(
            serde_json::to_value(
                authoring.actions[0]
                    .effect
                    .clone()
                    .expect("action carries an effect")
            )
            .expect("effect serializes"),
            serde_json::json!({
                "type": "use_other_provider",
                "content": {
                    "targetRole": "special_circumstances",
                    "provider": other,
                    "cutoffId": null,
                },
            })
        );
    }
}

#[test]
fn provider_conflict_card_offers_open_settings_when_other_provider_unconfigured() {
    // The other chat provider exists but its key is not configured, so the
    // Card routes the Citizen to Settings to add that key.
    let unconfigured = provider_conflict_card_authoring(&conflict_input(Provider::Deepseek, false))
        .expect("chat provider authors a provider-conflict Card");
    assert_eq!(unconfigured.title, "The review needs a different provider");
    assert_eq!(
        unconfigured.body,
        "Tessik can't start this review because the review and the reviewed Drone both use \
         DeepSeek, and a review must run on a provider other than the reviewed Drone's. Open \
         Settings to add the z.AI key."
    );
    assert_eq!(
        unconfigured.actions,
        vec![expected_action(
            "action_open_settings",
            "Add z.AI key",
            true,
            open_settings(Provider::Zai),
        )]
    );
}

#[test]
fn provider_conflict_card_refuses_non_chat_provider() {
    // local JEV has no other chat provider, and Card effect planning refuses
    // `OpenProviderSettings` for non-chat providers, so authoring must fail
    // closed with a typed error instead of emitting an unanswerable Card.
    for other_provider_configured in [true, false] {
        let error = provider_conflict_card_authoring(&conflict_input(
            Provider::LocalJev,
            other_provider_configured,
        ))
        .expect_err("non-chat providers must be refused");
        assert_eq!(error.provider, Provider::LocalJev);
        assert_eq!(error.code(), "provider_conflict_non_chat_provider");
        assert_eq!(
            error.message(),
            "provider-conflict recovery requires a chat provider"
        );
        let rendered = error.to_string();
        assert_eq!(rendered, error.message());
        let as_error: Box<dyn std::error::Error> = Box::new(error);
        assert_eq!(as_error.to_string(), error.message());
    }
}

#[test]
fn provider_conflict_card_populates_scope_and_stays_pure() {
    let authoring = provider_conflict_card_authoring(&conflict_input(Provider::Zai, true))
        .expect("chat provider authors a provider-conflict Card");
    assert_eq!(authoring.project_id.as_deref(), Some(PROJECT_ID));
    assert_eq!(authoring.task_id.as_deref(), Some(TASK_ID));
    assert_eq!(authoring.drone_id.as_deref(), Some(DRONE_ID));
    // The review never started: no Session row exists to reference.
    assert!(authoring.session_id.is_none());
    assert!(authoring.evidence.is_none());

    let minimal = provider_conflict_card_authoring(&ProviderConflictCardInput {
        project_id: None,
        task_id: None,
        drone_id: None,
        special_circumstances_provider: Provider::Deepseek,
        other_provider_configured: false,
    })
    .expect("chat provider authors a provider-conflict Card");
    assert!(minimal.project_id.is_none());
    assert!(minimal.task_id.is_none());
    assert!(minimal.drone_id.is_none());
    assert!(minimal.session_id.is_none());

    // The builder is pure: repeated calls with the same facts agree.
    assert_eq!(
        provider_conflict_card_authoring(&conflict_input(Provider::Zai, true))
            .expect("chat provider authors a provider-conflict Card"),
        authoring
    );

    // The host-authored Card emits with a single default action and passes
    // the null-cutoff effect through unchanged.
    let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), 1_790_000_000_000)
        .expect("host provider-conflict card must emit");
    assert_eq!(emitted.card.author, CardAuthor::Host);
    assert_eq!(emitted.card.title, authoring.title);
    assert!(emitted.card.session_id.is_none());
    assert_eq!(emitted.card.actions.len(), 1);
    assert_eq!(emitted.card.actions[0].default, Some(true));
    assert_eq!(emitted.card.actions[0].effect, authoring.actions[0].effect);
}

#[test]
fn context_overflow_card_starts_a_new_conversation() {
    let authoring = recovery_card_authoring(&input(
        CutoffKind::ContextOverflow,
        Provider::Deepseek,
        ModelRole::Drone,
        false,
    ));
    assert_eq!(authoring.title, "This conversation is too long to continue");
    assert_eq!(
        authoring.body,
        "Tessik could not fit the conversation into the model's context even after compacting \
         it. Start a new conversation for this Task; the Task and its records stay."
    );
    assert_eq!(
        authoring.actions,
        vec![expected_action(
            "action_start_new_session",
            "Start new conversation",
            true,
            start_new_session(),
        )]
    );
}

#[test]
fn network_transient_and_unknown_cards_retry_the_turn() {
    let authoring = recovery_card_authoring(&input(
        CutoffKind::NetworkTransient,
        Provider::Zai,
        ModelRole::Mind,
        true,
    ));
    assert_eq!(authoring.title, "Could not reach z.AI");
    assert_eq!(
        authoring.body,
        "The connection to z.AI failed twice. Try the turn again when you're ready."
    );
    assert_eq!(
        authoring.actions,
        vec![expected_action(
            "action_retry",
            "Try again",
            true,
            retry_turn(),
        )]
    );

    let authoring = recovery_card_authoring(&input(
        CutoffKind::Unknown,
        Provider::Deepseek,
        ModelRole::Drone,
        false,
    ));
    assert_eq!(authoring.title, "DeepSeek could not finish this turn");
    assert_eq!(
        authoring.body,
        "The provider returned an error Tessik does not recognize. Try the turn again, or \
         check Activity for details."
    );
    assert_eq!(
        authoring.actions,
        vec![expected_action(
            "action_retry",
            "Try again",
            true,
            retry_turn(),
        )]
    );
}

#[test]
fn builder_populates_scope_from_input_and_requires_session() {
    let authoring = recovery_card_authoring(&RecoveryCardInput {
        kind: CutoffKind::AuthMissing,
        cutoff_id: CUTOFF_ID,
        session_id: SESSION_ID,
        project_id: Some(PROJECT_ID),
        task_id: Some(TASK_ID),
        drone_id: Some(DRONE_ID),
        provider: Provider::Deepseek,
        target_role: ModelRole::Mind,
        other_provider_configured: false,
    });
    assert_eq!(authoring.project_id.as_deref(), Some(PROJECT_ID));
    assert_eq!(authoring.task_id.as_deref(), Some(TASK_ID));
    assert_eq!(authoring.drone_id.as_deref(), Some(DRONE_ID));
    assert_eq!(authoring.session_id.as_deref(), Some(SESSION_ID));
    assert!(authoring.evidence.is_none());

    let minimal = recovery_card_authoring(&RecoveryCardInput {
        kind: CutoffKind::Unknown,
        cutoff_id: CUTOFF_ID,
        session_id: SESSION_ID,
        project_id: None,
        task_id: None,
        drone_id: None,
        provider: Provider::Zai,
        target_role: ModelRole::Mind,
        other_provider_configured: false,
    });
    assert!(minimal.project_id.is_none());
    assert!(minimal.task_id.is_none());
    assert!(minimal.drone_id.is_none());
    assert_eq!(minimal.session_id.as_deref(), Some(SESSION_ID));
}

#[test]
fn builder_emits_host_authored_cards_with_action_ids_and_single_default() {
    for kind in [
        CutoffKind::AuthMissing,
        CutoffKind::AuthRejected,
        CutoffKind::RateLimited,
        CutoffKind::ContextOverflow,
        CutoffKind::NetworkTransient,
        CutoffKind::Unknown,
    ] {
        let authoring =
            recovery_card_authoring(&input(kind, Provider::Deepseek, ModelRole::Drone, true));
        let mut ids_seen = std::collections::BTreeSet::new();
        let mut defaults = 0;
        for action in &authoring.actions {
            assert!(!action.id.trim().is_empty());
            assert!(ids_seen.insert(action.id.clone()), "duplicate action id");
            assert!(!action.label.trim().is_empty());
            assert!(action.danger.is_none());
            assert!(action.declines.is_none());
            if action.default == Some(true) {
                defaults += 1;
            }
        }
        assert_eq!(defaults, 1, "kind {kind:?} must have one default action");

        let emitted = emit_card(&CardAuthorScope::Host, &authoring, ids(), 1_790_000_000_000)
            .unwrap_or_else(|error| panic!("host recovery card {kind:?} must emit: {error}"));
        assert_eq!(emitted.card.author, CardAuthor::Host);
        assert_eq!(emitted.card.title, authoring.title);
        assert_eq!(emitted.card.session_id.as_deref(), Some(SESSION_ID));
        let expected_effects: Vec<Option<CardEffect>> = authoring
            .actions
            .iter()
            .map(|action| action.effect.clone())
            .collect();
        let emitted_effects: Vec<Option<CardEffect>> = emitted
            .card
            .actions
            .iter()
            .map(|action: &CardAction| action.effect.clone())
            .collect();
        assert_eq!(emitted_effects, expected_effects);
    }
}

#[test]
fn agent_authored_recovery_cards_are_refused() {
    let authoring = recovery_card_authoring(&input(
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
    ));
    let mut scoped = authoring.clone();
    scoped.task_id = Some(TASK_ID.to_string());
    scoped.drone_id = Some(DRONE_ID.to_string());

    assert_eq!(
        emit_card(&CardAuthorScope::Mind, &authoring, ids(), 1_790_000_000_000).unwrap_err(),
        CardValidationError::EffectNotAllowedForAuthor
    );
    let drone = CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    };
    assert_eq!(
        emit_card(&drone, &scoped, ids(), 1_790_000_000_000).unwrap_err(),
        CardValidationError::EffectNotAllowedForAuthor
    );
}
