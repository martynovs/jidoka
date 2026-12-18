//! The replay of `specs/hosts`: executions of the Quint model run against `jidoka_domain::hosts`, the state compared after each step.
//! `just quint` runs it.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use jidoka_domain::hosts::{Hosts, Placed};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

/// The model's Hosts: the first has two slots and the other one.
fn slots_of(host: i64) -> usize {
    if host == 1 { 2 } else { 1 }
}

/// The model gives the Worker that takes another's place the other's number and ten.
const REPLACEMENT: i64 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Row {
    host: i64,
    fast: i64,
    slow: i64,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Observed {
    faulty: BTreeMap<i64, i64>,
    pressured: BTreeSet<i64>,
    workers: BTreeMap<i64, Row>,
    now: i64,
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            faulty: driver.faulty.clone(),
            pressured: driver.pressured.clone(),
            workers: driver.workers.clone(),
            now: driver.now,
        })
    }
}

/// What the shell keeps between looks: the Hosts that have a fault or pressure, the Workers and the clock. The rules are the code's `Hosts`.
#[derive(Default)]
struct Replay {
    faulty: BTreeMap<i64, i64>,
    pressured: BTreeSet<i64>,
    workers: BTreeMap<i64, Row>,
    now: i64,
}

/// A Worker's id as the code spells it: its number, so that the order of the ids is the order of the numbers.
fn worker_name(number: i64) -> String {
    format!("{number:03}")
}

impl Replay {
    /// The code's view of what the shell keeps.
    fn hosts(&self) -> Hosts {
        let slots = [1, 2]
            .into_iter()
            .map(|host| (host.to_string(), slots_of(host)))
            .collect();
        let faulty = self
            .faulty
            .iter()
            .map(|(host, since)| (host.to_string(), *since))
            .collect();
        let workers = self
            .workers
            .iter()
            .map(|(worker, row)| {
                (
                    worker_name(*worker),
                    Placed {
                        host: row.host.to_string(),
                        fast: row.fast,
                        slow: row.slow,
                    },
                )
            })
            .collect();
        let pressured = self.pressured.iter().map(ToString::to_string).collect();
        Hosts::restore(slots, faulty, workers).with_pressured(pressured)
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
            place(w: i64, h: i64, fast: i64, slow: i64) => {
                if self.hosts().takes(&h.to_string(), fast, self.now) {
                    self.workers.insert(w, Row { host: h, fast, slow });
                }
            },
            close(w: i64) => {
                self.workers.remove(&w);
            },
            fault(h: i64) => {
                self.faulty.insert(h, self.now);
            },
            clear(h: i64) => {
                self.faulty.remove(&h);
            },
            pressure(h: i64) => {
                self.pressured.insert(h);
            },
            relieve(h: i64) => {
                self.pressured.remove(&h);
            },
            tick => {
                self.now += 1;
            },
            sweep => {
                for moved in self.hosts().sweep(self.now) {
                    let number: i64 = moved.worker.parse()?;
                    let to: i64 = moved.to.parse()?;
                    if let Some(old) = self.workers.remove(&number) {
                        self.workers.insert(number + REPLACEMENT, Row { host: to, ..old });
                    }
                }
            },
        })
    }
}

#[quint_run(
    spec = "../../specs/hosts/hosts.qnt",
    max_samples = 200,
    max_steps = 25
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn the_hosts_run_as_their_model() -> impl Driver {
    Replay::default()
}
