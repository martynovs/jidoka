//! The Failures of the Factory in SQLite: the rules of `jidoka_domain::failure` applied to the Failures a change concerns, with the Alerts of
//! `jidoka_domain::message` they send or hide, and one Event, in one transaction.

use std::collections::BTreeMap;

use jidoka_domain::failure::{
    Failure, FailureId, Failures as Registry, InstallationFault, Reported, Resolution, Subject,
    Thing, concerned, provisioning_alerts,
};
use jidoka_domain::message::Book;
use jidoka_factory_store::{Error, Event, FailureRow, Failures, Provisioned};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::engine::{Sqlite, signed, storage, unsigned};
use crate::messages::{COLUMNS, book_around, decode, message_of, save as save_messages};

const FAILURE_COLUMNS: &str = "id, kind, thing, name, outpost, seen_by, events, standing";

fn failure_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, FailureRow)> {
    Ok((
        row.get(0)?,
        FailureRow {
            kind: row.get(1)?,
            thing: row.get(2)?,
            name: row.get(3)?,
            outpost: row.get(4)?,
            seen_by: row.get(5)?,
            events: u64::try_from(row.get::<_, i64>(6)?).unwrap_or_default(),
            standing: row.get(7)?,
        },
    ))
}

fn decode_failures(rows: Vec<(i64, FailureRow)>) -> Result<BTreeMap<FailureId, Failure>, Error> {
    rows.into_iter()
        .map(|(id, row)| {
            Ok((
                FailureId(unsigned(id)?),
                Failure::try_from(row).map_err(Error::Storage)?,
            ))
        })
        .collect()
}

fn query_failures(
    connection: &Connection,
    condition: &str,
    arguments: impl rusqlite::Params,
) -> Result<BTreeMap<FailureId, Failure>, Error> {
    let mut statement = connection
        .prepare(&format!(
            "SELECT {FAILURE_COLUMNS} FROM failures WHERE {condition}"
        ))
        .map_err(storage)?;
    let rows = statement
        .query_map(arguments, failure_of)
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    decode_failures(rows)
}

fn next_failure(connection: &Connection) -> Result<FailureId, Error> {
    let next: i64 = connection
        .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM failures", [], |row| {
            row.get(0)
        })
        .map_err(storage)?;
    Ok(FailureId(unsigned(next)?))
}

fn save_failures(
    transaction: &Transaction<'_>,
    before: &Registry,
    after: &Registry,
) -> Result<(), Error> {
    for (id, failure) in after.all() {
        if before.all().get(id) == Some(failure) {
            continue;
        }
        let row = FailureRow::from(failure);
        transaction
            .execute(
                "INSERT INTO failures (id, kind, thing, name, outpost, seen_by, events, standing) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (id) DO UPDATE SET events = excluded.events, standing = excluded.standing",
                params![
                    signed(id.0)?,
                    row.kind,
                    row.thing,
                    row.name,
                    row.outpost,
                    row.seen_by,
                    signed(row.events)?,
                    row.standing
                ],
            )
            .map_err(storage)?;
    }
    Ok(())
}

fn event(
    transaction: &Transaction<'_>,
    at: i64,
    kind: &str,
    body: &serde_json::Value,
) -> Result<(), Error> {
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![at, kind, body.to_string()],
        )
        .map_err(storage)?;
    Ok(())
}

fn report(transaction: &Transaction<'_>, kind: &str, subject: &Subject) -> Result<Reported, Error> {
    let before = Registry::restore(
        query_failures(
            transaction,
            "kind = ?1 AND standing = 'open'",
            params![kind],
        )?,
        next_failure(transaction)?,
    );
    let mut after = before.clone();
    let reported = after.report(kind, subject);
    save_failures(transaction, &before, &after)?;
    Ok(reported)
}

fn alerts(transaction: &Transaction<'_>, id: FailureId) -> Result<Book, Error> {
    let mut statement = transaction
        .prepare(&format!(
            "SELECT {COLUMNS} FROM messages WHERE failure = ?1"
        ))
        .map_err(storage)?;
    let rows = statement
        .query_map(params![signed(id.0)?], message_of)
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    Ok(Book::restore(
        decode(rows)?,
        crate::messages::next_id(transaction)?,
    ))
}

fn resolve(
    transaction: &Transaction<'_>,
    id: FailureId,
    how: Resolution,
    at: i64,
) -> Result<(), Error> {
    let before = Registry::restore(
        query_failures(transaction, "id = ?1", params![signed(id.0)?])?,
        next_failure(transaction)?,
    );
    let mut after = before.clone();
    after.resolve(id, how).map_err(Error::Failure)?;
    save_failures(transaction, &before, &after)?;
    let book = alerts(transaction, id)?;
    let mut hidden = book.clone();
    let hiding = hidden.hide_alerts(id);
    save_messages(transaction, &book, &hidden)?;
    event(
        transaction,
        at,
        "failure_resolved",
        &serde_json::json!({"id": id.0, "how": FailureRow::from(&after.all()[&id]).standing, "hidden": hiding.iter().map(|alert| alert.0).collect::<Vec<_>>()}),
    )
}

fn refresh(
    tx: &Transaction<'_>,
    id: FailureId,
    subject: &Subject,
    repaired: bool,
    at: i64,
) -> Result<usize, Error> {
    let mut statement = tx.prepare(
        "SELECT issue, file, detail FROM provisioning_faults WHERE failure = ?1 ORDER BY agent, issue, worktree"
    ).map_err(storage)?;
    let sources = statement
        .query_map([signed(id.0)?], |row| {
            let issue: String = row.get(0)?;
            Ok(InstallationFault {
                project: issue.rsplit_once('#').map(|(p, _)| p.to_owned()),
                file: row.get(1)?,
                detail: row.get(2)?,
            })
        })
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    if jidoka_domain::provisioning::clears_failure(repaired, !sources.is_empty()) {
        resolve(tx, id, Resolution::Cleared, at)?;
        return Ok(0);
    }
    let mut statement = tx
        .prepare(
            "SELECT DISTINCT l.issue FROM ledgers l JOIN worker_hosts b ON b.worker = l.current
         WHERE b.outpost = ?1 AND b.host = ?2",
        )
        .map_err(storage)?;
    let issues = statement
        .query_map(params![subject.outpost, subject.name], |row| {
            row.get::<_, String>(0)
        })
        .map_err(storage)?;
    let mut projects = Vec::new();
    for issue in issues {
        if let Some((project, _)) = issue.map_err(storage)?.rsplit_once('#') {
            projects.push(project.to_owned());
        }
    }
    projects.sort_unstable();
    projects.dedup();
    let book = alerts(tx, id)?;
    let sent = provisioning_alerts(&book, id, subject, &projects, &sources);
    save_messages(tx, &book, &sent)?;
    Ok(sent.messages().len() - book.messages().len())
}

fn repair(
    tx: &Transaction<'_>,
    agent: &str,
    outpost: Option<&str>,
    host: &str,
    issue: &str,
    worktree: &str,
    at: i64,
) -> Result<(), Error> {
    let mut statement = tx.prepare(
        "DELETE FROM provisioning_faults WHERE agent = ?1 AND (?2 IS NULL OR (outpost = ?2 AND host = ?3))
         AND issue = ?4 AND worktree = ?5 RETURNING failure, outpost, host"
    ).map_err(storage)?;
    let removed = statement
        .query_map(params![agent, outpost, host, issue, worktree], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                Subject {
                    thing: Thing::Host,
                    outpost: row.get(1)?,
                    name: row.get(2)?,
                    seen_by: None,
                },
            ))
        })
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    for (id, subject) in removed {
        refresh(tx, FailureId(unsigned(id)?), &subject, true, at)?;
    }
    Ok(())
}

pub(crate) fn withdraw_agent(tx: &Transaction<'_>, agent: &str, at: i64) -> Result<(), Error> {
    repair(tx, agent, None, "", "", "", at)
}

pub(crate) fn provisioned(
    tx: &Transaction<'_>,
    outpost: &str,
    observed: &Event,
) -> Result<(), Error> {
    let report_body: Provisioned<'_> =
        serde_json::from_str(&observed.body).map_err(|why| Error::Malformed(why.to_string()))?;
    let host = report_body.host;
    let agent = report_body.agent;
    let worktree = report_body.worktree()?;
    let issue = if let Some(worker) = report_body.worker {
        let binding = tx
            .query_row(
                "SELECT l.issue FROM ledgers l JOIN worker_hosts b ON b.worker = l.current
             WHERE b.outpost = ?1 AND b.host = ?2 AND l.current = ?3",
                params![outpost, host, worker],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(storage)?;
        let Some(issue) = binding.filter(|issue| issue.contains('#')) else {
            return Ok(());
        };
        issue
    } else {
        if !report_body.matches_pin(&crate::pins::load(tx)?) {
            return Ok(());
        }
        String::new()
    };
    let Some(kind) = report_body.outcome.cause() else {
        return repair(
            tx,
            agent,
            Some(outpost),
            host,
            &issue,
            worktree,
            observed.at,
        );
    };
    let subject = Subject {
        thing: Thing::Host,
        name: host.to_owned(),
        outpost: Some(outpost.to_owned()),
        seen_by: None,
    };
    let reported = report(tx, kind, &subject)?;
    tx.execute(
        "INSERT INTO provisioning_faults (failure, outpost, host, agent, issue, worktree, worker, file, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (failure, agent, issue, worktree) DO UPDATE SET
             worker = excluded.worker, file = excluded.file, detail = excluded.detail",
        params![signed(reported.id.0)?, outpost, host, agent, issue, worktree, report_body.worker, report_body.file.is_some(), report_body.detail()],
    ).map_err(storage)?;
    let sent = refresh(tx, reported.id, &subject, false, observed.at)?;
    event(
        tx,
        observed.at,
        "failure_reported",
        &serde_json::json!({
            "id": reported.id.0, "kind": kind, "opened": reported.opened, "alerts": sent,
            "outpost": outpost, "seq": observed.seq, "worker": report_body.worker,
        }),
    )
}

impl Failures for Sqlite {
    fn provisioning_failure(&self, outpost: &str, agent: &str) -> Result<Option<FailureId>, Error> {
        let found: Option<i64> = self
            .lock()?
            .query_row(
                "SELECT MIN(failure) FROM provisioning_faults WHERE outpost = ?1 AND agent = ?2",
                params![outpost, agent],
                |row| row.get(0),
            )
            .map_err(storage)?;
        found.map(unsigned).transpose().map(|id| id.map(FailureId))
    }

    fn report_failure(
        &self,
        kind: &str,
        subject: &Subject,
        projects: &[String],
        body: &str,
        at: i64,
    ) -> Result<Reported, Error> {
        self.transact(|transaction| {
            let reported = report(transaction, kind, subject)?;
            let mut alerts = 0;
            if reported.opened {
                let book = book_around(transaction, None)?;
                let mut sent: Book = book.clone();
                for concern in concerned(subject, projects) {
                    sent.alert(concern.project.as_deref(), concern.inbox, reported.id, body);
                    alerts += 1;
                }
                save_messages(transaction, &book, &sent)?;
            }
            event(
                transaction,
                at,
                "failure_reported",
                &serde_json::json!({"id": reported.id.0, "kind": kind, "opened": reported.opened, "alerts": alerts}),
            )?;
            Ok(reported)
        })
    }

    fn resolve_failure(&self, id: FailureId, how: Resolution, at: i64) -> Result<(), Error> {
        self.transact(|transaction| resolve(transaction, id, how, at))
    }

    fn failure(&self, id: FailureId) -> Result<Option<Failure>, Error> {
        let connection = self.lock()?;
        Ok(
            query_failures(&connection, "id = ?1", params![signed(id.0)?])?
                .into_values()
                .next(),
        )
    }

    fn failures(
        &self,
        kind: Option<&str>,
        open_only: bool,
        after: FailureId,
        limit: u32,
    ) -> Result<Vec<(FailureId, Failure)>, Error> {
        let connection = self.lock()?;
        let found = query_failures(
            &connection,
            "id > ?1 AND (?2 = 0 OR standing = 'open') AND (?3 IS NULL OR kind = ?3) ORDER BY id LIMIT ?4",
            params![signed(after.0)?, open_only, kind, limit],
        )?;
        Ok(found.into_iter().collect())
    }

    fn project_failures(
        &self,
        project: &str,
        open_only: bool,
        after: FailureId,
        limit: u32,
    ) -> Result<Vec<(FailureId, Failure)>, Error> {
        let connection = self.lock()?;
        let found = query_failures(
            &connection,
            "id > ?1 AND (?2 = 0 OR standing = 'open')
             AND id IN (SELECT failure FROM messages WHERE kind = 'alert' AND project = ?3)
             ORDER BY id LIMIT ?4",
            params![signed(after.0)?, open_only, project, limit],
        )?;
        Ok(found.into_iter().collect())
    }
}
