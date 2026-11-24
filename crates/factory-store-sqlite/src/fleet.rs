//! The Hosts of the Outposts and the Workers on them, in SQLite.

use jidoka_factory_store::{Bound, Error, Fleet, HostRow, WorkerId};
use rusqlite::params;

use crate::engine::{Sqlite, storage};

impl Fleet for Sqlite {
    fn set_hosts(&self, outpost: &str, hosts: &[(String, u32)]) -> Result<(), Error> {
        self.transact(|transaction| {
            let mut kept = Vec::new();
            for (name, slots) in hosts {
                transaction
                    .execute(
                        "INSERT INTO hosts (outpost, name, slots) VALUES (?1, ?2, ?3)
                         ON CONFLICT (outpost, name) DO UPDATE SET slots = excluded.slots",
                        params![outpost, name, slots],
                    )
                    .map_err(storage)?;
                kept.push(name.clone());
            }
            let mut statement = transaction
                .prepare("SELECT name FROM hosts WHERE outpost = ?1")
                .map_err(storage)?;
            let known: Vec<String> = statement
                .query_map(params![outpost], |row| row.get(0))
                .map_err(storage)?
                .collect::<Result<_, _>>()
                .map_err(storage)?;
            drop(statement);
            for name in known.iter().filter(|name| !kept.contains(name)) {
                transaction
                    .execute(
                        "DELETE FROM worker_hosts WHERE outpost = ?1 AND host = ?2",
                        params![outpost, name],
                    )
                    .map_err(storage)?;
                transaction
                    .execute(
                        "DELETE FROM hosts WHERE outpost = ?1 AND name = ?2",
                        params![outpost, name],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn hosts(&self) -> Result<Vec<HostRow>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT outpost, name, slots, faulty_since FROM hosts ORDER BY outpost, name")
            .map_err(storage)?;
        statement
            .query_map([], |row| {
                Ok(HostRow {
                    outpost: row.get(0)?,
                    name: row.get(1)?,
                    slots: row.get(2)?,
                    faulty_since: row.get(3)?,
                })
            })
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)
    }

    fn set_fault(&self, outpost: &str, host: &str, since: Option<i64>) -> Result<bool, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE hosts SET faulty_since = CASE WHEN ?3 IS NULL THEN NULL ELSE MIN(COALESCE(faulty_since, ?3), ?3) END
                 WHERE outpost = ?1 AND name = ?2",
                params![outpost, host, since],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn bind(&self, worker: &WorkerId, outpost: &str, host: &str) -> Result<(), Error> {
        self.transact(|transaction| {
            let there: i64 = transaction
                .query_row(
                    "SELECT COUNT(*) FROM hosts WHERE outpost = ?1 AND name = ?2",
                    params![outpost, host],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            if there == 0 {
                return Err(Error::Storage(format!("{outpost} has no Host {host}")));
            }
            transaction
                .execute(
                    "INSERT INTO worker_hosts (worker, outpost, host) VALUES (?1, ?2, ?3)
                     ON CONFLICT (worker) DO UPDATE SET outpost = excluded.outpost, host = excluded.host",
                    params![worker.0, outpost, host],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn bound(&self) -> Result<Vec<Bound>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT worker, outpost, host FROM worker_hosts ORDER BY worker")
            .map_err(storage)?;
        statement
            .query_map([], |row| {
                Ok(Bound {
                    worker: WorkerId(row.get(0)?),
                    outpost: row.get(1)?,
                    host: row.get(2)?,
                })
            })
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)
    }
}
