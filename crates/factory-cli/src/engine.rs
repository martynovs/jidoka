//! Which database engine the Factory's store is on, from its command line. The Postgres arm needs a database, so the tests that reach it
//! are `just itest`'s, and this file is outside the gate's coverage floor.

use std::path::Path;

use anyhow::{Result, bail};
use jidoka_factory_store::Dynamic;
use jidoka_factory_store_pg::Postgres;
use jidoka_factory_store_sqlite::Sqlite;

/// The schema the Factory's tables are in on Postgres.
const SCHEMA: &str = "jidoka";

/// The store on the engine that the command line names: a SQLite file, or a Postgres database by URL.
///
/// # Errors
/// When both or neither is named, or the engine cannot be opened.
pub fn open(db: Option<&Path>, postgres: Option<&str>) -> Result<Dynamic> {
    match (db, postgres) {
        (Some(path), None) => Ok(Dynamic::new(Sqlite::open(path)?)),
        (None, Some(url)) => Ok(Dynamic::new(Postgres::connect(url, SCHEMA)?)),
        _ => bail!("name the database with --db (SQLite) or --postgres (a URL), one of them"),
    }
}
