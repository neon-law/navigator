//! Reconciliation for repository-side GitHub policy.
//!
//! `navigator github setup [repository]` keeps the merge gate reviewable in Rust
//! instead of in GitHub's settings UI, and it governs every repository the Firm
//! administers rather than a hard-coded pair. The target comes from the
//! argument, else `GITHUB_REPOSITORY`, else the checkout's `origin` remote.
//!
//! # The boundary is a host and an admitted set of organizations
//!
//! A host alone is not a boundary on a public forge: a host check there admits
//! any repository on GitHub whose checkout happens to be the working directory.
//! The organization set closes that. It includes the source organizations —
//! `neon-law` and the former `neon-law-source-code` — plus the deployment's own
//! [`cloud::workspace::NAVIGATOR_GITHUB_ORG`] when configured. The source
//! organizations come from checked-in slugs, never a caller-supplied list.
//!
//! The host defaults to the public forge, and that is the common case:
//! [`cloud::workspace::DEFAULT_GIT_HOST`] is where Navigator lives, so a fresh
//! clone, a laptop, or a CI job that sourced no deployment config can run this
//! command. A governance write aimed at a host nobody chose is caught by the
//! organization half.
//!
//! Policy is explicit and forks by organization, narrowed by live visibility:
//! see [`policy_for`] and [`posture_for_live_visibility`].

use std::collections::HashMap;
use std::env;
use std::fmt;
use std::process::Command;

use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use reqwest::header;
use serde::{Deserialize, Serialize};

// Aliased: `reconcile` already binds a local `repository: Repository` for the
// live `GET /repos/{owner}/{repo}` response, and a second name in the same
// scope reading identically but meaning something else invites exactly the
// mistake this avoids.
pub(crate) use crate::host::{split_remote, REQUIRED_CHECK};
use crate::projects::repository as project_repository;

mod deploy_environments;

/// The host and organization set this command may write governance to.
///
/// This is the whole authorization boundary. `navigator github setup` takes neither
/// half from the caller: it derives the repository, the organization, and the
/// API base from configuration and from a remote that must fall inside the
/// set, so an incidental checkout of somebody else's repository cannot become
/// a write target by being the current directory.
#[derive(Debug)]
struct GovernedForge {
    /// The forge host, from [`cloud::workspace::WorkspaceConfig`].
    host: String,
    /// The organizations whose repositories this run may reconcile.
    ///
    /// The source organizations, plus the deployment's own organization when
    /// configured. Never a list from the caller.
    organizations: Vec<String>,
}

impl GovernedForge {
    /// Resolve the host and organization set from configuration.
    ///
    /// A process that operates **no deployment** is the ordinary case here — a
    /// fresh clone, a laptop, a CI job reconciling the source repositories — and
    /// it governs both source organizations on the default host. A process
    /// operating a **misconfigured** deployment is not the same thing and does
    /// not fall back: the error names the key, because silently governing only
    /// the source organizations would look like success while doing less than
    /// asked.
    ///
    /// # Errors
    ///
    /// When a deployment is named but its coordinates do not resolve.
    fn from_lookup<F: Fn(&str) -> Option<String>>(get: F) -> Result<Self> {
        match cloud::workspace::WorkspaceConfig::from_lookup(get) {
            Ok(config) => {
                let mut organizations = source_organizations();
                if !organizations
                    .iter()
                    .any(|org| org.eq_ignore_ascii_case(&config.organization))
                {
                    organizations.push(config.organization);
                }
                Ok(Self {
                    host: config.host,
                    organizations,
                })
            }
            Err(cloud::workspace::WorkspaceConfigError::MissingDeployment) => Ok(Self {
                host: cloud::workspace::DEFAULT_GIT_HOST.to_string(),
                organizations: source_organizations(),
            }),
            Err(other) => Err(anyhow!(
                "resolve the host and organizations `navigator github setup` governs: {other}"
            )),
        }
    }

    /// The REST base for this host.
    ///
    /// Composed rather than spelled, so the API base and the boundary cannot
    /// disagree: a run reconciling a repository on one host can only ever talk
    /// to that host's API.
    fn api_base(&self) -> String {
        format!("https://api.{}", self.host)
    }

    /// Whether an `owner/name` slug falls inside the pair's organizations.
    fn admits(&self, slug: &str) -> bool {
        let owner = slug.split('/').next().unwrap_or_default();
        self.organizations
            .iter()
            .any(|org| org.eq_ignore_ascii_case(owner))
    }

    /// The refusal, spelling both halves so an operator can see which one they
    /// are outside.
    fn refuse(&self, what: &str, slug: &str) -> anyhow::Error {
        anyhow!(
            "{what} names {slug}, which is in none of the organizations `navigator github setup` \
             governs on {}: {}",
            self.host,
            self.organizations.join(", ")
        )
    }
}

/// The one repository carrying more than [`COMMON_POLICY`].
const NAVIGATOR_SLUG: &str = "neon-law/navigator";

/// The organization Navigator lived in before it moved to `neon-law`.
///
/// It now holds only `navigator-ux`, which is published, so it keeps the public
/// default. Any repository there that is still private is held to its live
/// visibility by [`posture_for_live_visibility`], never published by this run.
const FORMER_SOURCE_ORGANIZATION: &str = "neon-law-source-code";

fn source_organizations() -> Vec<String> {
    public_organizations()
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// The organizations whose repositories default to public.
fn public_organizations() -> [&'static str; 2] {
    [public_organization(), FORMER_SOURCE_ORGANIZATION]
}

/// The organization Navigator itself lives in, and the one organization
/// admissible on every run.
///
/// Derived from [`NAVIGATOR_SLUG`] rather than written twice: Navigator's own
/// public URL is a source constant, so the organization holding it cannot
/// disagree with the slug naming it.
fn public_organization() -> &'static str {
    NAVIGATOR_SLUG
        .split('/')
        .next()
        .expect("NAVIGATOR_SLUG is an owner/name slug")
}

/// The Homebrew tap, the one administered repository outside the merge gate.
///
/// See [`TAP_POLICY`] for why a publication surface cannot carry one.
const TAP_SLUG: &str = "neon-law/homebrew-navigator";

const REPOSITORY_ENV: &str = "GITHUB_REPOSITORY";
const API_BASE_ENV: &str = "NAVIGATOR_GITHUB_API_BASE";
const TOKEN_ENV: &str = "GITHUB_TOKEN";
const USER_AGENT: &str = concat!("neon-law-navigator/", env!("CARGO_PKG_VERSION"));
const API_VERSION: &str = "2022-11-28";
const BRANCH_RULESET_NAME: &str = "production";

const TAG_RULESET_NAME: &str = "release-tags";
const REVIEW_RULESET_NAME: &str = "production-review";
const LABEL_COLOR: &str = "6f42c1";
const DEFAULT_CODEOWNERS: &str = "* @shicholas\n";

/// Environment key naming the deploy repository — the checkout holding one
/// deployment's `deployments/` tree — as `owner/name`, exactly the slug
/// [`RepositoryTarget`] resolves to.
///
/// Read from configuration rather than hard-coded, the same reason
/// `.github/workflows/deploy.yml` carries its own checkout as the `DEPLOY_REPO`
/// Actions variable rather than a literal (see
/// `devx::deployments::the_ship_handoff_takes_the_deploy_repository_from_configuration`):
/// this repository does not name which checkout, on which host, under which
/// organization, holds any deployment's tree. Optional, because a run that
/// never targets a deploy repository — Navigator's own CI, a Project
/// repository's own gate — has nothing to name here.
const DEPLOY_REPOSITORY_ENV: &str = "NAVIGATOR_GITHUB_DEPLOY_REPO";

/// Whether `slug` is the deploy repository named by [`DEPLOY_REPOSITORY_ENV`].
///
/// A deploy repository carries `ci.yml`/`ship.yml`, not the Project shape
/// [`workflow_template_scope`] verifies with `navigator.yaml` — so it must be
/// excluded before that verification runs, or every reconcile aimed at it
/// would fail loudly demanding a manifest it correctly does not have.
fn is_deploy_repository(slug: &str) -> bool {
    is_deploy_repository_within(slug, |key| env::var(key).ok())
}

/// [`is_deploy_repository`] with the environment read injected, on the same
/// pattern as [`GovernedForge::from_lookup`]: a process-global `env::var` is
/// not something a test can set without racing every other test reading it in
/// parallel, so the lookup is a parameter instead.
fn is_deploy_repository_within<F: Fn(&str) -> Option<String>>(slug: &str, get: F) -> bool {
    get(DEPLOY_REPOSITORY_ENV)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .is_some_and(|deploy_repo| deploy_repo.eq_ignore_ascii_case(slug))
}

/// GitHub's own Actions App, which produces the `ci` check run the `production`
/// ruleset requires. The **slug** is a property of GitHub's App rather than of
/// any one host, so it is the same word on every deployment; only the numeric id
/// behind it differs.
const ACTIONS_APP_SLUG: &str = "github-actions";

/// The Actions check run emitted for every pull request by Navigator's `CodeQL` job.
const CODEQL_CHECK: &str = "codeql";
/// Workflow files that may terminate in the [`REQUIRED_CHECK`] job, in the
/// order they are looked for.
///
/// Two spellings are live at once. A repository the Firm has always
/// administered carries `ci.yml`, and so does a Project repository's thin
/// gate caller. A retired `gate.yml` is still
/// accepted so a repository that has not been regenerated continues to bind
/// the required `ci` check. What they share is the invariant that actually
/// matters — a job whose check run is named `ci` — so the gate accepts either
/// filename and refuses only when neither file exists or neither defines the
/// job.
pub(crate) const CI_WORKFLOW_PATHS: &[&str] =
    &[".github/workflows/ci.yml", ".github/workflows/gate.yml"];

/// The merge gate every repository the Firm *develops in* carries, with a
/// published repository's posture.
///
/// The gate half of this constant is common to every repository; see
/// [`CLIENT_POLICY`] for the same gate under client-confidential defaults.
///
/// There is one lighter tier and one repository in it — the Homebrew tap, whose
/// `main` no human writes. Every other repository the Firm administers is held
/// to the same integrity rules and the same code-owner review as Navigator
/// itself; what varies is only the automation Navigator alone runs. Adding a
/// second exception is a policy decision, not a config change: see
/// [`TAP_POLICY`] for the test the tap passes and a source repository does not.
///
/// `assert_codeowners` remains a repository-content check independent of the
/// merge gate; no approval rule is part of desired GitHub state.
const COMMON_POLICY: RepositoryPolicy = RepositoryPolicy {
    default_visibility: Visibility::Public,
    open_source_governance: true,
    release_tags: false,
    labels: &[],
    assert_codeowners: true,
    branch_protections: true,
    code_scanning: false,
    deploy_environments: false,
    secret_scanning: true,
};

/// The same gate, with client-confidential defaults: what every repository
/// outside the public organizations carries.
///
/// The gate does not change with publication — a client matter's source is
/// a repository the Firm develops in, and it is held to the same integrity rules
/// and the same code-owner review as anything else. What changes is everything
/// about *publication*, and the two fields that differ are the two the fork
/// exists for.
///
/// The host check alone could never have expressed this. On a private tenant
/// there was one organization and therefore one posture; on a public forge the
/// same host holds both the repository whose whole point is to be readable by
/// anyone and the repository whose whole point is that it is not.
const CLIENT_POLICY: RepositoryPolicy = RepositoryPolicy {
    default_visibility: Visibility::Private,
    open_source_governance: false,
    release_tags: false,
    labels: &[],
    assert_codeowners: true,
    branch_protections: true,
    code_scanning: false,
    deploy_environments: false,
    secret_scanning: false,
};

/// Navigator's own policy: the common gate plus cutting release tags, the one
/// thing only this repository does.
const NAVIGATOR_POLICY: RepositoryPolicy = RepositoryPolicy {
    default_visibility: Visibility::Public,
    open_source_governance: true,
    release_tags: true,
    labels: &[],
    assert_codeowners: true,
    branch_protections: true,
    code_scanning: true,
    deploy_environments: true,
    secret_scanning: true,
};

/// The Homebrew tap's policy: nothing on `main` at all.
///
/// A tap is not a repository the Firm develops in — it is the published output
/// of a release. Its `main` holds one mechanical file and grows by one commit
/// per Navigator release, written by its own `bump` workflow only after that
/// workflow has computed the digests, installed the formula, and tested the
/// binary it is about to publish. The verification a reviewer would perform has
/// already run, by machine, against the actual bytes.
///
/// Every rule in [`desired_branch_ruleset`] refuses that write rather than
/// governing it: `pull_request` admits no direct push, and `required_signatures`
/// rejects a runner's `git commit`, which GitHub verifies only for commits made
/// through the API or the web editor. A gated tap therefore reports a stale
/// version to everyone who installed through it while every check stays green —
/// which is exactly what happened, for three consecutive releases.
///
/// The assertions are off for the same reason and not as a convenience: the tap
/// has no CODEOWNERS to resolve and no `ci` job to bind, because it has no
/// reviewer and no test gate of the shape [`CI_WORKFLOW_PATHS`] describes. It
/// still receives the merge settings, which govern its occasional human pull
/// request and cannot block the bump.
const TAP_POLICY: RepositoryPolicy = RepositoryPolicy {
    default_visibility: Visibility::Public,
    open_source_governance: true,
    release_tags: false,
    labels: &[],
    assert_codeowners: false,
    branch_protections: false,
    code_scanning: false,
    deploy_environments: false,
    secret_scanning: true,
};

/// The policy a repository is reconciled against, forked by organization first.
///
/// The organization is the question that decides publication, so it is asked
/// first: a repository in a public organization carries [`COMMON_POLICY`], and
/// one in the deployment's own carries [`CLIENT_POLICY`]. Navigator also
/// carries release-tag protection, while the tap has its own mechanical
/// publication policy.
///
/// `neon-law` still holds private client-matter repositories while they move
/// to Forgejo. The organization answer is not trusted for those: the reconcile
/// narrows it against the live visibility with [`posture_for_live_visibility`].
fn policy_for(slug: &str) -> RepositoryPolicy {
    if slug.eq_ignore_ascii_case(NAVIGATOR_SLUG) {
        NAVIGATOR_POLICY
    } else if slug.eq_ignore_ascii_case(TAP_SLUG) {
        TAP_POLICY
    } else if in_public_organization(slug) {
        COMMON_POLICY
    } else {
        CLIENT_POLICY
    }
}

/// Whether a slug names a repository in a public organization.
fn in_public_organization(slug: &str) -> bool {
    slug.split('/').next().is_some_and(|owner| {
        public_organizations()
            .iter()
            .any(|org| owner.eq_ignore_ascii_case(org))
    })
}

/// The policy's publication half, narrowed to a repository that is private
/// today.
///
/// An interim guard for the migration window, while client matters still sit
/// in `neon-law` beside the published repositories. A live-private repository
/// keeps the client-confidential posture whatever its organization's default:
/// no push-protection payload, which a private repository without GitHub
/// Advanced Security refuses with a 422, and no open-source governance. The
/// gate half is untouched, and visibility itself is still never written —
/// [`report_visibility_finding`] reports the difference against the
/// organization's default instead.
fn posture_for_live_visibility(
    policy: RepositoryPolicy,
    repository: &Repository,
) -> RepositoryPolicy {
    if repository.private == Some(true) {
        RepositoryPolicy {
            default_visibility: Visibility::Private,
            open_source_governance: false,
            secret_scanning: false,
            ..policy
        }
    } else {
        policy
    }
}

/// A resolved repository inside the governed `(host, organization)` pair, with
/// the policy it will be reconciled against.
///
/// The authorization boundary is the pair: anything in an admissible
/// organization on the configured host is in scope, with no per-repository list
/// in the CLI, and anything else is refused before a token is read. A checkout
/// of somebody else's repository cannot become a write target by being the
/// current directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryTarget {
    slug: String,
    api_base: String,
    policy: RepositoryPolicy,
}

impl RepositoryTarget {
    /// Resolve the repository to reconcile, in precedence order: the explicit
    /// argument, then `GITHUB_REPOSITORY` (how a workflow names itself), then
    /// the `origin` remote of the current checkout.
    ///
    /// Only the remote carries a host, so only the remote path can fail the host
    /// half of the boundary. Every path yields an owner, so **all three** are
    /// held to the organization half — including the explicit argument, which
    /// under a host-only boundary was checked no further than its shape.
    ///
    /// Idempotency starts here: resolving twice from the same inputs yields the
    /// same target and the same policy, so a re-run reconciles rather than
    /// re-creating. `run` then converges each ruleset and label by reading the
    /// live state first and writing only a difference.
    pub fn resolve(explicit: Option<String>) -> Result<Self> {
        Self::resolve_within(
            explicit.or_else(|| optional_env(REPOSITORY_ENV)),
            &GovernedForge::from_lookup(|key| env::var(key).ok())?,
            optional_env(API_BASE_ENV),
        )
    }

    pub(crate) fn from_origin(remote: &str) -> Result<Option<Self>> {
        let Some((host, _)) = split_remote(remote) else {
            return Ok(None);
        };
        if env::var("NAVIGATOR_FORGEJO_ROOT_URL")
            .ok()
            .and_then(|root| url::Url::parse(&root).ok())
            .is_some_and(|root| {
                root.host_str()
                    .is_some_and(|configured| host.eq_ignore_ascii_case(configured))
            })
        {
            return Ok(None);
        }
        let forge = GovernedForge::from_lookup(|key| env::var(key).ok())?;
        if !host_matches_governed(host, &forge.host) {
            return Ok(None);
        }
        let slug = slug_from_remote(remote, &forge.host)?;
        Self::resolve_within(Some(slug), &forge, optional_env(API_BASE_ENV)).map(Some)
    }

    /// The resolution itself, with every environment read already done.
    ///
    /// Split out so the tests can drive the whole path — including the shape a
    /// fresh clone has, where nothing is configured — without mutating process
    /// environment that a parallel test is also reading.
    fn resolve_within(
        named: Option<String>,
        forge: &GovernedForge,
        api_base_override: Option<String>,
    ) -> Result<Self> {
        let (what, slug) = match named {
            Some(value) => ("the repository named", validate_slug(&value)?),
            None => ("the `origin` remote", origin_slug(forge)?),
        };
        if !forge.admits(&slug) {
            return Err(forge.refuse(what, &slug));
        }
        // A caller that overrides the base has already named the endpoint, so
        // the host's own base is not composed.
        let api_base = api_base_override.unwrap_or_else(|| forge.api_base());
        Ok(Self {
            api_base,
            policy: policy_for(&slug),
            slug,
        })
    }

    const fn policy(&self) -> RepositoryPolicy {
        self.policy
    }
}

impl fmt::Display for RepositoryTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.slug)
    }
}

/// Accept an `owner/name` slug and nothing else. A value carrying a scheme,
/// host, or extra path segment is a caller who meant a URL, and silently
/// reading the first two segments of one would reconcile the wrong repository.
fn validate_slug(value: &str) -> Result<String> {
    let value = value.trim().trim_matches('/');
    let mut parts = value.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(owner), Some(name), None) if !owner.is_empty() && !name.is_empty() => {
            Ok(format!("{owner}/{name}"))
        }
        _ => bail!("expected a repository as `owner/name`, got {value:?}"),
    }
}

/// Read `origin` from the current checkout and reduce it to an `owner/name` on
/// the governed host.
fn origin_slug(forge: &GovernedForge) -> Result<String> {
    let output = Command::new("git")
        .args(["remote", "get-url", "origin"])
        .output()
        .context("run `git remote get-url origin`")?;
    if !output.status.success() {
        bail!(
            "`git remote get-url origin` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let url = String::from_utf8(output.stdout).context("decode the `origin` remote URL")?;
    slug_from_remote(url.trim(), &forge.host)
}

fn slug_from_remote(url: &str, governed_host: &str) -> Result<String> {
    let (host, path) =
        split_remote(url).ok_or_else(|| anyhow!("cannot parse the `origin` remote {url:?}"))?;
    if !host_matches_governed(host, governed_host) {
        bail!(
            "`origin` points at {host}, not {governed_host}; `navigator github setup` only \
             reconciles repositories on {governed_host}"
        );
    }
    let path = path.trim_matches('/');
    validate_slug(path.strip_suffix(".git").unwrap_or(path))
        .with_context(|| format!("read a repository out of the `origin` remote {url:?}"))
}

/// Whether `host` (from a parsed `origin` remote) names the governed host
/// (LAW-56).
///
/// A forge's alternate SSH-over-443 endpoint for a network that blocks port
/// 22 is conventionally `ssh.<host>` — the same repositories as `<host>`,
/// reached through a different hostname (this is documented behavior for the
/// governed host this deployment actually uses). The fleet's own
/// new-repository steps set `origin` to exactly that form
/// (`ssh://git@ssh.<host>:443/...`), so refusing it here as a different host
/// refused the governed host's own documented remote. Composed from
/// `governed_host` rather than a literal, so this file names no forge host
/// of its own — see `cli/tests/forge_coordinate_retired.rs`.
fn host_matches_governed(host: &str, governed_host: &str) -> bool {
    host.eq_ignore_ascii_case(governed_host)
        || host.eq_ignore_ascii_case(&format!("ssh.{governed_host}"))
}

/// Whether a repository is published or held to a client matter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Visibility {
    Public,
    Private,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // One independent switch per policy half.
struct RepositoryPolicy {
    /// Visibility a repository in this organization is **created** with.
    ///
    /// A creation-time default rather than a setting this command reconciles.
    /// `navigator github setup` converges the policy of repositories that already
    /// exist, and flipping a live repository's visibility is not a convergence
    /// in either direction: it either publishes a client matter or unpublishes
    /// the product. Repository creation reads this — ENG-282 — and this command
    /// only carries it, which is why no [`Action`] writes it.
    default_visibility: Visibility,
    /// Whether this repository publishes the product's governance file set:
    /// the dual MIT / Apache-2.0 texts, informational NOTICE, and the current
    /// contribution process in CONTRIBUTING.md.
    ///
    /// False for a client matter, and not as an omission: a repository holding
    /// one client's confidential material publishes nothing and grants nobody
    /// anything, so a licence file there would describe rights that do not
    /// exist.
    open_source_governance: bool,
    release_tags: bool,
    labels: &'static [DesiredLabel],
    assert_codeowners: bool,
    /// Whether `main` carries the integrity half of the gate at all — the
    /// [`BRANCH_RULESET_NAME`] ruleset.
    ///
    /// True everywhere a person opens pull requests. False only for a surface
    /// whose `main` is written by a machine, where the same rules refuse the
    /// write instead of reviewing it.
    branch_protections: bool,
    /// Whether `main` also waits on the `CodeQL` code-scanning check. True only
    /// where the repository carries the `CodeQL` workflow that posts it.
    code_scanning: bool,
    /// Whether the repository carries `release-deploy.yml`'s GitHub
    /// Environments, reconciled to roll a stable release to production with no
    /// reviewer. See [`deploy_environments`].
    deploy_environments: bool,
    /// Whether this command asserts secret scanning and its push protection.
    /// True on a published repository; narrowed off where the repository is
    /// private today, or where an enforced organization code-security
    /// configuration owns the setting. See [`desired_security_and_analysis`].
    secret_scanning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesiredLabel {
    name: &'static str,
    description: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RulesetPayload {
    name: String,
    target: String,
    enforcement: String,
    bypass_actors: Vec<serde_json::Value>,
    conditions: Conditions,
    rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Conditions {
    ref_name: RefName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RefName {
    exclude: Vec<String>,
    include: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameters: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RulesetSummary {
    id: u64,
    name: String,
}

/// One feature's status, as GitHub spells it on both sides of
/// `security_and_analysis`: the string `"enabled"` or `"disabled"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FeatureStatus {
    status: String,
}

/// The `security_and_analysis` block a published repository is reconciled to.
///
/// Secret scanning and its push protection. Scanning is asserted too, not
/// assumed: a repository made public after the fact (`neon-law/navigator` on
/// 2026-10-23) can read `secret_scanning: disabled`, and GitHub silently drops
/// a push-protection `enabled` while scanning is off, so a reconcile asserting
/// push protection alone never converges. Non-provider patterns are
/// deliberately absent, because generic high-entropy matching against legal
/// prose and rendered PDFs blocks pushes for nothing, and a gate that fires on
/// nothing gets bypassed by habit.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct SecurityAndAnalysis {
    secret_scanning: FeatureStatus,
    secret_scanning_push_protection: FeatureStatus,
}

/// The same block as `GET /repos/{owner}/{repo}` returns it.
///
/// Every level is optional because GitHub omits the whole object for a
/// repository that has never had it configured — which is the state this
/// reconcile exists to leave.
#[derive(Debug, Deserialize)]
struct LiveSecurityAndAnalysis {
    #[serde(default)]
    secret_scanning: Option<FeatureStatus>,
    #[serde(default)]
    secret_scanning_push_protection: Option<FeatureStatus>,
}

/// One repository, as `GET /repos/{owner}/{repo}` returns it.
///
/// The merge fields are `Option` because GitHub does not return them at all to
/// a caller without admin access on the repository — it omits them rather than
/// erroring, so a `bool` here turns "your token cannot administer this
/// repository" into a serde decode failure naming a field, which is the least
/// useful phrasing of that problem. [`RepositorySettings::from_live`] reports
/// the absence as the permission question it is.
///
/// The feature fields are not `Option`: GitHub returns those to any caller who
/// can see the repository at all.
#[derive(Debug, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Mirrors GitHub's repository-settings fields.
struct Repository {
    allow_squash_merge: Option<bool>,
    allow_merge_commit: Option<bool>,
    allow_rebase_merge: Option<bool>,
    allow_auto_merge: Option<bool>,
    delete_branch_on_merge: Option<bool>,
    squash_merge_commit_title: Option<String>,
    squash_merge_commit_message: Option<String>,
    pull_request_creation_policy: Option<String>,
    has_issues: bool,
    has_projects: bool,
    has_wiki: bool,
    #[serde(default)]
    private: Option<bool>,
    #[serde(default)]
    security_and_analysis: Option<LiveSecurityAndAnalysis>,
}

/// The repository-level settings this command reconciles, as the body of one
/// `PATCH /repos/{owner}/{repo}`.
///
/// Merge behaviour and the feature toggles are one payload rather than two
/// because they are one endpoint: splitting them into two [`Action`]s would
/// issue two `PATCH` requests to the same URL and could leave a repository
/// half reconciled if the second failed.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // Mirrors GitHub's repository-settings payload.
struct RepositorySettings {
    allow_squash_merge: bool,
    allow_merge_commit: bool,
    allow_rebase_merge: bool,
    allow_auto_merge: bool,
    delete_branch_on_merge: bool,
    squash_merge_commit_title: String,
    squash_merge_commit_message: String,
    pull_request_creation_policy: String,
    /// Issues, Projects, and the wiki are off on every repository the Firm
    /// administers. Issue tracking is Linear's, so a repository-level issue
    /// tracker is a second inbox nobody reads, and a wiki is documentation
    /// outside the review gate every other word in the tree passes through.
    has_issues: bool,
    has_projects: bool,
    has_wiki: bool,
    /// Secret-scanning push protection, on a published repository only.
    ///
    /// `None` for a client matter, and the key is then omitted from the body
    /// rather than sent as `null`: push protection at a private repository
    /// without GitHub Advanced Security answers 422, so a `null` here would
    /// fail every reconcile in the deployment's own organization instead of
    /// leaving those repositories alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    security_and_analysis: Option<SecurityAndAnalysis>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Label {
    name: String,
    description: Option<String>,
}

/// One App, as `GET /apps/{slug}` returns it. Only the id is read.
#[derive(Debug, Deserialize)]
struct App {
    id: u64,
}

/// A planned remote change. Assertions do not appear here: they either hold
/// or stop the command before any write can happen.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    CreateCodeowners,
    UpdateRepositorySettings,
    CreateRuleset {
        name: String,
    },
    UpdateRuleset {
        name: String,
    },
    DeleteRuleset {
        name: String,
    },
    CreateLabel {
        name: String,
    },
    UpdateLabel {
        name: String,
    },
    /// A `release-deploy.yml` environment carries a reviewer, a wait timer,
    /// or a deployment branch other than `main` — or does not exist.
    UpdateDeployEnvironment {
        name: String,
    },
    /// A confirmed Project repository's generated workflow, manifest pin,
    /// or canonical Agent Skill no longer matches the selected release.
    ///
    /// Unlike every other variant, [`apply`] never applies this one directly —
    /// see [`open_workflow_update_pull_request`] for why the write is a
    /// reviewed pull request rather than a direct commit to `main`.
    UpdateWorkflow {
        path: String,
    },
    /// The workflow home's Actions access is narrower than `organization`, so
    /// the private Project repositories that call its reusable workflows are
    /// refused. See [`plan_actions_access`].
    SetActionsAccess {
        home: String,
    },
}

impl Action {
    fn description(&self) -> String {
        match self {
            Self::CreateCodeowners => "create .github/CODEOWNERS".to_string(),
            Self::UpdateRepositorySettings => "update repository settings".to_string(),
            Self::CreateRuleset { name } => format!("create ruleset {name}"),
            Self::UpdateRuleset { name } => format!("update ruleset {name}"),
            Self::DeleteRuleset { name } => format!("delete ruleset {name}"),
            Self::CreateLabel { name } => format!("create label {name}"),
            Self::UpdateLabel { name } => format!("update label {name}"),
            Self::UpdateDeployEnvironment { name } => {
                format!("update deploy environment {name}")
            }
            Self::UpdateWorkflow { path } => format!("open a pull request updating {path}"),
            Self::SetActionsAccess { home } => {
                format!("set Actions access on {home} to {ACTIONS_ACCESS_ORGANIZATION}")
            }
        }
    }
}

/// Every policy payload this command writes, in the order it reconciles them.
/// Kept as typed Rust data so a review sees every protected rule.
///
/// `required_check_context` is the status-check context the repository's own
/// `ci` workflow actually posts — [`assert_required_check_job`] resolves it,
/// because it differs by shape: `"ci"` for an ordinary aggregating job,
/// `"ci / ci"` for a thin caller of the reusable `project-gate.yml` workflow.
fn desired_rulesets(
    policy: RepositoryPolicy,
    actions_app_id: u64,
    path_reviewers: &[serde_json::Value],
    required_check_context: &str,
) -> Vec<RulesetPayload> {
    let mut rulesets = Vec::new();
    if policy.branch_protections {
        let code_scanning = [serde_json::json!({
            "context": CODEQL_CHECK,
            "integration_id": actions_app_id
        })];
        rulesets.push(desired_branch_ruleset(
            actions_app_id,
            required_check_context,
            path_reviewers,
            if policy.code_scanning {
                &code_scanning
            } else {
                &[]
            },
        ));
    }
    if policy.release_tags {
        rulesets.push(desired_tag_ruleset());
    }
    rulesets
}

/// The integrity half of the merge gate: what is true of `main` for everyone,
/// with no exceptions.
///
/// This ruleset deliberately carries no bypass actor, so every rule in it binds
/// the Firm's own administrator too. No approval requirement is part of the
/// merge gate; required checks, signing, linear history, and thread resolution
/// remain universal.
fn desired_branch_ruleset(
    actions_app_id: u64,
    required_check_context: &str,
    path_reviewers: &[serde_json::Value],
    extra_required_checks: &[serde_json::Value],
) -> RulesetPayload {
    let mut required_checks = vec![serde_json::json!({
        "context": required_check_context,
        "integration_id": actions_app_id
    })];
    required_checks.extend(extra_required_checks.iter().cloned());
    let mut payload = RulesetPayload {
        name: BRANCH_RULESET_NAME.to_string(),
        target: "branch".to_string(),
        enforcement: "active".to_string(),
        // No actor bypasses the pull-request or status-check gate. The release
        // workflow only creates a tag at a gated `main` commit, so
        // it never needs branch-write authority.
        bypass_actors: Vec::new(),
        conditions: Conditions {
            ref_name: RefName {
                exclude: Vec::new(),
                include: vec!["~DEFAULT_BRANCH".to_string()],
            },
        },
        rules: vec![
            rule("deletion", None),
            rule("non_fast_forward", None),
            rule("required_linear_history", None),
            rule("required_signatures", None),
            // Coverage has no context of its own: the floor fails the
            // `cargo test (workspace)` job that `ci` needs, so it is already
            // required here.
            rule(
                "required_status_checks",
                Some(serde_json::json!({
                    "strict_required_status_checks_policy": false,
                    "do_not_enforce_on_create": false,
                    "required_status_checks": required_checks
                })),
            ),
            // Every merge is a pull request, squash-only, with resolved review
            // threads. No repository-wide approval condition may block
            // auto-merge after checks pass, including the unattributed-change
            // case. A path a CODEOWNERS line gives to a team waits for that
            // team's approval: see [`codeowners_path_reviewers`].
            rule(
                "pull_request",
                Some(serde_json::json!({
                    "required_approving_review_count": 0,
                    "dismiss_stale_reviews_on_push": true,
                    "required_reviewers": path_reviewers,
                    "require_extra_approval_for_unattributed_changes": false,
                    "require_code_owner_review": false,
                    "dismissal_restriction": {"enabled": false, "allowed_actors": []},
                    "require_last_push_approval": false,
                    "required_review_thread_resolution": true,
                    "allowed_merge_methods": ["squash"]
                })),
            ),
        ],
    };
    if extra_required_checks
        .iter()
        .any(|check| check["context"] == CODEQL_CHECK)
    {
        payload.rules.push(rule(
            "code_scanning",
            Some(serde_json::json!({
                "code_scanning_tools": [{
                    "tool": "CodeQL",
                    "alerts_threshold": "errors",
                    "security_alerts_threshold": "high_or_higher"
                }]
            })),
        ));
    }
    payload
}

/// Release tags are write-once. Nothing may move or delete one.
///
/// A `YY.M.D` tag is the record of which tree a release shipped from. Deploys,
/// image tags, and `navigator --version` all resolve through it, so a tag that
/// can be moved is a release whose contents can be rewritten after the fact —
/// and an incident review that cannot trust what it is reading.
fn desired_tag_ruleset() -> RulesetPayload {
    RulesetPayload {
        name: TAG_RULESET_NAME.to_string(),
        target: "tag".to_string(),
        enforcement: "active".to_string(),
        // Deliberately empty. Creating a tag is
        // not restricted here, so the nightly cut needs nothing beyond the
        // built-in GITHUB_TOKEN; an actor that
        // could delete or move one afterwards is exactly the actor this
        // ruleset exists to have none of.
        bypass_actors: Vec::new(),
        conditions: Conditions {
            ref_name: RefName {
                exclude: Vec::new(),
                // The calendar release tags `deploy.yml` cuts nightly and
                // fires on. Each component is one or more digits
                // with no leading zeros, so June is `6`.
                include: vec!["refs/tags/[0-9]*.[0-9]*.[0-9]*".to_string()],
            },
        },
        rules: vec![
            rule("deletion", None),
            // `update` blocks repointing the tag and `non_fast_forward` blocks
            // forcing it backwards. Both, because either one alone leaves a
            // way to change what a released version means.
            rule("update", None),
            rule("non_fast_forward", None),
        ],
    }
}

/// Compare a desired ruleset against the live one, ignoring the order GitHub
/// happens to return the rules in.
///
/// The API preserves whatever order a ruleset's rules were first stored in, and
/// that order is not stable across repositories: one created by hand through
/// REST comes back with `pull_request` ahead of `required_status_checks`, one
/// created by this command comes back the other way round. Comparing the
/// vectors positionally therefore reports drift forever on the hand-made ones —
/// every run issues a PUT, every following run still sees drift, and "no drift"
/// becomes unreachable, which is exactly when drift detection stops being worth
/// anything. Order carries no meaning in the API, so normalize it away.
fn ruleset_matches(desired: &RulesetPayload, live: &RulesetPayload) -> bool {
    fn by_kind(payload: &RulesetPayload) -> Vec<&Rule> {
        let mut rules: Vec<&Rule> = payload.rules.iter().collect();
        rules.sort_by(|left, right| left.kind.cmp(&right.kind));
        rules
    }
    fn status_checks_are_compatible(desired: &Rule, live: &Rule) -> bool {
        let Some(desired_parameters) = desired.parameters.as_ref() else {
            return live.parameters.is_none();
        };
        let Some(live_parameters) = live.parameters.as_ref() else {
            return false;
        };
        let Some(wanted) = desired_parameters
            .get("required_status_checks")
            .and_then(serde_json::Value::as_array)
        else {
            return desired_parameters == live_parameters;
        };
        let Some(actual) = live_parameters
            .get("required_status_checks")
            .and_then(serde_json::Value::as_array)
        else {
            return false;
        };
        wanted.iter().all(|check| actual.contains(check))
            && desired_parameters
                .as_object()
                .into_iter()
                .flat_map(|object| object.iter())
                .filter(|(key, _)| key.as_str() != "required_status_checks")
                .all(|(key, value)| live_parameters.get(key) == Some(value))
    }

    fn rules_match(desired: &Rule, live: &Rule) -> bool {
        desired.kind == live.kind
            && if desired.kind == "required_status_checks" {
                status_checks_are_compatible(desired, live)
            } else {
                desired.parameters == live.parameters
            }
    }

    desired.name == live.name
        && desired.target == live.target
        && desired.enforcement == live.enforcement
        && desired.bypass_actors == live.bypass_actors
        && desired.conditions == live.conditions
        && {
            let wanted = by_kind(desired);
            let actual = by_kind(live);
            wanted.len() == actual.len()
                && wanted.iter().zip(actual).all(|(d, l)| rules_match(d, l))
        }
}

fn rule(kind: &str, parameters: Option<serde_json::Value>) -> Rule {
    Rule {
        kind: kind.to_string(),
        parameters,
    }
}

/// Every `context` the `required_status_checks` rule of a ruleset demands.
fn required_contexts(payload: &RulesetPayload) -> Vec<String> {
    payload
        .rules
        .iter()
        .filter(|rule| rule.kind == "required_status_checks")
        .filter_map(|rule| rule.parameters.as_ref())
        .filter_map(|parameters| parameters.get("required_status_checks"))
        .filter_map(|checks| checks.as_array())
        .flatten()
        .filter_map(|check| check.get("context"))
        .filter_map(|context| context.as_str())
        .map(str::to_string)
        .collect()
}

/// Refuse to reconcile a ruleset whose live form requires a status check the
/// desired form does not.
///
/// [`Action::UpdateRuleset`] PUTs the whole desired payload, so a context that
/// is live but not desired is not merged — it is removed. Every other rule in
/// this module fails closed rather than guessing, and this is the same hazard
/// in its most damaging direction: the reconcile reports success, the ruleset
/// still looks active, and a gate somebody deliberately added has stopped
/// gating. That is strictly worse than no ruleset, which is at least visible.
///
/// `desired_branch_ruleset` builds the `ci` check alone, so a live `production`
/// that also requires another context would lose it silently on a run. This
/// guard names that context and stops instead.
///
/// The refusal is deliberately not a merge. A context this module does not
/// know about is a policy decision somebody made outside it, and silently
/// adopting it would make the desired state unreviewable in Rust — the whole
/// point of the module. Naming it and stopping puts the decision back in a
/// pull request.
///
/// # Errors
///
/// When a live ruleset requires a context the desired payload omits.
fn assert_no_required_check_dropped(desired: &RulesetPayload, live: &RulesetPayload) -> Result<()> {
    let wanted = required_contexts(desired);
    let dropped: Vec<String> = required_contexts(live)
        .into_iter()
        .filter(|context| !wanted.contains(context))
        .collect();
    if dropped.is_empty() {
        return Ok(());
    }
    bail!(
        "ruleset {:?} currently requires {} status check(s) this command does not: {}. \
         Reconciling would remove them, because an update writes the whole desired \
         ruleset. Add them to `desired_branch_ruleset` in a reviewed change, or drop \
         them from the repository deliberately, then re-run.",
        live.name,
        dropped.len(),
        dropped.join(", ")
    )
}

fn ruleset_by_name(
    policy: RepositoryPolicy,
    actions_app_id: u64,
    path_reviewers: &[serde_json::Value],
    required_check_context: &str,
    name: &str,
) -> Result<RulesetPayload> {
    desired_rulesets(
        policy,
        actions_app_id,
        path_reviewers,
        required_check_context,
    )
    .into_iter()
    .find(|ruleset| ruleset.name == name)
    .ok_or_else(|| anyhow!("no desired ruleset named {name}"))
}

/// `live_rulesets` is positional: entry `i` is what the repository currently
/// holds for `desired_rulesets(target)[i]`, or `None` when that ruleset is missing.
#[cfg(test)]
fn plan(
    policy: RepositoryPolicy,
    actions_app_id: u64,
    path_reviewers: &[serde_json::Value],
    required_check_context: &str,
    settings_match: bool,
    live_rulesets: &[Option<RulesetPayload>],
    labels: &[Label],
) -> Vec<Action> {
    plan_with_codeowners(
        policy,
        actions_app_id,
        path_reviewers,
        required_check_context,
        false,
        settings_match,
        live_rulesets,
        labels,
    )
}

// One independent read reconcile already made, threaded straight through so
// the diff it produces stays typed data a review can see in full, rather than
// a bundled options struct that hides which reads fed the plan.
#[allow(clippy::too_many_arguments)]
fn plan_with_codeowners(
    policy: RepositoryPolicy,
    actions_app_id: u64,
    path_reviewers: &[serde_json::Value],
    required_check_context: &str,
    create_codeowners: bool,
    settings_match: bool,
    live_rulesets: &[Option<RulesetPayload>],
    labels: &[Label],
) -> Vec<Action> {
    let mut actions = Vec::new();
    if create_codeowners {
        actions.push(Action::CreateCodeowners);
    }
    if !settings_match {
        actions.push(Action::UpdateRepositorySettings);
    }
    for (desired, live) in desired_rulesets(
        policy,
        actions_app_id,
        path_reviewers,
        required_check_context,
    )
    .iter()
    .zip(live_rulesets)
    {
        match live {
            None => actions.push(Action::CreateRuleset {
                name: desired.name.clone(),
            }),
            Some(live) if !ruleset_matches(desired, live) => actions.push(Action::UpdateRuleset {
                name: desired.name.clone(),
            }),
            Some(_) => {}
        }
    }
    for desired in policy.labels {
        match labels.iter().find(|label| label.name == desired.name) {
            None => actions.push(Action::CreateLabel {
                name: desired.name.to_string(),
            }),
            Some(label) if label.description.as_deref() != Some(desired.description) => {
                actions.push(Action::UpdateLabel {
                    name: desired.name.to_string(),
                });
            }
            Some(_) => {}
        }
    }
    actions
}

pub struct GitHubClient {
    pub http: reqwest::Client,
    api_base: String,
    pub repository: String,
}

impl GitHubClient {
    /// A client against a mock API base, for tests outside this module.
    #[doc(hidden)]
    #[must_use]
    pub fn for_test(api_base: &str, repository: &str) -> Self {
        Self {
            http: reqwest::Client::new(),
            api_base: api_base.to_string(),
            repository: repository.to_string(),
        }
    }

    pub fn from_env(repository: &RepositoryTarget) -> Result<Self> {
        Self::with_token(repository, &required_env(TOKEN_ENV)?)
    }

    fn with_token(repository: &RepositoryTarget, token: &str) -> Result<Self> {
        let api_base = repository.api_base.clone();
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            header::HeaderName::from_static("x-github-api-version"),
            header::HeaderValue::from_static(API_VERSION),
        );
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}")
                .parse()
                .context("encode GitHub authorization header")?,
        );
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .user_agent(USER_AGENT)
            .build()
            .context("build GitHub HTTP client")?;
        Ok(Self {
            http,
            api_base: api_base.trim_end_matches('/').to_string(),
            repository: repository.slug.clone(),
        })
    }

    #[must_use]
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.api_base, path)
    }

    #[must_use]
    pub fn repo_path(&self, suffix: &str) -> String {
        format!("/repos/{}{}", self.repository, suffix)
    }

    pub async fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let url = self.url(path);
        let response = self.http.get(&url).send().await?;
        parse_json(response, &url).await
    }

    /// Fetch every label, following pagination. A single 100-item page would
    /// hide a `DevX` label that sorts onto a later page, and `plan()` would then
    /// try to recreate it — a duplicate-label error that breaks the otherwise
    /// idempotent reconcile.
    async fn get_all_labels(&self) -> Result<Vec<Label>> {
        let mut labels = Vec::new();
        let mut page = 1u32;
        loop {
            let mut chunk: Vec<Label> = self
                .get_json(&self.repo_path(&format!("/labels?per_page=100&page={page}")))
                .await?;
            let full_page = chunk.len() == 100;
            labels.append(&mut chunk);
            if !full_page {
                return Ok(labels);
            }
            page += 1;
        }
    }

    /// One account's effective permission on this repository, as GitHub's
    /// legacy `permission` field spells it: `admin`, `write`, `read`, or
    /// `none`.
    ///
    /// `maintain` collapses into `write` and `triage` into `read`, which is the
    /// grouping that matters here: only `admin` and `write` let GitHub honor an
    /// account as a code owner.
    ///
    /// The endpoint answers for a non-collaborator too rather than 404ing — a
    /// stranger on a public repository reads back as `read` — so the answer is
    /// always a permission and never an absence.
    async fn collaborator_permission(&self, handle: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Permission {
            permission: String,
        }
        let permission: Permission = self
            .get_json(&self.repo_path(&format!("/collaborators/{handle}/permission")))
            .await?;
        Ok(permission.permission)
    }

    /// Whether a team is granted push or admin on **this** repository.
    ///
    /// An organization team can exist and hold no grant here, in which case
    /// GitHub drops any CODEOWNERS rule naming it, exactly as it drops a
    /// misspelled user.
    async fn team_can_write(&self, slug: &str) -> Result<bool> {
        #[derive(Deserialize)]
        struct RepositoryTeam {
            slug: String,
            permission: String,
        }
        let mut page = 1;
        loop {
            let teams: Vec<RepositoryTeam> = self
                .get_json(&self.repo_path(&format!("/teams?per_page=100&page={page}")))
                .await?;
            if let Some(team) = teams
                .iter()
                .find(|team| team.slug.eq_ignore_ascii_case(slug))
            {
                return Ok(matches!(
                    team.permission.as_str(),
                    "admin" | "push" | "write" | "maintain"
                ));
            }
            if teams.len() < 100 {
                return Ok(false);
            }
            page += 1;
        }
    }

    async fn team_id(&self, org: &str, team: &str) -> Result<u64> {
        #[derive(Deserialize)]
        struct Team {
            id: u64,
        }
        Ok(self
            .get_json::<Team>(&format!("/orgs/{org}/teams/{team}"))
            .await?
            .id)
    }

    /// Whether a resource exists, distinguishing "absent" from "the request
    /// failed". A 404 is the answer; anything else that is not a success is an
    /// error, so a revoked token cannot be read as a missing account.
    async fn exists(&self, path: &str) -> Result<bool> {
        let url = self.url(path);
        let response = self.http.get(&url).send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            bail!("GitHub GET {url} returned {}: {body}", status.as_u16());
        }
        Ok(true)
    }

    /// A file's contents, distinguishing "absent" from "the request failed",
    /// on the same principle as [`Self::exists`]: a 404 is the answer, and
    /// anything else that is not a success is an error. Reading a 500 or a
    /// revoked token as a missing file would let this bind a gate on a
    /// repository whose workflows were never actually read.
    async fn get_optional_text(&self, path: &str) -> Result<Option<String>> {
        let url = self.url(path);
        let response = self
            .http
            .get(&url)
            .header(header::ACCEPT, "application/vnd.github.raw+json")
            .send()
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("GitHub GET {url} returned {}: {body}", status.as_u16());
        }
        Ok(Some(body))
    }

    /// A file's decoded text and blob `sha`, or `None` if absent — the pair
    /// [`Self::put_file`] needs to update rather than blindly overwrite it.
    ///
    /// Unlike [`Self::get_optional_text`], which asks for
    /// `application/vnd.github.raw+json` and gets raw bytes back, this reads
    /// the Contents API's default JSON envelope so the blob `sha` travels
    /// alongside the content in the one request — a second round trip just to
    /// learn the `sha` a write is about to need would be the same file read
    /// twice for two different reasons.
    async fn get_optional_file(&self, path: &str) -> Result<Option<(String, String)>> {
        #[derive(Deserialize)]
        struct ContentsFile {
            sha: String,
            content: String,
        }
        let url = self.url(path);
        let response = self
            .http
            .get(&url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .send()
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("GitHub GET {url} returned {}: {body}", status.as_u16());
        }
        let file: ContentsFile = serde_json::from_str(&body)
            .with_context(|| format!("decode GitHub response from {url}"))?;
        // GitHub line-wraps the base64 payload at 60 characters; the standard
        // decoder rejects the embedded newlines unless they are stripped first.
        let decoded = BASE64_STANDARD
            .decode(file.content.replace(['\n', '\r'], ""))
            .with_context(|| format!("decode base64 content from {url}"))?;
        let text = String::from_utf8(decoded)
            .with_context(|| format!("decode file content from {url} as UTF-8"))?;
        Ok(Some((text, file.sha)))
    }

    /// The default branch's current tip, to seed a new branch from.
    async fn default_branch_head_sha(&self, branch: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct GitRef {
            object: GitRefObject,
        }
        #[derive(Deserialize)]
        struct GitRefObject {
            sha: String,
        }
        Ok(self
            .get_json::<GitRef>(&self.repo_path(&format!("/git/ref/heads/{branch}")))
            .await?
            .object
            .sha)
    }

    /// Ensure `refs/heads/{branch}` exists at `from_sha` when it is new. An
    /// existing branch is left in place for per-file retry reconciliation.
    async fn create_branch(&self, branch: &str, from_sha: &str) -> Result<()> {
        let url = self.url(&self.repo_path("/git/refs"));
        let response = self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "ref": format!("refs/heads/{branch}"),
                "sha": from_sha,
            }))
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
            && body.contains("Reference already exists")
        {
            return Ok(());
        }
        if !status.is_success() {
            bail!("GitHub POST {url} returned {}: {body}", status.as_u16());
        }
        Ok(())
    }

    /// Create or update one file on `branch` through the Contents API — one
    /// commit, authored by this run's token. `sha` is the blob being
    /// replaced, from [`Self::get_optional_file`]; omit it to create a file
    /// that does not exist yet on `branch`.
    async fn put_file(
        &self,
        path: &str,
        branch: &str,
        message: &str,
        content: &str,
        sha: Option<&str>,
    ) -> Result<()> {
        let mut body = serde_json::json!({
            "message": message,
            "content": BASE64_STANDARD.encode(content),
            "branch": branch,
        });
        if let Some(sha) = sha {
            body["sha"] = serde_json::Value::String(sha.to_string());
        }
        self.put_json(&self.repo_path(&format!("/contents/{path}")), &body)
            .await
    }

    /// Open a pull request from `head` into `base`, returning its URL.
    ///
    /// A pull request already open for the same `head` is not an error — a
    /// prior run of this same reconciliation opened it and it has not merged
    /// yet — so that specific "unprocessable" response reads as success
    /// rather than propagating.
    async fn open_pull_request(
        &self,
        title: &str,
        head: &str,
        base: &str,
        body: &str,
    ) -> Result<String> {
        #[derive(Deserialize)]
        struct OpenedPullRequest {
            html_url: String,
        }
        let url = self.url(&self.repo_path("/pulls"));
        let response = self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "title": title,
                "head": head,
                "base": base,
                "body": body,
            }))
            .send()
            .await?;
        let status = response.status();
        let response_body = response.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
            && response_body.contains("already exists")
        {
            return Ok(format!(
                "(pull request already open for {head} -> {base} on {})",
                self.repository
            ));
        }
        if !status.is_success() {
            bail!(
                "GitHub POST {url} returned {}: {response_body}",
                status.as_u16()
            );
        }
        let opened: OpenedPullRequest = serde_json::from_str(&response_body)
            .with_context(|| format!("decode GitHub response from {url}"))?;
        Ok(opened.html_url)
    }

    async fn put_json(&self, path: &str, body: &impl Serialize) -> Result<()> {
        self.send_json(reqwest::Method::PUT, path, body).await
    }

    async fn post_json(&self, path: &str, body: &impl Serialize) -> Result<()> {
        self.send_json(reqwest::Method::POST, path, body).await
    }

    async fn patch_json(&self, path: &str, body: &impl Serialize) -> Result<()> {
        self.send_json(reqwest::Method::PATCH, path, body).await
    }

    async fn send_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &impl Serialize,
    ) -> Result<()> {
        let url = self.url(path);
        let response = self.http.request(method, &url).json(body).send().await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            bail!("GitHub write {url} returned {}: {body}", status.as_u16());
        }
        Ok(())
    }
}

async fn parse_json<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
    url: &str,
) -> Result<T> {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("GitHub GET {url} returned {}: {body}", status.as_u16());
    }
    serde_json::from_str(&body).with_context(|| format!("decode GitHub response from {url}"))
}

/// Whether a live generated-workflow file (`None` when absent entirely)
/// differs from the exact bytes [`project_repository::workflow`] or
/// [`project_repository::cd_workflow`] would generate.
///
/// A named function rather than an inline comparison so the "no action when
/// content already matches, an action when the pin differs" contract this
/// feature promises is something a test can assert directly, with no network
/// involved.
fn workflow_drifted(live: Option<&str>, desired: &str) -> bool {
    live != Some(desired)
}

/// Change the Project's top-level CLI release pin while preserving every
/// other manifest byte. The validated release tag contains no YAML syntax, so
/// replacing its one scalar line does not require serializing the whole map.
fn update_manifest_version(contents: &str, version: &str) -> Result<String> {
    let manifest = crate::projects::manifest::parse(contents)
        .map_err(|error| anyhow!("cannot update navigator.yaml: {error}"))?;
    if manifest.version.as_deref() == Some(version) {
        return Ok(contents.to_string());
    }
    if !crate::release::is_release_version(version) {
        bail!("cannot update navigator.yaml to a non-release version {version:?}");
    }

    let mut updated = String::with_capacity(contents.len() + version.len());
    let mut replaced = false;
    for line in contents.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let (content, ending) = body
            .strip_suffix('\r')
            .map_or((body, ""), |body| (body, "\r"));
        let is_version = !content.starts_with(' ')
            && !content.starts_with('\t')
            && content
                .split_once(':')
                .is_some_and(|(key, _)| key.trim() == "version");
        if is_version {
            if replaced {
                bail!("cannot update navigator.yaml with duplicate top-level version keys");
            }
            updated.push_str("version: ");
            updated.push_str(version);
            updated.push_str(ending);
            if line.ends_with('\n') {
                updated.push('\n');
            }
            replaced = true;
        } else {
            updated.push_str(line);
        }
    }
    if replaced {
        return Ok(updated);
    }
    if manifest.version.is_some() {
        bail!("cannot locate navigator.yaml's top-level version line safely");
    }
    Ok(format!("version: {version}\n{contents}"))
}

/// What, if anything, this run's `ci.yml`/`cd.yml` content
/// reconciliation applies to.
///
/// Distinct from [`RepositoryPolicy`], which governs the API-visible policy
/// (rulesets, settings, labels) every repository in scope always carries.
/// This is narrower on purpose: it decides whether the repository has a
/// generated workflow template to be reconciled *against* at all.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WorkflowTemplateScope {
    /// Navigator's own repository, the Homebrew tap, or the deploy
    /// repository — none of them carry `ci.yml`/`cd.yml` in the shape
    /// [`project_repository::workflow`] generates, so this feature leaves
    /// them alone exactly as it did before this feature existed.
    Excluded,
    /// A confirmed Project repository: `navigator.yaml` was read at its root.
    /// `ci.yml` and `cd.yml` are reconciled together, the same way
    /// `scaffold` emits both generated callers.
    /// portal-specific step — by whether a portal actually exists.
    Project { project: String, host: String },
}

/// Classify `client`'s repository for [`WorkflowTemplateScope`], fetching
/// `navigator.yaml` over the API rather than assuming a name or a directory
/// layout.
///
/// The fleet's repository *names* do not reliably name their Project code —
/// one live example is a local checkout named `vaib` for the GitHub repository
/// `vaib-studio` — so classification asks the one place a Project repository
/// is required to declare itself
/// ([`project_repository::PROJECT_MANIFEST`]) rather than guessing from the
/// slug. A slug in an admitted organization that is none of Navigator, the
/// tap, or the deploy repository and carries no manifest is not silently
/// skipped and not silently treated as a Project repository either — both
/// directions are wrong, so this fails loudly and names the repository.
///
/// Navigator and the tap are recognized by `policy` — already `policy_for`'s
/// answer for the slug — rather than by matching [`NAVIGATOR_SLUG`]/
/// [`TAP_SLUG`] a second time here; [`NAVIGATOR_POLICY`] and [`TAP_POLICY`]
/// are each unique to their one repository, so the two checks agree, and this
/// one is also what lets a test drive both branches through the same
/// synthetic fixture `reconcile`'s own tests already use. The deploy
/// repository has no policy of its own to key off yet, so it alone is still
/// matched by slug, against [`DEPLOY_REPOSITORY_ENV`].
///
/// # Errors
///
/// When the repository is not Navigator, the tap, or the deploy repository,
/// and carries no `navigator.yaml` at its root.
async fn workflow_template_scope(
    client: &GitHubClient,
    policy: RepositoryPolicy,
) -> Result<WorkflowTemplateScope> {
    if policy == NAVIGATOR_POLICY
        || policy == TAP_POLICY
        || is_deploy_repository(&client.repository)
    {
        return Ok(WorkflowTemplateScope::Excluded);
    }
    let manifest = client
        .get_optional_text(&client.repo_path(&format!(
            "/contents/{}",
            project_repository::PROJECT_MANIFEST
        )))
        .await?;
    let Some(manifest) = manifest else {
        let slug = &client.repository;
        bail!(
            "{slug} carries no `{}` at its root, so `navigator github setup` cannot confirm it is a \
             Project repository and will not guess. Add the manifest if {slug} is one, or add it \
             to {DEPLOY_REPOSITORY_ENV} if it is a deploy repository this feature should leave alone.",
            project_repository::PROJECT_MANIFEST
        );
    };
    let parsed = crate::projects::manifest::parse(&manifest).map_err(|error| {
        anyhow!(
            "{} has an unreadable navigator.yaml: {error}",
            client.repository
        )
    })?;
    let project = parsed
        .project
        .filter(|project| !project.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "{} has no Project name in navigator.yaml",
                client.repository
            )
        })?;
    let host = parsed
        .host
        .filter(|host| !host.is_empty())
        .ok_or_else(|| anyhow!("{} has no host in navigator.yaml", client.repository))?;
    Ok(WorkflowTemplateScope::Project { project, host })
}

/// `main` everywhere in this workspace, per `docs/gitops.md`; the generated
/// workflows themselves push and gate against this same literal.
const DEFAULT_BASE_BRANCH: &str = "main";

/// The branch this reconciliation's generated-workflow updates land on,
/// named for the pin so repeated runs before the pull request merges commit
/// onto — and open a pull request for — the same branch instead of stacking a
/// new one per run.
fn workflow_update_branch(action_version: &str) -> String {
    format!("ops-github-setup/workflow-templates-{action_version}")
}

struct ProjectFileUpdate {
    path: String,
    content: String,
}

/// Commit every drifted generated Project file onto one branch and open one
/// pull request for them, rather than writing `main` directly.
///
/// Every other [`Action`] in this module reconciles GitHub-API-visible state
/// (a ruleset, a label, repository settings) that has no review history of
/// its own; a diff there simply *is* the desired state. `ci.yml`, `cd.yml`,
/// and `navigator.yaml` are different — they are tracked files on a repository
/// whose own ruleset requires a pull request and passing `ci` to change `main`.
/// Writing them directly would
/// either be rejected by the very ruleset this command maintains, or — on a
/// repository where that ruleset briefly is not yet applied — bypass it
/// outright. Neither is acceptable for a binding artifact this Firm's own
/// governance protects, so this opens an ordinary pull request
/// a human bumping the pin by hand would.
///
/// Retries reconcile each desired file against the existing branch, repairing
/// a partial prior attempt before ensuring one pull request is open for it.
async fn open_workflow_update_pull_request(
    client: &GitHubClient,
    action_version: &str,
    updates: &[ProjectFileUpdate],
) -> Result<()> {
    let branch = workflow_update_branch(action_version);
    let base_sha = client.default_branch_head_sha(DEFAULT_BASE_BRANCH).await?;
    client.create_branch(&branch, &base_sha).await?;
    for update in updates {
        let live = client
            .get_optional_file(
                &client.repo_path(&format!("/contents/{}?ref={branch}", update.path)),
            )
            .await?;
        if live
            .as_ref()
            .is_some_and(|(content, _)| content == &update.content)
        {
            continue;
        }
        client
            .put_file(
                &update.path,
                &branch,
                &format!("chore: pin {} to {action_version}", update.path),
                &update.content,
                live.as_ref().map(|(_, sha)| sha.as_str()),
            )
            .await?;
    }
    let url = client
        .open_pull_request(
            &format!("chore: pin Project release to {action_version}"),
            &branch,
            DEFAULT_BASE_BRANCH,
            &format!(
                "Reconciles this repository's generated workflow(s) against Navigator's \
                 `ci.yml`/`cd.yml` templates, `navigator.yaml` version, and canonical Agent Skills \
                 available from a matching release CLI, pinned to `{action_version}` — the exact \
                 change `navigator github setup` computed. This is a normal pull request: \
                 required checks and resolved review threads gate the squash merge.\n\n\
                 Updated: {}",
                updates
                    .iter()
                    .map(|update| update.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .await?;
    eprintln!("==> {url}");
    Ok(())
}

/// Reconcile GitHub settings for the explicitly named repository, pinning any
/// reconciled generated workflow to `action_version`.
///
/// `action_version` is resolved the same way
/// [`project_repository::scaffold`] defaults it — this binary's own confirmed
/// release, or an explicit override — and is validated only when a
/// [`WorkflowTemplateScope::Project`] actually needs it; a run aimed at
/// Navigator, the tap, or the deploy repository carries nothing to pin, and
/// must not be made to supply one anyway.
pub fn run(
    target: &RepositoryTarget,
    dry_run: bool,
    action_version: &str,
    workflow_home: &str,
) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("build tokio runtime")?
        .block_on(run_async(target, dry_run, action_version, workflow_home))
}

pub(crate) async fn run_async(
    target: &RepositoryTarget,
    dry_run: bool,
    action_version: &str,
    workflow_home: &str,
) -> Result<()> {
    tracing_subscriber::fmt::try_init().ok();
    let client = GitHubClient::from_env(target)?;
    reconcile(
        target.policy(),
        &client,
        dry_run,
        action_version,
        workflow_home,
    )
    .await
}

/// Confirm privacy before bootstrapping the Project's signed initial source.
pub(crate) async fn verify_private_project(target: &RepositoryTarget) -> Result<()> {
    let client = GitHubClient::with_token(target, &crate::projects::lifecycle::github_token()?)?;
    let repository: Repository = client.get_json(&client.repo_path("")).await?;
    ensure!(
        repository.private == Some(true),
        "Project repository must be private before source can be written"
    );
    Ok(())
}

/// Apply the Project's normal GitHub policy without proposing workflow updates.
pub(crate) async fn protect_project(target: &RepositoryTarget) -> Result<()> {
    let client = GitHubClient::with_token(target, &crate::projects::lifecycle::github_token()?)?;
    let policy = target.policy();
    reconcile_inner(
        policy,
        &client,
        false,
        None,
        project_repository::DEFAULT_WORKFLOW_HOME,
    )
    .await
}

/// Install a separate, non-bypassable review rule. The ordinary integrity
/// reconciler and its App-owned auto-merge lane continue to govern checks.
pub(crate) async fn require_review_team(
    target: &RepositoryTarget,
    team: &str,
    dry_run: bool,
) -> Result<()> {
    let client = GitHubClient::with_token(target, &crate::projects::lifecycle::github_token()?)?;
    let repository: Repository = client.get_json(&client.repo_path("")).await?;
    ensure!(
        repository.private == Some(true),
        "Project repository must be private"
    );
    ensure!(
        client.team_can_write(team).await?,
        "the review team needs write access to this repository"
    );
    let (org, _) = target
        .slug
        .split_once('/')
        .context("missing repository organization")?;
    let team_id = client.team_id(org, team).await?;
    install_review_rule(&client, team_id, dry_run).await
}

async fn install_review_rule(client: &GitHubClient, team_id: u64, dry_run: bool) -> Result<()> {
    let path = client.repo_path("/rulesets");
    let wanted = serde_json::json!({
        "name": "project-supervision", "target": "branch", "enforcement": "active",
        "bypass_actors": [],
        "conditions": {"ref_name": {"include": ["refs/heads/main"], "exclude": []}},
        "rules": [{"type": "pull_request", "parameters": {
            "required_approving_review_count": 1,
            "required_reviewers": [{"reviewer": {"type": "Team", "id": team_id},
                "minimum_approvals": 1, "file_patterns": ["**"]}],
            "dismiss_stale_reviews_on_push": true, "require_last_push_approval": true,
            "require_code_owner_review": false, "required_review_thread_resolution": true,
            "allowed_merge_methods": ["squash"]
        }}]
    });
    let mut page = 1;
    let existing = loop {
        let batch: Vec<RulesetSummary> = client
            .get_json(&format!(
                "{path}?includes_parents=false&per_page=100&page={page}"
            ))
            .await?;
        if let Some(rule) = batch.iter().find(|rule| rule.name == "project-supervision") {
            break Some(rule.id);
        }
        if batch.len() < 100 {
            break None;
        }
        page += 1;
    };
    let id = if let Some(id) = existing {
        id
    } else {
        if dry_run {
            println!("Would require review from the selected team on main.");
            return Ok(());
        }
        let url = client.url(&path);
        let created: RulesetSummary =
            parse_json(client.http.post(&url).json(&wanted).send().await?, &url).await?;
        created.id
    };
    let live: serde_json::Value = client.get_json(&format!("{path}/{id}")).await?;
    ensure!(
        review_rule_matches(&wanted, &live),
        "inspect the project-supervision ruleset: the selected team's approval is not verified"
    );
    println!("Verified the required review team on main.");
    Ok(())
}

fn review_rule_matches(wanted: &serde_json::Value, live: &serde_json::Value) -> bool {
    // GitHub returns additional default parameters and read-only fields.
    match wanted {
        serde_json::Value::Object(fields) => fields.iter().all(|(key, value)| {
            live.get(key)
                .is_some_and(|field| review_rule_matches(value, field))
        }),
        serde_json::Value::Array(items) => live.as_array().is_some_and(|fields| {
            items.len() == fields.len()
                && items
                    .iter()
                    .zip(fields)
                    .all(|(a, b)| review_rule_matches(a, b))
        }),
        _ => wanted == live,
    }
}

/// The read-only half of the workflow-content reconciliation: classify the
/// repository, and — only for a confirmed [`WorkflowTemplateScope::Project`]
/// — diff its live `ci.yml` and `cd.yml` against the desired templates and its
/// `navigator.yaml` version against the selected release. A matching release
/// CLI also plans its compiled-in canonical Agent Skills in the same update.
///
/// Split out of [`reconcile`] itself so that function stays one readable
/// sequence of "read, plan, report, write" rather than growing a second plan
/// inline; the validation and diffing here happen before a single [`Action`]
/// is added, on the same "read before any write" discipline as the
/// ruleset/label planning above it.
#[cfg(test)]
async fn plan_workflow_updates(
    client: &GitHubClient,
    policy: RepositoryPolicy,
    action_version: &str,
    workflow_home: &str,
) -> Result<Vec<ProjectFileUpdate>> {
    let scope = workflow_template_scope(client, policy).await?;
    plan_workflow_updates_in(client, &scope, action_version, workflow_home).await
}

/// [`plan_workflow_updates`] for a scope the caller has already classified, so
/// `reconcile` reads `navigator.yaml` once for both the workflow plan and the
/// Actions-access check.
async fn plan_workflow_updates_in(
    client: &GitHubClient,
    scope: &WorkflowTemplateScope,
    action_version: &str,
    workflow_home: &str,
) -> Result<Vec<ProjectFileUpdate>> {
    // Only a confirmed Project repository reaches the generated callers below.
    // `project`/`host` are not threaded into them, which read both from that
    // same manifest at gate time (LAW-46).
    let WorkflowTemplateScope::Project { .. } = scope else {
        return Ok(Vec::new());
    };
    let action_version = action_version.trim();
    if !crate::release::is_release_version(action_version) {
        let reason = if action_version.is_empty() {
            "no --action-version was given, and this build cannot confirm its own version is \
             one this repository has actually published (only a downloaded release binary, or \
             one built with NAVIGATOR_RELEASE_TAG set, can)"
        } else {
            "the given --action-version is not a release tag"
        };
        bail!(
            "{} is a confirmed Project repository, but its generated workflow(s) cannot be \
             reconciled: {reason}; pass --action-version {}",
            client.repository,
            project_repository::RELEASE_TAG_SHAPE,
        );
    }

    let mut updates = Vec::new();
    let gate_live = client
        .get_optional_text(
            &client.repo_path(&format!("/contents/{}", project_repository::WORKFLOW)),
        )
        .await?;
    if workflow_drifted(
        gate_live.as_deref(),
        &project_repository::workflow_for(workflow_home, action_version),
    ) {
        updates.push(ProjectFileUpdate {
            path: project_repository::WORKFLOW.to_string(),
            content: project_repository::workflow_for(workflow_home, action_version),
        });
    }
    let publish_live = client
        .get_optional_text(
            &client.repo_path(&format!("/contents/{}", project_repository::CD_WORKFLOW)),
        )
        .await?;
    if workflow_drifted(
        publish_live.as_deref(),
        &project_repository::cd_workflow_for(workflow_home, action_version),
    ) {
        updates.push(ProjectFileUpdate {
            path: project_repository::CD_WORKFLOW.to_string(),
            content: project_repository::cd_workflow_for(workflow_home, action_version),
        });
    }
    let manifest_path = project_repository::PROJECT_MANIFEST;
    let manifest_live = client
        .get_optional_text(&client.repo_path(&format!("/contents/{manifest_path}")))
        .await?
        .ok_or_else(|| {
            anyhow!(
                "{} lost its navigator.yaml during reconciliation",
                client.repository
            )
        })?;
    let manifest_desired = update_manifest_version(&manifest_live, action_version)?;
    if manifest_live != manifest_desired {
        updates.push(ProjectFileUpdate {
            path: manifest_path.to_string(),
            content: manifest_desired,
        });
    }
    // Skill bytes are baked into this CLI, unlike the workflow's tag string.
    // A different --action-version must not receive this build's skill bytes.
    if action_version == crate::commands::CLI_BUILD_VERSION {
        for (name, canonical) in project_repository::SYNCED_SKILLS {
            let path = format!(".agents/skills/{name}/SKILL.md");
            let live = client
                .get_optional_text(&client.repo_path(&format!("/contents/{path}")))
                .await?;
            if live.as_deref() != Some(*canonical) {
                updates.push(ProjectFileUpdate {
                    path,
                    content: (*canonical).to_string(),
                });
            }
        }
    } else {
        eprintln!(
            "canonical Agent Skills were not reconciled: run the {action_version} release CLI \
             to copy the skills matching that Project gate"
        );
    }
    Ok(updates)
}

/// [`workflow_template_scope`], except that the workflow home is classified by
/// being the home: it carries the reusable workflows rather than a Project
/// manifest, so asking it for `navigator.yaml` would only fail.
async fn classify_scope(
    client: &GitHubClient,
    policy: RepositoryPolicy,
    workflow_home: &str,
) -> Result<WorkflowTemplateScope> {
    if client.repository.eq_ignore_ascii_case(workflow_home) {
        return Ok(WorkflowTemplateScope::Excluded);
    }
    workflow_template_scope(client, policy).await
}

async fn set_actions_access(client: &GitHubClient, home: &str) -> Result<()> {
    client
        .put_json(
            &actions_access_path(home),
            &serde_json::json!({ "access_level": ACTIONS_ACCESS_ORGANIZATION }),
        )
        .await
}

/// The Actions access level a workflow home needs for the private Project
/// repositories of its organization to call its reusable workflows.
///
/// `organization` is the narrowest level that admits them; `user` admits only
/// the owner's own repositories and `none` admits nobody.
const ACTIONS_ACCESS_ORGANIZATION: &str = "organization";
/// GitHub's 422 message for the Actions-access endpoint on a public repository.
const ACCESS_POLICY_NOT_APPLICABLE: &str =
    "Access policy only applies to internal and private repositories";

fn actions_access_path(home: &str) -> String {
    format!("/repos/{home}/actions/permissions/access")
}

#[derive(Deserialize)]
struct ActionsAccess {
    access_level: String,
}

impl GitHubClient {
    /// `home`'s Actions access level, or `None` when the endpoint does not
    /// apply: GitHub answers 404 for a public repository, whose workflows any
    /// repository may call, so there is nothing to grant.
    async fn actions_access(&self, home: &str) -> Result<Option<String>> {
        let url = self.url(&actions_access_path(home));
        let response = self.http.get(&url).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        // A public home answers 422 rather than 404: the access policy applies
        // only to internal and private repositories, because any repository may
        // already call a public one's reusable workflows. Any other 422 is
        // still an error.
        if response.status() == reqwest::StatusCode::UNPROCESSABLE_ENTITY {
            let body = response.text().await.unwrap_or_default();
            if body.contains(ACCESS_POLICY_NOT_APPLICABLE) {
                return Ok(None);
            }
            bail!("GitHub API {url} returned 422 Unprocessable Entity: {body}");
        }
        let access: ActionsAccess = parse_json(response, &url).await?;
        Ok(Some(access.access_level))
    }
}

/// The Actions-access half of the plan.
///
/// * **The workflow home itself** is set to `organization` when it reads
///   `none` or `user`. A broader level (`enterprise`) is left alone: this never
///   narrows access. Needs a token with admin on the home, which
///   `GITHUB_TOKEN` inside Actions is not, so it is an operator step.
/// * **A Project repository** only *reads* the home, and refuses when it is
///   `none`, naming the exact fix. Writing another repository's setting from a
///   Project reconcile would be a write nobody asked for, so the fix is stated
///   rather than applied. `user` is left to the home's own reconcile.
/// * Anything else (Navigator itself, the tap, a deploy repository that is not
///   the home) plans nothing and reads nothing.
async fn plan_actions_access(
    client: &GitHubClient,
    scope: &WorkflowTemplateScope,
    workflow_home: &str,
) -> Result<Option<Action>> {
    if client.repository.eq_ignore_ascii_case(workflow_home) {
        return Ok(match client.actions_access(workflow_home).await? {
            Some(level) if level == "none" || level == "user" => Some(Action::SetActionsAccess {
                home: workflow_home.to_string(),
            }),
            _ => None,
        });
    }
    let WorkflowTemplateScope::Project { .. } = scope else {
        return Ok(None);
    };
    if client.actions_access(workflow_home).await?.as_deref() == Some("none") {
        bail!(
            "{workflow_home}'s Actions access is `none`, so {} cannot call its reusable \
             workflows. Fix it with an admin token, then re-run: `gh api -X PUT \
             repos/{workflow_home}/actions/permissions/access -f \
             access_level={ACTIONS_ACCESS_ORGANIZATION}` (or `navigator github setup \
             {workflow_home}`)",
            client.repository
        );
    }
    Ok(None)
}

/// Read every desired ruleset's live counterpart, positionally matched to
/// [`desired_rulesets`]'s own order, along with the live id of each one that
/// already exists.
///
/// Split out of [`reconcile`] purely to keep that function to one readable
/// sequence; the fail-closed check before each ruleset id is banked
/// ([`assert_no_required_check_dropped`]) still runs here, before any write,
/// on the same principle as everything else that reconcile reads first.
async fn read_live_rulesets(
    client: &GitHubClient,
    policy: RepositoryPolicy,
    actions_app_id: u64,
    path_reviewers: &[serde_json::Value],
    required_check_context: &str,
) -> Result<(HashMap<String, u64>, Vec<Option<RulesetPayload>>)> {
    let summaries: Vec<RulesetSummary> = client.get_json(&client.repo_path("/rulesets")).await?;
    let mut ruleset_ids = HashMap::new();
    if policy.branch_protections {
        if let Some(summary) = summaries
            .iter()
            .find(|summary| summary.name == REVIEW_RULESET_NAME)
        {
            let legacy: RulesetPayload = client
                .get_json(&client.repo_path(&format!("/rulesets/{}", summary.id)))
                .await?;
            // A disabled legacy gate is already converged. Remove only an
            // active gate so it cannot keep approvals in the auto-merge path.
            if legacy.enforcement == "active" {
                ruleset_ids.insert(REVIEW_RULESET_NAME.to_string(), summary.id);
            }
        }
    }
    let mut live_rulesets = Vec::new();
    for desired in desired_rulesets(
        policy,
        actions_app_id,
        path_reviewers,
        required_check_context,
    ) {
        let Some(summary) = summaries
            .iter()
            .find(|summary| summary.name == desired.name)
        else {
            live_rulesets.push(None);
            continue;
        };
        ruleset_ids.insert(desired.name.clone(), summary.id);
        let live: RulesetPayload = client
            .get_json(&client.repo_path(&format!("/rulesets/{}", summary.id)))
            .await?;
        // Before planning, and therefore before any write: an update PUTs the
        // whole desired payload, so a required check that is live but not
        // desired would be removed rather than kept.
        if !ruleset_matches(&desired, &live) {
            assert_no_required_check_dropped(&desired, &live)?;
        }
        live_rulesets.push(Some(live));
    }
    Ok((ruleset_ids, live_rulesets))
}

fn report_visibility_finding(dry_run: bool, policy: RepositoryPolicy, repository: &Repository) {
    if !dry_run {
        return;
    }
    let live = if repository.private == Some(true) {
        Visibility::Private
    } else {
        Visibility::Public
    };
    if live != policy.default_visibility {
        eprintln!(
            "==> visibility finding: live is {live:?}, organization default is {:?}; \
             this command never flips visibility (staging sample repositories are public by design)",
            policy.default_visibility
        );
    }
}

/// The status-check context this repository's `production` ruleset should
/// require — [`assert_required_check_job`]'s resolution, or the bare
/// [`REQUIRED_CHECK`] when the policy carries no branch protections at all,
/// since there is then no context to bind and no workflow to demand.
///
/// Run before any other write, on the same principle as every assertion in
/// [`reconcile`]: a repository that cannot satisfy the policy is left exactly
/// as it was rather than half-reconciled.
async fn resolve_required_check_context(
    policy: RepositoryPolicy,
    client: &GitHubClient,
    workflow_home: &str,
) -> Result<String> {
    if policy.branch_protections {
        assert_required_check_job(client, workflow_home).await
    } else {
        Ok(REQUIRED_CHECK.to_string())
    }
}

async fn reconcile(
    policy: RepositoryPolicy,
    client: &GitHubClient,
    dry_run: bool,
    action_version: &str,
    workflow_home: &str,
) -> Result<()> {
    reconcile_inner(policy, client, dry_run, Some(action_version), workflow_home).await
}

#[allow(clippy::too_many_lines)] // Plan, apply and read back the same repository policy.
async fn reconcile_inner(
    policy: RepositoryPolicy,
    client: &GitHubClient,
    dry_run: bool,
    action_version: Option<&str>,
    workflow_home: &str,
) -> Result<()> {
    let update_workflows = action_version.is_some();
    eprintln!("==> reconciling {}", client.repository);
    let url = client.url(&client.repo_path(""));
    let response = client.http.get(&url).send().await?;
    // App and fine-grained credentials may not advertise OAuth scopes.
    let lacks_workflow_scope = response
        .headers()
        .get("x-oauth-scopes")
        .and_then(|value| value.to_str().ok())
        .filter(|scopes| !scopes.trim().is_empty())
        .is_some_and(|scopes| !scopes.split(',').any(|scope| scope.trim() == "workflow"));
    let repository: Repository = parse_json(response, &url).await?;
    if !update_workflows {
        ensure!(
            repository.private == Some(true),
            "Project repository must be private before protection is reconciled"
        );
    }
    report_visibility_finding(dry_run, policy, &repository);
    let settings_policy = settings_posture(policy, &repository, client).await?;

    let required_check_context =
        resolve_required_check_context(policy, client, workflow_home).await?;

    // Read before planning, and before any write, for the same reason: the
    // required-check rule is built from this id, so a host that cannot answer
    // must stop the reconcile rather than have one guessed for it.
    let actions_app_id = actions_integration_id(client).await?;
    eprintln!("==> {ACTIONS_APP_SLUG:?} App on this host is id {actions_app_id}");

    let mut create_codeowners = false;
    let path_reviewers = if policy.assert_codeowners {
        let codeowners = if let Some(contents) = client
            .get_optional_text(&client.repo_path("/contents/.github/CODEOWNERS"))
            .await?
        {
            contents
        } else {
            ensure!(
                update_workflows,
                "restore .github/CODEOWNERS through a reviewed Project change before retrying setup"
            );
            create_codeowners = true;
            DEFAULT_CODEOWNERS.to_string()
        };
        let owners = assert_codeowners(&codeowners)?;
        assert_owners_resolve(client, &owners).await?;
        let reviewers = codeowners_path_reviewers(client, &codeowners).await?;
        eprintln!("==> CODEOWNERS verified");
        reviewers
    } else {
        Vec::new()
    };

    let (ruleset_ids, live_rulesets) = read_live_rulesets(
        client,
        policy,
        actions_app_id,
        &path_reviewers,
        &required_check_context,
    )
    .await?;
    let labels = if policy.labels.is_empty() {
        Vec::new()
    } else {
        client.get_all_labels().await?
    };
    let mut actions = plan_with_codeowners(
        policy,
        actions_app_id,
        &path_reviewers,
        &required_check_context,
        create_codeowners,
        RepositorySettings::from_live(&repository, &client.repository, settings_policy)?
            == desired_repository_settings(settings_policy),
        &live_rulesets,
        &labels,
    );
    if policy.branch_protections
        && ruleset_ids.contains_key(REVIEW_RULESET_NAME)
        && update_workflows
    {
        actions.push(Action::DeleteRuleset {
            name: REVIEW_RULESET_NAME.to_string(),
        });
    }
    if !update_workflows
        && actions
            .iter()
            .any(|action| matches!(action, Action::UpdateRuleset { .. }))
    {
        bail!("existing Project ruleset differs from the canonical policy; an authorized repository administrator must inspect it before changing protections");
    }
    actions.extend(deploy_environments::plan(policy, client).await?);

    // Read only, exactly like every other half of this reconcile: build the
    // desired content and compare it against the live file before a single
    // `Action` is added, so a repository this feature does not (yet) cover
    // ends the reconcile here rather than midway through the ruleset/label
    // writes above.
    let scope = classify_scope(client, policy, workflow_home).await?;
    let workflow_paths = if let Some(action_version) = action_version {
        plan_workflow_updates_in(client, &scope, action_version, workflow_home).await?
    } else {
        ensure!(
            matches!(scope, WorkflowTemplateScope::Project { .. }),
            "repository is not a recognized canonical Project"
        );
        Vec::new()
    };
    actions.extend(workflow_paths.iter().map(|update| Action::UpdateWorkflow {
        path: update.path.clone(),
    }));
    // Read before any write, like everything above: a Project repository whose
    // workflow home refuses it stops the run here, before a ruleset is touched.
    actions.extend(plan_actions_access(client, &scope, workflow_home).await?);

    report_reconciliation(&actions, &workflow_paths, dry_run, lacks_workflow_scope)?;
    if dry_run || actions.is_empty() {
        return Ok(());
    }
    if let Some(action_version) = action_version.filter(|_| !workflow_paths.is_empty()) {
        open_workflow_update_pull_request(client, action_version.trim(), &workflow_paths).await?;
    }
    for action in actions {
        if matches!(action, Action::UpdateWorkflow { .. }) {
            continue;
        }
        // Rulesets read only the gate half, which the narrowing leaves alone;
        // the settings write must match the comparison above.
        apply(
            settings_policy,
            actions_app_id,
            client,
            &ruleset_ids,
            &path_reviewers,
            &required_check_context,
            action,
        )
        .await?;
    }
    if !update_workflows {
        let repository: Repository = client.get_json(&client.repo_path("")).await?;
        ensure!(
            RepositorySettings::from_live(&repository, &client.repository, settings_policy)?
                == desired_repository_settings(settings_policy),
            "GitHub repository did not retain the Project merge settings"
        );
        let (_, live) = read_live_rulesets(
            client,
            policy,
            actions_app_id,
            &path_reviewers,
            &required_check_context,
        )
        .await?;
        ensure!(
            desired_rulesets(
                policy,
                actions_app_id,
                &path_reviewers,
                &required_check_context
            )
            .iter()
            .zip(live)
            .all(|(wanted, actual)| actual.is_some_and(|actual| ruleset_matches(wanted, &actual))),
            "GitHub repository did not retain Project branch protection"
        );
    }
    eprintln!("==> GitHub settings reconciled");
    Ok(())
}

fn report_reconciliation(
    actions: &[Action],
    workflow_paths: &[ProjectFileUpdate],
    dry_run: bool,
    lacks_workflow_scope: bool,
) -> Result<()> {
    if actions.is_empty() {
        eprintln!("==> GitHub settings already match the desired state");
        return Ok(());
    }
    if !dry_run
        && lacks_workflow_scope
        && workflow_paths
            .iter()
            .any(|update| update.path.starts_with(".github/workflows/"))
    {
        bail!(
            "the GitHub token lacks the `workflow` scope required to update workflow files. \
             Rerun with a token that can write workflows"
        );
    }
    for action in actions {
        eprintln!(
            "{} {}",
            if dry_run { "would" } else { "will" },
            action.description()
        );
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // One arm per `Action`, matched exhaustively.
async fn apply(
    policy: RepositoryPolicy,
    actions_app_id: u64,
    client: &GitHubClient,
    ruleset_ids: &HashMap<String, u64>,
    path_reviewers: &[serde_json::Value],
    required_check_context: &str,
    action: Action,
) -> Result<()> {
    match action {
        Action::CreateCodeowners => {
            client
                .put_json(
                    &client.repo_path("/contents/.github/CODEOWNERS"),
                    &serde_json::json!({
                        "message": "chore: add repository code owners",
                        "content": BASE64_STANDARD.encode(DEFAULT_CODEOWNERS),
                    }),
                )
                .await
        }
        Action::UpdateRepositorySettings => {
            client
                .patch_json(&client.repo_path(""), &desired_repository_settings(policy))
                .await
        }
        Action::CreateRuleset { name } => {
            client
                .post_json(
                    &client.repo_path("/rulesets"),
                    &ruleset_by_name(
                        policy,
                        actions_app_id,
                        path_reviewers,
                        required_check_context,
                        &name,
                    )?,
                )
                .await
        }
        Action::UpdateRuleset { name } => {
            let id = ruleset_ids
                .get(&name)
                .ok_or_else(|| anyhow!("no live id for ruleset {name}"))?;
            client
                .put_json(
                    &client.repo_path(&format!("/rulesets/{id}")),
                    &ruleset_by_name(
                        policy,
                        actions_app_id,
                        path_reviewers,
                        required_check_context,
                        &name,
                    )?,
                )
                .await
        }
        Action::DeleteRuleset { name } => {
            let id = ruleset_ids
                .get(&name)
                .ok_or_else(|| anyhow!("no live id for ruleset {name}"))?;
            let url = client.url(&client.repo_path(&format!("/rulesets/{id}")));
            let response = client.http.delete(&url).send().await?;
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
                Ok(())
            } else {
                bail!("GitHub DELETE {url} returned {}: {body}", status.as_u16())
            }
        }
        Action::CreateLabel { name } => {
            let desired = label_by_name(policy, &name)?;
            client
                .post_json(
                    &client.repo_path("/labels"),
                    &serde_json::json!({
                        "name": desired.name,
                        "description": desired.description,
                        "color": LABEL_COLOR,
                    }),
                )
                .await
        }
        Action::UpdateLabel { name } => {
            let desired = label_by_name(policy, &name)?;
            client
                .patch_json(
                    &client.repo_path(&format!(
                        "/labels/{}",
                        url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>()
                    )),
                    &serde_json::json!({
                        "new_name": desired.name,
                        "description": desired.description,
                    }),
                )
                .await
        }
        Action::UpdateDeployEnvironment { name } => deploy_environments::apply(client, &name).await,
        Action::SetActionsAccess { home } => set_actions_access(client, &home).await,
        // `reconcile` filters every `UpdateWorkflow` out of the plan handed to
        // this per-action loop and applies them all together through
        // `open_workflow_update_pull_request` instead — one pull request
        // covering all drifted Project files, never a direct write to `main`. Reaching this
        // arm means that filter was removed without also moving the write it
        // was protecting, so it fails closed rather than committing straight
        // to `main` on a gated repository's default branch.
        Action::UpdateWorkflow { path } => {
            bail!(
                "{path} must be applied through open_workflow_update_pull_request, not apply()'s \
                 direct-write loop"
            )
        }
    }
}

fn label_by_name(policy: RepositoryPolicy, name: &str) -> Result<&'static DesiredLabel> {
    policy
        .labels
        .iter()
        .find(|label| label.name == name)
        .ok_or_else(|| anyhow!("no desired label named {name}"))
}

fn desired_repository_settings(policy: RepositoryPolicy) -> RepositorySettings {
    RepositorySettings {
        allow_squash_merge: true,
        allow_merge_commit: false,
        allow_rebase_merge: false,
        allow_auto_merge: true,
        delete_branch_on_merge: true,
        squash_merge_commit_title: "PR_TITLE".to_string(),
        squash_merge_commit_message: "PR_BODY".to_string(),
        pull_request_creation_policy: "collaborators_only".to_string(),
        has_issues: false,
        has_projects: false,
        has_wiki: false,
        security_and_analysis: desired_security_and_analysis(policy),
    }
}

/// Push protection is asserted where the tree is readable by anyone, because
/// there a credential is compromised the moment it lands and deleting the
/// commit does not undo that. Refusing the push is the only mitigation that
/// happens before the disclosure.
fn desired_security_and_analysis(policy: RepositoryPolicy) -> Option<SecurityAndAnalysis> {
    policy.secret_scanning.then(|| SecurityAndAnalysis {
        secret_scanning: FeatureStatus {
            status: "enabled".to_string(),
        },
        secret_scanning_push_protection: FeatureStatus {
            status: "enabled".to_string(),
        },
    })
}

/// The name of the organization code-security configuration attached to this
/// repository with `enforcement: enforced`, or `None` when nothing enforced is
/// attached.
///
/// An enforced configuration owns secret scanning: GitHub answers 422 to any
/// repository-level write of it, so the settings PATCH would fail and take
/// every later action of the reconcile with it. GitHub answers 204 with no body
/// when no configuration is attached.
async fn enforced_security_configuration(client: &GitHubClient) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Attached {
        configuration: Option<Configuration>,
    }
    #[derive(Deserialize)]
    struct Configuration {
        name: String,
        enforcement: Option<String>,
    }
    let Some(body) = client
        .get_optional_text(&client.repo_path("/code-security-configuration"))
        .await?
    else {
        return Ok(None);
    };
    if body.trim().is_empty() {
        return Ok(None);
    }
    let attached: Attached = serde_json::from_str(&body)?;
    Ok(attached
        .configuration
        .filter(|configuration| configuration.enforcement.as_deref() == Some("enforced"))
        .map(|configuration| configuration.name))
}

/// The policy the settings half reconciles against: narrowed by
/// [`posture_for_live_visibility`], then with secret scanning left to the
/// organization when an enforced code-security configuration owns it. The rest
/// of the settings still reconcile.
async fn settings_posture(
    policy: RepositoryPolicy,
    repository: &Repository,
    client: &GitHubClient,
) -> Result<RepositoryPolicy> {
    let policy = posture_for_live_visibility(policy, repository);
    if !policy.secret_scanning {
        return Ok(policy);
    }
    let Some(name) = enforced_security_configuration(client).await? else {
        return Ok(policy);
    };
    eprintln!(
        "==> secret scanning is owned by the enforced organization configuration {name:?}; \
         not asserting it here"
    );
    Ok(RepositoryPolicy {
        secret_scanning: false,
        ..policy
    })
}

impl RepositorySettings {
    /// The live settings, in the shape the desired ones are written in, so the
    /// two compare with `==` and no field can be added to the payload without
    /// also being compared.
    ///
    /// # Errors
    ///
    /// When GitHub omitted the merge fields, which it does for a caller that
    /// cannot administer the repository. That is a permission answer rather
    /// than drift, and reconciling against a guess would report every such
    /// repository as needing an update it is not allowed to make.
    fn from_live(repository: &Repository, slug: &str, policy: RepositoryPolicy) -> Result<Self> {
        let missing = |field: &str| {
            anyhow!(
                "GitHub did not return {field:?} for {slug}, which it omits for a caller \
                 without admin access on the repository; `navigator github setup` needs admin \
                 there to read and reconcile its settings"
            )
        };
        Ok(Self {
            allow_squash_merge: repository
                .allow_squash_merge
                .ok_or_else(|| missing("allow_squash_merge"))?,
            allow_merge_commit: repository
                .allow_merge_commit
                .ok_or_else(|| missing("allow_merge_commit"))?,
            allow_rebase_merge: repository
                .allow_rebase_merge
                .ok_or_else(|| missing("allow_rebase_merge"))?,
            allow_auto_merge: repository
                .allow_auto_merge
                .ok_or_else(|| missing("allow_auto_merge"))?,
            delete_branch_on_merge: repository
                .delete_branch_on_merge
                .ok_or_else(|| missing("delete_branch_on_merge"))?,
            squash_merge_commit_title: repository
                .squash_merge_commit_title
                .clone()
                .ok_or_else(|| missing("squash_merge_commit_title"))?,
            squash_merge_commit_message: repository
                .squash_merge_commit_message
                .clone()
                .ok_or_else(|| missing("squash_merge_commit_message"))?,
            pull_request_creation_policy: repository
                .pull_request_creation_policy
                .clone()
                .ok_or_else(|| missing("pull_request_creation_policy"))?,
            has_issues: repository.has_issues,
            has_projects: repository.has_projects,
            has_wiki: repository.has_wiki,
            // Read against the same policy branch the desired side takes,
            // so the two compare with `==`. An omitted object is `disabled`
            // rather than a match: GitHub omits it for exactly the repository
            // that has never had push protection configured.
            security_and_analysis: desired_security_and_analysis(policy).map(|_| {
                let live = repository.security_and_analysis.as_ref();
                let status = |feature: Option<&FeatureStatus>| FeatureStatus {
                    status: feature
                        .map_or("disabled", |feature| feature.status.as_str())
                        .to_string(),
                };
                SecurityAndAnalysis {
                    secret_scanning: status(live.and_then(|live| live.secret_scanning.as_ref())),
                    secret_scanning_push_protection: status(
                        live.and_then(|live| live.secret_scanning_push_protection.as_ref()),
                    ),
                }
            }),
        })
    }
}

/// Every distinct owner named by a CODEOWNERS file, in first-seen order.
///
/// A rule is `<pattern> <owner>...`, so the first token is the path pattern and
/// every token after it is an owner. Comments and blank lines carry none.
fn codeowners_owners(contents: &str) -> Vec<String> {
    let mut owners: Vec<String> = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        for owner in line.split_whitespace().skip(1) {
            if !owners.iter().any(|seen| seen == owner) {
                owners.push(owner.to_string());
            }
        }
    }
    owners
}

fn assert_codeowners(contents: &str) -> Result<Vec<String>> {
    let owners = codeowners_owners(contents);
    if owners.is_empty() {
        bail!(".github/CODEOWNERS must contain at least one ownership rule");
    }
    Ok(owners)
}

/// Confirm every owner the file names can actually own a path in *this*
/// repository.
///
/// This validates the repository's ownership file independently of the merge
/// policy. GitHub silently drops a CODEOWNERS entry it cannot honor, so setup
/// reports invalid handles instead of treating the file as verified.
///
/// # Existing is not owning
///
/// This checked mere existence — `GET /users/{handle}` — and existence is the
/// wrong question. GitHub honors a CODEOWNERS owner only if that account has
/// **write access to this repository**; an account that exists and cannot write
/// here is dropped exactly like a misspelling.
///
/// The gap was not hypothetical. `navigator`'s own CODEOWNERS named `@nick`,
/// which is a real github.com account belonging to an unrelated person and not
/// a collaborator on the repository. `GET /users/nick` answered 200, this
/// assertion passed, and every path in the repository was unowned. A check that
/// cannot tell a stranger from a reviewer is not a fail-closed check, so it now
/// asks the question GitHub itself asks.
async fn assert_owners_resolve(client: &GitHubClient, owners: &[String]) -> Result<()> {
    for owner in owners {
        // An email owner cannot be resolved through the API — GitHub matches it
        // against the commit author address, not an account. Accept it.
        let Some(handle) = owner.strip_prefix('@') else {
            continue;
        };
        // A team owns paths here when the repository grants it push or admin.
        // The organization-level team may exist and still have no grant on this
        // repository, which is the team-shaped form of the same trap.
        if let Some((org, team)) = handle.split_once('/') {
            if !client.exists(&format!("/orgs/{org}/teams/{team}")).await? {
                bail!(
                    "CODEOWNERS names {owner}, which does not resolve to a team on this \
                     host ({}). Correct the handle to one that exists here.",
                    client.api_base,
                );
            }
            if !client.team_can_write(team).await? {
                bail!(
                    "CODEOWNERS names team {owner}, which exists but has no write grant \
                     on {}. GitHub honors a code owner only where that owner can write, \
                     so every path this rule covers is left unowned and \
                     `require_code_owner_review` would pass anyone's review. Grant the \
                     team push access, or name an owner that has it.",
                    client.repository,
                );
            }
        } else {
            if !client.exists(&format!("/users/{handle}")).await? {
                bail!(
                    "CODEOWNERS names {owner}, which does not resolve to a user on this \
                     host ({}). Correct the handle to one that exists here.",
                    client.api_base,
                );
            }
            let permission = client.collaborator_permission(handle).await?;
            if !matches!(permission.as_str(), "admin" | "write") {
                bail!(
                    "CODEOWNERS names {owner}, which is a real account on this host but \
                     has {permission:?} access to {} rather than write. GitHub honors a \
                     code owner only where that owner can write, so every path this rule \
                     covers is left unowned and `require_code_owner_review` would pass \
                     anyone's review — the file looks correct while gating nothing. Name \
                     a collaborator, or grant this one write access.",
                    client.repository,
                );
            }
        }
    }
    eprintln!(
        "==> CODEOWNERS owners can write here: {}",
        owners.join(", ")
    );
    Ok(())
}

/// The CODEOWNERS lines owned by a team, as `(pattern, org, team)`.
///
/// A line owned by a user only requests that user's review. A line that names
/// a team makes that team's approval a merge condition for the paths it
/// covers, so the rest of the repository keeps merging on green checks alone.
fn codeowners_team_lines(contents: &str) -> Vec<(String, String, String)> {
    let mut lines = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(pattern) = fields.next() else {
            continue;
        };
        for owner in fields {
            if let Some((org, team)) = owner.strip_prefix('@').and_then(|h| h.split_once('/')) {
                lines.push((pattern.to_string(), org.to_string(), team.to_string()));
            }
        }
    }
    lines
}

/// A CODEOWNERS pattern in the `.gitignore`-style form a ruleset's
/// `required_reviewers` rule takes: no leading slash, and a directory owns
/// everything beneath it.
fn ruleset_file_pattern(pattern: &str) -> String {
    let pattern = pattern.trim_start_matches('/');
    if pattern.ends_with('/') {
        format!("{pattern}**")
    } else {
        pattern.to_string()
    }
}

/// The ruleset's `required_reviewers` entries: one per team that owns paths
/// in CODEOWNERS, holding every pattern that team owns, each needing one
/// approval from a member of the team.
///
/// GitHub never counts a pull request author's own approval, so a team needs a
/// second member for its own members' changes to merge.
async fn codeowners_path_reviewers(
    client: &GitHubClient,
    contents: &str,
) -> Result<Vec<serde_json::Value>> {
    let mut teams: Vec<(String, String, Vec<String>)> = Vec::new();
    for (pattern, org, team) in codeowners_team_lines(contents) {
        let file_pattern = ruleset_file_pattern(&pattern);
        match teams.iter_mut().find(|(o, t, _)| *o == org && *t == team) {
            Some((_, _, patterns)) => {
                if !patterns.contains(&file_pattern) {
                    patterns.push(file_pattern);
                }
            }
            None => teams.push((org, team, vec![file_pattern])),
        }
    }
    let mut reviewers = Vec::new();
    for (org, team, file_patterns) in teams {
        reviewers.push(serde_json::json!({
            "file_patterns": file_patterns,
            "minimum_approvals": 1,
            "reviewer": {"id": client.team_id(&org, &team).await?, "type": "Team"}
        }));
    }
    Ok(reviewers)
}

/// Effective check-run names of every job in a workflow file.
///
/// A job reports under its `name:` when it sets one and under its key
/// otherwise, which is the same rule GitHub applies when it creates the check
/// run. This is only accurate for a job that runs its own steps — see
/// [`required_check_context_in`] for the caller shape, where the name a job
/// reports under and the context GitHub actually posts diverge.
fn workflow_job_check_names(workflow: &str) -> Result<Vec<String>> {
    let document: serde_yaml::Value =
        serde_yaml::from_str(workflow).context("parse the CI workflow as YAML")?;
    let Some(jobs) = document.get("jobs").and_then(serde_yaml::Value::as_mapping) else {
        bail!("the CI workflow defines no `jobs:` mapping");
    };
    Ok(jobs
        .iter()
        .filter_map(|(key, job)| {
            job.get("name")
                .and_then(serde_yaml::Value::as_str)
                .map(str::to_string)
                .or_else(|| key.as_str().map(str::to_string))
        })
        .collect())
}

/// The status-check context GitHub actually posts for the job spelled
/// [`REQUIRED_CHECK`] in `workflow`, resolved against `workflow_home`, or
/// `None` when it defines no such job.
///
/// An ordinary job — one that runs its own steps — posts under its own name,
/// exactly [`REQUIRED_CHECK`] ("ci"). A job that instead *calls* the reusable
/// `project-gate.yml` workflow (`uses:`
/// [`crate::projects::repository::gate_workflow_prefix`] of `workflow_home`)
/// posts no check run under its own name at all: a `uses:` job produces no
/// check run of its own, and GitHub instead posts one per job *inside* the
/// called workflow, named `"<caller job id> / <called job id>"`.
/// `project-gate.yml`'s own terminal job is spelled `ci` too (its `ci:` job,
/// gated on `verify`/`notation`/`documents`/`manifest`), so the context that
/// actually exists is `"ci / ci"` — the caller's job id, a `" / "`, and the
/// called workflow's own terminal job id.
pub(crate) fn required_check_context_in(
    workflow: &str,
    workflow_home: &str,
) -> Result<Option<String>> {
    let document: serde_yaml::Value =
        serde_yaml::from_str(workflow).context("parse the CI workflow as YAML")?;
    let Some(jobs) = document.get("jobs").and_then(serde_yaml::Value::as_mapping) else {
        bail!("the CI workflow defines no `jobs:` mapping");
    };
    let gate_prefix = crate::projects::repository::gate_workflow_prefix(workflow_home);
    for (key, job) in jobs {
        let name = job
            .get("name")
            .and_then(serde_yaml::Value::as_str)
            .map(str::to_string)
            .or_else(|| key.as_str().map(str::to_string));
        if name.as_deref() != Some(REQUIRED_CHECK) {
            continue;
        }
        let calls_reusable_gate = job
            .get("uses")
            .and_then(serde_yaml::Value::as_str)
            .is_some_and(|uses| uses.trim().starts_with(&gate_prefix));
        return Ok(Some(if calls_reusable_gate {
            format!("{REQUIRED_CHECK} / {REQUIRED_CHECK}")
        } else {
            REQUIRED_CHECK.to_string()
        }));
    }
    Ok(None)
}

/// Refuse to require a status check the repository never posts.
///
/// A `required_status_checks` rule naming a context that no job produces does
/// not fail loudly — GitHub simply waits for a check run that never arrives, so
/// every pull request sits permanently "Expected". Binding the gate to a
/// standard name is only safe if the standard is actually adopted, so this
/// checks the workflow before the ruleset is written rather than after someone
/// notices nothing can merge. Returns the context that is actually safe to
/// require — see [`required_check_context_in`] for why that can differ from
/// [`REQUIRED_CHECK`] itself.
async fn assert_required_check_job(client: &GitHubClient, workflow_home: &str) -> Result<String> {
    let mut inspected: Vec<(&str, Vec<String>)> = Vec::new();
    for path in CI_WORKFLOW_PATHS {
        let Some(workflow) = client
            .get_optional_text(&client.repo_path(&format!("/contents/{path}")))
            .await
            .with_context(|| format!("read {path} from {}", client.repository))?
        else {
            continue;
        };
        if let Some(context) = required_check_context_in(&workflow, workflow_home)? {
            eprintln!("==> {path} defines the required {REQUIRED_CHECK:?} job (posts {context:?})");
            return Ok(context);
        }
        let names = workflow_job_check_names(&workflow)?;
        inspected.push((path, names));
    }

    // Two different problems with two different fixes, so they are not one
    // message: a repository with no workflow at all has nothing to aggregate
    // yet, while one whose workflow exists but ends in some other job name has
    // adopted CI without adopting the convention the gate is matched by.
    if inspected.is_empty() {
        bail!(
            "none of {} exist in {}. The gate would then require a context nothing posts, \
             leaving every pull request stuck on an expected check. Add a workflow ending in \
             an aggregating job named {REQUIRED_CHECK:?} that `needs:` the real jobs, then \
             re-run.",
            CI_WORKFLOW_PATHS.join(" or "),
            client.repository,
        );
    }
    let found = inspected
        .iter()
        .map(|(path, names)| format!("{path}: {}", names.join(", ")))
        .collect::<Vec<_>>()
        .join("; ");
    bail!(
        "no workflow defines a job whose check run is named {REQUIRED_CHECK:?} \
         (found: {found}). The gate would then require a context nothing posts, leaving every \
         pull request stuck on an expected check. Add an aggregating job named \
         {REQUIRED_CHECK:?} that `needs:` the real jobs, then re-run.",
    )
}

/// The numeric id of the Actions App **on the host this run addresses**, read
/// from that host.
///
/// The id is per-host — the same App is a different number on one forge than on
/// another — and requiring the `ci` context under the wrong one binds the rule
/// to an App that never posts there. GitHub accepts such a rule
/// and reports it as present, so the gate silently matches nothing and every
/// pull request looks guarded while being unguarded. That is worse than no
/// ruleset, because nothing looks wrong.
///
/// So it is **asked for rather than asserted**. A table of host-to-id mappings
/// would be a second coordinate to keep true, and the failure mode of getting it
/// wrong is silent; the host already knows the answer. This is also the check
/// a human would run by hand:
///
/// ```text
/// gh api repos/<owner>/<repo>/commits/<sha>/check-runs \
///     --jq '.check_runs[] | "\(.name) \(.app.id) \(.app.slug)"'
/// ```
///
/// A failure here stops the reconcile rather than falling back to a guess:
/// there is no default, because a wrong id writes a gate that does not gate.
async fn actions_integration_id(client: &GitHubClient) -> Result<u64> {
    let app: App = client
        .get_json(&format!("/apps/{ACTIONS_APP_SLUG}"))
        .await
        .with_context(|| {
            format!(
                "read the {ACTIONS_APP_SLUG:?} App id from this host; the required \
                 {REQUIRED_CHECK:?} context is bound to it, and a wrong id would leave the \
                 ruleset matching nothing"
            )
        })?;
    Ok(app.id)
}

fn required_env(name: &'static str) -> Result<String> {
    optional_env(name).ok_or_else(|| anyhow!("missing env var: {name}"))
}

fn optional_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Two arbitrary App ids. They are deliberately *not* either real
    /// deployment's number: what these tests prove is that the id is carried
    /// from wherever it was read to the rule that requires the check, and a
    /// fixture pinning a real one would assert a coordinate instead of a
    /// behaviour.
    const TEST_ACTIONS_APP_ID: u64 = 4242;
    const TEST_EXTRA_CHECK_INTEGRATION_ID: u64 = 1234;

    /// The `CodeQL` job Navigator’s own gate also requires.
    fn codeql_check() -> serde_json::Value {
        serde_json::json!({
            "context": CODEQL_CHECK,
            "integration_id": TEST_ACTIONS_APP_ID
        })
    }
    const TEST_OTHER_APP_ID: u64 = 9931;

    #[tokio::test]
    async fn the_actions_app_id_is_read_from_the_host() {
        // The id is per-host and the host is the only authority on it, so it is
        // asked for rather than mapped from a name. A table of host-to-id pairs
        // would be a second coordinate to keep true, and getting it wrong fails
        // silently: the rule stays present and matches nothing.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/apps/{ACTIONS_APP_SLUG}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": TEST_ACTIONS_APP_ID})),
            )
            .mount(&server)
            .await;
        let client = test_client(&server);

        assert_eq!(
            actions_integration_id(&client).await.unwrap(),
            TEST_ACTIONS_APP_ID
        );
    }

    #[tokio::test]
    async fn a_host_that_cannot_name_its_actions_app_stops_the_reconcile() {
        // No fallback id. A guessed one writes a rule bound to an App that never
        // posts here, which reads as configured while gating nothing — strictly
        // worse than failing loudly.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/apps/{ACTIONS_APP_SLUG}")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let client = test_client(&server);

        let error = actions_integration_id(&client)
            .await
            .expect_err("a host that cannot answer must not yield a default id");
        assert!(
            format!("{error:#}").contains(ACTIONS_APP_SLUG),
            "the failure must name what it could not read, got: {error:#}"
        );
    }

    #[test]
    fn the_branch_ruleset_requires_ci_under_the_app_id_it_is_given() {
        // The id is threaded, not constant: the same policy reconciled against
        // two hosts must require the check under each host's own App.
        for id in [TEST_ACTIONS_APP_ID, TEST_OTHER_APP_ID] {
            let value =
                serde_json::to_value(desired_branch_ruleset(id, REQUIRED_CHECK, &[], &[])).unwrap();
            let checks = value["rules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|rule| rule["type"] == "required_status_checks")
                .expect("a required_status_checks rule");
            assert_eq!(
                checks["parameters"]["required_status_checks"][0]["integration_id"],
                serde_json::json!(id),
            );
        }
    }

    fn live_ruleset() -> RulesetPayload {
        let mut ruleset =
            desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[codeql_check()]);
        let pull_request = ruleset
            .rules
            .iter_mut()
            .find(|rule| rule.kind == "pull_request")
            .unwrap();
        pull_request.parameters = Some(serde_json::json!({
            "required_approving_review_count": 0,
            "dismiss_stale_reviews_on_push": false,
            "required_reviewers": [],
            "require_code_owner_review": false,
            "dismissal_restriction": {"enabled": false, "allowed_actors": []},
            "require_last_push_approval": false,
            "required_review_thread_resolution": true,
            "allowed_merge_methods": ["squash"]
        }));
        ruleset
    }

    fn matching_repository() -> Repository {
        Repository {
            allow_squash_merge: Some(true),
            allow_merge_commit: Some(false),
            allow_rebase_merge: Some(false),
            allow_auto_merge: Some(true),
            delete_branch_on_merge: Some(true),
            squash_merge_commit_title: Some("PR_TITLE".to_string()),
            squash_merge_commit_message: Some("PR_BODY".to_string()),
            pull_request_creation_policy: Some("collaborators_only".to_string()),
            has_issues: false,
            has_projects: false,
            has_wiki: false,
            private: Some(false),
            security_and_analysis: Some(LiveSecurityAndAnalysis {
                secret_scanning: Some(FeatureStatus {
                    status: "enabled".to_string(),
                }),
                secret_scanning_push_protection: Some(FeatureStatus {
                    status: "enabled".to_string(),
                }),
            }),
        }
    }

    /// Whether the live repository reads as already reconciled.
    fn settings_match(repository: &Repository, policy: RepositoryPolicy) -> bool {
        RepositorySettings::from_live(repository, "acme/navigator", policy)
            .is_ok_and(|live| live == desired_repository_settings(policy))
    }

    /// No actor may bypass the integrity gate, including the administrator.
    #[test]
    fn branch_ruleset_has_no_bypass_actors() {
        assert_eq!(
            desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]).bypass_actors,
            Vec::<serde_json::Value>::new(),
        );
    }

    /// No desired ruleset can impose a human approval requirement. The
    /// production ruleset remains the integrity gate and Navigator alone has
    /// the release-tag ruleset.
    #[test]
    fn no_desired_ruleset_requires_approval() {
        let names = |policy| {
            desired_rulesets(policy, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK)
                .into_iter()
                .map(|ruleset| ruleset.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(NAVIGATOR_POLICY), vec!["production", "release-tags"]);
        assert_eq!(names(COMMON_POLICY), vec!["production"]);
        for policy in [NAVIGATOR_POLICY, COMMON_POLICY, CLIENT_POLICY, TAP_POLICY] {
            for ruleset in desired_rulesets(policy, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK) {
                for rule in ruleset
                    .rules
                    .iter()
                    .filter(|rule| rule.kind == "pull_request")
                {
                    let parameters = rule.parameters.as_ref().expect("pull_request parameters");
                    assert!(
                        parameters
                            .get("required_approving_review_count")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or_default()
                            == 0,
                        "{} must not require approvals: {parameters}",
                        ruleset.name
                    );
                    assert_ne!(
                        parameters.get("require_code_owner_review"),
                        Some(&serde_json::Value::Bool(true)),
                        "{} must not require code-owner review",
                        ruleset.name
                    );
                    assert_ne!(
                        parameters.get("require_extra_approval_for_unattributed_changes"),
                        Some(&serde_json::Value::Bool(true)),
                        "{} must not require extra approval for unattributed changes",
                        ruleset.name
                    );
                }
            }
        }
    }

    #[test]
    fn desired_repository_settings_enable_auto_merge() {
        assert!(desired_repository_settings(COMMON_POLICY).allow_auto_merge);
        assert!(desired_repository_settings(CLIENT_POLICY).allow_auto_merge);
        assert!(desired_repository_settings(NAVIGATOR_POLICY).allow_auto_merge);
    }

    /// The Homebrew tap is governed by writing to it, and a rule that stops the
    /// write governs nothing.
    ///
    /// Its `main` is a machine-written log: one commit per Navigator release,
    /// pushed by the tap's own `bump` workflow after that workflow has installed
    /// and tested the formula it is about to publish. `pull_request` and
    /// `required_signatures` in the `production` ruleset each refuse that push
    /// outright — a runner's `git commit` is unsigned, and there is no reviewer
    /// for a mechanical digest bump — so a gated tap is a tap whose formula
    /// silently stops following releases. Three releases were lost that way
    /// before the ruleset came off.
    ///
    /// So the tap receives no rulesets at all. `desired_rulesets` never emits a
    /// `DeleteRuleset`, so an empty desired set also means a reconcile aimed
    /// here is a no-op rather than a removal — it cannot restore the gate, and
    /// it cannot take away one a human deliberately adds.
    #[test]
    fn the_tap_is_governed_by_writing_to_it_and_carries_no_rulesets() {
        assert_eq!(
            policy_for(TAP_SLUG),
            TAP_POLICY,
            "the tap must resolve to its own policy, not the common gate"
        );
        assert_eq!(
            policy_for("NEON-LAW/Homebrew-Navigator"),
            TAP_POLICY,
            "slugs are matched case-insensitively, as they are for Navigator itself"
        );
        assert!(
            desired_rulesets(TAP_POLICY, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK).is_empty(),
            "a ruleset on the tap refuses the bump push that is the tap's whole purpose"
        );
    }

    /// The tap must not trip an assertion written for a source repository.
    ///
    /// `reconcile` fails closed on a missing CODEOWNERS and on a missing `ci`
    /// job, and the tap has neither: it holds one formula and two workflows. Any
    /// policy that asserts them would abort a reconcile aimed here — which reads
    /// as the command refusing a repository it is in fact configured for.
    #[test]
    fn the_tap_asserts_nothing_a_publication_surface_cannot_have() {
        // Const blocks: every field is known at compile time, so these hold at
        // compile time too rather than waiting for the suite to run.
        const {
            assert!(
                !TAP_POLICY.assert_codeowners,
                "the tap has no CODEOWNERS, and no reviewer to name in one"
            );
        }
        const {
            assert!(
                !TAP_POLICY.branch_protections,
                "the `production` ruleset is what refuses the bump push"
            );
        }
        const {
            assert!(
                TAP_POLICY.labels.is_empty() && !TAP_POLICY.release_tags,
                "the tap cuts no release and runs no label automation"
            );
        }
    }

    #[test]
    fn codeowners_parses_every_owner_after_the_pattern() {
        let owners = codeowners_owners(
            "# comment\n\n* @nick\n/docs/ @nick @neon-law/counsel legal@example.com\n",
        );
        assert_eq!(
            owners,
            vec!["@nick", "@neon-law/counsel", "legal@example.com"],
            "owners are de-duplicated in first-seen order"
        );
    }

    #[test]
    fn codeowners_without_an_ownership_rule_is_rejected() {
        assert!(assert_codeowners("# only a comment\n\n").is_err());
        // A pattern with no owner is not an ownership rule.
        assert!(assert_codeowners("*\n").is_err());
    }

    /// The regression that motivated this assertion: a handle from one forge
    /// committed to a repository on another that shares no account namespace
    /// with it, where it resolves to nothing and GitHub therefore leaves every
    /// path unowned.
    #[tokio::test]
    async fn unresolvable_codeowner_fails_the_reconcile() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/shicholas"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let client = test_client(&server);
        let error = assert_owners_resolve(&client, &["@shicholas".to_string()])
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("@shicholas"), "{error}");
        assert!(error.contains("does not resolve"), "{error}");
    }

    /// Users, teams, and email owners each resolve the way GitHub matches them.
    #[tokio::test]
    async fn resolvable_codeowners_pass() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/nick"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/collaborators/nick/permission"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"permission": "admin"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/orgs/neon-law/teams/counsel"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        let first_page = (0..100)
            .map(|n| serde_json::json!({"slug": format!("team-{n}"), "permission": "pull"}))
            .collect::<Vec<_>>();
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/teams"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(first_page))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/teams"))
            .and(query_param("page", "2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([{"slug": "counsel", "permission": "push"}])),
            )
            .mount(&server)
            .await;
        let client = test_client(&server);
        // The email owner is accepted without a request: GitHub matches it
        // against the commit author address, not against an account.
        assert_owners_resolve(
            &client,
            &[
                "@nick".to_string(),
                "@neon-law/counsel".to_string(),
                "legal@example.com".to_string(),
            ],
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn team_owned_paths_become_required_reviewers() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/neon-law/teams/site"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": 7})))
            .mount(&server)
            .await;
        let client = test_client(&server);
        let reviewers = codeowners_path_reviewers(
            &client,
            "* @owner\n/site/ @neon-law/site\n/src/site.rs @neon-law/site\n",
        )
        .await
        .unwrap();
        assert_eq!(
            reviewers,
            vec![serde_json::json!({
                "file_patterns": ["site/**", "src/site.rs"],
                "minimum_approvals": 1,
                "reviewer": {"id": 7, "type": "Team"}
            })]
        );
    }

    #[tokio::test]
    async fn user_owned_paths_require_no_review() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let reviewers = codeowners_path_reviewers(&client, "* @owner\n*.md legal@example.com\n")
            .await
            .unwrap();
        assert!(reviewers.is_empty(), "{reviewers:?}");
    }

    /// An owner that exists and cannot write here is dropped by GitHub exactly
    /// like a misspelling, so it must fail the same way.
    ///
    /// This is the regression that made the check necessary rather than
    /// theoretical. `navigator`'s CODEOWNERS named `@nick`, a real github.com
    /// account belonging to an unrelated person whose permission on the
    /// repository is `read`. Existence-only resolution passed it, and every
    /// path in the repository was unowned while the file looked correct.
    #[tokio::test]
    async fn a_codeowner_who_cannot_write_here_fails_the_reconcile() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/nick"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/collaborators/nick/permission"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"permission": "read"})),
            )
            .mount(&server)
            .await;
        let client = test_client(&server);
        let error = assert_owners_resolve(&client, &["@nick".to_string()])
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("@nick"), "{error}");
        assert!(error.contains("read"), "{error}");
        assert!(error.contains("acme/navigator"), "{error}");
        // It must not be reported as a spelling problem: the handle is real.
        assert!(!error.contains("does not resolve"), "{error}");
    }

    /// A team with no grant on this repository is the team-shaped form of the
    /// same trap: the organization team exists, and GitHub still drops the rule.
    #[tokio::test]
    async fn a_codeowner_team_without_a_repository_grant_fails() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/neon-law/teams/counsel"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/teams"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let client = test_client(&server);
        let error = assert_owners_resolve(&client, &["@neon-law/counsel".to_string()])
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("@neon-law/counsel"), "{error}");
        assert!(error.contains("no write grant"), "{error}");
    }

    /// A 500 is not an absent account. Treating every non-200 as "missing"
    /// would turn an expired token into a confident, wrong claim that the
    /// repository's code owner does not exist.
    #[tokio::test]
    async fn a_failed_lookup_is_not_reported_as_a_missing_owner() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/nick"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let client = test_client(&server);
        let error = assert_owners_resolve(&client, &["@nick".to_string()])
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("500"), "{error}");
        assert!(!error.contains("does not resolve"), "{error}");
    }

    /// `required_signatures` applies to everyone because the branch gate has no
    /// bypass actor.
    #[test]
    fn branch_ruleset_still_requires_signatures_of_everyone() {
        let ruleset = desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]);
        assert!(ruleset
            .rules
            .iter()
            .any(|rule| rule.kind == "required_signatures"));
    }

    /// Release tags cannot be deleted, moved, or forced, and no actor is
    /// exempt. See `desired_tag_ruleset` for why that matters to a licensee.
    #[test]
    fn release_tag_ruleset_is_immutable_and_has_no_bypass() {
        let value = serde_json::to_value(desired_tag_ruleset()).unwrap();
        assert_eq!(value["name"], "release-tags");
        assert_eq!(value["target"], "tag");
        assert_eq!(value["enforcement"], "active");
        assert_eq!(value["bypass_actors"], serde_json::json!([]));
        assert_eq!(
            value["conditions"]["ref_name"]["include"],
            serde_json::json!(["refs/tags/[0-9]*.[0-9]*.[0-9]*"])
        );
        let kinds: Vec<&str> = value["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| rule["type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, vec!["deletion", "update", "non_fast_forward"]);
    }

    /// The ruleset must protect a `-hotfix.N` tag too, and it does so with no
    /// pattern change: GitHub matches `ref_name` conditions with fnmatch, whose
    /// `*` matches any character including `.` and `-`. That looseness is a
    /// liability for the workflow's own shape check — which is why `deploy.yml`
    /// anchors a real regex — but here it is exactly right: every tag the release
    /// workflow will ever accept is immutable.
    ///
    /// This is the property a licensee depends on. A hotfix publishes images and
    /// archives under its name, so a movable hotfix tag would let those bytes be
    /// relabelled after the fact.
    /// fnmatch semantics, narrowed to the `[0-9]` classes and `*` the
    /// release-tag pattern uses — enough to prove which tag shapes GitHub's
    /// `ref_name` condition covers.
    fn fnmatch(pattern: &[u8], name: &[u8]) -> bool {
        match pattern.first() {
            None => name.is_empty(),
            Some(b'*') => (0..=name.len()).any(|skip| fnmatch(&pattern[1..], &name[skip..])),
            Some(b'[') => {
                let close = pattern.iter().position(|&byte| byte == b']');
                match (close, name.first()) {
                    (Some(close), Some(&candidate)) => {
                        let class = &pattern[1..close];
                        let matched = class.windows(3).any(|window| {
                            window[1] == b'-' && candidate >= window[0] && candidate <= window[2]
                        });
                        matched && fnmatch(&pattern[close + 1..], &name[1..])
                    }
                    _ => false,
                }
            }
            Some(&literal) => match name.first() {
                Some(&candidate) if candidate == literal => fnmatch(&pattern[1..], &name[1..]),
                _ => false,
            },
        }
    }

    #[test]
    fn release_tag_ruleset_also_covers_hotfix_prereleases() {
        let value = serde_json::to_value(desired_tag_ruleset()).unwrap();
        let pattern = value["conditions"]["ref_name"]["include"][0]
            .as_str()
            .expect("the ruleset must include a tag pattern");
        let pattern = pattern
            .strip_prefix("refs/tags/")
            .expect("the pattern is scoped to tags");

        for tag in ["26.8.17", "26.8.18-hotfix.17", "26.12.25-hotfix.0"] {
            assert!(
                fnmatch(pattern.as_bytes(), tag.as_bytes()),
                "the release-tags ruleset must make {tag} immutable"
            );
        }
    }

    #[test]
    fn desired_ruleset_serializes_to_github_put_payload() {
        let value = serde_json::to_value(desired_branch_ruleset(
            TEST_ACTIONS_APP_ID,
            REQUIRED_CHECK,
            &[],
            &[],
        ))
        .unwrap();
        assert_eq!(value["name"], "production");
        assert_eq!(
            value["conditions"]["ref_name"]["include"],
            serde_json::json!(["~DEFAULT_BRANCH"])
        );
        assert_eq!(
            value["rules"][5]["parameters"]["required_approving_review_count"],
            0
        );
        assert_eq!(
            value["rules"][5]["parameters"]["require_code_owner_review"],
            false
        );
        assert_eq!(
            value["rules"][5]["parameters"]["required_review_thread_resolution"],
            true
        );
        assert_eq!(
            value["rules"].as_array().unwrap().len(),
            6,
            "ruleset carries exactly the six protected rules"
        );
    }

    /// The merge gate is the CI test job, bound to the App that actually posts
    /// it on this host.
    ///
    /// Both halves matter. A drifted *context* stops requiring the job that
    /// proves the workspace; a drifted *integration id* is worse, because the
    /// rule still looks present in the API while matching an App that never
    /// posts a check here — the gate reads as configured and enforces nothing.
    #[test]
    fn branch_ruleset_gates_on_the_ci_test_check() {
        let value = serde_json::to_value(desired_branch_ruleset(
            TEST_ACTIONS_APP_ID,
            REQUIRED_CHECK,
            &[],
            &[],
        ))
        .unwrap();
        let checks = value["rules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|rule| rule["type"] == "required_status_checks")
            .expect("the production ruleset must require a status check")["parameters"]
            ["required_status_checks"]
            .clone();

        assert_eq!(
            checks,
            serde_json::json!([
                {"context": REQUIRED_CHECK, "integration_id": TEST_ACTIONS_APP_ID}
            ]),
            "the merge gate is the `ci` aggregating job posted by GitHub Actions \
             ({TEST_ACTIONS_APP_ID}); the context must match a job's check-run \
             name in .github/workflows/ci.yml exactly"
        );
    }

    /// The required context is the same string on every administered
    /// repository. Per-repository check names are what let a rename unbind the
    /// gate silently.
    #[test]
    fn every_repository_requires_the_same_check_context() {
        let policy = COMMON_POLICY;
        let contexts = desired_rulesets(policy, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK)
            .into_iter()
            .flat_map(|ruleset| ruleset.rules)
            .filter(|rule| rule.kind == "required_status_checks")
            .map(|rule| rule.parameters.unwrap()["required_status_checks"][0]["context"].clone())
            .collect::<Vec<_>>();
        assert_eq!(contexts, vec![serde_json::json!("ci")], "{policy:?}");
    }

    /// LAW-10: a Project repository's thin `ci.yml` calls the reusable
    /// `project-gate.yml` workflow rather than running its own steps, so the
    /// context GitHub actually posts is `ci / ci`
    /// ([`required_check_context_in`]), not the bare `ci`
    /// [`assert_required_check_job`] binds a repository like Navigator's own
    /// to. `desired_rulesets` must carry whichever context it is given
    /// straight into the ruleset it writes.
    #[test]
    fn a_project_repository_requires_the_compound_reusable_workflow_context() {
        let contexts = desired_rulesets(COMMON_POLICY, TEST_ACTIONS_APP_ID, &[], "ci / ci")
            .into_iter()
            .flat_map(|ruleset| ruleset.rules)
            .filter(|rule| rule.kind == "required_status_checks")
            .map(|rule| rule.parameters.unwrap()["required_status_checks"][0]["context"].clone())
            .collect::<Vec<_>>();
        assert_eq!(contexts, vec![serde_json::json!("ci / ci")]);
    }

    /// Navigator's own `main` waits for the analysis job in its CI workflow.
    /// Other repositories keep the standard `ci` requirement.
    #[test]
    fn only_navigator_also_requires_the_codeql_check() {
        let checks = |policy| {
            desired_rulesets(policy, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK)
                .into_iter()
                .flat_map(|ruleset| ruleset.rules)
                .filter(|rule| rule.kind == "required_status_checks")
                .flat_map(|rule| {
                    rule.parameters.unwrap()["required_status_checks"]
                        .as_array()
                        .unwrap()
                        .clone()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            checks(NAVIGATOR_POLICY),
            vec![
                serde_json::json!({"context": "ci", "integration_id": TEST_ACTIONS_APP_ID}),
                serde_json::json!({
                    "context": CODEQL_CHECK,
                    "integration_id": TEST_ACTIONS_APP_ID
                }),
            ]
        );
        assert!(
            workflow_job_check_names(include_str!("../../.github/workflows/codeql.yml"))
                .unwrap()
                .iter()
                .any(|name| name == CODEQL_CHECK)
        );
        assert_eq!(
            checks(COMMON_POLICY),
            vec![serde_json::json!({"context": "ci", "integration_id": TEST_ACTIONS_APP_ID})]
        );
    }

    /// A live `production` ruleset that lacks the `codeql` check is drift:
    /// `navigator github setup` plans an update (and its dry run reports it), rather
    /// than treating a `ci`-only gate as converged.
    #[test]
    fn a_navigator_ruleset_without_the_codeql_check_is_drift() {
        let desired = desired_rulesets(NAVIGATOR_POLICY, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK);
        let branch = desired
            .iter()
            .find(|ruleset| ruleset.name == BRANCH_RULESET_NAME)
            .unwrap()
            .clone();
        assert!(ruleset_matches(&branch, &branch));
        let mut scan_job_only = branch.clone();
        scan_job_only
            .rules
            .retain(|rule| rule.kind != "code_scanning");
        let scanner = branch
            .rules
            .iter()
            .find(|rule| rule.kind == "code_scanning")
            .unwrap();
        assert_eq!(
            scanner.parameters.as_ref().unwrap()["code_scanning_tools"][0],
            serde_json::json!({
                "tool": "CodeQL",
                "alerts_threshold": "errors",
                "security_alerts_threshold": "high_or_higher"
            })
        );
        assert!(!ruleset_matches(&branch, &scan_job_only));
        let ci_only = desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]);
        assert!(!ruleset_matches(&branch, &ci_only));
        let tag = desired_tag_ruleset();
        assert_eq!(
            plan(
                NAVIGATOR_POLICY,
                TEST_ACTIONS_APP_ID,
                &[],
                REQUIRED_CHECK,
                true,
                &[Some(ci_only), Some(tag)],
                &[],
            ),
            vec![Action::UpdateRuleset {
                name: BRANCH_RULESET_NAME.to_string()
            }]
        );
    }

    /// The repository's own workflow satisfies the convention the policy
    /// requires. Without this the two drift apart in the direction that fails
    /// silently — the gate waits forever on a check nothing posts.
    #[test]
    fn this_repository_defines_the_required_check_job() {
        let workflow = include_str!("../../.github/workflows/ci.yml");
        let names = workflow_job_check_names(workflow).unwrap();
        assert!(
            names.iter().any(|name| name == REQUIRED_CHECK),
            "ci.yml must define a job whose check run is named {REQUIRED_CHECK:?}; found {names:?}"
        );
    }

    /// A copy-only PR still runs the required content gate. Only a change
    /// in Rust scope enables Clippy and the workspace test suite.
    #[test]
    fn this_repository_skips_the_rust_suite_when_the_pr_touches_no_rust() {
        let workflow = include_str!("../../.github/workflows/ci.yml");
        let parsed: serde_yaml::Value =
            serde_yaml::from_str(workflow).expect("ci.yml parses as YAML");
        let steps = parsed["jobs"]["rust"]["steps"].as_sequence().unwrap();
        let scope = steps
            .iter()
            .find(|step| step["id"] == "scope")
            .and_then(|step| step["run"].as_str())
            .expect("the Rust job classifies the Rust scope");
        let probe = format!(
            r#"git() {{ printf '%s\n' "$CHANGED_FILE"; }}
{scope}"#
        );
        let fixture = tempfile::tempdir().unwrap();
        let output_path = fixture.path().join("github-output");
        for (path, expected) in [("docs/example.md", false), ("cli/src/example.rs", true)] {
            let result = std::process::Command::new("bash")
                .args(["-c", &probe])
                .env("CHANGED_FILE", path)
                .env("GITHUB_OUTPUT", &output_path)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert_eq!(
                std::fs::read_to_string(&output_path).unwrap(),
                format!("rust={expected}\n")
            );
            std::fs::remove_file(&output_path).unwrap();
        }
        for name in ["cargo clippy", "cargo test with coverage"] {
            let step = steps.iter().find(|s| s["name"] == name).unwrap();
            assert_eq!(
                step["if"],
                "steps.scope.outputs.rust == 'true' && github.event.pull_request.draft == false"
            );
        }
        let content = steps
            .iter()
            .find(|s| s["name"] == "gate the content tree with navigator")
            .unwrap();
        assert_eq!(
            content["if"].as_str(),
            Some("github.event_name == 'pull_request'")
        );
        assert!(!workflow.contains("ops github check-signatures"));
    }

    /// A job reports under its `name:` when it sets one, and under its key
    /// otherwise — the same rule GitHub applies when it names the check run.
    #[test]
    fn workflow_job_names_prefer_the_explicit_name() {
        let names = workflow_job_check_names(
            "jobs:\n  rust:\n    name: cargo test (workspace)\n  ci:\n    runs-on: ubuntu-latest\n",
        )
        .unwrap();
        assert_eq!(names, vec!["cargo test (workspace)", "ci"]);
    }

    #[test]
    fn workflow_without_the_required_job_is_rejected() {
        let names = workflow_job_check_names(
            "jobs:\n  lint:\n    name: lint\n  verify:\n    name: verify\n",
        )
        .unwrap();
        assert!(!names.iter().any(|name| name == REQUIRED_CHECK));
    }

    /// GitHub returns rules in stored order, which differs between a ruleset
    /// this command created and one created by hand through REST. A permuted
    /// order is the same policy and must not read as drift, or reconciliation
    /// never converges.
    #[test]
    fn rule_order_is_not_drift() {
        let desired = desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]);
        let mut permuted = desired.clone();
        permuted.rules.reverse();
        assert!(ruleset_matches(&desired, &permuted));
        assert!(plan(
            COMMON_POLICY,
            TEST_ACTIONS_APP_ID,
            &[],
            REQUIRED_CHECK,
            true,
            &[Some(permuted)],
            &[]
        )
        .is_empty());
    }

    /// Reordering is forgiven; a changed rule is not.
    #[test]
    fn a_changed_rule_is_still_drift() {
        let desired = desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]);
        let mut weakened = desired.clone();
        weakened
            .rules
            .retain(|rule| rule.kind != "required_signatures");
        assert!(!ruleset_matches(&desired, &weakened));
    }

    #[test]
    fn planner_is_empty_for_identical_state() {
        let live = desired_rulesets(NAVIGATOR_POLICY, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK)
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>();
        assert!(plan(
            NAVIGATOR_POLICY,
            TEST_ACTIONS_APP_ID,
            &[],
            REQUIRED_CHECK,
            true,
            &live,
            &[]
        )
        .is_empty());
    }

    #[test]
    fn planner_reconciles_merge_settings_before_other_drift() {
        let live = desired_rulesets(COMMON_POLICY, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK)
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>();
        assert_eq!(
            plan(
                COMMON_POLICY,
                TEST_ACTIONS_APP_ID,
                &[],
                REQUIRED_CHECK,
                false,
                &live,
                &[]
            ),
            vec![Action::UpdateRepositorySettings]
        );
    }

    /// A repository that has never had the tag gate reconciled onto it plans a
    /// create rather than silently skipping the ruleset it could not find.
    #[test]
    fn planner_creates_a_missing_ruleset() {
        let live = vec![
            Some(desired_branch_ruleset(
                TEST_ACTIONS_APP_ID,
                REQUIRED_CHECK,
                &[],
                &[
                    codeql_check(),
                    serde_json::json!({
                        "context": "security-scan",
                        "integration_id": TEST_EXTRA_CHECK_INTEGRATION_ID
                    }),
                ],
            )),
            None,
            None,
        ];
        assert_eq!(
            plan(
                NAVIGATOR_POLICY,
                TEST_ACTIONS_APP_ID,
                &[],
                REQUIRED_CHECK,
                true,
                &live,
                &[]
            ),
            vec![Action::CreateRuleset {
                name: "release-tags".to_string()
            },]
        );
    }

    /// A policy carrying only the integrity ruleset — no release tags — so
    /// `desired_rulesets` yields exactly one `RulesetPayload`
    /// and a test can isolate a required-check context change from every
    /// other ruleset diff.
    const SINGLE_RULESET_POLICY: RepositoryPolicy = RepositoryPolicy {
        default_visibility: Visibility::Public,
        open_source_governance: false,
        release_tags: false,
        labels: &[],
        assert_codeowners: false,
        branch_protections: true,
        code_scanning: false,
        deploy_environments: false,
        secret_scanning: true,
    };

    /// LAW-10: a Project repository that already has its `production` ruleset
    /// — hand-bound to the bare `ci` before this fix, the only spelling the
    /// reconciler ever wrote — plans an update to the new `ci / ci` context,
    /// never a second, colliding create. The ruleset already exists by name;
    /// only the required-check context inside it is wrong.
    #[test]
    fn a_repository_bound_to_the_old_bare_context_plans_an_update_not_a_create() {
        let live = vec![Some(desired_branch_ruleset(
            TEST_ACTIONS_APP_ID,
            REQUIRED_CHECK,
            &[],
            &[],
        ))];
        assert_eq!(
            plan(
                SINGLE_RULESET_POLICY,
                TEST_ACTIONS_APP_ID,
                &[],
                "ci / ci",
                true,
                &live,
                &[]
            ),
            vec![Action::UpdateRuleset {
                name: "production".to_string()
            }]
        );
    }

    /// A label set with no production consumer — no policy carries labels
    /// today — used only to exercise `plan`'s label-diffing logic directly.
    const TEST_LABELS: [DesiredLabel; 4] = [
        DesiredLabel {
            name: "one",
            description: "first",
        },
        DesiredLabel {
            name: "two",
            description: "second",
        },
        DesiredLabel {
            name: "three",
            description: "third",
        },
        DesiredLabel {
            name: "four",
            description: "fourth",
        },
    ];

    #[test]
    fn planner_limits_drift_to_ruleset_and_label() {
        let policy = RepositoryPolicy {
            labels: &TEST_LABELS,
            ..NAVIGATOR_POLICY
        };
        let labels = vec![Label {
            name: "two".to_string(),
            description: Some("old description".to_string()),
        }];
        let live = vec![Some(live_ruleset()), Some(desired_tag_ruleset())];
        assert_eq!(
            plan(
                policy,
                TEST_ACTIONS_APP_ID,
                &[],
                REQUIRED_CHECK,
                true,
                &live,
                &labels
            ),
            vec![
                Action::UpdateRuleset {
                    name: "production".to_string()
                },
                Action::CreateLabel {
                    name: "one".to_string()
                },
                Action::UpdateLabel {
                    name: "two".to_string()
                },
                Action::CreateLabel {
                    name: "three".to_string()
                },
                Action::CreateLabel {
                    name: "four".to_string()
                },
            ]
        );
    }

    /// Navigator keeps its own policy; every other repository in a public
    /// organization resolves to the common one rather than being refused.
    #[test]
    fn policy_is_navigator_only_for_navigator() {
        assert_eq!(policy_for("neon-law/navigator"), NAVIGATOR_POLICY);
        assert_eq!(policy_for("NEON-LAW/Navigator"), NAVIGATOR_POLICY);
        for slug in [
            "neon-law/zed-navigator-lsp",
            "NEON-LAW/Neon-Law-Postgres",
            "neon-law-source-code/navigator-ux",
            // The pre-transfer slug no longer names Navigator: release-tag
            // protection follows the repository to `neon-law`.
            "neon-law-source-code/navigator",
        ] {
            assert_eq!(policy_for(slug), COMMON_POLICY, "{slug}");
        }
    }

    /// The two kinds of organization get different policies, and the client
    /// organization's default is private.
    ///
    /// This is the fork the move to a public forge made necessary. The same host
    /// holds the repository whose whole point is to be readable by anyone and
    /// the repository whose whole point is that it is not, so the organization
    /// has to be the question that decides publication — and the default has
    /// to be the safe direction, because the unsafe one publishes a client
    /// matter.
    #[test]
    fn the_two_organizations_get_different_policies() {
        let public = policy_for("neon-law/sample-transactional");
        let client = policy_for("a-deployment-org/cruller-v-prine");

        assert_ne!(public, client);
        assert_eq!(public.default_visibility, Visibility::Public);
        assert_eq!(client.default_visibility, Visibility::Private);
        assert!(public.open_source_governance);
        assert!(!client.open_source_governance);

        // The gate itself does not vary with the organization: a client
        // matter's source carries the same integrity rules.
        assert_eq!(client.branch_protections, public.branch_protections);
        assert_eq!(client.assert_codeowners, public.assert_codeowners);
        assert_eq!(client.release_tags, public.release_tags);
        assert!(client.labels.is_empty());
    }

    /// Every repository in a public organization defaults to public, and
    /// nothing outside them does.
    ///
    /// The case-insensitive halves matter: GitHub slugs are compared without
    /// case, and a lookalike owner that merely *starts with* a public
    /// organization is a different organization.
    #[test]
    fn only_the_public_organizations_default_to_public() {
        for slug in [
            NAVIGATOR_SLUG,
            TAP_SLUG,
            "NEON-LAW/anything",
            "NEON-LAW-SOURCE-CODE/navigator-ux",
        ] {
            assert_eq!(
                policy_for(slug).default_visibility,
                Visibility::Public,
                "{slug}"
            );
        }
        for slug in [
            "ux/core",
            "a-deployment-org/cruller-v-prine",
            "neon-law-evil/navigator",
            "neon-law-source-code-evil/navigator",
        ] {
            assert_eq!(
                policy_for(slug).default_visibility,
                Visibility::Private,
                "{slug}"
            );
        }
    }

    /// A client matter still private in `neon-law` keeps the client posture
    /// until it moves to Forgejo.
    ///
    /// The organization defaults to public, so the slug alone resolves to
    /// [`COMMON_POLICY`]; the live visibility narrows it back to exactly
    /// [`CLIENT_POLICY`], so the reconcile neither sends push protection (a 422
    /// without Advanced Security) nor treats the tree as published.
    #[test]
    fn a_private_client_repository_in_neon_law_keeps_the_client_policy() {
        let slug = "neon-law/cruller-v-prine";
        assert_eq!(policy_for(slug), COMMON_POLICY);

        let mut private = matching_repository();
        private.private = Some(true);
        let narrowed = posture_for_live_visibility(policy_for(slug), &private);
        assert_eq!(narrowed, CLIENT_POLICY);
        assert!(desired_security_and_analysis(narrowed).is_none());
        assert!(serde_json::to_value(desired_repository_settings(narrowed))
            .unwrap()
            .get("security_and_analysis")
            .is_none());

        // Narrowing touches only publication: Navigator's release tags and
        // the gate survive a private live repository.
        let navigator = posture_for_live_visibility(NAVIGATOR_POLICY, &private);
        assert!(navigator.release_tags && navigator.branch_protections);

        // A public live repository keeps the organization's answer.
        assert_eq!(
            posture_for_live_visibility(COMMON_POLICY, &matching_repository()),
            COMMON_POLICY
        );
    }

    /// No planned action writes visibility.
    ///
    /// The field is a creation-time default this command carries, not one it
    /// converges: `navigator github setup` is idempotent over repositories that
    /// already exist, and a run that flipped visibility would either publish a
    /// client matter or unpublish the product. Both are one-way doors, and
    /// neither is a policy difference to write.
    #[test]
    fn no_planned_action_writes_visibility() {
        // The planner's whole vocabulary, matched exhaustively: none of it is a
        // visibility write. Adding a variant that was one would stop compiling
        // here rather than shipping a one-way door.
        let writes_visibility = |action: &Action| match action {
            Action::CreateCodeowners
            | Action::UpdateRepositorySettings
            | Action::CreateRuleset { .. }
            | Action::UpdateRuleset { .. }
            | Action::DeleteRuleset { .. }
            | Action::CreateLabel { .. }
            | Action::UpdateLabel { .. }
            | Action::UpdateDeployEnvironment { .. }
            | Action::UpdateWorkflow { .. }
            | Action::SetActionsAccess { .. } => false,
        };
        for action in [
            Action::UpdateRepositorySettings,
            Action::CreateRuleset { name: "x".into() },
            Action::UpdateRuleset { name: "x".into() },
            Action::DeleteRuleset { name: "x".into() },
            Action::CreateLabel { name: "x".into() },
            Action::UpdateLabel { name: "x".into() },
            Action::UpdateDeployEnvironment { name: "x".into() },
            Action::UpdateWorkflow { path: "x".into() },
            Action::SetActionsAccess { home: "x/y".into() },
        ] {
            assert!(!writes_visibility(&action), "{action:?}");
        }

        // And the two organizations' policies differ in nothing the planner
        // reads, so a reconcile writes the same thing in either one.
        assert_eq!(
            plan(
                COMMON_POLICY,
                TEST_ACTIONS_APP_ID,
                &[],
                REQUIRED_CHECK,
                false,
                &[],
                &[]
            ),
            plan(
                CLIENT_POLICY,
                TEST_ACTIONS_APP_ID,
                &[],
                REQUIRED_CHECK,
                false,
                &[],
                &[]
            ),
        );
    }

    /// The governed host every test here supplies.
    ///
    /// Synthetic: the host is configuration, so this file spells no real forge
    /// host. What the tests prove is that the *configured* host is the boundary,
    /// which is a stronger claim than pinning one spelling of it.
    const A_GOVERNED_HOST: &str = "forge.example";

    /// A deployment's own organization. Synthetic for the same reason.
    const A_DEPLOYMENT_ORGANIZATION: &str = "a-deployment-org";

    /// A configured deployment governs both source organizations and its own.
    fn a_governed_forge() -> GovernedForge {
        GovernedForge {
            host: A_GOVERNED_HOST.to_string(),
            organizations: source_organizations()
                .into_iter()
                .chain(std::iter::once(A_DEPLOYMENT_ORGANIZATION.to_string()))
                .collect(),
        }
    }

    #[test]
    fn origin_remote_reduces_to_an_owner_name_slug() {
        for remote in [
            "https://forge.example/ux/core",
            "https://forge.example/ux/core.git",
            "https://nick@forge.example/ux/core.git",
            "git@forge.example:ux/core.git",
            "ssh://git@forge.example/ux/core",
        ] {
            assert_eq!(
                slug_from_remote(remote, A_GOVERNED_HOST).unwrap(),
                "ux/core",
                "{remote}"
            );
        }
    }

    /// The host is half the authorization boundary, so a remote off the governed
    /// host is refused before a token is read — including a lookalike that
    /// merely *contains* it.
    #[test]
    fn origin_remote_off_the_governed_host_is_refused() {
        for remote in [
            "https://elsewhere.example/neon-law/navigator.git",
            "git@elsewhere.example:neon-law/navigator.git",
            "https://forge.example.evil.test/neon-law/navigator.git",
        ] {
            let error = slug_from_remote(remote, A_GOVERNED_HOST)
                .unwrap_err()
                .to_string();
            assert!(error.contains(A_GOVERNED_HOST), "{remote}: {error}");
        }
    }

    /// LAW-56: the fleet-standard new-repository origin form
    /// (`ssh://git@ssh.<host>:443/owner/repo`) is a forge's own alternate SSH
    /// endpoint for a network that blocks port 22 — the same repositories
    /// the plain host names — and must resolve on the governed host, not be
    /// refused as a different one.
    #[test]
    fn the_ssh_over_443_alias_resolves_on_its_own_governed_host() {
        assert_eq!(
            slug_from_remote(
                &format!("ssh://git@ssh.{A_GOVERNED_HOST}:443/ux/core"),
                A_GOVERNED_HOST,
            )
            .unwrap(),
            "ux/core",
        );
        // The alias is specific to *its* governed host — it must not let a
        // remote onto an unrelated configured host through.
        assert!(
            slug_from_remote(
                &format!("ssh://git@ssh.{A_GOVERNED_HOST}:443/ux/core"),
                "another.example",
            )
            .is_err(),
            "ssh.<host> must not alias an unrelated governed host"
        );
    }

    /// A remote on *another* configured host is refused by the same rule.
    ///
    /// This is what makes the boundary configuration rather than a literal: the
    /// same remote is in scope under one configured host and refused under
    /// another, with no name written down in this file.
    #[test]
    fn the_boundary_follows_the_configured_host() {
        let remote = "https://one.example/ux/core.git";
        assert_eq!(slug_from_remote(remote, "one.example").unwrap(), "ux/core");
        assert!(slug_from_remote(remote, "another.example").is_err());
    }

    /// The organization is the other half, and it is the half a public forge
    /// made necessary.
    ///
    /// A host check alone admitted every repository on GitHub whose checkout
    /// happened to be the working directory. Both admissible organizations are
    /// accepted; a third is refused, and the refusal names the host and the
    /// organizations so an operator can see which half they are outside.
    #[test]
    fn a_repository_outside_both_organizations_is_refused() {
        let forge = a_governed_forge();

        for slug in [
            NAVIGATOR_SLUG,
            TAP_SLUG,
            "NEON-LAW/Navigator",
            "neon-law-source-code/navigator-ux",
            "a-deployment-org/cruller-v-prine",
            "A-DEPLOYMENT-ORG/cruller-v-prine",
        ] {
            assert!(forge.admits(slug), "{slug} must be admitted");
        }

        for slug in [
            "ux/core",
            "some-other-org/navigator",
            "neon-law-evil/navigator",
            "neon-law-source-code-evil/navigator",
        ] {
            assert!(!forge.admits(slug), "{slug} must be refused");
            let error = forge.refuse("the repository named", slug).to_string();
            assert!(error.contains(slug), "{slug}: {error}");
            assert!(error.contains(A_GOVERNED_HOST), "{slug}: {error}");
            assert!(error.contains(A_DEPLOYMENT_ORGANIZATION), "{slug}: {error}");
        }
    }

    /// A checkout operating no deployment governs both source organizations
    /// on the default host.
    ///
    /// This is the ordinary case for this command — a fresh clone, a laptop, a
    /// CI job reconciling the public repositories — and it is the case the old
    /// host-only boundary could not run at all, because it had no default and
    /// nothing had set the key.
    #[test]
    fn with_no_deployment_both_source_organizations_are_governed() {
        let forge = GovernedForge {
            host: cloud::workspace::DEFAULT_GIT_HOST.to_string(),
            organizations: source_organizations(),
        };
        assert!(forge.admits(NAVIGATOR_SLUG));
        assert!(forge.admits(TAP_SLUG));
        assert!(forge.admits("neon-law-source-code/navigator-ux"));
        assert!(!forge.admits("a-deployment-org/cruller-v-prine"));
        // Composed from the constant rather than spelled: `forge_coordinate_retired`
        // admits exactly one spelling of a forge host in this tree, and it is
        // that constant's own declaration.
        assert_eq!(
            forge.api_base(),
            format!("https://api.{}", cloud::workspace::DEFAULT_GIT_HOST)
        );
    }

    /// `navigator github setup` runs in a fresh clone that configures nothing, and
    /// targets the public forge.
    ///
    /// This is the case the command could not run at all before: `NAVIGATOR_GIT_HOST`
    /// had no default, so a laptop or a CI job that had not sourced a deployment
    /// config was refused by its own authorization boundary — while the one
    /// repository the boundary existed to protect was a repository on that same
    /// public forge, named by a constant in this file.
    #[test]
    fn a_fresh_clone_configures_nothing_and_targets_the_public_forge() {
        let forge = GovernedForge::from_lookup(|_| None)
            .expect("a checkout that configures nothing must resolve");
        assert_eq!(forge.host, cloud::workspace::DEFAULT_GIT_HOST);
        assert_eq!(forge.organizations, source_organizations());

        let target =
            RepositoryTarget::resolve_within(Some(NAVIGATOR_SLUG.to_string()), &forge, None)
                .expect("Navigator's own repository is governed from a fresh clone");
        assert_eq!(target.slug, NAVIGATOR_SLUG);
        assert_eq!(target.policy, NAVIGATOR_POLICY);
        assert_eq!(
            target.api_base,
            format!("https://api.{}", cloud::workspace::DEFAULT_GIT_HOST)
        );

        // And the same fresh clone refuses a repository outside the two
        // source organizations, before any token is read.
        let error =
            RepositoryTarget::resolve_within(Some("some-other-org/navigator".into()), &forge, None)
                .expect_err("a foreign organization is refused");
        assert!(error.to_string().contains("some-other-org/navigator"));
    }

    /// A misconfigured deployment does not quietly become a fresh clone.
    ///
    /// Falling back to the public organization here would look like success
    /// while governing less than asked, so the error names the key instead.
    #[test]
    fn a_misconfigured_deployment_fails_closed_naming_the_key() {
        let error = GovernedForge::from_lookup(|key| {
            (key == cloud::workspace::NAVIGATOR_GCP_PROJECT_ID).then(|| "neon-law".to_string())
        })
        .expect_err("a named deployment with no organization must not resolve")
        .to_string();
        assert!(
            error.contains(cloud::workspace::NAVIGATOR_GITHUB_ORG),
            "{error}"
        );
    }

    /// The public organization is the owner of [`NAVIGATOR_SLUG`], never a
    /// second constant that could drift from it.
    #[test]
    fn the_public_organization_is_derived_from_navigators_own_slug() {
        assert_eq!(
            NAVIGATOR_SLUG,
            format!("{}/navigator", public_organization())
        );
        assert!(TAP_SLUG.starts_with(&format!("{}/", public_organization())));
        assert_eq!(
            source_organizations(),
            vec!["neon-law".to_string(), "neon-law-source-code".to_string()]
        );
    }

    /// The API base follows the governed host, so a run can only ever talk to
    /// the host it is reconciling on.
    #[test]
    fn the_api_base_is_composed_from_the_governed_host() {
        assert_eq!(a_governed_forge().api_base(), "https://api.forge.example");
    }

    /// A URL passed where a slug belongs is an error, not the first two path
    /// segments of somebody else's repository.
    #[test]
    fn slug_argument_rejects_anything_but_owner_name() {
        assert_eq!(validate_slug("ux/core").unwrap(), "ux/core");
        assert_eq!(validate_slug("/ux/core/").unwrap(), "ux/core");
        for value in [
            "https://forge.example/neon-law-source-code/navigator",
            "neon-law",
            "a/b/c",
            "",
        ] {
            assert!(validate_slug(value).is_err(), "{value}");
        }
    }

    /// The common policy is the full gate minus only the release automation.
    #[test]
    fn the_common_policy_is_the_full_gate_without_release_automation() {
        let rulesets = desired_rulesets(COMMON_POLICY, TEST_ACTIONS_APP_ID, &[], REQUIRED_CHECK);
        assert_eq!(rulesets.len(), 1);
        assert!(rulesets[0].bypass_actors.is_empty());
        let checks = serde_json::to_value(&rulesets[0]).unwrap()["rules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|rule| rule["type"] == "required_status_checks")
            .unwrap()["parameters"]["required_status_checks"]
            .clone();
        // The same `ci` context as every other administered repository. What
        // that job runs there is that repository's business; what it is called
        // is the Firm's contract, so the gate never has to be re-pointed.
        assert_eq!(
            checks,
            serde_json::json!([{"context": REQUIRED_CHECK, "integration_id": TEST_ACTIONS_APP_ID}])
        );
        assert!(COMMON_POLICY.labels.is_empty());
        const { assert!(!COMMON_POLICY.release_tags) };
        assert!(rulesets
            .iter()
            .all(|ruleset| ruleset.name != REVIEW_RULESET_NAME));
    }

    #[tokio::test]
    async fn reconcile_writes_only_drifted_ruleset() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_reads(&server, &live_ruleset(), vec![]).await;
        Mock::given(method("PUT"))
            .and(path("/repos/acme/navigator/rulesets/7"))
            .and(header("authorization", "Bearer token"))
            // The id the mounted `/apps` read answers with, which is what
            // `reconcile` will have carried into the rule. Asserting the written
            // body against it is what proves the read reaches the write.
            .and(body_json(
                serde_json::to_value(desired_branch_ruleset(
                    TEST_ACTIONS_APP_ID,
                    REQUIRED_CHECK,
                    &[],
                    &[codeql_check()],
                ))
                .unwrap(),
            ))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        // NAVIGATOR_POLICY carries no labels, so no label endpoint should ever
        // be written; the server above mounts no PATCH/POST for `/labels*`, and
        // wiremock 404s an unmocked request.
        reconcile(
            NAVIGATOR_POLICY,
            &client,
            false,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn reconcile_deletes_an_existing_production_review_ruleset() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_reads_with_ci(
            &server,
            &desired_branch_ruleset(
                TEST_ACTIONS_APP_ID,
                REQUIRED_CHECK,
                &[],
                &[
                    codeql_check(),
                    serde_json::json!({
                        "context": "security-scan",
                        "integration_id": TEST_EXTRA_CHECK_INTEGRATION_ID
                    }),
                ],
            ),
            vec![],
            REQUIRED_CHECK_WORKFLOW,
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": 7, "name": "production"},
                {"id": 8, "name": "release-tags"},
                {"id": 9, "name": "production-review"}
            ])))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets/9"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "name": "production-review",
                "target": "branch",
                "enforcement": "active",
                "bypass_actors": [],
                "conditions": {"ref_name": {"exclude": [], "include": ["~DEFAULT_BRANCH"]}},
                "rules": [{"type": "pull_request", "parameters": {"required_approving_review_count": 1}}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets/8"))
            .respond_with(ResponseTemplate::new(200).set_body_json(desired_tag_ruleset()))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/repos/acme/navigator/rulesets/9"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        reconcile(
            NAVIGATOR_POLICY,
            &client,
            false,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
    }

    async fn mount_partial_update_retry(
        server: &MockServer,
        branch: &str,
        ci: &str,
        cd: &str,
        manifest: &str,
    ) {
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/git/ref/heads/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": {"sha": "base-sha"}
            })))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/repos/acme/navigator/git/refs"))
            .respond_with(ResponseTemplate::new(422).set_body_string("Reference already exists"))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::WORKFLOW
            )))
            .and(query_param("ref", branch))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": "ci-sha",
                "content": BASE64_STANDARD.encode(ci),
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::CD_WORKFLOW
            )))
            .and(query_param("ref", branch))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": "cd-sha",
                "content": BASE64_STANDARD.encode("stale cd"),
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::PROJECT_MANIFEST
            )))
            .and(query_param("ref", branch))
            .respond_with(ResponseTemplate::new(404))
            .mount(server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::CD_WORKFLOW
            )))
            .and(body_json(serde_json::json!({
                "message": format!("chore: pin {} to {FIXTURE_ACTION_VERSION}", project_repository::CD_WORKFLOW),
                "content": BASE64_STANDARD.encode(cd),
                "branch": branch,
                "sha": "cd-sha",
            })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::PROJECT_MANIFEST
            )))
            .and(body_json(serde_json::json!({
                "message": format!("chore: pin {} to {FIXTURE_ACTION_VERSION}", project_repository::PROJECT_MANIFEST),
                "content": BASE64_STANDARD.encode(manifest),
                "branch": branch,
            })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/repos/acme/navigator/pulls"))
            .respond_with(
                ResponseTemplate::new(422).set_body_string("A pull request already exists"),
            )
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn update_retry_repairs_partial_branch_and_reuses_open_pr() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let branch = workflow_update_branch(FIXTURE_ACTION_VERSION);
        let ci = "desired ci workflow";
        let cd = "desired cd workflow";
        let manifest = "version: 26.8.23\nproject:\n  name: acme\n";
        let updates = vec![
            ProjectFileUpdate {
                path: project_repository::WORKFLOW.to_string(),
                content: ci.to_string(),
            },
            ProjectFileUpdate {
                path: project_repository::CD_WORKFLOW.to_string(),
                content: cd.to_string(),
            },
            ProjectFileUpdate {
                path: project_repository::PROJECT_MANIFEST.to_string(),
                content: manifest.to_string(),
            },
        ];
        mount_partial_update_retry(&server, &branch, ci, cd, manifest).await;

        open_workflow_update_pull_request(&client, FIXTURE_ACTION_VERSION, &updates)
            .await
            .unwrap();
    }

    /// The read reaches the write: a published repository whose push protection
    /// is off draws exactly one settings `PATCH`, carrying the enabled payload.
    ///
    /// Every other half of the reconcile is mounted already-converged — the
    /// branch ruleset as `desired_branch_ruleset` builds it, and `NAVIGATOR_POLICY`
    /// carries no labels — so this server would 404 any write but the one
    /// asserted. The two unit tests above would both pass on a version where
    /// `from_live` and `desired_repository_settings` agreed with each other and
    /// neither reached GitHub; this is what rules that out.
    #[tokio::test]
    async fn a_public_repository_without_push_protection_is_patched() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_reads_with_repository(
            &server,
            &desired_branch_ruleset(
                TEST_ACTIONS_APP_ID,
                REQUIRED_CHECK,
                &[],
                &[
                    codeql_check(),
                    serde_json::json!({
                        "context": "security-scan",
                        "integration_id": TEST_EXTRA_CHECK_INTEGRATION_ID
                    }),
                ],
            ),
            vec![],
            REQUIRED_CHECK_WORKFLOW,
            live_repository_json("disabled"),
        )
        .await;
        Mock::given(method("PATCH"))
            .and(path("/repos/acme/navigator"))
            .and(header("authorization", "Bearer token"))
            .and(body_json(
                serde_json::to_value(desired_repository_settings(NAVIGATOR_POLICY)).unwrap(),
            ))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        reconcile(
            NAVIGATOR_POLICY,
            &client,
            false,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
    }

    /// Mounts the push-protection drift above, with an organization
    /// code-security configuration attached at `enforcement`.
    async fn mount_with_security_configuration(
        server: &MockServer,
        enforcement: &str,
        repository: serde_json::Value,
    ) {
        mount_reads_with_repository(
            server,
            &desired_branch_ruleset(
                TEST_ACTIONS_APP_ID,
                REQUIRED_CHECK,
                &[],
                &[
                    codeql_check(),
                    serde_json::json!({
                        "context": "security-scan",
                        "integration_id": TEST_EXTRA_CHECK_INTEGRATION_ID
                    }),
                ],
            ),
            vec![],
            REQUIRED_CHECK_WORKFLOW,
            repository,
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/code-security-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "state": "attached",
                "configuration": {"name": "org-config", "enforcement": enforcement}
            })))
            .mount(server)
            .await;
    }

    /// An enforced organization configuration owns secret scanning, and GitHub
    /// answers 422 to a repository-level write of it. Push-protection drift
    /// alone therefore draws no settings `PATCH`.
    #[tokio::test]
    async fn an_enforced_org_configuration_leaves_secret_scanning_alone() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_with_security_configuration(&server, "enforced", live_repository_json("disabled"))
            .await;
        Mock::given(method("PATCH"))
            .and(path("/repos/acme/navigator"))
            .respond_with(ResponseTemplate::new(422))
            .expect(0)
            .mount(&server)
            .await;

        reconcile(
            NAVIGATOR_POLICY,
            &client,
            false,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
    }

    /// Under an enforced configuration the rest of the settings still
    /// reconcile, with `security_and_analysis` left out of the body.
    #[tokio::test]
    async fn an_enforced_org_configuration_still_patches_other_settings() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let mut repository = live_repository_json("disabled");
        repository["has_wiki"] = serde_json::json!(true);
        mount_with_security_configuration(&server, "enforced", repository).await;
        let desired = serde_json::to_value(desired_repository_settings(RepositoryPolicy {
            secret_scanning: false,
            ..NAVIGATOR_POLICY
        }))
        .unwrap();
        assert!(desired.get("security_and_analysis").is_none());
        Mock::given(method("PATCH"))
            .and(path("/repos/acme/navigator"))
            .and(body_json(desired))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        reconcile(
            NAVIGATOR_POLICY,
            &client,
            false,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
    }

    /// An attached configuration that is not enforced leaves the repository
    /// free to set secret scanning, so the reconcile still asserts it.
    #[tokio::test]
    async fn an_unenforced_org_configuration_still_asserts_secret_scanning() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_with_security_configuration(&server, "unenforced", live_repository_json("disabled"))
            .await;
        Mock::given(method("PATCH"))
            .and(path("/repos/acme/navigator"))
            .and(body_json(
                serde_json::to_value(desired_repository_settings(NAVIGATOR_POLICY)).unwrap(),
            ))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        reconcile(
            NAVIGATOR_POLICY,
            &client,
            false,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn dry_run_never_writes() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_reads(&server, &live_ruleset(), Vec::new()).await;
        reconcile(
            NAVIGATOR_POLICY,
            &client,
            true,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method == wiremock::http::Method::GET));
    }

    /// A reconcile aimed at the tap must succeed, write nothing, and never even
    /// ask for what a tap does not have.
    ///
    /// This is the behaviour the carve-out exists for. Only three reads are
    /// mounted — the Actions App, the repository, and its ruleset list — so a
    /// request for CODEOWNERS or for `ci.yml` would 404 against this server and
    /// fail the reconcile. Passing therefore proves those assertions are skipped
    /// rather than merely satisfied.
    ///
    /// The live `production` ruleset in the list is the other half: the command
    /// emits no `DeleteRuleset`, so a gate a human deliberately adds here is
    /// left alone. Pointing this command at the tap is a no-op, not a fight.
    #[tokio::test]
    async fn a_reconcile_aimed_at_the_tap_writes_nothing_and_asserts_nothing() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path(format!("/apps/{ACTIONS_APP_SLUG}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": TEST_ACTIONS_APP_ID})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator"))
            .respond_with(ResponseTemplate::new(200).set_body_json(live_repository_json("enabled")))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id":7,"name":"production"},
            ])))
            .mount(&server)
            .await;

        reconcile(
            TAP_POLICY,
            &client,
            false,
            "",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert!(
            requests
                .iter()
                .all(|request| request.method == wiremock::http::Method::GET),
            "a tap reconcile must write nothing"
        );
        assert!(
            !requests
                .iter()
                .any(|request| request.url.path().contains("CODEOWNERS")
                    || request.url.path().contains("workflows/")),
            "a tap reconcile must not read a CODEOWNERS or a CI workflow it has no reason to have"
        );
    }

    #[tokio::test]
    async fn supervision_installs_a_team_rule_and_refuses_a_bypass_on_readback() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let rules = "/repos/acme/navigator/rulesets";
        Mock::given(method("GET"))
            .and(path(rules))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        install_review_rule(&client, 8, true).await.unwrap();
        Mock::given(method("POST"))
            .and(path(rules))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({"name":"project-supervision","id":18})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{rules}/18")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        assert!(install_review_rule(&client, 8, false).await.is_err());
        let requests = server.received_requests().await.unwrap();
        let request = requests
            .iter()
            .find(|req| req.method.as_str() == "POST")
            .unwrap();
        let wanted: serde_json::Value = request.body_json().unwrap();
        let mut live = wanted.clone();
        let params = &live["rules"][0]["parameters"];
        assert_eq!(params["required_reviewers"][0]["reviewer"]["id"], 8);
        assert_eq!(params["required_reviewers"][0]["minimum_approvals"], 1);
        assert_eq!(
            params["required_reviewers"][0]["file_patterns"],
            serde_json::json!(["**"])
        );
        assert_eq!(params["dismiss_stale_reviews_on_push"], true);
        live["rules"][0]["parameters"]["extra_default"] = false.into();
        assert!(review_rule_matches(&wanted, &live));
        live["bypass_actors"] = serde_json::json!([{"actor_type":"RepositoryRole"}]);
        assert!(!review_rule_matches(&wanted, &live));
    }

    fn test_client(server: &MockServer) -> GitHubClient {
        let http = reqwest::Client::builder()
            .default_headers({
                let mut headers = header::HeaderMap::new();
                headers.insert(
                    header::AUTHORIZATION,
                    header::HeaderValue::from_static("Bearer token"),
                );
                headers
            })
            .build()
            .unwrap();
        GitHubClient {
            http,
            api_base: server.uri(),
            repository: "acme/navigator".to_string(),
        }
    }

    /// A workflow that defines the aggregating `ci` job `assert_required_check_job`
    /// looks for, without being a Project `ci.yml` template.
    const REQUIRED_CHECK_WORKFLOW: &str =
        "jobs:\n  rust:\n    name: cargo test (workspace)\n  ci:\n    name: ci\n";

    async fn mount_reads(server: &MockServer, ruleset: &RulesetPayload, labels: Vec<Label>) {
        mount_reads_with_ci(server, ruleset, labels, REQUIRED_CHECK_WORKFLOW).await;
    }

    /// One live `GET /repos/{owner}/{repo}` body, reconciled apart from the
    /// push-protection status the caller names.
    fn live_repository_json(push_protection: &str) -> serde_json::Value {
        serde_json::json!({
            "allow_squash_merge": true,
            "allow_merge_commit": false,
            "allow_rebase_merge": false,
            "allow_auto_merge": true,
            "delete_branch_on_merge": true,
            "squash_merge_commit_title": "PR_TITLE",
            "squash_merge_commit_message": "PR_BODY",
            "pull_request_creation_policy": "collaborators_only",
            "has_issues": false,
            "has_projects": false,
            "has_wiki": false,
            "security_and_analysis": {
                "secret_scanning": {"status": "enabled"},
                "secret_scanning_push_protection": {"status": push_protection}
            },
        })
    }

    async fn mount_reads_with_ci(
        server: &MockServer,
        ruleset: &RulesetPayload,
        labels: Vec<Label>,
        ci_workflow: &str,
    ) {
        mount_reads_with_repository(
            server,
            ruleset,
            labels,
            ci_workflow,
            live_repository_json("enabled"),
        )
        .await;
    }

    #[tokio::test]
    async fn disabled_production_review_ruleset_is_already_converged() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": 9, "name": "production-review"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets/9"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "name": "production-review",
                "target": "branch",
                "enforcement": "disabled",
                "bypass_actors": [],
                "conditions": {"ref_name": {"exclude": [], "include": ["~DEFAULT_BRANCH"]}},
                "rules": [{"type": "pull_request", "parameters": {"required_approving_review_count": 1}}]
            })))
            .mount(&server)
            .await;

        let (ids, live) = read_live_rulesets(
            &client,
            NAVIGATOR_POLICY,
            TEST_ACTIONS_APP_ID,
            &[],
            REQUIRED_CHECK,
        )
        .await
        .unwrap();

        assert!(!ids.contains_key(REVIEW_RULESET_NAME));
        assert!(live.iter().all(Option::is_none));
    }

    async fn mount_reads_with_repository(
        server: &MockServer,
        ruleset: &RulesetPayload,
        labels: Vec<Label>,
        ci_workflow: &str,
        repository: serde_json::Value,
    ) {
        // The host names its own Actions App, and the required-check rule is
        // built from that id.
        Mock::given(method("GET"))
            .and(path(format!("/apps/{ACTIONS_APP_SLUG}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"id": TEST_ACTIONS_APP_ID})),
            )
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repository))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/.github/CODEOWNERS"))
            .respond_with(ResponseTemplate::new(200).set_body_string("* @owner\n"))
            .mount(server)
            .await;
        // The owner named above must resolve, or the review gate would be
        // written onto a repository where every path is in fact unowned.
        Mock::given(method("GET"))
            .and(path("/users/owner"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": 42})))
            .mount(server)
            .await;
        // Existing is not owning: the owner must be able to write here.
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/collaborators/owner/permission"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"permission": "admin"})),
            )
            .mount(server)
            .await;
        // The workflow must actually define the `ci` job the gate requires.
        // Accept is pinned to raw+json so a later Contents JSON mock for the
        // same path (blob sha on write) is not stolen by this stub.
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/ci.yml",
            ))
            .and(header("accept", "application/vnd.github.raw+json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(ci_workflow))
            .mount(server)
            .await;
        deploy_environments::tests::mount_converged(server, "acme/navigator").await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id":7,"name":"production"},
                {"id":8,"name":"release-tags"},
            ])))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets/7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(ruleset))
            .mount(server)
            .await;
        // Already reconciled, so only the branch gate above should ever be
        // written: this is what makes the test's name load-bearing.
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/rulesets/8"))
            .respond_with(ResponseTemplate::new(200).set_body_json(desired_tag_ruleset()))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/labels"))
            .respond_with(ResponseTemplate::new(200).set_body_json(labels))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn workspace_setup_refuses_to_write_missing_codeowners_to_protected_main() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let mut project = live_repository_json("enabled");
        project["private"] = serde_json::json!(true);
        mount_reads_with_repository(
            &server,
            &live_ruleset(),
            Vec::new(),
            REQUIRED_CHECK_WORKFLOW,
            project,
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/.github/CODEOWNERS"))
            .respond_with(ResponseTemplate::new(404))
            .with_priority(1)
            .expect(1)
            .mount(&server)
            .await;

        let error = reconcile_inner(
            CLIENT_POLICY,
            &client,
            false,
            None,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("through a reviewed Project change"));
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    /// LAW-10: `scaffold` writes `.github/workflows/ci.yml` as a thin caller
    /// of the reusable `project-gate.yml` workflow, whose one job is named
    /// `ci` but whose `uses:` means it posts no check run of its own — GitHub
    /// posts `ci / ci` instead (project-gate.yml's own terminal `ci:` job).
    /// The reconciler must bind the ruleset to that compound context, not the
    /// bare `ci` that never arrives.
    #[tokio::test]
    async fn required_check_job_accepts_the_scaffolded_ci_workflow() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/ci.yml",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                project_repository::workflow_for(
                    project_repository::DEFAULT_WORKFLOW_HOME,
                    FIXTURE_ACTION_VERSION,
                ),
            ))
            .mount(&server)
            .await;
        assert_eq!(
            assert_required_check_job(&client, project_repository::DEFAULT_WORKFLOW_HOME)
                .await
                .unwrap(),
            "ci / ci"
        );
    }

    /// The Navigator fixture — an ordinary aggregating job that runs its own
    /// steps rather than calling the reusable workflow — still binds the bare
    /// `ci` context. A retired `gate.yml` is still accepted when `ci.yml` is
    /// absent; this is that spelling.
    #[tokio::test]
    async fn required_check_job_accepts_a_retired_gate_yml() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/ci.yml",
            ))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/gate.yml",
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("jobs:\n  ci:\n    name: ci\n"),
            )
            .mount(&server)
            .await;
        assert_eq!(
            assert_required_check_job(&client, project_repository::DEFAULT_WORKFLOW_HOME)
                .await
                .unwrap(),
            "ci"
        );
    }

    #[tokio::test]
    async fn required_check_job_names_both_spellings_when_neither_exists() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        for workflow in ["ci.yml", "gate.yml"] {
            Mock::given(method("GET"))
                .and(path(format!(
                    "/repos/acme/navigator/contents/.github/workflows/{workflow}"
                )))
                .respond_with(ResponseTemplate::new(404))
                .mount(&server)
                .await;
        }
        let error = assert_required_check_job(&client, project_repository::DEFAULT_WORKFLOW_HOME)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("ci.yml"), "{error}");
        assert!(error.contains("gate.yml"), "{error}");
    }

    #[tokio::test]
    async fn required_check_job_refuses_a_workflow_without_the_aggregating_job() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/ci.yml",
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("jobs:\n  build:\n    name: build\n"),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/gate.yml",
            ))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let error = assert_required_check_job(&client, project_repository::DEFAULT_WORKFLOW_HOME)
            .await
            .unwrap_err()
            .to_string();
        // The job it did find is reported, because that is the fix: rename it or
        // add an aggregator, not "write some CI".
        assert!(error.contains("build"), "{error}");
    }

    #[tokio::test]
    async fn required_check_job_does_not_read_a_server_error_as_a_missing_workflow() {
        // A 500 or a revoked token must not look like "no workflow here", or the
        // gate would be bound on a repository whose workflows were never read.
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/ci.yml",
            ))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        // `{:#}` walks the context chain; the outermost layer is only
        // "read <path> from <repo>", so the status code lives one level down.
        let error = format!(
            "{:#}",
            assert_required_check_job(&client, project_repository::DEFAULT_WORKFLOW_HOME)
                .await
                .unwrap_err()
        );
        assert!(error.contains("500"), "{error}");
        assert!(
            !error.contains("none of"),
            "a 500 must not read as an absent workflow: {error}"
        );
    }

    #[tokio::test]
    async fn get_all_labels_follows_pagination_past_the_first_page() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let page_one = (0..100)
            .map(|index| Label {
                name: format!("filler-{index}"),
                description: None,
            })
            .collect::<Vec<_>>();
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/labels"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&page_one))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/labels"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"name": "triaged", "description": "any description"}
            ])))
            .mount(&server)
            .await;
        let labels = client.get_all_labels().await.unwrap();
        assert_eq!(labels.len(), 101);
        assert!(labels.iter().any(|label| label.name == "triaged"));
    }

    #[test]
    fn merge_settings_detects_drift() {
        let mut repository = matching_repository();
        repository.allow_rebase_merge = Some(true);
        assert!(!settings_match(&repository, NAVIGATOR_POLICY));
    }

    /// Issues, Projects, and the wiki are part of the reconciled state, not
    /// settings a human keeps in the GitHub UI.
    ///
    /// They were applied by hand across the Firm's repositories precisely
    /// because this command did not carry them, and the hand-application did
    /// not hold: one repository was surveyed with all three still on. Each is
    /// asserted separately so turning one of them into a no-op cannot pass on
    /// the strength of the other two.
    #[test]
    fn repository_features_are_reconciled() {
        for mutate in [
            (|repository: &mut Repository| repository.has_issues = true) as fn(&mut Repository),
            |repository: &mut Repository| repository.has_projects = true,
            |repository: &mut Repository| repository.has_wiki = true,
        ] {
            let mut repository = matching_repository();
            mutate(&mut repository);
            assert!(
                !settings_match(&repository, NAVIGATOR_POLICY),
                "a repository feature left on must plan an update"
            );
        }
        let desired = desired_repository_settings(NAVIGATOR_POLICY);
        assert!(!desired.has_issues);
        assert!(!desired.has_projects);
        assert!(!desired.has_wiki);
    }

    /// Secret-scanning push protection is asserted on every published
    /// repository, and an unset one reads as drift rather than as agreement.
    ///
    /// The absent-object case is the one that matters: GitHub omits
    /// `security_and_analysis` entirely for a repository that has never had it
    /// configured, so treating the omission as a match would leave exactly the
    /// repositories this reconcile exists for permanently unreconciled.
    #[test]
    fn public_repositories_require_push_protection() {
        for policy in [COMMON_POLICY, NAVIGATOR_POLICY, TAP_POLICY] {
            assert_eq!(policy.default_visibility, Visibility::Public);
            let value = serde_json::to_value(desired_repository_settings(policy)).unwrap();
            assert_eq!(
                value["security_and_analysis"]["secret_scanning_push_protection"]["status"],
                serde_json::json!("enabled"),
                "{value}"
            );
        }
        let mut absent = matching_repository();
        absent.security_and_analysis = None;
        assert!(
            !settings_match(&absent, COMMON_POLICY),
            "an omitted security_and_analysis must plan an update"
        );
        let mut disabled = matching_repository();
        disabled.security_and_analysis = Some(LiveSecurityAndAnalysis {
            secret_scanning: Some(FeatureStatus {
                status: "enabled".to_string(),
            }),
            secret_scanning_push_protection: Some(FeatureStatus {
                status: "disabled".to_string(),
            }),
        });
        assert!(
            !settings_match(&disabled, COMMON_POLICY),
            "push protection left off must plan an update"
        );
        // The live `neon-law/navigator` state after it went public: scanning
        // itself off. Push protection cannot hold without it, so the desired
        // payload enables both and the off state reads as drift.
        let mut unscanned = matching_repository();
        unscanned.security_and_analysis = Some(LiveSecurityAndAnalysis {
            secret_scanning: Some(FeatureStatus {
                status: "disabled".to_string(),
            }),
            secret_scanning_push_protection: Some(FeatureStatus {
                status: "enabled".to_string(),
            }),
        });
        assert!(
            !settings_match(&unscanned, COMMON_POLICY),
            "secret scanning left off must plan an update"
        );
        let value = serde_json::to_value(desired_repository_settings(COMMON_POLICY)).unwrap();
        assert_eq!(
            value["security_and_analysis"]["secret_scanning"]["status"],
            serde_json::json!("enabled"),
            "{value}"
        );
    }

    /// A client matter's repository is private, and patching
    /// `security_and_analysis` at a private repository without GitHub Advanced
    /// Security answers 422 rather than doing nothing. So the requirement is
    /// that the key is **absent** from the payload — a `null` there would fail
    /// the reconcile just as surely as an `"enabled"`.
    #[test]
    fn client_repositories_do_not_patch_security_settings() {
        assert_eq!(CLIENT_POLICY.default_visibility, Visibility::Private);
        let value = serde_json::to_value(desired_repository_settings(CLIENT_POLICY)).unwrap();
        assert!(
            value.get("security_and_analysis").is_none(),
            "a private repository's payload must omit the key entirely:\n{value}"
        );
        let mut repository = matching_repository();
        repository.private = Some(true);
        repository.security_and_analysis = None;
        assert!(
            settings_match(&repository, CLIENT_POLICY),
            "a private repository that says nothing about push protection is already reconciled"
        );
    }

    /// A feature toggle reaches GitHub in the same PATCH the merge settings
    /// use, because they are the same endpoint.
    #[test]
    fn repository_settings_payload_carries_the_feature_toggles() {
        let value = serde_json::to_value(desired_repository_settings(NAVIGATOR_POLICY)).unwrap();
        assert_eq!(value["has_issues"], serde_json::json!(false));
        assert_eq!(value["has_projects"], serde_json::json!(false));
        assert_eq!(value["has_wiki"], serde_json::json!(false));
        assert_eq!(value["allow_squash_merge"], serde_json::json!(true));
    }

    /// GitHub omits the merge fields for a caller without admin access rather
    /// than refusing the read, and the resulting `null` must be reported as
    /// the permission answer it is.
    ///
    /// Observed against a real repository: a token holding only `pull` on a
    /// repository reads `allow_squash_merge: null`. Typed as `bool` that was a
    /// serde decode error naming a field, which tells an operator nothing
    /// about what to fix.
    #[test]
    fn missing_merge_fields_report_the_permission_problem() {
        let repository: Repository = serde_json::from_value(serde_json::json!({
            "allow_squash_merge": null,
            "allow_merge_commit": null,
            "allow_rebase_merge": null,
            "allow_auto_merge": null,
            "delete_branch_on_merge": null,
            "squash_merge_commit_title": null,
            "squash_merge_commit_message": null,
            "pull_request_creation_policy": null,
            "has_issues": false,
            "has_projects": false,
            "has_wiki": false,
        }))
        .expect("a repository read without admin access still decodes");
        let error = RepositorySettings::from_live(&repository, "acme/sample", CLIENT_POLICY)
            .expect_err("settings that GitHub withheld are not drift")
            .to_string();
        assert!(error.contains("acme/sample"), "{error}");
        assert!(error.contains("admin access"), "{error}");
    }

    /// A ruleset already requiring a check this module does not know about is
    /// refused, not quietly rewritten without it.
    ///
    /// The live case: `neon-law/navigator`'s `production` requires
    /// `ci` and a second scan, and an update writes the whole desired payload, which
    /// names `ci` alone.
    #[test]
    fn a_live_required_check_is_never_dropped_silently() {
        let desired = desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]);
        let mut live = desired.clone();
        for live_rule in &mut live.rules {
            if live_rule.kind == "required_status_checks" {
                live_rule.parameters = Some(serde_json::json!({
                    "strict_required_status_checks_policy": false,
                    "do_not_enforce_on_create": false,
                    "required_status_checks": [
                        {"context": REQUIRED_CHECK, "integration_id": TEST_ACTIONS_APP_ID},
                        {"context": "security-scan", "integration_id": 57789}
                    ]
                }));
            }
        }
        let error = assert_no_required_check_dropped(&desired, &live)
            .expect_err("a live-only required check must stop the reconcile")
            .to_string();
        assert!(error.contains("security-scan"), "{error}");
        assert!(error.contains(BRANCH_RULESET_NAME), "{error}");
        // The context this module does own is not reported as dropped.
        assert!(!error.contains("requires 2 status check"), "{error}");
    }

    /// The guard is silent on the ordinary case, so it cannot make an
    /// already-converged repository unreconcilable.
    #[test]
    fn matching_required_checks_pass_the_guard() {
        let desired = desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]);
        assert!(assert_no_required_check_dropped(&desired, &desired.clone()).is_ok());
    }

    // ---------------------------------------------------------------------
    // ENG-378: generated `ci.yml`/`cd.yml` content reconciliation.
    // ---------------------------------------------------------------------

    const FIXTURE_ACTION_VERSION: &str = "26.8.23";

    #[test]
    fn is_deploy_repository_matches_the_configured_slug_case_insensitively() {
        let lookup = |key: &str| {
            (key == DEPLOY_REPOSITORY_ENV).then(|| "Neon-Law/Navigator-Deploy".to_string())
        };
        assert!(is_deploy_repository_within(
            "neon-law/navigator-deploy",
            lookup
        ));
        assert!(!is_deploy_repository_within(
            "neon-law/some-project",
            lookup
        ));
    }

    #[test]
    fn is_deploy_repository_is_false_when_unconfigured() {
        assert!(!is_deploy_repository_within(
            "neon-law/navigator-deploy",
            |_| None
        ));
    }

    #[test]
    fn workflow_drifted_is_exact_content_equality() {
        assert!(!workflow_drifted(Some("same"), "same"));
        assert!(workflow_drifted(Some("same "), "same"));
        assert!(workflow_drifted(None, "same"));
    }

    #[test]
    fn manifest_pin_update_changes_only_the_top_level_version() {
        let manifest = "version: 26.7.1\nproject:\n  name: acme\n  host: staging.neonlaw.com\nallowed_hosts:\n  example.com: approved\n";
        let updated = update_manifest_version(manifest, "26.8.23").unwrap();
        assert_eq!(
            updated,
            "version: 26.8.23\nproject:\n  name: acme\n  host: staging.neonlaw.com\nallowed_hosts:\n  example.com: approved\n"
        );
    }

    #[test]
    fn manifest_pin_update_adds_a_missing_top_level_version() {
        let manifest = "project:\n  name: acme\n  host: staging.neonlaw.com\n";
        assert_eq!(
            update_manifest_version(manifest, "26.8.23").unwrap(),
            "version: 26.8.23\nproject:\n  name: acme\n  host: staging.neonlaw.com\n"
        );
    }

    #[tokio::test]
    async fn matching_release_plan_includes_canonical_skills_and_preserves_custom_paths() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let version = crate::commands::CLI_BUILD_VERSION;
        let manifest = "version: 26.7.1\nproject:\n  name: acme\n  host: staging.neonlaw.com\n";
        for (file, contents) in [
            (
                project_repository::WORKFLOW,
                project_repository::workflow_for(
                    project_repository::DEFAULT_WORKFLOW_HOME,
                    version,
                ),
            ),
            (
                project_repository::CD_WORKFLOW,
                project_repository::cd_workflow_for(
                    project_repository::DEFAULT_WORKFLOW_HOME,
                    version,
                ),
            ),
            (project_repository::PROJECT_MANIFEST, manifest.to_string()),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/repos/acme/navigator/contents/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_string(contents))
                .mount(&server)
                .await;
        }
        let scope = WorkflowTemplateScope::Project {
            project: "acme".to_string(),
            host: "staging.neonlaw.com".to_string(),
        };
        let updates = plan_workflow_updates_in(
            &client,
            &scope,
            version,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
        assert_eq!(updates.len(), project_repository::SYNCED_SKILLS.len() + 1);
        let pinned_manifest = updates
            .iter()
            .find(|update| update.path == project_repository::PROJECT_MANIFEST)
            .unwrap();
        assert_eq!(
            pinned_manifest.content,
            update_manifest_version(manifest, version).unwrap()
        );
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(ResponseTemplate::new(200).set_body_string(&pinned_manifest.content))
            .with_priority(1)
            .mount(&server)
            .await;
        for (name, canonical) in project_repository::SYNCED_SKILLS {
            let file = format!(".agents/skills/{name}/SKILL.md");
            let update = updates.iter().find(|update| update.path == file).unwrap();
            assert_eq!(update.content, *canonical);
            Mock::given(method("GET"))
                .and(path(format!("/repos/acme/navigator/contents/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_string(*canonical))
                .mount(&server)
                .await;
        }
        let converged = plan_workflow_updates_in(
            &client,
            &scope,
            version,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
        assert!(
            converged.is_empty(),
            "matching skills must not create another update"
        );
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| {
                request.method == wiremock::http::Method::GET
                    && !request.url.path().contains("/custom/")
            }));
    }

    #[tokio::test]
    async fn plan_includes_workflows_and_manifest_pin_in_one_update() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let manifest = "version: 26.7.1\nproject:\n  name: acme\n  host: staging.neonlaw.com\n";
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(ResponseTemplate::new(200).set_body_string(manifest))
            .mount(&server)
            .await;
        for route in [
            "/repos/acme/navigator/contents/portal/package.json",
            "/repos/acme/navigator/contents/vite.config.ts",
        ] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(404))
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::WORKFLOW
            )))
            .and(header("accept", "application/vnd.github.raw+json"))
            .respond_with(ResponseTemplate::new(200).set_body_string("stale ci"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::CD_WORKFLOW
            )))
            .and(header("accept", "application/vnd.github.raw+json"))
            .respond_with(ResponseTemplate::new(200).set_body_string("stale cd"))
            .mount(&server)
            .await;

        let updates = plan_workflow_updates(
            &client,
            COMMON_POLICY,
            FIXTURE_ACTION_VERSION,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();

        assert_eq!(
            updates
                .iter()
                .map(|update| update.path.as_str())
                .collect::<Vec<_>>(),
            vec![
                project_repository::WORKFLOW,
                project_repository::CD_WORKFLOW,
                project_repository::PROJECT_MANIFEST,
            ]
        );
        assert_eq!(
            updates[2].content,
            update_manifest_version(manifest, FIXTURE_ACTION_VERSION).unwrap()
        );
    }

    /// Navigator's own repository is recognized by [`NAVIGATOR_POLICY`]
    /// without ever asking the host anything — no mock is mounted, so a
    /// stray request would fail this test by having nowhere to land.
    #[tokio::test]
    async fn workflow_template_scope_excludes_navigator_with_no_network_calls() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let scope = workflow_template_scope(&client, NAVIGATOR_POLICY)
            .await
            .unwrap();
        assert_eq!(scope, WorkflowTemplateScope::Excluded);
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    /// The tap is excluded the same way, by [`TAP_POLICY`] rather than by
    /// re-matching its slug.
    #[tokio::test]
    async fn workflow_template_scope_excludes_the_tap_with_no_network_calls() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let scope = workflow_template_scope(&client, TAP_POLICY).await.unwrap();
        assert_eq!(scope, WorkflowTemplateScope::Excluded);
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    /// A repository confirmed by `navigator.yaml`, with no `portal/`.
    #[tokio::test]
    async fn workflow_template_scope_confirms_a_project_repository_with_no_portal() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    "version: 26.8.23\nhost: staging.neonlaw.com\nproject: acme\n",
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/portal/package.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/vite.config.ts"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        assert!(matches!(
            workflow_template_scope(&client, COMMON_POLICY)
                .await
                .unwrap(),
            WorkflowTemplateScope::Project { .. }
        ));
    }

    /// A repository with a portal has the same workflow scope as one without:
    /// both generated callers are reconciled together.
    #[tokio::test]
    async fn workflow_template_scope_confirms_a_project_repository_with_a_portal() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    "version: 26.8.23\nhost: staging.neonlaw.com\nproject: acme\n",
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/portal/package.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/vite.config.ts"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        assert!(matches!(
            workflow_template_scope(&client, CLIENT_POLICY)
                .await
                .unwrap(),
            WorkflowTemplateScope::Project { .. }
        ));
    }

    /// A repository this command governs (`COMMON_POLICY`/`CLIENT_POLICY`) but
    /// that is neither Navigator, the tap, nor the deploy repository, and
    /// carries no manifest, is refused by name rather than silently skipped
    /// or silently treated as a Project repository.
    #[tokio::test]
    async fn workflow_template_scope_refuses_an_unverified_repository() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let error = workflow_template_scope(&client, COMMON_POLICY)
            .await
            .expect_err("a repository with no manifest must not be guessed at");
        let message = error.to_string();
        assert!(message.contains("acme/navigator"), "{message}");
        assert!(message.contains("navigator.yaml"), "{message}");
    }

    /// A drift-free repository plans no `UpdateWorkflow` action at all — the
    /// diff-detection half of ENG-378: a matching `ci.yml` leaves `reconcile`
    /// with nothing left to open a pull request for.
    #[tokio::test]
    async fn reconcile_plans_no_workflow_action_when_content_already_matches() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        let matching = project_repository::workflow_for(
            project_repository::DEFAULT_WORKFLOW_HOME,
            FIXTURE_ACTION_VERSION,
        );
        // `matching` is a thin caller of the reusable workflow, so the live
        // ruleset already administered against it requires the compound
        // "ci / ci" context, not the bare "ci" — see
        // `required_check_context_in`.
        mount_reads_with_ci(
            &server,
            &desired_branch_ruleset(TEST_ACTIONS_APP_ID, "ci / ci", &[], &[]),
            Vec::new(),
            &matching,
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    "version: 26.8.23\nhost: staging.neonlaw.com\nproject: acme\n",
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/portal/package.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/vite.config.ts"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/cd.yml",
            ))
            .and(header("accept", "application/vnd.github.raw+json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                project_repository::cd_workflow_for(
                    project_repository::DEFAULT_WORKFLOW_HOME,
                    FIXTURE_ACTION_VERSION,
                ),
            ))
            .mount(&server)
            .await;

        reconcile(
            COMMON_POLICY,
            &client,
            false,
            FIXTURE_ACTION_VERSION,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert!(
            requests
                .iter()
                .all(|request| request.method == wiremock::http::Method::GET),
            "a fully matching repository must write nothing"
        );
    }

    /// The other half: a `ci.yml` pinned to a stale version is drift, and
    /// `reconcile` opens a branch, commits the regenerated file, and opens a
    /// pull request for it rather than writing `main` directly.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn reconcile_opens_a_pull_request_when_ci_yml_is_pinned_to_a_stale_version() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("x-oauth-scopes", "repo, workflow")
                    .set_body_json(live_repository_json("enabled")),
            )
            .mount(&server)
            .await;
        let live_ci_yml =
            project_repository::workflow_for(project_repository::DEFAULT_WORKFLOW_HOME, "26.7.1");
        // Also a thin reusable-workflow caller (at a stale pin), so the live
        // ruleset requires "ci / ci" — see the matching comment above.
        mount_reads_with_ci(
            &server,
            &desired_branch_ruleset(TEST_ACTIONS_APP_ID, "ci / ci", &[], &[]),
            Vec::new(),
            &live_ci_yml,
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    "version: 26.8.23\nhost: staging.neonlaw.com\nproject: acme\n",
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/portal/package.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/vite.config.ts"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/cd.yml",
            ))
            .and(header("accept", "application/vnd.github.raw+json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                project_repository::cd_workflow_for(
                    project_repository::DEFAULT_WORKFLOW_HOME,
                    FIXTURE_ACTION_VERSION,
                ),
            ))
            .mount(&server)
            .await;
        let branch = workflow_update_branch(FIXTURE_ACTION_VERSION);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/git/ref/heads/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": {"sha": "base-sha"}
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/repos/acme/navigator/git/refs"))
            .and(body_json(serde_json::json!({
                "ref": format!("refs/heads/{branch}"),
                "sha": "base-sha",
            })))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::WORKFLOW
            )))
            .and(header("accept", "application/vnd.github+json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": "live-blob-sha",
                "content": BASE64_STANDARD.encode(&live_ci_yml),
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::WORKFLOW
            )))
            .and(body_json(serde_json::json!({
                "message": format!("chore: pin {} to {FIXTURE_ACTION_VERSION}", project_repository::WORKFLOW),
                "content": BASE64_STANDARD.encode(project_repository::workflow_for(project_repository::DEFAULT_WORKFLOW_HOME, FIXTURE_ACTION_VERSION)),
                "branch": branch,
                "sha": "live-blob-sha",
            })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/repos/acme/navigator/pulls"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "html_url": format!(
                    "https://{}/acme/navigator/pull/1",
                    cloud::workspace::DEFAULT_GIT_HOST
                )
            })))
            .expect(1)
            .mount(&server)
            .await;

        reconcile(
            COMMON_POLICY,
            &client,
            false,
            FIXTURE_ACTION_VERSION,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();
    }

    /// ENG-931's cross-organization Project fixture, at the reconciler level:
    /// `acme/navigator` — an organization other than `neon-law-source-code`,
    /// the same fixture slug every test in this module already uses — drifts
    /// against an alternate, always-public `--workflow-home`
    /// (`neon-law-source-code/navigator-actions`) rather than this
    /// repository. `reconcile` must plan and open a pull request pinning
    /// `ci.yml` to that alternate home's `uses:` prefix, and the ruleset it
    /// requires must still resolve to the compound `"ci / ci"` context —
    /// proving `required_check_context_in` recognizes a reusable-gate caller
    /// by the *given* `workflow_home`, not only by the hardcoded default one.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn reconcile_opens_a_pull_request_targeting_an_alternate_workflow_home() {
        const ALTERNATE_HOME: &str = "neon-law-source-code/navigator-actions";

        let server = MockServer::start().await;
        let client = test_client(&server);
        let live_ci_yml = project_repository::workflow_for(ALTERNATE_HOME, "26.7.1");
        mount_reads_with_ci(
            &server,
            &desired_branch_ruleset(TEST_ACTIONS_APP_ID, "ci / ci", &[], &[]),
            Vec::new(),
            &live_ci_yml,
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    "version: 26.8.23\nhost: staging.neonlaw.com\nproject: acme\n",
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/portal/package.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/vite.config.ts"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/repos/acme/navigator/contents/.github/workflows/cd.yml",
            ))
            .and(header("accept", "application/vnd.github.raw+json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                project_repository::cd_workflow_for(ALTERNATE_HOME, FIXTURE_ACTION_VERSION),
            ))
            .mount(&server)
            .await;
        let branch = workflow_update_branch(FIXTURE_ACTION_VERSION);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/git/ref/heads/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": {"sha": "base-sha"}
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/repos/acme/navigator/git/refs"))
            .and(body_json(serde_json::json!({
                "ref": format!("refs/heads/{branch}"),
                "sha": "base-sha",
            })))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::WORKFLOW
            )))
            .and(header("accept", "application/vnd.github+json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": "live-blob-sha",
                "content": BASE64_STANDARD.encode(&live_ci_yml),
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!(
                "/repos/acme/navigator/contents/{}",
                project_repository::WORKFLOW
            )))
            .and(body_json(serde_json::json!({
                "message": format!("chore: pin {} to {FIXTURE_ACTION_VERSION}", project_repository::WORKFLOW),
                "content": BASE64_STANDARD.encode(project_repository::workflow_for(
                    ALTERNATE_HOME,
                    FIXTURE_ACTION_VERSION,
                )),
                "branch": branch,
                "sha": "live-blob-sha",
            })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/repos/acme/navigator/pulls"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "html_url": format!(
                    "https://{}/acme/navigator/pull/1",
                    cloud::workspace::DEFAULT_GIT_HOST
                )
            })))
            .expect(1)
            .mount(&server)
            .await;

        reconcile(
            COMMON_POLICY,
            &client,
            false,
            FIXTURE_ACTION_VERSION,
            ALTERNATE_HOME,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_token_without_workflow_scope_can_preview_but_cannot_write() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("x-oauth-scopes", "repo, read:org")
                    .set_body_json(live_repository_json("disabled")),
            )
            .mount(&server)
            .await;
        mount_reads(
            &server,
            &desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]),
            Vec::new(),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(
                    "version: 26.8.23\nhost: staging.neonlaw.com\nproject: acme\n",
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/portal/package.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/vite.config.ts"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        reconcile(
            COMMON_POLICY,
            &client,
            true,
            FIXTURE_ACTION_VERSION,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap();

        let error = reconcile(
            COMMON_POLICY,
            &client,
            false,
            FIXTURE_ACTION_VERSION,
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("lacks the `workflow` scope"),
            "{error}"
        );

        let requests = server.received_requests().await.unwrap();
        assert!(
            requests
                .iter()
                .all(|request| request.method == wiremock::http::Method::GET
                    && !request.url.path().contains("/git/ref")),
            "preflight must refuse before preparing a branch or writing settings"
        );
    }

    /// A confirmed Project repository with no `--action-version` this build
    /// can vouch for stops the reconcile rather than emitting a gate pinned
    /// to `main`, `latest`, or empty.
    #[tokio::test]
    async fn reconcile_refuses_an_unresolvable_action_version_on_a_project_repository() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_reads(
            &server,
            &desired_branch_ruleset(TEST_ACTIONS_APP_ID, REQUIRED_CHECK, &[], &[]),
            Vec::new(),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/navigator.yaml"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("host: staging.neonlaw.com\nproject: acme\n"),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/portal/package.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/contents/vite.config.ts"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let error = reconcile(
            COMMON_POLICY,
            &client,
            false,
            "main",
            project_repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
        .expect_err("`main` must never be accepted as an action_version");
        assert!(error.to_string().contains("release tag"), "{error}");
    }

    fn project_scope() -> WorkflowTemplateScope {
        WorkflowTemplateScope::Project {
            project: "acme".to_string(),
            host: "staging.neonlaw.com".to_string(),
        }
    }

    async fn mount_access(server: &MockServer, home: &str, level: &str) {
        Mock::given(method("GET"))
            .and(path(format!("/repos/{home}/actions/permissions/access")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "access_level": level })),
            )
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn the_workflow_home_with_no_actions_access_is_set_to_organization() {
        for level in ["none", "user"] {
            let server = MockServer::start().await;
            let client = test_client(&server);
            mount_access(&server, "acme/navigator", level).await;
            let action =
                plan_actions_access(&client, &WorkflowTemplateScope::Excluded, "acme/navigator")
                    .await
                    .unwrap();
            assert_eq!(
                action,
                Some(Action::SetActionsAccess {
                    home: "acme/navigator".to_string()
                }),
                "{level}"
            );
            assert_eq!(
                action.unwrap().description(),
                "set Actions access on acme/navigator to organization"
            );
        }
    }

    #[tokio::test]
    async fn the_workflow_home_is_never_narrowed_and_a_public_home_is_left_alone() {
        for level in ["organization", "enterprise"] {
            let server = MockServer::start().await;
            let client = test_client(&server);
            mount_access(&server, "acme/navigator", level).await;
            assert_eq!(
                plan_actions_access(&client, &WorkflowTemplateScope::Excluded, "acme/navigator")
                    .await
                    .unwrap(),
                None,
                "{level}"
            );
        }
        // A public repository answers 404: nothing to grant.
        let server = MockServer::start().await;
        let client = test_client(&server);
        assert_eq!(
            plan_actions_access(&client, &WorkflowTemplateScope::Excluded, "acme/navigator")
                .await
                .unwrap(),
            None
        );
    }

    /// `neon-law/navigator` is public, and GitHub answers its Actions-access
    /// read with a 422 rather than a 404. The setting does not apply, so the
    /// home's own reconcile and a Project's both plan nothing and continue.
    #[tokio::test]
    async fn a_public_home_answering_422_plans_nothing() {
        for scope in [WorkflowTemplateScope::Excluded, project_scope()] {
            let server = MockServer::start().await;
            let client = test_client(&server);
            Mock::given(method("GET"))
                .and(path("/repos/acme/navigator/actions/permissions/access"))
                .respond_with(ResponseTemplate::new(422).set_body_json(serde_json::json!({
                    "message": ACCESS_POLICY_NOT_APPLICABLE,
                    "status": "422"
                })))
                .mount(&server)
                .await;
            assert_eq!(
                plan_actions_access(&client, &scope, "acme/navigator")
                    .await
                    .unwrap(),
                None
            );
        }
    }

    /// Any other 422 is not the public-repository answer and still stops the
    /// reconcile.
    #[tokio::test]
    async fn an_unrelated_422_on_actions_access_is_an_error() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/acme/navigator/actions/permissions/access"))
            .respond_with(
                ResponseTemplate::new(422)
                    .set_body_json(serde_json::json!({ "message": "Validation Failed" })),
            )
            .mount(&server)
            .await;
        let error =
            plan_actions_access(&client, &WorkflowTemplateScope::Excluded, "acme/navigator")
                .await
                .expect_err("an unrelated 422 must not pass as not-applicable")
                .to_string();
        assert!(error.contains("Validation Failed"), "{error}");
    }

    #[tokio::test]
    async fn a_project_repository_is_refused_with_the_exact_fix_when_the_home_is_none() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_access(&server, "neon-law/navigator", "none").await;
        let error = plan_actions_access(&client, &project_scope(), "neon-law/navigator")
            .await
            .expect_err("a home that admits nobody must stop the reconcile")
            .to_string();
        assert!(error.contains("acme/navigator cannot call"), "{error}");
        assert!(
            error.contains(
                "gh api -X PUT repos/neon-law/navigator/actions/permissions/access -f \
                 access_level=organization"
            ),
            "{error}"
        );
        // The Project reconcile reads the home; it never writes another
        // repository's setting.
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method == wiremock::http::Method::GET));
    }

    #[tokio::test]
    async fn a_project_repository_passes_when_the_home_admits_its_organization() {
        for level in ["organization", "user", "enterprise"] {
            let server = MockServer::start().await;
            let client = test_client(&server);
            mount_access(&server, "neon-law/navigator", level).await;
            assert_eq!(
                plan_actions_access(&client, &project_scope(), "neon-law/navigator")
                    .await
                    .unwrap(),
                None,
                "{level}"
            );
        }
    }

    #[tokio::test]
    async fn a_repository_that_is_neither_home_nor_project_asks_nothing() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        assert_eq!(
            plan_actions_access(
                &client,
                &WorkflowTemplateScope::Excluded,
                "neon-law/navigator"
            )
            .await
            .unwrap(),
            None
        );
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_access_read_that_fails_is_not_read_as_public() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("GET"))
            .and(path("/repos/neon-law/navigator/actions/permissions/access"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        plan_actions_access(&client, &project_scope(), "neon-law/navigator")
            .await
            .expect_err("a 403 is an error, not a missing endpoint");
    }

    #[tokio::test]
    async fn applying_the_action_puts_organization_access_on_the_home() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        Mock::given(method("PUT"))
            .and(path("/repos/neon-law/navigator/actions/permissions/access"))
            .and(body_json(
                serde_json::json!({"access_level": "organization"}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        apply(
            NAVIGATOR_POLICY,
            TEST_ACTIONS_APP_ID,
            &client,
            &HashMap::new(),
            &[],
            REQUIRED_CHECK,
            Action::SetActionsAccess {
                home: "neon-law/navigator".to_string(),
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_dry_run_reconcile_of_the_home_reads_access_and_writes_nothing() {
        let server = MockServer::start().await;
        let client = test_client(&server);
        mount_reads(&server, &live_ruleset(), Vec::new()).await;
        mount_access(&server, "acme/navigator", "none").await;
        reconcile(NAVIGATOR_POLICY, &client, true, "", "acme/navigator")
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .any(|request| request.url.path().ends_with("/actions/permissions/access")));
        assert!(requests
            .iter()
            .all(|request| request.method == wiremock::http::Method::GET));
    }
}
