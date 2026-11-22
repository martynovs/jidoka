//! The Factory on Postgres, through its command line. It needs a database: `just itest` starts one and runs it.

use std::process::Command;

use jidoka_factory_store::Store;
use jidoka_factory_store_pg::Postgres;

#[test]
#[ignore = "needs a Postgres: just itest"]
fn the_factory_decides_a_command_into_postgres() {
    let url = std::env::var("JIDOKA_PG_URL").expect("run `just itest`");
    let placed = Command::new(env!("CARGO_BIN_EXE_jidoka-factory"))
        .args([
            "place",
            "--postgres",
            &url,
            "--issue",
            "i1",
            "--role",
            "developer",
            "--worker",
            &format!("w{}", std::process::id()),
        ])
        .output()
        .unwrap();
    assert!(placed.status.success(), "{placed:?}");
    let store = Postgres::connect(&url, "jidoka").unwrap();
    assert_ne!(store.commands_after(0, 100).unwrap().len(), 0);
}
