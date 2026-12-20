//! Per-card loopback document server (ADR 0006, 0009, 0011).
//!
//! Each mounted scripted Card body gets its own ephemeral `127.0.0.1` listener
//! and a random 256-bit path token. The listener serves only that Card's
//! assembled document and tears down on unmount. Path tokens are never logged
//! or exposed through `Debug` output.

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, HeaderName, HeaderValue,
    REFERRER_POLICY,
};
use axum::http::{HeaderMap, Method, Request, Response, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use subtle::ConstantTimeEq;
use tessik_contract::{CARD_MOUNTED_FRAMES_MAX, FRAME_PATH_TOKEN_BYTES};
use tessik_core::{FramePolicyError, assemble_scripted_document};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;

const LOOPBACK_IP: Ipv4Addr = Ipv4Addr::LOCALHOST;
const NOT_FOUND_BODY: &str = "not found";

/// Typed failures for mounting a per-card loopback document frame.
#[derive(Debug)]
pub enum CardFrameError {
    /// Core frame policy refused the document id or body.
    Policy(FramePolicyError),
    /// The shared mounted-frame limit is already reached.
    FrameLimitReached,
    /// Binding or inspecting the loopback listener failed.
    Bind(io::Error),
    /// The response header value produced by document assembly was invalid.
    Server,
    /// Generating the random path token failed.
    TokenGeneration,
}

impl fmt::Display for CardFrameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Policy(error) => write!(formatter, "{error}"),
            Self::FrameLimitReached => formatter.write_str("mounted card frame limit reached"),
            Self::Bind(_) => formatter.write_str("failed to bind card frame loopback listener"),
            Self::Server => formatter.write_str("card frame server setup failed"),
            Self::TokenGeneration => formatter.write_str("failed to generate card frame token"),
        }
    }
}

impl std::error::Error for CardFrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Policy(error) => Some(error),
            Self::Bind(error) => Some(error),
            Self::FrameLimitReached | Self::Server | Self::TokenGeneration => None,
        }
    }
}

/// Hub-owned registry that mints and tracks per-card loopback listeners.
pub struct CardFrameRegistry {
    permits: Arc<Semaphore>,
}

impl CardFrameRegistry {
    /// Create an empty frame registry.
    pub fn new() -> Self {
        Self {
            permits: Arc::new(Semaphore::new(CARD_MOUNTED_FRAMES_MAX)),
        }
    }

    /// Assemble and mount one Card document on a new loopback listener.
    pub async fn mount(
        &self,
        document_id: &str,
        body: &str,
    ) -> Result<CardFrameHandle, CardFrameError> {
        let document =
            assemble_scripted_document(document_id, body).map_err(CardFrameError::Policy)?;
        let csp = HeaderValue::from_str(&document.csp).map_err(|_| CardFrameError::Server)?;
        let permit = Arc::clone(&self.permits)
            .try_acquire_owned()
            .map_err(|_| CardFrameError::FrameLimitReached)?;
        let token = generate_path_token()?;
        let listener = TcpListener::bind(SocketAddr::from((LOOPBACK_IP, 0)))
            .await
            .map_err(CardFrameError::Bind)?;
        let local_addr = listener.local_addr().map_err(CardFrameError::Bind)?;
        if local_addr.ip() != IpAddr::V4(LOOPBACK_IP) {
            return Err(CardFrameError::Bind(io::Error::other(
                "listener bound outside loopback",
            )));
        }
        let port = local_addr.port();
        let state = Arc::new(MountState {
            expected_host: format!("127.0.0.1:{port}"),
            token: token.clone(),
            html: Bytes::from(document.html),
            csp,
        });
        let app = Router::new().fallback(serve_document).with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://127.0.0.1:{port}/{token}");
        Ok(CardFrameHandle {
            port,
            url,
            task: Some(task),
            permit: Some(permit),
        })
    }
}

impl Default for CardFrameRegistry {
    fn default() -> Self {
        Self::new()
    }
}

struct MountState {
    expected_host: String,
    token: String,
    html: Bytes,
    csp: HeaderValue,
}

async fn serve_document(
    State(state): State<Arc<MountState>>,
    request: Request<Body>,
) -> Response<Body> {
    if !request_is_allowed(&state, &request) {
        return not_found();
    }
    success_response(&state)
}

fn request_is_allowed(state: &MountState, request: &Request<Body>) -> bool {
    if request.method() != Method::GET {
        return false;
    }
    if !host_is_exact(request.headers(), &state.expected_host) {
        return false;
    }
    if request.uri().scheme().is_some() || request.uri().authority().is_some() {
        return false;
    }
    if request.uri().query().is_some() {
        return false;
    }
    let Some(candidate) = request.uri().path().strip_prefix('/') else {
        return false;
    };
    if candidate.len() != state.token.len() {
        return false;
    }
    bool::from(candidate.as_bytes().ct_eq(state.token.as_bytes()))
}

fn host_is_exact(headers: &HeaderMap, expected_host: &str) -> bool {
    let mut values = headers.get_all(HOST).iter();
    let Some(value) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let Ok(value) = value.to_str() else {
        return false;
    };
    value == expected_host
}

fn success_response(state: &MountState) -> Response<Body> {
    let mut response = Response::new(Body::from(state.html.clone()));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(CONTENT_SECURITY_POLICY, state.csp.clone());
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

fn not_found() -> Response<Body> {
    let mut response = Response::new(Body::from(NOT_FOUND_BODY));
    *response.status_mut() = StatusCode::NOT_FOUND;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

fn generate_path_token() -> Result<String, CardFrameError> {
    let mut bytes = [0u8; FRAME_PATH_TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|_| CardFrameError::TokenGeneration)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Handle to one mounted per-card loopback document listener.
pub struct CardFrameHandle {
    port: u16,
    url: String,
    task: Option<JoinHandle<()>>,
    permit: Option<OwnedSemaphorePermit>,
}

impl CardFrameHandle {
    /// Bound loopback port serving this frame document.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Full loopback URL, including the random path token, for embedding.
    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Stop the listener, await its task, and release the mount slot.
    pub async fn shutdown(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        self.permit.take();
    }
}

impl Drop for CardFrameHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.permit.take();
    }
}

impl fmt::Debug for CardFrameHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CardFrameHandle")
            .field("port", &self.port)
            .field("url", &"[redacted]")
            .finish()
    }
}
