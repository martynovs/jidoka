//! Pure sans-IO `wrq` Evidence verification for Steps that require verified job runs on `done`
//! ([ADR 0018](../../../docs/adr/0018-a-done-carries-evidence-of-the-wrq-jobs-the-project-requires.md)).

use std::collections::{BTreeMap, BTreeSet};

/// Evidence requirement declared on a Pipeline Step (e.g. `source = "wrq"`, `jobs = ["gate"]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRequirement {
    /// Evidence source name (currently `"wrq"`).
    pub source: String,
    /// Required job names (each must have a matching passed `wrq` job for the current tree).
    pub jobs: Vec<String>,
}

/// Expected execution context of the Worker submitting Evidence on `done`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedContext {
    /// Project name.
    pub project: String,
    /// Factory issue id (`project#number`).
    pub issue: String,
    /// Git tree SHA of the Forge branch head.
    pub head_tree: String,
}

/// Summary of a `wrq` job fetched from the `wrq` API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrqJobRecord {
    /// Unique `wrq` job identifier.
    pub id: String,
    /// Job recipe/entry name (e.g. `"gate"`, `"check"`).
    pub name: String,
    /// Lifecycle phase (e.g. `"Ended"`, `"finished"`, `"running"`, `"queued"`).
    pub phase: String,
    /// Terminal outcome (e.g. `"Passed"`, `"passed"`, `"failed"`).
    pub outcome: String,
    /// Source Project recorded by the Outpost `wrq` proxy/wrapper.
    pub project: Option<String>,
    /// Source issue id recorded by the Outpost `wrq` proxy/wrapper.
    pub issue: Option<String>,
    /// Source Worker id recorded by the Outpost `wrq` proxy/wrapper.
    pub worker: Option<String>,
    /// Source Worktree recorded by the Outpost `wrq` proxy/wrapper.
    pub worktree: Option<String>,
    /// Git tree / content hash of the tree the job actually ran against.
    pub content_hash: Option<String>,
}

/// Verified Evidence record for one required job name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedEvidence {
    /// Required job name.
    pub job_name: String,
    /// Verified `wrq` job id.
    pub job_id: String,
    /// Verified git tree hash.
    pub content_hash: String,
}

/// Reason a submitted Evidence set failed verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceMismatch {
    /// No submitted job satisfied this required job name.
    MissingRequiredJob {
        /// Missing job name.
        job: String,
        /// Expected pushed branch head tree SHA.
        expected_tree: String,
    },
    /// The same job id was listed more than once.
    DuplicateJob {
        /// Duplicated job id.
        id: String,
    },
    /// The submitted job id was not returned by `wrq`.
    UnknownJob {
        /// Submitted job id.
        id: String,
    },
    /// The job's name is not among the Step's required job names.
    UnexpectedJobName {
        /// Submitted job id.
        id: String,
        /// Actual job name.
        got: String,
        /// Required job names configured for this Step.
        required: Vec<String>,
    },
    /// The job did not run for this Project.
    WrongProject {
        /// Submitted job id.
        id: String,
        /// Expected Project.
        expected: String,
        /// Actual Project recorded on the job.
        got: Option<String>,
    },
    /// The job did not run for this issue.
    WrongIssue {
        /// Submitted job id.
        id: String,
        /// Expected issue id.
        expected: String,
        /// Actual issue id recorded on the job.
        got: Option<String>,
    },
    /// The job has not finished yet.
    NotEnded {
        /// Submitted job id.
        id: String,
        /// Current lifecycle phase.
        phase: String,
    },
    /// The job finished without passing.
    NotPassed {
        /// Submitted job id.
        id: String,
        /// Terminal outcome.
        outcome: String,
    },
    /// The job's content hash does not match the Forge branch head's git tree.
    TreeMismatch {
        /// Submitted job id.
        id: String,
        /// Expected Forge branch head tree SHA.
        expected_tree: String,
        /// Actual content hash reported by `wrq`.
        got_tree: Option<String>,
    },
}

fn check_record(
    record: &WrqJobRecord,
    required_names: &BTreeSet<&str>,
    expected: &ExpectedContext,
    mismatches: &mut Vec<EvidenceMismatch>,
) -> bool {
    let before = mismatches.len();
    if !required_names.contains(record.name.as_str()) {
        mismatches.push(EvidenceMismatch::UnexpectedJobName {
            id: record.id.clone(),
            got: record.name.clone(),
            required: required_names.iter().copied().map(str::to_owned).collect(),
        });
    }
    if record.project.as_deref() != Some(expected.project.as_str()) {
        mismatches.push(EvidenceMismatch::WrongProject {
            id: record.id.clone(),
            expected: expected.project.clone(),
            got: record.project.clone(),
        });
    }
    if record.issue.as_deref() != Some(expected.issue.as_str()) {
        mismatches.push(EvidenceMismatch::WrongIssue {
            id: record.id.clone(),
            expected: expected.issue.clone(),
            got: record.issue.clone(),
        });
    }
    let ended =
        record.phase.eq_ignore_ascii_case("ended") || record.phase.eq_ignore_ascii_case("finished");
    if !ended {
        mismatches.push(EvidenceMismatch::NotEnded {
            id: record.id.clone(),
            phase: record.phase.clone(),
        });
    } else if !record.outcome.eq_ignore_ascii_case("passed") {
        mismatches.push(EvidenceMismatch::NotPassed {
            id: record.id.clone(),
            outcome: record.outcome.clone(),
        });
    }
    if record.content_hash.as_deref() != Some(expected.head_tree.as_str()) {
        mismatches.push(EvidenceMismatch::TreeMismatch {
            id: record.id.clone(),
            expected_tree: expected.head_tree.clone(),
            got_tree: record.content_hash.clone(),
        });
    }
    mismatches.len() == before
}

/// Verify submitted `wrq` job ids against `req`, `expected`, and the fetched `records`.
///
/// # Errors
/// Every mismatch found so the refusal `Reply` can tell the Agent exactly what is missing.
pub fn verify_evidence(
    req: &EvidenceRequirement,
    expected: &ExpectedContext,
    submitted_ids: &[String],
    records: &BTreeMap<String, WrqJobRecord>,
) -> Result<Vec<VerifiedEvidence>, Vec<EvidenceMismatch>> {
    let required_names: BTreeSet<&str> = req.jobs.iter().map(String::as_str).collect();
    let mut seen_ids = BTreeSet::new();
    let mut satisfied = BTreeMap::<String, VerifiedEvidence>::new();
    let mut mismatches = Vec::new();

    for id in submitted_ids {
        if !seen_ids.insert(id.as_str()) {
            mismatches.push(EvidenceMismatch::DuplicateJob { id: id.clone() });
            continue;
        }
        let Some(record) = records.get(id) else {
            mismatches.push(EvidenceMismatch::UnknownJob { id: id.clone() });
            continue;
        };
        if check_record(record, &required_names, expected, &mut mismatches) {
            satisfied.insert(
                record.name.clone(),
                VerifiedEvidence {
                    job_name: record.name.clone(),
                    job_id: record.id.clone(),
                    content_hash: expected.head_tree.clone(),
                },
            );
        }
    }

    for job in &req.jobs {
        if !satisfied.contains_key(job) {
            mismatches.push(EvidenceMismatch::MissingRequiredJob {
                job: job.clone(),
                expected_tree: expected.head_tree.clone(),
            });
        }
    }

    if mismatches.is_empty() {
        Ok(req
            .jobs
            .iter()
            .filter_map(|name| satisfied.get(name).cloned())
            .collect())
    } else {
        Err(mismatches)
    }
}

/// Render a human- and Agent-readable refusal `Reply` explaining every Evidence mismatch.
#[must_use]
pub fn format_refusal(mismatches: &[EvidenceMismatch]) -> String {
    let lines: Vec<String> = mismatches
        .iter()
        .map(|m| match m {
            EvidenceMismatch::MissingRequiredJob { job, expected_tree } => {
                format!(
                    "- missing required wrq job `{job}` for pushed branch head tree `{expected_tree}`"
                )
            }
            EvidenceMismatch::DuplicateJob { id } => {
                format!("- duplicate wrq job id `{id}`")
            }
            EvidenceMismatch::UnknownJob { id } => {
                format!("- wrq job `{id}` was not found")
            }
            EvidenceMismatch::UnexpectedJobName { id, got, required } => {
                format!(
                    "- wrq job `{id}` ran `{got}`, which is not a required job for this Step (expected one of: {})",
                    required.join(", ")
                )
            }
            EvidenceMismatch::WrongProject { id, expected, got } => {
                format!(
                    "- wrq job `{id}` belongs to Project {:?}, expected `{expected}`",
                    got.as_deref().unwrap_or("none")
                )
            }
            EvidenceMismatch::WrongIssue { id, expected, got } => {
                format!(
                    "- wrq job `{id}` belongs to issue {:?}, expected `{expected}`",
                    got.as_deref().unwrap_or("none")
                )
            }
            EvidenceMismatch::NotEnded { id, phase } => {
                format!("- wrq job `{id}` has not finished yet (phase: `{phase}`)")
            }
            EvidenceMismatch::NotPassed { id, outcome } => {
                format!("- wrq job `{id}` did not pass (outcome: `{outcome}`)")
            }
            EvidenceMismatch::TreeMismatch {
                id,
                expected_tree,
                got_tree,
            } => format!(
                "- wrq job `{id}` ran against tree {:?}, but the pushed branch head tree is `{expected_tree}`",
                got_tree.as_deref().unwrap_or("none")
            ),
        })
        .collect();
    format!(
        "done refused: required wrq Evidence did not pass verification:\n{}\nRun the required wrq job(s) against the pushed branch head and call `done` again with the passing job id(s).",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> EvidenceRequirement {
        EvidenceRequirement {
            source: "wrq".to_owned(),
            jobs: vec!["gate".to_owned()],
        }
    }

    fn expected() -> ExpectedContext {
        ExpectedContext {
            project: "jidoka".to_owned(),
            issue: "jidoka#15".to_owned(),
            head_tree: "aabbcc112233".to_owned(),
        }
    }

    fn good_record(id: &str) -> WrqJobRecord {
        WrqJobRecord {
            id: id.to_owned(),
            name: "gate".to_owned(),
            phase: "Ended".to_owned(),
            outcome: "Passed".to_owned(),
            project: Some("jidoka".to_owned()),
            issue: Some("jidoka#15".to_owned()),
            worker: Some("dev-1".to_owned()),
            worktree: Some("/wt/jidoka-15".to_owned()),
            content_hash: Some("aabbcc112233".to_owned()),
        }
    }

    #[test]
    fn valid_evidence_passes_including_after_rebase_with_same_tree() {
        let records = BTreeMap::from([("job-1".to_owned(), good_record("job-1"))]);
        let verified = verify_evidence(&req(), &expected(), &["job-1".to_owned()], &records)
            .expect("valid evidence passes");
        assert_eq!(
            verified,
            vec![VerifiedEvidence {
                job_name: "gate".to_owned(),
                job_id: "job-1".to_owned(),
                content_hash: "aabbcc112233".to_owned(),
            }]
        );
    }

    #[test]
    fn rejects_every_mismatch_and_formats_refusal() {
        let mut bad = good_record("j1");
        bad.name = "lint".to_owned();
        bad.project = Some("other".to_owned());
        bad.issue = Some("other#1".to_owned());
        bad.worker = Some("other-w".to_owned());
        bad.worktree = Some("/wt/other".to_owned());
        bad.phase = "running".to_owned();
        bad.content_hash = Some("000000".to_owned());

        let mut failed = good_record("j2");
        failed.outcome = "failed".to_owned();

        let records = BTreeMap::from([("j1".to_owned(), bad), ("j2".to_owned(), failed)]);
        let errs = verify_evidence(
            &req(),
            &expected(),
            &[
                "j1".to_owned(),
                "j1".to_owned(),
                "j2".to_owned(),
                "missing-id".to_owned(),
            ],
            &records,
        )
        .unwrap_err();
        let text = format_refusal(&errs);
        assert!(text.contains("missing required wrq job `gate`"));
        assert!(text.contains("duplicate wrq job id `j1`"));
        assert!(text.contains("wrq job `missing-id` was not found"));
        assert!(text.contains("not a required job"));
        assert!(text.contains("belongs to Project"));
        assert!(text.contains("belongs to issue"));
        assert!(text.contains("has not finished yet"));
        assert!(text.contains("did not pass"));
        assert!(text.contains("pushed branch head tree"));
    }
}
