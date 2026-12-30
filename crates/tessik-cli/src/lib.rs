//! Command-line client for Tessik Hub.
//!
//! `tessik-cli` is a same-user non-browser client that reads `hub.json`,
//! authenticates with the bootstrap bearer token over loopback, and speaks
//! only the `tessik-contract` wire protocol (ADR 0001, 0003, 0009).

mod card;
mod discovery;
mod error;
mod http;
mod project;
mod protocol;
mod provider;
mod repo;
mod roles;
mod status;

use std::ffi::OsString;

pub use error::CliError;

/// Run the CLI with arguments after the program name and return stdout text.
pub fn run(args: &[OsString]) -> Result<String, CliError> {
    let mut text = Vec::with_capacity(args.len());
    for arg in args {
        match arg.to_str() {
            Some(value) => text.push(value),
            None => return Err(CliError::InvalidUsage),
        }
    }

    match text.as_slice() {
        ["status"] => status::run_status(),
        ["settings", "roles", "get"] => roles::run_get(),
        ["settings", "roles", "set", role, provider] => roles::run_set(role, provider, None, None),
        ["settings", "roles", "set", role, provider, model_id] => {
            roles::run_set(role, provider, Some(model_id), None)
        }
        [
            "settings",
            "roles",
            "set",
            role,
            provider,
            model_id,
            thinking_level,
        ] => roles::run_set(role, provider, Some(model_id), Some(thinking_level)),
        ["settings", "roles", "clear", role] => roles::run_clear(role),
        ["project", "list"] => project::run_list(),
        ["project", "create", key, name] => project::run_create(key, name, None),
        ["project", "create", key, name, autonomy] => {
            project::run_create(key, name, Some(autonomy))
        }
        ["project", "show", project_id] => project::run_show(project_id),
        ["project", "update", project_id, name] => project::run_update(project_id, name, None),
        ["project", "update", project_id, name, autonomy] => {
            project::run_update(project_id, name, Some(autonomy))
        }
        [
            "project",
            "set-curved-binding",
            project_id,
            curved_base_url,
            curved_project_key,
        ] => project::run_set_curved_binding(project_id, curved_base_url, curved_project_key),
        ["project", "clear-curved-binding", project_id] => {
            project::run_clear_curved_binding(project_id)
        }
        ["project", "set-default-repo", project_id] => {
            project::run_set_default_repo(project_id, None)
        }
        ["project", "set-default-repo", project_id, repo_id] => {
            project::run_set_default_repo(project_id, Some(repo_id))
        }
        ["repo", "list"] => repo::run_list(),
        ["repo", "add", project_id, name, local_path] => {
            repo::run_add(project_id, name, local_path, None)
        }
        ["repo", "add", project_id, name, local_path, options_json] => {
            repo::run_add(project_id, name, local_path, Some(options_json))
        }
        ["repo", "show", repo_id] => repo::run_show(repo_id),
        ["repo", "update", repo_id, options_json] => repo::run_update(repo_id, options_json),
        ["repo", "remove", repo_id] => repo::run_remove(repo_id),
        ["provider", "status"] => provider::run_status(),
        ["provider", "key", "save", provider] => provider::run_save(provider),
        ["provider", "key", "remove", provider] => provider::run_remove(provider),
        ["provider", "key", "verify", provider] => provider::run_verify(provider),
        ["card", "answer", card_id, action_id] => card::run_answer(card_id, action_id),
        _ => Err(CliError::InvalidUsage),
    }
}
