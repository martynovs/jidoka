//! The Failures of the Factory in SQLite: the rules of `jidoka_domain::failure` applied to the Failures a change concerns, with the Alerts of
//! `jidoka_domain::message` they send or hide, and one Event, in one transaction.

use std::collections::BTreeMap;

use jidoka_domain::failure::{
    Failure, FailureId, Failures as Registry, Reported, Resolution, Subject, concerned,
};
use jidoka_domain::message::Book;
use jidoka_factory_store::{Error, FailureRow, Failures};
use rusqlite::{Connection, Transaction, params};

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

impl Failures for Sqlite {
    fn report_failure(
        &self,
        kind: &str,
        subject: &Subject,
        projects: &[String],
        body: &str,
        at: i64,
    ) -> Result<Reported, Error> {
        self.transact(|transaction| {
            let before = Registry::restore(
                query_failures(transaction, "kind = ?1 AND standing = 'open'", params![kind])?,
                next_failure(transaction)?,
            );
            let mut after = before.clone();
            let reported = after.report(kind, subject);
            save_failures(transaction, &before, &after)?;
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
        self.transact(|transaction| {
            let before = Registry::restore(
                query_failures(transaction, "id = ?1", params![signed(id.0)?])?,
                next_failure(transaction)?,
            );
            let mut after = before.clone();
            after.resolve(id, how).map_err(Error::Failure)?;
            save_failures(transaction, &before, &after)?;
            let mut statement = transaction
                .prepare(&format!("SELECT {COLUMNS} FROM messages WHERE failure = ?1"))
                .map_err(storage)?;
            let rows = statement
                .query_map(params![signed(id.0)?], message_of)
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            let book = Book::restore(decode(rows)?, crate::messages::next_id(transaction)?);
            let mut hidden = book.clone();
            let hiding = hidden.hide_alerts(id);
            save_messages(transaction, &book, &hidden)?;
            event(
                transaction,
                at,
                "failure_resolved",
                &serde_json::json!({"id": id.0, "how": FailureRow::from(&after.all()[&id]).standing, "hidden": hiding.iter().map(|alert| alert.0).collect::<Vec<_>>()}),
            )?;
            Ok(())
        })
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
