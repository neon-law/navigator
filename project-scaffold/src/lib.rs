//! The canonical Project repository scaffold, as bytes.
//!
//! One source of truth for the files a newly opened Project's repository
//! carries, so the two writers of that tree can never fork:
//!
//! * the CLI's `navigator project scaffold`, which writes the tree to disk
//!   (`cli/src/projects/repository.rs`'s `emit_scaffold`), and
//! * the server-side repository seeding, which commits the same file set as
//!   a Project repository's first commit through
//!   `ForgeService::initialize_source` (`cloud/src/forge.rs`).
//!
//! The bytes that are fixed for a release — the synced Agent Skills, the
//! root `.gitignore`, the Forgejo gate workflow — are embedded here. The
//! bytes that name the Project and its deployment are rendered from
//! [`ScaffoldSource`] by [`canonical_files`]. The Forgejo-backed seed set —
//! everything the server commits as a Project repository's first commit —
//! is [`forgejo_seed_files`].
//!
//! Callers validate the Project code themselves: the CLI's scaffold refuses
//! an invalid code through `store::projects::is_valid_code`, and the crate
//! stays a leaf below `store`.

pub mod forgejo_release;
pub mod workspace_skills;
pub use workspace_skills::WORKSPACE_SKILLS;

/// The Project manifest every scaffold carries, at the repository root.
pub const PROJECT_MANIFEST: &str = "navigator.yaml";

/// The lifecycle kind of the letter Draft a scaffold seeds.
pub const ONBOARDING: &str = "onboarding";

/// The lifecycle kind of the offboarding letter Draft.
pub const OFFBOARDING: &str = "offboarding";

/// The git-ignored working folders of a Project repository. Document bytes
/// staged for or pulled down by `navigator project sync` live under
/// `/documents/`; each document's pointer is committed under blobs/ and its
/// bytes never are.
pub const ROOT_GITIGNORE: &str = "# Document bytes staged for or pulled down by `navigator project sync`.\n# Each document's pointer is committed under blobs/; its bytes never are.\n/documents/\n\n# Legal files and handoff notes never enter a Project repository.\n*.pdf\n*.docx\n*.local\n\n# Call notes and memos for `navigator project communication create --body-file`.\n# The Communication's body lives in Navigator's store, never in Git.\n/notes/\n\n# Email bodies, drafts, and saved copies of sent mail. Matter facts, never Git.\n/mail/\n\n# Per-machine agent and operating-system state.\n.claude/settings.local.json\n.claude/worktrees/\n# Skill links `navigator sync` scopes to this Project's Firm.\n.claude/skills/\n# Firm rules `navigator sync` scopes to this Project's Firm.\n.claude/rules/\n/AGENTS.override.md\n/.codex/config.toml\n.agents/settings.local.json\n.agents/worktrees/\n.DS_Store\n";

/// Where every published `navigator` release lives: the GitHub Release the
/// CLI's LSP download and `navigator ops forgejo release mirror` read from.
/// Forgejo workflows never reach it; they install from
/// [`FORGEJO_RELEASE_OWNER`]'s package registry on their own server.
pub const RELEASE_DOWNLOAD_BASE: &str = "https://github.com/neon-law/navigator/releases/download";

/// The public Forgejo organization whose generic package `navigator` holds
/// each mirrored release (`<version>/navigator-<version>-linux.tar.gz` and its
/// `.sha256`). A runner's egress allowlist is then the Forgejo origin and the
/// Navigator host, with no GitHub address to track (ENG-1234).
pub const FORGEJO_RELEASE_OWNER: &str = "navigator";

/// The generic package name every mirrored release is published under.
pub const FORGEJO_RELEASE_PACKAGE: &str = "navigator";

/// The CD workflow a Forgejo-backed Project repository carries: on a push to
/// `main` it runs the live document check, reconciles `seeds/`, and posts
/// the main-push notice. The deployment's
/// `NAVIGATOR_FORGEJO_ACTIONS_OIDC_CD_WORKFLOW` names this exact path, and
/// only this workflow on `refs/heads/main` can mint the seed-write session.
pub const FORGEJO_CD_WORKFLOW: &str = ".forgejo/workflows/cd.yml";

/// The gate workflow every Project repository carries. This file and
/// [`FORGEJO_CD_WORKFLOW`] are the repository's whole pipeline. The deployment's `NAVIGATOR_FORGEJO_ACTIONS_OIDC_WORKFLOW`
/// names this exact path: the Forgejo document-token door trusts no other.
pub const FORGEJO_GATE_WORKFLOW: &str = ".forgejo/workflows/gate.yml";

/// The commit-status context [`forgejo_gate_workflow`] posts, which `main`'s
/// branch protection requires: `<workflow name> / <job> (<event>)`.
pub const FORGEJO_REQUIRED_CHECK: &str = "gate / gate (pull_request)";

const PUSH_CHANGES: (&str, &str) = (
    "push-changes",
    include_str!("../skills/push-changes/SKILL.md"),
);

/// The embedded Agent Skills whose procedures use a Project checkout's coordinates.
pub const SYNCED_SKILLS: &[(&str, &str)] = &[
    (
        "stay-in-repo",
        include_str!("../../.agents/skills/stay-in-repo/SKILL.md"),
    ),
    (
        "case-downloader",
        include_str!("../../.agents/skills/case-downloader/SKILL.md"),
    ),
    (
        "project-setup",
        include_str!("../../.agents/skills/project-setup/SKILL.md"),
    ),
    (
        "deadline",
        include_str!("../../.agents/skills/deadline/SKILL.md"),
    ),
    (
        "working-notes",
        include_str!("../../.agents/skills/working-notes/SKILL.md"),
    ),
    (
        "pull-changes",
        include_str!("../../.agents/skills/pull-changes/SKILL.md"),
    ),
    PUSH_CHANGES,
    (
        "push-to-navigator",
        include_str!("../../.agents/skills/push-to-navigator/SKILL.md"),
    ),
    ("save", include_str!("../../.agents/skills/save/SKILL.md")),
    (
        "matter-calendar-events",
        include_str!("../../.agents/skills/matter-calendar-events/SKILL.md"),
    ),
    (
        "integration-fallbacks",
        include_str!("../../.agents/skills/integration-fallbacks/SKILL.md"),
    ),
];

/// What the generated scaffold bytes name: the Project's coordinates and the
/// release version the manifest pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScaffoldSource<'a> {
    /// The immutable Project code; the manifest's `project.name`.
    pub code: &'a str,
    /// The deployment host the manifest pins.
    pub host: &'a str,
    /// The opening lawyer's DRI (email).
    pub lawyer_dri: &'a str,
    /// The client DRI (email).
    pub client_dri: &'a str,
    /// The linked Firm Legal Plan, when the opening Project has one.
    pub legal_plan: Option<&'a str>,
    /// The release version pinned in the manifest, which the Forgejo gate
    /// reads to install the matching release.
    pub version: &'a str,
}

/// The forge-agnostic scaffold files: the root `README.md`, the root
/// `.gitignore`, the Project manifest, and the onboarding letter Draft
/// placeholder. The synced Agent Skills are [`synced_skill_files`]; the
/// Forgejo gate is [`forgejo_gate_workflow`].
///
/// Repository-relative paths paired with exact bytes.
#[must_use]
pub fn canonical_files(source: &ScaffoldSource) -> Vec<(String, String)> {
    let (draft, stub) = scaffold_draft(ONBOARDING);
    vec![
        (
            "README.md".to_string(),
            format!(
                "# Project repository\n\nNavigator Project `{}`.\n",
                source.code
            ),
        ),
        (".gitignore".to_string(), ROOT_GITIGNORE.to_string()),
        (PROJECT_MANIFEST.to_string(), navigator_manifest(source)),
        (draft, stub),
    ]
}

/// The Project manifest's exact bytes for `source`: the release version plus
/// the Project coordinates provisioning recorded.
#[must_use]
pub fn navigator_manifest(source: &ScaffoldSource) -> String {
    let mut manifest = format!(
        "version: {}\nproject:\n  host: {}\n  name: {}\n  lawyer_dri: {}\n  client_dri: {}\n  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
        source.version, source.host, source.code, source.lawyer_dri, source.client_dri
    );
    if let Some(name) = source.legal_plan {
        use std::fmt::Write as _;
        let _ = writeln!(manifest, "  legal_plan: {}", serde_json::Value::from(name));
    }
    manifest
}

/// The synced Agent Skills: `.agents/skills/<name>/SKILL.md` paired with the
/// canonical copy [`SYNCED_SKILLS`] embeds.
#[must_use]
pub fn synced_skill_files() -> Vec<(String, String)> {
    SYNCED_SKILLS
        .iter()
        .map(|(name, contents)| {
            (
                format!(".agents/skills/{name}/SKILL.md"),
                (*contents).to_string(),
            )
        })
        .collect()
}

/// The shared check-out step of every generated Forgejo job: fetch exactly
/// `forgejo.sha` from the job's own server with the job's own token.
fn forgejo_checkout_step(name: &str) -> String {
    format!(
        r#"      - name: {name}
        env:
          GIT_CONFIG_COUNT: "1"
          GIT_CONFIG_KEY_0: http.extraHeader
          GIT_CONFIG_VALUE_0: "Authorization: token ${{{{ forgejo.token }}}}"
          SERVER_URL: ${{{{ forgejo.server_url }}}}
          REPOSITORY: ${{{{ forgejo.repository }}}}
          REF: ${{{{ forgejo.ref }}}}
        run: |
          set -eu
          git init --quiet .
          git fetch --quiet --depth 1 "${{SERVER_URL%/}}/${{REPOSITORY}}.git" "${{REF}}"
          git checkout --quiet --force --detach FETCH_HEAD
          git clean --quiet -ffdx
"#
    )
}

/// The shared install step: read the exact release `navigator.yaml` pins and
/// install it from [`FORGEJO_RELEASE_OWNER`]'s generic package on the job's
/// own Forgejo server, verifying its SHA-256. A release the registry does not
/// hold yet fails with the one command that mirrors it.
fn forgejo_install_step() -> String {
    format!(
        r#"      - name: install the pinned navigator release
        id: install
        env:
          SERVER_URL: ${{{{ forgejo.server_url }}}}
        run: |
          set -eu
          version="$(sed -n 's/^version:[[:space:]]*//p' navigator.yaml | head -n 1 | tr -d "\"' \r")"
          if ! printf '%s\n' "${{version}}" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$'; then
            echo "::error::navigator.yaml version must be an exact release tag, not '${{version}}'."
            exit 1
          fi
          if [ "$(uname -s)" != Linux ]; then
            echo "::error::unsupported runner OS $(uname -s); Forgejo runners are Linux"
            exit 1
          fi
          asset="navigator-${{version}}-linux.tar.gz"
          release="${{SERVER_URL%/}}/api/packages/{FORGEJO_RELEASE_OWNER}/generic/{FORGEJO_RELEASE_PACKAGE}/${{version}}"
          bin="$(mktemp -d)"
          cd "${{bin}}"
          for file in "${{asset}}" "${{asset}}.sha256"; do
            if command -v curl >/dev/null 2>&1; then
              fetched=curl; curl -fsSL -o "${{file}}" "${{release}}/${{file}}" || fetched=
            else
              fetched=wget; wget -q -O "${{file}}" "${{release}}/${{file}}" || fetched=
            fi
            if [ -z "${{fetched}}" ]; then
              echo "::error::release ${{version}} is not mirrored on this Forgejo; run navigator ops forgejo release mirror --version ${{version}}"
              exit 1
            fi
          done
          if command -v sha256sum >/dev/null 2>&1; then
            sha256sum -c "${{asset}}.sha256"
          else
            shasum -a 256 -c "${{asset}}.sha256"
          fi
          tar -xzf "${{asset}}" navigator
          chmod 0755 navigator
          echo "${{bin}}" >> "${{FORGEJO_PATH}}"
"#
    )
}

/// The Forgejo gate: on every pull request, check out its head, install the
/// `navigator` release `navigator.yaml` pins, run
/// `navigator project gate --ci`, and dry-run `seeds/` against the live
/// Project. `enable-openid-connect` makes the runner export
/// `ACTIONS_ID_TOKEN_REQUEST_*`; the CLI requests a token audienced to the
/// manifest's host and exchanges it at `/auth/ci/forgejo/document-token`
/// (the gate) or `/auth/ci/forgejo/seed-token` (the seed dry-run, which the
/// deployment holds to dry-run for a pull request).
///
/// Every step is plain shell, so the workflow needs no action repository the
/// Forgejo installation would have to mirror. The binary installs outside the
/// checkout, where the gate's closed root list would refuse it.
#[must_use]
pub fn forgejo_gate_workflow() -> String {
    format!(
        r"# Generated by `navigator project scaffold`; `navigator project repository
# sync-skills` restores it. Posts the required check `{FORGEJO_REQUIRED_CHECK}`.
name: gate

on:
  pull_request:

jobs:
  gate:
    runs-on: self-hosted
    enable-openid-connect: true
    steps:
{checkout}{install}      - name: navigator site import --dry-run
        run: navigator site import --dry-run --ci
      - name: navigator project gate
        run: navigator project gate --ci
",
        checkout = forgejo_checkout_step("check out the event ref"),
        install = forgejo_install_step(),
    )
}

/// The Forgejo CD workflow: on a push to `main` (or a dispatch on `main`),
/// the same main-only work GitHub's `project-gate.yml` runs — the live
/// document check, live `seeds/` reconciliation (never `--overwrite`), and
/// the Project's private main-push notice — in one job, so a merge waits for
/// one disposable runner rather than two in sequence. The seeds step runs
/// even when the document check fails, and the notice runs whatever both
/// did and reports their combined outcome; neither waits on a fresh runner.
/// `continue-on-error` sits on the notify step only, so a refused notice (a
/// Project with no Slack channel) never turns `cd` red, while a failed check
/// or import still does.
#[must_use]
pub fn forgejo_cd_workflow() -> String {
    format!(
        r#"# Generated by `navigator project scaffold`; `navigator project repository
# sync-skills` restores it. The deployment trusts only this path to write seeds.
name: cd

on:
  push:
    branches: [main]
  workflow_dispatch:

jobs:
  cd:
    runs-on: self-hosted
    enable-openid-connect: true
    steps:
{checkout}{install}      - name: navigator project gate --check
        id: documents
        run: navigator project gate --check --ci
      - name: navigator site import
        id: seeds
        if: ${{{{ always() && steps.install.outcome == 'success' }}}}
        run: navigator site import --ci
      - name: navigator project drive-export
        id: drive
        if: ${{{{ always() && steps.documents.outcome == 'success' }}}}
        run: navigator project drive-export --ci
      - name: notify the Project channel of this push
        if: ${{{{ always() && steps.install.outcome == 'success' }}}}
        continue-on-error: true
        env:
          GATE: ${{{{ (steps.documents.outcome == 'success' && steps.seeds.outcome == 'success' && steps.drive.outcome == 'success') && 'pass' || 'fail' }}}}
          NAVIGATOR_FORGEJO_ACTIONS_TOKEN: ${{{{ forgejo.token }}}}
        run: navigator project notify-main-push --ci --gate "${{GATE}}"
"#,
        checkout = forgejo_checkout_step("check out main"),
        install = forgejo_install_step(),
    )
}

/// Everything the server commits as a Project repository's first commit:
/// [`canonical_files`], the synced Agent Skills, and the byte-exact
/// [`FORGEJO_GATE_WORKFLOW`] and [`FORGEJO_CD_WORKFLOW`]. The CLI's scaffold
/// emits these same bytes plus `AGENTS.md` and `.claude/settings.json`; a
/// test in the CLI crate asserts the seed set is byte-identical to that output.
#[must_use]
pub fn forgejo_seed_files(source: &ScaffoldSource) -> Vec<(String, String)> {
    canonical_files(source)
        .into_iter()
        .chain(synced_skill_files())
        .chain(forgejo_workflow_files())
        .collect()
}

/// The two machine-owned Forgejo workflows, path paired with exact bytes.
/// `.forgejo/` holds these and nothing else.
#[must_use]
pub fn forgejo_workflow_files() -> Vec<(String, String)> {
    vec![
        (FORGEJO_GATE_WORKFLOW.to_string(), forgejo_gate_workflow()),
        (FORGEJO_CD_WORKFLOW.to_string(), forgejo_cd_workflow()),
    ]
}

/// The stable digest binding a canonical file set to the commit that first
/// carries it: SHA-256 over each repository-relative path and its exact
/// bytes, taken in path order, each length-prefixed so no boundary between
/// a path and a body is ever ambiguous. The server seeds a Project
/// repository through `ForgeService::initialize_source` with this digest in
/// its `Source-Tree:` commit trailer; a retry that finds the same digest at
/// the repository's head writes nothing. The value must therefore depend on
/// the set and nothing else — not the caller, not the order, not the
/// platform.
#[must_use]
pub fn source_tree_digest(files: &[(String, String)]) -> String {
    use sha2::Digest;
    use std::fmt::Write as _;
    let mut ordered: Vec<(&String, &String)> =
        files.iter().map(|(path, body)| (path, body)).collect();
    ordered.sort_by_key(|(path, _)| *path);
    let mut hasher = sha2::Sha256::new();
    for (path, body) in ordered {
        hasher.update(u64::try_from(path.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update(u64::try_from(body.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(body.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// The repository-relative path and stub bytes of `kind`'s letter Draft, as
/// `repository scaffold` writes it into a new Project repository.
#[must_use]
pub fn scaffold_draft(kind: &str) -> (String, String) {
    (
        format!(
            "{}/{}.md",
            rules::project_blueprints::BlueprintDirectory::Drafts.as_str(),
            template_code(kind)
        ),
        template_stub(kind),
    )
}

/// The published letter template name `kind`'s Draft opens a Notation from.
#[must_use]
pub fn template_code(kind: &str) -> &str {
    match kind {
        ONBOARDING => "onboarding__letter",
        OFFBOARDING => "offboarding__letter",
        _ => kind,
    }
}

/// The placeholder letter a lifecycle command writes before the lawyer
/// drafts it. Opening a notation from these bytes is refused.
#[must_use]
pub fn template_stub(kind: &str) -> String {
    template_stub_with_options(kind, true, true)
}

/// Recognize an untouched onboarding Draft across scaffold versions.
#[must_use]
pub fn is_generated_onboarding_stub(contents: &str) -> bool {
    contents == template_stub(ONBOARDING)
        || [true, false]
            .into_iter()
            .any(|client_dri| contents == template_stub_with_options(ONBOARDING, client_dri, false))
}

fn template_stub_with_options(kind: &str, client_dri: bool, bind_technology: bool) -> String {
    let title = if kind == ONBOARDING {
        "Onboarding letter"
    } else {
        "Offboarding letter"
    };
    let placeholder = template_placeholder(kind);
    let (address, signer_name) = if kind == ONBOARDING && client_dri {
        (
            "{{client_dri}}\\\n{{client_dri.email}}\n\nDear {{client_dri}},\n\n",
            "{{client_dri}}\n\n",
        )
    } else {
        ("", "")
    };
    let (technology_binding, technology_clause) = if bind_technology {
        (
            "  technology:\n    source: engagement_technology@1\n    inputs:\n      law: jurisdiction__governing_law\n",
            "## Confidentiality and technology\n\n{{> technology}}\n\n",
        )
    } else {
        ("", "")
    };
    let (clauses, placement, firm_signature, client_signature) = if kind == ONBOARDING {
        (
            format!("questionnaire:\n  BEGIN:\n    _: jurisdiction__governing_law\n  jurisdiction__governing_law:\n    _: jurisdiction__arbitration_seat\n  jurisdiction__arbitration_seat:\n    _: END\nclauses:\n  conflicts:\n    source: engagement_conflicts@1\n  arbitration:\n    source: engagement_arbitration@1\n    inputs:\n      law: jurisdiction__governing_law\n      seat: jurisdiction__arbitration_seat\n{technology_binding}workflow:\n  BEGIN:\n    created: lawyer_review\n  lawyer_review:\n    approved: generate_pdf__engagement_pdf\n  generate_pdf__engagement_pdf:\n    pdf_persisted: sent_for_signature__pending\n  sent_for_signature__pending:\n    signature_received: END\n    signature_declined: END\n"),
            format!("{technology_clause}## Conflicts\n\n{{{{> conflicts}}}}\n\n{{{{> arbitration}}}}\n\n"),
            // The Firm countersigns and the client signs the engagement
            // through the Firm's DocuSign (N136); without the client block
            // the envelope's only signer is the Firm.
            "\nBy: {{firm.signature}}\\\nDate: {{firm.date}}\n\n",
            "By: {{client.signature}}\\\nDate: {{client.date}}\n",
        )
    } else {
        (String::new(), String::new(), "", "")
    };
    format!(
        "---\nkind: {kind}\ntitle: {title}\nrespondent_type: person_and_entity\nconfidential: true\n{clauses}---\n\n{address}{placement}{placeholder}\n{firm_signature}{signer_name}{client_signature}"
    )
}

/// The inline hint telling the lawyer to draft the letter before rerunning
/// the lifecycle command. Also the placeholder marker `is_unedited_stub`
/// matches against.
#[must_use]
pub fn template_placeholder(kind: &str) -> String {
    let command = if kind == ONBOARDING {
        "onboard"
    } else {
        "offboard"
    };
    format!("Draft this letter before running `navigator project {command}` again.")
}

/// Whether this letter still contains the scaffold instructions.
#[must_use]
pub fn is_unedited_stub(contents: &str) -> bool {
    let Some((_, body)) = rules::frontmatter::split(contents) else {
        return false;
    };
    [ONBOARDING, OFFBOARDING].iter().any(|kind| {
        let placeholder = template_placeholder(kind);
        body.lines().any(|line| line.trim() == placeholder)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn source() -> ScaffoldSource<'static> {
        ScaffoldSource {
            code: "matter-one",
            host: "www.neonlaw.com",
            lawyer_dri: "lawyer@example.com",
            client_dri: "client@example.com",
            legal_plan: None,
            version: "26.10.29",
        }
    }

    #[test]
    fn canonical_files_carry_the_project_coordinates() {
        let files = canonical_files(&source());
        let read = |relative: &str| match files.iter().find(|(path, _)| path == relative) {
            Some((_, contents)) => contents.clone(),
            None => panic!("{relative} missing"),
        };
        assert_eq!(
            read("README.md"),
            "# Project repository\n\nNavigator Project `matter-one`.\n"
        );
        assert_eq!(read(".gitignore"), ROOT_GITIGNORE);
        let manifest = read(PROJECT_MANIFEST);
        let parsed: serde_yaml::Value = serde_yaml::from_str(&manifest).unwrap();
        assert_eq!(parsed["version"].as_str(), Some("26.10.29"));
        assert_eq!(parsed["project"]["host"].as_str(), Some("www.neonlaw.com"));
        assert_eq!(parsed["project"]["name"].as_str(), Some("matter-one"));
        assert_eq!(
            parsed["project"]["lawyer_dri"].as_str(),
            Some("lawyer@example.com")
        );
        assert_eq!(
            parsed["project"]["client_dri"].as_str(),
            Some("client@example.com")
        );
        // The Draft placeholder is exactly the unedited stub lifecycle
        // commands recognize.
        assert_eq!(
            read("drafts/onboarding__letter.md"),
            template_stub(ONBOARDING)
        );
    }

    #[test]
    fn a_linked_legal_plan_is_quoted_in_the_manifest() {
        let source = ScaffoldSource {
            legal_plan: Some("Example #1: Consult"),
            ..source()
        };
        let manifest = navigator_manifest(&source);
        let parsed: serde_yaml::Value = serde_yaml::from_str(&manifest).unwrap();
        assert_eq!(
            parsed["project"]["legal_plan"].as_str(),
            Some("Example #1: Consult"),
        );
    }

    #[test]
    fn the_digest_depends_on_the_set_and_not_its_order() {
        let files = vec![
            ("b.md".to_string(), "second".to_string()),
            ("a.md".to_string(), "first".to_string()),
        ];
        let mut reordered = files.clone();
        reordered.reverse();
        assert_eq!(
            source_tree_digest(&files),
            source_tree_digest(&reordered),
            "the same set in a different order is the same source tree"
        );
    }

    #[test]
    fn a_changed_body_or_path_changes_the_digest() {
        let files = vec![("a.md".to_string(), "first".to_string())];
        let mut body_changed = files.clone();
        body_changed[0].1.push_str(" altered");
        assert_ne!(
            source_tree_digest(&files),
            source_tree_digest(&body_changed)
        );

        let mut path_changed = files.clone();
        path_changed[0].0 = "b.md".to_string();
        assert_ne!(
            source_tree_digest(&files),
            source_tree_digest(&path_changed)
        );
    }

    #[test]
    fn paths_are_unique_and_repository_relative() {
        let files = forgejo_seed_files(&source());
        let paths: BTreeSet<&String> = files.iter().map(|(path, _)| path).collect();
        assert_eq!(paths.len(), files.len(), "no duplicate paths: {paths:?}");
        assert!(paths.iter().all(|path| !path.starts_with('/')));
    }

    #[test]
    fn the_seed_set_is_canonical_plus_skills_plus_both_workflows() {
        let source = source();
        let seeded = forgejo_seed_files(&source);
        let mut expected = canonical_files(&source);
        expected.extend(synced_skill_files());
        expected.push((FORGEJO_GATE_WORKFLOW.to_string(), forgejo_gate_workflow()));
        expected.push((FORGEJO_CD_WORKFLOW.to_string(), forgejo_cd_workflow()));
        assert_eq!(seeded, expected);
    }

    #[test]
    fn every_synced_skill_is_a_canonical_copy_under_agents_skills() {
        for (relative, contents) in synced_skill_files() {
            assert!(relative.starts_with(".agents/skills/"), "{relative}");
            assert!(relative.ends_with("/SKILL.md"), "{relative}");
            assert!(contents.contains("name:"), "{relative}");
        }
        assert_eq!(synced_skill_files().len(), SYNCED_SKILLS.len());
    }

    #[test]
    fn the_gate_workflow_posts_the_required_check_with_plain_shell() {
        let workflow = forgejo_gate_workflow();
        let parsed: serde_yaml::Value = serde_yaml::from_str(&workflow).unwrap();
        assert_eq!(parsed["name"].as_str(), Some("gate"));
        assert!(parsed["on"].get("pull_request").is_some());
        assert!(parsed["on"].get("push").is_none());
        assert!(workflow.contains(FORGEJO_REQUIRED_CHECK));
        // Rendered, not templated: no Rust format braces survive.
        assert!(!workflow.contains("{{{"), "{workflow}");
        let steps = parsed["jobs"]["gate"]["steps"].as_sequence().unwrap();
        assert!(steps.iter().all(|step| step["uses"].is_null()));
        assert_eq!(
            steps.last().unwrap()["run"].as_str(),
            Some("navigator project gate --ci")
        );
    }

    /// ENG-1234: a Forgejo job installs from its own server's package
    /// registry, so its egress never needs a GitHub address.
    #[test]
    fn forgejo_workflows_install_from_the_forgejo_package_registry_only() {
        for (path, workflow) in forgejo_workflow_files() {
            assert!(!workflow.contains("github.com"), "{path}");
            assert!(
                workflow.contains(
                    "${SERVER_URL%/}/api/packages/navigator/generic/navigator/${version}"
                ),
                "{path}"
            );
            assert!(!workflow.contains("{{{"), "{path}");
        }
    }

    /// One job, so a merge waits for one disposable runner: the seeds step
    /// still runs after a failed document check, and the notice runs last
    /// and reports their combined outcome without turning `cd` red.
    #[test]
    fn the_cd_workflow_runs_on_main_in_one_job_and_reports_every_step() {
        let workflow = forgejo_cd_workflow();
        let parsed: serde_yaml::Value = serde_yaml::from_str(&workflow).unwrap();
        assert_eq!(parsed["name"].as_str(), Some("cd"));
        assert_eq!(parsed["on"]["push"]["branches"][0].as_str(), Some("main"));
        assert!(parsed["on"]["pull_request"].is_null());
        let jobs = parsed["jobs"].as_mapping().unwrap();
        assert_eq!(jobs.len(), 1, "{workflow}");
        let job = &parsed["jobs"]["cd"];
        assert_eq!(job["enable-openid-connect"].as_bool(), Some(true));
        assert!(job["continue-on-error"].is_null());
        let steps = job["steps"].as_sequence().unwrap();
        let step = |id: &str| {
            steps
                .iter()
                .find(|step| step["id"].as_str() == Some(id))
                .unwrap_or_else(|| panic!("no step {id}"))
        };
        assert_eq!(
            step("documents")["run"].as_str(),
            Some("navigator project gate --check --ci")
        );
        assert_eq!(
            step("seeds")["run"].as_str(),
            Some("navigator site import --ci")
        );
        assert_eq!(
            step("drive")["run"].as_str(),
            Some("navigator project drive-export --ci")
        );
        // A tree that failed its document check is not exported.
        assert_eq!(
            step("drive")["if"].as_str(),
            Some("${{ always() && steps.documents.outcome == 'success' }}")
        );
        let after_install = "${{ always() && steps.install.outcome == 'success' }}";
        assert_eq!(step("seeds")["if"].as_str(), Some(after_install));
        let notify = steps.last().unwrap();
        assert!(notify["run"]
            .as_str()
            .unwrap()
            .starts_with("navigator project notify-main-push --ci"));
        assert_eq!(notify["if"].as_str(), Some(after_install));
        assert_eq!(notify["continue-on-error"].as_bool(), Some(true));
        let gate = notify["env"]["GATE"].as_str().unwrap();
        assert!(
            gate.contains("steps.documents.outcome == 'success'"),
            "{gate}"
        );
        assert!(gate.contains("steps.seeds.outcome == 'success'"), "{gate}");
        assert!(gate.contains("steps.drive.outcome == 'success'"), "{gate}");
    }

    /// Every step after the install is one `navigator` line: shell logic a
    /// Project workflow needs belongs in the CLI, where the release pins it.
    #[test]
    fn forgejo_workflow_cli_steps_are_one_navigator_line() {
        for (path, workflow) in forgejo_workflow_files() {
            let parsed: serde_yaml::Value = serde_yaml::from_str(&workflow).unwrap();
            for (_, job) in parsed["jobs"].as_mapping().unwrap() {
                let steps = job["steps"].as_sequence().unwrap();
                let install = steps
                    .iter()
                    .position(|step| step["id"].as_str() == Some("install"))
                    .unwrap_or_else(|| panic!("{path}: no install step"));
                for step in &steps[install + 1..] {
                    let run = step["run"].as_str().unwrap();
                    assert!(
                        run.starts_with("navigator ") && !run.trim_end().contains('\n'),
                        "{path}: {run:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_root_gitignore_refuses_document_bytes_and_lifecycle_email() {
        for refused in ["/documents/", "*.pdf", "*.docx", "*.local", "mail/"] {
            assert!(ROOT_GITIGNORE.contains(refused), "{refused}");
        }
    }

    #[test]
    fn template_codes_map_lifecycle_kinds_to_published_letter_names() {
        assert_eq!(template_code(ONBOARDING), "onboarding__letter");
        assert_eq!(template_code(OFFBOARDING), "offboarding__letter");
        assert_eq!(template_code("engagement__letter"), "engagement__letter");
    }

    #[test]
    fn all_onboarding_defaults_compile_one_shared_conflicts_clause() {
        let scaffold = template_stub(ONBOARDING);
        let templates = [
            scaffold.as_str(),
            include_str!("../../templates/notations/neon_law/onboarding__letter.md"),
            include_str!("../../templates/notations/neon_law/firm/onboarding__arag.md"),
            include_str!("../../templates/notations/neon_law/firm/onboarding__legalease.md"),
        ];
        for template in templates {
            let compiled = rules::clauses::compile(template).expect("onboarding compiles");
            assert!(compiled.contains("source: engagement_conflicts@1"));
            assert_eq!(
                compiled
                    .matches("The Firm checks for conflicts of interest.")
                    .count(),
                1
            );
            assert!(compiled.contains("confirmed in writing, before proceeding"));
        }
    }

    #[test]
    fn onboarding_scaffold_compiles_its_pinned_technology_clause() {
        let scaffold = template_stub(ONBOARDING);
        let compiled = rules::clauses::compile(&scaffold).expect("onboarding compiles");
        assert!(compiled.contains("source: engagement_arbitration@1"));
        assert!(compiled.contains("source: engagement_technology@1"));
        assert!(compiled.contains("A lawyer reviews what"));
        for client_dri in [true, false] {
            let earlier_stub = template_stub_with_options(ONBOARDING, client_dri, false);
            assert!(is_generated_onboarding_stub(&earlier_stub));
        }
        assert!(!is_generated_onboarding_stub(&format!("{scaffold}edited")));
    }

    #[test]
    fn the_offboarding_stub_binds_no_arbitration_clause() {
        let onboarding = template_stub(ONBOARDING);
        let offboarding = template_stub(OFFBOARDING);
        assert!(onboarding.contains("engagement_arbitration@1"));
        assert!(onboarding.contains("kind: onboarding\n"));
        assert!(!offboarding.contains("clauses:"));
        assert!(offboarding.contains("kind: offboarding\n"));
        assert!(offboarding.contains("`navigator project offboard`"));
    }

    #[test]
    fn the_onboarding_stub_collects_the_clients_signature() {
        let onboarding = template_stub(ONBOARDING);
        assert_eq!(rules::onboarding_client_signature_gap(&onboarding), None);
        for block in [
            "By: {{firm.signature}}\\\nDate: {{firm.date}}\n",
            "By: {{client.signature}}\\\nDate: {{client.date}}\n",
            "    signature_received: END\n    signature_declined: END\n",
        ] {
            assert!(onboarding.contains(block), "{block:?} missing");
        }
        assert!(is_unedited_stub(&onboarding));
        assert!(!is_unedited_stub("A letter with no frontmatter.\n"));
    }
}
