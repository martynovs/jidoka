//! Pure demand- and quota-adaptive Strategy placement across Agent kinds, models, effort levels, and shared Subscriptions.
//!
//! A Subscription may be shared across multiple Hosts and compatible Agent kinds (for example `pi` routing to a Codex Subscription for Codex
//! models and an `agy` Subscription for `agy` models). Quota exhaustion or cooldown shifts new Jobs to the next eligible candidate or enters a
//! typed Wait without faulting any Host.

use std::collections::BTreeMap;
use std::fmt;

use crate::agent::AgentKind;

/// Default utilization threshold (percentage) above which a Subscription is skipped for new Jobs when another candidate has headroom.
pub const DEFAULT_MAX_UTILIZATION_PCT: u8 = 90;

/// Identifier of a named Subscription shared across Hosts and compatible Agent kinds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriptionId(pub String);

impl SubscriptionId {
    /// Construct a Subscription identifier.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SubscriptionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Real quota utilization report for one Subscription, reported by an Agent CLI or model service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaReport {
    /// The Subscription this report describes.
    pub subscription: SubscriptionId,
    /// Binding window utilization percentage (`0..=100`).
    pub utilization_pct: u8,
    /// Binding quota window label (for example `"5h"` or `"weekly"`).
    pub window: String,
    /// Epoch milliseconds when the binding window resets, if known.
    pub resets_at_ms: Option<i64>,
    /// Epoch milliseconds until which this Subscription is in cooldown after a rate-limit or quota refusal.
    pub cooldown_until_ms: Option<i64>,
    /// Epoch milliseconds when this report was observed.
    pub reported_at_ms: i64,
}

impl QuotaReport {
    /// Effective utilization percentage at `now_ms`: drops to `0` once `resets_at_ms` has passed.
    #[must_use]
    pub const fn effective_utilization(&self, now_ms: i64) -> u8 {
        if let Some(resets) = self.resets_at_ms
            && now_ms >= resets
        {
            return 0;
        }
        if self.utilization_pct > 100 {
            100
        } else {
            self.utilization_pct
        }
    }

    /// Whether the Subscription is still in cooldown at `now_ms`.
    #[must_use]
    pub const fn in_cooldown(&self, now_ms: i64) -> bool {
        matches!(self.cooldown_until_ms, Some(until) if now_ms < until)
    }
}

/// An `(outpost, host, kind, model, subscription)` capability advertised by an Outpost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    /// The Outpost endpoint id advertising this capability.
    pub outpost: String,
    /// The Host name on that Outpost.
    pub host: String,
    /// The Agent kind able to run `model` under `subscription`.
    pub kind: AgentKind,
    /// The model identifier.
    pub model: String,
    /// The Subscription backing this `(kind, model)` on this Host.
    pub subscription: SubscriptionId,
}

/// One ordered preference entry in a Role's Strategy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Required Agent kind.
    pub kind: AgentKind,
    /// Required model identifier.
    pub model: String,
    /// Optional reasoning/thinking effort level.
    pub effort: Option<String>,
    /// Optional Subscription constraint; `None` allows any Subscription advertised for `(kind, model)`.
    pub subscription: Option<SubscriptionId>,
    /// Skip a Subscription whose effective utilization is at or above this percentage (`1..=100`).
    pub max_utilization_pct: u8,
}

/// How a Role's Strategy orders its candidates before quota-adaptive selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CandidateOrder {
    /// Always try candidates in their configured order.
    #[default]
    Ordered,
    /// Pseudo-randomly rotate candidates per issue id (deterministic for a given issue) so complementary Roles swap Agents across issues.
    RotateByIssue,
}

impl CandidateOrder {
    /// Parse a candidate ordering mode from configuration (`"ordered"` or `"issue"`).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "ordered" => Some(Self::Ordered),
            "issue" => Some(Self::RotateByIssue),
            _ => None,
        }
    }
}

/// Deterministically rotate `candidates` by a pseudo-random offset derived from `seed` (such as an issue id).
pub fn rotate_candidates(candidates: &mut [Candidate], seed: &str) {
    if candidates.len() <= 1 {
        return;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in seed.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    // SplitMix64 finalizer so sequential issue ids (#1, #2, #3...) mix evenly across rotation slots.
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    let offset = usize::try_from(hash % (candidates.len() as u64)).unwrap_or(0);
    candidates.rotate_left(offset);
}

/// Ordered candidate preferences for a Role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strategy {
    /// Strategy name.
    pub name: String,
    /// Ordered candidates, tried from most preferred to least preferred.
    pub candidates: Vec<Candidate>,
}

/// A concrete placement selected by [`choose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// Outpost endpoint id.
    pub outpost: String,
    /// Host name on that Outpost.
    pub host: String,
    /// Chosen Agent kind.
    pub kind: AgentKind,
    /// Chosen model identifier.
    pub model: String,
    /// Chosen effort level, if configured on the matching candidate.
    pub effort: Option<String>,
    /// Chosen Subscription.
    pub subscription: SubscriptionId,
}

/// Why [`choose`] could not place a new Job right now (never a Host Failure).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitReason {
    /// No advertised capability matches any candidate in the Strategy.
    NoCapability,
    /// Matching capabilities exist, but every matching Subscription is in cooldown or at/above its threshold.
    QuotaExhausted {
        /// Earliest known epoch millisecond when a matching Subscription's cooldown or quota window resets.
        earliest_reset_ms: Option<i64>,
    },
}

/// Result of evaluating a Strategy against live capabilities and shared Subscription quotas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlacementDecision {
    /// Place the Job with this concrete selection.
    Place(Chosen),
    /// Wait without faulting any Host.
    Wait(WaitReason),
}

/// Choose the first eligible candidate in `strategy` against `capabilities` and shared `quotas` at `now_ms`.
///
/// Within the first candidate that has at least one eligible capability, picks the capability with the lowest effective utilization
/// (breaking ties deterministically by outpost, host, and Subscription).
#[must_use]
pub fn choose(
    strategy: &Strategy,
    capabilities: &[Capability],
    quotas: &BTreeMap<SubscriptionId, QuotaReport>,
    now_ms: i64,
) -> PlacementDecision {
    let mut matched_any = false;
    let mut earliest_reset: Option<i64> = None;

    for candidate in &strategy.candidates {
        let mut best: Option<(u8, &Capability)> = None;
        for cap in capabilities {
            if !matches_candidate(cap, candidate) {
                continue;
            }
            matched_any = true;
            match evaluate_quota(
                quotas.get(&cap.subscription),
                candidate.max_utilization_pct,
                now_ms,
            ) {
                QuotaCheck::Eligible(util) => {
                    let replace = best.is_none_or(|(best_util, best_cap)| {
                        (util, &cap.outpost, &cap.host, &cap.subscription)
                            < (
                                best_util,
                                &best_cap.outpost,
                                &best_cap.host,
                                &best_cap.subscription,
                            )
                    });
                    if replace {
                        best = Some((util, cap));
                    }
                }
                QuotaCheck::Exhausted(reset_ms) => {
                    if let Some(ts) = reset_ms {
                        earliest_reset = Some(earliest_reset.map_or(ts, |cur| cur.min(ts)));
                    }
                }
            }
        }
        if let Some((_, cap)) = best {
            return PlacementDecision::Place(Chosen {
                outpost: cap.outpost.clone(),
                host: cap.host.clone(),
                kind: cap.kind,
                model: cap.model.clone(),
                effort: candidate.effort.clone(),
                subscription: cap.subscription.clone(),
            });
        }
    }

    if matched_any {
        PlacementDecision::Wait(WaitReason::QuotaExhausted {
            earliest_reset_ms: earliest_reset,
        })
    } else {
        PlacementDecision::Wait(WaitReason::NoCapability)
    }
}

fn matches_candidate(cap: &Capability, candidate: &Candidate) -> bool {
    cap.kind == candidate.kind
        && cap.model == candidate.model
        && candidate
            .subscription
            .as_ref()
            .is_none_or(|sub| sub == &cap.subscription)
}

enum QuotaCheck {
    Eligible(u8),
    Exhausted(Option<i64>),
}

fn evaluate_quota(
    report: Option<&QuotaReport>,
    max_utilization_pct: u8,
    now_ms: i64,
) -> QuotaCheck {
    let Some(report) = report else {
        return QuotaCheck::Eligible(0);
    };
    if report.in_cooldown(now_ms) {
        return QuotaCheck::Exhausted(report.cooldown_until_ms);
    }
    let util = report.effective_utilization(now_ms);
    if util >= max_utilization_pct.max(1) {
        let reset = report.resets_at_ms.filter(|&ts| ts > now_ms);
        return QuotaCheck::Exhausted(reset);
    }
    QuotaCheck::Eligible(util)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(outpost: &str, host: &str, kind: AgentKind, model: &str, sub: &str) -> Capability {
        Capability {
            outpost: outpost.to_owned(),
            host: host.to_owned(),
            kind,
            model: model.to_owned(),
            subscription: SubscriptionId::new(sub),
        }
    }

    fn quota(
        sub: &str,
        util: u8,
        resets_at_ms: Option<i64>,
        cooldown_until_ms: Option<i64>,
    ) -> QuotaReport {
        QuotaReport {
            subscription: SubscriptionId::new(sub),
            utilization_pct: util,
            window: "5h".to_owned(),
            resets_at_ms,
            cooldown_until_ms,
            reported_at_ms: 1_000,
        }
    }

    #[test]
    fn switches_agent_kind_and_subscription_when_threshold_reached() {
        let strategy = Strategy {
            name: "dev".to_owned(),
            candidates: vec![
                Candidate {
                    kind: AgentKind::Codex,
                    model: "gpt-5".to_owned(),
                    effort: Some("high".to_owned()),
                    subscription: Some(SubscriptionId::new("sub-codex")),
                    max_utilization_pct: 85,
                },
                Candidate {
                    kind: AgentKind::Pi,
                    model: "gemini-neon".to_owned(),
                    effort: Some("medium".to_owned()),
                    subscription: Some(SubscriptionId::new("sub-agy")),
                    max_utilization_pct: 90,
                },
            ],
        };
        let caps = vec![
            cap("op-1", "mac-a", AgentKind::Codex, "gpt-5", "sub-codex"),
            cap("op-1", "mac-a", AgentKind::Pi, "gemini-neon", "sub-agy"),
        ];
        let quotas = BTreeMap::from([
            (
                SubscriptionId::new("sub-codex"),
                quota("sub-codex", 90, Some(5_000), None),
            ),
            (
                SubscriptionId::new("sub-agy"),
                quota("sub-agy", 15, Some(9_000), None),
            ),
        ]);

        let decision = choose(&strategy, &caps, &quotas, 2_000);
        assert_eq!(
            decision,
            PlacementDecision::Place(Chosen {
                outpost: "op-1".to_owned(),
                host: "mac-a".to_owned(),
                kind: AgentKind::Pi,
                model: "gemini-neon".to_owned(),
                effort: Some("medium".to_owned()),
                subscription: SubscriptionId::new("sub-agy"),
            })
        );
    }

    #[test]
    fn shared_subscription_cooldown_excludes_all_hosts_and_agent_kinds() {
        let strategy = Strategy {
            name: "dev".to_owned(),
            candidates: vec![
                Candidate {
                    kind: AgentKind::Codex,
                    model: "gpt-5".to_owned(),
                    effort: None,
                    subscription: None,
                    max_utilization_pct: 90,
                },
                Candidate {
                    kind: AgentKind::Pi,
                    model: "gpt-5".to_owned(),
                    effort: None,
                    subscription: None,
                    max_utilization_pct: 90,
                },
            ],
        };
        let caps = vec![
            cap("op-1", "host-a", AgentKind::Codex, "gpt-5", "sub-codex"),
            cap("op-2", "host-b", AgentKind::Pi, "gpt-5", "sub-codex"),
        ];
        let quotas = BTreeMap::from([(
            SubscriptionId::new("sub-codex"),
            quota("sub-codex", 20, Some(90_000), Some(62_000)),
        )]);

        assert_eq!(
            choose(&strategy, &caps, &quotas, 2_000),
            PlacementDecision::Wait(WaitReason::QuotaExhausted {
                earliest_reset_ms: Some(62_000),
            })
        );
    }

    #[test]
    fn picks_lowest_utilization_subscription_and_respects_expired_reset() {
        let strategy = Strategy {
            name: "dev".to_owned(),
            candidates: vec![Candidate {
                kind: AgentKind::Pi,
                model: "gpt-5".to_owned(),
                effort: Some("high".to_owned()),
                subscription: None,
                max_utilization_pct: 90,
            }],
        };
        let caps = vec![
            cap("op-1", "host-a", AgentKind::Pi, "gpt-5", "sub-a"),
            cap("op-2", "host-b", AgentKind::Pi, "gpt-5", "sub-b"),
        ];
        let quotas = BTreeMap::from([
            (
                SubscriptionId::new("sub-a"),
                quota("sub-a", 70, Some(9_000), None),
            ),
            // Expired reset drops effective utilization to 0.
            (
                SubscriptionId::new("sub-b"),
                quota("sub-b", 120, Some(1_500), None),
            ),
        ]);

        let decision = choose(&strategy, &caps, &quotas, 2_000);
        assert_eq!(
            decision,
            PlacementDecision::Place(Chosen {
                outpost: "op-2".to_owned(),
                host: "host-b".to_owned(),
                kind: AgentKind::Pi,
                model: "gpt-5".to_owned(),
                effort: Some("high".to_owned()),
                subscription: SubscriptionId::new("sub-b"),
            })
        );
    }

    #[test]
    fn waits_with_no_capability_when_nothing_matches() {
        let strategy = Strategy {
            name: "dev".to_owned(),
            candidates: vec![Candidate {
                kind: AgentKind::ClaudeCode,
                model: "claude-opus".to_owned(),
                effort: None,
                subscription: None,
                max_utilization_pct: DEFAULT_MAX_UTILIZATION_PCT,
            }],
        };
        assert_eq!(
            choose(&strategy, &[], &BTreeMap::new(), 2_000),
            PlacementDecision::Wait(WaitReason::NoCapability)
        );
        let sub = SubscriptionId::new("sub-x");
        assert_eq!(sub.as_str(), "sub-x");
        assert_eq!(sub.to_string(), "sub-x");
        // Unclamped utilization without an expired reset clamps to 100.
        assert_eq!(
            quota("sub-x", 150, None, None).effective_utilization(2_000),
            100
        );
    }

    #[test]
    fn rotate_candidates_swaps_complementary_roles_deterministically_per_issue() {
        assert_eq!(
            CandidateOrder::from_name("ordered"),
            Some(CandidateOrder::Ordered)
        );
        assert_eq!(
            CandidateOrder::from_name("issue"),
            Some(CandidateOrder::RotateByIssue)
        );
        assert_eq!(CandidateOrder::from_name("bogus"), None);

        let agy = Candidate {
            kind: AgentKind::Agy,
            model: "gemini-4-neon-high".into(),
            effort: None,
            subscription: Some(SubscriptionId::new("agy-gemini")),
            max_utilization_pct: 85,
        };
        let codex = Candidate {
            kind: AgentKind::Codex,
            model: "gpt-6.2-sol".into(),
            effort: Some("high".into()),
            subscription: Some(SubscriptionId::new("codex-pro")),
            max_utilization_pct: 90,
        };

        let mut single = vec![agy.clone()];
        rotate_candidates(&mut single, "jidoka#1");
        assert_eq!(single.first().map(|c| c.kind), Some(AgentKind::Agy));

        let mut agy_first = 0usize;
        let mut codex_first = 0usize;
        for n in 1..=40 {
            let issue = format!("jidoka#{n}");
            let mut dev = vec![agy.clone(), codex.clone()];
            let mut rev = vec![codex.clone(), agy.clone()];
            rotate_candidates(&mut dev, &issue);
            rotate_candidates(&mut rev, &issue);
            let dev_kind = dev.first().map(|c| c.kind);
            let rev_kind = rev.first().map(|c| c.kind);
            assert_ne!(
                dev_kind, rev_kind,
                "developer and reviewer must get opposite primary Agents on {issue}"
            );
            let mut dev2 = vec![agy.clone(), codex.clone()];
            rotate_candidates(&mut dev2, &issue);
            assert_eq!(dev, dev2);
            if dev_kind == Some(AgentKind::Agy) {
                agy_first += 1;
            } else {
                codex_first += 1;
            }
        }
        assert!(agy_first > 0 && codex_first > 0);
    }
}
