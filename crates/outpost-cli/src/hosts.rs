//! The Hosts an Outpost provides, and the faults it notices on them ([events](../../../mdbook/events/recovery.md#a-host-or-an-outpost-that-fails)): each
//! Host has a name, the number of Workers it holds, and the directory its Workers work in. A Host has a fault while a [`Probe`] says so; the
//! disk of its directory running out is the one the Outpost checks.

use std::path::PathBuf;
use std::str::FromStr;

/// The longest name of a Host, in bytes, as the Factory takes it.
pub const MAX_NAME: usize = 64;

/// A Host of this Outpost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    /// Its name, its own among the Hosts of the Outpost.
    pub name: String,
    /// How many Workers it holds at once.
    pub slots: u32,
    /// The directory its Workers work in, whose disk is the Host's.
    pub dir: PathBuf,
}

impl FromStr for Host {
    type Err = String;

    /// `name:slots:directory`, as the command line and the environment say a Host.
    fn from_str(text: &str) -> Result<Self, String> {
        let mut parts = text.splitn(3, ':');
        let (Some(name), Some(slots), Some(dir)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("{text:?} is not name:slots:directory"));
        };
        let slots: u32 = slots
            .parse()
            .ok()
            .filter(|slots| *slots > 0)
            .ok_or_else(|| format!("{slots:?} is not a number of slots, at least one"))?;
        if name.is_empty() || name.len() > MAX_NAME || dir.is_empty() {
            return Err(format!(
                "{text:?} needs a name of at most {MAX_NAME} bytes and a directory"
            ));
        }
        Ok(Self {
            name: name.to_owned(),
            slots,
            dir: PathBuf::from(dir),
        })
    }
}

/// What tells whether a Host has a fault.
pub trait Probe: Send + Sync {
    /// Why the Host has a fault now; none if it has none.
    fn fault(&self, host: &Host) -> Option<String>;
}

/// A Host whose directory has less than `least` bytes free, or whose disk cannot be read, has a fault.
#[derive(Debug, Clone, Copy)]
pub struct DiskFree {
    /// The fewest bytes that may be free.
    pub least: u64,
}

impl Probe for DiskFree {
    fn fault(&self, host: &Host) -> Option<String> {
        match rustix::fs::statvfs(&host.dir) {
            Ok(disk) => {
                let free = disk.f_bavail.saturating_mul(disk.f_frsize);
                (free < self.least).then(|| {
                    format!(
                        "{free} bytes are free under {}, fewer than {}",
                        host.dir.display(),
                        self.least
                    )
                })
            }
            Err(error) => Some(format!(
                "the free space under {} cannot be read: {error}",
                host.dir.display()
            )),
        }
    }
}

/// Lightweight live Host pressure vitals reported alongside Host slots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostVitals {
    /// Available RAM in MiB.
    pub avail_ram_mb: Option<u64>,
    /// Free disk space on the Worktree volume in MiB.
    pub free_disk_mb: Option<u64>,
    /// Normalized 1-minute CPU load percentage (`100` = 1.0x logical CPUs).
    pub cpu_load_pct: Option<u32>,
}

/// Samples lightweight live pressure vitals for a Host.
pub trait VitalsProbe: Send + Sync {
    /// Sample current vitals for `host`.
    fn sample(&self, host: &Host) -> HostVitals;
}

/// Live OS vitals sampler using `statvfs` for disk free space and `/proc` on Linux.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemVitals;

impl VitalsProbe for SystemVitals {
    fn sample(&self, host: &Host) -> HostVitals {
        let free_disk_mb = rustix::fs::statvfs(&host.dir)
            .ok()
            .map(|disk| disk.f_bavail.saturating_mul(disk.f_frsize) / (1024 * 1024));
        let avail_ram_mb = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| parse_meminfo_avail_mb(&s));
        let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let cpu_load_pct = std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|s| parse_loadavg_pct(&s, cpus));
        HostVitals {
            avail_ram_mb,
            free_disk_mb,
            cpu_load_pct,
        }
    }
}

/// Parse `MemAvailable:` from Linux `/proc/meminfo` into MiB.
#[must_use]
pub fn parse_meminfo_avail_mb(meminfo: &str) -> Option<u64> {
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb / 1024);
        }
    }
    None
}

/// Parse 1-minute load average from Linux `/proc/loadavg` normalized by `cpus` as a percentage.
#[must_use]
pub fn parse_loadavg_pct(loadavg: &str, cpus: usize) -> Option<u32> {
    let first = loadavg.split_whitespace().next()?;
    let (whole_s, frac_s) = first.split_once('.').unwrap_or((first, "0"));
    let whole: u64 = whole_s.parse().ok()?;
    let frac_2: u64 = match frac_s.len() {
        0 => 0,
        1 => frac_s.parse::<u64>().ok()? * 10,
        _ => frac_s.get(..2)?.parse().ok()?,
    };
    let hundredths = whole.saturating_mul(100).saturating_add(frac_2);
    let denom = u64::try_from(cpus.max(1)).unwrap_or(1);
    u32::try_from(hundredths / denom).ok()
}
