//! Integration tests for Factory admin self-update HTTP API, runner, and Web UI controls.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use jidoka_auth::{Account, UserId};
use jidoka_factory_cli::ui::{CallerFuture, Callers, Ui};
use jidoka_factory_cli::update::{FactoryUpdater, parse_command_argv};
use jidoka_factory_store::{People as _, Updates as _};
use jidoka_factory_store_sqlite::Sqlite;
use serde_json::Value;

struct FixedCaller(Option<UserId>);
impl Callers for FixedCaller {
    fn user<'a>(&'a self, _: &'a http::request::Parts) -> CallerFuture<'a> {
        Box::pin(std::future::ready(self.0))
    }
}

fn seed_user(
    store: &Sqlite,
    forge: &str,
    name: &str,
    admin: bool,
) -> Result<UserId, jidoka_factory_store::Error> {
    let admins = if admin {
        vec![(forge.to_owned(), name.to_owned())]
    } else {
        vec![]
    };
    let mut uid = UserId(0);
    store.change_directory(&admins, 1, "user_signed_in", &mut |dir| {
        uid = dir.forge_sign_in(
            &Account {
                forge: forge.to_owned(),
                id: name.to_owned(),
                username: name.to_owned(),
            },
            1,
        )?;
        Ok(())
    })?;
    Ok(uid)
}

async fn spawn_ui(
    router: axum::Router,
) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), std::io::Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        drop(axum::serve(listener, router).await);
    });
    Ok((addr, handle))
}

async fn send_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, Value), String> {
    let url = format!("http://{addr}{path}");
    let method = method.to_owned();
    let body = body.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let cfg = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::new_with_config(cfg);
        let mut resp = if method == "POST" {
            agent
                .post(&url)
                .header("Origin", "https://fac.example")
                .header("Content-Type", "application/json")
                .send(body.as_deref().unwrap_or("{}"))
        } else {
            agent
                .get(&url)
                .header("Origin", "https://fac.example")
                .call()
        }
        .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        let val = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok((status, val))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tokio::test]
async fn updates_api_enforces_admin_and_handles_factory_and_outpost_updates() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let admin = seed_user(&store, "github", "alice", true).unwrap();
    let admins = vec![("github".to_owned(), "alice".to_owned())];
    store
        .change_directory(&admins, 1, "user_invited", &mut |dir| {
            dir.invite(admin, "github", "bob", 10_000)?;
            Ok(())
        })
        .unwrap();
    let non_admin = seed_user(&store, "github", "bob", false).unwrap();
    let outpost_id = "a".repeat(64);
    store
        .record_outpost_version(&outpost_id, "0.1.0", Some("deadbeef1234"), 50)
        .unwrap();

    // Non-admin is forbidden.
    let (non_admin_addr, h1) = spawn_ui(
        Ui::new(Arc::clone(&store), BTreeSet::from([outpost_id.clone()]))
            .at_origin("https://fac.example")
            .signed_in_by(Arc::new(FixedCaller(Some(non_admin))), admins.clone())
            .router(),
    )
    .await
    .unwrap();
    let (status, _) = send_json(non_admin_addr, "GET", "/api/updates", None)
        .await
        .unwrap();
    assert_eq!(status, 403);
    h1.abort();

    // Unconfigured Factory updater refuses Factory update with 409.
    let (admin_addr, h2) = spawn_ui(
        Ui::new(Arc::clone(&store), BTreeSet::from([outpost_id.clone()]))
            .at_origin("https://fac.example")
            .signed_in_by(Arc::new(FixedCaller(Some(admin))), admins.clone())
            .router(),
    )
    .await
    .unwrap();
    let (status, overview) = send_json(admin_addr, "GET", "/api/updates", None)
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(overview["factory"]["updateConfigured"], Value::Bool(false));
    assert_eq!(overview["outposts"][0]["version"], "0.1.0");

    let (status, _) = send_json(admin_addr, "POST", "/api/updates/factory", Some("{}"))
        .await
        .unwrap();
    assert_eq!(status, 409);

    // Unknown Outpost returns 404.
    let (status, _) = send_json(
        admin_addr,
        "POST",
        "/api/updates/outposts/missing",
        Some("{}"),
    )
    .await
    .unwrap();
    assert_eq!(status, 404);

    // Invalid targetVersion is refused with 409.
    let (status, _) = send_json(
        admin_addr,
        "POST",
        &format!("/api/updates/outposts/{outpost_id}"),
        Some(r#"{"targetVersion":"-bad;cmd"}"#),
    )
    .await
    .unwrap();
    assert_eq!(status, 409);

    // Registered Outpost queues update, and duplicate trigger returns 409.
    let (status, queued) = send_json(
        admin_addr,
        "POST",
        &format!("/api/updates/outposts/{outpost_id}"),
        Some(r#"{"targetVersion":"0.2.0"}"#),
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(queued["status"], "pending");
    assert_eq!(queued["targetVersion"], "0.2.0");

    let (status, _) = send_json(
        admin_addr,
        "POST",
        &format!("/api/updates/outposts/{outpost_id}"),
        Some("{}"),
    )
    .await
    .unwrap();
    assert_eq!(status, 409);
    h2.abort();
}

#[tokio::test]
async fn factory_updater_runs_command_and_signals_restart_or_records_failure() {
    parse_command_argv("   ").unwrap_err();
    let ok_argv = parse_command_argv("/usr/bin/env true").unwrap();
    let store = Arc::new(Sqlite::memory().unwrap());
    let admin = seed_user(&store, "github", "alice", true).unwrap();
    let admins = vec![("github".to_owned(), "alice".to_owned())];
    let updater = Arc::new(FactoryUpdater::new(Some(ok_argv)));

    let (addr, h1) = spawn_ui(
        Ui::new(Arc::clone(&store), BTreeSet::new())
            .at_origin("https://fac.example")
            .with_updater(Arc::clone(&updater))
            .signed_in_by(Arc::new(FixedCaller(Some(admin))), admins.clone())
            .router(),
    )
    .await
    .unwrap();

    let (status, queued) = send_json(
        addr,
        "POST",
        "/api/updates/factory",
        Some(r#"{"targetVersion":"1.2.3"}"#),
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    let id = queued["id"].as_str().unwrap().to_owned();

    tokio::time::timeout(Duration::from_secs(5), updater.restart_requested())
        .await
        .expect("factory updater signals restart on exit 0");
    h1.abort();

    let recent = store.list_updates(10).unwrap();
    assert_eq!(recent[0].id, id);
    assert_eq!(recent[0].status, "completed");
    assert_eq!(recent[0].to_version.as_deref(), Some("1.2.3"));

    // Failing command marks update failed with error text.
    let fail_updater = Arc::new(FactoryUpdater::new(Some(
        parse_command_argv("/usr/bin/env false").unwrap(),
    )));
    let (fail_addr, h2) = spawn_ui(
        Ui::new(Arc::clone(&store), BTreeSet::new())
            .at_origin("https://fac.example")
            .with_updater(fail_updater)
            .signed_in_by(Arc::new(FixedCaller(Some(admin))), admins)
            .router(),
    )
    .await
    .unwrap();
    let (status, _) = send_json(fail_addr, "POST", "/api/updates/factory", Some("{}"))
        .await
        .unwrap();
    assert_eq!(status, 200);
    for _ in 0..50 {
        if store.list_updates(1).unwrap()[0].status == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h2.abort();
    let latest = &store.list_updates(1).unwrap()[0];
    assert_eq!(latest.status, "failed");
    assert!(
        latest
            .error
            .as_deref()
            .unwrap_or("")
            .contains("exited with")
    );

    // Startup reconciliation clears stale active Factory update rows.
    store
        .request_update(&jidoka_factory_store::NewUpdateRequest {
            id: "upd-stale-fac".to_owned(),
            target_kind: "factory".to_owned(),
            target_id: "factory".to_owned(),
            requested_by: admin,
            target_version: None,
            from_version: None,
            requested_at: 999,
        })
        .unwrap();
    jidoka_factory_cli::update::reconcile_stale_factory_updates(&*store);
    assert_eq!(store.list_updates(1).unwrap()[0].status, "failed");
}
