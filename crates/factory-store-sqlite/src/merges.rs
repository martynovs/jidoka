use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use jidoka_auth::{ProjectId, UserId};
use jidoka_factory_store::{
    Error, ForgeInputComment, GuardedActor, GuardedHandoff, Inbox, MergeCheckWait,
    MergeDecisionPurpose, MergeDecisionRequest, MergeEffect, MergeLock, MergeProgress, Merges,
    MessageId, MessageRefusal, Replied, Replier,
};
use rusqlite::{Connection, OptionalExtension as _, Row, Transaction, params, types::Type};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::directory::{directory_of, load};
use crate::engine::{Sqlite, signed, storage, unsigned, write_course};
use crate::fleet::bind_merge_worker;
use crate::intents;
use crate::managers::authorized_for;
use crate::messages::{
    book_around, checks_awaiting_approval, edit_in, save, send_machine_request, send_worker_reply,
};

pub(crate) enum MergeClaims {
    Memory(Mutex<HashSet<Arc<str>>>),
    File(PathBuf),
}

impl MergeClaims {
    pub(crate) fn file(database: &Path) -> Result<Self, Error> {
        let mut path = database
            .canonicalize()
            .map_err(|why| Error::Storage(why.to_string()))?
            .into_os_string();
        path.push(".merge-locks");
        Ok(Self::File(path.into()))
    }
}

struct MemoryClaim<'a> {
    held: &'a Mutex<HashSet<Arc<str>>>,
    issue: Arc<str>,
}

impl MergeLock for MemoryClaim<'_> {
    fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

impl Drop for MemoryClaim<'_> {
    fn drop(&mut self) {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&*self.issue);
    }
}

struct FileClaim {
    _file: File,
}

impl MergeLock for FileClaim {
    fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

pub(crate) fn authorize_actor(
    tx: &Transaction<'_>,
    project: &str,
    actor: &GuardedActor,
    at: i64,
) -> Result<UserId, Error> {
    let directory = directory_of(load(tx)?, &[])?;
    let user = match actor {
        GuardedActor::User(user) => *user,
        GuardedActor::Manager {
            user,
            outpost,
            authorization_id,
        } => {
            if directory.outposts().get(outpost) != Some(user)
                || !authorized_for(tx, authorization_id, outpost, *user, project, at)?
            {
                return Err(Error::GuardedManager);
            }
            *user
        }
    };
    if !directory.may_answer(user, &ProjectId(project.to_owned())) {
        return Err(Error::GuardedAccess);
    }
    Ok(user)
}

fn read_unsigned(value: i64, column: usize) -> rusqlite::Result<u64> {
    u64::try_from(value)
        .map_err(|_overflow| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

fn progress(
    connection: &Connection,
    issue: &str,
) -> Result<(MergeProgress, Option<MessageId>), Error> {
    Ok(connection
        .query_row(
            "SELECT version, number, intent, wait, wait_since, finalized, decision,
                    return_history, check_head, check_since, decision_subject, receipt, legacy_head,
                    conflict, conflict_head
             FROM merge_progress WHERE issue = ?1",
            params![issue],
            |row| {
                let conversion = |column, why| {
                    rusqlite::Error::FromSqlConversionFailure(column, Type::Text, why)
                };
                let history = row
                    .get_ref(7)?
                    .as_str()
                    .map_err(|why| conversion(7, Box::new(why)))?;
                let check_wait = match row.get::<_, Option<String>>(8)? {
                    Some(head) => Some(MergeCheckWait {
                        head,
                        since: row.get(9)?,
                    }),
                    None => None,
                };
                let message = row
                    .get::<_, Option<i64>>(6)?
                    .map(|value| read_unsigned(value, 6).map(MessageId))
                    .transpose()?;
                // Older requests have no subject and cannot authorize a merge decision.
                let subject = row
                    .get_ref(10)?
                    .as_str_or_null()
                    .map_err(|why| conversion(10, Box::new(why)))?;
                let decision = match (message, subject) {
                    (Some(message), Some(subject)) => {
                        let (head, purpose) = serde_json::from_str(subject)
                            .map_err(|why| conversion(10, Box::new(why)))?;
                        Some(MergeDecisionRequest {
                            message,
                            head,
                            purpose,
                        })
                    }
                    _ => None,
                };
                let conflict = row
                    .get::<_, Option<i64>>(13)?
                    .map(|value| -> rusqlite::Result<_> {
                        Ok(MergeDecisionRequest {
                            message: MessageId(read_unsigned(value, 13)?),
                            head: row.get(14)?,
                            purpose: MergeDecisionPurpose::Conflict,
                        })
                    })
                    .transpose()?;
                let progress = MergeProgress {
                    version: read_unsigned(row.get(0)?, 0)?,
                    number: row
                        .get::<_, Option<i64>>(1)?
                        .map(|value| read_unsigned(value, 1))
                        .transpose()?,
                    intent: row.get(2)?,
                    receipt: row.get(11)?,
                    legacy_head: row.get(12)?,
                    wait: row.get(3)?,
                    wait_since: row.get(4)?,
                    finalized: row.get(5)?,
                    decision,
                    conflict,
                    returns: serde_json::from_str(history)
                        .map_err(|why| conversion(7, Box::new(why)))?,
                    check_wait,
                };
                Ok((progress, message))
            },
        )
        .optional()
        .map_err(storage)?
        .unwrap_or_default())
}

fn project_of(issue: &str) -> Result<&str, Error> {
    issue
        .rsplit_once('#')
        .map(|(project, _)| project)
        .ok_or_else(|| Error::Storage(format!("invalid issue id {issue:?}")))
}

fn write_progress(
    tx: &Transaction<'_>,
    issue: &str,
    project: &str,
    next: &MergeProgress,
    decision: Option<&MergeDecisionRequest>,
    conflict: Option<&MergeDecisionRequest>,
    wait_since: Option<i64>,
) -> Result<(), Error> {
    let history =
        serde_json::to_string(&next.returns).map_err(|why| Error::Storage(why.to_string()))?;
    let subject = decision
        .map(|request| serde_json::to_string(&(&request.head, &request.purpose)))
        .transpose()
        .map_err(|why| Error::Storage(why.to_string()))?;
    tx.execute(
        "INSERT INTO merge_progress (
             issue, project, version, number, intent, wait, wait_since, finalized,
             decision, return_history, check_head, check_since, decision_subject, receipt, legacy_head,
             conflict, conflict_head
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT (issue) DO UPDATE SET version = excluded.version, number = excluded.number,
             intent = excluded.intent, wait = excluded.wait, wait_since = excluded.wait_since,
             finalized = excluded.finalized, decision = excluded.decision, return_history = excluded.return_history,
             check_head = excluded.check_head, check_since = excluded.check_since,
             decision_subject = excluded.decision_subject, receipt = excluded.receipt,
             legacy_head = excluded.legacy_head, conflict = excluded.conflict,
             conflict_head = excluded.conflict_head",
        params![
            issue,
            project,
            signed(next.version + 1)?,
            next.number.map(signed).transpose()?,
            next.intent,
            next.wait,
            wait_since,
            next.finalized,
            decision.map(|request| signed(request.message.0)).transpose()?,
            history,
            next.check_wait.as_ref().map(|wait| &wait.head),
            next.check_wait.as_ref().map(|wait| wait.since),
            subject,
            next.receipt,
            next.legacy_head,
            conflict.map(|request| signed(request.message.0)).transpose()?,
            conflict.map(|request| &request.head),
        ],
    )
    .map_err(storage)?;
    Ok(())
}

fn supersede_request(tx: &Transaction<'_>, message: MessageId, at: i64) -> Result<(), Error> {
    let before = book_around(tx, Some(message))?;
    let mut after = before.clone();
    if after.supersede_machine_request(message) {
        save(tx, &before, &after)?;
        event(
            tx,
            at,
            "merge_decision_superseded",
            &json!({"id": message.0}),
        )?;
    }
    Ok(())
}

pub(crate) fn event(tx: &Transaction<'_>, at: i64, kind: &str, body: &Value) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
        params![at, kind, body.to_string()],
    )
    .map_err(storage)?;
    Ok(())
}

fn apply_effect(
    tx: &Transaction<'_>,
    issue: &str,
    project: &str,
    effect: &MergeEffect<'_>,
    at: i64,
) -> Result<(), Error> {
    if let Some(intent) = effect.record
        && !intents::insert(tx, intent)?
    {
        return Err(Error::Storage(format!(
            "Intent {} already exists",
            intent.id
        )));
    }
    if let Some(id) = effect.complete
        && !intents::complete(tx, id, at)?
    {
        return Err(Error::Storage(format!("cannot complete Intent {id}")));
    }
    if let Some(id) = effect.retire {
        let changed = tx
            .execute(
                "UPDATE forge_intents SET retired_at = ?2
                 WHERE id = ?1 AND completed_at IS NULL AND retired_at IS NULL",
                params![id, at],
            )
            .map_err(storage)?;
        if changed == 0 {
            return Err(Error::Storage(format!("cannot retire Intent {id}")));
        }
        event(
            tx,
            at,
            "merge_intent_retired",
            &json!({"issue": issue, "intent": id}),
        )?;
    }
    for subject in effect.retire_handoffs {
        let Some(message) = tx
            .query_row(
                "DELETE FROM merge_handoffs WHERE issue = ?1 AND subject = ?2 RETURNING message",
                params![issue, subject],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(storage)?
        else {
            continue;
        };
        let closed = tx
            .execute(
                "UPDATE messages SET open = 0 WHERE id = ?1 AND kind = 'handoff' AND open",
                params![message],
            )
            .map_err(storage)?;
        if closed != 0 {
            event(
                tx,
                at,
                "merge_handoff_retired",
                &json!({"id": message, "issue": issue, "subject": subject}),
            )?;
        }
    }
    if let Some(advance) = effect.advance {
        write_course(tx, advance, at)?;
    }
    if let Some(body) = effect.worker_note {
        let (role, _) = effect
            .advance
            .filter(|advance| advance.issue == issue)
            .and_then(|advance| advance.next.as_ref())
            .ok_or_else(|| Error::Storage(format!("no next Worker for {issue}")))?;
        send_worker_reply(tx, project, issue, role, body, at)?;
    }
    Ok(())
}

fn handoff(row: &Row<'_>) -> rusqlite::Result<GuardedHandoff> {
    let paths = row
        .get_ref(6)?
        .as_str_or_null()
        .map_err(|why| rusqlite::Error::FromSqlConversionFailure(6, Type::Text, Box::new(why)))?
        .map(serde_json::from_str)
        .transpose()
        .map_err(|why| rusqlite::Error::FromSqlConversionFailure(6, Type::Text, Box::new(why)))?;
    Ok(GuardedHandoff {
        project: row.get(0)?,
        issue: row.get(1)?,
        number: read_unsigned(row.get(2)?, 2)?,
        head: row.get(3)?,
        message: MessageId(read_unsigned(row.get(4)?, 4)?),
        approved: paths.is_some() && row.get(5)? && !row.get::<_, bool>(7)?,
        paths,
    })
}

pub(crate) fn guarded_in(
    connection: &Connection,
    message: MessageId,
) -> Result<Option<GuardedHandoff>, Error> {
    connection
        .query_row(
            "SELECT project, issue, number, head, message, approved, paths, superseded
             FROM guarded_handoffs WHERE message = ?1",
            params![signed(message.0)?],
            handoff,
        )
        .optional()
        .map_err(storage)
}

fn supersede_guarded_handoff(
    tx: &Transaction<'_>,
    project: &str,
    number: i64,
    head: &str,
    at: i64,
) -> Result<(), Error> {
    let message: Option<i64> = tx
        .query_row(
            "UPDATE guarded_handoffs SET superseded = 1
             WHERE project = ?1 AND number = ?2 AND head = ?3 AND NOT superseded
             RETURNING message",
            params![project, number, head],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    if let Some(message) = message {
        close_superseded_guarded_handoff(tx, project, number, head, message, at)?;
    }
    Ok(())
}

fn close_superseded_guarded_handoff(
    tx: &Transaction<'_>,
    project: &str,
    number: i64,
    head: &str,
    message: i64,
    at: i64,
) -> Result<(), Error> {
    tx.execute(
        "UPDATE messages SET open = 0 WHERE open AND id = ?1",
        params![message],
    )
    .map_err(storage)?;
    event(
        tx,
        at,
        "guarded_handoff_superseded",
        &json!({"id": message, "project": project, "number": number, "head": head}),
    )?;
    Ok(())
}

impl Merges for Sqlite {
    fn try_lock_merge(&self, issue: &str) -> Result<Option<Box<dyn MergeLock + '_>>, Error> {
        match &self.merge_claims {
            MergeClaims::Memory(held) => {
                let mut issues = held.lock().unwrap_or_else(PoisonError::into_inner);
                if issues.contains(issue) {
                    return Ok(None);
                }
                let issue: Arc<str> = issue.into();
                issues.insert(Arc::clone(&issue));
                Ok(Some(Box::new(MemoryClaim { held, issue })))
            }
            MergeClaims::File(directory) => {
                std::fs::create_dir_all(directory)
                    .map_err(|why| Error::Storage(why.to_string()))?;
                let name = hex::encode(Sha256::digest(issue.as_bytes()));
                // Never unlink a claim file: a second process could lock the replacement inode.
                let file = File::options()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(directory.join(name))
                    .map_err(|why| Error::Storage(why.to_string()))?;
                match file.try_lock() {
                    Ok(()) => Ok(Some(Box::new(FileClaim { _file: file }))),
                    Err(TryLockError::WouldBlock) => Ok(None),
                    Err(TryLockError::Error(why)) => Err(Error::Storage(why.to_string())),
                }
            }
        }
    }

    fn merge_progress(&self, issue: &str) -> Result<MergeProgress, Error> {
        progress(&*self.lock()?, issue).map(|(progress, _)| progress)
    }

    fn unfinished_merges(&self, project: &str) -> Result<Vec<String>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT issue FROM merge_progress WHERE project = ?1 AND NOT finalized
                 UNION ALL
                 SELECT c.issue FROM courses AS c
                 WHERE c.state != 'completed'
                   AND NOT EXISTS (SELECT 1 FROM merge_progress AS p WHERE p.issue = c.issue)
                   AND EXISTS (
                       SELECT 1 FROM forge_input_messages AS f
                       JOIN messages AS m ON m.id = f.message
                       WHERE f.issue = c.issue AND m.project = ?1 AND m.open
                   )
                 ORDER BY issue",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![project], |row| row.get(0))
            .map_err(storage)?;
        rows.collect::<Result<_, _>>().map_err(storage)
    }

    fn merge_waits(&self, project: &str) -> Result<Vec<(String, String)>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT issue, wait FROM merge_progress
                 WHERE project = ?1 AND NOT finalized AND wait IS NOT NULL ORDER BY issue",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![project], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(storage)?;
        rows.collect::<Result<_, _>>().map_err(storage)
    }

    fn save_merge(
        &self,
        issue: &str,
        next: &MergeProgress,
        effect: MergeEffect<'_>,
        at: i64,
    ) -> Result<bool, Error> {
        self.transact(|tx| {
            let (current, previous_message) = progress(tx, issue)?;
            if current.version != next.version {
                return Ok(false);
            }
            let project = project_of(issue)?;
            if let Some(binding) = effect.binding {
                let chosen = effect.advance
                    .filter(|advance| advance.issue == issue)
                    .and_then(|advance| advance.next.as_ref())
                    .map(|(_, worker)| worker);
                if chosen != Some(&binding.worker) {
                    return Err(Error::Storage(format!("binding does not name the next Worker for {issue}")));
                }
                let directory = directory_of(load(tx)?, &[])?;
                if !directory.routes(&binding.outpost, &ProjectId(project.to_owned()))
                    || !bind_merge_worker(tx, binding, at)?
                {
                    return Ok(false);
                }
            }
            let (new_decision, new_conflict) = if let Some(request) = effect.request {
                let created = Some(MergeDecisionRequest {
                    message: send_machine_request(tx, project, request.body, at)?,
                    head: request.head.to_owned(),
                    purpose: request.purpose.clone(),
                });
                if *request.purpose == MergeDecisionPurpose::Conflict {
                    (None, created)
                } else {
                    (created, None)
                }
            } else {
                (None, None)
            };
            for (stored, supplied, created) in [
                (&current.decision, &next.decision, &new_decision),
                (&current.conflict, &next.conflict, &new_conflict),
            ] {
                if created.is_none() && supplied.is_some() && supplied != stored {
                    return Err(Error::Storage(format!("no matching Decision request for {issue}")));
                }
            }
            let decision = new_decision.as_ref().or(next.decision.as_ref());
            let conflict = new_conflict.as_ref().or(next.conflict.as_ref());
            for (previous, replacement) in [
                (previous_message, decision),
                (current.conflict.as_ref().map(|request| request.message), conflict),
            ] {
                if let Some(previous) = previous
                    && replacement.is_none_or(|request| request.message != previous)
                {
                    supersede_request(tx, previous, at)?;
                }
            }
            let wait_changed = current.wait != next.wait;
            let wait_since = if wait_changed {
                next.wait.as_ref().map(|_| at)
            } else {
                current.wait_since
            };
            write_progress(tx, issue, project, next, decision, conflict, wait_since)?;
            apply_effect(tx, issue, project, &effect, at)?;
            if wait_changed
                || current.number != next.number
                || current.intent != next.intent
                || current.receipt != next.receipt
                || current.finalized != next.finalized
                || current.decision.as_ref() != decision
                || current.conflict.as_ref() != conflict
                || current.returns != next.returns
                || current.check_wait != next.check_wait
            {
                event(
                    tx,
                    at,
                    "merge_progress_changed",
                    &json!({
                        "issue": issue, "number": next.number, "intent": next.intent, "receipt": next.receipt,
                        "wait": next.wait, "wait_since": wait_since, "finalized": next.finalized,
                        "decision": decision.map(|request| request.message.0),
                        "conflict": conflict.map(|request| request.message.0), "check_wait": next.check_wait,
                    }),
                )?;
            }
            Ok(true)
        })
    }

    fn ensure_check_handoff(
        &self,
        project: &str,
        number: u64,
        head: &str,
        check: &str,
        body: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.transact(|tx| {
            let number = signed(number)?;
            let exists = tx
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM check_handoffs
                     WHERE project = ?1 AND number = ?2 AND head = ?3 AND check_name = ?4)",
                    params![project, number, head, check],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(storage)?;
            if !exists {
                let message =
                    checks_awaiting_approval(tx, project, head, &json!([check]), body, at)?;
                tx.execute(
                    "INSERT INTO check_handoffs (project, number, head, check_name, message)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![project, number, head, check, signed(message.0)?],
                )
                .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn retire_check_handoffs(
        &self,
        project: &str,
        number: u64,
        head: Option<&str>,
        awaiting: Option<&[String]>,
        at: i64,
    ) -> Result<(), Error> {
        let awaiting = awaiting
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| Error::Storage(error.to_string()))?;
        self.transact(|tx| {
            let mut statement = tx
                .prepare(
                    "DELETE FROM check_handoffs WHERE project = ?1 AND number = ?2
                     AND (?3 IS NULL OR head <> ?3 OR
                          (?4 IS NOT NULL AND check_name NOT IN (SELECT value FROM json_each(?4))))
                     RETURNING message",
                )
                .map_err(storage)?;
            let messages = statement
                .query_map(params![project, signed(number)?, head, awaiting], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(storage)?;
            for message in messages {
                let message = message.map_err(storage)?;
                let closed = tx
                    .execute(
                        "UPDATE messages SET open = 0 WHERE id = ?1 AND kind = 'handoff' AND open",
                        params![message],
                    )
                    .map_err(storage)?;
                if closed != 0 {
                    event(
                        tx,
                        at,
                        "check_handoff_retired",
                        &json!({"id": message, "project": project, "number": number}),
                    )?;
                }
            }
            Ok(())
        })
    }

    fn ensure_merge_handoff(
        &self,
        issue: &str,
        subject: &str,
        body: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.transact(|tx| {
            let project = project_of(issue)?;
            let inserted = tx
                .execute(
                    "INSERT INTO merge_handoffs (issue, subject)
                     VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                    params![issue, subject],
                )
                .map_err(storage)?;
            if inserted != 0 {
                let message = edit_in(
                    tx,
                    None,
                    at,
                    "message_sent",
                    |book| Ok(book.hand_off(project, body)),
                    |id| {
                        json!({
                            "id": id.0, "kind": "handoff", "project": project,
                            "issue": issue, "subject": subject,
                        })
                    },
                )?;
                tx.execute(
                    "UPDATE merge_handoffs SET message = ?3 WHERE issue = ?1 AND subject = ?2",
                    params![issue, subject, signed(message.0)?],
                )
                .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn has_merge_handoff(&self, issue: &str, subject: &str) -> Result<bool, Error> {
        self.lock()?
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM merge_handoffs WHERE issue = ?1 AND subject = ?2)",
                params![issue, subject],
                |row| row.get(0),
            )
            .map_err(storage)
    }

    fn ensure_guarded_handoff(
        &self,
        project: &str,
        issue: &str,
        number: u64,
        head: &str,
        paths: &[String],
        body: &str,
        at: i64,
    ) -> Result<GuardedHandoff, Error> {
        let mut paths = Cow::Borrowed(paths);
        if !paths.is_sorted_by(|left, right| left < right) {
            let paths = paths.to_mut();
            paths.sort_unstable();
            paths.dedup();
        }
        self.transact(|tx| {
            let db_number = signed(number)?;
            if let Some(existing) = tx
                .query_row(
                    "SELECT project, issue, number, head, message, approved, paths, superseded
                     FROM guarded_handoffs
                     WHERE project = ?1 AND number = ?2 AND head = ?3 AND NOT superseded",
                    params![project, db_number, head],
                    handoff,
                )
                .optional()
                .map_err(storage)?
            {
                if existing.paths.as_deref() == Some(paths.as_ref()) {
                    return Ok(existing);
                }
                supersede_guarded_handoff(tx, project, db_number, head, at)?;
            }
            let before = book_around(tx, None)?;
            let mut after = before.clone();
            let message = after.hand_off_for_head(project, head, body);
            save(tx, &before, &after)?;
            tx.execute(
                "INSERT INTO guarded_handoffs (project, issue, number, head, message, paths)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    project,
                    issue,
                    db_number,
                    head,
                    signed(message.0)?,
                    serde_json::to_string(paths.as_ref())
                        .map_err(|why| Error::Storage(why.to_string()))?,
                ],
            )
            .map_err(storage)?;
            event(
                tx,
                at,
                "message_sent",
                &json!({
                    "id": message.0, "kind": "handoff", "project": project,
                    "issue": issue, "number": number, "head": head, "paths": paths.as_ref(),
                }),
            )?;
            Ok(GuardedHandoff {
                project: project.to_owned(),
                issue: issue.to_owned(),
                number,
                head: head.to_owned(),
                paths: Some(paths.into_owned()),
                message,
                approved: false,
            })
        })
    }

    fn clear_guarded_handoff(
        &self,
        project: &str,
        number: u64,
        head: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.transact(|tx| supersede_guarded_handoff(tx, project, signed(number)?, head, at))
    }

    fn retire_guarded_heads(
        &self,
        project: &str,
        number: u64,
        current_head: Option<&str>,
        at: i64,
    ) -> Result<(), Error> {
        self.transact(|tx| {
            let number = signed(number)?;
            let mut statement = tx
                .prepare(
                    "UPDATE guarded_handoffs SET superseded = 1
                     WHERE project = ?1 AND number = ?2 AND (?3 IS NULL OR head <> ?3) AND NOT superseded
                     RETURNING head, message",
                )
                .map_err(storage)?;
            let rows = statement
                .query_map(params![project, number, current_head], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(storage)?;
            for row in rows {
                let (head, message) = row.map_err(storage)?;
                close_superseded_guarded_handoff(tx, project, number, &head, message, at)?;
            }
            Ok(())
        })
    }

    fn guarded_handoff(&self, message: MessageId) -> Result<Option<GuardedHandoff>, Error> {
        guarded_in(&*self.lock()?, message)
    }

    fn decide_guarded_handoff_as(
        &self,
        message: MessageId,
        expected_head: &str,
        actor: &GuardedActor,
        approve: bool,
        at: i64,
    ) -> Result<Replied, Error> {
        self.transact(|tx| {
            let handoff =
                guarded_in(tx, message)?.ok_or(Error::Message(MessageRefusal::NoSuchMessage))?;
            let user = authorize_actor(tx, &handoff.project, actor, at)?;
            if handoff.paths.is_none() || expected_head != handoff.head {
                return Err(Error::Message(MessageRefusal::StaleHead));
            }
            let before = book_around(tx, Some(message))?;
            let mut after = before.clone();
            let body = if approve { "Approved" } else { "Refused" };
            let replied = after
                .decide(message, Replier::Person, Some(expected_head), body)
                .map_err(Error::Message)?;
            save(tx, &before, &after)?;
            tx.execute(
                "UPDATE guarded_handoffs SET approved = ?2 WHERE message = ?1",
                params![signed(message.0)?, approve],
            )
            .map_err(storage)?;
            event(
                tx,
                at,
                "guarded_handoff_decided",
                &json!({
                    "id": message.0, "user": user.0, "approved": approve, "project": handoff.project,
                    "issue": handoff.issue, "number": handoff.number, "head": expected_head, "paths": handoff.paths,
                }),
            )?;
            if let GuardedActor::Manager { outpost, authorization_id, .. } = actor {
                event(
                    tx,
                    at,
                    "manager_acted",
                    &json!({
                        "request": authorization_id, "outpost": outpost, "user": user.0,
                        "action": "decide_guarded_handoff", "message": message.0,
                        "approve": approve, "head": expected_head,
                    }),
                )?;
            }
            Ok(replied)
        })
    }

    fn forge_input_epoch(&self, issue: &str) -> Result<u64, Error> {
        let connection = self.lock()?;
        // The empty key is the Directory epoch, shared by every Issue.
        connection
            .execute(
                "INSERT OR IGNORE INTO forge_input_epochs (issue, epoch) VALUES ('', 0)",
                [],
            )
            .map_err(storage)?;
        input_epoch(&connection, issue)
    }

    fn deliver_forge_input(
        &self,
        project: &str,
        issue: &str,
        source: &str,
        comment: &ForgeInputComment,
        earlier: &[ForgeInputComment],
        inboxes: &[Inbox],
        body: &str,
        at: i64,
        epoch: u64,
    ) -> Result<bool, Error> {
        self.transact(|tx| {
            check_input_epoch(tx, issue, epoch)?;
            let has_projection = inboxes.iter().any(projected_input);
            let earlier = canonical_earlier(earlier, comment.id);
            retire_input_revisions(tx, project, issue, source, comment, &earlier, at)?;
            if inboxes.is_empty() || input_resolved(tx, issue, source, comment)? {
                return Ok(false);
            }
            let coverage = has_projection
                .then(|| serde_json::to_string(&earlier))
                .transpose()
                .map_err(|why| Error::Storage(why.to_string()))?;
            let comment_id = signed(comment.id)?;
            let mut existing = input_messages(tx, issue, source, comment)?;
            if let Some(coverage) = &coverage {
                for (&id, message) in &mut existing {
                    if projected_input(&message.inbox)
                        && inboxes.contains(&message.inbox)
                        && !input_scope_matches(tx, id, coverage)?
                    {
                        tx.execute("UPDATE messages SET open = 0 WHERE id = ?1", [signed(id.0)?])
                            .map_err(storage)?;
                        message.state = jidoka_domain::message::State::Closed(None);
                        event(
                            tx,
                            at,
                            "input_superseded",
                            &json!({"id": id.0, "project": project, "issue": issue, "source": source,
                                "comment": comment.id, "revision": comment.revision, "reason": "coverage"}),
                        )?;
                    }
                }
            }
            let before = book_around(tx, None)?;
            let mut after = before.clone();
            for inbox in inboxes {
                if !existing.values().chain(after.messages().values()).any(|message| {
                    message.state == jidoka_domain::message::State::Open && &message.inbox == inbox
                }) {
                    after.input(project, inbox.clone(), body);
                }
            }
            save(tx, &before, &after)?;
            for (id, message) in after.messages() {
                let message_id = signed(id.0)?;
                tx.execute(
                    "INSERT INTO forge_input_messages (message, issue, source, comment, revision)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![message_id, issue, source, comment_id, comment.revision],
                )
                .map_err(storage)?;
                if let Some(coverage) = &coverage
                    && projected_input(&message.inbox)
                {
                    tx.execute(
                        "INSERT INTO forge_input_coverage (message, earlier) VALUES (?1, ?2)",
                        params![message_id, coverage],
                    )
                    .map_err(storage)?;
                }
                event(
                    tx, at, "message_sent",
                    &json!({"id": id.0, "kind": "input", "project": project, "issue": issue,
                        "source": source, "comment": comment.id, "revision": comment.revision}),
                )?;
            }
            Ok(!after.messages().is_empty())
        })
    }

    fn forge_input_resolved(
        &self,
        issue: &str,
        source: &str,
        comment: &ForgeInputComment,
    ) -> Result<bool, Error> {
        input_resolved(&*self.lock()?, issue, source, comment)
    }

    fn retire_missing_forge_inputs(
        &self,
        project: &str,
        issue: &str,
        prefix: &str,
        present: &BTreeMap<String, BTreeSet<u64>>,
        at: i64,
        epoch: u64,
    ) -> Result<(), Error> {
        self.transact(|tx| {
            check_input_epoch(tx, issue, epoch)?;
            let missing = {
                let mut statement = tx
                    .prepare(
                        "SELECT f.message, f.source, f.comment, c.earlier
                         FROM forge_input_messages AS f
                         JOIN messages AS m ON m.id = f.message
                         LEFT JOIN forge_input_coverage AS c ON c.message = f.message
                         WHERE f.issue = ?1 AND m.project = ?2 AND m.open
                           AND substr(f.source, 1, length(?3)) = ?3",
                    )
                    .map_err(storage)?;
                let mut rows = statement
                    .query(params![issue, project, prefix])
                    .map_err(storage)?;
                let mut missing = Vec::new();
                while let Some(row) = rows.next().map_err(storage)? {
                    let source = row
                        .get_ref(1)
                        .map_err(storage)?
                        .as_str()
                        .map_err(|why| Error::Storage(why.to_string()))?;
                    let anchor = read_unsigned(row.get(2).map_err(storage)?, 2).map_err(storage)?;
                    let ids = present.get(source).filter(|ids| ids.contains(&anchor));
                    let complete = if let Some(ids) = ids {
                        let earlier = row
                            .get_ref(3)
                            .map_err(storage)?
                            .as_str_or_null()
                            .map_err(|why| Error::Storage(why.to_string()))?
                            .map(serde_json::from_str::<Vec<ForgeInputComment>>)
                            .transpose()
                            .map_err(|why| Error::Storage(why.to_string()))?;
                        earlier
                            .into_iter()
                            .flatten()
                            .all(|comment| ids.contains(&comment.id))
                    } else {
                        false
                    };
                    if !complete {
                        missing.push(row.get::<_, i64>(0).map_err(storage)?);
                    }
                }
                missing
            };

            let closed = missing.len();
            if closed == 0 {
                return Ok(());
            }
            let mut update = tx
                .prepare("UPDATE messages SET open = 0 WHERE id = ?1")
                .map_err(storage)?;
            for id in missing {
                update.execute([id]).map_err(storage)?;
            }
            event(
                tx,
                at,
                "input_retired",
                &json!({"project": project, "issue": issue, "prefix": prefix, "closed": closed}),
            )
        })
    }

    fn withdraw_forge_inputs(&self, project: &str, issue: &str, at: i64) -> Result<(), Error> {
        self.transact(|tx| {
            tx.execute(
                "INSERT INTO forge_input_epochs (issue, epoch) VALUES (?1, 1)
                 ON CONFLICT (issue) DO UPDATE SET epoch = forge_input_epochs.epoch + 1",
                [issue],
            )
            .map_err(storage)?;
            let placeholder = "[Forge Input withdrawn]";
            let withdrawn = tx
                .execute(
                    "UPDATE messages SET open = 0, body = ?3, follow_ups = NULL
                     WHERE project = ?1 AND (open OR body <> ?3 OR follow_ups IS NOT NULL)
                       AND id IN (SELECT message FROM forge_input_messages WHERE issue = ?2)",
                    params![project, issue, placeholder],
                )
                .map_err(storage)?;
            if withdrawn != 0 {
                event(
                    tx,
                    at,
                    "input_withdrawn",
                    &json!({"project": project, "issue": issue, "withdrawn": withdrawn}),
                )?;
            }
            Ok(())
        })
    }

    fn resolve_native_forge_input(
        &self,
        project: &str,
        issue: &str,
        source: &str,
        comments: &[u64],
        at: i64,
        epoch: u64,
    ) -> Result<(), Error> {
        self.transact(|tx| {
            check_input_epoch(tx, issue, epoch)?;
            let closed = {
                let mut update = tx
                    .prepare(
                        "UPDATE messages SET open = 0 WHERE open AND id IN (
                            SELECT message FROM forge_input_messages
                            WHERE issue = ?1 AND source = ?2 AND comment = ?3
                        )",
                    )
                    .map_err(storage)?;
                let mut closed = 0;
                for &comment in comments {
                    closed += update
                        .execute(params![issue, source, signed(comment)?])
                        .map_err(storage)?;
                }
                closed
            };
            if closed != 0 {
                event(
                    tx,
                    at,
                    "input_resolved_on_forge",
                    &json!({"project": project, "issue": issue, "source": source,
                        "comments": comments, "closed": closed}),
                )?;
            }
            Ok(())
        })
    }

    fn resolve_forge_input(
        &self,
        message: MessageId,
        actor: &GuardedActor,
        at: i64,
    ) -> Result<(), Error> {
        self.transact(|tx| {
            let (project, issue, source, comment, earlier, open) = tx
                .query_row(
                    "SELECT m.project, f.issue, f.source, f.comment, f.revision, c.earlier, m.open
                     FROM forge_input_messages AS f
                     JOIN messages AS m ON m.id = f.message
                     JOIN forge_input_coverage AS c ON c.message = f.message
                     WHERE f.message = ?1 AND m.inbox = 'human'",
                    [signed(message.0)?],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            ForgeInputComment {
                                id: read_unsigned(row.get(3)?, 3)?,
                                revision: row.get(4)?,
                            },
                            row.get::<_, String>(5)?,
                            row.get::<_, bool>(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(storage)?
                .ok_or(Error::Message(MessageRefusal::NoSuchMessage))?;
            let user = authorize_actor(tx, &project, actor, at)?;
            if !open {
                return Err(Error::Message(MessageRefusal::NotOpen));
            }
            let earlier: Vec<ForgeInputComment> =
                serde_json::from_str(&earlier).map_err(|why| Error::Storage(why.to_string()))?;
            let covered = || std::iter::once(&comment).chain(&earlier);
            let mut messages = std::collections::BTreeMap::new();
            for comment in covered() {
                messages.extend(input_messages(tx, &issue, &source, comment)?);
            }
            let before =
                jidoka_domain::message::Book::restore(messages, crate::messages::next_id(tx)?);
            let mut after = before.clone();
            after.resolve_input(message).map_err(Error::Message)?;
            for (&id, copy) in before.messages() {
                if id != message && copy.state == jidoka_domain::message::State::Open {
                    after.resolve_input(id).map_err(Error::Message)?;
                }
            }
            save(tx, &before, &after)?;
            for comment in covered() {
                tx.execute(
                    "INSERT INTO forge_input_resolutions (issue, source, comment, revision)
                     VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
                    params![issue, source, signed(comment.id)?, comment.revision],
                )
                .map_err(storage)?;
            }
            event(
                tx,
                at,
                "input_resolved",
                &json!({
                    "id": message.0, "project": project, "issue": issue,
                    "source": source, "comment": comment.id, "revision": comment.revision,
                    "earlier": earlier, "user": user.0,
                }),
            )?;
            if let GuardedActor::Manager {
                authorization_id,
                outpost,
                ..
            } = actor
            {
                event(
                    tx,
                    at,
                    "manager_acted",
                    &json!({
                        "request": authorization_id, "outpost": outpost, "user": user.0,
                        "action": "resolve_input", "message": message.0,
                    }),
                )?;
            }
            Ok(())
        })
    }
}

fn input_epoch(db: &Connection, issue: &str) -> Result<u64, Error> {
    let epoch = db
        .query_row(
            "SELECT COALESCE(SUM(epoch), 0) FROM forge_input_epochs WHERE issue IN ('', ?1)",
            [issue],
            |row| row.get(0),
        )
        .map_err(storage)?;
    unsigned(epoch)
}

fn check_input_epoch(tx: &Transaction<'_>, issue: &str, epoch: u64) -> Result<(), Error> {
    if input_epoch(tx, issue)? != epoch {
        return Err(Error::StaleForgeInputSnapshot);
    }
    Ok(())
}

fn input_resolved(
    db: &Connection,
    issue: &str,
    source: &str,
    comment: &ForgeInputComment,
) -> Result<bool, Error> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM forge_input_resolutions
                        WHERE issue = ?1 AND source = ?2 AND comment = ?3 AND revision = ?4)",
        params![issue, source, signed(comment.id)?, comment.revision],
        |row| row.get(0),
    )
    .map_err(storage)
}

fn projected_input(inbox: &Inbox) -> bool {
    matches!(inbox, Inbox::Human | Inbox::Coordinator)
}

fn canonical_earlier(earlier: &[ForgeInputComment], latest: u64) -> Vec<ForgeInputComment> {
    let mut earlier = earlier
        .iter()
        .filter(|comment| comment.id != latest)
        .cloned()
        .collect::<Vec<_>>();
    earlier.sort_unstable();
    earlier.dedup();
    earlier
}

fn input_scope_matches(tx: &Transaction<'_>, id: MessageId, earlier: &str) -> Result<bool, Error> {
    tx.query_row(
        "SELECT earlier = ?2 FROM forge_input_coverage WHERE message = ?1",
        params![signed(id.0)?, earlier],
        |row| row.get(0),
    )
    .map_err(storage)
}

fn retire_input_revisions(
    tx: &Transaction<'_>,
    project: &str,
    issue: &str,
    source: &str,
    latest: &ForgeInputComment,
    earlier: &[ForgeInputComment],
    at: i64,
) -> Result<(), Error> {
    let mut update = tx
        .prepare(
            "UPDATE messages SET open = 0 WHERE open AND id IN (
                SELECT message FROM forge_input_messages
                WHERE issue = ?1 AND source = ?2 AND comment = ?3 AND revision <> ?4
                UNION ALL
                SELECT f.message FROM forge_input_messages AS f
                JOIN messages AS m ON m.id = f.message
                JOIN forge_input_coverage AS c ON c.message = f.message
                WHERE f.issue = ?1 AND f.source = ?2 AND m.open
                  AND EXISTS (
                      SELECT 1 FROM json_each(c.earlier) AS covered
                      WHERE json_extract(covered.value, '$.id') = ?3
                        AND json_extract(covered.value, '$.revision') <> ?4
                  )
            )",
        )
        .map_err(storage)?;
    for comment in std::iter::once(latest).chain(earlier) {
        let closed = update
            .execute(params![
                issue,
                source,
                signed(comment.id)?,
                comment.revision
            ])
            .map_err(storage)?;
        if closed != 0 {
            event(
                tx,
                at,
                "input_superseded",
                &json!({"project": project, "issue": issue, "source": source,
                    "comment": comment.id, "revision": comment.revision, "reason": "revision",
                    "closed": closed}),
            )?;
        }
    }
    Ok(())
}

fn input_messages(
    tx: &Transaction<'_>,
    issue: &str,
    source: &str,
    comment: &ForgeInputComment,
) -> Result<std::collections::BTreeMap<MessageId, jidoka_factory_store::Message>, Error> {
    use crate::messages::{COLUMNS, decode, message_of};
    let mut statement = tx
        .prepare(&format!(
            "SELECT {COLUMNS} FROM messages WHERE open AND id IN (
                SELECT message FROM forge_input_messages
                WHERE issue = ?1 AND source = ?2 AND comment = ?3 AND revision = ?4
            )"
        ))
        .map_err(storage)?;
    let rows = statement
        .query_map(
            params![issue, source, signed(comment.id)?, comment.revision],
            message_of,
        )
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    decode(rows)
}
