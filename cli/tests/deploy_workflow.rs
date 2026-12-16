use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn deploy_workflow() -> String {
    repo_file(".github/workflows/deploy.yml")
}

fn job_text(workflow: &str, name: &str) -> String {
    let parsed: serde_yaml::Value = serde_yaml::from_str(workflow).expect("workflow parses");
    serde_yaml::to_string(&parsed["jobs"][name]).expect("job serializes")
}

fn repo_file(path: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(path),
    )
    .unwrap_or_else(|error| panic!("read {path}: {error}"))
}

/// The trigger block, parsed. `on` is the YAML 1.1 boolean `true`, so
/// `serde_yaml` keys it as a bool rather than the string "on" — reading it by
/// name silently finds nothing and every assertion below would pass vacuously.
fn deploy_triggers() -> serde_yaml::Mapping {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let triggers = workflow
        .get(serde_yaml::Value::Bool(true))
        .or_else(|| workflow.get("on"))
        .expect("deploy.yml must declare a trigger block");
    triggers
        .as_mapping()
        .expect("the trigger block must be a mapping")
        .clone()
}

fn has_trigger(name: &str) -> bool {
    deploy_triggers().contains_key(serde_yaml::Value::String(name.to_string()))
}

fn rendered_trigger_images() -> BTreeSet<String> {
    [
        "examples/deploy/k8s/exports",
        "k8s/components/automation-home",
        "k8s/postgres/mirror/recovery",
    ]
    .into_iter()
    .flat_map(|root| {
        walkdir::WalkDir::new(repo_file_path(root))
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect::<Vec<_>>()
    })
    .flat_map(|source| source.lines().map(str::to_string).collect::<Vec<_>>())
    .filter_map(|line| {
        let image = line.trim().strip_prefix("image:")?.trim();
        let image = image.trim_matches(|character| character == '"' || character == '\'');
        let image = image.strip_prefix("YOUR_IMAGE_REGISTRY/")?;
        Some(
            image
                .rsplit_once(':')
                .map_or(image, |(name, _)| name)
                .to_string(),
        )
    })
    .collect()
}

fn repo_file_path(path: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(path)
}

#[test]
fn deploy_workflow_has_no_pull_request_trigger() {
    let workflow = deploy_workflow();

    assert!(
        !workflow.contains("\n  pull_request:\n"),
        "deploy.yml must not trigger on pull_request; ci.yml owns the PR browser gate"
    );
}

#[test]
fn release_workflow_runs_fork_ci_but_only_publishes_from_expected_repository() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let publishable = workflow["jobs"]["release-version"]["outputs"]["publishable"]
        .as_str()
        .expect("release-version exposes publishable");
    assert!(
        publishable.contains("vars.DEPLOY_EXPECTED_REPOSITORY != ''")
            && publishable.contains("github.repository == vars.DEPLOY_EXPECTED_REPOSITORY"),
        "publishable must require a configured expected repository, not only a match against empty"
    );

    for job in ["build", "integration"] {
        let condition = workflow["jobs"][job]["if"]
            .as_str()
            .unwrap_or_else(|| panic!("{job} must define a run condition"));
        assert!(
            condition.contains(
                "vars.DEPLOY_EXPECTED_REPOSITORY != '' && github.repository != vars.DEPLOY_EXPECTED_REPOSITORY"
            ),
            "{job} must continue running CI on a fork only when the expected repository is set: {condition}"
        );
        assert!(
            condition.contains("vars.DEPLOY_EXPECTED_REPOSITORY != ''"),
            "{job} must not treat an empty expected-repository variable as a fork"
        );
        assert!(
            condition.contains("needs.release-version.outputs.publishable == 'true'"),
            "{job} must be enabled for a publishable release"
        );
    }
    for job in [
        "release-tag",
        "publish-service",
        "publish-triggers",
        "release-deploy",
    ] {
        let condition = workflow["jobs"][job]["if"]
            .as_str()
            .unwrap_or_else(|| panic!("{job} must be gated"));
        assert!(
            condition.contains("needs.release-version.outputs.publishable == 'true'"),
            "{job} must be skipped unless this is the expected repository's release"
        );
    }
}

/// An unset publisher coordinate is a misconfiguration, not a fork.
/// `github.repository != ''` is true everywhere, so the fork CI clause must
/// require the variable to be set, and `release-version` must fail a
/// publishable commit rather than skip the tag after a green suite.
#[test]
fn an_unset_publisher_coordinate_fails_a_release_instead_of_skipping_publish() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let steps = workflow["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("release-version declares steps");
    let refuse = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("refuse a release that cannot publish"));
    let refuse = refuse.expect(
        "release-version must fail a publishable commit when publisher coordinates are empty",
    );
    let condition = refuse["if"]
        .as_str()
        .expect("the refusal must carry an if:");
    assert_eq!(
        condition, "steps.version.outputs.publishable == 'true'",
        "the refusal must run for every real release, then decide inside the script: {condition}"
    );
    let script = refuse["run"]
        .as_str()
        .expect("the refusal must be a run step");
    assert!(
        script.contains("exit 1") && script.contains("DEPLOY_EXPECTED_REPOSITORY is unset"),
        "the refusal must fail the job and name the missing variable"
    );
    for secret in [
        "NAVIGATOR_IMAGE_REGISTRY",
        "NAVIGATOR_REGISTRY_HOST",
        "NAVIGATOR_PUBLISHER_SERVICE_ACCOUNT",
        "NAVIGATOR_PUBLISHER_WIF_PROVIDER",
    ] {
        assert!(
            script.contains(secret),
            "the refusal must name `{secret}` when that publisher secret is empty"
        );
    }
}

#[test]
fn deploy_workflow_keeps_registry_and_publisher_coordinates_in_secrets() {
    let workflow = deploy_workflow();
    assert!(workflow.contains("vars.DEPLOY_EXPECTED_REPOSITORY"));
    assert!(workflow.contains("secrets.NAVIGATOR_REGISTRY_HOST"));
    assert!(!workflow
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .any(|line| line.contains("-docker.pkg.dev/")));
}

#[test]
fn deployment_workflows_never_use_pull_request_target() {
    for path in [
        ".github/workflows/deploy.yml",
        ".github/workflows/release-deploy.yml",
    ] {
        assert!(
            !repo_file(path).contains("pull_request_target"),
            "{path} must not use pull_request_target"
        );
    }
}

#[test]
fn trigger_build_matrix_matches_rendered_trigger_manifests() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let matrix = workflow["jobs"]["publish-triggers"]["strategy"]["matrix"]["include"]
        .as_sequence()
        .expect("publish-triggers must declare an include matrix");
    assert!(matrix.iter().any(|leg| leg["image"] == "navigator-ops"));
    let built: BTreeSet<String> = matrix
        .iter()
        .filter_map(|leg| leg["image"].as_str())
        .filter(|image| *image != "navigator-ops")
        .map(str::to_owned)
        .collect();

    let mut rendered = rendered_trigger_images();
    rendered.remove("navigator-ops");
    assert_eq!(
        built,
        rendered,
        "every trigger image built by publish-triggers must be named by a rendered CronJob, and every rendered trigger must be built"
    );
}

/// One job's `needs`, normalised — the key is written as a scalar, a flow list,
/// and a block list across this file's jobs.
fn job_needs(workflow: &serde_yaml::Value, job: &str) -> Vec<String> {
    match &workflow["jobs"][job]["needs"] {
        serde_yaml::Value::String(need) => vec![need.clone()],
        serde_yaml::Value::Sequence(needs) => needs
            .iter()
            .map(|need| {
                need.as_str()
                    .unwrap_or_else(|| panic!("{job} has a non-string need"))
                    .to_string()
            })
            .collect(),
        serde_yaml::Value::Null => panic!("{job} declares no needs"),
        other => panic!("{job} needs must be a string or list, got {other:?}"),
    }
}

/// THE WORKFLOW DEPLOYS NOTHING ITSELF, AND ITS ONLY CLOUD CREDENTIAL PUSHES
/// IMAGES. It ends at the registry and a dispatch: `release-deploy.yml` does
/// every rollout, under the `staging-deploy` and `production-deploy`
/// environments whose identities this workflow never holds.
///
/// This is a security boundary, not a preference. A ship job here would roll a
/// cluster with none of those environments' scoping. Two things are asserted,
/// because a job can reach a cloud provider without being called `ship-*`: no
/// such job exists, and only the two publish jobs federate, into the publisher
/// alone.
#[test]
fn deploy_workflow_ships_nothing_and_federates_only_to_push_images() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let jobs = workflow["jobs"]
        .as_mapping()
        .expect("deploy.yml must declare jobs");
    let names: Vec<String> = jobs
        .keys()
        .map(|key| key.as_str().unwrap_or("<non-string job key>").to_string())
        .collect();

    let shipping: Vec<&String> = names
        .iter()
        .filter(|name| name.starts_with("ship"))
        .collect();
    assert!(
        shipping.is_empty(),
        "deploy.yml must contain no ship job: {shipping:?}. `release-deploy.yml` rolls clusters \
         under its own environments; nothing here may"
    );

    // Compared on the parsed jobs so prose comments naming the exchange are
    // not counted.
    for (name, job) in jobs {
        let name = name.as_str().unwrap_or("<non-string job key>");
        let body = serde_yaml::to_string(job).expect("job re-serialises");
        let federates = body.contains("google-github-actions/auth")
            || body.contains("workload_identity_provider");
        let is_publisher = matches!(
            name,
            "publish-service" | "publish-triggers" | "publish-cli-image"
        );
        assert_eq!(
            federates, is_publisher,
            "`{name}`: only image publisher jobs may federate an identity, and \
             both must"
        );
        if federates {
            assert!(
                body.contains("secrets.NAVIGATOR_PUBLISHER_SERVICE_ACCOUNT"),
                "`{name}` must federate into the registry publisher and nothing wider"
            );
        }
    }
}

/// The `inputs` context cannot exist without a declared input, so any reference
/// to one is dead. This is ENG-182 as a guard.
#[test]
fn deploy_workflow_references_no_workflow_inputs() {
    let workflow = deploy_workflow();

    assert!(
        !workflow.contains("inputs."),
        "deploy.yml declares no inputs, so `inputs.<name>` always evaluates empty — a reference \
         to one is dead and reads as a knob that exists (ENG-182)"
    );
}

/// A prerelease must not masquerade as the latest release on the one surface
/// that decides what a browsing reader gets by default.
///
/// The GitHub Release is flagged so it stops being reported as "Latest". That is
/// the ONLY place a prerelease behaves differently: `brew` resolves exactly one
/// version and needs it to be the newest good build, so the tap follows every
/// publishable version. `a_hotfix_is_dispatched_to_the_tap` holds that half.
///
/// Which versions ARE prereleases is not a spelling rule this workflow knows.
/// `navigator release check` reports `prerelease` from `Version::pre`, so any semver
/// prerelease (`-hotfix.3`, `-rc.1`) is flagged, and the workflow reads the
/// answer instead of matching a suffix.
#[test]
fn a_prerelease_publishes_as_a_prerelease() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");

    let outputs = &workflow["jobs"]["release-version"]["outputs"];
    assert!(
        outputs["prerelease"].as_str().is_some(),
        "`release-version` must publish a `prerelease` output for downstream jobs to gate on"
    );

    assert!(
        deploy_workflow().contains("flags+=(--prerelease)"),
        "the GitHub Release for a prerelease must be created with --prerelease so it is not \
         reported as the latest release"
    );
}

/// A landed version bump is the only publishing path. Nothing runs on a clock:
/// KIND is exercised by a release cut or a `kind-ci/**` branch, which takes the
/// version decision's integration-only branch.
#[test]
fn deploy_workflow_publishes_only_from_a_landed_version_bump() {
    assert!(
        !has_trigger("schedule"),
        "deploy.yml runs on no clock: KIND is verified when a release is cut or from a \
         `kind-ci/**` branch"
    );
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let step = workflow["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("release-version declares steps")
        .iter()
        .find(|step| step["id"].as_str() == Some("version"))
        .expect("release-version has a version decision");
    assert_eq!(
        step["env"]["REF_NAME"].as_str(),
        Some("${{ github.ref_name }}")
    );

    let output_file = tempfile::NamedTempFile::new().expect("temporary workflow output");
    let result = std::process::Command::new("/bin/bash")
        .arg("-c")
        .arg(
            step["run"]
                .as_str()
                .expect("version decision runs a script"),
        )
        .env_clear()
        .env("REF_NAME", "kind-ci/topic")
        // The branch-iteration path uses Bash builtins only.
        .env("PATH", "")
        .env("GITHUB_OUTPUT", output_file.path())
        .output()
        .expect("run the branch-iteration version decision");
    assert!(
        result.status.success(),
        "branch integration stops before invoking the release checker: {result:?}"
    );
    let output = std::fs::read_to_string(output_file.path()).expect("read version outputs");
    assert_eq!(
        output, "tag=kind-ci/topic\npublishable=false\nprerelease=false\n",
        "a `kind-ci/**` run must report an integration-only run"
    );
    assert!(
        !has_trigger("workflow_dispatch"),
        "deploy.yml must not publish on demand: a dispatch would publish a version nobody \
         reviewed. Merge the bump instead"
    );
    assert!(
        has_trigger("push"),
        "deploy.yml publishes from a push to `main`, so it must keep its `push` trigger"
    );

    let triggers = deploy_triggers();
    let push = &triggers[&serde_yaml::Value::String("push".into())];
    assert!(
        push["tags"].is_null(),
        "deploy.yml must carry NO tag trigger. A pushed tag was the publish path until the \
         version became the trigger, and keeping it would mean keeping the four validations a \
         bare ref needs — shape, date, manifest equality, and provenance — for a second path \
         nobody uses"
    );
}

/// THE VERSION IS THE MANIFEST, and the manifest is read by one Rust guard.
///
/// This replaces four workflow-level checks with one call, and the deletion is
/// the point rather than a side effect. Shape was a `grep -E` transcribing a
/// grammar; date was UTC arithmetic that could only fail a bump for having been
/// reviewed slowly; manifest equality compared a tag against the value the tag
/// is now derived FROM; and provenance proved an ancestry that a push to `main`
/// asserts. What survives is the one question none of them asked: is this
/// version newer than every version already published?
#[test]
fn the_release_decision_is_one_rust_guard_over_the_manifest() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let steps = workflow["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("release-version must declare steps");

    let script: String = steps
        .iter()
        .filter_map(|step| step["run"].as_str())
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        script.contains("navigator release check --github-output"),
        "release-version must decide the release by running `navigator release check`, which reads \
         `[workspace.package].version` and compares it against the release tags"
    );

    // The retired checks, asserted GONE. Each one left behind would be a second
    // rule the release has to satisfy, and the date check in particular would
    // refuse a bump merged on a different day than it was authored.
    let source = deploy_workflow();
    for (forbidden, why) in [
        (
            "TZ=UTC date",
            "the release must not read a clock: `YY.M.D` is a naming convention, and a bump is \
             authored days before it merges",
        ),
        (
            "ops release-provenance",
            "a push to `main` IS the provenance, so the ancestry guard has nothing left to prove",
        ),
    ] {
        assert!(
            !source.contains(forbidden),
            "deploy.yml still references `{forbidden}` — {why}"
        );
    }

    // Reading the manifest and building the Rust guard require the source on
    // disk, and the decision is made against the tags — so the checkout has to
    // carry them.
    let checkout = steps
        .iter()
        .find(|step| {
            step["uses"]
                .as_str()
                .unwrap_or_default()
                .starts_with("actions/checkout")
        })
        .expect("release-version must check out the tree it reads");
    assert!(
        checkout["with"]["sparse-checkout"].is_null(),
        "release-version must check out the full source: the guard that makes the decision is a \
         Rust binary in this tree"
    );
    assert_eq!(
        checkout["with"]["fetch-depth"].as_u64(),
        Some(0),
        "the release decision is made against every release tag, so the checkout must carry them"
    );
}

/// NO MERGE THAT CARRIES NO BUMP MAY BUILD ANYTHING.
///
/// Every merge to `main` starts this workflow and almost none of them are
/// releases. `release-version` answers in seconds, but `build` and `integration`
/// are a four-image cold compile and the whole KIND suite — so without a
/// publishability gate on those two, the trigger change would bill the entire
/// release pipeline on every merge and publish nothing. That failure is silent:
/// the run goes green.
///
/// The `kind-ci/**` leg has to survive the same gate, because a branch iteration
/// reports `publishable=false` by design and building the images is the entire
/// point of that trigger.
#[test]
fn only_a_release_or_a_branch_iteration_builds() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");

    for job in ["build", "integration"] {
        let condition = workflow["jobs"][job]["if"]
            .as_str()
            .unwrap_or_else(|| panic!("{job} must carry an `if`"));
        let condition: String = condition.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            condition.contains("needs.release-version.outputs.publishable == 'true'"),
            "{job} must be gated on publishability, or every merge to `main` runs it: {condition}"
        );
        assert!(
            condition.contains("startsWith(github.ref_name, 'kind-ci/')"),
            "{job} must still run for a `kind-ci/**` branch iteration, which reports \
             publishable=false by design: {condition}"
        );
        assert!(
            condition.contains("vars.DEPLOY_EXPECTED_REPOSITORY != ''"),
            "{job} must not treat an empty expected repository as a fork: {condition}"
        );
    }
}

/// THE TAG IS CREATED AFTER THE TREE IS PROVED, AND BEFORE ANYTHING PUBLISHES.
///
/// The ordering is the whole value of moving the tag into the pipeline. While a
/// person pushed it, the ref existed before a single image was built, so a
/// release that then went red had already spent its name and had to be recovered
/// under a different version. Created here, a failure above the line costs
/// nothing but a re-run.
///
/// Both halves are asserted. `release-tag` must wait, transitively, for
/// `integration`, or the ref would again precede the proof; and every
/// publisher must wait for `release-tag`, or an artifact could exist under a
/// version no ref names.
#[test]
fn the_release_tag_is_created_between_the_proof_and_the_publish() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");

    let tag_job = &workflow["jobs"]["release-tag"];
    assert!(
        !tag_job.is_null(),
        "deploy.yml must declare the `release-tag` job that creates the release ref"
    );
    let proof = job_needs(&workflow, "release-tag");
    assert!(
        proof.contains(&"integration".to_string()),
        "release-tag must wait for integration: a ref created before the proof is a name spent \
         on an unproved tree"
    );
    assert!(
        proof.contains(&"cli-glossary".to_string()),
        "release-tag must wait for the database-free CLI glossary proof"
    );
    assert_eq!(
        tag_job["if"].as_str(),
        Some("needs.release-version.outputs.publishable == 'true'"),
        "release-tag must create nothing on a `kind-ci/**` iteration or an ordinary merge"
    );

    for publisher in [
        "publish-service",
        "publish-triggers",
        "publish-cli-image",
        "release-cli-build-linux",
        "release-cli-build-macos",
    ] {
        assert!(
            job_needs(&workflow, publisher).contains(&"release-tag".to_string()),
            "{publisher} must wait for the release tag, or it could publish an artifact under a \
             version no Git ref names"
        );
    }

    // The Release attaches to the ref this run created, so it inherits the wait
    // transitively through the archive builds — asserted explicitly because
    // "transitively" is exactly the kind of claim that stops being true.
    let release_needs = job_needs(&workflow, "release-cli-publish");
    assert!(
        release_needs
            .iter()
            .any(|need| need == "release-cli-build-linux"),
        "the GitHub Release job must wait for the archive builds that wait for the tag"
    );
}

/// The tag this workflow CREATES must be one the `release-tags` ruleset
/// protects.
///
/// `cli/src/github_setup.rs` restricts `refs/tags/[0-9]*.[0-9]*.[0-9]*`
/// against deletion, update, and non-fast-forward with no bypass actor. That is
/// what makes a published version's ref immutable — and it only binds if the
/// name this job creates matches the glob. A version that fell outside it would
/// publish under a MOVABLE ref, which makes every artifact carrying that version
/// rewritable after the fact.
#[test]
fn the_created_tag_matches_the_protected_glob() {
    let glob = "refs/tags/[0-9]*.[0-9]*.[0-9]*";
    let setup = repo_file("cli/src/github_setup.rs");
    assert!(
        setup.contains(glob),
        "the `release-tags` ruleset must still protect `{glob}`"
    );

    // The Rust side owns the shape, so the glob and the parser live together —
    // this asserts the workflow creates a ref under the namespace that glob
    // covers rather than re-deriving the shape here.
    let workflow = deploy_workflow();
    assert!(
        workflow.contains("ref=refs/tags/${TAG}"),
        "release-tag must create the ref under `refs/tags/`, the namespace the ruleset protects"
    );
    let release = repo_file("cli/src/release.rs");
    assert!(
        release.contains(r#"pub const RELEASE_TAG_GLOB: &str = "[0-9]*.[0-9]*.[0-9]*";"#),
        "cli/src/release.rs must hold the same glob the ruleset protects, so the one place that \
         lists tags and the one place that protects them cannot drift"
    );
}

/// Creating the tag must be idempotent, because a release run gets re-run.
///
/// A tag already pointing at this commit is this run's own, and saying so is
/// what lets a failed release be re-run instead of recovered under a new
/// version. A tag pointing at a DIFFERENT commit must be refused rather than
/// forced: that is someone else's release wearing this version.
#[test]
fn creating_the_release_tag_is_idempotent_but_never_forced() {
    let workflow = deploy_workflow();

    assert!(
        workflow.contains(r#"if [ "${existing}" = "${SHA}" ]; then"#),
        "release-tag must recognise its own tag on a re-run instead of failing"
    );
    // The two ways a ref could be MOVED, asserted absent. A blanket `--force`
    // search would be wrong here: `kubectl apply --force-conflicts` and the
    // Intel-Mac `cargo install --force` fallback both live in this file and
    // neither touches a ref.
    let effective: String = workflow
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    for forbidden in [
        "git push --force",
        "git push -f",
        "--method PATCH",
        "--method PUT",
    ] {
        assert!(
            !effective.contains(forbidden),
            "deploy.yml references `{forbidden}` — nothing here may move a ref. The \
             `release-tags` ruleset forbids it, and a moved tag makes every artifact already \
             carrying that version a lie"
        );
    }
}

/// A CONTAINER MUST REPORT THE VERSION ITS IMAGE IS TAGGED WITH.
///
/// Two independent things hold this, and both are needed. The
/// tag-equals-`Cargo.toml` check above makes the *source* carry the release
/// name, so a plain `cargo build` of the tagged tree self-reports correctly.
/// This one makes the *image* carry it: the tag is passed as the `RELEASE_TAG`
/// build-arg, each Containerfile turns it into a runtime
/// `ENV NAVIGATOR_RELEASE_TAG`, and `main.rs` reads that override.
///
/// Drop the build-arg and nothing fails: images still publish, and every one of
/// them silently reports whatever the manifest happened to say. That silence is
/// why this is asserted.
#[test]
fn every_image_is_stamped_with_the_release_tag() {
    let workflow = deploy_workflow();

    assert!(
        workflow.contains("printf 'RELEASE_TAG=%s"),
        "deploy.yml must pass the derived version to every image build as the `RELEASE_TAG` \
         build-arg — without it a published container reports the wrong version and nothing fails"
    );

    let containerfile = repo_file("images/Containerfile.neon");
    assert!(
        containerfile.contains("ARG RELEASE_TAG"),
        "Containerfile.neon must accept the RELEASE_TAG build-arg deploy.yml passes it"
    );
    assert!(
        containerfile.contains("ENV NAVIGATOR_RELEASE_TAG=$RELEASE_TAG"),
        "Containerfile.neon must expose RELEASE_TAG as the runtime NAVIGATOR_RELEASE_TAG override \
         `main.rs` reads — a build-arg that never becomes an ENV stamps nothing"
    );
}

/// Nothing in the release pipeline may move a Git ref. `release-version` held
/// `contents: write` to cut the nightly tag; a human pushes the tag now, so the
/// permission is gone and the whole workflow is read-only against the
/// repository.
#[test]
fn no_job_can_write_repository_contents() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");

    assert_eq!(
        workflow["permissions"]["contents"].as_str(),
        Some("read"),
        "the workflow-level contents permission must stay `read`"
    );

    let jobs = workflow["jobs"]
        .as_mapping()
        .expect("deploy.yml must declare jobs");
    let mut writers = Vec::new();
    for (name, job) in jobs {
        if job["permissions"]["contents"].as_str() == Some("write") {
            writers.push(name.as_str().unwrap_or("<non-string job key>").to_string());
        }
    }

    // THREE JOBS, AND THE LIST IS THE POINT. `release-tag` creates the release
    // ref once integration has proved the tree; `release-cli-publish` creates
    // the GitHub Release that hangs off it and uploads the CLI archives;
    // `release-operator-cli-publish` uploads the `hudson` and
    // `scorpio` archives to that same Release.
    // Neither can MOVE a ref — see
    // `creating_the_release_tag_is_idempotent_but_never_forced` — and
    // `release-version`, which makes the decision, holds `contents: read`: the
    // job that decides is not the job that writes.
    assert_eq!(
        writers,
        [
            "release-tag",
            "release-cli-publish",
            "release-operator-cli-publish"
        ],
        "exactly three jobs may hold `contents: write`: the one that creates the release ref, \
         the one that creates the Release against it, and the one that attaches the operator \
         CLI archives to it"
    );

    assert_eq!(
        workflow["jobs"]["release-version"]["permissions"]["contents"].as_str(),
        Some("read"),
        "the job that decides whether this is a release must not be able to write one"
    );
}

/// The browser gate builds every image it then audits.
///
/// One binary serves both faces, so the gate runs no second pod or port. The
/// images the gate exercises are the ones a deployment rolls, not a route
/// substitution.
#[test]
fn browser_accessibility_uses_the_shipped_images() {
    let workflow = deploy_workflow();

    assert!(workflow.contains(
        "          - image: neon-server\n            dockerfile: images/Containerfile.neon"
    ));
    let helper = repo_file(".github/scripts/native-browser-integration.sh");
    assert!(helper.contains("for image in navigator-web neon-server; do"));
    let image_boot = helper
        .find("docker run -d --name \"$image_container\"")
        .unwrap();
    let browser_run = helper.find("hudson dev browser-e2e --base-url").unwrap();
    assert!(
        image_boot < browser_run,
        "all browser suites must exercise the exact image"
    );
    assert!(helper.contains("version['commit_full'] == os.environ['GITHUB_SHA']"));
    assert!(helper.contains("version['release'] == os.environ['EXPECTED_IMAGE_RELEASE']"));

    // The retired second-host apparatus must not come back: it cloned the web
    // Deployment onto port 3002 to run a second brand image, and there is no
    // second brand image to run.
    for retired in [
        "neon-browser-a11y",
        "NAV_BASE_URL: http://localhost:3002",
        ".image = \"neon-server:dev\"",
    ] {
        assert!(
            !workflow.contains(retired),
            "deploy.yml still carries the retired second-host clone `{retired}`; \
             one binary serves both faces, so the gate audits one host"
        );
    }
}

/// `publish-service` pushes the image KIND tested and compiles nothing.
///
/// It used to rebuild `images/Containerfile.neon` from cold on an 8-vCPU
/// runner for 66–81 minutes and push bytes no test had run. `build` now saves
/// the release image as `release-image-*`, layers the KIND placeholders onto a
/// copy of it, and `publish-service` loads and pushes the saved one.
#[test]
fn the_site_image_is_published_from_the_image_kind_tested() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let steps = |job: &str| -> Vec<serde_yaml::Value> {
        workflow["jobs"][job]["steps"]
            .as_sequence()
            .unwrap_or_else(|| panic!("{job} declares steps"))
            .clone()
    };
    let named = |steps: &[serde_yaml::Value], name: &str| -> serde_yaml::Value {
        steps
            .iter()
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("missing `{name}` step"))
            .clone()
    };

    let publish = steps("publish-service");
    assert!(
        publish.iter().all(|step| !step["uses"]
            .as_str()
            .unwrap_or_default()
            .starts_with("docker/build-push-action")),
        "publish-service must push the image KIND tested, never compile a second one"
    );
    assert_eq!(
        named(&publish, "download the tested image")["with"]["name"].as_str(),
        Some("release-image-${{ matrix.image }}")
    );

    let build = steps("build");
    assert_eq!(
        named(&build, "upload release image artifact")["with"]["name"].as_str(),
        Some("release-image-${{ matrix.image }}")
    );
    let compile = named(&build, "build and load the release image");
    assert_eq!(
        compile["with"]["tags"].as_str(),
        Some("${{ matrix.image }}:release-${{ github.sha }}")
    );
    let args = compile["with"]["build-args"].as_str().unwrap_or_default();
    for arg in ["RELEASE_TAG=", "GIT_SHA=", "BUILD_TIME="] {
        assert!(
            args.contains(arg),
            "the release image is built once, so `build` must stamp `{arg}` itself"
        );
    }
    let layered = named(&build, "layer the KIND placeholder assets")["run"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        layered.contains("docker commit") && layered.contains("RootFS.Layers"),
        "the KIND image must be the release image plus one placeholder layer, checked"
    );

    let build_timeout = workflow["jobs"]["build"]["timeout-minutes"]
        .as_u64()
        .expect("the build job must declare timeout-minutes");
    let build_compile = compile["timeout-minutes"]
        .as_u64()
        .expect("the Docker compile step must declare timeout-minutes");
    assert!(
        build_compile > 90 && build_compile < build_timeout,
        "the Docker compile must outlast the observed 90-minute cold-build timeout \
         and leave time for setup and artifact uploads"
    );
}

/// `navigator-web` is a TAG on the image `neon-server`'s leg builds, never a
/// second build of it.
///
/// Both names have only ever come from `images/Containerfile.neon`, so the
/// alias leg was paying a second ~26-minute metered build for bytes the run
/// already had: measured across five days, 263 minutes of `navigator-web`
/// beside 272 of `neon-server`, half of this workflow's entire runner bill.
/// `publish` collapsed the same pair into an `alias` earlier; this is `build`
/// catching up.
///
/// What the saving must not cost is the KIND gate. `integration` loads one
/// tarball per image NAME — `for img in navigator-web neon-server ...` — so the
/// alias has to keep arriving as its own `ci-image-*` artifact. That coupling
/// is invisible from either file alone, which is why it is asserted here.
#[test]
fn navigator_web_is_an_alias_tag_rather_than_a_second_metered_build() {
    let raw = deploy_workflow();
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&raw).expect("deploy.yml parses as YAML");
    let build = &workflow["jobs"]["build"];
    let matrix = build["strategy"]["matrix"]["include"]
        .as_sequence()
        .expect("the build job must declare an include matrix");

    assert!(
        !matrix
            .iter()
            .any(|leg| leg["image"].as_str() == Some("navigator-web")),
        "navigator-web is byte-identical to neon-server; a matrix leg of its own buys a second \
         metered build of an image the run already holds"
    );

    let neon = matrix
        .iter()
        .find(|leg| leg["image"].as_str() == Some("neon-server"))
        .expect("the build matrix must include neon-server");
    assert_eq!(
        neon["alias"].as_str(),
        Some("navigator-web"),
        "the deployed GKE manifests still pull navigator-web, so neon-server's leg must publish \
         that tag as an alias"
    );

    let steps = build["steps"]
        .as_sequence()
        .expect("the build job must declare steps");
    assert!(
        steps
            .iter()
            .filter_map(|step| step["run"].as_str())
            .any(|script| script.contains("docker tag") && script.contains("matrix.alias")),
        "the alias must be produced by tagging the built image"
    );
    assert!(
        steps
            .iter()
            .any(|step| { step["with"]["name"].as_str() == Some("ci-image-${{ matrix.alias }}") }),
        "integration loads one tarball per image name, so the alias needs its own ci-image-* \
         artifact — without it the KIND gate fails at `docker load` on navigator-web.tar"
    );
}

/// Slack is an optional reporting surface, not a publication gate. Progress
/// posts already notice-and-skip when the webhook is absent; the terminal
/// success report and failure alert must follow the same contract. Otherwise a
/// fully published release ends red solely because this public repository has
/// no Slack secret configured (run 32148764921).
#[test]
fn missing_slack_webhook_does_not_fail_the_release_workflow() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");

    for job in ["notify", "notify-failure"] {
        let steps = workflow["jobs"][job]["steps"]
            .as_sequence()
            .unwrap_or_else(|| panic!("{job} must declare steps"));
        for script in steps.iter().filter_map(|step| step["run"].as_str()) {
            if script.contains("SLACK_WEBHOOK_URL is unset") {
                assert!(
                    script.contains("::notice::SLACK_WEBHOOK_URL is unset"),
                    "{job} must report an absent optional webhook as a notice"
                );
                assert!(
                    script.contains("exit 0"),
                    "{job} must skip successfully when the optional webhook is absent"
                );
                assert!(
                    !script.contains("::error::SLACK_WEBHOOK_URL is unset"),
                    "{job} must not turn an absent optional webhook into a release failure"
                );
            }
        }
    }
}

/// Guards against the 502 race. A one-shot `curl --fail .../readyz` under
/// `set -e`, fired while a load balancer is still swapping backends, fails
/// after a roll that succeeded.
///
/// This workflow probes no deployed host (it publishes images and stops), so
/// the assertion is the absence of the shape. Any probe added here must poll to
/// a deadline with the curl inside an `if`, never bare under `set -e`.
#[test]
fn no_readyz_probe_is_one_shot_curled() {
    let workflow = deploy_workflow();

    let bare: Vec<&str> = workflow
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("curl ") && line.contains("/readyz"))
        .collect();
    assert!(
        bare.is_empty(),
        "a /readyz probe must never be a bare command under `set -e` — a transient 502 during \
         the load-balancer swap then fails a step that already succeeded. Put the curl in an \
         `if` condition and poll to a deadline. Found: {bare:#?}"
    );
}

/// Direct release and native-runner applies use vendored manifests. The CLI
/// owns stack provisioning and checks its vendored ingress digest.
#[test]
fn every_kubectl_apply_reads_a_vendored_manifest() {
    let workflow = deploy_workflow();
    let runner = include_str!("../../.github/scripts/native-browser-integration.sh");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let orchestration = std::fs::read_to_string(root.join("deploy/src/devx/mod.rs")).unwrap();

    // Backslash continuations are folded first: a manifest apply can carry
    // its `-f` argument on the following line, so a plain line scan sees a
    // `kubectl apply` with no URL and a URL with no `kubectl apply`, and passes
    // while the fetch is still there.
    let folded = format!("{workflow}\n{runner}").replace("\\\n", " ");
    let remote: Vec<String> = folded
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.starts_with('#'))
        .filter(|line| line.contains("kubectl apply") && line.contains("://"))
        .collect();
    assert!(
        remote.is_empty(),
        "a release must not depend on a third party serving a manifest in the minute it runs — \
         vendor it under `k8s/vendor/` and apply the file, as `cli::devx::orchestrate` does. \
         Found: {remote:#?}"
    );

    // The CLI owns this path. The native runner delegates provisioning to it.
    let manifest = "k8s/vendor/ingress-nginx-controller-v1.11.2.yaml";
    assert!(
        orchestration.contains(manifest),
        "the CLI must resolve its vendored manifest {manifest} locally"
    );
    assert!(
        root.join(manifest).exists(),
        "the CLI's vendored manifest `{manifest}` is missing from the tree"
    );
}

#[test]
fn standalone_wasm_workflow_stays_retired() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(
        !root.join(".github/workflows/webapp-wasm.yml").exists(),
        "the deploy image build is the one Dioxus wasm proof path"
    );
}

/// `build` exports no Actions cache.
///
/// `mode=max` over the Rust builder stage is the whole `target` directory
/// (3.78 GB for `neon-server` in run 32487939326), and the 10 GB per-repository
/// quota it would spend is shared with `ci.yml`'s Rust dependency cache, which
/// was evicted before the next PR could restore it while these exports ran.
/// `publish-service` no longer compiles, so nothing would read an export.
#[test]
fn build_exports_no_actions_cache() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let build = &workflow["jobs"]["build"];
    let steps = build["steps"]
        .as_sequence()
        .expect("the build job must declare steps");
    for step in steps {
        let cache_to = step["with"]["cache-to"].as_str().unwrap_or_default();
        assert!(
            !cache_to.contains("type=gha"),
            "build must not export to the Actions cache: it spends the shared 10 GB quota \
             and evicts ci.yml's Rust dependency cache"
        );
    }

    // Its `if:` admits `kind-ci/**` branch pushes, which no review gates, so it
    // must never hold a registry credential.
    assert!(
        build["permissions"].is_null(),
        "build must not declare permissions of its own — it runs for kind-ci/** branch pushes \
         and must hold no registry credential (no id-token: write, no WIF)"
    );
    assert!(
        build["if"]
            .as_str()
            .expect("the build job must declare an if:")
            .contains("kind-ci/"),
        "the kind-ci/** trigger is why build holds no registry credential; if it stops running \
         for branch pushes, revisit where this job caches"
    );
}

/// The release decision is answered by a PUBLISHED binary, not by a compile.
///
/// `release-version` reads one field out of `[workspace.package].version`,
/// compares it against the tag list, and on the overwhelming majority of merges
/// answers "no" and skips every downstream job. Compiling the CLI to do that
/// cost 7m54s of latency on every merge to `main` (run 32531667235) — the job
/// runs on a free runner, so the price is wall-clock rather than money, paid at
/// the very front of the release train where nothing else can start.
///
/// The published Linux archive is the same code, already built. Downloading it
/// keeps the rule in exactly one place — `cli/src/release_check.rs` — while
/// removing the compile.
///
/// **The bootstrap caveat is real and accepted.** The checker is release N-1's,
/// so a change to `navigator release check` itself governs from the release AFTER the
/// one that lands it. That is tolerable because the binary carries the rule
/// while the run supplies the data — the manifest and the tags are both read
/// fresh — and because `ci.yml` runs the in-tree `navigator release check` on every
/// pull request, so a change to the rule is proved on the branch that makes it.
#[test]
fn the_release_decision_runs_a_published_binary_rather_than_a_compile() {
    let workflow = deploy_workflow();
    let job = release_version_job(&workflow);

    assert!(
        job.contains("gh release download"),
        "`release-version` must install the published `navigator` binary rather than build one; \
         compiling the CLI to answer a yes/no question is ~8 minutes of latency on every merge"
    );
    assert!(
        job.contains("navigator release check --github-output"),
        "the downloaded binary must answer the question through the same `navigator release check` \
         command, so the release rule lives in one place"
    );
}

/// `/releases/latest` must not be how the checker is found.
///
/// It excludes prereleases, and every release this repository cuts is one —
/// `YY.M.D-hotfix.N` carries a semver pre-release segment, and
/// `release_check::Outcome::prerelease` is what marks the GitHub Release as
/// such. The endpoint therefore answers 404 here. A checker resolved through it
/// would be missing on every run, silently falling back to the compile this
/// change exists to remove.
#[test]
fn the_checker_is_not_resolved_through_the_latest_release_endpoint() {
    let workflow = deploy_workflow();
    let job = release_version_job(&workflow);

    assert!(
        !job.contains("releases/latest"),
        "`/releases/latest` excludes prereleases and this repository publishes only \
         prereleases, so it answers 404 — enumerate releases and take the newest one that \
         carries a Linux archive instead"
    );
}

/// An unavailable binary falls back to the source of truth in this tree.
///
/// This is the shape that matters more than the speed. A release lost because
/// nothing published it is a failure this pipeline has already paid for once,
/// and a checker that could not be downloaded must never be allowed to answer
/// "not a release" by default. The fallback compiles, which is slow — and slow
/// is the correct price for a release that still happens.
#[test]
fn an_unavailable_checker_falls_back_to_building_from_source() {
    let workflow = deploy_workflow();
    let job = release_version_job(&workflow);

    assert!(
        job.contains("cargo run --locked -p cli --quiet -- release check --github-output"),
        "`release-version` must keep the in-tree fallback: a download that failed must compile \
         the checker, never answer the release question by default"
    );

    // The toolchain has to be installed on the fallback path and only there,
    // or the fallback cannot run at all.
    let parsed: serde_yaml::Value =
        serde_yaml::from_str(&workflow).expect("deploy.yml parses as YAML");
    let toolchain = parsed["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("release-version declares steps")
        .iter()
        .find(|step| step["name"].as_str() == Some("install rust toolchain"))
        .expect("release-version must keep a toolchain step for the fallback");
    let guard = toolchain["if"].as_str().expect(
        "the toolchain step must be conditional; installing it always pays for a \
                 fallback that almost never fires",
    );
    assert!(
        guard.contains("steps.checker.outputs.ready != 'true'"),
        "the toolchain must install only when the published checker could not be had"
    );
}

/// No Actions cache in this job, deliberately.
///
/// Actions caches are scoped per ref and the merge gate runs only on pull
/// requests, so this `main` job cannot read the gate's entry — it would have to
/// write its own into the shared 10 GB repository quota. That quota is the one
/// the release pipeline already starved once, evicting the Rust dependency cache
/// the PR gate uploads on every push. Downloading a built binary is the cheaper
/// answer and costs the quota nothing.
#[test]
fn the_release_decision_job_writes_no_actions_cache() {
    let workflow = deploy_workflow();
    let job = release_version_job(&workflow);

    for cache in ["actions/cache", "Swatinem/rust-cache", "type=gha"] {
        assert!(
            !job.contains(cache),
            "`release-version` must not use `{cache}`: it cannot read the pull-request gate's \
             entry and would write its own into the shared quota that starved that gate before"
        );
    }
}

/// A DUPLICATE PUSH FOR THE SAME COMMIT MUST NOT REPEAT THE RELEASE DECISION.
///
/// `main` has, on rare occasions, been pushed twice for the identical
/// `head_sha` — run 33969761074 duplicated 33969761152, both created the same
/// second for one commit. The `deploy-release` concurrency group only
/// serializes DIFFERENT commits against each other, so two runs racing for the
/// same sha can both read the tag list before either has tagged and both
/// conclude "releasable" — which is how the same version's build and KIND
/// integration ran twice for one push.
///
/// The `dedup` step answers this before the checker or the compile: it lists
/// this workflow's own runs for `github.sha` and refuses when another one
/// already exists, and every step that would otherwise do real work is gated
/// on its answer.
#[test]
fn a_duplicate_trigger_for_the_same_commit_is_refused_before_any_real_work() {
    let workflow = deploy_workflow();
    let parsed: serde_yaml::Value =
        serde_yaml::from_str(&workflow).expect("deploy.yml parses as YAML");
    let steps = parsed["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("release-version must declare steps");

    let dedup_index = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("dedup"))
        .expect("release-version must declare a `dedup` step");
    let dedup = &steps[dedup_index];
    assert_eq!(
        dedup["if"].as_str(),
        Some("github.event_name == 'push' && github.ref_name == 'main'"),
        "only a push to main needs release deduplication"
    );
    let script = dedup["run"].as_str().expect("the dedup step runs a script");
    assert!(
        script.contains("/actions/workflows/deploy.yml/runs")
            && script.contains("head_sha=")
            && script.contains("event=push"),
        "the dedup step must list THIS workflow's own runs for this exact commit, not every \
         workflow or every commit: {script}"
    );
    assert!(
        script.contains(".id != ${GITHUB_RUN_ID}"),
        "the dedup step must exclude its own run from the count, or every run would see \
         itself as a duplicate"
    );
    assert!(
        script.contains("gh api --method GET"),
        "the dedup step passes `-f` fields to `gh api`, which switches the request to POST \
         unless `--method GET` is given explicitly — a POST to this GET-only endpoint 404s \
         regardless of `actions: read` scope (run 33987946885): {script}"
    );

    let checkout_index = steps
        .iter()
        .position(|step| {
            step["uses"]
                .as_str()
                .unwrap_or_default()
                .starts_with("actions/checkout")
        })
        .expect("release-version must check out the tree it reads");
    assert!(
        dedup_index > checkout_index,
        "the dedup step reads github.sha, which is available without a checkout, but it must \
         still run before the checker so a duplicate never installs one"
    );

    let checker_index = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("checker"))
        .expect("release-version must declare the `checker` step");
    assert!(
        dedup_index < checker_index,
        "the dedup step must run before `checker`, or a duplicate trigger still pays for the \
         binary install it exists to skip"
    );
    assert_eq!(
        steps[checker_index]["if"].as_str(),
        Some(
            "github.event_name == 'push' && github.ref_name == 'main' && steps.dedup.outputs.duplicate != 'true'"
        ),
        "the checker runs for a distinct push to main"
    );

    let toolchain = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("install rust toolchain"))
        .expect("release-version must keep the fallback toolchain step");
    let toolchain_guard = toolchain["if"]
        .as_str()
        .expect("the toolchain step must be conditional");
    assert!(
        toolchain_guard.contains("github.event_name == 'push' && github.ref_name == 'main'")
            && toolchain_guard.contains("steps.dedup.outputs.duplicate != 'true'"),
        "the fallback toolchain must not install on a duplicate trigger either — a skipped \
         `checker` step's `ready` output is empty, which without this guard reads as \
         `!= 'true'` and installs the toolchain anyway: {toolchain_guard}"
    );

    let version_step = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("version"))
        .expect("release-version must declare the `version` step");
    let version_script = version_step["run"]
        .as_str()
        .expect("the version step runs a script");
    assert!(
        version_script.contains(r#"if [ "${DUPLICATE}" = "true" ]; then"#),
        "the version step must short-circuit on a duplicate trigger rather than falling \
         through to the checker or a compile"
    );
    assert!(
        version_script.contains("publishable=false")
            && version_script.matches("publishable=false").count() >= 2,
        "a duplicate trigger must report publishable=false, same as a non-`main` branch \
         iteration"
    );
}

/// The `release-version` job's CONFIGURATION, re-serialised from the parsed
/// YAML. Two properties matter: it is scoped to this one job, so an assertion
/// cannot accidentally read another job's steps; and YAML comments are dropped,
/// so the prose explaining what the job must not do is not itself searched.
/// Bash comments inside a `run:` block survive, which is correct — they are part
/// of the script that runs.
fn release_version_job(workflow: &str) -> String {
    let parsed: serde_yaml::Value =
        serde_yaml::from_str(workflow).expect("deploy.yml parses as YAML");
    let job = &parsed["jobs"]["release-version"];
    assert!(
        !job.is_null(),
        "deploy.yml must keep its `release-version` job"
    );
    serde_yaml::to_string(job).expect("the release-version job re-serialises")
}

/// EVERY RELEASE OUTPUT THIS WORKFLOW READS IS ONE THE DECISION JOB DECLARES.
///
/// A `needs.<job>.outputs.<name>` naming an output the producing job does not
/// declare is not an error in Actions — it evaluates to the empty string. So a
/// job gated on `== 'true'` against a name nobody declared never runs, and
/// nothing anywhere goes red: a skipped job is not a failed one.
///
/// That is not a hypothetical failure mode in this file. `tap_follows` was a
/// declared output, but the CHECKER BINARY that had to write it was one release
/// behind the tree and predated it, so the value arrived empty for `26.9.3`,
/// the Homebrew hand-off skipped, and `brew install` served a version two
/// releases behind for a day on a fully green run. Declaration is half the
/// contract; `the_checker_probes_for_every_release_output` holds the other half.
#[test]
fn every_release_output_the_workflow_reads_is_declared() {
    let workflow_text = deploy_workflow();
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&workflow_text).expect("deploy.yml parses as YAML");
    let declared: Vec<String> = workflow["jobs"]["release-version"]["outputs"]
        .as_mapping()
        .expect("`release-version` declares an outputs map")
        .keys()
        .filter_map(serde_yaml::Value::as_str)
        .map(str::to_string)
        .collect();

    let needle = "needs.release-version.outputs.";
    let mut read: Vec<String> = Vec::new();
    for (index, _) in workflow_text.match_indices(needle) {
        let rest = &workflow_text[index + needle.len()..];
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() && !read.contains(&name) {
            read.push(name);
        }
    }

    assert!(
        !read.is_empty(),
        "deploy.yml must read at least one release output, or this test proves nothing"
    );
    for name in &read {
        assert!(
            declared.contains(name),
            "deploy.yml reads `{needle}{name}` but `release-version` declares only \
             {declared:?} — an undeclared output reads as the empty string, so whatever \
             job that gates SKIPS on a green run"
        );
    }
}

/// THE CHECKER IS PROBED FOR EVERY OUTPUT THE WORKFLOW READS.
///
/// `release-version` runs a PUBLISHED `navigator` rather than one it compiles,
/// which means the binary answering the release question is normally one release
/// OLDER than the tree asking it. Any output the tree has just started reading
/// is therefore one the binary has never heard of — the normal case for a new
/// output, not an unlucky one — and an output that is never written arrives as
/// the empty string rather than as an error.
///
/// So the `checker` step makes a candidate binary write the outputs before
/// trusting it, and falls back to a source build when a key is missing. That
/// probe is only as good as its list, so the list is held to the declared
/// outputs here rather than maintained by hand in two places.
#[test]
fn the_checker_probes_for_every_release_output() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");

    let mut declared: Vec<&str> = workflow["jobs"]["release-version"]["outputs"]
        .as_mapping()
        .expect("`release-version` declares an outputs map")
        .keys()
        .filter_map(serde_yaml::Value::as_str)
        .collect();

    let step = workflow["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("`release-version` has steps")
        .iter()
        .find(|step| step["id"].as_str() == Some("checker"))
        .expect("`release-version` has a `checker` step");
    let probed_raw = step["env"]["RELEASE_OUTPUTS"]
        .as_str()
        .expect("the `checker` step declares RELEASE_OUTPUTS, the list it probes for");
    let mut probed: Vec<&str> = probed_raw.split_whitespace().collect();

    declared.sort_unstable();
    probed.sort_unstable();
    assert_eq!(
        probed, declared,
        "`RELEASE_OUTPUTS` and `release-version`'s declared outputs must name the same \
         set. An output declared but not probed for is one a year-old checker can leave \
         empty, which is exactly how `26.9.3` skipped its Homebrew bump on a green run"
    );
}

/// The decision step runs the published checker by name once `checker` reports
/// it ready, so the checker must install the binary under that same name.
#[test]
fn the_checker_installs_the_binary_the_release_decision_runs() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let steps = workflow["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("`release-version` has steps");
    let run_of = |id: &str| {
        steps
            .iter()
            .find(|step| step["id"].as_str() == Some(id))
            .and_then(|step| step["run"].as_str())
            .unwrap_or_else(|| panic!("`release-version` has a `{id}` step with a script"))
            .to_owned()
    };
    let decision = run_of("version");
    let command = decision
        .lines()
        .map(str::trim)
        .find(|line| line.ends_with("navigator release check --github-output"))
        .and_then(|line| line.split_whitespace().next())
        .expect("the decision step runs `navigator release check --github-output`");
    let checker = run_of("checker");
    assert!(
        checker.contains(&format!("\"${{RUNNER_TEMP}}/navigator-bin/{command}\"")),
        "the `checker` step must install the published binary as `{command}`, the name \
         the decision step calls"
    );
}

/// Navigator is built for Macs and containers in the cloud. No release job
/// runs on a Windows runner, and nothing gates the tag on one.
#[test]
fn no_release_job_runs_on_windows() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let jobs = workflow["jobs"]
        .as_mapping()
        .expect("deploy.yml declares jobs");
    for (name, job) in jobs {
        let name = name.as_str().unwrap_or_default();
        assert!(
            !name.contains("windows"),
            "deploy.yml must not declare the Windows job `{name}`"
        );
        assert_ne!(
            job["runs-on"].as_str(),
            Some("windows-latest"),
            "`{name}` must not run on a Windows runner"
        );
    }
}

/// The registry CI pushes to and the registry `ops ship` pulls from are one
/// string. `deploy.yml` spells the path out three times and the CLI names it once
/// as `DEFAULT_REGISTRY`; if they drift, a release publishes to one place and
/// every roll looks for its image in another.
#[test]
fn the_workflow_pushes_where_the_cli_pulls() {
    let workflow = deploy_workflow();
    // The registry path is a deployment coordinate, not source: the workflow
    // reads it from the NAVIGATOR_IMAGE_REGISTRY secret, the same variable
    // `ops ship` overrides DEFAULT_REGISTRY with.
    assert!(
        workflow.contains("NAVIGATOR_IMAGE_REGISTRY: ${{ secrets.NAVIGATOR_IMAGE_REGISTRY }}")
            && workflow.contains("registry=\"${NAVIGATOR_IMAGE_REGISTRY}\""),
        "deploy.yml must push every image under ${{NAVIGATOR_IMAGE_REGISTRY}}"
    );
    assert!(
        !workflow
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .any(|line| line.contains("-docker.pkg.dev/")),
        "deploy.yml must not hardcode an Artifact Registry project path"
    );
}

/// The rollout starts only after every image and every public binary for the
/// tag is published: `release-deploy` needs each publish job and dispatches
/// `release-deploy.yml` on `main` with the tag, holding nothing but
/// `actions: write`.
#[test]
fn the_rollout_is_dispatched_only_after_every_publish_job() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let needs = job_needs(&workflow, "release-deploy");
    for publisher in [
        "publish-service",
        "publish-triggers",
        "release-cli-build-linux",
        "release-cli-build-macos",
        "release-cli-publish",
        "release-version",
    ] {
        assert!(
            needs.contains(&publisher.to_string()),
            "`release-deploy` must need `{publisher}`, or production could roll before it published"
        );
    }

    let job = &workflow["jobs"]["release-deploy"];
    assert_eq!(
        job["if"].as_str(),
        Some("needs.release-version.outputs.publishable == 'true'"),
        "the dispatch runs only for a publishable tag, and only once every need succeeded"
    );
    let permissions = job["permissions"]
        .as_mapping()
        .expect("release-deploy declares permissions");
    assert_eq!(permissions.len(), 1, "release-deploy holds one scope");
    assert_eq!(job["permissions"]["actions"].as_str(), Some("write"));

    let body = serde_yaml::to_string(job).expect("job re-serialises");
    assert!(
        body.contains("gh workflow run release-deploy.yml")
            && body.contains("-f tag=\"${TAG}\"")
            && body.contains("-f image-digests=\"${IMAGE_DIGESTS}\""),
        "the dispatch must run on `main` — `slack-progress` posts only from `refs/heads/main` — \
         and pass the tag explicitly"
    );
    assert!(
        !body.contains("vars.") && !body.contains("exit 0"),
        "each publishable release must dispatch without a repository opt-in"
    );
    assert!(
        job_needs(&workflow, "notify-failure").contains(&"release-deploy".to_string()),
        "a failed dispatch must page"
    );
}

#[test]
fn image_publishers_require_signed_digest_verified_ghcr_mirrors() {
    let workflow = deploy_workflow();
    let parsed: serde_yaml::Value = serde_yaml::from_str(&workflow).expect("valid workflow");
    for (job, digest_source) in [
        ("publish-service", "${{ steps.digest.outputs.digest }}"),
        ("publish-triggers", "${{ steps.digest.outputs.digest }}"),
        ("publish-cli-image", "${{ steps.publish.outputs.digest }}"),
    ] {
        let publisher = &parsed["jobs"][job];
        let mirror = publisher["steps"]
            .as_sequence()
            .expect("publisher steps")
            .iter()
            .find(|step| step["name"] == "mirror the same digest to public GHCR")
            .expect("required GHCR mirror step");
        for scope in [publisher, mirror] {
            assert!(
                scope["continue-on-error"].is_null()
                    || scope["continue-on-error"].as_bool() == Some(false)
            );
        }
        assert_eq!(mirror["timeout-minutes"].as_u64(), Some(5));
        assert_eq!(mirror["env"]["IMAGE_DIGEST"], digest_source);
        assert_eq!(
            mirror["env"]["RELEASE_TAG"],
            "${{ needs.release-version.outputs.tag }}"
        );
        let script = mirror["run"].as_str().expect("mirror script");
        for required in [
            "set -euo pipefail",
            "imagetools create --prefer-index=false --tag \"${target}:${RELEASE_TAG}\" --tag \"${target}:latest\" \"${IMAGE_REF}@${IMAGE_DIGEST}\"",
            "imagetools inspect --raw \"${IMAGE_REF}@${IMAGE_DIGEST}\"",
            "imagetools inspect --raw \"${target}:${RELEASE_TAG}\"",
            "[ \"${source_digest}\" = \"${target_digest}\" ]",
            "cosign sign --yes \"${target}@sha256:${target_digest}\"",
            "exit 0",
            "::error::GHCR mirror of ${target}:${RELEASE_TAG} failed after retries",
            "exit 1",
        ] {
            assert!(script.contains(required), "{job} mirror must contain {required}");
        }
        let text = job_text(&workflow, job);
        if job != "publish-cli-image" {
            assert!(text.contains("steps.build-push.outputs.digest"));
        }
        assert!(
            text.contains("scripts/cosign-sign.sh \"${IMAGE_REF}@${IMAGE_DIGEST}\""),
            "{job} must sign its private digest through the retrying wrapper"
        );
        assert!(
            !text.contains("cosign sign --yes \"${IMAGE_REF}@${IMAGE_DIGEST}\""),
            "{job} must not sign its private digest with a bare, unretried cosign"
        );
        assert!(text.contains("actions/upload-artifact@"));
    }
    assert!(workflow.contains("ghcr.io/${{ github.repository_owner }}/navigator"));
}

/// Release 26.10.29 failed when Rekor answered a slow upload's retry with
/// `409 createLogEntryConflict`. Every standalone signature now goes through
/// `scripts/cosign-sign.sh`, which reruns `cosign sign` with fresh ephemeral
/// keys. The GHCR mirror loops already retry their own signature.
#[test]
fn every_standalone_signature_retries_through_the_wrapper() {
    let workflow = deploy_workflow();
    let bare: Vec<&str> = workflow
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("cosign sign"))
        .collect();
    assert!(
        bare.is_empty(),
        "sign through scripts/cosign-sign.sh, not bare cosign: {bare:?}"
    );
    let alias = job_text(&workflow, "publish-service");
    assert!(alias.contains("scripts/cosign-sign.sh \"${registry}/${{ matrix.alias }}@"));
}

/// Release 26.12.15 failed its alias check: the tested image is pushed from the
/// local Docker store as a single manifest, and `imagetools create` wrapped it
/// in a new index, so `navigator-web` never matched `neon-server` byte for
/// byte. The alias copies the pushed manifest unchanged.
#[test]
fn the_alias_copies_the_pushed_manifest_without_a_new_index() {
    let workflow = deploy_workflow();
    let publish = job_text(&workflow, "publish-service");
    let alias = publish
        .split("- name: publish the alias tag")
        .nth(1)
        .expect("publish-service publishes the alias tag");
    let create = alias
        .lines()
        .find(|line| line.contains("docker buildx imagetools create"))
        .expect("the alias is an imagetools copy");
    assert!(
        create.contains("--prefer-index=false"),
        "the alias must keep the pushed manifest's digest: {create}"
    );
}

const DIGEST_REF: &str =
    "registry.example/navigator-billing-digest-trigger@sha256:8475ff4278c29e70c1f1db536a2a4399c2e7910c680d506bdd8f0c8df7790e18";

/// Runs `scripts/cosign-sign.sh` against a fake `cosign` that fails its first
/// `failures` calls with the 26.10.29 Rekor conflict. Returns the exit status
/// and how many times the fake was called.
fn run_cosign_sign(reference: &str, failures: usize) -> (std::process::ExitStatus, usize) {
    use std::os::unix::fs::PermissionsExt;
    let scratch = tempfile::tempdir().expect("scratch dir");
    let calls = scratch.path().join("calls");
    let fake = scratch.path().join("cosign");
    std::fs::write(
        &fake,
        format!(
            "#!/usr/bin/env bash\n\
             [ \"$1 $2\" = \"sign --yes\" ] || exit 64\n\
             echo x >> '{calls}'\n\
             if [ \"$(wc -l < '{calls}')\" -le {failures} ]; then\n\
             echo 'createLogEntryConflict {{\"code\":409}}' >&2; exit 1\n\
             fi\n",
            calls = calls.display(),
        ),
    )
    .expect("write fake cosign");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!(
        "{}:{}",
        scratch.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let status = std::process::Command::new(repo_file_path("scripts/cosign-sign.sh"))
        .arg(reference)
        .env("PATH", path)
        .env("COSIGN_SIGN_ATTEMPTS", "3")
        .env("COSIGN_SIGN_BACKOFF_SECONDS", "0")
        .output()
        .expect("run cosign-sign.sh")
        .status;
    let count = std::fs::read_to_string(&calls).map_or(0, |text| text.lines().count());
    (status, count)
}

#[test]
fn cosign_sign_retries_a_rekor_conflict_until_it_signs() {
    let (status, calls) = run_cosign_sign(DIGEST_REF, 2);
    assert!(status.success(), "two conflicts then a signature must pass");
    assert_eq!(calls, 3);
}

#[test]
fn cosign_sign_gives_up_after_its_attempts() {
    let (status, calls) = run_cosign_sign(DIGEST_REF, 99);
    assert_eq!(status.code(), Some(1));
    assert_eq!(calls, 3, "COSIGN_SIGN_ATTEMPTS bounds the retries");
}

#[test]
fn cosign_sign_refuses_a_tag_reference() {
    let (status, calls) = run_cosign_sign("registry.example/neon-server:latest", 0);
    assert_eq!(status.code(), Some(2), "only a digest may be signed");
    assert_eq!(calls, 0);
}

#[test]
fn the_cli_image_uses_the_published_archive_and_joins_the_digest_manifest() {
    let workflow = deploy_workflow();
    let cli = job_text(&workflow, "publish-cli-image");
    assert!(cli.contains("actions/download-artifact@"));
    assert!(cli.contains("navigator-linux-cli"));
    assert!(cli.contains("FROM scratch"));
    assert!(cli.contains("scripts/cosign-sign.sh"));
    assert!(cli.contains("image-digest-navigator-cli"));
    let dispatcher = job_text(&workflow, "release-deploy");
    assert!(dispatcher.contains("jq -s 'add'"));
    assert!(dispatcher.contains("image-digests=\"${IMAGE_DIGESTS}\""));
    let attached = job_text(&workflow, "release-cli-publish");
    assert!(attached.contains("gh release upload"));
    assert!(attached.contains("navigator-image-digests.json"));
}

#[test]
fn image_publishers_push_on_a_fresh_token_and_retry_the_cached_push() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    for job in ["publish-triggers"] {
        let steps = workflow["jobs"][job]["steps"]
            .as_sequence()
            .unwrap_or_else(|| panic!("{job} declares steps"));
        let position = |name: &str| {
            steps
                .iter()
                .position(|step| step["name"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("{job} must have a `{name}` step"))
        };
        let build = position("build");
        let refresh = position("refresh the registry token");
        let login = position("log in to the image registry again");
        let push = position("build and push");
        let retry_refresh = position("refresh the registry token for retry");
        let retry_login = position("log in to the image registry for retry");
        let retry = position("retry image push");
        assert!(build < refresh && refresh < login && login < push);
        assert!(push < retry_refresh && retry_refresh < retry_login && retry_login < retry);
        assert_eq!(steps[build]["with"]["push"].as_bool(), Some(false));
        assert_eq!(steps[push]["with"]["push"].as_bool(), Some(true));
        for key in ["context", "file", "platforms", "build-args", "cache-from"] {
            assert_eq!(
                steps[build]["with"][key], steps[push]["with"][key],
                "{job} must share `{key}` so the push reuses the compile"
            );
        }
        assert_eq!(steps[push]["continue-on-error"].as_bool(), Some(true));
        for step in [retry_refresh, retry_login, retry] {
            assert_eq!(
                steps[step]["if"].as_str(),
                Some("${{ steps.build-push.outcome == 'failure' }}")
            );
        }
        assert_eq!(steps[retry_refresh]["with"], steps[refresh]["with"]);
        assert_eq!(
            steps[retry_login]["with"]["password"].as_str(),
            Some("${{ steps.gcp-retry.outputs.access_token }}")
        );
        assert_eq!(steps[retry]["uses"], steps[push]["uses"]);
        assert_eq!(steps[retry]["with"], steps[push]["with"]);
        assert_ne!(steps[retry]["continue-on-error"].as_bool(), Some(true));
        let digest = steps
            .iter()
            .find(|step| step["id"].as_str() == Some("digest"))
            .expect("publish records the digest before signing and mirroring");
        assert_eq!(
            digest["env"]["IMAGE_DIGEST"].as_str(),
            Some("${{ steps.retry-push.outputs.digest || steps.build-push.outputs.digest }}")
        );
    }
}

/// `publish-service` compiles nothing, so its token is minted after the
/// download and load, right before the push, and a failed push retries the
/// same script on a fresh token.
#[test]
fn the_site_image_push_retries_on_a_fresh_token() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let steps = workflow["jobs"]["publish-service"]["steps"]
        .as_sequence()
        .expect("publish-service declares steps");
    let position = |name: &str| {
        steps
            .iter()
            .position(|step| step["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("publish-service must have a `{name}` step"))
    };
    let load = position("load the tested image");
    let auth = position("authenticate to Artifact Registry");
    let login = position("log in to the image registry");
    let push = position("push the tested image");
    let retry_refresh = position("refresh the registry token for retry");
    let retry_login = position("log in to the image registry for retry");
    let retry = position("retry image push");
    assert!(load < auth && auth < login && login < push);
    assert!(push < retry_refresh && retry_refresh < retry_login && retry_login < retry);
    assert_eq!(steps[push]["continue-on-error"].as_bool(), Some(true));
    assert!(
        steps[push]["if"].is_null(),
        "the push carries no condition: publishing must not be switchable"
    );
    for step in [retry_refresh, retry_login, retry] {
        assert_eq!(
            steps[step]["if"].as_str(),
            Some("${{ steps.build-push.outcome == 'failure' }}")
        );
    }
    assert_eq!(steps[retry_refresh]["with"], steps[auth]["with"]);
    assert_eq!(
        steps[retry_login]["with"]["password"].as_str(),
        Some("${{ steps.gcp-retry.outputs.access_token }}")
    );
    assert_eq!(steps[retry]["run"], steps[push]["run"]);
    assert_eq!(steps[retry]["env"], steps[push]["env"]);
    assert_ne!(steps[retry]["continue-on-error"].as_bool(), Some(true));
    let digest = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("digest"))
        .expect("publish records the digest before signing and mirroring");
    assert_eq!(
        digest["env"]["IMAGE_DIGEST"].as_str(),
        Some("${{ steps.retry-push.outputs.digest || steps.build-push.outputs.digest }}")
    );
}

#[test]
fn the_release_browser_gate_reports_every_failure_in_one_run() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let run = workflow["jobs"]["integration"]["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(|step| step["run"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(run.contains("bash .github/scripts/native-browser-integration.sh"));
    let helper = repo_file(".github/scripts/native-browser-integration.sh");
    assert_eq!(
        helper.matches("hudson dev browser-e2e --base-url").count(),
        1
    );
    assert!(helper.contains("skipping browser test:"));
    let cli = repo_file("deploy/src/devx/browser_e2e.rs");
    let runner = cli
        .split("pub fn run_browser_e2e(")
        .nth(1)
        .unwrap()
        .split("fn browser_test_command(")
        .next()
        .unwrap();
    assert!(runner.contains("let mut cmd = browser_test_command();"));
    assert_eq!(
        runner.matches("run(&mut cmd)").count(),
        1,
        "one invocation owns the report and cannot stop between browser binaries"
    );
    let command = cli
        .split("fn browser_test_command(")
        .nth(1)
        .unwrap()
        .split("/// Resolve the web base URL")
        .next()
        .unwrap();
    assert!(command.contains("\"--no-fail-fast\""));
    for suite in [
        "browser_e2e",
        "accessibility_e2e",
        "notation_preview_layout",
    ] {
        assert!(
            cli.contains(&format!("\"{suite}\"")),
            "missing browser target {suite}"
        );
    }
}

#[test]
fn the_default_branch_seeds_the_rust_pr_cache_only_on_a_miss() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&repo_file(".github/workflows/ci.yml"))
        .expect("ci.yml parses as YAML");
    let triggers = &workflow["on"];
    assert_eq!(triggers["push"]["branches"][0].as_str(), Some("main"));
    assert!(triggers["push"]["paths"]
        .as_sequence()
        .unwrap()
        .iter()
        .any(|path| path.as_str() == Some("**/Cargo.lock")));
    assert!(triggers
        .as_mapping()
        .unwrap()
        .contains_key(serde_yaml::Value::from("workflow_dispatch")));
    let rust = &workflow["jobs"]["rust"];
    assert_eq!(
        rust["if"].as_str(),
        Some("github.event_name == 'pull_request' || github.ref == 'refs/heads/main'")
    );
    let steps = rust["steps"].as_sequence().unwrap();
    let cache = steps
        .iter()
        .position(|step| step["id"].as_str() == Some("rust-cache"))
        .expect("seed and PRs restore through the same cache action");
    let seed = steps
        .iter()
        .position(|step| step["name"].as_str() == Some("seed the default branch cache on a miss"))
        .expect("the seed compiles the cached dependencies");
    assert!(cache < seed);
    assert_eq!(
        steps[seed]["if"].as_str(),
        Some("github.event_name != 'pull_request' && steps.rust-cache.outputs.cache-hit != 'true'")
    );
    let seed_script = steps[seed]["run"].as_str().unwrap();
    assert!(seed_script.contains("cargo llvm-cov show-env"));
    assert!(seed_script.contains("cargo nextest run --locked --workspace --no-run"));
}

#[test]
fn pull_request_ci_requires_the_parallel_browser_gate_and_retains_its_report() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&repo_file(".github/workflows/ci.yml"))
        .expect("ci.yml parses as YAML");
    let jobs = &workflow["jobs"];
    // The required `ci` check collects the parallel jobs.
    let needs: Vec<&str> = jobs["ci"]["needs"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(serde_yaml::Value::as_str)
        .collect();
    assert_eq!(needs, ["source-policy", "licenses", "browser-gate", "rust"]);
    assert!(jobs["rust"]["needs"].is_null());
    assert!(jobs["browser-gate"]["needs"].is_null());
    assert_eq!(
        jobs["ci"]["if"].as_str(),
        Some("${{ !cancelled() && github.event_name == 'pull_request' }}")
    );
    let required_step = &jobs["ci"]["steps"][0];
    assert_eq!(
        required_step["env"]["SOURCE_POLICY_RESULT"].as_str(),
        Some("${{ needs.source-policy.result }}")
    );
    assert_eq!(
        required_step["env"]["LICENSES_RESULT"].as_str(),
        Some("${{ needs.licenses.result }}")
    );
    assert_eq!(
        required_step["env"]["BROWSER_GATE_RESULT"].as_str(),
        Some("${{ needs.browser-gate.result }}")
    );
    assert_eq!(
        required_step["env"]["RUST_RESULT"].as_str(),
        Some("${{ needs.rust.result }}")
    );
    let required_script = required_step["run"].as_str().unwrap();
    let results = ["success", "failure", "cancelled", "skipped"];
    for gate in results {
        for rust in results {
            let output = Command::new("bash")
                .args(["-c", required_script])
                .env("SOURCE_POLICY_RESULT", "success")
                .env("LICENSES_RESULT", "success")
                .env("BROWSER_GATE_RESULT", gate)
                .env("RUST_RESULT", rust)
                .output()
                .unwrap();
            assert_eq!(
                output.status.success(),
                gate == "success" && rust == "success",
                "browser-gate={gate} rust={rust}"
            );
        }
    }
    for (source_policy, licenses) in [("failure", "success"), ("success", "failure")] {
        let output = Command::new("bash")
            .args(["-c", required_script])
            .env("SOURCE_POLICY_RESULT", source_policy)
            .env("LICENSES_RESULT", licenses)
            .env("BROWSER_GATE_RESULT", "success")
            .env("RUST_RESULT", "success")
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "source-policy={source_policy} licenses={licenses}"
        );
    }

    let gate = &jobs["browser-gate"];
    let steps = gate["steps"].as_sequence().unwrap();
    assert_eq!(steps[0]["with"]["fetch-depth"].as_i64(), Some(2));
    assert_eq!(
        steps[0]["with"]["persist-credentials"].as_bool(),
        Some(false)
    );
    assert!(steps
        .iter()
        .any(|step| step["uses"].as_str() == Some("./.github/actions/setup-native-browser")));
    assert!(steps.iter().any(|step| step["run"]
        .as_str()
        .is_some_and(|run| run.contains("native-browser-integration.sh pull-request"))));
    let artifact = steps.last().unwrap();
    assert!(artifact["if"].as_str().unwrap().contains("always()"));
    let paths = artifact["with"]["path"].as_str().unwrap();
    assert!(paths.contains("target/nextest/ci/junit.xml"));
    assert!(paths.contains("/tmp/navigator-native-browser/*.log"));

    let scope = steps
        .iter()
        .find(|step| step["id"].as_str() == Some("scope"))
        .unwrap();
    let scope_script = scope["run"].as_str().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let fixture = directory.path();
    let output_path = fixture.join("output");
    for (path, browser) in [
        ("portal/src/example.rs", true),
        ("views/i18n/en.toml", true),
        ("server/tests/browser_e2e.rs", true),
        ("server/public/css/site.css", true),
        ("deploy/src/devx/quickstart.rs", true),
        (".github/workflows/ci.yml", true),
        ("store/seeds/sample/Project.yaml", false),
        ("store/postgres/schema.sql", false),
        ("store/src/inbox.rs", false),
        ("Cargo.lock", false),
        ("server/tests/api_reads.rs", false),
        ("portal/src/api.rs", false),
        ("portal/src/attorney_calendars_api.rs", false),
        ("portal/policy/navigator.rego", false),
        ("deploy/src/devx/ship.rs", false),
        ("docs/example.md", false),
        ("", true),
    ] {
        let probe =
            format!("git() {{ printf '%s\\n' \"$SYNTHETIC_CHANGED_PATH\"; }}\n{scope_script}");
        let output = Command::new("bash")
            .args(["-c", &probe])
            .env("SYNTHETIC_CHANGED_PATH", path)
            .env("GITHUB_OUTPUT", &output_path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{path}: {:?}", output.stderr);
        assert_eq!(
            std::fs::read_to_string(&output_path).unwrap(),
            format!("run={browser}\n"),
            "{path}"
        );
        std::fs::remove_file(&output_path).unwrap();
    }
}

/// `gate-cli` has exactly one writer: the release KIND gate on `main`, whose
/// caches every pull request can read. Every other user only reads it, so a
/// pull-request or `kind-ci/**` run never replaces the shared entry.
#[test]
fn only_the_release_gate_on_main_saves_the_gate_cli_cache() {
    let mut writers = Vec::new();
    for file in [
        "ci.yml",
        "deploy.yml",
        "quickstart.yml",
        "forgejo-postgres.yml",
    ] {
        let workflow: serde_yaml::Value =
            serde_yaml::from_str(&repo_file(&format!(".github/workflows/{file}")))
                .expect("workflow parses");
        for (job, body) in workflow["jobs"].as_mapping().unwrap() {
            for step in body["steps"].as_sequence().into_iter().flatten() {
                if step["with"]["shared-key"].as_str() != Some("gate-cli") {
                    continue;
                }
                let save_if = step["with"]["save-if"].as_str().map(str::to_string);
                let save_if = save_if.or_else(|| {
                    step["with"]["save-if"]
                        .as_bool()
                        .map(|flag| flag.to_string())
                });
                if save_if.as_deref() != Some("false") {
                    writers.push((file, job.as_str().unwrap().to_string(), save_if));
                }
            }
        }
    }
    assert_eq!(
        writers,
        [(
            "deploy.yml",
            "integration".to_string(),
            Some("${{ github.ref == 'refs/heads/main' }}".to_string())
        )]
    );
}

#[test]
fn the_browser_gate_refuses_a_failed_control_and_missing_sample_project() {
    let directory = tempfile::tempdir().unwrap();
    let fixture = directory.path();
    let report = fixture.join("junit.xml");
    let log = fixture.join("browser.log");
    std::fs::write(&log, "").unwrap();

    for control_missing in [false, true] {
        let failure = if control_missing {
            "<failure>Closed control missing</failure>"
        } else {
            ""
        };
        std::fs::write(
            &report,
            format!(
                r#"<testsuites>
                    <testsuite name="server::browser_e2e" tests="1">
                        <testcase name="project_views_fit_and_switch_to_closed">{failure}</testcase>
                    </testsuite>
                    <testsuite name="server::accessibility_e2e" tests="1"><testcase/></testsuite>
                    <testsuite name="server::notation_preview_layout" tests="1"><testcase/></testsuite>
                </testsuites>"#
            ),
        )
        .unwrap();
        let output = Command::new("ruby")
            .arg(repo_file_path("scripts/check-browser-results.rb"))
            .arg(&report)
            .arg(&log)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), !control_missing, "{output:?}");
    }

    let helper = repo_file(".github/scripts/native-browser-integration.sh");
    let function = helper
        .split_once("require_sample_projects()")
        .unwrap()
        .1
        .split_once("\nstartup_alive()")
        .unwrap()
        .0;
    let probe = format!("require_sample_projects(){function}\nrequire_sample_projects");
    for code in ["sample-litigation", "sample-transactional", "sample-estate"] {
        let sample = fixture.join(".devx/sample-projects").join(code);
        std::fs::create_dir_all(&sample).unwrap();
        std::fs::write(sample.join("navigator.yaml"), "project: synthetic\n").unwrap();
    }
    let check = || {
        Command::new("bash")
            .args(["-c", &probe])
            .current_dir(fixture)
            .output()
            .unwrap()
    };
    assert!(check().status.success());
    std::fs::remove_file(fixture.join(".devx/sample-projects/sample-estate/navigator.yaml"))
        .unwrap();
    let output = check();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("sample-estate"));
}

#[test]
fn browser_launch_provisions_the_fixture_and_selects_host_or_exact_image() {
    let helper = repo_file(".github/scripts/native-browser-integration.sh");
    let shared = helper
        .split_once("# Same pinned digest and readiness boundary")
        .unwrap()
        .1
        .split_once("# This is the same persisted operation")
        .unwrap()
        .0;
    let trace = r#"
set -Eeuo pipefail
private="$PWD/private"
public="$PWD/public"
base=http://localhost:2000
fixture=synthetic-fixture
cleanup_failed=false
if [ "$mode" = release ]; then
    image_container_id="$(printf '%064d' 1)"
    server_image=neon-server:ci-synthetic
fi
docker() {
    case "$1 $2" in
        'run -d'|'exec synthetic-fixture') return 0 ;;
        'exec -i') grep -qx 'SELECT 1;' ;;
        'port synthetic-fixture') printf '127.0.0.1:25432\n' ;;
        'image inspect')
            test "$3" = "$server_image"
            printf 'sha256:%064d\n' 2
            ;;
        *) return 22 ;;
    esac
}
setsid() { printf 'browser argument: %s\n' "$@"; return "$launch_status"; }
stop_browser() { :; }
redact() { cp "$private/browser.log" "$public/browser.log"; }
ruby() { printf 'checked browser report\n'; }
resources() { :; }
"#;
    let probe = format!("{trace}\n# Same pinned digest and readiness boundary{shared}\nprintf 'reached release continuation\\n'");
    for (mode, launch_status) in [("pull-request", 0), ("release", 0), ("pull-request", 42)] {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["private", "public", "k8s/postgres", "store/postgres"] {
            std::fs::create_dir_all(temp.path().join(folder)).unwrap();
        }
        std::fs::write(
            temp.path().join("k8s/postgres/kustomization.yaml"),
            "newName: example/postgres\ndigest: sha256:fixture\n",
        )
        .unwrap();
        std::fs::write(temp.path().join("store/postgres/schema.sql"), "SELECT 1;\n").unwrap();
        let output = Command::new("bash")
            .args(["-c", &probe])
            .env("mode", mode)
            .env("launch_status", launch_status.to_string())
            .current_dir(temp.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(launch_status),
            "{mode}: {output:?}"
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.contains("NAVIGATOR_TEST_POSTGRES_PORT=25432"),
            "{stdout}"
        );
        assert!(stdout.contains("browser argument: browser-e2e"), "{stdout}");
        assert!(
            stdout.contains("browser argument: http://localhost:2000"),
            "{stdout}"
        );
        assert_eq!(
            stdout.contains("checked browser report"),
            launch_status == 0,
            "{stdout}"
        );
        for (name, value) in [
            ("NAV_BROWSER_IMAGE_CONTAINER", format!("{:064}", 1)),
            ("NAV_BROWSER_IMAGE_ID", format!("sha256:{:064}", 2)),
            (
                "NAV_BROWSER_IMAGE_REPO_ROOT",
                "/tmp/navigator-image-repos".to_owned(),
            ),
        ] {
            assert_eq!(
                stdout.contains(&format!("browser argument: {name}={value}")),
                mode == "release",
                "{stdout}"
            );
        }
        assert_eq!(
            stdout.contains("reached release continuation"),
            mode == "release",
            "{stdout}"
        );
    }
}

/// ONLY THE COMMIT THAT BUMPED THE VERSION PUBLISHES IT.
///
/// An unreleased version stays unreleased while its KIND gate is red, and every
/// merge behind it used to answer "release", rebuilding every image. The
/// decision step runs here against a scratch repository with a stub checker
/// that always answers `publishable=true` for `1.0.1`.
#[test]
fn only_the_bump_commit_publishes_an_unreleased_version() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let script = workflow["jobs"]["release-version"]["steps"]
        .as_sequence()
        .expect("release-version declares steps")
        .iter()
        .find(|step| step["id"].as_str() == Some("version"))
        .and_then(|step| step["run"].as_str())
        .expect("release-version has a version decision script")
        .to_string();

    let scratch = tempfile::tempdir().expect("scratch directory");
    let repo = scratch.path().join("repo");
    let bin = scratch.path().join("bin");
    std::fs::create_dir_all(&repo).expect("repo directory");
    std::fs::create_dir_all(&bin).expect("stub bin directory");
    let stub = bin.join("navigator");
    std::fs::write(
        &stub,
        "#!/bin/sh\nprintf 'tag=1.0.1\\npublishable=true\\nprerelease=false\\n' >> \"$GITHUB_OUTPUT\"\n",
    )
    .expect("write the stub checker");
    let mut permissions = std::fs::metadata(&stub)
        .expect("stub metadata")
        .permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&stub, permissions).expect("make the stub executable");

    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&repo)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?}");
    };
    let commit = |version: &str, note: &str| {
        std::fs::write(
            repo.join("Cargo.toml"),
            format!("[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"{version}\"\n"),
        )
        .expect("write the manifest");
        std::fs::write(repo.join("NOTE"), note).expect("write a change");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", note]);
    };
    let decide = || {
        let output = tempfile::NamedTempFile::new().expect("workflow output file");
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let result = std::process::Command::new("/bin/bash")
            .arg("-c")
            .arg(&script)
            .current_dir(&repo)
            .env("REF_NAME", "main")
            .env("CHECKER_READY", "true")
            .env("DUPLICATE", "false")
            .env("PATH", path)
            .env("GITHUB_OUTPUT", output.path())
            .output()
            .expect("run the version decision");
        assert!(
            result.status.success(),
            "decision script failed: {result:?}"
        );
        std::fs::read_to_string(output.path()).expect("read the decision")
    };

    git(&["init", "-q"]);
    commit("1.0.0", "released");
    commit("1.0.1", "the bump");
    assert!(
        decide().contains("publishable=true\n"),
        "the commit that changes the version is the release"
    );

    commit("1.0.1", "a merge behind a red release");
    let behind = decide();
    assert!(
        behind.contains("publishable=false\n") && !behind.contains("publishable=true"),
        "a merge whose parent already carried the unreleased version must not rebuild it: {behind}"
    );
    assert!(
        behind.contains("tag=1.0.1\n"),
        "the version is still reported: {behind}"
    );
}

#[test]
fn startup_failure_exports_private_safe_logs_even_when_secondary_cleanup_fails() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let status = std::process::Command::new("ruby")
        .arg(root.join(".github/scripts/test-native-browser-cleanup.rb"))
        .arg(root.join(".github/scripts/native-browser-integration.sh"))
        .status()
        .expect("run the owned shell-child cleanup regression");
    assert!(status.success());
}

/// The release tag is created under the GitHub App when it is configured. A
/// release commit bumps the action pins in `.github/workflows/`, and GitHub
/// refuses to create a ref at such a commit for a token without the
/// `workflows` permission, which `GITHUB_TOKEN` can never hold (26.12.8).
#[test]
fn the_release_tag_is_created_under_the_app_token_when_configured() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(&deploy_workflow()).expect("deploy.yml parses as YAML");
    let job = &workflow["jobs"]["release-tag"];
    assert_eq!(
        job["env"]["AUTOMERGE_APP_ID"].as_str(),
        Some("${{ secrets.AUTOMERGE_APP_ID }}"),
        "the App id must be hoisted to job env so a step `if` can read it"
    );
    let steps = job["steps"].as_sequence().expect("release-tag has steps");
    let step = |name: &str| {
        steps
            .iter()
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("release-tag must keep its `{name}` step"))
    };
    assert_eq!(
        step("mint app token")["if"].as_str(),
        Some("env.AUTOMERGE_APP_ID != ''")
    );
    assert_eq!(
        step("create the release tag")["env"]["GH_TOKEN"].as_str(),
        Some("${{ steps.app-token.outputs.token || secrets.GITHUB_TOKEN }}"),
        "the tag must be created under the App token, falling back to GITHUB_TOKEN only \
         when no App is configured"
    );
}
