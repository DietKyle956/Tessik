//! Session kind, built-in tool policy, shared compaction defaults, and the
//! validated Session model selection (ADR 0004, 0005, 0007).

use tessik_contract::Provider;

use crate::launch::LaunchError;

/// Built-in tool argument vector for a Mind Session (ADR 0004, 0007).
pub const MIND_TOOL_ARGS: &[&str] = &["--no-tools"];

/// Fixed Drone built-in allowlist (ADR 0004).
pub const DRONE_BUILTIN_TOOLS: &[&str] = &["read", "bash", "edit", "write"];

/// Built-in tool argument vector for a Drone Session (ADR 0004).
pub const DRONE_TOOL_ARGS: &[&str] = &["--tools", "read,bash,edit,write"];

/// Which isolated OMP Session profile is being launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// Orchestrator Mind: no built-in tools, neutral scratch cwd.
    Mind,
    /// Task Drone: fixed built-in coding tools, worktree cwd.
    Drone,
}

impl SessionKind {
    /// Canonical lowercase wire/stamp label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mind => "mind",
            Self::Drone => "drone",
        }
    }
}

/// Shared OMP auto-compaction overlay settings (ADR 0005, 0007).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionSettings {
    /// OMP auto-compaction stays enabled.
    pub enabled: bool,
    /// Fixed token trigger used ahead of the percentage threshold.
    pub threshold_tokens: u64,
    /// Percentage threshold left at the OMP default `-1`.
    pub threshold_percent: i64,
}

impl CompactionSettings {
    /// The single shared Mind/Drone compaction default (ADR 0007).
    pub const DEFAULT: Self = Self {
        enabled: true,
        threshold_tokens: 250_000,
        threshold_percent: -1,
    };
}

/// Validated built-in tool and compaction profile for a Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionProfile {
    kind: SessionKind,
}

impl SessionProfile {
    /// The Mind profile: `--no-tools` and neutral scratch cwd.
    pub const fn mind() -> Self {
        Self {
            kind: SessionKind::Mind,
        }
    }

    /// The Drone profile: exact `--tools read,bash,edit,write` allowlist.
    pub const fn drone() -> Self {
        Self {
            kind: SessionKind::Drone,
        }
    }

    /// Session kind carried by this profile.
    pub const fn kind(self) -> SessionKind {
        self.kind
    }

    /// Whether this is a Mind profile.
    pub const fn is_mind(self) -> bool {
        matches!(self.kind, SessionKind::Mind)
    }

    /// Built-in tool launch arguments in ADR-0004 order.
    pub const fn tool_args(self) -> &'static [&'static str] {
        match self.kind {
            SessionKind::Mind => MIND_TOOL_ARGS,
            SessionKind::Drone => DRONE_TOOL_ARGS,
        }
    }

    /// Built-in tools visible to the child.
    pub const fn builtin_tools(self) -> &'static [&'static str] {
        match self.kind {
            SessionKind::Mind => &[],
            SessionKind::Drone => DRONE_BUILTIN_TOOLS,
        }
    }

    /// Shared compaction defaults for this profile.
    pub const fn compaction(self) -> CompactionSettings {
        CompactionSettings::DEFAULT
    }

    /// Whether OMP auto-compaction is enabled (always true in V1).
    pub const fn compaction_enabled(self) -> bool {
        CompactionSettings::DEFAULT.enabled
    }

    /// Fixed OMP compaction token threshold (250,000).
    pub const fn compaction_threshold_tokens(self) -> u64 {
        CompactionSettings::DEFAULT.threshold_tokens
    }

    /// OMP compaction percentage threshold (left at `-1`).
    pub const fn compaction_threshold_percent(self) -> i64 {
        CompactionSettings::DEFAULT.threshold_percent
    }
}

impl Default for SessionProfile {
    fn default() -> Self {
        Self::mind()
    }
}

/// Validated model selection for one Session.
///
/// Construct through [`SessionModel::new`]; the constructor rejects
/// `Provider::LocalJev` (Sub-Mind is not an OMP Session) and empty,
/// whitespace-containing, or control-character model ids and thinking levels.
/// Helpers such as [`SessionModel::validate`] re-check the fields so a
/// directly constructed value still fails closed before launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionModel {
    /// Chat provider serving this Session (`deepseek` or `zai`).
    pub provider: Provider,
    /// Provider model id, e.g. `deepseek-v4-flash`.
    pub model_id: String,
    /// OMP thinking level, e.g. `high`.
    pub thinking_level: String,
}

impl SessionModel {
    /// Validate and construct a Session model selection.
    pub fn new(
        provider: Provider,
        model_id: impl Into<String>,
        thinking_level: impl Into<String>,
    ) -> Result<Self, LaunchError> {
        let model = Self {
            provider,
            model_id: model_id.into(),
            thinking_level: thinking_level.into(),
        };
        model.validate()?;
        Ok(model)
    }

    /// Re-validate provider, model id, and thinking level.
    pub fn validate(&self) -> Result<(), LaunchError> {
        if self.provider == Provider::LocalJev {
            return Err(LaunchError::UnsupportedProvider(self.provider));
        }
        if !valid_token(&self.model_id) {
            return Err(LaunchError::InvalidModel);
        }
        if !valid_token(&self.thinking_level) {
            return Err(LaunchError::InvalidThinkingLevel);
        }
        Ok(())
    }

    /// Environment variable carrying the selected provider key.
    ///
    /// Only `DEEPSEEK_API_KEY` or `ZAI_API_KEY` for a valid Session model.
    /// `LocalJev` is rejected by validation; this helper returns an empty
    /// string if called on an invalid direct construction.
    pub fn provider_env_var(&self) -> &'static str {
        match self.provider {
            Provider::Deepseek => "DEEPSEEK_API_KEY",
            Provider::Zai => "ZAI_API_KEY",
            Provider::LocalJev => "",
        }
    }

    /// Keychain account holding the selected provider key.
    ///
    /// `deepseek` or `zai` for a valid Session model; empty for the rejected
    /// `LocalJev` provider.
    pub fn provider_account(&self) -> &'static str {
        match self.provider {
            Provider::Deepseek => "deepseek",
            Provider::Zai => "zai",
            Provider::LocalJev => "",
        }
    }

    /// Provider id used by the OMP CLI `--model` argument.
    pub fn provider_cli_id(&self) -> &'static str {
        match self.provider {
            Provider::Deepseek => "deepseek",
            Provider::Zai => "zai",
            Provider::LocalJev => "local_jev",
        }
    }

    /// OMP `--model` argument value: `<provider>/<model_id>`.
    pub fn cli_model_arg(&self) -> String {
        format!("{}/{}", self.provider_cli_id(), self.model_id)
    }
}

impl From<&SessionModel> for SessionModel {
    fn from(model: &SessionModel) -> Self {
        model.clone()
    }
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessik_core::secret::Secret;

    #[test]
    fn profile_mind_uses_no_tools_and_shared_compaction() {
        let profile = SessionProfile::mind();
        assert_eq!(profile.kind(), SessionKind::Mind);
        assert_eq!(profile.tool_args(), &["--no-tools"]);
        assert!(profile.builtin_tools().is_empty());
        let compaction = profile.compaction();
        assert!(compaction.enabled);
        assert_eq!(compaction.threshold_tokens, 250_000);
        assert_eq!(compaction.threshold_percent, -1);
    }

    #[test]
    fn profile_drone_uses_exact_tool_allowlist_and_shared_compaction() {
        let profile = SessionProfile::drone();
        assert_eq!(profile.kind(), SessionKind::Drone);
        assert_eq!(profile.tool_args(), &["--tools", "read,bash,edit,write"]);
        assert_eq!(profile.builtin_tools(), &["read", "bash", "edit", "write"]);
        assert_eq!(profile.compaction(), SessionProfile::mind().compaction());
    }

    #[test]
    fn model_helpers_map_supported_providers() {
        let deepseek = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        assert_eq!(deepseek.provider_env_var(), "DEEPSEEK_API_KEY");
        assert_eq!(deepseek.provider_account(), "deepseek");
        assert_eq!(deepseek.cli_model_arg(), "deepseek/deepseek-v4-flash");

        let zai = SessionModel::new(Provider::Zai, "glm-5.3-flashx", "high").unwrap();
        assert_eq!(zai.provider_env_var(), "ZAI_API_KEY");
        assert_eq!(zai.provider_account(), "zai");
        assert_eq!(zai.cli_model_arg(), "zai/glm-5.3-flashx");
    }

    #[test]
    fn model_rejects_local_jev() {
        let error = SessionModel::new(Provider::LocalJev, "jev-1.14", "high").unwrap_err();
        assert_eq!(error, LaunchError::UnsupportedProvider(Provider::LocalJev));
        assert!(error.to_string().contains("local_jev"));
    }

    #[test]
    fn model_rejects_empty_whitespace_and_control_tokens() {
        for model_id in ["", " ", "\t", "deepseek v4", "deepseek\nv4", "deepseek\0v4"] {
            assert!(matches!(
                SessionModel::new(Provider::Deepseek, model_id, "high"),
                Err(LaunchError::InvalidModel)
            ));
        }
        for thinking in ["", " ", "\t", "high level", "high\n", "high\0"] {
            assert!(matches!(
                SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", thinking),
                Err(LaunchError::InvalidThinkingLevel)
            ));
        }
    }

    #[test]
    fn secret_debug_is_redacted() {
        let secret = Secret::new("sk-sentinel-secret-value");
        let rendered = format!("{secret:?}");
        assert_eq!(rendered, "Secret([redacted])");
        assert!(!rendered.contains("sk-sentinel-secret-value"));
    }
}
