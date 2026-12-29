//! Typed Findings and per-reviewer `last_reviewed_head` / `base_head` storage in SQLite.

use jidoka_domain::finding::{FindingStatus, PostMergeAction, Severity};
use jidoka_factory_store::{
    AcceptedHead, Advance, Error, Findings, FindingsCommit, NewFinding, ReviewHead, StoredFinding,
};
use rusqlite::{OptionalExtension, params};

use crate::engine::{Sqlite, signed, storage, unsigned};

fn decode_finding(row: &rusqlite::Row<'_>) -> Result<StoredFinding, Error> {
    let id: i64 = row.get(0).map_err(storage)?;
    let categories_json: String = row.get(4).map_err(storage)?;
    let severity_s: String = row.get(5).map_err(storage)?;
    let blocking: i64 = row.get(9).map_err(storage)?;
    let status_s: String = row.get(10).map_err(storage)?;
    let bounce_count: i64 = row.get(11).map_err(storage)?;
    let categories: Vec<String> =
        serde_json::from_str(&categories_json).map_err(|e| Error::Storage(e.to_string()))?;
    let severity = Severity::from_name(&severity_s)
        .ok_or_else(|| Error::Storage(format!("unknown finding severity {severity_s:?}")))?;
    let status = FindingStatus::from_name(&status_s)
        .ok_or_else(|| Error::Storage(format!("unknown finding status {status_s:?}")))?;
    Ok(StoredFinding {
        id: unsigned(id)?,
        issue: row.get(1).map_err(storage)?,
        step: row.get(2).map_err(storage)?,
        role: row.get(3).map_err(storage)?,
        categories,
        severity,
        location: row.get(6).map_err(storage)?,
        problem: row.get(7).map_err(storage)?,
        fix: row.get(8).map_err(storage)?,
        blocking: blocking != 0,
        status,
        bounce_count: u32::try_from(bounce_count).map_err(|e| Error::Storage(e.to_string()))?,
    })
}

impl Findings for Sqlite {
    fn record_finding(&self, finding: &NewFinding, at: i64) -> Result<u64, Error> {
        let categories = serde_json::to_string(&finding.categories)
            .map_err(|e| Error::Storage(e.to_string()))?;
        let connection = self.lock()?;
        connection
            .execute(
                "INSERT INTO findings (issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'open', 0, ?10)",
                params![
                    finding.issue,
                    finding.step,
                    finding.role,
                    categories,
                    finding.severity.as_str(),
                    finding.location,
                    finding.problem,
                    finding.fix,
                    i64::from(finding.blocking),
                    at,
                ],
            )
            .map_err(storage)?;
        unsigned(connection.last_insert_rowid())
    }

    fn open_findings(&self, issue: &str, role: Option<&str>) -> Result<Vec<StoredFinding>, Error> {
        let connection = self.lock()?;
        if let Some(role) = role {
            let mut stmt = connection
                .prepare(
                    "SELECT id, issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count
                     FROM findings WHERE issue = ?1 AND role = ?2 AND status = 'open' ORDER BY id",
                )
                .map_err(storage)?;
            let mut rows = stmt.query(params![issue, role]).map_err(storage)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(storage)? {
                out.push(decode_finding(row)?);
            }
            Ok(out)
        } else {
            let mut stmt = connection
                .prepare(
                    "SELECT id, issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count
                     FROM findings WHERE issue = ?1 AND status = 'open' ORDER BY id",
                )
                .map_err(storage)?;
            let mut rows = stmt.query(params![issue]).map_err(storage)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(storage)? {
                out.push(decode_finding(row)?);
            }
            Ok(out)
        }
    }

    fn update_finding(
        &self,
        id: u64,
        status: FindingStatus,
        bounce_count: u32,
        at: i64,
    ) -> Result<bool, Error> {
        let id = signed(id)?;
        let changed = self
            .lock()?
            .execute(
                "UPDATE findings SET status = ?2, bounce_count = ?3, updated_at = ?4 WHERE id = ?1",
                params![id, status.as_str(), i64::from(bounce_count), at],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn close_non_blocking(&self, issue: &str, step: &str, at: i64) -> Result<usize, Error> {
        self.lock()?
            .execute(
                "UPDATE findings SET status = 'closed_by_approval', updated_at = ?3
                 WHERE issue = ?1 AND step = ?2 AND blocking = 0 AND status = 'open'",
                params![issue, step, at],
            )
            .map_err(storage)
    }

    fn set_review_head(
        &self,
        issue: &str,
        role: &str,
        head: &str,
        base_head: Option<&str>,
        at: i64,
    ) -> Result<(), Error> {
        self.lock()?
            .execute(
                "INSERT INTO review_heads (issue, role, last_reviewed_head, base_head, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (issue, role) DO UPDATE SET
                   last_reviewed_head = excluded.last_reviewed_head,
                   base_head = excluded.base_head,
                   updated_at = excluded.updated_at",
                params![issue, role, head, base_head, at],
            )
            .map_err(storage)?;
        Ok(())
    }

    fn review_head(&self, issue: &str, role: &str) -> Result<Option<ReviewHead>, Error> {
        self.lock()?
            .query_row(
                "SELECT last_reviewed_head, base_head FROM review_heads WHERE issue = ?1 AND role = ?2",
                params![issue, role],
                |row| {
                    Ok(ReviewHead {
                        last_reviewed_head: row.get(0)?,
                        base_head: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(storage)
    }

    fn record_post_merge_actions(
        &self,
        issue: &str,
        actions: &[PostMergeAction],
        at: i64,
    ) -> Result<(), Error> {
        if actions.is_empty() {
            return Ok(());
        }
        let mut connection = self.lock()?;
        let tx = connection.transaction().map_err(storage)?;
        for action in actions {
            tx.execute(
                "INSERT INTO post_merge_actions (issue, action, why_only_human, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![issue, action.action, action.why_only_human, at],
            )
            .map_err(storage)?;
        }
        tx.commit().map_err(storage)
    }

    fn post_merge_actions(&self, issue: &str) -> Result<Vec<PostMergeAction>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare(
                "SELECT action, why_only_human FROM post_merge_actions WHERE issue = ?1 ORDER BY id",
            )
            .map_err(storage)?;
        let mut rows = stmt.query(params![issue]).map_err(storage)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(storage)? {
            out.push(PostMergeAction {
                action: row.get(0).map_err(storage)?,
                why_only_human: row.get(1).map_err(storage)?,
            });
        }
        Ok(out)
    }

    fn accepted_head(&self, issue: &str, visit: usize) -> Result<Option<AcceptedHead>, Error> {
        let visit = i64::try_from(visit).map_err(|error| Error::Storage(error.to_string()))?;
        self.lock()?
            .query_row(
                "SELECT sha, tree, evidence FROM accepted_heads WHERE issue = ?1 AND visit = ?2",
                params![issue, visit],
                |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?)),
            )
            .optional()
            .map_err(storage)?
            .map(|(sha, tree, evidence)| {
                Ok(AcceptedHead {
                    sha,
                    tree,
                    evidence: serde_json::from_str(&evidence)
                        .map_err(|error| Error::Storage(error.to_string()))?,
                })
            })
            .transpose()
    }

    fn advance_with_findings(
        &self,
        outpost: &str,
        upto: u64,
        change: Option<&Advance>,
        findings: Option<&FindingsCommit>,
        placement: Option<jidoka_factory_store::OutpostPlacement<'_>>,
        at: i64,
    ) -> Result<bool, Error> {
        self.transact(|tx| {
            let event = if upto == 0 {
                None
            } else {
                let stream = crate::enrolments::active_stream(tx, outpost)?;
                let seq = signed(upto)?;
                if !drive_event(tx, &stream, seq, false)? {
                    return Ok(false);
                }
                Some((stream, seq))
            };
            if let Some(change) = change {
                if let Some((stream, seq)) = event
                    && (!course_matches(tx, change)?
                        || !admit_done(tx, outpost, &stream, seq, &change.issue, at)?)
                {
                    return Ok(false);
                }
                // Admission released only the outgoing Worker's slot, inside this transaction.
                if let (Some((_, worker)), Some(target)) = (&change.next, placement) {
                    if target.outpost != outpost
                        && !crate::engine::claim_routed(
                            tx,
                            target.outpost,
                            &change.issue,
                            None,
                            false,
                        )?
                    {
                        return Err(Error::NoHost);
                    }
                    crate::fleet::place_next_worker(
                        tx,
                        worker,
                        target.outpost,
                        target.kind.name(),
                        target.host,
                        target.fast_after,
                        at,
                    )?;
                }
                crate::engine::write_course(tx, change, at)?;
                if let Some(commit) = findings {
                    write_findings_commit(tx, change, commit, at)?;
                }
            }
            Ok(true)
        })
    }
}

pub(crate) fn drive_event(
    tx: &rusqlite::Transaction<'_>,
    stream: &str,
    seq: i64,
    defer: bool,
) -> Result<bool, Error> {
    let next = tx
        .execute(
            "INSERT INTO driven (outpost, seq)
         SELECT outpost, seq FROM outpost_events WHERE outpost = ?1 AND seq = ?2
           AND (NOT ?3 OR kind IN ('agent_done', 'worker_exited'))
           AND COALESCE((SELECT seq FROM driven WHERE outpost = ?1), 0) = ?2 - 1
         ON CONFLICT (outpost) DO UPDATE SET seq = excluded.seq",
            params![stream, seq, defer],
        )
        .map_err(storage)?
        != 0;
    if next != defer {
        return Ok(next);
    }
    // A retry consumes the deferral marker, not another cursor position.
    tx.execute(
        "UPDATE outpost_events SET done_deferred = ?3
         WHERE outpost = ?1 AND seq = ?2 AND done_deferred <> ?3",
        params![stream, seq, defer],
    )
    .map(|changed| changed != 0)
    .map_err(storage)
}

fn course_matches(tx: &rusqlite::Transaction<'_>, change: &Advance) -> Result<bool, Error> {
    let Some(((step, _), earlier)) = change.course.visits.split_last() else {
        return tx
            .query_row(
                "SELECT NOT EXISTS (SELECT 1 FROM courses WHERE issue = ?1)",
                [&change.issue],
                |row| row.get(0),
            )
            .map_err(storage);
    };
    course_at(
        tx,
        &change.issue,
        &change.course.pipeline,
        &step.0,
        earlier.len(),
    )
}

pub(crate) fn course_at(
    tx: &rusqlite::Transaction<'_>,
    issue: &str,
    pipeline: &str,
    step: &str,
    visit: usize,
) -> Result<bool, Error> {
    let visit = i64::try_from(visit).map_err(|error| Error::Storage(error.to_string()))?;
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM courses
         WHERE issue = ?1 AND pipeline = ?2 AND state = 'at' AND step = ?3
           AND COALESCE((SELECT MAX(position) + 1 FROM course_visits WHERE issue = ?1), 0) = ?4)",
        params![issue, pipeline, step, visit],
        |row| row.get(0),
    )
    .map_err(storage)
}

fn admit_done(
    tx: &rusqlite::Transaction<'_>,
    outpost: &str,
    stream: &str,
    seq: i64,
    issue: &str,
    at: i64,
) -> Result<bool, Error> {
    #[derive(serde::Deserialize)]
    struct Done<'a> {
        #[serde(borrow)]
        worker: std::borrow::Cow<'a, str>,
    }

    let body: Option<String> = tx
        .query_row(
            "SELECT body FROM outpost_events WHERE outpost = ?1 AND seq = ?2 AND kind = 'agent_done'",
            params![stream, seq],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    let Some(body) = body else {
        return Ok(true);
    };
    let Ok(done) = serde_json::from_str::<Done<'_>>(&body) else {
        return Ok(false);
    };
    let worker = done.worker.as_ref();
    let accepted = tx
        .execute(
            "UPDATE outpost_events SET done_accepted = 1 WHERE outpost = ?1 AND seq = ?2
               AND EXISTS (
                   SELECT 1 FROM ledgers l JOIN commands c
                       ON c.issue = l.issue AND c.role = l.role AND c.worker = l.current
                   LEFT JOIN worker_hosts b ON b.worker = c.worker
                   WHERE l.issue = ?3 AND l.current = ?4 AND COALESCE(b.outpost, c.claimed_outpost) = ?5
               )",
            params![stream, seq, issue, worker, outpost],
        )
        .map_err(storage)?
        != 0;
    if accepted {
        tx.execute(
            "INSERT INTO worker_heard (worker, heard, waiting_until) VALUES (?1, ?2, ?3)
             ON CONFLICT (worker) DO UPDATE SET heard = MAX(heard, excluded.heard),
                 waiting_until = excluded.waiting_until",
            params![worker, at, i64::MAX],
        )
        .map_err(storage)?;
    }
    Ok(accepted)
}

fn write_findings_commit(
    tx: &rusqlite::Transaction<'_>,
    change: &Advance,
    commit: &FindingsCommit,
    at: i64,
) -> Result<(), Error> {
    let issue = change.issue.as_str();
    if let Some(head) = &commit.accepted_head {
        let visit = i64::try_from(change.course.visits.len())
            .map_err(|error| Error::Storage(error.to_string()))?;
        let evidence = serde_json::to_string(&head.evidence)
            .map_err(|error| Error::Storage(error.to_string()))?;
        tx.execute(
            "INSERT INTO accepted_heads (issue, visit, sha, tree, evidence)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (issue, visit) DO NOTHING",
            params![issue, visit, head.sha, head.tree, evidence],
        )
        .map_err(storage)?;
    }
    for &(id, status, bounce_count) in &commit.updates {
        tx.execute(
            "UPDATE findings SET status = ?2, bounce_count = ?3, updated_at = ?4 WHERE id = ?1 AND issue = ?5",
            params![signed(id)?, status.as_str(), i64::from(bounce_count), at, issue],
        )
        .map_err(storage)?;
    }
    for finding in &commit.new_findings {
        let categories = serde_json::to_string(&finding.categories)
            .map_err(|e| Error::Storage(e.to_string()))?;
        tx.execute(
            "INSERT INTO findings (issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'open', 0, ?10)",
            params![
                finding.issue,
                finding.step,
                finding.role,
                categories,
                finding.severity.as_str(),
                finding.location,
                finding.problem,
                finding.fix,
                i64::from(finding.blocking),
                at,
            ],
        )
        .map_err(storage)?;
    }
    if let Some(step) = &commit.close_non_blocking_step {
        tx.execute(
            "UPDATE findings SET status = 'closed_by_approval', updated_at = ?3
             WHERE issue = ?1 AND step = ?2 AND blocking = 0 AND status = 'open'",
            params![issue, step, at],
        )
        .map_err(storage)?;
    }
    if let Some((role, head, base_head)) = &commit.review_head {
        tx.execute(
            "INSERT INTO review_heads (issue, role, last_reviewed_head, base_head, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (issue, role) DO UPDATE SET
               last_reviewed_head = excluded.last_reviewed_head,
               base_head = excluded.base_head,
               updated_at = excluded.updated_at",
            params![issue, role, head, base_head.as_deref(), at],
        )
        .map_err(storage)?;
    }
    for action in &commit.post_merge_actions {
        tx.execute(
            "INSERT INTO post_merge_actions (issue, action, why_only_human, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![issue, action.action, action.why_only_human, at],
        )
        .map_err(storage)?;
    }
    for (project, body) in &commit.dispute_escalations {
        crate::messages::send_machine_request(tx, project, body, at)?;
    }
    Ok(())
}
