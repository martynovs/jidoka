// One Project, one Outpost, one issue branch, and one Worktree slot shared by two successive Workers.
// A fresh request targets an unused slot; sibling names, Git ancestry, and OS permissions are outside the model.
// The Factory reply authorizes one operation. Access withdrawal does not recall that reply or an SSH
// session already accepted by the Forge; the native action models admission, not completion of that session.
module mirror {
  pure val FACTORY_RECHECKED = true
  pure val WORKER_RECHECKED = true
  pure val USES_WORKER_LEASE = true
  pure val VERIFIED_START = true
  pure val VERIFIED_SWEEP = true
  pure val HOLDS_RECHECKED = true
  pure val LEFTOVERS_RECHECKED = true

  type KeyState = NoKey | Offered | Registering | Installed | Ready | RetiringEmpty | RetiringRegistering | Retiring
  type Worktree = Missing | Preparing | Prepared | Opening | Running | Closing | Parked
  type GitTool = NoTool | Publishing | Syncing
  type Contents = Unmerged | Merged | Dirty
  pure val Unknown = -1
  pure val NoBranch = 0
  pure val DefaultHead = 1
  pure val ForgeEdit = 2
  pure val WorkerHead = 3

  type State = {
    writeAccess: bool,
    factoryOnline: bool,
    forgeOnline: bool,
    pinsMatch: bool,
    key: KeyState,
    routeReady: bool,
    tree: Worktree,
    contents: Contents,
    worker: int,
    startedBy: int,
    closedBy: int,
    plannedLease: int,
    bound: bool,
    superseded: bool,
    leases: int -> int,
    forgeTip: int,
    cloneTip: int,
    localTip: int,
    tool: GitTool,
    requestBy: int,
    requestConfirmed: bool,
    pushResult: str,
    sweepChecked: bool,
    revokedOffline: bool,
    violations: Set[str],
  }
  var s: State

  pure val initial: State = {
    writeAccess: true, factoryOnline: true, forgeOnline: true, pinsMatch: true, key: NoKey, routeReady: false,
    tree: Missing, contents: Unmerged, worker: 1, startedBy: 0, closedBy: 0, plannedLease: Unknown,
    bound: false, superseded: false,
    leases: Map(1 -> Unknown, 2 -> Unknown), forgeTip: NoBranch, cloneTip: Unknown, localTip: Unknown,
    tool: NoTool, requestBy: 0, requestConfirmed: false, pushResult: "none", sweepChecked: false,
    revokedOffline: false, violations: Set(),
  }
  action coldStart = s' = initial

  // Reachable warm states keep the simulator's mutation checks from spending most traces provisioning.
  pure val readyWorktree = { ...initial, key: Ready, routeReady: true, tree: Running, startedBy: 1, bound: true,
    forgeTip: DefaultHead, cloneTip: DefaultHead, localTip: DefaultHead,
    leases: initial.leases.set(1, DefaultHead) }
  pure val sweepReady = { ...readyWorktree, tree: Parked, bound: false, closedBy: 1, superseded: true,
    contents: Merged, sweepChecked: true }
  action init = any { s' = initial, s' = readyWorktree, s' = sweepReady }

  val canConfirm = s.writeAccess and s.factoryOnline and s.key == Ready
  val canFetch = canConfirm and s.forgeOnline and s.pinsMatch
  val lease = s.leases.get(s.worker)
  val held = Set(Preparing, Prepared, Opening, Running, Closing).contains(s.tree)
  val keyAdmitsGit = Set(Installed, Ready, Retiring).contains(s.key)

  action flipFactoryLink = s' = { ...s, factoryOnline: not(s.factoryOnline) }
  action flipForgeLink = s' = { ...s, forgeOnline: not(s.forgeOnline) }
  action flipForgePin = s' = { ...s, pinsMatch: not(s.pinsMatch) }
  action offerKey = all { s.writeAccess, s.factoryOnline, s.key == NoKey, s' = { ...s, key: Offered } }
  action beginRegistration = all { s.writeAccess, s.key == Offered, s' = { ...s, key: Registering } }
  // An admitted registration can create a key after Access withdrawal or lose its reply.
  action installKey = all {
    Set(Registering, RetiringRegistering).contains(s.key), s.forgeOnline,
    s' = { ...s, key: if (s.key == Registering) Installed else Retiring },
  }
  action registrationFailed = all {
    Set(Registering, RetiringRegistering).contains(s.key),
    s' = { ...s, key: if (s.key == Registering) Offered else RetiringEmpty },
  }
  action reconcileKey = all { s.writeAccess, s.forgeOnline, s.key == Installed, s' = { ...s, key: Ready } }
  action loseAccess = all {
    s.writeAccess,
    s' = { ...s, writeAccess: false,
      key: if (Set(Installed, Ready).contains(s.key)) Retiring
        else if (s.key == Offered) RetiringEmpty
        else if (s.key == Registering) RetiringRegistering else s.key },
  }
  action restoreAccess = all { not(s.writeAccess), s' = { ...s, writeAccess: true } }
  action revokeKey = all {
    Set(RetiringEmpty, Retiring).contains(s.key), s.forgeOnline,
    s' = { ...s, key: NoKey, revokedOffline: s.revokedOffline or (s.key == Retiring and not(s.factoryOnline)) },
  }

  action seedIssueBranch = all { s.forgeTip == NoBranch, s' = { ...s, forgeTip: DefaultHead } }
  action moveForge = all { s.forgeTip != ForgeEdit, s' = { ...s, forgeTip: ForgeEdit } }
  action forgeGetsWorkerHead = all {
    s.localTip == WorkerHead, s.forgeTip != WorkerHead, s' = { ...s, forgeTip: WorkerHead },
  }
  // Another Worker can advance the shared Clone's observation without refreshing this Worker's lease.
  action observeClone = all {
    canFetch, s.tree != Missing, s.cloneTip != s.forgeTip,
    s' = { ...s, cloneTip: s.forgeTip },
  }

  action prepare(fresh: bool): bool = all {
    canConfirm, s.pinsMatch, not(s.superseded), s.worker != s.closedBy,
    s.tree == Missing or (s.tree == Preparing and s.plannedLease == Unknown) or (not(fresh) and s.tree == Parked),
    val canResume = not(fresh) and Set(Parked, Preparing).contains(s.tree) and s.startedBy != 0
    val verified = canFetch or canResume
    all {
      not(VERIFIED_START) or verified,
      val nextLease = if (lease != Unknown) lease else if (canFetch) s.forgeTip
        else if (s.startedBy != 0) s.leases.get(s.startedBy) else Unknown
      // In this finite graph both edit commits descend from the default, but not from each other.
      val published = if (s.forgeTip == NoBranch) DefaultHead else s.forgeTip
      val fastForward = canFetch and s.contents != Dirty and s.localTip == DefaultHead and published != DefaultHead
      s' = { ...s, tree: Preparing, plannedLease: nextLease, routeReady: true,
        cloneTip: if (canFetch) s.forgeTip else s.cloneTip,
        localTip: if (fastForward or (s.tree == Missing and canFetch)) published
          else if (s.tree == Missing) DefaultHead else s.localTip,
        contents: if (fastForward) Unmerged else s.contents,
        violations: if (verified) s.violations else s.violations.union(Set("unverified start")) },
    },
  }
  action recordLease = all {
    s.tree == Preparing, s.plannedLease != Unknown,
    s' = { ...s, tree: Prepared, plannedLease: Unknown, leases: s.leases.set(s.worker, s.plannedLease) },
  }
  action open = all { s.tree == Prepared, s' = { ...s, tree: Opening, bound: true } }
  action openRefused = all { s.tree == Opening, s' = { ...s, tree: Preparing, bound: false } }
  action confirmOpen = all { s.tree == Opening, s' = { ...s, tree: Running, startedBy: s.worker } }
  action restart = s' = { ...s, bound: false, routeReady: false, plannedLease: Unknown,
    tree: if (s.tree == Prepared) Preparing else s.tree,
    tool: NoTool, requestBy: 0, requestConfirmed: false, sweepChecked: false }
  action adopt = all {
    s.tree == Running, not(s.bound), not(s.superseded), lease != Unknown, canConfirm,
    s' = { ...s, bound: true, routeReady: true },
  }
  // A pending open loses its bearer first; a request already holding a grant still sees the binding.
  action supersedePending = all {
    s.tree == Opening, not(s.superseded), s' = { ...s, superseded: true },
  }
  action stop = all {
    held, s.tree != Opening, s.tree != Closing,
    s' = { ...s, tree: Closing, bound: false, superseded: true },
  }
  action close = all {
    s.tree == Closing,
    s' = { ...s, tree: Parked, bound: false, plannedLease: Unknown, closedBy: s.worker, sweepChecked: false },
  }
  action nextWorker = all { s.worker == 1, s.closedBy == 1, s' = { ...s, worker: 2, superseded: false } }

  action edit = all {
    Set(Opening, Running).contains(s.tree), s.localTip != WorkerHead,
    s' = { ...s, localTip: WorkerHead, contents: if (s.contents == Dirty) Dirty else Unmerged },
  }
  action authorize(kind: GitTool): bool = all {
    s.bound, not(s.superseded), s.tool == NoTool,
    canConfirm or (not(FACTORY_RECHECKED) and s.routeReady),
    s' = { ...s, routeReady: true, tool: kind, requestBy: s.worker, requestConfirmed: canConfirm,
      pushResult: if (kind == Publishing) "none" else s.pushResult },
  }
  action authorizePublish = authorize(Publishing)
  action authorizeSync = authorize(Syncing)
  action blockRoute = all { s.routeReady, not(canConfirm), s' = { ...s, routeReady: false } }

  val callerIsBound = s.bound and s.requestBy == s.worker
  val nativeAdmitted = (not(WORKER_RECHECKED) or callerIsBound) and s.routeReady and s.pinsMatch
    and s.forgeOnline and keyAdmitsGit
  def toolViolations(accepted: bool): Set[str] = s.violations
    .union(if (accepted and not(s.requestConfirmed)) Set("unconfirmed Git") else Set())
    .union(if (accepted and not(callerIsBound)) Set("unbound Git") else Set())

  action finishSync = all {
    s.tool == Syncing,
    val accepted = nativeAdmitted and s.leases.get(s.requestBy) != Unknown
    s' = { ...s, tool: NoTool, requestBy: 0, requestConfirmed: false,
      cloneTip: if (accepted) s.forgeTip else s.cloneTip,
      leases: if (accepted) s.leases.set(s.requestBy, s.forgeTip) else s.leases,
      violations: toolViolations(accepted) },
  }
  action finishPublish = all {
    s.tool == Publishing,
    val leaseOfCaller = s.leases.get(s.requestBy)
    val expected = if (USES_WORKER_LEASE) leaseOfCaller else s.cloneTip
    val accepted = nativeAdmitted and expected != Unknown and expected == s.forgeTip
    val writes = accepted and s.localTip != s.forgeTip
    s' = { ...s, tool: NoTool, requestBy: 0, requestConfirmed: false,
      forgeTip: if (writes) s.localTip else s.forgeTip,
      leases: if (writes) s.leases.set(s.requestBy, s.localTip) else s.leases,
      pushResult: if (writes) "written" else if (accepted) "unchanged" else "refused",
      violations: toolViolations(accepted)
        .union(if (accepted and leaseOfCaller != s.forgeTip) Set("stale lease") else Set()) },
  }

  // Merged abstracts comparison against a verified default tip, including squash equivalence.
  action mergeWork = all {
    s.startedBy != 0, s.contents == Unmerged, s.localTip == DefaultHead or s.localTip == s.forgeTip,
    s' = { ...s, contents: Merged },
  }
  action leaveLeftovers = all { s.tree != Missing, s' = { ...s, contents: Dirty } }
  action inspectForSweep = all {
    s.tree == Parked, s.startedBy != 0, s.contents == Merged,
    not(VERIFIED_SWEEP) or canFetch,
    s' = { ...s, sweepChecked: true,
      violations: if (canFetch) s.violations else s.violations.union(Set("unverified sweep")) },
  }
  action removeWorktree = all {
    s.sweepChecked, s.tree != Missing,
    not(HOLDS_RECHECKED) or not(held),
    not(LEFTOVERS_RECHECKED) or s.contents == Merged,
    s' = { ...s, tree: Missing, startedBy: 0, bound: false, plannedLease: Unknown, sweepChecked: false,
      contents: Unmerged, cloneTip: Unknown, localTip: Unknown,
      violations: s.violations
        .union(if (held) Set("held Worktree removed") else Set())
        .union(if (s.contents != Merged) Set("Leftovers removed") else Set()) },
  }

  action step = any {
    flipFactoryLink, flipForgeLink, flipForgePin, offerKey, beginRegistration, installKey, registrationFailed,
    reconcileKey, loseAccess, restoreAccess, revokeKey,
    seedIssueBranch, moveForge, observeClone, prepare(false), prepare(true), recordLease, open, openRefused, confirmOpen,
    restart, adopt, supersedePending, stop, close, nextWorker, edit, forgeGetsWorkerHead,
    authorizeSync, authorizePublish, blockRoute, finishSync, finishPublish,
    mergeWork, leaveLeftovers, inspectForSweep, removeWorktree,
  }

  val GitRequiresFactoryConfirmation = not(s.violations.contains("unconfirmed Git"))
  val GitRequiresLiveBinding = not(s.violations.contains("unbound Git"))
  // r[verify adr-0017]
  val PublishUsesWorkerLease = not(s.violations.contains("stale lease"))
  val StartRequiresVerifiedHistory = not(s.violations.contains("unverified start"))
  val SweepRequiresVerifiedTip = not(s.violations.contains("unverified sweep"))
  val SweepPreservesHeldWorktree = not(s.violations.contains("held Worktree removed"))
  val SweepPreservesLeftovers = not(s.violations.contains("Leftovers removed"))

  val NeverRevokedWhileDisconnected = not(s.revokedOffline)
  val NeverPublished = s.pushResult != "written"

  // The replay holds Factory confirmation and the OS binding fixed, and compares real native Git effects.
  action leaseInit = s' = { ...readyWorktree, localTip: WorkerHead }
  action leaseStep = any {
    moveForge, forgeGetsWorkerHead, observeClone, authorizeSync, finishSync, authorizePublish, finishPublish, restart, adopt,
  }
}
