//! The MIME type of a file by its extension: the types an attachment is sent to a provider under.

use std::path::Path;

/// Extension → MIME type (chat/file.go `mimeTypes`). An extension that is not here is
/// REFUSED rather than guessed: a provider that rejects an unknown part fails the whole
/// turn, and a wrong guess is worse than a clear "unsupported file type".
const MIME_TYPES: &[(&str, &str)] = &[
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".png", "image/png"),
    (".gif", "image/gif"),
    (".webp", "image/webp"),
    (".pdf", "application/pdf"),
    (".txt", "text/plain"),
    (".md", "text/plain"),
    (".go", "text/plain"),
    (".py", "text/plain"),
    (".js", "text/plain"),
    (".ts", "text/plain"),
    (".jsx", "text/plain"),
    (".tsx", "text/plain"),
    (".java", "text/plain"),
    (".c", "text/plain"),
    (".cpp", "text/plain"),
    (".h", "text/plain"),
    (".rs", "text/plain"),
    (".rb", "text/plain"),
    (".sh", "text/plain"),
    (".yaml", "text/plain"),
    (".yml", "text/plain"),
    (".json", "text/plain"),
    (".xml", "text/plain"),
    (".html", "text/plain"),
    (".css", "text/plain"),
    (".sql", "text/plain"),
    (".csv", "text/plain"),
    (".log", "text/plain"),
    (".toml", "text/plain"),
    (".ini", "text/plain"),
    (".cfg", "text/plain"),
    (".conf", "text/plain"),
];

/// Go `filepath.Ext`: everything from the LAST `'.'` of the final path element, or `""`.
///
/// Not `Path::extension`, which treats a leading dot as the stem — Go calls `".env"` an
/// extension, and the refusal message names it. The table lookup is what decides; this
/// only has to agree with Go about what the string IS.
pub(crate) fn go_ext(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.rfind('.')
        .map_or_else(String::new, |i| name[i..].to_lowercase())
}

/// The type of `path`'s extension; `None` for one not in the table.
pub(crate) fn of(path: &Path) -> Option<&'static str> {
    let ext = go_ext(path);
    MIME_TYPES.iter().find(|(k, _)| *k == ext).map(|(_, v)| *v)
}
