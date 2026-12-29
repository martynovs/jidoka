//! A terminal is not a Run. Keep its identity and authorization across lost replies.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use jidoka_domain::agent::AgentKind;
use jidoka_domain::command::{Claim, CommandId, WorkerId};
use jidoka_outpost_driver::{Driver, Open, State, Terminal};
use jidoka_outpost_store::{Known, OutpostStore, Sessions};
use jidoka_protocol::client::jidoka_link::{Api, prepare_worker};
use jidoka_protocol::types as wire;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{
    Error, Launched, Outpost, PendingOpen, launch_file_error, link, same_directory, terminal_name,
    worker_of,
};
use crate::prepare::{self, Phase};
use crate::{agent_files, clock};

#[derive(Serialize, Deserialize)]
pub(super) struct Preparation {
    request: wire::Preparation,
    decision: Option<wire::PreparationDecision>,
    issue: String,
    role: String,
    launched: Launched,
    authorized: bool,
}

pub(super) enum Progress {
    Waiting,
    Started,
    Retry,
}

impl Preparation {
    fn known(&self, worker: &WorkerId) -> Result<Known, Error> {
        let command = self
            .request
            .command
            .parse()
            .map_err(|why| Error::Contract(format!("invalid pending Command: {why}")))?;
        Ok(Known {
            worker: worker.clone(),
            id: CommandId(command),
            issue: self.issue.clone(),
            role: self.role.clone(),
        })
    }

    fn terminal<'a>(&self, worker: &WorkerId, terminals: &'a [Terminal]) -> Option<&'a Terminal> {
        terminals.iter().find(|t| {
            worker_of(t).as_ref() == Some(worker)
                && t.name == terminal_name(worker)
                && t.labels.get("preparation") == Some(&self.request.attempt)
                && t.labels.get("command") == Some(&self.request.command)
                && same_directory(&t.cwd, &self.launched.directory)
        })
    }
}

impl<A: Api, S: OutpostStore + Sessions + 'static, D: Driver + 'static> Outpost<A, S, D> {
    fn attempt_dir(&self, prep: &Preparation) -> PathBuf {
        self.agent_asset_dir()
            .join("preparations")
            .join(&prep.request.attempt)
    }

    async fn decision(
        &self,
        prep: &Preparation,
        action: &str,
    ) -> Result<wire::PreparationDecision, Error> {
        let mut body = prep.request.clone();
        body.action = action.to_owned();
        self.link
            .prepare_worker(prepare_worker::Request { body })
            .await
            .map_err(|e| link(&e))
    }

    pub(super) async fn begin_preparation(
        &self,
        known: &Known,
        launched: Launched,
    ) -> Result<(), Error> {
        let revision = self.local().pins.revision.ok_or(Error::WaitingForHost)?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|e| Error::Driver(e.to_string()))?;
        let request = wire::Preparation {
            worker: known.worker.0.clone(),
            command: known.id.0.to_string(),
            attempt: format!("{:032x}", u128::from_be_bytes(bytes)),
            revision,
            agent: launched.kind.clone().unwrap_or_default(),
            action: "begin".to_owned(),
        };
        let mut pending = PendingOpen {
            worker: known.worker.0.clone(),
            cwd: launched.directory.clone(),
            worktree: launched.worktree,
            preparation: Some(Box::new(Preparation {
                request,
                launched,
                issue: known.issue.clone(),
                role: known.role.clone(),
                decision: None,
                authorized: false,
            })),
        };
        self.record_pending_open(&known.worker, &pending)?;
        self.register(known, &mut pending).await?;
        Ok(())
    }

    async fn register(&self, known: &Known, pending: &mut PendingOpen) -> Result<Progress, Error> {
        let prep = pending.preparation.as_mut().expect("managed open");
        let decision = self.decision(prep, "begin").await?;
        if !decision.allowed || self.known_host(Some(&decision.host)).is_none() {
            return self.abandon(&known.worker, prep, None).await;
        }
        let dir = self.attempt_dir(prep);
        let user = self.agent_user.as_deref();
        agent_files::create_dir_all(user, &dir).map_err(|why| launch_file_error(&dir, why))?;
        let mut labels = BTreeMap::from([
            ("worker".to_owned(), known.worker.0.clone()),
            ("command".to_owned(), prep.request.command.clone()),
            ("preparation".to_owned(), prep.request.attempt.clone()),
            (
                "mcp-read-only".to_owned(),
                prep.launched.verify_checkout.to_string(),
            ),
        ]);
        if prep.launched.kind.is_none() {
            labels.insert("custom-program".to_owned(), "true".to_owned());
        }
        let exe = agent_files::helper().map_err(|e| Error::Driver(e.to_string()))?;
        let open = Open {
            name: terminal_name(&known.worker),
            cwd: pending.cwd.clone(),
            labels,
            env: BTreeMap::from([(
                "PATH".to_owned(),
                agent_files::path(user).map_err(|e| Error::Driver(e.to_string()))?,
            )]),
            argv: vec![
                exe.display().to_string(),
                "agent-prepare".to_owned(),
                dir.display().to_string(),
                prep.request.attempt.clone(),
                decision.deadline.to_string(),
            ],
        };
        let review = prep.launched.review_head.is_some();
        prep.decision = Some(decision);
        self.open_prepared(&known.worker, open, pending, None, review)
            .await?;
        Ok(Progress::Waiting)
    }

    pub(super) async fn advance_preparations(
        &self,
        pending: &mut BTreeMap<WorkerId, PendingOpen>,
        late: &mut Option<Error>,
    ) -> Result<usize, Error> {
        if pending.values().all(|p| p.preparation.is_none()) {
            return Ok(0);
        }
        let terminals = self.driver(Driver::list).await?;
        let mut started = 0;
        let mut finished = Vec::new();
        for (worker, entry) in pending.iter_mut() {
            if entry.preparation.is_none() {
                continue;
            }
            match self.advance(worker, entry, &terminals).await {
                Ok(Progress::Started) => {
                    started += 1;
                    finished.push(worker.clone());
                }
                Ok(Progress::Retry) => finished.push(worker.clone()),
                Ok(Progress::Waiting) => (),
                Err(error) => {
                    late.get_or_insert(error);
                }
            }
        }
        for worker in finished {
            pending.remove(&worker);
        }
        Ok(started)
    }

    async fn advance(
        &self,
        worker: &WorkerId,
        entry: &mut PendingOpen,
        terminals: &[Terminal],
    ) -> Result<Progress, Error> {
        let prep = entry.preparation.as_ref().expect("managed open");
        let known = prep.known(worker)?;
        let Some(decision) = &prep.decision else {
            if self
                .local()
                .pins
                .verifying(&prep.request.agent, prep.request.revision)
            {
                return Ok(Progress::Waiting);
            }
            return self.register(&known, entry).await;
        };
        let terminal = prep.terminal(worker, terminals);
        let dir = self.attempt_dir(prep);
        let report = prepare::report(self.agent_user.as_deref(), &dir, &prep.request.attempt)
            .map_err(|why| launch_file_error(&dir, why))?;
        let exited = terminal.is_some_and(|t| matches!(t.state, State::Exited(_)));
        let Some(report) = report else {
            if exited || terminal.is_none() {
                return self.abandon(worker, prep, terminal).await;
            }
            return Ok(Progress::Waiting);
        };
        if report.phase == Phase::Ready && !prep.authorized {
            self.project_outcome(prep, &decision.host, &report).await?;
        }
        match report.phase {
            Phase::Started | Phase::Exited if prep.authorized => {
                self.confirm_launch(&known, prep, &report).await
            }
            Phase::Started | Phase::Exited => Ok(Progress::Waiting),
            Phase::LaunchFailed | Phase::InstallFailed | Phase::Expired | Phase::LaunchExpired => {
                self.abandon(worker, prep, terminal).await
            }
            Phase::Ready => self.ready_to_launch(&known, entry, terminal, &report).await,
        }
    }

    async fn ready_to_launch(
        &self,
        known: &Known,
        entry: &mut PendingOpen,
        terminal: Option<&Terminal>,
        report: &prepare::Report,
    ) -> Result<Progress, Error> {
        let worker = &known.worker;
        let prep = entry.preparation.as_deref().expect("managed open");
        let stopped = terminal.is_none_or(|t| matches!(t.state, State::Exited(_)));
        if prep.authorized {
            let dir = self.attempt_dir(prep);
            let user = self.agent_user.as_deref();
            if !prepare::authorized(user, &dir).map_err(|why| launch_file_error(&dir, why))?
                || (stopped
                    && prepare::idle(user, &dir).map_err(|why| launch_file_error(&dir, why))?)
            {
                return self.abandon(worker, prep, terminal).await;
            }
            // The deadline fences new execs, not an already published permission.
            self.restore_prepared(known, prep).await?;
            return Ok(Progress::Waiting);
        }
        if stopped || clock::now_ms() >= prep.decision.as_ref().expect("registered").deadline {
            return self.abandon(worker, prep, terminal).await;
        }
        if self
            .local()
            .pins
            .verifying(&prep.request.agent, prep.request.revision)
        {
            return Ok(Progress::Waiting);
        }
        match self
            .authorize(known, entry, report.codex_home.as_deref())
            .await
        {
            Err(Error::WaitingForHost) => {
                self.abandon(
                    worker,
                    entry.preparation.as_ref().expect("managed open"),
                    terminal,
                )
                .await
            }
            result => result,
        }
    }

    async fn restore_prepared(&self, known: &Known, prep: &Preparation) -> Result<(), Error> {
        if let Some(mcp) = &self.settings.mcp
            && !mcp.tokens.has(&known.worker)
        {
            // Restore the original bearer and grants, even when the Link has not yet
            // acknowledged exec. A new Brief could already select another Agent.
            let launched = &prep.launched;
            let file = self.private_bearer_file(&known.worker);
            let bearer =
                std::fs::read_to_string(&file).map_err(|why| launch_file_error(&file, why))?;
            let tools = launched.tools.as_ref().map_or_else(
                || super::by_role(Some(known), mcp),
                |items| super::served(items.clone(), mcp),
            );
            let checkout = if let Some(binding) = &launched.binding
                && launched.worktree
                && (launched.verify_checkout || self.git.is_some())
            {
                self.checked_worktree(&known.worker, &launched.directory, &binding.project)
                    .await?
            } else {
                None
            };
            if let (Some(git), Some(binding)) = (&self.git, &launched.binding) {
                git.bind(known.worker.clone(), binding.clone());
            }
            mcp.tokens.restore(
                bearer,
                &known.worker,
                tools.iter().map(String::as_str),
                launched.verify_checkout,
                checkout,
            );
        }
        Ok(())
    }

    pub(super) async fn record_offline(&self, pending: &BTreeMap<WorkerId, PendingOpen>) {
        for (worker, entry) in pending {
            if let Some(prep) = entry.preparation.as_deref().filter(|p| p.authorized)
                && let Err(error) = self.record_receipt(worker, prep).await
            {
                tracing::warn!(%error, worker = %worker.0, "could not record offline Run receipt");
            }
        }
    }

    async fn record_receipt(&self, worker: &WorkerId, prep: &Preparation) -> Result<(), Error> {
        let dir = self.attempt_dir(prep);
        if let Some(report) =
            prepare::report(self.agent_user.as_deref(), &dir, &prep.request.attempt)
                .map_err(|why| launch_file_error(&dir, why))?
            && matches!(report.phase, Phase::Started | Phase::Exited)
        {
            self.record_exec(&prep.known(worker)?, prep, &report)
                .await?;
        }
        Ok(())
    }

    // Keep the attempt identity after confirming exec: hc can drop a terminal
    // before the next observation, even while the Agent still owns its lock.
    pub(super) async fn reconcile_runs(&self, late: &mut Option<Error>) -> Result<(), Error> {
        let runs = self.open_records("run", late)?;
        if runs.is_empty() {
            return Ok(());
        }
        let agents = self.store(S::agents).await?;
        let terminals = self.driver(Driver::list).await?;
        for entry in runs {
            let worker = WorkerId(entry.worker);
            let prep = entry.preparation.as_deref().expect("confirmed preparation");
            let terminal = prep.terminal(&worker, &terminals);
            let result = self
                .reconcile_run(&worker, prep, terminal, agents.contains(&worker))
                .await;
            super::keep(late, result)?;
        }
        Ok(())
    }

    async fn reconcile_run(
        &self,
        worker: &WorkerId,
        prep: &Preparation,
        terminal: Option<&Terminal>,
        running: bool,
    ) -> Result<(), Error> {
        let dir = self.attempt_dir(prep);
        let user = self.agent_user.as_deref();
        let receipt = prepare::report(user, &dir, &prep.request.attempt)
            .map_err(|why| launch_file_error(&dir, why))?;
        let ended = receipt.as_ref().is_some_and(|r| r.phase == Phase::Exited);
        if running && ended {
            // A descendant can still hold the lock. The Agent's own receipt is final.
            self.record_completion(worker, prep, terminal, receipt.as_ref())
                .await?;
        }
        let awaiting_exit = running && !ended;
        if awaiting_exit && terminal.is_some_and(|t| t.state == State::Running) {
            return Ok(());
        }
        if !prepare::idle(user, &dir).map_err(|why| launch_file_error(&dir, why))? {
            if awaiting_exit && terminal.is_none() {
                self.restore_prepared(&prep.known(worker)?, prep).await?;
            }
            return Ok(());
        }
        if awaiting_exit {
            let latest = prepare::report(user, &dir, &prep.request.attempt)
                .map_err(|why| launch_file_error(&dir, why))?;
            self.record_completion(worker, prep, terminal, latest.as_ref())
                .await?;
        }
        if let Some(t) = terminal {
            self.close_attempt(t).await?;
        }
        self.finish_attempt(worker, prep, "run")
    }

    async fn record_completion(
        &self,
        worker: &WorkerId,
        prep: &Preparation,
        terminal: Option<&Terminal>,
        receipt: Option<&prepare::Report>,
    ) -> Result<(), Error> {
        self.flush_session(worker, &prep.launched.directory).await;
        let key = terminal.map_or_else(
            || format!("preparation:{}", prep.request.attempt),
            |t| t.id.0.clone(),
        );
        let status = receipt.and_then(|r| r.exit).map_or_else(
            || match terminal.map(|t| &t.state) {
                Some(State::Exited(jidoka_outpost_driver::Exit::Code(code))) => {
                    serde_json::json!(code)
                }
                Some(State::Exited(jidoka_outpost_driver::Exit::Signal(signal))) => {
                    serde_json::json!(signal)
                }
                _ => serde_json::json!("unknown"),
            },
            |code| serde_json::json!(code),
        );
        let at = receipt
            .and_then(|r| r.exited_at)
            .unwrap_or_else(clock::now_ms);
        let body = serde_json::json!({"worker": worker.0, "status": status}).to_string();
        let id = worker.clone();
        self.store(move |s| s.record_exit(&key, &id, &body, at))
            .await?;
        let binding = self.retiring(worker);
        self.revoke(worker);
        self.local().done.remove(worker);
        if let Some(binding) = binding {
            self.retire_binding(binding).await;
        }
        Ok(())
    }

    fn finish_attempt(
        &self,
        worker: &WorkerId,
        prep: &Preparation,
        extension: &str,
    ) -> Result<(), Error> {
        let path = self.pending_open_path(worker).with_extension(extension);
        let cleanup = self
            .pending_open_dir()
            .join(format!("{}.cleanup", prep.request.attempt));
        std::fs::rename(&path, &cleanup).map_err(|why| launch_file_error(&path, why))
    }

    pub(super) fn retry_cleanup(&self) -> Result<(), Error> {
        let mut failure = None;
        for entry in self.open_records("cleanup", &mut failure)? {
            let prep = entry.preparation.as_deref().expect("fenced preparation");
            super::keep(&mut failure, self.cleanup_attempt(prep))?;
        }
        failure.map_or(Ok(()), Err)
    }

    fn cleanup_attempt(&self, prep: &Preparation) -> Result<(), Error> {
        let dir = self.attempt_dir(prep);
        agent_files::command(self.agent_user.as_deref(), "/bin/rm")
            .arg("-rf")
            .arg(&dir)
            .status()
            .and_then(|status| agent_files::checked(status, "removing fenced preparation"))
            .map_err(|why| launch_file_error(&dir, why))?;
        let path = self
            .pending_open_dir()
            .join(format!("{}.cleanup", prep.request.attempt));
        std::fs::remove_file(&path).map_err(|why| launch_file_error(&path, why))
    }

    async fn close_attempt(&self, terminal: &Terminal) -> Result<(), Error> {
        let id = terminal.id.clone();
        self.driver(move |driver| {
            driver.close(&id)?;
            driver.acknowledge_exit(&id)
        })
        .await?;
        Ok(())
    }

    async fn confirm_launch(
        &self,
        known: &Known,
        prep: &Preparation,
        report: &prepare::Report,
    ) -> Result<Progress, Error> {
        self.record_exec(known, prep, report).await?;
        self.decision(prep, "started").await?;
        let path = self.pending_open_path(&known.worker);
        std::fs::rename(&path, path.with_extension("run"))
            .map_err(|why| launch_file_error(&path, why))?;
        Ok(Progress::Started)
    }

    async fn record_exec(
        &self,
        known: &Known,
        prep: &Preparation,
        report: &prepare::Report,
    ) -> Result<(), Error> {
        let claim = Claim {
            id: known.id,
            worker: known.worker.clone(),
            granted: true,
        };
        let at = report.started_at.unwrap_or_else(clock::now_ms);
        self.store(move |s| s.receive(&claim, at)).await?;
        if self.store(S::agents).await?.contains(&known.worker) {
            if report.phase == Phase::Exited {
                self.record_completion(&known.worker, prep, None, Some(report))
                    .await?;
            } else {
                self.restore_prepared(known, prep).await?;
            }
        }
        if prep.launched.worktree {
            self.confirm_worktree(&known.worker, &prep.launched.directory)?;
        }
        self.local().start_failed.remove(&known.worker);
        Ok(())
    }

    pub(super) async fn abandon(
        &self,
        worker: &WorkerId,
        prep: &Preparation,
        terminal: Option<&Terminal>,
    ) -> Result<Progress, Error> {
        if let Some(t) = terminal {
            self.close_attempt(t).await?;
        }
        if let Some(decision) = &prep.decision {
            let dir = self.attempt_dir(prep);
            let user = self.agent_user.as_deref();
            if !prepare::idle(user, &dir).map_err(|why| launch_file_error(&dir, why))? {
                return Ok(Progress::Waiting);
            }
            // A final receipt can race the terminal's disappearance. Read under the fence.
            if let Some(report) = prepare::report(user, &dir, &prep.request.attempt)
                .map_err(|why| launch_file_error(&dir, why))?
            {
                match report.phase {
                    Phase::Started | Phase::Exited if prep.authorized => {
                        return self
                            .confirm_launch(&prep.known(worker)?, prep, &report)
                            .await;
                    }
                    Phase::LaunchFailed => {
                        self.report_start_failure(
                            worker,
                            "the terminal could not launch the Agent",
                        )
                        .await?;
                    }
                    Phase::InstallFailed | Phase::LaunchExpired => {
                        self.project_outcome(prep, &decision.host, &report).await?;
                    }
                    _ => (),
                }
            }
        }
        self.revoke(worker);
        self.decision(prep, "abandon").await?;
        if prep.decision.is_some() {
            self.finish_attempt(worker, prep, "json")?;
        } else {
            self.forget_pending_open(worker)?;
        }
        self.local()
            .retry_after
            .insert(worker.clone(), clock::now_ms().saturating_add(60_000));
        Ok(Progress::Retry)
    }

    pub(super) async fn stop_preparation(
        &self,
        worker: &WorkerId,
        prep: &Preparation,
    ) -> Result<(), Error> {
        self.revoke(worker);
        let terminals = self.driver(Driver::list).await?;
        let terminal = prep.terminal(worker, &terminals);
        self.abandon(worker, prep, terminal).await?;
        self.local().retry_after.remove(worker);
        Ok(())
    }

    async fn check_review(&self, launched: &Launched) -> Result<(), Error> {
        let Some(head) = launched.review_head.clone() else {
            return Ok(());
        };
        let worktrees = self.worktrees.clone().ok_or(Error::WaitingForHost)?;
        let dir = launched.directory.clone();
        let clean = tokio::task::spawn_blocking(move || {
            worktrees.head(&dir).is_ok_and(|after| head == after) && worktrees.clean(&dir)
        })
        .await
        .map_err(|e| Error::Driver(e.to_string()))?;
        if !clean {
            return Err(Error::WaitingForHost);
        }
        Ok(())
    }

    async fn authorize(
        &self,
        known: &Known,
        entry: &mut PendingOpen,
        codex_home: Option<&std::path::Path>,
    ) -> Result<Progress, Error> {
        let prep = entry.preparation.as_mut().expect("managed open");
        let dir = self.attempt_dir(prep);
        let worker = &known.worker;
        if let Some(kind) = prep.launched.kind.as_deref().and_then(AgentKind::from_name) {
            let binary = self.verified_binary(kind, prep.request.revision).await?;
            super::check_mcp_clash(
                kind,
                &prep.launched.directory,
                self.agent_user.as_deref(),
                codex_home,
            )
            .map_err(|why| {
                tracing::warn!(%why, "Project configuration conflicts with the Outpost endpoint");
                Error::WaitingForHost
            })?;
            *prep
                .launched
                .argv
                .first_mut()
                .ok_or(Error::WaitingForHost)? = binary.display().to_string();
        }
        self.check_review(&prep.launched).await?;
        let decision = self.decision(prep, "authorize").await?;
        if !decision.allowed
            || Some(&decision) != prep.decision.as_ref()
            || clock::now_ms() >= decision.deadline
        {
            return Err(Error::WaitingForHost);
        }
        let mut open = self.agent_open(worker, Some(known), &mut prep.launched)?;
        open.env.remove("PATH");
        self.grant_launch(worker, Some(known), &mut open, &prep.launched)
            .await?;
        if open.env.contains_key("PATH") {
            open.env.insert(
                "PATH".to_owned(),
                self.wrq_bin_dir(worker).display().to_string(),
            );
        }
        if let (Some(git), Some(binding)) = (&self.git, prep.launched.binding.clone()) {
            git.bind(worker.clone(), binding);
        }
        let attempt = prep.request.attempt.clone();
        prep.authorized = true;
        self.record_pending_open(worker, entry)?;
        prepare::authorize(
            self.agent_user.as_deref(),
            &dir,
            &attempt,
            &open.argv,
            &open.env,
        )
        .map_err(|why| launch_file_error(&dir, why))?;
        Ok(Progress::Waiting)
    }

    async fn project_outcome(
        &self,
        prep: &Preparation,
        host: &str,
        report: &prepare::Report,
    ) -> Result<(), Error> {
        let failed = report.phase == Phase::InstallFailed;
        let outcome = if failed {
            "install_failed"
        } else if report.tools.is_empty() {
            "withdrawn"
        } else {
            "installed"
        };
        let count = if failed { 1 } else { report.tools.len().max(1) };
        let mut worktree = String::with_capacity(64);
        for byte in Sha256::digest(prep.launched.directory.as_os_str().as_encoded_bytes()) {
            write!(worktree, "{byte:02x}").expect("writing to a String is infallible");
        }
        for i in 0..count {
            let tool = report.tools.get(i);
            self.provisioned(wire::Provisioned {
                kind: "provisioned".to_owned(),
                host: host.to_owned(),
                worker: Some(prep.request.worker.clone()),
                attempt: Some(prep.request.attempt.clone()),
                worktree: Some(worktree.clone()),
                agent: String::new(),
                revision: prep.request.revision,
                tool: tool.map_or("mise", |t| &t.tool).to_owned(),
                version: tool.map(|t| t.version.clone()).unwrap_or_default(),
                file: tool.and_then(|t| t.file.clone()),
                flag: None,
                outcome: outcome.to_owned(),
                duration_ms: report.duration_ms,
            })
            .await?;
        }
        Ok(())
    }
}
