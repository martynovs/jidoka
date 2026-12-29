//! Replay the merge model's reconciliation decisions against the production domain function.

use anyhow::{Result, bail};
use jidoka_domain::merge::{MergeObservation, MergeReconciliation, reconcile_merge};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    last_reconciliation: String,
}

#[derive(Default)]
struct Replay {
    decision: Option<MergeReconciliation>,
}

impl State<Replay> for Observed {
    fn from_driver(driver: &Replay) -> Result<Self> {
        let last_reconciliation = match driver.decision {
            None => "none",
            Some(MergeReconciliation::Retry) => "retry",
            Some(MergeReconciliation::Superseded) => "superseded",
            Some(MergeReconciliation::Confirmed) => "confirmed",
            Some(MergeReconciliation::Unconfirmed) => "unconfirmed",
            Some(MergeReconciliation::Closed) => "closed",
        };
        Ok(Self {
            last_reconciliation: last_reconciliation.to_owned(),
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

    fn step(&mut self, step: &Step) -> quint_connect::Result {
        switch!(step {
            init => self.decision = None,
            reconcile(expected: u64, kind: String, observed: u64) => {
                let expected = expected.to_string();
                let head = observed.to_string();
                let observation = match kind.as_str() {
                    "open" => MergeObservation::Open(&head),
                    "closed" => MergeObservation::Closed,
                    "merged" => MergeObservation::Merged((observed != 0).then_some(head.as_str())),
                    _ => bail!("unknown Forge observation {kind}"),
                };
                self.decision = Some(reconcile_merge(&expected, observation));
            },
            push => {},
            review => {},
            approve => {},
            changeOtherGates => {},
            changeInputs => {},
            changeReadability => {},
            closeIssue => {},
            closeRequest => {},
            externalMerge => {},
            publishMerge => {},
            publishHistory => {},
            claim => {},
            displace => {},
            stopPoll => {},
            observeWithoutIntent => {},
            hold => {},
            checkCandidate => {},
            decide => {},
            recordIntent => {},
            preflight => {},
            authorize => {},
            send => {},
            sendDisplaced => {},
            recordDisplacedReceipt => {},
            recordReceipt => {},
            stop => {},
        })
    }
}

#[quint_run(
    spec = "../../specs/merge/merge.qnt",
    max_samples = 300,
    max_steps = 40
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn merge_observations_reconcile_as_in_the_model() -> impl Driver {
    Replay::default()
}
