// One ready merge request into a fixed destination, one visit of the Factory-owned merge Step, and one head change (possibly a same-tree rebase).
// The initial head is reviewed and approved. `otherGatesClear` abstracts the Evidence, rules, changed-path, check and Finding reads;
// unavailable data does not clear them. The model samples gates rather than assuming an atomic snapshot at the Forge.
module merge {
  pure val GATES_CHECKED = true
  pure val RECONCILE_FIRST = true
  pure val INTENT_IMMUTABLE = true
  pure val INPUTS_RECHECKED = true
  pure val CLAIM_CHECKED = true
  pure val EXPECTED_HEAD_CHECKED = true
  pure val CONFIRMATION_CHECKED = true
  pure val RECEIPT_HELD = true

  type Phase = Idle | Claimed | Observed | Consistent | Decided | Prepared | Ready | Authorized | Sent
  type Displaced = AtCheck | PastCheck | WithReply
  type WaitReason = NoWait | UnreadableRequest | AwaitingMerge | ClosedRequest | UnconfirmedSource | GateNotClear

  type State = {
    head: int,
    mergedHead: int,
    mergeVisible: bool,
    historyAvailable: bool,
    requestOpen: bool,
    requestReadable: bool,
    issueOpen: bool,
    otherGatesClear: bool,
    inputsClear: bool,
    review: int,
    approval: int,
    // Durable Factory state; zero means no Intent.
    intent: int,
    receipt: bool,
    completed: bool,
    wait: WaitReason,
    // The active poll holds the claim. One displaced poll can still have a PUT ready to send.
    phase: Phase,
    candidate: int,
    successReply: bool,
    displacedHead: int,
    displaced: Displaced,
    displacedVersionCurrent: bool,
    // Observations used by the invariants, the replay, and the reachability checks.
    lastReconciliation: str,
    reconciledSource: int,
    violations: Set[str],
    nativeSource: int,
    sends: int,
    rejectedMovedHead: bool,
  }

  var s: State

  action init = s' = {
    head: 1, mergedHead: 0, mergeVisible: false, historyAvailable: false,
    requestOpen: true, requestReadable: true, issueOpen: true, otherGatesClear: true, inputsClear: true,
    review: 1, approval: 1, intent: 0, receipt: false, completed: false, wait: NoWait,
    phase: Idle, candidate: 0, successReply: false,
    displacedHead: 0, displaced: AtCheck, displacedVersionCurrent: false,
    lastReconciliation: "none", reconciledSource: 0, violations: Set(), nativeSource: 0,
    sends: 0, rejectedMovedHead: false,
  }

  action push = all { s.head == 1, s' = { ...s, head: 2 } }
  action review = all { s.requestOpen, s.review != s.head, s' = { ...s, review: s.head } }
  action approve = all { s.requestOpen, s.approval != s.head, s' = { ...s, approval: s.head } }
  action changeOtherGates = s' = { ...s, otherGatesClear: not(s.otherGatesClear) }
  action changeInputs = s' = { ...s, inputsClear: not(s.inputsClear) }
  action changeReadability = s' = { ...s, requestReadable: not(s.requestReadable) }
  action closeIssue = all { s.issueOpen, s' = { ...s, issueOpen: false } }
  action closeRequest = all { s.requestOpen, s' = { ...s, requestOpen: false } }
  action externalMerge = all { s.requestOpen, s' = { ...s, requestOpen: false, mergedHead: s.head } }
  action publishMerge = all { s.mergedHead != 0, not(s.mergeVisible), s' = { ...s, mergeVisible: true } }
  action publishHistory = all {
    s.mergeVisible, not(s.historyAvailable), s' = { ...s, historyAvailable: true },
  }

  pure def release(st: State): State = { ...st, phase: Idle, candidate: 0, successReply: false }

  // A subsequent progress write invalidates a displaced poll's version, but acquiring the claim does not.
  pure def wroteProgress(st: State): State = { ...st, displacedVersionCurrent: false }

  pure def waitAt(st: State, reason: WaitReason): State =
    if (st.wait == reason) release(st)
    else { ...wroteProgress(release(st)), wait: reason }

  pure def discardDisplaced(st: State): State = {
    ...st, displacedHead: 0, displaced: AtCheck, displacedVersionCurrent: false,
  }

  action claim = all { s.phase == Idle, s' = { ...s, phase: Claimed } }

  // Process loss drops volatile state, not the Forge effect or its Intent.
  action stopPoll = all { s.phase != Idle, s' = release(s) }

  // The successor can claim before the old poll issues its PUT; only a poll already past the final check can do so.
  action displace = all {
    s.phase == Ready or s.phase == Authorized, s.displacedHead == 0,
    s' = { ...release(s), displacedHead: s.candidate,
      displaced: if (s.phase == Authorized) PastCheck else AtCheck, displacedVersionCurrent: true },
  }

  pure def observedKind(st: State): str =
    if (st.requestOpen or (st.mergedHead != 0 and not(st.mergeVisible))) "open"
    else if (st.mergedHead == 0) "closed" else "merged"

  pure def observedHead(st: State): int =
    if (observedKind(st) == "open") (if (st.requestOpen) st.head else st.mergedHead)
    else if (st.receipt) st.intent
    else if (st.historyAvailable) st.mergedHead
    else 0

  action observeWithoutIntent = all {
    s.phase == Claimed, s.intent == 0, s.requestReadable, observedKind(s) == "open",
    s' = { ...s, phase: Observed, candidate: observedHead(s) },
  }

  action hold = {
    val reason =
      if (s.phase == Claimed and not(s.requestReadable)) UnreadableRequest
      else if (s.phase == Claimed and RECEIPT_HELD and s.receipt and observedKind(s) == "open") AwaitingMerge
      else if ((s.phase == Consistent and (not(s.issueOpen) or not(gatesClear(s, s.candidate)))) or
               (s.phase == Ready and not(s.inputsClear))) GateNotClear
      else NoWait
    all { reason != NoWait, s' = waitAt(s, reason) }
  }

  // Preflight reconciles a newly observed head or request state, and ends that poll instead of changing its decision.
  action reconcile(expected: int, kind: str, observed: int): bool = all {
    s.intent != 0, s.requestReadable,
    (s.phase == Claimed and not(RECEIPT_HELD and s.receipt and kind == "open")) or
      (s.phase == Prepared and (kind != "open" or observed != s.candidate)),
    val openResult = if (s.phase == Prepared) release(s) else { ...s, phase: Observed, candidate: observed }
    val result = { ...s, reconciledSource: observed }
    s' = if (kind == "open" and observed == expected)
           { ...openResult, reconciledSource: observed, lastReconciliation: "retry" }
         else if (kind == "open")
           { ...wroteProgress(openResult), intent: 0, receipt: false, reconciledSource: observed, lastReconciliation: "superseded" }
         else if (kind == "closed")
           { ...waitAt(result, ClosedRequest), lastReconciliation: "closed" }
         else if (not(CONFIRMATION_CHECKED) or observed == expected)
           { ...wroteProgress(release(result)), completed: true, wait: NoWait, lastReconciliation: "confirmed",
             violations: if (observed != expected) s.violations.union(Set("no proof")) else s.violations }
         else { ...waitAt(result, UnconfirmedSource), lastReconciliation: "unconfirmed" },
  }

  pure def gatesClear(st: State, candidate: int): bool = all {
    st.review == candidate, st.approval == candidate, st.otherGatesClear, st.inputsClear,
  }

  action checkCandidate = all {
    s.phase == Observed, s.candidate == s.head,
    s' = { ...s, phase: Consistent },
  }

  action decide = {
    val candidate = if (s.phase == Consistent) s.candidate else s.head
    all {
      s.phase == Consistent or (not(RECONCILE_FIRST) and s.phase == Claimed and s.intent != 0),
      s.issueOpen,
      not(GATES_CHECKED) or gatesClear(s, candidate),
      val faults = Set(
        ("gates", not(gatesClear(s, candidate))),
        ("no reconciliation", s.phase != Consistent),
        ("receipt already recorded", s.receipt)
      ).filter(p => p._2).map(p => p._1)
      s' = { ...s, phase: Decided, candidate: candidate, violations: s.violations.union(faults) },
    }
  }

  action recordIntent = all {
    s.phase == Decided,
    s.intent == 0 or s.intent == s.candidate,
    val expected = if (INTENT_IMMUTABLE) s.candidate else s.head
    val faults = if (expected != s.candidate) Set("retargeted Intent") else Set()
    s' = { ...wroteProgress(s), phase: Prepared, intent: expected, receipt: false, wait: NoWait,
      violations: s.violations.union(faults) },
  }

  action preflight = all {
    s.phase == Prepared, s.requestReadable, observedKind(s) == "open", s.issueOpen, observedHead(s) == s.candidate,
    s' = { ...s, phase: Ready },
  }

  action authorize = all {
    s.phase == Ready, not(INPUTS_RECHECKED) or s.inputsClear,
    s' = { ...s, phase: Authorized,
      violations: if (s.inputsClear) s.violations else s.violations.union(Set("Inputs")) },
  }

  pure def accepts(st: State, expected: int, delivered: bool): bool =
    delivered and st.requestOpen and (not(EXPECTED_HEAD_CHECKED) or st.head == expected)

  // A dropped request may never reach the Forge. A lost reply need not undo the Forge write.
  pure def applyNativeWrite(st: State, expected: int, delivered: bool): State = {
    val merged = accepts(st, expected, delivered)
    val faults = Set(
      ("wrong head", merged and st.head != expected),
      ("second merge", merged and st.nativeSource != 0)
    ).filter(p => p._2).map(p => p._1)
    {
      ...st, sends: if (st.sends < 2) st.sends + 1 else st.sends,
      requestOpen: st.requestOpen and not(merged),
      mergedHead: if (merged) st.head else st.mergedHead,
      nativeSource: if (merged) st.head else st.nativeSource,
      violations: st.violations.union(faults),
      rejectedMovedHead: st.rejectedMovedHead or (delivered and st.requestOpen and st.head != expected and not(merged)),
    }
  }

  action send(delivered: bool, replyDelivered: bool): bool = all {
    s.phase == Authorized,
    s' = { ...applyNativeWrite(s, s.candidate, delivered), phase: Sent,
      successReply: accepts(s, s.candidate, delivered) and replyDelivered },
  }

  action sendDisplaced(replyDelivered: bool): bool = all {
    s.displacedHead != 0,
    s.displaced == PastCheck or (s.displaced == AtCheck and not(CLAIM_CHECKED) and s.inputsClear),
    val sent = applyNativeWrite(s, s.displacedHead, true)
    val replies = if (accepts(s, s.displacedHead, true) and replyDelivered) { ...sent, displaced: WithReply }
                  else discardDisplaced(sent)
    s' = { ...replies, violations: if (s.displaced == PastCheck) sent.violations else sent.violations.union(Set("claim")) },
  }

  // Receipt saves use the version read before the PUT. Model a successful competing save by invalidating the active poll's snapshot.
  action recordDisplacedReceipt = all {
    s.displacedHead != 0, s.displaced == WithReply,
    val cleared = discardDisplaced(s)
    s' = if (s.displacedVersionCurrent and s.displacedHead == s.intent)
           { ...release(cleared), receipt: true }
         else cleared,
  }

  action recordReceipt = all {
    s.phase == Sent, s.successReply,
    s' = { ...wroteProgress(s), phase: Claimed, receipt: true, successReply: false },
  }

  action stop = all { s.completed, s' = s }

  action step = any {
    all {
      not(s.completed),
      any {
        claim, observeWithoutIntent, hold, checkCandidate, decide, recordIntent, preflight, authorize, recordReceipt,
        nondet expected = Set(s.intent).oneOf()
        nondet kind = Set(observedKind(s)).oneOf()
        nondet observed = Set(observedHead(s)).oneOf()
        reconcile(expected, kind, observed),
        nondet delivered = Set(true, false).oneOf()
        nondet replyDelivered = Set(true, false).oneOf()
        send(delivered, replyDelivered),
      },
    },
    all {
      not(s.completed),
      any {
        push, review, approve, changeOtherGates, changeInputs, changeReadability,
        closeIssue, closeRequest, externalMerge, publishMerge, publishHistory, displace, stopPoll,
      },
    },
    nondet displacedReply = Set(true, false).oneOf()
    sendDisplaced(displacedReply),
    recordDisplacedReceipt,
    stop,
  }

  val DecisionRequiresGates = not(s.violations.contains("gates"))
  val DecisionFollowsReconciliation = not(s.violations.contains("no reconciliation"))
  val IntentKeepsItsHead = not(s.violations.contains("retargeted Intent"))
  val SendRequiresClearInputs = not(s.violations.contains("Inputs"))
  val SendRequiresClaim = not(s.violations.contains("claim"))
  // r[verify adr-0015]
  val NoSecondNativeMerge = not(s.violations.contains("second merge"))
  val ForgeMergesExpectedHead = not(s.violations.contains("wrong head"))
  val ReceiptSuppressesRetry = not(s.violations.contains("receipt already recorded"))
  val CompletionRequiresProof = not(s.violations.contains("no proof")) and
    (not(s.completed) or (s.intent != 0 and s.mergeVisible and s.mergedHead == s.intent and (s.receipt or s.historyAvailable)))

  val NeverHeldOnUnknownSource = not(s.lastReconciliation == "unconfirmed" and s.reconciledSource == 0)
}
