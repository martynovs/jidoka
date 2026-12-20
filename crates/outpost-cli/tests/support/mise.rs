//! A `mise` that is a shell script: it logs where it ran, what it was asked and the environment it had, installs nothing and says what the
//! test made of the Agents' binaries, so that the Toolchain is exercised with no network and no real mise.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use jidoka_domain::agent::AgentKind;
use jidoka_outpost_cli::agent::{binary_name, read_only_flags};
use jidoka_outpost_cli::toolchain::{Toolchain, backend};

/// The fake mise, and the Agents' binaries it finds, under a directory of its own.
pub struct Fake {
    pub root: PathBuf,
}

fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl Fake {
    /// A fake mise whose Agents' binaries all list every flag a `read_only` Role needs, and that installs `node@22.1.0`.
    pub fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("jidoka-mise-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let fake = Self { root };
        std::fs::write(
            fake.root.join("ls.json"),
            r#"{"node":[{"version":"22.1.0","installed":true},{"version":"20.0.0","installed":false}]}"#,
        )
        .unwrap();
        let (root, dir) = (
            fake.root.display(),
            fake.toolchain_dir().display().to_string(),
        );
        executable(
            &fake.mise(),
            &format!(
                r#"#!/bin/sh
echo "== $PWD :: $*" >> "{root}/mise.log"
env | sort >> "{root}/mise.log"
case "$1" in
install)
    case "$PWD" in
    "{dir}") [ -f "{root}/fail-agents" ] && {{ cat "{root}/fail-agents" >&2; exit 1; }} ;;
    *) [ -f "{root}/fail-project" ] && {{ cat "{root}/fail-project" >&2; exit 1; }} ;;
    esac ;;
which) [ -e "{root}/bin/$2" ] && echo "{root}/bin/$2" || {{ echo "no $2" >&2; exit 1; }} ;;
ls) cat "{root}/ls.json" ;;
esac
exit 0
"#
            ),
        );
        for kind in AgentKind::ALL.into_iter().filter(|&k| backend(k).is_some()) {
            fake.agent(kind, None);
        }
        fake
    }

    pub fn mise(&self) -> PathBuf {
        self.root.join("mise")
    }

    pub fn toolchain_dir(&self) -> PathBuf {
        self.root.join("toolchain")
    }

    /// The binary of `kind`, whose `--help` lists every flag a `read_only` Role needs but `without`.
    pub fn agent(&self, kind: AgentKind, without: Option<&str>) {
        let flags: Vec<&str> = read_only_flags(kind)
            .iter()
            .copied()
            .filter(|flag| Some(*flag) != without)
            .collect();
        executable(
            &self.root.join("bin").join(binary_name(kind)),
            &format!("#!/bin/sh\necho \"usage: {}\"\n", flags.join(" ")),
        );
    }

    /// The path of the binary of `kind`.
    pub fn binary(&self, kind: AgentKind) -> PathBuf {
        self.root.join("bin").join(binary_name(kind))
    }

    /// Make the install of the `scope` (`agents` or `project`) fail with `stderr`.
    pub fn fail(&self, scope: &str, stderr: &str) {
        std::fs::write(self.root.join(format!("fail-{scope}")), stderr).unwrap();
    }

    /// Make the install of the `scope` succeed again.
    pub fn mend(&self, scope: &str) {
        std::fs::remove_file(self.root.join(format!("fail-{scope}"))).unwrap();
    }

    /// What mise was run with: one section for each run, its directory and arguments, then its environment.
    pub fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("mise.log"))
            .unwrap_or_default()
            .split("== ")
            .skip(1)
            .map(str::to_owned)
            .collect()
    }

    pub fn toolchain(&self) -> Toolchain {
        Toolchain {
            mise: self.mise(),
            dir: self.toolchain_dir(),
            pins: std::collections::BTreeMap::new(),
            agent_user: None,
        }
    }
}
