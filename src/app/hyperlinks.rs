//! Whether a markdown link may be shown as its text alone: the terminal is known to support OSC 8
//! hyperlinks ([`Hyperlinks::detect`], resolved ONCE at the binary edge beside
//! [`ColorMode::detect`](super::color::ColorMode::detect)) and the config's `link_urls:` leaves it to
//! that ([`LinkUrls`]). The renderer gets the answer as
//! [`RenderOptions::hide_link_urls`](crate::markdown::RenderOptions::hide_link_urls); nothing else asks.
//!
//! It decides what is VISIBLE, not what is written: the OSC 8 goes out whenever color is on, and a
//! terminal without support ignores it (DIVERGENCES X-125). So a wrong "supported" is the costly
//! mistake — the address is gone from the screen — and everything not known reads as unsupported.

use std::sync::OnceLock;

use crate::app::env::Env;

/// Whether the terminal is known to support OSC 8 hyperlinks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hyperlinks {
    /// It is.
    On,
    /// It is not, or nothing says so.
    Off,
}

impl Hyperlinks {
    /// Decides from the environment alone, in this order:
    ///
    /// 1. `FORCE_HYPERLINK=1` / `FORCE_HYPERLINK=0`: the user's answer (any other value is none);
    /// 2. inside tmux or screen: off. Whether they pass a link on depends on their configuration, and
    ///    the variables of the terminal outside leak into their panes, so this comes before those;
    /// 3. `TERM_PROGRAM`, which the terminal sets itself: it alone decides, so what an outer
    ///    terminal left behind (VS Code started from kitty) does not. A minimum version whose
    ///    `TERM_PROGRAM_VERSION` cannot be read is not met: these terminals always set it;
    /// 4. the variables of terminals that do not set it, and `TERM`, which alone survives `ssh`.
    ///    Only VTE gives a version there. kitty (0.19), Alacritty (0.11), foot (1.7) and Windows
    ///    Terminal (1.4) do not, and are taken as new enough: each of those releases is years old.
    pub fn detect(env: &Env) -> Self {
        let var = |name: &str| env.var(name);
        match var("FORCE_HYPERLINK").as_deref() {
            Some("1") => return Self::On,
            Some("0") => return Self::Off,
            _ => {}
        }
        let term = var("TERM").unwrap_or_default();
        let supported = if var("TMUX").is_some()
            || var("STY").is_some()
            || term.starts_with("tmux")
            || term.starts_with("screen")
        {
            false
        } else if let Some(program) = var("TERM_PROGRAM") {
            let at_least = |min| {
                var("TERM_PROGRAM_VERSION")
                    .and_then(|v| major_minor(&v))
                    .is_some_and(|v| v >= min)
            };
            match program.as_str() {
                "ghostty" | "WezTerm" | "kitty" | "alacritty" | "foot" => true,
                "iTerm.app" => at_least((3, 1)),
                "vscode" => at_least((1, 72)),
                _ => false,
            }
        } else {
            ["KITTY_WINDOW_ID", "ALACRITTY_WINDOW_ID", "WT_SESSION"]
                .iter()
                .any(|name| var(name).is_some())
                || matches!(
                    term.as_str(),
                    "xterm-ghostty"
                        | "xterm-kitty"
                        | "wezterm"
                        | "alacritty"
                        | "alacritty-direct"
                        | "foot"
                        | "foot-extra"
                        | "foot-direct"
                )
                || var("VTE_VERSION").is_some_and(|v| vte(&v))
        };
        if supported { Self::On } else { Self::Off }
    }
}

/// The first two numbers of a dotted version (`3.5.0beta1` → 3, 5; `4` → 4, 0).
fn major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    Some((major, minor))
}

/// `VTE_VERSION` is `major * 10000 + minor * 100 + micro` (0.52.2 is `5202`). Hyperlinks came with
/// 0.50, and crash it before 0.50.4 and, in the next series, before 0.52.2.
fn vte(version: &str) -> bool {
    version
        .parse::<u32>()
        .is_ok_and(|v| (5004..5100).contains(&v) || v >= 5202)
}

/// The config's `link_urls:` — when a link's address is shown after its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkUrls {
    /// Where the terminal is not known to support hyperlinks, and wherever the text alone would hide
    /// something a click cannot give back (the renderer's rule).
    #[default]
    Auto,
    /// In every terminal.
    Always,
}

/// The process-wide answers. Unset — a test, a consumer that never decides — nothing is hidden.
static SUPPORT: OnceLock<Hyperlinks> = OnceLock::new();
static URLS: OnceLock<LinkUrls> = OnceLock::new();

/// Records what the terminal supports, for the rest of the process; the first call wins, like
/// [`color::init`](super::color::init).
pub fn init(support: Hyperlinks) {
    SUPPORT.get_or_init(|| support);
}

/// Records the config's `link_urls:`, once it is loaded and before anything renders; the first call wins.
pub(crate) fn set_urls(urls: LinkUrls) {
    URLS.get_or_init(|| urls);
}

/// Whether the renderer may leave a link's address out.
pub(crate) fn hide_urls() -> bool {
    may_hide(
        SUPPORT.get().copied().unwrap_or(Hyperlinks::Off),
        URLS.get().copied().unwrap_or_default(),
    )
}

fn may_hide(support: Hyperlinks, urls: LinkUrls) -> bool {
    support == Hyperlinks::On && urls == LinkUrls::Auto
}

#[cfg(test)]
mod tests {
    use super::{Env, Hyperlinks, LinkUrls, may_hide};

    fn on(vars: &[(&str, &str)]) -> bool {
        Hyperlinks::detect(&Env::fixed(vars)) == Hyperlinks::On
    }

    #[test]
    fn each_terminal_on_the_list_is_recognised() {
        for vars in [
            &[("TERM_PROGRAM", "ghostty")][..],
            &[("TERM", "xterm-ghostty")],
            &[
                ("TERM_PROGRAM", "WezTerm"),
                ("TERM_PROGRAM_VERSION", "20240203-110809-5046fc22"),
            ],
            &[("TERM", "wezterm")],
            &[("KITTY_WINDOW_ID", "1")],
            &[("TERM", "xterm-kitty")],
            &[("ALACRITTY_WINDOW_ID", "1"), ("TERM", "xterm-256color")],
            &[("TERM", "alacritty")],
            &[("TERM", "foot")],
            &[("TERM", "foot-extra")],
            &[("TERM_PROGRAM", "foot"), ("TERM_PROGRAM_VERSION", "1.14.0")],
            &[("WT_SESSION", "0c1b7a3e")],
        ] {
            assert!(on(vars), "{vars:?}");
        }
    }

    #[test]
    fn a_version_is_held_to_its_minimum() {
        for (program, version, want) in [
            ("iTerm.app", "3.1.0", true),
            ("iTerm.app", "3.5.0beta1", true),
            ("iTerm.app", "4", true),
            ("iTerm.app", "3.0.15", false),
            ("iTerm.app", "2.9", false),
            ("iTerm.app", "", false),
            ("iTerm.app", "nightly", false),
            ("vscode", "1.72.0", true),
            ("vscode", "1.107.0-insider", true),
            ("vscode", "2.0.0", true),
            ("vscode", "1.71.2", false),
            ("vscode", "", false),
        ] {
            let vars = [("TERM_PROGRAM", program), ("TERM_PROGRAM_VERSION", version)];
            assert_eq!(on(&vars), want, "{program} {version:?}");
        }
        for (version, want) in [
            ("5003", false),
            ("5004", true),
            ("5100", false),
            ("5201", false),
            ("5202", true),
            ("7600", true),
            ("10000", true),
            ("0.52.2", false),
        ] {
            assert_eq!(on(&[("VTE_VERSION", version)]), want, "VTE {version}");
        }
    }

    #[test]
    fn anything_else_is_unsupported() {
        for vars in [
            &[][..],
            &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")],
            &[
                ("TERM_PROGRAM", "Apple_Terminal"),
                ("TERM_PROGRAM_VERSION", "455"),
            ],
            &[("TERM_PROGRAM", "WarpTerminal")],
            // The terminal's own name outranks what the one it was started from left behind.
            &[("TERM_PROGRAM", "Apple_Terminal"), ("KITTY_WINDOW_ID", "1")],
            &[
                ("TERM_PROGRAM", "vscode"),
                ("TERM_PROGRAM_VERSION", "1.60.0"),
                ("WT_SESSION", "x"),
            ],
        ] {
            assert!(!on(vars), "{vars:?}");
        }
    }

    /// The variables of the terminal outside are all there in a multiplexer's pane.
    #[test]
    fn tmux_and_screen_are_unsupported_whatever_leaks_in() {
        for inside in [
            ("TMUX", "/tmp/tmux-501/default,1,0"),
            ("STY", "1234.pts-0.host"),
            ("TERM", "tmux-256color"),
            ("TERM", "screen-256color"),
            ("TERM", "screen"),
        ] {
            for outer in [
                ("TERM_PROGRAM", "ghostty"),
                ("KITTY_WINDOW_ID", "1"),
                ("WT_SESSION", "x"),
                ("VTE_VERSION", "7600"),
            ] {
                assert!(!on(&[inside, outer]), "{inside:?} {outer:?}");
            }
        }
    }

    #[test]
    fn force_hyperlink_overrides_detection_both_ways() {
        assert!(on(&[("FORCE_HYPERLINK", "1")]));
        assert!(on(&[
            ("FORCE_HYPERLINK", "1"),
            ("TMUX", "x"),
            ("TERM", "tmux-256color")
        ]));
        assert!(!on(&[
            ("FORCE_HYPERLINK", "0"),
            ("TERM_PROGRAM", "ghostty")
        ]));
        // Any other value says nothing: detection decides.
        for value in ["", "yes"] {
            assert!(on(&[
                ("FORCE_HYPERLINK", value),
                ("TERM_PROGRAM", "ghostty")
            ]));
            assert!(!on(&[("FORCE_HYPERLINK", value)]));
        }
    }

    #[test]
    fn addresses_are_hidden_only_with_support_and_auto() {
        assert!(may_hide(Hyperlinks::On, LinkUrls::Auto));
        assert!(!may_hide(Hyperlinks::On, LinkUrls::Always));
        assert!(!may_hide(Hyperlinks::Off, LinkUrls::Auto));
        assert!(!may_hide(Hyperlinks::Off, LinkUrls::Always));
        assert!(!super::hide_urls(), "nothing decided: nothing hidden");
    }
}
