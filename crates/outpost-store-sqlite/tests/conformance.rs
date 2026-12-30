//! The Outpost store's conformance suite, on SQLite.

use jidoka_outpost_store::OutpostStore;
use jidoka_outpost_store_conformance::{conformance, project_install_after_restart};
use jidoka_outpost_store_sqlite::Sqlite;

#[test]
fn sqlite_in_memory_conforms() {
    conformance(|| Sqlite::memory().unwrap());
}

// r[verify adr-0007]
#[test]
fn sqlite_in_a_file_conforms_and_remembers_across_a_restart() {
    let dir = std::env::temp_dir().join(format!("jidoka-outpost-store-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let counter = std::cell::Cell::new(0);
    conformance(|| {
        counter.set(counter.get() + 1);
        Sqlite::open(&dir.join(format!("{}.db", counter.get()))).unwrap()
    });
    let path = dir.join("remember.db");
    {
        let store = Sqlite::open(&path).unwrap();
        store.record_event("working", "{}", 1).unwrap();
    }
    let reopened = Sqlite::open(&path).unwrap();
    assert_eq!(reopened.events_after(0, 10).unwrap().len(), 1);
    assert_eq!(reopened.record_event("exited", "{}", 2).unwrap(), 2);
    project_install_after_restart(|| Sqlite::open(&dir.join("install.db")).unwrap());
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn a_file_that_is_not_a_database_is_a_storage_error() {
    let path = std::env::temp_dir().join(format!("jidoka-outpost-not-a-db-{}", std::process::id()));
    std::fs::write(
        &path,
        "this is not a database, and it is long enough to be taken for one ".repeat(40),
    )
    .unwrap();
    assert!(matches!(
        Sqlite::open(&path),
        Err(jidoka_outpost_store::Error::Storage(_))
    ));
    assert!(matches!(
        Sqlite::open(&std::env::temp_dir()),
        Err(jidoka_outpost_store::Error::Storage(_))
    ));
    drop(std::fs::remove_file(&path));
}

#[test]
fn a_store_of_any_engine_passes_what_the_engine_passes() {
    conformance(|| jidoka_outpost_store::Dynamic::new(Sqlite::memory().unwrap()));
}
