//! The Messages of the Factory in SQLite: a change is the rules of `jidoka_domain::message` applied to the Messages it concerns, and what
//! changed is written with one Event in the same transaction.

use std::collections::BTreeMap;

use jidoka_domain::message::{Book, Refusal};
use jidoka_factory_store::{
    Advance, Decision, Error, Inbox, Message, MessageExtras, MessageId, Messages, Replied, Replier,
    Row, Sender, State,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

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

fn decode_follow_ups(raw: Option<String>) -> Result<Vec<String>, Error> {
    raw.map_or_else(
        || Ok(Vec::new()),
        |s| serde_json::from_str::<Vec<String>>(&s).map_err(|e| Error::Storage(e.to_string())),
    )
}

fn encode_follow_ups(list: Option<&Vec<String>>) -> Option<String> {
    list.filter(|v| !v.is_empty())
        .and_then(|v| serde_json::to_string(v).ok())
}

/// The Messages the rules look at when they act on `id`: it, what it refers to, and what refers to either.
pub(crate) fn book_around(connection: &Connection, id: Option<MessageId>) -> Result<Book, Error> {
    let next = next_id(connection)?;
    let Some(id) = id else {
        return Ok(Book::restore(BTreeMap::new(), next));
    };
    let mut statement = connection
        .prepare(&format!(
            "SELECT {COLUMNS}, head, follow_ups FROM messages
             WHERE id = ?1 OR refers = ?1
                OR id = (SELECT refers FROM messages WHERE id = ?1)
                OR refers = (SELECT refers FROM messages WHERE id = ?1)"
        ))
        .map_err(storage)?;
    let rows = statement
        .query_map(params![signed(id.0)?], |row| {
            let (mid, decoded) = message_of(row)?;
            let head: Option<String> = row.get(16)?;
            let follow_ups: Option<String> = row.get(17)?;
            Ok((mid, decoded, head, follow_ups))
        })
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let mut messages = BTreeMap::new();
    let mut heads = BTreeMap::new();
    let mut follow_ups = BTreeMap::new();
    for (mid, row, head, raw_fu) in rows {
        let mid = MessageId(unsigned(mid)?);
        messages.insert(mid, Message::try_from(row).map_err(Error::Storage)?);
        if let Some(h) = head {
            heads.insert(mid, h);
        }
        let fu = decode_follow_ups(raw_fu)?;
        if !fu.is_empty() {
            follow_ups.insert(mid, fu);
        }
    }
    Ok(Book::restore_with_state(messages, heads, follow_ups, next))
}

pub(crate) fn save(
    transaction: &Transaction<'_>,
    before: &Book,
    after: &Book,
) -> Result<(), Error> {
    for (id, message) in after.messages() {
        if before.messages().get(id) == Some(message)
            && before.heads().get(id) == after.heads().get(id)
            && before.all_follow_ups().get(id) == after.all_follow_ups().get(id)
        {
            continue;
        }
        let row = Row::from(message);
        let head = after.heads().get(id).cloned();
        let follow_ups = encode_follow_ups(after.all_follow_ups().get(id));
        transaction
            .execute(
                &format!(
                    "INSERT INTO messages ({COLUMNS}, head, follow_ups) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                     ON CONFLICT (id) DO UPDATE SET open = excluded.open, replier = excluded.replier, reply = excluded.reply, hidden = excluded.hidden, body = excluded.body, head = excluded.head, follow_ups = excluded.follow_ups"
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
                    head,
                    follow_ups,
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
        self.transact(|tx| edit_in(tx, id, at, kind, work, event))
    }
}

pub(crate) fn edit_in<R>(
    tx: &Transaction<'_>,
    id: Option<MessageId>,
    at: i64,
    kind: &str,
    work: impl FnOnce(&mut Book) -> Result<R, Refusal>,
    event: impl FnOnce(&R) -> serde_json::Value,
) -> Result<R, Error> {
    let before = book_around(tx, id)?;
    let mut after = before.clone();
    let done = work(&mut after).map_err(Error::Message)?;
    save(tx, &before, &after)?;
    crate::merges::event(tx, at, kind, &event(&done))?;
    Ok(done)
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

pub(crate) fn send_machine_request(
    transaction: &Transaction<'_>,
    project: &str,
    body: &str,
    at: i64,
) -> Result<MessageId, Error> {
    let before = book_around(transaction, None)?;
    let mut after = before.clone();
    let id = after.request(project, Sender::Machine, body);
    save(transaction, &before, &after)?;
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![
                at,
                "message_sent",
                serde_json::json!({"id": id.0, "kind": "request", "project": project}).to_string()
            ],
        )
        .map_err(storage)?;
    Ok(id)
}

pub(crate) fn checks_awaiting_approval(
    tx: &Transaction<'_>,
    project: &str,
    head: &str,
    checks: &serde_json::Value,
    body: &str,
    at: i64,
) -> Result<MessageId, Error> {
    edit_in(
        tx,
        None,
        at,
        "checks_awaiting_approval",
        |book| Ok(book.hand_off_for_head(project, head, body)),
        |id| serde_json::json!({"id": id.0, "project": project, "head": head, "checks": checks}),
    )
}

pub(crate) fn send_worker_reply(
    tx: &Transaction<'_>,
    project: &str,
    issue: &str,
    role: &str,
    body: &str,
    at: i64,
) -> Result<MessageId, Error> {
    edit_in(
        tx,
        None,
        at,
        "message_sent",
        |book| Ok(book.send_reply(project, issue, role, body)),
        |id| {
            serde_json::json!({
                "id": id.0, "kind": "reply", "project": project, "issue": issue, "role": role,
            })
        },
    )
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

    fn send_handoff_for_head(
        &self,
        project: &str,
        head: &str,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.edit(
            None,
            at,
            "message_sent",
            |book| Ok(book.hand_off_for_head(project, head, body)),
            |id| {
                serde_json::json!({"id": id.0, "kind": "handoff", "project": project, "head": head})
            },
        )
    }

    fn record_checks_awaiting_approval(
        &self,
        project: &str,
        head: &str,
        checks: &[String],
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.transact(|tx| {
            checks_awaiting_approval(tx, project, head, &serde_json::json!(checks), body, at)
        })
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

    fn send_reply(
        &self,
        project: &str,
        issue: &str,
        role: &str,
        body: &str,
        at: i64,
    ) -> Result<MessageId, Error> {
        self.transact(|tx| send_worker_reply(tx, project, issue, role, body, at))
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

    fn follow_up(
        &self,
        id: MessageId,
        user: Option<jidoka_auth::UserId>,
        body: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.edit(
            Some(id),
            at,
            "message_followed_up",
            |book| book.follow_up(id, body),
            |()| {
                serde_json::json!({
                    "id": id.0,
                    "user": user.map(|u| u.0),
                    "body": body,
                })
            },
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
        self.reply_for_head(id, by, user, None, body, at)
    }

    fn reply_for_head(
        &self,
        id: MessageId,
        by: Replier,
        user: Option<jidoka_auth::UserId>,
        current_head: Option<&str>,
        body: &str,
        at: i64,
    ) -> Result<Replied, Error> {
        self.transact(|transaction| {
            if crate::merges::guarded_in(transaction, id)?.is_some() {
                return Err(Error::Message(Refusal::NotYours));
            }
            let before = book_around(transaction, Some(id))?;
            let mut after = before.clone();
            // The Forge observation retires a check Handoff; a person's reply can only steer it.
            if let Some(head) = current_head
                && before.head_of(id) == Some(head)
                && before
                    .messages()
                    .get(&id)
                    .is_some_and(|message| message.state == State::Open)
                && transaction
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM check_handoffs WHERE message = ?1)",
                        params![signed(id.0)?],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(storage)?
            {
                if by != Replier::Person {
                    return Err(Error::Message(Refusal::NotYours));
                }
                after.follow_up(id, body).map_err(Error::Message)?;
                save(transaction, &before, &after)?;
                crate::merges::event(
                    transaction,
                    at,
                    "message_followed_up",
                    &serde_json::json!({"id": id.0, "user": user.map(|u| u.0), "body": body}),
                )?;
                return Ok(Replied {
                    closed: Vec::new(),
                    delivered: None,
                });
            }
            let replied = after
                .decide(id, by, current_head, body)
                .map_err(Error::Message)?;
            save(transaction, &before, &after)?;
            crate::merges::event(
                transaction,
                at,
                "message_replied",
                &serde_json::json!({
                    "id": id.0,
                    "user": user.map(|user| user.0),
                    "closed": replied.closed.iter().map(|closed| closed.0).collect::<Vec<_>>(),
                    "delivered": replied.delivered.map(|delivered| delivered.0),
                }),
            )?;
            Ok(replied)
        })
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

    fn message_extras(&self, id: MessageId) -> Result<MessageExtras, Error> {
        let connection = self.lock()?;
        let found = connection
            .query_row(
                "SELECT head, follow_ups FROM messages WHERE id = ?1",
                params![signed(id.0)?],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()
            .map_err(storage)?;
        found.map_or_else(
            || Ok(MessageExtras::default()),
            |(head, raw_fu)| {
                Ok(MessageExtras {
                    head,
                    follow_ups: decode_follow_ups(raw_fu)?,
                })
            },
        )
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
