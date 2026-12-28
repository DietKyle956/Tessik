//! Shared helpers for `tessik-cli` integration tests.
//!
//! Each integration test binary links this module but uses only a subset of
//! the helpers, so unused-item warnings are suppressed module-wide.

#![allow(dead_code)]

use std::thread;
use std::time::{Duration, Instant};

/// Bounded polling fallback for platforms without the Linux `inotify` path.
#[cfg(not(target_os = "linux"))]
pub fn wait_for_poll<T>(timeout: Duration, mut attempt: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = attempt() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}
