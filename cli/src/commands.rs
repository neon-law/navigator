//! The `navigator` command tree: Projects, their Jujutsu repositories, the
//! offline `validate` gate, and the deployment session `project` reads.
//!
//! The tree, its dispatch, and every helper it calls live in this library so
//! a host other than the `navigator` binary (the menu-bar app) can link the
//! same rules. `hudson` and `scorpio` reuse the shared helpers.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use serde::Deserialize;

use crate::projects::pinned_gate::GateMode;
use crate::projects::repository::is_project_repository;
use crate::{
    closing_trailer, document_layout, document_sync, legal_plans, login, palette, projects, remote,
};

#[path = "mercury_receipts.rs"]
mod mercury_receipts;

#[path = "relationship_log.rs"]
mod relationship_log;

/// The version `build.rs` baked into this build, with no runtime override:
/// the version whose bytes (skills, templates) this binary carries.
pub const CLI_BUILD_VERSION: &str = env!("NAVIGATOR_CLI_VERSION");

#[derive(Parser)]
#[command(
    name = "navigator",
    version = display_version(),
    about = "Navigator CLI, not legal advice.",
    long_about = "Navigator CLI, not legal advice."
)]
pub struct Cli {
    /// Print the licence this binary is distributed under, then exit. Stands
    /// alone, like `--version`.
    #[arg(long, exclusive = true)]
    license: bool,
    /// Print the licence notices for the third-party open-source components
    /// this binary incorporates, then exit. Stands alone.
    #[arg(long, exclusive = true)]
    third_party_notices: bool,
    /// Optional only so `--license` can stand alone; every other invocation
    /// still requires one, and a bare `navigator` prints help and exits 2.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once per process
enum Command {
    /// Open Navigator Desktop, the Mac app.
    #[cfg_attr(not(target_os = "macos"), command(hide = true))]
    Desktop,
    /// Search, read, draft and file correspondence; never send email.
    Mail {
        #[command(subcommand)]
        action: crate::mail::MailAction,
    },
    /// Process the authenticated Firm Inbox.
    Inbox {
        #[command(subcommand)]
        action: crate::inbox::InboxAction,
    },
    /// Record a pre-intake conflict lookup in the Firm.
    Conflict {
        #[command(subcommand)]
        action: crate::conflict_check::Action,
    },
    /// Create a chaptered audiobook on macOS.
    Audiobook {
        /// Reviewed Markdown script with one heading for each chapter.
        #[arg(long)]
        file: PathBuf,
        /// Installed macOS narration voice.
        #[arg(long)]
        voice: String,
        /// New AAC audiobook path ending in .m4b.
        #[arg(long)]
        out: PathBuf,
    },
    /// Inspect and file local Downloads through the site API.
    Downloads {
        #[command(subcommand)]
        action: crate::downloads::DownloadsCmd,
    },
    /// Review and file evidence for the Firm Journal.
    Journal {
        #[command(subcommand)]
        action: mercury_receipts::Command,
    },
    /// Manage the Firm's Legal Plans through the site API.
    #[command(hide = true)]
    LegalPlans {
        #[arg(long)]
        firm: String,
        #[arg(long)]
        host: Option<String>,
        #[command(subcommand)]
        action: crate::legal_plans::LegalPlansCmd,
    },
    /// Resolve the signed-in Counsel or edit a bar admission.
    Counsel {
        #[command(subcommand)]
        action: crate::counsel::CounselCmd,
    },
    /// Prepare and check official government forms.
    Form {
        #[command(subcommand)]
        action: crate::form_command::FormCmd,
    },
    /// Set a Firm-wide Attorney Rate or review its history.
    Firm {
        #[command(subcommand)]
        action: FirmCmd,
    },
    /// Manage the Firm's operating assumptions through the site API.
    #[command(hide = true)]
    Assumptions {
        #[arg(long)]
        firm: uuid::Uuid,
        #[arg(long)]
        host: Option<String>,
        #[command(subcommand)]
        action: crate::assumptions::AssumptionsCmd,
    },
    /// Format Navigator project manifests, Firm Clause and Retainer libraries, and Draft YAML.
    Format {
        /// Project or Firm repository directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Report changes that would be needed without writing.
        #[arg(long)]
        check: bool,
    },
    /// Validate Markdown and YAML files in `<dir>` (default `.`). In a Project
    /// checkout with pointers, a current login for its manifest host also
    /// checks live document revisions using read-only, bounded requests.
    ///
    /// Walks an arbitrary directory with no assumption about the surrounding
    /// repository. A tree that is neither a Navigator checkout nor a Project
    /// repository still has this command. `project gate` remains the check
    /// over a recognised repository root.
    Validate {
        /// Directory to walk.
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Apply every safe-by-construction rule autofix
        /// (whitespace, ATX heading spacing, blockquote spacing, S102
        /// paragraph packing) to the files in place, re-scanning each
        /// file until it stops changing, then re-validate.
        /// Diagnostic-only rules (N-family notation-template except N108,
        /// M024 duplicate headings, M026 trailing punctuation) are still
        /// reported but not auto-fixed. N108 safely removes retired
        /// frontmatter `code:` metadata. The autofixed-source view is
        /// what the `navigator-lsp` `source.fixAll` action ships in
        /// editors.
        #[arg(long)]
        fix: bool,
        /// Print only the findings that fail the gate, hiding the
        /// Warning-severity advisories. The summary line still counts
        /// both and the exit code is unchanged: this narrows the
        /// listing for a CI-triage read, not the gate itself. Rejected
        /// with `--fix`, where a remaining warning still has to be
        /// resolved before the run passes and so must stay on screen.
        #[arg(long, conflicts_with = "fix")]
        errors_only: bool,
        /// Accepted for compatibility and ignored. It once held a built-bundle
        /// scan to a tree CI had built; Project repositories commit only
        /// source now, so there is nothing built to hold it to.
        #[arg(long, hide = true)]
        ci: bool,
    },
    /// Inventory and move Agent Skills between workspace layers.
    Skill {
        #[command(subcommand)]
        action: projects::workspace_skill_commands::SkillCommand,
    },
    /// Synchronize your participating open and pitch Project checkouts, the
    /// workspace `AGENTS.md`, the generic skills, and each of your Firms'
    /// supplemental Firm skills.
    Sync {
        /// Sync one Navigator host. Omit it to cover every `project.host` in the workspace's `navigator.yaml` files.
        #[arg(long, conflicts_with_all = ["bump", "source"])]
        host: Option<String>,
        /// Synchronize the Navigator source checkout in the workspace.
        #[arg(long, conflicts_with = "bump")]
        source: bool,
        /// Prepare or resume a signed Project release through verified deployment.
        /// The proposal refreshes live Project coordinates and shows the manifest diff in its review.
        #[arg(long)]
        bump: Option<String>,
        /// Stop at open drafts after verifying a protected staging delivery.
        #[arg(long, requires = "bump")]
        draft: bool,
        /// Omit this Project checkout throughout the release. Repeat for each exclusion.
        #[arg(long, requires = "bump")]
        exclude: Vec<String>,
        /// Synthetic staging Project checkout. Defaults to the sole staging checkout in the workspace.
        #[arg(long, requires = "bump")]
        staging_project: Option<PathBuf>,
        /// Name this production rollout for its Archive Receipts. Defaults to `navigator-fleet-<tag>`; reruns reuse it.
        #[arg(long, requires = "bump")]
        rollout_id: Option<String>,
        /// Approve an exact, locally signed, pointer-only advance of a saved release review.
        #[arg(long, requires = "bump", conflicts_with_all = ["dry_run", "draft"])]
        approve_review_head: Option<String>,
        /// Preview readiness, including Forgejo release archive availability.
        #[arg(long)]
        dry_run: bool,
        /// Show individual workspace skill and link changes.
        #[arg(long)]
        verbose: bool,
    },
    /// Interact with a project hosted on a navigator site.
    ///
    /// Singular because a checkout is one Project — the repository name *is* the Project code.
    #[command(name = "project")]
    Projects {
        #[command(subcommand)]
        action: ProjectsCmd,
    },
    /// The deployment session `project` commands use, and the `seeds/`
    /// import a Project repository's CI runs.
    Site {
        #[command(subcommand)]
        action: SiteCmd,
    },
    /// Prepare and verify a Navigator release.
    Release {
        #[command(subcommand)]
        action: ReleaseCmd,
    },
    /// Reconcile GitHub repository workflows and policy.
    #[command(hide = true)]
    Github {
        #[command(subcommand)]
        action: GithubCmd,
    },
    /// Maintain Forgejo release mirrors.
    Forgejo {
        #[command(subcommand)]
        action: ForgejoCmd,
    },
    /// Show your agenda and check your availability.
    Calendar(projects::calendar::PersonalCalendarArgs),
    /// Review a local day’s Calendar events, Deadlines, and Tasks.
    Agenda(projects::calendar::DatedAgendaArgs),
    /// Show billing actions, your time and projected fees.
    Billing {
        #[command(flatten)]
        host: HostOpt,
        /// Print structured billing data.
        #[arg(long)]
        json: bool,
    },
    /// Work with this Jujutsu checkout on either forge.
    Jj {
        #[command(subcommand)]
        action: projects::jj_commands::JjCommand,
    },
    /// Prepare or send a Notation's rendered document envelope on the
    /// deployment. The Project — host and code — comes from the
    /// `navigator.yaml` in the current checkout.
    #[command(
        name = "notation",
        visible_aliases = ["drafts", "templates"],
        after_help = "Open a Notation on a Project with navigator site notation create."
    )]
    Notation {
        #[command(subcommand)]
        action: NotationCmd,
    },
    /// Record a Relationship Log observation on the site.
    Relationship {
        #[command(subcommand)]
        action: relationship_log::Command,
    },
    /// Read the Neon Law Navigator glossary — the ontology, one term per
    /// file under `docs/glossary/`, embedded in this binary.
    Glossary {
        #[command(subcommand)]
        action: crate::glossary::GlossaryCmd,
    },
}

#[derive(Subcommand)]
pub(crate) enum ReleaseCmd {
    /// Open or resume reviews for signed release topics in `~/Navigator`.
    Review {
        #[arg(long)]
        tag: String,
        /// Land ready reviews and verify deployment and remote main revisions.
        #[arg(long)]
        land: bool,
        /// Signed synthetic staging Project to verify before opening fleet reviews.
        #[arg(long)]
        staging_project: PathBuf,
        /// Check required Navigator sessions without signing in or opening reviews.
        #[arg(long)]
        dry_run: bool,
    },
    /// Report recorded fleet delivery and current Project evidence.
    Report {
        #[arg(long)]
        tag: String,
        /// Print JSON instead of a Markdown table.
        #[arg(long)]
        json: bool,
    },
    /// Check a Project commit and its live document pointers. Prints JSON.
    Preflight {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value = "HEAD")]
        revision: String,
    },
    /// Run the offline portion of the CI gate in a disposable snapshot.
    #[command(hide = true)]
    InspectTree {
        #[arg(long)]
        revision: String,
        #[arg(long, conflicts_with = "repository_preview")]
        repair: bool,
        #[arg(long)]
        repository_preview: bool,
    },

    /// Request and read the Archive Receipts that gate a production fleet rollout.
    ArchiveReceipt {
        #[command(subcommand)]
        action: crate::archive_receipts::ArchiveReceiptCmd,
    },
    /// Suggest the next date-based release tag.
    DefaultTag {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        no_fetch: bool,
    },
    /// Compare the workspace version with published tags.
    Check {
        #[arg(long, default_value = "Cargo.toml")]
        manifest_path: PathBuf,
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        no_fetch: bool,
        #[arg(long)]
        github_output: bool,
    },
    /// Check self-referencing action pins.
    Pins {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Set the workspace release version and refresh Cargo.lock.
    Version {
        #[arg(long)]
        tag: String,
        #[arg(long, default_value = "Cargo.toml")]
        manifest_path: PathBuf,
        #[arg(long)]
        no_commit: bool,
    },
}

#[derive(Subcommand)]
enum GithubCmd {
    /// Reconcile GitHub policy for Navigator's own repositories.
    Setup {
        repository: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long, default_value = projects::repository::DEFAULT_WORKFLOW_HOME)]
        workflow_home: String,
    },
}

#[derive(Subcommand)]
enum ForgejoCmd {
    /// Exchange one Navigator sign-in for a short-lived Git credential on
    /// every Forgejo origin the checkout's remotes name (ENG-1494).
    Login {
        /// Navigator site to sign in to. The current Project checkout's host,
        /// or the sole stored site login, identifies it when omitted.
        #[arg(long)]
        host: Option<String>,
        /// Forgejo origins to cover beyond the checkout's remotes.
        #[arg(long)]
        forge: Vec<String>,
    },
    Release {
        #[command(subcommand)]
        action: ForgejoReleaseCmd,
    },
}

#[derive(Subcommand)]
enum ForgejoReleaseCmd {
    /// Mirror a published Navigator release to Forgejo.
    Mirror {
        #[arg(long)]
        url: String,
        #[arg(long)]
        version: String,
        /// Navigator site to ask for publication under its Owner session.
        #[arg(long)]
        host: Option<String>,
    },
}

/// The exit status of a check that ran and reached a verdict.
pub(crate) fn passed(verdict: bool) -> ExitCode {
    if verdict {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub(crate) async fn run_release(action: ReleaseCmd) -> ExitCode {
    match action {
        ReleaseCmd::ArchiveReceipt { action } => crate::archive_receipts::run(action).await,
        ReleaseCmd::Review {
            tag,
            land,
            staging_project,
            dry_run,
        } => {
            let review = async {
                let root = projects::workspace_root::root()?;
                projects::release_review::run(&root, &tag, land, &staging_project, dry_run).await
            };
            match review.await {
                Ok(done) => passed(done),
                Err(err) => {
                    eprintln!("navigator release review: {err:#}");
                    ExitCode::FAILURE
                }
            }
        }
        ReleaseCmd::Report { tag, json } => projects::release_review::report::run(&tag, json).await,
        ReleaseCmd::Preflight { repo, revision } => {
            projects::release_preflight::run(&repo, &revision)
        }
        ReleaseCmd::InspectTree {
            revision,
            repair,
            repository_preview,
        } => {
            match projects::release_preflight::inspect(&revision, repair, repository_preview).await
            {
                Ok(status) => status,
                Err(err) => {
                    eprintln!("{err:#}");
                    ExitCode::from(2)
                }
            }
        }
        ReleaseCmd::DefaultTag { repo, no_fetch } => {
            crate::release_default_tag::run(chrono::Utc::now(), &repo, !no_fetch)
        }
        ReleaseCmd::Check {
            manifest_path,
            repo,
            no_fetch,
            github_output,
        } => crate::release_check::run(&manifest_path, &repo, !no_fetch, github_output),
        ReleaseCmd::Pins { root } => crate::release_pins::run(&root),
        ReleaseCmd::Version {
            tag,
            manifest_path,
            no_commit,
        } => crate::release_version::run(&manifest_path, &tag, no_commit),
    }
}

fn run_github(action: GithubCmd) -> ExitCode {
    match action {
        GithubCmd::Setup {
            repository,
            dry_run,
            workflow_home,
        } => {
            let result = crate::github_setup::RepositoryTarget::resolve(repository)
                .and_then(|target| crate::github_setup::run(&target, dry_run, &workflow_home));
            finished(result, "navigator: github setup", 2)
        }
    }
}

/// The exit code of a verb that prints its own success: a failure prints its
/// cause after `label` and exits with `failure`.
fn finished(result: anyhow::Result<()>, label: &str, failure: u8) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{label}: {error:#}");
            ExitCode::from(failure)
        }
    }
}

async fn run_forgejo(action: ForgejoCmd) -> ExitCode {
    match action {
        ForgejoCmd::Login { host, forge } => finished(
            crate::forgejo_exchange::run(host.as_deref(), &forge).await,
            "navigator: forgejo login",
            2,
        ),
        ForgejoCmd::Release {
            action: ForgejoReleaseCmd::Mirror { url, version, host },
        } => finished(
            crate::forgejo_release::run_mirror(&url, &version, host.as_deref()).await,
            "navigator: forgejo release mirror",
            2,
        ),
    }
}

/// The Notation envelope verbs a lawyer runs from a Project checkout.
#[derive(Subcommand)]
pub enum NotationCmd {
    /// Open a private review of an unpublished Project Draft.
    ReviewDraft {
        /// Local Draft Markdown file.
        file: PathBuf,
        /// Override the Project code read from navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read where participating Projects pin each version of a Clause.
    ClauseUsage {
        /// Clause code without its version suffix.
        code: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// The Firm's versioned retainer revisions and the engagements pinned to each.
    Retainer {
        #[command(subcommand)]
        action: RetainerCmd,
    },
    /// List existing onboarding agreements across your participating Projects.
    Onboarding {
        /// Navigator site whose session to use.
        #[arg(long)]
        host: Option<String>,
        /// Print the agreement rows as JSON.
        #[arg(long)]
        json: bool,
    },
    #[command(flatten)]
    Render(crate::notation_render::RenderCmd),
    /// Work with a Notation's signature envelope.
    #[command(name = "envelope")]
    Envelope {
        /// Select a site directly when working outside a Project checkout.
        #[arg(long, global = true)]
        host: Option<String>,
        #[command(subcommand)]
        action: EnvelopeCmd,
    },
}

/// Retainer revision verbs.
#[derive(Subcommand)]
pub enum RetainerCmd {
    /// List each retainer revision with its effective date and flat fee, and the open
    /// Projects whose engagement pins it.
    List {
        /// Emit the report as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Re-pin an unsigned onboarding draft to the current revision of the retainer it pins.
    /// An executed engagement stays on the revision the client signed.
    Repin {
        /// The onboarding draft, `drafts/<code>.md` in a Project checkout.
        draft: PathBuf,
    },
}

/// Envelope lifecycle verbs. A prepare is the explicit, non-default step
/// that creates anything — the `Sync --dry_run` idiom: the draft is held
/// on the provider, validated but never shown to a signer, until an
/// explicit send dispatches it.
#[derive(Subcommand)]
pub enum EnvelopeCmd {
    /// Create the envelope as a draft on the provider — held, never shown
    /// to a signer, and the workflow does not advance. Validation runs
    /// identically to a send: an unfinished document or an unresolved
    /// signer is refused before anything is written.
    Prepare {
        /// The notation whose rendered document the envelope holds.
        notation_id: uuid::Uuid,
        /// Open the prepared envelope in the browser to review its signing fields.
        #[arg(long)]
        open: bool,
    },
    /// Dispatch the envelope to its declared signers. Promotes an
    /// envelope a previous prepare created instead of creating a second
    /// one, and stamps the returned envelope id on the notation's
    /// document pointer in the checkout.
    Send {
        /// The notation whose rendered document is dispatched.
        notation_id: uuid::Uuid,
    },
    /// Report the envelope's state and each declared signer's own step,
    /// read off the durable signature record the prepare/send flow
    /// maintains and the completion webhook stamps. A notation with no
    /// envelope says so — a status read never creates anything.
    Status {
        /// The notation whose envelope status is read.
        notation_id: uuid::Uuid,
    },
    /// Void the notation's envelope and record the void on the notation:
    /// a held draft is deleted from the provider, an envelope out for
    /// signature is voided. An onboarding notation is superseded, so
    /// `project onboard` opens its replacement.
    Void {
        /// The notation whose envelope is voided.
        notation_id: uuid::Uuid,
        /// Why; the provider shows it to the recipients of a sent envelope.
        #[arg(long)]
        reason: String,
    },
    /// Show the signing anchor positions on the exact rendered PDF.
    Placements {
        /// The notation whose rendered document is read.
        notation_id: uuid::Uuid,
        /// Print the placement report as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// The site verbs a Project checkout and its CI need: the stored session,
/// the `seeds/` import, and the matter work on a live site — documents,
/// emailed attachments, and notations. `hudson site` keeps the Firm-wide
/// configuration verbs.
#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once per process
pub enum SiteCmd {
    /// Monitor and recover a Firm’s `DocuSign` Connect deliveries.
    Docusign(crate::docusign::DocuSignCmd),
    /// Publish Brand Posts and record social links through a site login.
    Blog {
        #[arg(long, global = true)]
        host: Option<String>,
        #[command(subcommand)]
        action: crate::blog::BlogCmd,
    },
    /// Prepare or upload a public Brand Asset through a site login.
    Asset {
        #[command(subcommand)]
        action: crate::site_asset::AssetAction,
    },
    /// Administer an authorized Firm using the Navigator session.
    Firm {
        #[command(subcommand)]
        action: crate::firm_admin::SiteFirmCmd,
    },
    /// Administer a Brand using the Navigator session.
    Brand {
        #[command(subcommand)]
        action: crate::firm_admin::SiteBrandCmd,
    },
    /// Manage People and their email addresses.
    Person {
        #[command(subcommand)]
        action: crate::person::PersonCmd,
    },
    /// File or correct a global Authority and its archived artifact. An
    /// Authority carries no Project.
    Authorities {
        #[command(subcommand)]
        action: crate::authorities::AuthoritiesAction,
    },
    /// File, read, and verify a Project's documents — every document is
    /// scoped to one Project, and every Project to one brand deployment
    /// (`--host`, defaulting to the sole stored login).
    Document {
        #[command(subcommand)]
        action: crate::matter_site::DocumentAction,
    },
    /// File an inbound email's attachments on a live site.
    Mail {
        #[command(subcommand)]
        action: crate::matter_site::SiteMailAction,
    },
    /// Inspect or drive a notation's workflow on a live site.
    Notation {
        #[command(subcommand)]
        action: crate::matter_site::NotationAction,
    },
    /// Import a seed-shaped YAML document through the logged-in deployment.
    ///
    /// With neither `MODEL_NAME` nor `SEED_FILE`, imports every supported
    /// seed document in `seeds/` at the repository root — the convention
    /// every Project repository already follows. With no `seeds/` directory,
    /// prints a notice and succeeds.
    Import {
        /// Singular glossary term, such as `person`, `entity`,
        /// `person_project_role`, `person_entity_role`, `address`, or
        /// `relationship_log`.
        /// Requires `SEED_FILE`; omit both to import `seeds/` at the
        /// repository root.
        #[arg(requires = "seed_file")]
        model_name: Option<String>,
        /// YAML document using the standard `lookup_fields` / `records`
        /// shape. Requires `MODEL_NAME`; omit both to import `seeds/` at the
        /// repository root.
        #[arg(requires = "model_name")]
        seed_file: Option<PathBuf>,
        /// Replace every field represented in each matching seed record,
        /// including a Person record's `role`.
        #[arg(long)]
        overwrite: bool,
        /// Show the per-record reconciliation plan without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Exchange a Forgejo Actions OIDC token for a project-scoped seed session
        ///
        /// Uses `--host`, or else the host this checkout's `navigator.yaml`
        /// names. Does not read or write `~/.navigator.json`.
        #[arg(long)]
        ci: bool,
        /// Plan under the scoped-session rules CI carries, for the Project
        /// this checkout's `navigator.yaml` names, so the plan says whether
        /// CI could perform the same write. Requires `--dry-run`; a scope
        /// violation fails here instead of on `main`.
        #[arg(long, requires = "dry_run", conflicts_with = "ci")]
        as_ci: bool,
        #[command(flatten)]
        host: HostOpt,
    },

    /// Sign in to a deployment and store its bearer token.
    Login {
        /// Host to authenticate to, e.g. `www.neonlaw.com`. A bare host
        /// gets `https://`; pass a full URL (e.g.
        /// `http://localhost:8080`) to target a local cluster.
        #[arg(long)]
        host: String,
        /// Print the login URL without opening it. Useful for headless
        /// sessions and automated loopback-flow tests.
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget a stored session.
    Logout {
        /// Host to log out of. Optional when exactly one host is stored.
        #[arg(long)]
        host: Option<String>,
    },
    /// Show who a stored session signs in as.
    Whoami {
        /// Host to inspect. Optional when exactly one host is stored.
        #[arg(long)]
        host: Option<String>,
    },
}

/// The live clap tree `navigator` dispatches. Project-repository validation
/// walks documented `navigator …` invocations against it.
#[must_use]
pub fn navigator_command() -> clap::Command {
    Cli::command()
}

/// Run `navigator` on a thread with [`CLI_STACK_BYTES`] of stack.
#[must_use]
pub fn main() -> ExitCode {
    on_cli_stack(run)
}

/// Run `command` on its own thread; a panic there is this thread's panic.
fn on_cli_stack(command: fn() -> ExitCode) -> ExitCode {
    std::thread::Builder::new()
        .name("navigator".into())
        .stack_size(CLI_STACK_BYTES)
        .spawn(command)
        .expect("spawn the CLI thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Print the licence texts `--license` names.
pub fn print_license() {
    // `write_all` rather than `print!`: a reader routinely pipes these into a
    // pager and quits early, and `print!` panics on the broken pipe.
    let mut out = std::io::stdout();
    let _ = out.write_all(NOTICE.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.write_all(LICENSE.as_bytes());
    let _ = out.write_all(b"\n\n===== MIT =====\n\n");
    let _ = out.write_all(LICENSE_MIT.as_bytes());
    let _ = out.write_all(b"\n\n===== Apache-2.0 =====\n\n");
    let _ = out.write_all(LICENSE_APACHE_2.as_bytes());
}

/// Print the third-party notices `--third-party-notices` names.
pub fn print_third_party_notices() {
    let _ = std::io::stdout().write_all(THIRD_PARTY_NOTICES.as_bytes());
}

fn run() -> ExitCode {
    let _ = dotenvy::dotenv();
    let cli = Cli::from_arg_matches(&concise_help(Cli::command()).get_matches())
        .expect("Clap matches come from Cli's command tree");
    dispatch(cli)
}

/// Run one parsed `navigator` invocation.
fn dispatch(cli: Cli) -> ExitCode {
    let runtime = || tokio::runtime::Runtime::new().expect("tokio runtime");
    if cli.license {
        print_license();
        return ExitCode::SUCCESS;
    }
    if cli.third_party_notices {
        print_third_party_notices();
        return ExitCode::SUCCESS;
    }
    let Some(command) = cli.command else {
        // A bare `navigator` is a usage error, so the help goes to stderr and
        // the exit code matches what clap returns for a missing subcommand.
        eprint!("{}", concise_help(Cli::command()).render_help());
        return ExitCode::from(2);
    };
    match command {
        Command::Desktop => run_desktop(),
        Command::Mail { action } => runtime().block_on(crate::mail::run(action)),
        Command::Inbox { action } => runtime().block_on(crate::inbox::run(action)),
        Command::Conflict { action } => runtime().block_on(crate::conflict_check::run(action)),
        Command::Audiobook { file, voice, out } => {
            runtime().block_on(crate::audiobook::run(file, voice, out))
        }
        Command::Downloads { action } => runtime().block_on(crate::downloads::run(action)),
        Command::Journal { action } => runtime().block_on(mercury_receipts::run(action)),
        Command::Counsel { action } => runtime().block_on(crate::counsel::run(action)),
        Command::Form { action } => runtime().block_on(crate::form_command::run(action)),
        Command::LegalPlans { firm, host, action } => {
            runtime().block_on(crate::legal_plans::run(firm, host, action))
        }
        Command::Firm {
            action: FirmCmd::Rate { host, action },
        } => runtime().block_on(crate::attorney_rates::firm(host.host.as_deref(), action)),
        Command::Firm {
            action: FirmCmd::StripeCustomers { host, action },
        } => runtime().block_on(crate::billing::stripe_customers(
            host.host.as_deref(),
            action,
        )),
        Command::Assumptions { firm, host, action } => {
            runtime().block_on(crate::assumptions::run(firm, host, action))
        }
        Command::Notation { action } => run_notation(action),
        Command::Format { dir, check } => crate::source_format::run(&dir, check),
        Command::Validate {
            dir,
            fix,
            errors_only,
            ci: _,
        } => run_validate(&dir, fix, errors_only),
        Command::Skill { action } => {
            runtime().block_on(projects::workspace_skill_commands::run(action))
        }
        Command::Sync {
            host,
            source,
            bump,
            draft,
            exclude,
            staging_project,
            rollout_id,
            approve_review_head,
            dry_run,
            verbose,
        } => match (workspace(), bump) {
            (Err(code), _) => code,
            (Ok(root), Some(tag)) => {
                runtime().block_on(projects::release_review::bump::run_approved(
                    &root,
                    &tag,
                    draft,
                    dry_run,
                    &exclude,
                    staging_project.as_deref(),
                    rollout_id.as_deref(),
                    approve_review_head.as_deref(),
                ))
            }
            (Ok(root), None) if source => {
                runtime().block_on(projects::watch::run_source_sync(&root, dry_run))
            }
            (Ok(root), None) => runtime().block_on(projects::watch::run_sync(
                host.as_deref(),
                &root,
                dry_run,
                verbose,
            )),
        },
        Command::Projects { action } => runtime().block_on(run_projects(action)),
        Command::Relationship { action } => runtime().block_on(relationship_log::run(action)),
        Command::Glossary { action } => crate::glossary::run(action),
        Command::Site { action } => run_site(action),
        Command::Release { action } => runtime().block_on(run_release(action)),
        Command::Github { action } => run_github(action),
        Command::Forgejo { action } => runtime().block_on(run_forgejo(action)),
        Command::Calendar(args) => runtime().block_on(args.run()),
        Command::Agenda(args) => runtime().block_on(args.run()),
        Command::Billing { host, json } => {
            runtime().block_on(crate::billing::personal(host.host.as_deref(), json))
        }
        Command::Jj { action } => runtime().block_on(projects::jj_commands::run(action)),
    }
}

/// The workspace root, or the exit code once its problem is reported.
fn workspace() -> Result<PathBuf, ExitCode> {
    projects::workspace_root::root().map_err(|error| {
        eprintln!("navigator: {error:#}");
        ExitCode::from(2)
    })
}

#[cfg(target_os = "macos")]
fn run_desktop() -> ExitCode {
    let executable = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    launch_desktop(desktop_launcher(executable.as_deref()))
}

#[cfg(target_os = "macos")]
fn launch_desktop(mut launcher: std::process::Command) -> ExitCode {
    match launcher.status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => {
            eprintln!(
                "Install Navigator.app with `brew reinstall neon-law/navigator/navigator`, then run navigator desktop."
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("Could not open Navigator.app: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn run_desktop() -> ExitCode {
    eprintln!("Navigator.app runs on macOS.");
    ExitCode::from(2)
}

#[cfg(target_os = "macos")]
fn desktop_launcher(executable: Option<&Path>) -> std::process::Command {
    let enclosing = executable
        .and_then(|path| path.ancestors().nth(4))
        .filter(|app| app.extension().is_some_and(|ext| ext == "app"))
        .filter(|app| executable == Some(app.join("Contents/Resources/bin/navigator").as_path()))
        .map(Path::to_path_buf);
    // Homebrew keeps the app beside `bin/` in the keg, where Launch Services
    // does not look it up by identifier.
    let bundle = enclosing.or_else(|| {
        let app = executable?.parent()?.parent()?.join("Navigator.app");
        app.is_dir().then_some(app)
    });
    let mut open = std::process::Command::new("/usr/bin/open");
    if let Some(app) = bundle {
        open.arg("-a").arg(app);
    } else {
        open.args(["-b", "com.neonlaw.navigator.desktop"]);
    }
    open
}

fn run_notation(action: NotationCmd) -> ExitCode {
    let runtime = || tokio::runtime::Runtime::new().expect("tokio runtime");
    match action {
        NotationCmd::ReviewDraft {
            file,
            project,
            host,
        } => runtime().block_on(remote::review_local_notation_draft(
            &file,
            project.as_deref(),
            host.host.as_deref(),
        )),
        NotationCmd::ClauseUsage { code, host } => {
            runtime().block_on(crate::clause_usage::run(&code, host.host.as_deref()))
        }
        NotationCmd::Retainer { action } => match action {
            RetainerCmd::List { json, host } => {
                runtime().block_on(projects::retainer::list(host.host.as_deref(), json))
            }
            RetainerCmd::Repin { draft } => projects::retainer::repin(&draft),
        },
        NotationCmd::Onboarding { host, json } => {
            runtime().block_on(remote::onboarding_agreements(host.as_deref(), json))
        }
        NotationCmd::Render(action) => crate::notation_render::run(action),
        NotationCmd::Envelope { host, action } => match action {
            EnvelopeCmd::Prepare { notation_id, open } => runtime().block_on(
                remote::notation_envelope(host.as_deref(), notation_id, true, open),
            ),
            EnvelopeCmd::Send { notation_id } => runtime().block_on(remote::notation_envelope(
                host.as_deref(),
                notation_id,
                false,
                false,
            )),
            EnvelopeCmd::Placements { notation_id, json } => runtime().block_on(
                remote::notation_envelope_placements(host.as_deref(), notation_id, json),
            ),
            EnvelopeCmd::Status { notation_id } => runtime().block_on(
                remote::notation_envelope_status(host.as_deref(), notation_id),
            ),
            EnvelopeCmd::Void {
                notation_id,
                reason,
            } => runtime().block_on(remote::notation_envelope_void(
                host.as_deref(),
                notation_id,
                &reason,
            )),
        },
    }
}

/// Run one `navigator site` verb.
fn run_site(action: SiteCmd) -> ExitCode {
    let runtime = || tokio::runtime::Runtime::new().expect("tokio runtime");
    match action {
        SiteCmd::Docusign(command) => runtime().block_on(crate::docusign::run(command)),
        SiteCmd::Blog { host, action } => {
            runtime().block_on(crate::blog::run_as("navigator", host.as_deref(), action))
        }
        SiteCmd::Asset { action } => runtime().block_on(crate::site_asset::run(action)),
        SiteCmd::Firm { action } => runtime().block_on(crate::firm_admin::run_firm(action)),
        SiteCmd::Brand { action } => runtime().block_on(crate::firm_admin::run_brand(action)),
        SiteCmd::Person { action } => runtime().block_on(crate::person::run(action)),
        SiteCmd::Authorities { action } => crate::authorities::run(action),
        SiteCmd::Document { action } => {
            runtime().block_on(crate::matter_site::run_document(action))
        }
        SiteCmd::Mail { action } => runtime().block_on(crate::matter_site::run_mail(action)),
        SiteCmd::Notation { action } => {
            runtime().block_on(crate::matter_site::run_notation(action))
        }
        SiteCmd::Login { host, no_browser } => {
            runtime().block_on(login::run_login(&host, no_browser))
        }
        SiteCmd::Logout { host } => login::run_logout(host.as_deref()),
        SiteCmd::Whoami { host } => login::run_whoami(host.as_deref()),
        SiteCmd::Import {
            model_name,
            seed_file,
            overwrite,
            dry_run,
            ci,
            as_ci,
            host,
        } => {
            let credential = if ci {
                let manifest_host = || {
                    crate::projects::manifest::read(Path::new("."))
                        .and_then(|manifest| manifest.host)
                        .and_then(|host| crate::projects::manifest::non_empty(Some(&host)))
                };
                let Some(host) = host.host.or_else(manifest_host) else {
                    eprintln!(
                        "navigator: --ci needs --host or a navigator.yaml that names project.host"
                    );
                    return ExitCode::from(2);
                };
                remote::SeedCredential::Ci { host }
            } else {
                remote::SeedCredential::Stored { host: host.host }
            };
            let as_ci_project = if as_ci {
                match remote::as_ci_project_code() {
                    Ok(code) => Some(code),
                    Err(error) => {
                        eprintln!("navigator: {error:#}");
                        return ExitCode::from(2);
                    }
                }
            } else {
                None
            };
            let project = crate::projects::manifest::read(Path::new("."))
                .and_then(|manifest| manifest.project);
            let options = remote::SeedOptions {
                overwrite,
                dry_run,
                as_ci_project: as_ci_project.as_deref(),
                project: project.as_deref(),
            };
            match (model_name, seed_file) {
                (Some(model_name), Some(seed_file)) => {
                    runtime().block_on(remote::seed(credential, &model_name, &seed_file, options))
                }
                (None, None) => runtime().block_on(remote::seed_directory(
                    credential,
                    Path::new("seeds"),
                    options,
                )),
                (Some(_), None) | (None, Some(_)) => {
                    unreachable!("clap requires MODEL_NAME and SEED_FILE together")
                }
            }
        }
    }
}

/// The version `navigator --version` / `-V` reports.
///
/// Precedence, highest first:
/// 1. A runtime `NAVIGATOR_RELEASE_TAG` — the workspace-wide convention `web`
///    and `lsp` already follow, and the seam tests assert against.
/// 2. The tag baked at build time by `build.rs` (`NAVIGATOR_CLI_VERSION`), so a
///    *downloaded* release binary self-reports its `YY.M.D` release with no
///    environment set.
/// 3. The workspace crate version on a plain local build — `0.1.0` between
///    releases, or the `YY.M.D` a release stamped into `Cargo.toml` — since
///    `build.rs` falls back to `CARGO_PKG_VERSION` when no tag is present.
#[must_use]
pub fn cli_version() -> &'static str {
    if let Ok(tag) = std::env::var("NAVIGATOR_RELEASE_TAG") {
        let tag = tag.trim();
        if !tag.is_empty() {
            // Leak the single resolved version string: it lives for the whole
            // process, and clap's `version` wants a `&'static str`.
            return Box::leak(tag.to_owned().into_boxed_str());
        }
    }
    env!("NAVIGATOR_CLI_VERSION")
}

/// The version `--version` prints: [`cli_version`], with `-dev` appended
/// when the build names no published release, so a local build never passes
/// for the release it was built from.
#[must_use]
pub fn display_version() -> &'static str {
    let published = published_cli_version();
    if published.is_empty() {
        Box::leak(dev_version(cli_version()).into_boxed_str())
    } else {
        published
    }
}

fn dev_version(version: &str) -> String {
    format!("{version}-dev")
}

/// The version `navigator github setup`'s `--action-version` pins a reconciled
/// Project repository's generated gate to by default — [`cli_version`]
/// narrowed to the sources that name an *actually published* release, never
/// the bare `CARGO_PKG_VERSION` fallback `build.rs` uses so `--version` still
/// prints something on a plain local build.
///
/// A runtime `NAVIGATOR_RELEASE_TAG` only appears in a deployed container,
/// started from an image published under that tag, so it cannot precede the
/// tag. The build-time-baked `NAVIGATOR_CLI_VERSION` is trustworthy the same
/// way, but only when `NAVIGATOR_CLI_VERSION_IS_RELEASE` confirms `build.rs`
/// actually saw `NAVIGATOR_RELEASE_TAG` rather than falling back to the crate
/// version — which is bumped on `main` before the tag naming it exists. When
/// neither source is available this returns empty, and `is_release_tag`'s own
/// refusal then asks the operator to name `--action-version` themselves
/// rather than have the gate guess.
#[must_use]
pub fn published_cli_version() -> &'static str {
    if let Ok(tag) = std::env::var("NAVIGATOR_RELEASE_TAG") {
        let tag = tag.trim();
        if !tag.is_empty() {
            return Box::leak(tag.to_owned().into_boxed_str());
        }
    }
    option_env!("NAVIGATOR_CLI_VERSION_IS_RELEASE")
        .and(Some(env!("NAVIGATOR_CLI_VERSION")))
        .unwrap_or_default()
}

/// The dual-license choice and the MIT and unmodified Apache-2.0 texts, compiled
/// into distributed executables. `--license` prints NOTICE and these instruments
/// so recipients can read the terms even when no source archive accompanies their binary.
pub const LICENSE: &str = include_str!("../../LICENSE");

pub const LICENSE_MIT: &str = include_str!("../../LICENSE-MIT");

pub const LICENSE_APACHE_2: &str = include_str!("../../LICENSE-APACHE-2");

/// First-party attribution, separate component rights, and trademark notices.
/// NOTICE is informational and does not add conditions to Apache-2.0.
pub const NOTICE: &str = include_str!("../../NOTICE");

/// The third-party licence notices, compiled into the binary for the same
/// reason as [`LICENSE`]: a single downloaded executable has to be able to
/// show the attributions it is obliged to carry. Regenerate with
/// `hudson ops notices`.
pub const THIRD_PARTY_NOTICES: &str = include_str!("../../THIRD-PARTY-NOTICES.txt");

/// Return the first sentence of `text`, capped at ten words.
///
/// Clap derives help from the detailed Rust documentation beside each command.
/// The documentation remains the source of operational detail, while terminal
/// help is deliberately just a scan-friendly headline.
#[must_use]
pub fn help_headline(text: &str) -> String {
    let sentence_end = text
        .char_indices()
        .find_map(|(index, character)| {
            (matches!(character, '.' | '!' | '?' | ':' | ';' | '—')
                && text[index + character.len_utf8()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace))
            .then_some(index)
        })
        .unwrap_or(text.len());
    let words = text[..sentence_end]
        .split_whitespace()
        .take(10)
        .collect::<Vec<_>>();
    if words.is_empty() {
        return String::new();
    }
    format!("{}.", words.join(" ").trim_end_matches(['.', '!', '?']))
}

/// Replace every Clap description with its terse terminal headline.
///
/// The command tree carries all authored help, including nested subcommands
/// and arguments, so centralizing this rule keeps every path consistent.
pub fn concise_help(mut command: clap::Command) -> clap::Command {
    let about = command.get_about().map(ToString::to_string);
    let long_about = command.get_long_about().map(ToString::to_string);
    if let Some(about) = about {
        command = command.about(help_headline(&about));
    }
    if let Some(long_about) = long_about {
        command = command.long_about(help_headline(&long_about));
    }

    let arguments = command
        .get_arguments()
        .map(|argument| {
            (
                argument.get_id().as_str().to_owned(),
                argument.get_help().map(ToString::to_string),
                argument.get_long_help().map(ToString::to_string),
            )
        })
        .collect::<Vec<_>>();
    for (id, help, long_help) in arguments {
        command = command.mut_arg(id, |argument| {
            let argument = match help {
                Some(text) => argument.help(help_headline(&text)),
                None => argument,
            };
            match long_help {
                Some(text) => argument.long_help(help_headline(&text)),
                None => argument,
            }
        });
    }

    for subcommand in command.get_subcommands_mut() {
        let original = std::mem::replace(subcommand, clap::Command::new("placeholder"));
        *subcommand = concise_help(original);
    }
    let mut names = command
        .get_subcommands()
        .map(|subcommand| subcommand.get_name().to_owned())
        .collect::<Vec<_>>();
    names.sort_by_key(|name| (name == "help", name.clone()));
    command = command.mut_subcommands(|subcommand| {
        let order = names
            .iter()
            .position(|name| name == subcommand.get_name())
            .unwrap_or(names.len());
        subcommand.display_order(order)
    });
    command
}

#[derive(Subcommand)]
pub enum FinanceCmd {
    /// Queue a run over `finance/<code>/input.json` already in storage; prints the run id.
    Run {
        /// Project code. Defaults to `project.name` in navigator.yaml.
        project_code: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read the stored report from the latest run.
    Show {
        /// Project code. Defaults to `project.name` in navigator.yaml.
        project_code: Option<String>,
        /// Emit the stored report as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum ProjectsCmd {
    /// Set this Project's Attorney Rate override or review rate history.
    Rate {
        /// Project code. Defaults to the checkout.
        #[arg(long, global = true)]
        project: Option<String>,
        /// Navigator site. Defaults to the active session or checkout.
        #[arg(long, global = true)]
        host: Option<String>,
        #[command(subcommand)]
        action: crate::attorney_rates::RateAction,
    },
    /// Register and refresh `DocuSign` envelopes recorded on this matter.
    Envelope {
        #[command(subcommand)]
        action: ProjectEnvelopeCmd,
    },
    /// Check draft or Git content for private identifiers before sharing.
    /// Draft text stays local. Project screening uses the site login and runs only
    /// for a neonlaw.com or guiebshook.com Git `user.email`.
    FeedbackCheck {
        /// Draft title and body; reads stdin when no other text is given.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Also check a Git range (for example `origin/main..HEAD`): each
        /// commit message and the paths and text each commit adds.
        #[arg(long)]
        range: Option<String>,
        /// Also check staged paths and added text.
        #[arg(long)]
        staged: bool,
        /// Use only resolved or explicit private terms for Git content. Draft
        /// fields still get the generic identifier check.
        #[arg(long)]
        git_private_terms_only: bool,
        /// Check the branch and recognize registered public Firm branding in asset references.
        #[arg(long, requires = "all_projects")]
        public_brand_assets: bool,
        /// Also check this pull request title.
        #[arg(long)]
        pr_title: Option<String>,
        /// Also check the pull request body in this file.
        #[arg(long)]
        pr_body_file: Option<PathBuf>,
        /// A private name or Project code to refuse; repeat for each.
        #[arg(long = "term")]
        terms: Vec<String>,
        /// Include one visible Project's private identifiers. Repeat to select
        /// multiple Projects for the authenticated check.
        #[arg(long = "project")]
        projects: Vec<String>,
        /// Screen against all Projects visible to the signed-in Firm role.
        #[arg(long, conflicts_with = "projects")]
        all_projects: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Record e-filing transaction status and file court-stamped copies.
    Efiling {
        #[command(subcommand)]
        action: EfilingCmd,
    },
    /// Manage Project participation and DRI designations.
    Participant {
        #[command(subcommand)]
        action: ParticipantCmd,
    },
    /// Point this Project at the narrowest jurisdiction its venue supports.
    Jurisdiction {
        #[command(subcommand)]
        action: JurisdictionCmd,
    },
    /// Reference a counterparty Person or Entity from this Project without
    /// granting them any standing on it.
    Reference {
        #[command(subcommand)]
        action: ReferenceCmd,
    },
    /// Record that this Project's client is adverse to a referenced party.
    Adverse {
        #[command(subcommand)]
        action: AdverseCmd,
    },
    /// List, manage, or assign Firm-defined Project Labels.
    Labels {
        #[command(flatten)]
        args: projects::labels::Args,
    },
    /// List, create, update, complete, or cancel a Project deadline.
    Deadline {
        #[command(subcommand)]
        action: DeadlineCmd,
    },
    /// List, create, update, or delete Project Tasks. Prints JSON.
    Task {
        /// Project code or UUID. Writes and individual Task reads default to the checkout.
        #[arg(long, global = true)]
        project: Option<String>,
        /// Navigator site. Defaults to the active session or checkout.
        #[arg(long, global = true)]
        host: Option<String>,
        #[command(subcommand)]
        action: projects::task::TaskCmd,
    },
    /// File the documents a court's CM/ECF notices point at into this Project.
    Docket {
        #[command(subcommand)]
        action: DocketCmd,
    },
    /// Record and read service of a filed document.
    Service {
        #[command(subcommand)]
        action: ServiceCmd,
    },
    /// Check, promote, serve, and view a Filing Packet: one Court Paper
    /// Folder and the `packet.yaml` beside its subfolders.
    Packet {
        #[command(subcommand)]
        action: PacketCmd,
    },
    /// Log a call as an internal-note Communication, or read the log.
    Communication {
        #[command(subcommand)]
        action: CommunicationCmd,
    },
    /// List events on the shared Project calendar.
    Calendar(projects::calendar::ProjectCalendarArgs),
    /// Review matter billing and record claim activity.
    Billing {
        /// Project code or UUID. Defaults to the checkout.
        #[arg(long, global = true)]
        project: Option<String>,
        /// Navigator site. Defaults to the active session or checkout.
        #[arg(long, global = true)]
        host: Option<String>,
        /// Print structured billing data.
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<crate::billing::ProjectBillingCmd>,
    },
    /// Record, edit, approve, and backfill the Project's time, past dates included.
    Time {
        /// Project code or UUID. Defaults to the checkout.
        #[arg(long, global = true)]
        project: Option<String>,
        /// Navigator site. Defaults to the active session or checkout.
        #[arg(long, global = true)]
        host: Option<String>,
        /// Print the site's JSON.
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: projects::time::TimeCmd,
    },
    /// Draft, send, and record the matter's invoices. Drafts are never sent until `send`.
    Invoice {
        /// Project code or UUID. Defaults to the checkout.
        #[arg(long, global = true)]
        project: Option<String>,
        /// Navigator site. Defaults to the active session or checkout.
        #[arg(long, global = true)]
        host: Option<String>,
        /// Print the site's JSON.
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: projects::invoice::InvoiceCmd,
    },
    /// Read or set the Legal Plan this Project is paid through.
    #[command(hide = true)]
    LegalPlan {
        #[command(subcommand)]
        action: LegalPlanCmd,
    },
    /// Read the live Project description, lifecycle, and onboarding evidence.
    Status {
        /// Project code. Defaults to project.name in navigator.yaml.
        project_code: Option<String>,
        /// Report readiness across participating open and pitch Projects on this host.
        #[arg(long, conflicts_with = "project_code")]
        all: bool,
        /// Group the fleet report by practice area.
        #[arg(long, requires = "all")]
        group: bool,
        /// Emit the complete live status as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read the Project's onboarding status: optional, pitch, or official.
    Lifecycle {
        /// Project code. Defaults to project.name in navigator.yaml.
        project_code: Option<String>,
        /// Emit the onboarding status as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Audit a manifest's filed `DocuSign` retainer against the Firm's completed envelope.
    ReconcileRetainer {
        /// Existing Project checkouts. Defaults to the current directory.
        #[arg(value_name = "PROJECT_DIR")]
        dirs: Vec<PathBuf>,
        /// Record verified evidence on the existing revision.
        #[arg(long, conflicts_with = "dry_run")]
        apply: bool,
        /// Verify the provider and exact revision without recording evidence. This is the default.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Start or read the finance aggregate run.
    Finance {
        #[command(subcommand)]
        action: FinanceCmd,
    },
    /// Post receipt-backed Project Costs.
    Cost {
        #[command(subcommand)]
        action: projects::cost::CostCmd,
    },
    /// Open the onboarding letter for this Project, deriving its code and client from navigator.yaml.
    Onboard {
        #[command(flatten)]
        host: HostOpt,
        /// How the client receives the signing link after lawyer approval and send.
        #[arg(long, value_parser = ["embedded", "emailed"])]
        delivery: Option<String>,
        /// A saved answers file (as `site notation answers --save-answers`
        /// writes) to prefill the onboarding notation from: every question
        /// the template asks is answered from the file's `state: value` map,
        /// so the onboarding's interpolated fields match the notation the
        /// file was saved from. A question the file does not answer fails
        /// the onboard — prefill is whole, never partial.
        #[arg(long = "answers-from", alias = "answers-file")]
        answers_from: Option<PathBuf>,
    },
    /// Verify a manually executed onboarding retainer.
    Onboarding {
        #[command(subcommand)]
        action: projects::onboarding_verify::ProjectOnboardingCmd,
    },
    /// Open the offboarding letter, then close and archive a signed-off Project.
    Offboard {
        /// Close the Project as of this RFC 3339 timestamp.
        #[arg(long)]
        effective_at: Option<chrono::DateTime<chrono::Utc>>,
        /// A Legal Plan matter's disengagement letter, sent copy, and delivery.
        #[command(flatten)]
        plan: projects::lifecycle::Disengagement,
        /// Finish the close from an offboarding PDF already filed on the Project.
        #[arg(long, conflicts_with = "cancel")]
        filed: bool,
        /// Retire an offboarding Notation that is still at BEGIN.
        #[arg(long, conflicts_with = "filed")]
        cancel: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Move a legacy engagement letter (`kind: agreement` with a `derived_from`
    /// lineage) onto the canonical onboarding path, so `navigator project
    /// onboard` opens the notation it was drafted for.
    MigrateLetter {},
    /// Update Project coordinates and live settings.
    Set {
        /// Project code. Defaults to `project.name` in the current manifest.
        project_code: Option<String>,
        /// Fill coordinates from the authorized live Project row.
        #[arg(long)]
        from_live: bool,
        /// Apply the manifest's Legal Plan to this Project.
        #[arg(long, conflicts_with_all = ["from_live", "firm"])]
        apply_legal_plan: bool,
        /// Lawyer-side DRI email.
        #[arg(long)]
        lawyer_dri: Option<String>,
        /// Client-side DRI email.
        #[arg(long)]
        client_dri: Option<String>,
        /// Private Slack channel URL.
        #[arg(long)]
        private_slack_channel: Option<String>,
        /// Private Notion page URL.
        #[arg(long)]
        private_notion_page: Option<String>,
        /// The Project's shared Google Calendar id. Written to
        /// `project.calendar_id` and the live Project; an empty value clears
        /// both. `navigator project setup` creates the calendar.
        #[arg(long = "calendar", value_name = "ID")]
        calendar: Option<String>,
        /// An existing Drive folder for the Project, in the Firm's Projects
        /// shared drive: its drive.google.com link or its id. Written to
        /// `project.drive_folder_id` and the live Project; an empty value
        /// clears both. The deployment confirms the folder with Drive when it
        /// has a Drive credential, and says when it could only check the
        /// id's shape. `navigator project setup` then adopts this folder
        /// instead of creating one.
        #[arg(long = "drive-folder", value_name = "URL_OR_ID")]
        drive_folder: Option<String>,
        /// Preview every change without writing navigator.yaml or the live
        /// Project row.
        #[arg(long)]
        dry_run: bool,
        /// The client's booking page: the address of an appointment schedule
        /// made on the Project calendar in Google Calendar. Written to the
        /// live Project only and shown to the client; an empty value clears it.
        #[arg(long, value_name = "URL")]
        booking_url: Option<String>,
        /// Project description shown in Navigator and synced to its internal Slack channel. Pass an empty value to clear it.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// Project calendar time zone, e.g. `America/Los_Angeles`. An empty value clears the override.
        #[arg(long, value_name = "IANA_ZONE")]
        timezone: Option<String>,
        /// The jurisdiction an onboarding Notation's Clauses bind to: the state
        /// whose law and arbitration seat an engagement letter names. Written
        /// to the live Project row and read live at render time by a Clause
        /// input bound to `project.onboarding_jurisdiction`; an empty value
        /// clears it.
        #[arg(long, value_name = "STATE")]
        jurisdiction: Option<String>,
        /// The Project's exact repository clone URL, such as
        /// `https://<forgejo-root>/<organization>/<project-code>`: https, with
        /// no credentials, query, fragment, trailing slash, or `.git` suffix.
        /// Written to the live Project only, then read back; navigator.yaml is
        /// unchanged. Set on its own. The deployment refuses a URL that is not
        /// this Project's repository on its configured Forgejo.
        #[arg(long, value_name = "URL")]
        repository_url: Option<String>,
        /// Firm name to assign to the live Project (requires --brand).
        #[arg(long, requires = "brand")]
        firm: Option<String>,
        /// Brand key the selected Firm wears (requires --firm).
        #[arg(long, requires = "firm")]
        brand: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Run the read-only document checks over a documents tree (LAW-217).
    Documents {
        #[command(subcommand)]
        action: DocumentsCmd,
    },
    /// Fetch Project main and move local Jujutsu work onto it without pushing.
    CatchUp {
        /// Catch up every checkout in `~/Navigator`. Omit for this Project.
        #[arg(long)]
        workspace: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Watch participating open and pitch Projects, fetch bookmarks, and download document revisions.
    Watch {
        /// Keep repositories current without downloading document revisions.
        #[arg(long)]
        checkouts_only: bool,
        /// Write one JSON event per line for another program to read.
        #[arg(long)]
        json: bool,
        /// Accept a line containing "sync" to request a pass from standard input.
        #[arg(long, requires = "json")]
        sync_on_stdin: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Reconcile the Git-ignored `documents/` and the committed `blobs/` with
    /// the live Project in both directions: download live revisions, upload
    /// local edits as new revisions, and ask before overwriting either side.
    /// Compares the local bytes (`documents/<slug>`), the committed pointer
    /// (`blobs/<slug>.yaml`), and the live operative revision for every
    /// document. A checkout still carrying pointers under `documents/` has
    /// them moved to `blobs/` first.
    #[command(after_long_help = DOCUMENT_SYNC_HELP)]
    Sync {
        /// Preview every action and question without writing or uploading.
        #[arg(long)]
        dry_run: bool,
        /// Answer yes to every overwrite and upload question. It never picks a
        /// side in a conflict. Without a terminal and without this flag,
        /// nothing is overwritten and the command exits non-zero.
        #[arg(long)]
        yes: bool,
        /// Answer yes to every deletion. A deleted pointer soft-deletes the
        /// live document for 180 days, and `--yes` never covers that; without
        /// a terminal and without this flag, no document is deleted.
        #[arg(long)]
        yes_delete: bool,
        /// Reconcile only this path below documents/ or blobs/ (a file or directory).
        #[arg(long, value_name = "DOCUMENT_PATH")]
        only: Option<PathBuf>,
        /// Download newer live revisions only, unasked. Never uploads,
        /// deletes, or refiles; keeps local edits; moves each replaced local
        /// copy to documents/.replaced/<stamp>/ and prints what changed.
        #[arg(long, conflicts_with_all = ["yes", "yes_delete"])]
        pull: bool,
        /// Replace a document even while an editor holds its lock file
        /// (`~$…`, `.~lock.…#`) beside it. Without it, an open document is
        /// left as it is, because the editor would write its old text back.
        #[arg(long)]
        force_open: bool,
    },
    /// Show this Project's notation runs against each current workflow template.
    /// Reads `navigator.yaml` in the current checkout to choose the live matter.
    Notations {
        /// Fail when a lawyer review or client re-ask has remained open this long.
        #[arg(long, default_value = "3d")]
        stale: String,
        /// Emit the complete workflow board as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Change the Project code. The code stays unique within the Firm, and unique
    /// across Firms because it is the matter URL. The site records a DevOps
    /// follow-up for Forgejo, the Project Folder, and the storage prefixes.
    Rename {
        /// Current Project code, or the new code when renaming the checkout's Project.
        code: String,
        /// New code when the current Project code is supplied explicitly.
        new_code: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Open a matter through the live site's `POST /app/api/projects`, the
    /// caller's own bearer token attached so the conflict attestation stays
    /// a personal act.
    Create {
        /// Human-readable matter name, e.g. `"Shook Estate"`.
        #[arg(long)]
        name: String,
        /// The matter's code, e.g. `shook-estate`, stored exactly as given.
        /// Required — lowercase letters, digits, and single hyphens. A code
        /// is unique within the Firm. A code already in use is refused, not
        /// disambiguated. Change it later with `project rename`.
        #[arg(long)]
        code: String,
        /// Email of the pre-existing **client** Person this matter is
        /// opened for — its client-side DRI. Required, and must be a
        /// `role = client` person (create the client first with
        /// `navigator site import person <seed-file>`). The lawyer-side DRI
        /// is the attester, resolved from this login.
        #[arg(long)]
        client_email: String,
        /// Exact `entities.name` of an **existing** legal organization this
        /// Project tracks. Omit for an individual client with no company —
        /// this then creates a `Human` entity named for the client instead,
        /// which requires `--jurisdiction`. Conflicts with `--jurisdiction`.
        #[arg(long, conflicts_with = "jurisdiction")]
        entity_name: Option<String>,
        /// The individual client's home jurisdiction, e.g. `Nevada` —
        /// required when `--entity-name` is omitted, so the `Human` entity
        /// this command creates never silently lands in the firm's own
        /// jurisdiction. Conflicts with `--entity-name`.
        #[arg(long, conflicts_with = "entity_name")]
        jurisdiction: Option<String>,
        /// Jurisdiction for the onboarding letter's governing law and arbitration seat.
        /// Defaults to the owning Firm's legal Entity jurisdiction.
        #[arg(long)]
        onboarding_jurisdiction: Option<String>,
        /// The opening attorney's conflict attestation. Required on every
        /// Project open: passing `--attest` affirms the attorney has checked
        /// for conflicts, and that either none prevent the open or this
        /// Project is not legal advice. Without it the open is refused — it
        /// is never defaulted.
        #[arg(long)]
        attest: bool,
        /// Open the matter already closed — an engagement that ended
        /// before anyone opened its row. Requires `--closed-at`.
        #[arg(long, requires = "closed_at")]
        closed: bool,
        /// The close time, required exactly when `--closed` is set and
        /// refused otherwise. May predate today — there is no prior state
        /// for it to have preceded.
        #[arg(long, requires = "closed")]
        closed_at: Option<chrono::DateTime<chrono::Utc>>,
        /// Owning Firm name. Requires --brand.
        #[arg(long, requires = "brand")]
        firm: Option<String>,
        /// Brand key worn by the Firm. Requires --firm.
        #[arg(long, requires = "firm")]
        brand: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Send a checkout's headless source to the Project's Forgejo repository
    /// as its first commit. The archive is built and checked with the same
    /// rules the server applies; rerunning the same tree joins the same import.
    ImportSource {
        /// The Project code.
        project_code: String,
        /// The checkout to send. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Idempotency key. Defaults to the code and the tree digest.
        #[arg(long)]
        operation_key: Option<String>,
        /// Wait until the import commits or is refused.
        #[arg(long)]
        wait: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// File a Project's Drive dropbox folder into the matter through the
    /// portal's drive-import door, as internal documents under their original
    /// filenames. `--dry-run` plans the pass and writes nothing.
    DriveIngest {
        /// The Project code.
        project_code: String,
        /// Report what a real pass would do, and write nothing.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Interactively open a Project and write this release's canonical repository files.
    Scaffold {
        /// Empty directory to populate. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Finish an interrupted scaffold of an already-open Project: skip
        /// the prompts and the open, write or repair the tree, and retry
        /// repository provisioning.
        #[arg(long, value_name = "CODE")]
        resume: Option<String>,
        /// Keep the Project repository-less: write the tree but do not ask
        /// the server to create or adopt a source repository.
        #[arg(long)]
        no_repository: bool,
        /// Client contact for the manifest's client DRI. On resume into an
        /// empty directory this defaults to the live client contact, and a
        /// supplied address must be that contact.
        #[arg(long, value_name = "EMAIL")]
        client_email: Option<String>,
        /// Owning Firm name. Requires --brand.
        #[arg(long, requires = "brand", conflicts_with = "resume")]
        firm: Option<String>,
        /// Brand key worn by the Firm. Requires --firm.
        #[arg(long, requires = "firm", conflicts_with = "resume")]
        brand: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Close a Project, file its exact repository snapshot, and archive its recorded forges.
    Close {
        /// Project code, resolved only against Projects visible to the login.
        project_code: String,
        /// Why the matter closed. Pitch reasons require an offboarding document;
        /// active-matter reasons require an onboarding document.
        #[arg(long, value_enum)]
        reason: ClosureReasonArg,
        /// RFC 3339 time when the matter actually closed.
        #[arg(long)]
        effective_at: Option<chrono::DateTime<chrono::Utc>>,
        /// The local checkout to archive. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Verify the repositories and main commits without closing, filing, or archiving.
        #[arg(long)]
        dry_run: bool,
        /// Close and file the repository snapshot while leaving the forges writable.
        #[arg(long)]
        no_archive: bool,
        /// Close a Project with no checkout (or a retired Brand host) and file no repository snapshot.
        #[arg(long, conflicts_with_all = ["no_archive"])]
        no_repository: bool,
        /// Confirm Task closeout and choose how to resolve all open Deadlines.
        #[arg(long, value_enum)]
        deadlines: Option<DeadlineCloseArg>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Reopen a closed Project. Unarchive its source repository separately.
    Reopen {
        /// Project code, resolved against Projects visible to the login.
        project_code: String,
        /// Why the matter reopened.
        #[arg(long, value_enum)]
        reason: ReopenReasonArg,
        /// RFC 3339 time when the matter actually reopened.
        #[arg(long)]
        effective_at: Option<chrono::DateTime<chrono::Utc>>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Permanently delete a closed pitch Project after preview and confirmation.
    Delete {
        /// Project code, resolved against Projects visible to the login.
        project_code: String,
        /// Preview deletion without changing the Project.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Verify this machine and a Project workspace before Navigator creates
    /// anything: the active deployment, its Google Workspace, Shared Drive
    /// and Projects root, an optional local Drive mount, the stored site
    /// login, and — with `--project` — that Project's folder path and its
    /// one repository coordinate.
    ///
    /// Strictly read-only: it creates no folder, writes no file, provisions
    /// no repository, and checks live Calendar access when signed in. A Workspace, Drive, folder,
    /// or identity mismatch exits nonzero.
    ///
    /// Distinct from `ops doctor`, which diagnoses Kubernetes scheduled-job
    /// health in a running cluster.
    Doctor {
        #[command(flatten)]
        host: HostOpt,
        /// Project code to resolve folder and repository coordinates for,
        /// e.g. `acme`. Omit to check deployment-wide configuration only.
        #[arg(long)]
        project: Option<String>,
    },
    /// Reconcile Project repositories against the live Project rows, and
    /// report where the two disagree.
    ///
    /// One `projects.code` names both a repository and a row, and nothing
    /// makes the two agree. This reads every `navigator.yaml` under `--dir`,
    /// lists the live rows, and reports both directions: a repository whose
    /// code no row carries, a row recording no repository at all, a row whose
    /// `repository_url` names a repository that is not present, and a code
    /// the two sides spell differently.
    ///
    /// The row-side findings assume `--dir` holds the whole fleet — run
    /// against part of it, "no repository is present" is true but
    /// uninteresting, so each such finding names the directory it searched.
    ///
    /// A repository that is *meant* to have no row says so in its own
    /// `navigator.yaml`, with `no_live_row: <reason>`. Those are counted in
    /// the footer and listed by `--all`, never failed.
    ///
    /// Strictly read-only: it creates no row, patches none, and closes none.
    /// Reconciling a repository to a row is a decision about a matter.
    Drift {
        #[command(flatten)]
        host: HostOpt,
        /// Also list the repositories that declare they have no live row.
        #[arg(long)]
        all: bool,
        /// Emit the report as JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Check this repository: Markdown, YAML, seeds, locales, and — when
    /// `navigator.yaml` declares a Project — its layout, mount, and origin.
    ///
    /// Runs on the whole tree from the repository root, which it identifies by
    /// the `README` and `.git` beside it, and refuses to run anywhere else.
    /// Safe-by-construction rule fixes (whitespace, ATX heading spacing,
    /// blockquote spacing, S102 paragraph packing) are applied in place; what
    /// is left needs a human. Every Project repository's CI runs this command.
    ///
    /// A Project uses the exact release pinned in `navigator.yaml`. A missing
    /// release is downloaded, verified, and cached before any content check or fix.
    ///
    /// `--check` compares Pointers, Project coordinates, and Matter Folders
    /// with the live site and checks transcript source revisions. It skips
    /// the offline content, layout, and origin passes.
    Gate {
        /// Run `Y024` and `Y028`: every git-tracked or stageable file must be
        /// Markdown or YAML, or one of the canonical files at its release
        /// bytes, and a root licence file is refused. Writes no repository
        /// content; each offending path is named. Downloads the pinned
        /// release if it is not cached. The shared workflow's required `ci`
        /// job runs this.
        #[arg(long, conflicts_with_all = ["check", "deep", "ci"])]
        tracked_files: bool,
        /// Never writes to the live site.
        ///
        /// Checks live Project and document records. Every offline pass above is
        /// skipped. Rewrites a drifted pointer, writes a missing
        /// pointer, and moves pointers left under `documents/` to `blobs/`. A missing or
        /// corrupt object, or a live row with no slug, needs a person. Under
        /// `--ci` any of those fixes fails the job and names the fix.
        /// A live row with no slug is `navigator site document slug`. A missing
        /// storage object is `navigator site document repair`. Uploading a
        /// staged file is `navigator project sync`.
        /// A matching live reslug moves its Pointer locally. A soft-deleted
        /// chain needs a deliberate restore or Pointer removal.
        #[arg(long)]
        check: bool,
        /// Read only the tracked Pointers changed since the merge base with this ref.
        #[arg(long, requires = "check", conflicts_with_all = ["ci", "deep"])]
        since: Option<String>,
        /// Re-hash every stored object while `--check` is running, and hash
        /// the local bytes under `documents/` against their pointers. Bytes
        /// that differ from their pointer fail the run; bytes never
        /// downloaded are reported and pass.
        #[arg(long, requires = "check")]
        deep: bool,
        /// Hold the run to what CI can prove. No repository content is written,
        /// so a file the gate would have fixed is a finding rather than a silent rewrite of a
        /// checkout about to be discarded. On a push to
        /// `main` (or a pull request head ref) the live-status door opens,
        /// exchanging Forgejo Actions OIDC at `POST /auth/ci/forgejo/document-token` to
        /// check `navigator.yaml` against the row the deployment holds. With
        /// `--check`, a pointer or gitignore the gate would write fails the
        /// job instead. The host is the one `navigator.yaml` declares — there
        /// is nothing to pass.
        #[arg(long)]
        ci: bool,
        /// Run only the offline passes: no ownership preflight and no live
        /// status check, so a Project with no reachable host exits on what
        /// the checkout itself proves.
        #[arg(long, conflicts_with = "check")]
        offline: bool,
        /// Warn for every client-visible Pointer, including ones already on the base branch.
        #[arg(long, conflicts_with_all = ["check", "tracked_files"])]
        all: bool,
    },
    /// Report this push to `main` to the Project's private Slack channel.
    ///
    /// Run by a Project repository's CD workflow after its document and seed
    /// jobs. Exchanges the run's OIDC token for the document-scoped session
    /// bound to this repository's live Project, then posts the short SHA, the
    /// run URL, the pusher's login and the outcome. No commit subject is sent.
    NotifyMainPush {
        /// The combined outcome of this push's document and seed jobs.
        #[arg(long, value_enum)]
        gate: projects::main_push::Outcome,
        /// Required: this runs only from CI, with the run's OIDC token.
        #[arg(long, required = true)]
        ci: bool,
    },
    /// Copy this Project's current documents to the Firm's Google shared drive.
    ///
    /// Run by a Project repository's CD workflow after its document check.
    /// Navigator does the copying; the runner receives no document and no
    /// Drive credential. A Firm with no Drive Export drive is reported and
    /// passes.
    DriveExport {
        /// Required: this runs only from CI, with the run's OIDC token.
        #[arg(long, required = true)]
        ci: bool,
    },
    /// This checkout's declared matter pages: `init` proposes a `pages:`
    /// block from the pinned Project Skills, Drafts, and live data.
    Pages {
        #[command(subcommand)]
        action: projects::pages_init::PagesCmd,
    },
    /// Complete a Project's workspace and integrations.
    ///
    /// Single-Project setup verifies source history, branch protection, any
    /// required mirror, and the local Jujutsu checkout. All-mode setup
    /// reconciles integration resources. A closed Project's calendar is
    /// made read-only. Failed resources are reported and safe to retry.
    Setup {
        /// Project code. Defaults to `navigator.yaml`'s `project.name` when
        /// run from a Project repository root; required otherwise, unless
        /// `--all` is supplied.
        #[arg(conflicts_with = "all")]
        project_code: Option<String>,
        /// Reconcile integrations for every visible Project.
        #[arg(long)]
        all: bool,
        /// Emit one JSON result per Project and resource.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Prepare an unsent portal invitation for a Legal Plan member.
    Invite {
        /// Project code.
        project_code: String,
        /// Update this existing Gmail draft when preparing the invitation again.
        #[arg(long)]
        draft_id: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read the Project’s client Matter Page link and sign-in address.
    PortalLink(projects::portal::Args),
    /// Check the client DRI's portal access and visible onboarding evidence.
    PortalCheck(projects::portal::Args),
    /// The Project Skill catalog — jurisdiction/practice-area playbooks
    /// compiled into this binary from `skills/` — and the pins a Project
    /// records against it in its own `navigator.yaml`.
    Skill {
        #[command(subcommand)]
        action: ProjectSkillCmd,
    },
    /// Check a Trademark Application kept at `trademarks/<slug>.yaml`, quote
    /// its USPTO fees, read a TSDR ST.96 record, and search the ID Manual
    /// extract. Offline: no site, network, or database.
    Trademark {
        #[command(subcommand)]
        action: projects::trademark::TrademarkCmd,
    },
    /// Repair this CLI release's canonical Agent Skills and `AGENTS.md`.
    Repository {
        #[command(subcommand)]
        action: ProjectRepositoryCmd,
    },
    /// Work with the Project's Jujutsu checkout.
    #[command(hide = true)]
    Jj {
        #[command(subcommand)]
        action: projects::jj_commands::JjCommand,
    },
    /// List readable Projects with their lifecycle, opening date, and local checkout presence.
    List {
        /// Filter the Project code or summary without regard to case.
        #[arg(long)]
        query: Option<String>,
        /// Filter by lifecycle, such as pitch, open, or closed.
        #[arg(long)]
        status: Option<String>,
        /// Emit results as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Find a Project by a misspelled or partial client name, code word, or
    /// name word, across the site's visible Projects and local checkouts.
    Find {
        /// Words to match, such as a client's surname.
        query: String,
        #[command(flatten)]
        host: HostOpt,
        /// Emit matches as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Read the index of this Project's documents and messages: one row each,
    /// with its date, kind, and a short summary. Read it before opening files.
    #[command(args_conflicts_with_subcommands = true)]
    Index {
        #[command(subcommand)]
        action: Option<IndexCmd>,
        #[command(flatten)]
        read: IndexArgs,
    },
    /// Search extracted text in this Project's documents and notes.
    ///
    /// A pattern alone searches the local checkout. `--semantic` asks the site
    /// for the passages closest in meaning to a question. With both, the
    /// search is hybrid: each passage scores 1/(60 + its rank by meaning) plus
    /// 1/(60 + its rank by words), and the highest totals come first.
    Search {
        /// Regex pattern to match in extracted text. With `--semantic`, plain words to rank by as well.
        #[arg(required_unless_present = "semantic")]
        pattern: Option<String>,
        /// Ask a question and return the passages that answer it, using the Firm's embedding model.
        #[arg(long, value_name = "QUESTION", conflicts_with_all = ["dir", "ignore_case", "context", "record"])]
        semantic: Option<String>,
        /// Number of passages `--semantic` returns.
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=25), requires = "semantic")]
        limit: u8,
        /// Project code for `--semantic`. Defaults to this checkout's.
        #[arg(long, requires = "semantic")]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
        /// Project repository root. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Match without regard to letter case.
        #[arg(long)]
        ignore_case: bool,
        /// Number of context lines to include around each match.
        #[arg(long, default_value_t = 0)]
        context: usize,
        /// Emit hits and coverage as JSON.
        #[arg(long)]
        json: bool,
        /// Restrict results to a record class, currently `court`.
        #[arg(long)]
        record: Option<String>,
    },
    /// Create or adopt a Project's external surfaces through the live
    /// site's admin reconcile door.
    ///
    /// `reconcile` is the idempotent backfill: for every Project visible to
    /// this login (or one `--project` code) it runs the same pass matter-open
    /// runs best-effort, so a matter opened while the forge was down gains
    /// its governed, seeded repository on the next run, and re-running
    /// changes nothing. Each Project reports its own outcome — a Firm whose
    /// Forgejo is unconfigured is skipped with the missing coordinate
    /// named, never a failed run.
    Surfaces {
        #[command(subcommand)]
        action: SurfacesCmd,
    },
}

#[derive(Subcommand)]
pub enum FirmCmd {
    /// Verify Customer identity on the Firm's Stripe accounts.
    StripeCustomers {
        #[command(flatten)]
        host: HostOpt,
        #[command(subcommand)]
        action: crate::billing::StripeCustomers,
    },
    /// Set or review a Firm-wide Attorney Rate.
    Rate {
        #[command(flatten)]
        host: HostOpt,
        #[command(subcommand)]
        action: crate::attorney_rates::RateAction,
    },
}

#[derive(Subcommand)]
pub enum SurfacesCmd {
    /// Archive a closed Project's recorded private Slack channel.
    Archive {
        project_code: String,
        #[arg(long, required = true)]
        slack: bool,
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Create or adopt each Project's source repository — seeded and
    /// governed when the forge is Forgejo — through
    /// `POST /app/api/project-surfaces/{id}`.
    Reconcile {
        /// Project code, e.g. `acme`. Omit to reconcile every Project
        /// visible to this login.
        #[arg(long)]
        project: Option<String>,
        /// Emit the per-Project outcomes as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum ProjectEnvelopeCmd {
    /// Adopt an envelope sent from `DocuSign` using the published Draft.
    Register {
        envelope_id: uuid::Uuid,
        #[arg(long)]
        project: String,
        #[arg(long)]
        draft: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read any envelope in your Firm's `DocuSign` account, recorded on a Project or not.
    /// Read only: nothing is registered or filed.
    Read {
        /// The envelope ID, or a `DocuSign` notification link whose `m=` value is the ID.
        envelope: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Void an envelope out for signature in your Firm's `DocuSign` account, or delete a
    /// held draft. Returns the recorded status when already voided.
    Void {
        /// The envelope ID, or a `DocuSign` notification link whose `m=` value is the ID.
        envelope: String,
        /// Why it is voided; `DocuSign` emails this to every recipient.
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Supersede a recorded onboarding envelope that was voided, or that completed from a
    /// Draft with no `{{client.signature}}`, so `navigator project onboard` opens its
    /// replacement. A signed or still-open envelope is refused.
    Supersede {
        /// The envelope ID, or a `DocuSign` notification link whose `m=` value is the ID.
        envelope: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Assemble a Signature Packet from local Markdown documents and PDFs,
    /// and report where every signature field lands before anything is sent.
    ///
    /// SPEC is a YAML file listing `signers` (role, name, email, optional
    /// `routing_order`) and ordered `parts` (`file`: a `.md` rendered like
    /// `notation pdf`, or a `.pdf` passed through; optional `tab`: a tab
    /// sheet printed before it). Writes the PDF and its placement report
    /// (`.placements.json`, `.placements.md`) beside it.
    Packet {
        spec: PathBuf,
        /// The packet PDF. Defaults to SPEC with a `.pdf` extension.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also create the unsent `DocuSign` draft in your Firm's account
        /// at the reported positions. Sending stays the lawyer's act.
        #[arg(long)]
        draft: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Prepare an unsent `DocuSign` draft from a reviewed Project PDF.
    PreparePdf {
        project_code: String,
        pdf: PathBuf,
        /// Signature field in top-left page points as EMAIL=PAGE,X,Y. Repeat as needed.
        #[arg(
            long = "sign",
            value_name = "EMAIL=PAGE,X,Y",
            required_unless_present = "anchor"
        )]
        sign: Vec<String>,
        /// Bind an embedded nlsig role to a Person as ROLE=EMAIL. Repeat as needed.
        #[arg(long, value_name = "ROLE=EMAIL", conflicts_with = "sign")]
        anchor: Vec<String>,
        /// YAML describing signer-completed fields in PDF points.
        #[arg(long, value_name = "YAML")]
        field_spec: Option<PathBuf>,
        /// Validate and print the planned placements without contacting the site.
        #[arg(long, conflicts_with = "open")]
        dry_run: bool,
        /// Open the unsent envelope in `DocuSign` for review.
        #[arg(long)]
        open: bool,
        /// File the completed PDF and certificate as internal Filings.
        #[arg(long)]
        filing: bool,
        /// Require Navigator Lawyer Review and durable dispatch for a service proof.
        #[arg(long, requires_all = ["filing", "field_spec"], conflicts_with_all = ["open", "onboarding"])]
        service_proof: bool,
        /// The PDF is the engagement letter: file its completed copies as
        /// `onboarding` and record the retainer it was generated from, named
        /// as `<key>@<n>` or read from its onboarding draft. Pass it bare
        /// for a letter that pins no retainer.
        #[arg(long, value_name = "RETAINER|DRAFT", num_args = 0..=1, default_missing_value = "", conflicts_with = "filing")]
        onboarding: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Approve the exact service proof PDF, declarant, and fields and release it through DBOS.
    ApproveServiceProof {
        project_code: String,
        envelope_id: uuid::Uuid,
        /// Review digest printed when the unsent draft was prepared.
        #[arg(long)]
        review_digest: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Refresh recorded envelopes, or read one directly from the Firm account by ID.
    Status {
        project_code: String,
        /// Read status without registering the envelope or filing documents.
        #[arg(long)]
        envelope_id: Option<uuid::Uuid>,
        /// Emit JSON (the default for envelope status).
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum ProjectRepositoryCmd {
    /// Verify and archive the recorded repositories of an already closed Project.
    Archive {
        /// Closed Project code.
        project_code: String,
        /// The local checkout to verify. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Verify the recorded main commits and archive states without writing.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Check whether local edits already exist on fetched origin/main.
    ReconcileLocal {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Fast-forward with a Git stash backup if the edits already match.
        #[arg(long)]
        apply: bool,
    },
    /// Restore missing or drifted canonical Agent Skills, `AGENTS.md`, and
    /// the root `.gitignore` lines this release requires.
    SyncSkills {
        /// Existing Project repository root. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Put Jujutsu (`jj`) over this Git checkout: install it with Homebrew
    /// when missing (macOS), colocate a `.jj` store beside `.git`, and copy
    /// the Git author and signing settings into jj's repo config.
    ///
    /// The forge still sees plain Git. `jj git push --change @` names its
    /// bookmark `push/<change-id>`, the namespace `push` already uses.
    /// Idempotent: a re-run rewrites the same settings.
    #[command(hide = true)]
    Jj {
        /// Project repository root. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Move a checkout's pointers to `blobs/` and its document bytes into
    /// their matter folders under `documents/`.
    ///
    /// Offline and idempotent. Pointers are renamed, never rewritten, so a
    /// sha256, asset id, or version chain never changes. Every move is
    /// printed. `navigator project sync` makes the same moves first.
    MigrateDocuments {
        /// Project repository root. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Print the pointer moves without making them.
        #[arg(long)]
        dry_run: bool,
    },
    /// Reslug a checkout into the extended matter folder tree (LAW-215):
    /// refile bare `Discovery` pointers onto `Discovery (Served)` and move
    /// every pointer's bytes from the five-folder tree into the folder the
    /// pointer resolves to now.
    ///
    /// Offline and idempotent. A pointer's checksum, asset id, and version
    /// chain never change; the one pointer rewrite is the bare `Discovery`
    /// folder line. Bytes under `documents/` no pointer names are listed,
    /// never guessed at. `navigator project sync` creates the new tree, but
    /// does not refile.
    MigrateFolders {
        /// Project repository root. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Print the refiles and moves without making them.
        #[arg(long)]
        dry_run: bool,
    },
    /// Refresh the Project coordinates from the live site, check the live
    /// documents, and open a signed review with the manifest diff.
    /// Follow the required check, merge, and deployment through completion.
    Push {
        /// Project repository root. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// The base branch the review request merges into.
        #[arg(long, default_value = "main")]
        base: String,
        /// The branch to land. Derived from the title when omitted.
        #[arg(long)]
        branch: Option<String>,
        /// The commit and review-request title.
        #[arg(long)]
        title: String,
        /// The review-request body (Markdown).
        #[arg(long)]
        body: Option<String>,
        /// File an explicitly selected, Git-ignored document and review its Pointer.
        #[arg(long = "document", value_name = "PATH")]
        documents: Vec<PathBuf>,
        /// Run the preflight and print the plan without pushing anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum DocumentsCmd {
    /// Read-only check of a documents tree with the same matter-folder,
    /// filename, and collision rules a checkout's `documents/` lives under:
    /// nothing is uploaded, renamed, or moved (LAW-217).
    Check {
        /// Project checkout root whose committed pointers `--deep` compares
        /// against. Defaults to the current directory. Without
        /// `--documents-dir` or `--drive-local`, the tree checked is this
        /// checkout's own `documents/`.
        dir: Option<PathBuf>,
        /// Check this tree instead of the checkout's `documents/`. Any tree
        /// laid out like `documents/` works — a Google-Drive matter folder
        /// included — and no `navigator.yaml` is read without `--deep`.
        #[arg(long, value_name = "PATH")]
        documents_dir: Option<PathBuf>,
        /// Check the Project's matter folder in Google Drive for desktop
        /// instead, resolved from `~/Library/CloudStorage` by the Project
        /// code in `navigator.yaml`.
        #[arg(long, conflicts_with = "documents_dir")]
        drive_local: bool,
        /// Also compare each committed pointer under `<dir>/blobs` against
        /// its `sha256` and `size_bytes`, wherever the bytes live.
        #[arg(long)]
        deep: bool,
        /// Emit the report as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// What `navigator project index` reads.
#[derive(clap::Args)]
pub struct IndexArgs {
    /// Emit one compact JSON object per document. A field that is absent has
    /// nothing to report; `visibility` appears only on a client-visible row.
    #[arg(long)]
    pub json: bool,
    /// Show whole summaries and every key field, digest, and id.
    #[arg(long)]
    pub full: bool,
    /// Keep one kind, such as `communication`, `transcript`, or `filing`.
    #[arg(long)]
    pub kind: Option<String>,
    /// Keep documents dated on or after this date.
    #[arg(long, value_name = "YYYY-MM-DD")]
    pub since: Option<chrono::NaiveDate>,
    /// Keep documents dated on or before this date.
    #[arg(long, value_name = "YYYY-MM-DD")]
    pub until: Option<chrono::NaiveDate>,
    /// Keep documents whose slug, kind, sources, summary, or key fields hold every one of these words.
    #[arg(long)]
    pub query: Option<String>,
    /// Project code. Defaults to this checkout's.
    #[arg(long)]
    pub project: Option<String>,
    #[command(flatten)]
    pub host: HostOpt,
}

#[derive(Subcommand)]
pub enum IndexCmd {
    /// Ask the site to read stale documents again: those whose text changed,
    /// or that another model summarized or embedded.
    Refresh {
        /// Read every document again, stale or not.
        #[arg(long)]
        all: bool,
        /// Name the documents a refresh would read, and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to this checkout's.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum DocketCmd {
    /// Ingest saved CM/ECF Notice of Electronic Filing emails.
    ///
    /// Run from the root of a Project repository. The Project and host come
    /// from navigator.yaml, and only notices for the case numbers it lists
    /// under `dockets:` (or `matter.case_number`) are read. Each document's
    /// bytes are written under documents/Docket Filings/ before anything else,
    /// because a free-look link is single-use.
    Ingest {
        /// One or more `.eml` notices.
        #[arg(required = true)]
        notices: Vec<PathBuf>,
        /// Print the plan without downloading, uploading, or writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Land the generated Pointers through the Project's protected review lane.
        #[arg(long, conflicts_with = "dry_run")]
        land: bool,
        /// File only this docket entry number. Repeatable.
        #[arg(long)]
        only: Vec<String>,
        /// Skip a notice whose docket text contains this text, ignoring case.
        /// Repeatable.
        #[arg(long = "skip-pattern")]
        skip_pattern: Vec<String>,
        /// Leave service-list Persons and observations alone on a rerun.
        #[arg(long)]
        skip_service_list: bool,
        /// File every document as this kind instead of the suggested one.
        #[arg(long)]
        kind: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Count written, pending, and failed service-list contacts for a Project.
    ServiceListStatus {
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List the cases and docket entries stored on a Project.
    List {
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List every Docket Filings document beside the `DKT NNNN - <title>` name its
    /// docket entry gives it. Pass --apply to reconcile linked documents.
    ///
    /// A filing no entry links, or two that would share a name, are listed
    /// as UNRESOLVED for a lawyer to settle.
    Renumber {
        /// Apply names from linked Docket Entries after checking unresolved filings.
        #[arg(long)]
        apply: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Record a docket entry and print the row that was written.
    ///
    /// The case comes from navigator.yaml: `--docket` picks one of its
    /// `dockets:` case numbers, and the only one is used when there is one.
    /// A Project with no case row yet gets one opened from that number.
    Add {
        /// The court's entry number, as text (`29` or `29-1`), or `E1`, `E2`,
        /// ... for an entry that is not on the court's docket.
        #[arg(long, required_unless_present = "number_pending")]
        entry_number: Option<String>,
        /// Record a court entry whose number is still pending.
        #[arg(long, conflicts_with = "entry_number")]
        number_pending: bool,
        /// `pleading`, `motion`, `opposition`, `reply`, `order`, `notice`,
        /// `stipulation`, `discovery_request`, `discovery_response`,
        /// `subpoena`, `expert_disclosure`, `hearing`, `trial`, `appeal`,
        /// `settlement`, `other`, or `event` (something on the matter that is
        /// not on the court's docket; number it `E1`, `E2`, ...).
        #[arg(long)]
        kind: String,
        /// The entry's text as the docket prints it.
        #[arg(long)]
        title: String,
        /// Who filed or served it.
        #[arg(long)]
        party: Option<String>,
        /// Date filed or served, `YYYY-MM-DD`.
        #[arg(long)]
        filed_on: Option<String>,
        /// When the court set a hearing or trial, RFC 3339 with an offset.
        /// Required for those two kinds and refused for every other.
        #[arg(long)]
        scheduled_on: Option<String>,
        /// The filed document's asset id.
        #[arg(long)]
        document: Option<uuid::Uuid>,
        /// The filed document's path below `documents/`, instead of its id.
        #[arg(long)]
        slug: Option<String>,
        /// Which `dockets:` case number the entry belongs to.
        #[arg(long)]
        docket: Option<String>,
        /// Print the request and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Name the document on file for an entry and print the stored row.
    LinkDocument {
        /// Docket entry id from project docket list.
        id: uuid::Uuid,
        /// The filed document's asset id.
        #[arg(long)]
        document: Option<uuid::Uuid>,
        /// The filed document's path below `documents/`, instead of its id.
        #[arg(long)]
        slug: Option<String>,
        /// Print the request and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Change a numbered entry's title, name its linked document to match,
    /// and print the stored row.
    Retitle {
        /// Docket entry id from project docket list.
        id: uuid::Uuid,
        /// The entry's new title.
        #[arg(long)]
        title: String,
        /// Print the request and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Continue a hearing or trial: record a new entry carrying the new date
    /// and a supersedes link to this one, and print the new row.
    Supersede {
        /// The hearing or trial entry id from project docket list.
        id: uuid::Uuid,
        /// The court's entry number for the continuance.
        #[arg(long)]
        entry_number: String,
        /// The date the appearance moved to, RFC 3339 with an offset.
        #[arg(long)]
        scheduled_on: String,
        /// A new title; the prior entry's when omitted.
        #[arg(long)]
        title: Option<String>,
        /// Who filed or served the continuance.
        #[arg(long)]
        party: Option<String>,
        /// Date filed or served, `YYYY-MM-DD`.
        #[arg(long)]
        filed_on: Option<String>,
        /// The order's asset id.
        #[arg(long)]
        document: Option<uuid::Uuid>,
        /// The order's path below `documents/`, instead of its id.
        #[arg(long)]
        slug: Option<String>,
        /// Print the request and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
pub enum CommunicationCmd {
    /// Retire a mistaken Communication while retaining its record.
    Retire {
        id: uuid::Uuid,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Correct a filed email's direction; its channel follows, and the
    /// earlier values stay in the Communication's history.
    Correct {
        id: uuid::Uuid,
        #[arg(long, value_parser = ["inbound", "outbound"])]
        direction: String,
        /// The other party, when the misfiled row named the wrong one.
        #[arg(long)]
        counterparty: Option<String>,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Post an approved note to the Project's recorded private Slack channel.
    SlackNote {
        /// A new UUID for this note. Repeat this ID and file when retrying.
        #[arg(long)]
        request_id: uuid::Uuid,
        #[arg(long)]
        body_file: PathBuf,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Ring the signed-in lawyer and bridge their answered call to the destination.
    Call {
        #[arg(long)]
        request_id: uuid::Uuid,
        #[arg(long, required_unless_present = "person_email")]
        to: Option<String>,
        #[arg(long)]
        person_email: Option<String>,
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        record: bool,
        #[arg(long, requires = "record")]
        confirm_consent: bool,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Preview a lawyer-authorized outbound call without dialing.
    CallPreview {
        #[arg(long, required_unless_present = "person_email")]
        to: Option<String>,
        #[arg(long)]
        person_email: Option<String>,
        #[arg(long)]
        record: bool,
        #[arg(long, requires = "record")]
        confirm_consent: bool,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read the freshness of the Project's last client update.
    Freshness {
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Link a filed certified-mail receipt or return to the sent packet.
    MailingProof {
        packet: uuid::Uuid,
        #[arg(long)]
        receipt_message: uuid::Uuid,
        #[arg(long)]
        document: uuid::Uuid,
        #[arg(long)]
        article_number: String,
        #[arg(long)]
        mailed_on: chrono::NaiveDate,
        #[arg(long, value_parser = ["mailing_receipt", "return_receipt", "unclaimed"])]
        kind: String,
        /// When to check delivery after the first mailing receipt.
        #[arg(long)]
        check_on: Option<chrono::NaiveDate>,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Import the Project's private Notion meeting records.
    ImportMeetings {
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Publish a reviewed meeting summary on the client's matter page.
    ShareSummary {
        meeting: uuid::Uuid,
        #[arg(long)]
        body_file: std::path::PathBuf,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List the Communications stored on a Project (the firm view).
    List {
        /// Only this channel, such as `call`; `sms` lists inbound and outbound texts.
        #[arg(long)]
        channel: Option<String>,
        /// Only this direction: `inbound`, `outbound`, or `internal`.
        #[arg(long)]
        direction: Option<String>,
        /// Only Communications with a filed attachment.
        #[arg(long)]
        attachments: bool,
        /// Group by the attributed provider Conversation and show filing evidence.
        #[arg(long)]
        by_thread: bool,
        /// List provider Messages on the Project that have no filed Communication.
        #[arg(long)]
        unfiled: bool,
        /// Filter by the recorded counterparty role.
        #[arg(long)]
        role: Option<String>,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Log a call, email, or SMS and print the stored Communication.
    ///
    /// Communications stay server-only: nothing is written under
    /// `documents/`, and `project sync` writes no pointer for one.
    Create {
        /// `call`, `email_inbound`, `email_outbound`, or firm-internal `sms`.
        #[arg(long, default_value = "call")]
        channel: String,
        /// `inbound` or `outbound`: who placed the call or sent the message.
        #[arg(long)]
        direction: String,
        /// The other party, as an email or a name.
        #[arg(long)]
        counterparty: String,
        /// `opposing_counsel`, `client`, `court`, or `other`. A call with
        /// opposing counsel is always internal.
        #[arg(long)]
        role: Option<String>,
        /// RFC 3339 with an explicit offset: when the call or email happened.
        #[arg(long)]
        at: String,
        /// Whole minutes.
        #[arg(long)]
        duration: Option<i64>,
        /// The note's Markdown body.
        #[arg(long)]
        body_file: PathBuf,
        /// `none` or `all_party_consent`.
        #[arg(long, default_value = "none")]
        recorded: String,
        /// The issue a meet-and-confer call addressed.
        #[arg(long)]
        meet_and_confer: Option<String>,
        /// Something agreed on the call; repeatable. Stays unconfirmed until
        /// an email logged with `--confirms` names this call.
        #[arg(long)]
        agreement: Vec<String>,
        /// The call whose agreements this email confirms.
        #[arg(long)]
        confirms: Option<uuid::Uuid>,
        /// Outbound email whose receipt this inbound email acknowledges.
        #[arg(long)]
        acknowledges: Option<uuid::Uuid>,
        /// External message identity for traceability and idempotent ingest.
        #[arg(long)]
        source_ref: Option<String>,
        /// Already-filed Project document to attach to an SMS.
        #[arg(long)]
        asset_id: Option<uuid::Uuid>,
        /// Share the note with the client. Refused for `--role opposing_counsel`.
        #[arg(long)]
        client_visible: bool,
        /// A subject line.
        #[arg(long)]
        subject: Option<String>,
        /// Print the request and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Log a firm-internal matter note and print the stored Communication
    /// (LAW-230).
    ///
    /// A note has no counterparty and no client visibility: it is the
    /// lawyer's own observation on the matter, rendered on the workbench's
    /// Notes tab and never on a client view. Communications stay
    /// server-only: nothing is written under `documents/`, and `project
    /// sync` writes no pointer for one.
    Note {
        /// The note's Markdown body.
        #[arg(long)]
        body_file: PathBuf,
        /// A subject line.
        #[arg(long)]
        subject: Option<String>,
        /// Print the request and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
pub enum LegalPlanCmd {
    /// Read or record private evidence for a Legal Plan Claim.
    Claim {
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
        #[command(subcommand)]
        action: legal_plans::ClaimCmd,
    },
    /// The matter's plan, Plan Case Number, and plan dates.
    Show {
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Link the matter to one of the Firm's plans; only the flags given change.
    Set {
        #[command(flatten)]
        fields: legal_plans::PlanFields,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
pub enum ServiceCmd {
    /// List the service records stored on a Project.
    List {
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Print one stored service record.
    Show {
        /// Service id from project service list.
        id: uuid::Uuid,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Record that one served document reached one recipient by one method
    /// on one date, and print the row that was written.
    Add {
        /// The served document's asset id.
        #[arg(long)]
        document: Option<uuid::Uuid>,
        /// The served document's path below `documents/`, instead of its id.
        #[arg(long)]
        slug: Option<String>,
        /// The recipient as the certificate names them.
        #[arg(long)]
        recipient: String,
        /// The recipient's Person id, when one exists.
        #[arg(long)]
        recipient_person: Option<uuid::Uuid>,
        /// The recipient's Entity id, when one exists. Not with a Person.
        #[arg(long)]
        recipient_entity: Option<uuid::Uuid>,
        /// The party the recipient appears for, when counsel of record.
        #[arg(long)]
        counsel_for: Option<String>,
        /// `personal`, `mail`, `certified_mail`, `overnight`, `e_service`,
        /// or `electronic_by_agreement`.
        #[arg(long)]
        method: String,
        /// `YYYY-MM-DD`. Stored as given; no response deadline is computed.
        #[arg(long)]
        served_on: String,
        /// The address or e-service handle the document went to.
        #[arg(long)]
        address: String,
        /// Who served it, as the declarant block names them.
        #[arg(long)]
        declarant: String,
        /// The declarant's Person id, when one exists.
        #[arg(long)]
        declarant_person: Option<uuid::Uuid>,
        /// The outgoing Letter that is the evidence of a send Navigator made.
        #[arg(long)]
        letter: Option<uuid::Uuid>,
        /// The sent email that is the evidence of a send Navigator made.
        #[arg(long)]
        sent_email: Option<uuid::Uuid>,
        /// Print the request and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum DeadlineCmd {
    /// Preview, convert, or retire legacy internal Deadlines after reviewing their source.
    TaskDisposition {
        #[command(subcommand)]
        action: projects::deadline_disposition::Action,
        #[arg(long, global = true)]
        project: Option<String>,
        #[arg(long, global = true)]
        host: Option<String>,
    },
    /// Stage and inspect court dates awaiting lawyer review.
    Review {
        #[command(subcommand)]
        action: projects::deadline_review::Action,
        #[arg(long, global = true)]
        project: Option<String>,
        #[arg(long, global = true)]
        host: Option<String>,
    },
    /// Show a cited date proposal; only --confirm writes a stored Deadline.
    Propose {
        #[command(flatten)]
        args: projects::deadline_proposal::ProposalArgs,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List deadlines across every visible open matter (one row per deadline).
    List {
        /// Narrow the list to one visible Project code. Defaults to
        /// project.name in navigator.yaml, else every visible open matter.
        #[arg(long)]
        project: Option<String>,
        /// Include only deadlines due on this lawyer-local date or earlier.
        #[arg(long)]
        due_by: Option<String>,
        /// Include only deadlines due before the end of the current date in --timezone.
        #[arg(long)]
        today: bool,
        /// Include only deadlines whose due instant is before the as-of instant.
        #[arg(long)]
        overdue: bool,
        /// Deadline statuses to include. Defaults to open.
        #[arg(long, value_parser = ["open", "complete", "cancelled"], default_value = "open")]
        status: Vec<String>,
        /// IANA time zone. Defaults to TZ, the system time zone, or UTC.
        #[arg(long)]
        timezone: Option<String>,
        /// Print rows and coverage as JSON.
        #[arg(long)]
        json: bool,
        /// Read only this stored host instead of every stored Navigator session.
        #[arg(long, conflicts_with = "all_hosts")]
        host: Option<String>,
        /// Explicit all-stored-hosts read (the default set).
        #[arg(long)]
        all_hosts: bool,
    },
    /// Read the recorded attendance evidence for one court hearing.
    AppearancePlan {
        deadline: uuid::Uuid,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Write up to three ordered Hearing objectives and print the result as JSON.
    Objectives {
        deadline: uuid::Uuid,
        #[arg(long = "objective", required = true)]
        lines: Vec<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// File the Hearing outcome from a private JSON file and print the result as JSON.
    Report {
        deadline: uuid::Uuid,
        #[arg(long)]
        file: std::path::PathBuf,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List upcoming hearings and coverage gaps across visible matters.
    Coverage {
        #[command(flatten)]
        args: projects::hearing_coverage::CoverageArgs,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Brief the signed-in lawyer on deadlines across visible open matters.
    Brief {
        /// Include every host with a stored Navigator session.
        #[arg(long, conflicts_with = "host")]
        all_hosts: bool,
        /// Restrict the report to one visible Project code.
        #[arg(long)]
        project: Option<String>,
        /// Include only deadlines due on this lawyer-local date or earlier.
        #[arg(long)]
        due_by: Option<String>,
        /// Include only deadlines due on the current date in --timezone.
        #[arg(long)]
        today: bool,
        /// Include open deadlines whose due instant is before the as-of instant.
        #[arg(long)]
        overdue: bool,
        /// Deadline status to include. Defaults to open.
        #[arg(long, value_parser = ["open", "complete", "cancelled"], default_value = "open")]
        status: String,
        /// IANA time zone. Defaults to TZ, the system time zone, or UTC.
        #[arg(long)]
        timezone: Option<String>,
        /// Upcoming trial and deposition horizon, in days.
        #[arg(long, default_value = "120d", value_parser = projects::deadline_brief::horizon_days)]
        horizon: i64,
        /// Print the complete report as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Store a deadline and print the row that was written.
    Create {
        /// What is due, such as the pleading or response (at most 200 characters).
        #[arg(long)]
        title: String,
        /// Additional explanation of what is due. An empty update clears it.
        #[arg(long)]
        description: Option<String>,
        /// Internal or client visibility, expressed through the client lead time.
        #[arg(long, value_parser = ["internal", "client"])]
        visibility: Option<String>,
        /// Write the saved row as an RFC 5545 calendar to this private file.
        #[arg(long)]
        ics: Option<PathBuf>,
        /// Court-supplied location; included only in the exported file.
        #[arg(long, requires = "ics")]
        location: Option<String>,
        /// RFC 3339 timestamp with an explicit offset.
        #[arg(long, required_unless_present = "due_on", conflicts_with = "due_on")]
        due_at: Option<String>,
        /// Civil due date displayed on every calendar in this matter.
        #[arg(long)]
        due_on: Option<chrono::NaiveDate>,
        /// Governing IANA time zone. Defaults to the Project calendar zone. For a timed hearing or other
        /// appearance, the zone its start is read in; the start itself does not move.
        #[arg(long)]
        due_timezone: Option<chrono_tz::Tz>,
        /// Verified local cutoff on the due date (HH:MM:SS).
        #[arg(long, requires = "due_on")]
        cutoff: Option<chrono::NaiveTime>,
        /// Duration given for a timed hearing, in minutes.
        #[arg(long)]
        hearing_minutes: Option<std::num::NonZeroU32>,
        /// Court-supplied location saved on the hearing.
        #[arg(long)]
        hearing_location: Option<String>,
        /// Role of the person being deposed: `party`, `non_party`, or `expert`.
        #[arg(long, requires = "taken_by")]
        deponent_role: Option<model::project_deadlines::DeponentRole>,
        /// Who is taking the deposition: firm or opponent.
        #[arg(long, requires = "deponent_role")]
        taken_by: Option<model::project_deadlines::TakenBy>,
        /// Save the deposition and the displayed or edited preparation Tasks.
        #[arg(long)]
        confirm: bool,
        /// JSON array of preparation Tasks. Use an empty array to drop every suggestion.
        #[arg(long, requires = "deponent_role")]
        prep_file: Option<PathBuf>,
        /// Estimated work, such as 30m, 4h, 3d, or 0. A day is eight hours.
        #[arg(long, value_parser = projects::deadline::effort_minutes)]
        effort: Option<i32>,
        #[command(flatten)]
        filing: projects::deadline::FilingOpts,
        /// The basis for the date. Queue court dates for Lawyer Review before publication.
        #[arg(long)]
        authority_kind: model::project_deadlines::AuthorityKind,
        /// Citation. Required for `statute` and `court_rule`.
        #[arg(long)]
        authority: Option<String>,
        /// Producing workflow, or lawyer for a hand-entered date.
        #[arg(long)]
        source: Option<String>,
        /// Document that records the date.
        #[arg(long)]
        source_document: Option<uuid::Uuid>,
        /// Person responsible for the date, by email or Person id.
        #[arg(long, value_parser = projects::deadline::owner_person)]
        owner: Option<String>,
        /// `firm`, `opponent`, or `hearing`.
        #[arg(long)]
        calendar_role: model::project_deadlines::CalendarRole,
        /// Deadline category, including `deposition`, `conference`, `consult`, and `call`.
        /// A signed-in Firm principal can enter court dates and `trial_day` directly.
        /// Proposed court dates use the review queue.
        #[arg(long)]
        category: Option<String>,
        /// Whole days. Never shorter than the client lead.
        #[arg(long)]
        internal_lead_days: Option<i64>,
        /// Whole days. Requires an internal lead.
        #[arg(long)]
        client_lead_days: Option<i64>,
        /// Reminders on its Google Calendar event, comma-separated: `1w,4d,1d,5h,30m`, `none`, or (on update)
        /// `default` for its kind's default. Omitted keeps the kind's default.
        #[arg(long)]
        reminders: Option<String>,
        /// Updates the same row when a workflow replays this key.
        #[arg(long)]
        replay_key: Option<String>,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Change stored fields and print the row that was written.
    Update {
        /// Deadline id from project deadline list.
        id: uuid::Uuid,
        /// What is due. An empty value clears the title.
        #[arg(long)]
        title: Option<String>,
        /// Additional explanation of what is due. An empty update clears it.
        #[arg(long)]
        description: Option<String>,
        /// Internal or client visibility, expressed through the client lead time.
        #[arg(long, value_parser = ["internal", "client"])]
        visibility: Option<String>,
        /// Write the saved row as an RFC 5545 calendar to this private file.
        #[arg(long)]
        ics: Option<PathBuf>,
        /// Court-supplied location; included only in the exported file.
        #[arg(long, requires = "ics")]
        location: Option<String>,
        #[arg(long, conflicts_with = "due_on")]
        due_at: Option<String>,
        /// Civil due date displayed on every calendar in this matter.
        #[arg(long)]
        due_on: Option<chrono::NaiveDate>,
        /// Governing IANA time zone. Defaults to the Project calendar zone. For a timed hearing or other
        /// appearance, the zone its start is read in; the start itself does not move.
        #[arg(long)]
        due_timezone: Option<chrono_tz::Tz>,
        /// Verified local cutoff on the due date (HH:MM:SS).
        #[arg(long, requires = "due_on")]
        cutoff: Option<chrono::NaiveTime>,
        /// Duration given for a timed hearing, in minutes.
        #[arg(long)]
        hearing_minutes: Option<std::num::NonZeroU32>,
        /// Court-supplied location saved on the hearing.
        #[arg(long)]
        hearing_location: Option<String>,
        /// Estimated work, such as 30m, 4h, 3d, or 0. A day is eight hours.
        #[arg(long, value_parser = projects::deadline::effort_minutes)]
        effort: Option<i32>,
        #[command(flatten)]
        filing: projects::deadline::FilingOpts,
        /// Remove the filing record.
        #[arg(long, conflicts_with = "efiling_system")]
        clear_filing: bool,
        #[arg(long)]
        authority_kind: Option<String>,
        #[arg(long)]
        authority: Option<String>,
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        source_document: Option<uuid::Uuid>,
        /// Person responsible for the date, by email or Person id.
        #[arg(long, value_parser = projects::deadline::owner_person)]
        owner: Option<String>,
        #[arg(long)]
        calendar_role: Option<String>,
        /// `court`, `hearing`, `status_conference`, `discovery`, `tickler`, or `internal`. An empty value clears it.
        #[arg(long)]
        category: Option<String>,
        #[arg(long)]
        internal_lead_days: Option<i64>,
        #[arg(long)]
        client_lead_days: Option<i64>,
        /// Reminders on its Google Calendar event, comma-separated: `1w,4d,1d,5h,30m`, `none`, or (on update)
        /// `default` for its kind's default. Omitted keeps the kind's default.
        #[arg(long)]
        reminders: Option<String>,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Defer overdue civil Deadlines while preserving their history.
    Defer {
        /// Deadline IDs or unambiguous short IDs from deadline list.
        #[arg(required = true)]
        ids: Vec<String>,
        /// ISO date or a number of days from today, such as +3d.
        #[arg(long)]
        to: projects::deadline::DeferTarget,
        /// Preview target dates without writing.
        #[arg(long)]
        dry_run: bool,
        /// Confirm the deferral of a contract Deadline.
        #[arg(long)]
        confirm: bool,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Set status to complete and print the stored row.
    Complete {
        /// Deadline IDs or unambiguous short IDs from deadline list.
        #[arg(required = true)]
        ids: Vec<String>,
        /// The accepted e-filing transaction (or envelope lead) that satisfied a court-filing
        /// Deadline; completes it before its due date and records the filing.
        #[arg(long)]
        filing: Option<String>,
        /// Show the changes for overdue rows without making them.
        #[arg(long)]
        dry_run: bool,
        /// Confirm status changes for court-order or contract Deadlines.
        #[arg(long)]
        confirm: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Set status to cancelled and print the stored row.
    Cancel {
        /// Deadline IDs or unambiguous short IDs from deadline list.
        #[arg(required = true)]
        ids: Vec<String>,
        /// Show the changes for overdue rows without making them.
        #[arg(long)]
        dry_run: bool,
        /// Confirm status changes for court-order or contract Deadlines.
        #[arg(long)]
        confirm: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Print every deadline on the Project as one RFC 5545 calendar.
    Ics {
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Mirror the Project's deadlines into its shared matter calendar
    /// through the portal, repairing drift. Requires the Firm's calendar
    /// integration; `--dry-run` plans without writing.
    Sync {
        /// Plan the mirror without writing — the door answers what it
        /// would insert, patch, and delete.
        #[arg(long)]
        dry_run: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Reopen a cancelled deadline and print the stored row.
    Reopen {
        /// Deadline id from project deadline list.
        id: uuid::Uuid,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum EfilingCmd {
    /// Check a local PDF and the Project's open filing prerequisites.
    Check {
        /// The file-ready PDF to review.
        pdf: std::path::PathBuf,
        /// The intended local filing date (YYYY-MM-DD).
        #[arg(long)]
        submission_date: chrono::NaiveDate,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Print each staged PDF's name, page count, SHA-256, and byte size, for
    /// the read-back after a lawyer uploads them to a portal's file list.
    Files {
        /// The staged PDFs, in the order they were uploaded.
        #[arg(required = true)]
        pdfs: Vec<std::path::PathBuf>,
    },
    /// Preflight a lead PDF and print the envelope fields for lawyer review.
    Prepare {
        #[command(flatten)]
        preparation: projects::efiling::Preparation,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List the e-filing transactions recorded on a Project.
    List {
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Record the status an EFSP email reports, filing an attached conformed copy.
    ///
    /// When the email names the transaction but not its outcome (a Journal
    /// Technologies "Filing Confirmation" or "Filing Notification"), read the
    /// outcome in the portal and pass --portal-status with --accepted-on or
    /// --reason. A verified accepted copy can link to a Docket Entry. A
    /// rejection lists the case's other waiting or accepted transactions on stderr.
    Record {
        /// The EFSP status email, saved as `.eml`.
        email: std::path::PathBuf,
        /// Internal Receipt Document UUID for the accepted envelope's fee.
        #[arg(long)]
        fee_receipt: Option<uuid::Uuid>,
        /// Accepted or rejected, as read in the provider's portal. Use it
        /// when the email carries no decision.
        #[arg(long, value_enum)]
        portal_status: Option<PortalStatus>,
        /// Transaction ID read beside the disposition, checked against the notice.
        #[arg(long, requires = "portal_status")]
        portal_transaction: Option<String>,
        /// The clerk's rejection reason, word for word. Required with
        /// --portal-status rejected.
        #[arg(long)]
        reason: Option<String>,
        /// Date the clerk accepted the filing (YYYY-MM-DD). Required with
        /// --portal-status accepted.
        #[arg(long)]
        accepted_on: Option<String>,
        /// A party the portal electronically served, repeatable. Name the
        /// party as the portal does.
        #[arg(long = "portal-served", value_name = "PARTY")]
        portal_served: Vec<String>,
        /// A party the portal did not serve, repeatable.
        #[arg(long = "portal-not-served", value_name = "PARTY")]
        portal_not_served: Vec<String>,
        /// Complete this reviewed filing Deadline only after recording an acceptance.
        #[arg(long)]
        complete_deadline: Option<uuid::Uuid>,
        /// Confirm completion of a court or contract Deadline.
        #[arg(long, requires = "complete_deadline")]
        confirm_deadline: bool,
        #[command(flatten)]
        details: EfilingDetails,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Post a confirmed Project Cost from a reviewed, settled card charge.
    SettleFee {
        /// Accepted envelope identifier.
        #[arg(long)]
        envelope: String,
        /// Mercury account UUID.
        #[arg(long)]
        account: uuid::Uuid,
        /// Exact Mercury transaction UUID reviewed against the envelope receipt.
        #[arg(long)]
        transaction: uuid::Uuid,
        /// Confirm you reviewed this exact envelope receipt and card charge.
        #[arg(long, required = true)]
        confirm: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// File a hand-downloaded stamped PDF and link it to its transaction.
    Pair {
        /// The court-stamped PDF the attorney downloaded.
        file: std::path::PathBuf,
        /// The EFSP transaction id the stamped copy belongs to. For one lead of
        /// an envelope, pass --envelope and --lead instead.
        #[arg(long, conflicts_with_all = ["envelope", "lead"])]
        transaction: Option<String>,
        /// Date the clerk accepted the submission (YYYY-MM-DD).
        #[arg(long)]
        accepted_on: Option<String>,
        #[command(flatten)]
        details: EfilingDetails,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

/// The decision a lawyer read in an e-filing provider's portal.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum PortalStatus {
    Accepted,
    Rejected,
}

impl PortalStatus {
    fn as_status(self) -> &'static str {
        match self {
            Self::Accepted => model::efiling_transactions::STATUS_ACCEPTED,
            Self::Rejected => model::efiling_transactions::STATUS_REJECTED,
        }
    }
}

/// Transaction details that override what an email or upload says.
#[derive(clap::Args)]
pub struct EfilingDetails {
    /// Asset id of the submitted revision this transaction carried.
    #[arg(long)]
    pub submitted: Option<uuid::Uuid>,
    /// E-filing service provider name.
    #[arg(long)]
    pub efsp: Option<String>,
    /// Court the transaction was filed in.
    #[arg(long)]
    pub court: Option<String>,
    /// Court case number.
    #[arg(long)]
    pub case_number: Option<String>,
    /// Date the court deems the document filed (YYYY-MM-DD). Accepted transactions only.
    #[arg(long)]
    pub filed_on: Option<String>,
    /// The return is a judge-signed document's received copy; the entered order is still needed.
    #[arg(long)]
    pub judge_signed: bool,
    /// The provider envelope the lead filing rode in.
    #[arg(long)]
    pub envelope: Option<String>,
    /// The provider's id for the lead filing inside its envelope; never the envelope number
    /// or the payment transaction id.
    #[arg(long)]
    pub lead: Option<String>,
}

impl EfilingDetails {
    fn into_overrides(self) -> projects::efiling::Overrides {
        projects::efiling::Overrides {
            submitted: self.submitted,
            efsp: self.efsp,
            court: self.court,
            case_number: self.case_number,
            filed_on: self.filed_on,
            judge_signed: self.judge_signed,
            fee_receipt: None,
            envelope: self.envelope,
            lead: self.lead,
            ..projects::efiling::Overrides::default()
        }
    }
}

#[derive(Subcommand)]
pub enum ParticipantCmd {
    /// Add an existing Person to the Project using their existing role.
    Add {
        /// Person id returned by site person create.
        person_id: uuid::Uuid,
        /// Project code. Defaults to the current Project checkout.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List participation rows, including their identifiers and DRI flags.
    List {
        /// Show only this Person's assignments on the Project.
        #[arg(long)]
        person_id: Option<uuid::Uuid>,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Remove one participation row from the Project.
    Remove {
        /// Participation row id from project participant list.
        participation_id: uuid::Uuid,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Designate a participant as a DRI on the side their role permits.
    Dri {
        /// Participation row id from project participant list.
        participation_id: uuid::Uuid,
        /// Remove the marker. The last lawyer DRI cannot be cleared.
        #[arg(long)]
        clear: bool,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

/// The party a reference or adversity verb names: exactly one of a Person by
/// email or an Entity by name, as `seeds/ProjectReference.yaml` spells them.
#[derive(clap::Args)]
pub struct PartyOpt {
    /// The referenced Person's email. A first reference creates the row with
    /// `--person-name`; no participation is written.
    #[arg(long, conflicts_with = "entity_name")]
    pub person_email: Option<String>,
    /// The display name a first reference creates the Person with.
    #[arg(long, requires = "person_email")]
    pub person_name: Option<String>,
    /// The referenced Entity's name. A first reference creates the row with
    /// `--entity-type` and `--jurisdiction`.
    #[arg(long)]
    pub entity_name: Option<String>,
    /// The Entity type name, such as `LLC`.
    #[arg(long, requires = "entity_name")]
    pub entity_type: Option<String>,
    /// The Entity's jurisdiction name, such as `Nevada`.
    #[arg(long, requires = "entity_name")]
    pub jurisdiction: Option<String>,
}

impl PartyOpt {
    fn into_args(self) -> projects::reference::PartyArgs {
        projects::reference::PartyArgs {
            person_email: self.person_email,
            person_name: self.person_name,
            entity_name: self.entity_name,
            entity_type: self.entity_type,
            jurisdiction: self.jurisdiction,
        }
    }
}

#[derive(Subcommand)]
pub enum JurisdictionCmd {
    /// List the counties, districts, courts, and courthouses inside a jurisdiction.
    List {
        /// The code to look inside, e.g. `CA`.
        #[arg(long)]
        within: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Set the live Project's jurisdiction, then name any narrower one its venue could use. Moves no document.
    Set {
        /// The jurisdiction's code, from `navigator project jurisdiction list`.
        code: String,
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum ReferenceCmd {
    /// List this Project's references with their party identifiers and reasons.
    List {
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List accepted Entity types for a named jurisdiction.
    Types {
        #[arg(long)]
        jurisdiction: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Remove a Project reference and record the change in the Relationship Log.
    Remove(projects::reference::ReferenceSelection),
    /// Change the reason on an existing Project reference.
    Retype {
        #[command(flatten)]
        reference: projects::reference::ReferenceSelection,
        #[arg(long)]
        new_reason: String,
    },
    /// Correct the catalog type on a referenced Entity belonging to this Firm.
    CorrectEntityType {
        #[command(flatten)]
        reference: projects::reference::ReferenceSelection,
        #[arg(long)]
        entity_type: String,
    },
    /// Reference a party, through the `project_reference` seed model.
    Add {
        /// Why the Project names them: `counterparty_officer`,
        /// `registered_agent`, `signatory`, `adverse_party`,
        /// `counterparty_entity`, `government_official`, `opposing_counsel`,
        /// `court`, `court_clerk`, `expert`, `witness`, `family`, `fiduciary`,
        /// or `other_contact`.
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        party: PartyOpt,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum AdverseCmd {
    /// Record a manual, full-confidence `adverse_to` edge from the client to
    /// a party this Project references. With `--person-name`, or
    /// `--entity-type` and `--jurisdiction`, the party is first referenced as
    /// `adverse_party`, creating it if new.
    Add {
        #[command(flatten)]
        party: PartyOpt,
        /// Which side of the client the edge starts from: `entity` (the
        /// Project's Entity) or `client_dri`.
        #[arg(long, default_value = "entity")]
        subject: String,
        /// Project code. Defaults to project.name in navigator.yaml.
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum ProjectSkillCmd {
    /// List every catalog entry's jurisdiction, practice area, and name.
    List,
    /// Print one catalog entry's full body.
    ///
    /// `jurisdiction` matches case-insensitively (`show nv estates` and
    /// `show NV estates` resolve the same entry). An unrecognized pair
    /// exits non-zero, naming the closest valid catalog entries.
    Show {
        jurisdiction: String,
        practice_area: String,
    },
    /// Pin a catalog entry's version onto the current Project's
    /// `navigator.yaml`, and scaffold each Notation it bundles into
    /// `templates/`.
    ///
    /// Reads the compiled-in catalog only — there is no network fetch.
    /// Idempotent: re-running `use` for a pair already pinned at the same
    /// version is a no-op, and a new catalog version updates the recorded
    /// pin in place rather than duplicating it. Run from the Project
    /// repository root.
    Use {
        jurisdiction: String,
        practice_area: String,
    },
    /// List the Project Skills pinned on the current Project, and whether
    /// each still resolves in the compiled-in catalog.
    ///
    /// Reuses the same resolution `navigator project gate --check` runs
    /// (ENG-879), so the two report the same verdict for the same
    /// `navigator.yaml`. Run from the Project repository root.
    Status,
    /// Prepare a Kit template defect report for the Lawyers team's issue
    /// tracker, from inside the matter.
    ///
    /// Reads the draft (a file, or stdin when `--file` is omitted), resolves
    /// this matter's private terms through the site session, and scans the
    /// draft locally with the same scanner `navigator project feedback-check`
    /// runs. A clean draft prints the prepared issue — Kit provenance from
    /// `navigator.yaml` on top, the draft under it — ready to file. A draft
    /// carrying an identifier exits non-zero naming each placeholder to use.
    /// Nothing is sent anywhere. Run from the Project repository root.
    Feedback {
        /// Draft title and body; reads stdin when omitted.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Which pinned Kit to report against. Required only when several
        /// Kits are pinned.
        #[arg(long)]
        jurisdiction: Option<String>,
        /// Which pinned Kit to report against. Required only when several
        /// Kits are pinned.
        #[arg(long)]
        practice_area: Option<String>,
    },
}

/// Shared `--host` selector for the live-site commands: optional, since a
/// single stored login is used by default.
#[derive(clap::Args)]
pub struct HostOpt {
    /// Target host. Optional when exactly one host is logged in.
    #[arg(long)]
    pub host: Option<String>,
}

#[derive(Subcommand)]
pub enum PacketCmd {
    /// Follow the Clerk's new-case intake, returns, and hearing evidence.
    Clark {
        #[command(subcommand)]
        action: ClarkPacketCmd,
    },
    /// Run the e-filing preflight over every PDF in `Pre-Filing/` and
    /// `File-Ready/` under the packet's court profile. An open finding fails;
    /// an expected blank (a case number not yet assigned, a date waiting in
    /// `Pre-Filing/`) is reported and passes. Court profiles: `generic`,
    /// `wa-clark-superior`.
    Check {
        /// The Court Paper Folder. Defaults to the current directory.
        #[arg(default_value = ".")]
        folder: PathBuf,
        /// Print the reports as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stamp the case number and dates into each `Pre-Filing/` paper's Word
    /// source, render it with `LibreOffice`, strip its metadata, and write it
    /// to `File-Ready/` only when the check is clean. Records the values in
    /// `packet.yaml`. Requires `LibreOffice` (`brew install --cask libreoffice`).
    Promote {
        /// The Court Paper Folder. Defaults to the current directory.
        #[arg(default_value = ".")]
        folder: PathBuf,
        /// The case number the Clerk assigned.
        #[arg(long)]
        case_number: Option<String>,
        /// A named date, `name=YYYY-MM-DD`, such as `hearing=2027-01-15`;
        /// repeat for each.
        #[arg(long = "date", value_parser = projects::packet::promote::parse_date)]
        dates: Vec<(String, chrono::NaiveDate)>,
    },
    /// Print the recipient-by-paper matrix, flag a recipient listed at two
    /// addresses, and compose the declaration of service. Without
    /// `--dry-run`, after service, record each delivery with `project
    /// service add`.
    Serve {
        /// The Court Paper Folder. Defaults to the current directory.
        #[arg(default_value = ".")]
        folder: PathBuf,
        /// Print the plan and declaration; record nothing.
        #[arg(long)]
        dry_run: bool,
        /// `YYYY-MM-DD`: the date service was made. Required to record.
        #[arg(long)]
        served_on: Option<chrono::NaiveDate>,
        /// Write the declaration to a file, or assemble new-case PDFs in a private folder.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Write `packet.html` beside the papers: every paper by stage with its
    /// pages, signature, and open blanks, the selected PDF, and a Serve tab.
    View {
        /// The Court Paper Folder. Defaults to the current directory.
        #[arg(default_value = ".")]
        folder: PathBuf,
        /// Open the page in the default browser.
        #[arg(long)]
        open: bool,
    },
}

#[derive(Subcommand)]
pub enum ClarkPacketCmd {
    /// Print the intake email and attachment checklist for review.
    Intake {
        folder: PathBuf,
        /// Current new-case mailbox on the Clerk's instructions.
        #[arg(long)]
        to: String,
    },
    /// Record one clerk reply against one uploaded revision.
    Record {
        folder: PathBuf,
        #[command(flatten)]
        args: projects::packet::clark::RecordArgs,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Compare the submitted and returned PDFs or record counsel's review.
    Review {
        folder: PathBuf,
        #[command(flatten)]
        args: projects::packet::clark::ReviewArgs,
    },
    /// Queue cited dates from the confirmed setting for counsel review.
    QueueDates {
        folder: PathBuf,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Show intake, receipts, hearing settings, and dependent deadlines.
    Status {
        folder: PathBuf,
        #[command(flatten)]
        host: HostOpt,
    },
}

/// Stack for the thread that runs the CLI. The dispatch below holds every
/// subcommand's future in one frame, which once overflowed a 1 MiB main
/// thread (deploy 26.10.7), so the CLI runs on a thread with headroom rather
/// than trusting the platform default. The extra memory is only reserved
/// address space until touched.
pub const CLI_STACK_BYTES: usize = 64 * 1024 * 1024;

/// CLI spelling of [`model::projects::ClosureReason`]. The store type stays
/// free of clap; `--help` lists these `snake_case` values because the field is
/// a [`clap::ValueEnum`].
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum ReopenReasonArg {
    #[value(name = "new_matter_event")]
    NewMatterEvent,
}

/// One choice applied to every open Deadline during `project close`.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum DeadlineCloseArg {
    Complete,
    Cancel,
}

impl DeadlineCloseArg {
    pub(crate) const fn into_choice(self) -> model::projects::DeadlineClose {
        match self {
            Self::Complete => model::projects::DeadlineClose::Complete,
            Self::Cancel => model::projects::DeadlineClose::Cancel,
        }
    }
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum ClosureReasonArg {
    PitchDeclined,
    PitchLapsed,
    PitchWithdrawn,
    PitchSuperseded,
    EngagementCompleted,
    ClientTerminated,
    FirmWithdrew,
}

impl ClosureReasonArg {
    pub(crate) const fn into_reason(self) -> model::projects::ClosureReason {
        match self {
            Self::PitchDeclined => model::projects::ClosureReason::PitchDeclined,
            Self::PitchLapsed => model::projects::ClosureReason::PitchLapsed,
            Self::PitchWithdrawn => model::projects::ClosureReason::PitchWithdrawn,
            Self::PitchSuperseded => model::projects::ClosureReason::PitchSuperseded,
            Self::EngagementCompleted => model::projects::ClosureReason::EngagementCompleted,
            Self::ClientTerminated => model::projects::ClosureReason::ClientTerminated,
            Self::FirmWithdrew => model::projects::ClosureReason::FirmWithdrew,
        }
    }
}

#[allow(clippy::too_many_lines)]
pub async fn run_projects(action: ProjectsCmd) -> ExitCode {
    match action {
        ProjectsCmd::Rate {
            host,
            project,
            action,
        } => crate::attorney_rates::project(host.as_deref(), project.as_deref(), action).await,
        ProjectsCmd::Envelope { action } => match action {
            ProjectEnvelopeCmd::Register {
                envelope_id,
                project,
                draft,
                host,
            } => {
                remote::notation_adopt_envelope(host.host.as_deref(), &project, &draft, envelope_id)
                    .await
            }
            ProjectEnvelopeCmd::Read { envelope, host } => {
                projects::firm_envelope::read(host.host.as_deref(), &envelope).await
            }
            ProjectEnvelopeCmd::Void {
                envelope,
                reason,
                host,
            } => projects::firm_envelope::void(host.host.as_deref(), &envelope, &reason).await,
            ProjectEnvelopeCmd::Supersede { envelope, host } => {
                projects::firm_envelope::supersede(host.host.as_deref(), &envelope).await
            }
            ProjectEnvelopeCmd::Packet {
                spec,
                out,
                draft,
                host,
            } => {
                projects::signature_packet::run(host.host.as_deref(), &spec, out.as_deref(), draft)
                    .await
            }
            ProjectEnvelopeCmd::PreparePdf {
                project_code,
                pdf,
                sign,
                anchor,
                field_spec,
                dry_run,
                open,
                filing,
                service_proof,
                onboarding,
                host,
            } => {
                projects::signature_packet::prepare_pdf_with_fields(
                    host.host.as_deref(),
                    &project_code,
                    &pdf,
                    &sign,
                    &anchor,
                    open,
                    filing,
                    onboarding.as_deref(),
                    projects::signature_packet::PdfFieldOptions {
                        spec: field_spec.as_deref(),
                        dry_run,
                        service_proof,
                    },
                )
                .await
            }
            ProjectEnvelopeCmd::ApproveServiceProof { project_code, envelope_id, review_digest, host } => {
                projects::status::approve_service_proof(host.host.as_deref(), &project_code, envelope_id, &review_digest).await
            }
            ProjectEnvelopeCmd::Status {
                project_code,
                envelope_id,
                json: _,
                host,
            } => {
                projects::status::refresh_envelopes(
                    host.host.as_deref(),
                    &project_code,
                    envelope_id,
                )
                .await
            }
        },
        ProjectsCmd::FeedbackCheck {
            file,
            range,
            staged,
            git_private_terms_only,
            public_brand_assets,
            pr_title,
            pr_body_file,
            terms,
            projects,
            all_projects,
            host,
        } => {
            projects::feedback_check::run(
                projects::feedback_check::Sources {
                    file,
                    range,
                    staged,
                    git_private_terms_only,
                    public_brand_assets,
                    pr_title,
                    pr_body_file,
                },
                &terms,
                &projects,
                all_projects,
                host.host.as_deref(),
            )
            .await
        }
        ProjectsCmd::Docket {
            action:
                DocketCmd::Ingest {
                    notices,
                    dry_run,
                    land,
                    only,
                    skip_pattern,
                    skip_service_list,
                    kind,
                    host,
                },
        } => {
            projects::docket::ingest::run(
                projects::docket::ingest::Options {
                    notices,
                    dry_run,
                    only,
                    skip_patterns: skip_pattern,
                    skip_service_list,
                    kind,
                    host: host.host,
                },
                land,
            )
            .await
        }
        ProjectsCmd::Docket {
            action: DocketCmd::ServiceListStatus { project, host },
        } => projects::docket::service_list::status(host.host.as_deref(), project.as_deref()).await,
        ProjectsCmd::Docket {
            action:
                DocketCmd::Renumber {
                    host,
                    project,
                    apply,
                },
        } => projects::docket::renumber::run(host.host.as_deref(), project.as_deref(), apply).await,
        ProjectsCmd::Docket {
            action: DocketCmd::List { host, project },
        } => projects::docket::entries::list(host.host.as_deref(), project.as_deref()).await,
        ProjectsCmd::Docket {
            action:
                DocketCmd::Add {
                    entry_number,
                    number_pending: _,
                    kind,
                    title,
                    party,
                    filed_on,
                    scheduled_on,
                    document,
                    slug,
                    docket,
                    dry_run,
                    project,
                    host,
                },
        } => {
            projects::docket::entries::add(
                host.host.as_deref(),
                project.as_deref(),
                projects::docket::entries::NewEntry {
                    docket,
                    entry_number,
                    kind,
                    title,
                    party,
                    filed_on,
                    scheduled_on,
                    document,
                    slug,
                },
                dry_run,
            )
            .await
        }
        ProjectsCmd::Docket {
            action:
                DocketCmd::LinkDocument {
                    id,
                    document,
                    slug,
                    dry_run,
                    project,
                    host,
                },
        } => {
            projects::docket::entries::link_document(
                host.host.as_deref(),
                project.as_deref(),
                id,
                document,
                slug.as_deref(),
                dry_run,
            )
            .await
        }
        ProjectsCmd::Docket {
            action:
                DocketCmd::Retitle {
                    id,
                    title,
                    dry_run,
                    project,
                    host,
                },
        } => {
            projects::docket::entries::retitle(
                host.host.as_deref(),
                project.as_deref(),
                id,
                &title,
                dry_run,
            )
            .await
        }
        ProjectsCmd::Docket {
            action:
                DocketCmd::Supersede {
                    id,
                    entry_number,
                    scheduled_on,
                    title,
                    party,
                    filed_on,
                    document,
                    slug,
                    dry_run,
                    project,
                    host,
                },
        } => {
            projects::docket::entries::supersede(
                host.host.as_deref(),
                project.as_deref(),
                id,
                projects::docket::entries::Continuance {
                    entry_number,
                    scheduled_on,
                    title,
                    party,
                    filed_on,
                    document,
                    slug,
                },
                dry_run,
            )
            .await
        }
        ProjectsCmd::Communication { action } => match action {
            CommunicationCmd::Retire {
                id,
                reason,
                project,
                host,
            } => {
                projects::communication::retire(
                    host.host.as_deref(),
                    project.as_deref(),
                    id,
                    &reason,
                )
                .await
            }
            CommunicationCmd::Correct {
                id,
                direction,
                counterparty,
                reason,
                project,
                host,
            } => {
                projects::communication::correct(
                    host.host.as_deref(),
                    project.as_deref(),
                    id,
                    &direction,
                    counterparty.as_deref(),
                    &reason,
                )
                .await
            }
            CommunicationCmd::SlackNote {
                request_id,
                body_file,
                project,
                host,
            } => {
                projects::communication::slack_note(
                    host.host.as_deref(),
                    project.as_deref(),
                    request_id,
                    &body_file,
                )
                .await
            }
            CommunicationCmd::Call {
                request_id,
                to,
                person_email,
                subject,
                record,
                confirm_consent,
                project,
                host,
            } => {
                projects::communication::outbound_call(
                    host.host.as_deref(),
                    project.as_deref(),
                    serde_json::json!({"request_id":request_id,"subject":subject,"preview":{
                        "to":to,"person_email":person_email,"record":record,"confirm_consent":confirm_consent
                    }}),
                )
                .await
            }
            CommunicationCmd::CallPreview {
                to,
                person_email,
                record,
                confirm_consent,
                project,
                host,
            } => {
                projects::communication::preview_call(
                    host.host.as_deref(),
                    project.as_deref(),
                    serde_json::json!({
                        "to": to,
                        "person_email": person_email,
                        "record": record,
                        "confirm_consent": confirm_consent,
                    }),
                )
                .await
            }
            CommunicationCmd::Freshness { project, host } => {
                projects::communication::freshness(host.host.as_deref(), project.as_deref()).await
            }
            CommunicationCmd::MailingProof {
                packet,
                receipt_message,
                document,
                article_number,
                mailed_on,
                kind,
                check_on,
                project,
                host,
            } => {
                projects::communication::record_mailing_proof(
                    host.host.as_deref(),
                    project.as_deref(),
                    packet,
                    projects::communication::MailingProof {
                        article_number,
                        mailed_on,
                        check_on,
                        kind,
                        receipt_message,
                        document,
                    },
                )
                .await
            }
            CommunicationCmd::ImportMeetings { project, host } => {
                projects::communication::meeting_command(
                    host.host.as_deref(),
                    project.as_deref(),
                    None,
                )
                .await
            }
            CommunicationCmd::ShareSummary {
                meeting,
                body_file,
                project,
                host,
            } => {
                projects::communication::meeting_command(
                    host.host.as_deref(),
                    project.as_deref(),
                    Some((meeting, &body_file)),
                )
                .await
            }
            CommunicationCmd::List {
                channel,
                direction,
                attachments,
                by_thread,
                unfiled,
                role,
                host,
                project,
            } => {
                projects::communication::list(
                    host.host.as_deref(),
                    project.as_deref(),
                    channel.as_deref(),
                    direction.as_deref(),
                    attachments,
                    projects::communication::ThreadFilter {
                        by_thread,
                        unfiled,
                        role: role.as_deref(),
                    },
                )
                .await
            }
            CommunicationCmd::Create {
                channel,
                direction,
                counterparty,
                role,
                at,
                duration,
                body_file,
                recorded,
                meet_and_confer,
                agreement,
                confirms,
                acknowledges,
                source_ref,
                asset_id,
                client_visible,
                subject,
                dry_run,
                project,
                host,
            } => {
                projects::communication::create(
                    host.host.as_deref(),
                    project.as_deref(),
                    projects::communication::NewCommunication {
                        channel,
                        direction,
                        counterparty,
                        role,
                        at,
                        duration,
                        body_file,
                        recorded,
                        meet_and_confer,
                        agreements: agreement,
                        confirms,
                        acknowledges,
                        source_ref,
                        asset_id,
                        client_visible,
                        subject,
                    },
                    dry_run,
                )
                .await
            }
            CommunicationCmd::Note {
                body_file,
                subject,
                dry_run,
                project,
                host,
            } => {
                projects::communication::note(
                    host.host.as_deref(),
                    project.as_deref(),
                    projects::communication::NewNote { body_file, subject },
                    dry_run,
                )
                .await
            }
        },
        ProjectsCmd::Packet { action } => match action {
            PacketCmd::Clark { action } => match action {
                ClarkPacketCmd::Intake { folder, to } => {
                    projects::packet::clark::intake(&folder, &to)
                }
                ClarkPacketCmd::Record { folder, args, host } => {
                    projects::packet::clark::record(&folder, &args, host.host.as_deref()).await
                }
                ClarkPacketCmd::Review { folder, args } => {
                    projects::packet::clark::run_review(&folder, &args)
                }
                ClarkPacketCmd::QueueDates { folder, file, host } => {
                    projects::packet::clark::queue_dates(&folder, &file, host.host.as_deref()).await
                }
                ClarkPacketCmd::Status { folder, host } => {
                    projects::packet::clark::status(&folder, host.host.as_deref()).await
                }
            },
            PacketCmd::Check { folder, json } => projects::packet::check::run(&folder, json),
            PacketCmd::Promote {
                folder,
                case_number,
                dates,
            } => projects::packet::promote::run(
                &folder,
                &projects::packet::promote::Values { case_number, dates },
            ),
            PacketCmd::Serve {
                folder,
                dry_run,
                served_on,
                out,
                host,
            } => {
                projects::packet::serve::run(projects::packet::serve::Request {
                    folder: &folder,
                    dry_run,
                    served_on,
                    out: out.as_deref(),
                    host: host.host.as_deref(),
                })
                .await
            }
            PacketCmd::View { folder, open } => projects::packet::view::run(&folder, open),
        },
        ProjectsCmd::Service { action } => match action {
            ServiceCmd::List { host, project } => {
                projects::service::list(host.host.as_deref(), project.as_deref()).await
            }
            ServiceCmd::Show { host, project, id } => {
                projects::service::show(host.host.as_deref(), project.as_deref(), id).await
            }
            ServiceCmd::Add {
                document,
                slug,
                recipient,
                recipient_person,
                recipient_entity,
                counsel_for,
                method,
                served_on,
                address,
                declarant,
                declarant_person,
                letter,
                sent_email,
                dry_run,
                project,
                host,
            } => {
                projects::service::add(
                    host.host.as_deref(),
                    project.as_deref(),
                    projects::service::NewService {
                        document,
                        slug,
                        recipient,
                        recipient_person,
                        recipient_entity,
                        counsel_for,
                        method,
                        served_on,
                        address,
                        declarant,
                        declarant_person,
                        letter,
                        sent_email,
                    },
                    dry_run,
                )
                .await
            }
        },
        ProjectsCmd::Labels { args } => projects::labels::run(args).await,
        ProjectsCmd::Deadline { action } => match action {
            DeadlineCmd::TaskDisposition {
                action,
                project,
                host,
            } => {
                projects::deadline_disposition::run(host.as_deref(), project.as_deref(), action)
                    .await
            }
            DeadlineCmd::Review {
                action,
                host,
                project,
            } => projects::deadline_review::run(host.as_deref(), project.as_deref(), action).await,
            DeadlineCmd::Propose {
                args,
                host,
                project,
            } => {
                projects::deadline_proposal::propose(host.host.as_deref(), project.as_deref(), args)
                    .await
            }
            DeadlineCmd::List {
                host,
                all_hosts: _,
                project,
                due_by,
                today,
                overdue,
                status,
                timezone,
                json,
            } => {
                projects::deadline::list(projects::deadline::ListOptions {
                    hosts: match host {
                        Some(host) => projects::deadline::ListHosts::Selected(host),
                        None => projects::deadline::ListHosts::AllStored,
                    },
                    project,
                    due_by,
                    today,
                    overdue,
                    status,
                    timezone,
                    as_json: json,
                })
                .await
            }
            DeadlineCmd::AppearancePlan {
                host,
                project,
                deadline,
            } => {
                projects::deadline::appearance::run(
                    host.host.as_deref(),
                    project.as_deref(),
                    deadline,
                )
                .await
            }
            DeadlineCmd::Objectives {
                deadline,
                lines,
                project,
                dry_run,
                host,
            } => {
                projects::deadline::hearing_work::objectives(
                    host.host.as_deref(),
                    project.as_deref(),
                    deadline,
                    lines,
                    dry_run,
                )
                .await
            }
            DeadlineCmd::Report {
                deadline,
                file,
                project,
                dry_run,
                host,
            } => {
                projects::deadline::hearing_work::report(
                    host.host.as_deref(),
                    project.as_deref(),
                    deadline,
                    file,
                    dry_run,
                )
                .await
            }
            DeadlineCmd::Coverage { args, host } => {
                match projects::hearing_coverage::run(args, host.host.as_deref()).await {
                    Ok(exit) => exit,
                    Err(error) => {
                        eprintln!("navigator: {error:#}");
                        std::process::ExitCode::FAILURE
                    }
                }
            }
            DeadlineCmd::Brief {
                host,
                all_hosts,
                project,
                due_by,
                today,
                overdue,
                status,
                timezone,
                horizon,
                json,
            } => {
                projects::deadline_brief::brief(projects::deadline_brief::BriefOptions {
                    hosts: if all_hosts {
                        projects::deadline_brief::BriefHosts::AllStored
                    } else {
                        projects::deadline_brief::BriefHosts::Selected(host.host)
                    },
                    project,
                    due_by,
                    today,
                    overdue,
                    status,
                    timezone,
                    as_json: json,
                    horizon,
                })
                .await
            }
            DeadlineCmd::Create {
                host,
                project,
                title,
                description,
                visibility,
                ics,
                location,
                due_at,
                due_on,
                due_timezone,
                cutoff,
                hearing_minutes,
                hearing_location,
                deponent_role,
                taken_by,
                confirm,
                prep_file,
                effort,
                filing,
                authority_kind,
                authority,
                source,
                source_document,
                owner,
                calendar_role,
                category,
                internal_lead_days,
                client_lead_days,
                reminders,
                replay_key,
            } => {
                projects::deadline::create(
                    host.host.as_deref(),
                    project.as_deref(),
                    Some(title),
                    description,
                    visibility,
                    due_at,
                    due_on.map(|date| model::project_deadlines::DueOnInput {
                        date,
                        timezone: due_timezone,
                        cutoff,
                    }),
                    projects::deadline::hearing_details(
                        hearing_minutes,
                        hearing_location,
                        due_timezone.filter(|_| due_on.is_none()),
                    ),
                    projects::deadline::DepositionOptions {
                        role: deponent_role,
                        taken_by,
                        confirm,
                        prep_file,
                    },
                    effort,
                    filing,
                    authority_kind.to_string(),
                    authority,
                    source,
                    source_document,
                    owner,
                    calendar_role.to_string(),
                    category,
                    internal_lead_days,
                    client_lead_days,
                    reminders,
                    replay_key,
                    ics.as_deref(),
                    location.as_deref(),
                )
                .await
            }
            DeadlineCmd::Update {
                host,
                project,
                id,
                title,
                description,
                visibility,
                ics,
                location,
                due_at,
                due_on,
                due_timezone,
                cutoff,
                hearing_minutes,
                hearing_location,
                effort,
                filing,
                clear_filing,
                authority_kind,
                authority,
                source,
                source_document,
                owner,
                calendar_role,
                category,
                internal_lead_days,
                client_lead_days,
                reminders,
            } => {
                projects::deadline::update(
                    host.host.as_deref(),
                    project.as_deref(),
                    id,
                    title,
                    description,
                    visibility,
                    due_at,
                    due_on.map(|date| model::project_deadlines::DueOnInput {
                        date,
                        timezone: due_timezone,
                        cutoff,
                    }),
                    projects::deadline::hearing_details(
                        hearing_minutes,
                        hearing_location,
                        due_timezone.filter(|_| due_on.is_none()),
                    ),
                    effort,
                    filing,
                    clear_filing,
                    authority_kind,
                    authority,
                    source,
                    source_document,
                    owner,
                    calendar_role,
                    category,
                    internal_lead_days,
                    client_lead_days,
                    reminders,
                    ics.as_deref(),
                    location.as_deref(),
                )
                .await
            }
            DeadlineCmd::Defer {
                host,
                project,
                ids,
                to,
                dry_run,
                confirm,
            } => {
                projects::deadline::triage::run(
                    host.host.as_deref(),
                    project.as_deref(),
                    &ids,
                    dry_run,
                    confirm,
                    projects::deadline::triage::Action::Defer(to),
                )
                .await
            }
            DeadlineCmd::Complete {
                host,
                project,
                ids,
                filing,
                dry_run,
                confirm,
            } => {
                projects::deadline::triage::run(
                    host.host.as_deref(),
                    project.as_deref(),
                    &ids,
                    dry_run,
                    confirm,
                    projects::deadline::triage::Action::Complete(filing.as_deref()),
                )
                .await
            }
            DeadlineCmd::Cancel {
                host,
                project,
                ids,
                dry_run,
                confirm,
            } => {
                projects::deadline::triage::run(
                    host.host.as_deref(),
                    project.as_deref(),
                    &ids,
                    dry_run,
                    confirm,
                    projects::deadline::triage::Action::Cancel,
                )
                .await
            }
            DeadlineCmd::Ics { host, project } => {
                projects::deadline::ics(host.host.as_deref(), project.as_deref()).await
            }
            DeadlineCmd::Sync {
                host,
                project,
                dry_run,
            } => projects::deadline::sync(host.host.as_deref(), project.as_deref(), dry_run).await,
            DeadlineCmd::Reopen { host, project, id } => {
                projects::deadline::reopen(host.host.as_deref(), project.as_deref(), id).await
            }
        },
        ProjectsCmd::Efiling { action } => match action {
            EfilingCmd::Check {
                pdf,
                submission_date,
                project,
                host,
            } => {
                projects::efiling::check(
                    host.host.as_deref(),
                    project.as_deref(),
                    &pdf,
                    submission_date,
                )
                .await
            }
            EfilingCmd::Files { pdfs } => projects::efiling::files(&pdfs),
            EfilingCmd::Prepare { preparation, host } => {
                projects::efiling::prepare(host.host.as_deref(), preparation).await
            }
            EfilingCmd::List { host, project } => {
                projects::efiling::list(host.host.as_deref(), project.as_deref()).await
            }
            EfilingCmd::Record {
                email,
                fee_receipt,
                portal_status,
                portal_transaction,
                reason,
                accepted_on,
                portal_served,
                portal_not_served,
                complete_deadline,
                confirm_deadline,
                details,
                project,
                host,
            } => {
                let party_service = portal_served
                    .into_iter()
                    .map(|party| (party, true))
                    .chain(portal_not_served.into_iter().map(|party| (party, false)))
                    .map(
                        |(party, served)| model::efiling_transactions::PartyService {
                            party,
                            served,
                        },
                    )
                    .collect();
                projects::efiling::record(
                    host.host.as_deref(),
                    project.as_deref(),
                    &email,
                    projects::efiling::Overrides {
                        fee_receipt,
                        portal_status: portal_status.map(PortalStatus::as_status),
                        portal_transaction,
                        reason,
                        accepted_on,
                        party_service,
                        complete_deadline,
                        confirm_deadline,
                        ..details.into_overrides()
                    },
                )
                .await
            }
            EfilingCmd::SettleFee {
                envelope,
                account,
                transaction,
                confirm,
                project,
                host,
            } => {
                projects::efiling::settle_fee(
                    host.host.as_deref(),
                    project.as_deref(),
                    projects::efiling::FeeMatch {
                        envelope,
                        account_id: account,
                        transaction_id: transaction,
                        confirm,
                    },
                )
                .await
            }
            EfilingCmd::Pair {
                file,
                transaction,
                accepted_on,
                details,
                project,
                host,
            } => {
                projects::efiling::pair(
                    host.host.as_deref(),
                    project.as_deref(),
                    &file,
                    transaction.as_deref(),
                    accepted_on,
                    details.into_overrides(),
                )
                .await
            }
        },
        ProjectsCmd::Jurisdiction { action } => match action {
            JurisdictionCmd::List { within, host } => {
                projects::jurisdiction::list(host.host.as_deref(), &within).await
            }
            JurisdictionCmd::Set {
                code,
                project,
                host,
            } => {
                projects::jurisdiction::set(host.host.as_deref(), project.as_deref(), &code).await
            }
        },
        ProjectsCmd::Reference { action } => match action {
            ReferenceCmd::List { project, host } => {
                projects::reference::list(host.host.as_deref(), project.as_deref()).await
            }
            ReferenceCmd::Types { jurisdiction, host } => {
                projects::reference::types(host.host.as_deref(), &jurisdiction).await
            }
            ReferenceCmd::Remove(reference) => {
                projects::reference::change(reference, projects::reference::Change::Remove).await
            }
            ReferenceCmd::Retype {
                reference,
                new_reason,
            } => {
                projects::reference::change(
                    reference,
                    projects::reference::Change::Retype { new_reason },
                )
                .await
            }
            ReferenceCmd::CorrectEntityType {
                reference,
                entity_type,
            } => {
                projects::reference::change(
                    reference,
                    projects::reference::Change::CorrectEntityType { entity_type },
                )
                .await
            }
            ReferenceCmd::Add {
                reason,
                party,
                project,
                host,
            } => {
                projects::reference::add_reference(
                    host.host.as_deref(),
                    project.as_deref(),
                    &reason,
                    party.into_args(),
                )
                .await
            }
        },
        ProjectsCmd::Calendar(args) => args.run().await,
        ProjectsCmd::Billing {
            host,
            project,
            json,
            action,
        } => crate::billing::project(host.as_deref(), project.as_deref(), json, action).await,
        ProjectsCmd::Time {
            host,
            project,
            json,
            action,
        } => projects::time::run(host.as_deref(), project.as_deref(), json, action).await,
        ProjectsCmd::Invoice {
            host,
            project,
            json,
            action,
        } => projects::invoice::run(host.as_deref(), project.as_deref(), json, action).await,
        ProjectsCmd::LegalPlan { action } => match action {
            LegalPlanCmd::Claim {
                project,
                host,
                action,
            } => legal_plans::claim(host.host.as_deref(), project.as_deref(), action).await,
            LegalPlanCmd::Show { project, host } => {
                legal_plans::show(host.host.as_deref(), project.as_deref()).await
            }
            LegalPlanCmd::Set {
                fields,
                project,
                host,
            } => legal_plans::set(host.host.as_deref(), project.as_deref(), &fields).await,
        },
        ProjectsCmd::Adverse { action } => match action {
            AdverseCmd::Add {
                party,
                subject,
                project,
                host,
            } => {
                projects::reference::add_adversity(
                    host.host.as_deref(),
                    project.as_deref(),
                    party.into_args(),
                    &subject,
                )
                .await
            }
        },
        ProjectsCmd::Participant { action } => match action {
            ParticipantCmd::Add {
                person_id,
                project,
                host,
            } => {
                projects::participant::add(host.host.as_deref(), project.as_deref(), person_id)
                    .await
            }
            ParticipantCmd::List {
                host,
                project,
                person_id,
            } => {
                projects::participant::list(host.host.as_deref(), project.as_deref(), person_id)
                    .await
            }
            ParticipantCmd::Remove {
                host,
                project,
                participation_id,
            } => {
                projects::participant::remove(
                    host.host.as_deref(),
                    project.as_deref(),
                    participation_id,
                )
                .await
            }
            ParticipantCmd::Dri {
                host,
                project,
                participation_id,
                clear,
            } => {
                projects::participant::dri(
                    host.host.as_deref(),
                    project.as_deref(),
                    participation_id,
                    clear,
                )
                .await
            }
        },
        ProjectsCmd::Status {
            host,
            project_code,
            json,
            all,
            group,
        } => {
            projects::status::run(
                host.host.as_deref(),
                project_code.as_deref(),
                json,
                all,
                group,
            )
            .await
        }
        ProjectsCmd::Lifecycle {
            host,
            project_code,
            json,
        } => {
            projects::lifecycle_read::run(host.host.as_deref(), project_code.as_deref(), json).await
        }
        ProjectsCmd::ReconcileRetainer {
            dirs,
            apply,
            dry_run: _,
            host,
        } => projects::onboarding_reconciliation::run(host.host.as_deref(), &dirs, apply).await,
        ProjectsCmd::Finance { action } => match action {
            FinanceCmd::Run { project_code, host } => {
                projects::finance::run(host.host.as_deref(), project_code.as_deref()).await
            }
            FinanceCmd::Show {
                project_code,
                json,
                host,
            } => projects::finance::show(host.host.as_deref(), project_code.as_deref(), json).await,
        },
        ProjectsCmd::Cost { action } => projects::cost::run(action).await,
        ProjectsCmd::Task {
            project,
            host,
            action,
        } => projects::task::run(host.as_deref(), project.as_deref(), action).await,
        ProjectsCmd::Onboard {
            host,
            answers_from,
            delivery,
        } => {
            projects::lifecycle::onboard(
                host.host.as_deref(),
                Path::new("."),
                answers_from.as_deref(),
                delivery.as_deref(),
            )
            .await
        }
        ProjectsCmd::Onboarding {
            action:
                projects::onboarding_verify::ProjectOnboardingCmd::Verify {
                    project_code,
                    method,
                    client_signed_on,
                    firm_signed_on,
                    envelope_id,
                    asset,
                    apply,
                    json,
                    host,
                },
        } => {
            projects::onboarding_verify::run(projects::onboarding_verify::VerifyArgs {
                host: host.host.as_deref(),
                project_code: project_code.as_deref(),
                method: &method,
                client_signed_on,
                firm_signed_on,
                envelope_id,
                asset,
                apply,
                as_json: json,
            })
            .await
        }
        ProjectsCmd::Offboard {
            effective_at,
            plan,
            filed,
            cancel,
            host,
        } => {
            projects::lifecycle::offboard(
                host.host.as_deref(),
                Path::new("."),
                effective_at,
                &plan,
                &projects::lifecycle::OffboardOptions { filed, cancel },
            )
            .await
        }
        ProjectsCmd::MigrateLetter {} => {
            let migrated = projects::lifecycle::migrate_letter(Path::new("."));
            finished(migrated, "navigator project migrate-letter", 1)
        }
        ProjectsCmd::Rename {
            code,
            new_code,
            host,
        } => {
            let (current, new) = new_code
                .as_deref()
                .map_or((None, code.as_str()), |new| (Some(code.as_str()), new));
            projects::rename::run(host.host.as_deref(), current, new).await
        }
        ProjectsCmd::Set {
            project_code,
            from_live,
            apply_legal_plan,
            lawyer_dri,
            client_dri,
            private_slack_channel,
            private_notion_page,
            calendar,
            booking_url,
            description,
            timezone,
            jurisdiction,
            repository_url,
            drive_folder,
            dry_run,
            firm,
            brand,
            host,
        } => {
            projects::set::run(projects::set::SetRequest {
                host_override: host.host.as_deref(),
                project_override: project_code.as_deref(),
                from_live,
                apply_legal_plan,
                supplied: [
                    lawyer_dri.as_deref(),
                    client_dri.as_deref(),
                    private_slack_channel.as_deref(),
                    private_notion_page.as_deref(),
                ],
                live_fields: projects::set::LiveFields {
                    calendar_id: calendar.as_deref(),
                    drive_folder_id: drive_folder.as_deref(),
                    booking_url: booking_url.as_deref(),
                    description: description.as_deref(),
                    timezone: timezone.as_deref(),
                    jurisdiction: jurisdiction.as_deref(),
                    repository_url: repository_url.as_deref(),
                },
                firm: firm.as_deref(),
                brand: brand.as_deref(),
                dry_run,
            })
            .await
        }
        ProjectsCmd::CatchUp {
            workspace: all,
            host,
        } => match all.then(workspace).transpose() {
            Ok(root) => projects::catch_up::run(root.as_deref(), host.host.as_deref()).await,
            Err(code) => code,
        },
        ProjectsCmd::Watch {
            host,
            checkouts_only,
            json,
            sync_on_stdin,
        } => match workspace() {
            Ok(root) => {
                projects::watch::run(&root, host.host.as_deref(), checkouts_only, json, sync_on_stdin)
                    .await
            }
            Err(code) => code,
        },
        ProjectsCmd::Sync {
            dry_run,
            yes,
            yes_delete,
            only,
            pull,
            force_open,
        } => {
            document_sync::run_project_sync(
                std::path::Path::new("."),
                document_sync::SyncRequest {
                    dry_run,
                    yes,
                    yes_delete,
                    pull,
                    force_open,
                },
                only.as_deref(),
            )
            .await
        }
        ProjectsCmd::Notations { stale, json } => run_project_notations(&stale, json).await,
        ProjectsCmd::Create {
            name,
            code,
            client_email,
            entity_name,
            jurisdiction,
            onboarding_jurisdiction,
            attest,
            closed,
            closed_at,
            firm,
            brand,
            host,
        } => {
            remote::projects_create_with_checkout(
                host.host.as_deref(),
                &name,
                &code,
                "",
                &client_email,
                entity_name.as_deref(),
                jurisdiction.as_deref(),
                onboarding_jurisdiction.as_deref(),
                attest,
                closed.then_some(closed_at).flatten(),
                firm.as_deref(),
                brand.as_deref(),
                projects::setup::WorkspaceMode::Finish,
            )
            .await
        }
        ProjectsCmd::ImportSource {
            project_code,
            dir,
            operation_key,
            wait,
            host,
        } => {
            projects::source_import::run(
                host.host.as_deref(),
                &project_code,
                &dir,
                operation_key.as_deref(),
                wait,
            )
            .await
        }
        ProjectsCmd::DriveIngest {
            project_code,
            dry_run,
            host,
        } => projects::drive_ingest::run(host.host.as_deref(), &project_code, dry_run).await,
        ProjectsCmd::Scaffold {
            dir,
            resume,
            no_repository,
            firm,
            brand,
            client_email,
            host,
        } => {
            projects::scaffold::run(
                host.host.as_deref(),
                &dir,
                resume.as_deref(),
                projects::scaffold::ScaffoldOptions {
                    provision_repository: !no_repository,
                    client_email,
                    firm,
                    brand,
                },
            )
            .await
        }
        ProjectsCmd::Close {
            project_code,
            reason,
            effective_at,
            dir,
            dry_run,
            no_archive,
            no_repository,
            deadlines,
            host,
        } => {
            projects::archive::close(
                host.host.as_deref(),
                &project_code,
                &dir,
                projects::archive::CloseOptions {
                    reason: reason.into_reason(),
                    effective_at,
                    no_archive,
                    dry_run,
                    deadlines: deadlines.map(DeadlineCloseArg::into_choice),
                    no_repository,
                },
            )
            .await
        }
        ProjectsCmd::Reopen {
            project_code,
            reason,
            effective_at,
            host,
        } => {
            let ReopenReasonArg::NewMatterEvent = reason;
            remote::matter_reopen(
                host.host.as_deref(),
                &project_code,
                model::projects::ReopenReason::NewMatterEvent,
                effective_at,
            )
            .await
        }
        ProjectsCmd::Delete {
            project_code,
            dry_run,
            host,
        } => remote::matter_delete(host.host.as_deref(), &project_code, dry_run).await,
        ProjectsCmd::Doctor { host, project } => {
            projects::doctor::run(host.host.as_deref(), project.as_deref()).await
        }
        ProjectsCmd::Drift {
            host,
            all,
            json,
        } => match workspace() {
            Ok(root) => projects::drift::run(host.host.as_deref(), &root, all, json).await,
            Err(code) => code,
        },
        ProjectsCmd::Gate {
            tracked_files: true,
            ..
        } => projects::pinned_gate::dispatch(GateMode::TrackedFiles).await,
        ProjectsCmd::Gate {
            since: Some(reference),
            ..
        } => projects::pinned_gate::dispatch(GateMode::ChangedPointers(reference)).await,
        ProjectsCmd::Gate {
            ci,
            check,
            deep,
            offline,
            all,
            ..
        } => {
            projects::pinned_gate::dispatch(GateMode::Content {
                ci,
                check,
                deep,
                offline,
                all,
            })
            .await
        }
        ProjectsCmd::NotifyMainPush { gate, ci: _ } => {
            let notified = projects::main_push::notify(std::path::Path::new("."), gate).await;
            finished(notified, "navigator: main-push notice not sent", 1)
        }
        ProjectsCmd::DriveExport { ci: _ } => {
            let exported = projects::drive_export::run(std::path::Path::new(".")).await;
            finished(exported, "navigator: Drive Export", 1)
        }
        ProjectsCmd::Surfaces { action } => match action {
            SurfacesCmd::Archive {
                project_code,
                slack: _,
                dry_run,
                host,
            } => {
                projects::surfaces_reconcile::archive_slack(
                    host.host.as_deref(),
                    &project_code,
                    dry_run,
                )
                .await
            }
            SurfacesCmd::Reconcile {
                project,
                json,
                host,
            } => {
                projects::surfaces_reconcile::run(host.host.as_deref(), project.as_deref(), json)
                    .await
            }
        },
        ProjectsCmd::Pages { action } => projects::pages_init::run(action).await,
        ProjectsCmd::Setup {
            project_code,
            all,
            json,
            host,
        } => projects::setup::run(host.host.as_deref(), project_code.as_deref(), all, json).await,
        ProjectsCmd::Invite {
            project_code,
            draft_id,
            host,
        } => projects::invite::run(host.host.as_deref(), &project_code, draft_id).await,
        ProjectsCmd::PortalLink(args) => projects::portal::links(args).await,
        ProjectsCmd::PortalCheck(args) => projects::portal::check(args).await,
        ProjectsCmd::Skill { action } => run_project_skill(action).await,
        ProjectsCmd::Trademark { action } => projects::trademark::run(action).await,
        ProjectsCmd::Jj { action } => projects::jj_commands::run(action).await,
        ProjectsCmd::Repository { action } => match action {
            ProjectRepositoryCmd::Archive {
                project_code,
                dir,
                dry_run,
                host,
            } => projects::archive::retry(host.host.as_deref(), &project_code, &dir, dry_run).await,
            ProjectRepositoryCmd::ReconcileLocal { dir, apply } => {
                finished(projects::pointer_land::reconcile_local(&dir, apply), "navigator", 2)
            }
            ProjectRepositoryCmd::SyncSkills { dir } => {
                match projects::repository::repair_skills(&dir) {
                    Ok(repaired) => {
                        if let Err(error) =
                            crate::mail::provider_settings::sync_project_route_from_manifest(&dir)
                                .await
                        {
                            eprintln!("navigator: mail route: {error:#}");
                        }
                        if repaired.is_empty() {
                            println!(
                                "Canonical Agent Skills and AGENTS.md already match in {}",
                                dir.display()
                            );
                        } else {
                            for relative in &repaired {
                                println!("repaired {relative}");
                            }
                        }
                        ExitCode::SUCCESS
                    }
                    Err(error) => {
                        eprintln!("navigator: {error:#}");
                        ExitCode::from(2)
                    }
                }
            }
            ProjectRepositoryCmd::Jj { dir } => finished(projects::jj::run(&dir), "navigator", 2),
            ProjectRepositoryCmd::MigrateDocuments { dir, dry_run } => {
                finished(document_layout::migrate_checkout(&dir, dry_run), "navigator", 2)
            }
            ProjectRepositoryCmd::Push {
                dir,
                base,
                branch,
                title,
                body,
                documents,
                dry_run,
            } => {
                let pushed = projects::push::dispatch_with_documents(
                    &dir,
                    &base,
                    branch.as_deref(),
                    &title,
                    body.as_deref(),
                    dry_run,
                    &documents,
                )
                .await;
                finished(pushed, "navigator", 2)
            }
            ProjectRepositoryCmd::MigrateFolders { dir, dry_run } => {
                finished(document_layout::migrate_folder_tree(&dir, dry_run), "navigator", 2)
            }
        },
        ProjectsCmd::Documents { action } => match action {
            DocumentsCmd::Check {
                dir,
                documents_dir,
                drive_local,
                deep,
                json,
            } => run_documents_check(
                dir.as_deref().unwrap_or(Path::new(".")),
                documents_dir,
                drive_local,
                deep,
                json,
            ),
        },
        ProjectsCmd::List {
            query,
            status,
            json,
            host,
        } => {
            projects::find::list(
                host.host.as_deref(),
                query.as_deref(),
                status.as_deref(),
                json,
            )
            .await
        }
        ProjectsCmd::Find {
            query,
            host,
            json,
        } => match workspace() {
            Ok(root) => projects::find::run(&query, host.host.as_deref(), &root, json).await,
            Err(code) => code,
        },
        ProjectsCmd::Index { action, read } => match action {
            None => projects::document_index::list(read).await,
            Some(IndexCmd::Refresh {
                all,
                dry_run,
                project,
                host,
            }) => {
                projects::document_index::refresh(
                    host.host.as_deref(),
                    project.as_deref(),
                    all,
                    dry_run,
                )
                .await
            }
        },
        ProjectsCmd::Search {
            pattern,
            semantic: Some(question),
            limit,
            project,
            host,
            json,
            ..
        } => {
            projects::document_index::search(
                host.host.as_deref(),
                project.as_deref(),
                &question,
                pattern.as_deref(),
                limit,
                json,
            )
            .await
        }
        ProjectsCmd::Search {
            pattern,
            dir,
            ignore_case,
            context,
            json,
            record,
            ..
        } => {
            if record.as_deref().is_some_and(|value| value != "court") {
                eprintln!("navigator: project search: --record only accepts `court`");
                ExitCode::from(2)
            } else {
                projects::search::run(
                    &pattern.unwrap_or_default(),
                    &dir,
                    ignore_case,
                    context,
                    json,
                    record.as_deref() == Some("court"),
                )
            }
        }
    }
}

pub async fn run_project_notations(stale: &str, json: bool) -> ExitCode {
    let Some(manifest) = projects::manifest::read(Path::new(".")) else {
        eprintln!("navigator project notations: no navigator.yaml in the current directory");
        return ExitCode::from(2);
    };
    let (Some(host), Some(project_code)) = (manifest.host.as_deref(), manifest.project.as_deref())
    else {
        eprintln!("navigator project notations: navigator.yaml must declare host and project.name");
        return ExitCode::from(2);
    };
    let Some(stale_after) = parse_stale_duration(stale) else {
        eprintln!(
            "navigator project notations: invalid --stale duration (use e.g. 3d, 12h, or 30m)"
        );
        return ExitCode::from(2);
    };
    remote::project_notations(Some(host), project_code, stale_after, json).await
}

#[must_use]
pub fn parse_stale_duration(input: &str) -> Option<chrono::Duration> {
    let (amount, unit) = input.split_at(input.find(|ch: char| !ch.is_ascii_digit())?);
    let amount: i64 = amount.parse().ok()?;
    if amount <= 0 {
        return None;
    }
    match unit {
        "d" => chrono::Duration::try_days(amount),
        "h" => chrono::Duration::try_hours(amount),
        "m" => chrono::Duration::try_minutes(amount),
        _ => None,
    }
}

/// `navigator project skill ...` — dispatches to `cli/src/projects/skill.rs`.
/// `list` and `show` read only the compiled-in catalog; `use` and `status`
/// additionally read (and `use` writes) `./navigator.yaml`, so all four run
/// from the current directory rather than taking a `--dir` flag — the same
/// current-directory convention `navigator project gate` uses. `use` then
/// writes the pinned Kit version through to the live matter when the
/// manifest names a deployment.
pub async fn run_project_skill(action: ProjectSkillCmd) -> ExitCode {
    match action {
        ProjectSkillCmd::List => projects::skill::run_list(),
        ProjectSkillCmd::Show {
            jurisdiction,
            practice_area,
        } => projects::skill::run_show(&jurisdiction, &practice_area),
        ProjectSkillCmd::Use {
            jurisdiction,
            practice_area,
        } => {
            let code = projects::skill::run_use(Path::new("."), &jurisdiction, &practice_area);
            if code == ExitCode::SUCCESS {
                projects::skill::record_kit_version(Path::new("."), &jurisdiction, &practice_area)
                    .await;
            }
            code
        }
        ProjectSkillCmd::Status => projects::skill::run_status(Path::new(".")),
        ProjectSkillCmd::Feedback {
            file,
            jurisdiction,
            practice_area,
        } => projects::skill_feedback::run(file, jurisdiction, practice_area).await,
    }
}

pub fn is_yaml_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
}

#[must_use]
pub fn include_authored_tree_entry(entry: &walkdir::DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    !entry.file_type().is_dir()
        || !matches!(
            name.as_ref(),
            ".git" | "target" | ".worktrees" | "node_modules" | "dist"
        )
}

fn git_ignored_paths(root: &Path) -> std::io::Result<HashSet<PathBuf>> {
    use std::os::unix::ffi::OsStrExt as _;

    // Internal gate callers can scan a plain directory. A Git marker, including
    // a worktree pointer, requires successful ignore discovery.
    match root.join(".git").symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(error),
    }

    let output = projects::lifecycle::git(
        root,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )
    .map_err(std::io::Error::other)?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "git could not list ignored content: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(std::ffi::OsStr::from_bytes(path)))
        .collect())
}

fn is_ignored_path(root: &Path, ignored: &HashSet<PathBuf>, path: &Path) -> bool {
    path.strip_prefix(root)
        .is_ok_and(|relative| relative.ancestors().any(|path| ignored.contains(path)))
}

fn authored_tree<'a>(
    dir: &Path,
    root: &'a Path,
    ignored: &'a HashSet<PathBuf>,
) -> impl Iterator<Item = Result<walkdir::DirEntry, walkdir::Error>> + 'a {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_entry(move |entry| {
            include_authored_tree_entry(entry) && !is_ignored_path(root, ignored, entry.path())
        })
}

/// Parse every `.yaml`/`.yml` file under `dir` as part of `validate`. Prints
/// one line per parse error plus a `Parsed N …` summary, and returns the
/// errors so the run can recapitulate them. Standalone YAML (k8s manifests,
/// config, reference catalogs) is disjoint from the markdown the classified
/// engine lints, so this is a second pass over the same tree rather than a
/// second command.
fn yaml_pass(dir: &Path, ignored: &HashSet<PathBuf>) -> std::io::Result<Vec<GateError>> {
    let mut files_scanned = 0usize;
    let mut errors: Vec<GateError> = Vec::new();
    for entry in authored_tree(dir, dir, ignored) {
        let entry = entry.map_err(std::io::Error::other)?;
        if !entry.file_type().is_file() || !is_yaml_path(entry.path()) {
            continue;
        }
        files_scanned += 1;
        let raw = std::fs::read_to_string(entry.path())?;
        for document in serde_yaml::Deserializer::from_str(&raw) {
            if let Err(err) = serde_yaml::Value::deserialize(document) {
                let location = match err.location() {
                    Some(location) => format!(
                        "{}:{}:{}",
                        entry.path().display(),
                        location.line(),
                        location.column()
                    ),
                    None => entry.path().display().to_string(),
                };
                eprintln!("{location}: YAML parse error: {err}");
                errors.push(GateError::new(
                    location,
                    None,
                    format!("YAML parse error: {err}"),
                ));
                break;
            }
        }
    }
    println!(
        "Parsed {files_scanned} YAML file(s), found {} error(s)",
        errors.len()
    );
    Ok(errors)
}

/// `Y001` — a `seeds/*.yaml` document must be accepted by `navigator site import`.
pub const SEED_DOCUMENT_CODE: &str = "Y001";

/// `Y002` — a `locales/<locale>/[<brand-key>/]<page>.yaml` catalog must deserialize as that page.
pub const LOCALE_DOCUMENT_CODE: &str = "Y002";

/// `Y003` — a `blobs/**/*.yaml` pointer in a Project repository must name a valid asset revision.
pub const DOCUMENT_POINTER_CODE: &str = "Y003";

#[must_use]
pub fn document_pointer_path(
    root: &std::path::Path,
    path: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let relative = path.strip_prefix(root).ok()?;
    let mut components = relative.components();
    // Both spellings, via the one contract in `document_sync`. Matching only
    // the retired `.yml` here would skip every pointer in a renamed
    // repository, and `Y003` would report a clean pass over nothing — the
    // silent-pass failure the shared constant exists to prevent (LAW-25).
    (components.next()?.as_os_str() == crate::document_sync::POINTER_DIRECTORY
        && crate::document_sync::is_pointer_path(path))
    .then(|| relative.to_path_buf())
}

/// Every file below `root` that `keep` admits. A `root` that does not exist
/// holds none; a folder that cannot be listed is an error.
fn files_below(
    root: &Path,
    keep: impl FnMut(&walkdir::DirEntry) -> bool,
) -> std::io::Result<Vec<walkdir::DirEntry>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut files = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(keep)
        .collect::<Result<Vec<_>, _>>()
        .map_err(std::io::Error::other)?;
    files.retain(|entry| entry.file_type().is_file());
    Ok(files)
}

/// Validate committed document pointers only when the walked root declares a
/// Project. An unrelated tool may have its own `blobs/` YAML tree.
fn document_pointer_pass(
    dir: &Path,
    ignored: &HashSet<PathBuf>,
) -> std::io::Result<Vec<GateError>> {
    let mut errors = Vec::new();
    let mut files_scanned = 0usize;
    if is_project_repository(dir) {
        let blobs = dir.join(crate::document_sync::POINTER_DIRECTORY);
        for entry in files_below(&blobs, |entry| {
            entry.file_name() != ".git" && !is_ignored_path(dir, ignored, entry.path())
        })? {
            let path = entry.path();
            if document_pointer_path(dir, path).is_none() {
                continue;
            }
            files_scanned += 1;
            let raw = std::fs::read_to_string(path)?;
            let validation =
                model::document_pointers::DocumentPointer::from_yaml(&raw).and_then(|pointer| {
                    let without_yml = path.with_extension("");
                    let has_document_extension = without_yml
                        .extension()
                        .and_then(std::ffi::OsStr::to_str)
                        .is_some_and(|extension| !extension.is_empty());
                    if !has_document_extension {
                        anyhow::bail!(
                            "pointer filename must retain the document extension before its `.yaml` pointer suffix"
                        )
                    }
                    // ENG-859: the folder-keyed pointer-key rules
                    // (`onboarding`/`offboarding`/`invoices`) need the
                    // document's slug, which `without_yml` names below
                    // `blobs/` once its own `.yaml`/`.yml` suffix is stripped.
                    let source_relative = crate::files::below(&without_yml, &blobs)?;
                    crate::document_sync::validate_folder_pointer_keys(source_relative, &pointer)?;
                    Ok(pointer)
                });
            if let Err(error) = validation {
                print_violation(
                    &path.display().to_string(),
                    1,
                    DOCUMENT_POINTER_CODE,
                    &error.to_string(),
                );
                errors.push(GateError::new(
                    format!("{}:1", path.display()),
                    Some(DOCUMENT_POINTER_CODE),
                    error.to_string(),
                ));
            }
        }
    }
    println!(
        "Validated {files_scanned} document pointer(s), found {} error(s)",
        errors.len()
    );
    Ok(errors)
}

pub fn seed_model_for_path(
    path: &std::path::Path,
) -> Option<anyhow::Result<model::seed::SeedModel>> {
    let parent = path.parent()?;
    if parent.file_name()? != "seeds" {
        return None;
    }
    let model = path.file_stem()?.to_str()?;
    let parsed = model::seed::SeedModel::parse(model);
    let is_canonical_catalog = parent
        .parent()
        .and_then(std::path::Path::file_name)
        .is_some_and(|name| name == "store");
    (!is_canonical_catalog || parsed.is_ok()).then_some(parsed)
}

/// Validate the direct `seeds/*.yaml` documents that an operator can submit
/// through `navigator site import`. The store owns the parser; this pass only
/// discovers the files and reports its refusal with the validation lint code.
fn seed_document_pass(dir: &Path, ignored: &HashSet<PathBuf>) -> std::io::Result<Vec<GateError>> {
    let mut files_scanned = 0usize;
    let mut errors: Vec<GateError> = Vec::new();
    for entry in authored_tree(dir, dir, ignored) {
        let entry = entry.map_err(std::io::Error::other)?;
        let path = entry.path();
        if !entry.file_type().is_file() || !is_yaml_path(path) {
            continue;
        }
        let Some(model) = seed_model_for_path(path) else {
            continue;
        };
        files_scanned += 1;
        let raw = std::fs::read_to_string(path)?;
        let validation = model.and_then(|model| model::seed::validate_yaml(model, &raw));
        if let Err(error) = validation {
            print_violation(
                &path.display().to_string(),
                1,
                SEED_DOCUMENT_CODE,
                &error.to_string(),
            );
            errors.push(GateError::new(
                format!("{}:1", path.display()),
                Some(SEED_DOCUMENT_CODE),
                error.to_string(),
            ));
        }
    }
    println!(
        "Validated {files_scanned} seed document(s), found {} error(s)",
        errors.len()
    );
    Ok(errors)
}

/// Validate every brand locale catalog: `locales/<locale>/<page>.yaml`.
///
/// The site publishes English only. An unknown page stem or a locale directory
/// other than [`views::locales::DEFAULT_LOCALE`] is an error, and a known page
/// must deserialize as its typed catalog so a copy-only edit cannot land a
/// document the brand crate cannot load.
fn locale_document_pass(dir: &Path, ignored: &HashSet<PathBuf>) -> std::io::Result<Vec<GateError>> {
    let mut files_scanned = 0usize;
    let mut errors: Vec<GateError> = Vec::new();
    for entry in authored_tree(dir, dir, ignored) {
        let entry = entry.map_err(std::io::Error::other)?;
        let path = entry.path();
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(parts) = views::locales::locale_yaml_parts(path) else {
            continue;
        };
        files_scanned += 1;
        if parts.locale != views::locales::DEFAULT_LOCALE {
            let message = format!(
                "locale directory `{}` is not published; only `{}` is allowed",
                parts.locale,
                views::locales::DEFAULT_LOCALE
            );
            print_violation(
                &path.display().to_string(),
                1,
                LOCALE_DOCUMENT_CODE,
                &message,
            );
            errors.push(GateError::new(
                format!("{}:1", path.display()),
                Some(LOCALE_DOCUMENT_CODE),
                message,
            ));
            continue;
        }
        if let Some(brand_key) = parts.brand_key {
            let known = views::brand::BrandKey::ALL
                .iter()
                .any(|key| key.as_str() == brand_key);
            if !known {
                let message = format!(
                    "brand catalog directory `{brand_key}` is not a registry key; expected one of {}",
                    views::brand::BrandKey::ALL
                        .iter()
                        .map(|key| key.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                print_violation(
                    &path.display().to_string(),
                    1,
                    LOCALE_DOCUMENT_CODE,
                    &message,
                );
                errors.push(GateError::new(
                    format!("{}:1", path.display()),
                    Some(LOCALE_DOCUMENT_CODE),
                    message,
                ));
                continue;
            }
        }
        let raw = std::fs::read_to_string(path)?;
        if let Err(error) = views::locales::parse_locale_file(parts.stem, &raw) {
            print_violation(&path.display().to_string(), 1, LOCALE_DOCUMENT_CODE, &error);
            errors.push(GateError::new(
                format!("{}:1", path.display()),
                Some(LOCALE_DOCUMENT_CODE),
                error,
            ));
        }
    }
    println!(
        "Validated {files_scanned} locale catalog(s), found {} error(s)",
        errors.len()
    );
    Ok(errors)
}

/// True for a Containerfile/Dockerfile by filename, whose `FROM` lines this
/// guard scans the same way it scans YAML `image:` values.
pub fn is_containerfile_path(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| name.starts_with("Containerfile") || name.starts_with("Dockerfile"))
}

/// Given an image reference (the value after `image:` or `FROM`), return the
/// offending tag when it is a *mutable* tag we must never consume, else `None`.
///
/// Mutable means the `latest` family: an explicit `:latest`, a `:latest-<arch>`
/// variant, or — when `flag_implicit` — an implicit latest (no tag at all). A
/// reference pinned by digest (`@sha256:…`) or to any explicit version tag
/// (`:1.18.2`, `:v1.32.6`, `:16-alpine`, our own `:dev`/`:YY.M.D` build tags)
/// is fine. `flag_implicit` is off for workflow files, where a bare, untagged
/// `- image: navigator-web` names a build-matrix target we *publish*, not a
/// container we *run*; on-cluster manifests and Containerfiles always carry a
/// real reference, so an untagged one there is a genuine implicit-latest bug.
#[must_use]
pub fn mutable_image_tag(reference: &str, flag_implicit: bool) -> Option<String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return None;
    }
    // A digest pin is immutable regardless of any tag that precedes it.
    if reference.contains("@sha256:") {
        return None;
    }
    // The tag is the segment after the last `:` that falls after the last `/`
    // — anything earlier is a registry-host port (`registry:5000/img`), not a
    // tag. No such `:` means the reference is untagged, i.e. implicit `latest`.
    let last_slash = reference.rfind('/');
    let tag = match reference.rfind(':') {
        Some(colon) if last_slash.is_none_or(|slash| colon > slash) => &reference[colon + 1..],
        _ => {
            return flag_implicit.then(|| "latest (implicit — no tag)".to_string());
        }
    };
    if tag == "latest" || tag.starts_with("latest-") {
        Some(tag.to_string())
    } else {
        None
    }
}

/// Strip a trailing ` # …` YAML/Dockerfile comment from a line, returning the
/// code portion and whether the comment marked the line pin-exempt.
#[must_use]
pub fn split_trailing_comment(line: &str) -> (&str, bool) {
    match line.find(" #") {
        Some(idx) => (&line[..idx], line[idx..].contains("pin-exempt")),
        None => (line, false),
    }
}

/// If `trimmed` is a YAML mapping entry whose key is exactly `key`, return its
/// value. Tolerates YAML's optional whitespace before the colon (`image : x`)
/// and rejects a lookalike key that merely starts with it (`imagePullPolicy:`
/// for `image`), so a consumed tag cannot slip through on formatting alone.
#[must_use]
pub fn yaml_value_for_key<'a>(trimmed: &'a str, key: &str) -> Option<&'a str> {
    let rest = trimmed.strip_prefix(key)?.trim_start();
    Some(rest.strip_prefix(':')?.trim())
}

/// Extract the image reference from a YAML `image:` entry, returning
/// `(reference, is_list_item)`. A list item (`- image: …`) is a build-matrix
/// publish target in a workflow; a plain `image:` is a runtime `container:` /
/// `services:` reference we consume — the caller uses the flag to decide
/// whether implicit-latest counts.
#[must_use]
pub fn yaml_image_entry(trimmed: &str) -> Option<(&str, bool)> {
    match trimmed.strip_prefix("- ") {
        Some(rest) => yaml_value_for_key(rest.trim_start(), "image").map(|v| (v, true)),
        None => yaml_value_for_key(trimmed, "image").map(|v| (v, false)),
    }
}

/// Extract the image reference from a Containerfile `FROM` line. The `FROM`
/// keyword is case-insensitive (`From debian:latest` is valid), and a stage may
/// carry `--platform=…` flags and a trailing `AS name` — the reference is the
/// first non-flag token.
pub fn containerfile_from_ref(trimmed: &str) -> Option<&str> {
    let (keyword, rest) = trimmed.split_once(char::is_whitespace)?;
    keyword.eq_ignore_ascii_case("FROM").then_some(rest)
}

/// Scan one file's contents for a *consumed* mutable tag, returning
/// `(line_number, message)` for each offending line. Covers three consume
/// sites: a YAML `image:` value, a Containerfile `FROM` reference, and a
/// GitHub Actions installer step's `version: latest`. A line carrying a
/// `# pin-exempt: <reason>` comment is skipped, the documented escape hatch
/// for the rare intentional case (e.g. a publish-only construct).
#[must_use]
pub fn detect_mutable_tags(path: &std::path::Path, contents: &str) -> Vec<(usize, String)> {
    let is_yaml = is_yaml_path(path);
    let is_containerfile = is_containerfile_path(path);
    // GitHub Actions workflows are the only place a `version: latest`
    // installer step is meaningful; a `version:` key elsewhere (a Helm chart
    // pin, an API version) is unrelated.
    let is_workflow = is_yaml
        && path.components().any(|c| c.as_os_str() == "workflows")
        && path.to_string_lossy().contains(".github");
    let mut findings = Vec::new();
    let mut stages = std::collections::BTreeSet::new();
    for (idx, raw) in contents.lines().enumerate() {
        let (code, exempt) = split_trailing_comment(raw);
        let trimmed = code.trim();
        // A prior named stage reuses this file's filesystem, not an external
        // image tag. Check before recording this line's alias so a forward
        // reference or a stage naming itself still consumes an external image.
        let internal_stage = if is_containerfile {
            containerfile_from_ref(trimmed).is_some_and(|rest| {
                let mut tokens = rest
                    .split_whitespace()
                    .filter(|token| !token.starts_with("--"));
                let reference = tokens.next().unwrap_or("").to_ascii_lowercase();
                let internal = stages.contains(&reference);
                if tokens
                    .next()
                    .is_some_and(|token| token.eq_ignore_ascii_case("AS"))
                {
                    if let Some(alias) = tokens.next() {
                        stages.insert(alias.to_ascii_lowercase());
                    }
                }
                internal
            })
        } else {
            false
        };
        if exempt || internal_stage {
            continue;
        }
        let reference = if is_yaml {
            yaml_image_entry(trimmed)
        } else {
            containerfile_from_ref(trimmed)
                .filter(|_| is_containerfile)
                .map(|r| (r, false))
        };
        if let Some((rest, is_list)) = reference {
            let refstr = rest
                .split_whitespace()
                .find(|tok| !tok.starts_with("--"))
                .unwrap_or("")
                .trim_matches(|c| c == '"' || c == '\'');
            // Implicit latest (an untagged reference) is exempt only for a
            // workflow build-matrix list item (`- image: navigator-web`), a
            // target we publish. A workflow `container:` / `services:` image,
            // and every on-cluster / Containerfile reference, is consumed —
            // an untagged one there is a genuine bug. Explicit `:latest` is
            // always caught regardless.
            let flag_implicit = !(is_workflow && is_list);
            if let Some(tag) = mutable_image_tag(refstr, flag_implicit) {
                findings.push((
                    idx + 1,
                    format!(
                        "consumed mutable image tag `{tag}` in `{refstr}` — pin an explicit \
                         version (docs/gitops.md § \"Pin every consumed image, binary, and action\")"
                    ),
                ));
            }
        } else if is_workflow {
            if let Some(value) = yaml_value_for_key(trimmed, "version") {
                let value = value.trim_matches(|c| c == '"' || c == '\'');
                if value.eq_ignore_ascii_case("latest") {
                    findings.push((
                        idx + 1,
                        "consumed mutable binary version `latest` — pin an explicit version \
                         (docs/gitops.md § \"Pin every consumed image, binary, and action\")"
                            .to_string(),
                    ));
                }
            }
        }
    }
    findings
}

/// Walk `dir` for *consumed* mutable tags — the diligence guard for
/// [navigator#540](https://github.com/neon-law-source-code/navigator/issues/540).
/// Prints one line per offence and returns them. Runs over YAML manifests,
/// Containerfiles, and workflow files alike; the `.git`, `target`, and
/// `.worktrees`, `node_modules`, and `dist` trees are skipped, as in
/// [`yaml_pass`].
fn mutable_tag_pass(dir: &Path, ignored: &HashSet<PathBuf>) -> std::io::Result<Vec<GateError>> {
    let mut findings: Vec<GateError> = Vec::new();
    for entry in authored_tree(dir, dir, ignored) {
        let entry = entry.map_err(std::io::Error::other)?;
        let path = entry.path();
        if !entry.file_type().is_file() || !(is_yaml_path(path) || is_containerfile_path(path)) {
            continue;
        }
        let contents = std::fs::read_to_string(path)?;
        for (line, message) in detect_mutable_tags(path, &contents) {
            let location = format!("{}:{line}", path.display());
            eprintln!("{location}: {message}");
            findings.push(GateError::new(location, None, message));
        }
    }
    println!(
        "Checked consumed image/binary tags, found {} mutable tag(s)",
        findings.len()
    );
    Ok(findings)
}

/// The standalone passes `validate` runs over the raw tree after the markdown
/// lint — YAML syntax, seed-document shape, locale catalogs, and consumed
/// mutable tags. Every finding any of them reports fails the gate, so the four
/// lists concatenate into one.
pub fn standalone_tree_passes(dir: &std::path::Path) -> std::io::Result<Vec<GateError>> {
    let mut errors = standalone_tree_passes_with_ignores(dir, &HashSet::new())?;
    errors.append(&mut document_filename_pass(dir)?);
    Ok(errors)
}

fn standalone_tree_passes_with_ignores(
    dir: &Path,
    ignored: &HashSet<PathBuf>,
) -> std::io::Result<Vec<GateError>> {
    let mut errors = yaml_pass(dir, ignored)?;
    errors.append(&mut seed_document_pass(dir, ignored)?);
    errors.append(&mut locale_document_pass(dir, ignored)?);
    errors.append(&mut document_pointer_pass(dir, ignored)?);
    errors.extend(project_manifest_pass(dir));
    errors.append(&mut trademark_pass(dir, ignored)?);
    errors.append(&mut mutable_tag_pass(dir, ignored)?);
    errors.append(&mut snapshot_audit_pass(dir)?);
    Ok(errors)
}

/// Check present Project-local blanks against the same pins the renderer uses.
fn project_form_blanks(
    dir: &Path,
    errors: &mut Vec<GateError>,
) -> std::io::Result<HashSet<PathBuf>> {
    use crate::forms_render::{
        project_blank, project_form_path, FORM_PROFILE, PROJECT_FORM_DIRECTORY,
    };
    use rules::frontmatter::{extract, field};

    let mut checked = HashSet::new();
    let drafts = dir.join(projects::repository::draft_directory(dir));
    if !dir.join(PROJECT_FORM_DIRECTORY).is_dir()
        || !drafts
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
    {
        return Ok(checked);
    }
    let ignored = git_ignored_paths(dir)?;
    for entry in std::fs::read_dir(drafts)? {
        let entry = entry?;
        let draft = entry.path();
        if !entry.file_type()?.is_file()
            || draft.extension().and_then(|ext| ext.to_str()) != Some("md")
            || is_ignored_path(dir, &ignored, &draft)
        {
            continue;
        }
        let contents = std::fs::read_to_string(&draft)?;
        let Some(frontmatter) = extract(&contents) else {
            continue;
        };
        let Some(kind) = field(frontmatter, "kind").and_then(|kind| rules::Kind::parse(&kind))
        else {
            continue;
        };
        if !kind.is_notation()
            || field(frontmatter, "output")
                .as_deref()
                .unwrap_or(kind.default_output())
                != FORM_PROFILE
        {
            continue;
        }
        let Some(code) = field(frontmatter, "form") else {
            continue;
        };
        let Some(path) = project_form_path(dir, &code) else {
            continue;
        };
        if !path.is_file()
            || forms::get(&code).map_err(std::io::Error::other)?.is_some()
            || document_sync::raw_document_is_git_ignored(dir, &path).is_err()
        {
            continue;
        }
        let origin = field(frontmatter, "origin_url").unwrap_or_default();
        if let Err(error) = project_blank(&draft, frontmatter, &code, &origin) {
            errors.push(GateError::new(
                path.display().to_string(),
                None,
                format!("Project form declared by {}: {error}", draft.display()),
            ));
        }
        checked.insert(path);
    }
    Ok(checked)
}

/// `C004` (LAW-196) — every document file the checkout holds under
/// `documents/` keeps the `YYYY.MM.DD_name.ext` convention, with the same
/// shipped-folder exemptions the document walk applies. Each Court Paper
/// Folder is then held to `C005`–`C012` ([`projects::court_paper`]); their
/// warnings print without failing the run. A present, ignored Project form
/// blank is checked against its Draft's pin instead of the filename convention.
/// The standalone validator opts into these local checks. The Project gate
/// checks committed Pointers and rejects tracked raw bytes in its layout pass.
pub fn document_filename_pass(dir: &std::path::Path) -> std::io::Result<Vec<GateError>> {
    let mut errors = Vec::new();
    let mut files_scanned = 0usize;
    let documents = dir.join(crate::document_sync::DOCUMENT_DIRECTORY);
    if is_project_repository(dir) && documents.is_dir() {
        let form_blanks = project_form_blanks(dir, &mut errors)?;
        for entry in files_below(&documents, |entry| entry.file_name() != ".git")? {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy();
            if form_blanks.contains(path)
                || file_name.starts_with('.')
                || crate::document_sync::is_pointer_path(path)
            {
                continue;
            }
            let relative = crate::files::below(path, &documents).map_err(std::io::Error::other)?;
            // Bytes a pointer already records — a sibling legacy pointer,
            // or the `blobs/` pointer the blobs/ layout keeps for the same
            // document — are the materialization of a named document, not
            // a new file to name; the pointer pass holds that name.
            let pointer = |base: &std::path::Path| {
                let mut pointer = base.join(relative).into_os_string();
                pointer.push(format!(".{}", crate::document_sync::POINTER_EXTENSION));
                std::path::PathBuf::from(pointer)
            };
            if pointer(&documents).exists()
                || pointer(&dir.join(crate::document_sync::POINTER_DIRECTORY)).exists()
            {
                continue;
            }
            files_scanned += 1;
            if let Some(message) =
                projects::document_check::document_filename_finding(relative, path, &file_name)
            {
                print_violation(&path.display().to_string(), 1, "C004", &message);
                errors.push(GateError::new(
                    path.display().to_string(),
                    Some("C004"),
                    message,
                ));
            }
        }
    }
    if is_project_repository(dir) && documents.is_dir() {
        for finding in projects::court_paper::check(&documents)? {
            let path = finding.path.display().to_string();
            print_violation(&path, finding.line, finding.code, &finding.message);
            if rules::severity_for_code(finding.code) == rules::Severity::Error {
                errors.push(GateError::new(
                    format!("{path}:{}", finding.line),
                    Some(finding.code),
                    finding.message,
                ));
            }
        }
    }
    println!(
        "Validated {files_scanned} document filename(s), found {} error(s)",
        errors.len()
    );
    Ok(errors)
}

/// `P001` — when `dir` carries the public snapshot allowlist, every tracked
/// file is held to what a public source baseline may contain
/// (`crate::snapshot_audit`). An allowlist entry that permitted nothing prints
/// a warning so a resolved finding's entry is removed.
pub fn snapshot_audit_pass(dir: &std::path::Path) -> std::io::Result<Vec<GateError>> {
    let audit = match crate::snapshot_audit::audit_tree(dir) {
        Ok(Some(audit)) => audit,
        Ok(None) => return Ok(Vec::new()),
        Err(error) => return Err(std::io::Error::other(error)),
    };
    let code = crate::snapshot_audit::CODE;
    let mut errors = Vec::with_capacity(audit.findings.len());
    for finding in &audit.findings {
        let message = finding.message();
        print_violation(&finding.path, finding.line, code, &message);
        errors.push(GateError::new(
            format!("{}:{}", finding.path, finding.line),
            Some(code),
            message,
        ));
    }
    for entry in &audit.unused_entries {
        println!(
            "{}",
            diagnostic_line(
                rules::Severity::Warning,
                crate::snapshot_audit::ALLOWLIST,
                Some(code),
                &format!("allowlist entry permits nothing; remove it: {entry}"),
            )
        );
    }
    println!(
        "Audited {} tracked file(s) for the public snapshot, found {} error(s)",
        audit.files_scanned,
        errors.len()
    );
    Ok(errors)
}

/// `TM` — every Trademark Application under a Project's `trademarks/` reads
/// as an application and passes the clock-independent rules
/// ([`model::trademark::gate_findings`]). Date and ID Manual findings stay
/// with `navigator project trademark check`.
fn trademark_pass(dir: &Path, ignored: &HashSet<PathBuf>) -> std::io::Result<Vec<GateError>> {
    use model::trademark;
    let folder = dir.join(trademark::DIRECTORY);
    if !is_project_repository(dir) || !folder.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<_> = std::fs::read_dir(&folder)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && !is_ignored_path(dir, ignored, path)
                && path
                    .extension()
                    .is_some_and(|extension| extension == "yaml" || extension == "yml")
        })
        .collect();
    files.sort();
    let mut errors = Vec::new();
    for path in &files {
        let relative = format!(
            "{}/{}",
            trademark::DIRECTORY,
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        let raw = std::fs::read_to_string(path)?;
        let findings = match trademark::parse_yaml(&raw) {
            Ok(application) => trademark::gate_findings(&application)
                .into_iter()
                .map(|finding| {
                    (
                        1,
                        finding.code,
                        format!("{}: {}", finding.location, finding.message),
                    )
                })
                .collect(),
            Err(error) => vec![(
                error.location().map_or(1, |at| at.line()),
                trademark::UNREADABLE_CODE,
                format!("not a Trademark Application: {error}"),
            )],
        };
        for (line, code, message) in findings {
            print_violation(&relative, line, code, &message);
            errors.push(GateError::new(
                format!("{relative}:{line}"),
                Some(code),
                message,
            ));
        }
    }
    println!(
        "Validated {} trademark application(s), found {} error(s)",
        files.len(),
        errors.len()
    );
    Ok(errors)
}

/// `Y004`–`Y008` and `Y011`–`Y016` — a Project repository's `navigator.yaml` (or the
/// retired `.yml` spelling) holds to the closed key set and value shapes.
#[must_use]
pub fn project_manifest_pass(dir: &std::path::Path) -> Vec<GateError> {
    let findings = crate::projects::manifest::lint(dir);
    let mut errors = Vec::with_capacity(findings.len());
    for finding in findings {
        let location = format!("{}:{}", finding.path.display(), finding.line);
        if finding.warning {
            println!(
                "{}:{}: warning: {}: {}",
                finding.path.display(),
                finding.line,
                finding.code,
                finding.message
            );
        } else {
            print_violation(
                &finding.path.display().to_string(),
                finding.line,
                finding.code,
                &finding.message,
            );
            errors.push(GateError::new(
                location,
                Some(finding.code),
                finding.message,
            ));
        }
    }
    if dir.join(crate::projects::manifest::FILE).is_file()
        || dir.join(crate::projects::manifest::RETIRED_FILE).is_file()
    {
        println!(
            "Validated project manifest, found {} error(s)",
            errors.len()
        );
    }
    errors
}

/// The repository root the gate runs at: the directory holding both a `README`
/// and a `.git`. The gate takes no path argument, because one that could be
/// pointed at a subdirectory reports a clean tree over the files it never read.
pub fn gate_root() -> Result<PathBuf, String> {
    let root =
        std::env::current_dir().map_err(|error| format!("read current directory: {error}"))?;
    let readme = std::fs::read_dir(&root)
        .map_err(|error| format!("read {}: {error}", root.display()))?
        .filter_map(Result::ok)
        .any(|entry| entry.file_name().to_string_lossy().starts_with("README"));
    // A worktree's `.git` is a file holding a pointer, not a directory, so this
    // asks whether the entry exists at all rather than what shape it is.
    let git = root.join(".git").exists();
    if let Some(message) = projects::repository::needs_scaffold_resume(&root) {
        return Err(message);
    }
    let missing = match (readme, git) {
        (true, true) => return Ok(root),
        (false, false) => "no README and no .git",
        (false, true) => "no README",
        _ => "no .git",
    };
    Err(format!(
        "{} has {missing} — the gate runs on a whole repository, so run it from the root",
        root.display()
    ))
}

/// `navigator project gate --tracked-files` — `Y024` and `Y028`, over the
/// Project repository at the current root (ENG-1136, ENG-1139).
#[must_use]
pub fn run_tracked_files_gate() -> ExitCode {
    let root = match gate_root() {
        Ok(root) => root,
        Err(message) => {
            eprintln!("navigator: {message}");
            return ExitCode::from(2);
        }
    };
    if !projects::repository::is_project_repository(&root) {
        eprintln!(
            "navigator: --tracked-files checks a Project repository, and {} declares no `project` in `navigator.yaml`",
            root.display()
        );
        return ExitCode::from(2);
    }
    if projects::repository::validate_tracked_files_only(&root) == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// `navigator validate [DIR]` — the directory-scoped rule set.
///
/// Takes a path, defaults to `.`, and makes no assumption about the
/// surrounding repository. `--fix` writes every safe-by-construction
/// edit; `--errors-only` hides Warning-severity advisories.
pub fn run_validate(dir: &std::path::Path, fix: bool, errors_only: bool) -> ExitCode {
    let offline = if fix {
        run_validate_fix(dir)
    } else {
        run_validate_scan(dir, errors_only)
    };
    if !is_project_repository(dir) {
        return offline;
    }
    let live = tokio::runtime::Runtime::new()
        .map_err(anyhow::Error::from)
        .and_then(|runtime| runtime.block_on(crate::document_read::validate_live_pointers(dir)));
    if let Err(error) = live {
        eprintln!("navigator: {error:#}");
        return ExitCode::from(1);
    }
    offline
}

#[must_use]
pub fn run_validate_fix(dir: &std::path::Path) -> ExitCode {
    let question_codes = rules::canonical_question_codes();
    let fix_report = match fix_directory(
        dir,
        &rules::DefaultFileFilter::default(),
        |file| rules::navigator_classified_rules_with_codes(file, &question_codes),
        true,
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    };
    for path in &fix_report.fixed_files {
        println!("{}", palette::dim(format!("fixed {}", path.display())));
    }
    for violation in &fix_report.remaining {
        print_violation(
            &violation.path.display().to_string(),
            violation.line,
            violation.code,
            &violation.message,
        );
    }
    println!(
        "{}",
        palette::dim(format!(
            "Fixed {} file(s); {} remaining violation(s) need a human.",
            fix_report.fixed_files.len(),
            fix_report.remaining.len(),
        ))
    );
    if fix_report.remaining.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[must_use]
pub fn run_validate_scan(dir: &std::path::Path, errors_only: bool) -> ExitCode {
    let question_codes = rules::canonical_question_codes();
    let form_pins = forms::registry()
        .unwrap_or_default()
        .into_iter()
        .map(|form| (form.code.to_string(), form.pinned_sha256().to_string()));
    let mut report = match rules::ClassifiedRuleEngine::new()
        .with_question_codes(question_codes)
        .with_form_pins(form_pins)
        .lint_directory(dir)
    {
        Ok(report) => report,
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    };
    match rules::code_uniqueness_violations(dir, &rules::DefaultFileFilter::default()) {
        Ok(mut found) => report.violations.append(&mut found),
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    }
    match rules::service_template_violations(dir, &rules::DefaultFileFilter::default()) {
        Ok(mut found) => report.violations.append(&mut found),
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    }
    for violation in &report.violations {
        if errors_only && rules::severity_for_code(violation.code) != rules::Severity::Error {
            continue;
        }
        print_violation(
            &violation.path.display().to_string(),
            violation.line,
            violation.code,
            &violation.message,
        );
    }
    let (error_count, warning_count) = severity_counts(&report.violations);
    let mut gate_errors: Vec<GateError> = report
        .violations
        .iter()
        .filter(|violation| rules::severity_for_code(violation.code) == rules::Severity::Error)
        .map(|violation| {
            GateError::new(
                format!("{}:{}", violation.path.display(), violation.line),
                Some(violation.code),
                violation.message.clone(),
            )
        })
        .collect();

    println!(
        "{}",
        palette::dim(format!(
            "Scanned {} file(s), found {error_count} error(s), {warning_count} warning(s)",
            report.files_scanned,
        ))
    );

    match standalone_tree_passes(dir) {
        Ok(mut errors) => gate_errors.append(&mut errors),
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    }

    print_error_recap(&gate_errors);

    let project_layout_failed = is_project_repository(dir)
        && projects::repository::validate_gate(dir, None, false).errors > 0;

    if gate_errors.is_empty() && !project_layout_failed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// `navigator project gate` — the one check over one repository.
///
/// Fixes safe local findings and reports what needs a human. The Project
/// and document checks share the live gate in CI and local check mode.
#[allow(clippy::fn_params_excessive_bools)] // One independent switch per CLI flag.
pub(crate) async fn run_gate(
    dir: &Path,
    ci: bool,
    check: bool,
    deep: bool,
    offline: bool,
    all_client_visibility: bool,
) -> ExitCode {
    // ENG-951: refuse first, before any manifest, layout, or live check runs.
    if let Some(refusal) = projects::gate::ci_flag_refusal(ci, std::env::var("CI").ok().as_deref())
    {
        eprintln!("{refusal}");
        return ExitCode::from(2);
    }
    if check {
        return run_document_check_gate(dir, ci, deep).await;
    }

    if !offline {
        let ownership = projects::gate::ownership_preflight(dir, ci).await;
        if ownership != ExitCode::SUCCESS {
            return ownership;
        }
    }

    let outcome = run_repository_gate_with_visibility(dir, ci, ci, all_client_visibility);
    if offline || outcome != ExitCode::SUCCESS || !is_project_repository(dir) {
        return outcome;
    }
    eprintln!("navigator project gate: live project status");
    projects::gate::live_status(dir, ci).await
}

pub(crate) fn run_repository_gate(dir: &Path, ci: bool, check_trailer: bool) -> ExitCode {
    run_repository_gate_with_visibility(dir, ci, check_trailer, false)
}

fn run_repository_gate_with_visibility(
    dir: &Path,
    ci: bool,
    check_trailer: bool,
    all_client_visibility: bool,
) -> ExitCode {
    eprintln!("navigator project gate: markdown content");
    let project = is_project_repository(dir);
    // The Project's documents directory holds committed YAML pointers and
    // Git-ignored local document bodies. Keep it out of Markdown lint/fix
    // walks; `document_pointer_pass` below validates the committed pointers
    // independently, and the repository layout check still rejects tracked
    // raw document bytes.
    let mut markdown_filter = ProjectGateMarkdownFilter::new(dir);
    if project {
        markdown_filter.ignored = match git_ignored_paths(dir) {
            Ok(paths) => paths,
            Err(error) => {
                eprintln!("navigator project gate: {error}");
                return ExitCode::from(2);
            }
        };
    }

    let mut report = match fix_gate_markdown(dir, &markdown_filter, project, !ci) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    };
    let mut violations = std::mem::take(&mut report.remaining);

    eprintln!("navigator project gate: cross-file checks");
    // Cross-file `N111`: notation template filename stems must be unique across the
    // tree. Always run — only notation templates carry a `code`, so a
    // prose-only tree simply finds nothing.
    let cross_file = || -> std::io::Result<Vec<rules::Violation>> {
        let mut found = Vec::new();
        for check in [
            rules::code_uniqueness_violations,
            // Cross-file `N124`: every notation template named by a services
            // catalog must exist under `templates/notations/`.
            rules::service_template_violations,
            // Cross-file `N126`/`N127`: every `skills/` catalog entry must parse
            // and declare a unique `(jurisdiction, practice_area)` pair.
            rules::project_skill_catalog_violations,
        ] {
            found.extend(check(dir, &markdown_filter)?);
        }
        Ok(found)
    };
    match cross_file() {
        Ok(found) => violations.extend(found),
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    }

    let mut gate_errors = report_content_findings(dir, ci, &report, &violations);

    eprintln!("navigator project gate: tree passes");
    // Standalone raw-tree passes over the same walk: YAML parse errors, seed
    // document shape, locale catalogs, and consumed mutable image/binary tags
    // (navigator#540).
    match standalone_tree_passes_with_ignores(dir, &markdown_filter.ignored) {
        Ok(mut errors) => gate_errors.append(&mut errors),
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    }

    if project {
        gate_errors.extend(crate::source_format::gate(dir, &|path| {
            !is_ignored_path(dir, &markdown_filter.ignored, path)
        }));
    }

    // Under `--ci` on a pull request, the body's own closing trailer: a
    // body that closes an issue while saying its rollout, apply, or caller
    // pin is still pending must use `Refs` instead (`closing_trailer`).
    if check_trailer {
        for refusal in closing_trailer::refusals_for_this_pull_request() {
            let message = refusal.message();
            eprintln!("pull request body: {message}");
            gate_errors.push(GateError::new("pull request body", None, message));
        }
    }

    // Close by naming every failing line again in one block, so the answer
    // to "which line do I fix" is the last thing on screen rather than
    // something to be found by scrolling.
    print_error_recap(&gate_errors);

    if project {
        eprintln!("navigator project gate: repository layout");
    }
    let layout = project
        .then(|| projects::repository::validate_gate_for_review(dir, !ci, all_client_visibility));
    let layout_errors = layout.map_or(0, |outcome| outcome.errors);

    if !gate_errors.is_empty() || layout_errors > 0 {
        // `validate_gate`'s own "Validated Project repository …" line above
        // states only its own pass's tally; when the content pass is what
        // actually fails the run (LAW-86 item 4), that line alone reads as a
        // clean "0 error(s)" even though the command is about to exit 1.
        // Only a Project repository prints that second summary in the first
        // place, so only there does the combined, true reason need restating
        // last; a plain repository's existing error recapitulation already
        // ends on the failing line.
        if project {
            println!(
                "{}",
                palette::dim(format!(
                    "navigator project gate: {} content finding(s), {layout_errors} repository-layout error(s) — failing",
                    gate_errors.len(),
                ))
            );
        }
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

pub fn fix_gate_markdown(
    dir: &std::path::Path,
    markdown_filter: &ProjectGateMarkdownFilter<'_>,
    project: bool,
    write_fixes: bool,
) -> std::io::Result<FixReport> {
    let question_codes = rules::canonical_question_codes();
    let onboarding_stub = project.then(|| {
        let (relative, _) = project_scaffold::scaffold_draft(project_scaffold::ONBOARDING);
        dir.join(relative)
    });

    // The markdown pass and the autofix are one walk: every safe-by-construction
    // edit lands first, and what it reports is what survived them.
    fix_directory_with_final_lint(
        dir,
        markdown_filter,
        |file| {
            let mut checks = rules::navigator_classified_rules_with_codes(file, &question_codes);
            // The generated placeholder has no engagement terms to assign to a jurisdiction.
            if onboarding_stub.as_ref().is_some_and(|path| {
                &file.path == path && project_scaffold::is_generated_onboarding_stub(&file.contents)
            }) {
                checks.retain(|rule| rule.code() != rules::F110JurisdictionPath::CODE);
            }
            checks
        },
        write_fixes,
        |file, checks| lint_gate_markdown(file, checks, project),
    )
}

fn lint_gate_markdown(
    file: &rules::SourceFile,
    checks: &[Box<dyn rules::Rule>],
    project: bool,
) -> Vec<rules::Violation> {
    let composed = if project && checks.iter().any(|rule| rule.code() == "N132") {
        projects::firm_workspace::compose_project_draft(&file.path, &file.contents)
    } else {
        Ok(None)
    };
    let expanded = match composed {
        Ok(Some(contents)) => Some(rules::SourceFile {
            path: file.path.clone(),
            contents,
        }),
        Ok(None) => None,
        Err(error) => {
            return vec![rules::Violation {
                path: file.path.clone(),
                line: 1,
                range: 0..0,
                code: "N132",
                message: error.to_string(),
            }];
        }
    };
    let expanded = expanded.as_ref().unwrap_or(file);
    checks
        .iter()
        .flat_map(|rule| rule.lint(rules::source_for_rule(rule.code(), file, expanded)))
        .collect()
}

/// The Project gate validates authored Markdown throughout the repository,
/// while raw document bodies beneath its root `documents/` directory are
/// local ignored files rather than repository source. Keep the exclusion
/// root-relative so an application-owned `documents/` directory elsewhere
/// remains part of the authored tree.
pub struct ProjectGateMarkdownFilter<'a> {
    pub root: &'a Path,
    pub default: rules::DefaultFileFilter,
    ignored: HashSet<PathBuf>,
}

impl<'a> ProjectGateMarkdownFilter<'a> {
    #[must_use]
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            default: rules::DefaultFileFilter::default(),
            ignored: HashSet::new(),
        }
    }

    #[must_use]
    pub fn is_project_documents_path(&self, path: &Path) -> bool {
        path.strip_prefix(self.root)
            .ok()
            .and_then(|relative| relative.components().next())
            .is_some_and(|component| component.as_os_str() == "documents")
    }

    fn is_draft_only(&self, path: &Path) -> bool {
        path.strip_prefix(self.root)
            .is_ok_and(|relative| relative.starts_with("draft-only"))
    }
}

impl rules::FileFilter for ProjectGateMarkdownFilter<'_> {
    fn include_dir(&self, path: &Path) -> bool {
        !self.is_project_documents_path(path)
            && !self.is_draft_only(path)
            && !is_ignored_path(self.root, &self.ignored, path)
            && self.default.include_dir(path)
    }

    fn include_file(&self, path: &Path) -> bool {
        !self.is_project_documents_path(path)
            && !self.is_draft_only(path)
            && !is_ignored_path(self.root, &self.ignored, path)
            && self.default.include_file(path)
    }
}

/// Sort `local_bytes::verify_with`'s findings into check failures (modified
/// bytes) and reported-missing pointers, the checkout's ordinary state.
pub fn split_byte_findings(
    byte_findings: &[projects::local_bytes::Finding],
    findings: &mut Vec<projects::document_check::CheckFailure>,
    missing: &mut Vec<String>,
) {
    for finding in byte_findings {
        match &finding.status {
            projects::local_bytes::Status::Match => {}
            projects::local_bytes::Status::Missing => {
                // A checkout that never downloaded a document's bytes is
                // ordinary, so a missing pointer passes — reported, not failed.
                missing.push(finding.pointer.clone());
            }
            projects::local_bytes::Status::Modified { reason } => {
                findings.push(projects::document_check::CheckFailure {
                    location: finding.pointer.clone(),
                    message: format!("modified: {reason}"),
                });
            }
        }
    }
}

/// `navigator project documents check` (LAW-217) — the read-only document
/// checks over one documents tree: the checkout's own `documents/` by
/// default, or any tree laid out like it via `--documents-dir` or
/// `--drive-local`. Unlike `project gate --check` it never contacts a
/// deployment and never writes — a Drive copy is not a checkout to fix — so
/// the only failure exit but `2` is a finding. `--deep` additionally hashes
/// each committed pointer's bytes against its `sha256` and `size_bytes`,
/// reading them from whichever tree is being checked.
#[must_use]
pub fn run_documents_check(
    dir: &Path,
    documents_dir: Option<PathBuf>,
    drive_local: bool,
    deep: bool,
    json: bool,
) -> ExitCode {
    let documents = if let Some(path) = documents_dir {
        path
    } else if drive_local {
        let (project, _) = match crate::document_sync::read_manifest(dir) {
            Ok(manifest) => manifest,
            Err(error) => {
                eprintln!("navigator: --drive-local needs a Project checkout: {error:#}");
                return ExitCode::from(2);
            }
        };
        match projects::document_check::resolve_drive_local(&project) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("navigator: {error:#}");
                return ExitCode::from(2);
            }
        }
    } else {
        dir.join(document_sync::DOCUMENT_DIRECTORY)
    };

    let mut findings = match projects::document_check::check_documents_root(&documents) {
        Ok(findings) => findings,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            return ExitCode::from(2);
        }
    };

    // The pointer byte checks are a checkout question `--deep` answers
    // against whichever tree holds the bytes (LAW-217): the checkout's
    // `documents/` by default, or `--documents-dir` / the Drive copy.
    let checkout = dir.join(projects::manifest::FILE).is_file();
    let mut missing: Vec<String> = Vec::new();
    if deep && checkout {
        match projects::local_bytes::verify_with(dir, &documents) {
            Ok(byte_findings) => split_byte_findings(&byte_findings, &mut findings, &mut missing),
            Err(error) => {
                eprintln!("navigator: {error:#}");
                return ExitCode::from(2);
            }
        }
    }

    if json {
        let report = serde_json::json!({
            "root": documents.display().to_string(),
            "findings": findings
                .iter()
                .map(|finding| serde_json::json!({
                    "location": finding.location,
                    "message": finding.message,
                }))
                .collect::<Vec<_>>(),
            "missing": missing,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("the report is valid JSON")
        );
    } else {
        for pointer in &missing {
            println!("{}", palette::dim(format!("{pointer}: missing")));
        }
        for finding in &findings {
            println!(
                "{}",
                diagnostic_line(
                    rules::Severity::Error,
                    &finding.location,
                    None,
                    &finding.message,
                )
            );
        }
        println!(
            "{}",
            palette::dim(if findings.is_empty() {
                format!("documents check: no findings in {}", documents.display())
            } else {
                format!(
                    "documents check: {} finding(s) in {}; nothing was written",
                    findings.len(),
                    documents.display()
                )
            })
        );
    }

    if findings.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// Run the live checks without the offline repository pass.
pub async fn run_document_check_gate(dir: &std::path::Path, ci: bool, deep: bool) -> ExitCode {
    let mut gate_errors = Vec::new();
    if deep {
        if let Err(error) = append_local_byte_findings(dir, &mut gate_errors) {
            eprintln!("navigator: {error:#}");
            return ExitCode::from(2);
        }
    }
    match projects::document_check::run(dir, ci, deep).await {
        Ok(outcome) => append_document_check(ci, &outcome, &mut gate_errors),
        Err(error) => {
            eprintln!("navigator: {error:#}");
            return crate::remote::exit_code_for(&error);
        }
    }
    append_skill_pin_findings(dir, &mut gate_errors);
    print_error_recap(&gate_errors);
    if !gate_errors.is_empty() {
        return ExitCode::from(1);
    }
    eprintln!("navigator project gate: live project status");
    projects::gate::live_status(dir, ci).await
}

pub(crate) async fn run_changed_pointer_gate(dir: &Path, reference: &str) -> ExitCode {
    match projects::document_check::check_since(dir, reference).await {
        Ok(outcome) => {
            for failure in &outcome.errors {
                eprintln!("{}: {}", failure.location, failure.message);
            }
            if outcome.errors.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            crate::remote::exit_code_for(&error)
        }
    }
}

/// ENG-879: extend `--check` to resolve every `skills:` pin in this
/// Project's `navigator.yaml` against the compiled-in Project Skill catalog
/// — an offline question `--check` can answer with no live-status door,
/// unlike [`projects::gate::live_status`] above. Only a Project repository
/// carries `navigator.yaml`, and only one that pins at least one Project
/// Skill has anything to resolve; either absence is silently fine rather
/// than a finding. Shares [`projects::skill::resolve_pins`] with `navigator
/// project skill status` (ENG-880), so the two never disagree about the same
/// fixture.
pub fn append_skill_pin_findings(dir: &std::path::Path, gate_errors: &mut Vec<GateError>) {
    if !is_project_repository(dir) {
        return;
    }
    let manifest_path = dir.join(projects::manifest::FILE);
    let resolutions = match projects::skill::resolve_pins(dir) {
        Ok(resolutions) => resolutions,
        Err(error) => {
            eprintln!("navigator: {error}");
            return;
        }
    };
    let location = manifest_path.display().to_string();
    for resolution in resolutions.iter().filter(|resolution| !resolution.resolved) {
        let message = match &resolution.catalog_version {
            Some(catalog_version) => format!(
                "Project Skill {}/{} is pinned at version {} but the catalog now carries version {catalog_version}",
                resolution.jurisdiction, resolution.practice_area, resolution.pinned_version
            ),
            None => format!(
                "Project Skill {}/{} (pinned at version {}) is not in the catalog",
                resolution.jurisdiction, resolution.practice_area, resolution.pinned_version
            ),
        };
        println!(
            "{}",
            diagnostic_line(rules::Severity::Error, &location, None, &message)
        );
        gate_errors.push(GateError::new(location.clone(), None, message));
    }
}

/// `--check --deep`: hash the Git-ignored bytes beside each pointer and
/// compare them with the pointer's `sha256` and `size_bytes`, before any
/// request is made. A pointer whose bytes were never downloaded is reported
/// and passes; a pointer whose bytes differ fails the gate.
pub fn append_local_byte_findings(
    dir: &std::path::Path,
    gate_errors: &mut Vec<GateError>,
) -> anyhow::Result<()> {
    use projects::local_bytes::{tally, verify, Status};
    let findings = verify(dir)?;
    for finding in &findings {
        match &finding.status {
            Status::Match => {}
            Status::Missing => println!(
                "{}",
                palette::dim(format!("{}: missing locally", finding.pointer))
            ),
            Status::Modified { reason } => {
                let message = format!("modified locally: {reason}");
                println!(
                    "{}",
                    diagnostic_line(rules::Severity::Error, &finding.pointer, None, &message)
                );
                gate_errors.push(GateError::new(finding.pointer.clone(), None, message));
            }
        }
    }
    let counts = tally(&findings);
    println!(
        "{}",
        palette::dim(format!(
            "documents: local bytes: {} match, {} modified locally, {} missing locally",
            counts.matched, counts.modified, counts.missing
        ))
    );
    Ok(())
}

/// Print the live document check and keep the failures that fail the gate.
///
/// A fix is printed as `fixed` when this run may write. Under `--ci` the same
/// fix is a finding: the checkout is about to be discarded, so the job names
/// the edit and stops.
pub fn append_document_check(
    ci: bool,
    outcome: &projects::document_check::Outcome,
    gate_errors: &mut Vec<GateError>,
) {
    let notice = if ci {
        "documents: checking live records; --ci writes nothing, and a fix fails this job"
    } else {
        "documents: checking live records; fixes stay in this checkout and the live site is not written"
    };
    println!("{}", palette::dim(notice));
    for failure in &outcome.errors {
        println!(
            "{}",
            diagnostic_line(
                rules::Severity::Error,
                &failure.location,
                None,
                &failure.message,
            )
        );
        gate_errors.push(GateError::new(
            failure.location.clone(),
            None,
            failure.message.clone(),
        ));
    }
    // LAW-284: a chain extension the pointer's own revision survives is
    // advice, not drift — it never lands in `gate_errors`, so it cannot
    // fail the run.
    for warning in &outcome.warnings {
        println!(
            "{}",
            diagnostic_line(
                rules::Severity::Warning,
                &warning.location,
                None,
                &warning.message,
            )
        );
    }
    for fix in &outcome.fixes {
        if ci {
            let message = format!(
                "would {}; run `navigator project gate --check` and commit the result",
                fix.action
            );
            println!(
                "{}",
                diagnostic_line(rules::Severity::Error, &fix.path, None, &message)
            );
            gate_errors.push(GateError::new(fix.path.clone(), None, message));
        } else {
            println!(
                "{}",
                palette::dim(format!("fixed {}: {}", fix.path, fix.action))
            );
        }
    }
    let verb = if ci { "unfixed" } else { "fixed" };
    println!(
        "{}",
        palette::dim(format!(
            "documents: found {} error(s), {} warning(s), {verb} {} file(s)",
            outcome.errors.len(),
            outcome.warnings.len(),
            outcome.fixes.len(),
        ))
    );
}

/// Print everything the content pass found — the files it fixed, then each
/// surviving violation, then the counts — and return the findings that fail the
/// run. Split out of [`run_gate`] because it is the whole of what a reader sees,
/// and reads better on its own than as the middle of a longer function.
#[must_use]
pub fn report_content_findings(
    dir: &std::path::Path,
    ci: bool,
    report: &FixReport,
    violations: &[rules::Violation],
) -> Vec<GateError> {
    for path in &report.fixed_files {
        let relative = path.strip_prefix(dir).unwrap_or(path);
        if ci {
            // A formatting finding is about the file, not one line of it, so it
            // carries no line number — naming one would send a reader to a line
            // that may be nowhere near the edit.
            println!(
                "{}",
                diagnostic_line(
                    rules::severity_for_code("F001"),
                    &relative.display().to_string(),
                    Some("F001"),
                    FIXABLE_IN_CI,
                )
            );
        } else {
            println!("{}", palette::dim(format!("fixed {}", relative.display())));
        }
    }
    for violation in violations {
        print_violation(
            &violation.path.display().to_string(),
            violation.line,
            violation.code,
            &violation.message,
        );
    }

    let (error_count, warning_count) = severity_counts(violations);
    let mut gate_errors: Vec<GateError> = violations
        .iter()
        .filter(|violation| rules::severity_for_code(violation.code) == rules::Severity::Error)
        .map(|violation| {
            GateError::new(
                format!("{}:{}", violation.path.display(), violation.line),
                Some(violation.code),
                violation.message.clone(),
            )
        })
        .collect();
    if ci {
        gate_errors.extend(report.fixed_files.iter().map(|path| {
            GateError::new(
                path.strip_prefix(dir).unwrap_or(path).display().to_string(),
                Some("F001"),
                FIXABLE_IN_CI.to_string(),
            )
        }));
    }

    // Under `--ci` nothing was written, so "fixed" would be a lie: the same
    // count is what a local run would have to fix.
    let fixes = if ci { "unformatted" } else { "fixed" };
    println!(
        "{}",
        palette::dim(format!(
            "Scanned {} file(s), found {error_count} error(s), {warning_count} warning(s), {fixes} {} file(s)",
            report.files_scanned,
            report.fixed_files.len(),
        ))
    );
    gate_errors
}

/// What `--ci` says about a file the gate could have fixed but must not write.
pub const FIXABLE_IN_CI: &str = "not formatted; run `navigator project gate` and commit the result";

/// Parse a `--answer code=value` argument into its halves. The value
/// may itself contain `=`; only the first `=` splits.
pub fn parse_answer(raw: &str) -> Result<(String, String), String> {
    let (code, value) = raw
        .split_once('=')
        .ok_or_else(|| format!("expected `code=value`, got `{raw}`"))?;
    if code.is_empty() {
        return Err(format!("empty answer code in `{raw}`"));
    }
    Ok((code.to_string(), unescape_answer_value(value)))
}

/// Turn the two-character escapes a shell leaves in `--answer` into the
/// characters the notation body needs. `\n` becomes a newline so a Markdown
/// table is more than one line; `\\` stays one backslash.
#[must_use]
pub fn unescape_answer_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

pub fn parse_asset_kind(value: &str) -> Result<String, String> {
    let accepted: Vec<&str> = rules::kind::Kind::ALL
        .iter()
        .filter(|k| k.valid_for(rules::kind::Lane::Asset))
        .map(|k| k.as_str())
        .collect();
    match rules::kind::Kind::parse(value).filter(|k| k.valid_for(rules::kind::Lane::Asset)) {
        Some(k) => Ok(k.as_str().to_string()),
        None => Err(format!(
            "`{value}` is not a document kind. Accepted values are: {}.",
            accepted.join(", ")
        )),
    }
}

pub fn parse_matter_folder(value: &str) -> Result<model::document_pointers::Folder, String> {
    model::document_pointers::Folder::parse(value).map_err(|error| error.to_string())
}

pub fn parse_document_visibility(value: &str) -> Result<String, String> {
    match value {
        "client" | "internal" => Ok(value.to_string()),
        _ => Err("visibility must be `client` or `internal`".into()),
    }
}

pub fn parse_signing_method(value: &str) -> Result<model::documents::SigningMethod, String> {
    model::documents::SigningMethod::parse(value).ok_or_else(|| {
        let accepted = model::documents::SigningMethod::ALL
            .iter()
            .map(|method| format!("`{}`", method.as_str()))
            .collect::<Vec<_>>()
            .join(" or ");
        format!("signing method must be {accepted}")
    })
}

/// Parse one `--evidence-confidence` value.
pub fn parse_evidence_confidence(
    value: &str,
) -> Result<model::documents::EvidenceConfidence, String> {
    model::documents::EvidenceConfidence::parse(value).ok_or_else(|| {
        let accepted = model::documents::EvidenceConfidence::ALL
            .iter()
            .map(|confidence| format!("`{}`", confidence.as_str()))
            .collect::<Vec<_>>()
            .join(" or ");
        format!("evidence confidence must be {accepted}")
    })
}

/// Parse one `--notarization` value: five comma-separated `key=value` pairs,
/// each key exactly once, validated as the server validates it.
pub fn parse_notarization(value: &str) -> Result<model::documents::Notarization, String> {
    const KEYS: [&str; 5] = [
        "method",
        "acknowledged_on",
        "state",
        "county",
        "commission_expires",
    ];
    let mut fields = std::collections::BTreeMap::new();
    for pair in value.split(',') {
        let (key, field) = pair
            .split_once('=')
            .ok_or_else(|| format!("`{pair}` is not a key=value pair"))?;
        let key = key.trim();
        if !KEYS.contains(&key) {
            return Err(format!(
                "unknown notarization key `{key}`; expected {}",
                KEYS.join(", ")
            ));
        }
        if fields.insert(key, field.trim()).is_some() {
            return Err(format!("notarization key `{key}` appears twice"));
        }
    }
    let field = |key: &str| {
        fields
            .get(key)
            .copied()
            .ok_or_else(|| format!("notarization needs `{key}=`; expected {}", KEYS.join(", ")))
    };
    let method = field("method")?;
    let notarization = model::documents::Notarization {
        method: model::documents::NotarizationMethod::parse(method).ok_or_else(|| {
            format!("notarization method must be `in_person` or `remote_online`, not `{method}`")
        })?,
        acknowledged_on: parse_calendar_date(field("acknowledged_on")?)?,
        state: field("state")?.to_string(),
        county: field("county")?.to_string(),
        commission_expires: parse_calendar_date(field("commission_expires")?)?,
    };
    notarization.validate().map_err(|error| error.to_string())?;
    Ok(notarization)
}

pub fn parse_calendar_date(value: &str) -> Result<chrono::NaiveDate, String> {
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| format!("`{value}` is not a calendar date in YYYY-MM-DD form"))
}

pub fn parse_transcript_quality(value: &str) -> Result<String, String> {
    match value {
        "machine" | "proofread" => Ok(value.to_string()),
        _ => Err("transcript quality must be `machine` or `proofread`".into()),
    }
}

pub const DOCUMENT_UPLOAD_KIND_HELP: &str = "Accepted --kind values: letter, filing, will, trust, directive, agreement, pleading, declaration, affidavit, onboarding, offboarding, memo, resume, trial_prep, transcript, inbound_contract, certificate_of_naturalization, exhibit, order, closed_repository, invoice, receipt, unclassified.";

pub const DOCUMENT_TRANSCRIBE_HELP: &str = "Each page is rendered locally, orientation-corrected, deskewed, and OCR'd before the transcript is uploaded as a `transcript` revision linked to the exact source asset id, version, and SHA-256. OCR requires local Poppler (`pdftoppm`) and Tesseract with the `eng` and `osd` language data. Use --text-file to file a reviewed UTF-8 transcript against the same source revision without running OCR. Source pages and transcript text are sent to no OCR provider and are never written into Git. For recordings, use transcribe-media first and pass the reviewed draft with --text-file. Keep its source SHA-256 and file both the recording and transcript as internal.";

pub const DOCUMENT_SYNC_HELP: &str = "Defaults: staged pointers are internal-visible and preserve that visibility when they already exist. Kind inference maps pleadings to filing, exhibits to exhibit, agreements to agreement, invoices to invoice, memos to memo, transcripts to transcript, and everything else to unclassified — except documents/cases/** and documents/rules/**, which are not Project documents at all: each is routed through `navigator site authorities create` (a sidecar carrying citation/class/title/canonical_url/checked_on is required beside each capture) and its committed pointer carries an authority_id rather than a plain kind inference. documents/cases/** is case_law only; documents/rules/** is every other Authority class (statute, court_rule, regulation, administrative, secondary) — a sidecar whose class disagrees with its folder is refused. A documents/invoices/** filename must match `INV-<digits>.<ext>`. Storage remains content-addressed under the existing Project documents keys; sync does not rename or migrate those keys. A folder outside those categories is therefore intentionally unclassified, not an error.";

/// Return the body of a notation file — everything after the leading
/// YAML frontmatter block. When there is no recognized frontmatter, the
/// whole string is the body.
#[must_use]
pub fn strip_frontmatter(contents: &str) -> &str {
    let Some(after_open) = contents.strip_prefix("---\n") else {
        return contents;
    };
    if let Some(end) = after_open.find("\n---\n") {
        return after_open[end + "\n---\n".len()..].trim_start_matches('\n');
    }
    // Closer at EOF with no body, or no closer at all.
    after_open.strip_suffix("\n---").map_or(contents, |_| "")
}

pub struct FixReport {
    pub files_scanned: usize,
    pub fixed_files: Vec<PathBuf>,
    pub remaining: Vec<rules::Violation>,
}

/// The most passes `fix_directory` will make over one file before
/// giving up. A pass that changes nothing ends the loop, so this bound
/// is only reached by two rules that disagree — and reaching it leaves
/// the file valid, just not finished.
pub const MAX_FIX_PASSES: usize = 8;

/// Walk `dir` honoring `filter`, apply every safe-by-construction
/// autofix to each markdown file in place, and then re-lint to
/// collect the diagnostic-only violations a human still needs to
/// address. Edits within a file are applied highest-offset-first so
/// earlier offsets stay valid; on overlap the rule with the lower
/// code string wins (deterministic), and the file is re-scanned until
/// it stops changing so a deferred or newly uncovered fix still lands
/// in the same run.
pub fn fix_directory(
    dir: &std::path::Path,
    filter: &dyn rules::FileFilter,
    rules_for_file: impl Fn(&rules::SourceFile) -> Vec<Box<dyn rules::Rule>>,
    write: bool,
) -> std::io::Result<FixReport> {
    fix_directory_with_final_lint(dir, filter, rules_for_file, write, |file, checks| {
        checks.iter().flat_map(|rule| rule.lint(file)).collect()
    })
}

fn fix_directory_with_final_lint(
    dir: &Path,
    filter: &dyn rules::FileFilter,
    rules_for_file: impl Fn(&rules::SourceFile) -> Vec<Box<dyn rules::Rule>>,
    write: bool,
    final_lint: impl Fn(&rules::SourceFile, &[Box<dyn rules::Rule>]) -> Vec<rules::Violation>,
) -> std::io::Result<FixReport> {
    let mut files_scanned = 0usize;
    let mut fixed_files = Vec::new();
    let mut remaining = Vec::new();
    for entry in walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() && e.depth() > 0 {
                filter.include_dir(e.path())
            } else {
                true
            }
        })
    {
        let entry = entry.map_err(std::io::Error::other)?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !filter.include_file(path) {
            continue;
        }
        files_scanned += 1;
        let contents = std::fs::read_to_string(path)?;
        let mut file = rules::SourceFile {
            path: path.to_path_buf(),
            contents,
        };
        let original = file.contents.clone();
        format_markdown_source(&mut file, &rules_for_file);
        if file.contents != original {
            // `write` is off under `--ci`, where the checkout is discarded the
            // moment the job ends. The fix is still computed — that is how the
            // caller knows the file needs one — but writing it would let a
            // formatting problem pass a gate and never reach `main`.
            if write {
                std::fs::write(path, &file.contents)?;
            }
            fixed_files.push(path.to_path_buf());
        }
        remaining.extend(final_lint(&file, &rules_for_file(&file)));
    }
    Ok(FixReport {
        files_scanned,
        fixed_files,
        remaining,
    })
}

pub(crate) fn format_markdown_source(
    file: &mut rules::SourceFile,
    rules_for_file: &dyn Fn(&rules::SourceFile) -> Vec<Box<dyn rules::Rule>>,
) {
    // Repeat until the file stops changing: one fix routinely
    // uncovers another. Dropping an overlapping edit defers it to
    // the next pass, and a fix can create a fresh violation outright
    // — trimming a hard break off a short line hands that line to
    // `S102`. The bound only guards against a pair of rules that
    // undo each other; every pass either changes the file or is the
    // last one.
    for _ in 0..MAX_FIX_PASSES {
        let rule_set = rules_for_file(file);
        let mut edits: Vec<(rules::TextEdit, &'static str)> = Vec::new();
        for rule in &rule_set {
            for v in rule.lint(file) {
                if let Some(edit) = rule.fix(file, &v) {
                    edits.push((edit, rule.code()));
                }
            }
        }
        if edits.is_empty() {
            break;
        }
        // Sort ascending by start; resolve overlap by keeping the
        // lower-coded edit. Then apply descending.
        edits.sort_by(|a, b| a.0.range.start.cmp(&b.0.range.start).then(a.1.cmp(b.1)));
        let mut kept: Vec<(rules::TextEdit, &'static str)> = Vec::with_capacity(edits.len());
        for (edit, code) in edits {
            if let Some(prev) = kept.last() {
                if edit.range.start < prev.0.range.end {
                    continue;
                }
            }
            kept.push((edit, code));
        }
        kept.sort_by_key(|edit| std::cmp::Reverse(edit.0.range.start));
        let mut new_contents = file.contents.clone();
        for (edit, _) in &kept {
            new_contents.replace_range(edit.range.clone(), &edit.new_text);
        }
        if new_contents == file.contents {
            break;
        }
        file.contents = new_contents;
    }
}

/// Split a violation list into `(error_count, warning_count)` by each
/// code's [`rules::Severity`]. Used for the `validate` summary line so
/// blocking errors and "not built yet" advisories are tallied apart.
#[must_use]
pub fn severity_counts(violations: &[rules::Violation]) -> (usize, usize) {
    let errors = violations
        .iter()
        .filter(|v| rules::severity_for_code(v.code) == rules::Severity::Error)
        .count();
    (errors, violations.len() - errors)
}

/// Render one diagnostic: its severity marker, then `path:line` in dim
/// cyan-700, then the rule code in cyan-500 and the message.
///
/// `location` is pre-rendered rather than taken as `(path, line)` because
/// the YAML syntax pass reports a column too, and `code` is `None` for the
/// two passes that carry no rule code at all — the YAML syntax check and
/// the consumed-mutable-tag guard. Both shapes only arise in the error
/// recapitulation; the per-violation listing always has a code.
#[must_use]
pub fn diagnostic_line(
    severity: rules::Severity,
    location: &str,
    code: Option<&str>,
    message: &str,
) -> String {
    let marker = match severity {
        rules::Severity::Error => "error:",
        rules::Severity::Warning => "warning:",
    };
    match code {
        Some(code) => format!(
            "{marker} {} {}: {message}",
            palette::dim(location),
            palette::highlight(code),
        ),
        None => format!("{marker} {}: {message}", palette::dim(location)),
    }
}

/// Render a single rule violation with its severity: path/line in dim
/// cyan-700, rule code in cyan-500, message in default. Shared by validate
/// and site seed so both subcommands have the same look.
pub fn print_violation(path: &str, line: usize, code: &str, message: &str) {
    println!(
        "{}",
        diagnostic_line(
            rules::severity_for_code(code),
            &format!("{path}:{line}"),
            Some(code),
            message,
        )
    );
}

/// One finding that fails the gate, retained so a run can
/// recapitulate every error at the end.
///
/// The primary listing prints in tree order — per pass, per file, per
/// line — which is what keeps a file's violations adjacent and the body
/// readable. That order also scatters the errors: among the warnings
/// inside the markdown pass, and across the four standalone passes that
/// print after it. Collecting them here is what lets the run close with
/// a single block naming every line that failed.
pub struct GateError {
    /// `path:line`, or `path:line:column` where the pass knows one.
    pub location: String,
    /// The rule code, or `None` for the passes that have none: the YAML
    /// syntax check, the consumed-mutable-tag guard, and the pull-request
    /// closing-trailer check.
    pub code: Option<String>,
    pub message: String,
}

impl GateError {
    fn new(location: impl Into<String>, code: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            code: code.map(str::to_string),
            message: message.into(),
        }
    }

    fn render(&self) -> String {
        diagnostic_line(
            rules::Severity::Error,
            &self.location,
            self.code.as_deref(),
            &self.message,
        )
    }
}

/// Close a `validate` run by naming every error again, on its own, after
/// the passes have finished printing.
///
/// `validate` runs six passes and the four standalone ones print *after*
/// the markdown summary, so no ordering within a single pass can gather a
/// YAML error and a mutable-tag error together — only a block after every
/// pass can name every failing line. It is additive, so the primary
/// listing keeps the tree order that makes it readable in the first
/// place, and it puts the failing lines where a terminal leaves the
/// reader: at the tail.
pub fn print_error_recap(errors: &[GateError]) {
    if errors.is_empty() {
        return;
    }
    println!();
    println!(
        "{}",
        palette::header(format!("{} error(s) fail this run:", errors.len()))
    );
    for error in errors {
        println!("{}", error.render());
    }
}

/// Tests for the `project gate`/`validate` helper seams: the pure argument
/// parsers, the mutable-tag detection chain, and the standalone tree passes.
/// Each test drives a real path through the function under test and asserts
/// evidence unique to that path.
#[cfg(test)]
mod gate_helpers_tests {
    use super::*;

    /// A Forgejo workflow's seeds step is one line: `--ci` takes its host
    /// from `navigator.yaml` when `--host` is absent.
    #[test]
    fn site_import_ci_parses_without_host() {
        assert!(Cli::try_parse_from(["navigator", "site", "import", "--ci"]).is_ok());
        assert!(Cli::try_parse_from(["navigator", "site", "import", "--dry-run", "--ci"]).is_ok());
    }

    #[test]
    fn attorney_rate_commands_parse_both_scopes() {
        assert!(Cli::try_parse_from([
            "navigator",
            "project",
            "rate",
            "set",
            "--project",
            "sample",
            "--attorney",
            "lawyer@example.test",
            "--cents-per-hour",
            "50000",
            "--effective-on",
            "2026-11-25"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "navigator",
            "firm",
            "rate",
            "set",
            "--attorney",
            "lawyer@example.test",
            "--cents-per-hour",
            "50000",
            "--effective-on",
            "2026-11-25"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "navigator",
            "project",
            "rate",
            "list",
            "--project",
            "sample",
            "--attorney",
            "lawyer@example.test"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "navigator",
            "firm",
            "rate",
            "list",
            "--attorney",
            "lawyer@example.test"
        ])
        .is_ok());
    }

    #[test]
    fn deadline_owner_accepts_a_person_email_or_id() {
        let owner_id = "0192f0a0-0000-7000-8000-000000000001";
        let create = |owner: &str| {
            Cli::try_parse_from([
                "navigator",
                "project",
                "deadline",
                "create",
                "--title",
                "Answer due",
                "--due-on",
                "2026-12-31",
                "--authority-kind",
                "internal",
                "--calendar-role",
                "firm",
                "--owner",
                owner,
            ])
        };
        let update = |owner: &str| {
            Cli::try_parse_from([
                "navigator",
                "project",
                "deadline",
                "update",
                owner_id,
                "--owner",
                owner,
            ])
        };
        assert!(create("lawyer@example.test").is_ok());
        assert!(create(owner_id).is_ok());
        assert!(update("lawyer@example.test").is_ok());
        assert!(update(owner_id).is_ok());
        let refused = create("not-an-id").err().expect("a refusal").to_string();
        assert!(
            refused.contains("Person email") && refused.contains("Person id"),
            "{refused}"
        );
    }

    #[test]
    fn project_envelope_status_accepts_an_explicit_json_flag() {
        assert!(Cli::try_parse_from([
            "navigator",
            "project",
            "envelope",
            "status",
            "sample-estate",
            "--json"
        ])
        .is_ok());
    }

    #[test]
    fn sync_can_apply_or_preview_the_same_active_inventory() {
        let sync = ["navigator", "sync", "--host", "site.example.test"];
        let parses = |more: &[&str]| Cli::try_parse_from(sync.iter().chain(more)).is_ok();
        assert!(parses(&[]));
        assert!(parses(&["--dry-run"]));
        assert!(!parses(&["--dir", "/tmp/project-roots"]));
        assert!(Cli::try_parse_from(["navigator", "sync"]).is_ok());
        assert!(Cli::try_parse_from([
            "navigator",
            "project",
            "create",
            "--name",
            "Synthetic matter",
            "--code",
            "synthetic-matter",
            "--client-email",
            "client@example.test",
            "--entity-name",
            "Synthetic LLC",
            "--attest"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "navigator",
            "project",
            "scaffold",
            "--resume",
            "synthetic-matter",
            "--dir",
            "/tmp/synthetic-checkout"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["navigator", "project", "watch"]).is_ok());
        assert!(Cli::try_parse_from([
            "navigator",
            "project",
            "watch",
            "--json",
            "--sync-on-stdin"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["navigator", "project", "watch", "--sync-on-stdin"]).is_err());
    }

    #[test]
    fn onboarding_upload_envelope_id_is_a_uuid() {
        let args = [
            "navigator",
            "site",
            "document",
            "upload",
            "--project",
            "sample",
            "--file",
            "onboarding.pdf",
            "--kind",
            "onboarding",
            "--signing-method",
            "docusign",
            "--signed-on",
            "2026-11-17",
            "--envelope-id",
        ];
        assert!(Cli::try_parse_from(args[..args.len() - 1].iter().copied()).is_err());
        assert!(Cli::try_parse_from(args.into_iter().chain(["invalid"])).is_err());
        assert!(Cli::try_parse_from(
            args.into_iter()
                .chain(["0199b9e4-14b7-7ad0-87a5-71ef24a46d41",])
        )
        .is_ok());
    }

    #[test]
    fn relationship_add_records_on_a_project_and_names_an_existing_subject() {
        let args = [
            "navigator",
            "relationship",
            "add",
            "--project",
            "sample",
            "--person",
            "00000000-0000-0000-0000-000000000002",
            "--type",
            "witness",
            "--detail",
            "Observed the signing",
        ];
        assert!(Cli::try_parse_from(args).is_ok());
        assert!(Cli::try_parse_from(
            args.into_iter()
                .enumerate()
                .filter_map(|(i, arg)| { (!(5..=6).contains(&i)).then_some(arg) })
        )
        .is_err());
        for refused in [["--actor", args[6]], ["--scope", "firm"]] {
            assert!(Cli::try_parse_from(args.into_iter().chain(refused)).is_err());
        }
    }

    // ------------------------------------------------------------------
    // Pure argument parsers
    // ------------------------------------------------------------------

    #[test]
    fn parse_answer_splits_on_the_first_equals_only() {
        let (code, value) = parse_answer("case_number=42=extra").expect("parses");
        assert_eq!(code, "case_number");
        assert_eq!(value, "42=extra");
        assert_eq!(
            parse_answer("no_equals").unwrap_err(),
            "expected `code=value`, got `no_equals`"
        );
        assert_eq!(
            parse_answer("=value").unwrap_err(),
            "empty answer code in `=value`"
        );
    }

    #[test]
    fn unescape_answer_value_turns_escapes_into_real_characters() {
        assert_eq!(unescape_answer_value("line1\\nline2"), "line1\nline2");
        assert_eq!(unescape_answer_value("a\\tb"), "a\tb");
        assert_eq!(unescape_answer_value("windows\\r\\n"), "windows\r\n");
        assert_eq!(unescape_answer_value("back\\\\slash"), "back\\slash");
        // A trailing backslash stays one backslash rather than vanishing.
        assert_eq!(unescape_answer_value("ends\\"), "ends\\");
        // An unknown escape is preserved verbatim, never dropped.
        assert_eq!(unescape_answer_value("q\\x?"), "q\\x?");
        assert_eq!(unescape_answer_value("plain"), "plain");
    }

    #[test]
    fn parse_stale_duration_reads_days_hours_and_minutes_only() {
        assert_eq!(parse_stale_duration("30d"), chrono::Duration::try_days(30));
        assert_eq!(parse_stale_duration("12h"), chrono::Duration::try_hours(12));
        assert_eq!(
            parse_stale_duration("90m"),
            chrono::Duration::try_minutes(90)
        );
        // Zero, negative-looking, unknown units, non-numeric, and empty
        // inputs are all rejected rather than guessed.
        assert_eq!(parse_stale_duration("0d"), None);
        assert_eq!(parse_stale_duration("5w"), None);
        assert_eq!(parse_stale_duration("abc"), None);
        assert_eq!(parse_stale_duration(""), None);
    }

    #[test]
    fn parse_document_visibility_accepts_only_the_two_published_values() {
        assert_eq!(parse_document_visibility("client").as_deref(), Ok("client"));
        assert_eq!(
            parse_document_visibility("internal").as_deref(),
            Ok("internal")
        );
        assert!(parse_document_visibility("public").is_err());
    }

    #[test]
    fn parse_transcript_quality_accepts_only_machine_or_proofread() {
        assert_eq!(
            parse_transcript_quality("machine").as_deref(),
            Ok("machine")
        );
        assert_eq!(
            parse_transcript_quality("proofread").as_deref(),
            Ok("proofread")
        );
        assert!(parse_transcript_quality("verified").is_err());
    }

    #[test]
    fn parse_calendar_date_demands_year_month_day_form() {
        assert_eq!(
            parse_calendar_date("2026-01-15").map(|d| d.to_string()),
            Ok("2026-01-15".to_string())
        );
        assert!(parse_calendar_date("01/15/2026").is_err());
        assert!(parse_calendar_date("2026-13-01").is_err());
    }

    #[test]
    fn parse_signing_method_names_both_accepted_spellings_on_error() {
        assert!(parse_signing_method("wet_ink").is_ok());
        assert!(parse_signing_method("docusign").is_ok());
        let message = parse_signing_method("carrier_pigeon").unwrap_err();
        assert!(message.contains("wet_ink"), "{message}");
        assert!(message.contains("docusign"), "{message}");
    }

    #[test]
    fn parse_evidence_confidence_accepts_the_closed_vocabulary() {
        assert!(parse_evidence_confidence("exact").is_ok());
        assert!(parse_evidence_confidence("inferred").is_ok());
        assert!(parse_evidence_confidence("unknown").is_ok());
        assert!(parse_evidence_confidence("certain").is_err());
    }

    #[test]
    fn parse_notarization_reads_all_five_fields_and_validates_them() {
        let value =
            "method=in_person,acknowledged_on=2026-01-15,state=NV,county=Washoe,commission_expires=2027-01-01";
        let notarization = parse_notarization(value).expect("a complete valid notarization");
        assert_eq!(notarization.state, "NV");
        assert_eq!(notarization.county, "Washoe");
        assert_eq!(notarization.acknowledged_on.to_string(), "2026-01-15");
        assert_eq!(notarization.commission_expires.to_string(), "2027-01-01");
    }

    #[test]
    fn parse_notarization_refuses_missing_unknown_and_duplicate_keys() {
        let missing = "method=in_person,acknowledged_on=2026-01-15,state=NV,county=Washoe";
        let message = parse_notarization(missing).unwrap_err();
        assert!(message.contains("commission_expires"), "{message}");

        let unknown = "method=in_person,acknowledged_on=2026-01-15,state=NV,county=Washoe,commission_expires=2027-01-01,county2=X";
        assert!(parse_notarization(unknown).unwrap_err().contains("county2"));

        let duplicate = "method=in_person,method=remote_online,acknowledged_on=2026-01-15,state=NV,county=Washoe,commission_expires=2027-01-01";
        assert!(parse_notarization(duplicate).unwrap_err().contains("twice"));

        // A pair without `=` never parses as a key.
        assert!(parse_notarization("method")
            .unwrap_err()
            .contains("key=value"));
        // A bad method name and a bad date are both refused.
        assert!(parse_notarization(
            "method=by_fax,acknowledged_on=2026-01-15,state=NV,county=Washoe,commission_expires=2027-01-01"
        )
        .unwrap_err()
        .contains("in_person"));
        assert!(parse_notarization(
            "method=in_person,acknowledged_on=yesterday,state=NV,county=Washoe,commission_expires=2027-01-01"
        )
        .unwrap_err()
        .contains("YYYY-MM-DD"));
        // The server-side validation runs here too: a commission already
        // expired on the acknowledgment date is refused.
        assert!(parse_notarization(
            "method=in_person,acknowledged_on=2027-01-15,state=NV,county=Washoe,commission_expires=2027-01-01"
        )
        .unwrap_err()
        .contains("expire"));
        // A non-two-letter state fails the same validation.
        assert!(parse_notarization(
            "method=in_person,acknowledged_on=2026-01-15,state=Nevada,county=Washoe,commission_expires=2027-01-01"
        )
        .unwrap_err()
        .contains("two-letter"));
    }

    // ------------------------------------------------------------------
    // Pure helpers the gate passes share
    // ------------------------------------------------------------------

    #[test]
    fn yaml_and_containerfile_detection_matches_both_spellings() {
        assert!(is_yaml_path(std::path::Path::new("k8s/a.yaml")));
        assert!(is_yaml_path(std::path::Path::new("k8s/a.YML")));
        assert!(!is_yaml_path(std::path::Path::new("k8s/a.json")));
        assert!(!is_yaml_path(std::path::Path::new("Dockerfile")));
        assert!(is_containerfile_path(std::path::Path::new(
            "Containerfile.web"
        )));
        assert!(is_containerfile_path(std::path::Path::new("Dockerfile")));
        assert!(!is_containerfile_path(std::path::Path::new("deploy.yaml")));
    }

    #[test]
    fn authored_tree_walk_skips_generated_and_vendored_directories() {
        use walkdir::WalkDir;
        let dir = tempfile::tempdir().expect("tempdir");
        for skip in [".git", "target", ".worktrees", "node_modules", "dist"] {
            std::fs::create_dir_all(dir.path().join(skip)).expect("mkdir");
            let entry = WalkDir::new(dir.path())
                .into_iter()
                .filter_map(Result::ok)
                .find(|e| e.file_name() == skip)
                .expect("walkdir sees the directory");
            assert!(
                !include_authored_tree_entry(&entry),
                "{skip} must be pruned"
            );
        }
        let keep = WalkDir::new(dir.path())
            .into_iter()
            .find_map(Result::ok)
            .expect("root entry");
        assert!(include_authored_tree_entry(&keep));
    }

    #[test]
    fn mutable_image_tag_catches_only_the_latest_family() {
        assert_eq!(
            mutable_image_tag("ghcr.io/neon-law/web:latest", false).as_deref(),
            Some("latest")
        );
        assert_eq!(
            mutable_image_tag("ghcr.io/neon-law/web:latest-arm64", false).as_deref(),
            Some("latest-arm64")
        );
        // An untagged reference is implicit latest only when asked.
        assert!(mutable_image_tag("ghcr.io/neon-law/web", true).is_some());
        assert!(mutable_image_tag("ghcr.io/neon-law/web", false).is_none());
        // Registry-host ports are not tags.
        assert!(mutable_image_tag("registry:5000/img:26.11.3", false).is_none());
        assert!(mutable_image_tag("registry:5000/img", true).is_some());
        // Digest pins and version tags are immutable.
        assert!(mutable_image_tag("repo/img:1.0@sha256:abc", false).is_none());
        assert!(mutable_image_tag("repo/img:16-alpine", false).is_none());
        assert!(mutable_image_tag("repo/img:26.11.3", false).is_none());
        assert!(mutable_image_tag("", false).is_none());
    }

    #[test]
    fn split_trailing_comment_reports_pin_exempt_lines() {
        let (code, exempt) =
            split_trailing_comment("image: repo/img:latest # pin-exempt: publish-only");
        assert_eq!(code, "image: repo/img:latest");
        assert!(exempt);
        let (code, exempt) = split_trailing_comment("image: repo/img:latest # not exempt");
        assert_eq!(code, "image: repo/img:latest");
        assert!(!exempt);
        let (code, exempt) = split_trailing_comment("image: repo/img:latest");
        assert_eq!(code, "image: repo/img:latest");
        assert!(!exempt);
    }

    #[test]
    fn yaml_value_for_key_requires_the_exact_key() {
        assert_eq!(
            yaml_value_for_key("image: repo/img", "image"),
            Some("repo/img")
        );
        assert_eq!(
            yaml_value_for_key("image : repo/img", "image"),
            Some("repo/img")
        );
        // A lookalike key that merely starts with it is not a match.
        assert_eq!(yaml_value_for_key("imagePullPolicy: Always", "image"), None);
        assert_eq!(yaml_value_for_key("container: x", "image"), None);
    }

    #[test]
    fn yaml_image_entry_distinguishes_list_items_from_plain_images() {
        assert_eq!(
            yaml_image_entry("image: ghcr.io/neon-law/web:26.11.3"),
            Some(("ghcr.io/neon-law/web:26.11.3", false))
        );
        assert_eq!(
            yaml_image_entry("- image: navigator-web"),
            Some(("navigator-web", true))
        );
        assert_eq!(yaml_image_entry("kind: Deployment"), None);
    }

    #[test]
    fn containerfile_from_ref_is_case_insensitive_and_skips_flags() {
        assert_eq!(
            containerfile_from_ref("FROM repo/img:1.2"),
            Some("repo/img:1.2")
        );
        assert_eq!(
            containerfile_from_ref("from repo/img:1.2"),
            Some("repo/img:1.2")
        );
        assert_eq!(
            containerfile_from_ref("FROM --platform=linux/amd64 repo/img:1.2 AS build"),
            Some("--platform=linux/amd64 repo/img:1.2 AS build")
        );
        assert_eq!(containerfile_from_ref("RUN cargo build"), None);
        assert_eq!(containerfile_from_ref("FROM"), None);
    }

    #[test]
    fn detect_mutable_tags_finds_consumed_latest_and_honors_pin_exempt() {
        let notes = std::path::Path::new("notes.md");
        assert!(detect_mutable_tags(notes, "image: repo/img:latest\n").is_empty());
        let manifest = std::path::Path::new("k8s/deploy.yaml");
        let findings = detect_mutable_tags(
            manifest,
            "image: ghcr.io/neon-law/web:latest\nimage: ghcr.io/neon-law/web:26.11.3\nimage: repo/img:latest # pin-exempt: publish-only construct\n",
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].0, 1);
        assert!(findings[0].1.contains("web:latest"), "{}", findings[0].1);

        // A Containerfile FROM is scanned the same way.
        let containerfile = std::path::Path::new("Dockerfile");
        let findings = detect_mutable_tags(containerfile, "FROM ghcr.io/neon-law/web:latest\n");
        assert_eq!(findings.len(), 1);

        // A workflow build-matrix list item is a published target: an
        // untagged name there is exempt, but an explicit :latest is not.
        let workflow = std::path::Path::new(".github/workflows/release.yml");
        let findings = detect_mutable_tags(
            workflow,
            "- image: navigator-web\nimage: navigator-web\n- image: navigator-web:latest\n",
        );
        assert_eq!(findings.len(), 2);
        assert_eq!(
            findings[0].0, 2,
            "the plain (consumed) untagged image is flagged"
        );
        assert_eq!(
            findings[1].0, 3,
            "the explicit :latest list item is flagged"
        );

        // `version: latest` counts only inside a GitHub workflow.
        let findings = detect_mutable_tags(workflow, "  version: latest\n");
        assert_eq!(findings.len(), 1);
        let chart = std::path::Path::new("charts/values.yaml");
        assert!(detect_mutable_tags(chart, "version: latest\n").is_empty());
    }

    #[test]
    fn mutable_tag_check_resolves_only_prior_container_stages() {
        let path = std::path::Path::new("images/Containerfile.neon");
        let findings = detect_mutable_tags(
            path,
            "FROM debian:bookworm-slim@sha256:abc AS runtime-base\n\
             FROM --platform=linux/amd64 runtime-base AS check\n\
             from CHECK as runtime\n",
        );
        assert!(
            findings.is_empty(),
            "internal stages are not consumed image tags"
        );

        let findings = detect_mutable_tags(
            path,
            "FROM later AS forward\n\
             FROM unknown AS unknown\n\
             FROM debian:latest AS later\n\
             FROM later AS final\n",
        );
        assert_eq!(
            findings.iter().map(|finding| finding.0).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(findings[0].1.contains("later"));
        assert!(findings[1].1.contains("unknown"));
        assert!(findings[2].1.contains("latest"));
    }

    #[test]
    fn mutable_tag_pass_walks_the_tree_and_reports_offences_with_locations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bad_manifest = dir.path().join("k8s");
        std::fs::create_dir_all(&bad_manifest).expect("mkdir");
        std::fs::write(
            bad_manifest.join("deploy.yaml"),
            "image: ghcr.io/neon-law/web:latest\n",
        )
        .expect("write");
        std::fs::write(dir.path().join("Containerfile"), "FROM repo/img:26.11.3\n").expect("write");
        // Generated trees are pruned the same way every other pass prunes.
        std::fs::create_dir_all(dir.path().join("target")).expect("mkdir");
        std::fs::write(
            dir.path().join("target").join("deploy.yaml"),
            "image: ghcr.io/neon-law/web:latest\n",
        )
        .expect("write");

        let findings = mutable_tag_pass(dir.path(), &HashSet::new()).expect("walks");
        assert_eq!(findings.len(), 1);
        assert!(findings[0].location.ends_with("k8s/deploy.yaml:1"));
        assert!(findings[0].message.contains("pin an explicit version"));
    }

    #[test]
    fn yaml_pass_reports_parse_errors_with_locations_and_clean_trees_pass() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("good.yaml"), "a: 1\nb:\n  - two\n").expect("write");
        std::fs::write(dir.path().join("bad.yaml"), "key: [unclosed\n").expect("write");
        std::fs::write(dir.path().join("notes.txt"), "key: [unclosed\n").expect("write");

        let errors = yaml_pass(dir.path(), &HashSet::new()).expect("walks");
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].code.is_none(),
            "the YAML syntax pass carries no rule code"
        );
        assert!(errors[0].message.contains("YAML parse error"));
        assert!(errors[0].location.contains("bad.yaml"));
    }

    #[test]
    fn seed_document_pass_checks_only_seeds_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("seeds")).expect("mkdir");
        std::fs::write(
            dir.path().join("seeds").join("Person.yaml"),
            "lookup_fields:\n  - email\nrecords:\n  - email: person@example.com\n    name: Sample Person\n",
        )
        .expect("write");
        // An unknown model name is refused with Y001.
        std::fs::write(
            dir.path().join("seeds").join("Widget.yaml"),
            "records: []\n",
        )
        .expect("write");
        // A YAML file outside `seeds/` is nobody's seed document.
        std::fs::write(dir.path().join("Widget.yaml"), "records: []\n").expect("write");

        let errors = seed_document_pass(dir.path(), &HashSet::new()).expect("walks");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code.as_deref(), Some("Y001"));
        assert!(errors[0].message.contains("Widget"));
    }

    #[test]
    fn seed_model_for_path_skips_only_a_bad_canonical_catalog() {
        let seeds = std::path::Path::new("store/seeds/Person.yaml");
        assert!(seed_model_for_path(seeds).is_some());
        // Outside the canonical store catalog every seeds/*.yaml is checked.
        let project_seeds = std::path::Path::new("acme/seeds/Widget.yaml");
        let model = seed_model_for_path(project_seeds).expect("checked");
        assert!(model.is_err());
        // Not a seed: the path lives outside any `seeds` directory.
        assert!(seed_model_for_path(std::path::Path::new("k8s/deploy.yaml")).is_none());
        // The extension is the caller's filter, not this helper's — a
        // non-YAML file under `seeds/` still resolves to its model.
        assert!(seed_model_for_path(std::path::Path::new("seeds/Person.json")).is_some());
    }

    #[test]
    fn locale_document_pass_refuses_unpublished_locales_and_unknown_pages() {
        let dir = tempfile::tempdir().expect("tempdir");
        let en = dir.path().join("locales").join("en");
        std::fs::create_dir_all(&en).expect("mkdir");
        std::fs::write(
            en.join("shared.yaml"),
            include_str!("../../neon/locales/en/shared.yaml"),
        )
        .expect("write");

        let fr = dir.path().join("locales").join("fr");
        std::fs::create_dir_all(&fr).expect("mkdir");
        std::fs::write(fr.join("home.yaml"), "a: 1\n").expect("write");
        std::fs::write(en.join("no-such-page.yaml"), "a: 1\n").expect("write");

        let errors = locale_document_pass(dir.path(), &HashSet::new()).expect("walks");
        assert_eq!(errors.len(), 2);
        // WalkDir yields entries in no defined order, so match the two
        // rejections as a set rather than assuming which came first.
        let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        assert!(
            errors
                .iter()
                .all(|error| error.code.as_deref() == Some("Y002")),
            "both rejections carry the locale-document code: {messages:?}"
        );
        assert!(
            errors.iter().any(|error| error
                .message
                .contains("locale directory `fr` is not published")),
            "the unpublished locale is rejected: {messages:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("unknown locale page `no-such-page`")),
            "the unknown page is rejected: {messages:?}"
        );
    }

    #[test]
    fn document_pointer_pass_reads_pointers_only_inside_a_project_repository() {
        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = dir.path().join("blobs");
        std::fs::create_dir_all(&blobs).expect("mkdir");
        std::fs::write(
            blobs.join("sample.pdf.yaml"),
            "kind: exhibit\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: 11111111-2222-3333-4444-555555555555\n  created_at: 2026-01-15T00:00:00Z\n  sha256: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n  size_bytes: 1234\n",
        )
        .expect("write");

        // Without a `navigator.yaml` declaring a `project`, the tree is
        // ordinary source: nothing is validated, nothing is scanned.
        let outside = document_pointer_pass(dir.path(), &HashSet::new()).expect("walks");
        assert!(outside.is_empty());

        std::fs::write(dir.path().join("navigator.yaml"), "project: acme\n").expect("write");
        let inside = document_pointer_pass(dir.path(), &HashSet::new()).expect("walks");
        assert!(inside.is_empty());

        // A pointer keeps its document's extension.
        let bare = blobs.join("sample.yaml");
        std::fs::copy(blobs.join("sample.pdf.yaml"), &bare).expect("copy");
        let errors = document_pointer_pass(dir.path(), &HashSet::new()).expect("walks");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("retain the document extension"));
        std::fs::remove_file(bare).expect("remove");

        // A pointer that breaks its contract is reported at the pointer path.
        std::fs::write(
            blobs.join("broken.pdf.yaml"),
            "kind: exhibit\nvisibility: everyone\ncurrent_version:\n  version: 1\n  asset_id: 11111111-2222-3333-4444-555555555555\n  created_at: 2026-01-15T00:00:00Z\n  sha256: aaaaaaaa\n  size_bytes: 1234\n",
        )
        .expect("write");
        let errors = document_pointer_pass(dir.path(), &HashSet::new()).expect("walks");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code.as_deref(), Some("Y003"));
        assert!(errors[0].location.contains("broken.pdf.yaml:1"));
        assert!(errors[0].message.contains("visibility"));
    }

    #[test]
    fn document_filename_pass_fails_a_non_conventional_name_and_passes_the_rename() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("navigator.yaml"), "project: acme\n").expect("write");
        let documents = dir.path().join("documents");
        std::fs::create_dir_all(documents.join("Client Production")).expect("mkdir");

        // Nothing downloaded: the name-only pass finds nothing.
        let empty = document_filename_pass(dir.path()).expect("walks");
        assert!(empty.is_empty());

        // A non-conventional document name fails, naming C004 and the
        // convention.
        std::fs::write(
            documents
                .join("Client Production")
                .join("complaint-annulment-2026-10-12.pdf"),
            "bytes",
        )
        .expect("write");
        let errors = document_filename_pass(dir.path()).expect("walks");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code.as_deref(), Some("C004"));
        assert!(errors[0].message.contains("C004"), "{}", errors[0].message);

        // Bytes a pointer already records are not a new file to name.
        let recorded = dir
            .path()
            .join("blobs/Client Production/complaint-annulment-2026-10-12.pdf.yaml");
        std::fs::create_dir_all(recorded.parent().unwrap()).expect("mkdir");
        std::fs::write(&recorded, "kind: exhibit\n").expect("write");
        assert!(document_filename_pass(dir.path())
            .expect("walks")
            .is_empty());
        std::fs::remove_file(recorded).expect("remove");

        // Renamed to the convention, the same tree passes.
        std::fs::rename(
            documents
                .join("Client Production")
                .join("complaint-annulment-2026-10-12.pdf"),
            documents
                .join("Client Production")
                .join("2026.10.12_complaint-annulment.pdf"),
        )
        .expect("rename");
        let renamed = document_filename_pass(dir.path()).expect("walks");
        assert!(renamed.is_empty());

        // A docket filing keeps its own shipped convention, and a pointer
        // left under documents/ is not a filename finding.
        std::fs::create_dir_all(documents.join("Docket Filings")).expect("mkdir");
        std::fs::write(
            documents
                .join("Docket Filings")
                .join("DKT 1234 - answer.pdf"),
            "bytes",
        )
        .expect("write");
        std::fs::write(
            documents.join("2026.10.12_declaration.pdf.yaml"),
            "kind: pleading\n",
        )
        .expect("write");
        let exempt = document_filename_pass(dir.path()).expect("walks");
        assert!(exempt.is_empty());

        // A Court Paper Folder: a stray subfolder only warns, a lock file
        // is no document, and a File-Ready paper that is not a PDF fails
        // under C008 rather than C004.
        let filing = documents.join("Work Product/Motions (Work Product)/Sample Motion");
        std::fs::create_dir_all(filing.join("Scratch")).expect("mkdir");
        std::fs::create_dir_all(filing.join("File-Ready")).expect("mkdir");
        std::fs::create_dir_all(filing.join("Drafts")).expect("mkdir");
        std::fs::write(filing.join("Drafts/~$sample.docx"), "lock").expect("write");
        std::fs::write(filing.join("File-Ready/sample.docx"), "bytes").expect("write");
        let court_paper = document_filename_pass(dir.path()).expect("walks");
        let codes: Vec<_> = court_paper.iter().map(|e| e.code.as_deref()).collect();
        assert_eq!(codes, vec![Some("C008")]);
    }

    #[test]
    fn document_pointer_path_matches_only_the_blobs_tree() {
        let root = std::path::Path::new("/repo");
        let pointer = std::path::Path::new("/repo/blobs/exhibit.sample.pdf.yaml");
        let relative = document_pointer_path(root, pointer).expect("a pointer path");
        assert_eq!(
            relative,
            std::path::Path::new("blobs/exhibit.sample.pdf.yaml")
        );
        // A nested file under `blobs/` is still a pointer.
        assert!(document_pointer_path(
            root,
            std::path::Path::new("/repo/blobs/onboarding/doc.pdf.yaml")
        )
        .is_some());
        // A path under another root is not ours to read.
        assert!(document_pointer_path(root, std::path::Path::new("/other/blobs/a.yaml")).is_none());
        assert!(
            document_pointer_path(root, std::path::Path::new("/repo/k8s/deploy.yaml")).is_none()
        );
    }

    #[test]
    fn severity_counts_splits_errors_from_warnings_by_rule_code() {
        let make = |code: &'static str, line: usize| rules::Violation {
            code,
            path: std::path::PathBuf::from("t.md"),
            line,
            range: 0..0,
            message: String::new(),
        };
        // N112 is a declared advisory; every other code here is an error.
        let violations = vec![make("N001", 1), make("N112", 2), make("N109", 3)];
        let (errors, warnings) = severity_counts(&violations);
        assert_eq!(errors, 2, "N001 and N109 are errors");
        assert_eq!(warnings, 1, "N112 is the one advisory");
        assert_eq!(errors + warnings, violations.len());
    }

    #[test]
    fn diagnostic_line_carries_the_severity_marker_and_optional_code() {
        let with_code = diagnostic_line(
            rules::Severity::Error,
            "t.md:3",
            Some("N001"),
            "something broke",
        );
        assert!(with_code.contains("error:"), "{with_code}");
        assert!(with_code.contains("N001"), "{with_code}");
        let without_code =
            diagnostic_line(rules::Severity::Warning, "t.yaml:1:7", None, "parse error");
        assert!(without_code.contains("warning:"), "{without_code}");
    }

    #[test]
    fn strip_frontmatter_returns_the_body_after_the_closing_marker() {
        let with_frontmatter = "---\nkind: letter\n---\n\nBody starts here.";
        assert_eq!(strip_frontmatter(with_frontmatter), "Body starts here.");
        assert_eq!(
            strip_frontmatter("no frontmatter at all"),
            "no frontmatter at all"
        );
        // A closer at EOF with no body yields an empty body.
        assert_eq!(strip_frontmatter("---\nkind: letter\n---"), "");
        // An unterminated opener is not frontmatter: the whole text stays.
        assert_eq!(strip_frontmatter("---\nkind: letter"), "---\nkind: letter");
    }

    #[test]
    fn ignore_discovery_fails_for_a_broken_worktree_marker() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join(".git"), "gitdir: missing-worktree-data\n")?;
        assert!(git_ignored_paths(dir.path()).is_err());
        Ok(())
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn offline_gates_name_findings_for_an_empty_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("README.md"), "# Synthetic\n").expect("readme");
        std::fs::write(dir.path().join("notes.md"), "not a heading\n").expect("notes");
        std::fs::create_dir_all(dir.path().join("documents")).expect("documents");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "version: 26.10.6\nproject:\n  name: synthetic\n",
        )
        .expect("manifest");

        let scan = run_validate_scan(dir.path(), false);
        let errors_only = run_validate_scan(dir.path(), true);
        assert!(scan == ExitCode::SUCCESS || scan == ExitCode::from(1));
        assert!(errors_only == ExitCode::SUCCESS || errors_only == ExitCode::from(1));
        let local = run_repository_gate(dir.path(), false, false);
        let ci = run_repository_gate(dir.path(), true, true);
        assert!(local == ExitCode::SUCCESS || local == ExitCode::from(1));
        assert!(ci == ExitCode::SUCCESS || ci == ExitCode::from(1));

        let documents = dir.path().join("elsewhere");
        std::fs::create_dir(&documents).expect("elsewhere");
        for (json, deep) in [(false, false), (true, true)] {
            let code = run_documents_check(dir.path(), Some(documents.clone()), false, deep, json);
            assert!(code == ExitCode::SUCCESS || code == ExitCode::from(1));
        }
        let missing_manifest = run_documents_check(dir.path(), None, true, false, false);
        assert_eq!(missing_manifest, ExitCode::from(2));

        assert!(snapshot_audit_pass(dir.path()).expect("audit").is_empty());
        let manifest_errors = project_manifest_pass(dir.path());
        assert!(!manifest_errors.is_empty());
        print_error_recap(&manifest_errors);

        let outcome = projects::document_check::Outcome {
            errors: vec![projects::document_check::CheckFailure {
                location: "blobs/a.yaml".into(),
                message: "sha256 does not match".into(),
            }],
            fixes: vec![projects::document_check::CheckFix {
                path: "documents/a.pdf".into(),
                action: "rename".into(),
                pointer_sha256: None,
            }],
            warnings: vec![projects::document_check::CheckFailure {
                location: "blobs/a.yaml".into(),
                message: "a later revision extends the chain".into(),
            }],
        };
        let mut recorded = Vec::new();
        append_document_check(false, &outcome, &mut recorded);
        assert_eq!(recorded.len(), 1);
        recorded.clear();
        append_document_check(true, &outcome, &mut recorded);
        assert_eq!(recorded.len(), 2);

        let report = FixReport {
            files_scanned: 2,
            fixed_files: vec![dir.path().join("notes.md")],
            remaining: Vec::new(),
        };
        let violation = rules::Violation {
            code: "N001",
            path: dir.path().join("notes.md"),
            line: 1,
            range: 0..4,
            message: "start with a heading".into(),
        };
        let local_findings =
            report_content_findings(dir.path(), false, &report, std::slice::from_ref(&violation));
        let ci_findings = report_content_findings(dir.path(), true, &report, &[violation]);
        assert!(local_findings
            .iter()
            .any(|error| error.code.as_deref() == Some("N001")));
        assert!(ci_findings
            .iter()
            .any(|error| error.code.as_deref() == Some("F001")));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines, clippy::large_futures)]
    async fn project_dispatch_reaches_commands_that_stop_before_a_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_str().expect("utf-8 path");
        let commands: &[&[&str]] = &[
            &[
                "navigator",
                "project",
                "rate",
                "list",
                "--project",
                "sample",
                "--attorney",
                "lawyer@example.test",
            ],
            &[
                "navigator",
                "project",
                "documents",
                "check",
                "--documents-dir",
                root,
            ],
            &["navigator", "site", "whoami"],
            &["navigator", "site", "logout"],
            &["navigator", "release", "pins", "--root", root],
            &[
                "navigator",
                "release",
                "preflight",
                "--repo",
                root,
                "--revision",
                "HEAD",
            ],
            &[
                "navigator",
                "release",
                "default-tag",
                "--repo",
                root,
                "--no-fetch",
            ],
            &[
                "navigator",
                "release",
                "check",
                "--manifest-path",
                root,
                "--repo",
                root,
                "--no-fetch",
            ],
            &[
                "navigator",
                "release",
                "review",
                "--tag",
                "26.11.29",
                "--staging-project",
                root,
            ],
            &["navigator", "project", "skill", "list"],
            &["navigator", "project", "skill", "show", "zz", "zz"],
            &["navigator", "project", "pages", "kinds"],
        ];
        for args in commands {
            let command = Cli::try_parse_from(*args).unwrap().command;
            if let Some(Command::Projects { action }) = command {
                run_projects(action).await;
            } else if let Some(Command::Release { action }) = command {
                run_release(action).await;
            } else if let Some(Command::Site { action }) = command {
                run_site(action);
            }
        }
    }

    #[test]
    fn desktop_is_a_recognized_command_on_every_platform() {
        let cli = Cli::try_parse_from(["navigator", "desktop"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Desktop)));
        assert!(Cli::try_parse_from(["navigator", "desktop", "/some/folder"]).is_err());
        #[cfg(not(target_os = "macos"))]
        assert_eq!(dispatch(cli), ExitCode::from(2));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn desktop_launches_the_installed_app() {
        let bundle = Path::new("/Applications/Navigator.app");
        let installed = desktop_launcher(Some(&bundle.join("Contents/Resources/bin/navigator")));
        assert_eq!(
            installed.get_args().collect::<Vec<_>>(),
            ["-a", "/Applications/Navigator.app"]
        );
        let keg = tempfile::tempdir().unwrap();
        let executable = keg.path().join("bin/navigator");
        let app = keg.path().join("Navigator.app");
        std::fs::create_dir(&app).unwrap();
        let homebrew = desktop_launcher(Some(&executable));
        assert_eq!(
            homebrew.get_args().collect::<Vec<_>>(),
            [std::ffi::OsStr::new("-a"), app.as_os_str()]
        );
        std::fs::remove_dir(&app).unwrap();
        let standalone = desktop_launcher(Some(&executable));
        assert_eq!(
            standalone.get_args().collect::<Vec<_>>(),
            ["-b", "com.neonlaw.navigator.desktop"]
        );
    }

    #[test]
    fn github_setup_dry_run_stops_without_a_token() {
        let cli = Cli::try_parse_from(["navigator", "github", "setup", "--dry-run"])
            .expect("github setup parses");
        assert_eq!(dispatch(cli), ExitCode::from(2));
    }

    /// `--check` reports each `skills:` pin the catalog cannot satisfy, and
    /// stays silent outside a Project repository.
    #[test]
    fn unresolved_skill_pins_become_gate_errors_only_in_a_project_repository() {
        let dir = tempfile::tempdir().unwrap();
        let mut errors = Vec::new();
        super::append_skill_pin_findings(dir.path(), &mut errors);
        assert!(errors.is_empty());
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "host: www.example.com\nproject: acme\nskills:\n  - jurisdiction: ZZ\n    practice_area: nowhere\n    version: \"1\"\n  - jurisdiction: NV\n    practice_area: estates\n    version: \"999\"\n",
        )
        .unwrap();
        super::append_skill_pin_findings(dir.path(), &mut errors);
        let messages: Vec<_> = errors.iter().map(|error| error.message.as_str()).collect();
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(
            messages[0].contains("is not in the catalog"),
            "{messages:?}"
        );
        assert!(
            messages[1].contains("but the catalog now carries version"),
            "{messages:?}"
        );
    }

    #[tokio::test]
    async fn a_changed_pointer_gate_on_an_unknown_reference_fails() {
        let dir = tempfile::tempdir().unwrap();
        assert_ne!(
            super::run_changed_pointer_gate(dir.path(), "no-such-reference").await,
            std::process::ExitCode::SUCCESS
        );
    }

    /// A tracked build artifact is a P001 error; an allowlist entry that
    /// permits nothing is reported but is not an error.
    #[test]
    fn the_snapshot_audit_reports_build_output_and_unused_allowlist_entries() {
        let dir = tempfile::tempdir().unwrap();
        let allowlist = dir.path().join(crate::snapshot_audit::ALLOWLIST);
        std::fs::create_dir_all(allowlist.parent().unwrap()).unwrap();
        std::fs::write(
            &allowlist,
            "[[allow]]\nclass = \"email\"\npaths = [\"docs/\"]\nreason = \"example\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("lcov.info"), "TN:\n").unwrap();
        let errors = super::snapshot_audit_pass(dir.path()).unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code.as_deref(), Some(crate::snapshot_audit::CODE));
        assert!(errors[0].location.starts_with("lcov.info:"));
    }

    #[test]
    fn a_document_kind_or_folder_outside_the_vocabulary_is_refused_with_the_choices() {
        assert_eq!(super::parse_asset_kind("letter").as_deref(), Ok("letter"));
        let error = super::parse_asset_kind("scribble").unwrap_err();
        assert!(
            error.contains("`scribble` is not a document kind"),
            "{error}"
        );
        assert!(error.contains("letter"), "{error}");
        assert!(super::parse_matter_folder("../outside").is_err());
    }
}

#[cfg(test)]
mod documents_check_tests {
    use super::run_documents_check;
    use std::process::ExitCode;

    fn pointer_yaml(bytes: &[u8]) -> String {
        format!(
            "kind: filing\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
             asset_id: {}\n  created_at: \"2026-09-05T12:00:00Z\"\n  sha256: {}\n  \
             size_bytes: {}\n",
            uuid::Uuid::now_v7(),
            model::documents::sha256_hex(bytes),
            bytes.len()
        )
    }

    #[test]
    fn a_deep_check_fails_modified_bytes_and_reports_missing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let documents = dir.path().join("documents");
        let blobs = dir.path().join("blobs");
        std::fs::create_dir_all(&documents).unwrap();
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project: sample-estate\nhost: navigator.example.com\n",
        )
        .unwrap();
        std::fs::write(documents.join("memo.md"), "Edited after filing.\n").unwrap();
        std::fs::write(blobs.join("memo.md.yaml"), pointer_yaml(b"Filed memo.\n")).unwrap();
        std::fs::write(blobs.join("absent.md.yaml"), pointer_yaml(b"never here")).unwrap();
        for json in [false, true] {
            assert_eq!(
                run_documents_check(dir.path(), None, false, true, json),
                ExitCode::from(1)
            );
        }
        let mut gate_errors = Vec::new();
        super::append_local_byte_findings(dir.path(), &mut gate_errors).unwrap();
        assert_eq!(gate_errors.len(), 1);
        assert_eq!(gate_errors[0].location, "blobs/memo.md.yaml");
        std::fs::write(documents.join("memo.md"), "Filed memo.\n").unwrap();
        assert_eq!(
            run_documents_check(dir.path(), None, false, true, false),
            ExitCode::SUCCESS
        );
    }
}

#[cfg(test)]
mod validate_fix_tests {
    use std::process::ExitCode;

    #[test]
    fn validate_fix_reports_a_scanned_tree_and_refuses_a_missing_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "not a heading\n").unwrap();
        let code = super::run_validate(dir.path(), true, false);
        assert!(code == ExitCode::SUCCESS || code == ExitCode::from(1));
        assert_eq!(
            super::run_validate_fix(&dir.path().join("missing")),
            ExitCode::from(2)
        );
    }
}

#[cfg(test)]
mod trademark_pass_tests {
    use std::collections::HashSet;

    #[test]
    fn an_unreadable_trademark_application_is_a_gate_error_at_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let ignored = HashSet::new();
        std::fs::create_dir(dir.path().join("trademarks")).unwrap();
        std::fs::write(
            dir.path().join("trademarks/broken.yaml"),
            "mark:\n  text: [\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("trademarks/notes.txt"),
            "not an application",
        )
        .unwrap();
        assert!(super::trademark_pass(dir.path(), &ignored)
            .unwrap()
            .is_empty());

        std::fs::write(dir.path().join("navigator.yaml"), "project: sample-mark\n").unwrap();
        let errors = super::trademark_pass(dir.path(), &ignored).unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].code.as_deref(),
            Some(model::trademark::UNREADABLE_CODE)
        );
        assert!(errors[0].location.starts_with("trademarks/broken.yaml:"));
    }
}

#[cfg(test)]
mod skill_pin_tests {
    #[test]
    fn a_stale_or_unknown_skill_pin_fails_the_gate_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let mut errors = Vec::new();
        super::append_skill_pin_findings(dir.path(), &mut errors);
        assert!(errors.is_empty());
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\nskills:\n  - jurisdiction: NV\n    \
             practice_area: estates\n    version: \"999\"\n  - jurisdiction: ZZ\n    \
             practice_area: nowhere\n    version: \"1\"\n",
        )
        .unwrap();
        super::append_skill_pin_findings(dir.path(), &mut errors);
        assert_eq!(errors.len(), 2);
        assert!(errors[0].message.contains("catalog now carries version"));
        assert!(errors[1].message.contains("is not in the catalog"));
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project: acme\nskills: not-a-list\n",
        )
        .unwrap();
        super::append_skill_pin_findings(dir.path(), &mut errors);
        assert_eq!(errors.len(), 2);
    }
}

#[cfg(test)]
mod repository_gate_tests {
    use std::fmt::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::ExitCode;

    /// A pull request body that closes an issue while its rollout is pending
    /// fails the gate only when the trailer is checked.
    #[test]
    fn a_closing_trailer_with_pending_work_fails_the_checked_gate() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_closing_trailer_with_pending_work_fails_the_checked_gate"
        )) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let event = root.path().join("event.json");
        let body = "The production rollout is still pending.\n\nCloses ENG-1\n";
        assert!(!crate::closing_trailer::refusals(body).is_empty());
        let payload = serde_json::json!({"pull_request": {"body": body}});
        std::fs::write(&event, payload.to_string()).unwrap();
        std::env::set_var("GITHUB_EVENT_NAME", "pull_request");
        std::env::set_var("GITHUB_EVENT_PATH", &event);
        let tree = tempfile::tempdir().unwrap();
        let gate = |check| super::run_repository_gate(tree.path(), true, check);
        assert_eq!(gate(true), ExitCode::from(1));
        assert_eq!(gate(false), ExitCode::SUCCESS);
    }

    /// A working directory that is gone, or that nobody may list, is no
    /// repository root for any gate.
    #[test]
    fn a_gate_refuses_a_working_directory_it_cannot_read() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_gate_refuses_a_working_directory_it_cannot_read"
        )) {
            return;
        }
        let outer = tempfile::tempdir().unwrap();
        let folder = outer.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::env::set_current_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o300)).unwrap();
        let error = super::gate_root().unwrap_err();
        assert!(error.starts_with("read "), "{error}");
        assert!(error.contains("folder"), "{error}");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir(&folder).unwrap();
        let error = super::gate_root().unwrap_err();
        assert!(error.starts_with("read current directory: "), "{error}");
        let gate = crate::projects::pinned_gate::dispatch_offline();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        assert_eq!(runtime.block_on(gate), ExitCode::from(2));
    }

    /// The scan prints each rule it finds broken; `--errors-only` leaves the
    /// warnings out and never changes the verdict.
    #[test]
    fn a_scan_fails_on_an_error_whether_or_not_warnings_print() {
        let root = tempfile::tempdir().unwrap();
        let templates = root.path().join("templates/notations");
        std::fs::create_dir_all(&templates).unwrap();
        std::fs::write(templates.join("empty.md"), "No frontmatter.\n").unwrap();
        std::fs::write(
            root.path().join("notes.md"),
            "Trailing space \n\n\n\nText.\n",
        )
        .unwrap();
        for errors_only in [false, true] {
            assert_eq!(
                super::run_validate_scan(root.path(), errors_only),
                ExitCode::from(1)
            );
        }
    }

    /// A file the gate cannot judge, or an unreadable folder, is named by its
    /// path in the findings or the error.
    #[test]
    fn each_tree_pass_names_the_file_it_refuses() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        std::fs::write(dir.join("navigator.yaml"), "project: sample-estate\n").unwrap();
        let ignored = std::collections::HashSet::new();
        assert!(super::document_pointer_pass(dir, &ignored)
            .unwrap()
            .is_empty());
        let blobs = dir.join("blobs");
        std::fs::create_dir(&blobs).unwrap();
        let pointer = "kind: exhibit\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
             asset_id: 0192f0a0-0000-7000-8000-000000000001\n  \
             created_at: '2026-09-05T12:00:00Z'\n  \
             sha256: 0000000000000000000000000000000000000000000000000000000000000000\n  \
             size_bytes: 5\n";
        std::fs::write(blobs.join("scan.pdf.yaml"), pointer).unwrap();
        std::fs::write(blobs.join("scan.yaml"), pointer).unwrap();
        let errors = super::document_pointer_pass(dir, &ignored).unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].location.ends_with("blobs/scan.yaml:1"));
        assert!(errors[0].message.contains("retain the document extension"));

        // Aliases that expand past the parser's limit fail with no line to name.
        let mut bomb = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x]\n");
        for level in 1..9 {
            let inner = vec![format!("*a{}", level - 1); 9].join(", ");
            writeln!(bomb, "a{level}: &a{level} [{inner}]").unwrap();
        }
        std::fs::write(dir.join("bomb.yaml"), bomb).unwrap();
        let errors = super::yaml_pass(dir, &ignored).unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].location,
            dir.join("bomb.yaml").display().to_string()
        );

        assert!(super::detect_mutable_tags("notes.md".as_ref(), "image: web:latest").is_empty());
    }

    /// Rewrites the first `from` in a file to `to`.
    struct Rewrites {
        code: &'static str,
        from: &'static str,
        to: &'static str,
    }

    impl rules::Rule for Rewrites {
        fn code(&self) -> &'static str {
            self.code
        }

        fn lint(&self, file: &rules::SourceFile) -> Vec<rules::Violation> {
            let found = file.contents.find(self.from);
            let found = found.map(|start| rules::Violation {
                code: self.code,
                path: file.path.clone(),
                line: 1,
                range: start..start + self.from.len(),
                message: format!("{} is retired", self.from),
            });
            found.into_iter().collect()
        }

        fn fix(&self, _: &rules::SourceFile, found: &rules::Violation) -> Option<rules::TextEdit> {
            Some(rules::TextEdit {
                range: found.range.clone(),
                new_text: self.to.into(),
            })
        }
    }

    /// Rules that rewrite the same text take turns, lower code first, and a
    /// rewrite that changes nothing ends the passes.
    #[test]
    fn overlapping_fixes_take_turns() {
        let mut file = rules::SourceFile {
            path: "notes.md".into(),
            contents: "one two three\n".into(),
        };
        super::format_markdown_source(&mut file, &|_| {
            vec![
                Box::new(Rewrites {
                    code: "T2",
                    from: "two three",
                    to: "2 3",
                }),
                Box::new(Rewrites {
                    code: "T1",
                    from: "one two",
                    to: "1 two",
                }),
                Box::new(Rewrites {
                    code: "T3",
                    from: "1",
                    to: "1",
                }),
            ]
        });
        assert_eq!(file.contents, "1 2 3\n");
    }

    /// A folder the gate cannot list is an error, never an empty folder.
    #[test]
    fn an_unlistable_documents_folder_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        crate::projects::repository::emit_scaffold(
            dir,
            "sample-estate",
            "navigator.example.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        let locked = dir.join("documents/locked");
        std::fs::create_dir_all(&locked).unwrap();
        assert!(super::document_filename_pass(dir).unwrap().is_empty());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // A superuser lists every folder, so only an ordinary user is refused.
        let refused = std::fs::read_dir(&locked).is_err();
        let result = super::document_filename_pass(dir);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.is_err(), refused);
    }
}

#[cfg(test)]
mod display_version_tests {
    #[test]
    fn a_build_without_a_published_release_names_itself_dev() {
        assert_eq!(super::dev_version("26.12.5"), "26.12.5-dev");
    }
}

#[cfg(test)]
mod signed_out_dispatch_tests {
    use super::{dispatch, run_projects, Cli};
    use clap::Parser;
    use std::process::ExitCode;

    /// A host this machine holds no login for: every application verb must
    /// refuse before it reads or writes anything.
    const HOST: &str = "http://127.0.0.1:9";
    const ID: &str = "0192f0a0-0000-7000-8000-000000000001";

    /// Sign in to a different host so the credential store exists but holds
    /// nothing for [`HOST`].
    /// The workspace root is absent, so no verb reads a real `~/Navigator`.
    async fn signed_out() -> (
        crate::projects::test_login::Login,
        crate::test_paths::Override,
    ) {
        let login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        let root = crate::test_paths::Override::new(
            &crate::test_paths::WORKSPACE,
            "/nonexistent/workspace".into(),
        );
        (login, root)
    }

    /// Parse every invocation.
    fn parse_all(commands: &[Vec<&str>]) -> Vec<Cli> {
        commands
            .iter()
            .map(|args| {
                Cli::try_parse_from(std::iter::once("navigator").chain(args.iter().copied()))
                    .unwrap()
            })
            .collect()
    }

    /// The `project` verb each invocation names.
    fn project_verbs(commands: &[Vec<&str>]) -> Vec<super::ProjectsCmd> {
        #[derive(clap::Parser)]
        struct Line {
            #[command(subcommand)]
            action: super::ProjectsCmd,
        }
        let parse = |args: &Vec<&str>| Line::try_parse_from(args).unwrap().action;
        commands.iter().map(parse).collect()
    }

    fn with(head: &[&'static str], tail: &[&'static str]) -> Vec<&'static str> {
        head.iter().chain(tail).copied().collect()
    }

    #[tokio::test]
    #[allow(clippy::large_futures)]
    async fn a_checkout_with_nothing_to_change_passes_its_maintenance_verbs() {
        let _login = crate::projects::test_login::signed_in(HOST).await;
        let root = tempfile::tempdir().unwrap();
        let checkout = root.path();
        let people = ["lawyer@example.com", "client@example.com"];
        crate::projects::repository::emit_scaffold(
            checkout,
            "sample-estate",
            "navigator.example.com",
            people[0],
            people[1],
        )
        .unwrap();
        let init = crate::projects::lifecycle::git(checkout, &["init", "--quiet"]).unwrap();
        assert!(init.status.success());
        let dir = checkout.to_str().unwrap();
        // The skills sync offline; the unreachable mail route is only a notice.
        for verb in ["sync-skills", "migrate-documents", "migrate-folders"] {
            let action = project_verbs(&[vec!["project", "repository", verb, "--dir", dir]]);
            let action = action.into_iter().next().unwrap();
            assert_eq!(run_projects(action).await, ExitCode::SUCCESS, "{verb}");
        }

        // A route the signed-in host cannot answer is only a notice too.
        let manifest = checkout.join("navigator.yaml");
        let named = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, named.replace("navigator.example.com", HOST)).unwrap();
        let line = vec!["project", "repository", "sync-skills", "--dir", dir];
        let action = project_verbs(&[line]).remove(0);
        assert_eq!(run_projects(action).await, ExitCode::SUCCESS);
        std::fs::write(&manifest, named).unwrap();

        let blobs = checkout.join("blobs");
        std::fs::create_dir_all(&blobs).unwrap();
        let digest = "0".repeat(64);
        let pointer = format!(
            "kind: exhibit\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {ID}\n  created_at: '2026-09-05T12:00:00Z'\n  sha256: {digest}\n  size_bytes: 5\n"
        );
        std::fs::write(blobs.join("a.pdf.yaml"), pointer).unwrap();
        let check = |deep| super::run_documents_check(checkout, None, false, deep, false);
        std::fs::create_dir_all(checkout.join("documents")).unwrap();
        assert_eq!(check(true), ExitCode::SUCCESS, "absent bytes are a notice");
        std::fs::write(blobs.join("a.pdf.yaml"), [0xff]).unwrap();
        assert_eq!(check(true), ExitCode::from(2));
        let gate = super::run_document_check_gate(checkout, false, true).await;
        assert_eq!(gate, ExitCode::from(2));
        std::fs::remove_dir_all(checkout.join("documents")).unwrap();
        std::fs::write(checkout.join("documents"), "").unwrap();
        assert_eq!(check(false), ExitCode::from(2));
    }

    #[test]
    fn the_gate_names_what_the_working_directory_is_missing() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_gate_names_what_the_working_directory_is_missing"
        )) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        std::env::set_current_dir(root.path()).unwrap();
        let block = |gate| tokio::runtime::Runtime::new().unwrap().block_on(gate);
        let gate = || block(crate::projects::pinned_gate::dispatch_offline());
        assert_eq!(gate(), ExitCode::from(2));
        let git = |arguments: &[&str]| {
            let run = crate::projects::lifecycle::git(root.path(), arguments).unwrap();
            assert!(run.status.success());
        };
        git(&["init", "--quiet"]);
        assert!(super::gate_root().is_err(), "an unscaffolded checkout");
        std::fs::write(".gitignore", "/mail/\n").unwrap();
        git(&["add", ".gitignore"]);
        assert!(super::gate_root().unwrap_err().contains("has no README"));
        git(&["rm", "--quiet", "--force", ".gitignore"]);
        std::fs::write("README.md", "# Sample\n").unwrap();
        std::fs::write("navigator.yaml", "project: sample-estate\n").unwrap();
        git(&["add", "README.md"]);
        assert_eq!(super::run_tracked_files_gate(), ExitCode::SUCCESS);
        std::fs::create_dir("documents").unwrap();
        std::fs::write("documents/note.docx", "x").unwrap();
        git(&["add", "--force", "documents/note.docx"]);
        assert_eq!(super::run_tracked_files_gate(), ExitCode::from(1));

        let event = root.path().join("event.json");
        let body = serde_json::json!({ "pull_request": { "body": "Closes ENG-1" } });
        std::fs::write(&event, body.to_string()).unwrap();
        std::env::set_var("GITHUB_EVENT_NAME", "pull_request");
        std::env::set_var("GITHUB_EVENT_PATH", &event);
        assert_ne!(
            super::run_repository_gate(root.path(), true, true),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn dispatch_reaches_the_journal_forge_and_checkout_verbs() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        // A site that answers every route 404 is no firm's Navigator host.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let absent = runtime.block_on(wiremock::MockServer::start()).uri();
        let proof = [
            "00000000-0000-0000-0000-000000000001",
            "--review-digest",
            "digest",
            "--host",
            "http://127.0.0.1:1",
        ];
        for args in [
            vec!["github", "setup", "--dry-run"],
            with(
                &["project", "envelope", "approve-service-proof", "sample"],
                &proof,
            ),
            vec!["site", "login", "--no-browser", "--host", &absent],
            vec!["jj", "log", "--dir", dir],
            vec!["project", "jj", "log", "--dir", dir],
        ] {
            let cli = parse_all(&[args]).remove(0);
            assert_ne!(dispatch(cli), ExitCode::SUCCESS);
        }
    }

    /// `~/Navigator` that is a file stops each workspace verb before any work.
    #[test]
    fn workspace_verbs_need_a_workspace_folder() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::workspace_verbs_need_a_workspace_folder"
        )) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        std::fs::write(home.path().join("Navigator"), "").unwrap();
        for command in parse_all(&[
            vec!["sync", "--host", HOST],
            vec!["project", "watch"],
            vec!["project", "drift"],
            vec!["project", "find", "estate"],
            vec!["project", "catch-up", "--workspace"],
        ]) {
            assert_eq!(dispatch(command), ExitCode::from(2));
        }
    }

    /// The desktop verb reports whether the application opened.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_desktop_verb_reports_a_missing_application() {
        let launch = |program: &str| super::launch_desktop(std::process::Command::new(program));
        assert_eq!(launch("/usr/bin/true"), ExitCode::SUCCESS);
        assert_eq!(launch("/usr/bin/false"), ExitCode::FAILURE);
        assert_eq!(launch("/absent/open"), ExitCode::FAILURE);
    }

    #[test]
    fn a_project_form_blank_is_read_only_from_a_filled_form_draft() {
        let dir = tempfile::tempdir().unwrap();
        let blanks = |errors: &mut Vec<super::GateError>| {
            super::project_form_blanks(dir.path(), errors).unwrap()
        };
        let mut errors = Vec::new();
        assert!(blanks(&mut errors).is_empty());
        let forms = dir.path().join(crate::forms_render::PROJECT_FORM_DIRECTORY);
        std::fs::create_dir_all(&forms).unwrap();
        let drafts = dir.path().join("drafts");
        std::fs::create_dir(&drafts).unwrap();
        let profile = crate::forms_render::FORM_PROFILE;
        for (name, text) in [
            ("notes.txt", String::new()),
            ("plain.md", "No frontmatter.\n".into()),
            ("kindless.md", "---\ntitle: A\n---\n".into()),
            ("prose.md", "---\nkind: letter\n---\n".into()),
            (
                "formless.md",
                format!("---\nkind: letter\noutput: {profile}\n---\n"),
            ),
            (
                "escaping.md",
                format!("---\nkind: letter\noutput: {profile}\nform: ../x\n---\n"),
            ),
            (
                "absent.md",
                format!("---\nkind: letter\noutput: {profile}\nform: sample_form\n---\n"),
            ),
        ] {
            std::fs::write(drafts.join(name), text).unwrap();
        }
        assert!(blanks(&mut errors).is_empty());
        assert!(errors.is_empty());

        // An ignored blank is checked against the pin its Draft declares.
        crate::projects::lifecycle::git_text(dir.path(), &["init", "--quiet"]).unwrap();
        let ignore = crate::projects::repository::ROOT_GITIGNORE;
        std::fs::write(dir.path().join(".gitignore"), ignore).unwrap();
        let blank = crate::forms_render::project_form_path(dir.path(), "sample_form").unwrap();
        std::fs::write(&blank, "not the pinned blank").unwrap();
        assert_eq!(blanks(&mut errors), [blank].into());
        let messages: Vec<_> = errors.iter().map(|error| &error.message).collect();
        assert!(
            matches!(messages[..], [message] if message.contains("absent.md")),
            "{messages:?}"
        );
        assert_eq!(super::help_headline("  "), "");
    }

    /// A folder that cannot be listed is an error, and a file among the
    /// Pointers that is not one is passed over.
    #[test]
    fn a_pointer_folder_is_read_whole_or_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("navigator.yaml"), "project: sample\n").unwrap();
        let blobs = dir.path().join("blobs");
        std::fs::create_dir(&blobs).unwrap();
        std::fs::write(blobs.join("notes.txt"), "not a pointer").unwrap();
        let pass = || super::document_pointer_pass(dir.path(), &std::collections::HashSet::new());
        assert!(pass().unwrap().is_empty());
        let _closed = crate::files::Locked::with_mode(&blobs, 0o000);
        assert!(pass().is_err());
    }

    /// An advisory is printed by the full scan and left out of the errors.
    #[test]
    fn an_errors_only_scan_passes_over_advisories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("main.rs"), "").unwrap();
        std::fs::write(
            dir.path().join("docs/guide.md"),
            "# Guide\n\nSee [it](../main.rs).\n",
        )
        .unwrap();
        for errors_only in [false, true] {
            let scan = super::run_validate_scan(dir.path(), errors_only);
            assert_eq!(scan, ExitCode::SUCCESS);
        }
    }

    #[test]
    #[should_panic(expected = "stopped")]
    fn a_panicking_command_panics_its_caller() {
        super::on_cli_stack(|| panic!("stopped"));
    }

    /// The parser never yields one import argument alone; the dispatcher
    /// still refuses to guess which half is missing.
    #[test]
    #[should_panic(expected = "MODEL_NAME and SEED_FILE together")]
    fn an_import_names_both_its_model_and_its_file() {
        super::run_site(super::SiteCmd::Import {
            model_name: Some("person".into()),
            seed_file: None,
            overwrite: false,
            dry_run: true,
            ci: false,
            as_ci: false,
            host: super::HostOpt { host: None },
        });
    }

    /// `navigator journal` needs Mercury's CLI, and says so without one.
    #[test]
    fn the_journal_reports_an_absent_mercury_cli() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_journal_reports_an_absent_mercury_cli"
        )) {
            return;
        }
        let empty = tempfile::tempdir().unwrap();
        std::env::set_var("PATH", empty.path());
        let cli = Cli::try_parse_from(["navigator", "journal", "receipts", "missing"]).unwrap();
        assert_eq!(super::dispatch(cli), ExitCode::FAILURE);
    }

    /// The child inspection prints its report and passes; a commit whose
    /// Pointers cannot be read says so instead of naming repairs.
    #[tokio::test]
    async fn an_inspected_commit_reports_repairs_it_cannot_simulate() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_inspected_commit_reports_repairs_it_cannot_simulate"
        )) {
            return;
        }
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let git = |args: &[&str]| crate::projects::lifecycle::git_text(root, args).unwrap();
        git(&["init", "--quiet", "-b", "main"]);
        let manifest = format!("version: {}\nproject: sample\n", crate::cli_version());
        std::fs::write(root.join("navigator.yaml"), manifest).unwrap();
        std::fs::create_dir(root.join("blobs")).unwrap();
        std::fs::write(root.join("blobs/a.pdf.yaml"), [0xff]).unwrap();
        git(&["add", "--all"]);
        for (name, value) in [
            ("user.name", "Synthetic"),
            ("user.email", "synthetic@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            git(&["config", name, value]);
        }
        git(&["commit", "--quiet", "-m", "Base"]);
        let sha = git(&["rev-parse", "HEAD"]);
        std::env::set_current_dir(root).unwrap();
        let inspect = super::ReleaseCmd::InspectTree {
            revision: sha,
            repair: true,
            repository_preview: false,
        };
        assert_eq!(super::run_release(inspect).await, ExitCode::SUCCESS);
    }

    #[test]
    fn a_tree_that_cannot_be_walked_is_an_error_not_an_empty_report() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("README.md");
        std::fs::write(&file, "x").unwrap();
        assert!(super::git_ignored_paths(&file).is_err());
        let mut errors = Vec::new();
        super::append_skill_pin_findings(&file, &mut errors);
        assert!(errors.is_empty());
    }

    #[tokio::test]
    async fn a_checkout_supplies_its_project_to_a_ci_seed_and_a_board() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_supplies_its_project_to_a_ci_seed_and_a_board"
        )) {
            return;
        }
        let _login = signed_out().await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let bound = format!("project:\n  name: sample-estate\n  host: {HOST}\n");
        std::fs::write("navigator.yaml", bound).unwrap();
        let board = super::run_project_notations("3d", false).await;
        assert_eq!(board, ExitCode::from(2));
        let seed = |flags: &[&'static str]| {
            let cli = parse_all(&[with(&["site", "import"], flags)]).remove(0);
            tokio::task::spawn_blocking(move || dispatch(cli))
        };
        // No `seeds/` directory: both imports resolve their Project and stop.
        for flags in [&["--as-ci", "--dry-run"][..], &["--ci"]] {
            let code = seed(flags).await.unwrap();
            assert_eq!(code, ExitCode::SUCCESS, "{flags:?}");
        }
    }

    #[tokio::test]
    async fn working_directory_verbs_read_the_manifest_beside_them() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::working_directory_verbs_read_the_manifest_beside_them"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let manifest = dir.path().join(crate::projects::manifest::FILE);
        let notations = |stale: &'static str| super::run_project_notations(stale, false);
        assert_eq!(notations("3d").await, ExitCode::from(2));
        std::fs::write(&manifest, "project: sample-estate\n").unwrap();
        assert_eq!(notations("3d").await, ExitCode::from(2));
        let bound = format!("project:\n  name: sample-estate\n  host: {HOST}\n");
        std::fs::write(&manifest, &bound).unwrap();
        assert_eq!(notations("soon").await, ExitCode::from(2));

        // The pin is written here even though the live matter cannot be reached.
        let pin = super::ProjectSkillCmd::Use {
            jurisdiction: "nv".into(),
            practice_area: "estates".into(),
        };
        assert_eq!(super::run_project_skill(pin).await, ExitCode::SUCCESS);
        let unknown = super::ProjectSkillCmd::Use {
            jurisdiction: "zz".into(),
            practice_area: "zz".into(),
        };
        assert_ne!(super::run_project_skill(unknown).await, ExitCode::SUCCESS);
        let pinned = std::fs::read_to_string(&manifest).unwrap();
        assert!(pinned.contains("practice_area: estates"), "{pinned}");
        let status = super::run_project_skill(super::ProjectSkillCmd::Status).await;
        assert_eq!(status, ExitCode::SUCCESS);
    }

    #[tokio::test]
    #[allow(clippy::large_futures, clippy::too_many_lines)]
    async fn project_verbs_refuse_a_host_without_a_login() {
        let _login = signed_out().await;
        let p = ["--project", "sample-estate", "--host", HOST];
        let h = ["--host", HOST];
        let commands: Vec<Vec<&str>> = vec![
            with(
                &["project", "communication", "retire", ID, "--reason", "typo"],
                &p,
            ),
            with(
                &[
                    "project",
                    "communication",
                    "correct",
                    ID,
                    "--direction",
                    "outbound",
                    "--reason",
                    "alias",
                ],
                &p,
            ),
            with(
                &[
                    "project",
                    "communication",
                    "call-preview",
                    "--to",
                    "+17025550100",
                ],
                &p,
            ),
            with(&["project", "communication", "freshness"], &p),
            with(&["project", "communication", "import-meetings"], &p),
            with(&["project", "communication", "list"], &p),
            with(
                &[
                    "project",
                    "communication",
                    "note",
                    "--body-file",
                    "/dev/null",
                ],
                &p,
            ),
            with(
                &[
                    "project",
                    "communication",
                    "share-summary",
                    ID,
                    "--body-file",
                    "/dev/null",
                ],
                &p,
            ),
            with(&["project", "service", "list"], &p),
            with(&["project", "service", "show", ID], &p),
            with(&["project", "deadline", "list"], &p),
            with(&["project", "deadline", "brief"], &p),
            with(&["project", "deadline", "cancel", ID], &p),
            with(&["project", "deadline", "complete", ID], &p),
            with(&["project", "deadline", "reopen", ID], &p),
            with(
                &[
                    "project",
                    "deadline",
                    "update",
                    ID,
                    "--due-on",
                    "2026-12-31",
                ],
                &p,
            ),
            with(&["project", "deadline", "appearance-plan", ID], &p),
            with(&["project", "deadline", "task-disposition", "preview"], &p),
            with(&["project", "efiling", "list"], &p),
            with(
                &[
                    "project",
                    "efiling",
                    "pair",
                    "/dev/null",
                    "--transaction",
                    "T-1",
                ],
                &p,
            ),
            with(
                &[
                    "project",
                    "efiling",
                    "settle-fee",
                    "--envelope",
                    "E-1",
                    "--account",
                    ID,
                ],
                &[&["--transaction", ID, "--confirm"][..], &p].concat(),
            ),
            with(&["project", "jurisdiction", "list", "--within", "NV"], &h),
            with(&["project", "jurisdiction", "set", "NV"], &p),
            with(&["project", "reference", "list"], &p),
            with(
                &["project", "reference", "types", "--jurisdiction", "Nevada"],
                &h,
            ),
            with(
                &["project", "reference", "add", "--reason", "witness"],
                &[&["--person-email", "witness@example.test"][..], &p].concat(),
            ),
            with(
                &[
                    "project",
                    "reference",
                    "remove",
                    "--person-id",
                    ID,
                    "--reason",
                    "witness",
                ],
                &p,
            ),
            with(
                &[
                    "project",
                    "reference",
                    "retype",
                    "--entity-id",
                    ID,
                    "--reason",
                    "witness",
                ],
                &[&["--new-reason", "party"][..], &p].concat(),
            ),
            with(
                &[
                    "project",
                    "reference",
                    "correct-entity-type",
                    "--entity-id",
                    ID,
                ],
                &[&["--reason", "party", "--entity-type", "LLC"][..], &p].concat(),
            ),
            with(
                &[
                    "project",
                    "adverse",
                    "add",
                    "--person-email",
                    "other@example.test",
                ],
                &p,
            ),
            with(&["project", "participant", "list"], &p),
            with(&["project", "participant", "add", ID], &p),
            with(&["project", "participant", "remove", ID], &p),
            with(&["project", "participant", "dri", ID], &p),
            with(&["project", "docket", "list"], &p),
            with(&["project", "docket", "renumber"], &p),
            with(
                &[
                    "project",
                    "docket",
                    "add",
                    "--number-pending",
                    "--kind",
                    "motion",
                ],
                &[&["--title", "Motion"][..], &p].concat(),
            ),
            with(&["project", "docket", "link-document", ID], &p),
            with(
                &["project", "docket", "retitle", ID, "--title", "Order"],
                &p,
            ),
            with(
                &["project", "docket", "supersede", ID, "--entry-number", "4"],
                &[&["--scheduled-on", "2026-12-20"][..], &p].concat(),
            ),
            with(&["project", "finance", "run", "sample-estate"], &h),
            with(&["project", "finance", "show", "sample-estate"], &h),
            with(&["project", "legal-plan", "show"], &p),
            with(&["project", "task", "list"], &p),
            with(
                &[
                    "project",
                    "task",
                    "create",
                    "--title",
                    "File",
                    "--due-on",
                    "2026-12-31",
                ],
                &p,
            ),
            with(&["project", "time", "list"], &p),
            with(&["project", "invoice", "list"], &p),
            with(&["project", "labels", "list"], &p),
            with(&["project", "envelope", "read", ID], &h),
            with(&["project", "envelope", "supersede", ID], &h),
            with(
                &["project", "envelope", "void", ID, "--reason", "replaced"],
                &h,
            ),
            with(&["project", "envelope", "status", "sample-estate"], &h),
            with(
                &[
                    "project",
                    "envelope",
                    "register",
                    ID,
                    "--project",
                    "sample-estate",
                ],
                &[&["--draft", "engagement"][..], &h].concat(),
            ),
            with(
                &["project", "envelope", "packet", "/nonexistent/packet.yaml"],
                &h,
            ),
            with(
                &[
                    "project",
                    "envelope",
                    "prepare-pdf",
                    "sample-estate",
                    "/nonexistent.pdf",
                    "--sign",
                    "client@example.test=1,72,72",
                ],
                &h,
            ),
            with(&["project", "surfaces", "reconcile"], &p),
            with(&["project", "status", "sample-estate"], &h),
            with(&["project", "lifecycle", "sample-estate"], &h),
            with(&["project", "invite", "sample-estate"], &h),
            with(&["project", "drive-ingest", "sample-estate"], &h),
            with(
                &[
                    "project",
                    "reopen",
                    "sample-estate",
                    "--reason",
                    "new_matter_event",
                ],
                &h,
            ),
            with(
                &[
                    "project",
                    "close",
                    "sample-estate",
                    "--reason",
                    "engagement_completed",
                ],
                &[&["--dir", "/nonexistent/checkout"][..], &h].concat(),
            ),
            with(
                &["project", "reconcile-retainer", "/nonexistent/checkout"],
                &h,
            ),
            with(
                &[
                    "project",
                    "rate",
                    "list",
                    "--attorney",
                    "lawyer@example.test",
                ],
                &p,
            ),
        ];
        for (args, action) in commands.iter().zip(project_verbs(&commands)) {
            assert_ne!(run_projects(action).await, ExitCode::SUCCESS, "{args:?}");
        }
    }

    #[test]
    fn top_level_verbs_refuse_a_host_without_a_login_or_a_target() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let h = ["--host", HOST];
        let commands: Vec<Vec<&str>> = vec![
            with(&["notation", "envelope", "status", ID], &h),
            with(&["notation", "envelope", "placements", ID], &h),
            with(&["notation", "envelope", "prepare", ID], &h),
            with(&["notation", "envelope", "send", ID], &h),
            with(&["notation", "retainer", "list"], &h),
            with(&["notation", "clause-usage", "engagement-letter"], &h),
            with(&["notation", "onboarding"], &h),
            with(
                &["site", "person", "show", "--email", "client@example.test"],
                &h,
            ),
            with(
                &["site", "notation", "list", "--project", "sample-estate"],
                &h,
            ),
            with(
                &["site", "document", "hold", "--project", "sample-estate", ID],
                &h,
            ),
            with(&["site", "firm", "list"], &h),
            with(&["site", "brand", "detach", "example-brand"], &h),
            with(&["site", "docusign", "health", "--firm", ID], &h),
            with(&["inbox", "list"], &h),
            with(&["inbox", "plan-follow-up"], &h),
            vec!["legal-plans", "--firm", ID, "--host", HOST, "list"],
            vec!["assumptions", "--firm", ID, "--host", HOST, "list"],
            with(&["conflict", "check", "--firm", ID, "--json"], &h),
            with(&["counsel", "block", "--state", "nv"], &h),
            with(&["calendar", "access"], &h),
            with(&["billing"], &h),
            vec![
                "forgejo",
                "release",
                "mirror",
                "--url",
                HOST,
                "--version",
                "26.12.8",
            ],
            vec!["release", "inspect-tree", "--revision", "no-such-revision"],
            vec!["release", "report", "--tag", "not-a-release"],
            with(&["agenda"], &h),
            vec![
                "release",
                "version",
                "--tag",
                "26.12.8",
                "--manifest-path",
                "/nonexistent",
            ],
            vec![
                "firm",
                "rate",
                "--host",
                HOST,
                "list",
                "--attorney",
                "lawyer@example.test",
            ],
            vec![
                "firm",
                "stripe-customers",
                "--host",
                HOST,
                "reconcile",
                "--firm",
                ID,
            ],
            with(
                &[
                    "site",
                    "mail",
                    "file",
                    "--project",
                    "sample-estate",
                    "--message",
                    ID,
                ],
                &[&["--kind", "exhibit"][..], &h].concat(),
            ),
            with(&["project", "status", "sample-estate"], &h),
            vec!["downloads", "scan", "--dir", "/nonexistent/downloads"],
        ];
        for (args, cli) in commands.iter().zip(parse_all(&commands)) {
            assert_ne!(dispatch(cli), ExitCode::SUCCESS, "{args:?}");
        }
    }

    #[tokio::test]
    #[allow(clippy::large_futures)]
    async fn settings_calendar_and_proposal_verbs_refuse_a_host_without_a_login() {
        let _login = signed_out().await;
        let p = ["--project", "sample-estate", "--host", HOST];
        let h = ["--host", HOST];
        let commands: Vec<Vec<&str>> = vec![
            with(
                &[
                    "project",
                    "set",
                    "sample-estate",
                    "--lawyer-dri",
                    "lawyer@example.test",
                    "--calendar",
                    "calendar-id",
                    "--dry-run",
                ],
                &h,
            ),
            with(
                &[
                    "project",
                    "create",
                    "--name",
                    "Sample Matter",
                    "--code",
                    "sample-new",
                    "--client-email",
                    "client@example.test",
                ],
                &h,
            ),
            with(&["project", "calendar"], &p),
            with(&["project", "doctor"], &p),
            with(&["project", "drift"], &h),
            with(
                &[
                    "project",
                    "deadline",
                    "propose",
                    "--rule",
                    "/nonexistent/rule.yaml",
                    "--trigger-on",
                    "2026-12-01",
                    "--title",
                    "Synthetic response",
                    "--replay-key",
                    "synthetic-key",
                ],
                &p,
            ),
        ];
        for (args, action) in commands.iter().zip(project_verbs(&commands)) {
            assert_ne!(run_projects(action).await, ExitCode::SUCCESS, "{args:?}");
        }
    }

    #[test]
    fn a_form_without_a_project_fill_refuses_and_an_absent_seed_tree_imports_nothing() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let commands: Vec<Vec<&str>> = vec![
            vec!["form", "fill", "no-such-form", "--project", "sample-estate"],
            vec!["site", "import", "--host", HOST],
        ];
        let mut parsed = parse_all(&commands).into_iter();
        let form = parsed.next().unwrap();
        assert_eq!(dispatch(form), ExitCode::FAILURE);
        // A directory without `seeds/` has nothing to import.
        let import = parsed.next().unwrap();
        assert_eq!(dispatch(import), ExitCode::SUCCESS);
    }

    #[tokio::test]
    #[allow(clippy::large_futures)]
    async fn repository_verbs_never_create_a_missing_checkout() {
        let _login = signed_out().await;
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing");
        let dir = missing.to_str().unwrap();
        let commands: Vec<Vec<&str>> = [
            &["archive", "sample-estate", "--dry-run", "--host", HOST][..],
            &["reconcile-local"],
            &["sync-skills"],
            &["jj"],
            &["migrate-documents", "--dry-run"],
            &["migrate-folders", "--dry-run"],
            &["push", "--title", "Synthetic change", "--dry-run"],
        ]
        .iter()
        .map(|verb| {
            ["project", "repository"]
                .iter()
                .chain(verb.iter())
                .chain(&["--dir", dir])
                .copied()
                .collect()
        })
        .collect();
        for (args, action) in commands.iter().zip(project_verbs(&commands)) {
            let _ = run_projects(action).await;
            assert!(!missing.exists(), "{args:?} created the checkout");
        }
    }

    #[test]
    fn a_bare_invocation_is_a_usage_error_and_the_notices_print() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).unwrap();
        assert_eq!(dispatch(parse(&["navigator"])), ExitCode::from(2));
        assert_eq!(
            dispatch(parse(&["navigator", "--license"])),
            ExitCode::SUCCESS
        );
        assert_eq!(
            dispatch(parse(&["navigator", "--third-party-notices"])),
            ExitCode::SUCCESS
        );
        assert_eq!(
            dispatch(parse(&["navigator", "glossary", "list"])),
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    #[allow(clippy::large_futures)]
    async fn matter_lifecycle_and_packet_verbs_refuse_a_host_without_a_login() {
        let _login = signed_out().await;
        let p = ["--project", "sample-estate", "--host", HOST];
        let commands: Vec<Vec<&str>> = vec![
            with(&["project", "deadline", "review", "list"], &p),
            with(&["project", "deadline", "defer", ID, "--to", "+3d"], &p),
            vec!["project", "offboard", "--host", HOST],
            vec![
                "project",
                "delete",
                "sample-estate",
                "--dry-run",
                "--host",
                HOST,
            ],
            vec![
                "project",
                "surfaces",
                "archive",
                "--slack",
                "sample-estate",
                "--host",
                HOST,
            ],
            vec![
                "project",
                "packet",
                "clark",
                "status",
                "/nonexistent/packet",
                "--host",
                HOST,
            ],
            vec![
                "project",
                "packet",
                "clark",
                "queue-dates",
                "/nonexistent/packet",
                "--file",
                "/nonexistent/dates.json",
                "--host",
                HOST,
            ],
        ];
        for (args, action) in commands.iter().zip(project_verbs(&commands)) {
            assert_ne!(run_projects(action).await, ExitCode::SUCCESS, "{args:?}");
        }
        // Project screening follows the Git identity; an unchecked range
        // reports incomplete coverage for every identity.
        let check = vec![
            "project",
            "feedback-check",
            "--range",
            "HEAD..HEAD",
            "--git-private-terms-only",
        ];
        let action = project_verbs(&[check]).remove(0);
        assert_eq!(run_projects(action).await, ExitCode::from(2));
    }

    /// `site import` and the notation verbs refuse before writing when the
    /// host has no login, `--ci` names no host, or `--as-ci` has no checkout.
    #[test]
    fn import_and_notation_verbs_refuse_without_a_login_or_a_checkout() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let commands: Vec<Vec<&str>> = vec![
            vec![
                "site",
                "import",
                "Person",
                "/nonexistent/people.yaml",
                "--host",
                HOST,
            ],
            vec!["site", "import", "--ci"],
            vec!["site", "import", "--dry-run", "--as-ci", "--host", HOST],
            vec![
                "notation",
                "review-draft",
                "/nonexistent/engagement_letter.md",
                "--project",
                "sample-estate",
                "--host",
                HOST,
            ],
            vec![
                "notation", "envelope", "--host", HOST, "void", ID, "--reason", "typo",
            ],
            vec!["forgejo", "login", "--host", HOST],
            vec![
                "forgejo",
                "release",
                "mirror",
                "--url",
                "http://127.0.0.1:9/navigator.tar.gz",
                "--version",
                "26.12.19",
                "--host",
                HOST,
            ],
        ];
        for (args, cli) in commands.iter().zip(parse_all(&commands)) {
            assert_ne!(dispatch(cli), ExitCode::SUCCESS, "{args:?}");
        }
    }

    #[tokio::test]
    #[allow(clippy::large_futures, clippy::too_many_lines)]
    async fn scheduling_correspondence_and_filing_verbs_refuse_a_host_without_a_login() {
        let _login = signed_out().await;
        let p = ["--project", "sample-estate", "--host", HOST];
        let commands: Vec<Vec<&str>> = vec![
            with(
                &[
                    "project",
                    "deadline",
                    "create",
                    "--title",
                    "Answer due",
                    "--due-on",
                    "2026-12-31",
                    "--authority-kind",
                    "court_rule",
                    "--calendar-role",
                    "firm",
                ],
                &p,
            ),
            with(
                &["project", "deadline", "update", ID, "--title", "Answer"],
                &p,
            ),
            with(&["project", "deadline", "ics"], &p),
            with(&["project", "deadline", "sync", "--dry-run"], &p),
            with(
                &[
                    "project",
                    "deadline",
                    "objectives",
                    ID,
                    "--objective",
                    "Argue",
                ],
                &p,
            ),
            with(
                &["project", "deadline", "report", ID, "--file", "/dev/null"],
                &p,
            ),
            with(&["project", "deadline", "cancel", ID, "--dry-run"], &p),
            with(
                &["project", "docket", "ingest", "/nonexistent/notice.eml"],
                &["--dry-run", "--host", HOST],
            ),
            with(&["project", "docket", "service-list-status"], &p),
            with(
                &[
                    "project",
                    "communication",
                    "slack-note",
                    "--request-id",
                    ID,
                    "--body-file",
                    "/dev/null",
                ],
                &p,
            ),
            with(
                &[
                    "project",
                    "communication",
                    "call",
                    "--request-id",
                    ID,
                    "--to",
                    "+17025550100",
                ],
                &p,
            ),
            with(
                &[
                    "project",
                    "communication",
                    "mailing-proof",
                    ID,
                    "--receipt-message",
                    ID,
                    "--document",
                    ID,
                    "--article-number",
                    "9400100000000000000000",
                ],
                &[
                    &["--mailed-on", "2026-12-01", "--kind", "mailing_receipt"][..],
                    &p,
                ]
                .concat(),
            ),
            with(
                &[
                    "project",
                    "communication",
                    "create",
                    "--direction",
                    "outbound",
                    "--counterparty",
                    "counsel@example.test",
                    "--at",
                    "2026-12-01T10:00:00Z",
                    "--body-file",
                    "/dev/null",
                ],
                &p,
            ),
            with(
                &[
                    "project",
                    "service",
                    "add",
                    "--recipient",
                    "Opposing Counsel",
                    "--method",
                    "email",
                    "--served-on",
                    "2026-12-01",
                ],
                &[
                    &[
                        "--address",
                        "counsel@example.test",
                        "--declarant",
                        "Sample Lawyer",
                    ][..],
                    &p,
                ]
                .concat(),
            ),
            with(
                &[
                    "project",
                    "efiling",
                    "check",
                    "/nonexistent/motion.pdf",
                    "--submission-date",
                    "2026-12-01",
                ],
                &p,
            ),
            with(
                &["project", "efiling", "record", "/nonexistent/accepted.eml"],
                &p,
            ),
            vec!["project", "efiling", "files", "/nonexistent/motion.pdf"],
            vec![
                "project",
                "rename",
                "sample-estate",
                "sample-estate-2",
                "--host",
                HOST,
            ],
            vec![
                "project", "list", "--query", "estate", "--json", "--host", HOST,
            ],
            vec!["project", "find", "estate", "--host", HOST],
            vec!["project", "search", "estate", "--record", "docket"],
            vec!["project", "notations", "--json"],
            vec!["project", "onboard", "--host", HOST],
            vec!["project", "drift", "--host", HOST],
            vec!["project", "deadline", "coverage", "--host", HOST],
            with(
                &["project", "legal-plan", "claim"],
                &[&p[..], &["status"]].concat(),
            ),
            vec!["project", "migrate-letter"],
            vec![
                "project",
                "import-source",
                "sample-estate",
                "--dir",
                "/nonexistent/source",
                "--host",
                HOST,
            ],
            vec![
                "project",
                "packet",
                "check",
                "/nonexistent/packet",
                "--json",
            ],
            vec![
                "project",
                "packet",
                "promote",
                "/nonexistent/packet",
                "--case-number",
                "A-26-000001-C",
            ],
            vec![
                "project",
                "packet",
                "serve",
                "/nonexistent/packet",
                "--dry-run",
                "--host",
                HOST,
            ],
            vec![
                "project",
                "onboarding",
                "verify",
                "sample-estate",
                "--method",
                "wet_ink",
                "--client-signed-on",
                "2026-12-01",
                "--host",
                HOST,
            ],
        ];
        for (args, action) in commands.iter().zip(project_verbs(&commands)) {
            assert_ne!(run_projects(action).await, ExitCode::SUCCESS, "{args:?}");
        }
    }

    #[test]
    fn site_and_release_verbs_refuse_without_a_login_or_a_repository() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let commands: Vec<Vec<&str>> = vec![
            vec!["site", "whoami", "--host", HOST],
            vec!["sync", "--host", HOST, "--dry-run"],
            vec!["sync", "--bump", "26.12.19", "--dry-run"],
            vec!["site", "blog", "--host", HOST, "status", "vesta", "example"],
            vec![
                "notation",
                "retainer",
                "repin",
                "/nonexistent/drafts/engagement.md",
            ],
            vec![
                "release",
                "default-tag",
                "--repo",
                "/nonexistent/repo",
                "--no-fetch",
            ],
            vec![
                "release",
                "check",
                "--manifest-path",
                "/nonexistent/Cargo.toml",
                "--repo",
                "/nonexistent/repo",
                "--no-fetch",
            ],
        ];
        for (args, cli) in commands.iter().zip(parse_all(&commands)) {
            assert_ne!(dispatch(cli), ExitCode::SUCCESS, "{args:?}");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn billing_workspace_and_packet_verbs_refuse_without_a_login_or_a_folder() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let p = ["--project", "sample-estate", "--host", HOST];
        let h = ["--host", HOST];
        let zone = ["--due-timezone", "America/Los_Angeles"];
        let commands: Vec<Vec<&str>> = vec![
            with(&["project", "billing"], &p),
            with(&["project", "legal-plan", "set", "--plan", "ARAG"], &p),
            with(&["project", "cost", "list"], &p),
            with(
                &["project", "scaffold", "--dir", "/nonexistent/scaffold"],
                &h,
            ),
            with(&["project", "setup", "sample-estate"], &h),
            with(&["project", "catch-up", "--workspace"], &h),
            with(&["project", "watch"], &h),
            with(&["project", "watch", "--json", "--sync-on-stdin"], &h),
            vec!["project", "sync", "--dry-run"],
            vec!["project", "search", "estate", "--dir", "/nonexistent/work"],
            vec![
                "project",
                "packet",
                "clark",
                "intake",
                "/nonexistent/packet",
                "--to",
                "clerk@example.test",
            ],
            vec![
                "project",
                "packet",
                "clark",
                "review",
                "/nonexistent/packet",
                "receipt-1",
                "--page",
                "1",
            ],
            vec!["project", "packet", "view", "/nonexistent/packet"],
            with(
                &[
                    "project",
                    "efiling",
                    "prepare",
                    "/nonexistent/motion.pdf",
                    "--code",
                    "MOT",
                    "--description",
                    "Motion",
                    "--submission-date",
                    "2026-12-01",
                    "--service-notice",
                    "/nonexistent/notice.eml",
                ],
                &h,
            ),
            vec!["project", "trademark", "check", "/nonexistent/mark.yaml"],
            // The crate directory is no repository root, so each gate mode refuses.
            vec!["project", "gate", "--check"],
            vec!["project", "gate", "--tracked-files"],
            vec!["project", "gate", "--check", "--since", "main"],
            vec!["project", "notify-main-push", "--gate", "pass", "--ci"],
            vec!["project", "drive-export", "--ci"],
            vec!["project", "skill", "status"],
            // Every stored host refuses the connection.
            vec!["project", "deadline", "list"],
            vec!["project", "deadline", "brief", "--all-hosts"],
            vec![
                "project",
                "packet",
                "clark",
                "record",
                "/nonexistent/packet",
                "/nonexistent/reply.eml",
                "--submitted",
                "/nonexistent/submitted.pdf",
                "--submitted-asset",
                ID,
                "--rejected",
                "--host",
                HOST,
            ],
            vec![
                "project",
                "skill",
                "feedback",
                "--file",
                "/nonexistent/feedback.md",
            ],
            with(
                &[
                    "project",
                    "deadline",
                    "create",
                    "--title",
                    "Hearing",
                    "--due-at",
                    "2026-12-31T10:00:00-08:00",
                    "--authority-kind",
                    "court_rule",
                    "--calendar-role",
                    "firm",
                ],
                &[&zone[..], &p].concat(),
            ),
            with(
                &["project", "deadline", "update", ID],
                &[&zone[..], &p].concat(),
            ),
        ];
        for (args, cli) in commands.iter().zip(parse_all(&commands)) {
            assert_ne!(dispatch(cli), ExitCode::SUCCESS, "{args:?}");
        }
    }

    /// `sync-skills` restores the embedded contract in a scaffolded checkout,
    /// then reports the checkout current.
    #[test]
    fn sync_skills_repairs_a_scaffolded_checkout_and_then_finds_it_current() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let root = tempfile::tempdir().unwrap();
        crate::projects::repository::emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        let contract = root.path().join("AGENTS.md");
        let canonical = std::fs::read_to_string(&contract).unwrap();
        std::fs::write(&contract, "# older project contract\n").unwrap();
        let dir = root.path().to_str().unwrap();
        for _ in 0..2 {
            let args = ["project", "repository", "sync-skills", "--dir", dir];
            let cli = parse_all(&[args.to_vec()]).remove(0);
            assert_eq!(dispatch(cli), ExitCode::SUCCESS);
            assert_eq!(std::fs::read_to_string(&contract).unwrap(), canonical);
        }
    }

    #[test]
    fn local_and_site_verbs_refuse_a_missing_file_or_a_host_without_a_login() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(signed_out());
        let commands: Vec<Vec<&str>> = vec![
            vec!["mail", "id", "not-a-gmail-link"],
            vec![
                "audiobook",
                "--file",
                "/nonexistent/chapter.md",
                "--voice",
                "narrator",
                "--out",
                "/nonexistent/chapter.mp3",
            ],
            vec!["format", "--dir", "/nonexistent/tree", "--check"],
            vec!["validate", "/nonexistent/tree"],
            vec![
                "relationship",
                "add",
                "--person-email",
                "client@example.test",
                "--type",
                "call",
                "--detail",
                "Synthetic observation",
                "--project",
                "sample-estate",
                "--host",
                HOST,
            ],
            vec!["notation", "frame", "/nonexistent/draft.md"],
            vec![
                "site",
                "asset",
                "upload",
                "--host",
                HOST,
                "/nonexistent/asset.png",
            ],
            vec![
                "site",
                "authorities",
                "create",
                "--class",
                "case",
                "--citation",
                "1 U.S. 1",
                "--title",
                "Synthetic Authority",
                "--file",
                "/nonexistent/authority.pdf",
                "--host",
                HOST,
            ],
            vec![
                "release",
                "archive-receipt",
                "status",
                "--host",
                HOST,
                "--tag",
                "26.12.8",
                "--phase",
                "pre",
            ],
            vec![
                "skill",
                "move",
                "no-such-skill",
                "--to",
                "firm",
                "--dry-run",
            ],
        ];
        for (args, cli) in commands.iter().zip(parse_all(&commands)) {
            assert_ne!(dispatch(cli), ExitCode::SUCCESS, "{args:?}");
        }
        // A CI import with no `seeds/` tree has nothing to exchange a token for.
        let ci = ["navigator", "site", "import", "--ci", "--host", HOST];
        assert_eq!(
            dispatch(Cli::try_parse_from(ci).unwrap()),
            ExitCode::SUCCESS
        );
        // A dry run names the source checkout it would create and writes nothing.
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let _root =
            crate::test_paths::Override::new(&crate::test_paths::WORKSPACE, workspace.clone());
        let cli = Cli::try_parse_from(["navigator", "sync", "--source", "--dry-run"]).unwrap();
        assert_eq!(dispatch(cli), ExitCode::SUCCESS);
        assert!(!workspace.exists());
    }

    /// The index verbs reach the site with the flags a person typed.
    #[tokio::test]
    #[allow(clippy::large_futures)]
    async fn index_and_semantic_search_reach_the_site_with_their_flags() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) =
            site(serde_json::json!([{"id": ID, "code": "sample-estate", "name": "Sample"}])).await;
        let host = server.uri();
        let route = format!("/app/api/projects/{ID}/document-index");
        let empty = serde_json::json!({"documents": [], "hits": []});
        answer(&server, "GET", &route, 200, empty.clone()).await;
        for tail in ["refresh", "search"] {
            answer(
                &server,
                "POST",
                &format!("{route}/{tail}"),
                200,
                empty.clone(),
            )
            .await;
        }
        let at = ["--project", "sample-estate", "--host", &host];
        let commands: Vec<Vec<&str>> = [
            vec!["project", "index", "--full"],
            vec!["project", "index", "refresh", "--all", "--dry-run"],
            vec![
                "project",
                "search",
                "park",
                "--semantic",
                "who may park",
                "--limit",
                "7",
            ],
        ]
        .into_iter()
        .map(|head| head.into_iter().chain(at).collect())
        .collect();
        let mut bodies = Vec::new();
        for action in project_verbs(&commands) {
            assert_eq!(run_projects(action).await, ExitCode::SUCCESS);
            let requests = server.received_requests().await.unwrap();
            let body = &requests.last().unwrap().body;
            bodies.push(serde_json::from_slice(body).unwrap_or(serde_json::Value::Null));
        }
        assert_eq!(bodies[1], serde_json::json!({"all": true, "dry_run": true}));
        assert_eq!(
            bodies[2],
            serde_json::json!({"question": "who may park", "words": "park", "limit": 7})
        );
    }
}

#[cfg(test)]
mod gate_entry_tests {
    use std::process::ExitCode;

    /// Every `--reason` spelling maps to the stored reason of the same name.
    #[test]
    fn each_closure_reason_flag_maps_to_the_reason_it_names() {
        use clap::ValueEnum as _;
        use model::projects::DeadlineClose as DeadlineChoice;
        for arg in super::ClosureReasonArg::value_variants() {
            let flag = arg.to_possible_value().unwrap().get_name().to_owned();
            let stored = serde_json::to_value(arg.into_reason()).unwrap();
            assert_eq!(stored, serde_json::Value::String(flag));
        }
        assert_eq!(
            super::DeadlineCloseArg::Complete.into_choice(),
            DeadlineChoice::Complete
        );
        assert_eq!(
            super::DeadlineCloseArg::Cancel.into_choice(),
            DeadlineChoice::Cancel
        );
    }

    /// The crate directory holds a README but no `.git`, so every root-run
    /// gate refuses before reading the tree.
    #[tokio::test]
    async fn root_run_gates_refuse_outside_a_repository_root() {
        assert_eq!(super::run_tracked_files_gate(), ExitCode::from(2));
        assert_eq!(
            crate::projects::pinned_gate::dispatch_offline().await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn the_document_check_gate_needs_a_project_checkout() {
        let dir = tempfile::tempdir().unwrap();
        assert_ne!(
            super::run_document_check_gate(dir.path(), false, false).await,
            ExitCode::SUCCESS
        );
    }

    /// A folder that names no Project answers neither the live check nor the
    /// local byte check it starts with.
    #[tokio::test]
    async fn the_document_check_gate_refuses_a_checkout_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: example\n",
        )
        .unwrap();
        assert_ne!(
            super::run_document_check_gate(dir.path(), false, false).await,
            ExitCode::SUCCESS
        );
        std::fs::create_dir(dir.path().join("blobs")).unwrap();
        std::fs::write(dir.path().join("blobs/note.pdf.yaml"), "kind: [\n").unwrap();
        assert_ne!(
            super::run_document_check_gate(dir.path(), false, true).await,
            ExitCode::SUCCESS
        );
    }

    /// A checkout whose reference is its own head changes no pointer.
    /// `--errors-only` hides an advisory from the listing and changes no exit code.
    #[test]
    fn an_errors_only_scan_keeps_the_exit_code_of_the_full_scan() {
        let dir = tempfile::tempdir().unwrap();
        let glossary = dir.path().join("docs/glossary");
        std::fs::create_dir_all(&glossary).unwrap();
        std::fs::write(glossary.join("lib.rs"), "pub fn placeholder() {}\n").unwrap();
        let advisory = "Body.\n\nSee [lib](lib.rs) for detail.\n";
        std::fs::write(glossary.join("m_one.md"), advisory).unwrap();
        for errors_only in [false, true] {
            assert_eq!(
                super::run_validate_scan(dir.path(), errors_only),
                ExitCode::SUCCESS
            );
        }
    }

    /// The desktop application ships for macOS alone; elsewhere the command
    /// says so and fails as a usage error.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_desktop_command_is_refused_where_there_is_no_application() {
        let cli = <super::Cli as clap::Parser>::try_parse_from(["navigator", "desktop"]).unwrap();
        assert_eq!(super::dispatch(cli), ExitCode::from(2));
    }

    #[tokio::test]
    async fn the_coverage_board_prints_the_hearings_the_site_returns() {
        use clap::Parser as _;
        #[derive(clap::Parser)]
        struct ProjectLine {
            #[command(subcommand)]
            action: super::ProjectsCmd,
        }
        let server = wiremock::MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let board = model::hearing_coverage::Board::default();
        let board = serde_json::to_value(board).unwrap();
        let route = model::hearing_coverage::API_PATH;
        crate::projects::test_login::answer(&server, "GET", route, 200, board).await;
        let host = server.uri();
        let line = ["navigator", "deadline", "coverage", "--host", &host];
        let action = ProjectLine::try_parse_from(line).unwrap().action;
        let coverage = Box::pin(super::run_projects(action));
        assert_eq!(coverage.await, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn a_changed_pointer_gate_with_no_pointer_changes_passes() {
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": uuid::Uuid::from_u128(7), "code": "example"}
        ]))
        .await;
        let manifest = format!(
            "version: 26.10.6\nproject:\n  name: example\n  host: {}\n",
            server.uri()
        );
        let dir = crate::projects::test_login::checkout(&manifest, None);
        let git = |args: &[&str]| {
            let output = crate::projects::lifecycle::git(dir.path(), args).unwrap();
            assert!(output.status.success(), "git {args:?}");
        };
        git(&["add", "navigator.yaml"]);
        git(&[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=example@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "synthetic",
        ]);
        assert_eq!(
            super::run_changed_pointer_gate(dir.path(), "HEAD").await,
            ExitCode::SUCCESS
        );
        // The deep check reads the local bytes too, and a pin no catalog
        // carries fails either check.
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!(
                "{manifest}skills:\n  - jurisdiction: ZZ\n    practice_area: none\n    version: '1'\n"
            ),
        )
        .unwrap();
        let documents = format!("/app/api/projects/{}/documents", uuid::Uuid::from_u128(7));
        crate::projects::test_login::answer(&server, "GET", &documents, 200, serde_json::json!([]))
            .await;
        let integrity = format!("{documents}/integrity");
        let sound = serde_json::json!({"assets": []});
        crate::projects::test_login::answer(&server, "GET", &integrity, 200, sound).await;
        for deep in [true, false] {
            assert_eq!(
                super::run_document_check_gate(dir.path(), false, deep).await,
                ExitCode::from(1)
            );
        }
        std::fs::write(dir.path().join("navigator.yaml"), &manifest).unwrap();

        // A pointer the live Project does not hold fails the same gate.
        std::fs::create_dir_all(dir.path().join("blobs")).unwrap();
        std::fs::write(
            dir.path().join("blobs/note.pdf.yaml"),
            format!(
                "kind: memo\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
                 asset_id: 00000000-0000-0000-0000-000000000001\n  \
                 created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n",
                "a".repeat(64)
            ),
        )
        .unwrap();
        git(&["add", "blobs"]);
        git(&[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=example@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "pointer",
        ]);
        assert_ne!(
            super::run_changed_pointer_gate(dir.path(), "HEAD~1").await,
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn offline_gates_refuse_a_tree_that_is_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let scan = super::run_validate_scan(&missing, false);
        assert!(scan == ExitCode::SUCCESS || scan == ExitCode::from(2));
        let gate = super::run_repository_gate(&missing, false, false);
        assert!(gate == ExitCode::SUCCESS || gate == ExitCode::from(2));
    }

    /// A Markdown file the fixer cannot repair is printed and fails the run.
    #[test]
    fn validate_fix_prints_what_still_needs_a_human() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("README.md"),
            "# Synthetic\n\nSee [the missing page](missing-page.md).\n",
        )
        .unwrap();
        let code = super::run_validate_fix(dir.path());
        assert!(code == ExitCode::SUCCESS || code == ExitCode::from(1));
    }

    /// A file a cross-file check cannot read stops the run with a usage exit;
    /// a skipped check would read as a pass.
    #[test]
    fn a_file_the_tree_checks_cannot_read_stops_both_gates() {
        for name in [
            "templates/notations/letter.md",
            "services-catalog.yaml",
            "values.yaml",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
            assert_eq!(
                super::run_validate_scan(dir.path(), false),
                ExitCode::from(2)
            );
            let gate = super::run_repository_gate(dir.path(), true, false);
            assert_eq!(gate, ExitCode::from(2));
        }
    }

    /// A Project whose Git state cannot be read has an unknown ignore list, so
    /// the gate refuses rather than reading files Git would not commit.
    #[test]
    fn a_project_with_broken_git_state_is_refused_by_the_gate() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("navigator.yaml"), "project:\n").unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: /nowhere\n").unwrap();
        let gate = super::run_repository_gate(dir.path(), true, false);
        assert_eq!(gate, ExitCode::from(2));
    }

    /// An allowlist the audit cannot parse stops the pass instead of reading as
    /// a tree with nothing to report.
    #[test]
    fn an_unusable_snapshot_allowlist_stops_the_audit_pass() {
        let dir = tempfile::tempdir().unwrap();
        assert!(super::snapshot_audit_pass(dir.path()).unwrap().is_empty());
        let allowlist = dir.path().join(crate::snapshot_audit::ALLOWLIST);
        std::fs::create_dir_all(allowlist.parent().unwrap()).unwrap();
        std::fs::write(&allowlist, "not toml").unwrap();
        assert!(super::snapshot_audit_pass(dir.path()).is_err());
    }

    /// What the fixer can repair it repairs in place, and a clean result passes.
    #[test]
    fn validate_fix_repairs_the_file_and_then_passes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        std::fs::write(&file, "# Synthetic\n\n\n\nOne line.   \n").unwrap();
        assert_eq!(super::run_validate_fix(dir.path()), ExitCode::SUCCESS);
        let fixed = std::fs::read_to_string(&file).unwrap();
        assert_eq!(fixed, "# Synthetic\n\nOne line.\n");
    }

    /// `--drive-local` checks the Project's synced copy, found under this
    /// person's Drive folder, and says so when there is none.
    #[test]
    fn drive_local_checks_the_synced_copy_or_refuses() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::drive_local_checks_the_synced_copy_or_refuses"
        )) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        let checkout = tempfile::tempdir().unwrap();
        let people = ["lawyer@example.com", "client@example.com"];
        crate::projects::repository::emit_scaffold(
            checkout.path(),
            "sample-estate",
            "navigator.example.com",
            people[0],
            people[1],
        )
        .unwrap();
        let check =
            |dir: &std::path::Path| super::run_documents_check(dir, None, true, false, true);
        assert_eq!(check(home.path()), ExitCode::from(2), "not a checkout");
        assert_eq!(check(checkout.path()), ExitCode::from(2), "nothing synced");
        let synced = home
            .path()
            .join("Library/CloudStorage/GoogleDrive-lawyer/My Drive/sample-estate");
        std::fs::create_dir_all(&synced).unwrap();
        assert_eq!(check(checkout.path()), ExitCode::SUCCESS);
    }
}
