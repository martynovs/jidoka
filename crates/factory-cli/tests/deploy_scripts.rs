//! The release and Factory update scripts of `deploy/`, run under `sh` against a stub container engine on `PATH`.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use jidoka_factory_cli::update::run_command;

const IMAGE: &str = "reg.example/jidoka/factory";
const LOCAL: &str = "localhost/jidoka-factory";

/// Logs its arguments, fails the subcommand named by `STUB_FAIL`, and plays `create` and `cp`.
const STUB_ENGINE: &str = r#"#!/bin/sh
echo "$*" >> "$STUB_LOG"
if [ "${STUB_FAIL:-}" = "$1" ]; then echo "stub $1 failed" >&2; exit 1; fi
if [ "$1" = pull ] && [ -n "${STUB_DROP:-}" ]; then rm -f "$STUB_DROP"; fi
case "$1" in
  create) echo stub-container ;;
  cp) printf '#!/bin/sh\nexit 0\n' > "$3" ;;
esac
"#;

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("jidoka-deploy-{name}-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        fs::create_dir_all(root.join("bin")).unwrap();
        make_executable(&root.join("bin/podman"), STUB_ENGINE);
        fs::create_dir_all(root.join("update")).unwrap();
        Self { root }
    }

    fn update_dir(&self) -> PathBuf {
        self.root.join("update")
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn sh(&self, script: &Path) -> Command {
        let path = format!(
            "{}:{}",
            self.root.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut cmd = Command::new("sh");
        cmd.arg(script)
            .env_clear()
            .env("PATH", path)
            .env("HOME", &self.root)
            .env("STUB_LOG", self.root.join("calls.log"))
            .env("JIDOKA_UPDATE_DIR", self.update_dir());
        cmd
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

async fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Plays the host: waits for the request, returns it, and answers with `result`.
async fn answer(dir: &Path, result: &str) -> String {
    wait_for(&dir.join("request")).await;
    let request = fs::read_to_string(dir.join("request")).unwrap();
    fs::write(dir.join("result"), result).unwrap();
    request
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", stderr(&out));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A committed copy of the repository's release inputs, which `release.sh` locates by its own path.
fn release_repo(sb: &Sandbox) -> (PathBuf, String) {
    let repo = sb.root.join("repo");
    fs::create_dir_all(repo.join("deploy")).unwrap();
    fs::create_dir_all(repo.join("ci")).unwrap();
    fs::copy(deploy("release.sh"), repo.join("deploy/release.sh")).unwrap();
    fs::write(repo.join("ci/factory.Dockerfile"), "FROM scratch\n").unwrap();
    fs::write(repo.join(".gitignore"), "/dist/\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "init"]);
    let sha = git(&repo, &["rev-parse", "--short=12", "HEAD"]);
    (repo, sha)
}

#[test]
fn the_scripts_are_executable() {
    for name in [
        "release.sh",
        "update-factory.sh",
        "update-factory-host.sh",
        "update-outpost.sh",
        "install-outpost.sh",
    ] {
        let mode = fs::metadata(deploy(name)).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "{name} is not executable");
    }
}

#[test]
fn release_builds_tags_and_exports_without_pushing() {
    let sb = Sandbox::new("release");
    let (repo, sha) = release_repo(&sb);
    let out = sb
        .sh(&repo.join("deploy/release.sh"))
        .arg(IMAGE)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let calls = sb.calls();
    let build = calls.first().unwrap();
    assert!(build.starts_with("build -f "), "{build}");
    assert!(
        build.contains(&format!("--build-arg JIDOKA_BUILD_SHA={sha}")),
        "{build}"
    );
    assert!(
        build.contains(&format!("-t {IMAGE}:{sha} -t {IMAGE}:latest")),
        "{build}"
    );
    assert!(calls.iter().all(|c| !c.starts_with("push")), "{calls:?}");
    assert!(
        calls.contains(&"rm -f stub-container".to_owned()),
        "{calls:?}"
    );

    let dist = repo.join("dist");
    let mode = fs::metadata(dist.join("jidoka-outpost"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111);
    let check = Command::new("sha256sum")
        .args(["-c", "jidoka-outpost.sha256"])
        .current_dir(&dist)
        .output()
        .unwrap();
    assert!(check.status.success(), "{}", stderr(&check));
    assert_eq!(fs::read_dir(&dist).unwrap().count(), 2);
}

#[test]
fn release_pushes_both_tags_only_with_push() {
    let sb = Sandbox::new("release-push");
    let (repo, sha) = release_repo(&sb);
    let out = sb
        .sh(&repo.join("deploy/release.sh"))
        .args(["--push", IMAGE])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = sb.calls();
    let pushes: Vec<_> = calls.iter().filter(|c| c.starts_with("push ")).collect();
    assert_eq!(
        pushes,
        [
            &format!("push {IMAGE}:{sha}"),
            &format!("push {IMAGE}:latest")
        ]
    );
}

#[test]
fn release_refuses_a_dirty_tree_and_a_bad_repository_before_building() {
    let sb = Sandbox::new("release-refuse");
    let (repo, _) = release_repo(&sb);
    let script = repo.join("deploy/release.sh");

    for bad in ["", "-x", "Reg/Upper", "a b", "a;b"] {
        let out = sb.sh(&script).arg(bad).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {}", stderr(&out));
    }
    fs::write(repo.join("stray"), "x").unwrap();
    let out = sb.sh(&script).arg(IMAGE).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("not clean"), "{}", stderr(&out));
    assert!(sb.calls().is_empty(), "the engine ran");
    assert!(!repo.join("dist").exists());
}

#[test]
fn release_leaves_no_half_written_export_when_a_step_fails() {
    for failing in ["build", "create", "cp", "push"] {
        let sb = Sandbox::new(&format!("release-fail-{failing}"));
        let (repo, _) = release_repo(&sb);
        let out = sb
            .sh(&repo.join("deploy/release.sh"))
            .env("STUB_FAIL", failing)
            .args(["--push", IMAGE])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{failing}");
        let leftovers: Vec<_> = fs::read_dir(repo.join("dist"))
            .map(|d| d.map(|e| e.unwrap().file_name()).collect::<Vec<_>>())
            .unwrap_or_default();
        if failing == "push" {
            assert_eq!(leftovers.len(), 2, "the export is complete before the push");
        } else {
            assert!(leftovers.is_empty(), "{failing}: {leftovers:?}");
        }
        if failing != "build" && failing != "create" {
            assert!(
                sb.calls().contains(&"rm -f stub-container".to_owned()),
                "{failing}"
            );
        }
    }
}

fn factory_script(sb: &Sandbox, id: &str, tag: Option<&str>) -> Command {
    let mut cmd = sb.sh(&deploy("update-factory.sh"));
    cmd.env("JIDOKA_UPDATE_ID", id)
        .env("JIDOKA_UPDATE_WAIT_SECS", "5")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(tag) = tag {
        cmd.env("JIDOKA_TARGET_VERSION", tag);
    }
    cmd
}

#[test]
fn update_factory_refuses_bad_values_before_writing_a_request() {
    let long = "a".repeat(129);
    for (id, tag) in [
        ("upd-1", "-x"),
        ("upd-1", "a;b"),
        ("upd-1", "a/b"),
        ("upd-1", long.as_str()),
        ("", "v1"),
        ("upd 1", "v1"),
    ] {
        let sb = Sandbox::new("factory-bad");
        let out = factory_script(&sb, id, Some(tag)).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{id:?} {tag:?}");
        assert!(
            stderr(&out).starts_with("error: invalid"),
            "{}",
            stderr(&out)
        );
        assert!(!sb.update_dir().join("request").exists());
    }
}

#[tokio::test]
async fn update_factory_exits_zero_when_the_host_answers_ok() {
    let sb = Sandbox::new("factory-ok");
    let child = factory_script(&sb, "upd-1", Some("abc123"))
        .spawn()
        .unwrap();
    let request = answer(&sb.update_dir(), "upd-1 ok\n").await;
    assert_eq!(request, "upd-1 abc123\n");
    assert!(child.wait_with_output().unwrap().status.success());
}

#[tokio::test]
async fn update_factory_asks_for_latest_without_a_target_version() {
    let sb = Sandbox::new("factory-latest");
    let child = factory_script(&sb, "upd-2", None).spawn().unwrap();
    assert_eq!(
        answer(&sb.update_dir(), "upd-2 ok\n").await,
        "upd-2 latest\n"
    );
    assert!(child.wait_with_output().unwrap().status.success());
}

#[tokio::test]
async fn update_factory_reports_the_host_error_and_withdraws_its_request() {
    let sb = Sandbox::new("factory-error");
    let child = factory_script(&sb, "upd-1", Some("abc123"))
        .spawn()
        .unwrap();
    answer(&sb.update_dir(), "upd-1 error pull of x failed: boom\n").await;
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "error: pull of x failed: boom\n");
    assert!(!sb.update_dir().join("request").exists());
}

#[tokio::test]
async fn update_factory_ignores_an_answer_for_another_update_and_times_out() {
    let sb = Sandbox::new("factory-timeout");
    let child = factory_script(&sb, "upd-1", Some("abc123"))
        .env("JIDOKA_UPDATE_WAIT_SECS", "1")
        .spawn()
        .unwrap();
    answer(&sb.update_dir(), "upd-0 ok\n").await;
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("no answer from the host within 1s"),
        "{}",
        stderr(&out)
    );
    assert!(!sb.update_dir().join("request").exists());
}

fn host_script(sb: &Sandbox, request: &str) -> Command {
    fs::write(sb.update_dir().join("request"), request).unwrap();
    let mut cmd = sb.sh(&deploy("update-factory-host.sh"));
    cmd.env("JIDOKA_RELEASE_IMAGE", IMAGE);
    cmd
}

fn result_of(sb: &Sandbox) -> Option<String> {
    fs::read_to_string(sb.update_dir().join("result")).ok()
}

#[test]
fn host_update_activates_the_pulled_image_after_keeping_the_old_one() {
    let sb = Sandbox::new("host-ok");
    let out = host_script(&sb, "upd-1 abc123\n").output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        sb.calls(),
        [
            format!("pull -q {IMAGE}:abc123"),
            format!("tag {LOCAL}:latest {LOCAL}:previous"),
            format!("tag {IMAGE}:abc123 {LOCAL}:latest"),
        ]
    );
    assert_eq!(result_of(&sb).as_deref(), Some("upd-1 ok\n"));
    assert!(!sb.update_dir().join("request").exists());
}

#[test]
fn host_update_changes_no_tag_when_the_pull_fails() {
    let sb = Sandbox::new("host-pull");
    let out = host_script(&sb, "upd-1 abc123\n")
        .env("STUB_FAIL", "pull")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(sb.calls(), [format!("pull -q {IMAGE}:abc123")]);
    assert_eq!(
        result_of(&sb).as_deref(),
        Some(format!("upd-1 error pull of {IMAGE}:abc123 failed: stub pull failed\n").as_str())
    );
    assert!(!sb.update_dir().join("request").exists());
}

#[test]
fn host_update_reports_a_failed_tag() {
    let sb = Sandbox::new("host-tag");
    let out = host_script(&sb, "upd-1 abc123\n")
        .env("STUB_FAIL", "tag")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        result_of(&sb).as_deref(),
        Some("upd-1 error tagging failed: stub tag failed\n")
    );
}

#[test]
fn host_update_activates_nothing_once_the_factory_withdrew_its_request() {
    let sb = Sandbox::new("host-withdrawn");
    let request = sb.update_dir().join("request");
    let out = host_script(&sb, "upd-1 abc123\n")
        .env("STUB_DROP", &request)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(sb.calls(), [format!("pull -q {IMAGE}:abc123")]);
    assert_eq!(result_of(&sb), None);
}

#[test]
fn host_update_rejects_a_tampered_request_without_touching_the_engine() {
    for (request, answered) in [
        ("upd-1 a;b\n", true),
        ("upd-1 -x\n", true),
        ("bad;id abc\n", false),
        ("upd-1 abc extra\n", false),
        ("\n", false),
    ] {
        let sb = Sandbox::new("host-tampered");
        let out = host_script(&sb, request).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{request:?}");
        assert!(sb.calls().is_empty(), "{request:?}");
        assert_eq!(result_of(&sb).is_some(), answered, "{request:?}");
        assert!(!sb.update_dir().join("request").exists());
    }
}

#[test]
fn host_update_needs_a_release_image() {
    let sb = Sandbox::new("host-image");
    let out = host_script(&sb, "upd-1 abc123\n")
        .env("JIDOKA_RELEASE_IMAGE", "-x")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(sb.calls().is_empty(), "the engine ran");
}

/// A command the Factory can run: its runner splits the string on whitespace and runs no shell, so the
/// settings the script reads travel in a wrapper that executes the real script.
fn wrapper(sb: &Sandbox) -> String {
    let path = sb.root.join("update-command");
    make_executable(
        &path,
        &format!(
            "#!/bin/sh\nexec env JIDOKA_UPDATE_DIR='{}' JIDOKA_UPDATE_WAIT_SECS=5 '{}'\n",
            sb.update_dir().display(),
            deploy("update-factory.sh").display()
        ),
    );
    path.display().to_string()
}

#[tokio::test]
async fn the_factory_runner_runs_update_factory_and_reports_its_error() {
    let sb = Sandbox::new("factory-runner");
    let argv = [wrapper(&sb)];
    let dir = sb.update_dir();
    let run = run_command(&argv, "upd-9", Some("abc123"), Duration::from_secs(20));
    let (ok, request) = tokio::join!(run, answer(&dir, "upd-9 ok\n"));
    ok.unwrap();
    assert_eq!(request, "upd-9 abc123\n");
    fs::remove_file(dir.join("request")).unwrap();

    let run = run_command(&argv, "upd-10", None, Duration::from_secs(20));
    let (err, request) = tokio::join!(run, answer(&dir, "upd-10 error boom\n"));
    assert_eq!(request, "upd-10 latest\n");
    let err = err.unwrap_err();
    assert!(
        err.contains("exited with status") && err.ends_with("error: boom"),
        "{err}"
    );
}
