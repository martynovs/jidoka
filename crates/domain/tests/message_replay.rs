//! The replay of `specs/inbox`: executions of the Quint model run against `jidoka_domain::message`, the state compared after each step.
//! `just quint` runs it.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail, ensure};
use jidoka_domain::failure::FailureId;
use jidoka_domain::message::{Book, Inbox, Kind, MessageId, Replier, Sender, State as Standing};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Msg {
    kind: String,
    inbox: String,
    from: String,
    refers: u64,
    failure: u64,
    hidden: bool,
    open: bool,
    by: String,
    follow_ups: usize,
    head: u64,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    msgs: BTreeMap<u64, Msg>,
    next_id: u64,
    resolved: BTreeSet<u64>,
    current_head: u64,
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            msgs: driver
                .book
                .messages()
                .iter()
                .map(|(id, message)| {
                    let kind = match message.kind {
                        Kind::DecisionRequest => "request",
                        Kind::Escalation => "escalation",
                        Kind::Handoff => "handoff",
                        Kind::Notice => "notice",
                        Kind::Reply => "reply",
                        Kind::Alert => "alert",
                        Kind::Input => "input",
                    };
                    let inbox = match message.inbox {
                        Inbox::Coordinator => "coord",
                        Inbox::Human => "human",
                        Inbox::Agent { .. } => "agent",
                        Inbox::Outpost(_) => "outpost",
                    };
                    let from = match message.from {
                        Some(Sender::Agent { .. }) => "agent",
                        // A request about a Step is answered as the Factory's own: nothing is delivered.
                        Some(Sender::Machine | Sender::Step { .. }) => "machine",
                        None => "none",
                    };
                    let by = match &message.state {
                        Standing::Closed(Some((Replier::Coordinator, _))) => "coord",
                        Standing::Closed(Some((Replier::Person, _))) => "person",
                        _ => "none",
                    };
                    (
                        id.0,
                        Msg {
                            kind: kind.to_owned(),
                            inbox: inbox.to_owned(),
                            from: from.to_owned(),
                            refers: message.refers.map_or(0, |refers| refers.0),
                            failure: message.failure.map_or(0, |failure| failure.0),
                            hidden: message.hidden,
                            open: message.state == Standing::Open,
                            by: by.to_owned(),
                            follow_ups: driver.book.follow_ups(*id).len(),
                            head: driver
                                .book
                                .head_of(*id)
                                .and_then(|h| h.parse().ok())
                                .unwrap_or(0),
                        },
                    )
                })
                .collect(),
            next_id: driver.book.next_id().0,
            resolved: driver.resolved.clone(),
            current_head: driver.current_head,
        })
    }
}

struct Replay {
    book: Book,
    /// The Failures that are over, which the Book is not told of except by hiding their Alerts.
    resolved: BTreeSet<u64>,
    current_head: u64,
}

impl Default for Replay {
    fn default() -> Self {
        Self {
            book: Book::default(),
            resolved: BTreeSet::new(),
            current_head: 1,
        }
    }
}

impl Driver for Replay {
    type State = Observed;

    fn config() -> Config {
        Config {
            state: &["s"],
            nondet: &[],
        }
    }

    fn step(&mut self, step: &Step) -> quint_connect::Result {
        switch!(step {
            init => *self = Self::default(),
            stop => {},
            sendRequest(from: String) => {
                let from = if from == "agent" {
                    Sender::Agent { issue: "p#1".to_owned(), role: "developer".to_owned() }
                } else {
                    Sender::Machine
                };
                self.book.request("p", from, "a request");
            },
            sendHandoff => {
                self.book
                    .hand_off_for_head("p", &self.current_head.to_string(), "a handoff");
            },
            sendNotice => {
                self.book.notice("p", "a notice");
            },
            escalate(id: u64) => {
                if let Err(refusal) = self.book.escalate(MessageId(id), "an escalation") {
                    bail!("the model escalated what the code refuses: {refusal:?}");
                }
            },
            followUp(id: u64) => {
                if let Err(refusal) = self.book.follow_up(MessageId(id), "a follow-up") {
                    bail!("the model followed up where the code refuses: {refusal:?}");
                }
            },
            branchMove => {
                self.current_head += 1;
            },
            alert(f: u64, inbox: String) => {
                ensure!(!self.resolved.contains(&f), "the model sent an Alert about a Failure that is over");
                let inbox = match inbox.as_str() {
                    "coord" => Inbox::Coordinator,
                    "human" => Inbox::Human,
                    _ => Inbox::Outpost("o1".to_owned()),
                };
                self.book.alert(Some("p"), inbox, FailureId(f), "an alert");
            },
            resolveFailure(f: u64) => {
                ensure!(self.resolved.insert(f), "the model resolved a Failure that is over");
                self.book.hide_alerts(FailureId(f));
            },
            reply(id: u64, by: String) => {
                let by = if by == "coord" { Replier::Coordinator } else { Replier::Person };
                let head = self.current_head.to_string();
                if let Err(refusal) = self.book.decide(MessageId(id), by, Some(&head), "a reply") {
                    bail!("the model replied where the code refuses: {refusal:?}");
                }
            },
        })
    }
}

#[quint_run(
    spec = "../../specs/inbox/inbox.qnt",
    max_samples = 200,
    max_steps = 25
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn the_inbox_runs_as_its_model() -> impl Driver {
    Replay::default()
}
