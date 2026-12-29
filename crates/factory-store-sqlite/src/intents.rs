//! Persisted Forge write Intents in SQLite.

use jidoka_domain::intent::{IntentKind, VisibleId};
use jidoka_factory_store::{Error, ForgeIntent, Intents};
use rusqlite::{OptionalExtension as _, Transaction, params};

use crate::engine::{Sqlite, storage};

struct RawIntent {
    id: String,
    project: String,
    kind: String,
    target: String,
    visible_id: String,
    body: String,
    decided_at: i64,
    completed_at: Option<i64>,
}

fn read_row(row: &rusqlite::Row<'_>) -> Result<RawIntent, rusqlite::Error> {
    Ok(RawIntent {
        id: row.get(0)?,
        project: row.get(1)?,
        kind: row.get(2)?,
        target: row.get(3)?,
        visible_id: row.get(4)?,
        body: row.get(5)?,
        decided_at: row.get(6)?,
        completed_at: row.get(7)?,
    })
}

fn decode_intent(raw: RawIntent) -> Result<ForgeIntent, Error> {
    let kind = IntentKind::from_name(&raw.kind)
        .ok_or_else(|| Error::Storage(format!("unknown intent kind {:?}", raw.kind)))?;
    let visible_id = VisibleId::parse(&raw.visible_id)
        .ok_or_else(|| Error::Storage(format!("invalid visible_id {:?}", raw.visible_id)))?;
    Ok(ForgeIntent {
        id: raw.id,
        project: raw.project,
        kind,
        target: raw.target,
        visible_id,
        body: raw.body,
        decided_at: raw.decided_at,
        completed_at: raw.completed_at,
    })
}

pub(crate) fn insert(tx: &Transaction<'_>, intent: &ForgeIntent) -> Result<bool, Error> {
    tx.execute(
        "INSERT INTO forge_intents (id, project, kind, target, visible_id, body, decided_at, completed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (id) DO NOTHING",
        params![
            &intent.id,
            &intent.project,
            intent.kind.as_str(),
            &intent.target,
            intent.visible_id.as_str(),
            &intent.body,
            intent.decided_at,
            intent.completed_at,
        ],
    )
    .map(|changed| changed != 0)
    .map_err(storage)
}

pub(crate) fn complete(tx: &Transaction<'_>, id: &str, at: i64) -> Result<bool, Error> {
    tx.execute(
        "UPDATE forge_intents SET completed_at = COALESCE(completed_at, ?2)
         WHERE id = ?1 AND retired_at IS NULL",
        params![id, at],
    )
    .map(|changed| changed != 0)
    .map_err(storage)
}

impl Intents for Sqlite {
    fn record_intent(&self, intent: &ForgeIntent) -> Result<(), Error> {
        self.transact(|tx| insert(tx, intent).map(|_| ()))
    }

    fn intent_by_id(&self, id: &str) -> Result<Option<ForgeIntent>, Error> {
        let connection = self.lock()?;
        connection
            .query_row(
                "SELECT id, project, kind, target, visible_id, body, decided_at, completed_at
                 FROM forge_intents WHERE id = ?1",
                params![id],
                read_row,
            )
            .optional()
            .map_err(storage)?
            .map(decode_intent)
            .transpose()
    }

    fn pending_intents(&self, project: &str) -> Result<Vec<ForgeIntent>, Error> {
        let connection = self.lock()?;
        let mut stmt = connection
            .prepare(
                "SELECT id, project, kind, target, visible_id, body, decided_at, completed_at
                 FROM forge_intents
                 WHERE project = ?1 AND completed_at IS NULL AND retired_at IS NULL
                 ORDER BY decided_at, id",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map(params![project], read_row)
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        rows.into_iter().map(decode_intent).collect()
    }

    fn complete_intent(&self, id: &str, completed_at: i64) -> Result<(), Error> {
        self.transact(|tx| complete(tx, id, completed_at).map(|_| ()))
    }
}
