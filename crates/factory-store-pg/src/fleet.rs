//! The Hosts of the Outposts and the Workers on them, in Postgres.

use jidoka_factory_store::{Bound, Error, Fleet, HostRow, WorkerId};

use crate::engine::{Postgres, storage};

fn slots_of(slots: u32) -> Result<i32, Error> {
    i32::try_from(slots).map_err(|error| Error::Storage(error.to_string()))
}

impl Fleet for Postgres {
    fn set_hosts(&self, outpost: &str, hosts: &[(String, u32)]) -> Result<(), Error> {
        let mut said = Vec::new();
        for (name, slots) in hosts {
            said.push((name, slots_of(*slots)?));
        }
        self.transact(|transaction| {
            for (name, slots) in &said {
                transaction
                    .execute(
                        "INSERT INTO hosts (outpost, name, slots) VALUES ($1, $2, $3)
                         ON CONFLICT (outpost, name) DO UPDATE SET slots = excluded.slots",
                        &[&outpost, name, slots],
                    )
                    .map_err(storage)?;
            }
            let kept: Vec<&String> = said.iter().map(|(name, _)| *name).collect();
            let known: Vec<String> = transaction
                .query("SELECT name FROM hosts WHERE outpost = $1", &[&outpost])
                .map_err(storage)?
                .iter()
                .map(|row| row.get(0))
                .collect();
            for name in known.iter().filter(|name| !kept.contains(name)) {
                transaction
                    .execute(
                        "DELETE FROM worker_hosts WHERE outpost = $1 AND host = $2",
                        &[&outpost, name],
                    )
                    .map_err(storage)?;
                transaction
                    .execute(
                        "DELETE FROM hosts WHERE outpost = $1 AND name = $2",
                        &[&outpost, name],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn hosts(&self) -> Result<Vec<HostRow>, Error> {
        let mut client = self.lock()?;
        client
            .query(
                "SELECT outpost, name, slots, faulty_since FROM hosts ORDER BY outpost, name",
                &[],
            )
            .map_err(storage)?
            .iter()
            .map(|row| {
                let slots: i32 = row.get(2);
                Ok(HostRow {
                    outpost: row.get(0),
                    name: row.get(1),
                    slots: u32::try_from(slots)
                        .map_err(|error| Error::Storage(error.to_string()))?,
                    faulty_since: row.get(3),
                })
            })
            .collect()
    }

    fn set_fault(&self, outpost: &str, host: &str, since: Option<i64>) -> Result<bool, Error> {
        let changed = self
            .lock()?
            .execute(
                "UPDATE hosts SET faulty_since = CASE WHEN $3::BIGINT IS NULL THEN NULL ELSE LEAST(COALESCE(faulty_since, $3::BIGINT), $3::BIGINT) END
                 WHERE outpost = $1 AND name = $2",
                &[&outpost, &host, &since],
            )
            .map_err(storage)?;
        Ok(changed > 0)
    }

    fn bind(&self, worker: &WorkerId, outpost: &str, host: &str) -> Result<(), Error> {
        self.transact(|transaction| {
            let there = transaction
                .query_opt(
                    "SELECT 1 FROM hosts WHERE outpost = $1 AND name = $2",
                    &[&outpost, &host],
                )
                .map_err(storage)?;
            if there.is_none() {
                return Err(Error::Storage(format!("{outpost} has no Host {host}")));
            }
            transaction
                .execute(
                    "INSERT INTO worker_hosts (worker, outpost, host) VALUES ($1, $2, $3)
                     ON CONFLICT (worker) DO UPDATE SET outpost = excluded.outpost, host = excluded.host",
                    &[&worker.0, &outpost, &host],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn bound(&self) -> Result<Vec<Bound>, Error> {
        let mut client = self.lock()?;
        Ok(client
            .query(
                "SELECT worker, outpost, host FROM worker_hosts ORDER BY worker",
                &[],
            )
            .map_err(storage)?
            .iter()
            .map(|row| Bound {
                worker: WorkerId(row.get(0)),
                outpost: row.get(1),
                host: row.get(2),
            })
            .collect())
    }
}
