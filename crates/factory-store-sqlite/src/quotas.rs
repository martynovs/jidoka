//! Shared Subscription quota reports, advertised Outpost model capabilities, and Role model serialization in SQLite.

use std::collections::BTreeMap;

use jidoka_domain::agent::AgentKind;
use jidoka_domain::strategy::{Capability, QuotaReport, SubscriptionId};
use jidoka_factory_store::{Error, Quotas, RoleCandidate};
use rusqlite::params;

use crate::engine::{Sqlite, storage};

/// Serialize optional Role Strategy candidates to JSON for the `role_models` table.
pub(crate) fn encode_candidates(candidates: Option<&[RoleCandidate]>) -> Option<String> {
    candidates.map(|list| {
        let items: Vec<serde_json::Value> = list
            .iter()
            .map(|c| {
                serde_json::json!({
                    "kind": c.kind,
                    "model": c.model,
                    "effort": c.effort,
                    "subscription": c.subscription,
                    "max_utilization_pct": c.max_utilization_pct,
                })
            })
            .collect();
        serde_json::Value::Array(items).to_string()
    })
}

/// Deserialize optional JSON-encoded Role Strategy candidates from the `role_models` table.
pub(crate) fn decode_candidates(raw: Option<String>) -> Option<Vec<RoleCandidate>> {
    let text = raw?;
    let items = serde_json::from_str::<Vec<serde_json::Value>>(&text).ok()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let kind = item.get("kind")?.as_str()?.to_owned();
        let model = item.get("model")?.as_str()?.to_owned();
        let effort = item
            .get("effort")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let subscription = item
            .get("subscription")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let max_utilization_pct = item
            .get("max_utilization_pct")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u8::try_from(v).ok());
        out.push(RoleCandidate {
            kind,
            model,
            effort,
            subscription,
            max_utilization_pct,
        });
    }
    Some(out)
}

pub(crate) fn save_capabilities(
    transaction: &rusqlite::Connection,
    outpost: &str,
    capabilities: &[Capability],
) -> Result<(), Error> {
    transaction
        .execute(
            "DELETE FROM outpost_capabilities WHERE outpost = ?1",
            params![outpost],
        )
        .map_err(storage)?;
    for cap in capabilities {
        transaction
            .execute(
                "INSERT INTO outpost_capabilities (outpost, host, kind, model, subscription)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (outpost, host, kind, model, subscription) DO NOTHING",
                params![
                    outpost,
                    &cap.host,
                    cap.kind.name(),
                    &cap.model,
                    cap.subscription.as_str(),
                ],
            )
            .map_err(storage)?;
    }
    Ok(())
}

pub(crate) fn save_quotas(
    transaction: &rusqlite::Connection,
    reports: &[QuotaReport],
) -> Result<(), Error> {
    for report in reports {
        transaction
            .execute(
                "INSERT INTO subscription_quotas
                    (subscription, utilization_pct, quota_window, resets_at_ms, cooldown_until_ms, reported_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (subscription) DO UPDATE SET
                    utilization_pct = excluded.utilization_pct,
                    quota_window = excluded.quota_window,
                    resets_at_ms = excluded.resets_at_ms,
                    cooldown_until_ms = excluded.cooldown_until_ms,
                    reported_at_ms = excluded.reported_at_ms
                 WHERE excluded.reported_at_ms >= subscription_quotas.reported_at_ms",
                params![
                    report.subscription.as_str(),
                    i64::from(report.utilization_pct),
                    &report.window,
                    report.resets_at_ms,
                    report.cooldown_until_ms,
                    report.reported_at_ms,
                ],
            )
            .map_err(storage)?;
    }
    Ok(())
}

impl Quotas for Sqlite {
    fn set_capabilities(&self, outpost: &str, capabilities: &[Capability]) -> Result<(), Error> {
        self.transact(|tx| save_capabilities(tx, outpost, capabilities))
    }

    fn capabilities(&self) -> Result<Vec<Capability>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare(
                "SELECT outpost, host, kind, model, subscription
                 FROM outpost_capabilities c
                 WHERE NOT EXISTS (SELECT 1 FROM advertised_pins p WHERE p.outpost = c.outpost)
                    OR EXISTS (SELECT 1 FROM available_agents a
                       WHERE a.outpost = c.outpost AND a.host = c.host AND a.agent = c.kind)
                 ORDER BY outpost, host, kind, model, subscription",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .map_err(storage)?;
        let mut out = Vec::new();
        for row in rows {
            let (outpost, host, kind_name, model, subscription) = row.map_err(storage)?;
            if let Some(kind) = AgentKind::from_name(&kind_name) {
                out.push(Capability {
                    outpost,
                    host,
                    kind,
                    model,
                    subscription: SubscriptionId::new(subscription),
                });
            }
        }
        Ok(out)
    }

    fn upsert_quotas(&self, reports: &[QuotaReport]) -> Result<(), Error> {
        self.transact(|tx| save_quotas(tx, reports))
    }

    fn quotas(&self) -> Result<BTreeMap<SubscriptionId, QuotaReport>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare(
                "SELECT subscription, utilization_pct, quota_window, resets_at_ms, cooldown_until_ms, reported_at_ms
                 FROM subscription_quotas
                 ORDER BY subscription",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(storage)?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (sub, util, window, resets_at_ms, cooldown_until_ms, reported_at_ms) =
                row.map_err(storage)?;
            let id = SubscriptionId::new(sub);
            let utilization_pct = u8::try_from(util.clamp(0, 100)).unwrap_or(100);
            out.insert(
                id.clone(),
                QuotaReport {
                    subscription: id,
                    utilization_pct,
                    window,
                    resets_at_ms,
                    cooldown_until_ms,
                    reported_at_ms,
                },
            );
        }
        Ok(out)
    }
}
