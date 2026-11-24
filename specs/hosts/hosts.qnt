// A Host that fails (docs/events.md): the Outpost reports a fault of one Host, and the work of each Role is held to two thresholds counted from
// the fault. Past the fast one the Factory places no new work of that Role on the Host; past the slow one it starts a new Worker for each
// affected Worker of that Role on another Host that is not affected and has a slot free, and the old Worker is superseded. A Worker that
// has nowhere to go stays where it is. The capacity of a Host is its slots: a Worker holds one.
module hosts {
  // Bounds on the exploration, not rules of the Factory.
  pure val MAX_NOW = 5
  pure val HOSTS = Set(1, 2)
  pure val WORKERS = Set(1, 2, 3)
  pure val FASTS = Set(1, 2)
  pure val MAX_ID = 40

  // No Host.
  pure val NONE = 0

  // The first Host has two slots and the other one.
  pure def slotsOf(h: int): int = if (h == 1) 2 else 1

  // The Worker that takes the place of another: its id is the Factory's own.
  pure def replacementOf(w: int): int = w + 10

  // Mutation knobs: turn one off and the invariants must fail.
  pure val STOPS_PLACING = true
  pure val RESPECTS_SLOTS = true
  pure val REPLACES = true
  pure val WAITS_FOR_SLOW = true
  pure val ONLY_AFFECTED = true
  pure val AVOIDS_AFFECTED_HOSTS = true

  // Where a Worker is, and the two thresholds of its Role, in ticks after a fault: the fast one is no later than the slow one.
  type Placed = { host: int, fast: int, slow: int }

  type State = {
    // The Hosts that have a fault, and the tick it began at: a Host with none is not here.
    faulty: int -> int,
    // The current Workers.
    workers: int -> Placed,
    now: int,
    // The Workers that have been placed, so that an id is placed once.
    ever: Set[int],
    // Ghosts: the Workers placed on a Host past the fast threshold, those replaced before the slow one, those replaced though their Host is not
    // affected, those replaced onto a Host that is affected or full, those that took another's place, and those whose placement was refused.
    late: Set[int],
    early: Set[int],
    needless: Set[int],
    misplaced: Set[int],
    moved: Set[int],
    refused: Set[int],
    // The last step was a look, and the Factory has looked since the clock last ticked: it looks at least once between two ticks.
    fresh: bool,
    looked: bool,
  }

  var s: State

  action init = s' = {
    faulty: Map(), workers: Map(), now: 0, ever: Set(), late: Set(), early: Set(), needless: Set(), misplaced: Set(), moved: Set(),
    refused: Set(), fresh: false, looked: false,
  }

  def affected(st: State, h: int): bool = st.faulty.keys().contains(h)

  // Ticks since the fault of a Host: nothing for one that has none.
  def age(st: State, h: int): int = if (st.faulty.keys().contains(h)) st.now - st.faulty.get(h) else 0

  def onHost(st: State, h: int): int = st.workers.keys().filter(w => st.workers.get(w).host == h).size()

  def room(st: State, h: int): bool = onHost(st, h) < slotsOf(h)

  // What the rules say: a Host takes new work of a Role until its fault is older than the Role's fast threshold, while it has a slot free.
  def open(st: State, h: int, fast: int): bool = or { not(affected(st, h)), age(st, h) <= fast }

  // What a Factory with the knobs does.
  def takes(st: State, h: int, fast: int): bool = and {
    not(STOPS_PLACING) or open(st, h, fast),
    not(RESPECTS_SLOTS) or room(st, h),
  }

  // A Worker is due to be replaced when its Host has a fault older than the slow threshold of its Role.
  def due(st: State, w: int): bool = {
    val x = st.workers.get(w)
    and { affected(st, x.host), age(st, x.host) > x.slow }
  }

  // The Hosts a Worker can be replaced on by the rules: not its own, not affected, with a slot free.
  def targetsBy(st: State, w: int): Set[int] = HOSTS.filter(h => and { h != st.workers.get(w).host, not(affected(st, h)), room(st, h) })

  // What the sweep takes as due, and as a Host to go to, with the knobs.
  def dueSwept(st: State, w: int): bool = {
    val x = st.workers.get(w)
    val threshold = if (WAITS_FOR_SLOW) x.slow else x.fast
    and { REPLACES, if (ONLY_AFFECTED) and { affected(st, x.host), age(st, x.host) > threshold } else true }
  }

  def targetsSwept(st: State, w: int): Set[int] = HOSTS.filter(h => and {
    h != st.workers.get(w).host,
    not(AVOIDS_AFFECTED_HOSTS) or not(affected(st, h)),
    not(RESPECTS_SLOTS) or room(st, h),
  })

  // The Host with the lowest number, or none.
  pure def lowest(hs: Set[int]): int = hs.fold(NONE, (m, h) => if (or { m == NONE, h < m }) h else m)

  // The look at one Worker: if it is due and has somewhere to go, a new Worker takes its place there.
  def replaceOne(st: State, w: int): State = {
    if (not(st.workers.keys().contains(w))) st
    else if (not(dueSwept(st, w))) st
    else {
      val x = st.workers.get(w)
      val h = lowest(targetsSwept(st, w))
      if (h == NONE) st
      else {
        val n = replacementOf(w)
        {
          ...st,
          workers: st.workers.keys().exclude(Set(w)).mapBy(k => st.workers.get(k)).put(n, { host: h, fast: x.fast, slow: x.slow }),
          moved: st.moved.union(Set(n)),
          early: if (age(st, x.host) > x.slow) st.early else st.early.union(Set(n)),
          needless: if (affected(st, x.host)) st.needless else st.needless.union(Set(n)),
          misplaced: if (and { not(affected(st, h)), room(st, h) }) st.misplaced else st.misplaced.union(Set(n)),
        }
      }
    }
  }

  // A Worker is placed on a Host, if the Host takes new work of its Role; if not, the placement is refused and nothing changes.
  action place(w: int, h: int, fast: int, slow: int): bool = all {
    not(s.ever.contains(w)),
    if (takes(s, h, fast)) {
      s' = {
        ...s,
        workers: s.workers.put(w, { host: h, fast: fast, slow: slow }),
        ever: s.ever.union(Set(w)),
        late: if (open(s, h, fast)) s.late else s.late.union(Set(w)),
        fresh: false,
      }
    } else {
      s' = { ...s, refused: s.refused.union(Set(w)), fresh: false }
    },
  }

  // The Worker is done, or its issue is closed.
  action close(w: int): bool = all {
    s.workers.keys().contains(w),
    s' = { ...s, workers: s.workers.keys().exclude(Set(w)).mapBy(k => s.workers.get(k)), fresh: false },
  }

  // The Outpost reports a fault of a Host, or that the cause has cleared.
  action fault(h: int): bool = all {
    not(affected(s, h)),
    s' = { ...s, faulty: s.faulty.put(h, s.now), fresh: false },
  }

  action clear(h: int): bool = all {
    affected(s, h),
    s' = { ...s, faulty: s.faulty.keys().exclude(Set(h)).mapBy(k => s.faulty.get(k)), fresh: false },
  }

  action tick: bool = all { s.now < MAX_NOW, s.looked, s' = { ...s, now: s.now + 1, fresh: false, looked: false } }

  // The Factory looks at the Workers in the order of their ids, each once.
  action sweep: bool = {
    val after = range(1, MAX_ID + 1).foldl(s, (acc, w) => replaceOne(acc, w))
    s' = { ...after, fresh: true, looked: true }
  }

  // Every explored trace ends as it is, which is not a deadlock.
  action stop: bool = all { s.now >= MAX_NOW, s.looked, s' = s }

  action step = any {
    nondet w = WORKERS.oneOf()
    nondet h = HOSTS.oneOf()
    nondet fast = FASTS.oneOf()
    nondet slow = Set(fast, fast + 1).oneOf()
    place(w, h, fast, slow),
    nondet w = WORKERS.union(Set(11, 12, 13)).oneOf()
    close(w),
    nondet h = HOSTS.oneOf()
    fault(h),
    nondet h = HOSTS.oneOf()
    clear(h),
    tick,
    sweep,
    stop,
  }

  // A Host has no more Workers than slots.
  val SlotsAreNotExceeded = HOSTS.forall(h => onHost(s, h) <= slotsOf(h))

  // No new work of a Role is placed on a Host past the fast threshold of the Role...
  val NoNewWorkPastTheFastThreshold = s.late.size() == 0

  // ...no Worker is replaced before the slow threshold of its Role...
  val NoReplacementBeforeTheSlowThreshold = s.early.size() == 0

  // ...none that is on a Host that has no fault...
  val OnlyAffectedHostsAreLeft = s.needless.size() == 0

  // ...none onto a Host that is affected or full...
  val ReplacementsGoToHostsWithRoom = s.misplaced.size() == 0

  // ...and after a look every Worker past the slow threshold has been replaced, unless no Host is left to take it.
  val EveryWorkerPastTheSlowThresholdIsMovedOrHasNowhereToGo =
    not(s.fresh) or s.workers.keys().forall(w => or { not(due(s, w)), targetsBy(s, w).size() == 0 })

  // Witnesses: each is false where the behaviour is reached.
  val NeverMoved = s.moved.size() == 0
  val NeverAffected = s.faulty.keys().size() == 0
  val NeverRefused = s.refused.size() == 0
  val NeverStuck = not(s.fresh) or s.workers.keys().forall(w => not(due(s, w)))
}
