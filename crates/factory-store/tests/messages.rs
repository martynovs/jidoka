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

#[test]
fn a_directory_is_read_back_from_its_rows_as_it_was_written() {
    use jidoka_auth::{Access, Account, Directory, ProjectId, UserId};
    use jidoka_factory_store::DirectoryRows;

    let admins = [("gitlab".to_owned(), "root".to_owned())];
    let mut directory = Directory::restore(jidoka_auth::Snapshot::default(), &admins);
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    let root = directory.forge_sign_in(&account("1", "root"), 0).unwrap();
    directory.invite(root, "gitlab", "bob", 50).unwrap();
    directory.invite(root, "gitlab", "bob", 60).unwrap();
    directory.register_passkey(root, b"a").unwrap();
    directory.register_passkey(root, b"b").unwrap();
    let widgets = ProjectId("widgets".to_owned());
    directory.adopt(root, &widgets).unwrap();
    directory
        .grant(root, &widgets, root, Access::Admin)
        .unwrap();
    directory.register_outpost(root, "o1").unwrap();

    let snapshot = directory.snapshot();
    let rows = DirectoryRows::from(&snapshot);
    assert_eq!(rows.users.len(), 1);
    assert_eq!(rows.passkeys.len(), 2);
    assert_eq!(
        rows.invitations.len(),
        2,
        "two outstanding, in the order they were made"
    );
    let back = jidoka_auth::Snapshot::try_from(rows).unwrap();
    assert_eq!(back, snapshot);
    let mut restored = Directory::restore(back, &admins);
    // It goes on where it stood: the next User is the next number, and the Forge sign-in is closed to the one with a passkey.
    restored.invite(UserId(1), "gitlab", "eve", 70).unwrap();
    let eve = restored.forge_sign_in(&account("2", "eve"), 1).unwrap();
    assert_eq!(eve, UserId(2));
    assert_eq!(
        restored.forge_sign_in(&account("1", "root"), 1),
        Err(jidoka_auth::Refusal::ForgeSignInClosed)
    );
}

#[test]
fn rows_that_are_not_a_directory_are_refused_with_what_is_wrong() {
    use jidoka_auth::Snapshot;
    use jidoka_factory_store::DirectoryRows;

    let stray = DirectoryRows {
        passkeys: vec![(7, b"k".to_vec())],
        ..DirectoryRows::default()
    };
    assert!(
        Snapshot::try_from(stray)
            .unwrap_err()
            .contains("passkey of the User 7")
    );
    let grant = DirectoryRows {
        grants: vec![("p".to_owned(), 1, "owner".to_owned())],
        ..DirectoryRows::default()
    };
    assert!(Snapshot::try_from(grant).unwrap_err().contains("owner"));
}
