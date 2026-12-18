//! A Host that fails: no new work past the fast threshold, a replacement past the slow one onto a Host that is not affected and has a slot free.

use std::collections::BTreeMap;

use jidoka_domain::hosts::{Hosts, Move, Placed};

fn hosts(
    slots: &[(&str, usize)],
    faulty: &[(&str, i64)],
    workers: &[(&str, &str, i64, i64)],
) -> Hosts {
    Hosts::restore(
        slots
            .iter()
            .map(|(host, count)| ((*host).to_owned(), *count))
            .collect(),
        faulty
            .iter()
            .map(|(host, since)| ((*host).to_owned(), *since))
            .collect::<BTreeMap<_, _>>(),
        workers
            .iter()
            .map(|(worker, host, fast, slow)| {
                (
                    (*worker).to_owned(),
                    Placed {
                        host: (*host).to_owned(),
                        fast: *fast,
                        slow: *slow,
                    },
                )
            })
            .collect(),
    )
}

fn moved(worker: &str, to: &str) -> Move {
    Move {
        worker: worker.to_owned(),
        to: to.to_owned(),
    }
}

#[test]
fn a_host_takes_new_work_while_it_has_a_slot_and_no_fault_older_than_the_fast_threshold() {
    let slots = [("h1", 2), ("h2", 1)];
    let busy = hosts(&slots, &[], &[("w1", "h1", 5, 10), ("w2", "h2", 5, 10)]);
    // A Host that is not known takes nothing; a full one takes nothing; one with a slot free takes work.
    assert!(!busy.takes("nowhere", 5, 0));
    assert!(!busy.takes("h2", 5, 0));
    assert!(busy.takes("h1", 5, 0));
    // A fault does not stop new work until it is older than the threshold of the Role asking, whatever the Roles before it said.
    let faulty = hosts(&slots, &[("h1", 10)], &[]);
    assert!(faulty.takes("h1", 3, 10));
    assert!(faulty.takes("h1", 3, 13));
    assert!(!faulty.takes("h1", 3, 14));
    assert!(faulty.takes("h1", 4, 14));
    // A fault that has cleared is no fault.
    assert!(hosts(&slots, &[], &[]).takes("h1", 3, 99));
}

#[test]
fn a_worker_is_replaced_past_the_slow_threshold_and_not_before() {
    let slots = [("h1", 2), ("h2", 2)];
    let one = hosts(&slots, &[("h1", 10)], &[("w1", "h1", 2, 5)]);
    assert_eq!(one.sweep(10), []);
    assert_eq!(one.sweep(15), [], "at the threshold, not past it");
    assert_eq!(one.sweep(16), [moved("w1", "h2")]);
}

#[test]
fn only_the_workers_of_an_affected_host_are_replaced_and_each_to_a_host_that_is_not_affected_with_a_slot_free()
 {
    // w1 and w2 are on the failing h1; w3 is on h2, which is healthy; h3 is affected too, and h4 is full.
    let slots = [("h1", 3), ("h2", 3), ("h3", 3), ("h4", 1)];
    let world = hosts(
        &slots,
        &[("h1", 0), ("h3", 0)],
        &[
            ("w1", "h1", 1, 2),
            ("w2", "h1", 1, 2),
            ("w3", "h2", 1, 2),
            ("w4", "h4", 1, 2),
        ],
    );
    // The Host with the lowest name that is healthy and has room: h2 takes both, as it has the room.
    assert_eq!(world.sweep(3), [moved("w1", "h2"), moved("w2", "h2")]);
}

#[test]
fn the_slots_a_replacement_takes_are_not_there_for_the_next_and_a_worker_with_nowhere_to_go_stays()
{
    // One slot is free on the healthy host, and two Workers are due.
    let slots = [("h1", 2), ("h2", 2)];
    let world = hosts(
        &slots,
        &[("h1", 0)],
        &[("w1", "h1", 1, 2), ("w2", "h1", 1, 2), ("w3", "h2", 1, 2)],
    );
    assert_eq!(world.sweep(3), [moved("w1", "h2")]);
    // Both are due all the same, though only one has somewhere to go.
    assert_eq!(world.overdue(3), ["w1", "w2"]);
    assert_eq!(world.overdue(2), Vec::<String>::new());
    // Looked at alone, each due Worker finds the slot the sweep gives the first, which the other still holds; one not due finds none.
    assert_eq!(world.room_for("w2", 3).as_deref(), Some("h2"));
    assert_eq!(world.room_for("w1", 3).as_deref(), Some("h2"));
    assert_eq!(world.room_for("w1", 2), None);
    assert_eq!(world.room_for("w3", 3), None);
    assert_eq!(world.room_for("nobody", 3), None);
    // Where every other Host is affected, no Worker goes.
    let all = hosts(&slots, &[("h1", 0), ("h2", 0)], &[("w1", "h1", 1, 2)]);
    assert_eq!(all.sweep(3), []);
    // A Worker with its own slow threshold waits for that one.
    let roles = hosts(
        &slots,
        &[("h1", 0)],
        &[("w1", "h1", 1, 2), ("w2", "h1", 1, 5)],
    );
    assert_eq!(roles.sweep(3), [moved("w1", "h2")]);
    assert_eq!(roles.sweep(6), [moved("w1", "h2"), moved("w2", "h2")]);
}

#[test]
fn new_work_goes_to_the_host_with_the_lowest_name_that_takes_it() {
    let slots = [("h1", 1), ("h2", 1), ("h3", 1)];
    let at = |faulty: &[(&str, i64)], workers: &[(&str, &str, i64, i64)], now: i64| {
        hosts(&slots, faulty, workers).place(3, now)
    };
    assert_eq!(at(&[], &[], 0).as_deref(), Some("h1"));
    // A Host that is full, or whose fault is older than the threshold, is passed over.
    assert_eq!(at(&[], &[("w1", "h1", 3, 9)], 0).as_deref(), Some("h2"));
    assert_eq!(at(&[("h1", 0)], &[], 3).as_deref(), Some("h1"));
    assert_eq!(at(&[("h1", 0)], &[], 4).as_deref(), Some("h2"));
    // With none to take it, there is none.
    assert_eq!(at(&[("h1", 0), ("h2", 0)], &[("w3", "h3", 3, 9)], 4), None);
    assert_eq!(hosts(&[], &[], &[]).place(3, 0), None);
}

#[test]
fn pressured_host_rejects_new_work_and_replacements_without_moving_its_own_workers() {
    let slots = [("h1", 2), ("h2", 1)];
    let pressured: std::collections::BTreeSet<String> = ["h1".to_owned()].into_iter().collect();
    let world = hosts(&slots, &[], &[("w1", "h1", 1, 2)]).with_pressured(pressured);
    assert!(!world.takes("h1", 1, 0));
    assert_eq!(world.place(1, 0).as_deref(), Some("h2"));
    // Running Workers on a pressured Host stay put.
    assert_eq!(world.sweep(10), []);
    // A pressured Host is not chosen as a replacement target for a faulty Host either.
    let faulty_h2 = hosts(&slots, &[("h2", 0)], &[("w2", "h2", 1, 2)])
        .with_pressured(["h1".to_owned()].into_iter().collect());
    assert_eq!(faulty_h2.sweep(3), []);
}
