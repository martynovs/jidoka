// The Event stream of one Outpost reconciled with the Factory by cursor (ADR 0007): the Outpost records its Events as they happen,
// even with no link, numbers them from 1 and sends batches; the Factory keeps those that continue its stream and answers how far it
// holds it. The link may lose, repeat and reorder batches, and the Outpost may restart and forget what it last heard.
module cursors {
  pure val MAX = 4

  // Mutation knob: when false the Factory keeps a batch whatever its place, and the invariants must fail.
  pure val GAPLESS = true

  type Batch = { first: int, last: int }

  type State = {
    // The Outpost's store: how many Events it has recorded (their sequence numbers are 1..n), and the last `held` it heard.
    n: int,
    sent: int,
    heardHeld: int,
    // The Factory's store: the sequence numbers of the Events it keeps. Its cursor, `held`, is how many, when they have no gap.
    have: Set[int],
    // The link.
    inFlight: Set[Batch],
  }

  var s: State

  action init = s' = { n: 0, sent: 0, heardHeld: 0, have: Set(), inFlight: Set() }

  def held(st: State): int = st.have.size()

  // The Outpost records an Event, linked or not.
  action record: bool = all { s.n < MAX, s' = { ...s, n: s.n + 1 } }

  // The Outpost sends the Events after those it already sent, up to `last`, without waiting for an answer.
  action send(last: int): bool = all {
    last > s.sent,
    last <= s.n,
    s' = { ...s, sent: last, inFlight: s.inFlight.union(Set({ first: s.sent + 1, last: last })) },
  }

  // It sends again from what it last heard held, because a batch was lost or an answer is late.
  action resend(last: int): bool = all {
    last > s.heardHeld,
    last <= s.n,
    s' = { ...s, sent: last, inFlight: s.inFlight.union(Set({ first: s.heardHeld + 1, last: last })) },
  }

  // The Factory receives a batch. It keeps the Events past what it holds when the batch reaches back to it, and ignores the rest.
  action deliver(b: Batch): bool = all {
    s.inFlight.contains(b),
    s' = {
      ...s,
      inFlight: s.inFlight.exclude(Set(b)),
      have: if (not(GAPLESS) or b.first <= held(s) + 1) s.have.union(b.first.to(b.last)) else s.have,
    },
  }

  action lose(b: Batch): bool = all { s.inFlight.contains(b), s' = { ...s, inFlight: s.inFlight.exclude(Set(b)) } }

  // The answer reaches the Outpost, or an older answer does.
  action hear(h: int): bool = all { h <= held(s), h >= s.heardHeld, s' = { ...s, heardHeld: h } }

  // The Outpost restarts and asks again how far the Factory holds its stream.
  action restart: bool = s' = { ...s, sent: 0, heardHeld: 0, inFlight: Set() }

  action step = any {
    record,
    nondet l = 1.to(MAX).oneOf()
    send(l),
    nondet l = 1.to(MAX).oneOf()
    resend(l),
    nondet b = s.inFlight.oneOf()
    deliver(b),
    nondet b = s.inFlight.oneOf()
    lose(b),
    nondet h = 0.to(MAX).oneOf()
    hear(h),
    restart,
  }

  // The Factory holds a stream with no gap, so its cursor says what it has.
  // r[verify adr-0007]
  val NoGap = s.have == 1.to(held(s))

  // It never holds an Event the Outpost has not recorded, and the Outpost never believes it holds more than it does.
  val HeldIsRecorded = held(s) <= s.n
  val HeardIsHeld = s.heardHeld <= held(s)

  // Witness: the stream is held in full.
  val NeverCaughtUp = not(s.n == MAX and held(s) == MAX)
}
