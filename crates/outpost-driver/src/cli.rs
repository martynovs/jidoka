//! Shared subprocess invocation abstraction for CLI-backed terminal drivers (`hc`, `orca`).

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// What a call of a driver's command line came to.
pub struct Output {
    /// Whether it exited with success.
    pub success: bool,
    /// What it printed.
    pub stdout: String,
    /// What it printed as errors.
    pub stderr: String,
}

/// A failure to run a driver command or obtain its result.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// The local process could not be started, so the command did not run.
    #[error("{0}")]
    Spawn(String),
    /// The command may have run, but its output or exit status could not be obtained.
    #[error("{0}")]
    Response(String),
}

/// A driver command line, as an adapter calls it: the program starts a process, and a test can answer in memory.
pub trait Cli: Send + Sync {
    /// Call the program with the arguments.
    ///
    /// # Errors
    /// [`CliError::Spawn`] if the process did not start, or [`CliError::Response`] if its result could not be obtained.
    fn call(&self, arguments: &[&str]) -> Result<Output, CliError>;
}

/// An external program started for each call.
pub(crate) struct Program(pub(crate) PathBuf);

impl Cli for Program {
    fn call(&self, arguments: &[&str]) -> Result<Output, CliError> {
        let detail = |error| format!("{}: {error}", self.0.display());
        let child = Command::new(&self.0)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| CliError::Spawn(detail(error)))?;
        let output = child
            .wait_with_output()
            .map_err(|error| CliError::Response(detail(error)))?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}
