#!/usr/bin/env bash
# L4 scenario 64 (docs/TUI-VERIFY.md §8.10, DIVERGENCES X-124) — a background job's end is an event of the
# activity group that is running when its notice arrives, on a real terminal, in its four states:
#
#   A mid-turn — the end scrolls through the running widget like a call's return (`✓ job b1 · exit 0
#              after …`, the detail `1 tool · 1 job`), the group is not cut, and its one summary counts
#              it: `◇ ran 1 tool in 2s · job b1 finished`;
#   B idle     — the end wakes the loop and, the turn running nothing else, settles into the job's own
#              dim line above the reply: `◇ job b2 · exit 0 after 1s · sleep 1; echo idle`;
#   C failed   — a non-zero exit is red, its `✗` row the whole of the group: `✗ job b3 · exit 3 after …`;
#   D killed   — the Kill tab's kill is the user's own doing: dim, `◇ job b4 · killed · …`.
#
# No state prints the bracket headline the model reads: that text is the model's (tool-label-style.md
# §1.2), and the model's echo of it — the mock answers `echo: <the message>` — is the only place it shows.
#
# The widget of A is read while it is up: the job's own output carries the mock's `fail:503:3`, so the
# round its notice joins is refused once at the turn's level (scenario 22) and the widget stays up through
# the backoff. The command spells the directive through a variable, so the `runfg:` line that starts it
# carries no `fail:` of its own.
# shellcheck source=../lib.sh
. "${TMUX_LIB:?}"

check_red_detector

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
    settle || miss "frame never settled after job b$1 started"
}

# row_all <fixed string> — 1-based row of the LAST match in the whole history ("" if none).
row_all() { capall | grep -nF -- "$1" | tail -1 | cut -d: -f1; }

start_provider openai 100 30 || finish
settle || miss "startup never settled"

# ------------------------------------------------------------------ A: mid-turn
start_job 1 'until [ -e b1.go ]; do sleep 0.1; done; X=fail; echo $X:503:3'
type_ 'runfg:touch b1.go; sleep 2'
key Enter
wait_vis '✓ job b1 · exit 0 after' || miss "the job's end never scrolled through the widget"
check "the widget's detail counts the call and the job" "$(count_vis '1 tool · 1 job')" 1
wait_all 'echo: [background job b1 finished' || miss "the notice never reached the model mid-turn"
settle || miss "frame never settled after the tool turn"
check "the group's one summary counts the job" "$(capall | grep -cE '^◇ ran 1 tool in [0-9]+s · job b1 finished$' | tr -d ' ')" 1
check "…the call folded into it" "$(count_all '[shell touch b1.go; sleep 2]')" 0
check "…and the job has no line of its own" "$(count_all '◇ job b1')" 0
check_frame_intact "after the mid-turn end" 100

# ------------------------------------------------------------------ B: idle
start_job 2 'sleep 1; echo idle'
wait_all 'echo: [background job b2 finished' || miss "the notice never became a turn"
settle || miss "frame never settled after the wake-up turn"
check "the job's own line" "$(capall | grep -cE '^◇ job b2 · exit 0 after [0-9]+s · sleep 1; echo idle$' | tr -d ' ')" 1
check "…not a ▌ block" "$(count_all '▌ [background')" 0
line_row="$(row_all '◇ job b2 ·')"
reply_row="$(row_all 'echo: [background job b2 finished')"
if [ -n "$line_row" ] && [ -n "$reply_row" ] && [ "$line_row" -lt "$reply_row" ]; then
    ok "the job's line sits above the reply ($line_row < $reply_row)"
else
    bad "the job's line is out of place (line=$line_row reply=$reply_row)"
    capall | tail -20
fi
check_frame_intact "after the idle wake-up" 100

# ------------------------------------------------------------------ C: failed
start_job 3 'sleep 1; exit 3'
wait_all 'echo: [background job b3 finished' || miss "the failed job's notice never became a turn"
settle || miss "frame never settled after the failed job"
check "the failed job's row" "$(capall | grep -cE '^✗ job b3 · exit 3 after [0-9]+s · sleep 1; exit 3$' | tr -d ' ')" 1
check "…painted red" "$(red_rows_with '✗ job b3 · exit 3')" 1
check "…with no dim line beside it" "$(count_all '◇ job b3')" 0
check "the jobs that ended well are not red" "$(red_rows_with 'job b2')" 0
check_frame_intact "after the failed job" 100

# ------------------------------------------------------------------ D: killed
start_job 4 'sleep 30; echo d'
type_ '/jobs'
key Enter
wait_vis '1 job running' || miss "the Jobs list never opened"
key Tab
wait_vis '[ ] ' || miss "Tab did not open the Kill tab"
key Space
_kill_row_checked() { cap | grep -qF '[x] b4'; }
_poll_until 30 _kill_row_checked || miss "Space did not check b4"
key Enter
wait_gone '1 job running' || miss "Enter on the Kill tab did not close the surface"
wait_all 'echo: [background job b4 finished: killed' || miss "the killed job's notice never became a turn"
settle || miss "frame never settled after the kill"
check "the killed job's line, dim" "$(count_all '◇ job b4 · killed · sleep 30; echo d')" 1
check "…not red" "$(red_rows_with 'job b4')" 0

check "no state printed the bracket headline" "$(capall | grep -c '^\[background job' | tr -d ' ')" 0
check_frame_intact "after the kill" 100

finish
