//! Verify `--drivers` preference list, probe-all discovery, and driver selection in `jidoka_outpost_cli::app`.

use std::cell::RefCell;

use clap::Parser as _;
use jidoka_outpost_cli::app::{Cli, Command, DriverKind, probe_drivers_with, run, run_with_probe};
use jidoka_outpost_driver::{Error as DriverError, Probe};

fn ok_probe(kind: DriverKind) -> Probe {
    Probe {
        driver: kind.name().to_owned(),
        version: "1.0.0".to_owned(),
    }
}

#[test]
fn probe_drivers_probes_all_and_chooses_preferred_reachable() {
    // Probes every configured driver even when the first succeeds.
    let probed = RefCell::new(Vec::new());
    let both = probe_drivers_with(&[DriverKind::Orca, DriverKind::Hc], |kind| {
        probed.borrow_mut().push(kind);
        Ok(ok_probe(kind))
    })
    .unwrap();
    assert_eq!(*probed.borrow(), [DriverKind::Orca, DriverKind::Hc]);
    assert_eq!(both.preferred, DriverKind::Orca);
    assert_eq!(both.available.len(), 2);

    // Custom preference order prefers hc while still reporting orca as available.
    let hc_first = probe_drivers_with(&[DriverKind::Hc, DriverKind::Orca], |kind| {
        Ok(ok_probe(kind))
    })
    .unwrap();
    assert_eq!(hc_first.preferred, DriverKind::Hc);
    assert_eq!(
        hc_first
            .available
            .iter()
            .map(|(k, _)| *k)
            .collect::<Vec<_>>(),
        [DriverKind::Hc, DriverKind::Orca]
    );

    // Falls back to hc when orca is unreachable, and deduplicates repeated entries.
    let fallback = probe_drivers_with(
        &[DriverKind::Orca, DriverKind::Hc, DriverKind::Hc],
        |kind| match kind {
            DriverKind::Orca => Err(DriverError::Driver("not reachable".to_owned())),
            DriverKind::Hc => Ok(ok_probe(kind)),
        },
    )
    .unwrap();
    assert_eq!(fallback.preferred, DriverKind::Hc);
    assert_eq!(fallback.available.len(), 1);

    // Fails with all probe errors (deduplicated) when no configured driver is reachable.
    let err = probe_drivers_with(
        &[DriverKind::Orca, DriverKind::Orca, DriverKind::Hc],
        |kind| Err(DriverError::Driver(format!("{} down", kind.name()))),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(err.matches("orca down").count(), 1, "{err}");
    assert_eq!(err.matches("hc down").count(), 1, "{err}");
}

#[tokio::test]
async fn app_run_probes_drivers_and_selects_preferred() {
    let pid = std::process::id();
    let blocker = std::env::temp_dir().join(format!("jidoka-driver-select-{pid}"));
    let db = std::env::temp_dir().join(format!("jidoka-driver-select-{pid}.db"));
    std::fs::write(&blocker, b"not a directory").unwrap();
    let blocker_str = blocker.to_str().unwrap();
    let db_str = db.to_str().unwrap();

    // Default --drivers is [orca, hc].
    let default_cli = Cli::parse_from([
        "jidoka-outpost",
        "run",
        "--db",
        db_str,
        "--secret-seed",
        "12345678901234567890123456789012",
        "--factory",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "--work-dir",
        blocker_str,
        "--once",
        "--",
        "true",
    ]);
    if let Command::Run(options) = &default_cli.command {
        assert_eq!(options.drivers, [DriverKind::Orca, DriverKind::Hc]);
    }
    let error = run(default_cli, std::future::pending()).await.unwrap_err();
    assert!(
        error.to_string().contains("configure --agent-user"),
        "{error}"
    );

    // Both Orca and Hc preferred branches construct their driver through run_with_probe.
    for (flag, expected) in [("orca,hc", DriverKind::Orca), ("hc,orca", DriverKind::Hc)] {
        let cli = Cli::parse_from([
            "jidoka-outpost",
            "run",
            "--db",
            db_str,
            "--drivers",
            flag,
            "--secret-seed",
            "12345678901234567890123456789012",
            "--factory",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "--work-dir",
            blocker_str,
            "--once",
            "--",
            "true",
        ]);
        if let Command::Run(options) = &cli.command {
            assert_eq!(options.drivers[0], expected);
        }
        assert!(
            run_with_probe(cli, std::future::pending(), |kind| Ok(ok_probe(kind)))
                .await
                .is_err()
        );
    }

    // --manager-only skips driver probing completely.
    let manager_cli = Cli::parse_from([
        "jidoka-outpost",
        "run",
        "--db",
        db_str,
        "--secret-seed",
        "12345678901234567890123456789012",
        "--factory",
        "0000000000000000000000000000000000000000000000000000000000000000",
        "--work-dir",
        blocker_str,
        "--mcp-bind",
        "127.0.0.1:0",
        "--manager-only",
        "--once",
    ]);
    if let Command::Run(options) = &manager_cli.command {
        assert!(options.manager_only);
    }
    let err = run_with_probe(manager_cli, std::future::pending(), |_| {
        panic!("manager-only must not probe terminal drivers")
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(
        err.contains(blocker_str),
        "expected work_dir error after skipping driver probe, got: {err}"
    );

    drop(std::fs::remove_file(&blocker));
    drop(std::fs::remove_file(&db));

    let header = Cli::parse_from([
        "jidoka-outpost",
        "header",
        "--file",
        "/nonexistent-bearer-file",
    ]);
    assert!(run(header, std::future::pending()).await.is_err());
}
