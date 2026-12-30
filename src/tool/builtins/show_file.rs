//! `show_file`: the model shows the user files it produced. An image is drawn in the conversation, any
//! other file is one line with a link. Nothing is asked: the bytes go to the user's screen and the session's
//! bundle, never to the model (docs/DIVERGENCES.md X-127).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::ask::object_of;
use super::code::{CODE_MAX_FILE_BYTES, byte_count};
use crate::BoxFuture;
use crate::provider::mime;
use crate::provider::model::{Attachment, JsonObject, ToolDef};
use crate::tool::args::{display_path, read_file_limited, resolve_path};
use crate::tool::context::RunCtx;
use crate::tool::error::ToolError;
use crate::tool::shown::{SHOW_FILE, ShownFile, base_name, one_line, report};
use crate::tool::{Presentation, Tool, ToolOutput, ToolResult};

/// The most files one call shows: as many pictures as the screen holds, so a call never turns its own first
/// pictures into half blocks.
pub(crate) const SHOW_MAX_FILES: usize = 8;

/// The description the model reads (model-facing text: change it only by decision).
const SHOW_DESC: &str = "Show the user one or more files in the conversation: an image is drawn as a picture, any other file is listed with a link the user can open. Use it when the user should look at the file now, not for every file you write or edit. The file is not sent anywhere and its contents are not returned to you: the result only confirms what was shown. Say what the files are in your reply; do not end the turn on this call.";

/// The tool, over the project root relative paths start from.
pub(super) struct ShowFileTool {
    pub(super) root: PathBuf,
}

impl Tool for ShowFileTool {
    fn def(&self) -> ToolDef {
        let schema = json!({
            "type": "object",
            "properties": {
                "files": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": SHOW_MAX_FILES,
                    "items": {"type": "string"},
                    "description": "Paths of the files, relative to the project root or absolute. Always an array, even for one file.",
                },
                "caption": {
                    "type": "string",
                    "description": "One line shown above the files",
                },
            },
            "required": ["files"],
        });
        ToolDef {
            name: SHOW_FILE.to_owned(),
            description: SHOW_DESC.to_owned(),
            input_schema: object_of(schema),
            deferred: false,
        }
    }

    fn call<'a>(&'a self, cx: &'a RunCtx, args: &'a JsonObject) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let paths = match parse_files(args) {
                Ok(paths) => paths,
                Err(refusal) => return Ok(refusal),
            };
            let root = self.root.clone();
            let look = tokio::task::spawn_blocking(move || {
                let mut files = Vec::new();
                let mut refused = Vec::new();
                for arg in paths {
                    match look_at(&root, &arg) {
                        Ok(file) => files.push(file),
                        Err(why) => refused.push((arg, why)),
                    }
                }
                (files, refused)
            });
            let (files, refused) = tokio::select! {
                biased;
                () = cx.cancel.cancelled() => return Err(ToolError::Cancelled),
                looked = look => looked.map_err(|_| ToolError::Cancelled)?,
            };
            let text = report(&files, &refused);
            if files.is_empty() {
                return Ok(ToolOutput::err(text));
            }
            if let Some(slot) = &cx.shown {
                slot.post(files);
            }
            Ok(ToolOutput::ok(text))
        })
    }

    fn presentation(&self) -> Presentation {
        Presentation::Expanded
    }

    /// None of its own: the block under the bare name lists the files.
    fn header_summary(&self, _args: &JsonObject) -> Option<String> {
        Some(String::new())
    }
}

/// The `files` argument; the error text is the tool result.
fn parse_files(args: &JsonObject) -> Result<Vec<String>, ToolOutput> {
    let files = match args.get("files").and_then(Value::as_array) {
        Some(v) if !v.is_empty() => v,
        _ => {
            return Err(ToolOutput::err(
                "show_file: files must be a non-empty array of paths",
            ));
        }
    };
    if files.len() > SHOW_MAX_FILES {
        return Err(ToolOutput::err(format!(
            "show_file: at most {SHOW_MAX_FILES} files per call"
        )));
    }
    files
        .iter()
        .enumerate()
        .map(|(i, v)| match v.as_str().map(str::trim) {
            Some(path) if !path.is_empty() => Ok(path.to_owned()),
            _ => Err(ToolOutput::err(format!(
                "show_file: files[{i}] must be a path"
            ))),
        })
        .collect()
}

/// The file `arg` names, an image with its picture; `Err` is why it cannot be shown. Only an image is read.
fn look_at(root: &Path, arg: &str) -> Result<ShownFile, String> {
    let path = resolve_path(root, arg);
    let meta = std::fs::metadata(&path).map_err(|e| match e.kind() {
        ErrorKind::NotFound => "file does not exist".to_owned(),
        _ => e.to_string(),
    })?;
    if meta.is_dir() {
        return Err("is a directory".to_owned());
    }
    if !meta.is_file() {
        return Err("is not a regular file".to_owned());
    }
    let name = one_line(&display_path(root, &path));
    let mime = mime_type(&path);
    let mut facts = vec![mime.to_owned(), byte_count(meta.len())];
    let mut image = None;
    if matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    ) {
        match picture(&path, meta.len())? {
            Ok((png, w, h)) => {
                facts.push(format!("{w}×{h}"));
                image = Some(Attachment {
                    filename: base_name(&name),
                    mime_type: "image/png".to_owned(),
                    data: png,
                });
            }
            Err(why) => facts.push(ShownFile::not_drawn(&why)),
        }
    }
    Ok(ShownFile {
        path,
        name,
        facts,
        image,
    })
}

/// The PNG of the image at `path` and its size in pixels. The outer error is a file that cannot be read, the
/// inner one why a readable file cannot be drawn.
#[allow(clippy::type_complexity)]
fn picture(path: &Path, size: u64) -> Result<Result<(Vec<u8>, u32, u32), String>, String> {
    let too_large = || format!("larger than {}", byte_count(CODE_MAX_FILE_BYTES));
    if size > CODE_MAX_FILE_BYTES {
        return Ok(Err(too_large()));
    }
    let (data, size) = read_file_limited(path, CODE_MAX_FILE_BYTES).map_err(|e| e.text)?;
    if size > CODE_MAX_FILE_BYTES {
        return Ok(Err(too_large()));
    }
    Ok(crate::imgterm::decode(&data)
        .and_then(|frame| {
            let (w, h) = frame.dimensions();
            Ok((crate::imgterm::png(&data, &frame)?, w, h))
        })
        .map_err(|e| {
            let why = e.to_string();
            why.strip_prefix("decode image: ")
                .unwrap_or(&why)
                .to_owned()
        }))
}

/// The type a card names: a provider takes most text as `text/plain`, the user is told what the file is.
fn mime_type(path: &Path) -> &'static str {
    match mime::go_ext(path).as_str() {
        ".html" | ".htm" => "text/html",
        ".css" => "text/css",
        ".csv" => "text/csv",
        ".md" => "text/markdown",
        ".json" => "application/json",
        ".svg" => "image/svg+xml",
        ".zip" => "application/zip",
        _ => mime::of(path).unwrap_or("application/octet-stream"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::ShowFileTool;
    use crate::provider::model::JsonObject;
    use crate::tool::context::{RunCtx, ShownSlot};
    use crate::tool::shown::ShownFile;
    use crate::tool::{Presentation, Tool as _, ToolError, ToolOutput};

    const PNG: &[u8] = include_bytes!("../../../tests/fixtures/images/noise-144x36.png");

    fn args(v: serde_json::Value) -> JsonObject {
        serde_json::from_value(v).expect("an object")
    }

    async fn show(root: &Path, files: serde_json::Value) -> (ToolOutput, Vec<ShownFile>) {
        let tool = ShowFileTool {
            root: root.to_path_buf(),
        };
        let slot = ShownSlot::default();
        let cx = RunCtx {
            shown: Some(slot.clone()),
            ..RunCtx::default()
        };
        let out = tool
            .call(&cx, &args(json!({ "files": files })))
            .await
            .expect("no hard error");
        (out, slot.take())
    }

    #[test]
    fn the_tool_is_expanded_and_never_asks() {
        let tool = ShowFileTool { root: "/".into() };
        let def = tool.def();
        assert_eq!(def.name, "show_file");
        let schema = def.input_schema.expect("schema");
        assert_eq!(schema["required"], json!(["files"]));
        assert_eq!(schema["properties"]["files"]["maxItems"], json!(8));
        assert_eq!(tool.presentation(), Presentation::Expanded);
        assert!(!tool.requires_approval(None) && !tool.supports_parallel(None));
    }

    #[tokio::test]
    async fn a_malformed_call_is_refused_whole() {
        for (files, want) in [
            (json!(null), "files must be a non-empty array of paths"),
            (json!([]), "files must be a non-empty array of paths"),
            (json!("a.png"), "files must be a non-empty array of paths"),
            (json!(vec!["a"; 9]), "at most 8 files per call"),
            (json!(["a", " "]), "files[1] must be a path"),
            (json!([3]), "files[0] must be a path"),
        ] {
            let (out, shown) = show(Path::new("/"), files).await;
            assert!(out.is_error && shown.is_empty());
            assert_eq!(out.text, format!("show_file: {want}"));
        }
    }

    /// An image comes with its picture, any other file with its line; a file outside the project is shown
    /// under its absolute path, and what cannot be shown does not hold back the rest.
    #[tokio::test]
    async fn images_cards_and_refusals_in_one_call() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("p");
        std::fs::create_dir_all(root.join("charts")).expect("dirs");
        std::fs::write(root.join("charts/q3.png"), PNG).expect("png");
        std::fs::write(root.join("bad.png"), b"no image").expect("bad");
        std::fs::write(root.join("a.zip"), [0_u8, 159, 146, 150]).expect("zip");
        let outside = tmp.path().join("report.html");
        std::fs::write(&outside, vec![b'x'; 2048]).expect("html");

        let (out, shown) = show(
            &root,
            json!([
                "charts/../charts/q3.png",
                "bad.png",
                "a.zip",
                outside,
                "nope",
                "charts"
            ]),
        )
        .await;
        assert!(!out.is_error);
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(lines[0], "Shown to the user:");
        assert_eq!(
            lines[1],
            format!(
                "- charts/q3.png (image/png, {}, 144×36)",
                super::byte_count(PNG.len() as u64)
            )
        );
        assert!(
            lines[2].starts_with("- bad.png (image/png, 8 B, not drawn: "),
            "{}",
            lines[2]
        );
        assert_eq!(lines[3], "- a.zip (application/zip, 4 B)");
        assert_eq!(
            lines[4],
            format!("- {} (text/html, 2.0 KB)", outside.display())
        );
        assert_eq!(lines[5], "Not shown: nope: file does not exist");
        assert_eq!(lines[6], "Not shown: charts: is a directory");
        assert_eq!(lines.len(), 7);

        assert_eq!(shown.len(), 4);
        let image = shown[0].image.as_ref().expect("the picture");
        assert_eq!(
            (image.filename.as_str(), image.data.as_slice()),
            ("q3.png", PNG)
        );
        assert!(shown[1..].iter().all(|f| f.image.is_none()));
    }

    #[tokio::test]
    async fn nothing_shown_is_an_error() {
        let (out, shown) = show(Path::new("/"), json!(["/no/such/file"])).await;
        assert!(out.is_error && shown.is_empty());
        assert_eq!(out.text, "Not shown: /no/such/file: file does not exist");
    }

    /// An image over 20 MB is a line, not a picture, and is not read.
    #[tokio::test]
    async fn an_oversized_image_is_listed_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let big = std::fs::File::create(tmp.path().join("big.png")).expect("create");
        big.set_len(super::CODE_MAX_FILE_BYTES + 1)
            .expect("a sparse file");
        let (out, shown) = show(tmp.path(), json!(["big.png"])).await;
        assert_eq!(
            out.text,
            "Shown to the user:\n- big.png (image/png, 20.0 MB, not drawn: larger than 20.0 MB)"
        );
        assert!(!out.is_error && shown[0].image.is_none());
    }

    #[tokio::test]
    async fn a_cancelled_call_shows_nothing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::write(tmp.path().join("a.txt"), "a").expect("write");
        let slot = ShownSlot::default();
        let cx = RunCtx {
            shown: Some(slot.clone()),
            ..RunCtx::default()
        };
        cx.cancel.cancel();
        let tool = ShowFileTool {
            root: tmp.path().to_path_buf(),
        };
        let out = tool.call(&cx, &args(json!({"files": ["a.txt"]}))).await;
        assert!(matches!(out, Err(ToolError::Cancelled)));
        assert!(slot.take().is_empty());
    }
}
