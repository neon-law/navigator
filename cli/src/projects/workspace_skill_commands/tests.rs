use super::*;
use crate::projects::workspace_skills::materialize;

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn link_local(root: &Path, name: &str) {
    let dir = root.join(CLAUDE_SKILLS);
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(format!("../../{SKILLS}/{name}"), dir.join(name)).unwrap();
}

const SKILL: &str = "---\nname: demo\ndescription: >-\n  Run the sample procedure.\n---\n\n# Demo\n\nRun the procedure.\n";

#[test]
fn inventory_flags_all_four_layers() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write(
        root.path(),
        ".agents/skills/.navigator-owned",
        "skill:released\n",
    );
    write(
        root.path(),
        ".agents/skills/released/SKILL.md",
        "# Released\n",
    );
    write(root.path(), ".firm/sample/skills/demo/SKILL.md", SKILL);
    write(root.path(), ".agents/skills/demo/SKILL.md", SKILL);
    write(
        home.path(),
        ".claude/skills/demo/SKILL.md",
        "# Older demo\n",
    );
    let user = File::open(home.path().join(".claude/skills/demo/SKILL.md")).unwrap();
    user.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    let rows = inventory(root.path(), home.path()).unwrap();
    let json = serde_json::to_value(rows).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 4);
    assert_eq!(json[0]["layer"], "firm");
    assert_eq!(json[1]["layer"], "workspace-local");
    assert_eq!(json[1]["description"], "Run the sample procedure.");
    assert_eq!(
        json[1]["flags"],
        serde_json::json!(["identical-duplicate", "shadows-managed"])
    );
    assert_eq!(
        json[2]["flags"],
        serde_json::json!(["older-than-workspace"])
    );
    assert_eq!(json[3]["layer"], "release");
}

/// A person's own copy of a shipped skill is listed beside the copy that
/// sync would install, so the collision shows before the first sync.
#[test]
fn a_personal_copy_of_a_shipped_skill_is_listed_with_the_embedded_one() {
    let (name, _) = project_scaffold::WORKSPACE_SKILLS[0];
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write(
        home.path(),
        &format!(".claude/skills/{name}/SKILL.md"),
        SKILL,
    );
    let rows = inventory(root.path(), home.path()).unwrap();
    let layers: Vec<_> = rows.iter().map(|row| row.layer).collect();
    assert_eq!(layers.len(), 2);
    assert!(layers.contains(&Layer::Release) && layers.contains(&Layer::UserLevel));
    assert!(rows.iter().any(|row| row.flags.contains("embedded")));
    assert!(rows.iter().all(|row| row.name == name));
}

#[test]
fn the_text_listing_names_every_layer_and_a_move_names_its_destination() {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        ".agents/skills/.navigator-owned",
        "skill:released\n",
    );
    write(
        root.path(),
        ".agents/skills/released/SKILL.md",
        "# Released\n",
    );
    write(root.path(), ".firm/sample/skills/demo/SKILL.md", SKILL);
    write(root.path(), ".agents/skills/demo/SKILL.md", SKILL);
    list(root.path(), false, &[]).unwrap();
    assert_eq!(
        [
            Layer::Release,
            Layer::Firm,
            Layer::WorkspaceLocal,
            Layer::UserLevel
        ]
        .map(Layer::label),
        ["release", "firm", "workspace-local", "user-level"]
    );
    assert_eq!(Destination::Release.label(), "release");
    assert_eq!(Destination::Firm("sample".into()).label(), "Firm sample");
}

fn pending(root: &Path, destination: Destination, reviewed: &Snapshot) -> String {
    let name = "demo";
    let item = Pending {
        name: name.into(),
        destination,
        id: Uuid::new_v4(),
        source_digest: Snapshot::read(&root.join(SKILLS).join(name))
            .unwrap()
            .digest(),
        reviewed_digest: reviewed.digest(),
        review_url: Some("https://forge.example/review/1".into()),
    };
    let marker = item.marker();
    Ledger(BTreeMap::from([(name.into(), item)]))
        .save(root)
        .unwrap();
    marker
}

/// A local copy with no Claude link has only its folder to remove, and a
/// preview of a release promotion leaves the local text in place.
#[test]
fn a_move_finishes_without_a_link_and_a_preview_promotes_nothing() {
    let reviewed = "# Reviewed demo\n";
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    write(root, ".agents/skills/demo/SKILL.md", SKILL);
    let firm = Destination::Firm("sample".into());
    pending(root, firm, &Snapshot::single(reviewed));
    write(root, ".firm/sample/skills/demo/SKILL.md", reviewed);
    let firms = BTreeMap::from([("test-checkout".into(), "sample".into())]);
    let preserve = BTreeSet::new();
    // The first pass links the Firm layer, and the next one finishes.
    for _ in 0..2 {
        materialize(root, &[], &firms, &preserve, false).unwrap();
    }
    assert!(!root.join(".agents/skills/demo").exists());
    assert!(Ledger::load(root).unwrap().0.is_empty());

    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    write(root, ".agents/skills/demo/SKILL.md", SKILL);
    pending(root, Destination::Release, &Snapshot::single(reviewed));
    let release = [("demo", reviewed)];
    materialize(root, &release, &BTreeMap::new(), &preserve, true).unwrap();
    let kept = || fs::read_to_string(root.join(".agents/skills/demo/SKILL.md")).unwrap();
    assert_eq!(kept(), SKILL);
    // A folder that cannot be written stops the promotion with the text intact.
    let locked = crate::files::Locked::with_mode(&root.join(".agents/skills/demo"), 0o500);
    let refused = materialize(root, &release, &BTreeMap::new(), &preserve, false);
    drop(locked);
    assert!(refused.is_err());
    assert_eq!(kept(), SKILL);
}

#[test]
fn sync_finishes_a_firm_move_after_linking_the_reviewed_skill() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    write(root, ".agents/skills/demo/SKILL.md", SKILL);
    link_local(root, "demo");
    let reviewed = "# Reviewed demo\n";
    let marker = pending(
        root,
        Destination::Firm("sample".into()),
        &Snapshot::single(reviewed),
    );
    let firms = BTreeMap::from([("test-checkout".into(), "sample".into())]);
    let preserve = BTreeSet::new();
    let sync = |dry_run| materialize(root, &[], &firms, &preserve, dry_run).unwrap();
    sync(false);
    assert_eq!(
        fs::read_to_string(root.join(".claude/skills/demo/SKILL.md")).unwrap(),
        SKILL
    );

    write(
        root,
        ".firm/sample/skills/demo/SKILL.md",
        "# Unrelated demo\n",
    );
    sync(false);
    assert!(root.join(".agents/skills/demo").is_dir());
    assert!(root.join(".claude/skills/demo").is_symlink());

    write(
        root,
        ".firm/sample/skills/demo/SKILL.md",
        &format!("{reviewed}\nUpdated.\n\n{marker}\n"),
    );
    sync(true);
    assert!(root.join(".agents/skills/demo").is_dir());
    let report = sync(false);
    assert!(!root.join(".agents/skills/demo").exists());
    assert!(!root.join(".claude/skills/demo").is_symlink());
    assert!(root.join(".agents/skills/sample/demo/SKILL.md").is_file());
    assert!(report
        .moves
        .iter()
        .any(|line| line.contains("remove workspace-local demo")));
    assert!(Ledger::load(root).unwrap().0.is_empty());
    assert!(sync(false).changes.is_empty());
}

#[test]
fn sync_keeps_local_edits_and_promotes_release_content_in_place() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    write(root, ".agents/skills/demo/SKILL.md", SKILL);
    link_local(root, "demo");
    let reviewed = "# Reviewed release demo\n";
    let marker = pending(root, Destination::Release, &Snapshot::single(reviewed));
    let sync = |contents| {
        materialize(
            root,
            &[("demo", contents)],
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap()
    };
    sync("# Unrelated release demo\n");
    assert_eq!(
        fs::read_to_string(root.join(".claude/skills/demo/SKILL.md")).unwrap(),
        SKILL
    );
    let edited = format!("{SKILL}\nAn edit after submission.\n\n{marker}\n");
    write(root, ".agents/skills/demo/SKILL.md", &edited);
    sync(reviewed);
    assert_eq!(
        fs::read_to_string(root.join(".claude/skills/demo/SKILL.md")).unwrap(),
        edited
    );

    write(root, ".agents/skills/demo/SKILL.md", SKILL);
    let report = sync(reviewed);
    assert_eq!(
        fs::read_to_string(root.join(".claude/skills/demo/SKILL.md")).unwrap(),
        reviewed
    );
    assert!(read_owned(&root.join(SKILLS)).contains("skill:demo"));
    assert!(report
        .moves
        .iter()
        .any(|line| line.contains("complete move of demo")));
    assert!(Ledger::load(root).unwrap().0.is_empty());
}

const KERN: &str = "---\nname: sample-county-ca-efiling\ndescription: File in Kern.\nmetadata:\n  kind: court-filing\n  \
jurisdiction: CA\n  county: Kern\n  vendor: tyler\n  efiling-system: california-efsp\n---\n";
const ALBANY: &str =
    "---\nname: example-county-ny-filing\ndescription: File in Albany.\nmetadata:\n  \
kind: court-filing\n  jurisdiction: NY\n  county: Albany\n  vendor: nys-ucs\n---\n";

#[test]
fn list_filters_court_skills_by_metadata() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write(
        root.path(),
        ".agents/skills/example-courts/SKILL.md",
        "---\nname: example-courts\ndescription: Find the court's file.\n---\n",
    );
    write(
        root.path(),
        ".agents/skills/example-courts/courts/sample-county-ca-efiling.md",
        KERN,
    );
    write(
        root.path(),
        ".agents/skills/example-county-ny-filing/SKILL.md",
        ALBANY,
    );
    write(root.path(), ".agents/skills/demo/SKILL.md", SKILL);
    let rows = inventory(root.path(), home.path()).unwrap();
    let names = |filters: &[(&str, &str)]| {
        let filters: Vec<(String, String)> = filters
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        rows.iter()
            .filter(|row| matches(row, &filters))
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&[("vendor", "Tyler")]), ["sample-county-ca-efiling"]);
    assert_eq!(names(&[("county", "albany")]), ["example-county-ny-filing"]);
    assert_eq!(
        names(&[("kind", "court-filing"), ("jurisdiction", "ca")]),
        ["sample-county-ca-efiling"]
    );
    assert_eq!(names(&[]).len(), 4);
    let json = serde_json::to_value(&rows).unwrap();
    assert!(json[0].get("metadata").is_none());
    assert_eq!(json[1]["metadata"]["county"], "Albany");
    assert!(json[2].get("metadata").is_none());
    assert_eq!(json[3]["metadata"]["vendor"], "tyler");
    assert!(json[3]["source_path"]
        .as_str()
        .unwrap()
        .ends_with("example-courts/courts/sample-county-ca-efiling.md"));
    assert_eq!(
        parse_filter("efiling-system=nyscef").unwrap(),
        ("efiling-system".to_string(), "nyscef".to_string())
    );
    assert!(parse_filter("vendor").is_err());
}

#[tokio::test]
async fn the_list_command_prints_a_filtered_workspace_inventory() {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        ".agents/skills/sample-county-ca-efiling/SKILL.md",
        KERN,
    );
    write(root.path(), ".agents/skills/demo/SKILL.md", SKILL);
    // Neither a hidden folder nor a folder of courts is a skill.
    write(root.path(), ".agents/skills/.draft/SKILL.md", SKILL);
    write(root.path(), ".agents/skills/demo/courts/more/a.md", KERN);
    let rows = inventory(root.path(), &root.path().join("home")).unwrap();
    let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
    assert!(names.contains(&"demo"));
    assert!(!names.contains(&".draft") && !names.contains(&"more"));
    let _root = crate::test_paths::Override::new(&crate::test_paths::WORKSPACE, root.path().into());
    let list = |json, filters: Vec<(String, String)>, vendor: Option<&str>| SkillCommand::List {
        json,
        filters,
        vendor: vendor.map(str::to_owned),
        county: Some("kern".into()),
        jurisdiction: None,
        efiling_system: None,
    };
    assert_eq!(
        run(list(true, Vec::new(), Some("tyler"))).await,
        ExitCode::SUCCESS
    );
    assert_eq!(
        run(list(
            false,
            vec![("kind".into(), "court-filing".into())],
            None
        ))
        .await,
        ExitCode::SUCCESS
    );
    // Neither a home nor a workspace root that holds a file in place of a
    // skill's folder can be inventoried.
    write(root.path(), "home/.claude/skills/demo/SKILL.md/x", "");
    assert!(inventory(root.path(), &root.path().join("home")).is_err());
    // A workspace root that is a file cannot be inventoried.
    let _file = crate::test_paths::Override::new(
        &crate::test_paths::WORKSPACE,
        root.path().join(".agents/skills/demo/SKILL.md"),
    );
    let broken = SkillCommand::List {
        json: false,
        filters: Vec::new(),
        vendor: None,
        county: None,
        jurisdiction: None,
        efiling_system: None,
    };
    assert_eq!(run(broken).await, ExitCode::FAILURE);
}

#[tokio::test]
async fn the_move_command_refuses_a_skill_the_release_layer_owns() {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        ".agents/skills/.navigator-owned",
        "skill:demo\n",
    );
    write(root.path(), ".agents/skills/demo/SKILL.md", SKILL);
    let _root = crate::test_paths::Override::new(&crate::test_paths::WORKSPACE, root.path().into());
    let move_to = |name: &str| SkillCommand::Move {
        name: name.into(),
        to: LayerTarget::Firm,
        firm: None,
        host: None,
        dry_run: true,
    };
    assert_eq!(run(move_to("demo")).await, ExitCode::FAILURE);
    assert_eq!(run(move_to("Not A Slug")).await, ExitCode::FAILURE);
}

#[test]
fn a_skill_snapshot_refuses_links_git_metadata_and_a_missing_skill_file() {
    let root = tempfile::tempdir().unwrap();
    let skill = root.path().join("demo");
    write(&skill, "SKILL.md", SKILL);
    write(&skill, "scripts/run.sh", "#!/bin/sh\n");
    fs::set_permissions(
        skill.join("scripts/run.sh"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let snapshot = Snapshot::read(&skill).unwrap();
    assert!(snapshot.0[Path::new("scripts/run.sh")].executable);
    assert!(!snapshot.0[Path::new("SKILL.md")].executable);
    assert_eq!(snapshot.markdown().unwrap(), SKILL);
    assert_eq!(snapshot.digest(), Snapshot::read(&skill).unwrap().digest());
    assert_ne!(snapshot.digest(), Snapshot::single(SKILL).digest());

    let linked = root.path().join("linked");
    std::os::unix::fs::symlink(&skill, &linked).unwrap();
    let error = Snapshot::read(&linked).err().unwrap();
    assert!(error.to_string().contains("must be a real directory"));

    std::os::unix::fs::symlink(skill.join("SKILL.md"), skill.join("alias.md")).unwrap();
    let error = Snapshot::read(&skill).err().unwrap();
    assert!(error
        .to_string()
        .contains("link or special file at alias.md"));
    fs::remove_file(skill.join("alias.md")).unwrap();

    write(&skill, ".git/HEAD", "ref: refs/heads/main\n");
    let error = Snapshot::read(&skill).err().unwrap();
    assert!(error.to_string().contains("Git metadata"));
    fs::remove_dir_all(skill.join(".git")).unwrap();

    fs::remove_file(skill.join("SKILL.md")).unwrap();
    let error = Snapshot::read(&skill).err().unwrap();
    assert!(error.to_string().contains("no SKILL.md"));
    fs::write(skill.join("SKILL.md"), [0xff, 0xfe]).unwrap();
    let error = Snapshot::read(&skill).err().unwrap();
    assert!(format!("{error:#}").contains("must be UTF-8"));
}

#[test]
fn a_missing_move_ledger_is_empty_and_an_unreadable_one_is_refused() {
    let root = tempfile::tempdir().unwrap();
    assert!(Ledger::load(root.path()).unwrap().0.is_empty());
    let ledger = root.path().join(SKILLS).join(LEDGER);
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    fs::write(&ledger, "not json").unwrap();
    assert!(Ledger::load(root.path()).is_err());
}

#[test]
fn inventory_flags_a_firm_skill_the_release_layer_overrides() {
    let root = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write(
        root.path(),
        ".agents/skills/.navigator-owned",
        "skill:demo\n",
    );
    write(root.path(), ".agents/skills/demo/SKILL.md", "# Released\n");
    write(root.path(), ".firm/sample/skills/demo/SKILL.md", SKILL);
    // A folder inside `courts/` is not a court file and is not listed.
    fs::create_dir_all(root.path().join(".firm/sample/skills/demo/courts/archive")).unwrap();
    let rows = inventory(root.path(), home.path()).unwrap();
    let json = serde_json::to_value(rows).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 2);
    assert_eq!(json[0]["layer"], "release");
    assert_eq!(json[1]["layer"], "firm");
    assert_eq!(json[1]["flags"], serde_json::json!(["release-wins"]));

    // A skill whose SKILL.md cannot be read as a file stops the inventory.
    fs::create_dir_all(root.path().join(".agents/skills/broken/SKILL.md")).unwrap();
    let error = inventory(root.path(), home.path()).err().unwrap();
    assert!(error.to_string().starts_with("read "), "{error:#}");
}

#[test]
fn a_ledger_that_is_a_directory_is_refused() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(SKILLS).join(LEDGER)).unwrap();
    let error = Ledger::load(root.path()).err().unwrap();
    assert_eq!(error.to_string(), "read the pending skill moves");
}

#[test]
fn a_release_skill_installs_into_a_former_firm_namespace_folder() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(SKILLS).join("demo")).unwrap();
    let mut report = Report::default();
    let ledger = Ledger::default();
    let install = |former, report: &mut Report| {
        ledger
            .install_release(
                root.path(),
                "demo",
                "# Release demo\n",
                former,
                false,
                report,
            )
            .unwrap()
    };
    assert!(install(true, &mut report));
    assert!(report.notes.is_empty());
    // The same folder with no Firm history is a workspace-local skill.
    write(root.path(), ".agents/skills/demo/SKILL.md", SKILL);
    assert!(!install(true, &mut report));
    assert!(report.notes[0].contains("shadows the release skill"));
}

/// A reviewed Firm move stays pending while a release skill of the same name
/// or a later local edit stands in its way, and finishes once neither does.
#[test]
fn a_firm_move_waits_out_a_release_name_and_a_local_edit() {
    if crate::test_paths::run_in_subprocess(concat!(
        module_path!(),
        "::a_firm_move_waits_out_a_release_name_and_a_local_edit"
    )) {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    write(home.path(), ".claude/skills/demo/SKILL.md", "# User demo\n");
    std::env::set_var("HOME", home.path());
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    write(root, ".agents/skills/demo/SKILL.md", SKILL);
    link_local(root, "demo");
    let reviewed = "# Reviewed demo\n";
    let marker = pending(
        root,
        Destination::Firm("sample".into()),
        &Snapshot::single(reviewed),
    );
    write(
        root,
        ".firm/sample/skills/demo/SKILL.md",
        &format!("{reviewed}\n{marker}\n"),
    );
    let firms = BTreeMap::from([("test-checkout".into(), "sample".into())]);
    let preserve = BTreeSet::new();
    let sync = |catalog: &[(&str, &str)]| {
        materialize(root, catalog, &firms, &preserve, false)
            .unwrap()
            .moves
            .join("\n")
    };

    // Nothing finishes until the workspace holds the Firm's installed link.
    let mut ledger = Ledger::load(root).unwrap();
    let owned = BTreeSet::from(["firm:sample".to_owned()]);
    let mut report = Report::default();
    for place in [root, home.path()] {
        ledger
            .finish(place, &owned, &[], true, &mut report)
            .unwrap();
        assert!(root.join(".agents/skills/demo").is_dir());
        assert!(!report
            .moves
            .iter()
            .any(|line| line.contains("remove workspace-local")));
    }

    let moves = sync(&[("demo", "# Release demo\n")]);
    assert!(moves.contains("keep user-level copy of demo"), "{moves}");
    assert!(
        moves.contains("release skill demo takes precedence"),
        "{moves}"
    );
    assert!(root.join(".agents/skills/demo/SKILL.md").is_file());

    let edited = format!("{SKILL}\nA later edit.\n");
    write(root, ".agents/skills/demo/SKILL.md", &edited);
    let moves = sync(&[]);
    assert!(moves.contains("changed after review was opened"), "{moves}");
    assert_eq!(Ledger::load(root).unwrap().0.len(), 1);

    fs::remove_dir_all(root.join(".agents/skills/demo")).unwrap();
    let moves = sync(&[]);
    assert!(moves.contains("unlink workspace-local"), "{moves}");
    assert!(Ledger::load(root).unwrap().0.is_empty());
}
