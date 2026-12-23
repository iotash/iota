#!/usr/bin/env bash
# L4 scenario 65 — markdown links as real hyperlinks (link-hyperlinks). The `links` reply at 60
# columns: a web link, a link of wide characters that wraps, a `file:` link.
#
#   A. the pane received OSC 8 around the text of each link, on both rows of the wrapped one, and
#      tmux passes it on to the terminal a client runs in (a second, outer server's pane) under
#      `terminal-features ',*:hyperlinks'`; still so after the rows scrolled;
#   B. a double-click copies the word, a drag its text, a click and a right-click on the `file:`
#      link do nothing — and no browser was started by any of them;
#   C. a click opens the link: `$BROWSER` (a stub) gets the URL as one argument, `&` and all;
#   D. a right-click copies the whole URL and the notice row says `copied https://…`;
#   E. `mouse: false`: no reporting is asked for, the hyperlinks are still written;
#   F. `NO_COLOR`: no hyperlink is written, the address is shown.
#   G. `FORCE_HYPERLINK=1`: the web links show their text alone, still hyperlinks a right-click
#      copies, the `file:` link keeps its address; the write-out (Ctrl+O) and a resumed session the
#      same. (A to F are the default in tmux: `text (url)`, whatever terminal the suite runs in.)
#   H. `link_urls: always` with `FORCE_HYPERLINK=1`: the address is back.
# shellcheck source=../lib.sh
. "${TMUX_LIB:?}"

OUT_SOCKET="$TMUX_SOCKET-outer"
tmo() { "$TMUX_BIN" -L "$OUT_SOCKET" "$@"; }
cleanup_outer() { tmo kill-server >/dev/null 2>&1 || true; cleanup; }
trap cleanup_outer EXIT

CLIP="$SCEN_TMP/clip"
OPENED="$SCEN_TMP/opened"
: >"$OPENED"
mkdir -p "$SCEN_TMP/bin"
for tool in pbcopy wl-copy; do
    printf '#!/bin/sh\ncat > "%s"\n' "$CLIP" >"$SCEN_TMP/bin/$tool"
done
printf '#!/bin/sh\nprintf "%%s|%%s\\n" "$#" "$1" >>"%s"\n' "$OPENED" >"$SCEN_TMP/bin/browser"
chmod +x "$SCEN_TMP"/bin/*
BASE_ENV="-u FORCE_HYPERLINK -u SSH_CONNECTION -u SSH_TTY -u SSH_CLIENT PATH=$SCEN_TMP/bin:$PATH BROWSER=$SCEN_TMP/bin/browser"
IOTA_ENV="$BASE_ENV"

DOCS='https://example.com/docs?a=1&b=2'
CJK='https://example.com/cjk'
ESC="$(printf '\033')"

# linked <url> — reads a screen with escapes and prints the text under that hyperlink, a line per row.
linked() {
    awk -v url="$1" -v esc="$ESC" '{
        out = ""; on = 0; rest = $0
        while (match(rest, esc "\\]8;[^;]*;[^" esc "]*" esc "\\\\")) {
            if (on) out = out substr(rest, 1, RSTART - 1)
            seq = substr(rest, RSTART, RLENGTH); rest = substr(rest, RSTART + RLENGTH)
            sub(esc "\\]8;[^;]*;", "", seq); on = (seq == url esc "\\")
        }
        if (on) out = out rest
        gsub(esc "\\[[0-9;:]*m", "", out)
        if (out != "") print out
    }'
}
# rows_e <tm|tmo> <session> — its screen with escapes, each row captured on its own: in one capture
# tmux (3.8a) leaves out a link that goes on from a full row, closed at that row's end, on the next.
rows_e() {
    local y args=()
    for y in $(seq 0 29); do args+=(capture-pane -pe -S "$y" -E "$y" -t "$2" ";"); done
    "$1" "${args[@]}" 2>/dev/null
}
pane_e() { rows_e tm s; }
term_e() { rows_e tmo m; }

# gesture <button col row M|m>… — several mouse reports in ONE write, so the time between them is
# not the runner's: a double-click is one however slow the machine.
gesture() {
    local all="" hex
    while [ "$#" -ge 4 ]; do
        all="$all$(printf '\033[<%s;%s;%s%s' "$1" "$2" "$3" "$4")"
        shift 4
    done
    hex="$(printf '%s' "$all" | od -An -tx1 | tr -s ' \n' ' ')"
    # shellcheck disable=SC2086 # one argument per byte
    tm send-keys -t s -H $hex
}

ask() {
    type_ 'links'
    key Enter
    wait_vis 'LINKEND' || miss "the reply never completed"
    settle || miss "the frame never settled after the reply"
}

start 60 30 || finish
tm set-option -g status off
tm set-option -as terminal-features ',*:hyperlinks'
tmo kill-server >/dev/null 2>&1 || true
tmo -f /dev/null new-session -d -s m -x 60 -y 30 "$TMUX_BIN -L $TMUX_SOCKET attach -t s"
tmo set-option -g status off
_attached() { [ "$(tm list-clients 2>/dev/null | wc -l | tr -d ' ')" -ge 1 ]; }
_poll_until 50 _attached || miss "the outer pane never attached"
settle || miss "startup never settled"
ask

# --- A. OSC 8 ------------------------------------------------------------------------------------
if _vis_has "See the docs ($DOCS) now."; then ok "the visible text is the text and the URL"; else bad "the visible text changed"; dump_pane; fi
check "the pane has the link on its text alone" "$(pane_e | linked "$DOCS")" "the docs"
cjk="$(pane_e | linked "$CJK")"
check "the wrapped link is on two rows" "$(printf '%s\n' "$cjk" | wc -l | tr -d ' ')" 2
check "…and covers its text, no more" "$(printf '%s' "$cjk" | tr -d '\n')" "这个链接的文字很长所以它会在一行的末尾折断然后再到下一行去继续"
check "a file link is a hyperlink too" "$(pane_e | linked 'file:///tmp/notes.txt')" "notes"
_term_has() { [ "$(term_e | linked "$DOCS")" = "the docs" ]; }
_poll_until 50 _term_has || true
check "the client's terminal got the link" "$(term_e | linked "$DOCS")" "the docs"
check "…and the wrapped one" "$(term_e | linked "$CJK")" "$cjk"
r0="$(row_of 'See the docs')"
type_ 'stream 12 2'
key Enter
wait_vis 'l#11 line' || miss "the stream never ended"
settle || miss "the stream never settled"
row="$(row_of 'See the docs')"
if [ -n "$row" ] && [ "$row" -lt "$r0" ]; then ok "the link scrolled up ($r0 → $row)"; else bad "the link did not scroll ($r0 → $row)"; dump_pane; fi
check "a scrolled link is still on its text alone" "$(pane_e | linked "$DOCS")" "the docs"
check "…and the rows that came have none" "$(pane_e | grep 'l#' | grep -c ']8;;[^'"$ESC"']' | tr -d ' ')" 0

# --- B. what does not open -------------------------------------------------------------------------
# `See the docs`: columns 5-12 are the link, 9-12 its second word.
gesture 0 10 "$row" M 0 10 "$row" m 0 10 "$row" M 0 10 "$row" m
_clip_is() { [ "$(cat "$CLIP" 2>/dev/null)" = "$1" ]; }
_poll_until 100 _clip_is docs || miss "the double-click never copied its word"
check "a double-click copies the word" "$(cat "$CLIP" 2>/dev/null)" docs
gesture 0 5 "$row" M 32 7 "$row" M 0 7 "$row" m
_poll_until 100 _clip_is the || miss "the drag never copied its text"
check "a drag copies the text" "$(cat "$CLIP" 2>/dev/null)" the
frow="$(row_of 'notes (file:')"
gesture 0 2 "$frow" M 0 2 "$frow" m 2 3 "$frow" M 2 3 "$frow" m
# The window of a negative claim: twice the time a click waits for its second press.
sleep 1
check "none of them started the browser" "$(cat "$OPENED")" ""
check "a right-click on a file link copies nothing" "$(cat "$CLIP" 2>/dev/null)" the

# --- C. a click ------------------------------------------------------------------------------------
gesture 0 6 "$row" M 0 6 "$row" m
_opened() { [ -s "$OPENED" ]; }
_poll_until 100 _opened || miss "the click never opened the link"
check "a click hands the browser the URL, one argument" "$(cat "$OPENED")" "1|$DOCS"

# --- D. a right-click -------------------------------------------------------------------------------
gesture 2 6 "$row" M 2 6 "$row" m
_poll_until 100 _clip_is "$DOCS" || miss "the right-click never copied the URL"
check "a right-click copies the whole URL" "$(cat "$CLIP" 2>/dev/null)" "$DOCS"
wait_vis "copied $DOCS" || miss "the notice row never named the URL"
check "the notice row names it" "$(notice_row | grep -cF "copied $DOCS" | tr -d ' ')" 1
check "…and nothing more was opened" "$(wc -l <"$OPENED" | tr -d ' ')" 1

# --- E. mouse: false --------------------------------------------------------------------------------
tmo kill-server >/dev/null 2>&1 || true
MOCK_CONFIG="providers:
  mock: {type: openai, key: test, url: \"http://127.0.0.1:$IOTA_PORT\"}
models:
  m: mock:fake
agents:
  default: {model: m, choices: [m]}"
CONFIG_BODY="$MOCK_CONFIG
mouse: false"
start 60 30 || finish
settle || miss "the run with the mouse off never settled"
ask
check "mouse: false: the link is still written" "$(pane_e | linked "$DOCS")" "the docs"
check "…no reporting is asked for" "$(tm display-message -pt s '#{mouse_any_flag}')" 0

# --- F. NO_COLOR -----------------------------------------------------------------------------------
CONFIG_BODY=""
IOTA_ENV="$BASE_ENV NO_COLOR=1"
start 60 30 || finish
settle || miss "the run without colors never settled"
ask
check "NO_COLOR: no hyperlink" "$(pane_e | grep -c ']8;' | tr -d ' ')" 0
if _vis_has "See the docs ($DOCS) now."; then ok "NO_COLOR: the address is shown"; else bad "NO_COLOR: the address is not shown"; dump_pane; fi

# --- G. FORCE_HYPERLINK=1 ----------------------------------------------------------------------------
# text_alone <what> — the visible screen has each web link's text alone, and the file link's address.
text_alone() {
    if _vis_has 'See the docs now.'; then ok "$1: the text alone"; else bad "$1: the text is not alone"; dump_pane; fi
    check "$1: no web address on screen" "$(cap | grep -c 'example.com' | tr -d ' ')" 0
    if _vis_has 'notes (file:///tmp/notes.txt)'; then ok "$1: the file link keeps its address"; else bad "$1: the file link lost its address"; dump_pane; fi
}
IOTA_ENV="$BASE_ENV FORCE_HYPERLINK=1"
start 60 30 || finish
settle || miss "the forced run never settled"
ask
text_alone "forced"
check "forced: the hyperlink is there" "$(pane_e | linked "$DOCS")" "the docs"
: >"$CLIP"
gesture 2 6 "$(row_of 'See the docs')" M 2 6 "$(row_of 'See the docs')" m
_poll_until 100 _clip_is "$DOCS" || miss "the right-click never copied the hidden address"
check "forced: a right-click copies the hidden address" "$(cat "$CLIP")" "$DOCS"
key C-o
_poll_until 100 _alt_is 0 || miss "Ctrl+O never wrote the conversation out"
text_alone "written out"
key C-o
_poll_until 100 _alt_is 1 || miss "the way back was never taken"
session="$(find "$SCEN_HOME/.iota/sessions" -name meta.json -exec ls -t {} + | head -1)"
key C-d
_exited() { server_gone || pane_dead; }
_poll_until 100 _exited || miss "Ctrl+D did not end the forced run"
start 60 30 resume "$(basename "$(dirname "$session")")" || finish
wait_vis 'LINKEND' || miss "the resumed reply never came"
settle || miss "the resumed run never settled"
text_alone "resumed"

# --- H. link_urls: always ----------------------------------------------------------------------------
CONFIG_BODY="$MOCK_CONFIG
link_urls: always"
start 60 30 || finish
settle || miss "the run with link_urls: always never settled"
ask
if _vis_has "See the docs ($DOCS) now."; then ok "link_urls: always: the address is shown"; else bad "link_urls: always: the address is not shown"; dump_pane; fi
check "…and the hyperlink is still there" "$(pane_e | linked "$DOCS")" "the docs"

finish
