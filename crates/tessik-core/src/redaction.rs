//! Shared secret and credential-pattern redaction (ADR 0005, 0011).

use crate::secret::Secret;

/// Replacement text for any redacted secret or credential pattern.
pub const REDACTED: &str = "[redacted]";

/// Redactor that replaces registered secret values and credential-like
/// patterns with [`REDACTED`].
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Vec<Secret>,
}

impl Redactor {
    /// Register a secret value so every later redaction replaces it.
    pub fn register_secret(&mut self, secret: Secret) {
        let value = secret.expose_secret();
        if value.is_empty() {
            return;
        }
        if self
            .secrets
            .iter()
            .any(|existing| existing.expose_secret() == value)
        {
            return;
        }
        self.secrets.push(secret);
    }

    /// Redact registered secrets and credential-like patterns.
    pub fn redact(&self, input: &str) -> String {
        let output = self.redact_secrets(input);
        redact_patterns(&output)
    }

    fn redact_secrets(&self, input: &str) -> String {
        let mut values: Vec<&str> = self
            .secrets
            .iter()
            .map(Secret::expose_secret)
            .filter(|value| !value.is_empty())
            .collect();
        values.sort_by_key(|left| std::cmp::Reverse(left.len()));
        let mut output = input.to_string();
        for value in values {
            if output.contains(value) {
                output = output.replace(value, REDACTED);
            }
        }
        output
    }
}

/// Redact bearer, API-key, key-value, and `sk-*` token patterns.
pub fn redact_patterns(input: &str) -> String {
    let output = redact_bearer_patterns(input);
    let output = redact_key_like_patterns(&output);
    redact_sk_tokens(&output)
}

/// Redact secrets and patterns, then cap the result at `max_bytes` on a UTF-8
/// character boundary.
pub fn redact_and_cap(input: &str, redactor: &Redactor, max_bytes: usize) -> String {
    let mut redacted = redactor.redact(input);
    if redacted.len() <= max_bytes {
        return redacted;
    }
    let mut end = max_bytes;
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    redacted.truncate(end);
    redacted
}

fn ascii_match_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len()
        && haystack
            .iter()
            .zip(needle)
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn is_key_boundary(byte: u8) -> bool {
    !(byte.is_ascii_alphanumeric() || byte == b'_')
}

fn redact_bearer_patterns(input: &str) -> String {
    let bytes = input.as_bytes();
    let needle = b"bearer";
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if ascii_match_ignore_case(&bytes[index..], needle) {
            let before_ok = index == 0 || is_key_boundary(bytes[index - 1]);
            let after_keyword = index + needle.len();
            if before_ok
                && after_keyword < bytes.len()
                && bytes[after_keyword].is_ascii_whitespace()
            {
                let mut value_start = after_keyword;
                while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                    value_start += 1;
                }
                if value_start < bytes.len() {
                    let quote = match bytes[value_start] {
                        b'"' | b'\'' => {
                            let quote = bytes[value_start];
                            value_start += 1;
                            Some(quote)
                        }
                        _ => None,
                    };
                    let mut value_end = value_start;
                    while value_end < bytes.len()
                        && !is_bearer_value_delimiter(bytes[value_end], quote)
                    {
                        value_end += 1;
                    }
                    if value_end > value_start {
                        out.push_str(&input[last..value_start]);
                        out.push_str(REDACTED);
                        last = value_end;
                        index = value_end;
                        continue;
                    }
                }
            }
        }
        index += 1;
    }
    out.push_str(&input[last..]);
    out
}

fn is_bearer_value_delimiter(byte: u8, quote: Option<u8>) -> bool {
    if let Some(quote) = quote {
        return byte == quote || byte == b'\n' || byte == b'\r';
    }
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'"' | b'\'' | b',' | b';' | b'&' | b'}' | b']' | b')' | b'<' | b'>'
        )
}

fn redact_key_like_patterns(input: &str) -> String {
    const KEY_NAMES: [&str; 7] = [
        "x-api-key",
        "api-key",
        "api_key",
        "apikey",
        "key",
        "token",
        "secret",
    ];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if index > 0 && !is_key_boundary(bytes[index - 1]) {
            index += 1;
            continue;
        }
        let mut matched = false;
        for name in KEY_NAMES {
            if !ascii_match_ignore_case(&bytes[index..], name.as_bytes()) {
                continue;
            }
            let mut after = index + name.len();
            if after < bytes.len() && (bytes[after] == b'"' || bytes[after] == b'\'') {
                after += 1;
            }
            while after < bytes.len() && matches!(bytes[after], b' ' | b'\t') {
                after += 1;
            }
            if after >= bytes.len() || !matches!(bytes[after], b':' | b'=') {
                continue;
            }
            let mut value_start = after + 1;
            while value_start < bytes.len() && matches!(bytes[value_start], b' ' | b'\t') {
                value_start += 1;
            }
            if value_start >= bytes.len() {
                continue;
            }
            let quote = match bytes[value_start] {
                b'"' | b'\'' => {
                    let quote = bytes[value_start];
                    value_start += 1;
                    Some(quote)
                }
                _ => None,
            };
            let mut value_end = value_start;
            if let Some(quote) = quote {
                while value_end < bytes.len()
                    && bytes[value_end] != quote
                    && bytes[value_end] != b'\n'
                    && bytes[value_end] != b'\r'
                {
                    value_end += 1;
                }
            } else {
                while value_end < bytes.len() && !is_unquoted_key_delimiter(bytes[value_end]) {
                    value_end += 1;
                }
            }
            if value_end > value_start {
                out.push_str(&input[last..value_start]);
                out.push_str(REDACTED);
                last = value_end;
                index = value_end;
                matched = true;
                break;
            }
        }
        if !matched {
            index += 1;
        }
    }
    out.push_str(&input[last..]);
    out
}

fn is_unquoted_key_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'&' | b';' | b',' | b'}' | b']' | b')' | b'"' | b'\'' | b'<' | b'>'
        )
}

fn redact_sk_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut index = 0usize;
    while index + 3 <= bytes.len() {
        let before_ok =
            index == 0 || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_');
        if before_ok
            && bytes[index].eq_ignore_ascii_case(&b's')
            && bytes[index + 1].eq_ignore_ascii_case(&b'k')
            && bytes[index + 2] == b'-'
        {
            let mut end = index + 3;
            while end < bytes.len() && is_sk_token_char(bytes[end]) {
                end += 1;
            }
            if end > index + 3 {
                out.push_str(&input[last..index]);
                out.push_str(REDACTED);
                last = end;
                index = end;
                continue;
            }
        }
        index += 1;
    }
    out.push_str(&input[last..]);
    out
}

fn is_sk_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loaded_secret_values_are_redacted() {
        let mut redactor = Redactor::default();
        redactor.register_secret(Secret::new("loaded-secret-marker-123"));
        let output = redactor.redact("line with loaded-secret-marker-123 inside");
        assert!(output.contains(REDACTED), "output was {output}");
        assert!(!output.contains("loaded-secret-marker-123"));
    }

    #[test]
    fn bearer_and_api_key_patterns_are_redacted() {
        let redactor = Redactor::default();
        let input = concat!(
            "Authorization: Bearer bearer-marker-1; ",
            "raw Bearer bearer-marker-2; ",
            "X-Api-Key: api-marker-3; ",
            "GET /api?apikey=api-marker-4&other=1; ",
            "api_key=api-marker-5; ",
            "key=query-marker-6; ",
            "token=tok-marker-7; ",
            "sk-live-marker-8"
        );
        let output = redactor.redact(input);
        assert!(output.contains(REDACTED), "output was {output}");
        for marker in [
            "bearer-marker-1",
            "bearer-marker-2",
            "api-marker-3",
            "api-marker-4",
            "api-marker-5",
            "query-marker-6",
            "tok-marker-7",
            "sk-live-marker-8",
        ] {
            assert!(!output.contains(marker), "leaked {marker} in {output}");
        }
        assert!(!output.contains("Bearer bearer-marker"));
    }

    #[test]
    fn longest_registered_secret_is_redacted_first() {
        let mut redactor = Redactor::default();
        redactor.register_secret(Secret::new("secret"));
        redactor.register_secret(Secret::new("secret-long"));
        let output = redactor.redact("value secret-long here");
        assert_eq!(output, "value [redacted] here");
    }

    #[test]
    fn redact_patterns_redacts_without_registered_secrets() {
        let output = redact_patterns("Authorization: BEARER raw-token; sk-live-123");
        assert!(!output.contains("raw-token"), "output was {output}");
        assert!(!output.contains("sk-live-123"), "output was {output}");
        assert_eq!(output, "Authorization: BEARER [redacted]; [redacted]");
    }

    #[test]
    fn redact_and_cap_leaves_input_within_cap_unchanged() {
        let redactor = Redactor::default();
        assert_eq!(redact_and_cap("short text", &redactor, 10), "short text");
        assert_eq!(redact_and_cap("", &redactor, 0), "");
    }

    #[test]
    fn redact_and_cap_redacts_before_capping() {
        let mut redactor = Redactor::default();
        redactor.register_secret(Secret::new("secret-marker"));
        let output = redact_and_cap("hello secret-marker-world", &redactor, 18);
        assert!(!output.contains("secret-marker"), "output was {output}");
        assert_eq!(output, "hello [redacted]-w");
        assert!(output.len() <= 18);
    }

    #[test]
    fn redact_and_cap_truncates_on_utf8_character_boundary() {
        let redactor = Redactor::default();
        let output = redact_and_cap("ééé", &redactor, 5);
        assert_eq!(output, "éé");
        assert!(output.len() <= 5);

        let output = redact_and_cap("abcdef", &redactor, 3);
        assert_eq!(output, "abc");
    }
}
