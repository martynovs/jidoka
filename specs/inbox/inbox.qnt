// The Messages of a Project and the Inboxes they are delivered to (docs/events.md): a Decision request goes to the Coordinator's Inbox, which
// answers it or escalates it to the human Inbox with the request attached; the first reply closes a Message. The answer to a Decision request
// that an Agent sent is delivered to the Agent's Inbox. A Notice, a Reply and an Alert need no answer and are never open; the Alerts of a
// Failure that is resolved hide, read or not.
module inbox {
  // How many Messages a trace may make: a bound on the exploration, not a rule of the Factory.
  pure val MAX = 4

  // Mutation knobs: turn one off and the invariants must fail.
  pure val ESCALATION_CLOSES_REQUEST = true
  pure val COORDINATOR_RESTRICTED = true
  pure val PERSON_AFTER_ESCALATION = true
  pure val DELIVERS = true
  pure val HIDES = true

  // kind: request, escalation, handoff, notice, reply, alert. inbox: coord, human, agent, outpost. from: agent or machine for a request, else
  // none. refers is 0 for none, and so is failure for a Message that is no Alert. by is none until the first reply: coord or person.
  type Msg = { kind: str, inbox: str, from: str, refers: int, failure: int, hidden: bool, open: bool, by: str }

  // `resolved` are the Failures that are over: nothing else is sent about them.
  type State = { msgs: int -> Msg, nextId: int, resolved: Set[int] }

  var s: State

  action init = s' = { msgs: Map(), nextId: 1, resolved: Set() }

  def add(st: State, m: Msg): State = { ...st, msgs: st.msgs.put(st.nextId, m), nextId: st.nextId + 1 }

  // The Escalations of a request.
  def escalationsOf(st: State, id: int): Set[int] =
    st.msgs.keys().filter(e => st.msgs.get(e).kind == "escalation" and st.msgs.get(e).refers == id)

  action sendRequest(from: str): bool = all {
    s.nextId <= MAX,
    s' = add(s, { kind: "request", inbox: "coord", from: from, refers: 0, failure: 0, hidden: false, open: true, by: "none" }),
  }

  action sendHandoff: bool = all {
    s.nextId <= MAX,
    s' = add(s, { kind: "handoff", inbox: "human", from: "none", refers: 0, failure: 0, hidden: false, open: true, by: "none" }),
  }

  action sendNotice: bool = all {
    s.nextId <= MAX,
    s' = add(s, { kind: "notice", inbox: "human", from: "none", refers: 0, failure: 0, hidden: false, open: false, by: "none" }),
  }

  // The Coordinator passes an open request, not escalated before, to the human Inbox.
  action escalate(id: int): bool = all {
    s.nextId <= MAX,
    s.msgs.keys().contains(id),
    s.msgs.get(id).kind == "request",
    s.msgs.get(id).open,
    escalationsOf(s, id).size() == 0,
    s' = add(s, { kind: "escalation", inbox: "human", from: "none", refers: id, failure: 0, hidden: false, open: true, by: "none" }),
  }

  // The Coordinator answers a request it has not escalated; a person answers a Handoff, an Escalation, and a request only once it is escalated. The reply closes the Message, and
  // with it the Escalation or the request that goes with it; an Agent's request is answered by a Reply in the Agent's Inbox.
  action reply(id: int, by: str): bool = all {
    s.msgs.keys().contains(id),
    s.msgs.get(id).open,
    val m = s.msgs.get(id)
    val request = if (m.kind == "request") id else if (m.kind == "escalation") m.refers else 0
    val escalations = if (m.kind == "escalation") Set(id) else if (m.kind == "request") escalationsOf(s, id) else Set()
    val coordinatorMay = m.kind == "request" and escalations.size() == 0
    all {
      if (by == "person") (not(PERSON_AFTER_ESCALATION) or m.kind != "request" or escalations.size() > 0) else (not(COORDINATOR_RESTRICTED) or coordinatorMay),
      val closing = Set(id).union(if (request != 0) Set(request) else Set()).union(escalations)
      val closed = if (ESCALATION_CLOSES_REQUEST) closing else Set(id)
      val replied = closed.fold(s.msgs, (acc, c) => acc.put(c, { ...acc.get(c), open: false, by: by }))
      val withReply = { ...s, msgs: replied }
      s' = if (DELIVERS and request != 0 and s.msgs.get(request).from == "agent")
        add(withReply, { kind: "reply", inbox: "agent", from: "none", refers: request, failure: 0, hidden: false, open: false, by: "none" })
      else withReply,
    },
  }

  // The Factory tells an Inbox about a Failure that is not over.
  action alert(f: int, inbox: str): bool = all {
    s.nextId <= MAX,
    not(s.resolved.contains(f)),
    s' = add(s, { kind: "alert", inbox: inbox, from: "none", refers: 0, failure: f, hidden: false, open: false, by: "none" }),
  }

  // The Failure is resolved: its Alerts hide, read or not.
  action resolveFailure(f: int): bool = all {
    not(s.resolved.contains(f)),
    s' = {
      ...s,
      resolved: s.resolved.union(Set(f)),
      msgs: s.msgs.keys().fold(s.msgs, (acc, i) =>
        if (HIDES and acc.get(i).kind == "alert" and acc.get(i).failure == f) acc.put(i, { ...acc.get(i), hidden: true }) else acc),
    },
  }

  // The trace has made as many Messages as the model explores: it stays as it is, which is not a deadlock.
  action stop: bool = all { s.nextId > MAX, s' = s }

  action step = any {
    nondet from = Set("agent", "machine").oneOf()
    sendRequest(from),
    sendHandoff,
    sendNotice,
    nondet id = s.msgs.keys().oneOf()
    escalate(id),
    nondet id = s.msgs.keys().oneOf()
    nondet by = Set("coord", "person").oneOf()
    reply(id, by),
    nondet f = Set(1, 2).oneOf()
    nondet inbox = Set("coord", "human", "outpost").oneOf()
    alert(f, inbox),
    nondet f = Set(1, 2).oneOf()
    resolveFailure(f),
    stop,
  }

  // An Escalation attaches a request, and they are open together.
  val EscalationGoesWithItsRequest = s.msgs.keys().forall(e =>
    s.msgs.get(e).kind != "escalation" or (
      s.msgs.keys().contains(s.msgs.get(e).refers) and
      s.msgs.get(s.msgs.get(e).refers).kind == "request" and
      s.msgs.get(s.msgs.get(e).refers).open == s.msgs.get(e).open))

  def information(m: Msg): bool = m.kind == "notice" or m.kind == "reply" or m.kind == "alert"

  // A Notice, a Reply and an Alert need no answer: they are never open, and no one has replied to them.
  val InformationIsNeverOpen = s.msgs.keys().forall(i =>
    not(information(s.msgs.get(i))) or (not(s.msgs.get(i).open) and s.msgs.get(i).by == "none"))

  // A Message that awaits a reply has none, and one that does not, and is not information, has the one that closed it.
  val OnlyTheFirstReplyCloses = s.msgs.keys().forall(i =>
    val m = s.msgs.get(i)
    if (information(m)) true
    else (m.open and m.by == "none") or (not(m.open) and m.by != "none"))

  // A person closes a request only once it was escalated.
  val APersonAnswersARequestOnlyOnceEscalated = s.msgs.keys().forall(i =>
    s.msgs.get(i).kind != "request" or s.msgs.get(i).by != "person" or escalationsOf(s, i).size() > 0)

  // The Coordinator closes only a request that it had not escalated.
  val CoordinatorAnswersOnlyUnescalatedRequests = s.msgs.keys().forall(i =>
    s.msgs.get(i).by != "coord" or (s.msgs.get(i).kind == "request" and escalationsOf(s, i).size() == 0))

  // The answer to a request that an Agent sent is delivered to the Agent once, and no other request's is delivered.
  val AnAgentIsAnswered = s.msgs.keys().forall(i =>
    s.msgs.get(i).kind != "request" or
    s.msgs.keys().filter(r => s.msgs.get(r).kind == "reply" and s.msgs.get(r).refers == i).size() ==
      (if (not(s.msgs.get(i).open) and s.msgs.get(i).from == "agent") 1 else 0))

  // The Alerts of a Failure that is resolved are hidden, and no other Message is.
  val HiddenWhenItsFailureIsResolved = s.msgs.keys().forall(i =>
    val m = s.msgs.get(i)
    m.hidden == (m.kind == "alert" and s.resolved.contains(m.failure)))

  // Witnesses: each is false where the behaviour is reached.
  val NeverHidden = s.msgs.keys().forall(i => not(s.msgs.get(i).hidden))
  val NeverEscalated = s.msgs.keys().forall(i => s.msgs.get(i).kind != "escalation")
  val NeverDelivered = s.msgs.keys().forall(i => s.msgs.get(i).kind != "reply")
  val NeverAPersonClosedAnEscalated = s.msgs.keys().forall(i =>
    not(s.msgs.get(i).kind == "request" and s.msgs.get(i).by == "person" and escalationsOf(s, i).size() > 0))
}
