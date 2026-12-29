use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use jidoka_auth::{ProjectId, UserId};
use jidoka_factory_store::{
    Error, ForgeInputComment, GuardedActor, GuardedHandoff, Inbox, MergeCheckWait,
    MergeDecisionPurpose, MergeDecisionRequest, MergeEffect, MergeLock, MergeProgress, Merges,
    MessageId, MessageRefusal, Replied, Replier,
};
use postgres::{GenericClient, Row, Transaction};
use serde_json::{Value, json};
use tokio::runtime::{Builder, Runtime};
use tokio::task::AbortHandle;
use tokio::time::timeout;
use tokio_postgres::{Client, Config, NoTls};

use crate::directory::{directory_of, load};
use crate::engine::{Postgres, signed, storage, unsigned, write_course};
use crate::fleet::bind_merge_worker;
use crate::intents;
use crate::managers::authorized_for;
use crate::messages::{
    book_around, checks_awaiting_approval, edit_in, save, send_machine_request, send_worker_reply,
};

const MERGE_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

fn lock_runtime() -> Result<&'static Runtime, Error> {
    static RUNTIME: LazyLock<Result<Runtime, std::io::Error>> = LazyLock::new(|| {
        Builder::new_multi_thread()
            .worker_threads(1)
            .enable_io()
            .enable_time()
            .build()
    });
    RUNTIME
        .as_ref()
        .map_err(|error| Error::Storage(format!("cannot start merge lock runtime: {error}")))
}

async fn lock_operation<T>(
    operation: impl Future<Output = Result<T, tokio_postgres::Error>>,
) -> Result<T, Error> {
    timeout(MERGE_LOCK_TIMEOUT, operation)
        .await
        .map_err(|error| {
            Error::Storage(format!(
                "PostgreSQL merge lock operation timed out: {error}"
            ))
        })?
        .map_err(storage)
}

struct ClaimSession {
    client: Client,
    task: AbortHandle,
}

impl Drop for ClaimSession {
    fn drop(&mut self) {
        // Closing the dedicated socket releases the session lock without waiting for the server.
        self.task.abort();
    }
}

struct MergeClaim {
    session: Mutex<Option<ClaimSession>>,
    runtime: &'static Runtime,
    namespace: i32,
    issue: i32,
}

impl MergeLock for MergeClaim {
    fn check(&self) -> Result<(), Error> {
        let lost = || Error::Storage("merge lock is no longer held".to_owned());
        let mut session = self.session.try_lock().map_err(|error| {
            Error::Storage(format!("cannot inspect PostgreSQL merge lock: {error}"))
        })?;
        let client = &session.as_ref().ok_or_else(lost)?.client;
        let result = self.runtime.block_on(lock_operation(client.query_one(
            "SELECT EXISTS (
                SELECT 1 FROM pg_locks
                WHERE locktype = 'advisory' AND pid = pg_backend_pid()
                  AND classid::BIGINT = ($1::INT::BIGINT & 4294967295)
                  AND objid::BIGINT = ($2::INT::BIGINT & 4294967295)
                  AND objsubid = 2 AND mode = 'ExclusiveLock' AND granted
             )",
            &[&self.namespace, &self.issue],
        )));
        let result = result.and_then(|row| row.get::<_, bool>(0).then_some(()).ok_or_else(lost));
        if result.is_err() {
            drop(session.take());
        }
        result
    }
}

pub(crate) fn authorize_actor(
    tx: &mut Transaction<'_>,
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

fn progress(
    client: &mut impl GenericClient,
    issue: &str,
) -> Result<(MergeProgress, Option<MessageId>), Error> {
    let Some(row) = client
        .query_opt(
            "SELECT version, number, intent, wait, wait_since, finalized, decision, return_history,
                    check_head, check_since, decision_subject, receipt, legacy_head, conflict, conflict_head
             FROM merge_progress WHERE issue = $1",
            &[&issue],
        )
        .map_err(storage)?
    else {
        return Ok((MergeProgress::default(), None));
    };
    let message = row
        .get::<_, Option<i64>>(6)
        .map(unsigned)
        .transpose()?
        .map(MessageId);
    // An older request had no subject; nothing it said can authorize a merge decision.
    let decision = match (message, row.get::<_, Option<&str>>(10)) {
        (Some(message), Some(subject)) => {
            let (head, purpose) =
                serde_json::from_str(subject).map_err(|why| Error::Storage(why.to_string()))?;
            Some(MergeDecisionRequest {
                message,
                head,
                purpose,
            })
        }
        _ => None,
    };
    let progress = MergeProgress {
        version: unsigned(row.get(0))?,
        number: row.get::<_, Option<i64>>(1).map(unsigned).transpose()?,
        intent: row.get(2),
        receipt: row.get(11),
        legacy_head: row.get(12),
        wait: row.get(3),
        wait_since: row.get(4),
        finalized: row.get(5),
        decision,
        conflict: row
            .get::<_, Option<i64>>("conflict")
            .map(unsigned)
            .transpose()?
            .map(|message| MergeDecisionRequest {
                message: MessageId(message),
                head: row.get("conflict_head"),
                purpose: MergeDecisionPurpose::Conflict,
            }),
        returns: serde_json::from_str(row.get(7)).map_err(|why| Error::Storage(why.to_string()))?,
        check_wait: row.get::<_, Option<String>>(8).map(|head| MergeCheckWait {
            head,
            since: row.get(9),
        }),
    };
    Ok((progress, message))
}

fn project_of(issue: &str) -> Result<&str, Error> {
    issue
        .rsplit_once('#')
        .map(|(project, _)| project)
        .ok_or_else(|| Error::Storage(format!("invalid issue id {issue:?}")))
}

fn write_progress(
    tx: &mut Transaction<'_>,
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
             issue, project, version, number, intent, wait, wait_since, finalized, decision,
             return_history, check_head, check_since, decision_subject, receipt, legacy_head,
             conflict, conflict_head
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
         ON CONFLICT (issue) DO UPDATE SET version = excluded.version, number = excluded.number,
             intent = excluded.intent, wait = excluded.wait, wait_since = excluded.wait_since,
             finalized = excluded.finalized, decision = excluded.decision, return_history = excluded.return_history,
             check_head = excluded.check_head, check_since = excluded.check_since,
             decision_subject = excluded.decision_subject, receipt = excluded.receipt,
             legacy_head = excluded.legacy_head, conflict = excluded.conflict, conflict_head = excluded.conflict_head",
        &[
            &issue,
            &project,
            &signed(next.version + 1)?,
            &next.number.map(signed).transpose()?,
            &next.intent,
            &next.wait,
            &wait_since,
            &next.finalized,
            &decision.map(|request| signed(request.message.0)).transpose()?,
            &history,
            &next.check_wait.as_ref().map(|wait| &wait.head),
            &next.check_wait.as_ref().map(|wait| wait.since),
            &subject,
            &next.receipt,
            &next.legacy_head,
            &conflict.map(|request| signed(request.message.0)).transpose()?,
            &conflict.map(|request| &request.head),
        ],
    )
    .map_err(storage)?;
    Ok(())
}

fn supersede_request(tx: &mut Transaction<'_>, message: MessageId, at: i64) -> Result<(), Error> {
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

pub(crate) fn event(
    tx: &mut Transaction<'_>,
    at: i64,
    kind: &str,
    body: &Value,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO events (seq, at, kind, body)
         SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
        &[&at, &kind, &body.to_string()],
    )
    .map_err(storage)?;
    Ok(())
}

fn apply_effect(
    tx: &mut Transaction<'_>,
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
                "UPDATE forge_intents SET retired_at = $2
                 WHERE id = $1 AND completed_at IS NULL AND retired_at IS NULL",
                &[&id, &at],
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
        let Some(row) = tx
            .query_opt(
                "DELETE FROM merge_handoffs WHERE issue = $1 AND subject = $2 RETURNING message",
                &[&issue, &subject],
            )
            .map_err(storage)?
        else {
            continue;
        };
        let message: i64 = row.get(0);
        let closed = tx
            .execute(
                "UPDATE messages SET open = FALSE WHERE id = $1 AND kind = 'handoff' AND open",
                &[&message],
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

fn handoff(row: &Row) -> Result<GuardedHandoff, Error> {
    let paths: Option<Vec<String>> = row.get(6);
    Ok(GuardedHandoff {
        project: row.get(0),
        issue: row.get(1),
        number: unsigned(row.get(2))?,
        head: row.get(3),
        message: MessageId(unsigned(row.get(4))?),
        approved: paths.is_some() && row.get::<_, bool>(5) && !row.get::<_, bool>(7),
        paths,
    })
}

pub(crate) fn guarded_in(
    client: &mut impl GenericClient,
    message: MessageId,
) -> Result<Option<GuardedHandoff>, Error> {
    client
        .query_opt(
            "SELECT project, issue, number, head, message, approved, paths, superseded
             FROM guarded_handoffs WHERE message = $1",
            &[&signed(message.0)?],
        )
        .map_err(storage)?
        .as_ref()
        .map(handoff)
        .transpose()
}

fn supersede_guarded_handoff(
    tx: &mut Transaction<'_>,
    project: &str,
    number: i64,
    head: &str,
    at: i64,
) -> Result<(), Error> {
    if let Some(row) = tx
        .query_opt(
            "UPDATE guarded_handoffs SET superseded = TRUE
             WHERE project = $1 AND number = $2 AND head = $3 AND NOT superseded
             RETURNING message",
            &[&project, &number, &head],
        )
        .map_err(storage)?
    {
        let message: i64 = row.get(0);
        close_superseded_guarded_handoff(tx, project, number, head, message, at)?;
    }
    Ok(())
}

fn close_superseded_guarded_handoff(
    tx: &mut Transaction<'_>,
    project: &str,
    number: i64,
    head: &str,
    message: i64,
    at: i64,
) -> Result<(), Error> {
    tx.execute(
        "UPDATE messages SET open = FALSE WHERE open AND id = $1",
        &[&message],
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

impl Merges for Postgres {
    fn try_lock_merge(&self, issue: &str) -> Result<Option<Box<dyn MergeLock + '_>>, Error> {
        let (url, schema) = self.merge_lock_target();
        let runtime = lock_runtime()?;
        let mut config: Config = url.parse().map_err(storage)?;
        config
            .connect_timeout(MERGE_LOCK_TIMEOUT)
            .tcp_user_timeout(MERGE_LOCK_TIMEOUT);
        let (client, connection) = runtime.block_on(lock_operation(config.connect(NoTls)))?;
        let session = ClaimSession {
            client,
            task: runtime.spawn(connection).abort_handle(),
        };
        // Two integer keys are a separate namespace from the store's transaction-level write lock.
        // Match PostgreSQL's normalization of the unquoted schema identifier.
        let row = runtime.block_on(lock_operation(session.client.query_one(
            "SELECT namespace, issue, pg_try_advisory_lock(namespace, issue)
             FROM (
                SELECT hashtext('jidoka merge:' || lower($1::TEXT COLLATE \"C\")::NAME::TEXT) AS namespace,
                       hashtext($2) AS issue
             ) AS keys",
            &[&schema, &issue],
        )))?;
        if !row.get::<_, bool>(2) {
            return Ok(None);
        }
        Ok(Some(Box::new(MergeClaim {
            session: Mutex::new(Some(session)),
            runtime,
            namespace: row.get(0),
            issue: row.get(1),
        })))
    }

    fn merge_progress(&self, issue: &str) -> Result<MergeProgress, Error> {
        progress(&mut *self.lock()?, issue).map(|(progress, _)| progress)
    }

    fn unfinished_merges(&self, project: &str) -> Result<Vec<String>, Error> {
        Ok(self
            .lock()?
            .query(
                "SELECT issue FROM merge_progress WHERE project = $1 AND NOT finalized
                 UNION ALL
                 SELECT c.issue FROM courses AS c
                 WHERE c.state != 'completed'
                   AND NOT EXISTS (SELECT 1 FROM merge_progress AS p WHERE p.issue = c.issue)
                   AND EXISTS (
                       SELECT 1 FROM forge_input_messages AS f
                       JOIN messages AS m ON m.id = f.message
                       WHERE f.issue = c.issue AND m.project = $1 AND m.open
                   )
                 ORDER BY issue",
                &[&project],
            )
            .map_err(storage)?
            .into_iter()
            .map(|row| row.get(0))
            .collect())
    }

    fn merge_waits(&self, project: &str) -> Result<Vec<(String, String)>, Error> {
        Ok(self
            .lock()?
            .query(
                "SELECT issue, wait FROM merge_progress
                 WHERE project = $1 AND NOT finalized AND wait IS NOT NULL ORDER BY issue",
                &[&project],
            )
            .map_err(storage)?
            .into_iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect())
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
            let request = if let Some(request) = effect.request {
                Some(MergeDecisionRequest {
                    message: send_machine_request(tx, project, request.body, at)?,
                    head: request.head.to_owned(),
                    purpose: request.purpose.clone(),
                })
            } else {
                None
            };
            let (new_decision, new_conflict) = match request.as_ref() {
                Some(request) if request.purpose == MergeDecisionPurpose::Conflict => {
                    (None, Some(request))
                }
                request => (request, None),
            };
            let known_decision = next.decision.is_none() || next.decision == current.decision;
            let known_conflict = next.conflict.is_none() || next.conflict == current.conflict;
            if (new_decision.is_none() && !known_decision)
                || (new_conflict.is_none() && !known_conflict)
            {
                return Err(Error::Storage(format!("no matching Decision request for {issue}")));
            }
            let decision = new_decision.or(next.decision.as_ref());
            let conflict = new_conflict.or(next.conflict.as_ref());
            for (previous, request) in [
                (previous_message, decision),
                (current.conflict.as_ref().map(|request| request.message), conflict),
            ] {
                if let Some(previous) = previous
                    && request.is_none_or(|request| request.message != previous)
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
            let exists: bool = tx
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM check_handoffs
                     WHERE project = $1 AND number = $2 AND head = $3 AND check_name = $4)",
                    &[&project, &number, &head, &check],
                )
                .map_err(storage)?
                .get(0);
            if !exists {
                let message =
                    checks_awaiting_approval(tx, project, head, &json!([check]), body, at)?;
                tx.execute(
                    "INSERT INTO check_handoffs (project, number, head, check_name, message)
                     VALUES ($1, $2, $3, $4, $5)",
                    &[&project, &number, &head, &check, &signed(message.0)?],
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
        self.transact(|tx| {
            let rows = tx
                .query(
                    "DELETE FROM check_handoffs WHERE project = $1 AND number = $2
                     AND ($3::text IS NULL OR head <> $3 OR
                          ($4::text[] IS NOT NULL AND NOT (check_name = ANY($4))))
                     RETURNING message",
                    &[&project, &signed(number)?, &head, &awaiting],
                )
                .map_err(storage)?;
            for row in rows {
                let message: i64 = row.get(0);
                let closed = tx
                    .execute(
                        "UPDATE messages SET open = FALSE WHERE id = $1 AND kind = 'handoff' AND open",
                        &[&message],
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
                     VALUES ($1, $2) ON CONFLICT DO NOTHING",
                    &[&issue, &subject],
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
                    "UPDATE merge_handoffs SET message = $3 WHERE issue = $1 AND subject = $2",
                    &[&issue, &subject, &signed(message.0)?],
                )
                .map_err(storage)?;
            }
            Ok(())
        })
    }

    fn has_merge_handoff(&self, issue: &str, subject: &str) -> Result<bool, Error> {
        Ok(self
            .lock()?
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM merge_handoffs WHERE issue = $1 AND subject = $2)",
                &[&issue, &subject],
            )
            .map_err(storage)?
            .get(0))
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
            if let Some(row) = tx
                .query_opt(
                    "SELECT project, issue, number, head, message, approved, paths, superseded
                     FROM guarded_handoffs
                     WHERE project = $1 AND number = $2 AND head = $3 AND NOT superseded",
                    &[&project, &db_number, &head],
                )
                .map_err(storage)?
            {
                let existing = handoff(&row)?;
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
                 VALUES ($1, $2, $3, $4, $5, $6)",
                &[
                    &project,
                    &issue,
                    &db_number,
                    &head,
                    &signed(message.0)?,
                    &paths.as_ref(),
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
            for row in tx
                .query(
                    "UPDATE guarded_handoffs SET superseded = TRUE
                     WHERE project = $1 AND number = $2 AND ($3::text IS NULL OR head <> $3) AND NOT superseded
                     RETURNING head, message",
                    &[&project, &number, &current_head],
                )
                .map_err(storage)?
            {
                close_superseded_guarded_handoff(tx, project, number, row.get(0), row.get(1), at)?;
            }
            Ok(())
        })
    }

    fn guarded_handoff(&self, message: MessageId) -> Result<Option<GuardedHandoff>, Error> {
        guarded_in(&mut *self.lock()?, message)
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
                "UPDATE guarded_handoffs SET approved = $2 WHERE message = $1",
                &[&signed(message.0)?, &approve],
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
        self.transact(|tx| {
            // Initialize the shared Directory epoch under the same lock as Access changes.
            tx.execute(
                "INSERT INTO forge_input_epochs (issue, epoch) VALUES ('', 0) ON CONFLICT (issue) DO NOTHING",
                &[],
            ).map_err(storage)?;
            let row = tx.query_one(
                "SELECT COALESCE(SUM(epoch)::BIGINT, 0) FROM forge_input_epochs WHERE issue IN ('', $1)",
                &[&issue],
            ).map_err(storage)?;
            unsigned(row.get(0))
        })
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
            supersede_input_revisions(
                tx,
                project,
                issue,
                source,
                std::iter::once(comment).chain(earlier.iter().filter(|item| item.id != comment.id)),
                at,
            )?;
            if inboxes.is_empty() {
                return Ok(false);
            }
            let comment_id = signed(comment.id)?;
            if input_resolved(tx, issue, source, comment_id, &comment.revision)? {
                return Ok(false);
            }
            let earlier = inboxes
                .iter()
                .any(projected_input)
                .then(|| serde_json::to_string(&canonical_earlier(earlier, comment.id)))
                .transpose()
                .map_err(|why| Error::Storage(why.to_string()))?;
            let mut existing =
                input_messages(tx, issue, source, comment_id, &comment.revision, true)?;
            for (&id, message) in &mut existing {
                if let Some(earlier) = earlier.as_deref()
                    && projected_input(&message.inbox)
                    && inboxes.contains(&message.inbox)
                    && !input_scope_matches(tx, id, earlier)?
                {
                    tx.execute("UPDATE messages SET open = FALSE WHERE id = $1", &[&signed(id.0)?])
                        .map_err(storage)?;
                    message.state = jidoka_domain::message::State::Closed(None);
                    event(
                        tx, at, "input_superseded",
                        &json!({"id": id.0, "project": project, "issue": issue, "source": source,
                            "comment": comment.id, "revision": comment.revision, "reason": "coverage"}),
                    )?;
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
                tx.execute(
                    "INSERT INTO forge_input_messages (message, issue, source, comment, revision)
                     VALUES ($1, $2, $3, $4, $5)",
                    &[&signed(id.0)?, &issue, &source, &comment_id, &comment.revision],
                )
                .map_err(storage)?;
                if let Some(earlier) = earlier.as_deref()
                    && projected_input(&message.inbox)
                {
                    tx.execute(
                        "INSERT INTO forge_input_coverage (message, earlier) VALUES ($1, $2)",
                        &[&signed(id.0)?, &earlier],
                    )
                    .map_err(storage)?;
                }
                event(
                    tx, at, "message_sent",
                    &json!({"id": id.0, "kind": "input", "project": project,
                        "issue": issue, "source": source, "comment": comment.id,
                        "revision": comment.revision}),
                )?;
            }
            Ok(!after.messages().is_empty())
        })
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
            let rows = tx
                .query(
                    "SELECT f.message, f.source, f.comment, c.earlier
                     FROM forge_input_messages AS f
                     JOIN messages AS m ON m.id = f.message
                     LEFT JOIN forge_input_coverage AS c ON c.message = f.message
                     WHERE m.open AND f.issue = $1 AND starts_with(f.source, $2)",
                    &[&issue, &prefix],
                )
                .map_err(storage)?;
            let mut missing = Vec::new();
            for row in &rows {
                let (id, source, comment, earlier): (i64, &str, i64, Option<&str>) =
                    (row.get(0), row.get(1), row.get(2), row.get(3));
                let comment = unsigned(comment)?;
                if let Some(ids) = present.get(source)
                    && ids.contains(&comment)
                {
                    let Some(earlier) = earlier else {
                        continue;
                    };
                    let earlier = serde_json::from_str::<Vec<ForgeInputComment>>(earlier)
                        .map_err(|why| Error::Storage(why.to_string()))?;
                    if earlier.iter().all(|comment| ids.contains(&comment.id)) {
                        continue;
                    }
                }
                missing.push(id);
            }
            if missing.is_empty() {
                return Ok(());
            }
            let closed = tx
                .execute(
                    "UPDATE messages SET open = FALSE WHERE open AND id = ANY($1)",
                    &[&missing],
                )
                .map_err(storage)?;
            if closed != 0 {
                event(
                    tx,
                    at,
                    "input_retired",
                    &json!({"project": project, "issue": issue, "prefix": prefix, "closed": closed}),
                )?;
            }
            Ok(())
        })
    }

    fn forge_input_resolved(
        &self,
        issue: &str,
        source: &str,
        comment: &ForgeInputComment,
    ) -> Result<bool, Error> {
        input_resolved(
            &mut *self.lock()?,
            issue,
            source,
            signed(comment.id)?,
            &comment.revision,
        )
    }

    fn withdraw_forge_inputs(&self, project: &str, issue: &str, at: i64) -> Result<(), Error> {
        self.transact(|tx| {
            tx.execute(
                "INSERT INTO forge_input_epochs (issue, epoch) VALUES ($1, 1)
                 ON CONFLICT (issue) DO UPDATE SET epoch = forge_input_epochs.epoch + 1",
                &[&issue],
            )
            .map_err(storage)?;
            let placeholder = "[Forge Input withdrawn]";
            let withdrawn = tx
                .execute(
                    "UPDATE messages SET open = FALSE, body = $3, follow_ups = NULL
                     WHERE project = $1 AND (open OR body <> $3 OR follow_ups IS NOT NULL)
                       AND id IN (SELECT message FROM forge_input_messages WHERE issue = $2)",
                    &[&project, &issue, &placeholder],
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
            let ids = comments
                .iter()
                .copied()
                .map(signed)
                .collect::<Result<Vec<_>, _>>()?;
            let closed = tx
                .execute(
                    "UPDATE messages SET open = FALSE WHERE open AND id IN (
                        SELECT message FROM forge_input_messages
                        WHERE issue = $1 AND source = $2 AND comment = ANY($3)
                    )",
                    &[&issue, &source, &ids],
                )
                .map_err(storage)?;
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
            let row = tx
                .query_opt(
                    "SELECT m.project, f.issue, f.source, f.comment, f.revision, c.earlier
                 FROM forge_input_messages AS f
                 JOIN messages AS m ON m.id = f.message
                 JOIN forge_input_coverage AS c ON c.message = f.message
                 WHERE f.message = $1 AND m.inbox = 'human'",
                    &[&signed(message.0)?],
                )
                .map_err(storage)?
                .ok_or(Error::Message(MessageRefusal::NoSuchMessage))?;
            let (project, issue, source, comment, revision): (&str, &str, &str, i64, &str) =
                (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4));
            let user = authorize_actor(tx, project, actor, at)?;
            let earlier: Vec<ForgeInputComment> =
                serde_json::from_str(row.get(5)).map_err(|why| Error::Storage(why.to_string()))?;
            let covered = || {
                std::iter::once(Ok::<_, Error>((comment, revision))).chain(
                    earlier
                        .iter()
                        .map(|earlier| Ok((signed(earlier.id)?, earlier.revision.as_str()))),
                )
            };
            let mut messages = std::collections::BTreeMap::new();
            for key in covered() {
                let (comment, revision) = key?;
                messages.extend(input_messages(tx, issue, source, comment, revision, false)?);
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
            for key in covered() {
                let (comment, revision) = key?;
                tx.execute(
                    "INSERT INTO forge_input_resolutions (issue, source, comment, revision)
                     VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
                    &[&issue, &source, &comment, &revision],
                )
                .map_err(storage)?;
            }
            event(
                tx,
                at,
                "input_resolved",
                &json!({
                    "id": message.0, "project": project, "issue": issue,
                    "source": source, "comment": comment, "revision": revision,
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

fn check_input_epoch(tx: &mut Transaction<'_>, issue: &str, epoch: u64) -> Result<(), Error> {
    // At epoch zero there may be no row to lock against the first withdrawal.
    tx.execute(
        "INSERT INTO forge_input_epochs (issue, epoch) VALUES ($1, 0)
         ON CONFLICT (issue) DO NOTHING",
        &[&issue],
    )
    .map_err(storage)?;
    let rows = tx
        .query(
            "SELECT epoch FROM forge_input_epochs WHERE issue IN ('', $1) ORDER BY issue FOR SHARE",
            &[&issue],
        )
        .map_err(storage)?;
    let observed = rows.iter().try_fold(0_u64, |total, row| {
        let epoch = unsigned(row.get(0))?;
        total
            .checked_add(epoch)
            .ok_or_else(|| Error::Storage("Forge Input epoch overflow".to_owned()))
    })?;
    if observed != epoch {
        return Err(Error::StaleForgeInputSnapshot);
    }
    Ok(())
}

fn input_resolved(
    db: &mut impl GenericClient,
    issue: &str,
    source: &str,
    comment: i64,
    revision: &str,
) -> Result<bool, Error> {
    Ok(db
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM forge_input_resolutions
             WHERE issue = $1 AND source = $2 AND comment = $3 AND revision = $4)",
            &[&issue, &source, &comment, &revision],
        )
        .map_err(storage)?
        .get(0))
}

fn projected_input(inbox: &Inbox) -> bool {
    matches!(inbox, Inbox::Human | Inbox::Coordinator)
}

fn canonical_earlier(earlier: &[ForgeInputComment], latest: u64) -> Vec<&ForgeInputComment> {
    let mut earlier = earlier
        .iter()
        .filter(|comment| comment.id != latest)
        .collect::<Vec<_>>();
    earlier.sort_unstable();
    earlier.dedup();
    earlier
}

fn supersede_input_revisions<'a>(
    tx: &mut Transaction<'_>,
    project: &str,
    issue: &str,
    source: &str,
    comments: impl Iterator<Item = &'a ForgeInputComment>,
    at: i64,
) -> Result<(), Error> {
    let (comments, revisions) = comments
        .map(|comment| Ok((signed(comment.id)?, comment.revision.as_str())))
        .collect::<Result<(Vec<_>, Vec<_>), Error>>()?;
    let rows = tx
        .query(
            "WITH seen (comment, revision) AS (
                 SELECT DISTINCT * FROM unnest($3::BIGINT[], $4::TEXT[])
             ), stale (message, comment) AS (
                 SELECT DISTINCT f.message, covered.comment
                 FROM forge_input_messages AS f
                 JOIN messages AS m ON m.id = f.message
                 LEFT JOIN forge_input_coverage AS c ON c.message = f.message
                 CROSS JOIN LATERAL (
                     SELECT f.comment, f.revision
                     UNION ALL
                     SELECT id, revision FROM jsonb_to_recordset(c.earlier::JSONB)
                         AS earlier(id BIGINT, revision TEXT)
                 ) AS covered
                 WHERE m.open AND f.issue = $1 AND f.source = $2
                   AND covered.comment IN (SELECT comment FROM seen)
                   AND (covered.comment, covered.revision) NOT IN (SELECT comment, revision FROM seen)
             ), closed AS (
                 UPDATE messages SET open = FALSE
                 WHERE open AND id IN (SELECT message FROM stale)
                 RETURNING id AS message
             )
             SELECT seen.comment, seen.revision, count(*)
             FROM closed JOIN stale USING (message) JOIN seen USING (comment)
             GROUP BY seen.comment, seen.revision ORDER BY seen.comment, seen.revision",
            &[&issue, &source, &comments, &revisions],
        )
        .map_err(storage)?;
    for row in rows {
        let (comment, revision, closed): (i64, &str, i64) = (row.get(0), row.get(1), row.get(2));
        event(
            tx,
            at,
            "input_superseded",
            &json!({"project": project, "issue": issue, "source": source, "comment": comment,
                "revision": revision, "reason": "revision", "closed": closed}),
        )?;
    }
    Ok(())
}

fn input_scope_matches(
    tx: &mut Transaction<'_>,
    id: MessageId,
    earlier: &str,
) -> Result<bool, Error> {
    let row = tx
        .query_one(
            "SELECT earlier FROM forge_input_coverage WHERE message = $1",
            &[&signed(id.0)?],
        )
        .map_err(storage)?;
    Ok(row.get::<_, &str>(0) == earlier)
}

fn input_messages(
    tx: &mut Transaction<'_>,
    issue: &str,
    source: &str,
    comment: i64,
    revision: &str,
    open_only: bool,
) -> Result<std::collections::BTreeMap<MessageId, jidoka_factory_store::Message>, Error> {
    use crate::messages::{COLUMNS, decode};
    let rows = tx
        .query(
            &format!(
                "SELECT {COLUMNS} FROM messages WHERE (NOT $5 OR open) AND id IN
                (SELECT message FROM forge_input_messages
                 WHERE issue = $1 AND source = $2 AND comment = $3 AND revision = $4)"
            ),
            &[&issue, &source, &comment, &revision, &open_only],
        )
        .map_err(storage)?;
    decode(&rows)
}
