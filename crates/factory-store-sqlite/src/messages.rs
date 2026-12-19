//! The Messages of the Factory in SQLite: a change is the rules of `jidoka_domain::message` applied to the Messages it concerns, and what
//! changed is written with one Event in the same transaction.

use std::collections::BTreeMap;

use jidoka_domain::message::{Book, Refusal};
use jidoka_factory_store::{
    Advance, Decision, Error, Inbox, Message, MessageId, Messages, Replied, Replier, Row, Sender,
};
use rusqlite::{Connection, Transaction, params};

use crate::engine::{Sqlite, signed, storage, unsigned};

pub(crate) const COLUMNS: &str = "id, kind, project, inbox, inbox_issue, inbox_role, sender, sender_issue, sender_role, refers, failure, hidden, body, open, replier, reply";

pub(crate) fn message_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, Row)> {
    Ok((
        row.get(0)?,
        Row {
            kind: row.get(1)?,
            project: row.get(2)?,
            inbox: row.get(3)?,
            inbox_issue: row.get(4)?,
            inbox_role: row.get(5)?,
            from: row.get(6)?,
            from_issue: row.get(7)?,
            from_role: row.get(8)?,
            refers: row
                .get::<_, Option<i64>>(9)?
                .map(|refers| u64::try_from(refers).unwrap_or_default()),
            failure: row
                .get::<_, Option<i64>>(10)?
                .map(|failure| u64::try_from(failure).unwrap_or_default()),
            hidden: row.get(11)?,
            body: row.get(12)?,
            open: row.get(13)?,
            by: row.get(14)?,
            reply: row.get(15)?,
        },
    ))
}

pub(crate) fn decode(rows: Vec<(i64, Row)>) -> Result<BTreeMap<MessageId, Message>, Error> {
    rows.into_iter()
        .map(|(id, row)| {
            Ok((
                MessageId(unsigned(id)?),
                Message::try_from(row).map_err(Error::Storage)?,
            ))
        })
        .collect()
}

pub(crate) fn next_id(connection: &Connection) -> Result<MessageId, Error> {
    let next: i64 = connection
        .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM messages", [], |row| {
            row.get(0)
        })
        .map_err(storage)?;
    Ok(MessageId(unsigned(next)?))
}

/// The Messages the rules look at when they act on `id`: it, what it refers to, and what refers to either.
pub(crate) fn book_around(connection: &Connection, id: Option<MessageId>) -> Result<Book, Error> {
    let next = next_id(connection)?;
    let Some(id) = id else {
        return Ok(Book::restore(BTreeMap::new(), next));
    };
    let mut statement = connection
        .prepare(&format!(
            "SELECT {COLUMNS} FROM messages
             WHERE id = ?1 OR refers = ?1
                OR id = (SELECT refers FROM messages WHERE id = ?1)
                OR refers = (SELECT refers FROM messages WHERE id = ?1)"
        ))
        .map_err(storage)?;
    let rows = statement
        .query_map(params![signed(id.0)?], message_of)
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    Ok(Book::restore(decode(rows)?, next))
}

pub(crate) fn save(
    transaction: &Transaction<'_>,
    before: &Book,
    after: &Book,
) -> Result<(), Error> {
    for (id, message) in after.messages() {
        if before.messages().get(id) == Some(message) {
            continue;
        }
        let row = Row::from(message);
        transaction
            .execute(
                &format!(
                    "INSERT INTO messages ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                     ON CONFLICT (id) DO UPDATE SET open = excluded.open, replier = excluded.replier, reply = excluded.reply, hidden = excluded.hidden"
                ),
                params![
                    signed(id.0)?,
                    row.kind,
                    row.project,
                    row.inbox,
                    row.inbox_issue,
                    row.inbox_role,
                    row.from,
                    row.from_issue,
                    row.from_role,
                    row.refers.map(signed).transpose()?,
                    row.failure.map(signed).transpose()?,
                    row.hidden,
                    row.body,
                    row.open,
                    row.by,
                    row.reply,
                ],
            )
            .map_err(storage)?;
    }
    Ok(())
}

impl Sqlite {
    /// Apply `work` to the Messages around `id`, and write what it changed with an Event, which `event` describes from what it returned.
    fn edit<R>(
        &self,
        id: Option<MessageId>,
        at: i64,
        kind: &str,
        work: impl FnOnce(&mut Book) -> Result<R, Refusal>,
        event: impl FnOnce(&R) -> serde_json::Value,
    ) -> Result<R, Error> {
        self.transact(|transaction| {
            let before = book_around(transaction, id)?;
            let mut after = before.clone();
            let done = work(&mut after).map_err(Error::Message)?;
            save(transaction, &before, &after)?;
            transaction
                .execute(
                    "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
                    params![at, kind, event(&done).to_string()],
                )
                .map_err(storage)?;
            Ok(done)
        })
    }
}

/// A Decision request from the Factory about a Step, in the caller's transaction.
pub(crate) fn send_decision(
    transaction: &Transaction<'_>,
    issue: &str,
    decision: &Decision,
    at: i64,
) -> Result<(), Error> {
    let before = book_around(transaction, None)?;
    let mut after = before.clone();
    let id = after.request(
        &decision.project,
        Sender::Step {
            issue: issue.to_owned(),
            step: decision.step.clone(),
        },
        &decision.body,
    );
    save(transaction, &before, &after)?;
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![
                at,
                "message_sent",
                serde_json::json!({"id": id.0, "kind": "request", "project": decision.project, "step": decision.step}).to_string()
            ],
        )
        .map_err(storage)?;
    Ok(())
}

impl Messages for Sqlite {
    fn send_request(
        &self,
        project: &str,
        from: Sender,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.edit(
            None,
            at,
            "message_sent",
            |book| Ok(book.request(project, from, body)),
            |id| serde_json::json!({"id": id.0, "kind": "request", "project": project}),
        )
    }

    fn send_handoff(&self, project: &str, body: &str, at: i64) -> Result<MessageId, Error> {
        self.edit(
            None,
            at,
            "message_sent",
            |book| Ok(book.hand_off(project, body)),
            |id| serde_json::json!({"id": id.0, "kind": "handoff", "project": project}),
        )
    }

    fn send_notice(&self, project: &str, body: &str, at: i64) -> Result<MessageId, Error> {
        self.edit(
            None,
            at,
            "message_sent",
            |book| Ok(book.notice(project, body)),
            |id| serde_json::json!({"id": id.0, "kind": "notice", "project": project}),
        )
    }

    fn send_input(
        &self,
        project: &str,
        inbox: Inbox,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.edit(
            None,
            at,
            "message_sent",
            |book| Ok(book.input(project, inbox, body)),
            |id| serde_json::json!({"id": id.0, "kind": "input", "project": project}),
        )
    }

    fn escalate(&self, id: MessageId, body: &str, at: i64) -> Result<MessageId, Error> {
        self.edit(
            Some(id),
            at,
            "message_sent",
            |book| book.escalate(id, body),
            |escalation| serde_json::json!({"id": escalation.0, "kind": "escalation", "refers": id.0}),
        )
    }

    fn reply(
        &self,
        id: MessageId,
        by: Replier,
        user: Option<jidoka_auth::UserId>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error> {
        self.edit(
            Some(id),
            at,
            "message_replied",
            |book| book.reply(id, by, body),
            |replied| {
                serde_json::json!({
                    "id": id.0,
                    "user": user.map(|user| user.0),
                    "closed": replied.closed.iter().map(|closed| closed.0).collect::<Vec<_>>(),
                    "delivered": replied.delivered.map(|delivered| delivered.0),
                })
            },
        )
    }

    fn decide(
        &self,
        id: MessageId,
        change: &Advance,
        by: Replier,
        user: Option<jidoka_auth::UserId>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error> {
        self.transact(|transaction| {
            let before = book_around(transaction, Some(id))?;
            let mut after = before.clone();
            let replied = after.reply(id, by, body).map_err(Error::Message)?;
            save(transaction, &before, &after)?;
            transaction
                .execute(
                    "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
                    params![
                        at,
                        "message_replied",
                        serde_json::json!({
                            "id": id.0,
                            "user": user.map(|user| user.0),
                            "closed": replied.closed.iter().map(|closed| closed.0).collect::<Vec<_>>(),
                            "delivered": replied.delivered.map(|delivered| delivered.0),
                            "decided": change.issue,
                        })
                        .to_string()
                    ],
                )
                .map_err(storage)?;
            crate::engine::write_course(transaction, change, at)?;
            Ok(replied)
        })
    }

    fn message(&self, id: MessageId) -> Result<Option<Message>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(&format!("SELECT {COLUMNS} FROM messages WHERE id = ?1"))
            .map_err(storage)?;
        let rows = statement
            .query_map(params![signed(id.0)?], message_of)
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        Ok(decode(rows)?.into_values().next())
    }

    fn inbox(
        &self,
        project: Option<&str>,
        inbox: &Inbox,
        awaiting_only: bool,
        after: MessageId,
        limit: u32,
    ) -> Result<Vec<(MessageId, Message)>, Error> {
        let (name, issue, role) = match inbox {
            Inbox::Coordinator => ("coordinator", None, None),
            Inbox::Human => ("human", None, None),
            Inbox::Outpost(name) => ("outpost", Some(name.as_str()), None),
            Inbox::Agent { issue, role } => ("agent", Some(issue.as_str()), Some(role.as_str())),
        };
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(&format!(
                "SELECT {COLUMNS} FROM messages
                 WHERE project IS ?1 AND inbox = ?2 AND inbox_issue IS ?3 AND inbox_role IS ?4
                   AND id > ?5 AND (?6 = 0 OR open = 1) AND hidden = 0
                 ORDER BY id LIMIT ?7"
            ))
            .map_err(storage)?;
        let rows = statement
            .query_map(
                params![
                    project,
                    name,
                    issue,
                    role,
                    signed(after.0)?,
                    awaiting_only,
                    limit
                ],
                message_of,
            )
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        Ok(decode(rows)?.into_iter().collect())
    }
}
