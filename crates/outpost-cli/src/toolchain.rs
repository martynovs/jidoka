//! The Toolchain: the mise configuration and lock that the Outpost owns outside every Worktree, with which it installs the binaries of its
//! Agents and pins them by absolute path, and the install of a Project's own tools in a Worktree
//! ([ADR 0011](../../../docs/adr/0011-mise-provisions-agents-and-project-tools.md)).
//!
//! The Toolchain's configuration is rendered from the Outpost's own arguments and reads no file of any repository. Every mise command runs
//! with a cleared environment, so none of the Outpost's secrets reaches mise or the install scripts of the tools it installs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::str::FromStr;
use std::time::Instant;

use jidoka_domain::agent::AgentKind;

use crate::agent::{binary_name, check_help_flags, is_executable};

/// The longest detail of a failure that is kept, in characters: mise prints a whole backtrace.
const LONGEST_DETAIL: usize = 300;

/// The variables a command is left with, besides what it is given: where to find programs, the language, and the way out to the network.
const PASSED: [&str; 10] = [
    "PATH",
    "LANG",
    "TMPDIR",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// The mise backend that installs the binary of an Agent kind, which is named in full so that no kind falls to a backend that needs Node;
/// none for Freehand, which stays a program of the `PATH`.
#[must_use]
pub const fn backend(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::ClaudeCode => Some("aqua:anthropics/claude-code"),
        AgentKind::Codex => Some("aqua:openai/codex"),
        AgentKind::Pi => Some("aqua:earendil-works/pi"),
        AgentKind::Agy => Some("aqua:google-antigravity/antigravity-cli"),
        AgentKind::OpenCode => Some("aqua:anomalyco/opencode"),
        AgentKind::Freehand => None,
    }
}

/// The configuration of the Toolchain: one tool for each Agent kind that mise installs, at the version `pins` gives it, or the latest, which
/// the lock then holds.
#[must_use]
pub fn render(pins: &BTreeMap<AgentKind, String>) -> String {
    let text = |value: &str| serde_json::to_string(value).unwrap_or_default();
    let tools = AgentKind::ALL.into_iter().filter_map(|kind| {
        let version = pins.get(&kind).map_or("latest", String::as_str);
        Some(format!("{} = {}\n", text(backend(kind)?), text(version)))
    });
    format!(
        "[settings]\nlockfile = true\n\n[tools]\n{}",
        tools.collect::<String>()
    )
}

/// An Agent kind pinned to a version of its tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// The kind of Agent.
    pub kind: AgentKind,
    /// The version of its tool, as mise names one.
    pub version: String,
}

impl FromStr for Pin {
    type Err = String;

    /// `kind=version`, as the command line and the environment say a pin.
    fn from_str(text: &str) -> Result<Self, String> {
        let (name, version) = text
            .split_once('=')
            .ok_or_else(|| format!("{text:?} is not kind=version"))?;
        let kind = AgentKind::from_name(name)
            .filter(|&kind| backend(kind).is_some())
            .ok_or_else(|| format!("{name:?} is not a kind of Agent that mise installs"))?;
        if version.is_empty() {
            return Err(format!("{text:?} needs a version"));
        }
        Ok(Self {
            kind,
            version: version.to_owned(),
        })
    }
}

/// What the Toolchain installed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Provisioned {
    /// The absolute path of the binary of each kind that is installed and has every flag a `read_only` Role needs.
    pub pinned: BTreeMap<AgentKind, PathBuf>,
    /// What is wrong with a kind, or with the install: each names the tool or the kind and what is missing.
    pub faults: Vec<String>,
    /// The tools installed, as `name@version`.
    pub tools: Vec<String>,
    /// How long it took, in milliseconds.
    pub duration_ms: i64,
}

/// The tools of a Project installed in a Worktree.
#[derive(Debug, PartialEq, Eq)]
pub struct Installed {
    /// The tools of the Worktree, as `name@version`.
    pub tools: Vec<String>,
    /// How long the install took, in milliseconds.
    pub duration_ms: i64,
}

/// The Outpost's mise, the directory that holds its Toolchain, and who runs what mise installs.
#[derive(Debug, Clone)]
pub struct Toolchain {
    /// The absolute path of the `mise` program.
    pub mise: PathBuf,
    /// The directory of the Toolchain, outside every Worktree: the configuration, the lock, and what mise installs and caches.
    pub dir: PathBuf,
    /// The versions that Agent kinds are pinned to; the latest for a kind that has none.
    pub pins: BTreeMap<AgentKind, String>,
    /// The OS user the Agents run as, who runs `--help` of a binary and installs a Project's tools; the Outpost's own when none.
    pub agent_user: Option<String>,
}

impl Toolchain {
    /// Install the Agents' binaries, and pin each one found: by path, and only if its `--help` lists every flag a `read_only` Role needs. What
    /// cannot be pinned is a fault, and the kinds that can are pinned all the same.
    #[must_use]
    pub fn provision(&self) -> Provisioned {
        let started = Instant::now();
        let mut done = Provisioned::default();
        if let Err(fault) = self.write_config().and_then(|()| self.install()) {
            done.faults.push(fault);
        }
        for kind in AgentKind::ALL.into_iter().filter(|&k| backend(k).is_some()) {
            match self.pin(kind) {
                Ok(path) => drop(done.pinned.insert(kind, path)),
                Err(fault) => done.faults.push(fault),
            }
        }
        done.tools = versions(self.own(&["ls", "--json", "--current"]));
        done.duration_ms = elapsed(started);
        done
    }

    /// Install the tools that the `mise.toml` of the Worktree asks for, as the Agents' user and in full as the repository configures them. The
    /// Worktree is trusted: the Outpost serves only the Projects it lists.
    ///
    /// # Errors
    /// What mise could not install, and from which file.
    pub fn install_project(&self, worktree: &Path) -> Result<Installed, String> {
        let started = Instant::now();
        output(self.project(worktree, &["install"]))
            .map_err(|stderr| install_fault(&stderr, worktree))?;
        Ok(Installed {
            tools: versions(self.project(worktree, &["ls", "--json", "--current"])),
            duration_ms: elapsed(started),
        })
    }

    fn write_config(&self) -> Result<(), String> {
        let path = self.dir.join("config.toml");
        let text = render(&self.pins);
        if std::fs::read_to_string(&path).is_ok_and(|held| held == text) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    fn install(&self) -> Result<(), String> {
        output(self.own(&["install"]))
            .map(drop)
            .map_err(|stderr| install_fault(&stderr, &self.dir))
    }

    /// The binary of `kind` that mise installed.
    fn pin(&self, kind: AgentKind) -> Result<PathBuf, String> {
        let name = binary_name(kind);
        let found = output(self.own(&["which", name]))
            .map_err(|why| format!("{}: mise has no `{name}`: {}", kind.name(), cut(&why)))?;
        let path = PathBuf::from(found.trim());
        if !path.is_absolute() || !is_executable(&path) {
            return Err(format!(
                "{}: `{}` is not an executable file",
                kind.name(),
                path.display()
            ));
        }
        let said = self.help(&path);
        check_help_flags(kind, &said).map_err(|missing| {
            format!(
                "{} ({}) is missing read_only CLI flag(s): {}",
                kind.name(),
                path.display(),
                missing.join(", ")
            )
        })?;
        Ok(path)
    }

    /// What a binary says of itself, as the Agents' user runs it: nothing when it cannot be run.
    fn help(&self, binary: &Path) -> String {
        let mut command = cleared(self.agent_user.as_deref(), Vec::new(), binary);
        command.arg("--help").output().map_or_else(
            |_| String::new(),
            |help| {
                format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&help.stdout),
                    String::from_utf8_lossy(&help.stderr)
                )
            },
        )
    }

    /// A mise command on the Toolchain, which reads nothing but its own configuration.
    fn own(&self, args: &[&str]) -> Command {
        let dir = self.dir.display();
        let vars = [
            ("MISE_GLOBAL_CONFIG_FILE", format!("{dir}/config.toml")),
            ("MISE_CONFIG_DIR", format!("{dir}/conf")),
            ("MISE_SYSTEM_DIR", format!("{dir}/system")),
            ("MISE_CEILING_PATHS", dir.to_string()),
            ("MISE_DATA_DIR", format!("{dir}/data")),
            ("MISE_CACHE_DIR", format!("{dir}/cache")),
            ("MISE_STATE_DIR", format!("{dir}/state")),
        ]
        .map(|(key, value)| (key.to_owned(), value))
        .to_vec();
        let mut command = cleared(None, vars, &self.mise);
        command.args(args).current_dir(&self.dir);
        command
    }

    /// A mise command in a Worktree, as the Agents' user: it reads the repository's configuration, which it is told to trust.
    fn project(&self, worktree: &Path, args: &[&str]) -> Command {
        let trusted = (
            "MISE_TRUSTED_CONFIG_PATHS".to_owned(),
            worktree.display().to_string(),
        );
        let mut command = cleared(self.agent_user.as_deref(), vec![trusted], &self.mise);
        command.args(args).current_dir(worktree);
        command
    }
}

/// `program` as `user` (as the Outpost's own user when none) with an environment of only what `PASSED` and `vars` give, and the Outpost's
/// `HOME` when it runs as itself: `sudo -H` gives the other user theirs.
fn cleared(user: Option<&str>, vars: Vec<(String, String)>, program: &Path) -> Command {
    let mut command = match user {
        Some(user) => {
            let mut sudo = Command::new("sudo");
            sudo.args(["-n", "-u", user, "-H", "--", "/usr/bin/env"]);
            sudo
        }
        None => Command::new("/usr/bin/env"),
    };
    let home = user.is_none().then_some("HOME");
    let passed = PASSED
        .iter()
        .copied()
        .chain(home)
        .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)));
    command.env_clear();
    command.args(
        passed
            .chain(vars)
            .map(|(key, value)| format!("{key}={value}")),
    );
    command.arg(program);
    command
}

/// What `command` printed, or what it said on its standard error when it failed.
fn output(mut command: Command) -> Result<String, String> {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output().map_err(|error| error.to_string())?;
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&stderr).trim().to_owned())
    }
}

/// The tools mise lists as installed, as `name@version`, from what `command` (`mise ls --json`) prints.
fn versions(command: Command) -> Vec<String> {
    let Ok(listed) = output(command) else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Object(tools)) = serde_json::from_str(&listed) else {
        return Vec::new();
    };
    tools
        .iter()
        .flat_map(|(name, installs)| {
            installs
                .as_array()
                .into_iter()
                .flatten()
                .filter(|install| {
                    install
                        .get("installed")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                })
                .filter_map(|install| install.get("version")?.as_str())
                .map(move |version| format!("{name}@{version}"))
        })
        .collect()
}

/// What failed in an install that mise said so of: the tool and the file it names, as a person fixes it, and what it said.
fn install_fault(stderr: &str, root: &Path) -> String {
    let tool = stderr
        .lines()
        .find_map(|line| {
            line.split_once("Failed to install ")?
                .1
                .split_whitespace()
                .next()
        })
        .map_or("its tools", |tool| tool.trim_end_matches(':'));
    let file = stderr
        .split_whitespace()
        .map(|word| word.trim_matches(['\'', '"', '`', ',', ':', '(', ')']))
        .find(|word| {
            Path::new(word)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"))
                || word.ends_with(".tool-versions")
        })
        .map_or_else(
            || root.display().to_string(),
            |file| {
                Path::new(file)
                    .strip_prefix(root)
                    .unwrap_or(Path::new(file))
                    .display()
                    .to_string()
            },
        );
    format!("mise could not install {tool} from {file}: {}", cut(stderr))
}

fn cut(text: &str) -> String {
    text.chars().take(LONGEST_DETAIL).collect()
}

fn elapsed(since: Instant) -> i64 {
    i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX)
}
