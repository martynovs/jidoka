//! Tests for Outpost Host vitals probing (`SystemVitals`, `/proc/meminfo`, `/proc/loadavg`).

use std::path::PathBuf;

use jidoka_outpost_cli::hosts::{
    Host, SystemVitals, VitalsProbe, parse_loadavg_pct, parse_meminfo_avail_mb,
};

#[test]
fn parse_meminfo_loadavg_and_system_vitals_sample() {
    let meminfo =
        "MemTotal:       16384000 kB\nMemFree:         2048000 kB\nMemAvailable:    4096000 kB\n";
    assert_eq!(parse_meminfo_avail_mb(meminfo), Some(4000));
    assert_eq!(parse_meminfo_avail_mb("MemTotal: 1024 kB\n"), None);

    assert_eq!(parse_loadavg_pct("2.00 1.50 1.00 1/200 1234", 4), Some(50));
    assert_eq!(parse_loadavg_pct("3.6 0.0 0.0", 4), Some(90));
    assert_eq!(parse_loadavg_pct("4 0 0", 4), Some(100));
    assert_eq!(parse_loadavg_pct("bad", 4), None);

    let host = Host {
        name: "local".to_owned(),
        slots: 2,
        dir: PathBuf::from("."),
    };
    let v = SystemVitals.sample(&host);
    assert!(v.free_disk_mb.is_some());
}
