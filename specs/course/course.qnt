// An issue's Course through the default Pipeline `dev` (plan, then development and review as often as review sends the work back, then
// merge) as the Factory drives it: only an explicit done of the current Worker of the Role of the Step the Course stands at moves it,
// along the route of its outcome, and the Worker of the next Step is made the current one of its Role (docs/work.md, ADR 0004).
// An Agent may say done at any time, with any outcome, from any Worker it ever was: what does not move the Course changes nothing.
// Triage's Worker stays the current Worker of its Role until the Course is complete, which closes the Workers of the issue, and its late done
// moves nothing either.
module course {
  // How many visits of Steps a trace may make: a bound on the exploration, not a rule of the Factory.
  pure val MAX = 6

  // The Course is complete.
  pure val END = 4

  // Mutation knobs: when false the Factory does not check the Role of the Step, or that the Worker is the current one, and the
  // invariant must fail.
  pure val ROLE_CHECKED = true
  pure val CURRENT_CHECKED = true

  // Steps: 0 plan, 1 develop, 2 review, 3 merge. The Role of a Step is the Step's number (planner, developer, reviewer, merger).
  // Outcomes are named once for the whole Pipeline: 0 planned, 1 done, 2 approved, 3 changes requested, 4 merged. A Step has only its own.
  // The Worker of a visit is numbered by the visit: 0 for the first Step of the Course, and so on.
  pure def route(step: int, outcome: int): int =
    if (step == 0 and outcome == 0) 1
    else if (step == 1 and outcome == 1) 2
    else if (step == 2 and outcome == 2) 3
    else if (step == 2 and outcome == 3) 1
    else if (step == 3 and outcome == 4) END
    else -1

  // The outcomes a Step has.
  pure def outcomesOf(step: int): Set[int] =
    if (step == 0) Set(0) else if (step == 1) Set(1) else if (step == 2) Set(2, 3) else if (step == 3) Set(4) else Set()

  type State = {
    // Where the Course stands, and how many visits were marked done.
    at: int,
    visits: int,
    // The current Worker of each Role, or -1 for none.
    c0: int,
    c1: int,
    c2: int,
    c3: int,
    // Ghost: a done moved the Course although it was not the current Worker of the Role of the Step; and how often review sent work back.
    badMove: bool,
    backs: int,
  }

  var s: State

  def cur(st: State, role: int): int =
    if (role == 0) st.c0 else if (role == 1) st.c1 else if (role == 2) st.c2 else st.c3

  def withCur(st: State, role: int, w: int): State =
    if (role == 0) { ...st, c0: w }
    else if (role == 1) { ...st, c1: w }
    else if (role == 2) { ...st, c2: w }
    else { ...st, c3: w }

  // What the Factory does with a done of the Worker `w` of the Role `role` with `outcome`: it moves the Course, or changes nothing.
  def applyDone(st: State, role: int, w: int, outcome: int): State = {
    val target = route(st.at, outcome)
    val allowed = (not(ROLE_CHECKED) or role == st.at) and (not(CURRENT_CHECKED) or w == cur(st, role))
    if (st.at != END and target != -1 and allowed) {
      val moved = {
        ...st,
        at: target,
        visits: st.visits + 1,
        badMove: st.badMove or role != st.at or w != cur(st, role),
        backs: st.backs + (if (st.at == 2 and outcome == 3) 1 else 0),
      }
      // The end of the Course closes the current Worker of every Role.
      if (target == END) { ...moved, c0: -1, c1: -1, c2: -1, c3: -1 } else withCur(moved, target, st.visits + 1)
    } else {
      st
    }
  }

  // Triage named the Pipeline: the Course stands at its first Step, whose Worker is placed.
  action init = s' = { at: 0, visits: 0, c0: 0, c1: -1, c2: -1, c3: -1, badMove: false, backs: 0 }

  // The Worker of the Step the Course stands at says it is done, with one of the outcomes of the Step.
  action advance(outcome: int): bool = all {
    s.at != END,
    s.visits < MAX,
    s' = applyDone(s, s.at, cur(s, s.at), outcome),
  }

  // Any Agent says done as any Worker it ever was, with any outcome: most of these move nothing.
  action wild(role: int, w: int, outcome: int): bool = all {
    s.visits < MAX,
    s' = applyDone(s, role, w, outcome),
  }

  // Triage's Worker says done again, with any of the outcomes, or naming the Pipeline once more (5): the Course does not move.
  action lateTriage(outcome: int): bool = all { s.visits < MAX, outcome >= 0, outcome <= 5, s' = s }

  // The trace has made as many visits as the model explores: it stays as it is, which is not a deadlock.
  action stop: bool = all { s.visits >= MAX, s' = s }

  action step = any {
    nondet outcome = outcomesOf(s.at).oneOf()
    advance(outcome),
    nondet role = 0.to(3).oneOf()
    nondet w = 0.to(MAX).oneOf()
    nondet outcome = 0.to(4).oneOf()
    wild(role, w, outcome),
    nondet outcome = 0.to(5).oneOf()
    lateTriage(outcome),
    stop,
  }

  // Only the current Worker of the Role of the Step moves the Course.
  val OnlyTheRightWorkerMoves = not(s.badMove)

  // The Step a Course stands at has its Worker, the current one of its Role, numbered by the visit under way.
  val AtHasItsWorker = s.at == END or cur(s, s.at) == s.visits

  // A completed Course has no current Worker.
  val CompletedHasNoWorker = s.at != END or 0.to(3).forall(r => cur(s, r) == -1)

  // No Role has a current Worker from a visit that has not been made.
  val NoWorkerFromTheFuture = 0.to(3).forall(r => cur(s, r) <= s.visits)

  // Witnesses: a Course is completed, and review sends the work back.
  val NeverCompleted = not(s.at == END)
  val NeverSentBack = not(s.backs > 0)
}
