//! The Hosts of the Outposts and the Workers on them, in Postgres.

use jidoka_auth::ProjectId;
use jidoka_domain::pipeline::State;
use jidoka_factory_store::{
    Bound, CommandId, CourseRow, Error, Fleet, HostPlacement, HostRow, HostVitals, Issue, Key,
    MergeWorkerBinding, OutpostPlacement, PressureThresholds, Stored, WorkerId, is_pressured,
};
use postgres::{Row, Transaction};

use crate::directory::{directory_of, load};
use crate::engine::{Postgres, adopt_issue_in, signed, storage, supersede_in, unsigned};

fn bind_worker(
    tx: &mut Transaction<'_>,
    worker: &WorkerId,
    outpost: &str,
    host: Option<&str>,
) -> Result<bool, Error> {
    let changed = tx
        .execute(
            "INSERT INTO worker_hosts (worker, outpost, host)
             SELECT $1, $2, $3::TEXT
             WHERE ($3 IS NULL AND NOT EXISTS (SELECT 1 FROM hosts WHERE outpost = $2))
                OR EXISTS (SELECT 1 FROM hosts WHERE outpost = $2 AND name = $3)
             ON CONFLICT (worker) DO UPDATE SET outpost = excluded.outpost, host = excluded.host",
            &[&worker.0, &outpost, &host],
        )
        .map_err(storage)?;
    Ok(changed != 0)
}

pub(crate) fn bind_merge_worker(
    tx: &mut Transaction<'_>,
    binding: &MergeWorkerBinding,
    at: i64,
) -> Result<bool, Error> {
    match binding.host.as_deref() {
        Some(host) => bind_available_worker(
            tx,
            &binding.worker,
            HostPlacement {
                outpost: &binding.outpost,
                host,
                fast_after: binding.fast_after,
                kind: binding.kind,
            },
            at,
        ),
        None if crate::pins::managed(tx, &binding.outpost)? => Ok(false),
        None => bind_worker(tx, &binding.worker, &binding.outpost, None),
    }
}

fn bind_available_worker(
    tx: &mut Transaction<'_>,
    worker: &WorkerId,
    placement: HostPlacement<'_>,
    at: i64,
) -> Result<bool, Error> {
    let HostPlacement {
        outpost,
        host,
        kind,
        fast_after,
    } = placement;
    bind_if_eligible(tx, worker, outpost, host, kind.name(), fast_after, at)
}

fn bind_if_eligible(
    tx: &mut Transaction<'_>,
    worker: &WorkerId,
    outpost: &str,
    host: &str,
    agent: &str,
    fast_after: i64,
    at: i64,
) -> Result<bool, Error> {
    if !crate::pins::eligible(tx, outpost, host, agent)? {
        return Ok(false);
    }
    let eligible = tx
        .query_opt(
            "SELECT h.faulty_since, h.avail_ram_mb, h.free_disk_mb, h.cpu_load_pct
             FROM hosts h WHERE h.outpost = $1 AND h.name = $2 AND h.slots > (
                SELECT COUNT(*) FROM worker_hosts b
                LEFT JOIN worker_heard heard ON heard.worker = b.worker
                WHERE b.outpost = h.outpost AND b.host = h.name AND b.worker <> $4
                  AND heard.waiting_until IS DISTINCT FROM $3
                  AND EXISTS (SELECT 1 FROM ledgers WHERE current = b.worker)
             ) FOR NO KEY UPDATE OF h",
            &[&outpost, &host, &i64::MAX, &worker.0],
        )
        .map_err(storage)?;
    let Some(row) = eligible else {
        return Ok(false);
    };
    let faulty_since: Option<i64> = row.get(0);
    let vitals = HostVitals {
        avail_ram_mb: row.get::<_, Option<i64>>(1).map(unsigned).transpose()?,
        free_disk_mb: row.get::<_, Option<i64>>(2).map(unsigned).transpose()?,
        cpu_load_pct: row
            .get::<_, Option<i32>>(3)
            .map(u32::try_from)
            .transpose()
            .map_err(|why| Error::Storage(why.to_string()))?,
    };
    if faulty_since.is_some_and(|since| at.saturating_sub(since).max(0) > fast_after)
        || is_pressured(&vitals, &PressureThresholds::default())
    {
        return Ok(false);
    }
    if !bind_worker(tx, worker, outpost, Some(host))? {
        return Ok(false);
    }
    record_agent(tx, worker, agent)?;
    Ok(true)
}

// A binding may precede the Command and can be released without withdrawing the Agent selection.
pub(crate) fn record_agent(
    tx: &mut Transaction<'_>,
    worker: &WorkerId,
    agent: &str,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO worker_placements (worker, agent) VALUES ($1, $2)
         ON CONFLICT (worker) DO UPDATE SET agent = excluded.agent",
        &[&worker.0, &agent],
    )
    .map_err(storage)?;
    Ok(())
}

/// Place the Worker on an eligible Host; false if the Outpost has not advertised any Hosts.
pub(crate) fn place_next_worker(
    tx: &mut Transaction<'_>,
    worker: &WorkerId,
    outpost: &str,
    agent: &str,
    required: Option<&str>,
    fast_after: i64,
    at: i64,
) -> Result<bool, Error> {
    if let Some(host) = required {
        return if bind_if_eligible(tx, worker, outpost, host, agent, fast_after, at)? {
            Ok(true)
        } else {
            Err(Error::NoHost)
        };
    }
    let names = tx
        .query(
            "SELECT name FROM hosts WHERE outpost = $1 ORDER BY name COLLATE \"C\"",
            &[&outpost],
        )
        .map_err(storage)?;
    for name in &names {
        if bind_if_eligible(tx, worker, outpost, name.get(0), agent, fast_after, at)? {
            return Ok(true);
        }
    }
    if names.is_empty() && !crate::pins::managed(tx, outpost)? {
        Ok(false)
    } else {
        Err(Error::NoHost)
    }
}

fn slots_of(slots: u32) -> Result<i32, Error> {
    i32::try_from(slots).map_err(|error| Error::Storage(error.to_string()))
}

fn stored_command(row: &Row) -> Result<Stored, Error> {
    Ok(Stored {
        id: CommandId(unsigned(row.get(0))?),
        key: Key {
            issue: row.get(1),
            role: row.get(2),
        },
        worker: WorkerId(row.get(3)),
    })
}

pub(crate) fn save_hosts(
    transaction: &mut impl postgres::GenericClient,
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
        encoded.push((name, slots_of(*slots)?, ram, disk, cpu));
    }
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
    let kept: Vec<&String> = encoded.iter().map(|(name, ..)| *name).collect();
    let known: Vec<String> = transaction
        .query("SELECT name FROM hosts WHERE outpost = $1", &[&outpost])
        .map_err(storage)?
        .iter()
        .map(|row| row.get(0))
        .collect();
    for name in known.iter().filter(|name| !kept.contains(name)) {
        transaction
            .execute(
                "DELETE FROM worker_hosts WHERE outpost = $1 AND host = $2
                 AND NOT EXISTS (
                   SELECT 1 FROM commands c WHERE c.worker = worker_hosts.worker AND c.status = 'claimed'
                 )",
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
                        "DELETE FROM worker_hosts WHERE outpost = $1 AND host = $2
                         AND NOT EXISTS (
                           SELECT 1 FROM commands c WHERE c.worker = worker_hosts.worker AND c.status = 'claimed'
                         )",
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
        self.transact(|tx| save_hosts(tx, outpost, hosts))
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
        self.transact(|tx| {
            if bind_worker(tx, worker, outpost, Some(host))? {
                Ok(())
            } else {
                Err(Error::Storage(format!("{outpost} has no Host {host}")))
            }
        })
    }

    fn adopt_placed_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: &WorkerId,
        placement: HostPlacement<'_>,
        at: i64,
    ) -> Result<Option<CommandId>, Error> {
        self.transact(|tx| {
            let command = adopt_issue_in(tx, issue, role, worker, at)?;
            if command.is_some() && !bind_available_worker(tx, worker, placement, at)? {
                return Err(Error::NoHost);
            }
            Ok(command)
        })
    }

    fn replace_on_host(
        &self,
        key: &Key,
        current: &WorkerId,
        worker: &WorkerId,
        placement: HostPlacement<'_>,
        at: i64,
    ) -> Result<bool, Error> {
        self.transact(|tx| {
            let still_current: bool = tx
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM ledgers l
                     LEFT JOIN worker_heard heard ON heard.worker = l.current
                     WHERE l.issue = $1 AND l.role = $2 AND l.current = $3
                       AND heard.waiting_until IS DISTINCT FROM $4)",
                    &[&key.issue, &key.role, &current.0, &i64::MAX],
                )
                .map_err(storage)?
                .get(0);
            if !still_current {
                return Ok(false);
            }
            if !bind_available_worker(tx, worker, placement, at)? {
                return Err(Error::NoHost);
            }
            supersede_in(tx, key, worker, at)?;
            Ok(true)
        })
    }

    fn refresh_worker(
        &self,
        key: &Key,
        current: &WorkerId,
        worker: &WorkerId,
        course: &CourseRow,
        placement: OutpostPlacement<'_>,
        at: i64,
    ) -> Result<bool, Error> {
        let State::At(step) = &course.state else {
            return Ok(false);
        };
        let OutpostPlacement {
            outpost,
            host: required,
            kind,
            fast_after,
        } = placement;
        self.transact(|tx| {
            if !crate::findings::course_at(
                tx,
                &key.issue,
                &course.pipeline,
                &step.0,
                course.visits.len(),
            )? {
                return Ok(false);
            }
            let current_host = tx
                .query_opt(
                    "SELECT b.host FROM ledgers l
                     LEFT JOIN worker_hosts b ON b.worker = l.current AND b.outpost = $1
                     WHERE l.issue = $2 AND l.role = $3 AND l.current = $4",
                    &[&outpost, &key.issue, &key.role, &current.0],
                )
                .map_err(storage)?;
            let Some(current_host) = current_host else {
                return Ok(false);
            };
            let directory = directory_of(load(tx)?, &[])?;
            if !key.issue.rsplit_once('#').is_some_and(|(project, _)| {
                directory.routes(outpost, &ProjectId(project.to_owned()))
            }) {
                return Err(Error::NoHost);
            }
            if !crate::pins::kinds(tx, outpost)?
                .iter()
                .any(|name| name == kind.name())
            {
                return Err(Error::NoHost);
            }
            // Release the old slot before looking for room; a failed placement rolls this back.
            supersede_in(tx, key, worker, at)?;
            if required.is_none()
                && let Some(host) = current_host.get::<_, Option<&str>>(0)
                && bind_available_worker(
                    tx,
                    worker,
                    HostPlacement {
                        outpost,
                        host,
                        kind,
                        fast_after,
                    },
                    at,
                )?
            {
                return Ok(true);
            }
            if !place_next_worker(tx, worker, outpost, kind.name(), required, fast_after, at)? {
                bind_worker(tx, worker, outpost, None)?;
            }
            Ok(true)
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
                "SELECT c.id, c.issue, c.role, c.worker
                 FROM command_routes c
                 WHERE c.id > $1 AND COALESCE(c.routed, $2) = $2
                   AND (c.status <> 'offered' OR c.agent IS NULL OR (c.agent = '') = EXISTS (
                       SELECT 1 FROM advertised_agents WHERE outpost = $2 AND agent = ''))
                 ORDER BY c.id LIMIT $3",
                &[&after, &outpost, &limit],
            )
            .map_err(storage)?
            .iter()
            .map(stored_command)
            .collect()
    }

    fn pending_project_commands(
        &self,
        outpost: Option<&str>,
        after: u64,
        through: u64,
        limit: u32,
    ) -> Result<Vec<Stored>, Error> {
        let through = i64::try_from(through).unwrap_or(i64::MAX);
        self.lock()?
            .query(
                "SELECT c.id, c.issue, c.role, c.worker
                 FROM ledgers AS l
                 JOIN command_routes AS c ON c.issue = l.issue AND c.role = l.role AND c.worker = l.current
                 WHERE c.id > $1 AND c.id <= $2 AND c.status = 'offered' AND strpos(c.issue, '#') > 0
                   AND CASE WHEN $4::text IS NULL THEN c.host IS NULL OR (c.routed IS NULL AND NOT EXISTS (
                           SELECT 1 FROM available_agents a
                           WHERE a.outpost = c.outpost AND a.host = c.host AND a.agent = c.agent))
                       ELSE c.routed IS NULL AND (c.agent IS NULL OR (c.agent = '') = EXISTS (
                           SELECT 1 FROM advertised_agents WHERE outpost = $4 AND agent = '')) END
                 ORDER BY c.id LIMIT $3",
                &[&signed(after)?, &through, &i64::from(limit), &outpost],
            )
            .map_err(storage)?
            .iter()
            .map(stored_command)
            .collect()
    }

    fn routed_to(&self, command: CommandId) -> Result<Option<String>, Error> {
        let id = signed(command.0)?;
        let mut client = self.lock()?;
        Ok(client
            .query_opt("SELECT routed FROM command_routes WHERE id = $1", &[&id])
            .map_err(storage)?
            .and_then(|row| row.get(0)))
    }
}
