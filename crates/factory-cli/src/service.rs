//! The Factory's side of the link: the contract's operations, answered from the store and for one registered Outpost.

use std::collections::BTreeSet;
use std::sync::Arc;

use jidoka_domain::command::CommandId;
use jidoka_factory_store::{Answer, Event, Status, Store, Stored};
use jidoka_protocol::client::Error;
use jidoka_protocol::client::jidoka_link::{
    Api, claim, read_commands, read_held, read_superseded, report_events,
};
use jidoka_protocol::irpc::jidoka_link::{Protocol, handler};
use jidoka_protocol::types as wire;
use jidoka_transport::{Endpoint, EndpointId};

use crate::clock;

const DEFAULT_PAGE: u32 = 100;
const MAX_PAGE: u32 = 1000;

/// The link as one Outpost sees it: every call is the Outpost's own, so the Events it reports are kept as its stream.
pub struct Service<S> {
    store: Arc<S>,
    outpost: String,
}

impl<S: Store + 'static> Service<S> {
    /// The service for the Outpost with endpoint id `outpost`.
    #[must_use]
    pub fn new(store: Arc<S>, outpost: String) -> Self {
        Self { store, outpost }
    }

    /// Run a store call off the async threads: the port is blocking.
    async fn call<T: Send + 'static>(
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

fn internal<R: std::fmt::Debug>(message: &str) -> Error<R> {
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
        wire::EventBody::WorkerExited(_) => "worker_exited",
        wire::EventBody::WorkerStopped(_) => "worker_stopped",
        wire::EventBody::GrantDropped(_) => "grant_dropped",
        wire::EventBody::AgentDone(_) => "agent_done",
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

impl<S: Store + 'static> Api for Service<S> {
    async fn read_commands(
        &self,
        request: read_commands::Request,
    ) -> Result<read_commands::Answer, read_commands::Error> {
        let after = cursor(request.after.as_ref(), "after")?;
        let limit = page(request.limit.as_ref())?;
        let stored = self
            .call(move |store| store.commands_after(after, limit))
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
        let answer = self
            .call(move |store| store.claim(id, at))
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
        let held = self
            .call(move |store| store.accept_events(&outpost, &events))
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
}

/// Serve the link on `endpoint` to the registered Outposts, each with its own service over the one store.
pub async fn serve<S: Store + 'static>(
    endpoint: Endpoint,
    store: Arc<S>,
    registered: BTreeSet<EndpointId>,
) {
    jidoka_transport::serve::<Protocol>(endpoint, move |peer| {
        registered
            .contains(&peer)
            .then(|| handler(Arc::new(Service::new(Arc::clone(&store), peer.to_string()))))
    })
    .await;
}
