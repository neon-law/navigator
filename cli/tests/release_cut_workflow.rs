//! Fixture tests over `.github/workflows/release-cut.yml`, the scheduled
//! version-only pull request ENG-931 asks for. These read the workflow YAML
//! the same way `cli/tests/deploy_workflow.rs` reads `deploy.yml` — the
//! contract lives in the file this repository ships, not in a description of
//! it, so a test that only re-typed the prose would drift the moment either
//! one changed alone.

use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root is cli/'s parent")
        .to_path_buf()
}

fn workflow_text() -> String {
    let path = repo_root().join(".github/workflows/release-cut.yml");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn workflow() -> serde_yaml::Value {
    serde_yaml::from_str(&workflow_text()).expect("release-cut.yml parses as YAML")
}

fn job(name: &str) -> serde_yaml::Value {
    let workflow = workflow();
    let job = &workflow["jobs"][name];
    assert!(
        !job.is_null(),
        "release-cut.yml must declare the `{name}` job"
    );
    job.clone()
}

fn job_text(name: &str) -> String {
    serde_yaml::to_string(&job(name)).expect("the job re-serialises")
}

fn triggers() -> serde_yaml::Mapping {
    let workflow = workflow();
    // YAML 1.1 keys the bare `on:` mapping under the boolean `true`.
    let triggers = workflow
        .get(serde_yaml::Value::Bool(true))
        .or_else(|| workflow.get("on"))
        .expect("release-cut.yml must declare a trigger block");
    triggers
        .as_mapping()
        .expect("the trigger block must be a mapping")
        .clone()
}

#[test]
fn the_only_trigger_is_a_schedule() {
    let triggers = triggers();
    assert!(
        triggers.contains_key(serde_yaml::Value::String("schedule".into())),
        "release-cut.yml must run on a schedule — this is the one workflow allowed to propose a \
         release train PR unattended"
    );
    for forbidden in ["push", "pull_request", "workflow_dispatch"] {
        assert!(
            !triggers.contains_key(serde_yaml::Value::String(forbidden.into())),
            "release-cut.yml must not carry a `{forbidden}` trigger — a dispatch or a push would \
             let a run propose a bump nobody scheduled, and the probe already skips a covered \
             date"
        );
    }
}

#[test]
fn the_cut_job_runs_on_navigators_main_branch() {
    let cut = job("cut");
    assert_eq!(
        cut["if"].as_str(),
        Some("github.repository == 'neon-law/navigator' && github.ref == 'refs/heads/main'")
    );
}

#[test]
fn the_merge_job_needs_a_pr_opened_by_the_cut_job() {
    let merge = job("merge");
    assert_eq!(merge["needs"].as_str(), Some("cut"));
    assert_eq!(
        merge["if"].as_str(),
        Some("needs.cut.outputs.pr-number != ''")
    );
}

#[test]
fn a_second_scheduled_run_cannot_open_a_second_pr() {
    let workflow = workflow();
    assert_eq!(
        workflow["concurrency"]["group"].as_str(),
        Some("release-cut"),
        "release-cut.yml must serialize on a fixed concurrency group, so an overlapping run \
         queues rather than opening a competing PR"
    );
    assert_eq!(
        workflow["concurrency"]["cancel-in-progress"].as_bool(),
        Some(false),
        "cancelling an in-flight cut would abandon a half-written branch rather than skip \
         cleanly — the job's own `existing` check is what should decide to skip, not a cancelled \
         run"
    );

    let cut_text = job_text("cut");
    assert!(
        cut_text.contains("gh pr list --base main --search 'head:release-train/cut- is:open'"),
        "the `cut` job must itself check for an already-open release PR before writing a new \
         branch, so a run that fires while yesterday's PR is still open does nothing rather than \
         opening a duplicate"
    );
}

#[test]
fn a_covered_date_writes_nothing() {
    let cut_text = job_text("cut");
    assert!(
        cut_text.contains("ops cut-release --dry-run"),
        "the `cut` job must probe with `--dry-run` before writing anything, so an already-covered \
         UTC date is reported rather than acted on"
    );
    assert!(
        cut_text.contains("if cargo run --locked -p hudson --quiet -- ops cut-release --dry-run"),
        "the probe's exit code, not its stdout alone, must gate whether the job proceeds to write"
    );
    assert!(
        cut_text.contains("*-*) echo \"::notice::"),
        "a covered date makes `ops cut-release` name tomorrow's `-rc.N`; the train opens daily \
         bumps only, so a prerelease candidate must be reported rather than written"
    );
}

#[test]
fn the_release_train_never_derives_a_version_from_the_clock_directly() {
    let workflow_text = workflow_text();
    assert!(
        !workflow_text.contains("date -u"),
        "release-cut.yml must not read the system clock to name a version — `ops cut-release` is \
         the one place that decision is made, against the published tags, not against `date`"
    );
}

/// THE WHOLE SCOPE CHECK: the merge job's grant is `contents: write` +
/// `pull_requests: write`, so the diff-shape refusal must run BEFORE the
/// merge call, on every path that reaches it, or the grant can merge
/// anything.
#[test]
fn the_merge_job_verifies_the_diff_shape_before_merging() {
    let merge = job("merge");
    let steps = merge["steps"].as_sequence().expect("merge declares steps");

    let refuse_index = steps
        .iter()
        .position(|step| {
            step["name"].as_str() == Some("refuse to merge anything but a release-shaped diff")
        })
        .expect("merge must declare the diff-shape refusal step");
    let merge_index = steps
        .iter()
        .position(|step| step["name"].as_str() == Some("wait for the required check, then merge"))
        .expect("merge must declare the step that actually merges");
    assert!(
        refuse_index < merge_index,
        "the diff-shape refusal must run before the merge call, not after"
    );

    let refuse_script = steps[refuse_index]["run"]
        .as_str()
        .expect("the refusal step runs a script");
    for allowed in ["Cargo.toml", "Cargo.lock", ".github/workflows/*"] {
        assert!(
            refuse_script.contains(allowed),
            "the allowed-path list must include `{allowed}`, the shape `ops cut-release` and \
             `navigator release pins` actually write"
        );
    }
    assert!(
        refuse_script.contains("exit 1"),
        "an out-of-shape path must fail the job rather than merely warn"
    );
}

/// The merge job checks nothing out, so `gh pr` must be told the repository;
/// otherwise it looks for `.git` and the diff-shape check fails before it reads
/// a single path.
#[test]
fn the_merge_job_names_the_repository_for_gh_without_a_checkout() {
    let merge = job("merge");
    assert_eq!(
        merge["env"]["GH_REPO"].as_str(),
        Some("${{ github.repository }}"),
        "the `merge` job must set GH_REPO: it has no checkout for `gh pr` to read"
    );
}

#[test]
fn the_release_app_token_grant_never_falls_back_to_the_workflow_token() {
    let merge_text = job_text("merge");
    // Same failure shape `cli/tests/automerge_identity.rs` guards for the
    // ordinary merge queue: a fallback to `GITHUB_TOKEN` creates no workflow
    // run on the push it produces, silently losing the release the merge was
    // supposed to start.
    for spelling in ["github.token", "secrets.GITHUB_TOKEN"] {
        assert!(
            !merge_text.contains(spelling),
            "the `merge` job must not reference `{spelling}` anywhere — a merge armed under the \
             run's own token creates no workflow run for the push it makes, silently stranding \
             the release"
        );
    }
}

#[test]
fn an_unconfigured_release_app_leaves_the_pr_for_a_human_rather_than_arming_a_weaker_identity() {
    let merge = job("merge");
    let steps = merge["steps"].as_sequence().expect("merge declares steps");

    let mint = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("app-token"))
        .expect("merge must declare the app-token mint step");
    assert_eq!(
        mint["if"].as_str(),
        Some("vars.RELEASE_APP_ID != ''"),
        "the mint step must be conditional on the App actually being configured"
    );

    let report = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("report an unconfigured release App"))
        .expect("merge must report when the release App is not configured");
    assert_eq!(
        report["if"].as_str(),
        Some("steps.app-token.outputs.token == '' && vars.RELEASE_APP_ID == ''"),
        "the report step must fire exactly when minting produced no token because the App id is \
         unset"
    );

    for step in steps {
        let name = step["name"].as_str().unwrap_or_default();
        if matches!(
            name,
            "refuse to merge anything but a release-shaped diff"
                | "wait for the required check, then merge"
        ) {
            assert_eq!(
                step["if"].as_str(),
                Some("steps.app-token.outputs.token"),
                "`{name}` must be gated on a real token, or an absent App still attempts a merge \
                 with nothing to authenticate it"
            );
        }
    }
}

#[test]
fn merge_never_writes_repository_contents_at_the_workflow_or_cut_job_level() {
    let workflow = workflow();
    assert_eq!(
        workflow["permissions"]["contents"].as_str(),
        Some("read"),
        "the workflow-level permission must stay `read` — the release App token, not the \
         workflow's own GITHUB_TOKEN, is what merges"
    );
    assert_eq!(
        job("cut")["permissions"]["contents"].as_str(),
        Some("read"),
        "the `cut` job pushes its branch with the release App's own git credential helper via \
         `gh`/`git push`, authenticated by the ambient `GH_TOKEN`; it must not additionally hold \
         `contents: write` on the workflow token"
    );
}

#[test]
fn workflow_tokens_stay_read_only_and_the_merge_app_token_cannot_write_workflows() {
    for scope in [workflow(), job("cut"), job("merge")] {
        let permissions = scope["permissions"]
            .as_mapping()
            .expect("explicit permissions");
        assert!(permissions
            .values()
            .all(|value| value.as_str() == Some("read")));
    }

    let merge = job("merge");
    let steps = merge["steps"].as_sequence().expect("merge declares steps");
    let grant = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("app-token"))
        .expect("merge mints an App token")["with"]
        .as_mapping()
        .expect("merge declares token inputs");
    for permission in ["permission-contents", "permission-pull-requests"] {
        assert_eq!(grant[permission].as_str(), Some("write"));
    }
    assert_eq!(
        grant
            .keys()
            .filter(|key| key
                .as_str()
                .is_some_and(|key| key.starts_with("permission-")))
            .count(),
        2,
        "the release merge token must exclude the writer's Workflows permission"
    );
}

#[test]
fn only_the_candidate_writer_uses_the_repository_scoped_release_app_token() {
    let cut = job("cut");
    let steps = cut["steps"].as_sequence().expect("cut declares steps");
    let checkout = &steps[0];
    assert_eq!(
        checkout["with"]["persist-credentials"].as_bool(),
        Some(false)
    );

    let lookup = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("existing"))
        .expect("cut looks for an open PR");
    assert_eq!(
        lookup["env"]["GH_TOKEN"].as_str(),
        Some("${{ github.token }}")
    );
    assert_eq!(cut["permissions"]["pull-requests"].as_str(), Some("read"));

    let mint = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("writer-token"))
        .expect("cut mints a release App writer token");
    let write = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("open"))
        .expect("cut pushes and opens the PR");
    let build = steps
        .iter()
        .position(|step| {
            step["run"]
                .as_str()
                .is_some_and(|script| script.contains("ops release pins"))
        })
        .expect("cut builds the release commit");
    assert!(build < mint && mint < write);
    assert!(steps[build]["env"]["GH_TOKEN"].is_null());

    let inputs = &steps[mint]["with"];
    assert_eq!(
        inputs["app-id"].as_str(),
        Some("${{ vars.RELEASE_APP_ID }}")
    );
    assert_eq!(
        inputs["private-key"].as_str(),
        Some("${{ secrets.RELEASE_APP_PRIVATE_KEY }}")
    );
    assert!(inputs["owner"].is_null() && inputs["repositories"].is_null());
    for permission in [
        "permission-contents",
        "permission-pull-requests",
        "permission-workflows",
    ] {
        assert_eq!(inputs[permission].as_str(), Some("write"));
    }
    assert_eq!(
        steps[mint]["if"].as_str(),
        Some("steps.candidate.outputs.tag != ''")
    );
    assert_eq!(
        steps[write]["if"].as_str(),
        Some("steps.writer-token.outputs.token != ''")
    );
    assert_eq!(
        steps[write]["env"]["GH_TOKEN"].as_str(),
        Some("${{ steps.writer-token.outputs.token }}")
    );

    let script = steps[write]["run"].as_str().expect("writer runs a script");
    let setup = script
        .find("gh auth setup-git --hostname github.com")
        .expect("Git uses gh authentication");
    let push = script
        .find("git push")
        .expect("writer pushes the release branch");
    let open = script
        .find("gh pr create")
        .expect("writer opens the release PR");
    assert!(setup < push && push < open);
}

#[test]
fn the_pr_body_names_eng_931_and_links_to_no_client_content() {
    let cut_text = job_text("cut");
    assert!(
        cut_text.contains("ENG-931"),
        "the opened PR should name the tracking issue for a reviewer who finds it later"
    );
    assert!(
        !cut_text.to_lowercase().contains("client"),
        "the automated PR body must carry no client-identifying language — this repository is \
         public today and the App that opens it must never narrate more than the mechanical bump"
    );
}

/// `gh pr checks --watch --required` exits 1 when no required check has
/// registered yet, which is the state of a PR opened seconds earlier.
#[test]
fn the_merge_step_waits_for_required_checks_to_register_before_watching() {
    let merge = job("merge");
    let script = merge["steps"]
        .as_sequence()
        .expect("merge declares steps")
        .iter()
        .find(|step| step["name"].as_str() == Some("wait for the required check, then merge"))
        .expect("merge declares the merging step")["run"]
        .as_str()
        .expect("the merging step runs a script");
    let register = script
        .find("--required --json name --jq length")
        .expect("the step must count registered required checks");
    let watch = script
        .find("--watch --required")
        .expect("the step must watch the required checks");
    assert!(
        register < watch && script[register..watch].contains("sleep"),
        "the step must poll until a required check registers before it watches"
    );
}
