//! The Hosts of an Outpost: how they are said, and when one has a fault.

use jidoka_outpost_cli::hosts::{DiskFree, Host, MAX_NAME, Probe as _};

#[test]
fn a_host_is_a_name_slots_and_a_directory() {
    let host: Host = "big:3:/work/big".parse().unwrap();
    assert_eq!(
        (host.name.as_str(), host.slots, host.dir.to_str()),
        ("big", 3, Some("/work/big"))
    );
    // The directory may itself have colons.
    assert_eq!(
        "a:1:c:\\d".parse::<Host>().unwrap().dir.to_str(),
        Some("c:\\d")
    );
    let long = format!("{}:1:/w", "h".repeat(MAX_NAME + 1));
    for refused in [
        "", "a", "a:1", ":1:/w", "a:0:/w", "a:x:/w", "a:-1:/w", "a:1:", &long,
    ] {
        assert!(refused.parse::<Host>().is_err(), "{refused:?}");
    }
}

#[test]
fn a_disk_with_less_room_than_wanted_or_one_that_cannot_be_read_is_a_fault() {
    let dir = std::env::temp_dir();
    let host = |dir: std::path::PathBuf| Host {
        name: "h".to_owned(),
        slots: 1,
        dir,
    };
    assert_eq!(DiskFree { least: 0 }.fault(&host(dir.clone())), None);
    let full = DiskFree { least: u64::MAX }
        .fault(&host(dir.clone()))
        .unwrap();
    assert!(full.contains("fewer than"), "{full}");
    let gone = DiskFree { least: 0 }
        .fault(&host(dir.join("jidoka-no-such-directory")))
        .unwrap();
    assert!(gone.contains("cannot be read"), "{gone}");
}
