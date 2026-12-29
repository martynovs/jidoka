use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use jidoka_auth::ProjectId;
use jidoka_domain::command::{CommandId, Factory, Record, Refusal, Status, WorkerId};
use jidoka_domain::cursor::{Batch, Held};
use jidoka_domain::pipeline::{Next, Outcome, Pipeline, State as CourseState, Step, StepName};
use jidoka_factory_store::{
    Advance, Answer, Contact, CourseRow, Current, Error, Event, Findings, Issue, Key, RoleSetting,
    Store, Stored, course_scope,
};
use jidoka_factory_store::{Advertisement, AgentPin, AgentPins, ClaimTarget};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::directory;
use crate::merges::MergeClaims;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS ledgers (
    issue TEXT NOT NULL, role TEXT NOT NULL, current TEXT,
    PRIMARY KEY (issue, role)
);
CREATE TABLE IF NOT EXISTS commands (
    id INTEGER PRIMARY KEY, issue TEXT NOT NULL, role TEXT NOT NULL, worker TEXT NOT NULL, status TEXT NOT NULL, claimed_outpost TEXT
);
CREATE TABLE IF NOT EXISTS superseded (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, issue TEXT NOT NULL, role TEXT NOT NULL, worker TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS issues (
    project TEXT NOT NULL, number INTEGER NOT NULL, title TEXT NOT NULL,
    PRIMARY KEY (project, number)
);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY, kind TEXT NOT NULL, project TEXT,
    inbox TEXT NOT NULL, inbox_issue TEXT, inbox_role TEXT,
    sender TEXT, sender_issue TEXT, sender_role TEXT,
    refers INTEGER, failure INTEGER, hidden INTEGER NOT NULL,
    body TEXT NOT NULL, open INTEGER NOT NULL, replier TEXT, reply TEXT,
    head TEXT, follow_ups TEXT
);
CREATE TABLE IF NOT EXISTS people (
    id INTEGER PRIMARY KEY, forge TEXT NOT NULL, account_id TEXT NOT NULL, username TEXT NOT NULL, factory_admin INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS passkeys (
    person INTEGER NOT NULL, credential BLOB NOT NULL, PRIMARY KEY (person, credential)
);
CREATE TABLE IF NOT EXISTS passkey_records (
    credential BLOB PRIMARY KEY, record TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS invitations (
    ord INTEGER PRIMARY KEY, forge TEXT NOT NULL, username TEXT NOT NULL, expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS claimed_names (
    forge TEXT NOT NULL, username TEXT NOT NULL, PRIMARY KEY (forge, username)
);
CREATE TABLE IF NOT EXISTS grants (
    project TEXT NOT NULL, person INTEGER NOT NULL, access TEXT NOT NULL, PRIMARY KEY (project, person)
);
CREATE TABLE IF NOT EXISTS registered_outposts (
    endpoint TEXT PRIMARY KEY, owner INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS outpost_streams (
    outpost TEXT PRIMARY KEY, epoch INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS enrolments (
    id TEXT PRIMARY KEY, owner INTEGER NOT NULL, code_hash BLOB NOT NULL,
    created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
    spent_at INTEGER, cancelled_at INTEGER, expired_logged INTEGER NOT NULL DEFAULT 0,
    outpost_id TEXT
);
CREATE TABLE IF NOT EXISTS sign_ins (
    id TEXT PRIMARY KEY, person INTEGER NOT NULL, method TEXT NOT NULL, created INTEGER NOT NULL, last_seen INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS worker_placements (
    worker TEXT PRIMARY KEY, agent TEXT NOT NULL, model TEXT, effort TEXT, subscription TEXT
);
CREATE TABLE IF NOT EXISTS worker_preparations (
    worker TEXT PRIMARY KEY, command_id INTEGER NOT NULL, phase TEXT NOT NULL DEFAULT 'waiting',
    attempt TEXT, host TEXT, agent TEXT, revision INTEGER, deadline INTEGER, timed_out INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS preparation_attempts (
    worker TEXT NOT NULL, attempt TEXT NOT NULL, PRIMARY KEY (worker, attempt)
);
CREATE TABLE IF NOT EXISTS worker_heard (
    worker TEXT PRIMARY KEY, heard INTEGER NOT NULL, waiting_until INTEGER
);
CREATE TABLE IF NOT EXISTS outpost_contact (
    outpost TEXT PRIMARY KEY, at INTEGER NOT NULL, since INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS pendings (
    id TEXT PRIMARY KEY, kind TEXT NOT NULL, payload TEXT NOT NULL, expires INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS failures (
    id INTEGER PRIMARY KEY, kind TEXT NOT NULL, thing TEXT NOT NULL, name TEXT NOT NULL, outpost TEXT, seen_by TEXT,
    events INTEGER NOT NULL, standing TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS provisioning_faults (
    failure INTEGER NOT NULL, outpost TEXT NOT NULL, host TEXT NOT NULL, agent TEXT NOT NULL,
    issue TEXT NOT NULL, worktree TEXT NOT NULL, worker TEXT, file INTEGER NOT NULL, detail TEXT NOT NULL,
    PRIMARY KEY (failure, agent, issue, worktree)
);
CREATE INDEX IF NOT EXISTS provisioning_by_host ON provisioning_faults(outpost, host, agent);
CREATE TABLE IF NOT EXISTS courses (
    issue TEXT PRIMARY KEY, pipeline TEXT NOT NULL, state TEXT NOT NULL, step TEXT,
    legacy INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS course_visits (
    issue TEXT NOT NULL, position INTEGER NOT NULL, step TEXT NOT NULL, outcome TEXT NOT NULL,
    PRIMARY KEY (issue, position)
);
CREATE TABLE IF NOT EXISTS role_settings (
    scope TEXT NOT NULL, role TEXT NOT NULL, section TEXT, kind TEXT, read_only INTEGER,
    PRIMARY KEY (scope, role)
);
CREATE TABLE IF NOT EXISTS role_limits (
    scope TEXT NOT NULL, role TEXT NOT NULL, silent_after INTEGER, wait INTEGER, fast_after INTEGER, slow_after INTEGER,
    PRIMARY KEY (scope, role)
);
CREATE TABLE IF NOT EXISTS role_models (
    scope TEXT NOT NULL, role TEXT NOT NULL, model TEXT, effort TEXT, subscription TEXT, candidates TEXT,
    PRIMARY KEY (scope, role)
);
CREATE TABLE IF NOT EXISTS outpost_capabilities (
    outpost TEXT NOT NULL, host TEXT NOT NULL, kind TEXT NOT NULL, model TEXT NOT NULL, subscription TEXT NOT NULL,
    PRIMARY KEY (outpost, host, kind, model, subscription)
);
CREATE TABLE IF NOT EXISTS subscription_quotas (
    subscription TEXT PRIMARY KEY,
    utilization_pct INTEGER NOT NULL,
    quota_window TEXT NOT NULL,
    resets_at_ms INTEGER,
    cooldown_until_ms INTEGER,
    reported_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS forge_intents (
    id TEXT PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL,
    target TEXT NOT NULL,
    visible_id TEXT NOT NULL,
    body TEXT NOT NULL,
    decided_at INTEGER NOT NULL,
    completed_at INTEGER,
    retired_at INTEGER
);
CREATE TABLE IF NOT EXISTS merge_progress (
    issue TEXT PRIMARY KEY, project TEXT NOT NULL, version INTEGER NOT NULL,
    number INTEGER, intent TEXT, wait TEXT, wait_since INTEGER, finalized INTEGER NOT NULL,
    decision INTEGER, decision_subject TEXT, return_history TEXT NOT NULL DEFAULT '[]', check_head TEXT, check_since INTEGER,
    receipt INTEGER NOT NULL DEFAULT 0, legacy_head TEXT, conflict INTEGER, conflict_head TEXT,
    UNIQUE (project, number)
);
CREATE INDEX IF NOT EXISTS merge_progress_waits ON merge_progress (project, issue) WHERE NOT finalized AND wait IS NOT NULL;
CREATE TABLE IF NOT EXISTS check_handoffs (
    project TEXT NOT NULL, number INTEGER NOT NULL, head TEXT NOT NULL, check_name TEXT NOT NULL,
    message INTEGER NOT NULL REFERENCES messages (id),
    PRIMARY KEY (project, number, head, check_name)
);
CREATE TABLE IF NOT EXISTS merge_handoffs (
    issue TEXT NOT NULL, subject TEXT NOT NULL,
    message INTEGER REFERENCES messages (id),
    PRIMARY KEY (issue, subject)
);
CREATE TABLE IF NOT EXISTS guarded_handoffs (
    project TEXT NOT NULL, issue TEXT NOT NULL, number INTEGER NOT NULL, head TEXT NOT NULL,
    message INTEGER PRIMARY KEY REFERENCES messages (id), approved INTEGER NOT NULL DEFAULT 0,
    paths TEXT, superseded INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS forge_input_epochs (
    issue TEXT PRIMARY KEY, epoch INTEGER NOT NULL CHECK (typeof(epoch) = 'integer' AND epoch >= 0)
);
CREATE TABLE IF NOT EXISTS forge_input_messages (
    message INTEGER PRIMARY KEY REFERENCES messages (id),
    issue TEXT NOT NULL, source TEXT NOT NULL, comment INTEGER NOT NULL, revision TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS forge_input_comments ON forge_input_messages (issue, source, comment, revision);
CREATE TABLE IF NOT EXISTS forge_input_coverage (
    message INTEGER PRIMARY KEY REFERENCES forge_input_messages (message),
    earlier TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS forge_input_resolutions (
    issue TEXT NOT NULL, source TEXT NOT NULL, comment INTEGER NOT NULL, revision TEXT NOT NULL,
    PRIMARY KEY (issue, source, comment, revision)
);
CREATE TABLE IF NOT EXISTS accepted_heads (
    issue TEXT NOT NULL, visit INTEGER NOT NULL CHECK (visit > 0),
    sha TEXT NOT NULL, tree TEXT NOT NULL, evidence TEXT NOT NULL,
    PRIMARY KEY (issue, visit)
);
CREATE TABLE IF NOT EXISTS findings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    issue TEXT NOT NULL,
    step TEXT NOT NULL,
    role TEXT NOT NULL,
    categories TEXT NOT NULL,
    severity TEXT NOT NULL,
    location TEXT NOT NULL,
    problem TEXT NOT NULL,
    fix TEXT NOT NULL,
    blocking INTEGER NOT NULL,
    status TEXT NOT NULL,
    bounce_count INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS findings_issue_status ON findings (issue, status);
CREATE TABLE IF NOT EXISTS review_heads (
    issue TEXT NOT NULL,
    role TEXT NOT NULL,
    last_reviewed_head TEXT NOT NULL,
    base_head TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (issue, role)
);
CREATE TABLE IF NOT EXISTS post_merge_actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    issue TEXT NOT NULL,
    action TEXT NOT NULL,
    why_only_human TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS post_merge_actions_issue ON post_merge_actions (issue);
CREATE TABLE IF NOT EXISTS worker_usage (
    outpost TEXT NOT NULL,
    seq INTEGER NOT NULL,
    worker TEXT NOT NULL,
    issue TEXT NOT NULL,
    role TEXT NOT NULL,
    project TEXT NOT NULL,
    model TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cache_read_tokens INTEGER NOT NULL,
    cache_creation_tokens INTEGER NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (outpost, seq)
);
CREATE INDEX IF NOT EXISTS worker_usage_issue ON worker_usage (issue);
CREATE INDEX IF NOT EXISTS worker_usage_project ON worker_usage (project);
CREATE TABLE IF NOT EXISTS outpost_versions (
    outpost TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    build_sha TEXT,
    reported_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS update_requests (
    id TEXT PRIMARY KEY,
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    requested_by INTEGER NOT NULL,
    requested_at INTEGER NOT NULL,
    target_version TEXT,
    status TEXT NOT NULL,
    from_version TEXT,
    to_version TEXT,
    error TEXT,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS update_requests_target ON update_requests (target_kind, target_id, requested_at);
CREATE TABLE IF NOT EXISTS pipelines (
    scope TEXT NOT NULL, name TEXT NOT NULL,
    PRIMARY KEY (scope, name)
);
CREATE TABLE IF NOT EXISTS pipeline_steps (
    scope TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL, step TEXT NOT NULL, role TEXT NOT NULL, optional BOOLEAN NOT NULL,
    factory_merge INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (scope, name, position)
);
CREATE TABLE IF NOT EXISTS pipeline_routes (
    scope TEXT NOT NULL, name TEXT NOT NULL, step TEXT NOT NULL, outcome TEXT NOT NULL, next TEXT,
    PRIMARY KEY (scope, name, step, outcome)
);
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY, forge TEXT NOT NULL, url TEXT NOT NULL, repo TEXT NOT NULL, close_on_completion BOOLEAN NOT NULL,
    UNIQUE (url, repo)
);
CREATE TABLE IF NOT EXISTS project_ssh (
    project TEXT PRIMARY KEY, url TEXT NOT NULL, host_keys TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS forge_keys (
    project TEXT NOT NULL, outpost TEXT NOT NULL, public_key TEXT NOT NULL, forge_id TEXT,
    revoking BOOLEAN NOT NULL DEFAULT FALSE, PRIMARY KEY (project, outpost, public_key), UNIQUE (public_key)
);
CREATE TABLE IF NOT EXISTS project_repositories (
    id TEXT PRIMARY KEY, forge TEXT NOT NULL, url TEXT NOT NULL, repo TEXT NOT NULL
);
INSERT INTO project_repositories (id, forge, url, repo)
    SELECT id, forge, url, repo FROM projects WHERE TRUE ON CONFLICT (id) DO NOTHING;
CREATE TABLE IF NOT EXISTS sign_in_forges (
    name TEXT PRIMARY KEY, kind TEXT NOT NULL, url TEXT NOT NULL, api TEXT, client_id TEXT NOT NULL, issuer TEXT, pkce BOOLEAN NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE TABLE IF NOT EXISTS settings (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1), poll_secs INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS secrets (
    name TEXT PRIMARY KEY, key TEXT NOT NULL, wrapped BLOB NOT NULL, nonce BLOB NOT NULL, ciphertext BLOB NOT NULL, last_four TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hosts (
    outpost TEXT NOT NULL, name TEXT NOT NULL, slots INTEGER NOT NULL, faulty_since INTEGER,
    avail_ram_mb INTEGER, free_disk_mb INTEGER, cpu_load_pct INTEGER,
    PRIMARY KEY (outpost, name)
);
CREATE TABLE IF NOT EXISTS worker_hosts (
    worker TEXT PRIMARY KEY, outpost TEXT NOT NULL, host TEXT
);
CREATE TABLE IF NOT EXISTS manager_requests (
    id TEXT PRIMARY KEY, outpost TEXT NOT NULL, minutes INTEGER NOT NULL, created INTEGER NOT NULL, state TEXT NOT NULL,
    decided_by INTEGER, decided_at INTEGER, token_hash TEXT UNIQUE
);
CREATE TABLE IF NOT EXISTS manager_projects (
    request TEXT NOT NULL, project TEXT NOT NULL,
    PRIMARY KEY (request, project)
);
CREATE TABLE IF NOT EXISTS kinds (
    outpost TEXT PRIMARY KEY, names TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS pin_revision (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1), revision BIGINT NOT NULL, pins TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS advertised_pins (
    outpost TEXT PRIMARY KEY, revision BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS advertised_agents (
    outpost TEXT NOT NULL, agent TEXT NOT NULL, PRIMARY KEY (outpost, agent)
);
-- Old advertisements had no revision. Preserve running Workers, but not eligibility.
INSERT INTO worker_preparations (worker, command_id)
    SELECT c.worker, c.id FROM commands c JOIN ledgers l ON l.current = c.worker
    WHERE c.status = 'offered' AND NOT EXISTS (SELECT 1 FROM pin_revision)
    ON CONFLICT DO NOTHING;
INSERT INTO advertised_pins (outpost, revision)
    SELECT DISTINCT outpost, -1 FROM hosts WHERE NOT EXISTS (SELECT 1 FROM pin_revision)
    ON CONFLICT DO NOTHING;
DELETE FROM kinds WHERE NOT EXISTS (SELECT 1 FROM pin_revision);
DELETE FROM outpost_capabilities WHERE NOT EXISTS (SELECT 1 FROM pin_revision);
INSERT INTO pin_revision (only_row, revision, pins) VALUES (1, 0, '[]') ON CONFLICT DO NOTHING;
CREATE VIEW IF NOT EXISTS available_agents AS
    SELECT a.outpost, h.name AS host, a.agent, p.revision
    FROM advertised_agents a JOIN advertised_pins p ON p.outpost = a.outpost
    JOIN pin_revision r ON r.revision = p.revision
    JOIN hosts h ON h.outpost = a.outpost
    WHERE NOT EXISTS (SELECT 1 FROM provisioning_faults f
        WHERE f.outpost = a.outpost AND f.host = h.name AND f.agent = a.agent AND f.agent <> '')
    AND (NOT EXISTS (SELECT 1 FROM outpost_capabilities c WHERE c.outpost = a.outpost AND c.kind = a.agent)
        OR EXISTS (SELECT 1 FROM outpost_capabilities c
            WHERE c.outpost = a.outpost AND c.kind = a.agent AND c.host = h.name));
CREATE TABLE IF NOT EXISTS driven (
    outpost TEXT PRIMARY KEY, seq INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS outpost_events (
    outpost TEXT NOT NULL, seq INTEGER NOT NULL, at INTEGER NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL,
    done_accepted INTEGER NOT NULL DEFAULT 0, done_deferred INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (outpost, seq)
);
";

#[expect(
    clippy::needless_pass_by_value,
    reason = "a function path for `map_err`, which hands the error over by value"
)]
pub(crate) fn storage(error: rusqlite::Error) -> Error {
    Error::Storage(error.to_string())
}

fn text(status: Status) -> &'static str {
    match status {
        Status::Offered => "offered",
        Status::Claimed => "claimed",
        Status::Voided => "voided",
    }
}

fn status(text: &str) -> Result<Status, Error> {
    match text {
        "offered" => Ok(Status::Offered),
        "claimed" => Ok(Status::Claimed),
        "voided" => Ok(Status::Voided),
        other => Err(Error::Storage(format!("unknown status {other:?}"))),
    }
}

pub(crate) fn read_unsigned(value: i64, column: usize) -> rusqlite::Result<u64> {
    u64::try_from(value)
        .map_err(|_overflow| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

pub(crate) fn unsigned(value: i64) -> Result<u64, Error> {
    u64::try_from(value)
        .map_err(|error| Error::Storage(format!("negative number {value}: {error}")))
}

pub(crate) fn signed(value: u64) -> Result<i64, Error> {
    i64::try_from(value)
        .map_err(|error| Error::Storage(format!("number {value} out of range: {error}")))
}

/// The Factory's store in one SQLite database.
pub struct Sqlite {
    connection: Mutex<Connection>,
    pub(crate) merge_claims: MergeClaims,
}

fn ensure_column(
    connection: &Connection,
    table: &str,
    column: &str,
    sql_type: &str,
) -> Result<bool, Error> {
    let mut stmt = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(storage)?;
    let has_col = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(storage)?
        .any(|name| name.as_deref() == Ok(column));
    if !has_col {
        connection
            .execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {sql_type}"),
                [],
            )
            .map_err(storage)?;
    }
    Ok(!has_col)
}

fn allow_hostless_bindings(connection: &Connection) -> Result<(), Error> {
    let host_required = connection
        .query_row(
            "SELECT \"notnull\" FROM pragma_table_info('worker_hosts') WHERE name = 'host'",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(storage)?;
    if host_required {
        connection
            .execute_batch(
                "ALTER TABLE worker_hosts RENAME TO old_worker_hosts;
                 CREATE TABLE worker_hosts (worker TEXT PRIMARY KEY, outpost TEXT NOT NULL, host TEXT);
                 INSERT INTO worker_hosts (worker, outpost, host)
                 SELECT worker, outpost, host FROM old_worker_hosts;
                 DROP TABLE old_worker_hosts;",
            )
            .map_err(storage)?;
    }
    Ok(())
}

fn migrate_guarded_handoffs(connection: &Connection) -> Result<(), Error> {
    if ensure_column(connection, "guarded_handoffs", "paths", "TEXT")? {
        connection
            .execute_batch(
                "ALTER TABLE guarded_handoffs RENAME TO old_guarded_handoffs;
                 CREATE TABLE guarded_handoffs (
                     project TEXT NOT NULL, issue TEXT NOT NULL, number INTEGER NOT NULL, head TEXT NOT NULL,
                     message INTEGER PRIMARY KEY REFERENCES messages (id), approved INTEGER NOT NULL DEFAULT 0,
                     paths TEXT, superseded INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT INTO guarded_handoffs (project, issue, number, head, message, approved)
                 SELECT project, issue, number, head, message, approved FROM old_guarded_handoffs;
                 DROP TABLE old_guarded_handoffs;
                 UPDATE messages SET open = 0 WHERE open AND id IN (SELECT message FROM guarded_handoffs);",
            )
            .map_err(storage)?;
    }
    connection
        .execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS current_guarded_handoff
             ON guarded_handoffs (project, number, head) WHERE NOT superseded;",
        )
        .map_err(storage)
}

fn migrate_outpost_events(migration: &Connection) -> Result<(), Error> {
    for column in ["done_accepted", "done_deferred"] {
        ensure_column(
            migration,
            "outpost_events",
            column,
            "INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    migration.execute_batch(
        "CREATE INDEX IF NOT EXISTS deferred_done ON outpost_events(outpost, seq) WHERE done_deferred;"
    ).map_err(storage)
}

fn migrate_placements(migration: &Connection) -> Result<(), Error> {
    allow_hostless_bindings(migration)?;
    for column in ["model", "effort", "subscription"] {
        ensure_column(migration, "worker_placements", column, "TEXT")?;
    }
    // A Host reservation holds a slot, not a claim. Even with the original Agent
    // still available, the Role's Strategy can now prefer another Subscription.
    migration.execute_batch(
        "DROP VIEW IF EXISTS command_routes;
         CREATE VIEW command_routes AS
         SELECT c.id, c.worker, c.issue, c.role, c.status, c.claimed_outpost, b.outpost, b.host,
                COALESCE(w.agent, p.agent) AS agent,
                c.status = 'offered' OR (COALESCE(p.phase IN ('waiting', 'abandoned'), FALSE)
                    AND a.agent IS NULL) AS movable,
                CASE WHEN c.status = 'offered' AND p.phase = 'waiting' AND w.agent <> ''
                          AND (a.agent IS NULL OR instr(c.issue, '#') > 0)
                     THEN NULL ELSE COALESCE(b.outpost, c.claimed_outpost) END AS routed
         FROM commands c LEFT JOIN worker_hosts b ON b.worker = c.worker
         LEFT JOIN worker_placements w ON w.worker = c.worker
         LEFT JOIN worker_preparations p ON p.worker = c.worker
         LEFT JOIN available_agents a ON a.outpost = b.outpost AND a.host = b.host AND a.agent = w.agent;"
    ).map_err(storage)
}

impl Sqlite {
    /// A store in memory, which is gone when it is dropped.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database cannot be made.
    pub fn memory() -> Result<Self, Error> {
        Self::with(
            Connection::open_in_memory().map_err(storage)?,
            MergeClaims::Memory(Mutex::default()),
        )
    }

    /// A store in the file at `path`, made if it is not there.
    ///
    /// # Errors
    /// [`Error::Storage`] when the file cannot be opened.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let connection = Connection::open(path).map_err(storage)?;
        Self::with(connection, MergeClaims::file(path)?)
    }

    fn with(mut connection: Connection, merge_claims: MergeClaims) -> Result<Self, Error> {
        // Another process of the same user may write the file, as the commands that decide do while the Factory serves.
        connection
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")
            .map_err(storage)?;
        let migration = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        migration.execute_batch(SCHEMA).map_err(storage)?;
        ensure_column(&migration, "commands", "claimed_outpost", "TEXT")?;
        migrate_outpost_events(&migration)?;
        if ensure_column(
            &migration,
            "courses",
            "legacy",
            "INTEGER NOT NULL DEFAULT 0",
        )? {
            migration
                .execute("UPDATE courses SET legacy = 1", [])
                .map_err(storage)?;
        }
        for (table, column, sql_type) in [
            ("sign_in_forges", "enabled", "BOOLEAN NOT NULL DEFAULT TRUE"),
            ("role_settings", "read_only", "INTEGER"),
            ("messages", "head", "TEXT"),
            ("messages", "follow_ups", "TEXT"),
            (
                "pipeline_steps",
                "factory_merge",
                "INTEGER NOT NULL DEFAULT 0",
            ),
            ("forge_intents", "retired_at", "INTEGER"),
            ("merge_progress", "decision", "INTEGER"),
            ("merge_progress", "decision_subject", "TEXT"),
        ] {
            ensure_column(&migration, table, column, sql_type)?;
        }
        migrate_placements(&migration)?;
        for (column, sql_type) in [
            ("return_history", "TEXT NOT NULL DEFAULT '[]'"),
            ("check_head", "TEXT"),
            ("check_since", "INTEGER"),
            ("receipt", "INTEGER NOT NULL DEFAULT 0"),
            ("legacy_head", "TEXT"),
            ("conflict", "INTEGER"),
            ("conflict_head", "TEXT"),
        ] {
            ensure_column(&migration, "merge_progress", column, sql_type)?;
        }
        for column in ["avail_ram_mb", "free_disk_mb", "cpu_load_pct"] {
            ensure_column(&migration, "hosts", column, "INTEGER")?;
        }
        migrate_guarded_handoffs(&migration)?;
        migration.commit().map_err(storage)?;
        Ok(Self {
            connection: Mutex::new(connection),
            merge_claims,
        })
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Connection>, Error> {
        self.connection
            .lock()
            .map_err(|error| Error::Storage(format!("the connection lock is poisoned: {error}")))
    }

    /// Run `body` in one transaction: it commits when `body` succeeds and is undone when it fails.
    pub(crate) fn transact<T>(
        &self,
        body: impl FnOnce(&Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut connection = self.lock()?;
        // Immediate: it takes the write lock when it begins, so another writer is waited for (`busy_timeout`) and not refused when this one
        // reads first and writes after.
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let value = body(&transaction)?;
        transaction.commit().map_err(storage)?;
        Ok(value)
    }
}

/// The record of one issue and Role, loaded; the id of the next Command is the store's, so ids are unique across all records.
fn load(transaction: &Transaction<'_>, key: &Key) -> Result<Factory, Error> {
    let current: Option<String> = transaction
        .query_row(
            "SELECT current FROM ledgers WHERE issue = ?1 AND role = ?2",
            params![key.issue, key.role],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?
        .flatten();
    let mut statement = transaction
        .prepare("SELECT worker FROM superseded WHERE issue = ?1 AND role = ?2")
        .map_err(storage)?;
    let superseded = statement
        .query_map(params![key.issue, key.role], |row| row.get::<_, String>(0))
        .map_err(storage)?
        .map(|worker| worker.map(WorkerId).map_err(storage))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut statement = transaction
        .prepare("SELECT id, worker, status FROM commands WHERE issue = ?1 AND role = ?2")
        .map_err(storage)?;
    let rows = statement
        .query_map(params![key.issue, key.role], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(storage)?;
    let mut commands = BTreeMap::new();
    for row in rows {
        let (command, worker, standing) = row.map_err(storage)?;
        commands.insert(
            CommandId(unsigned(command)?),
            Record {
                worker: WorkerId(worker),
                status: status(&standing)?,
            },
        );
    }
    let next: i64 = transaction
        .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM commands", [], |row| {
            row.get(0)
        })
        .map_err(storage)?;
    Ok(Factory::restore(
        current.map(WorkerId),
        superseded,
        commands,
        CommandId(unsigned(next)?),
    ))
}

/// Write what a step changed, and its Event, in the caller's transaction.
fn save(
    transaction: &Transaction<'_>,
    key: &Key,
    before: &Factory,
    after: &Factory,
    event: (i64, &str, &str),
) -> Result<(), Error> {
    transaction
        .execute(
            "INSERT INTO ledgers (issue, role, current) VALUES (?1, ?2, ?3)
             ON CONFLICT (issue, role) DO UPDATE SET current = excluded.current",
            params![key.issue, key.role, after.current().map(|w| w.0.clone())],
        )
        .map_err(storage)?;
    for (command, record) in after.commands() {
        if before.commands().get(command) != Some(record) {
            transaction
                .execute(
                    "INSERT INTO commands (id, issue, role, worker, status) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (id) DO UPDATE SET status = excluded.status",
                    params![
                        signed(command.0)?,
                        key.issue,
                        key.role,
                        record.worker.0,
                        text(record.status)
                    ],
                )
                .map_err(storage)?;
            if record.status != Status::Voided {
                transaction
                    .execute(
                        "INSERT INTO worker_preparations (worker, command_id)
                     SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM pin_revision WHERE revision > 0)
                        OR EXISTS (SELECT 1 FROM advertised_pins WHERE revision >= 0)
                     ON CONFLICT (worker) DO NOTHING",
                        params![record.worker.0, signed(command.0)?],
                    )
                    .map_err(storage)?;
            }
        }
    }
    for worker in after.superseded().difference(before.superseded()) {
        transaction
            .execute(
                "INSERT INTO superseded (issue, role, worker) VALUES (?1, ?2, ?3)",
                params![key.issue, key.role, worker.0],
            )
            .map_err(storage)?;
    }
    let (at, kind, body) = event;
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![at, kind, body],
        )
        .map_err(storage)?;
    Ok(())
}

/// A Worker is the Factory's own id for one issue and Role: it is not placed under another, whatever became of it there.
fn reject_reuse(transaction: &Transaction<'_>, key: &Key, worker: &WorkerId) -> Result<(), Error> {
    let used: bool = transaction
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM commands WHERE worker = ?1 AND NOT (issue = ?2 AND role = ?3))",
            params![worker.0, key.issue, key.role],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if used {
        return Err(Error::Refused(Refusal::UsedElsewhere));
    }
    Ok(())
}

fn body(key: &Key, worker: &WorkerId, command: CommandId) -> String {
    serde_json::json!({
        "issue": key.issue,
        "role": key.role,
        "worker": worker.0,
        "command": command.0,
    })
    .to_string()
}

pub(crate) fn adopt_issue_in(
    transaction: &Transaction<'_>,
    issue: &Issue,
    role: &str,
    worker: &WorkerId,
    at: i64,
) -> Result<Option<CommandId>, Error> {
    let fresh = transaction
        .execute(
            "INSERT OR IGNORE INTO issues (project, number, title) VALUES (?1, ?2, ?3)",
            params![issue.project, signed(issue.number)?, issue.title],
        )
        .map_err(storage)?;
    if fresh == 0 {
        return Ok(None);
    }
    let body =
        serde_json::json!({"project": issue.project, "number": issue.number, "title": issue.title})
            .to_string();
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![at, "issue_registered", body],
        )
        .map_err(storage)?;
    let key = Key {
        issue: format!("{}#{}", issue.project, issue.number),
        role: role.to_owned(),
    };
    place_in(transaction, &key, worker, at).map(Some)
}

pub(crate) fn claim_routed(
    connection: &Connection,
    outpost: &str,
    issue: &str,
    routed: Option<&str>,
    claimed: bool,
) -> Result<bool, Error> {
    if let Some(routed) = routed {
        return Ok(routed == outpost);
    }
    if claimed {
        // Old unbound claims did not record their Outpost.
        return Ok(false);
    }
    match issue.rsplit_once('#') {
        Some((project, _)) => Ok(directory::directory_of(directory::load(connection)?, &[])?
            .routes(outpost, &ProjectId(project.to_owned()))),
        None => Ok(true),
    }
}

pub(crate) fn mirror_access(
    tx: &Transaction<'_>,
    outpost: &str,
    key: &Key,
) -> Result<Option<bool>, Error> {
    let Some((project, number)) = key.issue.rsplit_once('#') else {
        return Ok(None);
    };
    if number == "0" && key.role == jidoka_domain::agent::COORDINATOR {
        return Ok(None);
    }
    if !tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM project_ssh WHERE project = ?1)",
            [project],
            |row| row.get::<_, bool>(0),
        )
        .map_err(storage)?
    {
        return Ok(None);
    }
    Ok(Some(
        directory::directory_of(directory::load(tx)?, &[])?
            .routes(outpost, &ProjectId(project.to_owned())),
    ))
}

fn claim_host(
    tx: &Transaction<'_>,
    outpost: &str,
    key: &Key,
    worker: &WorkerId,
    binding: (Option<&str>, Option<&str>, bool),
    requested: (Option<jidoka_domain::agent::AgentKind>, Option<&str>, bool),
    at: i64,
) -> Result<bool, Error> {
    let (_, selected, _) = binding;
    let (kind, required, require_advertisement) = requested;
    let managed = crate::pins::managed(tx, outpost)?;
    if require_advertisement && !managed {
        return Err(Error::NoHost);
    }
    match mirror_access(tx, outpost, key)? {
        Some(false) => return Ok(false),
        None if !managed => return Ok(true),
        _ => {}
    }
    let agent = match kind {
        Some(kind) => kind.name(),
        None if require_advertisement || (managed && crate::pins::explicit(tx, outpost)?) => "",
        None => selected.unwrap_or_else(|| jidoka_domain::agent::default_kind(&key.role).name()),
    };
    bind_claim(tx, outpost, worker, binding, agent, required, at)?;
    Ok(true)
}

fn bind_claim(
    tx: &Transaction<'_>,
    outpost: &str,
    worker: &WorkerId,
    binding: (Option<&str>, Option<&str>, bool),
    agent: &str,
    required: Option<&str>,
    at: i64,
) -> Result<(), Error> {
    let (host, selected, movable) = binding;
    if selected
        .is_some_and(|prior| prior.is_empty() != agent.is_empty() || (!movable && prior != agent))
    {
        return Err(Error::NoHost);
    }
    if let Some(host) = host
        && required.is_none_or(|name| name == host)
        && crate::pins::eligible(tx, outpost, host, agent)?
    {
        if selected != Some(agent) {
            crate::fleet::record_agent(tx, worker, agent)?;
        }
        return Ok(());
    }
    if !movable || !crate::fleet::place_next_worker(tx, worker, outpost, agent, required, -1, at)? {
        return Err(Error::NoHost);
    }
    Ok(())
}

impl Store for Sqlite {
    fn place(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error> {
        self.transact(|transaction| place_in(transaction, key, &worker, at))
    }

    fn adopt_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: WorkerId,
        at: i64,
    ) -> Result<Option<CommandId>, Error> {
        self.transact(|transaction| adopt_issue_in(transaction, issue, role, &worker, at))
    }

    fn supersede(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error> {
        self.transact(|transaction| {
            let previous: Option<String> = transaction.query_row(
                "SELECT h.outpost FROM ledgers l JOIN worker_hosts h ON h.worker = l.current
                 JOIN hosts available ON available.outpost = h.outpost AND available.name = h.host
                 WHERE l.issue = ?1 AND l.role = ?2",
                params![key.issue, key.role], |row| row.get(0),
            ).optional().map_err(storage)?;
            if let Some(outpost) = previous
                && claim_routed(transaction, &outpost, &key.issue, None, false)?
            {
                transaction
                .execute(
                    "INSERT INTO worker_hosts (worker, outpost, host)
                 SELECT ?1, h.outpost, h.host FROM ledgers l JOIN worker_hosts h ON h.worker = l.current
                 WHERE l.issue = ?2 AND l.role = ?3 AND h.host IS NOT NULL
                   AND ((NOT EXISTS (SELECT 1 FROM advertised_pins p WHERE p.outpost = h.outpost)
                         AND (SELECT revision FROM pin_revision) = 0)
                       OR EXISTS (SELECT 1 FROM available_agents a JOIN worker_placements w ON a.agent = w.agent
                         WHERE w.worker = l.current AND a.outpost = h.outpost AND a.host = h.host))
                 ON CONFLICT (worker) DO NOTHING",
                    params![worker.0, key.issue, key.role],
                )
                .map_err(storage)?;
                transaction.execute(
                    "INSERT INTO worker_placements (worker, agent)
                     SELECT ?1, w.agent FROM ledgers l JOIN worker_placements w ON w.worker = l.current
                     WHERE l.issue = ?2 AND l.role = ?3 AND EXISTS (SELECT 1 FROM worker_hosts WHERE worker = ?1)
                     ON CONFLICT DO NOTHING",
                    params![worker.0, key.issue, key.role],
                ).map_err(storage)?;
            }
            supersede_in(transaction, key, &worker, at)
        })
    }

    fn current_offered(&self, outpost: &str, id: CommandId) -> Result<bool, Error> {
        let connection = self.lock()?;
        let issue = connection
            .query_row(
                "SELECT c.issue FROM commands c JOIN ledgers l ON l.current = c.worker
             WHERE c.id = ?1 AND c.status = 'offered' AND instr(c.issue, '#') > 0",
                [signed(id.0)?],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(storage)?;
        issue.map_or(Ok(false), |issue| {
            claim_routed(&connection, outpost, &issue, None, false)
        })
    }

    fn claimed_target(&self, worker: &WorkerId) -> Result<Option<ClaimTarget>, Error> {
        self.lock()?
            .query_row(
                "SELECT w.agent, w.model, w.effort, w.subscription FROM worker_placements w
             JOIN commands c ON c.worker = w.worker
             WHERE w.worker = ?1 AND w.agent <> '' AND c.status = 'claimed'",
                [&worker.0],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                    ))
                },
            )
            .optional()
            .map_err(storage)?
            .map(|(agent, model, effort, subscription)| {
                Ok(ClaimTarget {
                    kind: jidoka_domain::agent::AgentKind::from_name(&agent).ok_or_else(|| {
                        Error::Storage(format!("unknown claimed Agent kind {agent}"))
                    })?,
                    model,
                    effort,
                    subscription,
                })
            })
            .transpose()
    }

    fn claim_for(
        &self,
        outpost: &str,
        command: CommandId,
        target: Option<&ClaimTarget>,
        host: Option<&str>,
        require_advertisement: bool,
        at: i64,
    ) -> Result<Option<Answer>, Error> {
        self.transact(|transaction| {
            let id = signed(command.0)?;
            let found = transaction
                .query_row(
                    "SELECT c.issue, c.role, c.routed, c.status = 'claimed',
                            CASE WHEN c.outpost = ?2 THEN c.host END, c.agent, c.movable
                     FROM command_routes c
                     WHERE c.id = ?1 AND (c.claimed_outpost IS NULL OR c.claimed_outpost = ?2)",
                    params![id, outpost],
                    |row| {
                        Ok((
                            Key {
                                issue: row.get(0)?,
                                role: row.get(1)?,
                            },
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, bool>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, Option<String>>(5)?,
                            row.get::<_, bool>(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(storage)?;
            let Some((key, routed, claimed, hosted, selected, movable)) = found else {
                return Ok(None);
            };
            if !claim_routed(transaction, outpost, &key.issue, routed.as_deref(), claimed)? {
                return Ok(None);
            }
            let before = load(transaction, &key)?;
            let mut after = before.clone();
            let Some(claim) = after.claim(command) else {
                return Ok(None);
            };
            if claim.granted && !claim_host(transaction, outpost, &key, &claim.worker,
                (hosted.as_deref(), selected.as_deref(), movable), (target.map(|t| t.kind), host, require_advertisement), at)? {
                return Ok(None);
            }
            let kind = if claim.granted {
                "claim_granted"
            } else {
                "claim_refused"
            };
            save(
                transaction,
                &key,
                &before,
                &after,
                (at, kind, &body(&key, &claim.worker, command)),
            )?;
            if claim.granted {
                if movable && let Some(target) = target {
                    transaction.execute(
                        "INSERT INTO worker_placements (worker, agent, model, effort, subscription)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT (worker) DO UPDATE SET agent = excluded.agent, model = excluded.model,
                             effort = excluded.effort, subscription = excluded.subscription",
                        params![claim.worker.0, target.kind.name(), target.model, target.effort, target.subscription],
                    ).map_err(storage)?;
                }
                transaction
                    .execute(
                        "UPDATE commands SET claimed_outpost = ?2 WHERE id = ?1 AND claimed_outpost IS NULL",
                        params![id, outpost],
                    )
                    .map_err(storage)?;
            }
            let standing = after
                .commands()
                .get(&command)
                .map_or(Status::Offered, |record| record.status);
            Ok(Some(Answer {
                standing,
                command: Stored {
                    id: command,
                    key,
                    worker: claim.worker.clone(),
                },
                claim,
            }))
        })
    }

    fn commands_after(&self, after: u64, limit: u32) -> Result<Vec<Stored>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT id, issue, role, worker FROM commands WHERE id > ?1 ORDER BY id LIMIT ?2",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![signed(after)?, limit], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(storage)?;
        let mut stored = Vec::new();
        for row in rows {
            let (command, issue, role, worker) = row.map_err(storage)?;
            stored.push(Stored {
                id: CommandId(unsigned(command)?),
                key: Key { issue, role },
                worker: WorkerId(worker),
            });
        }
        Ok(stored)
    }

    fn superseded_after(&self, after: u64, limit: u32) -> Result<Vec<(u64, WorkerId)>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT seq, worker FROM superseded WHERE seq > ?1 ORDER BY seq LIMIT ?2")
            .map_err(storage)?;
        let rows = statement
            .query_map(params![signed(after)?, limit], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage)?;
        let mut superseded = Vec::new();
        for row in rows {
            let (seq, worker) = row.map_err(storage)?;
            superseded.push((unsigned(seq)?, WorkerId(worker)));
        }
        Ok(superseded)
    }

    fn accept_events(&self, outpost: &str, events: &[Event]) -> Result<u64, Error> {
        self.transact(|transaction| {
            let stream = crate::enrolments::active_stream(transaction, outpost)?;
            let held = held(transaction, &stream)?;
            let (Some(first), Some(last)) = (events.first(), events.last()) else {
                return Ok(held);
            };
            let consecutive = events
                .windows(2)
                .all(|pair| matches!(pair, [a, b] if a.seq.checked_add(1) == Some(b.seq)));
            if first.seq == 0 || !consecutive {
                return Err(Error::Malformed(
                    "Events are counted from 1, each one after the last".to_owned(),
                ));
            }
            let mut cursor = Held::at(held);
            if cursor.receive(Batch {
                first: first.seq,
                last: last.seq,
            }) {
                for event in events.iter().filter(|event| event.seq > held) {
                    transaction
                        .execute(
                            "INSERT INTO outpost_events (outpost, seq, at, kind, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                            params![&stream, signed(event.seq)?, event.at, event.kind, event.body],
                        )
                        .map_err(storage)?;
                    // Placement can depend on this repair before the Driver processes it.
                    if event.kind == "provisioned" {
                        crate::failures::provisioned(transaction, outpost, event)?;
                    }
                }
            }
            Ok(cursor.up_to())
        })
    }

    fn held(&self, outpost: &str) -> Result<u64, Error> {
        let connection = self.lock()?;
        let stream = crate::enrolments::active_stream(&connection, outpost)?;
        held(&connection, &stream)
    }

    fn events(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT seq, at, kind, body FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2")
            .map_err(storage)?;
        events_of(&mut statement, params![signed(after)?, limit])
    }

    fn outpost_events(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        let connection = self.lock()?;
        let stream = crate::enrolments::active_stream(&connection, outpost)?;
        let mut statement = connection
            .prepare(
                "SELECT seq, at, kind, body FROM outpost_events WHERE outpost = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            )
            .map_err(storage)?;
        events_of(&mut statement, params![stream, signed(after)?, limit])
    }

    fn defer_worker_event(&self, outpost: &str, seq: u64) -> Result<bool, Error> {
        self.transact(|tx| {
            let stream = crate::enrolments::active_stream(tx, outpost)?;
            crate::findings::drive_event(tx, &stream, signed(seq)?, true)
        })
    }

    fn deferred_worker_events(&self, outpost: &str) -> Result<Vec<Event>, Error> {
        let connection = self.lock()?;
        let stream = crate::enrolments::active_stream(&connection, outpost)?;
        let mut statement = connection.prepare(
            "SELECT seq, at, kind, body FROM outpost_events WHERE outpost = ?1 AND done_deferred ORDER BY seq",
        ).map_err(storage)?;
        events_of(&mut statement, [stream])
    }

    fn done_decision(&self, outpost: &str, seq: u64) -> Result<Option<bool>, Error> {
        let connection = self.lock()?;
        let stream = crate::enrolments::active_stream(&connection, outpost)?;
        connection
            .query_row(
                "SELECT e.done_accepted FROM outpost_events e JOIN driven d ON d.outpost = e.outpost
                 WHERE e.outpost = ?1 AND e.seq = ?2 AND e.kind = 'agent_done' AND NOT e.done_deferred AND d.seq >= e.seq",
                params![stream, signed(seq)?],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)
    }

    fn course(&self, issue: &str) -> Result<Option<CourseRow>, Error> {
        let connection = self.lock()?;
        read_course(&connection, issue)
    }

    fn active_courses(&self) -> Result<Vec<(String, CourseRow)>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT issue FROM courses WHERE state != 'completed' ORDER BY issue")
            .map_err(storage)?;
        let issues: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)?;
        drop(statement);
        let mut out = Vec::new();
        for issue in issues {
            if let Some(course) = read_course(&connection, &issue)? {
                out.push((issue, course));
            }
        }
        Ok(out)
    }

    fn worker_standing(&self, worker: &WorkerId) -> Result<Option<(Key, bool)>, Error> {
        self.lock()?
            .query_row(
                "SELECT commands.issue, commands.role, ledgers.current = ?1 FROM commands
                 LEFT JOIN ledgers ON ledgers.issue = commands.issue AND ledgers.role = commands.role
                 WHERE commands.worker = ?1 LIMIT 1",
                params![worker.0],
                |row| {
                    Ok((
                        Key {
                            issue: row.get(0)?,
                            role: row.get(1)?,
                        },
                        row.get::<_, Option<bool>>(2)?.unwrap_or(false),
                    ))
                },
            )
            .optional()
            .map_err(storage)
    }

    fn worker_outpost(&self, worker: &WorkerId) -> Result<Option<String>, Error> {
        self.lock()?
            .query_row(
                "SELECT routed FROM command_routes WHERE worker = ?1 ORDER BY id DESC LIMIT 1",
                [&worker.0],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(Option::flatten)
            .map_err(storage)
    }

    fn driven(&self, outpost: &str) -> Result<u64, Error> {
        let connection = self.lock()?;
        let stream = crate::enrolments::active_stream(&connection, outpost)?;
        let seq: Option<i64> = connection
            .query_row(
                "SELECT seq FROM driven WHERE outpost = ?1",
                params![stream],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)?;
        seq.map_or(Ok(0), unsigned)
    }

    fn record_change(&self, kind: &str, body: &str, at: i64) -> Result<(), Error> {
        self.lock()?
            .execute(
                "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
                params![at, kind, body],
            )
            .map(drop)
            .map_err(storage)
    }

    fn hear(&self, worker: &WorkerId, at: i64, waiting_until: Option<i64>) -> Result<(), Error> {
        self.lock()?
            .execute(
                "INSERT INTO worker_heard (worker, heard, waiting_until) VALUES (?1, ?2, ?3)
                 ON CONFLICT (worker) DO UPDATE SET
                    heard = MAX(heard, excluded.heard),
                    waiting_until = CASE
                        WHEN excluded.waiting_until IS NULL THEN waiting_until
                        WHEN waiting_until IS NULL THEN excluded.waiting_until
                        ELSE MAX(waiting_until, excluded.waiting_until) END",
                params![worker.0, at, waiting_until],
            )
            .map(drop)
            .map_err(storage)
    }

    fn unwait(&self, worker: &WorkerId, at: i64) -> Result<(), Error> {
        self.lock()?
            .execute(
                "INSERT INTO worker_heard (worker, heard, waiting_until) VALUES (?1, ?2, NULL)
                 ON CONFLICT (worker) DO UPDATE SET
                    heard = MAX(heard, excluded.heard),
                    waiting_until = NULL
                 WHERE waiting_until IS NOT ?3",
                params![worker.0, at, i64::MAX],
            )
            .map(drop)
            .map_err(storage)
    }

    fn prepare_worker(
        &self,
        outpost: &str,
        request: &jidoka_factory_store::Preparation<'_>,
        now: &dyn Fn() -> i64,
    ) -> Result<Option<jidoka_factory_store::PreparationDecision>, Error> {
        self.transact(|tx| crate::preparation::prepare(tx, outpost, request, now))
    }

    fn expire_preparations(&self, at: i64) -> Result<(), Error> {
        self.transact(|tx| crate::preparation::expire(tx, None, at))
    }

    fn current_workers(&self) -> Result<Vec<Current>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT ledgers.current, ledgers.issue, ledgers.role, worker_heard.heard, worker_heard.waiting_until,
                        p.timed_out, CASE WHEN p.phase IN ('preparing','authorized') THEN p.deadline END,
                        CASE WHEN p.worker IS NOT NULL THEN (
                            SELECT MIN(f.failure) FROM worker_hosts b JOIN provisioning_faults f
                              ON f.outpost = b.outpost AND f.host = b.host
                            WHERE b.worker = p.worker AND
                              ((f.agent = '' AND f.worker = p.worker)
                               OR (f.agent <> '' AND f.agent = COALESCE(w.agent, p.agent)))
                        ) END
                 FROM ledgers LEFT JOIN worker_heard ON worker_heard.worker = ledgers.current
                 LEFT JOIN worker_preparations p ON p.worker = ledgers.current AND p.phase <> 'started'
                 LEFT JOIN worker_placements w ON w.worker = ledgers.current
                 WHERE ledgers.current IS NOT NULL ORDER BY ledgers.issue, ledgers.role",
            )
            .map_err(storage)?;
        statement
            .query_map([], |row| {
                Ok(Current {
                    worker: WorkerId(row.get(0)?),
                    key: Key {
                        issue: row.get(1)?,
                        role: row.get(2)?,
                    },
                    heard: row.get(3)?,
                    waiting_until: row.get(4)?,
                    preparation: match row.get(5)? {
                        Some(timed_out) => Some(jidoka_factory_store::PreparationWait {
                            deadline: row.get(6)?,
                            timed_out,
                            failure: row
                                .get::<_, Option<i64>>(7)?
                                .map(|value| read_unsigned(value, 7))
                                .transpose()?
                                .map(jidoka_factory_store::FailureId),
                        }),
                        None => None,
                    },
                })
            })
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)
    }

    fn touch_outpost(&self, outpost: &str, at: i64, gap: i64) -> Result<(), Error> {
        self.lock()?
            .execute(
                "INSERT INTO outpost_contact (outpost, at, since) VALUES (?1, ?2, ?2)
                 ON CONFLICT (outpost) DO UPDATE SET
                    since = CASE WHEN excluded.at - at > ?3 THEN excluded.at ELSE since END,
                    at = MAX(at, excluded.at)",
                params![outpost, at, gap],
            )
            .map(drop)
            .map_err(storage)
    }

    fn outpost_contact(&self, outpost: &str) -> Result<Option<Contact>, Error> {
        self.lock()?
            .query_row(
                "SELECT at, since FROM outpost_contact WHERE outpost = ?1",
                params![outpost],
                |row| {
                    Ok(Contact {
                        at: row.get(0)?,
                        since: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(storage)
    }

    fn agent_pins(&self) -> Result<AgentPins, Error> {
        crate::pins::load(&*self.lock()?)
    }

    fn set_agent_pins(&self, pins: &[AgentPin], at: i64) -> Result<(), Error> {
        self.transact(|tx| crate::pins::replace(tx, pins, at))
    }

    fn change_settings(
        &self,
        settings: &jidoka_factory_store::Settings,
        pins: Option<&[AgentPin]>,
        body: &str,
        at: i64,
    ) -> Result<AgentPins, Error> {
        self.transact(|tx| {
            if let Some(pins) = pins {
                crate::pins::replace(tx, pins, at)?;
            }
            crate::registry::save_settings(tx, settings)?;
            tx.execute(
                "INSERT INTO events (at, kind, body) VALUES (?1, 'settings_changed', ?2)",
                params![at, body],
            )
            .map_err(storage)?;
            crate::pins::load(tx)
        })
    }

    fn advertise(&self, outpost: &str, advertisement: &Advertisement) -> Result<bool, Error> {
        self.transact(|tx| crate::pins::publish(tx, outpost, advertisement))
    }

    fn available_hosts(&self, outpost: &str, agent: &str) -> Result<Vec<String>, Error> {
        crate::pins::hosts(&*self.lock()?, outpost, Some(agent))
    }

    fn set_kinds(&self, outpost: &str, kinds: &[String]) -> Result<(), Error> {
        self.transact(|tx| crate::pins::save_kinds(tx, outpost, kinds))
    }

    fn kinds(&self, outpost: &str) -> Result<Vec<String>, Error> {
        crate::pins::kinds(&*self.lock()?, outpost)
    }

    fn issue(&self, id: &str) -> Result<Option<Issue>, Error> {
        let Some((project, number)) = id.rsplit_once('#') else {
            return Ok(None);
        };
        let Ok(number) = number.parse::<u64>() else {
            return Ok(None);
        };
        self.lock()?
            .query_row(
                "SELECT title FROM issues WHERE project = ?1 AND number = ?2",
                params![project, signed(number)?],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(storage)
            .map(|title| {
                title.map(|title| Issue {
                    project: project.to_owned(),
                    number,
                    title,
                })
            })
    }

    fn set_role_setting(
        &self,
        scope: &str,
        role: &str,
        setting: &RoleSetting,
    ) -> Result<(), Error> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(storage)?;
        if setting.section.is_none() && setting.kind.is_none() && setting.read_only.is_none() {
            transaction
                .execute(
                    "DELETE FROM role_settings WHERE scope = ?1 AND role = ?2",
                    params![scope, role],
                )
                .map_err(storage)?;
        } else {
            transaction
                .execute(
                    "INSERT INTO role_settings (scope, role, section, kind, read_only) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (scope, role) DO UPDATE SET section = excluded.section, kind = excluded.kind, read_only = excluded.read_only",
                    params![scope, role, setting.section, setting.kind, setting.read_only],
                )
                .map_err(storage)?;
        }
        if [
            setting.silent_after,
            setting.wait,
            setting.fast_after,
            setting.slow_after,
        ]
        .iter()
        .all(Option::is_none)
        {
            transaction
                .execute(
                    "DELETE FROM role_limits WHERE scope = ?1 AND role = ?2",
                    params![scope, role],
                )
                .map_err(storage)?;
        } else {
            transaction
                .execute(
                    "INSERT INTO role_limits (scope, role, silent_after, wait, fast_after, slow_after) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (scope, role) DO UPDATE SET silent_after = excluded.silent_after, wait = excluded.wait,
                         fast_after = excluded.fast_after, slow_after = excluded.slow_after",
                    params![
                        scope,
                        role,
                        setting.silent_after,
                        setting.wait,
                        setting.fast_after,
                        setting.slow_after
                    ],
                )
                .map_err(storage)?;
        }
        let candidates = crate::quotas::encode_candidates(setting.candidates.as_deref());
        if setting.model.is_none()
            && setting.effort.is_none()
            && setting.subscription.is_none()
            && candidates.is_none()
        {
            transaction
                .execute(
                    "DELETE FROM role_models WHERE scope = ?1 AND role = ?2",
                    params![scope, role],
                )
                .map_err(storage)?;
        } else {
            transaction
                .execute(
                    "INSERT INTO role_models (scope, role, model, effort, subscription, candidates) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (scope, role) DO UPDATE SET model = excluded.model, effort = excluded.effort,
                         subscription = excluded.subscription, candidates = excluded.candidates",
                    params![
                        scope,
                        role,
                        setting.model,
                        setting.effort,
                        setting.subscription,
                        candidates,
                    ],
                )
                .map_err(storage)?;
        }
        transaction.commit().map_err(storage)
    }

    fn role_setting(&self, scope: &str, role: &str) -> Result<Option<RoleSetting>, Error> {
        let connection = self.lock()?;
        let said = connection
            .query_row(
                "SELECT section, kind, read_only FROM role_settings WHERE scope = ?1 AND role = ?2",
                params![scope, role],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<bool>>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(storage)?;
        let limits = connection
            .query_row(
                "SELECT silent_after, wait, fast_after, slow_after FROM role_limits WHERE scope = ?1 AND role = ?2",
                params![scope, role],
                |row| {
                    Ok([
                        row.get::<_, Option<u32>>(0)?,
                        row.get::<_, Option<u32>>(1)?,
                        row.get::<_, Option<u32>>(2)?,
                        row.get::<_, Option<u32>>(3)?,
                    ])
                },
            )
            .optional()
            .map_err(storage)?;
        let models = connection
            .query_row(
                "SELECT model, effort, subscription, candidates FROM role_models WHERE scope = ?1 AND role = ?2",
                params![scope, role],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(storage)?;
        if said.is_none() && limits.is_none() && models.is_none() {
            return Ok(None);
        }
        let (section, kind, read_only) = said.unwrap_or_default();
        let [silent_after, wait, fast_after, slow_after] = limits.unwrap_or_default();
        let (model, effort, subscription, raw_candidates) = models.unwrap_or_default();
        Ok(Some(RoleSetting {
            section,
            kind,
            read_only,
            model,
            effort,
            subscription,
            candidates: crate::quotas::decode_candidates(raw_candidates),
            silent_after,
            wait,
            fast_after,
            slow_after,
        }))
    }

    fn set_pipeline(
        &self,
        scope: &str,
        name: &str,
        pipeline: Option<&Pipeline>,
    ) -> Result<(), Error> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(storage)?;
        write_pipeline(&transaction, scope, name, pipeline)?;
        transaction.commit().map_err(storage)
    }

    fn pipeline(&self, scope: &str, name: &str) -> Result<Option<Pipeline>, Error> {
        let connection = self.lock()?;
        read_pipeline(&connection, scope, name)
    }

    fn pipeline_names(&self, scope: &str) -> Result<Vec<String>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare("SELECT name FROM pipelines WHERE scope = ?1 ORDER BY name")
            .map_err(storage)?;
        statement
            .query_map(params![scope], |row| row.get::<_, String>(0))
            .map_err(storage)?
            .map(|name| name.map_err(storage))
            .collect()
    }

    fn advance(
        &self,
        outpost: &str,
        upto: u64,
        change: Option<&Advance>,
        at: i64,
    ) -> Result<(), Error> {
        self.advance_with_findings(outpost, upto, change, None, None, at)
            .map(drop)
    }
}

/// Write a Course and its Event, and make the Worker of the Step it stands at current, in the caller's transaction.
pub(crate) fn write_course(
    transaction: &Transaction<'_>,
    change: &Advance,
    at: i64,
) -> Result<(), Error> {
    write_course_rows(transaction, &change.issue, &change.course)?;
    if (change.course.state == CourseState::Completed
        || matches!(&change.course.state, CourseState::At(step) if change.course.definition.is_factory_merge(step)))
        && let Some((project, _)) = change.issue.rsplit_once('#')
    {
        transaction
            .execute(
                "INSERT INTO merge_progress (issue, project, version, finalized)
             VALUES (?1, ?2, 0, 0) ON CONFLICT (issue) DO NOTHING",
                params![change.issue, project],
            )
            .map_err(storage)?;
    }
    let body = serde_json::json!({
        "issue": change.issue,
        "pipeline": change.course.pipeline,
        "worker": change.next.as_ref().map(|(_, worker)| &worker.0),
    })
    .to_string();
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![at, "course_advanced", body],
        )
        .map_err(storage)?;
    if let Some((role, worker)) = &change.next {
        let key = Key {
            issue: change.issue.clone(),
            role: role.clone(),
        };
        make_current(transaction, &key, worker, at)?;
    }
    if change.close {
        close_workers(transaction, &change.issue, at)?;
    }
    if let Some(decision) = &change.decision {
        crate::messages::send_decision(transaction, &change.issue, decision, at)?;
    }
    Ok(())
}

/// Make a layer hold a Pipeline of a name, or none, in the caller's transaction: its Steps and routes are rows.
fn write_pipeline(
    transaction: &Transaction<'_>,
    scope: &str,
    name: &str,
    pipeline: Option<&Pipeline>,
) -> Result<(), Error> {
    for table in ["pipeline_routes", "pipeline_steps", "pipelines"] {
        transaction
            .execute(
                &format!("DELETE FROM {table} WHERE scope = ?1 AND name = ?2"),
                params![scope, name],
            )
            .map_err(storage)?;
    }
    let Some(pipeline) = pipeline else {
        return Ok(());
    };
    transaction
        .execute(
            "INSERT INTO pipelines (scope, name) VALUES (?1, ?2)",
            params![scope, name],
        )
        .map_err(storage)?;
    for (position, step) in pipeline.steps().enumerate() {
        let position =
            i64::try_from(position).map_err(|error| Error::Storage(error.to_string()))?;
        transaction
            .execute(
                "INSERT INTO pipeline_steps (scope, name, position, step, role, optional, factory_merge)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    scope,
                    name,
                    position,
                    step.name.0,
                    step.role,
                    step.optional,
                    step.factory_merge,
                ],
            )
            .map_err(storage)?;
        for (outcome, next) in &step.routes {
            let next = match next {
                Next::Step(target) => Some(target.0.as_str()),
                Next::End => None,
            };
            transaction
                .execute(
                    "INSERT INTO pipeline_routes (scope, name, step, outcome, next)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![scope, name, step.name.0, outcome.0, next],
                )
                .map_err(storage)?;
        }
    }
    Ok(())
}

/// The Pipeline a layer holds under a name, built again from its rows and so checked again.
fn read_pipeline(
    connection: &Connection,
    scope: &str,
    name: &str,
) -> Result<Option<Pipeline>, Error> {
    let held: Option<i64> = connection
        .query_row(
            "SELECT 1 FROM pipelines WHERE scope = ?1 AND name = ?2",
            params![scope, name],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    if held.is_none() {
        return Ok(None);
    }
    // The Steps in their order, each with its routes: a Step with none has one row, with no outcome.
    let mut statement = connection
        .prepare_cached(
            "SELECT steps.step, steps.role, steps.optional, steps.factory_merge, routes.outcome, routes.next
             FROM pipeline_steps AS steps
             LEFT JOIN pipeline_routes AS routes
               ON routes.scope = steps.scope AND routes.name = steps.name AND routes.step = steps.step
             WHERE steps.scope = ?1 AND steps.name = ?2
             ORDER BY steps.position, routes.outcome",
        )
        .map_err(storage)?;
    let rows = statement
        .query_map(params![scope, name], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(storage)?;
    let mut steps: Vec<Step> = Vec::new();
    for row in rows {
        let (step, role, optional, factory_merge, outcome, next) = row.map_err(storage)?;
        if steps.last().is_none_or(|last| last.name.0 != step) {
            steps.push(Step {
                name: StepName(step),
                role,
                optional,
                factory_merge,
                routes: BTreeMap::new(),
            });
        }
        if let (Some(outcome), Some(last)) = (outcome, steps.last_mut()) {
            last.routes.insert(
                Outcome(outcome),
                next.map_or(Next::End, |target| Next::Step(StepName(target))),
            );
        }
    }
    Pipeline::new(steps)
        .map(Some)
        .map_err(|invalid| Error::Storage(format!("a stored Pipeline is not one: {invalid:?}")))
}

/// The Course of an issue, with the Pipeline it follows, as the rows say.
fn read_course(connection: &Connection, issue: &str) -> Result<Option<CourseRow>, Error> {
    let row: Option<(String, String, Option<String>, bool)> = connection
        .query_row(
            "SELECT pipeline, state, step, legacy FROM courses WHERE issue = ?1",
            params![issue],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(storage)?;
    let Some((pipeline, state, step, legacy)) = row else {
        return Ok(None);
    };
    let state = match (state.as_str(), step) {
        ("at", Some(step)) => CourseState::At(StepName(step)),
        ("deciding", Some(step)) => CourseState::Deciding(StepName(step)),
        ("completed", None) => CourseState::Completed,
        (other, _) => {
            return Err(Error::Storage(format!(
                "a Course in a state that is not one: {other}"
            )));
        }
    };
    let mut statement = connection
        .prepare("SELECT step, outcome FROM course_visits WHERE issue = ?1 ORDER BY position")
        .map_err(storage)?;
    let visits = statement
        .query_map(params![issue], |row| {
            Ok((StepName(row.get(0)?), Outcome(row.get(1)?)))
        })
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let definition = read_pipeline(connection, &course_scope(issue), &pipeline)?
        .ok_or_else(|| Error::Storage("a Course without the Pipeline it follows".to_owned()))?;
    Ok(Some(CourseRow {
        pipeline,
        definition,
        state,
        visits,
        legacy,
    }))
}

/// Keep a Course: where it stands, its visits and the Pipeline it follows, in the caller's transaction.
fn write_course_rows(
    transaction: &Transaction<'_>,
    issue: &str,
    course: &CourseRow,
) -> Result<(), Error> {
    let (state, step) = match &course.state {
        CourseState::At(step) => ("at", Some(step.0.as_str())),
        CourseState::Deciding(step) => ("deciding", Some(step.0.as_str())),
        CourseState::Completed => ("completed", None),
    };
    transaction
        .execute(
            "INSERT INTO courses (issue, pipeline, state, step) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (issue) DO UPDATE SET pipeline = excluded.pipeline, state = excluded.state, step = excluded.step",
            params![issue, course.pipeline, state, step],
        )
        .map_err(storage)?;
    // The visits of a Course only grow, and the Pipeline it follows is the one it began with: only what is new is written.
    let kept: i64 = transaction
        .query_row(
            "SELECT COUNT(*) FROM course_visits WHERE issue = ?1",
            params![issue],
            |row| row.get(0),
        )
        .map_err(storage)?;
    let kept = usize::try_from(kept).map_err(|error| Error::Storage(error.to_string()))?;
    for (position, (step, outcome)) in course.visits.iter().enumerate().skip(kept) {
        let position =
            i64::try_from(position).map_err(|error| Error::Storage(error.to_string()))?;
        transaction
            .execute(
                "INSERT INTO course_visits (issue, position, step, outcome) VALUES (?1, ?2, ?3, ?4)",
                params![issue, position, step.0, outcome.0],
            )
            .map_err(storage)?;
    }
    let scope = course_scope(issue);
    let followed = transaction
        .query_row(
            "SELECT 1 FROM pipelines WHERE scope = ?1 AND name = ?2",
            params![scope, course.pipeline],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(storage)?;
    if followed.is_none() {
        write_pipeline(
            transaction,
            &scope,
            &course.pipeline,
            Some(&course.definition),
        )?;
    }
    Ok(())
}

/// Close the current Worker of every Role of an issue, with an Event each, in the caller's transaction.
fn close_workers(transaction: &Transaction<'_>, issue: &str, at: i64) -> Result<(), Error> {
    let mut statement = transaction
        .prepare("SELECT role FROM ledgers WHERE issue = ?1 AND current IS NOT NULL ORDER BY role")
        .map_err(storage)?;
    let roles = statement
        .query_map(params![issue], |row| row.get::<_, String>(0))
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    for role in roles {
        let key = Key {
            issue: issue.to_owned(),
            role,
        };
        let before = load(transaction, &key)?;
        let mut after = before.clone();
        let closed = before.current().cloned();
        after.close().map_err(Error::Refused)?;
        let body = serde_json::json!({
            "issue": key.issue,
            "role": key.role,
            "worker": closed.map(|worker| worker.0),
        })
        .to_string();
        save(
            transaction,
            &key,
            &before,
            &after,
            (at, "worker_closed", &body),
        )?;
    }
    Ok(())
}

fn held(connection: &Connection, outpost: &str) -> Result<u64, Error> {
    let held: i64 = connection
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM outpost_events WHERE outpost = ?1",
            params![outpost],
            |row| row.get(0),
        )
        .map_err(storage)?;
    unsigned(held)
}

fn events_of(
    statement: &mut rusqlite::Statement<'_>,
    parameters: impl rusqlite::Params,
) -> Result<Vec<Event>, Error> {
    let rows = statement
        .query_map(parameters, |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(storage)?;
    let mut events = Vec::new();
    for row in rows {
        let (seq, at, kind, body) = row.map_err(storage)?;
        events.push(Event {
            seq: unsigned(seq)?,
            at,
            kind,
            body,
        });
    }
    Ok(events)
}

/// Place the first Worker of a record, with its Event, in the caller's transaction.
fn place_in(
    transaction: &Transaction<'_>,
    key: &Key,
    worker: &WorkerId,
    at: i64,
) -> Result<CommandId, Error> {
    reject_reuse(transaction, key, worker)?;
    let before = load(transaction, key)?;
    let mut after = before.clone();
    let command = after.place(worker.clone()).map_err(Error::Refused)?;
    save(
        transaction,
        key,
        &before,
        &after,
        (at, "worker_placed", &body(key, worker, command)),
    )?;
    Ok(command)
}

pub(crate) fn supersede_in(
    transaction: &Transaction<'_>,
    key: &Key,
    worker: &WorkerId,
    at: i64,
) -> Result<CommandId, Error> {
    reject_reuse(transaction, key, worker)?;
    let before = load(transaction, key)?;
    let mut after = before.clone();
    let command = after.supersede(worker.clone()).map_err(Error::Refused)?;
    save(
        transaction,
        key,
        &before,
        &after,
        (at, "worker_superseded", &body(key, worker, command)),
    )?;
    Ok(command)
}

/// The next Step's Worker is the current one of its Role on the issue: placed, or superseding the one before it.
fn make_current(
    transaction: &Transaction<'_>,
    key: &Key,
    worker: &WorkerId,
    at: i64,
) -> Result<CommandId, Error> {
    if load(transaction, key)?.current().is_some() {
        supersede_in(transaction, key, worker, at)
    } else {
        place_in(transaction, key, worker, at)
    }
}
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn key() -> Key {
        Key {
            issue: "i1".to_owned(),
            role: "developer".to_owned(),
        }
    }

    fn storage_error<T>(result: &Result<T, Error>) -> bool {
        matches!(result, Err(Error::Storage(_)))
    }

    /// Every call, each answering whether it failed with a storage error.
    fn failures(store: &Sqlite) -> Vec<bool> {
        let worker = WorkerId("w1".to_owned());
        let event = Event {
            seq: 1,
            at: 1,
            kind: "working".to_owned(),
            body: "{}".to_owned(),
        };
        vec![
            storage_error(&store.place(&key(), worker.clone(), 1)),
            storage_error(&store.supersede(&key(), worker, 1)),
            storage_error(&store.claim("o1", CommandId(1), 1)),
            storage_error(&store.commands_after(0, 10)),
            storage_error(&store.superseded_after(0, 10)),
            storage_error(&store.accept_events("o1", &[event])),
            storage_error(&store.held("o1")),
            storage_error(&store.events(0, 10)),
            storage_error(&store.outpost_events("o1", 0, 10)),
        ]
    }

    #[test]
    fn a_missing_table_is_a_storage_error() {
        for table in [
            "ledgers",
            "superseded",
            "commands",
            "events",
            "outpost_events",
        ] {
            let store = Sqlite::memory().unwrap();
            store
                .lock()
                .unwrap()
                .execute_batch(&format!("DROP TABLE {table}"))
                .unwrap();
            assert!(failures(&store).contains(&true), "{table}");
        }
    }

    #[test]
    fn a_course_or_a_pipeline_the_rows_do_not_make_is_a_storage_error() {
        let store = Sqlite::memory().unwrap();
        store
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO courses (issue, pipeline, state, step) VALUES ('c1', 'p', 'sideways', NULL);
                 INSERT INTO courses (issue, pipeline, state, step) VALUES ('c2', 'p', 'completed', NULL);
                 INSERT INTO pipelines (scope, name) VALUES ('s', 'empty');",
            )
            .unwrap();
        // A state that is not one, a Course whose Pipeline is not held, and a Pipeline with no Step.
        assert!(storage_error(&store.course("c1")));
        assert!(storage_error(&store.course("c2")));
        assert!(storage_error(&store.pipeline("s", "empty")));
    }

    #[test]
    fn a_row_that_cannot_be_read_back_is_a_storage_error() {
        let negative = Sqlite::memory().unwrap();
        negative
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO commands (id, issue, role, worker, status) VALUES (-1, 'i1', 'developer', 'w1', 'offered')",
                [],
            )
            .unwrap();
        assert!(storage_error(&negative.place(
            &key(),
            WorkerId("w2".into()),
            1
        )));
        let unknown = Sqlite::memory().unwrap();
        unknown
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO commands (id, issue, role, worker, status) VALUES (1, 'i1', 'developer', 'w1', 'bogus')",
                [],
            )
            .unwrap();
        assert!(storage_error(&unknown.place(
            &key(),
            WorkerId("w2".into()),
            1
        )));
        let listed = Sqlite::memory().unwrap();
        listed
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO outpost_events (outpost, seq, at, kind, body) VALUES ('o1', -1, 1, 'k', '{}')",
                [],
            )
            .unwrap();
        assert!(storage_error(&listed.held("o1")));
        assert!(storage_error(&listed.outpost_events("o1", u64::MAX, 10)));
        unsigned(-1).unwrap_err();
        signed(u64::MAX).unwrap_err();
    }

    #[test]
    fn a_poisoned_lock_is_a_storage_error() {
        let store = Arc::new(Sqlite::memory().unwrap());
        let other = Arc::clone(&store);
        drop(
            std::thread::spawn(move || {
                let _guard = other.connection.lock().unwrap();
                panic!("a thread dies holding the lock");
            })
            .join(),
        );
        assert!(storage_error(&store.held("o1")));
    }

    #[test]
    fn migrated_guarded_approval_cannot_authorize_a_path_set() {
        use jidoka_factory_store::{Merges, MessageId, Messages, State};

        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection
            .execute_batch(
                "DROP TABLE guarded_handoffs;
                 CREATE TABLE guarded_handoffs (
                     project TEXT NOT NULL, issue TEXT NOT NULL, number INTEGER NOT NULL, head TEXT NOT NULL,
                     message INTEGER NOT NULL UNIQUE REFERENCES messages (id), approved INTEGER NOT NULL DEFAULT 0,
                     PRIMARY KEY (project, number, head)
                 );
                 INSERT INTO messages (id, kind, project, inbox, hidden, body, open, replier, reply, head)
                 VALUES (1, 'handoff', 'widgets', 'human', 0, 'Review Guarded paths', 0, 'person', 'Approved', 'a'),
                        (2, 'handoff', 'widgets', 'human', 0, 'Review Guarded paths', 1, NULL, NULL, 'b');
                 INSERT INTO guarded_handoffs (project, issue, number, head, message, approved)
                 VALUES ('widgets', 'widgets#1', 42, 'a', 1, 1), ('widgets', 'widgets#1', 42, 'b', 2, 0);",
            )
            .unwrap();

        let store = Sqlite::with(connection, MergeClaims::Memory(Mutex::default())).unwrap();
        let historical = store.guarded_handoff(MessageId(1)).unwrap().unwrap();
        assert_eq!(historical.paths, None);
        assert!(!historical.approved);
        assert_eq!(
            store.message(MessageId(2)).unwrap().unwrap().state,
            State::Closed(None)
        );
        let fresh = store
            .ensure_guarded_handoff(
                "widgets",
                "widgets#1",
                42,
                "a",
                &[".wrq.toml".to_owned()],
                "Review .wrq.toml",
                10,
            )
            .unwrap();
        assert_ne!(fresh.message, historical.message);
        assert!(!fresh.approved);
        assert_eq!(
            store.message(fresh.message).unwrap().unwrap().state,
            State::Open
        );
    }

    #[test]
    fn migrates_pre_read_only_role_settings_table() {
        let dir = std::env::temp_dir().join(format!("jidoka-sqlite-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE role_settings (scope TEXT NOT NULL, role TEXT NOT NULL, section TEXT, kind TEXT, PRIMARY KEY (scope, role));
             INSERT INTO role_settings (scope, role, section, kind) VALUES ('global', 'triage', 's', 'codex');",
        )
        .unwrap();
        drop(conn);

        let store = Sqlite::open(&path).unwrap();
        let found = store.role_setting("global", "triage").unwrap().unwrap();
        assert_eq!(found.kind.as_deref(), Some("codex"));
        assert_eq!(found.read_only, None);
        store
            .set_role_setting(
                "global",
                "triage",
                &RoleSetting {
                    read_only: Some(true),
                    ..found
                },
            )
            .unwrap();
        assert_eq!(
            store
                .role_setting("global", "triage")
                .unwrap()
                .unwrap()
                .read_only,
            Some(true)
        );
        drop(std::fs::remove_dir_all(&dir));
    }
}
