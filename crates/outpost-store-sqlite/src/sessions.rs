use jidoka_outpost_store::{Error, SessionRecord, Sessions, WorkerId};
use rusqlite::{OptionalExtension, params};

use crate::engine::{Sqlite, storage};

fn signed(value: u64) -> Result<i64, Error> {
    i64::try_from(value)
        .map_err(|error| Error::Storage(format!("number {value} out of range: {error}")))
}

fn unsigned(value: i64) -> Result<u64, Error> {
    u64::try_from(value)
        .map_err(|error| Error::Storage(format!("negative number {value}: {error}")))
}

impl Sessions for Sqlite {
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
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (worker) DO UPDATE SET
                    issue = CASE WHEN excluded.issue = '' THEN sessions.issue ELSE excluded.issue END,
                    role = CASE WHEN excluded.role = '' THEN sessions.role ELSE excluded.role END,
                    source_path = excluded.source_path,
                    byte_offset = excluded.byte_offset,
                    updated_at = excluded.updated_at",
                params![worker.0, issue, role, source_path, offset, at],
            )
            .map_err(storage)?;
            if !content.is_empty() {
                let next_seq: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(seq), 0) + 1 FROM session_chunks WHERE worker = ?1",
                        params![worker.0],
                        |row| row.get(0),
                    )
                    .map_err(storage)?;
                tx.execute(
                    "INSERT INTO session_chunks (worker, seq, at, content) VALUES (?1, ?2, ?3, ?4)",
                    params![worker.0, next_seq, at, content],
                )
                .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn session_offset(&self, worker: &WorkerId, source_path: &str) -> Result<u64, Error> {
        let value: Option<i64> = self
            .lock()?
            .query_row(
                "SELECT byte_offset FROM sessions WHERE worker = ?1 AND source_path = ?2",
                params![worker.0, source_path],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)?;
        value.map_or(Ok(0), unsigned)
    }

    fn list_sessions(&self) -> Result<Vec<SessionRecord>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare(
                "SELECT worker, issue, role, source_path, byte_offset, updated_at
                 FROM sessions ORDER BY updated_at ASC, worker ASC",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(storage)?;
        let mut out = Vec::new();
        for row in rows {
            let (worker, issue, role, source_path, byte_offset, updated_at) =
                row.map_err(storage)?;
            out.push(SessionRecord {
                worker: WorkerId(worker),
                issue,
                role,
                source_path,
                byte_offset: unsigned(byte_offset)?,
                updated_at,
            });
        }
        Ok(out)
    }

    fn session_content(&self, worker: &WorkerId) -> Result<String, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare("SELECT content FROM session_chunks WHERE worker = ?1 ORDER BY seq ASC")
            .map_err(storage)?;
        let rows = stmt
            .query_map(params![worker.0], |row| row.get::<_, String>(0))
            .map_err(storage)?;
        let mut out = String::new();
        for row in rows {
            out.push_str(&row.map_err(storage)?);
        }
        Ok(out)
    }
}
