use std::collections::{BTreeMap, BTreeSet};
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
use postgres::{Client, GenericClient, NoTls, Transaction};

use crate::directory;

const WRITE_LOCK: &str = "SELECT pg_advisory_xact_lock(7281001)";

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS ledgers (
    issue TEXT NOT NULL, role TEXT NOT NULL, current TEXT,
    PRIMARY KEY (issue, role)
);
CREATE TABLE IF NOT EXISTS commands (
    id BIGINT PRIMARY KEY, issue TEXT NOT NULL, role TEXT NOT NULL, worker TEXT NOT NULL, status TEXT NOT NULL, claimed_outpost TEXT
);
ALTER TABLE commands ADD COLUMN IF NOT EXISTS claimed_outpost TEXT;
CREATE TABLE IF NOT EXISTS superseded (
    seq BIGINT PRIMARY KEY, issue TEXT NOT NULL, role TEXT NOT NULL, worker TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS issues (
    project TEXT NOT NULL, number BIGINT NOT NULL, title TEXT NOT NULL,
    PRIMARY KEY (project, number)
);
CREATE TABLE IF NOT EXISTS events (
    seq BIGINT PRIMARY KEY, at BIGINT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id BIGINT PRIMARY KEY, kind TEXT NOT NULL, project TEXT,
    inbox TEXT NOT NULL, inbox_issue TEXT, inbox_role TEXT,
    sender TEXT, sender_issue TEXT, sender_role TEXT,
    refers BIGINT, failure BIGINT, hidden BOOLEAN NOT NULL,
    body TEXT NOT NULL, open BOOLEAN NOT NULL, replier TEXT, reply TEXT,
    head TEXT, follow_ups TEXT
);
ALTER TABLE messages ADD COLUMN IF NOT EXISTS head TEXT;
ALTER TABLE messages ADD COLUMN IF NOT EXISTS follow_ups TEXT;
CREATE TABLE IF NOT EXISTS people (
    id BIGINT PRIMARY KEY, forge TEXT NOT NULL, account_id TEXT NOT NULL, username TEXT NOT NULL, factory_admin BOOLEAN NOT NULL
);
CREATE TABLE IF NOT EXISTS passkeys (
    person BIGINT NOT NULL, credential BYTEA NOT NULL, PRIMARY KEY (person, credential)
);
CREATE TABLE IF NOT EXISTS passkey_records (
    credential BYTEA PRIMARY KEY, record TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS invitations (
    ord BIGINT PRIMARY KEY, forge TEXT NOT NULL, username TEXT NOT NULL, expires_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS claimed_names (
    forge TEXT NOT NULL, username TEXT NOT NULL, PRIMARY KEY (forge, username)
);
CREATE TABLE IF NOT EXISTS grants (
    project TEXT NOT NULL, person BIGINT NOT NULL, access TEXT NOT NULL, PRIMARY KEY (project, person)
);
CREATE TABLE IF NOT EXISTS registered_outposts (
    endpoint TEXT PRIMARY KEY, owner BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS outpost_streams (
    outpost TEXT PRIMARY KEY, epoch BIGINT NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS enrolments (
    id TEXT PRIMARY KEY, owner BIGINT NOT NULL, code_hash BYTEA NOT NULL,
    created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL,
    spent_at BIGINT, cancelled_at BIGINT, expired_logged BOOLEAN NOT NULL DEFAULT FALSE,
    outpost_id TEXT
);
CREATE TABLE IF NOT EXISTS sign_ins (
    id TEXT PRIMARY KEY, person BIGINT NOT NULL, method TEXT NOT NULL, created BIGINT NOT NULL, last_seen BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS worker_placements (
    worker TEXT PRIMARY KEY, agent TEXT NOT NULL, model TEXT, effort TEXT, subscription TEXT
);
ALTER TABLE worker_placements ADD COLUMN IF NOT EXISTS model TEXT;
ALTER TABLE worker_placements ADD COLUMN IF NOT EXISTS effort TEXT;
ALTER TABLE worker_placements ADD COLUMN IF NOT EXISTS subscription TEXT;
CREATE TABLE IF NOT EXISTS worker_preparations (
    worker TEXT PRIMARY KEY, command_id BIGINT NOT NULL, phase TEXT NOT NULL DEFAULT 'waiting',
    attempt TEXT, host TEXT, agent TEXT, revision BIGINT, deadline BIGINT, timed_out BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE TABLE IF NOT EXISTS preparation_attempts (
    worker TEXT NOT NULL, attempt TEXT NOT NULL, PRIMARY KEY (worker, attempt)
);
CREATE TABLE IF NOT EXISTS worker_heard (
    worker TEXT PRIMARY KEY, heard BIGINT NOT NULL, waiting_until BIGINT
);
CREATE TABLE IF NOT EXISTS outpost_contact (
    outpost TEXT PRIMARY KEY, at BIGINT NOT NULL, since BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS pendings (
    id TEXT PRIMARY KEY, kind TEXT NOT NULL, payload TEXT NOT NULL, expires BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS failures (
    id BIGINT PRIMARY KEY, kind TEXT NOT NULL, thing TEXT NOT NULL, name TEXT NOT NULL, outpost TEXT, seen_by TEXT,
    events BIGINT NOT NULL, standing TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS provisioning_faults (
    failure BIGINT NOT NULL, outpost TEXT NOT NULL, host TEXT NOT NULL, agent TEXT NOT NULL,
    issue TEXT NOT NULL, worktree TEXT NOT NULL, worker TEXT, file BOOLEAN NOT NULL, detail TEXT NOT NULL,
    PRIMARY KEY (failure, agent, issue, worktree)
);
CREATE INDEX IF NOT EXISTS provisioning_by_host ON provisioning_faults(outpost, host, agent);
CREATE TABLE IF NOT EXISTS courses (
    issue TEXT PRIMARY KEY, pipeline TEXT NOT NULL, state TEXT NOT NULL, step TEXT,
    legacy BOOLEAN NOT NULL DEFAULT FALSE
);
-- Existing Courses get TRUE once; future inserts always default to FALSE.
ALTER TABLE courses ADD COLUMN IF NOT EXISTS legacy BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE courses ALTER COLUMN legacy SET DEFAULT FALSE;
CREATE TABLE IF NOT EXISTS course_visits (
    issue TEXT NOT NULL, position INTEGER NOT NULL, step TEXT NOT NULL, outcome TEXT NOT NULL,
    PRIMARY KEY (issue, position)
);
CREATE TABLE IF NOT EXISTS role_settings (
    scope TEXT NOT NULL, role TEXT NOT NULL, section TEXT, kind TEXT, read_only BOOLEAN,
    PRIMARY KEY (scope, role)
);
ALTER TABLE role_settings ADD COLUMN IF NOT EXISTS read_only BOOLEAN;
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
    resets_at_ms BIGINT,
    cooldown_until_ms BIGINT,
    reported_at_ms BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS forge_intents (
    id TEXT PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL,
    target TEXT NOT NULL,
    visible_id TEXT NOT NULL,
    body TEXT NOT NULL,
    decided_at BIGINT NOT NULL,
    completed_at BIGINT,
    retired_at BIGINT
);
ALTER TABLE forge_intents ADD COLUMN IF NOT EXISTS retired_at BIGINT;
CREATE TABLE IF NOT EXISTS merge_progress (
    issue TEXT PRIMARY KEY, project TEXT NOT NULL, version BIGINT NOT NULL,
    number BIGINT, intent TEXT, wait TEXT, wait_since BIGINT, finalized BOOLEAN NOT NULL,
    decision BIGINT, return_history TEXT NOT NULL DEFAULT '[]', check_head TEXT, check_since BIGINT,
    receipt BOOLEAN NOT NULL DEFAULT FALSE, legacy_head TEXT,
    conflict BIGINT, conflict_head TEXT,
    UNIQUE (project, number)
);
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS decision BIGINT;
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS decision_subject TEXT;
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS return_history TEXT NOT NULL DEFAULT '[]';
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS check_head TEXT;
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS check_since BIGINT;
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS receipt BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS legacy_head TEXT;
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS conflict BIGINT;
ALTER TABLE merge_progress ADD COLUMN IF NOT EXISTS conflict_head TEXT;
CREATE INDEX IF NOT EXISTS merge_progress_waits ON merge_progress (project, issue) WHERE NOT finalized AND wait IS NOT NULL;
CREATE TABLE IF NOT EXISTS check_handoffs (
    project TEXT NOT NULL, number BIGINT NOT NULL, head TEXT NOT NULL, check_name TEXT NOT NULL,
    message BIGINT NOT NULL REFERENCES messages (id),
    PRIMARY KEY (project, number, head, check_name)
);
CREATE TABLE IF NOT EXISTS merge_handoffs (
    issue TEXT NOT NULL, subject TEXT NOT NULL,
    message BIGINT REFERENCES messages (id),
    PRIMARY KEY (issue, subject)
);
CREATE TABLE IF NOT EXISTS guarded_handoffs (
    project TEXT NOT NULL, issue TEXT NOT NULL, number BIGINT NOT NULL, head TEXT NOT NULL,
    message BIGINT NOT NULL UNIQUE REFERENCES messages (id), approved BOOLEAN NOT NULL DEFAULT FALSE,
    paths TEXT[], superseded BOOLEAN NOT NULL DEFAULT FALSE
);
ALTER TABLE guarded_handoffs ADD COLUMN IF NOT EXISTS paths TEXT[];
ALTER TABLE guarded_handoffs ADD COLUMN IF NOT EXISTS superseded BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE guarded_handoffs DROP CONSTRAINT IF EXISTS guarded_handoffs_pkey;
CREATE UNIQUE INDEX IF NOT EXISTS current_guarded_handoff
    ON guarded_handoffs (project, number, head) WHERE NOT superseded;
UPDATE messages SET open = FALSE WHERE open AND id IN (
    SELECT message FROM guarded_handoffs WHERE paths IS NULL
);
CREATE TABLE IF NOT EXISTS forge_input_epochs (
    issue TEXT PRIMARY KEY, epoch BIGINT NOT NULL CHECK (epoch >= 0)
);
CREATE TABLE IF NOT EXISTS forge_input_messages (
    message BIGINT PRIMARY KEY REFERENCES messages (id),
    issue TEXT NOT NULL, source TEXT NOT NULL, comment BIGINT NOT NULL, revision TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS forge_input_comments ON forge_input_messages (issue, source, comment, revision);
CREATE TABLE IF NOT EXISTS forge_input_coverage (
    message BIGINT PRIMARY KEY REFERENCES forge_input_messages (message),
    earlier TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS forge_input_resolutions (
    issue TEXT NOT NULL, source TEXT NOT NULL, comment BIGINT NOT NULL, revision TEXT NOT NULL,
    PRIMARY KEY (issue, source, comment, revision)
);
CREATE TABLE IF NOT EXISTS accepted_heads (
    issue TEXT NOT NULL, visit BIGINT NOT NULL CHECK (visit > 0),
    sha TEXT NOT NULL, tree TEXT NOT NULL, evidence TEXT NOT NULL,
    PRIMARY KEY (issue, visit)
);
CREATE TABLE IF NOT EXISTS findings (
    id BIGSERIAL PRIMARY KEY,
    issue TEXT NOT NULL,
    step TEXT NOT NULL,
    role TEXT NOT NULL,
    categories TEXT NOT NULL,
    severity TEXT NOT NULL,
    location TEXT NOT NULL,
    problem TEXT NOT NULL,
    fix TEXT NOT NULL,
    blocking BOOLEAN NOT NULL,
    status TEXT NOT NULL,
    bounce_count INTEGER NOT NULL DEFAULT 0,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS findings_issue_status ON findings (issue, status);
CREATE TABLE IF NOT EXISTS review_heads (
    issue TEXT NOT NULL,
    role TEXT NOT NULL,
    last_reviewed_head TEXT NOT NULL,
    base_head TEXT,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (issue, role)
);
CREATE TABLE IF NOT EXISTS post_merge_actions (
    id BIGSERIAL PRIMARY KEY,
    issue TEXT NOT NULL,
    action TEXT NOT NULL,
    why_only_human TEXT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS post_merge_actions_issue ON post_merge_actions (issue);
CREATE TABLE IF NOT EXISTS worker_usage (
    outpost TEXT NOT NULL,
    seq BIGINT NOT NULL,
    worker TEXT NOT NULL,
    issue TEXT NOT NULL,
    role TEXT NOT NULL,
    project TEXT NOT NULL,
    model TEXT NOT NULL,
    input_tokens BIGINT NOT NULL,
    output_tokens BIGINT NOT NULL,
    cache_read_tokens BIGINT NOT NULL,
    cache_creation_tokens BIGINT NOT NULL,
    at BIGINT NOT NULL,
    PRIMARY KEY (outpost, seq)
);
CREATE INDEX IF NOT EXISTS worker_usage_issue ON worker_usage (issue);
CREATE INDEX IF NOT EXISTS worker_usage_project ON worker_usage (project);
CREATE TABLE IF NOT EXISTS outpost_versions (
    outpost TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    build_sha TEXT,
    reported_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS update_requests (
    id TEXT PRIMARY KEY,
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    requested_by BIGINT NOT NULL,
    requested_at BIGINT NOT NULL,
    target_version TEXT,
    status TEXT NOT NULL,
    from_version TEXT,
    to_version TEXT,
    error TEXT,
    updated_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS update_requests_target ON update_requests (target_kind, target_id, requested_at);
CREATE TABLE IF NOT EXISTS pipelines (
    scope TEXT NOT NULL, name TEXT NOT NULL,
    PRIMARY KEY (scope, name)
);
CREATE TABLE IF NOT EXISTS pipeline_steps (
    scope TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL, step TEXT NOT NULL, role TEXT NOT NULL, optional BOOLEAN NOT NULL,
    factory_merge BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (scope, name, position)
);
ALTER TABLE pipeline_steps ADD COLUMN IF NOT EXISTS factory_merge BOOLEAN NOT NULL DEFAULT FALSE;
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
    SELECT id, forge, url, repo FROM projects ON CONFLICT (id) DO NOTHING;
CREATE TABLE IF NOT EXISTS sign_in_forges (
    name TEXT PRIMARY KEY, kind TEXT NOT NULL, url TEXT NOT NULL, api TEXT, client_id TEXT NOT NULL, issuer TEXT, pkce BOOLEAN NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);
ALTER TABLE sign_in_forges ADD COLUMN IF NOT EXISTS enabled BOOLEAN NOT NULL DEFAULT TRUE;
CREATE TABLE IF NOT EXISTS settings (
    only_row INTEGER PRIMARY KEY CHECK (only_row = 1), poll_secs INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS secrets (
    name TEXT PRIMARY KEY, key TEXT NOT NULL, wrapped BYTEA NOT NULL, nonce BYTEA NOT NULL, ciphertext BYTEA NOT NULL, last_four TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS hosts (
    outpost TEXT NOT NULL, name TEXT NOT NULL, slots INTEGER NOT NULL, faulty_since BIGINT,
    avail_ram_mb BIGINT, free_disk_mb BIGINT, cpu_load_pct INTEGER,
    PRIMARY KEY (outpost, name)
);
ALTER TABLE hosts ADD COLUMN IF NOT EXISTS avail_ram_mb BIGINT;
ALTER TABLE hosts ADD COLUMN IF NOT EXISTS free_disk_mb BIGINT;
ALTER TABLE hosts ADD COLUMN IF NOT EXISTS cpu_load_pct INTEGER;
CREATE TABLE IF NOT EXISTS worker_hosts (
    worker TEXT PRIMARY KEY, outpost TEXT NOT NULL, host TEXT
);
ALTER TABLE worker_hosts ALTER COLUMN host DROP NOT NULL;
CREATE TABLE IF NOT EXISTS manager_requests (
    id TEXT PRIMARY KEY, outpost TEXT NOT NULL, minutes INTEGER NOT NULL, created BIGINT NOT NULL, state TEXT NOT NULL,
    decided_by BIGINT, decided_at BIGINT, token_hash TEXT UNIQUE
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
CREATE OR REPLACE VIEW available_agents AS
    SELECT a.outpost, h.name AS host, a.agent, p.revision
    FROM advertised_agents a JOIN advertised_pins p ON p.outpost = a.outpost
    JOIN pin_revision r ON r.revision = p.revision
    JOIN hosts h ON h.outpost = a.outpost
    WHERE NOT EXISTS (SELECT 1 FROM provisioning_faults f
        WHERE f.outpost = a.outpost AND f.host = h.name AND f.agent = a.agent AND f.agent <> '')
    AND (NOT EXISTS (SELECT 1 FROM outpost_capabilities c WHERE c.outpost = a.outpost AND c.kind = a.agent)
        OR EXISTS (SELECT 1 FROM outpost_capabilities c
            WHERE c.outpost = a.outpost AND c.kind = a.agent AND c.host = h.name));
-- A Host reservation holds a slot, not a claim. Even with the original Agent
-- still available, the Role's Strategy can now prefer another Subscription.
CREATE OR REPLACE VIEW command_routes AS
    SELECT c.id, c.worker, c.issue, c.role, c.status, c.claimed_outpost, b.outpost, b.host,
           COALESCE(w.agent, p.agent) AS agent,
           c.status = 'offered' OR (COALESCE(p.phase IN ('waiting', 'abandoned'), FALSE)
               AND a.agent IS NULL) AS movable,
           CASE WHEN c.status = 'offered' AND p.phase = 'waiting' AND w.agent <> ''
                     AND (a.agent IS NULL OR strpos(c.issue, '#') > 0)
                THEN NULL ELSE COALESCE(b.outpost, c.claimed_outpost) END AS routed
    FROM commands c LEFT JOIN worker_hosts b ON b.worker = c.worker
    LEFT JOIN worker_placements w ON w.worker = c.worker
    LEFT JOIN worker_preparations p ON p.worker = c.worker
    LEFT JOIN available_agents a ON a.outpost = b.outpost AND a.host = b.host AND a.agent = w.agent;
CREATE TABLE IF NOT EXISTS driven (
    outpost TEXT PRIMARY KEY, seq BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS outpost_events (
    outpost TEXT NOT NULL, seq BIGINT NOT NULL, at BIGINT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL,
    done_accepted BOOLEAN NOT NULL DEFAULT FALSE, done_deferred BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (outpost, seq)
);
ALTER TABLE outpost_events ADD COLUMN IF NOT EXISTS done_accepted BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE outpost_events ADD COLUMN IF NOT EXISTS done_deferred BOOLEAN NOT NULL DEFAULT FALSE;
CREATE INDEX IF NOT EXISTS deferred_done ON outpost_events(outpost, seq) WHERE done_deferred;
";

#[expect(
    clippy::needless_pass_by_value,
    reason = "a function path for `map_err`, which hands the error over by value"
)]
pub(crate) fn storage(error: postgres::Error) -> Error {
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

pub(crate) fn unsigned(value: i64) -> Result<u64, Error> {
    u64::try_from(value)
        .map_err(|error| Error::Storage(format!("negative number {value}: {error}")))
}

pub(crate) fn signed(value: u64) -> Result<i64, Error> {
    i64::try_from(value)
        .map_err(|error| Error::Storage(format!("number {value} out of range: {error}")))
}

/// The Factory's store in one Postgres schema.
pub struct Postgres {
    client: Mutex<Client>,
    url: String,
    schema: String,
}

impl Postgres {
    /// Connect to the database at `url` and use the schema `schema`, made if it is not there with its tables.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database cannot be reached or the schema made.
    pub fn connect(url: &str, schema: &str) -> Result<Self, Error> {
        if !schema
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(Error::Storage(format!("not a schema name: {schema}")));
        }
        Ok(Self {
            client: Mutex::new(open(url, schema)?),
            url: url.to_owned(),
            schema: schema.to_owned(),
        })
    }

    pub(crate) fn merge_lock_target(&self) -> (&str, &str) {
        (&self.url, &self.schema)
    }

    /// The connection, made again first if the database ended it (a restart, a failover, a proxy that dropped it): the call that found it
    /// gone failed, and the next one finds it back.
    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Client>, Error> {
        let mut client = self
            .client
            .lock()
            .map_err(|error| Error::Storage(format!("the connection lock is poisoned: {error}")))?;
        if client.is_closed() {
            *client = open(&self.url, &self.schema)?;
        }
        Ok(client)
    }

    /// Run `body` in one transaction under the advisory lock: it commits when `body` succeeds and is undone when it fails.
    pub(crate) fn transact<T>(
        &self,
        body: impl FnOnce(&mut Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut client = self.lock()?;
        let mut transaction = client.transaction().map_err(storage)?;
        transaction.execute(WRITE_LOCK, &[]).map_err(storage)?;
        let value = body(&mut transaction)?;
        transaction.commit().map_err(storage)?;
        Ok(value)
    }
}

fn load(transaction: &mut Transaction<'_>, key: &Key) -> Result<Factory, Error> {
    let current: Option<String> = transaction
        .query_opt(
            "SELECT current FROM ledgers WHERE issue = $1 AND role = $2",
            &[&key.issue, &key.role],
        )
        .map_err(storage)?
        .and_then(|row| row.get(0));
    let superseded = transaction
        .query(
            "SELECT worker FROM superseded WHERE issue = $1 AND role = $2",
            &[&key.issue, &key.role],
        )
        .map_err(storage)?
        .iter()
        .map(|row| WorkerId(row.get(0)))
        .collect::<BTreeSet<_>>();
    let mut commands = BTreeMap::new();
    for row in transaction
        .query(
            "SELECT id, worker, status FROM commands WHERE issue = $1 AND role = $2",
            &[&key.issue, &key.role],
        )
        .map_err(storage)?
    {
        commands.insert(
            CommandId(unsigned(row.get(0))?),
            Record {
                worker: WorkerId(row.get(1)),
                status: status(&row.get::<_, String>(2))?,
            },
        );
    }
    let next: i64 = transaction
        .query_one("SELECT COALESCE(MAX(id), 0) + 1 FROM commands", &[])
        .map_err(storage)?
        .get(0);
    Ok(Factory::restore(
        current.map(WorkerId),
        superseded,
        commands,
        CommandId(unsigned(next)?),
    ))
}

fn save(
    transaction: &mut Transaction<'_>,
    key: &Key,
    before: &Factory,
    after: &Factory,
    event: (i64, &str, &str),
) -> Result<(), Error> {
    let current: Option<String> = after.current().map(|worker| worker.0.clone());
    transaction
        .execute(
            "INSERT INTO ledgers (issue, role, current) VALUES ($1, $2, $3)
             ON CONFLICT (issue, role) DO UPDATE SET current = excluded.current",
            &[&key.issue, &key.role, &current],
        )
        .map_err(storage)?;
    for (command, record) in after.commands() {
        if before.commands().get(command) != Some(record) {
            transaction
                .execute(
                    "INSERT INTO commands (id, issue, role, worker, status) VALUES ($1, $2, $3, $4, $5)
                     ON CONFLICT (id) DO UPDATE SET status = excluded.status",
                    &[&signed(command.0)?, &key.issue, &key.role, &record.worker.0, &text(record.status)],
                )
                .map_err(storage)?;
            if record.status != Status::Voided {
                transaction
                    .execute(
                        "INSERT INTO worker_preparations (worker, command_id)
                     SELECT $1, $2 WHERE EXISTS (SELECT 1 FROM pin_revision WHERE revision > 0)
                        OR EXISTS (SELECT 1 FROM advertised_pins WHERE revision >= 0)
                     ON CONFLICT (worker) DO NOTHING",
                        &[&record.worker.0, &signed(command.0)?],
                    )
                    .map_err(storage)?;
            }
        }
    }
    for worker in after.superseded().difference(before.superseded()) {
        transaction
            .execute(
                "INSERT INTO superseded (seq, issue, role, worker)
                 SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM superseded",
                &[&key.issue, &key.role, &worker.0],
            )
            .map_err(storage)?;
    }
    let (at, kind, body) = event;
    transaction
        .execute(
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
            &[&at, &kind, &body],
        )
        .map_err(storage)?;
    Ok(())
}

/// A Worker is the Factory's own id for one issue and Role: it is not placed under another, whatever became of it there.
fn reject_reuse(
    transaction: &mut Transaction<'_>,
    key: &Key,
    worker: &WorkerId,
) -> Result<(), Error> {
    let used: bool = transaction
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM commands WHERE worker = $1 AND NOT (issue = $2 AND role = $3))",
            &[&worker.0, &key.issue, &key.role],
        )
        .map_err(storage)?
        .get(0);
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
    transaction: &mut Transaction<'_>,
    issue: &Issue,
    role: &str,
    worker: &WorkerId,
    at: i64,
) -> Result<Option<CommandId>, Error> {
    let fresh = transaction
        .execute(
            "INSERT INTO issues (project, number, title) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            &[&issue.project, &signed(issue.number)?, &issue.title],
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
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
            &[&at, &"issue_registered", &body],
        )
        .map_err(storage)?;
    let key = Key {
        issue: format!("{}#{}", issue.project, issue.number),
        role: role.to_owned(),
    };
    place_in(transaction, &key, worker, at).map(Some)
}

pub(crate) fn claim_routed(
    transaction: &mut impl GenericClient,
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
        Some((project, _)) => Ok(directory::directory_of(directory::load(transaction)?, &[])?
            .routes(outpost, &ProjectId(project.to_owned()))),
        None => Ok(true),
    }
}

pub(crate) fn mirror_access(
    tx: &mut Transaction<'_>,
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
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM project_ssh WHERE project = $1)",
            &[&project],
        )
        .map_err(storage)?
        .get::<_, bool>(0)
    {
        return Ok(None);
    }
    Ok(Some(
        directory::directory_of(directory::load(tx)?, &[])?
            .routes(outpost, &ProjectId(project.to_owned())),
    ))
}

fn claim_host(
    tx: &mut Transaction<'_>,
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
    tx: &mut Transaction<'_>,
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

impl Store for Postgres {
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
            let previous = transaction.query_opt(
                "SELECT h.outpost FROM ledgers l JOIN worker_hosts h ON h.worker = l.current
                 JOIN hosts available ON available.outpost = h.outpost AND available.name = h.host
                 WHERE l.issue = $1 AND l.role = $2",
                &[&key.issue, &key.role],
            ).map_err(storage)?;
            if let Some(row) = previous
                && claim_routed(transaction, row.get(0), &key.issue, None, false)?
            {
                transaction
                .execute(
                    "INSERT INTO worker_hosts (worker, outpost, host)
                 SELECT $1, h.outpost, h.host FROM ledgers l JOIN worker_hosts h ON h.worker = l.current
                 WHERE l.issue = $2 AND l.role = $3 AND h.host IS NOT NULL
                   AND ((NOT EXISTS (SELECT 1 FROM advertised_pins p WHERE p.outpost = h.outpost)
                         AND (SELECT revision FROM pin_revision) = 0)
                       OR EXISTS (SELECT 1 FROM available_agents a JOIN worker_placements w ON a.agent = w.agent
                         WHERE w.worker = l.current AND a.outpost = h.outpost AND a.host = h.host))
                 ON CONFLICT (worker) DO NOTHING",
                    &[&worker.0, &key.issue, &key.role],
                )
                .map_err(storage)?;
                transaction.execute(
                    "INSERT INTO worker_placements (worker, agent)
                     SELECT $1, w.agent FROM ledgers l JOIN worker_placements w ON w.worker = l.current
                     WHERE l.issue = $2 AND l.role = $3 AND EXISTS (SELECT 1 FROM worker_hosts WHERE worker = $1)
                     ON CONFLICT DO NOTHING",
                    &[&worker.0, &key.issue, &key.role],
                ).map_err(storage)?;
            }
            supersede_in(transaction, key, &worker, at)
        })
    }

    fn current_offered(&self, outpost: &str, id: CommandId) -> Result<bool, Error> {
        let mut client = self.lock()?;
        let issue = client
            .query_opt(
                "SELECT c.issue FROM commands c JOIN ledgers l ON l.current = c.worker
             WHERE c.id = $1 AND c.status = 'offered' AND strpos(c.issue, '#') > 0",
                &[&signed(id.0)?],
            )
            .map_err(storage)?;
        issue.map_or(Ok(false), |row| {
            claim_routed(&mut *client, outpost, row.get(0), None, false)
        })
    }

    fn claimed_target(&self, worker: &WorkerId) -> Result<Option<ClaimTarget>, Error> {
        self.lock()?
            .query_opt(
                "SELECT w.agent, w.model, w.effort, w.subscription FROM worker_placements w
             JOIN commands c ON c.worker = w.worker
             WHERE w.worker = $1 AND w.agent <> '' AND c.status = 'claimed'",
                &[&worker.0],
            )
            .map_err(storage)?
            .map(|row| {
                let agent: &str = row.get(0);
                Ok(ClaimTarget {
                    kind: jidoka_domain::agent::AgentKind::from_name(agent).ok_or_else(|| {
                        Error::Storage(format!("unknown claimed Agent kind {agent}"))
                    })?,
                    model: row.get(1),
                    effort: row.get(2),
                    subscription: row.get(3),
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
                .query_opt(
                    "SELECT c.issue, c.role, c.routed, c.status = 'claimed',
                            CASE WHEN c.outpost = $2 THEN c.host END, c.agent, c.movable
                     FROM command_routes c
                     WHERE c.id = $1 AND (c.claimed_outpost IS NULL OR c.claimed_outpost = $2)",
                    &[&id, &outpost],
                )
                .map_err(storage)?;
            let Some(found) = found else {
                return Ok(None);
            };
            let key = Key {
                issue: found.get(0),
                role: found.get(1),
            };
            if !claim_routed(transaction, outpost, &key.issue, found.get(2), found.get(3))? {
                return Ok(None);
            }
            let before = load(transaction, &key)?;
            let mut after = before.clone();
            let Some(claim) = after.claim(command) else {
                return Ok(None);
            };
            if claim.granted && !claim_host(transaction, outpost, &key, &claim.worker,
                (found.get(4), found.get(5), found.get(6)), (target.map(|t| t.kind), host, require_advertisement), at)? {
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
                if found.get::<_, bool>(6) && let Some(target) = target {
                    transaction.execute(
                        "INSERT INTO worker_placements (worker, agent, model, effort, subscription)
                         VALUES ($1, $2, $3, $4, $5)
                         ON CONFLICT (worker) DO UPDATE SET agent = excluded.agent, model = excluded.model,
                             effort = excluded.effort, subscription = excluded.subscription",
                        &[&claim.worker.0, &target.kind.name(), &target.model, &target.effort, &target.subscription],
                    ).map_err(storage)?;
                }
                transaction
                    .execute(
                        "UPDATE commands SET claimed_outpost = $2 WHERE id = $1 AND claimed_outpost IS NULL",
                        &[&id, &outpost],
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
        let mut client = self.lock()?;
        client
            .query(
                "SELECT id, issue, role, worker FROM commands WHERE id > $1 ORDER BY id LIMIT $2",
                &[&signed(after)?, &i64::from(limit)],
            )
            .map_err(storage)?
            .iter()
            .map(|row| {
                Ok(Stored {
                    id: CommandId(unsigned(row.get(0))?),
                    key: Key {
                        issue: row.get(1),
                        role: row.get(2),
                    },
                    worker: WorkerId(row.get(3)),
                })
            })
            .collect()
    }

    fn superseded_after(&self, after: u64, limit: u32) -> Result<Vec<(u64, WorkerId)>, Error> {
        let mut client = self.lock()?;
        client
            .query(
                "SELECT seq, worker FROM superseded WHERE seq > $1 ORDER BY seq LIMIT $2",
                &[&signed(after)?, &i64::from(limit)],
            )
            .map_err(storage)?
            .iter()
            .map(|row| Ok((unsigned(row.get(0))?, WorkerId(row.get(1)))))
            .collect()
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
                            "INSERT INTO outpost_events (outpost, seq, at, kind, body) VALUES ($1, $2, $3, $4, $5)",
                            &[&stream, &signed(event.seq)?, &event.at, &event.kind, &event.body],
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
        self.transact(|transaction| {
            let stream = crate::enrolments::active_stream(transaction, outpost)?;
            held(transaction, &stream)
        })
    }

    fn events(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        let mut client = self.lock()?;
        let rows = client
            .query(
                "SELECT seq, at, kind, body FROM events WHERE seq > $1 ORDER BY seq LIMIT $2",
                &[&signed(after)?, &i64::from(limit)],
            )
            .map_err(storage)?;
        events_of(&rows)
    }

    fn outpost_events(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        let mut client = self.lock()?;
        let stream = crate::enrolments::active_stream(&mut *client, outpost)?;
        let rows = client
            .query(
                "SELECT seq, at, kind, body FROM outpost_events WHERE outpost = $1 AND seq > $2 ORDER BY seq LIMIT $3",
                &[&stream, &signed(after)?, &i64::from(limit)],
            )
            .map_err(storage)?;
        events_of(&rows)
    }

    fn defer_worker_event(&self, outpost: &str, seq: u64) -> Result<bool, Error> {
        self.transact(|tx| {
            let stream = crate::enrolments::active_stream(tx, outpost)?;
            crate::findings::drive_event(tx, &stream, signed(seq)?, true)
        })
    }

    fn deferred_worker_events(&self, outpost: &str) -> Result<Vec<Event>, Error> {
        let mut client = self.lock()?;
        let stream = crate::enrolments::active_stream(&mut *client, outpost)?;
        let rows = client.query(
            "SELECT seq, at, kind, body FROM outpost_events WHERE outpost = $1 AND done_deferred ORDER BY seq",
            &[&stream],
        ).map_err(storage)?;
        events_of(&rows)
    }

    fn done_decision(&self, outpost: &str, seq: u64) -> Result<Option<bool>, Error> {
        let mut client = self.lock()?;
        let stream = crate::enrolments::active_stream(&mut *client, outpost)?;
        let row = client
            .query_opt(
                "SELECT e.done_accepted FROM outpost_events e JOIN driven d ON d.outpost = e.outpost
                 WHERE e.outpost = $1 AND e.seq = $2 AND e.kind = 'agent_done' AND NOT e.done_deferred AND d.seq >= e.seq",
                &[&stream, &signed(seq)?],
            )
            .map_err(storage)?;
        Ok(row.map(|row| row.get(0)))
    }

    fn course(&self, issue: &str) -> Result<Option<CourseRow>, Error> {
        read_course(&mut *self.lock()?, issue)
    }

    fn active_courses(&self) -> Result<Vec<(String, CourseRow)>, Error> {
        let mut client = self.lock()?;
        let issues: Vec<String> = client
            .query(
                "SELECT issue FROM courses WHERE state != 'completed' ORDER BY issue",
                &[],
            )
            .map_err(storage)?
            .iter()
            .map(|row| row.get(0))
            .collect();
        let mut out = Vec::new();
        for issue in issues {
            if let Some(course) = read_course(&mut *client, &issue)? {
                out.push((issue, course));
            }
        }
        Ok(out)
    }

    fn worker_standing(&self, worker: &WorkerId) -> Result<Option<(Key, bool)>, Error> {
        let mut client = self.lock()?;
        let row = client
            .query_opt(
                "SELECT commands.issue, commands.role, COALESCE(ledgers.current = $1, FALSE) FROM commands
                 LEFT JOIN ledgers ON ledgers.issue = commands.issue AND ledgers.role = commands.role
                 WHERE commands.worker = $1 LIMIT 1",
                &[&worker.0],
            )
            .map_err(storage)?;
        Ok(row.map(|row| {
            (
                Key {
                    issue: row.get(0),
                    role: row.get(1),
                },
                row.get(2),
            )
        }))
    }

    fn worker_outpost(&self, worker: &WorkerId) -> Result<Option<String>, Error> {
        Ok(self
            .lock()?
            .query_opt(
                "SELECT routed FROM command_routes WHERE worker = $1 ORDER BY id DESC LIMIT 1",
                &[&worker.0],
            )
            .map_err(storage)?
            .and_then(|row| row.get(0)))
    }

    fn driven(&self, outpost: &str) -> Result<u64, Error> {
        let mut client = self.lock()?;
        let stream = crate::enrolments::active_stream(&mut *client, outpost)?;
        let row = client
            .query_opt("SELECT seq FROM driven WHERE outpost = $1", &[&stream])
            .map_err(storage)?;
        row.map_or(Ok(0), |row| unsigned(row.get(0)))
    }

    fn record_change(&self, kind: &str, body: &str, at: i64) -> Result<(), Error> {
        self.transact(|transaction| {
            transaction
                .execute(
                    "INSERT INTO events (seq, at, kind, body)
                     SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
                    &[&at, &kind, &body],
                )
                .map(drop)
                .map_err(storage)
        })
    }

    fn hear(&self, worker: &WorkerId, at: i64, waiting_until: Option<i64>) -> Result<(), Error> {
        self.lock()?
            .execute(
                "INSERT INTO worker_heard (worker, heard, waiting_until) VALUES ($1, $2, $3)
                 ON CONFLICT (worker) DO UPDATE SET
                    heard = GREATEST(worker_heard.heard, excluded.heard),
                    waiting_until = GREATEST(worker_heard.waiting_until, excluded.waiting_until)",
                &[&worker.0, &at, &waiting_until],
            )
            .map(drop)
            .map_err(storage)
    }

    fn unwait(&self, worker: &WorkerId, at: i64) -> Result<(), Error> {
        self.transact(|tx| {
            tx.execute(
                "INSERT INTO worker_heard (worker, heard, waiting_until) VALUES ($1, $2, NULL)
                 ON CONFLICT (worker) DO UPDATE SET
                    heard = GREATEST(worker_heard.heard, excluded.heard),
                    waiting_until = NULL
                 WHERE worker_heard.waiting_until IS DISTINCT FROM $3",
                &[&worker.0, &at, &i64::MAX],
            )
            .map(drop)
            .map_err(storage)
        })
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
        let rows = self
            .lock()?
            .query(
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
                &[],
            )
            .map_err(storage)?;
        rows.iter()
            .map(|row| {
                let failure = row
                    .get::<_, Option<i64>>(7)
                    .map(unsigned)
                    .transpose()?
                    .map(jidoka_factory_store::FailureId);
                Ok(Current {
                    worker: WorkerId(row.get(0)),
                    key: Key {
                        issue: row.get(1),
                        role: row.get(2),
                    },
                    heard: row.get(3),
                    waiting_until: row.get(4),
                    preparation: row.get::<_, Option<bool>>(5).map(|timed_out| {
                        jidoka_factory_store::PreparationWait {
                            deadline: row.get(6),
                            timed_out,
                            failure,
                        }
                    }),
                })
            })
            .collect()
    }

    fn touch_outpost(&self, outpost: &str, at: i64, gap: i64) -> Result<(), Error> {
        self.lock()?
            .execute(
                "INSERT INTO outpost_contact (outpost, at, since) VALUES ($1, $2, $2)
                 ON CONFLICT (outpost) DO UPDATE SET
                    since = CASE WHEN excluded.at - outpost_contact.at > $3 THEN excluded.at ELSE outpost_contact.since END,
                    at = GREATEST(outpost_contact.at, excluded.at)",
                &[&outpost, &at, &gap],
            )
            .map(drop)
            .map_err(storage)
    }

    fn outpost_contact(&self, outpost: &str) -> Result<Option<Contact>, Error> {
        Ok(self
            .lock()?
            .query_opt(
                "SELECT at, since FROM outpost_contact WHERE outpost = $1",
                &[&outpost],
            )
            .map_err(storage)?
            .map(|row| Contact {
                at: row.get(0),
                since: row.get(1),
            }))
    }

    fn agent_pins(&self) -> Result<AgentPins, Error> {
        crate::pins::load(&mut *self.lock()?)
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
                "INSERT INTO events (seq, at, kind, body)
                SELECT COALESCE(MAX(seq), 0) + 1, $1, 'settings_changed', $2 FROM events",
                &[&at, &body],
            )
            .map_err(storage)?;
            crate::pins::load(tx)
        })
    }

    fn advertise(&self, outpost: &str, advertisement: &Advertisement) -> Result<bool, Error> {
        self.transact(|tx| crate::pins::publish(tx, outpost, advertisement))
    }

    fn available_hosts(&self, outpost: &str, agent: &str) -> Result<Vec<String>, Error> {
        crate::pins::hosts(&mut *self.lock()?, outpost, Some(agent))
    }

    fn set_kinds(&self, outpost: &str, kinds: &[String]) -> Result<(), Error> {
        self.transact(|tx| crate::pins::save_kinds(tx, outpost, kinds))
    }

    fn kinds(&self, outpost: &str) -> Result<Vec<String>, Error> {
        crate::pins::kinds(&mut *self.lock()?, outpost)
    }

    fn issue(&self, id: &str) -> Result<Option<Issue>, Error> {
        let Some((project, number)) = id.rsplit_once('#') else {
            return Ok(None);
        };
        let Ok(number) = number.parse::<u64>() else {
            return Ok(None);
        };
        let row = self
            .lock()?
            .query_opt(
                "SELECT title FROM issues WHERE project = $1 AND number = $2",
                &[&project, &signed(number)?],
            )
            .map_err(storage)?;
        Ok(row.map(|row| Issue {
            project: project.to_owned(),
            number,
            title: row.get(0),
        }))
    }

    fn set_role_setting(
        &self,
        scope: &str,
        role: &str,
        setting: &RoleSetting,
    ) -> Result<(), Error> {
        let narrow = |minutes: Option<u32>| {
            minutes
                .map(i32::try_from)
                .transpose()
                .map_err(|error| Error::Storage(error.to_string()))
        };
        let limits = [
            narrow(setting.silent_after)?,
            narrow(setting.wait)?,
            narrow(setting.fast_after)?,
            narrow(setting.slow_after)?,
        ];
        let mut client = self.lock()?;
        let mut transaction = client.transaction().map_err(storage)?;
        if setting.section.is_none() && setting.kind.is_none() && setting.read_only.is_none() {
            transaction
                .execute(
                    "DELETE FROM role_settings WHERE scope = $1 AND role = $2",
                    &[&scope, &role],
                )
                .map_err(storage)?;
        } else {
            transaction
                .execute(
                    "INSERT INTO role_settings (scope, role, section, kind, read_only) VALUES ($1, $2, $3, $4, $5)
                     ON CONFLICT (scope, role) DO UPDATE SET section = excluded.section, kind = excluded.kind, read_only = excluded.read_only",
                    &[&scope, &role, &setting.section, &setting.kind, &setting.read_only],
                )
                .map_err(storage)?;
        }
        if limits.iter().all(Option::is_none) {
            transaction
                .execute(
                    "DELETE FROM role_limits WHERE scope = $1 AND role = $2",
                    &[&scope, &role],
                )
                .map_err(storage)?;
        } else {
            transaction
                .execute(
                    "INSERT INTO role_limits (scope, role, silent_after, wait, fast_after, slow_after) VALUES ($1, $2, $3, $4, $5, $6)
                     ON CONFLICT (scope, role) DO UPDATE SET silent_after = excluded.silent_after, wait = excluded.wait,
                         fast_after = excluded.fast_after, slow_after = excluded.slow_after",
                    &[&scope, &role, &limits[0], &limits[1], &limits[2], &limits[3]],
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
                    "DELETE FROM role_models WHERE scope = $1 AND role = $2",
                    &[&scope, &role],
                )
                .map_err(storage)?;
        } else {
            transaction
                .execute(
                    "INSERT INTO role_models (scope, role, model, effort, subscription, candidates) VALUES ($1, $2, $3, $4, $5, $6)
                     ON CONFLICT (scope, role) DO UPDATE SET model = excluded.model, effort = excluded.effort,
                         subscription = excluded.subscription, candidates = excluded.candidates",
                    &[
                        &scope,
                        &role,
                        &setting.model,
                        &setting.effort,
                        &setting.subscription,
                        &candidates,
                    ],
                )
                .map_err(storage)?;
        }
        transaction.commit().map_err(storage)
    }

    fn role_setting(&self, scope: &str, role: &str) -> Result<Option<RoleSetting>, Error> {
        let mut client = self.lock()?;
        let said = client
            .query_opt(
                "SELECT section, kind, read_only FROM role_settings WHERE scope = $1 AND role = $2",
                &[&scope, &role],
            )
            .map_err(storage)?
            .map(|row| {
                (
                    row.get::<_, Option<String>>(0),
                    row.get::<_, Option<String>>(1),
                    row.get::<_, Option<bool>>(2),
                )
            });
        let limits = client
            .query_opt(
                "SELECT silent_after, wait, fast_after, slow_after FROM role_limits WHERE scope = $1 AND role = $2",
                &[&scope, &role],
            )
            .map_err(storage)?
            .map(|row| {
                [0, 1, 2, 3].map(|column| row.get::<_, Option<i32>>(column))
            });
        let models = client
            .query_opt(
                "SELECT model, effort, subscription, candidates FROM role_models WHERE scope = $1 AND role = $2",
                &[&scope, &role],
            )
            .map_err(storage)?
            .map(|row| {
                (
                    row.get::<_, Option<String>>(0),
                    row.get::<_, Option<String>>(1),
                    row.get::<_, Option<String>>(2),
                    row.get::<_, Option<String>>(3),
                )
            });
        if said.is_none() && limits.is_none() && models.is_none() {
            return Ok(None);
        }
        let widen = |minutes: Option<i32>| {
            minutes
                .map(u32::try_from)
                .transpose()
                .map_err(|error| Error::Storage(error.to_string()))
        };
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
            silent_after: widen(silent_after)?,
            wait: widen(wait)?,
            fast_after: widen(fast_after)?,
            slow_after: widen(slow_after)?,
        }))
    }

    fn set_pipeline(
        &self,
        scope: &str,
        name: &str,
        pipeline: Option<&Pipeline>,
    ) -> Result<(), Error> {
        self.transact(|transaction| write_pipeline(transaction, scope, name, pipeline))
    }

    fn pipeline(&self, scope: &str, name: &str) -> Result<Option<Pipeline>, Error> {
        read_pipeline(&mut *self.lock()?, scope, name)
    }

    fn pipeline_names(&self, scope: &str) -> Result<Vec<String>, Error> {
        let mut client = self.lock()?;
        Ok(client
            .query(
                "SELECT name FROM pipelines WHERE scope = $1 ORDER BY name",
                &[&scope],
            )
            .map_err(storage)?
            .iter()
            .map(|row| row.get(0))
            .collect())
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
    transaction: &mut Transaction<'_>,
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
             VALUES ($1, $2, 0, FALSE) ON CONFLICT (issue) DO NOTHING",
                &[&change.issue, &project],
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
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
            &[&at, &"course_advanced", &body],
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

/// Make a layer hold a Pipeline of a name, or none: its Steps and routes are rows.
fn write_pipeline(
    client: &mut impl GenericClient,
    scope: &str,
    name: &str,
    pipeline: Option<&Pipeline>,
) -> Result<(), Error> {
    for table in ["pipeline_routes", "pipeline_steps", "pipelines"] {
        client
            .execute(
                &format!("DELETE FROM {table} WHERE scope = $1 AND name = $2"),
                &[&scope, &name],
            )
            .map_err(storage)?;
    }
    let Some(pipeline) = pipeline else {
        return Ok(());
    };
    client
        .execute(
            "INSERT INTO pipelines (scope, name) VALUES ($1, $2)",
            &[&scope, &name],
        )
        .map_err(storage)?;
    for (position, step) in pipeline.steps().enumerate() {
        let position = i32::try_from(position)
            .map_err(|error| Error::Storage(format!("a Pipeline has too many steps: {error}")))?;
        client
            .execute(
                "INSERT INTO pipeline_steps (scope, name, position, step, role, optional, factory_merge)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
                &[
                    &scope,
                    &name,
                    &position,
                    &step.name.0,
                    &step.role,
                    &step.optional,
                    &step.factory_merge,
                ],
            )
            .map_err(storage)?;
        for (outcome, next) in &step.routes {
            let next = match next {
                Next::Step(target) => Some(target.0.as_str()),
                Next::End => None,
            };
            client
                .execute(
                    "INSERT INTO pipeline_routes (scope, name, step, outcome, next)
                     VALUES ($1, $2, $3, $4, $5)",
                    &[&scope, &name, &step.name.0, &outcome.0, &next],
                )
                .map_err(storage)?;
        }
    }
    Ok(())
}

/// The Pipeline a layer holds under a name, built again from its rows and so checked again.
fn read_pipeline(
    client: &mut impl GenericClient,
    scope: &str,
    name: &str,
) -> Result<Option<Pipeline>, Error> {
    let held = client
        .query_opt(
            "SELECT 1 FROM pipelines WHERE scope = $1 AND name = $2",
            &[&scope, &name],
        )
        .map_err(storage)?;
    if held.is_none() {
        return Ok(None);
    }
    // The Steps in their order, each with its routes: a Step with none has one row, with no outcome.
    let rows = client
        .query(
            "SELECT steps.step, steps.role, steps.optional, steps.factory_merge, routes.outcome, routes.next
             FROM pipeline_steps AS steps
             LEFT JOIN pipeline_routes AS routes
               ON routes.scope = steps.scope AND routes.name = steps.name AND routes.step = steps.step
             WHERE steps.scope = $1 AND steps.name = $2
             ORDER BY steps.position, routes.outcome",
            &[&scope, &name],
        )
        .map_err(storage)?;
    let mut steps: Vec<Step> = Vec::new();
    for row in &rows {
        let step: String = row.get(0);
        if steps.last().is_none_or(|last| last.name.0 != step) {
            steps.push(Step {
                name: StepName(step),
                role: row.get(1),
                optional: row.get(2),
                factory_merge: row.get(3),
                routes: BTreeMap::new(),
            });
        }
        let outcome: Option<String> = row.get(4);
        let next: Option<String> = row.get(5);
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
fn read_course(client: &mut impl GenericClient, issue: &str) -> Result<Option<CourseRow>, Error> {
    let Some(row) = client
        .query_opt(
            "SELECT pipeline, state, step, legacy FROM courses WHERE issue = $1",
            &[&issue],
        )
        .map_err(storage)?
    else {
        return Ok(None);
    };
    let pipeline: String = row.get(0);
    let (state, step): (String, Option<String>) = (row.get(1), row.get(2));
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
    let visits = client
        .query(
            "SELECT step, outcome FROM course_visits WHERE issue = $1 ORDER BY position",
            &[&issue],
        )
        .map_err(storage)?
        .iter()
        .map(|row| (StepName(row.get(0)), Outcome(row.get(1))))
        .collect();
    let definition = read_pipeline(client, &course_scope(issue), &pipeline)?
        .ok_or_else(|| Error::Storage("a Course without the Pipeline it follows".to_owned()))?;
    Ok(Some(CourseRow {
        pipeline,
        definition,
        state,
        visits,
        legacy: row.get(3),
    }))
}

/// Keep a Course: where it stands, its visits and the Pipeline it follows, in the caller's transaction.
fn write_course_rows(
    transaction: &mut Transaction<'_>,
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
            "INSERT INTO courses (issue, pipeline, state, step) VALUES ($1, $2, $3, $4)
             ON CONFLICT (issue) DO UPDATE SET pipeline = excluded.pipeline, state = excluded.state, step = excluded.step",
            &[&issue, &course.pipeline, &state, &step],
        )
        .map_err(storage)?;
    // The visits of a Course only grow, and the Pipeline it follows is the one it began with: only what is new is written.
    let kept: i64 = transaction
        .query_one(
            "SELECT COUNT(*) FROM course_visits WHERE issue = $1",
            &[&issue],
        )
        .map_err(storage)?
        .get(0);
    let kept = usize::try_from(kept).map_err(|error| Error::Storage(error.to_string()))?;
    for (position, (step, outcome)) in course.visits.iter().enumerate().skip(kept) {
        let position = i32::try_from(position)
            .map_err(|error| Error::Storage(format!("a Course has too many visits: {error}")))?;
        transaction
            .execute(
                "INSERT INTO course_visits (issue, position, step, outcome) VALUES ($1, $2, $3, $4)",
                &[&issue, &position, &step.0, &outcome.0],
            )
            .map_err(storage)?;
    }
    let scope = course_scope(issue);
    let followed = transaction
        .query_opt(
            "SELECT 1 FROM pipelines WHERE scope = $1 AND name = $2",
            &[&scope, &course.pipeline],
        )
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
fn close_workers(transaction: &mut Transaction<'_>, issue: &str, at: i64) -> Result<(), Error> {
    let roles: Vec<String> = transaction
        .query(
            "SELECT role FROM ledgers WHERE issue = $1 AND current IS NOT NULL ORDER BY role",
            &[&issue],
        )
        .map_err(storage)?
        .iter()
        .map(|row| row.get(0))
        .collect();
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

fn held(transaction: &mut Transaction<'_>, outpost: &str) -> Result<u64, Error> {
    let held: i64 = transaction
        .query_one(
            "SELECT COALESCE(MAX(seq), 0) FROM outpost_events WHERE outpost = $1",
            &[&outpost],
        )
        .map_err(storage)?
        .get(0);
    unsigned(held)
}

fn events_of(rows: &[postgres::Row]) -> Result<Vec<Event>, Error> {
    rows.iter()
        .map(|row| {
            Ok(Event {
                seq: unsigned(row.get(0))?,
                at: row.get(1),
                kind: row.get(2),
                body: row.get(3),
            })
        })
        .collect()
}

/// Place the first Worker of a record, with its Event, in the caller's transaction.
fn place_in(
    transaction: &mut Transaction<'_>,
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

/// A connection that uses the schema, which is made with its tables if it is not there.
fn open(url: &str, schema: &str) -> Result<Client, Error> {
    let mut client = Client::connect(url, NoTls).map_err(storage)?;
    client
        .batch_execute(&format!(
            "{WRITE_LOCK}; CREATE SCHEMA IF NOT EXISTS {schema}; SET search_path TO {schema}; {TABLES}"
        ))
        .map_err(storage)?;
    Ok(client)
}

pub(crate) fn supersede_in(
    transaction: &mut Transaction<'_>,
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
    transaction: &mut Transaction<'_>,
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
