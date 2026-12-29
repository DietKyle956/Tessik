//! Integration tests for the bounded one-shot Sub-Mind seam at the
//! `tessik-core` crate root. Expected values come from the TES-86 issue
//! spec and ADR 0005/0011 literals, never from recomputation.

use tessik_contract::{SubMindOutcome, SubMindReason};
use tessik_core::{SubMindCancel, SubMindFact, SubMindQuestion, answer_sub_mind};

/// A worked question whose declared abstention is part of its option set.
fn worked_question() -> SubMindQuestion {
    SubMindQuestion {
        name: "release_readiness".to_string(),
        facts: vec![SubMindFact {
            name: "tests_green".to_string(),
            value: "true".to_string(),
        }],
        options: vec!["ship".to_string(), "hold".to_string(), "unsure".to_string()],
        abstention: "unsure".to_string(),
    }
}

#[test]
fn valid_call_abstains_with_provider_unavailable_and_declared_abstention() {
    let question = worked_question();
    let answer = answer_sub_mind(&question, SubMindCancel::NotCancelled);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::ProviderUnavailable));
    assert_eq!(answer.value, "unsure");
}

#[test]
fn cancelled_call_abstains_with_aborted_and_declared_abstention() {
    let question = worked_question();
    let answer = answer_sub_mind(&question, SubMindCancel::Cancelled);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::Aborted));
    assert_eq!(answer.value, "unsure");
}

/// Spec-literal expectation for every invalid-schema case: failed, Schema
/// reason, and the question's declared abstention carried as value.
fn assert_schema_failure(answer: tessik_contract::SubMindAnswer, expected_value: &str) {
    assert_eq!(answer.outcome, SubMindOutcome::Failed);
    assert_eq!(answer.reason, Some(SubMindReason::Schema));
    assert_eq!(answer.value, expected_value);
}

#[test]
fn empty_options_list_fails_schema() {
    let mut question = worked_question();
    question.options = vec![];
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
}

#[test]
fn duplicate_options_fail_schema() {
    let mut question = worked_question();
    question.options = vec!["ship".to_string(), "ship".to_string(), "hold".to_string()];
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
}

#[test]
fn empty_or_whitespace_only_options_fail_schema() {
    let mut question = worked_question();
    question.options = vec!["ship".to_string(), String::new(), "hold".to_string()];
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
    let mut question = worked_question();
    question.options = vec!["ship".to_string(), " \t\n ".to_string(), "hold".to_string()];
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
}

#[test]
fn abstention_outside_options_fails_schema() {
    let mut question = worked_question();
    question.abstention = "maybe".to_string();
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "maybe",
    );
}

#[test]
fn blank_question_name_fails_schema() {
    let mut question = worked_question();
    question.name = String::new();
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
    let mut question = worked_question();
    question.name = " \t ".to_string();
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
}

#[test]
fn blank_fact_name_fails_schema() {
    let mut question = worked_question();
    question.facts.push(SubMindFact {
        name: String::new(),
        value: "extra".to_string(),
    });
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
    let mut question = worked_question();
    question.facts.push(SubMindFact {
        name: "\u{a0}".to_string(),
        value: "extra".to_string(),
    });
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
}

#[test]
fn duplicate_fact_names_fail_schema() {
    let mut question = worked_question();
    question.facts.push(SubMindFact {
        name: "tests_green".to_string(),
        value: "false".to_string(),
    });
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );
}

#[test]
fn cancelled_invalid_schema_still_fails_schema() {
    let mut question = worked_question();
    question.abstention = "maybe".to_string();
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::Cancelled),
        "maybe",
    );
}

#[test]
fn pathological_unicode_and_empty_inputs_never_panic() {
    // Non-blank exotic Unicode stays valid; the seam answers it typed.
    let mut question = worked_question();
    question.name = "\u{1f680} go?".to_string();
    question.facts = vec![SubMindFact {
        name: "e\u{0301}".to_string(),
        value: String::new(),
    }];
    question.options = vec![
        "\u{0301}".to_string(),
        "\u{200b}".to_string(),
        "\u{1f633}".to_string(),
    ];
    question.abstention = "\u{1f633}".to_string();
    let answer = answer_sub_mind(&question, SubMindCancel::NotCancelled);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::ProviderUnavailable));
    assert_eq!(answer.value, "\u{1f633}");

    // Non-ASCII whitespace-only names are still blank schema failures.
    let mut question = worked_question();
    question.name = "\u{3000}\u{a0}".to_string();
    assert_schema_failure(
        answer_sub_mind(&question, SubMindCancel::NotCancelled),
        "unsure",
    );

    // Embedded NUL bytes are non-blank characters, not panics.
    let mut question = worked_question();
    question.name = "q\0".to_string();
    question.options = vec!["a\0".to_string(), "hold".to_string(), "unsure".to_string()];
    question.facts = vec![SubMindFact {
        name: "f\0".to_string(),
        value: String::new(),
    }];
    let answer = answer_sub_mind(&question, SubMindCancel::NotCancelled);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::ProviderUnavailable));
}

#[test]
fn repeated_identical_calls_are_identical_and_leave_the_question_unchanged() {
    let question = worked_question();
    let before = question.clone();
    let first = answer_sub_mind(&question, SubMindCancel::NotCancelled);
    let second = answer_sub_mind(&question, SubMindCancel::NotCancelled);
    let cancelled = answer_sub_mind(&question, SubMindCancel::Cancelled);
    assert_eq!(first, second);
    assert_eq!(question, before);
    assert_eq!(first.outcome, SubMindOutcome::Abstained);
    assert_eq!(first.reason, Some(SubMindReason::ProviderUnavailable));
    assert_eq!(first.value, "unsure");
    assert_eq!(cancelled.reason, Some(SubMindReason::Aborted));
}
