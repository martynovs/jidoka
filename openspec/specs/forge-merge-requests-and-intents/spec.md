# forge-merge-requests-and-intents Specification

## Purpose

Let the Factory land a reviewed head through the merge Step without bypassing Project gates or repeating an uncertain Forge write.

## Requirements

### Requirement: Active Courses get one merge request from the first observed push
For a Pipeline with a Factory-owned merge Step, the Factory SHALL adopt the existing merge request for the issue branch or open a draft linked to the issue. It SHALL make a draft ready when development has been accepted for review and SHALL NOT create a second merge request on retry.

#### Scenario: An active development branch is pushed twice
- **WHEN** the Factory observes the issue branch during development and later observes a second push before development is done
- **THEN** it opens or adopts one merge request without waiting for the Course to complete, leaves a newly opened request in draft, and marks it ready once development is accepted for review

#### Scenario: An unrelated Pipeline finishes with a pushed branch
- **WHEN** a Course without a Factory-owned merge Step completes
- **THEN** the Factory sends no merge request or merge write as a consequence of that completion

### Requirement: Only a confirmed Forge merge completes the Factory-owned merge Step
The Factory SHALL perform the merge Job without a Worker. Neither an Agent's `done` nor a request to merge SHALL mark the Step done. The Factory SHALL complete it once the Forge confirms the merge request was merged from the head accepted by its Intent.

#### Scenario: A late Worker sends merged while the Forge is unavailable
- **WHEN** a Worker reports `merged` and the Factory cannot confirm a matching merge on the Forge
- **THEN** the Course remains at the merge Step, with a recorded Wait and no completion label or close requested by the Factory

#### Scenario: A merge occurs outside the Factory for a different head
- **WHEN** the Forge reports that the merge request was merged from a different head than the Intent, or the source head of that merge cannot be established
- **THEN** the Factory surfaces the mismatch or uncertainty and neither marks the Intent successful nor completes the Step automatically

### Requirement: Review and Evidence bind to the candidate head
The Factory SHALL require an accepted review for the candidate commit and verify that configured Evidence matches its tree and the current requirements. A changed head invalidates the prior merge decision and requires a review for the new head. The Factory MUST NOT replace the expected head of an existing Intent with the newest head.

#### Scenario: A reviewing Worker reports its commit
- **WHEN** a Worker reviews a candidate for a Factory-owned merge
- **THEN** its report verifies the commit in its review Worktree without publishing that commit to the Forge; the Factory compares the reported commit to the current source head

#### Scenario: The pushed tree changes after review
- **WHEN** the Forge shows a new head with a different tree from the accepted one
- **THEN** the Factory returns the Course to development for new required Evidence and review, without attempting to merge the new head

#### Scenario: A rebase changes only the commit
- **WHEN** the confirmed branch head changes but its tree is unchanged
- **THEN** required Evidence can still count if it satisfies the current requirements; the Factory requires a fresh review for that commit and checks and Guarded-path approval are evaluated for that commit

### Requirement: Merge requires a current decision under the Project's rules
Before sending a merge, the Factory SHALL evaluate the selected merge method, CI mode, current Forge rules and checks, and unresolved Input threads and blocking Findings. Missing data or unsupported gates MUST NOT be interpreted as passing. The Factory SHALL record a Wait, Handoff, Failure or configured return to development as appropriate.

#### Scenario: Required Forge checks are not green
- **WHEN** the Course waits to merge in CI mode `forge`
- **THEN** pending, missing, neutral or skipped checks hold the merge, `ACTION_REQUIRED` opens a human Handoff, and a failed check routes the Course back to development or to the Coordinator at the configured return limit

#### Scenario: No supported merge settings are selected
- **WHEN** the Project has no selected merge method or the selected method is forbidden by the Forge, including its signed-commit rule
- **THEN** the Factory records what must change and does not choose a fallback or send a merge

#### Scenario: The selected CI mode requires unimplemented repair handling
- **WHEN** CI mode `main` has no selected Repair mode, or the Factory cannot honor the selected mode
- **THEN** the Factory reports why the merge must wait and sends no merge write

#### Scenario: Checks pass but an Input thread remains open
- **WHEN** an authorized Input thread or blocking Finding remains open after successful checks
- **THEN** the merge waits; a steering Reply alone does not count as resolution of an Input thread

### Requirement: Guarded-path approval is an explicit decision for a single head
When a candidate touches Guarded paths, including Project additions from the default branch, the Factory SHALL open a Handoff for that merge request and head. Only an explicit approval by a User with write or admin Access, or their authorized Manager, SHALL satisfy it. Unknown or incomplete changed-path data MUST hold the merge.

#### Scenario: A person approves a stale Handoff
- **WHEN** a User acts on a Handoff for head A after the Forge branch advances to B
- **THEN** the Factory refuses approval for A, does not transfer it to B, and presents the current Handoff when B is eligible for that decision

#### Scenario: A User sends a follow-up Reply
- **WHEN** an authorized User sends a follow-up Reply to a Guarded-path Handoff without using its decision action
- **THEN** the Handoff stays open and the merge remains unapproved

### Requirement: Forge writes reconcile before retry
The Factory SHALL record the draft or merge Intent with the decision that authorizes it and reconcile before sending and after uncertainty. A merge write MUST supply the expected commit to the Forge; an unfulfilled Intent for a superseded head SHALL NOT be sent again once the Forge has confirmed it was not fulfilled.

#### Scenario: The merge succeeded but its reply was lost
- **WHEN** the Factory restarts with a pending Intent after the Forge merged its expected head and the issue is no longer listed as open
- **THEN** the Factory finds the merged request by its recorded identity, sends no second write, and records the merge outcome once

#### Scenario: The branch advances between approval and the merge call
- **WHEN** a merge Intent for A is ready but the Forge now holds B
- **THEN** the Forge's expected-head condition prevents merging B, and the Factory reconciles A before deciding separately whether B may merge
