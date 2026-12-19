//! One-time hashed Outpost enrolment codes and Event stream epoch resets in SQLite.

use jidoka_auth::UserId;
use jidoka_factory_store::{
    Admins, CancelEnrolment, DirectoryRows, EnrolRefusal, Enrolment, Enrolments, Error, ct_eq_32,
    stream_key,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

use crate::directory;
use crate::engine::{Sqlite, signed, storage, unsigned};

fn append_event(
    transaction: &Transaction<'_>,
    at: i64,
    kind: &str,
    body: &serde_json::Value,
) -> Result<(), Error> {
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![at, kind, body.to_string()],
        )
        .map_err(storage)?;
    Ok(())
}

/// Active Event stream key for `outpost` (`outpost` at epoch 0, `<outpost>#<epoch>` after re-registration).
pub(crate) fn active_stream(connection: &Connection, outpost: &str) -> Result<String, Error> {
    let epoch: Option<i64> = connection
        .query_row(
            "SELECT epoch FROM outpost_streams WHERE outpost = ?1",
            params![outpost],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    let epoch = match epoch {
        Some(value) => unsigned(value)?,
        None => 0,
    };
    Ok(stream_key(outpost, epoch))
}

fn mark_expired(transaction: &Transaction<'_>, at: i64) -> Result<(), Error> {
    let expired: Vec<(String, i64)> = {
        let mut stmt = transaction
            .prepare(
                "SELECT id, owner FROM enrolments
                 WHERE spent_at IS NULL AND cancelled_at IS NULL AND expired_logged = 0 AND expires_at <= ?1",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map(params![at], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(storage)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage)?
    };
    for (id, owner) in expired {
        transaction
            .execute(
                "UPDATE enrolments SET expired_logged = 1 WHERE id = ?1",
                params![&id],
            )
            .map_err(storage)?;
        append_event(
            transaction,
            at,
            "enrolment_expired",
            &serde_json::json!({ "id": id, "owner": unsigned(owner)? }),
        )?;
    }
    Ok(())
}

struct StoredRow {
    id: String,
    owner: u64,
    code_hash: Vec<u8>,
    expires_at: i64,
    spent_at: Option<i64>,
    cancelled_at: Option<i64>,
    expired_logged: bool,
}

fn load_rows(transaction: &Transaction<'_>) -> Result<Vec<StoredRow>, Error> {
    let mut stmt = transaction
        .prepare(
            "SELECT id, owner, code_hash, expires_at, spent_at, cancelled_at, expired_logged FROM enrolments",
        )
        .map_err(storage)?;
    let mapped = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, bool>(6)?,
            ))
        })
        .map_err(storage)?;
    let mut out = Vec::new();
    for item in mapped {
        let (id, owner, hash, expires_at, spent_at, cancelled_at, expired_logged) =
            item.map_err(storage)?;
        out.push(StoredRow {
            id,
            owner: unsigned(owner)?,
            code_hash: hash,
            expires_at,
            spent_at,
            cancelled_at,
            expired_logged,
        });
    }
    Ok(out)
}

fn row_refusal(
    transaction: &Transaction<'_>,
    row: &StoredRow,
    at: i64,
) -> Result<Option<EnrolRefusal>, Error> {
    if row.spent_at.is_some() {
        return Ok(Some(EnrolRefusal::Spent));
    }
    if row.cancelled_at.is_some() {
        return Ok(Some(EnrolRefusal::Cancelled));
    }
    if row.expires_at <= at {
        if !row.expired_logged {
            transaction
                .execute(
                    "UPDATE enrolments SET expired_logged = 1 WHERE id = ?1",
                    params![&row.id],
                )
                .map_err(storage)?;
            append_event(
                transaction,
                at,
                "enrolment_expired",
                &serde_json::json!({ "id": row.id, "owner": row.owner }),
            )?;
        }
        return Ok(Some(EnrolRefusal::Expired));
    }
    Ok(None)
}

impl Enrolments for Sqlite {
    fn create_enrolment(
        &self,
        id: &str,
        owner: UserId,
        code_hash: &[u8; 32],
        at: i64,
        expires_at: i64,
    ) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO enrolments (id, owner, code_hash, created_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, signed(owner.0)?, code_hash.as_slice(), at, expires_at],
                )
                .map_err(storage)?;
            append_event(
                transaction,
                at,
                "enrolment_made",
                &serde_json::json!({ "id": id, "owner": owner.0, "expires_at": expires_at }),
            )
        })
    }

    fn list_enrolments(&self, owner: Option<UserId>, at: i64) -> Result<Vec<Enrolment>, Error> {
        self.transact(|transaction| {
            mark_expired(transaction, at)?;
            let mut stmt = match owner {
                Some(_) => transaction.prepare(
                    "SELECT id, owner, created_at, expires_at FROM enrolments
                     WHERE owner = ?1 AND spent_at IS NULL AND cancelled_at IS NULL AND expires_at > ?2
                     ORDER BY created_at, id",
                ),
                None => transaction.prepare(
                    "SELECT id, owner, created_at, expires_at FROM enrolments
                     WHERE spent_at IS NULL AND cancelled_at IS NULL AND expires_at > ?1
                     ORDER BY created_at, id",
                ),
            }
            .map_err(storage)?;
            let rows: Vec<(String, i64, i64, i64)> = match owner {
                Some(user) => stmt
                    .query_map(params![signed(user.0)?, at], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                    })
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?,
                None => stmt
                    .query_map(params![at], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                    })
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?,
            };
            rows.into_iter()
                .map(|(id, owner, created_at, expires_at)| {
                    Ok(Enrolment {
                        id,
                        owner: UserId(unsigned(owner)?),
                        created_at,
                        expires_at,
                    })
                })
                .collect()
        })
    }

    fn cancel_enrolment(
        &self,
        id: &str,
        actor: UserId,
        is_admin: bool,
        at: i64,
    ) -> Result<CancelEnrolment, Error> {
        self.transact(|transaction| {
            mark_expired(transaction, at)?;
            let found: Option<i64> = transaction
                .query_row(
                    "SELECT owner FROM enrolments
                     WHERE id = ?1 AND spent_at IS NULL AND cancelled_at IS NULL AND expires_at > ?2",
                    params![id, at],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage)?;
            let Some(owner) = found else {
                return Ok(CancelEnrolment::NotFound);
            };
            let owner = UserId(unsigned(owner)?);
            if owner != actor && !is_admin {
                return Ok(CancelEnrolment::Forbidden);
            }
            transaction
                .execute(
                    "UPDATE enrolments SET cancelled_at = ?1 WHERE id = ?2",
                    params![at, id],
                )
                .map_err(storage)?;
            append_event(
                transaction,
                at,
                "enrolment_cancelled",
                &serde_json::json!({ "id": id, "owner": owner.0, "by": actor.0 }),
            )?;
            Ok(CancelEnrolment::Cancelled)
        })
    }

    fn redeem_enrolment(
        &self,
        admins: &Admins,
        outpost: &str,
        code_hash: &[u8; 32],
        at: i64,
    ) -> Result<Result<UserId, EnrolRefusal>, Error> {
        self.transact(|transaction| {
            let mut dir = directory::directory_of(directory::load(transaction)?, admins)?;
            if dir.outposts().contains_key(outpost) {
                append_event(
                    transaction,
                    at,
                    "enrolment_refused",
                    &serde_json::json!({ "outpost": outpost, "reason": EnrolRefusal::AlreadyRegistered.as_str() }),
                )?;
                return Ok(Err(EnrolRefusal::AlreadyRegistered));
            }
            let matched = load_rows(transaction)?
                .into_iter()
                .find(|row| ct_eq_32(&row.code_hash, code_hash));
            let Some(row) = matched else {
                append_event(
                    transaction,
                    at,
                    "enrolment_refused",
                    &serde_json::json!({ "outpost": outpost, "reason": EnrolRefusal::Invalid.as_str() }),
                )?;
                return Ok(Err(EnrolRefusal::Invalid));
            };
            if let Some(why) = row_refusal(transaction, &row, at)? {
                append_event(
                    transaction,
                    at,
                    "enrolment_refused",
                    &serde_json::json!({ "outpost": outpost, "reason": why.as_str() }),
                )?;
                return Ok(Err(why));
            }
            let owner = UserId(row.owner);
            dir.register_outpost(owner, outpost)
                .map_err(Error::Access)?;
            directory::replace(transaction, &DirectoryRows::from(&dir.snapshot()))?;
            transaction
                .execute(
                    "UPDATE enrolments SET spent_at = ?1, outpost_id = ?2 WHERE id = ?3",
                    params![at, outpost, &row.id],
                )
                .map_err(storage)?;
            append_event(
                transaction,
                at,
                "enrolment_redeemed",
                &serde_json::json!({ "id": row.id, "owner": owner.0, "outpost": outpost }),
            )?;
            Ok(Ok(owner))
        })
    }

    fn record_enrolment_refusal(&self, outpost: &str, reason: &str, at: i64) -> Result<(), Error> {
        self.transact(|transaction| {
            append_event(
                transaction,
                at,
                "enrolment_refused",
                &serde_json::json!({ "outpost": outpost, "reason": reason }),
            )
        })
    }

    fn count_enrolment_refusals(&self, since: i64) -> Result<u32, Error> {
        let count: i64 = self
            .lock()?
            .query_row(
                "SELECT COUNT(*) FROM events WHERE kind = 'enrolment_refused' AND at >= ?1",
                params![since],
                |row| row.get(0),
            )
            .map_err(storage)?;
        u32::try_from(count).map_err(|error| Error::Storage(format!("count {count}: {error}")))
    }

    fn reregister_outpost(&self, outpost: &str, at: i64) -> Result<u64, Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO outpost_streams (outpost, epoch) VALUES (?1, 1)
                     ON CONFLICT (outpost) DO UPDATE SET epoch = outpost_streams.epoch + 1",
                    params![outpost],
                )
                .map_err(storage)?;
            let epoch: i64 = transaction
                .query_row(
                    "SELECT epoch FROM outpost_streams WHERE outpost = ?1",
                    params![outpost],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            let epoch = unsigned(epoch)?;
            append_event(
                transaction,
                at,
                "outpost_reregistered",
                &serde_json::json!({ "outpost": outpost, "epoch": epoch }),
            )?;
            Ok(epoch)
        })
    }
}
