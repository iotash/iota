# iota-rs — manual TUI verification gate

**Status: REQUIRED before any release. The binary always carries the TUI (one binary since
2026-09-01). Nothing in this file is optional. Since 2026-09-16 most of it is automated: an
item marked `[x] 自动化：scenario NN` is pinned by that tmux scenario on every `ci.sh` run,
and what is left for a human is exactly what tmux cannot show — §1's preedit window (the
IME's half of the cursor law), §3's flicker, §9's Windows machine, and the handful of items
that need a terminal or a host tmux is not (§5.3/5.4, §7.3/7.4, §8b.10, §8c.3/8c.6).**

The test pyramid stops one step short of the user. L1–L3 prove logic and orderings without a
terminal, L2b proves the byte shape the loop emits (`vt100`, which models the alternate screen), and L4
drives a real terminal under tmux (`tests/ui_tmux/main.rs`, `IOTA_TMUX=1 cargo test --test
ui_tmux`). iota runs on the alternate screen (DIVERGENCES X-97, `docs/design/fullscreen-tui.md`);
what none of the layers can reach:

- **an input method editor.** tmux has no IME. A preedit buffer is drawn by the *emulator*,
  over the cells the app owns, positioned at the cursor the app last set. L4 pins the app's
  half — where the real cursor sits at the end of a CJK draft (01), inside one (10), on a
  wrapped or folded composer row (10, 04), in `/model`'s field (15) — but the only way to
  know that a given emulator draws its candidate window there is to type Chinese, Japanese
  or Korean into it and look.
- **the emulator's alternate screen and its history.** Whether an emulator restores the main
  screen intact on `?1049l` and files what the write-out prints into its own scrollback is a
  per-emulator fact (§2). tmux does; every other emulator is a look.
- **flicker, and how a redraw *feels*.** A frame can be byte-perfect and still strobe — and a
  resize is now a repaint of every cell (§3, §4).

Run every section below on every terminal in the matrix. Record what you saw, not what you
expected.

---

## How to run a session

```sh
cargo build --release                       # the one binary; the TUI is always in
target/release/iota run -M <provider>:<model>       # any provider in ~/.iota.yaml; the key comes from the config or the type's env var
```

For the scrollback and flicker sections a scripted provider is easier than a real one; the
L4 mock (`tests/ui_tmux/mock.rs`) answers `stream 30` / `stream 100` with
exactly that many numbered lines. Start it from a scratch test and point `-u` at it, or use
any provider that will produce a long, boring answer on demand.

Terminals in the matrix, in the order they matter:

| # | terminal | why it is in the list |
|---|---|---|
| 1 | Ghostty | the primary target; fast, and the CJK cell-diff artifact T-32 guards against was seen here |
| 2 | Terminal.app | the macOS floor: no synchronized output, conservative scroll handling |
| 3 | iTerm2 | the most common macOS third-party terminal |
| 4 | kitty | its own scrollback and graphics model |
| 5 | Alacritty | GPU renderer, minimal feature set |
| 6 | VS Code integrated terminal | xterm.js — a different implementation family entirely |
| 7 | xterm | the reference implementation the escape sequences are written against |

Sections 1–8 are that matrix. **Section 9 is Windows Terminal's own list** — a separate
section rather than an eighth row, because what differs there is the mechanism (console input,
no `/dev/tty`, a job object instead of a process group), not the emulator. None of it has been
run.

---

## Waiting — how an L4 scenario waits (2026-10-16)

The automated items below are only as good as the waits under them. Five tmux flakes in a row
(26 G, 16, 29, 26 H, then 08 and 06 on the ubuntu leg of CI 38759202470) had one cause: the
scenario measured the runner instead of the app. Each was fixed where it bit; this is the rule
set the whole suite now follows (`tests/ui_tmux/lib.sh`, its header):

1. **One wait, one event.** A wait two different failures can satisfy, or leave unsatisfied,
   says nothing when it misses — 08 waited for the reply alone and could not tell a submit that
   never happened from a reply that never came. Wait for the submit (`wait_sent`), then the
   reply; for the job's notice, then the turn it starts. A marker an earlier turn already printed
   is not an event (`wait_all_more`; 34 E waited for a bare `ran: ` that D had printed).
2. **Every miss prints the pane.** A wait's `||` branch is `miss "<what did not happen>"`: a FAIL
   line, the visible pane numbered, the history rows just above it, and whether the app is still
   running. 389 waits carry it.
3. **No `sleep` stands in for an event.** A window something must happen INSIDE is held open by
   the test: the mock's `stream N [MS] hold@K:<tag>` stops after its K-th line until the scenario
   calls `release <tag>` (03, 04, 19, 28), and a background job waits for a file the test — or the
   foreground call — creates (19's jobs 2-4). The mock's clock used to race the runner's: 60 lines
   at 60 ms are 3.6 s for a dozen keys and captures, a `sleep 2` job had to finish inside a turn
   that had not started yet. `sleep` is left for what IS time — the pace of the input under test
   (a drag's 60 ms or 1 s steps, 34's three-second approval) and the window of a NEGATIVE claim
   (04/05: nothing inserted for 1 s, sixteen `LINE_GAP`s) — and is commented as such. A claim
   about a phase is read inside the phase: 02 counts the scrollback only on readings taken while
   the thinking widget is still up, instead of across a fixed 0.6 s that could straddle its end.
   (The counts named 04/05's "nothing inserted" and 02's "the scrollback counter" read tmux's
   history size on the inline terminal; since S5 they read the conversation viewport, `view_rows`.)
4. **A count is read at rest, from a stated starting state.** A number that depends on which
   resize steps the loop took together measures the runner, not the app. (The inline terminal's
   drag scenarios 06 and 26 lived by this rule; they were deleted with it, tui-plan S5.)
5. **Measured, never assumed.** (History: the inline terminal's record, its scenario 06 deleted in S5.) The suite was run 3× idle and 3× beside ten CPU burners after this
   change (the numbers are in the commit). The heavier recipe — iota itself at the background QoS
   (`taskpolicy -b`) under the same burners — is NOT a slow runner: there the app is starved for
   seconds, and 06 breaks for real in 3 of 4 runs on the unchanged build: the frame drawn mid-screen
   with its top separator gone and separator pieces below it, 1–3 streamed rows LOST (settled,
   fast and paced drags; the height drag). That was the open §4.5 record (CI 36305402235; the loaded
   tmux 3.4 overwrite), and the recipe reproduced it — a product finding, not a wait to fix: a
   cursor answer later than crossterm's 2 s, taken by every later query (§4.5, X-81, fixed
   2026-10-18). Under that recipe a run can still miss a wait (the stream never starting, a pass
   slower than its 1.5 s) — starvation, not this defect; read the FAIL lines before the count.

---

## 1. IME / CJK composition (the reason this file exists)

The composer's real cursor is set every frame from
`Composer::cursor_pos` — display columns through the grapheme ruler, not byte or `char`
counts. An IME anchors its candidate window to that cursor. If the two disagree, the
candidate window lands somewhere else on the screen and the user cannot see what they are
typing.

For each terminal:

- [ ] **1.1 Basic composition.** Switch to a CJK input method. Type `nihao` / `にほん` /
      `한국` without committing. The preedit underline renders at the composer's text (column 0 of an empty draft: no prompt glyph), and the
      candidate window is anchored **at the cursor**, not at column 0 and not at the top of
      the screen.
- [ ] **1.2 Commit.** Accept a candidate. The committed text replaces the preedit, the
      cursor advances by two columns per wide rune, and no cell is left half-painted.
- [x] 自动化：scenario 10（app 侧）**1.3 Mid-line composition.** Move the cursor into the middle of an existing CJK
      draft (←/→) and compose there. The candidate window follows the cursor. *(The app's
      half is pinned: after ←← the real cursor sits on the grapheme boundary, a mid-line
      insert moves it by the rune's two columns, a delete gives them back. Whether the IME
      follows is the emulator's half — still a look.)*
- [x] 自动化：scenario 10, 04（app 侧）**1.4 Multi-row draft.** Build a draft long enough to wrap to 2–8 composer rows
      (the cap is a third of the screen: 8 on 24 rows), then compose on the last row. The candidate window is
      anchored to the correct *row*, and the frame does not bounce. *(Pinned: on a 90-column
      draft and on 40 wide runes the real cursor sits on the wrapped row at the column the
      wrapped text ends on; after ESC's fold (04) it sits at the end of the second row.)*
- [ ] **1.5 Composition while output streams.** Start a long answer, then compose while
      lines stream into the conversation above the frame. The preedit is **stable**: the
      output must not clear it, move it or steal the cursor. (A streamed line scrolls the
      viewport with a scroll region and is drawn in the same write as the cursor restore —
      one loop iteration, one write.)
- [ ] **1.6 Paste during composition.** With a preedit open, paste (⌘V / Ctrl+Shift+V).
      Nothing is lost; the preedit either commits first or survives intact.
- [ ] **1.7 Resize with a preedit open.** Resize the window while composing. No crash, no
      duplicated frame; the preedit may be dropped by the IME (acceptable), but the
      composer's committed text must survive.
- [ ] **1.9 The search line.** Ctrl+R opens the conversation search; type a CJK query. The
      real cursor is on the search line while it is typed (the candidate window follows it),
      and back in the composer once the query is applied.
- [ ] **1.8 Terminal.app bottom-row scenario.** Terminal.app historically mispositions the
      candidate window when the cursor is on the very last row of the window. This should
      be **unreachable by construction**: the status row always sits below the composer, so
      the cursor is never on the bottom row. Confirm it — resize to a short window and try.

## 2. The conversation reaches the shell's history (the write-out and the exit)

While iota runs the conversation lives on the alternate screen, which has no history; the
terminal's own scrollback, search and selection reach it only through the write-out (`Ctrl+O`)
and the exit, which write every row into the main screen once, in order, under one
`┈┈┈┈ iota transcript ┈┈┈┈` line, at the width the terminal has then (DIVERGENCES X-99). Whether
an emulator files those rows into its history, and restores the shell's screen intact on leaving
the alternate screen, is the emulator's part.

For each terminal:

- [x] 自动化：scenario 20 **2.1** Stream 30+ lines in one turn. *(A 40-line document with a
      16-line fenced block and an 8-row table: the open blocks grow line by line in the
      conversation — no counter row — tui-plan S7b; scenario 49 reads them mid-block.)*
- [x] 自动化：scenarios 20, 39 **2.2** Exit with Ctrl+D, then scroll up (mouse wheel / ⌘↑ /
      Shift+PageUp). The shell's screen from before iota is back above the transcript mark; is
      the FIRST line of the answer reachable? Is the history contiguous — no gaps, no duplicated
      rows, no frame row? *(Read back through `capture-pane -S` after the write-out: every
      rendered row of every block exactly once, no preview row, no raw source row, no composer
      row.)*
- [ ] **2.3** Mid-session `Ctrl+O`: the conversation is written into the main screen and stays
      there; ⌘F / the terminal's search finds a word from the start of the session; any key
      comes back to the full screen, repainted. A second `Ctrl+O` later writes only what came
      since — nothing twice.
- [ ] **2.4** If any line was discarded or doubled: record it as a **DEFECT** — the terminal,
      its version, and the observation — and fix it in `src/ui/runtime/screen.rs`.

> ✅ **The wide-rune defect is FIXED** (VERIFY pass). A wide grapheme OWNS the cells to its
> right and a covered cell reads back as a space; ratatui's buffer diff drops those cells, but
> a backend handed the WHOLE buffer prints them (`▌ 中 文 一 行`). Every write goes through
> ratatui's own diff, which drops them. Pinned by `vt100_tests::wide_runes_show_intact` (part of
> `cargo test`). Still worth an eyeball here: the pin is a byte assertion, not a look.

## 3. Flicker (Ghostty and Terminal.app are mandatory)

A write of at most 1 KiB (`SYNC_MIN`) goes out bare: the threshold is the macOS pty read block,
so such a write usually lands in one read, but that is an empirical choice, not a transport
guarantee — nothing controls how many bytes the terminal reads at once, and a small write may
show an intermediate state. A larger write — a panel opening, a burst of output, the whole
screen after a resize — is one DEC 2026 synchronized update (X-55; one loop iteration is one
write), and in a terminal that knows the mode (Ghostty, kitty, WezTerm, Alacritty, iTerm2, foot,
Windows Terminal, herdr, tmux ≥ 3.7 in a pane) it must not flicker; Terminal.app and VTE/GNOME
Terminal ignore the mode and may show one frame of it. There is no switch.

- [ ] **3.1** Stream ~100 lines. Watch the *frame*, not the text: does the composer row, the
      separator pair or the status line visibly blink, tear or jump? (The viewport scrolls with
      a scroll region; only the new lines are written.)
- [ ] **3.2** Open and close `/model` a few times mid-stream. The frame grows and shrinks at
      the bottom; the conversation moves up and back. Nothing may blink that did not move.
- [ ] **3.3** **Resize is the new stress point (tui-plan M4).** Drag the window corner, fast
      and slow. Every step repaints the whole screen: in a 2026 terminal it must not flash
      blank; in Terminal.app/VTE one blank frame per step is the known cost — record whether it
      is acceptable to look at.

## 4. Resize — no residue

A resize is the size taken and every cell repainted (X-97): there is no reflow of rows iota
owns, no drag protocol, no band, no budget. The one check replaces the old residual budgets
(the inline terminal's, X-52 — kept there as history):

- [x] 自动化：scenarios 38, 42 **4.1 No residue after a resize.** Stream a turn and drag the
      window — wider, narrower, taller, shorter, fast, paced, and through the stream. At every
      step and at rest: the frame on the bottom rows at the full width, exactly one composer row,
      the conversation directly above it with no blank band, no row twice, no row lost (every
      streamed line reachable with `PgUp` and in the write-out). Anything left behind is a
      **DEFECT**, not a residual.
- [ ] **4.2** The same with `/model` open, and with the view scrolled back (`PgUp`): the view
      stays on the line it showed.

## 4b. Scrolling, search and job control

- [x] 自动化：scenario 37 **4b.1** `PgUp`/`PgDn` move half a screen; `Ctrl+Home` reaches the
      session's first line, `Ctrl+End` the tail. Scrolled back, new output does not move the
      view and the last viewport row says `↓ N new lines`. On a MacBook keyboard (no
      `Ctrl+End`): `PgDn` (Fn+↓) to the bottom follows the output again.
- [x] 自动化：scenario 41 **4b.2** `Ctrl+R` (or `/` on a scrolled-back view with an empty
      composer) searches the conversation: hits highlighted and counted, `n`/`p` walk, Esc goes
      back to where the view was, Enter stays. `Ctrl+F` is the editor's forward-char, never the
      search.
- [x] 自动化：scenario 44 **4b.3** `Ctrl+Z` (and `kill -TSTP`): the shell's prompt, a stopped
      job, the tty sane; `fg` brings the full screen back repainted at the size the window has
      now. Try it in your own shell, in tmux and in herdr.
- [x] 自动化：scenario 62 **4b.5** A stop iota never saw (`kill -STOP <pid>` from another
      terminal), then `fg`: the shell's lines are painted over, the frame, the conversation and the
      draft are back, and typed keys reach the composer at once — no Enter needed. `kill -STOP`,
      `bg`: nothing is drawn over the shell; `kill -STOP` again and `fg` takes the screen back. By
      hand, also stop it from inside the shell's job (`kill -TTIN`) and `fg` it in zsh.
      (fullscreen-tui.md, 作业控制)
- [x] 自动化：scenario 47 **4b.4** Selection with `mouse: false`: no mouse reporting is asked for,
      the terminal's own selection works on the current screen only; across screens, write out
      with `Ctrl+O` first.

## 4c. The mouse (S6, X-102)

Automated through tmux (L4 46 writes the reports into the pane; L4 47 sends them through a tmux that
parses them). The GUI terminals are not drivable from the test runner: tick these on your own.

- [x] 自动化：scenario 46, 47 **4c.1** The wheel scrolls the conversation three lines a step; up shows
      `↓ … Ctrl+End`, down to the bottom follows the output again. In tmux with `mouse on` and with
      `mouse off` alike (tmux 3.8 passes reports to a pane that asks).
- [ ] **4c.2** Ghostty, iTerm2, herdr (a real wheel, a real drag): the same as 4c.1; a drag held at
      the top row keeps scrolling; the release says `copied N characters (pbcopy + OSC 52) · Shift+drag …`
      (`Option+drag` in iTerm2) and ⌘V elsewhere pastes the lines whole. In iTerm2 with "Report mouse
      clicks & drags" off in the profile nothing reaches iota: the keys still scroll, nothing wedges.
- [ ] **4c.3** Shift-drag (Option-drag in iTerm2) is the terminal's own selection, on the current
      screen; it is not iota's.
- [ ] **4c.4** Over SSH, or in a herdr-core terminal attached from another machine (outside tmux),
      the copy lands in your LOCAL clipboard (OSC 52; Ghostty and iTerm2 may ask once) and the row
      names `OSC 52`. Inside tmux it lands in tmux's buffer (`prefix ]`) and, with tmux's
      `set-clipboard` on or external, in the terminal's clipboard; the row names `tmux`.
- [x] 自动化：scenario 46 **4c.5** A click on the composer puts the cursor there; a click on a
      surface row moves the cursor, a second click on it chooses it.
- [x] 自动化：scenario 46 **4c.6** A long surface (`/status`) takes the interaction cap — half the
      screen, at most 15 rows: 12 of 24, 7 of 14 — and scrolls inside it (`G` reaches its last
      line), the conversation keeping the rows above; closing it gives the conversation back where it was; in a 6-row pane
      the dialog and its hint are still on the screen (the composer yields).
- [ ] **4c.7** `mouse: false` in iTerm2 (with "scroll wheel sends arrow keys in alternate screen
      mode" on), Terminal.app and WezTerm: does the wheel turn into ↑/↓ and walk the composer's
      history? Write down which do — the off switch's doc says it may.
- [ ] **4c.8** Drag past the window's edge and release OUTSIDE the window (or Cmd+Tab away
      mid-drag): the edge scroll stops at the next key, when the window loses focus, or at once if
      the terminal reports the release.
- [ ] **4c.9** herdr with a real mouse: the wheel, a drag, a click — and whether a copy reaches
      your local clipboard (OSC 52 through herdr) both over SSH and in a herdr-core (`hc`) terminal
      attached from another machine, where the row should read `(pbcopy + OSC 52)`.
- [ ] **4c.10** At the tail, drag down past the conversation's last row, into the frame and below
      it: every viewport row stays as it was (the edge scroll has nowhere further to go), and
      scrolled back first, the view scrolls down to the tail and stops there.
- [x] 自动化：scenario 65 **4c.11** A markdown link: OSC 8 on the cells of its text (both rows of a
      wrapped CJK one, after a scroll too), in the pane and in the terminal of a tmux client with
      `terminal-features ',*:hyperlinks'`; a click opens it through `$BROWSER`, a right-click copies
      its URL (`copied https://…`), a drag, a double-click and a `file:` link open nothing; with
      `mouse: false` it is still written, with `NO_COLOR` it is not. The address is shown after the
      text in tmux by default, with `link_urls: always` and with `NO_COLOR`; with
      `FORCE_HYPERLINK=1` the text stands alone, live, in Ctrl+O's write-out and after a resume,
      except for the `file:` link.
- [ ] **4c.12** Ghostty and iTerm2, a real mouse: hovering a link with ⌘ held underlines all of it,
      a wrapped one as well; a plain click opens it about half a second later and ONCE; a
      right-click copies the URL and no menu of the terminal's covers it; ⌘-click — say whether the
      terminal opens it, iota does, or both.
- [ ] **4c.13** Outside tmux, `[docs](https://example.com)` in Ghostty and iTerm2 shows `docs` alone,
      in Terminal.app `docs (https://example.com)`; with `link_urls: always` Ghostty shows both.

## 4d. Pictures (X-126)

vt100 and tmux draw no graphics, so the suites pin the bytes only. Run every item in Ghostty AND in
kitty (≥ 0.28), outside tmux, with an image provider.

- [ ] **4d.1** A generated image is a sharp picture with its caption under it, its aspect right, no empty
      or stray cells around it; nothing is typed into the composer by itself (a reply that leaked).
- [ ] **4d.2** Scroll it half out at the top and at the bottom, by wheel and `PgUp`: it moves with the
      text, cut at the edge. Open the completion list and a picker over it, close them: it is whole again.
- [ ] **4d.3** Resize the window: the picture stays. Narrower than the picture it is half blocks in the
      same rows; wide again, the picture.
- [ ] **4d.4** `Ctrl+O`: half blocks in the scrollback. Any key: the picture is back. The same after
      `Ctrl+Z` and `fg`, and after `Ctrl+G`'s editor.
- [ ] **4d.5** Nine images: the first turns into half blocks, the last eight stay pictures. `/new`: all
      of them half blocks.
- [ ] **4d.6** Drag from above a picture to below its caption: the paste holds the caption and no
      private-use characters.
- [ ] **4d.7** `iota resume` of a session with images shows them as pictures. A JPEG or WebP reply too.
- [ ] **4d.8** Exit, then `kill -TERM` twice in another run: the shell's screen is clean and holds no
      picture.
- [ ] **4d.9** Half blocks, no empty boxes: in tmux inside Ghostty, with `IOTA_IMAGES=off`, with
      `NO_COLOR=1`, and in iTerm2, WezTerm and Terminal.app.

- [ ] **4d.10** Ask the model to show you a chart and an HTML file with `send_user_file` (X-127): the chart is
      a sharp picture, its caption and the `📎` line open the files by the terminal's own gesture. `iota
      resume`: the same block. *(Half blocks, rows and links: scenario 66.)*

## 5. Window title (the title stack)

- [x] 自动化：scenario 17 **5.1** On start the window/tab title becomes the session title (or the model while
      no title exists). Composed CJK titles render correctly. *(`#{pane_title}` reads `iota`
      back at start and `你好世界` once the title pass lands; the OSC 0 bytes are on
      `pipe-pane`.)*
- [x] 自动化：scenario 17 **5.2** On a clean exit (Ctrl+C twice) the title is **restored** to what it was before
      — the title stack is pushed (`ESC [ 22 ; 0 t`) before the loop and popped
      (`ESC [ 23 ; 0 t`) after the facade releases the terminal. *(Both sequences and their
      order against the first OSC 0 and the final `CSI ?1004l`; tmux keeps a title stack of
      its own, so the pane's title is the shell's again after the exit.)*
- [ ] **5.3** After a crash or a `kill -9`, the title is expected to stay stale. Confirm it
      is only stale, not corrupted.
- [ ] **5.4** Terminals that ignore the title stack (some VS Code builds) should simply not
      restore. That is not a finding; record it.

## 6. Small terminals and the automated pins worth an eyeball

L4 pins these under tmux (`tests/ui_tmux/scenarios/10-edge-pins.sh`, and 21 for the table);
they are listed here because the *look* of them is what a user reports.

- [x] 自动化：scenario 10 **6.1 Short window (< 12 rows).** The frame is pinned to the bottom of
      the alternate screen and the conversation takes what is left (T-40's overlap has no
      mechanism since the inline terminal is gone). Confirm on each terminal: at 8, 10 and 12
      rows, stream 12 lines — the frame stays intact, the conversation is contiguous (`PgUp`, the
      write-out), there is no crash and no lost input.
- [x] 自动化：scenario 10 **6.2 Exact-width line.** A line exactly the terminal's width must occupy exactly one
      row with its last column intact (T-01). Verify at 80 and at one unusual width.
- [x] 自动化：scenario 10 **6.3 Wide rune at the boundary.** A CJK run that would straddle the last column wraps
      the whole rune to the next row — no half-painted cell, no lost row.
- [x] 自动化：scenario 21 **6.4 Emoji and flags.** A table containing emoji, flag sequences and VS16 characters
      renders with aligned borders. (The width ruler and the emulator's cell accounting are
      two different rulers; this is where they disagree.) *(Every rendered row is typed into a
      scratch pane and measured by tmux's own cursor — all eleven rows the same width — and
      the variation selectors never reach the terminal. Other emulators' rulers: a look.)*
- [x] 自动化：scenario 10 **6.5 Oversized paste.** Paste a file larger than the screen. The composer shows a
      one-row `[#1 … N lines]` tag; the submitted transcript echo stops at 20 lines with a
      `… +N more lines` row; the model receives the whole thing.
- [x] 自动化：scenario 34 F **6.6 The status row on a phone-wide terminal** (status-bar-abbrev,
      owner 2026-12-08). At 40 columns, during a turn, the status row still says the turn is
      running — the spinner and the clock — and shows the context percentage, in today's order
      (model · tokens · context · debug · busy · jobs): `deepseek-flash · 1% · ⠋ Waiting 1m 2s`,
      `71% · debug · ⠋ Running 12m 40s · 2 jobs`. What gives way, least important first:
      `(ESC to cancel)`, `(N% cached)`, the context's ` / 1m`, the token totals, the job's command,
      the busy detail, the label to its first word, the model to eight columns (`deepsee…`), the
      jobs to `b1 1m 12s` / `3 jobs`, and only while busy the model, the label and the jobs. A row
      that fits is exactly the wide row. Drag 80 → 40 → 80 mid-turn: the full row comes back with
      nothing of the narrow one left. *(Pinned: `frame::tests::{the_status_row_at_each_width,
      the_status_row_ladder_laws}` at {120, 80, 60, 46, 40, 30, 28, 20} and over 4..=200,
      `vt100_tests::a_narrow_status_row_keeps_the_turn_and_the_context`, scenario 34 F at 40
      columns. The look on a real phone — Blink, Termius over mosh — is the eyeball.)*

## 7. Host channels (T3)

The bytes are pinned off `pipe-pane` (scenarios 14 and 18): tmux's own client never blurs a
pane, but the loop reads focus off the same input bytes any terminal sends (`ESC [ O` /
`ESC [ I`), and `send-keys -H` writes them into the pane like a keystroke. What is left is
whether a given terminal *acts* on the bytes (draws the bar, raises the toast), the
`notify: false` switch, and cmux, which has no CI binary. All of it is written from the ui
event-loop thread (`src/ui/runtime/term.rs`).

- [x] 自动化：scenario 14, 18 **7.1 Terminal progress (OSC 9;4).** Start a turn: the terminal's own progress
      indicator must turn on (`\x1b]9;4;3\x07` — Ghostty draws a bar, Windows Terminal a tab
      ring). At an approval prompt it must go to the warning state (`;4;4;100`). On exit it
      must clear (`;4;0`) — check by quitting mid-turn as well as after an idle turn. *(14:
      busy and idle; 18: the warning state at a `shell` approval, and the clear before
      `CSI ?1004l` when Ctrl+C takes a stream down and the next one exits.)*
- [x] 自动化：scenario 18 **7.2 Desktop notification (OSC 9), focus-gated.** With the window **unfocused**,
      finishing a turn must ring the bell and raise a desktop notification carrying the
      answer's first line. With the window **focused**, the same turn must stay silent. Verify
      both directions on each terminal — the gate is `\x1b[?1004h` focus reporting, and a
      terminal that does not implement it will notify while focused. *(Silent while focused,
      `OSC 9;<first line>` after a blur, silent again after the refocus. Whether the terminal
      shows a toast for it is the terminal's.)*
- [ ] **7.3 `notify: false`.** With the provider's `notify: false` in the config, 7.2 must
      produce no bell and no notification while everything else is unchanged.
- [ ] **7.4 cmux surface.** With `CMUX_SURFACE_ID` set and `cmux` on `PATH`: the sidebar row
      keyed `iota` reads `Running` (bolt, blue) during a turn, `Needs input` (bell) at an
      approval, `Idle` (pause, grey) after, and disappears on exit. **No OSC 9;4 bytes may be
      written there** (the cmux host owns the channel), and the code theme must follow a cmux
      light/dark switch between turns.

## 8. Background-job notices (phase C)

A finished background job enters the conversation through the facade's input queue
(`Ui::enqueue`). The queue laws are unit-pinned (`ui::runtime::event_loop::queue_tests`), the loop's
two arrivals are covered at the REPL level (`tests/repl/jobs.rs`), and since 2026-09-16 the
L4 mock emits a `shell` tool call (`run:<cmd>`, `tests/ui_tmux/mock.rs`), so scenario 19
starts real jobs and reads the five arrivals below off the terminal.

Set up once: an agent with `tools: {shell: {sandbox: off}}` and `allow: [shell]`, and ask the model
to run something slow in the background (`sleep 20; echo done`).

- [x] 自动化：scenario 19 **8.1 Idle wake-up.** With the job running, sit at the prompt and type NOTHING. When the
      job ends, one dim line must appear, the job's own —
      `◇ job b1 · exit 0 after 20s · sleep 20; echo done` — followed immediately by a normal
      turn (the model answers it). No `▌` block, no bracket headline, no bell of its own.
      (Since 2026-12-13, DIVERGENCES X-124; until then the line was the model's bracket
      headline.)
- [x] 自动化：scenario 19 **8.2 The draft survives.** Repeat 8.1 but leave a half-typed line in the composer while
      the job finishes. The notice must land, the turn must run, and the draft must still be
      there, cursor where you left it, when the turn ends.
- [x] 自动化：scenario 19 **8.3 Mid-turn arrival.** Start a job, then start a long turn (a streamed answer or a
      tool loop). The notice must land at a ROUND boundary as an event of the running activity
      group — a `✓ job b1 · exit 0 after …` row scrolling through its widget, like a call's
      return — and the group must NOT be cut: its one summary, above the model's reply, counts
      the job (`◇ ran 1 tool in 3s · job b1 finished`), and the model must react to it in the
      same turn. *(From 2026-09-16 to 2026-12-13 the headline was a line of its own and the
      group settled before it (`Transcript::boundary_notice`, still what a message from another
      process does), cutting one run of activity in three; X-124.)*
- [x] 自动化：scenario 19 **8.4 Queued while typing ahead.** Start a job, then type two messages ahead without
      waiting. When the job ends its headline must appear as a `»` queue row among them, and
      pressing ↑ must recall YOUR newest line, stepping over it.
- [x] 自动化：scenario 19 **8.5 ESC keeps the job.** Start a job, start a turn, press ESC. The turn ends, the queue
      folds back into the composer as usual — and the job must still be running (its notice
      arrives later). Then `/quit`: the job must be gone (`ps` for the command). *(There is no
      `/quit` command; the exit is Ctrl+C at idle, twice, and `Jobs::kill_all` runs on the
      way out — `pgrep` sees the job before and not after.)*

Since 2026-09-22 a foreground `shell` call lets go of its command after 20 s (DIVERGENCES
X-50): the command runs on as a background job, and the three items below are what the chat
shows for one. Scenario 25 drives them with the window shortened to two seconds
(`IOTA_SHELL_YIELD=2`, a test hook read once at the binary edge); by hand, ask the model to
run something that takes longer than twenty seconds in the foreground (`sleep 40; echo done`)
and do not tell it to background it.

- [x] 自动化：scenario 25 **8.6 The yield.** After 20 s the call's rows settle as the classic block with a
      receipt where the result's first row would be — `⎿ still running after 20s → background
      job b1` — and the output the command had printed by then under it, dim. The model's reply
      follows at once (it was told `Still running after 20s as background job b1 (pid …)`), so
      the turn never waited for the command. A group of several calls says `◇ ran 3 tools in
      20s · job b1 started` instead, and that line never changes — tense-less, so it is still
      true after the job ends; the end lands later (8.1–8.3). *(Pinned: the receipt row once under the header, the reply's first line, no
      notice yet.)*
- [x] 自动化：scenario 25 **8.7 `/jobs`.** While the job runs, `/j` completes to `jobs` in the completion list
      and `/jobs` opens two tabs, `Jobs` and `Kill`. `Jobs` is a single-select list — `1 job running`
      above it, one row per job, `b1  12s  sleep 40; echo done`, the command as the `[shell …]` header
      showed it and no log path — and it is LIVE: the clock on the row walks once a second, a job that
      ends leaves the list, one that starts joins it, the count above follows, and the cursor stays on
      the job it was on (not the row number) while a search filter is kept. Enter on a row opens the
      job's page, `job b1`: `command:` in full (a script line by line under the first),
      `running:  12s (started 14:02:11)`, `pid:`, `output:` with the log path, `── last 20 lines ──`
      and the log's tail (`(no output yet)` for none) — live too, the clock and the tail re-read each
      second; should the job end while the page is up, the clock line becomes
      `finished: exit 0 after 1m 12s` (or `finished: killed`, `finished: timed out after …`) and the
      rest stays. ESC on the page returns to the tabs, re-read; ESC on the tabs closes them. `Kill`
      (Tab) is the same rows with a checkbox each: Space checks, Enter kills the checked and closes the
      surface, and each killed job's dim line `◇ job b2 · killed · …` is the whole report —
      nothing else is printed. No key on the page kills (letters on the list are the
      filter). Once the last notice has landed the command is gone: `/j` completes to nothing and
      `/jobs` typed anyway goes to the model as text (the one-table law,
      `tests/repl/{commands,jobs}.rs`). *(Pinned: the row without a path; the page's `command:`,
      `running:`, `pid:` and `output:` rows and its empty tail; ESC back to the list; ESC closing it;
      with a second job, the row's clock differing between two captures 1.2 s apart, the Kill tab's
      checkboxes, Space checking one row, Enter closing the surface, the `killed` line landing once
      and running a turn, the list reopened with one row fewer. The cursor following the job and the
      page's `finished:` line are pinned in `ui::surface::tests` and `repl::commands::jobs::tests`.)*
- [x] 自动化：scenario 25 **8.8 The status row's job segment.** While the job runs the status row ends in
      `· job b1 sleep 40; echo done 12s`, the command in the `[shell …]` header's cyan between the
      faint id and clock, the seconds walking once a second — with the composer idle, no spinner
      anywhere — and on a narrow terminal the command giving way once the hints and the token
      totals have (`· job b1 12s`; the status row's ladder, 6.6).
      Two jobs read `· 2 jobs 1m 3s`, the oldest's clock (every clock in the program is
      `text::elapsed`'s one format, the busy tail's and the settle line's), and one job again once the other is
      killed from the Kill tab. After the notice the segment is gone and the row is exactly what it
      was. *(Pinned: two captures 1.2 s apart differ; `· 2 jobs` with the second job started and
      `job b1` again after it is killed; the segment absent after the notice. The idle-with-no-job
      budget of 14 is untouched — the tick runs only while the set is non-empty.)*
- [x] 自动化：scenario 25 **8.9 A running job keeps the host busy.** Back at the prompt after the yield,
      with the job still running, the terminal's progress indicator stays on (OSC 9;4 state 3; a
      herdr pane stays `working`, a cmux row `Running`), through the Kill tab's notice turn while
      another job runs, and it clears (`;4;0`) only once the last job's notice turn has ended — no
      clear in between, not even in the gap between the job ending and its notice landing
      (DIVERGENCES X-47). *(Pinned off `pipe-pane`: the last state 3 after the yield and after the
      kill, no `;4;0` until then, 0 after the last notice turn. The herdr side over a mock socket
      in `tests/host/herdr.rs` and `tests/repl/host.rs`.)*

Since 2026-12-13 a job's end is an event of the activity group that is running when its notice
arrives (DIVERGENCES X-124); scenario 64 reads its four states off the terminal.

- [x] 自动化：scenario 64 **8.10 A job's end in the group.** Mid-turn: while the group's widget is
      up, the end scrolls through it as `✓ job b1 · exit 0 after …` with the detail
      `1 tool · 1 job`, and the group settles into ONE summary, `◇ ran 1 tool in 2s · job b1
      finished`, the call folded into it. Idle: the job's own dim line, `◇ job b2 · exit 0 after
      1s · sleep 1; echo idle`, above the reply. Failed: one red row and nothing else,
      `✗ job b3 · exit 3 after 1s · sleep 1; exit 3` — a timeout reads `timed out after …` the
      same way. Killed from the Kill tab: dim, `◇ job b4 · killed · …`. Several ends in one group
      are counted — `· 3 jobs finished · 1 killed`, red `· 2 jobs failed`, a red `✗` row per
      failure — and the notices the gate held come back ahead of the next message as one line
      (`◇ 2 jobs finished`). No state prints the bracket headline; that text is the model's.
      *(Pinned: the widget row and its detail read while the round's request is refused once
      (`fail:503:3` in the job's output), the summary, the call folded away, the idle line above
      the reply, the failed row red (`red_rows_with`) and alone, the killed line dim. The counts and
      the gate's merge are pinned in `repl::render::transcript::tests` and `tests/repl/rate_limit.rs`.)*

## 8b. The `/model` combo box

Added with the combo box (MIGRATION-ROADMAP Phase 1b §10); L1 pins the key ladder
(`src/ui/surface/tests.rs`), L3 the command (`tests/repl/commands.rs`) and L4 the
real-terminal shape (`tests/ui_tmux/scenarios/15-model-combo.sh`) — including, since
2026-09-16, where the REAL cursor sits in the field (`#{cursor_x}`), so the app's half of the
IME law is pinned here too. What is left for a human is the IME's own half (8b.9's preedit)
and the cross-provider row (8b.10).

Set up once — an agent whose choices mix sources, one of which cannot answer:

```yaml
providers:
  openai: {key: ${env:OPENAI_API_KEY}}
  relay:  {type: openai, key: x, url: "http://127.0.0.1:9"}   # nothing listens: the failing source
models:
  gpt5: openai:gpt-5.2
agents:
  default: {model: gpt5, choices: [gpt5, "openai:*", "relay:*"]}
```

- [x] 自动化：scenario 15 **8b.1 The field is open from the first frame.** `/model`: the Model tab's last row is
      `❯` + a dim `model name (e.g. gpt-4o)` placeholder + the hint (`N models · ↑↓ move · Enter
      select · Esc cancel`). The real terminal cursor must sit in the FIELD, immediately after
      the `❯` — not in the composer above and not on the list.
- [x] 自动化：scenario 15 **8b.2 Typing filters, and `/` is a character.** Type `gpt`: the list narrows live and the
      hint counts what it keeps (`2 of 14`). Type `/` (as in `anthropic/claude-3.5-sonnet`): it
      must go INTO the field — no search prompt opens, nothing else claims it.
- [x] 自动化：scenario 15 **8b.3 The typed row.** With text that matches no row exactly, the last row reads
      `use "…" as typed` and is navigable. Type a name nothing matches at all: that row must be
      the ONLY row left (not the whole list again) and the cursor must be on it, with the hint
      reading `Enter use typed`.
- [x] 自动化：scenario 15 **8b.4 Arrows move the list, ←→ move the text.** ↑↓ (and Ctrl+P/N) walk the rows while the
      field keeps its text; ←→ (and Ctrl+A/E) move the text cursor INSIDE the field — watch the
      real cursor, which is the only thing that shows the difference.
- [x] 自动化：scenario 15 **8b.5 Enter, both ways.** Enter on a listed row switches to it; Enter on the typed row
      switches to what you typed. Each prints exactly one `Model switched to …`, and the status
      row follows.
- [x] 自动化：scenario 15 **8b.6 ESC cancels the surface.** With text in the field, ESC must close the whole surface
      (not just clear the field) and restore the pane exactly — no switch, no ghost rows. `q` is
      a character here and must type.
- [x] 自动化：scenario 15 **8b.7 The failing source.** With `relay:*` in the set, opening `/model` must still list
      everything else, with `relay: …` as the panel's dim prompt row — and NOTHING printed over
      the transcript before the surface opened.
- [x] 自动化：scenario 15 **8b.8 ESC during the fetch.** Press ESC while `Fetching available models from 2
      providers` is up: the command must abandon quietly and at once — no waiting out the dead
      endpoint's timeout, no surface afterwards. *(A third source whose listing the mock holds
      for two seconds keeps the fetch up long enough to press ESC into it.)*
- [x] 自动化：scenario 15（app 侧）**8b.9 IME in the field.** With a CJK input method, compose into the combo field: the
      preedit must render at the field's cursor (§1's law, in a one-line field that shares its
      row with a hint), committing must filter the list, and the typed row must carry the
      composed text verbatim. *(Pinned: a committed rune lands in the field, the typed row
      carries it verbatim, the real cursor sits two columns past the field's start. The
      preedit itself is the IME's — a look.)*
- [ ] **8b.10 A row from another provider.** Pick a `relay:…` row while the session runs on
      `openai`. Before the first reply: `Model switched to … on relay`, the status row shows the new
      model and the next message goes to the relay. After a reply: three lines above a two-row
      `Move this chat to relay:…?` list say how many replies' payload the relay does not replay,
      that `iota resume <id>` continues on the relay afterwards, and the way back; `Stay on …`
      changes nothing, `Move it` switches and the next message goes to the relay with the history.
      Picking the old row again asks the same way and moves the chat back.

## 8c. `NO_COLOR`

Added with the color switch (MIGRATION-ROADMAP §3 #2; DIVERGENCES X-27, X-28). L1 pins the
parser (`src/app/color.rs`) and the frame's byte→cell gate (`src/ui/render/spans.rs`), L3 scans
a whole scripted run for escapes (`tests/nocolor/main.rs`) and L4 reads committed rows back from
a real terminal and greps the raw byte stream (`tests/ui_tmux/scenarios/16-nocolor.sh`) — under
`NO_COLOR=1`, under `TERM=dumb`, and with `/model` open. What is left for a human is
legibility — whether a frame with no color is still a frame you can use — plus the two items
that need a tool edit or an image reply.

```sh
NO_COLOR=1 target/release/iota          # then the same session with TERM=dumb
```

- [x] 自动化：scenario 16 **8c.1 The frame reads.** With `NO_COLOR=1`, the separators are faint, the composer's
      text (no prompt glyph) is plain, the status row is plain (from column 0), and a committed user block is plain text behind its `▌ ` gutter — the block writes no escape under NO_COLOR (no bar colour — neither a typed block's gray nor a host block's teal — no reverse video: its rows reach the exit's raw write-out, past the colour gate), and the bar's character marks it. Nothing
      is invisible and no row is painted in a color.
- [x] 自动化：scenario 16 **8c.2 The chat is bare.** Ask for a markdown reply with a heading, a list, a table and a
      fenced code block: every row is plain text — no bold heading, no faint bullet, no syntax
      colors — and the layout (indents, borders) is unchanged.
- [ ] **8c.3 A diff is legible without its shading.** Run a tool that edits a file: the `+`/`-`
      rows arrive as `NNN + code` / `NNN - code` with no background block, aligned as before.
- [x] 自动化：scenario 16 **8c.4 The surfaces still show their cursor.** `/model`, `/tools`, `/session`: the cursor
      row keeps its `▸` marker and its bold label (the row tint drops with the colours) and a
      focused tab chip is still reverse video, so every surface is navigable with no cyan anywhere.
- [x] 自动化：scenario 16 **8c.5 The input field has an edge.** `/model`'s combo field and `/file`'s field have no
      background tint now; the `❯` and the hint must still make the field's extent obvious.
- [ ] **8c.6 Images keep their pixels.** An image reply renders its half-blocks in color — the
      one thing `NO_COLOR` deliberately does not strip.
- [x] 自动化：scenario 16 **8c.7 `TERM=dumb` behaves the same.** Repeat 8c.1–8c.3 with `TERM=dumb` instead of the
      variable (the emulator's own TERM is what the app sees, so set it on the command line).

## 8d. Newlines in the composer

Added with the newline keys (DIVERGENCES X-65). L1 pins the ladder (`src/ui/input/keys.rs` row
7a) and L4 types the keys through a real pty (`tests/ui_tmux/scenarios/28-composer-newline.sh`).
What tmux cannot show is what a given emulator sends for a physical key — Shift+Enter cannot be
typed into tmux at all, so scenario 28 injects its CSI-u bytes — and that a terminal-side
mapping actually fires.

- [x] 自动化：scenario 28 **8d.1 Ctrl+J and Alt+Enter insert a newline.** The draft grows to two
      composer rows, nothing is sent, and Enter then sends ONE two-line message.
- [x] 自动化：scenario 28 **8d.2 A queued two-line draft is one row.** Queued mid-turn it shows
      ` ⏎ ` for the break; ESC folds it back as a two-row draft.
- [x] **8d.3 Ghostty's Shift+Enter mapping.** Add `keybind = shift+enter=text:\n` to the Ghostty
      config (`ghostty +edit-config`; on macOS
      `~/Library/Application Support/com.mitchellh.ghostty/config.ghostty`), reload, and press a
      physical Shift+Enter in the composer: a newline, not a submit. *(Verified by hand
      2026-10-04, Ghostty 1.3.1 on macOS.)*

## 8e. A reply the output ceiling cuts off

Added with the truncation contract (DIVERGENCES X-69). ScriptedUi pins the words, the rollback and
the next request (`tests/repl/stall.rs`); L4 drives the Anthropic dialect of the mock through a real
pty (`tests/ui_tmux/scenarios/30-thinking-cut.sh`, `31-tool-args-cut.sh`) and reads the requests back
off the mock's log. Each opens with a turn that ends normally as the control: no red row there,
the cut's red block after it.

- [x] 自动化：scenario 30 **8e.1 Cut mid-thought.** A reply that is all thinking and stops on
      `max_tokens`: ONE red `✗ Output truncated` block with the stop, the 32000-token limit and the
      hint; the `Thinking` widget winds down into its `◇ thought` marker; no row of the thought is
      printed as an answer; the frame is intact; the next request carries neither the question nor
      the thought, and the session log does not record the turn.
- [x] 自动化：scenario 31 **8e.2 Cut mid-arguments.** A `shell` call whose arguments stop half-way:
      the composing `[shell …]` row comes up, then is torn down without settling into a header; the
      block names the dropped call (`… was dropped (shell)`); the call is not dispatched — no
      `tool_result` answers it on the wire and the next request holds only the control's call —
      while the same call made whole (the control) does run; the frame is intact. No marker file
      appears either, but that is no proof by itself: half the arguments never make a `command`.

## 9. Windows Terminal — NOT YET RUN

**Status: not one item below has been executed.** There is no Windows machine here, and
`tests/ui_tmux` needs tmux, so the entire Windows surface is unverified — both by automation
and by hand. This section exists so that the first person with a Windows box has a list rather
than a hunch, and so nobody mistakes "Windows compiles in CI" for "the TUI works on Windows".

Since 2026-09-13 a release carries an `x86_64-pc-windows-msvc` binary, so this section joins
the gate the first time a Windows release is announced.

The terminal is **Windows Terminal** (the default console host on Windows 11 and the only one
with a working VT implementation). `conhost.exe` — what you still get from the classic
`cmd.exe` shortcut or from a Windows Server image — is explicitly **out of the matrix**: run
the list there if you like, but a failure that reproduces only on `conhost` is recorded, not
fixed.

Sections §1–§8 apply to Windows Terminal too and are worth running, but this list comes first:
it is the set where the *mechanism* differs from Unix rather than the emulator.

- [ ] **9.1 It starts at all.** `iota.exe` with a configured provider reaches the composer,
      the separators are drawn at the window width, and one turn round-trips. Anything short
      of that makes the rest of this list moot — record where it stopped.
- [ ] **9.2 ANSI and color.** Colors, bold and dim render as colors, bold and dim — not as
      literal `←[0m` text. Windows Terminal enables `ENABLE_VIRTUAL_TERMINAL_PROCESSING` on
      its own, but crossterm also falls back to a WinAPI path when it believes ANSI is
      unavailable, and that path implements only a subset. If escape bytes appear as text,
      record the exact bytes: that says the fallback is in play, which would affect §9.7 too.
- [ ] **9.3 The 256-color / truecolor palette.** Run something with a diff or a syntax block.
      Colors should match what the same output looks like on macOS, not collapse to the
      16-color set.
- [ ] **9.4 Cursor positioning.** The text cursor sits at the composer's insertion point at
      rest, after an arrow-key move, and after a wrap to a second composer row — not at column
      0, not one row below the frame. This is what §1 tests for an IME; here the question is
      just whether the cursor lands where the app put it.
- [ ] **9.5 Wide characters.** A line of CJK text occupies exactly two columns per glyph, the
      right-hand separator stays flush, and a run that would straddle the last column wraps
      whole (§6.3's check, on this terminal). Windows Terminal and the grapheme ruler must
      agree on the width or every line after the first is off by one.
- [ ] **9.6 Emoji, flags and VS16.** §6.4's table, here. Emoji that Windows Terminal renders
      single-width while the ruler counts them double (or the reverse) shows up as a ragged
      right edge; record the exact characters, not "emoji are broken".
- [ ] **9.7 Bracketed paste — the one with a known mechanism gap.** Paste a **multi-line**
      block into the composer. On Unix the terminal wraps it in `ESC[200~`/`ESC[201~` and
      crossterm delivers one `Event::Paste`, so the newlines stay inside the draft. Crossterm
      0.29 reads Windows console input through the WinAPI reader, which produces **no**
      `Event::Paste` at all (`EnableBracketedPaste::execute_winapi` is a hard
      `ErrorKind::Unsupported`), so the paste may instead arrive as ordinary key events —
      and every embedded newline would then read as Enter, i.e. **send** each line as its own
      message. Record exactly what happened: one draft, or N submitted turns. N submitted
      turns is a **tier 1** finding.
- [ ] **9.8 Oversized paste.** §6.5's check on this terminal: paste a file larger than the
      screen and confirm the composer shows a placeholder rather than the whole text.
- [ ] **9.9 Ctrl+C at idle.** At the prompt with no turn running, Ctrl+C interrupts the parked
      waiter; a second one exits. The process must exit *cleanly* — raw mode off, cursor
      shown, bracketed paste off — leaving a usable shell prompt, not a terminal that echoes
      nothing.
- [ ] **9.10 Ctrl+C mid-turn.** During a streamed answer, Ctrl+C cancels the turn and returns
      to the composer without killing the process; the partial answer stays in history.
- [ ] **9.11 Ctrl+D.** Identical to Ctrl+C in both states (`ui/input/keys.rs` treats `Char('c')` and
      `Char('d')` as one row). On Windows there is no EOF convention behind Ctrl+D, so this is
      purely a key binding — confirm the console host does not swallow it first.
- [ ] **9.12 Ctrl+C reaches a running command.** Start a long `shell` call, press Ctrl+C.
      Unix kills the process group; Windows uses a job object (`process-wrap`). Confirm the
      child is actually gone — check Task Manager or `Get-Process` — and that no console
      window flashed up while it ran (`CREATE_NO_WINDOW`).
- [ ] **9.13 Resize, wider.** Start a stream, widen the window mid-stream, let it finish.
      §4.1's check: no residue. The alternate screen has no reflow, so a Windows Terminal reflow
      of its buffer touches only the main screen (the shell's history and what the write-out
      put there).
- [ ] **9.14 Resize, narrower.** The same, narrowing.
- [ ] **9.15 Resize at idle.** Both directions with no turn running: exactly one composer row
      at the new width, separators at the new width, no orphan.
- [ ] **9.16 Very narrow window.** Drag to roughly 40 columns. The frame must degrade, not
      corrupt: no panic, no rows drawn past the edge.
- [ ] **9.17 The window title.** §5, here. The tab title becomes the session title on start
      and is **restored** on a clean exit. crossterm emits OSC 0 through its ANSI path but
      calls `SetConsoleTitleW` through the WinAPI fallback; either is acceptable, but a tab
      still named `iota` after `/quit` is a finding. Note which of the two you think ran —
      §9.2 tells you.
- [ ] **9.18 The background detect declines, quietly.** `osc.rs::open_tty` returns
      `ErrorKind::Unsupported` on Windows (there is no `/dev/tty`, and `conhost` answers OSC
      11 with nothing), so `detect_background` takes its documented default: **dark**. What
      this item is checking is that declining is *silent and harmless*: no error printed at
      startup, no 100 ms stall before the first frame, no stray `ESC]11;?` bytes echoed into
      the buffer, and adaptive shades that look right on Windows Terminal's dark default.
- [ ] **9.19 …and wrong on a light theme.** Switch Windows Terminal to a light profile and
      start again. The UI will still assume dark, because nothing on Windows asks. Record how
      bad it is — legible-but-not-pretty is a tier 3 note; unreadable text is a tier 2 finding
      that argues for a Windows background detect via `CONIN$`/`CONOUT$` rather than a
      per-terminal excuse.
- [ ] **9.20 Terminal progress and notifications.** §7.1 and §7.2 on this terminal: Windows
      Terminal implements OSC 9;4 (the taskbar progress ring) and OSC 9 (a toast). Both are
      emitted unchanged from Unix — confirm the ring appears during a turn, turns to the
      warning state when iota waits for you, and clears on exit.
- [ ] **9.21 Git Bash vs PowerShell.** Run once on a machine **with** Git for Windows and once
      **without** (or with `IOTA_SHELL` forced). The `shell` tool's description must name the
      interpreter that actually ran, and the call header's chained `cd` must be in that
      shell's dialect. This is X-17/X-18 in `DIVERGENCES.md` — unit-tested on macOS, never
      once observed on Windows.
- [ ] **9.23 ConPTY residue on incremental writes.** iota writes only the cells that changed
      (ratatui's diff, a scroll region for streamed output). ConPTY has been seen to leave stale
      cells behind such writes (Claude Code ships `CLAUDE_CODE_ALT_SCREEN_FULL_REPAINT` for it):
      stream 100 lines, scroll with `PgUp`/`PgDn`, open `/model` — any cell left from an earlier
      frame is a **DEFECT** to record with the Windows build; nothing is done about it ahead of
      a report.
- [ ] **9.22 Background jobs.** §8's list, here. The log path under the Windows temp
      directory, the notice arriving at idle, and `/quit` killing the job (§8.5) all go
      through the job-object path rather than `killpg`.

### Windows results

| terminal | Windows build | version | §9.1–9.6 | §9.7–9.8 paste | §9.9–9.12 keys | §9.13–9.16 resize | §9.17–9.19 title/theme | §9.20–9.22 host/shell | verdict |
|---|---|---|---|---|---|---|---|---|---|
| Windows Terminal | | | | | | | | | |

An empty cell means *not yet verified*. Every cell in this table is empty on purpose.

## 10. Sign-off

Dogfood until dry: one report → one fix → repeat, ranked as the Go migration ranked them.

| tier | class | bar |
|---|---|---|
| 1 | crash / corruption / lost input | must be fixed before release |
| 2 | fidelity — wrong glyph, wrong position, lost history row | must be fixed or written into `DIVERGENCES.md` |
| 3 | polish — flicker, spacing, an orphaned row within budget | recorded, may ship |

### Results

Fill one row per terminal per release. An empty cell means *not yet verified* — never
assume a pass.

| terminal | version | §1 IME | §2 write-out | §3 flicker | §4 resize | §5 title | §6 edges | §7 host | §8 jobs | §8b combo | §8c no color | verdict |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Ghostty | | | | | | | | | | |
| Terminal.app | | | | | | | | | | |
| iTerm2 | | | | | | | | | | |
| kitty | | | | | | | | | | |
| Alacritty | | | | | | | | | |
| VS Code | | | | | | | | | |
| xterm | | | | | | | | | |

**Automated coverage on this host, for the record:** tmux 3.7c, `IOTA_TMUX=1 cargo test
--test ui_tmux` against the one binary — twenty-two scenarios, **505 assertions,
0 FAIL, 0 WARTS** (2026-09-16; every scenario green three times standalone before it was
committed, then once inside `ci.sh`). The mock provider now emits a `shell` tool call, scripted
failures (`fail:<status>:<n>`), a chosen session title and two stress documents, which is what
made §5, §7, §8 and the retry path reachable.

There is no second binary to run it against: the `tui-portable` fallback was removed on
2026-09-01. The L2b suite (`cargo test --lib ui::runtime::event_loop::vt100_tests` and
`ui::runtime::screen`, part of `cargo test --workspace`) carries the sync-rule and resize byte
proofs and the wide-rune pin from §2.

That covers, under tmux only: §2 (20, 02, 39), §4 (38, 42), §4b (37, 41, 44, 62), §5.1/5.2 (17), §6 (10, 21), §7.1/7.2 (14, 18), §8 (19, 25, 64), §8b except 8b.10 (15),
§8c except 8c.3/8c.6 (16), the app's half of §1.3/1.4 and 8b.9 (10, 04, 15), and the
retryable error path — `retrying (attempt n/10)` on the status row, one recovery notice, a
message queued during the backoff landing once, Ctrl+C during a backoff leaving no red block
(22), and a reply cut off by the output ceiling mid-thought and mid-arguments (§8e: 30, 31). It covers **none** of §1's preedit, §3, §5.3/5.4, §7.3/7.4, §8b.10, §8c.3/8c.6 or §9:
tmux does not run on Windows, and the Windows CI job builds and unit-tests the crate without
ever opening a terminal.
