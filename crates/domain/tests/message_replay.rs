//! The replay of `specs/inbox`: executions of the Quint model run against `jidoka_domain::message`, the state compared after each step.
//! `just quint` runs it.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use jidoka_domain::message::{Book, Inbox, Kind, MessageId, Replier, Sender, State as Standing};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Msg {
    kind: String,
    inbox: String,
    from: String,
    refers: u64,
    open: bool,
    by: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    msgs: BTreeMap<u64, Msg>,
    next_id: u64,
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
                    };
                    let inbox = match message.inbox {
                        Inbox::Coordinator => "coord",
                        Inbox::Human => "human",
                        Inbox::Agent { .. } => "agent",
                    };
                    let from = match message.from {
                        Some(Sender::Agent { .. }) => "agent",
                        Some(Sender::Machine) => "machine",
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
                            open: message.state == Standing::Open,
                            by: by.to_owned(),
                        },
                    )
                })
                .collect(),
            next_id: driver.book.next_id().0,
        })
    }
}

#[derive(Default)]
struct Replay {
    book: Book,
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
            sendRequest(from: String) => {
                let from = if from == "agent" {
                    Sender::Agent { issue: "p#1".to_owned(), role: "developer".to_owned() }
                } else {
                    Sender::Machine
                };
                self.book.request("p", from, "a request");
            },
            sendHandoff => {
                self.book.hand_off("p", "a handoff");
            },
            sendNotice => {
                self.book.notice("p", "a notice");
            },
            escalate(id: u64) => {
                if let Err(refusal) = self.book.escalate(MessageId(id), "an escalation") {
                    bail!("the model escalated what the code refuses: {refusal:?}");
                }
            },
            reply(id: u64, by: String) => {
                let by = if by == "coord" { Replier::Coordinator } else { Replier::Person };
                if let Err(refusal) = self.book.reply(MessageId(id), by, "a reply") {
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
