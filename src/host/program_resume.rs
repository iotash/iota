//! The Program Resume Protocol (OSC 7577; docs/design/program-resume.md): the terminal is told, IN BAND,
//! which command brings the chat back after the terminal restarts — `iota resume <session id>` in the
//! session's directory — and, when the user quits, that there is nothing to bring back.
//!
//! **Only where the terminal offers it.** The protocol's feature detection is the presence of
//! [`TOKEN`] in the environment: no token, no report, not one byte. There is no query and no reply. The
//! token signs every report ([`report`]'s `mac`) and is never written, logged or stored anywhere else;
//! it stays in the environment children inherit (the owner's decision, 2026-12-09).
//!
//! **Only the run that owns the terminal.** [`for_terminal`] is called by the interactive command alone
//! (a `-m` run never builds one), and returns `None` in a run nested in another run's session — the
//! nesting rule of the program-status writer (`super::program_status`, `IOTA_STATUS_SESSION`).
//!
//! **One report per session id.** The chat reports when its session is on disk — a resumed session at
//! once, a new one with its first saved turn — and again when the id changes (`/new`, `/session`,
//! `/save`); a repeat of the id last reported writes nothing ([`ResumeReporter::resumable`]).
//!
//! **Again after `fg`.** When the loop takes the terminal back after a stop (SIGCONT in the foreground),
//! it writes the report of the session last reported again, dated now ([`ProgramResume::rewrite`]): the
//! spec's "When to report" — in a last-write-wins terminal another program may have replaced the record
//! meanwhile. Nothing for a session that never reported, nothing after the withdrawal, nothing in the
//! background (`bg`), and nothing on the screen.
//!
//! **The withdrawal is the user's quit.** `clear=1` goes out when the user ends the chat
//! ([`ResumeReporter::withdraw`], called by the loop on its normal exit paths only), never on a hang-up,
//! a SIGTERM, a crash or a kill: those are what the report exists for.
//!
//! **The writer.** Every report goes through the facade ([`InBand::write_through`]), which writes it on the
//! UI thread between draws — the channel OSC 7501 uses. Before the facade is handed over, or after it is
//! gone, a report is dropped quietly.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use crate::app::env::Env;
use crate::host::{Host, InBand, ResumeReporter};
use crate::sync::lock;
use crate::ui::facade::{Rewrite, Ui};

/// The variable a terminal that reads OSC 7577 sets: its presence is the feature, its value the token.
pub(crate) const TOKEN: &str = "OSC7577_TOKEN";

/// The command a report names: the bare name, looked up on `PATH` by the terminal when it resumes (the
/// binary's own path changes on upgrade).
pub(crate) const PROGRAM: &str = crate::app::NAME;

/// The longest report every terminal must take (the spec's Limits): a longer one is preceded by a
/// withdrawal, so a terminal that cannot take it does not resume the earlier command instead.
const MAX_LEN: usize = 2048;

/// One resume report, framed as `ESC ] 7577 ; body ESC \`: `pid=…:time=…:argv=…[:cwd=…]:mac=…`. Each
/// element of `argv` is standard base64 of its UTF-8, joined by `,`; `cwd` is left out unless it is an
/// absolute path the protocol can carry. `None` when an element cannot be reported (a control character,
/// or an empty or `-`-led first element).
pub(crate) fn report(
    token: &str,
    pid: u32,
    time: u64,
    argv: &[&str],
    cwd: Option<&str>,
) -> Option<String> {
    let first = argv.first()?;
    if first.is_empty() || first.starts_with('-') || !argv.iter().all(|a| reportable(a)) {
        return None;
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut keys = format!(
        "argv={}",
        argv.iter()
            .map(|a| b64.encode(a))
            .collect::<Vec<_>>()
            .join(",")
    );
    if let Some(cwd) = cwd.filter(|c| Path::new(c).is_absolute() && reportable(c)) {
        keys.push_str(":cwd=");
        keys.push_str(&b64.encode(cwd));
    }
    let seq = signed(token, pid, time, &keys);
    Some(if seq.len() > MAX_LEN {
        withdrawal(token, pid, time) + &seq
    } else {
        seq
    })
}

/// The withdrawal: the report with `clear=1` in place of `argv` (and no `cwd`).
pub(crate) fn withdrawal(token: &str, pid: u32, time: u64) -> String {
    signed(token, pid, time, "clear=1")
}

/// `pid=…:time=…:<keys>:mac=<hex>` framed: the mac is SHA-256 over the body before `:mac=`, one `:` and the
/// token — a plain hash, not an HMAC (the spec's `mac` key).
fn signed(token: &str, pid: u32, time: u64, keys: &str) -> String {
    let body = format!("pid={pid}:time={time}:{keys}");
    let mac = Sha256::new()
        .chain_update(body.as_bytes())
        .chain_update(b":")
        .chain_update(token.as_bytes())
        .finalize();
    let mut seq = format!("\x1b]7577;{body}:mac=");
    for b in &mac {
        // Writing into a `String` cannot fail.
        let _ = write!(seq, "{b:02x}");
    }
    seq.push_str("\x1b\\");
    seq
}

/// Whether `text` may be an `argv` element or the `cwd`: no control character (C0, DEL, C1).
fn reportable(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

/// Seconds since the Unix epoch: the report's `time`.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The reporter for this run's terminal, or `None`: no [`TOKEN`] (the terminal does not offer the
/// protocol), or a run in the session of the run that started it (the module doc).
pub(crate) fn for_terminal(env: &Env) -> Option<Box<dyn Host>> {
    let token = env.var(TOKEN)?;
    if super::program_status::nested(env, super::program_status::session().as_deref()) {
        tracing::debug!("program resume: in the session of the run that started this one");
        return None;
    }
    Some(Box::new(ProgramResume::new(token, std::process::id())))
}

/// The terminal that offered the protocol: what signs the reports, and the facade they go through.
pub(crate) struct ProgramResume {
    signer: Arc<Signer>,
    /// The facade, once handed over.
    ui: Mutex<Option<Arc<dyn Ui>>>,
}

/// The token, the owner and what was last reported — shared with the loop's rewrite after `fg`
/// ([`ProgramResume::rewrite`]).
struct Signer {
    /// The token. Never written, logged or stored; the type implements no `Debug`.
    token: String,
    /// The owning process: this one.
    pid: u32,
    /// The session last reported and its directory, until the withdrawal.
    reported: Mutex<Option<(String, Option<String>)>>,
}

impl Signer {
    /// A report of session `id` in `cwd`, dated now.
    fn report(&self, id: &str, cwd: Option<&str>) -> Option<String> {
        report(&self.token, self.pid, now(), &[PROGRAM, "resume", id], cwd)
    }
}

impl ProgramResume {
    pub(crate) fn new(token: String, pid: u32) -> Self {
        Self {
            signer: Arc::new(Signer {
                token,
                pid,
                reported: Mutex::new(None),
            }),
            ui: Mutex::new(None),
        }
    }

    /// What the loop writes again when it takes the terminal back after `fg`: the report of the
    /// session last reported, dated now (the spec's "When to report": another program may have
    /// replaced the record meanwhile) — `None` when nothing was reported, or after the withdrawal.
    pub(crate) fn rewrite(&self) -> Rewrite {
        let signer = Arc::clone(&self.signer);
        Arc::new(move || {
            let reported = lock(&signer.reported);
            let (id, cwd) = reported.as_ref()?;
            signer.report(id, cwd.as_deref())
        })
    }

    /// Writes `seq` through the facade; without one it is dropped, and `false`.
    fn write(&self, seq: &str) -> bool {
        let ui = lock(&self.ui);
        if let Some(ui) = ui.as_ref() {
            ui.in_band(seq);
        } else {
            tracing::debug!("program resume: no terminal to report to");
        }
        ui.is_some()
    }
}

impl Host for ProgramResume {
    fn name(&self) -> &'static str {
        "program-resume"
    }

    fn as_resume_reporter(&self) -> Option<&dyn ResumeReporter> {
        Some(self)
    }

    fn as_in_band(&self) -> Option<&dyn InBand> {
        Some(self)
    }
}

impl ResumeReporter for ProgramResume {
    fn resumable(&self, id: &str, cwd: Option<&Path>) {
        let mut reported = lock(&self.signer.reported);
        if reported.as_ref().is_some_and(|(last, _)| last == id) {
            return;
        }
        let cwd = cwd.and_then(Path::to_str);
        let Some(seq) = self.signer.report(id, cwd) else {
            tracing::debug!("program resume: session {id:?} cannot be reported");
            return;
        };
        if self.write(&seq) {
            *reported = Some((id.to_owned(), cwd.map(str::to_owned)));
        }
    }

    fn withdraw(&self) {
        if lock(&self.signer.reported).take().is_some() {
            let s = &self.signer;
            let _ = self.write(&withdrawal(&s.token, s.pid, now()));
        }
    }
}

impl InBand for ProgramResume {
    /// The reports go through `ui` from now on, and `ui`'s loop writes the last one again after `fg`.
    fn write_through(&self, ui: Arc<dyn Ui>) {
        ui.rewrite_on_resume(self.rewrite());
        *lock(&self.ui) = Some(ui);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{PROGRAM, ProgramResume, TOKEN, for_terminal, report, withdrawal};
    use crate::app::env::Env;
    use crate::host::Host;
    use crate::testing::{ScriptedUi, UiEvent};
    use crate::ui::facade::Ui;
    use base64::Engine as _;
    use std::path::Path;
    use std::sync::Arc;

    /// The spec's own examples (its Examples section), token `dummy-token-replace-me`.
    const SPEC_TOKEN: &str = "dummy-token-replace-me";

    /// A directory named `rest` that is absolute on THIS host, under the temp directory: a cwd goes out only
    /// when `Path::is_absolute` says so, and on Windows `/w` is not absolute (no drive).
    fn abs(rest: &str) -> String {
        let dir = std::env::temp_dir().join(rest);
        assert!(dir.is_absolute(), "{dir:?}");
        dir.to_str().unwrap().to_owned()
    }

    /// The body of a framed report (between `ESC ] 7577 ;` and `ESC \`).
    fn body(seq: &str) -> &str {
        seq.strip_prefix("\x1b]7577;")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .unwrap()
    }

    /// The spec's grammar (Syntax, Keys): `pair (":" pair)* ":mac=" hex`, a key `[a-z]+`, a value
    /// `[A-Za-z0-9_.,+/=-]*`, `pid` and `time` `[1-9][0-9]*`, `mac` last and 64 lowercase hex, no key
    /// twice, exactly one of `argv` and `clear`, and `cwd` only beside `argv`. Each `argv` element and
    /// the `cwd` decode as base64 to UTF-8 without control characters; a non-empty first element.
    fn grammatical(seq: &str) -> Result<(), String> {
        let pairs: Vec<(&str, &str)> = body(seq)
            .split(':')
            .map(|p| p.split_once('=').ok_or(format!("{p:?} is no pair")))
            .collect::<Result<_, _>>()?;
        let mut seen = std::collections::HashSet::new();
        for (k, v) in &pairs {
            if k.is_empty() || !k.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err(format!("key {k:?}"));
            }
            if !seen.insert(*k) {
                return Err(format!("{k} twice"));
            }
            if !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b))
            {
                return Err(format!("value {v:?}"));
            }
        }
        let number = |v: &str| v.starts_with(|c: char| ('1'..='9').contains(&c));
        let get = |key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
        let (last, mac) = pairs.last().unwrap();
        if *last != "mac"
            || mac.len() != 64
            || !mac
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("mac".into());
        }
        if !get("pid").is_some_and(number) || !get("time").is_some_and(number) {
            return Err("pid/time".into());
        }
        let text = |b64: &str| -> Result<String, String> {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|e| e.to_string())?;
            let s = String::from_utf8(bytes).map_err(|e| e.to_string())?;
            if s.chars().any(char::is_control) {
                return Err(format!("control in {s:?}"));
            }
            Ok(s)
        };
        match (get("argv"), get("clear")) {
            (Some(argv), None) => {
                let elements: Vec<String> = argv.split(',').map(text).collect::<Result<_, _>>()?;
                if elements[0].is_empty() || elements[0].starts_with('-') {
                    return Err("argv[0]".into());
                }
                if let Some(cwd) = get("cwd") {
                    let cwd = text(cwd)?;
                    if !Path::new(&cwd).is_absolute() {
                        return Err("cwd relative".into());
                    }
                }
                Ok(())
            }
            (None, Some("1")) if get("cwd").is_none() => Ok(()),
            _ => Err("argv/clear".into()),
        }
    }

    /// Decodes a report's `argv` and `cwd`.
    fn decoded(seq: &str) -> (Vec<String>, Option<String>) {
        let b64 = base64::engine::general_purpose::STANDARD;
        let d = |v: &str| String::from_utf8(b64.decode(v).unwrap()).unwrap();
        let mut argv = Vec::new();
        let mut cwd = None;
        for (k, v) in body(seq).split(':').filter_map(|p| p.split_once('=')) {
            match k {
                "argv" => argv = v.split(',').map(d).collect(),
                "cwd" => cwd = Some(d(v)),
                _ => {}
            }
        }
        (argv, cwd)
    }

    /// The spec's withdrawal vector, byte for byte: the mac is SHA-256 of
    /// `pid=74877:time=1795543200:clear=1:dummy-token-replace-me`.
    #[test]
    fn the_withdrawal_matches_the_specs_vector() {
        assert_eq!(
            withdrawal(SPEC_TOKEN, 74877, 1_795_543_200),
            "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=\
             c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
        );
    }

    /// The spec's two reports (Neovim's argv, lazygit's cwd), byte for byte. lazygit's cwd is a POSIX path,
    /// absolute on unix alone, so its whole body is compared there; what precedes the cwd, everywhere.
    #[test]
    fn reports_match_the_specs_vectors() {
        let nvim = report(
            SPEC_TOKEN,
            74877,
            1_795_543_200,
            &[
                "nvim",
                "-S",
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim",
            ],
            None,
        )
        .unwrap();
        assert_eq!(
            body(&nvim),
            "pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,\
             L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=\
             9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b"
        );
        let lazygit = report(
            SPEC_TOKEN,
            74877,
            1_795_543_200,
            &["lazygit"],
            Some("/home/user/src/project"),
        )
        .unwrap();
        assert!(
            body(&lazygit).starts_with("pid=74877:time=1795543200:argv=bGF6eWdpdA==:"),
            "{lazygit:?}"
        );
        #[cfg(unix)]
        {
            assert_eq!(
                body(&lazygit),
                "pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=\
                 35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1"
            );
        }
    }

    /// Spaces, UTF-8 and a comma inside an argument survive the encoding, element for element; the
    /// cwd likewise. A relative or unreportable cwd is left out; an unreportable argument, an empty or
    /// `-`-led first element, or no argument at all is no report.
    #[test]
    fn arguments_and_the_cwd_round_trip_and_bad_ones_are_refused() {
        let argv = ["iota", "a b", "日本語 ü", "x,y", ""];
        let dir = abs("my project/ü");
        let seq = report("t", 1, 1, &argv, Some(&dir)).unwrap();
        grammatical(&seq).unwrap();
        let (got, cwd) = decoded(&seq);
        assert_eq!(got, argv);
        assert_eq!(cwd, Some(dir));

        for cwd in ["relative/dir", &abs("a\nb"), ""] {
            let seq = report("t", 1, 1, &["iota"], Some(cwd)).unwrap();
            assert_eq!(decoded(&seq).1, None, "{cwd:?}");
        }
        for argv in [
            &["iota", "a\nb"][..],
            &["iota", "\u{85}"],
            &["iota", "\x7f"],
            &[""],
            &["-iota"],
            &[],
        ] {
            assert_eq!(report("t", 1, 1, argv, None), None, "{argv:?}");
        }
    }

    /// Every body the builder produces fits the spec's grammar: reports over a spread of arguments and
    /// directories, and withdrawals.
    #[test]
    fn every_body_fits_the_grammar() {
        let args = [
            "iota",
            "resume",
            "0123456789ab",
            "",
            "a b",
            "x,y",
            "ü",
            "$(reboot)",
            "a;b:c",
            "=",
        ];
        // The host's root: `/`, or a drive's (`C:\`).
        let temp = std::env::temp_dir();
        let root = temp.ancestors().last().unwrap().to_str().unwrap();
        let cwds = [
            None,
            Some(root.to_owned()),
            Some(abs("a b")),
            Some(abs("ü/x:y;z")),
        ];
        for n in 1..=args.len() {
            for cwd in &cwds {
                let seq = report("tok", 42, 1_795_543_200, &args[..n], cwd.as_deref()).unwrap();
                grammatical(&seq).unwrap_or_else(|e| panic!("{seq:?}: {e}"));
                assert_eq!(decoded(&seq).1, *cwd, "the cwd was left out");
            }
        }
        grammatical(&withdrawal("tok", 42, 1_795_543_200)).unwrap();
        // A report past the 2048-byte minimum is preceded by a withdrawal (the spec's Limits).
        let long = "x".repeat(2000);
        let seq = report("tok", 42, 1, &["iota", &long], None).unwrap();
        assert!(seq.starts_with(&withdrawal("tok", 42, 1)), "{seq:?}");
    }

    /// No token, or an empty one, builds no reporter; a token does — except in the session of the run
    /// that started this one.
    #[test]
    fn the_token_is_the_switch() {
        assert!(for_terminal(&Env::default()).is_none());
        assert!(for_terminal(&Env::fixed(&[(TOKEN, "")])).is_none());
        assert!(for_terminal(&Env::fixed(&[(TOKEN, SPEC_TOKEN)])).is_some());
        #[cfg(unix)]
        {
            let own = super::super::program_status::session().unwrap();
            let nested = Env::fixed(&[
                (TOKEN, SPEC_TOKEN),
                (crate::host::program_status::STATUS_SESSION, own.as_str()),
            ]);
            assert!(for_terminal(&nested).is_none());
        }
    }

    /// The reports' lifecycle through the facade: nothing before it is handed over (and a dropped report
    /// does not count as made); one report per id,
    /// the bare name first; a new id reports again; the withdrawal once, and only after a report; the
    /// token itself in no byte.
    #[test]
    fn one_report_per_id_then_the_withdrawal() {
        let h = ProgramResume::new(SPEC_TOKEN.to_owned(), 7);
        let r = h.as_resume_reporter().unwrap();
        r.resumable("aaaa", None); // dropped: it is no report, and so no withdrawal
        r.withdraw();
        let ui = ScriptedUi::new(Vec::new());
        h.as_in_band()
            .unwrap()
            .write_through(Arc::clone(&ui) as Arc<dyn Ui>);
        let written = || -> Vec<String> {
            ui.events()
                .into_iter()
                .filter_map(|e| match e {
                    UiEvent::InBand(s) => Some(s),
                    _ => None,
                })
                .collect()
        };
        assert!(written().is_empty(), "written before the facade");

        r.withdraw();
        assert!(written().is_empty(), "a withdrawal with nothing reported");
        let dir = abs("w");
        r.resumable("aaaa", Some(Path::new(&dir)));
        r.resumable("aaaa", Some(Path::new(&dir)));
        r.resumable("bbbb", Some(Path::new(&dir)));
        r.withdraw();
        r.withdraw();
        let w = written();
        assert_eq!(w.len(), 3, "{w:?}");
        for seq in &w {
            grammatical(seq).unwrap();
            assert!(seq.starts_with("\x1b]7577;pid=7:time="), "{seq:?}");
            assert!(!seq.contains(SPEC_TOKEN), "the token was written");
        }
        assert_eq!(
            decoded(&w[0]),
            (
                vec![PROGRAM.to_owned(), "resume".into(), "aaaa".into()],
                Some(dir)
            )
        );
        assert_eq!(decoded(&w[1]).0[2], "bbbb");
        assert!(w[2].contains(":clear=1:mac="), "{:?}", w[2]);
    }

    /// The rewrite after `fg`: nothing before a report; after one, the same session's report again —
    /// the same pid, argv and cwd, dated now; nothing after the withdrawal.
    #[test]
    fn the_rewrite_after_fg_is_the_last_report_dated_now() {
        let h = ProgramResume::new(SPEC_TOKEN.to_owned(), 7);
        let rewrite = h.rewrite();
        assert_eq!(rewrite(), None, "a rewrite before any report");
        let ui = ScriptedUi::new(Vec::new());
        h.as_in_band()
            .unwrap()
            .write_through(Arc::clone(&ui) as Arc<dyn Ui>);
        let r = h.as_resume_reporter().unwrap();
        let dir = abs("w d");
        r.resumable("aaaa", Some(Path::new(&dir)));
        let first = match ui.events().pop() {
            Some(UiEvent::InBand(s)) => s,
            other => panic!("{other:?}"),
        };
        let again = rewrite().expect("the last report again");
        grammatical(&again).unwrap();
        assert_eq!(decoded(&again), decoded(&first));
        assert_eq!(decoded(&again).1, Some(dir));
        assert!(again.starts_with("\x1b]7577;pid=7:time="), "{again:?}");
        assert!(!again.contains(SPEC_TOKEN));
        r.withdraw();
        assert_eq!(rewrite(), None, "a rewrite after the withdrawal");
    }
}
