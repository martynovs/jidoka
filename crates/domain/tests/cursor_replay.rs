//! The replay of `specs/event-cursors`: executions of the Quint model run against `jidoka_domain::cursor`, the state compared after
//! each step. `just quint` runs it.

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use jidoka_domain::cursor::{Batch, Held, Sender};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
struct Link {
    first: u64,
    last: u64,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    n: u64,
    sent: u64,
    heard_held: u64,
    have: BTreeSet<u64>,
    in_flight: BTreeSet<Link>,
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            n: driver.sender.recorded(),
            sent: driver.sender.sent(),
            heard_held: driver.sender.heard(),
            have: (1..=driver.held.up_to()).collect(),
            in_flight: driver
                .in_flight
                .iter()
                .map(|batch| Link {
                    first: batch.first,
                    last: batch.last,
                })
                .collect(),
        })
    }
}

#[derive(Default)]
struct Replay {
    sender: Sender,
    held: Held,
    in_flight: BTreeSet<Batch>,
}

impl Replay {
    fn put(&mut self, batch: Option<Batch>) -> Result<()> {
        let batch = batch.ok_or_else(|| anyhow::anyhow!("the code has nothing to send"))?;
        self.in_flight.insert(batch);
        Ok(())
    }

    fn take(&mut self, link: &Link) -> Result<Batch> {
        let batch = Batch {
            first: link.first,
            last: link.last,
        };
        ensure!(
            self.in_flight.remove(&batch),
            "{batch:?} is not on the link"
        );
        Ok(batch)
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
            record => self.sender.record(),
            send(l: u64) => {
                let batch = self.sender.send(l);
                self.put(batch)?;
            },
            resend(l: u64) => {
                let batch = self.sender.resend(l);
                self.put(batch)?;
            },
            deliver(b: Link) => {
                let batch = self.take(&b)?;
                self.held.receive(batch);
            },
            lose(b: Link) => {
                self.take(&b)?;
            },
            hear(h: u64) => {
                ensure!(h <= self.held.up_to(), "the model heard more than is held");
                ensure!(self.sender.hear(h), "the code took an older answer");
            },
            restart => {
                self.sender.restart();
                self.in_flight.clear();
            },
        })
    }
}

#[quint_run(
    spec = "../../specs/event-cursors/cursors.qnt",
    max_samples = 200,
    max_steps = 30
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn the_event_cursors_run_as_their_model() -> impl Driver {
    Replay::default()
}
