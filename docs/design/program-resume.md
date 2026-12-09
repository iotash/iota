# Program resume — OSC 7577: the terminal is told how to bring the chat back

Status: **implemented** (2026-12-09, branch `program-resume`; decided by the owner 2026-12-09, "做支持吧") ·
DIVERGENCES X-123 · the protocol: `https://www.superlogical.com/rex/docs/build/program-resume` (read
2026-12-09) · a reference implementation: `charmbracelet/x` `ansi/programresume.go` (read 2026-12-09).
The sibling of docs/design/program-status.md (OSC 7501): same authors, same channel, a different question.

## The protocol, in one paragraph

A terminal that offers it sets `OSC7577_TOKEN` in the environment of the first process on each pty. A
program reports `ESC ] 7577 ; pid=<n>:time=<unix s>:argv=<b64>,<b64>…[:cwd=<b64>]:mac=<64 hex> ST`, where
`mac` is SHA-256 of the body before `:mac=`, one `:`, and the token (a plain hash, not an HMAC). After a
restart the terminal MAY run the argv, each element one argument, in the user's shell environment and the
reported directory. `clear=1` in place of `argv` withdraws. There is no query and no reply; the token's
presence is the feature. The terminal ignores a report whose mac is wrong or whose time is more than its
window (60 s) from its clock. A report is a hint; the terminal's own trust rules decide.

## What iota does

| Question | Answer | Where |
|---|---|---|
| Who reports | the interactive run, and only where `OSC7577_TOKEN` is non-empty; not a `-m` run (the command never builds the reporter), not a run in the session of the run that started it (`IOTA_STATUS_SESSION`, program-status.md §6) | `host::program_resume::for_terminal`, called by `cmd::interactive` |
| What | `argv = iota, resume, <full session id>` — the bare name, so an upgrade that moves the binary does not break it; `cwd` = the directory the session's meta records (`meta.cwd`: the start directory, the project root in agent mode), left out when empty or not absolute | `ResumeReporter::resumable` |
| When | once the bundle is on disk — a resumed session at start-up, a fresh one with its first saved turn — and again when the id changes (`/new`, `/session`, `/save`); one report per id; nothing for an ephemeral chat or a bot's session (`iota resume` refuses a bot's bundle). **Again after `fg`** (round 2, PM 2026-12-09): when the loop takes the terminal back on `UiMsg::Resumed` (SIGCONT in the foreground), the last report is written again with a fresh `time` — same argv and cwd — before the frame that take-back paints; nothing if no report was made (or after the withdrawal), nothing after a `bg`, nothing on the screen | `Repl::report_resume`, from `report_session` and `persist_turn`; `ProgramResume::rewrite`, registered with the loop by `write_through` (`Ui::rewrite_on_resume`) |
| Withdrawal | `clear=1` on the user's own ending only: idle Ctrl+C or Ctrl+D, `/exit`. Not on a closed facade (the pty hung up), SIGHUP, SIGTERM, an error, a crash, a kill — those are what the report is for, and the spec forbids the clear there. Only after a report was written | `Presenter::quit`, at the loop's exit |
| Channel | the 7501 channel: the host hands the encoded sequence to the facade (`Ui::in_band`, renamed from `program_status` for both), the UI loop writes it between draws, before the frame of that iteration; no facade, no write | `ProgramResume::write` |
| The token | read once from the environment, used for the mac, never written, logged or kept anywhere else; the type has no `Debug`. It stays in the environment children inherit (owner's decision 6) | — |

`ProgramResume` is a terminal host in the presenter's list (`[ProgramStatus?, ProgramResume?, AnsiHost]`),
with a capability of its own (`ResumeReporter`) rather than the `SessionReporter` herdr takes: the
session capability goes to the first host that has it, and a multiplexer taking the session must not
silence the terminal's resume record.

## The withdrawal: why the loop decides, not the closer

`Presenter::close` runs on every exit, signals included — that is right for 7501's `state=clear`, and
wrong here. Nor does "the loop ended `Ok` and the root token is not cancelled" work: on a hang-up the
facade can close before SIGHUP's handler cancels the token, and the loop would read that as a quit. So
`next_input` hands back the facade's error and the loop withdraws on `Interrupted` (idle Ctrl+C / Ctrl+D)
or an exit line, with the root token not cancelled. `tests/repl/program_resume.rs` runs the hang-up in
both orders.

## The round trip

Measured by L4 scenario 63: a chat with one turn, `tmux kill-server` (the pty hangs up: SIGHUP), then
the reported argv run as a terminal would — `iota` resolved on a `PATH` holding a link to the binary, in
the reported directory, a new process: `Resumed session <id>` with its question. That run SIGKILLed and
the argv run again: the session comes back again. No stale lock: the bundle lock is a `flock`, which the
kernel drops with the dead process (session/lock.rs), so nothing needed fixing.

## Not done (out of scope or left to the PM)

- **Re-reporting after a child that inherited the token exits** (spec, "When to report"; the `fg` half
  is done). Another program the user starts from the shell tool could replace the record in a
  last-write-wins terminal until the next `fg` or id change.
- **Between `/new` and the new session's first saved turn** the terminal still holds the old id: a
  restart then brings back the old session, not an empty new one (which `iota resume` could not open).
- **A bot's session** (`iota run <bot>`) reports nothing; its resume command would be the bot's run.
- **Other programs' 7577 reports** are not handled: iota is not a terminal.
