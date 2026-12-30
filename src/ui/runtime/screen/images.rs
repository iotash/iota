//! The pictures the terminal draws itself (the Kitty graphics protocol, `app::graphics`): which ones the
//! screen holds, and the bytes that send and delete them. The conversation only holds the text that shows
//! them (`ui::picture`).
//!
//! The terminal keeps one image store per screen, so a picture is there exactly while the alternate screen
//! is held: sent before the first frame that can show it, deleted on every way out ([`Images::take_down`]),
//! and sent again after the next way in ([`Images::unsend`]). A resize and a scroll send nothing: clearing
//! the screen leaves a placeholder's image alone.
//!
//! Nothing is answered (`q=2`): a reply would arrive as typed keys.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::atomic::Ordering;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::ui::picture::Picture;

/// The most pictures held, the newest kept: at 8 MB each in the terminal's memory (`imgterm`'s pixel cap)
/// well inside its quota (320 MB in kitty), and few enough to send again on every way in.
pub(crate) const IMAGE_CAP: usize = 8;

const _: () = assert!(
    crate::tool::builtins::show_file::SHOW_MAX_FILES <= IMAGE_CAP,
    "one call's pictures are all held"
);

/// The longest payload of one command, the protocol's limit.
const CHUNK: usize = 4096;

/// A change to the pictures held.
pub(crate) enum ImageOp {
    /// Hold this one too.
    Add(Picture),
    /// Hold none (`/new`).
    Clear,
}

struct Held {
    picture: Picture,
    /// Whether the terminal has it.
    sent: bool,
}

/// The pictures held, oldest first, and the ids of those let go that the terminal still has.
#[derive(Default)]
pub(super) struct Images {
    held: VecDeque<Held>,
    gone: Vec<u32>,
}

impl Images {
    /// Applies `op`, writing nothing; says whether a picture was let go (its block is half blocks now).
    pub(super) fn apply(&mut self, op: ImageOp) -> bool {
        let keep = match op {
            ImageOp::Add(picture) => {
                picture.live.store(true, Ordering::Relaxed);
                self.held.push_back(Held {
                    picture,
                    sent: false,
                });
                IMAGE_CAP
            }
            ImageOp::Clear => 0,
        };
        let excess = self.held.len().saturating_sub(keep);
        for Held { picture, sent } in self.held.drain(..excess) {
            picture.live.store(false, Ordering::Relaxed);
            if sent {
                self.gone.push(picture.id);
            }
        }
        excess > 0
    }

    /// Brings the terminal up to date: deletes what was let go, sends what it does not have.
    pub(super) fn send(&mut self, out: &mut impl Write) -> io::Result<()> {
        for id in self.gone.drain(..) {
            out.write_all(delete_seq(id).as_bytes())?;
        }
        for held in self.held.iter_mut().filter(|h| !h.sent) {
            transmit(&held.picture, out)?;
            held.sent = true;
        }
        Ok(())
    }

    /// The alternate screen was entered: its store holds nothing to rely on.
    pub(super) fn unsend(&mut self) {
        for held in &mut self.held {
            held.sent = false;
        }
    }

    /// The bytes that delete every picture the terminal has, for the alternate screen about to be left.
    pub(super) fn take_down(&mut self) -> String {
        let sent = self.sent();
        self.unsend();
        self.gone.drain(..).chain(sent).map(delete_seq).collect()
    }

    /// The ids of the held pictures the terminal has.
    pub(super) fn sent(&self) -> Vec<u32> {
        let sent = self.held.iter().filter(|h| h.sent);
        sent.map(|h| h.picture.id).collect()
    }
}

/// Deletes image `id`: its placement and its data.
pub(crate) fn delete_seq(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

/// Sends `p` and makes the virtual placement its placeholders show, in one command cut into chunks.
fn transmit(p: &Picture, out: &mut impl Write) -> io::Result<()> {
    let data = STANDARD.encode(&p.png);
    let mut head = format!("a=T,U=1,q=2,f=100,i={},c={},r={},", p.id, p.cols, p.rows);
    let mut rest = data.as_str();
    loop {
        let (chunk, tail) = rest.split_at(rest.len().min(CHUNK));
        let more = u8::from(!tail.is_empty());
        write!(out, "\x1b_G{head}m={more};{chunk}\x1b\\")?;
        if tail.is_empty() {
            return Ok(());
        }
        "q=2,".clone_into(&mut head);
        rest = tail;
    }
}
