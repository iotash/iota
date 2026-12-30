# Changelog

All notable changes to iota are recorded here. The same notes, rendered, are at
<https://iota.sh/changelog>.

## 0.18.0 - 2026-12-30

### Added

- **Pictures in the conversation are real pictures in Ghostty and kitty.**
  A generated image is drawn by the terminal in its own pixels, in the same
  space the colored blocks took. The blocks are still what every other
  terminal shows, tmux and screen included, and what you see with
  `NO_COLOR`, while an image is still being generated, in the `/edit`
  picker, in what `Ctrl+O` and the exit write to the scrollback, and for
  all but the last 8 pictures. `IOTA_IMAGES=off` turns the real pictures
  off; `IOTA_IMAGES=kitty` turns them on in a terminal iota does not know
  that supports the Kitty graphics protocol with Unicode placeholders.
- **The model can show you files.** With the new tool `show_file` it
  puts up to 8 files into the conversation: an image is drawn there, any
  other file is one line with its type, its size and a link your terminal
  opens. It asks nothing, since the files go to your screen and not to the
  model. A resumed session shows them again, the pictures even when the
  files are gone: a copy of each picture is kept in the session. The tool
  is in the `ask` set, so `-m` does not have it.
- **Reconnecting an MCP server from `/tools` logs in when it has to.**
  Enter on a server's page still reconnects first. When the server then
  needs a login (there was none, or the stored one was rejected), iota
  starts the login of `iota mcp login <name>` by itself: it opens the
  browser, waits for it to come back and reconnects. The steps, with the
  URL to open by hand, are in the conversation.

### Changed

- **Selecting over a picture copies its caption only**, not the block
  characters it was drawn with.

## 0.17.0 - 2026-12-24

### Added

- **Links in an answer are real hyperlinks.** On the full screen the text
  of a markdown link now reaches the terminal as a hyperlink (OSC 8), so a
  terminal that supports them can underline it and open it its own way. In
  tmux that takes `set -as terminal-features ',*:hyperlinks'`.
- **Click a link to open it, right-click to copy its URL.** Both work on
  `http`, `https` and `mailto` links in the conversation. A click opens
  the browser (`$BROWSER` when set) after half a second, the time it takes
  to know it is not a double-click, which still selects a word. A
  right-click copies the whole URL and says `copied https://…`. With
  `mouse: false` neither happens, and the hyperlinks are still there.
- **A link shows only its text where the terminal supports hyperlinks.**
  `docs` instead of `docs (https://example.com/…)` in Ghostty, iTerm2,
  kitty, WezTerm, Alacritty, foot, Windows Terminal, GNOME Terminal and
  VS Code. The address stays visible everywhere else, in tmux and screen,
  with `NO_COLOR`, for a link that is not `http`, `https` or `mailto`, and
  when the text looks like a different address.
  `FORCE_HYPERLINK=1` or `0` overrides the detection.
- **`link_urls: always`** in `~/.iota.yaml` or a project's `.iota.yaml`
  shows every link's address in every terminal. The default is `auto`.

### Changed

- **A link whose text is its address shows it once**, not
  `https://a.com (https://a.com)`.
- **A tool call to an HTTP MCP server is given up after 5 minutes**, not
  30. A server whose tools run longer needs `tool_timeout_sec:` in its
  `mcp_servers` entry. A stdio server keeps 30 minutes.

### Fixed

- **A link goes where it was written to go.** An address with parentheses,
  such as `https://en.wikipedia.org/wiki/Rust_(language)`, is read whole
  instead of being cut at the first `)`, and a title
  (`[text](https://a.com "title")`) is no longer part of the address.
- **A link in a table's header row is a link**, not `[text](url)`.
- **A long link in a table cell or a quote no longer runs on.** Where the
  link wrapped, its hyperlink covered the padding, the borders and the
  neighbouring cells too, in what iota writes to the scrollback.
- **On Windows, `iota mcp login` opens the whole login URL.** The browser
  is no longer started through `cmd`, which cut a URL at its first `&`.
- **Interrupting an MCP tool call tells the server to stop.** Pressing
  Esc used to end the call only in iota, and the server went on working
  on it. iota now sends the server MCP's `notifications/cancelled` for
  that call, as it already did when a call ran out of time. Whether the
  work stops is up to the server.

## 0.16.2 - 2026-12-21

### Changed

- **An MCP login the server rejects is no longer called "not logged
  in".** When the stored login has expired or been revoked, iota now says
  `the stored login was rejected by the server (expired or revoked) — run
  iota mcp login <name>`, at startup, in `/tools`, in headless runs and in
  `iota mcp list --probe`. `not logged in` is left for a server you have
  not logged in to.

### Fixed

- **Several iota processes no longer spend the same MCP refresh token.**
  Two processes refreshing one server's login at the same moment could
  both present the same single-use token, and some servers answer that by
  revoking the login. They now take turns, through a lock file beside the
  token file (`~/.iota/mcp/auth/<name>.json.lock`).

## 0.16.1 - 2026-12-14

### Changed

- **A background job that finishes no longer cuts the agent's activity
  in three.** When a job ended while the agent was working, the running
  activity was closed early into a summary, the job's notice printed on
  its own dim line, and the rest of the turn started a new group. Now
  the job's end scrolls through the activity like a tool's result
  (`✓ job b1 · exit 0 after 42s · make test`) and the summary counts
  it: `◇ ran 3 tools in 5s · job b1 finished`, or `· 3 jobs finished`.
  A job that ends while iota is idle gets one line of its own,
  `◇ job b3 · exit 0 after 10m 20s · cargo build`, with the agent's
  answer under it. Notices held back by a rate limit or an interrupt
  come back as one line ahead of your next message. A resumed session
  shows them the same way. What the agent is told is unchanged.
- **A failed background job is red.** A job that exits non-zero or
  times out turns its line red and gets a row of its own under the
  summary (`✗ job b2 · exit 1 after 42s · make test`), the way a failed
  tool call does. It used to print dim, like a success. A job you
  killed stays dim.
- **The summary of the activity that started a job no longer says it is
  running.** It said `· job b3 running` long after the job had ended;
  it now says `· job b3 started` (`· 3 jobs started`).

## 0.16.0 - 2026-12-10

### Added

- **A terminal that offers the Program Resume Protocol (OSC 7577) can
  bring your chat back after it restarts.** When `OSC7577_TOKEN` is set,
  iota tells the terminal that `iota resume <session id>`, run in the
  session's directory, resumes the chat. It says so once the session is
  saved, again after `/new` or `/session`, and again when you bring
  iota back to the foreground with `fg`. Quitting with Ctrl+D,
  Ctrl+C or `/exit` withdraws it. A crash, a hang-up or the terminal
  closing does not, because that is when the terminal needs it. Without
  the variable nothing is sent. Whether to resume is the terminal's
  choice.

### Changed

- **The status row fits a narrow terminal instead of losing its right
  end.** On a phone-wide terminal the row used to be cut from the right,
  so a turn in progress showed only a spinner glyph at 60 columns and
  nothing at all at 46 or fewer. The order stays the same, but when the
  whole row does not fit, segments take shorter forms and the least
  important give way first: the `(ESC to cancel)` hint, the cache share
  and the context window, then the token totals, the job's command, the
  busy detail, the label down to its first word and the model name. The
  spinner, the elapsed time, the context percentage and `debug` always
  stay. At 40 columns a turn reads `deepseek-flash · 1% · ⠋ Waiting 1m 2s`.
  A row that fits is unchanged.

## 0.15.1 - 2026-12-08

### Fixed

- **A command the agent runs can no longer take your terminal away.** An
  interactive shell started by a tool command (`zsh -ic …` inside a longer
  command line) could make itself the terminal's foreground and leave it
  behind when it ended, and iota then stopped with
  `zsh: suspended (tty input)`. Tool commands now run without a terminal of
  their own: one that needs a terminal (a password prompt, `read </dev/tty`)
  fails at once with its own error, such as
  `/dev/tty: Device not configured`, instead of hanging until its timeout.
- **`fg` brings the full screen back after any stop.** When iota was stopped
  by something other than Ctrl+Z — reading the terminal after it lost the
  foreground, or a `kill -STOP` — `fg` left it unusable: keys arrived only
  after Enter and the screen was not redrawn. Every continue now takes the
  terminal back: raw mode, paste, focus and mouse reporting, and the whole
  screen repainted at the current size. Continued in the background (`bg`),
  it leaves the terminal alone. `fg` from a shell no longer ends iota with
  "the terminal hung up" either.

## 0.15.0 - 2026-12-06

### Changed

- **Copying from the conversation gives you text, not a picture of the
  screen.** A dragged selection now copies a wrapped paragraph, list item or
  quote as one line again (the space the wrap took is put back, a word it cut
  is whole again), and leaves out what is only drawn: a list's hanging indent,
  the `│` bar of a quote, the `▌` bar and margin of your own messages, the
  left margin of a code block (the code's own indentation is kept) or of a
  display formula. What is
  left out is not highlighted either: the selection lights exactly what will
  be copied. Several items of a list copy as Markdown (`- item`, `3. item`,
  `- [x] item`, nested items two spaces in, no blank lines between items),
  every item with its marker and indent — the first one too when the drag
  starts in the middle of its text, or on the line its text wrapped onto —
  and the marker and indent highlighted, except a first item's marker on the
  line above where the drag started. Each list decides alone: in a quote
  holding two lists, one item of each copies as you see it. One item of a
  list copies as you see it. A table copies as a Markdown table
  (`| a | b |` with its header and `|---|` row) that pastes back into a chat
  or a document as a table; a selection inside one cell copies just that
  cell's text.

## 0.14.2 - 2026-11-27

### Changed

- **Notices have a row of their own.** What a copy or the editor did (`copied
  N characters …`, `draft updated`) now shows centered on the blank row above
  the input box, instead of replacing the status line for four seconds. The
  status line keeps showing the model and the turn, and a notice stays visible
  while an approval or confirm dialog is open.
- **The input box grows to a third of the screen.** A long or multi-line
  draft used to stop at 5 rows; it now grows up to a third of the terminal's
  height (8 rows on a 24-row terminal, 13 on 40) and scrolls inside past
  that. On a very short terminal it still keeps at least one row.

## 0.14.1 - 2026-11-27

### Fixed

- **Ctrl+G on Windows says so instead of looping a list.** The editor mode is
  not available there yet: pressing Ctrl+G used to open the editor list, fail
  on every row and reopen it. It now answers in one line and leaves the draft
  alone. The rest of this release is internal — a lint gate and a test that
  could hang a CI job for its whole 45-minute budget.

## 0.14.0 - 2026-11-27

### Added

- **Edit your message in your own editor.** Press `Ctrl+G` while typing and
  the draft opens in your editor; save and quit to bring it back, or exit
  with an error (`:cq` in vim) to keep it as it was. The first time, iota
  shows a list of the editors on your machine — your `$VISUAL` or `$EDITOR`
  first — and remembers the one you pick as `editor:` in `~/.iota.yaml`.
  Not available on Windows yet.

### Fixed

- **Reconnecting a server in `/tools` no longer makes the dialog jump.**
  Pressing Enter on a failed server's page used to close and reopen the page
  and drop its `why` section while the retry ran, so the dialog's top edge
  moved down and back up. Now the page stays open where you scrolled it, and
  keeps the last failure — dimmed, as `why (last attempt)` — until the retry
  lands.
- **A light terminal is recognised as you start typing.** Inside a
  multiplexer that answers the terminal's background question for itself —
  herdr-core does, until its viewer is attached — iota drew its dark shades
  until the first turn. The first key you press now asks again, so the screen
  is right while you type, not one message later.

## 0.13.2 - 2026-11-25

### Changed

- **A running tool call scrolls with the output.** The spinner block of a
  running tool call is now part of the conversation: it sits under the last
  line of output and scrolls with it, instead of staying pinned above the
  input. Scroll back while it runs and it scrolls away — the status row still
  says the turn is running, and the way back says `new activity` when the
  call has a new step to show.

## 0.13.1 - 2026-11-24

### Changed

- **The newest step of a running tool call shows at the top.** The rows under
  a tool call's spinner — each finished step, a `◇ thought` — now put the
  latest one directly under the spinner line and push the older ones down,
  the oldest dropping off the bottom, instead of adding it at the bottom and
  shifting everything up.
- **Sending a message brings the conversation back to the bottom.** Scrolled up
  to read something earlier, type a message and press Enter: the view follows
  the newest output again, as `Ctrl+End` would, so the answer streams in where
  you can see it. Enter on an empty composer leaves the view where it is.
- **A selection shows over your own messages too.** Selected text — in the
  conversation or the composer — and search matches are now marked with a
  gray background instead of inverted colours, so they stand out inside the
  inverted block of a message you sent, on a dark or a light terminal alike.
  With `NO_COLOR` set they are still shown inverted.

## 0.13.0 - 2026-11-22

### Added

- **Text in the composer can be selected.** Drag over what you typed: the
  release copies it, the way a drag over the conversation does, and the status
  row says so. Typing replaces the selection, Backspace and Delete remove it.
  A drag stays where it started — the composer's never selects the
  conversation, nor the other way round. Double-click selects the word under
  the pointer — the same word a double-click picks in the conversation, a path
  or URL whole — and triple-click the whole draft; both copy.
  While text is selected the cursor is hidden, so it never looks like one
  more selected cell.
- **An agent's `allow:` says what it may do without asking.** `agents.<name>.allow:
  [~/scratch, shell, edit_file, "github:*"]` takes `/allow`'s targets — a
  directory, a built-in tool that asks, `<server>:<tool>` or `<server>:*` — and
  holds for every run of that agent, `-m` included. A mistake fails the load
  naming the entry; a bare `/allow` lists them read-only, `/status` counts them,
  and the trust prompt shows each one of a repository's file.
- **`--allow <target>` allows the same for one run, and replaces `--add-dir`.**
  `iota run|resume --allow ~/out --allow shell --allow 'npx -y @acme/mcp:*'`
  (repeatable) takes `allow:`'s targets, and a `--mcp` server by its whole
  value, so a `-m` run can finally call a `--mcp` server's tools; a relative
  directory is from where you run iota, and a mistake stops the run naming the
  flag. `--add-dir` is gone: `--allow <dir>` does what it did.
- **iota knows it runs in rex.** Inside a rex block the model is told `host: rex`,
  the block and the session, so it can drive rex beside itself (`rex split`,
  `rex capture`); the banner says `in rex`.
- **`/allow ` lists what you can grant.** A space after `/allow` opens a list of
  the built-in tools that would still ask (`shell`, `write_file`, …) and the
  connected MCP servers (`github:`); Enter on a server shows `*` and its tools.
  After `/allow shell ` a `project` row grants it for the project. The list follows
  every grant and revoke, and a server's rows appear when it connects.

### Changed

- **A path is resolved one way, now enforced.** Internal: `std::fs::canonicalize`
  is a clippy lint (`clippy.toml`); a resolved path comes from `app::canonical` /
  `app::fs::physical`, so the Windows `\\?\` spelling cannot creep back in.
- **A completion row can wait for the word before it, and Enter on a row with a
  level behind it opens that level.** Internal for now: `/skills` completes exactly
  as before, and no command has such a row yet.
- **Any terminal that reads OSC 7501 now shows iota's state, not only herdr-core.**
  At start-up iota asks its terminal once whether it reads the Program Status
  Protocol; one that answers gets `working`, `blocked`, `idle` and `error`
  instead of the OSC 9;4 progress bar. Inside herdr or cmux, which take the
  state through their own channel, the terminal is not asked.
- **Inside herdr-core, iota writes its state only to a terminal that answered.**
  When the terminal could not be asked whether it reads OSC 7501 (no reply in
  100 ms, no controlling terminal, a background `iota -m … &`), iota used to
  write the reports anyway; now it writes none. iota also reads the states the
  terminal lists in its answer and reports only when `working`, `blocked`,
  `idle` and `error` are all among them.
- **Commands iota runs inside herdr-core get `HC_TERMINAL_ID` again.** An
  `iota` they start no longer needs the variable withheld to leave the chat's
  state alone: every run gives its children `IOTA_STATUS_SESSION`, and a run
  on the same terminal as the iota that started it does not ask the terminal
  and reports nothing. `hc run` from the model's shell finds its parent again,
  and the `hc note` line is gone from the model's environment.
- **Grants load silently.** A chat that starts or resumes with grants, a
  `/session` switch and an `iota -m` run no longer print a `grants: …` line;
  `/status`'s `Grants` row and the bare `/allow` panel still list them.
- **A bare `/allow` no longer browses for a directory.** Type the path instead:
  `/allow <dir>`. The panel keeps `Grants` (check and press Enter to take back)
  and, when there are any, `Static`; with nothing to list it opens no panel and
  prints a one-line hint: `No grants. /allow <dir> makes a directory writable …`.
- **`/allow` takes the scope last: `/allow <target> project`.** `/allow shell
  project`, `/allow ../lib project`, `/allow github:* project` grant for the
  project; the old order, `/allow project shell`, is refused and says the line
  to type. A directory whose name ends in ` project` takes a trailing `/`
  (`/allow ~/my project/`); without it, when both readings exist, `/allow`
  refuses and names both.

### Fixed

- **A Windows path is a directory in `allow:` and `--allow`.** `C:\Users\me\out`,
  `C:/out` and `\\server\share` were read as a server named `C` and failed the load.
- **A Windows path is a directory in the chat's `/allow` too.** `/allow C:\out` was
  refused as `<server>:<tool>`; the chat now reads a directory as `allow:` does.
- **On Windows `/out` and `\out` are directories again.** A path rooted without
  a drive is on the current drive; `allow:`, `--allow` and `/allow` had refused it.
- **Two `shell` calls in one round are asked about, one by one.** Without a sandbox
  (Windows, `sandbox: off`) and without `auto_run`, consecutive `shell` calls went
  out together as a parallel batch and ran unasked; a call that would be asked now
  never joins a batch, in the chat and in `iota run` alike.
- **A message from another process is held after a tool grant.** A chat that
  granted a tool — `/allow shell`, or a project's `github:*` — runs it unasked, but
  a socket message was held only when a config switch (`auto_run`, `auto_write`)
  said so. Any tool grant now holds the next message, even one made mid-session; a
  directory grant alone still does not.
- **A protected file written in another case is still protected.** In a project
  with no `.iota.yaml`, `write_file` could create `.IOTA.YAML` (or `.GIT`,
  `.git/HOOKS/…`), which macOS and Windows then read as the protected file; the
  code tools now match protected names in any case, on every volume.
- **Four tests expect a shown path with the platform's separator.** Three
  approval-dialog tests and one cancelled-`grep` test built the expected path
  with `join("a/b")`, which keeps its `/` on Windows where iota prints `\`; they
  now take it from iota's own resolution, or join it a component at a time.
- **A granted directory reads `C:\…` on Windows, not `\\?\C:\…`.** A path iota
  resolves (a grant, the `grants.json` key, a root's real location) now has one
  spelling, the one the executable's already had; the three path tests that
  failed there compare against it, and read a request body as the JSON it is.
- **The any-case protected-name test passes on Windows.** It asked about
  `/r/.IOTA.YAML`, a made-up path that is drive-relative on Windows, while the
  table entry it should match resolved with the drive; it now asks about real
  locations under a temp root and home, with the same case variants and answers.
- **The `/allow` `Static`-tab test passes on Windows.** It granted `../link`, a
  link the fixture makes on unix only, so on Windows the grant was refused; it
  now grants `../out`, the directory itself, and checks the same tabs.
- **The approval-walk tests pass on Windows.** Their "unwritable" project
  file lived under `/dev/null/sessions`, which on Windows is a directory a run
  can create, so a grant meant to be refused was saved; it now lives under the
  crate's `Cargo.toml`, a file on every platform.
- **The `Grants`-tab tests pass on Linux.** Their stale directory is now made
  stale for real (granted, then replaced by a link) instead of being a path
  never created, which read as stale only under macOS's `/var` link.
- **`/allow <server>:` no longer lists the server again.** After descending into
  a server in the `/allow` completion list, its own row stayed at the top of
  the next level; now the list there is `*` and the server's tools.
- **A plain chat no longer has project grants.** 0.12.0 offered `Allow for this
  project` and `/allow project …` to every agent, including the default
  `mode: chat`, which has no project: there the "project" was the directory
  you ran iota in, so `/allow project .` in your home directory granted it to
  every later run under it. Now only an agent with `mode: agent` (or `bot`)
  has project grants, and never when its project root is your home directory
  or a directory above it. Elsewhere the prompt offers `Allow once`, the
  session grant and `Deny`, and `/allow … project` says why it cannot. Session
  grants and `allow:` work as before. A project grant made
  from a plain chat in 0.12.0 no longer applies to plain chats, and one made
  for your home directory applies to nothing.
- **A `-m` run without a project no longer suggests a project grant.** When
  an MCP tool is refused because nobody can approve it, the message names
  `--allow <server>:<tool>` and the agent's `allow:`, and adds
  `/allow <server>:<tool> project` only when the run has a project in which
  that command works.

### Removed

- **`outside_writes:` is gone.** A write outside every root asks you, and a run
  with nobody to ask (`-m`) refuses it, saying how to allow it; to refuse in a
  chat, deny. A config that still sets the key, at the top level or under an
  agent, fails to load and says to delete it.
- **`write_roots:` is gone: list each directory in an agent's `allow:`.** A
  directory every agent may write is written in each agent's `allow:` (or
  `--allow <dir>` for one run). A config that still sets the key, at the top
  level or under an agent, fails to load and says what to write instead.
- **`tools.code.auto_write` and `tools.shell.auto_run` are gone: list the tools
  in the agent's `allow:`.** `allow: [edit_file, write_file, shell]` (or
  `--allow shell` for one run) lets them run without asking; a config that still
  sets either key, even to `false`, fails to load and says what to write, and a
  mistyped key under `tools.shell` or `tools.code` now fails the load too.
- **`mcp_servers.<name>.auto_run` is gone: write `"<name>:*"` in the `allow:` of
  each agent that may run the server's tools without asking** (or
  `"<name>:<tool>"` for one tool, or `--allow` for one run); a config that still
  sets the key, even to `false`, fails to load and says what to write. A `-m`
  run refused a `--mcp` server's tool now says the `--allow` that runs it.

## 0.12.0 - 2026-11-20

### Changed

- **A built-in tool can be allowed for the project.** The approval prompt for
  `shell`, `edit_file` or `write_file` now also offers `Allow for this project`,
  and `/allow project shell` says the same from the chat (`/allow shell` for the
  session): in this repository, in every session and in `-m` runs, iota stops
  asking for that tool. `/allow` refuses a name it does not know or a tool that
  never asks, listing the ones that do; the `Grants` tab lists and revokes it.
- **`--add-dir <dir>` makes a directory writable for one run.** `iota run`
  and `iota resume` take it (repeatable) beside the config's `write_roots:`,
  so a `-m` run, CI or a script can write outside the project without a config
  file. A relative path is taken from the directory you run iota in. A resumed
  session does not remember it: pass it again. `/allow` names it: such a
  directory is refused as already writable, with `(--add-dir)`.
- **iota follows a dark/light switch without a restart.** When the system
  changes its appearance while iota runs, the highlighted row of a list, a
  panel's input field, code blocks and diffs take the new shades: iota asks the
  terminal for its background again when its window regains focus and before
  each turn. Text already on screen keeps the shades it was drawn with. A
  terminal that does not report its background (the Linux console, PuTTY, mosh,
  GNU screen, and any terminal on Windows) keeps the shades it started with,
  and inside herdr 0.9.5 the terminal may still report the old background.
  Nothing you type is lost to the question, with one exception: an `Alt+]`
  typed while iota is waiting for the answer (a few milliseconds on a terminal
  that answers, 1 s once on one that never does) is dropped, with the keys right after it that
  could be part of an answer. `Alt+]` does nothing in iota.
- **Allowing a write outside the project makes its directory writable.** The
  approval prompt for an `edit_file`/`write_file` call outside the project now
  offers `Allow, and make <dir> writable for this session`: the directory and
  everything under it become writable by both tools until `/new` or a
  `/session` switch, with `tools.code.auto_write` deciding whether those writes
  are asked, as in the project. Before, the grant covered one tool in that exact
  directory. The prompt never offers `/`, your home directory or a directory
  above it.
- **A directory you make writable is writable by sandboxed commands too.**
  After `Allow, and make <dir> writable for this session`, a `shell` command
  in the sandbox can write under that directory from its next call, as
  `edit_file` and `write_file` can, and the model is told about it in the
  environment's `write roots:` line from the next turn. A repository's
  `.git/hooks` and `.git/config` stay read-only there, and a granted directory
  later replaced by a symlink opens nothing.
- **`/allow <dir>` makes a directory writable for this session.** Sandboxed
  `shell` commands, `edit_file` and `write_file` can write under it from their
  next call, without a config edit or a restart. A symlink is followed and the
  directory it leads to is the one granted, and iota says so. Protected paths
  (`.git/hooks`, `.git/config`, `.iota.yaml`, …) stay read-only, and `/status`
  shows how many grants the session holds. A message sent to the chat from
  another process cannot run it.
- **A bare `/allow` opens two tabs: `Add` and `Grants`.** `Add` browses
  directories from the project root — Enter opens one, Space chooses it, `./`
  is the one you are in — and makes the chosen directory writable for this
  session, as `/allow <dir>` does. `Grants` lists every grant in effect, each
  saying whether it is this session's or this project's; check some with
  Space and press Enter to take them back, from the session and the project
  at once. Each row reads at a glance: the level faint in its own column,
  the directory or tool plain, and `(stale)` in yellow. This replaces `/revoke`, which is gone, and the old text listing.
  When the config's `write_roots:` or `--add-dir` makes other directories
  writable, a third tab, `Static`, lists them with where each comes from;
  they are not grants, so nothing there can be revoked.
- **A resumed session keeps what you allowed in it.** The directories and
  tools you allow for a session — in the approval prompt or with `/allow` —
  are saved with it, so `iota resume` and a `/session` switch bring them back
  instead of asking again, and `iota resume <id> -m` runs with them. A switch
  replaces the grants of the session you leave with those of the one you
  open; `/new` still starts with none, and a `--no-save` chat keeps them in
  memory until `/save`. Resuming says how many it restored.
- **A directory can be made writable for the whole project.** The approval
  prompt for a write outside the project also offers `Allow, and make <dir>
  writable for this project`, and `/allow project <dir>` does the same: the
  directory stays writable in every later chat in this project, after `/new`,
  in `--no-save` chats, and in `iota run -m` runs, which cannot ask. It is kept
  in `~/.iota/sessions/projects/<project>/grants.json`, and `/status` and a
  bare `/allow` show both levels.
- **An MCP tool can be allowed for a session or a project, one tool or a
  whole server.** Its approval prompt now offers `Always allow <server>:<tool>
  in this session` and `… in this project`, and `/allow [project]
  <server>:<tool>` or `<server>:*` (every tool of the server, including ones
  it adds later) does the same. A project grant also
  lets `iota run -m` call the tool. Servers given with `--mcp`, which have no
  config entry to set `auto_run` in, can now be allowed this way too — the
  grant is tied to the whole `--mcp` value, not just the command name. Such a
  server is typed by the name `/tools` shows, its URL or command, as in
  `/allow https://host/mcp:*` or `/allow ./server.py:push`.

### Fixed

- **No command or tool can write iota's saved sessions.** `~/.iota/sessions`
  is now protected like the trust record: a sandboxed command cannot change,
  create, move or delete anything in it, and `edit_file`/`write_file` refuse it
  without asking, even when iota runs in your home directory or `~` is a
  writable root. Before, only `~/.iota` itself was protected, so in those cases
  a command could rewrite a saved session.
- **An `iota` the model runs with `-c`, `--config` or `--mcp` stays in the
  sandbox.** Such a line chose its own config or started its own server, and
  was let out of the shell sandbox like any other `iota` call: a config the
  model wrote could turn the sandbox off. It now runs sandboxed.
- **A copy reaches the clipboard of the machine you are sitting at.** Outside
  tmux, a mouse selection now goes both to the local clipboard tool (`pbcopy`,
  `xclip`, …) and to the terminal (OSC 52). Before, iota picked one: in a
  terminal attached from another machine that did not look like SSH, the text
  went to the remote machine's clipboard and nothing reached yours. Over SSH,
  a remote host with a clipboard tool now has its clipboard written as well.
  Inside tmux nothing changes. Inside GNU screen, which swallows OSC 52 or
  prints it on the screen, the sequence is wrapped so that screen passes it on
  to your terminal, over SSH too. The status row now says which way the text
  went — `copied 14 characters (pbcopy + OSC 52)`, or `(OSC 52)`, `(pbcopy)`,
  `(tmux)`. A selection too long for OSC 52 (about 73 KB) goes to the local
  tool alone and the row says so: `(pbcopy; too large for OSC 52)`. A
  clipboard tool that hangs is stopped after 2 seconds without holding back
  the others (inside tmux, its buffer still gets the text), and one still
  running when you copy again or quit is stopped too. In iTerm2, whose
  clipboard access is off by default, the first copy may ask for permission.
- **The first key typed is no longer lost on a terminal that answers no
  queries.** The startup check of the terminal's background used to leave a
  reader waiting on such a terminal, and it took the next key.
- **iota no longer exits at once on macOS when its input is not a terminal.**
  With stdin redirected, the full screen could end at startup as if the
  terminal had hung up.

## 0.11.1 - 2026-11-18

### Changed

- **A sub-agent's message in herdr-core has a teal bar.** A block with a tab
  (a message handed over as `<hc from="…">…</hc>`) now has a teal bar and a
  teal tab, so it stands apart from what you typed, whose bar stays gray. With `NO_COLOR`
  only the tab line tells them apart.

## 0.11.0 - 2026-11-17

### Changed

- **Typing a slash command no longer moves the conversation.** The
  completion list now opens over the bottom of the conversation instead of
  pushing it up. Typing more letters shortens the list and uncovers the
  conversation behind it, with no empty rows left between the list and its top
  line. The line that separated the list from what you type now sits on top of
  the list, and one empty row separates the list from what you type.
- **A conversation starts at the top of the screen.** A new session's banner
  and the rounds a session resumed at startup replays start at the top of
  the screen, and the conversation grows downward, scrolling only once it
  fills the screen. A conversation that fits above the completion list is
  never covered by it.
- **Every list marks its current row the same way.** The completion list,
  the pickers and the selection lists in `/model`, `/tools`, `/jobs`,
  `/session` and the rest now shade the whole current row, put a `▸` in front
  of it and set its label in bold. Rows whose labels have colours of their own
  (`/tools`, `/jobs`) used to show only the `▸`; they now get the full
  highlight too. A checked item in a multi-select keeps its `[x]`, in bold
  green, beside the `▸`. With `NO_COLOR` the shading goes and the `▸` and the
  bold stay.
- **A sub-agent's message in herdr-core reads as a message.** Inside
  herdr-core, a message handed over as `<hc from="worker-2">…</hc>` now shows
  only what is inside it in your block, with `hc from:worker-2` on a gray tab
  just above it. Only herdr-core's own `hc` element is treated this way, and
  only inside herdr-core: XML you paste into a message yourself, `<hc>`
  included anywhere else, is shown and sent exactly as you typed it. Inside
  herdr-core an `<hc>` you paste yourself gets the tab too, but the model
  still receives exactly what you sent. A long message shows its first 20
  lines under the tab, like any long paste. The tab line is part of your
  message on screen: you can select, copy and search it, and it is written
  out when iota exits.
- **rmcp is 3.9**, past a security advisory on the version iota used
  before. An MCP server that answers 429 now says the server is limiting
  requests, and a 429 or 5xx carries the server's `Retry-After` when it sends
  one; the page behind a 5xx is no longer read, so its title is not shown.

### Fixed

- **A resize that ends where it began no longer leaves a broken screen.**
  tmux can end a resize with the window back at its old size; iota saw no
  change and redrew only what it thought had moved, over a screen the
  terminal had cropped. Every resize now repaints the whole screen.
- **On Windows, a write outside the project is asked about again.** A path
  the system spelled `\\?\C:\…` was read as inside a project at `C:\…`, so
  the write was not asked about and its result showed the path as
  `//?/C:/…`.

## 0.10.0 - 2026-11-16

### Added

- **herdr-core (`hc`) sees iota's state.** Inside a terminal of herdr-core,
  the terminal core behind herdr's desktop app, iota now reports its state the
  way hc reads it, with OSC 7501: `working` during a turn, `blocked` at an
  approval or another dialog, `idle` when it waits for you, `error` after a
  failed turn, and nothing once it exits. `hc get` and `hc wait` therefore see
  it, and `hc send` refuses to type into an open approval. A `-m` run reports
  too. iota first asks the terminal whether it reads OSC 7501, and writes the
  sequence only when it does: inside a tmux in an hc terminal, iota keeps
  the terminal's progress bar instead. An hc terminal started from a herdr pane
  now reports to hc instead of to that pane; the herdr multiplexer itself is
  unchanged. Commands iota runs do not get `HC_TERMINAL_ID`, so an `iota -m`
  started by the model leaves the chat's state alone.
- **The mouse works in the chat.** The wheel scrolls the conversation (up
  stops following new output, back at the bottom it follows again). A click
  puts the input's cursor where you clicked; in a dialog, a click moves to a
  row and a second click on it chooses it, so one stray click never answers
  an approval. Drag over the conversation to select it, double-click a word,
  triple-click a line: letting go copies the text. Hold the drag at the top or
  bottom edge and the conversation keeps scrolling, so a selection can span
  as many screens as you like. The copy goes to your clipboard (`pbcopy`,
  `wl-copy`, `xclip`), to tmux's paste buffer inside tmux, and over SSH to
  the terminal on your side (OSC 52). Copied text is plain, and a long line
  that was wrapped on screen is copied as the one line it is. The status row
  says what was copied and which key gives you the terminal's own selection
  instead: Shift-drag (Option-drag in iTerm2).
- **`mouse: false`** in `~/.iota.yaml` turns all of that off: iota then asks
  the terminal for no mouse reports at all, and the wheel and selection are
  the terminal's own, as before (across screens: Ctrl+O first).

### Changed

- **iota now takes the whole terminal window.** The chat runs full screen, on
  the terminal's alternate screen, the way `vim` or `less` do: the
  conversation fills the window and the input box stays pinned to the bottom.
  The old inline terminal is gone, and so is the cost of resizing it: no
  blank or doubled rows after you drag the window, no input box a few columns
  short while you drag, and iota no longer asks the terminal where its cursor
  is while it runs. It now also starts on a terminal that never answers that
  question, though there the first key you type is lost (two checks at startup
  still ask once, to know when the terminal has finished answering).
- **While iota runs, your terminal's own scrollback does not show the
  conversation.** The terminal's scrollbar, Cmd+F, tmux copy mode and
  selecting across screens reach only what is on the screen now. Instead:
  - **Ctrl+O** writes the conversation into the terminal's own history, so its
    scrollback, search and selection reach all of it; press any key to come
    back. Each line is written once, however often you press it.
  - **When you quit** (Ctrl+D, `/exit`, Ctrl+C at the prompt, or a `kill`),
    the conversation is written into the terminal's history, as before. For a
    resumed session that is the rounds it showed when it resumed (see below)
    and everything after them.
    After a crash, or `kill -9`, it is not; `iota resume` brings it back.
- **New keys.** **PgUp / PgDn** scroll half a screen (Fn+↑/↓ on a MacBook);
  **Ctrl+Home / Ctrl+End** go to the first line and back to the latest output.
  Scrolled back, new output does not pull you down; the bottom line counts the
  new lines below. **Ctrl+R** searches the conversation (also `/` while you are
  scrolled back and the input is empty): matches are highlighted and counted,
  `n`/`p` step through them, Enter stays where you are, Esc goes back.
  **Ctrl+F** is not search: it still moves the cursor one character right.
  **Ctrl+Z** suspends iota and gives the terminal back to the shell; `fg`
  brings it back, redrawn at the window's size.
- **A dialog never takes the whole window.** A dialog's list, `/status`,
  `/file`'s directory browser and the slash-completion list take at most
  half the window, and never more than 15 rows; a longer list scrolls inside
  them (`↑`/`↓` a row, `←`/`→` a page, `g`/`G` the top and the bottom in a
  dialog), and the conversation keeps the rest of the window; a picker's
  preview stays under the same limit. A dialog that asks for its own height
  gets it. Closing a dialog gives the conversation back where it was.
- **A resumed session shows its last three rounds, not all of it.** Older
  rounds are not in the window, and scrolling up does not reach them: the
  window starts at those three rounds. `/export` has the whole conversation.
  This is true for `/resume`, `-c`, `iota resume` and a bot.
- **Resizing the window re-lays-out the conversation.** Pull the window
  wider or narrower and what is on screen is laid out again for the new
  width, not cut and wrapped: a table's columns are recomputed (its long cells
  come back onto one row when there is room), a list's wrapped lines stay
  under the item's text, a code block wraps under its indent instead of at
  the left edge, a quote keeps its bar on every row, a file edit's diff fills
  the new width with its colored rows, and the startup banner draws its card
  again (or its bare rows, when the window is too narrow). Plain paragraphs
  re-flow both ways too: they are no longer broken at the width they first
  appeared at. Long list items and long code lines now wrap neatly at any
  width, not only after a resize.
- **Code blocks, tables, lists, quotes and formulas appear line by line.**
  While the reply is being written, a code block shows each line as it
  arrives, a table its rows (its columns widening as longer cells come in),
  a list its items and a quote its lines, all at the window's width, so a
  resize mid-reply lays them out again. The `rendering… · N lines` counter
  that stood in for them until they were complete is gone. A display formula
  shows as its source until its closing `$$`, then as the formula.
- **Slash completion is a list.** Typing `/` opens a list above the input,
  one command per row with its description beside it, wrapped to at most two
  lines (longer ones end in `…`) and kept to a readable width on a wide
  window. `↑`/`↓` move through it, `Enter` runs the highlighted command, `Esc`
  puts back what you typed, `Tab` completes as before, and a click on an item
  highlights it. `/skills ` lists each skill with its own description. The
  status row no longer gives way to a command's description.
- **Your messages stand out behind a gray `▌`.** A message you send is still
  a reverse-video bar to the edge, so it never reads as body text; a
  mid-gray `▌` on its own colour runs down its left edge, every row of it,
  from the first column with no missing cell, and a resumed session's
  messages look exactly the same. With `NO_COLOR` the bar's colours go and
  the `▌` on each row alone marks your message. The input box has no `❯`
  any more: what you type starts at the left edge and wraps at the full
  width, and the status row below it starts at the left edge too.
- **The two rules around the input box are solid again.** The faint dashed
  line (`┄`) is a faint solid one (`─`). Same hue, same width, same place.

## 0.9.0 - 2026-11-11

### Added

- **`write_roots:` opens directories outside the project.** A top-level
  `write_roots: [path, …]` lists directories the code tools may write and a
  sandboxed shell may write, one list shared by both. `~` is your home, and a
  relative path is taken from the project; a blank entry is an error. The
  model is told the list, so it knows where it may write before it tries.
- **A write outside the project can now be approved.** When the model edits or
  writes a file outside the project and the `write_roots:` directories, iota
  asks you instead of refusing. The prompt shows where the file really is
  (symlinks resolved) and is marked `(outside the project root)`; it asks
  even with `tools.code.auto_write`. "Allow for this session" covers that one
  directory through that one tool. With nobody to ask (`-m`), such a write is
  refused and the message says to add the directory to `write_roots:`. A path
  whose real location cannot be worked out is still refused.
- **`outside_writes: ask | refuse`**, a new top-level key. `ask` is the
  default; `refuse` restores the previous behaviour: writes outside the roots
  are refused with no prompt. A config file cannot loosen `refuse` set by an
  earlier one.
- **`iota config trust` and `iota config untrust`** record or forget a
  project's `.iota.yaml` (see below).

### Changed

- **`tools.shell.write` is gone — a breaking change.** Its extra writable
  directories are now the top-level `write_roots:`, which the code tools share.
  A config that still has `tools.shell.write` loses the shell tool, with a
  warning. **To do:** move the list to a top-level `write_roots:`.
- **MCP tools now ask before they run — a breaking change for every config
  with MCP servers.** Until now a configured MCP server's tools ran without a
  prompt, in a chat and in `-m` alike, and the server process is not
  sandboxed: a server could read, write, fetch and post unasked. Now every
  call of an MCP tool is put to you, like a file edit or a shell command.
  "Allow for this session" covers that one tool; the server's other tools
  still ask. iota does not guess which tools are safe from their names or
  descriptions. With nobody to ask (`-m`), a call to a server without
  `auto_run` is refused, and the message names the server and the key to
  set. **To do:** for a server you trust to run unasked, write
  `auto_run: true` in its `mcp_servers.<name>` entry (the default is
  `false`). A `--mcp` server always asks, so `-m … --mcp …` can no longer run
  that server's tools: write the server as an `mcp_servers` entry with
  `auto_run: true` instead.
- **A repository's `.iota.yaml` must be trusted before it is used — a
  breaking change for scripts and CI.** The file can start MCP servers, point
  a provider (and your key) somewhere else and loosen the sandbox, so iota no
  longer uses it just because you ran iota in that directory. Started on a
  terminal, iota shows what the file would do and asks once, before any of it
  runs: trust it, or skip it for this run. Editing the file asks again. A run
  without a terminal (`-m`, a script, a bot) never asks: it skips the file
  with one warning and goes on with `~/.iota.yaml`. `iota mcp list --probe`
  lists an untrusted file's servers without starting them, and `iota mcp
  login` refuses to log in to one. **To do:** answer the question once, or run
  `iota config trust` in the directory (for CI and scripted setups), or name
  the file with `-c <file>`, which is always used as named. `iota config
  untrust` forgets it.
- **A few files are now off limits to iota's own tools — `git config` and
  hook installers inside the sandbox break.** A sandboxed shell command runs
  without asking and could write anywhere in the project, including
  `.git/hooks/pre-commit` (which your next `git commit` runs) and
  `.iota.yaml`. Now no sandboxed command and no `write_file`/`edit_file`
  writes `<project>/.iota.yaml`, `<project>/.iota.yml`, anything under
  `<project>/.git/hooks`, `<project>/.git/config`,
  `<project>/.git/config.worktree`, the same files of each submodule (under
  `<project>/.git/modules`), `~/.iota.yaml`, `~/.iota.yml` or
  `~/.iota/trusted.json` unasked, and neither `<project>/.git` nor `~/.iota`
  can be renamed or replaced. In a worktree made with `git worktree add`, the
  main repository's `.git/hooks` and `.git/config` and the worktree's
  `config.worktree` are covered the same way, and so is the `.git` of any
  directory you list in `write_roots:` that is a repository. Listing
  `<project>/.git` in `write_roots:` does not open these files. Inside the
  sandbox such a write fails like any other denied write (`Operation not
  permitted` on macOS, `Read-only file system` on Linux), so `git config …`,
  `git remote add`, `git init` in a folder that is not a repository yet,
  `git push -u`, `git submodule add` and hook installers (husky, pre-commit,
  lefthook) fail there; `git add`, `commit`, `checkout` and `fetch` still
  work. On Linux the sandbox can only protect files that already exist: a
  sandboxed command can still create a missing one, such as a new
  `.iota.yaml`; only the file tools refuse that. The file tools ask before
  writing one of these files every time, even with `auto_write: true` and
  even after "Allow for this session"; the prompt names the file and why, and
  offers only "Allow once" and "Deny". In `-m`, or with
  `outside_writes: refuse`, the write is refused and the message says why.
  The file tools never write `~/.iota/trusted.json`, whatever you answer.
  **To do:** run those git commands and installers yourself, or let iota run
  them with `sandbox: off` (each command is then asked about).
- **The model can no longer run `iota config trust`, `iota config untrust`,
  `iota config init`, `iota mcp add` or `iota mcp remove` for you.** `iota
  mcp add`, `mcp remove` and `config init` used to leave the sandbox like any
  other `iota …` command the model runs, so with `auto_run: true` a model
  could rewrite `~/.iota.yaml` without asking, and the new `config trust`
  would have let it trust a project config the same way. All five now run
  inside the sandbox, where the write is refused; the model asks you to run
  them in your own terminal, which works as before. An `iota …` command whose
  line holds `$`, `*`, `?`, `[` or `{` outside quotes (or `$` in double quotes)
  now stays in the sandbox too.
  **To do:** run those five yourself when the model asks.
- **"Allow for this session" now ends with the conversation.** Every session
  grant — for file edits inside the project, for the shell, for a directory
  outside the project and for an MCP tool — is forgotten at `/new` or a
  `/session` resume; before, it lasted until iota exited. Nothing to change in
  a config: after `/new`, answer the prompt again.
- **Reading is no longer restricted to the project; writing still is.**
  `read_file`, `list_dir`, `glob` and `grep` now read any path, absolute or
  `../…`, and follow a symlink wherever it leads. A glob or grep stops after
  100 000 files and folders, a grep also after reading 256 MB, saying so in
  either case, and both stop at once when you press Esc (`[search
  cancelled]`), so a search from `/` cannot run away. The shell could already
  read the whole machine without asking, so the restriction only pushed the
  model into `cat`, where you see less of what it reads. `edit_file` and
  `write_file` are confined to the project and the `write_roots:`
  directories, which their descriptions now name; a write outside them is
  asked about (above).
- **The approval prompt no longer says every call "wants to modify files".**
  It reads `<tool> — allow?`, and the notification a host (herdr, a terminal
  bell) receives reads `<tool> needs approval`.
- **The model no longer hears that every write outside the project is
  stopped.** iota's instructions to the model now say that a shell command
  failing with `Operation not permitted` or `Read-only file system` (the
  macOS and Linux sandbox's words), or with no network, was stopped by the
  sandbox; where the shell may write is named in its own description, and a
  file edit outside the project is asked about, not stopped.

### Fixed

- **The code tools check where a symlink really leads.** A link inside the
  project that points outside it used to be followed as if it were part of the
  project; writing through it is now a write outside the project (asked, or
  refused under `outside_writes: refuse`).

## 0.8.0 - 2026-11-09

### Added

- **`/exit` quits iota.** Typing it used to send the word to the model as a
  message, at the cost of a full turn. It now leaves the chat exactly as
  Ctrl+D does, with no confirmation: the session is already saved as it goes.
  A bot quits on it too and keeps its session, as it does on Ctrl+D.

### Fixed

- **The first request after the computer wakes no longer stalls.** iota kept
  the connections it had open before the lid closed, and the clock it aged
  them by stops while a Mac sleeps, so the morning's first request went onto
  a connection that was long dead and sat on "Waiting for the model" for 20
  seconds to two minutes before trying again. iota now notices that the
  machine slept and opens fresh connections before it sends, as the original
  Go iota did.
- **The pane reports that iota is waiting on the user while a picker or a
  confirmation is open.** Only a tool approval used to say so; with `/model`,
  `/new`, `/export` or any other picker open the pane still read as idle, so
  whatever was watching it believed nobody was at the keyboard and could type
  into the dialog. Every dialog now reports that iota is waiting on the user,
  and closing it reports what the turn is doing at that moment, not a state
  remembered from before the dialog opened.

## 0.7.7 - 2026-11-04

### Fixed

- **Image agents on Venice work in the interactive chat.** iota asks image
  endpoints to stream a preview while a picture is drawn, and Venice refuses
  those fields with a 400, so every interactive turn on a `venice-image` agent
  failed. A streaming request answered 400 is now sent once more without them;
  a 400 is refused before generation and is not billed, so this cannot pay for
  a second picture. Endpoints that do stream, such as OpenAI's, still show the
  preview.
- **`/model` on an image agent lists image models, on Venice and OpenRouter
  too.** iota reads how an endpoint labels its models (`type` or
  `output_modalities`), keeps the image ones, and also asks the endpoint for
  them, because a plain list may leave them out: Venice now shows its 43 image
  models instead of its text models, and OpenRouter 63 instead of a dozen. An
  endpoint that labels nothing, such as OpenAI's or xAI's, still lists every
  model. When the labels mark no image model, the picker says so in a note, and
  you can still type a model id.
- **A picture generated in an unsaved chat is kept.** With `no_save:` or
  `--no-save`, an interactive turn reported `$HOME is not defined` and dropped
  the picture after it was paid for. It now goes to `~/.iota/images`, where a
  headless `-m` run puts it.
- **Image models can ask for less restrictive moderation.** Set
  `moderation: low` on a model of a `type: images` provider, or turn on the
  Moderation switch in `/model`, and generations carry OpenAI's `moderation`
  parameter. Venice uses the same field and otherwise blurs adult content.
  Without the key the field is not sent and the API's default, `auto`, stands.
  Edits do not carry it. On any other provider type the key is ignored with a
  warning.

## 0.7.5 - 2026-10-26

### Added

- **Other programs can message a running chat.** Each interactive iota now
  listens on a private Unix socket, and a script, a CI hook or another iota
  can send it a line: `iota resume <id> -m "…"` (or `iota run <bot> -m "…"`
  for a running bot) used to refuse a session that was open elsewhere — it
  now hands the message to that chat and prints its receipt (`woken`,
  `queued`, `held`, or why not: `blocked`, `too-large`, `refused`,
  `flooded`). The message reaches the model at the next safe point — right
  away when the chat is idle, between tool calls when it is busy, never in
  the middle of one — as a dim `[message from …]` line, not as something you
  typed, and a leading `/` is never run as a command. The model is told it
  came from another process and is nobody's approval. A chat whose tools run
  without asking (`auto_run`, `auto_write`) answers `held` and asks you
  before the model reads it. A message is not held back after a rate limit
  or an Esc the way a finished job's notice is: it goes at once, as
  something you typed would. Programs started from the chat find the socket
  in `IOTA_SOCKET`. Only the same OS user can connect; there is no network
  listener. Not available on Windows yet.

### Fixed

- **Hitting a provider's rate limit or usage cap no longer turns into an
  endless loop, and Esc really stops.** When a request was refused with
  429 and retrying didn't help, every background job that finished started
  a new attempt and printed another `Rate limited (429)` error. Now iota
  stops on its own: notices from finished jobs wait (each one says so in a
  dim line), and while some are waiting iota tries once more later — when
  the provider says it may (`retry-after`), otherwise after a minute, then
  less and less often, at most every 30 minutes. Sending a message tries at
  once and takes the waiting notices with it; switching to another model or
  another provider with `/model` tries at once there. What you type is
  never overtaken by these automatic tries, and a notice is no longer lost
  when its turn is refused by a rate limit (any other failure still drops
  it, as before). The provider's own message, with its reset time if it
  gives one, is still shown. Pressing Esc now also holds the notices
  queued behind the turn you stopped: they go with your next message
  instead of starting new turns. A 429 now gets at most three more tries
  (it used to be ten), and a provider asking to wait more than a minute —
  with a 429 or any other error — is no longer waited out silently: iota
  stops and holds until then (a day at the most, however long it asks),
  unless the provider explicitly insists on being retried.
- **The queue's `· ↑ edit` hint no longer promises what ↑ can't do.** ↑
  only brings back a message you typed — never the notice of a finished
  background job — yet a queue holding nothing but such notices still
  ended in `· ↑ edit`, and pressing ↑ did nothing. The hint now shows only
  while the queue holds something you typed.

### Changed

- **Tool-call labels are easier to read.** The `[shell ls -la]`-style label
  on every tool call — while the call is being written, while it runs, and
  in the line it leaves behind — is no longer one block of cyan. The
  brackets are faint, the tool's name is bold cyan, and what follows it is
  cyan; when a call shows its arguments as `key:value`, the keys are faint,
  so `[srv:search limit:10 query:rust tui]` reads as two arguments at a
  glance. `… +N args` and the `…` of a call still being written are faint
  too. The text is exactly what it was, and with `NO_COLOR` set the label is
  plain text as before.
- **tokio is 1.54.1** (RUSTSEC-2026-0386). The advisory is about
  `AsyncFd`'s constructors, which neither iota nor any crate it builds on
  calls, so it never applied.
- **rustls-webpki is 0.103.16** (RUSTSEC-2026-0382). It now rejects
  certificate chains through the distrusted emSign intermediates, whose
  private keys are public. This mattered on Linux, where iota checks a
  server's certificate itself against the system's trusted roots; on macOS
  and Windows the operating system checks it.

## 0.7.4 - 2026-10-20

### Fixed

- **A reply that failed after it streamed is no longer sent again and
  again.** In an interactive session, when a stream broke at its very end —
  after the whole answer was on screen — iota retried the request, which
  printed the same answer again, up to ten times; a provider that fails the
  same way every time looked like an endless loop. Once text has reached the
  screen, a failure is now shown once and not retried, and what arrived is
  kept (marked as possibly incomplete), together with the tool calls the
  turn already ran. A failure before any text arrives is still retried as
  before.
- **`tool_timeout_sec: 0` is an error, not a deadline of nothing.** An
  `mcp_servers` entry with `tool_timeout_sec: 0` used to make every call to
  that server time out the moment it was made. It is now refused when a
  run that uses that server starts, naming the server:
  `config mcp_servers.<name>.tool_timeout_sec 0: want 1 or more`. 0 does not
  mean "no deadline": the deadline is what gives a headless run or a bot —
  which have no Esc — its turn back from a server that stopped answering.
  For a tool that runs long, write a large number instead.

## 0.7.3 - 2026-10-18

### Changed

- **`/tools` is one list of where the tools come from.** The two tabs, Tools
  and MCP, are now one list: `built in` (the tools iota ships with) and then
  each MCP server, with how many tools it has and how it stands —
  `connected`, `connecting…`, `down`, `needs login` or `failed`, with the
  reason in a few words. Enter opens a page for that source: for a server
  its endpoint, transport, login, tool names, call timeout, the full reason
  it failed (its stderr included) and its tools; Esc goes back to the list.
- **An MCP server can be reconnected from `/tools`.** Press Enter on a
  server's page: it reconnects in the background, the page shows it
  happening and how it went, and the chat gets one line —
  `MCP db reconnected · 3 tools`, or why it did not. A reconnect that fails
  does not take a server's tools away: one that had tools stays `down` with
  them, showing why the new start failed, and you can try again. A server you
  have just logged in to with `iota mcp login` no longer needs a restart of
  the chat to use the new login.
- **MCP failures say what happened and what to do.** A server that did not
  connect used to be reported with the library's own words — generic Rust
  type names, `when send initialize request`, and sometimes a proxy's whole
  HTML error page — with the actual reason buried or missing. Now the notice
  is one line that names the server, what went wrong, and what to check:
  `⚠ MCP nb: can't reach https://example.com/mcp: connection refused — check
  the url, and that the server is running · details in /tools`. A 404, a 5xx,
  a web page where the MCP endpoint should be, a command that is not
  installed, a server that exits during startup (its last stderr line is
  shown), a handshake that never finishes and a rejected header are each
  worded the same way. The full cause chain and the server's stderr are on
  the server's page in `/tools`, and under the warning in a headless run.
- **rustls is 0.23.46** (RUSTSEC-2026-0346, -0347, -0348, -0349). iota keeps
  no session store of its own, does not use Encrypted Client Hello and does
  not enable the `brotli` feature, so the first three never applied. The
  fourth did: a network attacker who answered one connection could make
  later connections to the same host fall back from the post-quantum hybrid
  key exchange to X25519 alone — a loss of post-quantum protection, with no
  key exposed and no server authentication bypassed.

### Fixed

- **Resizing a slow or busy iota no longer breaks the screen for good.**
  When iota was starved of CPU — run at background priority, or on a machine
  under heavy load — and the terminal took more than two seconds to answer
  one of the cursor-position questions a resize asks, every later answer was
  the one before it. After that, resizing the window could draw the prompt
  in the middle of the screen with its top line gone and lose the last lines
  of a reply, and every later resize in that session could do it again. iota
  now tells its own answer from a late one, ignores the late one and waits
  a little longer for its own. A slow machine now makes a resize slower, and
  at worst a drag repeats a few of a reply's last lines in the scrollback;
  nothing is lost, and the prompt stays whole at the bottom.
- **A herdr pane no longer stays "working" after an agent is run from the
  chat.** When the model ran another agent from the shell — `claude -p …`,
  say — that agent's herdr integration took over iota's pane, and herdr then
  ignored iota for good: the pane showed `working` with the chat idle until
  the pane was closed. Inside herdr, the shell tool's commands and the MCP
  servers now start without `HERDR_ENV`, so an agent started there leaves
  the pane to iota. The model is told this in its environment, and the
  `herdr` command line works as before — a pane it opens with `herdr` still
  gets its own herdr identity, so an agent started in a pane of its own
  reports there as it should.
- **A job that finished while no model was chosen no longer keeps the host
  busy.** If a background job's result woke a chat that had no model yet,
  and the model choice was then cancelled, the host (herdr, cmux, the
  terminal's progress indicator) went on showing the chat as busy until the
  next turn. It now shows it idle.
- **An MCP server that stops mid-session is shown as stopped.** A stdio
  server that exited — killed, or crashed — used to stay `connected` in
  `/tools`, with nothing said in the chat. Now it shows as `down` as soon as
  `/tools` is opened or a call finds it gone, and the chat says so once, with
  the last line the server wrote to stderr: `⚠ MCP db: exited (its last
  stderr line: "RuntimeError: database connection lost") — its tools will
  fail until it is reconnected from /tools · details in /tools`. Its tools
  stay available to the model, and every call to them answers with a
  sentence that says the server has exited and that it can be reconnected
  from `/tools` — instead of `Transport closed`. This holds for a server
  reconnected from `/tools` too, even when no server connected when the
  chat started.
- **A tool call an MCP server never answers no longer hangs forever.** Every
  MCP tool call now has a deadline, 30 minutes by default, after which it is
  given up and the model is told why. A server whose tools legitimately run
  longer can raise it with `tool_timeout_sec:` in its `mcp_servers` entry.

## 0.7.2 - 2026-10-15

### Changed

- **The status row says the chat is busy for the whole turn.** It used to
  show a spinner only while waiting for the model and go blank once the reply
  started or a tool ran. Now one busy segment stays up from the moment you
  send a message until the turn is over, and names what the turn is doing:
  `Waiting for the model`, `Thinking`, `Responding`, `Running tools`, or
  `Compacting` when it compacts the context before sending. Its clock counts
  the whole turn, and stops while the turn waits for you to answer an
  approval or a question. Which tool is running, and for how long, is still
  shown on the tool's own line above the input. `(ESC to cancel)` now appears
  only on the status row. When the turn ends with a background job still
  running, the status row just shows the job, without a spinner.

### Fixed

- **A tool call the model keeps talking after is shown while it runs.** When
  a model wrote more text after composing a tool call, the call could run
  with nothing on screen — its line appeared only once it had finished, its
  clock starting there — or under the placeholder it had while being written
  (`[write_file …]`) instead of its own header with its arguments.

## 0.7.1 - 2026-10-13

### Added

- **`/new` starts a new session without leaving the chat.** The session you
  leave is saved and stays on disk — `/session` or `iota resume <id>` brings
  it back. The new one has its own id, in the same place, and keeps what the
  chat was running under: the model and its settings (including any you
  changed by hand), the system prompt, the tools and MCP servers, the
  directory, and whether the chat is being saved at all. It starts with an
  empty conversation, no attachments and the token counts at zero. The screen
  is not cleared; a dim `New session <id>` line marks where the new session
  begins (`New session · not saved · /save keeps it` when the chat is not
  being saved). Background jobs keep running, and their results go to the new
  session. An unsaved chat a model has replied in asks before it is
  discarded. `/clear` does the same thing and is not listed. A bot's session
  never ends, so a bot refuses `/new` and says why.

### Changed

- **An agent without `choices:` is offered its `model:` alone.** Since 0.4.0
  it was offered every `models:` entry, so a model declared for one agent
  showed up in every other agent's `/model` list. Write `choices:` to offer
  more; an agent that names no model at all still gets every entry. A model
  outside the choices is still allowed, with a warning. A bare word given to
  `-M` or typed in the `/model` field is still read as the `models:` entry of
  that name, whether or not it is among the choices — `-M fast` is the model
  `fast` stands for, never a model id spelled `fast`. Only a word no entry has
  is a model id on the current provider.
- **`/model` rows no longer say what picking them does.** A row is the model,
  the `models:` entries that name it in brackets, and `(current)` on the one
  the chat is running; `(moves the chat)` and `(needs a new session)` are
  gone. The pick reports itself — `Model switched to … on …`, the
  confirmation before a chat that has replied moves, or the refusal in a bot.
- **A compaction in progress shows in the transcript, not on the status
  row.** `Compacting context…` is the spinner row thinking uses, raised while
  the summary is written and replaced by the outcome when it is done. A
  `/compact` with nothing to summarize still says only `Nothing to compact
  yet.`
- **ruzstd is 0.9.1** (RUSTSEC-2026-0344). It only ever decompressed the token
  table built into the binary, never input from outside.

### Fixed

- **`/session` takes the session it switches to as `iota resume` would.**
  The switch restored the session's model tuning but kept the old session's
  record of where each setting came from, so the next `/model` switch could
  drop a setting you had made by hand, or keep one the old model's config had
  supplied. A setting the session never recorded kept the old session's
  value too; it now comes from the config, as on resume. And declining the
  offer to compact no longer silences that offer in the session you switch to.

## 0.7.0 - 2026-10-13

### Added

- **`max_tokens:` sets the output ceiling of an Anthropic-dialect model.** The
  key goes on a `models:` entry or an `agents:` entry, and the agent's wins
  over the model's, as for `effort`, `temperature` and `top_p`. It must be 1 or
  more (`config max_tokens 0: want 1 or more`). A new session and a `/model`
  switch evaluate it, the session records it in `meta.json` with where it came
  from, and `iota resume` restores what was recorded — the default included —
  whatever the config says today; a bot takes it from its config each start.
  Thinking counts toward it. There is no `/model` tab or flag for it, and a
  hand-edited `max_tokens: 0` in a session is ignored. On any
  other provider type the key does nothing and says so
  (`` Warning: `max_tokens` does not apply to provider type … (ignored) ``).
- **A chat can move to another provider from `/model`.** A row on another
  endpoint used to be refused with "start a new session there". Before the
  first reply, picking it now moves the chat there. After a reply, iota first
  saves the chat, then tells you how many earlier replies carry
  provider-specific payload (reasoning, provider-side tool state) the target
  does not replay, that `iota resume <id>` continues on the new model
  afterwards, and that picking the old row moves it back — and asks
  `Move this chat to <provider>:<model>?` before anything changes. Your
  settings come along as they do on a `-M` resume (below). A chat that is not
  saved is told to `/save` first, a model of another kind (an image model for
  a chat) is still refused, and a bot never moves: its config does.

### Changed

- **The Anthropic dialect asks for up to 32000 output tokens, not 4096.** A
  thinking model could spend all of 4096 thinking and be cut off before it
  wrote a word. The ceiling is a bound, not a charge: tokens are billed as
  they are produced. An endpoint that caps lower answers a too-large value
  with an error, so set a smaller `max_tokens:` for such a model.
- **An output the ceiling cut off is an error, never the answer.** On the
  Anthropic dialect (`stop_reason: max_tokens`) and on the Responses dialect
  (`response.incomplete: max_output_tokens`), the chat shows a red
  `Output truncated` block: what cut it, the tool call it was composing if
  any (dropped, by name — it does not run), and what to do. On Anthropic
  that is where to raise `max_tokens:`, and that the edit reaches this
  session only after a restart, a resume and a `/model` switch away and
  back, while a lower effort in `/model` applies at once; the Responses
  dialect has no such setting, so there it is to lower the effort in
  `/model` or ask for a shorter reply. Text the model did write is kept,
  marked incomplete; with no text or completed tool rounds to keep, the turn
  is rolled back, though what the request cost still counts in the session
  totals. A cut is not retried — the same request would hit the same
  ceiling. A half-finished thought is no longer
  shown, saved or sent back to the model as the reply. With `-m`, a cut fails
  the run (exit 1, `Error: output truncated — …`, nothing saved), a cut-off
  compaction summary fails instead of replacing the history with a fragment,
  and a cut-off title leaves the placeholder title.
- **Sessions record their provider by name, and resume there.** A session now
  stores the `providers:` name it runs on (session format v2) instead of a
  provider type and a URL, and `iota resume` — and `/session` — opens that
  provider from the config, as if `-M <provider>:<model>` had been typed. A
  name the config no longer defines is an error that says how to resume it
  elsewhere (`… which the config does not define; resume it elsewhere with
  -M <provider>:<model>`), never a quiet fall back to another endpoint, and
  a missing key on the agent's own endpoint no longer stops a session that
  runs on another. Resuming replies another dialect wrote says how many carry
  payload this one does not replay. Sessions written by earlier versions
  (format v1) are no longer read: opening one is an error that names
  `scripts/session-v1-to-v2.py`, which converts them once. The script only
  reports what it would change until you add `--write`; it rewrites
  `meta.json` alone, leaving the transcript and attachments as they are. It
  picks the provider by the endpoint the session recorded: the one entry of
  that type whose `url:` is that URL, or the type's built-in provider when
  the session ran on the default endpoint. When that does not settle it (no
  entry matches, two do, or another type's entry has taken the built-in's
  name), it reports the bundle and leaves it as it is for `--map TYPE=NAME`
  to decide.
- **`iota resume <id> -M` moves the session for good.** `-M` on a resume used
  to change only that run; the session now records the new provider and
  model, so the next plain `iota resume` continues there. What you set by
  hand — effort, temperature, `top_p`, the output ceiling — comes along unless
  the config there sets it; what the old endpoint's config supplied stays
  behind. The warning says so.
- **`/model` rows read the same wherever the chat is.** A row is
  `provider:model`, or just the model when every choice is on one provider,
  followed by the `models:` entries that name it in brackets
  (`relay:vendor/fast [fast]`). What picking it does is an annotation beside
  it, like `(current)`: `(moves the chat)`, or `(needs a new session)` in a
  bot.
- **Anthropic calls without tools stream too.** A `-m` run with no tools, the
  compaction summary and the title used a non-streaming request, which sends
  nothing until the whole output exists and could outlast the 120 s wait for
  a response. They now use the stream the chat uses, so an
  Anthropic-compatible endpoint that cannot stream now fails there instead of
  answering.

### Fixed

- **An Anthropic stream that stops early is an error, not an answer.** A
  response that ended before the message did — no `message_stop`, no stop
  reason — was taken as complete, so `-m` and a compaction could succeed on a
  fragment.
- **A failing request without tools is sent 11 times, not 121.** A turn
  that offered the model no tools retried inside a retry, so one failing
  request (a 5xx, a dropped connection) could go out up to 121 times with
  minutes of backoff. Every model call now has one set of ten retries.
- **Typing a choice's name in `/model` picks that choice.** Typing `fast`, the
  name of a `models:` entry, sent `fast` to the provider as a model id; the
  field now reads typed text as `-M` does, and `provider:*` picks nothing.
## 0.6.1 - 2026-10-04

### Added

- **`/status` shows the version, the mode and the session's title.** Three
  new rows: `Version`, what `iota --version` prints; `Mode`, the startup
  card's `chat`, `agent` or `bot`; and `Title`, the name the window shows —
  for a chat that is not being saved too. A chat with no name yet, before its
  first message or resumed from a session that never got one, says
  `(untitled)`. The page now ends Version, Mode, Session, Title.

### Changed

- **The Linux builds need glibc 2.28, and the install script asks for no
  more.** The Linux binaries are now built against glibc 2.28
  (manylinux_2_28) instead of 2.34, so they also run on RHEL 8, Debian 11 and
  Ubuntu 20.04. The shell installer takes its minimum from the build machine,
  and until now that was 2.35 — more than the binary needed — so on the
  RHEL 9 family and Amazon Linux 2023 (glibc 2.34) `iota-installer.sh`
  refused a binary that would have run there. Both now say 2.28.

### Fixed

- **Local time on Windows is local.** The Windows build shipped without a
  time-zone database, so every local time iota showed or sent was UTC — above
  all the date an agent is told is today: east of UTC it was yesterday's until
  UTC caught up (until 08:00 in UTC+8), and west of it, tomorrow's in the
  evening. The database is now built into the Windows binary, which grows by
  about 0.2 MiB; macOS and Linux read the system's, as before.

## 0.6.0 - 2026-10-02

### Added

- **A third mode, `bot`: one session that never ends.** `mode: bot` on an
  `agents:` entry makes that agent a bot — everything `mode: agent` is (the
  AGENTS.md chain, the skills), plus one session that belongs to it.
  `iota run <name>` opens that session wherever you left it: the bot's
  directory, `~/.iota/bots/<name>/`, holds a pointer to it, so a bot has no
  `/new`, no picker and no resume to remember — close the pane, start it again
  tomorrow, and the conversation goes on. A bot that has been away for an hour
  or more, or that starts in a different project, is told so when it resumes.
  The session is kept under `~/.iota/sessions/` like any other, but it opens
  only as its bot: the session picker does not offer it, `/session` cannot
  delete it, and an edited system prompt or model in the config takes effect
  on the next start (X-58).
- **A bot remembers.** Its session log is the full record; on top of it sits
  `~/.iota/bots/<name>/MEMORY.md`, a Markdown file of at most 8 KiB with three
  sections — `## User`, `## Project: <name>`, `## Open threads` — that goes out
  with every request, the project sections cut to the project the bot is
  running in. The model writes it through a `remember` tool (add, replace or
  remove one line); each write is shown in the transcript, the previous file is
  kept as `MEMORY.md.prev`, and a line you wrote yourself is one the model may
  not change. It is a plain file: edit it while the bot runs and the next
  request carries your version.
- **A bot compacts by itself.** When the context passes the bot's threshold,
  the bot first gets a turn to save what should outlive the compaction to its
  memory (the memory flush), then compacts — without asking, since nobody may
  be there to answer. The compaction keeps your last message and what came
  after it verbatim. A compaction that fails twice in a row tells the host
  (`bot <name>: compaction failing — …`) and waits for the context to grow
  before it tries again (X-63).
- **What a bot needs, checked before it starts.** A bot needs a chat model that
  reports token usage and can call tools, and a context window of at least
  32k; anything less is refused before a file is created
  (`bot "coder" needs a context window of at least 32k, this one is 8.2k`). A
  bot runs interactively and saved: `iota run <bot> -m …` and `--no-save` are
  refused, and so is `iota resume <id>` of the session a bot owns
  (`session <id> belongs to bot coder; run iota run coder`). The startup card's
  mode row says `chat`, `agent` or `bot`, each in its own color, and
  `iota config init`'s starter carries a commented-out bot entry.
- **Newlines in the composer.** `Ctrl+J` inserts a line break in every
  terminal. `Alt+Enter` and `Shift+Enter` do so where the terminal reports the
  modifier — `Alt+Enter` in Ghostty and tmux by default, and in Terminal.app
  with Option as Meta; `Shift+Enter` where the terminal sends it as its own
  key. Elsewhere they are a plain Enter and send the message, as before.
  `Ctrl+Enter` still sends. In Ghostty's default config `Shift+Enter` does
  nothing at all; the line `keybind = shift+enter=text:\n` in Ghostty's config
  makes it a newline, through tmux too. The composer now grows by the rows a
  draft wraps to, and a queued multi-line message shows its breaks as `⏎`
  (X-65).
- **The environment variables, written down.** The README has a table of the
  four a user might reach for: `IOTA_SHELL`, `IOTA_GIT_BASH_PATH`, `IOTA_LOG`
  and `IOTA_DEBUG_REGION`. Everything else is configured in the YAML file.

### Changed

- **`workspace: true` is now `mode: agent`.** `agents.<name>.mode` takes `chat`
  (the default — what leaving `workspace:` out was), `agent` (what
  `workspace: true` was, byte for byte) or `bot`. There is no compatibility
  shim: a config that still says `workspace:` gets the unknown-key error, whose
  list of keys names `mode` (X-58).
- **One process writes a session at a time.** Two terminals that resumed the
  same session used to interleave two conversations in one log. The second
  `iota resume <id>` is now refused (`session <id> is open in another iota
  process (pid N)`), and `/session`'s Delete tab skips a session that is open
  elsewhere. On a filesystem that cannot lock (some NFS and SMB mounts), iota
  refuses to open or delete a session there rather than write without the lock
  (X-60).
- **A compaction carries the previous summary forward.** The summary an earlier
  compaction left was fed to the next one as if you had said it, so every pass
  summarized a summary. It now goes in as the previous summary, to be carried
  forward or dropped where resolved (X-62).
- **A compaction keeps your last turn, not the notice after it.** A host notice
  — a background job's completion, for one — that arrived after your last
  message used to take its place as the start of the kept tail, and your
  message went into the summary. The tail now starts at your last message, in
  every mode (X-63).
- **The busy row says when the model has answered.** Once the response has
  started, the row moves from `Waiting for the model` to `Waiting for the first
  token` (X-64).
- **One timer format.** The status row's job segment and `/jobs` read `1m 12s`
  like every other timer on the screen, where they had their own `1m12s`; a
  job's first second reads `<1s`.

### Fixed

- **A provider that stops sending no longer hangs the turn forever.** A stream
  that sends no byte for 300 seconds now fails with `Response stalled` — a
  heartbeat or a `ping` event keeps it alive — and is not retried, since a
  retry would sit out the whole wait again. What the turn finished before the
  stall stays: its tool calls and their results, and the partial reply, marked
  as cut short. The bound is fixed, not a setting. Connections now time out
  after 15 seconds, and HTTP/2 connections are pinged while a stream is open,
  so a dead link is noticed beside the 120-second wait for the response's
  headers that was already there (X-64).
- **A finished answer is no longer taken for a stall.** A stream ends at its
  protocol's end — `[DONE]`, `message_stop`, `response.completed` — rather than
  when the server closes the body, which some relays never do (X-64).
- **The session title no longer holds up the next message or the exit.** The
  pass that names a new session could keep the composer, ESC and Ctrl+C waiting
  for up to 30 seconds before the next message and before the exit. Nothing
  waits on it now; an exit gives it up and the placeholder name stands (X-64).
- **Closing the terminal no longer loses the turn in progress.** A hangup
  (SIGHUP — closing the window or the pane, killing the tmux server) used to
  end iota on the spot; it now takes the SIGTERM path: the running turn is
  interrupted, what it finished is saved, the MCP servers are closed, and iota
  exits even though the terminal is gone. A second SIGTERM forces the exit.
- **An interactive iota ended by SIGTERM or SIGHUP exits 130**, after the same
  wind-down as a normal exit, as a headless run already did; Ctrl+D is still a
  clean 0 (I-03).
- **A session left with an unanswered tool call loads and keeps working.** A
  crash or power loss in the middle of a tool round could leave the log ending
  on a call with no result, and every later request was refused by the
  provider. A resume now answers such calls as interrupted and says so; and a
  record too long for the log to read back is cut to fit when it is written,
  instead of making the session unreadable (X-61).

## 0.5.2 - 2026-09-29

### Fixed

- **An MCP tool whose schema escapes a character needlessly no longer fails
  the turn.** JSON Schema's regexes are the Unicode-mode dialect, where an
  escape like `\_` is an error; exa's `agent_run` declares
  `^agent\_run\_`, and DeepSeek, which checks every `pattern` when the
  schema names its `$schema`, refused every request that carried the tool.
  iota now drops such backslashes when it lists a server's tools — the
  pattern matches the same strings — and leaves the rest of the schema,
  `$schema` included, as the server wrote it (X-57).
- **A job's page no longer holds up the prompt while its log grows.** The
  `/jobs` page read the job's log on every refresh from the loop that draws
  the screen; it now reads it off that loop, once a refresh, never more than
  a fixed number of bytes, and for as long as the page is open — output from
  a command the job left running in the background still shows (X-50).
- **The host no longer shows iota idle while a job's end is still to be
  taken.** The host's state followed the count of running jobs, so when one
  job ended as another started the count did not move: herdr, cmux or the
  terminal's progress could show iota idle before it had taken the ended
  job's notice, and a job that never started could keep it busy. Each end now
  reaches the host as its own event, in the order the jobs changed (X-50).

## 0.5.1 - 2026-09-28

### Fixed

- **A reply streaming through a narrowing no longer loses its last lines.** A
  line laid out for the wider window and printed while the window was being
  made narrower went in under the blank rows the resize had left above the
  prompt; when the drag ended, when the next line came or when the prompt
  grew, iota took those rows back as blank and the line went with them. Such a
  line now fills the blank rows first, and only what does not fit is inserted
  above them, so none of the three touches a printed line (X-52).
- **`/jobs`, the status row and the host no longer hold on to a job that has
  ended.** When two jobs changed at nearly the same moment, the older of the
  two updates could arrive last: the list, the status row's job segment and
  the host's `working` then stayed on a set of jobs that was no longer the one
  running. The updates now go out in the order they were taken, so the last
  one is the running set (X-50).

## 0.5.0 - 2026-09-27

### Added

- **`/jobs`.** While a background job runs, `/jobs` is a command: it opens a
  list with one row per job — the id, how long it has run, the command — and
  Enter on a row opens the job's page: the command in full, the clock with the
  time it started, the pid, the output file, and the file's last twenty lines.
  Esc on the page goes back to the list, Esc on the list closes it. The row
  leaves the completion list with the last job, so the command exists exactly
  when there is something to show (X-50).
- **The status row shows the running jobs.** One job reads `· job b3 cargo test
  1m12s` at the end of the row, the command in the same cyan as the call's
  header and the seconds walking; several read `· 3 jobs 3m01s`, the oldest's
  clock. The segment is gone once the last job's notice has landed, and an iota
  with no job repaints nothing (X-50).
- **`/jobs` is live.** The list and the page re-read the jobs once a second:
  the clocks walk, a job that ends leaves the list and one that starts joins
  it, the cursor stays on the job it was on, and a page open on a job that
  ends says so where the clock was — `finished: exit 0 after 1m 12s`,
  `finished: killed`, `finished: timed out after …` — with the rest of the page
  as it was (X-50).
- **A Kill tab in `/jobs`.** Tab to `Kill`, Space to check jobs, Enter to kill
  them: the surface closes and each job's notice, `[background job b3
  finished: killed] …`, says what happened, as it does for any job that ends.
  There is no kill key on a job's page — letters on the list are its search
  (X-50).

### Changed

- **After you make the window narrower, the last few lines of a streaming
  reply can appear twice** (measured: 3 lines in tmux and 2 in herdr and
  Ghostty when a drag narrows the window a column at a time; 3 in tmux and 4
  in herdr and Ghostty when the width drops by half or more). iota no longer
  guesses how your terminal rewrapped those lines, so it no longer erases
  lines on that guess (X-52).
- **A running background job keeps the host at working.** While a job runs and
  the chat is otherwise idle, herdr shows the pane `working`, the terminal's
  progress indicator stays on and cmux reads `Running`, until the job's notice
  has had its turn: the job's result still comes back as a reply, so the chat
  is not done before it — `herdr agent prompt --wait` now waits for the job
  too. An approval prompt or a failed turn shows as before (X-47).
- **A `shell` command has no deadline unless the call sets one.** A call without
  `timeout` runs until the command exits — or iota exits, which kills every
  job — instead of being killed after 600 seconds; a call with `timeout` is
  killed after that many seconds, any number, where 3600 used to be the
  ceiling. Once a long command runs on as a background job rather than holding
  the turn, a default could only cut off a server, a watcher or a child agent
  at an arbitrary minute (X-06).
- **A command is cut the same way wherever it is named.** The finished-job
  notice, the `/jobs` row and the status row's job segment show a command as
  the call's `[shell …]` header did: the first line, ` …` when there are more,
  no more than 64 characters. The notice used to paste the whole command, a
  multi-line script included. The full text is on the job's page in `/jobs`
  (X-50).
- **A `shell` call lets go after 20 seconds.** A command still running then
  carries on as a background job, and the call answers with what it printed so
  far — `Still running after 20s as background job b3 …` — so the model never
  has to guess in advance which commands will take long; the notice with the
  exit status and the output arrives when the job ends, as it always did for
  `background: true`. That switch is for what should not be waited on at all —
  a server, a watcher, a child agent. In the chat, a lone call shows `⎿ still
  running after 20s → background job b3` over the output so far, and a group of
  calls says `· job b3 running`. With 16 jobs already running the call is
  waited for as before and says so (X-50).
- **The banner is a card.** The three facts — `ι> iota` and the version, the
  mode row, the directory — stand inside a rounded frame that hugs the widest
  of them; the half-block wordmark is gone. The dots between the mode row's
  segments are dim like the frame, so the facts stand out. A terminal too
  narrow for the mode row and the frame (38 columns in a plain terminal, more
  when the row names a host) gets the three rows bare; `NO_COLOR` keeps the
  frame and loses the colors (X-46).

### Fixed

- **`\|` keeps a pipe inside a table cell.** A `|` written as `\|` no longer
  splits the cell — in a code span in the cell and in the header row too — the
  same way GitHub and `/export` read it. And backslash escapes work everywhere
  else: `\*not italic\*`, `` \`not code\` ``, `\[not a link\]`, `\\` show the
  character instead of a stray backslash and an unwanted style (X-56).
- **A line of output is no longer cut short when it arrives during a resize.**
  A line laid out for the wider window just before the window was made
  narrower lost its end when it was printed; it now wraps like any other line.
- **Large screen updates appear all at once.** When iota draws a lot at once —
  opening a picker, a big block of output — terminals that support synchronized
  output (Ghostty, kitty, WezTerm, Alacritty, iTerm2, Windows Terminal, herdr,
  tmux 3.7 and newer) show it in one piece instead of half-drawn. Small updates,
  like typing or a streaming line, are sent as before, so tmux 3.7 over a slow
  connection is not slowed down (X-55).
- **A resize while a reply streams no longer erases lines iota cannot prove
  are its own; a narrowing could still cut the reply's last lines until
  0.5.1.** Dragging a tmux
  window's or pane's height while a reply was streaming lost a few of its lines
  every time; so did a height drag in a terminal that never answers iota's
  cursor query, and, rarely, one in tmux under load. iota now draws the whole
  prompt area counting from the cursor rather than from row numbers, so rows the
  terminal moves in the middle of a resize move with it (X-54).
- **Opening or closing a picker no longer blinks the prompt.** A change in the
  prompt area's height used to erase it and draw it again; now only the rows
  that change are written (X-54).
- **Dragging a window's or a tmux pane's height down and back no longer loses
  a line.** In tmux, growing the height again within the same drag pulls rows
  back out of the scrollback; iota could erase the conversation's last line
  above the prompt while it caught up. The resize now reads the terminal's
  size at that moment and confirms where the prompt is before it erases
  anything (X-52).
- **A terminal that doesn't answer iota's cursor query no longer loses a line
  on a resize.** Over a slow ssh link, or in a terminal that ignores the query,
  changing the window's height could erase the conversation's last line; iota
  now erases nothing above the prompt. Resizing in tmux also no longer erases a
  line that tmux moves back onto the screen in the middle of a resize (X-52,
  X-54).
- **Resizing the window no longer throws the prompt to the top or erases
  text.** Making the window narrower moved the prompt and its separators to
  the top of the screen and wiped everything that was on screen above them;
  in a terminal that keeps cleared screens (tmux) each step of a drag left
  another copy of the separators in the scrollback instead. iota now handles
  the resize itself: the prompt stays at the bottom through any drag and the
  transcript above it is no longer wiped — also with a picker such as
  `/model` open, while a tool runs, and when a maximized window is restored
  to half its width. While you drag the
  window's edge, the prompt's lines stop a few columns short of the right edge
  (twice the widest step of the drag, at most 8) so the drag does not break
  them; two seconds after the last resize — or at once when you type — they
  span the full width again. A narrowing can still leave the last lines of a
  streaming reply repeated in the scrollback — the measured counts are under
  Changed (X-52). The staged last
  lines of a reply stay where they are, rewrapped for the new width, instead
  of being printed again. A row that ends in a wide character — CJK, an
  emoji — is measured to that character's right edge, so deleting one at the
  end of the prompt never erases half of the one before it (X-52).
- **Narrowing the window with a wide line still staged no longer stops the
  interface** in a debug build; the line is rewrapped for the new width.
- **The status row keeps its colours when it is cut.** A row wider than the
  terminal — the token figures grown a few digits, a long model name, a job
  segment — used to fall back to one faint plain line; it is now cut with its
  hues and its closing reset intact (X-51).
- **The banner no longer prints twice on exit.** Leaving the chat right after
  it started — Ctrl+C or Ctrl+D at the prompt — left the banner on the screen
  twice: once in the scrollback, once more in the frame that had shown it. The
  exit now repaints the frame after the staged rows have gone to scrollback,
  so what stays on the screen is the transcript once, then the prompt and the
  status row. After a longer chat the last rows of the reply were the ones
  doubled; those are once now too (X-49).

## 0.4.0 - 2026-09-22

iota tells its terminal what it is doing, and the config says which model a
chat starts on. Inside a [herdr](https://herdr.dev) pane the chat is listed
from the moment it is up — `working`, `blocked`, `idle`, released on exit —
and the host is named in the harness prompt and on the banner. An agent now
writes `model:` for the model it starts on and `choices:` for what `/model`
and `-M` offer, a breaking change to the config file. The startup banner is a
logo and three facts.

### Added

- **iota reports its state to herdr.** Inside a [herdr](https://herdr.dev)
  pane — `HERDR_ENV=1`, a pane id and the socket herdr injects — iota tells
  herdr what the chat is doing, over that socket, and herdr stops guessing from
  the screen: `idle` from the moment the chat is up, `working` while a turn
  runs, `blocked` at an approval or a question, `idle` again when it is your
  move (after a failed turn too), the session
  the chat writes into (at start-up, after `/save`, after a `/session` switch),
  and a release on exit. A headless `iota run <agent> -m …` in a pane reports
  too: working from the start, idle with the reply, released on exit. Every
  report is bounded and best-effort; nothing herdr does, or fails to do,
  reaches the chat. The notification and the background answer stay the
  terminal's — herdr words its own from the state, and its pane answers OSC 11
  itself. Hosts nest, and iota talks to the innermost one only: a herdr pane
  inside a cmux window reports to herdr and never runs `cmux` (X-47).
- **The harness prompt names the host.** A detected host adds its facts to
  the `<environment>` block, after the run's own: `host: herdr`, `herdr pane:
  w1:p2`, and the workspace and tab when the pane has them; `host: cmux`,
  `cmux surface: <id>` under cmux. A plain terminal adds nothing.
- **The banner names the host.** Inside herdr or cmux the mode row ends with
  `· in herdr` or `· in cmux` — `chat · session 01J… · in herdr`. A plain
  terminal's row is unchanged.

### Changed

- **`agents.<name>.models` is two keys now — a breaking change.** `model:` is
  the model a run starts on (a `models:` entry by name, or `provider:id`);
  `choices:` is what `/model` and `-M` pick from, in the three forms the old
  list took. Leave `model:` out to start in the picker; leave `choices:` out
  and the picker offers every `models:` entry, in the order you declared them.
  A `provider:*` under `model:` is refused (`agents.a.model: "openai:*" is a
  wildcard — put it in choices: and leave model: unset to start in the picker`),
  a `model:` outside the choices warns and runs anyway, and a config that
  still says `models:` on an agent stops with `` agents.a.models: `models` is
  now `choices:` (what /model and -M pick from) plus `model:` (the one the run
  starts on) ``. Headless with neither `-M` nor `model:` now says `no model
  chosen: set agents.<name>.model or pass -M`. `iota list agents` shows each
  agent's model and how many choices it has; `iota list models <agent>` marks
  the one the run starts on with `*`. The starter config writes `model: gpt`
  (X-48).
- **The banner is a logo and three facts.** A chat opens on three rows: the
  `iota` wordmark on the left and, beside it, the version, the mode row —
  `agent` or `chat`, then `session <id>`, `resumed <id>` or `not saved · /save
  keeps it` — and the directory the chat runs in (the project root in agent
  mode, else the current directory, `~` for home). The `Chat started`,
  `Commands:`, `Session:` and `Agent mode:` rows are gone: the commands are one
  `/` away in the composer, the model is on the status row. A directory
  longer than the row is cut in the middle (`/Volumes/build/…/packages/cli`)
  rather than wrapped; a terminal too narrow for the wordmark, the gutter and
  the mode row (57 columns in a plain terminal, more when the row names a
  host) gets the three facts alone; `NO_COLOR` gets them bare (X-46).

## 0.3.2 - 2026-09-21

The model knows where it is. Every agent with tools now sends a built-in
harness paragraph ahead of its own prompt — who it runs inside, what the
machine looks like, and how iota's own command line is driven — and `iota`
itself runs outside the shell sandbox, so a child agent or an `iota mcp add`
from the chat just works. A first run writes the starter config; `add --url`
logs in on the spot; `/mcp` leaves the chat; the reference moves to iota.sh.

### Added

- **A built-in harness prompt.** An agent with `tools:` sends a short paragraph
  of iota's own ahead of its `system:` — two sentences of identity and two rules
  (a declined tool call is not retried; a command the sandbox refused is reported
  as such, not rewritten), an `<environment>` block (project root, platform,
  shell, date, the `iota` binary, the user and project config files or the `-c`
  file, a missing one marked `(absent)`), and with the `shell` set an
  `<iota_cli>` block: that `iota` itself runs outside the sandbox, its verbs
  (`mcp add|list|get|remove|login|logout`, `config check|path|init`, `list …`,
  `run <agent> -m`), and the three rules — MCP servers through `iota mcp`,
  everything else by editing the config file and `iota config check`, every
  change from the next session. Under 1.5 KB; your prompt follows inside
  `<instructions>`, the AGENTS.md overlay after it. Composed at send time like
  the overlay and never stored: a resumed session and an upgraded binary get the
  current one, and `/model`'s System tab shows the prompt exactly as sent. An
  agent without `tools:` sends nothing extra. No configuration key (X-43).

### Changed

- **The README is an introduction.** The reference — every config key, the
  system prompt in full, every tool parameter, MCP, agent mode, slash commands —
  lives at <https://iota.sh/docs>; the README keeps what a first look needs, and
  the two config errors that pointed at a README section point at the site.
  How a release is cut moved to `docs/RELEASING.md`.
- **A first run writes the starter config itself.** With no `-c` and no
  `.iota.yaml` in the home or the project, `iota` (and `iota run …`) writes
  `~/.iota.yaml` — the file `iota config init` writes — names it on stderr, and
  goes on: `OPENAI_API_KEY=… iota` is a working first run on a fresh install,
  and without the key the key error says what to set. Nothing is written when a
  config exists in either spelling, when `-c` names one, or without a home.
  The two refusals that used to send you to `config init` now say where an
  `agents:` entry goes instead — a run without a config no longer reaches them.
- **`iota` runs outside the shell sandbox.** A `shell` call whose first word is
  the running binary — `iota mcp add …`, `iota mcp login <name>`, a child agent's
  `iota run <agent> -m "<task>"` — is spawned without the sandbox, so it can write
  the config file, open the browser and reach an API. Only that shape leaves:
  `iota` in a pipe, a chain, a `$(…)` or a backtick stays in. Approval is as it
  was — a sandboxed set without `auto_run` asks about such a call, the prompt and
  the call header marked `(outside the sandbox)`; `auto_run: true` asks nothing.
  A parent agent no longer needs `network: true` to dispatch a child: the child
  is isolated by its own agent's configuration (X-44).
- **`add --url` logs in on the spot.** Once the entry is written, `iota mcp add
  <name> --url <url>` probes the endpoint with one bare `initialize`: a 401
  starts the OAuth login right there — the same steps as `iota mcp login`, with
  `--no-browser` printing the URL instead of opening the browser — a server that
  answers without a credential is left at `Added`, and one that could not be
  reached keeps the `iota mcp login <name>` hint. `--auth oauth` or `--client-id`
  skips the probe and logs in at once; `--auth none`, an entry with its own
  `Authorization` header, and the new `--no-login` (a script, CI, a machine
  without a desktop) write the entry and stop. A login that fails keeps the
  entry, prints `Retry with: iota mcp login <name>` and exits non-zero. `login`
  stays for logging in again, or for the login `--no-login` skipped (X-41).

### Removed

- **`/mcp` leaves the chat.** The `/mcp` panel and `/mcp login|logout <name>`
  of 0.3.1 are gone. The MCP tab of `/tools` already shows every server's
  state — a server waiting for a login reads `not logged in: run iota mcp
  login <name>` — and the login is `iota mcp login <name>` from a shell (a
  chat already running does not pick the token up; start it again). The
  startup notice names that command now, and the 80-column banner's command
  row fits on one line again. No management command is planned for the chat:
  configuration is headed for a toolset the model calls on your behalf, not
  for slash commands (X-42).

## 0.3.1 - 2026-09-20

MCP servers are managed from the command line and logged in to. `iota mcp
add|list|get|remove` edits the `mcp_servers:` block of one file; a server behind
OAuth 2.1 is one `iota mcp login <name>` signs in to — the client identified
three ways, the consent prompt asked for, `auth` discovered from the server's
own 401 — the shape one Logto tenant taught, a finding at a time (X-37 to X-40
in `docs/DIVERGENCES.md`).

### Added

- **`iota mcp` manages the `mcp_servers:` block.** `iota mcp add <name> -- <command>
  [args…]` or `add <name> --url <url> [--header 'K: V']… [--auth oauth|none]`,
  `list [--scope user|project|all] [--json] [--probe]`, `get <name>` and
  `remove <name> [--scope]`. Two scopes and no third file: `--scope user`
  (`~/.iota.yaml`, the default) or `--scope project` (`./.iota.yaml`, where a
  header or environment value must be a `${…}` reference), or the `-c` file
  alone. The block is machine-managed — every other byte of the file stays as you
  wrote it; a comment inside the block is not kept.
- **MCP OAuth 2.1.** A server that asks for a login is one you log in to: `iota mcp
  login <name>` discovers the authorization server, registers a client when the
  server offers it, opens the browser (`$BROWSER`, else the platform opener; the
  URL is printed either way, and a pasted redirect URL works without a browser)
  and stores the tokens in `~/.iota/mcp/auth/<name>.json` (mode 0600). A run puts
  the bearer token on every request and refreshes it when the server rejects it;
  a server with no usable token is reported as `not logged in: run iota mcp login
  <name>` and left out of that run alone, and a stored login the server will not
  refresh is reported with the server's answer and the same `login` to run.
  `iota mcp logout <name>` revokes and forgets. In the chat, `/mcp` shows every
  server's login state, `/mcp login <name>` runs the same flow and reconnects the
  server, `/mcp logout <name>` takes it down.
- **A login identifies iota three ways.** The entry's `client_id` (a client
  registered out of band — `iota mcp add … --client-id <id>
  --client-secret-env VAR`, the secret only ever a `${env:VAR}` reference; or
  `--client-id` on `login`), else dynamic registration when the server offers it,
  else iota's Client ID Metadata Document (`https://iota.sh/oauth/client.json`)
  when the server accepts one — the shape of an authorization server like Logto,
  which registers nobody. A login asks for the scopes the resource names, plus
  `offline_access` when the server lists it, and carries the RFC 8707 `resource`.
- **A pre-registered client listens on a fixed port.** Its redirect URI must match
  what was registered, so `login` binds `127.0.0.1:17801` (or the entry's
  `redirect_port`, `--redirect-port` on `add`) for it and reports a taken port
  instead of moving; `iota mcp get`/`list` show the `redirect_uri` to register,
  and `login` prints it as `Redirect:`. A refusal names the server's
  `error_description` and `error_uri`, logs the whole callback under `IOTA_LOG`,
  and — for a bare `access_denied` against the metadata document — says what a
  Logto tenant does about it.
- **The authorization request asks for the consent prompt.** Every `login` sends
  `prompt=consent` (OpenID Connect Core §3.1.2.1), as Claude Code does; a server
  that does not know the parameter ignores it (RFC 6749 §3.1). A Logto tenant
  answered a request without it with a bare `access_denied` right after the
  consent page — the whole of why `iota mcp login` failed against namebeta while
  Claude Code worked.
- **`auth` is discovered.** An HTTP server no longer has to be declared `auth:
  oauth` to be logged in to. Not written (the default) is `auto`: a run connects
  bare, and a 401 at the handshake is the server asking for a login — that
  server is reported as `not logged in: run iota mcp login <name>` and left out of
  the run, not "connect failed"; once a token file exists for its name, every
  later connect is an OAuth one. `auth: oauth` forces the login (no bare
  attempt), `auth: none` forbids it (a 401 is a failed connect; `login` refuses the
  entry), and an entry that writes its own `Authorization` header counts as
  `none` — that credential is the one to fix, as Claude Code has it. `iota mcp
  add --url` writes no `auth:` unless `--auth oauth|none` says so, and
  `--client-id`/`--client-secret-env`/`--redirect-port` no longer need `--auth
  oauth`; the line after an add is `Next: iota mcp login <name>` when the entry
  says there is a login, `if the server asks for a login: …` when it does not
  say. `list`/`get` show `auto` (`auto: logged in` with a token file), `--probe`
  labels a server that asked `needs login: iota mcp login <name>`, and `login`
  against a server that neither challenges nor publishes protected-resource
  metadata says it "does not ask for a login".

## 0.3.0 - 2026-09-18

The tree is native now. Nineteen refactoring steps took the port from a
module-by-module translation to a Rust shape of its own — a layered module tree
that a test pins, one editing core, typed errors instead of strings, an enum
where a bag of flags used to be — with every step green on all three platforms
and every user-visible text byte-identical. What you can see is below; the rest
is in `docs/ARCHITECTURE.md`.

### Changed

- **The two rules around the composer are dashed.** They were solid (`─`), a wall
  across the conversation; they are now a light triple dash (`┄`), a strip the
  input sits in. Nothing else about the frame moves.
- **Ctrl+W in a surface field follows the composer's rule.** The `/model` combo
  field, `/file`'s path field, the Ask "Other…" editor and the search query used
  to cut back to the last *space* — `a<Tab>b` and Ctrl+W emptied the field. All
  of them now edit through the one editor the composer uses: trailing whitespace
  is skipped, then the previous word goes, any Unicode whitespace is a boundary,
  and the line start is never crossed.
- **`iota list providers` names the key source a run would actually use.** It said
  `[key: config]` whenever `key:` was set, even with the type's environment
  variable set too — and a run takes the variable first. The listing now follows
  the one precedence: the variable when set, else `key:`, else nothing.

### Fixed

- **A finished background job's notice lands at a round boundary.** Drained
  mid-turn, the `[background job … finished]` line was printed above the rows of
  the call that was running when the job ended; it now settles that activity
  group first and lands after it, exactly where a queued message would.
- **A new skill directory is noticed on Windows.** The skills catalog re-derived
  itself on the root directory's mtime alone, which NTFS does not always move in
  time; the probe now lists the root's entries as well, so a skill that appears or
  goes changes the list itself.

### Internal

- The module tree is layered and `tests/layering.rs` pins the order: `app ← text
  ← llm ← provider ← tool ← {shell, agents, mcp} ← headless`, `config ← {tool,
  session}`, `markdown ← text`, `ui ← markdown`, `repl ← ui`. The ledger of what
  moved is `docs/ARCHITECTURE.md` §2; `docs/ROADMAP.md` §3 records the phase.
- `Result<_, String>` is gone (22 places) and every lock rides one helper
  (`sync::lock`; the inline `PoisonError` handlings went from 121 to the four that
  are the helper itself). The `CliError` is three stages, `Repl` is three
  structs and a `TurnEngine`, the markdown `Writer` is a state machine over an
  `enum Block`, and `shell`, `mcp` and `tool` report outcomes as enums.
- The real-terminal suite grew from 16 to 22 tmux scenarios (505 checks): the
  title stack, the host channels, background jobs, block previews, an emoji table
  and the retry path are pinned, and `docs/TUI-VERIFY.md` says which items only a
  human at a terminal can still judge.

## 0.2.1 - 2026-09-15

A fix release. Three of the fixes are about a token count that read 0, or a
request that read 400, against endpoints that speak a dialect *almost* right.
They were found the same way: one prompt sent through every provider in a real
config, and the bytes on the wire read back.

### Added

- **`/model` offers the agent's candidate set.** The picker used to ask the one
  provider the run had resolved to and fork on the answer — a list when the
  listing worked, a bare name field when it did not. It now lists what
  `agents.<name>.models` declares: entries and `provider:id`s as written, and
  every `provider:*` wildcard fetched in one concurrent round (the wait is the
  slowest endpoint, not the sum; Esc drops them all). A wildcard whose listing
  fails is one row saying so, not a surface that gives up. The list is a combo
  box: the query field is always open, filters as you type, and its text
  commits as typed through a `use "…" as typed` row after the last real one.
- **`NO_COLOR` is honoured — and so are `TERM=dumb` and a piped stdout.** None of
  the three did anything before: every style was hard-wired on, so a terminal
  that asked for no color still got bold, faint and underline, and a bare reset
  where each color had been. Now the decision is made once at startup and the
  chat — replies, tool output, diffs, links — is plain text with no escape
  sequence at all, while the frame around it (composer, status row, panels)
  keeps its bold, faint and reverse video and drops every color, so it stays
  readable. Images still render in color; their pixels are the picture.
- **`IOTA_LOG=<path>` writes iota's internal diagnostics to a file** — its own
  events at debug level, its libraries' at info, one timestamped line each. It
  is a developer's tap: nothing you need to see depends on it.

### Changed

- **`-M provider:id` brings the `models:` entry serving that pair, or nothing
  — never the first candidate's knobs.** `-M` used to replace the model id and
  leave every other field of the entry the run had resolved to first in place,
  so `iota run chat -M claude:claude-haiku-4-5-20251001` on an agent whose
  first candidate declares `temperature` and `top_p` sent both to Claude, which
  refuses the pair: a 400 for a flag that named a different model. The flag now
  resolves to the entry that serves exactly that provider and id when there is
  one — its own knobs travel with it — and to the bare pair otherwise, every
  other field at its default; the agent's overrides apply as before. A bare
  `-M id` is `<current provider>:id` and follows the same rule. `-M ""`,
  `provider:*` and entry names are unchanged.
- **`effort: xhigh` and `effort: max` reach Gemini as `thinkingLevel: HIGH`.**
  Gemini 3 knows LOW, MEDIUM and HIGH; the value used to go up uppercased and
  verbatim, so an agent with `effort: max` got a 400 from Vertex on every call.
  OpenAI and Anthropic still receive the value as written.
- **rustls is 0.23.45** (RUSTSEC-2026-0285), and `cargo deny` now gates the
  dependency graph in CI: licenses, advisories, duplicate versions, sources.

### Fixed

- **Input tokens no longer read 0 on Anthropic-compatible endpoints that report
  them late.** The Anthropic stream carries the input count in `message_start`
  and the output count in `message_delta`; GLM's endpoint (open.bigmodel.cn)
  sends `message_start` with zeros and the whole figure in `message_delta`.
  `message_delta`'s usage is now laid over `message_start`'s, so whichever
  event carries a number wins. The official API reports the same numbers as
  before.
- **A usage object carrying both OpenAI namings decodes.** zenmux reports
  `input_tokens` beside `prompt_tokens`, `output_tokens` beside
  `completion_tokens` and both `*_tokens_details` — every figure under both
  names. The decoder treated the pair as a duplicate field and dropped the
  event it rode in: in a stream that is the final event, so the reply arrived
  and the usage read 0 with no error; on a `-m` run the whole call failed with
  `chat error: duplicate field 'input_tokens'`. The object is now read name by
  name, the Responses name first.
- **An MCP tool that declares no input goes out without an empty schema on the
  Responses wire.** `"parameters":{}` — a schema with no `type` — was still
  sent on `/responses` where chat-completions had already dropped it.
- **The MCP handshake reports iota's real version.** `clientInfo.version` had
  been the literal `1.0.0` since the port began.
- **An MCP server that lists the same tool twice now says so.** The duplicate
  was skipped silently: the warning went to a log channel nothing listened to,
  and the release build had compiled it out entirely. It is now one
  `Warning: mcp server <name>: duplicate wire tool name <wire>, skipping` line
  on stderr for a `-m` run, and a `⚠ MCP <name>: …` notice in the chat.

- **`edit_file` no longer corrupts files that are not UTF-8.** It read the whole
  file through a lossy decode and wrote the decoded result back, so one edit to
  a source file in Latin-1, Shift-JIS or GBK replaced every byte in it that is
  not valid UTF-8 with `U+FFFD` — across the whole file, not only the span
  being edited — and the diff you were shown came from the same decoded buffer,
  so it looked like nothing had happened. The search, the uniqueness check and
  the replacement now run on the file's bytes and the original bytes are
  written back; only the diff and the numbered snippet are still text, because
  a terminal renders text. **This bug is in 0.1.0 and 0.2.0**: a file one of
  those versions edited may have lost its non-ASCII content, and the loss is
  not recoverable from the diff — check it against version control.

## 0.2.0 - 2026-09-14

Four parameters — `context_window`, `effort`, `temperature` and `top_p` — were
read once, when a session started, and never looked at again. They now resolve
from layers, at every moment that can change the answer. The rule is one
sentence: when the config speaks the config decides; when the config is silent
your hand-set value stands.

### What changes

- **`/model` re-evaluates the four parameters.** Switching model used to move
  the provider's model id and the id in the session meta, and nothing else: a
  chat that went from a 400k model to a 128k one kept counting against 400k,
  and an `effort` inherited from the entry it left followed it to a model that
  had never asked for one. The switch now asks the model it arrives at what it
  declares, applies whatever moved to the provider and the token budget, and
  says so one notice at a time. Choosing the FIRST model does the same — a run
  that started on a `provider:*` wildcard had no entry to read them from until
  then.
- **A value the chat inherited is dropped on a switch; one you set by hand is
  kept.** Which is the same rule from the session's side. A window that came
  from a declaration gives way to the built-in default on a model that declares
  none, rather than silently following you to a model half its size; a window
  you typed in `/model` survives. Adjusting a knob there is the answer for what
  no declaration covers, not a permanent override of one — to change a value
  for good, write it into the config.
- **`defer_mode` is not one of the four.** The deferring wrapper is built once,
  around the MCP dispatcher, and there is no seam to rebuild it mid-chat, so
  switching to a model that asks for another mode prints a note that this
  session keeps the one it started under. A `context_window:` on the model
  being switched to that does not parse is a warning for the same reason: the
  chat is already running, and the honest answer to a bad value is to leave
  that key silent and say so.

### What is new

- **`agents.<name>.context_window`.** The same key as the model's, parsed the
  same way, and the top layer: an agent that knows how long its conversations
  run says so once instead of forking a `models:` entry per usage.
- **Three tiers, two evaluating moments.** `agents:` first, then what the model
  the chat is RUNNING declares, then — lowest — the value the session is
  already running under. A new session and a model switch are the only two
  moments that evaluate them.
- **A resume is not one of them.** `iota resume` restores the bundle's own
  values and the origin of each, so an old session continues exactly as it was
  and a config edited in between reaches it the first time you switch models
  inside it. Only a parameter the bundle never recorded is evaluated.

### On disk

- `meta.json` gains `top_p`, which now replays beside effort and temperature as
  it could not while nothing wrote it down, and a record of where each of the
  four values came from — a config declaration, your own hand, or the built-in
  default. Both keys are omitted when they have nothing to say, so a bundle
  written by 0.1.0 keeps its byte shape and still resumes; its silence is read
  as *every value here is the user's own*, the reading that cannot lose
  something a person chose.

### Upgrading

Nothing to edit: a 0.1.0 config loads unchanged and a 0.1.0 session resumes.
The one habit worth revisiting is a knob set in `/model` and relied on to
outlast a model switch — it now yields to a model or an agent that declares
that parameter. If it should always hold, it belongs in `models:` or `agents:`,
and [the config file](https://iota.sh/docs/config-file) has the table.

## 0.1.0 - 2026-09-13

The first tagged release of iota as a Rust binary. It is an agent CLI: you
configure agents — a model, a prompt, a set of tools — and run them. If you
used the Go build, this is the list of things that changed under you.

### What breaks

- **The positional argument is a command, not a name.** `run`, `list`,
  `resume`, `config` and `version` are the whole set, and a bare `iota` means
  `iota run`. `iota <name>` used to be looked up in four namespaces — agents,
  models, providers, then the built-in provider types — so one word could mean
  four things. Now `iota run <agent>` resolves `agents:` alone, and a model or
  a provider is reached through an agent. `--help` is the complete map, and a
  command added later can never shadow an agent you named.
- **Six flags are gone.** `-k/--key`, `-u/--url`, `-t/--temperature`,
  `-S/--system-input`, `--context-window` and the boolean `--agent` are
  refused by the parser. A flag stays on the command line only if it describes
  THIS call: the key comes from an environment variable or
  `providers.<name>.key`, the URL from `providers.<name>.url`, the temperature
  and the window from `models:` or `agents:`, the prompt from
  `agents.<name>.system`, and agent mode from `agents.<name>.workspace`. Nine
  flags remain, and only `-c/--config` is global.
- **`--resume` and `-l` became commands.** `iota resume [<id>]` takes any
  unique id prefix and opens a picker with no id;
  `iota list [agents|models|providers|sessions]` reads the config and the
  session store — no key, no network.
- **The config has three layers, and they are enforced.** `providers:` says how
  to reach an API, `models:` which model and what its protocol looks like,
  `agents:` how it is driven. Every key is audited against the layer it was
  written in before the document is decoded: a key of another layer, a retired
  key, an unknown key, an unknown top-level key and an unknown toolset are all
  errors naming the coordinate and the file. There is no migration layer — a
  one-layer `providers.<name>` block carrying `model:`, `system:`, `tools:` or
  `agent:` is refused, not split.
- **The `delegate` toolset is retired.** A child agent is now
  `iota run <agent> -m "<task>"` run from `bash` — a full run of that `agents:`
  entry, with its own model, tools and session.
- **`defer_mode` moved to `models:`.** The provider — and so the dialect — is
  already fixed there, so a mode the provider cannot speak is refused when the
  config loads instead of silently degrading to `normal`.

### What is new

- **`iota config`.** `init` writes a commented starter config (refusing to
  overwrite one), `path` prints the files a run reads, and `check` loads them
  and reports the three layers, warning when no `agents.default` exists. The
  zero-config start was given up on purpose; `init` is where it went.
- **Headless resume replays the session.** `iota resume <id> -m "…"` takes the
  model (when the session was recorded under the same provider type),
  temperature, reasoning effort, context window and image settings from the
  bundle; an explicit `-M` still wins. The banner goes to stderr, so stdout
  stays the reply — or the JSON report — alone, and the new turn is appended
  only when it succeeds.
- **Dedicated image providers.** `type: imagen` and `type: images` carry models
  that only generate pictures, with `/edit`, `/redo`, reference images through
  `/file`, and per-dialect knobs on `/model`.
- **Background bash jobs.** `"background": true` returns a job id at once and
  the result arrives later as a notice the model is handed. Up to 16 at a time,
  and they are killed when iota exits — a resumed session never inherits one.
- **`iota version`.** The Go build had no way to say its version; `iota version`
  and `--version` both print it.
- **Windows.** `x86_64-pc-windows-msvc` is a release target, installed by one
  PowerShell line. There is no embedded interpreter: the `shell` tool drives
  Git Bash, PowerShell or `cmd.exe` — whichever the machine has — and says
  which one in its own description. There is no OS sandbox on Windows, so
  every command asks, and the binaries are not code-signed; see
  [installation](https://iota.sh/docs/install).

### Fixes worth naming

- `--mcp ""` and `-m ""` are errors with a message instead of a panic or a
  silent fall-through into the TUI.
- A stream chunk whose `error` field is literally `null` is treated as absent,
  not as an in-band error.
- Sparse tool-call indices in a chat-completions stream no longer drop the
  calls after the gap.
- Ctrl+C closes the MCP servers and exits 130; a `--output-format json` run
  prints its report with `"error": "interrupted"`.

### Upgrading

Start from `iota config init` and move what you had into the three layers: the
endpoint into `providers:`, the model into `models:`, the prompt and tools into
`agents:`. `iota config check` names anything still in the wrong place, with
the file and the coordinate — see [the config file](https://iota.sh/docs/config-file).
