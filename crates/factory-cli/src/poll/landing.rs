//! The Factory's mechanical merge Job. Polling observes the Forge; only a reconciled Intent
//! can finish the Step and make issue closure eligible.

use std::collections::BTreeSet;

use jidoka_domain::evidence::ExpectedContext;
use jidoka_domain::intent::{IntentKind, VisibleId, format_with_visible_id};
use jidoka_domain::merge::{
    CheckedMerge, CiMode, MergeConfig, MergeDecision, MergeMethod, MergeObservation, MergePolicy,
    MergeReconciliation, RepairMode, RepoRules, STALE_BRANCH_REASON, forge_check_hold, newest_runs,
    reconcile_merge,
};
use jidoka_domain::pipeline::{MergeOutcome, State, StepName};
use jidoka_factory_store::{
    CourseRow, ForgeIntent, Key, MergeCheckWait, MergeDecisionPurpose, MergeEffect, MergeLock,
    MergeProgress, MergeReturn, MergeWorkerBinding, NewMergeRequest, Registry,
};
use jidoka_forge::{
    CheckConclusion, CheckRun, Error as ForgeError, Issue, MergeRequest, MergeRequestState,
    Revision,
};
use serde::{Deserialize, Serialize};

use super::{COMPLETED, Poller, Project, Trouble};
use crate::clock::now_ms;
use crate::drive::{legacy_merge, mechanical_merge_advance};
use crate::layers::{Files, ROLES_FILE, parse_table};

const MERGE_FILE: &str = ".jidoka/merge.toml";
const DRAFT_DESTINATION_CHANGED: &str = "draft-destination-changed";
const MERGE_SETTINGS: &str = "merge-configuration";
const MECHANICAL_EVIDENCE: &str = "mechanical-evidence";
const BLOCKING_FINDING_OWNER: &str = "blocking-finding-owner";
const RETURNS: usize = 3;
const MERGEABILITY_WAIT_MS: i64 = 30_000;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Forge(#[from] ForgeError),
    #[error(transparent)]
    Store(#[from] jidoka_factory_store::Error),
    #[error("the Forge issue is confidential")]
    ConfidentialInputsWithdrawn,
    #[error("{0}")]
    Wait(String),
}

impl From<super::inputs::Error> for Error {
    fn from(error: super::inputs::Error) -> Self {
        match error {
            super::inputs::Error::Forge(why) => Self::Forge(why),
            super::inputs::Error::Store(why) => Self::Store(why),
        }
    }
}

impl From<crate::layers::LayerError> for Error {
    fn from(error: crate::layers::LayerError) -> Self {
        Self::Wait(error.to_string())
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Dispatch {
    expected_head_sha: String,
    base_branch: String,
    base: String,
    method: String,
    visit: usize,
}

impl Dispatch {
    fn read(intent: &ForgeIntent) -> Result<Self, Error> {
        serde_json::from_str(&intent.body)
            .map_err(|why| Error::Wait(format!("cannot read merge Intent {}: {why}", intent.id)))
    }
}

const UNCONFIRMED_SOURCE_HEAD: &str = "unconfirmed-source-head";

struct CourseOnForge<'a> {
    project: &'a Project,
    number: u64,
    id: &'a str,
    row: CourseRow,
    progress: MergeProgress,
    claim: &'a dyn MergeLock,
}

struct DefaultFiles<'a> {
    project: &'a Project,
    commit: &'a str,
}

impl Files for DefaultFiles<'_> {
    fn read(&self, _project: &str, path: &str) -> Result<Option<String>, String> {
        let text = self
            .project
            .forge
            .read_file_at(&self.project.repo, self.commit, path)
            .map_err(|why| why.to_string())?;
        if text
            .as_ref()
            .is_some_and(|text| text.len() > crate::layers::MAX_FILE)
        {
            return Err(format!("{path} exceeds the Project settings size limit"));
        }
        Ok(text)
    }
}

impl<S> Poller<S>
where
    S: super::Store
        + super::Failures
        + super::Fleet
        + super::Intents
        + super::Findings
        + super::Messages
        + super::Merges
        + super::People
        + super::Quotas
        + Registry,
{
    pub(super) fn follow_absent_courses(
        &self,
        project: &Project,
        observed: &BTreeSet<String>,
    ) -> Vec<Trouble> {
        let pending = self
            .store
            .unfinished_merges(&project.id)
            .and_then(|mut issues| {
                for intent in self.store.pending_intents(&project.id)? {
                    if let Some(number) = intent
                        .id
                        .strip_prefix("merge-mr:")
                        .or_else(|| intent.id.strip_prefix("open-mr:"))
                        .and_then(|id| id.rsplit_once(':'))
                        .map(|(_, n)| n)
                    {
                        issues.push(format!("{}#{number}", project.id));
                    }
                }
                Ok(issues)
            });
        let ids = match pending {
            Ok(ids) => ids.into_iter().collect::<BTreeSet<_>>(),
            Err(error) => {
                return vec![Self::trouble(
                    project,
                    "merge reconciliation",
                    &error.to_string(),
                )];
            }
        };
        let mut troubles = Vec::new();
        for id in ids.difference(observed) {
            let Some(number) = id.rsplit_once('#').and_then(|(_, n)| n.parse().ok()) else {
                continue;
            };
            let issue = project.forge.issue(&project.repo, number);
            if let Err(error) = self.poll_merge(project, id, number, issue.as_ref()) {
                troubles.push(Self::trouble(project, id, &error.to_string()));
            }
        }
        troubles
    }

    pub(super) fn follow_course(
        &self,
        project: &Project,
        issue: &Issue,
        id: &str,
    ) -> Option<Trouble> {
        self.poll_merge(project, id, issue.number, Ok(issue))
            .err()
            .map(|error| Self::trouble(project, id, &error.to_string()))
    }

    pub(super) fn follow_confidential_listing(
        &self,
        project: &Project,
        confidential: Vec<u64>,
        troubles: &mut Vec<Trouble>,
    ) -> BTreeSet<String> {
        let mut observed = BTreeSet::new();
        for number in confidential {
            let id = format!("{}#{number}", project.id);
            if observed.contains(&id) {
                continue;
            }
            if let Err(error) =
                self.poll_merge(project, &id, number, Err(&ForgeError::ConfidentialIssue))
                && !matches!(error, Error::Forge(ForgeError::ConfidentialIssue))
            {
                troubles.push(Self::trouble(project, &id, &error.to_string()));
            }
            observed.insert(id);
        }
        observed
    }

    fn poll_merge(
        &self,
        project: &Project,
        id: &str,
        number: u64,
        issue: Result<&Issue, &ForgeError>,
    ) -> Result<(), Error> {
        let Some(row) = self.store.course(id)? else {
            return Ok(());
        };
        if !needs_merge_poll(&row) {
            return Ok(());
        }
        let confidential = matches!(issue, Err(ForgeError::ConfidentialIssue));
        if confidential {
            self.store
                .withdraw_forge_inputs(&project.id, id, now_ms())?;
        }
        if self.store.merge_progress(id)?.finalized
            && !issue.is_ok_and(|issue| needs_issue_completion(project, issue))
        {
            return Ok(());
        }
        let Some(claim) = self.store.try_lock_merge(id)? else {
            return Ok(());
        };
        let Some(row) = self.store.course(id)? else {
            return Ok(());
        };
        let mut course = CourseOnForge {
            project,
            number,
            id,
            row,
            progress: self.store.merge_progress(id)?,
            claim: &*claim,
        };
        let result = self.follow_claimed_course(&mut course, issue);
        if let Err(error) = &result {
            if !confidential && matches!(error, Error::Forge(ForgeError::ConfidentialIssue)) {
                self.store
                    .withdraw_forge_inputs(&project.id, id, now_ms())?;
            }
            self.wait_at(&course, &error.to_string())?;
        }
        result
    }

    fn follow_claimed_course(
        &self,
        course: &mut CourseOnForge<'_>,
        issue: Result<&Issue, &ForgeError>,
    ) -> Result<(), Error> {
        if course.progress.finalized {
            return issue.map_or(Ok(()), |issue| Self::finish_issue(course, issue));
        }
        match issue {
            Ok(issue) => self.follow_observed(course, issue),
            Err(error) => self.follow_unavailable(course, error),
        }
    }

    fn follow_observed(&self, course: &mut CourseOnForge<'_>, issue: &Issue) -> Result<(), Error> {
        if course.row.state != State::Completed {
            if course.row.definition.has_factory_merge() {
                self.follow_merge(course, issue)?;
            } else if matches!(&course.row.state, State::At(step) if legacy_merge(&course.row, step))
            {
                return self.handoff(course, "legacy-merge-step", "This Course reached a legacy merge Step. Reconcile it on the Forge; the Factory will not send a legacy merge.");
            }
        }
        if course.row.state == State::Completed {
            self.finish(course, issue)?;
        }
        Ok(())
    }

    fn follow_unavailable(
        &self,
        course: &mut CourseOnForge<'_>,
        error: &ForgeError,
    ) -> Result<(), Error> {
        // A recorded merge can be confirmed without an issue snapshot, but
        // nothing on this path may dispatch a Forge write or finalize the issue.
        if matches!(&course.row.state, State::At(step) if course.row.definition.is_factory_merge(step))
            && course.progress.intent.is_some()
            && let Some(number) = course.progress.number
        {
            let mr = course
                .project
                .forge
                .merge_request(&course.project.repo, number)?;
            if mr.state != MergeRequestState::Open {
                self.reconcile(course, &mr)?;
            }
        } else if course.row.state == State::Completed
            && matches!(
                self.reconcile_legacy_intents(course)?,
                LegacyIntents::Unconfirmed
            )
        {
            return Ok(());
        }
        if matches!(error, ForgeError::ConfidentialIssue) {
            return Err(ForgeError::ConfidentialIssue.into());
        }
        Err(Error::Wait(format!("Cannot read the Forge issue: {error}")))
    }

    fn follow_merge(&self, course: &mut CourseOnForge<'_>, issue: &Issue) -> Result<(), Error> {
        let stored = self.store.issue(course.id)?;
        let title = stored
            .as_ref()
            .map_or(issue.title.as_str(), |stored| stored.title.as_str());
        let branch = crate::brief::branch_of(&course.number.to_string(), title);
        let active = match &course.row.state {
            State::At(step) => Some(step.clone()),
            _ => None,
        };
        let merge = active
            .as_ref()
            .filter(|step| course.row.definition.is_factory_merge(step));
        let found = self.merge_request(course, issue, &branch);
        // Observe even when request lookup failed, but report the lookup error first.
        let observed_inputs = self.observe_outside_gate(
            course,
            issue,
            &branch,
            active.as_ref(),
            merge.is_some(),
            &found,
        );
        let Some(mr) = found? else {
            observed_inputs?;
            return if merge.is_some() {
                Ok(())
            } else {
                self.clear_wait(course)
            };
        };
        if mr.head_branch != branch {
            return self.handoff(
                course,
                "wrong-source-branch",
                "The recorded merge request does not match the issue branch.",
            );
        }
        if mr.state == MergeRequestState::Open && !self.refresh_open_request(course, issue, &mr)? {
            return Ok(());
        }
        if let Some(step) = merge {
            self.follow_at_merge(course, issue, step, &mr, observed_inputs)
        } else {
            self.follow_before_merge(course, issue, &mr, observed_inputs)
        }
    }

    fn observe_outside_gate(
        &self,
        course: &CourseOnForge<'_>,
        issue: &Issue,
        branch: &str,
        active: Option<&StepName>,
        at_merge: bool,
        found: &Result<Option<MergeRequest>, Error>,
    ) -> Result<(), Error> {
        let matching = found.as_ref().ok().and_then(Option::as_ref).filter(|mr| {
            mr.head_branch == branch && (mr.state != MergeRequestState::Merged || !at_merge)
        });
        if issue.open && at_merge && matching.is_some_and(|mr| mr.state == MergeRequestState::Open)
        {
            return Ok(());
        }
        let role = active.and_then(|step| course.row.definition.worker_role_of(step));
        let number = if found.is_err() {
            course.progress.number
        } else {
            matching.map(|mr| mr.number)
        };
        self.observe_inputs(course, number, role).map(drop)
    }

    fn refresh_open_request(
        &self,
        course: &mut CourseOnForge<'_>,
        issue: &Issue,
        mr: &MergeRequest,
    ) -> Result<bool, Error> {
        if !self.clear_stale_requests(course, &mr.head_sha)? {
            return Ok(false);
        }
        self.retire_candidate_handoffs(course, mr.number, Some(&mr.head_sha))?;
        for subject in ["closed-merge-request", "missing-merge-intent"] {
            self.retire_resolved_handoff(course, subject)?;
        }
        if issue.open {
            self.retire_resolved_handoff(course, "closed-issue")?;
        }
        Ok(true)
    }

    fn follow_at_merge(
        &self,
        course: &mut CourseOnForge<'_>,
        issue: &Issue,
        step: &StepName,
        mr: &MergeRequest,
        observed_inputs: Result<(), Error>,
    ) -> Result<(), Error> {
        let reconciled = self.reconcile(course, mr);
        if mr.state != MergeRequestState::Open {
            let inputs = if mr.state == MergeRequestState::Closed
                || matches!(&observed_inputs, Err(Error::ConfidentialInputsWithdrawn))
            {
                observed_inputs
            } else if course.row.state != State::Completed {
                self.observe_inputs(course, Some(mr.number), None).map(drop)
            } else {
                Ok(())
            };
            return reconciled.and(inputs);
        }
        if reconciled? {
            return Ok(());
        }
        if !issue.open {
            self.hold_closed_issue(course)?;
            return observed_inputs;
        }
        let inputs = self.observe_inputs(course, Some(mr.number), None);
        self.gate(course, step, mr, inputs)
    }

    fn follow_before_merge(
        &self,
        course: &mut CourseOnForge<'_>,
        issue: &Issue,
        mr: &MergeRequest,
        observed_inputs: Result<(), Error>,
    ) -> Result<(), Error> {
        if mr.state != MergeRequestState::Open {
            self.retire_closed_request(course, mr.number)?;
            return self.handoff(course, "closed-merge-request", "The recorded merge request is closed. Reconcile it on the Forge; the Factory will not open a second one.");
        }
        if mr.draft
            && issue.open
            && development_reached_review(&course.row)
            && !self.mark_ready(course, mr.number)?
        {
            return observed_inputs;
        }
        observed_inputs?;
        self.clear_wait(course)
    }

    fn mark_ready(&self, course: &CourseOnForge<'_>, number: u64) -> Result<bool, Error> {
        let project = course.project;
        if !project.forge.issue(&project.repo, course.number)?.open {
            self.hold_closed_issue(course)?;
            return Ok(false);
        }
        course.claim.check()?;
        project.forge.mark_ready(&project.repo, number)?;
        Ok(true)
    }

    fn hold_closed_issue(&self, course: &CourseOnForge<'_>) -> Result<(), Error> {
        self.handoff(
            course,
            "closed-issue",
            "The Forge issue is closed. Reopen it before the Factory can send a merge.",
        )
    }

    fn observe_inputs(
        &self,
        course: &CourseOnForge<'_>,
        number: Option<u64>,
        role: Option<&str>,
    ) -> Result<usize, Error> {
        course.claim.check()?;
        match super::inputs::inputs(
            &*self.store,
            course.project,
            course.id,
            course.number,
            number,
            role,
        ) {
            Err(super::inputs::Error::Forge(ForgeError::ConfidentialIssue)) => {
                self.store
                    .withdraw_forge_inputs(&course.project.id, course.id, now_ms())?;
                Err(Error::ConfidentialInputsWithdrawn)
            }
            result => Ok(result?),
        }
    }

    fn merge_request(
        &self,
        course: &mut CourseOnForge<'_>,
        issue: &Issue,
        branch: &str,
    ) -> Result<Option<MergeRequest>, Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        if let Some(number) = course.progress.number {
            return Ok(Some(forge.merge_request(repo, number)?));
        }
        let id = format!("draft-mr:{}", course.id);
        let existing = self.store.intent_by_id(&id)?;
        let pending = existing
            .as_ref()
            .map(|intent| Draft::read(intent, branch))
            .transpose()?;
        let default = forge.default_branch(repo)?;
        if default.is_empty() {
            return Err(Error::Wait(
                "the Forge did not identify a default branch".to_owned(),
            ));
        }
        let recovery = pending
            .as_ref()
            .is_some_and(|draft| draft.base_branch != default);
        let request =
            Self::find_draft_request(course, branch, &default, recovery, existing.as_ref())?;
        if let Some((mr, confirmed)) = request {
            let recovered =
                is_open_into(&mr, branch, Some(&default)).then_some(DRAFT_DESTINATION_CHANGED);
            self.keep_request(course, mr.number, existing.as_ref(), confirmed, recovered)?;
            return Ok(Some(mr));
        }
        let Some(issue) = self.issue_for_draft(course, issue, branch, recovery)? else {
            return Ok(None);
        };
        let fresh;
        let (request, intent) = if let Some((intent, draft)) = existing.as_ref().zip(pending) {
            (draft, intent)
        } else {
            let at = now_ms();
            let (draft, intent) = draft_intent(course, &issue, id, branch, default, at);
            fresh = intent;
            if !self.store.save_merge(
                course.id,
                &course.progress,
                MergeEffect {
                    record: Some(&fresh),
                    ..MergeEffect::default()
                },
                at,
            )? {
                return Ok(None);
            }
            course.progress = self.store.merge_progress(course.id)?;
            (draft, &fresh)
        };
        self.dispatch_draft(course, &request, intent).map(Some)
    }

    fn issue_for_draft(
        &self,
        course: &CourseOnForge<'_>,
        issue: &Issue,
        branch: &str,
        recovery: bool,
    ) -> Result<Option<Issue>, Error> {
        let project = course.project;
        if !issue.open
            || project
                .forge
                .branch_revision(&project.repo, branch)?
                .is_none()
        {
            if matches!(&course.row.state, State::At(step) if course.row.definition.is_factory_merge(step))
            {
                self.wait_at(
                    course,
                    "waiting for the published issue branch and its merge request",
                )?;
            }
            return Ok(None);
        }
        if recovery {
            let why = "The pending draft targets the former default branch. The Factory could not find a matching open request into the current default branch. Retarget the request or open one into the current default branch on the Forge.";
            self.handoff(course, DRAFT_DESTINATION_CHANGED, why)?;
            return Err(Error::Wait(why.to_owned()));
        }
        let current = project.forge.issue(&project.repo, course.number)?;
        Ok(current.open.then_some(current))
    }

    fn find_draft_request(
        course: &CourseOnForge<'_>,
        branch: &str,
        default: &str,
        recovery: bool,
        intent: Option<&ForgeIntent>,
    ) -> Result<Option<(MergeRequest, bool)>, Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        if !recovery
            && let Some(intent) = intent
            && let Some(request) =
                forge.find_merge_request_with_intent(repo, branch, intent.visible_id.as_str())?
        {
            return Ok(Some((request, true)));
        }
        let open = forge.find_branch_merge_request(repo, branch, Some(default))?;
        if recovery || open.is_some() {
            return Ok(open.map(|mr| {
                let confirmed = intent.is_some_and(|intent| mr.carries_intent(&intent.visible_id));
                (mr, confirmed)
            }));
        }
        let history = forge.find_branch_merge_request(repo, branch, None)?;
        if history.as_ref().is_some_and(|mr| mr.base_branch != default) {
            return Err(Error::Wait(
                "The issue branch has a merge request into another branch. Retarget it or open a request into the current default branch on the Forge.".to_owned(),
            ));
        }
        Ok(history.map(|mr| (mr, false)))
    }

    fn dispatch_draft(
        &self,
        course: &mut CourseOnForge<'_>,
        draft: &Draft,
        intent: &ForgeIntent,
    ) -> Result<MergeRequest, Error> {
        let project = course.project;
        course.claim.check()?;
        let mr = project.forge.open_merge_request(
            &project.repo,
            &intent.target,
            &draft.base_branch,
            &draft.title,
            &draft.body,
            true,
        )?;
        let recovered = is_open_into(&mr, &intent.target, Some(&draft.base_branch))
            .then_some(DRAFT_DESTINATION_CHANGED);
        self.keep_request(course, mr.number, Some(intent), true, recovered)?;
        Ok(mr)
    }

    fn keep_request(
        &self,
        course: &mut CourseOnForge<'_>,
        number: u64,
        intent: Option<&ForgeIntent>,
        confirmed: bool,
        retire_handoff: Option<&str>,
    ) -> Result<(), Error> {
        let id = intent.map(|intent| intent.id.as_str());
        let mut next = course.progress.clone();
        next.number = Some(number);
        if !self.store.save_merge(
            course.id,
            &next,
            MergeEffect {
                complete: if confirmed { id } else { None },
                retire: if confirmed { None } else { id },
                retire_handoffs: retire_handoff.as_slice(),
                ..MergeEffect::default()
            },
            now_ms(),
        )? {
            return Err(Error::Wait(
                "another poll updated the merge request".to_owned(),
            ));
        }
        course.progress = self.store.merge_progress(course.id)?;
        Ok(())
    }

    fn reconcile(&self, course: &mut CourseOnForge<'_>, mr: &MergeRequest) -> Result<bool, Error> {
        if course.progress.number != Some(mr.number) {
            return Err(Error::Wait(
                "the Forge returned a different merge request than recorded".to_owned(),
            ));
        }
        if mr.state != MergeRequestState::Open {
            self.retire_closed_request(course, mr.number)?;
        }
        let Some(id) = course.progress.intent.clone() else {
            if mr.state != MergeRequestState::Open {
                self.handoff(course, "missing-merge-intent", "The merge request is no longer open and the Factory has no matching merge Intent. Reconcile it on the Forge.")?;
                return Ok(true);
            }
            return Ok(false);
        };
        self.reconcile_intent(course, mr, &id)
    }

    fn reconcile_intent(
        &self,
        course: &mut CourseOnForge<'_>,
        mr: &MergeRequest,
        id: &str,
    ) -> Result<bool, Error> {
        let intent = self
            .store
            .intent_by_id(id)?
            .ok_or_else(|| Error::Wait(format!("cannot find merge Intent {id}")))?;
        if intent.target.parse::<u64>().ok() != Some(mr.number) {
            return Err(Error::Wait(format!(
                "merge Intent {id} targets a different merge request than recorded"
            )));
        }
        let dispatch = Dispatch::read(&intent)?;
        if mr.base_branch != dispatch.base_branch {
            if mr.state == MergeRequestState::Open && !course.progress.receipt {
                self.retire(course, id)?;
                return Ok(false);
            }
            self.handoff(course, "different-merge-destination", "The merge request targets a different branch than the merge Intent. Reconcile it before completing the Course.")?;
            return Ok(true);
        }
        if mr.state == MergeRequestState::Open && course.progress.receipt {
            self.wait_at(course, "The Forge accepted the merge; waiting for the request to show it merged into the intended branch.")?;
            return Ok(true);
        }
        self.reconcile_source(course, mr, id, &dispatch)
    }

    fn reconcile_source(
        &self,
        course: &mut CourseOnForge<'_>,
        mr: &MergeRequest,
        id: &str,
        dispatch: &Dispatch,
    ) -> Result<bool, Error> {
        let project = course.project;
        let historical_source;
        let observed = match mr.state {
            MergeRequestState::Open => MergeObservation::Open(&mr.head_sha),
            MergeRequestState::Merged if course.progress.receipt => {
                MergeObservation::Merged(Some(&dispatch.expected_head_sha))
            }
            MergeRequestState::Merged => {
                historical_source = project.forge.merged_source_head(&project.repo, mr.number)?;
                MergeObservation::Merged(historical_source.as_deref())
            }
            MergeRequestState::Closed => MergeObservation::Closed,
        };
        match reconcile_merge(&dispatch.expected_head_sha, observed) {
            MergeReconciliation::Confirmed if dispatch.visit == course.row.visits.len() => {
                self.merged(course, id)?;
                Ok(true)
            }
            MergeReconciliation::Confirmed | MergeReconciliation::Unconfirmed => {
                self.handoff(course, UNCONFIRMED_SOURCE_HEAD, "The Forge cannot confirm a merge from the head recorded for this visit. Reconcile the merge before completing the Course.")?;
                Ok(true)
            }
            MergeReconciliation::Closed => {
                self.handoff(course, "closed-merge-request", "The recorded merge request was closed without merging. Reconcile it on the Forge.")?;
                Ok(true)
            }
            MergeReconciliation::Retry if dispatch.visit == course.row.visits.len() => Ok(false),
            MergeReconciliation::Superseded | MergeReconciliation::Retry => {
                self.retire(course, id)?;
                Ok(false)
            }
        }
    }

    fn retire(&self, course: &mut CourseOnForge<'_>, id: &str) -> Result<(), Error> {
        let mut next = course.progress.clone();
        next.intent = None;
        next.receipt = false;
        if !self.store.save_merge(
            course.id,
            &next,
            MergeEffect {
                retire: Some(id),
                ..MergeEffect::default()
            },
            now_ms(),
        )? {
            return Err(Error::Wait(
                "another poll updated the merge Intent".to_owned(),
            ));
        }
        course.progress = self.store.merge_progress(course.id)?;
        Ok(())
    }

    fn gate(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        inputs: Result<usize, Error>,
    ) -> Result<(), Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        let rules = match forge.repo_rules(repo) {
            Ok(rules) => rules,
            Err(error) => {
                self.observe_guarded_without_rules(course, mr)?;
                return Err(error.into());
            }
        };
        if mr.base_branch != rules.default_branch || mr.base_branch.is_empty() {
            return self.handoff(
                course,
                "wrong-default-branch",
                "The recorded merge request must target the Project's default branch.",
            );
        }
        self.retire_resolved_handoff(course, "wrong-default-branch")?;
        let Some((head, base)) = self.candidate_revisions(course, mr)? else {
            return Ok(());
        };
        let policy = DefaultFiles {
            project,
            commit: &base.sha,
        };
        if !self.review_accepted_for_candidate(course, step, &head, &policy)? {
            return Ok(());
        }
        if mr.draft {
            return self.mark_ready(course, mr.number).map(drop);
        }
        let Some(checked) = self.check_merge(course, step, mr, &policy, &rules)? else {
            return Ok(());
        };
        self.gate_checked_request(course, step, mr, &base, checked, inputs)
    }

    fn check_merge(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        rules: &RepoRules,
    ) -> Result<Option<(CheckedMerge, bool)>, Error> {
        let project = course.project;
        let Some(merge_policy) = self.gate_policy(course, step, mr, policy, rules)? else {
            return Ok(None);
        };
        self.retire_resolved_handoff(course, MERGE_SETTINGS)?;
        crate::faults::forge_rules_fit(&*self.store, project.forge_name(), &project.id, now_ms())?;
        let (checks, conflict) =
            match self.gate_checks(course, mr, policy.commit, &rules.required_checks) {
                Ok(observed) => observed,
                Err(error @ Error::Forge(_)) => {
                    self.gate_without_checks(course, step, mr, policy, &merge_policy, error)?;
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
        match merge_policy.check(&checks) {
            Ok(checked) => Ok(Some((checked, conflict))),
            Err(decision) => {
                self.hold_failed_checks(course, step, mr, policy, decision)?;
                Ok(None)
            }
        }
    }

    fn gate_checked_request(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        base: &Revision,
        (checked, conflict): (CheckedMerge, bool),
        inputs: Result<usize, Error>,
    ) -> Result<(), Error> {
        let project = course.project;
        let policy = DefaultFiles {
            project,
            commit: &base.sha,
        };
        let files = project
            .forge
            .compare_for_merge(&project.repo, &base.sha, &mr.head_sha);
        let method = match checked.method(files.as_ref().ok().map(|files| files.up_to_date)) {
            Ok(method) => method,
            Err(decision) => {
                let paths = files.as_ref().ok().and_then(|files| files.paths.as_deref());
                return self.hold_checked_candidate(course, step, mr, &policy, decision, paths);
            }
        };
        if !self.candidate_requests_allow(course, &mr.head_sha, None)? {
            return Ok(());
        }
        let paths = files?
            .paths
            .ok_or_else(|| Error::Wait("incomplete changed-path comparison".to_owned()))?;
        let guarded = self.guarded_paths_approved(course, mr, &policy, &paths)?;
        let count = inputs?;
        if count > 0 {
            return self.apply_gate_hold(
                course,
                step,
                &mr.head_sha,
                &policy,
                MergeDecision::WaitForInputs { count },
            );
        }
        if conflict {
            return Ok(());
        }
        if !self.candidate_may_dispatch(course, step, mr, base, guarded)? {
            return Ok(());
        }
        self.dispatch(course, mr, base, method)
    }

    fn review_accepted_for_candidate(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        head: &Revision,
        policy: &DefaultFiles<'_>,
    ) -> Result<bool, Error> {
        let evidence = match crate::pipelines::merge_evidence(
            &course.row.definition,
            policy,
            &course.project.id,
            &course.row.pipeline,
        ) {
            Ok(evidence) => evidence,
            Err(crate::pipelines::EvidencePolicyError::Read(error)) => return Err(error.into()),
            Err(crate::pipelines::EvidencePolicyError::Invalid(why)) => {
                self.handoff(course, MECHANICAL_EVIDENCE, &why)?;
                return Ok(false);
            }
        };
        let accepted = self.accepted_for_merge(course, step, head, &evidence);
        self.retire_resolved_handoff(course, MECHANICAL_EVIDENCE)?;
        if let Some((decision, why)) = accepted? {
            self.return_course(course, decision, &why, None)?;
            return Ok(false);
        }
        Ok(true)
    }

    fn observe_guarded_without_rules(
        &self,
        course: &CourseOnForge<'_>,
        mr: &MergeRequest,
    ) -> Result<(), Error> {
        let project = course.project;
        if !mr.draft
            && !mr.base_branch.is_empty()
            && project
                .forge
                .default_branch(&project.repo)
                .is_ok_and(|base| base == mr.base_branch)
            && let Some((_, base)) = self.candidate_revisions(course, mr)?
        {
            let policy = DefaultFiles {
                project,
                commit: &base.sha,
            };
            self.observe_guarded_candidate(course, mr, &policy)?;
        }
        Ok(())
    }

    fn observe_held_candidate(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        rules: &RepoRules,
    ) -> Result<bool, Error> {
        let checks = match self.gate_checks(course, mr, policy.commit, &rules.required_checks) {
            Ok((checks, _)) => Some(checks),
            Err(Error::Forge(_)) => None,
            Err(error) => return Err(error),
        };
        let hold = checks
            .as_deref()
            .and_then(|runs| forge_check_hold(&rules.required_checks, runs));
        if let Some(decision @ MergeDecision::ReturnToDevelopment { .. }) = hold {
            self.hold_failed_checks(course, step, mr, policy, decision)?;
            return Ok(true);
        }
        let project = course.project;
        let compare = project
            .forge
            .compare_for_merge(&project.repo, policy.commit, &mr.head_sha)
            .ok();
        let paths = compare.as_ref().and_then(|files| files.paths.as_deref());
        if rules.require_up_to_date && compare.as_ref().is_some_and(|files| !files.up_to_date) {
            let rebase = MergeDecision::ReturnToDevelopment {
                reasons: vec![STALE_BRANCH_REASON.to_owned()],
            };
            self.hold_checked_candidate(course, step, mr, policy, rebase, paths)?;
            return Ok(true);
        }
        if let Some(decision @ MergeDecision::WaitForChecks { .. }) = hold {
            self.hold_checked_candidate(course, step, mr, policy, decision, paths)?;
            return Ok(true);
        }
        if checks.is_some() && !self.candidate_requests_allow(course, &mr.head_sha, None)? {
            return Ok(true);
        }
        if let Some(paths) = paths {
            self.guarded_paths_approved(course, mr, policy, paths)?;
        }
        Ok(false)
    }

    fn hold_failed_checks(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        decision: MergeDecision,
    ) -> Result<(), Error> {
        self.apply_gate_hold(course, step, &mr.head_sha, policy, decision)?;
        if self.still_at_merge(course, step)? {
            self.observe_guarded_candidate(course, mr, policy)?;
        }
        Ok(())
    }

    fn observe_guarded_candidate(
        &self,
        course: &CourseOnForge<'_>,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
    ) -> Result<(), Error> {
        let project = course.project;
        if let Ok(files) =
            project
                .forge
                .compare_for_merge(&project.repo, policy.commit, &mr.head_sha)
            && let Some(paths) = files.paths
        {
            self.guarded_paths_approved(course, mr, policy, &paths)?;
        }
        Ok(())
    }

    fn hold_checked_candidate(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        decision: MergeDecision,
        paths: Option<&[String]>,
    ) -> Result<(), Error> {
        let returning = matches!(decision, MergeDecision::ReturnToDevelopment { .. });
        self.apply_gate_hold(course, step, &mr.head_sha, policy, decision)?;
        if let Some(paths) = paths
            && (!returning || self.still_at_merge(course, step)?)
        {
            self.guarded_paths_approved(course, mr, policy, paths)?;
        }
        Ok(())
    }

    fn still_at_merge(&self, course: &CourseOnForge<'_>, step: &StepName) -> Result<bool, Error> {
        Ok(self
            .store
            .course(course.id)?
            .is_some_and(|row| matches!(row.state, State::At(ref active) if active == step)))
    }

    fn gate_without_checks(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        rules: &MergePolicy<'_>,
        error: Error,
    ) -> Result<(), Error> {
        let project = course.project;
        let mut guarded = Ok(true);
        if let Ok(files) =
            project
                .forge
                .compare_for_merge(&project.repo, policy.commit, &mr.head_sha)
        {
            if let Some(rebase) = rules.rebase_hold(files.up_to_date) {
                return self.hold_checked_candidate(
                    course,
                    step,
                    mr,
                    policy,
                    rebase,
                    files.paths.as_deref(),
                );
            }
            if let Some(paths) = files.paths {
                guarded = self.guarded_paths_approved(course, mr, policy, &paths);
            }
        }
        match error {
            Error::Forge(ForgeError::Conflict(why)) => {
                self.report_merge_conflict(course, mr, &why)?;
            }
            other => return Err(other),
        }
        guarded.map(drop)
    }

    fn candidate_may_dispatch(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        base: &Revision,
        guarded: bool,
    ) -> Result<bool, Error> {
        let head = &mr.head_sha;
        let policy = DefaultFiles {
            project: course.project,
            commit: &base.sha,
        };
        if !self.finding_allows_merge(course, step, head, &policy)? {
            return Ok(false);
        }
        if !guarded {
            self.wait_at(
                course,
                &format!("waiting for Guarded-path approval on {head}"),
            )?;
            return Ok(false);
        }
        self.conflict_allows_retry(course, head)
    }

    fn candidate_revisions(
        &self,
        course: &CourseOnForge<'_>,
        mr: &MergeRequest,
    ) -> Result<Option<(Revision, Revision)>, Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        let Some(head) = forge
            .branch_revision(repo, &mr.head_branch)?
            .filter(|head| head.sha == mr.head_sha)
        else {
            self.wait_at(
                course,
                "waiting for a consistent Forge observation of the merge request head",
            )?;
            return Ok(None);
        };
        let base = forge
            .branch_revision(repo, &mr.base_branch)?
            .ok_or_else(|| Error::Wait("the default branch could not be read".to_owned()))?;
        Ok(Some((head, base)))
    }

    fn finding_allows_merge(
        &self,
        course: &mut CourseOnForge<'_>,
        merge: &StepName,
        head: &str,
        policy: &DefaultFiles<'_>,
    ) -> Result<bool, Error> {
        let findings = self.store.open_findings(course.id, None)?;
        let mut blocking = findings.iter().filter(|finding| finding.blocking);
        let (finding, recovery) = blocking.next().map_or((None, None), |first| {
            let definition = &course.row.definition;
            let routes = crate::pipelines::merge_recovery(definition, merge);
            std::iter::once(first)
                .chain(blocking)
                .find_map(|finding| {
                    let step = StepName(finding.step.clone());
                    let &outcome = routes.get(&step)?;
                    (definition.worker_role_of(&step) == Some(finding.role.as_str()))
                        .then_some((Some(finding), Some(outcome)))
                })
                .unwrap_or((Some(first), None))
        });
        let recoverable = recovery.and(finding).map(|finding| finding.id);
        let permission = self.finding_return_permission(course, head, recoverable)?;
        if matches!(permission, FindingReturnPermission::Held) {
            return Ok(false);
        }
        let Some(finding) = finding else {
            self.retire_resolved_handoff(course, BLOCKING_FINDING_OWNER)?;
            return Ok(true);
        };
        let reason = format!(
            "Blocking Finding #{} needs an answer from the {} Role at Step {:?}",
            finding.id, finding.role, finding.step
        );
        let Some(outcome) = recovery else {
            self.handoff(
                course,
                BLOCKING_FINDING_OWNER,
                &format!("{reason}. Neither configured merge return can revisit that owner."),
            )?;
            return Ok(false);
        };
        self.retire_resolved_handoff(course, BLOCKING_FINDING_OWNER)?;
        let role = course.row.definition.role_of(merge).unwrap_or("merger");
        let mut next = course.progress.clone();
        let repeated = next
            .returns
            .iter()
            .any(|done| done.finding == Some(finding.id));
        if matches!(permission, FindingReturnPermission::Automatic)
            && (repeated || next.returns.len() >= return_limit(policy, &course.project.id, role)?)
        {
            self.send_merge_request(
                course,
                head,
                &MergeDecisionPurpose::FindingReturn(finding.id),
                &format!(
                    "{reason}. Answer `retry` to {} from {head}; run the owning Step if it is optional.",
                    outcome.as_str(),
                ),
            )?;
        } else {
            next.returns.push(MergeReturn {
                head: head.to_owned(),
                reasons: vec![reason.clone()],
                finding: Some(finding.id),
            });
            self.advance_return(course, outcome, &reason, next)?;
        }
        Ok(false)
    }

    fn finding_return_permission(
        &self,
        course: &mut CourseOnForge<'_>,
        head: &str,
        recoverable: Option<u64>,
    ) -> Result<FindingReturnPermission, Error> {
        let Some(request) =
            course.progress.decision.as_ref().filter(|request| {
                matches!(request.purpose, MergeDecisionPurpose::FindingReturn(_))
            })
        else {
            return Ok(FindingReturnPermission::Automatic);
        };
        if recoverable.is_some_and(|id| request.purpose == MergeDecisionPurpose::FindingReturn(id))
            && request.head == head
        {
            if self.decision_allows(course, head)? {
                return Ok(FindingReturnPermission::Authorized);
            }
        } else if self.clear_decision(course)? {
            return Ok(FindingReturnPermission::Automatic);
        }
        Ok(FindingReturnPermission::Held)
    }

    fn gate_policy<'a>(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        rules: &'a RepoRules,
    ) -> Result<Option<MergePolicy<'a>>, Error> {
        let Some(config) = self.gate_config(course, step, mr, policy, rules)? else {
            return Ok(None);
        };
        let reason = match MergePolicy::validate(&config, rules) {
            Ok(validated) => return Ok(Some(validated)),
            Err(MergeDecision::Handoff { message }) => {
                self.ensure_settings_handoff(course)?;
                message
            }
            Err(MergeDecision::RulesMismatch { reason }) => {
                self.flag_rule_mismatch(course, &reason)?;
                reason
            }
            Err(_) => return Err(Error::Wait("unexpected merge policy decision".to_owned())),
        };
        // Configuration holds still permit observing independent checks and Guarded paths.
        if !self.observe_held_candidate(course, step, mr, policy, rules)? {
            self.wait_at(course, &reason)?;
        }
        Ok(None)
    }

    fn gate_config(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        rules: &RepoRules,
    ) -> Result<Option<MergeConfig>, Error> {
        let Some((table, ci_mode)) = self.gate_settings(course, mr, policy)? else {
            return Ok(None);
        };
        let config = match merge_config(&table, ci_mode) {
            Ok(config) => config,
            Err(error) if ci_mode == CiMode::Forge => {
                self.ensure_settings_handoff(course)?;
                if !self.observe_held_candidate(course, step, mr, policy, rules)? {
                    self.wait_at(course, &error.to_string())?;
                }
                return Ok(None);
            }
            Err(error) => {
                self.observe_guarded_candidate(course, mr, policy)?;
                return Err(error);
            }
        };
        if config.ci_mode == CiMode::Main {
            let why = if config.repair_mode.is_some() {
                "CI mode `main` cannot merge until Factory support for its Repair mode is available."
            } else {
                "Select a Repair mode for CI mode `main` in `.jidoka/merge.toml`."
            };
            self.wait_for_settings(course, why)?;
            self.observe_guarded_candidate(course, mr, policy)?;
            return Ok(None);
        }
        Ok(Some(config))
    }

    fn gate_settings(
        &self,
        course: &CourseOnForge<'_>,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
    ) -> Result<Option<(toml::Table, CiMode)>, Error> {
        match read_merge_config(policy, &course.project.id) {
            Ok(Some(settings)) => Ok(Some(settings)),
            Ok(None) => {
                self.wait_for_settings(
                    course,
                    "Select a CI mode and merge method in `.jidoka/merge.toml` on the default branch.",
                )?;
                self.observe_guarded_candidate(course, mr, policy)?;
                Ok(None)
            }
            Err(error) => {
                self.observe_guarded_candidate(course, mr, policy)?;
                Err(error)
            }
        }
    }

    fn wait_for_settings(&self, course: &CourseOnForge<'_>, why: &str) -> Result<(), Error> {
        self.ensure_settings_handoff(course)?;
        self.wait_at(course, why)
    }

    fn ensure_settings_handoff(&self, course: &CourseOnForge<'_>) -> Result<(), Error> {
        self.store.ensure_merge_handoff(
            course.id,
            MERGE_SETTINGS,
            &format!("{}: Review `.jidoka/merge.toml` on the default branch. Select CI mode `forge` and a merge method allowed by the Forge. See Merge Waits for the current reason.", course.id),
            now_ms(),
        )?;
        Ok(())
    }

    fn flag_rule_mismatch(&self, course: &CourseOnForge<'_>, reason: &str) -> Result<(), Error> {
        let project = course.project;
        crate::faults::forge_rules_mismatch(
            &*self.store,
            project.forge_name(),
            &project.id,
            reason,
            now_ms(),
        )?;
        Ok(())
    }

    fn retire_resolved_handoff(
        &self,
        course: &mut CourseOnForge<'_>,
        subject: &str,
    ) -> Result<(), Error> {
        if self.store.has_merge_handoff(course.id, subject)? {
            if !self.store.save_merge(
                course.id,
                &course.progress,
                MergeEffect {
                    retire_handoffs: &[subject],
                    ..MergeEffect::default()
                },
                now_ms(),
            )? {
                return Err(Error::Wait(
                    "another poll updated the merge decision".to_owned(),
                ));
            }
            course.progress = self.store.merge_progress(course.id)?;
        }
        Ok(())
    }

    fn retire_candidate_handoffs(
        &self,
        course: &CourseOnForge<'_>,
        number: u64,
        head: Option<&str>,
    ) -> Result<(), Error> {
        let project = &course.project.id;
        let at = now_ms();
        self.store.retire_guarded_heads(project, number, head, at)?;
        self.store
            .retire_check_handoffs(project, number, head, None, at)?;
        Ok(())
    }

    fn retire_closed_request(
        &self,
        course: &mut CourseOnForge<'_>,
        number: u64,
    ) -> Result<(), Error> {
        self.retire_candidate_handoffs(course, number, None)?;
        if course.progress.decision.is_none()
            && course.progress.conflict.is_none()
            && course.progress.check_wait.is_none()
        {
            return Ok(());
        }
        let mut next = course.progress.clone();
        next.decision = None;
        next.conflict = None;
        next.check_wait = None;
        if !self
            .store
            .save_merge(course.id, &next, MergeEffect::default(), now_ms())?
        {
            return Err(Error::Wait(
                "another poll updated the merge decision".to_owned(),
            ));
        }
        course.progress = self.store.merge_progress(course.id)?;
        Ok(())
    }

    fn gate_checks(
        &self,
        course: &mut CourseOnForge<'_>,
        mr: &MergeRequest,
        base: &str,
        required: &[String],
    ) -> Result<(Vec<CheckRun>, bool), Error> {
        let project = course.project;
        let observed = project.forge.observe_merge_request_checks(
            &project.repo,
            mr.number,
            &mr.head_sha,
            base,
        );
        if let Ok(ref checks) = observed.runs {
            self.publish_check_handoffs(course, mr, required, checks)?;
        }
        if let Some(why) = &observed.conflict {
            self.ask_for_conflict_retry(course, &mr.head_sha, why)?;
            course.progress = self.store.merge_progress(course.id)?;
        }
        Ok((observed.runs?, observed.conflict.is_some()))
    }

    fn publish_check_handoffs(
        &self,
        course: &CourseOnForge<'_>,
        mr: &MergeRequest,
        required: &[String],
        checks: &[CheckRun],
    ) -> Result<(), Error> {
        let project = course.project;
        let newest = newest_runs(checks);
        let awaiting: Vec<_> = required
            .iter()
            .filter(|name| {
                newest.get(name.as_str()).is_some_and(|run| {
                    matches!(
                        run.conclusion,
                        CheckConclusion::ActionRequired
                            | CheckConclusion::ActionRequiredWithFailure
                    )
                })
            })
            .cloned()
            .collect();
        let at = now_ms();
        self.store.retire_check_handoffs(
            &project.id,
            mr.number,
            Some(&mr.head_sha),
            Some(&awaiting),
            at,
        )?;
        for check in &awaiting {
            let number = mr.number;
            let head = &mr.head_sha;
            self.store.ensure_check_handoff(
                &project.id,
                number,
                head,
                check,
                &format!(
                    "Merge request #{number}: check {check} on {head} awaits approval on the Forge."
                ),
                at,
            )?;
        }
        Ok(())
    }

    fn guarded_paths_approved(
        &self,
        course: &CourseOnForge<'_>,
        mr: &MergeRequest,
        policy: &DefaultFiles<'_>,
        files: &[String],
    ) -> Result<bool, Error> {
        let project = course.project;
        let guarded = crate::merge::read_extra_guarded_paths(policy, &project.id)?;
        let paths = jidoka_domain::guarded::matched_guarded_paths(files, &guarded);
        let at = now_ms();
        if paths.is_empty() {
            self.store
                .clear_guarded_handoff(&project.id, mr.number, &mr.head_sha, at)?;
            return Ok(true);
        }
        let handoff = self.store.ensure_guarded_handoff(
            &project.id,
            course.id,
            mr.number,
            &mr.head_sha,
            &paths,
            &format!(
                "Approve Guarded paths on merge request #{} at {}:\n{paths:#?}",
                mr.number, mr.head_sha
            ),
            at,
        )?;
        Ok(handoff.approved)
    }

    fn candidate_requests_allow(
        &self,
        course: &mut CourseOnForge<'_>,
        head: &str,
        decision: Option<&MergeDecision>,
    ) -> Result<bool, Error> {
        Ok(self.check_request_allows(course, head, decision)?
            && self.return_request_allows(course, head, decision)?)
    }

    fn apply_gate_hold(
        &self,
        course: &mut CourseOnForge<'_>,
        step: &StepName,
        head: &str,
        policy: &DefaultFiles<'_>,
        decision: MergeDecision,
    ) -> Result<(), Error> {
        if !self.candidate_requests_allow(course, head, Some(&decision))? {
            return Ok(());
        }
        match decision {
            MergeDecision::ReturnToDevelopment { reasons } => self.return_course(
                course,
                MergeOutcome::ReturnToDevelopment,
                &reasons.join(", "),
                Some((head, reasons.as_slice(), policy)),
            ),
            MergeDecision::WaitForChecks { pending } => {
                self.wait_for_checks(course, step, head, policy, &pending)
            }
            MergeDecision::WaitForInputs { count } => {
                self.wait_at(course, &format!("waiting for {count} open Input threads"))
            }
            MergeDecision::AwaitingApproval { checks } => self.wait_at(
                course,
                &format!(
                    "checks on {head} await approval on the Forge: {}",
                    checks.join(", ")
                ),
            ),
            _ => Err(Error::Wait("unexpected merge candidate hold".to_owned())),
        }
    }

    fn accepted_for_merge(
        &self,
        course: &CourseOnForge<'_>,
        merge: &StepName,
        head: &Revision,
        evidence: &crate::pipelines::MergeEvidence<'_>,
    ) -> Result<Option<(MergeOutcome, String)>, Error> {
        let row = &course.row;
        let review = row
            .definition
            .merge_source(merge, MergeOutcome::ReturnToReview);
        let dev = row
            .definition
            .merge_source(merge, MergeOutcome::ReturnToDevelopment);
        let return_to = |outcome, why: &str| Ok(Some((outcome, why.to_owned())));
        let Some(dev_pos) = row.visits.iter().rposition(|(step, _)| Some(step) == dev) else {
            return return_to(
                MergeOutcome::ReturnToDevelopment,
                "no development visit was recorded",
            );
        };
        let review_needed = || {
            return_to(
                MergeOutcome::ReturnToReview,
                "no accepted review of the published head was recorded",
            )
        };
        let Some((review_pos, (_, outcome))) = row
            .visits
            .iter()
            .enumerate()
            .rfind(|(_, (step, _))| Some(step) == review)
        else {
            return review_needed();
        };
        if review_pos <= dev_pos || !row.definition.approves_merge(merge, outcome) {
            return review_needed();
        }
        let Some(accepted) = self.store.accepted_head(course.id, review_pos + 1)? else {
            return review_needed();
        };
        if accepted.tree != head.tree {
            return return_to(
                MergeOutcome::ReturnToDevelopment,
                "the published tree differs from the reviewed tree",
            );
        }
        if accepted.sha != head.sha {
            return review_needed();
        }
        self.accepted_evidence(course, dev, head, evidence)
    }

    fn accepted_evidence(
        &self,
        course: &CourseOnForge<'_>,
        dev: Option<&StepName>,
        head: &Revision,
        evidence: &crate::pipelines::MergeEvidence<'_>,
    ) -> Result<Option<(MergeOutcome, String)>, Error> {
        let row = &course.row;
        let mut seen = BTreeSet::new();
        for (index, (step, outcome)) in row.visits.iter().enumerate().rev() {
            if !seen.insert(step)
                || row.definition.is_factory_merge(step)
                || (Some(step) != dev && outcome.was_skipped())
            {
                continue;
            }
            let (want, recovery) = match evidence.get(step) {
                Some((requirement, recovery)) => (Some(requirement), *recovery),
                None if Some(step) == dev => (None, MergeOutcome::ReturnToDevelopment),
                None => continue,
            };
            let action = |why: &str| {
                Ok(Some((
                    recovery,
                    format!("Step {:?} needs a new visit: {why}", step.0),
                )))
            };
            let Some(head_at_done) = self.store.accepted_head(course.id, index + 1)? else {
                return action("no accepted head was recorded");
            };
            if head_at_done.tree != head.tree {
                return action("the accepted tree differs from the candidate");
            }
            if let Some(req) = want {
                let context = ExpectedContext {
                    project: course.project.id.clone(),
                    issue: course.id.to_owned(),
                    head_tree: head.tree.clone(),
                };
                if let Err(error) = crate::wrq::verify(
                    &*self.store,
                    &*self.wrq,
                    req,
                    &context,
                    &head_at_done.evidence,
                    now_ms(),
                ) {
                    return match error {
                        crate::wrq::EvidenceError::Store(why) => Err(Error::Store(why)),
                        crate::wrq::EvidenceError::Unavailable(why) => Err(Error::Wait(why)),
                        crate::wrq::EvidenceError::Refused(why) => action(&why),
                    };
                }
            }
        }
        Ok(None)
    }

    fn return_request_allows(
        &self,
        course: &mut CourseOnForge<'_>,
        head: &str,
        decision: Option<&MergeDecision>,
    ) -> Result<bool, Error> {
        let Some(MergeDecisionPurpose::Return(requested)) = course
            .progress
            .decision
            .as_ref()
            .map(|request| &request.purpose)
        else {
            return Ok(true);
        };
        if matches!(decision, Some(MergeDecision::ReturnToDevelopment { reasons }) if reasons == requested)
        {
            return self.decision_allows(course, head);
        }
        self.clear_decision(course)
    }

    fn check_request_allows(
        &self,
        course: &mut CourseOnForge<'_>,
        head: &str,
        decision: Option<&MergeDecision>,
    ) -> Result<bool, Error> {
        let timed_out = course
            .progress
            .decision
            .as_ref()
            .is_some_and(|request| request.purpose == MergeDecisionPurpose::ChecksTimeout);
        if matches!(decision, Some(MergeDecision::WaitForChecks { .. })) {
            return if timed_out {
                self.decision_allows(course, head)
            } else {
                Ok(true)
            };
        }
        if !timed_out && course.progress.check_wait.is_none() {
            return Ok(true);
        }
        let mut next = course.progress.clone();
        next.check_wait = None;
        if timed_out {
            next.decision = None;
        }
        if !self
            .store
            .save_merge(course.id, &next, MergeEffect::default(), now_ms())?
        {
            return Ok(false);
        }
        course.progress = self.store.merge_progress(course.id)?;
        Ok(true)
    }

    fn wait_for_checks(
        &self,
        course: &CourseOnForge<'_>,
        step: &StepName,
        head: &str,
        policy: &DefaultFiles<'_>,
        checks: &[String],
    ) -> Result<(), Error> {
        let why = format!(
            "waiting for required Forge checks on {head}: {}",
            checks.join(", ")
        );
        let role = course.row.definition.role_of(step).unwrap_or("merger");
        let limit = crate::layers::resolve(&*self.store, policy, course.id, role)?.wait;
        let now = now_ms();
        let same_head = course
            .progress
            .check_wait
            .as_ref()
            .filter(|wait| wait.head == head);
        if same_head.is_some_and(|wait| now.saturating_sub(wait.since) >= limit) {
            if course
                .progress
                .decision
                .as_ref()
                .is_some_and(|decision| decision.purpose == MergeDecisionPurpose::ChecksTimeout)
            {
                let mut next = course.progress.clone();
                next.decision = None;
                next.wait = Some(why);
                next.check_wait = Some(MergeCheckWait {
                    head: head.to_owned(),
                    since: now,
                });
                self.store
                    .save_merge(course.id, &next, MergeEffect::default(), now)?;
                return Ok(());
            }
            let expired = format!(
                "Required Forge checks timed out on {head}: {}. Answer `retry` to recheck.",
                checks.join(", ")
            );
            return self.send_merge_request(
                course,
                head,
                &MergeDecisionPurpose::ChecksTimeout,
                &expired,
            );
        }
        if same_head.is_none() || course.progress.wait.as_deref() != Some(&why) {
            let mut next = course.progress.clone();
            next.wait = Some(why);
            next.check_wait = Some(same_head.cloned().unwrap_or_else(|| MergeCheckWait {
                head: head.to_owned(),
                since: now,
            }));
            self.store
                .save_merge(course.id, &next, MergeEffect::default(), now)?;
        }
        Ok(())
    }

    fn conflict_allows_retry(&self, course: &CourseOnForge<'_>, head: &str) -> Result<bool, Error> {
        let Some(request) = course
            .progress
            .conflict
            .as_ref()
            .filter(|request| request.head == head)
        else {
            return Ok(true);
        };
        self.retry_answer(course, request.message)
    }

    fn decision_allows(&self, course: &mut CourseOnForge<'_>, head: &str) -> Result<bool, Error> {
        let Some(decision) = &course.progress.decision else {
            return Ok(true);
        };
        if decision.head != head {
            return self.clear_decision(course);
        }
        self.retry_answer(course, decision.message)
    }

    fn retry_answer(
        &self,
        course: &CourseOnForge<'_>,
        id: jidoka_factory_store::MessageId,
    ) -> Result<bool, Error> {
        match self.store.message(id)?.map(|message| message.state) {
            Some(jidoka_factory_store::State::Closed(Some((_, reply))))
                if reply.trim() == "retry" =>
            {
                Ok(true)
            }
            Some(jidoka_factory_store::State::Closed(_)) => {
                self.wait_at(
                    course,
                    "The Coordinator did not authorize a retry; reconcile this merge manually.",
                )?;
                Ok(false)
            }
            Some(jidoka_factory_store::State::Open) | None => Ok(false),
        }
    }

    fn clear_stale_requests(
        &self,
        course: &mut CourseOnForge<'_>,
        head: &str,
    ) -> Result<bool, Error> {
        let decision_stale = course
            .progress
            .decision
            .as_ref()
            .is_some_and(|request| request.head != head);
        let conflict_stale = course
            .progress
            .conflict
            .as_ref()
            .is_some_and(|request| request.head != head);
        if !decision_stale && !conflict_stale {
            return Ok(true);
        }
        let mut next = course.progress.clone();
        if decision_stale {
            next.decision = None;
        }
        if conflict_stale {
            next.conflict = None;
        }
        if !self
            .store
            .save_merge(course.id, &next, MergeEffect::default(), now_ms())?
        {
            return Ok(false);
        }
        course.progress = self.store.merge_progress(course.id)?;
        Ok(true)
    }

    fn clear_decision(&self, course: &mut CourseOnForge<'_>) -> Result<bool, Error> {
        let mut next = course.progress.clone();
        next.decision = None;
        if !self
            .store
            .save_merge(course.id, &next, MergeEffect::default(), now_ms())?
        {
            return Ok(false);
        }
        course.progress = self.store.merge_progress(course.id)?;
        Ok(true)
    }

    fn send_merge_request(
        &self,
        course: &CourseOnForge<'_>,
        head: &str,
        purpose: &MergeDecisionPurpose,
        why: &str,
    ) -> Result<(), Error> {
        let at = now_ms();
        let project = &course.project.id;
        let mut next = course.progress.clone();
        next.wait = Some(why.to_owned());
        let body = format!("{}: {why}", course.id);
        if self.store.save_merge(
            course.id,
            &next,
            MergeEffect {
                request: Some(&NewMergeRequest {
                    body: &body,
                    head,
                    purpose,
                }),
                ..MergeEffect::default()
            },
            at,
        )? {
            crate::coordinator::ensure(&*self.store, project, at)?;
            crate::coordinator::wake(&*self.store, project, at)?;
        }
        Ok(())
    }

    fn dispatch(
        &self,
        course: &mut CourseOnForge<'_>,
        mr: &MergeRequest,
        base: &Revision,
        method: MergeMethod,
    ) -> Result<(), Error> {
        let project = course.project;
        let dispatch = Dispatch {
            expected_head_sha: mr.head_sha.clone(),
            base_branch: mr.base_branch.clone(),
            base: base.sha.clone(),
            method: method.as_str().to_owned(),
            visit: course.row.visits.len(),
        };
        let now = now_ms();
        let fresh;
        let (id, decided_at, record) = if let Some(id) = course.progress.intent.clone() {
            let intent = self
                .store
                .intent_by_id(&id)?
                .ok_or_else(|| Error::Wait(format!("cannot find merge Intent {id}")))?;
            if Dispatch::read(&intent)? != dispatch {
                return self.retire(course, &id);
            }
            (id, intent.decided_at, None)
        } else {
            let id = format!(
                "land:{}:{}:{}:{}",
                course.id, mr.number, mr.head_sha, course.progress.version
            );
            fresh = ForgeIntent {
                visible_id: visible_id(&id),
                id: id.clone(),
                project: project.id.clone(),
                kind: IntentKind::Merge,
                target: mr.number.to_string(),
                body: serde_json::to_string(&dispatch)
                    .map_err(|why| Error::Wait(why.to_string()))?,
                decided_at: now,
                completed_at: None,
            };
            (id, now, Some(&fresh))
        };
        let mut next = course.progress.clone();
        next.intent = Some(id.clone());
        next.receipt = false;
        next.wait = None;
        next.decision = None;
        next.check_wait = None;
        if !self.store.save_merge(
            course.id,
            &next,
            MergeEffect {
                record,
                ..MergeEffect::default()
            },
            now_ms(),
        )? {
            return Ok(());
        }
        course.progress = self.store.merge_progress(course.id)?;
        self.recheck_dispatch(course, mr, base, method, decided_at)
    }

    fn recheck_dispatch(
        &self,
        course: &mut CourseOnForge<'_>,
        mr: &MergeRequest,
        base: &Revision,
        method: MergeMethod,
        decided_at: i64,
    ) -> Result<(), Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        if forge.default_branch(repo)? != mr.base_branch
            || forge
                .branch_revision(repo, &mr.base_branch)?
                .is_none_or(|observed| observed.sha != base.sha)
        {
            return self.wait_at(
                course,
                "the default branch moved before the merge; rechecking its changes",
            );
        }
        let current = forge.merge_request(repo, mr.number)?;
        if current.draft
            || current.base_branch != mr.base_branch
            || current.head_branch != mr.head_branch
        {
            return self.wait_at(
                course,
                "the merge request changed before the merge; rechecking it",
            );
        }
        if current.state != MergeRequestState::Open || current.head_sha != mr.head_sha {
            self.reconcile(course, &current)?;
            return Ok(());
        }
        if !forge.issue(repo, course.number)?.open {
            return self.hold_closed_issue(course);
        }
        self.send_native_merge(course, mr, method, decided_at)
    }

    fn send_native_merge(
        &self,
        course: &mut CourseOnForge<'_>,
        mr: &MergeRequest,
        method: MergeMethod,
        decided_at: i64,
    ) -> Result<(), Error> {
        let project = course.project;
        let mut held = None;
        let result =
            project
                .forge
                .merge_if(
                    &project.repo,
                    mr.number,
                    &mr.head_sha,
                    method,
                    &mut || match self.inputs_allow_send(course, mr.number) {
                        Ok(true) => Ok(()),
                        refusal => {
                            held = Some(refusal.map(drop));
                            Err(ForgeError::Pending(
                                "the Input gate is not clear".to_owned(),
                            ))
                        }
                    },
                );
        if let Some(held) = held {
            return held;
        }
        match result {
            Ok(()) => self.confirm_receipt(course, mr.number),
            Err(ForgeError::Pending(why)) => {
                if now_ms().saturating_sub(decided_at) < MERGEABILITY_WAIT_MS {
                    return self.wait_at(course, &why);
                }
                self.send_merge_request(course, &mr.head_sha, &MergeDecisionPurpose::Conflict, &format!("The Forge still cannot merge {}: {why}. Check for conflicts, then answer `retry` to recheck.", mr.head_sha))
            }
            Err(ForgeError::Conflict(why)) => self.report_merge_conflict(course, mr, &why),
            Err(error) => Err(error.into()),
        }
    }

    fn inputs_allow_send(&self, course: &CourseOnForge<'_>, number: u64) -> Result<bool, Error> {
        let count = self.observe_inputs(course, Some(number), None)?;
        if count != 0 {
            self.wait_at(course, &format!("waiting for {count} open Input threads"))?;
            return Ok(false);
        }
        course.claim.check()?;
        Ok(true)
    }

    fn report_merge_conflict(
        &self,
        course: &mut CourseOnForge<'_>,
        mr: &MergeRequest,
        why: &str,
    ) -> Result<(), Error> {
        let project = course.project;
        let current = project.forge.merge_request(&project.repo, mr.number)?;
        if current.state != MergeRequestState::Open || current.head_sha != mr.head_sha {
            return self.reconcile(course, &current).map(|_| ());
        }
        if current.base_branch != mr.base_branch || current.head_branch != mr.head_branch {
            return self.wait_at(
                course,
                "the merge request changed while checking for conflicts",
            );
        }
        self.ask_for_conflict_retry(course, &mr.head_sha, why)
    }

    fn ask_for_conflict_retry(
        &self,
        course: &CourseOnForge<'_>,
        head: &str,
        why: &str,
    ) -> Result<(), Error> {
        if !self.conflict_allows_retry(course, head)? {
            return Ok(());
        }
        self.send_merge_request(
            course,
            head,
            &MergeDecisionPurpose::Conflict,
            &format!("The Forge reports a conflict on {head}: {why}. Resolve it, then answer `retry` to recheck."),
        )
    }

    fn confirm_receipt(&self, course: &mut CourseOnForge<'_>, number: u64) -> Result<(), Error> {
        let mut next = course.progress.clone();
        next.receipt = true;
        if !self
            .store
            .save_merge(course.id, &next, MergeEffect::default(), now_ms())?
        {
            return Ok(());
        }
        course.progress = self.store.merge_progress(course.id)?;
        let current = course
            .project
            .forge
            .merge_request(&course.project.repo, number)?;
        self.reconcile(course, &current).map(|_| ())
    }

    fn merged(&self, course: &mut CourseOnForge<'_>, id: &str) -> Result<(), Error> {
        let change = mechanical_merge_advance(course.id, &course.row, MergeOutcome::Merged)
            .map_err(Error::Wait)?;
        let mut next = course.progress.clone();
        next.wait = None;
        next.decision = None;
        next.conflict = None;
        if self.store.save_merge(
            course.id,
            &next,
            MergeEffect {
                complete: Some(id),
                advance: Some(&change),
                retire_handoffs: &[
                    UNCONFIRMED_SOURCE_HEAD,
                    MERGE_SETTINGS,
                    MECHANICAL_EVIDENCE,
                    BLOCKING_FINDING_OWNER,
                    "closed-issue",
                    "closed-merge-request",
                    "different-merge-destination",
                    "wrong-default-branch",
                    "wrong-source-branch",
                ],
                ..MergeEffect::default()
            },
            now_ms(),
        )? {
            course.progress = self.store.merge_progress(course.id)?;
            course.row = change.course;
        }
        Ok(())
    }

    fn return_course(
        &self,
        course: &mut CourseOnForge<'_>,
        outcome: MergeOutcome,
        reason: &str,
        checked: Option<(&str, &[String], &DefaultFiles<'_>)>,
    ) -> Result<(), Error> {
        let State::At(step) = &course.row.state else {
            return Ok(());
        };
        let role = course.row.definition.role_of(step).unwrap_or("merger");
        let mut next = course.progress.clone();
        if let Some((head, reasons, policy)) = checked {
            let repeated = reasons.iter().all(|reason| {
                next.returns.iter().any(|done| {
                    done.finding.is_none() && done.head == head && done.reasons.contains(reason)
                })
            });
            let purpose = MergeDecisionPurpose::Return(reasons.to_vec());
            // gate accepted an explicit retry only for the current candidate.
            let answered = next
                .decision
                .as_ref()
                .is_some_and(|decision| decision.head == head && decision.purpose == purpose);
            if !answered
                && (repeated
                    || next.returns.len() >= return_limit(policy, &course.project.id, role)?)
            {
                let history: Vec<_> = next
                    .returns
                    .iter()
                    .map(|done| format!("{}: {}", done.head, done.reasons.join(", ")))
                    .collect();
                let why = format!(
                    "The merge cannot return automatically: {reason}. Earlier returns: {}. Answer `retry` to return this head to development after reviewing the failure.",
                    history.join("; ")
                );
                return self.send_merge_request(course, head, &purpose, &why);
            }
            next.returns.push(MergeReturn {
                head: head.to_owned(),
                reasons: reasons.to_vec(),
                finding: None,
            });
        }
        self.advance_return(course, outcome, reason, next)
    }

    fn advance_return(
        &self,
        course: &mut CourseOnForge<'_>,
        outcome: MergeOutcome,
        reason: &str,
        mut next: MergeProgress,
    ) -> Result<(), Error> {
        let mut change =
            mechanical_merge_advance(course.id, &course.row, outcome).map_err(Error::Wait)?;
        if let Some(decision) = &mut change.decision {
            decision.body.push_str("\n\nMerge returned: ");
            decision.body.push_str(reason);
        }
        let binding = if let Some((role, worker)) = &change.next {
            let key = Key {
                issue: course.id.to_owned(),
                role: role.clone(),
            };
            match self.return_host(&key)? {
                crate::hosts::Selection::Place(target) => Some(MergeWorkerBinding {
                    worker: worker.clone(),
                    outpost: target.outpost,
                    host: target.host,
                    kind: target.kind,
                    fast_after: target.fast_after,
                }),
                crate::hosts::Selection::Wait(
                    jidoka_domain::strategy::WaitReason::QuotaExhausted { earliest_reset_ms },
                ) => {
                    return self
                        .wait_at(course, &crate::hosts::quota_wait(role, earliest_reset_ms));
                }
                crate::hosts::Selection::Wait(_) => {
                    return self.wait_at(
                        course,
                        &format!(
                            "no authorized Outpost can take the {role} Role for this merge return"
                        ),
                    );
                }
            }
        } else {
            None
        };
        next.wait = None;
        next.decision = None;
        next.check_wait = None;
        let retire = next.intent.take();
        next.receipt = false;
        let now = now_ms();
        let note = format!("{}: {reason}", outcome.as_str());
        if self.store.save_merge(
            course.id,
            &next,
            MergeEffect {
                retire: retire.as_deref(),
                advance: Some(&change),
                binding: binding.as_ref(),
                worker_note: binding.as_ref().map(|_| note.as_str()),
                ..MergeEffect::default()
            },
            now,
        )? && change.decision.is_some()
        {
            crate::coordinator::ensure(&*self.store, &course.project.id, now)?;
            crate::coordinator::wake(&*self.store, &course.project.id, now)?;
        }
        Ok(())
    }

    fn return_host(&self, key: &Key) -> Result<crate::hosts::Selection, Error> {
        let now = now_ms();
        let directory = self.store.directory(&[])?;
        let outposts = crate::hosts::routed(
            &*self.store,
            &directory,
            &self.outposts.ids(),
            &key.issue,
            now,
        )?;
        if outposts.is_empty() {
            return Ok(crate::hosts::Selection::Wait(
                jidoka_domain::strategy::WaitReason::NoCapability,
            ));
        }
        let role = crate::layers::resolve(&*self.store, &*self.projects, &key.issue, &key.role)?;
        Ok(crate::hosts::select(
            &*self.store,
            &outposts,
            key,
            role,
            None,
            now,
        )?)
    }

    fn finish(&self, course: &mut CourseOnForge<'_>, issue: &Issue) -> Result<(), Error> {
        if course.row.definition.has_factory_merge() {
            let confirmed = course
                .progress
                .intent
                .as_deref()
                .map(|id| self.store.intent_by_id(id))
                .transpose()?
                .flatten()
                .is_some_and(|intent| intent.completed_at.is_some());
            if !confirmed {
                return self.handoff(course, "missing-merge-confirmation", "This Course has no confirmed merge. Reconcile it before marking the Forge issue complete.");
            }
        }
        match self.reconcile_legacy_intents(course)? {
            LegacyIntents::Unconfirmed => return Ok(()),
            LegacyIntents::MergeConfirmed => {}
            LegacyIntents::Absent => {
                if course
                    .row
                    .definition
                    .steps()
                    .any(|step| legacy_merge(&course.row, &step.name))
                    || (course.row.legacy && !self.reconcile_legacy_branch(course, issue)?)
                {
                    return self.handoff_legacy_course(course);
                }
                if course.row.legacy {
                    self.retire_resolved_handoff(course, "unconfirmed-legacy-course")?;
                }
            }
        }
        Self::finish_issue(course, issue)?;
        let mut next = course.progress.clone();
        next.finalized = true;
        next.wait = None;
        self.store
            .save_merge(course.id, &next, MergeEffect::default(), now_ms())?;
        Ok(())
    }

    fn reconcile_legacy_intents(
        &self,
        course: &mut CourseOnForge<'_>,
    ) -> Result<LegacyIntents, Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        let id = format!("merge-mr:{}:{}", project.id, course.number);
        if let Some(intent) = self.store.intent_by_id(&id)? {
            return self.reconcile_legacy_merge(course, &id, &intent);
        }
        let open = format!("open-mr:{}:{}", project.id, course.number);
        let Some(intent) = self.store.intent_by_id(&open)? else {
            return Ok(LegacyIntents::Absent);
        };
        if intent.completed_at.is_none()
            && forge
                .find_merge_request_with_intent(repo, &intent.target, intent.visible_id.as_str())?
                .is_some()
        {
            self.confirm_legacy_intent(course, &open, &[])?;
        }
        self.handoff_legacy_course(course)?;
        Ok(LegacyIntents::Unconfirmed)
    }

    fn reconcile_legacy_merge(
        &self,
        course: &mut CourseOnForge<'_>,
        id: &str,
        intent: &ForgeIntent,
    ) -> Result<LegacyIntents, Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        let number = intent
            .target
            .parse()
            .map_err(|why| Error::Wait(format!("invalid legacy merge request: {why}")))?;
        let legacy: LegacyHead = serde_json::from_str(&intent.body)
            .map_err(|why| Error::Wait(format!("invalid legacy merge Intent: {why}")))?;
        let mr = forge.merge_request(repo, number)?;
        if mr.state != MergeRequestState::Merged
            || mr.base_branch != forge.default_branch(repo)?
            || forge.merged_source_head(repo, number)?.as_deref()
                != Some(legacy.expected_head_sha.as_str())
        {
            self.handoff(course, "unconfirmed-legacy-intent", "This legacy merge Intent cannot be confirmed on the Forge. It will not be sent again.")?;
            return Ok(LegacyIntents::Unconfirmed);
        }
        let subjects = ["unconfirmed-legacy-intent", "unconfirmed-legacy-course"];
        if intent.completed_at.is_none() {
            self.confirm_legacy_intent(course, id, &subjects)?;
        } else {
            for subject in subjects {
                self.retire_resolved_handoff(course, subject)?;
            }
        }
        Ok(LegacyIntents::MergeConfirmed)
    }

    fn confirm_legacy_intent(
        &self,
        course: &mut CourseOnForge<'_>,
        id: &str,
        retire_handoffs: &[&str],
    ) -> Result<(), Error> {
        if !self.store.save_merge(
            course.id,
            &course.progress,
            MergeEffect {
                complete: Some(id),
                retire_handoffs,
                ..MergeEffect::default()
            },
            now_ms(),
        )? {
            return Err(Error::Wait(
                "another poll updated legacy merge reconciliation".to_owned(),
            ));
        }
        course.progress = self.store.merge_progress(course.id)?;
        Ok(())
    }

    fn handoff_legacy_course(&self, course: &CourseOnForge<'_>) -> Result<(), Error> {
        self.handoff(course, "unconfirmed-legacy-course", "This legacy Course completed without a confirmed Forge merge. Reconcile it before closing the issue.")
    }

    fn finish_issue(course: &CourseOnForge<'_>, issue: &Issue) -> Result<(), Error> {
        let project = course.project;
        if !needs_issue_completion(project, issue) {
            return Ok(());
        }
        let issue = project.forge.issue(&project.repo, course.number)?;
        course.claim.check()?;
        if !issue.labels.iter().any(|label| label == COMPLETED) {
            let mut labels = issue.labels.clone();
            labels.push(COMPLETED.to_owned());
            project
                .forge
                .set_labels(&project.repo, issue.number, &labels)
                .map_err(|why| {
                    Error::Wait(format!(
                        "its Pipeline completed, and it cannot be labelled: {why}"
                    ))
                })?;
        }
        if project.close_on_completion && issue.open {
            project
                .forge
                .close(&project.repo, issue.number)
                .map_err(|why| {
                    Error::Wait(format!(
                        "its Pipeline completed, and it cannot be closed: {why}"
                    ))
                })?;
        }
        Ok(())
    }

    fn reconcile_legacy_branch(
        &self,
        course: &mut CourseOnForge<'_>,
        issue: &Issue,
    ) -> Result<bool, Error> {
        let project = course.project;
        let forge = &*project.forge;
        let repo = &project.repo;
        let stored = self.store.issue(course.id)?;
        let title = stored
            .as_ref()
            .map_or(issue.title.as_str(), |stored| stored.title.as_str());
        let branch = crate::brief::branch_of(&course.number.to_string(), title);
        let head = forge
            .branch_revision(repo, &branch)?
            .map(|revision| revision.sha);
        let request = match course.progress.number {
            Some(number) => forge.merge_request(repo, number).map(Some),
            None => forge.find_branch_merge_request(repo, &branch, None),
        };
        let number = request
            .as_ref()
            .ok()
            .and_then(|request| request.as_ref())
            .map(|request| request.number);

        // A later deletion or a failed Forge lookup must not erase already observed work.
        if head
            .as_ref()
            .is_some_and(|head| course.progress.legacy_head.as_ref() != Some(head))
            || number.is_some_and(|number| course.progress.number != Some(number))
        {
            let mut next = course.progress.clone();
            next.legacy_head = head.or(next.legacy_head);
            next.number = number.or(next.number);
            if !self
                .store
                .save_merge(course.id, &next, MergeEffect::default(), now_ms())?
            {
                return Err(Error::Wait(
                    "the legacy Course changed during reconciliation".to_owned(),
                ));
            }
            course.progress = self.store.merge_progress(course.id)?;
        }

        let Some(request) = request? else {
            return Ok(course.progress.legacy_head.is_none() && course.progress.number.is_none());
        };
        let Some(head) = course.progress.legacy_head.as_deref() else {
            return Ok(false);
        };
        Ok(request.state == MergeRequestState::Merged
            && request.head_branch == branch
            && request.base_branch == forge.default_branch(repo)?
            && forge.merged_source_head(repo, request.number)?.as_deref() == Some(head))
    }

    fn handoff(&self, course: &CourseOnForge<'_>, subject: &str, why: &str) -> Result<(), Error> {
        self.store.ensure_merge_handoff(
            course.id,
            subject,
            &format!("{}: {why}", course.id),
            now_ms(),
        )?;
        self.wait_at(course, why)
    }

    fn clear_wait(&self, course: &CourseOnForge<'_>) -> Result<(), Error> {
        if course.progress.wait.is_some() {
            let mut next = course.progress.clone();
            next.wait = None;
            self.store
                .save_merge(course.id, &next, MergeEffect::default(), now_ms())?;
        }
        Ok(())
    }

    fn wait_at(&self, course: &CourseOnForge<'_>, why: &str) -> Result<(), Error> {
        self.save_wait(course.id, &course.progress, why)
    }

    fn save_wait(&self, issue: &str, progress: &MergeProgress, why: &str) -> Result<(), Error> {
        if progress.wait.as_deref() != Some(why) {
            let mut next = progress.clone();
            next.wait = Some(why.to_owned());
            self.store
                .save_merge(issue, &next, MergeEffect::default(), now_ms())?;
        }
        Ok(())
    }
}

fn draft_intent(
    course: &CourseOnForge<'_>,
    issue: &Issue,
    id: String,
    branch: &str,
    base_branch: String,
    at: i64,
) -> (Draft, ForgeIntent) {
    let visible_id = visible_id(&id);
    let number = issue.number;
    let draft = Draft {
        base_branch,
        title: format!("{} (#{number})", issue.title),
        body: format_with_visible_id(&format!("Related issue: #{number}"), &visible_id),
    };
    let intent = ForgeIntent {
        id,
        project: course.project.id.clone(),
        kind: IntentKind::OpenMergeRequest,
        target: branch.to_owned(),
        visible_id,
        body: serde_json::json!({
            "base_branch": draft.base_branch,
            "title": draft.title,
            "body": draft.body,
            "draft": true,
        })
        .to_string(),
        decided_at: at,
        completed_at: None,
    };
    (draft, intent)
}

#[derive(Deserialize)]
struct Draft {
    base_branch: String,
    title: String,
    body: String,
}

impl Draft {
    fn read(intent: &ForgeIntent, branch: &str) -> Result<Self, Error> {
        if intent.target != branch {
            return Err(Error::Wait(
                "the draft Intent refers to a different issue branch".to_owned(),
            ));
        }
        serde_json::from_str(&intent.body)
            .map_err(|why| Error::Wait(format!("invalid draft Intent: {why}")))
    }
}

fn development_reached_review(row: &CourseRow) -> bool {
    let pipeline = &row.definition;
    pipeline.steps().any(|merge| {
        let review = pipeline.merge_source(&merge.name, MergeOutcome::ReturnToReview);
        let dev = pipeline.merge_source(&merge.name, MergeOutcome::ReturnToDevelopment);
        let last_dev = row.visits.iter().rposition(|(name, _)| Some(name) == dev);
        last_dev.is_some_and(|index| {
            matches!(&row.state, State::At(step) | State::Deciding(step) if Some(step) == review)
                || row
                    .visits
                    .iter()
                    .skip(index + 1)
                    .any(|(step, _)| Some(step) == review)
        })
    })
}

fn needs_merge_poll(row: &CourseRow) -> bool {
    row.definition.has_factory_merge()
        || row.state == State::Completed
        || matches!(&row.state, State::At(step) if legacy_merge(row, step))
}

fn needs_issue_completion(project: &Project, issue: &Issue) -> bool {
    (project.close_on_completion && issue.open)
        || !issue.labels.iter().any(|label| label == COMPLETED)
}

fn is_open_into(mr: &MergeRequest, branch: &str, base: Option<&str>) -> bool {
    mr.state == MergeRequestState::Open
        && mr.head_branch == branch
        && !mr.base_branch.is_empty()
        && Some(mr.base_branch.as_str()) == base
}

enum FindingReturnPermission {
    Automatic,
    Authorized,
    Held,
}

enum LegacyIntents {
    Absent,
    Unconfirmed,
    MergeConfirmed,
}

#[derive(Deserialize)]
struct LegacyHead {
    expected_head_sha: String,
}

fn visible_id(id: &str) -> VisibleId {
    VisibleId::from_u32(id.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    }))
}

fn read_merge_config(
    files: &dyn Files,
    project: &str,
) -> Result<Option<(toml::Table, CiMode)>, Error> {
    let Some(text) = crate::layers::read_file(files, project, MERGE_FILE)? else {
        return Ok(None);
    };
    let table = parse_table(&text, MERGE_FILE).map_err(Error::Wait)?;
    let ci_mode = read_merge_setting(&table, "ci_mode")?
        .and_then(CiMode::from_name)
        .ok_or_else(|| Error::Wait(format!("{MERGE_FILE}: select CI mode `forge` or `main`")))?;
    Ok(Some((table, ci_mode)))
}

fn read_merge_setting<'a>(table: &'a toml::Table, key: &str) -> Result<Option<&'a str>, Error> {
    table
        .get(key)
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| Error::Wait(format!("{MERGE_FILE}: {key} must be a string")))
        })
        .transpose()
}

fn merge_config(table: &toml::Table, ci_mode: CiMode) -> Result<MergeConfig, Error> {
    let merge_method = read_merge_setting(table, "merge_method")?
        .map(|method| {
            MergeMethod::from_name(method)
                .ok_or_else(|| Error::Wait(format!("{MERGE_FILE}: unknown merge method")))
        })
        .transpose()?;
    let repair_mode = read_merge_setting(table, "repair_mode")?
        .map(|mode| {
            RepairMode::from_name(mode)
                .ok_or_else(|| Error::Wait(format!("{MERGE_FILE}: unknown Repair mode")))
        })
        .transpose()?;
    Ok(MergeConfig {
        ci_mode,
        merge_method,
        repair_mode,
    })
}

fn return_limit(files: &dyn Files, project: &str, role: &str) -> Result<usize, Error> {
    let Some(text) = crate::layers::read_file(files, project, ROLES_FILE)? else {
        return Ok(RETURNS);
    };
    let table = parse_table(&text, ROLES_FILE).map_err(Error::Wait)?;
    table
        .get(role)
        .and_then(|role| role.get("merge_returns"))
        .map_or(Ok(RETURNS), |value| {
            value
                .as_integer()
                .and_then(|limit| usize::try_from(limit).ok())
                .ok_or_else(|| {
                    Error::Wait(format!(
                        "{ROLES_FILE}: {role}.merge_returns must be a nonnegative integer"
                    ))
                })
        })
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use jidoka_domain::pipeline::{Course, Outcome, dev};
    use jidoka_factory_store::{Issue as StoredIssue, Merges, Messages, Store, WorkerId};
    use jidoka_factory_store_sqlite::Sqlite;
    use std::sync::Arc;

    fn with_candidate(test: impl FnOnce(&Poller<Sqlite>, &mut CourseOnForge<'_>)) {
        let store = Arc::new(Sqlite::memory().unwrap());
        let project = Project::new(
            "widgets",
            "github",
            jidoka_forge::Repo {
                owner: "acme".to_owned(),
                name: "widgets".to_owned(),
            },
            Box::new(jidoka_forge_github::Github::new(
                "https://github.example",
                "",
            )),
        );
        store
            .adopt_issue(
                &StoredIssue {
                    project: project.id.clone(),
                    number: 1,
                    title: "work".to_owned(),
                },
                "triage",
                WorkerId("triage-1".to_owned()),
                1,
            )
            .unwrap();
        let id = "widgets#1";
        let claim = store.try_lock_merge(id).unwrap().unwrap();
        let definition = dev();
        let mut course = Course::begin(&definition);
        for outcome in ["planned", "done", "approved"] {
            course
                .done(&definition, &Outcome(outcome.to_owned()))
                .unwrap();
        }
        let mut candidate = CourseOnForge {
            project: &project,
            number: 1,
            id,
            row: CourseRow::of("dev", &definition, &course),
            progress: store.merge_progress(id).unwrap(),
            claim: &*claim,
        };
        test(&Poller::new(Arc::clone(&store), Vec::new()), &mut candidate);
    }

    #[test]
    fn incomplete_history_returns_to_the_first_unverified_step() {
        with_candidate(|poller, course| {
            let merge = StepName("merge".to_owned());
            let head = Revision {
                sha: "head".to_owned(),
                tree: "tree".to_owned(),
            };
            let check = |candidate: &CourseOnForge<'_>| {
                poller
                    .accepted_for_merge(
                        candidate,
                        &merge,
                        &head,
                        &crate::pipelines::MergeEvidence::new(),
                    )
                    .unwrap()
                    .unwrap()
                    .0
            };
            assert_eq!(check(course), MergeOutcome::ReturnToReview);
            let review = course.row.visits.pop().unwrap();
            assert_eq!(check(course), MergeOutcome::ReturnToReview);
            course.row.visits.insert(1, review);
            assert_eq!(check(course), MergeOutcome::ReturnToReview);
            course.row.visits.retain(|(step, _)| step.0 != "develop");
            assert_eq!(check(course), MergeOutcome::ReturnToDevelopment);
        });
    }

    #[test]
    fn stale_reconciliation_cannot_retire_a_newer_wait_or_handoff() {
        with_candidate(|poller, course| {
            let store = &*poller.store;
            let subject = "wrong-default-branch";
            store
                .ensure_merge_handoff(course.id, subject, "Retarget", 1)
                .unwrap();
            course.progress.check_wait = Some(MergeCheckWait {
                head: "head".to_owned(),
                since: 1,
            });
            poller.wait_at(course, "new wait").unwrap();
            for result in [
                poller.retire_resolved_handoff(course, subject),
                poller.retire_closed_request(course, 7),
                poller.confirm_legacy_intent(course, "old", &[subject]),
            ] {
                assert!(
                    matches!(result, Err(Error::Wait(reason)) if reason.contains("another poll"))
                );
            }
            let saved = store.merge_progress(course.id).unwrap();
            assert_eq!(saved.wait.as_deref(), Some("new wait"));
            assert_eq!(saved.check_wait, course.progress.check_wait);
            assert!(store.has_merge_handoff(course.id, subject).unwrap());
        });
    }

    #[test]
    fn only_a_matching_head_and_finding_can_keep_a_return_request_open() {
        with_candidate(|poller, course| {
            let store = &*poller.store;
            assert!(poller.decision_allows(course, "head").unwrap());
            for replaced_head in [false, true] {
                assert!(
                    store
                        .save_merge(
                            course.id,
                            &course.progress,
                            MergeEffect {
                                request: Some(&NewMergeRequest {
                                    body: "Return for finding 1?",
                                    head: "head",
                                    purpose: &MergeDecisionPurpose::FindingReturn(1),
                                }),
                                ..MergeEffect::default()
                            },
                            2
                        )
                        .unwrap()
                );
                course.progress = store.merge_progress(course.id).unwrap();
                let request = course.progress.decision.as_ref().unwrap().message;
                if replaced_head {
                    assert!(poller.decision_allows(course, "replacement").unwrap());
                } else {
                    assert!(matches!(
                        poller
                            .finding_return_permission(course, "head", Some(2))
                            .unwrap(),
                        FindingReturnPermission::Automatic
                    ));
                }
                assert!(course.progress.decision.is_none());
                assert_eq!(
                    store.message(request).unwrap().unwrap().state,
                    jidoka_factory_store::State::Closed(None)
                );
            }
        });
    }

    #[test]
    fn negative_merge_return_limits_are_not_treated_as_unlimited() {
        struct Roles;
        impl Files for Roles {
            fn read(&self, _: &str, _: &str) -> Result<Option<String>, String> {
                Ok(Some("[merger]\nmerge_returns = -1".to_owned()))
            }
        }
        assert!(
            matches!(return_limit(&Roles, "widgets", "merger"), Err(Error::Wait(why)) if why.contains("merger.merge_returns must be a nonnegative integer"))
        );
    }
}
