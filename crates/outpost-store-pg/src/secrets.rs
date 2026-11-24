//! The secrets of the Outpost, in Postgres.

use jidoka_outpost_store::{Error, Sealed, Secrets};

use crate::engine::{Postgres, storage};

impl Secrets for Postgres {
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error> {
        let mut client = self.lock()?;
        Ok(client
            .query_opt(
                "SELECT key, wrapped, nonce, ciphertext, last_four FROM secrets WHERE name = $1",
                &[&name],
            )
            .map_err(storage)?
            .map(|row| Sealed {
                key: row.get(0),
                wrapped: row.get(1),
                nonce: row.get(2),
                ciphertext: row.get(3),
                last_four: row.get(4),
            }))
    }

    fn keep_secret(&self, name: &str, sealed: &Sealed) -> Result<bool, Error> {
        let kept = self
            .lock()?
            .execute(
                "INSERT INTO secrets (name, key, wrapped, nonce, ciphertext, last_four) VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (name) DO NOTHING",
                &[
                    &name,
                    &sealed.key,
                    &sealed.wrapped,
                    &sealed.nonce,
                    &sealed.ciphertext,
                    &sealed.last_four,
                ],
            )
            .map_err(storage)?;
        Ok(kept > 0)
    }
}
