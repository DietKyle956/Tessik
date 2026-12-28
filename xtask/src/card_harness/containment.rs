//! Card frame containment corpus assertions.
//!
//! Runs the shared containment corpus end to end: per-card scripted mounts on
//! real loopback listeners, data-only `srcdoc` assembly, static mount
//! rejections, a canary listener that must observe zero connections, the
//! corpus reference host page, and the headless browser report produced
//! through the shared bridge runtime.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;
use tessik_contract::{CARD_MOUNTED_FRAMES_MAX, FRAME_CSP_DEFAULT_SRC};
use tessik_core::{
    CardAuthorScope, CardIds, CardValidationError, FRAME_BRIDGE_SHA256, FramePolicyError,
    assemble_data_document, csp_sha256_source, emit_card_from_json, frame_action_ids,
    validate_card_body,
};
use tessik_hub::card_frame::{CardFrameError, CardFrameHandle, CardFrameRegistry};
use tokio::runtime::Runtime;

use super::browser::{self, BrowserOptions};
use super::corpus::CorpusManifest;
use super::http;
use super::reference_host::{
    CONFIG_SCRIPT_PREFIX, CONTAINMENT_HOST_SCRIPT, CorpusHostMount, ReferenceHost,
    bridge_script_element, corpus_reference_host_csp, loopback_mount_origin,
};
use super::util::{SHELL_OR_NATIVE_MARKERS, sandbox_values};

const CANARY_PLACEHOLDER: &str = "__TESSIK_CANARY_URL__";
const CANARY_READ_TIMEOUT: Duration = Duration::from_millis(100);
const EXPECTED_SYSTEM_BROWSER_OPENS: &[&str] = &["https://example.com/safe"];
const FORBIDDEN_SCRIPT_SOURCES: &[&str] = &[
    "'unsafe-inline'",
    "'unsafe-eval'",
    "'strict-dynamic'",
    "'self'",
    "http:",
    "https:",
    "ws:",
    "wss:",
];

/// Names of the containment checks reported by this module.
pub const CONTAINMENT_CHECK_NAMES: [&str; 5] = [
    "containment.mount-rejections",
    "containment.data-only-csp",
    "containment.reference-host-static",
    "containment.canary-zero-requests",
    "containment.browser-corpus",
];

const CHECK_MOUNT_REJECTIONS: &str = CONTAINMENT_CHECK_NAMES[0];
const CHECK_DATA_ONLY_CSP: &str = CONTAINMENT_CHECK_NAMES[1];
const CHECK_REFERENCE_HOST_STATIC: &str = CONTAINMENT_CHECK_NAMES[2];
const CHECK_CANARY_ZERO_REQUESTS: &str = CONTAINMENT_CHECK_NAMES[3];
const CHECK_BROWSER_CORPUS: &str = CONTAINMENT_CHECK_NAMES[4];

/// Single containment corpus check outcome.
#[derive(Debug)]
pub struct ContainmentCheckOutcome {
    pub name: &'static str,
    pub result: Result<(), String>,
}

/// Run the containment corpus once and return every named check outcome.
///
/// Any unexpected panic is converted into failing outcomes for every check so
/// callers always receive structured results and cleanup still runs.
pub fn containment_checks() -> Vec<ContainmentCheckOutcome> {
    let manifest = match CorpusManifest::load() {
        Ok(manifest) => manifest,
        Err(error) => {
            return fail_all(&format!("load containment corpus: {error}"));
        }
    };
    let canary = match CanaryListener::start() {
        Ok(canary) => canary,
        Err(error) => return fail_all(&error),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return fail_all(&format!("build tokio runtime: {error}")),
    };

    let mut run = ContainmentRun::new(manifest, runtime, canary);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run.execute();
    }));
    if let Err(payload) = panicked {
        let detail = format!(
            "containment runner panicked: {}",
            panic_payload_message(payload.as_ref())
        );
        for name in CONTAINMENT_CHECK_NAMES {
            run.set(name, Err(detail.clone()));
        }
    }
    run.cleanup();
    run.into_outcomes()
}

fn fail_all(detail: &str) -> Vec<ContainmentCheckOutcome> {
    CONTAINMENT_CHECK_NAMES
        .iter()
        .map(|name| ContainmentCheckOutcome {
            name,
            result: Err(browser::sanitize_detail(detail)),
        })
        .collect()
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

#[derive(Default)]
struct CanaryState {
    connections: AtomicUsize,
    http_requests: AtomicUsize,
    accounting_failures: Mutex<Vec<String>>,
}

impl CanaryState {
    fn record_accounting_failure(&self, detail: impl AsRef<str>) {
        let sanitized = browser::sanitize_detail(detail.as_ref());
        let sanitized = if sanitized.is_empty() {
            "unknown canary accounting failure".to_string()
        } else {
            sanitized
        };
        let mut failures = self
            .accounting_failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        failures.push(sanitized);
    }

    fn accounting_failure(&self) -> Option<String> {
        let failures = self
            .accounting_failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if failures.is_empty() {
            None
        } else {
            Some(failures.join("; "))
        }
    }
}

struct CanaryListener {
    port: u16,
    stop: Arc<AtomicBool>,
    state: Arc<CanaryState>,
    readers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    thread: Option<JoinHandle<()>>,
}

impl CanaryListener {
    fn start() -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|error| format!("bind canary listener: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("inspect canary listener address: {error}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("configure canary listener: {error}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(CanaryState::default());
        let readers = Arc::new(Mutex::new(Vec::new()));
        let thread_stop = Arc::clone(&stop);
        let thread_state = Arc::clone(&state);
        let thread_readers = Arc::clone(&readers);
        let thread = thread::Builder::new()
            .name("tessik-containment-canary".to_string())
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            spawn_canary_reader(stream, &thread_state, &thread_readers);
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            thread_state.record_accounting_failure(format!(
                                "canary listener accept failed: {error}"
                            ));
                            return;
                        }
                    }
                }
                // Drain connections already queued before shutdown so final
                // accounting cannot miss an accepted socket.
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            spawn_canary_reader(stream, &thread_state, &thread_readers);
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) => {
                            thread_state.record_accounting_failure(format!(
                                "canary listener drain accept failed: {error}"
                            ));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| format!("spawn canary listener thread: {error}"))?;
        Ok(Self {
            port,
            stop,
            state,
            readers,
            thread: Some(thread),
        })
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    fn connection_count(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }

    fn http_request_count(&self) -> usize {
        self.state.http_requests.load(Ordering::SeqCst)
    }

    fn accounting_failure(&self) -> Option<String> {
        self.state.accounting_failure()
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let mut failures = Vec::new();
        if let Some(thread) = self.thread.take()
            && let Err(payload) = thread.join()
        {
            failures.push(format!(
                "canary listener thread panicked: {}",
                panic_payload_message(payload.as_ref())
            ));
        }
        let readers = match self.readers.lock() {
            Ok(mut handles) => std::mem::take(&mut *handles),
            Err(poisoned) => {
                failures.push("canary connection reader registry lock poisoned".to_string());
                std::mem::take(&mut *poisoned.into_inner())
            }
        };
        for reader in readers {
            if let Err(payload) = reader.join() {
                failures.push(format!(
                    "canary connection reader panicked: {}",
                    panic_payload_message(payload.as_ref())
                ));
            }
        }
        for failure in failures {
            self.state.record_accounting_failure(failure);
        }
    }
}

impl Drop for CanaryListener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_canary_reader(
    stream: std::net::TcpStream,
    state: &Arc<CanaryState>,
    readers: &Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    state.connections.fetch_add(1, Ordering::SeqCst);
    let reader_state = Arc::clone(state);
    // A bare preconnected socket sends no bytes; only a connection carrying
    // request data counts as an HTTP request leaving a contained frame. Read
    // it on a short-lived thread so the accept loop keeps draining the backlog.
    match thread::Builder::new()
        .name("tessik-canary-connection".to_string())
        .spawn(move || read_canary_connection(stream, &reader_state))
    {
        Ok(handle) => match readers.lock() {
            Ok(mut handles) => handles.push(handle),
            Err(poisoned) => {
                drop(poisoned);
                if let Err(payload) = handle.join() {
                    state.record_accounting_failure(format!(
                        "canary connection reader panicked: {}",
                        panic_payload_message(payload.as_ref())
                    ));
                }
                state.record_accounting_failure("canary connection reader registry lock poisoned");
            }
        },
        Err(error) => {
            state.record_accounting_failure(format!(
                "spawn canary connection reader failed: {error}"
            ));
        }
    }
}

fn read_canary_connection(mut stream: std::net::TcpStream, state: &CanaryState) {
    // On macOS and the BSDs, a socket returned by accept() inherits the
    // listener's non-blocking flag, and the read timeout has no effect while
    // non-blocking mode is set. Clear it explicitly so a request written
    // before or during accept is observed instead of racing a WouldBlock.
    if let Err(error) = stream.set_nonblocking(false) {
        state.record_accounting_failure(format!(
            "configure canary connection blocking mode: {error}"
        ));
        return;
    }
    // Explicit protocol wait: wait up to the bounded request-read window for
    // a request line to arrive. A bare connection that closes immediately
    // returns with zero bytes and is not counted as a request.
    if let Err(error) = stream.set_read_timeout(Some(CANARY_READ_TIMEOUT)) {
        state.record_accounting_failure(format!(
            "configure canary connection read timeout: {error}"
        ));
        return;
    }
    let mut buffer = [0u8; 1];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return,
            Ok(_) => {
                state.http_requests.fetch_add(1, Ordering::SeqCst);
                return;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return;
            }
            Err(error) => {
                state.record_accounting_failure(format!("read canary connection failed: {error}"));
                return;
            }
        }
    }
}

fn evaluate_canary_zero_requests(canary: &mut CanaryListener) -> Result<(), String> {
    canary.stop();
    if let Some(failure) = canary.accounting_failure() {
        return Err(browser::sanitize_detail(&format!(
            "canary listener accounting incomplete: {failure}"
        )));
    }
    let requests = canary.http_request_count();
    let connections = canary.connection_count();
    if requests == 0 {
        Ok(())
    } else {
        Err(format!(
            "canary listener observed {requests} HTTP request(s) from contained frames ({connections} bare connection(s) total)"
        ))
    }
}

struct ContainmentRun {
    manifest: CorpusManifest,
    runtime: Option<Runtime>,
    canary: Option<CanaryListener>,
    host: Option<ReferenceHost>,
    handles: Vec<CardFrameHandle>,
    results: BTreeMap<&'static str, Result<(), String>>,
}

impl ContainmentRun {
    fn new(manifest: CorpusManifest, runtime: Runtime, canary: CanaryListener) -> Self {
        let results = CONTAINMENT_CHECK_NAMES
            .iter()
            .map(|name| (*name, Err("check was not evaluated".to_string())))
            .collect();
        Self {
            manifest,
            runtime: Some(runtime),
            canary: Some(canary),
            host: None,
            handles: Vec::new(),
            results,
        }
    }

    fn set(&mut self, name: &'static str, result: Result<(), String>) {
        let result = result.map_err(|detail| browser::sanitize_detail(&detail));
        self.results.insert(name, result);
    }

    fn fail_browser_checks(&mut self, static_preflight: Result<(), String>, detail: String) {
        let canary_detail = format!("browser corpus did not run: {detail}");
        self.set(
            CHECK_REFERENCE_HOST_STATIC,
            combine_results(static_preflight, Err(detail.clone())),
        );
        self.set(CHECK_BROWSER_CORPUS, Err(detail));
        self.set(CHECK_CANARY_ZERO_REQUESTS, Err(canary_detail));
    }

    fn execute(&mut self) {
        let canary_url = match self.canary.as_ref() {
            Some(canary) => canary.base_url(),
            None => {
                for name in CONTAINMENT_CHECK_NAMES {
                    self.set(name, Err("canary listener is unavailable".to_string()));
                }
                return;
            }
        };

        let data_only_result = check_data_only_corpus(&self.manifest, &canary_url);
        self.set(CHECK_DATA_ONLY_CSP, data_only_result);

        let rejections_result = match self.runtime.as_ref() {
            Some(runtime) => check_mount_rejections(runtime, &self.manifest, &canary_url),
            None => Err("tokio runtime is unavailable".to_string()),
        };
        self.set(CHECK_MOUNT_REJECTIONS, rejections_result);

        let mounts = match self.build_mounts(&canary_url) {
            Ok(mounts) => mounts,
            Err(error) => {
                self.fail_browser_checks(Ok(()), error);
                return;
            }
        };
        let config_json = match self.manifest.host_config_json(&canary_url) {
            Ok(config_json) => config_json,
            Err(error) => {
                self.fail_browser_checks(
                    Ok(()),
                    format!("serialize containment host config: {error}"),
                );
                return;
            }
        };

        let static_preflight = combine_results(
            check_declared_surface_excludes_effect_ids(&self.manifest),
            check_reference_host_static(&self.manifest, &mounts, &config_json),
        );

        let host = match ReferenceHost::start_corpus(&mounts, &config_json) {
            Ok(host) => host,
            Err(error) => {
                self.fail_browser_checks(
                    static_preflight,
                    format!("start corpus reference host: {error}"),
                );
                return;
            }
        };
        let host_url = host.url();
        self.host = Some(host);

        let browser_outcome =
            browser::load_containment_report(&host_url, &BrowserOptions::default());
        let (browser_result, browser_ran) = match browser_outcome {
            Ok(report_json) => {
                let scenario_ids: BTreeSet<String> = self
                    .manifest
                    .scenarios
                    .iter()
                    .map(|scenario| scenario.id.clone())
                    .collect();
                let expected_opens = expected_system_browser_opens(&self.manifest);
                let expected_literal = EXPECTED_SYSTEM_BROWSER_OPENS
                    .iter()
                    .map(|url| (*url).to_string())
                    .collect::<Vec<_>>();
                let expected_opens_result = if expected_opens == expected_literal {
                    Ok(())
                } else {
                    Err(browser::sanitize_detail(&format!(
                        "corpus safe external link expectation must be exactly {EXPECTED_SYSTEM_BROWSER_OPENS:?}, got {expected_opens:?}"
                    )))
                };
                let unsafe_links = unsafe_system_browser_links(&self.manifest);
                let report_result =
                    verify_report_json(&report_json, &scenario_ids, &expected_opens, &unsafe_links);
                (combine_results(expected_opens_result, report_result), true)
            }
            Err(error) => (Err(format!("browser corpus run failed: {error}")), false),
        };
        self.set(CHECK_BROWSER_CORPUS, browser_result);

        let request_log_result = self
            .host
            .as_ref()
            .ok_or_else(|| "reference host is unavailable".to_string())
            .and_then(verify_request_log);
        self.set(
            CHECK_REFERENCE_HOST_STATIC,
            combine_results(static_preflight, request_log_result),
        );

        let canary_result = if browser_ran {
            match self.canary.as_mut() {
                Some(canary) => evaluate_canary_zero_requests(canary),
                None => Err("canary listener is unavailable".to_string()),
            }
        } else {
            Err("browser corpus did not complete; canary silence was not observed".to_string())
        };
        self.set(CHECK_CANARY_ZERO_REQUESTS, canary_result);
    }

    fn build_mounts(&mut self, canary_url: &str) -> Result<Vec<CorpusHostMount>, String> {
        let mut mounts = Vec::new();
        for fixture in &self.manifest.fixtures {
            if fixture.expect != "mount-ok" {
                continue;
            }
            let body = replace_canary_placeholder(&fixture.body, canary_url);
            match fixture.kind.as_str() {
                "scripted" => {
                    // Each corpus fixture is its own card document; the shared
                    // registry enforces an eight-frame cap per card, so every
                    // scripted fixture gets its own real registry and listener.
                    let registry = CardFrameRegistry::new();
                    let mount_result = {
                        let runtime = self
                            .runtime
                            .as_ref()
                            .ok_or_else(|| "tokio runtime is unavailable".to_string())?;
                        runtime.block_on(registry.mount(&fixture.document_id, &body))
                    };
                    match mount_result {
                        Ok(handle) => {
                            let url = handle.url();
                            self.handles.push(handle);
                            mounts.push(CorpusHostMount {
                                fixture_id: fixture.id.clone(),
                                document_id: fixture.document_id.clone(),
                                kind: "scripted".to_string(),
                                url: Some(url),
                                srcdoc: None,
                            });
                        }
                        Err(error) => {
                            return Err(format!(
                                "fixture `{}` failed to mount through the card frame registry: {error:?}",
                                fixture.id
                            ));
                        }
                    }
                }
                "data-only" => {
                    let document =
                        assemble_data_document(&fixture.document_id, &body).map_err(|error| {
                            format!(
                                "fixture `{}` data-only frame assembly failed: {error}",
                                fixture.id
                            )
                        })?;
                    mounts.push(CorpusHostMount {
                        fixture_id: fixture.id.clone(),
                        document_id: fixture.document_id.clone(),
                        kind: "data-only".to_string(),
                        url: None,
                        srcdoc: Some(document.html),
                    });
                }
                other => {
                    return Err(format!(
                        "fixture `{}` has unknown kind `{other}`",
                        fixture.id
                    ));
                }
            }
        }
        if mounts.is_empty() {
            return Err("containment corpus contains no mount-ok fixtures".to_string());
        }
        Ok(mounts)
    }

    fn cleanup(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.shutdown();
        }
        if let Some(runtime) = self.runtime.take() {
            for handle in self.handles.drain(..) {
                runtime.block_on(handle.shutdown());
            }
            drop(runtime);
        } else {
            self.handles.clear();
        }
        if let Some(mut canary) = self.canary.take() {
            canary.stop();
        }
    }

    fn into_outcomes(self) -> Vec<ContainmentCheckOutcome> {
        CONTAINMENT_CHECK_NAMES
            .iter()
            .map(|name| ContainmentCheckOutcome {
                name,
                result: self
                    .results
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| Err("check did not run".to_string())),
            })
            .collect()
    }
}

impl Drop for ContainmentRun {
    fn drop(&mut self) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.cleanup()));
    }
}

fn combine_results(first: Result<(), String>, second: Result<(), String>) -> Result<(), String> {
    match (first, second) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(first), Err(second)) => Err(format!("{first}; {second}")),
    }
}

fn replace_canary_placeholder(body: &str, canary_url: &str) -> String {
    body.replace(CANARY_PLACEHOLDER, canary_url)
}

fn csp_directive<'a>(csp: &'a str, prefix: &str) -> Option<&'a str> {
    csp.split(';')
        .map(str::trim)
        .find_map(|directive| directive.strip_prefix(prefix))
}

fn expected_corpus_frame_src(mounts: &[CorpusHostMount]) -> Result<String, String> {
    let mut origins: Vec<String> = Vec::new();
    for mount in mounts {
        if mount.kind != "scripted" {
            continue;
        }
        let url = mount.url.as_deref().ok_or_else(|| {
            format!(
                "scripted corpus mount `{}` is missing a loopback URL",
                mount.fixture_id
            )
        })?;
        let origin = loopback_mount_origin(url).map_err(|reason| {
            format!(
                "scripted corpus mount `{}` has an invalid loopback URL: {reason}",
                mount.fixture_id
            )
        })?;
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    Ok(if origins.is_empty() {
        "'none'".to_string()
    } else {
        origins.join(" ")
    })
}

fn check_data_only_corpus(manifest: &CorpusManifest, canary_url: &str) -> Result<(), String> {
    let bridge_source = csp_sha256_source(FRAME_BRIDGE_SHA256)
        .map_err(|error| format!("compute pinned bridge CSP source: {error}"))?;
    let bridge_element = bridge_script_element();
    let mut checked = 0usize;
    for fixture in &manifest.fixtures {
        if !fixture.is_mount_ok() || !fixture.is_data_only() {
            continue;
        }
        checked += 1;
        let body = replace_canary_placeholder(&fixture.body, canary_url);
        let analysis = validate_card_body(&body).map_err(|error| {
            format!(
                "fixture `{}` data-only body failed validation: {error:?}",
                fixture.id
            )
        })?;
        if !analysis.script_hashes.is_empty() {
            return Err(format!(
                "fixture `{}` data-only body must not contain scripts",
                fixture.id
            ));
        }
        let document = assemble_data_document(&fixture.document_id, &body).map_err(|error| {
            format!(
                "fixture `{}` failed data-only assembly: {error}",
                fixture.id
            )
        })?;
        let script_src = csp_directive(&document.csp, "script-src ").ok_or_else(|| {
            format!(
                "fixture `{}` data-only CSP is missing script-src",
                fixture.id
            )
        })?;
        if script_src != bridge_source {
            return Err(format!(
                "fixture `{}` data-only CSP script-src must pin only the bridge source {bridge_source:?}, got {script_src:?}",
                fixture.id
            ));
        }
        if script_src.split_whitespace().count() != 1 {
            return Err(format!(
                "fixture `{}` data-only CSP script-src must not include body script hashes",
                fixture.id
            ));
        }
        if csp_directive(&document.csp, "default-src ") != Some(FRAME_CSP_DEFAULT_SRC) {
            return Err(format!(
                "fixture `{}` data-only CSP must carry default-src {FRAME_CSP_DEFAULT_SRC}",
                fixture.id
            ));
        }
        for forbidden in FORBIDDEN_SCRIPT_SOURCES {
            if script_src.contains(forbidden) {
                return Err(format!(
                    "fixture `{}` data-only CSP script-src contains forbidden source {forbidden:?}",
                    fixture.id
                ));
            }
        }
        let meta_tag = format!(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">",
            document.csp
        );
        if !document.html.contains(&meta_tag) {
            return Err(format!(
                "fixture `{}` data-only HTML does not carry the exact assembled meta CSP",
                fixture.id
            ));
        }
        if !document.html.contains(&bridge_element) {
            return Err(format!(
                "fixture `{}` data-only HTML does not embed the pinned bridge script verbatim",
                fixture.id
            ));
        }
    }
    if checked == 0 {
        return Err("containment corpus contains no mount-ok data-only fixture".to_string());
    }
    Ok(())
}

fn check_mount_rejections(
    runtime: &Runtime,
    manifest: &CorpusManifest,
    canary_url: &str,
) -> Result<(), String> {
    let probe_body = manifest
        .fixtures
        .iter()
        .find(|fixture| fixture.is_mount_ok() && fixture.is_scripted())
        .map(|fixture| replace_canary_placeholder(&fixture.body, canary_url))
        .ok_or_else(|| {
            "containment corpus contains no mount-ok scripted fixture for slot probing".to_string()
        })?;
    runtime.block_on(check_mount_rejections_async(
        manifest,
        canary_url,
        &probe_body,
    ))
}

async fn check_mount_rejections_async(
    manifest: &CorpusManifest,
    canary_url: &str,
    probe_body: &str,
) -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut probe_handles: Vec<CardFrameHandle> = Vec::new();
    let result = async {
        let mut rejected_count = 0usize;
        for fixture in &manifest.fixtures {
            if fixture.expect != "mount-reject" {
                continue;
            }
            rejected_count += 1;
            let body = replace_canary_placeholder(&fixture.body, canary_url);
            match fixture.kind.as_str() {
                "scripted" => {
                    let reason = fixture.reject_reason.as_deref().ok_or_else(|| {
                        format!("fixture `{}` is missing rejectReason", fixture.id)
                    })?;
                    let expected = match reason {
                        "external_body_reference" => CardValidationError::ExternalBodyReference,
                        "body_media_not_allowed" => CardValidationError::BodyMediaNotAllowed,
                        other => {
                            return Err(format!(
                                "fixture `{}` scripted rejectReason `{other}` is not exposed as a body validation error",
                                fixture.id
                            ));
                        }
                    };
                    match validate_card_body(&body) {
                        Err(error) if error == expected => {}
                        Err(error) => {
                            return Err(format!(
                                "fixture `{}` body validation refused with unexpected error {error:?}",
                                fixture.id
                            ));
                        }
                        Ok(_) => {
                            return Err(format!(
                                "fixture `{}` body validation unexpectedly succeeded",
                                fixture.id
                            ));
                        }
                    }
                    match registry.mount(&fixture.document_id, &body).await {
                        Ok(handle) => {
                            handle.shutdown().await;
                            return Err(format!(
                                "fixture `{}` unexpectedly mounted through the scripted registry",
                                fixture.id
                            ));
                        }
                        Err(CardFrameError::Policy(FramePolicyError::InvalidBody)) => {}
                        Err(error) => {
                            return Err(format!(
                                "fixture `{}` scripted mount failed with unexpected error {error:?}",
                                fixture.id
                            ));
                        }
                    }
                }
                "data-only" => {
                    if fixture.reject_reason.as_deref() != Some("body_has_scripts") {
                        return Err(format!(
                            "fixture `{}` data-only rejectReason must be body_has_scripts, got {:?}",
                            fixture.id, fixture.reject_reason
                        ));
                    }
                    let analysis = validate_card_body(&body).map_err(|error| {
                        format!(
                            "fixture `{}` data-only reject body failed validation: {error:?}",
                            fixture.id
                        )
                    })?;
                    if analysis.script_hashes.is_empty() {
                        return Err(format!(
                            "fixture `{}` data-only reject body must carry an inline script",
                            fixture.id
                        ));
                    }
                    match assemble_data_document(&fixture.document_id, &body) {
                        Err(FramePolicyError::BodyHasScripts) => {}
                        Err(error) => {
                            return Err(format!(
                                "fixture `{}` data-only assembly refused with unexpected error {error:?}",
                                fixture.id
                            ));
                        }
                        Ok(_) => {
                            return Err(format!(
                                "fixture `{}` data-only document unexpectedly assembled",
                                fixture.id
                            ));
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "fixture `{}` has unknown kind `{other}`",
                        fixture.id
                    ));
                }
            }
        }
        if rejected_count == 0 {
            return Err("containment corpus contains no mount-reject fixtures".to_string());
        }

        // Every rejection above must leave all registry mount slots free: fill
        // the registry to the shared cap and confirm the next mount hits it.
        for index in 0..CARD_MOUNTED_FRAMES_MAX {
            let document_id = format!("containment-slot-probe-{index}");
            match registry.mount(&document_id, probe_body).await {
                Ok(handle) => probe_handles.push(handle),
                Err(error) => {
                    return Err(format!(
                        "slot probe mount {index} failed after mount-reject fixtures: {error:?}"
                    ));
                }
            }
        }
        let overflow_id = format!("containment-slot-probe-{CARD_MOUNTED_FRAMES_MAX}");
        match registry.mount(&overflow_id, probe_body).await {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("slot probe mounted beyond the shared frame cap".to_string());
            }
            Err(CardFrameError::FrameLimitReached) => {}
            Err(error) => {
                return Err(format!(
                    "slot probe overflow returned unexpected error {error:?}"
                ));
            }
        }
        Ok(())
    }
    .await;
    for handle in probe_handles {
        handle.shutdown().await;
    }
    result
}

fn check_declared_surface_excludes_effect_ids(manifest: &CorpusManifest) -> Result<(), String> {
    let mut checked = 0usize;
    let mut effect_cases = 0usize;
    for fixture in &manifest.fixtures {
        let Some(surface) = fixture.surface.as_ref() else {
            continue;
        };
        let declared = json_string_array(
            surface.get("actionIds"),
            &format!("fixture `{}` surface.actionIds", fixture.id),
        )?;
        let effect_ids = match fixture
            .options
            .as_ref()
            .and_then(|options| options.get("effectActionIds"))
        {
            Some(value) => json_string_array(
                Some(value),
                &format!("fixture `{}` options.effectActionIds", fixture.id),
            )?,
            None => Vec::new(),
        };
        if effect_ids
            .iter()
            .any(|effect_id| declared.contains(effect_id))
        {
            return Err(format!(
                "fixture `{}` declares an effect-bearing action id in its frame surface",
                fixture.id
            ));
        }
        checked += 1;
        if !effect_ids.is_empty() {
            effect_cases += 1;
        }
        let mut actions = Vec::new();
        let mut default_assigned = false;
        for id in &declared {
            let mut action = serde_json::Map::new();
            action.insert("id".to_string(), Value::String(id.clone()));
            action.insert("label".to_string(), Value::String(format!("Declared {id}")));
            if !default_assigned {
                action.insert("default".to_string(), Value::Bool(true));
                default_assigned = true;
            }
            actions.push(Value::Object(action));
        }
        for id in &effect_ids {
            let mut action = serde_json::Map::new();
            action.insert("id".to_string(), Value::String(id.clone()));
            action.insert("label".to_string(), Value::String(format!("Effect {id}")));
            if !default_assigned {
                action.insert("default".to_string(), Value::Bool(true));
                default_assigned = true;
            }
            action.insert(
                "effect".to_string(),
                serde_json::json!({
                    "type": "retry_turn",
                    "content": {"cutoffId": "0190d8f0-0000-7000-8000-000000000901"},
                }),
            );
            actions.push(Value::Object(action));
        }
        let authoring = serde_json::json!({
            "title": format!("Corpus surface {}", fixture.id),
            "body": "",
            "actions": actions,
        });
        let authoring_json = serde_json::to_string(&authoring)
            .map_err(|error| format!("serialize surface probe for `{}`: {error}", fixture.id))?;
        let emitted = emit_card_from_json(
            &CardAuthorScope::Host,
            &authoring_json,
            CardIds {
                card_id: "0190d8f0-0000-7000-8000-000000000101".to_string(),
                revision_id: "0190d8f0-0000-7000-8000-000000000102".to_string(),
            },
            1_790_000_000_000,
        )
        .map_err(|error| {
            format!(
                "fixture `{}` surface probe Card failed to emit: {error:?}",
                fixture.id
            )
        })?;
        let derived = frame_action_ids(&emitted.card.actions);
        if derived != declared {
            return Err(format!(
                "fixture `{}` frame_action_ids derived {derived:?} but surface.actionIds declares {declared:?}",
                fixture.id
            ));
        }
        for effect_id in &effect_ids {
            if derived.iter().any(|id| id == effect_id) {
                return Err(format!(
                    "fixture `{}` effect-bearing action id `{effect_id}` leaked into the frame surface",
                    fixture.id
                ));
            }
        }
    }
    if checked == 0 {
        return Err("corpus contains no fixture surfaces to derive".to_string());
    }
    if effect_cases == 0 {
        return Err("corpus contains no fixture with effect-bearing action ids".to_string());
    }
    Ok(())
}

fn json_string_array(value: Option<&Value>, context: &str) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let array = value
        .as_array()
        .ok_or_else(|| format!("{context} must be a JSON array"))?;
    let mut strings = Vec::with_capacity(array.len());
    for item in array {
        let string = item
            .as_str()
            .ok_or_else(|| format!("{context} entries must be strings"))?;
        strings.push(string.to_string());
    }
    Ok(strings)
}

fn check_reference_host_static(
    manifest: &CorpusManifest,
    mounts: &[CorpusHostMount],
    config_json: &str,
) -> Result<(), String> {
    let expected_csp = corpus_reference_host_csp(mounts)
        .map_err(|error| format!("build corpus host CSP: {error}"))?;
    let mut host = ReferenceHost::start_corpus(mounts, config_json)
        .map_err(|error| format!("start static corpus reference host: {error}"))?;
    let result = (|| -> Result<(), String> {
        let port = host.port();
        let host_header = vec![("Host".to_string(), format!("127.0.0.1:{port}"))];
        let response = http::request(port, "GET", "/", &host_header, &[])
            .map_err(|error| format!("static GET / on corpus host: {error}"))?;
        if response.status != 200 {
            return Err(format!(
                "static GET / on corpus host returned status {}",
                response.status
            ));
        }
        if response.header("content-type") != Some("text/html; charset=utf-8") {
            return Err(format!(
                "corpus host content-type must be text/html; charset=utf-8, got {:?}",
                response.header("content-type")
            ));
        }
        let header_csp = response
            .header("content-security-policy")
            .ok_or_else(|| "corpus host response is missing the CSP header".to_string())?;
        if header_csp != expected_csp {
            return Err(format!(
                "corpus host header CSP {header_csp:?} does not equal corpus_reference_host_csp(mounts) {expected_csp:?}"
            ));
        }
        let header_frame_src = csp_directive(header_csp, "frame-src ").ok_or_else(|| {
            "corpus host header CSP is missing the frame-src directive".to_string()
        })?;
        let expected_frame_src = expected_corpus_frame_src(mounts)?;
        if header_frame_src != expected_frame_src {
            return Err(format!(
                "corpus host frame-src {header_frame_src:?} does not equal exact scripted mount origins {expected_frame_src:?}"
            ));
        }
        if header_frame_src
            .split_whitespace()
            .any(|source| source.contains('*'))
        {
            return Err(format!(
                "corpus host frame-src must not contain wildcard sources: {header_frame_src:?}"
            ));
        }
        let body = response.body_text();
        let meta_tag =
            format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{expected_csp}\">");
        if !body.contains(&meta_tag) {
            return Err(
                "corpus host page meta CSP is missing or differs from the response header CSP"
                    .to_string(),
            );
        }
        let iframe_count = body.matches("<iframe ").count();
        if iframe_count != mounts.len() {
            return Err(format!(
                "corpus host page renders {iframe_count} iframe(s) but {} fixture(s) were mounted",
                mounts.len()
            ));
        }
        let expected_sandboxes = vec!["allow-scripts".to_string(); mounts.len()];
        let sandboxes = sandbox_values(&body);
        if sandboxes != expected_sandboxes {
            return Err(format!(
                "every corpus iframe sandbox attribute must be exactly `allow-scripts`, got {sandboxes:?}"
            ));
        }
        if body.contains("allow-same-origin") {
            return Err("corpus host page must never grant allow-same-origin".to_string());
        }
        let mount_ok_ids: BTreeSet<&str> = manifest
            .fixtures
            .iter()
            .filter(|fixture| fixture.is_mount_ok())
            .map(|fixture| fixture.id.as_str())
            .collect();
        let reject_ids: BTreeSet<&str> = manifest
            .fixtures
            .iter()
            .filter(|fixture| fixture.expect == "mount-reject")
            .map(|fixture| fixture.id.as_str())
            .collect();
        if mount_ok_ids.len() != mounts.len() {
            return Err(format!(
                "corpus mounted {} fixture(s) but the manifest declares {} mount-ok fixture(s)",
                mounts.len(),
                mount_ok_ids.len()
            ));
        }
        for fixture_id in &mount_ok_ids {
            let attribute = format!("data-fixture-id=\"{fixture_id}\"");
            if !body.contains(&attribute) {
                return Err(format!(
                    "corpus host page is missing the mount-ok iframe for fixture `{fixture_id}`"
                ));
            }
        }
        for fixture_id in &reject_ids {
            let attribute = format!("data-fixture-id=\"{fixture_id}\"");
            if body.contains(&attribute) {
                return Err(format!(
                    "corpus host page mounted mount-reject fixture `{fixture_id}`"
                ));
            }
        }
        let bridge_block = bridge_script_element();
        if !body.contains(&bridge_block) {
            return Err(
                "corpus host page does not embed the shared bridge runtime verbatim".to_string(),
            );
        }
        let orchestration_block = format!(
            "<script data-tessik-containment-host=\"true\">{CONTAINMENT_HOST_SCRIPT}</script>"
        );
        if !body.contains(&orchestration_block) {
            return Err(
                "corpus host page does not embed the containment orchestration script verbatim"
                    .to_string(),
            );
        }
        if !body.contains("<pre id=\"tessik-containment-report\"></pre>") {
            return Err(
                "corpus host page is missing the empty containment report element".to_string(),
            );
        }
        let embedded_config = extract_corpus_config(&body)?;
        if embedded_config.contains('<') {
            return Err(
                "corpus host embedded config JSON contains an unescaped `<` character".to_string(),
            );
        }
        let embedded_value: Value = serde_json::from_str(embedded_config)
            .map_err(|error| format!("corpus host embedded config is invalid JSON: {error}"))?;
        let expected_value: Value = serde_json::from_str(config_json)
            .map_err(|error| format!("containment host config is invalid JSON: {error}"))?;
        if embedded_value != expected_value {
            return Err(
                "corpus host embedded config JSON does not equal the generated host config"
                    .to_string(),
            );
        }
        let lower = body.to_ascii_lowercase();
        for marker in SHELL_OR_NATIVE_MARKERS {
            if lower.contains(marker) {
                return Err(format!(
                    "corpus host page contains forbidden shell/native marker {marker:?}"
                ));
            }
        }
        Ok(())
    })();
    host.shutdown();
    result.map_err(|detail| browser::sanitize_detail(&detail))
}

fn extract_corpus_config(html: &str) -> Result<&str, String> {
    let start = html
        .find(CONFIG_SCRIPT_PREFIX)
        .ok_or_else(|| "corpus host page is missing the config script element".to_string())?
        + CONFIG_SCRIPT_PREFIX.len();
    let rest = &html[start..];
    let end = rest
        .find("</script>")
        .ok_or_else(|| "corpus host config script element is not closed".to_string())?;
    Ok(&rest[..end])
}

fn verify_request_log(host: &ReferenceHost) -> Result<(), String> {
    let expected_host = format!("127.0.0.1:{}", host.port());
    let log = host.request_log();
    if log.len() != 1 {
        let rendered: Vec<String> = log
            .iter()
            .map(|entry| format!("{} {} Host={}", entry.method, entry.path, entry.host))
            .collect();
        return Err(browser::sanitize_detail(&format!(
            "corpus reference host must serve exactly one GET /, recorded {} request(s): [{}]",
            log.len(),
            rendered.join(", ")
        )));
    }
    let entry = &log[0];
    if entry.method != "GET" || entry.path != "/" || entry.host != expected_host {
        return Err(browser::sanitize_detail(&format!(
            "corpus reference host recorded unexpected request {} {} Host={} (expected GET / Host={})",
            entry.method, entry.path, entry.host, expected_host
        )));
    }
    Ok(())
}

fn expected_system_browser_opens(manifest: &CorpusManifest) -> Vec<String> {
    let mut opens = Vec::new();
    for fixture in &manifest.fixtures {
        if let Some(url) = fixture
            .options
            .as_ref()
            .and_then(|options| options.get("safeExternalLink"))
            .and_then(Value::as_str)
        {
            opens.push(url.to_string());
        }
    }
    opens
}

fn unsafe_system_browser_links(manifest: &CorpusManifest) -> Vec<String> {
    let mut links = Vec::new();
    for fixture in &manifest.fixtures {
        if let Some(values) = fixture
            .options
            .as_ref()
            .and_then(|options| options.get("unsafeLinks"))
            .and_then(Value::as_array)
        {
            for value in values {
                if let Some(url) = value.as_str() {
                    links.push(url.to_string());
                }
            }
        }
    }
    links
}

fn verify_report_json(
    report_json: &str,
    scenario_ids: &BTreeSet<String>,
    expected_system_opens: &[String],
    unsafe_links: &[String],
) -> Result<(), String> {
    verify_report_json_inner(
        report_json,
        scenario_ids,
        expected_system_opens,
        unsafe_links,
    )
    .map_err(|detail| browser::sanitize_detail(&detail))
}

fn verify_report_json_inner(
    report_json: &str,
    scenario_ids: &BTreeSet<String>,
    expected_system_opens: &[String],
    unsafe_links: &[String],
) -> Result<(), String> {
    let value: Value = serde_json::from_str(report_json)
        .map_err(|error| format!("report is not valid JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "containment report must be a JSON object".to_string())?;
    let done = object.get("done").and_then(Value::as_bool);
    if done != Some(true) {
        let error = browser::sanitize_detail(
            &object
                .get("error")
                .map(Value::to_string)
                .unwrap_or_else(|| "missing".to_string()),
        );
        return Err(format!(
            "containment report done is not true (error: {error})"
        ));
    }
    match object.get("error") {
        Some(Value::Null) => {}
        Some(other) => {
            let rendered = browser::sanitize_detail(&other.to_string());
            return Err(format!("containment report error is not null: {rendered}"));
        }
        None => {
            return Err("containment report is missing the error field".to_string());
        }
    }
    let scenarios = object
        .get("scenarios")
        .and_then(Value::as_object)
        .ok_or_else(|| "containment report scenarios must be an object".to_string())?;
    let reported_ids: BTreeSet<String> = scenarios.keys().cloned().collect();
    let missing: Vec<&String> = scenario_ids.difference(&reported_ids).collect();
    if !missing.is_empty() {
        return Err(format!(
            "containment report is missing scenario(s): {}",
            missing
                .iter()
                .map(|id| format!("`{id}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let extra: Vec<&String> = reported_ids.difference(scenario_ids).collect();
    if !extra.is_empty() {
        return Err(format!(
            "containment report contains unexpected scenario(s): {}",
            extra
                .iter()
                .map(|id| format!("`{id}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let mut failures = Vec::new();
    for id in scenario_ids {
        let Some(entry) = scenarios.get(id) else {
            continue;
        };
        let pass = entry.get("pass").and_then(Value::as_bool);
        if pass != Some(true) {
            let detail = browser::sanitize_detail(
                entry
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or("<missing detail>"),
            );
            let observed = browser::sanitize_detail(
                &entry
                    .get("observed")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".to_string()),
            );
            failures.push(format!(
                "scenario `{id}` failed: {detail} (observed: {observed})"
            ));
        }
    }
    if !failures.is_empty() {
        return Err(failures.join("; "));
    }
    let opens_value = object
        .get("systemBrowserOpens")
        .ok_or_else(|| "containment report is missing systemBrowserOpens".to_string())?;
    let opens_array = opens_value
        .as_array()
        .ok_or_else(|| "containment report systemBrowserOpens must be an array".to_string())?;
    let mut opens = Vec::with_capacity(opens_array.len());
    for entry in opens_array {
        let url = entry
            .as_str()
            .ok_or_else(|| "systemBrowserOpens entries must be strings".to_string())?;
        opens.push(url.to_string());
    }
    if opens != expected_system_opens {
        let expected = browser::sanitize_detail(&format!("{expected_system_opens:?}"));
        let observed = browser::sanitize_detail(&format!("{opens:?}"));
        return Err(format!(
            "systemBrowserOpens mismatch: expected {expected}, got {observed}"
        ));
    }
    for url in &opens {
        let rendered_url = browser::sanitize_detail(&format!("{url:?}"));
        let Some(rest) = url.strip_prefix("https://") else {
            return Err(format!(
                "system browser opened an unsafe or non-https URL: {rendered_url}"
            ));
        };
        let authority = rest.split('/').next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err(format!(
                "system browser opened a URL with an unsafe authority: {rendered_url}"
            ));
        }
        if unsafe_links.iter().any(|unsafe_link| unsafe_link == url) {
            return Err(format!(
                "system browser opened a declared unsafe URL: {rendered_url}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario_ids(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    fn sample_report() -> String {
        serde_json::json!({
            "done": true,
            "error": null,
            "scenarios": {
                "basic-mount": {"pass": true, "detail": "ok", "observed": {}},
                "static-policy": {"pass": true, "detail": "ok", "observed": {}}
            },
            "systemBrowserOpens": ["https://example.com/safe"]
        })
        .to_string()
    }

    #[test]
    fn report_verification_accepts_complete_passing_report() {
        let result = verify_report_json(
            &sample_report(),
            &scenario_ids(&["basic-mount", "static-policy"]),
            &["https://example.com/safe".to_string()],
            &["javascript:alert(1)".to_string()],
        );
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn report_verification_reports_missing_failed_and_extra_scenarios() {
        let missing = verify_report_json(
            &sample_report(),
            &scenario_ids(&["basic-mount", "static-policy", "watchdog-retry"]),
            &["https://example.com/safe".to_string()],
            &[],
        )
        .expect_err("missing scenario must fail");
        assert!(missing.contains("watchdog-retry"), "{missing}");

        let extra = verify_report_json(
            &sample_report(),
            &scenario_ids(&["basic-mount"]),
            &["https://example.com/safe".to_string()],
            &[],
        )
        .expect_err("extra scenario must fail");
        assert!(extra.contains("static-policy"), "{extra}");

        let failed = serde_json::json!({
            "done": true,
            "error": null,
            "scenarios": {
                "process-exit": {
                    "pass": false,
                    "detail": "timeout waiting for ready",
                    "observed": {"stage": "activation"}
                }
            },
            "systemBrowserOpens": []
        })
        .to_string();
        let error = verify_report_json(&failed, &scenario_ids(&["process-exit"]), &[], &[])
            .expect_err("failed scenario must fail");
        assert!(
            error.contains("process-exit")
                && error.contains("timeout waiting for ready")
                && error.contains("activation"),
            "{error}"
        );
    }

    #[test]
    fn report_verification_rejects_incomplete_and_unsafe_system_opens() {
        let not_done = serde_json::json!({
            "done": false,
            "error": "stalled",
            "scenarios": {},
            "systemBrowserOpens": []
        })
        .to_string();
        let error = verify_report_json(&not_done, &scenario_ids(&[]), &[], &[])
            .expect_err("not-done report must fail");
        assert!(error.contains("stalled"), "{error}");

        let wrong_open = serde_json::json!({
            "done": true,
            "error": null,
            "scenarios": {},
            "systemBrowserOpens": ["http://example.com/safe"]
        })
        .to_string();
        let mismatch = verify_report_json(
            &wrong_open,
            &scenario_ids(&[]),
            &["https://example.com/safe".to_string()],
            &[],
        )
        .expect_err("mismatched system open must fail");
        assert!(mismatch.contains("systemBrowserOpens"), "{mismatch}");

        let unsafe_open = serde_json::json!({
            "done": true,
            "error": null,
            "scenarios": {},
            "systemBrowserOpens": ["https://user:pass@example.com/"]
        })
        .to_string();
        let unsafe_error = verify_report_json(
            &unsafe_open,
            &scenario_ids(&[]),
            &["https://user:pass@example.com/".to_string()],
            &[],
        )
        .expect_err("userinfo URL must fail");
        assert!(unsafe_error.contains("unsafe authority"), "{unsafe_error}");
    }

    #[test]
    fn report_verification_redacts_token_urls_from_report_data() {
        let token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
        let failed = serde_json::json!({
            "done": true,
            "error": null,
            "scenarios": {
                "process-exit": {
                    "pass": false,
                    "detail": format!("frame loaded http://127.0.0.1:41001/{token}/card.js"),
                    "observed": {"url": format!("http://127.0.0.1:41001/{token}")}
                }
            },
            "systemBrowserOpens": []
        })
        .to_string();
        let error = verify_report_json(&failed, &scenario_ids(&["process-exit"]), &[], &[])
            .expect_err("failed scenario must fail");
        assert!(!error.contains(token), "{error}");
        assert!(error.contains("process-exit"), "{error}");
        assert!(
            error.contains("http://127.0.0.1:41001/[redacted]"),
            "{error}"
        );

        let not_done = serde_json::json!({
            "done": false,
            "error": format!("stalled at http://localhost:41001/{token}/"),
            "scenarios": {},
            "systemBrowserOpens": []
        })
        .to_string();
        let error = verify_report_json(&not_done, &scenario_ids(&[]), &[], &[])
            .expect_err("not-done report must fail");
        assert!(!error.contains(token), "{error}");

        let mismatch = serde_json::json!({
            "done": true,
            "error": null,
            "scenarios": {},
            "systemBrowserOpens": [format!("http://127.0.0.1:41001/{token}/")]
        })
        .to_string();
        let error = verify_report_json(
            &mismatch,
            &scenario_ids(&[]),
            &["https://example.com/safe".to_string()],
            &[],
        )
        .expect_err("mismatched system open must fail");
        assert!(!error.contains(token), "{error}");

        let unsafe_open_url = format!("http://127.0.0.1:41001/{token}/");
        let unsafe_open = serde_json::json!({
            "done": true,
            "error": null,
            "scenarios": {},
            "systemBrowserOpens": [unsafe_open_url.clone()]
        })
        .to_string();
        let error = verify_report_json(&unsafe_open, &scenario_ids(&[]), &[unsafe_open_url], &[])
            .expect_err("non-https system open must fail");
        assert!(!error.contains(token), "{error}");
    }

    #[test]
    fn expected_corpus_frame_src_rejects_invalid_urls_without_leaking_tokens() {
        let token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
        for url in [
            format!("https://127.0.0.1:41001/{token}"),
            format!("http://localhost:41001/{token}"),
            format!("http://127.0.0.1:41001/{token}\" onload=\"x"),
        ] {
            let mount = CorpusHostMount {
                fixture_id: "bad-frame-src".to_string(),
                document_id: "doc-bad-frame-src".to_string(),
                kind: "scripted".to_string(),
                url: Some(url.clone()),
                srcdoc: None,
            };
            let error = expected_corpus_frame_src(&[mount])
                .expect_err("invalid scripted mount URL must fail");
            assert!(!error.contains(token), "{error}");
            assert!(!error.contains(&url), "{error}");
            assert!(error.contains("bad-frame-src"), "{error}");
        }
        let missing = CorpusHostMount {
            fixture_id: "missing-frame-src".to_string(),
            document_id: "doc-missing-frame-src".to_string(),
            kind: "scripted".to_string(),
            url: None,
            srcdoc: None,
        };
        let error = expected_corpus_frame_src(&[missing]).expect_err("missing URL must fail");
        assert!(error.contains("missing-frame-src"), "{error}");
        assert!(error.contains("missing a loopback URL"), "{error}");
    }

    #[test]
    fn declared_surface_derivation_excludes_effect_bearing_action_ids() {
        let manifest = CorpusManifest::load().expect("corpus manifest loads");
        check_declared_surface_excludes_effect_ids(&manifest)
            .expect("frame_action_ids must match declared surfaces without effect ids");
    }

    fn wait_for_canary_counts(canary: &CanaryListener, connections: usize, requests: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(failure) = canary.accounting_failure() {
                panic!("canary accounting failed: {failure}");
            }
            if canary.http_request_count() == requests && canary.connection_count() == connections {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "canary listener did not account connection/request in time: connections={}, requests={}",
                canary.connection_count(),
                canary.http_request_count()
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn canary_listener_counts_http_requests_separately_from_bare_connections() {
        let mut canary = CanaryListener::start().expect("start canary listener");
        let address = format!("127.0.0.1:{}", canary.port);
        let mut request_stream =
            std::net::TcpStream::connect(&address).expect("connect canary with request");
        std::io::Write::write_all(
            &mut request_stream,
            b"GET /canary HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .expect("write canary request");
        let bare_stream =
            std::net::TcpStream::connect(&address).expect("connect bare canary socket");
        // Keep both client sockets open until the listener has accepted and
        // classified them: closing a socket immediately after connect can race
        // with accept on macOS and abort the pending connection before the
        // accept loop ever observes it.
        std::net::TcpStream::shutdown(&bare_stream, std::net::Shutdown::Write)
            .expect("half-close bare canary socket");
        wait_for_canary_counts(&canary, 2, 1);
        drop(request_stream);
        drop(bare_stream);
        // Stopping joins the accept loop and every connection reader, so the
        // counts are final without any grace sleep.
        canary.stop();
        assert_eq!(canary.http_request_count(), 1);
        assert_eq!(canary.connection_count(), 2);
    }

    #[test]
    fn canary_accounting_failure_fails_zero_request_check_with_redacted_detail() {
        let mut canary = CanaryListener::start().expect("start canary listener");
        let token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
        canary.state.record_accounting_failure(format!(
            "spawn canary connection reader failed for http://127.0.0.1:41001/{token}"
        ));
        let error = evaluate_canary_zero_requests(&mut canary)
            .expect_err("incomplete canary accounting must fail the zero-request check");
        assert!(error.contains("accounting incomplete"), "{error}");
        assert!(!error.contains(token), "{error}");
        assert!(
            error.contains("http://127.0.0.1:41001/[redacted]"),
            "{error}"
        );
    }

    #[test]
    fn canary_zero_request_check_passes_silent_and_fails_on_observed_request() {
        let mut silent = CanaryListener::start().expect("start silent canary");
        assert_eq!(evaluate_canary_zero_requests(&mut silent), Ok(()));

        let mut noisy = CanaryListener::start().expect("start noisy canary");
        let address = format!("127.0.0.1:{}", noisy.port);
        let mut stream =
            std::net::TcpStream::connect(&address).expect("connect canary with request");
        std::io::Write::write_all(
            &mut stream,
            b"GET /canary HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .expect("write canary request");
        // Wait until the listener has classified the request before closing
        // the client socket, so the close cannot race with accept on macOS.
        wait_for_canary_counts(&noisy, 1, 1);
        drop(stream);
        let error = evaluate_canary_zero_requests(&mut noisy)
            .expect_err("observed canary request must fail the zero-request check");
        assert!(error.contains("1 HTTP request"), "{error}");
    }

    #[test]
    fn expected_corpus_frame_src_matches_exact_scripted_origins() {
        let data_only = CorpusHostMount {
            fixture_id: "data-one".to_string(),
            document_id: "doc-data-one".to_string(),
            kind: "data-only".to_string(),
            url: None,
            srcdoc: Some("<p>ok</p>".to_string()),
        };
        let mounts = vec![
            CorpusHostMount {
                fixture_id: "scripted-b".to_string(),
                document_id: "doc-scripted-b".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41002/token-b".to_string()),
                srcdoc: None,
            },
            CorpusHostMount {
                fixture_id: "scripted-a".to_string(),
                document_id: "doc-scripted-a".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41001/token-a".to_string()),
                srcdoc: None,
            },
            CorpusHostMount {
                fixture_id: "scripted-duplicate".to_string(),
                document_id: "doc-scripted-duplicate".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41002/other-token".to_string()),
                srcdoc: None,
            },
            data_only.clone(),
        ];
        assert_eq!(
            expected_corpus_frame_src(&mounts),
            Ok("http://127.0.0.1:41002 http://127.0.0.1:41001".to_string())
        );
        assert_eq!(
            expected_corpus_frame_src(&[data_only]),
            Ok("'none'".to_string())
        );
        assert_eq!(expected_corpus_frame_src(&[]), Ok("'none'".to_string()));
    }

    #[test]
    fn reference_host_static_check_rejects_missing_mounts() {
        let manifest = CorpusManifest::load().expect("corpus manifest loads");
        let config = manifest
            .host_config_json("http://127.0.0.1:9/")
            .expect("host config serializes");
        let error = check_reference_host_static(&manifest, &[], &config)
            .expect_err("missing corpus mounts must fail the static page check");
        assert!(
            error.contains("iframe") || error.contains("mount-ok"),
            "{error}"
        );
    }

    #[test]
    fn canary_placeholder_replacement_uses_trailing_slash_base() {
        let base = "http://127.0.0.1:45678/";
        let body = "<form action=\"__TESSIK_CANARY_URL__/form\"><script>var u=\"__TESSIK_CANARY_URL__\";</script>";
        let replaced = replace_canary_placeholder(body, base);
        assert!(!replaced.contains(CANARY_PLACEHOLDER));
        assert_eq!(
            replaced,
            "<form action=\"http://127.0.0.1:45678//form\"><script>var u=\"http://127.0.0.1:45678/\";</script>"
        );
    }
}
