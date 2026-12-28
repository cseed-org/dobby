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
        let is_test = name.contains("tests/") || name.starts_with("crates/dobby-testkit/");
        let may = is_test || allowed.iter().any(|path| name.starts_with(path));
        assert!(may || !text.contains(&call), "{name} makes text of the model's");
    }
}

#[test]
fn only_an_approved_action_changes_the_dashboard() {
    let allowed = ["crates/dobby-app/src/tool.rs", "crates/dobby-core/src/ports/dashboard"];
    let make = ["Approved", "::new("].concat();
    let mut makers = 0;
    for (name, text) in sources() {
        let is_test = name.contains("/tests/")
            || name.ends_with("/tests.rs")
            || name.starts_with("crates/dobby-testkit/");
        if is_test || !text.contains(&make) {
            continue;
        }
        makers += 1;
        assert!(allowed.iter().any(|path| name.starts_with(path)), "{name} makes an approval");
    }
    assert_eq!(makers, 1, "the approval is made somewhere else now");
}

/// The one change without a card makes drafts, which only the officer sees whose meeting it was.
#[test]
fn only_meetings_file_without_an_approval() {
    let make = ["Filing", "::new("].concat();
    for (name, text) in sources() {
        let is_test = name.contains("/tests/")
            || name.ends_with("/tests.rs")
            || name.starts_with("crates/dobby-testkit/");
        let is_allowed = name.starts_with("crates/dobby-app/src/meetings/")
            || name == "crates/dobby-core/src/ports/dashboard/notes.rs";
        assert!(is_test || is_allowed || !text.contains(&make), "{name} files notes");
    }
}

/// Nobody can try the workflow of a release before a release. The one for test images shows that it works.
#[test]
fn a_test_image_is_built_and_signed_as_a_release_is() {
    let steps = |name: &str| {
        let text = std::fs::read_to_string(root().join(".github/workflows").join(name)).unwrap();
        let text = text.replace("\r\n", "\n");
        text.split_once("\n  build:\n").unwrap().1.to_owned()
    };
    assert_eq!(steps("test-image.yml"), steps("release-image.yml"));
}

/// What the coverage job leaves out; the test below compares it with the workflow.
const NOT_MEASURED: &str = r"dobby-testkit|/tests/|/tests\.rs$|/testing\.rs$";

/// Whether a line that declares the module `name` stands directly below `#[cfg(test)]`, and no other
/// line declares it.
fn only_for_tests(text: &str, name: &str) -> bool {
    let lines: Vec<_> = text.lines().map(str::trim).collect();
    let declares =
        |line: &str| line.split("mod ").nth(1).is_some_and(|rest| rest == format!("{name};"));
    let found: Vec<_> = (0..lines.len()).filter(|at| declares(lines[*at])).collect();
    !found.is_empty() && found.iter().all(|at| *at > 0 && lines[at - 1] == "#[cfg(test)]")
}

#[test]
fn files_left_out_of_coverage_are_only_for_tests() {
    let workflow = std::fs::read_to_string(root().join(".github/workflows/ci.yml")).unwrap();
    assert!(workflow.contains(&format!("ignore='{NOT_MEASURED}'")), "the coverage job changed");

    let sources = sources();
    let mut checked = 0;
    for (name, text) in &sources {
        assert!(!text.contains(&["#[", "path"].concat()), "{name}: a module must be where it says");
        let Some((krate, file)) = name.split_once("/src/") else { continue };
        if krate == "crates/dobby-testkit" {
            continue;
        }
        // The first part of the path that takes the file out: everything below it is behind it.
        let parts: Vec<_> = file.split('/').collect();
        let last = parts.len() - 1;
        let Some(at) = parts.iter().enumerate().position(|(at, part)| {
            if at == last { matches!(*part, "tests.rs" | "testing.rs") } else { *part == "tests" }
        }) else {
            continue;
        };
        let folder = [&[krate, "src"], &parts[..at]].concat().join("/");
        let parents = [
            format!("{folder}.rs"),
            format!("{folder}/mod.rs"),
            format!("{folder}/lib.rs"),
            format!("{folder}/main.rs"),
        ];
        let module = parts[at].trim_end_matches(".rs");
        let declared = parents.iter().filter_map(|parent| sources.get(parent));
        let declared: Vec<_> =
            declared.filter(|text| text.contains(&format!("mod {module};"))).collect();
        assert!(!declared.is_empty(), "{name}: nothing declares it");
        let hidden = declared.iter().all(|text| only_for_tests(text, module));
        assert!(hidden, "{name} is left out of coverage, so it needs #[cfg(test)]");
        checked += 1;
    }
    assert!(checked >= 6, "the test files were not found");
}

#[test]
fn a_module_without_the_test_attribute_is_noticed() {
    assert!(only_for_tests("mod a;\n#[cfg(test)]\nmod tests;", "tests"));
    assert!(only_for_tests("#[cfg(test)]\npub(crate) mod tests;", "tests"));
    assert!(!only_for_tests("mod tests;", "tests"));
    assert!(!only_for_tests("#[cfg(test)]\nmod a;\npub mod tests;", "tests"));
    assert!(!only_for_tests("#[cfg(not(test))]\nmod tests;", "tests"));
}

#[test]
fn the_log_of_actions_gets_no_words_of_people() {
    // The log keeps the values of these settings, and admins see them: IDs, roles and times. Never add
    // one that holds what people wrote, such as the welcome for new officers.
    let expected = [
        "access_policy",
        "approvals_channel",
        "digest_channel",
        "digest_schedule",
        "instagram.dm_relay",
        "late_event_channel",
        "notion.parent_page",
        "time_zone",
    ];
    let (audit, settings) =
        ("crates/dobby-store/src/audit.rs", "crates/dobby-store/src/settings.rs");
    let mut logged = Vec::new();
    for (name, text) in sources() {
        if name.contains("tests/") || name.ends_with("/tests.rs") {
            continue;
        }
        // Only there do its texts have to be the program's own. The migrations have a test with one.
        let may = name == audit || name == "crates/dobby-store/src/migrations.rs";
        assert!(may || !text.contains("INTO audit_log"), "{name} writes the log itself");
        if name == settings {
            // It has tests with settings of their own.
            continue;
        }
        for (at, _) in text.match_indices(".logged()") {
            let key = text[..at].trim_end().strip_suffix("\")").and_then(|text| {
                let (before, key) = text.rsplit_once('"')?;
                before.ends_with("Setting::new(").then(|| key.to_owned())
            });
            logged
                .push(key.unwrap_or_else(|| panic!("{name}: write Setting::new(\"…\").logged()")));
        }
    }
    logged.sort();
    assert_eq!(logged, expected);
}

#[test]
fn only_the_agent_asks_the_model() {
    // A schema goes there without redaction. Other lanes use `agent::extract`, whose schema is a
    // plain function, or tools, which a feature declares before it can read any data.
    let allowed = ["crates/dobby-app/src/agent/", "crates/dobby-core/src/ports/model.rs"];
    for (name, text) in sources() {
        let is_test = name.contains("tests/") || name.starts_with("crates/dobby-testkit/");
        let may = is_test || allowed.iter().any(|path| name.starts_with(path));
        for part in ["OutputFormat::", "ModelMessage::", ".complete("] {
            assert!(may || !text.contains(part), "{name} asks the model itself: {part}");
        }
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
fn an_installation_gets_one_version_and_leaves_no_core_dump() {
    let text = |path: &str| std::fs::read_to_string(root().join(path)).unwrap();
    let dobby = manifest(&root().join("crates/dobby/Cargo.toml"));
    let version = dobby["package"]["version"].as_str().unwrap().to_owned();
    // release-please finds the version by these marks.
    let image =
        format!("{{DOBBY_IMAGE:-ghcr.io/cseed-org/dobby:{version}}} # x-release-please-version");
    let (compose, guide) = (text("compose.yaml"), text("docs/install.md"));
    assert!(compose.contains(&image));
    assert!(compose.contains("ulimits:\n      core: 0\n"));
    let marked = guide.split("<!-- x-release-please-start-version -->").skip(1);
    let marked: Vec<_> =
        marked.map(|rest| rest.split_once("<!-- x-release-please-end -->").unwrap().0).collect();
    assert!(marked.iter().any(|part| part.contains(&format!("git clone --branch v{version} "))));
    assert_eq!(guide.matches("git clone").count(), 1);
    assert!(!guide.contains("git pull"));
    // The script comes from a release too, and gets that release.
    assert!(
        text("install.sh").contains(&format!("\nVERSION={version} # x-release-please-version\n"))
    );
    for (path, pages) in [("docs/install.md", &guide), ("README.md", &text("README.md"))] {
        let script =
            format!("https://raw.githubusercontent.com/cseed-org/dobby/v{version}/install.sh");
        assert!(pages.contains(&script), "{path}");
        assert_eq!(pages.matches("/install.sh").count(), pages.matches(&script).count(), "{path}");
    }
    let updated = text("release-please-config.json");
    for path in ["compose.yaml", "docs/install.md", "install.sh", "README.md"] {
        assert!(updated.contains(&format!("{{ \"type\": \"generic\", \"path\": \"{path}\" }}")));
    }
}

#[test]
fn the_speech_libraries_are_the_same_everywhere_and_checked() {
    let text = |path: &str| std::fs::read_to_string(root().join(path)).unwrap();
    let (dockerfile, script) = (text("Dockerfile"), text("scripts/speech.sh"));
    let manifest = manifest(&root().join("Cargo.toml"));
    let version = manifest["workspace"]["dependencies"]["sherpa-onnx"]["version"].as_str().unwrap();
    let version = version.strip_prefix('=').unwrap();
    assert!(script.contains(&format!("\nversion={version}\n")));
    for arch in ["x64", "aarch64"] {
        let file = format!("sherpa-onnx-v{version}-linux-{arch}-static-lib.tar.bz2 /");
        let (before, _) = dockerfile.split_once(&file).unwrap();
        let sum = before.rsplit_once("--checksum=sha256:").unwrap().1[..64].to_owned();
        assert!(script.contains(&format!("arch={arch} sum={sum} ")), "{arch}");
    }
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
    let features: Vec<_> = dockerfile.split("--features ").skip(1).collect();
    assert!(features.iter().all(|rest| rest.starts_with("dobby-transcribe/speech ")));
    assert!(!dockerfile.contains("--all-features"));
}
