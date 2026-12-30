//! The block of a `send_user_file` call: the header, the caption, then the files in order — an image drawn
//! like a generated one, any other file one line. The live walk and the resume replay both make it here.

use crate::headless::images::{IMAGE_INDENT_COLS, IMAGE_MAX_COLS, IMAGE_MAX_ROWS};
use crate::markdown::hyperlink;
use crate::provider::model::JsonObject;
use crate::repl::render::replay::file_exists;
use crate::repl::render::styles::{dim, red};
use crate::tool::args::str_arg;
use crate::tool::fmt::{LabelBody, ToolLabel};
use crate::tool::sent::{SEND_USER_FILE, SentFile, one_line, refusals};
use crate::ui::facade::{Block, Picture};
use crate::ui::render::label::paint_label;

/// The block of the call `args` that showed `files`, `result` its text (what was not shown is there), at
/// `width` columns, and the pictures to register before it is printed.
pub(crate) fn sent_blocks(
    args: &JsonObject,
    files: &[SentFile],
    result: &str,
    width: usize,
) -> (Vec<Block>, Vec<Picture>) {
    let indent = " ".repeat(IMAGE_INDENT_COLS);
    let header = paint_label(&ToolLabel {
        name: SEND_USER_FILE.to_owned(),
        body: LabelBody::Phrase(String::new()),
    });
    let unit = if files.len() == 1 { "file" } else { "files" };
    let mut blocks = vec![Block::Row(format!(
        "{header}{}",
        dim(&format!(" {} {unit}", files.len()))
    ))];
    let caption = one_line(str_arg(args, "caption").trim());
    if !caption.is_empty() {
        blocks.push(Block::Row(dim(&format!("{indent}{caption}"))));
    }
    let max_cols = IMAGE_MAX_COLS.min(width.saturating_sub(2 + IMAGE_INDENT_COLS));
    let mut pictures = Vec::new();
    for file in files {
        let name = linked(file);
        let drawn = file.image.as_ref().and_then(|image| {
            crate::ui::picture::draw(
                &image.data,
                max_cols,
                IMAGE_MAX_ROWS,
                dim(&format!("🖼 {name}")),
                crate::app::graphics::current(),
            )
            .ok()
        });
        blocks.push(if let Some((block, picture)) = drawn {
            pictures.extend(picture);
            Block::laid(block)
        } else {
            Block::Row(dim(&format!(
                "{indent}📎 {name} · {}",
                file.facts.join(" · ")
            )))
        });
    }
    blocks.extend(refusals(result).map(|line| Block::Row(red(&format!("{indent}{line}")))));
    (blocks, pictures)
}

/// The file's name, a link to it while it is there.
fn linked(file: &SentFile) -> String {
    if !file_exists(&file.path) {
        return file.name.clone();
    }
    hyperlink(
        &format!("file://{}", file.path.display()),
        &file.name,
        crate::app::color::enabled(),
    )
}
