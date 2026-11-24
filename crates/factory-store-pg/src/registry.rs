//! The Projects the Factory tracks and the secrets it holds, in Postgres.

use jidoka_factory_store::{
    Error, ForgeRow, ProjectRow, Registry, Sealed, SecretError, Settings, forge_secret,
    project_token,
};
use postgres::{GenericClient, Row};

use crate::engine::{Postgres, storage};

/// Keep a secret under a name, replacing the one that was there.
fn write_secret(client: &mut impl GenericClient, name: &str, sealed: &Sealed) -> Result<(), Error> {
    client
        .execute(
            "INSERT INTO secrets (name, key, wrapped, nonce, ciphertext, last_four) VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (name) DO UPDATE SET key = excluded.key, wrapped = excluded.wrapped, nonce = excluded.nonce,
                 ciphertext = excluded.ciphertext, last_four = excluded.last_four",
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
    Ok(())
}

fn sealed_of(row: &Row, first: usize) -> Sealed {
    Sealed {
        key: row.get(first),
        wrapped: row.get(first + 1),
        nonce: row.get(first + 2),
        ciphertext: row.get(first + 3),
        last_four: row.get(first + 4),
    }
}

impl Registry for Postgres {
    fn projects(&self) -> Result<Vec<ProjectRow>, Error> {
        let mut client = self.lock()?;
        Ok(client
            .query(
                "SELECT projects.id, projects.forge, projects.url, projects.repo, projects.close_on_completion,
                        COALESCE(secrets.last_four, '')
                 FROM projects LEFT JOIN secrets ON secrets.name = 'project/' || projects.id || '/token'
                 ORDER BY projects.id",
                &[],
            )
            .map_err(storage)?
            .iter()
            .map(|row| ProjectRow {
                id: row.get(0),
                forge: row.get(1),
                url: row.get(2),
                repo: row.get(3),
                close_on_completion: row.get(4),
                token_last_four: row.get(5),
            })
            .collect())
    }

    fn set_project(&self, project: &ProjectRow, token: Option<&Sealed>) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO projects (id, forge, url, repo, close_on_completion) VALUES ($1, $2, $3, $4, $5)
                     ON CONFLICT (id) DO UPDATE SET forge = excluded.forge, url = excluded.url, repo = excluded.repo,
                         close_on_completion = excluded.close_on_completion",
                    &[
                        &project.id,
                        &project.forge,
                        &project.url,
                        &project.repo,
                        &project.close_on_completion,
                    ],
                )
                .map_err(storage)?;
            if let Some(token) = token {
                write_secret(transaction, &project_token(&project.id), token)?;
            }
            Ok(())
        })
    }

    fn remove_project(&self, id: &str) -> Result<bool, Error> {
        self.transact(|transaction| {
            transaction
                .execute("DELETE FROM secrets WHERE name = $1", &[&project_token(id)])
                .map_err(storage)?;
            let removed = transaction
                .execute("DELETE FROM projects WHERE id = $1", &[&id])
                .map_err(storage)?;
            Ok(removed > 0)
        })
    }

    fn sign_in_forges(&self) -> Result<Vec<ForgeRow>, Error> {
        let mut client = self.lock()?;
        Ok(client
            .query(
                "SELECT forges.name, forges.kind, forges.url, forges.api, forges.client_id, forges.issuer, forges.pkce,
                        COALESCE(secrets.last_four, '')
                 FROM sign_in_forges AS forges LEFT JOIN secrets ON secrets.name = 'forge/' || forges.name || '/client_secret'
                 ORDER BY forges.name",
                &[],
            )
            .map_err(storage)?
            .iter()
            .map(|row| ForgeRow {
                name: row.get(0),
                kind: row.get(1),
                url: row.get(2),
                api: row.get(3),
                client_id: row.get(4),
                issuer: row.get(5),
                pkce: row.get(6),
                secret_last_four: row.get(7),
            })
            .collect())
    }

    fn set_sign_in_forge(&self, forge: &ForgeRow, secret: Option<&Sealed>) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO sign_in_forges (name, kind, url, api, client_id, issuer, pkce) VALUES ($1, $2, $3, $4, $5, $6, $7)
                     ON CONFLICT (name) DO UPDATE SET kind = excluded.kind, url = excluded.url, api = excluded.api,
                         client_id = excluded.client_id, issuer = excluded.issuer, pkce = excluded.pkce",
                    &[
                        &forge.name,
                        &forge.kind,
                        &forge.url,
                        &forge.api,
                        &forge.client_id,
                        &forge.issuer,
                        &forge.pkce,
                    ],
                )
                .map_err(storage)?;
            if let Some(secret) = secret {
                write_secret(transaction, &forge_secret(&forge.name), secret)?;
            }
            Ok(())
        })
    }

    fn remove_sign_in_forge(&self, name: &str) -> Result<bool, Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "DELETE FROM secrets WHERE name = $1",
                    &[&forge_secret(name)],
                )
                .map_err(storage)?;
            let removed = transaction
                .execute("DELETE FROM sign_in_forges WHERE name = $1", &[&name])
                .map_err(storage)?;
            Ok(removed > 0)
        })
    }

    fn settings(&self) -> Result<Settings, Error> {
        let mut client = self.lock()?;
        let row = client
            .query_opt("SELECT poll_secs FROM settings", &[])
            .map_err(storage)?;
        let Some(row) = row else {
            return Ok(Settings::default());
        };
        let polled: i32 = row.get(0);
        Ok(Settings {
            poll_secs: u32::try_from(polled).map_err(|error| Error::Storage(error.to_string()))?,
        })
    }

    fn set_settings(&self, settings: &Settings) -> Result<(), Error> {
        let polled =
            i32::try_from(settings.poll_secs).map_err(|error| Error::Storage(error.to_string()))?;
        self.lock()?
            .execute(
                "INSERT INTO settings (only_row, poll_secs) VALUES (1, $1)
                 ON CONFLICT (only_row) DO UPDATE SET poll_secs = excluded.poll_secs",
                &[&polled],
            )
            .map_err(storage)?;
        Ok(())
    }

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
                write_secret(transaction, name, &again)?;
            }
            Ok(old.len())
        })
    }
}
