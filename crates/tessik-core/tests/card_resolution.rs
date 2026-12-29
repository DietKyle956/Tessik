use std::collections::BTreeSet;

use tessik_contract::{
    BRIDGE_CONTROL_NAME_MAX_BYTES, CARD_BRIDGE_VALUE_MAX_BYTES, CARD_EFFECT_ERROR_MAX_BYTES,
    CARD_QUESTIONS_MAX, CardAction, CardAnswer, CardAuthor, CardEffect, CardEffectFailure,
    CardEffectOpenProviderSettings, CardEffectRetryTurn, CardEffectStartNewSession,
    CardEffectSucceeded, CardEffectUseOtherProvider, CardResolutionResult, CardStatus, ModelRole,
    Provider,
};
use tessik_core::{
    CardActionSource, CardAnswerPlan, CardAnswerView, CardResolutionError, new_card_resolution_id,
    new_wake_id, plan_card_answer, validate_card_answers, validate_resolution_result,
};
use uuid::Uuid;

const CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
const REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000102";
const CUTOFF_ID: &str = "0190d8f0-0000-7000-8000-000000000901";

fn retry_turn() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: CUTOFF_ID.to_string(),
    })
}

fn open_settings(provider: Provider) -> CardEffect {
    CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings { provider })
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

fn actions() -> Vec<CardAction> {
    vec![
        action("reply", None),
        action("retry", Some(retry_turn())),
        action("settings", Some(open_settings(Provider::Deepseek))),
    ]
}

fn answer(name: &str, value: &str) -> CardAnswer {
    CardAnswer {
        name: name.to_string(),
        value: value.to_string(),
    }
}

#[test]
fn open_card_effect_free_answer_plans_for_every_source_and_author() {
    let answers = vec![answer("name", "Ada"), answer("notes", "line one\nline two")];
    let plan = plan_card_answer(
        CardAnswerView {
            card_id: CARD_ID,
            status: CardStatus::Open,
            author: CardAuthor::Mind,
            current_revision_id: REVISION_ID,
            actions: &actions(),
            source: CardActionSource::HostChrome,
        },
        "reply",
        &answers,
    )
    .expect("effect-free reply plans");
    assert_eq!(
        plan,
        CardAnswerPlan {
            card_id: CARD_ID.to_string(),
            revision_id: REVISION_ID.to_string(),
            action_id: "reply".to_string(),
            answers: answers.clone(),
            effect: None,
            author: CardAuthor::Mind,
        }
    );

    for source in [CardActionSource::HostChrome, CardActionSource::Frame] {
        for author in [CardAuthor::Host, CardAuthor::Mind, CardAuthor::Drone] {
            let planned = plan_card_answer(
                CardAnswerView {
                    card_id: CARD_ID,
                    status: CardStatus::Open,
                    author,
                    current_revision_id: REVISION_ID,
                    actions: &actions(),
                    source,
                },
                "reply",
                &[],
            )
            .expect("effect-free action is allowed from frame and non-host authors");
            assert_eq!(planned.effect, None);
            assert_eq!(planned.author, author);
            assert!(planned.answers.is_empty());
        }
    }
}

#[test]
fn answered_and_withdrawn_cards_are_not_open() {
    for status in [CardStatus::Answered, CardStatus::Withdrawn] {
        assert_eq!(
            plan_card_answer(
                CardAnswerView {
                    card_id: CARD_ID,
                    status,
                    author: CardAuthor::Host,
                    current_revision_id: REVISION_ID,
                    actions: &actions(),
                    source: CardActionSource::HostChrome,
                },
                "reply",
                &[],
            ),
            Err(CardResolutionError::CardNotOpen)
        );
        assert_eq!(
            plan_card_answer(
                CardAnswerView {
                    card_id: CARD_ID,
                    status,
                    author: CardAuthor::Host,
                    current_revision_id: REVISION_ID,
                    actions: &[],
                    source: CardActionSource::HostChrome,
                },
                "",
                &[],
            ),
            Err(CardResolutionError::CardNotOpen)
        );
    }
}

#[test]
fn note_refuses_answers_even_with_empty_action_id() {
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Mind,
                current_revision_id: REVISION_ID,
                actions: &[],
                source: CardActionSource::HostChrome,
            },
            "reply",
            &[],
        ),
        Err(CardResolutionError::NoteNotAnswerable)
    );
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Mind,
                current_revision_id: REVISION_ID,
                actions: &[],
                source: CardActionSource::HostChrome,
            },
            "",
            &[],
        ),
        Err(CardResolutionError::NoteNotAnswerable)
    );
}

#[test]
fn empty_and_unknown_actions_are_refused() {
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Host,
                current_revision_id: REVISION_ID,
                actions: &actions(),
                source: CardActionSource::HostChrome,
            },
            "",
            &[],
        ),
        Err(CardResolutionError::EmptyActionId)
    );
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Host,
                current_revision_id: REVISION_ID,
                actions: &actions(),
                source: CardActionSource::HostChrome,
            },
            "missing",
            &[],
        ),
        Err(CardResolutionError::ActionNotFound)
    );
    // Action ids from a stale revision are not found.
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Host,
                current_revision_id: REVISION_ID,
                actions: &[action("reply", None)],
                source: CardActionSource::HostChrome,
            },
            "retry",
            &[],
        ),
        Err(CardResolutionError::ActionNotFound)
    );
}

#[test]
fn effect_bearing_actions_are_host_chrome_only_and_host_authored_only() {
    let effect_actions = [
        ("retry", retry_turn()),
        ("settings", open_settings(Provider::Deepseek)),
    ];
    for (action_id, effect) in effect_actions {
        let plan = plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Host,
                current_revision_id: REVISION_ID,
                actions: &actions(),
                source: CardActionSource::HostChrome,
            },
            action_id,
            &[],
        )
        .expect("host chrome on host card may choose effect");
        assert_eq!(plan.effect, Some(effect));
        assert_eq!(plan.author, CardAuthor::Host);

        assert_eq!(
            plan_card_answer(
                CardAnswerView {
                    card_id: CARD_ID,
                    status: CardStatus::Open,
                    author: CardAuthor::Host,
                    current_revision_id: REVISION_ID,
                    actions: &actions(),
                    source: CardActionSource::Frame,
                },
                action_id,
                &[],
            ),
            Err(CardResolutionError::EffectActionFromFrame)
        );

        for author in [CardAuthor::Mind, CardAuthor::Drone] {
            assert_eq!(
                plan_card_answer(
                    CardAnswerView {
                        card_id: CARD_ID,
                        status: CardStatus::Open,
                        author,
                        current_revision_id: REVISION_ID,
                        actions: &actions(),
                        source: CardActionSource::HostChrome,
                    },
                    action_id,
                    &[],
                ),
                Err(CardResolutionError::EffectNotAllowedForAuthor)
            );
        }
    }

    // Frame refusal is checked before the author gate.
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Mind,
                current_revision_id: REVISION_ID,
                actions: &actions(),
                source: CardActionSource::Frame,
            },
            "retry",
            &[],
        ),
        Err(CardResolutionError::EffectActionFromFrame)
    );
}

#[test]
fn all_four_effect_kinds_plan_for_host_chrome_on_host_cards() {
    let effects = [
        open_settings(Provider::Zai),
        retry_turn(),
        CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::Drone,
            provider: Provider::Zai,
            cutoff_id: Some(CUTOFF_ID.to_string()),
        }),
        CardEffect::StartNewSession(CardEffectStartNewSession {
            cutoff_id: CUTOFF_ID.to_string(),
        }),
    ];
    for effect in effects {
        let plan = plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Host,
                current_revision_id: REVISION_ID,
                actions: &[action("go", Some(effect.clone()))],
                source: CardActionSource::HostChrome,
            },
            "go",
            &[],
        )
        .expect("host effect action plans");
        assert_eq!(plan.effect, Some(effect));
    }
}

#[test]
fn answer_validation_enforces_count_name_and_value_bounds() {
    assert_eq!(validate_card_answers(&[]), Ok(()));

    let at_limit: Vec<CardAnswer> = (0..CARD_QUESTIONS_MAX)
        .map(|index| answer(&format!("q{index}"), "v"))
        .collect();
    assert_eq!(validate_card_answers(&at_limit), Ok(()));

    let mut over_limit = at_limit.clone();
    over_limit.push(answer("extra", "v"));
    assert_eq!(
        validate_card_answers(&over_limit),
        Err(CardResolutionError::TooManyAnswers)
    );

    assert_eq!(
        validate_card_answers(&[answer("", "v")]),
        Err(CardResolutionError::AnswerNameEmpty)
    );

    let name_at_limit = "n".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES);
    let name_over_limit = "n".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES + 1);
    assert_eq!(validate_card_answers(&[answer(&name_at_limit, "")]), Ok(()));
    assert_eq!(
        validate_card_answers(&[answer(&name_over_limit, "")]),
        Err(CardResolutionError::AnswerNameTooLong)
    );

    // Bounds are enforced in UTF-8 bytes, not characters.
    let multibyte_name_at_limit = "é".repeat(BRIDGE_CONTROL_NAME_MAX_BYTES / 2);
    assert_eq!(multibyte_name_at_limit.len(), BRIDGE_CONTROL_NAME_MAX_BYTES);
    assert_eq!(
        validate_card_answers(&[answer(&multibyte_name_at_limit, "")]),
        Ok(())
    );
    let multibyte_name_over_limit = format!("{multibyte_name_at_limit}a");
    assert_eq!(
        validate_card_answers(&[answer(&multibyte_name_over_limit, "")]),
        Err(CardResolutionError::AnswerNameTooLong)
    );

    assert_eq!(
        validate_card_answers(&[answer("dup", "one"), answer("dup", "two")]),
        Err(CardResolutionError::DuplicateAnswerName)
    );
    assert_eq!(
        validate_card_answers(&[answer("a", "one"), answer("b", "two")]),
        Ok(())
    );

    let value_at_limit = "v".repeat(CARD_BRIDGE_VALUE_MAX_BYTES);
    let value_over_limit = "v".repeat(CARD_BRIDGE_VALUE_MAX_BYTES + 1);
    assert_eq!(
        validate_card_answers(&[answer("field", &value_at_limit)]),
        Ok(())
    );
    assert_eq!(
        validate_card_answers(&[answer("field", &value_over_limit)]),
        Err(CardResolutionError::AnswerValueTooLarge)
    );

    let multibyte_value_at_limit = "é".repeat(CARD_BRIDGE_VALUE_MAX_BYTES / 2);
    assert_eq!(multibyte_value_at_limit.len(), CARD_BRIDGE_VALUE_MAX_BYTES);
    assert_eq!(
        validate_card_answers(&[answer("field", &multibyte_value_at_limit)]),
        Ok(())
    );
    let multibyte_value_over_limit = format!("{multibyte_value_at_limit}a");
    assert_eq!(
        validate_card_answers(&[answer("field", &multibyte_value_over_limit)]),
        Err(CardResolutionError::AnswerValueTooLarge)
    );
}

#[test]
fn plan_propagates_answer_validation_errors() {
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Host,
                current_revision_id: REVISION_ID,
                actions: &actions(),
                source: CardActionSource::HostChrome,
            },
            "reply",
            &[answer("dup", "a"), answer("dup", "b")],
        ),
        Err(CardResolutionError::DuplicateAnswerName)
    );
    assert_eq!(
        plan_card_answer(
            CardAnswerView {
                card_id: CARD_ID,
                status: CardStatus::Open,
                author: CardAuthor::Host,
                current_revision_id: REVISION_ID,
                actions: &actions(),
                source: CardActionSource::HostChrome,
            },
            "retry",
            &[answer("", "a")],
        ),
        Err(CardResolutionError::AnswerNameEmpty)
    );
}

#[test]
fn resolution_result_matches_planned_effect() {
    assert_eq!(
        validate_resolution_result(None, &CardResolutionResult::ReplyChoice),
        Ok(())
    );
    assert_eq!(
        validate_resolution_result(
            None,
            &CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_turn(),
            }),
        ),
        Err(CardResolutionError::EffectResultMismatch)
    );
    assert_eq!(
        validate_resolution_result(
            None,
            &CardResolutionResult::EffectFailed(CardEffectFailure {
                effect: retry_turn(),
                message: "failed".to_string(),
            }),
        ),
        Err(CardResolutionError::EffectResultMismatch)
    );
    assert_eq!(
        validate_resolution_result(Some(&retry_turn()), &CardResolutionResult::ReplyChoice),
        Err(CardResolutionError::EffectResultMismatch)
    );

    let all_effects = || {
        [
            open_settings(Provider::Deepseek),
            retry_turn(),
            CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                target_role: ModelRole::Drone,
                provider: Provider::Zai,
                cutoff_id: Some(CUTOFF_ID.to_string()),
            }),
            CardEffect::StartNewSession(CardEffectStartNewSession {
                cutoff_id: CUTOFF_ID.to_string(),
            }),
        ]
    };
    for effect in all_effects() {
        assert_eq!(
            validate_resolution_result(
                Some(&effect),
                &CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                    effect: effect.clone(),
                }),
            ),
            Ok(())
        );
        assert_eq!(
            validate_resolution_result(
                Some(&effect),
                &CardResolutionResult::EffectFailed(CardEffectFailure {
                    effect: effect.clone(),
                    message: "provider unavailable".to_string(),
                }),
            ),
            Ok(())
        );

        for other in all_effects() {
            if other != effect {
                assert_eq!(
                    validate_resolution_result(
                        Some(&effect),
                        &CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                            effect: other.clone()
                        }),
                    ),
                    Err(CardResolutionError::EffectResultMismatch)
                );
                assert_eq!(
                    validate_resolution_result(
                        Some(&effect),
                        &CardResolutionResult::EffectFailed(CardEffectFailure {
                            effect: other,
                            message: "provider unavailable".to_string(),
                        }),
                    ),
                    Err(CardResolutionError::EffectResultMismatch)
                );
            }
        }
    }
}

#[test]
fn resolution_result_compares_effect_payloads_not_only_variants() {
    let expected = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::Drone,
        provider: Provider::Zai,
        cutoff_id: Some(CUTOFF_ID.to_string()),
    });
    let mismatches = [
        CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::Mind,
            provider: Provider::Zai,
            cutoff_id: Some(CUTOFF_ID.to_string()),
        }),
        CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::Drone,
            provider: Provider::Deepseek,
            cutoff_id: Some(CUTOFF_ID.to_string()),
        }),
        CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::Drone,
            provider: Provider::Zai,
            cutoff_id: Some("0190d8f0-0000-7000-8000-000000000902".to_string()),
        }),
        CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: CUTOFF_ID.to_string(),
        }),
    ];
    for mismatch in mismatches {
        assert_eq!(
            validate_resolution_result(
                Some(&expected),
                &CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                    effect: mismatch.clone(),
                }),
            ),
            Err(CardResolutionError::EffectResultMismatch)
        );
        assert_eq!(
            validate_resolution_result(
                Some(&expected),
                &CardResolutionResult::EffectFailed(CardEffectFailure {
                    effect: mismatch,
                    message: "failed".to_string(),
                }),
            ),
            Err(CardResolutionError::EffectResultMismatch)
        );
    }

    let other_cutoff = |cutoff_id: &str| {
        CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.to_string(),
        })
    };
    assert_eq!(
        validate_resolution_result(
            Some(&other_cutoff(CUTOFF_ID)),
            &CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: other_cutoff("0190d8f0-0000-7000-8000-000000000902"),
            }),
        ),
        Err(CardResolutionError::EffectResultMismatch)
    );
    assert_eq!(
        validate_resolution_result(
            Some(&open_settings(Provider::Deepseek)),
            &CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: open_settings(Provider::Zai),
            }),
        ),
        Err(CardResolutionError::EffectResultMismatch)
    );
    assert_eq!(
        validate_resolution_result(
            Some(&CardEffect::StartNewSession(CardEffectStartNewSession {
                cutoff_id: CUTOFF_ID.to_string(),
            })),
            &CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: CardEffect::StartNewSession(CardEffectStartNewSession {
                    cutoff_id: "0190d8f0-0000-7000-8000-000000000902".to_string(),
                }),
            }),
        ),
        Err(CardResolutionError::EffectResultMismatch)
    );
}

#[test]
fn effect_failure_message_must_be_non_empty_and_bounded_in_bytes() {
    let failed = |message: String| {
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect: retry_turn(),
            message,
        })
    };
    assert_eq!(
        validate_resolution_result(Some(&retry_turn()), &failed(String::new())),
        Err(CardResolutionError::InvalidEffectFailureMessage)
    );

    let at_limit = "x".repeat(CARD_EFFECT_ERROR_MAX_BYTES);
    assert_eq!(
        validate_resolution_result(Some(&retry_turn()), &failed(at_limit)),
        Ok(())
    );
    let over_limit = "x".repeat(CARD_EFFECT_ERROR_MAX_BYTES + 1);
    assert_eq!(
        validate_resolution_result(Some(&retry_turn()), &failed(over_limit)),
        Err(CardResolutionError::InvalidEffectFailureMessage)
    );

    let multibyte_at_limit = "é".repeat(CARD_EFFECT_ERROR_MAX_BYTES / 2);
    assert_eq!(multibyte_at_limit.len(), CARD_EFFECT_ERROR_MAX_BYTES);
    let multibyte_over_limit = format!("{multibyte_at_limit}a");
    assert_eq!(
        validate_resolution_result(Some(&retry_turn()), &failed(multibyte_at_limit)),
        Ok(())
    );
    assert_eq!(
        validate_resolution_result(Some(&retry_turn()), &failed(multibyte_over_limit)),
        Err(CardResolutionError::InvalidEffectFailureMessage)
    );
}

#[test]
fn id_helpers_produce_unique_uuidv7_strings() {
    let mut seen = BTreeSet::new();
    for _ in 0..64 {
        for id in [new_card_resolution_id(), new_wake_id()] {
            let parsed = Uuid::parse_str(&id).expect("generated id parses as UUID");
            assert_eq!(parsed.get_version_num(), 7);
            assert_eq!(parsed.get_variant(), uuid::Variant::RFC4122);
            assert_eq!(id.as_bytes()[14], b'7');
            assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
            assert!(seen.insert(id), "generated ids must be unique");
        }
    }
}

#[test]
fn resolution_error_messages_are_stable_and_displayed() {
    let cases = [
        (CardResolutionError::CardNotOpen, "card is not open"),
        (
            CardResolutionError::NoteNotAnswerable,
            "note cards cannot be answered",
        ),
        (
            CardResolutionError::EmptyActionId,
            "card action id must not be empty",
        ),
        (
            CardResolutionError::ActionNotFound,
            "card action was not found on the current revision",
        ),
        (
            CardResolutionError::EffectActionFromFrame,
            "effect-bearing card actions must come from host chrome",
        ),
        (
            CardResolutionError::EffectNotAllowedForAuthor,
            "only host-authored cards may use effect-bearing actions",
        ),
        (
            CardResolutionError::TooManyAnswers,
            "card has too many answers",
        ),
        (
            CardResolutionError::AnswerNameEmpty,
            "card answer name must not be empty",
        ),
        (
            CardResolutionError::AnswerNameTooLong,
            "card answer name is too long",
        ),
        (
            CardResolutionError::DuplicateAnswerName,
            "card answer names must be unique",
        ),
        (
            CardResolutionError::AnswerValueTooLarge,
            "card answer value is too large",
        ),
        (
            CardResolutionError::EffectResultMismatch,
            "card resolution result does not match the planned effect",
        ),
        (
            CardResolutionError::InvalidEffectFailureMessage,
            "card effect failure message must be non-empty and within the size limit",
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(error.message(), expected);
        assert_eq!(error.to_string(), expected);
        let as_error: &dyn std::error::Error = &error;
        assert_eq!(as_error.to_string(), expected);
    }
}
