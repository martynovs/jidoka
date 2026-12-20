//! Replay `specs/run-watchdogs/run_watchdogs.qnt` against `jidoka_domain::run_watchdogs`.

use jidoka_domain::run_watchdogs::{
    DEFAULT_REFUSAL_LIMIT, DEFAULT_RESTART_LIMIT, ProviderFault, RunWatchdogs, WatchdogAction,
    WatchdogFailure, classify_provider_error,
};
use quint_connect::{Config, Driver, Result, State, Step, quint_run, switch};
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors Quint model state record"
)]
struct Observed {
    #[serde(rename = "gen")]
    generation: u64,
    session: u64,
    overflows: u32,
    refusals: u32,
    restarts: u32,
    unread: u32,
    redelivered: u32,
    in_wrq: bool,
    failure: String,
    late_mutated: bool,
    auth_restarted: bool,
    outage_burned_restart: bool,
    watchdog_fired_in_wrq: bool,
    renewed: u32,
    outage_backoffs: u32,
    refusal_failures: u32,
    watchdog_cuts: u32,
    late_ignored: u32,
    steps: u32,
}

#[derive(Default)]
struct Replay {
    w: RunWatchdogs,
    renewed: u32,
    outage_backoffs: u32,
    refusal_failures: u32,
    watchdog_cuts: u32,
    late_ignored: u32,
    steps: u32,
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        Ok(Self {
            generation: driver.w.generation,
            session: driver.w.session,
            overflows: driver.w.overflows,
            refusals: driver.w.refusals,
            restarts: driver.w.restarts,
            unread: driver.w.unread,
            redelivered: driver.w.redelivered,
            in_wrq: driver.w.in_wrq,
            failure: driver
                .w
                .failure
                .map_or_else(|| "none".to_owned(), |f| f.as_str().to_owned()),
            late_mutated: false,
            auth_restarted: false,
            outage_burned_restart: false,
            watchdog_fired_in_wrq: false,
            renewed: driver.renewed,
            outage_backoffs: driver.outage_backoffs,
            refusal_failures: driver.refusal_failures,
            watchdog_cuts: driver.watchdog_cuts,
            late_ignored: driver.late_ignored,
            steps: driver.steps,
        })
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

    fn step(&mut self, step: &Step) -> Result {
        switch!(step {
            init => {
                *self = Self {
                    w: RunWatchdogs::new(DEFAULT_RESTART_LIMIT, DEFAULT_REFUSAL_LIMIT, 1),
                    ..Self::default()
                };
            },
            working(g: u64) => {
                if self.w.working(g) == WatchdogAction::IgnoredLate {
                    self.late_ignored += 1;
                }
                self.steps += 1;
            },
            contextOverflow => {
                if matches!(self.w.context_overflow(), WatchdogAction::RenewSession { .. }) {
                    self.renewed += 1;
                }
                self.steps += 1;
            },
            providerAuthFailed => {
                let _ = self.w.provider_auth_failed();
                self.steps += 1;
            },
            providerOutage => {
                if self.w.provider_outage() == WatchdogAction::BackOff {
                    self.outage_backoffs += 1;
                }
                self.steps += 1;
            },
            providerRefusal => {
                if self.w.provider_refusal() == WatchdogAction::OpenFailure(WatchdogFailure::ProviderRefusal) {
                    self.refusal_failures += 1;
                }
                self.steps += 1;
            },
            setWrq(busy: bool) => {
                self.w.set_wrq(busy);
                self.steps += 1;
            },
            inferenceTimeout => {
                if matches!(self.w.inference_timeout(), WatchdogAction::RestartWithTimeLimitNote { .. }) {
                    self.watchdog_cuts += 1;
                }
                self.steps += 1;
            },
            stop => {},
        })
    }
}

#[quint_run(
    spec = "../../specs/run-watchdogs/run_watchdogs.qnt",
    max_samples = 200,
    max_steps = 25
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn run_watchdogs_model_replays_against_domain() -> impl Driver {
    Replay::default()
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "covers all RunWatchdogs state transitions"
)]
fn run_watchdogs_unit_transitions_and_strict_provider_classifier() {
    let mut w = RunWatchdogs::default();
    assert_eq!(w.working(0), WatchdogAction::IgnoredLate);
    assert_eq!(w.working(1), WatchdogAction::Continue);

    assert_eq!(
        w.context_overflow(),
        WatchdogAction::RenewSession {
            generation: 2,
            session: 2,
            redeliver: 1
        }
    );
    assert_eq!(w.working(1), WatchdogAction::IgnoredLate);
    assert_eq!(
        w.context_overflow(),
        WatchdogAction::OpenFailure(WatchdogFailure::ContextOverflow)
    );
    assert_eq!(w.failure, Some(WatchdogFailure::ContextOverflow));
    assert_eq!(
        w.context_overflow(),
        WatchdogAction::OpenFailure(WatchdogFailure::ContextOverflow)
    );

    let mut w2 = RunWatchdogs::default();
    w2.set_wrq(true);
    assert_eq!(w2.inference_timeout(), WatchdogAction::Continue);
    w2.set_wrq(false);
    assert!(matches!(
        w2.inference_timeout(),
        WatchdogAction::RestartWithTimeLimitNote { generation: 2, .. }
    ));
    assert!(matches!(
        w2.inference_timeout(),
        WatchdogAction::RestartWithTimeLimitNote { generation: 3, .. }
    ));
    assert_eq!(
        w2.inference_timeout(),
        WatchdogAction::OpenFailure(WatchdogFailure::RestartsExhausted)
    );
    assert_eq!(
        w2.inference_timeout(),
        WatchdogAction::OpenFailure(WatchdogFailure::RestartsExhausted)
    );
    assert_eq!(
        w2.working(3),
        WatchdogAction::OpenFailure(WatchdogFailure::RestartsExhausted)
    );

    let mut w3 = RunWatchdogs::default();
    assert_eq!(w3.provider_outage(), WatchdogAction::BackOff);
    assert_eq!(w3.restarts, 0);
    assert_eq!(w3.provider_refusal(), WatchdogAction::Continue);
    assert_eq!(w3.provider_refusal(), WatchdogAction::Continue);
    assert_eq!(
        w3.provider_refusal(),
        WatchdogAction::OpenFailure(WatchdogFailure::ProviderRefusal)
    );
    assert_eq!(
        w3.provider_refusal(),
        WatchdogAction::OpenFailure(WatchdogFailure::ProviderRefusal)
    );
    assert_eq!(
        w3.provider_outage(),
        WatchdogAction::OpenFailure(WatchdogFailure::ProviderRefusal)
    );

    let mut w4 = RunWatchdogs::default();
    assert_eq!(
        w4.provider_auth_failed(),
        WatchdogAction::OpenFailure(WatchdogFailure::ProviderAuthFailed)
    );
    assert_eq!(w4.restarts, 0);
    assert_eq!(
        w4.provider_auth_failed(),
        WatchdogAction::OpenFailure(WatchdogFailure::ProviderAuthFailed)
    );

    // Strict classifier: HTTP/machine codes only, never free-text prose.
    assert_eq!(
        classify_provider_error(Some(401), None),
        Some(ProviderFault::AuthFailed)
    );
    assert_eq!(
        classify_provider_error(None, Some("invalid_api_key")),
        Some(ProviderFault::AuthFailed)
    );
    assert_eq!(
        classify_provider_error(Some(429), None),
        Some(ProviderFault::Outage)
    );
    assert_eq!(
        classify_provider_error(None, Some("overloaded_error")),
        Some(ProviderFault::Outage)
    );
    assert_eq!(
        classify_provider_error(Some(400), None),
        Some(ProviderFault::Refusal)
    );
    assert_eq!(
        classify_provider_error(None, Some("auth token expired in user prose")),
        None
    );
    assert_eq!(classify_provider_error(Some(200), None), None);
    assert_eq!(
        WatchdogFailure::ContextOverflow.as_str(),
        "context_overflow"
    );
    assert_eq!(
        WatchdogFailure::ProviderAuthFailed.as_str(),
        "provider_auth_failed"
    );
    assert_eq!(
        WatchdogFailure::ProviderRefusal.as_str(),
        "provider_refusal"
    );
    assert_eq!(
        WatchdogFailure::RestartsExhausted.as_str(),
        "restarts_exhausted"
    );
}
