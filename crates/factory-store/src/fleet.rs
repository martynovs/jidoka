//! The Hosts of the Outposts, with their slots and their faults, and the Host that each current Worker is on
//! ([events](../../../docs/events.md#a-host-or-an-outpost-that-fails)).

use jidoka_domain::command::{CommandId, WorkerId};

use crate::{Error, Stored};

/// Lightweight live Host pressure vitals reported by an Outpost.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostVitals {
    /// Available RAM in MiB.
    pub avail_ram_mb: Option<u64>,
    /// Free disk space on the Worktree volume in MiB.
    pub free_disk_mb: Option<u64>,
    /// Normalized CPU load percentage (e.g. `85` = 85% of cores).
    pub cpu_load_pct: Option<u32>,
}

/// A Host an Outpost says it has, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRow {
    /// The Outpost the Host belongs to.
    pub outpost: String,
    /// The name the Outpost gives it, which is its own within the Outpost.
    pub name: String,
    /// How many Workers it can hold at once.
    pub slots: u32,
    /// When its fault began, as the Factory noted it; none while it has none.
    pub faulty_since: Option<i64>,
    /// Latest live pressure vitals reported for the Host, if any.
    pub vitals: Option<HostVitals>,
}

/// A Worker, and the Host it was started on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    /// The Worker.
    pub worker: WorkerId,
    /// The Outpost of its Host.
    pub outpost: String,
    /// The name of its Host.
    pub host: String,
}

/// The Hosts, and where the Workers are.
pub trait Fleet: Send + Sync {
    /// Make `hosts`, each with its slots, the Hosts of an Outpost, replacing what it said before. A Host that stays keeps its fault; a Host
    /// that is no longer said is forgotten with the Workers bound to it.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_hosts(&self, outpost: &str, hosts: &[(String, u32)]) -> Result<(), Error>;

    /// Every Host of every Outpost, in the order of Outpost and name.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn hosts(&self) -> Result<Vec<HostRow>, Error>;

    /// Atomically replace the Hosts of an Outpost along with their live pressure vitals.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_hosts_with_vitals(
        &self,
        outpost: &str,
        hosts: &[(String, u32, Option<HostVitals>)],
    ) -> Result<(), Error>;

    /// Note that a Host has a fault since `since`, or, with none, that it has none. A Host that has a fault keeps the earlier time. Whether the
    /// Host is there.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_fault(&self, outpost: &str, host: &str, since: Option<i64>) -> Result<bool, Error>;

    /// Bind a Worker to the Host it is on, replacing the Host it was bound to.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or the Outpost has no such Host.
    fn bind(&self, worker: &WorkerId, outpost: &str, host: &str) -> Result<(), Error>;

    /// Every Worker bound to a Host, in the order of Worker.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn bound(&self) -> Result<Vec<Bound>, Error>;

    /// The Commands after a cursor that an Outpost may read, in order, up to `limit`: those of Workers bound to a Host of that Outpost and
    /// those of Workers bound to none, which any Outpost may read.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn commands_for(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Stored>, Error>;

    /// The Outpost whose Host the Worker of a Command is bound to; none when it is bound to none, or there is no such Command.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn routed_to(&self, command: CommandId) -> Result<Option<String>, Error>;
}
