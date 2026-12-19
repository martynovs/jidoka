//! One-time Outpost enrolment code generation, SHA-256 hashing, format validation, and global redemption rate limiting.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use sha2::{Digest as _, Sha256};

/// Fixed prefix of every enrolment code.
pub const CODE_PREFIX: &str = "jdk_enrol_";

/// Default enrolment code lifetime (15 minutes).
pub const DEFAULT_TTL_SECS: u64 = 900;

/// Default maximum global enrolment attempts per sliding window.
pub const DEFAULT_RATE_LIMIT: usize = 10;

/// Default sliding window duration for global enrolment attempts (60 seconds).
pub const DEFAULT_RATE_WINDOW_MS: i64 = 60_000;

fn hex_digit(nibble: u8) -> char {
    if nibble < 10 {
        char::from(b'0' + nibble)
    } else {
        char::from(b'a' + (nibble - 10))
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(hex_digit(byte >> 4));
        out.push(hex_digit(byte & 0x0f));
    }
    out
}

/// Hash a well-formed enrolment code with SHA-256.
#[must_use]
pub fn hash_code(code: &str) -> [u8; 32] {
    let digest = Sha256::digest(code.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Mint a new opaque enrolment `id`, a 128-bit random `code` (`jdk_enrol_<32-hex>`), and its SHA-256 `hash`.
///
/// # Errors
/// When the operating system CSPRNG fails.
pub fn generate_code() -> Result<(String, String, [u8; 32]), getrandom::Error> {
    let mut id_bytes = [0u8; 8];
    let mut secret_bytes = [0u8; 16];
    getrandom::fill(&mut id_bytes)?;
    getrandom::fill(&mut secret_bytes)?;
    let id = format!("enr_{}", hex_encode(&id_bytes));
    let code = format!("{CODE_PREFIX}{}", hex_encode(&secret_bytes));
    let hash = hash_code(&code);
    Ok((id, code, hash))
}

/// Validate `code` syntax (`jdk_enrol_` followed by 32 lowercase hex digits) and return its SHA-256 hash.
#[must_use]
pub fn parse_and_hash(code: &str) -> Option<[u8; 32]> {
    let hex = code.strip_prefix(CODE_PREFIX)?;
    if hex.len() != 32
        || !hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    Some(hash_code(code))
}

/// Global sliding-window rate limiter for enrolment redemption attempts.
pub struct RateLimiter {
    max_attempts: usize,
    window_ms: i64,
    attempts: Mutex<VecDeque<i64>>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_RATE_LIMIT, DEFAULT_RATE_WINDOW_MS)
    }
}

impl RateLimiter {
    /// Create a rate limiter allowing at most `max_attempts` calls within any `window_ms` window.
    #[must_use]
    pub fn new(max_attempts: usize, window_ms: i64) -> Self {
        Self {
            max_attempts,
            window_ms,
            attempts: Mutex::new(VecDeque::new()),
        }
    }

    /// Record an attempt at `now_ms`; returns `true` if allowed, `false` if the global limit is exceeded.
    pub fn allow(&self, now_ms: i64) -> bool {
        let mut guard = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let cutoff = now_ms.saturating_sub(self.window_ms);
        while guard.front().is_some_and(|&ts| ts <= cutoff) {
            guard.pop_front();
        }
        if guard.len() >= self.max_attempts {
            return false;
        }
        guard.push_back(now_ms);
        true
    }
}
