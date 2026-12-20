//! Typed review Findings, Step gate calculation, revisit answering, and post-merge human-only actions
//! ([ADR 0013](../../../docs/adr/0013-a-done-carries-typed-findings-and-a-step-may-gate-on-them.md)).

use std::collections::BTreeMap;

use crate::pipeline::Outcome;

/// Default bounce/dispute limit on a single blocking Finding before asking the Coordinator.
pub const DEFAULT_DISPUTE_LIMIT: u32 = 3;

/// Severity of a review Finding. `Nit` never blocks a Step gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Non-blocking stylistic or minor polish suggestion.
    Nit,
    /// Minor defect; blocks only when a gate threshold is `Minor` or lower.
    Minor,
    /// Major defect; blocks whenever a gate threshold is `Major` or lower.
    Major,
}

impl Severity {
    /// Canonical lowercase name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nit => "nit",
            Self::Minor => "minor",
            Self::Major => "major",
        }
    }

    /// Parse a canonical severity name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "nit" => Some(Self::Nit),
            "minor" => Some(Self::Minor),
            "major" => Some(Self::Major),
            _ => None,
        }
    }
}

/// Structured Finding submitted on a review Step's `done` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingReport {
    /// Non-empty list of Finding categories (e.g. `["security", "correctness"]`).
    pub categories: Vec<String>,
    /// Severity (`major`, `minor`, or `nit`).
    pub severity: Severity,
    /// File path and line or symbol location.
    pub location: String,
    /// Concrete description of the defect.
    pub problem: String,
    /// Actionable fix direction.
    pub fix: String,
}

impl FindingReport {
    /// Validate that required Finding fields are non-empty.
    ///
    /// # Errors
    /// Description of the first missing or blank field.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.categories.is_empty() || self.categories.iter().any(|c| c.trim().is_empty()) {
            return Err("finding requires at least one non-empty category");
        }
        if self.location.trim().is_empty() {
            return Err("finding requires a non-empty location");
        }
        if self.problem.trim().is_empty() {
            return Err("finding requires a non-empty problem description");
        }
        if self.fix.trim().is_empty() {
            return Err("finding requires a non-empty fix direction");
        }
        Ok(())
    }
}

/// Mechanical gate configuration for a review Step.
///
/// A Finding blocks when its severity is `>=` the strictest (lowest) threshold among its categories
/// (falling back to `default`), except `Severity::Nit`, which never blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindingGate {
    /// Default blocking threshold for categories not explicitly listed (`None` = non-blocking).
    pub default: Option<Severity>,
    /// Per-category overrides (`Some(Minor)` blocks Minor+Major; `Some(Major)` blocks Major only;
    /// `None` disables blocking for that category).
    pub categories: BTreeMap<String, Option<Severity>>,
}

impl FindingGate {
    /// Whether `finding` blocks this Step's gate.
    #[must_use]
    pub fn blocks(&self, finding: &FindingReport) -> bool {
        if finding.severity == Severity::Nit {
            return false;
        }
        let strictest = finding
            .categories
            .iter()
            .filter_map(|cat| self.categories.get(cat).copied().unwrap_or(self.default))
            .min();
        strictest.is_some_and(|threshold| finding.severity >= threshold)
    }

    /// Compute the mechanical Step outcome from the set of open + newly reported Findings.
    #[must_use]
    pub fn compute_outcome(&self, findings: &[FindingReport]) -> Outcome {
        if findings.iter().any(|f| self.blocks(f)) {
            Outcome("changes_requested".to_owned())
        } else {
            Outcome("approved".to_owned())
        }
    }
}

/// Lifecycle status of a persisted Finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingStatus {
    /// Still open and awaiting resolution.
    Open,
    /// Addressed and verified fixed.
    Fixed,
    /// Withdrawn by the reviewer.
    Withdrawn,
    /// Non-blocking Finding closed automatically when the Step was approved.
    ClosedByApproval,
}

impl FindingStatus {
    /// Canonical lowercase status name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Fixed => "fixed",
            Self::Withdrawn => "withdrawn",
            Self::ClosedByApproval => "closed_by_approval",
        }
    }

    /// Parse a canonical status name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "open" => Some(Self::Open),
            "fixed" => Some(Self::Fixed),
            "withdrawn" => Some(Self::Withdrawn),
            "closed_by_approval" => Some(Self::ClosedByApproval),
            _ => None,
        }
    }
}

/// Explicit answer to an open Finding supplied on a revisit `done` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindingAnswer {
    /// Reviewer confirms the Finding is still present (increments bounce count).
    StillPresent,
    /// Fixed (either claimed by developer or verified by reviewer).
    Fixed,
    /// Withdrawn by the reviewer.
    Withdrawn,
    /// Disputed with a mandatory non-empty reason.
    Disputed {
        /// Justification for disputing the Finding.
        reason: String,
    },
    /// Marked out of scope with a mandatory non-empty reason.
    OutOfScope {
        /// Justification for treating the Finding as out of scope.
        reason: String,
    },
}

impl FindingAnswer {
    /// Validate that reason-carrying variants have non-empty reasons.
    ///
    /// # Errors
    /// Description when a required reason is blank.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Disputed { reason } | Self::OutOfScope { reason } if reason.trim().is_empty() => {
                Err("disputed or out_of_scope answer requires a non-empty reason")
            }
            _ => Ok(()),
        }
    }
}

/// Declared post-merge human-only action persisted as an open Handoff upon merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostMergeAction {
    /// Concrete action for the human User to perform after merge.
    pub action: String,
    /// Mandatory explanation of why only a human can perform this action.
    pub why_only_human: String,
}

impl PostMergeAction {
    /// Validate that both `action` and `why_only_human` are non-empty.
    ///
    /// # Errors
    /// Description of the missing field.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.action.trim().is_empty() {
            return Err("post-merge action requires a non-empty action description");
        }
        if self.why_only_human.trim().is_empty() {
            return Err("post-merge action requires a non-empty why_only_human justification");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finding_gate_respects_strictest_category_and_nit_never_blocks() {
        let gate = FindingGate {
            default: Some(Severity::Major),
            categories: BTreeMap::from([
                ("security".to_owned(), Some(Severity::Minor)),
                ("style".to_owned(), None),
            ]),
        };
        let make = |cats: &[&str], severity| FindingReport {
            categories: cats.iter().map(|s| (*s).to_owned()).collect(),
            severity,
            location: "src/lib.rs:10".to_owned(),
            problem: "issue".to_owned(),
            fix: "fix it".to_owned(),
        };
        assert_eq!(make(&["security"], Severity::Minor).validate(), Ok(()));
        assert!(gate.blocks(&make(&["security", "style"], Severity::Minor)));
        assert!(!gate.blocks(&make(&["security"], Severity::Nit)));
        assert!(!gate.blocks(&make(&["style"], Severity::Major)));
        assert!(gate.blocks(&make(&["correctness"], Severity::Major)));
        assert!(!gate.blocks(&make(&["correctness"], Severity::Minor)));
        assert_eq!(
            gate.compute_outcome(&[make(&["security"], Severity::Minor)]),
            Outcome("changes_requested".to_owned())
        );
        assert_eq!(
            gate.compute_outcome(&[make(&["security"], Severity::Nit)]),
            Outcome("approved".to_owned())
        );
    }

    #[test]
    fn validates_findings_answers_statuses_and_post_merge_actions() {
        for s in [Severity::Nit, Severity::Minor, Severity::Major] {
            assert_eq!(Severity::from_name(s.as_str()), Some(s));
        }
        assert_eq!(Severity::from_name("blocker"), None);
        for st in [
            FindingStatus::Open,
            FindingStatus::Fixed,
            FindingStatus::Withdrawn,
            FindingStatus::ClosedByApproval,
        ] {
            assert_eq!(FindingStatus::from_name(st.as_str()), Some(st));
        }
        assert_eq!(FindingStatus::from_name("other"), None);

        for bad in [
            FindingReport {
                categories: vec![],
                severity: Severity::Major,
                location: "a".to_owned(),
                problem: "b".to_owned(),
                fix: "c".to_owned(),
            },
            FindingReport {
                categories: vec!["x".to_owned()],
                severity: Severity::Major,
                location: " ".to_owned(),
                problem: "b".to_owned(),
                fix: "c".to_owned(),
            },
            FindingReport {
                categories: vec!["x".to_owned()],
                severity: Severity::Major,
                location: "a".to_owned(),
                problem: " ".to_owned(),
                fix: "c".to_owned(),
            },
            FindingReport {
                categories: vec!["x".to_owned()],
                severity: Severity::Major,
                location: "a".to_owned(),
                problem: "b".to_owned(),
                fix: " ".to_owned(),
            },
        ] {
            assert!(bad.validate().is_err());
        }
        assert!(
            PostMergeAction {
                action: "  ".to_owned(),
                why_only_human: "reason".to_owned(),
            }
            .validate()
            .is_err()
        );
        assert!(
            FindingAnswer::Disputed {
                reason: "  ".to_owned()
            }
            .validate()
            .is_err()
        );
        assert_eq!(
            FindingAnswer::Disputed {
                reason: "tested".to_owned()
            }
            .validate(),
            Ok(())
        );
        assert!(
            PostMergeAction {
                action: "Rotate prod secret".to_owned(),
                why_only_human: "   ".to_owned(),
            }
            .validate()
            .is_err()
        );
        assert_eq!(
            PostMergeAction {
                action: "Rotate prod secret".to_owned(),
                why_only_human: "requires hardware key".to_owned(),
            }
            .validate(),
            Ok(())
        );
    }
}
