//! Credentials files: dotenv-style `KEY=value` lines, read by the remote sources.

use std::collections::HashMap;
use std::fs;

use crate::js::string::js_trim;

/// Dotenv-style `KEY=value` lines (optional `export `, quotes, `#` comments);
/// a missing file is empty.
pub fn read_env_file(file: &str) -> HashMap<String, String> {
    let mut entries = HashMap::new();
    let Ok(bytes) = fs::read(file) else { return entries };
    for raw_line in String::from_utf8_lossy(&bytes).split('\n') {
        let mut line = js_trim(raw_line);
        if let Some(rest) = line.strip_prefix("export")
            && rest.starts_with(|c: char| c.is_whitespace())
        {
            line = rest.trim_start();
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        if line.starts_with('#') || raw_key.is_empty() {
            continue;
        }
        let key = js_trim(raw_key).to_string();
        let mut value = js_trim(raw_value);
        for quote in ['\'', '"'] {
            if let Some(inner) = value.strip_prefix(quote).and_then(|rest| rest.strip_suffix(quote))
                && !inner.contains('\n')
            {
                value = inner;
                break;
            }
        }
        entries.insert(key, value.to_string());
    }
    entries
}
