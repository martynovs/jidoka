//! The replay of `specs/silence`: executions of the Quint model run against `jidoka_domain::silence`, the state compared after each step.
//! `just quint` runs it.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use jidoka_domain::silence::{Watch, Watched};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

/// What the model says: a Decision request makes a Worker wait three ticks, and a done for ever.
const WAIT: i64 = 3;
const FOREVER: i64 = 1000;

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    heard: i64,
    limit: i64,
    waiting_until: i64,
    faulty: bool,
    wrq_busy: bool,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    workers: BTreeMap<String, Row>,
    open: BTreeSet<String>,
    link_quiet: bool,
    now: i64,
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            workers: driver
                .workers
                .iter()
                .map(|(worker, watched)| {
                    (
                        worker.clone(),
                        Row {
                            heard: watched.heard,
                            limit: watched.limit,
                            waiting_until: watched.waiting_until,
                            faulty: watched.faulty,
                            wrq_busy: driver.wrq_busy.contains(worker),
                        },
                    )
                })
                .collect(),
            open: driver.open.clone(),
            link_quiet: driver.link_quiet,
            now: driver.now,
        })
    }
}

/// What the shell keeps between looks: the Workers, the Failures open, the link and the clock. The rules are the code's `Watch`.
#[derive(Default)]
struct Replay {
    workers: BTreeMap<String, Watched>,
    open: BTreeSet<String>,
    wrq_busy: BTreeSet<String>,
    link_quiet: bool,
    now: i64,
}

impl Replay {
    fn heard(&mut self, worker: &str, waiting_until: Option<i64>) {
        if let Some(watched) = self.workers.get_mut(worker) {
            watched.heard = self.now;
            if let Some(until) = waiting_until {
                watched.waiting_until = until;
            }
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
            place(w: String, limit: i64) => {
                self.workers.insert(w, Watched { heard: self.now, limit, waiting_until: 0, faulty: false });
            },
            hear(w: String) => {
                self.heard(&w, None);
            },
            ask(w: String) => {
                self.heard(&w, Some(self.now + WAIT));
            },
            finish(w: String) => {
                self.heard(&w, Some(FOREVER));
            },
            close(w: String) => {
                self.workers.remove(&w);
                self.open.remove(&w);
                self.wrq_busy.remove(&w);
            },
            fault(w: String, faulty: bool) => {
                if let Some(watched) = self.workers.get_mut(&w) {
                    watched.faulty = faulty;
                }
            },
            wrq(w: String, busy: bool) => {
                if busy {
                    self.wrq_busy.insert(w);
                } else {
                    self.wrq_busy.remove(&w);
                }
            },
            link(quiet: bool) => {
                self.link_quiet = quiet;
            },
            tick => {
                self.now += 1;
            },
            sweep => {
                let swept = Watch::restore(self.workers.clone(), self.open.clone(), self.link_quiet)
                    .with_wrq_busy(self.wrq_busy.clone())
                    .sweep(self.now);
                self.open.extend(swept.opened);
                for worker in swept.cleared {
                    self.open.remove(&worker);
                }
            },
        })
    }
}

#[quint_run(
    spec = "../../specs/silence/silence.qnt",
    max_samples = 200,
    max_steps = 25
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn the_silence_runs_as_its_model() -> impl Driver {
    Replay::default()
}
