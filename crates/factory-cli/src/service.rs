//! The Factory's side of the link: the contract's operations, answered from the store and for one registered Outpost.

use std::sync::Arc;

use jidoka_domain::agent::AgentKind;
use jidoka_domain::command::{CommandId, WorkerId};
use jidoka_domain::message::Inbox;
use jidoka_domain::strategy::{Capability, QuotaReport, SubscriptionId};
use jidoka_factory_store::{
    Answer, EnrolRefusal as StoreEnrolRefusal, Enrolments, Event, Fleet, Managers, MessageId,
    Messages, People, Quotas, Registry, Sender, Status, Store, Stored, Updates,
};
use jidoka_protocol::client::Error;
use jidoka_protocol::client::jidoka_link::{
    Api, advertise, answer_request, ask_for_manager, claim, decide_step, enrol, escalate_request,
    manager_decide, manager_inbox, manager_reply, read_brief, read_commands, read_held,
    read_pending_update, read_replies, read_requests, read_superseded, report_events,
    report_update_status, send_notice, take_manager_token,
};
use jidoka_protocol::irpc::jidoka_link::{Protocol, handler};
use jidoka_protocol::types as wire;
use jidoka_transport::Endpoint;

use crate::enrolment::RateLimiter;
use crate::layers::{Files, NoFiles};
use crate::outposts::Outposts;
use crate::{brief, clock, coordinator, enrolment, managers};

const DEFAULT_PAGE: u32 = 100;
const MAX_PAGE: u32 = 1000;

/// The link as one Outpost sees it: every call is the Outpost's own, so the Events it reports are kept as its stream.
pub struct Service<S> {
    store: Arc<S>,
    outpost: String,
    files: Arc<dyn Files>,
    /// The same files, remembered, for the limits of Workers that Events are heard from.
    limits_files: Arc<dyn Files>,
    /// The Factory admins the configuration names, by Forge and username: a Manager has the Access of its User, and an admin's is that of one.
    admins: Arc<Vec<(String, String)>>,
    /// Shared registered Outpost set: when present, every non-`enrol` call requires membership, and successful `enrol` inserts immediately.
    registered: Option<Outposts>,
    /// Global rate limiter for enrolment redemptions.
    enrol_limiter: Arc<RateLimiter>,
}

impl<
    S: Store
        + Messages
        + Fleet
        + Registry
        + Managers
        + People
        + Enrolments
        + Quotas
        + jidoka_factory_store::Findings
        + Updates
        + 'static,
> Service<S>
{
    /// The service for the Outpost with endpoint id `outpost`.
    #[must_use]
    pub fn new(store: Arc<S>, outpost: String) -> Self {
        Self {
            store,
            outpost,
            files: Arc::new(NoFiles),
            limits_files: Arc::new(NoFiles),
            admins: Arc::new(Vec::new()),
            registered: None,
            enrol_limiter: Arc::new(RateLimiter::default()),
        }
    }

    /// Configure enrolment admission against `registered` and global rate limiter `limiter`.
    #[must_use]
    pub fn with_enrolment(mut self, registered: Outposts, limiter: Arc<RateLimiter>) -> Self {
        self.registered = Some(registered);
        self.enrol_limiter = limiter;
        self
    }

    fn is_admitted(&self) -> bool {
        self.registered
            .as_ref()
            .is_none_or(|registered| registered.contains(&self.outpost))
    }

    /// The service, knowing the Factory admins that the configuration names.
    #[must_use]
    pub fn with_admins(mut self, admins: Arc<Vec<(String, String)>>) -> Self {
        self.admins = admins;
        self
    }

    /// The service, with the repositories of the Projects it can read the configuration of a Role from.
    #[must_use]
    pub fn with_files(mut self, files: Arc<dyn Files>) -> Self {
        self.limits_files = crate::silence::remembering(Arc::clone(&files));
        self.files = files;
        self
    }

    /// Run a store call off the async threads for a registered Outpost.
    async fn call<T: Send + 'static>(
        &self,
        body: impl FnOnce(&S) -> Result<T, jidoka_factory_store::Error> + Send + 'static,
    ) -> Result<T, String> {
        if !self.is_admitted() {
            return Err("outpost is not registered".to_owned());
        }
        self.call_unrestricted(body).await
    }

    /// Run a store call off the async threads regardless of registration (used by `enrol`).
    async fn call_unrestricted<T: Send + 'static>(
        &self,
        body: impl FnOnce(&S) -> Result<T, jidoka_factory_store::Error> + Send + 'static,
    ) -> Result<T, String> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || body(&store))
            .await
            .map_err(|error| format!("the store call did not finish: {error}"))?
            .map_err(|error| error.to_string())
    }
}

/// The longest name of a Host, in bytes.
const MAX_HOST_NAME: usize = 64;

/// The Hosts an Outpost says must each have a name that is its own, and room for a Worker.
fn hosts_are_fit<R: std::fmt::Debug>(hosts: &[wire::HostSlots]) -> Result<(), Error<R>> {
    let mut seen = std::collections::BTreeSet::new();
    for host in hosts {
        let fit = !host.name.is_empty()
            && host.name.len() <= MAX_HOST_NAME
            && host.slots > 0
            && seen.insert(host.name.as_str());
        if !fit {
            return Err(Error::Request(format!(
                "the Host {:?} needs a name of its own of at most {MAX_HOST_NAME} bytes and at least one slot",
                host.name
            )));
        }
    }
    Ok(())
}

fn parse_capabilities<R: std::fmt::Debug>(
    outpost: &str,
    caps: &[wire::AdvertisedCapability],
) -> Result<Vec<Capability>, Error<R>> {
    let mut out = Vec::with_capacity(caps.len());
    for cap in caps {
        let Some(kind) = AgentKind::from_name(&cap.kind.0) else {
            return Err(Error::Request(format!(
                "{:?} is not a kind of Agent",
                cap.kind.0
            )));
        };
        if cap.host.is_empty() || cap.model.is_empty() || cap.subscription.is_empty() {
            return Err(Error::Request(
                "each advertised capability needs a non-empty host, model, and subscription"
                    .to_owned(),
            ));
        }
        out.push(Capability {
            outpost: outpost.to_owned(),
            host: cap.host.clone(),
            kind,
            model: cap.model.clone(),
            subscription: SubscriptionId::new(cap.subscription.clone()),
        });
    }
    Ok(out)
}

fn parse_quotas<R: std::fmt::Debug>(
    quotas: &[wire::QuotaReport],
) -> Result<Vec<QuotaReport>, Error<R>> {
    let mut out = Vec::with_capacity(quotas.len());
    for report in quotas {
        if report.subscription.is_empty() || report.utilization_pct > 100 {
            return Err(Error::Request(
                "each quota report needs a non-empty subscription and utilization_pct in 0..=100"
                    .to_owned(),
            ));
        }
        out.push(QuotaReport {
            subscription: SubscriptionId::new(report.subscription.clone()),
            utilization_pct: u8::try_from(report.utilization_pct).unwrap_or(100),
            window: report.window.clone(),
            resets_at_ms: report.resets_at_ms,
            cooldown_until_ms: report.cooldown_until_ms,
            reported_at_ms: report.reported_at_ms,
        });
    }
    Ok(out)
}

fn internal<R: std::fmt::Debug>(message: &str) -> Error<R> {
    tracing::warn!(%message, "link internal error");
    Error::Unlisted {
        status: http::StatusCode::INTERNAL_SERVER_ERROR,
        body: message.to_owned().into(),
    }
}

fn cursor<R>(text: Option<&String>, name: &str) -> Result<u64, Error<R>> {
    let text = text.ok_or_else(|| Error::Request(format!("{name} is required")))?;
    text.parse()
        .map_err(|error| Error::Request(format!("{name}: {error}")))
}

fn page<R>(text: Option<&String>) -> Result<u32, Error<R>> {
    text.map_or(Ok(DEFAULT_PAGE), |text| {
        text.parse::<u32>()
            .map(|limit| limit.clamp(1, MAX_PAGE))
            .map_err(|error| Error::Request(format!("limit: {error}")))
    })
}

fn number<R>(value: u64) -> Result<wire::Cursor, Error<R>> {
    i64::try_from(value)
        .map(wire::Cursor)
        .map_err(|error| Error::Request(format!("{value}: {error}")))
}

fn command<R>(stored: &Stored) -> Result<wire::Command, Error<R>> {
    Ok(wire::Command {
        id: wire::CommandId(stored.id.0.to_string()),
        seq: number(stored.id.0)?,
        body: wire::CommandBody::StartWorker(wire::StartWorker {
            kind: "start_worker".to_owned(),
            worker: wire::WorkerId(stored.worker.0.clone()),
            issue: wire::IssueId(stored.key.issue.clone()),
            role: wire::RoleName(stored.key.role.clone()),
        }),
    })
}

fn kind(body: &wire::EventBody) -> &'static str {
    match body {
        wire::EventBody::WorkerStarted(_) => "worker_started",
        wire::EventBody::WorkerStartFailed(_) => "worker_start_failed",
        wire::EventBody::WorkerExited(_) => "worker_exited",
        wire::EventBody::WorkerStopped(_) => "worker_stopped",
        wire::EventBody::GrantDropped(_) => "grant_dropped",
        wire::EventBody::AgentDone(_) => "agent_done",
        wire::EventBody::AgentAsked(_) => "agent_asked",
        wire::EventBody::WorkerStatus(_) => "worker_status",
        wire::EventBody::WorkerUsage(_) => "worker_usage",
        wire::EventBody::HostFault(_) => "host_fault",
        wire::EventBody::HostClear(_) => "host_clear",
        wire::EventBody::ToolsInstalled(_) => "tools_installed",
        wire::EventBody::WrqStarted(_) => "wrq_started",
        wire::EventBody::WrqFinished(_) => "wrq_finished",
    }
}

fn stored_event<R>(event: &wire::Event) -> Result<Event, Error<R>> {
    let seq = u64::try_from(event.seq.0)
        .map_err(|error| Error::Request(format!("seq {}: {error}", event.seq.0)))?;
    let at = clock::from_rfc3339(&event.at).map_err(Error::Request)?;
    let body = serde_json::to_string(&event.body)
        .map_err(|error| Error::Request(format!("body: {error}")))?;
    Ok(Event {
        seq,
        at,
        kind: kind(&event.body).to_owned(),
        body,
    })
}

impl<
    S: Store
        + Messages
        + Fleet
        + Registry
        + Managers
        + People
        + Enrolments
        + Quotas
        + jidoka_factory_store::Findings
        + Updates
        + 'static,
> Api for Service<S>
{
    async fn read_commands(
        &self,
        request: read_commands::Request,
    ) -> Result<read_commands::Answer, read_commands::Error> {
        let after = cursor(request.after.as_ref(), "after")?;
        let limit = page(request.limit.as_ref())?;
        // Every pass of an Outpost reads the Commands, so this is how the Factory knows the link is up.
        let outpost = self.outpost.clone();
        let stored = self
            .call(move |store| {
                store.touch_outpost(&outpost, clock::now_ms(), crate::silence::LINK)?;
                store.commands_for(&outpost, after, limit)
            })
            .await
            .map_err(|message| internal(&message))?;
        let commands = stored.iter().map(command).collect::<Result<Vec<_>, _>>()?;
        let next = commands
            .last()
            .map_or(number(after)?, |last| last.seq.clone());
        Ok(wire::CommandPage { commands, next })
    }

    async fn claim(&self, request: claim::Request) -> Result<claim::Answer, claim::Error> {
        let id = CommandId(cursor(Some(&request.id), "id")?);
        let at = clock::now_ms();
        let outpost = self.outpost.clone();
        let answer = self
            .call(move |store| {
                // The Command of a Worker bound to a Host of another Outpost is not this Outpost's to claim: it is none that it can see.
                if store.routed_to(id)?.is_some_and(|routed| routed != outpost) {
                    return Ok(None);
                }
                store.claim(id, at)
            })
            .await
            .map_err(|message| internal(&message))?;
        match answer {
            None => Err(Error::Refused(claim::Refusal::Status409(wire::Anon1 {
                reason: wire::RefusalReason::NotFound,
            }))),
            Some(Answer {
                command: stored,
                claim: decided,
                ..
            }) if decided.granted => Ok(wire::ClaimGranted {
                command: command(&stored)?,
            }),
            Some(Answer { standing, .. }) => {
                let reason = if standing == Status::Voided {
                    wire::RefusalReason::Voided
                } else {
                    wire::RefusalReason::Superseded
                };
                Err(Error::Refused(claim::Refusal::Status409(wire::Anon1 {
                    reason,
                })))
            }
        }
    }

    async fn advertise(
        &self,
        request: advertise::Request,
    ) -> Result<advertise::Answer, advertise::Error> {
        let kinds: Vec<String> = request
            .body
            .kinds
            .iter()
            .map(|kind| kind.0.clone())
            .collect();
        if let Some(unknown) = kinds
            .iter()
            .find(|kind| AgentKind::from_name(kind).is_none())
        {
            return Err(Error::Request(format!(
                "{unknown:?} is not a kind of Agent"
            )));
        }
        let hosts = request.body.hosts.clone();
        if let Some(hosts) = &hosts {
            hosts_are_fit(hosts)?;
        }
        let wire_caps = request.body.capabilities.clone();
        let parsed_caps = wire_caps
            .as_deref()
            .map(|caps| parse_capabilities(&self.outpost, caps))
            .transpose()?;
        let wire_quotas = request.body.quotas.clone();
        let parsed_quotas = wire_quotas.as_deref().map(parse_quotas).transpose()?;
        let version = request.body.version.clone();
        let build_sha = request.body.build_sha.clone();
        let outpost = self.outpost.clone();
        let recorded = kinds.clone();
        let said = hosts.clone();
        let ver_for_store = version.clone();
        let sha_for_store = build_sha.clone();
        self.call(move |store| {
            store.set_kinds(&outpost, &recorded)?;
            if let Some(hosts) = said {
                let hosts_with_vitals: Vec<(
                    String,
                    u32,
                    Option<jidoka_factory_store::HostVitals>,
                )> = hosts
                    .into_iter()
                    .map(|host| {
                        let vitals = host.vitals.map(|v| jidoka_factory_store::HostVitals {
                            avail_ram_mb: v.avail_ram_mb,
                            free_disk_mb: v.free_disk_mb,
                            cpu_load_pct: v.cpu_load_pct,
                        });
                        (host.name, host.slots, vitals)
                    })
                    .collect();
                store.set_hosts_with_vitals(&outpost, &hosts_with_vitals)?;
            }
            if let Some(caps) = parsed_caps {
                store.set_capabilities(&outpost, &caps)?;
            }
            if let Some(quotas) = parsed_quotas {
                store.upsert_quotas(&quotas)?;
            }
            if let Some(ver) = ver_for_store {
                store.record_outpost_version(
                    &outpost,
                    &ver,
                    sha_for_store.as_deref(),
                    clock::now_ms(),
                )?;
            }
            Ok(())
        })
        .await
        .map_err(|message| internal(&message))?;
        Ok(wire::Advertised {
            kinds: kinds.into_iter().map(wire::AgentKind).collect(),
            hosts,
            capabilities: wire_caps,
            quotas: wire_quotas,
            version,
            build_sha,
        })
    }

    async fn read_brief(
        &self,
        request: read_brief::Request,
    ) -> Result<read_brief::Answer, read_brief::Error> {
        let worker = WorkerId(request.id);
        let files = Arc::clone(&self.files);
        let outpost = self.outpost.clone();
        let built = self
            .call(move |store| match store.worker_standing(&worker)? {
                // Only the Worker now current for its Role on the issue is told what to do: one that was superseded has no work left.
                Some((_, true)) => {
                    let bound = store.bound()?;
                    if bound
                        .iter()
                        .any(|b| b.worker == worker && b.outpost != outpost)
                    {
                        return Ok(None);
                    }
                    let host = bound
                        .into_iter()
                        .find(|bound| bound.worker == worker && bound.outpost == outpost)
                        .map(|bound| bound.host);
                    let repository = brief::repository(store, &worker)?;
                    Ok(brief::build(store, &*files, &worker)?
                        .map(|built| (built, host, repository)))
                }
                _ => Ok(None),
            })
            .await
            .map_err(|message| internal(&message))?;
        built
            .map(|(built, host, repository)| wire::Brief {
                kind: wire::AgentKind(built.kind.name().to_owned()),
                tools: built.tools,
                text: built.text,
                host,
                repository: repository.map(|repository| wire::Repository {
                    url: repository.url,
                    branch: repository.branch,
                    fresh: repository.fresh.then_some(true),
                }),
                model: built.model,
                effort: built.effort,
                subscription: built.subscription,
                read_only: built.read_only.then_some(true),
            })
            .ok_or(Error::Refused(read_brief::Refusal::Status404))
    }

    async fn read_replies(
        &self,
        request: read_replies::Request,
    ) -> Result<read_replies::Answer, read_replies::Error> {
        let worker = WorkerId(request.id);
        let outpost = self.outpost.clone();
        let after = cursor(request.after.as_ref(), "after")?;
        let limit = page(request.limit.as_ref())?;
        let read = self
            .call(move |store| {
                // Only the Worker now current for its Role on the issue and not bound to another Outpost has an Inbox to read.
                if store
                    .bound()?
                    .into_iter()
                    .any(|bound| bound.worker == worker && bound.outpost != outpost)
                {
                    return Ok(None);
                }
                let Some((key, true)) = store.worker_standing(&worker)? else {
                    return Ok(None);
                };
                let project = crate::layers::project_of(&key.issue).map(str::to_owned);
                let inbox = Inbox::Agent {
                    issue: key.issue,
                    role: key.role,
                };
                store
                    .inbox(project.as_deref(), &inbox, false, MessageId(after), limit)
                    .map(Some)
            })
            .await
            .map_err(|message| internal(&message))?
            .ok_or(Error::Refused(read_replies::Refusal::Status404))?;
        let next = read.last().map_or(after, |(id, _)| id.0);
        Ok(wire::ReplyPage {
            replies: read
                .into_iter()
                .map(|(id, message)| {
                    Ok(wire::ReplyView {
                        id: number(id.0)?,
                        body: message.body,
                    })
                })
                .collect::<Result<_, Error<_>>>()?,
            next: number(next)?,
        })
    }

    async fn read_requests(
        &self,
        request: read_requests::Request,
    ) -> Result<read_requests::Answer, read_requests::Error> {
        let worker = WorkerId(request.id);
        let after = cursor(request.after.as_ref(), "after")?;
        let limit = page(request.limit.as_ref())?;
        let found = self
            .call(move |store| {
                let Some(project) = coordinator::project_of_coordinator(store, &worker)? else {
                    return Ok(None);
                };
                coordinator::requests(store, &project, MessageId(after), limit).map(Some)
            })
            .await
            .map_err(|message| internal(&message))?
            .ok_or(Error::Refused(read_requests::Refusal::Status404))?;
        let next = found.last().map_or(after, |(id, _)| id.0);
        Ok(wire::RequestPage {
            requests: found
                .into_iter()
                .map(|(id, message)| {
                    Ok(wire::RequestView {
                        id: number(id.0)?,
                        from: match message.from {
                            Some(Sender::Agent { issue, role }) => format!("{issue} {role}"),
                            Some(Sender::Step { issue, step }) => format!("{issue} step {step}"),
                            _ => "factory".to_owned(),
                        },
                        body: if message.kind == jidoka_domain::message::Kind::Alert {
                            format!("[ALERT] {}", message.body)
                        } else {
                            message.body
                        },
                    })
                })
                .collect::<Result<_, Error<_>>>()?,
            next: number(next)?,
        })
    }

    async fn answer_request(
        &self,
        request: answer_request::Request,
    ) -> Result<answer_request::Answer, answer_request::Error> {
        let worker = WorkerId(request.id);
        let id = MessageId(cursor(Some(&request.message), "message")?);
        let body = request.body.body;
        let said = self
            .call(move |store| {
                let Some(project) = coordinator::project_of_coordinator(store, &worker)? else {
                    return Ok(None);
                };
                match coordinator::answer(store, &project, id, &body, clock::now_ms()) {
                    Err(jidoka_factory_store::Error::Message(_)) => Ok(Some(None)),
                    other => other.map(|replied| Some(Some(replied))),
                }
            })
            .await
            .map_err(|message| internal(&message))?
            .ok_or(Error::Refused(answer_request::Refusal::Status404))?
            .ok_or(Error::Refused(answer_request::Refusal::Status409))?;
        Ok(wire::RequestAnswered {
            closed: said
                .closed
                .iter()
                .map(|id| number(id.0))
                .collect::<Result<_, _>>()?,
            delivered: said.delivered.map(|id| number(id.0)).transpose()?,
        })
    }

    async fn decide_step(
        &self,
        request: decide_step::Request,
    ) -> Result<decide_step::Answer, decide_step::Error> {
        let worker = WorkerId(request.id);
        let id = MessageId(cursor(Some(&request.message), "message")?);
        let run = request.body.run;
        let said = self
            .call(move |store| {
                let Some(project) = coordinator::project_of_coordinator(store, &worker)? else {
                    return Ok(None);
                };
                match coordinator::decide(store, &project, id, run, clock::now_ms()) {
                    Err(jidoka_factory_store::Error::Message(_)) => Ok(Some(None)),
                    other => other.map(|replied| Some(Some(replied))),
                }
            })
            .await
            .map_err(|message| internal(&message))?
            .ok_or(Error::Refused(decide_step::Refusal::Status404))?
            .ok_or(Error::Refused(decide_step::Refusal::Status409))?;
        Ok(wire::RequestAnswered {
            closed: said
                .closed
                .iter()
                .map(|id| number(id.0))
                .collect::<Result<_, _>>()?,
            delivered: said.delivered.map(|id| number(id.0)).transpose()?,
        })
    }

    async fn escalate_request(
        &self,
        request: escalate_request::Request,
    ) -> Result<escalate_request::Answer, escalate_request::Error> {
        let worker = WorkerId(request.id);
        let id = MessageId(cursor(Some(&request.message), "message")?);
        let body = request.body.body;
        let made = self
            .call(move |store| {
                let Some(project) = coordinator::project_of_coordinator(store, &worker)? else {
                    return Ok(None);
                };
                match coordinator::escalate(store, &project, id, &body, clock::now_ms()) {
                    Err(jidoka_factory_store::Error::Message(_)) => Ok(Some(None)),
                    other => other.map(|made| Some(Some(made))),
                }
            })
            .await
            .map_err(|message| internal(&message))?
            .ok_or(Error::Refused(escalate_request::Refusal::Status404))?
            .ok_or(Error::Refused(escalate_request::Refusal::Status409))?;
        Ok(wire::RequestEscalated {
            id: number(made.0)?,
        })
    }

    async fn send_notice(
        &self,
        request: send_notice::Request,
    ) -> Result<send_notice::Answer, send_notice::Error> {
        let worker = WorkerId(request.id);
        let body = request.body.body;
        let made = self
            .call(move |store| {
                let Some(project) = coordinator::project_of_coordinator(store, &worker)? else {
                    return Ok(None);
                };
                store
                    .send_notice(&project, &body, clock::now_ms())
                    .map(Some)
            })
            .await
            .map_err(|message| internal(&message))?
            .ok_or(Error::Refused(send_notice::Refusal::Status404))?;
        Ok(wire::NoticeSent {
            id: number(made.0)?,
        })
    }

    async fn ask_for_manager(
        &self,
        request: ask_for_manager::Request,
    ) -> Result<ask_for_manager::Answer, ask_for_manager::Error> {
        let (outpost, ask) = (self.outpost.clone(), request.body);
        let projects = ask.projects;
        let minutes = i64::from(ask.minutes);
        let made = self
            .call(move |store| managers::ask(store, &outpost, &projects, minutes, clock::now_ms()))
            .await
            .map_err(|message| internal(&message))?;
        match made {
            Ok(id) => Ok(wire::ManagerAsked { id }),
            Err(message) => Err(Error::Refused(ask_for_manager::Refusal::Status409(
                wire::Anon2 { message },
            ))),
        }
    }

    async fn take_manager_token(
        &self,
        request: take_manager_token::Request,
    ) -> Result<take_manager_token::Answer, take_manager_token::Error> {
        let (outpost, id) = (self.outpost.clone(), request.id);
        let found = self
            .call(move |store| managers::take(store, &outpost, &id, clock::now_ms()))
            .await
            .map_err(|message| internal(&message))?;
        let reason = match found {
            managers::Taken::Token(given) => return Ok(wire::ManagerToken { token: given }),
            managers::Taken::Pending => wire::ManagerTokenWait::Pending,
            managers::Taken::Denied => wire::ManagerTokenWait::Denied,
            managers::Taken::Gone => wire::ManagerTokenWait::Gone,
        };
        Err(Error::Refused(take_manager_token::Refusal::Status409(
            wire::Anon3 { reason },
        )))
    }

    async fn manager_reply(
        &self,
        request: manager_reply::Request,
    ) -> Result<manager_reply::Answer, manager_reply::Error> {
        let id = MessageId(cursor(Some(&request.message), "message")?);
        let (outpost, admins) = (self.outpost.clone(), Arc::clone(&self.admins));
        let says = request.body;
        let said = self
            .call(move |store| {
                managers::reply(
                    store,
                    &admins,
                    &outpost,
                    &says.token,
                    id,
                    says.head_sha.as_deref(),
                    &says.body,
                    clock::now_ms(),
                )
            })
            .await
            .map_err(|message| internal(&message))?;
        match said {
            Ok(replied) => Ok(wire::RequestAnswered {
                closed: replied
                    .closed
                    .iter()
                    .map(|id| number(id.0))
                    .collect::<Result<_, _>>()?,
                delivered: replied.delivered.map(|id| number(id.0)).transpose()?,
            }),
            Err(managers::Refusal::Token) => Err(Error::Refused(manager_reply::Refusal::Status403)),
            Err(managers::Refusal::Message) => {
                Err(Error::Refused(manager_reply::Refusal::Status409))
            }
        }
    }

    async fn manager_inbox(
        &self,
        request: manager_inbox::Request,
    ) -> Result<manager_inbox::Answer, manager_inbox::Error> {
        let (outpost, admins) = (self.outpost.clone(), Arc::clone(&self.admins));
        let ask = request.body;
        let after = match ask.after {
            Some(c) => u64::try_from(c.0)
                .ok()
                .ok_or(Error::Refused(manager_inbox::Refusal::Status409))?,
            None => 0,
        };
        let open = ask.open.unwrap_or(true);
        let found = self
            .call(move |store| {
                let res = managers::inbox(
                    store,
                    &admins,
                    &outpost,
                    &ask.token,
                    &ask.project,
                    after,
                    open,
                    clock::now_ms(),
                )?;
                match res {
                    Ok(messages) => {
                        let mut out = Vec::with_capacity(messages.len());
                        for (id, m) in messages {
                            let extras = store.message_extras(id)?;
                            out.push((id, m, extras));
                        }
                        Ok(Ok(out))
                    }
                    Err(r) => Ok(Err(r)),
                }
            })
            .await
            .map_err(|message| internal(&message))?;
        match found {
            Ok(messages) => Ok(wire::ManagerInboxPage {
                messages: messages
                    .into_iter()
                    .map(|(id, m, extras)| {
                        let row = jidoka_factory_store::Row::from(&m);
                        Ok(wire::ManagerInboxMessage {
                            id: number(id.0)?,
                            kind: row.kind,
                            body: row.body,
                            answered: matches!(m.state, jidoka_domain::message::State::Closed(_)),
                            head_sha: extras.head,
                            follow_ups: (!extras.follow_ups.is_empty())
                                .then_some(extras.follow_ups),
                        })
                    })
                    .collect::<Result<Vec<_>, manager_inbox::Error>>()?,
            }),
            Err(managers::Refusal::Token) => Err(Error::Refused(manager_inbox::Refusal::Status403)),
            Err(managers::Refusal::Message) => {
                Err(Error::Refused(manager_inbox::Refusal::Status409))
            }
        }
    }

    async fn manager_decide(
        &self,
        request: manager_decide::Request,
    ) -> Result<manager_decide::Answer, manager_decide::Error> {
        let id = MessageId(cursor(Some(&request.message), "message")?);
        let (outpost, admins) = (self.outpost.clone(), Arc::clone(&self.admins));
        let decides = request.body;
        let said = self
            .call(move |store| {
                managers::decide(
                    store,
                    &admins,
                    &outpost,
                    &decides.token,
                    id,
                    decides.run,
                    clock::now_ms(),
                )
            })
            .await
            .map_err(|message| internal(&message))?;
        match said {
            Ok(replied) => Ok(wire::RequestAnswered {
                closed: replied
                    .closed
                    .iter()
                    .map(|id| number(id.0))
                    .collect::<Result<_, _>>()?,
                delivered: replied.delivered.map(|id| number(id.0)).transpose()?,
            }),
            Err(managers::Refusal::Token) => {
                Err(Error::Refused(manager_decide::Refusal::Status403))
            }
            Err(managers::Refusal::Message) => {
                Err(Error::Refused(manager_decide::Refusal::Status409))
            }
        }
    }

    async fn report_events(
        &self,
        request: report_events::Request,
    ) -> Result<report_events::Answer, report_events::Error> {
        let events = request
            .body
            .events
            .iter()
            .map(stored_event)
            .collect::<Result<Vec<_>, _>>()?;
        let outpost = self.outpost.clone();
        let files = Arc::clone(&self.limits_files);
        let held = self
            .call(move |store| {
                let held = store.accept_events(&outpost, &events)?;
                // A Worker is heard when its Event arrives, not when the Driver gets to it: an Event that the Driver must wait at is not a
                // reason for the Workers behind it to look silent.
                let now = clock::now_ms();
                for event in &events {
                    if let Some(said) = crate::silence::said_by(&event.kind) {
                        crate::silence::heard(store, &*files, &event.body, said, now)?;
                    }
                }
                Ok(held)
            })
            .await
            .map_err(|message| internal(&message))?;
        Ok(wire::Held {
            held: number(held)?,
        })
    }

    async fn read_held(
        &self,
        _request: read_held::Request,
    ) -> Result<read_held::Answer, read_held::Error> {
        let outpost = self.outpost.clone();
        let held = self
            .call(move |store| store.held(&outpost))
            .await
            .map_err(|message| internal(&message))?;
        Ok(wire::Held {
            held: number(held)?,
        })
    }

    async fn read_superseded(
        &self,
        request: read_superseded::Request,
    ) -> Result<read_superseded::Answer, read_superseded::Error> {
        let after = cursor(request.after.as_ref(), "after")?;
        let limit = page(request.limit.as_ref())?;
        let rows = self
            .call(move |store| store.superseded_after(after, limit))
            .await
            .map_err(|message| internal(&message))?;
        let superseded = rows
            .into_iter()
            .map(|(seq, worker)| {
                Ok(wire::Superseded {
                    seq: number(seq)?,
                    worker: wire::WorkerId(worker.0),
                })
            })
            .collect::<Result<Vec<_>, read_superseded::Error>>()?;
        let next = superseded
            .last()
            .map_or(number(after)?, |last| last.seq.clone());
        Ok(wire::SupersededPage { superseded, next })
    }

    async fn enrol(&self, request: enrol::Request) -> Result<enrol::Answer, enrol::Error> {
        let now = clock::now_ms();
        let outpost = self.outpost.clone();
        if !self.enrol_limiter.allow(now) {
            let peer = outpost.clone();
            drop(
                self.call_unrestricted(move |store| {
                    store.record_enrolment_refusal(&peer, "rate_limited", now)
                })
                .await,
            );
            return Err(Error::Refused(enrol::Refusal::Status409(wire::Anon4 {
                reason: wire::EnrolRefusal::RateLimited,
            })));
        }
        let Some(hash) = enrolment::parse_and_hash(&request.body.code) else {
            let peer = outpost.clone();
            drop(
                self.call_unrestricted(move |store| {
                    store.record_enrolment_refusal(&peer, "invalid", now)
                })
                .await,
            );
            return Err(Error::Refused(enrol::Refusal::Status409(wire::Anon4 {
                reason: wire::EnrolRefusal::Invalid,
            })));
        };
        let admins = Arc::clone(&self.admins);
        let peer = outpost.clone();
        let outcome = self
            .call_unrestricted(move |store| store.redeem_enrolment(&admins, &peer, &hash, now))
            .await
            .map_err(|message| internal(&message))?;
        match outcome {
            Ok(_) => {
                if let Some(registered) = &self.registered {
                    registered.insert(outpost.clone());
                }
                Ok(wire::EnrolAnswer { outpost })
            }
            Err(why) => Err(Error::Refused(enrol::Refusal::Status409(wire::Anon4 {
                reason: wire_enrol_refusal(why),
            }))),
        }
    }

    async fn read_pending_update(
        &self,
        _: read_pending_update::Request,
    ) -> Result<read_pending_update::Answer, read_pending_update::Error> {
        let outpost = self.outpost.clone();
        let pending = self
            .call(move |store| store.pending_update_for_outpost(&outpost))
            .await
            .map_err(|message| internal(&message))?;
        Ok(wire::UpdateCheck {
            pending: pending.map(|row| wire::PendingUpdate {
                id: row.id,
                status: row.status,
                target_version: row.target_version,
            }),
        })
    }

    async fn report_update_status(
        &self,
        request: report_update_status::Request,
    ) -> Result<report_update_status::Answer, report_update_status::Error> {
        let outpost = self.outpost.clone();
        let report = request.body;
        let now = clock::now_ms();
        let recorded = match report.status.as_str() {
            "in_progress" => {
                self.call(move |store| {
                    store.mark_update_in_progress(
                        &report.id,
                        "outpost",
                        &outpost,
                        report.from_version.as_deref(),
                        now,
                    )
                })
                .await
            }
            "completed" => {
                self.call(move |store| {
                    store.complete_update(
                        &report.id,
                        "outpost",
                        &outpost,
                        report.to_version.as_deref(),
                        now,
                    )
                })
                .await
            }
            "failed" => {
                let raw = report
                    .error
                    .unwrap_or_else(|| "outpost self-update failed".to_owned());
                let err_msg = crate::update::truncate_error(&raw);
                self.call(move |store| {
                    store.fail_update(&report.id, "outpost", &outpost, &err_msg, now)
                })
                .await
            }
            other => {
                return Err(Error::Request(format!(
                    "{other:?}: update status must be in_progress, completed, or failed"
                )));
            }
        }
        .map_err(|message| internal(&message))?;
        Ok(wire::UpdateAck { recorded })
    }
}

fn wire_enrol_refusal(why: StoreEnrolRefusal) -> wire::EnrolRefusal {
    match why {
        StoreEnrolRefusal::Invalid => wire::EnrolRefusal::Invalid,
        StoreEnrolRefusal::Expired => wire::EnrolRefusal::Expired,
        StoreEnrolRefusal::Spent => wire::EnrolRefusal::Spent,
        StoreEnrolRefusal::Cancelled => wire::EnrolRefusal::Cancelled,
        StoreEnrolRefusal::AlreadyRegistered => wire::EnrolRefusal::AlreadyRegistered,
    }
}

/// Serve the link on `endpoint` to the registered Outposts, each with its own service over the one store, and the repositories of the
/// Projects for the configuration of a Role that a Project keeps in its own.
pub fn serve_with<
    S: Store
        + Messages
        + Fleet
        + Registry
        + Managers
        + People
        + Enrolments
        + Quotas
        + jidoka_factory_store::Findings
        + Updates
        + 'static,
>(
    endpoint: Endpoint,
    store: Arc<S>,
    registered: Outposts,
    files: Arc<dyn Files>,
) -> impl std::future::Future<Output = ()> {
    serve_as(endpoint, store, registered, files, Arc::new(Vec::new()))
}

/// [`serve_with`], knowing the Factory admins that the configuration names, whose Access a Manager of theirs has.
pub async fn serve_as<
    S: Store
        + Messages
        + Fleet
        + Registry
        + Managers
        + People
        + Enrolments
        + Quotas
        + jidoka_factory_store::Findings
        + Updates
        + 'static,
>(
    endpoint: Endpoint,
    store: Arc<S>,
    registered: Outposts,
    files: Arc<dyn Files>,
    admins: Arc<Vec<(String, String)>>,
) {
    let limiter = Arc::new(RateLimiter::default());
    jidoka_transport::serve::<Protocol>(endpoint, move |peer| {
        Some(handler(Arc::new(
            Service::new(Arc::clone(&store), peer.to_string())
                .with_files(Arc::clone(&files))
                .with_admins(Arc::clone(&admins))
                .with_enrolment(registered.clone(), Arc::clone(&limiter)),
        )))
    })
    .await;
}
