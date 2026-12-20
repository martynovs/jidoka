use jidoka_domain::usage::{UsageRecord, WorkerMeta};
use jidoka_factory_store::{Error, Usage};

use crate::engine::{Postgres, storage};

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

impl Usage for Postgres {
    fn record_usage(&self, outpost: &str, seq: u64, record: &UsageRecord) -> Result<(), Error> {
        let seq_i = signed(seq)?;
        let input = signed(record.input_tokens)?;
        let output = signed(record.output_tokens)?;
        let cache_read = signed(record.cache_read_tokens)?;
        let cache_create = signed(record.cache_creation_tokens)?;
        self.lock()?
            .execute(
                "INSERT INTO worker_usage
                 (outpost, seq, worker, issue, role, project, model,
                  input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
                 ON CONFLICT (outpost, seq) DO NOTHING",
                &[
                    &outpost,
                    &seq_i,
                    &record.worker,
                    &record.issue,
                    &record.role,
                    &record.project,
                    &record.model,
                    &input,
                    &output,
                    &cache_read,
                    &cache_create,
                    &record.at,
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
        let rows = self
            .lock()?
            .query(
                "SELECT worker, issue, role, project, model,
                        input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, at
                 FROM worker_usage
                 WHERE ($1::TEXT IS NULL OR project = $1) AND ($2::TEXT IS NULL OR issue = $2)
                 ORDER BY at ASC, outpost ASC, seq ASC",
                &[&project, &issue],
            )
            .map_err(storage)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(UsageRecord {
                worker: row.get(0),
                issue: row.get(1),
                role: row.get(2),
                project: row.get(3),
                model: row.get(4),
                input_tokens: unsigned(row.get(5))?,
                output_tokens: unsigned(row.get(6))?,
                cache_read_tokens: unsigned(row.get(7))?,
                cache_creation_tokens: unsigned(row.get(8))?,
                at: row.get(9),
            });
        }
        Ok(out)
    }

    fn placed_workers(
        &self,
        project: Option<&str>,
        issue: Option<&str>,
    ) -> Result<Vec<WorkerMeta>, Error> {
        let rows = self
            .lock()?
            .query(
                "SELECT worker, issue, role FROM commands ORDER BY id ASC",
                &[],
            )
            .map_err(storage)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let worker: String = row.get(0);
            let iss: String = row.get(1);
            let role: String = row.get(2);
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
