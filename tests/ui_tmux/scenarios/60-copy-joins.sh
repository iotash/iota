#!/usr/bin/env bash
# L4 scenario 60 — copy-joins (owner 2026-12-06): a list item the LAYOUT wrapped copies as one line.
# The `relayout` reply at 60 columns: its first item wraps under a hanging indent. A drag from the
# item's number to the end of its wrapped row, released in the real loop, puts the item on the
# clipboard as one line — the wrap's space put back, the hanging indent gone, the number kept.
# shellcheck source=../lib.sh
. "${TMUX_LIB:?}"

# A stub clipboard tool, so the developer's own clipboard is never touched (scenario 46's way).
mkdir -p "$SCEN_TMP/bin"
for tool in pbcopy wl-copy; do
    printf '#!/bin/sh\ncat > "%s"\n' "$SCEN_TMP/clip" >"$SCEN_TMP/bin/$tool"
    chmod +x "$SCEN_TMP/bin/$tool"
done
IOTA_ENV="-u SSH_CONNECTION -u SSH_TTY -u SSH_CLIENT PATH=$SCEN_TMP/bin:$PATH"

start 60 40 || finish
settle || miss "startup never settled"
type_ 'relayout'
key Enter
wait_vis 'RELAYOUTEND' || miss "the reply never completed"
settle || miss "the frame never settled after the reply"

shot="$(cap)"
row="$(printf '%s\n' "$shot" | grep -n '^ 1\. listone' | head -1 | cut -d: -f1)"
next="$(printf '%s\n' "$shot" | sed -n "$((${row:-1} + 1))p")"
if [ -n "$row" ] && printf '%s\n' "$next" | grep -qE '^    [^ ]'; then
    ok "the item wraps under its hanging indent (${next%% *}…)"
    # SGR mouse: 1-based columns and rows. Column 2 is the item's `1`.
    mouse 0 2 "$row"
    mouse 32 60 "$((row + 1))"
    mouse 0 60 "$((row + 1))" m
    _buffer() { tm show-buffer 2>/dev/null; }
    _has_buffer() { _buffer | grep -qF 'listone'; }
    _poll_until 100 _has_buffer || miss "the drag over the list item copied nothing"
    check "the wrapped item copies as one line" "$(_buffer)" "1. listone has text long enough to wrap at sixty columns and then keep going a little"
else
    bad "the long item is not on screen wrapped at 60 (row=$row next='$next')"
fi

finish
