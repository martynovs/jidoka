//! Typed Findings and per-reviewer `last_reviewed_head` / `base_head` storage in SQLite.

use jidoka_domain::finding::{FindingStatus, PostMergeAction, Severity};
use jidoka_factory_store::{
    Advance, Error, Findings, FindingsCommit, NewFinding, ReviewHead, StoredFinding,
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
                    "INSERT INTO driven (outpost, seq) VALUES (?1, ?2)
                     ON CONFLICT (outpost) DO UPDATE SET seq = MAX(driven.seq, excluded.seq)",
                    params![stream, signed(upto)?],
                )
                .map_err(storage)?;
            Ok(())
        })
    }
}

fn write_findings_commit(
    tx: &rusqlite::Transaction<'_>,
    issue: &str,
    commit: &FindingsCommit,
    at: i64,
) -> Result<(), Error> {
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
