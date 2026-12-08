//! Process execution (internal/shell/shell.go + `proc_unix.go`): one interpreter child in a session of its
//! own, combined stdout/stderr, cancellation and timeout by `killpg(SIGKILL)`, then the output caps.
//!
//! WHICH interpreter is `crate::shell::interp`'s question, asked here once per call the way Go asked
//! `exec.LookPath` once per call: `bash -c` on Unix, and on Windows the first of Git Bash, PowerShell and
//! `cmd.exe` that the machine has. Everything below is the same code either way — an interpreter is a
//! program plus the arguments that precede the script.
//!
//! Two stages, both driven by the job registry (`crate::shell::jobs`), which is the only caller: [`spawn`]
//! starts the child (sandbox, working directory, `setsid`, one log file for fd 1 and fd 2), and
//! [`Started::wait`] supervises it (deadline, cancellation, `killpg`, the bounded reap). The output is never
//! collected here — the file has it, and [`read_capped`] reads it back under the caps.
//!
//! Two of those stages are the OS's, not ours, so they are the only things this module forks by platform
//! (`spawn_supervised`, `Started::kill_tree`, `kill_group`), both through `process-wrap`: Unix starts the
//! child in a new session (`setsid`; Go's `setpgid` until 2026-12-08, X-122) and kills it with
//! `killpg(SIGKILL)`, Windows gets the twin primitive — a Job Object, whose `TerminateJobObject` kills the
//! whole tree. Everything else (the caps, the single combined log, the deadline, the bounded reap) is the
//! same code on both.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use tokio_util::sync::CancellationToken;

use crate::app::env::ChildEnv;

/// The supervised child, as `process-wrap` hands it back: the leader of a session of its own on Unix, a
/// process in a Job Object on Windows. Both answer `id`, `wait` and `start_kill` the same way, so only the
/// functions named in the module doc ever have to know which is which.
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;

/// Byte cap of the captured output.
pub const MAX_OUTPUT_BYTES: usize = 32 * 1024;
/// Bytes kept from the head when the byte cap trips.
pub const HEAD_BYTES: usize = 8 * 1024;
/// Bytes kept from the tail when the byte cap trips.
pub const TAIL_BYTES: usize = 22 * 1024;
/// Line cap of the returned output.
pub const MAX_OUTPUT_LINES: usize = 512;
/// Lines kept from the head when the line cap trips.
pub(crate) const HEAD_LINES: usize = 128;
/// Lines kept from the tail when the line cap trips.
pub(crate) const TAIL_LINES: usize = 384;
/// How long to wait for a killed child to be reaped (Go `WaitDelay`).
pub(crate) const WAIT_DELAY: Duration = Duration::from_secs(3);

/// The sandbox a command runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sandbox {
    /// Project root (always writable).
    pub root: PathBuf,
    /// Whether the network is reachable.
    pub network: bool,
    /// Extra writable roots.
    pub write: Vec<PathBuf>,
    /// Injected `os.TempDir()`.
    pub temp_dir: PathBuf,
    /// Injected `os.UserCacheDir()`.
    pub cache_dir: Option<PathBuf>,
    /// The user's home (`HostDirs::home`), whose config and trust record are protected; None without one.
    pub home: Option<PathBuf>,
}

/// One execution request.
#[derive(Clone, Debug)]
pub struct Options {
    /// The script handed to the interpreter.
    pub command: String,
    /// Working directory.
    pub dir: PathBuf,
    /// Wall-clock deadline.
    pub timeout: Option<Duration>,
    /// Sandbox, when the command is confined.
    pub sandbox: Option<Sandbox>,
}

/// Why a command could not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShellError {
    /// No interpreter could be resolved (`crate::shell::interp`).
    #[error("{0}")]
    NoShell(#[from] super::interp::NoShell),
    /// The sandbox wrapper could not be built.
    #[error("failed to prepare the sandbox: {0}")]
    Sandbox(#[from] super::sandbox::SandboxError),
    /// Spawn failed; the `io::Error` text (differs from Go's `chdir …` — DIVERGENCES D-16).
    #[error("{0}")]
    Spawn(String),
}

/// What a call that ended in the foreground produced: the capped, combined stdout/stderr and how the child
/// ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    /// Combined, capped stdout/stderr.
    pub output: String,
    /// How it ended.
    pub outcome: Outcome,
}

/// Why [`spawn`] produced no child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnFail {
    /// The token was already done: Go never spawns under a cancelled context (its `Start` returns
    /// `ctx.Err()` and the run reports Cancelled).
    Cancelled,
    /// The command could not be started.
    Failed(ShellError),
}

/// A started child: the handle to wait on and its pid — on Unix the leader of its session and so of its
/// process group.
pub struct Started {
    child: Child,
    /// The group leader — what `kill_group` signals. Public so a supervisor outside this module (the job
    /// registry) can kill the tree without awaiting anything. On Windows it names the child but cannot reach
    /// its tree: see `kill_group`.
    pub pid: Option<i32>,
    /// When the child was spawned. The deadline [`Started::wait`] enforces is measured from HERE, not from
    /// the call that waits: a wait that is resumed (a foreground call the registry could not let go of)
    /// or handed on (a job adopted after its yield) never restarts the clock.
    spawned: Instant,
}

/// How a child ended (shell.go:97-121). One thing at a time, by construction: the deadline wins over
/// cancellation, both win over the exit status, and a child that never started has no status at all. Until
/// 2026-09-15 this was four bools and an `Option` (`Waited`, and the same five fields again on `RunResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The child ended on its own; -1 on signal death (Go's `ExitError.ExitCode()`).
    Exited(i32),
    /// The deadline killed it.
    TimedOut,
    /// The token killed it.
    Cancelled,
    /// It could not be started (no interpreter, the sandbox, the spawn itself), or `wait` failed.
    Failed(ShellError),
}

/// Starts `opts.command` under the resolved interpreter, in a session of its own, with fd 1 and fd 2 both
/// appended to `log` — UNCAPPED; [`read_capped`] caps it when it reads it back (shell.go:69-96). The order of the refusals is Go's: no interpreter → sandbox → a done
/// token → the spawn itself. The child inherits the process environment minus what `child_env` withholds;
/// under the sandbox the wrapper is what inherits it, and it hands its own environment on.
pub fn spawn(
    cancel: &CancellationToken,
    opts: &Options,
    log: std::fs::File,
    child_env: &ChildEnv,
) -> Result<Started, SpawnFail> {
    let fail = |e: ShellError| SpawnFail::Failed(e);
    // The interpreter is resolved per call, like Go's exec.LookPath (shell.go:69-72).
    let shell = match super::interp::resolve() {
        Ok(s) => s,
        Err(e) => return Err(fail(ShellError::NoShell(e))),
    };
    let mut cmd = if let Some(sb) = &opts.sandbox {
        match super::sandbox::command(
            &shell,
            &opts.command,
            &writable_paths(sb),
            &protected_paths(sb),
            sb.network,
        ) {
            Ok(c) => c,
            Err(e) => return Err(fail(ShellError::Sandbox(e))),
        }
    } else {
        let mut c = tokio::process::Command::new(&shell.program);
        c.args(shell.args()).arg(&opts.command);
        c
    };
    // Go never spawns under a done context: Start returns ctx.Err() and the run reports Cancelled.
    if cancel.is_cancelled() {
        return Err(SpawnFail::Cancelled);
    }
    if !opts.dir.as_os_str().is_empty() {
        cmd.current_dir(&opts.dir);
        // Go's os/exec appends PWD=<abs Dir> when Dir is set and Env is nil; Rust does not. Not on Windows:
        // there PWD means something only to the POSIX shell that may be running, and what we would hand it
        // is a `C:\...` path — a spelling whose separators that shell reads as escapes.
        if !cfg!(windows)
            && let Ok(abs) = std::path::absolute(&opts.dir)
        {
            cmd.env("PWD", abs);
        }
    }
    child_env.apply(&mut cmd);
    cmd.stdin(Stdio::null());
    cmd.kill_on_drop(false);

    // ONE destination for fd 1 and fd 2, like Go's shared cappedBuffer: interleaving is preserved in write
    // order.
    let dup = log
        .try_clone()
        .map_err(|e| fail(ShellError::Spawn(e.to_string())))?;
    cmd.stdout(Stdio::from(log));
    cmd.stderr(Stdio::from(dup));
    let child = spawn_supervised(cmd).map_err(|e| fail(ShellError::Spawn(e.to_string())))?;
    let pid = child.id().and_then(|p| i32::try_from(p).ok());
    Ok(Started {
        child,
        pid,
        spawned: Instant::now(),
    })
}

impl Started {
    /// When the child was spawned — what its elapsed time is measured from.
    pub fn started(&self) -> Instant {
        self.spawned
    }

    /// Supervises the child to its end (shell.go:97-121): the deadline and the token race `wait()`, either
    /// one `killpg`s the group and reaps it under Go's `WaitDelay`. A background grandchild still holding
    /// the log cannot wedge the caller: nothing waits for the file to close.
    pub async fn wait(&mut self, cancel: &CancellationToken, timeout: Option<Duration>) -> Outcome {
        // With no window the wait can only end with the child: the `None` arm is unreachable, and the
        // fallback merely keeps the function total.
        self.wait_or_yield(cancel, timeout, None)
            .await
            .unwrap_or(Outcome::Cancelled)
    }

    /// [`Started::wait`] with a window: `Some(None)` after `window` has passed since the spawn with the
    /// child still running — and still running it is, untouched, for whoever waits next (the job
    /// registry). The deadline is measured from the spawn, so the window and the timeout are two marks on
    /// ONE clock: a timeout shorter than the window fires as the timeout, never as a yield.
    pub async fn wait_or_yield(
        &mut self,
        cancel: &CancellationToken,
        timeout: Option<Duration>,
        window: Option<Duration>,
    ) -> Option<Outcome> {
        let since = self.spawned.elapsed();
        let remaining = |mark: Option<Duration>| mark.map(|m| m.saturating_sub(since));
        let waited = tokio::select! {
            s = self.child.wait() => Ok(s),
            () = cancel.cancelled() => Err(Outcome::Cancelled),
            () = deadline(remaining(timeout)) => Err(Outcome::TimedOut),
            () = deadline(remaining(window)) => return None,
        };
        let outcome = match waited {
            // ExitStatus::code() is None on signal death — Go's ExitError.ExitCode() reports -1 there.
            Ok(Ok(st)) => Outcome::Exited(st.code().unwrap_or(-1)),
            Ok(Err(e)) => Outcome::Failed(ShellError::Spawn(e.to_string())),
            Err(killed) => {
                // Cancelled or timed out: SIGKILL the group, then bound the reap like Go's WaitDelay.
                self.kill_tree();
                if tokio::time::timeout(WAIT_DELAY, self.child.wait())
                    .await
                    .is_err()
                {
                    let _ = self.child.start_kill();
                }
                killed
            }
        };
        Some(outcome)
    }

    /// Kills the child AND everything it started: `killpg(SIGKILL)` on Unix, `TerminateJobObject` on
    /// Windows. Both make the same promise — no descendant survives the call — through the platform's own
    /// tree primitive.
    fn kill_tree(&mut self) {
        #[cfg(unix)]
        kill_group(self.pid);
        #[cfg(windows)]
        if let Err(e) = self.child.start_kill() {
            tracing::debug!("TerminateJobObject failed: {e}");
        }
    }
}

/// Fires after `d`, or never when the run has no deadline.
async fn deadline(d: Option<Duration>) {
    match d {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending().await,
    }
}

/// Starts the child as the leader of a new session (`setsid`), which makes it the leader of a new process
/// group too: cancellation kills the whole tree (`killpg`), not just the `bash` wrapper, as Go's `setpgid`
/// (`proc_unix.go:21`) did. The session is what `setpgid` alone did not give: no controlling terminal. A
/// child in iota's session could open `/dev/tty`, and an interactive `zsh -ic` that is not a group leader
/// (`true; zsh -ic …`) blocks `SIGTTOU`, takes the terminal's foreground and leaves it on a dead group when
/// it exits — the full-screen TUI then stops on its next read. Without a controlling terminal `/dev/tty`
/// is `ENXIO` and `tcsetpgrp` `ENOTTY`, so a command that needs a terminal fails at once with its own error
/// instead of hanging until the timeout (Codex and Claude Code start their tool commands the same way).
/// `setsid` is `EPERM` for a group leader, so it replaces `process_group(0)` rather than joining it, and it
/// goes through `process-wrap` because it must run between `fork` and `exec` — a `pre_exec`, which
/// `#![forbid(unsafe_code)]` keeps out of this crate.
#[cfg(unix)]
fn spawn_supervised(cmd: tokio::process::Command) -> std::io::Result<Child> {
    use process_wrap::tokio::{CommandWrap, ProcessSession};

    let mut wrap = CommandWrap::from(cmd);
    wrap.wrap(ProcessSession);
    wrap.spawn()
}

/// The Windows twin of `setpgid`: the child is assigned to a Job Object, which owns every process it goes on
/// to start, so one `TerminateJobObject` ends the tree. `CREATE_NO_WINDOW` rides along because a console
/// child spawned by a parent that has no console otherwise flashes — and steals focus with — a console window
/// per command (goose#6701); it goes through `process-wrap` rather than `Command::creation_flags` because the
/// Job Object wrapper writes that same field itself and would overwrite a flag set behind its back.
#[cfg(windows)]
fn spawn_supervised(cmd: tokio::process::Command) -> std::io::Result<Child> {
    use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    let mut wrap = CommandWrap::from(cmd);
    wrap.wrap(JobObject);
    wrap.wrap(CreationFlags(CREATE_NO_WINDOW));
    wrap.spawn()
}

/// `kill(-pid, SIGKILL)` (proc_unix.go:22-28): the whole group dies, and an already-gone group (`ESRCH`) is
/// success.
#[cfg(unix)]
pub(crate) fn kill_group(pid: Option<i32>) {
    let Some(pid) = pid else { return };
    match nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    ) {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => {}
        Err(e) => tracing::debug!("killpg({pid}) failed: {e}"),
    }
}

/// Nothing: a Windows process tree is addressed by its Job Object handle, which only the [`Started`] that
/// spawned it holds, so a pid alone cannot reach it. The callers that pass one are the synchronous exit paths
/// (`crate::shell::jobs::Jobs::kill_all`), and they also cancel the job's token — which makes its supervisor
/// call `Started::kill_tree`, the handle-carrying route that does work. The remaining gap is one process
/// dying before its supervisors run, which the exit paths already bound: `kill_all` cancels every token and
/// the runtime drains the supervisors before the process leaves.
#[cfg(windows)]
pub(crate) fn kill_group(_pid: Option<i32>) {}

/// darwin: `/usr/bin/sandbox-exec` is a regular file; linux: `bwrap` on `PATH`; else false.
pub fn available() -> bool {
    super::sandbox::available()
}

/// `[root, temp_dir, "/tmp", cache_dir (create_dir_all attempted, error ignored), write…(absolute)]` — empties and
/// duplicates dropped, first wins.
pub fn writable_paths(sb: &Sandbox) -> Vec<PathBuf> {
    let mut paths = vec![sb.root.clone(), sb.temp_dir.clone(), PathBuf::from("/tmp")];
    if let Some(cache) = sb.cache_dir.as_ref().filter(|c| !c.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(cache); // must exist to be bind-mounted / allowed
        paths.push(cache.clone());
    }
    paths.extend(sb.write.iter().filter_map(|p| absolute(p)));
    let mut seen = std::collections::HashSet::new();
    paths
        .into_iter()
        .filter(|p| !p.as_os_str().is_empty() && seen.insert(p.clone()))
        .collect()
}

/// What no command in `sb` may write, whatever [`writable_paths`] opens: the one protected table
/// ([`crate::app::protected::table`]) for `sb.root`, the extra roots `sb.write` (made absolute as
/// [`writable_paths`] makes them) and `sb.home`.
pub fn protected_paths(sb: &Sandbox) -> Vec<crate::app::protected::Protected> {
    let extra: Vec<PathBuf> = sb.write.iter().filter_map(|p| absolute(p)).collect();
    crate::app::protected::table(&sb.root, &extra, sb.home.as_deref())
}

/// A configured write root as the sandbox uses it: Go's `filepath.Abs` = `Clean(Join(wd, p))`; `None` for an
/// empty entry or one that cannot be made absolute.
fn absolute(p: &Path) -> Option<PathBuf> {
    if p.as_os_str().is_empty() {
        return None;
    }
    std::path::absolute(p)
        .ok()
        .map(|abs| crate::app::paths::clean(&abs))
}

/// 15-line `PATH` scan (replaces `which`).
pub(crate) fn find_in_path(name: &str) -> Option<PathBuf> {
    // A name with a directory in it is checked where it stands, never searched. `components()` is the
    // platform's own answer to "does this have a directory in it", so `C:\Program Files\Git\bin\bash.exe`
    // counts on Windows exactly as `/bin/bash` does on Unix.
    let direct = PathBuf::from(name);
    if direct.is_absolute() || direct.components().count() > 1 {
        return spellings(&direct).into_iter().find(|p| is_executable(p));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|dir| {
            // Go's LookPath reads an empty PATH element as the current directory.
            let dir = if dir.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                dir
            };
            spellings(&dir.join(name))
        })
        .find(|candidate| is_executable(candidate))
}

/// The one spelling of `p` a Unix `PATH` entry can have.
#[cfg(not(windows))]
fn spellings(p: &Path) -> Vec<PathBuf> {
    vec![p.to_path_buf()]
}

/// Every spelling of `p` a Windows `PATH` entry can have (Go's `lookExtensions`,
/// `os/exec/lp_windows.go`): the caller writes `bash`, the directory holds `bash.exe`, and `%PATHEXT%`
/// is what bridges the two. A name that already carries an extension is tried as written FIRST — and
/// then with the extensions anyway, so a `foo.bat.exe` still resolves.
#[cfg(windows)]
fn spellings(p: &Path) -> Vec<PathBuf> {
    // The list Go falls back to when PATHEXT is unset or empty.
    const DEFAULT_PATHEXT: &str = ".com;.exe;.bat;.cmd";
    let pathext = std::env::var("PATHEXT").unwrap_or_default();
    let pathext = if pathext.trim().is_empty() {
        DEFAULT_PATHEXT.to_owned()
    } else {
        pathext
    };
    let mut out = Vec::new();
    // `foo.bar` has an extension; `C:\dir.d\foo` does not — `Path::extension` draws that line for us.
    if p.extension().is_some() {
        out.push(p.to_path_buf());
    }
    for ext in pathext.split(';') {
        let ext = ext.trim();
        if ext.is_empty() {
            continue;
        }
        let mut spelled = p.as_os_str().to_owned();
        if !ext.starts_with('.') {
            spelled.push(".");
        }
        spelled.push(ext.to_ascii_lowercase());
        out.push(PathBuf::from(spelled));
    }
    // An extensionless PATHEXT-less name is still worth a look rather than nothing at all.
    if out.is_empty() {
        out.push(p.to_path_buf());
    }
    out
}

/// A regular file with at least one execute bit (Go's `findExecutable`).
fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The most bytes one [`read_capped`] takes from its file, however big the file is or however fast it
/// grows while being read: the whole-file attempt ([`MAX_OUTPUT_BYTES`] + 1, the one byte saying "more")
/// and then the tail. Every read is a `take` under this. The first end-seek's size only picks the path;
/// the second one's (after the head) sets where the tail starts and the omission count.
pub const READ_CAPPED_BOUND: usize = MAX_OUTPUT_BYTES + 1 + TAIL_BYTES;

/// Reads `path` under the byte caps: the whole file up to [`MAX_OUTPUT_BYTES`], else its head and its tail
/// with the omission marker between them — the same bytes [`truncate_output`]'s BYTE cap alone would
/// produce for the same content when the file holds still while it is read. It applies no line cap: over
/// [`MAX_OUTPUT_LINES`] lines it is not `truncate_output`'s result: the notice paths in `shell/jobs.rs` pass
/// it through `truncate_output`, and `/jobs`'s `log_tail` takes its own last lines. A file that grows,
/// shrinks or misreports its end mid-read gets a snapshot of its head and a tail starting where the second
/// end-seek put it (possibly empty, possibly holding bytes written after that seek, and not necessarily
/// the file's final end), not that exact text, and its omission count follows that seek.
///
/// One bounded snapshot, never a stream: every read is a `take`, so a background job that wrote gigabytes —
/// or is still writing — costs the reader one open and at most [`READ_CAPPED_BOUND`] bytes.
pub fn read_capped(path: &Path) -> std::io::Result<String> {
    read_capped_from(&mut std::fs::File::open(path)?)
}

/// [`read_capped`] over any seekable reader. The size the first end-seek reports is a hint, not a bound
/// (the file can grow after it): it only skips the whole-file attempt when the file is already over the
/// cap. The second end-seek decides the tail's offset and the omitted count.
pub(crate) fn read_capped_from<R: std::io::Read + std::io::Seek>(
    f: &mut R,
) -> std::io::Result<String> {
    use std::io::{Read as _, SeekFrom};

    let hint = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(0))?;
    let first = if usize::try_from(hint).is_ok_and(|n| n <= MAX_OUTPUT_BYTES) {
        MAX_OUTPUT_BYTES + 1
    } else {
        HEAD_BYTES
    };
    let mut head = Vec::with_capacity(first);
    f.by_ref().take(first as u64).read_to_end(&mut head)?;
    if first > HEAD_BYTES && head.len() <= MAX_OUTPUT_BYTES {
        return Ok(String::from_utf8_lossy(&head).into_owned());
    }
    head.truncate(HEAD_BYTES);
    // The tail is the last TAIL_BYTES as of this seek, never overlapping the head a shrunken file left.
    let end = f.seek(SeekFrom::End(0))?;
    let start = end.saturating_sub(TAIL_BYTES as u64).max(head.len() as u64);
    f.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::with_capacity(TAIL_BYTES);
    f.take(TAIL_BYTES as u64).read_to_end(&mut tail)?;
    let total = usize::try_from(start)
        .unwrap_or(usize::MAX)
        .saturating_add(tail.len());
    let head = trim_back_to_rune_start(&head);
    let tail = trim_front_to_rune_start(&tail);
    let omitted = total.saturating_sub(head.len() + tail.len());
    Ok(format!(
        "{}\n[... {omitted} bytes omitted ...]\n{}",
        String::from_utf8_lossy(head),
        String::from_utf8_lossy(tail)
    ))
}

/// Line cap then byte cap (shell.go:204-234). Line marker
/// `\n[... {n} lines omitted — pipe through head/tail/grep to narrow the output ...]\n`.
pub fn truncate_output(s: &str) -> String {
    if s.matches('\n').count() + 1 > MAX_OUTPUT_LINES {
        let lines: Vec<&str> = s.split('\n').collect();
        let omitted = lines.len().saturating_sub(HEAD_LINES + TAIL_LINES);
        let capped = format!(
            "{}\n[... {omitted} lines omitted — pipe through head/tail/grep to narrow the output ...]\n{}",
            lines[..HEAD_LINES].join("\n"),
            lines[lines.len() - TAIL_LINES..].join("\n")
        );
        return truncate_middle(&capped);
    }
    truncate_middle(s)
}

/// shell.go:216-230: keeps the head and tail of oversized output, both cut at a rune boundary.
fn truncate_middle(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() <= MAX_OUTPUT_BYTES {
        return s.to_owned();
    }
    let head = trim_back_to_rune_start(&b[..HEAD_BYTES]);
    let tail = trim_front_to_rune_start(&b[b.len() - TAIL_BYTES..]);
    let omitted = b.len().saturating_sub(head.len() + tail.len());
    format!(
        "{}\n[... {omitted} bytes omitted ...]\n{}",
        String::from_utf8_lossy(head),
        String::from_utf8_lossy(tail)
    )
}

/// Drops trailing UTF-8 continuation bytes (`b & 0xC0 == 0x80`).
fn trim_back_to_rune_start(mut b: &[u8]) -> &[u8] {
    while let Some((last, rest)) = b.split_last() {
        if is_rune_start(*last) {
            break;
        }
        b = rest;
    }
    b
}

/// Drops leading UTF-8 continuation bytes.
fn trim_front_to_rune_start(mut b: &[u8]) -> &[u8] {
    while let Some((first, rest)) = b.split_first() {
        if is_rune_start(*first) {
            break;
        }
        b = rest;
    }
    b
}

/// Whether `b` can begin a UTF-8 sequence (shell.go:234).
const fn is_rune_start(b: u8) -> bool {
    b & 0xC0 != 0x80
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read, Seek, SeekFrom};

    use super::{
        READ_CAPPED_BOUND, TAIL_BYTES, find_in_path, is_rune_start, read_capped_from,
        truncate_middle, truncate_output,
    };

    /// The byte cap, spelled once for the boundary test.
    const MAX: usize = super::MAX_OUTPUT_BYTES;

    // New: the byte cap cuts on the Go rule — trim back while the last byte is a CONTINUATION byte
    // (shell.go:221-227), which stops on the lead byte of a split character; the lossy conversion then marks
    // that dangling byte (Go keeps it raw). The tail is trimmed forward the same way.
    #[test]
    fn truncation_keeps_char_boundaries() {
        let s = "é".repeat(MAX); // 2-byte characters: the 8192-byte cut lands on a continuation byte
        let out = truncate_output(&s);
        let head = out.split("\n[... ").next().expect("head");
        assert_eq!(head.chars().filter(|c| *c == 'é').count(), 4095);
        assert!(
            head.ends_with('\u{fffd}'),
            "the split character's lead byte is kept, like Go"
        );
        let tail = out.rsplit(" ...]\n").next().expect("tail");
        assert!(tail.starts_with('é') && tail.ends_with('é'));
        assert_eq!(tail.len(), TAIL_BYTES);
        assert!(out.contains("bytes omitted"));
        assert!(is_rune_start(b'a') && !is_rune_start(0x80));

        // Anything at or below the cap passes through untouched.
        let small = "é".repeat(MAX / 2);
        assert_eq!(truncate_output(&small), small);
    }

    /// A reader that counts the bytes it hands out, over `inner`; `endless` makes it a log that never stops
    /// growing (every read returns a full buffer, whatever the position) and `reported` the size its end-seek
    /// claims — the lie a file's metadata tells about a log still being written.
    struct Probe<R> {
        inner: R,
        endless: bool,
        reported: Option<u64>,
        pos: u64,
        taken: usize,
    }

    impl<R> Probe<R> {
        fn new(inner: R) -> Self {
            Self {
                inner,
                endless: false,
                reported: None,
                pos: 0,
                taken: 0,
            }
        }
    }

    impl<R: Read> Read for Probe<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = if self.endless {
                buf.fill(b'x');
                buf.len()
            } else {
                self.inner.read(buf)?
            };
            self.taken += n;
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl<R: Seek> Seek for Probe<R> {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.pos = match (to, self.reported) {
                (SeekFrom::End(d), Some(len)) => len.saturating_add_signed(d),
                _ => self.inner.seek(to)?,
            };
            if self.reported.is_some() {
                self.inner.seek(SeekFrom::Start(self.pos))?;
            }
            Ok(self.pos)
        }
    }

    // New: one read is one bounded snapshot — a log far over the cap, a log whose reported size says
    // "small" while it keeps growing, and one whose reported size says "huge" all cost at most
    // READ_CAPPED_BOUND bytes; the big one still reads byte-identical to truncate_middle (the byte cap alone).
    #[test]
    fn read_capped_takes_at_most_the_bound() {
        let big = "0123456789abcdef\n".repeat(64 * 1024); // 1 MiB, 32x the cap
        let mut probe = Probe::new(Cursor::new(big.clone().into_bytes()));
        let out = read_capped_from(&mut probe).expect("read");
        assert_eq!(out, truncate_middle(&big));
        assert!(probe.taken <= READ_CAPPED_BOUND, "took {}", probe.taken);

        for reported in [10, 1 << 40] {
            let mut probe = Probe::new(Cursor::new(Vec::new()));
            probe.endless = true;
            probe.reported = Some(reported);
            let out = read_capped_from(&mut probe).expect("read");
            assert!(
                probe.taken <= READ_CAPPED_BOUND,
                "reported {reported}: took {} > {READ_CAPPED_BOUND}",
                probe.taken
            );
            assert!(out.contains("bytes omitted"), "reported {reported}");
        }

        let small = "hello\n".repeat(100);
        let mut probe = Probe::new(Cursor::new(small.clone().into_bytes()));
        assert_eq!(read_capped_from(&mut probe).expect("read"), small);
        assert_eq!(probe.taken, small.len());
    }

    // New: the PATH scan finds a real binary and rejects a name that is not one.
    #[test]
    fn find_in_path_resolves_the_shell() {
        // Windows asks for `cmd`, which is also the PATHEXT assertion: `PATH` carries `cmd.exe` and
        // never `cmd`, so a scan that did not complete the extension would find nothing.
        let name = if cfg!(windows) { "cmd" } else { "bash" };
        let found = find_in_path(name).expect("the platform shell must exist for the shell tests");
        assert!(found.is_absolute() || found.starts_with("."), "{found:?}");
        if cfg!(windows) {
            assert_eq!(
                found.extension().map(std::ffi::OsStr::to_ascii_lowercase),
                Some("exe".into()),
                "PATHEXT was not applied: {found:?}"
            );
        }
        assert!(find_in_path("iota-definitely-not-a-binary").is_none());
        assert!(find_in_path("/definitely/not/a/binary").is_none());
    }

    /// Runs `command` through [`super::spawn`] the way the shell tool does (no sandbox, a 10 s deadline)
    /// and reads its output back.
    #[cfg(unix)]
    fn run(command: &str) -> (super::Outcome, String) {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("log");
        let log = std::fs::File::create(&log_path).unwrap();
        let opts = super::Options {
            command: command.to_owned(),
            dir: std::path::PathBuf::new(),
            timeout: Some(std::time::Duration::from_secs(10)),
            sandbox: None,
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let outcome = rt.block_on(async {
            let Ok(mut started) =
                super::spawn(&cancel, &opts, log, &crate::app::env::ChildEnv::default())
            else {
                panic!("spawn refused {command:?}");
            };
            started.wait(&cancel, opts.timeout).await
        });
        (outcome, super::read_capped(&log_path).unwrap_or_default())
    }

    /// Whether this process's group is the controlling terminal's foreground group, asked of
    /// `/dev/tty` itself.
    #[cfg(unix)]
    fn in_the_foreground() -> Result<bool, String> {
        let tty = std::fs::File::open("/dev/tty").map_err(|e| format!("/dev/tty: {e}"))?;
        let fg = nix::unistd::tcgetpgrp(&tty).map_err(|e| format!("tcgetpgrp: {e}"))?;
        Ok(fg == nix::unistd::getpgrp())
    }

    /// Where a child test run under `script(1)` reports.
    #[cfg(unix)]
    const SESSION_OUT: &str = "IOTA_TEST_SHELL_SESSION_OUT";

    /// Runs `child_test` under `script(1)` — a real controlling terminal, this test binary its
    /// foreground group — and returns what it reported.
    #[cfg(unix)]
    fn under_a_terminal(child_test: &str) -> String {
        use crate::ui::testutil::{await_report, under_script};

        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("report");
        let mut script = under_script(child_test, &[(SESSION_OUT, out.as_os_str())]);
        let said = await_report(&out, std::time::Duration::from_secs(30));
        let _ = script.kill();
        let _ = script.wait();
        said.unwrap_or_else(|| panic!("{child_test} never reported: it is stopped or hung"))
    }

    /// The child half of [`a_shell_child_cannot_open_the_terminal`].
    #[cfg(unix)]
    #[test]
    #[ignore = "the child of a_shell_child_cannot_open_the_terminal"]
    fn no_tty_child() {
        let Some(out) = std::env::var_os(SESSION_OUT) else {
            return;
        };
        let said = match in_the_foreground() {
            Ok(true) => {
                let (outcome, output) = run(": </dev/tty");
                format!("{outcome:?}\n{output}")
            }
            other => format!("not a foreground test: {other:?}"),
        };
        crate::ui::testutil::report(std::path::Path::new(&out), &said);
    }

    /// A shell child runs in a session of its own (`setsid`), with no controlling terminal: even from a
    /// process that has one, `/dev/tty` cannot be opened, and the command fails at once with the
    /// interpreter's own words for it — where it once opened iota's terminal (exit 0 here).
    #[cfg(unix)]
    #[test]
    fn a_shell_child_cannot_open_the_terminal() {
        let said = under_a_terminal("shell::exec::tests::no_tty_child");
        let (outcome, output) = said.split_once('\n').unwrap_or((&said, ""));
        assert!(
            outcome.starts_with("Exited(") && outcome != "Exited(0)",
            "{said}"
        );
        assert!(
            output.contains("/dev/tty"),
            "the error names the terminal: {said}"
        );
    }

    /// The child half of [`an_interactive_zsh_leaves_the_terminal_where_it_was`].
    #[cfg(unix)]
    #[test]
    #[ignore = "the child of an_interactive_zsh_leaves_the_terminal_where_it_was"]
    fn zsh_child() {
        let Some(out) = std::env::var_os(SESSION_OUT) else {
            return;
        };
        let said = match in_the_foreground() {
            Ok(true) => {
                let (outcome, output) = run("true; zsh -f -ic true; true");
                match in_the_foreground() {
                    Ok(true) => format!("kept {outcome:?}"),
                    other => format!("lost {other:?} {outcome:?}\n{output}"),
                }
            }
            other => format!("not a foreground test: {other:?}"),
        };
        crate::ui::testutil::report(std::path::Path::new(&out), &said);
    }

    /// The incident (2026-12-08): an interactive `zsh` that is not its group's leader blocks `SIGTTOU`,
    /// makes itself the terminal's foreground group and, on exit, hands the foreground to its parent's
    /// group — gone by the time the call ends, so the TUI is stopped by `SIGTTIN` on its next read. In a
    /// session of its own zsh finds no terminal to take: the foreground is still the test's own.
    #[cfg(unix)]
    #[test]
    fn an_interactive_zsh_leaves_the_terminal_where_it_was() {
        if find_in_path("zsh").is_none() {
            eprintln!(
                "skipped: an_interactive_zsh_leaves_the_terminal_where_it_was needs zsh on PATH"
            );
            return;
        }
        let said = under_a_terminal("shell::exec::tests::zsh_child");
        assert_eq!(said, "kept Exited(0)");
    }

    /// The session's leader is its process group's leader too, so `kill_group` (the cancel and timeout
    /// path) still reaches a grandchild the command left running in the background.
    #[cfg(unix)]
    #[tokio::test]
    async fn killing_a_started_child_reaches_what_it_started() {
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let log = std::fs::File::create(dir.path().join("log")).unwrap();
        let opts = super::Options {
            command: format!("sleep 30 & echo $! > '{}'; wait", pid_file.display()),
            dir: std::path::PathBuf::new(),
            timeout: None,
            sandbox: None,
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let Ok(mut started) =
            super::spawn(&cancel, &opts, log, &crate::app::env::ChildEnv::default())
        else {
            panic!("spawn refused");
        };
        let until = Instant::now() + Duration::from_secs(10);
        let grandchild = loop {
            let read = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if let Ok(pid) = read.trim().parse::<i32>() {
                break nix::unistd::Pid::from_raw(pid);
            }
            assert!(
                Instant::now() < until,
                "the command never started its sleep"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };

        cancel.cancel();
        assert_eq!(started.wait(&cancel, None).await, super::Outcome::Cancelled);
        let until = Instant::now() + Duration::from_secs(5);
        while nix::sys::signal::kill(grandchild, None).is_ok() {
            assert!(
                Instant::now() < until,
                "the background sleep outlived the kill"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
