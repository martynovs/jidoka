use jidoka_domain::usage::{UsageRecord, WorkerMeta};
use jidoka_factory_store::{Error, Usage};
use rusqlite::params;

use crate::engine::{Sqlite, storage};

fn signed(value: u64) -> Result<i64, Error> {
    i64::try_from(value)
        .map_err(|error| Error::Storage(format!("number {value} out of range: {error}")))
}

fn unsigned(value: i64) -> Result<u64, Error> {
    u64::try_from(value)
        .map_err(|error| Error::Storage(format!("negative number {value}: {error}")))
}

fn project_of_issue(issue: &str) -> String {
    issue
        .rsplit_once('#')
        .map_or_else(String::new, |(p, _)| p.to_owned())
}

impl Usage for Sqlite {
    fn record_usage(&self, outpost: &str, seq: u64, record: &UsageRecord) -> Result<(), Error> {
        let seq_i = signed(seq)?;
        let input = signed(record.input_tokens)?;
        let output = signed(record.output_tokens)?;
        let cache_read = signed(record.cache_read_tokens)?;
        let cache_create = signed(record.cache_creation_tokens)?;
        self.lock()?
            .execute(
                "INSERT OR IGNORE INTO worker_usage
                 (outpost, seq, worker, issue, role, project, model,
                  input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    outpost,
                    seq_i,
                    record.worker,
                    record.issue,
                    record.role,
                    record.project,
                    record.model,
                    input,
                    output,
                    cache_read,
                    cache_create,
                    record.at
                ],
            )
            .map(drop)
            .map_err(storage)
    }

    fn usage_records(
        &self,
        project: Option<&str>,
        issue: Option<&str>,
    ) -> Result<Vec<UsageRecord>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare(
                "SELECT worker, issue, role, project, model,
                        input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, at
                 FROM worker_usage
                 WHERE (?1 IS NULL OR project = ?1) AND (?2 IS NULL OR issue = ?2)
                 ORDER BY at ASC, outpost ASC, seq ASC",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map(params![project, issue], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            })
            .map_err(storage)?;
        let mut out = Vec::new();
        for row in rows {
            let (worker, iss, role, proj, model, inp, out_t, cr, cc, at) = row.map_err(storage)?;
            out.push(UsageRecord {
                worker,
                issue: iss,
                role,
                project: proj,
                model,
                input_tokens: unsigned(inp)?,
                output_tokens: unsigned(out_t)?,
                cache_read_tokens: unsigned(cr)?,
                cache_creation_tokens: unsigned(cc)?,
                at,
            });
        }
        Ok(out)
    }

    fn placed_workers(
        &self,
        project: Option<&str>,
        issue: Option<&str>,
    ) -> Result<Vec<WorkerMeta>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare("SELECT worker, issue, role FROM commands ORDER BY id ASC")
            .map_err(storage)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(storage)?;
        let mut out = Vec::new();
        for row in rows {
            let (worker, iss, role) = row.map_err(storage)?;
            let proj = project_of_issue(&iss);
            if project.is_some_and(|p| p != proj) || issue.is_some_and(|i| i != iss) {
                continue;
            }
            out.push(WorkerMeta {
                worker,
                issue: iss,
                role,
                project: proj,
            });
        }
        Ok(out)
    }
}
