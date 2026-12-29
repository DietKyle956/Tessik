//! Bounded one-shot Sub-Mind seam (ADR 0005, ADR 0011).
//!
//! Sub-Mind answers one closed-option typed question with named facts. It is
//! not an OMP Session: this seam holds no Session, performs no network call,
//! raises no Card, pauses no seat, records no usage row, and never retries.
//!
//! V1 defers System One / local JEV (ADR 0011): no local model endpoint sits
//! behind this seam yet, so every schema-valid call abstains with the
//! question's declared abstention and [`SubMindReason::ProviderUnavailable`]
//! until a future loopback-only endpoint under ADR 0005's bounds lands.

use std::collections::HashSet;

use tessik_contract::{SubMindAnswer, SubMindOutcome, SubMindReason};

/// One named fact carried into a Sub-Mind question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubMindFact {
    /// Fact name; must be non-empty and unique within its question.
    pub name: String,
    /// Fact value; opaque to the seam and forwarded verbatim.
    pub value: String,
}

/// One closed-option Sub-Mind question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubMindQuestion {
    /// Question name; must be non-empty and not whitespace-only.
    pub name: String,
    /// Named facts supplied with the question; names must be unique.
    pub facts: Vec<SubMindFact>,
    /// Closed option set; the answer is always one of these options.
    pub options: Vec<String>,
    /// Declared abstention option; must be one of `options`.
    pub abstention: String,
}

/// Cancellation state of one bounded Sub-Mind call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubMindCancel {
    /// The call is running to completion.
    NotCancelled,
    /// The call was cancelled before completion.
    Cancelled,
}

/// Answer one bounded Sub-Mind question in a single shot.
///
/// This function never panics and never returns a `Result`; every path
/// yields one [`SubMindAnswer`]. Schema validation runs first: an invalid
/// question fails with [`SubMindReason::Schema`] and the question's declared
/// abstention as value. A valid but cancelled call abstains with the declared
/// abstention and [`SubMindReason::Aborted`]; any other valid call abstains
/// with [`SubMindReason::ProviderUnavailable`] while V1 has no local JEV
/// endpoint (ADR 0011).
pub fn answer_sub_mind(question: &SubMindQuestion, cancel: SubMindCancel) -> SubMindAnswer {
    if !question_is_valid(question) {
        return SubMindAnswer {
            value: question.abstention.clone(),
            outcome: SubMindOutcome::Failed,
            reason: Some(SubMindReason::Schema),
        };
    }
    let reason = match cancel {
        SubMindCancel::Cancelled => SubMindReason::Aborted,
        SubMindCancel::NotCancelled => SubMindReason::ProviderUnavailable,
    };
    SubMindAnswer {
        value: question.abstention.clone(),
        outcome: SubMindOutcome::Abstained,
        reason: Some(reason),
    }
}

/// Returns whether every name is non-blank and distinct. Blankness uses
/// Unicode whitespace trimming; duplicates are exact string matches.
fn names_are_valid<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    let mut names = names.into_iter();
    let mut seen = HashSet::with_capacity(names.size_hint().0);
    names.all(|name| !name.trim().is_empty() && seen.insert(name))
}

/// Returns whether the question satisfies the seam's schema rules: a
/// non-blank name, a non-empty option set of distinct non-blank options, the
/// declared abstention present among those options, and distinct non-blank
/// fact names.
fn question_is_valid(question: &SubMindQuestion) -> bool {
    if question.name.trim().is_empty() || question.options.is_empty() {
        return false;
    }
    if !names_are_valid(question.options.iter().map(String::as_str)) {
        return false;
    }
    if !question
        .options
        .iter()
        .any(|option| option == &question.abstention)
    {
        return false;
    }
    names_are_valid(question.facts.iter().map(|fact| fact.name.as_str()))
}
