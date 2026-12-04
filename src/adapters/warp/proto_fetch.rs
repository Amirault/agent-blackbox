//! Warp's `.proto` files, fetched for the user's own run and cached.
//!
//! The protos are AGPL-3.0 and never shipped in this MIT binary. On the first
//! Warp export they are downloaded from `warpdotdev/warp-proto-apis` at a pinned
//! revision (plus protobufjs' `descriptor.proto`), each one refused unless its
//! SHA-256 matches the pin below, and kept in the user cache directory; later
//! runs read the cache. `AGENT_BLACKBOX_WARP_PROTOS=<dir>` reads a local copy
//! instead (`<dir>/<name>.proto`, `<dir>/google/protobuf/descriptor.proto`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::proto_parse::{OwnedTable, build_table};
use super::proto_schema::ROOT_TYPE;

/// The pinned upstream revision of the Warp protos.
pub const SCHEMA_REV: &str = "ac1af7303d2931b0fb485be650a1fbc8b80d5667";
const UPSTREAM: &str = "https://raw.githubusercontent.com/warpdotdev/warp-proto-apis";
const UPSTREAM_DIR: &str = "apis/multi_agent/v1";
const DESCRIPTOR_URL: &str =
    "https://raw.githubusercontent.com/protobufjs/protobuf.js/protobufjs-v8.8.0/google/protobuf/descriptor.proto";
const DESCRIPTOR: &str = "google/protobuf/descriptor.proto";
const ROOT_FILE: &str = "task.proto";
/// Environment variable naming a local copy of the protos.
pub const LOCAL_PROTOS_ENV: &str = "AGENT_BLACKBOX_WARP_PROTOS";

/// Every file the table needs, with the SHA-256 of its pinned content.
pub const PINNED: [(&str, &str); 16] = [
    (
        "attachment.proto",
        "f9e8967e4fb52879b9f8ffe8368fa7d62b81570a93c82e37dcf76e62b5a47d1c",
    ),
    (
        "citations.proto",
        "3653b5c1004c62efc7d4818e905d483d777bfe601c1349578390182064b18e7f",
    ),
    (
        "conversation_data.proto",
        "099f5ac880f4b0c0dce8cc616f2f2c298c2c0e0c9eff83d99af1a33a75399411",
    ),
    (
        "document_content.proto",
        "2074b17e70cfe15eb575d7514561b824738911e0af6ca0c2e2d459bd20e4b1ce",
    ),
    (
        "file_content.proto",
        "74d427102db442054ea275a3754d359010c989bbb17eeed6c923c3b22e52b4fe",
    ),
    (
        "input_context.proto",
        "c912d4c566666bb493e8f77ca422a002fcb64af30af1b7c30b5e2daede6a156a",
    ),
    (
        "lsp.proto",
        "aaa8ef3ee8ad7281bab394a7df132a8da0dbfa80510a8d7839e2c9fdc281f251",
    ),
    (
        "options.proto",
        "44e405818b369de268192fb288d66ef5d895f7e228a2e4f1988ab6207e061ef7",
    ),
    (
        "orchestration.proto",
        "11d02d2699b5e08fb67727cd4210cdeb16f6c1d9cd76239259cf58b33e7314b4",
    ),
    (
        "request.proto",
        "9181955ca282c1b417dcaeb155762b2c7238deda772b56cd92fad85d191abf2f",
    ),
    (
        "response.proto",
        "e118d676ad76d1b839e14c0ae5c16b83f8885de603773ba85851a3f2e61c1f6d",
    ),
    (
        "skill.proto",
        "7a506b78147e9ec327af1d2d98802c4d185d7ed3a68ca76badeb6fa1a1cd7066",
    ),
    (
        "suggestions.proto",
        "02d2adfde9558bcafbbf92bf5b953d6db7a9ec94965344955f35d288dc7b4bb3",
    ),
    (
        "task.proto",
        "c4a2768e7a22918676079766446b4cc70d4c0d8e5942c125cefc7e685fd345b5",
    ),
    (
        "todo.proto",
        "2f83736974565df493267eb04d8d33a012d938ddc902544283d39df0033f284f",
    ),
    (
        DESCRIPTOR,
        "6310d4d5af4bb1912b1164fd8273fa6b2d2ff0c75da712fb1bb318c2f07519da",
    ),
];

/// Downloads one URL as text (injected, so tests never touch the network).
pub trait ProtoFetcher {
    fn get(&self, url: &str) -> Result<String, String>;
}

/// The real fetcher: HTTPS GET with ureq.
pub struct HttpFetcher;

impl ProtoFetcher for HttpFetcher {
    fn get(&self, url: &str) -> Result<String, String> {
        let mut response = ureq::get(url).call().map_err(|e| format!("{e}"))?;
        response
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| format!("{e}"))
    }
}

/// Where the protos come from.
pub enum ProtoOrigin<'a> {
    /// A local copy the user pointed at (not checksum-checked: any revision).
    Local(&'a Path),
    /// The pinned revision: read from `cache_dir`, else fetched, checked, cached.
    Pinned {
        cache_dir: &'a Path,
        fetcher: &'a dyn ProtoFetcher,
        pins: &'a [(&'a str, &'a str)],
    },
}

/// The Warp field table, or why it is unavailable.
pub fn load_table(origin: &ProtoOrigin<'_>) -> Result<OwnedTable, String> {
    let sources = match origin {
        ProtoOrigin::Local(dir) => local_sources(dir)?,
        ProtoOrigin::Pinned {
            cache_dir,
            fetcher,
            pins,
        } => pinned_sources(cache_dir, *fetcher, pins)?,
    };
    build_table(&sources, ROOT_FILE, ROOT_TYPE)
}

/// The user cache directory of the pinned protos: `~/Library/Caches` on macOS,
/// `$XDG_CACHE_HOME` or `~/.cache` elsewhere, then `agent-blackbox/warp-proto/<rev>`.
pub fn default_cache_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library").join("Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
    }?;
    Some(base.join("agent-blackbox").join("warp-proto").join(SCHEMA_REV))
}

/// The files of a local copy that exist; the table needs `task.proto` and
/// whatever it imports.
fn local_sources(dir: &Path) -> Result<HashMap<String, String>, String> {
    let sources: HashMap<String, String> = PINNED
        .iter()
        .filter_map(|(name, _)| {
            fs::read_to_string(dir.join(name))
                .ok()
                .map(|text| ((*name).to_string(), text))
        })
        .collect();
    if !sources.contains_key(ROOT_FILE) {
        return Err(format!("{}: no {ROOT_FILE}", dir.display()));
    }
    Ok(sources)
}

fn pinned_sources(
    cache_dir: &Path,
    fetcher: &dyn ProtoFetcher,
    pins: &[(&str, &str)],
) -> Result<HashMap<String, String>, String> {
    let mut sources = HashMap::new();
    for (name, pin) in pins {
        let cached = cache_dir.join(name);
        let text = match fs::read_to_string(&cached) {
            Ok(text) if sha256(&text) == *pin => text,
            _ => {
                let text = fetcher.get(&url_of(name))?;
                let actual = sha256(&text);
                if actual != *pin {
                    return Err(format!("{name}: checksum mismatch (expected {pin}, got {actual})"));
                }
                store(&cached, &text);
                text
            }
        };
        sources.insert((*name).to_string(), text);
    }
    Ok(sources)
}

fn url_of(name: &str) -> String {
    if name == DESCRIPTOR {
        return DESCRIPTOR_URL.to_string();
    }
    format!("{UPSTREAM}/{SCHEMA_REV}/{UPSTREAM_DIR}/{name}")
}

/// Best effort: an unwritable cache only means the next run fetches again.
fn store(path: &Path, text: &str) {
    if let Some(parent) = path.parent()
        && fs::create_dir_all(parent).is_ok()
    {
        let _ = fs::write(path, text);
    }
}

fn sha256(text: &str) -> String {
    use std::fmt::Write as _;
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}
