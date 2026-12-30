// Who a User is and what a User may do in a Project (mdbook/access/users.md): only an invited account, or the Factory admin the deployment names,
// becomes a User at the first Forge sign-in, and the sign-in is closed once the User has a passkey; a passkey belongs to one User; a person
// adopts a Project and is its first admin, and only a Project's admin grants Access to it; a User registers an Outpost and owns it, and the
// Factory routes a Project's work to it only while its owner may write there. Time is a counter that an action advances.
module access {
  // Bounds on the exploration, not rules of the Factory.
  pure val MAX_NOW = 4
  pure val MAX_USERS = 3

  // How long an invitation lasts.
  pure val TTL = 2

  // Mutation knobs: turn one off and the invariants must fail.
  pure val INVITE_REQUIRED = true
  pure val SIGN_IN_CLOSED = true
  pure val ADMIN_GRANTS = true
  pure val FACTORY_ADMIN_READS_ONLY = true
  pure val ONLY_OWNER_AND_ADMIN_ACT = true

  // The accounts: `adm` is the Factory admin that the deployment names, `bob` and `eve` are people (the account's id is its name here).
  pure val ADMIN_NAME = "adm"

  type User = { name: str, admin: bool, keys: Set[str] }
  type Invitation = { name: str, expires: int }

  type State = {
    users: int -> User,
    invites: Set[Invitation],
    // The configured names that an account has signed in as.
    claimed: Set[str],
    // The Access that Users were granted in the Projects that were adopted: Project -> User -> read, write or admin.
    grants: str -> (int -> str),
    // The owner of each Outpost that was registered.
    owners: str -> int,
    now: int,
    // What follows from the rest, kept so that the replay compares it: who may read a Project and its human Inbox, who may answer in it,
    // which Outposts the Factory routes a Project's work to, and who may act on an Outpost's Inbox.
    reads: Set[{ u: int, p: str }],
    writes: Set[{ u: int, p: str }],
    routed: Set[{ o: str, p: str }],
    acts: Set[{ u: int, o: str }],
    // Ghosts: every name that was ever invited; and what the rules forbid happening.
    everInvited: Set[str],
    signedInOverPasskey: bool,
    grantedByNonAdmin: bool,
  }

  var s: State

  action init = s' = {
    users: Map(), invites: Set(), claimed: Set(), grants: Map(), owners: Map(), now: 0,
    reads: Set(), writes: Set(), routed: Set(), acts: Set(),
    everInvited: Set(), signedInOverPasskey: false, grantedByNonAdmin: false,
  }

  def userNamed(st: State, name: str): Set[int] = st.users.keys().filter(u => st.users.get(u).name == name)

  def isAdmin(st: State, u: int): bool = st.users.keys().contains(u) and st.users.get(u).admin

  def validInvites(st: State, name: str): Set[Invitation] = st.invites.filter(i => i.name == name and i.expires > st.now)

  def accessOf(st: State, u: int, p: str): str =
    if (st.grants.keys().contains(p) and st.grants.get(p).keys().contains(u)) st.grants.get(p).get(u) else "none"

  pure def rank(level: str): int = if (level == "admin") 3 else if (level == "write") 2 else if (level == "read") 1 else 0

  // What a User may do in a Project: what they were granted, and at least read for a Factory admin.
  def levelOf(st: State, u: int, p: str): int =
    val granted = rank(accessOf(st, u, p))
    if (granted == 0 and isAdmin(st, u)) (if (FACTORY_ADMIN_READS_ONLY) 1 else 3) else granted

  def derive(st: State): State = {
    val users = st.users.keys()
    val projects = Set("p1", "p2")
    val outposts = Set("o1", "o2")
    {
      ...st,
      reads: users.map(u => projects.map(p => { u: u, p: p })).flatten().filter(x => levelOf(st, x.u, x.p) >= 1),
      writes: users.map(u => projects.map(p => { u: u, p: p })).flatten().filter(x => levelOf(st, x.u, x.p) >= 2),
      routed: st.owners.keys().map(o => projects.map(p => { o: o, p: p })).flatten().filter(x => levelOf(st, st.owners.get(x.o), x.p) >= 2),
      acts: users.map(u => st.owners.keys().map(o => { u: u, o: o })).flatten().filter(x => not(ONLY_OWNER_AND_ADMIN_ACT) or st.owners.get(x.o) == x.u or isAdmin(st, x.u)),
    }
  }

  // A Factory admin invites a person: one invitation per name outstanding at a time.
  action invite(by: int, name: str): bool = all {
    isAdmin(s, by),
    s.invites.filter(i => i.name == name).size() == 0,
    s' = derive({ ...s, invites: s.invites.union(Set({ name: name, expires: s.now + TTL })), everInvited: s.everInvited.union(Set(name)) }),
  }

  // The first sign-in by a Forge account. A known account is the same User again, unless they have a passkey; an invited one becomes a User
  // and the invitation is used up; the configured admin becomes one without an invitation, once.
  action signIn(name: str): bool = {
    val known = userNamed(s, name)
    if (known.size() > 0) {
      nondet u = known.oneOf()
      all {
        not(SIGN_IN_CLOSED) or s.users.get(u).keys.size() == 0,
        s' = derive({ ...s, signedInOverPasskey: s.signedInOverPasskey or s.users.get(u).keys.size() > 0 }),
      }
    } else {
      val named = name == ADMIN_NAME and not(s.claimed.contains(name))
      val valid = validInvites(s, name)
      all {
        s.users.keys().size() < MAX_USERS,
        named or not(INVITE_REQUIRED) or valid.size() > 0,
        val id = s.users.keys().size() + 1
        s' = derive({
          ...s,
          users: s.users.put(id, { name: name, admin: named, keys: Set() }),
          invites: if (named) s.invites else s.invites.exclude(valid),
          claimed: if (named) s.claimed.union(Set(name)) else s.claimed,
        }),
      }
    }
  }

  action registerPasskey(u: int, key: str): bool = all {
    s.users.keys().contains(u),
    s.users.keys().forall(o => o == u or not(s.users.get(o).keys.contains(key))),
    s' = derive({ ...s, users: s.users.put(u, { ...s.users.get(u), keys: s.users.get(u).keys.union(Set(key)) }) }),
  }

  action dropPasskeys(by: int, u: int): bool = all {
    isAdmin(s, by),
    s.users.keys().contains(u),
    s' = derive({ ...s, users: s.users.put(u, { ...s.users.get(u), keys: Set() }) }),
  }

  // A User adopts a Project, once: they become its first admin.
  action adopt(u: int, p: str): bool = all {
    s.users.keys().contains(u),
    not(s.grants.keys().contains(p)),
    s' = derive({ ...s, grants: s.grants.put(p, Map(u -> "admin")) }),
  }

  // An admin of a Project grants a User Access to it.
  action grant(by: int, p: str, u: int, level: str): bool = all {
    s.grants.keys().contains(p),
    not(ADMIN_GRANTS) or accessOf(s, by, p) == "admin",
    s.users.keys().contains(u),
    s' = derive({
      ...s,
      grants: s.grants.put(p, s.grants.get(p).put(u, level)),
      grantedByNonAdmin: s.grantedByNonAdmin or accessOf(s, by, p) != "admin",
    }),
  }

  // A User registers an Outpost and owns it.
  action registerOutpost(u: int, o: str): bool = all {
    s.users.keys().contains(u),
    not(s.owners.keys().contains(o)),
    s' = derive({ ...s, owners: s.owners.put(o, u) }),
  }

  // The owner of an Outpost, or a Factory admin, removes its registration.
  action removeOutpost(by: int, o: str): bool = all {
    s.owners.keys().contains(o),
    s.owners.get(o) == by or isAdmin(s, by),
    s' = derive({ ...s, owners: s.owners.keys().exclude(Set(o)).mapBy(k => s.owners.get(k)) }),
  }

  action tick: bool = all { s.now < MAX_NOW, s' = { ...s, now: s.now + 1 } }

  // Every explored trace ends as it is, which is not a deadlock.
  action stop: bool = all { s.now >= MAX_NOW, s' = s }

  action step = any {
    nondet by = 1.to(MAX_USERS).oneOf()
    nondet name = Set("bob", "eve").oneOf()
    invite(by, name),
    nondet name = Set("adm", "bob", "eve").oneOf()
    signIn(name),
    nondet u = 1.to(MAX_USERS).oneOf()
    nondet key = Set("k1", "k2").oneOf()
    registerPasskey(u, key),
    nondet by = 1.to(MAX_USERS).oneOf()
    nondet u = 1.to(MAX_USERS).oneOf()
    dropPasskeys(by, u),
    nondet u = 1.to(MAX_USERS).oneOf()
    nondet p = Set("p1", "p2").oneOf()
    adopt(u, p),
    nondet by = 1.to(MAX_USERS).oneOf()
    nondet p = Set("p1", "p2").oneOf()
    nondet u = 1.to(MAX_USERS).oneOf()
    nondet level = Set("read", "write", "admin").oneOf()
    grant(by, p, u, level),
    nondet u = 1.to(MAX_USERS).oneOf()
    nondet o = Set("o1", "o2").oneOf()
    registerOutpost(u, o),
    nondet by = 1.to(MAX_USERS).oneOf()
    nondet o = Set("o1", "o2").oneOf()
    removeOutpost(by, o),
    tick,
    stop,
  }

  // Only the Factory admin the deployment names, or someone invited, is a User; and only the named is a Factory admin.
  val OnlyTheInvitedAreUsers = s.users.keys().forall(u => s.users.get(u).name == ADMIN_NAME or s.everInvited.contains(s.users.get(u).name))
  val OnlyTheNamedIsFactoryAdmin = s.users.keys().forall(u => not(s.users.get(u).admin) or s.users.get(u).name == ADMIN_NAME)

  // The Forge sign-in is closed to a User who has a passkey.
  // r[verify adr-0012]
  val NoForgeSignInOverAPasskey = not(s.signedInOverPasskey)

  // A passkey belongs to one User.
  val APasskeyBelongsToOne = s.users.keys().forall(a => s.users.keys().forall(b =>
    a == b or s.users.get(a).keys.intersect(s.users.get(b).keys).size() == 0))

  // Only an admin of a Project grants Access to it.
  // r[verify adr-0002]
  val OnlyAnAdminGrants = not(s.grantedByNonAdmin)

  // What follows is stated again from what was granted and registered, not from the definitions that derive it: only an explicit grant of
  // write or admin lets a User answer or lets an Outpost be routed a Project, so a Factory admin reads and no more; and only an Outpost's owner
  // and a Factory admin act on its Inbox.
  def granted(st: State, u: int, p: str): bool = accessOf(st, u, p) == "write" or accessOf(st, u, p) == "admin"
  val WritersHoldAGrant = s.writes.forall(x => granted(s, x.u, x.p))
  val RoutedOutpostsHaveOwnersWhoHoldAGrant = s.routed.forall(x => s.owners.keys().contains(x.o) and granted(s, s.owners.get(x.o), x.p))
  val OnlyOwnersAndAdminsAct = s.acts.forall(x => s.owners.get(x.o) == x.u or s.users.get(x.u).admin)

  // Witnesses: each is false where the behaviour is reached.
  val NeverRouted = s.routed.size() == 0
  val NeverASecondUser = s.users.keys().size() < 2
  val NeverAPasskeyRegistered = s.users.keys().forall(u => s.users.get(u).keys.size() == 0)
  val NeverAProjectAdopted = s.grants.keys().size() == 0
  val NeverAnOutpostRegistered = s.owners.keys().size() == 0
  val NeverAGrant = s.grants.keys().forall(p => s.grants.get(p).keys().size() < 2)
}
