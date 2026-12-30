//! Structured check report and end-to-end harness checks.
//!
//! Every check is an independent entry in an ordered registry with a phase
//! (`Live`, `Shutdown`, `PostShutdown`, `Cleanup`). Failures are recorded as
//! structured `FAIL <name>: <detail>` lines instead of panicking so teardown
//! still runs and the CLI exits nonzero on any failed check.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::PathBuf;
use std::sync::LazyLock;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tessik_contract::{
    ACTIVITY_VISIBLE_EVENT_TYPES, Card, CardAnswer, CardAuthor, CardEffect, CardEffectFailure,
    CardEffectRetryTurn, CardMessagesResponse, CardResolutionResult, CardRevision, CardStatus,
    CommandResponse, CommandResult, EVENT_CARD_ANSWERED, EVENT_CARD_CREATED, EVENT_CARD_READ,
    EVENT_CARD_REPLIED, EVENT_CARD_REVISED, EVENT_CARD_WITHDRAWN, EVENT_HUB_NAME_SET,
    EVENT_PROJECT_CREATED, EVENT_PROJECT_CURVED_BINDING_CHANGED, EVENT_PROJECT_UPDATED,
    EVENT_TURN_CUTOFF_DISMISSED, EVENT_TURN_CUTOFF_OPENED, EVENT_TURN_CUTOFF_RESOLVED, ErrorCode,
    ErrorEnvelope, Event, EventsResponse, FRAME_SANDBOX, MetaResponse, PROTOCOL_VERSION, Snapshot,
    TurnCutoffStatus,
};
use tessik_core::{
    CardAuthorScope, CardRevisionChange, FRAME_BRIDGE_SCRIPT, FRAME_BRIDGE_SHA256,
    PERSONAL_PROJECT_KEY, csp_sha256_source, is_activity_visible_event, parent_app_csp,
};
use tessik_hub::config::DEFAULT_HUB_NAME;
use tessik_store::{EventsQuery, Store, StoreError};

use super::containment::{CONTAINMENT_CHECK_NAMES, ContainmentCheckOutcome, containment_checks};
use super::http::{self, Header, HttpResponse};
use super::hub::{
    EVIDENCE_CHECK_NAME, EVIDENCE_CHECK_SUMMARY, EVIDENCE_NOT_DONE, EVIDENCE_RISK,
    EVIDENCE_VERIFIED, EVIDENCE_WHAT_CHANGED, HOST_EFFECT_ACTION, HOST_EFFECT_TITLE,
    HOST_WITHDRAW_ACTION, HOST_WITHDRAW_TITLE, HUB_NAME, HarnessFixtures, HubInfo, HubProcess,
    MIND_ANSWER_NAME, MIND_ANSWER_VALUE, MIND_CHOICE_ACTION, MIND_DECLINE_ACTION, MIND_R1_ACTION,
    MIND_R1_BODY, MIND_R1_TITLE, MIND_R2_BODY, MIND_R2_TITLE, MIND_THREAD_TITLE, Sandbox, entity,
    find_hub_binary, host_effect_cutoff_id, host_effect_session_id, seed_fixtures, spawn_hub,
};
use super::loopback::{LoopbackCheckOutcome, loopback_containment_checks};
use super::reference_host::ReferenceHost;
use super::util::{SHELL_OR_NATIVE_MARKERS, sandbox_values, sha256_hex};

pub use super::hub::HarnessError;

/// Single structured check outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Accumulated structured pass/fail report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckReport {
    outcomes: Vec<CheckOutcome>,
}

impl CheckReport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a passing check.
    pub fn pass(&mut self, name: impl Into<String>) {
        self.outcomes.push(CheckOutcome {
            name: name.into(),
            passed: true,
            detail: String::new(),
        });
    }

    /// Record a failing check with a single-line detail.
    pub fn fail(&mut self, name: impl Into<String>, detail: impl Into<String>) {
        self.outcomes.push(CheckOutcome {
            name: name.into(),
            passed: false,
            detail: detail.into(),
        });
    }

    /// Record a fallible check result.
    pub fn record(&mut self, name: &str, result: Result<(), String>) {
        match result {
            Ok(()) => self.pass(name),
            Err(detail) => self.fail(name, detail),
        }
    }

    pub fn outcomes(&self) -> &[CheckOutcome] {
        &self.outcomes
    }

    pub fn passed_count(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.passed)
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|outcome| !outcome.passed)
            .count()
    }

    pub fn is_success(&self) -> bool {
        self.failed_count() == 0
    }

    /// Render every outcome as one structured line per check.
    pub fn render(&self) -> String {
        let mut rendered = String::new();
        for outcome in &self.outcomes {
            if outcome.passed {
                rendered.push_str("PASS ");
                rendered.push_str(&outcome.name);
                rendered.push('\n');
            } else {
                rendered.push_str("FAIL ");
                rendered.push_str(&outcome.name);
                rendered.push_str(": ");
                rendered.push_str(&sanitize_detail(&outcome.detail));
                rendered.push('\n');
            }
        }
        rendered
    }
}

fn sanitize_detail(detail: &str) -> String {
    let sanitized = super::browser::sanitize_detail(detail);
    if sanitized.is_empty() {
        "failed".to_string()
    } else {
        sanitized
    }
}

/// Lifecycle phase for a registered harness check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckPhase {
    Live,
    Shutdown,
    PostShutdown,
    Cleanup,
}

/// Named check function operating on the shared harness state.
#[derive(Clone)]
pub struct HarnessCheck {
    pub name: String,
    pub phase: CheckPhase,
    pub run: fn(&mut Harness) -> Result<(), String>,
}

impl HarnessCheck {
    pub fn new(
        name: impl Into<String>,
        phase: CheckPhase,
        run: fn(&mut Harness) -> Result<(), String>,
    ) -> Self {
        Self {
            name: name.into(),
            phase,
            run,
        }
    }
}

/// Shared state exposed to checks and reusable by TES-60 additions.
pub struct Harness {
    hub: Option<HubProcess>,
    sandbox: Sandbox,
    fixtures: HarnessFixtures,
}

impl Harness {
    pub fn sandbox(&self) -> &Sandbox {
        &self.sandbox
    }

    pub fn sandbox_mut(&mut self) -> &mut Sandbox {
        &mut self.sandbox
    }

    pub fn fixtures(&self) -> &HarnessFixtures {
        &self.fixtures
    }

    pub fn hub(&self) -> Option<&HubProcess> {
        self.hub.as_ref()
    }

    pub fn hub_mut(&mut self) -> Option<&mut HubProcess> {
        self.hub.as_mut()
    }

    pub fn info(&self) -> Result<&HubInfo, String> {
        self.hub
            .as_ref()
            .map(HubProcess::info)
            .ok_or_else(|| "hub process is not running".to_string())
    }

    /// Send one request to the Hub and enforce response hygiene (no CORS,
    /// cookies, or bearer-token leakage).
    pub fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[Header],
        body: &[u8],
    ) -> Result<HttpResponse, String> {
        let info = self.info()?;
        let response = http::request(info.port, method, path, headers, body)
            .map_err(|error| format!("{method} {path}: {error}"))?;
        for (name, value) in &response.headers {
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("access-control-") || lower == "set-cookie" {
                return Err(format!(
                    "{method} {path}: forbidden browser header {name}: {value}"
                ));
            }
            if name.contains(&info.token) || value.contains(&info.token) {
                return Err(format!("{method} {path}: response leaked bearer token"));
            }
        }
        if response.body_text().contains(&info.token) {
            return Err(format!(
                "{method} {path}: response body leaked bearer token"
            ));
        }
        Ok(response)
    }

    pub fn get(&self, path: &str) -> Result<HttpResponse, String> {
        let info = self.info()?;
        self.request("GET", path, &base_headers(info), &[])
    }

    pub fn get_unauth(&self, path: &str) -> Result<HttpResponse, String> {
        let info = self.info()?;
        self.request("GET", path, &host_only_headers(info), &[])
    }

    pub fn get_with_wrong_auth(&self, path: &str) -> Result<HttpResponse, String> {
        let info = self.info()?;
        self.request("GET", path, &wrong_auth_headers(info), &[])
    }

    pub fn post_command(
        &self,
        command_id: &str,
        command_type: &str,
        content: Value,
    ) -> Result<HttpResponse, String> {
        let info = self.info()?;
        let body = serde_json::to_vec(&json!({
            "commandId": command_id,
            "command": {
                "type": command_type,
                "content": content,
            },
        }))
        .map_err(|error| format!("serializing {command_type} command: {error}"))?;
        self.request("POST", "/api/commands", &json_headers(info), &body)
    }

    /// Start the minimal reference host with no Card mounts.
    pub fn start_reference_host(&self) -> Result<ReferenceHost, String> {
        ReferenceHost::start().map_err(|error| error.to_string())
    }
}

/// Baseline check registry in execution order.
pub fn baseline_checks() -> Vec<HarnessCheck> {
    vec![
        HarnessCheck::new("http.meta-auth", CheckPhase::Live, check_meta_auth),
        HarnessCheck::new(
            "http.card-detail-revisions",
            CheckPhase::Live,
            check_card_detail_revisions,
        ),
        HarnessCheck::new(
            "http.artifact-delivery",
            CheckPhase::Live,
            check_artifact_delivery,
        ),
        HarnessCheck::new(
            "http.commands-answer",
            CheckPhase::Live,
            check_commands_answer,
        ),
        HarnessCheck::new(
            "http.commands-effect-gating",
            CheckPhase::Live,
            check_commands_effect_gating,
        ),
        HarnessCheck::new(
            "http.commands-withdraw",
            CheckPhase::Live,
            check_commands_withdraw,
        ),
        HarnessCheck::new(
            "http.commands-thread-read",
            CheckPhase::Live,
            check_commands_thread_read,
        ),
        HarnessCheck::new(
            "http.commands-hub-name",
            CheckPhase::Live,
            check_commands_hub_name,
        ),
        HarnessCheck::new(
            "events.compact-and-filters",
            CheckPhase::Live,
            check_events_compact_and_filters,
        ),
        HarnessCheck::new(
            "activity.visibility",
            CheckPhase::Live,
            check_activity_visibility,
        ),
        HarnessCheck::new(
            "reference-host.page",
            CheckPhase::Live,
            check_reference_host_page,
        ),
        HarnessCheck::new(
            "containment.mount-rejections",
            CheckPhase::Live,
            check_containment_mount_rejections,
        ),
        HarnessCheck::new(
            "containment.data-only-csp",
            CheckPhase::Live,
            check_containment_data_only_csp,
        ),
        HarnessCheck::new(
            "containment.reference-host-static",
            CheckPhase::Live,
            check_containment_reference_host_static,
        ),
        HarnessCheck::new(
            "containment.canary-zero-requests",
            CheckPhase::Live,
            check_containment_canary_zero_requests,
        ),
        HarnessCheck::new(
            "containment.browser-corpus",
            CheckPhase::Live,
            check_containment_browser_corpus,
        ),
        HarnessCheck::new(
            "containment.loopback.exact-get",
            CheckPhase::Live,
            check_containment_loopback_exact_get,
        ),
        HarnessCheck::new(
            "containment.loopback.get-only",
            CheckPhase::Live,
            check_containment_loopback_get_only,
        ),
        HarnessCheck::new(
            "containment.loopback.uniform-404",
            CheckPhase::Live,
            check_containment_loopback_uniform_404,
        ),
        HarnessCheck::new(
            "containment.loopback.token-shape-redaction",
            CheckPhase::Live,
            check_containment_loopback_token_shape_redaction,
        ),
        HarnessCheck::new(
            "containment.loopback.no-token-logging",
            CheckPhase::Live,
            check_containment_loopback_no_token_logging,
        ),
        HarnessCheck::new(
            "containment.loopback.teardown",
            CheckPhase::Live,
            check_containment_loopback_teardown,
        ),
        HarnessCheck::new(
            "containment.loopback.frame-cap",
            CheckPhase::Live,
            check_containment_loopback_frame_cap,
        ),
        HarnessCheck::new(
            "containment.loopback.isolation",
            CheckPhase::Live,
            check_containment_loopback_isolation,
        ),
        HarnessCheck::new(
            "containment.loopback.raster-policy",
            CheckPhase::Live,
            check_containment_loopback_raster_policy,
        ),
        HarnessCheck::new(
            "containment.loopback.bridge-hash-crlf",
            CheckPhase::Live,
            check_containment_loopback_bridge_hash_crlf,
        ),
        HarnessCheck::new("teardown.hub", CheckPhase::Shutdown, check_teardown_hub),
        HarnessCheck::new(
            "post-shutdown.effect-resolution",
            CheckPhase::PostShutdown,
            check_post_shutdown_effect_resolution,
        ),
        HarnessCheck::new(
            "teardown.home-removed",
            CheckPhase::Cleanup,
            check_teardown_home_removed,
        ),
    ]
}

const LOOPBACK_CHECK_NAMES: [&str; 10] = [
    "containment.loopback.exact-get",
    "containment.loopback.get-only",
    "containment.loopback.uniform-404",
    "containment.loopback.token-shape-redaction",
    "containment.loopback.no-token-logging",
    "containment.loopback.teardown",
    "containment.loopback.frame-cap",
    "containment.loopback.isolation",
    "containment.loopback.raster-policy",
    "containment.loopback.bridge-hash-crlf",
];

static LOOPBACK_OUTCOMES: LazyLock<Vec<LoopbackCheckOutcome>> =
    LazyLock::new(
        || match std::panic::catch_unwind(loopback_containment_checks) {
            Ok(outcomes) => outcomes,
            Err(payload) => LOOPBACK_CHECK_NAMES
                .iter()
                .map(|name| LoopbackCheckOutcome {
                    name,
                    result: Err(format!(
                        "loopback containment suite panicked: {}",
                        panic_payload_message(payload.as_ref())
                    )),
                })
                .collect(),
        },
    );

static CONTAINMENT_OUTCOMES: LazyLock<Vec<ContainmentCheckOutcome>> =
    LazyLock::new(|| match std::panic::catch_unwind(containment_checks) {
        Ok(outcomes) => outcomes,
        Err(payload) => CONTAINMENT_CHECK_NAMES
            .iter()
            .map(|name| ContainmentCheckOutcome {
                name,
                result: Err(format!(
                    "containment suite panicked: {}",
                    panic_payload_message(payload.as_ref())
                )),
            })
            .collect(),
    });

fn cached_loopback_outcomes() -> &'static [LoopbackCheckOutcome] {
    &LOOPBACK_OUTCOMES
}

fn cached_containment_outcomes() -> &'static [ContainmentCheckOutcome] {
    &CONTAINMENT_OUTCOMES
}

fn loopback_outcome_result(name: &'static str) -> Result<(), String> {
    let outcomes = cached_loopback_outcomes();
    let mut found: Option<&LoopbackCheckOutcome> = None;
    let mut seen = BTreeSet::new();
    for outcome in outcomes {
        if !LOOPBACK_CHECK_NAMES.contains(&outcome.name) {
            return Err(format!(
                "unexpected loopback check outcome `{}`",
                outcome.name
            ));
        }
        if !seen.insert(outcome.name) {
            return Err(format!(
                "duplicate loopback check outcome `{}`",
                outcome.name
            ));
        }
        if outcome.name == name {
            found = Some(outcome);
        }
    }
    if seen.len() != LOOPBACK_CHECK_NAMES.len() {
        return Err(format!(
            "loopback containment suite returned {} outcome(s) for {} check(s)",
            seen.len(),
            LOOPBACK_CHECK_NAMES.len()
        ));
    }
    found
        .map(|outcome| outcome.result.clone())
        .ok_or_else(|| format!("loopback check `{name}` did not run"))?
}

fn containment_outcome_result(name: &'static str) -> Result<(), String> {
    let outcomes = cached_containment_outcomes();
    let mut found: Option<&ContainmentCheckOutcome> = None;
    let mut seen = BTreeSet::new();
    for outcome in outcomes {
        if !CONTAINMENT_CHECK_NAMES.contains(&outcome.name) {
            return Err(format!(
                "unexpected containment check outcome `{}`",
                outcome.name
            ));
        }
        if !seen.insert(outcome.name) {
            return Err(format!(
                "duplicate containment check outcome `{}`",
                outcome.name
            ));
        }
        if outcome.name == name {
            found = Some(outcome);
        }
    }
    if seen.len() != CONTAINMENT_CHECK_NAMES.len() {
        return Err(format!(
            "containment suite returned {} outcome(s) for {} check(s)",
            seen.len(),
            CONTAINMENT_CHECK_NAMES.len()
        ));
    }
    found
        .map(|outcome| outcome.result.clone())
        .ok_or_else(|| format!("containment check `{name}` did not run"))?
}

fn check_containment_mount_rejections(_harness: &mut Harness) -> Result<(), String> {
    containment_outcome_result("containment.mount-rejections")
}

fn check_containment_data_only_csp(_harness: &mut Harness) -> Result<(), String> {
    containment_outcome_result("containment.data-only-csp")
}

fn check_containment_reference_host_static(_harness: &mut Harness) -> Result<(), String> {
    containment_outcome_result("containment.reference-host-static")
}

fn check_containment_canary_zero_requests(_harness: &mut Harness) -> Result<(), String> {
    containment_outcome_result("containment.canary-zero-requests")
}

fn check_containment_browser_corpus(_harness: &mut Harness) -> Result<(), String> {
    containment_outcome_result("containment.browser-corpus")
}

fn check_containment_loopback_exact_get(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.exact-get")
}

fn check_containment_loopback_get_only(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.get-only")
}

fn check_containment_loopback_uniform_404(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.uniform-404")
}

fn check_containment_loopback_token_shape_redaction(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.token-shape-redaction")
}

fn check_containment_loopback_no_token_logging(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.no-token-logging")
}

fn check_containment_loopback_teardown(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.teardown")
}

fn check_containment_loopback_frame_cap(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.frame-cap")
}

fn check_containment_loopback_isolation(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.isolation")
}

fn check_containment_loopback_raster_policy(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.raster-policy")
}

fn check_containment_loopback_bridge_hash_crlf(_harness: &mut Harness) -> Result<(), String> {
    loopback_outcome_result("containment.loopback.bridge-hash-crlf")
}

/// Run the baseline harness checks in the current repository root.
pub fn run() -> CheckReport {
    match env::current_dir() {
        Ok(repo_root) => run_in_repo_root(repo_root),
        Err(error) => {
            let mut report = CheckReport::new();
            report.fail(
                "setup.repo-root",
                format!("reading current directory failed: {error}"),
            );
            report
        }
    }
}

/// Run the harness rooted at an explicit repository path.
pub fn run_in_repo_root(repo_root: PathBuf) -> CheckReport {
    let mut report = CheckReport::new();

    let mut sandbox = match Sandbox::new() {
        Ok(sandbox) => sandbox,
        Err(error) => {
            report.fail("setup.sandbox", error.to_string());
            return report;
        }
    };
    let fixtures = match seed_fixtures(&sandbox) {
        Ok(fixtures) => {
            report.pass("setup.fixtures");
            fixtures
        }
        Err(error) => {
            report.fail("setup.fixtures", error.to_string());
            record_cleanup_after_setup_failure(&mut report, &mut sandbox);
            return report;
        }
    };
    let binary = match find_hub_binary(&repo_root) {
        Ok(binary) => binary,
        Err(error) => {
            report.fail("setup.hub", error.to_string());
            record_cleanup_after_setup_failure(&mut report, &mut sandbox);
            return report;
        }
    };
    let hub_process = match spawn_hub(&binary, &sandbox) {
        Ok(process) => process,
        Err(error) => {
            report.fail("setup.hub", error.to_string());
            record_cleanup_after_setup_failure(&mut report, &mut sandbox);
            return report;
        }
    };

    let mut checks = baseline_checks();
    checks.sort_by_key(|check| check.phase);

    let mut harness = Harness {
        hub: Some(hub_process),
        sandbox,
        fixtures,
    };
    for check in &checks {
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (check.run)(&mut harness)))
                .map_err(|payload| {
                    format!(
                        "check panicked: {}",
                        panic_payload_message(payload.as_ref())
                    )
                })
                .and_then(|inner| inner);
        report.record(&check.name, result);
    }
    report
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn record_cleanup_after_setup_failure(report: &mut CheckReport, sandbox: &mut Sandbox) {
    match sandbox.cleanup() {
        Ok(()) => report.pass("teardown.home-removed"),
        Err(error) => report.fail("teardown.home-removed", error.to_string()),
    }
}

fn base_headers(info: &HubInfo) -> Vec<Header> {
    vec![info.host_header(), info.bearer_header()]
}

fn host_only_headers(info: &HubInfo) -> Vec<Header> {
    vec![info.host_header()]
}

fn wrong_auth_headers(info: &HubInfo) -> Vec<Header> {
    vec![
        info.host_header(),
        (
            "Authorization".to_string(),
            "Bearer wrong-harness-token".to_string(),
        ),
    ]
}

fn json_headers(info: &HubInfo) -> Vec<Header> {
    let mut headers = base_headers(info);
    headers.push(("Content-Type".to_string(), "application/json".to_string()));
    headers
}

fn ensure(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn expect_status(response: &HttpResponse, expected: u16, context: &str) -> Result<(), String> {
    if response.status == expected {
        Ok(())
    } else {
        Err(format!(
            "{context}: expected HTTP {expected}, got {}: {}",
            response.status,
            response.body_text()
        ))
    }
}

fn decode_json<T: DeserializeOwned>(response: &HttpResponse, context: &str) -> Result<T, String> {
    serde_json::from_slice(&response.body).map_err(|error| {
        format!(
            "{context}: invalid JSON response ({error}): {}",
            response.body_text()
        )
    })
}

fn expect_error(
    response: &HttpResponse,
    status: u16,
    code: ErrorCode,
    message: &str,
    context: &str,
) -> Result<(), String> {
    expect_status(response, status, context)?;
    let envelope: ErrorEnvelope = decode_json(response, context)?;
    ensure(
        envelope.error.code == code,
        format!(
            "{context}: expected error code {code:?}, got {:?}",
            envelope.error.code
        ),
    )?;
    ensure(
        envelope.error.message == message,
        format!(
            "{context}: expected message {message:?}, got {:?}",
            envelope.error.message
        ),
    )?;
    ensure(
        !envelope.error.retryable,
        format!("{context}: error retryable must be false"),
    )?;
    ensure(
        envelope
            .error
            .request_id
            .as_deref()
            .is_some_and(|request_id| !request_id.is_empty()),
        format!("{context}: error envelope missing requestId"),
    )?;
    ensure(
        response.header("content-type") == Some("application/json"),
        format!(
            "{context}: error content-type must be application/json, got {:?}",
            response.header("content-type")
        ),
    )?;
    Ok(())
}

fn decode_command(
    response: &HttpResponse,
    command_id: &str,
    context: &str,
) -> Result<CommandResponse, String> {
    expect_status(response, 200, context)?;
    let decoded: CommandResponse = decode_json(response, context)?;
    ensure(
        decoded.command_id == command_id,
        format!(
            "{context}: response commandId {:?} does not match {command_id:?}",
            decoded.command_id
        ),
    )?;
    Ok(decoded)
}

fn expect_card_answered(
    response: &HttpResponse,
    command_id: &str,
    card_id: &str,
    context: &str,
) -> Result<(CommandResponse, String), String> {
    let decoded = decode_command(response, command_id, context)?;
    let resolution_id = match &decoded.result {
        CommandResult::CardAnswered(answered) => {
            ensure(
                answered.card_id == card_id,
                format!(
                    "{context}: card_answered cardId {:?} does not match {card_id:?}",
                    answered.card_id
                ),
            )?;
            ensure(
                !answered.resolution_id.is_empty(),
                format!("{context}: resolutionId must be non-empty"),
            )?;
            answered.resolution_id.clone()
        }
        other => {
            return Err(format!(
                "{context}: expected card_answered result, got {other:?}"
            ));
        }
    };
    Ok((decoded, resolution_id))
}

fn expect_card_replied(
    response: &HttpResponse,
    command_id: &str,
    card_id: &str,
    context: &str,
) -> Result<(CommandResponse, String), String> {
    let decoded = decode_command(response, command_id, context)?;
    let message_id = match &decoded.result {
        CommandResult::CardReplied(replied) => {
            ensure(
                replied.card_id == card_id,
                format!(
                    "{context}: card_replied cardId {:?} does not match {card_id:?}",
                    replied.card_id
                ),
            )?;
            ensure(
                !replied.message_id.is_empty(),
                format!("{context}: messageId must be non-empty"),
            )?;
            replied.message_id.clone()
        }
        other => {
            return Err(format!(
                "{context}: expected card_replied result, got {other:?}"
            ));
        }
    };
    Ok((decoded, message_id))
}

fn expect_card_withdrawn(
    response: &HttpResponse,
    command_id: &str,
    card_id: &str,
    context: &str,
) -> Result<CommandResponse, String> {
    let decoded = decode_command(response, command_id, context)?;
    match &decoded.result {
        CommandResult::CardWithdrawn(withdrawn) => {
            ensure(
                withdrawn.card_id == card_id,
                format!(
                    "{context}: card_withdrawn cardId {:?} does not match {card_id:?}",
                    withdrawn.card_id
                ),
            )?;
            Ok(decoded)
        }
        other => Err(format!(
            "{context}: expected card_withdrawn result, got {other:?}"
        )),
    }
}

fn expect_card_read(
    response: &HttpResponse,
    command_id: &str,
    card_id: &str,
    context: &str,
) -> Result<CommandResponse, String> {
    let decoded = decode_command(response, command_id, context)?;
    match &decoded.result {
        CommandResult::CardRead(read) => {
            ensure(
                read.card_id == card_id,
                format!(
                    "{context}: card_read cardId {:?} does not match {card_id:?}",
                    read.card_id
                ),
            )?;
            Ok(decoded)
        }
        other => Err(format!(
            "{context}: expected card_read result, got {other:?}"
        )),
    }
}

fn get_card(
    harness: &Harness,
    card_id: &str,
    context: &str,
) -> Result<(Card, HttpResponse), String> {
    let path = format!("/api/cards/{card_id}");
    let response = harness.get(&path)?;
    expect_status(&response, 200, context)?;
    let card: Card = decode_json(&response, context)?;
    ensure(
        card.id == card_id,
        format!(
            "{context}: card id {:?} does not match {card_id:?}",
            card.id
        ),
    )?;
    Ok((card, response))
}

fn get_revision(
    harness: &Harness,
    card_id: &str,
    revision_id: &str,
    context: &str,
) -> Result<(CardRevision, HttpResponse), String> {
    let path = format!("/api/cards/{card_id}/revisions/{revision_id}");
    let response = harness.get(&path)?;
    expect_status(&response, 200, context)?;
    let revision: CardRevision = decode_json(&response, context)?;
    ensure(
        revision.card_id == card_id,
        format!(
            "{context}: revision cardId {:?} does not match {card_id:?}",
            revision.card_id
        ),
    )?;
    ensure(
        revision.revision_id == revision_id,
        format!(
            "{context}: revisionId {:?} does not match {revision_id:?}",
            revision.revision_id
        ),
    )?;
    Ok((revision, response))
}

fn get_snapshot(harness: &Harness) -> Result<(Snapshot, HttpResponse), String> {
    let response = harness.get("/api/snapshot")?;
    expect_status(&response, 200, "GET /api/snapshot")?;
    let snapshot: Snapshot = decode_json(&response, "GET /api/snapshot")?;
    Ok((snapshot, response))
}

fn get_events(harness: &Harness, query: &str) -> Result<Vec<Event>, String> {
    let path = if query.is_empty() {
        "/api/events".to_string()
    } else {
        format!("/api/events?{query}")
    };
    let response = harness.get(&path)?;
    expect_status(&response, 200, &format!("GET {path}"))?;
    let decoded: EventsResponse = decode_json(&response, &format!("GET {path}"))?;
    Ok(decoded.events)
}

fn get_messages(
    harness: &Harness,
    card_id: &str,
    query: Option<&str>,
) -> Result<(CardMessagesResponse, HttpResponse), String> {
    let path = match query {
        Some(query) => format!("/api/cards/{card_id}/messages?{query}"),
        None => format!("/api/cards/{card_id}/messages"),
    };
    let response = harness.get(&path)?;
    expect_status(&response, 200, &format!("GET {path}"))?;
    let decoded: CardMessagesResponse = decode_json(&response, &format!("GET {path}"))?;
    Ok((decoded, response))
}

fn card_body_markers() -> [&'static str; 5] {
    [
        "HARNESS-MIND-R1-BODY",
        "HARNESS-MIND-R2-BODY",
        "HARNESS-EFFECT-BODY",
        "HARNESS-WITHDRAW-BODY",
        "HARNESS-THREAD-BODY",
    ]
}

fn evidence_markers() -> [&'static str; 4] {
    [
        "HARNESS-WHAT-CHANGED",
        "HARNESS-VERIFIED",
        "HARNESS-RISK",
        "HARNESS-NOT-DONE",
    ]
}

fn artifact_byte_markers() -> [&'static str; 2] {
    ["TESSIK-HARNESS-PICTURE-BYTES", "HARNESS-LOG-BYTES"]
}

fn all_markers() -> Vec<&'static str> {
    let mut markers = Vec::new();
    markers.extend(card_body_markers());
    markers.extend(evidence_markers());
    markers.extend(artifact_byte_markers());
    markers
}

fn body_and_artifact_markers() -> Vec<&'static str> {
    let mut markers = Vec::new();
    markers.extend(card_body_markers());
    markers.extend(artifact_byte_markers());
    markers
}

fn evidence_and_artifact_markers() -> Vec<&'static str> {
    let mut markers = Vec::new();
    markers.extend(evidence_markers());
    markers.extend(artifact_byte_markers());
    markers
}

fn assert_absent(raw: &str, forbidden: &[&str], context: &str) -> Result<(), String> {
    for marker in forbidden {
        if raw.contains(marker) {
            return Err(format!("{context}: leaked forbidden content {marker:?}"));
        }
    }
    Ok(())
}

fn assert_no_body_field(raw: &str, context: &str) -> Result<(), String> {
    ensure(
        !raw.contains("\"body\""),
        format!("{context}: response must not carry a body field"),
    )
}

fn check_meta_auth(harness: &mut Harness) -> Result<(), String> {
    let info = harness.info()?.clone();

    let meta_response = harness.request("GET", "/api/meta", &host_only_headers(&info), &[])?;
    expect_status(&meta_response, 200, "unauthenticated GET /api/meta")?;
    let meta: MetaResponse = decode_json(&meta_response, "GET /api/meta")?;
    ensure(
        meta.protocol_version == PROTOCOL_VERSION,
        format!(
            "GET /api/meta: protocolVersion {:?} does not match {PROTOCOL_VERSION:?}",
            meta.protocol_version
        ),
    )?;
    ensure(
        meta.hub_name == DEFAULT_HUB_NAME,
        format!(
            "GET /api/meta: expected default hub name {DEFAULT_HUB_NAME}, got {:?}",
            meta.hub_name
        ),
    )?;

    let unauth = harness.get_unauth("/api/snapshot")?;
    expect_error(
        &unauth,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        "unauthenticated GET /api/snapshot",
    )?;
    let wrong = harness.get_with_wrong_auth("/api/snapshot")?;
    expect_error(
        &wrong,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        "wrong-token GET /api/snapshot",
    )?;

    let unknown_route = harness.get_unauth("/api/not-a-route")?;
    expect_error(
        &unknown_route,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        "unauthenticated unknown route",
    )?;

    let (snapshot, snapshot_response) = get_snapshot(harness)?;
    ensure(
        snapshot.protocol_version == PROTOCOL_VERSION,
        format!(
            "snapshot protocolVersion {:?} does not match {PROTOCOL_VERSION:?}",
            snapshot.protocol_version
        ),
    )?;
    ensure(
        snapshot.cards.len() == 4,
        format!(
            "snapshot must contain 4 seeded cards, got {}",
            snapshot.cards.len()
        ),
    )?;
    let raw = snapshot_response.body_text();
    assert_absent(&raw, &all_markers(), "GET /api/snapshot")?;
    assert_no_body_field(&raw, "GET /api/snapshot")?;

    let fixtures = harness.fixtures();
    let host_card = snapshot
        .cards
        .iter()
        .find(|card| card.id == fixtures.host_effect_card_id)
        .ok_or_else(|| "snapshot missing host effect card".to_string())?;
    let evidence = host_card
        .evidence
        .as_ref()
        .ok_or_else(|| "snapshot host effect card missing evidence metadata".to_string())?;
    ensure(
        evidence.checks.len() == 1
            && evidence.checks[0].name == EVIDENCE_CHECK_NAME
            && evidence.checks[0].log_artifact_id.as_deref()
                == Some(fixtures.log_artifact.id.as_str()),
        "snapshot host effect evidence check metadata mismatch",
    )?;
    ensure(
        evidence.pictures.before.len() == 1
            && evidence.pictures.after.len() == 1
            && evidence.pictures.before[0].artifact_id == fixtures.picture_artifact.id
            && evidence.pictures.after[0].artifact_id == fixtures.picture_artifact.id,
        "snapshot host effect evidence picture metadata mismatch",
    )?;
    Ok(())
}

fn check_card_detail_revisions(harness: &mut Harness) -> Result<(), String> {
    let fixtures = harness.fixtures().clone();

    let (mind_card, mind_raw) = get_card(
        harness,
        &fixtures.mind_decision_card_id,
        "GET mind decision card",
    )?;
    ensure(
        mind_card.status == CardStatus::Open,
        format!(
            "mind decision card status must be open, got {:?}",
            mind_card.status
        ),
    )?;
    ensure(
        mind_card.title == MIND_R2_TITLE,
        format!(
            "mind decision title {:?} does not match revised title",
            mind_card.title
        ),
    )?;
    ensure(
        mind_card.current_revision_id == fixtures.mind_decision_revision2_id,
        "mind decision currentRevisionId did not advance to revision 2",
    )?;
    let action_ids: Vec<&str> = mind_card
        .actions
        .iter()
        .map(|action| action.id.as_str())
        .collect();
    ensure(
        action_ids == vec![MIND_CHOICE_ACTION, MIND_DECLINE_ACTION],
        format!("unexpected mind decision actions: {action_ids:?}"),
    )?;
    ensure(
        mind_card
            .actions
            .iter()
            .all(|action| action.effect.is_none()),
        "mind-authored actions must not carry typed host effects",
    )?;
    let mind_evidence = mind_card
        .evidence
        .as_ref()
        .ok_or_else(|| "mind decision card missing evidence".to_string())?;
    let before_picture = mind_evidence
        .pictures
        .before
        .first()
        .ok_or_else(|| "mind decision evidence missing before picture".to_string())?;
    let after_picture = mind_evidence
        .pictures
        .after
        .first()
        .ok_or_else(|| "mind decision evidence missing after picture".to_string())?;
    ensure(
        before_picture.artifact_id == fixtures.picture_artifact.id
            && after_picture.artifact_id == fixtures.picture_artifact.id,
        "mind decision evidence picture artifact id mismatch",
    )?;
    ensure(
        mind_evidence.checks.is_empty(),
        "mind-authored evidence must not carry checks",
    )?;
    assert_absent(
        &mind_raw.body_text(),
        &body_and_artifact_markers(),
        "GET mind decision card",
    )?;
    assert_no_body_field(&mind_raw.body_text(), "GET mind decision card")?;

    let (revision1, revision1_response) = get_revision(
        harness,
        &fixtures.mind_decision_card_id,
        &fixtures.mind_decision_revision1_id,
        "GET mind revision 1",
    )?;
    ensure(revision1.body == MIND_R1_BODY, "revision 1 body mismatch")?;
    ensure(
        u64::from(revision1.revision_number) == 1,
        format!(
            "revision 1 number must be 1, got {}",
            revision1.revision_number
        ),
    )?;
    ensure(
        revision1.sha256 == sha256_hex(MIND_R1_BODY.as_bytes()),
        "revision 1 sha256 mismatch",
    )?;
    let revision1_raw = revision1_response.body_text();
    assert_absent(
        &revision1_raw,
        &evidence_and_artifact_markers(),
        "GET mind revision 1",
    )?;

    let (revision2, revision2_response) = get_revision(
        harness,
        &fixtures.mind_decision_card_id,
        &fixtures.mind_decision_revision2_id,
        "GET mind revision 2",
    )?;
    ensure(revision2.body == MIND_R2_BODY, "revision 2 body mismatch")?;
    ensure(
        u64::from(revision2.revision_number) == 2,
        format!(
            "revision 2 number must be 2, got {}",
            revision2.revision_number
        ),
    )?;
    ensure(
        revision2.sha256 == sha256_hex(MIND_R2_BODY.as_bytes()),
        "revision 2 sha256 mismatch",
    )?;
    ensure(
        revision1.body != revision2.body,
        "revisions must remain distinct immutable bodies",
    )?;
    assert_absent(
        &revision2_response.body_text(),
        &evidence_and_artifact_markers(),
        "GET mind revision 2",
    )?;

    let mismatch_path = format!(
        "/api/cards/{}/revisions/{}",
        fixtures.mind_thread_card_id, fixtures.mind_decision_revision1_id
    );
    let mismatch = harness.get(&mismatch_path)?;
    expect_error(
        &mismatch,
        404,
        ErrorCode::NotFound,
        "not found",
        "GET mismatched card/revision",
    )?;
    let missing_path = format!(
        "/api/cards/{}/revisions/{}",
        fixtures.mind_decision_card_id,
        entity(9999)
    );
    let missing = harness.get(&missing_path)?;
    expect_error(
        &missing,
        404,
        ErrorCode::NotFound,
        "not found",
        "GET unknown revision",
    )?;

    let (host_card, host_raw) = get_card(
        harness,
        &fixtures.host_effect_card_id,
        "GET host effect card",
    )?;
    let host_evidence = host_card
        .evidence
        .as_ref()
        .ok_or_else(|| "host effect card missing evidence".to_string())?;
    ensure(
        host_evidence.what_changed == EVIDENCE_WHAT_CHANGED
            && host_evidence.verified == EVIDENCE_VERIFIED
            && host_evidence.risk == EVIDENCE_RISK
            && host_evidence.not_done == EVIDENCE_NOT_DONE,
        "host effect evidence narrative text mismatch",
    )?;
    ensure(
        host_evidence.checks.len() == 1
            && host_evidence.checks[0].name == EVIDENCE_CHECK_NAME
            && host_evidence.checks[0].summary.as_deref() == Some(EVIDENCE_CHECK_SUMMARY)
            && host_evidence.checks[0].log_artifact_id.as_deref()
                == Some(fixtures.log_artifact.id.as_str()),
        "host effect evidence check row mismatch",
    )?;
    ensure(
        host_evidence.pictures.before.len() == 1
            && host_evidence.pictures.after.len() == 1
            && host_evidence.pictures.after[0].is_new == Some(true)
            && host_evidence.pictures.before[0].artifact_id == fixtures.picture_artifact.id,
        "host effect evidence pictures mismatch",
    )?;
    let host_raw_text = host_raw.body_text();
    assert_absent(
        &host_raw_text,
        &body_and_artifact_markers(),
        "GET host effect card",
    )?;
    assert_no_body_field(&host_raw_text, "GET host effect card")?;
    ensure(
        host_card.actions.len() == 1
            && host_card.actions[0].id == HOST_EFFECT_ACTION
            && host_card.actions[0].effect
                == Some(CardEffect::RetryTurn(CardEffectRetryTurn {
                    cutoff_id: host_effect_cutoff_id(),
                })),
        "host effect card action must carry the typed retry_turn effect",
    )?;
    Ok(())
}

fn request_with_range(
    harness: &mut Harness,
    path: &str,
    range: &str,
) -> Result<HttpResponse, String> {
    let info = harness.info()?.clone();
    let mut headers = base_headers(&info);
    headers.push(("Range".to_string(), range.to_string()));
    harness.request("GET", path, &headers, &[])
}

fn assert_artifact_headers(
    response: &HttpResponse,
    media_type: &str,
    sha256: &str,
    filename: &str,
    context: &str,
) -> Result<(), String> {
    ensure(
        response.header("content-type") == Some(media_type),
        format!(
            "{context}: content-type {:?} does not match {media_type:?}",
            response.header("content-type")
        ),
    )?;
    ensure(
        response.header("etag") == Some(format!("\"{sha256}\"").as_str()),
        format!("{context}: ETag must be strong quoted sha256"),
    )?;
    ensure(
        response.header("accept-ranges") == Some("bytes"),
        format!("{context}: Accept-Ranges must be bytes"),
    )?;
    ensure(
        response.header("x-content-type-options") == Some("nosniff"),
        format!("{context}: X-Content-Type-Options must be nosniff"),
    )?;
    ensure(
        response.header("cache-control") == Some("no-store"),
        format!("{context}: Cache-Control must be no-store"),
    )?;
    ensure(
        response.header("content-disposition")
            == Some(format!("attachment; filename=\"{filename}\"").as_str()),
        format!("{context}: Content-Disposition mismatch"),
    )?;
    Ok(())
}

fn check_artifact_delivery(harness: &mut Harness) -> Result<(), String> {
    let fixture = harness.fixtures().picture_artifact.clone();
    let path = format!("/api/artifacts/{}", fixture.id);

    let full = harness.get(&path)?;
    expect_status(&full, 200, "GET artifact full")?;
    ensure(
        full.body == fixture.bytes,
        "GET artifact full returned different bytes",
    )?;
    assert_artifact_headers(
        &full,
        &fixture.media_type,
        &fixture.sha256,
        &fixture.filename,
        "GET artifact full",
    )?;
    ensure(
        full.header("content-length") == Some(fixture.bytes.len().to_string().as_str()),
        "GET artifact full content-length mismatch",
    )?;
    ensure(
        full.header("content-range").is_none(),
        "GET artifact full must not carry Content-Range",
    )?;

    let range = request_with_range(harness, &path, "bytes=0-3")?;
    expect_status(&range, 206, "GET artifact range 0-3")?;
    ensure(
        range.body == fixture.bytes[..4],
        "GET artifact range 0-3 returned wrong bytes",
    )?;
    assert_artifact_headers(
        &range,
        &fixture.media_type,
        &fixture.sha256,
        &fixture.filename,
        "GET artifact range 0-3",
    )?;
    ensure(
        range.header("content-range")
            == Some(format!("bytes 0-3/{}", fixture.bytes.len()).as_str()),
        format!(
            "GET artifact range 0-3 Content-Range mismatch: {:?}",
            range.header("content-range")
        ),
    )?;
    ensure(
        range.header("content-length") == Some("4"),
        "GET artifact range 0-3 content-length mismatch",
    )?;

    let suffix = request_with_range(harness, &path, "bytes=-4")?;
    expect_status(&suffix, 206, "GET artifact suffix range")?;
    let expected_suffix_start = fixture.bytes.len() - 4;
    ensure(
        suffix.body == fixture.bytes[expected_suffix_start..],
        "GET artifact suffix range returned wrong bytes",
    )?;
    ensure(
        suffix.header("content-range")
            == Some(
                format!(
                    "bytes {}-{}/{}",
                    expected_suffix_start,
                    fixture.bytes.len() - 1,
                    fixture.bytes.len()
                )
                .as_str(),
            ),
        "GET artifact suffix range Content-Range mismatch",
    )?;

    let invalid = request_with_range(harness, &path, &format!("bytes={}-", fixture.bytes.len()))?;
    expect_error(
        &invalid,
        416,
        ErrorCode::RangeNotSatisfiable,
        "range not satisfiable",
        "GET artifact unsatisfiable range",
    )?;
    ensure(
        invalid.header("content-range")
            == Some(format!("bytes */{}", fixture.bytes.len()).as_str()),
        "GET artifact unsatisfiable range Content-Range mismatch",
    )?;
    ensure(
        !invalid
            .body
            .starts_with(&fixture.bytes[..4.min(fixture.bytes.len())]),
        "GET artifact 416 must not carry artifact bytes",
    )?;

    let unauth = harness.request(
        "GET",
        &path,
        &{
            let info = harness.info()?.clone();
            host_only_headers(&info)
        },
        &[],
    )?;
    expect_error(
        &unauth,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        "unauthenticated GET artifact",
    )?;
    Ok(())
}

fn check_commands_answer(harness: &mut Harness) -> Result<(), String> {
    let fixtures = harness.fixtures().clone();
    let card_id = fixtures.mind_decision_card_id.clone();
    let thread_card_id = fixtures.mind_thread_card_id.clone();

    let stale = harness.post_command(
        &entity(2001),
        "answer_card",
        json!({
            "cardId": card_id,
            "actionId": MIND_R1_ACTION,
        }),
    )?;
    expect_error(
        &stale,
        400,
        ErrorCode::InvalidCommand,
        "card action was not found on the current revision",
        "answer with stale revision-1 action",
    )?;
    let (open_card, _) = get_card(harness, &card_id, "GET card after stale answer")?;
    ensure(
        open_card.status == CardStatus::Open,
        "stale action refusal must keep the card open",
    )?;

    let note = harness.post_command(
        &entity(2002),
        "answer_card",
        json!({
            "cardId": thread_card_id,
            "actionId": "anything",
        }),
    )?;
    expect_error(
        &note,
        400,
        ErrorCode::InvalidCommand,
        "note cards cannot be answered",
        "answer note card",
    )?;
    let (note_card, _) = get_card(harness, &thread_card_id, "GET note card after refusal")?;
    ensure(
        note_card.status == CardStatus::Open && note_card.answered_at.is_none(),
        "note refusal must not resolve the note card",
    )?;

    let answer_command_id = entity(2003);
    let answer_body = json!({
        "cardId": card_id,
        "actionId": MIND_CHOICE_ACTION,
        "answers": [{"name": MIND_ANSWER_NAME, "value": MIND_ANSWER_VALUE}],
    });
    let first_response =
        harness.post_command(&answer_command_id, "answer_card", answer_body.clone())?;
    let (first_decoded, resolution_id) = expect_card_answered(
        &first_response,
        &answer_command_id,
        &card_id,
        "answer mind decision card",
    )?;
    ensure(
        !resolution_id.is_empty(),
        "answer response resolutionId must be non-empty",
    )?;
    let (answered_card, answered_raw) = get_card(harness, &card_id, "GET answered mind card")?;
    ensure(
        answered_card.status == CardStatus::Answered,
        format!(
            "answered card status must be answered, got {:?}",
            answered_card.status
        ),
    )?;
    ensure(
        answered_card.answered_at.is_some(),
        "answered card must carry answeredAt",
    )?;
    ensure(
        answered_card.current_revision_id == fixtures.mind_decision_revision2_id,
        "answered card must keep its current revision",
    )?;
    ensure(
        answered_card.evidence.is_some(),
        "answered card must freeze and retain evidence",
    )?;
    assert_absent(
        &answered_raw.body_text(),
        &card_body_markers(),
        "GET answered mind card",
    )?;
    assert_no_body_field(&answered_raw.body_text(), "GET answered mind card")?;

    let replay = harness.post_command(&answer_command_id, "answer_card", answer_body.clone())?;
    let (replay_decoded, replay_resolution_id) = expect_card_answered(
        &replay,
        &answer_command_id,
        &card_id,
        "replay answer mind decision card",
    )?;
    ensure(
        replay_decoded == first_decoded,
        "answer replay must return the stored command response",
    )?;
    ensure(
        replay_resolution_id == resolution_id,
        "answer replay must reuse the recorded resolutionId",
    )?;

    let payload_conflict = harness.post_command(
        &answer_command_id,
        "answer_card",
        json!({
            "cardId": card_id,
            "actionId": MIND_DECLINE_ACTION,
        }),
    )?;
    expect_error(
        &payload_conflict,
        409,
        ErrorCode::Conflict,
        "commandId already used with a different payload",
        "answer commandId payload conflict",
    )?;

    let second = harness.post_command(
        &entity(2004),
        "answer_card",
        json!({
            "cardId": card_id,
            "actionId": MIND_DECLINE_ACTION,
        }),
    )?;
    expect_error(
        &second,
        409,
        ErrorCode::Conflict,
        "card is not open",
        "second distinct answer",
    )?;

    let (after, _) = get_card(harness, &card_id, "GET card after conflicts")?;
    ensure(
        after.status == CardStatus::Answered && after.answered_at == answered_card.answered_at,
        "failed follow-up answers must not mutate the answered card",
    )?;
    Ok(())
}

fn check_commands_effect_gating(harness: &mut Harness) -> Result<(), String> {
    let fixtures = harness.fixtures().clone();
    let card_id = fixtures.host_effect_card_id.clone();
    let command_id = entity(2101);
    let content = json!({
        "cardId": card_id,
        "actionId": HOST_EFFECT_ACTION,
    });

    let first = harness.post_command(&command_id, "answer_card", content.clone())?;
    let (first_decoded, resolution_id) =
        expect_card_answered(&first, &command_id, &card_id, "answer host effect card")?;
    let (answered, answered_raw) = get_card(harness, &card_id, "GET answered effect card")?;
    ensure(
        answered.status == CardStatus::Answered,
        "host effect card must become answered after one resolution",
    )?;
    ensure(
        answered.answered_at.is_some(),
        "host effect card must set answeredAt",
    )?;
    ensure(
        answered.evidence.is_some(),
        "host effect card must retain frozen evidence",
    )?;
    assert_absent(
        &answered_raw.body_text(),
        &body_and_artifact_markers(),
        "GET answered effect card",
    )?;
    assert_no_body_field(&answered_raw.body_text(), "GET answered effect card")?;

    let replay = harness.post_command(&command_id, "answer_card", content)?;
    let (replay_decoded, replay_resolution_id) =
        expect_card_answered(&replay, &command_id, &card_id, "replay effect answer")?;
    ensure(
        replay_decoded == first_decoded && replay_resolution_id == resolution_id,
        "effect answer replay must return the stored resolution result",
    )?;

    let second = harness.post_command(
        &entity(2102),
        "answer_card",
        json!({
            "cardId": card_id,
            "actionId": HOST_EFFECT_ACTION,
        }),
    )?;
    expect_error(
        &second,
        409,
        ErrorCode::Conflict,
        "card is not open",
        "second effect answer",
    )?;

    let (after, _) = get_card(harness, &card_id, "GET effect card after conflicts")?;
    ensure(
        after.status == CardStatus::Answered && after.answered_at == answered.answered_at,
        "effect card follow-up failures must not mutate the answered card",
    )?;
    Ok(())
}

fn check_commands_withdraw(harness: &mut Harness) -> Result<(), String> {
    let fixtures = harness.fixtures().clone();

    let forbidden = harness.post_command(
        &entity(2201),
        "withdraw_card",
        json!({"cardId": fixtures.mind_thread_card_id}),
    )?;
    expect_error(
        &forbidden,
        403,
        ErrorCode::Forbidden,
        "forbidden",
        "withdraw mind-authored card",
    )?;
    let (mind_card, _) = get_card(
        harness,
        &fixtures.mind_thread_card_id,
        "GET mind card after forbidden withdraw",
    )?;
    ensure(
        mind_card.status == CardStatus::Open && mind_card.withdrawn_at.is_none(),
        "forbidden Mind withdraw must not mutate the card",
    )?;

    let command_id = entity(2202);
    let content = json!({"cardId": fixtures.host_withdraw_card_id});
    let first = harness.post_command(&command_id, "withdraw_card", content.clone())?;
    let first_decoded = expect_card_withdrawn(
        &first,
        &command_id,
        &fixtures.host_withdraw_card_id,
        "withdraw host card",
    )?;
    let (withdrawn, _) = get_card(
        harness,
        &fixtures.host_withdraw_card_id,
        "GET withdrawn host card",
    )?;
    ensure(
        withdrawn.status == CardStatus::Withdrawn,
        format!(
            "withdrawn card status must be withdrawn, got {:?}",
            withdrawn.status
        ),
    )?;
    ensure(
        withdrawn.withdrawn_at.is_some(),
        "withdrawn card must set withdrawnAt",
    )?;
    ensure(
        withdrawn.title == HOST_WITHDRAW_TITLE,
        "withdrawn card must preserve its title",
    )?;
    ensure(
        withdrawn.current_revision_id == fixtures.host_withdraw_revision_id,
        "withdrawn card must preserve its current revision",
    )?;

    let replay = harness.post_command(&command_id, "withdraw_card", content)?;
    let replay_decoded = expect_card_withdrawn(
        &replay,
        &command_id,
        &fixtures.host_withdraw_card_id,
        "replay withdraw host card",
    )?;
    ensure(
        replay_decoded == first_decoded,
        "withdraw replay must return the stored command response",
    )?;

    let closing = harness.post_command(
        &entity(2203),
        "withdraw_card",
        json!({"cardId": fixtures.host_withdraw_card_id}),
    )?;
    expect_error(
        &closing,
        409,
        ErrorCode::Conflict,
        "card is not open",
        "second distinct withdraw",
    )?;

    let answer_closed = harness.post_command(
        &entity(2204),
        "answer_card",
        json!({
            "cardId": fixtures.host_withdraw_card_id,
            "actionId": HOST_WITHDRAW_ACTION,
        }),
    )?;
    expect_error(
        &answer_closed,
        409,
        ErrorCode::Conflict,
        "card is not open",
        "answer withdrawn card",
    )?;
    Ok(())
}

fn check_commands_thread_read(harness: &mut Harness) -> Result<(), String> {
    let fixtures = harness.fixtures().clone();
    let card_id = fixtures.mind_thread_card_id.clone();
    let reply_one_body = "First harness reply HARNESS-REPLY-ONE";
    let reply_two_body = "Second harness reply HARNESS-REPLY-TWO";

    let reply_one_command = entity(2301);
    let reply_one_content = json!({"cardId": card_id, "body": reply_one_body});
    let reply_one = harness.post_command(
        &reply_one_command,
        "reply_to_card",
        reply_one_content.clone(),
    )?;
    let (reply_one_decoded, message_one) = expect_card_replied(
        &reply_one,
        &reply_one_command,
        &card_id,
        "first thread reply",
    )?;

    let (still_open, _) = get_card(harness, &card_id, "GET card after first reply")?;
    ensure(
        still_open.status == CardStatus::Open && still_open.read_at.is_none(),
        "thread reply must not resolve or mark read the card",
    )?;

    let replay_one =
        harness.post_command(&reply_one_command, "reply_to_card", reply_one_content)?;
    let (replay_one_decoded, replay_message_one) = expect_card_replied(
        &replay_one,
        &reply_one_command,
        &card_id,
        "replay first thread reply",
    )?;
    ensure(
        replay_one_decoded == reply_one_decoded && replay_message_one == message_one,
        "reply replay must return the stored message id",
    )?;

    let reply_payload_conflict = harness.post_command(
        &reply_one_command,
        "reply_to_card",
        json!({"cardId": card_id, "body": "different harness reply"}),
    )?;
    expect_error(
        &reply_payload_conflict,
        409,
        ErrorCode::Conflict,
        "commandId already used with a different payload",
        "reply commandId payload conflict",
    )?;

    let reply_two_command = entity(2302);
    let reply_two = harness.post_command(
        &reply_two_command,
        "reply_to_card",
        json!({"cardId": card_id, "body": reply_two_body}),
    )?;
    let (_reply_two_decoded, message_two) = expect_card_replied(
        &reply_two,
        &reply_two_command,
        &card_id,
        "second thread reply",
    )?;
    ensure(
        message_two != message_one,
        "distinct replies must produce distinct message ids",
    )?;

    let (messages, messages_response) = get_messages(harness, &card_id, None)?;
    ensure(
        messages.messages.len() == 2 && !messages.has_more,
        format!(
            "expected 2 thread messages without more, got {} hasMore={}",
            messages.messages.len(),
            messages.has_more
        ),
    )?;
    let bodies: Vec<&str> = messages
        .messages
        .iter()
        .map(|message| message.body.as_str())
        .collect();
    ensure(
        bodies == vec![reply_one_body, reply_two_body],
        format!("thread message order/body mismatch: {bodies:?}"),
    )?;
    ensure(
        messages.messages[0].id == message_one
            && messages.messages[1].id == message_two
            && messages.messages[0].author == CardAuthor::Host
            && messages.messages[1].author == CardAuthor::Host
            && messages.messages[0].card_id == card_id,
        "thread message metadata mismatch",
    )?;
    assert_absent(
        &messages_response.body_text(),
        &card_body_markers(),
        "GET thread messages",
    )?;

    let (page_one, _) = get_messages(harness, &card_id, Some("limit=1"))?;
    ensure(
        page_one.messages.len() == 1 && page_one.messages[0].id == message_one && page_one.has_more,
        "thread pagination page 1 must have one message and hasMore=true",
    )?;
    let after_query = format!("after={message_one}&limit=1");
    let (page_two, _) = get_messages(harness, &card_id, Some(&after_query))?;
    ensure(
        page_two.messages.len() == 1
            && page_two.messages[0].id == message_two
            && !page_two.has_more,
        "thread pagination page 2 must have the second message and hasMore=false",
    )?;

    let read_command = entity(2303);
    let read_content = json!({"cardId": card_id});
    let first_read = harness.post_command(&read_command, "mark_card_read", read_content.clone())?;
    let first_read_decoded =
        expect_card_read(&first_read, &read_command, &card_id, "mark card read")?;
    let replay_read = harness.post_command(&read_command, "mark_card_read", read_content)?;
    let replay_read_decoded = expect_card_read(
        &replay_read,
        &read_command,
        &card_id,
        "replay mark card read",
    )?;
    ensure(
        replay_read_decoded == first_read_decoded,
        "mark_card_read replay must return the stored response",
    )?;

    let (read_card, _) = get_card(harness, &card_id, "GET card after mark read")?;
    ensure(
        read_card.read_at.is_some(),
        "mark_card_read must set readAt",
    )?;
    ensure(
        read_card.status == CardStatus::Open,
        "mark_card_read must not change open status",
    )?;
    let (snapshot, _) = get_snapshot(harness)?;
    let snapshot_card = snapshot
        .cards
        .iter()
        .find(|card| card.id == card_id)
        .ok_or_else(|| "snapshot missing thread card after read".to_string())?;
    ensure(
        snapshot_card.read_at.is_some(),
        "snapshot must reflect readAt after mark_card_read",
    )?;
    Ok(())
}

fn check_commands_hub_name(harness: &mut Harness) -> Result<(), String> {
    let command_id = entity(2401);
    let content = json!({"hubName": HUB_NAME});
    let first = harness.post_command(&command_id, "set_hub_name", content.clone())?;
    let first_decoded = decode_command(&first, &command_id, "set hub name")?;
    match &first_decoded.result {
        CommandResult::HubNameSet(result) => ensure(
            result.hub_name == HUB_NAME,
            format!(
                "set_hub_name result {:?} does not match {HUB_NAME:?}",
                result.hub_name
            ),
        )?,
        other => {
            return Err(format!(
                "set_hub_name expected hub_name_set result, got {other:?}"
            ));
        }
    }

    let replay = harness.post_command(&command_id, "set_hub_name", content)?;
    let replay_decoded = decode_command(&replay, &command_id, "replay set hub name")?;
    ensure(
        replay_decoded == first_decoded,
        "set_hub_name replay must return the stored response",
    )?;

    let info = harness.info()?.clone();
    let meta_response = harness.request("GET", "/api/meta", &host_only_headers(&info), &[])?;
    expect_status(&meta_response, 200, "GET /api/meta after set_hub_name")?;
    let meta: MetaResponse = decode_json(&meta_response, "GET /api/meta after set_hub_name")?;
    ensure(
        meta.hub_name == HUB_NAME,
        format!(
            "meta hubName must update to {HUB_NAME:?}, got {:?}",
            meta.hub_name
        ),
    )?;

    let (snapshot, _) = get_snapshot(harness)?;
    ensure(
        snapshot.hub_name == HUB_NAME,
        format!(
            "snapshot hubName must update to {HUB_NAME:?}, got {:?}",
            snapshot.hub_name
        ),
    )?;
    Ok(())
}

fn expected_payload_keys(event_type: &str) -> Option<&'static [&'static str]> {
    match event_type {
        EVENT_CARD_CREATED | EVENT_CARD_REVISED | EVENT_CARD_WITHDRAWN => {
            Some(&["cardId", "revisionId", "status", "title"])
        }
        EVENT_CARD_ANSWERED => {
            Some(&["actionId", "cardId", "resolutionId", "revisionId", "status"])
        }
        EVENT_CARD_REPLIED => Some(&["cardId", "messageId", "status"]),
        EVENT_CARD_READ => Some(&["cardId", "status"]),
        EVENT_HUB_NAME_SET => Some(&["hubName"]),
        EVENT_PROJECT_CREATED => Some(&["autonomy", "key", "kind", "name"]),
        EVENT_PROJECT_UPDATED => Some(&["autonomy", "key", "name"]),
        // A bound Curved binding additionally carries its two binding fields;
        // the cleared shape carries only `key` (validated in the event loop).
        EVENT_PROJECT_CURVED_BINDING_CHANGED => Some(&["key"]),
        EVENT_TURN_CUTOFF_OPENED => Some(&[
            "cardId",
            "cutoffId",
            "errorStatus",
            "kind",
            "retryable",
            "sessionId",
            "status",
            "stopReason",
        ]),
        _ => None,
    }
}

fn payload_str<'a>(event: &'a Event, key: &str, context: &str) -> Result<&'a str, String> {
    event
        .payload
        .fields
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "{context}: event {} payload {key} is missing or not a string",
                event.event_type
            )
        })
}

fn check_events_compact_and_filters(harness: &mut Harness) -> Result<(), String> {
    let fixtures = harness.fixtures().clone();
    let events = get_events(harness, "")?;
    ensure(!events.is_empty(), "events stream must not be empty")?;

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut previous_seq = 0u64;
    for event in &events {
        let seq = u64::from(event.seq);
        ensure(
            seq > previous_seq,
            format!("event seq must increase monotonically: {seq} after {previous_seq}"),
        )?;
        previous_seq = seq;
        *counts.entry(event.event_type.clone()).or_default() += 1;

        let expected_keys = expected_payload_keys(&event.event_type)
            .ok_or_else(|| format!("unexpected event type {:?}", event.event_type))?;
        let actual_keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
        // A bound Curved binding adds its two optional fields to the base keys.
        let bound_binding_keys = event.event_type == EVENT_PROJECT_CURVED_BINDING_CHANGED
            && actual_keys == ["curvedBaseUrl", "curvedProjectKey", "key"];
        ensure(
            actual_keys == expected_keys || bound_binding_keys,
            format!(
                "event {} payload keys {:?} do not match expected {:?}",
                event.event_type, actual_keys, expected_keys
            ),
        )?;
        if event.event_type == EVENT_HUB_NAME_SET {
            ensure(
                event.payload.fields.get("hubName").and_then(Value::as_str) == Some(HUB_NAME),
                "hub_name_set payload hubName mismatch",
            )?;
        }
        let context = format!("event {} payload", event.event_type);
        match event.event_type.as_str() {
            EVENT_CARD_CREATED => {
                let card_id = payload_str(event, "cardId", &context)?;
                let revision_id = payload_str(event, "revisionId", &context)?;
                let title = payload_str(event, "title", &context)?;
                let status = payload_str(event, "status", &context)?;
                ensure(
                    status == "open",
                    format!("{context}: status must be open, got {status:?}"),
                )?;
                let expected = match card_id {
                    id if id == fixtures.mind_decision_card_id => {
                        Some((fixtures.mind_decision_revision1_id.as_str(), MIND_R1_TITLE))
                    }
                    id if id == fixtures.host_effect_card_id => {
                        Some((fixtures.host_effect_revision_id.as_str(), HOST_EFFECT_TITLE))
                    }
                    id if id == fixtures.host_withdraw_card_id => Some((
                        fixtures.host_withdraw_revision_id.as_str(),
                        HOST_WITHDRAW_TITLE,
                    )),
                    id if id == fixtures.mind_thread_card_id => {
                        Some((fixtures.mind_thread_revision_id.as_str(), MIND_THREAD_TITLE))
                    }
                    _ => None,
                }
                .ok_or_else(|| format!("{context}: unexpected cardId {card_id:?}"))?;
                ensure(
                    (revision_id, title) == expected,
                    format!(
                        "{context}: revision/title ({revision_id:?}, {title:?}) do not match {expected:?}"
                    ),
                )?;
            }
            EVENT_CARD_REVISED => {
                ensure(
                    payload_str(event, "cardId", &context)? == fixtures.mind_decision_card_id
                        && payload_str(event, "revisionId", &context)?
                            == fixtures.mind_decision_revision2_id
                        && payload_str(event, "title", &context)? == MIND_R2_TITLE
                        && payload_str(event, "status", &context)? == "open",
                    format!("{context}: revised payload mismatch"),
                )?;
            }
            EVENT_CARD_ANSWERED => {
                let card_id = payload_str(event, "cardId", &context)?;
                let action_id = payload_str(event, "actionId", &context)?;
                let revision_id = payload_str(event, "revisionId", &context)?;
                let resolution_id = payload_str(event, "resolutionId", &context)?;
                let status = payload_str(event, "status", &context)?;
                ensure(
                    status == "answered" && !resolution_id.is_empty(),
                    format!("{context}: answered status/resolutionId mismatch"),
                )?;
                if card_id == fixtures.mind_decision_card_id {
                    ensure(
                        action_id == MIND_CHOICE_ACTION
                            && revision_id == fixtures.mind_decision_revision2_id,
                        format!("{context}: mind decision answered payload mismatch"),
                    )?;
                } else if card_id == fixtures.host_effect_card_id {
                    ensure(
                        action_id == HOST_EFFECT_ACTION
                            && revision_id == fixtures.host_effect_revision_id,
                        format!("{context}: host effect answered payload mismatch"),
                    )?;
                } else {
                    return Err(format!("{context}: unexpected answered cardId {card_id:?}"));
                }
            }
            EVENT_CARD_WITHDRAWN => {
                ensure(
                    payload_str(event, "cardId", &context)? == fixtures.host_withdraw_card_id
                        && payload_str(event, "revisionId", &context)?
                            == fixtures.host_withdraw_revision_id
                        && payload_str(event, "title", &context)? == HOST_WITHDRAW_TITLE
                        && payload_str(event, "status", &context)? == "withdrawn",
                    format!("{context}: withdrawn payload mismatch"),
                )?;
            }
            EVENT_CARD_REPLIED => {
                ensure(
                    payload_str(event, "cardId", &context)? == fixtures.mind_thread_card_id
                        && !payload_str(event, "messageId", &context)?.is_empty()
                        && payload_str(event, "status", &context)? == "open",
                    format!("{context}: replied payload mismatch"),
                )?;
            }
            EVENT_CARD_READ => {
                ensure(
                    payload_str(event, "cardId", &context)? == fixtures.mind_thread_card_id
                        && payload_str(event, "status", &context)? == "open",
                    format!("{context}: read payload mismatch"),
                )?;
            }
            EVENT_HUB_NAME_SET => {}
            EVENT_PROJECT_CREATED => {
                // Boot seeds the single personal Project exactly once
                // (ADR 0012); its creation facts are fixed.
                ensure(
                    payload_str(event, "key", &context)? == PERSONAL_PROJECT_KEY
                        && payload_str(event, "name", &context)? == "Personal"
                        && payload_str(event, "kind", &context)? == "personal"
                        && payload_str(event, "autonomy", &context)? == "local_merge",
                    format!("{context}: personal project seed payload mismatch"),
                )?;
            }
            EVENT_PROJECT_UPDATED | EVENT_PROJECT_CURVED_BINDING_CHANGED => {}
            EVENT_TURN_CUTOFF_OPENED => {
                ensure(
                    payload_str(event, "cutoffId", &context)? == host_effect_cutoff_id()
                        && payload_str(event, "sessionId", &context)? == host_effect_session_id()
                        && payload_str(event, "cardId", &context)? == fixtures.host_effect_card_id
                        && payload_str(event, "kind", &context)? == "rate_limited"
                        && payload_str(event, "status", &context)? == "open"
                        && payload_str(event, "stopReason", &context)? == "error"
                        && event
                            .payload
                            .fields
                            .get("errorStatus")
                            .and_then(Value::as_u64)
                            == Some(429)
                        && event
                            .payload
                            .fields
                            .get("retryable")
                            .and_then(Value::as_bool)
                            == Some(true),
                    format!("{context}: turn_cutoff_opened payload mismatch"),
                )?;
            }
            other => return Err(format!("unexpected event type {other:?}")),
        }
    }

    let expected_counts: BTreeMap<String, usize> = BTreeMap::from([
        (EVENT_CARD_CREATED.to_string(), 4),
        (EVENT_CARD_REVISED.to_string(), 1),
        (EVENT_CARD_ANSWERED.to_string(), 2),
        (EVENT_CARD_WITHDRAWN.to_string(), 1),
        (EVENT_CARD_REPLIED.to_string(), 2),
        (EVENT_CARD_READ.to_string(), 1),
        (EVENT_HUB_NAME_SET.to_string(), 1),
        (EVENT_PROJECT_CREATED.to_string(), 1),
        (EVENT_TURN_CUTOFF_OPENED.to_string(), 1),
    ]);
    ensure(
        counts == expected_counts,
        format!("event type counts {counts:?} do not match expected {expected_counts:?}"),
    )?;

    let raw_events = serde_json::to_string(&EventsResponse {
        events: events.clone(),
    })
    .map_err(|error| format!("serializing events response: {error}"))?;
    let mut forbidden: Vec<&str> = Vec::new();
    forbidden.extend(card_body_markers());
    forbidden.extend(evidence_markers());
    forbidden.extend(artifact_byte_markers());
    forbidden.push("HARNESS-REPLY-ONE");
    forbidden.push("HARNESS-REPLY-TWO");
    forbidden.push("harness check log HARNESS-LOG-BYTES");
    forbidden.push(fixtures.picture_artifact.id.as_str());
    forbidden.push(fixtures.log_artifact.id.as_str());
    assert_absent(&raw_events, &forbidden, "GET /api/events")?;
    assert_no_body_field(&raw_events, "GET /api/events")?;

    let seqs: Vec<u64> = events.iter().map(|event| u64::from(event.seq)).collect();
    ensure(
        seqs.len() >= 6,
        format!(
            "need at least 6 events for filter checks, got {}",
            seqs.len()
        ),
    )?;

    let after_threshold = seqs[2];
    let after_events = get_events(harness, &format!("afterSeq={after_threshold}"))?;
    let expected_after: Vec<Event> = events
        .iter()
        .filter(|event| u64::from(event.seq) > after_threshold)
        .cloned()
        .collect();
    ensure(
        after_events == expected_after,
        "afterSeq filter must return only events strictly after the cursor",
    )?;

    let before_threshold = seqs[3];
    let before_events = get_events(harness, &format!("beforeSeq={before_threshold}"))?;
    let expected_before: Vec<Event> = events
        .iter()
        .filter(|event| u64::from(event.seq) < before_threshold)
        .cloned()
        .collect();
    ensure(
        before_events == expected_before,
        "beforeSeq filter must return only events strictly before the cursor",
    )?;

    let limited = get_events(harness, "limit=3")?;
    ensure(
        limited == events[..3],
        "limit filter must return the first requested events",
    )?;

    let bounded_query = format!("afterSeq={}&beforeSeq={}&limit=2", seqs[1], seqs[5]);
    let bounded = get_events(harness, &bounded_query)?;
    let expected_bounded: Vec<Event> = events
        .iter()
        .filter(|event| {
            let seq = u64::from(event.seq);
            seq > seqs[1] && seq < seqs[5]
        })
        .take(2)
        .cloned()
        .collect();
    ensure(
        bounded == expected_bounded,
        "combined afterSeq/beforeSeq/limit filter mismatch",
    )?;

    let card_query = format!("cardId={}", fixtures.mind_decision_card_id);
    let card_events = get_events(harness, &card_query)?;
    let expected_card_events: Vec<Event> = events
        .iter()
        .filter(|event| {
            event.refs.card_id.as_deref() == Some(fixtures.mind_decision_card_id.as_str())
        })
        .cloned()
        .collect();
    ensure(
        card_events == expected_card_events,
        "cardId filter mismatch",
    )?;
    let card_types: Vec<&str> = card_events
        .iter()
        .map(|event| event.event_type.as_str())
        .collect();
    ensure(
        card_types == vec![EVENT_CARD_CREATED, EVENT_CARD_REVISED, EVENT_CARD_ANSWERED],
        format!("unexpected mind decision card event types: {card_types:?}"),
    )?;
    Ok(())
}

fn check_activity_visibility(harness: &mut Harness) -> Result<(), String> {
    let events = get_events(harness, "")?;
    let mut visible_types: BTreeSet<String> = BTreeSet::new();
    for event in &events {
        let expected_visible = match event.event_type.as_str() {
            EVENT_CARD_CREATED
            | EVENT_CARD_ANSWERED
            | EVENT_CARD_WITHDRAWN
            | EVENT_TURN_CUTOFF_OPENED => true,
            EVENT_CARD_REVISED
            | EVENT_CARD_REPLIED
            | EVENT_CARD_READ
            | EVENT_HUB_NAME_SET
            | EVENT_PROJECT_CREATED
            | EVENT_PROJECT_UPDATED
            | EVENT_PROJECT_CURVED_BINDING_CHANGED => false,
            other => {
                return Err(format!(
                    "unexpected event type in Activity check: {other:?}"
                ));
            }
        };
        let actual_visible = is_activity_visible_event(&event.event_type);
        ensure(
            actual_visible == expected_visible,
            format!(
                "Activity visibility for {} must be {expected_visible}, got {actual_visible}",
                event.event_type
            ),
        )?;
        if actual_visible {
            visible_types.insert(event.event_type.clone());
        }
    }
    let expected_visible_types: BTreeSet<String> = BTreeSet::from([
        EVENT_CARD_CREATED.to_string(),
        EVENT_CARD_ANSWERED.to_string(),
        EVENT_CARD_WITHDRAWN.to_string(),
        EVENT_TURN_CUTOFF_OPENED.to_string(),
    ]);
    ensure(
        visible_types == expected_visible_types,
        format!(
            "Activity-visible event types {visible_types:?} do not match {expected_visible_types:?}"
        ),
    )?;
    let expected_declared_types: BTreeSet<String> = BTreeSet::from([
        EVENT_CARD_CREATED.to_string(),
        EVENT_CARD_ANSWERED.to_string(),
        EVENT_CARD_WITHDRAWN.to_string(),
        EVENT_TURN_CUTOFF_OPENED.to_string(),
        EVENT_TURN_CUTOFF_RESOLVED.to_string(),
        EVENT_TURN_CUTOFF_DISMISSED.to_string(),
    ]);
    let declared: BTreeSet<String> = ACTIVITY_VISIBLE_EVENT_TYPES
        .iter()
        .map(|event_type| (*event_type).to_string())
        .collect();
    ensure(
        declared == expected_declared_types,
        format!(
            "contract ACTIVITY_VISIBLE_EVENT_TYPES {declared:?} does not match {expected_declared_types:?}"
        ),
    )?;
    let visible_events = events
        .iter()
        .filter(|event| is_activity_visible_event(&event.event_type))
        .count();
    ensure(
        visible_events == 8,
        format!("expected exactly 8 Activity-visible events, got {visible_events}"),
    )?;
    Ok(())
}

fn check_reference_host_page(_harness: &mut Harness) -> Result<(), String> {
    let mut host =
        ReferenceHost::start().map_err(|error| format!("start reference host: {error}"))?;
    let port = host.port();
    let url = host.url();
    ensure(
        url == format!("http://127.0.0.1:{port}/"),
        format!("reference host url mismatch: {url:?}"),
    )?;

    let response = http::request(
        port,
        "GET",
        "/",
        &[("Host".to_string(), format!("127.0.0.1:{port}"))],
        &[],
    )
    .map_err(|error| format!("GET reference host page: {error}"))?;
    expect_status(&response, 200, "GET reference host page")?;
    let content_type = response
        .header("content-type")
        .ok_or_else(|| "reference host missing content-type".to_string())?;
    ensure(
        content_type.starts_with("text/html"),
        format!("reference host content-type must be HTML, got {content_type:?}"),
    )?;
    ensure(
        response.header("x-content-type-options") == Some("nosniff"),
        "reference host must send nosniff",
    )?;
    ensure(
        response.header("cache-control") == Some("no-store"),
        "reference host must send no-store",
    )?;

    let parent_csp = parent_app_csp();
    ensure(
        response.header("content-security-policy") == Some(parent_csp.as_str()),
        format!(
            "reference host CSP header mismatch: {:?}",
            response.header("content-security-policy")
        ),
    )?;
    let html = response.body_text();
    ensure(
        html.contains(&format!("content=\"{parent_csp}\"")),
        "reference host meta CSP must equal parent_app_csp()",
    )?;
    ensure(
        parent_csp.contains("frame-src http://127.0.0.1:*"),
        "parent CSP must admit loopback Card frame sources",
    )?;

    let bridge_hash = csp_sha256_source(FRAME_BRIDGE_SHA256)
        .map_err(|error| format!("resolving pinned bridge hash: {error}"))?;
    ensure(
        parent_csp.contains(&bridge_hash) && html.contains(&bridge_hash),
        "reference host CSP must pin the shared bridge sha256",
    )?;
    ensure(
        html.contains("<script data-tessik-bridge=\"true\">") && html.contains(FRAME_BRIDGE_SCRIPT),
        "reference host must inline the shared bridge runtime verbatim",
    )?;

    let sandboxes = sandbox_values(&html);
    ensure(
        !sandboxes.is_empty(),
        "reference host must render at least one sandboxed iframe",
    )?;
    ensure(
        html.contains("<iframe "),
        "reference host must render a sandboxed iframe element",
    )?;
    ensure(
        sandboxes.iter().all(|value| value == FRAME_SANDBOX),
        format!(
            "every reference host iframe sandbox must be exactly {FRAME_SANDBOX:?}, got {sandboxes:?}"
        ),
    )?;
    let lower_html = html.to_ascii_lowercase();
    ensure(
        !lower_html.contains("allow-same-origin"),
        "reference host must never allow same-origin frames",
    )?;
    for marker in SHELL_OR_NATIVE_MARKERS {
        ensure(
            !lower_html.contains(*marker),
            format!("reference host page contains forbidden shell/Tauri marker {marker:?}"),
        )?;
    }

    host.shutdown();
    let after_shutdown = http::request(
        port,
        "GET",
        "/",
        &[("Host".to_string(), format!("127.0.0.1:{port}"))],
        &[],
    );
    ensure(
        after_shutdown.is_err(),
        "reference host listener must stop after shutdown",
    )?;
    Ok(())
}

fn check_teardown_hub(harness: &mut Harness) -> Result<(), String> {
    let Some(hub) = harness.hub_mut() else {
        return Err("hub process is not present for shutdown check".to_string());
    };
    let hub_json_path = hub.hub_json_path();
    let shutdown = hub.shutdown().map_err(|error| error.to_string())?;
    ensure(
        shutdown.exited,
        "hub process did not exit after shutdown signal",
    )?;
    #[cfg(unix)]
    ensure(
        shutdown.clean_exit(),
        format!(
            "hub graceful SIGTERM shutdown must exit 0 (exitCode={:?}, forced={}, stdout={:?}, stderr={:?})",
            shutdown.exit_code, shutdown.forced, shutdown.stdout, shutdown.stderr
        ),
    )?;
    #[cfg(not(unix))]
    let _ = (&shutdown.stdout, &shutdown.stderr);
    ensure(
        shutdown.hub_json_removed && !hub_json_path.exists(),
        format!(
            "hub.json must be removed on shutdown: {}",
            hub_json_path.display()
        ),
    )?;
    Ok(())
}

fn check_post_shutdown_effect_resolution(harness: &mut Harness) -> Result<(), String> {
    let fixtures = harness.fixtures().clone();
    let home = harness.sandbox().home().to_path_buf();
    let store = Store::open(&home.join("hub.db"))
        .map_err(|error| format!("reopening hub store after shutdown: {error}"))?;
    let result = verify_post_shutdown_store(&store, &fixtures);
    let close = store
        .close_clean()
        .map_err(|error| format!("closing reopened store: {error}"));
    result?;
    close?;
    Ok(())
}

fn verify_post_shutdown_store(store: &Store, fixtures: &HarnessFixtures) -> Result<(), String> {
    let cutoff_id = host_effect_cutoff_id();
    let session_id = host_effect_session_id();
    let effect_resolution = store
        .card_resolution(&fixtures.host_effect_card_id)
        .map_err(|error| format!("reading effect card resolution: {error}"))?
        .ok_or_else(|| "host effect card resolution was not recorded".to_string())?;
    ensure(
        effect_resolution.card_id == fixtures.host_effect_card_id,
        "effect resolution cardId mismatch",
    )?;
    ensure(
        effect_resolution.revision_id == fixtures.host_effect_revision_id,
        "effect resolution revisionId mismatch",
    )?;
    ensure(
        effect_resolution.action_id == HOST_EFFECT_ACTION,
        "effect resolution actionId mismatch",
    )?;
    ensure(
        effect_resolution.result
            == CardResolutionResult::EffectFailed(CardEffectFailure {
                effect: CardEffect::RetryTurn(CardEffectRetryTurn {
                    cutoff_id: cutoff_id.clone(),
                }),
                message: "host effect handler unavailable".to_string(),
            }),
        format!(
            "effect resolution result mismatch: {:?}",
            effect_resolution.result
        ),
    )?;
    ensure(
        store
            .wakes_for_card(&fixtures.host_effect_card_id)
            .map_err(|error| format!("reading host card wakes: {error}"))?
            .is_empty(),
        "host effect card resolution must not queue a wake",
    )?;

    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .map_err(|error| format!("reading open host effect cutoff: {error}"))?
        .ok_or_else(|| "host effect cutoff row missing after answer".to_string())?;
    ensure(
        cutoff.status == TurnCutoffStatus::Open && cutoff.resolved_at.is_none(),
        format!(
            "host effect cutoff must remain open without resolved_at, got status={:?} resolved_at={:?}",
            cutoff.status, cutoff.resolved_at
        ),
    )?;
    ensure(
        cutoff.card_id.as_deref() == Some(fixtures.host_effect_card_id.as_str())
            && cutoff.session_id == session_id,
        "host effect cutoff card/session scope mismatch",
    )?;
    let effect_events = store
        .events(&EventsQuery {
            card_id: Some(fixtures.host_effect_card_id.clone()),
            limit: 100,
            ..Default::default()
        })
        .map_err(|error| format!("reading host effect card events: {error}"))?;
    let resolved_events: Vec<_> = effect_events
        .iter()
        .filter(|event| event.event_type == EVENT_TURN_CUTOFF_RESOLVED)
        .collect();
    ensure(
        resolved_events.is_empty(),
        format!(
            "failed effect must not emit turn_cutoff_resolved, got {}",
            resolved_events.len()
        ),
    )?;

    let mind_resolution = store
        .card_resolution(&fixtures.mind_decision_card_id)
        .map_err(|error| format!("reading mind card resolution: {error}"))?
        .ok_or_else(|| "mind decision card resolution was not recorded".to_string())?;
    ensure(
        mind_resolution.result == CardResolutionResult::ReplyChoice,
        format!(
            "mind decision resolution must be ReplyChoice, got {:?}",
            mind_resolution.result
        ),
    )?;
    ensure(
        mind_resolution.action_id == MIND_CHOICE_ACTION,
        "mind decision resolution actionId mismatch",
    )?;
    ensure(
        mind_resolution.answers
            == vec![CardAnswer {
                name: MIND_ANSWER_NAME.to_string(),
                value: MIND_ANSWER_VALUE.to_string(),
            }],
        "mind decision resolution answers mismatch",
    )?;

    let attempted_revision = entity(1199);
    let revise_error = match store.revise_card(
        &CardAuthorScope::Host,
        &fixtures.host_effect_card_id,
        &attempted_revision,
        &CardRevisionChange {
            title: Some("Attempted revision after freeze".to_string()),
            body: None,
            actions: None,
            evidence: None,
        },
        1_700_000_100_000,
    ) {
        Ok(_) => {
            return Err(
                "answered card must refuse revisions, but revise_card succeeded".to_string(),
            );
        }
        Err(error) => error,
    };
    ensure(
        matches!(revise_error, StoreError::CardNotOpen),
        format!("answered card revise must fail CardNotOpen, got {revise_error:?}"),
    )?;
    ensure(
        store
            .card_revision(&fixtures.host_effect_card_id, &attempted_revision)
            .map_err(|error| format!("reading attempted revision: {error}"))?
            .is_none(),
        "refused revision must not be appended",
    )?;
    let effect_card = store
        .card_by_id(&fixtures.host_effect_card_id)
        .map_err(|error| format!("reading answered card from store: {error}"))?
        .ok_or_else(|| "answered card missing from store".to_string())?;
    ensure(
        effect_card.status == CardStatus::Answered
            && effect_card.current_revision_id == fixtures.host_effect_revision_id,
        "answered card must remain frozen at its current revision",
    )?;

    let withdraw_error = match store.revise_card(
        &CardAuthorScope::Host,
        &fixtures.host_withdraw_card_id,
        &entity(1299),
        &CardRevisionChange {
            title: Some("Attempted revision after withdraw".to_string()),
            body: None,
            actions: None,
            evidence: None,
        },
        1_700_000_101_000,
    ) {
        Ok(_) => {
            return Err(
                "withdrawn card must refuse revisions, but revise_card succeeded".to_string(),
            );
        }
        Err(error) => error,
    };
    ensure(
        matches!(withdraw_error, StoreError::CardNotOpen),
        format!("withdrawn card revise must fail CardNotOpen, got {withdraw_error:?}"),
    )?;
    Ok(())
}

fn check_teardown_home_removed(harness: &mut Harness) -> Result<(), String> {
    let root = harness.sandbox().root().to_path_buf();
    let home = harness.sandbox().home().to_path_buf();
    harness
        .sandbox_mut()
        .cleanup()
        .map_err(|error| error.to_string())?;
    ensure(
        !root.exists() && !home.exists(),
        format!(
            "harness temporary home must be removed cleanly: root={} home={}",
            root.display(),
            home.display()
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_renders_structured_pass_and_fail_lines() {
        let mut report = CheckReport::new();
        report.pass("http.meta-auth");
        report.fail("http.artifact-delivery", "expected 206, got 200");
        assert_eq!(report.passed_count(), 1);
        assert_eq!(report.failed_count(), 1);
        assert!(!report.is_success());
        assert_eq!(
            report.render(),
            "PASS http.meta-auth\nFAIL http.artifact-delivery: expected 206, got 200\n"
        );
    }

    #[test]
    fn report_with_only_passes_is_success_and_newline_terminated() {
        let mut report = CheckReport::new();
        report.pass("one");
        report.pass("two");
        assert!(report.is_success());
        assert_eq!(report.failed_count(), 0);
        assert_eq!(report.render(), "PASS one\nPASS two\n");
    }

    #[test]
    fn record_maps_results_and_sanitizes_failure_details_to_one_line() {
        let mut report = CheckReport::new();
        report.record("ok", Ok(()));
        report.record("broken", Err("line one\nline two\tstill".to_string()));
        assert_eq!(
            report.render(),
            "PASS ok\nFAIL broken: line one line two still\n"
        );
        assert!(!report.is_success());
        assert_eq!(report.outcomes().len(), 2);
        assert!(!report.outcomes()[1].passed);
    }

    #[test]
    fn empty_failure_detail_renders_explicit_failed_marker() {
        let mut report = CheckReport::new();
        report.fail("setup.fixtures", "   \n  ");
        assert_eq!(report.render(), "FAIL setup.fixtures: failed\n");
    }

    #[test]
    fn report_redacts_loopback_path_tokens_in_failure_details() {
        let token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
        let mut report = CheckReport::new();
        report.fail(
            "containment.browser-corpus",
            format!("scenario failed at http://127.0.0.1:41001/{token}/frame.js"),
        );
        let rendered = report.render();
        assert!(!rendered.contains(token), "{rendered}");
        assert!(
            rendered.contains("http://127.0.0.1:41001/[redacted]/[redacted]"),
            "{rendered}"
        );
    }

    #[test]
    fn expected_payload_keys_cover_every_supported_event_type() {
        assert_eq!(
            expected_payload_keys(EVENT_CARD_CREATED),
            Some(&["cardId", "revisionId", "status", "title"][..])
        );
        assert_eq!(
            expected_payload_keys(EVENT_CARD_ANSWERED),
            Some(&["actionId", "cardId", "resolutionId", "revisionId", "status"][..])
        );
        assert_eq!(
            expected_payload_keys(EVENT_CARD_REPLIED),
            Some(&["cardId", "messageId", "status"][..])
        );
        assert_eq!(
            expected_payload_keys(EVENT_CARD_READ),
            Some(&["cardId", "status"][..])
        );
        assert_eq!(
            expected_payload_keys(EVENT_HUB_NAME_SET),
            Some(&["hubName"][..])
        );
        assert_eq!(
            expected_payload_keys(EVENT_PROJECT_CREATED),
            Some(&["autonomy", "key", "kind", "name"][..])
        );
        assert_eq!(
            expected_payload_keys(EVENT_PROJECT_UPDATED),
            Some(&["autonomy", "key", "name"][..])
        );
        assert_eq!(
            expected_payload_keys(EVENT_PROJECT_CURVED_BINDING_CHANGED),
            Some(&["key"][..])
        );
        assert_eq!(expected_payload_keys("unknown_event"), None);
    }

    #[test]
    fn baseline_check_names_are_unique_and_cover_containment() {
        let checks = baseline_checks();
        let mut seen = BTreeSet::new();
        for check in &checks {
            assert!(
                seen.insert(check.name.clone()),
                "duplicate harness check name {}",
                check.name
            );
        }
        for name in CONTAINMENT_CHECK_NAMES
            .iter()
            .chain(LOOPBACK_CHECK_NAMES.iter())
        {
            assert!(
                seen.contains(*name),
                "baseline checks missing containment check {name}"
            );
        }
    }

    #[test]
    fn sandbox_parser_extracts_every_sandbox_attribute_value() {
        let html = r#"<iframe sandbox="allow-scripts"></iframe><iframe sandbox="allow-scripts allow-forms"></iframe>"#;
        assert_eq!(
            sandbox_values(html),
            vec![
                "allow-scripts".to_string(),
                "allow-scripts allow-forms".to_string()
            ]
        );
        assert!(sandbox_values("<iframe></iframe>").is_empty());
    }
}
