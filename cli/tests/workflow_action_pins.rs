//! The `CodeQL` `actions/unpinned-tag` query is filtered out in
//! `.github/codeql/codeql-config.yml` because the release flow pins this
//! repository's own actions to a tag that does not exist until `deploy.yml`
//! creates it. This test is the narrower rule that replaces it: every other
//! third-party action must be pinned to a full commit SHA.

use std::path::{Path, PathBuf};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("cli lives one level below the repository root")
        .to_path_buf()
}

fn workflow_files() -> Vec<PathBuf> {
    let github = repository_root().join(".github");
    let mut files = Vec::new();
    for dir in ["workflows"] {
        for entry in std::fs::read_dir(github.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "yml") {
                files.push(path);
            }
        }
    }
    for entry in std::fs::read_dir(github.join("actions")).unwrap() {
        let action = entry.unwrap().path().join("action.yml");
        if action.exists() {
            files.push(action);
        }
    }
    files
}

/// The `uses:` value of a step line, or `None` for comments and other lines.
fn uses_value(line: &str) -> Option<&str> {
    let line = line.trim_start().trim_start_matches("- ").trim_start();
    let value = line.strip_prefix("uses:")?.trim();
    Some(value.split_whitespace().next().unwrap_or(""))
}

fn is_exempt(action: &str) -> bool {
    action.starts_with("./")
        // GitHub-owned actions and this repository's own actions, which the
        // release cut pins to its release tag.
        || action.starts_with("actions/")
        || action.starts_with("github/")
        || action.starts_with("neon-law/navigator/")
}

#[test]
fn every_third_party_action_is_pinned_to_a_commit_sha() {
    let mut unpinned = Vec::new();
    for file in workflow_files() {
        for (number, line) in std::fs::read_to_string(&file).unwrap().lines().enumerate() {
            let Some(action) = uses_value(line) else {
                continue;
            };
            if is_exempt(action) {
                continue;
            }
            let pinned = action.split_once('@').is_some_and(|(_, reference)| {
                reference.len() == 40 && reference.chars().all(|c| c.is_ascii_hexdigit())
            });
            if !pinned {
                unpinned.push(format!("{}:{}: {action}", file.display(), number + 1));
            }
        }
    }
    assert!(
        unpinned.is_empty(),
        "pin to a commit SHA:\n{}",
        unpinned.join("\n")
    );
}

#[test]
fn codeql_filters_only_the_sanctioned_queries() {
    let config =
        std::fs::read_to_string(repository_root().join(".github/codeql/codeql-config.yml"))
            .expect("the CodeQL config exists");
    let parsed: serde_yaml::Value = serde_yaml::from_str(&config).unwrap();
    let filters = parsed["query-filters"]
        .as_sequence()
        .expect("query-filters");
    let excluded: Vec<&str> = filters
        .iter()
        .filter_map(|filter| filter["exclude"]["id"].as_str())
        .collect();
    assert_eq!(
        excluded,
        vec!["actions/unpinned-tag", "rust/non-https-url"],
        "only the sanctioned exclusions: the release-cut self-reference tag pin and the \
         link-local GKE metadata server (HTTP by design) — see the config header"
    );
    let workflow =
        std::fs::read_to_string(repository_root().join(".github/workflows/codeql.yml")).unwrap();
    assert!(
        workflow.contains("config-file: ./.github/codeql/codeql-config.yml"),
        "codeql.yml must load the config"
    );
}

#[test]
fn the_forgejo_webhook_model_pack_is_a_library_pack() {
    let root = repository_root().join(".github/codeql/extensions/navigator-rust");
    let pack: serde_yaml::Value =
        serde_yaml::from_str(&std::fs::read_to_string(root.join("codeql-pack.yml")).unwrap())
            .unwrap();
    assert_eq!(
        pack["name"].as_str(),
        Some("neon-law/navigator-rust-models")
    );
    assert_eq!(pack["library"].as_bool(), Some(true));
    assert!(pack["dependencies"].is_null() || pack.get("dependencies").is_none());
    assert_eq!(
        pack["extensionTargets"]["codeql/rust-all"].as_str(),
        Some("*")
    );
    let patterns = pack["dataExtensions"]
        .as_sequence()
        .expect("dataExtensions");
    assert!(
        patterns
            .iter()
            .any(|pattern| pattern.as_str() == Some("models/*.model.yml")),
        "the pack must load the Forgejo webhook model"
    );
    let model = std::fs::read_to_string(root.join("models/forgejo-webhook.model.yml")).unwrap();
    assert!(
        model.contains("portal::forgejo_webhook::verify_webhook_request"),
        "the verified webhook bytes are the unsafe-deserialization barrier"
    );
    assert!(model.contains("unsafe-deserialization"));
}
