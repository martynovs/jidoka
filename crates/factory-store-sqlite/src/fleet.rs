//! The Hosts of the Outposts and the Workers on them, in SQLite.

use jidoka_auth::ProjectId;
use jidoka_domain::pipeline::State;
use jidoka_factory_store::{
    Bound, CommandId, CourseRow, Error, Fleet, HostPlacement, HostRow, HostVitals, Issue, Key,
    MergeWorkerBinding, OutpostPlacement, PressureThresholds, Stored, WorkerId, is_pressured,
};
use rusqlite::{OptionalExtension, Params, Statement, Transaction, params};

use crate::directory::{directory_of, load};
use crate::engine::{Sqlite, adopt_issue_in, signed, storage, supersede_in, unsigned};

fn bind_worker(
    tx: &Transaction<'_>,
    worker: &WorkerId,
    outpost: &str,
    host: Option<&str>,
) -> Result<bool, Error> {
    let changed = tx
        .execute(
            "INSERT INTO worker_hosts (worker, outpost, host)
             SELECT ?1, ?2, ?3
             WHERE (?3 IS NULL AND NOT EXISTS (SELECT 1 FROM hosts WHERE outpost = ?2))
                OR EXISTS (SELECT 1 FROM hosts WHERE outpost = ?2 AND name = ?3)
             ON CONFLICT (worker) DO UPDATE SET outpost = excluded.outpost, host = excluded.host",
            params![worker.0, outpost, host],
        )
        .map_err(storage)?;
    Ok(changed != 0)
}

pub(crate) fn bind_merge_worker(
    tx: &Transaction<'_>,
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
    tx: &Transaction<'_>,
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
    tx: &Transaction<'_>,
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
        .query_row(
            "SELECT h.faulty_since, h.avail_ram_mb, h.free_disk_mb, h.cpu_load_pct
             FROM hosts h WHERE h.outpost = ?1 AND h.name = ?2 AND h.slots > (
                SELECT COUNT(*) FROM worker_hosts b
                LEFT JOIN worker_heard heard ON heard.worker = b.worker
                WHERE b.outpost = h.outpost AND b.host = h.name AND b.worker <> ?4
                  AND heard.waiting_until IS NOT ?3
                  AND EXISTS (SELECT 1 FROM ledgers WHERE current = b.worker)
             )",
            params![outpost, host, i64::MAX, worker.0],
            |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<u32>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    let Some((faulty_since, ram, disk, cpu_load_pct)) = eligible else {
        return Ok(false);
    };
    let vitals = HostVitals {
        avail_ram_mb: ram.map(unsigned).transpose()?,
        free_disk_mb: disk.map(unsigned).transpose()?,
        cpu_load_pct,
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
    tx: &Transaction<'_>,
    worker: &WorkerId,
    agent: &str,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO worker_placements (worker, agent) VALUES (?1, ?2)
         ON CONFLICT (worker) DO UPDATE SET agent = excluded.agent",
        params![worker.0, agent],
    )
    .map_err(storage)?;
    Ok(())
}

/// Place the Worker on an eligible Host; false if the Outpost has not advertised any Hosts.
pub(crate) fn place_next_worker(
    tx: &Transaction<'_>,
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
    let mut statement = tx
        .prepare("SELECT name FROM hosts WHERE outpost = ?1 ORDER BY name")
        .map_err(storage)?;
    let names = statement
        .query_map([outpost], |row| row.get::<_, String>(0))
        .map_err(storage)?;
    let mut has_hosts = false;
    for name in names {
        has_hosts = true;
        let host = name.map_err(storage)?;
        if bind_if_eligible(tx, worker, outpost, &host, agent, fast_after, at)? {
            return Ok(true);
        }
    }
    if has_hosts || crate::pins::managed(tx, outpost)? {
        Err(Error::NoHost)
    } else {
        Ok(false)
    }
}

fn stored_commands(
    statement: &mut Statement<'_>,
    params: impl Params,
) -> Result<Vec<Stored>, Error> {
    statement
        .query_map(params, |row| {
            let id: i64 = row.get(0)?;
            Ok((id, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .map_err(storage)?
        .map(|row| {
            let (id, issue, role, worker): (i64, String, String, String) = row.map_err(storage)?;
            Ok(Stored {
                id: CommandId(unsigned(id)?),
                key: Key { issue, role },
                worker: WorkerId(worker),
            })
        })
        .collect()
}

pub(crate) fn save_hosts(
    transaction: &rusqlite::Connection,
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
        encoded.push((name, *slots, ram, disk, cpu));
    }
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
        kept.push(*name);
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
                "DELETE FROM worker_hosts WHERE outpost = ?1 AND host = ?2
                 AND NOT EXISTS (
                   SELECT 1 FROM commands c WHERE c.worker = worker_hosts.worker AND c.status = 'claimed'
                 )",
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
}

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
                        "DELETE FROM worker_hosts WHERE outpost = ?1 AND host = ?2
                         AND NOT EXISTS (
                           SELECT 1 FROM commands c WHERE c.worker = worker_hosts.worker AND c.status = 'claimed'
                         )",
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
        self.transact(|tx| save_hosts(tx, outpost, hosts))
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
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM ledgers l
                     LEFT JOIN worker_heard heard ON heard.worker = l.current
                     WHERE l.issue = ?1 AND l.role = ?2 AND l.current = ?3
                       AND heard.waiting_until IS NOT ?4)",
                    params![key.issue, key.role, current.0, i64::MAX],
                    |row| row.get(0),
                )
                .map_err(storage)?;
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
            let current_host: Option<Option<String>> = tx
                .query_row(
                    "SELECT b.host FROM ledgers l
                     LEFT JOIN worker_hosts b ON b.worker = l.current AND b.outpost = ?1
                     WHERE l.issue = ?2 AND l.role = ?3 AND l.current = ?4",
                    params![outpost, key.issue, key.role, current.0],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage)?;
            let Some(host) = current_host else {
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
                && let Some(host) = host
                && bind_available_worker(
                    tx,
                    worker,
                    HostPlacement {
                        outpost,
                        host: &host,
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
                "SELECT c.id, c.issue, c.role, c.worker
                 FROM command_routes c
                 WHERE c.id > ?1 AND COALESCE(c.routed, ?2) = ?2
                   AND (c.status <> 'offered' OR c.agent IS NULL OR (c.agent = '') = EXISTS (
                       SELECT 1 FROM advertised_agents WHERE outpost = ?2 AND agent = ''))
                 ORDER BY c.id LIMIT ?3",
            )
            .map_err(storage)?;
        stored_commands(&mut statement, params![after, outpost, limit])
    }

    fn pending_project_commands(
        &self,
        outpost: Option<&str>,
        after: u64,
        through: u64,
        limit: u32,
    ) -> Result<Vec<Stored>, Error> {
        let through = i64::try_from(through).unwrap_or(i64::MAX);
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT c.id, c.issue, c.role, c.worker
                 FROM command_routes AS c
                 JOIN ledgers AS l ON l.issue = c.issue AND l.role = c.role AND l.current = c.worker
                 WHERE c.id > ?1 AND c.id <= ?2 AND c.status = 'offered' AND instr(c.issue, '#') > 0
                   AND CASE WHEN ?4 IS NULL THEN c.host IS NULL OR (c.routed IS NULL AND NOT EXISTS (
                           SELECT 1 FROM available_agents a
                           WHERE a.outpost = c.outpost AND a.host = c.host AND a.agent = c.agent))
                       ELSE c.routed IS NULL AND (c.agent IS NULL OR (c.agent = '') = EXISTS (
                           SELECT 1 FROM advertised_agents WHERE outpost = ?4 AND agent = '')) END
                 ORDER BY c.id LIMIT ?3",
            )
            .map_err(storage)?;
        stored_commands(
            &mut statement,
            params![signed(after)?, through, limit, outpost],
        )
    }

    fn routed_to(&self, command: CommandId) -> Result<Option<String>, Error> {
        let id = signed(command.0)?;
        self.lock()?
            .query_row(
                "SELECT routed FROM command_routes WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(storage)
    }
}
