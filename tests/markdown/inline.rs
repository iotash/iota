//! Inline renderer goldens driven through the public Writer
//! (`markdown_test.go`:429-471+ and the nesting/link/no-color suites).

use crate::harness::{
    render_md, render_md_hiding, render_md_opts, render_md_raw, sgr_params, visible,
};
use iota::markdown::Style;
use iota::markdown::hyperlink;

fn one_line(s: &str) -> String {
    s.trim_end_matches('\n').to_owned()
}

// Inline markers hidden while styling is
// still applied.
#[test]
fn inline_markers_are_hidden_while_the_styling_applies() {
    let cases = [
        ("**bold**", "bold"),
        ("__bold__", "bold"),
        ("*italic*", "italic"),
        ("_italic_", "italic"),
        ("`code`", "code"),
        ("a **b** and `c`", "a b and c"),
        ("see [docs](http://x) ok", "see docs (http://x) ok"),
        ("plain text", "plain text"),
    ];
    for (input, want) in cases {
        assert_eq!(one_line(&render_md(input)), want, "visible of {input:?}");
    }
    // The styling must still be applied (markers hidden, not just deleted).
    assert!(
        render_md_raw("**x**").contains("\x1b["),
        "bold span lost its styling"
    );
}

// H1 bold+underline, every other level
// plain bold (the reverted-faint decision), # markers hidden throughout.
#[test]
fn h1_is_bold_underlined_and_every_other_level_plain_bold() {
    let cases: [(&str, &str, &[&str], &[&str]); 4] = [
        ("# Top", "Top", &["1", "4"], &["2"]),
        ("## Second", "Second", &["1"], &["2", "4"]),
        ("### Third", "Third", &["1"], &["2", "4"]),
        ("##### Fifth", "Fifth", &["1"], &["2", "4"]),
    ];
    for (input, text, want, absent) in cases {
        let raw = render_md_raw(input);
        assert_eq!(one_line(&visible(&raw)), text, "visible of {input:?}");
        let params = sgr_params(&raw);
        for p in want {
            assert!(params.contains(*p), "{input:?} missing SGR {p}: {raw:?}");
        }
        for p in absent {
            assert!(
                !params.contains(*p),
                "{input:?} has unwanted SGR {p}: {raw:?}"
            );
        }
    }
}

// Exact bytes: rules dim-wrapped,
// including interior-space forms.
#[test]
fn a_horizontal_rule_is_dim_wrapped_byte_for_byte() {
    assert_eq!(render_md_raw("---"), "\x1b[2m---\x1b[0m\n");
    assert_eq!(render_md_raw("* * *"), "\x1b[2m* * *\x1b[0m\n");
}

// The exact 16-color SGR byte pins for
// simple spans; link params asserted as a set with the visible form.
#[test]
fn simple_spans_carry_the_exact_16_colour_sgr_bytes() {
    assert_eq!(render_md_raw("**b**"), "\x1b[1mb\x1b[0m\n");
    assert_eq!(render_md_raw("*i*"), "\x1b[3mi\x1b[0m\n");
    assert_eq!(render_md_raw("`c`"), "\x1b[36mc\x1b[0m\n");

    let raw = render_md_raw("[docs](http://x)");
    assert_eq!(one_line(&visible(&raw)), "docs (http://x)");
    let params = sgr_params(&raw);
    for p in ["36", "4", "2"] {
        assert!(params.contains(p), "link missing SGR {p}: {raw:?}");
    }
}

// Style-context composition: containers
// recurse with attributes composed, so an inner reset can never cut the outer style.
#[test]
fn nested_spans_compose_their_attributes_so_an_inner_reset_never_cuts_the_outer() {
    let bold = Style::default().bold();
    let bold_code = bold.fg(6);
    let bold_italic = bold.italic();

    let got = one_line(&render_md_raw("**a `c` b**"));
    let want = format!(
        "{}{}{}",
        bold.render("a ", true),
        bold_code.render("c", true),
        bold.render(" b", true)
    );
    assert_eq!(got, want, "bold∋code");
    // The tail after the inner span must STILL be bold (the reset-cut class).
    assert!(
        got.contains(&bold.render(" b", true)),
        "outer style lost: {got:?}"
    );

    assert_eq!(
        one_line(&render_md_raw("***x***")),
        bold_italic.render("x", true)
    );

    // Code spans stay leaves: their content is literal, never re-parsed.
    assert_eq!(one_line(&render_md("`*args*`")), "*args*");

    // Link text nests; the URL stays a dim leaf.
    let got = render_md_raw("[see `x`](http://u)");
    let link_code = Style::default().fg(6).underline().fg(6);
    assert!(
        got.contains(&link_code.render("x", true)),
        "link∋code = {got:?}, want code styled with the link underline"
    );
    assert!(
        visible(&got).contains("(http://u)"),
        "url lost: {:?}",
        visible(&got)
    );
}

// A heading
// whose text carries inline markers renders the words, never the markers themselves.
#[test]
fn a_heading_renders_its_words_never_its_inline_markers() {
    let plain = visible(&render_md("## **Bold** and `code` title\n\n"));
    assert!(
        !plain.contains("**") && !plain.contains('`'),
        "inline markers leaked into heading: {plain:?}"
    );
    assert!(
        plain.contains("Bold and code title"),
        "heading text mangled: {plain:?}"
    );
}

// Heading∋code composes heading bold +
// cyan instead of stripping.
#[test]
fn code_inside_a_heading_composes_bold_and_cyan() {
    let raw = render_md_raw("## Use `brew` now\n");
    assert!(
        visible(&raw).contains("Use brew now"),
        "heading text mangled: {:?}",
        visible(&raw)
    );
    let h2_code = Style::default().bold().fg(6);
    assert!(
        raw.contains(&h2_code.render("brew", true)),
        "heading code segment not composed (want bold+cyan): {raw:?}"
    );
}

// OSC 8 shape, zero-width for the
// ruler, control bytes stripped from the URL, NoColor bare passthrough.
#[test]
fn a_hyperlink_is_an_osc_8_of_zero_width_with_control_bytes_stripped() {
    let link = hyperlink("file:///tmp/a.png", "a.png", true);
    assert!(
        link.contains("\x1b]8;;file:///tmp/a.png") && link.contains("a.png"),
        "link = {link:?}"
    );
    assert_eq!(iota::text::ansi::ansi_width(&link), 5);

    let evil = hyperlink("file:///a\x1bZ;rm -rf", "x", true);
    assert!(
        evil.contains("]8;;file:///aZ;rm -rf"),
        "control bytes not stripped from the URL: {evil:?}"
    );

    assert_eq!(hyperlink("http://x", "plain", false), "plain");
}

// Markdown links carry the OSC 8
// wrapper around the styled text; visible text unchanged.
#[test]
fn a_markdown_link_wraps_its_styled_text_in_osc_8() {
    let got = render_md_raw("[docs](http://x)");
    assert!(
        got.contains("\x1b]8;;http://x"),
        "link not hyperlinked: {got:?}"
    );
    assert!(
        visible(&got).contains("docs (http://x)"),
        "visible text changed: {:?}",
        visible(&got)
    );
}

// The color gate: zero escape bytes
// across the whole path while markers are still hidden/replaced (layout intact).
#[test]
fn with_colour_off_no_escape_is_emitted_and_markers_stay_hidden() {
    let src = "# Title\n\n**bold**, *it*, `code` and [docs](http://x)\n\n> quoted\n\n---\n\n\
               - item one\n- item two\n\n| A | B |\n|---|---|\n| 1 | 2 |\n";
    let raw = render_md_opts(src, 80, false);
    assert!(
        !raw.contains('\x1b'),
        "NoColor output contains escapes:\n{raw:?}"
    );
    for want in [
        "Title",
        "bold, it, code",
        "docs (http://x)",
        "│ quoted",
        "---",
        "• item one",
        "┌",
    ] {
        assert!(
            raw.contains(want),
            "NoColor output missing {want:?}:\n{raw}"
        );
    }
    for bad in ["# Title", "**bold**", "`code`", "> quoted", "- item"] {
        assert!(
            !raw.contains(bad),
            "NoColor output still shows markup {bad:?}:\n{raw}"
        );
    }
}

// CommonMark 0.31 §2.4 backslash escapes (Go had only `\$` — DIVERGENCES X-56). Each row:
// the source, what is visible. The same rows are what comrak (`/export`) makes of them.
#[test]
fn backslash_escapes_follow_commonmark() {
    let cases = [
        (r"\*not em\*", "*not em*"),
        (r"\_x\_", "_x_"),
        (r"\`not code\`", "`not code`"),
        (r"\[a\](b)", "[a](b)"),
        (r"a \\ b", r"a \ b"),
        (r"\!\#\%\&\~\|", "!#%&~|"),
        (r"\# not a heading", "# not a heading"),
        (r"\- not a bullet", "- not a bullet"),
        (r"1\. not ordered", "1. not ordered"),
        // Not ASCII punctuation: the backslash stays.
        (r"\a \é \1", r"\a \é \1"),
        // No escapes in a code span or an autolink.
        (r"`a \* b`", r"a \* b"),
        (r"<http://a\_b>", r"<http://a\_b>"),
        // A doubled backslash does not escape what follows it.
        (r"\\*em*", r"\em"),
        (r"\\$x$", r"\x"),
        // An escaped delimiter neither opens nor closes.
        (r"*a\*b*", "a*b"),
        (r"**a\*b**", "a*b"),
        (r"__a\_b__", "a_b"),
        // A link's text and destination are unescaped.
        (r"[l\]x](http://a\_b)", "l]x (http://a_b)"),
        // Math keeps its own rules: `\$` is a dollar, `\(…\)` stays math.
        (r"\$5 and \$6", "$5 and $6"),
        (r"\(x\)", "x"),
        // Deliberate: a backslash at the end of a line stays visible (X-56).
        ("line\\\nnext", "line\\\nnext"),
    ];
    for (input, want) in cases {
        assert_eq!(one_line(&render_md(input)), want, "visible of {input:?}");
    }
    // Styling: an escaped star is not emphasis, a star after an escaped backslash is.
    assert!(!render_md_raw(r"\*x\*").contains("\x1b[3m"));
    assert!(render_md_raw(r"\\*x*").contains("\x1b[3m"));
    // An escaped backtick opens no code span (no cyan).
    assert!(!render_md_raw(r"\`x\`").contains("\x1b[36m"));
}

// The address of a link is what CommonMark reads: parentheses that balance are part of it, a title is
// not. The hyperlink (what a click opens) and the shown URL are the one value.
#[test]
fn a_links_address_keeps_balanced_parentheses_and_drops_the_title() {
    let rust = "https://en.wikipedia.org/wiki/Rust_(language)";
    for (input, text, url) in [
        (
            "[Rust](https://en.wikipedia.org/wiki/Rust_(language))",
            "Rust",
            rust,
        ),
        (
            "([Rust](https://en.wikipedia.org/wiki/Rust_(language)))",
            "Rust",
            rust,
        ),
        ("[x](http://a/f(g(h))i)", "x", "http://a/f(g(h))i"),
        (r"[x](http://a/\(b)", "x", "http://a/(b"),
        (r#"[text](https://a.com "title")"#, "text", "https://a.com"),
        ("[text](https://a.com 'title')", "text", "https://a.com"),
        ("[text](https://a.com (title))", "text", "https://a.com"),
        (
            r#"[text](https://a.com   "a :) \" b" )"#,
            "text",
            "https://a.com",
        ),
        (
            r#"[text](https://a.com/b_(c) "title")"#,
            "text",
            "https://a.com/b_(c)",
        ),
        // Not a title: nothing closes it, or it is not last.
        (r#"[x](my "best" file.md)"#, "x", r#"my "best" file.md"#),
        ("[x](my file.md)", "x", "my file.md"),
    ] {
        let raw = render_md_raw(input);
        assert!(
            raw.contains(&format!("\x1b]8;;{url}\x1b\\")),
            "{input:?}: {raw:?}"
        );
        let shown = visible(&raw);
        assert!(
            shown.contains(&format!("{text} ({url})")),
            "{input:?}: {shown:?}"
        );
    }
    // Two links on a line stay two, and an address that never balances is no link.
    assert_eq!(
        one_line(&render_md("[a](http://a/(b)) and [c](http://c)")),
        "a (http://a/(b)) and c (http://c)"
    );
    let open = "[x](http://a/(b";
    assert_eq!(one_line(&render_md(open)), open);
    let open = "[x](http://a/(b)";
    assert_eq!(one_line(&render_md(open)), open);
}

// When a link's address is shown (DIVERGENCES X-125): `hidden` where the terminal shows hyperlinks,
// `shown` everywhere else — an unsupported terminal, `link_urls: always`, NO_COLOR.
#[test]
fn a_links_address_is_hidden_only_where_a_click_gives_it_back() {
    for (input, hidden, shown) in [
        ("[docs](https://a.com/x)", "docs", "docs (https://a.com/x)"),
        ("[docs](HTTP://a.com)", "docs", "docs (HTTP://a.com)"),
        ("[mail](mailto:a@b.c)", "mail", "mail (mailto:a@b.c)"),
        ("[a@b.c](mailto:a@b.c)", "a@b.c", "a@b.c (mailto:a@b.c)"),
        // Not one the gestures act on.
        (
            "[the parser](src/parser.rs)",
            "the parser (src/parser.rs)",
            "the parser (src/parser.rs)",
        ),
        (
            "[n](file:///tmp/n)",
            "n (file:///tmp/n)",
            "n (file:///tmp/n)",
        ),
        // The text is the address: once, everywhere, whatever markers it seems to hold.
        (
            "[https://a.com](https://a.com)",
            "https://a.com",
            "https://a.com",
        ),
        (
            "[**https://a.com**](https://a.com)",
            "https://a.com",
            "https://a.com",
        ),
        (
            "[https://a.com/__init__.py](https://a.com/__init__.py)",
            "https://a.com/__init__.py",
            "https://a.com/__init__.py",
        ),
        ("[src/a.rs](src/a.rs)", "src/a.rs", "src/a.rs"),
    ] {
        let raw = render_md_hiding(input, 80, true);
        assert_eq!(one_line(&visible(&raw)), hidden, "{input:?}");
        assert!(raw.contains("\x1b]8;;"), "the link is written: {raw:?}");
        let raw = render_md_opts(input, 80, true);
        assert_eq!(one_line(&visible(&raw)), shown, "{input:?}");
        assert!(raw.contains("\x1b]8;;"), "the link is written: {raw:?}");
        for plain in [
            render_md_hiding(input, 80, false),
            render_md_opts(input, 80, false),
        ] {
            assert_eq!(one_line(&plain), shown, "{input:?} without color");
        }
    }
}

// A text that names another address never stands in for the one the link goes to.
#[test]
fn a_text_that_looks_like_another_address_never_hides_the_real_one() {
    for text in [
        "https://bank.com",
        "HTTPS://bank.com",
        "www.bank.com",
        "see https://bank.com/login",
        "**https:**//bank.com",
        "`www.bank.com`",
        "ftp://bank.com",
        "mailto:a@bank.com",
        "https://evil.com/",
    ] {
        let raw = render_md_hiding(&format!("[{text}](https://evil.com)"), 80, true);
        let shown = one_line(&visible(&raw));
        assert!(shown.ends_with(" (https://evil.com)"), "{text}: {shown:?}");
    }
}

// Everywhere a link is rendered, and measured by what is shown.
#[test]
fn every_block_follows_the_rule_and_is_laid_out_on_what_is_shown() {
    let link = format!("[docs](https://a.com/{})", "x".repeat(60));
    let url = format!("(https://a.com/{})", "x".repeat(60));
    for src in [
        format!("see {link}"),
        format!("- item {link}\n  - nested {link}"),
        format!("> quote {link}"),
        format!("## Heading {link}"),
        format!("**bold {link}**"),
        format!("| h | i |\n|---|---|\n| {link} | b |"),
        format!("| {link} | i |\n|---|---|\n| a | b |"),
        format!("| **{link}** | i |\n|---|---|\n| a | b |"),
    ] {
        let hidden = render_md_hiding(&src, 200, true);
        assert!(hidden.contains("\x1b]8;;https://a.com/"), "{hidden:?}");
        let hidden = visible(&hidden);
        assert!(hidden.contains("docs"), "{hidden}");
        assert!(!hidden.contains("a.com"), "{hidden}");
        let shown = visible(&render_md_opts(&src, 200, true));
        assert!(shown.contains(&format!("docs {url}")), "{shown}");
    }
    // A column is as wide as the text it shows, in the header and below it.
    let src = format!("| {link} | i |\n|---|---|\n| {link} | b |");
    assert_eq!(
        visible(&render_md_hiding(&src, 80, true)),
        "┌──────┬─────┐\n│ docs │ i   │\n├──────┼─────┤\n│ docs │ b   │\n└──────┴─────┘\n"
    );
    // A list item that fits by its text does not wrap.
    let item = visible(&render_md_hiding(&format!("- see {link} now"), 20, true));
    assert_eq!(item, "• see docs now\n");
}
