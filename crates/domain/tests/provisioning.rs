//! Provisioning decisions at the Factory's retry and expiry boundaries.

use jidoka_domain::provisioning::{Action, Attempt, admits_pin, clears_failure, transition};

#[test]
fn neither_a_delayed_verification_nor_an_old_advertisement_can_admit_a_kind() {
    assert!(admits_pin(2, Some(2), Some(2)));
    for stale in [None, Some(1)] {
        assert!(!admits_pin(2, stale, Some(2)));
        assert!(!admits_pin(2, Some(2), stale));
        assert!(!admits_pin(2, stale, stale));
    }
}

#[test]
fn a_lost_authorization_reply_is_not_permission_to_start_over() {
    let waiting = transition(None, false, Action::Begin, true, false);
    assert_eq!(waiting, Some(Attempt::Preparing));
    assert_eq!(
        transition(waiting, true, Action::Begin, true, false),
        waiting
    );
    assert_eq!(
        transition(waiting, true, Action::Started, true, false),
        None
    );
    assert_eq!(transition(waiting, false, Action::Begin, true, false), None);
    let pending = transition(waiting, true, Action::Authorize, true, false);
    assert_eq!(pending, Some(Attempt::Authorized));
    assert_eq!(
        transition(pending, true, Action::Authorize, true, false),
        pending
    );
    assert_eq!(transition(pending, false, Action::Begin, true, false), None);
    for previous in [waiting, pending] {
        assert_eq!(
            transition(previous, true, Action::Authorize, false, false),
            None
        );
        assert_eq!(
            transition(previous, true, Action::Authorize, true, true),
            None
        );
        assert_eq!(
            transition(previous, false, Action::Authorize, true, false),
            None
        );
    }
}

#[test]
fn late_confirmation_needs_the_authorized_attempt_but_not_a_new_grant() {
    let pending = Some(Attempt::Authorized);
    assert_eq!(
        transition(pending, false, Action::Started, true, false),
        None
    );
    let started = transition(pending, true, Action::Started, false, true);
    assert_eq!(started, Some(Attempt::Started));
    assert_eq!(
        transition(started, true, Action::Started, false, true),
        started
    );
    assert_eq!(
        transition(started, true, Action::Abandon, false, true),
        None
    );
    assert_eq!(transition(started, false, Action::Begin, false, true), None);
    assert_eq!(
        transition(started, false, Action::Begin, true, true),
        Some(Attempt::Preparing)
    );
}

#[test]
fn proof_of_absence_fences_the_attempt_and_allows_only_a_fresh_retry() {
    for prior in [Attempt::Preparing, Attempt::Authorized, Attempt::Abandoned] {
        let gone = transition(Some(prior), true, Action::Abandon, false, true);
        assert_eq!(gone, Some(Attempt::Abandoned));
        assert_eq!(transition(gone, true, Action::Begin, true, false), None);
        assert_eq!(transition(gone, true, Action::Authorize, true, false), None);
        assert_eq!(transition(gone, true, Action::Started, true, false), None);
        assert_eq!(
            transition(gone, false, Action::Begin, true, true),
            Some(Attempt::Preparing)
        );
    }
}

#[test]
fn resolving_a_failure_requires_repair_of_its_last_source() {
    assert!(!clears_failure(false, false));
    assert!(!clears_failure(false, true));
    assert!(!clears_failure(true, true));
    assert!(clears_failure(true, false));
}
