//! A claim, its Host and the verified pins are read under the same lock as the attempt.

use jidoka_domain::provisioning::Action;
use jidoka_factory_store::{Error, Key, Preparation, PreparationDecision};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::engine::{mirror_access, signed, storage};
use crate::pins::verified;

pub(crate) fn prepare(
    tx: &Transaction<'_>,
    outpost: &str,
    request: &Preparation<'_>,
    now: &dyn Fn() -> i64,
) -> Result<Option<PreparationDecision>, Error> {
    let worker = &request.worker.0;
    let command = signed(request.command.0)?;
    let found = tx.query_row(
        "SELECT b.host, c.issue, c.role, p.phase, COALESCE(p.attempt = ?4, FALSE), p.deadline, COALESCE(p.timed_out, FALSE)
         FROM commands c JOIN ledgers l ON l.issue = c.issue AND l.role = c.role AND l.current = c.worker
         JOIN worker_hosts b ON b.worker = c.worker AND b.outpost = c.claimed_outpost
         LEFT JOIN worker_preparations p ON p.worker = c.worker
         LEFT JOIN worker_placements w ON w.worker = c.worker
         LEFT JOIN worker_heard h ON h.worker = c.worker
         WHERE c.id = ?1 AND c.worker = ?2 AND c.claimed_outpost = ?3 AND c.status = 'claimed'
           AND b.host IS NOT NULL AND (h.waiting_until IS NOT ?7 OR ?8)
           AND COALESCE(w.agent, p.agent, ?5) = ?5
           AND (p.attempt IS NULL OR p.attempt <> ?4 OR
             (p.command_id = c.id AND p.host = b.host AND p.agent = ?5 AND p.revision = ?6))",
        params![command, worker, outpost, request.attempt, request.agent, request.revision, i64::MAX, request.action == Action::Started],
        |row| Ok((row.get::<_, String>(0)?, Key { issue: row.get(1)?, role: row.get(2)? },
            row.get::<_, Option<String>>(3)?, row.get::<_, bool>(4)?, row.get::<_, Option<i64>>(5)?, row.get::<_, bool>(6)?)),
    ).optional().map_err(storage)?;
    let Some((host, key, phase, same, deadline, timed_out)) = found else {
        return Ok(None);
    };
    let eligible = matches!(request.action, Action::Begin | Action::Authorize)
        && !(same && timed_out)
        && verified(tx, outpost, &host, request.agent, request.revision)?
        && mirror_access(tx, outpost, &key)? != Some(false);
    let at = now();
    if !timed_out && deadline.is_some_and(|limit| at >= limit) {
        expire(tx, Some(worker), at)?;
    }
    let Some(change) = request.decide(phase.as_deref(), same, deadline, eligible, at)? else {
        return Ok(None);
    };
    let decision = PreparationDecision {
        host,
        deadline: change.deadline,
    };
    if !change.changed {
        return Ok(Some(decision));
    }
    // Never resurrect an earlier attempt, even after several abandonments or Runs.
    if !same && tx.execute(
        "INSERT INTO preparation_attempts (worker, attempt) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![worker, request.attempt],
    ).map_err(storage)? == 0 {
        return Ok(None);
    }
    persist(tx, request, &decision, change.phase, at)?;
    Ok(Some(decision))
}

fn persist(
    tx: &Transaction<'_>,
    request: &Preparation<'_>,
    decision: &PreparationDecision,
    phase: &str,
    at: i64,
) -> Result<(), Error> {
    let worker = &request.worker.0;
    tx.execute(
        "INSERT INTO worker_preparations (worker, command_id, phase, attempt, host, agent, revision, deadline)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (worker) DO UPDATE SET command_id = excluded.command_id, phase = excluded.phase,
           attempt = excluded.attempt, host = excluded.host, agent = excluded.agent, revision = excluded.revision,
           deadline = excluded.deadline, timed_out = worker_preparations.timed_out AND excluded.phase <> 'preparing'",
        params![worker, signed(request.command.0)?, phase, request.attempt, decision.host, request.agent, request.revision, decision.deadline],
    ).map_err(storage)?;
    if request.action == Action::Started {
        tx.execute(
            "INSERT INTO worker_heard (worker, heard) VALUES (?1, ?2)
             ON CONFLICT (worker) DO UPDATE SET heard = MAX(heard, excluded.heard)",
            params![worker, at],
        )
        .map_err(storage)?;
    }
    Ok(())
}

pub(crate) fn expire(tx: &Transaction<'_>, worker: Option<&str>, at: i64) -> Result<(), Error> {
    let mut due = tx
        .prepare(
            "UPDATE worker_preparations SET timed_out = TRUE
         WHERE NOT timed_out AND phase IN ('preparing','authorized') AND deadline <= ?1
           AND (?2 IS NULL OR worker = ?2) AND worker IN (SELECT current FROM ledgers)
         RETURNING worker, command_id, host, deadline",
        )
        .map_err(storage)?;
    let mut rows = due.query(params![at, worker]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let body = serde_json::json!({
            "worker": row.get::<_, String>(0).map_err(storage)?,
            "command": row.get::<_, i64>(1).map_err(storage)?,
            "host": row.get::<_, String>(2).map_err(storage)?,
            "deadline": row.get::<_, i64>(3).map_err(storage)?,
        })
        .to_string();
        tx.execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, 'preparation_timed_out', ?2)",
            params![at, body],
        )
        .map_err(storage)?;
    }
    Ok(())
}
