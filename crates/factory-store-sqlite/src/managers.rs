//! The authorizations of Managers, in SQLite.

use jidoka_auth::UserId;
use jidoka_factory_store::{Consent, Error, Manager, ManagerRequest, Managers};
use rusqlite::{OptionalExtension, Row, Transaction, params};

use crate::engine::{Sqlite, storage};

const MINUTE: i64 = 60_000;

pub(crate) fn authorized_for(
    tx: &Transaction<'_>,
    id: &str,
    outpost: &str,
    user: UserId,
    project: &str,
    at: i64,
) -> Result<bool, Error> {
    tx.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM manager_requests AS m JOIN manager_projects AS p ON p.request = m.id
             WHERE m.id = ?1 AND m.outpost = ?2 AND m.decided_by = ?3 AND p.project = ?4
               AND m.state = 'approved' AND m.token_hash IS NOT NULL AND m.decided_at + m.minutes * ?6 > ?5
         )",
        params![id, outpost, crate::engine::signed(user.0)?, project, at, MINUTE],
        |row| row.get(0),
    )
    .map_err(storage)
}

const COLUMNS: &str =
    "id, outpost, minutes, created, state, decided_by, decided_at, token_hash IS NOT NULL";

fn request_of(row: &Row<'_>) -> rusqlite::Result<ManagerRequest> {
    let state: String = row.get(4)?;
    let by: Option<i64> = row.get(5)?;
    let at: Option<i64> = row.get(6)?;
    let consent = match (state.as_str(), by, at) {
        ("approved", Some(by), Some(at)) => Consent::Approved {
            by: UserId(u64::try_from(by).unwrap_or_default()),
            at,
        },
        ("denied", _, _) => Consent::Denied,
        ("ended", _, _) => Consent::Ended,
        _ => Consent::Pending,
    };
    Ok(ManagerRequest {
        id: row.get(0)?,
        outpost: row.get(1)?,
        projects: Vec::new(),
        minutes: row.get(2)?,
        created: row.get(3)?,
        consent,
        taken: row.get(7)?,
    })
}

fn projects_of(connection: &rusqlite::Connection, id: &str) -> Result<Vec<String>, Error> {
    let mut statement = connection
        .prepare("SELECT project FROM manager_projects WHERE request = ?1 ORDER BY project")
        .map_err(storage)?;
    statement
        .query_map(params![id], |row| row.get(0))
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)
}

impl Sqlite {
    fn requests_where(
        &self,
        condition: &str,
        argument: &str,
    ) -> Result<Vec<ManagerRequest>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(&format!(
                "SELECT {COLUMNS} FROM manager_requests WHERE {condition} ORDER BY created, id"
            ))
            .map_err(storage)?;
        let mut requests: Vec<ManagerRequest> = statement
            .query_map(params![argument], request_of)
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)?;
        for request in &mut requests {
            request.projects = projects_of(&connection, &request.id)?;
        }
        Ok(requests)
    }
}

impl Managers for Sqlite {
    fn open_request(&self, request: &ManagerRequest) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO manager_requests (id, outpost, minutes, created, state) VALUES (?1, ?2, ?3, ?4, 'pending')",
                    params![request.id, request.outpost, request.minutes, request.created],
                )
                .map_err(storage)?;
            for project in &request.projects {
                transaction
                    .execute(
                        "INSERT INTO manager_projects (request, project) VALUES (?1, ?2)
                         ON CONFLICT (request, project) DO NOTHING",
                        params![request.id, project],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn manager_request(&self, id: &str) -> Result<Option<ManagerRequest>, Error> {
        Ok(self.requests_where("id = ?1", id)?.into_iter().next())
    }

    fn pending_requests(&self) -> Result<Vec<ManagerRequest>, Error> {
        self.requests_where("state = ?1", "pending")
    }

    fn answer_request(&self, id: &str, by: Option<UserId>, at: i64) -> Result<bool, Error> {
        let by = by.map(|user| i64::try_from(user.0).unwrap_or(i64::MAX));
        let state = if by.is_some() { "approved" } else { "denied" };
        let changed = self
            .lock()?
            .execute(
                "UPDATE manager_requests SET state = ?2, decided_by = ?3, decided_at = ?4 WHERE id = ?1 AND state = 'pending'",
                params![id, state, by, at],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn issue_token(&self, id: &str, outpost: &str, hash: &str, at: i64) -> Result<bool, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE manager_requests SET token_hash = ?3
                 WHERE id = ?1 AND outpost = ?2 AND state = 'approved' AND token_hash IS NULL
                   AND decided_at + minutes * ?5 > ?4",
                params![id, outpost, hash, at, MINUTE],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn live_requests(&self, at: i64) -> Result<Vec<ManagerRequest>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(&format!(
                "SELECT {COLUMNS} FROM manager_requests
                 WHERE state = 'approved' AND decided_at + minutes * ?2 > ?1 ORDER BY created, id"
            ))
            .map_err(storage)?;
        let mut requests: Vec<ManagerRequest> = statement
            .query_map(params![at, MINUTE], request_of)
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)?;
        for request in &mut requests {
            request.projects = projects_of(&connection, &request.id)?;
        }
        Ok(requests)
    }

    fn end_request(&self, id: &str) -> Result<bool, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE manager_requests SET state = 'ended' WHERE id = ?1 AND state = 'approved'",
                params![id],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn manager_of(&self, hash: &str, outpost: &str, at: i64) -> Result<Option<Manager>, Error> {
        let connection = self.lock()?;
        let found: Option<(String, i64)> = connection
            .query_row(
                "SELECT id, decided_by FROM manager_requests
                 WHERE token_hash = ?1 AND outpost = ?2 AND state = 'approved' AND decided_at + minutes * ?4 > ?3",
                params![hash, outpost, at, MINUTE],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage)?;
        let Some((request, user)) = found else {
            return Ok(None);
        };
        Ok(Some(Manager {
            projects: projects_of(&connection, &request)?,
            request,
            outpost: outpost.to_owned(),
            user: UserId(u64::try_from(user).map_err(|error| Error::Storage(error.to_string()))?),
        }))
    }
}
