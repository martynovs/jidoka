//! The Factory store's conformance suite, on SQLite.

use jidoka_factory_store::{
    Advance, Bound, Error, Fleet, Key, MergeEffect, Merges, MessageId, Messages, ProjectRow,
    Registry, Replier, Sender, State, Store, WorkerId,
};
use jidoka_factory_store_conformance::{
    competing_merge_decisions, conformance, merge_claims_are_exclusive,
};
use jidoka_factory_store_sqlite::Sqlite;

#[test]
fn sqlite_in_memory_conforms() {
    conformance(|| Sqlite::memory().unwrap());
}

// r[verify adr-0007]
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
fn an_upgrade_keeps_hosts_but_requires_fresh_evidence_and_remembers_it_across_restarts() {
    use jidoka_factory_store::{Advertisement, AgentPin};
    let path = std::env::temp_dir().join(format!("jidoka-pin-upgrade-{}.db", std::process::id()));
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE kinds (outpost TEXT PRIMARY KEY, names TEXT NOT NULL);
             INSERT INTO kinds VALUES ('o1','pi');
             CREATE TABLE hosts (
                outpost TEXT NOT NULL, name TEXT NOT NULL, slots INTEGER NOT NULL,
                faulty_since INTEGER, PRIMARY KEY (outpost, name)
             );
             INSERT INTO hosts VALUES ('o1','host',2,NULL);",
            )
            .unwrap();
    }
    let pin = AgentPin {
        agent: "pi".into(),
        tool: "pi".into(),
        version: "1.12.0".into(),
    };
    {
        let store = Sqlite::open(&path).unwrap();
        assert_eq!(store.hosts().unwrap().len(), 1);
        assert_eq!(store.kinds("o1").unwrap().len(), 0);
        assert_eq!(store.available_hosts("o1", "pi").unwrap().len(), 0);
        store.set_agent_pins(std::slice::from_ref(&pin), 1).unwrap();
        let ad = Advertisement {
            revision: Some(1),
            kinds: vec!["pi".into()],
            ..Advertisement::default()
        };
        assert!(store.advertise("o1", &ad).unwrap());
    }
    {
        let store = Sqlite::open(&path).unwrap();
        assert_eq!(store.agent_pins().unwrap().pins, [pin]);
        assert_eq!(store.available_hosts("o1", "pi").unwrap(), ["host"]);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn an_upgrade_keeps_only_unclaimed_workers_in_a_preparation_wait() {
    let path = std::env::temp_dir().join(format!(
        "jidoka-preparation-upgrade-{}.db",
        std::process::id()
    ));
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.execute_batch(
            "CREATE TABLE commands (id INTEGER PRIMARY KEY, issue TEXT, role TEXT, worker TEXT, status TEXT);
             CREATE TABLE ledgers (issue TEXT, role TEXT, current TEXT, PRIMARY KEY (issue, role));
             CREATE TABLE worker_hosts (worker TEXT PRIMARY KEY, outpost TEXT NOT NULL, host TEXT NOT NULL);
             CREATE TABLE hosts (outpost TEXT, name TEXT, slots INTEGER, faulty_since INTEGER, PRIMARY KEY (outpost, name));
             INSERT INTO hosts VALUES ('o1','a',2,NULL);
             INSERT INTO commands VALUES (1,'i1','developer','live','claimed'), (2,'i2','developer','new','offered');
             INSERT INTO ledgers VALUES ('i1','developer','live'), ('i2','developer','new');
             INSERT INTO worker_hosts VALUES ('live','o1','a'), ('new','o1','a');",
        ).unwrap();
    }
    for _ in 0..2 {
        let store = Sqlite::open(&path).unwrap();
        let current = store.current_workers().unwrap();
        assert_eq!(current[0].worker.0, "live");
        assert_eq!(current[0].preparation, None);
        assert_eq!(current[1].worker.0, "new");
        assert_eq!(current[1].preparation.unwrap().deadline, None);
        assert_eq!(store.bound().unwrap().len(), 2);
    }
    std::fs::remove_file(path).unwrap();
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
fn competing_merge_decisions_admit_one_winner() {
    let path = std::env::temp_dir().join(format!("jidoka-merge-cas-{}.db", std::process::id()));
    {
        let first = Sqlite::open(&path).unwrap();
        let second = Sqlite::open(&path).unwrap();
        competing_merge_decisions(&first, &second);
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn sqlite_merge_claims_exclude_other_connections_and_processes() {
    const CHILD_DB: &str = "JIDOKA_SQLITE_MERGE_CLAIMS_CHILD_DB";
    let issue = "widgets#1";
    let other_issue = "widgets#2";
    if let Some(path) = std::env::var_os(CHILD_DB) {
        let store = Sqlite::open(std::path::Path::new(&path)).unwrap();
        assert!(store.try_lock_merge(issue).unwrap().is_none());
        let _claim = store.try_lock_merge(other_issue).unwrap().unwrap();
        // Leave the claim held to exercise process exit without running the guard's destructor.
        std::process::exit(0);
    }

    let dir =
        std::env::temp_dir().join(format!("jidoka-sqlite-merge-claims-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("factory.db");
    {
        let first = Sqlite::open(&path).unwrap();
        let second = Sqlite::open(&path).unwrap();
        merge_claims_are_exclusive(&first, &second);
        let claim = first.try_lock_merge(issue).unwrap().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sqlite_merge_claims_exclude_other_connections_and_processes",
            ])
            .env(CHILD_DB, &path)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
        assert!(second.try_lock_merge(other_issue).unwrap().is_some());
        drop(claim);
        assert!(second.try_lock_merge(issue).unwrap().is_some());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_stored_legacy_merge_step_stays_worker_owned() {
    let path =
        std::env::temp_dir().join(format!("jidoka-merge-migration-{}.db", std::process::id()));
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE courses (
                     issue TEXT PRIMARY KEY, pipeline TEXT NOT NULL, state TEXT NOT NULL, step TEXT
                 );
                 CREATE TABLE pipelines (scope TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY (scope, name));
                 CREATE TABLE pipeline_steps (
                     scope TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL,
                     step TEXT NOT NULL, role TEXT NOT NULL, optional INTEGER NOT NULL,
                     PRIMARY KEY (scope, name, position)
                 );
                 CREATE TABLE pipeline_routes (
                     scope TEXT NOT NULL, name TEXT NOT NULL, step TEXT NOT NULL, outcome TEXT NOT NULL, next TEXT,
                     PRIMARY KEY (scope, name, step, outcome)
                 );
                 INSERT INTO courses VALUES ('widgets#1', 'legacy', 'at', 'merge');
                 INSERT INTO pipelines VALUES ('course/widgets#1', 'legacy');
                 INSERT INTO pipeline_steps VALUES ('course/widgets#1', 'legacy', 0, 'merge', 'merger', 0);
                 INSERT INTO pipeline_routes VALUES ('course/widgets#1', 'legacy', 'merge', 'merged', NULL);",
            )
            .unwrap();
    }
    {
        let store = Sqlite::open(&path).unwrap();
        let mut course = store.course("widgets#1").unwrap().unwrap();
        assert!(course.legacy);
        assert_eq!(
            course
                .definition
                .worker_role_of(course.definition.first_step()),
            Some("merger")
        );
        course.legacy = false;
        store
            .advance(
                "outpost",
                0,
                Some(&Advance {
                    issue: "widgets#1".to_owned(),
                    course: course.clone(),
                    next: None,
                    close: false,
                    decision: None,
                }),
                1,
            )
            .unwrap();
        assert!(store.course("widgets#1").unwrap().unwrap().legacy);
        store
            .advance(
                "outpost",
                0,
                Some(&Advance {
                    issue: "widgets#2".to_owned(),
                    course,
                    next: None,
                    close: false,
                    decision: None,
                }),
                1,
            )
            .unwrap();
    }
    {
        let store = Sqlite::open(&path).unwrap();
        assert!(store.course("widgets#1").unwrap().unwrap().legacy);
        assert!(!store.course("widgets#2").unwrap().unwrap().legacy);
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn migration_preserves_hosted_workers_but_not_unbound_retry_authority() {
    let path = std::env::temp_dir().join(format!(
        "jidoka-merge-subject-migration-{}.db",
        std::process::id()
    ));
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE worker_hosts (
                     worker TEXT PRIMARY KEY, outpost TEXT NOT NULL, host TEXT NOT NULL
                 );
                 CREATE TABLE merge_progress (
                     issue TEXT PRIMARY KEY, project TEXT NOT NULL, version INTEGER NOT NULL,
                     number INTEGER, intent TEXT, wait TEXT, wait_since INTEGER, finalized INTEGER NOT NULL,
                     decision INTEGER, return_history TEXT NOT NULL DEFAULT '[]', check_head TEXT,
                     check_since INTEGER, UNIQUE (project, number)
                 );
                 INSERT INTO worker_hosts VALUES ('w1', 'o1', 'h1');
                 INSERT INTO merge_progress (issue, project, version, finalized, decision)
                 VALUES ('widgets#1', 'widgets', 1, 0, 1);",
            )
            .unwrap();
    }
    {
        let store = Sqlite::open(&path).unwrap();
        let request = store
            .send_request("widgets", Sender::Machine, "Retry?", 1)
            .unwrap();
        assert_eq!(request, MessageId(1));
        store
            .reply(request, Replier::Coordinator, None, "retry", 2)
            .unwrap();
        let progress = store.merge_progress("widgets#1").unwrap();
        assert_eq!(
            store.bound().unwrap(),
            [Bound {
                worker: WorkerId("w1".to_owned()),
                outpost: "o1".to_owned(),
                host: Some("h1".to_owned()),
            }]
        );
        assert!(progress.decision.is_none());
        assert!(!progress.receipt);
        assert!(
            store
                .save_merge("widgets#1", &progress, MergeEffect::default(), 3)
                .unwrap()
        );
        assert_eq!(
            store.message(request).unwrap().unwrap().state,
            State::Closed(Some((Replier::Coordinator, "retry".to_owned())))
        );
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn migration_leaves_removed_projects_with_issues_or_grants_unbound() {
    let path = std::env::temp_dir().join(format!(
        "jidoka-project-repository-migration-{}.db",
        std::process::id()
    ));
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE issues (
                     project TEXT NOT NULL, number INTEGER NOT NULL, title TEXT NOT NULL,
                     PRIMARY KEY (project, number)
                 );
                 CREATE TABLE people (
                     id INTEGER PRIMARY KEY, forge TEXT NOT NULL, account_id TEXT NOT NULL,
                     username TEXT NOT NULL, factory_admin INTEGER NOT NULL
                 );
                 CREATE TABLE grants (
                     project TEXT NOT NULL, person INTEGER NOT NULL, access TEXT NOT NULL,
                     PRIMARY KEY (project, person)
                 );
                 INSERT INTO issues VALUES ('widgets', 1, 'a registered issue');
                 INSERT INTO people VALUES (1, 'forgejo', '1', 'root', 1);
                 INSERT INTO grants VALUES ('gadgets', 1, 'admin');",
            )
            .unwrap();
    }
    {
        let store = Sqlite::open(&path).unwrap();
        let project = |id: &str| ProjectRow {
            id: id.to_owned(),
            forge: "forgejo".to_owned(),
            url: "https://forge.example".to_owned(),
            repo: "acme/mirror".to_owned(),
            close_on_completion: true,
            token_last_four: String::new(),
        };
        for id in ["widgets", "gadgets"] {
            assert!(
                matches!(
                    store.set_project(&project(id), None),
                    Err(Error::ProjectRepository)
                ),
                "{id} retained authority but had no known repository"
            );
        }
        let fresh = project("sprockets");
        store.set_project(&fresh, None).unwrap();
        assert_eq!(store.projects().unwrap(), [fresh]);
    }
    std::fs::remove_file(&path).unwrap();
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
