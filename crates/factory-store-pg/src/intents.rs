//! Persisted Forge write Intents in Postgres.

use jidoka_domain::intent::{IntentKind, VisibleId};
use jidoka_factory_store::{Error, ForgeIntent, Intents};
use postgres::Transaction;

use crate::engine::{Postgres, storage};

fn intent_of(row: &postgres::Row) -> Result<ForgeIntent, Error> {
    let kind_name: String = row.get(2);
    let vis_raw: String = row.get(4);
    let kind = IntentKind::from_name(&kind_name)
        .ok_or_else(|| Error::Storage(format!("unknown intent kind {kind_name:?}")))?;
    let visible_id = VisibleId::parse(&vis_raw)
        .ok_or_else(|| Error::Storage(format!("invalid visible_id {vis_raw:?}")))?;
    Ok(ForgeIntent {
        id: row.get(0),
        project: row.get(1),
        kind,
        target: row.get(3),
        visible_id,
        body: row.get(5),
        decided_at: row.get(6),
        completed_at: row.get(7),
    })
}

pub(crate) fn insert(tx: &mut Transaction<'_>, intent: &ForgeIntent) -> Result<bool, Error> {
    tx.execute(
        "INSERT INTO forge_intents (id, project, kind, target, visible_id, body, decided_at, completed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (id) DO NOTHING",
        &[
            &intent.id,
            &intent.project,
            &intent.kind.as_str(),
            &intent.target,
            &intent.visible_id.as_str(),
            &intent.body,
            &intent.decided_at,
            &intent.completed_at,
        ],
    )
    .map(|changed| changed != 0)
    .map_err(storage)
}

pub(crate) fn complete(tx: &mut Transaction<'_>, id: &str, at: i64) -> Result<bool, Error> {
    tx.execute(
        "UPDATE forge_intents SET completed_at = COALESCE(completed_at, $2)
         WHERE id = $1 AND retired_at IS NULL",
        &[&id, &at],
    )
    .map(|changed| changed != 0)
    .map_err(storage)
}

impl Intents for Postgres {
    fn record_intent(&self, intent: &ForgeIntent) -> Result<(), Error> {
        self.transact(|tx| insert(tx, intent).map(|_| ()))
    }

    fn intent_by_id(&self, id: &str) -> Result<Option<ForgeIntent>, Error> {
        let mut client = self.lock()?;
        client
            .query_opt(
                "SELECT id, project, kind, target, visible_id, body, decided_at, completed_at
                 FROM forge_intents WHERE id = $1",
                &[&id],
            )
            .map_err(storage)?
            .as_ref()
            .map(intent_of)
            .transpose()
    }

    fn pending_intents(&self, project: &str) -> Result<Vec<ForgeIntent>, Error> {
        let mut client = self.lock()?;
        let rows = client
            .query(
                "SELECT id, project, kind, target, visible_id, body, decided_at, completed_at
                 FROM forge_intents
                 WHERE project = $1 AND completed_at IS NULL AND retired_at IS NULL
                 ORDER BY decided_at, id",
                &[&project],
            )
            .map_err(storage)?;
        rows.iter().map(intent_of).collect()
    }

    fn complete_intent(&self, id: &str, completed_at: i64) -> Result<(), Error> {
        self.transact(|tx| complete(tx, id, completed_at).map(|_| ()))
    }
}
