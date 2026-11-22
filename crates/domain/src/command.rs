//! The Command lifecycle of [ADR 0009](../../../docs/adr/0009-commands-are-recorded-and-claimed-before-any-effect.md), for one issue and
//! Role: the Factory records a Command when it decides it, and an Outpost applies it only after the Factory grants a claim.
//!
//! [`Factory`] is the Factory's record; [`Outpost`] is what an Outpost keeps in its own store. The link between them is the caller's.

use std::collections::{BTreeMap, BTreeSet};

/// The Factory's id of a Worker.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorkerId(pub String);

/// The id the Factory gave a Command when it decided it, counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CommandId(pub u64);

/// Where a Command stands in the Factory's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Recorded, and not yet claimed.
    Offered,
    /// A claim for it was granted.
    Claimed,
    /// Its Worker was superseded before a claim was granted.
    Voided,
}

/// A Command as the Factory records it: a start of one Worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The Worker it starts.
    pub worker: WorkerId,
    /// Where it stands.
    pub status: Status,
}

/// The Factory's answer to a claim.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Claim {
    /// The Command claimed.
    pub id: CommandId,
    /// The Worker it starts.
    pub worker: WorkerId,
    /// Whether the Outpost may apply it.
    pub granted: bool,
}

/// Why the Factory cannot record a Command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A Worker is already current: it is superseded, not placed.
    HasCurrent,
    /// No Worker is current: there is nothing to supersede.
    NoCurrent,
    /// The Worker is the current one already.
    IsCurrent,
    /// The Worker was superseded: a Worker never comes back.
    WasSuperseded,
    /// The Worker belongs to another issue or Role: a Worker is the Factory's own id, for one issue and Role.
    UsedElsewhere,
}

/// The Factory's record of the Commands of one issue and Role, and of which Worker is current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Factory {
    current: Option<WorkerId>,
    superseded: BTreeSet<WorkerId>,
    commands: BTreeMap<CommandId, Record>,
    next: u64,
}

impl Default for Factory {
    fn default() -> Self {
        Self {
            current: None,
            superseded: BTreeSet::new(),
            commands: BTreeMap::new(),
            next: 1,
        }
    }
}

impl Factory {
    /// The record as it was stored: its current Worker, the superseded ones, the Commands and the id the next Command will get.
    #[must_use]
    pub fn restore(
        current: Option<WorkerId>,
        superseded: BTreeSet<WorkerId>,
        commands: BTreeMap<CommandId, Record>,
        next: CommandId,
    ) -> Self {
        Self {
            current,
            superseded,
            commands,
            next: next.0,
        }
    }

    /// The Worker that is current, if there is one.
    #[must_use]
    pub fn current(&self) -> Option<&WorkerId> {
        self.current.as_ref()
    }

    /// The Workers that a replacement made not current.
    #[must_use]
    pub fn superseded(&self) -> &BTreeSet<WorkerId> {
        &self.superseded
    }

    /// Every Command recorded.
    #[must_use]
    pub fn commands(&self) -> &BTreeMap<CommandId, Record> {
        &self.commands
    }

    /// The id the next Command will get.
    #[must_use]
    pub fn next_id(&self) -> CommandId {
        CommandId(self.next)
    }

    /// Make `worker` the first current Worker and record its start.
    ///
    /// # Errors
    /// [`Refusal::HasCurrent`] when a Worker is current, [`Refusal::WasSuperseded`] when this one was.
    pub fn place(&mut self, worker: WorkerId) -> Result<CommandId, Refusal> {
        if self.current.is_some() {
            return Err(Refusal::HasCurrent);
        }
        if self.superseded.contains(&worker) {
            return Err(Refusal::WasSuperseded);
        }
        self.current = Some(worker.clone());
        Ok(self.record(worker))
    }

    /// Make `worker` the current Worker, void the unclaimed Commands of the old one and record the start of `worker`.
    ///
    /// # Errors
    /// [`Refusal::NoCurrent`], [`Refusal::IsCurrent`] or [`Refusal::WasSuperseded`].
    pub fn supersede(&mut self, worker: WorkerId) -> Result<CommandId, Refusal> {
        let Some(old) = self.current.clone() else {
            return Err(Refusal::NoCurrent);
        };
        if old == worker {
            return Err(Refusal::IsCurrent);
        }
        if self.superseded.contains(&worker) {
            return Err(Refusal::WasSuperseded);
        }
        for record in self.commands.values_mut() {
            if record.worker == old && record.status == Status::Offered {
                record.status = Status::Voided;
            }
        }
        self.superseded.insert(old);
        self.current = Some(worker.clone());
        Ok(self.record(worker))
    }

    /// Close the Worker that is current, with no replacement: it is superseded and its unclaimed Commands are voided, so that the Outpost stops
    /// its Agent. Nothing is current afterwards, until a Worker that never was is placed.
    ///
    /// # Errors
    /// [`Refusal::NoCurrent`] when no Worker is current.
    pub fn close(&mut self) -> Result<(), Refusal> {
        let Some(old) = self.current.take() else {
            return Err(Refusal::NoCurrent);
        };
        for record in self.commands.values_mut() {
            if record.worker == old && record.status == Status::Offered {
                record.status = Status::Voided;
            }
        }
        self.superseded.insert(old);
        Ok(())
    }

    /// Answer a claim from the Factory's own record: granted while the Command's Worker is current and the Command is not voided.
    /// Asking again for a granted claim grants it again. `None` when there is no such Command.
    pub fn claim(&mut self, id: CommandId) -> Option<Claim> {
        let current = self.current.as_ref();
        let record = self.commands.get_mut(&id)?;
        let granted = current == Some(&record.worker) && record.status != Status::Voided;
        if granted {
            record.status = Status::Claimed;
        }
        Some(Claim {
            id,
            worker: record.worker.clone(),
            granted,
        })
    }

    fn record(&mut self, worker: WorkerId) -> CommandId {
        let id = CommandId(self.next);
        self.next += 1;
        self.commands.insert(
            id,
            Record {
                worker,
                status: Status::Offered,
            },
        );
        id
    }
}

/// What an Outpost did with a claim's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The Agent was started and the Command recorded as applied.
    Started,
    /// The Command was applied before: nothing starts twice.
    Duplicate,
    /// The Outpost has recorded that Worker as superseded: nothing starts for it.
    Superseded,
    /// The Factory refused the claim: nothing starts.
    Refused,
}

/// What an Outpost keeps in its own store about the Commands, which a restart does not lose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outpost {
    known: BTreeSet<CommandId>,
    applied: BTreeSet<CommandId>,
    seen: BTreeSet<WorkerId>,
    agents: BTreeSet<WorkerId>,
}

impl Outpost {
    /// What an Outpost kept, as it was stored.
    #[must_use]
    pub fn restore(
        known: BTreeSet<CommandId>,
        applied: BTreeSet<CommandId>,
        seen: BTreeSet<WorkerId>,
        agents: BTreeSet<WorkerId>,
    ) -> Self {
        Self {
            known,
            applied,
            seen,
            agents,
        }
    }

    /// The Commands the Outpost has read.
    #[must_use]
    pub fn known(&self) -> &BTreeSet<CommandId> {
        &self.known
    }

    /// The Commands the Outpost has applied.
    #[must_use]
    pub fn applied(&self) -> &BTreeSet<CommandId> {
        &self.applied
    }

    /// The supersessions the Outpost has recorded.
    #[must_use]
    pub fn seen(&self) -> &BTreeSet<WorkerId> {
        &self.seen
    }

    /// The Workers whose Agent runs.
    #[must_use]
    pub fn agents(&self) -> &BTreeSet<WorkerId> {
        &self.agents
    }

    /// Record the Commands read from the Factory.
    pub fn read(&mut self, ids: impl IntoIterator<Item = CommandId>) {
        self.known.extend(ids);
    }

    /// Whether a claim is still to be asked for: the Command is known and not yet applied.
    #[must_use]
    pub fn wants_claim(&self, id: CommandId) -> bool {
        self.known.contains(&id) && !self.applied.contains(&id)
    }

    /// Apply the Factory's answer to a claim. A start is recorded with its Command id in the same step, so a repeat starts nothing.
    pub fn receive(&mut self, claim: &Claim) -> Outcome {
        if !claim.granted {
            return Outcome::Refused;
        }
        if self.applied.contains(&claim.id) {
            return Outcome::Duplicate;
        }
        if self.seen.contains(&claim.worker) {
            return Outcome::Superseded;
        }
        self.applied.insert(claim.id);
        self.agents.insert(claim.worker.clone());
        Outcome::Started
    }

    /// Learn the supersessions: record them and stop the Agent of each Worker named. Returns the Workers whose Agent was stopped.
    ///
    /// The Outpost applies a claim's answer and reconciles one at a time, so a grant that arrives after the record is not applied.
    pub fn reconcile(&mut self, superseded: &BTreeSet<WorkerId>) -> BTreeSet<WorkerId> {
        self.seen.extend(superseded.iter().cloned());
        let stopped = self.agents.intersection(superseded).cloned().collect();
        self.agents.retain(|worker| !superseded.contains(worker));
        stopped
    }
}
