#!/usr/bin/env bash
# L4 scenario 61 — copy-joins round 3 (owner 2026-12-06): a drag over several items of a list copies
# them as markdown. The `lists` reply at 60 columns is a loose bullet list (a spacer row between
# items) whose second item wraps and holds a nested item. A drag from the first item's bullet to
# the last item's end, released in the real loop, puts `- ` lines on the clipboard: one `\n`
# between items (the spacer rows copy nothing), the wrapped item one line, the nested item two
# spaces in, no `•` and no tab.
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
type_ 'lists'
key Enter
wait_vis 'LISTEND' || miss "the reply never completed"
settle || miss "the frame never settled after the reply"

shot="$(cap)"
top="$(printf '%s\n' "$shot" | grep -n '^• alpha' | head -1 | cut -d: -f1)"
bot="$(printf '%s\n' "$shot" | grep -n '^• delta' | head -1 | cut -d: -f1)"
if [ -n "$top" ] && [ -n "$bot" ]; then
    check "the beta item wraps under its bullet" "$(printf '%s\n' "$shot" | grep -A1 '^• beta' | tail -1 | grep -cE '^  [^ ]' | tr -d ' ')" 1
    # SGR mouse: 1-based columns and rows.
    mouse 0 1 "$top"
    mouse 32 60 "$bot"
    mouse 0 60 "$bot" m
    _buffer() { tm show-buffer 2>/dev/null; }
    _has_buffer() { _buffer | grep -qF 'delta'; }
    _poll_until 100 _has_buffer || miss "the drag over the list copied nothing"
    want="$(printf '%s\n' '- alpha' '- beta has text long enough to wrap at sixty columns and keep going' '  - nested gamma' '- delta')"
    check "the list copies as markdown lines" "$(_buffer)" "$want"
    check "…with no tab" "$(_buffer | grep -c "$(printf '\t')" | tr -d ' ')" 0
else
    bad "the list is not on screen (top=$top bot=$bot)"
fi

finish
