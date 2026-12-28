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
            vec![action(
                "action_open_settings",
                "Open Settings",
                true,
                CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings {
                    provider: input.provider,
                }),
            )],
        ),
        CutoffKind::AuthRejected => (
            format!("Your {provider} key was rejected"),
            format!(
                "{provider} did not accept the saved API key. Replace it in Settings; \
                 the unfinished turn will run again once the key is verified."
            ),
            vec![action(
                "action_open_settings",
                "Replace key",
                true,
                CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings {
                    provider: input.provider,
                }),
            )],
        ),
        CutoffKind::RateLimited => {
            let other = other_chat_provider(input.provider);
            let other_display = other
                .map(provider_display_name)
                .unwrap_or("another provider");
            let mut actions = vec![action(
                "action_retry",
                "Try again",
                true,
                CardEffect::RetryTurn(CardEffectRetryTurn {
                    cutoff_id: input.cutoff_id.to_string(),
                }),
            )];
            if input.other_provider_configured
                && let Some(other) = other
            {
                actions.push(action(
                    "action_use_other_provider",
                    &format!("Use {}", provider_display_name(other)),
                    false,
                    CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                        target_role: input.target_role,
                        provider: other,
                        cutoff_id: input.cutoff_id.to_string(),
                    }),
                ));
            }
            (
                format!("{provider} is limiting requests"),
                format!(
                    "The provider paused new work for now. You can try the turn again, or use \
                     {other_display} for this role."
                ),
                actions,
            )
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
            vec![action(
                "action_retry",
                "Try again",
                true,
                CardEffect::RetryTurn(CardEffectRetryTurn {
                    cutoff_id: input.cutoff_id.to_string(),
                }),
            )],
        ),
        CutoffKind::Unknown => (
            format!("{provider} could not finish this turn"),
            "The provider returned an error Tessik does not recognize. Try the turn again, \
             or check Activity for details."
                .to_string(),
            vec![action(
                "action_retry",
                "Try again",
                true,
                CardEffect::RetryTurn(CardEffectRetryTurn {
                    cutoff_id: input.cutoff_id.to_string(),
                }),
            )],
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
