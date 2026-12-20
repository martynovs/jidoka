//! Typed Findings and per-reviewer `last_reviewed_head` / `base_head` storage in Postgres.

use jidoka_domain::finding::{FindingStatus, PostMergeAction, Severity};
use jidoka_factory_store::{
    Advance, Error, Findings, FindingsCommit, NewFinding, ReviewHead, StoredFinding,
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

    fn advance_with_findings(
        &self,
        outpost: &str,
        upto: u64,
        change: Option<&Advance>,
        findings: Option<&FindingsCommit>,
        at: i64,
    ) -> Result<(), Error> {
        self.transact(|transaction| {
            if let Some(change) = change {
                crate::engine::write_course(transaction, change, at)?;
                if let Some(commit) = findings {
                    write_findings_commit(transaction, &change.issue, commit, at)?;
                }
            }
            let stream = crate::enrolments::active_stream(transaction, outpost)?;
            transaction
                .execute(
                    "INSERT INTO driven (outpost, seq) VALUES ($1, $2)
                     ON CONFLICT (outpost) DO UPDATE SET seq = GREATEST(driven.seq, excluded.seq)",
                    &[&stream, &signed(upto)?],
                )
                .map_err(storage)?;
            Ok(())
        })
    }
}

fn write_findings_commit(
    tx: &mut postgres::Transaction<'_>,
    issue: &str,
    commit: &FindingsCommit,
    at: i64,
) -> Result<(), Error> {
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
