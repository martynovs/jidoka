// Outpost Run watchdogs and LLM-provider fault hygiene (mdbook/events/failures.md#responses-by-failure-kind):
// - Per-Run generation ids drop late signals from prior Runs.
// - First consecutive context_overflow opens a fresh Session once and redelivers unread Inbox Messages; a second consecutive overflow opens a Failure.
// - Strict typed LLM-provider Causes: provider_auth_failed opens a Failure with zero restarts; provider_outage backs off without consuming the Role's restart limit; provider_refusal stops retrying after 3 identical normalized 400s.
// - A tracked wrq job pauses the per-inference watchdog while running.
module run_watchdogs {
  pure val MAX_STEPS = 12
  pure val RESTART_LIMIT = 2
  pure val REFUSAL_LIMIT = 3

  // Mutation knobs: turn one off and the invariants must fail.
  pure val CHECK_GEN = true
  pure val ONE_SHOT_RENEWAL = true
  pure val AUTH_NO_RESTART = true
  pure val OUTAGE_FREE_BACKOFF = true
  pure val REFUSAL_CAP = true
  pure val WRQ_PAUSES_WATCHDOG = true

  type State = {
    // Current Run generation id and Session number.
    gen: int,
    session: int,
    // Consecutive context_overflow count and consecutive identical 400 refusal count.
    overflows: int,
    refusals: int,
    // Mechanical restarts consumed against the Role's limit.
    restarts: int,
    // Unread Inbox Messages held and whether they were redelivered on renewal.
    unread: int,
    redelivered: int,
    // Whether a tracked wrq job is currently running.
    inWrq: bool,
    // Open Failure Cause ("none", "context_overflow", "provider_auth_failed", "provider_refusal", "restarts_exhausted").
    failure: str,
    // Ghosts for invariants and witnesses.
    lateMutated: bool,
    authRestarted: bool,
    outageBurnedRestart: bool,
    watchdogFiredInWrq: bool,
    renewed: int,
    outageBackoffs: int,
    refusalFailures: int,
    watchdogCuts: int,
    lateIgnored: int,
    steps: int,
  }

  var s: State

  action init = s' = {
    gen: 1, session: 1, overflows: 0, refusals: 0, restarts: 0,
    unread: 1, redelivered: 0, inWrq: false, failure: "none",
    lateMutated: false, authRestarted: false, outageBurnedRestart: false,
    watchdogFiredInWrq: false, renewed: 0, outageBackoffs: 0,
    refusalFailures: 0, watchdogCuts: 0, lateIgnored: 0, steps: 0,
  }

  // A normal working turn from generation `g`: resets consecutive overflow and refusal streaks.
  action working(g: int): bool = all {
    s.steps < MAX_STEPS,
    s.failure == "none",
    if (CHECK_GEN and g != s.gen) {
      s' = { ...s, lateIgnored: s.lateIgnored + 1, steps: s.steps + 1 }
    } else {
      s' = {
        ...s,
        overflows: 0,
        refusals: 0,
        lateMutated: s.lateMutated or g != s.gen,
        steps: s.steps + 1,
      }
    },
  }

  // Context overflow on the current Run: first consecutive occurrence renews Session once; second opens Failure.
  action contextOverflow: bool = all {
    s.steps < MAX_STEPS,
    s.failure == "none",
    val nextOverflows = s.overflows + 1
    if (nextOverflows == 1 or not(ONE_SHOT_RENEWAL)) {
      s' = {
        ...s,
        gen: s.gen + 1,
        session: s.session + 1,
        overflows: nextOverflows,
        redelivered: s.redelivered + s.unread,
        renewed: s.renewed + 1,
        steps: s.steps + 1,
      }
    } else {
      s' = {
        ...s,
        overflows: nextOverflows,
        failure: "context_overflow",
        steps: s.steps + 1,
      }
    },
  }

  // Strict HTTP 401/403 / machine auth code: opens Failure immediately with zero restarts.
  action providerAuthFailed: bool = all {
    s.steps < MAX_STEPS,
    s.failure == "none",
    if (AUTH_NO_RESTART) {
      s' = { ...s, failure: "provider_auth_failed", steps: s.steps + 1 }
    } else {
      s' = {
        ...s,
        gen: s.gen + 1,
        restarts: s.restarts + 1,
        authRestarted: true,
        steps: s.steps + 1,
      }
    },
  }

  // Transient 429/5xx provider outage: backs off without burning the Role's restart limit.
  action providerOutage: bool = all {
    s.steps < MAX_STEPS,
    s.failure == "none",
    if (OUTAGE_FREE_BACKOFF) {
      s' = { ...s, outageBackoffs: s.outageBackoffs + 1, steps: s.steps + 1 }
    } else {
      s' = {
        ...s,
        restarts: s.restarts + 1,
        outageBurnedRestart: true,
        outageBackoffs: s.outageBackoffs + 1,
        steps: s.steps + 1,
      }
    },
  }

  // Identical normalized HTTP 400 refusal: stops retrying and opens Failure at REFUSAL_LIMIT.
  action providerRefusal: bool = all {
    s.steps < MAX_STEPS,
    s.failure == "none",
    val nextRefusals = s.refusals + 1
    if (REFUSAL_CAP and nextRefusals >= REFUSAL_LIMIT) {
      s' = {
        ...s,
        refusals: nextRefusals,
        failure: "provider_refusal",
        refusalFailures: s.refusalFailures + 1,
        steps: s.steps + 1,
      }
    } else {
      s' = { ...s, refusals: nextRefusals, steps: s.steps + 1 }
    },
  }

  // Tracked wrq job starts or finishes.
  action setWrq(busy: bool): bool = all {
    s.steps < MAX_STEPS,
    s.failure == "none",
    s.inWrq != busy,
    s' = { ...s, inWrq: busy, steps: s.steps + 1 },
  }

  // Per-inference watchdog cuts a hung LLM turn (paused while inWrq).
  action inferenceTimeout: bool = all {
    s.steps < MAX_STEPS,
    s.failure == "none",
    not(WRQ_PAUSES_WATCHDOG) or not(s.inWrq),
    if (s.restarts < RESTART_LIMIT) {
      s' = {
        ...s,
        gen: s.gen + 1,
        restarts: s.restarts + 1,
        watchdogCuts: s.watchdogCuts + 1,
        watchdogFiredInWrq: s.watchdogFiredInWrq or s.inWrq,
        steps: s.steps + 1,
      }
    } else {
      s' = {
        ...s,
        failure: "restarts_exhausted",
        watchdogFiredInWrq: s.watchdogFiredInWrq or s.inWrq,
        steps: s.steps + 1,
      }
    },
  }

  action stop: bool = all { or { s.steps >= MAX_STEPS, s.failure != "none" }, s' = s }

  action step = any {
    nondet g = Set(s.gen, if (s.gen > 1) s.gen - 1 else 1).oneOf()
    working(g),
    contextOverflow,
    providerAuthFailed,
    providerOutage,
    providerRefusal,
    nondet busy = Set(true, false).oneOf()
    setWrq(busy),
    inferenceTimeout,
    stop,
  }

  // Late signals from a prior Run generation never mutate current Run state.
  val LateSignalsNeverMutate = not(s.lateMutated)

  // A second consecutive context_overflow always opens a Failure instead of renewing again.
  val ConsecutiveOverflowOpensFailure = s.overflows <= 1 or s.failure == "context_overflow"

  // provider_auth_failed never triggers a mechanical restart.
  val AuthFailureNeverRestarts = not(s.authRestarted)

  // Transient provider outages never consume the Role's restart budget.
  val OutageNeverBurnsRestarts = not(s.outageBurnedRestart)

  // Three consecutive identical normalized 400 refusals always open provider_refusal.
  val RefusalStopsAtLimit = s.refusals < REFUSAL_LIMIT or s.failure == "provider_refusal"

  // The per-inference watchdog never fires while a tracked wrq job is running.
  val WatchdogPausedDuringWrq = not(s.watchdogFiredInWrq)

  // Witnesses: each is false where the behaviour is reached.
  val NeverRenewed = s.renewed == 0
  val NeverOverflowFailed = s.failure != "context_overflow"
  val NeverAuthFailed = s.failure != "provider_auth_failed"
  val NeverOutageBackedOff = s.outageBackoffs == 0
  val NeverRefusalFailed = s.refusalFailures == 0
  val NeverIgnoredLate = s.lateIgnored == 0
  val NeverWatchdogCut = s.watchdogCuts == 0
}
