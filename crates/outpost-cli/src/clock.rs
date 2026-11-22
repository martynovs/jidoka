//! Time as the store keeps it (milliseconds since the epoch) and as the contract carries it (RFC 3339).

use std::time::{SystemTime, UNIX_EPOCH};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Now, in milliseconds since the epoch.
#[must_use]
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Read a time the contract carries.
///
/// # Errors
/// The text when it is not an RFC 3339 time.
pub fn from_rfc3339(text: &str) -> Result<i64, String> {
    let parsed =
        OffsetDateTime::parse(text, &Rfc3339).map_err(|error| format!("{text}: {error}"))?;
    Ok(parsed.unix_timestamp().saturating_mul(1000) + i64::from(parsed.millisecond()))
}

/// Write a time for the contract.
///
/// # Errors
/// The number when it is not a time that can be written.
pub fn to_rfc3339(ms: i64) -> Result<String, String> {
    let moment = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .map_err(|error| format!("{ms}: {error}"))?;
    moment
        .format(&Rfc3339)
        .map_err(|error| format!("{ms}: {error}"))
}
