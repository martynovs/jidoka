//! Pins and the advertisement that makes an Agent eligible, written under the store's writer lock.

use jidoka_domain::provisioning::admits_pin;
use jidoka_factory_store::{Advertisement, AgentPin, AgentPins, Error};
use postgres::Transaction;

use crate::engine::storage;

pub(crate) fn load(tx: &mut impl postgres::GenericClient) -> Result<AgentPins, Error> {
    let row = tx
        .query_one("SELECT revision, pins FROM pin_revision", &[])
        .map_err(storage)?;
    let revision = row.get(0);
    let raw: &str = row.get(1);
    let pins = serde_json::from_str(raw).map_err(|why| Error::Storage(why.to_string()))?;
    Ok(AgentPins { revision, pins })
}

pub(crate) fn replace(tx: &mut Transaction<'_>, pins: &[AgentPin], at: i64) -> Result<(), Error> {
    AgentPins::validate(pins)?;
    let previous = load(tx)?;
    if !previous.changed(pins) {
        return Ok(());
    }
    let raw = serde_json::to_string(pins).map_err(|why| Error::Storage(why.to_string()))?;
    tx.execute(
        "UPDATE pin_revision SET revision = revision + 1, pins = $1",
        &[&raw],
    )
    .map_err(storage)?;
    tx.execute("DELETE FROM kinds", &[]).map_err(storage)?;
    // The revision join withdraws managed capabilities. Keep their Host restrictions
    // until the Outpost explicitly replaces them, even across a pin change.
    tx.execute(
        "DELETE FROM outpost_capabilities WHERE NOT EXISTS (
            SELECT 1 FROM advertised_pins p WHERE p.outpost = outpost_capabilities.outpost)",
        &[],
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
    tx: &mut Transaction<'_>,
    outpost: &str,
    kinds: &[String],
) -> Result<(), Error> {
    let mut sorted: Vec<_> = kinds.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    tx.execute(
        "INSERT INTO kinds (outpost, names) VALUES ($1, $2)
        ON CONFLICT (outpost) DO UPDATE SET names = excluded.names",
        &[&outpost, &sorted.join("\n")],
    )
    .map_err(storage)?;
    Ok(())
}

pub(crate) fn kinds(
    tx: &mut impl postgres::GenericClient,
    outpost: &str,
) -> Result<Vec<String>, Error> {
    let names: String = tx.query_one("SELECT CASE WHEN EXISTS (SELECT 1 FROM advertised_pins WHERE outpost = $1)
        THEN COALESCE((SELECT string_agg(agent, chr(10)) FROM (
            SELECT DISTINCT agent FROM available_agents WHERE outpost = $1 AND agent <> '' ORDER BY agent
        ) AS agents), '')
        ELSE COALESCE((SELECT names FROM kinds WHERE outpost = $1), '') END", &[&outpost]).map(|row| row.get(0)).map_err(storage)?;
    Ok(names.lines().map(str::to_owned).collect())
}

pub(crate) fn hosts(
    tx: &mut impl postgres::GenericClient,
    outpost: &str,
    agent: Option<&str>,
) -> Result<Vec<String>, Error> {
    Ok(tx.query("SELECT h.name FROM hosts h WHERE h.outpost = $1
        AND ($2::TEXT IS NULL OR ($2 <> '' AND (SELECT revision FROM pin_revision) = 0 AND NOT EXISTS (
            SELECT 1 FROM advertised_pins p WHERE p.outpost = $1)) OR EXISTS (
                SELECT 1 FROM available_agents a WHERE a.outpost = $1 AND a.host = h.name AND a.agent = $2))
        ORDER BY h.name COLLATE \"C\"", &[&outpost, &agent]).map_err(storage)?.iter().map(|row| row.get(0)).collect())
}

fn publish_agents(
    tx: &mut Transaction<'_>,
    outpost: &str,
    ad: &Advertisement,
) -> Result<bool, Error> {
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
            "INSERT INTO advertised_pins (outpost, revision) VALUES ($1, $2)
            ON CONFLICT (outpost) DO UPDATE SET revision = excluded.revision",
            &[&outpost, &ad.revision.unwrap_or(-1)],
        )
        .map_err(storage)?;
        tx.execute(
            "DELETE FROM advertised_agents WHERE outpost = $1",
            &[&outpost],
        )
        .map_err(storage)?;
        for name in ad
            .kinds
            .iter()
            .map(String::as_str)
            .chain(ad.explicit_program.then_some(""))
        {
            tx.execute("INSERT INTO advertised_agents (outpost, agent) VALUES ($1, $2) ON CONFLICT DO NOTHING", &[&outpost, &name]).map_err(storage)?;
        }
    }
    Ok(true)
}

pub(crate) fn publish(
    tx: &mut Transaction<'_>,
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

pub(crate) fn managed(tx: &mut Transaction<'_>, outpost: &str) -> Result<bool, Error> {
    tx.query_one("SELECT revision > 0 OR EXISTS (SELECT 1 FROM advertised_pins WHERE outpost = $1) FROM pin_revision", &[&outpost]).map(|row| row.get(0)).map_err(storage)
}

pub(crate) fn explicit(tx: &mut Transaction<'_>, outpost: &str) -> Result<bool, Error> {
    tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM available_agents WHERE outpost = $1 AND agent = '')",
        &[&outpost],
    )
    .map(|row| row.get(0))
    .map_err(storage)
}

pub(crate) fn eligible(
    tx: &mut Transaction<'_>,
    outpost: &str,
    host: &str,
    agent: &str,
) -> Result<bool, Error> {
    if !managed(tx, outpost)? {
        return tx
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM hosts WHERE outpost = $1 AND name = $2)",
                &[&outpost, &host],
            )
            .map(|row| row.get(0))
            .map_err(storage);
    }
    tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM available_agents
            WHERE outpost = $1 AND host = $2 AND agent = $3)",
        &[&outpost, &host, &agent],
    )
    .map(|row| row.get(0))
    .map_err(storage)
}

pub(crate) fn verified(
    tx: &mut Transaction<'_>,
    outpost: &str,
    host: &str,
    agent: &str,
    revision: i64,
) -> Result<bool, Error> {
    let current = tx
        .query_one("SELECT revision FROM pin_revision", &[])
        .map(|row| row.get(0))
        .map_err(storage)?;
    let advertised = tx
        .query_one(
            "SELECT (SELECT revision FROM advertised_pins WHERE outpost = $1)",
            &[&outpost],
        )
        .map(|row| row.get(0))
        .map_err(storage)?;
    let verified = eligible(tx, outpost, host, agent)?.then_some(revision);
    Ok(admits_pin(current, verified, advertised))
}
