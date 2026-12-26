//! Cucumber runner for `features/cloud_agent_environment.feature`.
//!
//! Reads the Cloud Agent bootstrap, Devin blueprint, AGENTS.md, and the browser harness docs as plain files, so a
//! booting Cursor or Devin agent can run the website end-to-end loop those files describe.

#![allow(clippy::unused_async)]

use std::path::Path;

use cucumber::{gherkin::Step, given, then, World};

#[derive(Debug, Default, World)]
struct EnvironmentWorld {
    text: String,
}

fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn pin(relative: &str, constant: &str) -> String {
    let source = read(relative);
    let prefix = format!("const {constant}: &str = \"");
    let start = source
        .find(&prefix)
        .unwrap_or_else(|| panic!("{relative} must pin {constant}"))
        + prefix.len();
    source[start..]
        .split('"')
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn assert_contains(text: &str, needle: &str) {
    assert!(text.contains(needle), "missing {needle:?}");
}

#[given(regex = r#"^the file "([^"]+)"$"#)]
async fn file(world: &mut EnvironmentWorld, relative: String) {
    world.text = read(&relative);
}

#[given(regex = r#"^the "([^"]+)" section of "([^"]+)"$"#)]
async fn section(world: &mut EnvironmentWorld, heading: String, relative: String) {
    let text = read(&relative);
    let marker = format!("\n## {heading}\n");
    let start = text
        .find(&marker)
        .unwrap_or_else(|| panic!("{relative} must carry {heading}"))
        + marker.len();
    text[start..]
        .split("\n## ")
        .next()
        .unwrap_or_default()
        .clone_into(&mut world.text);
}

#[given(regex = r#"^the module docs of "([^"]+)"$"#)]
async fn module_docs(world: &mut EnvironmentWorld, relative: String) {
    world.text = read(&relative)
        .lines()
        .filter_map(|line| line.strip_prefix("//!"))
        .collect::<Vec<_>>()
        .join("\n");
}

#[then(regex = r#"^it contains "([^"]+)"$"#)]
async fn contains(world: &mut EnvironmentWorld, needle: String) {
    assert_contains(&world.text, &needle);
}

#[then(regex = r#"^it does not contain "([^"]+)"$"#)]
async fn omits(world: &mut EnvironmentWorld, needle: String) {
    assert!(!world.text.contains(&needle), "still contains {needle:?}");
}

#[then("it contains each of:")]
async fn contains_each(world: &mut EnvironmentWorld, step: &Step) {
    let table = step.table.as_ref().expect("needs a table");
    for row in &table.rows {
        assert_contains(&world.text, &row[0]);
    }
}

#[then(regex = r#"^it contains the ([A-Z_]+) pinned in "([^"]+)"$"#)]
async fn contains_pin(world: &mut EnvironmentWorld, constant: String, relative: String) {
    assert_contains(&world.text, &pin(&relative, &constant));
}

#[then(regex = r#"^it repeats no ([A-Z_]+) pinned in "([^"]+)"$"#)]
async fn omits_pin(world: &mut EnvironmentWorld, constant: String, relative: String) {
    let value = pin(&relative, &constant);
    assert!(!world.text.contains(&value), "repeats {constant} {value:?}");
}

#[tokio::main]
async fn main() {
    EnvironmentWorld::cucumber()
        .fail_on_skipped()
        .run_and_exit("tests/features/cloud_agent_environment.feature")
        .await;
}
