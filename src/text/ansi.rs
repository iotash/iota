//! Escape-aware string utilities (`TUI_CONTRACTS` §3.2; internal/ui/clip.go). Pure;
//! golden-tested; consumed by `crate::markdown`, `crate::ui` and `crate::repl`.
//!
//! Two scanner shapes are used deliberately: `csi_len_at` recognizes ONLY CSI
//! sequences (`\x1b[` … final byte), the exact Go `ansiLen` twin driving
//! `clip_line`/`sgr_carry`; the width/strip family additionally skips OSC sequences
//! (OSC 8 hyperlinks are zero-width for every ruler).

use crate::text::width::{cluster_width, graphemes, rune_width, str_width};

/// Byte length of the ANSI CSI escape starting at `b[i]`, or 0 (clip.go ansiLen).
fn csi_len_at(b: &[u8], i: usize) -> usize {
    if i + 1 >= b.len() || b[i] != 0x1b || b[i + 1] != b'[' {
        return 0;
    }
    let mut j = i + 2;
    while j < b.len() && !(0x40..=0x7e).contains(&b[j]) {
        j += 1;
    }
    if j < b.len() {
        j += 1; // include the final byte
    }
    j - i
}

/// Byte length of the CSI or OSC escape starting at `b[i]`, or 0. OSC runs to BEL
/// (`\x07`) or ST (`\x1b\\`); an unterminated sequence extends to the end. THE scanner of
/// this shape — the table renderer's cell tokenizer (`markdown::table`) uses it too
/// (Phase 5 PR-6 retired its private copy).
pub(crate) fn escape_len_at(b: &[u8], i: usize) -> usize {
    let n = csi_len_at(b, i);
    if n > 0 {
        return n;
    }
    if i + 1 >= b.len() || b[i] != 0x1b || b[i + 1] != b']' {
        return 0;
    }
    let mut j = i + 2;
    while j < b.len() {
        if b[j] == 0x07 {
            return j + 1 - i;
        }
        if b[j] == 0x1b && b.get(j + 1) == Some(&b'\\') {
            return j + 2 - i;
        }
        j += 1;
    }
    b.len() - i
}

/// The OSC 8 sequence that ends a hyperlink.
pub(crate) const LINK_CLOSE: &str = "\x1b]8;;\x1b\\";

/// The URL of `seq` when it is a whole OSC 8 sequence (`ESC ] 8 ; params ; URL`, BEL- or
/// ST-terminated): empty when it ends a hyperlink, `None` for any other escape.
pub(crate) fn link_url(seq: &str) -> Option<&str> {
    let body = seq.strip_prefix("\x1b]8;")?;
    let body = body
        .strip_suffix("\x1b\\")
        .or_else(|| body.strip_suffix('\x07'))?;
    body.split_once(';').map(|(_, url)| url)
}

/// The OSC 8 sequence in force after `row` when `open` (`""`: none) was in force before it —
/// [`sgr_carry`]'s twin for the hyperlink: a row that ends inside a link is closed with
/// [`LINK_CLOSE`], and the next one opens it again.
pub(crate) fn link_carry(open: &str, row: &str) -> String {
    let b = row.as_bytes();
    let mut open = open;
    let mut i = 0;
    while let Some(j) = row[i..].find('\x1b') {
        let at = i + j;
        let n = escape_len_at(b, at).max(1);
        i = at + n;
        match link_url(&row[at..i]) {
            Some("") => open = "",
            Some(_) => open = &row[at..i],
            None => {}
        }
    }
    open.to_owned()
}

/// Removes every CSI and OSC escape (SGR and OSC 8 hyperlinks alike), leaving the text
/// the user actually sees — what [`ansi_width`] measures.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    strip_ansi_into(s, &mut out);
    out
}

/// [`strip_ansi`] into `out` (cleared first), so a caller stripping many lines reuses one buffer.
pub fn strip_ansi_into(s: &str, out: &mut String) {
    out.clear();
    let b = s.as_bytes();
    let mut i = 0;
    // Text between escapes is copied a run at a time; an ESC that starts no sequence is kept.
    while let Some(j) = s[i..].find('\x1b') {
        let at = i + j;
        out.push_str(&s[i..at]);
        match escape_len_at(b, at) {
            0 => {
                out.push('\x1b');
                i = at + 1;
            }
            n => i = at + n,
        }
    }
    out.push_str(&s[i..]);
}

/// CSI/OSC scanner: the total byte count occupied by ANSI escape sequences in `s`.
pub fn ansi_len(s: &str) -> usize {
    let b = s.as_bytes();
    let mut total = 0;
    let mut i = 0;
    while i < s.len() {
        let n = escape_len_at(b, i);
        if n > 0 {
            total += n;
            i += n;
        } else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    total
}

/// `width::str_width` skipping SGR + OSC 8 sequences — the ruler
/// for committed (already styled) lines.
pub fn ansi_width(s: &str) -> usize {
    if !s.contains('\x1b') {
        return str_width(s);
    }
    str_width(&strip_ansi(s))
}

/// Removes `\x1b[..m` (SGR) sequences only — digits and `;` params, `m` final, the Go
/// `ansiRe` shape. Other escapes (OSC 8 hyperlinks) are kept.
pub fn strip_sgr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    // Text between escapes is copied a run at a time (a search strips every row of a session).
    while let Some(j) = s[i..].find('\x1b') {
        let at = i + j;
        out.push_str(&s[i..at]);
        let n = csi_len_at(b, at);
        if n > 0
            && b[at + n - 1] == b'm'
            && b[at + 2..at + n - 1]
                .iter()
                .all(|c| c.is_ascii_digit() || *c == b';')
        {
            i = at + n;
        } else {
            out.push('\x1b');
            i = at + 1;
        }
    }
    out.push_str(&s[i..]);
    out
}

/// Escape-preserving truncation (x/ansi Truncate twin): a string whose visible width
/// fits `max` passes through unchanged; otherwise visible content is cut so that
/// content + `tail` fit `max` columns, `tail` is appended at the cut, and every escape
/// sequence after the cut is still copied (a trailing reset survives).
pub fn truncate_ansi(s: &str, max: usize, tail: &str) -> String {
    if ansi_width(s) <= max {
        return s.to_owned();
    }
    let Some(budget) = max.checked_sub(str_width(tail)) else {
        return String::new();
    };
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut col = 0;
    let mut ignoring = false;
    let mut i = 0;
    while i < s.len() {
        let esc = escape_len_at(bytes, i);
        if esc > 0 {
            out.push_str(&s[i..i + esc]);
            i += esc;
            continue;
        }
        // Visible run up to the next escape, walked by grapheme cluster.
        let mut end = i;
        while end < s.len() && escape_len_at(bytes, end) == 0 {
            end += s[end..].chars().next().map_or(1, char::len_utf8);
        }
        for cluster in graphemes(&s[i..end]) {
            if ignoring {
                continue;
            }
            let cw = cluster_width(cluster);
            if col + cw > budget {
                ignoring = true;
                out.push_str(tail);
                continue;
            }
            out.push_str(cluster);
            col += cw;
        }
        i = end;
    }
    out
}

/// `s` with `sgr` re-asserted after every SGR escape inside it, so a style laid over a styled
/// string survives the string's own resets (`\x1b[0m` would otherwise end it). Other escapes (OSC
/// 8 hyperlinks, non-SGR CSI) are copied untouched. An escape that reaches the end of `s`
/// unterminated — a CSI with no final byte, an OSC with no BEL/ST, a lone ESC — is dropped.
pub fn reassert_sgr(s: &str, sgr: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 8);
    let mut i = 0;
    while let Some(j) = s[i..].find('\x1b') {
        let at = i + j;
        out.push_str(&s[i..at]);
        let n = escape_len_at(b, at).max(1);
        let seq = &s[at..at + n];
        i = at + n;
        if i == s.len() && !terminated(seq) {
            break; // copied, it would swallow whatever the caller appends (a painted row's pad)
        }
        out.push_str(seq);
        if seq.starts_with("\x1b[") && seq.ends_with('m') {
            out.push_str(sgr);
        }
    }
    out.push_str(&s[i..]);
    out
}

/// Whether an escape [`escape_len_at`] measured has its terminator: a CSI its final byte, an OSC
/// its BEL or ST. A lone ESC has none.
fn terminated(seq: &str) -> bool {
    let b = seq.as_bytes();
    if seq.starts_with("\x1b[") {
        b.len() > 2 && (0x40..=0x7e).contains(&b[b.len() - 1])
    } else if seq.starts_with("\x1b]") {
        seq.ends_with('\x07') || (b.len() > 3 && seq.ends_with("\x1b\\"))
    } else {
        false
    }
}

/// `row` painted across exactly `width` cells on the background `bg`: cut with `…` first when it
/// is wider (a wide character is never split — the cell it leaves becomes pad), `bg` re-asserted
/// after every SGR escape in it ([`reassert_sgr`]), padded by display width, then reset. The
/// row's own foreground and attributes are kept.
pub fn paint_row(row: &str, bg: &str, width: usize) -> String {
    let row = reassert_sgr(&truncate_ansi(row, width, "…"), bg);
    // Measured after the re-assert, which drops a cut-off escape the ruler would count as text.
    let pad = width.saturating_sub(ansi_width(&row));
    format!("{bg}{row}{}\x1b[0m", " ".repeat(pad))
}

/// Visible cols `[start, start+width)`: escapes always kept; a wide rune straddling a
/// boundary dropped (clip.go clipLine — the v1 promptui viewer implementation, ported
/// for the View panel's horizontal pan).
pub fn clip_line(s: &str, start: usize, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut col = 0;
    let mut i = 0;
    while i < s.len() {
        let esc = csi_len_at(bytes, i);
        if esc > 0 {
            out.push_str(&s[i..i + esc]);
            i += esc;
            continue;
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        let rw = rune_width(ch);
        if col >= start && col + rw <= start + width {
            out.push(ch);
        }
        col += rw;
        i += ch.len_utf8();
    }
    out
}

/// Hard wrap (ANSI+CJK-aware, x/ansi Hardwrap twin with `preserveSpace`) then re-emit
/// the SGR state active at each row boundary so every row renders correctly in
/// isolation (clip.go wrapANSI): a viewport clipped mid-line must not lose the line's
/// styling when the row that opened it scrolls out of view. A hyperlink the break cuts is
/// closed at the row's end and opened again on the next one, for the same reason.
pub fn wrap_ansi(s: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = hardwrap(s, width);
    let mut state = String::new();
    let mut link = String::new();
    for row in &mut rows {
        // The carry folds the ORIGINAL row (before prefixing), exactly like Go's
        // range-copy semantics — otherwise the re-emitted prefix would double.
        let original = std::mem::take(row);
        *row = format!("{state}{link}{original}");
        state = sgr_carry(&state, &original);
        link = link_carry(&link, &original);
        if !link.is_empty() {
            row.push_str(LINK_CLOSE);
        }
    }
    rows
}

/// Hard-wraps into rows of at most `width` columns, breaking word boundaries,
/// preserving escapes (zero width) and leading spaces, grapheme-cluster measured —
/// the x/ansi `Hardwrap(s, width, true)` twin restricted to what wrapANSI feeds it.
fn hardwrap(s: &str, width: usize) -> Vec<String> {
    let bytes = s.as_bytes();
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut col = 0;
    let mut i = 0;
    while i < s.len() {
        let esc = escape_len_at(bytes, i);
        if esc > 0 {
            row.push_str(&s[i..i + esc]);
            i += esc;
            continue;
        }
        let mut end = i;
        while end < s.len() && escape_len_at(bytes, end) == 0 {
            end += s[end..].chars().next().map_or(1, char::len_utf8);
        }
        for cluster in graphemes(&s[i..end]) {
            if cluster == "\n" {
                rows.push(std::mem::take(&mut row));
                col = 0;
                continue;
            }
            let cw = cluster_width(cluster);
            if col + cw > width {
                rows.push(std::mem::take(&mut row));
                col = 0;
            }
            row.push_str(cluster);
            col += cw;
        }
        i = end;
    }
    rows.push(row);
    rows
}

/// Merge a row's SGR params into the accumulated open-state string (one merged SGR
/// sequence, or `""` when reset) in order; `""`/`"0"` resets; a leading `"0;rest"`
/// clears then applies; extended sequences (`38;2;r;g;b`, `38;5;n`) survive intact
/// (clip.go sgrCarry).
pub fn sgr_carry(state: &str, row: &str) -> String {
    let mut state = state.to_owned();
    let b = row.as_bytes();
    let mut i = 0;
    while i < row.len() {
        let n = csi_len_at(b, i);
        if n == 0 {
            i += row[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let seq = &row[i..i + n];
        i += n;
        if !seq.ends_with('m') {
            continue; // CSI but not SGR
        }
        let mut params = &seq[2..seq.len() - 1];
        if params.is_empty() || params == "0" {
            state.clear();
            continue;
        }
        // A leading reset clears the state before the rest applies ("0;7").
        if let Some(rest) = params.strip_prefix("0;") {
            state.clear();
            params = rest;
        }
        if state.is_empty() {
            state = format!("\x1b[{params}m");
        } else {
            state = format!("{};{params}m", &state[..state.len() - 1]);
        }
    }
    state
}

/// PLAIN wrapper (SGR-unaware; `UserBlock` + composer echo only — never conflate with
/// [`wrap_ansi`]). Hard-wraps on rune boundaries, CJK-aware (a wide rune is never
/// split); embedded newlines START a row, they are not measured
/// (chat/replay.go wrapByWidth).
pub fn wrap_by_width(s: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    for line in s.split('\n') {
        let mut row = String::new();
        let mut cur = 0;
        for r in line.chars() {
            let rw = rune_width(r);
            if cur + rw > width {
                rows.push(std::mem::take(&mut row));
                cur = 0;
            }
            row.push(r);
            cur += rw;
        }
        rows.push(row);
    }
    rows
}
