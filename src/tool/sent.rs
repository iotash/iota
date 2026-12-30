//! The files `send_user_file` showed: what one is, and the result text that names them. The text is both what
//! the model reads and the session's record, so its writer ([`report`]) and its reader ([`read_report`], the
//! resume replay's) stand together here.
//!
//! ```text
//! Shown to the user:
//! - charts/q3.png (image/png, 48.2 KB, 1200×800)
//! - report.html (text/html, 12.0 KB)
//! - big.png (image/png, 31.0 MB, not drawn: larger than 20.0 MB)
//! Not shown: nope.txt: file does not exist
//! ```

use std::path::{Path, PathBuf};

use crate::provider::model::Attachment;
use crate::tool::args::resolve_path;

/// The tool's wire name.
pub(crate) const SEND_USER_FILE: &str = "send_user_file";

/// The line above the files shown.
const SHOWN: &str = "Shown to the user:";
/// What a refused file's line starts with.
const NOT_SHOWN: &str = "Not shown: ";
/// What the third fact of an image that is listed, not drawn, starts with.
const NOT_DRAWN: &str = "not drawn: ";

/// One file shown to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentFile {
    /// Where it is, for the link.
    pub path: PathBuf,
    /// Its path as shown: relative to the project root inside it, absolute outside, on one line.
    pub name: String,
    /// Its type, its size and, for an image, its pixels or why it is not drawn.
    pub facts: Vec<String>,
    /// The picture, as the PNG a terminal is sent.
    pub image: Option<Attachment>,
}

impl SentFile {
    /// The third fact of an image that cannot be drawn.
    pub(crate) fn not_drawn(why: &str) -> String {
        format!("{NOT_DRAWN}{}", one_line(why))
    }

    /// Its line in the result.
    fn line(&self) -> String {
        format!("- {} ({})", self.name, self.facts.join(", "))
    }

    /// The file a result line names, without its picture; a relative path is `root`'s.
    fn read(line: &str, root: &Path) -> Option<Self> {
        let body = line.strip_prefix("- ")?.strip_suffix(')')?;
        // The facts open at the last ` (` a MIME type follows: a name and a reason may hold others.
        let (name, facts) = body.rmatch_indices(" (").find_map(|(i, open)| {
            let facts = &body[i + open.len()..];
            let (mime, _) = facts.split_once(", ")?;
            (mime.contains('/') && !mime.contains(' ')).then_some((&body[..i], facts))
        })?;
        Some(Self {
            path: resolve_path(root, name),
            name: name.to_owned(),
            facts: facts.splitn(3, ", ").map(str::to_owned).collect(),
            image: None,
        })
    }

    /// Whether its line says it was drawn.
    fn drawn(&self) -> bool {
        self.facts.get(2).is_some_and(|f| !f.starts_with(NOT_DRAWN))
    }
}

/// The last element of a shown path: the name a picture is recorded under.
pub(crate) fn base_name(name: &str) -> String {
    Path::new(name)
        .file_name()
        .map_or_else(|| name.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// `s` with every control character a space: a file may be named anything, and both the record and the row on
/// screen are one line.
pub(crate) fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The result text for the files shown and the `(path, reason)` of those that were not.
pub(crate) fn report(files: &[SentFile], refused: &[(String, String)]) -> String {
    let mut lines = Vec::new();
    if !files.is_empty() {
        lines.push(SHOWN.to_owned());
        lines.extend(files.iter().map(SentFile::line));
    }
    lines.extend(
        refused
            .iter()
            .map(|(path, why)| format!("{NOT_SHOWN}{}: {}", one_line(path), one_line(why))),
    );
    lines.join("\n")
}

/// The files a recorded result shows, each drawn one with its picture out of the message's `attachments`.
pub(crate) fn read_report(text: &str, attachments: &[Attachment], root: &Path) -> Vec<SentFile> {
    let Some(rest) = text.strip_prefix(SHOWN) else {
        return Vec::new();
    };
    let mut pictures = attachments.iter().peekable();
    rest.lines()
        .filter_map(|line| SentFile::read(line, root))
        .map(|mut file| {
            // By name as well as by order: a picture lost from the bundle must not shift the others.
            if file.drawn() {
                file.image = pictures
                    .next_if(|a| a.filename == base_name(&file.name))
                    .cloned();
            }
            file
        })
        .collect()
}

/// The lines of a result that name what was not shown.
pub(crate) fn refusals(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|l| l.starts_with(NOT_SHOWN))
}

#[cfg(test)]
mod tests {
    use super::{SentFile, read_report, refusals, report};
    use crate::provider::model::Attachment;
    use std::path::Path;

    fn file(name: &str, facts: &[&str], image: Option<&str>) -> SentFile {
        SentFile {
            path: Path::new("/p").join(name),
            name: name.to_owned(),
            facts: facts.iter().map(|f| (*f).to_owned()).collect(),
            image: image.map(|n| Attachment {
                filename: n.to_owned(),
                mime_type: "image/png".to_owned(),
                data: vec![1],
            }),
        }
    }

    /// What is written is what is read back, names and reasons with parentheses and commas included.
    #[test]
    fn a_report_reads_back_as_it_was_written() {
        let files = [
            file(
                "a/q3 (1).png",
                &["image/png", "2 B", "2×2"],
                Some("q3 (1).png"),
            ),
            file("r (text/x, y).html", &["text/html", "12.0 KB"], None),
            file(
                "b.png",
                &["image/png", "9 B", "not drawn: bad (x, y), z"],
                None,
            ),
            file("/out/c.gif", &["image/gif", "2 B", "1×1"], Some("c.gif")),
        ];
        let text = report(
            &files,
            &[("no\npe".to_owned(), "is a directory".to_owned())],
        );
        let images: Vec<Attachment> = files.iter().filter_map(|f| f.image.clone()).collect();
        assert_eq!(read_report(&text, &images, Path::new("/p")), files);
        assert_eq!(
            refusals(&text).collect::<Vec<_>>(),
            ["Not shown: no pe: is a directory"]
        );
        // The first picture is gone from the bundle: the second still finds its own file.
        let read = read_report(&text, &images[1..], Path::new("/p"));
        assert_eq!((&read[0].image, &read[3].image), (&None, &files[3].image));
        assert!(read_report("Not shown: x: y", &[], Path::new("/p")).is_empty());
    }
}
