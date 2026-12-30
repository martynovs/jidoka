// One Host, one Agent kind, one claimed Command, two attempts, one pin change or withdrawal.
// Zero means absent. Faults 1 and 2 are two Worktrees reporting one installation Cause.
// `admitsPin`, the four preparation requests and `report` replay admits_pin, transition
// and clears_failure in crates/domain/src/provisioning.rs. Other steps supply observations:
// the pin read and advertisement, the private pending open, the terminal and its exec result.
// Both stores' preparation.rs check the current Worker before every request, even Started
// and Abandon. A done blocks new work but not confirmation. A reply already issued can arrive.
// In outpost-cli/src/sync/admission.rs the pending open records the Begin decision and then,
// separately, authorization. In prepare.rs the helper needs the published grant and time
// remaining to launch. We count launch at that last check and assume durable exec evidence.
// No recall of a reply, no inference of terminal death from a timeout, no fairness assumption.
// Driver identity/death evidence, executable/flag checks, hooks, file safety, the clock and
// Event attribution/deduplication are shell inputs, not properties of this finite model.
module provisioning {
  pure val PIN_RECHECKED = true
  pure val ATTEMPT_FENCED = true
  pure val LAST_SOURCE = true

  type Tool = Unknown | Observed | Installed | Verified
  type Phase = Unregistered | Preparing | Authorized | Started | Abandoned
  type Terminal = Empty | Registered | Opening | Installing | InstallFailed | Ready
    | GrantRecorded | Published | Running | Exited | Gone
  type State = {
    pin: int, observed: int, tool: Tool, advertised: int,
    claimed: bool, superseded: bool, completed: bool, attempt: int, bound: int, phase: Phase, expired: bool,
    terminal: Terminal, grant: bool, faults: Set[int], failure: bool,
    // Last request result, effects and history for the invariants and recovery witnesses.
    allowed: bool, stale: bool, active: int, lostAck: bool, repaired: bool,
  }
  var s: State

  action init = s' = {
    pin: 1, observed: 0, tool: Unknown, advertised: 0,
    claimed: false, superseded: false, completed: false, attempt: 0, bound: 0, phase: Unregistered, expired: false,
    terminal: Empty, grant: false, faults: Set(), failure: false,
    allowed: false, stale: false, active: 0, lostAck: false, repaired: false,
  }

  action changePin(replacement: int): bool = all { s.pin == 1, s' = { ...s, pin: replacement } }
  action observe = all {
    s.pin != 0, s.observed != s.pin, s' = { ...s, observed: s.pin, tool: Observed },
  }
  action install = all { s.tool == Observed, s' = { ...s, tool: Installed } }
  action verify = all { s.tool == Installed, s' = { ...s, tool: Verified } }
  action advertise = all {
    s.tool == Verified, s.advertised != s.observed,
    val ok = s.observed == s.pin
    s' = { ...s, advertised: if (ok) s.observed else s.advertised, allowed: ok },
  }

  val admitsPin = s.tool == Verified and s.observed == s.pin and s.advertised == s.pin
  action claim = all {
    not(s.claimed), s.advertised != 0,
    s' = { ...s, claimed: admitsPin, allowed: admitsPin },
  }
  action supersede = all { s.claimed, not(s.superseded), s' = { ...s, superseded: true } }
  action expire = all {
    s.phase == Preparing or s.phase == Authorized, not(s.expired), s' = { ...s, expired: true },
  }

  val current = s.claimed and not(s.superseded)
  val eligible = current and not(s.completed) and admitsPin
  // A competing Begin before the start acknowledgement must not replace an Authorized
  // attempt. After Started a new Run requires independent evidence the old one ended.
  action begin = all {
    s.claimed, s.attempt < 2,
    s.phase == Unregistered or s.phase == Abandoned or s.terminal == Running or
      (s.phase == Started and s.terminal == Exited),
    val ok = eligible and (s.phase != Started or s.terminal == Exited) and
      (not(ATTEMPT_FENCED) or s.phase != Authorized)
    s' = if (ok) { ...s, attempt: s.attempt + 1, bound: s.pin, phase: Preparing,
      expired: false, terminal: Registered, grant: false, allowed: true, lostAck: false }
    else { ...s, allowed: false },
  }
  action repeatBegin = all {
    s.attempt != 0,
    val ok = s.phase == Preparing and eligible and s.bound == s.pin and not(s.expired)
    s' = { ...s, allowed: ok, terminal: if (ok and s.terminal == Empty) Registered else s.terminal },
  }
  action saveDecision = all {
    s.terminal == Registered, s' = { ...s, terminal: Opening },
  }
  // An open may take effect even if the driver reply was lost. After a durable decision
  // only positive evidence of absence (terminalGone) can fence an unobserved open.
  action open = all {
    s.terminal == Opening, s' = { ...s, terminal: Installing },
  }

  // Only an observed install failure adds a source. The second Project can fail or
  // recover before, during or after the first Project's retry, including duplicate reports.
  pure def report(st: State, source: int, success: bool): State = {
    val remaining = st.faults.exclude(Set(source))
    val clear = st.faults.contains(source) and (not(LAST_SOURCE) or remaining.size() == 0)
    if (success) { ...st, faults: remaining, failure: st.failure and not(clear) }
    else { ...st, faults: st.faults.union(Set(source)), failure: true }
  }
  action prepared(success: bool): bool = all {
    s.terminal == Installing,
    s' = { ...report(s, 1, success), terminal: if (success) Ready else InstallFailed,
      repaired: success and s.faults.contains(1) },
  }
  action otherProject(success: bool): bool = s' = report(s, 2, success)

  // A new authorization after losing a reply is another check, never a cached grant.
  action authorize(old: bool): bool = all {
    s.terminal == Ready, not(s.grant), not(old) or s.attempt == 2,
    val ok = not(old) and not(s.superseded) and not(s.expired) and s.claimed and
      s.tool == Verified and s.observed == s.advertised and
      (not(PIN_RECHECKED) or (s.observed == s.pin and s.bound == s.pin))
    val unsafe = old or s.expired or s.superseded or not(s.claimed) or s.tool != Verified or
      s.bound != s.pin or s.observed != s.pin or s.advertised != s.pin
    s' = { ...s, phase: if (ok) Authorized else s.phase, grant: ok, allowed: ok,
      stale: s.stale or (ok and unsafe) },
  }
  action recordGrant = all {
    s.grant, s.terminal == Ready, s' = { ...s, terminal: GrantRecorded },
  }
  action publishGrant = all {
    s.grant, s.terminal == GrantRecorded, s' = { ...s, grant: false, terminal: Published },
  }
  action launch = all {
    s.terminal == Published, not(s.expired),
    s' = { ...s, terminal: Running, active: s.active + 1 },
  }
  val launched = s.terminal == Running or s.terminal == Exited
  action acceptDone = all {
    current, s.terminal == Running, not(s.completed), s' = { ...s, completed: true },
  }
  action acknowledge = all {
    launched, s' = { ...s, phase: if (current) Started else s.phase, allowed: current },
  }
  // Positive absence, not merely a lost reply. A live Run must be reconciled first.
  action terminalGone = all {
    (s.phase == Preparing or s.phase == Authorized) and not(launched) and s.terminal != Gone,
    s' = { ...s, terminal: Gone, grant: false },
  }
  action abandon = all {
    s.terminal == Gone, s' = { ...s, phase: if (current) Abandoned else s.phase, allowed: current },
  }
  action finishRun = all {
    s.terminal == Running, s' = { ...s, terminal: Exited, active: s.active - 1 },
  }
  // `advertised` is the Outpost's local receipt, not the Factory's stored advertisement.
  // Restart loses unsaved replies, not the terminal, published grant or Factory record.
  action restart = all {
    s.observed != 0 or s.grant or (launched and s.phase == Authorized),
    s' = { ...s, observed: 0, advertised: 0, tool: Unknown, grant: false,
      terminal: if (s.terminal == Registered) Empty else s.terminal,
      lostAck: s.lostAck or (launched and s.phase == Authorized) },
  }

  action step = any {
    observe, install, verify, advertise, claim, begin, saveDecision, open,
    nondet success = Set(false, true).oneOf()
    prepared(success),
    nondet old = (if (s.attempt == 2) Set(false, true) else Set(false)).oneOf()
    authorize(old),
    recordGrant, publishGrant, launch, acknowledge, abandon, finishRun,
    // Keep retries and independent reports separate from interruptions so simulated
    // executions can reach a second launch as well as each individual crash cut.
    any {
      repeatBegin,
      nondet success = Set(false, true).oneOf()
      otherProject(success),
      any {
        nondet replacement = Set(0, 2).oneOf()
        changePin(replacement),
        supersede, expire, restart, terminalGone, acceptDone,
      },
    },
  }

  // r[verify adr-0011]
  val NoStaleAuthorization = not(s.stale)
  val FailureTracksSources = s.failure == (s.faults.size() != 0)
  val NoDuplicateLaunch = s.active <= 1
  val ConfirmationRequiresLaunch = s.phase != Started or
    (s.terminal == Running and s.active == 1) or (s.terminal == Exited and s.active == 0)
  val NeverAdopted = not(s.lostAck and s.phase == Started and s.terminal == Running)
  val NeverRecovered = not(s.repaired and s.phase == Started and not(s.failure))
}
