//! The replay of `specs/command-lifecycle`: executions of the Quint model run against `jidoka_domain::command`, the state compared after
//! each step. `just quint` runs it.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail, ensure};
use jidoka_domain::command::{Claim, CommandId, Factory, Outcome, Outpost, Status, WorkerId};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(tag = "tag")]
enum Standing {
    Offered,
    Claimed,
    Voided,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Cmd {
    worker: String,
    status: Standing,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
struct Answer {
    id: u64,
    worker: String,
    granted: bool,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    current: String,
    superseded: BTreeSet<String>,
    cmds: BTreeMap<u64, Cmd>,
    next_id: u64,
    known: BTreeSet<u64>,
    applied: BTreeSet<u64>,
    seen: BTreeSet<String>,
    agents: BTreeSet<String>,
    start_log: Vec<u64>,
    stopped: BTreeSet<String>,
    asked: BTreeSet<u64>,
    answers: BTreeSet<Answer>,
}

fn names(workers: &BTreeSet<WorkerId>) -> BTreeSet<String> {
    workers.iter().map(|worker| worker.0.clone()).collect()
}

fn ids(commands: &BTreeSet<CommandId>) -> BTreeSet<u64> {
    commands.iter().map(|id| id.0).collect()
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            current: driver
                .factory
                .current()
                .map_or_else(|| "none".to_owned(), |worker| worker.0.clone()),
            superseded: names(driver.factory.superseded()),
            cmds: driver
                .factory
                .commands()
                .iter()
                .map(|(id, record)| {
                    let status = match record.status {
                        Status::Offered => Standing::Offered,
                        Status::Claimed => Standing::Claimed,
                        Status::Voided => Standing::Voided,
                    };
                    (
                        id.0,
                        Cmd {
                            worker: record.worker.0.clone(),
                            status,
                        },
                    )
                })
                .collect(),
            next_id: driver.factory.next_id().0,
            known: ids(driver.outpost.known()),
            applied: ids(driver.outpost.applied()),
            seen: names(driver.outpost.seen()),
            agents: names(driver.outpost.agents()),
            start_log: driver.start_log.clone(),
            stopped: names(&driver.stopped),
            asked: ids(&driver.asked),
            answers: driver
                .answers
                .iter()
                .map(|claim| Answer {
                    id: claim.id.0,
                    worker: claim.worker.0.clone(),
                    granted: claim.granted,
                })
                .collect(),
        })
    }
}

/// The two machines and the link between them, which a restart of the Outpost empties.
#[derive(Default)]
struct Replay {
    factory: Factory,
    outpost: Outpost,
    asked: BTreeSet<CommandId>,
    answers: BTreeSet<Claim>,
    start_log: Vec<u64>,
    stopped: BTreeSet<WorkerId>,
}

impl Replay {
    fn answer(&mut self, answer: &Answer) -> Result<Claim> {
        let claim = Claim {
            id: CommandId(answer.id),
            worker: WorkerId(answer.worker.clone()),
            granted: answer.granted,
        };
        ensure!(
            self.answers.remove(&claim),
            "no answer {answer:?} on the link"
        );
        Ok(claim)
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
            place(w: String) => {
                if let Err(refusal) = self.factory.place(WorkerId(w)) {
                    bail!("the model placed a Worker that the code refuses: {refusal:?}");
                }
            },
            supersede(w: String) => {
                if let Err(refusal) = self.factory.supersede(WorkerId(w)) {
                    bail!("the model superseded a Worker that the code refuses: {refusal:?}");
                }
            },
            close => {
                if let Err(refusal) = self.factory.close() {
                    bail!("the model closed a Worker that the code refuses: {refusal:?}");
                }
            },
            answerClaim(id: u64) => {
                let id = CommandId(id);
                ensure!(self.asked.remove(&id), "the claim of {id:?} was not asked for");
                let Some(claim) = self.factory.claim(id) else {
                    bail!("the model answered a claim for {id:?}, which the Factory has not recorded");
                };
                self.answers.insert(claim);
            },
            read => {
                let recorded: Vec<CommandId> = self.factory.commands().keys().copied().collect();
                self.outpost.read(recorded);
            },
            ask(id: u64) => {
                let id = CommandId(id);
                ensure!(self.outpost.wants_claim(id), "the Outpost has no use for a claim of {id:?}");
                self.asked.insert(id);
            },
            applyGrant(a: Answer) => {
                ensure!(a.granted, "applyGrant takes a granted answer");
                let claim = self.answer(&a)?;
                if self.outpost.receive(&claim) == Outcome::Started {
                    self.start_log.push(claim.id.0);
                }
            },
            takeRefusal(a: Answer) => {
                ensure!(!a.granted, "takeRefusal takes a refusal");
                let claim = self.answer(&a)?;
                ensure!(
                    self.outpost.receive(&claim) == Outcome::Refused,
                    "a refusal started something"
                );
            },
            crash => {
                self.asked.clear();
                self.answers.clear();
            },
            reconcile => {
                let stopped = self.outpost.reconcile(self.factory.superseded());
                self.stopped.extend(stopped);
            },
        })
    }
}

// r[verify adr-0006]
#[quint_run(
    spec = "../../specs/command-lifecycle/command.qnt",
    max_samples = 200,
    max_steps = 25
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn the_command_lifecycle_runs_as_its_model() -> impl Driver {
    Replay::default()
}
