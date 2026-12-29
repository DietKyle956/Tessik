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

/// Answer one bounded Sub-Mind question in a single shot.
///
/// This function never panics and never returns a `Result`; every path
/// yields one [`SubMindAnswer`]. Schema validation runs first: an invalid
/// question fails with [`SubMindReason::Schema`] and no value. A valid but
/// cancelled call abstains with the declared abstention and
/// [`SubMindReason::Aborted`]; any other valid call abstains with
/// [`SubMindReason::ProviderUnavailable`] while V1 has no local JEV endpoint
/// (ADR 0011).
pub fn answer_sub_mind(question: &SubMindQuestion, cancelled: bool) -> SubMindAnswer {
    if !question_is_valid(question) {
        return SubMindAnswer {
            value: None,
            outcome: SubMindOutcome::Failed,
            reason: Some(SubMindReason::Schema),
        };
    }
    let reason = if cancelled {
        SubMindReason::Aborted
    } else {
        SubMindReason::ProviderUnavailable
    };
    SubMindAnswer {
        value: Some(question.abstention.clone()),
        outcome: SubMindOutcome::Abstained,
        reason: Some(reason),
    }
}

/// Returns whether the question satisfies the seam's schema rules: a
/// non-blank name, a non-empty option set of distinct non-blank options, the
/// declared abstention present among those options, and distinct non-blank
/// fact names. Blankness uses Unicode whitespace trimming; duplicates are
/// exact string matches.
fn question_is_valid(question: &SubMindQuestion) -> bool {
    if question.name.trim().is_empty() || question.options.is_empty() {
        return false;
    }
    let mut seen_options: Vec<&str> = Vec::with_capacity(question.options.len());
    for option in &question.options {
        if option.trim().is_empty() || seen_options.contains(&option.as_str()) {
            return false;
        }
        seen_options.push(option.as_str());
    }
    if !question
        .options
        .iter()
        .any(|option| option == &question.abstention)
    {
        return false;
    }
    let mut seen_fact_names: Vec<&str> = Vec::with_capacity(question.facts.len());
    for fact in &question.facts {
        if fact.name.trim().is_empty() || seen_fact_names.contains(&fact.name.as_str()) {
            return false;
        }
        seen_fact_names.push(fact.name.as_str());
    }
    true
}
