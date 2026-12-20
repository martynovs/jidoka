//! Pure Usage accounting and aggregation across Workers, issues, Roles, and Projects
//! ([ADR 0014](../../../docs/adr/0014-agents-report-usage-and-telemetry-over-opentelemetry.md)).
//!
//! A Worker that exported no OpenTelemetry Usage is recorded as [`UsageStatus::Unknown`] with a
//! reason, never as zero.

use std::collections::{BTreeMap, BTreeSet};

/// Reason assigned to a Worker that exported no OpenTelemetry Usage records.
pub const UNKNOWN_USAGE_REASON: &str = "no OpenTelemetry Usage exported";

/// Summed token counts across one or more OpenTelemetry `worker_usage` Events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenTotals {
    /// Input (prompt) tokens.
    pub input_tokens: u64,
    /// Output (completion) tokens.
    pub output_tokens: u64,
    /// Prompt-cache read tokens.
    pub cache_read_tokens: u64,
    /// Prompt-cache creation tokens.
    pub cache_creation_tokens: u64,
    /// Number of `worker_usage` Events summed.
    pub calls: u64,
}

impl TokenTotals {
    /// Add `other` into `self` with saturating arithmetic.
    pub fn add(&mut self, other: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_creation_tokens = self
            .cache_creation_tokens
            .saturating_add(other.cache_creation_tokens);
        self.calls = self.calls.saturating_add(other.calls);
    }

    /// Total tokens across all four categories.
    #[must_use]
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_creation_tokens)
    }
}

/// Identity metadata for a placed Worker used to detect missing Usage exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerMeta {
    /// Worker identifier.
    pub worker: String,
    /// Factory issue id (`project#number`).
    pub issue: String,
    /// Role name.
    pub role: String,
    /// Project name.
    pub project: String,
}

/// One persisted `worker_usage` Event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecord {
    /// Worker identifier.
    pub worker: String,
    /// Factory issue id (`project#number`).
    pub issue: String,
    /// Role name.
    pub role: String,
    /// Project name.
    pub project: String,
    /// Model name reported by the Agent.
    pub model: String,
    /// Input tokens for this Event.
    pub input_tokens: u64,
    /// Output tokens for this Event.
    pub output_tokens: u64,
    /// Cache-read tokens for this Event.
    pub cache_read_tokens: u64,
    /// Cache-creation tokens for this Event.
    pub cache_creation_tokens: u64,
    /// Event timestamp in milliseconds since Unix epoch.
    pub at: i64,
}

/// Usage state for a single Worker: either summed from exported Events, or unknown with a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageStatus {
    /// At least one `worker_usage` Event was exported for this Worker.
    Known {
        /// Combined totals across all models for this Worker.
        totals: TokenTotals,
        /// Breakdown by model name.
        by_model: BTreeMap<String, TokenTotals>,
    },
    /// No `worker_usage` Event was exported for this Worker (never treated as zero).
    Unknown {
        /// Human-readable reason explaining why Usage is unknown.
        reason: String,
    },
}

/// Per-Worker Usage summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerUsageSummary {
    /// Worker identifier.
    pub worker: String,
    /// Factory issue id.
    pub issue: String,
    /// Role name.
    pub role: String,
    /// Project name.
    pub project: String,
    /// Known totals or unknown reason.
    pub status: UsageStatus,
}

/// Aggregated Usage bucket for an issue, Role, or Project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageBucket {
    /// Summed tokens across Workers with known Usage in this bucket.
    pub totals: TokenTotals,
    /// Count of Workers in this bucket with known Usage.
    pub known_workers: u64,
    /// Worker identifiers in this bucket whose Usage is unknown.
    pub unknown_workers: Vec<String>,
}

impl UsageBucket {
    /// Whether at least one Worker in this bucket exported Usage.
    #[must_use]
    pub fn has_known_usage(&self) -> bool {
        self.known_workers > 0
    }
}

/// Full Usage aggregation report across Workers, issues, Roles, Projects, and models.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageReport {
    /// Per-Worker summaries sorted by Worker id.
    pub workers: Vec<WorkerUsageSummary>,
    /// Rollup by issue id.
    pub by_issue: BTreeMap<String, UsageBucket>,
    /// Rollup by Role name.
    pub by_role: BTreeMap<String, UsageBucket>,
    /// Rollup by Project name.
    pub by_project: BTreeMap<String, UsageBucket>,
    /// Rollup by model name across all known records.
    pub by_model: BTreeMap<String, TokenTotals>,
}

/// Aggregate `records` against all placed `workers`, marking Workers with no exported Usage as
/// [`UsageStatus::Unknown`] rather than zero.
#[must_use]
pub fn aggregate_usage(workers: &[WorkerMeta], records: &[UsageRecord]) -> UsageReport {
    let mut meta_by_worker: BTreeMap<String, WorkerMeta> = BTreeMap::new();
    for meta in workers {
        meta_by_worker.insert(meta.worker.clone(), meta.clone());
    }
    let mut per_worker_models: BTreeMap<String, BTreeMap<String, TokenTotals>> = BTreeMap::new();
    let mut by_model: BTreeMap<String, TokenTotals> = BTreeMap::new();

    for rec in records {
        meta_by_worker
            .entry(rec.worker.clone())
            .or_insert_with(|| WorkerMeta {
                worker: rec.worker.clone(),
                issue: rec.issue.clone(),
                role: rec.role.clone(),
                project: rec.project.clone(),
            });
        let delta = TokenTotals {
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cache_read_tokens: rec.cache_read_tokens,
            cache_creation_tokens: rec.cache_creation_tokens,
            calls: 1,
        };
        per_worker_models
            .entry(rec.worker.clone())
            .or_default()
            .entry(rec.model.clone())
            .or_default()
            .add(&delta);
        by_model.entry(rec.model.clone()).or_default().add(&delta);
    }

    let mut report = UsageReport {
        by_model,
        ..UsageReport::default()
    };

    let all_workers: BTreeSet<String> = meta_by_worker.keys().cloned().collect();
    for worker_id in all_workers {
        let Some(meta) = meta_by_worker.get(&worker_id) else {
            continue;
        };
        let status = if let Some(models) = per_worker_models.remove(&worker_id) {
            let mut totals = TokenTotals::default();
            for model_totals in models.values() {
                totals.add(model_totals);
            }
            add_known(&mut report.by_issue, &meta.issue, &totals);
            add_known(&mut report.by_role, &meta.role, &totals);
            add_known(&mut report.by_project, &meta.project, &totals);
            UsageStatus::Known {
                totals,
                by_model: models,
            }
        } else {
            add_unknown(&mut report.by_issue, &meta.issue, &worker_id);
            add_unknown(&mut report.by_role, &meta.role, &worker_id);
            add_unknown(&mut report.by_project, &meta.project, &worker_id);
            UsageStatus::Unknown {
                reason: UNKNOWN_USAGE_REASON.to_owned(),
            }
        };
        report.workers.push(WorkerUsageSummary {
            worker: worker_id,
            issue: meta.issue.clone(),
            role: meta.role.clone(),
            project: meta.project.clone(),
            status,
        });
    }

    report
}

fn add_known(map: &mut BTreeMap<String, UsageBucket>, key: &str, totals: &TokenTotals) {
    let bucket = map.entry(key.to_owned()).or_default();
    bucket.totals.add(totals);
    bucket.known_workers = bucket.known_workers.saturating_add(1);
}

fn add_unknown(map: &mut BTreeMap<String, UsageBucket>, key: &str, worker: &str) {
    map.entry(key.to_owned())
        .or_default()
        .unknown_workers
        .push(worker.to_owned());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(worker: &str, issue: &str, role: &str, project: &str) -> WorkerMeta {
        WorkerMeta {
            worker: worker.to_owned(),
            issue: issue.to_owned(),
            role: role.to_owned(),
            project: project.to_owned(),
        }
    }

    fn record(worker: &str, issue: &str, role: &str, project: &str, model: &str) -> UsageRecord {
        UsageRecord {
            worker: worker.to_owned(),
            issue: issue.to_owned(),
            role: role.to_owned(),
            project: project.to_owned(),
            model: model.to_owned(),
            input_tokens: 100,
            output_tokens: 40,
            cache_read_tokens: 20,
            cache_creation_tokens: 10,
            at: 1000,
        }
    }

    #[test]
    fn aggregates_known_and_marks_unexported_workers_as_unknown() {
        let workers = vec![
            meta("w1", "p#1", "developer", "p"),
            meta("w2", "p#1", "reviewer", "p"),
            meta("w3", "p#2", "developer", "p"),
        ];
        let records = vec![
            record("w1", "p#1", "developer", "p", "claude-sonnet"),
            record("w1", "p#1", "developer", "p", "claude-opus"),
        ];

        let report = aggregate_usage(&workers, &records);
        assert_eq!(report.workers.len(), 3);
        assert!(matches!(
            report.workers[0].status,
            UsageStatus::Known { ref totals, .. } if totals.input_tokens == 200 && totals.calls == 2 && totals.total_tokens() == 340
        ));
        assert_eq!(
            report.workers[1].status,
            UsageStatus::Unknown {
                reason: UNKNOWN_USAGE_REASON.to_owned()
            }
        );

        let p1 = &report.by_issue["p#1"];
        assert!(p1.has_known_usage());
        assert_eq!(p1.known_workers, 1);
        assert_eq!(p1.unknown_workers, vec!["w2"]);

        let p2 = &report.by_issue["p#2"];
        assert!(!p2.has_known_usage());
        assert_eq!(p2.unknown_workers, vec!["w3"]);

        assert_eq!(report.by_role["developer"].known_workers, 1);
        assert_eq!(report.by_role["developer"].unknown_workers, vec!["w3"]);
        assert_eq!(report.by_project["p"].totals.output_tokens, 80);
        assert_eq!(report.by_model.len(), 2);
    }
}
