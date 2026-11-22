//! Time as the store keeps it and as the contract carries it.

use jidoka_factory_cli::clock::{from_rfc3339, now_ms, to_rfc3339};

#[test]
fn a_time_round_trips_through_the_contract_text() {
    assert_eq!(to_rfc3339(0).unwrap(), "1970-01-01T00:00:00Z");
    assert_eq!(to_rfc3339(1_500).unwrap(), "1970-01-01T00:00:01.5Z");
    assert_eq!(from_rfc3339("1970-01-01T00:00:01.5Z").unwrap(), 1_500);
    assert_eq!(from_rfc3339("1970-01-01T01:00:00+01:00").unwrap(), 0);
    let now = now_ms();
    assert_eq!(from_rfc3339(&to_rfc3339(now).unwrap()).unwrap(), now);
}

#[test]
fn what_is_not_a_time_is_refused() {
    assert!(from_rfc3339("yesterday").unwrap_err().contains("yesterday"));
    assert!(
        to_rfc3339(i64::MAX)
            .unwrap_err()
            .contains(&i64::MAX.to_string())
    );
}

#[test]
fn a_year_before_zero_cannot_be_written_as_a_contract_time() {
    to_rfc3339(-100_000_000_000_000).unwrap_err();
}
