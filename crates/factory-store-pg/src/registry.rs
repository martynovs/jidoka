//! The Projects the Factory tracks and the secrets it holds, in Postgres.

use jidoka_auth::ProjectId;
use jidoka_factory_store::{
    Admins, Error, ForgeIdentity, ForgeKey, ForgeKeyReceipt, ForgeRow, ForgeSsh, ProjectRow,
    Registry, Sealed, SecretError, Settings, forge_secret, project_token,
};
use postgres::{GenericClient, Row};

use crate::directory;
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

fn pin_repository(transaction: &mut impl GenericClient, project: &ProjectRow) -> Result<(), Error> {
    let binding = transaction
        .query_opt(
            "SELECT forge, url, repo FROM project_repositories WHERE id = $1",
            &[&project.id],
        )
        .map_err(storage)?;
    if let Some(row) = binding {
        return project.check_repository(row.get(0), row.get(1), row.get(2));
    }
    // A Project removed before repository pins existed can still have work without a known repository.
    let inserted = transaction
        .execute(
            "INSERT INTO project_repositories (id, forge, url, repo)
             SELECT $1, $2, $3, $4
             WHERE NOT EXISTS (SELECT 1 FROM issues WHERE project = $1)
               AND NOT EXISTS (SELECT 1 FROM grants WHERE project = $1)
               AND NOT EXISTS (SELECT 1 FROM merge_progress WHERE project = $1)
               AND NOT EXISTS (SELECT 1 FROM guarded_handoffs WHERE project = $1)
               AND NOT EXISTS (SELECT 1 FROM check_handoffs WHERE project = $1)
               AND NOT EXISTS (SELECT 1 FROM forge_intents WHERE project = $1)
               AND NOT EXISTS (
                   SELECT 1 FROM courses WHERE substr(issue, 1, length($1) + 1) = $1 || '#'
                       AND strpos(substr(issue, length($1) + 2), '#') = 0
               )",
            &[&project.id, &project.forge, &project.url, &project.repo],
        )
        .map_err(storage)?;
    if inserted == 0 {
        return Err(Error::ProjectRepository);
    }
    Ok(())
}

fn save_project(
    transaction: &mut impl GenericClient,
    project: &ProjectRow,
    token: Option<&Sealed>,
) -> Result<(), Error> {
    pin_repository(transaction, project)?;
    transaction
        .execute(
            "INSERT INTO projects (id, forge, url, repo, close_on_completion)
             SELECT id, forge, url, repo, $2 FROM project_repositories WHERE id = $1
             ON CONFLICT (id) DO UPDATE SET close_on_completion = excluded.close_on_completion",
            &[&project.id, &project.close_on_completion],
        )
        .map_err(storage)?;
    if let Some(token) = token {
        write_secret(transaction, &project_token(&project.id), token)?;
    }
    Ok(())
}

fn read_ssh(connection: &mut impl GenericClient, project: &str) -> Result<Option<ForgeSsh>, Error> {
    connection
        .query_opt(
            "SELECT url, host_keys FROM project_ssh WHERE project = $1",
            &[&project],
        )
        .map_err(storage)?
        .map(|row| (row.get::<_, String>(0), row.get::<_, String>(1)))
        .map(|(url, host_keys)| {
            Ok(ForgeSsh {
                url,
                host_keys: serde_json::from_str(&host_keys)
                    .map_err(|error| Error::Storage(format!("invalid Forge host keys: {error}")))?,
            })
        })
        .transpose()
}

fn read_routed_ssh(
    transaction: &mut postgres::Transaction<'_>,
    project: &str,
    outpost: &str,
    admins: &Admins,
) -> Result<Option<ForgeSsh>, Error> {
    let directory = directory::directory_of(directory::load(transaction)?, admins)?;
    if directory.routes(outpost, &ProjectId(project.to_owned())) {
        read_ssh(transaction, project)
    } else {
        Ok(None)
    }
}

fn forge_id(value: Option<String>) -> Result<Option<u64>, Error> {
    value
        .map(|id| {
            id.parse()
                .map_err(|error| Error::Storage(format!("invalid Forge key id: {error}")))
        })
        .transpose()
}

pub(crate) fn save_settings(
    tx: &mut impl postgres::GenericClient,
    settings: &Settings,
) -> Result<(), Error> {
    let polled =
        i32::try_from(settings.poll_secs).map_err(|error| Error::Storage(error.to_string()))?;
    tx.execute(
        "INSERT INTO settings (only_row, poll_secs) VALUES (1, $1)
             ON CONFLICT (only_row) DO UPDATE SET poll_secs = excluded.poll_secs",
        &[&polled],
    )
    .map_err(storage)?;
    Ok(())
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
        self.transact(|transaction| save_project(transaction, project, token))
    }

    fn project_ssh(&self, project: &str) -> Result<Option<ForgeSsh>, Error> {
        read_ssh(&mut *self.lock()?, project)
    }

    fn project_ssh_for_outpost(
        &self,
        project: &str,
        outpost: &str,
        admins: &Admins,
    ) -> Result<Option<ForgeSsh>, Error> {
        self.transact(|transaction| read_routed_ssh(transaction, project, outpost, admins))
    }

    fn set_project_with_ssh(
        &self,
        project: &ProjectRow,
        token: Option<&Sealed>,
        ssh: Option<&ForgeSsh>,
    ) -> Result<(), Error> {
        self.transact(|transaction| {
            save_project(transaction, project, token)?;
            if let Some(ssh) = ssh {
                let host_keys = serde_json::to_string(&ssh.host_keys).map_err(|error| {
                    Error::Storage(format!("cannot store Forge host keys: {error}"))
                })?;
                transaction
                    .execute(
                        "INSERT INTO project_ssh (project, url, host_keys) VALUES ($1, $2, $3)
                         ON CONFLICT (project) DO UPDATE SET url = excluded.url, host_keys = excluded.host_keys",
                        &[&project.id, &ssh.url, &host_keys],
                    )
                    .map_err(storage)?;
            } else {
                transaction
                    .execute("DELETE FROM project_ssh WHERE project = $1", &[&project.id])
                    .map_err(storage)?;
                transaction
                    .execute(
                        "UPDATE forge_keys SET revoking = TRUE WHERE project = $1 AND NOT revoking",
                        &[&project.id],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn forge_keys(&self, project: &str) -> Result<Vec<ForgeKey>, Error> {
        self.lock()?
            .query(
                "SELECT outpost, public_key, forge_id, revoking FROM forge_keys
                 WHERE project = $1 ORDER BY outpost, public_key",
                &[&project],
            )
            .map_err(storage)?
            .into_iter()
            .map(|row| {
                Ok(ForgeKey {
                    project: project.to_owned(),
                    outpost: row.get(0),
                    public_key: row.get(1),
                    forge_id: forge_id(row.get(2))?,
                    revoking: row.get(3),
                })
            })
            .collect()
    }

    fn offer_forge_key(
        &self,
        project: &str,
        outpost: &str,
        public_key: &str,
        admins: &Admins,
    ) -> Result<Option<ForgeKeyReceipt>, Error> {
        self.transact(|transaction| {
            let Some(route) = read_routed_ssh(transaction, project, outpost, admins)? else {
                return Ok(None);
            };
            let inserted = transaction
                .execute(
                    "INSERT INTO forge_keys (project, outpost, public_key) VALUES ($1, $2, $3)
                     ON CONFLICT (public_key) DO NOTHING",
                    &[&project, &outpost, &public_key],
                )
                .map_err(storage)?;
            let ready = if inserted == 0 {
                let Some(ready) = transaction
                    .query_opt(
                        "SELECT forge_id IS NOT NULL FROM forge_keys
                         WHERE project = $1 AND outpost = $2 AND public_key = $3 AND NOT revoking",
                        &[&project, &outpost, &public_key],
                    )
                    .map_err(storage)?
                    .map(|row| row.get(0))
                else {
                    return Ok(None);
                };
                ready
            } else {
                transaction
                    .execute(
                        "UPDATE forge_keys SET revoking = TRUE
                         WHERE project = $1 AND outpost = $2 AND public_key <> $3 AND NOT revoking",
                        &[&project, &outpost, &public_key],
                    )
                    .map_err(storage)?;
                false
            };
            Ok(Some(ForgeKeyReceipt { route, ready }))
        })
    }

    fn record_forge_key(&self, key: &ForgeKey, forge_id: u64) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "UPDATE forge_keys SET forge_id = $4 WHERE project = $1 AND outpost = $2 AND public_key = $3",
                    &[&key.project, &key.outpost, &key.public_key, &forge_id.to_string()],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn retire_forge_key(&self, key: &ForgeKey) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "UPDATE forge_keys SET revoking = TRUE WHERE project = $1 AND outpost = $2 AND public_key = $3 AND NOT revoking",
                    &[&key.project, &key.outpost, &key.public_key],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn forget_forge_key(&self, key: &ForgeKey) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "DELETE FROM forge_keys WHERE project = $1 AND outpost = $2 AND public_key = $3 AND revoking",
                    &[&key.project, &key.outpost, &key.public_key],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn remove_project(&self, id: &str) -> Result<bool, Error> {
        self.transact(|transaction| {
            if transaction
                .query_opt(
                    "SELECT 1 FROM forge_keys WHERE project = $1 LIMIT 1",
                    &[&id],
                )
                .map_err(storage)?
                .is_some()
            {
                return Err(Error::ProjectForgeKeys);
            }
            transaction
                .execute("DELETE FROM project_ssh WHERE project = $1", &[&id])
                .map_err(storage)?;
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
                 WHERE forges.enabled ORDER BY forges.name",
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

    fn forge_identities(&self) -> Result<Vec<ForgeIdentity>, Error> {
        Ok(self
            .lock()?
            .query("SELECT name, kind, url, api FROM sign_in_forges", &[])
            .map_err(storage)?
            .iter()
            .map(|row| ForgeIdentity {
                name: row.get(0),
                kind: row.get(1),
                url: row.get(2),
                api: row.get(3),
            })
            .collect())
    }

    fn has_sign_in_forge_history(&self) -> Result<bool, Error> {
        let row = self
            .lock()?
            .query_one("SELECT EXISTS (SELECT 1 FROM sign_in_forges)", &[])
            .map_err(storage)?;
        Ok(row.get(0))
    }

    fn set_sign_in_forge(&self, forge: &ForgeRow, secret: Option<&Sealed>) -> Result<(), Error> {
        self.transact(|transaction| {
            let previous = transaction
                .query_opt(
                    "SELECT kind, url, api FROM sign_in_forges WHERE name = $1",
                    &[&forge.name],
                )
                .map_err(storage)?;
            if let Some(row) = previous {
                forge.check_authority(row.get(0), row.get(1), row.get(2))?;
            } else if transaction
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM people WHERE forge = $1)",
                    &[&forge.name],
                )
                .map_err(storage)?
                .get(0)
            {
                return Err(Error::ForgeAuthority);
            }
            transaction
                .execute(
                    "INSERT INTO sign_in_forges (name, kind, url, api, client_id, issuer, pkce) VALUES ($1, $2, $3, $4, $5, $6, $7)
                     ON CONFLICT (name) DO UPDATE SET url = excluded.url, api = excluded.api,
                         client_id = excluded.client_id, issuer = excluded.issuer, pkce = excluded.pkce, enabled = TRUE",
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
                .execute(
                    "UPDATE sign_in_forges SET enabled = FALSE WHERE name = $1 AND enabled",
                    &[&name],
                )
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
        save_settings(&mut *self.lock()?, settings)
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
