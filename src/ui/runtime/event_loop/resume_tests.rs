#![allow(clippy::unwrap_used, clippy::expect_used)]
//! [`Term::reassert`] on a real `/dev/tty`: what `fg` after a stop from outside finds — the shell's
//! cooked modes, crossterm still believing raw mode is on — and what a `bg` must not touch. Each
//! test runs a child of this binary under `script(1)` ([`under_script`]), where it is the
//! terminal's foreground process group, and takes the terminal back there; the bytes go to a
//! buffer, the modes and the input queue are the real terminal's.

use crate::ui::runtime::term::Term;
use crate::ui::testutil::{SharedBuf, await_report, report, under_script};
use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
use std::ffi::OsStr;
use std::os::fd::AsFd as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Where the child reports.
const OUT: &str = "IOTA_TEST_RESUME_OUT";
/// What the child is for: `fg` (continued in the foreground, input typed meanwhile) or `bg`
/// (continued in the background).
const MODE: &str = "IOTA_TEST_RESUME_MODE";
const CHILD: &str = "ui::runtime::event_loop::resume_tests::resume_child";

/// The beside-file the `fg` child reports to once its terminal is cooked, so the parent types then.
fn ready_path(out: &Path) -> PathBuf {
    out.with_extension("ready")
}

/// The child half: the terminal raw through crossterm, as `Tui::start` leaves it, then cooked
/// behind crossterm's back, as the shell's `fg` hands it over — and taken back. Does nothing
/// unless it is run by one of the tests below.
#[test]
#[ignore = "the child of the resume tests"]
fn resume_child() {
    let Some(out) = std::env::var_os(OUT) else {
        return;
    };
    let out = PathBuf::from(out);
    let tty = std::fs::File::open("/dev/tty").unwrap();
    let cooked = tcgetattr(&tty).unwrap();
    crossterm::terminal::enable_raw_mode().unwrap();
    let buf = SharedBuf::default();
    let wtr = buf.clone();
    let mut term = Term::new(Box::new(move || wtr.clone()), true).unwrap();
    tcsetattr(&tty, SetArg::TCSANOW, &cooked).unwrap();
    let canonical = || {
        tcgetattr(&tty)
            .unwrap()
            .local_flags
            .contains(LocalFlags::ICANON)
    };

    if std::env::var_os(MODE).as_deref() == Some(OsStr::new("bg")) {
        // Someone else's process group takes the foreground, as the shell's does after a `bg`.
        let other = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pgrp = nix::unistd::Pid::from_raw(i32::try_from(other.id()).unwrap());
        nix::unistd::tcsetpgrp(tty.as_fd(), pgrp).unwrap();
        // A mode change from the background would stop this process (SIGTTOU): the parent's wait
        // would run out.
        let taken = term.reassert().unwrap();
        let said = format!(
            "{} canonical={} written={}",
            if taken.is_some() { "taken" } else { "left" },
            canonical(),
            buf.bytes().len()
        );
        let mut other = other;
        let _ = other.kill();
        let _ = other.wait();
        report(&out, &said);
        return;
    }

    report(&ready_path(&out), "cooked");
    // The parent's line, typed while the terminal was the shell's.
    let started = Instant::now();
    while rustix::io::ioctl_fionread(tty.as_fd()).unwrap() == 0
        && started.elapsed() < Duration::from_secs(10)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let typed = rustix::io::ioctl_fionread(tty.as_fd()).unwrap();
    let taken = term.reassert().unwrap();
    let mode = tcgetattr(&tty).unwrap();
    let said = format!(
        "{} typed={} queued={} canonical={} echo={} paste={}",
        if taken.is_some() { "taken" } else { "left" },
        typed > 0,
        rustix::io::ioctl_fionread(tty.as_fd()).unwrap(),
        mode.local_flags.contains(LocalFlags::ICANON),
        mode.local_flags.contains(LocalFlags::ECHO),
        String::from_utf8_lossy(&buf.bytes()).contains("\x1b[?2004h"),
    );
    let _ = crossterm::terminal::disable_raw_mode();
    report(&out, &said);
}

/// `fg`: the terminal comes back cooked while crossterm holds raw mode on, with a line typed into
/// it meanwhile. Taking it back makes it raw again — no line discipline, no echo — drops the line
/// (none of it reaches the composer), and turns bracketed paste on.
#[test]
fn a_resume_in_the_foreground_makes_the_terminal_raw_again_and_drops_what_was_typed() {
    use std::io::Write as _;

    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("resume");
    let mut script = under_script(CHILD, &[(OUT, out.as_os_str()), (MODE, OsStr::new("fg"))]);
    let cooked = await_report(&ready_path(&out), Duration::from_secs(20));
    if cooked.is_none() {
        let _ = script.kill();
        let _ = script.wait();
    }
    assert!(cooked.is_some(), "the child never got its terminal cooked");
    let mut typed = script.stdin.take().unwrap();
    typed.write_all(b"typed\n").unwrap();
    typed.flush().unwrap();
    // Held open until the child has reported: a closed stdin would end `script`.
    let said = await_report(&out, Duration::from_secs(20));
    let _ = script.kill();
    let _ = script.wait();
    assert_eq!(
        said.as_deref(),
        Some("taken typed=true queued=0 canonical=false echo=false paste=true")
    );
}

/// `bg`: continued while another process group holds the terminal's foreground. Nothing is taken:
/// the modes stay the shell's, and not a byte is written.
#[test]
fn a_resume_in_the_background_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("resume");
    let mut script = under_script(CHILD, &[(OUT, out.as_os_str()), (MODE, OsStr::new("bg"))]);
    let said = await_report(&out, Duration::from_secs(20));
    let _ = script.kill();
    let _ = script.wait();
    assert_eq!(said.as_deref(), Some("left canonical=true written=0"));
}
