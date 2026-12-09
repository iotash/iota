#!/usr/bin/env bash
# L4 tmux harness — shared helpers (TUI_TEST_PLAN §L4).
#
# Ported from the ratatui inline spike's tmux-check.sh (tag go-final: rust/spikes/ratatui-inline), which is
# the proven shape on this host: a PRIVATE tmux server per scenario so the
# developer's own tmux is never touched, `send-keys -l` for literal text, named keys for
# control, `load-buffer` + `paste-buffer -p` for TRUE bracketed paste, `capture-pane` for
# observation and `resize-window` for a real SIGWINCH.
#
# Discipline (TUI_TEST_PLAN §L4): never a fixed sleep where a poll will do —
# `wait_vis`/`wait_all`/`wait_all_more`/`wait_gone` poll for a predicate and `settle` polls
# for three consecutive identical captures (a window wider than one spinner tick). Spinner
# glyphs and elapsed clocks are normalised by `norm` before any shape comparison.
# Assertions prefer semantic invariants (a line present exactly once, a constant cursor
# row, an intact frame) over full snapshots.
#
# The rules every wait follows (the 2026-10-16 hardening; docs/TUI-VERIFY.md "Waiting"):
#
#   1. ONE wait, ONE event. A wait that two different failures can satisfy — or leave unsatisfied —
#      says nothing when it misses: wait for the submit (`wait_sent`), THEN the reply; for the
#      job's notice, THEN the turn it starts. A marker an earlier turn already printed is not an
#      event (`wait_all_more`).
#   2. Every miss prints the pane. A wait's `||` branch is `miss "<what did not happen>"`, which
#      fails AND shows the frame it gave up on — a red CI run is then read, not guessed at.
#   3. No `sleep` stands in for an event. A window that something must happen INSIDE (a key while
#      a stream runs, a notice while a call runs) is held open by the test — `hold@K:<tag>` on a
#      mock stream and `release <tag>`, a job that waits for a file the test creates — never by
#      the mock's clock racing the runner's. `sleep` is left for what IS time: the pace of the
#      input under test (a drag's step, a user's pause) and the window of a NEGATIVE claim
#      ("nothing moves for 1 s"), each sized against the cadence it would otherwise catch.
#   4. A count is read at rest, from a stated starting state. A count whose number depends on
#      which resize step the loop took together is measuring the runner.
#
# The runner (`tests/tmux.rs`) exports: TMUX_BIN, TMUX_SOCKET, IOTA_BIN, IOTA_PORT,
# SCEN_TMP. Each scenario sources this file, calls `start`, asserts with `ok`/`bad`, and
# ends with `finish` (exit 1 if anything failed).

set -u

: "${TMUX_BIN:=tmux}"
: "${TMUX_SOCKET:=iota-test-$$}"
: "${IOTA_BIN:?IOTA_BIN must point at the built iota binary}"
: "${IOTA_PORT:?IOTA_PORT must be the mock provider port}"
: "${SCEN_TMP:=/tmp/iota-tmux-$$}"

PASS=0
FAIL=0
WARTS=0
SCEN_HOME="$SCEN_TMP/home"
# Which tmux produced this run: a red CI leg must say which one it ran.
echo "tmux: $("$TMUX_BIN" -V 2>&1) ($TMUX_BIN)"

# tmux_at_least <major> <minor> — this tmux is that release or later (`tmux 3.4`, `tmux 3.7c`,
# `tmux next-3.8`). An assertion about something tmux itself changed between releases is made only
# on a tmux that has it, and says `SKIP:` with the release elsewhere (ubuntu-24.04 has 3.4).
tmux_at_least() {
    local v
    v="$("$TMUX_BIN" -V 2>/dev/null | sed -nE 's/^tmux (next-)?([0-9]+)\.([0-9]+).*/\2 \3/p')"
    [ -n "$v" ] || return 1
    # shellcheck disable=SC2086 # two words: major minor
    set -- "$1" "$2" $v
    [ "$3" -gt "$1" ] || { [ "$3" -eq "$1" ] && [ "$4" -ge "$2" ]; }
}

mkdir -p "$SCEN_HOME"

# ---------------------------------------------------------------- tmux plumbing

tm() { "$TMUX_BIN" -L "$TMUX_SOCKET" "$@"; }

cleanup() { tm kill-server >/dev/null 2>&1 || true; }
trap cleanup EXIT

# Visible grid, escapes stripped (so assertions read the glyphs the user sees).
cap() { tm capture-pane -pt s 2>/dev/null; }
# Every row a user can reach — the only proof that the conversation was kept whole (`_history`).
capall() { _history; }

# --- reading the conversation back ----------------------------------------------------------------
#
# The conversation lives on the alternate screen, which has no history: iota hands it over with its
# write-out key. Ctrl+O writes the rows no write-out has written yet into the main screen (the first
# part under a transcript mark) and stays there until the next key; the exit writes the rest. So the
# main screen's history holds every run's conversation once, in order — the mark lines aside — and
# the frame, which is never written out, is read off the live screen: the rows from its upper
# separator down.
TRANSCRIPT_MARK='┈┈┈┈ iota transcript ┈┈┈┈'
_alt_is() { [ "$(tm display-message -pt s '#{alternate_on}' 2>/dev/null)" = "$1" ]; }

# _history [capture-pane flags…] — every row a user can reach: the main screen and its history, the
# conversation written into it now while iota runs (and the next key back), followed by the live
# frame.
_history() {
    local live=0 frame="" top all
    if alive && ! pane_dead && _alt_is 1; then
        top="$(frame_top)"
        [ -n "$top" ] && frame="$(tm capture-pane -p "$@" -t s 2>/dev/null | sed -n "$top,\$p")"
        # Bounded generously: a dump that lands after the wait gave up would leave the app on the
        # main screen with no key coming to bring it back.
        key C-o
        _poll_until 300 _alt_is 0 && live=1
    fi
    all="$(tm capture-pane -p "$@" -t s -S - 2>/dev/null | LC_ALL=C grep -avF -- "$TRANSCRIPT_MARK")"
    if [ "$live" = 1 ]; then
        key C-o
        _poll_until 300 _alt_is 1
    fi
    # Printed only now, the way back taken: a reader that stops early (`grep -q`) closes the pipe,
    # and a SIGPIPE before the key above would leave the app on the main screen.
    printf '%s\n' "$all"
    [ -n "$frame" ] && printf '%s\n' "$frame"
    return 0
}

type_() { tm send-keys -t s -l "$1"; }
key() { tm send-keys -t s "$@"; }

# clear_screen — a shell pane's screen wiped from tmux's side (`send-keys -R`: the terminal reset,
# the rows scrolled into the history as `scroll-on-clear` has it), so a marker the last command
# printed cannot satisfy the next wait. Never a Ctrl+L typed at the shell: bash's readline clears on
# it, but dash (ubuntu's `sh`) has no line editing and keeps it as a literal form feed at the start
# of the next command line, where it is part of the first word (CI 43858638523:
# `^LIOTA_TEST_PANIC=__boom__: not found`, rc=127).
clear_screen() { tm send-keys -t s -R; }

# mouse <button> <col> <row> [M|m] [target] — one SGR (1006) mouse report, 1-based cells, as the
# terminal sends it: 0 left, 32 left drag, 64 wheel up, 65 wheel down; `M` press or motion, `m`
# release. Written straight into the pane's input (`send-keys -H`), so it is what the app reads —
# tmux's own mouse handling is not involved (scenario 47 goes through it).
mouse() {
    local hex
    hex="$(printf '\033[<%s;%s;%s%s' "$1" "$2" "$3" "${4:-M}" | od -An -tx1 | tr -s ' \n' ' ')"
    # shellcheck disable=SC2086 # one argument per byte
    tm send-keys -t "${5:-s}" -H $hex
}

# write_iota_config <provider> <model> — the pane's config file. The endpoint, the model and the
# agent a run names all live in `$SCEN_HOME/.iota.yaml` now: `-k`, `-u` and the positional
# provider name were retired with the agent-first surface, so a scenario points at the mock the
# way a user points at an endpoint.
# The wildcard beside the entry is what keeps `/model` offering the mock's own listing: the picker
# lists the agent's CANDIDATE SET, so an agent naming one model has one row (plus the combo's input
# row). Scenario 03 picks a second model out of that list. Keep the document free of backticks —
# the heredoc is unquoted (it interpolates $1/$2/$IOTA_PORT), so a backtick would run a command.
#
# A scenario whose subject IS the config (the candidate set behind /model) pre-sets $CONFIG_BODY
# and gets that document instead, with $IOTA_PORT expanded in it so it can point at the mock too.
write_iota_config() {
    if [ -n "${CONFIG_BODY:-}" ]; then
        printf '%s\n' "$CONFIG_BODY" >"$SCEN_HOME/.iota.yaml"
        return
    fi
    cat >"$SCEN_HOME/.iota.yaml" <<EOF
providers:
  mock: {type: $1, key: test, url: "http://127.0.0.1:$IOTA_PORT"}
models:
  m: mock:$2
agents:
  default: {model: m, choices: [m, "mock:*"]}
EOF
}

# iota_cmd <provider> <model> [extra iota args…] — the command line a pane runs, with its config
# written first. HOME is redirected into the scenario's temp dir so neither the session store nor
# the config ever touches the developer's own, and HERDR_ENV is unset so a suite run from inside a
# herdr pane (the tmux server inherits the runner's environment) never has the scenarios' iota
# report to the developer's own pane — the herdr host is pinned by tests/host over a mock socket.
# OSC7577_TOKEN likewise: a suite run from a terminal that offers the Program Resume Protocol would
# have every scenario's iota report a resume command; scenario 63 gives it back through $IOTA_ENV.
#
# $IOTA_ENV, when a scenario sets it, is more of `env`'s arguments for the pane (`-u NAME`,
# `NAME=value`): the mouse scenario puts its clipboard stub first on PATH that way.
iota_cmd() {
    local kind="$1" model="$2"
    shift 2
    write_iota_config "$kind" "$model"
    echo "env -u HERDR_ENV -u OSC7577_TOKEN ${IOTA_ENV:-} HOME=$SCEN_HOME $IOTA_BIN $*"
}

# _launch <cwd|""> <provider> <model> <width> <height> [extra iota args…] — a fresh private
# server running the real binary as the SESSION COMMAND. An empty <cwd> inherits the
# runner's directory (what scenarios 01-10 have always had); a non-empty one is passed to
# `new-session -c`, which is how a scenario that writes files (/export writes into cwd)
# keeps them inside its own scratch directory.
_launch() {
    local cwd="$1" kind="$2" model="$3" w="$4" h="$5"
    shift 5
    tm kill-server >/dev/null 2>&1 || true
    _poll_until 20 'server_gone'
    local cmd
    cmd="$(iota_cmd "$kind" "$model" "$@")"
    if [ -n "$cwd" ]; then
        tm new-session -d -s s -x "$w" -y "$h" -c "$cwd" "$cmd"
    else
        tm new-session -d -s s -x "$w" -y "$h" "$cmd"
    fi || {
        bad "tmux session start"
        return 1
    }
    # The first launch on a cold runner — a 360 MB debug binary, every scenario starting at
    # once — has taken longer than the 12 s `wait_vis` allows (CI 35690927078, the ubuntu leg:
    # scenario 19 was the first to start and nothing else failed). Startup gets 40 s, and a
    # miss prints what the pane showed instead, so the next one is diagnosable.
    _poll_until 400 _frame_up || {
        bad "startup composer never appeared"
        echo "---- pane at the miss ----"
        capall | tail -20
        echo "---- end of pane ----"
        return 1
    }
    return 0
}

# start [width] [height] [extra iota args…] — the openai mock, runner's cwd (scenarios 01-10).
start() {
    local w="${1:-80}" h="${2:-24}"
    shift 2 2>/dev/null || true
    _launch "" openai fake "$w" "$h" "$@"
}

# start_provider <provider> [width] [height] [extra iota args…] — like `start`, but the
# provider is chosen (`images` brings its own default model) and the pane's cwd is
# $SCEN_TMP, so anything the binary writes relative to cwd lands in the scratch directory.
start_provider() {
    local kind="${1:-openai}" w="${2:-80}" h="${3:-24}"
    shift 3 2>/dev/null || true
    local model=fake
    [ "$kind" = "images" ] && model=gpt-image-1
    _launch "$SCEN_TMP" "$kind" "$model" "$w" "$h" "$@"
}

# start_shell [width] [height] — a pane running a bare `bash` (no rc files, no line editor, no
# history file), cwd $SCEN_TMP.
#
# bash, not `sh`: a job stopped from outside (`kill -STOP`, scenario 62) leaves the terminal as it
# had it — raw, no echo — and the shell must read `fg` from it. bash puts back the modes it saved
# when a foreground job stops; dash (`sh` on Ubuntu) does not, reads a cooked line from a raw
# terminal, never sees the `fg` (Enter is a CR with ICRNL off), and the job stays stopped.
# `--noediting`: readline would write its own bracketed-paste switch (bash 5.1+), which the
# scenarios read as iota's. `exec`: tmux runs the command through `$SHELL -c`, and with a dash
# there `#{pane_pid}` would be the dash, not the bash whose jobs scenario 62 looks for.
#
# `start` launches the binary AS the session command, so a `pipe-pane` attached afterwards
# races the startup bytes (mode 1004, the first frame). A scenario that must observe those
# bytes starts a shell, attaches the pipe, and only then types the command.
start_shell() {
    local w="${1:-80}" h="${2:-24}"
    tm kill-server >/dev/null 2>&1 || true
    _poll_until 20 'server_gone'
    tm new-session -d -s s -x "$w" -y "$h" -c "$SCEN_TMP" "exec bash --norc --noprofile --noediting +o history" || {
        bad "tmux shell start"
        return 1
    }
    _poll_until 30 alive || {
        bad "the shell pane never came up"
        return 1
    }
    return 0
}

# ---------------------------------------------------------------- raw byte capture
#
# `capture-pane` hands back the RENDERED grid, so a control sequence the app writes for the
# terminal itself (OSC 9;4 progress, OSC 9 notify, mode 1004) is invisible to it. `pipe-pane`
# taps the pane's output BYTES instead, which is the only way to assert them.

RAW="$SCEN_TMP/raw.out"

# Starts (or restarts) the raw tap. Call it BEFORE the binary starts — see `start_shell`.
pipe_raw() {
    : >"$RAW"
    tm pipe-pane -t s -o "cat >> $RAW"
}

# raw_has <fixed string> — the bytes captured so far contain it (binary-safe).
raw_has() { LC_ALL=C grep -qaF -- "$1" "$RAW" 2>/dev/null; }
# raw_lacks / wait_raw — the polling twins of the two assertions a scenario makes.
raw_lacks() { ! raw_has "$1"; }
wait_raw() { _poll_until 120 raw_has "$1"; }

# check_raw <description> <fixed string> <yes|no> — present / absent in the raw capture.
check_raw() {
    if [ "$3" = "yes" ]; then
        if raw_has "$2"; then ok "$1"; else bad "$1: $(printf '%q' "$2") never appeared"; fi
    else
        if raw_has "$2"; then bad "$1: $(printf '%q' "$2") appeared"; else ok "$1"; fi
    fi
}

server_gone() { ! tm has-session -t s >/dev/null 2>&1; }
alive() { tm has-session -t s >/dev/null 2>&1; }
# The pane's command has exited and the pane was kept (`remain-on-exit on`, set by the scenario
# before the exit gesture): what the exit left on the screen and in the history can be read back.
pane_dead() { [ "$(tm display-message -pt s '#{pane_dead}' 2>/dev/null)" = "1" ]; }

# ---------------------------------------------------------------- polling

# _poll_until <tries> <predicate…> — 100 ms between tries.
_poll_until() {
    local tries="$1"
    shift
    local i=0
    while [ "$i" -lt "$tries" ]; do
        if "$@"; then return 0; fi
        sleep 0.1
        i=$((i + 1))
    done
    return 1
}

_vis_has() { cap | grep -qF -- "$1"; }
_all_has() { capall | grep -qF -- "$1"; }
_vis_lacks() { ! cap | grep -qF -- "$1"; }

# Pattern appears in the visible pane.
wait_vis() { _poll_until 120 _vis_has "$1"; }
# Pattern appears anywhere, scrollback included.
wait_all() { _poll_until 200 _all_has "$1"; }
# Pattern has left the visible pane.
wait_gone() { _poll_until 120 _vis_lacks "$1"; }

# wait_sent <fixed string> — the key that sent a draft has landed: the text is on screen ABOVE
# the frame's separator pair and no longer in the composer. A `wait_vis` for text the user typed
# is satisfied by the draft itself, before Enter is read — scenario 26 D resized a pane whose
# frame still held the startup banner in 3 of ~100 loaded runs that way (2026-09-28).
_sent() {
    local s t
    s="$(cap)"
    t="$(frame_top "$s")"
    [ -n "$t" ] && printf '%s\n' "$s" | head -n "$((t - 1))" | grep -qF -- "$1" && ! composer_block "$s" | grep -qF -- "$1"
}
wait_sent() { _poll_until 120 _sent "$1"; }

# wait_all_more <fixed string> <count> — the history holds MORE than <count> copies.
#
# A scenario's SECOND turn over the same document cannot `wait_all` for the same marker:
# the first turn left it in the scrollback, so that wait is over before the turn has even
# started, and the assertions that follow read the first turn's rows back (CI 34870469581,
# scenario 16's control run). Count the copies before the turn, then wait for one more.
_all_count_gt() { [ "$(count_all "$1")" -gt "$2" ]; }
wait_all_more() { _poll_until 200 _all_count_gt "$1" "$2"; }

# Three consecutive identical visible captures = the frame has stopped moving. The spinner
# animates while the app is busy (one frame per `SPINNER_TICK`, 120 ms), so a successful
# settle also proves the turn is over — PROVIDED the captures span more than one tick. Two
# captures 120 ms apart did not: the tick is "at least 120 ms", and on a runner where it lands
# a few ms late both captures see the same frame and a turn in progress is called settled
# (CI 34870469581, the macos leg). Three captures span 240 ms plus two round-trips, so a
# spinner that holds still across them is one that has stopped, not one that is late.
settle() {
    local prev="__none__" cur same=0 i=0
    while [ "$i" -lt 100 ]; do
        cur="$(cap)"
        if [ "$cur" = "$prev" ]; then
            same=$((same + 1))
            [ "$same" -ge 2 ] && return 0
        else
            same=0
        fi
        prev="$cur"
        sleep 0.12
        i=$((i + 1))
    done
    return 1
}

# ---------------------------------------------------------------- measurement

# Normalises the two live cells (spinner frame, elapsed clock) so a shape can be compared.
#
# The spinner frames are an ALTERNATION, never a bracket expression: a class of multi-byte
# characters means what it says only in a UTF-8 locale, and in the C locale `sed` reads it as
# a set of single BYTES — every `\xe2` in the row is then a match, so `⠋` became `***` and the
# `⎿` beside it lost its own lead byte (CI 34777246950, the macos leg: `LC_ALL=C.UTF-8` is
# not a locale macOS has, so its tools silently fall back to C). Spelled this way the helper
# compares the same bytes in any locale.
norm() {
    sed -E \
        -e 's/⠋|⠙|⠹|⠸|⠼|⠴|⠦|⠧|⠇|⠏/*/g' \
        -e 's/<1s/Ts/g' \
        -e 's/[0-9]+m[0-9]+s/Ts/g' \
        -e 's/[0-9]+\.[0-9]s/Ts/g' \
        -e 's/[0-9]+s/Ts/g' \
        -e 's/[0-9][0-9.]*[km]? tokens/N tokens/g'
}

# 1-based row of the first line matching a fixed string in the visible pane ("" if none).
row_of() { cap | grep -nF -- "$1" | head -1 | cut -d: -f1; }

# Occurrences of a fixed string across the visible pane / the whole history.
count_vis() { cap | grep -cF -- "$1" | tr -d ' '; }
count_all() { capall | grep -cF -- "$1" | tr -d ' '; }
# Rows of the whole history holding $2 directly under a row holding $1 (a block's next row).
count_after() { capall | grep -A1 -F -- "$1" | grep -cF -- "$2" | tr -d ' '; }

# --- the frame window --------------------------------------------------------------
#
# Every frame assertion works inside the LAST pair of separator rows, never on the whole
# pane: the composer has no glyph of its own (its text starts at column 0), so what it holds
# is only told from the conversation by where it is, and a resize can strand a stale separator
# of the old width above the live frame. The pair is the only unambiguous anchor.
#
# A helper that reads the pair AND the rows between it reads them off ONE capture (`_snap`):
# the frame moves under a running turn — every streamed line scrolls the screen up and inserts
# itself back above the frame, a recalled draft repaints the frame from an erase-to-end — and
# `capture-pane` shows those repaints half-done (tmux 3.7c does not hold a capture for an open
# DEC 2026 update). Separators from one capture and rows from the next read the wrong window
# (CI 37031410245, the macos-14 leg: 0 for a composer row the pane showed).

# _snap [capture] — the capture given, or a fresh one.
_snap() { if [ "$#" -gt 0 ]; then printf '%s\n' "$1"; else cap; fi; }

frame_top() { _snap "$@" | grep -n '^───' | tail -2 | head -1 | cut -d: -f1; }
frame_bot() { _snap "$@" | grep -n '^───' | tail -1 | cut -d: -f1; }

# _composer_at <capture> <top> <bot> — the 1-based pane row of the composer's first row. Between
# the separators an open completion list comes first (its `▸ ` / `  ` rows), then one blank gap
# row, the composer under it; blank rows are skipped like list rows. The list is open only on a line
# that starts with `/`, and no list row does, so the composer starts at the first `/` row when every
# row above it is the list's.
# Assumes, with no list open, that the composer's first row is neither blank nor indented by two
# spaces while a LATER row starts with `/` (such a draft would be read as list rows above a
# composer starting at that later row); no scenario types one.
_composer_at() {
    printf '%s\n' "$1" | awk -v t="$2" -v b="$3" '
        NR <= t || NR >= b { next }
        /^\// { print NR; exit }
        /^[[:space:]]*$/ || /^▸ / || /^  / { next }
        { print t + 1; exit }
        END { }' | head -1 | grep . || echo $(($2 + 1))
}

# Everything between the separators under the completion list: the composer rows.
composer_block() {
    local s t b c
    s="$(_snap "$@")"
    t="$(frame_top "$s")"
    b="$(frame_bot "$s")"
    if [ -n "$t" ] && [ -n "$b" ] && [ "$b" -gt "$t" ]; then
        c="$(_composer_at "$s" "$t" "$b")"
        printf '%s\n' "$s" | sed -n "${c},$((b - 1))p"
    fi
}

# Whether the frame is up: a separator pair with the composer between it.
_frame_up() {
    local s t b
    s="$(cap)"
    t="$(frame_top "$s")"
    b="$(frame_bot "$s")"
    [ -n "$t" ] && [ -n "$b" ] && [ "$b" -gt "$t" ]
}
# The frame came up — what `wait_vis` on a prompt glyph was, for a composer that has none.
wait_frame() { _poll_until 120 _frame_up; }

# 1-based pane row of the composer's first row.
composer_row() {
    local s t b
    s="$(cap)"
    t="$(frame_top "$s")"
    b="$(frame_bot "$s")"
    if [ -n "$t" ] && [ -n "$b" ] && [ "$b" -gt $((t + 1)) ]; then _composer_at "$s" "$t" "$b"; fi
}

# composer_line <n> [capture] — the composer's <n>th row, trailing blanks dropped.
composer_line() {
    local n="$1"
    shift
    composer_block "$@" | sed -n "${n}p" | sed 's/ *$//'
}

# The composer's row count.
composer_rows() { composer_block "$@" | wc -l | tr -d ' '; }

# wait_draft <fixed string> / wait_draft_gone <fixed string> — the composer holds / no longer
# holds the text (a `wait_vis` would also see it in the conversation).
_draft_has() { composer_block | grep -qF -- "$1"; }
_draft_lacks() { ! _draft_has "$1"; }
wait_draft() { _poll_until 120 _draft_has "$1"; }
wait_draft_gone() { _poll_until 120 _draft_lacks "$1"; }

# count_composer <fixed string> [capture]
count_composer() {
    local f="$1"
    shift
    composer_block "$@" | grep -cF -- "$f" | tr -d ' '
}

# wait_composer <fixed string> <count> — polls until the frame window holds <count> copies and
# prints the last count read, for `check` to judge. One capture can land inside a repaint even
# when it is self-consistent, so a frame assertion made while a turn is still streaming polls
# for its outcome the way `wait_vis` does; one made after `settle` reads a still frame and
# needs no poll. Bounded like `wait_vis` (12 s): a composer that never gets there still fails.
wait_composer() {
    local n i=0
    while :; do
        n="$(count_composer "$1")"
        [ "$n" = "$2" ] || [ "$i" -ge 120 ] && break
        sleep 0.1
        i=$((i + 1))
    done
    echo "$n"
}

# The frame's bottom zone: the row directly under the LOWER separator (the status line or a
# surface's first row).
bottom_zone() {
    local s bot
    s="$(_snap "$@")"
    bot="$(frame_bot "$s")"
    [ -n "$bot" ] && printf '%s\n' "$s" | sed -n "$((bot + 1))p"
}

# The frame's notice row: the spacer, the row over the UPPER separator and the queue's rows (`» …`,
# `  … +N more`) — blank, or a transient notice centered on it.
notice_row() {
    local s t
    s="$(_snap "$@")"
    t="$(frame_top "$s")"
    [ -n "$t" ] || return 0
    printf '%s\n' "$s" | sed -n "1,$((t - 1))p" | awk '{ r[NR] = $0 } END {
        for (i = NR; i > 0 && (r[i] ~ /^» / || r[i] ~ /^  … \+[0-9]+ more/); i--) {}
        if (i > 0) print r[i] }'
}

# The completion list: the rows under the UPPER separator (the list area's top edge) and above the
# composer, the blank gap row over the composer left out.
list_block() {
    local s t b c
    s="$(_snap "$@")"
    t="$(frame_top "$s")"
    b="$(frame_bot "$s")"
    [ -n "$t" ] && [ -n "$b" ] && [ "$b" -gt "$t" ] || return 0
    c="$(_composer_at "$s" "$t" "$b")"
    [ "$c" -gt $((t + 1)) ] && printf '%s\n' "$s" | sed -n "$((t + 1)),$((c - 1))p" | grep -v '^[[:space:]]*$'
}

# count_list <item label> [capture] — the list's items with that label (highlighted or not), the
# label alone or followed by the gap before its description.
count_list() {
    local f="$1"
    shift
    list_block "$@" | grep -cE -- "^(▸ |  )$f(  |\$)" | tr -d ' '
}

# The status row's MODEL segment alone — everything before the first " · " joiner.
#
# With token accounting (WP53) the row grows the context/token segments beside the model
# for a usage-reporting provider, so an assertion that is about the model surviving a resize, a
# chunked insert or a /model swap must not also be an assertion about the context figure.
# The token half has its own pin in 01-startup.sh.
status_model() { bottom_zone | sed 's/ · .*$//'; }

# row_width <row> [capture] — display columns of a separator row (grep -o counts runes, not bytes).
row_width() {
    local r="$1"
    shift
    _snap "$@" | sed -n "${r}p" | grep -o '─' | wc -l | tr -d ' '
}
sep_width() { row_width "$(frame_bot)"; }

# Distinct matches of an extended pattern across the whole history.
uniq_all() { capall | grep -oE -- "$1" | sort -u | wc -l | tr -d ' '; }
# Matches of an extended pattern that occur more than once (empty = contiguous history).
dupes_all() { capall | grep -oE -- "$1" | sort | uniq -c | awk '$1 > 1 { print $2 }'; }

# The real terminal cursor, as tmux sees it.
cursor_xy() { tm display-message -pt s '#{cursor_x} #{cursor_y}'; }

# The pane's title, as tmux keeps it (OSC 0/2 set it; CSI 22/23 t push and pop it).
pane_title() { tm display-message -pt s '#{pane_title}'; }
pane_title_is() { [ "$(pane_title)" = "$1" ]; }

# raw_offset <fixed string> — byte offset of the FIRST occurrence in the raw capture ("" if none):
# how a scenario proves one control sequence left the process before another.
raw_offset() { LC_ALL=C grep -aboF -- "$1" "$RAW" 2>/dev/null | head -1 | cut -d: -f1; }

# emu_width <text> — the display columns <text> occupies as THIS tmux counts them.
#
# `capture-pane` hands back glyphs, not cells, so a row that the app padded to its ruler's idea
# of a width cannot be measured off the capture. The emulator's own opinion is the cursor: the
# text is typed into a scratch session running `cat`, the tty echoes it, tmux renders the echo
# and `#{cursor_x}` says where its ruler left the cursor. Enter then hands the line to `cat` and
# parks the cursor back at column 0 for the next measurement. The scratch pane is 400 columns
# wide so nothing wraps, and lives on the scenario's own private server.
emu_width() {
    if ! tm has-session -t meas >/dev/null 2>&1; then
        tm new-session -d -s meas -x 400 -y 4 cat
        _poll_until 30 tm has-session -t meas
    fi
    _poll_until 30 _meas_at 0
    tm send-keys -t meas -l "$1"
    local prev="" cur="" i=0
    while [ "$i" -lt 30 ]; do
        cur="$(tm display-message -pt meas '#{cursor_x}')"
        if [ "$cur" = "$prev" ] && [ "$cur" != "0" ]; then break; fi
        prev="$cur"
        sleep 0.05
        i=$((i + 1))
    done
    tm send-keys -t meas Enter
    echo "$cur"
}
_meas_at() { [ "$(tm display-message -pt meas '#{cursor_x}')" = "$1" ]; }

# view_rows — the conversation's viewport as the live screen shows it: every row above the frame's
# upper separator. A row committed (or a stream still running) changes it; the frame's own rows — a
# clock, a spinner — do not. With a preview open its rows sit above the separator too, so a reading
# that must exclude them cuts the capture itself (scenario 02).
view_rows() {
    local s t
    s="$(cap)"
    t="$(frame_top "$s")"
    [ -n "$t" ] && printf '%s\n' "$s" | head -n "$((t - 1))"
}

# check_view_read <label> <reading> — a `view_rows` reading that compares as equal must have read
# something: with no separator found it is empty, and "" = "" would pass any comparison.
check_view_read() {
    if printf '%s' "$2" | grep -q '[^[:space:]]'; then
        ok "$1: the viewport was read"
    else
        bad "$1: the viewport could not be read (no frame separator, or nothing above it)"
        dump_pane
    fi
}

# ---------------------------------------------------------------- red foreground
#
# Whether a row is painted RED, read off `capture-pane -e`, which re-encodes every attribute as
# SGR: the `✗` error block's SGR 31 (styles.rs `red`) comes back as palette index 1, `38;5;1`.
#
# The SGR parameters are WALKED, not pattern-matched: a regex with an optional parameter prefix
# (`([0-9;]*;)?(31|91|38;5;1|38;5;9)m`, 22-retry.sh until 2026-10-13) swallows the `38;5;` of an
# extended colour and reads its palette index as a basic SGR — so `38;5;31` (a blue) and `38;5;91`
# were "red". Here `38`/`48` consume their own arguments (`5;n` or `2;r;g;b`, or one colon-joined
# parameter), and a foreground is red when it is basic 31/91 or palette 1/9. A red BACKGROUND is
# not a red foreground. A truecolour red is not recognised: tmux never writes one for SGR 31.
#
# Colon-separated parameters are read by their ANSI meaning, the same as the semicolon form:
# `38:5:1` and `38:5:9` ARE red (palette 1/9 spelled the other legal way), `38:5:31` and `38:5:91`
# are not. tmux writes only the semicolon form; the colon form is accepted for completeness, and
# `check_red_detector` pins both verdicts.

# sgr_red_rows — stdin is `capture-pane -e` text; prints how many LINES carry at least one SGR that
# sets a red foreground. Lines, not cells: a whole red row counts once.
sgr_red_rows() {
    LC_ALL=C awk -v esc="$(printf '\033')" '
    BEGIN { re = esc "\\[[0-9;:]*m" }
    {
        line = $0; red = 0
        while (match(line, re)) {
            p = substr(line, RSTART + 2, RLENGTH - 3)
            line = substr(line, RSTART + RLENGTH)
            n = split(p, a, ";")
            for (i = 1; i <= n; i++) {
                v = a[i]
                if (index(v, ":") > 0) {
                    # One colon-joined extended colour (`38:5:1`, `38:2::r:g:b`).
                    m = split(v, c, ":")
                    if (c[1] == "38" && c[2] == "5" && (c[3] == "1" || c[3] == "9")) red = 1
                    continue
                }
                if (v == "38" || v == "48") {
                    if (a[i + 1] == "5") {
                        if (v == "38" && (a[i + 2] == "1" || a[i + 2] == "9")) red = 1
                        i += 2
                    } else if (a[i + 1] == "2") {
                        i += 4
                    }
                    continue
                }
                if (v == "31" || v == "91") red = 1
            }
        }
        if (red) rows++
    }
    END { print rows + 0 }'
}

# red_rows — rows of the pane and its scrollback painted red. red_rows_with <fixed> — of those, the
# rows that also carry <fixed>.
red_rows() { _history -e | sgr_red_rows; }
red_rows_with() { _history -e | LC_ALL=C grep -aF -- "$1" | sgr_red_rows; }

# check_red_detector — the detector judged on known bytes BEFORE a scenario trusts it: every red
# spelling reads 1, and every look-alike — an extended colour whose index ends in 31/91, palette 1 as
# a background, plain green, a reset — reads 0. Each verdict is one PASS/FAIL line.
check_red_detector() {
    local e sgr
    e="$(printf '\033')"
    for sgr in '31' '91' '38;5;1' '38;5;9' '1;31' '0;38;5;1' '2;38;5;9' '38:5:1' '38:5:9'; do
        check "red detector: ESC[${sgr}m is red" "$(printf '%s[%smx%s[0m\n' "$e" "$sgr" "$e" | sgr_red_rows)" 1
    done
    for sgr in '38;5;31' '38;5;91' '38;5;131' '48;5;1' '48;5;9' '32' '39' '0' '38;2;1;31;91' '38:5:31' '38:5:91'; do
        check "red detector: ESC[${sgr}m is not red" "$(printf '%s[%smx%s[0m\n' "$e" "$sgr" "$e" | sgr_red_rows)" 0
    done
    check "red detector: counts rows, not SGRs" "$(printf '%s[31ma%s[31mb\nplain\n%s[38;5;1mc\n' "$e" "$e" "$e" | sgr_red_rows)" 2
}

# ---------------------------------------------------------------- reporting

ok() {
    echo "PASS: $1"
    PASS=$((PASS + 1))
}
bad() {
    echo "FAIL: $1"
    FAIL=$((FAIL + 1))
}
wart() {
    echo "WART: $1"
    WARTS=$((WARTS + 1))
}

# check <description> <actual> <expected>
check() {
    if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1: got '$2', want '$3'"; fi
}

# check_once <description> <fixed string> — present in history exactly once.
check_once() { check "$1" "$(count_all "$2")" 1; }

# The visible pane, numbered — printed under a failed measurement so a red run shows WHAT
# the helpers could not read instead of an empty value.
#
# dump_pane [capture] — the capture given (the one a judgement was made on), or a fresh one.
dump_pane() {
    echo "    ---- pane (visible, numbered) ----"
    _snap "$@" | nl -ba | sed 's/^/    /'
    echo "    ---- end of pane ----"
}

# miss <what did not happen> — the `||` branch of every wait (rule 2 in the header): a FAIL line,
# then the frame the wait gave up on — the visible pane numbered, the history rows just above it,
# and whether the app is still there. One wait for a reply printed nothing on CI 38759202470 and
# left a submit that never happened indistinguishable from a reply that never came.
miss() {
    local s
    s="$(cap)"
    bad "$1"
    echo "    ---- at the miss: app $(if ! alive; then echo 'server gone'; elif pane_dead; then echo 'exited'; else echo 'running'; fi), main-screen history $(tm display-message -pt s '#{history_size}' 2>/dev/null) rows ----"
    tm capture-pane -pt s -S -12 -E -1 2>/dev/null | sed 's/^/    ^ /'
    dump_pane "$s"
}

# release <tag> — lets the mock's `stream … hold@K:<tag>` past its hold (mock.rs). The window the
# hold keeps open is the test's to end, not the mock's clock's: a step that must land mid-stream
# lands there however slow the runner is. A tag is released for good, so name it per use.
release() {
    curl -s -o /dev/null --max-time 5 "http://127.0.0.1:$IOTA_PORT/release/$1" || bad "the mock did not take the release of $1"
}

# shot <label> — prints the visible pane under a header when IOTA_TMUX_FRAMES is set: the frames a
# report quotes, taken at the moment a scenario judged them. Silent otherwise, so CI logs stay short.
shot() {
    [ -n "${IOTA_TMUX_FRAMES:-}" ] || return 0
    echo "    ==== frame: $1 ===="
    cap | sed 's/^/    | /'
    echo "    ==== end of frame ===="
}

# check_measured <label> <value> <expected> — `check`, but a value the helpers could not
# measure (an empty string: a marker row not found) fails as such, with the pane.
check_measured() {
    if [ -z "$2" ]; then
        bad "$1: NOT MEASURED — a marker row the measurement needs is not in the pane"
        dump_pane
        return
    fi
    check "$1" "$2" "$3"
}

# _frame_holds <capture> <width> — the whole invariant below, judged on that one capture.
_frame_holds() {
    local t b
    t="$(frame_top "$1")"
    b="$(frame_bot "$1")"
    [ -n "$t" ] && [ -n "$b" ] && [ "$b" -gt "$t" ] \
        && [ "$(row_width "$t" "$1")" = "$2" ] && [ "$(row_width "$b" "$1")" = "$2" ] \
        && [ "$(composer_rows "$1")" = 1 ] \
        && [ -n "$(bottom_zone "$1")" ]
}

# The standard frame invariant: a separator pair at the terminal's width, exactly one
# composer row between them, and an occupied bottom zone.
#
# Every part is read off ONE capture, and the verdict is the last capture's. Read part by part
# (a capture per helper, seven of them), the separators came from before a repaint and the
# composer row and bottom zone from after it — a window the pane never showed — and a scenario
# that asserts the frame while a turn still streams (28's queued item) reads exactly that.
# So the invariant is polled as a whole, a fresh capture per try, until one capture holds all
# of it; a frame that never gets there fails on the last capture, and the pane printed under
# the failure is that capture, the one the verdict was made on.
check_frame_intact() {
    local label="$1" width="$2" s t b f0="$FAIL" i=0
    # A resize is applied once the terminal has been quiet for 50 ms and repaints every cell; the
    # 6 s bound is a slow runner's slack for the outcome, not a mid-flight geometry.
    while :; do
        s="$(cap)"
        _frame_holds "$s" "$width" || [ "$i" -ge 60 ] && break
        sleep 0.1
        i=$((i + 1))
    done
    t="$(frame_top "$s")"
    b="$(frame_bot "$s")"
    if [ -z "$t" ] || [ -z "$b" ] || [ "$b" -le "$t" ]; then
        bad "$label: the frame's separator pair is missing (top=$t bottom=$b)"
        dump_pane "$s"
        return
    fi
    check "$label: top separator spans the terminal" "$(row_width "$t" "$s")" "$width"
    check "$label: bottom separator spans the terminal" "$(row_width "$b" "$s")" "$width"
    check "$label: exactly one composer row between them" "$(composer_rows "$s")" 1
    if [ -n "$(bottom_zone "$s")" ]; then
        ok "$label: the bottom zone is occupied (row $((b + 1)))"
    else
        bad "$label: the bottom zone is empty"
    fi
    # A pair that is there but wrong (a separator short, a second composer row) is as much a
    # broken frame as a missing one: the red run shows the pane (CI 36305402235 printed only
    # "got '68'" for one leg, and nothing said where the missing columns had gone).
    [ "$FAIL" -gt "$f0" ] && dump_pane "$s"
    return 0
}

finish() {
    echo
    echo "---- $(basename "$0"): PASS=$PASS FAIL=$FAIL WARTS=$WARTS"
    [ "$FAIL" -eq 0 ] || exit 1
    exit 0
}

# ---------------------------------------------------------------- session fixtures

# write_session <id> <rounds> <tail_body_lines> — synthesises a session bundle in
# $SCEN_HOME/.iota/sessions/<id> (chat/session.go bundle layout: meta.json +
# messages.jsonl): a v2 bundle on the `mock` provider the pane's config defines (a v2 meta
# names its provider; the endpoint's URL is the config's). The LAST three rounds — the resume echo window,
# `RESUME_ECHO_ROUNDS` — carry `tail_body_lines` body lines each so the echo overflows the screen.
write_session() {
    local id="$1" rounds="$2" tail_lines="$3"
    local dir="$SCEN_HOME/.iota/sessions/$id"
    mkdir -p "$dir"
    local now
    now="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    : >"$dir/messages.jsonl"
    local n=0
    while [ "$n" -lt "$rounds" ]; do
        local tag
        tag="$(printf 'r%02d' "$n")"
        printf '{"role":"user","content":"%s question"}\n' "$tag" >>"$dir/messages.jsonl"
        if [ "$n" -ge $((rounds - 3)) ]; then
            local body="" i=0
            while [ "$i" -lt "$tail_lines" ]; do
                body="$body$tag body line $(printf '%02d' "$i")\\n\\n"
                i=$((i + 1))
            done
            printf '{"role":"assistant","content":"%s"}\n' "$body" >>"$dir/messages.jsonl"
        else
            printf '{"role":"assistant","content":"%s answer"}\n' "$tag" >>"$dir/messages.jsonl"
        fi
        n=$((n + 1))
    done
    cat >"$dir/meta.json" <<EOF
{
  "v": 2,
  "id": "$id",
  "created_at": "$now",
  "updated_at": "$now",
  "provider": "mock",
  "model": "fake",
  "context_window": 128000,
  "cwd": "$SCEN_TMP",
  "title": "resume fixture",
  "message_count": $((rounds * 2))
}
EOF
}
