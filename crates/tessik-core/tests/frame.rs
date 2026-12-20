use std::error::Error;

use tessik_core::{
    AssembledDocument, FRAME_BRIDGE_SCRIPT, FRAME_BRIDGE_SHA256, FRAME_FONT_CONTENT_TYPE,
    FRAME_HEADER_CORS_ALLOW_ORIGIN, FRAME_HEADER_NOSNIFF, FRAME_HOST_STYLESHEET,
    FRAME_RUNTIME_CONTENT_TYPE, FramePolicyError, FrameSchemeResource, FrameSchemeResponse,
    assemble_data_document, assemble_scripted_document, csp_sha256_source, frame_csp,
    parent_app_csp, resolve_tessik_frame_request,
};

// Independently computed base64 SHA-256 CSP sources for known inputs.
const BRIDGE_CSP_SOURCE: &str = "'sha256-5hdMDk8NQjJIwHIFtmYOfeCnvX4/G+6fhR2Rb/TrZsg='";
const EMPTY_SHA256_HEX: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const EMPTY_CSP_SOURCE: &str = "'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU='";
const HELLO_SHA256_HEX: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const HELLO_CSP_SOURCE: &str = "'sha256-LPJNul+wow4m6DsqxbninhsWHlwfp0JecwQzYpOLmCQ='";
const ALERT_SHA256_HEX: &str = "6e11c72f7cf6bc383152dd16ddd5903aba6bb1c99d6b6639a4bb0b838185fa92";
const ALERT_CSP_SOURCE: &str = "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='";
const LET_A_B_SHA256_HEX: &str = "c19cea1997435d52e1c2a0e919c58fb9a749b317027ba204102cd9daa1e252d2";
const LET_A_B_CSP_SOURCE: &str = "'sha256-wZzqGZdDXVLhwqDpGcWPuadJsxcCe6IEECzZ2qHiUtI='";
const CONST_S_SHA256_HEX: &str = "28be6fe9039d0526d40800ce4286bcd317c80e9ceafb0d9e14d1085acdd0d910";
const CONST_S_CSP_SOURCE: &str = "'sha256-KL5v6QOdBSbUCADOQoa80xfIDpzq+w2eFNEIWs3Q2RA='";
const LINE1_LINE2_CSP_SOURCE: &str = "'sha256-aDN24pCCm0gsJlV0XK/6eh3M+hCvqmLawrQt1saND4M='";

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

const DENIED_DEFAULT_DIRECTIVES: &[&str] = &[
    "connect-src",
    "media-src",
    "frame-src",
    "worker-src",
    "object-src",
];

fn script_src(csp: &str) -> &str {
    csp.split(';')
        .map(str::trim)
        .find_map(|directive| directive.strip_prefix("script-src "))
        .expect("script-src directive present")
}

#[test]
fn csp_sha256_source_matches_independent_known_vectors() {
    assert_eq!(FRAME_BRIDGE_SHA256.len(), 64);
    assert_eq!(
        csp_sha256_source(FRAME_BRIDGE_SHA256),
        Ok(BRIDGE_CSP_SOURCE.to_string())
    );
    assert_eq!(
        csp_sha256_source(EMPTY_SHA256_HEX),
        Ok(EMPTY_CSP_SOURCE.to_string())
    );
    assert_eq!(
        csp_sha256_source(HELLO_SHA256_HEX),
        Ok(HELLO_CSP_SOURCE.to_string())
    );
    assert_eq!(
        csp_sha256_source(ALERT_SHA256_HEX),
        Ok(ALERT_CSP_SOURCE.to_string())
    );
}

#[test]
fn known_inline_script_hash_is_single_quoted_in_csp() {
    let body = "<script>alert(1)</script>";
    let document = assemble_scripted_document(DOCUMENT_ID, body).expect("scripted document");
    assert_eq!(
        script_src(&document.csp),
        "'sha256-5hdMDk8NQjJIwHIFtmYOfeCnvX4/G+6fhR2Rb/TrZsg=' \
         'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='"
    );
    assert!(
        !document.csp.contains("''"),
        "CSP sources must not be double quoted"
    );
}

#[test]
fn csp_sha256_source_rejects_malformed_hex() {
    let too_short = &EMPTY_SHA256_HEX[..63];
    let too_long = format!("{EMPTY_SHA256_HEX}0");
    let uppercase = EMPTY_SHA256_HEX.to_uppercase();
    let non_hex = format!("g{}", &EMPTY_SHA256_HEX[1..]);
    let spaced = format!(" {} ", EMPTY_SHA256_HEX);
    for invalid in [
        "",
        "not-a-hash",
        too_short,
        too_long.as_str(),
        uppercase.as_str(),
        non_hex.as_str(),
        spaced.as_str(),
    ] {
        assert_eq!(
            csp_sha256_source(invalid),
            Err(FramePolicyError::InvalidHash),
            "hash: {invalid:?}"
        );
    }
}

#[test]
fn frame_csp_for_bridge_only_is_exact() {
    let csp = frame_csp(&[]).expect("bridge-only CSP");
    assert_eq!(
        csp,
        concat!(
            "default-src 'none'; ",
            "script-src 'sha256-5hdMDk8NQjJIwHIFtmYOfeCnvX4/G+6fhR2Rb/TrZsg='; ",
            "style-src 'unsafe-inline'; ",
            "img-src data:; ",
            "font-src tessik-frame://fonts; ",
            "base-uri 'none'; ",
            "form-action 'none'"
        )
    );
    for token in FORBIDDEN_SCRIPT_SOURCES {
        assert!(
            !script_src(&csp).contains(token),
            "script-src must not contain {token}: {csp}"
        );
    }
    for directive in DENIED_DEFAULT_DIRECTIVES {
        assert!(
            !csp.contains(directive),
            "frame CSP must not emit {directive}: {csp}"
        );
    }
}

#[test]
fn frame_csp_orders_bridge_before_body_script_hashes() {
    let hashes = vec![
        ALERT_SHA256_HEX.to_string(),
        LET_A_B_SHA256_HEX.to_string(),
        CONST_S_SHA256_HEX.to_string(),
    ];
    let csp = frame_csp(&hashes).expect("scripted CSP");
    assert_eq!(
        csp,
        concat!(
            "default-src 'none'; ",
            "script-src 'sha256-5hdMDk8NQjJIwHIFtmYOfeCnvX4/G+6fhR2Rb/TrZsg=' ",
            "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI=' ",
            "'sha256-wZzqGZdDXVLhwqDpGcWPuadJsxcCe6IEECzZ2qHiUtI=' ",
            "'sha256-KL5v6QOdBSbUCADOQoa80xfIDpzq+w2eFNEIWs3Q2RA='; ",
            "style-src 'unsafe-inline'; ",
            "img-src data:; ",
            "font-src tessik-frame://fonts; ",
            "base-uri 'none'; ",
            "form-action 'none'"
        )
    );
}

#[test]
fn frame_csp_deduplicates_sources_preserving_first_seen_order() {
    let hashes = vec![
        ALERT_SHA256_HEX.to_string(),
        ALERT_SHA256_HEX.to_string(),
        FRAME_BRIDGE_SHA256.to_string(),
        LET_A_B_SHA256_HEX.to_string(),
        ALERT_SHA256_HEX.to_string(),
    ];
    let csp = frame_csp(&hashes).expect("deduplicated CSP");
    assert_eq!(
        script_src(&csp),
        "'sha256-5hdMDk8NQjJIwHIFtmYOfeCnvX4/G+6fhR2Rb/TrZsg=' \
         'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI=' \
         'sha256-wZzqGZdDXVLhwqDpGcWPuadJsxcCe6IEECzZ2qHiUtI='"
    );
}

#[test]
fn frame_csp_rejects_any_invalid_body_hash() {
    let hashes = vec![ALERT_SHA256_HEX.to_string(), "not-a-hash".to_string()];
    assert_eq!(frame_csp(&hashes), Err(FramePolicyError::InvalidHash));
}

#[test]
fn parent_app_csp_is_exact_and_strict() {
    let csp = parent_app_csp();
    assert_eq!(
        csp,
        concat!(
            "default-src 'none'; ",
            "script-src 'sha256-5hdMDk8NQjJIwHIFtmYOfeCnvX4/G+6fhR2Rb/TrZsg='; ",
            "style-src 'unsafe-inline'; ",
            "img-src data:; ",
            "font-src tessik-frame://fonts; ",
            "frame-src http://127.0.0.1:*; ",
            "base-uri 'none'; ",
            "form-action 'none'"
        )
    );
    assert_eq!(script_src(&csp), BRIDGE_CSP_SOURCE);
    for token in FORBIDDEN_SCRIPT_SOURCES {
        assert!(
            !script_src(&csp).contains(token),
            "parent script-src must not contain {token}: {csp}"
        );
    }
    assert!(csp.contains("frame-src http://127.0.0.1:*"));
    assert!(!csp.contains("http://127.0.0.1:* http"));
}

#[test]
fn frame_policy_error_is_displayable_error() {
    let error: &dyn Error = &FramePolicyError::InvalidHash;
    assert_eq!(error.to_string(), FramePolicyError::InvalidHash.to_string());
    assert!(!FramePolicyError::InvalidHash.to_string().is_empty());
}

const DOCUMENT_ID: &str = "0190d8f0-0000-7000-8000-000000000101";

fn expected_document(document_id: &str, csp: &str, body: &str) -> String {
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

#[test]
fn host_stylesheet_is_trusted_and_network_free() {
    assert!(!FRAME_HOST_STYLESHEET.is_empty());
    for forbidden in [
        "url(",
        "@import",
        "http:",
        "https:",
        "tessik-frame:",
        "//",
        "</style",
    ] {
        assert!(
            !FRAME_HOST_STYLESHEET.contains(forbidden),
            "host stylesheet must not contain {forbidden:?}"
        );
    }
}

#[test]
fn data_only_document_exact_assembly_and_bridge_pin() {
    let body = "<p>Hello</p><img src=\"data:image/png;base64,AAAA\">";
    let csp = frame_csp(&[]).expect("bridge-only CSP");
    let document = assemble_data_document(DOCUMENT_ID, body).expect("data-only document");
    assert_eq!(
        document,
        AssembledDocument {
            html: expected_document(DOCUMENT_ID, &csp, body),
            csp: csp.clone(),
        }
    );
    assert!(document.html.starts_with("<!DOCTYPE html>\n"));
    assert!(document.html.contains(&format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">"
    )));
    assert!(document.html.contains(&format!(
        "<meta name=\"tessik-document-id\" content=\"{DOCUMENT_ID}\">"
    )));
    assert!(document.html.contains(&format!(
        "<script data-tessik-bridge=\"true\">{FRAME_BRIDGE_SCRIPT}</script>"
    )));
    assert!(document.html.contains(&format!("<body>\n{body}\n</body>")));
}

#[test]
fn data_only_document_keeps_body_bytes_verbatim() {
    let body = "<p>line 1\r\nline 2</p>";
    let document = assemble_data_document(DOCUMENT_ID, body).expect("data-only document");
    assert!(document.html.contains(&format!("<body>\n{body}\n</body>")));
}

#[test]
fn data_only_document_rejects_body_with_inline_scripts() {
    for body in [
        "<p>Hello</p><script>alert(1)</script>",
        "<script type=\"module\">export {}</script>",
    ] {
        assert_eq!(
            assemble_data_document(DOCUMENT_ID, body),
            Err(FramePolicyError::BodyHasScripts),
            "body: {body:?}"
        );
    }
}

#[test]
fn data_only_document_rejects_invalid_card_bodies() {
    for body in [
        "<img src=\"https://example.com/a.png\">",
        "<img src=\"data:image/svg+xml;base64,PHN2Zz4=\">",
        "<script src=\"https://example.com/app.js\"></script>",
    ] {
        assert_eq!(
            assemble_data_document(DOCUMENT_ID, body),
            Err(FramePolicyError::InvalidBody),
            "body: {body:?}"
        );
    }
}

#[test]
fn document_assembly_rejects_invalid_document_ids() {
    let too_long = "a".repeat(129);
    for document_id in [
        "",
        " ",
        "contains space",
        "has\"quote",
        "has'quote",
        "has<tag>",
        "has&amp",
        "../../etc/passwd",
        too_long.as_str(),
    ] {
        assert_eq!(
            assemble_data_document(document_id, "<p>x</p>"),
            Err(FramePolicyError::InvalidDocumentId),
            "document id: {document_id:?}"
        );
        assert_eq!(
            assemble_scripted_document(document_id, "<script>alert(1)</script>"),
            Err(FramePolicyError::InvalidDocumentId),
            "document id: {document_id:?}"
        );
    }
}

#[test]
fn document_assembly_accepts_safe_bounded_document_ids() {
    for document_id in [
        DOCUMENT_ID,
        "card:0190d8f0-0000-7000-8000-000000000101:1",
        "doc_1.v2",
        &"a".repeat(128),
    ] {
        let document = assemble_data_document(document_id, "<p>x</p>").expect("valid document id");
        assert!(document.html.contains(&format!(
            "<meta name=\"tessik-document-id\" content=\"{document_id}\">"
        )));
    }
}

#[test]
fn scripted_document_names_bridge_then_body_hashes_in_order() {
    let body = concat!(
        "<p>Scripted</p>",
        "<script>alert(1)</script>",
        "<script>let a = 1;\nlet b = 2;\n</script>"
    );
    let hashes = vec![ALERT_SHA256_HEX.to_string(), LET_A_B_SHA256_HEX.to_string()];
    let csp = frame_csp(&hashes).expect("scripted CSP");
    assert_eq!(
        script_src(&csp),
        format!("{BRIDGE_CSP_SOURCE} {ALERT_CSP_SOURCE} {LET_A_B_CSP_SOURCE}")
    );
    let document = assemble_scripted_document(DOCUMENT_ID, body).expect("scripted document");
    let held_body = concat!(
        "<p>Scripted</p>",
        "<script type=\"text/x-tessik-held\" data-tessik-held=\"true\" ",
        "data-tessik-original-type=\"\">alert(1)</script>",
        "<script type=\"text/x-tessik-held\" data-tessik-held=\"true\" ",
        "data-tessik-original-type=\"\">let a = 1;\nlet b = 2;\n</script>"
    );
    assert_eq!(
        document,
        AssembledDocument {
            html: expected_document(DOCUMENT_ID, &csp, held_body),
            csp: csp.clone(),
        }
    );
    assert!(document.html.contains(&format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">"
    )));
    assert!(document.html.contains(FRAME_BRIDGE_SCRIPT));
    assert!(document.html.contains(">alert(1)</script>"));
    assert!(document.html.contains(">let a = 1;\nlet b = 2;\n</script>"));
}

#[test]
fn scripted_document_marks_inline_scripts_held_without_changing_text() {
    let body = "<p>Scripted</p><script>alert(1)</script>";
    let document = assemble_scripted_document(DOCUMENT_ID, body).expect("scripted document");
    let expected_body = concat!(
        "<p>Scripted</p>",
        "<script type=\"text/x-tessik-held\" data-tessik-held=\"true\" ",
        "data-tessik-original-type=\"\">alert(1)</script>"
    );
    assert!(
        document
            .html
            .contains(&format!("<body>\n{expected_body}\n</body>")),
        "html: {}",
        document.html
    );
    assert!(script_src(&document.csp).contains(ALERT_CSP_SOURCE));
}

#[test]
fn scripted_document_holds_multiple_scripts_and_leaves_non_executable_blocks_untouched() {
    let body = concat!(
        "<p>Body</p>",
        "<script>let a = 1;\nlet b = 2;\n</script>",
        "<script type=\"module\" id=\"entry\">const s = \"&amp;\";</script>",
        "<script type=\"application/json\">{\"ok\":true}</script>",
        "<script type=\"text/x-tessik-held\">export {}</script>"
    );
    let document = assemble_scripted_document(DOCUMENT_ID, body).expect("scripted document");
    let expected_body = concat!(
        "<p>Body</p>",
        "<script type=\"text/x-tessik-held\" data-tessik-held=\"true\" ",
        "data-tessik-original-type=\"\">let a = 1;\nlet b = 2;\n</script>",
        "<script id=\"entry\" type=\"text/x-tessik-held\" data-tessik-held=\"true\" ",
        "data-tessik-original-type=\"module\">const s = \"&amp;\";</script>",
        "<script type=\"application/json\">{\"ok\":true}</script>",
        "<script type=\"text/x-tessik-held\">export {}</script>"
    );
    assert!(
        document
            .html
            .contains(&format!("<body>\n{expected_body}\n</body>")),
        "html: {}",
        document.html
    );
    assert_eq!(
        script_src(&document.csp),
        format!("{BRIDGE_CSP_SOURCE} {LET_A_B_CSP_SOURCE} {CONST_S_CSP_SOURCE}")
    );
}

#[test]
fn scripted_document_preserves_crlf_script_text_and_hashes_normalized_text() {
    let body = "<p>line\r\n</p><script>line1\r\nline2</script>";
    let document = assemble_scripted_document(DOCUMENT_ID, body).expect("scripted document");
    let expected_body = concat!(
        "<p>line\r\n</p>",
        "<script type=\"text/x-tessik-held\" data-tessik-held=\"true\" ",
        "data-tessik-original-type=\"\">line1\r\nline2</script>"
    );
    assert!(
        document
            .html
            .contains(&format!("<body>\n{expected_body}\n</body>")),
        "html: {}",
        document.html
    );
    assert_eq!(
        script_src(&document.csp),
        format!("{BRIDGE_CSP_SOURCE} {LINE1_LINE2_CSP_SOURCE}")
    );
}

#[test]
fn data_only_document_leaves_non_executable_script_blocks_verbatim() {
    let body = "<p>Note</p><script type=\"application/json\">{\"ok\":true}</script>";
    let document = assemble_data_document(DOCUMENT_ID, body).expect("data-only document");
    assert!(document.html.contains(&format!("<body>\n{body}\n</body>")));
}

#[test]
fn scripted_document_rejects_invalid_card_bodies() {
    assert_eq!(
        assemble_scripted_document(DOCUMENT_ID, "<img src=\"https://example.com/a.png\">"),
        Err(FramePolicyError::InvalidBody)
    );
    assert_eq!(
        assemble_scripted_document(DOCUMENT_ID, "<img src=\"data:text/html;base64,PGgxPg==\">"),
        Err(FramePolicyError::InvalidBody)
    );
}

const BUNDLED_FONTS: &[&str] = &["sans-regular.woff2", "mono.woff2"];

#[test]
fn frame_scheme_runtime_bridge_resolves_get_only_with_nosniff() {
    let response =
        resolve_tessik_frame_request("GET", "tessik-frame://runtime/bridge.js", BUNDLED_FONTS)
            .expect("runtime bridge");
    assert_eq!(
        response,
        FrameSchemeResponse {
            resource: FrameSchemeResource::RuntimeBridge,
            content_type: "text/javascript; charset=utf-8",
            headers: &[("X-Content-Type-Options", "nosniff")],
        }
    );
    assert_eq!(
        response.content_type, FRAME_RUNTIME_CONTENT_TYPE,
        "runtime content type constant must match policy"
    );
    assert_eq!(
        response.headers,
        &[FRAME_HEADER_NOSNIFF],
        "runtime response must carry nosniff only"
    );
    assert!(
        !response
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("Access-Control-Allow-Origin")),
        "runtime response must not set CORS"
    );
}

#[test]
fn frame_scheme_bundled_font_resolves_with_nosniff_and_cors() {
    let response = resolve_tessik_frame_request(
        "GET",
        "tessik-frame://fonts/sans-regular.woff2",
        BUNDLED_FONTS,
    )
    .expect("bundled font");
    assert_eq!(
        response,
        FrameSchemeResponse {
            resource: FrameSchemeResource::BundledFont("sans-regular.woff2".to_string()),
            content_type: "font/woff2",
            headers: &[
                ("X-Content-Type-Options", "nosniff"),
                ("Access-Control-Allow-Origin", "*"),
            ],
        }
    );
    assert_eq!(response.content_type, FRAME_FONT_CONTENT_TYPE);
    assert!(response.headers.contains(&FRAME_HEADER_NOSNIFF));
    assert!(response.headers.contains(&FRAME_HEADER_CORS_ALLOW_ORIGIN));
    assert_eq!(
        FRAME_HEADER_CORS_ALLOW_ORIGIN,
        ("Access-Control-Allow-Origin", "*")
    );
}

#[test]
fn frame_scheme_unknown_bundled_font_is_refused() {
    assert_eq!(
        resolve_tessik_frame_request("GET", "tessik-frame://fonts/unknown.woff2", BUNDLED_FONTS),
        Err(FramePolicyError::FontNotBundled)
    );
    let empty: &[&str] = &[];
    assert_eq!(
        resolve_tessik_frame_request("GET", "tessik-frame://fonts/sans-regular.woff2", empty),
        Err(FramePolicyError::FontNotBundled)
    );
}

#[test]
fn frame_scheme_allows_only_get() {
    for method in [
        "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "get", "",
    ] {
        assert_eq!(
            resolve_tessik_frame_request(method, "tessik-frame://runtime/bridge.js", BUNDLED_FONTS),
            Err(FramePolicyError::DisallowedMethod),
            "method: {method:?}"
        );
        assert_eq!(
            resolve_tessik_frame_request(
                method,
                "tessik-frame://fonts/sans-regular.woff2",
                BUNDLED_FONTS
            ),
            Err(FramePolicyError::DisallowedMethod),
            "method: {method:?}"
        );
    }
}

#[test]
fn frame_scheme_rejects_wrong_or_malformed_urls() {
    let malformed = [
        "",
        "runtime/bridge.js",
        "http://runtime/bridge.js",
        "https://runtime/bridge.js",
        "file:///runtime/bridge.js",
        "tessik-frame:/runtime/bridge.js",
        "TESSIK-FRAME://runtime/bridge.js",
        "tessik-frame://runtime/bridge.js?query=1",
        "tessik-frame://runtime/bridge.js?",
        "tessik-frame://runtime/bridge.js#fragment",
        "tessik-frame://runtime/bridge.js#",
        "tessik-frame://runtime:80/bridge.js",
        "tessik-frame://user@runtime/bridge.js",
        "tessik-frame://runtime\\bridge.js",
        "tessik-frame://fonts/sans%2dregular.woff2",
        "tessik-frame://fonts/%2e%2e/bridge.js",
        "tessik-frame://runtime/./bridge.js",
        "tessik-frame://runtime/../bridge.js",
        "tessik-frame://fonts/../bridge.js",
        "tessik-frame://runtime/bridge.js/..",
        "tessik-frame://runtime/bridge.js\n",
        "tessik-frame:// runtime/bridge.js",
        "tessik-frame://runtime/bridge.js?a=1",
        "tessik-frame://fonts/sans regular.woff2",
    ];
    for url in malformed {
        assert_eq!(
            resolve_tessik_frame_request("GET", url, BUNDLED_FONTS),
            Err(FramePolicyError::InvalidSchemeUrl),
            "url: {url:?}"
        );
    }
}

#[test]
fn frame_scheme_rejects_empty_unknown_and_card_scope_hosts() {
    let forbidden_hosts = [
        "tessik-frame://",
        "tessik-frame:///bridge.js",
        "tessik-frame://unknown/bridge.js",
        "tessik-frame://RUNTIME/bridge.js",
        "tessik-frame://runtime.local/bridge.js",
        "tessik-frame://card-0190d8f0/bridge.js",
        "tessik-frame://card-abc/image.png",
        "tessik-frame://images/a.png",
        "tessik-frame://media/a.png",
        "tessik-frame://logs/a.log",
        "tessik-frame://runtime.example/bridge.js",
    ];
    for url in forbidden_hosts {
        assert_eq!(
            resolve_tessik_frame_request("GET", url, BUNDLED_FONTS),
            Err(FramePolicyError::ForbiddenSchemeHost),
            "url: {url:?}"
        );
    }
}

#[test]
fn frame_scheme_rejects_unknown_runtime_and_font_paths() {
    let unknown_paths = [
        "tessik-frame://runtime",
        "tessik-frame://runtime/",
        "tessik-frame://runtime/bridge.js/",
        "tessik-frame://runtime//bridge.js",
        "tessik-frame://runtime/bridge.js/extra",
        "tessik-frame://runtime/other.js",
        "tessik-frame://runtime/a.woff2",
        "tessik-frame://fonts",
        "tessik-frame://fonts/",
        "tessik-frame://fonts/sans-regular",
        "tessik-frame://fonts/sans-regular.woff",
        "tessik-frame://fonts/sans-regular.svg",
        "tessik-frame://fonts/sans-regular.woff2/extra",
        "tessik-frame://fonts/sub/sans-regular.woff2",
        "tessik-frame://fonts//sans-regular.woff2",
        "tessik-frame://fonts/.woff2",
        "tessik-frame://fonts/Sans-Regular.woff2",
        "tessik-frame://fonts/sans_regular.woff2",
        "tessik-frame://fonts/sans.regular.woff2",
        "tessik-frame://fonts/bridge.js",
    ];
    for url in unknown_paths {
        let result = resolve_tessik_frame_request("GET", url, BUNDLED_FONTS);
        assert_eq!(
            result,
            Err(FramePolicyError::UnknownSchemePath),
            "url: {url:?}"
        );
    }
    let too_long = format!("tessik-frame://fonts/{}.woff2", "a".repeat(65));
    assert_eq!(
        resolve_tessik_frame_request("GET", &too_long, BUNDLED_FONTS),
        Err(FramePolicyError::UnknownSchemePath)
    );
}

#[test]
fn frame_scheme_font_name_charset_and_boundaries() {
    let max_name = "a".repeat(64);
    let max_filename = format!("{max_name}.woff2");
    let fonts = vec![max_filename.clone()];
    let url = format!("tessik-frame://fonts/{max_filename}");
    let response = resolve_tessik_frame_request("GET", &url, &fonts).expect("max length font");
    assert_eq!(
        response.resource,
        FrameSchemeResource::BundledFont(max_filename)
    );

    let fonts = vec!["a-1.woff2".to_string()];
    assert_eq!(
        resolve_tessik_frame_request("GET", "tessik-frame://fonts/a-1.woff2", &fonts)
            .expect("lowercase digits and hyphen font")
            .resource,
        FrameSchemeResource::BundledFont("a-1.woff2".to_string())
    );
}
