//! The directory of Users in Postgres: it is read whole, the rules of `jidoka_auth::Directory` are applied to it, and the result replaces the
//! tables with one Event in one transaction, as on SQLite.

use jidoka_auth::{ProjectId, UserId};
use jidoka_factory_store::{
    AccessRefusal, Admins, Directory, DirectoryRows, Error, People, Snapshot,
};
use postgres::{GenericClient, Transaction};

use crate::engine::{Postgres, signed, storage, unsigned};

pub(crate) fn load(client: &mut impl GenericClient) -> Result<DirectoryRows, Error> {
    let mut rows = DirectoryRows::default();
    for row in client
        .query(
            "SELECT id, forge, account_id, username, factory_admin FROM people ORDER BY id",
            &[],
        )
        .map_err(storage)?
    {
        rows.users.push((
            unsigned(row.get(0))?,
            row.get(1),
            row.get(2),
            row.get(3),
            row.get(4),
        ));
    }
    for row in client
        .query(
            "SELECT person, credential FROM passkeys ORDER BY person, credential",
            &[],
        )
        .map_err(storage)?
    {
        rows.passkeys.push((unsigned(row.get(0))?, row.get(1)));
    }
    for row in client
        .query(
            "SELECT forge, username, expires_at FROM invitations ORDER BY ord",
            &[],
        )
        .map_err(storage)?
    {
        rows.invitations.push((row.get(0), row.get(1), row.get(2)));
    }
    for row in client
        .query(
            "SELECT forge, username FROM claimed_names ORDER BY forge, username",
            &[],
        )
        .map_err(storage)?
    {
        rows.claimed.push((row.get(0), row.get(1)));
    }
    for row in client
        .query(
            "SELECT project, person, access FROM grants ORDER BY project, person",
            &[],
        )
        .map_err(storage)?
    {
        rows.grants
            .push((row.get(0), unsigned(row.get(1))?, row.get(2)));
    }
    for row in client
        .query(
            "SELECT endpoint, owner FROM registered_outposts ORDER BY endpoint",
            &[],
        )
        .map_err(storage)?
    {
        rows.outposts.push((row.get(0), unsigned(row.get(1))?));
    }
    Ok(rows)
}

pub(crate) fn directory_of(rows: DirectoryRows, admins: &Admins) -> Result<Directory, Error> {
    Ok(Directory::restore(
        Snapshot::try_from(rows).map_err(Error::Storage)?,
        admins,
    ))
}

pub(crate) fn replace(
    transaction: &mut Transaction<'_>,
    rows: &DirectoryRows,
) -> Result<(), Error> {
    for table in [
        "people",
        "passkeys",
        "invitations",
        "claimed_names",
        "grants",
        "registered_outposts",
    ] {
        transaction
            .execute(&format!("DELETE FROM {table}"), &[])
            .map_err(storage)?;
    }
    for (id, forge, account, username, admin) in &rows.users {
        transaction
            .execute(
                "INSERT INTO people (id, forge, account_id, username, factory_admin) VALUES ($1, $2, $3, $4, $5)",
                &[&signed(*id)?, forge, account, username, admin],
            )
            .map_err(storage)?;
    }
    for (person, credential) in &rows.passkeys {
        transaction
            .execute(
                "INSERT INTO passkeys (person, credential) VALUES ($1, $2)",
                &[&signed(*person)?, credential],
            )
            .map_err(storage)?;
    }
    for (order, (forge, username, expires)) in rows.invitations.iter().enumerate() {
        transaction
            .execute(
                "INSERT INTO invitations (ord, forge, username, expires_at) VALUES ($1, $2, $3, $4)",
                &[&signed(u64::try_from(order).unwrap_or_default())?, forge, username, expires],
            )
            .map_err(storage)?;
    }
    for (forge, username) in &rows.claimed {
        transaction
            .execute(
                "INSERT INTO claimed_names (forge, username) VALUES ($1, $2)",
                &[forge, username],
            )
            .map_err(storage)?;
    }
    for (project, person, access) in &rows.grants {
        transaction
            .execute(
                "INSERT INTO grants (project, person, access) VALUES ($1, $2, $3)",
                &[project, &signed(*person)?, access],
            )
            .map_err(storage)?;
    }
    for (endpoint, owner) in &rows.outposts {
        transaction
            .execute(
                "INSERT INTO registered_outposts (endpoint, owner) VALUES ($1, $2)",
                &[endpoint, &signed(*owner)?],
            )
            .map_err(storage)?;
    }
    Ok(())
}

impl People for Postgres {
    fn directory(&self, admins: &Admins) -> Result<Directory, Error> {
        // One repeatable-read transaction, so that the tables are of one version even while another Factory replaces them.
        let mut client = self.lock()?;
        let mut transaction = client
            .build_transaction()
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .map_err(storage)?;
        let rows = load(&mut transaction)?;
        transaction.commit().map_err(storage)?;
        directory_of(rows, admins)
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
                    &[],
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
        let rows = self
            .lock()?
            .query(
                "SELECT r.credential, r.record FROM passkey_records r
                 JOIN passkeys p ON p.credential = r.credential
                 WHERE p.person = $1 ORDER BY r.credential",
                &[&signed(user.0)?],
            )
            .map_err(storage)?;
        Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
    }

    fn update_passkey_record(&self, credential: &[u8], record: &str) -> Result<(), Error> {
        self.lock()?
            .execute(
                "UPDATE passkey_records SET record = $2 WHERE credential = $1",
                &[&credential, &record],
            )
            .map(drop)
            .map_err(storage)
    }
}

fn retire_unrouted_git_access(
    transaction: &mut Transaction<'_>,
    directory: &Directory,
    before: &Snapshot,
) -> Result<(), Error> {
    let rows = transaction
        .query(
            "SELECT project, outpost FROM forge_keys WHERE NOT revoking
             UNION SELECT split_part(c.issue, '#', 1), h.outpost
             FROM worker_hosts h JOIN commands c ON c.worker = h.worker AND c.status = 'offered'
             WHERE strpos(c.issue, '#') > 0 AND NOT (c.role = 'coordinator' AND c.issue LIKE '%#0')",
            &[],
        )
        .map_err(storage)?;
    for row in rows {
        let project = ProjectId(row.get(0));
        let outpost: &str = row.get(1);
        if before.outposts.get(outpost) != directory.outposts().get(outpost)
            || !directory.routes(outpost, &project)
        {
            transaction
                .execute(
                    "UPDATE forge_keys SET revoking = TRUE WHERE project = $1 AND outpost = $2 AND NOT revoking",
                    &[&project.0, &outpost],
                )
                .map_err(storage)?;
            transaction
                .execute(
                    "DELETE FROM worker_hosts WHERE outpost = $2 AND worker IN (
                    SELECT worker FROM commands WHERE status = 'offered'
                      AND split_part(issue, '#', 1) = $1
                      AND NOT (role = 'coordinator' AND issue LIKE '%#0')
                )",
                    &[&project.0, &outpost],
                )
                .map_err(storage)?;
        }
    }
    Ok(())
}

/// Apply access changes, releasing unclaimed Worker offers and retiring Forge keys in the same transaction.
fn apply(
    transaction: &mut Transaction<'_>,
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
                "DELETE FROM sign_ins WHERE person = $1",
                &[&signed(user.0)?],
            )
            .map_err(storage)?;
    }
    transaction
        .execute(
            "DELETE FROM passkey_records WHERE credential NOT IN (SELECT credential FROM passkeys)",
            &[],
        )
        .map_err(storage)?;
    if let Some((credential, record)) = record {
        transaction
            .execute(
                "INSERT INTO passkey_records (credential, record) VALUES ($1, $2)
                 ON CONFLICT (credential) DO UPDATE SET record = excluded.record",
                &[&credential, &record],
            )
            .map_err(storage)?;
    }
    let body = serde_json::json!({"what": what, "ended_sign_ins": ended}).to_string();
    transaction
        .execute(
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events",
            &[&at, &"access_changed", &body],
        )
        .map_err(storage)?;
    Ok(())
}
