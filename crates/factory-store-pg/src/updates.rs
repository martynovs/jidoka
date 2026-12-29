use jidoka_auth::UserId;
use jidoka_factory_store::{
    Error, NewUpdateRequest, OutpostVersionRow, UpdateQueued, UpdateRequestRow, Updates,
};
use serde_json::json;

use crate::engine::{Postgres, storage};

fn signed(value: u64) -> Result<i64, Error> {
    i64::try_from(value)
        .map_err(|error| Error::Storage(format!("number {value} out of range: {error}")))
}

fn read_update_row(row: &postgres::Row) -> UpdateRequestRow {
    let uid: i64 = row.get(3);
    UpdateRequestRow {
        id: row.get(0),
        target_kind: row.get(1),
        target_id: row.get(2),
        requested_by: UserId(u64::try_from(uid).unwrap_or(0)),
        requested_at: row.get(4),
        target_version: row.get(5),
        status: row.get(6),
        from_version: row.get(7),
        to_version: row.get(8),
        error: row.get(9),
        updated_at: row.get(10),
    }
}

pub(crate) fn save_version(
    tx: &mut impl postgres::GenericClient,
    outpost: &str,
    version: &str,
    build_sha: Option<&str>,
    at: i64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO outpost_versions (outpost, version, build_sha, reported_at)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (outpost) DO UPDATE SET
                version = excluded.version,
                build_sha = excluded.build_sha,
                reported_at = excluded.reported_at",
        &[&outpost, &version, &build_sha, &at],
    )
    .map(drop)
    .map_err(storage)
}

impl Updates for Postgres {
    fn record_outpost_version(
        &self,
        outpost: &str,
        version: &str,
        build_sha: Option<&str>,
        at: i64,
    ) -> Result<(), Error> {
        save_version(&mut *self.lock()?, outpost, version, build_sha, at)
    }

    fn outpost_versions(&self) -> Result<Vec<OutpostVersionRow>, Error> {
        let rows = self
            .lock()?
            .query(
                "SELECT outpost, version, build_sha, reported_at
                 FROM outpost_versions ORDER BY outpost ASC",
                &[],
            )
            .map_err(storage)?;
        Ok(rows
            .into_iter()
            .map(|row| OutpostVersionRow {
                outpost: row.get(0),
                version: row.get(1),
                build_sha: row.get(2),
                reported_at: row.get(3),
            })
            .collect())
    }

    fn request_update(&self, req: &NewUpdateRequest) -> Result<UpdateQueued, Error> {
        let uid = signed(req.requested_by.0)?;
        self.transact(|tx| {
            let active: i64 = tx
                .query_one(
                    "SELECT COUNT(*) FROM update_requests
                     WHERE target_kind = $1 AND target_id = $2
                       AND status IN ('pending', 'in_progress')",
                    &[&req.target_kind, &req.target_id],
                )
                .map_err(storage)?
                .get(0);
            if active > 0 {
                return Ok(UpdateQueued::AlreadyInProgress);
            }
            tx.execute(
                "INSERT INTO update_requests
                 (id, target_kind, target_id, requested_by, requested_at, target_version,
                  status, from_version, to_version, error, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $6, 'pending', $7, NULL, NULL, $5)",
                &[
                    &req.id,
                    &req.target_kind,
                    &req.target_id,
                    &uid,
                    &req.requested_at,
                    &req.target_version,
                    &req.from_version,
                ],
            )
            .map_err(storage)?;
            let body = json!({
                "id": req.id,
                "target_kind": req.target_kind,
                "target_id": req.target_id,
                "requested_by": req.requested_by.0,
                "target_version": req.target_version,
            })
            .to_string();
            let seq: i64 = tx
                .query_one("SELECT COALESCE(MAX(seq), 0) + 1 FROM events", &[])
                .map_err(storage)?
                .get(0);
            tx.execute(
                "INSERT INTO events (seq, at, kind, body) VALUES ($1, $2, 'update_requested', $3)",
                &[&seq, &req.requested_at, &body],
            )
            .map_err(storage)?;
            Ok(UpdateQueued::Queued(Box::new(UpdateRequestRow {
                id: req.id.clone(),
                target_kind: req.target_kind.clone(),
                target_id: req.target_id.clone(),
                requested_by: req.requested_by,
                requested_at: req.requested_at,
                target_version: req.target_version.clone(),
                status: "pending".to_owned(),
                from_version: req.from_version.clone(),
                to_version: None,
                error: None,
                updated_at: req.requested_at,
            })))
        })
    }

    fn pending_update_for_outpost(&self, outpost: &str) -> Result<Option<UpdateRequestRow>, Error> {
        let row = self
            .lock()?
            .query_opt(
                "SELECT id, target_kind, target_id, requested_by, requested_at, target_version,
                        status, from_version, to_version, error, updated_at
                 FROM update_requests
                 WHERE target_kind = 'outpost' AND target_id = $1
                   AND status IN ('pending', 'in_progress')
                 ORDER BY requested_at DESC LIMIT 1",
                &[&outpost],
            )
            .map_err(storage)?;
        Ok(row.as_ref().map(read_update_row))
    }

    fn pending_update_for_factory(&self) -> Result<Option<UpdateRequestRow>, Error> {
        let row = self
            .lock()?
            .query_opt(
                "SELECT id, target_kind, target_id, requested_by, requested_at, target_version,
                        status, from_version, to_version, error, updated_at
                 FROM update_requests
                 WHERE target_kind = 'factory' AND target_id = 'factory'
                   AND status IN ('pending', 'in_progress')
                 ORDER BY requested_at DESC LIMIT 1",
                &[],
            )
            .map_err(storage)?;
        Ok(row.as_ref().map(read_update_row))
    }

    fn mark_update_in_progress(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        from_version: Option<&str>,
        at: i64,
    ) -> Result<bool, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE update_requests
                 SET status = 'in_progress',
                     from_version = COALESCE($4, from_version),
                     updated_at = $5
                 WHERE id = $1 AND target_kind = $2 AND target_id = $3 AND status = 'pending'",
                &[&id, &target_kind, &target_id, &from_version, &at],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn complete_update(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        to_version: Option<&str>,
        at: i64,
    ) -> Result<bool, Error> {
        self.transact(|tx| {
            let changed = tx
                .execute(
                    "UPDATE update_requests
                     SET status = 'completed', to_version = $4, error = NULL, updated_at = $5
                     WHERE id = $1 AND target_kind = $2 AND target_id = $3
                       AND status IN ('pending', 'in_progress')",
                    &[&id, &target_kind, &target_id, &to_version, &at],
                )
                .map_err(storage)?;
            if changed > 0 {
                let body = json!({
                    "id": id,
                    "target_kind": target_kind,
                    "target_id": target_id,
                    "to_version": to_version,
                })
                .to_string();
                let seq: i64 = tx
                    .query_one("SELECT COALESCE(MAX(seq), 0) + 1 FROM events", &[])
                    .map_err(storage)?
                    .get(0);
                tx.execute(
                    "INSERT INTO events (seq, at, kind, body) VALUES ($1, $2, 'update_completed', $3)",
                    &[&seq, &at, &body],
                )
                .map_err(storage)?;
            }
            Ok(changed > 0)
        })
    }

    fn fail_update(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        error: &str,
        at: i64,
    ) -> Result<bool, Error> {
        self.transact(|tx| {
            let changed = tx
                .execute(
                    "UPDATE update_requests
                     SET status = 'failed', error = $4, updated_at = $5
                     WHERE id = $1 AND target_kind = $2 AND target_id = $3
                       AND status IN ('pending', 'in_progress')",
                    &[&id, &target_kind, &target_id, &error, &at],
                )
                .map_err(storage)?;
            if changed > 0 {
                let body = json!({
                    "id": id,
                    "target_kind": target_kind,
                    "target_id": target_id,
                    "error": error,
                })
                .to_string();
                let seq: i64 = tx
                    .query_one("SELECT COALESCE(MAX(seq), 0) + 1 FROM events", &[])
                    .map_err(storage)?
                    .get(0);
                tx.execute(
                    "INSERT INTO events (seq, at, kind, body) VALUES ($1, $2, 'update_failed', $3)",
                    &[&seq, &at, &body],
                )
                .map_err(storage)?;
            }
            Ok(changed > 0)
        })
    }

    fn list_updates(&self, limit: u32) -> Result<Vec<UpdateRequestRow>, Error> {
        let rows = self
            .lock()?
            .query(
                "SELECT id, target_kind, target_id, requested_by, requested_at, target_version,
                        status, from_version, to_version, error, updated_at
                 FROM update_requests
                 ORDER BY requested_at DESC, id DESC LIMIT $1",
                &[&i64::from(limit)],
            )
            .map_err(storage)?;
        Ok(rows.iter().map(read_update_row).collect())
    }
}
