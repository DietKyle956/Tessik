//! Unused V1 extra-extension launch hook seam (ADR 0004, 0011).
//!
//! V1 always passes `--no-extensions` and loads no extension. [`crate::launch::command::LaunchPlan`]
//! nevertheless accepts an [`ExtraExtensionHook`] so a later reviewed hook can
//! append explicit extension launch arguments without changing the launch
//! contract. The context carries no provider key.

use std::ffi::OsString;
use std::path::Path;

use crate::launch::SessionModel;
use crate::launch::environment::HostEnvironment;
use crate::launch::profile::SessionProfile;
use crate::launch::session::SessionPaths;

/// Non-secret launch context supplied to an [`ExtraExtensionHook`].
#[derive(Debug, Clone, Copy)]
pub struct LaunchContext<'a> {
    /// Managed Session paths.
    pub paths: &'a SessionPaths,
    /// Child working directory (Mind scratch cwd or Drone worktree).
    pub cwd: &'a Path,
    /// Session profile.
    pub profile: &'a SessionProfile,
    /// Session model selection.
    pub model: &'a SessionModel,
    /// Native session file passed with `--resume`, when resuming.
    pub resume: Option<&'a Path>,
    /// Host identity and delivery environment.
    pub host: &'a HostEnvironment,
}

/// Optional seam that may append extra launch arguments for a future reviewed
/// extension. V1 configures [`NoExtraExtensionHook`] and always passes
/// `--no-extensions`.
///
/// Returning an error fails the launch with [`crate::launch::LaunchError::HookFailed`];
/// the returned error text is deliberately discarded so hook-provided prose
/// cannot leak into diagnostics.
pub trait ExtraExtensionHook: Send + Sync {
    /// Return extra launch arguments appended after `--resume` (if any).
    fn extra_args(&self, context: &LaunchContext<'_>) -> Result<Vec<OsString>, String>;
}

/// Default hook that adds no arguments and loads no extension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoExtraExtensionHook;

impl ExtraExtensionHook for NoExtraExtensionHook {
    fn extra_args(&self, _context: &LaunchContext<'_>) -> Result<Vec<OsString>, String> {
        Ok(Vec::new())
    }
}

/// Shared default no-op hook instance used by [`crate::launch::LaunchPlan::with_defaults`].
pub static NO_EXTRA_EXTENSION_HOOK: NoExtraExtensionHook = NoExtraExtensionHook;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::SessionProfile;
    use crate::launch::environment::HostEnvironment;
    use crate::launch::session::{PreparedSession, SessionPaths, SessionRequest, prepare_session};
    use tessik_contract::Provider;

    fn prepared(dir: &tempfile::TempDir) -> PreparedSession {
        let tessik_home = dir.path().join("state");
        let model = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").unwrap();
        let request = SessionRequest::new(
            &tessik_home,
            "hook-session",
            SessionProfile::mind(),
            model,
            "prompt",
            None,
        );
        prepare_session(&request).unwrap()
    }

    #[test]
    fn no_extra_extension_hook_returns_no_args() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = prepared(&dir);
        let paths: &SessionPaths = prepared.paths();
        let host = HostEnvironment::default();
        let context = LaunchContext {
            paths,
            cwd: prepared.cwd(),
            profile: prepared.profile(),
            model: prepared.model(),
            resume: None,
            host: &host,
        };
        assert!(
            NoExtraExtensionHook
                .extra_args(&context)
                .unwrap()
                .is_empty()
        );
    }
}
