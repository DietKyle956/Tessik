//! Integration tests for the bounded one-shot Sub-Mind seam at the
//! `tessik-core` crate root. Expected values come from the TES-86 issue
//! spec and ADR 0005/0011 literals, never from recomputation.

use tessik_contract::{SubMindOutcome, SubMindReason};
use tessik_core::{SubMindFact, SubMindQuestion, answer_sub_mind};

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
    let answer = answer_sub_mind(&question, false);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::ProviderUnavailable));
    assert_eq!(answer.value.as_deref(), Some("unsure"));
}

#[test]
fn cancelled_call_abstains_with_aborted_and_declared_abstention() {
    let question = worked_question();
    let answer = answer_sub_mind(&question, true);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::Aborted));
    assert_eq!(answer.value.as_deref(), Some("unsure"));
}

/// Spec-literal expectation for every invalid-schema case: failed, Schema
/// reason, no value.
fn assert_schema_failure(answer: tessik_contract::SubMindAnswer) {
    assert_eq!(answer.outcome, SubMindOutcome::Failed);
    assert_eq!(answer.reason, Some(SubMindReason::Schema));
    assert_eq!(answer.value, None);
}

#[test]
fn empty_options_list_fails_schema() {
    let mut question = worked_question();
    question.options = vec![];
    assert_schema_failure(answer_sub_mind(&question, false));
}

#[test]
fn duplicate_options_fail_schema() {
    let mut question = worked_question();
    question.options = vec!["ship".to_string(), "ship".to_string(), "hold".to_string()];
    assert_schema_failure(answer_sub_mind(&question, false));
}

#[test]
fn empty_or_whitespace_only_options_fail_schema() {
    let mut question = worked_question();
    question.options = vec!["ship".to_string(), String::new(), "hold".to_string()];
    assert_schema_failure(answer_sub_mind(&question, false));
    let mut question = worked_question();
    question.options = vec!["ship".to_string(), " \t\n ".to_string(), "hold".to_string()];
    assert_schema_failure(answer_sub_mind(&question, false));
}

#[test]
fn abstention_outside_options_fails_schema() {
    let mut question = worked_question();
    question.abstention = "maybe".to_string();
    assert_schema_failure(answer_sub_mind(&question, false));
}

#[test]
fn blank_question_name_fails_schema() {
    let mut question = worked_question();
    question.name = String::new();
    assert_schema_failure(answer_sub_mind(&question, false));
    let mut question = worked_question();
    question.name = " \t ".to_string();
    assert_schema_failure(answer_sub_mind(&question, false));
}

#[test]
fn blank_fact_name_fails_schema() {
    let mut question = worked_question();
    question.facts.push(SubMindFact {
        name: String::new(),
        value: "extra".to_string(),
    });
    assert_schema_failure(answer_sub_mind(&question, false));
    let mut question = worked_question();
    question.facts.push(SubMindFact {
        name: "\u{a0}".to_string(),
        value: "extra".to_string(),
    });
    assert_schema_failure(answer_sub_mind(&question, false));
}

#[test]
fn duplicate_fact_names_fail_schema() {
    let mut question = worked_question();
    question.facts.push(SubMindFact {
        name: "tests_green".to_string(),
        value: "false".to_string(),
    });
    assert_schema_failure(answer_sub_mind(&question, false));
}

#[test]
fn cancelled_invalid_schema_still_fails_schema() {
    let mut question = worked_question();
    question.abstention = "maybe".to_string();
    assert_schema_failure(answer_sub_mind(&question, true));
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
    let answer = answer_sub_mind(&question, false);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::ProviderUnavailable));
    assert_eq!(answer.value.as_deref(), Some("\u{1f633}"));

    // Non-ASCII whitespace-only names are still blank schema failures.
    let mut question = worked_question();
    question.name = "\u{3000}\u{a0}".to_string();
    assert_schema_failure(answer_sub_mind(&question, false));

    // Embedded NUL bytes are non-blank characters, not panics.
    let mut question = worked_question();
    question.name = "q\0".to_string();
    question.options = vec!["a\0".to_string(), "hold".to_string(), "unsure".to_string()];
    question.facts = vec![SubMindFact {
        name: "f\0".to_string(),
        value: String::new(),
    }];
    let answer = answer_sub_mind(&question, false);
    assert_eq!(answer.outcome, SubMindOutcome::Abstained);
    assert_eq!(answer.reason, Some(SubMindReason::ProviderUnavailable));
}

#[test]
fn repeated_identical_calls_are_identical_and_leave_the_question_unchanged() {
    let question = worked_question();
    let before = question.clone();
    let first = answer_sub_mind(&question, false);
    let second = answer_sub_mind(&question, false);
    let cancelled = answer_sub_mind(&question, true);
    assert_eq!(first, second);
    assert_eq!(question, before);
    assert_eq!(first.outcome, SubMindOutcome::Abstained);
    assert_eq!(first.reason, Some(SubMindReason::ProviderUnavailable));
    assert_eq!(first.value.as_deref(), Some("unsure"));
    assert_eq!(cancelled.reason, Some(SubMindReason::Aborted));
}
