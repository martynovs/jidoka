//! The sign-ins of the Factory in Postgres: the rules of `jidoka_auth::SignInBook` applied to the sign-in a change concerns, written with an
//! Event where a sign-in is made or ended, as on SQLite.

use std::collections::BTreeMap;

use jidoka_auth::{Lifetime, Method, SignIn, SignInBook, SignInId, UserId};
use jidoka_factory_store::{Error, SignInRow, SignIns, sign_in_of, sign_in_row};
use postgres::types::ToSql;
use postgres::{GenericClient, Transaction};

use crate::engine::{Postgres, signed, storage, unsigned};

const COLUMNS: &str = "id, person, method, created, last_seen";

fn decode(rows: &[postgres::Row]) -> Result<BTreeMap<SignInId, SignIn>, Error> {
    rows.iter()
        .map(|row| {
            let sign_in: SignInRow = (
                row.get(0),
                unsigned(row.get(1))?,
                row.get(2),
                row.get(3),
                row.get(4),
            );
            sign_in_of(sign_in).map_err(Error::Storage)
        })
        .collect()
}

fn load(
    client: &mut impl GenericClient,
    condition: &str,
    arguments: &[&(dyn ToSql + Sync)],
) -> Result<SignInBook, Error> {
    let rows = client
        .query(
            &format!("SELECT {COLUMNS} FROM sign_ins WHERE {condition}"),
            arguments,
        )
        .map_err(storage)?;
    Ok(SignInBook::restore(decode(&rows)?))
}

fn save(
    transaction: &mut Transaction<'_>,
    before: &SignInBook,
    after: &SignInBook,
) -> Result<(), Error> {
    for id in before
        .rows()
        .keys()
        .filter(|id| !after.rows().contains_key(*id))
    {
        transaction
            .execute("DELETE FROM sign_ins WHERE id = $1", &[&id.0])
            .map_err(storage)?;
    }
    for (id, sign_in) in after.rows() {
        if before.rows().get(id) == Some(sign_in) {
            continue;
        }
        let (id, person, method, created, last_seen) = sign_in_row(id, sign_in);
        transaction
            .execute(
                "INSERT INTO sign_ins (id, person, method, created, last_seen) VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (id) DO UPDATE SET last_seen = excluded.last_seen",
                &[&id, &signed(person)?, &method, &created, &last_seen],
            )
            .map_err(storage)?;
    }
    Ok(())
}

fn event(
    transaction: &mut Transaction<'_>,
    at: i64,
    kind: &str,
    body: &serde_json::Value,
) -> Result<(), Error> {
    let body = body.to_string();
    transaction
        .execute(
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
            &[&at, &kind, &body],
        )
        .map_err(storage)?;
    Ok(())
}

impl SignIns for Postgres {
    fn sign_in(&self, id: &SignInId, user: UserId, method: Method, at: i64) -> Result<(), Error> {
        self.transact(|transaction| {
            let before = load(transaction, "id = $1", &[&id.0])?;
            let mut after = before.clone();
            after
                .issue(id.clone(), user, method, at)
                .map_err(Error::SignIn)?;
            save(transaction, &before, &after)?;
            // The event names the User and how, and never the cookie's hash.
            event(
                transaction,
                at,
                "signed_in",
                &serde_json::json!({"user": user.0, "method": match method {
                    Method::Forge => "forge",
                    Method::Passkey => "passkey",
                }}),
            )
        })
    }

    fn look_up_sign_in(
        &self,
        id: &SignInId,
        at: i64,
        life: Lifetime,
    ) -> Result<Option<UserId>, Error> {
        // A name that no sign-in has, which is what a stray cookie is, is answered by a read, with no write transaction taken for it.
        if load(&mut *self.lock()?, "id = $1", &[&id.0])?
            .rows()
            .is_empty()
        {
            return Ok(None);
        }
        self.transact(|transaction| {
            let before = load(transaction, "id = $1", &[&id.0])?;
            let mut after = before.clone();
            let found = after.look_up(id, at, life);
            save(transaction, &before, &after)?;
            Ok(found)
        })
    }

    fn sign_out(&self, id: &SignInId, at: i64) -> Result<bool, Error> {
        self.transact(|transaction| {
            let before = load(transaction, "id = $1", &[&id.0])?;
            let mut after = before.clone();
            let was = after.end(id);
            save(transaction, &before, &after)?;
            if let Some(sign_in) = before.rows().get(id).filter(|_| was) {
                event(
                    transaction,
                    at,
                    "signed_out",
                    &serde_json::json!({"user": sign_in.user.0}),
                )?;
            }
            Ok(was)
        })
    }

    fn sweep_sign_ins(&self, at: i64, life: Lifetime) -> Result<usize, Error> {
        self.transact(|transaction| {
            let before = load(transaction, "TRUE", &[])?;
            let mut after = before.clone();
            let removed = after.sweep(at, life);
            save(transaction, &before, &after)?;
            Ok(removed)
        })
    }

    fn sign_ins_of(&self, user: UserId) -> Result<Vec<(SignInId, SignIn)>, Error> {
        let mut client = self.lock()?;
        let rows = client
            .query(
                &format!("SELECT {COLUMNS} FROM sign_ins WHERE person = $1"),
                &[&signed(user.0)?],
            )
            .map_err(storage)?;
        let mut found: Vec<_> = decode(&rows)?.into_iter().collect();
        found.sort_by_key(|(id, sign_in)| (sign_in.created, id.clone()));
        Ok(found)
    }
}
