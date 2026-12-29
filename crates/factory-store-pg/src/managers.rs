//! The authorizations of Managers, in Postgres.

use jidoka_auth::UserId;
use jidoka_factory_store::{Consent, Error, Manager, ManagerRequest, Managers};
use postgres::{GenericClient, Row, Transaction};

use crate::engine::{Postgres, storage};

const MINUTE: i64 = 60_000;

pub(crate) fn authorized_for(
    tx: &mut Transaction<'_>,
    id: &str,
    outpost: &str,
    user: UserId,
    project: &str,
    at: i64,
) -> Result<bool, Error> {
    // end_request can update this row directly without the store's advisory write lock.
    Ok(tx
        .query_opt(
            "SELECT 1 FROM manager_requests AS m JOIN manager_projects AS p ON p.request = m.id
             WHERE m.id = $1 AND m.outpost = $2 AND m.decided_by = $3 AND p.project = $4
               AND m.state = 'approved' AND m.token_hash IS NOT NULL AND m.decided_at + m.minutes::BIGINT * $6::BIGINT > $5
             FOR SHARE OF m",
            &[&id, &outpost, &crate::engine::signed(user.0)?, &project, &at, &MINUTE],
        )
        .map_err(storage)?
        .is_some())
}

const COLUMNS: &str =
    "id, outpost, minutes, created, state, decided_by, decided_at, token_hash IS NOT NULL";

fn request_of(row: &Row) -> Result<ManagerRequest, Error> {
    let state: String = row.get(4);
    let by: Option<i64> = row.get(5);
    let at: Option<i64> = row.get(6);
    let minutes: i32 = row.get(2);
    let consent = match (state.as_str(), by, at) {
        ("approved", Some(by), Some(at)) => Consent::Approved {
            by: UserId(u64::try_from(by).map_err(|error| Error::Storage(error.to_string()))?),
            at,
        },
        ("denied", _, _) => Consent::Denied,
        ("ended", _, _) => Consent::Ended,
        _ => Consent::Pending,
    };
    Ok(ManagerRequest {
        id: row.get(0),
        outpost: row.get(1),
        projects: Vec::new(),
        minutes: u32::try_from(minutes).map_err(|error| Error::Storage(error.to_string()))?,
        created: row.get(3),
        consent,
        taken: row.get(7),
    })
}

fn projects_of(client: &mut impl GenericClient, id: &str) -> Result<Vec<String>, Error> {
    Ok(client
        .query(
            "SELECT project FROM manager_projects WHERE request = $1 ORDER BY project",
            &[&id],
        )
        .map_err(storage)?
        .iter()
        .map(|row| row.get(0))
        .collect())
}

impl Postgres {
    fn requests_where(
        &self,
        condition: &str,
        argument: &str,
    ) -> Result<Vec<ManagerRequest>, Error> {
        let mut client = self.lock()?;
        let rows = client
            .query(
                &format!(
                    "SELECT {COLUMNS} FROM manager_requests WHERE {condition} ORDER BY created, id"
                ),
                &[&argument],
            )
            .map_err(storage)?;
        let mut requests = rows.iter().map(request_of).collect::<Result<Vec<_>, _>>()?;
        for request in &mut requests {
            request.projects = projects_of(&mut *client, &request.id)?;
        }
        Ok(requests)
    }
}

impl Managers for Postgres {
    fn open_request(&self, request: &ManagerRequest) -> Result<(), Error> {
        let minutes =
            i32::try_from(request.minutes).map_err(|error| Error::Storage(error.to_string()))?;
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO manager_requests (id, outpost, minutes, created, state) VALUES ($1, $2, $3, $4, 'pending')",
                    &[&request.id, &request.outpost, &minutes, &request.created],
                )
                .map_err(storage)?;
            for project in &request.projects {
                transaction
                    .execute(
                        "INSERT INTO manager_projects (request, project) VALUES ($1, $2)
                         ON CONFLICT (request, project) DO NOTHING",
                        &[&request.id, project],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn manager_request(&self, id: &str) -> Result<Option<ManagerRequest>, Error> {
        Ok(self.requests_where("id = $1", id)?.into_iter().next())
    }

    fn pending_requests(&self) -> Result<Vec<ManagerRequest>, Error> {
        self.requests_where("state = $1", "pending")
    }

    fn answer_request(&self, id: &str, by: Option<UserId>, at: i64) -> Result<bool, Error> {
        let by = by.map(|user| i64::try_from(user.0).unwrap_or(i64::MAX));
        let state = if by.is_some() { "approved" } else { "denied" };
        let changed = self
            .lock()?
            .execute(
                "UPDATE manager_requests SET state = $2, decided_by = $3, decided_at = $4 WHERE id = $1 AND state = 'pending'",
                &[&id, &state, &by, &at],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn issue_token(&self, id: &str, outpost: &str, hash: &str, at: i64) -> Result<bool, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE manager_requests SET token_hash = $3
                 WHERE id = $1 AND outpost = $2 AND state = 'approved' AND token_hash IS NULL
                   AND decided_at + minutes::BIGINT * $5::BIGINT > $4",
                &[&id, &outpost, &hash, &at, &MINUTE],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn live_requests(&self, at: i64) -> Result<Vec<ManagerRequest>, Error> {
        let mut client = self.lock()?;
        let rows = client
            .query(
                &format!(
                    "SELECT {COLUMNS} FROM manager_requests
                     WHERE state = 'approved' AND decided_at + minutes::BIGINT * $2::BIGINT > $1 ORDER BY created, id"
                ),
                &[&at, &MINUTE],
            )
            .map_err(storage)?;
        let mut requests = rows.iter().map(request_of).collect::<Result<Vec<_>, _>>()?;
        for request in &mut requests {
            request.projects = projects_of(&mut *client, &request.id)?;
        }
        Ok(requests)
    }

    fn end_request(&self, id: &str) -> Result<bool, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE manager_requests SET state = 'ended' WHERE id = $1 AND state = 'approved'",
                &[&id],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn manager_of(&self, hash: &str, outpost: &str, at: i64) -> Result<Option<Manager>, Error> {
        let mut client = self.lock()?;
        let Some(row) = client
            .query_opt(
                "SELECT id, decided_by FROM manager_requests
                 WHERE token_hash = $1 AND outpost = $2 AND state = 'approved' AND decided_at + minutes::BIGINT * $4::BIGINT > $3",
                &[&hash, &outpost, &at, &MINUTE],
            )
            .map_err(storage)?
        else {
            return Ok(None);
        };
        let request: String = row.get(0);
        let user: i64 = row.get(1);
        Ok(Some(Manager {
            projects: projects_of(&mut *client, &request)?,
            request,
            outpost: outpost.to_owned(),
            user: UserId(u64::try_from(user).map_err(|error| Error::Storage(error.to_string()))?),
        }))
    }
}
