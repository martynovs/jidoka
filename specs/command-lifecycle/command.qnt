// The Command lifecycle of ADR 0009 for one issue and Role: the Factory records a Command when it decides it, supersession voids the
// old Worker's unclaimed Commands, and an Outpost applies a Command only after the Factory grants a claim and dedupes by Command id.
//
// The model has the Factory's store, the Outpost's store, and the link between them as two sets: the claims asked for and the answers
// on the way. A crash of the Outpost loses both sets and keeps its store. Time is not modelled: every action is an interleaving.
module command {
  pure val NONE = "none"
  pure val WORKERS = Set("w1", "w2")

  // Mutation knobs for the checks that the invariants can fail: turn one off and `quint run` must find a violation.
  pure val CLAIM_CHECKED = true
  pure val CURRENT_CHECKED = true
  pure val DEDUPED = true
  pure val SEEN_CHECKED = true

  type Status = Offered | Claimed | Voided
  type Cmd = { worker: str, status: Status }
  type Answer = { id: int, worker: str, granted: bool }

  type State = {
    // The Factory's store.
    current: str,
    superseded: Set[str],
    cmds: int -> Cmd,
    nextId: int,
    // Ghosts: what the Factory did, kept so the invariants can look back.
    everGranted: Set[int],
    everVoided: Set[int],
    refusals: int,
    regrants: int,
    staleGrants: int,
    // The Outpost's store: what survives its crash.
    known: Set[int],
    applied: Set[int],
    // The supersessions the Outpost has learned and recorded in its own store.
    seen: Set[str],
    agents: Set[str],
    startLog: List[int],
    stopped: Set[str],
    // The link: lost with an Outpost's crash.
    asked: Set[int],
    answers: Set[Answer],
  }

  var s: State

  action init = s' = {
    current: NONE, superseded: Set(), cmds: Map(), nextId: 1,
    everGranted: Set(), everVoided: Set(), refusals: 0, regrants: 0, staleGrants: 0,
    known: Set(), applied: Set(), seen: Set(), agents: Set(), startLog: List(), stopped: Set(),
    asked: Set(), answers: Set(),
  }

  // ---- The Factory.

  // The first Worker of the issue and Role becomes current, with its start Command, in one transaction.
  action place(w: str): bool = all {
    s.current == NONE,
    not(s.superseded.contains(w)),
    s' = { ...s, current: w, cmds: s.cmds.put(s.nextId, { worker: w, status: Offered }), nextId: s.nextId + 1 },
  }

  // A replacement becomes current and voids the old Worker's unclaimed Commands, in one transaction.
  action supersede(w: str): bool = all {
    s.current != NONE,
    w != s.current,
    not(s.superseded.contains(w)),
    val old = s.current
    val voided = s.cmds.keys().filter(id => s.cmds.get(id).worker == old and s.cmds.get(id).status == Offered)
    s' = {
      ...s,
      current: w,
      superseded: s.superseded.union(Set(old)),
      cmds: s.cmds
        .keys()
        .fold(s.cmds, (m, id) => if (voided.contains(id)) m.put(id, { worker: old, status: Voided }) else m)
        .put(s.nextId, { worker: w, status: Offered }),
      nextId: s.nextId + 1,
      everVoided: s.everVoided.union(voided),
    },
  }

  // The current Worker is closed with no replacement: it is superseded and its unclaimed Commands are voided, in one transaction.
  action close: bool = all {
    s.current != NONE,
    val old = s.current
    val voided = s.cmds.keys().filter(id => s.cmds.get(id).worker == old and s.cmds.get(id).status == Offered)
    s' = {
      ...s,
      current: NONE,
      superseded: s.superseded.union(Set(old)),
      cmds: s.cmds
        .keys()
        .fold(s.cmds, (m, id) => if (voided.contains(id)) m.put(id, { worker: old, status: Voided }) else m),
      everVoided: s.everVoided.union(voided),
    },
  }

  // The claim is granted from the Factory's own store: the Command is not voided and its Worker is the current one. In this model a voided
  // Command always belongs to a Worker that is no longer current, so the second test refuses it too and no invariant tells them apart;
  // voiding is what a refusal's reason is read from.
  def grantable(st: State, id: int): bool = {
    val c = st.cmds.get(id)
    not(CLAIM_CHECKED) or ((not(CURRENT_CHECKED) or c.worker == st.current) and c.status != Voided)
  }

  action answerClaim(id: int): bool = all {
    s.asked.contains(id),
    s.cmds.keys().contains(id),
    if (grantable(s, id)) {
      val c = s.cmds.get(id)
      s' = {
        ...s,
        asked: s.asked.exclude(Set(id)),
        cmds: s.cmds.put(id, { worker: c.worker, status: Claimed }),
        everGranted: s.everGranted.union(Set(id)),
        regrants: if (c.status == Claimed) s.regrants + 1 else s.regrants,
        staleGrants: if (c.worker != s.current) s.staleGrants + 1 else s.staleGrants,
        answers: s.answers.union(Set({ id: id, worker: c.worker, granted: true })),
      }
    } else {
      s' = {
        ...s,
        asked: s.asked.exclude(Set(id)),
        refusals: s.refusals + 1,
        answers: s.answers.union(Set({ id: id, worker: s.cmds.get(id).worker, granted: false })),
      }
    },
  }

  // ---- The Outpost.

  // Read the Commands by cursor: afterwards it knows all of them. (Pages are not modelled.)
  action read: bool = s' = { ...s, known: s.known.union(s.cmds.keys()) }

  action ask(id: int): bool = all {
    s.known.contains(id),
    not(s.applied.contains(id)),
    s' = { ...s, asked: s.asked.union(Set(id)) },
  }

  // Apply a granted Command: the Agent starts and the Command id is recorded in one transaction, and a repeat starts nothing, nor does a
  // grant for a Worker that the Outpost has recorded as superseded.
  action applyGrant(a: Answer): bool = all {
    s.answers.contains(a),
    a.granted,
    if ((DEDUPED and s.applied.contains(a.id)) or (SEEN_CHECKED and s.seen.contains(a.worker))) {
      s' = { ...s, answers: s.answers.exclude(Set(a)) }
    } else {
      s' = {
        ...s,
        answers: s.answers.exclude(Set(a)),
        applied: s.applied.union(Set(a.id)),
        agents: s.agents.union(Set(a.worker)),
        startLog: s.startLog.append(a.id),
      }
    },
  }

  action takeRefusal(a: Answer): bool = all {
    s.answers.contains(a),
    not(a.granted),
    s' = { ...s, answers: s.answers.exclude(Set(a)) },
  }

  // The Outpost restarts: what was on the link is gone, its store and its Agents are not.
  action crash: bool = s' = { ...s, asked: Set(), answers: Set() }

  // The Outpost learns of the supersessions, records them in its own store and stops the Agents of those Workers. It applies a grant and
  // reconciles one at a time (`mdbook/events/recovery.md#command-claims`), so the three are one step here: with the stop and the record apart, a grant landing between
  // them would start an Agent for a Worker already recorded as superseded.
  action reconcile: bool = s' = {
    ...s,
    seen: s.seen.union(s.superseded),
    agents: s.agents.exclude(s.superseded),
    stopped: s.stopped.union(s.agents.intersect(s.superseded)),
  }

  action step = any {
    nondet w = WORKERS.oneOf()
    place(w),
    nondet w = WORKERS.oneOf()
    supersede(w),
    close,
    nondet id = s.asked.oneOf()
    answerClaim(id),
    read,
    nondet id = s.known.oneOf()
    ask(id),
    nondet a = s.answers.oneOf()
    applyGrant(a),
    nondet a = s.answers.oneOf()
    takeRefusal(a),
    crash,
    reconcile,
  }

  // ---- Invariants.

  // A Command is applied at most once, whatever the link did.
  val StartOnce = s.startLog.indices().forall(i => s.startLog.indices().forall(j => i == j or s.startLog[i] != s.startLog[j]))

  // A claim is never granted for a Command the Factory had voided.
  // r[verify adr-0009]
  val NoGrantOfVoided = s.everGranted.intersect(s.everVoided).size() == 0

  // A claim is granted only while its Worker is the current one: a grant that an Outpost asked for before a supersession and that
  // the Factory answers after it is refused. (A grant already on the link when the supersession happens may still land, and the
  // Outpost stops that Agent when it reconciles.)
  val NoStaleGrant = s.staleGrants == 0

  // Once the Outpost has recorded a supersession, no Agent runs for that Worker: a grant still on the link is not applied.
  val NoAgentForSeen = s.agents.intersect(s.seen).size() == 0

  // ---- Witnesses: each is false where the behaviour is reached, so `quint run --invariant` must find a violation.
  val NeverRefused = s.refusals == 0
  val NeverRegranted = s.regrants == 0
  val NeverStaleAgent = s.agents.intersect(s.superseded).size() == 0
  val NeverStopped = s.stopped.size() == 0
}
