//! The Hosts of the Outposts and the Workers on them, in Postgres.

use jidoka_factory_store::{
    Bound, CommandId, Error, Fleet, HostRow, HostVitals, Key, Stored, WorkerId,
};

use crate::engine::{Postgres, signed, storage, unsigned};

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
                "SELECT outpost, name, slots, faulty_since, avail_ram_mb, free_disk_mb, cpu_load_pct
                 FROM hosts ORDER BY outpost, name",
                &[],
            )
            .map_err(storage)?
            .iter()
            .map(|row| {
                let slots: i32 = row.get(2);
                let ram: Option<i64> = row.get(4);
                let disk: Option<i64> = row.get(5);
                let cpu: Option<i32> = row.get(6);
                let vitals = if ram.is_some() || disk.is_some() || cpu.is_some() {
                    Some(HostVitals {
                        avail_ram_mb: ram.map(unsigned).transpose()?,
                        free_disk_mb: disk.map(unsigned).transpose()?,
                        cpu_load_pct: cpu
                            .map(|v| {
                                u32::try_from(v).map_err(|e| Error::Storage(e.to_string()))
                            })
                            .transpose()?,
                    })
                } else {
                    None
                };
                Ok(HostRow {
                    outpost: row.get(0),
                    name: row.get(1),
                    slots: u32::try_from(slots)
                        .map_err(|error| Error::Storage(error.to_string()))?,
                    faulty_since: row.get(3),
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
            encoded.push((name.clone(), slots_of(*slots)?, ram, disk, cpu));
        }
        self.transact(|transaction| {
            for (name, slots, ram, disk, cpu) in &encoded {
                transaction
                    .execute(
                        "INSERT INTO hosts (outpost, name, slots, avail_ram_mb, free_disk_mb, cpu_load_pct)
                         VALUES ($1, $2, $3, $4, $5, $6)
                         ON CONFLICT (outpost, name) DO UPDATE SET
                           slots = excluded.slots,
                           avail_ram_mb = excluded.avail_ram_mb,
                           free_disk_mb = excluded.free_disk_mb,
                           cpu_load_pct = excluded.cpu_load_pct",
                        &[&outpost, name, slots, ram, disk, cpu],
                    )
                    .map_err(storage)?;
            }
            let kept: Vec<&String> = encoded.iter().map(|(name, ..)| name).collect();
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

    fn commands_for(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Stored>, Error> {
        let after = signed(after)?;
        let limit = i64::from(limit);
        let mut client = self.lock()?;
        client
            .query(
                "SELECT commands.id, commands.issue, commands.role, commands.worker
                 FROM commands LEFT JOIN worker_hosts ON worker_hosts.worker = commands.worker
                 WHERE commands.id > $1 AND (worker_hosts.outpost IS NULL OR worker_hosts.outpost = $2)
                 ORDER BY commands.id LIMIT $3",
                &[&after, &outpost, &limit],
            )
            .map_err(storage)?
            .iter()
            .map(|row| {
                let id: i64 = row.get(0);
                Ok(Stored {
                    id: CommandId(unsigned(id)?),
                    key: Key {
                        issue: row.get(1),
                        role: row.get(2),
                    },
                    worker: WorkerId(row.get(3)),
                })
            })
            .collect()
    }

    fn routed_to(&self, command: CommandId) -> Result<Option<String>, Error> {
        let id = signed(command.0)?;
        let mut client = self.lock()?;
        Ok(client
            .query_opt(
                "SELECT worker_hosts.outpost FROM commands JOIN worker_hosts ON worker_hosts.worker = commands.worker
                 WHERE commands.id = $1",
                &[&id],
            )
            .map_err(storage)?
            .map(|row| row.get(0)))
    }
}
