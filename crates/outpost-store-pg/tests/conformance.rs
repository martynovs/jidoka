//! The Outpost store's conformance suite, on Postgres. It needs a database: `just itest` starts one and runs it.

#![expect(clippy::expect_used, reason = "a test: a failed step is a failed test")]

use std::sync::atomic::{AtomicU32, Ordering};

use jidoka_outpost_store::OutpostStore;
use jidoka_outpost_store_conformance::{conformance, project_install_after_restart};
use jidoka_outpost_store_pg::Postgres;

static NEXT: AtomicU32 = AtomicU32::new(0);

fn url() -> String {
    std::env::var("JIDOKA_PG_URL").expect("JIDOKA_PG_URL names the database: run `just itest`")
}

fn schema() -> String {
    format!(
        "o{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

// r[verify adr-0007]
#[test]
#[ignore = "needs a Postgres: just itest"]
fn postgres_conforms() {
    conformance(|| Postgres::connect(&url(), &schema()).unwrap());
    let name = schema();
    project_install_after_restart(|| Postgres::connect(&url(), &name).unwrap());
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn postgres_remembers_across_connections_and_refuses_what_is_not_a_schema() {
    let name = schema();
    {
        let store = Postgres::connect(&url(), &name).unwrap();
        store.record_event("working", "{}", 1).unwrap();
    }
    let reopened = Postgres::connect(&url(), &name).unwrap();
    assert_eq!(reopened.events_after(0, 10).unwrap().len(), 1);
    assert_eq!(reopened.record_event("exited", "{}", 2).unwrap(), 2);
    assert!(matches!(
        Postgres::connect(&url(), "x; DROP TABLE y"),
        Err(jidoka_outpost_store::Error::Storage(_))
    ));
    assert!(matches!(
        Postgres::connect("postgres://nobody@127.0.0.1:1/none", "s"),
        Err(jidoka_outpost_store::Error::Storage(_))
    ));
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn the_events_have_no_gap_when_a_transaction_that_wrote_one_is_undone() {
    let name = schema();
    let store = Postgres::connect(&url(), &name).unwrap();
    store.record_event("a", "{}", 1).unwrap();
    store.record_event("b", "{}", 2).unwrap();
    // Take the third number inside a transaction that is then undone, as a failure after the insert would.
    let mut other = postgres::Client::connect(&url(), postgres::NoTls).unwrap();
    other
        .batch_execute(&format!("SET search_path TO {name}"))
        .unwrap();
    let mut transaction = other.transaction().unwrap();
    transaction
        .execute("INSERT INTO events (seq, at, kind, body) SELECT COALESCE(MAX(seq), 0) + 1, 3, 'lost', '{}' FROM events", &[])
        .unwrap();
    transaction.rollback().unwrap();
    assert_eq!(
        store.record_event("c", "{}", 3).unwrap(),
        3,
        "the number the undone Event would have had"
    );
    let numbers: Vec<u64> = store
        .events_after(0, 10)
        .unwrap()
        .iter()
        .map(|event| event.seq)
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
}

#[test]
#[ignore = "needs a Postgres: just itest"]
fn two_writers_at_once_get_distinct_numbers() {
    let name = schema();
    let (first, second) = (
        Postgres::connect(&url(), &name).unwrap(),
        Postgres::connect(&url(), &name).unwrap(),
    );
    let write = |store: &Postgres| {
        for _ in 0..40 {
            store.record_event("k", "{}", 1).unwrap();
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| write(&first));
        scope.spawn(|| write(&second));
    });
    let seqs: Vec<u64> = first
        .events_after(0, 1000)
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
    let tag = format!("jd-reconnect-o-{}", std::process::id());
    let store = Postgres::connect(&format!("{}?application_name={tag}", url()), &name).unwrap();
    store.record_event("k", "{}", 1).unwrap();
    let mut admin = postgres::Client::connect(&url(), postgres::NoTls).unwrap();
    admin
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1",
            &[&tag],
        )
        .unwrap();
    let mut attempts = 0;
    let events = loop {
        attempts += 1;
        match store.events_after(0, 10) {
            Ok(events) => break events,
            Err(error) => assert!(attempts < 3, "{error}"),
        }
    };
    assert_eq!(events.len(), 1);
}
