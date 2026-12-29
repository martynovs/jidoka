//! The Projects the Factory tracks and the secrets it holds, in SQLite.

use jidoka_auth::ProjectId;
use jidoka_factory_store::{
    Admins, Error, ForgeIdentity, ForgeKey, ForgeKeyReceipt, ForgeRow, ForgeSsh, ProjectRow,
    Registry, Sealed, SecretError, Settings, forge_secret, project_token,
};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::directory;
use crate::engine::{Sqlite, storage};

/// Keep a secret under a name, replacing the one that was there.
fn write_secret(transaction: &Transaction<'_>, name: &str, sealed: &Sealed) -> Result<(), Error> {
    transaction
        .execute(
            "INSERT INTO secrets (name, key, wrapped, nonce, ciphertext, last_four) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (name) DO UPDATE SET key = excluded.key, wrapped = excluded.wrapped, nonce = excluded.nonce,
                 ciphertext = excluded.ciphertext, last_four = excluded.last_four",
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
    Ok(())
}

fn sealed_of(row: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<Sealed> {
    Ok(Sealed {
        key: row.get(first)?,
        wrapped: row.get(first + 1)?,
        nonce: row.get(first + 2)?,
        ciphertext: row.get(first + 3)?,
        last_four: row.get(first + 4)?,
    })
}

fn pin_repository(transaction: &Transaction<'_>, project: &ProjectRow) -> Result<(), Error> {
    let binding = transaction
        .query_row(
            "SELECT forge, url, repo FROM project_repositories WHERE id = ?1",
            params![project.id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    if let Some((forge, url, repo)) = binding {
        return project.check_repository(&forge, &url, &repo);
    }
    // A Project removed before repository pins existed can still have work without a known repository.
    let inserted = transaction
        .execute(
            "INSERT INTO project_repositories (id, forge, url, repo)
             SELECT ?1, ?2, ?3, ?4
             WHERE NOT EXISTS (SELECT 1 FROM issues WHERE project = ?1)
               AND NOT EXISTS (SELECT 1 FROM grants WHERE project = ?1)
               AND NOT EXISTS (SELECT 1 FROM merge_progress WHERE project = ?1)
               AND NOT EXISTS (SELECT 1 FROM guarded_handoffs WHERE project = ?1)
               AND NOT EXISTS (SELECT 1 FROM check_handoffs WHERE project = ?1)
               AND NOT EXISTS (SELECT 1 FROM forge_intents WHERE project = ?1)
               AND NOT EXISTS (
                   SELECT 1 FROM courses WHERE substr(issue, 1, length(?1) + 1) = ?1 || '#'
                       AND instr(substr(issue, length(?1) + 2), '#') = 0
               )",
            params![project.id, project.forge, project.url, project.repo],
        )
        .map_err(storage)?;
    if inserted == 0 {
        return Err(Error::ProjectRepository);
    }
    Ok(())
}

fn save_project(
    transaction: &Transaction<'_>,
    project: &ProjectRow,
    token: Option<&Sealed>,
) -> Result<(), Error> {
    pin_repository(transaction, project)?;
    transaction
        .execute(
            "INSERT INTO projects (id, forge, url, repo, close_on_completion)
             SELECT id, forge, url, repo, ?2 FROM project_repositories WHERE id = ?1
             ON CONFLICT (id) DO UPDATE SET close_on_completion = excluded.close_on_completion",
            params![project.id, project.close_on_completion],
        )
        .map_err(storage)?;
    if let Some(token) = token {
        write_secret(transaction, &project_token(&project.id), token)?;
    }
    Ok(())
}

fn read_ssh(connection: &rusqlite::Connection, project: &str) -> Result<Option<ForgeSsh>, Error> {
    connection
        .query_row(
            "SELECT url, host_keys FROM project_ssh WHERE project = ?1",
            params![project],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(storage)?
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
    transaction: &Transaction<'_>,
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

pub(crate) fn save_settings(tx: &rusqlite::Connection, settings: &Settings) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO settings (only_row, poll_secs) VALUES (1, ?1)
             ON CONFLICT (only_row) DO UPDATE SET poll_secs = excluded.poll_secs",
        params![settings.poll_secs],
    )
    .map_err(storage)?;
    Ok(())
}

impl Registry for Sqlite {
    fn projects(&self) -> Result<Vec<ProjectRow>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT projects.id, projects.forge, projects.url, projects.repo, projects.close_on_completion,
                        COALESCE(secrets.last_four, '')
                 FROM projects LEFT JOIN secrets ON secrets.name = 'project/' || projects.id || '/token'
                 ORDER BY projects.id",
            )
            .map_err(storage)?;
        statement
            .query_map([], |row| {
                Ok(ProjectRow {
                    id: row.get(0)?,
                    forge: row.get(1)?,
                    url: row.get(2)?,
                    repo: row.get(3)?,
                    close_on_completion: row.get(4)?,
                    token_last_four: row.get(5)?,
                })
            })
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)
    }

    fn set_project(&self, project: &ProjectRow, token: Option<&Sealed>) -> Result<(), Error> {
        self.transact(|transaction| save_project(transaction, project, token))
    }

    fn project_ssh(&self, project: &str) -> Result<Option<ForgeSsh>, Error> {
        read_ssh(&*self.lock()?, project)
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
                        "INSERT INTO project_ssh (project, url, host_keys) VALUES (?1, ?2, ?3)
                         ON CONFLICT (project) DO UPDATE SET url = excluded.url, host_keys = excluded.host_keys",
                        params![project.id, ssh.url, host_keys],
                    )
                    .map_err(storage)?;
            } else {
                transaction
                    .execute("DELETE FROM project_ssh WHERE project = ?1", params![project.id])
                    .map_err(storage)?;
                transaction
                    .execute(
                        "UPDATE forge_keys SET revoking = TRUE WHERE project = ?1 AND NOT revoking",
                        params![project.id],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn forge_keys(&self, project: &str) -> Result<Vec<ForgeKey>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT outpost, public_key, forge_id, revoking FROM forge_keys
                     WHERE project = ?1 ORDER BY outpost, public_key",
            )
            .map_err(storage)?;
        statement
            .query_map(params![project], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .map_err(storage)?
            .map(|row| {
                let (outpost, public_key, id, revoking) = row.map_err(storage)?;
                Ok(ForgeKey {
                    project: project.to_owned(),
                    outpost,
                    public_key,
                    forge_id: forge_id(id)?,
                    revoking,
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
                    "INSERT INTO forge_keys (project, outpost, public_key) VALUES (?1, ?2, ?3)
                     ON CONFLICT (public_key) DO NOTHING",
                    params![project, outpost, public_key],
                )
                .map_err(storage)?;
            let ready = if inserted == 0 {
                let Some(ready) = transaction
                    .query_row(
                        "SELECT forge_id IS NOT NULL FROM forge_keys
                         WHERE project = ?1 AND outpost = ?2 AND public_key = ?3 AND NOT revoking",
                        params![project, outpost, public_key],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(storage)?
                else {
                    return Ok(None);
                };
                ready
            } else {
                transaction
                    .execute(
                        "UPDATE forge_keys SET revoking = TRUE
                         WHERE project = ?1 AND outpost = ?2 AND public_key <> ?3 AND NOT revoking",
                        params![project, outpost, public_key],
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
                    "UPDATE forge_keys SET forge_id = ?4 WHERE project = ?1 AND outpost = ?2 AND public_key = ?3",
                    params![key.project, key.outpost, key.public_key, forge_id.to_string()],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn retire_forge_key(&self, key: &ForgeKey) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "UPDATE forge_keys SET revoking = TRUE WHERE project = ?1 AND outpost = ?2 AND public_key = ?3 AND NOT revoking",
                    params![key.project, key.outpost, key.public_key],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn forget_forge_key(&self, key: &ForgeKey) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "DELETE FROM forge_keys WHERE project = ?1 AND outpost = ?2 AND public_key = ?3 AND revoking",
                    params![key.project, key.outpost, key.public_key],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn remove_project(&self, id: &str) -> Result<bool, Error> {
        self.transact(|transaction| {
            if transaction
                .query_row(
                    "SELECT 1 FROM forge_keys WHERE project = ?1 LIMIT 1",
                    params![id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(storage)?
                .is_some()
            {
                return Err(Error::ProjectForgeKeys);
            }
            transaction
                .execute("DELETE FROM project_ssh WHERE project = ?1", params![id])
                .map_err(storage)?;
            transaction
                .execute(
                    "DELETE FROM secrets WHERE name = ?1",
                    params![project_token(id)],
                )
                .map_err(storage)?;
            let removed = transaction
                .execute("DELETE FROM projects WHERE id = ?1", params![id])
                .map_err(storage)?;
            Ok(removed > 0)
        })
    }

    fn sign_in_forges(&self) -> Result<Vec<ForgeRow>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT forges.name, forges.kind, forges.url, forges.api, forges.client_id, forges.issuer, forges.pkce,
                        COALESCE(secrets.last_four, '')
                 FROM sign_in_forges AS forges LEFT JOIN secrets ON secrets.name = 'forge/' || forges.name || '/client_secret'
                 WHERE forges.enabled ORDER BY forges.name",
            )
            .map_err(storage)?;
        statement
            .query_map([], |row| {
                Ok(ForgeRow {
                    name: row.get(0)?,
                    kind: row.get(1)?,
                    url: row.get(2)?,
                    api: row.get(3)?,
                    client_id: row.get(4)?,
                    issuer: row.get(5)?,
                    pkce: row.get(6)?,
                    secret_last_four: row.get(7)?,
                })
            })
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)
    }

    fn forge_identities(&self) -> Result<Vec<ForgeIdentity>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT name, kind, url, api FROM sign_in_forges")
            .map_err(storage)?;
        statement
            .query_map([], |row| {
                Ok(ForgeIdentity {
                    name: row.get(0)?,
                    kind: row.get(1)?,
                    url: row.get(2)?,
                    api: row.get(3)?,
                })
            })
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)
    }

    fn has_sign_in_forge_history(&self) -> Result<bool, Error> {
        self.lock()?
            .query_row("SELECT EXISTS (SELECT 1 FROM sign_in_forges)", [], |row| {
                row.get(0)
            })
            .map_err(storage)
    }

    fn set_sign_in_forge(&self, forge: &ForgeRow, secret: Option<&Sealed>) -> Result<(), Error> {
        self.transact(|transaction| {
            let previous: Option<(String, String, Option<String>)> = transaction
                .query_row(
                    "SELECT kind, url, api FROM sign_in_forges WHERE name = ?1",
                    params![forge.name],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(storage)?;
            if let Some((kind, url, api)) = previous {
                forge.check_authority(&kind, &url, api.as_deref())?;
            } else if transaction
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM people WHERE forge = ?1)",
                    params![forge.name],
                    |row| row.get(0),
                )
                .map_err(storage)?
            {
                return Err(Error::ForgeAuthority);
            }
            transaction
                .execute(
                    "INSERT INTO sign_in_forges (name, kind, url, api, client_id, issuer, pkce) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT (name) DO UPDATE SET url = excluded.url, api = excluded.api,
                         client_id = excluded.client_id, issuer = excluded.issuer, pkce = excluded.pkce, enabled = TRUE",
                    params![
                        forge.name,
                        forge.kind,
                        forge.url,
                        forge.api,
                        forge.client_id,
                        forge.issuer,
                        forge.pkce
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
                    "DELETE FROM secrets WHERE name = ?1",
                    params![forge_secret(name)],
                )
                .map_err(storage)?;
            let removed = transaction
                .execute(
                    "UPDATE sign_in_forges SET enabled = FALSE WHERE name = ?1 AND enabled",
                    params![name],
                )
                .map_err(storage)?;
            Ok(removed > 0)
        })
    }

    fn settings(&self) -> Result<Settings, Error> {
        let polled: Option<u32> = self
            .lock()?
            .query_row("SELECT poll_secs FROM settings", [], |row| row.get(0))
            .optional()
            .map_err(storage)?;
        Ok(polled.map_or_else(Settings::default, |poll_secs| Settings { poll_secs }))
    }

    fn set_settings(&self, settings: &Settings) -> Result<(), Error> {
        save_settings(&*self.lock()?, settings)
    }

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
                write_secret(transaction, name, &again)?;
            }
            Ok(old.len())
        })
    }
}
