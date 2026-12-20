//! Shared helpers for Card harness checks and reference host tests.

use sha2::{Digest, Sha256};

/// Substrings that must never appear in trusted host or reference pages.
pub(crate) const SHELL_OR_NATIVE_MARKERS: &[&str] = &[
    "tauri",
    "electron",
    "neural",
    "desktop",
    "webkit",
    "wkwebview",
    "withglobaltauri",
    "__tauri__",
    "invoke(",
    "harness",
    "shell",
];

/// Lowercase hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut encoded = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

/// Values of every `sandbox="..."` attribute in `html`, in document order.
pub(crate) fn sandbox_values(html: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut rest = html;
    while let Some(index) = rest.find("sandbox=\"") {
        rest = &rest[index + "sandbox=\"".len()..];
        match rest.find('"') {
            Some(end) => {
                values.push(rest[..end].to_string());
                rest = &rest[end + 1..];
            }
            None => break,
        }
    }
    values
}
