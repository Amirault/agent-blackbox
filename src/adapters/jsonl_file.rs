//! Reading JSONL files as Node did: UTF-8 text, Node-style I/O errors, lines.

use std::fs;

/// Read a file as UTF-8 (invalid sequences replaced), as `readFileSync(p, "utf8")`.
pub fn read_text(file: &str) -> Result<String, String> {
    fs::read(file)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|e| node_io_message(&e, "open", file))
}

/// Node's `ENOENT: no such file or directory, open '<path>'` style message.
pub fn node_io_message(error: &std::io::Error, syscall: &str, file: &str) -> String {
    let (code, text) = match error.raw_os_error() {
        Some(2) => ("ENOENT", "no such file or directory"),
        Some(13) => ("EACCES", "permission denied"),
        Some(21) => ("EISDIR", "illegal operation on a directory"),
        Some(20) => ("ENOTDIR", "not a directory"),
        _ => return error.to_string(),
    };
    if code == "EISDIR" {
        return format!("{code}: {text}, read");
    }
    format!("{code}: {text}, {syscall} '{file}'")
}

/// Split file content into lines, dropping the empty element a trailing
/// newline leaves.
pub fn content_lines(raw: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = raw.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}
