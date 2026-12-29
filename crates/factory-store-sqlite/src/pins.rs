//! Pins and the advertisement that makes an Agent eligible, written under the store's writer lock.

use jidoka_domain::provisioning::admits_pin;
use jidoka_factory_store::{Advertisement, AgentPin, AgentPins, Error};
use rusqlite::{Transaction, params};

use crate::engine::storage;

pub(crate) fn load(tx: &rusqlite::Connection) -> Result<AgentPins, Error> {
    let (revision, raw): (i64, String) = tx
        .query_row("SELECT revision, pins FROM pin_revision", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(storage)?;
    let pins = serde_json::from_str(&raw).map_err(|why| Error::Storage(why.to_string()))?;
    Ok(AgentPins { revision, pins })
}

pub(crate) fn replace(tx: &Transaction<'_>, pins: &[AgentPin], at: i64) -> Result<(), Error> {
    AgentPins::validate(pins)?;
    let previous = load(tx)?;
    if !previous.changed(pins) {
        return Ok(());
    }
    let raw = serde_json::to_string(pins).map_err(|why| Error::Storage(why.to_string()))?;
    tx.execute(
        "UPDATE pin_revision SET revision = revision + 1, pins = ?1",
        params![raw],
    )
    .map_err(storage)?;
    tx.execute("DELETE FROM kinds", params![])
        .map_err(storage)?;
    // The revision join withdraws managed capabilities. Keep their Host restrictions
    // until the Outpost explicitly replaces them, even across a pin change.
    tx.execute(
        "DELETE FROM outpost_capabilities WHERE NOT EXISTS (
            SELECT 1 FROM advertised_pins p WHERE p.outpost = outpost_capabilities.outpost)",
        [],
    )
    .map_err(storage)?;
    for old in previous.pins {
        if !pins.iter().any(|pin| pin.agent == old.agent) {
            crate::failures::withdraw_agent(tx, &old.agent, at)?;
        }
    }
    Ok(())
}

pub(crate) fn save_kinds(
    tx: &Transaction<'_>,
    outpost: &str,
    kinds: &[String],
) -> Result<(), Error> {
    let mut sorted: Vec<_> = kinds.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    tx.execute(
        "INSERT INTO kinds (outpost, names) VALUES (?1, ?2)
        ON CONFLICT (outpost) DO UPDATE SET names = excluded.names",
        params![outpost, sorted.join("\n")],
    )
    .map_err(storage)?;
    Ok(())
}

pub(crate) fn kinds(tx: &rusqlite::Connection, outpost: &str) -> Result<Vec<String>, Error> {
    let names: String = tx.query_row("SELECT CASE WHEN EXISTS (SELECT 1 FROM advertised_pins WHERE outpost = ?1)
        THEN COALESCE((SELECT group_concat(agent, char(10)) FROM (
            SELECT DISTINCT agent FROM available_agents WHERE outpost = ?1 AND agent <> '' ORDER BY agent
        ) AS agents), '')
        ELSE COALESCE((SELECT names FROM kinds WHERE outpost = ?1), '') END", params![outpost], |row| row.get(0)).map_err(storage)?;
    Ok(names.lines().map(str::to_owned).collect())
}

pub(crate) fn hosts(
    tx: &rusqlite::Connection,
    outpost: &str,
    agent: Option<&str>,
) -> Result<Vec<String>, Error> {
    let mut stmt = tx.prepare("SELECT h.name FROM hosts h WHERE h.outpost = ?1
        AND (?2 IS NULL OR (?2 <> '' AND (SELECT revision FROM pin_revision) = 0 AND NOT EXISTS (
            SELECT 1 FROM advertised_pins p WHERE p.outpost = ?1)) OR EXISTS (
                SELECT 1 FROM available_agents a WHERE a.outpost = ?1 AND a.host = h.name AND a.agent = ?2))
        ORDER BY h.name").map_err(storage)?;
    stmt.query_map(params![outpost, agent], |row| row.get(0))
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)
}

fn publish_agents(tx: &Transaction<'_>, outpost: &str, ad: &Advertisement) -> Result<bool, Error> {
    if ad.unmanaged {
        save_kinds(tx, outpost, &ad.kinds)?;
    } else {
        let kept;
        let names: Vec<_> = if let Some(hosts) = &ad.hosts {
            hosts.iter().map(|(name, ..)| name.as_str()).collect()
        } else {
            kept = hosts(tx, outpost, None)?;
            kept.iter().map(String::as_str).collect()
        };
        if (names.is_empty() && (!ad.kinds.is_empty() || ad.explicit_program))
            || ad
                .capabilities
                .iter()
                .flatten()
                .any(|cap| !names.contains(&cap.host.as_str()))
        {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO advertised_pins (outpost, revision) VALUES (?1, ?2)
            ON CONFLICT (outpost) DO UPDATE SET revision = excluded.revision",
            params![outpost, ad.revision.unwrap_or(-1)],
        )
        .map_err(storage)?;
        tx.execute(
            "DELETE FROM advertised_agents WHERE outpost = ?1",
            params![outpost],
        )
        .map_err(storage)?;
        for name in ad
            .kinds
            .iter()
            .map(String::as_str)
            .chain(ad.explicit_program.then_some(""))
        {
            tx.execute("INSERT INTO advertised_agents (outpost, agent) VALUES (?1, ?2) ON CONFLICT DO NOTHING", params![outpost, name]).map_err(storage)?;
        }
    }
    Ok(true)
}

pub(crate) fn publish(
    tx: &Transaction<'_>,
    outpost: &str,
    ad: &Advertisement,
) -> Result<bool, Error> {
    if !ad.matches(&load(tx)?) || !publish_agents(tx, outpost, ad)? {
        return Ok(false);
    }
    if let Some(hosts) = &ad.hosts {
        crate::fleet::save_hosts(tx, outpost, hosts)?;
    }
    if let Some(capabilities) = &ad.capabilities {
        crate::quotas::save_capabilities(tx, outpost, capabilities)?;
    }
    crate::quotas::save_quotas(tx, &ad.quotas)?;
    if let Some((version, sha, at)) = &ad.version {
        crate::updates::save_version(tx, outpost, version, sha.as_deref(), *at)?;
    }
    Ok(true)
}

pub(crate) fn managed(tx: &Transaction<'_>, outpost: &str) -> Result<bool, Error> {
    tx.query_row("SELECT revision > 0 OR EXISTS (SELECT 1 FROM advertised_pins WHERE outpost = ?1) FROM pin_revision", params![outpost], |row| row.get(0)).map_err(storage)
}

pub(crate) fn explicit(tx: &Transaction<'_>, outpost: &str) -> Result<bool, Error> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM available_agents WHERE outpost = ?1 AND agent = '')",
        params![outpost],
        |row| row.get(0),
    )
    .map_err(storage)
}

pub(crate) fn eligible(
    tx: &Transaction<'_>,
    outpost: &str,
    host: &str,
    agent: &str,
) -> Result<bool, Error> {
    if !managed(tx, outpost)? {
        return tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM hosts WHERE outpost = ?1 AND name = ?2)",
                params![outpost, host],
                |row| row.get(0),
            )
            .map_err(storage);
    }
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM available_agents
            WHERE outpost = ?1 AND host = ?2 AND agent = ?3)",
        params![outpost, host, agent],
        |row| row.get(0),
    )
    .map_err(storage)
}

pub(crate) fn verified(
    tx: &Transaction<'_>,
    outpost: &str,
    host: &str,
    agent: &str,
    revision: i64,
) -> Result<bool, Error> {
    let current = tx
        .query_row("SELECT revision FROM pin_revision", params![], |row| {
            row.get(0)
        })
        .map_err(storage)?;
    let advertised = tx
        .query_row(
            "SELECT (SELECT revision FROM advertised_pins WHERE outpost = ?1)",
            params![outpost],
            |row| row.get(0),
        )
        .map_err(storage)?;
    let verified = eligible(tx, outpost, host, agent)?.then_some(revision);
    Ok(admits_pin(current, verified, advertised))
}
