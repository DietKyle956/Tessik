use tessik_contract::{
    CardAction, CardActionAuthoring, CardAuthor, CardEffect, CardEffectRetryTurn,
    CardEffectStartNewSession, CardEffectUseOtherProvider, CardRevisedPayload, CardStatus,
    CardWithdrawnPayload, EVENT_CARD_REVISED, EVENT_CARD_WITHDRAWN, EventPayload, ModelRole,
    Provider,
};
use tessik_core::{
    CardAuthorScope, CardRevisionChange, CardRevisionView, CardValidationError, CardWithdrawView,
    plan_card_withdraw, revise_card,
};

const TASK_ID: &str = "0190d8f0-0000-7000-8000-000000000004";
const DRONE_ID: &str = "0190d8f0-0000-7000-8000-000000000005";
const OTHER_TASK_ID: &str = "0190d8f0-0000-7000-8000-000000000014";
const OTHER_DRONE_ID: &str = "0190d8f0-0000-7000-8000-000000000015";
const CUTOFF_ID: &str = "0190d8f0-0000-7000-8000-000000000901";
const SHA256_HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const SHA256_OLD: &str = "2e599d46723a6e7f099e12d2bd8f8b8d77a2e043fde6f9a9c8149b204360b2b2";

fn retry_turn() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: CUTOFF_ID.to_string(),
    })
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

fn current_action(id: &str) -> CardAction {
    CardAction {
        id: id.to_string(),
        label: id.to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: None,
    }
}

fn open_card_view<'a>(
    author: CardAuthor,
    title: &'a str,
    actions: &'a [CardAction],
    body: &'a str,
) -> CardRevisionView<'a> {
    CardRevisionView {
        status: CardStatus::Open,
        author,
        task_id: match author {
            CardAuthor::Drone => Some(TASK_ID),
            _ => None,
        },
        drone_id: match author {
            CardAuthor::Drone => Some(DRONE_ID),
            _ => None,
        },
        title,
        actions,
        body,
        evidence: None,
    }
}

fn drone_scope() -> CardAuthorScope {
    CardAuthorScope::Drone {
        task_id: TASK_ID.to_string(),
        drone_id: DRONE_ID.to_string(),
    }
}

#[test]
fn open_card_revision_accepts_valid_changes_and_retains_omitted_fields() {
    let current_actions = [current_action("reply")];
    let view = open_card_view(CardAuthor::Host, "Old title", &current_actions, "old body");

    let change = CardRevisionChange {
        title: Some("New title".to_string()),
        body: Some("hello".to_string()),
        actions: Some(vec![action("accept", "Accept", Some(true))]),
        evidence: None,
    };
    let plan = revise_card(view, &CardAuthorScope::Host, &change)
        .expect("valid revision on open card must plan");

    assert_eq!(plan.title, "New title");
    assert_eq!(plan.body, "hello");
    assert_eq!(plan.sha256, SHA256_HELLO);
    assert_eq!(
        plan.actions,
        vec![CardAction {
            id: "accept".to_string(),
            label: "Accept".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: None,
        }]
    );

    let unchanged = CardRevisionChange {
        title: None,
        body: None,
        actions: None,
        evidence: None,
    };
    let plan = revise_card(view, &CardAuthorScope::Host, &unchanged)
        .expect("omitted fields must retain current card content");
    assert_eq!(plan.title, "Old title");
    assert_eq!(plan.body, "old body");
    assert_eq!(plan.sha256, SHA256_OLD);
    assert_eq!(plan.actions, current_actions.to_vec());
}

#[test]
fn revision_body_applies_media_and_script_policy() {
    let current_actions = [current_action("reply")];
    let view = open_card_view(CardAuthor::Host, "Title", &current_actions, "old body");

    for body in [
        "<img src=\"data:image/svg+xml;base64,AA==\">",
        "<img src=\"https://cdn.example.com/pixel.png\">",
        "<script src=\"https://cdn.example.com/app.js\"></script>",
    ] {
        let change = CardRevisionChange {
            title: None,
            body: Some(body.to_string()),
            actions: None,
            evidence: None,
        };
        let error = revise_card(view, &CardAuthorScope::Host, &change)
            .expect_err("disallowed body must be refused");
        assert!(
            matches!(
                error,
                CardValidationError::BodyMediaNotAllowed
                    | CardValidationError::ExternalBodyReference
            ),
            "unexpected error for {body:?}: {error:?}"
        );
    }

    let disallowed_current = open_card_view(
        CardAuthor::Host,
        "Title",
        &current_actions,
        "<img src=\"data:image/svg+xml;base64,AA==\">",
    );
    let omitted = CardRevisionChange {
        title: None,
        body: None,
        actions: None,
        evidence: None,
    };
    assert_eq!(
        revise_card(disallowed_current, &CardAuthorScope::Host, &omitted),
        Err(CardValidationError::BodyMediaNotAllowed)
    );
}

#[test]
fn answered_and_withdrawn_cards_refuse_revisions() {
    let current_actions = [current_action("reply")];
    for status in [CardStatus::Answered, CardStatus::Withdrawn] {
        let mut view = open_card_view(CardAuthor::Host, "Title", &current_actions, "body");
        view.status = status;
        let change = CardRevisionChange {
            title: Some("New".to_string()),
            body: None,
            actions: None,
            evidence: None,
        };
        assert_eq!(
            revise_card(view, &CardAuthorScope::Host, &change),
            Err(CardValidationError::CardNotOpen)
        );
    }
}

#[test]
fn revision_requires_matching_author_and_drone_scope() {
    let current_actions = [current_action("reply")];
    let change = CardRevisionChange {
        title: Some("New".to_string()),
        body: None,
        actions: None,
        evidence: None,
    };

    let host_view = open_card_view(CardAuthor::Host, "Title", &current_actions, "body");
    assert_eq!(
        revise_card(host_view, &CardAuthorScope::Mind, &change),
        Err(CardValidationError::NotCardAuthor)
    );
    assert_eq!(
        revise_card(host_view, &drone_scope(), &change),
        Err(CardValidationError::NotCardAuthor)
    );

    let mind_view = open_card_view(CardAuthor::Mind, "Title", &current_actions, "body");
    assert_eq!(
        revise_card(mind_view, &CardAuthorScope::Host, &change),
        Err(CardValidationError::NotCardAuthor)
    );
    assert_eq!(
        revise_card(mind_view, &drone_scope(), &change),
        Err(CardValidationError::NotCardAuthor)
    );

    let drone_view = open_card_view(CardAuthor::Drone, "Title", &current_actions, "body");
    assert_eq!(
        revise_card(drone_view, &CardAuthorScope::Mind, &change),
        Err(CardValidationError::NotCardAuthor)
    );
    assert_eq!(
        revise_card(drone_view, &CardAuthorScope::Host, &change),
        Err(CardValidationError::NotCardAuthor)
    );
    for scope in [
        CardAuthorScope::Drone {
            task_id: OTHER_TASK_ID.to_string(),
            drone_id: DRONE_ID.to_string(),
        },
        CardAuthorScope::Drone {
            task_id: TASK_ID.to_string(),
            drone_id: OTHER_DRONE_ID.to_string(),
        },
    ] {
        assert_eq!(
            revise_card(drone_view, &scope, &change),
            Err(CardValidationError::InvalidDroneScope)
        );
    }
    revise_card(drone_view, &drone_scope(), &change)
        .expect("matching drone scope must revise its own card");
}

#[test]
fn revision_applies_action_bounds_and_effect_author_gates() {
    let current_actions = [current_action("reply")];

    let mind_view = open_card_view(CardAuthor::Mind, "Title", &current_actions, "body");
    let effect_change = CardRevisionChange {
        title: None,
        body: None,
        actions: Some(vec![CardActionAuthoring {
            effect: Some(retry_turn()),
            ..action("retry", "Retry", Some(true))
        }]),
        evidence: None,
    };
    assert_eq!(
        revise_card(mind_view, &CardAuthorScope::Mind, &effect_change),
        Err(CardValidationError::EffectNotAllowedForAuthor)
    );

    let host_view = open_card_view(CardAuthor::Host, "Title", &current_actions, "body");
    let plan = revise_card(host_view, &CardAuthorScope::Host, &effect_change)
        .expect("host-authored cards may revise effect actions");
    assert_eq!(plan.actions[0].effect, Some(retry_turn()));

    let duplicate_change = CardRevisionChange {
        title: None,
        body: None,
        actions: Some(vec![
            action("same", "One", Some(true)),
            action("same", "Two", None),
        ]),
        evidence: None,
    };
    assert_eq!(
        revise_card(host_view, &CardAuthorScope::Host, &duplicate_change),
        Err(CardValidationError::DuplicateActionId)
    );

    let empty_title = CardRevisionChange {
        title: Some("   ".to_string()),
        body: None,
        actions: None,
        evidence: None,
    };
    assert_eq!(
        revise_card(host_view, &CardAuthorScope::Host, &empty_title),
        Err(CardValidationError::EmptyTitle)
    );
}

#[test]
fn revision_refuses_invalid_effect_cutoff_ids() {
    let current_actions = [current_action("reply")];
    let view = open_card_view(CardAuthor::Host, "Title", &current_actions, "body");

    let cutoff_effects = |cutoff_id: &str| {
        [
            CardEffect::RetryTurn(CardEffectRetryTurn {
                cutoff_id: cutoff_id.to_string(),
            }),
            CardEffect::StartNewSession(CardEffectStartNewSession {
                cutoff_id: cutoff_id.to_string(),
            }),
            CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                target_role: ModelRole::Drone,
                provider: Provider::Zai,
                cutoff_id: Some(cutoff_id.to_string()),
            }),
        ]
    };

    for cutoff_id in ["", "   ", "not-a-uuid"] {
        for effect in cutoff_effects(cutoff_id) {
            let change = CardRevisionChange {
                title: None,
                body: None,
                actions: Some(vec![CardActionAuthoring {
                    effect: Some(effect),
                    ..action("retry", "Retry", Some(true))
                }]),
                evidence: None,
            };
            assert_eq!(
                revise_card(view, &CardAuthorScope::Host, &change),
                Err(CardValidationError::InvalidEffectCutoffId),
                "cutoff id {cutoff_id:?} must be refused"
            );
        }
    }

    for effect in cutoff_effects(CUTOFF_ID) {
        let change = CardRevisionChange {
            title: None,
            body: None,
            actions: Some(vec![CardActionAuthoring {
                effect: Some(effect),
                ..action("retry", "Retry", Some(true))
            }]),
            evidence: None,
        };
        revise_card(view, &CardAuthorScope::Host, &change)
            .expect("valid UUID cutoff id must revise");
    }
}

#[test]
fn withdraw_requires_open_card_matching_author_and_drone_scope() {
    for author in [CardAuthor::Host, CardAuthor::Mind, CardAuthor::Drone] {
        let view = CardWithdrawView {
            status: CardStatus::Open,
            author,
            task_id: (author == CardAuthor::Drone).then_some(TASK_ID),
            drone_id: (author == CardAuthor::Drone).then_some(DRONE_ID),
        };
        for scope in [CardAuthorScope::Host, CardAuthorScope::Mind, drone_scope()] {
            let expected = if scope.author() == author {
                Ok(())
            } else {
                Err(CardValidationError::NotCardAuthor)
            };
            assert_eq!(plan_card_withdraw(view, &scope), expected);
        }
    }

    let drone_view = CardWithdrawView {
        status: CardStatus::Open,
        author: CardAuthor::Drone,
        task_id: Some(TASK_ID),
        drone_id: Some(DRONE_ID),
    };
    for scope in [
        CardAuthorScope::Drone {
            task_id: OTHER_TASK_ID.to_string(),
            drone_id: DRONE_ID.to_string(),
        },
        CardAuthorScope::Drone {
            task_id: TASK_ID.to_string(),
            drone_id: OTHER_DRONE_ID.to_string(),
        },
    ] {
        assert_eq!(
            plan_card_withdraw(drone_view, &scope),
            Err(CardValidationError::InvalidDroneScope)
        );
    }
}

#[test]
fn answered_and_withdrawn_cards_refuse_withdrawal() {
    for status in [CardStatus::Answered, CardStatus::Withdrawn] {
        let view = CardWithdrawView {
            status,
            author: CardAuthor::Host,
            task_id: None,
            drone_id: None,
        };
        assert_eq!(
            plan_card_withdraw(view, &CardAuthorScope::Host),
            Err(CardValidationError::CardNotOpen)
        );
        assert_eq!(
            plan_card_withdraw(view, &CardAuthorScope::Mind),
            Err(CardValidationError::CardNotOpen)
        );
    }
}

#[test]
fn compact_revision_and_withdrawal_payloads_carry_only_allowed_fields() {
    let revised = CardRevisedPayload {
        card_id: "card-id".to_string(),
        revision_id: "revision-id".to_string(),
        title: "Revised".to_string(),
        status: CardStatus::Open,
    };
    let value = serde_json::to_value(EventPayload::from_card_revised(&revised))
        .expect("revised payload must encode");
    assert_eq!(
        value,
        serde_json::json!({
            "cardId": "card-id",
            "revisionId": "revision-id",
            "title": "Revised",
            "status": "open",
        })
    );

    let withdrawn = CardWithdrawnPayload {
        card_id: "card-id".to_string(),
        revision_id: "revision-id".to_string(),
        title: "Withdrawn".to_string(),
        status: CardStatus::Withdrawn,
    };
    let value = serde_json::to_value(EventPayload::from_card_withdrawn(&withdrawn))
        .expect("withdrawn payload must encode");
    assert_eq!(
        value,
        serde_json::json!({
            "cardId": "card-id",
            "revisionId": "revision-id",
            "title": "Withdrawn",
            "status": "withdrawn",
        })
    );

    assert_eq!(EVENT_CARD_REVISED, "card_revised");
    assert_eq!(EVENT_CARD_WITHDRAWN, "card_withdrawn");
}
