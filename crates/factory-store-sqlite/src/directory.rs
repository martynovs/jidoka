//! The directory of Users in SQLite: it is read whole, the rules of `jidoka_auth::Directory` are applied to it, and the result replaces the
//! tables with one Event in one transaction. A directory is a few dozen rows, so a change costs no more than that.

use jidoka_auth::{ProjectId, UserId};
use jidoka_factory_store::{
    AccessRefusal, Admins, Directory, DirectoryRows, Error, People, Snapshot,
};
use rusqlite::{Connection, Transaction, params};

use crate::engine::{Sqlite, signed, storage, unsigned};

/// Every row of a query, each as `read` makes it.
fn all<T>(
    connection: &Connection,
    sql: &str,
    read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, Error> {
    connection
        .prepare(sql)
        .map_err(storage)?
        .query_map([], read)
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)
}

pub(crate) fn load(connection: &Connection) -> Result<DirectoryRows, Error> {
    let users = all(
        connection,
        "SELECT id, forge, account_id, username, factory_admin FROM people ORDER BY id",
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, bool>(4)?,
            ))
        },
    )?;
    let passkeys = all(
        connection,
        "SELECT person, credential FROM passkeys ORDER BY person, credential",
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
    )?;
    let grants = all(
        connection,
        "SELECT project, person, access FROM grants ORDER BY project, person",
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    let outposts = all(
        connection,
        "SELECT endpoint, owner FROM registered_outposts ORDER BY endpoint",
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    )?;
    Ok(DirectoryRows {
        users: users
            .into_iter()
            .map(|(id, forge, account, username, admin)| {
                Ok((unsigned(id)?, forge, account, username, admin))
            })
            .collect::<Result<_, Error>>()?,
        passkeys: passkeys
            .into_iter()
            .map(|(person, credential)| Ok((unsigned(person)?, credential)))
            .collect::<Result<_, Error>>()?,
        invitations: all(
            connection,
            "SELECT forge, username, expires_at FROM invitations ORDER BY ord",
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?,
        claimed: all(
            connection,
            "SELECT forge, username FROM claimed_names ORDER BY forge, username",
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?,
        grants: grants
            .into_iter()
            .map(|(project, person, access)| Ok((project, unsigned(person)?, access)))
            .collect::<Result<_, Error>>()?,
        outposts: outposts
            .into_iter()
            .map(|(endpoint, owner)| Ok((endpoint, unsigned(owner)?)))
            .collect::<Result<_, Error>>()?,
    })
}

pub(crate) fn directory_of(rows: DirectoryRows, admins: &Admins) -> Result<Directory, Error> {
    Ok(Directory::restore(
        Snapshot::try_from(rows).map_err(Error::Storage)?,
        admins,
    ))
}

pub(crate) fn replace(transaction: &Transaction<'_>, rows: &DirectoryRows) -> Result<(), Error> {
    for table in [
        "people",
        "passkeys",
        "invitations",
        "claimed_names",
        "grants",
        "registered_outposts",
    ] {
        transaction
            .execute(&format!("DELETE FROM {table}"), [])
            .map_err(storage)?;
    }
    for (id, forge, account, username, admin) in &rows.users {
        transaction
            .execute(
                "INSERT INTO people (id, forge, account_id, username, factory_admin) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![signed(*id)?, forge, account, username, admin],
            )
            .map_err(storage)?;
    }
    for (person, credential) in &rows.passkeys {
        transaction
            .execute(
                "INSERT INTO passkeys (person, credential) VALUES (?1, ?2)",
                params![signed(*person)?, credential],
            )
            .map_err(storage)?;
    }
    for (order, (forge, username, expires)) in rows.invitations.iter().enumerate() {
        transaction
            .execute(
                "INSERT INTO invitations (ord, forge, username, expires_at) VALUES (?1, ?2, ?3, ?4)",
                params![signed(u64::try_from(order).unwrap_or_default())?, forge, username, expires],
            )
            .map_err(storage)?;
    }
    for (forge, username) in &rows.claimed {
        transaction
            .execute(
                "INSERT INTO claimed_names (forge, username) VALUES (?1, ?2)",
                params![forge, username],
            )
            .map_err(storage)?;
    }
    for (project, person, access) in &rows.grants {
        transaction
            .execute(
                "INSERT INTO grants (project, person, access) VALUES (?1, ?2, ?3)",
                params![project, signed(*person)?, access],
            )
            .map_err(storage)?;
    }
    for (endpoint, owner) in &rows.outposts {
        transaction
            .execute(
                "INSERT INTO registered_outposts (endpoint, owner) VALUES (?1, ?2)",
                params![endpoint, signed(*owner)?],
            )
            .map_err(storage)?;
    }
    Ok(())
}

impl People for Sqlite {
    fn directory(&self, admins: &Admins) -> Result<Directory, Error> {
        // One read transaction, so that the tables are of one version even while another process replaces them.
        let connection = self.lock()?;
        let transaction = connection.unchecked_transaction().map_err(storage)?;
        directory_of(load(&transaction)?, admins)
    }

    fn change_directory(
        &self,
        admins: &Admins,
        at: i64,
        what: &str,
        change: &mut dyn FnMut(&mut Directory) -> Result<(), AccessRefusal>,
    ) -> Result<(), Error> {
        self.transact(|transaction| {
            apply(transaction, admins, at, what, change, None)?;
            // An in-flight Input observation cannot outlive the Project Access it was based on.
            transaction
                .execute(
                    "UPDATE forge_input_epochs SET epoch = epoch + 1 WHERE issue = ''",
                    [],
                )
                .map_err(storage)?;
            Ok(())
        })
    }

    fn register_passkey(
        &self,
        admins: &Admins,
        at: i64,
        user: UserId,
        credential: &[u8],
        record: &str,
    ) -> Result<(), Error> {
        self.transact(|transaction| {
            apply(
                transaction,
                admins,
                at,
                "passkey registered",
                &mut |directory| directory.register_passkey(user, credential),
                Some((credential, record)),
            )
        })
    }

    fn passkey_records(&self, user: UserId) -> Result<Vec<(Vec<u8>, String)>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT r.credential, r.record FROM passkey_records r
                 JOIN passkeys p ON p.credential = r.credential
                 WHERE p.person = ?1 ORDER BY r.credential",
            )
            .map_err(storage)?;
        statement
            .query_map(params![signed(user.0)?], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)
    }

    fn update_passkey_record(&self, credential: &[u8], record: &str) -> Result<(), Error> {
        self.lock()?
            .execute(
                "UPDATE passkey_records SET record = ?2 WHERE credential = ?1",
                params![credential, record],
            )
            .map(drop)
            .map_err(storage)
    }
}

fn retire_unrouted_git_access(
    transaction: &Transaction<'_>,
    directory: &Directory,
    before: &Snapshot,
) -> Result<(), Error> {
    let rows = all(
        transaction,
        "SELECT project, outpost FROM forge_keys WHERE NOT revoking
         UNION SELECT substr(c.issue, 1, instr(c.issue, '#') - 1), h.outpost
         FROM worker_hosts h JOIN commands c ON c.worker = h.worker AND c.status = 'offered'
         WHERE instr(c.issue, '#') > 0 AND NOT (c.role = 'coordinator' AND c.issue LIKE '%#0')",
        |row| Ok((ProjectId(row.get(0)?), row.get::<_, String>(1)?)),
    )?;
    for (project, outpost) in rows {
        if before.outposts.get(&outpost) != directory.outposts().get(&outpost)
            || !directory.routes(&outpost, &project)
        {
            transaction
                .execute(
                    "UPDATE forge_keys SET revoking = TRUE WHERE project = ?1 AND outpost = ?2 AND NOT revoking",
                    params![project.0, outpost],
                )
                .map_err(storage)?;
            transaction
                .execute(
                    "DELETE FROM worker_hosts WHERE outpost = ?2 AND worker IN (
                    SELECT worker FROM commands WHERE status = 'offered'
                      AND substr(issue, 1, instr(issue, '#') - 1) = ?1
                      AND NOT (role = 'coordinator' AND issue LIKE '%#0')
                )",
                    params![project.0, outpost],
                )
                .map_err(storage)?;
        }
    }
    Ok(())
}

/// Apply access changes, releasing unclaimed Worker offers and retiring Forge keys in the same transaction.
fn apply(
    transaction: &Transaction<'_>,
    admins: &Admins,
    at: i64,
    what: &str,
    change: &mut dyn FnMut(&mut Directory) -> Result<(), AccessRefusal>,
    record: Option<(&[u8], &str)>,
) -> Result<(), Error> {
    let mut directory = directory_of(load(transaction)?, admins)?;
    let before = directory.snapshot();
    change(&mut directory).map_err(Error::Access)?;
    let after = directory.snapshot();
    replace(transaction, &DirectoryRows::from(&after))?;
    retire_unrouted_git_access(transaction, &directory, &before)?;
    let mut ended = 0;
    for user in jidoka_auth::passkeys_dropped(&before, &after) {
        ended += transaction
            .execute(
                "DELETE FROM sign_ins WHERE person = ?1",
                params![signed(user.0)?],
            )
            .map_err(storage)?;
    }
    transaction
        .execute(
            "DELETE FROM passkey_records WHERE credential NOT IN (SELECT credential FROM passkeys)",
            [],
        )
        .map_err(storage)?;
    if let Some((credential, record)) = record {
        transaction
            .execute(
                "INSERT INTO passkey_records (credential, record) VALUES (?1, ?2)
                 ON CONFLICT (credential) DO UPDATE SET record = excluded.record",
                params![credential, record],
            )
            .map_err(storage)?;
    }
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![
                at,
                "access_changed",
                serde_json::json!({"what": what, "ended_sign_ins": ended}).to_string()
            ],
        )
        .map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_that_is_gone_and_a_row_that_is_not_a_directory_are_storage_errors() {
        let admins: [(String, String); 0] = [];
        for table in [
            "people",
            "passkeys",
            "invitations",
            "claimed_names",
            "grants",
            "registered_outposts",
        ] {
            let store = Sqlite::memory().unwrap();
            store
                .lock()
                .unwrap()
                .execute_batch(&format!("DROP TABLE {table}"))
                .unwrap();
            assert!(
                matches!(store.directory(&admins), Err(Error::Storage(_))),
                "{table}"
            );
            let changed = store.change_directory(&admins, 1, "x", &mut |_| Ok(()));
            assert!(matches!(changed, Err(Error::Storage(_))), "{table}");
        }
        for (sql, what) in [
            (
                "INSERT INTO people VALUES (-1, 'f', 'i', 'u', 0)",
                "a User with a negative number",
            ),
            (
                "INSERT INTO passkeys VALUES (-1, x'00')",
                "a passkey with a negative number",
            ),
            (
                "INSERT INTO grants VALUES ('p', -1, 'read')",
                "a grant with a negative number",
            ),
            (
                "INSERT INTO registered_outposts VALUES ('o', -1)",
                "an Outpost with a negative owner",
            ),
            (
                "INSERT INTO grants VALUES ('p', 1, 'owner')",
                "a grant that is not one",
            ),
        ] {
            let store = Sqlite::memory().unwrap();
            store.lock().unwrap().execute_batch(sql).unwrap();
            assert!(
                matches!(store.directory(&admins), Err(Error::Storage(_))),
                "{what}"
            );
        }
    }
}
