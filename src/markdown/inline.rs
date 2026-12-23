//! Inline renderer with STYLE-CONTEXT PASSING (markdown.go:479-801; `TUI_DESIGN` §7).
//!
//! Container constructs (bold, italic, link text, heading) recurse with their attribute
//! COMPOSED onto `base`, and every atomic segment renders self-contained with the full
//! composed style — nesting escape sequences instead would let an inner reset cut the
//! outer style mid-line. Leaves stay literal: a code span's content is never re-parsed,
//! and precedence is scan order — link, code, autolink, `\$`, `$$` atomic skip, inline
//! math, backslash escape, `***`, `**`/`__`, `*`/`_`, plain.
//!
//! Backslash escapes follow `CommonMark` 0.31 §2.4 (Go had only `\$` — DIVERGENCES X-56):
//! `\` + ASCII punctuation is that character, literal (it opens and closes nothing: the
//! close finders step over escaped pairs); `\` + anything else is a literal backslash.
//! None apply inside a code span, an autolink or a math span; a link's text and
//! destination are unescaped. Deliberate deviations: `\(`…`\)` stays inline math, and a
//! backslash at the end of a line stays visible (the terminal breaks every source line
//! already, and the renderer cannot see whether the paragraph goes on). `styled == false` + a plain base emits plain runs
//! verbatim, keeping top-level output byte-identical.

use crate::app::browser::is_web;
use crate::markdown::RenderOptions;
use crate::markdown::link::hyperlink;
use crate::markdown::style::Style;
use crate::text::ansi::strip_ansi;

/// Faint decoration style (Go mdDim): quote bars, bullets, rules, URLs.
pub(crate) const DIM: Style = Style {
    bold: false,
    italic: false,
    underline: false,
    faint: true,
    fg: None,
};

/// Heading style by level: H1 bold+underline, every other level plain bold.
/// (Bold+faint "level differentiation" for H3+ was tried and REVERTED: terminals render
/// the 1;2 combination faint-dominant — whole documents looked washed out.)
fn heading_style(level: usize) -> Style {
    if level == 1 {
        Style::default().bold().underline()
    } else {
        Style::default().bold()
    }
}

/// highlightLine twin (markdown.go:411-445): styles one line by its markdown shape —
/// heading (markers dropped, styled by level, inline constructs composed on top),
/// horizontal rule (dim, original untrimmed line), stray list-marker fallback, else
/// inline highlighting.
pub(crate) fn highlight_line(line: &str, opts: RenderOptions) -> String {
    let color = opts.color;
    let trimmed = line.trim();

    // Heading: ## Title → drop the # markers, style the text by level.
    if trimmed.starts_with('#') {
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        let rest = &trimmed[level..];
        if let Some(text) = rest.strip_prefix(' ') {
            return render_inline(text.trim(), heading_style(level), true, opts);
        }
    }

    // Horizontal rule: --- or *** or ___ (dim wraps the ORIGINAL untrimmed line).
    if is_horizontal_rule(trimmed) {
        return DIM.render(line, color);
    }

    // Stray list-marker line (Flush fallback only — whole blocks go through the
    // buffered path): normalize the bullet and dim it, style the rest.
    if let Some((marker, rest)) = split_list_marker(line) {
        return format!(
            "{}{}",
            render_list_marker(marker, color),
            highlight_inline(rest, opts)
        );
    }

    highlight_inline(line, opts)
}

/// highlightInline twin (markdown.go:474-477): inline styling under a plain base.
pub(crate) fn highlight_inline(line: &str, opts: RenderOptions) -> String {
    render_inline(line, Style::default(), false, opts)
}

/// renderInline twin (markdown.go:490-635). See the module doc for the composition and
/// precedence laws; `styled` says whether `base` carries attributes (a plain run under
/// a plain base is emitted verbatim).
pub(crate) fn render_inline(line: &str, base: Style, styled: bool, opts: RenderOptions) -> String {
    fn flush(out: &mut String, plain: &mut String, base: Style, styled: bool, color: bool) {
        if plain.is_empty() {
            return;
        }
        if styled {
            out.push_str(&base.render(plain, color));
        } else {
            out.push_str(plain);
        }
        plain.clear();
    }

    let color = opts.color;
    let runes: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut plain = String::new();
    let mut i = 0;

    while i < runes.len() {
        if let Some(link) = find_link(&runes, i) {
            flush(&mut out, &mut plain, base, styled, color);
            out.push_str(&render_link(&link, base, opts));
            i = link.end;
            continue;
        }

        // Inline code: `code` → styled, backticks hidden. Runs BEFORE the inline-math
        // branch so a code span wins: "`$x$`" stays literal code.
        if runes[i] == '`'
            && let Some(end) = find_close(&runes, i + 1, '`')
        {
            let content: String = runes[i + 1..end].iter().collect();
            flush(&mut out, &mut plain, base, styled, color);
            out.push_str(&base.fg(6).render(&content, color));
            i = end + 1;
            continue;
        }

        // Autolink: <scheme:…> is emitted verbatim — no escape or emphasis inside it.
        if let Some(end) = find_autolink(&runes, i) {
            plain.extend(&runes[i..end]);
            i = end;
            continue;
        }

        // Escaped dollar: "\$" is a literal "$", never a math opener; the emitted "$"
        // can no longer close a span a later "$" might try to form.
        if runes[i] == '\\' && runes.get(i + 1) == Some(&'$') {
            plain.push('$');
            i += 2;
            continue;
        }

        // A "$$" run is a display fence, never inline math: emit both dollars
        // atomically and skip past them (advancing by one would mis-scan a one-line
        // "$$x$$" into inline "$x$").
        if runes[i] == '$' && runes.get(i + 1) == Some(&'$') {
            plain.push_str("$$");
            i += 2;
            continue;
        }

        // Inline math: $...$ or \(...\), delimiters hidden, body styled like inline
        // code (cyan). The body transform is a plain call into the math engine
        // (markdown.go:572 `mathtext.ApproxInline(body)`; DESIGN D16 step 1).
        if let Some((body, end)) = find_inline_math(&runes, i) {
            flush(&mut out, &mut plain, base, styled, color);
            let approx = crate::mathtext::approx_inline(&body);
            out.push_str(&base.fg(6).render(&approx, color));
            i = end;
            continue;
        }

        // Backslash escape: "\*" is a literal "*" (after the math branch, so "\(" still
        // opens math); a backslash before anything else falls through as plain.
        if let Some(c) = escaped_at(&runes, i) {
            plain.push(c);
            i += 2;
            continue;
        }

        // Bold italic: ***text*** → both attributes composed. Without this branch the
        // ** pair would match greedily inside the *** run and orphan the third star.
        if i + 2 < runes.len()
            && runes[i] == '*'
            && runes[i + 1] == '*'
            && runes[i + 2] == '*'
            && let Some(end) = find_triple_close(&runes, i + 3)
        {
            let inner: String = runes[i + 3..end].iter().collect();
            flush(&mut out, &mut plain, base, styled, color);
            out.push_str(&render_inline(&inner, base.bold().italic(), true, opts));
            i = end + 3;
            continue;
        }

        // Bold: **text** / __text__ → bold, markers hidden.
        if runes[i] == '*'
            && runes.get(i + 1) == Some(&'*')
            && let Some(end) = find_double_close(&runes, i + 2, '*')
        {
            let inner: String = runes[i + 2..end].iter().collect();
            flush(&mut out, &mut plain, base, styled, color);
            out.push_str(&render_inline(&inner, base.bold(), true, opts));
            i = end + 2;
            continue;
        }
        if runes[i] == '_'
            && runes.get(i + 1) == Some(&'_')
            && let Some(end) = find_double_close(&runes, i + 2, '_')
        {
            let inner: String = runes[i + 2..end].iter().collect();
            flush(&mut out, &mut plain, base, styled, color);
            out.push_str(&render_inline(&inner, base.bold(), true, opts));
            i = end + 2;
            continue;
        }

        // Italic: *text* / _text_ → italic, markers hidden. Avoid matching list
        // bullets and horizontal rules; "_" only opens at line start or after space.
        if runes[i] == '*'
            && i + 1 < runes.len()
            && runes[i + 1] != '*'
            && runes[i + 1] != ' '
            && let Some(end) = find_close_unescaped(&runes, i + 1, '*')
            && end > i + 1
        {
            let inner: String = runes[i + 1..end].iter().collect();
            flush(&mut out, &mut plain, base, styled, color);
            out.push_str(&render_inline(&inner, base.italic(), true, opts));
            i = end + 1;
            continue;
        }
        if runes[i] == '_'
            && i + 1 < runes.len()
            && runes[i + 1] != '_'
            && runes[i + 1] != ' '
            && (i == 0 || runes[i - 1].is_whitespace())
            && let Some(end) = find_close_unescaped(&runes, i + 1, '_')
            && end > i + 1
        {
            let inner: String = runes[i + 1..end].iter().collect();
            flush(&mut out, &mut plain, base, styled, color);
            out.push_str(&render_inline(&inner, base.italic(), true, opts));
            i = end + 1;
            continue;
        }

        plain.push(runes[i]);
        i += 1;
    }
    flush(&mut out, &mut plain, base, styled, color);

    out
}

/// A link: its text styled inside the OSC 8, the brackets hidden, then — unless [`shows_url`] says
/// the text is enough — ` (url)` dimmed. A text written exactly as the address is shown as it is.
fn render_link(link: &Link, base: Style, opts: RenderOptions) -> String {
    let Link { text, url, .. } = link;
    let style = base.fg(6).underline();
    let text = if text == url {
        style.render(url, opts.color)
    } else {
        render_inline(text, style, true, opts)
    };
    let mut out = hyperlink(url, &text, opts.color);
    if shows_url(&strip_ansi(&text), url, opts) {
        out.push_str(&base.faint().render(&format!(" ({url})"), opts.color));
    }
    out
}

/// Whether a link's address is shown after its visible `text` (DIVERGENCES X-125). Never when the
/// text is the address. It is left out only where the terminal shows the hyperlink
/// ([`RenderOptions::hide_link_urls`], and color, without which there is none), a click opens it and
/// a right-click copies it ([`is_web`]), and the text does not name an address of its own, which
/// would pass for the one the link goes to.
fn shows_url(text: &str, url: &str, opts: RenderOptions) -> bool {
    text != url && !(opts.color && opts.hide_link_urls && is_web(url) && !names_a_url(text))
}

/// Whether `text` has a web address in it: a scheme or `www.`, wherever it stands.
fn names_a_url(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["://", "mailto:", "www."].iter().any(|s| text.contains(s))
}

/// A table header cell: bold, its markers dropped rather than styled (Go stripInlineMarkdown,
/// markdown.go:639-691: `` ` ``, `**`, `__`, `*`, `_` pairs; the same close-finding rules and escapes
/// as [`render_inline`], autolinks and math spans kept verbatim), its links rendered like any other.
pub(crate) fn highlight_header(line: &str, opts: RenderOptions) -> String {
    let runes: Vec<char> = line.chars().collect();
    let (mut out, mut plain) = (String::new(), String::new());
    header_into(&runes, &mut out, &mut plain, opts);
    out.push_str(&Style::default().bold().render(&plain, opts.color));
    out
}

/// [`highlight_header`]'s walk over `runes`: `plain` gathers the text not yet written to `out`.
fn header_into(runes: &[char], out: &mut String, plain: &mut String, opts: RenderOptions) {
    let mut i = 0;
    while i < runes.len() {
        if let Some(link) = find_link(runes, i) {
            let bold = Style::default().bold();
            out.push_str(&bold.render(&std::mem::take(plain), opts.color));
            out.push_str(&render_link(&link, bold, opts));
            i = link.end;
            continue;
        }
        if runes[i] == '`'
            && let Some(end) = find_close(runes, i + 1, '`')
        {
            plain.extend(&runes[i + 1..end]);
            i = end + 1;
            continue;
        }
        if let Some(end) = find_autolink(runes, i) {
            plain.extend(&runes[i..end]);
            i = end;
            continue;
        }
        if let Some((_, end)) = find_inline_math(runes, i) {
            plain.extend(&runes[i..end]); // a math span keeps its body verbatim
            i = end;
            continue;
        }
        if let Some(c) = escaped_at(runes, i) {
            plain.push(c);
            i += 2;
            continue;
        }
        if runes[i] == '*'
            && runes.get(i + 1) == Some(&'*')
            && let Some(end) = find_double_close(runes, i + 2, '*')
        {
            header_into(&runes[i + 2..end], out, plain, opts);
            i = end + 2;
            continue;
        }
        if runes[i] == '_'
            && runes.get(i + 1) == Some(&'_')
            && let Some(end) = find_double_close(runes, i + 2, '_')
        {
            header_into(&runes[i + 2..end], out, plain, opts);
            i = end + 2;
            continue;
        }
        if runes[i] == '*'
            && i + 1 < runes.len()
            && runes[i + 1] != '*'
            && runes[i + 1] != ' '
            && let Some(end) = find_close_unescaped(runes, i + 1, '*')
            && end > i + 1
        {
            header_into(&runes[i + 1..end], out, plain, opts);
            i = end + 1;
            continue;
        }
        if runes[i] == '_'
            && i + 1 < runes.len()
            && runes[i + 1] != '_'
            && runes[i + 1] != ' '
            && (i == 0 || runes[i - 1].is_whitespace())
            && let Some(end) = find_close_unescaped(runes, i + 1, '_')
            && end > i + 1
        {
            header_into(&runes[i + 1..end], out, plain, opts);
            i = end + 1;
            continue;
        }
        plain.push(runes[i]);
        i += 1;
    }
}

/// First `delim` at or after `start` (Go findClose; `None` = -1).
fn find_close(runes: &[char], start: usize, delim: char) -> Option<usize> {
    (start..runes.len()).find(|&i| runes[i] == delim)
}

/// [`find_close`] stepping over backslash escapes: an escaped `delim` never closes.
/// (Code spans keep the plain [`find_close`] — a backslash is literal inside one.)
fn find_close_unescaped(runes: &[char], start: usize, delim: char) -> Option<usize> {
    let mut i = start;
    while i < runes.len() {
        if escaped_at(runes, i).is_some() {
            i += 2;
            continue;
        }
        if runes[i] == delim {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// First unescaped doubled `delim` at or after `start` (Go findDoubleClose + escapes).
fn find_double_close(runes: &[char], start: usize, delim: char) -> Option<usize> {
    let mut i = start;
    while i + 1 < runes.len() {
        if escaped_at(runes, i).is_some() {
            i += 2;
            continue;
        }
        if runes[i] == delim && runes[i + 1] == delim {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// First unescaped `***` run at or after `start` (Go findTripleClose + escapes).
fn find_triple_close(runes: &[char], start: usize) -> Option<usize> {
    let mut i = start;
    while i + 2 < runes.len() {
        if escaped_at(runes, i).is_some() {
            i += 2;
            continue;
        }
        if runes[i] == '*' && runes[i + 1] == '*' && runes[i + 2] == '*' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// `CommonMark` §2.4: a backslash at `i` followed by ASCII punctuation escapes it — returns
/// that character. Anything else (a letter, a non-ASCII character, end of line) is not an
/// escape and the backslash is literal.
fn escaped_at(runes: &[char], i: usize) -> Option<char> {
    if runes[i] != '\\' {
        return None;
    }
    runes.get(i + 1).copied().filter(char::is_ascii_punctuation)
}

/// `runes` with every backslash escape resolved (a link destination).
fn unescape(runes: &[char]) -> String {
    let mut out = String::with_capacity(runes.len());
    let mut i = 0;
    while i < runes.len() {
        if let Some(c) = escaped_at(runes, i) {
            out.push(c);
            i += 2;
        } else {
            out.push(runes[i]);
            i += 1;
        }
    }
    out
}

/// An inline link as written, read by [`find_link`].
struct Link {
    /// The text's markdown source.
    text: String,
    /// The address, unescaped — the one value the hyperlink, the shown URL and a click all use.
    url: String,
    /// The index just past the closing `)`.
    end: usize,
}

/// An inline link `[text](address)` or `[text](address "title")` opening at `start`. Parentheses in
/// the address are part of it while they balance (an escaped one does not count), and one that never
/// balances is no link; a title — `"…"`, `'…'` or `(…)` after a space, last before the `)` — is
/// dropped (`CommonMark` §6.3).
fn find_link(runes: &[char], start: usize) -> Option<Link> {
    if runes[start] != '[' {
        return None;
    }
    let text_end = find_close_unescaped(runes, start + 1, ']')?;
    if text_end == start + 1 || runes.get(text_end + 1) != Some(&'(') {
        return None;
    }
    let from = text_end + 2;
    let link = |to: usize, end: usize| Link {
        text: runes[start + 1..text_end].iter().collect(),
        url: unescape(&runes[from..to]),
        end,
    };
    let mut depth = 0;
    let mut i = from;
    while i < runes.len() {
        if escaped_at(runes, i).is_some() {
            i += 2;
            continue;
        }
        match runes[i] {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(link(i, i + 1)),
            ')' => depth -= 1,
            c if depth == 0 && c.is_whitespace() => {
                if let Some(end) = find_title(runes, i) {
                    return Some(link(i, end));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The title and the `)` that end a link whose address ended at the space `start`: the index just
/// past the `)`.
fn find_title(runes: &[char], start: usize) -> Option<usize> {
    let skip_spaces = |from: usize| (from..runes.len()).find(|&i| !runes[i].is_whitespace());
    let open = skip_spaces(start)?;
    let delim = match runes[open] {
        c @ ('"' | '\'') => c,
        '(' => ')',
        _ => return None,
    };
    let close = find_close_unescaped(runes, open + 1, delim)?;
    let end = skip_spaces(close + 1)?;
    (runes[end] == ')').then_some(end + 1)
}

/// A `CommonMark` URI autolink (§6.5) opening at `start`: `<`, a scheme (a letter, then 1–31
/// letters, digits, `+`, `.`, `-`), `:`, then no space, `<` or `>` up to the closing `>`.
/// Returns the index just past the `>`.
fn find_autolink(runes: &[char], start: usize) -> Option<usize> {
    if runes[start] != '<' || !runes.get(start + 1)?.is_ascii_alphabetic() {
        return None;
    }
    let mut i = start + 2;
    while i < runes.len()
        && (runes[i].is_ascii_alphanumeric() || matches!(runes[i], '+' | '.' | '-'))
    {
        i += 1;
    }
    if !(3..=33).contains(&(i - start)) || runes.get(i) != Some(&':') {
        return None;
    }
    i += 1;
    while i < runes.len() {
        match runes[i] {
            '>' => return Some(i + 1),
            '<' => return None,
            c if c.is_whitespace() || c.is_control() => return None,
            _ => i += 1,
        }
    }
    None
}

/// splitListMarker twin — the hand parser for Go's `^(\s*(?:[-*+]|\d+[.)]) )` regex:
/// optional whitespace, a bullet (`-`/`*`/`+`) or an ordered token (digits then `.` or
/// `)`), then EXACTLY one required trailing space (part of the marker).
pub(crate) fn split_list_marker(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\x0c' | b'\r') {
        i += 1;
    }
    let end = match bytes.get(i)? {
        b'-' | b'*' | b'+' => i + 1,
        b'0'..=b'9' => {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if !matches!(bytes.get(j), Some(b'.' | b')')) {
                return None;
            }
            j + 1
        }
        _ => return None,
    };
    if bytes.get(end) != Some(&b' ') {
        return None;
    }
    Some((&line[..=end], &line[end + 1..]))
}

/// renderListMarker twin (markdown.go:819-828): unordered bullets become a dim `"• "`,
/// ordered markers are kept but dimmed (trailing space inside the dim span, as Go's
/// `mdDim.Render(bullet)` had it); leading indentation is preserved.
pub(crate) fn render_list_marker(marker: &str, color: bool) -> String {
    let bullet = marker.trim_start_matches([' ', '\t']);
    let indent = &marker[..marker.len() - bullet.len()];
    if bullet.starts_with("- ") || bullet.starts_with("* ") || bullet.starts_with("+ ") {
        format!("{indent}{}", DIM.render("• ", color))
    } else {
        format!("{indent}{}", DIM.render(bullet, color))
    }
}

/// isHorizontalRule twin (markdown.go:1267-1282): trimmed, at least 3 bytes, first
/// byte in `{-,*,_}`, every rune either that character or a space (`"- - -"` counts).
pub(crate) fn is_horizontal_rule(s: &str) -> bool {
    let s = s.trim();
    if s.len() < 3 {
        return false;
    }
    let ch = s.as_bytes()[0] as char;
    if ch != '-' && ch != '*' && ch != '_' {
        return false;
    }
    s.chars().all(|r| r == ch || r == ' ')
}

/// isHeadingLine twin (markdown.go:450-460): one or more `#` then a space and text.
pub(crate) fn is_heading_line(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.starts_with('#') {
        return false;
    }
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    trimmed[level..].starts_with(' ')
}

/// isBlockLine twin (markdown.go:466-469): a plain-path line that is a block-level
/// element bounded by one blank above and below — a heading or a horizontal rule.
pub(crate) fn is_block_line(line: &str) -> bool {
    is_heading_line(line) || is_horizontal_rule(line.trim())
}

/// isListLine twin (markdown.go:842-847): the marker shape, excluding horizontal rules
/// (`"- - -"` matches the marker regex too).
pub(crate) fn is_list_line(line: &str) -> bool {
    if is_horizontal_rule(line.trim()) {
        return false;
    }
    split_list_marker(line).is_some()
}

/// findInlineMath twin (markdown.go:740-801): does an inline math span open at
/// `runes[start]`? Returns the inner body and the rune index just past the close.
///
/// - `"$ … $"`: a span only when the opener is not at end of line and not immediately
///   followed by a space (`"$ 5"`), an UNESCAPED `"$"` closes it later on this line,
///   and the body is non-empty. A digit right after the opener IS allowed
///   (`"$1/\pi$"`); currency is ruled out at the CLOSE — a `"$"` immediately followed
///   by a digit is not a close (keeps `"$5 or $10"` / `"$20,000"` literal), and a
///   `"$"` preceded by a space does not close (`"$a and $b"`).
/// - `"\$"` never opens (the caller consumes the escape before scanning here).
/// - `"\( … \)"` is always math.
/// - `"$$"` at start is a display fence, rejected here.
pub(crate) fn find_inline_math(runes: &[char], start: usize) -> Option<(String, usize)> {
    match *runes.get(start)? {
        '$' => {
            if runes.get(start + 1) == Some(&'$') {
                return None; // "$$" display fence, never inline
            }
            let next = *runes.get(start + 1)?; // trailing lone "$" is literal
            if next == ' ' {
                return None; // "$ " — spacing/currency, never a math opener
            }
            let mut i = start + 1;
            while i < runes.len() {
                match runes[i] {
                    '\\' => {
                        i += 2; // skip the escaped rune so "\$" cannot close the span
                        continue;
                    }
                    '$' => {
                        if runes.get(i + 1).is_some_and(char::is_ascii_digit) {
                            i += 1; // "$10" — currency, not a close; keep scanning
                            continue;
                        }
                        if runes[i - 1] == ' ' {
                            i += 1; // space before the close: the second "$" opens a
                            continue; // new token, it does not close the first
                        }
                        let inner: String = runes[start + 1..i].iter().collect();
                        if inner.trim().is_empty() {
                            return None; // empty body ("$ $"): not math
                        }
                        return Some((inner, i + 1));
                    }
                    _ => {}
                }
                i += 1;
            }
            None // no closing "$": the "$" is literal (lone/currency)
        }
        '\\' => {
            // Explicit "\( … \)" inline math.
            if runes.get(start + 1) == Some(&'(') {
                let mut i = start + 2;
                while i < runes.len() {
                    if runes[i] == '\\' {
                        if runes.get(i + 1) == Some(&')') {
                            let inner: String = runes[start + 2..i].iter().collect();
                            return Some((inner, i + 2));
                        }
                        i += 2; // skip any other escape
                        continue;
                    }
                    i += 1;
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        find_inline_math, highlight_inline, highlight_line, is_list_line, split_list_marker,
    };
    use crate::markdown::{CodeTheme, RenderOptions};
    use crate::text::ansi::strip_sgr;

    fn opts(color: bool) -> RenderOptions {
        RenderOptions {
            color,
            code_theme: CodeTheme::Monokai,
            hide_link_urls: false,
        }
    }

    // Go: internal/markdown/markdown_test.go:370
    #[test]
    fn test_highlight_line_hides_markers() {
        let cases = [
            ("# Title", "Title"),
            ("### Deep heading", "Deep heading"),
            ("- item", "• item"),
            ("* item", "• item"),
            ("1. first", "1. first"),
            ("  - nested", "  • nested"),
        ];
        for (input, want) in cases {
            let got = strip_sgr(&highlight_line(input, opts(true)));
            assert_eq!(got, want, "highlight_line({input:?}) visible");
        }
    }

    // Go: internal/markdown/markdown_test.go:1041 — the inline path never eats a "$$"
    // display fence (the atomic-skip guard behind one-line "$$x$$").
    #[test]
    fn test_inline_math_leaves_display_fence() {
        for input in ["$$x$$", "$$x^2$$", "$$a + b$$", "$$"] {
            let got = highlight_inline(input, opts(false));
            assert!(
                got.contains("$$"),
                "inline path ate the display fence: {input:?} -> {got:?}"
            );
        }
    }

    // Hand-parser accept/reject pins for Go's listMarkerRe `^(\s*(?:[-*+]|\d+[.)]) )`
    // (markdown spec §regexes — the marker requires ONE trailing space; ordered
    // accepts '.' and ')').
    #[test]
    fn split_list_marker_pins() {
        assert_eq!(split_list_marker("- item"), Some(("- ", "item")));
        assert_eq!(split_list_marker("  * x"), Some(("  * ", "x")));
        assert_eq!(split_list_marker("\t+ x"), Some(("\t+ ", "x")));
        assert_eq!(split_list_marker("3. third"), Some(("3. ", "third")));
        assert_eq!(split_list_marker("12) x"), Some(("12) ", "x")));
        assert_eq!(split_list_marker("-item"), None); // no trailing space
        assert_eq!(split_list_marker("3.x"), None);
        assert_eq!(split_list_marker("3 x"), None); // digit without . or )
        assert_eq!(split_list_marker(". x"), None);
        assert_eq!(split_list_marker(""), None);
        assert_eq!(split_list_marker("- "), Some(("- ", ""))); // empty rest is fine
        assert!(is_list_line("- item"));
        assert!(!is_list_line("- - -")); // horizontal rule wins
    }

    fn runes(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    // Go: internal/markdown/markdown.go:740-801 guard set (unit slice; the full
    // adversarial corpus drives the public renderer in tests/math_corpus.rs)
    #[test]
    fn inline_guards() {
        let r = runes("$x$");
        assert_eq!(find_inline_math(&r, 0), Some(("x".to_owned(), 3)));
        assert_eq!(find_inline_math(&runes("$$x$$"), 0), None); // display fence
        assert_eq!(find_inline_math(&runes("$ 5 fee"), 0), None); // space after opener
        assert_eq!(find_inline_math(&runes("$"), 0), None); // trailing lone $
        assert_eq!(find_inline_math(&runes("$5 or $10"), 0), None); // digit close guard
        assert_eq!(find_inline_math(&runes("$a and $b"), 0), None); // space-before-close
        assert_eq!(find_inline_math(&runes("$ $"), 0), None); // space after opener
        assert_eq!(find_inline_math(&runes("$  $ x"), 0), None); // empty body
        let r = runes("$1/\\pi$ series");
        assert_eq!(find_inline_math(&r, 0), Some(("1/\\pi".to_owned(), 7)));
        let r = runes("\\(a+b\\)");
        assert_eq!(find_inline_math(&r, 0), Some(("a+b".to_owned(), 7)));
        assert_eq!(find_inline_math(&runes("\\(a+b"), 0), None); // unclosed paren form
    }
}
