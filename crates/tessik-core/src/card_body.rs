//! Card body policy: inline media allowlist and inline script hashing.
//!
//! Card bodies render verbatim in an opaque sandbox whose CSP names only
//! hash-pinned inline scripts and raster `data:` images. This module enforces
//! that policy before a body is stored and exposes the same script hashes for
//! later revision updates. It is deliberately a closed, fail-closed parser:
//! anything that is not an allowed inline raster data URL is refused.

use tessik_contract::{CARD_BODY_MAX_BYTES, CARD_BODY_SCRIPTS_MAX};

use crate::card::{CardValidationError, sha256_hex};

/// Result of validating a Card body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardBodyAnalysis {
    /// SHA-256 hashes of static inline JavaScript scripts, in document order.
    pub script_hashes: Vec<String>,
}

/// Validate a Card body against the size, media, and script policies.
pub fn validate_card_body(body: &str) -> Result<CardBodyAnalysis, CardValidationError> {
    if body.len() > CARD_BODY_MAX_BYTES {
        return Err(CardValidationError::BodyTooLong);
    }

    // HTML input preprocessing normalizes CRLF and lone CR to LF before
    // tokenization. The authored body itself is stored verbatim elsewhere.
    let normalized = normalize_newlines(body);
    let mut validator = BodyValidator {
        script_hashes: Vec::new(),
    };
    validator.scan_document(&normalized)?;
    Ok(CardBodyAnalysis {
        script_hashes: validator.script_hashes,
    })
}

/// Validate a Card body and return its inline script hashes.
pub fn card_body_script_hashes(body: &str) -> Result<Vec<String>, CardValidationError> {
    Ok(validate_card_body(body)?.script_hashes)
}

fn normalize_newlines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

struct BodyValidator {
    script_hashes: Vec<String>,
}

impl BodyValidator {
    fn scan_document(&mut self, input: &str) -> Result<(), CardValidationError> {
        let bytes = input.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut foreign_stack: Vec<String> = Vec::new();

        while i < len {
            if bytes[i] != b'<' {
                i += 1;
                continue;
            }
            if i + 1 >= len {
                break;
            }

            match bytes[i + 1] {
                b'!' => {
                    if input[i..].starts_with("<!--") {
                        let after = i + 4;
                        if bytes.get(after) == Some(&b'>') {
                            i = after + 1;
                            continue;
                        }
                        if input[after..].starts_with("->") {
                            i = after + 2;
                            continue;
                        }
                        let rest = &input[after..];
                        let normal = rest.find("-->").map(|pos| (pos, 3usize));
                        let bang = rest.find("--!>").map(|pos| (pos, 4usize));
                        let close = match (normal, bang) {
                            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
                            (Some(a), None) => Some(a),
                            (None, Some(b)) => Some(b),
                            (None, None) => None,
                        };
                        if let Some((pos, width)) = close {
                            i = after + pos + width;
                        } else {
                            break;
                        }
                    } else if let Some(pos) = input[i + 2..].find('>') {
                        i = i + 2 + pos + 1;
                    } else {
                        break;
                    }
                }
                b'?' => {
                    if let Some(pos) = input[i + 2..].find('>') {
                        i = i + 2 + pos + 1;
                    } else {
                        break;
                    }
                }
                b'/' => {
                    if i + 2 < len && bytes[i + 2].is_ascii_alphabetic() {
                        let (name, after) = skip_end_tag(input, i);
                        if let Some(pos) = foreign_stack.iter().rposition(|open| open == &name) {
                            foreign_stack.truncate(pos);
                        }
                        i = after;
                    } else if let Some(pos) = input[i + 2..].find('>') {
                        i = i + 2 + pos + 1;
                    } else {
                        break;
                    }
                }
                next if next.is_ascii_alphabetic() => {
                    let (tag, attrs, after_tag, self_closing) = parse_start_tag(input, i);
                    self.validate_tag_attributes(&tag, &attrs)?;

                    let in_foreign = !foreign_stack.is_empty();
                    if matches!(tag.as_str(), "svg" | "math") && !self_closing {
                        foreign_stack.push(tag.clone());
                    }

                    match tag.as_str() {
                        // WHATWG HTML "in foreign content": a script start tag in
                        // SVG/MathML inserts a foreign element without entering the
                        // script data tokenizer state, so its contents are markup.
                        "script" if in_foreign => {
                            if !self_closing && script_type_is_javascript(&attrs) {
                                let (content_end, _) =
                                    find_raw_text_end(input, after_tag, "script");
                                if self.script_hashes.len() >= CARD_BODY_SCRIPTS_MAX {
                                    return Err(CardValidationError::TooManyBodyScripts);
                                }
                                let text = &input[after_tag..content_end];
                                self.script_hashes.push(sha256_hex(text));
                            }
                            i = after_tag;
                        }
                        "script" => {
                            let executable = script_type_is_javascript(&attrs);
                            let (content_end, after_script) = scan_script_data(input, after_tag);
                            if executable {
                                if self.script_hashes.len() >= CARD_BODY_SCRIPTS_MAX {
                                    return Err(CardValidationError::TooManyBodyScripts);
                                }
                                let text = &input[after_tag..content_end];
                                self.script_hashes.push(sha256_hex(text));
                            }
                            i = after_script;
                        }
                        "style" => {
                            if in_foreign {
                                if self_closing {
                                    i = after_tag;
                                } else {
                                    let (content_end, after_style) =
                                        find_raw_text_end(input, after_tag, "style");
                                    let content = &input[after_tag..content_end];
                                    if contains_html_markup_marker(content) {
                                        return Err(CardValidationError::ExternalBodyReference);
                                    }
                                    validate_css(content)?;
                                    i = after_style;
                                }
                            } else {
                                let (content_end, after_style) =
                                    find_raw_text_end(input, after_tag, "style");
                                validate_css(&input[after_tag..content_end])?;
                                i = after_style;
                            }
                        }
                        "textarea" | "title" | "xmp" | "iframe" | "noembed" | "noframes"
                        | "noscript"
                            if !in_foreign =>
                        {
                            let (_, after_raw) = find_raw_text_end(input, after_tag, &tag);
                            i = after_raw;
                        }
                        "plaintext" if !in_foreign => {
                            break;
                        }
                        _ => {
                            i = after_tag;
                        }
                    }
                }
                _ => {
                    i += 1;
                }
            }
        }

        Ok(())
    }

    fn validate_tag_attributes(
        &self,
        tag: &str,
        attrs: &[(String, Option<String>)],
    ) -> Result<(), CardValidationError> {
        for (name, value) in attrs {
            match name.as_str() {
                // SVG/CSS presentation attributes may carry `url(...)` values.
                // Route them through the same CSS reference validator as
                // `style` so external references fail closed.
                "style" | "fill" | "stroke" | "mask" | "clip-path" | "filter" | "marker-start"
                | "marker-mid" | "marker-end" | "marker" | "cursor" => {
                    if let Some(value) = value {
                        validate_css(value)?;
                    }
                }
                "background" => {
                    validate_media_reference(value.as_deref().unwrap_or(""))?;
                }
                "srcdoc" => {
                    return Err(CardValidationError::ExternalBodyReference);
                }
                _ => {}
            }
        }

        if tag == "meta" {
            for (name, value) in attrs {
                if name == "http-equiv" {
                    let value = value.as_deref().unwrap_or("");
                    if value
                        .trim_matches(is_ascii_whitespace_char)
                        .eq_ignore_ascii_case("refresh")
                    {
                        return Err(CardValidationError::ExternalBodyReference);
                    }
                }
            }
        }

        let resource_attrs: &[&str] = match tag {
            "img" => &["src"],
            "source" => &["src"],
            "video" => &["src", "poster"],
            "audio" => &["src"],
            "track" => &["src"],
            "embed" => &["src"],
            "object" => &["data"],
            "iframe" | "frame" => &["src"],
            "input" => &["src"],
            "link" | "base" => &["href"],
            _ => &[],
        };

        for (name, value) in attrs {
            if resource_attrs.contains(&name.as_str()) {
                validate_media_reference(value.as_deref().unwrap_or(""))?;
            }
        }

        if tag == "img" || tag == "source" {
            for (name, value) in attrs {
                if name == "srcset" {
                    validate_srcset(value.as_deref().unwrap_or(""))?;
                }
            }
        }

        if tag == "link" {
            for (name, value) in attrs {
                if name == "imagesrcset" {
                    validate_srcset(value.as_deref().unwrap_or(""))?;
                }
            }
        }

        if matches!(tag, "image" | "use" | "feimage") {
            for (name, value) in attrs {
                if name == "href" || name == "xlink:href" {
                    validate_media_reference(value.as_deref().unwrap_or(""))?;
                }
            }
        }

        if tag == "script" {
            for (name, value) in attrs {
                if matches!(name.as_str(), "src" | "href" | "xlink:href") {
                    validate_script_reference(value.as_deref().unwrap_or(""))?;
                }
            }
        }

        Ok(())
    }
}

fn parse_start_tag(
    input: &str,
    start: usize,
) -> (String, Vec<(String, Option<String>)>, usize, bool) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start + 1;

    let name_start = i;
    while i < len && !is_html_whitespace(bytes[i]) && bytes[i] != b'/' && bytes[i] != b'>' {
        i += 1;
    }
    let tag = input[name_start..i].to_ascii_lowercase();
    let mut attrs = Vec::new();

    loop {
        while i < len && is_html_whitespace(bytes[i]) {
            i += 1;
        }
        if i >= len {
            return (tag, attrs, len, false);
        }
        match bytes[i] {
            b'>' => return (tag, attrs, i + 1, false),
            b'/' => {
                if i + 1 < len && bytes[i + 1] == b'>' {
                    return (tag, attrs, i + 2, true);
                }
                i += 1;
                continue;
            }
            _ => {}
        }

        let attr_start = i;
        while i < len && !is_html_whitespace(bytes[i]) && !matches!(bytes[i], b'/' | b'>' | b'=') {
            i += 1;
        }
        if i == attr_start {
            // Stray '=' or malformed byte; consume it to make progress.
            i += 1;
            continue;
        }
        let attr_name = input[attr_start..i].to_ascii_lowercase();

        while i < len && is_html_whitespace(bytes[i]) {
            i += 1;
        }

        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && is_html_whitespace(bytes[i]) {
                i += 1;
            }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let value_start = i;
                while i < len && bytes[i] != quote {
                    i += 1;
                }
                let raw = &input[value_start..i];
                if i < len {
                    i += 1;
                }
                attrs.push((attr_name, Some(decode_html_entities(raw))));
            } else {
                let value_start = i;
                while i < len && !is_html_whitespace(bytes[i]) && bytes[i] != b'>' {
                    i += 1;
                }
                let raw = &input[value_start..i];
                attrs.push((attr_name, Some(decode_html_entities(raw))));
            }
        } else {
            attrs.push((attr_name, None));
        }
    }
}

fn contains_html_markup_marker(content: &str) -> bool {
    let bytes = content.as_bytes();
    for (idx, &byte) in bytes.iter().enumerate() {
        if byte == b'<'
            && let Some(&next) = bytes.get(idx + 1)
            && (next.is_ascii_alphabetic() || matches!(next, b'/' | b'!' | b'?'))
        {
            return true;
        }
    }
    false
}

fn skip_end_tag(input: &str, start: usize) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut i = start + 2;
    let name_start = i;
    while i < bytes.len() && !is_html_whitespace(bytes[i]) && bytes[i] != b'>' {
        i += 1;
    }
    let name = input[name_start..i].to_ascii_lowercase();
    let after = if let Some(pos) = input[i..].find('>') {
        i + pos + 1
    } else {
        bytes.len()
    };
    (name, after)
}

fn script_type_is_javascript(attrs: &[(String, Option<String>)]) -> bool {
    let type_value = attrs
        .iter()
        .find(|(name, _)| name == "type")
        .and_then(|(_, value)| value.as_deref())
        .unwrap_or("");
    let trimmed = type_value.trim_matches(is_ascii_whitespace_char);
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "module" {
        return true;
    }
    let essence = lower
        .split(';')
        .next()
        .unwrap_or("")
        .trim_matches(is_ascii_whitespace_char);
    matches!(
        essence,
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

fn find_raw_text_end(input: &str, start: usize, tag: &str) -> (usize, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let tag_bytes = tag.as_bytes();
    let mut i = start;

    while i < len {
        if bytes[i] == b'<'
            && let Some(after) = match_close_tag(input, i, tag_bytes)
        {
            return (i, after);
        }
        i += 1;
    }
    (len, len)
}

fn scan_script_data(input: &str, start: usize) -> (usize, usize) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Data,
        Escaped,
        DoubleEscaped,
    }

    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut state = State::Data;
    let mut dashes = 0u8;

    while i < len {
        let byte = bytes[i];
        if byte == b'<' {
            match state {
                State::Data => {
                    if input[i..].starts_with("<!--") {
                        state = State::Escaped;
                        dashes = 2;
                        i += 4;
                        continue;
                    }
                    if let Some(after) = match_close_script(input, i) {
                        return (i, after);
                    }
                    dashes = 0;
                    i += 1;
                    continue;
                }
                State::Escaped => {
                    if let Some(after) = match_close_script(input, i) {
                        return (i, after);
                    }
                    if let Some(after) = match_open_script(input, i) {
                        state = State::DoubleEscaped;
                        dashes = 0;
                        i = after;
                        continue;
                    }
                    dashes = 0;
                    i += 1;
                    continue;
                }
                State::DoubleEscaped => {
                    if let Some(after) = match_close_script(input, i) {
                        state = State::Escaped;
                        dashes = 0;
                        i = after;
                        continue;
                    }
                    dashes = 0;
                    i += 1;
                    continue;
                }
            }
        }

        if byte == b'-' {
            dashes = dashes.saturating_add(1).min(2);
            i += 1;
            continue;
        }
        if byte == b'>' && dashes >= 2 {
            state = State::Data;
            dashes = 0;
            i += 1;
            continue;
        }
        dashes = 0;
        i += 1;
    }

    (len, len)
}

fn match_close_script(input: &str, pos: usize) -> Option<usize> {
    match_close_tag(input, pos, b"script")
}

fn match_close_tag(input: &str, pos: usize, tag: &[u8]) -> Option<usize> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let name_start = pos + 2;
    let name_end = name_start + tag.len();
    if pos + 1 >= len || bytes[pos] != b'<' || bytes[pos + 1] != b'/' || name_end > len {
        return None;
    }
    if !bytes[name_start..name_end].eq_ignore_ascii_case(tag) {
        return None;
    }
    let delimiter = bytes.get(name_end).copied()?;
    if !is_html_whitespace(delimiter) && delimiter != b'/' && delimiter != b'>' {
        return None;
    }
    if let Some(pos) = input[name_end..].find('>') {
        Some(name_end + pos + 1)
    } else {
        Some(len)
    }
}

fn match_open_script(input: &str, pos: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let name_start = pos + 1;
    let name_end = name_start + 6;
    if bytes[pos] != b'<' || name_end >= len {
        return None;
    }
    if !bytes[name_start..name_end].eq_ignore_ascii_case(b"script") {
        return None;
    }
    let delimiter = bytes[name_end];
    if !is_html_whitespace(delimiter) && delimiter != b'/' && delimiter != b'>' {
        return None;
    }
    Some(name_end + 1)
}

fn validate_script_reference(raw: &str) -> Result<(), CardValidationError> {
    let normalized = normalize_url_reference(raw);
    if normalized.is_empty() {
        return Err(CardValidationError::ExternalBodyReference);
    }
    if strip_data_scheme(&normalized).is_some() {
        return Err(CardValidationError::BodyMediaNotAllowed);
    }
    Err(CardValidationError::ExternalBodyReference)
}

fn validate_media_reference(raw: &str) -> Result<(), CardValidationError> {
    let normalized = normalize_url_reference(raw);
    if normalized.is_empty() {
        return Err(CardValidationError::ExternalBodyReference);
    }
    let Some(rest) = strip_data_scheme(&normalized) else {
        return Err(CardValidationError::ExternalBodyReference);
    };
    validate_data_url(rest)
}

fn validate_data_url(rest: &str) -> Result<(), CardValidationError> {
    let comma = rest
        .find(',')
        .ok_or(CardValidationError::BodyMediaNotAllowed)?;
    let metadata = &rest[..comma];
    let essence = metadata.split(';').next().unwrap_or("");
    if matches!(
        essence.to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        Ok(())
    } else {
        Err(CardValidationError::BodyMediaNotAllowed)
    }
}

fn strip_data_scheme(value: &str) -> Option<&str> {
    let prefix = value.get(..5)?;
    if prefix.eq_ignore_ascii_case("data:") {
        Some(&value[5..])
    } else {
        None
    }
}

fn normalize_url_reference(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\t' | '\n' | '\r') {
            continue;
        }
        out.push(ch);
    }
    out.trim_matches(|ch: char| ch.is_ascii_control() || ch.is_ascii_whitespace())
        .to_string()
}

fn validate_srcset(value: &str) -> Result<(), CardValidationError> {
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    while i < len {
        while i < len && (is_html_whitespace_char(chars[i]) || chars[i] == ',') {
            i += 1;
        }
        if i >= len {
            break;
        }

        // WHATWG "parse a srcset attribute" step 6 collects a URL as a sequence
        // of code points that are not ASCII whitespace, so commas are part of
        // the URL; step 8 strips trailing commas. Do not split URLs at commas.
        let mut url = String::new();
        while i < len && !is_html_whitespace_char(chars[i]) {
            url.push(chars[i]);
            i += 1;
        }

        let mut trailing_comma = false;
        while url.ends_with(',') {
            url.pop();
            trailing_comma = true;
        }
        validate_media_reference(&url)?;

        if trailing_comma {
            continue;
        }

        while i < len && chars[i] != ',' {
            i += 1;
        }
        if i < len {
            i += 1;
        }
    }

    Ok(())
}

fn decode_html_entities(value: &str) -> String {
    const NAMED: &[(&str, char)] = &[
        ("amp", '&'),
        ("lt", '<'),
        ("gt", '>'),
        ("quot", '"'),
        ("apos", '\''),
        ("colon", ':'),
        ("semi", ';'),
        ("sol", '/'),
        ("bsol", '\\'),
        ("lpar", '('),
        ("rpar", ')'),
        ("ast", '*'),
        ("comma", ','),
        ("period", '.'),
        ("quest", '?'),
        ("num", '#'),
        ("percnt", '%'),
        ("plus", '+'),
        ("equals", '='),
        ("commat", '@'),
        ("lsqb", '['),
        ("rsqb", ']'),
        ("lbrack", '['),
        ("rbrack", ']'),
        ("lcub", '{'),
        ("rcub", '}'),
        ("lbrace", '{'),
        ("rbrace", '}'),
        ("lowbar", '_'),
        ("underscore", '_'),
        ("tilde", '~'),
        ("grave", '`'),
        ("hyphen", '-'),
        ("dash", '-'),
        ("minus", '-'),
        ("tab", '\t'),
        ("newline", '\n'),
        ("nbsp", '\u{00A0}'),
    ];

    let bytes = value.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(value.len());

    while i < len {
        if bytes[i] != b'&' {
            let ch = value[i..].chars().next().expect("valid char boundary");
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        if let Some((decoded, next)) = decode_numeric_entity(value, i) {
            out.push(decoded);
            i = next;
            continue;
        }

        let mut name_end = i + 1;
        while name_end < len && bytes[name_end].is_ascii_alphanumeric() {
            name_end += 1;
        }
        if name_end > i + 1 {
            let name = &value[i + 1..name_end];
            let mut matched: Option<(char, usize)> = None;
            for (entity, ch) in NAMED {
                if name.len() >= entity.len()
                    && name[..entity.len()].eq_ignore_ascii_case(entity)
                    && matched.is_none_or(|(_, consumed)| entity.len() > consumed)
                {
                    matched = Some((*ch, entity.len()));
                }
            }
            if let Some((ch, consumed)) = matched {
                let after = i + 1 + consumed;
                let next_byte = bytes.get(after).copied();
                let terminated = next_byte == Some(b';');
                let legacy_ok =
                    next_byte.is_none_or(|byte| !byte.is_ascii_alphanumeric() && byte != b'=');
                if terminated || legacy_ok {
                    out.push(ch);
                    i = if terminated { after + 1 } else { after };
                    continue;
                }
            }
        }

        out.push('&');
        i += 1;
    }

    out
}

fn decode_numeric_entity(value: &str, start: usize) -> Option<(char, usize)> {
    let bytes = value.as_bytes();
    let len = bytes.len();
    let mut i = start + 1;
    if i >= len || bytes[i] != b'#' {
        return None;
    }
    i += 1;

    let mut code: u32 = 0;
    let mut digits = 0usize;
    if i < len && matches!(bytes[i], b'x' | b'X') {
        i += 1;
        while i < len && bytes[i].is_ascii_hexdigit() {
            let digit = match bytes[i] {
                b'0'..=b'9' => u32::from(bytes[i] - b'0'),
                b'a'..=b'f' => u32::from(bytes[i] - b'a' + 10),
                b'A'..=b'F' => u32::from(bytes[i] - b'A' + 10),
                _ => unreachable!(),
            };
            code = code.saturating_mul(16).saturating_add(digit);
            i += 1;
            digits += 1;
        }
    } else {
        while i < len && bytes[i].is_ascii_digit() {
            code = code
                .saturating_mul(10)
                .saturating_add(u32::from(bytes[i] - b'0'));
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < len && bytes[i] == b';' {
        i += 1;
    }

    let decoded = if code == 0 || code > 0x10FFFF || (0xD800..=0xDFFF).contains(&code) {
        '\u{FFFD}'
    } else {
        char::from_u32(code).unwrap_or('\u{FFFD}')
    };
    Some((decoded, i))
}

fn validate_css(css: &str) -> Result<(), CardValidationError> {
    let chars = strip_css_comments(css);
    validate_css_normal(&chars, 0, chars.len(), 0)
}

fn strip_css_comments(css: &str) -> Vec<char> {
    let chars: Vec<char> = css.chars().collect();
    let len = chars.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0usize;
    let mut quote: Option<char> = None;

    while i < len {
        let ch = chars[i];
        if let Some(active) = quote {
            out.push(ch);
            if ch == '\\' {
                i += 1;
                if i < len {
                    out.push(chars[i]);
                    i += 1;
                }
                continue;
            }
            if ch == active {
                quote = None;
            }
            i += 1;
            continue;
        }

        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < len && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            continue;
        }
        if ch == '\\' {
            out.push(ch);
            i += 1;
            if i < len {
                out.push(chars[i]);
                i += 1;
            }
            continue;
        }
        out.push(ch);
        i += 1;
    }

    out
}

fn validate_css_normal(
    chars: &[char],
    start: usize,
    end: usize,
    depth: u32,
) -> Result<(), CardValidationError> {
    if depth > 64 {
        return Err(CardValidationError::ExternalBodyReference);
    }
    let mut i = start;
    while i < end {
        let ch = chars[i];
        if ch == '\'' || ch == '"' {
            let (_, next) = parse_css_string(chars, i, end);
            i = next;
            continue;
        }
        if ch == '@' {
            let (name, next) = read_css_ident(chars, i + 1, end);
            if name.eq_ignore_ascii_case("import") {
                let mut j = next;
                while j < end && chars[j].is_whitespace() {
                    j += 1;
                }
                if j >= end {
                    return Err(CardValidationError::ExternalBodyReference);
                }
                if chars[j] == '\'' || chars[j] == '"' {
                    let (url, after) = parse_css_string(chars, j, end);
                    validate_media_reference(&url)?;
                    i = after;
                    continue;
                }
                let (target_fn, after_name) = read_css_ident(chars, j, end);
                if target_fn.eq_ignore_ascii_case("url")
                    && after_name < end
                    && chars[after_name] == '('
                {
                    let (url, after_url, closed) = parse_css_url_func(chars, after_name, end);
                    if !closed {
                        return Err(CardValidationError::ExternalBodyReference);
                    }
                    validate_media_reference(&url)?;
                    i = after_url;
                    continue;
                }
                return Err(CardValidationError::ExternalBodyReference);
            }
            i = next.max(i + 1);
            continue;
        }

        if is_css_name_char(ch) || ch == '\\' {
            let (name, next) = read_css_ident(chars, i, end);
            if !name.is_empty() {
                if next < end
                    && chars[next] == '('
                    && let Some(after_fn) =
                        dispatch_css_image_function(chars, &name, next, end, depth)?
                {
                    i = after_fn;
                    continue;
                }
                i = next.max(i + 1);
                continue;
            }
        }

        i += 1;
    }
    Ok(())
}

fn dispatch_css_image_function(
    chars: &[char],
    name: &str,
    open: usize,
    end: usize,
    depth: u32,
) -> Result<Option<usize>, CardValidationError> {
    if name.eq_ignore_ascii_case("url") {
        let (url, after_url, closed) = parse_css_url_func(chars, open, end);
        if !closed {
            return Err(CardValidationError::ExternalBodyReference);
        }
        validate_media_reference(&url)?;
        return Ok(Some(after_url));
    }
    if name.eq_ignore_ascii_case("image-set")
        || name.eq_ignore_ascii_case("-webkit-image-set")
        || name.eq_ignore_ascii_case("image")
    {
        let next = if let Some(close) = find_matching_paren(chars, open, end) {
            validate_image_function(chars, open + 1, close, depth + 1)?;
            close + 1
        } else {
            validate_image_function(chars, open + 1, end, depth + 1)?;
            end
        };
        return Ok(Some(next));
    }
    Ok(None)
}

fn validate_image_function(
    chars: &[char],
    start: usize,
    end: usize,
    depth: u32,
) -> Result<(), CardValidationError> {
    if depth > 64 {
        return Err(CardValidationError::ExternalBodyReference);
    }
    let mut i = start;
    let mut expect_image = true;

    while i < end {
        while i < end && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= end {
            break;
        }
        if chars[i] == ',' {
            expect_image = true;
            i += 1;
            continue;
        }

        if expect_image {
            if chars[i] == '\'' || chars[i] == '"' {
                let (url, after) = parse_css_string(chars, i, end);
                validate_media_reference(&url)?;
                i = after;
                expect_image = false;
                continue;
            }
            let (name, after) = read_css_ident(chars, i, end);
            if !name.is_empty()
                && after < end
                && chars[after] == '('
                && let Some(next) = dispatch_css_image_function(chars, &name, after, end, depth)?
            {
                i = next;
                expect_image = false;
                continue;
            }
            return Err(CardValidationError::ExternalBodyReference);
        }

        if chars[i] == '\'' || chars[i] == '"' {
            let (_, after) = parse_css_string(chars, i, end);
            i = after;
            continue;
        }
        let (name, after) = read_css_ident(chars, i, end);
        if !name.is_empty() && after < end && chars[after] == '(' {
            if let Some(next) = dispatch_css_image_function(chars, &name, after, end, depth)? {
                i = next;
                continue;
            }
            if let Some(close) = find_matching_paren(chars, after, end) {
                validate_css_normal(chars, after + 1, close, depth + 1)?;
                i = close + 1;
                continue;
            }
            break;
        }
        if !name.is_empty() {
            i = after.max(i + 1);
            continue;
        }
        i += 1;
    }

    Ok(())
}

fn parse_css_url_func(chars: &[char], open: usize, end: usize) -> (String, usize, bool) {
    let mut i = open + 1;
    while i < end && chars[i].is_whitespace() {
        i += 1;
    }
    if i < end && (chars[i] == '\'' || chars[i] == '"') {
        let (value, after_string) = parse_css_string(chars, i, end);
        let mut j = after_string;
        while j < end && chars[j].is_whitespace() {
            j += 1;
        }
        if j < end && chars[j] == ')' {
            return (value, j + 1, true);
        }
        return (value, end, false);
    }

    let mut value = String::new();
    while i < end {
        let ch = chars[i];
        if ch == ')' {
            return (value, i + 1, true);
        }
        if ch == '\\' {
            if let Some(decoded) = decode_css_escape(chars, &mut i) {
                value.push(decoded);
            }
            continue;
        }
        if ch.is_whitespace() {
            while i < end && chars[i].is_whitespace() {
                i += 1;
            }
            if i < end && chars[i] == ')' {
                return (value, i + 1, true);
            }
            return (value, end, false);
        }
        if ch == '\'' || ch == '"' || ch == '(' {
            return (value, end, false);
        }
        value.push(ch);
        i += 1;
    }
    (value, end, false)
}

fn parse_css_string(chars: &[char], start: usize, end: usize) -> (String, usize) {
    let quote = chars[start];
    let mut i = start + 1;
    let mut out = String::new();

    while i < end {
        let ch = chars[i];
        if ch == quote {
            return (out, i + 1);
        }
        if ch == '\\' {
            if let Some(decoded) = decode_css_escape(chars, &mut i) {
                out.push(decoded);
            }
            continue;
        }
        if ch == '\n' || ch == '\r' || ch == '\x0c' {
            return (out, i + 1);
        }
        out.push(ch);
        i += 1;
    }
    (out, i)
}

fn decode_css_escape(chars: &[char], i: &mut usize) -> Option<char> {
    // Caller guarantees chars[*i] == '\\'.
    *i += 1;
    if *i >= chars.len() {
        return Some('\u{FFFD}');
    }
    let ch = chars[*i];
    if ch == '\n' || ch == '\r' || ch == '\x0c' {
        *i += 1;
        return None;
    }
    if ch.is_ascii_hexdigit() {
        let mut value: u32 = 0;
        let mut count = 0usize;
        while *i < chars.len() && count < 6 && chars[*i].is_ascii_hexdigit() {
            let digit = match chars[*i] {
                '0'..='9' => chars[*i] as u32 - '0' as u32,
                'a'..='f' => chars[*i] as u32 - 'a' as u32 + 10,
                'A'..='F' => chars[*i] as u32 - 'A' as u32 + 10,
                _ => unreachable!(),
            };
            value = value.saturating_mul(16).saturating_add(digit);
            *i += 1;
            count += 1;
        }
        if *i < chars.len() && chars[*i].is_whitespace() {
            *i += 1;
        }
        if value == 0 || value > 0x10FFFF || (0xD800..=0xDFFF).contains(&value) {
            return Some('\u{FFFD}');
        }
        return Some(char::from_u32(value).unwrap_or('\u{FFFD}'));
    }
    *i += 1;
    Some(ch)
}

fn read_css_ident(chars: &[char], start: usize, end: usize) -> (String, usize) {
    let mut i = start;
    let mut out = String::new();
    while i < end {
        let ch = chars[i];
        if ch == '\\' {
            if let Some(decoded) = decode_css_escape(chars, &mut i) {
                out.push(decoded);
            }
            continue;
        }
        if is_css_name_char(ch) {
            out.push(ch);
            i += 1;
            continue;
        }
        break;
    }
    (out, i)
}

fn find_matching_paren(chars: &[char], open: usize, end: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut i = open + 1;
    while i < end {
        let ch = chars[i];
        if ch == '\'' || ch == '"' {
            let (_, next) = parse_css_string(chars, i, end);
            i = next;
            continue;
        }
        if ch == '\\' {
            let _ = decode_css_escape(chars, &mut i);
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn is_css_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || (ch as u32) >= 0x80
}

fn is_html_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

fn is_html_whitespace_char(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{000C}')
}

fn is_ascii_whitespace_char(ch: char) -> bool {
    ch.is_ascii_whitespace()
}
