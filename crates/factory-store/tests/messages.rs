//! A Message as a table keeps it, and what is read back that is not one.

use jidoka_factory_store::{
    FailureId, Inbox, Kind, Message, MessageId, Replier, Row, Sender, State,
};

fn message(kind: Kind, inbox: Inbox, from: Option<Sender>, state: State) -> Message {
    Message {
        kind,
        project: Some("p".to_owned()),
        inbox,
        from,
        refers: Some(MessageId(3)),
        failure: Some(FailureId(2)),
        hidden: true,
        body: "a body".to_owned(),
        state,
    }
}

#[test]
fn every_message_is_read_back_as_it_was_written() {
    let agent = || Sender::Agent {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    };
    for kind in [
        Kind::DecisionRequest,
        Kind::Escalation,
        Kind::Handoff,
        Kind::Notice,
        Kind::Reply,
        Kind::Alert,
    ] {
        for inbox in [
            Inbox::Coordinator,
            Inbox::Human,
            Inbox::Outpost("o1".to_owned()),
            Inbox::Agent {
                issue: "p#1".to_owned(),
                role: "developer".to_owned(),
            },
        ] {
            for from in [None, Some(Sender::Machine), Some(agent())] {
                for state in [
                    State::Open,
                    State::Closed(None),
                    State::Closed(Some((Replier::Coordinator, "yes".to_owned()))),
                    State::Closed(Some((Replier::Person, "no".to_owned()))),
                ] {
                    let written = message(kind, inbox.clone(), from.clone(), state);
                    let read = Message::try_from(Row::from(&written)).unwrap();
                    assert_eq!(read, written);
                }
            }
        }
    }
}

fn row() -> Row {
    Row::from(&message(Kind::Handoff, Inbox::Human, None, State::Open))
}

#[test]
fn a_row_that_is_not_a_message_is_refused_with_what_is_wrong() {
    let broken: [(&str, Row); 6] = [
        (
            "kind",
            Row {
                kind: "post".to_owned(),
                ..row()
            },
        ),
        (
            "Inbox",
            Row {
                inbox: "attic".to_owned(),
                ..row()
            },
        ),
        (
            "Inbox",
            Row {
                inbox: "agent".to_owned(),
                ..row()
            },
        ),
        (
            "from",
            Row {
                from: Some("ghost".to_owned()),
                ..row()
            },
        ),
        (
            "from",
            Row {
                from: Some("agent".to_owned()),
                ..row()
            },
        ),
        (
            "state",
            Row {
                open: true,
                by: Some("person".to_owned()),
                reply: Some("x".to_owned()),
                ..row()
            },
        ),
    ];
    for (what, row) in broken {
        let why = Message::try_from(row).unwrap_err();
        assert!(why.contains(what), "{what}: {why}");
    }
    for (by, reply) in [
        (Some("person"), None),
        (None, Some("x")),
        (Some("nobody"), Some("x")),
    ] {
        let row = Row {
            open: false,
            by: by.map(str::to_owned),
            reply: reply.map(str::to_owned),
            ..row()
        };
        assert!(Message::try_from(row).unwrap_err().contains("state"));
    }
}

#[test]
fn every_failure_is_read_back_as_it_was_written() {
    use jidoka_factory_store::{Failure, FailureRow, Resolution, Standing, Subject, Thing};

    for thing in [
        Thing::Host,
        Thing::Outpost,
        Thing::Forge,
        Thing::Worker,
        Thing::Coordinator,
    ] {
        for standing in [
            Standing::Open,
            Standing::Resolved(Resolution::Cleared),
            Standing::Resolved(Resolution::Replaced),
            Standing::Resolved(Resolution::Closed),
        ] {
            let written = Failure {
                kind: "disk_full".to_owned(),
                subject: Subject {
                    thing,
                    name: "h1".to_owned(),
                    outpost: Some("o1".to_owned()),
                    seen_by: Some("p".to_owned()),
                },
                events: 3,
                standing,
            };
            assert_eq!(
                Failure::try_from(FailureRow::from(&written)).unwrap(),
                written
            );
        }
    }
}

#[test]
fn a_failure_row_that_is_not_one_is_refused_with_what_is_wrong() {
    use jidoka_factory_store::{Failure, FailureRow};

    let row = FailureRow {
        kind: "crash".to_owned(),
        thing: "worker".to_owned(),
        name: "w1".to_owned(),
        outpost: None,
        seen_by: None,
        events: 1,
        standing: "open".to_owned(),
    };
    Failure::try_from(row.clone()).unwrap();
    let thing = FailureRow {
        thing: "planet".to_owned(),
        ..row.clone()
    };
    assert!(Failure::try_from(thing).unwrap_err().contains("planet"));
    let standing = FailureRow {
        standing: "lost".to_owned(),
        ..row
    };
    assert!(Failure::try_from(standing).unwrap_err().contains("lost"));
}
