//! The passkey ceremonies when the port to authenticators or the store does not do what they ask: what a person is told, and what is kept.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use jidoka_auth::{
    Account, Asserted, Ceremony, Method, PasskeyFailure, Passkeys, Registered, UserId,
};
use jidoka_factory_cli::cookie;
use jidoka_factory_cli::passkey::{Passkey, Refusal};
use jidoka_factory_store::{People, SignIns};
use jidoka_factory_store_sqlite::Sqlite;

/// A port that answers what it was told to, whatever it is asked.
#[derive(Clone)]
struct Scripted {
    started: Result<Ceremony, PasskeyFailure>,
    registered: Result<Registered, PasskeyFailure>,
    asserted: Result<Asserted, PasskeyFailure>,
}

impl Default for Scripted {
    fn default() -> Self {
        Self {
            started: Ok(Ceremony {
                challenge: "{}".to_owned(),
                state: "state".to_owned(),
            }),
            registered: Ok(Registered {
                credential: b"new".to_vec(),
                record: "record".to_owned(),
            }),
            asserted: Ok(Asserted {
                credential: b"bobs".to_vec(),
                record: None,
            }),
        }
    }
}

impl Passkeys for Scripted {
    fn start_registration(
        &self,
        _: u64,
        _: &str,
        _: &[Vec<u8>],
    ) -> Result<Ceremony, PasskeyFailure> {
        self.started.clone()
    }
    fn finish_registration(&self, _: &str, _: &str) -> Result<Registered, PasskeyFailure> {
        self.registered.clone()
    }
    fn start_sign_in(&self, _: &[String]) -> Result<Ceremony, PasskeyFailure> {
        self.started.clone()
    }
    fn finish_sign_in(&self, _: &str, _: &str, _: &[String]) -> Result<Asserted, PasskeyFailure> {
        self.asserted.clone()
    }
}

fn admins() -> Arc<Vec<(String, String)>> {
    Arc::new(vec![("gitlab".to_owned(), "root".to_owned())])
}

struct World {
    store: Arc<Sqlite>,
    path: std::path::PathBuf,
}

impl World {
    /// A store in a file with `root`, `bob` (who has a passkey) and `carol`, which another connection can break.
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "jidoka-passkey-{}-{}",
            std::process::id(),
            jidoka_factory_cli::clock::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}.db", COUNT.fetch_add(1, Ordering::Relaxed)));
        let store = Arc::new(Sqlite::open(&path).unwrap());
        let account = |id: &str, name: &str| Account {
            forge: "gitlab".to_owned(),
            id: id.to_owned(),
            username: name.to_owned(),
        };
        store
            .change_directory(&admins(), 1, "users", &mut |directory| {
                let root = directory.forge_sign_in(&account("1", "root"), 1)?;
                directory.invite(root, "gitlab", "bob", i64::MAX)?;
                directory.invite(root, "gitlab", "carol", i64::MAX)?;
                directory.forge_sign_in(&account("2", "bob"), 2)?;
                directory.forge_sign_in(&account("3", "carol"), 3).map(drop)
            })
            .unwrap();
        store
            .register_passkey(&admins(), 4, UserId(2), b"bobs", "bobs record")
            .unwrap();
        Self { store, path }
    }

    fn passkey(&self, port: Scripted) -> Passkey<Sqlite> {
        Passkey::new(Arc::clone(&self.store), Arc::new(port), admins())
    }

    /// Another connection takes a table away, as a failing disk or a bad migration would.
    fn lose(&self, table: &str) {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .execute(&format!("DROP TABLE {table}"), [])
            .unwrap();
    }
}

fn failed<T>(result: &Result<T, Refusal>) -> bool {
    matches!(result, Err(Refusal::Failed(_)))
}

fn refused<T>(result: &Result<T, Refusal>) -> bool {
    matches!(result, Err(Refusal::Refused(_)))
}

/// A ceremony of `kind` begun for `user`, and the cookie value of the browser that holds it.
fn begun(world: &World, kind: &str, user: u64) -> String {
    use jidoka_auth::Pending;
    use jidoka_factory_store::Pendings;
    let value = cookie::new_value().unwrap();
    world
        .store
        .keep_pending(
            &cookie::pending_id_of(&value),
            &Pending {
                kind: kind.to_owned(),
                payload: serde_json::json!({"user": user, "state": "state"}).to_string(),
                expires: i64::MAX,
            },
        )
        .unwrap();
    value
}

#[test]
fn a_port_that_cannot_begin_or_a_user_that_is_not_one_begins_nothing() {
    let world = World::new();
    let broken = Scripted {
        started: Err(PasskeyFailure::Unreadable("a record".to_owned())),
        ..Scripted::default()
    };
    assert!(failed(
        &world.passkey(broken.clone()).start_registration(UserId(2))
    ));
    assert!(failed(
        &world.passkey(broken).start_sign_in("gitlab", "bob")
    ));
    let port = world.passkey(Scripted::default());
    assert!(refused(&port.start_registration(UserId(99))));
    // carol has no passkey, and nobody else's account is hers.
    assert!(refused(&port.start_sign_in("gitlab", "carol")));
    assert!(refused(&port.start_sign_in("gitlab", "Bob")));
    port.start_sign_in("gitlab", "bob").unwrap();
}

#[test]
fn what_the_port_refuses_is_a_refusal_and_what_it_names_that_was_not_offered_signs_no_one_in() {
    let world = World::new();
    let refusing = Scripted {
        registered: Err(PasskeyFailure::Refused("wrong origin".to_owned())),
        asserted: Err(PasskeyFailure::Unreadable("not json".to_owned())),
        ..Scripted::default()
    };
    let port = world.passkey(refusing);
    let value = begun(&world, "passkey-registration", 3);
    assert!(refused(&port.finish_registration(
        UserId(3),
        Some(&value),
        "answer"
    )));
    let value = begun(&world, "passkey-sign-in", 2);
    assert!(refused(&port.finish_sign_in(Some(&value), "answer")));

    let stranger = Scripted {
        asserted: Ok(Asserted {
            credential: b"someone else's".to_vec(),
            record: None,
        }),
        ..Scripted::default()
    };
    let value = begun(&world, "passkey-sign-in", 2);
    assert!(refused(
        &world
            .passkey(stranger)
            .finish_sign_in(Some(&value), "answer")
    ));
    assert_eq!(world.store.sign_ins_of(UserId(2)).unwrap().len(), 0);

    // A ceremony of the other kind, or with a payload that is not one, is not this one.
    let value = begun(&world, "passkey-registration", 2);
    assert!(refused(&port.finish_sign_in(Some(&value), "answer")));
}

#[test]
fn a_credential_another_user_has_is_not_registered_again_and_a_changed_record_is_kept() {
    let world = World::new();
    let taken = Scripted {
        registered: Ok(Registered {
            credential: b"bobs".to_vec(),
            record: "stolen".to_owned(),
        }),
        ..Scripted::default()
    };
    let value = begun(&world, "passkey-registration", 3);
    assert!(refused(&world.passkey(taken).finish_registration(
        UserId(3),
        Some(&value),
        "answer"
    )));
    assert_eq!(
        world.store.passkey_records(UserId(2)).unwrap()[0].1,
        "bobs record"
    );

    let later = Scripted {
        asserted: Ok(Asserted {
            credential: b"bobs".to_vec(),
            record: Some("bobs record, later".to_owned()),
        }),
        ..Scripted::default()
    };
    let value = begun(&world, "passkey-sign-in", 2);
    let set = world
        .passkey(later)
        .finish_sign_in(Some(&value), "answer")
        .unwrap();
    assert!(set.starts_with("__Host-signin="));
    assert_eq!(
        world.store.passkey_records(UserId(2)).unwrap()[0].1,
        "bobs record, later"
    );
    let methods: Vec<_> = world
        .store
        .sign_ins_of(UserId(2))
        .unwrap()
        .into_iter()
        .map(|(_, sign_in)| sign_in.method)
        .collect();
    assert_eq!(methods, [Method::Passkey]);
}

#[test]
fn a_store_that_fails_is_a_failure_of_the_factory_and_signs_no_one_in() {
    let port = Scripted::default;

    let world = World::new();
    world.lose("pendings");
    assert!(failed(&world.passkey(port()).start_registration(UserId(2))));
    assert!(failed(
        &world.passkey(port()).start_sign_in("gitlab", "bob")
    ));
    assert!(failed(
        &world.passkey(port()).finish_sign_in(Some("held"), "answer")
    ));

    let world = World::new();
    let value = begun(&world, "passkey-registration", 3);
    world.lose("passkey_records");
    world.lose("passkeys");
    assert!(failed(&world.passkey(port()).finish_registration(
        UserId(3),
        Some(&value),
        "answer"
    )));
    assert!(failed(
        &world.passkey(port()).start_sign_in("gitlab", "bob")
    ));

    let world = World::new();
    let value = begun(&world, "passkey-sign-in", 2);
    world.lose("sign_ins");
    assert!(failed(
        &world.passkey(port()).finish_sign_in(Some(&value), "answer")
    ));

    let world = World::new();
    world.lose("people");
    assert!(failed(&world.passkey(port()).start_registration(UserId(2))));
    assert!(failed(
        &world.passkey(port()).start_sign_in("gitlab", "bob")
    ));
}
