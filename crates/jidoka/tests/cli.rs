//! The binary end to end: `main.rs` is covered by running it.

use std::process::Command;

#[test]
fn prints_its_name() {
    let output = Command::new(env!("CARGO_BIN_EXE_jidoka"))
        .output()
        .expect("the binary runs");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "jidoka\n");
}
