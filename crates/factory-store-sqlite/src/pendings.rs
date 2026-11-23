//! The pending records of the Factory in SQLite: the rules of `jidoka_auth::PendingBook` applied to the record a request concerns.

use std::collections::BTreeMap;

use jidoka_auth::{Pending, PendingBook, PendingId};
use jidoka_factory_store::{Error, Pendings};
use rusqlite::{Connection, Transaction, params};

use crate::engine::{Sqlite, storage};

fn load(
    connection: &Connection,
    condition: &str,
    arguments: impl rusqlite::Params,
) -> Result<PendingBook, Error> {
    let mut statement = connection
        .prepare(&format!(
            "SELECT id, kind, payload, expires FROM pendings WHERE {condition}"
        ))
        .map_err(storage)?;
    let rows: BTreeMap<PendingId, Pending> = statement
        .query_map(arguments, |row| {
            Ok((
                PendingId(row.get(0)?),
                Pending {
                    kind: row.get(1)?,
                    payload: row.get(2)?,
                    expires: row.get(3)?,
                },
            ))
        })
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)?;
    Ok(PendingBook::restore(rows))
}

fn save(
    transaction: &Transaction<'_>,
    before: &PendingBook,
    after: &PendingBook,
) -> Result<(), Error> {
    for id in before
        .rows()
        .keys()
        .filter(|id| !after.rows().contains_key(*id))
    {
        transaction
            .execute("DELETE FROM pendings WHERE id = ?1", params![id.0])
            .map_err(storage)?;
    }
    for (id, pending) in after.rows() {
        if before.rows().get(id) != Some(pending) {
            transaction
                .execute(
                    "INSERT INTO pendings (id, kind, payload, expires) VALUES (?1, ?2, ?3, ?4)",
                    params![id.0, pending.kind, pending.payload, pending.expires],
                )
                .map_err(storage)?;
        }
    }
    Ok(())
}

impl Pendings for Sqlite {
    fn keep_pending(&self, id: &PendingId, pending: &Pending) -> Result<(), Error> {
        self.transact(|transaction| {
            let before = load(transaction, "id = ?1", params![id.0])?;
            let mut after = before.clone();
            after
                .put(id.clone(), pending.clone())
                .map_err(Error::Pending)?;
            save(transaction, &before, &after)
        })
    }

    fn take_pending(&self, id: &PendingId, kind: &str, at: i64) -> Result<Option<String>, Error> {
        // A name that no record has, which is what a stray cookie is, is answered by a read.
        if load(&*self.lock()?, "id = ?1", params![id.0])?
            .rows()
            .is_empty()
        {
            return Ok(None);
        }
        self.transact(|transaction| {
            let before = load(transaction, "id = ?1", params![id.0])?;
            let mut after = before.clone();
            let taken = after.take(id, kind, at);
            save(transaction, &before, &after)?;
            Ok(taken)
        })
    }

    fn sweep_pendings(&self, at: i64) -> Result<usize, Error> {
        self.transact(|transaction| {
            let before = load(transaction, "1 = 1", [])?;
            let mut after = before.clone();
            let removed = after.sweep(at);
            save(transaction, &before, &after)?;
            Ok(removed)
        })
    }
}
