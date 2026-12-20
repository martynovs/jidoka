//! Integration tests for Outpost version advertisement and graceful self-update lifecycle.

use std::sync::Arc;

use jidoka_auth::UserId;
use jidoka_factory_cli::layers::NoFiles;
use jidoka_factory_cli::outposts::Outposts;
use jidoka_factory_cli::service::serve_with;
use jidoka_factory_store::{Key, NewUpdateRequest, Store as _, Updates as _, WorkerId};
use jidoka_factory_store_sqlite::Sqlite as FactoryDb;
use jidoka_outpost_cli::sync::{Outpost, Settings};
use jidoka_outpost_cli::update::parse_command_argv;
use jidoka_outpost_driver::Driver as _;
use jidoka_outpost_store_sqlite::Sqlite as OutpostDb;
use jidoka_protocol::irpc::jidoka_link::{Protocol, Remote};
use jidoka_testkit::FakeDriver;
use jidoka_transport::{ALPN, Config, bind, client};

fn transport_cfg() -> Config {
    Config {
        alpn: ALPN.to_vec(),
        bind: Some("127.0.0.1:0".to_owned()),
        ..Config::default()
    }
}

fn queue_outpost_update(
    factory: &FactoryDb,
    id: &str,
    outpost_id: &str,
    target: Option<&str>,
    at: i64,
) -> Result<(), jidoka_factory_store::Error> {
    factory.request_update(&NewUpdateRequest {
        id: id.to_owned(),
        target_kind: "outpost".to_owned(),
        target_id: outpost_id.to_owned(),
        requested_by: UserId(1),
        target_version: target.map(str::to_owned),
        from_version: None,
        requested_at: at,
    })?;
    Ok(())
}

#[tokio::test]
async fn outpost_self_update_preserves_running_terminals_and_completes_after_restart() {
    parse_command_argv("  ").unwrap_err();

    let factory = Arc::new(FactoryDb::memory().unwrap());
    let factory_ep = bind(transport_cfg()).await.unwrap();
    let outpost_ep = bind(transport_cfg()).await.unwrap();
    let outpost_id = outpost_ep.id().to_string();
    let server = tokio::spawn(serve_with(
        factory_ep.clone(),
        Arc::clone(&factory),
        Outposts::fixed([outpost_id.clone()]),
        Arc::new(NoFiles),
    ));

    let outpost_store = Arc::new(OutpostDb::memory().unwrap());
    let driver = Arc::new(FakeDriver::default());
    let work = std::env::temp_dir().join(format!("jidoka-upd-{}", std::process::id()));
    let make_outpost = |cmd: Option<Vec<String>>| {
        let link = Remote(client::<Protocol>(
            outpost_ep.clone(),
            factory_ep.addr(),
            ALPN,
        ));
        Outpost::new(
            link,
            Arc::clone(&outpost_store),
            Arc::clone(&driver),
            Settings {
                agent: vec!["agent".to_owned()],
                work_dir: work.clone(),
                page: 10,
                mcp: None,
            },
        )
        .with_update_command(cmd)
    };

    factory
        .place(
            &Key {
                issue: "p#1".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("w1".to_owned()),
            1,
        )
        .unwrap();

    // First pass advertises Outpost version and starts w1.
    let op_unconfigured = make_outpost(None);
    assert!(!op_unconfigured.pass().await.unwrap().restart_requested);
    assert_eq!(driver.list().unwrap().len(), 1);
    assert_eq!(factory.outpost_versions().unwrap()[0].outpost, outpost_id);

    // Queued update with no --update-command reports failed and keeps running.
    queue_outpost_update(&factory, "upd-unconfigured", &outpost_id, None, 10).unwrap();
    assert!(!op_unconfigured.pass().await.unwrap().restart_requested);
    assert_eq!(factory.list_updates(1).unwrap()[0].status, "failed");

    // Failing --update-command reports failed and keeps running.
    let op_failing = make_outpost(Some(parse_command_argv("/usr/bin/env false").unwrap()));
    queue_outpost_update(&factory, "upd-fail", &outpost_id, Some("0.2.0"), 20).unwrap();
    assert!(!op_failing.pass().await.unwrap().restart_requested);
    assert_eq!(factory.list_updates(1).unwrap()[0].status, "failed");

    // Succeeding --update-command writes marker, requests graceful restart, and leaves w1 open.
    let op_ok = make_outpost(Some(parse_command_argv("/usr/bin/env true").unwrap()));
    queue_outpost_update(&factory, "upd-ok", &outpost_id, Some("0.3.0"), 30).unwrap();
    assert!(op_ok.pass().await.unwrap().restart_requested);
    assert_eq!(driver.list().unwrap().len(), 1);
    assert_eq!(factory.list_updates(1).unwrap()[0].status, "in_progress");

    // Simulated restart: fresh Outpost instance adopts w1 and reports update completed.
    let op_restarted = make_outpost(Some(parse_command_argv("/usr/bin/env true").unwrap()));
    assert!(!op_restarted.pass().await.unwrap().restart_requested);
    assert_eq!(driver.list().unwrap().len(), 1);
    assert_eq!(factory.list_updates(1).unwrap()[0].status, "completed");

    // Interrupted `in_progress` update (no marker on disk) is reconciled to `failed`.
    queue_outpost_update(&factory, "upd-stale", &outpost_id, None, 40).unwrap();
    factory
        .mark_update_in_progress("upd-stale", "outpost", &outpost_id, None, 41)
        .unwrap();
    assert!(!op_restarted.pass().await.unwrap().restart_requested);
    assert_eq!(factory.list_updates(1).unwrap()[0].status, "failed");

    server.abort();
    drop(std::fs::remove_dir_all(&work));
}
