//! Card frame containment policy and document assembly (ADR 0006, 0009, 0011).
//!
//! This module is pure: it validates and assembles CSP policies, Card frame
//! documents, and fixed `tessik-frame://` resource resolutions without any
//! filesystem, network, clock, or ambient-ID I/O. Callers own serving bytes.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use tessik_contract::{
    BRIDGE_DOCUMENT_ID_MAX_BYTES, FRAME_CSP_BASE_URI, FRAME_CSP_DEFAULT_SRC, FRAME_CSP_FONT_SRC,
    FRAME_CSP_FORM_ACTION, FRAME_CSP_IMG_SRC, FRAME_CSP_STYLE_SRC, FRAME_PARENT_FRAME_SRC,
};

use crate::bridge_generated::{FRAME_BRIDGE_SCRIPT, FRAME_BRIDGE_SHA256};
use crate::card_body::{validate_and_prepare_scripted_body, validate_card_body};

/// Fixed `tessik-frame://` URL of the bundled bridge runtime.
pub const FRAME_RUNTIME_BRIDGE_URL: &str = "tessik-frame://runtime/bridge.js";
/// Response `Content-Type` for the bundled bridge runtime.
pub const FRAME_RUNTIME_CONTENT_TYPE: &str = "text/javascript; charset=utf-8";
/// Response `Content-Type` for bundled `.woff2` fonts.
pub const FRAME_FONT_CONTENT_TYPE: &str = "font/woff2";
/// `X-Content-Type-Options: nosniff` header pair for frame scheme responses.
pub const FRAME_HEADER_NOSNIFF: (&str, &str) = ("X-Content-Type-Options", "nosniff");
/// Opaque-origin CORS header pair for bundled font responses.
pub const FRAME_HEADER_CORS_ALLOW_ORIGIN: (&str, &str) = ("Access-Control-Allow-Origin", "*");
/// Maximum bundled font base-name length in bytes before `.woff2`.
pub const FRAME_FONT_NAME_MAX_BYTES: usize = 64;

const FRAME_SCHEME_PREFIX: &str = "tessik-frame://";
const FRAME_RUNTIME_HOST: &str = "runtime";
const FRAME_FONTS_HOST: &str = "fonts";
const FRAME_RUNTIME_BRIDGE_PATH: &str = "bridge.js";
const FRAME_FONT_EXTENSION: &str = ".woff2";
const RUNTIME_HEADERS: &[(&str, &str)] = &[FRAME_HEADER_NOSNIFF];
const FONT_HEADERS: &[(&str, &str)] = &[FRAME_HEADER_NOSNIFF, FRAME_HEADER_CORS_ALLOW_ORIGIN];

/// Trusted host stylesheet inlined into assembled Card frame documents.
///
/// It is static, self-contained, and references no external or network
/// resources.
pub const FRAME_HOST_STYLESHEET: &str = concat!(
    ":root{color-scheme:dark}",
    "html,body{margin:0;padding:0}",
    "body{font-family:system-ui,-apple-system,sans-serif;line-height:1.45;",
    "overflow-wrap:anywhere}",
    "img{max-width:100%;height:auto}"
);

/// Refusal reasons for frame containment policy and document assembly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramePolicyError {
    /// A SHA-256 digest was not 64 lowercase hexadecimal characters.
    InvalidHash,
    /// The Card body failed the shared Card body validation rules.
    InvalidBody,
    /// A data-only frame document body contained inline scripts.
    BodyHasScripts,
    /// The frame document id was empty, oversized, or outside the safe charset.
    InvalidDocumentId,
    /// The frame scheme request URL was malformed or carried forbidden parts.
    InvalidSchemeUrl,
    /// The frame scheme host was empty, unknown, or a card-scope asset host.
    ForbiddenSchemeHost,
    /// The frame scheme path was not one of the fixed allowed paths.
    UnknownSchemePath,
    /// The frame scheme serves `GET` only.
    DisallowedMethod,
    /// The requested font was not in the caller-supplied bundled font allowlist.
    FontNotBundled,
}

impl FramePolicyError {
    /// Stable sanitized message for this refusal.
    pub fn message(self) -> &'static str {
        match self {
            FramePolicyError::InvalidHash => {
                "frame sha256 digest must be 64 lowercase hex characters"
            }
            FramePolicyError::InvalidBody => "card body is invalid for a frame document",
            FramePolicyError::BodyHasScripts => {
                "data-only frame document must not contain inline scripts"
            }
            FramePolicyError::InvalidDocumentId => "frame document id is invalid",
            FramePolicyError::InvalidSchemeUrl => "frame scheme request url is invalid",
            FramePolicyError::ForbiddenSchemeHost => "frame scheme host is not allowed",
            FramePolicyError::UnknownSchemePath => "frame scheme path is not allowed",
            FramePolicyError::DisallowedMethod => "frame scheme serves GET only",
            FramePolicyError::FontNotBundled => "frame font is not bundled",
        }
    }
}

impl std::fmt::Display for FramePolicyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for FramePolicyError {}

/// Format a 64-character lowercase hex SHA-256 digest as a CSP source
/// (`'sha256-<base64>'`).
pub fn csp_sha256_source(hex_digest: &str) -> Result<String, FramePolicyError> {
    if hex_digest.len() != 64 {
        return Err(FramePolicyError::InvalidHash);
    }
    let mut digest = [0u8; 32];
    let bytes = hex_digest.as_bytes();
    for (index, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let high = hex_nibble(chunk[0]).ok_or(FramePolicyError::InvalidHash)?;
        let low = hex_nibble(chunk[1]).ok_or(FramePolicyError::InvalidHash)?;
        digest[index] = (high << 4) | low;
    }
    Ok(format!("'sha256-{}'", STANDARD.encode(digest)))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn bridge_csp_source() -> String {
    csp_sha256_source(FRAME_BRIDGE_SHA256)
        .expect("FRAME_BRIDGE_SHA256 is build-verified 64 lowercase hex characters")
}

/// Build the Card body frame CSP: the pinned bridge hash followed by any body
/// inline script hashes in order, with exact duplicates removed while
/// preserving first-seen order.
pub fn frame_csp(body_script_hashes_hex: &[String]) -> Result<String, FramePolicyError> {
    let mut script_sources = vec![bridge_csp_source()];
    for hash in body_script_hashes_hex {
        let source = csp_sha256_source(hash)?;
        if !script_sources.contains(&source) {
            script_sources.push(source);
        }
    }
    Ok(format!(
        "default-src {FRAME_CSP_DEFAULT_SRC}; script-src {}; style-src {FRAME_CSP_STYLE_SRC}; \
         img-src {FRAME_CSP_IMG_SRC}; font-src {FRAME_CSP_FONT_SRC}; base-uri {FRAME_CSP_BASE_URI}; \
         form-action {FRAME_CSP_FORM_ACTION}",
        script_sources.join(" ")
    ))
}

/// Build the strict parent app CSP: the pinned bridge hash, the frame policy
/// directives, and `frame-src` admitting only per-card loopback listeners.
pub fn parent_app_csp() -> String {
    format!(
        "default-src {FRAME_CSP_DEFAULT_SRC}; script-src {}; style-src {FRAME_CSP_STYLE_SRC}; \
         img-src {FRAME_CSP_IMG_SRC}; font-src {FRAME_CSP_FONT_SRC}; \
         frame-src {FRAME_PARENT_FRAME_SRC}; base-uri {FRAME_CSP_BASE_URI}; \
         form-action {FRAME_CSP_FORM_ACTION}",
        bridge_csp_source()
    )
}

/// A fully assembled Card frame HTML document and its matching CSP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledDocument {
    /// Full HTML document ready for `srcdoc` or a per-card loopback response.
    pub html: String,
    /// The exact CSP carried by the meta tag and, for scripted documents, the
    /// response header.
    pub csp: String,
}

/// Assemble a data-only Card body into a full HTML document with a narrowing
/// meta CSP that pins only the bridge hash.
pub fn assemble_data_document(
    document_id: &str,
    body: &str,
) -> Result<AssembledDocument, FramePolicyError> {
    validate_document_id(document_id)?;
    let analysis = validate_card_body(body).map_err(|_| FramePolicyError::InvalidBody)?;
    if !analysis.script_hashes.is_empty() {
        return Err(FramePolicyError::BodyHasScripts);
    }
    let csp = frame_csp(&[])?;
    Ok(AssembledDocument {
        html: render_document(document_id, body, &csp),
        csp,
    })
}

/// Assemble a scripted Card body into a full HTML document whose CSP names
/// the pinned bridge hash followed by every body inline script hash in order.
pub fn assemble_scripted_document(
    document_id: &str,
    body: &str,
) -> Result<AssembledDocument, FramePolicyError> {
    validate_document_id(document_id)?;
    let (analysis, prepared_body) =
        validate_and_prepare_scripted_body(body).map_err(|_| FramePolicyError::InvalidBody)?;
    let csp = frame_csp(&analysis.script_hashes)?;
    Ok(AssembledDocument {
        html: render_document(document_id, &prepared_body, &csp),
        csp,
    })
}

fn validate_document_id(document_id: &str) -> Result<(), FramePolicyError> {
    if document_id.is_empty() || document_id.len() > BRIDGE_DOCUMENT_ID_MAX_BYTES {
        return Err(FramePolicyError::InvalidDocumentId);
    }
    let valid = document_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'));
    if valid {
        Ok(())
    } else {
        Err(FramePolicyError::InvalidDocumentId)
    }
}

/// Fixed `tessik-frame://` resource a request resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameSchemeResource {
    /// The bundled bridge runtime at `tessik-frame://runtime/bridge.js`.
    RuntimeBridge,
    /// A bundled font file named `<name>.woff2` under `tessik-frame://fonts/`.
    BundledFont(String),
}

/// Pure response policy for a resolved `tessik-frame://` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSchemeResponse {
    /// The resolved fixed resource.
    pub resource: FrameSchemeResource,
    /// Response `Content-Type` value.
    pub content_type: &'static str,
    /// Exact response headers in emission order.
    pub headers: &'static [(&'static str, &'static str)],
}

/// Resolve a `tessik-frame://` scheme request against the fixed runtime/font
/// layout. Only `GET` is allowed; unknown hosts and paths are refused; fonts
/// must appear in the caller-supplied bundled-font allowlist by filename.
pub fn resolve_tessik_frame_request<S: AsRef<str>>(
    method: &str,
    url: &str,
    bundled_fonts: &[S],
) -> Result<FrameSchemeResponse, FramePolicyError> {
    if method != "GET" {
        return Err(FramePolicyError::DisallowedMethod);
    }
    let rest = url
        .strip_prefix(FRAME_SCHEME_PREFIX)
        .ok_or(FramePolicyError::InvalidSchemeUrl)?;
    if rest.bytes().any(|byte| {
        matches!(byte, b'?' | b'#' | b'@' | b'\\' | b'%') || byte <= 0x20 || byte == 0x7f
    }) {
        return Err(FramePolicyError::InvalidSchemeUrl);
    }
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) => (host, Some(path)),
        None => (rest, None),
    };
    if host.is_empty() {
        return Err(FramePolicyError::ForbiddenSchemeHost);
    }
    if host.contains(':') {
        return Err(FramePolicyError::InvalidSchemeUrl);
    }
    if let Some(path) = path
        && path
            .split('/')
            .any(|segment| segment == "." || segment == "..")
    {
        return Err(FramePolicyError::InvalidSchemeUrl);
    }
    match host {
        FRAME_RUNTIME_HOST => {
            if path != Some(FRAME_RUNTIME_BRIDGE_PATH) {
                return Err(FramePolicyError::UnknownSchemePath);
            }
            Ok(FrameSchemeResponse {
                resource: FrameSchemeResource::RuntimeBridge,
                content_type: FRAME_RUNTIME_CONTENT_TYPE,
                headers: RUNTIME_HEADERS,
            })
        }
        FRAME_FONTS_HOST => {
            let filename = path.ok_or(FramePolicyError::UnknownSchemePath)?;
            if filename.contains('/') {
                return Err(FramePolicyError::UnknownSchemePath);
            }
            let name = filename
                .strip_suffix(FRAME_FONT_EXTENSION)
                .ok_or(FramePolicyError::UnknownSchemePath)?;
            if name.is_empty() || name.len() > FRAME_FONT_NAME_MAX_BYTES {
                return Err(FramePolicyError::UnknownSchemePath);
            }
            let safe_name = name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
            if !safe_name {
                return Err(FramePolicyError::UnknownSchemePath);
            }
            if !bundled_fonts.iter().any(|font| font.as_ref() == filename) {
                return Err(FramePolicyError::FontNotBundled);
            }
            Ok(FrameSchemeResponse {
                resource: FrameSchemeResource::BundledFont(filename.to_string()),
                content_type: FRAME_FONT_CONTENT_TYPE,
                headers: FONT_HEADERS,
            })
        }
        _ => Err(FramePolicyError::ForbiddenSchemeHost),
    }
}

fn render_document(document_id: &str, body: &str, csp: &str) -> String {
    format!(
        concat!(
            "<!DOCTYPE html>\n",
            "<html>\n",
            "<head>\n",
            "<meta charset=\"utf-8\">\n",
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n",
            "<meta name=\"tessik-document-id\" content=\"{document_id}\">\n",
            "<style>{stylesheet}</style>\n",
            "<script data-tessik-bridge=\"true\">{bridge}</script>\n",
            "</head>\n",
            "<body>\n",
            "{body}\n",
            "</body>\n",
            "</html>"
        ),
        csp = csp,
        document_id = document_id,
        stylesheet = FRAME_HOST_STYLESHEET,
        bridge = FRAME_BRIDGE_SCRIPT,
        body = body,
    )
}
