//! The secrets of the Outpost, in SQLite.

use jidoka_outpost_store::{Error, Sealed, SecretError, Secrets};
use rusqlite::{OptionalExtension, params};

use crate::engine::{Sqlite, storage};

fn sealed_of(row: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<Sealed> {
    Ok(Sealed {
        key: row.get(first)?,
        wrapped: row.get(first + 1)?,
        nonce: row.get(first + 2)?,
        ciphertext: row.get(first + 3)?,
        last_four: row.get(first + 4)?,
    })
}

impl Secrets for Sqlite {
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error> {
        self.lock()?
            .query_row(
                "SELECT key, wrapped, nonce, ciphertext, last_four FROM secrets WHERE name = ?1",
                params![name],
                |row| sealed_of(row, 0),
            )
            .optional()
            .map_err(storage)
    }

    fn keep_secret(&self, name: &str, sealed: &Sealed) -> Result<bool, Error> {
        let kept = self
            .lock()?
            .execute(
                "INSERT INTO secrets (name, key, wrapped, nonce, ciphertext, last_four) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (name) DO NOTHING",
                params![
                    name,
                    sealed.key,
                    sealed.wrapped,
                    sealed.nonce,
                    sealed.ciphertext,
                    sealed.last_four
                ],
            )
            .map_err(storage)?;
        Ok(kept > 0)
    }

    fn rewrap_secrets(
        &self,
        current: &str,
        rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, SecretError>,
    ) -> Result<usize, Error> {
        self.transact(|transaction| {
            let mut statement = transaction
                .prepare(
                    "SELECT name, key, wrapped, nonce, ciphertext, last_four FROM secrets WHERE key <> ?1 ORDER BY name",
                )
                .map_err(storage)?;
            let old = statement
                .query_map(params![current], |row| {
                    Ok((row.get::<_, String>(0)?, sealed_of(row, 1)?))
                })
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            drop(statement);
            for (name, sealed) in &old {
                let again = rewrap(name, sealed).map_err(|error| {
                    Error::Storage(format!("the secret {name} could not be sealed again: {error}"))
                })?;
                transaction
                    .execute(
                        "UPDATE secrets SET key = ?2, wrapped = ?3, nonce = ?4, ciphertext = ?5, last_four = ?6 WHERE name = ?1",
                        params![
                            name,
                            again.key,
                            again.wrapped,
                            again.nonce,
                            again.ciphertext,
                            again.last_four
                        ],
                    )
                    .map_err(storage)?;
            }
            Ok(old.len())
        })
    }
}
