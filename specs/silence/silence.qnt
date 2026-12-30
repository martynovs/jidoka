// An Agent that stops working (mdbook/events/recovery.md#an-agent-that-stops-working): the Factory is the only detector. A Worker that no Event has shown working for longer than its
// limit is silent, unless it is within the wait timeout of a Decision request, has a Failure of its own, or the link to its Outpost is itself
// quiet, which is the Outpost's Failure and not the Worker's. A sweep opens a Failure for each silent Worker; a Failure ends when its Worker is
// heard again, replaced or closed, and not because the Worker is waiting, has another Failure or the link went quiet, which only stop a new one.
module silence {
  // Bounds on the exploration, not rules of the Factory.
  pure val MAX_NOW = 6
  pure val WORKERS = Set("w1", "w2")

  // A Worker is silent when more than its limit of ticks has passed since it was last heard: its Role says the limit, which is 1 or 2 here.
  pure val LIMITS = Set(1, 2)

  // A Decision request makes the Worker not silent until WAIT ticks have passed; a Worker that said it is done is not silent again.
  pure val WAIT = 3
  pure val FOREVER = 1000

  // Mutation knobs: turn one off and the invariants must fail.
  pure val DETECTS = true
  pure val EXEMPT_WAITING = true
  pure val EXEMPT_FAULTY = true
  pure val EXEMPT_LINK = true
  pure val EXEMPT_WRQ = true
  pure val CLEARS_WHEN_HEARD = true

  type Watched = { heard: int, waitingUntil: int, faulty: bool, wrqBusy: bool, limit: int }

  type State = {
    workers: str -> Watched,
    // The Workers that have an open Failure of silence.
    open: Set[str],
    // The link to the Outpost has been quiet.
    linkQuiet: bool,
    now: int,
    // Ghosts: the Workers heard since the last sweep, the Failures the last sweep opened, and whether the last step was a sweep.
    heardSince: Set[str],
    justOpened: Set[str],
    heardBeforeSweep: Set[str],
    fresh: bool,
    // The Factory has looked since the clock last ticked: it looks at least once between two ticks, as it looks every second against limits of minutes.
    looked: bool,
  }

  var s: State

  action init = s' = { workers: Map(), open: Set(), linkQuiet: false, now: 0, heardSince: Set(), justOpened: Set(), heardBeforeSweep: Set(), fresh: false, looked: false }

  // What the rules say is silent, whatever the knobs.
  def silentBy(st: State, w: str): bool = {
    val x = st.workers.get(w)
    and {
      st.now - x.heard > x.limit,
      st.now > x.waitingUntil,
      not(x.faulty),
      not(x.wrqBusy),
      not(st.linkQuiet),
    }
  }

  // What the sweep treats as silent: the rules with the knobs.
  def silentSwept(st: State, w: str): bool = {
    val x = st.workers.get(w)
    and {
      st.now - x.heard > x.limit,
      not(EXEMPT_WAITING) or st.now > x.waitingUntil,
      not(EXEMPT_FAULTY) or not(x.faulty),
      not(EXEMPT_WRQ) or not(x.wrqBusy),
      not(EXEMPT_LINK) or not(st.linkQuiet),
    }
  }

  // A Worker becomes the current one for its Role, which says how long it may go unheard, and is heard at that moment.
  action place(w: str, limit: int): bool = all {
    not(s.workers.keys().contains(w)),
    s' = { ...s, workers: s.workers.put(w, { heard: s.now, waitingUntil: 0, faulty: false, wrqBusy: false, limit: limit }), fresh: false },
  }

  // An Event shows the Worker working.
  action hear(w: str): bool = all {
    s.workers.keys().contains(w),
    s' = {
      ...s,
      workers: s.workers.put(w, { ...s.workers.get(w), heard: s.now }),
      heardSince: s.heardSince.union(Set(w)),
      fresh: false,
    },
  }

  // The Worker asked for a decision: it is heard, and not silent while it waits.
  action ask(w: str): bool = all {
    s.workers.keys().contains(w),
    s' = {
      ...s,
      workers: s.workers.put(w, { ...s.workers.get(w), heard: s.now, waitingUntil: s.now + WAIT }),
      heardSince: s.heardSince.union(Set(w)),
      fresh: false,
    },
  }

  // The Worker said its Step is done: it is heard, and not silent again.
  action finish(w: str): bool = all {
    s.workers.keys().contains(w),
    s' = {
      ...s,
      workers: s.workers.put(w, { ...s.workers.get(w), heard: s.now, waitingUntil: FOREVER }),
      heardSince: s.heardSince.union(Set(w)),
      fresh: false,
    },
  }

  // The Worker is replaced or its issue is closed.
  action close(w: str): bool = all {
    s.workers.keys().contains(w),
    s' = {
      ...s,
      workers: s.workers.keys().exclude(Set(w)).mapBy(k => s.workers.get(k)),
      open: s.open.exclude(Set(w)),
      heardSince: s.heardSince.exclude(Set(w)),
      justOpened: s.justOpened.exclude(Set(w)),
      heardBeforeSweep: s.heardBeforeSweep.exclude(Set(w)),
      fresh: false,
    },
  }

  // The Worker has a Failure of its own (its Agent could not be started), or has not any more.
  action fault(w: str, faulty: bool): bool = all {
    s.workers.keys().contains(w),
    s' = { ...s, workers: s.workers.put(w, { ...s.workers.get(w), faulty: faulty }), fresh: false },
  }

  // A tracked wrq job starts or finishes for the Worker: while running, it is waiting on wrq and not silent.
  action wrq(w: str, busy: bool): bool = all {
    s.workers.keys().contains(w),
    s' = { ...s, workers: s.workers.put(w, { ...s.workers.get(w), wrqBusy: busy }), fresh: false },
  }

  action link(quiet: bool): bool = s' = { ...s, linkQuiet: quiet, fresh: false }

  action tick: bool = all { s.now < MAX_NOW, s.looked, s' = { ...s, now: s.now + 1, fresh: false, looked: false } }

  // The Factory looks: every Worker that is silent has a Failure. A Failure ends when its Worker was heard within its limit, and only then.
  action sweep: bool = {
    val silent = s.workers.keys().filter(w => silentSwept(s, w))
    val kept = s.open.filter(w => not(CLEARS_WHEN_HEARD) or s.now - s.workers.get(w).heard > s.workers.get(w).limit)
    s' = {
      ...s,
      open: if (DETECTS) kept.union(silent) else kept,
      justOpened: if (DETECTS) silent.exclude(kept) else Set(),
      heardSince: Set(),
      heardBeforeSweep: s.heardSince,
      fresh: true,
      looked: true,
    }
  }

  // Every explored trace ends as it is, which is not a deadlock.
  action stop: bool = all { s.now >= MAX_NOW, s.looked, s' = s }

  action step = any {
    nondet w = WORKERS.oneOf()
    nondet limit = LIMITS.oneOf()
    place(w, limit),
    nondet w = WORKERS.oneOf()
    hear(w),
    nondet w = WORKERS.oneOf()
    ask(w),
    nondet w = WORKERS.oneOf()
    finish(w),
    nondet w = WORKERS.oneOf()
    close(w),
    nondet w = WORKERS.oneOf()
    nondet faulty = Set(true, false).oneOf()
    fault(w, faulty),
    nondet w = WORKERS.oneOf()
    nondet busy = Set(true, false).oneOf()
    wrq(w, busy),
    nondet quiet = Set(true, false).oneOf()
    link(quiet),
    tick,
    sweep,
    stop,
  }

  // Only Workers that are current have a Failure of silence.
  val OnlyLiveWorkersAreOpen = s.open.forall(w => s.workers.keys().contains(w))

  // After a look, a Worker that was heard since the one before has no Failure of silence.
  val NoFailureForAWorkerHeardSinceTheSweep = not(s.fresh) or s.open.intersect(s.heardBeforeSweep).size() == 0

  // After a look, every Worker that is silent has a Failure.
  val EverySilentWorkerHasAFailure = not(s.fresh) or s.workers.keys().forall(w => not(silentBy(s, w)) or s.open.contains(w))

  // The Failures a look opens are of Workers that have been quiet for longer than their limit...
  val OnlySilentWorkersGetAFailure = not(s.fresh) or s.justOpened.forall(w => s.now - s.workers.get(w).heard > s.workers.get(w).limit)

  // ...that are not waiting for the answer to a Decision request or done...
  val NoNewFailureWhileWaiting = not(s.fresh) or s.justOpened.forall(w => s.now > s.workers.get(w).waitingUntil)

  // ...that have no Failure of their own...
  val NoNewFailureForAFaultyWorker = not(s.fresh) or s.justOpened.forall(w => not(s.workers.get(w).faulty))

  // ...that are not waiting on a tracked wrq job...
  val NoNewFailureWhileInWrq = not(s.fresh) or s.justOpened.forall(w => not(s.workers.get(w).wrqBusy))

  // ...and none while the link to the Outpost is quiet, which is a Failure of the Outpost.
  val NoNewFailureWhileTheLinkIsQuiet = not(s.fresh) or not(s.linkQuiet) or s.justOpened.size() == 0

  // Witnesses: each is false where the behaviour is reached.
  val NeverOpened = s.open.size() == 0
  val NeverWaited = s.workers.keys().forall(w => s.workers.get(w).waitingUntil == 0)
  val NeverFinished = s.workers.keys().forall(w => s.workers.get(w).waitingUntil != FOREVER)
  val NeverInWrq = s.workers.keys().forall(w => not(s.workers.get(w).wrqBusy))
}
