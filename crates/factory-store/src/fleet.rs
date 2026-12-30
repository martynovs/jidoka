//! The Hosts of the Outposts, with their slots and their faults, and the Host that each current Worker is on
//! ([events](../../../mdbook/events/recovery.md#a-host-or-an-outpost-that-fails)).

use jidoka_domain::agent::AgentKind;
use jidoka_domain::command::{CommandId, WorkerId};

use crate::{CourseRow, Error, Issue, Key, Stored};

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

/// Default minimum available RAM in MiB before a Host is considered pressured.
pub const DEFAULT_MIN_AVAIL_RAM_MB: u64 = 1024;

/// Default minimum free disk space in MiB before a Host is considered pressured.
pub const DEFAULT_MIN_FREE_DISK_MB: u64 = 2048;

/// Default maximum normalized CPU load percentage before a Host is considered pressured.
pub const DEFAULT_MAX_CPU_LOAD_PCT: u32 = 90;

/// Thresholds that determine whether a Host's live vitals mark it pressured for new placements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressureThresholds {
    /// Minimum available RAM (MiB).
    pub min_avail_ram_mb: u64,
    /// Minimum free disk space on the Worktree volume (MiB).
    pub min_free_disk_mb: u64,
    /// Maximum normalized 1-minute CPU load percentage.
    pub max_cpu_load_pct: u32,
}

impl Default for PressureThresholds {
    fn default() -> Self {
        Self {
            min_avail_ram_mb: DEFAULT_MIN_AVAIL_RAM_MB,
            min_free_disk_mb: DEFAULT_MIN_FREE_DISK_MB,
            max_cpu_load_pct: DEFAULT_MAX_CPU_LOAD_PCT,
        }
    }
}

/// Whether a Host's live vitals breach any pressure threshold.
#[must_use]
pub fn is_pressured(vitals: &HostVitals, thresholds: &PressureThresholds) -> bool {
    vitals
        .avail_ram_mb
        .is_some_and(|ram| ram < thresholds.min_avail_ram_mb)
        || vitals
            .free_disk_mb
            .is_some_and(|disk| disk < thresholds.min_free_disk_mb)
        || vitals
            .cpu_load_pct
            .is_some_and(|cpu| cpu >= thresholds.max_cpu_load_pct)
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

/// A Worker's Outpost and its Host, if the Factory placed it on one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    /// The Worker.
    pub worker: WorkerId,
    /// The Worker's Outpost.
    pub outpost: String,
    /// The name of its Host if it was placed on one.
    pub host: Option<String>,
}

/// A selected Host for new work of a Role.
#[derive(Debug, Clone, Copy)]
pub struct HostPlacement<'a> {
    /// The Outpost that owns the Host.
    pub outpost: &'a str,
    /// The Host's name on that Outpost.
    pub host: &'a str,
    /// The Agent kind required on this Host.
    pub kind: AgentKind,
    /// How long the Host may have been faulty and still take this Role; negative requires a healthy Host.
    pub fast_after: i64,
}

/// An Outpost selected for new work of a Role.
#[derive(Debug, Clone, Copy)]
pub struct OutpostPlacement<'a> {
    /// The selected Outpost.
    pub outpost: &'a str,
    /// A Strategy may require a particular Host rather than any with the kind.
    pub host: Option<&'a str>,
    /// The Role's required Agent kind.
    pub kind: AgentKind,
    /// How long a Host may have been faulty and still take this Role.
    pub fast_after: i64,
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

    /// Register an issue and bind its first Worker atomically; none if the issue was already registered.
    ///
    /// # Errors
    /// [`Error::NoHost`] if the selected Host cannot take the Worker, or an error from registration.
    fn adopt_placed_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: &WorkerId,
        placement: HostPlacement<'_>,
        at: i64,
    ) -> Result<Option<CommandId>, Error>;

    /// Replace the named current Worker on a healthy Host that still has room.
    ///
    /// # Errors
    /// [`Error::NoHost`] if the Host cannot take the Worker, or an error from replacement.
    fn replace_on_host(
        &self,
        key: &Key,
        current: &WorkerId,
        worker: &WorkerId,
        placement: HostPlacement<'_>,
        at: i64,
    ) -> Result<bool, Error>;

    /// Supersede the current Worker of an unchanged Course visit, binding its replacement to
    /// the selected Outpost and reusing its Host when possible.
    ///
    /// # Errors
    /// [`Error::NoHost`] if the Outpost is no longer eligible by Access, Agent kind, or available slot.
    fn refresh_worker(
        &self,
        key: &Key,
        current: &WorkerId,
        worker: &WorkerId,
        course: &CourseRow,
        placement: OutpostPlacement<'_>,
        at: i64,
    ) -> Result<bool, Error>;

    /// Every Worker bound to an Outpost, in the order of Worker.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn bound(&self) -> Result<Vec<Bound>, Error>;

    /// The Commands after a cursor, in order, up to `limit`: those routed to the Outpost and those without a route.
    /// Offers for a different launch mode are excluded. The caller checks Project Access and Strategy eligibility.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn commands_for(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Stored>, Error>;

    /// Up to `limit` current Project offers in `(after, through]`, ordered by Command id.
    /// For an Outpost, replay offers open to its launch mode. The caller checks current
    /// Project Access and Strategy eligibility. With no Outpost, list only offers without
    /// a usable Host reservation, so a placement Wait does not count as Worker silence.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn pending_project_commands(
        &self,
        outpost: Option<&str>,
        after: u64,
        through: u64,
        limit: u32,
    ) -> Result<Vec<Stored>, Error>;

    /// The Outpost a Command is restricted to. A managed Agent's unclaimed Project offer
    /// may still have a Host reservation while its route is open to Strategy selection.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn routed_to(&self, command: CommandId) -> Result<Option<String>, Error>;
}
