#!/usr/bin/env bash
# L4 scenario 66 — the files a model hands over (`send_user_file`, X-127).
#
#   A. one call with an HTML file, a picture and a path that is not there: one block — the header, the
#      caption, the card (a `file://` hyperlink), the picture in half blocks over its caption, the refusal;
#   B. the picture's file deleted, `iota resume`: the same block, the picture out of the session's bundle
#      and no longer a link, the card still one.
# shellcheck source=../lib.sh
. "${TMUX_LIB:?}"

cp "$(dirname "$TMUX_LIB")/../fixtures/images/noise-144x36.png" "$SCEN_TMP/chart.png"
printf '<p>hi</p>' >"$SCEN_TMP/report.html"

# block — the block's rows on screen, from the header to the refusal.
block() { cap | sed -n '/^\[send_user_file\]/,/Not shown/p'; }
# link_to <file> — how many rows on screen carry a hyperlink to <file>.
link_to() { tm capture-pane -pe -t s | grep -c "]8;[^;]*;file://[^ ]*/$1" | tr -d ' '; }

# check_block <what> — the rows of the block, whichever run drew them.
check_block() {
    check "$1: the header counts the files shown" "$(block | sed -n 1p)" "[send_user_file] 2 files"
    check "$1: the caption" "$(block | sed -n 2p)" "  Q3 so far"
    check "$1: the card" "$(block | sed -n 3p)" "  📎 report.html · text/html · 9 B"
    check "$1: the picture's nine rows" "$(block | sed -n 4,12p | grep -c '^  ▀' | tr -d ' ')" 9
    check "$1: the picture's caption" "$(block | sed -n 13p)" "  🖼 chart.png"
    check "$1: the refusal" "$(block | sed -n 14p)" "  Not shown: nope.txt: file does not exist"
    check "$1: the card is a link" "$(link_to report.html)" 1
}

# --- A. live ---------------------------------------------------------------------------------------
start_provider openai 160 40 || finish
settle || miss "startup never settled"
type_ 'call:send_user_file {"files":["report.html","chart.png","nope.txt"],"caption":"Q3 so far"}'
key Enter
wait_vis 'ran: ' || miss "the turn never went on after the call"
settle || miss "the frame never settled after the reply"
check_block "live"
check "live: the picture's caption is a link" "$(link_to chart.png)" 1
check_frame_intact "after the block" 160

# --- B. resumed --------------------------------------------------------------------------------------
session="$(find "$SCEN_HOME/.iota/sessions" -name meta.json | head -1)"
key C-d
_exited() { server_gone || pane_dead; }
_poll_until 100 _exited || miss "Ctrl+D did not end the run"
rm "$SCEN_TMP/chart.png"
start_provider openai 160 40 resume "$(basename "$(dirname "$session")")" || finish
wait_vis 'Not shown' || miss "the resumed block never came"
settle || miss "the resumed run never settled"
check_block "resumed"
check "resumed: a picture whose file is gone is no link" "$(link_to chart.png)" 0

finish
