//! The dependency rule: inner layers never name an outer layer or an I/O crate.

use std::fs;
use std::path::Path;

const OUTER_LAYERS: [&str; 4] = [
    "crate::adapters",
    "crate::cli",
    "crate::format_run_report",
    "crate::usecases",
];
/// I/O crates and the wall clock: inner layers receive them as inputs.
const IO_CRATES: [&str; 3] = ["rusqlite", "ureq", "now_ms"];

fn rust_files(dir: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).expect("readable source dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = fs::read_to_string(&path).expect("readable source file");
            files.push((path.display().to_string(), text));
        }
    }
    files
}

fn violations(layer: &str, forbidden: &[&str]) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(layer);
    rust_files(&dir)
        .into_iter()
        .flat_map(|(file, text)| {
            forbidden
                .iter()
                .filter(|name| text.contains(*name))
                .map(|name| format!("{file} names {name}"))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn domain_depends_on_no_outer_layer_and_no_io_crate() {
    // Given
    let forbidden: Vec<&str> = OUTER_LAYERS.iter().chain(IO_CRATES.iter()).copied().collect();

    // When
    let found = violations("domain", &forbidden);

    // Then
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn use_cases_reach_sources_stores_and_the_clock_only_through_their_inputs() {
    // Given
    let forbidden: Vec<&str> = [
        "crate::adapters",
        "crate::cli",
        "crate::format_run_report",
        "std::fs",
        "now_ms",
    ]
    .iter()
    .chain(IO_CRATES.iter())
    .copied()
    .collect();

    // When
    let found = violations("usecases", &forbidden);

    // Then
    assert!(found.is_empty(), "{found:#?}");
}
