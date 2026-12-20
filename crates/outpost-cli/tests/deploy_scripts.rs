//! The Outpost install and update scripts of `deploy/`, run under `sh` against a stub container engine on `PATH`.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use jidoka_outpost_cli::update::run_update_command_with_timeout;

const IMAGE: &str = "reg.example/jidoka/factory";
const OLD: &str = "old binary\n";

/// Logs its arguments, fails the subcommand named by `STUB_FAIL`, and plays `create` and `cp`; the
/// binary it copies out starts with the line of `STUB_SHEBANG`.
const STUB_ENGINE: &str = r#"#!/bin/sh
echo "$*" >> "$STUB_LOG"
if [ "${STUB_FAIL:-}" = "$1" ]; then echo "stub $1 failed" >&2; exit 1; fi
case "$1" in
  create) echo stub-container ;;
  cp) printf '%s\nexit 0\n' "${STUB_SHEBANG:-#!/bin/sh}" > "$3" ;;
esac
"#;

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    /// A home with an installed `jidoka-outpost` of [`OLD`] in `.local/bin`.
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("jidoka-deploy-{name}-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        let sb = Self { root };
        fs::create_dir_all(sb.root.join("engine")).unwrap();
        make_executable(&sb.root.join("engine/podman"), STUB_ENGINE);
        fs::create_dir_all(sb.bin_dir()).unwrap();
        make_executable(&sb.installed(), OLD);
        sb
    }

    fn bin_dir(&self) -> PathBuf {
        self.root.join("home/.local/bin")
    }

    fn installed(&self) -> PathBuf {
        self.bin_dir().join("jidoka-outpost")
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn path(&self) -> String {
        format!(
            "{}:{}",
            self.root.join("engine").display(),
            std::env::var("PATH").unwrap()
        )
    }

    fn sh(&self, script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg(deploy(script))
            .env_clear()
            .env("PATH", self.path())
            .env("HOME", self.root.join("home"))
            .env("STUB_LOG", self.root.join("calls.log"));
        cmd
    }

    fn update(&self) -> Command {
        let mut cmd = self.sh("update-outpost.sh");
        cmd.env("JIDOKA_OUTPOST_RELEASE_IMAGE", IMAGE);
        cmd
    }

    /// What the update left in the directories it may touch, other than the installed binary.
    fn leftovers(&self) -> Vec<String> {
        let mut names = Vec::new();
        for dir in [self.bin_dir(), self.root.join("home/.local")] {
            for entry in fs::read_dir(dir).unwrap() {
                names.push(entry.unwrap().file_name().to_string_lossy().into_owned());
            }
        }
        names.retain(|n| n != "jidoka-outpost" && n != "bin");
        names
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.root));
    }
}

fn make_executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn deploy(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../deploy")
        .join(name)
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn update_installs_the_binary_of_the_image_atomically() {
    let sb = Sandbox::new("outpost-ok");
    let out = sb
        .update()
        .env("JIDOKA_TARGET_VERSION", "abc123")
        .env("JIDOKA_OUTPOST_BIN_DIR", sb.bin_dir())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let calls = sb.calls();
    let verbs: Vec<_> = calls.iter().filter_map(|c| c.split(' ').next()).collect();
    assert_eq!(verbs, ["pull", "create", "cp", "rm"]);
    assert!(calls.contains(&format!("pull -q {IMAGE}:abc123")));
    assert!(calls.contains(&format!("create {IMAGE}:abc123")));
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("cp stub-container:/usr/local/bin/jidoka-outpost "))
    );
    assert_eq!(calls.last().unwrap(), "rm -f stub-container");
    assert_eq!(
        fs::read_to_string(sb.installed()).unwrap(),
        "#!/bin/sh\nexit 0\n"
    );
    assert_eq!(
        fs::metadata(sb.installed()).unwrap().permissions().mode() & 0o111,
        0o111
    );
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
}

#[test]
fn update_defaults_to_the_latest_tag_and_the_home_bin_dir() {
    let sb = Sandbox::new("outpost-default");
    let out = sb.update().output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        sb.calls().first().unwrap(),
        &format!("pull -q {IMAGE}:latest")
    );
    assert_ne!(fs::read_to_string(sb.installed()).unwrap(), OLD);
}

#[test]
fn update_leaves_the_installed_binary_alone_when_a_step_fails() {
    for (fails, shebang) in [
        ("pull", "#!/bin/sh"),
        ("create", "#!/bin/sh"),
        ("cp", "#!/bin/sh"),
        ("", "#!/nonexistent/interpreter"),
    ] {
        let sb = Sandbox::new("outpost-fail");
        let out = sb
            .update()
            .env("STUB_FAIL", fails)
            .env("STUB_SHEBANG", shebang)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{fails:?}: {}", stderr(&out));
        let message = stderr(&out);
        assert!(
            !message.is_empty() && message.len() < 200,
            "{fails:?}: {message}"
        );
        assert_eq!(
            fs::read_to_string(sb.installed()).unwrap(),
            OLD,
            "{fails:?}"
        );
        assert!(sb.leftovers().is_empty(), "{fails:?}: {:?}", sb.leftovers());
        if fails != "pull" && fails != "create" {
            assert_eq!(
                sb.calls().last().unwrap(),
                "rm -f stub-container",
                "{fails:?}"
            );
        }
    }
}

#[test]
fn update_refuses_bad_settings_before_calling_the_engine() {
    let sb = Sandbox::new("outpost-refuse");
    let long = "a".repeat(129);
    for tag in ["-x", "a;b", "a/b", long.as_str()] {
        let out = sb
            .update()
            .env("JIDOKA_TARGET_VERSION", tag)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{tag:?}");
    }
    for image in ["", "-x", "Reg/Upper", "a b"] {
        let out = sb
            .sh("update-outpost.sh")
            .env("JIDOKA_OUTPOST_RELEASE_IMAGE", image)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{image:?}");
        assert!(
            stderr(&out).contains("JIDOKA_OUTPOST_RELEASE_IMAGE"),
            "{}",
            stderr(&out)
        );
    }
    assert!(sb.calls().is_empty(), "the engine ran");
    assert_eq!(fs::read_to_string(sb.installed()).unwrap(), OLD);
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());
}

#[test]
fn install_replaces_the_binary_and_refuses_a_missing_source() {
    let sb = Sandbox::new("outpost-install");
    let source = sb.root.join("new-binary");
    fs::write(&source, "new binary\n").unwrap();

    let out = sb
        .sh("install-outpost.sh")
        .arg(&source)
        .arg(sb.bin_dir())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(sb.installed()).unwrap(), "new binary\n");
    assert_eq!(
        fs::metadata(sb.installed()).unwrap().permissions().mode() & 0o111,
        0o111
    );
    assert!(sb.leftovers().is_empty(), "{:?}", sb.leftovers());

    let out = sb
        .sh("install-outpost.sh")
        .arg(sb.root.join("missing"))
        .arg(sb.bin_dir())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        sb.sh("install-outpost.sh").output().unwrap().status.code(),
        Some(2)
    );
    assert_eq!(fs::read_to_string(sb.installed()).unwrap(), "new binary\n");
}

#[test]
fn the_scripts_are_executable() {
    for name in ["update-outpost.sh", "install-outpost.sh"] {
        let mode = fs::metadata(deploy(name)).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "{name} is not executable");
    }
}

/// A command the Outpost can run: its runner splits the string on whitespace and runs no shell, so the
/// settings the script reads travel in a wrapper that executes the real script.
fn wrapper(sb: &Sandbox, fail: &str) -> String {
    let path = sb.root.join("update-command");
    make_executable(
        &path,
        &format!(
            "#!/bin/sh\nexec env PATH='{}' STUB_LOG='{}' STUB_FAIL='{fail}' JIDOKA_OUTPOST_RELEASE_IMAGE='{IMAGE}' \
             JIDOKA_OUTPOST_BIN_DIR='{}' '{}'\n",
            sb.path(),
            sb.root.join("calls.log").display(),
            sb.bin_dir().display(),
            deploy("update-outpost.sh").display()
        ),
    );
    path.display().to_string()
}

#[tokio::test]
async fn the_outpost_runner_runs_update_outpost_and_reports_its_error() {
    let sb = Sandbox::new("outpost-runner");
    let argv = [wrapper(&sb, "pull")];
    let err =
        run_update_command_with_timeout(&argv, "upd-1", Some("abc123"), Duration::from_secs(20))
            .await
            .unwrap_err();
    assert!(
        err.contains("exited with status") && err.ends_with("stub pull failed"),
        "{err}"
    );
    assert_eq!(fs::read_to_string(sb.installed()).unwrap(), OLD);

    let argv = [wrapper(&sb, "")];
    run_update_command_with_timeout(&argv, "upd-2", Some("abc123"), Duration::from_secs(20))
        .await
        .unwrap();
    assert_ne!(fs::read_to_string(sb.installed()).unwrap(), OLD);
}
