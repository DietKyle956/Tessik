//! Strict per-Session OMP config overlay with a deterministic hand-written
//! YAML renderer (ADR 0004, 0005, 0007).
//!
//! No new YAML crate is needed: every value is fixed by the overlay type and
//! rendered in a stable order with explicit quoting, so the file bytes are
//! reproducible and pinned by tests.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::launch::SessionModel;
use crate::launch::profile::SessionProfile;

/// OMP `marketplace.autoUpdate` value that disables plugin update checks.
pub const MARKETPLACE_AUTO_UPDATE_OFF: &str = "off";
/// OMP auto-compaction stays enabled (ADR 0005, 0007).
pub const COMPACTION_ENABLED: bool = true;
/// Fixed OMP auto-compaction token trigger shared by Mind and Drone (ADR 0007).
pub const COMPACTION_THRESHOLD_TOKENS: u64 = 250_000;
/// Percentage threshold left at the OMP default `-1` (ADR 0007).
pub const COMPACTION_THRESHOLD_PERCENT: i64 = -1;

/// OMP chat model role IDs pinned to the Session's explicit model (ADR 0005).
pub const PINNED_CHAT_MODEL_ROLES: &[&str] = &[
    "default", "smol", "slow", "vision", "plan", "commit", "tiny", "memory", "task", "advisor",
    "widget",
];

/// OMP non-chat kind role IDs also pinned so no other model/provider can be
/// selected.
pub const PINNED_KIND_MODEL_ROLES: &[&str] = &["image", "web", "speech", "dictation", "judge"];

/// Every OMP model role pinned in the Session overlay.
pub const PINNED_MODEL_ROLES: &[&str] = &[
    "default",
    "smol",
    "slow",
    "vision",
    "plan",
    "commit",
    "tiny",
    "memory",
    "task",
    "advisor",
    "widget",
    "image",
    "web",
    "speech",
    "dictation",
    "judge",
];

/// Model provider ids kept enabled for OMP model resolution.
pub const ENABLED_MODEL_PROVIDERS: &[&str] = &["deepseek", "zai"];

/// Ambient capability-discovery providers disabled in every Session overlay.
///
/// Covers OMP native config, foreign CLI provider roots, shared context/MCP
/// files, plugins, managed skills, and SSH config sources (ADR 0004, 0011).
pub const DISABLED_CAPABILITY_PROVIDERS: &[&str] = &[
    "agent-plugins",
    "agents",
    "agents-md",
    "builtin-defaults",
    "claude",
    "claude-md",
    "claude-plugins",
    "cline",
    "codex",
    "cursor",
    "custom-context",
    "gemini",
    "github",
    "mcp-json",
    "native",
    "omp-managed",
    "omp-plugins",
    "opencode",
    "skillshare",
    "ssh-json",
    "vscode",
    "windsurf",
];

mod keys {
    pub const MARKETPLACE: &str = "marketplace";
    pub const AUTO_UPDATE: &str = "autoUpdate";
    pub const MCP: &str = "mcp";
    pub const ENABLE_PROJECT_CONFIG: &str = "enableProjectConfig";
    pub const TELEMETRY: &str = "telemetry";
    pub const OTLP_EXPORT_ENABLED: &str = "otlpExportEnabled";
    pub const SKILLS: &str = "skills";
    pub const ENABLED: &str = "enabled";
    pub const ENABLE_SKILL_COMMANDS: &str = "enableSkillCommands";
    pub const ENABLE_CODEX_USER: &str = "enableCodexUser";
    pub const ENABLE_CLAUDE_USER: &str = "enableClaudeUser";
    pub const ENABLE_CLAUDE_PROJECT: &str = "enableClaudeProject";
    pub const ENABLE_PI_USER: &str = "enablePiUser";
    pub const ENABLE_PI_PROJECT: &str = "enablePiProject";
    pub const ENABLE_AGENTS_USER: &str = "enableAgentsUser";
    pub const ENABLE_AGENTS_PROJECT: &str = "enableAgentsProject";
    pub const CUSTOM_DIRECTORIES: &str = "customDirectories";
    pub const EXTENSIONS: &str = "extensions";
    pub const ENABLED_PROVIDERS: &str = "enabledProviders";
    pub const DISABLED_PROVIDERS: &str = "disabledProviders";
    pub const RETRY: &str = "retry";
    pub const MODEL_FALLBACK: &str = "modelFallback";
    pub const FALLBACK_CHAINS: &str = "fallbackChains";
    pub const MODEL_ROLES: &str = "modelRoles";
    pub const COMPACTION: &str = "compaction";
    pub const THRESHOLD_TOKENS: &str = "thresholdTokens";
    pub const THRESHOLD_PERCENT: &str = "thresholdPercent";
}

/// Strict typed per-Session OMP overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOverlay {
    /// `marketplace.autoUpdate`; always `"off"`.
    pub marketplace_auto_update: String,
    /// `mcp.enableProjectConfig`; always false.
    pub mcp_enable_project_config: bool,
    /// `telemetry.otlpExportEnabled`; always false.
    pub telemetry_otlp_export_enabled: bool,
    /// `skills.enabled`; always false.
    pub skills_enabled: bool,
    /// `skills.enableSkillCommands`; always false.
    pub skills_enable_skill_commands: bool,
    /// `skills.enableCodexUser`; always false.
    pub skills_enable_codex_user: bool,
    /// `skills.enableClaudeUser`; always false.
    pub skills_enable_claude_user: bool,
    /// `skills.enableClaudeProject`; always false.
    pub skills_enable_claude_project: bool,
    /// `skills.enablePiUser`; always false.
    pub skills_enable_pi_user: bool,
    /// `skills.enablePiProject`; always false.
    pub skills_enable_pi_project: bool,
    /// `skills.enableAgentsUser`; always false.
    pub skills_enable_agents_user: bool,
    /// `skills.enableAgentsProject`; always false.
    pub skills_enable_agents_project: bool,
    /// `skills.customDirectories`; always empty.
    pub skills_custom_directories: Vec<String>,
    /// `extensions`; always empty in V1.
    pub extensions: Vec<String>,
    /// `enabledProviders`; model providers left enabled.
    pub enabled_providers: Vec<String>,
    /// `disabledProviders`; ambient capability providers disabled.
    pub disabled_providers: Vec<String>,
    /// `retry.enabled`; always false.
    pub retry_enabled: bool,
    /// `retry.modelFallback`; always false.
    pub retry_model_fallback: bool,
    /// `retry.fallbackChains`; always empty.
    pub retry_fallback_chains: BTreeMap<String, Vec<String>>,
    /// `modelRoles`; every chat helper role pinned to the Session model.
    pub model_roles: BTreeMap<String, String>,
    /// `compaction.enabled`; always true.
    pub compaction_enabled: bool,
    /// `compaction.thresholdTokens`; 250000.
    pub compaction_threshold_tokens: u64,
    /// `compaction.thresholdPercent`; -1.
    pub compaction_threshold_percent: i64,
}

impl SessionOverlay {
    /// Build the strict overlay for one Session profile and model.
    pub fn for_session(profile: &SessionProfile, model: &SessionModel) -> Self {
        let compaction = profile.compaction();
        let selector = model.cli_model_arg();
        let model_roles = PINNED_MODEL_ROLES
            .iter()
            .map(|role| ((*role).to_string(), selector.clone()))
            .collect();
        Self {
            marketplace_auto_update: MARKETPLACE_AUTO_UPDATE_OFF.to_string(),
            mcp_enable_project_config: false,
            telemetry_otlp_export_enabled: false,
            skills_enabled: false,
            skills_enable_skill_commands: false,
            skills_enable_codex_user: false,
            skills_enable_claude_user: false,
            skills_enable_claude_project: false,
            skills_enable_pi_user: false,
            skills_enable_pi_project: false,
            skills_enable_agents_user: false,
            skills_enable_agents_project: false,
            skills_custom_directories: Vec::new(),
            extensions: Vec::new(),
            enabled_providers: ENABLED_MODEL_PROVIDERS
                .iter()
                .map(|provider| (*provider).to_string())
                .collect(),
            disabled_providers: DISABLED_CAPABILITY_PROVIDERS
                .iter()
                .map(|provider| (*provider).to_string())
                .collect(),
            retry_enabled: false,
            retry_model_fallback: false,
            retry_fallback_chains: BTreeMap::new(),
            model_roles,
            compaction_enabled: compaction.enabled,
            compaction_threshold_tokens: compaction.threshold_tokens,
            compaction_threshold_percent: compaction.threshold_percent,
        }
    }

    /// Render deterministic YAML for `--config`.
    pub fn render_yaml(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{}:", keys::MARKETPLACE);
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::AUTO_UPDATE,
            yaml_quote(&self.marketplace_auto_update)
        );
        let _ = writeln!(out, "{}:", keys::MCP);
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_PROJECT_CONFIG,
            yaml_bool(self.mcp_enable_project_config)
        );
        let _ = writeln!(out, "{}:", keys::TELEMETRY);
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::OTLP_EXPORT_ENABLED,
            yaml_bool(self.telemetry_otlp_export_enabled)
        );

        let _ = writeln!(out, "{}:", keys::SKILLS);
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLED,
            yaml_bool(self.skills_enabled)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_SKILL_COMMANDS,
            yaml_bool(self.skills_enable_skill_commands)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_CODEX_USER,
            yaml_bool(self.skills_enable_codex_user)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_CLAUDE_USER,
            yaml_bool(self.skills_enable_claude_user)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_CLAUDE_PROJECT,
            yaml_bool(self.skills_enable_claude_project)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_PI_USER,
            yaml_bool(self.skills_enable_pi_user)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_PI_PROJECT,
            yaml_bool(self.skills_enable_pi_project)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_AGENTS_USER,
            yaml_bool(self.skills_enable_agents_user)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLE_AGENTS_PROJECT,
            yaml_bool(self.skills_enable_agents_project)
        );
        render_list_field(
            &mut out,
            "  ",
            keys::CUSTOM_DIRECTORIES,
            &self.skills_custom_directories,
        );

        render_list(&mut out, keys::EXTENSIONS, &self.extensions);
        render_list(&mut out, keys::ENABLED_PROVIDERS, &self.enabled_providers);
        render_list(&mut out, keys::DISABLED_PROVIDERS, &self.disabled_providers);

        let _ = writeln!(out, "{}:", keys::RETRY);
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLED,
            yaml_bool(self.retry_enabled)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::MODEL_FALLBACK,
            yaml_bool(self.retry_model_fallback)
        );
        if self.retry_fallback_chains.is_empty() {
            let _ = writeln!(out, "  {}: {{}}", keys::FALLBACK_CHAINS);
        } else {
            let _ = writeln!(out, "  {}:", keys::FALLBACK_CHAINS);
            for (key, values) in &self.retry_fallback_chains {
                let _ = writeln!(out, "    {}:", yaml_quote(key));
                for value in values {
                    let _ = writeln!(out, "      - {}", yaml_quote(value));
                }
            }
        }

        if self.model_roles.is_empty() {
            let _ = writeln!(out, "{}: {{}}", keys::MODEL_ROLES);
        } else {
            let _ = writeln!(out, "{}:", keys::MODEL_ROLES);
            for (role, selector) in &self.model_roles {
                let _ = writeln!(out, "  {role}: {}", yaml_quote(selector));
            }
        }

        let _ = writeln!(out, "{}:", keys::COMPACTION);
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::ENABLED,
            yaml_bool(self.compaction_enabled)
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::THRESHOLD_TOKENS,
            self.compaction_threshold_tokens
        );
        let _ = writeln!(
            out,
            "  {}: {}",
            keys::THRESHOLD_PERCENT,
            self.compaction_threshold_percent
        );
        out
    }
}

fn yaml_bool(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn render_list(out: &mut String, key: &str, values: &[String]) {
    if values.is_empty() {
        let _ = writeln!(out, "{key}: []");
        return;
    }
    let _ = writeln!(out, "{key}:");
    for value in values {
        let _ = writeln!(out, "  - {}", yaml_quote_if_needed(value));
    }
}

fn render_list_field(out: &mut String, indent: &str, key: &str, values: &[String]) {
    if values.is_empty() {
        let _ = writeln!(out, "{indent}{key}: []");
        return;
    }
    let _ = writeln!(out, "{indent}{key}:");
    for value in values {
        let _ = writeln!(out, "{indent}  - {}", yaml_quote_if_needed(value));
    }
}

/// Safe plain scalar for role/provider-style tokens; quotes anything that is
/// not a conservative ASCII identifier.
fn yaml_quote_if_needed(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    if plain
        && !matches!(
            value,
            "off" | "on" | "yes" | "no" | "true" | "false" | "null"
        )
    {
        value.to_string()
    } else {
        yaml_quote(value)
    }
}

fn yaml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::profile::{SessionKind, SessionProfile};
    use tessik_contract::Provider;

    fn deepseek_model() -> SessionModel {
        SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap()
    }

    #[test]
    fn overlay_fields_match_adr_semantics_for_both_profiles() {
        let model = deepseek_model();
        for profile in [SessionProfile::mind(), SessionProfile::drone()] {
            let overlay = SessionOverlay::for_session(&profile, &model);
            assert_eq!(overlay.marketplace_auto_update, "off");
            assert!(!overlay.mcp_enable_project_config);
            assert!(!overlay.telemetry_otlp_export_enabled);
            assert!(!overlay.skills_enabled);
            assert!(!overlay.skills_enable_skill_commands);
            assert!(!overlay.skills_enable_codex_user);
            assert!(!overlay.skills_enable_claude_user);
            assert!(!overlay.skills_enable_claude_project);
            assert!(!overlay.skills_enable_pi_user);
            assert!(!overlay.skills_enable_pi_project);
            assert!(!overlay.skills_enable_agents_user);
            assert!(!overlay.skills_enable_agents_project);
            assert!(overlay.skills_custom_directories.is_empty());
            assert!(overlay.extensions.is_empty());
            assert_eq!(overlay.enabled_providers, vec!["deepseek", "zai"]);
            for provider in [
                "native",
                "claude",
                "codex",
                "agents",
                "agents-md",
                "claude-md",
                "mcp-json",
                "agent-plugins",
                "claude-plugins",
                "omp-plugins",
                "gemini",
                "opencode",
                "cursor",
                "windsurf",
                "vscode",
                "cline",
                "github",
            ] {
                assert!(
                    overlay
                        .disabled_providers
                        .iter()
                        .any(|entry| entry == provider),
                    "missing disabled provider {provider}"
                );
            }
            assert!(
                !overlay
                    .disabled_providers
                    .iter()
                    .any(|entry| entry == "deepseek" || entry == "zai")
            );
            assert!(!overlay.retry_enabled);
            assert!(!overlay.retry_model_fallback);
            assert!(overlay.retry_fallback_chains.is_empty());
            assert!(
                overlay
                    .model_roles
                    .values()
                    .all(|value| value == "deepseek/deepseek-v4-flash")
            );
            for role in PINNED_MODEL_ROLES {
                assert_eq!(
                    overlay.model_roles.get(*role).map(String::as_str),
                    Some("deepseek/deepseek-v4-flash")
                );
            }
            assert!(overlay.compaction_enabled);
            assert_eq!(overlay.compaction_threshold_tokens, 250_000);
            assert_eq!(overlay.compaction_threshold_percent, -1);
        }
    }

    #[test]
    fn rendered_yaml_is_pinned_and_deterministic() {
        let model = deepseek_model();
        let profile = SessionProfile::drone();
        assert_eq!(profile.kind(), SessionKind::Drone);
        let overlay = SessionOverlay::for_session(&profile, &model);
        let expected = "\
marketplace:
  autoUpdate: \"off\"
mcp:
  enableProjectConfig: false
telemetry:
  otlpExportEnabled: false
skills:
  enabled: false
  enableSkillCommands: false
  enableCodexUser: false
  enableClaudeUser: false
  enableClaudeProject: false
  enablePiUser: false
  enablePiProject: false
  enableAgentsUser: false
  enableAgentsProject: false
  customDirectories: []
extensions: []
enabledProviders:
  - deepseek
  - zai
disabledProviders:
  - agent-plugins
  - agents
  - agents-md
  - builtin-defaults
  - claude
  - claude-md
  - claude-plugins
  - cline
  - codex
  - cursor
  - custom-context
  - gemini
  - github
  - mcp-json
  - native
  - omp-managed
  - omp-plugins
  - opencode
  - skillshare
  - ssh-json
  - vscode
  - windsurf
retry:
  enabled: false
  modelFallback: false
  fallbackChains: {}
modelRoles:
  advisor: \"deepseek/deepseek-v4-flash\"
  commit: \"deepseek/deepseek-v4-flash\"
  default: \"deepseek/deepseek-v4-flash\"
  dictation: \"deepseek/deepseek-v4-flash\"
  image: \"deepseek/deepseek-v4-flash\"
  judge: \"deepseek/deepseek-v4-flash\"
  memory: \"deepseek/deepseek-v4-flash\"
  plan: \"deepseek/deepseek-v4-flash\"
  slow: \"deepseek/deepseek-v4-flash\"
  smol: \"deepseek/deepseek-v4-flash\"
  speech: \"deepseek/deepseek-v4-flash\"
  task: \"deepseek/deepseek-v4-flash\"
  tiny: \"deepseek/deepseek-v4-flash\"
  vision: \"deepseek/deepseek-v4-flash\"
  web: \"deepseek/deepseek-v4-flash\"
  widget: \"deepseek/deepseek-v4-flash\"
compaction:
  enabled: true
  thresholdTokens: 250000
  thresholdPercent: -1
";
        assert_eq!(overlay.render_yaml(), expected);
        assert_eq!(overlay.render_yaml(), overlay.render_yaml());
        // Mind and Drone share the exact same overlay for the same model.
        let mind = SessionOverlay::for_session(&SessionProfile::mind(), &model);
        assert_eq!(mind.render_yaml(), expected);
    }

    #[test]
    fn rendered_yaml_pins_zai_model_in_every_role() {
        let model = SessionModel::new(Provider::Zai, "glm-5.3-flashx", "high").unwrap();
        let overlay = SessionOverlay::for_session(&SessionProfile::drone(), &model);
        let yaml = overlay.render_yaml();
        for role in PINNED_MODEL_ROLES {
            assert!(
                yaml.contains(&format!("  {role}: \"zai/glm-5.3-flashx\"\n")),
                "missing pinned zai role {role}"
            );
        }
        assert!(!yaml.contains("deepseek/"));
    }
}
