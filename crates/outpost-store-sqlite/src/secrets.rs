//! The secrets of the Outpost, in SQLite.

use jidoka_outpost_store::{Error, Sealed, Secrets};
use rusqlite::{OptionalExtension, params};

use crate::engine::{Sqlite, storage};

impl Secrets for Sqlite {
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error> {
        self.lock()?
            .query_row(
                "SELECT key, wrapped, nonce, ciphertext, last_four FROM secrets WHERE name = ?1",
                params![name],
                |row| {
                    Ok(Sealed {
                        key: row.get(0)?,
                        wrapped: row.get(1)?,
                        nonce: row.get(2)?,
                        ciphertext: row.get(3)?,
                        last_four: row.get(4)?,
                    })
                },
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
}
