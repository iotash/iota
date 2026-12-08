#!/usr/bin/env bash
# L4 scenario 62 (tui-resume-reassert) — a stop the loop never saw, then `fg`: the terminal is taken
# back whole (fullscreen-tui.md, 作业控制). iota runs under the pane's shell; nothing hands the
# terminal back before the stop, so the shell's `fg` continues it with the tty cooked and the screen
# written over.
#
#   62.1 `kill -STOP`, the shell's line on the screen, `fg`: the alternate screen and the whole frame
#        are back with the conversation and the draft, the shell's line gone, bracketed paste on;
#        what is typed then reaches the composer key by key (raw again — before, nothing arrived
#        until Enter) and submits.
#   62.2 `kill -STOP`, then `bg`: continued in the background, iota writes nothing — no alternate
#        screen asked for. Stopped again from outside (nothing typed meanwhile: a key would make it
#        read the terminal from the background and stop inside that read, which `fg` cannot undo
#        until the read guard lands — fullscreen-tui.md, 作业控制), `fg` takes it back as in 62.1.
# shellcheck source=../lib.sh
. "${TMUX_LIB:?}"

alt_on() { tm display-message -pt s '#{alternate_on}'; }
_alt_is_v() { [ "$(alt_on)" = "$1" ]; }
paste_mode() {
    case "$(LC_ALL=C grep -aoE "$(printf '\033')\\[\\?2004[hl]" "$RAW" 2>/dev/null | tail -1)" in
        *h) echo on ;;
        *l) echo off ;;
    esac
}
iota_pid() {
    local pane child
    pane="$(tm display-message -pt s '#{pane_pid}')"
    for child in $(pgrep -P "$pane"); do
        case "$(ps -o comm= -p "$child")" in *iota) echo "$child"; return 0 ;; esac
    done
    return 1
}
stopped() { case "$(ps -o stat= -p "$1" 2>/dev/null)" in T*) return 0 ;; esac; return 1; }
running() { case "$(ps -o stat= -p "$1" 2>/dev/null)" in T* | '') return 1 ;; esac; return 0; }
raw_size() { wc -c <"$RAW" | tr -d ' '; }

# stop_and_shell <label> — `kill -STOP` from outside; the shell takes the terminal and answers a
# line, written over iota's screen (nothing left the alternate screen).
stop_and_shell() {
    kill -STOP "$pid"
    _poll_until 50 stopped "$pid" || miss "$1: iota did not stop"
    type_ "echo \"sh\"\"ell=$1\""
    key Enter
    _poll_until 30 _vis_has "shell=$1" || miss "$1: the shell does not have the terminal"
    ok "$1: the shell has the terminal with the job stopped"
}

# taken_back <label> <draft> — after `fg`: the whole screen is iota's again, and it reads keys raw.
taken_back() {
    _poll_until 50 running "$pid" || miss "$1: iota was not continued"
    _poll_until 50 _alt_is_v 1 || bad "$1: the alternate screen is not up"
    if _poll_until 50 _vis_lacks "shell=$1"; then
        ok "$1: the shell's line is painted over"
    else
        bad "$1: the shell's line is still on the screen"
        dump_pane
    fi
    wait_frame || miss "$1: the frame is not back"
    check_frame_intact "$1" 80
    check "$1: the conversation is repainted" "$(cap | grep -cF 'echo: before the stop')" 1
    check "$1: the draft is kept" "$(composer_line 1)" "$2"
    check "$1: bracketed paste is on" "$(paste_mode)" "on"
    # No Enter: a cooked tty would hold these until one.
    type_ " $1 typed"
    wait_draft "$2 $1 typed" || miss "$1: typed keys did not reach the composer"
    ok "$1: typed keys reach the composer one by one"
}

start_shell 80 24 || finish
pipe_raw
type_ "$(iota_cmd openai fake)"
key Enter
wait_frame || miss "the composer never came up under the shell"
_poll_until 50 eval 'pid="$(iota_pid)"; [ -n "$pid" ]' || miss "no iota under the shell"
type_ 'before the stop'
key Enter
wait_vis 'echo: before the stop' || miss "the first turn never replied"
settle
type_ 'draft'
wait_draft 'draft' || miss "the draft never showed"

# ------------------------------------------------------------------ 62.1 kill -STOP, fg
stop_and_shell s1
type_ 'fg'
key Enter
taken_back s1 'draft'

# ------------------------------------------------------------------ 62.2 kill -STOP, bg, fg
stop_and_shell s2
mark="$(raw_size)"
type_ 'bg'
key Enter
_poll_until 50 running "$pid" || miss "62.2: bg did not continue iota"
sleep 0.5
if tail -c +"$((mark + 1))" "$RAW" | LC_ALL=C grep -qaF "$(printf '\033[?1049h')"; then
    bad "62.2: iota took the terminal back from the background"
else
    ok "62.2: iota wrote nothing from the background"
fi
kill -STOP "$pid"
_poll_until 50 stopped "$pid" || miss "62.2: iota did not stop again"
type_ 'fg'
key Enter
taken_back s2 'draft s1 typed'

key Enter
wait_vis 'echo: draft s1 typed s2 typed' || miss "the draft typed after fg did not submit"
settle
key C-d
gone() { ! kill -0 "$pid" 2>/dev/null; }
_poll_until 50 gone || miss "Ctrl+D did not end the run"

finish
