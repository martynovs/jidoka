# Moving a Pipeline forward

A Pipeline moves forward without a person unless a Step of it waits for one. When a Step is marked done, the Factory starts the next one. A Step is marked done with an outcome from a small set its Pipeline defines (a review: approved or changes requested), and the Pipeline's definition routes each outcome to the next Step, including back to an earlier one, whose next Job resumes its Session; a Step with one exit has one outcome. The Factory follows these routes mechanically.

## Who marks a Step done

Only an explicit done moves a Pipeline forward: the performing Agent's, or the decision of a person or their Manager, and, for a mechanical Job, the Factory's or the Outpost's that did it. The Coordinator's done means only not run, on an optional Step it decides not to run; it never sends done for any other Step.

The done Event carries the outcome, so a verdict is that Event, and a verdict written anywhere else, such as a comment on the merge request, is not one.

An Agent that exits cleanly without having said it is done, and has sent no Message (a reply to an Input counts as a Message sent), is an exit without done, which goes to the Coordinator as a Decision request; a crash or silence is a Failure instead.

## Findings and gates

A done may carry the Findings of the Agent that sends it, typed rather than written in prose, and the Factory keeps every Finding as data for statistics, retrospectives and Pipelines that improve the code ([ADR 0013](../adr/pipelines.md#adr-0013)).

A Step may declare a gate on its Findings: for each category, the lowest severity that blocks, or none, and a default for the categories it does not name, such as API contracts and security blocking from minor, docs from major and code style never. A Finding with several categories takes the strictest of their thresholds, and a nit never blocks. The Factory then computes that Step's outcome from the Findings its done carries: changes requested if any Finding blocks. A Step without a gate takes the outcome the Agent chose.

A Finding's severity is one of three:

- **Major:** a defect to fix before merging.
- **Minor:** a defect worth fixing that need not hold a merge.
- **Nit:** a preference or suggestion that is not a defect and never blocks, counted apart in retrospectives.

## Categories

A Finding has one or more categories, the kinds of problem it is, beside its severity: security, UI and UX, code style, API contracts, module contracts, performance and formal models (code that departs from its Quint or TLA+ model, a state machine with none, or a model that does not cover what the code does), among others.

A Project may have categories of its own, since its retrospectives are its own. A review Role may cover a set of categories, such as API contracts, UI and docs, so a Project can have a reviewer for each set; the Brief of each Role lists the categories it reports.

Every report an Agent makes follows a strict format for its Role, its Findings included, and the Outpost makes the Agent reply in that format.

## Answering Findings

A Finding stays open until the Role that raised it answers that it is fixed. When a review Step is visited again, its done answers each open Finding its Role raised on the issue: still present, fixed, or withdrawn (the reviewer finds it was not a defect). The done of the Role that works on the Findings, such as the developer, answers each open Finding too: fixed, disputed with its reason, or out of scope. The Outpost refuses a done that leaves an open Finding unanswered. A fix a person made by hand is closed the same way, by the next review's answer.

A Finding that the gate did not block is closed, with its thread resolved, when the Step that raised it is marked done with an approving outcome; it stays as data, and only a Finding that blocks is answered by the answers a done carries.

## When the Coordinator intervenes

A blocking Finding that comes back to the developer, whatever the developer answered (fixed, disputed or out of scope) and the reviewer found it still present, as many times as the Role allows (a setting of the Role in the [configuration layers](./briefs.md#configuration-layers), 3 by default), goes to the Coordinator as a Decision request with the thread attached; and a blocking Finding whose Role's Step is not run again, such as an optional one the Coordinator decides not to run, is closed by the answer of the Coordinator or of a person, who is asked the same way.

In addition, when different Findings repeatedly hit the same category or subsystem across Step visits, the Coordinator escalates to a person rather than letting the loop accrete complexity. Every Escalation carries five structured parts:

1. Original requirement.
2. Proposed expansion or tradeoff.
3. Smallest compliant alternative.
4. Concrete consequences of accepting or declining.
5. Recommendation with rationale.

## Reviews on the Forge

The Factory shows a review on the merge request as a person's review looks: each Finding is a comment on its place in the code, with its categories, its severity, what is wrong and the fix it proposes, and a Finding whose place is not in the merge request's changes goes in the status comment instead. Each answer to a Finding is a reply in its thread, with the Role that gave it and its reason, and the thread is resolved when the Finding is closed.

The Factory also keeps one status comment on the merge request, made with the draft and rewritten when its state changes: the current Step and its last outcome, the open Findings by category and severity, why a merge waits if it does, and a link to the issue in the Factory UI.

The comments are written by the Factory's account, so they are its comments, never an approval or a request for changes on the Forge: the verdict stays the done. Each comment and reply carries its visible id ([ADR 0015](../adr/forges.md#adr-0015)); rewriting the status comment and resolving a thread are safe to repeat. A Project may turn the comments off.

## Inputs from the Forge

A comment a person makes on the Forge is an Input, not a Finding. For an active Course with a Factory-owned merge Step, the Factory polls the issue before the first push, then the issue and its merge request. It uses the immutable Forge account ID to check for write or admin Access to the Project. Inputs go to the active Role's Inbox; if there is no active Role, they go to the human and Coordinator Inboxes. Agents receive the comment bodies fenced as untrusted Forge text.

GitLab confidential issues stay on GitLab. The Factory does not start Courses or publish drafts or Inputs for them: a merge request and the Project Inbox cannot enforce GitLab's confidential-issue visibility. When the Factory observes that an issue became confidential, it withdraws its saved Input bodies from the Inboxes.

## Resolving Inputs

When an Input holds the merge, the latest Message in the human and Coordinator Inboxes shows the unresolved comments from Users with write or admin Access, in thread order. A steering Reply does not resolve it. The Factory accepts a Forge resolution only when it can verify a write/admin resolver and which comments the resolution covers.

Otherwise, a User with write or admin Access can choose **Resolve Input** in the human Inbox or use `manager_resolve_input` through their Manager to resolve the comments shown in that Message. Either resolution closes the Inbox Messages it covers; a newer authorized comment outside that resolution still holds the merge.

## Evidence from wrq

A Step of a Pipeline may name the Evidence it needs: a source, `wrq`, and the names of its jobs, such as `gate`; a Step that names none needs none.

The Agent includes the wrq job ids in its done. The Factory checks them against wrq directly ([ADR 0018](../adr/pipelines.md#adr-0018)):

- Every required name has a result. Each submitted id is distinct, exists and names a required wrq job.
- Each result belongs to this Project and issue. The Worker and Worktree need not be the same.
- Each wrq job has finished and passed.
- Its Content hash matches the tree at the head of the issue branch.

Missing or mismatched Evidence, including an unknown id, counts as a [refused report](../events/reports.md#refused-reports). The Agent stays open to correct it. If the Factory cannot reach wrq or read a result, it records a [Failure](../events/failures.md#responses-by-failure-kind) and waits instead.

## Merge requirements

A Project chooses a CI mode, and the merge Step follows it. A Factory-owned merge Step needs no Worker and is marked done only after the Forge confirms the Intent's head merged into the intended branch. A changed tree sends the Course back to development for new Evidence and review. If the tree stays the same, valid Evidence can still count, but review, Forge checks and Guarded-path approval apply to the new head.

In a Pipeline with a Factory-owned merge, declare Evidence only on Steps that can be revisited after a merge return. The Factory refuses to start a Course with Evidence that cannot be refreshed and holds the merge if the settings change to require it on an existing Course.

### CI mode `forge`

The Forge's CI must pass on the head before the merge. The Evidence is all the Agent needs to finish its Job; the merge Step then waits for the Forge's checks on that head, merges when they pass, and when one fails sends the issue back to the development Step with the failed checks named.

The checks it waits for are those the default branch's protection requires, which the Factory reads from the Forge, and a Project in this mode whose default branch requires none has a Failure of the Forge's rules not fitting the Project, found at adoption with the branch rules, since there would be nothing to wait for.

Forge polling uses conditional `ETag` (`If-None-Match`) / `If-Modified-Since` requests (taking zero-rate-limit `304` responses, backed by a slower full sweep for base-branch conflicts), groups check runs by name judging only the newest run per check name, and deduplicates check failures by `(head_sha, check_name)`.

An `ACTION_REQUIRED` check suite (outside-contributor CI awaiting maintainer approval) is neither a pass nor a code failure: it emits `checks_awaiting_approval`, putting the merge Step in a Wait and sending a Handoff to the human Inbox. A result that is neutral, skipped or missing is not a pass, and a required check that has not reported within the wait timeout of the merger Role becomes a Decision request to the Coordinator.

### CI mode `main`

The Factory holds automatic merges until it supports the Project's Repair mode. This mode relies on Evidence instead of required Forge checks before merge; the Forge checks that count are the ones on the default branch after merge. When one of those checks fails, the Project's Repair mode determines what follows:

- **`issue`:** the Factory creates an issue that names the failed checks and the merge before them, which goes through Triage like any issue, and other merges go on. A Project has one such fix issue open at a time: a failure that comes while it is open is added to it, not given another.
- **`block`:** the same fix issue as `issue` makes, and the merge Step of the Project's other issues waits until the checks of the default branch pass again, or a person or their Manager releases it; the fix issue may merge.
- **`rebase`:** no issue is made. The merge Step sends each issue that would merge back to the development Step to rebase onto the default branch as it is now and make the failed checks pass, naming them; this counts as a return for a branch that is no longer on top, with the cap below.

The Repair mode is mandatory in CI mode `main`. Without it the merge Step waits on a Handoff naming the three choices.

## Merge methods

Which merges are possible is how the Forge is set, not a setting of jidoka's: the Factory reads the merge methods the repository allows (merge commit, squash, rebase or fast-forward) and whether a branch must be on top of the default branch, and keeps within them. When the Forge needs the branch on top of the default branch and it is not, the merge Step sends the issue back to the development Step, and the Agent is told to rebase and run its checks again, which gives new Evidence.

A method that lands the Agent's own commits, such as rebase or fast-forward, is unsigned, so a branch that requires signed commits takes only a squash or a merge commit ([ADR 0016](../adr/forges.md#adr-0016)); a repository that allows only the others on such a branch is found at adoption, with the branch rules ([ADR 0017](../adr/forges.md#adr-0017)).

Which of the allowed methods to use is the Project's to select, in the layers of its other settings, and the Factory never picks one: until a Project has selected one, no issue of it merges, and its merge Step waits on a Handoff to the human Inbox that names the methods its Forge allows.

A selected method that the Forge does not allow, when it is selected or later, is a Failure of the Forge's rules not fitting the Project ([events](../events/failures.md)); the Factory looks at those rules again when the Project's token or settings change and when a person asks in the UI, and the Failure ends when they fit. With CI mode `main`, a method that lands what no job ran on is caught by the checks of the default branch.

## Returns to development

The merge Step may send an issue back to development for a failed check or a branch that is no longer on top of the default branch only as many times as the merger Role allows (a setting of the Role in the [configuration layers](./briefs.md#configuration-layers), 3 by default). After that the Factory sends a Decision request to the Coordinator, with the failed checks of each return attached, and the issue waits for its answer. Review visits are not counted: each is a fresh judgement, not a retry of the same failure; the disputes of one Finding are counted, as above.

## Optional Steps and completion

The Coordinator's main duty is to keep a Pipeline moving where it cannot move itself: it gets Agents that cannot proceed moving again, and it decides optional Steps such as a UI review, whether one runs or the Pipeline moves past it.

A Pipeline completes when its last Step is marked done. Which Step is last depends on the Pipeline: merge is the last Step of the dev Pipeline, while the others end on a last Step of their own.

## Dropping or skipping an issue

A Pipeline is ended early (the issue is dropped) only by a person's decision or their Manager's, which records the dropped label; for an issue with no Pipeline it only records the label, since there is nothing to end, whereas [skipping](./issues.md#triage) is Triage's own decision and is final for Triage, and a person may also skip an issue, which records the same label.

The Coordinator never drops an issue: moving forward is its duty, so what it cannot move it escalates. An Agent in the Triage Role that concludes an issue should be dropped hands it to a person with a Handoff. Other shortcuts that end a Pipeline early may be needed; they are not designed yet. Dropping an issue closes the Workers on it, and its Worktree is then cleaned up like any other once it is clean.

## Closing the issue

Completing work needs no decision from a person, at least in the default configuration: when a Pipeline completes, the Factory closes the issue on the Forge, confirming a close the merge already made. A Project may configure this off and have its Pipeline end with a Step of its own that closes the issue; an issue has one Pipeline. Either way the Factory labels the issue on the Forge with its final state (completed, dropped or skipped), from the same configured set, so the Forge shows it even when the issue stays open.

## When a person is needed

An issue or merge request may also declare post-merge human-only actions (such as rotating a production secret), each with a mandatory short `why_only_human` reason verified during review; upon merge, the Factory persists each as an open Handoff in the human Inbox so it is not lost once the merge request closes.

A person is called only when definitely required. The Coordinator may decide and tell a person with a Notice when it really matters, or not decide and send an Escalation. An Agent may hand the work to a person directly with a Handoff when it clearly cannot decide, such as whether a UI is acceptable.
