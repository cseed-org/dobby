//! The rules in AGENTS.md that a compiler does not check.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const MAX_LINES: usize = 800;

/// Crate, and the crates of ours it may use outside tests.
const LAYERS: [(&str, &[&str]); 6] = [
    ("dobby-core", &[]),
    ("dobby-store", &["dobby-core"]),
    ("dobby-app", &["dobby-core", "dobby-store"]),
    ("dobby", &["dobby-app", "dobby-core", "dobby-store"]),
    ("dobby-transcribe", &["dobby-core"]),
    // No other list may name it: only tests use it.
    ("dobby-testkit", &["dobby-app", "dobby-core", "dobby-store"]),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn manifest(path: &Path) -> toml::Table {
    std::fs::read_to_string(path).unwrap().parse().unwrap()
}

fn dependencies(krate: &str) -> Vec<String> {
    let manifest = manifest(&root().join("crates").join(krate).join("Cargo.toml"));
    manifest["dependencies"].as_table().unwrap().keys().cloned().collect()
}

/// Every Rust file of the workspace, by path from the root.
fn sources() -> BTreeMap<String, String> {
    fn collect(folder: &Path, root: &Path, found: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(&path, root, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
                found.insert(name, std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    collect(&root().join("crates"), &root(), &mut found);
    collect(&root().join("tests"), &root(), &mut found);
    assert!(found.len() > 20, "the sources were not found");
    found
}

#[test]
fn crates_depend_only_downwards() {
    let mut crates: Vec<_> = std::fs::read_dir(root().join("crates"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    crates.sort();
    let mut known = LAYERS.map(|(name, _)| name);
    known.sort_unstable();
    assert_eq!(crates, known);
    for (name, allowed) in LAYERS {
        for dependency in dependencies(name) {
            let is_ours = dependency.starts_with("dobby");
            assert!(!is_ours || allowed.contains(&&*dependency), "{name} uses {dependency}");
        }
    }
}

#[test]
fn core_does_no_io_and_only_the_store_has_a_database() {
    let io = ["tokio", "rusqlite", "reqwest", "axum", "getrandom", "tracing", "twilight-http"];
    for dependency in dependencies("dobby-core") {
        assert!(!io.contains(&&*dependency), "dobby-core uses {dependency}");
    }
    for (name, text) in sources() {
        if name.starts_with("crates/dobby-core/") {
            for path in ["std::fs", "std::net", "std::process", "std::env", "Timestamp::now"] {
                assert!(!text.contains(path), "{name} uses {path}");
            }
        }
    }
    for (name, _) in LAYERS.iter().filter(|(name, _)| *name != "dobby-store") {
        for dependency in dependencies(name) {
            assert!(!dependency.starts_with("rusqlite"), "{name} uses {dependency}");
        }
    }
}

#[test]
fn sql_stays_in_the_store() {
    let statements = [
        "SELECT ",
        "INSERT INTO",
        "INSERT OR",
        "DELETE FROM",
        "CREATE TABLE",
        "ALTER TABLE",
        "DROP TABLE",
        "PRAGMA ",
    ];
    for (name, text) in sources() {
        if name.starts_with("crates/dobby-store/") || name.ends_with("tests/architecture.rs") {
            continue;
        }
        for statement in statements {
            assert!(!text.contains(statement), "{name} has SQL: {statement}");
        }
        let updates = text.contains("UPDATE ") && text.contains(" SET ");
        assert!(!updates, "{name} has SQL: UPDATE");
    }
}

#[test]
fn only_the_models_client_says_what_the_model_wrote() {
    // Anywhere else, unredacted text could reach the model as if it came from there.
    let allowed = ["crates/dobby-app/src/agent/client", "crates/dobby-core/src/redaction"];
    let call = ["FromModel::", "received("].concat();
    for (name, text) in sources() {
        let is_test = name.contains("/tests/") || name.starts_with("crates/dobby-testkit/");
        let may = is_test || allowed.iter().any(|path| name.starts_with(path));
        assert!(may || !text.contains(&call), "{name} makes text of the model's");
    }
}

#[test]
fn files_stay_short() {
    for (name, text) in sources() {
        let lines = text.lines().count();
        assert!(lines <= MAX_LINES, "{name} has {lines} lines; the limit is {MAX_LINES}");
    }
}

#[test]
fn traced_functions_skip_their_arguments() {
    let attribute = ["#[", "instrument"].concat();
    let long = ["#[tracing::", "instrument"].concat();
    for (name, text) in sources() {
        for start in [&attribute, &long] {
            for (at, _) in text.match_indices(start.as_str()) {
                let end = text[at..].find(']').map_or(text.len(), |end| at + end);
                assert!(text[at..end].contains("skip_all"), "{name}: use #[instrument(skip_all)]");
            }
        }
    }
}

#[test]
fn only_the_binary_has_a_version() {
    for (name, _) in LAYERS {
        let manifest = manifest(&root().join("crates").join(name).join("Cargo.toml"));
        let version = manifest["package"]["version"].as_str();
        let version = version.unwrap_or_else(|| panic!("{name} must state its own version"));
        assert_eq!(version == "0.0.0", name != "dobby", "{name} is {version}");
    }
}

#[test]
fn the_image_builds_with_the_pinned_rust() {
    let toolchain = manifest(&root().join("rust-toolchain.toml"));
    let version = toolchain["toolchain"]["channel"].as_str().unwrap().to_owned();
    let dockerfile = std::fs::read_to_string(root().join("Dockerfile")).unwrap();
    assert!(dockerfile.contains(&format!("FROM rust:{version}-slim-trixie@sha256:")));
}

#[test]
fn what_only_tests_may_turn_on_stays_out_of_the_program() {
    // The end of `"testing"` and of `"dobby-store/testing"`.
    let feature = "testing\"";
    let text = |path: PathBuf| std::fs::read_to_string(path).unwrap();
    assert!(!text(root().join("Cargo.toml")).contains(feature));
    for (name, _) in LAYERS {
        let manifest = text(root().join("crates").join(name).join("Cargo.toml"));
        let is_testkit = name == "dobby-testkit";
        assert_eq!(manifest.contains(feature), is_testkit, "{name}");
    }
    // With `-p`, Cargo leaves out what only the tests of these two need. With `--bin` it doesn't.
    let dockerfile = text(root().join("Dockerfile"));
    let builds: Vec<_> = dockerfile.lines().filter(|line| line.contains("cargo build")).collect();
    assert_eq!(builds.len(), 1);
    assert!(builds[0].contains("-p dobby -p dobby-transcribe") && !builds[0].contains("--bin"));
    assert!(!dockerfile.contains("--features") && !dockerfile.contains("--all-features"));
}
