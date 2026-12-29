//! Replay the model's lease projection against native Git through `Mirrors`.

use std::fs;
use std::path::PathBuf;

use anyhow::{Result, bail};
use quint_connect::{Config, Driver, State, Step, quint_run, switch};
use serde::Deserialize;

use super::{MirrorError, Mirrors, WorkerId, git, init_upstream, start_clone};

const BRANCH: &str = "issue";
const PUBLISHED: &str = "refs/heads/issue";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
        fs::create_dir_all(&parent)?;
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).map_err(|why| anyhow::anyhow!("{why}"))?;
        let path = parent.join(format!("mirror-replay-{:016x}", u64::from_ne_bytes(nonce)));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

struct Fixture {
    scratch: Scratch,
    mirrors: Mirrors,
    forge: PathBuf,
    clone: PathBuf,
    url: String,
    worker: WorkerId,
    initial: String,
    forge_edit: String,
    worker_head: String,
    outcome: &'static str,
}

impl Fixture {
    fn new() -> Result<Self> {
        let scratch = Scratch::new()?;
        let (forge, url) = init_upstream(&scratch.0);
        let seed = scratch.0.join("seed");
        git(&seed, &["push", "origin", "HEAD:issue"]);
        let initial = git(&forge, &["rev-parse", PUBLISHED]);
        git(&seed, &["commit", "--allow-empty", "-m", "Forge edit"]);
        let forge_edit = git(&seed, &["rev-parse", "HEAD"]);
        git(&seed, &["push", "origin", "HEAD:refs/replay/forge-edit"]);
        let clone = scratch.0.join("clone");
        let mirrors = Mirrors::new("git", scratch.0.join("mirrors"));
        let worker = WorkerId("w1".to_owned());
        start_clone(&mirrors, &url, &clone, BRANCH);
        mirrors.record_initial_lease("p", &worker, &clone, BRANCH, Some(&initial))?;
        git(&clone, &["commit", "--allow-empty", "-m", "Worker edit"]);
        let worker_head = git(&clone, &["rev-parse", "HEAD"]);
        git(&clone, &["push", &url, "HEAD:refs/replay/worker-head"]);
        Ok(Self {
            scratch,
            mirrors,
            forge,
            clone,
            url,
            worker,
            initial,
            forge_edit,
            worker_head,
            outcome: "none",
        })
    }

    fn published(&self) -> String {
        git(&self.forge, &["rev-parse", PUBLISHED])
    }

    fn identify(&self, tip: &str) -> Result<u8> {
        if tip == self.initial {
            Ok(1)
        } else if tip == self.forge_edit {
            Ok(2)
        } else if tip == self.worker_head {
            Ok(3)
        } else {
            bail!("unknown Git tip: {tip}")
        }
    }

    fn publish(&mut self) -> Result<()> {
        let before = self.published();
        self.outcome = match self
            .mirrors
            .push("p", &self.url, &self.worker, &self.clone, BRANCH)
        {
            Ok(head) => {
                let local = git(&self.clone, &["rev-parse", "HEAD"]);
                anyhow::ensure!(
                    head == local,
                    "push reported {head}, expected Worktree head {local}"
                );
                if head == before {
                    "unchanged"
                } else {
                    "written"
                }
            }
            Err(MirrorError::LeaseRejected(_)) => "refused",
            Err(why) => return Err(why.into()),
        };
        Ok(())
    }
}

#[derive(Default)]
struct Replay(Option<Fixture>);

impl Replay {
    fn fixture(&mut self) -> Result<&mut Fixture> {
        self.0
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("lease projection was not initialized"))
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Observed {
    forge_tip: u8,
    clone_tip: u8,
    local_tip: u8,
    push_result: String,
}

impl State<Replay> for Observed {
    fn from_driver(replay: &Replay) -> Result<Self> {
        let fixture = replay
            .0
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("lease projection was not initialized"))?;
        Ok(Self {
            forge_tip: fixture.identify(&fixture.published())?,
            clone_tip: fixture
                .identify(&git(&fixture.clone, &["rev-parse", "refs/forge/issue"]))?,
            local_tip: fixture.identify(&git(&fixture.clone, &["rev-parse", "HEAD"]))?,
            push_result: fixture.outcome.to_owned(),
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
            leaseInit => self.0 = Some(Fixture::new()?),
            moveForge => {
                let f = self.fixture()?;
                git(&f.forge, &["update-ref", PUBLISHED, &f.forge_edit]);
            },
            forgeGetsWorkerHead => {
                let f = self.fixture()?;
                git(&f.forge, &["update-ref", PUBLISHED, &f.worker_head]);
            },
            observeClone => {
                let f = self.fixture()?;
                let tip = f.published();
                // Import the object without updating this Worker's lease.
                git(&f.clone, &["fetch", &f.url, PUBLISHED]);
                git(&f.clone, &["update-ref", "refs/forge/issue", &tip]);
            },
            authorizeSync => {},
            finishSync => {
                let f = self.fixture()?;
                f.mirrors.sync("p", &f.url, &f.worker, &f.clone, BRANCH)?;
            },
            authorizePublish => self.fixture()?.outcome = "none",
            finishPublish => self.fixture()?.publish()?,
            restart => {
                let f = self.fixture()?;
                f.mirrors = Mirrors::new("git", f.scratch.0.join("mirrors"));
            },
            adopt => {
                let f = self.fixture()?;
                f.mirrors.require_lease("p", &f.worker, &f.clone, BRANCH)?;
            },
        })
    }
}

#[test]
fn the_forge_matching_head_does_not_make_a_stale_lease_valid() {
    let mut fixture = Fixture::new().unwrap();
    git(
        &fixture.forge,
        &["update-ref", PUBLISHED, &fixture.worker_head],
    );
    fixture.publish().unwrap();
    assert_eq!(fixture.outcome, "refused");
    assert_eq!(fixture.published(), fixture.worker_head);
}

#[quint_run(
    spec = "../../specs/mirror/mirror.qnt",
    init = "leaseInit",
    step = "leaseStep",
    max_samples = 12,
    max_steps = 16
)]
#[ignore = "needs the quint CLI: just quint runs it"]
fn mirror_worker_lease_replays_against_git() -> impl Driver {
    Replay::default()
}
