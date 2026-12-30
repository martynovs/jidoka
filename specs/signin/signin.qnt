// The sign-ins of the UI API (mdbook/access/users.md#invitations-and-first-sign-in, mdbook/research/README.md#sign-in): a sign-in is made by a Forge sign-in or a passkey, lives while it is used
// within its idle time and made within its absolute time, can be ended, and all of a User's end when their passkeys are dropped. Time is a counter.
module signin {
  // Bounds on the exploration, not rules of the Factory.
  pure val MAX_NOW = 6

  // How long a sign-in may go unused, and how long it may live.
  pure val IDLE = 2
  pure val ABSOLUTE = 4

  // Mutation knobs: turn one off and the invariants must fail.
  pure val ALIVE_CHECKED = true
  pure val DROP_ENDS_ALL = true
  pure val ABSOLUTE_CHECKED = true

  type SignIn = { user: int, method: str, created: int, lastSeen: int }

  type State = {
    rows: str -> SignIn,
    now: int,
    // Ghosts: what the rules forbid happening.
    servedDead: bool,
    survivedDrop: bool,
  }

  var s: State

  action init = s' = { rows: Map(), now: 0, servedDead: false, survivedDrop: false }

  def alive(st: State, row: SignIn): bool =
    (not(ALIVE_CHECKED) or st.now - row.lastSeen < IDLE) and (not(ABSOLUTE_CHECKED) or st.now - row.created < ABSOLUTE)

  // What a cookie that is not alive would be served as, were the check missing.
  def reallyAlive(st: State, row: SignIn): bool = st.now - row.lastSeen < IDLE and st.now - row.created < ABSOLUTE

  action issue(name: str, user: int, method: str): bool = all {
    not(s.rows.keys().contains(name)),
    s' = { ...s, rows: s.rows.put(name, { user: user, method: method, created: s.now, lastSeen: s.now }) },
  }

  // A request names a sign-in: if it is alive it is used, and if not it is gone.
  action lookUp(name: str): bool = all {
    s.rows.keys().contains(name),
    val row = s.rows.get(name)
    if (alive(s, row)) {
      s' = {
        ...s,
        rows: s.rows.put(name, { ...row, lastSeen: s.now }),
        servedDead: s.servedDead or not(reallyAlive(s, row)),
      }
    } else {
      s' = { ...s, rows: s.rows.keys().exclude(Set(name)).mapBy(k => s.rows.get(k)) }
    },
  }

  action end(name: str): bool = all {
    s.rows.keys().contains(name),
    s' = { ...s, rows: s.rows.keys().exclude(Set(name)).mapBy(k => s.rows.get(k)) },
  }

  // The passkeys of a User are dropped: all their sign-ins end.
  action dropPasskeys(user: int): bool = {
    val kept = if (DROP_ENDS_ALL) s.rows.keys().filter(k => s.rows.get(k).user != user) else s.rows.keys()
    s' = {
      ...s,
      rows: kept.mapBy(k => s.rows.get(k)),
      survivedDrop: s.survivedDrop or kept.exists(k => s.rows.get(k).user == user),
    }
  }

  action sweep: bool = s' = { ...s, rows: s.rows.keys().filter(k => alive(s, s.rows.get(k))).mapBy(k => s.rows.get(k)) }

  action tick: bool = all { s.now < MAX_NOW, s' = { ...s, now: s.now + 1 } }

  // Every explored trace ends as it is, which is not a deadlock.
  action stop: bool = all { s.now >= MAX_NOW, s' = s }

  action step = any {
    nondet name = Set("a", "b").oneOf()
    nondet user = Set(1, 2).oneOf()
    nondet method = Set("forge", "passkey").oneOf()
    issue(name, user, method),
    nondet name = Set("a", "b").oneOf()
    lookUp(name),
    nondet name = Set("a", "b").oneOf()
    end(name),
    nondet user = Set(1, 2).oneOf()
    dropPasskeys(user),
    sweep,
    tick,
    stop,
  }

  // A request that names a sign-in is served only while it is alive.
  val OnlyTheAliveAreServed = not(s.servedDead)

  // When passkeys are dropped no sign-in of the User stays.
  val DroppingEndsEverySignIn = not(s.survivedDrop)

  // A sign-in was not last used before it was made, nor made in the future.
  val TimesAreSound = s.rows.keys().forall(k => s.rows.get(k).created <= s.rows.get(k).lastSeen and s.rows.get(k).lastSeen <= s.now)

  // Witnesses: each is false where the behaviour is reached.
  val NeverASignIn = s.rows.keys().size() == 0
  val NeverUsedAgain = s.rows.keys().forall(k => s.rows.get(k).lastSeen == s.rows.get(k).created)
  val NeverAPasskeySignIn = s.rows.keys().filter(k => s.rows.get(k).method == "passkey").size() == 0
  val NeverTwoSignIns = s.rows.keys().size() < 2
}
