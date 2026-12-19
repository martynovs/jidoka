//! One-time hashed Outpost enrolment codes and Event stream epoch resets in Postgres.

use jidoka_auth::UserId;
use jidoka_factory_store::{
    Admins, CancelEnrolment, DirectoryRows, EnrolRefusal, Enrolment, Enrolments, Error, ct_eq_32,
    stream_key,
};
use postgres::{GenericClient, Transaction};

use crate::directory;
use crate::engine::{Postgres, signed, storage, unsigned};

fn append_event(
    transaction: &mut Transaction<'_>,
    at: i64,
    kind: &str,
    body: &serde_json::Value,
) -> Result<(), Error> {
    let text = body.to_string();
    transaction
        .execute(
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
            &[&at, &kind, &text],
        )
        .map_err(storage)?;
    Ok(())
}

/// Active Event stream key for `outpost` (`outpost` at epoch 0, `<outpost>#<epoch>` after re-registration).
pub(crate) fn active_stream(
    client: &mut impl GenericClient,
    outpost: &str,
) -> Result<String, Error> {
    let epoch = client
        .query_opt(
            "SELECT epoch FROM outpost_streams WHERE outpost = $1",
            &[&outpost],
        )
        .map_err(storage)?
        .map(|row| unsigned(row.get(0)))
        .transpose()?
        .unwrap_or(0);
    Ok(stream_key(outpost, epoch))
}

fn mark_expired(transaction: &mut Transaction<'_>, at: i64) -> Result<(), Error> {
    let rows = transaction
        .query(
            "SELECT id, owner FROM enrolments
             WHERE spent_at IS NULL AND cancelled_at IS NULL AND expired_logged = FALSE AND expires_at <= $1",
            &[&at],
        )
        .map_err(storage)?;
    for row in rows {
        let id: String = row.get(0);
        let owner = unsigned(row.get(1))?;
        transaction
            .execute(
                "UPDATE enrolments SET expired_logged = TRUE WHERE id = $1",
                &[&id],
            )
            .map_err(storage)?;
        append_event(
            transaction,
            at,
            "enrolment_expired",
            &serde_json::json!({ "id": id, "owner": owner }),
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

fn load_rows(transaction: &mut Transaction<'_>) -> Result<Vec<StoredRow>, Error> {
    let rows = transaction
        .query(
            "SELECT id, owner, code_hash, expires_at, spent_at, cancelled_at, expired_logged FROM enrolments",
            &[],
        )
        .map_err(storage)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(StoredRow {
            id: row.get(0),
            owner: unsigned(row.get(1))?,
            code_hash: row.get(2),
            expires_at: row.get(3),
            spent_at: row.get(4),
            cancelled_at: row.get(5),
            expired_logged: row.get(6),
        });
    }
    Ok(out)
}

fn row_refusal(
    transaction: &mut Transaction<'_>,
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
                    "UPDATE enrolments SET expired_logged = TRUE WHERE id = $1",
                    &[&row.id],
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

impl Enrolments for Postgres {
    fn create_enrolment(
        &self,
        id: &str,
        owner: UserId,
        code_hash: &[u8; 32],
        at: i64,
        expires_at: i64,
    ) -> Result<(), Error> {
        self.transact(|transaction| {
            let hash = code_hash.as_slice();
            transaction
                .execute(
                    "INSERT INTO enrolments (id, owner, code_hash, created_at, expires_at)
                     VALUES ($1, $2, $3, $4, $5)",
                    &[&id, &signed(owner.0)?, &hash, &at, &expires_at],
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
            let rows = match owner {
                Some(user) => transaction.query(
                    "SELECT id, owner, created_at, expires_at FROM enrolments
                     WHERE owner = $1 AND spent_at IS NULL AND cancelled_at IS NULL AND expires_at > $2
                     ORDER BY created_at, id",
                    &[&signed(user.0)?, &at],
                ),
                None => transaction.query(
                    "SELECT id, owner, created_at, expires_at FROM enrolments
                     WHERE spent_at IS NULL AND cancelled_at IS NULL AND expires_at > $1
                     ORDER BY created_at, id",
                    &[&at],
                ),
            }
            .map_err(storage)?;
            rows.into_iter()
                .map(|row| {
                    Ok(Enrolment {
                        id: row.get(0),
                        owner: UserId(unsigned(row.get(1))?),
                        created_at: row.get(2),
                        expires_at: row.get(3),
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
            let found = transaction
                .query_opt(
                    "SELECT owner FROM enrolments
                     WHERE id = $1 AND spent_at IS NULL AND cancelled_at IS NULL AND expires_at > $2",
                    &[&id, &at],
                )
                .map_err(storage)?;
            let Some(row) = found else {
                return Ok(CancelEnrolment::NotFound);
            };
            let owner = UserId(unsigned(row.get(0))?);
            if owner != actor && !is_admin {
                return Ok(CancelEnrolment::Forbidden);
            }
            transaction
                .execute(
                    "UPDATE enrolments SET cancelled_at = $1 WHERE id = $2",
                    &[&at, &id],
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
                    "UPDATE enrolments SET spent_at = $1, outpost_id = $2 WHERE id = $3",
                    &[&at, &outpost, &row.id],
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
            .query_one(
                "SELECT COUNT(*) FROM events WHERE kind = 'enrolment_refused' AND at >= $1",
                &[&since],
            )
            .map_err(storage)?
            .get(0);
        u32::try_from(count).map_err(|error| Error::Storage(format!("count {count}: {error}")))
    }

    fn reregister_outpost(&self, outpost: &str, at: i64) -> Result<u64, Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO outpost_streams (outpost, epoch) VALUES ($1, 1)
                     ON CONFLICT (outpost) DO UPDATE SET epoch = outpost_streams.epoch + 1",
                    &[&outpost],
                )
                .map_err(storage)?;
            let epoch: i64 = transaction
                .query_one(
                    "SELECT epoch FROM outpost_streams WHERE outpost = $1",
                    &[&outpost],
                )
                .map_err(storage)?
                .get(0);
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
