//! The Hosts an Outpost provides, and the faults it notices on them ([events](../../../docs/events.md#a-host-or-an-outpost-that-fails)): each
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
