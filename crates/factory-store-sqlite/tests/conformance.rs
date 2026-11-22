//! The Factory store's conformance suite, on SQLite.

use jidoka_factory_store::{Key, Store, WorkerId};
use jidoka_factory_store_conformance::conformance;
use jidoka_factory_store_sqlite::Sqlite;

#[test]
fn sqlite_in_memory_conforms() {
    conformance(|| Sqlite::memory().unwrap());
}

#[test]
fn sqlite_in_a_file_conforms_and_remembers_across_a_restart() {
    let dir = std::env::temp_dir().join(format!("jidoka-factory-store-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let counter = std::cell::Cell::new(0);
    conformance(|| {
        counter.set(counter.get() + 1);
        Sqlite::open(&dir.join(format!("{}.db", counter.get()))).unwrap()
    });
    let path = dir.join("remember.db");
    let key = Key {
        issue: "i1".into(),
        role: "developer".into(),
    };
    {
        let store = Sqlite::open(&path).unwrap();
        store.place(&key, WorkerId("w1".into()), 1).unwrap();
    }
    let reopened = Sqlite::open(&path).unwrap();
    assert_eq!(reopened.commands_after(0, 10).unwrap().len(), 1);
    assert_eq!(
        reopened.supersede(&key, WorkerId("w2".into()), 2).unwrap(),
        jidoka_factory_store::CommandId(2)
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn a_file_that_is_not_a_database_is_a_storage_error() {
    let path = std::env::temp_dir().join(format!("jidoka-not-a-db-{}", std::process::id()));
    std::fs::write(
        &path,
        "this is not a database, and it is long enough to be taken for one ".repeat(40),
    )
    .unwrap();
    assert!(matches!(
        Sqlite::open(&path),
        Err(jidoka_factory_store::Error::Storage(_))
    ));
    assert!(matches!(
        Sqlite::open(&std::env::temp_dir()),
        Err(jidoka_factory_store::Error::Storage(_))
    ));
    drop(std::fs::remove_file(&path));
}

#[test]
fn a_store_of_any_engine_passes_what_the_engine_passes() {
    conformance(|| jidoka_factory_store::Dynamic::new(Sqlite::memory().unwrap()));
}

#[test]
fn two_connections_to_one_file_write_without_being_refused() {
    let path = std::env::temp_dir().join(format!("jidoka-busy-{}.db", std::process::id()));
    let (first, second) = (Sqlite::open(&path).unwrap(), Sqlite::open(&path).unwrap());
    let key = |issue: String| Key {
        issue,
        role: "developer".into(),
    };
    let place = |store: &Sqlite, prefix: &str| {
        (0..150)
            .filter(|number| {
                store
                    .place(
                        &key(format!("{prefix}{number}")),
                        WorkerId(format!("{prefix}-w{number}")),
                        1,
                    )
                    .is_err()
            })
            .count()
    };
    let (failed_a, failed_b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| place(&first, "a"));
        let b = scope.spawn(|| place(&second, "b"));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!((failed_a, failed_b), (0, 0), "a writer waits for the other");
    assert_eq!(first.commands_after(0, 1000).unwrap().len(), 300);
    drop(std::fs::remove_file(&path));
    drop(std::fs::remove_file(format!("{}-wal", path.display())));
    drop(std::fs::remove_file(format!("{}-shm", path.display())));
}
