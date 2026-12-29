//! The Factory's Agent pins and the Outpost's evidence for one revision.

use jidoka_domain::agent::{AgentKind, exact_version};
use jidoka_domain::strategy::{Capability, QuotaReport};
use serde::{Deserialize, Serialize};

use crate::{Error, HostVitals};

/// One exact release of an approved mise tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPin {
    /// The Agent kind's Link name.
    pub agent: String,
    /// Its approved mise identifier.
    pub tool: String,
    /// The release to install, not a prefix or alias.
    pub version: String,
}

/// The whole Factory configuration for provisioning Agents.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AgentPins {
    /// Increases when the mapping changes, including removals.
    pub revision: i64,
    /// One pin per enabled Agent kind.
    pub pins: Vec<AgentPin>,
}

impl AgentPins {
    /// Validate a replacement before writing any part of the settings.
    ///
    /// # Errors
    /// [`Error::Malformed`] for duplicate kinds, unapproved tools or inexact versions.
    pub fn validate(pins: &[AgentPin]) -> Result<(), Error> {
        for (index, pin) in pins.iter().enumerate() {
            if AgentKind::from_name(&pin.agent).is_none_or(|kind| kind.mise_tool() != pin.tool) {
                return Err(Error::Malformed(
                    "use the approved mise tool for each Agent kind".to_owned(),
                ));
            }
            if !exact_version(&pin.version) {
                return Err(Error::Malformed(
                    "use an exact Agent version, such as 1.2.3".to_owned(),
                ));
            }
            if pins
                .iter()
                .take(index)
                .any(|other| other.agent == pin.agent)
            {
                return Err(Error::Malformed(
                    "set only one pin for each Agent kind".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// Whether this would change the mapping, ignoring order.
    #[must_use]
    pub fn changed(&self, pins: &[AgentPin]) -> bool {
        self.pins.len() != pins.len() || pins.iter().any(|pin| !self.pins.contains(pin))
    }
}

/// All the data of one advertisement. No part is published for an obsolete revision.
#[derive(Debug, Default)]
pub struct Advertisement {
    /// The revision verified by the Outpost. A Manager-only Outpost needs none.
    pub revision: Option<i64>,
    /// A program supplied explicitly, never a Factory-selected Agent.
    pub explicit_program: bool,
    /// The in-process command transport has no managed toolchain.
    pub unmanaged: bool,
    /// Verified kinds.
    pub kinds: Vec<String>,
    /// Hosts, slots and pressure readings; omitted to keep the previous Hosts.
    pub hosts: Option<Vec<(String, u32, Option<HostVitals>)>>,
    /// Explicit Host capabilities; omitted to keep the previous list, empty to withdraw it.
    pub capabilities: Option<Vec<Capability>>,
    /// Subscription quota reports.
    pub quotas: Vec<QuotaReport>,
    /// Running version, build SHA and time of report.
    pub version: Option<(String, Option<String>, i64)>,
}

impl Advertisement {
    /// Whether this advertisement matches the pins in the writer's transaction.
    #[must_use]
    pub fn matches(&self, pins: &AgentPins) -> bool {
        if self.unmanaged {
            return pins.revision == 0;
        }
        if self.revision.is_none() {
            return self.hosts.as_deref() == Some(&[])
                && !self.explicit_program
                && self.kinds.is_empty()
                && self.capabilities.as_ref().is_none_or(Vec::is_empty);
        }
        self.revision == Some(pins.revision)
            && (!self.explicit_program || self.kinds.is_empty())
            && self
                .kinds
                .iter()
                .all(|kind| pins.pins.iter().any(|pin| pin.agent == *kind))
            && self
                .capabilities
                .iter()
                .flatten()
                .all(|cap| self.kinds.iter().any(|kind| kind == cap.kind.name()))
    }
}
