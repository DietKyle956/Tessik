//! Pure host-recovery Card authoring for provider cut-offs (ADR 0005).
//!
//! Each cut-off kind maps to one host-authored Card with plain-language
//! wording and typed recovery effects. The builder performs no I/O and never
//! reads or writes the Record; the Hub persists the emitted Card.

use tessik_contract::{
    CardActionAuthoring, CardAuthoring, CardEffect, CardEffectOpenProviderSettings,
    CardEffectRetryTurn, CardEffectStartNewSession, CardEffectUseOtherProvider, CutoffKind,
    ModelRole, Provider,
};

/// Human-readable provider name used in Citizen-visible Card prose.
pub fn provider_display_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Deepseek => "DeepSeek",
        Provider::Zai => "z.AI",
        Provider::LocalJev => "local JEV",
    }
}

/// The other chat provider a role may be switched to, if one exists.
pub fn other_chat_provider(provider: Provider) -> Option<Provider> {
    match provider {
        Provider::Deepseek => Some(Provider::Zai),
        Provider::Zai => Some(Provider::Deepseek),
        Provider::LocalJev => None,
    }
}

/// Input facts for building one host-recovery Card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryCardInput<'a> {
    pub kind: CutoffKind,
    pub cutoff_id: &'a str,
    pub session_id: &'a str,
    pub project_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub drone_id: Option<&'a str>,
    pub provider: Provider,
    pub target_role: ModelRole,
    pub other_provider_configured: bool,
}

/// Build the host-authored recovery Card authoring for one cut-off.
pub fn recovery_card_authoring(input: &RecoveryCardInput<'_>) -> CardAuthoring {
    let provider = provider_display_name(input.provider);
    let (title, body, actions) = match input.kind {
        CutoffKind::AuthMissing => (
            format!("Add your {provider} key"),
            format!(
                "Tessik can't use {provider} because no API key is saved. Add one in Settings; \
                 the unfinished turn will run again once the key is verified."
            ),
            vec![open_settings_action(input.provider, "Open Settings")],
        ),
        CutoffKind::AuthRejected => (
            format!("Your {provider} key was rejected"),
            format!(
                "{provider} did not accept the saved API key. Replace it in Settings; \
                 the unfinished turn will run again once the key is verified."
            ),
            vec![open_settings_action(input.provider, "Replace key")],
        ),
        CutoffKind::RateLimited => {
            let other = other_chat_provider(input.provider);
            let mut actions = vec![retry_action(input.cutoff_id)];
            let body = match other {
                Some(other) => {
                    if input.other_provider_configured {
                        actions.push(action(
                            "action_use_other_provider",
                            &format!("Use {}", provider_display_name(other)),
                            false,
                            CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                                target_role: input.target_role,
                                provider: other,
                                cutoff_id: Some(input.cutoff_id.to_string()),
                            }),
                        ));
                    }
                    format!(
                        "The provider paused new work for now. You can try the turn again, or use \
                         {} for this role.",
                        provider_display_name(other)
                    )
                }
                None => {
                    "The provider paused new work for now. You can try the turn again.".to_string()
                }
            };
            (format!("{provider} is limiting requests"), body, actions)
        }
        CutoffKind::ContextOverflow => (
            "This conversation is too long to continue".to_string(),
            "Tessik could not fit the conversation into the model's context even after \
             compacting it. Start a new conversation for this Task; the Task and its records stay."
                .to_string(),
            vec![action(
                "action_start_new_session",
                "Start new conversation",
                true,
                CardEffect::StartNewSession(CardEffectStartNewSession {
                    cutoff_id: input.cutoff_id.to_string(),
                }),
            )],
        ),
        CutoffKind::NetworkTransient => (
            format!("Could not reach {provider}"),
            format!(
                "The connection to {provider} failed twice. Try the turn again when you're ready."
            ),
            vec![retry_action(input.cutoff_id)],
        ),
        CutoffKind::Unknown => (
            format!("{provider} could not finish this turn"),
            "The provider returned an error Tessik does not recognize. Try the turn again, \
             or check Activity for details."
                .to_string(),
            vec![retry_action(input.cutoff_id)],
        ),
    };

    CardAuthoring {
        project_id: input.project_id.map(str::to_string),
        task_id: input.task_id.map(str::to_string),
        drone_id: input.drone_id.map(str::to_string),
        session_id: Some(input.session_id.to_string()),
        title,
        body,
        actions,
        evidence: None,
    }
}

/// Input facts for building the Special Circumstances provider-conflict Card.
///
/// The pure core decision ([`crate::reviewer_provider_conflict`]) refuses a
/// review when the Special Circumstances provider equals the reviewed Drone's
/// provider; the Hub consumes that decision in `emit_provider_conflict_card`
/// and commits this Card as the one-step fix (ADR 0005). The review never
/// started: the Card references no Session, no cut-off exists, and the re-pin
/// effect carries a null cutoff id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConflictCardInput<'a> {
    pub project_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub drone_id: Option<&'a str>,
    /// The provider both the review and the reviewed Drone resolved to.
    pub special_circumstances_provider: Provider,
    /// Whether the other chat provider's key is configured.
    pub other_provider_configured: bool,
}

/// Refusal to author the Special Circumstances provider-conflict Card for a
/// non-chat provider.
///
/// The Card's only fix is moving the review to another chat provider, so a
/// Special Circumstances provider without one (local JEV) has no answerable
/// recovery: Card effect planning refuses `OpenProviderSettings` for
/// non-chat providers. Authoring fails closed with this typed error instead
/// of emitting a Card whose action could never succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderConflictCardError {
    /// The non-chat provider the Card was requested for.
    pub provider: Provider,
}

impl ProviderConflictCardError {
    /// Stable machine-readable refusal code.
    pub fn code(self) -> &'static str {
        "provider_conflict_non_chat_provider"
    }

    /// Human-readable, payload-free message for this refusal.
    pub fn message(&self) -> &'static str {
        "provider-conflict recovery requires a chat provider"
    }
}

impl std::fmt::Display for ProviderConflictCardError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ProviderConflictCardError {}

/// Build the host-authored Special Circumstances provider-conflict Card.
///
/// The Card explains that the review must run on a provider other than the
/// reviewed Drone's and offers the one-step fix (ADR 0005): when the other
/// chat provider is configured it re-pins the review role with a
/// `use_other_provider` action carrying no cutoff id (no paused turn to
/// retry); otherwise it opens Settings for the other chat provider whose key
/// is missing, so the Citizen can add that key. A Special Circumstances
/// provider without another chat provider (local JEV) is refused with
/// [`ProviderConflictCardError`]: no answerable Card exists for it because
/// Card effect planning refuses `OpenProviderSettings` for non-chat
/// providers. The builder performs no I/O and never reads or writes the
/// Record.
pub fn provider_conflict_card_authoring(
    input: &ProviderConflictCardInput<'_>,
) -> Result<CardAuthoring, ProviderConflictCardError> {
    // Fail closed up front: only a chat provider has the other chat provider
    // the one-step fix needs, and a non-chat provider would otherwise yield
    // an `OpenProviderSettings` action that effect planning always refuses.
    let Some(other) = other_chat_provider(input.special_circumstances_provider) else {
        return Err(ProviderConflictCardError {
            provider: input.special_circumstances_provider,
        });
    };
    let provider = provider_display_name(input.special_circumstances_provider);
    let other_name = provider_display_name(other);
    let (body, resolution) = if input.other_provider_configured {
        (
            format!(
                "Tessik can't start this review because the review and the reviewed Drone \
                     both use {provider}, and a review must run on a provider other than the \
                     reviewed Drone's. Use {other_name} for this review instead."
            ),
            action(
                "action_use_other_provider",
                &format!("Use {other_name}"),
                true,
                CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                    target_role: ModelRole::SpecialCircumstances,
                    provider: other,
                    cutoff_id: None,
                }),
            ),
        )
    } else {
        // The Citizen adds the other provider's key in Settings so the
        // review can move to it.
        (
            format!(
                "Tessik can't start this review because the review and the reviewed Drone \
                     both use {provider}, and a review must run on a provider other than the \
                     reviewed Drone's. Open Settings to add the {other_name} key."
            ),
            open_settings_action(other, &format!("Add {other_name} key")),
        )
    };

    Ok(CardAuthoring {
        project_id: input.project_id.map(str::to_string),
        task_id: input.task_id.map(str::to_string),
        drone_id: input.drone_id.map(str::to_string),
        // The review never started: no Session row exists to reference.
        session_id: None,
        title: "The review needs a different provider".to_string(),
        body,
        actions: vec![resolution],
        evidence: None,
    })
}

fn retry_action(cutoff_id: &str) -> CardActionAuthoring {
    action(
        "action_retry",
        "Try again",
        true,
        CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.to_string(),
        }),
    )
}

fn open_settings_action(provider: Provider, label: &str) -> CardActionAuthoring {
    action(
        "action_open_settings",
        label,
        true,
        CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings { provider }),
    )
}

fn action(id: &str, label: &str, default: bool, effect: CardEffect) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default: default.then_some(true),
        danger: None,
        declines: None,
        effect: Some(effect),
    }
}
