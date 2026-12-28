//! Whether the terminal draws pictures sent to it — the Kitty graphics protocol WITH Unicode placeholders
//! ([`Graphics::detect`], resolved ONCE at the binary edge beside
//! [`Hyperlinks::detect`](super::hyperlinks::Hyperlinks::detect)). Whoever turns an image into a block asks
//! `current`; everywhere the answer is [`Graphics::None`] the picture is half blocks.
//!
//! A wrong "supported" shows empty boxes and no reply ever says so (the transmit is quiet), so the list is
//! the terminals known to have placeholders, and speaking the protocol is not enough: `WezTerm`, Konsole, Warp
//! and iTerm2 draw Kitty graphics and have none.

use std::sync::OnceLock;

use crate::app::color::ColorMode;
use crate::app::env::Env;

/// How the terminal is sent a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Graphics {
    /// The Kitty graphics protocol, shown through Unicode placeholders.
    Kitty,
    /// It is not: half blocks.
    None,
}

impl Graphics {
    /// Decides from the color decision and the environment, in this order:
    ///
    /// 1. color off: none, forced or not. A placeholder names its image in its foreground color, which
    ///    never reaches the terminal then;
    /// 2. `IOTA_IMAGES=kitty` / `IOTA_IMAGES=off`: the user's answer (any other value is none);
    /// 3. inside tmux or screen: none. The transmit needs a passthrough they may not allow, and the
    ///    variables of the terminal outside leak into their panes;
    /// 4. `TERM`, which the terminal sets for itself, or `TERM_PROGRAM` names Ghostty or kitty;
    /// 5. `KITTY_WINDOW_ID`, unless `TERM_PROGRAM` names another terminal (one started from kitty).
    ///
    /// Placeholders came with kitty 0.28; no variable gives its version, and it is taken as new enough.
    pub fn detect(env: &Env, color: ColorMode) -> Self {
        let var = |name: &str| env.var(name);
        if !color.is_on() {
            return Self::None;
        }
        match var("IOTA_IMAGES").as_deref() {
            Some("kitty") => return Self::Kitty,
            Some("off") => return Self::None,
            _ => {}
        }
        let term = var("TERM").unwrap_or_default();
        if var("TMUX").is_some()
            || var("STY").is_some()
            || term.starts_with("tmux")
            || term.starts_with("screen")
        {
            return Self::None;
        }
        let supported = matches!(term.as_str(), "xterm-kitty" | "xterm-ghostty")
            || match var("TERM_PROGRAM") {
                Some(program) => matches!(program.as_str(), "ghostty" | "kitty"),
                None => var("KITTY_WINDOW_ID").is_some(),
            };
        if supported { Self::Kitty } else { Self::None }
    }
}

/// The process-wide answer. Unset — a test, a consumer that never decides — pictures are half blocks.
static GRAPHICS: OnceLock<Graphics> = OnceLock::new();

/// Records the answer for the rest of the process; the first call wins, like
/// [`color::init`](super::color::init).
pub fn init(graphics: Graphics) {
    GRAPHICS.get_or_init(|| graphics);
}

/// The answer in force ([`Graphics::None`] until [`init`] says otherwise).
pub(crate) fn current() -> Graphics {
    GRAPHICS.get().copied().unwrap_or(Graphics::None)
}

#[cfg(test)]
mod tests {
    use super::{ColorMode, Env, Graphics};

    fn kitty(vars: &[(&str, &str)]) -> bool {
        Graphics::detect(&Env::fixed(vars), ColorMode::On) == Graphics::Kitty
    }

    #[test]
    fn ghostty_and_kitty_are_recognised() {
        for vars in [
            &[("TERM_PROGRAM", "ghostty")][..],
            &[("TERM_PROGRAM", "kitty")],
            &[("TERM", "xterm-ghostty")],
            &[("TERM", "xterm-kitty")],
            &[("KITTY_WINDOW_ID", "1"), ("TERM", "xterm-256color")],
            // Started from another terminal: `TERM` is its own.
            &[("TERM", "xterm-kitty"), ("TERM_PROGRAM", "Apple_Terminal")],
        ] {
            assert!(kitty(vars), "{vars:?}");
        }
    }

    /// Speaking the Kitty protocol without placeholders is not enough.
    #[test]
    fn anything_else_is_unsupported() {
        for vars in [
            &[][..],
            &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")],
            &[("TERM_PROGRAM", "WezTerm")],
            &[("TERM", "wezterm")],
            &[("TERM_PROGRAM", "WarpTerminal")],
            &[
                ("TERM_PROGRAM", "iTerm.app"),
                ("TERM_PROGRAM_VERSION", "3.6.0"),
            ],
            &[("KONSOLE_VERSION", "240800"), ("TERM", "xterm-256color")],
            // The terminal's own name outranks what the one it was started from left behind.
            &[("TERM_PROGRAM", "vscode"), ("KITTY_WINDOW_ID", "1")],
        ] {
            assert!(!kitty(vars), "{vars:?}");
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
        ] {
            for outer in [("TERM_PROGRAM", "ghostty"), ("KITTY_WINDOW_ID", "1")] {
                assert!(!kitty(&[inside, outer]), "{inside:?} {outer:?}");
            }
        }
    }

    #[test]
    fn iota_images_overrides_detection_both_ways() {
        assert!(kitty(&[("IOTA_IMAGES", "kitty")]));
        assert!(kitty(&[("IOTA_IMAGES", "kitty"), ("TMUX", "x")]));
        assert!(!kitty(&[
            ("IOTA_IMAGES", "off"),
            ("TERM_PROGRAM", "ghostty")
        ]));
        // Any other value says nothing: detection decides.
        for value in ["", "1", "sixel"] {
            assert!(kitty(&[
                ("IOTA_IMAGES", value),
                ("TERM_PROGRAM", "ghostty")
            ]));
            assert!(!kitty(&[("IOTA_IMAGES", value)]));
        }
    }

    /// The image's id travels in the foreground color, so without color not even a forced one works.
    #[test]
    fn color_off_is_none_even_forced() {
        for vars in [
            [("TERM_PROGRAM", "ghostty")],
            [("TERM", "xterm-kitty")],
            [("IOTA_IMAGES", "kitty")],
        ] {
            assert_eq!(
                Graphics::detect(&Env::fixed(&vars), ColorMode::Off),
                Graphics::None,
                "{vars:?}"
            );
        }
    }
}
