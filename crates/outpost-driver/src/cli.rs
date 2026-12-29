//! Shared subprocess invocation abstraction for CLI-backed terminal drivers (`hc`, `orca`).

use std::path::{Path, PathBuf};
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
    /// The driver process could not be started, so the command did not run.
    #[error("{0}")]
    Spawn(String),
    /// The command may have run, but its output or exit status could not be obtained.
    #[error("{0}")]
    Response(String),
}

impl CliError {
    pub(crate) fn opening(self) -> crate::Error {
        match self {
            Self::Spawn(detail) => crate::Error::OpenNotStarted(detail),
            Self::Response(detail) => crate::Error::UnconfirmedOpen(detail),
        }
    }
}

/// A driver command line, as an adapter calls it: the program starts a process, and a test can answer in memory.
pub trait Cli: Send + Sync {
    /// Call the program with the arguments.
    ///
    /// # Errors
    /// [`CliError::Spawn`] if the process did not start, or [`CliError::Response`] if its result could not be obtained.
    fn call(&self, arguments: &[&str]) -> Result<Output, CliError>;
}

pub(crate) enum CommandLine {
    Program {
        path: PathBuf,
        agent_user: Option<String>,
    },
    Injected(Box<dyn Cli>),
    #[cfg(test)]
    Managed(&'static str, Box<dyn Cli>),
}

impl CommandLine {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self::Program {
            path,
            agent_user: None,
        }
    }

    pub(crate) fn set_agent_user(&mut self, user: &str) {
        if let Self::Program { agent_user, .. } = self {
            *agent_user = Some(user.to_owned());
        }
    }

    pub(crate) fn agent_user(&self) -> Option<&str> {
        match self {
            Self::Program { agent_user, .. } => agent_user.as_deref(),
            Self::Injected(_) => None,
            #[cfg(test)]
            Self::Managed(user, _) => Some(user),
        }
    }

    pub(crate) fn call(&self, arguments: &[&str]) -> Result<Output, CliError> {
        match self {
            Self::Program { path, agent_user } => {
                call_program(path, agent_user.as_deref(), arguments)
            }
            Self::Injected(cli) => cli.call(arguments),
            #[cfg(test)]
            Self::Managed(_, cli) => cli.call(arguments),
        }
    }
}

#[cfg(test)]
pub(crate) struct ProbeCli {
    pub(crate) initial: &'static [&'static str],
    pub(crate) answer: String,
}

#[cfg(test)]
impl Cli for ProbeCli {
    fn call(&self, arguments: &[&str]) -> Result<Output, CliError> {
        if arguments == self.initial {
            Ok(Output {
                success: true,
                stdout: self.answer.clone(),
                stderr: String::new(),
            })
        } else {
            Err(CliError::Response(format!(
                "{} unavailable",
                arguments.join(" ")
            )))
        }
    }
}

// Derive socket and executable lookup from the target account, not the Outpost's environment.
const AGENT_SHELL: &str = r#"
fail() { printf 'jidoka driver setup: %s\n' "$1" >&2; exit 1; }
uid=$(/usr/bin/id -u) || fail 'cannot determine the Agents’ user id'
[ "$uid" != 0 ] && [ -n "${SUDO_UID:-}" ] && [ "$uid" != "$SUDO_UID" ] ||
    fail 'configure a distinct, non-root OS user for Agents'
account=$(/usr/bin/id -un) || fail 'cannot determine the Agents’ OS user'
[ -n "${HOME:-}" ] && cd "$HOME" || fail 'the Agents’ home directory is not accessible'
PATH="$HOME/.local/bin:$HOME/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
runtime=
tmp=
case "$1" in
    linux) runtime=/run/user/$uid ;;
    macos)
        PATH="$HOME/.local/bin:$HOME/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        tmp=$(/usr/bin/getconf DARWIN_USER_TEMP_DIR 2>/dev/null) || tmp=
        ;;
esac
shift
program=$(command -v "$1") || fail "install $1 on the Agents’ PATH or use its absolute path"
case "$program" in
    /*) ;;
    *) program="$HOME/$program" ;;
esac
[ -x "$program" ] || fail "$program is not executable by the Agents’ user"
shift
set -- "$program" "$@"
if [ -n "$runtime" ] && [ -d "$runtime" ]; then
    set -- "XDG_RUNTIME_DIR=$runtime" "$@"
fi
if [ -n "$tmp" ]; then
    set -- "TMPDIR=$tmp" "$@"
fi
exec /usr/bin/env -i HOME="$HOME" USER="$account" LOGNAME="$account" PATH="$PATH" SHELL="${SHELL:-/bin/sh}" "$@"
"#;

fn agent_command(user: &str, path: &Path) -> Command {
    let mut command = Command::new("/usr/bin/sudo");
    command
        .env_clear()
        .current_dir("/")
        .args([
            "-n",
            "-H",
            "-u",
            user,
            "--",
            "/bin/sh",
            "-c",
            AGENT_SHELL,
            "jidoka-driver",
            std::env::consts::OS,
        ])
        .arg(path);
    command
}

pub(crate) fn call_program(
    path: &Path,
    agent_user: Option<&str>,
    arguments: &[&str],
) -> Result<Output, CliError> {
    let invocation = |error: &dyn std::fmt::Display| match agent_user {
        Some(user) => format!(
            "cannot run {} as Agents’ OS user {user:?} via noninteractive sudo: {error}",
            path.display()
        ),
        None => format!("{}: {error}", path.display()),
    };
    let mut command = match agent_user {
        Some(user) if cfg!(any(target_os = "linux", target_os = "macos")) => {
            agent_command(user, path)
        }
        Some(_) => {
            return Err(CliError::Spawn(invocation(
                &"the terminal driver supports switching OS users only on Linux and macOS",
            )));
        }
        None => Command::new(path),
    };
    let child = command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| CliError::Spawn(invocation(&error)))?;
    let output = child
        .wait_with_output()
        .map_err(|error| CliError::Response(invocation(&error)))?;
    let answer = Output {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    check_agent_setup(agent_user, &answer, invocation)?;
    Ok(answer)
}

fn check_agent_setup(
    user: Option<&str>,
    answer: &Output,
    invocation: impl FnOnce(&dyn std::fmt::Display) -> String,
) -> Result<(), CliError> {
    if user.is_none() || answer.success || !answer.stdout.is_empty() {
        return Ok(());
    }
    if answer.stderr.starts_with("jidoka driver setup:") {
        return Err(CliError::Spawn(invocation(&answer.stderr.trim())));
    }
    // A sudo warning can precede a driver call; do not assume there were no effects.
    if answer.stderr.starts_with("sudo:") {
        return Err(CliError::Response(invocation(&answer.stderr.trim())));
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;
    use std::process::Command;

    use super::{CliError, Output, agent_command, check_agent_setup};

    #[test]
    fn only_a_failed_setup_proves_the_driver_did_not_run() {
        let classify = |stdout: &str, stderr: &str| {
            let answer = Output {
                success: false,
                stdout: stdout.into(),
                stderr: stderr.into(),
            };
            check_agent_setup(Some("agents"), &answer, |why| format!("hc: {why}"))
        };
        assert!(matches!(
            classify("", "jidoka driver setup: missing program\n"),
            Err(CliError::Spawn(why)) if why == "hc: jidoka driver setup: missing program"
        ));
        assert!(matches!(
            classify("", "sudo: warning\n"),
            Err(CliError::Response(why)) if why == "hc: sudo: warning"
        ));
        classify("", "driver: could not read response").unwrap();
        classify("terminal not found", "sudo: warning\n").unwrap();
    }

    #[test]
    fn agent_cli_gets_the_target_identity_and_no_outpost_environment() {
        let sudo = agent_command("agents", Path::new("/usr/bin/env"));
        assert_eq!(sudo.get_program(), OsStr::new("/usr/bin/sudo"));
        let mut args = sudo.get_args();
        assert!(
            args.by_ref()
                .take(6)
                .eq(["-n", "-H", "-u", "agents", "--", "/bin/sh"].map(OsStr::new))
        );
        let id = |arg: &str| {
            let output = Command::new("/usr/bin/id").arg(arg).output().unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        let uid = id("-u");
        let account = id("-un");
        let home = std::env::temp_dir();
        // Exercise the post-switch program without requiring sudo access on the test Host.
        let output = Command::new("/bin/sh")
            .args(args)
            .env_clear()
            .env("SUDO_UID", if uid == "1" { "2" } else { "1" })
            .env("HOME", &home)
            .env("PATH", "/outpost")
            .env("OUTPOST_SECRET", "private")
            .env("ORCA_USER_DATA_PATH", "/outpost/orca")
            .env("HC_SOCKET", "/outpost/hc.sock")
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        if uid == "0" {
            assert!(!output.status.success());
            assert!(stderr.contains("non-root OS user"));
            return;
        }
        assert!(output.status.success(), "{stderr}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let env: std::collections::BTreeMap<_, _> = stdout
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        assert_eq!(env.get("HOME").copied(), home.to_str());
        assert_eq!(env.get("USER"), Some(&account.as_str()));
        let local_bin = home.join(".local/bin");
        assert!(env.get("PATH").is_some_and(|path| {
            path.split(':')
                .any(|dir| Path::new(dir) == local_bin.as_path())
                && !path.contains("/outpost")
        }));
        for name in [
            "OUTPOST_SECRET",
            "ORCA_USER_DATA_PATH",
            "HC_SOCKET",
            "SUDO_UID",
        ] {
            assert!(!env.contains_key(name), "{name} leaked into the driver");
        }
    }
}
