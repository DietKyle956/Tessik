use std::fs;
use std::path::PathBuf;

use tessik_contract::{CARD_BODY_MAX_BYTES, CARD_BODY_SCRIPTS_MAX, CardAuthoring};
use tessik_core::{
    CardAuthorScope, CardBodyAnalysis, CardIds, CardValidationError, card_body_script_hashes,
    emit_card, validate_card_body,
};

const PROJECT_ID: &str = "0190d8f0-0000-7000-8000-000000000003";
const CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
const REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000102";
const CREATED_AT_MS: i64 = 1_790_000_000_000;

const SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const SHA256_ALERT: &str = "6e11c72f7cf6bc383152dd16ddd5903aba6bb1c99d6b6639a4bb0b838185fa92";
const SHA256_LET_A_B: &str = "c19cea1997435d52e1c2a0e919c58fb9a749b317027ba204102cd9daa1e252d2";
const SHA256_CONST_S: &str = "28be6fe9039d0526d40800ce4286bcd317c80e9ceafb0d9e14d1085acdd0d910";
const SHA256_SCRIPTX: &str = "e907603e00699a8b4763327a6dd452bb0e7b45e47c1fa8ca9eff2587d914d458";
const SHA256_DOUBLE_ESCAPED: &str =
    "62a5af0af52ad97544107d57c1afb5042dfc03e5d279d4e93120b1a3a5c5f369";
const SHA256_RAW_BODY: &str = "016aa6f090d74a79cf643b8b247ff7431e81490339d8325293275e4e8f4d4017";
const SHA256_LET_A_ONE_LF: &str =
    "d86a8182a3f3e922032f8b96c623e78575d1af85430733e9eb468e3023ae3815";
const SHA256_LINE1_LINE2: &str = "683376e290829b482c2655745caffa7a1dccfa10afaa62dac2b42dd6c68d0f83";
const SHA256_LINE1_LINE2_LF: &str =
    "2751a3a2f303ad21752038085e2b8c5f98ecff61a2e4ebbd43506a941725be80";
const SHA256_PADDED_LINES: &str =
    "74612e79796dee58f5af59bfb2664068cbcefb8f61f3a9f834c47f5812a3b1cd";
const SHA256_NEWLINE_PADDED: &str =
    "7f74932615db8ed4c0bb216f24cdbee1031170f5e587b81aad61eb0058ddccba";
const SHA256_LET_X_LT: &str = "b048730d2aa8bef9e77d6a866c7056e4d934d4d14954a67759f8d5e008b6a274";
const SHA256_VOID_ZERO: &str = "4f56045c295617d094843daf46a0b666472d5613d232b9fe302224248ed4d362";
const SHA256_SPLIT_SCRIPT: &str =
    "f314e8ca7e50b383c75d99e1543b49d17c7ef4927904b527913bbf39b26c5a87";
// SHA-256 of `<!--<script>var a=1;-->x`, computed independently with sha256sum.
const SHA256_DOUBLE_ESCAPED_DASH_DASH_CLOSE: &str =
    "542c6d85ba3da101b141b1d9b32ae90861d3db31b0271e8989612b428df8aa3a";
// SHA-256 of `<!--<script/>a</script>b-->`, computed independently with sha256sum.
const SHA256_DOUBLE_ESCAPED_SLASH: &str =
    "dbf5eb6c7b402d4f00fd1ad59893452e1420e28f29347ff0d7c5ab011f15c048";
// SHA-256 of `<!--<script><script></script>-->`, computed independently with sha256sum.
const SHA256_DOUBLE_ESCAPED_NESTED_SCRIPT: &str =
    "4a8faa946808217e3bca342507c1a9dc1dc46e8f40ca16e9b0a18311b0437398";

fn assert_body_error(body: &str, expected: CardValidationError) {
    assert_eq!(
        validate_card_body(body).map(|analysis| analysis.script_hashes),
        Err(expected),
        "body: {body:?}"
    );
    assert_eq!(
        card_body_script_hashes(body),
        Err(expected),
        "convenience seam body: {body:?}"
    );
}

#[test]
fn accepts_inline_raster_data_images_and_hashes_inline_scripts() {
    let body = concat!(
        "<p>Hello</p>",
        "<img src=\"data:image/png;base64,AAAA\">",
        "<img src=\"data:IMAGE/JPEG;charset=utf-8;base64,BBBB\">",
        "<img srcset=\"data:image/gif;base64,CCCC 1x, data:image/webp;base64,DDDD 2x\">",
        "<style>body{background:url(data:image/png;base64,EEEE)}</style>",
        "<script>alert(1)</script>",
        "<script type=\"text/javascript; charset=utf-8\">let a = 1;\nlet b = 2;\n</script>",
        "<script type=\"module\">const s = \"&amp;\";</script>",
        "<script type=\"application/json\">{\"no\":1}</script>",
        "<a href=\"https://example.com\">link</a>"
    );

    let analysis = validate_card_body(body).expect("valid body");
    assert_eq!(
        analysis,
        CardBodyAnalysis {
            script_hashes: vec![
                SHA256_ALERT.to_string(),
                SHA256_LET_A_B.to_string(),
                SHA256_CONST_S.to_string(),
            ],
        }
    );
    assert_eq!(
        card_body_script_hashes(body).expect("valid body"),
        analysis.script_hashes
    );
}

#[test]
fn accepts_allowed_raster_data_media_essences_and_parameters() {
    let cases = [
        "<img src=\"data:image/png;base64,AAAA\">",
        "<img src=\"data:image/jpeg,raw\">",
        "<img src=\"data:image/GIF;base64,AAAA\">",
        "<img src=\"data:image/webp;charset=utf-8;base64,AAAA\">",
        "<img src=\"data:image/png;foo=bar;base64,AAAA\">",
        "<img srcset=\"data:image/png;base64,AAA,BBB 1x, data:image/webp;base64,CCC 2x\">",
        "<div style=\"background:url(data:image/gif;base64,AAAA)\"></div>",
        "<div style=\"background-image:image-set(url(data:image/png;base64,AAAA) 1x, 'data:image/webp;base64,BBBB' 2x)\"></div>",
        "<div style=\"background-image:image-set(url(data:image/png;base64,AAAA) 1x type(&quot;image/png&quot;))\"></div>",
        "<svg><image href=\"data:image/png;base64,AAAA\"/></svg>",
        "<svg><use xlink:href=\"data:image/webp;base64,AAAA\"/></svg>",
        "<svg><feImage href=\"data:image/jpeg;base64,AAAA\"/></svg>",
        "<link rel=\"icon\" href=\"data:image/png;base64,AAAA\">",
        "<link rel=\"preload\" as=\"image\" imagesrcset=\"data:image/png;base64,AAAA 1x\">",
        "<a href=\"https://example.com\">external navigation</a>",
        "<svg><style>rect{fill:red}</style></svg>",
    ];
    for body in cases {
        let analysis = validate_card_body(body)
            .unwrap_or_else(|error| panic!("body must be accepted: {body:?}: {error}"));
        assert!(analysis.script_hashes.is_empty(), "body: {body:?}");
    }

    assert_body_error(
        "<img src=\"data:IMAGE/JPG\">",
        CardValidationError::BodyMediaNotAllowed,
    );
}

#[test]
fn disallowed_data_media_types_are_refused() {
    let cases = [
        "<img src=\"data:image/svg+xml;base64,PHN2Zz4=\">",
        "<img src=\"data:image/svg+xml,<svg></svg>\">",
        "<img src=\"data:text/html;base64,PGgxPg==\">",
        "<img src=\"data:application/xml;base64,PHhtbC8+\">",
        "<embed src=\"data:application/pdf;base64,JVBERi0=\">",
        "<audio src=\"data:audio/mpeg;base64,SUQz\"></audio>",
        "<video src=\"data:video/mp4;base64,AAAA\"></video>",
        "<style>@font-face{src:url(data:font/woff2;base64,d09GMg==)}</style>",
        "<img src=\"data:image/jpg;base64,AAAA\">",
        "<img src=\"data:image/x-icon;base64,AAAA\">",
        "<img src=\"data:image/png\">",
        "<img src=\"data:\">",
        "<img src=\"data:,hello\">",
        "<img src=\"data:;base64,AAAA\">",
        "<img srcset=\"data:image/png;base64,AAAA 1x, data:image/svg+xml;base64,BBBB 2x\">",
        "<style>body{background:url('data:image/svg+xml;base64,BBBB')}</style>",
        "<div style=\"background:url(data:image/svg+xml;base64,BBBB)\"></div>",
        "<svg><image href=\"data:image/svg+xml;base64,BBBB\"/></svg>",
        "<svg><use xlink:href=\"data:image/svg+xml;base64,BBBB\"/></svg>",
        "<svg><feImage xlink:href=\"data:image/svg+xml;base64,BBBB\"/></svg>",
        "<div style=\"background-image:image-set(url('data:image/svg+xml;base64,BBBB') 1x)\"></div>",
        "<style>@import url(data:text/css;base64,AAAA);</style>",
    ];
    for body in cases {
        assert_body_error(body, CardValidationError::BodyMediaNotAllowed);
    }
}

#[test]
fn external_media_and_resource_references_are_refused() {
    let cases = [
        "<img src=\"https://example.com/a.png\">",
        "<img src=\"//example.com/a.png\">",
        "<img src=\"/assets/a.png\">",
        "<img src=\"a.png\">",
        "<IMG SRC=\"https://example.com/a.png\">",
        "<img srcset=\"https://example.com/a.png 1x\">",
        "<picture><source srcset=\"https://example.com/a.png 2x\"></picture>",
        "<source src=\"https://example.com/a.mp3\">",
        "<video src=\"https://example.com/a.mp4\"></video>",
        "<video poster=\"https://example.com/a.png\"></video>",
        "<audio src=\"https://example.com/a.mp3\"></audio>",
        "<track src=\"https://example.com/a.vtt\">",
        "<embed src=\"https://example.com/a.pdf\">",
        "<object data=\"https://example.com/a.pdf\"></object>",
        "<iframe src=\"https://example.com/\"></iframe>",
        "<frame src=\"https://example.com/\">",
        "<input type=\"image\" src=\"https://example.com/a.png\">",
        "<link rel=\"stylesheet\" href=\"https://example.com/a.css\">",
        "<base href=\"https://example.com/\">",
        "<body background=\"https://example.com/a.png\"></body>",
        "<table background=\"https://example.com/a.png\"></table>",
        "<div style=\"background:url(https://example.com/a.png)\"></div>",
        "<style>body{background:url(https://example.com/a.png)}</style>",
        "<style>@import url(\"https://example.com/a.css\");</style>",
        "<style>@import \"https://example.com/a.css\";</style>",
        "<div style=\"background-image:image-set(url(https://example.com/a.png) 1x, url(data:image/png;base64,AAAA) 2x)\"></div>",
        "<div style='background-image:image-set(\"https://example.com/a.png\" 1x)'></div>",
        "<div style=\"background:url('//example.com/a.png')\"></div>",
        "<svg><image href=\"https://example.com/a.png\"/></svg>",
        "<svg><use xlink:href=\"https://example.com/sprite.svg#icon\"/></svg>",
        "<svg><feImage href=\"https://example.com/a.png\"/></svg>",
        "<script src=\"https://example.com/app.js\"></script>",
        "<script src=\"rel.js\" type=\"module\"></script>",
        "<script type=\"text/javascript\" src=\"https://example.com/app.js\">alert(1)</script>",
        "<img src=\"data:image/png;base64,AAAA\" src=\"https://example.com/a.png\">",
        "<img src=\"\">",
        "<meta http-equiv=\"refresh\" content=\"0;url=https://example.com/\">",
        "<meta http-equiv=\"  REFRESH  \" content=\"0\">",
        "<META HTTP-EQUIV=\"Refresh\" content=\"0\">",
        "<iframe srcdoc=\"<img src=https://example.com/a.png>\"></iframe>",
        "<iframe srcdoc=\"<p>benign</p>\"></iframe>",
        "<div srcdoc=\"benign\"></div>",
        "<svg><style><img src=\"https://example.com/a.png\"></style></svg>",
        "<svg><g><style><img src=\"https://example.com/a.png\"></style></g></svg>",
        "<svg><style>@import url(https://example.com/a.css);</style></svg>",
        "<math><style><img src=\"https://example.com/a.png\"></style></math>",
        "<link rel=\"preload\" as=\"image\" imagesrcset=\"https://example.com/a.png 1x\">",
        "<svg><title><img src=\"https://example.com/a.png\"></title></svg>",
        "<svg><textarea><img src=\"https://example.com/a.png\"></textarea></svg>",
        "<svg><script><img src=\"https://example.com/a.png\"></script></svg>",
        "<svg><script/><img src=\"https://example.com/a.png\">",
    ];
    for body in cases {
        assert_body_error(body, CardValidationError::ExternalBodyReference);
    }
}

#[test]
fn svg_presentation_attributes_validate_url_references() {
    let external = [
        "<svg><rect fill=\"url(https://example.com/paint.svg)\"/></svg>",
        "<svg><rect stroke=\"url(https://example.com/paint.svg)\"/></svg>",
        "<svg><rect mask=\"url(https://example.com/mask.svg#m)\"/></svg>",
        "<svg><rect clip-path=\"url(https://example.com/clip.svg#c)\"/></svg>",
        "<svg><rect filter=\"url(https://example.com/filter.svg#f)\"/></svg>",
        "<svg><path marker-start=\"url(https://example.com/m.svg#s)\"/></svg>",
        "<svg><path marker-mid=\"url(https://example.com/m.svg#m)\"/></svg>",
        "<svg><path marker-end=\"url(https://example.com/m.svg#e)\"/></svg>",
        "<svg><path marker=\"url(https://example.com/m.svg#x)\"/></svg>",
        "<svg><rect cursor=\"url(https://example.com/c.cur)\"/></svg>",
        "<div fill=\"url(https://example.com/paint.svg)\"></div>",
    ];
    for body in external {
        assert_body_error(body, CardValidationError::ExternalBodyReference);
    }

    let benign = [
        "<svg><rect fill=\"red\"/></svg>",
        "<svg><rect stroke=\"blue\"/></svg>",
        "<svg><rect fill=\"url(data:image/png;base64,AAAA)\"/></svg>",
        "<svg><rect stroke=\"url(data:image/gif;base64,AAAA)\"/></svg>",
        "<svg><rect mask=\"url(data:image/webp;base64,AAAA)\"/></svg>",
        "<svg><rect clip-path=\"url(data:image/jpeg;base64,AAAA)\"/></svg>",
        "<svg><rect filter=\"url(data:image/png;base64,AAAA)\"/></svg>",
        "<svg><path cursor=\"default\"/></svg>",
    ];
    for body in benign {
        assert!(validate_card_body(body).is_ok(), "body: {body:?}");
    }
}

#[test]
fn srcset_url_collection_stops_at_ascii_whitespace_not_commas() {
    // WHATWG "parse a srcset attribute" step 6 collects a URL as a sequence of
    // non-ASCII-whitespace code points, so a comma without whitespace remains
    // inside a single candidate URL (step 8 strips only trailing commas).
    assert!(
        validate_card_body("<img srcset=\"data:image/png;base64,AAAA,https://example.com/a.png\">")
            .is_ok()
    );
    assert_body_error(
        "<img srcset=\"data:image/png;base64,AAAA, https://example.com/a.png\">",
        CardValidationError::ExternalBodyReference,
    );
}

#[test]
fn html_entity_and_css_escape_bypasses_fail_closed() {
    let disallowed = [
        "<img src=\"data&colon;image/svg+xml;base64,AAAA\">",
        "<img src=\"&#100;ata:image/svg+xml;base64,AAAA\">",
        "<img src=\"&#x64;ata:image/svg+xml;base64,AAAA\">",
        "<img src=\"data&#58;text/html,<h1>\">",
        "<img src=\"data&colon image/svg+xml;base64,AAAA\">",
        "<div style=\"background:url(&#100;ata:image/svg+xml;base64,AAAA)\"></div>",
        "<style>body{background:url(data\\3a image/svg+xml;base64,AAAA)}</style>",
        "<style>body{background:u\\72l(data:image/svg+xml;base64,AAAA)}</style>",
        "<style>body{background:url(/*comment*/ \"data:image/svg+xml;base64,AAAA\")}</style>",
        "<div style=\"background:url(&quot;data:image/svg+xml;base64,AAAA&quot;)\"></div>",
        "<div style=\"background:url(dat\\61 :image/svg+xml;base64,AAAA)\"></div>",
        "<style>body{background:url(\"data\\3a image/svg+xml;base64,AAAA\")}</style>",
        "<style>@font-face{src:url(data\\3a text/css;base64,AAAA)}</style>",
    ];
    for body in disallowed {
        assert_body_error(body, CardValidationError::BodyMediaNotAllowed);
    }

    assert!(validate_card_body("<!-- comment --><img src=\"data:image/png;base64,AAAA\">").is_ok());
    assert_body_error(
        "<!--><img src=\"https://example.com/a.png\">",
        CardValidationError::ExternalBodyReference,
    );
    assert_body_error(
        "<!---><img src=\"https://example.com/a.png\">",
        CardValidationError::ExternalBodyReference,
    );
    assert_body_error(
        "<!-- --!><img src=\"https://example.com/a.png\">",
        CardValidationError::ExternalBodyReference,
    );

    let external = [
        "<style>@im\\70 ort \"https://example.com/a.css\";</style>",
        "<style>@import/*comment*/ \"https://example.com/a.css\";</style>",
        "<style>body{background:u\\72l(https://example.com/a.png)}</style>",
        "<div style=\"background:url(&sol;&sol;example.com/a.png)\"></div>",
        "<div style=\"background:url(http\\3a //example.com/a.png)\"></div>",
    ];
    for body in external {
        assert_body_error(body, CardValidationError::ExternalBodyReference);
    }

    assert!(validate_card_body("<img src=\"&#x64;ata:image/png;base64,AAAA\">").is_ok());
    assert!(validate_card_body("<img src=\"data&colon;image/png;base64,AAAA\">").is_ok());
    assert!(
        validate_card_body("<style>body{background:url(data\\3a image/png;base64,AAAA)}</style>")
            .is_ok()
    );
}

#[test]
fn body_size_cap_uses_utf8_bytes() {
    let max_ascii = "a".repeat(CARD_BODY_MAX_BYTES);
    assert_eq!(max_ascii.len(), CARD_BODY_MAX_BYTES);
    assert!(validate_card_body(&max_ascii).is_ok());

    let over_ascii = "a".repeat(CARD_BODY_MAX_BYTES + 1);
    assert_body_error(&over_ascii, CardValidationError::BodyTooLong);

    let max_multibyte = "é".repeat(CARD_BODY_MAX_BYTES / 2);
    assert_eq!(max_multibyte.len(), CARD_BODY_MAX_BYTES);
    assert!(validate_card_body(&max_multibyte).is_ok());

    let over_multibyte = format!("{max_multibyte}a");
    assert_eq!(over_multibyte.len(), CARD_BODY_MAX_BYTES + 1);
    assert_body_error(&over_multibyte, CardValidationError::BodyTooLong);
}

#[test]
fn script_cap_allows_32_and_refuses_33_executable_inline_scripts() {
    let script32 = "<script>void 0;</script>".repeat(CARD_BODY_SCRIPTS_MAX);
    let analysis = validate_card_body(&script32).expect("32 scripts are allowed");
    assert_eq!(analysis.script_hashes.len(), CARD_BODY_SCRIPTS_MAX);
    assert!(
        analysis
            .script_hashes
            .iter()
            .all(|hash| hash == SHA256_VOID_ZERO)
    );

    let script33 = "<script>void 0;</script>".repeat(CARD_BODY_SCRIPTS_MAX + 1);
    assert_body_error(&script33, CardValidationError::TooManyBodyScripts);

    let mut with_non_js = script32;
    with_non_js.push_str("<script type=\"application/json\">{\"a\":1}</script>");
    with_non_js.push_str("<script type=\"text/plain\">not code</script>");
    let analysis = validate_card_body(&with_non_js).expect("non-JS blocks do not count");
    assert_eq!(analysis.script_hashes.len(), CARD_BODY_SCRIPTS_MAX);
}

#[test]
fn script_type_detection_selects_only_javascript_and_module() {
    let javascript_types = [
        "",
        " ",
        "text/javascript",
        "TEXT/JAVASCRIPT",
        "text/javascript; charset=utf-8",
        "text/javascript;version=1.8",
        "application/javascript",
        "application/ecmascript",
        "application/x-ecmascript",
        "application/x-javascript",
        "text/ecmascript",
        "text/javascript1.0",
        "text/javascript1.5",
        "text/jscript",
        "text/livescript",
        "text/x-ecmascript",
        "text/x-javascript",
        " module ",
        "MODULE",
    ];
    for script_type in javascript_types {
        let body = format!("<script type=\"{script_type}\">alert(1)</script>");
        assert_eq!(
            validate_card_body(&body)
                .unwrap_or_else(|error| panic!("type {script_type:?}: {error}"))
                .script_hashes,
            vec![SHA256_ALERT.to_string()],
            "type: {script_type:?}"
        );
    }
    assert_eq!(
        validate_card_body("<script type>alert(1)</script>")
            .expect("boolean empty type is classic JS")
            .script_hashes,
        vec![SHA256_ALERT.to_string()]
    );
    assert_eq!(
        validate_card_body("<script>alert(1)</script>")
            .expect("absent type is classic JS")
            .script_hashes,
        vec![SHA256_ALERT.to_string()]
    );

    let non_javascript_types = [
        "application/json",
        "application/ld+json",
        "text/plain",
        "text/template",
        "text/html",
        "importmap",
        "speculationrules",
        "data-block",
        "application/octet-stream",
    ];
    for script_type in non_javascript_types {
        let body = format!("<script type=\"{script_type}\">alert(1)</script>");
        let analysis = validate_card_body(&body)
            .unwrap_or_else(|error| panic!("type {script_type:?}: {error}"));
        assert!(
            analysis.script_hashes.is_empty(),
            "non-JS type must not be hashed: {script_type:?}"
        );
    }
}

#[test]
fn event_handlers_dynamic_scripts_and_eval_do_not_add_hashes() {
    let body = concat!(
        "<button onclick=\"alert(1)\" onmouseover=\"eval('alert(1)')\">x</button>",
        "<script>alert(1)</script>",
        "<script>eval('alert(1)')</script>",
        "<script>document.write('<script>alert(2)<' + '/script>')</script>"
    );
    let hashes = card_body_script_hashes(body).expect("valid static scripts");
    assert_eq!(hashes.len(), 3);
    assert_eq!(hashes[0], SHA256_ALERT);
    assert_ne!(hashes[1], SHA256_ALERT);
    assert_ne!(hashes[2], SHA256_ALERT);

    let only_handler = validate_card_body("<div onclick=\"alert(1)\" onload=\"eval('x')\">x</div>")
        .expect("event handlers are not hashed or rejected");
    assert!(only_handler.script_hashes.is_empty());
}

#[test]
fn script_text_is_newline_normalized_and_not_trimmed_or_entity_decoded() {
    let crlf = "<script>line1\r\nline2</script>";
    assert_eq!(
        card_body_script_hashes(crlf).expect("valid"),
        vec![SHA256_LINE1_LINE2.to_string()]
    );

    let lone_cr = "<script>line1\rline2</script>";
    assert_eq!(
        card_body_script_hashes(lone_cr).expect("valid"),
        vec![SHA256_LINE1_LINE2.to_string()]
    );

    let with_lf = "<script>line1\nline2\n</script>";
    assert_eq!(
        card_body_script_hashes(with_lf).expect("valid"),
        vec![SHA256_LINE1_LINE2_LF.to_string()]
    );

    let padded = "<script> line1\nline2 </script>";
    assert_eq!(
        card_body_script_hashes(padded).expect("valid"),
        vec![SHA256_PADDED_LINES.to_string()]
    );

    let newline_padded = "<script>\nline1\nline2\n</script>";
    assert_eq!(
        card_body_script_hashes(newline_padded).expect("valid"),
        vec![SHA256_NEWLINE_PADDED.to_string()]
    );

    let entities_in_script = "<script>const s = \"&amp;\";</script>";
    assert_eq!(
        card_body_script_hashes(entities_in_script).expect("valid"),
        vec![SHA256_CONST_S.to_string()]
    );

    let empty = validate_card_body("<script></script>").expect("empty script is executable");
    assert_eq!(empty.script_hashes, vec![SHA256_EMPTY.to_string()]);

    let duplicates = "<script>alert(1)</script><script>alert(1)</script>";
    assert_eq!(
        card_body_script_hashes(duplicates).expect("valid"),
        vec![SHA256_ALERT.to_string(), SHA256_ALERT.to_string()]
    );
}

#[test]
fn script_raw_text_closing_rules_follow_browser_tokenizer() {
    let mismatched_end = "<script>var x = \"</scriptx>\";</script>";
    assert_eq!(
        card_body_script_hashes(mismatched_end).expect("valid"),
        vec![SHA256_SCRIPTX.to_string()]
    );

    let uppercase = "<SCRIPT>alert(1)</SCRIPT >";
    assert_eq!(
        card_body_script_hashes(uppercase).expect("valid"),
        vec![SHA256_ALERT.to_string()]
    );

    let end_tag_with_attrs = "<script>alert(1)</script foo=\"bar\">";
    assert_eq!(
        card_body_script_hashes(end_tag_with_attrs).expect("valid"),
        vec![SHA256_ALERT.to_string()]
    );

    let double_escaped = "<script><!--<script></script>--></script>";
    assert_eq!(
        card_body_script_hashes(double_escaped).expect("valid"),
        vec![SHA256_DOUBLE_ESCAPED.to_string()]
    );

    // WHATWG HTML "Script data double escaped dash dash state": a U+003E
    // (`>`) after two dashes switches back to script data state, so the first
    // `</script>` closes the element.
    let double_escaped_dash_dash_close = "<script><!--<script>var a=1;-->x</script>more</script>";
    assert_eq!(
        card_body_script_hashes(double_escaped_dash_dash_close).expect("valid"),
        vec![SHA256_DOUBLE_ESCAPED_DASH_DASH_CLOSE.to_string()]
    );

    let double_escaped_then_second_script =
        "<script><!--<script>x</script></script><script>alert(1)</script>";
    let hashes = card_body_script_hashes(double_escaped_then_second_script).expect("valid");
    assert_eq!(hashes.len(), 2);
    assert_eq!(hashes[1], SHA256_ALERT);

    // WHATWG HTML "Script data double escape start state": the tag-name
    // delimiter set includes tab, LF, FF, space, U+002F SOLIDUS (`/`), and
    // U+003E GREATER-THAN SIGN (`>`), so `<script/>` enters double escaped
    // state and the first `</script>` only returns to escaped state.
    let double_escaped_slash = "<script><!--<script/>a</script>b--></script>";
    assert_eq!(
        card_body_script_hashes(double_escaped_slash).expect("valid"),
        vec![SHA256_DOUBLE_ESCAPED_SLASH.to_string()]
    );

    // WHATWG HTML "Script data double escaped less-than sign state": only
    // U+002F SOLIDUS (`/`) transitions to the double escape end state; ASCII
    // alpha is reconsumed in the script data double escaped state. So the
    // second `<script>` does not re-enter the escape start state, the first
    // `</script>` returns to escaped state without closing, `-->` returns to
    // script data state, and the final `</script>` closes the element.
    let double_escaped_nested_script = "<script><!--<script><script></script>--></script>";
    assert_eq!(
        card_body_script_hashes(double_escaped_nested_script).expect("valid"),
        vec![SHA256_DOUBLE_ESCAPED_NESTED_SCRIPT.to_string()]
    );

    let less_than_in_js = "<script>let x = a < b;</script>";
    assert_eq!(
        card_body_script_hashes(less_than_in_js).expect("valid"),
        vec![SHA256_LET_X_LT.to_string()]
    );

    let close_inside_string = "<script>const s = \"</script>\";</script>";
    let hashes = card_body_script_hashes(close_inside_string).expect("valid");
    assert_eq!(hashes, vec![SHA256_SPLIT_SCRIPT.to_string()]);
}

#[test]
fn script_inside_foreign_title_is_hashed() {
    assert_eq!(
        card_body_script_hashes("<svg><title><script>alert(1)</script></title></svg>")
            .expect("valid foreign script"),
        vec![SHA256_ALERT.to_string()]
    );
}

#[test]
fn valid_media_script_fixture_body_passes_policy() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures/card_revision_media_scripts.json");
    let raw = fs::read_to_string(path).expect("valid media/script fixture must exist");
    let fixture: serde_json::Value =
        serde_json::from_str(&raw).expect("fixture must be valid JSON");
    let body = fixture["body"].as_str().expect("fixture carries a body");
    assert_eq!(
        card_body_script_hashes(body).expect("fixture body must pass policy"),
        vec![
            "ea610f19adfb11a8a6dd69436d87fd22d345b66edafabd5cf6e175ac48b94c54".to_string(),
            "a158c411b58eb731e43e1c4e05b00be95ae0db3e43a9cce1a496cdd61ab7f9c9".to_string(),
        ]
    );
}

#[test]
fn emit_card_stores_verbatim_body_and_hashes_raw_authored_bytes() {
    let body = "<p>hi</p>\r\n<script>let a=1;\r\n</script>";
    assert_eq!(
        validate_card_body(body).unwrap().script_hashes,
        vec![SHA256_LET_A_ONE_LF.to_string()]
    );
    assert_eq!(
        card_body_script_hashes(body).unwrap(),
        vec![SHA256_LET_A_ONE_LF.to_string()]
    );

    let authoring = CardAuthoring {
        project_id: Some(PROJECT_ID.to_string()),
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Verbatim body".to_string(),
        body: body.to_string(),
        actions: Vec::new(),
        evidence: None,
    };
    let emitted = emit_card(
        &CardAuthorScope::Host,
        &authoring,
        CardIds {
            card_id: CARD_ID.to_string(),
            revision_id: REVISION_ID.to_string(),
        },
        CREATED_AT_MS,
    )
    .expect("valid card emits");

    assert_eq!(emitted.revision.body, body);
    assert_eq!(emitted.revision.sha256, SHA256_RAW_BODY);

    let mut invalid = authoring.clone();
    invalid.body = "<img src=\"https://example.com/a.png\">".to_string();
    assert_eq!(
        emit_card(
            &CardAuthorScope::Host,
            &invalid,
            CardIds {
                card_id: CARD_ID.to_string(),
                revision_id: REVISION_ID.to_string(),
            },
            CREATED_AT_MS,
        )
        .unwrap_err(),
        CardValidationError::ExternalBodyReference
    );
}
