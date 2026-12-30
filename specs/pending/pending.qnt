// What a first request keeps for a second (mdbook/research/README.md#sign-in): the state, nonce and verifier of a Forge sign-in, the state of a passkey
// ceremony. It is taken once, before it ends, by the request it is for; a taking that finds it ended, or that is of another kind, serves nothing.
module pending {
  // Bounds on the exploration, not rules of the Factory.
  pure val MAX_NOW = 5
  pure val MAX_RECORDS = 4

  // How long a record lasts.
  pure val TTL = 2

  // Mutation knobs: turn one off and the invariants must fail.
  pure val SINGLE_USE = true
  pure val EXPIRY_CHECKED = true
  pure val KIND_CHECKED = true

  type Pending = { kind: str, made: int, expires: int, serial: int }

  type State = {
    rows: str -> Pending,
    now: int,
    // Ghosts: the records served, each by when it was made, and what the rules forbid happening.
    nextSerial: int,
    served: Set[int],
    servedTwice: bool,
    servedEnded: bool,
    servedWrongKind: bool,
  }

  var s: State

  action init = s' = { rows: Map(), now: 0, nextSerial: 1, served: Set(), servedTwice: false, servedEnded: false, servedWrongKind: false }

  action keep(name: str, kind: str): bool = all {
    not(s.rows.keys().contains(name)),
    s.nextSerial <= MAX_RECORDS,
    s' = { ...s, nextSerial: s.nextSerial + 1, rows: s.rows.put(name, { kind: kind, made: s.now, expires: s.now + TTL, serial: s.nextSerial }) },
  }

  // A second request takes what the first kept.
  action take(name: str, kind: str): bool = all {
    s.rows.keys().contains(name),
    val row = s.rows.get(name)
    val kindOk = not(KIND_CHECKED) or row.kind == kind
    val live = not(EXPIRY_CHECKED) or s.now < row.expires
    if (not(kindOk)) {
      s' = s
    } else {
      val after = if (SINGLE_USE) s.rows.keys().exclude(Set(name)).mapBy(k => s.rows.get(k)) else s.rows
      val served = row.serial
      if (live) {
        s' = {
          ...s,
          rows: after,
          served: s.served.union(Set(served)),
          servedTwice: s.servedTwice or s.served.contains(served),
          servedEnded: s.servedEnded or s.now >= row.expires,
          servedWrongKind: s.servedWrongKind or row.kind != kind,
        }
      } else {
        s' = { ...s, rows: after }
      }
    },
  }

  action sweep: bool = s' = { ...s, rows: s.rows.keys().filter(k => s.now < s.rows.get(k).expires).mapBy(k => s.rows.get(k)) }

  action tick: bool = all { s.now < MAX_NOW, s' = { ...s, now: s.now + 1 } }

  // Every explored trace ends as it is, which is not a deadlock.
  action stop: bool = all { s.now >= MAX_NOW, s' = s }

  action step = any {
    nondet name = Set("a", "b").oneOf()
    nondet kind = Set("k1", "k2").oneOf()
    keep(name, kind),
    nondet name = Set("a", "b").oneOf()
    nondet kind = Set("k1", "k2").oneOf()
    take(name, kind),
    sweep,
    tick,
    stop,
  }

  // What was kept is served once.
  val ServedOnce = not(s.servedTwice)

  // What has ended is not served.
  val NothingEndedIsServed = not(s.servedEnded)

  // What is for another request is not served to this one.
  val OnlyToTheRequestItIsFor = not(s.servedWrongKind)

  // Witnesses: each is false where the behaviour is reached.
  val NeverServed = s.served.size() == 0
  val NeverTwoRecords = s.rows.keys().size() < 2
}
