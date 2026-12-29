//! Typed Findings and per-reviewer `last_reviewed_head` / `base_head` storage in Postgres.

use jidoka_domain::finding::{FindingStatus, PostMergeAction, Severity};
use jidoka_factory_store::{
    AcceptedHead, Advance, Error, Findings, FindingsCommit, NewFinding, ReviewHead, StoredFinding,
};

use crate::engine::{Postgres, signed, storage, unsigned};

fn decode_finding(row: &postgres::Row) -> Result<StoredFinding, Error> {
    let id: i64 = row.get(0);
    let categories_json: String = row.get(4);
    let severity_s: String = row.get(5);
    let status_s: String = row.get(10);
    let bounce_count: i32 = row.get(11);
    let categories: Vec<String> =
        serde_json::from_str(&categories_json).map_err(|e| Error::Storage(e.to_string()))?;
    let severity = Severity::from_name(&severity_s)
        .ok_or_else(|| Error::Storage(format!("unknown finding severity {severity_s:?}")))?;
    let status = FindingStatus::from_name(&status_s)
        .ok_or_else(|| Error::Storage(format!("unknown finding status {status_s:?}")))?;
    Ok(StoredFinding {
        id: unsigned(id)?,
        issue: row.get(1),
        step: row.get(2),
        role: row.get(3),
        categories,
        severity,
        location: row.get(6),
        problem: row.get(7),
        fix: row.get(8),
        blocking: row.get(9),
        status,
        bounce_count: u32::try_from(bounce_count).map_err(|e| Error::Storage(e.to_string()))?,
    })
}

impl Findings for Postgres {
    fn record_finding(&self, finding: &NewFinding, at: i64) -> Result<u64, Error> {
        let categories = serde_json::to_string(&finding.categories)
            .map_err(|e| Error::Storage(e.to_string()))?;
        let severity = finding.severity.as_str();
        let row = self
            .lock()?
            .query_one(
                "INSERT INTO findings (issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'open', 0, $10)
                 RETURNING id",
                &[
                    &finding.issue,
                    &finding.step,
                    &finding.role,
                    &categories,
                    &severity,
                    &finding.location,
                    &finding.problem,
                    &finding.fix,
                    &finding.blocking,
                    &at,
                ],
            )
            .map_err(storage)?;
        unsigned(row.get(0))
    }

    fn open_findings(&self, issue: &str, role: Option<&str>) -> Result<Vec<StoredFinding>, Error> {
        let mut client = self.lock()?;
        let rows = if let Some(role) = role {
            client
                .query(
                    "SELECT id, issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count
                     FROM findings WHERE issue = $1 AND role = $2 AND status = 'open' ORDER BY id",
                    &[&issue, &role],
                )
                .map_err(storage)?
        } else {
            client
                .query(
                    "SELECT id, issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count
                     FROM findings WHERE issue = $1 AND status = 'open' ORDER BY id",
                    &[&issue],
                )
                .map_err(storage)?
        };
        rows.iter().map(decode_finding).collect()
    }

    fn update_finding(
        &self,
        id: u64,
        status: FindingStatus,
        bounce_count: u32,
        at: i64,
    ) -> Result<bool, Error> {
        let id = signed(id)?;
        let bounce = i32::try_from(bounce_count).map_err(|e| Error::Storage(e.to_string()))?;
        let status_s = status.as_str();
        let changed = self
            .lock()?
            .execute(
                "UPDATE findings SET status = $2, bounce_count = $3, updated_at = $4 WHERE id = $1",
                &[&id, &status_s, &bounce, &at],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn close_non_blocking(&self, issue: &str, step: &str, at: i64) -> Result<usize, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE findings SET status = 'closed_by_approval', updated_at = $3
                 WHERE issue = $1 AND step = $2 AND blocking = FALSE AND status = 'open'",
                &[&issue, &step, &at],
            )
            .map_err(storage)?;
        usize::try_from(changed).map_err(|e| Error::Storage(e.to_string()))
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
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (issue, role) DO UPDATE SET
                   last_reviewed_head = excluded.last_reviewed_head,
                   base_head = excluded.base_head,
                   updated_at = excluded.updated_at",
                &[&issue, &role, &head, &base_head, &at],
            )
            .map_err(storage)?;
        Ok(())
    }

    fn review_head(&self, issue: &str, role: &str) -> Result<Option<ReviewHead>, Error> {
        Ok(self
            .lock()?
            .query_opt(
                "SELECT last_reviewed_head, base_head FROM review_heads WHERE issue = $1 AND role = $2",
                &[&issue, &role],
            )
            .map_err(storage)?
            .map(|row| ReviewHead {
                last_reviewed_head: row.get(0),
                base_head: row.get(1),
            }))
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
        let mut client = self.lock()?;
        let mut tx = client.transaction().map_err(storage)?;
        for action in actions {
            tx.execute(
                "INSERT INTO post_merge_actions (issue, action, why_only_human, created_at)
                 VALUES ($1, $2, $3, $4)",
                &[&issue, &action.action, &action.why_only_human, &at],
            )
            .map_err(storage)?;
        }
        tx.commit().map_err(storage)
    }

    fn post_merge_actions(&self, issue: &str) -> Result<Vec<PostMergeAction>, Error> {
        let rows = self
            .lock()?
            .query(
                "SELECT action, why_only_human FROM post_merge_actions WHERE issue = $1 ORDER BY id",
                &[&issue],
            )
            .map_err(storage)?;
        Ok(rows
            .into_iter()
            .map(|row| PostMergeAction {
                action: row.get(0),
                why_only_human: row.get(1),
            })
            .collect())
    }

    fn accepted_head(&self, issue: &str, visit: usize) -> Result<Option<AcceptedHead>, Error> {
        let visit = i64::try_from(visit).map_err(|error| Error::Storage(error.to_string()))?;
        self.lock()?
            .query_opt(
                "SELECT sha, tree, evidence FROM accepted_heads WHERE issue = $1 AND visit = $2",
                &[&issue, &visit],
            )
            .map_err(storage)?
            .map(|row| {
                let evidence: String = row.get(2);
                Ok(AcceptedHead {
                    sha: row.get(0),
                    tree: row.get(1),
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
    tx: &mut postgres::Transaction<'_>,
    stream: &str,
    seq: i64,
    defer: bool,
) -> Result<bool, Error> {
    let next = tx
        .execute(
            "INSERT INTO driven (outpost, seq)
         SELECT outpost, seq FROM outpost_events WHERE outpost = $1 AND seq = $2
           AND (NOT $3 OR kind IN ('agent_done', 'worker_exited'))
           AND COALESCE((SELECT seq FROM driven WHERE outpost = $1), 0) = $2 - 1
         ON CONFLICT (outpost) DO UPDATE SET seq = excluded.seq",
            &[&stream, &seq, &defer],
        )
        .map_err(storage)?
        != 0;
    if next != defer {
        return Ok(next);
    }
    // A retry consumes the deferral marker, not another cursor position.
    tx.execute(
        "UPDATE outpost_events SET done_deferred = $3
         WHERE outpost = $1 AND seq = $2 AND done_deferred <> $3",
        &[&stream, &seq, &defer],
    )
    .map(|changed| changed != 0)
    .map_err(storage)
}

fn course_matches(tx: &mut postgres::Transaction<'_>, change: &Advance) -> Result<bool, Error> {
    let Some(((step, _), earlier)) = change.course.visits.split_last() else {
        return tx
            .query_one(
                "SELECT NOT EXISTS (SELECT 1 FROM courses WHERE issue = $1)",
                &[&change.issue],
            )
            .map(|row| row.get(0))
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
    tx: &mut postgres::Transaction<'_>,
    issue: &str,
    pipeline: &str,
    step: &str,
    visit: usize,
) -> Result<bool, Error> {
    let visit = i32::try_from(visit).map_err(|error| Error::Storage(error.to_string()))?;
    tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM courses
         WHERE issue = $1 AND pipeline = $2 AND state = 'at' AND step = $3
           AND COALESCE((SELECT MAX(position) + 1 FROM course_visits WHERE issue = $1), 0) = $4)",
        &[&issue, &pipeline, &step, &visit],
    )
    .map(|row| row.get(0))
    .map_err(storage)
}

fn admit_done(
    tx: &mut postgres::Transaction<'_>,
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

    let row = tx
        .query_opt(
            "SELECT body FROM outpost_events WHERE outpost = $1 AND seq = $2 AND kind = 'agent_done'",
            &[&stream, &seq],
        )
        .map_err(storage)?;
    let Some(row) = row else {
        return Ok(true);
    };
    let Ok(done) = serde_json::from_str::<Done<'_>>(row.get(0)) else {
        return Ok(false);
    };
    let worker = done.worker.as_ref();
    let accepted = tx
        .execute(
            "UPDATE outpost_events SET done_accepted = TRUE WHERE outpost = $1 AND seq = $2
               AND EXISTS (
                   SELECT 1 FROM ledgers l JOIN commands c
                       ON c.issue = l.issue AND c.role = l.role AND c.worker = l.current
                   LEFT JOIN worker_hosts b ON b.worker = c.worker
                   WHERE l.issue = $3 AND l.current = $4 AND COALESCE(b.outpost, c.claimed_outpost) = $5
               )",
            &[&stream, &seq, &issue, &worker, &outpost],
        )
        .map_err(storage)?
        != 0;
    if accepted {
        tx.execute(
            "INSERT INTO worker_heard (worker, heard, waiting_until) VALUES ($1, $2, $3)
             ON CONFLICT (worker) DO UPDATE SET heard = GREATEST(worker_heard.heard, excluded.heard),
                 waiting_until = excluded.waiting_until",
            &[&worker, &at, &i64::MAX],
        )
        .map_err(storage)?;
    }
    Ok(accepted)
}

fn write_findings_commit(
    tx: &mut postgres::Transaction<'_>,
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
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (issue, visit) DO NOTHING",
            &[&issue, &visit, &head.sha, &head.tree, &evidence],
        )
        .map_err(storage)?;
    }
    for &(id, status, bounce_count) in &commit.updates {
        let bounce = i32::try_from(bounce_count).map_err(|e| Error::Storage(e.to_string()))?;
        let status_s = status.as_str();
        tx.execute(
            "UPDATE findings SET status = $2, bounce_count = $3, updated_at = $4 WHERE id = $1 AND issue = $5",
            &[&signed(id)?, &status_s, &bounce, &at, &issue],
        )
        .map_err(storage)?;
    }
    for finding in &commit.new_findings {
        let categories = serde_json::to_string(&finding.categories)
            .map_err(|e| Error::Storage(e.to_string()))?;
        let severity = finding.severity.as_str();
        tx.execute(
            "INSERT INTO findings (issue, step, role, categories, severity, location, problem, fix, blocking, status, bounce_count, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'open', 0, $10)",
            &[
                &finding.issue,
                &finding.step,
                &finding.role,
                &categories,
                &severity,
                &finding.location,
                &finding.problem,
                &finding.fix,
                &finding.blocking,
                &at,
            ],
        )
        .map_err(storage)?;
    }
    if let Some(step) = &commit.close_non_blocking_step {
        tx.execute(
            "UPDATE findings SET status = 'closed_by_approval', updated_at = $3
             WHERE issue = $1 AND step = $2 AND blocking = FALSE AND status = 'open'",
            &[&issue, &step, &at],
        )
        .map_err(storage)?;
    }
    if let Some((role, head, base_head)) = &commit.review_head {
        let base_ref = base_head.as_deref();
        tx.execute(
            "INSERT INTO review_heads (issue, role, last_reviewed_head, base_head, updated_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (issue, role) DO UPDATE SET
               last_reviewed_head = excluded.last_reviewed_head,
               base_head = excluded.base_head,
               updated_at = excluded.updated_at",
            &[&issue, &role, &head, &base_ref, &at],
        )
        .map_err(storage)?;
    }
    for action in &commit.post_merge_actions {
        tx.execute(
            "INSERT INTO post_merge_actions (issue, action, why_only_human, created_at)
             VALUES ($1, $2, $3, $4)",
            &[&issue, &action.action, &action.why_only_human, &at],
        )
        .map_err(storage)?;
    }
    for (project, body) in &commit.dispute_escalations {
        crate::messages::send_machine_request(tx, project, body, at)?;
    }
    Ok(())
}
