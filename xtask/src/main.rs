//! Repository chores.
//!
//! `cargo xtask lint-names` walks the shipped surface and fails when a name
//! that identifies the underlying protocol, its vendor or its origin appears.
//! Wire constants that must match bytes live in a `wire` module and are exempt.
//!
//! `cargo xtask fixture <name>` writes one synthetic picture fixture under
//! `fixtures/captures/`; see that directory's `README.md`.

mod dump;
mod fixture;

use std::fs;
use std::path::{Path, PathBuf};

/// The bridge example's file name.
///
/// The guard bans the name of the vendor, not a path the repository has to print:
/// `ndi_bridge` is the file the migration example lives in, and both the README and
/// the example's own usage line name it. A match that begins this file name is
/// therefore not a hit; the bare name anywhere else still is.
const BRIDGE_EXAMPLE: &str = "ndi_bridge";

/// Words that must not appear in the shipped surface.
const FORBIDDEN: &[&str] = &[
    "ndi",
    "dante",
    "idn",
    "omt",
    "vmx",
    "speedhq",
    "fpa1",
    "adc-industries",
    "vizrt",
    "audinate",
    "newtek",
    "openmediatransport",
    "libvmx",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let command = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "lint-names".to_owned());

    match command.as_str() {
        "lint-names" => lint_names(),
        "dump-frames" => {
            dump::main();

            Ok(())
        }
        "fixture" => run_fixture(),
        other => {
            eprintln!(
                "unknown command `{other}`; the available commands are `fixture <name>` and \
                 `lint-names`"
            );
            std::process::exit(2);
        }
    }
}

/// Writes one fixture, printing the measurement and any error.
fn run_fixture() -> Result<(), Box<dyn std::error::Error>> {
    let name = std::env::args().nth(2).ok_or(
        "`fixture` needs a name: run `cargo run -p xtask -- fixture gradient` or \
         `cargo run -p xtask -- fixture flat-colour`",
    )?;

    match fixture::write(&name) {
        Ok(()) => Ok(()),
        Err(error) => {
            eprintln!("fixture: {error}");

            std::process::exit(1);
        }
    }
}

fn lint_names() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace_root();
    let mut files = Vec::new();

    collect(&root.join("crates"), &mut files)?;
    collect(&root.join("examples"), &mut files)?;
    files.push(root.join("README.md"));

    let mut hits = 0usize;

    for path in files {
        if !is_scanned(&path) {
            continue;
        }

        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };

        for (index, line) in text.lines().enumerate() {
            let lower = line.to_ascii_lowercase();

            for term in FORBIDDEN {
                if contains_term(&lower, term) {
                    let shown = path.strip_prefix(&root).unwrap_or(&path);
                    println!("{}:{}: `{term}`", shown.display(), index + 1);
                    hits += 1;
                }
            }
        }
    }

    if hits > 0 {
        eprintln!("\n{hits} name(s) that must not appear in the shipped surface");
        eprintln!("wire constants belong in a `wire` module; see docs/protocol");

        std::process::exit(1);
    }

    println!("name check clean");

    Ok(())
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn collect(directory: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if !directory.exists() {
        return Ok(());
    }

    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_dir() {
            collect(&path, out)?;
        } else {
            out.push(path);
        }
    }

    Ok(())
}

fn is_scanned(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }

    let extension = path.extension().and_then(|found| found.to_str());

    if !matches!(extension, Some("rs" | "toml" | "md")) {
        return false;
    }

    // Protocol-fixed strings live here on purpose.
    let text = path.to_string_lossy().replace('\\', "/");

    !text.contains("/src/wire/") && !text.contains("/wire/")
}

/// Whether `needle` appears in `haystack` as a whole word.
fn contains_term(haystack: &str, needle: &str) -> bool {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();

    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }

    let last = haystack.len() - needle.len();

    (0..=last).any(|start| {
        let matches = &haystack[start..start + needle.len()] == needle;
        let before_free = start == 0 || !haystack[start - 1].is_ascii_alphanumeric();
        let after_free = start + needle.len() == haystack.len()
            || !haystack[start + needle.len()].is_ascii_alphanumeric();

        matches && before_free && after_free && !is_bridge_example(haystack, start, needle)
    })
}

/// Whether a match begins [`BRIDGE_EXAMPLE`] rather than naming the vendor itself.
fn is_bridge_example(haystack: &[u8], start: usize, needle: &[u8]) -> bool {
    BRIDGE_EXAMPLE.as_bytes().starts_with(needle)
        && haystack[start..].starts_with(BRIDGE_EXAMPLE.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::contains_term;

    #[test]
    fn whole_words_only() {
        assert!(contains_term("uses ndi senders", "ndi"));
        assert!(contains_term("_ndi._tcp", "ndi"));
        assert!(!contains_term("broadcast", "adc"));
        assert!(!contains_term("candidate", "ndi"));
        assert!(!contains_term("prompt", "omt"));
    }

    #[test]
    fn the_bridge_examples_own_file_name_is_not_the_vendor_name() {
        // The repository has to print this path in the README and in the example's
        // usage line, so the file name is exempt ...
        assert!(!contains_term(
            "crates/avconduit/examples/ndi_bridge.rs",
            "ndi"
        ));
        assert!(!contains_term(
            "cargo run -p avconduit --example ndi_bridge",
            "ndi"
        ));

        // ... while the bare name, and other names built on it, still are not.
        assert!(contains_term("ndi", "ndi"));
        assert!(contains_term("ndi_send", "ndi"));
        assert!(contains_term("ndi_bridge ndi_send", "ndi"));
    }
}
