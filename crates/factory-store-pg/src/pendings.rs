//! The pending records of the Factory in Postgres: the rules of `jidoka_auth::PendingBook` applied to the record a request concerns.

use std::collections::BTreeMap;

use jidoka_auth::{Pending, PendingBook, PendingId};
use jidoka_factory_store::{Error, Pendings};
use postgres::types::ToSql;
use postgres::{GenericClient, Transaction};

use crate::engine::{Postgres, storage};

fn load(
    client: &mut impl GenericClient,
    condition: &str,
    arguments: &[&(dyn ToSql + Sync)],
) -> Result<PendingBook, Error> {
    let rows: BTreeMap<PendingId, Pending> = client
        .query(
            &format!("SELECT id, kind, payload, expires FROM pendings WHERE {condition}"),
            arguments,
        )
        .map_err(storage)?
        .iter()
        .map(|row| {
            (
                PendingId(row.get(0)),
                Pending {
                    kind: row.get(1),
                    payload: row.get(2),
                    expires: row.get(3),
                },
            )
        })
        .collect();
    Ok(PendingBook::restore(rows))
}

fn save(
    transaction: &mut Transaction<'_>,
    before: &PendingBook,
    after: &PendingBook,
) -> Result<(), Error> {
    for id in before
        .rows()
        .keys()
        .filter(|id| !after.rows().contains_key(*id))
    {
        transaction
            .execute("DELETE FROM pendings WHERE id = $1", &[&id.0])
            .map_err(storage)?;
    }
    for (id, pending) in after.rows() {
        if before.rows().get(id) != Some(pending) {
            transaction
                .execute(
                    "INSERT INTO pendings (id, kind, payload, expires) VALUES ($1, $2, $3, $4)",
                    &[&id.0, &pending.kind, &pending.payload, &pending.expires],
                )
                .map_err(storage)?;
        }
    }
    Ok(())
}

impl Pendings for Postgres {
    fn keep_pending(&self, id: &PendingId, pending: &Pending) -> Result<(), Error> {
        self.transact(|transaction| {
            let before = load(transaction, "id = $1", &[&id.0])?;
            let mut after = before.clone();
            after
                .put(id.clone(), pending.clone())
                .map_err(Error::Pending)?;
            save(transaction, &before, &after)
        })
    }

    fn take_pending(&self, id: &PendingId, kind: &str, at: i64) -> Result<Option<String>, Error> {
        // A name that no record has, which is what a stray cookie is, is answered by a read.
        if load(&mut *self.lock()?, "id = $1", &[&id.0])?
            .rows()
            .is_empty()
        {
            return Ok(None);
        }
        self.transact(|transaction| {
            let before = load(transaction, "id = $1", &[&id.0])?;
            let mut after = before.clone();
            let taken = after.take(id, kind, at);
            save(transaction, &before, &after)?;
            Ok(taken)
        })
    }

    fn sweep_pendings(&self, at: i64) -> Result<usize, Error> {
        self.transact(|transaction| {
            let before = load(transaction, "TRUE", &[])?;
            let mut after = before.clone();
            let removed = after.sweep(at);
            save(transaction, &before, &after)?;
            Ok(removed)
        })
    }
}
