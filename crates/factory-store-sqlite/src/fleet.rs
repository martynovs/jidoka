//! The Hosts of the Outposts and the Workers on them, in SQLite.

use jidoka_factory_store::{
    Bound, CommandId, Error, Fleet, HostRow, HostVitals, Key, Stored, WorkerId,
};
use rusqlite::{OptionalExtension, params};

use crate::engine::{Sqlite, signed, storage, unsigned};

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
            .prepare(
                "SELECT outpost, name, slots, faulty_since, avail_ram_mb, free_disk_mb, cpu_load_pct
                 FROM hosts ORDER BY outpost, name",
            )
            .map_err(storage)?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<i32>>(6)?,
                ))
            })
            .map_err(storage)?
            .map(|row| {
                let (outpost, name, slots, faulty_since, ram, disk, cpu) = row.map_err(storage)?;
                let vitals = if ram.is_some() || disk.is_some() || cpu.is_some() {
                    Some(HostVitals {
                        avail_ram_mb: ram.map(unsigned).transpose()?,
                        free_disk_mb: disk.map(unsigned).transpose()?,
                        cpu_load_pct: cpu
                            .map(|v| u32::try_from(v).map_err(|e| Error::Storage(e.to_string())))
                            .transpose()?,
                    })
                } else {
                    None
                };
                Ok(HostRow {
                    outpost,
                    name,
                    slots,
                    faulty_since,
                    vitals,
                })
            })
            .collect()
    }

    fn set_hosts_with_vitals(
        &self,
        outpost: &str,
        hosts: &[(String, u32, Option<HostVitals>)],
    ) -> Result<(), Error> {
        let mut encoded = Vec::with_capacity(hosts.len());
        for (name, slots, vitals) in hosts {
            let ram = vitals
                .as_ref()
                .and_then(|v| v.avail_ram_mb)
                .map(signed)
                .transpose()?;
            let disk = vitals
                .as_ref()
                .and_then(|v| v.free_disk_mb)
                .map(signed)
                .transpose()?;
            let cpu = vitals
                .as_ref()
                .and_then(|v| v.cpu_load_pct)
                .map(|v| i32::try_from(v).map_err(|e| Error::Storage(e.to_string())))
                .transpose()?;
            encoded.push((name.clone(), *slots, ram, disk, cpu));
        }
        self.transact(|transaction| {
            let mut kept = Vec::new();
            for (name, slots, ram, disk, cpu) in &encoded {
                transaction
                    .execute(
                        "INSERT INTO hosts (outpost, name, slots, avail_ram_mb, free_disk_mb, cpu_load_pct)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT (outpost, name) DO UPDATE SET
                           slots = excluded.slots,
                           avail_ram_mb = excluded.avail_ram_mb,
                           free_disk_mb = excluded.free_disk_mb,
                           cpu_load_pct = excluded.cpu_load_pct",
                        params![outpost, name, slots, ram, disk, cpu],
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

    fn commands_for(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Stored>, Error> {
        let after = signed(after)?;
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT commands.id, commands.issue, commands.role, commands.worker
                 FROM commands LEFT JOIN worker_hosts ON worker_hosts.worker = commands.worker
                 WHERE commands.id > ?1 AND (worker_hosts.outpost IS NULL OR worker_hosts.outpost = ?2)
                 ORDER BY commands.id LIMIT ?3",
            )
            .map_err(storage)?;
        statement
            .query_map(params![after, outpost, limit], |row| {
                let id: i64 = row.get(0)?;
                Ok((id, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .map_err(storage)?
            .map(|row| {
                let (id, issue, role, worker): (i64, String, String, String) =
                    row.map_err(storage)?;
                Ok(Stored {
                    id: CommandId(unsigned(id)?),
                    key: Key { issue, role },
                    worker: WorkerId(worker),
                })
            })
            .collect()
    }

    fn routed_to(&self, command: CommandId) -> Result<Option<String>, Error> {
        let id = signed(command.0)?;
        self.lock()?
            .query_row(
                "SELECT worker_hosts.outpost FROM commands JOIN worker_hosts ON worker_hosts.worker = commands.worker
                 WHERE commands.id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)
    }
}
