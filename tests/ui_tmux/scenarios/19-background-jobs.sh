#!/usr/bin/env bash
# L4 scenario 19 (docs/TUI-VERIFY.md §8) — background-job notices on a real terminal.
#
# The queue laws are unit-pinned (`ui::runtime::event_loop::queue_tests`) and the two arrivals
# are covered at the REPL level (`tests/repl/jobs.rs`); what was left to a human is what the
# arrival LOOKS like. The mock's `run:<cmd>` script is one `shell` tool call with
# `background: true`, so a scenario can start a real job (`sleep N; echo done`) and watch its
# notice come back through `Ui::enqueue`:
#
#   8.1 idle wake-up      — one dim line, the job's own (`◇ job b1 · exit 0 after 2s · …`), and a
#                           normal turn, no `▌` block;
#   8.2 the draft survives — a half-typed line is still there, cursor where it was;
#   8.3 mid-turn arrival  — the job's end is an event of the running group: no line of its own,
#                           the group not cut — its one summary counts it (`◇ ran 1 tool in 3s ·
#                           job b3 finished`), above the model's reply;
#   8.4 queued while typing ahead — the headline is a `»` row among the typed-ahead lines,
#                           and ↑ recalls the user's newest line, stepping over it;
#   8.5 ESC keeps the job — the interrupt leaves the job running; the exit gesture kills it.
#
# There is no `/quit` command: the exit is Ctrl+C at idle, twice (scenario 05), and
# `Jobs::kill_all` runs on the way out (`repl/run.rs`). The agent runs `shell` with the sandbox
# off and `allow: [shell]`, so no approval prompt sits between the call and the job.
# shellcheck source=../lib.sh
. "${TMUX_LIB:?}"

CONFIG_BODY="providers:
  mock: {type: openai, key: test, url: \"http://127.0.0.1:$IOTA_PORT\"}
models:
  m: mock:fake
agents:
  default:
    model: m
    choices: [m, \"mock:*\"]
    tools: {shell: {sandbox: off}}
    allow: [shell]"
export CONFIG_BODY

# start_job <n> <cmd> — one `run:` turn: the call goes out, the receipt names job b<n>, the turn ends.
start_job() {
    type_ "run:$2"
    key Enter
    wait_all "ran: Started background job b$1" || miss "job b$1 never started"
}

# row_all <fixed string> — 1-based row of the LAST match in the whole history ("" if none).
row_all() { capall | grep -nF -- "$1" | tail -1 | cut -d: -f1; }

# job_line_count <n> — the job's own settled line for job b<n> (`◇ job b<n> · exit 0 after …`); the
# model's echo of the headline starts with `echo:`.
job_line_count() { capall | grep -c "^◇ job b$1 · exit 0 after" | tr -d ' '; }
# headline_rows — rows that START with a job's bracket headline: the transcript draws none.
headline_rows() { capall | grep -c '^\[background job' | tr -d ' '; }

job_running() { pgrep -f 'echo l4marker' >/dev/null 2>&1; }
job_gone() { ! job_running; }

start_provider openai 80 24 || finish
settle || miss "startup never settled"

# ------------------------------------------------------------------ 8.1: idle wake-up
start_job 1 'sleep 2; echo done'
settle || miss "frame never settled after the call"
check_once "the call is echoed once" '▌ run:sleep 2; echo done'
check "the call's receipt is the model's whole reply" "$(count_all 'ran: Started background job b1 (pid')" 1

wait_all '[background job b1 finished' || miss "the job's notice never arrived"
wait_all 'echo: [background job b1 finished' || miss "the notice never became a turn"
settle || miss "frame never settled after the wake-up turn"
check "the notice is ONE dim line, the job's own" "$(capall | grep -cE '^◇ job b1 · exit 0 after [0-9]+s · sleep 2; echo done$' | tr -d ' ')" 1
check "…not the bracket headline" "$(headline_rows)" 0
check "…not a ▌ block" "$(count_all '▌ [background')" 0
check "…answered by a normal turn" "$(capall | grep -cE '^echo: \[background job b1 finished: exit 0 after [0-9.]+s\] sleep 2; echo done$' | tr -d ' ')" 1
# The job's `done` reaches the model (the echo repeats it on its own row) and nothing else
# prints it: the notice is the headline alone, the output stays in the log file.
check "the job's output reached the model, not the scrollback" "$(capall | grep -c '^done$' | tr -d ' ')" 1
check_frame_intact "after the idle wake-up" 80

# ------------------------------------------------------------------ 8.2: the draft survives
# Jobs 2-4 end when the TEST says, not after a `sleep N` racing the turn they must meet: each
# waits for a file of its own (the shell runs in the pane's cwd, $SCEN_TMP) that the test — or,
# in 8.3, the foreground call — creates once the state the notice must land in is reached. A
# two-second job here could finish before the draft was typed (the claim then vacuous), and in
# 8.3 and 8.4 before the turn it must land inside had even started (the notice then an idle
# wake-up of its own: the round-boundary and the queue assertions red).
start_job 2 'until [ -e b2.go ]; do sleep 0.1; done; echo done'
type_ 'half draft'
wait_draft 'half draft' || miss "the draft never rendered"
comp="$(composer_row)"
check "the cursor sits at the draft's end" "$(cursor_xy)" "10 $((comp - 1))"

: >"$SCEN_TMP/b2.go"
wait_all '[background job b2 finished' || miss "the second job's notice never arrived"
wait_all 'echo: [background job b2 finished' || miss "the second notice never became a turn"
settle || miss "frame never settled after the second wake-up"
check "the notice landed" "$(job_line_count 2)" 1
check "the draft is still in the composer" "$(count_composer 'half draft')" 1
comp="$(composer_row)"
check "…with the cursor where it was" "$(cursor_xy)" "10 $((comp - 1))"
check_frame_intact "with the draft kept" 80
key C-u
wait_draft_gone 'half draft' || miss "Ctrl+U did not clear the draft"

# ------------------------------------------------------------------ 8.3: mid-turn arrival
# The call itself releases the job, then runs on for 3 s: the notice arrives while it runs.
start_job 3 'until [ -e b3.go ]; do sleep 0.1; done; echo done'
type_ 'runfg:touch b3.go; sleep 3'
key Enter
wait_all 'echo: [background job b3 finished' || miss "the notice never reached the model mid-turn"
settle || miss "frame never settled after the tool turn"
check "the job's end has no line of its own" "$(job_line_count 3)" 0
check "…nor a bracket headline" "$(headline_rows)" 0
check "the group's one summary counts it" "$(capall | grep -cE '^◇ ran 1 tool in [0-9]+s · job b3 finished$' | tr -d ' ')" 1
check "…and the call settled into it, not into a block of its own" "$(count_all '[shell touch b3.go; sleep 3]')" 0
check_once "the tool turn was echoed once" '▌ runfg:touch b3.go; sleep 3'
user_row="$(row_all '▌ runfg:touch b3.go; sleep 3')"
summary_row="$(row_all '· job b3 finished')"
reply_row="$(row_all 'echo: [background job b3 finished')"
if [ -n "$user_row" ] && [ -n "$summary_row" ] && [ -n "$reply_row" ] \
    && [ "$user_row" -lt "$summary_row" ] && [ "$summary_row" -lt "$reply_row" ]; then
    ok "the group's summary sits between the user's block ($user_row) and the reply ($reply_row)"
else
    bad "the summary is out of place (user=$user_row summary=$summary_row reply=$reply_row)"
    capall | tail -20
fi
check "no ▌ block for the mid-turn notice" "$(count_all '▌ [background')" 0
check_frame_intact "after the mid-turn arrival" 80

# ------------------------------------------------------------------ 8.4: queued while typing ahead
# The stream holds after its third line until the queue has been read and ↑ has recalled from it
# (`hold@3`, released below): every step of this block happens mid-stream however slow the runner
# — 60 lines at 60 ms were the mock's 3.6 s against a dozen captures and keys.
start_job 4 'until [ -e b4.go ]; do sleep 0.1; done; echo done'
HOLD="s19-$$"
type_ "stream 60 60 hold@3:$HOLD"
key Enter
wait_vis 'l#02 line' || miss "the stream never started"
type_ 'ahead one'
key Enter
type_ 'ahead two'
key Enter
wait_vis '» ahead two' || miss "the typed-ahead rows never rendered"
: >"$SCEN_TMP/b4.go"
wait_vis '» [background job b4 finished' || miss "the job's headline never queued as a » row"
check "the typed-ahead lines queue as » rows" "$(count_vis '» ahead one')" 1
check "…both of them" "$(count_vis '» ahead two')" 1
key Up
wait_draft 'ahead two' || miss "↑ did not recall the newest typed line"
# The stream is still running here, so the frame is being repainted under the read: polled, not
# sampled once. CI 37025565018 and 37031410245 (macos-14) read 0 once each — 'ahead two'
# already visible, the pane dumped right after showed it between the separators — from a
# capture that landed inside a repaint (lib.sh, "the frame window"). A miss prints the pane.
f0="$FAIL"
check "↑ recalls the user's newest line into the composer" "$(wait_composer 'ahead two' 1)" 1
[ "$FAIL" = "$f0" ] || dump_pane
check "…taking it off the queue" "$(count_vis '» ahead two')" 0
check "…stepping over the job's headline" "$(count_vis '» [background job b4 finished')" 1
check "…and leaving the older line queued" "$(count_vis '» ahead one')" 1
key Enter
release "$HOLD"
wait_all 'echo: ahead two' || miss "the recalled line never reached the model"
settle || miss "frame never settled after the queue drained"
check_once "the older line ran once" '▌ ahead one'
check_once "the recalled line ran once" '▌ ahead two'
check "the queued headline became its own turn" "$(job_line_count 4)" 1
check_once "…answered once" 'echo: [background job b4 finished'
check_frame_intact "after the queue drained" 80

# ------------------------------------------------------------------ 8.5: ESC keeps the job; the exit kills it
start_job 5 'sleep 30; echo l4marker'
if job_running; then ok "the job is running (pgrep sees its command line)"; else bad "the job is not running"; fi
type_ 'stream 60'
key Enter
wait_vis 'l#05 line' || miss "the stream never started"
key Escape
wait_all 'Interrupted.' || miss "ESC never reached the loop"
settle || miss "frame never settled after the interrupt"
check_once "the interrupt notice is committed once" 'Interrupted.'
if job_running; then ok "ESC left the job running"; else bad "ESC killed the job"; fi
check "no notice for a job still running" "$(count_all 'job b5 ·')" 0

key C-c
key C-c
_poll_until 60 server_gone || miss "the exit gesture did not exit"
if _poll_until 50 job_gone; then
    ok "the exit killed the job (its command line is gone from ps)"
else
    bad "the job outlived the binary"
    pkill -f 'echo l4marker' || true
fi

finish
