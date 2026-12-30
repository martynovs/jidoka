// The Failures of a Factory (mdbook/events/failures.md): Events of one kind of fault on one subject join the one open Failure, a resolved Failure stays
// closed and a later Event starts another, and a Host, an Outpost or a Forge is resolved only when the Factory sees the cause clear.
module failure {
  // How many Failures a trace may open: a bound on the exploration, not a rule of the Factory.
  pure val MAX = 4

  // How many Events may report one Failure: a bound on the exploration too.
  pure val MAX_EVENTS = 3

  // Mutation knobs: turn one off and the invariants must fail.
  pure val JOINS = true
  pure val INFRA_CLEARED_ONLY = true

  // Subjects: h1/o1 and h1/o2 are Hosts of one name on two Outposts, w1 a Worker. A kind of fault is k1 or k2. `how` is none
  // while open, then cleared, replaced or closed.
  pure def isInfra(subject: str): bool = subject != "w1"

  type Failure = { kind: str, subject: str, events: int, open: bool, how: str }

  type State = { fs: int -> Failure, nextId: int }

  var s: State

  action init = s' = { fs: Map(), nextId: 1 }

  def openOf(st: State, kind: str, subject: str): Set[int] =
    st.fs.keys().filter(i => st.fs.get(i).open and st.fs.get(i).kind == kind and st.fs.get(i).subject == subject)

  // An Event of a fault: it joins the open Failure of that kind on that subject, or opens one.
  action report(kind: str, subject: str): bool = {
    val open = openOf(s, kind, subject)
    if (JOINS and open.size() > 0) {
      nondet i = open.oneOf()
      all {
        s.fs.get(i).events < MAX_EVENTS,
        s' = { ...s, fs: s.fs.put(i, { ...s.fs.get(i), events: s.fs.get(i).events + 1 }) },
      }
    } else all {
      s.nextId <= MAX,
      s' = { fs: s.fs.put(s.nextId, { kind: kind, subject: subject, events: 1, open: true, how: "none" }), nextId: s.nextId + 1 },
    }
  }

  action resolve(id: int, how: str): bool = all {
    s.fs.keys().contains(id),
    s.fs.get(id).open,
    not(INFRA_CLEARED_ONLY) or not(isInfra(s.fs.get(id).subject)) or how == "cleared",
    s' = { ...s, fs: s.fs.put(id, { ...s.fs.get(id), open: false, how: how }) },
  }

  // The trace has opened as many Failures as the model explores: it stays as it is, which is not a deadlock.
  action stop: bool = all { s.nextId > MAX, s' = s }

  action step = any {
    nondet kind = Set("k1", "k2").oneOf()
    nondet subject = Set("h1/o1", "h1/o2", "w1").oneOf()
    report(kind, subject),
    nondet id = s.fs.keys().oneOf()
    nondet how = Set("cleared", "replaced", "closed").oneOf()
    resolve(id, how),
    stop,
  }

  // However many Events report a fault, one Failure of a kind is open on a subject.
  val OneOpenFailurePerFault = s.fs.keys().forall(i =>
    not(s.fs.get(i).open) or openOf(s, s.fs.get(i).kind, s.fs.get(i).subject).size() == 1)

  // A Failure has at least the Event that opened it, and an open one is not yet resolved.
  val EveryFailureHasItsEventsAndItsOutcome = s.fs.keys().forall(i =>
    s.fs.get(i).events >= 1 and (s.fs.get(i).open == (s.fs.get(i).how == "none")))

  // A Host, an Outpost or a Forge is resolved by the cause clearing and by nothing else.
  val InfrastructureOnlyClears = s.fs.keys().forall(i =>
    not(isInfra(s.fs.get(i).subject)) or s.fs.get(i).open or s.fs.get(i).how == "cleared")

  // Witnesses: each is false where the behaviour is reached.
  val NeverJoined = s.fs.keys().forall(i => s.fs.get(i).events == 1)
  val NeverReopened = s.fs.keys().forall(i => s.fs.keys().forall(j =>
    i == j or s.fs.get(i).kind != s.fs.get(j).kind or s.fs.get(i).subject != s.fs.get(j).subject))
}
