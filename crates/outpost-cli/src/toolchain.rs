//! The Agents' user runs mise and every probe. Only the Outpost can publish or replace the lock.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use jidoka_domain::agent::{AgentKind, exact_version};
use jidoka_protocol::types as wire;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::{agent, agent_files};

#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) flag: Option<String>,
    pub(crate) cli: bool,
    pub(crate) prerequisite: Option<(&'static str, &'static str)>,
}

const INSTALL: Failure = Failure {
    flag: None,
    cli: false,
    prerequisite: None,
};
const CLI: Failure = Failure {
    cli: true,
    ..INSTALL
};
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const INSTALL_TIMEOUT: Duration = Duration::from_mins(15);
const LIMIT: usize = 1024 * 1024;

fn kind(pin: &wire::AgentPin) -> Result<AgentKind, Failure> {
    AgentKind::from_name(&pin.agent)
        .filter(|kind| kind.mise_tool() == pin.tool && exact_version(&pin.version))
        .ok_or(INSTALL)
}

pub(crate) fn install(
    user: Option<&str>,
    state: &Path,
    private: &Path,
    pin: &wire::AgentPin,
) -> Result<PathBuf, Failure> {
    let path = agent_files::path(user).map_err(|_private| INSTALL)?;
    install_with_path(user, state, private, pin, path)
}

fn install_with_path(
    user: Option<&str>,
    state: &Path,
    private: &Path,
    pin: &wire::AgentPin,
    mut path: String,
) -> Result<PathBuf, Failure> {
    let kind = kind(pin)?;
    let platform = platform();
    // mise needs uv already on PATH to lock a PyPI dependency graph, and a configured Python to install it.
    if kind == AgentKind::Freehand {
        let prerequisite = ("uv", "0.14.0");
        let mise = Mise::new(
            user,
            state,
            private,
            &path,
            &platform,
            prerequisite.0,
            prerequisite.1,
        );
        let uv = mise.provision("uv", "").map_err(|_private| Failure {
            prerequisite: Some(prerequisite),
            ..INSTALL
        })?;
        let bin = uv.parent().and_then(Path::to_str).ok_or(INSTALL)?;
        path = format!("{bin}:{path}");
    }
    let mise = Mise::new(
        user,
        state,
        private,
        &path,
        &platform,
        &pin.tool,
        &pin.version,
    );
    let python = if kind == AgentKind::Freehand {
        "python = \"3.14.11\"\n"
    } else {
        ""
    };
    let binary = mise
        .provision(agent::binary_name(kind), python)
        .map_err(|_private| INSTALL)?;
    recheck(user, &binary, pin)?;
    Ok(binary)
}

fn platform() -> String {
    platform_name(
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(target_env = "musl"),
    )
}

fn platform_name(os: &str, arch: &str, musl: bool) -> String {
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let suffix = if musl { "-musl" } else { "" };
    format!("{os}-{arch}{suffix}")
}

fn output(mut command: Command, timeout: Duration) -> io::Result<String> {
    command.stdin(Stdio::null()).stderr(Stdio::null());
    agent_files::helper_output_with_timeout(command, timeout, |reader| {
        let mut text = String::new();
        reader.take(LIMIT as u64 + 1).read_to_string(&mut text)?;
        if text.len() > LIMIT {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(text)
    })
}

struct Mise<'a> {
    user: Option<&'a str>,
    root: PathBuf,
    private: PathBuf,
    path: &'a str,
    platform: &'a str,
    tool: &'a str,
    version: &'a str,
}

impl<'a> Mise<'a> {
    fn new(
        user: Option<&'a str>,
        state: &Path,
        private: &Path,
        path: &'a str,
        platform: &'a str,
        tool: &'a str,
        version: &'a str,
    ) -> Self {
        // `MISE_CEILING_PATHS` is a colon-separated list, even for a single directory.
        let key = Path::new("toolchains")
            .join(format!("{platform}-{}-{version}", tool.replace(':', "-")));
        Self {
            user,
            root: state.join(&key),
            private: private.join(key),
            path,
            platform,
            tool,
            version,
        }
    }

    fn run(&self, args: &[&str]) -> io::Result<String> {
        match self.user {
            Some(user) => self.supervised(agent_files::helper_command(user, "agent-mise")?, args),
            None => mise_output(&self.root, self.path, args),
        }
    }

    fn supervised(&self, mut supervisor: Command, args: &[&str]) -> io::Result<String> {
        supervisor
            .arg(&self.root)
            .arg(self.path)
            .arg("--")
            .args(args);
        output(supervisor, INSTALL_TIMEOUT + PROBE_TIMEOUT)
    }
}

pub(crate) fn run_mise(
    root: &Path,
    path: &str,
    args: &[String],
    out: &mut dyn io::Write,
) -> io::Result<()> {
    out.write_all(mise_output(root, path, args)?.as_bytes())
}

// The process that times out mise must be able to signal its children, including uv.
// This lock also survives the loss of the privileged caller while the supervisor runs.
fn mise_output(
    root: &Path,
    path: &str,
    args: &[impl AsRef<std::ffi::OsStr>],
) -> io::Result<String> {
    let guard = File::open(root)?;
    guard.try_lock().map_err(io::Error::from)?;
    let mut cmd = agent_files::shell(
        None,
        r#"
            set -eu
            umask 077
            cd -P "$1"
            search=$2
            shift 2
            locked=1
            if [ "$1" = lock ]; then locked=0; fi
            exec /usr/bin/env -i PATH="$search" HOME="$PWD" MISE_LOCKED="$locked" \
                MISE_CEILING_PATHS="$PWD" MISE_CONFIG_DIR="$PWD/config" \
                MISE_GLOBAL_CONFIG_FILE="$PWD/config/config.toml" \
                MISE_SYSTEM_CONFIG_DIR="$PWD/system" MISE_SYSTEM_DATA_DIR="$PWD/system-data" \
                MISE_DATA_DIR="$PWD/data" MISE_STATE_DIR="$PWD/state" MISE_CACHE_DIR="$PWD/cache" \
                MISE_AUTO_INSTALL=0 MISE_NO_HOOKS=1 MISE_SAFE=1 MISE_LOCKFILE=1 mise "$@"
        "#,
    );
    cmd.arg(root).arg(path).args(args);
    output(cmd, INSTALL_TIMEOUT)
}

impl Mise<'_> {
    fn provision(&self, binary: &str, dependencies: &str) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.private)?;
        let guard = File::open(&self.private)?;
        guard.lock()?;
        let dir = self.root.join("config");
        agent_files::create_dir_all(self.user, &dir)?;
        let config = format!(
            "[tools]\n{dependencies}\"{}\" = \"{}\"\n",
            self.tool, self.version
        );
        let files = self.locked_inputs(&dir, &config)?;
        self.run(&["install", "--locked"])?;
        let request = format!("{}@{}", self.tool, self.version);
        let found = self.run(&["which", "--tool", &request, binary])?;
        if self.snapshot(self.user, &dir, &config)? != files {
            return Err(ErrorKind::InvalidData.into());
        }
        self.executable(Path::new(found.trim_end()))
    }

    fn locked_inputs(&self, dir: &Path, config: &str) -> io::Result<Files> {
        let locked = self.private.join("locked");
        if !locked.try_exists()? {
            // An interrupted `lock` may have left uncommitted inputs in the Agents' directory.
            agent_files::remove(self.user, &dir.join("mise.lock"))?;
            agent_files::write(
                self.user,
                &dir.join("config.toml"),
                config.as_bytes(),
                false,
            )?;
            self.run(&["lock", "--global", "--platform", self.platform])?;
            self.check()?;
            let files = self.snapshot(self.user, dir, config)?;
            self.publish(&files, &locked)?;
            return Ok(files);
        }
        let files = self.snapshot(None, &locked, config)?;
        if fs::read(locked.join("sha256"))? != digest(&files) {
            return Err(ErrorKind::InvalidData.into());
        }
        for (file, bytes) in &files {
            let target = dir.join(file);
            let parent = target.parent().ok_or(ErrorKind::InvalidInput)?;
            agent_files::create_dir_all(self.user, parent)?;
            agent_files::write(self.user, &target, bytes, false)?;
        }
        self.check()?;
        Ok(files)
    }

    fn check(&self) -> io::Result<()> {
        self.run(&["lock", "--global", "--check", "--platform", self.platform])?;
        Ok(())
    }

    fn executable(&self, found: &Path) -> io::Result<PathBuf> {
        if !found.is_absolute() {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut cmd = agent_files::shell(
            self.user,
            r#"
            set -eu
            root=$(/usr/bin/realpath "$1")
            binary=$(/usr/bin/realpath "$2")
            case "$binary" in "$root"/data/installs/*) ;; *) exit 1 ;; esac
            test -f "$binary" && test -x "$binary" || exit 1
            printf '%s' "$binary"
        "#,
        );
        cmd.arg(&self.root).arg(found);
        output(cmd, PROBE_TIMEOUT).map(PathBuf::from)
    }

    fn snapshot(&self, user: Option<&str>, dir: &Path, config: &str) -> io::Result<Files> {
        let read = |file: &Path| agent_files::read(user, &dir.join(file), LIMIT);
        let rendered = read(Path::new("config.toml"))?;
        let lock = read(Path::new("mise.lock"))?;
        let parsed: Lock = toml::from_str(std::str::from_utf8(&lock).map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
        let entry = parsed
            .tools
            .get(self.tool)
            .and_then(|versions| versions.first())
            .ok_or(ErrorKind::InvalidData)?;
        if rendered != config.as_bytes() || entry.version != self.version {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut files = Files::from([("config.toml".into(), rendered), ("mise.lock".into(), lock)]);
        if self.tool == AgentKind::Freehand.mise_tool() {
            let graph = entry.uv.as_ref().ok_or(ErrorKind::InvalidData)?;
            if !graph
                .path
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(ErrorKind::InvalidData.into());
            }
            for name in ["pyproject.toml", "uv.lock"] {
                let file = graph.path.join(name);
                let bytes = read(&file)?;
                files.insert(file, bytes);
            }
        }
        Ok(files)
    }

    fn publish(&self, files: &Files, locked: &Path) -> io::Result<()> {
        let pending = self.private.join("pending");
        for (file, bytes) in files {
            let target = pending.join(file);
            let parent = target.parent().ok_or(ErrorKind::InvalidInput)?;
            fs::create_dir_all(parent)?;
            fs::write(&target, bytes)?;
            File::open(&target)?.sync_all()?;
            File::open(parent)?.sync_all()?;
        }
        let checksum = pending.join("sha256");
        fs::write(&checksum, digest(files))?;
        File::open(checksum)?.sync_all()?;
        File::open(&pending)?.sync_all()?;
        fs::rename(pending, locked)?;
        File::open(&self.private)?.sync_all()
    }
}

type Files = BTreeMap<PathBuf, Vec<u8>>;

fn digest(files: &Files) -> [u8; 32] {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(name.as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    hash.finalize().into()
}

#[derive(Deserialize)]
struct Lock {
    tools: BTreeMap<String, Vec<Entry>>,
}

#[derive(Deserialize)]
struct Entry {
    version: String,
    uv: Option<Graph>,
}

#[derive(Deserialize)]
struct Graph {
    path: PathBuf,
}

// The options are constants in this Outpost binary. A restart, even into the same build, probes them anew.
static VERIFIED: Mutex<BTreeMap<AgentKind, Verified>> = Mutex::new(BTreeMap::new());

struct Verified {
    user: Option<String>,
    binary: PathBuf,
    version: String,
    identity: String,
}

fn identity(user: Option<&str>, binary: &Path) -> Result<String, Failure> {
    if !binary.is_absolute() {
        return Err(INSTALL);
    }
    let mut cmd = agent_files::shell(
        user,
        r#"
        set -eu
        test -f "$1" && test -x "$1" && test "$(/usr/bin/realpath "$1")" = "$1" || exit 1
        exec /usr/bin/stat "$2" "$3" "$1"
    "#,
    );
    cmd.arg(binary);
    if cfg!(target_os = "macos") {
        cmd.args(["-f", "%d:%i:%z:%.9Fm:%.9Fc"]);
    } else {
        cmd.args(["-c", "%d:%i:%s:%y:%z"]);
    }
    output(cmd, PROBE_TIMEOUT).map_err(|_private| INSTALL)
}

pub(crate) fn unchanged(user: Option<&str>, kind: AgentKind, binary: &Path) -> bool {
    let Ok(current) = identity(user, binary) else {
        return false;
    };
    VERIFIED.lock().is_ok_and(|verified| {
        verified.get(&kind).is_some_and(|last| {
            last.user.as_deref() == user && last.binary == binary && last.identity == current
        })
    })
}

fn probe(user: Option<&str>, binary: &Path, args: &[&str]) -> Result<String, Failure> {
    let mut cmd = agent_files::shell_with_path(
        user,
        r#"
        cd / || exit 1
        exec /usr/bin/env -i HOME="$HOME" PATH="$PATH" NO_COLOR=1 DISABLE_UPDATES=1 \
            PI_SKIP_VERSION_CHECK=1 OPENCODE_DISABLE_AUTOUPDATE=1 "$@" 2>&1
    "#,
    )
    .map_err(|_private| CLI)?;
    cmd.arg(binary).args(args);
    output(cmd, PROBE_TIMEOUT).map_err(|_private| CLI)
}

fn check_options(help: &str, flags: &[&str]) -> Result<(), Failure> {
    for flag in flags {
        if !agent::lists_option(help, flag) {
            return Err(Failure {
                flag: Some((*flag).to_owned()),
                ..CLI
            });
        }
    }
    Ok(())
}

pub(crate) fn recheck(
    user: Option<&str>,
    binary: &Path,
    pin: &wire::AgentPin,
) -> Result<(), Failure> {
    let kind = kind(pin)?;
    let before = identity(user, binary)?;
    let version = probe(user, binary, &["--version"])?;
    let reported = version
        .split_whitespace()
        .map(|word| word.strip_prefix('v').unwrap_or(word))
        .find(|word| word.starts_with(|ch: char| ch.is_ascii_digit()));
    if reported != Some(pin.version.as_str()) {
        return Err(INSTALL);
    }
    let cached = VERIFIED
        .lock()
        .map_err(|_poisoned| CLI)?
        .get(&kind)
        .is_some_and(|last| {
            last.user.as_deref() == user
                && last.binary == binary
                && last.version == pin.version
                && last.identity == before
        });
    if !cached {
        let help = probe(user, binary, &["--help"])?;
        check_options(&help, agent::required_flags(kind))?;
        if let Some((command, flag)) = agent::subcommand_flags(kind) {
            let help = probe(user, binary, &[command, "--help"])?;
            check_options(&help, &[flag])?;
        }
    }
    if identity(user, binary)? != before {
        return Err(INSTALL);
    }
    if !cached {
        let verified = Verified {
            user: user.map(str::to_owned),
            binary: binary.to_owned(),
            version: pin.version.clone(),
            identity: before,
        };
        VERIFIED
            .lock()
            .map_err(|_poisoned| CLI)?
            .insert(kind, verified);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    const CODEX: &str = r#"#!/bin/sh
case "$*" in
    --version) echo 'codex-cli 1.2.3' ;;
    --help) echo '-m, --model <MODEL>
-c, --config <K=V>
--sandbox=<MODE>
--ask-for-approval
--dangerously-bypass-approvals-and-sandbox' ;;
    'resume --help') echo '--last' ;;
    *) exit 1 ;;
esac
"#;

    // This executable accepts only the rendered toolchain and a locked install. The PATH substitute
    // has the right version and options too, so checking those alone cannot make the tests pass.
    const MISE: &str = r#"#!/bin/sh
set -eu
bin=${0%/*}
test "$HOME" = "$PWD"
test "$MISE_CEILING_PATHS" = "$PWD"
test "$MISE_CONFIG_DIR" = "$PWD/config"
test "$MISE_DATA_DIR" = "$PWD/data"
test "$MISE_CACHE_DIR" = "$PWD/cache"
test "$MISE_STATE_DIR" = "$PWD/state"
test "$MISE_SYSTEM_CONFIG_DIR" = "$PWD/system"
test -z "${CARGO_MANIFEST_DIR-}${GITHUB_TOKEN-}${SSH_AUTH_SOCK-}${MISE_ENV-}"
config=$MISE_GLOBAL_CONFIG_FILE
lock=$MISE_CONFIG_DIR/mise.lock
tool=$(/usr/bin/sed -n 's/^"\([^"]*\)" = .*/\1/p' "$config")
version=$(/usr/bin/sed -n 's/^".*" = "\(.*\)"/\1/p' "$config")
sidecar=.mise/locks/pipx-freehand-ai/$version
mode=$(/bin/cat "$bin/mode")
name=$tool
if [ "$tool" = pipx:freehand-ai ]; then
    name=freehand
    /usr/bin/grep -q '^python = "3.14.11"$' "$config"
    case "$(command -v uv)" in */data/installs/uv/0.14.0/uv) ;; *) exit 1 ;; esac
fi
target=$MISE_DATA_DIR/installs/$name/$version
case "$*" in
    'lock --global --check --platform '*)
        /usr/bin/grep -Fq "version = \"$version\"" "$lock"
        if [ "$name" = freehand ]; then
            test -s "$MISE_CONFIG_DIR/$sidecar/uv.lock"
            test -s "$MISE_CONFIG_DIR/$sidecar/pyproject.toml"
        fi
        ;;
    'lock --global --platform '*)
        test ! -f "$lock"
        echo "$tool" >> "$bin/locks"
        printf '[[tools."%s"]]\nversion = "%s"\n' "$tool" "$version" > "$lock"
        if [ "$mode" = interrupt ]; then exit 1; fi
        if [ "$name" = freehand ]; then
            /bin/mkdir -p "$MISE_CONFIG_DIR/$sidecar"
            echo "uv = { path = \"$sidecar\" }" >> "$lock"
            echo graph > "$MISE_CONFIG_DIR/$sidecar/uv.lock"
            echo project > "$MISE_CONFIG_DIR/$sidecar/pyproject.toml"
        fi
        ;;
    'install --locked')
        test -f "$lock"
        if [ "$mode" = offline ]; then echo 'private installer diagnostic' >&2; exit 1; fi
        if [ "$mode" = drift ]; then echo '# changed' >> "$lock"; fi
        /bin/mkdir -p "$target"
        if [ ! -e "$target/$name" ]; then /bin/cp "$bin/$name" "$target/$name"; fi
        ;;
    "which --tool $tool@$version $name")
        test "$MISE_LOCKED" = 1
        case "$mode" in
            shadow) echo "$bin/$name" ;;
            relative) echo "$name" ;;
            link) /bin/ln -sf "$bin/$name" "$target/$name"; echo "$target/$name" ;;
            *) echo "$target/$name" ;;
        esac
        ;;
    *) exit 1 ;;
esac
"#;

    fn executable(file: &Path, script: &str) -> io::Result<()> {
        fs::write(file, script)?;
        fs::set_permissions(file, fs::Permissions::from_mode(0o700))
    }

    fn pin(kind: AgentKind) -> wire::AgentPin {
        wire::AgentPin {
            agent: kind.name().to_owned(),
            tool: kind.mise_tool().to_owned(),
            version: "1.2.3".to_owned(),
        }
    }

    struct Host(PathBuf);

    impl Host {
        fn new() -> io::Result<Self> {
            let suffix = getrandom::u64().map_err(|error| io::Error::other(error.to_string()))?;
            let dir = std::env::temp_dir()
                .canonicalize()?
                .join(format!("jidoka mise {suffix}"));
            let bin = dir.join("bin");
            fs::create_dir_all(&bin)?;
            fs::write(dir.join("mise.toml"), "[tools]\ncodex = 'latest'")?;
            executable(&bin.join("mise"), MISE)?;
            executable(&bin.join("codex"), CODEX)?;
            fs::write(bin.join("mode"), "online")?;
            Ok(Self(dir))
        }

        fn mode(&self, mode: &str) {
            fs::write(self.0.join("bin/mode"), mode).expect("fixture mode");
        }

        fn provision(&self, pin: &wire::AgentPin) -> Result<PathBuf, Failure> {
            install_with_path(
                None,
                &self.0.join("state"),
                &self.0.join("private"),
                pin,
                self.0.join("bin").display().to_string(),
            )
        }

        fn root(&self, base: &str, name: &str) -> PathBuf {
            self.0
                .join(base)
                .join("toolchains")
                .join(format!("{}-{name}-1.2.3", platform()))
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn lock_platform_uses_mise_architectures_and_distinguishes_musl() {
        assert_eq!(platform_name("linux", "x86_64", false), "linux-x64");
        assert_eq!(platform_name("linux", "x86_64", true), "linux-x64-musl");
        assert_eq!(platform_name("macos", "aarch64", false), "macos-arm64");
        assert_eq!(platform_name("linux", "riscv64", false), "linux-riscv64");
    }

    #[test]
    fn a_supervised_probe_uses_the_toolchain_directory_and_search_path() {
        let host = Host::new().expect("Host");
        let path = host.0.join("bin").display().to_string();
        let platform = platform();
        let mise = Mise::new(
            Some("agents"),
            &host.0.join("state"),
            &host.0.join("private"),
            &path,
            &platform,
            "codex",
            "1.2.3",
        );
        host.provision(&pin(AgentKind::Codex)).expect("install");
        let supervisor = agent_files::shell(
            None,
            r#"set -eu
            cd "$1"
            export PATH="$2"
            test "$3" = --
            shift 3
            printf '%s\n' "$PWD"
            exec "$@""#,
        );
        let version = mise
            .supervised(supervisor, &["codex", "--version"])
            .expect("supervised probe");
        assert_eq!(
            version,
            format!("{}\ncodex-cli 1.2.3\n", mise.root.display())
        );
        mise.run(&["install", "--locked"])
            .expect_err("must not install as the Outpost when the Agent helper is unavailable");
    }

    #[test]
    fn concurrent_installs_share_a_lock_and_private_drift_is_not_relocked() {
        let host = Host::new().expect("Host");
        let pin = pin(AgentKind::Codex);
        let binary = std::thread::scope(|scope| {
            let first = scope.spawn(|| host.provision(&pin));
            let second = host.provision(&pin).expect("second install");
            assert_eq!(
                first.join().expect("thread").expect("first install"),
                second
            );
            second
        });
        assert!(binary.is_absolute() && binary.starts_with(host.0.join("state")));
        assert_ne!(binary, host.0.join("bin/codex"));
        let lock = host.root("private", "codex").join("locked/mise.lock");
        fs::write(lock, "[[tools.codex]]\nversion = \"1.2.3\"\n# edited\n").expect("drift");
        assert!(!host.provision(&pin).expect_err("corrupt lock").cli);
        assert_eq!(
            fs::read_to_string(host.0.join("bin/locks")).expect("locks"),
            "codex\n"
        );
    }

    #[test]
    fn interrupted_lock_is_not_published_but_failed_install_keeps_its_lock() {
        let host = Host::new().expect("Host");
        let pin = pin(AgentKind::Codex);
        host.mode("interrupt");
        host.provision(&pin).expect_err("interrupted lock");
        assert!(!host.root("private", "codex").join("locked").exists());
        host.mode("offline");
        let failure = host.provision(&pin).expect_err("failed download");
        assert!(!failure.cli && failure.flag.is_none());
        let lock = host.root("state", "codex").join("config/mise.lock");
        fs::write(&lock, "Worktree substitute").expect("tamper");
        host.mode("drift");
        host.provision(&pin).expect_err("install changed the lock");
        host.mode("online");
        host.provision(&pin).expect("resume from private lock");
        assert_eq!(
            fs::read_to_string(host.0.join("bin/locks")).expect("locks"),
            "codex\ncodex\n"
        );
    }

    #[test]
    fn changing_a_pin_keeps_the_old_executable_for_live_runs() {
        let host = Host::new().expect("Host");
        let mut pin = pin(AgentKind::Codex);
        let old = host.provision(&pin).expect("initial version");
        pin.version = "1.2.4".into();
        executable(&host.0.join("bin/codex"), &CODEX.replace("1.2.3", "1.2.4"))
            .expect("new release");
        let new = host.provision(&pin).expect("new version");
        assert_ne!(old, new);
        assert_eq!(fs::read_to_string(old).expect("old binary"), CODEX);
    }

    #[test]
    fn a_path_substitute_is_never_an_installation() {
        let host = Host::new().expect("Host");
        let mut pin = pin(AgentKind::Codex);
        for mode in ["shadow", "relative", "link"] {
            host.mode(mode);
            assert!(!host.provision(&pin).expect_err("substitute").cli);
        }
        fs::remove_file(host.0.join("bin/mise")).expect("remove mise");
        assert!(!host.provision(&pin).expect_err("missing mise").cli);
        pin.tool = "pi".into();
        install(None, &host.0, &host.0, &pin).expect_err("wrong tool");
    }

    #[test]
    fn a_failed_freehand_bootstrap_names_uv_not_the_agent() {
        let host = Host::new().expect("Host");
        host.mode("offline");
        let failure = host
            .provision(&pin(AgentKind::Freehand))
            .expect_err("failed bootstrap");
        assert_eq!(failure.prerequisite, Some(("uv", "0.14.0")));
    }

    #[tokio::test]
    async fn a_stalled_install_cannot_leave_its_children_writing_into_a_retry() {
        let host = Host::new().expect("Host");
        let marker = host.0.join("orphan");
        let mut command = agent_files::shell(None, "(sleep 0.3; touch \"$1\") & wait");
        command.arg(&marker);
        let timeout = output(command, Duration::from_millis(100)).expect_err("timeout");
        assert_eq!(timeout.kind(), ErrorKind::TimedOut);
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(!marker.exists());
    }

    #[test]
    fn freehand_restores_the_locked_python_graph_without_system_uv() {
        let host = Host::new().expect("Host");
        executable(&host.0.join("bin/uv"), "#!/bin/sh\nexit 0\n").expect("uv");
        executable(
            &host.0.join("bin/freehand"),
            r#"#!/bin/sh
case "$*" in
    --version) echo 'freehand 1.2.3' ;;
    --help) echo '-c -p --effort --model' ;;
    *) exit 1 ;;
esac
"#,
        )
        .expect("Freehand");
        let pin = pin(AgentKind::Freehand);
        let binary = host.provision(&pin).expect("locked install");
        fs::remove_dir_all(host.root("state", "pipx-freehand-ai").join("config"))
            .expect("remove public copy");
        assert_eq!(host.provision(&pin).expect("restored lock"), binary);
        assert_eq!(
            fs::read_to_string(host.0.join("bin/locks")).expect("locks"),
            "uv\npipx:freehand-ai\n"
        );
    }

    #[test]
    fn late_recheck_requires_the_same_version_and_successful_help_for_each_command() {
        let host = Host::new().expect("Host");
        let pin = pin(AgentKind::Codex);
        let binary = host.provision(&pin).expect("initial verification");
        recheck(None, &binary, &pin).expect("unchanged binary");
        for (replacement, flag) in [
            (CODEX.replace("--sandbox", "--sandbox-mode"), "--sandbox"),
            (
                CODEX.replace("--sandbox=<MODE>", "Migration note: --sandbox was removed"),
                "--sandbox",
            ),
            (
                CODEX
                    .replace("--last", "--last-used")
                    .replace("-m,", "--last -m,"),
                "--last",
            ),
            (CODEX.replace("-m,", "-more,"), "-m"),
        ] {
            executable(&binary, &replacement).expect("replace");
            let failure = recheck(None, &binary, &pin).expect_err("misleading prefix");
            assert!(failure.cli);
            assert_eq!(failure.flag.as_deref(), Some(flag));
        }
        executable(
            &binary,
            &CODEX.replace("sandbox' ;;", "sandbox'; exit 3 ;;"),
        )
        .expect("broken help");
        assert!(recheck(None, &binary, &pin).expect_err("nonzero help").cli);
        executable(&binary, &CODEX.replace("1.2.3' ;;", "1.2.3'; exit 3 ;;"))
            .expect("broken version");
        assert!(
            recheck(None, &binary, &pin)
                .expect_err("nonzero version")
                .cli
        );
        recheck(None, Path::new("codex"), &pin).expect_err("not an absolute path");
        executable(&binary, &CODEX.replace("1.2.3", "1.2.30 (wanted 1.2.3)"))
            .expect("wrong version");
        assert!(!recheck(None, &binary, &pin).expect_err("wrong version").cli);
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o600)).expect("chmod");
        recheck(None, &binary, &pin).expect_err("no longer executable");
        assert!(!unchanged(None, AgentKind::Codex, &binary));
    }

    #[test]
    fn verifies_stderr_options_and_requires_agy_usage_json() {
        let host = Host::new().expect("Host");
        let binary = host.0.join(agent::binary_name(AgentKind::Agy));
        let pin = pin(AgentKind::Agy);
        let script = r#"#!/bin/sh
case "$*" in
    --version) echo '1.2.3' ;;
    --help) echo '-i --settings --effort --model --continue --sandbox --dangerously-skip-permissions' >&2 ;;
    'usage --help') echo '--json' >&2 ;;
    *) exit 1 ;;
esac
"#;
        executable(&binary, script).expect("agy");
        recheck(None, &binary, &pin).expect("agy");
        executable(&binary, &script.replace("--json", "--jsonl")).expect("changed agy");
        let failure = recheck(None, &binary, &pin).expect_err("usage option");
        assert_eq!(failure.flag.as_deref(), Some("--json"));
    }

    #[test]
    fn verifies_cli_options_for_claude_pi_and_opencode() {
        let host = Host::new().expect("Host");
        for (kind, version, help) in [
            (
                AgentKind::ClaudeCode,
                "1.2.3 (Claude Code)",
                "--mcp-config --permission-mode --disallowedTools --allowedTools --dangerously-skip-permissions --append-system-prompt --model --effort --continue",
            ),
            (
                AgentKind::Pi,
                "1.2.3",
                "--tools --approve --session-id -e --append-system-prompt --model --thinking",
            ),
            (
                AgentKind::OpenCode,
                "opencode v1.2.3",
                "--standalone --auto --prompt --continue",
            ),
        ] {
            let script = format!(
                "#!/bin/sh\ncase \"$1\" in --version) echo '{version}' ;; --help) echo '{help}' ;; *) exit 1 ;; esac\n"
            );
            let binary = host.0.join(agent::binary_name(kind));
            executable(&binary, &script).expect("Agent");
            recheck(None, &binary, &pin(kind)).expect("Agent CLI");
        }
    }
}
