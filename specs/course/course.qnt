// An issue's Course through the default Pipeline `dev` (plan, development, review, mechanical merge). A Worker can advance only the visit
// of its own Role for which it is current. The Factory's merge Job has no Worker: a confirmed merge completes it, and its other outcomes
// return it to development or review. An Agent may say done from any Worker; a refused done changes nothing (mdbook/work/pipeline.md, ADR 0004).
// Triage's Worker stays the current Worker of its Role until the Course is complete, which closes the Workers of the issue, and its late done
// moves nothing either.
module course {
  // How many visits of Steps a trace may make: a bound on the exploration, not a rule of the Factory.
  pure val MAX = 6

  pure val MERGE = 3
  pure val END = 4

  // Mutation knobs: when false the Factory does not check the Role of the Step, or that the Worker is the current one, and the
  // invariant must fail.
  pure val ROLE_CHECKED = true
  pure val CURRENT_CHECKED = true
  pure val HEAD_CHECKED = true

  // Steps: 0 plan, 1 develop, 2 review, 3 merge. Worker Roles use the Step's number; 3 also names a hypothetical, unwanted merger Worker.
  // Outcomes: 0 planned, 1 done, 2 approved, 3 changes_requested, 4 merged, 5 return_to_development, 6 return_to_review.
  // The Worker of a visit is numbered by the visit: 0 for the first Step of the Course, and so on.
  pure def route(step: int, outcome: int): int =
    if (step == 0 and outcome == 0) 1
    else if (step == 1 and outcome == 1) 2
    else if (step == 2 and outcome == 2) MERGE
    else if (step == 2 and outcome == 3) 1
    else if (step == MERGE and outcome == 4) END
    else if (step == MERGE and outcome == 5) 1
    else if (step == MERGE and outcome == 6) 2
    else -1

  pure def workerOutcomes(step: int): Set[int] =
    if (step == 0) Set(0) else if (step == 1) Set(1) else if (step == 2) Set(2, 3) else Set()

  type State = {
    // Where the Course stands, and how many visits were marked done.
    at: int,
    visits: int,
    lastOutcome: int,
    mergedHead: int,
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

  def follow(st: State, target: int, outcome: int): State = {
    val moved = {
      ...st,
      at: target,
      visits: st.visits + 1,
      lastOutcome: outcome,
      backs: st.backs + (if (st.at == 2 and outcome == 3) 1 else 0),
    }
    if (target == END) { ...moved, c0: -1, c1: -1, c2: -1, c3: -1 }
    else if (target == MERGE) moved
    else withCur(moved, target, moved.visits)
  }

  def applyDone(st: State, role: int, w: int, outcome: int): State = {
    val target = route(st.at, outcome)
    val allowed = (not(ROLE_CHECKED) or role == st.at) and (not(CURRENT_CHECKED) or w == cur(st, role))
    if (st.at < MERGE and target != -1 and allowed) {
      val moved = follow(st, target, outcome)
      { ...moved, badMove: st.badMove or role != st.at or w != cur(st, role) }
    } else {
      st
    }
  }

  // Triage named the Pipeline: the Course stands at its first Step, whose Worker is placed.
  action init = s' = { at: 0, visits: 0, lastOutcome: -1, mergedHead: 0, c0: 0, c1: -1, c2: -1, c3: -1, badMove: false, backs: 0 }

  // The Worker of the Step the Course stands at says it is done, with one of the outcomes of the Step.
  action advance(outcome: int): bool = all {
    s.at < MERGE,
    s.visits < MAX,
    s' = applyDone(s, s.at, cur(s, s.at), outcome),
  }

  // The recorded Intent expects head 1; the Forge can report an unknown head (0) or another head (2).
  action mechanical(outcome: int, observed: int): bool = all {
    s.at == MERGE,
    s.visits < MAX,
    s' = if (outcome != 4) follow(s, route(MERGE, outcome), outcome)
         else if (not(HEAD_CHECKED) or observed == 1) {
           val moved = follow(s, END, outcome)
           { ...moved, mergedHead: observed }
         } else s,
  }

  // Any Agent says done as any Worker it ever was, with any outcome: most of these move nothing.
  action wild(role: int, w: int, outcome: int): bool = all {
    s.visits < MAX,
    s' = applyDone(s, role, w, outcome),
  }

  // Triage's Worker says done again with an outcome, or names the Pipeline once more (7).
  action lateTriage(outcome: int): bool = all { s.visits < MAX, outcome >= 0, outcome <= 7, s' = s }

  // The trace has made as many visits as the model explores: it stays as it is, which is not a deadlock.
  action stop: bool = all { s.visits >= MAX, s' = s }

  action step = any {
    nondet outcome = workerOutcomes(s.at).oneOf()
    advance(outcome),
    nondet outcome = 4.to(6).oneOf()
    nondet observed = 0.to(2).oneOf()
    mechanical(outcome, observed),
    nondet role = 0.to(3).oneOf()
    nondet w = 0.to(MAX).oneOf()
    nondet outcome = 0.to(6).oneOf()
    wild(role, w, outcome),
    nondet outcome = 0.to(7).oneOf()
    lateTriage(outcome),
    stop,
  }

  // Only the current Worker of the Role of the Step moves the Course.
  // r[verify adr-0004]
  val OnlyTheRightWorkerMoves = not(s.badMove)

  // A Worker Step has a current Worker for the visit under way; the mechanical Job has none.
  val AtHasItsWorker = s.at >= MERGE or cur(s, s.at) == s.visits
  val MergeHasNoWorker = s.c3 == -1

  // A completed Course has no current Worker.
  val CompletedHasNoWorker = s.at != END or 0.to(3).forall(r => cur(s, r) == -1)
  val CompletedHasConfirmedHead = s.at != END or s.mergedHead == 1

  // No Role has a current Worker from a visit that has not been made.
  val NoWorkerFromTheFuture = 0.to(3).forall(r => cur(s, r) <= s.visits)

  val NeverCompleted = not(s.at == END)
  val NeverSentBack = not(s.backs > 0)
  val NeverReturnedToDevelopment = s.lastOutcome != 5
  val NeverReturnedToReview = s.lastOutcome != 6
}
