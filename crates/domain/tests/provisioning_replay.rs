//! Replay every state of `specs/provisioning`, including refused requests and lost replies.

use std::collections::BTreeSet;

use jidoka_domain::provisioning::{Action, Attempt, admits_pin, clears_failure, transition};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::{Deserialize, Deserializer};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(tag = "tag")]
enum Tool {
    #[default]
    Unknown,
    Observed,
    Installed,
    Verified,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(tag = "tag")]
enum Terminal {
    #[default]
    Empty,
    Registered,
    Opening,
    Installing,
    InstallFailed,
    Ready,
    GrantRecorded,
    Published,
    Running,
    Exited,
    Gone,
}

fn phase<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Attempt>, D::Error> {
    #[derive(Deserialize)]
    #[serde(tag = "tag")]
    enum Phase {
        Unregistered,
        Preparing,
        Authorized,
        Started,
        Abandoned,
    }
    Ok(match Phase::deserialize(input)? {
        Phase::Unregistered => None,
        Phase::Preparing => Some(Attempt::Preparing),
        Phase::Authorized => Some(Attempt::Authorized),
        Phase::Started => Some(Attempt::Started),
        Phase::Abandoned => Some(Attempt::Abandoned),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "compares the full Quint state"
)]
struct Replay {
    pin: i64,
    observed: i64,
    tool: Tool,
    advertised: i64,
    claimed: bool,
    superseded: bool,
    completed: bool,
    attempt: u8,
    bound: i64,
    #[serde(deserialize_with = "phase")]
    phase: Option<Attempt>,
    expired: bool,
    terminal: Terminal,
    grant: bool,
    faults: BTreeSet<u8>,
    failure: bool,
    allowed: bool,
    stale: bool,
    active: u8,
    lost_ack: bool,
    repaired: bool,
}

impl State<Replay> for Replay {
    fn from_driver(driver: &Replay) -> anyhow::Result<Self> {
        Ok(driver.clone())
    }
}

impl Replay {
    fn admits(&self, advertised: i64) -> bool {
        admits_pin(
            self.pin,
            (self.tool == Tool::Verified).then_some(self.observed),
            (advertised != 0).then_some(advertised),
        )
    }

    fn request(&mut self, action: Action, same: bool) {
        // Both stores first join the current Worker to the claim. An accepted done can
        // precede confirmation of exec, but cannot admit another Run.
        if !self.claimed || self.superseded || (self.completed && action != Action::Started) {
            self.allowed = false;
            return;
        }
        let eligible = matches!(action, Action::Begin | Action::Authorize)
            && self.admits(self.advertised)
            && (!same || self.bound == self.pin)
            && (self.phase != Some(Attempt::Started) || self.terminal == Terminal::Exited);
        let next = transition(self.phase, same, action, eligible, self.expired);
        self.allowed = next.is_some();
        self.phase = next.or(self.phase);
    }

    fn begin(&mut self, same: bool) {
        self.request(Action::Begin, same);
        if !self.allowed {
            return;
        }
        if !same {
            self.attempt += 1;
            self.bound = self.pin;
            self.expired = false;
            self.grant = false;
            self.lost_ack = false;
        }
        if !same || self.terminal == Terminal::Empty {
            self.terminal = Terminal::Registered;
        }
    }

    fn report(&mut self, source: u8, success: bool) {
        if success {
            let removed = self.faults.remove(&source);
            if clears_failure(removed, !self.faults.is_empty()) {
                self.failure = false;
            }
        } else {
            self.faults.insert(source);
            self.failure = true;
        }
    }
}

impl Driver for Replay {
    type State = Self;

    fn config() -> Config {
        Config {
            state: &["s"],
            nondet: &[],
        }
    }

    fn step(&mut self, step: &Step) -> quint_connect::Result {
        switch!(step {
            init => *self = Self { pin: 1, ..Self::default() },
            changePin(replacement: i64) => self.pin = replacement,
            observe => {
                self.observed = self.pin;
                self.tool = Tool::Observed;
            },
            install => self.tool = Tool::Installed,
            verify => self.tool = Tool::Verified,
            advertise => {
                self.allowed = self.admits(self.observed);
                if self.allowed {
                    self.advertised = self.observed;
                }
            },
            claim => {
                self.claimed = self.admits(self.advertised);
                self.allowed = self.claimed;
            },
            supersede => self.superseded = true,
            expire => self.expired = true,
            begin => self.begin(false),
            repeatBegin => self.begin(true),
            saveDecision => self.terminal = Terminal::Opening,
            open => self.terminal = Terminal::Installing,
            prepared(success: bool) => {
                self.repaired = success && self.faults.contains(&1);
                self.report(1, success);
                self.terminal = if success { Terminal::Ready } else { Terminal::InstallFailed };
            },
            otherProject(success: bool) => self.report(2, success),
            authorize(old: bool) => {
                self.request(Action::Authorize, !old);
                self.grant = self.allowed;
                self.stale |= self.grant && (old || self.superseded || self.expired || !self.claimed
                    || self.tool != Tool::Verified || self.bound != self.pin
                    || self.observed != self.pin || self.advertised != self.pin);
            },
            recordGrant => self.terminal = Terminal::GrantRecorded,
            publishGrant => {
                self.grant = false;
                self.terminal = Terminal::Published;
            },
            launch => {
                self.terminal = Terminal::Running;
                self.active += 1;
            },
            acceptDone => self.completed = true,
            acknowledge => self.request(Action::Started, true),
            terminalGone => {
                self.terminal = Terminal::Gone;
                self.grant = false;
            },
            abandon => self.request(Action::Abandon, true),
            finishRun => {
                self.terminal = Terminal::Exited;
                self.active -= 1;
            },
            restart => {
                self.observed = 0;
                self.advertised = 0;
                self.tool = Tool::Unknown;
                self.grant = false;
                if self.terminal == Terminal::Registered {
                    self.terminal = Terminal::Empty;
                }
                self.lost_ack |= matches!(self.terminal, Terminal::Running | Terminal::Exited)
                    && self.phase == Some(Attempt::Authorized);
            },
        })
    }
}

#[quint_run(
    spec = "../../specs/provisioning/provisioning.qnt",
    max_samples = 300,
    max_steps = 50
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn provisioning_agrees_after_each_request_effect_and_restart() -> impl Driver {
    Replay::default()
}
