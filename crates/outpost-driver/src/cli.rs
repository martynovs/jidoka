//! Shared subprocess invocation abstraction for CLI-backed terminal drivers (`hc`, `orca`).

use std::path::PathBuf;
use std::process::Command;

/// What a call of a driver's command line came to.
pub struct Output {
    /// Whether it exited with success.
    pub success: bool,
    /// What it printed.
    pub stdout: String,
    /// What it printed as errors.
    pub stderr: String,
}

/// A driver command line, as an adapter calls it: the program starts a process, and a test can answer in memory.
pub trait Cli: Send + Sync {
    /// Call the program with the arguments.
    ///
    /// # Errors
    /// A message when the call could not be made at all.
    fn call(&self, arguments: &[&str]) -> Result<Output, String>;
}

/// An external program started for each call.
pub(crate) struct Program(pub(crate) PathBuf);

impl Cli for Program {
    fn call(&self, arguments: &[&str]) -> Result<Output, String> {
        let output = Command::new(&self.0)
            .args(arguments)
            .output()
            .map_err(|error| format!("{}: {error}", self.0.display()))?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}
