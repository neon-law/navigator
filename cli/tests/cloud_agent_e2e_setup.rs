//! Cloud Agent install and operating notes must leave a booting agent able
//! to run the documented browser E2E loop: pinned Chrome for Testing,
//! `navigator`/`hudson` on `PATH`, and the worktree KIND harness.

use std::fs;
use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .expect("workspace root exists")
}

fn read(relative: &str) -> String {
    let path = workspace_root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn chrome_pin() -> String {
    let source = read("deploy/src/devx/chrome.rs");
    let needle = "pub const CHROME_FOR_TESTING_VERSION: &str = \"";
    let start = source
        .find(needle)
        .expect("chrome.rs must pin CHROME_FOR_TESTING_VERSION")
        + needle.len();
    let rest = &source[start..];
    let end = rest
        .find('"')
        .expect("CHROME_FOR_TESTING_VERSION must be a string literal");
    rest[..end].to_string()
}

fn cloud_section() -> String {
    let agents = read("AGENTS.md");
    let (_, section) = agents
        .split_once("## Cursor Cloud specific instructions")
        .expect("AGENTS.md must carry Cursor Cloud specific instructions");
    section.to_string()
}

#[test]
fn cloud_install_caches_the_pinned_chrome_for_testing_pair() {
    let install = read(".cursor/install.sh");
    let pin = chrome_pin();
    assert!(
        !pin.is_empty(),
        "chrome.rs must pin a Chrome for Testing version"
    );
    for required in [
        "chrome-for-testing-public",
        "CHROME_FOR_TESTING_VERSION",
        "deploy/src/devx/chrome.rs",
        ".cache/navigator/chrome-for-testing",
        "chromedriver",
        "unzip",
    ] {
        assert!(
            install.contains(required),
            ".cursor/install.sh must cache the pinned Chrome for Testing pair; missing {required}"
        );
    }
}

#[test]
fn cloud_install_puts_navigator_and_hudson_on_path() {
    let install = read(".cursor/install.sh");
    for required in [
        "/usr/local/bin/navigator",
        "/usr/local/bin/hudson",
        "target/debug/navigator",
        "target/debug/hudson",
    ] {
        assert!(
            install.contains(required),
            ".cursor/install.sh must put the workspace CLIs on PATH; missing {required}"
        );
    }
}

#[test]
fn cursor_cloud_instructions_name_the_browser_e2e_loop() {
    let section = cloud_section();
    for required in [
        "hudson dev worktree-env up",
        "hudson dev browser-e2e",
        "NAVIGATOR_KIND_NO_HOSTPORT",
        "Chrome for Testing",
        "NAV_REQUIRE_HARNESS",
        "open-admin-server",
        "navigator site login",
        "http://localhost:<port>",
        "feedback-check",
    ] {
        assert!(
            section.contains(required),
            "AGENTS.md Cursor Cloud instructions must name the browser E2E loop; missing {required}"
        );
    }
    assert!(
        section.contains("harness skip is not a pass")
            || section.contains("A harness skip is not a pass"),
        "AGENTS.md Cursor Cloud instructions must say a harness skip is not a pass"
    );
}

#[test]
fn browser_e2e_docs_name_the_current_harness() {
    let source = read("server/tests/browser_e2e.rs");
    let docs = source
        .split("use std::env;")
        .next()
        .expect("browser_e2e.rs module docs");
    for required in [
        "hudson dev worktree-env up",
        "hudson dev browser-e2e",
        "NAV_REQUIRE_HARNESS",
        ".devx/env",
    ] {
        assert!(
            docs.contains(required),
            "browser_e2e.rs prerequisites must name the current harness; missing {required}"
        );
    }
    for retired in ["dev deploy", "chromedriver --port=9515"] {
        assert!(
            !docs.contains(retired),
            "browser_e2e.rs prerequisites still name retired harness step {retired}"
        );
    }
}
