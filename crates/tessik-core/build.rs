//! Build-time verification that the pinned bridge hash matches the bundle.

use std::env;
use std::fs;
use std::path::PathBuf;

use sha2::{Digest, Sha256};

fn main() {
    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo"),
    );
    let generated_path = manifest_dir.join("src/bridge_generated.rs");
    let bridge_path = manifest_dir.join("../../resources/bridge/bridge.js");

    println!("cargo:rerun-if-changed={}", generated_path.display());
    println!("cargo:rerun-if-changed={}", bridge_path.display());

    let generated = fs::read_to_string(&generated_path).unwrap_or_else(|error| {
        panic!(
            "failed to read {} while verifying the pinned bridge hash: {error}",
            generated_path.display()
        )
    });
    let pinned = parse_pinned_hash(&generated).unwrap_or_else(|| {
        panic!(
            "failed to parse `pub const FRAME_BRIDGE_SHA256: &str = \"<hex>\";` from {}; \
             run `cargo xtask gen` to regenerate the bridge pin",
            generated_path.display()
        )
    });

    let bridge_bytes = fs::read(&bridge_path).unwrap_or_else(|error| {
        panic!(
            "failed to read {} while verifying the pinned bridge hash: {error}; \
             run `cargo xtask gen` after restoring the bridge bundle",
            bridge_path.display()
        )
    });

    let digest = Sha256::digest(&bridge_bytes);
    let mut actual = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut actual, "{byte:02x}").expect("writing to a string cannot fail");
    }

    if actual != pinned {
        panic!(
            "bridge bundle hash mismatch: {} has SHA-256 {actual}, but pinned \
             FRAME_BRIDGE_SHA256 is {pinned}; run `cargo xtask gen` to regenerate the \
             pinned bridge artifacts",
            bridge_path.display()
        );
    }
}

fn parse_pinned_hash(generated: &str) -> Option<String> {
    const MARKER: &str = "pub const FRAME_BRIDGE_SHA256";
    let mut found: Option<String> = None;
    let mut rest = generated;
    while let Some(index) = rest.find(MARKER) {
        let after = &rest[index + MARKER.len()..];
        let opening = after.find('"')?;
        let after_quote = &after[opening + 1..];
        let closing = after_quote.find('"')?;
        let hash = &after_quote[..closing];
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return None;
        }
        if found.replace(hash.to_string()).is_some() {
            return None;
        }
        rest = &after_quote[closing + 1..];
    }
    found
}
