//! Outpost-owned bare Mirrors, per-Project SSH Forge keys, pinned `known_hosts`, and bounded bundle `push`/`sync`
//! ([ADR 0017](../../../docs/adr/0017-the-outpost-holds-the-forge-keys-and-pushes-for-its-agents.md)).

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

/// Default maximum bundle size accepted on `push` (64 MiB).
pub const DEFAULT_MAX_BUNDLE_BYTES: u64 = 64 * 1024 * 1024;

/// Why a Mirror operation failed.
#[derive(Debug, thiserror::Error)]
pub enum MirrorError {
    /// SSH host key did not match the Project's pinned `known_hosts`.
    #[error("forge host key mismatch: {0}")]
    HostKeyMismatch(String),
    /// The bundle streamed from the Agent's Worktree exceeded the configured byte cap.
    #[error("bundle exceeds maximum allowed size of {limit} bytes")]
    BundleTooLarge {
        /// Configured size bound, in bytes.
        limit: u64,
    },
    /// Upstream branch moved since last fetch/push; the Agent must run `sync`.
    #[error("push rejected by lease (run `sync` first): {0}")]
    LeaseRejected(String),
    /// Another git or I/O failure.
    #[error("git: {0}")]
    Git(String),
}

/// Build the exact `GIT_SSH_COMMAND` mandated by ADR 0017 for `key` and pinned `known_hosts`.
#[must_use]
pub fn ssh_command(key: &Path, known_hosts: &Path) -> String {
    let q = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    format!(
        "ssh -i {} -F /dev/null -o IdentitiesOnly=yes -o BatchMode=yes -o UserKnownHostsFile={} -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=yes",
        q(key),
        q(known_hosts),
    )
}

/// Classify a failed upstream `git` stderr message into `HostKeyMismatch`, `LeaseRejected`, or `Git`.
#[must_use]
pub fn classify_git_error(stderr: &str) -> MirrorError {
    let lower = stderr.to_lowercase();
    if lower.contains("host key verification failed")
        || lower.contains("remote host identification has changed")
    {
        return MirrorError::HostKeyMismatch(stderr.trim().to_owned());
    }
    if lower.contains("stale info")
        || lower.contains("fetch first")
        || lower.contains("non-fast-forward")
        || lower.contains("[rejected]")
    {
        return MirrorError::LeaseRejected(stderr.trim().to_owned());
    }
    MirrorError::Git(stderr.trim().to_owned())
}

fn run_ok(cmd: &mut Command) -> Result<String, MirrorError> {
    let out = cmd.output().map_err(|e| MirrorError::Git(e.to_string()))?;
    if !out.status.success() {
        return Err(MirrorError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn run_upstream_ok(cmd: &mut Command) -> Result<String, MirrorError> {
    let out = cmd.output().map_err(|e| MirrorError::Git(e.to_string()))?;
    if !out.status.success() {
        return Err(classify_git_error(&String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Ensure a `0600` Ed25519 SSH Forge keypair exists under `project_dir`, returning `(private_key, public_key_text)`.
///
/// # Errors
/// Returns [`MirrorError::Git`] if `ssh-keygen` or file I/O fails.
pub fn ensure_ssh_key(project_dir: &Path) -> Result<(PathBuf, String), MirrorError> {
    std::fs::create_dir_all(project_dir).map_err(|e| MirrorError::Git(e.to_string()))?;
    let key = project_dir.join("id_ed25519");
    let pub_key = project_dir.join("id_ed25519.pub");
    if !key.exists() {
        let _ = run_ok(
            Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(&key),
        )?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| MirrorError::Git(e.to_string()))?;
    }
    let text = std::fs::read_to_string(&pub_key)
        .map_err(|e| MirrorError::Git(format!("{}: {e}", pub_key.display())))?;
    Ok((key, text.trim().to_owned()))
}

fn sanitize_project(project: &str) -> String {
    project
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn protocol_for(url: &str) -> &'static str {
    if url.starts_with("file://") || Path::new(url).is_absolute() {
        "file"
    } else if url.starts_with("https://") {
        "https"
    } else if url.starts_with("http://") {
        "http"
    } else {
        "ssh"
    }
}

/// Upgrade an `http(s)://` Forge URL (on default port) to SSH when the Project's ADR 0017
/// keypair and pinned `known_hosts` are provisioned under `project_dir`.
fn effective_url(project_dir: &Path, url: &str) -> String {
    let Some((scheme_port, rest)) = url
        .strip_prefix("https://")
        .map(|r| (":443", r))
        .or_else(|| url.strip_prefix("http://").map(|r| (":80", r)))
    else {
        return url.to_owned();
    };
    if !project_dir.join("id_ed25519").is_file() || !project_dir.join("known_hosts").is_file() {
        return url.to_owned();
    }
    let Some((authority_raw, path)) = rest.split_once('/') else {
        return url.to_owned();
    };
    let authority = authority_raw
        .rsplit_once('@')
        .map_or(authority_raw, |(_, host)| host);
    let host = authority.strip_suffix(scheme_port).unwrap_or(authority);
    if host.is_empty() || path.is_empty() || host.contains(':') {
        return url.to_owned();
    }
    format!("git@{host}:{path}")
}

fn ssh_for(project_dir: &Path, url: &str) -> Option<String> {
    if protocol_for(url) != "ssh" {
        return None;
    }
    Some(ssh_command(
        &project_dir.join("id_ed25519"),
        &project_dir.join("known_hosts"),
    ))
}

/// Outpost-owned bare Mirrors and bundle transfer engine.
pub struct Mirrors {
    git: PathBuf,
    root: PathBuf,
    agent_user: Option<String>,
    max_bundle_bytes: u64,
    locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl Mirrors {
    /// Create a Mirror manager storing bare Mirrors and keys under `root`.
    #[must_use]
    pub fn new(git: impl Into<PathBuf>, root: impl Into<PathBuf>) -> Self {
        Self {
            git: git.into(),
            root: root.into(),
            agent_user: None,
            max_bundle_bytes: DEFAULT_MAX_BUNDLE_BYTES,
            locks: Mutex::new(BTreeMap::new()),
        }
    }

    /// Run Agent-side git commands via `sudo -n -u <user> -H`.
    #[must_use]
    pub fn with_agent_user(mut self, user: Option<String>) -> Self {
        self.agent_user = user;
        self
    }

    /// Set the maximum bundle size accepted from an Agent on `push`.
    #[must_use]
    pub const fn with_max_bundle_bytes(mut self, limit: u64) -> Self {
        self.max_bundle_bytes = limit;
        self
    }

    fn project_lock(&self, project: &str) -> Arc<Mutex<()>> {
        let mut guard = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(
            guard
                .entry(project.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    fn project_dir(&self, project: &str) -> PathBuf {
        self.root.join(sanitize_project(project))
    }

    fn hardened_git(&self, dir: Option<&Path>, protocol: &str, ssh: Option<&str>) -> Command {
        let mut cmd = Command::new(&self.git);
        cmd.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", protocol);
        if let Some(ssh_cmd) = ssh {
            cmd.env("GIT_SSH_COMMAND", ssh_cmd);
        }
        cmd.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "credential.helper=",
        ]);
        if let Some(repo) = dir {
            cmd.arg("-C").arg(repo);
        }
        cmd
    }

    fn agent_git(&self, worktree: &Path) -> Command {
        let mut cmd = match &self.agent_user {
            Some(user) => {
                let mut sudo = Command::new("sudo");
                sudo.args(["-n", "-u", user, "-H", "--"]).arg(&self.git);
                sudo
            }
            None => Command::new(&self.git),
        };
        cmd.arg("-C").arg(worktree);
        cmd
    }

    fn checkout_git(&self, worktree: &Path, git_dir: Option<&Path>) -> Command {
        let mut git = self.agent_git(worktree);
        if let Some(git_dir) = git_dir {
            git.env_remove("GIT_COMMON_DIR")
                .arg("--git-dir")
                .arg(git_dir);
        }
        git
    }

    fn ensure_mirror(&self, project: &str, url: &str) -> Result<PathBuf, MirrorError> {
        let pdir = self.project_dir(project);
        std::fs::create_dir_all(&pdir).map_err(|e| MirrorError::Git(e.to_string()))?;
        let mirror = pdir.join("mirror.git");
        let eff = effective_url(&pdir, url);
        let proto = protocol_for(&eff);
        let ssh = ssh_for(&pdir, &eff);
        if mirror.exists() {
            let _ = run_ok(
                self.hardened_git(Some(&mirror), "file", None)
                    .args(["remote", "set-url", "origin", &eff]),
            )?;
        } else {
            let _ = run_upstream_ok(
                self.hardened_git(None, proto, ssh.as_deref())
                    .args(["clone", "--bare", "--quiet", &eff])
                    .arg(&mirror),
            )?;
        }
        Ok(mirror)
    }

    /// Read a file (such as `.jidoka/teardown.toml`) exclusively from the Mirror's default branch (`HEAD`),
    /// never from an issue's Worktree. Returns `Ok(None)` when the path does not exist on `HEAD`.
    ///
    /// # Errors
    /// [`MirrorError`] when the mirror cannot be prepared or `git show` fails for a reason other than missing path.
    pub fn read_default_branch_file(
        &self,
        project: &str,
        url: &str,
        path: &str,
    ) -> Result<Option<String>, MirrorError> {
        let rel = path.trim_start_matches("./");
        if rel.is_empty()
            || rel.starts_with('/')
            || rel.contains('\0')
            || rel.split('/').any(|part| part == "..")
        {
            return Err(MirrorError::Git(format!("invalid mirror path: {path}")));
        }
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mirror = self.ensure_mirror(project, url)?;
        // Refresh the default branch on existing mirrors so merged .jidoka/ changes take effect.
        let pdir = self.project_dir(project);
        let eff = effective_url(&pdir, url);
        let proto = protocol_for(&eff);
        let ssh = ssh_for(&pdir, &eff);
        drop(
            self.hardened_git(Some(&mirror), proto, ssh.as_deref())
                .args([
                    "fetch",
                    "--quiet",
                    "--update-head-ok",
                    "origin",
                    "HEAD:HEAD",
                ])
                .output(),
        );
        let spec = format!("HEAD:{rel}");
        let output = self
            .hardened_git(Some(&mirror), "file", None)
            .args(["show", &spec])
            .output()
            .map_err(|e| MirrorError::Git(format!("git show {spec}: {e}")))?;
        if output.status.success() {
            return Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("does not exist")
            || stderr.contains("exists on disk, but not in")
            || stderr.contains("invalid object name")
        {
            return Ok(None);
        }
        Err(MirrorError::Git(format!(
            "git show {spec} failed: {}",
            stderr.trim()
        )))
    }

    /// Configured OS user for Agent-side commands, if any.
    #[must_use]
    pub fn agent_user(&self) -> Option<&str> {
        self.agent_user.as_deref()
    }

    /// Path to the `git` executable used by this Mirror manager.
    #[must_use]
    pub fn git_program(&self) -> &Path {
        &self.git
    }

    fn mirror_ref(&self, mirror: &Path, full_ref: &str) -> Option<String> {
        run_ok(self.hardened_git(Some(mirror), "file", None).args([
            "rev-parse",
            "--verify",
            full_ref,
        ]))
        .ok()
        .filter(|tip| !tip.is_empty())
    }

    fn mirror_tips(&self, mirror: &Path) -> Vec<String> {
        run_ok(self.hardened_git(Some(mirror), "file", None).args([
            "for-each-ref",
            "--format=%(objectname)",
            "refs/heads/",
        ]))
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
    }

    fn clone_has_commit(&self, worktree: &Path, git_dir: Option<&Path>, oid: &str) -> bool {
        self.checkout_git(worktree, git_dir)
            .args(["cat-file", "-e", &format!("{oid}^{{commit}}")])
            .output()
            .is_ok_and(|out| out.status.success())
    }

    fn stream_bundle(
        &self,
        worktree: &Path,
        git_dir: Option<&Path>,
        exclude_tips: &[String],
        dest: &Path,
    ) -> Result<(), MirrorError> {
        let mut cmd = self.checkout_git(worktree, git_dir);
        cmd.args(["bundle", "create", "-", "HEAD"]);
        for tip in exclude_tips {
            cmd.arg(format!("^{tip}"));
        }
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| MirrorError::Git(e.to_string()))?;
        let mut buf = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            stdout
                .take(self.max_bundle_bytes.saturating_add(1))
                .read_to_end(&mut buf)
                .map_err(|e| MirrorError::Git(e.to_string()))?;
        }
        if u64::try_from(buf.len()).unwrap_or(u64::MAX) > self.max_bundle_bytes {
            drop(child.kill());
            drop(child.wait());
            return Err(MirrorError::BundleTooLarge {
                limit: self.max_bundle_bytes,
            });
        }
        let out = child
            .wait_with_output()
            .map_err(|e| MirrorError::Git(e.to_string()))?;
        if !out.status.success() {
            return Err(MirrorError::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            ));
        }
        let mut file = std::fs::File::create(dest).map_err(|e| MirrorError::Git(e.to_string()))?;
        file.write_all(&buf)
            .map_err(|e| MirrorError::Git(e.to_string()))
    }

    fn export_bundle_to_clone(
        &self,
        mirror: &Path,
        worktree: &Path,
        git_dir: Option<&Path>,
        bundle: &Path,
    ) -> Result<(), MirrorError> {
        let bundled = run_ok(
            self.hardened_git(Some(mirror), "file", None)
                .args(["bundle", "create"])
                .arg(bundle)
                .arg("--branches"),
        );
        if let Err(err) = bundled {
            drop(std::fs::remove_file(bundle));
            return Err(err);
        }
        let imported = run_ok(
            self.checkout_git(worktree, git_dir)
                .args(["fetch", "--quiet"])
                .arg(bundle)
                .arg("+refs/heads/*:refs/forge/*"),
        );
        drop(std::fs::remove_file(bundle));
        let _ = imported?;
        Ok(())
    }

    /// Create a remote-less Agent Clone at `clone_dir` from the Mirror's bundle, checking out `branch` (or the default branch).
    ///
    /// # Errors
    /// Returns [`MirrorError`] if Mirror fetch, bundle export, or Clone import fails.
    pub fn bootstrap_clone(
        &self,
        project: &str,
        url: &str,
        clone_dir: &Path,
        branch: &str,
    ) -> Result<(), MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mirror = self.ensure_mirror(project, url)?;
        std::fs::create_dir_all(clone_dir).map_err(|e| MirrorError::Git(e.to_string()))?;
        let _ = run_ok(self.agent_git(clone_dir).args(["init", "--quiet"]))?;
        let bundle = clone_dir.join(".git").join("jidoka-bootstrap.bundle");
        self.export_bundle_to_clone(&mirror, clone_dir, None, &bundle)?;
        let target = format!("refs/forge/{branch}");
        let start = if self.clone_has_commit(clone_dir, None, &target) {
            target
        } else {
            let head_ref = run_ok(self.hardened_git(Some(&mirror), "file", None).args([
                "symbolic-ref",
                "--short",
                "HEAD",
            ]))
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "main".to_owned());
            format!("refs/forge/{head_ref}")
        };
        let _ = run_ok(
            self.agent_git(clone_dir)
                .args(["checkout", "--quiet", "-B", branch, &start]),
        )?;
        Ok(())
    }

    /// Bundle `HEAD` from `worktree`, verify and import into the bare Mirror with `transfer.fsckObjects=true`,
    /// and push ONLY `refs/heads/<branch>` upstream with `--force-with-lease`. Returns the pushed commit OID.
    ///
    /// # Errors
    /// Returns [`MirrorError::BundleTooLarge`], [`MirrorError::LeaseRejected`], [`MirrorError::HostKeyMismatch`], or [`MirrorError::Git`].
    pub fn push(
        &self,
        project: &str,
        url: &str,
        worktree: &Path,
        branch: &str,
    ) -> Result<String, MirrorError> {
        self.push_from(project, url, worktree, branch, None)
    }

    pub(crate) fn push_from(
        &self,
        project: &str,
        url: &str,
        worktree: &Path,
        branch: &str,
        git_dir: Option<&Path>,
    ) -> Result<String, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mirror = self.ensure_mirror(project, url)?;
        let full_ref = format!("refs/heads/{branch}");
        let expected = self.mirror_ref(&mirror, &full_ref);

        let head =
            run_ok(
                self.checkout_git(worktree, git_dir)
                    .args(["rev-parse", "--verify", "HEAD"]),
            )?;
        if expected.as_deref() == Some(head.as_str()) {
            return Ok(head);
        }

        let known: Vec<String> = self
            .mirror_tips(&mirror)
            .into_iter()
            .filter(|tip| self.clone_has_commit(worktree, git_dir, tip))
            .collect();
        if !known.contains(&head) {
            let tmp_bundle = self.project_dir(project).join("push.bundle");
            self.stream_bundle(worktree, git_dir, &known, &tmp_bundle)?;

            let imported = run_ok(
                self.hardened_git(Some(&mirror), "file", None)
                    .args([
                        "-c",
                        "transfer.fsckObjects=true",
                        "fetch",
                        "--quiet",
                        "--no-tags",
                        "--no-write-fetch-head",
                    ])
                    .arg(&tmp_bundle)
                    .arg("HEAD"),
            );
            drop(std::fs::remove_file(&tmp_bundle));
            let _ = imported?;
        }
        // HEAD in the Agent's checkout may move during bundling. Only publish the commit sampled above.
        let _ = run_ok(self.hardened_git(Some(&mirror), "file", None).args([
            "update-ref",
            &full_ref,
            &head,
        ]))?;

        let pdir = self.project_dir(project);
        let eff = effective_url(&pdir, url);
        let lease = match &expected {
            Some(tip) => format!("--force-with-lease={full_ref}:{tip}"),
            None => format!("--force-with-lease={full_ref}:"),
        };
        let pushed = run_upstream_ok(
            self.hardened_git(
                Some(&mirror),
                protocol_for(&eff),
                ssh_for(&pdir, &eff).as_deref(),
            )
            .args([
                "push",
                "--quiet",
                &lease,
                "origin",
                &format!("{head}:{full_ref}"),
            ]),
        );
        if let Err(err) = pushed {
            if let Some(tip) = &expected {
                drop(
                    self.hardened_git(Some(&mirror), "file", None)
                        .args(["update-ref", &full_ref, tip])
                        .output(),
                );
            } else {
                drop(
                    self.hardened_git(Some(&mirror), "file", None)
                        .args(["update-ref", "-d", &full_ref])
                        .output(),
                );
            }
            return Err(err);
        }
        Ok(head)
    }

    /// Fetch the Forge into the bare Mirror and import any commits missing from `worktree` under `refs/forge/*`.
    /// Returns the number of branches present in the Mirror that were synced (0 if already up to date).
    ///
    /// # Errors
    /// Returns [`MirrorError::HostKeyMismatch`] or [`MirrorError::Git`].
    pub fn sync(&self, project: &str, url: &str, worktree: &Path) -> Result<usize, MirrorError> {
        self.sync_from(project, url, worktree, None)
    }

    pub(crate) fn sync_from(
        &self,
        project: &str,
        url: &str,
        worktree: &Path,
        git_dir: Option<&Path>,
    ) -> Result<usize, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mirror = self.ensure_mirror(project, url)?;
        let pdir = self.project_dir(project);
        let eff = effective_url(&pdir, url);
        let _ = run_upstream_ok(
            self.hardened_git(
                Some(&mirror),
                protocol_for(&eff),
                ssh_for(&pdir, &eff).as_deref(),
            )
            .args([
                "fetch",
                "--prune",
                "--quiet",
                "origin",
                "+refs/heads/*:refs/heads/*",
            ]),
        )?;
        let tips = self.mirror_tips(&mirror);
        if tips.is_empty()
            || tips
                .iter()
                .all(|tip| self.clone_has_commit(worktree, git_dir, tip))
        {
            return Ok(0);
        }
        let bundle = worktree
            .parent()
            .unwrap_or(worktree)
            .join(format!(".jidoka-sync-{}.bundle", std::process::id()));
        self.export_bundle_to_clone(&mirror, worktree, git_dir, &bundle)?;
        Ok(tips.len())
    }
}

#[cfg(test)]
mod tests {
    use super::{effective_url, protocol_for};

    #[test]
    fn protocol_for_matches_url_scheme() {
        assert_eq!(protocol_for("file:///tmp/repo.git"), "file");
        assert_eq!(protocol_for("/tmp/repo.git"), "file");
        assert_eq!(protocol_for("https://github.com/org/repo.git"), "https");
        assert_eq!(protocol_for("http://git.local/org/repo.git"), "http");
        assert_eq!(protocol_for("git@github.com:org/repo.git"), "ssh");
    }

    #[test]
    fn effective_url_upgrades_https_to_ssh_when_key_and_known_hosts_exist() {
        let dir = std::env::temp_dir().join(format!("jidoka-mirror-url-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let https = "https://github.com/org/repo.git";
        assert_eq!(effective_url(&dir, https), https);
        std::fs::write(dir.join("id_ed25519"), "key").unwrap();
        assert_eq!(effective_url(&dir, https), https);
        std::fs::write(dir.join("known_hosts"), "kh").unwrap();
        assert_eq!(effective_url(&dir, https), "git@github.com:org/repo.git");
        assert_eq!(
            effective_url(&dir, "https://github.com:443/org/repo.git"),
            "git@github.com:org/repo.git"
        );
        assert_eq!(
            effective_url(&dir, "http://git.local:3000/org/repo.git"),
            "http://git.local:3000/org/repo.git"
        );
        assert_eq!(
            effective_url(&dir, "file:///tmp/repo.git"),
            "file:///tmp/repo.git"
        );
        assert_eq!(
            effective_url(&dir, "https://github.com"),
            "https://github.com"
        );
        assert_eq!(
            effective_url(&dir, "https://github.com/"),
            "https://github.com/"
        );
        let mirrors = super::Mirrors::new("git", &dir);
        let err = mirrors
            .read_default_branch_file("p", "file:///unused", "../escape")
            .unwrap_err();
        assert!(err.to_string().contains("invalid mirror path"), "{err}");
        let err = mirrors
            .read_default_branch_file("p", "file:///unused", "")
            .unwrap_err();
        assert!(err.to_string().contains("invalid mirror path"), "{err}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let fake_git = dir.join("fake-git");
            std::fs::write(
                &fake_git,
                "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = show ] && echo 'fatal: corrupt object' >&2 && exit 128; done\nexit 0\n",
            )
            .unwrap();
            std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::create_dir_all(dir.join("p/mirror.git")).unwrap();
            let err = super::Mirrors::new(&fake_git, &dir)
                .read_default_branch_file("p", "file:///unused", ".jidoka/teardown.toml")
                .unwrap_err();
            assert!(err.to_string().contains("corrupt object"), "{err}");
        }
        drop(std::fs::remove_dir_all(&dir));
    }
}
