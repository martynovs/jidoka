//! The secrets of the Outpost, in Postgres.

use jidoka_outpost_store::{Error, Sealed, SecretError, Secrets};
use postgres::Row;

use crate::engine::{Postgres, storage};

fn sealed_of(row: &Row, first: usize) -> Sealed {
    Sealed {
        key: row.get(first),
        wrapped: row.get(first + 1),
        nonce: row.get(first + 2),
        ciphertext: row.get(first + 3),
        last_four: row.get(first + 4),
    }
}

impl Secrets for Postgres {
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error> {
        let mut client = self.lock()?;
        Ok(client
            .query_opt(
                "SELECT key, wrapped, nonce, ciphertext, last_four FROM secrets WHERE name = $1",
                &[&name],
            )
            .map_err(storage)?
            .map(|row| sealed_of(&row, 0)))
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

    fn rewrap_secrets(
        &self,
        current: &str,
        rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, SecretError>,
    ) -> Result<usize, Error> {
        self.transact(|transaction| {
            let old: Vec<(String, Sealed)> = transaction
                .query(
                    "SELECT name, key, wrapped, nonce, ciphertext, last_four FROM secrets WHERE key <> $1 ORDER BY name",
                    &[&current],
                )
                .map_err(storage)?
                .iter()
                .map(|row| (row.get(0), sealed_of(row, 1)))
                .collect();
            for (name, sealed) in &old {
                let again = rewrap(name, sealed).map_err(|error| {
                    Error::Storage(format!("the secret {name} could not be sealed again: {error}"))
                })?;
                transaction
                    .execute(
                        "UPDATE secrets SET key = $2, wrapped = $3, nonce = $4, ciphertext = $5, last_four = $6 WHERE name = $1",
                        &[
                            name,
                            &again.key,
                            &again.wrapped,
                            &again.nonce,
                            &again.ciphertext,
                            &again.last_four,
                        ],
                    )
                    .map_err(storage)?;
            }
            Ok(old.len())
        })
    }
}
