//! A claim, its Host and the verified pins are read under the same lock as the attempt.

use jidoka_domain::provisioning::Action;
use jidoka_factory_store::{Error, Key, Preparation, PreparationDecision};
use postgres::Transaction;

use crate::engine::{mirror_access, signed, storage};
use crate::pins::verified;

pub(crate) fn prepare(
    tx: &mut Transaction<'_>,
    outpost: &str,
    request: &Preparation<'_>,
    now: &dyn Fn() -> i64,
) -> Result<Option<PreparationDecision>, Error> {
    let worker = &request.worker.0;
    let command = signed(request.command.0)?;
    let Some(row) = tx.query_opt(
        "SELECT b.host, c.issue, c.role, p.phase, COALESCE(p.attempt = $4, FALSE), p.deadline, COALESCE(p.timed_out, FALSE)
         FROM commands c JOIN ledgers l ON l.issue = c.issue AND l.role = c.role AND l.current = c.worker
         JOIN worker_hosts b ON b.worker = c.worker AND b.outpost = c.claimed_outpost
         LEFT JOIN worker_preparations p ON p.worker = c.worker
         LEFT JOIN worker_placements w ON w.worker = c.worker
         LEFT JOIN worker_heard h ON h.worker = c.worker
         WHERE c.id = $1 AND c.worker = $2 AND c.claimed_outpost = $3 AND c.status = 'claimed'
           AND b.host IS NOT NULL AND (h.waiting_until IS DISTINCT FROM $7 OR $8)
           AND COALESCE(w.agent, p.agent, $5) = $5
           AND (p.attempt IS NULL OR p.attempt <> $4 OR
             (p.command_id = c.id AND p.host = b.host AND p.agent = $5 AND p.revision = $6))",
        &[&command, worker, &outpost, &request.attempt, &request.agent, &request.revision, &i64::MAX, &(request.action == Action::Started)],
    ).map_err(storage)? else {
        return Ok(None);
    };
    let host: String = row.get(0);
    let key = Key {
        issue: row.get(1),
        role: row.get(2),
    };
    let same: bool = row.get(4);
    let deadline: Option<i64> = row.get(5);
    let timed_out: bool = row.get(6);
    let eligible = matches!(request.action, Action::Begin | Action::Authorize)
        && !(same && timed_out)
        && verified(tx, outpost, &host, request.agent, request.revision)?
        && mirror_access(tx, outpost, &key)? != Some(false);
    let at = now();
    if !timed_out && deadline.is_some_and(|limit| at >= limit) {
        expire(tx, Some(worker), at)?;
    }
    let Some(change) = request.decide(row.get(3), same, deadline, eligible, at)? else {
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
        "INSERT INTO preparation_attempts (worker, attempt) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        &[worker, &request.attempt],
    ).map_err(storage)? == 0 {
        return Ok(None);
    }
    persist(tx, request, &decision, change.phase, at)?;
    Ok(Some(decision))
}

fn persist(
    tx: &mut Transaction<'_>,
    request: &Preparation<'_>,
    decision: &PreparationDecision,
    phase: &str,
    at: i64,
) -> Result<(), Error> {
    let worker = &request.worker.0;
    tx.execute(
        "INSERT INTO worker_preparations (worker, command_id, phase, attempt, host, agent, revision, deadline)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (worker) DO UPDATE SET command_id = excluded.command_id, phase = excluded.phase,
           attempt = excluded.attempt, host = excluded.host, agent = excluded.agent, revision = excluded.revision,
           deadline = excluded.deadline, timed_out = worker_preparations.timed_out AND excluded.phase <> 'preparing'",
        &[worker, &signed(request.command.0)?, &phase, &request.attempt, &decision.host, &request.agent, &request.revision, &decision.deadline],
    ).map_err(storage)?;
    if request.action == Action::Started {
        tx.execute(
            "INSERT INTO worker_heard (worker, heard) VALUES ($1, $2)
             ON CONFLICT (worker) DO UPDATE SET heard = GREATEST(worker_heard.heard, excluded.heard)",
            &[worker, &at],
        ).map_err(storage)?;
    }
    Ok(())
}

pub(crate) fn expire(tx: &mut Transaction<'_>, worker: Option<&str>, at: i64) -> Result<(), Error> {
    let rows = tx
        .query(
            "UPDATE worker_preparations SET timed_out = TRUE
         WHERE NOT timed_out AND phase IN ('preparing','authorized') AND deadline <= $1
           AND (worker = $2 OR $2 IS NULL) AND worker IN (SELECT current FROM ledgers)
         RETURNING worker, command_id, host, deadline",
            &[&at, &worker],
        )
        .map_err(storage)?;
    for row in rows {
        let body = serde_json::json!({
            "worker": row.get::<_, &str>(0), "command": row.get::<_, i64>(1),
            "host": row.get::<_, &str>(2), "deadline": row.get::<_, i64>(3),
        })
        .to_string();
        tx.execute(
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, 'preparation_timed_out', $2 FROM events",
            &[&at, &body],
        )
        .map_err(storage)?;
    }
    Ok(())
}
