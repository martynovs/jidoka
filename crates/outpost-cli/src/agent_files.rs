use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use wait_timeout::ChildExt as _;

struct AgentHelper {
    path: OnceLock<PathBuf>,
}

static HELPER: AgentHelper = AgentHelper::new();
const HELPER_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn command(user: Option<&str>, program: impl AsRef<OsStr>) -> Command {
    let Some(user) = user else {
        return Command::new(program);
    };
    let mut command = Command::new("/usr/bin/sudo");
    command
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .args(["-n", "-H", "-u", user, "--"])
        .arg(program);
    command
}

pub(crate) fn shell(user: Option<&str>, script: &str) -> Command {
    let mut command = command(user, "/bin/sh");
    command.args(["-c", script, "jidoka-agent-files"]);
    command
}

pub(crate) fn shell_with_path(user: Option<&str>, script: &str) -> io::Result<Command> {
    let mut command = shell(user, &format!("PATH=$1; export PATH; shift\n{script}"));
    command.arg(path(user)?);
    Ok(command)
}

pub(crate) fn helper() -> io::Result<PathBuf> {
    HELPER
        .path
        .get()
        .map_or_else(std::env::current_exe, |path| Ok(path.clone()))
}

/// Set the absolute path to the Outpost executable for an embedded driver.
///
/// # Errors
/// A process must use one executable for all Agent helpers.
pub fn set_helper(path: PathBuf) -> io::Result<()> {
    HELPER.set(path)
}

pub(crate) fn helper_command(user: &str, operation: &str) -> io::Result<Command> {
    HELPER.command(user, operation)
}

impl AgentHelper {
    const fn new() -> Self {
        Self {
            path: OnceLock::new(),
        }
    }

    fn set(&self, path: PathBuf) -> io::Result<()> {
        match self.path.set(path) {
            Ok(()) => Ok(()),
            Err(path) if self.path.get() == Some(&path) => Ok(()),
            Err(_) => Err(io::Error::other("Outpost helper path already set")),
        }
    }

    fn command(&self, user: &str, operation: &str) -> io::Result<Command> {
        let helper = self
            .path
            .get()
            .ok_or_else(|| io::Error::other("Outpost helper path not set"))?;
        let mut command = command(Some(user), helper);
        command
            .arg(operation)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        Ok(command)
    }

    fn read_command(
        &self,
        user: &str,
        path: &Path,
        offset: u64,
        limit: u64,
    ) -> io::Result<Command> {
        let mut command = self.command(user, "agent-read")?;
        command
            .arg(std::path::absolute(path)?)
            .arg(offset.to_string())
            .arg(limit.to_string());
        Ok(command)
    }
}

struct HelperOutput {
    socket: UnixStream,
    deadline: Instant,
}

impl Read for HelperOutput {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|time| !time.is_zero())
            .ok_or(ErrorKind::TimedOut)?;
        self.socket.set_read_timeout(Some(remaining))?;
        self.socket.read(bytes).map_err(|error| {
            if error.kind() == ErrorKind::WouldBlock {
                ErrorKind::TimedOut.into()
            } else {
                error
            }
        })
    }
}

pub(crate) fn helper_output<T>(
    command: Command,
    receive: impl FnOnce(&mut dyn Read) -> io::Result<T>,
) -> io::Result<T> {
    helper_output_with_timeout(command, HELPER_TIMEOUT, receive)
}

pub(crate) fn helper_output_with_timeout<T>(
    mut command: Command,
    timeout: Duration,
    receive: impl FnOnce(&mut dyn Read) -> io::Result<T>,
) -> io::Result<T> {
    let (socket, writer) = UnixStream::pair()?;
    let deadline = Instant::now() + timeout;
    let mut child = command
        .process_group(0)
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .spawn()?;
    drop(command);
    let received = receive(&mut HelperOutput { socket, deadline });
    // A descendant can hold stdout open after the group leader exits successfully.
    // Kill the group before reaping the leader on an output timeout.
    let waited = if received
        .as_ref()
        .is_err_and(|error| error.kind() == ErrorKind::TimedOut)
    {
        Ok(None)
    } else {
        child.try_wait().and_then(|status| {
            if status.is_some() {
                Ok(status)
            } else {
                child.wait_timeout(deadline.saturating_duration_since(Instant::now()))
            }
        })
    };
    if let Ok(Some(status)) = waited {
        checked(status, "running Agent helper")?;
        return received;
    }
    // A stalled filesystem must not hold the Outpost while the child is reaped.
    let _killed = rustix::process::kill_process_group(
        rustix::process::Pid::from_child(&child),
        rustix::process::Signal::KILL,
    );
    drop(child.kill());
    drop(std::thread::Builder::new().spawn(move || drop(child.wait())));
    waited.and(Err(ErrorKind::TimedOut.into()))
}

pub(crate) fn checked(status: ExitStatus, operation: &str) -> io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{operation} failed: {status}")))
    }
}

pub(crate) fn write(
    user: Option<&str>,
    path: &Path,
    contents: &[u8],
    executable: bool,
) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    const MOVE_FLAGS: &str = "-fh";
    #[cfg(not(target_os = "macos"))]
    const MOVE_FLAGS: &str = "-fT";

    let path = std::path::absolute(path)?;
    let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
    // Both the temporary file and rename are under the Agents' user, even if an
    // Agent changes a directory in this path while Outpost is preparing the Run.
    let mut child = shell(
        user,
        r#"
        set -eu
        cd "$1"
        umask 077
        if [ -d "$4" ] && [ ! -L "$4" ]; then exit 5; fi
        tmp=$(/usr/bin/mktemp .jidoka.XXXXXXXXXX)
        trap '/bin/rm -f "$tmp"' EXIT
        /bin/cat > "$tmp"
        /bin/chmod "$2" "$tmp"
        /bin/mv "$3" "$tmp" "$4"
        "#,
    )
    .arg(parent)
    .arg(if executable { "0700" } else { "0600" })
    .arg(MOVE_FLAGS)
    .arg(Path::new(".").join(path.file_name().ok_or(ErrorKind::InvalidInput)?))
    .stdin(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()?;
    let send = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing Agent stdin"))?
        .write_all(contents);
    checked(child.wait()?, "writing Agent file")?;
    send
}

struct RewriteTemp<'a> {
    directory: &'a File,
    name: String,
}

impl Drop for RewriteTemp<'_> {
    fn drop(&mut self) {
        let _removed = fs::unlinkat(self.directory, self.name.as_str(), AtFlags::empty());
    }
}

fn same_inode(first: &Stat, second: &Stat) -> bool {
    first.st_dev == second.st_dev && first.st_ino == second.st_ino
}

fn same_snapshot(first: &Stat, second: &Stat) -> bool {
    same_inode(first, second)
        && first.st_size == second.st_size
        && first.st_mtime == second.st_mtime
        && first.st_mtime_nsec == second.st_mtime_nsec
        && first.st_ctime == second.st_ctime
        && first.st_ctime_nsec == second.st_ctime_nsec
}

fn named_snapshot_matches(directory: &File, name: &OsStr, expected: &Stat) -> io::Result<bool> {
    match fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(actual) => Ok(same_snapshot(expected, &actual)),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

impl<'a> RewriteTemp<'a> {
    fn create(directory: &'a File) -> io::Result<(Self, File)> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
        let name = format!(".jidoka-rewrite-{:032x}", u128::from_ne_bytes(random));
        let output = File::from(fs::openat(
            directory,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        Ok((Self { directory, name }, output))
    }

    fn sync_and_validate(
        &self,
        parent: &Path,
        parent_snapshot: &Stat,
        output: &File,
    ) -> io::Result<bool> {
        fs::fchmod(output, Mode::RUSR | Mode::WUSR)?;
        output.sync_all()?;

        let named_parent = match fs::statat(fs::CWD, parent, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(named_parent) => named_parent,
            Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if !same_inode(parent_snapshot, &named_parent) {
            return Ok(false);
        }
        named_snapshot_matches(self.directory, OsStr::new(&self.name), &fs::fstat(output)?)
    }
}

fn source_unchanged(directory: &File, name: &OsStr, snapshot: &Stat) -> io::Result<bool> {
    match fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(actual) if same_snapshot(snapshot, &actual) => Ok(true),
        Ok(actual) if same_inode(snapshot, &actual) && actual.st_size > snapshot.st_size => {
            Err(ErrorKind::WouldBlock.into())
        }
        Ok(_) | Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn open_rewrite_source(directory: &File, name: &OsStr) -> io::Result<(File, Stat, u64)> {
    let source = File::from(fs::openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let snapshot = fs::fstat(&source)?;
    if !FileType::from_raw_mode(snapshot.st_mode).is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let len = u64::try_from(snapshot.st_size).map_err(io::Error::other)?;
    Ok((source, snapshot, len))
}

pub(crate) fn rewrite_unchanged(
    path: &Path,
    rewrite: impl FnOnce(&mut File, &mut File, u64) -> io::Result<Option<u64>>,
) -> io::Result<Option<u64>> {
    let path = std::path::absolute(path)?;
    let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
    let directory = File::from(fs::open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let parent_snapshot = fs::fstat(&directory)?;
    let (mut source, snapshot, len) = open_rewrite_source(&directory, name)?;

    let (temporary, mut output) = RewriteTemp::create(&directory)?;
    let Some(offset) = rewrite(&mut source, &mut output, len)? else {
        return Ok(None);
    };
    if !temporary.sync_and_validate(parent, &parent_snapshot, &output)?
        || !source_unchanged(&directory, name, &snapshot)?
    {
        return Ok(None);
    }
    // The writer must be quiescent to exclude a write between validation and rename.
    fs::renameat(&directory, temporary.name.as_str(), &directory, name)?;
    Ok(Some(offset))
}

pub(crate) fn read(user: Option<&str>, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let max = limit.checked_add(1).ok_or(ErrorKind::InvalidInput)?;
    let (_, contents) = read_from(user, path, 0, max as u64)?;
    if contents.len() > limit {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Agent file exceeds size limit",
        ));
    }
    Ok(contents)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FileCursor {
    pub(crate) offset: u64,
    pub(crate) identity: (u64, u64),
}

// Open nonblocking before inspecting the descriptor: the path might now name a FIFO.
fn open_from(path: &Path, offset: u64) -> io::Result<(FileCursor, File)> {
    let mut file = File::from(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let offset = if offset > metadata.len() { 0 } else { offset };
    if offset != 0 {
        file.seek(SeekFrom::Start(offset))?;
    }
    let cursor = FileCursor {
        offset,
        identity: (metadata.dev(), metadata.ino()),
    };
    Ok((cursor, file))
}

fn scan_newline(
    file: File,
    mut cursor: FileCursor,
    requested_offset: u64,
    limit: u64,
) -> io::Result<(FileCursor, bool)> {
    if cursor.offset != requested_offset {
        return Ok((cursor, false));
    }
    let mut reader = BufReader::new(file.take(limit));
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return Ok((cursor, false));
        }
        if let Some(newline) = bytes.iter().position(|&byte| byte == b'\n') {
            cursor.offset += newline as u64 + 1;
            return Ok((cursor, true));
        }
        let count = bytes.len();
        cursor.offset += count as u64;
        reader.consume(count);
    }
}

/// A successful read returns the file cursor and bytes. Skip mode returns the
/// next scan cursor and whether it reached a newline, without sending file bytes.
pub(crate) fn write_read_response(
    path: &Path,
    offset: u64,
    limit: u64,
    skip_line: bool,
    out: &mut dyn Write,
) -> io::Result<()> {
    let (cursor, file) = match open_from(path, offset) {
        Ok(opened) => opened,
        Err(error) => return write_read_error(out, error),
    };
    out.write_all(&[0])?;
    if skip_line {
        let (next, found) = scan_newline(file, cursor, offset, limit)?;
        write_cursor(out, next)?;
        out.write_all(&[u8::from(found)])?;
    } else {
        write_cursor(out, cursor)?;
        io::copy(&mut file.take(limit), out)?;
    }
    Ok(())
}

fn write_read_error(out: &mut dyn Write, error: io::Error) -> io::Result<()> {
    let code = match error.kind() {
        ErrorKind::NotFound => 1,
        ErrorKind::PermissionDenied => 2,
        ErrorKind::InvalidInput => 3,
        _ => return Err(error),
    };
    out.write_all(&[code])
}

fn write_cursor(out: &mut dyn Write, cursor: FileCursor) -> io::Result<()> {
    out.write_all(&cursor.offset.to_le_bytes())?;
    out.write_all(&cursor.identity.0.to_le_bytes())?;
    out.write_all(&cursor.identity.1.to_le_bytes())
}

fn read_u64(input: &mut dyn Read) -> io::Result<u64> {
    let mut bytes = [0; 8];
    input.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn read_response_cursor(input: &mut dyn Read) -> io::Result<FileCursor> {
    let mut code = [0];
    input.read_exact(&mut code)?;
    match code {
        [0] => (),
        [1] => return Err(ErrorKind::NotFound.into()),
        [2] => return Err(ErrorKind::PermissionDenied.into()),
        [3] => return Err(ErrorKind::InvalidInput.into()),
        _ => return Err(ErrorKind::InvalidData.into()),
    }
    Ok(FileCursor {
        offset: read_u64(input)?,
        identity: (read_u64(input)?, read_u64(input)?),
    })
}

fn read_response(mut input: impl Read, limit: u64) -> io::Result<(FileCursor, Vec<u8>)> {
    let cursor = read_response_cursor(&mut input)?;
    let mut contents = Vec::new();
    input.take(limit).read_to_end(&mut contents)?;
    Ok((cursor, contents))
}

fn read_from_helper(command: Command, limit: u64) -> io::Result<(FileCursor, Vec<u8>)> {
    helper_output(command, |stdout| read_response(stdout, limit))
}

pub(crate) fn read_from(
    user: Option<&str>,
    path: &Path,
    offset: u64,
    limit: u64,
) -> io::Result<(FileCursor, Vec<u8>)> {
    let Some(user) = user else {
        let (cursor, file) = open_from(path, offset)?;
        let mut contents = Vec::new();
        file.take(limit).read_to_end(&mut contents)?;
        return Ok((cursor, contents));
    };
    read_from_helper(HELPER.read_command(user, path, offset, limit)?, limit)
}

pub(crate) fn scan_for_newline(
    user: Option<&str>,
    path: &Path,
    offset: u64,
    limit: u64,
) -> io::Result<(FileCursor, bool)> {
    let Some(user) = user else {
        let (cursor, file) = open_from(path, offset)?;
        return scan_newline(file, cursor, offset, limit);
    };
    scan_with_helper(HELPER.read_command(user, path, offset, limit)?)
}

fn scan_with_helper(mut command: Command) -> io::Result<(FileCursor, bool)> {
    command.arg("--skip-line");
    helper_output(command, |stdout| {
        let cursor = read_response_cursor(stdout)?;
        let mut found = [0];
        stdout.read_exact(&mut found)?;
        Ok((cursor, found == [1]))
    })
}

pub(crate) fn remove(user: Option<&str>, path: &Path) -> io::Result<()> {
    checked(
        command(user, "/bin/rm")
            .arg("-f")
            .arg(std::path::absolute(path)?)
            .status()?,
        "removing Agent file",
    )
}

pub(crate) fn create_dir_all(user: Option<&str>, path: &Path) -> io::Result<()> {
    checked(
        shell(user, "umask 077; exec /bin/mkdir -p \"$1\"")
            .arg(std::path::absolute(path)?)
            .status()?,
        "creating Agent directory",
    )
}

pub(crate) fn path(user: Option<&str>) -> io::Result<String> {
    let Some(user) = user else {
        return Ok(std::env::var("PATH").unwrap_or_default());
    };
    Ok(agent_path(&home(Some(user))?))
}

fn agent_path(home: &Path) -> String {
    #[cfg(target_os = "macos")]
    const HOMEBREW: &str = ":/opt/homebrew/bin";
    #[cfg(not(target_os = "macos"))]
    const HOMEBREW: &str = "";
    format!(
        "{}/.local/bin:{}/bin{HOMEBREW}:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        home.display(),
        home.display()
    )
}

pub(crate) fn which(user: Option<&str>, name: &str) -> Option<PathBuf> {
    let output = shell_with_path(user, "command -v \"$1\"")
        .ok()?
        .arg(name)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let bytes = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    let path = PathBuf::from(OsString::from_vec(bytes.to_vec()));
    path.is_absolute().then_some(path)
}

pub(crate) fn verify_host(user: &str, host: &Path) -> io::Result<()> {
    verify_host_as(Some(user), host)
}

fn verify_host_as(user: Option<&str>, host: &Path) -> io::Result<()> {
    checked(
        shell(
            user,
            r#"
        set -eu
        test -d "$1" && test -w "$1" && test -x "$1"
        umask 022
        /bin/mkdir -p "$1/repos" "$1/worktrees"
        test -w "$1/repos" && test -x "$1/repos"
        test -w "$1/worktrees" && test -x "$1/worktrees"
        "#,
        )
        .arg(host)
        .status()?,
        "verifying Agents' Host directories",
    )?;
    std::fs::read_dir(host.join("repos"))?;
    std::fs::read_dir(host.join("worktrees"))?;
    Ok(())
}

pub(crate) fn home(user: Option<&str>) -> io::Result<PathBuf> {
    let output = shell(user, r#"printf '%s' "$HOME""#).output()?;
    checked(output.status, "reading Agent HOME")?;
    absolute_home(output.stdout)
}

fn absolute_home(stdout: Vec<u8>) -> io::Result<PathBuf> {
    let home = PathBuf::from(OsString::from_vec(stdout));
    if !home.is_absolute() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Agent HOME is not absolute",
        ));
    }
    Ok(home)
}

fn uid(user: Option<&str>) -> io::Result<u32> {
    let output = command(user, "/usr/bin/id").arg("-u").output()?;
    checked(output.status, "reading effective UID")?;
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

pub(crate) fn verify_user(user: &str, protected: &Path) -> io::Result<PathBuf> {
    let user = Some(user);
    verify_private_directory(user, protected, uid(None)?, uid(user)?)
}

fn verify_private_directory(
    user: Option<&str>,
    protected: &Path,
    outpost: u32,
    agent: u32,
) -> io::Result<PathBuf> {
    if agent == 0 || agent == outpost {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "the Agents must run as a separate non-root user",
        ));
    }
    let protected = std::path::absolute(protected)?;
    if !protected.symlink_metadata()?.is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Outpost state must be a directory",
        ));
    }
    let protected = protected.canonicalize()?;
    let mut check = isolation_check(user, &protected);
    let paths: Vec<_> = protected.ancestors().collect();
    for dir in paths.into_iter().rev() {
        check_state_component(&mut check, dir, &protected, outpost)?;
    }
    verify_isolation(&mut check)?;
    Ok(protected)
}

fn isolation_check(user: Option<&str>, protected: &Path) -> Command {
    let mut check = shell(
        user,
        r#"
        protected=$1
        shift
        for parent do
            if [ -w "$parent" ] && [ -x "$parent" ]; then
                printf 'the Agents can replace entries in %s\n' "$parent"
                exit 3
            fi
        done
        if [ -r "$protected" ] || [ -w "$protected" ] || [ -x "$protected" ]; then
            printf 'the Agents can access %s\n' "$protected"
            exit 3
        fi
        "#,
    );
    check.arg(protected);
    check
}

fn check_state_component(
    check: &mut Command,
    dir: &Path,
    protected: &Path,
    outpost: u32,
) -> io::Result<()> {
    let metadata = dir.symlink_metadata()?;
    let owner = metadata.uid();
    if !metadata.is_dir() || (owner != outpost && (dir == protected || owner != 0)) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "Outpost state path has an untrusted owner or type: {}",
                dir.display()
            ),
        ));
    }
    #[cfg(target_os = "macos")]
    verify_no_allow_acl(dir)?;
    // A trusted owner and sticky bit protect the next trusted directory entry.
    if dir != protected && metadata.mode() & 0o1000 == 0 {
        check.arg(dir);
    }
    Ok(())
}

fn verify_isolation(check: &mut Command) -> io::Result<()> {
    let output = check.output()?;
    if output.status.code() == Some(3) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            String::from_utf8_lossy(&output.stdout)
                .trim_end()
                .to_owned(),
        ));
    }
    checked(output.status, "verifying Outpost state isolation")
}

#[cfg(target_os = "macos")]
fn verify_no_allow_acl(dir: &Path) -> io::Result<()> {
    // A macOS ACL can grant delete/delete_child without granting write access.
    let output = Command::new("/bin/ls").arg("-blde").arg(dir).output()?;
    checked(output.status, "checking Outpost state path ACL")?;
    if String::from_utf8_lossy(&output.stdout)
        .lines()
        .skip(1)
        .any(|line| line.split_ascii_whitespace().any(|field| field == "allow"))
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("Outpost state path has an allow ACL: {}", dir.display()),
        ));
    }
    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::panic_in_result_fn,
    reason = "I/O errors and failed test assertions both fail the test"
)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    pub(crate) struct Scratch(pub(crate) PathBuf);

    impl Scratch {
        pub(crate) fn new() -> io::Result<Self> {
            let mut random = [0; 8];
            getrandom::fill(&mut random).map_err(|err| io::Error::other(err.to_string()))?;
            let suffix = u64::from_ne_bytes(random);
            let dir = std::env::temp_dir().join(format!("jidoka-agent-files-{suffix}"));
            fs::create_dir(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    #[test]
    fn read_command_uses_only_the_pinned_helper_as_the_agent() -> io::Result<()> {
        let helper = AgentHelper::new();
        let file = Path::new("session with spaces");
        let error = helper.read_command("agent", file, 11, 42).unwrap_err();
        assert_eq!(error.to_string(), "Outpost helper path not set");

        let executable = Path::new("/opt/Outpost Helper");
        helper.set(executable.to_owned())?;
        helper.set(executable.to_owned())?;
        let error = helper.set("/other/helper".into()).unwrap_err();
        assert_eq!(error.to_string(), "Outpost helper path already set");

        let command = helper.read_command("agent", file, 11, 42)?;
        assert_eq!(command.get_program(), "/usr/bin/sudo");
        assert_eq!(command.get_current_dir(), Some(Path::new("/")));
        let absolute = std::path::absolute(file)?;
        assert!(command.get_args().eq([
            OsStr::new("-n"),
            OsStr::new("-H"),
            OsStr::new("-u"),
            OsStr::new("agent"),
            OsStr::new("--"),
            executable.as_os_str(),
            OsStr::new("agent-read"),
            absolute.as_os_str(),
            OsStr::new("11"),
            OsStr::new("42"),
        ]));
        Ok(())
    }

    #[test]
    fn invalid_agent_never_falls_back_to_the_outpost_user() -> io::Result<()> {
        let dir = Scratch::new()?;
        // A NUL prevents exec even on a machine with sudo installed.
        let user = "invalid\0agent";
        assert_eq!(uid(None)?, dir.0.metadata()?.uid());
        assert_eq!(
            verify_user(user, &dir.0).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            verify_host(user, &dir.0).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            path(Some(user)).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert!(fs::read_dir(&dir.0)?.next().is_none());
        Ok(())
    }

    #[test]
    fn agent_search_path_requires_an_absolute_home_and_prefers_its_tools() -> io::Result<()> {
        for home in ["", "relative"] {
            let error = absolute_home(home.as_bytes().to_vec()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData);
        }
        let home = absolute_home(b"/home/test agent".to_vec())?;
        let path = agent_path(&home);
        assert!(path.starts_with("/home/test agent/.local/bin:/home/test agent/bin:"));
        assert_eq!(
            path.contains(":/opt/homebrew/bin:"),
            cfg!(target_os = "macos")
        );
        assert!(path.ends_with(":/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"));
        Ok(())
    }

    #[test]
    fn isolation_distinguishes_inaccessible_state_from_a_failed_check() -> io::Result<()> {
        let dir = Scratch::new()?;
        verify_isolation(&mut isolation_check(None, &dir.0.join("missing")))?;
        let error = verify_isolation(&mut shell(None, "exit 2")).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("verifying Outpost state isolation failed:")
        );
        Ok(())
    }

    #[test]
    fn host_setup_creates_both_directories_but_rejects_a_file_in_their_place() -> io::Result<()> {
        let dir = Scratch::new()?;
        let host = dir.0.join("Host directory");
        fs::create_dir(&host)?;
        verify_host_as(None, &host)?;
        assert!(host.join("repos").is_dir());
        let worktrees = host.join("worktrees");
        fs::remove_dir(&worktrees)?;
        fs::write(&worktrees, b"existing")?;
        let error = verify_host_as(None, &host).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("verifying Agents' Host directories failed:")
        );
        assert_eq!(fs::read(worktrees)?, b"existing");
        Ok(())
    }

    #[test]
    fn rejects_root_and_the_outpost_before_inspecting_state() -> io::Result<()> {
        let dir = Scratch::new()?;
        let missing = dir.0.join("missing");
        for agent in [0, 1001] {
            let err = verify_private_directory(None, &missing, 1001, agent).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        }
        let err = verify_private_directory(None, &missing, 1001, 1002).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        Ok(())
    }

    #[test]
    fn state_must_be_a_real_directory_owned_by_the_outpost() -> io::Result<()> {
        let dir = Scratch::new()?;
        let alias = dir.0.join("alias");
        std::os::unix::fs::symlink(&dir.0, &alias)?;
        let owner = dir.0.metadata()?.uid();
        let err = verify_private_directory(None, &alias, 1001, 1002).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        let mut check = isolation_check(None, &dir.0);
        let err = check_state_component(&mut check, &dir.0, &dir.0, owner ^ 1).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("untrusted owner or type"));
        let agent = if owner == 1001 { 1002 } else { 1001 };
        let err = verify_private_directory(None, &dir.0, owner, agent).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        Ok(())
    }

    #[test]
    fn sticky_parent_protects_entries_but_not_access_to_state() -> io::Result<()> {
        let dir = Scratch::new()?;
        let state = dir.0.join("private state");
        fs::create_dir(&state)?;
        let owner = state.metadata()?.uid();
        for (mode, denial, path) in [
            (0o700, "replace entries in", &dir.0),
            (0o1700, "access", &state),
        ] {
            fs::set_permissions(&dir.0, fs::Permissions::from_mode(mode))?;
            let mut check = isolation_check(None, &state);
            check_state_component(&mut check, &dir.0, &state, owner)?;
            check_state_component(&mut check, &state, &state, owner)?;
            let err = verify_isolation(&mut check).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::PermissionDenied);
            assert_eq!(
                err.to_string(),
                format!("the Agents can {denial} {}", path.display())
            );
        }
        Ok(())
    }

    #[test]
    fn output_timeout_kills_descendants_after_the_leader_exits() -> io::Result<()> {
        // The background sleeper inherits both streams. EOF on the independent
        // stderr socket proves it stopped, without polling a possibly zombie PID.
        let (mut witness, writer) = UnixStream::pair()?;
        witness.set_read_timeout(Some(Duration::from_secs(1)))?;
        let mut command = shell(None, "sleep 4 & exit 0");
        command.stderr(Stdio::from(OwnedFd::from(writer)));

        let result = helper_output_with_timeout(command, Duration::from_millis(500), |output| {
            output.read(&mut [0])
        });
        assert!(matches!(result, Err(error) if error.kind() == ErrorKind::TimedOut));
        assert_eq!(witness.read(&mut [0])?, 0);
        Ok(())
    }

    #[test]
    fn writes_replace_links_without_touching_the_referent() -> io::Result<()> {
        let dir = Scratch::new()?;
        let referent = dir.0.join("referent");
        let target = dir.0.join("--launch script");
        fs::write(&referent, b"untouched")?;
        std::os::unix::fs::symlink(&referent, &target)?;

        write(None, &target, b"a\0b", true)?;
        assert_eq!(fs::read(&referent)?, b"untouched");
        assert_eq!(fs::read(&target)?, b"a\0b");
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o700);
        write(None, &target, b"secret", false)?;
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }

    #[test]
    fn reads_from_one_bounded_descriptor_and_reject_fifo_targets() -> io::Result<()> {
        let dir = Scratch::new()?;
        let path = dir.0.join("file");
        fs::write(&path, b"abcdef")?;
        let mut response = Vec::new();
        write_read_response(&path, 2, 3, false, &mut response)?;
        let (cursor, bytes) = read_response(response.as_slice(), 3)?;
        assert_eq!((cursor.offset, bytes.as_slice()), (2, b"cde".as_slice()));

        response.clear();
        write_read_response(&path, 10, 3, false, &mut response)?;
        let (cursor, bytes) = read_response(response.as_slice(), 3)?;
        assert_eq!((cursor.offset, bytes.as_slice()), (0, b"abc".as_slice()));

        fs::remove_file(&path)?;
        checked(Command::new("mkfifo").arg(&path).status()?, "making FIFO")?;
        response.clear();
        write_read_response(&path, 0, 3, false, &mut response)?;
        assert!(
            matches!(read_response(response.as_slice(), 3), Err(err) if err.kind() == ErrorKind::InvalidInput)
        );
        Ok(())
    }

    #[test]
    fn helper_reads_and_scans_share_file_identity_but_not_payloads() -> io::Result<()> {
        let dir = Scratch::new()?;
        let path = dir.0.join("session");
        let response = dir.0.join("response");
        fs::write(&path, b"abc\ndef")?;
        write_read_response(&path, 1, 6, false, &mut File::create(&response)?)?;
        let mut read = Command::new("/bin/cat");
        read.arg(&response);
        let (cursor, bytes) = read_from_helper(read, 2)?;
        assert_eq!(cursor.offset, 1);
        assert_eq!(bytes, b"bc");

        for (offset, limit, next, found) in [(1, 2, 3, false), (1, 3, 4, true), (9, 3, 0, false)] {
            write_read_response(&path, offset, limit, true, &mut File::create(&response)?)?;
            let mut scan = shell(None, r#"test "$2" = --skip-line && exec /bin/cat "$1""#);
            scan.arg(&response);
            let (after, reached) = scan_with_helper(scan)?;
            assert_eq!(after.identity, cursor.identity);
            assert_eq!((after.offset, reached), (next, found));
        }
        Ok(())
    }

    #[test]
    fn read_protocol_distinguishes_access_errors_from_corrupt_responses() -> io::Result<()> {
        for (code, expected) in [(1, ErrorKind::NotFound), (2, ErrorKind::PermissionDenied)] {
            let mut response = Vec::new();
            write_read_error(&mut response, expected.into())?;
            assert_eq!(response, [code]);
            let error = read_response(response.as_slice(), 10).unwrap_err();
            assert_eq!(error.kind(), expected);
        }
        let error = read_response([4].as_slice(), 10).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        let error = read_response([0, 1].as_slice(), 10).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);

        let dir = Scratch::new()?;
        let file = dir.0.join("file");
        fs::write(&file, b"data")?;
        let mut response = Vec::new();
        let error =
            write_read_response(&file.join("child"), 0, 1, false, &mut response).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotADirectory);
        assert_eq!(response, b"");
        Ok(())
    }

    #[test]
    fn rewrite_snapshot_checks_distinguish_missing_entries_from_lookup_errors() -> io::Result<()> {
        let dir = Scratch::new()?;
        let directory = File::open(&dir.0)?;
        let name = OsStr::new("record");
        let path = dir.0.join(name);
        let record = File::create(&path)?;
        let snapshot = rustix::fs::fstat(&record)?;
        fs::remove_file(path)?;
        assert!(!named_snapshot_matches(&directory, name, &snapshot)?);
        assert!(!source_unchanged(&directory, name, &snapshot)?);
        for result in [
            named_snapshot_matches(&record, name, &snapshot),
            source_unchanged(&record, name, &snapshot),
        ] {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::NotADirectory);
        }
        Ok(())
    }

    #[test]
    fn atomic_rewrite_rejects_a_replaced_or_unresolvable_parent() -> io::Result<()> {
        let dir = Scratch::new()?;
        let root = dir.0.join("root");
        let moved = dir.0.join("moved");
        let parent = root.join("sessions");
        let path = parent.join("record");
        fs::create_dir_all(&parent)?;
        fs::write(&path, b"old")?;
        let result = rewrite_unchanged(&path, |_, output, _| {
            output.write_all(b"new")?;
            fs::rename(&root, &moved)?;
            fs::create_dir_all(&parent)?;
            fs::write(&path, b"replacement")?;
            Ok(Some(3))
        })?;
        assert_eq!(result, None);
        assert_eq!(fs::read(&path)?, b"replacement");
        assert_eq!(fs::read(moved.join("sessions/record"))?, b"old");

        let error = rewrite_unchanged(&path, |_, _, _| {
            fs::rename(&root, dir.0.join("saved"))?;
            std::os::unix::fs::symlink(&root, &root)?;
            Ok(Some(3))
        })
        .unwrap_err();
        assert_eq!(
            error.raw_os_error(),
            Some(rustix::io::Errno::LOOP.raw_os_error())
        );
        assert_eq!(fs::read_dir(dir.0.join("saved/sessions"))?.count(), 1);
        Ok(())
    }

    #[test]
    fn atomic_rewrite_abandons_a_moved_parent_and_removes_the_temporary() -> io::Result<()> {
        let dir = Scratch::new()?;
        let parent = dir.0.join("sessions");
        let moved = dir.0.join("moved");
        fs::create_dir(&parent)?;
        let path = parent.join("record");
        fs::write(&path, b"old")?;
        let result = rewrite_unchanged(&path, |_, output, _| {
            output.write_all(b"new")?;
            fs::rename(&parent, &moved)?;
            Ok(Some(3))
        })?;
        assert_eq!(result, None);
        assert_eq!(fs::read(moved.join("record"))?, b"old");
        assert_eq!(fs::read_dir(moved)?.count(), 1);
        Ok(())
    }

    #[test]
    fn atomic_rewrite_keeps_a_concurrent_append_and_a_replaced_path() -> io::Result<()> {
        let dir = Scratch::new()?;
        let path = dir.0.join("session.jsonl");
        fs::write(&path, b"old\n")?;
        let appended = rewrite_unchanged(&path, |_, output, _| {
            output.write_all(b"new\n")?;
            fs::OpenOptions::new()
                .append(true)
                .open(&path)?
                .write_all(b"append\n")?;
            Ok(Some(4))
        })
        .unwrap_err();
        assert_eq!(appended.kind(), ErrorKind::WouldBlock);
        assert_eq!(fs::read(&path)?, b"old\nappend\n");

        let saved = dir.0.join("original.jsonl");
        assert_eq!(
            rewrite_unchanged(&path, |_, output, _| {
                output.write_all(b"new\n")?;
                fs::rename(&path, &saved)?;
                fs::write(&path, b"replacement\n")?;
                Ok(Some(4))
            })?,
            None
        );
        assert_eq!(fs::read(&path)?, b"replacement\n");
        assert_eq!(fs::read(&saved)?, b"old\nappend\n");
        Ok(())
    }

    #[test]
    fn large_pi_repair_corrects_the_prefix_offset_and_preserves_the_suffix() -> io::Result<()> {
        let dir = Scratch::new()?;
        let path = dir.0.join("session.jsonl");
        let mut source = File::create(&path)?;
        let padding = vec![b'x'; 64 * 1024];
        source.write_all(b"{\"role\":\"user\",\"content\":\"")?;
        for _ in 0..512 {
            source.write_all(&padding)?;
        }
        source.write_all(b"\"}\n")?;
        let failed_start = source.stream_position()?;
        let failed = b"{\"role\":\"assistant\",\"stopReason\":\"error\",\"content\":[{\"type\":\"thinking\",\"text\":\"failed reasoning\"},{\"type\":\"text\",\"text\":\"answer\"}]}\n";
        source.write_all(failed)?;
        let offset = source.stream_position()?;
        source.write_all(failed)?;
        source.write_all(b"{\"incomplete\":\"\xff")?;
        drop(source);

        let alias = dir.0.join("alias.jsonl");
        std::os::unix::fs::symlink(&path, &alias)?;
        crate::watchdogs::strip_pi_failed_thinking_as(None, &alias, offset).unwrap_err();
        assert!(fs::symlink_metadata(&alias)?.is_symlink());

        let corrected = crate::watchdogs::strip_pi_failed_thinking_as(None, &path, offset)?
            .ok_or_else(|| io::Error::other("expected a repaired prefix"))?;
        let mut output = BufReader::new(File::open(&path)?);
        output.seek(SeekFrom::Start(failed_start))?;
        let mut repaired = Vec::new();
        output.read_until(b'\n', &mut repaired)?;
        let repaired: serde_json::Value = serde_json::from_slice(&repaired)?;
        assert_eq!(
            repaired,
            serde_json::json!({
                "role": "assistant", "stopReason": "error",
                "content": [{"type": "text", "text": "answer"}],
            })
        );
        assert_eq!(corrected, output.stream_position()?);
        let mut suffix = Vec::new();
        output.read_to_end(&mut suffix)?;
        assert_eq!(
            suffix,
            [failed.as_slice(), b"{\"incomplete\":\"\xff"].concat()
        );
        Ok(())
    }

    #[test]
    fn oversized_session_record_does_not_hide_a_following_record() -> io::Result<()> {
        use crate::watchdogs::{SessionDelta, read_complete_jsonl_delta_as};

        let dir = Scratch::new()?;
        let path = dir.0.join("session.jsonl");
        let mut file = File::create(&path)?;
        let record_bytes = 40 * 1024 * 1024 + 17;
        file.write_all(b"\"")?;
        io::copy(&mut io::repeat(b'x').take(record_bytes), &mut file)?;
        file.write_all(b"\"")?;

        let mut offset = 0;
        let mut discard = None;
        // The initial read and three scans advance the discard cursor without committing it.
        for _ in 0..4 {
            assert!(matches!(
                read_complete_jsonl_delta_as(None, &path, &mut offset, &mut discard),
                Some(SessionDelta::Discarding)
            ));
            assert_eq!(offset, 0);
        }
        assert!(read_complete_jsonl_delta_as(None, &path, &mut offset, &mut discard).is_none());
        assert_eq!(offset, 0);

        file.write_all(b"\n{}\n")?;
        assert!(matches!(
            read_complete_jsonl_delta_as(None, &path, &mut offset, &mut discard),
            Some(SessionDelta::Chunk(chunk)) if chunk.is_empty()
        ));
        assert_eq!(offset, record_bytes + 3);
        assert!(matches!(
            read_complete_jsonl_delta_as(None, &path, &mut offset, &mut discard),
            Some(SessionDelta::Chunk(chunk)) if chunk == "{}\n"
        ));
        assert_eq!(offset, record_bytes + 6);
        Ok(())
    }

    #[test]
    fn reads_are_bounded_and_remove_does_not_remove_directories() -> io::Result<()> {
        let dir = Scratch::new()?;
        let nested = dir.0.join("not a file");
        create_dir_all(None, &nested)?;
        let path = nested.join("data");
        write(None, &path, b"data", false)?;
        assert_eq!(read(None, &path, 4)?, b"data");
        assert!(matches!(read(None, &path, 3), Err(err) if err.kind() == ErrorKind::InvalidData));
        assert!(
            matches!(read(None, &nested, 4), Err(err) if err.kind() == ErrorKind::InvalidInput)
        );
        assert!(remove(None, &nested).is_err());
        remove(None, &path)?;
        assert!(matches!(read(None, &path, 4), Err(err) if err.kind() == ErrorKind::NotFound));
        Ok(())
    }
}
