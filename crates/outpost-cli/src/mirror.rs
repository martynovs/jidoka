//! Outpost-owned Mirrors and the bundle boundary to the Agents' Clones.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use jidoka_domain::command::WorkerId;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use sha2::{Digest as _, Sha256};

use crate::agent_files;
use crate::worktree::{AGENT_GIT_CONFIG, agent_command, agent_git, agent_git_env};

/// Default maximum bundle size accepted on `push` (64 MiB).
pub const DEFAULT_MAX_BUNDLE_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_REF: &str = "refs/jidoka/default";
const FORGE_HEADS: &str = "refs/forge/";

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
    /// The published branch differs from the Worker's lease.
    #[error("push rejected by lease (run `sync` first): {0}")]
    LeaseRejected(String),
    /// No authoritative push lease has been recorded for the Worker.
    #[error("no verified push lease for this Worker")]
    MissingWorkerLease,
    /// Another Git failure.
    #[error("git: {0}")]
    Git(String),
    /// An I/O error preparing or exchanging Git data.
    #[error("Mirror I/O: {0}")]
    Io(#[from] io::Error),
}

/// The verified tips of one Mirror refresh, imported into the Clone.
#[derive(Debug)]
pub struct PreparedHeads {
    pub(crate) branch: Option<String>,
    pub(crate) default: String,
}

/// Build the pinned SSH command for this Project's Forge key.
#[must_use]
pub fn ssh_command(key: &Path, known_hosts: &Path) -> String {
    let q = |path: &Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    format!(
        "ssh -i {} -F /dev/null -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o UserKnownHostsFile={} -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=yes",
        q(key),
        q(known_hosts),
    )
}

/// Classify a failed upstream Git command without losing the SSH or lease Failure.
#[must_use]
pub fn classify_git_error(stderr: &str) -> MirrorError {
    let lower = stderr.to_lowercase();
    if lower.contains("host key verification failed")
        || lower.contains("remote host identification has changed")
    {
        MirrorError::HostKeyMismatch(stderr.trim().to_owned())
    } else if lower.contains("stale info")
        || lower.contains("fetch first")
        || lower.contains("non-fast-forward")
        || lower.contains("[rejected]")
    {
        MirrorError::LeaseRejected(stderr.trim().to_owned())
    } else {
        MirrorError::Git(stderr.trim().to_owned())
    }
}

fn io_error(error: io::Error) -> MirrorError {
    MirrorError::Io(error)
}

fn private_command(program: &OsStr) -> Command {
    let mut command = agent_command(None, OsStr::new("/bin/sh"));
    command
        .args(["-c", "umask 077; exec \"$@\"", "jidoka-mirror"])
        .arg(program);
    command
}

fn output(cmd: &mut Command) -> Result<Output, MirrorError> {
    cmd.output().map_err(io_error)
}

fn checked(
    out: &Output,
    classify: impl FnOnce(&str) -> MirrorError,
) -> Result<String, MirrorError> {
    if out.status.success() {
        return std::str::from_utf8(&out.stdout)
            .map(|text| text.trim_end_matches('\n').to_owned())
            .map_err(|why| MirrorError::Git(why.to_string()));
    }
    let message = String::from_utf8_lossy(&out.stderr);
    Err(classify(if message.trim().is_empty() {
        "command failed without a diagnostic"
    } else {
        message.trim()
    }))
}

fn run_ok(cmd: &mut Command) -> Result<String, MirrorError> {
    checked(&output(cmd)?, |message| {
        MirrorError::Git(message.to_owned())
    })
}

fn uid(user: Option<&str>, cached: &OnceLock<u32>) -> Result<u32, MirrorError> {
    if let Some(uid) = cached.get() {
        return Ok(*uid);
    }
    let value = run_ok(agent_command(user, OsStr::new("/usr/bin/id")).arg("-u"))?;
    let uid = value
        .parse()
        .map_err(|why| MirrorError::Git(format!("cannot identify OS user: {why}")))?;
    Ok(*cached.get_or_init(|| uid))
}

fn metadata(path: &Path) -> Result<Option<Metadata>, MirrorError> {
    match path.symlink_metadata() {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(MirrorError::Git(format!("{}: {error}", path.display()))),
    }
}

fn unsafe_path(path: &Path) -> MirrorError {
    MirrorError::Git(format!(
        "unexpected file type, ownership or access at {}",
        path.display()
    ))
}

fn private_file(path: &Path, owner: u32) -> Result<bool, MirrorError> {
    let Some(data) = metadata(path)? else {
        return Ok(false);
    };
    if !data.is_file() || data.uid() != owner || data.nlink() != 1 || data.mode() & 0o022 != 0 {
        return Err(unsafe_path(path));
    }
    Ok(true)
}

fn private_dir(path: &Path, owner: u32) -> Result<bool, MirrorError> {
    let Some(data) = metadata(path)? else {
        return Ok(false);
    };
    if !data.is_dir() || data.uid() != owner || data.mode() & 0o077 != 0 {
        return Err(unsafe_path(path));
    }
    Ok(true)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), MirrorError> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .map_err(io_error)
}

fn storage_name(prefix: &str, data: &[u8]) -> String {
    let mut name = String::with_capacity(prefix.len() + 64);
    name.push_str(prefix);
    for byte in &Sha256::digest(data) {
        write!(name, "{byte:02x}").expect("writing to a String is infallible");
    }
    name
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

struct Staging(PathBuf);

impl Staging {
    fn path(parent: &Path) -> Result<PathBuf, MirrorError> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|why| MirrorError::Git(why.to_string()))?;
        Ok(parent.join(format!("stage-{:032x}", u128::from_ne_bytes(bytes))))
    }

    fn new(parent: &Path) -> Result<Self, MirrorError> {
        let path = Self::path(parent)?;
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(io_error)?;
        Ok(Self(path))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

pub(crate) fn publish_clone(staged: &Path, clone: &Path) -> io::Result<()> {
    renameat_with(CWD, staged, CWD, clone, RenameFlags::NOREPLACE).map_err(io::Error::from)
}

fn discard_clone_stage(user: Option<&str>, staging: &Path) {
    if user.is_some() {
        drop(run_ok(
            agent_command(user, OsStr::new("/bin/rm"))
                .args(["-rf", "--"])
                .arg(staging),
        ));
    } else {
        drop(fs::remove_dir_all(staging));
    }
}

fn publish_staged_clone(
    staged: &Path,
    destination: &Path,
    helper: Option<Command>,
) -> Result<(), MirrorError> {
    if let Some(mut helper) = helper {
        run_ok(helper.stderr(Stdio::piped()).arg(staged).arg(destination))?;
    } else {
        publish_clone(staged, destination)?;
    }
    Ok(())
}

struct Transport {
    protocol: &'static str,
    ssh: Option<String>,
}

pub(crate) fn is_local_route(route: &str) -> bool {
    Path::new(route).is_absolute() || route.starts_with("file:///")
}

fn require_ssh_route(route: &str) -> Result<(), MirrorError> {
    if route.starts_with("ssh://")
        && url::Url::parse(route).is_ok_and(|url| {
            url.scheme() == "ssh"
                && url.host().is_some()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path().len() > 1
        })
    {
        Ok(())
    } else {
        Err(MirrorError::Git(
            "the Mirror requires a confirmed ssh:// Forge route".to_owned(),
        ))
    }
}

impl Transport {
    fn new(project_dir: &Path, owner: u32, route: &str) -> Result<Self, MirrorError> {
        if is_local_route(route) {
            return Ok(Self {
                protocol: "file",
                ssh: None,
            });
        }
        require_ssh_route(route)?;
        let key = project_dir.join("id_ed25519");
        let hosts = project_dir.join("known_hosts");
        if !private_file(&key, owner)?
            || key.symlink_metadata().map_err(io_error)?.mode() & 0o077 != 0
            || !private_file(&hosts, owner)?
            || hosts.symlink_metadata().map_err(io_error)?.len() == 0
        {
            return Err(MirrorError::Git(
                "the Project has no usable Forge key and pinned known_hosts".to_owned(),
            ));
        }
        Ok(Self {
            protocol: "ssh",
            ssh: Some(ssh_command(&key, &hosts)),
        })
    }
}

struct WorkerLease {
    marker: PathBuf,
    identity: String,
    // Empty means that an authoritative refresh observed no issue branch.
    expected: Option<String>,
}

impl WorkerLease {
    fn expected(&self) -> Result<&str, MirrorError> {
        self.expected
            .as_deref()
            .ok_or(MirrorError::MissingWorkerLease)
    }

    fn record(&self, project_dir: &Path, tip: &str) -> Result<(), MirrorError> {
        Mirrors::record_proof(
            project_dir,
            &self.marker,
            &format!("{}{tip}", self.identity),
        )
    }
}

enum CloneTarget {
    New,
    Trusted(PathBuf, String),
    Legacy(PathBuf, String),
}

/// Outpost-owned bare Mirrors and bundle transfer engine.
pub struct Mirrors {
    git: PathBuf,
    root: PathBuf,
    agent_user: Option<String>,
    outpost_uid: OnceLock<u32>,
    agent_uid: OnceLock<u32>,
    max_bundle_bytes: u64,
    locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl Mirrors {
    /// Create a Mirror manager storing bare Mirrors and Forge keys under `root`.
    #[must_use]
    pub fn new(git: impl Into<PathBuf>, root: impl Into<PathBuf>) -> Self {
        Self {
            git: git.into(),
            root: root.into(),
            agent_user: None,
            outpost_uid: OnceLock::new(),
            agent_uid: OnceLock::new(),
            max_bundle_bytes: DEFAULT_MAX_BUNDLE_BYTES,
            locks: Mutex::new(BTreeMap::new()),
        }
    }

    /// Run Git in Clones and Worktrees under the Agents' user.
    #[must_use]
    pub fn with_agent_user(mut self, user: Option<String>) -> Self {
        self.agent_user = user;
        self.agent_uid = OnceLock::new();
        self
    }

    /// Set the maximum bundle size accepted from an Agent on `push`.
    #[must_use]
    pub const fn with_max_bundle_bytes(mut self, limit: u64) -> Self {
        self.max_bundle_bytes = limit;
        self
    }

    /// Configured OS user for Agent-side commands, if any.
    #[must_use]
    pub fn agent_user(&self) -> Option<&str> {
        self.agent_user.as_deref()
    }

    /// Path to the Git executable used by this Mirror manager.
    #[must_use]
    pub fn git_program(&self) -> &Path {
        &self.git
    }

    fn project_lock(&self, project: &str) -> Arc<Mutex<()>> {
        let mut guard = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(guard.entry(project.to_owned()).or_default())
    }

    fn ensure_root(&self, owner: u32) -> Result<(), MirrorError> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.root)
            .map_err(io_error)?;
        if !metadata(&self.root)?
            .is_some_and(|data| data.is_dir() && data.uid() == owner && data.mode() & 0o022 == 0)
        {
            return Err(unsafe_path(&self.root));
        }
        Ok(())
    }

    fn create_project_dir(&self, dir: &Path, project: &str) -> Result<(), MirrorError> {
        let staging = Staging::new(&self.root)?;
        let prepared = staging.0.join("project");
        DirBuilder::new().mode(0o700).create(&prepared)?;
        write_private(&prepared.join("project-id"), project.as_bytes())?;
        File::open(&prepared)?.sync_all()?;
        if let Some(parent) = self
            .root
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            File::open(parent)?.sync_all()?;
        }
        fs::rename(prepared, dir)?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    fn project_dir(&self, project: &str) -> Result<PathBuf, MirrorError> {
        if project.is_empty() {
            return Err(MirrorError::Git(
                "the Mirror requires a Project identity".to_owned(),
            ));
        }
        let owner = uid(None, &self.outpost_uid)?;
        self.ensure_root(owner)?;
        // Keep pre-upgrade, lossy Project directory names outside the new key namespace.
        let dir = self
            .root
            .join(storage_name(".project-", project.as_bytes()));
        if !private_dir(&dir, owner)? {
            self.create_project_dir(&dir, project)?;
        }
        let identity = dir.join("project-id");
        if !private_file(&identity, owner)? || fs::read(&identity)? != project.as_bytes() {
            return Err(MirrorError::Git(format!(
                "Project identity collision at {}",
                dir.display()
            )));
        }
        Ok(dir)
    }

    /// Ensure the Project has a Forge key and return only its public half, without changing its pins.
    ///
    /// # Errors
    /// Returns [`MirrorError`] for unsafe storage, inconsistent keys, or failed key generation.
    pub fn forge_public_key(&self, project: &str) -> Result<String, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        let owner = uid(None, &self.outpost_uid)?;
        let key = dir.join("id_ed25519");
        let public = dir.join("id_ed25519.pub");
        let has_public = private_file(&public, owner)?;
        if !private_file(&key, owner)? {
            if has_public {
                return Err(MirrorError::Git(
                    "Forge key's private half is missing".to_owned(),
                ));
            }
            run_ok(
                private_command(OsStr::new("ssh-keygen"))
                    .args(["-q", "-t", "ed25519", "-N", "", "-C", "jidoka", "-f"])
                    .arg(&key),
            )?;
        }
        if key.symlink_metadata().map_err(io_error)?.mode() & 0o077 != 0 {
            return Err(unsafe_path(&key));
        }
        let derived = run_ok(
            private_command(OsStr::new("ssh-keygen"))
                .args(["-y", "-P", "", "-f"])
                .arg(&key),
        )?;
        if !derived.starts_with("ssh-ed25519 ") {
            return Err(MirrorError::Git("Forge key is not Ed25519".to_owned()));
        }
        if private_file(&public, owner)? {
            let saved = fs::read_to_string(&public).map_err(io_error)?;
            if !saved
                .split_whitespace()
                .take(2)
                .eq(derived.split_whitespace().take(2))
            {
                return Err(MirrorError::Git(
                    "Forge key's public and private halves do not match".to_owned(),
                ));
            }
        } else {
            write_private(&public, format!("{derived}\n").as_bytes())?;
        }
        Ok(derived)
    }

    pub(crate) fn pin_forge_hosts(
        &self,
        project: &str,
        route: &jidoka_protocol::types::MirrorRoute,
    ) -> Result<(), MirrorError> {
        require_ssh_route(&route.ssh_url)?;
        let known_hosts = &route.known_hosts;
        if known_hosts.trim().is_empty() || known_hosts.contains('\0') {
            return Err(MirrorError::Git(
                "no valid pinned Forge host keys supplied".to_owned(),
            ));
        }
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        let hosts = dir.join("known_hosts");
        let _ = private_file(&hosts, uid(None, &self.outpost_uid)?)?;
        let staging = Staging::new(&dir)?;
        let pinned = staging.0.join("known_hosts");
        write_private(&pinned, known_hosts.as_bytes())?;
        fs::rename(pinned, hosts).map_err(io_error)
    }

    fn mirror_git(&self, mirror: &Path, transport: Option<&Transport>) -> Command {
        let mut cmd = private_command(self.git.as_os_str());
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env(
                "GIT_ALLOW_PROTOCOL",
                transport.map_or("file", |transport| transport.protocol),
            );
        if let Some(ssh) = transport.and_then(|transport| transport.ssh.as_ref()) {
            cmd.env("GIT_SSH_COMMAND", ssh);
        }
        cmd.args(AGENT_GIT_CONFIG)
            .args(["-c", "credential.helper=", "--git-dir"])
            .arg(mirror);
        cmd
    }

    fn checked_mirror(&self, project_dir: &Path) -> Result<Option<PathBuf>, MirrorError> {
        let mirror = project_dir.join("mirror.git");
        let owner = uid(None, &self.outpost_uid)?;
        if !private_dir(&mirror, owner)? {
            return Ok(None);
        }
        for file in ["HEAD", "config"] {
            let path = mirror.join(file);
            if !private_file(&path, owner)? {
                return Err(unsafe_path(&path));
            }
        }
        let _ = private_file(&mirror.join("packed-refs"), owner)?;
        for dir in ["objects", "objects/info", "objects/pack", "refs"] {
            let path = mirror.join(dir);
            if !metadata(&path)?.is_some_and(|data| {
                data.is_dir() && data.uid() == owner && data.mode() & 0o022 == 0
            }) {
                return Err(unsafe_path(&path));
            }
        }
        let alternates = mirror.join("objects/info/alternates");
        if metadata(&alternates)?.is_some() {
            return Err(unsafe_path(&alternates));
        }
        Ok(Some(mirror))
    }

    fn mirror(&self, project_dir: &Path) -> Result<PathBuf, MirrorError> {
        if let Some(mirror) = self.checked_mirror(project_dir)? {
            return Ok(mirror);
        }
        let mirror = project_dir.join("mirror.git");
        let staging = Staging::new(project_dir)?;
        let bare = staging.0.join("mirror.git");
        DirBuilder::new()
            .mode(0o700)
            .create(&bare)
            .map_err(io_error)?;
        run_ok(
            self.mirror_git(&bare, None)
                .args(["init", "--bare", "--quiet", "--template="]),
        )?;
        fs::rename(bare, &mirror).map_err(io_error)?;
        Ok(mirror)
    }

    fn refresh(
        &self,
        mirror: &Path,
        route: &str,
        transport: &Transport,
    ) -> Result<String, MirrorError> {
        // Requiring HEAD explicitly makes an unborn/missing Forge default a failed transaction.
        checked(
            &output(self.mirror_git(mirror, Some(transport)).args([
                "fetch",
                "--quiet",
                "--atomic",
                "--prune",
                "--no-tags",
                "--no-write-fetch-head",
                "--update-head-ok",
                "--refmap=",
                "--",
                route,
                "+refs/heads/*:refs/heads/*",
                "+HEAD:refs/jidoka/default",
            ]))?,
            classify_git_error,
        )?;
        commit(&mut self.mirror_git(mirror, None), DEFAULT_REF)
    }

    fn checkout_git(&self, worktree: &Path, git_dir: Option<&Path>) -> Command {
        let mut git = agent_git(self.agent_user(), self.git.as_os_str());
        git.arg("-C").arg(worktree);
        if let Some(git_dir) = git_dir {
            git.arg("--git-dir").arg(git_dir);
        }
        git
    }

    fn clone_stamp(&self, clone: &Path) -> Result<Option<(PathBuf, String)>, MirrorError> {
        let Some(base) = metadata(clone)? else {
            return Ok(None);
        };
        let git_dir = clone.join(".git");
        let owner = uid(self.agent_user(), &self.agent_uid)?;
        let git = metadata(&git_dir)?.ok_or_else(|| unsafe_path(&git_dir))?;
        let config = git_dir.join("config");
        if !base.is_dir()
            || base.uid() != owner
            || !git.is_dir()
            || git.uid() != owner
            || metadata(&git_dir.join("commondir"))?.is_some()
            || !private_file(&config, owner)?
        {
            return Err(unsafe_path(clone));
        }
        if metadata(&git_dir.join("objects/info/alternates"))?.is_some() {
            return Err(MirrorError::Git(format!(
                "Clone {} borrows Git objects from another repository; make it self-contained before adoption",
                clone.display()
            )));
        }
        let canonical = fs::canonicalize(clone).map_err(io_error)?;
        let stamp = format!("{}:{} {}:{}", base.dev(), base.ino(), git.dev(), git.ino());
        Ok(Some((Self::clone_marker(&canonical), stamp)))
    }

    fn clone_marker(canonical: &Path) -> PathBuf {
        PathBuf::from(storage_name(
            "clone-",
            canonical.as_os_str().as_encoded_bytes(),
        ))
    }

    /// Check that the Clone is an imported, remote-less Clone of this Project. An interrupted
    /// legacy conversion is not isolated just because it has already removed its last Git remote.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if Clone identity, ownership, or configuration cannot be read safely.
    pub fn isolated_clone(&self, project: &str, clone: &Path) -> Result<bool, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if self.clone_stamp(clone)?.is_none() {
            return Ok(false);
        }
        self.isolated(&self.project_dir(project)?, clone)
    }

    pub(crate) fn legacy_origin(&self, clone: &Path) -> Result<Option<String>, String> {
        (|| {
            if self.clone_stamp(clone)?.is_none() {
                return Ok(None);
            }
            let out = output(self.checkout_git(clone, None).args([
                "config",
                "--local",
                "--no-includes",
                "--get-all",
                "remote.origin.url",
            ]))?;
            if out.status.code() == Some(1) && out.stderr.is_empty() {
                return Ok(None);
            }
            let route = checked(&out, |message| MirrorError::Git(message.to_owned()))?;
            if route.is_empty() || route.contains('\n') {
                return Err(MirrorError::Git(
                    "legacy Clone has an ambiguous origin".to_owned(),
                ));
            }
            Ok(Some(route))
        })()
        .map_err(|why: MirrorError| why.to_string())
    }

    pub(crate) fn legacy_migration_started(
        &self,
        project: &str,
        clone: &Path,
    ) -> Result<bool, MirrorError> {
        self.clone_preparation_started(project, clone, "legacy")
    }

    pub(crate) fn new_clone_started(
        &self,
        project: &str,
        clone: &Path,
    ) -> Result<bool, MirrorError> {
        self.clone_preparation_started(project, clone, "new")
    }

    fn clone_preparation_started(
        &self,
        project: &str,
        clone: &Path,
        kind: &str,
    ) -> Result<bool, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((marker, stamp)) = self.clone_stamp(clone)? else {
            return Ok(false);
        };
        let dir = self.project_dir(project)?;
        Ok(self
            .proof(&dir, &marker)?
            .as_deref()
            .and_then(|proof| proof.split_once('\n'))
            == Some((kind, stamp.as_str())))
    }

    fn proof(&self, project_dir: &Path, marker: &Path) -> Result<Option<String>, MirrorError> {
        let marker = project_dir.join(marker);
        if private_file(&marker, uid(None, &self.outpost_uid)?)? {
            return fs::read_to_string(marker).map(Some).map_err(io_error);
        }
        Ok(None)
    }

    fn record_proof(project_dir: &Path, marker: &Path, text: &str) -> Result<(), MirrorError> {
        let staging = Staging::new(project_dir)?;
        let proof = staging.0.join("proof");
        write_private(&proof, text.as_bytes())?;
        fs::rename(proof, project_dir.join(marker)).map_err(io_error)?;
        File::open(project_dir)
            .and_then(|dir| dir.sync_all())
            .map_err(io_error)
    }

    fn worker_lease(
        &self,
        project_dir: &Path,
        worker: &WorkerId,
        worktree: &Path,
        branch: &str,
    ) -> Result<WorkerLease, MirrorError> {
        let marker = PathBuf::from(storage_name("lease-", worker.0.as_bytes()));
        let owner = uid(self.agent_user(), &self.agent_uid)?;
        let base = metadata(worktree)?
            .filter(|data| data.is_dir() && data.uid() == owner)
            .ok_or_else(|| unsafe_path(worktree))?;
        let git_path = worktree.join(".git");
        if !metadata(&git_path)?
            .is_some_and(|data| (data.is_file() || data.is_dir()) && data.uid() == owner)
        {
            return Err(unsafe_path(&git_path));
        }
        let canonical = fs::canonicalize(worktree).map_err(io_error)?;
        let path = storage_name("", canonical.as_os_str().as_encoded_bytes());
        let identity = format!("{path} {}:{}\n{branch}\n", base.dev(), base.ino());
        let expected = if let Some(record) = self.proof(project_dir, &marker)? {
            let tip = record
                .strip_prefix(&identity)
                .filter(|tip| tip.is_empty() || valid_oid(tip))
                .ok_or_else(|| {
                    MirrorError::Git(
                        "the Worktree or branch does not match the Worker's lease".to_owned(),
                    )
                })?;
            Some(tip.to_owned())
        } else {
            None
        };
        Ok(WorkerLease {
            marker,
            identity,
            expected,
        })
    }

    /// Keep the exact issue-branch observation from initial authoritative preparation.
    /// An existing lease for this Worker is checked but never refreshed here.
    ///
    /// # Errors
    /// Returns [`MirrorError`] for unsafe storage or a changed Worktree or branch.
    pub fn record_initial_lease(
        &self,
        project: &str,
        worker: &WorkerId,
        worktree: &Path,
        branch: &str,
        observed: Option<&str>,
    ) -> Result<(), MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        let lease = self.worker_lease(&dir, worker, worktree, branch)?;
        if lease.expected.is_none() {
            if observed.is_some_and(|tip| !valid_oid(tip)) {
                return Err(MirrorError::Git("invalid initial lease commit".to_owned()));
            }
            lease.record(&dir, observed.unwrap_or_default())?;
        }
        Ok(())
    }

    pub(crate) fn inherit_lease(
        &self,
        project: &str,
        worker: &WorkerId,
        previous: &WorkerId,
        worktree: &Path,
        branch: &str,
    ) -> Result<(), MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        let lease = self.worker_lease(&dir, worker, worktree, branch)?;
        if lease.expected.is_none() {
            let previous = self.worker_lease(&dir, previous, worktree, branch)?;
            lease.record(&dir, previous.expected()?)?;
        }
        Ok(())
    }

    /// Check the persisted lease without observing Forge or trusting the Clone's refs.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if the Worker has no lease for this Worktree and branch.
    pub fn require_lease(
        &self,
        project: &str,
        worker: &WorkerId,
        worktree: &Path,
        branch: &str,
    ) -> Result<(), MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.worker_lease(&self.project_dir(project)?, worker, worktree, branch)?
            .expected()
            .map(|_| ())
    }

    fn isolated(&self, project_dir: &Path, clone: &Path) -> Result<bool, MirrorError> {
        let Some((marker, stamp)) = self.clone_stamp(clone)? else {
            return Ok(false);
        };
        Ok(
            self.proof(project_dir, &marker)?.as_deref() == Some(stamp.as_str())
                && self.remote_less(clone)?,
        )
    }

    fn remote_less(&self, clone: &Path) -> Result<bool, MirrorError> {
        Ok(self.clone_config_is_local(clone)?
            && run_ok(self.checkout_git(clone, None).args(["remote"]))?.is_empty())
    }

    fn clone_config_is_local(&self, clone: &Path) -> Result<bool, MirrorError> {
        let out = output(self.checkout_git(clone, None).args([
            "config", "--local", "--no-includes", "--name-only", "--get-regexp",
            r"^(include\.|includeif\.|url\.|credential\.|http\.|core\.(worktree|sshcommand)$|extensions\.(worktreeconfig|partialclone)$)",
        ]))?;
        match out.status.code() {
            Some(0) => Ok(false),
            Some(1) if out.stderr.is_empty() => Ok(true),
            _ => Err(MirrorError::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            )),
        }
    }

    fn convert_legacy(&self, clone: &Path) -> Result<(), MirrorError> {
        if !self.clone_config_is_local(clone)? {
            return Err(MirrorError::Git(
                "cannot isolate a legacy Clone with external Git configuration".to_owned(),
            ));
        }
        let remotes = run_ok(self.checkout_git(clone, None).args(["remote"]))?;
        for remote in remotes.lines() {
            // `git remote remove` follows configured fetch mappings, which could target local branches.
            run_ok(self.checkout_git(clone, None).args([
                "config",
                "--local",
                "--remove-section",
                &format!("remote.{remote}"),
            ]))?;
        }
        let obsolete = run_ok(self.checkout_git(clone, None).args([
            "for-each-ref",
            "--format=%(refname)",
            "refs/remotes/",
            "refs/jidoka/published-default",
        ]))?;
        for reference in obsolete.lines() {
            run_ok(self.checkout_git(clone, None).args([
                "update-ref",
                "--no-deref",
                "-d",
                reference,
            ]))?;
        }
        Ok(())
    }

    fn import_objects(
        &self,
        staging: &Staging,
        mirror: &Path,
        tree: &Path,
        git_dir: Option<&Path>,
    ) -> Result<(), MirrorError> {
        let bundle = staging.0.join("forge.bundle");
        run_ok(
            self.mirror_git(mirror, None)
                .args(["bundle", "create"])
                .arg(&bundle)
                .args(["--branches", DEFAULT_REF]),
        )?;
        // Only bytes cross the user boundary. The import process creates and cleans up its own file.
        let mut cmd = agent_git_env(self.agent_user());
        cmd.args([
            "/bin/sh",
            "-c",
            r#"
bundle=$(umask 077; mktemp /tmp/jidoka-import.XXXXXXXXXX) || exit 1
trap 'rm -f -- "$bundle"' 0
cat > "$bundle" && "$@" bundle unbundle "$bundle" >/dev/null
"#,
            "jidoka-import",
        ])
        .arg(&self.git)
        .args(AGENT_GIT_CONFIG)
        .arg("-C")
        .arg(tree);
        if let Some(git_dir) = git_dir {
            cmd.arg("--git-dir").arg(git_dir);
        }
        run_ok(cmd.stdin(File::open(bundle).map_err(io_error)?))?;
        Ok(())
    }

    fn reconcile(
        &self,
        project_dir: &Path,
        mirror: &Path,
        tree: &Path,
        git_dir: Option<&Path>,
        default: &str,
    ) -> Result<usize, MirrorError> {
        let old = refs(&mut self.checkout_git(tree, git_dir), FORGE_HEADS)?;
        let new = refs(&mut self.mirror_git(mirror, None), "refs/heads/")?;
        let mut input = String::new();
        let mut objects = String::new();
        let mut changed = 0;
        for (branch, tip) in old.iter().filter(|(branch, _)| !new.contains_key(*branch)) {
            input.push_str("option no-deref\ndelete ");
            input.push_str(FORGE_HEADS);
            input.push_str(branch);
            input.push(' ');
            input.push_str(tip);
            input.push('\n');
            changed += 1;
        }
        for (branch, tip) in &new {
            let reference = format!("{FORGE_HEADS}{branch}");
            if record_update(
                &mut input,
                &reference,
                old.get(branch).map(String::as_str),
                tip,
            ) {
                objects.push_str(tip);
                objects.push('\n');
                changed += 1;
            }
        }
        let old_default = read_ref(&mut self.checkout_git(tree, git_dir), DEFAULT_REF)?;
        if record_update(&mut input, DEFAULT_REF, old_default.as_deref(), default) {
            objects.push_str(default);
            objects.push('\n');
        }
        if input.is_empty() {
            return Ok(0);
        }
        let staging = Staging::new(project_dir)?;
        if !objects.is_empty() {
            let requested = staging.0.join("objects");
            write_private(&requested, objects.as_bytes())?;
            let found = run_ok(
                self.checkout_git(tree, git_dir)
                    .arg("cat-file")
                    .arg("--batch-check=%(objecttype)")
                    .stdin(File::open(requested).map_err(io_error)?),
            )?;
            if !found.lines().all(|kind| kind == "commit") {
                self.import_objects(&staging, mirror, tree, git_dir)?;
            }
        }
        // No Agent-controlled symbolic ref can redirect these updates to a local branch.
        let updates = staging.0.join("refs");
        write_private(&updates, input.as_bytes())?;
        run_ok(
            self.checkout_git(tree, git_dir)
                .args(["update-ref", "--stdin"])
                .stdin(File::open(updates).map_err(io_error)?),
        )?;
        Ok(changed)
    }

    fn init_clone(
        &self,
        project_dir: &Path,
        clone: &Path,
    ) -> Result<(PathBuf, String), MirrorError> {
        let name = clone.file_name().ok_or_else(|| unsafe_path(clone))?;
        let parent = clone
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let user = self.agent_user();
        let parent = match fs::canonicalize(parent) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                run_ok(
                    agent_command(user, OsStr::new("/bin/mkdir"))
                        .args(["-p", "-m", "755", "--"])
                        .arg(std::path::absolute(parent)?),
                )?;
                fs::canonicalize(parent)?
            }
            result => result?,
        };
        let staging = Staging::path(&parent)?;
        run_ok(
            agent_command(user, OsStr::new("/bin/mkdir"))
                .args(["-m", "755", "--"])
                .arg(&staging),
        )?;
        let result =
            self.init_staged_clone(project_dir, &parent.join(name), &staging.join("clone"));
        discard_clone_stage(user, &staging);
        result
    }

    fn init_staged_clone(
        &self,
        project_dir: &Path,
        destination: &Path,
        staged: &Path,
    ) -> Result<(PathBuf, String), MirrorError> {
        let user = self.agent_user();
        run_ok(
            agent_git(user, self.git.as_os_str())
                .args(["init", "--quiet", "--template=", "--"])
                .arg(staged),
        )?;
        let (_, stamp) = self
            .clone_stamp(staged)?
            .ok_or_else(|| unsafe_path(staged))?;
        let marker = Self::clone_marker(destination);
        // A visible Clone must already have an inode-bound proof, even if import never starts.
        Self::record_proof(project_dir, &marker, &format!("new\n{stamp}"))?;
        let helper = user
            .map(|user| agent_files::helper_command(user, "agent-publish-clone"))
            .transpose()?;
        publish_staged_clone(staged, destination, helper)?;
        Ok((marker, stamp))
    }

    fn clone_target(
        &self,
        project_dir: &Path,
        clone: &Path,
        allow_legacy: bool,
    ) -> Result<CloneTarget, MirrorError> {
        let Some((marker, stamp)) = self.clone_stamp(clone)? else {
            return Ok(CloneTarget::New);
        };
        let proof = self.proof(project_dir, &marker)?;
        if (proof.as_ref() == Some(&stamp)
            || proof.as_deref().and_then(|text| text.strip_prefix("new\n")) == Some(stamp.as_str()))
            && self.remote_less(clone)?
        {
            return Ok(CloneTarget::Trusted(marker, stamp));
        }
        if !allow_legacy {
            return Err(MirrorError::Git(
                "cannot convert an unidentified or active legacy Clone".to_owned(),
            ));
        }
        Ok(CloneTarget::Legacy(marker, stamp))
    }

    fn import_clone(
        &self,
        project_dir: &Path,
        mirror: &Path,
        clone: &Path,
        target: CloneTarget,
        default: &str,
    ) -> Result<(), MirrorError> {
        let (marker, stamp) = match target {
            CloneTarget::New => self.init_clone(project_dir, clone)?,
            CloneTarget::Trusted(marker, stamp) => (marker, stamp),
            CloneTarget::Legacy(marker, stamp) => {
                Self::record_proof(project_dir, &marker, &format!("legacy\n{stamp}"))?;
                self.convert_legacy(clone)?;
                (marker, stamp)
            }
        };
        self.reconcile(project_dir, mirror, clone, None, default)?;
        if !self.remote_less(clone)?
            || !self
                .clone_stamp(clone)?
                .is_some_and(|(path, identity)| path == marker && identity == stamp)
        {
            return Err(MirrorError::Git(
                "Clone changed during Mirror import".to_owned(),
            ));
        }
        if self.proof(project_dir, &marker)?.as_deref() != Some(stamp.as_str()) {
            Self::record_proof(project_dir, &marker, &stamp)?;
        }
        Ok(())
    }

    /// Import one authoritative Forge snapshot into a remote-less Agents' Clone. The caller
    /// holds Clone exclusion and must identify an inactive legacy Clone before permitting conversion.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if the Forge cannot be verified or the Clone cannot be prepared safely.
    pub fn prepare_clone(
        &self,
        project: &str,
        route: &str,
        clone: &Path,
        branch: &str,
        allow_legacy: bool,
    ) -> Result<PreparedHeads, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let project_dir = self.project_dir(project)?;
        let target = self.clone_target(&project_dir, clone, allow_legacy)?;
        let transport = Transport::new(&project_dir, uid(None, &self.outpost_uid)?, route)?;
        let mirror = self.mirror(&project_dir)?;
        let full_ref = format!("refs/heads/{branch}");
        run_ok(
            self.mirror_git(&mirror, None)
                .args(["check-ref-format", &full_ref]),
        )?;
        let default = self.refresh(&mirror, route, &transport)?;
        let branch = read_ref(&mut self.mirror_git(&mirror, None), &full_ref)?;

        self.import_clone(&project_dir, &mirror, clone, target, &default)?;
        Ok(PreparedHeads { branch, default })
    }

    fn check_import_target(
        &self,
        project_dir: &Path,
        worktree: &Path,
        git_dir: Option<&Path>,
    ) -> Result<(), MirrorError> {
        let common = run_ok(self.checkout_git(worktree, git_dir).args([
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ]))?;
        let common = Path::new(&common);
        if common.file_name() == Some(OsStr::new(".git"))
            && let Some(clone) = common.parent()
            && self.isolated(project_dir, clone)?
        {
            return Ok(());
        }
        Err(MirrorError::Git(
            "the Worktree is not in this Project's verified isolated Clone".to_owned(),
        ))
    }

    /// Import the verified default commit into the Worktree's Clone for a retirement comparison.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if the Clone is not isolated, or the Forge refresh or import fails.
    pub fn refresh_default(
        &self,
        project: &str,
        route: &str,
        worktree: &Path,
        git_dir: &Path,
    ) -> Result<String, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        self.check_import_target(&dir, worktree, Some(git_dir))?;
        let transport = Transport::new(&dir, uid(None, &self.outpost_uid)?, route)?;
        let mirror = self.mirror(&dir)?;
        let default = self.refresh(&mirror, route, &transport)?;
        self.reconcile(&dir, &mirror, worktree, Some(git_dir), &default)?;
        Ok(default)
    }

    /// Read a file from the freshly verified Forge default, never from cached history after a failed refresh.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if refresh or reading the file fails.
    pub fn read_default_branch_file(
        &self,
        project: &str,
        route: &str,
        path: &str,
    ) -> Result<Option<String>, MirrorError> {
        let rel = mirror_path(path)?;
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        let transport = Transport::new(&dir, uid(None, &self.outpost_uid)?, route)?;
        let mirror = self.mirror(&dir)?;
        let tip = self.refresh(&mirror, route, &transport)?;
        self.read_file(&mirror, &tip, rel)
    }

    /// Read a file from the exact Mirror commit already verified for a retirement comparison.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if the supplied snapshot or file cannot be read.
    pub fn read_snapshot_file(
        &self,
        project: &str,
        tip: &str,
        path: &str,
    ) -> Result<Option<String>, MirrorError> {
        let rel = mirror_path(path)?;
        if !valid_oid(tip) {
            return Err(MirrorError::Git(
                "invalid Mirror snapshot commit".to_owned(),
            ));
        }
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mirror = self
            .checked_mirror(&self.project_dir(project)?)?
            .ok_or_else(|| MirrorError::Git("the Project has no Mirror snapshot".to_owned()))?;
        self.read_file(&mirror, tip, rel)
    }

    fn read_file(
        &self,
        mirror: &Path,
        tip: &str,
        path: &str,
    ) -> Result<Option<String>, MirrorError> {
        let out = output(self.mirror_git(mirror, None).args([
            "cat-file",
            "blob",
            &format!("{tip}:{path}"),
        ]))?;
        if out.status.success() {
            return Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()));
        }
        let found = run_ok(self.mirror_git(mirror, None).args([
            "--literal-pathspecs",
            "ls-tree",
            "--full-tree",
            tip,
            "--",
            path,
        ]))?;
        if found.is_empty() {
            return Ok(None);
        }
        checked(&out, |message| MirrorError::Git(message.to_owned())).map(Some)
    }

    fn stream_bundle(
        &self,
        checkout: &mut Command,
        exclude: &[String],
        dest: &Path,
    ) -> Result<(), MirrorError> {
        checkout.args(["bundle", "create", "-", "HEAD"]);
        for tip in exclude {
            checkout.arg(format!("^{tip}"));
        }
        let mut file = File::create(dest).map_err(io_error)?;
        let log = dest.with_extension("stderr");
        let mut child = checkout
            .stdout(Stdio::piped())
            .stderr(File::create(&log).map_err(io_error)?)
            .spawn()
            .map_err(io_error)?;
        let copied = child.stdout.take().map_or(Ok(0), |stdout| {
            io::copy(
                &mut stdout.take(self.max_bundle_bytes.saturating_add(1)),
                &mut file,
            )
        });
        if !matches!(&copied, Ok(bytes) if *bytes <= self.max_bundle_bytes) {
            drop(child.kill());
            drop(child.wait());
            return Err(copied.err().map_or(
                MirrorError::BundleTooLarge {
                    limit: self.max_bundle_bytes,
                },
                io_error,
            ));
        }
        if !child.wait().map_err(io_error)?.success() {
            return Err(MirrorError::Git(
                fs::read_to_string(log).map_err(io_error)?.trim().to_owned(),
            ));
        }
        Ok(())
    }

    fn import_head(
        &self,
        dir: &Path,
        mirror: &Path,
        worktree: &Path,
        git_dir: Option<&Path>,
    ) -> Result<(), MirrorError> {
        let staging = Staging::new(dir)?;
        let bundle = staging.0.join("agent.bundle");
        let mut known = Vec::new();
        for tip in refs(&mut self.mirror_git(mirror, None), "refs/heads/")?.into_values() {
            if has_commit(&mut self.checkout_git(worktree, git_dir), &tip) {
                known.push(tip);
            }
        }
        self.stream_bundle(&mut self.checkout_git(worktree, git_dir), &known, &bundle)?;
        run_ok(
            self.mirror_git(mirror, None)
                .args([
                    "-c",
                    "transfer.fsckObjects=true",
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-write-fetch-head",
                ])
                .arg(bundle)
                .arg("HEAD"),
        )?;
        Ok(())
    }

    fn ensure_mirror_commit(
        &self,
        dir: &Path,
        mirror: &Path,
        worktree: &Path,
        git_dir: Option<&Path>,
        head: &str,
    ) -> Result<(), MirrorError> {
        if !has_commit(&mut self.mirror_git(mirror, None), head) {
            self.import_head(dir, mirror, worktree, git_dir)?;
            if !has_commit(&mut self.mirror_git(mirror, None), head) {
                return Err(MirrorError::Git(
                    "the bundle did not contain the sampled Worktree commit".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// Push only `branch` under the lease last observed by `worker`.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if the lease fails, the bundle cannot be imported, or Forge access fails.
    pub fn push(
        &self,
        project: &str,
        route: &str,
        worker: &WorkerId,
        worktree: &Path,
        branch: &str,
    ) -> Result<String, MirrorError> {
        self.push_from(project, route, worker, worktree, branch, None)
    }

    pub(crate) fn push_from(
        &self,
        project: &str,
        route: &str,
        worker: &WorkerId,
        worktree: &Path,
        branch: &str,
        git_dir: Option<&Path>,
    ) -> Result<String, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        let transport = Transport::new(&dir, uid(None, &self.outpost_uid)?, route)?;
        let lease = self.worker_lease(&dir, worker, worktree, branch)?;
        let expected = lease.expected()?;
        let mirror = self.mirror(&dir)?;
        self.check_import_target(&dir, worktree, git_dir)?;
        let published = format!("refs/heads/{branch}");
        run_ok(
            self.mirror_git(&mirror, None)
                .args(["check-ref-format", &published]),
        )?;
        let head = commit(&mut self.checkout_git(worktree, git_dir), "HEAD")?;
        if expected == head.as_str() {
            verify_published_head(
                &mut self.mirror_git(&mirror, Some(&transport)),
                route,
                &published,
                &head,
            )?;
            return Ok(head);
        }
        self.ensure_mirror_commit(&dir, &mirror, worktree, git_dir, &head)?;
        push_with_lease(
            &mut self.mirror_git(&mirror, Some(&transport)),
            route,
            &published,
            &head,
            expected,
        )?;
        run_ok(
            self.mirror_git(&mirror, None)
                .args(["update-ref", &published, &head]),
        )?;
        lease.record(&dir, &head)?;
        Ok(head)
    }

    /// Refresh the Worker's lease and the Forge refs in its Clone without resetting the Worktree.
    ///
    /// # Errors
    /// Returns [`MirrorError`] if the binding, Forge refresh or bundle import fails.
    pub fn sync(
        &self,
        project: &str,
        route: &str,
        worker: &WorkerId,
        worktree: &Path,
        branch: &str,
    ) -> Result<usize, MirrorError> {
        self.sync_from(project, route, worker, worktree, branch, None)
    }

    pub(crate) fn sync_from(
        &self,
        project: &str,
        route: &str,
        worker: &WorkerId,
        worktree: &Path,
        branch: &str,
        git_dir: Option<&Path>,
    ) -> Result<usize, MirrorError> {
        let lock = self.project_lock(project);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = self.project_dir(project)?;
        let lease = self.worker_lease(&dir, worker, worktree, branch)?;
        let previous = lease.expected()?;
        let transport = Transport::new(&dir, uid(None, &self.outpost_uid)?, route)?;
        let mirror = self.mirror(&dir)?;
        self.check_import_target(&dir, worktree, git_dir)?;
        let default = self.refresh(&mirror, route, &transport)?;
        let tip = read_ref(
            &mut self.mirror_git(&mirror, None),
            &format!("refs/heads/{branch}"),
        )?;
        let tip = tip.as_deref().unwrap_or_default();
        let changed = self.reconcile(&dir, &mirror, worktree, git_dir, &default)?;
        if tip != previous {
            lease.record(&dir, tip)?;
        }
        Ok(changed)
    }
}

fn mirror_path(path: &str) -> Result<&str, MirrorError> {
    let rel = path.trim_start_matches("./");
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\0')
        || rel.split('/').any(|part| part == "..")
    {
        return Err(MirrorError::Git(format!("invalid mirror path: {path}")));
    }
    Ok(rel)
}

fn commit(cmd: &mut Command, reference: &str) -> Result<String, MirrorError> {
    let oid = run_ok(cmd.args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{reference}^{{commit}}"),
    ]))?;
    if !valid_oid(&oid) {
        return Err(MirrorError::Git(format!(
            "{reference} did not resolve to a commit"
        )));
    }
    Ok(oid)
}

fn has_commit(cmd: &mut Command, oid: &str) -> bool {
    output(cmd.args(["cat-file", "-t", oid]))
        .is_ok_and(|out| out.status.success() && out.stdout == b"commit\n")
}

fn verify_published_head(
    cmd: &mut Command,
    route: &str,
    published: &str,
    head: &str,
) -> Result<(), MirrorError> {
    let out = output(cmd.args(["ls-remote", "--refs", "--", route, published]))?;
    let listed = checked(&out, classify_git_error)?;
    if !listed
        .lines()
        .any(|line| line.split_once('\t') == Some((head, published)))
    {
        return Err(MirrorError::LeaseRejected(format!(
            "{published} no longer points at {head}"
        )));
    }
    Ok(())
}

fn push_with_lease(
    cmd: &mut Command,
    route: &str,
    published: &str,
    head: &str,
    expected: &str,
) -> Result<(), MirrorError> {
    let force_with_lease = format!("--force-with-lease={published}:{expected}");
    let out = output(cmd.args([
        "push",
        "--porcelain",
        &force_with_lease,
        "--",
        route,
        &format!("{head}:{published}"),
    ]))?;
    let pushed = checked(&out, |stderr| {
        let stdout = String::from_utf8_lossy(&out.stdout);
        classify_git_error(&format!("{stderr}\n{stdout}"))
    })?;
    // Git treats an already-matching destination as a no-op even if its lease is stale.
    if pushed.lines().any(|line| line.starts_with("=\t")) {
        return Err(MirrorError::LeaseRejected(format!(
            "{published} has changed since this Worker observed it"
        )));
    }
    Ok(())
}

fn read_ref(cmd: &mut Command, reference: &str) -> Result<Option<String>, MirrorError> {
    let name = ref_name(reference).unwrap_or(reference);
    Ok(refs(cmd, reference)?.remove(name))
}

fn ref_name(reference: &str) -> Option<&str> {
    let (_, reference) = reference.split_once('/')?;
    reference.split_once('/').map(|(_, name)| name)
}

fn record_update(input: &mut String, reference: &str, old: Option<&str>, tip: &str) -> bool {
    match old {
        Some(old) if old == tip => return false,
        Some(old) => {
            write!(input, "option no-deref\nupdate {reference} {tip} {old}\n")
                .expect("writing to a String is infallible");
        }
        None => {
            write!(input, "option no-deref\ncreate {reference} {tip}\n")
                .expect("writing to a String is infallible");
        }
    }
    true
}

fn refs(cmd: &mut Command, prefix: &str) -> Result<BTreeMap<String, String>, MirrorError> {
    let found = run_ok(cmd.args([
        "for-each-ref",
        "--format=%(refname) %(objectname) %(objecttype)%09%(symref)",
        prefix,
    ]))?;
    found
        .lines()
        .map(|line| {
            if let Some((fields, "")) = line.split_once('\t') {
                let mut fields = fields.split(' ');
                if let (Some(name), Some(tip), Some("commit")) =
                    (fields.next(), fields.next(), fields.next())
                    && valid_oid(tip)
                    && let Some(name) = ref_name(name)
                {
                    return Ok((name.to_owned(), tip.to_owned()));
                }
            }
            Err(MirrorError::Git(format!("invalid commit ref: {line}")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{MirrorError, Mirrors, Staging, discard_clone_stage, publish_staged_clone};
    use jidoka_protocol::types::MirrorRoute;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn failed_agent_publication_and_cleanup_never_fall_back_to_the_outpost_user() {
        let scratch = Staging::new(&std::env::temp_dir()).expect("scratch directory");
        let staged = scratch.0.join("staged");
        let destination = scratch.0.join("destination");
        fs::create_dir(&staged).expect("staged Clone");
        fs::write(staged.join("file"), b"keep").expect("staged content");
        let mut helper = Command::new("/bin/sh");
        helper.args([
            "-c",
            r#"echo "cannot publish $1 to $2" >&2; exit 1"#,
            "publish",
        ]);
        assert!(matches!(
            publish_staged_clone(&staged, &destination, Some(helper)),
            Err(MirrorError::Git(message))
                if message == format!("cannot publish {} to {}", staged.display(), destination.display())
        ));
        assert!(!destination.exists());
        discard_clone_stage(Some("invalid-agent\0"), &staged);
        assert_eq!(
            fs::read(staged.join("file")).expect("staged content"),
            b"keep"
        );
        discard_clone_stage(None, &staged);
        assert!(!staged.exists());
    }

    #[test]
    fn origin_discovery_distinguishes_absent_ambiguous_and_unreadable_clones() {
        let scratch = Staging::new(&std::env::temp_dir()).expect("scratch directory");
        let mirrors = Mirrors::new("git", scratch.0.join("mirrors"));
        let project = mirrors.project_dir("p").expect("Project directory");
        let clone = scratch.0.join("host/repos/clone");
        assert_eq!(mirrors.legacy_origin(&clone).expect("no Clone"), None);
        assert!(!mirrors.isolated(&project, &clone).expect("no Clone"));
        mirrors
            .init_clone(&project, &clone)
            .expect("initialize Clone");
        assert_eq!(mirrors.legacy_origin(&clone).expect("no origin"), None);

        let config = clone.join(".git/config");
        let ambiguous = "[remote \"origin\"]\nurl = first\nurl = second\n";
        fs::write(&config, ambiguous).expect("two origin URLs");
        assert_eq!(
            mirrors.legacy_origin(&clone).expect_err("ambiguous origin"),
            "git: legacy Clone has an ambiguous origin"
        );
        let invalid = config.join("child");
        let error = mirrors
            .legacy_origin(&invalid)
            .expect_err("not a directory");
        assert!(error.contains(&invalid.display().to_string()));
        fs::write(&config, "[invalid").expect("malformed Git configuration");
        assert!(matches!(
            mirrors.convert_legacy(&clone),
            Err(MirrorError::Git(message)) if message.contains("bad config line")
        ));
    }

    #[test]
    fn legacy_conversion_rejects_external_configuration_before_removing_remotes() {
        let scratch = Staging::new(&std::env::temp_dir()).expect("scratch directory");
        let mirrors = Mirrors::new("git", scratch.0.join("mirrors"));
        let project = mirrors.project_dir("p").expect("Project directory");
        let clone = scratch.0.join("clone");
        mirrors
            .init_clone(&project, &clone)
            .expect("initialize Clone");
        let config = clone.join(".git/config");
        let external = "[remote \"origin\"]\nurl = forge\n[include]\npath = external.conf\n";
        fs::write(&config, external).expect("external configuration");
        assert!(matches!(
            mirrors.convert_legacy(&clone),
            Err(MirrorError::Git(message)) if message.contains("external Git configuration")
        ));
        assert_eq!(
            fs::read_to_string(config).expect("unmodified configuration"),
            external
        );
    }

    #[test]
    fn invalid_pins_do_not_replace_the_confirmed_forge_hosts() {
        let scratch = Staging::new(&std::env::temp_dir()).expect("scratch directory");
        let mirrors = Mirrors::new("git", &scratch.0);
        let mut route = MirrorRoute {
            ssh_url: "ssh://git@forge.example/p.git".to_owned(),
            known_hosts: "forge.example ssh-ed25519 fixture\n".to_owned(),
        };
        mirrors.pin_forge_hosts("p", &route).expect("pin hosts");
        let hosts = mirrors
            .project_dir("p")
            .expect("Project directory")
            .join("known_hosts");
        let initial = fs::read(&hosts).expect("saved pins");
        for invalid in [" \n", "forge.example\0invalid"] {
            invalid.clone_into(&mut route.known_hosts);
            assert!(matches!(
                mirrors.pin_forge_hosts("p", &route),
                Err(MirrorError::Git(message)) if message.contains("no valid pinned Forge host keys")
            ));
            assert_eq!(fs::read(&hosts).expect("original pins"), initial);
        }
    }

    #[test]
    fn snapshots_require_a_full_commit_and_safe_self_contained_mirror_storage() {
        let scratch = Staging::new(&std::env::temp_dir()).expect("scratch directory");
        let mirrors = Mirrors::new("git", &scratch.0);
        let read = |tip| mirrors.read_snapshot_file("p", tip, "README.md");
        assert!(
            matches!(read("HEAD"), Err(MirrorError::Git(message)) if message == "invalid Mirror snapshot commit")
        );
        let tip = "1".repeat(40);
        assert!(
            matches!(read(&tip), Err(MirrorError::Git(message)) if message == "the Project has no Mirror snapshot")
        );
        let project = mirrors.project_dir("p").expect("Project directory");
        let mirror = mirrors.mirror(&project).expect("create Mirror");
        let unsafe_storage = |path: &Path| {
            assert!(matches!(
                read(&tip),
                Err(MirrorError::Git(message))
                    if message == format!("unexpected file type, ownership or access at {}", path.display())
            ));
        };
        let alternates = mirror.join("objects/info/alternates");
        fs::write(&alternates, "/outside").expect("object alternates");
        unsafe_storage(&alternates);
        fs::remove_file(alternates).expect("remove alternates");
        fs::remove_dir_all(mirror.join("refs")).expect("remove refs");
        unsafe_storage(&mirror.join("refs"));
        fs::remove_file(mirror.join("HEAD")).expect("remove HEAD");
        unsafe_storage(&mirror.join("HEAD"));
        fs::set_permissions(&mirror, fs::Permissions::from_mode(0o755)).expect("expose Mirror");
        unsafe_storage(&mirror);
    }

    #[test]
    fn forge_keys_require_a_project_and_a_real_storage_root() {
        let scratch = Staging::new(&std::env::temp_dir()).expect("scratch directory");
        let root = scratch.0.join("mirrors");
        let mirrors = Mirrors::new("git", &root);
        assert!(matches!(
            mirrors.forge_public_key(""),
            Err(MirrorError::Git(message)) if message == "the Mirror requires a Project identity"
        ));
        assert!(!root.exists());

        let outside = scratch.0.join("outside");
        fs::create_dir(&outside).expect("outside directory");
        symlink(&outside, &root).expect("redirected storage");
        assert!(matches!(
            mirrors.forge_public_key("p"),
            Err(MirrorError::Git(message))
                if message == format!("unexpected file type, ownership or access at {}", root.display())
        ));
        assert!(
            fs::read_dir(outside)
                .expect("outside contents")
                .next()
                .is_none()
        );
    }

    #[test]
    fn forge_key_generation_rejects_mismatched_or_missing_project_identities() {
        let scratch = Staging::new(&std::env::temp_dir()).expect("scratch directory");
        let mirrors = Mirrors::new("git", &scratch.0);
        let dir = mirrors.project_dir("p").expect("Project directory");
        let identity = dir.join("project-id");
        fs::write(&identity, "other").expect("replace identity");
        let collision = || {
            assert!(matches!(
                mirrors.forge_public_key("p"),
                Err(MirrorError::Git(message))
                    if message == format!("Project identity collision at {}", dir.display())
            ));
            assert!(!dir.join("id_ed25519").exists());
        };
        collision();
        assert_eq!(fs::read(&identity).expect("saved identity"), b"other");
        fs::remove_file(&identity).expect("remove identity");
        collision();
        assert!(!identity.exists());
    }
}
