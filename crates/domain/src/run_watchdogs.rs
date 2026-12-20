//! Sans-IO state machine for Outpost Run watchdogs and LLM-provider fault hygiene
//! (`specs/run-watchdogs/run_watchdogs.qnt`).

/// Default mechanical restart limit per Role before opening `restarts_exhausted`.
pub const DEFAULT_RESTART_LIMIT: u32 = 2;

/// Consecutive identical normalized HTTP 400 refusals before opening `provider_refusal`.
pub const DEFAULT_REFUSAL_LIMIT: u32 = 3;

/// Synthetic resume note injected when the per-inference watchdog cuts a hung LLM turn.
pub const SYNTHETIC_TIME_LIMIT_NOTE: &str = "stopped: time-limit — the harness cut the previous inference turn after exceeding the per-inference limit (no person cancelled). Verify any side effects before continuing.";

/// Failure Cause opened by the Run watchdogs state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogFailure {
    /// A second consecutive context-window overflow after one-shot Session renewal.
    ContextOverflow,
    /// Strict HTTP 401/403 or machine auth code; zero mechanical restarts.
    ProviderAuthFailed,
    /// Repeated identical normalized HTTP 400 refusals reached the refusal cap.
    ProviderRefusal,
    /// Mechanical restarts reached the Role's restart limit.
    RestartsExhausted,
}

impl WatchdogFailure {
    /// Wire/Quint name of this Failure Cause.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ContextOverflow => "context_overflow",
            Self::ProviderAuthFailed => "provider_auth_failed",
            Self::ProviderRefusal => "provider_refusal",
            Self::RestartsExhausted => "restarts_exhausted",
        }
    }
}

/// Strict typed LLM-provider fault classified solely from HTTP status codes and machine error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFault {
    /// Machine code indicating context window overflow -> one-shot Session renewal.
    ContextOverflow,
    /// HTTP 401/403 or machine auth error code -> `provider_auth_failed` (zero restarts).
    AuthFailed,
    /// HTTP 429/5xx or transient rate-limit/overload machine code -> back off without burning restarts.
    Outage,
    /// HTTP 400 refusal -> counts toward `provider_refusal` cap.
    Refusal,
}

/// Classify an LLM-provider error strictly from its HTTP status code and machine error code.
/// Free-text error prose is intentionally never inspected so mentions of `"auth"` or `"token"`
/// cannot trigger false `provider_auth_failed` Failures.
#[must_use]
pub fn classify_provider_error(
    status: Option<u16>,
    machine_code: Option<&str>,
) -> Option<ProviderFault> {
    if matches!(
        machine_code,
        Some("context_length_exceeded" | "context_window_exceeded" | "prompt_too_long")
    ) {
        return Some(ProviderFault::ContextOverflow);
    }
    if matches!(status, Some(401 | 403))
        || matches!(
            machine_code,
            Some(
                "authentication_error"
                    | "invalid_api_key"
                    | "permission_error"
                    | "unauthorized"
                    | "insufficient_quota"
            )
        )
    {
        return Some(ProviderFault::AuthFailed);
    }
    if matches!(status, Some(429 | 500..=599))
        || matches!(
            machine_code,
            Some("rate_limit_error" | "overloaded_error" | "api_error" | "server_error")
        )
    {
        return Some(ProviderFault::Outage);
    }
    if status == Some(400) || matches!(machine_code, Some("invalid_request_error")) {
        return Some(ProviderFault::Refusal);
    }
    None
}

/// Action returned by [`RunWatchdogs`] transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchdogAction {
    /// Signal came from a superseded Run generation and was discarded.
    IgnoredLate,
    /// Normal working progress or state update; continue running.
    Continue,
    /// First consecutive `context_overflow`: open a fresh Session and redeliver unread Inbox Messages.
    RenewSession {
        /// New Run generation id.
        generation: u64,
        /// New Session number.
        session: u64,
        /// Unread Inbox Messages to redeliver.
        redeliver: u32,
    },
    /// Transient `provider_outage`: back off without consuming the restart budget.
    BackOff,
    /// Per-inference watchdog cut a hung turn; resume with the synthetic time-limit note.
    RestartWithTimeLimitNote {
        /// New Run generation id.
        generation: u64,
        /// Synthetic note injected on resume.
        note: &'static str,
    },
    /// Terminal Failure opened; stop mechanical retries.
    OpenFailure(WatchdogFailure),
}

/// Sans-IO state machine for a single Worker's Run watchdogs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunWatchdogs {
    /// Current Run generation id (incremented on every restart or Session renewal).
    pub generation: u64,
    /// Current Session number (incremented on one-shot `context_overflow` renewal).
    pub session: u64,
    /// Consecutive `context_overflow` count (reset on `working`).
    pub overflows: u32,
    /// Consecutive identical normalized HTTP 400 refusal count (reset on `working`).
    pub refusals: u32,
    /// Mechanical restarts consumed against `restart_limit`.
    pub restarts: u32,
    /// Unread Inbox Messages held for this Worker.
    pub unread: u32,
    /// Total unread Inbox Messages redelivered across Session renewals.
    pub redelivered: u32,
    /// Whether a tracked `wrq` job is currently running (pauses per-inference watchdog).
    pub in_wrq: bool,
    /// Open Failure Cause, if any.
    pub failure: Option<WatchdogFailure>,
    /// Role restart limit.
    pub restart_limit: u32,
    /// Consecutive 400 refusal cap.
    pub refusal_limit: u32,
}

impl Default for RunWatchdogs {
    fn default() -> Self {
        Self::new(DEFAULT_RESTART_LIMIT, DEFAULT_REFUSAL_LIMIT, 1)
    }
}

impl RunWatchdogs {
    /// Create a fresh watchdog state for generation 1, session 1.
    #[must_use]
    pub const fn new(restart_limit: u32, refusal_limit: u32, unread: u32) -> Self {
        Self {
            generation: 1,
            session: 1,
            overflows: 0,
            refusals: 0,
            restarts: 0,
            unread,
            redelivered: 0,
            in_wrq: false,
            failure: None,
            restart_limit,
            refusal_limit,
        }
    }

    /// Record a normal working turn from generation `generation`.
    /// Late signals from prior generations are ignored without mutating state.
    pub const fn working(&mut self, generation: u64) -> WatchdogAction {
        if let Some(f) = self.failure {
            return WatchdogAction::OpenFailure(f);
        }
        if generation != self.generation {
            return WatchdogAction::IgnoredLate;
        }
        self.overflows = 0;
        self.refusals = 0;
        WatchdogAction::Continue
    }

    /// Handle a `context_overflow` Event on the current Run.
    /// First consecutive occurrence renews the Session once and redelivers unread Inbox Messages;
    /// a second consecutive occurrence opens `context_overflow` Failure.
    pub const fn context_overflow(&mut self) -> WatchdogAction {
        if let Some(f) = self.failure {
            return WatchdogAction::OpenFailure(f);
        }
        self.overflows += 1;
        if self.overflows == 1 {
            self.generation += 1;
            self.session += 1;
            self.redelivered += self.unread;
            WatchdogAction::RenewSession {
                generation: self.generation,
                session: self.session,
                redeliver: self.unread,
            }
        } else {
            self.failure = Some(WatchdogFailure::ContextOverflow);
            WatchdogAction::OpenFailure(WatchdogFailure::ContextOverflow)
        }
    }

    /// Handle a strict HTTP 401/403 or machine auth code: opens Failure immediately with zero restarts.
    pub const fn provider_auth_failed(&mut self) -> WatchdogAction {
        if let Some(f) = self.failure {
            return WatchdogAction::OpenFailure(f);
        }
        self.failure = Some(WatchdogFailure::ProviderAuthFailed);
        WatchdogAction::OpenFailure(WatchdogFailure::ProviderAuthFailed)
    }

    /// Handle a transient 429/5xx provider outage: backs off without consuming `restarts`.
    pub const fn provider_outage(&mut self) -> WatchdogAction {
        if let Some(f) = self.failure {
            return WatchdogAction::OpenFailure(f);
        }
        WatchdogAction::BackOff
    }

    /// Handle an identical normalized HTTP 400 refusal: opens Failure at `refusal_limit`.
    pub const fn provider_refusal(&mut self) -> WatchdogAction {
        if let Some(f) = self.failure {
            return WatchdogAction::OpenFailure(f);
        }
        self.refusals += 1;
        if self.refusals >= self.refusal_limit {
            self.failure = Some(WatchdogFailure::ProviderRefusal);
            WatchdogAction::OpenFailure(WatchdogFailure::ProviderRefusal)
        } else {
            WatchdogAction::Continue
        }
    }

    /// Record whether a tracked `wrq` job is currently running.
    pub const fn set_wrq(&mut self, busy: bool) {
        if self.failure.is_none() {
            self.in_wrq = busy;
        }
    }

    /// Handle a per-inference watchdog timeout (ignored while `in_wrq` is true).
    pub const fn inference_timeout(&mut self) -> WatchdogAction {
        if let Some(f) = self.failure {
            return WatchdogAction::OpenFailure(f);
        }
        if self.in_wrq {
            return WatchdogAction::Continue;
        }
        if self.restarts < self.restart_limit {
            self.generation += 1;
            self.restarts += 1;
            WatchdogAction::RestartWithTimeLimitNote {
                generation: self.generation,
                note: SYNTHETIC_TIME_LIMIT_NOTE,
            }
        } else {
            self.failure = Some(WatchdogFailure::RestartsExhausted);
            WatchdogAction::OpenFailure(WatchdogFailure::RestartsExhausted)
        }
    }
}
