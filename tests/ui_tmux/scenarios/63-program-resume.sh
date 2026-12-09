#!/usr/bin/env bash
# L4 scenario 63 (docs/design/program-resume.md) — the Program Resume Protocol (OSC 7577) on a real
# terminal, and the round trip it exists for.
#
# The pane's shell has `OSC7577_TOKEN` in its environment, exported before the raw tap starts, so the
# token itself is never in the captured bytes and any copy of it there is iota's.
#
#   A  a fresh chat: no report before its first saved turn; then exactly one, which decodes to
#      `iota resume <the banner's id>` in the pane's directory, owned by iota's pid, its mac the
#      SHA-256 of the body, `:` and the token; Ctrl+D writes the withdrawal (`clear=1`, same pid).
#   B  another chat, one turn, its report; then the terminal goes away (`kill-server`: SIGHUP) —
#      no withdrawal for it.
#   C  the reported argv, run as the terminal would (the bare `iota` on PATH, the reported directory,
#      a fresh process): the session comes back with its question.
#   D  that run SIGKILLed, the same argv once more: the session comes back again — a killed holder
#      leaves no lock behind.
# shellcheck source=../lib.sh
. "${TMUX_LIB:?}"

TOKEN="scenario63-token-abcdefghijklmnop"
ESC="$(printf '\033')"

iota_pid() {
    local pane child
    pane="$(tm display-message -pt s '#{pane_pid}' 2>/dev/null)"
    [ -n "$pane" ] || return 1
    case "$(ps -o comm= -p "$pane" 2>/dev/null)" in *iota) echo "$pane"; return 0 ;; esac
    for child in $(pgrep -P "$pane" 2>/dev/null); do
        case "$(ps -o comm= -p "$child" 2>/dev/null)" in *iota) echo "$child"; return 0 ;; esac
    done
    return 1
}
_iota_up() { PID="$(iota_pid)"; }
gone() { ! kill -0 "$1" 2>/dev/null; }
sha256() { if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi | cut -d' ' -f1; }
b64d() { printf '%s' "$1" | base64 -d 2>/dev/null || printf '%s' "$1" | base64 -D; }

# Every OSC 7577 body in the capture, one per line.
bodies() { LC_ALL=C grep -aoE "$ESC\\]7577;[^$ESC]*" "$RAW" 2>/dev/null | sed "s/^$ESC\\]7577;//"; }
reports() { bodies | grep -v ':clear=1:' || true; }
clears() { bodies | grep ':clear=1:' || true; }
_n_reports() { [ "$(reports | grep -c .)" -ge "$1" ]; }
# field <body> <key> — a pair's value.
field() { printf '%s\n' "$1" | tr ':' '\n' | sed -n "s/^$2=//p"; }
# decode_argv <body> — the argv, space-joined.
decode_argv() {
    local out="" a
    for a in $(field "$1" argv | tr ',' ' '); do out="$out${out:+ }$(b64d "$a")"; done
    printf '%s' "$out"
}
# mac_ok <body> — the mac is SHA-256 of what precedes `:mac=`, `:`, the token.
mac_ok() {
    local signed="${1%:mac=*}" mac="${1##*:mac=}"
    [ "$(printf '%s:%s' "$signed" "$TOKEN" | sha256)" = "$mac" ]
}
banner_id() { cap | grep -o 'session [0-9a-z]\{12\}' | head -1 | cut -d' ' -f2; }

start_shell 100 30 || finish
type_ "export OSC7577_TOKEN=$TOKEN"
key Enter
_poll_until 20 _vis_has "export OSC7577_TOKEN" || miss "the shell never took the export"
pipe_raw
here="$(cd "$SCEN_TMP" && pwd -P)"
# The pane shell expands it: the token is typed once, above, before the tap.
IOTA_ENV="OSC7577_TOKEN=\$OSC7577_TOKEN"
cmd="$(iota_cmd openai fake)"

# ---------------------------------------------------------------- A: report, then the quit withdraws

type_ "$cmd; echo \"r\"\"c=\$?\""
key Enter
wait_frame || miss "A: the composer never came up under the shell"
_poll_until 50 _iota_up || miss "A: no iota process under the pane's shell"
settle || miss "A: startup never settled"
id_a="$(banner_id)"
check_measured "A: the banner's session id is 12 characters" "${#id_a}" 12
check "A: no report before the session is on disk" "$(bodies | grep -c .)" 0

type_ 'first question'
key Enter
wait_all 'echo: first question' || miss "A: the first turn's reply never landed"
_poll_until 50 _n_reports 1 || miss "A: no report after the first saved turn"
settle || miss "A: the turn never settled"
type_ 'second question'
key Enter
wait_all 'echo: second question' || miss "A: the second turn's reply never landed"
settle || miss "A: the second turn never settled"
check "A: one report for the session, not one per turn" "$(reports | grep -c .)" 1
rep="$(reports | head -1)"
echo "A report: $rep"
check "A: the report decodes to iota resume <id>" "$(decode_argv "$rep")" "iota resume $id_a"
check "A: …in the pane's directory" "$(b64d "$(field "$rep" cwd)")" "$here"
check "A: …owned by iota's pid" "$(field "$rep" pid)" "$PID"
mac_ok "$rep" && ok "A: the mac is SHA-256(body:token)" || bad "A: the mac does not verify"
now="$(date +%s)"
t="$(field "$rep" time)"
[ $((now - t)) -ge 0 ] && [ $((now - t)) -le 60 ] && ok "A: the time is now ($t)" || bad "A: time $t, now $now"

key C-d
_poll_until 100 _vis_has 'rc=' || miss "A: Ctrl+D at idle did not end the run"
check "A: …with status 0" "$(cap | grep -o 'rc=[0-9]*' | tail -1)" "rc=0"
check "A: the quit wrote one withdrawal" "$(clears | grep -c .)" 1
clr="$(clears | head -1)"
echo "A withdrawal: $clr"
check "A: …for the same pid" "$(field "$clr" pid)" "$PID"
check "A: …carrying no argv or cwd" "$(field "$clr" argv)$(field "$clr" cwd)" ""
mac_ok "$clr" && ok "A: its mac verifies" || bad "A: the withdrawal's mac does not verify"
check_raw "A: the token itself was never written" "$TOKEN" no

# ---------------------------------------------------------------- B: the terminal goes away

clear_screen
type_ "$cmd; echo \"r\"\"c=\$?\""
key Enter
wait_frame || miss "B: the composer never came up"
_poll_until 50 _iota_up || miss "B: no iota process"
settle || miss "B: startup never settled"
id_b="$(banner_id)"
[ "$id_b" != "$id_a" ] && ok "B: a new session ($id_b)" || bad "B: the same id as A"
pid_b="$PID"
type_ 'question for later'
key Enter
wait_all 'echo: question for later' || miss "B: the reply never landed"
_poll_until 50 _n_reports 2 || miss "B: no report for the second session"
settle || miss "B: the turn never settled"
rep_b="$(reports | tail -1)"
check "B: the report names the second session" "$(decode_argv "$rep_b")" "iota resume $id_b"
cwd_b="$(b64d "$(field "$rep_b" cwd)")"
read -r -a argv_b <<<"$(decode_argv "$rep_b")"
# The terminal restarts: its pty hangs up.
tm kill-server >/dev/null 2>&1 || true
_poll_until 50 gone "$pid_b" || { bad "B: iota outlived the hang-up"; kill -KILL "$pid_b" 2>/dev/null; }
check "B: the hang-up wrote no withdrawal (A's alone)" "$(clears | grep -c .)" 1

# ---------------------------------------------------------------- C: run what was reported

# The terminal's way: the bare name looked up on PATH, in the reported directory, a fresh process.
mkdir -p "$SCEN_TMP/bin"
ln -sf "$IOTA_BIN" "$SCEN_TMP/bin/iota"
run_reported() {
    local saved="$IOTA_BIN" c
    IOTA_ENV="PATH=$SCEN_TMP/bin:$PATH"
    IOTA_BIN="${argv_b[0]}"
    c="$(iota_cmd openai fake "${argv_b[@]:1}")"
    IOTA_BIN="$saved"
    tm kill-server >/dev/null 2>&1 || true
    _poll_until 20 server_gone
    tm new-session -d -s s -x 100 -y 30 -c "$cwd_b" "$c" || { bad "$1: tmux start"; return 1; }
    wait_frame || { miss "$1: the resumed run never came up"; return 1; }
    settle || miss "$1: the resumed run never settled"
    if _poll_until 50 _all_has "Resumed session $id_b"; then
        ok "$1: iota resume $id_b brought the session back"
    else
        bad "$1: the session did not come back"
        capall | grep -v '^$' | head -20
    fi
    _all_has 'question for later' && ok "$1: …with its history" || bad "$1: its question is not there"
}
run_reported C

# ---------------------------------------------------------------- D: killed, resumed again

_poll_until 50 _iota_up || miss "C: no iota process"
kill -KILL "$PID"
_poll_until 50 gone "$PID" || miss "C: SIGKILL did not end iota"
run_reported D

finish
