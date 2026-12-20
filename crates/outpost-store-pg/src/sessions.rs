use jidoka_outpost_store::{Error, SessionRecord, Sessions, WorkerId};

use crate::engine::{Postgres, storage};

fn signed(value: u64) -> Result<i64, Error> {
    i64::try_from(value)
        .map_err(|error| Error::Storage(format!("number {value} out of range: {error}")))
}

fn unsigned(value: i64) -> Result<u64, Error> {
    u64::try_from(value)
        .map_err(|error| Error::Storage(format!("negative number {value}: {error}")))
}

impl Sessions for Postgres {
    fn append_session_chunk(
        &self,
        worker: &WorkerId,
        issue: &str,
        role: &str,
        source_path: &str,
        byte_offset: u64,
        content: &str,
        at: i64,
    ) -> Result<(), Error> {
        let offset = signed(byte_offset)?;
        self.transact(|tx| {
            tx.execute(
                "INSERT INTO sessions (worker, issue, role, source_path, byte_offset, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (worker) DO UPDATE SET
                    issue = CASE WHEN excluded.issue = '' THEN sessions.issue ELSE excluded.issue END,
                    role = CASE WHEN excluded.role = '' THEN sessions.role ELSE excluded.role END,
                    source_path = excluded.source_path,
                    byte_offset = excluded.byte_offset,
                    updated_at = excluded.updated_at",
                &[&worker.0, &issue, &role, &source_path, &offset, &at],
            )
            .map_err(storage)?;
            if !content.is_empty() {
                let next_seq: i64 = tx
                    .query_one(
                        "SELECT COALESCE(MAX(seq), 0) + 1 FROM session_chunks WHERE worker = $1",
                        &[&worker.0],
                    )
                    .map_err(storage)?
                    .get(0);
                tx.execute(
                    "INSERT INTO session_chunks (worker, seq, at, content) VALUES ($1, $2, $3, $4)",
                    &[&worker.0, &next_seq, &at, &content],
                )
                .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn session_offset(&self, worker: &WorkerId, source_path: &str) -> Result<u64, Error> {
        let row = self
            .lock()?
            .query_opt(
                "SELECT byte_offset FROM sessions WHERE worker = $1 AND source_path = $2",
                &[&worker.0, &source_path],
            )
            .map_err(storage)?;
        row.map_or(Ok(0), |r| unsigned(r.get(0)))
    }

    fn list_sessions(&self) -> Result<Vec<SessionRecord>, Error> {
        let rows = self
            .lock()?
            .query(
                "SELECT worker, issue, role, source_path, byte_offset, updated_at
                 FROM sessions ORDER BY updated_at ASC, worker ASC",
                &[],
            )
            .map_err(storage)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(SessionRecord {
                worker: WorkerId(row.get(0)),
                issue: row.get(1),
                role: row.get(2),
                source_path: row.get(3),
                byte_offset: unsigned(row.get(4))?,
                updated_at: row.get(5),
            });
        }
        Ok(out)
    }

    fn session_content(&self, worker: &WorkerId) -> Result<String, Error> {
        let rows = self
            .lock()?
            .query(
                "SELECT content FROM session_chunks WHERE worker = $1 ORDER BY seq ASC",
                &[&worker.0],
            )
            .map_err(storage)?;
        let mut out = String::new();
        for row in rows {
            let chunk: String = row.get(0);
            out.push_str(&chunk);
        }
        Ok(out)
    }
}
