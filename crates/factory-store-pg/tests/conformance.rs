//! The Factory store's conformance suite, on Postgres. It needs a database: `just itest` starts one and runs it.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step is a failed test"
)]

use std::sync::atomic::{AtomicU32, Ordering};

use jidoka_factory_store::{Key, Merges, Store, WorkerId};
use jidoka_factory_store_conformance::{
    competing_merge_decisions, conformance, merge_claims_are_exclusive,
};
use jidoka_factory_store_pg::Postgres;

static NEXT: AtomicU32 = AtomicU32::new(0);

fn url() -> String {
    std::env::var("JIDOKA_PG_URL").expect("JIDOKA_PG_URL names the database: run `just itest`")
}

fn fresh() -> Postgres {
    let schema = format!(
        "t{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    Postgres::connect(&url(), &schema).unwrap()
}

// r[verify adr-0007]
#[test]
#[ignore = "needs a Postgres: just itest"]
fn postgres_conforms() {
    conformance(fresh);
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn competing_merge_decisions_admit_one_winner() {
    let schema = format!(
        "t{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let first = Postgres::connect(&url(), &schema).unwrap();
    let second = Postgres::connect(&url(), &schema).unwrap();
    competing_merge_decisions(&first, &second);
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn postgres_merge_claims_are_held_across_connections_and_scoped_by_schema() {
    let schema = format!(
        "t{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let first = Postgres::connect(&url(), &schema).unwrap();
    let second = Postgres::connect(&url(), &schema.to_ascii_uppercase()).unwrap();
    merge_claims_are_exclusive(&first, &second);

    let separate = fresh();
    let _claim = first.try_lock_merge("widgets#3").unwrap().unwrap();
    assert!(separate.try_lock_merge("widgets#3").unwrap().is_some());
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn postgres_a_merge_guard_refuses_to_continue_after_its_connection_ends() {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("merge_fence_{}_{id}", std::process::id());
    let tag = format!("jd-merge-fence-{}-{id}", std::process::id());
    let first = Postgres::connect(&format!("{}?application_name={tag}", url()), &name).unwrap();
    let claim = first.try_lock_merge("widgets#1").unwrap().unwrap();
    let mut admin = postgres::Client::connect(&url(), postgres::NoTls).unwrap();
    let ended = admin
        .query_one(
            "SELECT pg_terminate_backend(a.pid, 5000) FROM pg_stat_activity a
             WHERE a.application_name = $1 AND EXISTS (
                 SELECT 1 FROM pg_locks WHERE pid = a.pid AND locktype = 'advisory'
             )",
            &[&tag],
        )
        .unwrap()
        .get::<_, bool>(0);
    assert!(ended);
    assert!(claim.check().is_err());

    let second = Postgres::connect(&url(), &name).unwrap();
    assert!(second.try_lock_merge("widgets#1").unwrap().is_some());
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn postgres_remembers_across_connections_and_numbers_commands_for_every_connection() {
    let schema = format!(
        "t{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let key = |issue: &str| Key {
        issue: issue.into(),
        role: "developer".into(),
    };
    let first = Postgres::connect(&url(), &schema).unwrap();
    first.place(&key("i1"), WorkerId("w1".into()), 1).unwrap();
    let second = Postgres::connect(&url(), &schema).unwrap();
    assert_eq!(second.commands_after(0, 10).unwrap().len(), 1);
    // Two Factories on one database: ids stay unique.
    assert_eq!(
        second
            .place(&key("i2"), WorkerId("w2".into()), 2)
            .unwrap()
            .0,
        2
    );
    assert_eq!(
        first.place(&key("i3"), WorkerId("w3".into()), 3).unwrap().0,
        3
    );
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn a_name_that_is_not_a_schema_and_a_database_that_is_not_there_are_errors() {
    assert!(matches!(
        Postgres::connect(&url(), "x; DROP TABLE y"),
        Err(jidoka_factory_store::Error::Storage(_))
    ));
    assert!(matches!(
        Postgres::connect("postgres://nobody@127.0.0.1:1/none", "s"),
        Err(jidoka_factory_store::Error::Storage(_))
    ));
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn the_events_have_no_gap_even_when_a_transaction_was_undone() {
    let schema = format!(
        "t{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let key = Key {
        issue: "i1".into(),
        role: "developer".into(),
    };
    let store = Postgres::connect(&url(), &schema).unwrap();
    store.place(&key, WorkerId("w1".into()), 1).unwrap();
    store.supersede(&key, WorkerId("w2".into()), 2).unwrap();
    // A refused step undoes its transaction: the next Event takes the number it would have had.
    store.place(&key, WorkerId("w3".into()), 3).unwrap_err();
    store.supersede(&key, WorkerId("w3".into()), 4).unwrap();
    let numbers: Vec<u64> = store
        .events(0, 10)
        .unwrap()
        .iter()
        .map(|event| event.seq)
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
    let moved: Vec<u64> = store
        .superseded_after(0, 10)
        .unwrap()
        .iter()
        .map(|(seq, _)| *seq)
        .collect();
    assert_eq!(moved, [1, 2]);
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn two_writers_at_once_get_distinct_numbers() {
    let schema = format!(
        "t{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let (first, second) = (
        Postgres::connect(&url(), &schema).unwrap(),
        Postgres::connect(&url(), &schema).unwrap(),
    );
    let place = |store: &Postgres, prefix: &str| {
        for number in 0..40 {
            let key = Key {
                issue: format!("{prefix}{number}"),
                role: "developer".into(),
            };
            store
                .place(&key, WorkerId(format!("{prefix}-w{number}")), 1)
                .unwrap();
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| place(&first, "a"));
        scope.spawn(|| place(&second, "b"));
    });
    let ids: Vec<u64> = first
        .commands_after(0, 1000)
        .unwrap()
        .iter()
        .map(|stored| stored.id.0)
        .collect();
    assert_eq!(ids, (1..=80).collect::<Vec<u64>>());
    let seqs: Vec<u64> = first
        .events(0, 1000)
        .unwrap()
        .iter()
        .map(|event| event.seq)
        .collect();
    assert_eq!(seqs, (1..=80).collect::<Vec<u64>>());
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn a_connection_the_database_ended_is_made_again() {
    let name = format!("reconnect{}", std::process::id());
    let tag = format!("jd-reconnect-{}", std::process::id());
    let store = Postgres::connect(&format!("{}?application_name={tag}", url()), &name).unwrap();
    store
        .place(
            &Key {
                issue: "i1".into(),
                role: "developer".into(),
            },
            WorkerId("w1".into()),
            1,
        )
        .unwrap();
    let mut admin = postgres::Client::connect(&url(), postgres::NoTls).unwrap();
    admin
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1",
            &[&tag],
        )
        .unwrap();
    // The call that finds the connection gone fails; the next one finds it back, with what was written still there.
    let mut attempts = 0;
    let commands = loop {
        attempts += 1;
        match store.commands_after(0, 10) {
            Ok(commands) => break commands,
            Err(error) => assert!(attempts < 3, "{error}"),
        }
    };
    assert_eq!(commands.len(), 1);
}
