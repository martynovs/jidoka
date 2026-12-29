use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use jidoka_domain::agent::AgentKind;
use jidoka_domain::provisioning::admits_pin;
use jidoka_outpost_driver::Driver;
use jidoka_outpost_store::{OutpostStore, Sessions};
use jidoka_protocol::client::jidoka_link::{Api, read_agent_pins};
use jidoka_protocol::types as wire;
use tokio::task::JoinHandle;

use super::{Error, Outpost, link};
use crate::{clock, toolchain};

#[derive(Default)]
pub(super) struct Pins {
    pub(super) revision: Option<i64>,
    advertised: Option<i64>,
    ready: BTreeMap<AgentKind, (wire::AgentPin, PathBuf)>,
    jobs: BTreeMap<AgentKind, Job>,
    retry: BTreeMap<AgentKind, i64>,
}

struct Job {
    revision: i64,
    pin: wire::AgentPin,
    result: JoinHandle<(Result<PathBuf, toolchain::Failure>, i64)>,
}

impl Pins {
    pub(super) fn advertised(&mut self, revision: Option<i64>) {
        self.advertised = revision;
    }

    pub(super) fn verifying(&self, name: &str, revision: i64) -> bool {
        self.revision == Some(revision)
            && AgentKind::from_name(name).is_some_and(|kind| self.jobs.contains_key(&kind))
    }
    pub(super) fn path(&self, kind: AgentKind) -> Option<&str> {
        self.ready.get(&kind)?.1.to_str()
    }

    fn observe(&mut self, revision: i64) {
        // Blocking jobs cannot be cancelled. Drain them before installing another pin.
        self.ready.clear();
        self.retry.clear();
        self.advertised = None;
        self.revision = Some(revision);
    }

    fn selected(&self, kind: AgentKind, revision: i64) -> Option<(wire::AgentPin, PathBuf)> {
        if !admits_pin(revision, self.revision, self.advertised) {
            return None;
        }
        self.ready.get(&kind).cloned()
    }
}

impl<A: Api, S: OutpostStore + Sessions + 'static, D: Driver + 'static> Outpost<A, S, D> {
    pub(super) async fn refresh_pins(&self) -> Result<(), Error> {
        if self.manager_only || self.agent_state.is_none() || self.provided.is_none() {
            return Ok(());
        }
        let pins = self
            .link
            .read_agent_pins(read_agent_pins::Request {})
            .await
            .map_err(|e| link(&e))?;
        let revision = pins.revision;
        {
            let mut local = self.local();
            if local.pins.revision != Some(revision) {
                local.pins.observe(revision);
                local.last_quota_probe_ms = None;
                local.cached_quotas.clear();
            }
        }
        if !self.settings.agent.is_empty() {
            return Ok(());
        }
        for pin in pins.pins {
            let kind = AgentKind::from_name(&pin.agent)
                .ok_or_else(|| Error::Contract(format!("unknown Agent kind {}", pin.agent)))?;
            let binary = self
                .local()
                .pins
                .ready
                .get(&kind)
                .map(|(_, path)| path.clone());
            if let Some(binary) = binary {
                let user = self.agent_user.clone();
                let unchanged = tokio::task::spawn_blocking(move || {
                    toolchain::unchanged(user.as_deref(), kind, &binary)
                })
                .await
                .map_err(|e| Error::Driver(e.to_string()))?;
                if unchanged {
                    continue;
                }
                self.local().pins.ready.remove(&kind);
            }
            if let Some(job) = self.install_job(kind, pin, revision) {
                self.finish_install(kind, job, revision).await?;
            }
        }
        Ok(())
    }

    fn install_job(&self, kind: AgentKind, pin: wire::AgentPin, revision: i64) -> Option<Job> {
        let mut local = self.local();
        let pins = &mut local.pins;
        if let Some(job) = pins.jobs.get(&kind) {
            return if job.result.is_finished() {
                pins.jobs.remove(&kind)
            } else {
                None
            };
        }
        if pins
            .retry
            .get(&kind)
            .is_some_and(|at| *at > clock::now_ms())
        {
            return None;
        }
        let user = self.agent_user.clone();
        let state = self.agent_asset_dir().to_owned();
        let private = self.settings.work_dir.clone();
        let requested = pin.clone();
        let result = tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            let installed = toolchain::install(user.as_deref(), &state, &private, &requested);
            (
                installed,
                i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            )
        });
        pins.jobs.insert(
            kind,
            Job {
                revision,
                pin,
                result,
            },
        );
        None
    }

    async fn finish_install(&self, kind: AgentKind, job: Job, revision: i64) -> Result<(), Error> {
        let (result, elapsed) = job.result.await.map_err(|e| Error::Driver(e.to_string()))?;
        if job.revision != revision {
            return Ok(());
        }
        self.agent_outcome(&job.pin, revision, elapsed, result.as_ref().err())
            .await?;
        let mut local = self.local();
        match result {
            Ok(path) => {
                local.pins.ready.insert(kind, (job.pin, path));
                local.last_quota_probe_ms = None;
            }
            Err(_) => {
                local
                    .pins
                    .retry
                    .insert(kind, clock::now_ms().saturating_add(60_000));
            }
        }
        Ok(())
    }

    pub(super) async fn verified_binary(
        &self,
        kind: AgentKind,
        revision: i64,
    ) -> Result<PathBuf, Error> {
        let (pin, path) = self
            .local()
            .pins
            .selected(kind, revision)
            .ok_or(Error::WaitingForHost)?;
        let user = self.agent_user.clone();
        let started = Instant::now();
        let (pin, path, result) = tokio::task::spawn_blocking(move || {
            let result = toolchain::recheck(user.as_deref(), &path, &pin);
            (pin, path, result)
        })
        .await
        .map_err(|e| Error::Driver(e.to_string()))?;
        if let Err(failure) = result {
            self.local().pins.ready.remove(&kind);
            let elapsed = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            self.agent_outcome(&pin, revision, elapsed, Some(&failure))
                .await?;
            return Err(Error::WaitingForHost);
        }
        Ok(path)
    }

    async fn agent_outcome(
        &self,
        pin: &wire::AgentPin,
        revision: i64,
        duration_ms: i64,
        failure: Option<&toolchain::Failure>,
    ) -> Result<(), Error> {
        let outcome = match failure {
            Some(f) if f.cli => "cli_failed",
            Some(_) => "install_failed",
            None => "installed",
        };
        let (tool, version) = failure
            .and_then(|failure| failure.prerequisite)
            .unwrap_or((&pin.tool, &pin.version));
        for host in self.provided.iter().flat_map(|p| &p.hosts) {
            self.provisioned(wire::Provisioned {
                kind: "provisioned".to_owned(),
                host: host.name.clone(),
                worker: None,
                attempt: None,
                worktree: None,
                agent: pin.agent.clone(),
                revision,
                tool: tool.to_owned(),
                version: version.to_owned(),
                file: None,
                flag: failure.and_then(|f| f.flag.clone()),
                outcome: outcome.to_owned(),
                duration_ms,
            })
            .await?;
        }
        Ok(())
    }

    pub(super) async fn provisioned(&self, event: wire::Provisioned) -> Result<(), Error> {
        let body = serde_json::to_string(&event).map_err(|e| Error::Contract(e.to_string()))?;
        self.store(move |store| store.record_event("provisioned", &body, clock::now_ms()))
            .await?;
        Ok(())
    }
}
