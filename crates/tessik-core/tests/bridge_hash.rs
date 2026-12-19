use std::fs;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use tessik_core::{FRAME_BRIDGE_SCRIPT, FRAME_BRIDGE_SHA256};

fn bridge_resource_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/bridge/bridge.js")
}

#[test]
fn bridge_script_matches_resource_bytes_and_pinned_hash() {
    let resource_bytes = fs::read(bridge_resource_path()).expect("read resources/bridge/bridge.js");
    assert!(
        !resource_bytes.is_empty(),
        "bridge bundle must not be empty"
    );
    assert_eq!(
        FRAME_BRIDGE_SCRIPT.as_bytes(),
        resource_bytes.as_slice(),
        "embedded bridge script differs from resources/bridge/bridge.js"
    );
    assert!(
        !FRAME_BRIDGE_SCRIPT.contains("\r\n"),
        "bridge bundle must use LF line endings"
    );

    let digest = Sha256::digest(FRAME_BRIDGE_SCRIPT.as_bytes());
    let mut expected = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut expected, "{byte:02x}").expect("format digest");
    }
    assert_eq!(FRAME_BRIDGE_SHA256, expected);

    assert_eq!(FRAME_BRIDGE_SHA256.len(), 64);
    assert!(
        FRAME_BRIDGE_SHA256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "FRAME_BRIDGE_SHA256 must be 64 lowercase hex characters"
    );
}
