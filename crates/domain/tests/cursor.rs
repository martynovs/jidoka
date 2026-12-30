//! The Event cursors of `jidoka_domain::cursor`, case by case.

use jidoka_domain::cursor::{Batch, Held, Sender};

fn recorded(count: u64) -> Sender {
    let mut sender = Sender::default();
    for _ in 0..count {
        sender.record();
    }
    sender
}

#[test]
fn events_are_numbered_from_one_and_sent_once() {
    let mut sender = recorded(3);
    assert_eq!(sender.recorded(), 3);
    assert_eq!(sender.send(2), Some(Batch { first: 1, last: 2 }));
    assert_eq!(sender.sent(), 2);
    assert_eq!(sender.send(2), None, "already sent");
    assert_eq!(sender.send(4), None, "not recorded");
    assert_eq!(sender.send(3), Some(Batch { first: 3, last: 3 }));
}

// r[verify adr-0007]
#[test]
fn a_resend_starts_after_what_the_factory_holds() {
    let mut sender = recorded(3);
    sender.send(3).unwrap();
    assert_eq!(sender.resend(3), Some(Batch { first: 1, last: 3 }));
    assert!(sender.hear(2));
    assert_eq!(sender.heard(), 2);
    assert_eq!(sender.resend(3), Some(Batch { first: 3, last: 3 }));
    assert_eq!(sender.resend(2), None, "nothing after what is heard");
    assert_eq!(sender.resend(9), None, "not recorded");
}

#[test]
fn an_older_answer_is_not_taken() {
    let mut sender = recorded(3);
    assert!(sender.hear(2));
    assert!(!sender.hear(1));
    assert_eq!(sender.heard(), 2);
}

#[test]
fn a_restart_forgets_what_was_sent_and_heard_but_not_what_was_recorded() {
    let mut sender = recorded(3);
    sender.send(3).unwrap();
    sender.hear(2);
    sender.restart();
    assert_eq!(
        (sender.recorded(), sender.sent(), sender.heard()),
        (3, 0, 0)
    );
}

#[test]
fn the_factory_keeps_a_batch_that_reaches_back_and_ignores_one_after_a_gap() {
    let mut held = Held::default();
    assert!(
        !held.receive(Batch { first: 2, last: 3 }),
        "a gap before it"
    );
    assert_eq!(held.up_to(), 0);
    assert!(held.receive(Batch { first: 1, last: 2 }));
    assert!(
        held.receive(Batch { first: 1, last: 3 }),
        "overlaps what is held"
    );
    assert!(
        held.receive(Batch { first: 1, last: 1 }),
        "repeats what is held"
    );
    assert_eq!(held.up_to(), 3);
    assert!(held.receive(Batch { first: 4, last: 4 }));
    assert_eq!(held.up_to(), 4);
}

#[test]
fn a_stored_cursor_restores() {
    assert_eq!(Held::at(5).up_to(), 5);
}
