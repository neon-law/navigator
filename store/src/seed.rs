//! Canonical seed loader: insert the workspace-bundled YAML fixtures
//! (`store/seeds/*.yaml`) into every entity table the schema knows
//! about. Re-running is a no-op on the natural keys of each table.
//!
//! The YAML files use a `lookup_fields: + records:` shape (see
//! `store/seeds/`); this loader resolves nested foreign references
//! (e.g., `entity.entity_type.name`) by looking up rows by their
//! natural key.
//!
//! Both binaries in the workspace go through this module:
//! - `navigator list ...` calls [`seed_canonical`] before reading.
//! - a brand binary calls [`seed_environment`] after migrations on startup,
//!   naming the brand it serves so that brand's own seeds apply too.
//!
//! Seeds come in three layers — canonical, brand, and the sample-matter
//! fixture. [`seed_environment`] documents which reaches a deployment holding
//! real client files and why.

mod module_records;
mod sample_records;

use anyhow::Context as _;

use crate::application_store::ApplicationStore;
use crate::jurisdictions::{self, NewJurisdiction};
pub use model::seed::{
    current_firm_entity_name, EntityRec, JurisdictionRef, OperatorReferencedPersonRef,
};
pub use model::seed::{
    glossary_token, AddressEntityRef, EntityTypeRef, OperatorEntityNameRef, OperatorPersonRef,
    OperatorProjectRef, OperatorProjectReferenceRec, OperatorRelationshipLogRec, PhoneRec,
    SeedPhone, SeedRecords, PROJECT_REFERENCE_LOOKUP_FIELDS,
};
pub use model::seed::{
    parse_address_seed, parse_seed, require_unique, validate_project_references,
    validate_relationship_logs, validate_yaml, OperatorAddressRec, OperatorEntityRec,
    OperatorPersonEntityRoleRec, OperatorPersonProjectRoleRec, PersonRec, SeedModel,
    FIRM_ENTITY_NAME, RENAMED_FIRM_ENTITIES,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Per-entity insert counts for one seed pass.
#[derive(Debug, Default, Clone, Copy)]
pub struct SeedReport {
    pub jurisdictions_inserted: usize,
    pub entity_types_inserted: usize,
    pub entities_inserted: usize,
    pub persons_inserted: usize,
    pub persons_updated: usize,
    pub projects_inserted: usize,
    pub notations_inserted: usize,
    pub assets_inserted: usize,
    pub communications_inserted: usize,
    pub git_repositories_inserted: usize,
    pub questions_inserted: usize,
    pub mailrooms_inserted: usize,
    pub addresses_inserted: usize,
    pub letters_inserted: usize,
    pub answers_inserted: usize,
    pub person_entity_roles_inserted: usize,
    pub person_project_roles_inserted: usize,
    pub credentials_inserted: usize,
    pub templates_inserted: usize,
    pub testimonials_inserted: usize,
    pub social_handles_written: usize,
    pub posts_inserted: usize,
    /// Glossary terms materialized from `docs/glossary/`. Reference
    /// data: environment-blind, upserted by slug on every boot.
    pub glossary_terms_written: usize,
}

impl SeedReport {
    /// One-line summary suitable for CLI output. Reports every entity
    /// even when zero so re-runs make it visible that the pass was
    /// a no-op.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "Seeded: {} jurisdictions, {} entity_types, {} entities, {} persons \
             (+{} role updates), {} projects, {} notations, {} assets, {} communications, \
             {} git_repos, {} questions, \
             {} mailrooms, {} addresses, {} letters, {} answers, \
             {} person_entity_roles, {} person_project_roles, {} credentials, \
             {} templates, {} testimonials, {} social_handles, {} posts, {} glossary_terms.",
            self.jurisdictions_inserted,
            self.entity_types_inserted,
            self.entities_inserted,
            self.persons_inserted,
            self.persons_updated,
            self.projects_inserted,
            self.notations_inserted,
            self.assets_inserted,
            self.communications_inserted,
            self.git_repositories_inserted,
            self.questions_inserted,
            self.mailrooms_inserted,
            self.addresses_inserted,
            self.letters_inserted,
            self.answers_inserted,
            self.person_entity_roles_inserted,
            self.person_project_roles_inserted,
            self.credentials_inserted,
            self.templates_inserted,
            self.testimonials_inserted,
            self.social_handles_written,
            self.posts_inserted,
            self.glossary_terms_written,
        )
    }
}

// ---------- Embedded canonical YAMLs ----------
//
// Bundled at compile time so the installed `navigator` binary is
// self-contained — no runtime lookup of `store/seeds/`.

/// The canonical jurisdiction reference data, embedded at compile time.
/// Exposed so cross-crate reconciliation tests (e.g. `cli`) can assert the
/// path vocabulary in `rules::f110` stays in sync with the seeded rows
/// without reaching into `store`'s private modules.
pub const JURISDICTION_SEED_YAML: &str = canonical::JURISDICTION;

/// The canonical Entity seed, embedded at compile time. Exposed so the
/// cross-crate parity test in `cli` can prove the row this seed writes is
/// named exactly [`FIRM_ENTITY_NAME`] and exactly what `views::brand` prints
/// as the footer's legal entity, without reading `store/seeds/` from disk.
pub const ENTITY_SEED_YAML: &str = canonical::ENTITY;

/// The firm-anchor Entity shipped by the canonical seed.
pub const FIRM_ENTITY_NAMES: &[&str] = &[FIRM_ENTITY_NAME];

/// The Neon Law Firm: a Firm separate from the Firm anchor. On staging with
/// simulated matters it is active and owns the [`NEON_LAW_BRAND`]; elsewhere
/// it stays suspended and the canonical practice keeps that Brand.
pub(crate) const NEON_LAW_FIRM_NAME: &str = "Neon Law";
const SIMULATED_ENTITY_TYPE: &str = "Simulated Organization";
const NEON_LAW_FIRM_ENTITY_ID: Uuid = uuid::uuid!("e2926a11-65a6-4e94-802c-241df3f3d116");
/// The Brand the Neon Law Firm owns on simulated staging (Nick, 2026-12-15).
/// Every other compiled Brand belongs to the canonical practice.
const NEON_LAW_BRAND: &str = "neon";

/// The seeded practice's first Admin DRI (ENG-499). `User.yaml` carries the
/// canonical `role: admin` assignment for this email; [`seed_practice`]
/// resolves the row by it, so the two agree on which person opens the
/// practice's Firm without either spelling the convention twice.
const INITIAL_ADMIN_DRI_EMAIL: &str = "waleed@neonlaw.com";

/// The staging E2E bot person. It never signs in through the IdP — the
/// `/auth/ci/e2e-token` mint door binds short-lived CI sessions to this
/// identity. Canonical so every deployment resolves it the same way; the
/// door 404s unless configured, so the row is inert where no E2E runs.
pub(crate) const E2E_BOT_EMAIL: &str = "jev-e2e-bot@neonlaw.com";

/// The environment variable a white-label operator names their own firm
/// Entity with. Blank or unset falls back to [`FIRM_ENTITY_NAME`] everywhere
/// this is read — `portal::admin::bootstrap_company_from_env` and
/// [`crate::firms::anchor_firm`] agree on the one variable name rather than
/// each spelling it again.
pub const BOOTSTRAP_COMPANY_ENV: &str = "NAVIGATOR_BOOTSTRAP_COMPANY";

/// Which brand's own seeds a boot applies.
///
/// This is the third seed layer, and the only one besides the canonical set
/// that reaches production. The canonical layer is what every deployment
/// shares; the sample-matter fixture is disposable; this layer
/// is the data one brand owns and another must not carry. The Firm's postal
/// identities are the founding case: they are real, they belong in production,
/// and they belong in no other deployment's database.
///
/// A brand binary declares its own value in [`hosting::Site`], so adding a
/// binary is a new variant plus its seed directory rather than a branch in
/// this module. Distinct from `views::brand::BrandKey`, which names a
/// *request's* resolved house brand within one binary rather than the binary
/// itself — a single `neon-server` boot applies one `BrandSeed` regardless of
/// how many `BrandKey`s it serves.
///
/// [`hosting::Site`]: https://docs.rs/portal
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrandSeed {
    /// `neonlaw.com` — Neon Law: the firm, serving the whole site from its
    /// root.
    ///
    /// Rows stay keyed to the entity that owns them, so a further entity is a
    /// further record rather than a further variant.
    Neon,
    /// A white-label tenant deployment, which carries none of our own
    /// entities' data. This is a real value rather than an absent one: a
    /// tenant boot must be a deliberate "seed nothing", not a brand someone
    /// forgot to name.
    Tenant,
}

impl BrandSeed {
    /// The brand's short key, matching `hosting::Site::key`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Neon => "neon",
            Self::Tenant => "tenant",
        }
    }

    /// The brand's own `Mailroom.yaml` as `(contents, path)`, or `None` for a
    /// brand that rents no mail facility of its own.
    const fn mailrooms(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Neon => Some((brand_seeds::NEON_MAILROOM, "neon/Mailroom.yaml")),
            Self::Tenant => None,
        }
    }

    /// The handles the brand holds on each social provider, or `None`.
    const fn social_handles(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Neon => Some((brand_seeds::NEON_SOCIAL_HANDLE, "neon/SocialHandle.yaml")),
            Self::Tenant => None,
        }
    }

    /// The Blog Posts the brand has already published, or `None`.
    const fn posts(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Neon => Some((brand_seeds::NEON_POST, "neon/Post.yaml")),
            Self::Tenant => None,
        }
    }

    /// The brand's own `Address.yaml` as `(contents, path)`, embedded at
    /// compile time, or `None` for a brand that owns no addresses of ours.
    /// The path travels with the contents so a parse error names the file a
    /// reader can open rather than the brand that loaded it.
    const fn addresses(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Neon => Some((brand_seeds::NEON_ADDRESS, "neon/Address.yaml")),
            Self::Tenant => None,
        }
    }
}

/// Per-brand seeds, embedded at compile time exactly like the canonical set
/// so an installed binary carries its own brand's data with no runtime
/// lookup of `store/seeds/`.
mod brand_seeds {
    pub const NEON_MAILROOM: &str = include_str!("../seeds/neon/Mailroom.yaml");
    pub const NEON_ADDRESS: &str = include_str!("../seeds/neon/Address.yaml");
    pub const NEON_SOCIAL_HANDLE: &str = include_str!("../seeds/neon/SocialHandle.yaml");
    pub const NEON_POST: &str = include_str!("../seeds/neon/Post.yaml");
}

/// The disposable sample-matter fixture, embedded like the other layers but
/// kept under `store/seeds/sample/` so a reader and the seed-boundary test can
/// tell a synthetic row from a firm fact by its path. Applied on a `dev`
/// profile only.
mod sample_seeds {
    pub const GIT_REPOSITORY: &str = include_str!("../seeds/sample/GitRepository.yaml");
    pub const MAILROOM: &str = include_str!("../seeds/sample/Mailroom.yaml");
    pub const LETTER: &str = include_str!("../seeds/sample/Letter.yaml");
    pub const ANSWER: &str = include_str!("../seeds/sample/Answer.yaml");
    pub const PERSON_PROJECT_ROLE: &str = include_str!("../seeds/sample/PersonProjectRole.yaml");
}

mod canonical {
    pub const JURISDICTION: &str = include_str!("../seeds/Jurisdiction.yaml");
    pub const ENTITY_TYPE: &str = include_str!("../seeds/EntityType.yaml");
    pub const ENTITY: &str = include_str!("../seeds/Entity.yaml");
    pub const PERSON: &str = include_str!("../seeds/Person.yaml");
    pub const USER: &str = include_str!("../seeds/User.yaml");
    pub const QUESTION: &str = include_str!("../seeds/Question.yaml");
    pub const PERSON_ENTITY_ROLE: &str = include_str!("../seeds/PersonEntityRole.yaml");
    pub const CREDENTIAL: &str = include_str!("../seeds/Credential.yaml");
    pub const TESTIMONIAL: &str = include_str!("../seeds/Testimonial.yaml");
}

pub use rules::template_catalog::{SeededTemplate, SEEDED_TEMPLATES};

/// Wrap a list of records under the YAML's `records:` key. Every seed
/// YAML in `store/seeds/` has the same outer shape.
#[derive(Debug, Deserialize)]
struct Records<T> {
    #[serde(default = "Vec::new")]
    records: Vec<T>,
}

fn parse<T>(yaml: &str, file: &str) -> anyhow::Result<Vec<T>>
where
    T: for<'de> Deserialize<'de>,
{
    let r: Records<T> =
        serde_yaml::from_str(yaml).map_err(|e| anyhow::anyhow!("parse {file}: {e}"))?;
    Ok(r.records)
}

/// The action the reconciler would take for one seed record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileAction {
    #[default]
    New,
    Unchanged,
    Changed,
}

/// The per-record plan returned by seed reconciliation.
#[derive(Debug, Default, Serialize)]
pub struct ReconcileRecord {
    /// The natural-key value that identifies this record in the seed model.
    pub key: String,
    pub action: ReconcileAction,
    /// Fields the import adds or, with `--overwrite`, replaces.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed_fields: Vec<String>,
    /// The jurisdiction an Entity record resolved to, named explicitly so a
    /// document that leaves it out is never silently resolved to one the
    /// operator did not choose (ENG-518). `None` for every other seed model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
    /// Cautions that do not stop the write, such as a new Person whose name
    /// already belongs to another Person (LAW-169, dry run only) or a Person
    /// seed `role` that differs and waits on `--overwrite` (LAW-275).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// The result of reconciling one seed document through the operator API.
#[derive(Debug, Default, Serialize)]
pub struct ReconcileReport {
    pub model: String,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub records: Vec<ReconcileRecord>,
}

/// The authorization facts a reconcile pass needs, resolved by the adapter
/// (`POST /app/api/seed`) from the caller's session so this module stays free
/// of session types — the same split `people_commands::UpdateContext` draws.
///
/// `project_scope` is `None` for an unrestricted (interactive lawyer)
/// session and `Some(code)` for a CI-minted, project-scoped one (ENG-344).
#[derive(Debug, Clone, Copy)]
pub struct ReconcileActor<'a> {
    pub bootstrap_owner_email: Option<&'a str>,
    pub actor_role: crate::persons::Role,
    pub may_change_roles: bool,
    pub project_scope: Option<&'a str>,
    pub dry_run: bool,
    /// The Person the session belongs to, recorded as the actor on a
    /// Relationship Log row. `None` for a session with no person behind it.
    pub actor_person_id: Option<Uuid>,
}

/// A refusal distinguishable from an ordinary parse or validation failure —
/// the caller asked for something outside its session's scope, not
/// something malformed. `reconcile_seed` downcasts to this type to answer
/// `403 scope_violation` rather than `422 invalid_seed`.
#[derive(Debug, thiserror::Error)]
pub enum ScopeViolation {
    /// The session's scope names an endpoint other than the one it was
    /// presented to.
    #[error("this session's scope does not cover this endpoint")]
    EndpointNotScoped,
    /// The session's scope does not list the requested [`SeedModel`].
    #[error("this session's scope does not cover the {0} model")]
    ModelNotScoped(&'static str),
    /// A pull-request CI session is a validation capability, never a live
    /// reconciliation capability. The API checks this before parsing or
    /// dispatching the requested seed.
    #[error("this CI session permits seed validation only: dry_run must be true and overwrite must be false")]
    DryRunOnly,
    /// The session's scope names a project code with no matching `project`
    /// row — the common case while a repository has no live Project yet.
    #[error("no live project carries code {0:?}")]
    UnknownProject(String),
    /// The record exists and is linked to a project other than the one this
    /// session is scoped to. Person-keyed records are linked instead
    /// (ENG-1446); this remains for the scopes that have no link to add.
    #[error("record is linked to a different project than this session's scope")]
    CrossProject,
    /// A scoped session tried to create a new Entity. An Entity's project
    /// link (`project.entity_id`) is set when a project opens against it,
    /// never at Entity-creation, so there is no project-owned link for a
    /// scoped write to originate — only the Entity a project already names
    /// can be reconciled under scope.
    #[error(
        "a scoped session cannot create a new entity; only the entity already \
         linked to its scoped project can be updated"
    )]
    EntityCreateNotScopable,
}

/// The seed record a [`ScopeViolation`] came from, attached as context so
/// the refusal names the record instead of leaving the operator to find it.
/// `position` counts the document's `records` from 1; `key` is the record's
/// identity as its report line would show it (a Person's email, for one).
#[derive(Debug, thiserror::Error)]
#[error("seed record {position} ({key})")]
pub struct RefusedRecord {
    pub position: usize,
    pub key: String,
}

/// Name the record at `index` (0-based) on a [`ScopeViolation`] it raised;
/// every other error passes through unchanged.
fn name_refused_record(error: anyhow::Error, index: usize, key: String) -> anyhow::Error {
    if error.downcast_ref::<ScopeViolation>().is_some() {
        error.context(RefusedRecord {
            position: index + 1,
            key,
        })
    } else {
        error
    }
}

/// Reconcile one seed-shaped YAML document.
///
/// The document must use the same `lookup_fields` / `records` envelope as
/// `store/seeds`. By default an existing lookup match is left untouched; with
/// `overwrite`, the fields represented by that model's seed record replace the
/// existing values. When the actor is in `dry_run` mode, the same lookups and
/// reference checks happen but no write is attempted. The dispatch is typed so
/// this authenticated path shares the same natural-key and write machinery as
/// bootstrap seeding, without permitting a caller to name arbitrary SurrealQL
/// tables or fields.
pub async fn reconcile_yaml(
    application_store: &ApplicationStore,
    model: SeedModel,
    yaml: &str,
    firm_anchor: &str,
    overwrite: bool,
    actor: &ReconcileActor<'_>,
) -> anyhow::Result<ReconcileReport> {
    validate_yaml(model, yaml)?;
    let scope_project = match actor.project_scope {
        Some(code) => Some(
            crate::projects::find_by_code(application_store, code)
                .await?
                .ok_or_else(|| {
                    anyhow::Error::new(ScopeViolation::UnknownProject(code.to_string()))
                })?,
        ),
        None => None,
    };
    if let Some(project) = &scope_project {
        require_seed_admin_project(application_store, actor, project).await?;
    }
    match model {
        SeedModel::Person => {
            reconcile_people(
                application_store,
                yaml,
                overwrite,
                actor,
                scope_project.as_ref(),
            )
            .await
        }
        SeedModel::Entity => {
            reconcile_entities(
                application_store,
                yaml,
                firm_anchor,
                overwrite,
                scope_project.as_ref(),
                actor.dry_run,
            )
            .await
        }
        SeedModel::PersonProjectRole => {
            reconcile_person_project_roles(application_store, yaml, actor, scope_project.as_ref())
                .await
        }
        SeedModel::PersonEntityRole => {
            reconcile_person_entity_roles(application_store, yaml, actor, scope_project.as_ref())
                .await
        }
        SeedModel::Address => {
            reconcile_addresses(application_store, yaml, actor, scope_project.as_ref()).await
        }
        SeedModel::RelationshipLog => {
            reconcile_relationship_logs(application_store, yaml, actor, scope_project.as_ref())
                .await
        }
        SeedModel::ProjectReference => {
            reconcile_project_references(
                application_store,
                yaml,
                firm_anchor,
                actor,
                scope_project.as_ref(),
            )
            .await
        }
        SeedModel::FiduciaryRole => {
            module_records::reconcile_fiduciary_roles(
                application_store,
                yaml,
                overwrite,
                actor,
                scope_project.as_ref(),
            )
            .await
        }
        SeedModel::EstateAsset => {
            module_records::reconcile_estate_assets(
                application_store,
                yaml,
                overwrite,
                actor,
                scope_project.as_ref(),
            )
            .await
        }
        SeedModel::CapTableHolding => {
            module_records::reconcile_cap_table_holdings(
                application_store,
                yaml,
                overwrite,
                actor,
                scope_project.as_ref(),
            )
            .await
        }
        SeedModel::AttorneyRate => {
            anyhow::bail!("Attorney Rate seeds require a Project-scoped PostgreSQL write")
        }
    }
}

/// `person_project_role` scope check for an existing person under a scoped
/// session: a person already linked to the scoped project passes; a person
/// not yet linked to it — linked elsewhere or to nothing — is claimed for
/// the matter by adding the missing participation (ENG-1446). The label
/// follows the person's tier, as a created person's does.
///
/// Linking never widens who may act: the session's authority over the
/// scoped project was already established by `require_seed_admin_project`
/// (security review S1), and the S5 reach guards (`require_seed_reach_person`,
/// `require_seed_reach_entity`) still gate the seams they guard — linking
/// decides nothing a reach guard refuses. `dry_run` plans the
/// reconciliation and links nothing.
async fn authorize_person_project_scope(
    application_store: &ApplicationStore,
    person_id: Uuid,
    role: crate::persons::Role,
    project: &crate::projects::Project,
    dry_run: bool,
) -> anyhow::Result<()> {
    if crate::projects::participation_for_person(application_store, person_id, project.id)
        .await?
        .is_some()
    {
        return Ok(());
    }
    if !dry_run {
        crate::projects::add_participation(
            application_store,
            project.id,
            person_id,
            crate::projects::participation_for_role(role),
        )
        .await?;
    }
    Ok(())
}

/// The rule a Person seed `role` follows (LAW-275). Omitted means `client`
/// on a create and leaves an existing Person's tier alone, so a re-import
/// never demotes anyone. `lawyer` and `clerk` are firm-side tiers: the
/// record's `email` must sit on a domain a Brand approves
/// ([`crate::brand_domains`]). `owner` and `admin` are never seeded; the
/// people editor assigns them under the bootstrap-owner guards. Every record
/// is checked before any is written, so a refused document writes nothing.
async fn check_seed_roles(
    application_store: &ApplicationStore,
    records: &[PersonRec],
) -> anyhow::Result<()> {
    use crate::persons::Role;
    let mut policy = None;
    for rec in records {
        match rec.role {
            None | Some(Role::Client) => {}
            Some(role @ (Role::Owner | Role::Admin)) => anyhow::bail!(
                "person seed {:?}: role `{}` cannot be seeded; seed `client`, `lawyer`, or \
                 `clerk`, and assign owner or admin in the people editor",
                rec.email,
                role.as_str()
            ),
            Some(role @ (Role::Lawyer | Role::Clerk)) => {
                if policy.is_none() {
                    policy = Some(crate::brand_domains::current(application_store).await?);
                }
                let policy = policy.as_ref().expect("policy loaded above");
                if !policy.admits(&rec.email) {
                    anyhow::bail!(
                        "person seed {:?}: role `{}` requires an email on a Brand's domain \
                         (the host of a Brand website URL); approved domains: {}",
                        rec.email,
                        role.as_str(),
                        if policy.is_empty() {
                            "none".to_string()
                        } else {
                            policy.domains().collect::<Vec<_>>().join(", ")
                        }
                    );
                }
            }
        }
    }
    Ok(())
}

/// Whether `actor` may write `role` onto a Person. A live write it may not
/// make is refused rather than silently dropped; a dry run reports it as a
/// warning so a validation-only session can still plan the document.
fn seed_role_authority(
    actor: &ReconcileActor<'_>,
    email: &str,
    role: crate::persons::Role,
) -> anyhow::Result<Option<String>> {
    if actor.may_change_roles && role.authority_rank() <= actor.actor_role.authority_rank() {
        return Ok(None);
    }
    let message = format!(
        "person seed {email:?}: this session cannot assign role `{}`; an Owner or Admin \
         session must import it",
        role.as_str()
    );
    if actor.dry_run {
        Ok(Some(message))
    } else {
        Err(anyhow::anyhow!(message))
    }
}

#[allow(clippy::too_many_lines)]
async fn reconcile_people(
    application_store: &ApplicationStore,
    yaml: &str,
    overwrite: bool,
    actor: &ReconcileActor<'_>,
    scope_project: Option<&crate::projects::Project>,
) -> anyhow::Result<ReconcileReport> {
    let mut report = ReconcileReport {
        model: SeedModel::Person.term().to_string(),
        ..ReconcileReport::default()
    };
    let update_ctx = crate::people_commands::UpdateContext {
        bootstrap_owner_email: actor.bootstrap_owner_email,
        actor_role: actor.actor_role,
        may_change_roles: actor.may_change_roles,
        actor_person_id: actor.actor_person_id,
        // A project-scoped seed session checks each existing person against
        // its matter (`authorize_person_project_scope`) before updating.
        target_on_scoped_matter: actor.project_scope.is_some(),
    };
    let records = parse_seed::<PersonRec>(yaml, SeedModel::Person, &["email"])?;
    check_seed_roles(application_store, &records).await?;
    for (index, rec) in records.into_iter().enumerate() {
        let refused_key = rec.email.clone();
        async {
        let key = rec.email.clone();
        let name = rec.name.clone();
        let wanted_phones = rec.wanted_phones()?;
        let existing = find_person_for_record(application_store, &rec).await?;
        let new_aliases = rec.wanted_aliases(&rec.email, None);
        match existing {
            None => {
                anyhow::ensure!(
                    !rec.name.trim().is_empty(),
                    "`{key}`: no Person has this email, and creating one needs a `name`"
                );
                let mut warnings = Vec::new();
                if let Some(role) = rec
                    .role
                    .filter(|role| *role != crate::persons::Role::Client)
                {
                    warnings.extend(seed_role_authority(actor, &key, role)?);
                }
                if !actor.dry_run {
                    let created = crate::people_commands::create_person(
                        application_store,
                        &crate::people_commands::CreatePersonCommand {
                            name: rec.name,
                            email: rec.email,
                            role: rec
                                .role
                                .map(|role| role.as_str().to_string())
                                .unwrap_or_default(),
                            given_name: None,
                            family_name: None,
                            middle_name: None,
                            notion_user_id: None,
                            firm_id: None,
                        },
                    )
                    .await
                    .map_err(|error| anyhow::anyhow!(error.user_message()))?;
                    record_aliases(application_store, created.id, &new_aliases).await?;
                    record_phones(application_store, created.id, &wanted_phones).await?;
                    if let Some(project) = scope_project {
                        crate::projects::add_participation(
                            application_store,
                            project.id,
                            created.id,
                            crate::projects::participation_for_role(created.role),
                        )
                        .await?;
                    }
                }
                if actor.dry_run {
                    warnings.extend(same_name_warnings(application_store, &name).await?);
                }
                report.created += 1;
                report.records.push(ReconcileRecord {
                    key,
                    action: ReconcileAction::New,
                    warnings,
                    ..ReconcileRecord::default()
                });
            }
            Some(existing) if !overwrite => {
                // A differing role is named, never applied without --overwrite.
                let warnings = rec
                    .role
                    .filter(|role| *role != existing.role)
                    .map(|role| {
                        format!(
                            "this Person's role is `{}`; the record's `{}` applies only with --overwrite",
                            existing.role.as_str(),
                            role.as_str()
                        )
                    })
                    .into_iter()
                    .collect();
                if let Some(project) = scope_project {
                    authorize_person_project_scope(
                        application_store,
                        existing.id,
                        existing.role,
                        project,
                        actor.dry_run,
                    )
                    .await?;
                }
                let additions =
                    additional_phones(application_store, existing.id, &wanted_phones).await?;
                if additions.is_empty() {
                    report.unchanged += 1;
                    report.records.push(ReconcileRecord {
                        key,
                        action: ReconcileAction::Unchanged,
                        warnings,
                        ..ReconcileRecord::default()
                    });
                } else {
                    report.updated += 1;
                    report.records.push(ReconcileRecord {
                        key,
                        action: ReconcileAction::Changed,
                        changed_fields: vec!["phones".to_string()],
                        warnings,
                        ..ReconcileRecord::default()
                    });
                    if !actor.dry_run {
                        record_phones(application_store, existing.id, &additions).await?;
                    }
                }
            }
            Some(existing) => {
                if let Some(project) = scope_project {
                    authorize_person_project_scope(
                        application_store,
                        existing.id,
                        existing.role,
                        project,
                        actor.dry_run,
                    )
                    .await?;
                }
                let mut changed_fields = person_changed_fields(&existing, &rec);
                // The lookup ignores letter case, so a record can match a row
                // whose address differs only in case. That is still a change
                // to write — the address keeps the casing entered — but not a
                // move to another mailbox, so the old spelling is no alias.
                let moves_primary =
                    existing.email.trim().to_lowercase() != rec.email.trim().to_lowercase();
                if existing.email.trim() != rec.email.trim() {
                    changed_fields.push("email".to_string());
                }
                let wanted = rec
                    .wanted_aliases(&rec.email, moves_primary.then_some(existing.email.as_str()));
                // Read the held aliases only when a record names some, so a
                // plain import never depends on the alias store.
                let missing_aliases: Vec<String> = if wanted.is_empty() {
                    wanted
                } else {
                    let held = crate::persons::aliases(application_store, existing.id).await?;
                    wanted
                        .into_iter()
                        .filter(|email| !held.contains(email))
                        .collect()
                };
                if !missing_aliases.is_empty() {
                    changed_fields.push("emails".to_string());
                }
                let missing_phones =
                    missing_phones(application_store, existing.id, &wanted_phones).await?;
                if !missing_phones.is_empty() {
                    changed_fields.push("phones".to_string());
                }
                let mut warnings = Vec::new();
                if let Some(role) = rec.role.filter(|role| *role != existing.role) {
                    warnings.extend(seed_role_authority(actor, &key, role)?);
                }
                if changed_fields.is_empty() {
                    report.unchanged += 1;
                    report.records.push(ReconcileRecord {
                        key,
                        action: ReconcileAction::Unchanged,
                        ..ReconcileRecord::default()
                    });
                } else {
                    report.updated += 1;
                    report.records.push(ReconcileRecord {
                        key,
                        action: ReconcileAction::Changed,
                        changed_fields,
                        warnings,
                        ..ReconcileRecord::default()
                    });
                    if !actor.dry_run {
                        update_person_from_seed(application_store, &existing, rec, &update_ctx)
                            .await?;
                        record_aliases(application_store, existing.id, &missing_aliases).await?;
                        record_phones(application_store, existing.id, &missing_phones).await?;
                    }
                }
            }
        }
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

/// One caution per existing Person whose name equals `name`
/// (case-insensitively). A service-list attorney who changes firms arrives
/// under a new email, and the email-keyed import would otherwise create a
/// second Person for the same human without a word (LAW-169).
async fn same_name_warnings(
    application_store: &ApplicationStore,
    name: &str,
) -> anyhow::Result<Vec<String>> {
    let name = name.trim();
    let namesakes = crate::persons::search(application_store, Some(name), None, 20).await?;
    Ok(namesakes
        .into_iter()
        .filter(|person| person.name.trim().eq_ignore_ascii_case(name))
        .map(|person| {
            format!(
                "a Person named `{}` already exists ({}); importing this email creates a second Person for the same name",
                person.name, person.email
            )
        })
        .collect())
}

async fn update_person_from_seed(
    application_store: &ApplicationStore,
    existing: &crate::persons::Person,
    rec: PersonRec,
    update_ctx: &crate::people_commands::UpdateContext<'_>,
) -> anyhow::Result<()> {
    crate::people_commands::update_person(
        application_store,
        existing.id,
        &crate::people_commands::UpdatePersonCommand {
            // An omitted name keeps the Person's own.
            name: Some(rec.name).filter(|name| !name.trim().is_empty()),
            email: Some(rec.email),
            // Blank keeps the existing tier: an omitted role never demotes.
            role: rec
                .role
                .map(|role| role.as_str().to_string())
                .unwrap_or_default(),
            given_name: None,
            family_name: None,
            middle_name: None,
            notion_user_id: None,
            linkedin_url: None,
            attorney_email: None,
            csrf_token: None,
        },
        update_ctx,
    )
    .await
    .map_err(|error| anyhow::anyhow!(error.user_message()))?;
    if existing.profile_image_url != rec.profile_image_url {
        crate::persons::edit(
            application_store,
            existing.id,
            &crate::persons::PersonEdit {
                profile_image_url: Some(rec.profile_image_url),
                ..crate::persons::PersonEdit::default()
            },
        )
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn reconcile_entities(
    application_store: &ApplicationStore,
    yaml: &str,
    firm_anchor: &str,
    overwrite: bool,
    scope_project: Option<&crate::projects::Project>,
    dry_run: bool,
) -> anyhow::Result<ReconcileReport> {
    let mut report = ReconcileReport {
        model: SeedModel::Entity.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in
        parse_seed::<OperatorEntityRec>(yaml, SeedModel::Entity, &["name", "entity_type_id"])?
            .into_iter()
            .enumerate()
    {
        let refused_key = format!("{} / {}", rec.name, rec.entity_type.name);
        async {
            let entity_type =
                crate::entity_types::find_by_name(application_store, &rec.entity_type.name)
                    .await?
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "entity seed references unknown entity type {:?}",
                            rec.entity_type.name
                        )
                    })?;
            let jurisdiction_name = declared_jurisdiction_name(&rec.name, &rec.entity_type)?;
            let jurisdiction = jurisdictions::find_by_name(application_store, jurisdiction_name)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "entity seed references unknown jurisdiction {jurisdiction_name:?}"
                    )
                })?;
            let existing = crate::entities::find_by_name_and_type(
                application_store,
                &rec.name,
                entity_type.id,
            )
            .await?;
            let mut record = ReconcileRecord {
                key: format!("{} / {}", rec.name, rec.entity_type.name),
                jurisdiction: Some(jurisdiction_name.to_string()),
                ..ReconcileRecord::default()
            };
            record.action = match existing {
                None => {
                    if scope_project.is_some() {
                        return Err(anyhow::Error::new(ScopeViolation::EntityCreateNotScopable));
                    }
                    if !dry_run {
                        crate::entity_commands::create_entity_with_contact(
                            application_store,
                            firm_anchor,
                            &crate::entity_commands::CreateEntityCommand {
                                name: rec.name,
                                entity_type_id: entity_type.id,
                                jurisdiction_id: jurisdiction.id,
                            },
                            rec.phone.as_deref(),
                            rec.url.as_deref(),
                            rec.metadata.as_ref(),
                        )
                        .await
                        .map_err(|error| anyhow::anyhow!(error.user_message()))?;
                    }
                    report.created += 1;
                    ReconcileAction::New
                }
                Some(_) if !overwrite => {
                    report.unchanged += 1;
                    ReconcileAction::Unchanged
                }
                Some(existing) => {
                    if let Some(project) = scope_project {
                        if existing.id != project.entity_id {
                            return Err(anyhow::Error::new(ScopeViolation::CrossProject));
                        }
                    }
                    let changed_fields = entity_changed_fields(&existing, jurisdiction.id, &rec);
                    if changed_fields.is_empty() {
                        report.unchanged += 1;
                        ReconcileAction::Unchanged
                    } else {
                        report.updated += 1;
                        record.changed_fields = changed_fields;
                        if !dry_run {
                            update_entity_from_seed(
                                application_store,
                                existing.id,
                                firm_anchor,
                                jurisdiction.id,
                                rec,
                            )
                            .await?;
                        }
                        ReconcileAction::Changed
                    }
                }
            };
            report.records.push(record);
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

async fn update_entity_from_seed(
    application_store: &ApplicationStore,
    id: Uuid,
    firm_anchor: &str,
    jurisdiction_id: Uuid,
    record: OperatorEntityRec,
) -> anyhow::Result<()> {
    crate::entity_commands::patch_entity(
        application_store,
        id,
        firm_anchor,
        &crate::entity_commands::EntityPatch {
            update: crate::entity_commands::UpdateEntityCommand {
                jurisdiction_id: Some(jurisdiction_id),
                metadata: record.metadata,
                ..Default::default()
            },
            phone: record.phone,
            url: record.url,
        },
    )
    .await
    .map_err(|error| anyhow::anyhow!(error.user_message()))?;
    Ok(())
}

async fn require_seed_admin_project(
    application_store: &ApplicationStore,
    actor: &ReconcileActor<'_>,
    project: &crate::projects::Project,
) -> anyhow::Result<()> {
    // A machine seed session with no person behind it (a CI token bound to
    // one matter) was already pinned to `project` by its caller. Every
    // person must be able to act on the matter as a lawyer: the Owner, an
    // Admin over its firm, or a Lawyer who is on it. Without this a Lawyer
    // could add themselves to any matter by its code (security review S1).
    if actor.actor_person_id.is_none()
        && actor.project_scope.is_some_and(|code| code == project.code)
    {
        return Ok(());
    }
    if !crate::projects::can_access_as_lawyer(
        application_store,
        actor.actor_person_id,
        actor.actor_role,
        project.id,
    )
    .await?
    {
        return Err(ScopeViolation::CrossProject.into());
    }
    Ok(())
}

/// Below Admin, a person-keyed seed write must name the actor or someone on
/// one of the actor's matters (security review S5: a Lawyer could otherwise
/// attach an address to anyone in the deployment).
async fn require_seed_reach_person(
    application_store: &ApplicationStore,
    actor: &ReconcileActor<'_>,
    person_id: uuid::Uuid,
) -> anyhow::Result<()> {
    if actor.actor_role.authority_rank() >= crate::persons::Role::Admin.authority_rank() {
        return Ok(());
    }
    let Some(actor_id) = actor.actor_person_id else {
        return if actor.project_scope.is_some() {
            Ok(())
        } else {
            Err(ScopeViolation::CrossProject.into())
        };
    };
    if actor_id == person_id
        || crate::people_commands::share_a_matter(application_store, actor_id, person_id)
            .await
            .map_err(|error| anyhow::anyhow!(error.user_message()))?
    {
        return Ok(());
    }
    Err(ScopeViolation::CrossProject.into())
}

/// Below Admin, an entity-keyed seed write must name the entity of one of
/// the actor's own matters.
async fn require_seed_reach_entity(
    application_store: &ApplicationStore,
    actor: &ReconcileActor<'_>,
    entity_id: uuid::Uuid,
) -> anyhow::Result<()> {
    if actor.actor_role.authority_rank() >= crate::persons::Role::Admin.authority_rank() {
        return Ok(());
    }
    let Some(actor_id) = actor.actor_person_id else {
        return if actor.project_scope.is_some() {
            Ok(())
        } else {
            Err(ScopeViolation::CrossProject.into())
        };
    };
    for row in crate::projects::participations_for_person(application_store, actor_id).await? {
        let project = crate::projects::find_by_id(application_store, row.project_id).await?;
        if project.is_some_and(|project| project.entity_id == entity_id) {
            return Ok(());
        }
    }
    Err(ScopeViolation::CrossProject.into())
}

async fn reconcile_person_project_roles(
    application_store: &ApplicationStore,
    yaml: &str,
    actor: &ReconcileActor<'_>,
    scope_project: Option<&crate::projects::Project>,
) -> anyhow::Result<ReconcileReport> {
    let mut report = ReconcileReport {
        model: SeedModel::PersonProjectRole.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in parse_seed::<OperatorPersonProjectRoleRec>(
        yaml,
        SeedModel::PersonProjectRole,
        &["person_id", "project_id"],
    )?
    .into_iter()
    .enumerate()
    {
        let key = format!("{} / {}", rec.person.email, rec.project.code);
        let refused_key = key.clone();
        async {
        let person = crate::persons::find_by_any_email(application_store, &rec.person.email)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "person_project_role seed references unknown person email {:?}",
                    rec.person.email
                )
            })?;
        let project = crate::projects::find_by_code(application_store, &rec.project.code)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "person_project_role seed references unknown project code {:?}",
                    rec.project.code
                )
            })?;
        if let Some(scope) = scope_project {
            if project.id != scope.id {
                return Err(anyhow::Error::new(ScopeViolation::CrossProject));
            }
        }
        require_seed_admin_project(application_store, actor, &project).await?;
        let participation = crate::projects::participation_for_role(person.role);
        if crate::projects::participation_for_person(application_store, person.id, project.id)
            .await?
            .is_some()
        {
            report.unchanged += 1;
            report.records.push(ReconcileRecord {
                key,
                action: ReconcileAction::Unchanged,
                ..ReconcileRecord::default()
            });
        } else {
            if !actor.dry_run {
                crate::projects::add_participation(
                    application_store,
                    project.id,
                    person.id,
                    participation,
                )
                .await?;
            }
            report.created += 1;
            let warnings = if participation == "client" {
                vec!["Participation defaults to client because the Person has the client role. If this Person is counsel, set their role before importing the participation.".into()]
            } else {
                Vec::new()
            };
            report.records.push(ReconcileRecord {
                key,
                action: ReconcileAction::New,
                warnings,
                ..ReconcileRecord::default()
            });
        }
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

async fn reconcile_person_entity_roles(
    application_store: &ApplicationStore,
    yaml: &str,
    actor: &ReconcileActor<'_>,
    scope_project: Option<&crate::projects::Project>,
) -> anyhow::Result<ReconcileReport> {
    let mut report = ReconcileReport {
        model: SeedModel::PersonEntityRole.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in parse_seed::<OperatorPersonEntityRoleRec>(
        yaml,
        SeedModel::PersonEntityRole,
        &["person_id", "entity_id"],
    )?
    .into_iter()
    .enumerate()
    {
        let key = format!("{} / {} / {}", rec.person.email, rec.entity.name, rec.role);
        let refused_key = key.clone();
        async {
            let person = crate::persons::find_by_any_email(application_store, &rec.person.email)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "person_entity_role seed references unknown person email {:?}",
                        rec.person.email
                    )
                })?;
            let entity = crate::entities::find_by_name(application_store, &rec.entity.name)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "person_entity_role seed references unknown entity {:?}",
                        rec.entity.name
                    )
                })?;
            if scope_project.is_some_and(|scope| scope.entity_id != entity.id) {
                return Err(anyhow::Error::new(ScopeViolation::CrossProject));
            }
            if crate::entity_roles::find(application_store, person.id, entity.id, &rec.role)
                .await?
                .is_some()
            {
                report.unchanged += 1;
                report.records.push(ReconcileRecord {
                    key,
                    action: ReconcileAction::Unchanged,
                    ..ReconcileRecord::default()
                });
            } else {
                if !actor.dry_run {
                    crate::entity_roles::grant(application_store, person.id, entity.id, &rec.role)
                        .await?;
                }
                report.created += 1;
                report.records.push(ReconcileRecord {
                    key,
                    action: ReconcileAction::New,
                    ..ReconcileRecord::default()
                });
            }
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

/// Append a Relationship Log row about each named Person. The log is
/// append-only, so an identical `(subject, action, detail)` row already on
/// the trail is reported unchanged rather than written twice. Writing a row
/// grants nothing: no `person_project_role`, no `entity_role`. A scoped
/// session may write only about a person already on its Project, and every
/// row it writes carries that Project; a row naming another Project is
/// refused. An unrestricted session records the Project a row names.
async fn reconcile_relationship_logs(
    application_store: &ApplicationStore,
    yaml: &str,
    actor: &ReconcileActor<'_>,
    scope_project: Option<&crate::projects::Project>,
) -> anyhow::Result<ReconcileReport> {
    let mut report = ReconcileReport {
        model: SeedModel::RelationshipLog.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in parse_seed::<OperatorRelationshipLogRec>(
        yaml,
        SeedModel::RelationshipLog,
        &["subject_id", "action", "detail"],
    )?
    .into_iter()
    .enumerate()
    {
        let key = format!("{} / {} / {}", rec.subject.email, rec.action, rec.detail);
        let refused_key = key.clone();
        async {
            let person = crate::persons::find_by_any_email(application_store, &rec.subject.email)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "relationship_log seed references unknown person email {:?}",
                        rec.subject.email
                    )
                })?;
            if let Some(project) = scope_project {
                authorize_person_project_scope(
                    application_store,
                    person.id,
                    person.role,
                    project,
                    actor.dry_run,
                )
                .await?;
            }
            let project_id = match (scope_project, rec.project) {
                (Some(scope), Some(named)) if named.code != scope.code => {
                    return Err(anyhow::Error::new(ScopeViolation::CrossProject));
                }
                (Some(scope), _) => Some(scope.id),
                (None, Some(named)) => Some(
                    crate::projects::find_by_code(application_store, &named.code)
                        .await?
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "relationship_log seed references unknown project code {:?}",
                                named.code
                            )
                        })?
                        .id,
                ),
                (None, None) => None,
            };
            let entry = crate::relationship_logs::NewRelationshipLog {
                actor_person_id: actor.actor_person_id,
                subject_type: crate::relationship_logs::PERSON_SUBJECT.to_string(),
                subject_id: person.id,
                action: rec.action,
                detail: rec.detail,
                project_id,
            };
            if crate::relationship_logs::exists(application_store, &entry).await? {
                report.unchanged += 1;
                report.records.push(ReconcileRecord {
                    key,
                    action: ReconcileAction::Unchanged,
                    ..ReconcileRecord::default()
                });
                return Ok(());
            }
            if !actor.dry_run {
                crate::relationship_logs::record(application_store, &entry).await?;
            }
            report.created += 1;
            report.records.push(ReconcileRecord {
                key,
                action: ReconcileAction::New,
                ..ReconcileRecord::default()
            });
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

/// Reference a counterparty Person or Entity from a Project, granting no
/// participation. The one seed route through which a scoped session may
/// create an Entity — the counterparty organization the matter verified —
/// and only as the referenced party: the Project's own `entity_id` never
/// moves, and no `person_project_role` row is written for a referenced
/// Person. An existing Person or Entity is referenced as it is, whatever
/// Project it belongs to, because a reference changes nothing on the row.
async fn reconcile_project_references(
    application_store: &ApplicationStore,
    yaml: &str,
    firm_anchor: &str,
    actor: &ReconcileActor<'_>,
    scope_project: Option<&crate::projects::Project>,
) -> anyhow::Result<ReconcileReport> {
    let mut report = ReconcileReport {
        model: SeedModel::ProjectReference.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in parse_seed::<OperatorProjectReferenceRec>(
        yaml,
        SeedModel::ProjectReference,
        PROJECT_REFERENCE_LOOKUP_FIELDS,
    )?
    .into_iter()
    .enumerate()
    {
        let party_key = rec.party_key()?;
        let refused_key = party_key.clone();
        async {
        let reason = rec.reason.trim().to_string();
        let project = match (scope_project, rec.project.as_ref()) {
            (Some(scope), Some(named)) if named.code != scope.code => {
                return Err(anyhow::Error::new(ScopeViolation::CrossProject));
            }
            (Some(scope), _) => scope.clone(),
            (None, Some(named)) => crate::projects::find_by_code(application_store, &named.code)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "project_reference seed references unknown project code {:?}",
                        named.code
                    )
                })?,
            (None, None) => anyhow::bail!(
                "project_reference seed record {party_key:?} names no project; add `project: {{ code: <code> }}`"
            ),
        };
        let key = format!("{} / {party_key} / {reason}", project.code);
        let party = resolve_reference_party(
            application_store,
            firm_anchor,
            actor.dry_run,
            rec.person,
            rec.entity,
        )
        .await?;
        let exists = match party {
            Some(party) => {
                crate::project_references::find(application_store, project.id, party, &reason)
                    .await?
                    .is_some()
            }
            None => false,
        };
        if exists {
            report.unchanged += 1;
            report.records.push(ReconcileRecord {
                key,
                action: ReconcileAction::Unchanged,
                ..ReconcileRecord::default()
            });
            return Ok(());
        }
        if let (false, Some(party)) = (actor.dry_run, party) {
            crate::project_references::reference(application_store, project.id, party, &reason)
                .await?;
        }
        report.created += 1;
        report.records.push(ReconcileRecord {
            key,
            action: ReconcileAction::New,
            ..ReconcileRecord::default()
        });
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

/// The row a `project_reference` record names, creating it when absent.
/// `None` only on a dry run whose party does not exist yet: there is nothing
/// to look up, and the plan reports the reference as new.
async fn resolve_reference_party(
    application_store: &ApplicationStore,
    firm_anchor: &str,
    dry_run: bool,
    person: Option<OperatorReferencedPersonRef>,
    entity: Option<EntityRec>,
) -> anyhow::Result<Option<crate::project_references::Party>> {
    match (person, entity) {
        (Some(person), _) => {
            let email = person.email.trim().to_string();
            match crate::persons::find_by_any_email(application_store, &email).await? {
                Some(existing) => Ok(Some(crate::project_references::Party::person(existing.id))),
                None if dry_run => Ok(None),
                None => {
                    let created = crate::people_commands::create_person(
                        application_store,
                        &crate::people_commands::CreatePersonCommand {
                            name: person.name,
                            email,
                            role: String::new(),
                            given_name: None,
                            family_name: None,
                            middle_name: None,
                            notion_user_id: None,
                            firm_id: None,
                        },
                    )
                    .await
                    .map_err(|error| anyhow::anyhow!(error.user_message()))?;
                    Ok(Some(crate::project_references::Party::person(created.id)))
                }
            }
        }
        (None, Some(entity)) => {
            let jurisdiction_name = declared_jurisdiction_name(&entity.name, &entity.entity_type)?;
            let Some(entity_type) =
                crate::entity_types::find_by_name(application_store, &entity.entity_type.name)
                    .await?
            else {
                let names = crate::entity_types::list(application_store, &[])
                    .await?
                    .into_iter()
                    .map(|entity_type| entity_type.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                anyhow::bail!(
                    "project_reference seed references unknown entity type {:?}; accepted for {}: {}",
                    entity.entity_type.name,
                    jurisdiction_name,
                    names
                );
            };
            let jurisdiction = jurisdictions::find_by_name(application_store, jurisdiction_name)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "project_reference seed references unknown jurisdiction {jurisdiction_name:?}"
                    )
                })?;
            match crate::entities::find_by_name_and_type(
                application_store,
                &entity.name,
                entity_type.id,
            )
            .await?
            {
                Some(existing) => Ok(Some(crate::project_references::Party::entity(existing.id))),
                None if dry_run => Ok(None),
                None => {
                    let created = crate::entity_commands::create_entity(
                        application_store,
                        firm_anchor,
                        &crate::entity_commands::CreateEntityCommand {
                            name: entity.name,
                            entity_type_id: entity_type.id,
                            jurisdiction_id: jurisdiction.id,
                        },
                    )
                    .await
                    .map_err(|error| anyhow::anyhow!(error.user_message()))?;
                    Ok(Some(crate::project_references::Party::entity(created.id)))
                }
            }
        }
        (None, None) => {
            anyhow::bail!("project_reference seed record names neither a person nor an entity")
        }
    }
}

/// Reconcile an Address by its owner, street, and postal code.
#[allow(clippy::too_many_lines)]
async fn reconcile_addresses(
    application_store: &ApplicationStore,
    yaml: &str,
    actor: &ReconcileActor<'_>,
    scope_project: Option<&crate::projects::Project>,
) -> anyhow::Result<ReconcileReport> {
    let mut report = ReconcileReport {
        model: SeedModel::Address.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in parse_address_seed(yaml)?.into_iter().enumerate() {
        let person_key = rec.person.as_ref().map(|person| person.email.clone());
        let entity_key = rec.entity.as_ref().map(|entity| entity.name.clone());
        let refused_key = person_key.or(entity_key).unwrap_or_default();
        async {
            let mut new = crate::addresses::NewAddress {
                line1: rec.line1,
                line2: rec.line2,
                city: rec.city,
                region: rec.region,
                postal_code: rec.postal_code,
                country: rec.country,
                ..Default::default()
            };
            let (owner, addresses) = if let Some(person) = rec.person {
                let found = crate::persons::find_by_any_email(application_store, &person.email)
                    .await?
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "address seed references unknown person email {:?}",
                            person.email
                        )
                    })?;
                if let Some(scope) = scope_project {
                    authorize_person_project_scope(
                        application_store,
                        found.id,
                        found.role,
                        scope,
                        actor.dry_run,
                    )
                    .await?;
                }
                require_seed_reach_person(application_store, actor, found.id).await?;
                new.person_id = Some(found.id);
                (
                    person.email,
                    crate::addresses::for_person(application_store, found.id).await?,
                )
            } else {
                let entity = rec
                    .entity
                    .expect("invariant: a parsed address record names exactly one owner");
                let found = if let Some(kind) = entity.entity_type {
                    let kind = crate::entity_types::find_by_name(application_store, &kind.name)
                        .await?
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "address seed references unknown entity type {:?}",
                                kind.name
                            )
                        })?;
                    crate::entities::find_by_name_and_type(application_store, &entity.name, kind.id)
                        .await?
                } else {
                    crate::entities::find_unique_by_name(application_store, &entity.name).await?
                }
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "address seed requires an unambiguous Entity {:?}",
                        entity.name
                    )
                })?;
                if scope_project.is_some_and(|scope| scope.entity_id != found.id) {
                    return Err(anyhow::Error::new(ScopeViolation::CrossProject));
                }
                require_seed_reach_entity(application_store, actor, found.id).await?;
                new.entity_id = Some(found.id);
                (
                    entity.name,
                    crate::addresses::for_entity(application_store, found.id).await?,
                )
            };
            let key = format!("{} / {} {}", owner, new.line1, new.postal_code);
            let existing = addresses.into_iter().any(|address| {
                address.line1 == new.line1 && address.postal_code == new.postal_code
            });
            if existing {
                report.unchanged += 1;
                report.records.push(ReconcileRecord {
                    key,
                    action: ReconcileAction::Unchanged,
                    ..ReconcileRecord::default()
                });
            } else {
                if !actor.dry_run {
                    crate::addresses::create(application_store, &new).await?;
                }
                report.created += 1;
                report.records.push(ReconcileRecord {
                    key,
                    action: ReconcileAction::New,
                    ..ReconcileRecord::default()
                });
            }
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

fn person_changed_fields(existing: &crate::persons::Person, incoming: &PersonRec) -> Vec<String> {
    let mut fields = Vec::new();
    if !incoming.name.trim().is_empty() && existing.name != incoming.name {
        fields.push("name".to_string());
    }
    if existing.profile_image_url != incoming.profile_image_url {
        fields.push("profile_image_url".to_string());
    }
    if incoming.role.is_some_and(|role| role != existing.role) {
        fields.push("role".to_string());
    }
    fields
}

fn entity_changed_fields(
    existing: &crate::entities::Entity,
    jurisdiction_id: Uuid,
    incoming: &OperatorEntityRec,
) -> Vec<String> {
    let mut fields = Vec::new();
    if existing.jurisdiction_id != jurisdiction_id {
        fields.push("jurisdiction".to_string());
    }
    for (name, value, saved) in [
        (
            "phone",
            incoming.phone.as_deref(),
            existing.phone.as_deref(),
        ),
        ("url", incoming.url.as_deref(), existing.url.as_deref()),
    ] {
        if let Some(value) = value {
            let trimmed = value.trim();
            if (!trimmed.is_empty()).then_some(trimmed) != saved {
                fields.push(name.to_string());
            }
        }
    }
    if incoming.metadata.as_ref().is_some_and(|metadata| {
        existing
            .metadata
            .as_ref()
            .and_then(serde_json::Value::as_object)
            != Some(metadata)
    }) {
        fields.push("metadata".to_string());
    }
    fields
}

/// Run the full canonical seed pass against `db`. Each entity table
/// is populated from its corresponding `store/seeds/*.yaml` file.
/// Idempotent: re-running inserts no new rows.
/// Apply the production-safe canonical seed: reference data plus the
/// firm-owned baseline (jurisdictions, entity types, the protected firm
/// [`FIRM_ENTITY_NAME`] Entity and its people, questions, credentials,
/// templates, testimonials). It is **environment-blind** — it
/// runs identically in production, so it must never insert a disposable
/// Project, mailroom, letter, or answer row. Those live in
/// [`seed_sample_portfolio`] and are applied on a `dev` profile only.
pub async fn seed_canonical(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
) -> anyhow::Result<SeedReport> {
    let mut r = SeedReport::default();
    seed_canonical_into(application_store, storage, &mut r, None).await?;
    Ok(r)
}

#[cfg(feature = "test-support")]
pub(crate) async fn seed_notation_catalog(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
) -> anyhow::Result<()> {
    let mut report = SeedReport::default();
    seed_questions(application_store, canonical::QUESTION, &mut report).await?;
    seed_templates(application_store, storage, SEEDED_TEMPLATES, &mut report).await
}

/// Apply the compiled sample-matter fixture on top of the canonical seed.
/// It gives an environment the synthetic matters, their participants, and
/// the reference rows the portal walkthrough needs. Applied on a `dev` profile
/// only. Idempotent: a second run inserts zero duplicates.
pub async fn seed_sample_portfolio(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
) -> anyhow::Result<SeedReport> {
    let mut r = SeedReport::default();
    seed_sample_portfolio_into(
        application_store,
        storage,
        &mut r,
        std::env::var(crate::sample_project::STAGE_ENV)
            .ok()
            .as_deref(),
    )
    .await?;
    Ok(r)
}

/// Apply one brand's own seeds. This is production data, deliberately: the
/// Firm's postal identities are real, and they belong only in the deployment
/// that serves that brand. Idempotent on the same natural keys as every other
/// layer.
///
/// # Errors
///
/// Propagates any store error from the underlying writes.
pub async fn seed_brand(
    application_store: &ApplicationStore,
    brand: BrandSeed,
) -> anyhow::Result<SeedReport> {
    let mut r = SeedReport::default();
    seed_brand_into(application_store, brand, &mut r).await?;
    Ok(r)
}

/// Apply only one brand's social handles and Blog Posts. [`seed_brand`] runs
/// this as its last step; it is separate so a test can hold a Brand's blog
/// without the Firm's entities and mail center.
///
/// # Errors
///
/// A seed that breaks the Post contract, or a store failure.
pub async fn seed_brand_blog(
    application_store: &ApplicationStore,
    brand: BrandSeed,
) -> anyhow::Result<SeedReport> {
    let mut r = SeedReport::default();
    seed_brand_blog_into(application_store, brand, &mut r).await?;
    Ok(r)
}

async fn seed_brand_blog_into(
    application_store: &ApplicationStore,
    brand: BrandSeed,
    r: &mut SeedReport,
) -> anyhow::Result<()> {
    // Handles first: a Post's social link may only name a recorded handle.
    if let Some((yaml, path)) = brand.social_handles() {
        seed_social_handles(application_store, yaml, path, r).await?;
    }
    if let Some((yaml, path)) = brand.posts() {
        seed_posts(application_store, yaml, path, r).await?;
    }
    Ok(())
}

/// The single environment-aware orchestration call, and the three layers it
/// composes.
///
/// 1. The **canonical** seed, on every boot of every brand in every
///    environment: the shared identities, reference data, and catalog.
/// 2. The booting **brand's own** seed, likewise in every environment
///    including production. This is the layer that carries data one brand owns
///    and another must not: `neon` seeds the Firm's own mailboxes, and a
///    white-label tenant seeds none.
/// 3. The disposable **sample-matter fixture**, on a `dev` profile only, so
///    synthetic Project, mail, or answer rows can never reach a deployment
///    holding real files.
///
/// The profile is the whole predicate for layer 3, and
/// [`crate::config::sample_matters`] is **not** consulted here.
/// Staging with simulated matters activates the Neon Law Firm and seats the
/// `neon` Brand there with the known Neon sample Project. The flags do not
/// seed sample Projects on a production-profile deployment.
///
/// Every layer is idempotent, so a reset/recreate that runs this again
/// restores the exact same baseline.
///
/// # Errors
///
/// Propagates any store error from the underlying writes.
pub async fn seed_environment(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    environment: crate::DeploymentEnvironment,
    brand: BrandSeed,
) -> anyhow::Result<SeedReport> {
    seed_environment_with(application_store, storage, environment, brand).await
}

/// [`seed_environment`], with the profile as an argument so a test drives both
/// answers without mutating process environment.
///
/// # Errors
///
/// Propagates any store error from the underlying writes.
pub async fn seed_environment_with(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    environment: crate::DeploymentEnvironment,
    brand: BrandSeed,
) -> anyhow::Result<SeedReport> {
    seed_environment_with_stage(
        application_store,
        storage,
        environment,
        brand,
        std::env::var(crate::sample_project::STAGE_ENV)
            .ok()
            .as_deref(),
    )
    .await
}

/// Apply the deployment seed using sample sources staged by the caller.
///
/// # Errors
///
/// Returns a store or staged source error if the seed cannot be applied.
pub async fn seed_environment_with_stage(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    environment: crate::DeploymentEnvironment,
    brand: BrandSeed,
    sample_stage: Option<&str>,
) -> anyhow::Result<SeedReport> {
    let mut r = SeedReport::default();
    let staging = crate::config::staging_from(|key| std::env::var(key).ok())?;
    let simulated = crate::config::sample_matters(environment)?;
    let simulated_staging = staging && simulated;
    seed_canonical_into(application_store, storage, &mut r, Some(simulated_staging)).await?;
    seed_brand_into(application_store, brand, &mut r).await?;
    if environment != crate::DeploymentEnvironment::Production {
        seed_sample_portfolio_into(application_store, storage, &mut r, sample_stage).await?;
    }
    Ok(r)
}

/// The brand layer runs after [`seed_canonical_into`] because its addresses
/// hang off the canonical firm Entity — `seed_addresses` *skips* a record whose
/// Entity it cannot resolve, so the wrong order would be a silent no-op rather
/// than an error. A brand seeds no Entity of its own: an identity row is a
/// public firm fact in the canonical layer or private runtime data.
async fn seed_brand_into(
    application_store: &ApplicationStore,
    brand: BrandSeed,
    r: &mut SeedReport,
) -> anyhow::Result<()> {
    if let Some((yaml, path)) = brand.mailrooms() {
        seed_mailrooms(application_store, yaml, path, r).await?;
    }
    seed_addresses(application_store, brand, r).await?;
    seed_brand_blog_into(application_store, brand, r).await
}

async fn seed_canonical_into(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    r: &mut SeedReport,
    simulated_staging: Option<bool>,
) -> anyhow::Result<()> {
    seed_jurisdictions(application_store, r).await?;
    seed_entity_types(application_store, r).await?;
    seed_entities(application_store, canonical::ENTITY, "Entity.yaml", r).await?;
    seed_firm_ein(application_store).await?;
    // The practice's Firm needs an existing `role = admin` person for its
    // Admin DRI (ENG-499: creation is atomic with one), so persons and their
    // roles must be seeded first.
    seed_persons(application_store, r).await?;
    seed_user_roles(application_store, canonical::USER, r).await?;
    // `seed_practice` resolves/creates the practice Firm, then migrates the
    // compiled house-brand keys into `brand` rows scoped to it before
    // attaching each one: `store::firms::attach_brand` validates a key
    // against this table now, not the closed `CLOSED_BRAND_KEYS` array
    // (ENG-496), and every row it creates must already carry that Firm's id
    // (ENG-659).
    let neon_law = seed_neon_law_firm(application_store, r, simulated_staging).await?;
    seed_practice(application_store, neon_law.id, simulated_staging).await?;
    seed_firm_memberships(application_store, SeedMembers::Seeded).await?;
    seed_e2e_bot_intake_access(application_store).await?;
    seed_questions(application_store, canonical::QUESTION, r).await?;
    seed_person_entity_roles(application_store, canonical::PERSON_ENTITY_ROLE, r).await?;
    seed_credentials(application_store, r).await?;
    seed_templates(application_store, storage, SEEDED_TEMPLATES, r).await?;
    seed_testimonials(application_store, canonical::TESTIMONIAL, r).await?;
    seed_glossary_terms(application_store, r).await?;
    Ok(())
}

async fn seed_sample_portfolio_into(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    r: &mut SeedReport,
    sample_stage: Option<&str>,
) -> anyhow::Result<()> {
    seed_mailrooms(
        application_store,
        sample_seeds::MAILROOM,
        "sample/Mailroom.yaml",
        r,
    )
    .await?;
    seed_role_matrix_sample(
        application_store,
        storage,
        r,
        sample_stage,
        &bootstrap_owner_email(),
    )
    .await?;
    seed_firm_memberships(application_store, SeedMembers::Everyone).await?;
    seed_git_repositories(application_store, r).await?;
    seed_letters(application_store, r).await?;
    seed_answers(application_store, r).await?;
    seed_person_project_roles(application_store, sample_seeds::PERSON_PROJECT_ROLE, r).await?;
    seed_project_firm_ownership(application_store).await?;
    seed_fixture_intake_access(application_store).await?;
    seed_sample_invoices(application_store).await?;
    Ok(())
}

/// One trailing-30-day Stripe invoice per sample matter (ENG-591), invented
/// exactly like every other row this table carries, so the local Firm show
/// page's invoice graphs have something to draw. One is fully paid, two are
/// partly paid, and one is unpaid, one per matter's house brand.
async fn seed_sample_invoices(application_store: &ApplicationStore) -> anyhow::Result<()> {
    use crate::matter_invoices::{self, NewPayment, NewRecord, Source, Status};
    let today = chrono::Utc::now().date_naive();
    for (matter, amount_cents, paid_cents, days_ago) in [
        (&SAMPLE_MATTERS[0], 480_000_i64, 480_000_i64, 3_i64),
        (&SAMPLE_MATTERS[1], 250_000_i64, 0_i64, 10_i64),
        (&SAMPLE_MATTERS[2], 120_000_i64, 60_000_i64, 20_i64),
        (&SAMPLE_MATTERS[3], 735_000_i64, 500_000_i64, 6_i64),
    ] {
        let Some(project) = crate::projects::find_by_name(application_store, matter.name).await?
        else {
            continue;
        };
        let issued_on = today - chrono::Duration::days(days_ago);
        let invoice = matter_invoices::record(
            project.id,
            None,
            &NewRecord {
                source: Source::Stripe,
                external_id: format!("in_sample{}", matter.code.replace('-', "")),
                amount_cents,
                currency: "USD".to_string(),
                status: Status::Sent,
                reference: Some(format!("Sample invoice for {}", matter.code)),
                issued_on: Some(issued_on),
                due_on: None,
                payer: None,
                memo: None,
                client_visible: true,
                receipt_document_id: None,
            },
        )
        .await?;
        if paid_cents > 0 {
            matter_invoices::record_payment(
                project.id,
                invoice.id,
                None,
                &NewPayment {
                    amount_cents: paid_cents,
                    received_on: issued_on,
                    source: Source::Stripe,
                    external_id: Some(format!("py_sample{}", matter.code.replace('-', ""))),
                    payer: None,
                    memo: None,
                    client_visible: true,
                },
            )
            .await?;
        }
    }
    Ok(())
}

/// One sample matter the development and staging fixture carries.
///
/// Four of these ship. Each is a whole matter — a client Entity, a Project
/// code that is also its portal's URL segment, the practice it demonstrates,
/// and the public repository whose Vite bundle mounts on it — so adding a
/// fifth is a row here rather than a fifth branch through the seed.
///
/// **Everything in this table is invented.** No client, matter, dispute, or
/// estate named here corresponds to a real one, which is the whole reason the
/// fixture may be published to a deployment anyone can reach.
struct SampleMatter {
    /// The Project code, which is also the URL segment its portal mounts under
    /// at `/app/projects/{code}/portal/`.
    code: &'static str,
    /// The matter as a reader sees it named.
    name: &'static str,
    /// The client Entity this matter is opened for.
    client_entity: &'static str,
    /// Whether that client is a person or a company. The two `Entity` shapes
    /// the fixture needs, resolved against the seeded entity types.
    client_kind: SampleClientKind,
    /// The practice the matter demonstrates, rendered as the Project's
    /// description.
    description: &'static str,
    /// The repository that declares this matter's pages and Drafts.
    ///
    /// Recorded on the Project rather than compiled into the command that
    /// clones it, so each sample matter demonstrates the real mechanism: a
    /// Project names its own repository, on whatever forge hosts it.
    repository_url: &'static str,
    /// Which house brand's storefront this matter was opened through — a
    /// closed key from `views::brand::BrandKey`. The sample matters carry
    /// registered values so the local fixture exercises the brand registry.
    brand: &'static str,
}

/// Which seeded entity type a sample matter's client resolves to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleClientKind {
    /// A natural person — the individual plaintiff, the heir, and the spouse.
    Human,
    /// A Nevada C-Corp — the company that engages the firm as outside counsel.
    Company,
}

impl SampleClientKind {
    /// The seeded `entity_types.name` this kind resolves to.
    const fn entity_type(self) -> &'static str {
        match self {
            Self::Human => "Human",
            Self::Company => "C-Corp",
        }
    }
}

/// The sample matters, in the order a reader meets them.
///
/// They are deliberately different shapes of legal work, because one matter
/// could only ever demonstrate one: a dispute in front of a court, a company
/// on a monthly retainer, an estate plan, and a contested divorce carried
/// through decree into post-decree motion practice over retirement orders.
/// Each belongs to its own Brand. The fixture Client participates in every
/// one and sees each matter on its Brand's portal.
const SAMPLE_MATTERS: &[SampleMatter] = &[
    SampleMatter {
        code: SAMPLE_LITIGATION_CODE,
        name: "Cruller v. Prine",
        client_entity: "Dermot Cruller",
        client_kind: SampleClientKind::Human,
        description: "trespass to land, and rescission of the doughnut instrument",
        repository_url: "https://github.com/neon-law/sample-litigation",
        brand: "neon",
    },
    SampleMatter {
        code: SAMPLE_TRANSACTIONAL_CODE,
        name: "Widget Works — Outside Counsel",
        client_entity: "Widget Works, Inc.",
        client_kind: SampleClientKind::Company,
        description: "employment agreements and contract review on a monthly retainer",
        repository_url: "https://github.com/neon-law/sample-transactional",
        brand: "guieb-shook",
    },
    SampleMatter {
        code: SAMPLE_ESTATE_CODE,
        name: "Estate of Bigfoot",
        client_entity: "Littlefoot",
        client_kind: SampleClientKind::Human,
        description: "probate of an estate with no will, brought by one of four children",
        repository_url: "https://github.com/neon-law/sample-estate",
        brand: "vesta",
    },
    SampleMatter {
        code: SAMPLE_DIVORCE_CODE,
        name: "Tansy v. Tansy",
        client_entity: "Juniper Tansy",
        client_kind: SampleClientKind::Human,
        description: "a contested divorce with two children, past decree and set for an \
                      evidentiary hearing on the orders dividing the retirement plans",
        repository_url: "https://github.com/neon-law/sample-divorce",
        brand: "daybridge",
    },
];

/// The environment variable naming the deployment's bootstrap owner.
pub const BOOTSTRAP_OWNER_EMAIL_ENV: &str = "NAVIGATOR_BOOTSTRAP_OWNER_EMAIL";

/// The bootstrap owner a tier falls back to when it configures none — the KIND
/// Rauthy fixture's Owner, so a local sample matter's DRI is an account a
/// developer can sign in as.
const DEFAULT_BOOTSTRAP_OWNER_EMAIL: &str = "owner@neonlaw.com";

/// The email of the identity that owns this deployment.
///
/// The same variable the OIDC callback reads to decide which unseeded identity
/// may create itself as `owner`, so the sample portfolio's accountable lawyer
/// and the deployment's bootstrap identity cannot drift apart. A blank value is
/// treated as unset rather than as an empty address.
#[must_use]
pub fn bootstrap_owner_email() -> String {
    bootstrap_owner_email_from(std::env::var(BOOTSTRAP_OWNER_EMAIL_ENV).ok())
}

fn bootstrap_owner_email_from(configured: Option<String>) -> String {
    configured
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_BOOTSTRAP_OWNER_EMAIL.to_string())
}

/// The disputes matter's Project code, and therefore its portal's URL segment.
///
/// Exposed because the browser walkthrough and the `dev sample-project` command
/// both name the matter they drive, and a code that drifted between the seed
/// and either of them would 404 at the mount rather than fail a test.
pub const SAMPLE_LITIGATION_CODE: &str = "sample-litigation";

/// The transactional matter's Project code.
pub const SAMPLE_TRANSACTIONAL_CODE: &str = "sample-transactional";

/// The estate matter's Project code.
pub const SAMPLE_ESTATE_CODE: &str = "sample-estate";

/// The divorce matter's Project code.
pub const SAMPLE_DIVORCE_CODE: &str = "sample-divorce";

/// Look up one sample matter by its Project code.
#[must_use]
pub fn sample_matter_codes() -> Vec<&'static str> {
    SAMPLE_MATTERS.iter().map(|matter| matter.code).collect()
}

/// Every sample matter's caption, in table order.
///
/// Exposed so a test asserting what a participant sees can derive the list
/// rather than restate it: a new matter would otherwise silently narrow
/// what those tests check to the ones they were written against.
#[must_use]
pub fn sample_matter_names() -> Vec<&'static str> {
    SAMPLE_MATTERS.iter().map(|matter| matter.name).collect()
}

/// Every sample matter's client Entity name, in table order.
#[must_use]
pub fn sample_matter_clients() -> Vec<&'static str> {
    SAMPLE_MATTERS
        .iter()
        .map(|matter| matter.client_entity)
        .collect()
}

/// The public repository whose bundle mounts on one sample matter, or
/// `None` for a code that names no sample matter.
#[must_use]
pub fn sample_matter_repository(code: &str) -> Option<&'static str> {
    SAMPLE_MATTERS
        .iter()
        .find(|matter| matter.code == code)
        .map(|matter| matter.repository_url)
}

/// Seed the sample matters every fixture login lands on, with a participant
/// for each firm and client tier so the same projects can be opened through
/// every lens the KIND Rauthy fixture signs in as — including Owner, who
/// carries a firm-side row so they appear in an Owner's participation-scoped
/// `/app/projects` list.
///
/// Idempotent.
async fn seed_role_matrix_sample(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    report: &mut SeedReport,
    sample_stage: Option<&str>,
    dri_email: &str,
) -> anyhow::Result<()> {
    let nevada = jurisdictions::find_by_name(application_store, "Nevada")
        .await?
        .ok_or_else(|| anyhow::anyhow!("seed: jurisdiction `Nevada` must be seeded first"))?;

    // One person per tier, matching the KIND Rauthy fixture's five accounts.
    let owner_id = ensure_dev_person(
        application_store,
        report,
        "Olive Owner",
        "owner@neonlaw.com",
        crate::persons::Role::Owner,
    )
    .await?;
    // The Admin Person exists so the fixture account can sign in; it is
    // deliberately given no participation on any of these matters (see below),
    // so its id is not bound.
    ensure_dev_person(
        application_store,
        report,
        "Ada Admin",
        "admin@neonlaw.com",
        crate::persons::Role::Admin,
    )
    .await?;
    let lawyer_id = ensure_dev_person(
        application_store,
        report,
        "Lawrence Lawyer",
        "lawyer@neonlaw.com",
        crate::persons::Role::Lawyer,
    )
    .await?;
    let clerk_id = ensure_dev_person(
        application_store,
        report,
        "Clara Clerk",
        "clerk@neonlaw.com",
        crate::persons::Role::Clerk,
    )
    .await?;
    let client_id = ensure_dev_person(
        application_store,
        report,
        "Cleo Client",
        "client@neonlaw.com",
        crate::persons::Role::Client,
    )
    .await?;

    // The lawyer DRI is the deployment's bootstrap owner — the one identity a
    // deployment is guaranteed to have, created on first login when nothing else
    // is seeded. A local tier resolves it to the fixture Owner, so the
    // accountable side of a sample matter stays an account a developer can
    // sign in as.
    let dri_id = if dri_email.eq_ignore_ascii_case("owner@neonlaw.com") {
        owner_id
    } else {
        ensure_dev_person(
            application_store,
            report,
            "Navigator Owner",
            dri_email,
            crate::persons::Role::Owner,
        )
        .await?
    };

    let cast = FixtureCast {
        owner: owner_id,
        lawyer: lawyer_id,
        clerk: clerk_id,
        client: client_id,
        dri: dri_id,
    };
    for matter in SAMPLE_MATTERS {
        open_sample_matter(
            application_store,
            storage,
            report,
            matter,
            &cast,
            nevada.id,
            sample_stage,
        )
        .await?;
    }
    Ok(())
}

/// The four fixture accounts that get a participation row on every sample
/// matter, resolved once.
///
/// Admin is deliberately absent, and its absence is the point — see
/// [`open_sample_matter`]. Grouping the four into one value is what keeps the
/// per-matter half a readable argument list rather than seven positional ids.
struct FixtureCast {
    owner: Uuid,
    lawyer: Uuid,
    clerk: Uuid,
    client: Uuid,
    /// The lawyer DRI on every sample matter: the deployment's bootstrap
    /// owner. Equal to `owner` when that identity *is* the fixture Owner, which
    /// is the local default.
    dri: Uuid,
}

/// Open one sample matter: its client Entity, its Project, its repository
/// pointer, its participation rows, its two DRIs, the records its declared
/// pages read (with its staged pages and Drafts, when staged).
///
/// Split from [`seed_role_matrix_sample`] because the two halves answer
/// different questions — who the fixture accounts are, and what one matter is —
/// and only the second one repeats.
async fn open_sample_matter(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    report: &mut SeedReport,
    matter: &SampleMatter,
    cast: &FixtureCast,
    jurisdiction_id: Uuid,
    sample_stage: Option<&str>,
) -> anyhow::Result<()> {
    let FixtureCast {
        owner: owner_id,
        lawyer: lawyer_id,
        clerk: clerk_id,
        client: client_id,
        dri: dri_id,
    } = *cast;
    {
        let entity_type =
            crate::entity_types::find_by_name(application_store, matter.client_kind.entity_type())
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "seed: entity_type `{}` must be seeded first",
                        matter.client_kind.entity_type()
                    )
                })?;
        let entity_id = ensure_dev_entity(
            application_store,
            report,
            matter.client_entity,
            entity_type.id,
            jurisdiction_id,
        )
        .await?;
        let project_id = ensure_dev_project(
            application_store,
            report,
            matter.code,
            matter.name,
            entity_id,
            matter.description,
            matter.brand,
        )
        .await?;

        crate::projects::set_repository_url(
            application_store,
            project_id,
            Some(matter.repository_url),
        )
        .await?;

        // Client side and firm side. The disclosed lawyer is what lets the
        // supervised Clerk resolve the matter.
        ensure_participation(application_store, report, project_id, client_id, "client").await?;
        ensure_participation(application_store, report, project_id, lawyer_id, "lawyer").await?;
        ensure_participation(application_store, report, project_id, clerk_id, "clerk").await?;
        // Owner gets a firm-side row so the demo matters appear in the Owner's
        // own list: since ENG-81 the whole matter surface — `/app/projects` and
        // `/app/projects/{code}` alike — is participation-scoped for every tier,
        // with no privileged bypass.
        ensure_participation(application_store, report, project_id, owner_id, "owner").await?;
        // The DRI needs a participation row of its own: the matter surface is
        // participation-scoped for every tier, so accountability without
        // participation would name a DRI who cannot open the matter.
        if dri_id != owner_id {
            ensure_participation(application_store, report, project_id, dri_id, "owner").await?;
        }
        // Admin deliberately gets **no** row. These matters are what an
        // administrator who was never assigned to a matter looks like, which is
        // the ENG-81 decision made visible: privileged reach is a place you
        // navigate to (`/app/admin`, which reads and writes the participation
        // ledger), not a silent widening of a shared route. Because one row
        // gates both the list and the detail view, this is also why none of
        // these appear in an admin's `/app/projects` list — the absence is the
        // point, not an oversight.
        // The lawyer DRI is the deployment's bootstrap owner — the one identity
        // a deployment is guaranteed to have, created on first login when
        // nothing else is seeded. Naming it rather than the fixture lawyer keeps
        // the accountable side of every sample matter pointing at whoever
        // actually runs the deployment.
        crate::projects::designate_dri(
            application_store,
            project_id,
            dri_id,
            crate::projects::DriSide::Lawyer,
        )
        .await?;
        crate::projects::designate_dri(
            application_store,
            project_id,
            client_id,
            crate::projects::DriSide::Client,
        )
        .await?;

        // The rows each declared page reads, and — when a source is staged —
        // the pages and Drafts themselves.
        let project = crate::projects::find_by_id(application_store, project_id)
            .await?
            .context(format!("seed: Project `{}` vanished", matter.code))?;
        sample_records::seed(
            application_store,
            storage,
            &project,
            lawyer_id,
            jurisdiction_id,
            |_| sample_stage.map(str::to_owned),
        )
        .await?;
    }
    Ok(())
}

async fn ensure_dev_person(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
    name: &str,
    email: &str,
    role: crate::persons::Role,
) -> anyhow::Result<Uuid> {
    let existing = crate::persons::find_by_any_email(application_store, email).await?;
    let row = crate::persons::find_or_create(
        application_store,
        &crate::persons::NewPerson::with_role(name, email, role),
    )
    .await?;
    if existing.is_none() {
        report.persons_inserted += 1;
        return Ok(row.id);
    }
    if row.name != name || row.role != role {
        crate::persons::edit(
            application_store,
            row.id,
            &crate::persons::PersonEdit {
                name: Some(name.into()),
                role: Some(role),
                ..crate::persons::PersonEdit::default()
            },
        )
        .await?;
        report.persons_updated += 1;
    }
    Ok(row.id)
}

/// Idempotently ensure one sample matter's client Entity, of whatever type
/// that matter's client is. The type is a parameter rather than fixed to
/// `Human` because the fixture carries a company client as well as two people,
/// and a company engaging outside counsel is a different Entity shape from an
/// individual plaintiff.
async fn ensure_dev_entity(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
    name: &str,
    entity_type_id: Uuid,
    jurisdiction_id: Uuid,
) -> anyhow::Result<Uuid> {
    if let Some(row) =
        crate::entities::find_by_name_and_type(application_store, name, entity_type_id).await?
    {
        // Same repair as `seed_entities`: a persisted row's
        // `jurisdiction_id` may name a jurisdiction the reset local
        // engine no longer holds, and the engine never validated it.
        if row.jurisdiction_id != jurisdiction_id {
            crate::entities::repoint_jurisdiction(application_store, row.id, jurisdiction_id)
                .await?;
        }
        return Ok(row.id);
    }
    let row = crate::entities::create(
        application_store,
        &new_entity(name, entity_type_id, jurisdiction_id),
    )
    .await?;
    report.entities_inserted += 1;
    Ok(row.id)
}

/// The write shape every seeded Entity shares.
///
/// The firm's own row is the reason this is a helper rather than a
/// literal: it must carry `firm_anchor_key`, or the seeded firm would be
/// forkable through `entity_commands` — the guard reads the key, and a
/// row seeded without one leaves the `entity_firm_anchor` index free.
/// The shipped defaults stand in for the configured anchor here because
/// `is_firm_anchor` protects them under every configuration, and the
/// canonical seed ships exactly the firm anchors [`FIRM_ENTITY_NAMES`]
/// names.
fn new_entity(
    name: &str,
    entity_type_id: Uuid,
    jurisdiction_id: Uuid,
) -> crate::entities::NewEntity {
    crate::entities::NewEntity {
        name: name.to_string(),
        entity_type_id,
        jurisdiction_id,
        phone: None,
        url: None,
        accounting_contact_id: None,
        firm_anchor_key: FIRM_ENTITY_NAMES
            .iter()
            .find_map(|configured| crate::entity_commands::firm_anchor_key(configured, name)),
    }
}

async fn ensure_dev_project(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
    code: &str,
    name: &str,
    entity_id: Uuid,
    description: &str,
    brand: &str,
) -> anyhow::Result<Uuid> {
    // Matter Pages must inherit their actual Brand owner's Firm at creation.
    let firm_id = crate::firms::firm_id_for_brand_key(application_store, brand)
        .await?
        .ok_or_else(|| anyhow::anyhow!("sample Brand has no Firm ownership seat"))?;
    let input = crate::projects::NewProject {
        code: code.to_string(),
        name: name.to_string(),
        status: "open".to_string(),
        brand: brand.to_string(),
        entity_id,
        firm_id: Some(firm_id),
        // A dev matter's governing jurisdiction is a lawyer's call, so the
        // seed leaves it unset rather than asserting one.
        jurisdiction_id: None,
        description: Some(description.to_string()),
    };
    let row = match crate::projects::find_by_code(application_store, code).await? {
        Some(existing) => {
            crate::projects::upsert_with_id(application_store, existing.id, &input).await?
        }
        None => {
            crate::projects::find_or_create_by_code(application_store, Uuid::now_v7(), &input)
                .await?
        }
    };
    report.projects_inserted += 1;
    Ok(row.id)
}

/// Idempotently record one person's participation on a project.
async fn ensure_participation(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
    project_id: Uuid,
    person_id: Uuid,
    participation: &str,
) -> anyhow::Result<()> {
    if let Some(row) =
        crate::projects::participation_for_person(application_store, person_id, project_id).await?
    {
        // Restore the seeded participation if a persisted database drifted it:
        // the client/lawyer visibility this fixture demonstrates depends on the
        // exact value, so a stale `paralegal` or blank row must be reconciled.
        if row.participation != participation {
            crate::projects::update_participation(
                application_store,
                row.id,
                person_id,
                participation,
            )
            .await?;
        }
        return Ok(());
    }
    ensure_project_participation(application_store, project_id, person_id, participation).await?;
    report.person_project_roles_inserted += 1;
    Ok(())
}

/// Reconcile one participation row in the Surreal ledger. Split out because
/// the memory-backed local engine resets with its pod, so this must
/// converge whether the row is already there or not.
async fn ensure_project_participation(
    application_store: &ApplicationStore,
    project_id: Uuid,
    person_id: Uuid,
    participation: &str,
) -> anyhow::Result<()> {
    match crate::projects::participation_for_person(application_store, person_id, project_id)
        .await?
    {
        Some(existing) if existing.participation == participation => Ok(()),
        Some(existing) => {
            crate::projects::update_participation(
                application_store,
                existing.id,
                person_id,
                participation,
            )
            .await?;
            Ok(())
        }
        None => {
            match crate::projects::add_participation(
                application_store,
                project_id,
                person_id,
                participation,
            )
            .await
            {
                Ok(_) => Ok(()),
                // `person_project_role_pair` is UNIQUE, so a concurrent seed
                // may have filed this pair between the read above and this
                // write. Losing that race is not an error — adopt the winner's
                // row and reconcile its value, the same settle-on-one-row
                // contract `find_or_create_by_code` gives the project itself.
                Err(crate::projects::ProjectStoreError::DuplicateParticipation) => {
                    let winner = crate::projects::participation_for_person(
                        application_store,
                        person_id,
                        project_id,
                    )
                    .await?;
                    if let Some(winner) = winner.filter(|row| row.participation != participation) {
                        crate::projects::update_participation(
                            application_store,
                            winner.id,
                            person_id,
                            participation,
                        )
                        .await?;
                    }
                    Ok(())
                }
                Err(err) => Err(err.into()),
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct TemplateFrontmatter {
    #[serde(default)]
    code: Option<String>,
    title: String,
    #[serde(default)]
    description: Option<String>,
    start_path: Option<String>,
    confidential: Option<bool>,
    respondent_type: String,
    /// forms-registry code of the government form this template fills
    /// (`form: nv__llc_formation`); absent for Typst-rendered
    /// templates.
    #[serde(default)]
    form: Option<String>,
    /// Declared notation kind (`retainer`/`letter`/`filing`) from the
    /// `kind:` key; `None` until declared.
    #[serde(default)]
    kind: Option<String>,
}

/// Template codes in the shared seeded catalog, derived from its file names.
pub fn seeded_template_codes() -> anyhow::Result<Vec<String>> {
    SEEDED_TEMPLATES
        .iter()
        .map(|template| template_code(template.label).map(str::to_string))
        .collect()
}

/// Metadata for a public Template in the bundled shared catalog.
#[derive(Debug, serde::Serialize)]
pub struct PublicTemplate {
    pub code: String,
    pub title: String,
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_path: Option<String>,
}

/// List bundled Templates explicitly marked public, without bodies or questionnaires.
pub fn public_seeded_templates() -> anyhow::Result<Vec<PublicTemplate>> {
    public_templates(SEEDED_TEMPLATES)
}

fn public_templates(sources: &[SeededTemplate]) -> anyhow::Result<Vec<PublicTemplate>> {
    let mut templates = Vec::new();
    for template in sources {
        let (frontmatter, _) = split_template(template.markdown)
            .ok_or_else(|| anyhow::anyhow!("{}: missing frontmatter", template.label))?;
        let metadata: TemplateFrontmatter = serde_yaml::from_str(frontmatter)?;
        if metadata.confidential == Some(false) {
            templates.push(PublicTemplate {
                code: template_code(template.label)?.to_owned(),
                title: metadata.title,
                description: metadata.description,
                start_path: metadata.start_path,
            });
        }
    }
    templates.sort_by(|a, b| a.title.cmp(&b.title).then(a.code.cmp(&b.code)));
    Ok(templates)
}

/// The bundled, full-fidelity source (frontmatter included) for a seeded
/// template code, or `None` for a code the seed does not ship.
///
/// `seed_templates` stores a seeded Template's body *without* its
/// frontmatter, so any reader that needs the stored bytes' frontmatter —
/// e.g. the `signers:` declaration the send flow parses — must recover it
/// from here, the same way the questionnaire resolves a seeded template's
/// definition from the bundled spec rather than the stored body.
#[must_use]
pub fn seeded_template_markdown(code: &str) -> Option<&'static str> {
    SEEDED_TEMPLATES.iter().find_map(|template| {
        (template_code(template.label).is_ok_and(|seeded| seeded == code))
            .then_some(template.markdown)
    })
}

/// The `code@version` Clause sources the seeded shared Template `code` pins,
/// when `stored_body` is exactly the body [`seed_canonical`] stores for it.
///
/// The seed stores a Template's body without its frontmatter, so the
/// `clause_sources:` that [`rules::clauses::compile`] wrote there are not in
/// the stored bytes. They are recovered from the bundled source this binary
/// seeds. A body that is not byte-identical to that seed's (an older version,
/// or a code the seed does not ship) yields `None`.
#[must_use]
pub fn seeded_clause_sources(code: &str, stored_body: &str) -> Option<Vec<String>> {
    let template = SEEDED_TEMPLATES
        .iter()
        .find(|template| template_code(template.label).is_ok_and(|seeded| seeded == code))?;
    let composed = rules::clauses::compile(template.markdown).ok()?;
    let (_, body) = split_template(&composed)?;
    (normalized_body_bytes(body).as_ref() == stored_body.as_bytes())
        .then(|| rules::clauses::pinned_sources(&composed))
}

fn template_code(label: &str) -> anyhow::Result<&str> {
    std::path::Path::new(label)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|stem| !stem.is_empty())
        .ok_or_else(|| anyhow::anyhow!("{label}: template path has no filename stem"))
}

/// Split a notation template's markdown into `(frontmatter, body)`.
/// The frontmatter is the YAML between the opening and closing `---`
/// markers; the body is everything after.
///
/// Accepts both LF and CRLF line endings, mirroring
/// `rules::frontmatter::extract`. The two parsers exist for different
/// call paths — that one validates other repositories' files, this one
/// splits the templates bundled into this binary — but they read the
/// same delimiters and must agree about them.
///
/// The CRLF arm is not hypothetical. These templates reach the parser
/// through `include_str!`, which reads the working tree at compile
/// time, so the line endings of whichever checkout compiled the binary
/// are baked in with no runtime opportunity to normalise. Git for
/// Windows defaults to `core.autocrlf=true` and the tree carries no
/// `.gitattributes`, so a Windows checkout materialises every template
/// with `\r\n`; probing only for `\n` made this return `None` for all
/// of them, and both callers turn `None` into a hard error on the boot
/// path.
///
/// The returned slices are borrowed and so may retain interior `\r`.
/// `serde_yaml` accepts that in the frontmatter. For the body, see the
/// normalisation note at the ingest call in `seed_templates`.
fn split_template(md: &str) -> Option<(&str, &str)> {
    let after_open = md
        .strip_prefix("---\n")
        .or_else(|| md.strip_prefix("---\r\n"))?;

    // Empty frontmatter: the closer immediately follows the opener.
    if let Some(body) = after_open
        .strip_prefix("---\n")
        .or_else(|| after_open.strip_prefix("---\r\n"))
    {
        return Some(("", body));
    }
    if after_open == "---" || after_open == "---\r" {
        return Some(("", ""));
    }

    if let Some((end, delim_len)) = find_closer(after_open) {
        return Some((&after_open[..end], &after_open[end + delim_len..]));
    }

    // Closer at EOF with no trailing newline, so no body follows.
    let fm = after_open
        .strip_suffix("\r\n---")
        .or_else(|| after_open.strip_suffix("\n---"))?;
    Some((fm, ""))
}

/// Byte offset of the closing `---` delimiter line within the text
/// following the opener, paired with that delimiter's own length so the
/// caller can slice the body that starts after it.
///
/// Takes the earlier of the two matches, so a file with mixed endings
/// closes at the first real delimiter rather than the first *LF* one.
/// `"\n---\n"` cannot match inside `"\r\n---\r\n"`, so the two probes
/// never overlap on a single delimiter and the earlier offset is always
/// a genuine closer.
fn find_closer(after_open: &str) -> Option<(usize, usize)> {
    const LF: &str = "\n---\n";
    const CRLF: &str = "\r\n---\r\n";
    match (after_open.find(LF), after_open.find(CRLF)) {
        (Some(lf), Some(crlf)) => {
            if lf <= crlf {
                Some((lf, LF.len()))
            } else {
                Some((crlf, CRLF.len()))
            }
        }
        (Some(lf), None) => Some((lf, LF.len())),
        (None, Some(crlf)) => Some((crlf, CRLF.len())),
        (None, None) => None,
    }
}

/// The exact bytes of a template body that get content-addressed, with
/// leading whitespace trimmed and line endings normalised to LF.
///
/// The normalisation is load-bearing rather than tidiness. These bytes
/// decide the `asset_id`, and `templates::save_version` is immutable by
/// policy: a body whose bytes differ from the stored version appends a
/// new current version and retires the prior one. Because `include_str!`
/// bakes in the compiling checkout's line endings, hashing them raw
/// would make a template's identity depend on which platform built the
/// binary — the same logical document would fork into two versions, and
/// a Notation pinned to one would resolve to bytes the other tier never
/// writes.
///
/// This is a no-op for every deployment that exists: images are built on
/// Linux, where these bodies are already LF, so the bytes are unchanged
/// and no new version is written. What it does is keep that true if an
/// image is ever built from a CRLF checkout. The borrowed arm means the
/// LF path stays allocation-free and provably identical to the bytes
/// hashed before this function existed.
///
/// Only the body is normalised. The frontmatter slice is left as
/// `split_template` returned it, interior `\r` and all, because
/// `serde_yaml` accepts that and it is the parsed values that get
/// stored, not the raw slice.
fn normalized_body_bytes(body: &str) -> std::borrow::Cow<'_, [u8]> {
    let trimmed = body.trim_start();
    if trimmed.contains('\r') {
        std::borrow::Cow::Owned(trimmed.replace("\r\n", "\n").into_bytes())
    } else {
        std::borrow::Cow::Borrowed(trimmed.as_bytes())
    }
}

/// Seed the workspace-bundled notation templates into the
/// `templates` table. Idempotent on `code` — re-running is a
/// no-op. The full shipped catalog is bundled; add more
/// `include_str!` entries in `canonical` above and a row here to
/// extend.
#[allow(clippy::too_many_lines)]
async fn seed_templates(
    application_store: &ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    templates: &[SeededTemplate],
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for template in templates {
        let label = template.label;
        let composed = rules::clauses::compile(template.markdown).map_err(anyhow::Error::msg)?;
        let md = composed.as_str();
        let (fm_str, body) = split_template(md)
            .ok_or_else(|| anyhow::anyhow!("{label}: missing YAML frontmatter"))?;
        let fm: TemplateFrontmatter = serde_yaml::from_str(fm_str)
            .map_err(|e| anyhow::anyhow!("{label}: parse frontmatter: {e}"))?;
        let code = template_code(label)?;
        if let Some(declared_code) = fm.code.as_deref().filter(|declared| *declared != code) {
            tracing::warn!(
                template = label,
                declared_code,
                filename_code = code,
                "Template code frontmatter does not match the filename"
            );
        }

        // The body lives in a content-addressed asset; ingest it (sha
        // dedup) and reference it by `asset_id`. See
        // `normalized_body_bytes` for why the line endings are normalised
        // before hashing.
        let body_bytes = normalized_body_bytes(body);
        let asset_id =
            crate::assets::ingest_content(application_store, storage, &body_bytes, "text/markdown")
                .await
                .map_err(|e| anyhow::anyhow!("{label}: ingest body asset: {e}"))?;

        // Immutable by policy: a fresh cluster writes the first version;
        // an unchanged re-seed is a no-op; a changed body/form/title
        // appends a new current version and retires the prior one, so a
        // Notation already opened against the old bytes keeps resolving to
        // them (`notation.template_id` pins the version).
        let saved = crate::templates::save_version(
            application_store,
            None,
            code,
            crate::templates::Version {
                title: fm.title,
                respondent_type: fm.respondent_type,
                asset_id: Some(asset_id),
                form_code: fm.form,
                kind: fm.kind,
                // The seeded workspace catalog comes from bundled files,
                // not a git repo — no commit provenance.
                source_commit_sha: None,
            },
        )
        .await?;
        if saved.was_written() {
            report.templates_inserted += 1;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct CredentialRec {
    person: PersonEmailRef,
    jurisdiction: JurisdictionRef,
    license_number: String,
}

async fn seed_credentials(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<CredentialRec>(canonical::CREDENTIAL, "Credential.yaml")? {
        let Some(p) =
            crate::persons::find_by_any_email(application_store, &rec.person.email).await?
        else {
            continue;
        };
        let Some(j) =
            jurisdictions::find_by_name(application_store, &rec.jurisdiction.name).await?
        else {
            continue;
        };
        // Find-or-grant rather than read-then-write: the seed runs on
        // every boot, and two boots racing would otherwise both miss the
        // read and collide on `credential_person_jurisdiction`.
        let before =
            crate::credentials::find_by_person_and_jurisdiction(application_store, p.id, j.id)
                .await?
                .is_some();
        crate::credentials::find_or_grant(application_store, p.id, j.id, &rec.license_number)
            .await?;
        if !before {
            report.credentials_inserted += 1;
        }
    }
    Ok(())
}

// ---------- Per-entity loaders ----------

#[derive(Debug, Deserialize)]
struct JurisdictionRec {
    name: String,
    code: String,
    jurisdiction_type: String,
    /// The next wider row's code. The file lists a parent before its children.
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    address_lines: Vec<String>,
    #[serde(default)]
    longitude: Option<f64>,
    #[serde(default)]
    latitude: Option<f64>,
}

/// Materialize the authored firm glossary into `glossary_term` rows — in
/// SurrealDB, where the table lives since its slice of #1093 (ENG-20).
///
/// Reference data, so it sits in the canonical seed beside jurisdictions:
/// environment-blind, identical in every deployment, and idempotent — the
/// write is keyed on slug, so an edited definition converges rather than
/// appending a second row. It inserts nothing matter-scoped, which is why
/// it is safe in production.
async fn seed_glossary_terms(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    report.glossary_terms_written +=
        crate::glossary::materialize(application_store, crate::glossary::terms()).await?;
    Ok(())
}

/// Seed the jurisdiction reference table into the catalog store
/// ([`crate::postgres::catalog`] picks SurrealDB or PostgreSQL). Canonical seed data:
/// it runs identically in every environment, production included, and
/// is idempotent on `code`.
async fn seed_jurisdictions(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<JurisdictionRec>(canonical::JURISDICTION, "Jurisdiction.yaml")? {
        if jurisdictions::find_by_code(application_store, &rec.code)
            .await?
            .is_some()
        {
            continue;
        }
        let mut input = NewJurisdiction::new(rec.name, rec.code, rec.jurisdiction_type);
        if let Some(code) = &rec.parent {
            // A database whose row for the wider place has no code keeps that row. The places inside it wait for the
            // code rather than stopping the boot.
            let Some(parent) = jurisdictions::find_by_code(application_store, code).await? else {
                tracing::warn!(parent = %code, "jurisdiction seed skipped a place whose parent has no row");
                continue;
            };
            input = input.under(parent.id);
        }
        if let Some(point) = rec
            .longitude
            .zip(rec.latitude)
            .and_then(|(longitude, latitude)| {
                crate::addresses::AddressPoint::new(longitude, latitude)
            })
        {
            input = input.at(rec.address_lines, point);
        }
        match jurisdictions::create(application_store, &input).await {
            Ok(_) => report.jurisdictions_inserted += 1,
            // A concurrent boot won the unique index (`code` in SurrealDB,
            // `name` in PostgreSQL) between the check and the insert; the
            // row exists, which is all the seed wants.
            Err(
                jurisdictions::JurisdictionError::CodeTaken
                | jurisdictions::JurisdictionError::NameTaken,
            ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct EntityTypeRec {
    name: String,
}

/// Seed the entity-type reference table into the catalog store
/// ([`crate::postgres::catalog`] picks SurrealDB or PostgreSQL). Canonical seed data:
/// it runs identically in every environment, production included, and
/// is idempotent on `name` — `find_or_create` absorbs a concurrent
/// boot's winning write.
async fn seed_entity_types(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for rec in parse::<EntityTypeRec>(canonical::ENTITY_TYPE, "EntityType.yaml")? {
        if !seen.insert(rec.name.clone()) {
            continue;
        }
        if crate::entity_types::find_by_name(application_store, &rec.name)
            .await?
            .is_some()
        {
            continue;
        }
        crate::entity_types::find_or_create(application_store, &rec.name).await?;
        report.entity_types_inserted += 1;
    }
    Ok(())
}

/// The jurisdiction name a seed record's nested `entity_type.jurisdiction`
/// declares. No default: an Entity's jurisdiction is a fact about where it
/// (or, for a `Human` entity, the person it represents) is domiciled, so a
/// document that omits it is refused rather than silently resolved to the
/// firm's own state (ENG-518 — a production seed once wrote a client's
/// jurisdiction as `Nevada` this way, silently and wrongly).
fn declared_jurisdiction_name<'a>(
    entity_name: &str,
    entity_type: &'a EntityTypeRef,
) -> anyhow::Result<&'a str> {
    entity_type
        .jurisdiction
        .as_ref()
        .map(|jurisdiction| jurisdiction.name.as_str())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "entity {entity_name:?} declares no jurisdiction — add `jurisdiction: \
                 {{ name: <Jurisdiction> }}` under its `entity_type:` block"
            )
        })
}

async fn seed_entities(
    application_store: &ApplicationStore,
    yaml: &str,
    path: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    // Rows the seed already owns whose `firm_anchor_key` disagrees with
    // the firm-anchor names the seed now ships. Setting is deferred to a
    // second pass so every stale key is surrendered before the new one is
    // claimed: the `entity_firm_anchor` index is UNIQUE, and a rename
    // between two names the seed both ships would otherwise be refused by
    // the row it is moving away from.
    let mut claim_anchor: Vec<(Uuid, String)> = Vec::new();
    for rec in parse::<EntityRec>(yaml, path)? {
        let et = crate::entity_types::find_by_name(application_store, &rec.entity_type.name)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Entity.yaml references unknown entity_type {name:?}",
                    name = rec.entity_type.name
                )
            })?;
        let jurisdiction_name = declared_jurisdiction_name(&rec.name, &rec.entity_type)?;
        let jur = jurisdictions::find_by_name(application_store, jurisdiction_name)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!("Entity.yaml references unknown jurisdiction {jurisdiction_name:?}")
            })?;
        rename_former_firm_anchor(application_store, &rec.name).await?;
        if let Some(row) =
            crate::entities::find_by_name_and_type(application_store, &rec.name, et.id).await?
        {
            // A persisted database can outlive the memory-backed local
            // engine, whose re-seeded jurisdictions carry fresh ids, and
            // the engine never validated the link. Repoint so the
            // reference resolves again instead of dangling.
            if row.jurisdiction_id != jur.id {
                crate::entities::repoint_jurisdiction(application_store, row.id, jur.id).await?;
            }
            // Nothing above rewrites an existing row, so moving the
            // configured anchor would strand `firm_anchor_key` on the
            // outgoing firm and never mint it on the incoming one — and
            // that column, not the name, is what `delete_unless_firm_anchor`
            // reads. Reconcile the row to the name it should carry now.
            let expected = FIRM_ENTITY_NAMES.iter().find_map(|configured| {
                crate::entity_commands::firm_anchor_key(configured, &rec.name)
            });
            if row.firm_anchor_key != expected {
                match expected {
                    Some(key) => claim_anchor.push((row.id, key)),
                    None => {
                        crate::entities::set_firm_anchor_key(application_store, row.id, None)
                            .await?;
                    }
                }
            }
            continue;
        }
        match crate::entities::create(application_store, &new_entity(&rec.name, et.id, jur.id))
            .await
        {
            Ok(_) => report.entities_inserted += 1,
            // Claiming the anchor precedes writing its Entity. A concurrent
            // seed must wait for that row before later steps can resolve it.
            Err(crate::entities::EntityError::FirmAnchorTaken) => {
                wait_for_seed_entity(application_store, &rec.name).await?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    for (id, key) in claim_anchor {
        // Losing the key to a concurrent seed is the same outcome the create
        // arm absorbs: another pass already moved the anchor onto this
        // identity, so this one has nothing left to do.
        match crate::entities::set_firm_anchor_key(application_store, id, Some(key)).await {
            Ok(_) | Err(crate::entities::EntityError::FirmAnchorTaken) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Move a firm anchor still held under a former spelling of `name`
/// ([`RENAMED_FIRM_ENTITIES`]) onto `name` before the seed looks it up, so a
/// respelling renames the existing row instead of creating a second anchor.
async fn rename_former_firm_anchor(
    application_store: &ApplicationStore,
    name: &str,
) -> anyhow::Result<()> {
    for (former, _) in RENAMED_FIRM_ENTITIES
        .iter()
        .filter(|(_, current)| *current == name)
    {
        let former_key = former.trim().to_lowercase();
        if crate::entities::rename_firm_anchor(application_store, &former_key, name)
            .await?
            .is_some()
        {
            tracing::info!(
                from = former,
                to = name,
                "seed renamed the firm anchor Entity"
            );
        }
    }
    Ok(())
}

/// Wait for a concurrent claimant to publish its Entity. A stranded claim
/// fails the seed without releasing or replacing another writer's ownership.
async fn wait_for_seed_entity(
    application_store: &ApplicationStore,
    name: &str,
) -> anyhow::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if crate::entities::find_by_name(application_store, name)
                .await?
                .is_some()
            {
                return Ok::<(), crate::entities::EntityError>(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("concurrent seed claim has no visible Entity: {name}"))??;
    Ok(())
}

/// The firm's public EIN.
/// The canonical seed runs in staging and production; only a missing EIN is filled.
async fn seed_firm_ein(application_store: &ApplicationStore) -> anyhow::Result<()> {
    let entity_id =
        crate::entities::firm_anchor_holder(application_store, &FIRM_ENTITY_NAME.to_lowercase())
            .await?
            .ok_or_else(|| anyhow::anyhow!("seed: firm Entity anchor missing"))?;
    crate::entities::seed_ein(application_store, entity_id, "81-3099614").await?;
    Ok(())
}

/// One compiled house brand, as `store` has to hold it.
///
/// `store` cannot depend on `views`, so each row copies four compiled
/// facts: the key (`views::brand::BrandKey::as_str`), the published
/// wordmark (`SiteBrand::site_name`), the typeface id
/// (`BrandKey::default_typeface`), and the primary hex for a light directory canvas
/// (usually `BrandKey::default_palette().light.primary`). `webapp::firm_footer`'s
/// `every_live_brand_seeds_its_published_wordmark` holds the wordmark
/// against `SiteBrand::site_name`. The typeface id and primary hex follow the compiled presentation.
struct CompiledBrand {
    key: &'static str,
    name: &'static str,
    typeface: &'static str,
    primary_hex: &'static str,
    /// The brand's production website, `https://` plus its compiled
    /// `BrandKey::canonical_host()`. Its host is the brand's approved email
    /// domain ([`crate::brand_domains`]).
    website_url: &'static str,
}

/// The Firm's seeded Brands, in [`crate::firms::CLOSED_BRAND_KEYS`] order.
/// Each row must exist before `seed_practice` attaches its Brand Key.
const COMPILED_BRANDS: &[CompiledBrand] = &[
    CompiledBrand {
        key: "neon",
        website_url: "https://www.neonlaw.com",
        name: "Neon Law",
        typeface: "gorp-serif",
        primary_hex: "#007c91",
    },
    CompiledBrand {
        key: "delete-your-data",
        website_url: "https://www.deleteyourdata.com",
        name: "DeleteYourData.com",
        typeface: "plus-jakarta-sans",
        primary_hex: "#b91c1c",
    },
    CompiledBrand {
        key: "signals",
        website_url: "https://www.signals.law",
        name: "Signals",
        typeface: "public-sans",
        primary_hex: "#2F4550",
    },
    CompiledBrand {
        key: "vesta",
        website_url: "https://www.vestaestateplanning.com",
        name: "Vesta Estate Planning",
        typeface: "eb-garamond",
        primary_hex: "#8A5A2B",
    },
    CompiledBrand {
        key: "abhaya",
        website_url: "https://www.abhayaimmigration.com",
        name: "Abhaya Immigration",
        typeface: "mukta",
        primary_hex: "#1F4E79",
    },
    CompiledBrand {
        key: "daybridge",
        website_url: "https://www.daybridgedivorce.com",
        name: "Daybridge Divorce",
        typeface: "source-serif-4",
        primary_hex: "#A84C08",
    },
    CompiledBrand {
        key: "cinch",
        website_url: "https://www.cinchcompliance.com",
        name: "Cinch Compliance",
        typeface: "fira-sans",
        primary_hex: "#201a17",
    },
    CompiledBrand {
        key: "guieb-shook",
        website_url: "https://www.guiebshook.com",
        name: "Guieb & Shook",
        typeface: "eb-garamond",
        primary_hex: "#1f3a5f",
    },
];

/// The website URL [`COMPILED_BRANDS`] seeds for `key`, if it names a
/// compiled brand. Public for the same reason as [`compiled_brand_name`]: a
/// crate that sees `views` holds it against `BrandKey::canonical_host`.
#[must_use]
pub fn compiled_brand_website_url(key: &str) -> Option<&'static str> {
    COMPILED_BRANDS
        .iter()
        .find(|brand| brand.key == key)
        .map(|brand| brand.website_url)
}

/// The published wordmark [`COMPILED_BRANDS`] seeds for `key`, if it names a
/// compiled brand. Public so a crate that can see `views` — which `store`
/// cannot — holds this copy against the compiled `SiteBrand::site_name` the
/// footer renders when no `brand` row answers.
#[must_use]
pub fn compiled_brand_name(key: &str) -> Option<&'static str> {
    COMPILED_BRANDS
        .iter()
        .find(|brand| brand.key == key)
        .map(|brand| brand.name)
}

/// Migrate every compiled house brand into a `brand` row scoped to `firm`
/// (ENG-659: `store::brands::create` refuses `firm_id: None`, so every
/// compiled brand is Firm-scoped from the moment it is first seeded — there
/// is no system-wide row created here any more), with the identity values
/// their compiled `Branding` entries carry. `store` cannot depend on
/// `views`, so those values — including each palette's light-mode primary
/// hex (ENG-586: `primary_color` holds a validated hex, not a palette id) —
/// are copied into [`COMPILED_BRANDS`] rather than read from it. The
/// compiled brands' real presentation still renders from the existing
/// static stylesheet path (`views::brand_presentation`'s own compiled
/// `PALETTE`/`TYPEFACES`), not from these columns; this migration keeps the
/// row's stored hex in step with that compiled palette so nothing renders
/// differently on upgrade (`views::brand_presentation`'s own test asserts
/// every compiled palette clears the same WCAG AA gate this write
/// enforces).
///
/// Goes through [`crate::brands::seed_upsert`] rather than the authorized
/// `create`/`update`: this is trusted system seeding, not a caller-driven
/// request, and a test engine may already carry the same compiled keys
/// under an unrelated fixture Firm (`store::surreal::test_support::mem`),
/// which the authorized pair would correctly refuse to let this Firm's own
/// Admin DRI edit. Idempotent: an existing name or key is this migration
/// having already run, and only its name, typeface and colour are refreshed.
async fn seed_brands(
    application_store: &ApplicationStore,
    owner_of: impl Fn(&str) -> Uuid,
) -> anyhow::Result<()> {
    for brand in COMPILED_BRANDS {
        crate::brands::seed_upsert(
            application_store,
            &crate::brands::NewBrand {
                name: brand.name.to_string(),
                key: brand.key.to_string(),
                firm_id: Some(owner_of(brand.key)),
                typeface: Some(brand.typeface.to_string()),
                primary_color: Some(brand.primary_hex.to_string()),
                ..crate::brands::NewBrand::default()
            },
            Some(brand.website_url),
        )
        .await?;
    }
    Ok(())
}

/// Seed the Neon Law Firm under a stable Entity ID so concurrent boots cannot
/// create two Entities or transfer the deployment's single Firm anchor. It is
/// active only on simulated staging, where it owns the `neon` Brand; `None`
/// keeps the status it has.
async fn seed_neon_law_firm(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
    simulated_staging: Option<bool>,
) -> anyhow::Result<crate::firms::Firm> {
    let entity = if let Some(entity) =
        crate::entities::find_by_id(application_store, NEON_LAW_FIRM_ENTITY_ID).await?
    {
        entity
    } else {
        let entity_type =
            crate::entity_types::find_by_name(application_store, SIMULATED_ENTITY_TYPE)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!("canonical seed is missing {SIMULATED_ENTITY_TYPE}")
                })?;
        let jurisdiction = jurisdictions::find_by_name(application_store, "Global")
            .await?
            .ok_or_else(|| anyhow::anyhow!("canonical seed is missing the Global Jurisdiction"))?;
        let entity = crate::entities::upsert_with_id(
            application_store,
            NEON_LAW_FIRM_ENTITY_ID,
            &new_entity(NEON_LAW_FIRM_NAME, entity_type.id, jurisdiction.id),
        )
        .await?;
        report.entities_inserted += 1;
        entity
    };
    anyhow::ensure!(
        entity.name == NEON_LAW_FIRM_NAME && entity.firm_anchor_key.is_none(),
        "seeded Neon Law Firm Entity must remain separate from the Firm anchor"
    );
    let status = if simulated_staging == Some(true) {
        "active"
    } else {
        "suspended"
    };
    let firm = ensure_seeded_firm(application_store, &entity, status).await?;
    if simulated_staging.is_none() || firm.status == status {
        return Ok(firm);
    }
    Ok(crate::firms::update(
        application_store,
        crate::persons::Role::Owner,
        None,
        firm.id,
        &crate::firms::FirmEdit {
            status: Some(status.to_string()),
            ..Default::default()
        },
    )
    .await?)
}

/// Find or create the canonical practice Firm with its initial Admin DRI.
async fn ensure_practice_firm(
    application_store: &ApplicationStore,
) -> anyhow::Result<crate::firms::Firm> {
    let entity = crate::entities::find_by_name(application_store, FIRM_ENTITY_NAME)
        .await?
        .ok_or_else(|| anyhow::anyhow!("canonical seed is missing {FIRM_ENTITY_NAME}"))?;
    ensure_seeded_firm(application_store, &entity, "active").await
}

async fn ensure_seeded_firm(
    application_store: &ApplicationStore,
    entity: &crate::entities::Entity,
    initial_status: &str,
) -> anyhow::Result<crate::firms::Firm> {
    if let Some(firm) = crate::firms::find_by_entity_id(application_store, entity.id).await? {
        return Ok(firm);
    }
    let admin_dri = crate::persons::find_by_any_email(application_store, INITIAL_ADMIN_DRI_EMAIL)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "canonical seed is missing the initial Admin DRI {INITIAL_ADMIN_DRI_EMAIL}"
            )
        })?
        .id;
    match crate::firms::create(
        application_store,
        &crate::firms::NewFirm {
            name: entity.name.clone(),
            status: initial_status.to_string(),
            entity_id: entity.id,
            admin_dri_person_id: admin_dri,
        },
    )
    .await
    {
        Ok(firm) => Ok(firm),
        Err(crate::firms::FirmError::DuplicateEntity) => {
            crate::firms::find_by_entity_id(application_store, entity.id)
                .await?
                .context(format!("Firm for {} exists but did not read", entity.name))
        }
        Err(error) => Err(error.into()),
    }
}

/// Seed the canonical Firm, its Brands, and its portal theme. Simulated
/// staging seats the `neon` Brand and its known sample Project on the
/// Neon Law Firm. Other Brands stay with the canonical practice.
async fn seed_practice(
    application_store: &ApplicationStore,
    neon_law_firm_id: Uuid,
    simulated_staging: Option<bool>,
) -> anyhow::Result<()> {
    let firm = ensure_practice_firm(application_store).await?;
    if firm.name == "Shook Law PLLC" {
        crate::firms::update(
            application_store,
            crate::persons::Role::Owner,
            None,
            firm.id,
            &crate::firms::FirmEdit {
                name: Some(FIRM_ENTITY_NAME.to_string()),
                ..Default::default()
            },
        )
        .await?;
    }
    let staging = simulated_staging == Some(true);
    let neon_target = if staging { neon_law_firm_id } else { firm.id };
    let carried = if staging {
        &[SAMPLE_LITIGATION_CODE][..]
    } else {
        &[]
    };
    let neon_owner = seat_neon_brand(application_store, neon_target, carried, staging).await?;
    let owner_of = |key: &str| {
        if key == NEON_LAW_BRAND {
            neon_owner
        } else {
            firm.id
        }
    };
    seed_brands(application_store, owner_of).await?;
    for key in crate::firms::CLOSED_BRAND_KEYS.iter().copied() {
        match crate::firms::ensure_brand(application_store, owner_of(key), key).await {
            Ok(()) | Err(crate::firms::FirmError::DuplicateBrand) => {}
            Err(error) => return Err(error.into()),
        }
    }
    align_canonical_brand_seats(application_store, firm.id).await?;
    seed_portal_theme(application_store, &firm, PRACTICE_PORTAL_THEME).await?;
    Ok(())
}

/// Seat the `neon` Brand on `target`, carrying the Projects `carried` names,
/// and return the Firm that holds it afterwards. Converges a deployment where
/// another Firm still wears the Brand. The move is one transaction, so when it
/// is refused — a Project `carried` does not name still wears the Brand under
/// another Firm (re-owning a real matter is a lawyer's decision), or a carried
/// Project's rows bind it to its old Firm — the Brand stays where it is, the
/// refusal is logged for non-staging boots. Staging refuses to proceed
/// without its Neon seat.
async fn seat_neon_brand(
    application_store: &ApplicationStore,
    target: Uuid,
    carried: &[&str],
    staging: bool,
) -> anyhow::Result<Uuid> {
    match crate::firms::seat_brand_carrying(
        application_store,
        NEON_LAW_BRAND,
        target,
        crate::firms::CarriedProjects::Codes(carried),
    )
    .await
    {
        Ok(()) | Err(crate::firms::FirmError::UnknownBrand(_)) => Ok(target),
        Err(error) if staging => {
            Err(anyhow::Error::new(error).context("seating the Neon Law Brand on staging"))
        }
        Err(error) => {
            let holder = crate::firms::firm_id_for_brand_key(application_store, NEON_LAW_BRAND)
                .await?
                .unwrap_or(target);
            tracing::warn!(
                brand = NEON_LAW_BRAND,
                target = %target,
                holder = %holder,
                %error,
                "seed left the Brand on its current Firm"
            );
            Ok(holder)
        }
    }
}

/// Return each compiled Brand but `neon` to the canonical Firm on boot.
async fn align_canonical_brand_seats(
    application_store: &ApplicationStore,
    firm_id: Uuid,
) -> anyhow::Result<()> {
    for &key in crate::firms::CLOSED_BRAND_KEYS {
        if key == NEON_LAW_BRAND {
            continue;
        }
        let Some(current) = crate::firms::firm_id_for_brand_key(application_store, key).await?
        else {
            continue;
        };
        if current == firm_id {
            continue;
        }
        crate::firms::move_brand(
            application_store,
            crate::persons::Role::Owner,
            None,
            key,
            firm_id,
        )
        .await?;
    }
    Ok(())
}

/// The canonical practice's Portal Theme Brand: Guieb & Shook's look on
/// every host the practice wears, Neon Law's included.
pub const PRACTICE_PORTAL_THEME: &str = "guieb-shook";

/// Give a seeded Firm its Portal Theme Brand when it has none. A theme an
/// Admin already chose stays, and a deployment where the Firm no longer owns
/// that Brand keeps each host's own look rather than failing the seed.
async fn seed_portal_theme(
    application_store: &ApplicationStore,
    firm: &crate::firms::Firm,
    key: &str,
) -> anyhow::Result<()> {
    if firm.portal_theme_brand_key.is_some() {
        return Ok(());
    }
    let edit = crate::firms::FirmEdit {
        portal_theme_brand_key: Some(Some(key.to_string())),
        ..crate::firms::FirmEdit::default()
    };
    match crate::firms::update(
        application_store,
        crate::persons::Role::Owner,
        None,
        firm.id,
        &edit,
    )
    .await
    {
        Ok(_) | Err(crate::firms::FirmError::ThemeBrandNotOwned(_, _)) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Whom a membership seed reaches.
#[derive(Clone, Copy)]
enum SeedMembers {
    /// Only the people `User.yaml` seeds. Every boot runs the canonical seed,
    /// production included, so it must never add a Person the app created or
    /// return one an Admin removed from the Firm.
    Seeded,
    /// Every Admin, Lawyer, and Clerk: the `dev`-only sample fixture.
    Everyone,
}

/// Grant `person_firm_role` against the seeded practice to `members`. Owner
/// stays the system-wide tier and gets no row.
async fn seed_firm_memberships(
    application_store: &ApplicationStore,
    members: SeedMembers,
) -> anyhow::Result<()> {
    let entity = crate::entities::find_by_name(application_store, FIRM_ENTITY_NAME)
        .await?
        .ok_or_else(|| anyhow::anyhow!("canonical seed is missing {FIRM_ENTITY_NAME}"))?;
    let Some(firm) = crate::firms::find_by_entity_id(application_store, entity.id).await? else {
        return Ok(());
    };
    seed_member_roles(application_store, firm.id, members).await
}

/// Grant `person_firm_role` on `firm_id` to each Admin, Lawyer, and Clerk among `members`.
async fn seed_member_roles(
    application_store: &ApplicationStore,
    firm_id: Uuid,
    members: SeedMembers,
) -> anyhow::Result<()> {
    let seeded: Option<Vec<String>> = match members {
        SeedMembers::Seeded => Some(
            parse::<UserRec>(canonical::USER, "User.yaml")?
                .into_iter()
                .map(|rec| rec.person.email.to_lowercase())
                .collect(),
        ),
        SeedMembers::Everyone => None,
    };
    for person in crate::persons::list_directory_including_former(application_store).await? {
        if seeded
            .as_ref()
            .is_some_and(|emails| !emails.contains(&person.email.to_lowercase()))
        {
            continue;
        }
        let Some(membership) = crate::firms::FirmMembership::for_role(person.role) else {
            continue;
        };
        match crate::firms::ensure_membership(
            application_store,
            &crate::firms::NewPersonFirmRole {
                person_id: person.id,
                firm_id,
                membership,
                // Firm creation assigns the Admin DRI before ordinary memberships are seeded.
                is_dri: false,
            },
        )
        .await
        {
            // The Firm's approved email domain decides who joins it; the seed does not.
            Ok(()) | Err(crate::firms::FirmError::UnapprovedEmailDomain) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// The fixture Lawyer works the sample firm's intake inbox, as a firm's intake lawyer does: unassigned conversations
/// reach a firm's admins and principals, and any other member only with this grant (Waleed, 2026-12-05). Sample tiers
/// only; a firm admin grants it by hand everywhere else.
async fn seed_fixture_intake_access(application_store: &ApplicationStore) -> anyhow::Result<()> {
    let Some(firm_id) = crate::firms::firm_id_for_brand_key(application_store, "neon").await?
    else {
        return Ok(());
    };
    let Some(lawyer) =
        crate::persons::find_by_any_email(application_store, "lawyer@neonlaw.com").await?
    else {
        return Ok(());
    };
    match crate::firm_membership_records::set_intake_access(
        crate::persons::Role::Owner,
        None,
        firm_id,
        lawyer.id,
        true,
    )
    .await
    {
        Ok(()) | Err(crate::firms::FirmError::NotAMember(_, _)) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Grant the E2E bot intake access on the seeded practice. Unassigned intake
/// reaches a firm's admins and principals; any other member only with this
/// grant (the same [`crate::firm_membership_records::reaches_intake`] rule the
/// fixture grant applies). Tolerates the bot or Firm missing — both are
/// canonical seeds this runs beside, and the row is inert without the door.
async fn seed_e2e_bot_intake_access(application_store: &ApplicationStore) -> anyhow::Result<()> {
    let entity = crate::entities::find_by_name(application_store, FIRM_ENTITY_NAME)
        .await?
        .ok_or_else(|| anyhow::anyhow!("canonical seed is missing {FIRM_ENTITY_NAME}"))?;
    let Some(firm) = crate::firms::find_by_entity_id(application_store, entity.id).await? else {
        return Ok(());
    };
    let Some(bot) = crate::persons::find_by_any_email(application_store, E2E_BOT_EMAIL).await?
    else {
        return Ok(());
    };
    match crate::firm_membership_records::set_intake_access(
        crate::persons::Role::Owner,
        None,
        firm.id,
        bot.id,
        true,
    )
    .await
    {
        Ok(()) | Err(crate::firms::FirmError::NotAMember(_, _)) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Give unowned Projects to their brand's Firm, falling back to the seeded
/// practice for brands no Firm wears.
async fn seed_project_firm_ownership(application_store: &ApplicationStore) -> anyhow::Result<()> {
    let entity = crate::entities::find_by_name(application_store, FIRM_ENTITY_NAME)
        .await?
        .ok_or_else(|| anyhow::anyhow!("canonical seed is missing {FIRM_ENTITY_NAME}"))?;
    let Some(firm) = crate::firms::find_by_entity_id(application_store, entity.id).await? else {
        return Ok(());
    };
    crate::firms::backfill_unowned_projects(application_store, Some(firm.id)).await?;
    Ok(())
}

/// The one Person any of `rec`'s addresses belongs to, primary or alias.
/// Addresses split across two Persons are refused: they are one human the
/// directory holds twice, and `navigator site person merge` is the fix.
async fn find_person_for_record(
    application_store: &ApplicationStore,
    rec: &PersonRec,
) -> anyhow::Result<Option<crate::persons::Person>> {
    let mut found: Vec<crate::persons::Person> = Vec::new();
    for email in rec.candidate_emails() {
        if let Some(person) = crate::persons::find_by_any_email(application_store, email).await? {
            if !found.iter().any(|known| known.id == person.id) {
                found.push(person);
            }
        }
    }
    if found.len() > 1 {
        anyhow::bail!(
            "the addresses for `{}` belong to {} different Persons ({}); merge them first with \
             `navigator site person merge <keep> <drop>`",
            rec.email,
            found.len(),
            found
                .iter()
                .map(|person| person.email.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(found.pop())
}

/// Record every wanted alias on `person_id`.
async fn record_aliases(
    application_store: &ApplicationStore,
    person_id: Uuid,
    wanted: &[String],
) -> anyhow::Result<()> {
    for email in wanted {
        crate::persons::add_alias(application_store, person_id, email)
            .await
            .map_err(|error| anyhow::anyhow!("alias `{email}`: {error}"))?;
    }
    Ok(())
}

/// Record every wanted phone number on `person_id`, mirroring
/// [`record_aliases`]: writes converge (a number set again updates its
/// label and primary flag in place) and nothing is ever deleted — a
/// number the record does not name is left where it is.
async fn record_phones(
    application_store: &ApplicationStore,
    person_id: Uuid,
    wanted: &[SeedPhone],
) -> anyhow::Result<()> {
    for phone in wanted {
        crate::person_phones::set_phone(
            application_store,
            person_id,
            &phone.e164,
            phone.label,
            phone.primary,
        )
        .await
        .map_err(|error| anyhow::anyhow!("phone {}: {error}", phone.e164))?;
    }
    Ok(())
}

/// The wanted phone numbers the Person does not already hold with the
/// same label and primary flag — the change the record would make.
async fn missing_phones(
    application_store: &ApplicationStore,
    person_id: Uuid,
    wanted: &[SeedPhone],
) -> anyhow::Result<Vec<SeedPhone>> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let held = crate::person_phones::list_phones(application_store, person_id).await?;
    Ok(wanted
        .iter()
        .filter(|want| {
            !held.iter().any(|row| {
                row.e164 == want.e164 && row.label == want.label && row.is_primary == want.primary
            })
        })
        .cloned()
        .collect())
}

/// The phone numbers a non-overwriting seed may add, leaving every held
/// number and its primary designation intact.
async fn additional_phones(
    application_store: &ApplicationStore,
    person_id: Uuid,
    wanted: &[SeedPhone],
) -> anyhow::Result<Vec<SeedPhone>> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let held = crate::person_phones::list_phones(application_store, person_id).await?;
    let mut has_primary = held.iter().any(|phone| phone.is_primary);
    let mut has_any = !held.is_empty();
    let mut additions = Vec::new();
    for wanted in wanted {
        if held.iter().any(|phone| phone.e164 == wanted.e164)
            || additions
                .iter()
                .any(|phone: &SeedPhone| phone.e164 == wanted.e164)
        {
            continue;
        }
        let mut addition = wanted.clone();
        addition.primary = !has_any || (wanted.primary && !has_primary);
        has_any = true;
        has_primary |= addition.primary;
        additions.push(addition);
    }
    Ok(additions)
}

async fn seed_persons(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<PersonRec>(canonical::PERSON, "Person.yaml")? {
        anyhow::ensure!(
            rec.role.is_none(),
            "Person.yaml: {:?} carries a role; the canonical seed assigns roles in User.yaml",
            rec.email
        );
        anyhow::ensure!(
            !rec.name.trim().is_empty(),
            "Person.yaml: {:?} has no name",
            rec.email
        );
        let email = rec.email.clone();
        let wanted_phones = rec.wanted_phones()?;
        let before = crate::persons::find_by_any_email(application_store, &email).await?;
        let person = crate::persons::find_or_create(
            application_store,
            &crate::persons::NewPerson {
                profile_image_url: rec.profile_image_url,
                ..crate::persons::NewPerson::new(rec.name, rec.email)
            },
        )
        .await?;
        record_phones(application_store, person.id, &wanted_phones).await?;
        if before.is_none() {
            report.persons_inserted += 1;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct TestimonialRec {
    project: ProjectCodenameRef,
    person: PersonEmailRef,
    #[serde(default)]
    quote: String,
    #[serde(default)]
    attribution_label: Option<String>,
    #[serde(default)]
    consented_at: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    display_order: i32,
}

async fn seed_testimonials(
    application_store: &ApplicationStore,
    yaml: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<TestimonialRec>(yaml, "Testimonial.yaml")? {
        let Some(project) =
            crate::projects::find_by_name(application_store, &rec.project.codename).await?
        else {
            continue;
        };
        let Some(person) =
            crate::persons::find_by_any_email(application_store, &rec.person.email).await?
        else {
            continue;
        };
        crate::testimonials::find_or_create(
            application_store,
            &crate::testimonials::NewTestimonial {
                project_id: project.id,
                person_id: person.id,
                quote: &rec.quote,
                attribution_label: rec.attribution_label,
                consented_at: rec.consented_at,
                published_at: rec.published_at,
                display_order: rec.display_order,
            },
        )
        .await?;
        report.testimonials_inserted += 1;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct UserRec {
    person: PersonEmailRef,
    role: String,
}

#[derive(Debug, Deserialize)]
struct PersonEmailRef {
    email: String,
}

/// Email domains a seeded `owner`, `admin`, or `clerk` may use. The
/// Firm's primary domain is `guiebshook.com`; `neonlaw.com` stays for
/// existing seeded Firm members.
const SEED_FIRM_DOMAINS: [&str; 2] = ["guiebshook.com", "neonlaw.com"];

/// Firm-domain convention for seeded organization roles: any `owner`, `admin`,
/// or `clerk` row must use a **lowercase** email on a [`SEED_FIRM_DOMAINS`]
/// domain. `lawyer` is a
/// licensed-lawyer tier, not an employment or email-domain assertion, so an
/// outside lawyer's Lawyer seed may use their own domain. The
/// lowercase requirement is exact-match: the seed is the canonical
/// source of truth, so it stores one spelling rather than relying on
/// readers to normalize. Lookups themselves are case-insensitive
/// (`store::persons::find_by_email_ci`, backed by the
/// `persons_email_lower_key` unique index), so mixed-case input
/// resolves correctly — this rule keeps the seed data itself tidy.
/// See `docs/access-model.md`.
fn require_firm_domain(email: &str, role: crate::persons::Role) -> anyhow::Result<()> {
    use crate::persons::Role;
    if !matches!(role, Role::Owner | Role::Admin | Role::Clerk) {
        return Ok(());
    }
    if email != email.to_ascii_lowercase() {
        anyhow::bail!(
            "User.yaml: {role:?} seed for {email:?} must be lowercase \
             (see docs/access-model.md)",
        );
    }
    if !SEED_FIRM_DOMAINS
        .iter()
        .any(|domain| email.ends_with(&format!("@{domain}")))
    {
        anyhow::bail!(
            "User.yaml: {role:?} seed for {email:?} violates the firm-domain \
             convention — owner/admin/clerk records must use an @guiebshook.com or \
             @neonlaw.com email (see docs/access-model.md)",
        );
    }
    Ok(())
}

/// User.yaml carries a `role` per person; the `users` table doesn't
/// exist as its own entity here — the system-wide tier lives on
/// `persons.role`. Resolve each user record by email, parse the role
/// token, and update the row if the requested tier is higher than
/// what's already stored. The ladder is owner > admin > lawyer > clerk > client.
async fn seed_user_roles(
    application_store: &ApplicationStore,
    yaml: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    use crate::persons::Role;

    fn parse_role_token(s: &str) -> Role {
        match s {
            "owner" => Role::Owner,
            "admin" => Role::Admin,
            "lawyer" => Role::Lawyer,
            "clerk" => Role::Clerk,
            _ => Role::Client,
        }
    }
    for rec in parse::<UserRec>(yaml, "User.yaml")? {
        let requested = parse_role_token(&rec.role);
        require_firm_domain(&rec.person.email, requested)?;
        let Some(p) =
            crate::persons::find_by_any_email(application_store, &rec.person.email).await?
        else {
            continue;
        };
        if p.role.authority_rank() >= requested.authority_rank() {
            continue;
        }
        crate::persons::set_role(application_store, p.id, requested).await?;
        report.persons_updated += 1;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct GitRepoRec {
    repository_name: String,
}

/// Seed the tracked-repository provenance rows — into SurrealDB, where
/// the table lives since its slice of #1093 (ENG-20). Idempotent on
/// `remote_hash`; `find_or_create` absorbs a concurrent boot's winning
/// write.
async fn seed_git_repositories(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<GitRepoRec>(sample_seeds::GIT_REPOSITORY, "sample/GitRepository.yaml")? {
        let remote_hash = remote_hash(&rec.repository_name);
        if crate::git_repositories::find_by_remote_hash(application_store, &remote_hash)
            .await?
            .is_some()
        {
            continue;
        }
        crate::git_repositories::find_or_create(application_store, &remote_hash, &"0".repeat(40))
            .await?;
        report.git_repositories_inserted += 1;
    }
    Ok(())
}

fn remote_hash(name: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    h.finalize().iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[derive(Debug, Deserialize)]
struct QuestionRec {
    code: String,
    prompt: String,
    #[serde(default)]
    question_type: Option<String>,
    /// `lawyer` | `client` | `both` — which side of the intake sees this
    /// question. Defaults `both` when the YAML omits it.
    #[serde(default)]
    audience: Option<String>,
    // `help_text` exists in the YAML but the schema has no column for it —
    // dropped here, and read back from the canonical YAML by
    // [`question_help_text`] at the point a surface renders the question.
}

async fn seed_questions(
    application_store: &ApplicationStore,
    yaml: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<QuestionRec>(yaml, "Question.yaml")? {
        // `find_or_create` rather than read-then-insert: the cucumber
        // suites run scenarios concurrently against one shared engine, so a
        // seeder that assumed exclusivity would lose the race and surface
        // `CodeTaken`. It also keeps the second dev boot a no-op.
        let existed = crate::questions::find_by_code(application_store, &rec.code)
            .await?
            .is_some();
        let row = crate::questions::find_or_create(
            application_store,
            &crate::questions::NewQuestion::new(
                rec.code.clone(),
                rec.prompt,
                rec.question_type.unwrap_or_else(|| "string".into()),
            )
            .with_audience(
                rec.audience
                    .clone()
                    .unwrap_or_else(|| crate::questions::AUDIENCE_BOTH.to_string()),
            ),
        )
        .await?;
        if !existed {
            report.questions_inserted += 1;
        }
        // A declared audience is canonical: a row seeded before the YAML
        // narrowed it is brought in line, since a notation's `audiences:`
        // may only speak for its own `custom_*` questions (N129).
        if let Some(audience) = rec.audience.filter(|a| *a != row.audience) {
            crate::questions::set_audience(application_store, &rec.code, &audience).await?;
        }
    }
    Ok(())
}

/// A question's canonical definition narrowed to its `code` and the
/// presentational `help_text:` field the schema has no column for. This is
/// the slice of `Question.yaml` the [`question_help_text`] reader needs;
/// every other field (prompt, audience, …) is ignored.
#[derive(Debug, Deserialize)]
struct QuestionPresentationRec {
    code: String,
    #[serde(default)]
    help_text: Option<String>,
}

/// The attorney-authored guidance for a question — the `help_text:` of
/// its canonical `Question.yaml` definition. Returns `None` for an
/// unknown code, and for a question whose `help_text:` is absent or
/// blank, so a caller can distinguish "no guidance" from empty prose.
///
/// Help text is authored in the question's canonical seed definition, but with no column on the
/// `question` table — presentational, and so dropped at seed time (see
/// [`QuestionRec`]). Reading it back here rather than from the row is
/// what puts it in front of a caller at all, and keeps the guidance a
/// surface shows the same bytes the seed defines.
///
/// The `__role` suffix a questionnaire state carries (`person__trustee`)
/// is stripped first, so every role that reuses a question inherits that
/// question's guidance.
#[must_use]
pub fn question_help_text(code: &str) -> Option<String> {
    let code = code.split_once("__").map_or(code, |(prefix, _)| prefix);
    serde_yaml::from_str::<Records<QuestionPresentationRec>>(canonical::QUESTION)
        .ok()?
        .records
        .into_iter()
        .find(|r| r.code == code)
        .and_then(|r| r.help_text)
        .filter(|h| !h.trim().is_empty())
}

#[derive(Debug, Deserialize)]
struct MailroomRec {
    name: String,
}

/// `mailrooms.address_id` is NOT NULL; the YAML carries no separate
/// address for the mailroom itself. We synthesize a placeholder
/// address per mailroom so the column is satisfied — flagged with a
/// `(via mailroom)` line1 so it's obvious in row dumps. That placeholder
/// is the row the `address` schema's missing XOR assert exists for: it
/// names neither a person nor an entity.
async fn seed_mailrooms(
    application_store: &ApplicationStore,
    yaml: &str,
    path: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<MailroomRec>(yaml, path)? {
        if crate::mailrooms::find_by_name(application_store, &rec.name)
            .await?
            .is_some()
        {
            continue;
        }
        let addr = crate::addresses::create(
            application_store,
            &crate::addresses::NewAddress {
                line1: format!("(via mailroom: {})", rec.name),
                ..crate::addresses::NewAddress::default()
            },
        )
        .await?;
        // Find-or-create, not create: the cucumber suites seed
        // concurrently against one shared engine, so the read above can
        // miss a mailroom another scenario is creating right now.
        let created =
            crate::mailrooms::find_or_create(application_store, &rec.name, addr.id).await?;
        if created.address_id == addr.id {
            report.mailrooms_inserted += 1;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct AddressRec {
    entity: EntityNameRef,
    street: String,
    city: String,
    state: String,
    country: String,
    zip: String,
}

#[derive(Debug, Deserialize)]
struct EntityNameRef {
    name: String,
}

/// Both `person_id` and `entity_id` are real `record<>` links since the
/// entities cluster ported (ENG-120), so this step is single-engine.
async fn seed_addresses(
    application_store: &ApplicationStore,
    brand: BrandSeed,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    let Some((yaml, path)) = brand.addresses() else {
        return Ok(());
    };
    for rec in parse::<AddressRec>(yaml, path)? {
        let Some(ent) = crate::entities::find_by_name(application_store, &rec.entity.name).await?
        else {
            continue;
        };
        let (_, created) = crate::addresses::find_or_create_for_entity(
            application_store,
            &crate::addresses::NewAddress {
                entity_id: Some(ent.id),
                line1: rec.street,
                city: rec.city,
                region: rec.state,
                postal_code: rec.zip,
                country: rec.country,
                ..crate::addresses::NewAddress::default()
            },
        )
        .await?;
        if created {
            report.addresses_inserted += 1;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SocialHandleRec {
    brand: String,
    provider: String,
    handle: String,
}

async fn seed_social_handles(
    application_store: &ApplicationStore,
    yaml: &str,
    path: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<SocialHandleRec>(yaml, path)? {
        if crate::seed::compiled_brand_name(&rec.brand).is_none() {
            anyhow::bail!("{path}: `{}` is not a registered Brand", rec.brand);
        }
        crate::social_handles::set(application_store, &rec.brand, &rec.provider, &rec.handle)
            .await
            .map_err(|error| anyhow::anyhow!("{path}: {error}"))?;
        report.social_handles_written += 1;
    }
    Ok(())
}

/// A provider link a seeded Post declares. Its handle is the Brand's recorded
/// one, so the seed names only what is not yet known: both fields are nullable.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PostSocialRec {
    post_id: Option<String>,
    permalink: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PostRec {
    brand: String,
    slug: String,
    title: String,
    description: String,
    status: String,
    publish_at: String,
    #[serde(default)]
    video_asset: Option<String>,
    body_markdown: String,
    #[serde(default)]
    social: std::collections::BTreeMap<String, Option<PostSocialRec>>,
}

/// The Markdown body of every Post the brand seeds apply. The asset publish
/// gate reads it, because a seeded Post's images are published media a
/// deployment must hold even though no Markdown file in the content tree
/// names them.
///
/// # Errors
///
/// A seed document that does not parse.
pub fn seeded_post_markdown() -> anyhow::Result<Vec<String>> {
    let mut bodies = Vec::new();
    for brand in [BrandSeed::Neon, BrandSeed::Tenant] {
        if let Some((yaml, path)) = brand.posts() {
            bodies.extend(
                parse::<PostRec>(yaml, path)?
                    .into_iter()
                    .map(|rec| rec.body_markdown),
            );
        }
    }
    Ok(bodies)
}

async fn seed_posts(
    application_store: &ApplicationStore,
    yaml: &str,
    path: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<PostRec>(yaml, path)? {
        let id = format!("{path}: {}/{}", rec.brand, rec.slug);
        let publish_at = chrono::DateTime::parse_from_rfc3339(&rec.publish_at)
            .map_err(|_| anyhow::anyhow!("{id}: publish_at must be RFC 3339 with an offset"))?
            .with_timezone(&chrono::Utc);
        let mut links = Vec::new();
        for (provider, link) in &rec.social {
            let handle = crate::social_handles::find(application_store, &rec.brand, provider)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!("{id}: the Brand has no {provider} handle in SocialHandle.yaml")
                })?;
            let link = link.as_ref();
            links.push(crate::posts::SocialLink {
                provider: provider.clone(),
                account: handle.handle,
                post_id: link.and_then(|link| link.post_id.clone()),
                permalink: link.and_then(|link| link.permalink.clone()),
            });
        }
        let change = crate::posts::seed_post(
            application_store,
            &crate::posts::SourcePost {
                brand_key: &rec.brand,
                slug: &rec.slug,
                title: &rec.title,
                description: &rec.description,
                body_html: "",
                body_markdown: Some(&rec.body_markdown),
                status: &rec.status,
                publish_at,
                video_asset: rec.video_asset.as_deref(),
                vertical_video: None,
                tiktok_ai_generated: None,
                captions: crate::posts::SourceCaptions::default(),
                accounts: &[],
                social_links: &links,
            },
            chrono::Utc::now(),
        )
        .await
        .map_err(|error| anyhow::anyhow!("{id}: {error}"))?;
        if change == crate::posts::ImportChange::Created {
            report.posts_inserted += 1;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct LetterRec {
    subject: String,
    sender: String,
    mailroom: MailroomNameRef,
}

#[derive(Debug, Deserialize)]
struct MailroomNameRef {
    name: String,
}

async fn seed_letters(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<LetterRec>(sample_seeds::LETTER, "sample/Letter.yaml")? {
        let Some(mr) =
            crate::mailrooms::find_by_name(application_store, &rec.mailroom.name).await?
        else {
            continue;
        };
        if crate::letters::find_by_mailroom_sender_summary(
            application_store,
            mr.id,
            &rec.sender,
            &rec.subject,
        )
        .await?
        .is_some()
        {
            continue;
        }
        crate::letters::record(
            application_store,
            &crate::letters::NewLetter {
                mailroom_id: mr.id,
                // The canonical seed is firm-wide reference data, not tied to
                // any one matter (ENG-310).
                project_id: None,
                direction: crate::letters::DIRECTION_INCOMING.to_string(),
                sender: rec.sender,
                recipient: rec.mailroom.name.clone(),
                summary: rec.subject,
            },
        )
        .await?;
        report.letters_inserted += 1;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct AnswerRec {
    question_code: String,
    person_email: String,
    value: String,
}

async fn seed_answers(
    application_store: &ApplicationStore,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<AnswerRec>(sample_seeds::ANSWER, "sample/Answer.yaml")? {
        let Some(q) = crate::questions::find_by_code(application_store, &rec.question_code).await?
        else {
            continue;
        };
        let Some(p) =
            crate::persons::find_by_any_email(application_store, &rec.person_email).await?
        else {
            continue;
        };
        let value = crate::answers::primitive(&rec.value);
        // Idempotent on the lookup fields (question, person, value) so a
        // second dev boot inserts zero duplicates. These fixtures are
        // person-scoped and carry no Notation, so there is no state to key
        // on — the value itself is the natural key.
        if crate::answers::exists_with_value(application_store, q.id, p.id, &value).await? {
            continue;
        }
        crate::answers::record(
            application_store,
            &crate::answers::NewAnswer::new(q.id, p.id, value),
        )
        .await?;
        report.answers_inserted += 1;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct PersonEntityRoleRec {
    person: PersonEmailRef,
    entity: EntityNameRef,
    role: String,
}

async fn seed_person_entity_roles(
    application_store: &ApplicationStore,
    yaml: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<PersonEntityRoleRec>(yaml, "PersonEntityRole.yaml")? {
        let Some(p) =
            crate::persons::find_by_any_email(application_store, &rec.person.email).await?
        else {
            continue;
        };
        let Some(e) = crate::entities::find_by_name(application_store, &rec.entity.name).await?
        else {
            continue;
        };
        // `grant` is find-or-create behind the UNIQUE `entity_role_tie`
        // index, so re-seeding a live database adds nothing and two
        // concurrent seeds settle on one edge rather than racing.
        let existing = crate::entity_roles::find(application_store, p.id, e.id, &rec.role).await?;
        crate::entity_roles::grant(application_store, p.id, e.id, &rec.role).await?;
        if existing.is_none() {
            report.person_entity_roles_inserted += 1;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct PersonProjectRoleRec {
    person: PersonEmailRef,
    project: ProjectCodenameRef,
    role: String,
}

#[derive(Debug, Deserialize)]
struct ProjectCodenameRef {
    codename: String,
}

async fn seed_person_project_roles(
    application_store: &ApplicationStore,
    yaml: &str,
    report: &mut SeedReport,
) -> anyhow::Result<()> {
    for rec in parse::<PersonProjectRoleRec>(yaml, "sample/PersonProjectRole.yaml")? {
        let Some(p) =
            crate::persons::find_by_any_email(application_store, &rec.person.email).await?
        else {
            continue;
        };
        let Some(pr) =
            crate::projects::find_by_name(application_store, &rec.project.codename).await?
        else {
            continue;
        };
        if crate::projects::participation_for_person(application_store, p.id, pr.id)
            .await?
            .is_some()
        {
            continue;
        }
        crate::projects::add_participation(application_store, pr.id, p.id, &rec.role).await?;
        report.person_project_roles_inserted += 1;
    }
    Ok(())
}

/// The fee basis for a zero-fee engagement — "no fee" is a fee basis like
/// any other, and NRPC 1.5(b) requires it be told to the client in writing.
/// The generic engagement agreement (`onboarding__letter`) states no amount
/// or cadence of its own and leaves the basis to arrive as a custom clause
/// spliced into § I (ENG-146); this is that clause's canonical text (ENG-559).
pub const NO_CHARGE_FEE_CLAUSE_BODY: &str = "The Firm charges no fee for this engagement.";

/// Seed [`NO_CHARGE_FEE_CLAUSE_BODY`] onto `notation_id`, idempotently: a
/// clause already carrying this exact body is reused rather than duplicated,
/// so seeding twice never doubles the fee-basis paragraph the client signs.
///
/// The row this writes is an ordinary `notation_clauses` row
/// ([`crate::notation_clauses`]) — indistinguishable from one a lawyer typed
/// by hand, so it is edited, reordered, or removed the same way at the
/// lawyer-review clause editor.
///
/// # Errors
///
/// Propagates any database error reading or writing the notation's clauses.
pub async fn seed_no_charge_fee_clause(
    application_store: &ApplicationStore,
    notation_id: Uuid,
) -> anyhow::Result<Uuid> {
    let existing = crate::notation_clauses::for_notation(application_store, notation_id).await?;
    if let Some(clause) = existing
        .iter()
        .find(|c| c.body_markdown == NO_CHARGE_FEE_CLAUSE_BODY)
    {
        return Ok(clause.id);
    }
    let id = crate::notation_clauses::append(
        application_store,
        notation_id,
        NO_CHARGE_FEE_CLAUSE_BODY,
        None,
    )
    .await?;
    Ok(id)
}

#[cfg(test)]
mod convergence_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn the_seed_summary_names_every_count_even_when_zero() {
        let quiet = super::SeedReport::default().summary();
        assert!(quiet.starts_with("Seeded: 0 jurisdictions, 0 entity_types"));
        assert!(quiet.ends_with("0 posts, 0 glossary_terms."));
        let report = super::SeedReport {
            persons_inserted: 3,
            persons_updated: 1,
            glossary_terms_written: 7,
            ..super::SeedReport::default()
        };
        let summary = report.summary();
        assert!(summary.contains("3 persons (+1 role updates)"), "{summary}");
        assert!(summary.ends_with("7 glossary_terms."), "{summary}");
    }

    #[test]
    fn sample_matter_lookups_agree_with_one_another() {
        let codes = super::sample_matter_codes();
        assert_eq!(codes.len(), super::sample_matter_names().len());
        assert_eq!(codes.len(), super::sample_matter_clients().len());
        assert!(codes.contains(&super::SAMPLE_DIVORCE_CODE));
        for code in &codes {
            let repository =
                super::sample_matter_repository(code).expect("each sample mounts a repository");
            assert!(
                repository.ends_with(code),
                "{repository} is named for {code}"
            );
        }
        assert_eq!(super::sample_matter_repository("no-such-sample"), None);
    }

    #[test]
    fn public_seeded_templates_are_sorted_bundled_templates_without_bodies() {
        let public = super::public_seeded_templates().unwrap();
        assert!(
            !public.is_empty(),
            "the shared catalog marks some Templates public"
        );
        assert!(public
            .windows(2)
            .all(|pair| (&pair[0].title, &pair[0].code) <= (&pair[1].title, &pair[1].code)));
        let codes = super::seeded_template_codes().unwrap();
        for template in &public {
            assert!(codes.contains(&template.code));
            let markdown = super::seeded_template_markdown(&template.code).unwrap();
            assert!(
                markdown.starts_with("---"),
                "the bundled source keeps its frontmatter"
            );
        }
        assert_eq!(super::seeded_template_markdown("no-such-template"), None);
    }

    #[test]
    fn brand_seed_keys_match_the_hosting_site_keys() {
        assert_eq!(super::BrandSeed::Neon.as_str(), "neon");
        assert_eq!(super::BrandSeed::Tenant.as_str(), "tenant");
    }

    #[test]
    fn a_crlf_closer_before_a_later_lf_one_ends_the_frontmatter() {
        let mixed = "---\r\ntitle: Synthetic\r\n---\r\nBody\n---\nTrailer\n";
        assert_eq!(
            super::split_template(mixed),
            Some(("title: Synthetic", "Body\n---\nTrailer\n"))
        );
        let lf_first = "---\ntitle: Synthetic\n---\nBody\r\n---\r\n";
        assert_eq!(
            super::split_template(lf_first),
            Some(("title: Synthetic", "Body\r\n---\r\n"))
        );
    }

    #[test]
    fn seeded_post_markdown_reads_every_brand_post_body() {
        let bodies = super::seeded_post_markdown().unwrap();
        assert!(!bodies.is_empty());
        assert!(bodies.iter().all(|body| !body.trim().is_empty()));
    }

    #[tokio::test]
    async fn e2e_bot_seed_is_an_admitted_lawyer_with_one_membership_and_intake_access() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let root = tempfile::tempdir().unwrap();
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
            super::seed_canonical(&db, &storage).await.unwrap();
            let bot = crate::persons::find_by_email_ci(&db, super::E2E_BOT_EMAIL)
                .await
                .unwrap()
                .expect("e2e bot person seeded");
            assert_eq!(bot.role, crate::persons::Role::Lawyer);
            assert!(crate::persons::is_admitted(&db, bot.id).await.unwrap());
            let memberships = crate::firms::memberships_for_person(&db, bot.id)
                .await
                .unwrap();
            assert_eq!(
                memberships.len(),
                1,
                "exactly one firm membership keeps synthetic imports off firm_ambiguous"
            );
            assert_eq!(
                memberships[0].membership,
                crate::firms::FirmMembership::Lawyer
            );
            assert!(
                crate::firm_membership_records::reaches_intake(bot.id, memberships[0].firm_id)
                    .await
                    .unwrap(),
                "the bot needs the intake_access grant to see seeded inbox threads"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn startup_seed_replays_on_postgres_without_a_source_handle() {
        crate::test_support::with_postgres(async {
            let source = crate::application_store::ApplicationStore::uninitialized();
            let root = tempfile::tempdir().unwrap();
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
            for environment in [
                crate::DeploymentEnvironment::Production,
                crate::DeploymentEnvironment::Dev,
            ] {
                Box::pin(super::seed_environment_with(
                    &source,
                    &storage,
                    environment,
                    super::BrandSeed::Neon,
                ))
                .await
                .unwrap();
            }
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM project")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(projects, 4);

            // A sample person renamed in a persisted database is restored by the next dev seed.
            sqlx::query("UPDATE person SET name='Drifted Clerk' WHERE email='clerk@neonlaw.com'")
                .execute(pg.pool())
                .await
                .unwrap();
            let repaired = Box::pin(super::seed_environment_with(
                &source,
                &storage,
                crate::DeploymentEnvironment::Dev,
                super::BrandSeed::Neon,
            ))
            .await
            .unwrap();
            assert!(repaired.persons_updated >= 1);
            let name: String =
                sqlx::query_scalar("SELECT name FROM person WHERE email='clerk@neonlaw.com'")
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            assert_eq!(name, "Clara Clerk");
        })
        .await;
    }

    /// The reference seeds converge under the PostgreSQL catalog authority:
    /// a second boot writes nothing and SurrealDB receives no row.
    #[tokio::test]
    async fn reference_seeds_are_idempotent_under_the_postgres_catalog_authority() {
        crate::test_support::with_postgres(async {
            let (options, database) = crate::postgres::fixtures::fresh_schema().await;
            let pg = crate::postgres::fixtures::connect(&options, &database).await;
            let db = crate::application_store::ApplicationStore::uninitialized();
            let seed = || async {
                let mut report = SeedReport::default();
                super::seed_glossary_terms(&db, &mut report).await.unwrap();
                super::seed_jurisdictions(&db, &mut report).await.unwrap();
                super::seed_entity_types(&db, &mut report).await.unwrap();
                super::seed_questions(&db, super::canonical::QUESTION, &mut report)
                    .await
                    .unwrap();
                report
            };
            let (first, second) = crate::postgres::catalog::with_test_db(pg.clone(), async {
                (seed().await, seed().await)
            })
            .await;
            assert!(first.jurisdictions_inserted > 0 && first.entity_types_inserted > 0);
            assert!(first.questions_inserted > 0);
            assert_eq!(
                (
                    second.jurisdictions_inserted,
                    second.entity_types_inserted,
                    second.questions_inserted
                ),
                (0, 0, 0)
            );
            let held: i64 = sqlx::query_scalar("SELECT count(*) FROM jurisdiction")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(usize::try_from(held).unwrap(), first.jurisdictions_inserted);
            assert!(crate::jurisdictions::list_governing(&db)
                .await
                .unwrap()
                .is_empty());
            assert!(crate::questions::list_all(&db).await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn brand_posts_seed_once_and_keep_confirmed_video_links() {
        crate::test_support::with_postgres(async {
        let db = crate::application_store::ApplicationStore::uninitialized();
        crate::test_support::seed_compiled_brands_postgres(&db).await;
        let (handles, handles_path) = BrandSeed::Neon.social_handles().unwrap();
        let (posts, posts_path) = BrandSeed::Neon.posts().unwrap();
        let mut first = SeedReport::default();
        seed_social_handles(&db, handles, handles_path, &mut first)
            .await
            .unwrap();
        seed_posts(&db, posts, posts_path, &mut first)
            .await
            .unwrap();
        assert_eq!(first.posts_inserted, 15);
        let announcement =
            crate::posts::find_by_brand_slug(&db, "neon", "navigator-is-open-source")
                .await
                .unwrap()
                .expect("the public-source announcement is seeded");
        assert_eq!(announcement.status, "published");
        let mut second = SeedReport::default();
        seed_social_handles(&db, handles, handles_path, &mut second)
            .await
            .unwrap();
        seed_posts(&db, posts, posts_path, &mut second)
            .await
            .unwrap();
        assert_eq!(second.posts_inserted, 0, "a second boot inserts nothing");
        let draft = crate::posts::find_by_brand_slug(&db, "neon", "one-message-several-views")
            .await
            .unwrap()
            .expect("the message architecture draft is seeded");
        assert_eq!(draft.status, "draft");
        let published = crate::posts::published_for_brand(&db, "neon", chrono::Utc::now())
            .await
            .unwrap();
        assert!(published.iter().all(|post| post.id != draft.id));
        let vesta = crate::posts::published_for_brand(&db, "vesta", chrono::Utc::now())
            .await
            .unwrap();
        let expected = [
            ("video-update-2026-10-18", "2026-10-18"),
            ("video-update-2026-10-17", "2026-10-17"),
            ("video-update-2026-10-16", "2026-10-16"),
            ("video-update-2026-10-15", "2026-10-15"),
            ("video-update-2026-10-14", "2026-10-14"),
            ("astrology-forecast-2026-10-13", "2026-10-13"),
            ("the-hardest-part-is-getting-started", "2026-10-12"),
        ];
        assert_eq!(vesta.len(), expected.len() + 2);
        for (post, (slug, asset, caption)) in vesta.iter().take(2).zip([
            (
                "where-should-you-go-in-life-20261020",
                "img/vesta/where-should-you-go-in-life-20261020.mp4",
                "Where should you go in life? #EstatePlanning #YOLO",
            ),
            (
                "video-update-2026-10-19",
                "img/vesta/video-update-20261019.mp4",
                "Happy Monday, another day, another opportunity to have meaningful conversations with our clients. #EstatePlanning",
            ),
        ]) {
            assert_eq!(post.slug, slug);
            assert_eq!(post.video_asset.as_deref(), Some(asset));
            assert_eq!(post.description, caption);
            assert_eq!(post.body_markdown.as_deref().map(str::trim), Some(caption));
            assert!(post.social_links.is_empty());
        }
        for (post, (slug, date)) in vesta.iter().skip(2).zip(expected) {
            assert_eq!(post.slug, slug);
            assert_eq!(
                post.video_asset,
                Some(format!("img/vesta-updates/{date}.mp4"))
            );
            let mut providers: Vec<_> = post
                .social_links
                .iter()
                .map(|link| link.provider.as_str())
                .collect();
            providers.sort_unstable();
            assert_eq!(
                providers,
                ["facebook", "instagram", "tiktok"],
                "{}",
                post.slug
            );
            assert!(post
                .social_links
                .iter()
                .all(|link| link.permalink.is_some()));
        }

        let post = crate::posts::find_by_brand_slug(&db, "neon", "thanks-apple")
            .await
            .unwrap()
            .expect("the first post is seeded");
        assert_eq!(post.title, "Thanks, Apple");
        assert!(post.body_markdown.is_some_and(|md| md.contains("Friends,")));
        assert!(post.social_links.is_empty());
        let handle = crate::social_handles::find(&db, "neon", "x").await.unwrap();
        assert_eq!(handle.map(|h| h.handle).as_deref(), Some("NeonLawUSA"));
    })
        .await;
    }

    #[tokio::test]
    async fn a_seeded_post_cannot_link_a_provider_the_brand_has_no_handle_on() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            crate::test_support::seed_compiled_brands_postgres(&db).await;
            let yaml = "records:\n  - brand: neon\n    slug: linked\n    title: Linked\n    \
                    description: A post.\n    status: published\n    \
                    publish_at: \"2026-01-02T00:00:00Z\"\n    body_markdown: Body.\n    \
                    social:\n      x: ~\n";
            let mut report = SeedReport::default();
            let error = seed_posts(&db, yaml, "test.yaml", &mut report)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("no x handle"), "{error}");
            crate::social_handles::set(&db, "neon", "x", "NeonLawUSA")
                .await
                .unwrap();
            seed_posts(&db, yaml, "test.yaml", &mut report)
                .await
                .unwrap();
            let post = crate::posts::find_by_brand_slug(&db, "neon", "linked")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(post.social_links.len(), 1);
            assert_eq!(post.social_links[0].account, "NeonLawUSA");
            assert_eq!(post.social_links[0].permalink, None);
        })
        .await;
    }

    use super::{
        normalized_body_bytes, reconcile_yaml, seed_canonical, seed_no_charge_fee_clause,
        seed_posts, seed_social_handles, seeded_clause_sources, seeded_template_codes,
        split_template, template_code, validate_yaml, BrandSeed, ReconcileAction, ReconcileActor,
        RefusedRecord, ScopeViolation, SeedModel, SeedReport, TemplateFrontmatter, COMPILED_BRANDS,
        NO_CHARGE_FEE_CLAUSE_BODY, SEEDED_TEMPLATES,
    };
    use crate::jurisdictions::{self, NewJurisdiction};
    use crate::persons::{self, NewPerson, Role};
    use crate::question_registry::QuestionType;
    use crate::{entities, entity_types, projects};

    /// Every key a Firm is seeded wearing has a `brand` row to wear.
    ///
    /// `seed_practice` attaches each [`crate::firms::CLOSED_BRAND_KEYS`]
    /// entry through `attach_brand`, which refuses a key no `brand` row
    /// names — so a key missing from [`COMPILED_BRANDS`] fails the boot seed
    /// and crash-loops the pod, which is what five practice brands did in
    /// the release gate. Order is asserted too, because the two lists are
    /// read as one registry.
    #[test]
    fn compiled_brands_cover_every_closed_brand_key() {
        let seeded: Vec<&str> = COMPILED_BRANDS.iter().map(|brand| brand.key).collect();
        assert_eq!(
            seeded,
            crate::firms::CLOSED_BRAND_KEYS.to_vec(),
            "every CLOSED_BRAND_KEYS entry needs a COMPILED_BRANDS row, in the same order"
        );
    }

    /// Each seeded brand carries a distinct name and key, because
    /// `brand.name` and `brand.brand_key` are both UNIQUE indexes: a
    /// repeated value would make the second row's `create` fail as a
    /// duplicate of the first and leave that key unregistered.
    #[test]
    fn compiled_brand_names_and_keys_are_distinct() {
        for (index, brand) in COMPILED_BRANDS.iter().enumerate() {
            for other in &COMPILED_BRANDS[index + 1..] {
                assert_ne!(brand.name, other.name, "two compiled brands share a name");
                assert_ne!(brand.key, other.key, "two compiled brands share a key");
            }
        }
    }

    /// An unrestricted (interactive lawyer) reconcile actor — no session
    /// scope, full authority. The baseline every unscoped test reconciles
    /// under; scope tests below build their own [`ReconcileActor`].
    fn unrestricted_actor() -> ReconcileActor<'static> {
        ReconcileActor {
            bootstrap_owner_email: None,
            actor_role: Role::Owner,
            may_change_roles: true,
            project_scope: None,
            dry_run: false,
            actor_person_id: None,
        }
    }

    /// A filesystem-backed storage at a fixed path so the bytes a seed
    /// writes are readable by a later `templates::body` call in the same
    /// test — blobs are content-addressed, so sharing the dir across
    /// tests is safe (identical bytes dedup).
    async fn fs_storage() -> std::sync::Arc<dyn cloud::StorageService> {
        std::sync::Arc::new(
            cloud::FsStorage::new(std::env::temp_dir().join("navigator-seed-test-storage"))
                .await
                .expect("temp FsStorage"),
        )
    }

    #[tokio::test]
    async fn operator_person_seed_creates_then_overwrites_only_when_requested() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let initial = r"
lookup_fields:
  - email
records:
  - email: operator@example.com
    name: First Name
";
            let changed = r"
lookup_fields:
  - email
records:
  - email: operator@example.com
    name: Updated Name
";

            let created = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                initial,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("create from seed");
            assert_eq!(
                (created.created, created.updated, created.unchanged),
                (1, 0, 0)
            );

            let unchanged = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                changed,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("default leaves match alone");
            assert_eq!(
                (unchanged.created, unchanged.updated, unchanged.unchanged),
                (0, 0, 1)
            );
            assert_eq!(
                persons::find_by_email_ci(&application_store, "operator@example.com")
                    .await
                    .unwrap()
                    .unwrap()
                    .name,
                "First Name"
            );

            let overwritten = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                changed,
                "Firm",
                true,
                &unrestricted_actor(),
            )
            .await
            .expect("overwrite matching record");
            assert_eq!(
                (
                    overwritten.created,
                    overwritten.updated,
                    overwritten.unchanged
                ),
                (0, 1, 0)
            );
            assert_eq!(
                persons::find_by_email_ci(&application_store, "operator@example.com")
                    .await
                    .unwrap()
                    .unwrap()
                    .name,
                "Updated Name"
            );
        })
        .await;
    }

    /// Approve `firm.example.com` as a Brand domain by giving the fixture
    /// `neon` Brand that website URL.
    async fn approve_brand_domain(application_store: &crate::application_store::ApplicationStore) {
        crate::test_support::seed_compiled_brands_postgres(application_store).await;
        let brand = crate::brands::find_by_key(application_store, "neon")
            .await
            .unwrap()
            .expect("fixture brand");
        crate::brands::set_website_url(
            application_store,
            Role::Owner,
            brand.id,
            Some("https://firm.example.com"),
        )
        .await
        .unwrap();
    }

    fn role_person_yaml(email: &str, role: &str) -> String {
        format!(
            "lookup_fields:\n  - email\nrecords:\n  - email: {email}\n    name: Co Counsel\n    role: {role}\n"
        )
    }

    async fn stored_role(
        application_store: &crate::application_store::ApplicationStore,
        email: &str,
    ) -> Role {
        persons::find_by_email_ci(application_store, email)
            .await
            .unwrap()
            .expect("person")
            .role
    }

    #[tokio::test]
    async fn operator_person_seed_role_lawyer_on_a_brand_domain_is_created_as_lawyer() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            approve_brand_domain(&application_store).await;
            let yaml = role_person_yaml("counsel@firm.example.com", "lawyer");

            let dry = ReconcileActor {
                dry_run: true,
                ..unrestricted_actor()
            };
            let plan = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &dry,
            )
            .await
            .expect("plan a lawyer on a Brand domain");
            assert_eq!(plan.records[0].action, ReconcileAction::New);

            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("import a lawyer on a Brand domain");
            assert_eq!(
                stored_role(&application_store, "counsel@firm.example.com").await,
                Role::Lawyer
            );
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_role_lawyer_off_every_brand_domain_is_refused() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            approve_brand_domain(&application_store).await;
            let yaml = format!(
                "{}  - email: counsel@elsewhere.example\n    name: Outside\n    role: lawyer\n",
                person_yaml("first@example.com", "First")
            );

            let error = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect_err("a lawyer off every Brand domain is refused");
            let message = error.to_string();
            assert!(
                message.contains("requires an email on a Brand's domain"),
                "{message}"
            );
            assert!(message.contains("firm.example.com"), "{message}");
            // The refusal is checked before any record is written.
            assert!(
                persons::find_by_email_ci(&application_store, "first@example.com")
                    .await
                    .unwrap()
                    .is_none()
            );

            let admin = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &role_person_yaml("boss@firm.example.com", "admin"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect_err("admin is never seeded");
            assert!(admin.to_string().contains("cannot be seeded"));
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_without_a_role_creates_a_client_and_keeps_an_existing_tier() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            approve_brand_domain(&application_store).await;
            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("client@example.com", "Plain Client"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("import without a role");
            assert_eq!(
                stored_role(&application_store, "client@example.com").await,
                Role::Client
            );

            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &role_person_yaml("counsel@firm.example.com", "lawyer"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("seed a lawyer");
            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("counsel@firm.example.com", "Renamed Counsel"),
                "Firm",
                true,
                &unrestricted_actor(),
            )
            .await
            .expect("overwrite without a role");
            assert_eq!(
                stored_role(&application_store, "counsel@firm.example.com").await,
                Role::Lawyer
            );
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_changes_an_existing_role_only_under_overwrite() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            approve_brand_domain(&application_store).await;
            let email = "counsel@firm.example.com";
            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml(email, "Co Counsel"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("seed a client");
            let promote = role_person_yaml(email, "lawyer");

            let held = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &promote,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("import without overwrite");
            assert_eq!(held.records[0].action, ReconcileAction::Unchanged);
            assert!(held.records[0].warnings[0].contains("--overwrite"));
            assert_eq!(stored_role(&application_store, email).await, Role::Client);

            let no_authority = ReconcileActor {
                may_change_roles: false,
                ..unrestricted_actor()
            };
            let refused = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &promote,
                "Firm",
                true,
                &no_authority,
            )
            .await
            .expect_err("a session without role authority is refused, not ignored");
            assert!(refused.to_string().contains("cannot assign role"));
            assert_eq!(stored_role(&application_store, email).await, Role::Client);

            let changed = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &promote,
                "Firm",
                true,
                &unrestricted_actor(),
            )
            .await
            .expect("overwrite the role");
            assert_eq!(changed.records[0].action, ReconcileAction::Changed);
            assert!(changed.records[0]
                .changed_fields
                .contains(&"role".to_string()));
            assert_eq!(stored_role(&application_store, email).await, Role::Lawyer);

            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &role_person_yaml(email, "client"),
                "Firm",
                true,
                &unrestricted_actor(),
            )
            .await
            .expect("an explicit client demotes under overwrite");
            assert_eq!(stored_role(&application_store, email).await, Role::Client);
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_dry_run_flags_a_new_person_sharing_a_name() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        reconcile_yaml(
            &application_store,
            SeedModel::Person,
            &person_yaml("old.firm@example.com", "Pat Attorney"),
            "Firm",
            false,
            &unrestricted_actor(),
        )
        .await
        .expect("seed existing person");

        let moved = "lookup_fields:\n  - email\nrecords:\n  - email: new.firm@example.com\n    name: pat attorney\n  - email: other@example.com\n    name: Someone Else\n";
        let dry = ReconcileActor {
            dry_run: true,
            actor_person_id: None,
            ..unrestricted_actor()
        };
        let report = reconcile_yaml(&application_store, SeedModel::Person, moved, "Firm", false, &dry)
            .await
            .expect("plan person seed");

        assert_eq!(report.records[0].action, ReconcileAction::New);
        assert_eq!(report.records[0].warnings.len(), 1);
        assert!(report.records[0].warnings[0].contains("old.firm@example.com"));
        assert!(report.records[1].warnings.is_empty());

        // A real write is not annotated, and the planned row is not created.
        assert!(persons::find_by_email_ci(&application_store, "new.firm@example.com")
            .await
            .expect("read")
            .is_none());
    })
        .await;
    }

    fn moved_person_yaml(extra: &str) -> String {
        format!(
            "lookup_fields:\n  - email\nrecords:\n  - email: new.firm@example.com\n    name: Pat Attorney\n{extra}"
        )
    }

    #[tokio::test]
    async fn operator_person_seed_matches_previous_email_so_a_move_updates_one_person() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("old.firm@example.com", "Pat Attorney"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("seed existing person");
            let before = persons::find_by_email_ci(&application_store, "old.firm@example.com")
                .await
                .unwrap()
                .unwrap();
            let moved = moved_person_yaml("    previous_email: old.firm@example.com\n");

            let dry = ReconcileActor {
                dry_run: true,
                ..unrestricted_actor()
            };
            let plan = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &moved,
                "Firm",
                true,
                &dry,
            )
            .await
            .expect("plan the move");
            assert_eq!(plan.records[0].action, ReconcileAction::Changed);
            assert!(plan.records[0]
                .changed_fields
                .contains(&"email".to_string()));
            assert!(plan.records[0].warnings.is_empty());
            assert!(
                persons::find_by_email_ci(&application_store, "new.firm@example.com")
                    .await
                    .unwrap()
                    .is_none()
            );

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &moved,
                "Firm",
                true,
                &unrestricted_actor(),
            )
            .await
            .expect("apply the move");
            assert_eq!(report.created, 0);
            assert_eq!(report.updated, 1);
            let after = persons::find_by_email_ci(&application_store, "new.firm@example.com")
                .await
                .unwrap()
                .expect("the person now answers to the new primary email");
            assert_eq!(after.id, before.id);
            let found = persons::find_by_any_email(&application_store, "old.firm@example.com")
                .await
                .unwrap();
            assert_eq!(found.map(|p| p.id), Some(before.id));

            // Re-running the same document changes nothing.
            let again = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &moved,
                "Firm",
                true,
                &unrestricted_actor(),
            )
            .await
            .expect("rerun");
            assert_eq!(again.updated, 0);
            assert_eq!(again.unchanged, 1);
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_records_listed_emails_as_aliases() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let yaml = moved_person_yaml("    emails:\n      - pat@elsewhere.example\n");
            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("create with an alias");
            let person = persons::find_by_email_ci(&application_store, "new.firm@example.com")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                persons::aliases(&application_store, person.id)
                    .await
                    .unwrap(),
                vec!["pat@elsewhere.example"]
            );
            let found = persons::find_by_any_email(&application_store, "pat@elsewhere.example")
                .await
                .unwrap();
            assert_eq!(found.map(|p| p.id), Some(person.id));
        })
        .await;
    }

    /// LAW-590: a record naming an existing Person by email may omit `name`
    /// and add only a phone, even with --overwrite; creating a Person still
    /// needs a name.
    #[tokio::test]
    async fn a_phone_only_record_updates_an_existing_person_and_keeps_its_name() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            persons::create(
                &application_store,
                &NewPerson::new("Stored Client", "phone.only@example.com"),
            )
            .await
            .unwrap();
            let yaml = "lookup_fields:\n  - email\nrecords:\n  - email: phone.only@example.com\n    phone: \"+17025550199\"\n";
            for overwrite in [false, true] {
                let report = reconcile_yaml(
                    &application_store,
                    SeedModel::Person,
                    yaml,
                    "Firm",
                    overwrite,
                    &unrestricted_actor(),
                )
                .await
                .expect("a phone-only record names an existing Person");
                assert_eq!(report.created, 0, "overwrite {overwrite}");
            }
            let stored = persons::find_by_email_ci(&application_store, "phone.only@example.com")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.name, "Stored Client");
            let phones = crate::person_phones::list_phones(&application_store, stored.id)
                .await
                .unwrap();
            assert_eq!(
                phones.iter().map(|phone| phone.e164.as_str()).collect::<Vec<_>>(),
                vec!["+17025550199"]
            );

            let unnamed_new = "lookup_fields:\n  - email\nrecords:\n  - email: nobody.yet@example.com\n    phone: \"+17025550198\"\n";
            let refused = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                unnamed_new,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect_err("creating a Person needs a name");
            assert!(refused.to_string().contains("needs a `name`"), "{refused}");
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_imports_phone_numbers() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let person = persons::create(
                &application_store,
                &NewPerson::new("Stored Client", "new.firm@example.com"),
            )
            .await
            .unwrap();
            crate::person_phones::set_phone(
                &application_store,
                person.id,
                "+17025550142",
                crate::person_phones::PhoneLabel::Mobile,
                true,
            )
            .await
            .unwrap();
            let yaml = moved_person_yaml(
                "    phone: \"+17025550123\"\n    phones:\n      - number: \"(702) 555-0142\"\n        label: work\n",
            );

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("add the missing phone without overwriting the held one");

            assert_eq!((report.created, report.updated, report.unchanged), (0, 1, 0));
            assert_eq!(report.records[0].changed_fields, vec!["phones"]);
            let stored = persons::find_by_email_ci(&application_store, "new.firm@example.com")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                stored.name, "Stored Client",
                "without overwrite, the name stays"
            );
            let phones = crate::person_phones::list_phones(&application_store, person.id)
                .await
                .unwrap();
            assert_eq!(
                phones
                    .iter()
                    .map(|phone| (phone.e164.as_str(), phone.label.as_str(), phone.is_primary))
                    .collect::<Vec<_>>(),
                vec![
                    ("+17025550142", "mobile", true),
                    ("+17025550123", "mobile", false)
                ],
                "the added number does not replace the held number or its primary flag"
            );

            let again = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("re-import the same phone");
            assert_eq!((again.updated, again.unchanged), (0, 1));
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_refuses_a_number_that_is_not_e164() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let yaml = moved_person_yaml("    phone: \"555-1234\"\n");
            let error = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect_err("a seven-digit line is not an E.164 number");
            assert!(
                error.to_string().contains("E.164") && error.to_string().contains("555-1234"),
                "the rejection names the bad input and the expected format: {error}"
            );
            assert!(
                persons::find_by_email_ci(&application_store, "new.firm@example.com")
                    .await
                    .expect("read")
                    .is_none(),
                "validation runs before any write, so the person is not created"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_refuses_addresses_that_belong_to_two_people() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        for (email, name) in [("a@example.com", "Pat A"), ("b@example.com", "Pat B")] {
            reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml(email, name),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("seed");
        }
        let yaml = "lookup_fields:\n  - email\nrecords:\n  - email: a@example.com\n    name: Pat A\n    previous_email: b@example.com\n";
        let error = reconcile_yaml(
            &application_store,
            SeedModel::Person,
            yaml,
            "Firm",
            true,
            &unrestricted_actor(),
        )
        .await
        .expect_err("two people");
        assert!(error.to_string().contains("site person merge"), "{error}");
    })
        .await;
    }

    #[tokio::test]
    async fn operator_person_seed_dry_run_plans_without_writing() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let existing = person_yaml("existing@example.com", "Original Name");
        reconcile_yaml(
            &application_store,
            SeedModel::Person,
            &existing,
            "Firm",
            false,
            &unrestricted_actor(),
        )
        .await
        .expect("seed existing person");

        let planned = "lookup_fields:\n  - email\nrecords:\n  - email: existing@example.com\n    name: Revised Name\n    profile_image_url: https://example.com/revised.png\n  - email: new@example.com\n    name: New Person\n";
        let report = reconcile_yaml(
            &application_store,
            SeedModel::Person,
            planned,
            "Firm",
            true,
            &ReconcileActor {
                dry_run: true,
                actor_person_id: None,
                ..unrestricted_actor()
            },
        )
        .await
        .expect("plan person seed");

        assert_eq!(
            (report.created, report.updated, report.unchanged),
            (1, 1, 0)
        );
        assert_eq!(report.records[0].key, "existing@example.com");
        assert_eq!(report.records[0].action, ReconcileAction::Changed);
        assert_eq!(
            report.records[0].changed_fields,
            vec!["name", "profile_image_url"]
        );
        assert_eq!(report.records[1].action, ReconcileAction::New);
        assert!(persons::find_by_email_ci(&application_store, "new@example.com")
            .await
            .expect("read planned person")
            .is_none());

        let unchanged = reconcile_yaml(
            &application_store,
            SeedModel::Person,
            &existing,
            "Firm",
            true,
            &ReconcileActor {
                dry_run: true,
                actor_person_id: None,
                ..unrestricted_actor()
            },
        )
        .await
        .expect("plan unchanged person seed");
        assert_eq!(
            (unchanged.created, unchanged.updated, unchanged.unchanged),
            (0, 0, 1)
        );
        assert_eq!(unchanged.records[0].action, ReconcileAction::Unchanged);

        let applied = reconcile_yaml(
            &application_store,
            SeedModel::Person,
            planned,
            "Firm",
            true,
            &unrestricted_actor(),
        )
        .await
        .expect("apply person seed");
        assert_eq!((applied.created, applied.updated), (1, 1));
        let revised = persons::find_by_email_ci(&application_store, "existing@example.com")
            .await
            .expect("read revised person")
            .expect("revised person exists");
        assert_eq!(revised.name, "Revised Name");
        assert_eq!(
            revised.profile_image_url.as_deref(),
            Some("https://example.com/revised.png")
        );
    })
        .await;
    }

    #[tokio::test]
    async fn operator_entity_seed_dry_run_resolves_references_without_writing() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let entity_type = entity_types::create(&application_store, "Corporation")
            .await
            .expect("create entity type");
        let original_jurisdiction =
            jurisdictions::create(&application_store, &NewJurisdiction::new("Nevada", "NV", "state"))
                .await
                .expect("create original jurisdiction");
        let revised_jurisdiction =
            jurisdictions::create(&application_store, &NewJurisdiction::new("California", "CA", "state"))
                .await
                .expect("create revised jurisdiction");
        let entity = entities::create(
            &application_store,
            &entities::NewEntity {
                name: "Acme Example".into(),
                entity_type_id: entity_type.id,
                jurisdiction_id: original_jurisdiction.id,
                phone: None,
                url: None,
                accounting_contact_id: None,
                firm_anchor_key: None,
            },
        )
        .await
        .expect("create existing entity");
        let planned = "lookup_fields:\n  - name\n  - entity_type_id\nrecords:\n  - name: Acme Example\n    entity_type:\n      name: Corporation\n      jurisdiction:\n        name: California\n  - name: New Example\n    entity_type:\n      name: Corporation\n      jurisdiction:\n        name: California\n";
        let report = reconcile_yaml(
            &application_store,
            SeedModel::Entity,
            planned,
            "Firm",
            true,
            &ReconcileActor {
                dry_run: true,
                actor_person_id: None,
                ..unrestricted_actor()
            },
        )
        .await
        .expect("plan entity seed");

        assert_eq!(
            (report.created, report.updated, report.unchanged),
            (1, 1, 0)
        );
        assert_eq!(report.records[0].key, "Acme Example / Corporation");
        assert_eq!(report.records[0].action, ReconcileAction::Changed);
        assert_eq!(report.records[0].changed_fields, vec!["jurisdiction"]);
        assert_eq!(report.records[1].action, ReconcileAction::New);
        let persisted = entities::find_by_id(&application_store, entity.id)
            .await
            .expect("read existing entity")
            .expect("existing entity remains");
        assert_eq!(persisted.jurisdiction_id, original_jurisdiction.id);
        assert_ne!(persisted.jurisdiction_id, revised_jurisdiction.id);
        assert!(
            entities::find_by_name_and_type(&application_store, "New Example", entity_type.id)
                .await
                .expect("read planned entity")
                .is_none()
        );
    })
        .await;
    }

    /// A create names the jurisdiction it resolved, so `--dry-run` (and the
    /// applied run) tells the operator which one an entity landed under
    /// rather than leaving it to be discovered by reading the row back.
    #[tokio::test]
    async fn entity_seed_names_the_jurisdiction_it_resolved() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        entity_types::create(&application_store, "Human")
            .await
            .expect("create entity type");
        jurisdictions::create(&application_store, &NewJurisdiction::new("Washington", "WA", "state"))
            .await
            .expect("create jurisdiction");
        let yaml = "lookup_fields:\n  - name\n  - entity_type_id\nrecords:\n  - name: A Client\n    entity_type:\n      name: Human\n      jurisdiction:\n        name: Washington\n";

        let report = reconcile_yaml(
            &application_store,
            SeedModel::Entity,
            yaml,
            "Firm",
            true,
            &ReconcileActor {
                dry_run: true,
                actor_person_id: None,
                ..unrestricted_actor()
            },
        )
        .await
        .expect("plan entity seed");

        assert_eq!(
            report.records[0].jurisdiction.as_deref(),
            Some("Washington")
        );
    })
        .await;
    }

    /// A record with no declared jurisdiction is refused rather than
    /// silently resolved to the firm's own state — the ENG-518 defect: a
    /// production seed once wrote a client's entity into `Nevada` this way,
    /// with nothing in the output saying so.
    #[tokio::test]
    async fn entity_seed_without_a_declared_jurisdiction_is_refused() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        entity_types::create(&application_store, "Human")
            .await
            .expect("create entity type");
        let yaml = "lookup_fields:\n  - name\n  - entity_type_id\nrecords:\n  - name: A Client\n    entity_type:\n      name: Human\n";

        let error = reconcile_yaml(
            &application_store,
            SeedModel::Entity,
            yaml,
            "Firm",
            true,
            &ReconcileActor {
                dry_run: true,
                actor_person_id: None,
                ..unrestricted_actor()
            },
        )
        .await
        .expect_err("a record with no jurisdiction must be refused, not defaulted");
        let message = error.to_string();
        assert!(message.contains("A Client"), "{message}");
        assert!(message.contains("jurisdiction"), "{message}");
        assert!(
            entities::find_by_name(&application_store, "A Client")
                .await
                .expect("read")
                .is_none(),
            "the refused record must not be written"
        );
    })
        .await;
    }

    async fn project_fixture(
        application_store: &crate::application_store::ApplicationStore,
        code: &str,
    ) -> projects::Project {
        crate::test_support::seed_compiled_brands_postgres(application_store).await;
        projects::create(
            application_store,
            &projects::NewProject {
                code: code.into(),
                name: code.into(),
                status: "open".into(),
                entity_id: crate::test_support::seed_entity(application_store).await,
                ..Default::default()
            },
        )
        .await
        .expect("create fixture project")
    }

    fn scoped_actor(project_code: &str) -> ReconcileActor<'_> {
        ReconcileActor {
            bootstrap_owner_email: None,
            actor_role: Role::Lawyer,
            may_change_roles: false,
            project_scope: Some(project_code),
            dry_run: false,
            actor_person_id: None,
        }
    }

    fn person_yaml(email: &str, name: &str) -> String {
        format!("lookup_fields:\n  - email\nrecords:\n  - email: {email}\n    name: {name}\n")
    }

    fn downcasts_to<E: std::error::Error + Send + Sync + 'static>(
        error: &anyhow::Error,
        expected: impl Fn(&E) -> bool,
    ) -> bool {
        error.downcast_ref::<E>().is_some_and(expected)
    }

    #[tokio::test]
    async fn scoped_person_create_links_to_the_scoped_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("new@example.com", "New Person"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect("scoped create is allowed");
            assert_eq!((report.created, report.updated), (1, 0));

            let person = persons::find_by_email_ci(&application_store, "new@example.com")
                .await
                .unwrap()
                .unwrap();
            assert!(
                projects::participation_for_person(&application_store, person.id, project.id)
                    .await
                    .unwrap()
                    .is_some(),
                "a newly seeded person must be linked to the scope's project"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_person_update_is_allowed_when_already_in_the_scoped_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let person = persons::create(
                &application_store,
                &NewPerson::new("Old Name", "in@example.com"),
            )
            .await
            .unwrap();
            projects::add_participation(&application_store, project.id, person.id, "client")
                .await
                .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("in@example.com", "Renamed"),
                "Firm",
                true,
                &scoped_actor("acme"),
            )
            .await
            .expect("update within the scoped project is allowed");
            assert_eq!((report.created, report.updated), (0, 1));
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_person_update_links_a_record_from_another_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let other = project_fixture(&application_store, "widget-works").await;
            let person = persons::create(
                &application_store,
                &NewPerson::new("Elsewhere", "elsewhere@example.com"),
            )
            .await
            .unwrap();
            projects::add_participation(&application_store, other.id, person.id, "client")
                .await
                .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("elsewhere@example.com", "Renamed"),
                "Firm",
                true,
                &scoped_actor("acme"),
            )
            .await
            .expect("a scoped session links the person it names (ENG-1446)");
            assert_eq!((report.created, report.updated), (0, 1));
            assert!(
                projects::participation_for_person(&application_store, person.id, project.id)
                    .await
                    .unwrap()
                    .is_some(),
                "the record is linked to the scope's project"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_person_update_links_a_record_with_no_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let person = persons::create(
                &application_store,
                &NewPerson::new("Unlinked", "unlinked@example.com"),
            )
            .await
            .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("unlinked@example.com", "Renamed"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect("the record with no link is claimed for the scope (ENG-1446)");
            assert_eq!((report.created, report.unchanged), (0, 1));
            assert!(
                projects::participation_for_person(&application_store, person.id, project.id)
                    .await
                    .unwrap()
                    .is_some(),
                "the record is linked to the scope's project"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_person_dry_run_links_nothing() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let person = persons::create(
                &application_store,
                &NewPerson::new("Unlinked", "unlinked@example.com"),
            )
            .await
            .unwrap();
            let actor = ReconcileActor {
                dry_run: true,
                ..scoped_actor("acme")
            };

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("unlinked@example.com", "Renamed"),
                "Firm",
                false,
                &actor,
            )
            .await
            .expect("a dry run plans the reconciliation without linking");
            assert_eq!((report.created, report.unchanged), (0, 1));
            assert!(
                projects::participation_for_person(&application_store, person.id, project.id)
                    .await
                    .unwrap()
                    .is_none(),
                "a dry run adds no participation"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_reconcile_refuses_a_project_code_naming_no_live_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let error = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("anyone@example.com", "Anyone"),
                "Firm",
                false,
                &scoped_actor("no-such-project"),
            )
            .await
            .expect_err("an unresolvable project code must be refused, not silently no-op");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::UnknownProject(code) if code == "no-such-project"
            )));
        })
        .await;
    }

    async fn entity_type_and_jurisdiction(
        application_store: &crate::application_store::ApplicationStore,
    ) -> (entity_types::EntityType, jurisdictions::Jurisdiction) {
        let entity_type = entity_types::create(application_store, "LLC")
            .await
            .unwrap();
        let jurisdiction = jurisdictions::create(
            application_store,
            &NewJurisdiction::new("Nevada", "NV", "state"),
        )
        .await
        .unwrap();
        (entity_type, jurisdiction)
    }

    fn entity_yaml(name: &str) -> String {
        format!(
            "lookup_fields:\n  - name\n  - entity_type_id\nrecords:\n  - name: {name}\n    entity_type:\n      name: LLC\n      jurisdiction:\n        name: Nevada\n"
        )
    }

    #[tokio::test]
    async fn scoped_entity_create_is_refused() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            crate::test_support::seed_compiled_brands_postgres(&application_store).await;
            let (entity_type, jurisdiction) =
                entity_type_and_jurisdiction(&application_store).await;
            // The project's own entity exists, but the seed record names a
            // second, not-yet-created one — creation is what a scoped session
            // can never do (no project-owned link to originate).
            let anchor = entities::create(
                &application_store,
                &entities::NewEntity {
                    name: "Acme Holdco".into(),
                    entity_type_id: entity_type.id,
                    jurisdiction_id: jurisdiction.id,
                    phone: None,
                    url: None,
                    accounting_contact_id: None,
                    firm_anchor_key: None,
                },
            )
            .await
            .unwrap();
            projects::create(
                &application_store,
                &projects::NewProject {
                    code: "acme".into(),
                    name: "acme".into(),
                    status: "open".into(),
                    entity_id: anchor.id,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let error = reconcile_yaml(
                &application_store,
                SeedModel::Entity,
                &entity_yaml("Acme Newco"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect_err("a scoped session cannot create a new entity");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::EntityCreateNotScopable
            )));
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_entity_update_allowed_only_for_the_projects_own_entity() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            crate::test_support::seed_compiled_brands_postgres(&application_store).await;
            let (entity_type, jurisdiction) =
                entity_type_and_jurisdiction(&application_store).await;
            let acme_entity = entities::create(
                &application_store,
                &entities::NewEntity {
                    name: "Acme Holdco".into(),
                    entity_type_id: entity_type.id,
                    jurisdiction_id: jurisdiction.id,
                    phone: None,
                    url: None,
                    accounting_contact_id: None,
                    firm_anchor_key: None,
                },
            )
            .await
            .unwrap();
            let other_entity = entities::create(
                &application_store,
                &entities::NewEntity {
                    name: "Widget Works".into(),
                    entity_type_id: entity_type.id,
                    jurisdiction_id: jurisdiction.id,
                    phone: None,
                    url: None,
                    accounting_contact_id: None,
                    firm_anchor_key: None,
                },
            )
            .await
            .unwrap();
            projects::create(
                &application_store,
                &projects::NewProject {
                    code: "acme".into(),
                    name: "acme".into(),
                    status: "open".into(),
                    entity_id: acme_entity.id,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            projects::create(
                &application_store,
                &projects::NewProject {
                    code: "widget-works".into(),
                    name: "widget-works".into(),
                    status: "open".into(),
                    entity_id: other_entity.id,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            // Updating the scoped project's own entity succeeds.
            let report = reconcile_yaml(
                &application_store,
                SeedModel::Entity,
                &entity_yaml("Acme Holdco"),
                "Firm",
                true,
                &scoped_actor("acme"),
            )
            .await
            .expect("updating the scoped project's own entity is allowed");
            assert_eq!(
                (report.created, report.updated, report.unchanged),
                (0, 0, 1)
            );

            // Updating a different project's entity is refused.
            let error = reconcile_yaml(
                &application_store,
                SeedModel::Entity,
                &entity_yaml("Widget Works"),
                "Firm",
                true,
                &scoped_actor("acme"),
            )
            .await
            .expect_err("a different project's entity must be refused");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::CrossProject
            )));
        })
        .await;
    }

    /// Each refusal reaches the caller from the reconciler that read the record.
    #[tokio::test]
    async fn a_seed_record_that_resolves_to_nothing_is_refused_by_its_own_model() {
        crate::test_support::with_postgres(async {
            let store = crate::application_store::ApplicationStore::uninitialized();
            let malformed = "lookup_fields: [unrelated]\nrecords: []\n";
            let actor = unrestricted_actor();
            for (model, answer) in [
                (
                    "person_project_role",
                    super::reconcile_person_project_roles(&store, malformed, &actor, None).await,
                ),
                (
                    "person_entity_role",
                    super::reconcile_person_entity_roles(&store, malformed, &actor, None).await,
                ),
                (
                    "relationship_log",
                    super::reconcile_relationship_logs(&store, malformed, &actor, None).await,
                ),
                (
                    "project_reference",
                    super::reconcile_project_references(&store, malformed, "Firm", &actor, None)
                        .await,
                ),
            ] {
                let error = answer.map(drop).expect_err(model);
                assert!(error.to_string().contains("lookup_fields"), "{error:#}");
            }

            let nobody = super::resolve_reference_party(&store, "Firm", true, None, None)
                .await
                .map(drop)
                .unwrap_err();
            assert!(nobody
                .to_string()
                .contains("neither a person nor an entity"));

            for missing in ["unknown entity type", "unknown jurisdiction"] {
                let refused = reconcile_yaml(
                    &store,
                    SeedModel::Entity,
                    &entity_yaml("Sample Holdings"),
                    "Firm",
                    false,
                    &actor,
                )
                .await
                .map(drop)
                .expect_err(missing);
                assert!(format!("{refused:#}").contains(missing), "{refused:#}");
                entity_types::create(&store, "LLC").await.ok();
            }

            let stranded = super::wait_for_seed_entity(&store, "Sample Holdings").await;
            assert!(stranded
                .unwrap_err()
                .to_string()
                .contains("no visible Entity: Sample Holdings"));
        })
        .await;
    }

    #[tokio::test]
    async fn an_entity_already_on_record_is_left_alone_or_found_unchanged() {
        crate::test_support::with_postgres(async {
            let store = crate::application_store::ApplicationStore::uninitialized();
            crate::test_support::seed_compiled_brands_postgres(&store).await;
            entity_type_and_jurisdiction(&store).await;
            for (overwrite, expected) in [(false, (1, 0, 0)), (false, (0, 0, 1)), (true, (0, 0, 1))]
            {
                let report = reconcile_yaml(
                    &store,
                    SeedModel::Entity,
                    &entity_yaml("Sample Holdings"),
                    "Firm",
                    overwrite,
                    &unrestricted_actor(),
                )
                .await
                .unwrap();
                assert_eq!((report.created, report.updated, report.unchanged), expected);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn an_actor_on_another_matter_does_not_reach_an_entity() {
        crate::test_support::with_postgres(async {
            let store = crate::application_store::ApplicationStore::uninitialized();
            let theirs = project_fixture(&store, "acme").await;
            let other = project_fixture(&store, "widget-works").await;
            let lawyer = persons::create(
                &store,
                &NewPerson::with_role("Lena Lawyer", "lena@example.com", Role::Lawyer),
            )
            .await
            .unwrap();
            projects::add_participation(&store, theirs.id, lawyer.id, "lawyer")
                .await
                .unwrap();
            let actor = lawyer_actor(lawyer.id);
            for (entity, reached) in [(theirs.entity_id, true), (other.entity_id, false)] {
                let answer = super::require_seed_reach_entity(&store, &actor, entity).await;
                assert_eq!(answer.is_ok(), reached);
            }
        })
        .await;
    }

    /// The Brand-domain policy loads once and holds for every firm-side record.
    #[tokio::test]
    async fn every_firm_side_record_answers_to_the_brand_domains() {
        crate::test_support::with_postgres(async {
            let store = crate::application_store::ApplicationStore::uninitialized();
            crate::test_support::seed_compiled_brands_postgres(&store).await;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let domain = "sample-brand.example";
            sqlx::query("UPDATE brand SET website_url=$1 WHERE brand_key='neon'")
                .bind(format!("https://{domain}"))
                .execute(pg.pool())
                .await
                .unwrap();
            let yaml = format!(
                "lookup_fields: [email]\nrecords:\n  - {{ email: 'sample.one@{domain}', name: Sample One, role: lawyer }}\n  - {{ email: sample.two@unapproved.example, name: Sample Two, role: clerk }}\n"
            );
            let refused = reconcile_yaml(
                &store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .map(drop)
            .unwrap_err();
            assert!(
                refused.to_string().contains("sample.two@unapproved.example"),
                "{refused:#}"
            );
        })
        .await;
    }

    fn person_project_role_yaml(email: &str, code: &str) -> String {
        format!(
            "lookup_fields:\n  - person_id\n  - project_id\nrecords:\n  - person:\n      email: {email}\n    project:\n      code: {code}\n"
        )
    }

    fn person_entity_role_yaml(email: &str, entity: &str, role: &str) -> String {
        format!(
            "lookup_fields:\n  - person_id\n  - entity_id\nrecords:\n  - person:\n      email: {email}\n    entity:\n      name: {entity}\n    role: {role}\n"
        )
    }

    fn address_yaml(email: &str, line1: &str, postal_code: &str) -> String {
        format!(
            "lookup_fields:\n  - person_id\n  - line1\n  - postal_code\nrecords:\n  - person:\n      email: {email}\n    line1: {line1}\n    city: Reno\n    region: NV\n    postal_code: {postal_code}\n    country: US\n"
        )
    }

    #[test]
    fn seed_model_parse_accepts_glossary_terms_and_pascal_case_file_stems() {
        assert_eq!(SeedModel::parse("person").unwrap(), SeedModel::Person);
        assert_eq!(
            SeedModel::parse("PersonProjectRole").unwrap(),
            SeedModel::PersonProjectRole
        );
        assert_eq!(
            SeedModel::parse("person_entity_role").unwrap(),
            SeedModel::PersonEntityRole
        );
        assert_eq!(SeedModel::parse("address").unwrap(), SeedModel::Address);
        assert_eq!(
            SeedModel::parse("RelationshipLog").unwrap(),
            SeedModel::RelationshipLog
        );
        assert_eq!(
            SeedModel::parse("ProjectReference").unwrap(),
            SeedModel::ProjectReference
        );
        assert!(SeedModel::parse("question").is_err());
    }

    fn reference_entity_yaml(name: &str, project: Option<&str>) -> String {
        let project = project.map_or(String::new(), |code| {
            format!("    project:\n      code: {code}\n")
        });
        format!(
            "lookup_fields:\n  - project_id\n  - reason\nrecords:\n  - reason: counterparty_entity\n    entity:\n      name: {name}\n      entity_type:\n        name: LLC\n        jurisdiction:\n          name: Nevada\n{project}"
        )
    }

    #[tokio::test]
    async fn a_government_agency_can_be_an_adverse_project_reference() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let mut report = SeedReport::default();
            super::seed_jurisdictions(&db, &mut report).await.unwrap();
            super::seed_entity_types(&db, &mut report).await.unwrap();
            let project = project_fixture(&db, "sample-agency-reference").await;
            let yaml = reference_entity_yaml("Synthetic Agency", None)
                .replace("name: LLC", "name: Government Agency")
                .replace("counterparty_entity", "adverse_party");

            let result = reconcile_yaml(
                &db,
                SeedModel::ProjectReference,
                &yaml,
                "Firm",
                false,
                &scoped_actor("sample-agency-reference"),
            )
            .await
            .expect("the catalog admits the agency as a referenced Entity");
            assert_eq!(result.created, 1);
            let references = crate::project_references::for_project(&db, project.id)
                .await
                .unwrap();
            assert_eq!(references.len(), 1);
            assert_eq!(references[0].reason, "adverse_party");
            let entity = entities::find_by_id(&db, references[0].party.id)
                .await
                .unwrap()
                .unwrap();
            let government_type = crate::entity_types::find_by_name(&db, "Government Agency")
                .await
                .unwrap()
                .unwrap();
            let nevada = jurisdictions::find_by_name(&db, "Nevada")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(entity.entity_type_id, government_type.id);
            assert_eq!(entity.jurisdiction_id, nevada.id);
        })
        .await;
    }

    #[tokio::test]
    async fn a_project_can_correct_and_remove_a_business_reference_with_audit() {
        use crate::project_references::{self, Party, ReferenceChange};
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (project, entity) = seed_business_reference(&db).await;
            let party = Party::entity(entity.id);
            let actor = persons::create(
                &db,
                &NewPerson::with_role("Synthetic Actor", "actor@example.com", Role::Lawyer),
            )
            .await
            .unwrap();
            let correction = ReferenceChange::CorrectEntityType {
                entity_type: "Business Corporation".into(),
            };
            for expected in [true, false] {
                assert_eq!(
                    project_references::change(
                        project.id,
                        actor.id,
                        party,
                        "counterparty_entity",
                        &correction,
                    )
                    .await
                    .unwrap(),
                    expected,
                );
            }
            let updated = entities::find_by_id(&db, entity.id).await.unwrap().unwrap();
            assert_eq!(updated.jurisdiction_id, entity.jurisdiction_id);
            assert_ne!(updated.entity_type_id, entity.entity_type_id);
            assert_eq!(
                entity_types::find_by_id(&db, updated.entity_type_id)
                    .await
                    .unwrap()
                    .unwrap()
                    .name,
                "Business Corporation"
            );
            assert_shared_entity_is_protected(&db, &project, actor.id, party).await;
            assert_unsound_reference_changes_are_refused(&db, project.id, actor.id, party).await;
            for (reason, change) in [
                (
                    "counterparty_entity",
                    ReferenceChange::Retype {
                        new_reason: "adverse_party".into(),
                    },
                ),
                ("adverse_party", ReferenceChange::Remove),
            ] {
                assert!(
                    project_references::change(project.id, actor.id, party, reason, &change)
                        .await
                        .unwrap()
                );
            }
            assert!(project_references::for_project(&db, project.id)
                .await
                .unwrap()
                .is_empty());
            let logs = crate::relationship_logs::for_subject(&db, "entity", entity.id)
                .await
                .unwrap();
            assert_eq!(logs.len(), 3);
            assert!(logs.iter().all(|log| log.actor_person_id == Some(actor.id)));
        })
        .await;
    }

    async fn seed_business_reference(
        db: &crate::application_store::ApplicationStore,
    ) -> (projects::Project, entities::Entity) {
        let mut report = SeedReport::default();
        super::seed_jurisdictions(db, &mut report).await.unwrap();
        super::seed_entity_types(db, &mut report).await.unwrap();
        crate::test_support::seed_compiled_brands_postgres(db).await;
        let (firm, _) =
            crate::test_support::seed_firm_with_new_brand(db, "synthetic-ref-one").await;
        let project = crate::test_support::seed_project_on_firm(
            db,
            Some(firm),
            "Synthetic Reference Correction",
        )
        .await;
        let wrong = reference_entity_yaml("Synthetic Vendor", None)
            .replace("name: LLC", "name: Professional Corporation")
            .replace("name: Nevada", "name: New York");
        let scoped = scoped_actor(&project.code);
        let unknown = wrong.replace("Professional Corporation", "Absent Catalog Entry");
        let error = reconcile_yaml(
            db,
            SeedModel::ProjectReference,
            &unknown,
            "Firm",
            false,
            &scoped,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("accepted for New York"));
        assert!(error.contains("Business Corporation"));
        reconcile_yaml(
            db,
            SeedModel::ProjectReference,
            &wrong,
            "Firm",
            false,
            &scoped,
        )
        .await
        .unwrap();
        let entity = entities::find_by_name(db, "Synthetic Vendor")
            .await
            .unwrap()
            .unwrap();
        (project, entity)
    }

    async fn assert_shared_entity_is_protected(
        db: &crate::application_store::ApplicationStore,
        project: &projects::Project,
        actor: uuid::Uuid,
        party: crate::project_references::Party,
    ) {
        use crate::project_references::{self, ReferenceChange, ReferenceChangeError};

        let (other_firm, _) =
            crate::test_support::seed_firm_with_new_brand(db, "synthetic-ref-two").await;
        let outside = crate::test_support::seed_project_on_firm(
            db,
            Some(other_firm),
            "Synthetic Outside Reference",
        )
        .await;
        assert!(matches!(
            project_references::change(
                outside.id,
                actor,
                party,
                "counterparty_entity",
                &ReferenceChange::Remove,
            )
            .await,
            Err(ReferenceChangeError::NotFound)
        ));
        project_references::reference(db, outside.id, party, "counterparty_entity")
            .await
            .unwrap();
        let other_type = ReferenceChange::CorrectEntityType {
            entity_type: "Professional Corporation".into(),
        };
        assert!(matches!(
            project_references::change(
                project.id,
                actor,
                party,
                "counterparty_entity",
                &other_type,
            )
            .await,
            Err(ReferenceChangeError::SharedEntity)
        ));
    }

    async fn assert_unsound_reference_changes_are_refused(
        db: &crate::application_store::ApplicationStore,
        project: uuid::Uuid,
        actor: uuid::Uuid,
        entity: crate::project_references::Party,
    ) {
        use crate::project_references::{
            change, reference, Party, ProjectReferenceError, ReferenceChange, ReferenceChangeError,
        };
        let retype = |new_reason: &str| ReferenceChange::Retype {
            new_reason: new_reason.into(),
        };
        let unknown_project = uuid::Uuid::now_v7();
        assert!(matches!(
            change(
                unknown_project,
                actor,
                entity,
                "counterparty_entity",
                &ReferenceChange::Remove
            )
            .await,
            Err(ReferenceChangeError::NotFound)
        ));
        assert!(matches!(
            change(project, actor, entity, "counterparty_entity", &retype("friend")).await,
            Err(ReferenceChangeError::Reference(ProjectReferenceError::UnknownReason(reason))) if reason == "friend"
        ));
        let same = retype(" counterparty_entity ");
        assert!(
            !change(project, actor, entity, "counterparty_entity", &same)
                .await
                .unwrap()
        );

        let person = Party::person(actor);
        for reason in ["signatory", "expert"] {
            reference(db, project, person, reason).await.unwrap();
        }
        assert!(matches!(
            change(project, actor, person, "signatory", &retype("expert")).await,
            Err(ReferenceChangeError::Duplicate)
        ));
        let entity_type = ReferenceChange::CorrectEntityType {
            entity_type: "Business Corporation".into(),
        };
        assert!(matches!(
            change(project, actor, person, "signatory", &entity_type).await,
            Err(ReferenceChangeError::PersonHasNoEntityType)
        ));
        for reason in ["signatory", "expert"] {
            assert!(
                change(project, actor, person, reason, &ReferenceChange::Remove)
                    .await
                    .unwrap()
            );
        }
    }

    fn reference_person_yaml(email: &str, reason: &str) -> String {
        format!(
            "lookup_fields:\n  - project_id\n  - reason\nrecords:\n  - reason: {reason}\n    person:\n      email: {email}\n      name: Referenced Person\n"
        )
    }

    /// The one route through which a scoped session creates an Entity: the
    /// counterparty organization lands as a referenced party, the Project's
    /// own Entity is untouched, and re-running finds the row.
    #[tokio::test]
    async fn scoped_project_reference_creates_a_counterparty_entity_only_as_a_reference() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let (entity_type, _) = entity_type_and_jurisdiction(&application_store).await;
            let project = project_fixture(&application_store, "acme").await;

            let report = reconcile_yaml(
                &application_store,
                SeedModel::ProjectReference,
                &reference_entity_yaml("Widget Works LLC", None),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect("a scoped session references a counterparty entity");
            assert_eq!((report.created, report.unchanged), (1, 0));

            let counterparty = entities::find_by_name_and_type(
                &application_store,
                "Widget Works LLC",
                entity_type.id,
            )
            .await
            .unwrap()
            .expect("the referenced entity now exists");
            let references = crate::project_references::for_project(&application_store, project.id)
                .await
                .unwrap();
            assert_eq!(references.len(), 1);
            assert_eq!(
                references[0].party,
                crate::project_references::Party::entity(counterparty.id)
            );
            assert_eq!(references[0].reason, "counterparty_entity");
            assert_eq!(
                projects::find_by_id(&application_store, project.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .entity_id,
                project.entity_id,
                "the project still opens against its own entity"
            );

            let again = reconcile_yaml(
                &application_store,
                SeedModel::ProjectReference,
                &reference_entity_yaml("Widget Works LLC", None),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .unwrap();
            assert_eq!((again.created, again.unchanged), (0, 1));

            // The plain entity model still refuses the same create under scope:
            // the reference is the only door.
            let refused = reconcile_yaml(
                &application_store,
                SeedModel::Entity,
                &entity_yaml("Widget Works Holdings LLC"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect_err("the entity model stays closed to a scoped session");
            assert!(downcasts_to::<ScopeViolation>(&refused, |v| matches!(
                v,
                ScopeViolation::EntityCreateNotScopable
            )));
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_project_reference_to_a_person_grants_no_participation() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let report = reconcile_yaml(
                &application_store,
                SeedModel::ProjectReference,
                &reference_person_yaml("agent@example.com", "registered_agent"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .unwrap();
            assert_eq!(report.created, 1);
            let agent = persons::find_by_email_ci(&application_store, "agent@example.com")
                .await
                .unwrap()
                .expect("the referenced person now exists");
            assert!(
                projects::participation_for_person(&application_store, agent.id, project.id)
                    .await
                    .unwrap()
                    .is_none(),
                "a reference writes no participation row"
            );
            assert!(crate::project_references::is_referenced(
                &application_store,
                project.id,
                crate::project_references::Party::person(agent.id)
            )
            .await
            .unwrap());
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_project_reference_naming_another_project_is_cross_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            entity_type_and_jurisdiction(&application_store).await;
            project_fixture(&application_store, "acme").await;
            project_fixture(&application_store, "other").await;
            let error = reconcile_yaml(
                &application_store,
                SeedModel::ProjectReference,
                &reference_entity_yaml("Widget Works LLC", Some("other")),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect_err("a scoped session references from its own project only");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::CrossProject
            )));
        })
        .await;
    }

    #[tokio::test]
    async fn a_scope_refusal_names_the_seed_record_that_failed() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            project_fixture(&application_store, "acme").await;
            project_fixture(&application_store, "other").await;
            for email in ["first@example.com", "second@example.com"] {
                persons::create(&application_store, &NewPerson::new("Synthetic", email))
                    .await
                    .unwrap();
            }
            let yaml = "lookup_fields:\n  - person_id\n  - project_id\nrecords:\n  - person:\n      email: first@example.com\n    project:\n      code: acme\n  - person:\n      email: second@example.com\n    project:\n      code: other\n";
            let error = reconcile_yaml(
                &application_store,
                SeedModel::PersonProjectRole,
                yaml,
                "Firm",
                false,
                &ReconcileActor {
                    dry_run: true,
                    ..scoped_actor("acme")
                },
            )
            .await
            .expect_err("the second record names another project");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::CrossProject
            )));
            assert!(
                downcasts_to::<RefusedRecord>(&error, |record| record.position == 2
                    && record.key == "second@example.com / other"),
                "{error:#}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn unscoped_project_reference_must_name_its_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            entity_type_and_jurisdiction(&application_store).await;
            let project = project_fixture(&application_store, "acme").await;
            let actor = ReconcileActor {
                bootstrap_owner_email: None,
                actor_role: Role::Lawyer,
                may_change_roles: false,
                project_scope: None,
                dry_run: false,
                actor_person_id: None,
            };
            let error = reconcile_yaml(
                &application_store,
                SeedModel::ProjectReference,
                &reference_entity_yaml("Widget Works LLC", None),
                "Firm",
                false,
                &actor,
            )
            .await
            .expect_err("no project to reference from");
            assert!(error.to_string().contains("names no project"), "{error}");
            assert!(
                !downcasts_to::<ScopeViolation>(&error, |_| true),
                "an unscoped omission is an invalid seed, not a scope violation"
            );

            let report = reconcile_yaml(
                &application_store,
                SeedModel::ProjectReference,
                &reference_entity_yaml("Widget Works LLC", Some("acme")),
                "Firm",
                false,
                &actor,
            )
            .await
            .unwrap();
            assert_eq!(report.created, 1);
            assert_eq!(
                crate::project_references::for_project(&application_store, project.id)
                    .await
                    .unwrap()
                    .len(),
                1
            );
        })
        .await;
    }

    #[tokio::test]
    async fn project_reference_dry_run_plans_without_writing() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let (entity_type, _) = entity_type_and_jurisdiction(&application_store).await;
            let project = project_fixture(&application_store, "acme").await;
            let actor = ReconcileActor {
                dry_run: true,
                ..scoped_actor("acme")
            };
            let report = reconcile_yaml(
                &application_store,
                SeedModel::ProjectReference,
                &reference_entity_yaml("Widget Works LLC", None),
                "Firm",
                false,
                &actor,
            )
            .await
            .unwrap();
            assert_eq!(report.created, 1, "the plan reports the reference as new");
            assert!(
                entities::find_by_name_and_type(
                    &application_store,
                    "Widget Works LLC",
                    entity_type.id
                )
                .await
                .unwrap()
                .is_none(),
                "a dry run creates nothing"
            );
            assert!(
                crate::project_references::for_project(&application_store, project.id)
                    .await
                    .unwrap()
                    .is_empty()
            );
        })
        .await;
    }

    #[test]
    fn project_reference_seed_validation_names_the_malformed_record() {
        let both = "lookup_fields:\n  - project_id\n  - reason\nrecords:\n  - reason: signatory\n    person:\n      email: a@example.com\n      name: A\n    entity:\n      name: B LLC\n      entity_type:\n        name: LLC\n";
        let error = validate_yaml(SeedModel::ProjectReference, both).unwrap_err();
        assert!(
            error.to_string().contains("both a person and an entity"),
            "{error}"
        );
        let neither =
            "lookup_fields:\n  - project_id\n  - reason\nrecords:\n  - reason: signatory\n";
        let error = validate_yaml(SeedModel::ProjectReference, neither).unwrap_err();
        assert!(error.to_string().contains("neither"), "{error}");
        let bad_reason = reference_person_yaml("a@example.com", "co_counsel");
        let error = validate_yaml(SeedModel::ProjectReference, &bad_reason).unwrap_err();
        assert!(error.to_string().contains("co_counsel"), "{error}");
        validate_yaml(
            SeedModel::ProjectReference,
            &reference_person_yaml("a@example.com", "signatory"),
        )
        .expect("a well-formed reference validates");
    }

    fn relationship_log_yaml(email: &str, detail: &str) -> String {
        format!(
            "lookup_fields:\n  - subject_id\n  - action\n  - detail\nrecords:\n  - subject:\n      email: {email}\n    action: appears_for\n    detail: {detail}\n"
        )
    }

    /// LAW-137: a relationship_log seed appends one row about the Person,
    /// attributed to the actor, and a re-import appends nothing.
    #[tokio::test]
    async fn relationship_log_seed_appends_once_and_grants_nothing() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let person = persons::create(
                &application_store,
                &NewPerson::new("Gus Gavel", "gus@example.com"),
            )
            .await
            .unwrap();
            let lawyer = persons::create(
                &application_store,
                &NewPerson::new("Synthetic acting lawyer", "acting@example.com"),
            )
            .await
            .unwrap()
            .id;
            let actor = ReconcileActor {
                actor_person_id: Some(lawyer),
                ..unrestricted_actor()
            };
            let yaml = relationship_log_yaml(
                "GUS@example.com",
                "Gus Gavel appears for Debtor Widget Works LLC in 26-10042, per D.I. 29",
            );

            let first = reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &yaml,
                "Firm",
                false,
                &actor,
            )
            .await
            .unwrap();
            assert_eq!((first.created, first.unchanged), (1, 0));
            let again = reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &yaml,
                "Firm",
                false,
                &actor,
            )
            .await
            .unwrap();
            assert_eq!((again.created, again.unchanged), (0, 1));

            let rows =
                crate::relationship_logs::for_subject(&application_store, "person", person.id)
                    .await
                    .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].action, "appears_for");
            assert_eq!(rows[0].actor_person_id, Some(lawyer));
            assert!(
                crate::projects::participations_for_person(&application_store, person.id)
                    .await
                    .unwrap()
                    .is_empty()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn relationship_log_seed_dry_run_writes_nothing_and_unknown_people_are_refused() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            persons::create(
                &application_store,
                &NewPerson::new("Gus Gavel", "gus@example.com"),
            )
            .await
            .unwrap();
            let dry = ReconcileActor {
                dry_run: true,
                ..unrestricted_actor()
            };
            let report = reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &relationship_log_yaml("gus@example.com", "on the service list"),
                "Firm",
                false,
                &dry,
            )
            .await
            .unwrap();
            assert_eq!(report.created, 1);
            assert!(crate::relationship_logs::all(&application_store)
                .await
                .unwrap()
                .is_empty());

            let error = reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &relationship_log_yaml("nobody@example.com", "on the service list"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("unknown person"), "{error}");
            assert!(validate_yaml(
                SeedModel::RelationshipLog,
                &relationship_log_yaml("gus@example.com", "\"\"")
            )
            .is_err());
        })
        .await;
    }

    fn project_relationship_log_yaml(email: &str, code: &str, detail: &str) -> String {
        format!(
            "lookup_fields:\n  - subject_id\n  - action\n  - detail\nrecords:\n  - subject:\n      email: {email}\n    action: appears_for\n    detail: {detail}\n    project:\n      code: {code}\n"
        )
    }

    /// A Project-scoped session writes its own Project onto the row.
    #[tokio::test]
    async fn relationship_log_seed_writes_the_scoped_project() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let person = persons::create(
                &application_store,
                &NewPerson::new("Gus Gavel", "gus@example.com"),
            )
            .await
            .unwrap();
            projects::add_participation(&application_store, project.id, person.id, "client")
                .await
                .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &relationship_log_yaml("gus@example.com", "on the service list in 26-10042"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .unwrap();
            assert_eq!(report.created, 1);

            let rows = crate::relationship_logs::for_project(&application_store, project.id)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].subject_id, person.id);
            assert_eq!(rows[0].project_id, Some(project.id));
        })
        .await;
    }

    /// An unrestricted session records the Project a row names, and still
    /// grants no role on it.
    #[tokio::test]
    async fn relationship_log_seed_records_a_named_project_for_an_unrestricted_session() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let person = persons::create(
                &application_store,
                &NewPerson::new("Gus Gavel", "gus@example.com"),
            )
            .await
            .unwrap();

            reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &project_relationship_log_yaml("gus@example.com", "acme", "appears in 26-10042"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .unwrap();

            let rows = crate::relationship_logs::for_project(&application_store, project.id)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].subject_id, person.id);
            assert!(
                projects::participations_for_person(&application_store, person.id)
                    .await
                    .unwrap()
                    .is_empty()
            );

            let error = reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &project_relationship_log_yaml("gus@example.com", "nope", "appears elsewhere"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .unwrap_err();
            assert!(
                error.to_string().contains("unknown project code"),
                "{error}"
            );
        })
        .await;
    }

    /// A scoped session cannot file a row against a Project outside its
    /// scope.
    #[tokio::test]
    async fn relationship_log_seed_refuses_a_project_outside_the_session_scope() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            project_fixture(&application_store, "widget-works").await;
            let person = persons::create(
                &application_store,
                &NewPerson::new("Gus Gavel", "gus@example.com"),
            )
            .await
            .unwrap();
            projects::add_participation(&application_store, project.id, person.id, "client")
                .await
                .unwrap();

            let error = reconcile_yaml(
                &application_store,
                SeedModel::RelationshipLog,
                &project_relationship_log_yaml("gus@example.com", "widget-works", "appears"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .unwrap_err();
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::CrossProject
            )));
            assert!(crate::relationship_logs::all(&application_store)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn entity_seed_imports_contact_details_and_entity_address() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        entity_type_and_jurisdiction(&application_store).await;
        let yaml = format!(
            "{}    phone: 'example-phone'\n    url: https://example.com\n    metadata: {{category: printing}}\n",
            entity_yaml("Example Vendor")
        );
        let actor = unrestricted_actor();
        let imported = reconcile_yaml(&application_store, SeedModel::Entity, &yaml, "Firm", false, &actor)
            .await
            .unwrap();
        assert_eq!(imported.created, 1);
        let entity = crate::entities::find_by_name(&application_store, "Example Vendor")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entity.phone.as_deref(), Some("example-phone"));
        assert_eq!(entity.url.as_deref(), Some("https://example.com"));
        assert_eq!(
            entity.metadata,
            Some(serde_json::json!({"category": "printing"}))
        );

        let overwrite = format!(
            "{}    phone: ''\n    metadata: {{}}\n",
            entity_yaml("Example Vendor")
        );
        let updated = reconcile_yaml(
            &application_store,
            SeedModel::Entity,
            &overwrite,
            "Firm",
            true,
            &actor,
        )
        .await
        .unwrap();
        assert_eq!(updated.records[0].changed_fields, ["phone", "metadata"]);
        let entity = crate::entities::find_by_id(&application_store, entity.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entity.phone, None);
        assert_eq!(entity.url.as_deref(), Some("https://example.com"));
        assert_eq!(entity.metadata, Some(serde_json::json!({})));

        let address = r"
lookup_fields: [entity_id, street, zip]
records:
  - entity:
      name: Example Vendor
    street: Example Street
    city: Reno
    state: NV
    zip: '89501'
    country: US
";
        validate_yaml(SeedModel::Address, address).unwrap();
        let first = reconcile_yaml(&application_store, SeedModel::Address, address, "Firm", false, &actor)
            .await
            .unwrap();
        let again = reconcile_yaml(&application_store, SeedModel::Address, address, "Firm", false, &actor)
            .await
            .unwrap();
        assert_eq!(first.created, 1);
        assert_eq!(again.unchanged, 1);
        let saved = crate::addresses::for_entity(&application_store, entity.id)
            .await
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].line1, "Example Street");
    })
        .await;
    }

    /// LAW-57: importing an address attaches it to the Person.
    #[tokio::test]
    async fn address_seed_attaches_to_the_person() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            persons::create(
                &application_store,
                &NewPerson::new("Jane Example", "jane@example.com"),
            )
            .await
            .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::Address,
                &address_yaml("jane@example.com", "123 Main St", "89501"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("address seed reconciles");
            assert_eq!((report.created, report.unchanged), (1, 0));

            let person = persons::find_by_email_ci(&application_store, "jane@example.com")
                .await
                .unwrap()
                .unwrap();
            let addresses = crate::addresses::for_person(&application_store, person.id)
                .await
                .unwrap();
            assert_eq!(addresses.len(), 1, "the address attached to the person");
            assert_eq!(addresses[0].line1, "123 Main St");
            assert_eq!(addresses[0].postal_code, "89501");

            // Re-seeding the same (person, line1, postal_code) is a no-op.
            let again = reconcile_yaml(
                &application_store,
                SeedModel::Address,
                &address_yaml("jane@example.com", "123 Main St", "89501"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("re-seed is a no-op");
            assert_eq!((again.created, again.unchanged), (0, 1));
            assert_eq!(
                crate::addresses::for_person(&application_store, person.id)
                    .await
                    .unwrap()
                    .len(),
                1,
                "re-seeding must not duplicate the address"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn address_seed_referencing_an_unknown_person_is_refused() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();

            let refused = reconcile_yaml(
                &application_store,
                SeedModel::Address,
                &address_yaml("nobody@example.com", "123 Main St", "89501"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await;
            assert!(refused.is_err());
        })
        .await;
    }

    /// Below Admin, an address seed reaches only the actor, people on the actor's matters, and those matters'
    /// entities; a dry run plans without writing.
    #[tokio::test]
    async fn address_seeds_below_admin_reach_only_the_actor_s_matters() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let lawyer = persons::create(
                &application_store,
                &NewPerson {
                    role: Role::Lawyer,
                    ..NewPerson::new("Lena Lawyer", "lena@example.com")
                },
            )
            .await
            .unwrap();
            projects::add_participation(&application_store, project.id, lawyer.id, "lawyer")
                .await
                .unwrap();
            persons::create(&application_store, &NewPerson::new("Sam Other", "sam@example.com"))
                .await
                .unwrap();
            let stranger_entity = crate::test_support::seed_entity(&application_store).await;
            let entity_name = |id: uuid::Uuid| {
                let application_store = &application_store;
                async move {
                    entities::find_by_id(application_store, id).await.unwrap().unwrap().name
                }
            };
            let entity_address = |name: &str| {
                format!(
                    "lookup_fields: [entity_id, street, zip]\nrecords:\n  - entity:\n      name: {name}\n    street: 1 Synthetic Way\n    city: Reno\n    state: NV\n    zip: '89501'\n    country: US\n"
                )
            };
            let actor = ReconcileActor {
                bootstrap_owner_email: None,
                actor_role: Role::Lawyer,
                may_change_roles: false,
                project_scope: None,
                dry_run: false,
                actor_person_id: Some(lawyer.id),
            };
            let seed = async |yaml: &str, actor: &ReconcileActor<'_>| {
                reconcile_yaml(&application_store, SeedModel::Address, yaml, "Firm", false, actor).await
            };
            let refused = seed(&address_yaml("sam@example.com", "2 Synthetic Way", "89501"), &actor)
                .await
                .expect_err("a stranger is out of reach");
            assert!(downcasts_to::<ScopeViolation>(&refused, |_| true), "{refused:#}");
            let refused = seed(&entity_address(&entity_name(stranger_entity).await), &actor)
                .await
                .expect_err("another matter's entity is out of reach");
            assert!(downcasts_to::<ScopeViolation>(&refused, |_| true), "{refused:#}");

            let own = seed(&address_yaml("lena@example.com", "3 Synthetic Way", "89501"), &actor)
                .await
                .unwrap();
            assert_eq!(own.created, 1);
            let dry = ReconcileActor { dry_run: true, ..actor };
            let planned = seed(&entity_address(&entity_name(project.entity_id).await), &dry)
                .await
                .unwrap();
            assert_eq!(planned.created, 1);
            assert!(crate::addresses::for_entity(&application_store, project.entity_id)
                .await
                .unwrap()
                .is_empty(), "a dry run writes nothing");
            let matter = seed(&entity_address(&entity_name(project.entity_id).await), &actor)
                .await
                .unwrap();
            assert_eq!(matter.created, 1);

            let nobody = ReconcileActor { actor_person_id: None, ..actor };
            let refused = seed(&address_yaml("lena@example.com", "4 Synthetic Way", "89501"), &nobody)
                .await
                .expect_err("no person and no scope");
            assert!(downcasts_to::<ScopeViolation>(&refused, |_| true), "{refused:#}");
            let refused = seed(&entity_address(&entity_name(project.entity_id).await), &nobody)
                .await
                .expect_err("no person and no scope");
            assert!(downcasts_to::<ScopeViolation>(&refused, |_| true), "{refused:#}");

            let typed = "lookup_fields: [entity_id, street, zip]\nrecords:\n  - entity:\n      name: Nobody Holdings\n      entity_type:\n        name: Imaginary Type\n    street: 5 Synthetic Way\n    city: Reno\n    state: NV\n    zip: '89501'\n    country: US\n";
            let error = seed(typed, &unrestricted_actor()).await.expect_err("unknown type");
            assert!(error.to_string().contains("unknown entity type"), "{error:#}");
            let error = reconcile_yaml(&application_store, SeedModel::AttorneyRate, "lookup_fields: [person.email, effective_on]\nrecords: []\n", "Firm", false, &unrestricted_actor())
                .await
                .expect_err("attorney rates need a project-scoped write");
            assert!(error.to_string().contains("Attorney Rate"), "{error:#}");
        })
        .await;
    }

    #[tokio::test]
    async fn person_project_role_seed_resolves_email_and_code_lookups() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            persons::create(
                &application_store,
                &NewPerson::new("Jane Example", "jane@example.com"),
            )
            .await
            .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::PersonProjectRole,
                &person_project_role_yaml("jane@example.com", "acme"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("nested lookups resolve");
            assert_eq!((report.created, report.unchanged), (1, 0));
            assert!(report.records[0].warnings[0].contains("defaults to client"));
            let person = persons::find_by_email_ci(&application_store, "jane@example.com")
                .await
                .unwrap()
                .unwrap();
            let row = projects::participation_for_person(&application_store, person.id, project.id)
                .await
                .unwrap()
                .expect("participation written from nested keys");
            assert_eq!(row.participation, "client");

            let again = reconcile_yaml(
                &application_store,
                SeedModel::PersonProjectRole,
                &person_project_role_yaml("jane@example.com", "acme"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("re-seed is a no-op");
            assert_eq!((again.created, again.unchanged), (0, 1));
            assert!(again.records[0].warnings.is_empty());

            persons::create(
                &application_store,
                &NewPerson::with_role("Lee Counsel", "lee@example.com", Role::Lawyer),
            )
            .await
            .unwrap();
            let seed = async |email: &str, code: &str| {
                reconcile_yaml(
                    &application_store,
                    SeedModel::PersonProjectRole,
                    &person_project_role_yaml(email, code),
                    "Firm",
                    false,
                    &unrestricted_actor(),
                )
                .await
            };
            let counsel = seed("lee@example.com", "acme").await.unwrap();
            assert_eq!(counsel.created, 1);
            assert!(
                counsel.records[0].warnings.is_empty(),
                "counsel is not defaulted to client"
            );
            for (email, code, missing) in [
                ("nobody@example.com", "acme", "unknown person email"),
                ("lee@example.com", "no-such-matter", "unknown project code"),
            ] {
                let error = seed(email, code).await.expect_err(missing);
                assert!(error.to_string().contains(missing), "{error:#}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_person_project_role_refuses_a_different_project_code() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            project_fixture(&application_store, "acme").await;
            project_fixture(&application_store, "widget-works").await;
            persons::create(
                &application_store,
                &NewPerson::new("Jane Example", "jane@example.com"),
            )
            .await
            .unwrap();

            let error = reconcile_yaml(
                &application_store,
                SeedModel::PersonProjectRole,
                &person_project_role_yaml("jane@example.com", "widget-works"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect_err("a scoped session cannot write another project's participation");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::CrossProject
            )));
        })
        .await;
    }

    fn lawyer_actor(person_id: uuid::Uuid) -> ReconcileActor<'static> {
        ReconcileActor {
            bootstrap_owner_email: None,
            actor_role: Role::Lawyer,
            may_change_roles: false,
            project_scope: None,
            dry_run: false,
            actor_person_id: Some(person_id),
        }
    }

    #[tokio::test]
    async fn lawyer_cannot_seed_themselves_onto_a_matter_they_are_not_on() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let outsider = persons::create(
                &application_store,
                &NewPerson::with_role("Olive Outsider", "olive@example.com", Role::Lawyer),
            )
            .await
            .unwrap();

            let error = reconcile_yaml(
                &application_store,
                SeedModel::PersonProjectRole,
                &person_project_role_yaml("olive@example.com", "acme"),
                "Firm",
                false,
                &lawyer_actor(outsider.id),
            )
            .await
            .expect_err("a lawyer off the matter cannot add anyone to it");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::CrossProject
            )));
            assert!(
                projects::participation_for_person(&application_store, outsider.id, project.id)
                    .await
                    .unwrap()
                    .is_none(),
                "no participation was written"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn lawyer_on_a_matter_can_seed_a_person_onto_it() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let lawyer = persons::create(
                &application_store,
                &NewPerson::with_role("Lena Lawyer", "lena@example.com", Role::Lawyer),
            )
            .await
            .unwrap();
            projects::add_participation(&application_store, project.id, lawyer.id, "lawyer")
                .await
                .unwrap();
            persons::create(
                &application_store,
                &NewPerson::new("Jane Example", "jane@example.com"),
            )
            .await
            .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::PersonProjectRole,
                &person_project_role_yaml("jane@example.com", "acme"),
                "Firm",
                false,
                &lawyer_actor(lawyer.id),
            )
            .await
            .expect("a lawyer on the matter may add a person to it");
            assert_eq!(report.created, 1);
        })
        .await;
    }

    #[tokio::test]
    async fn person_entity_role_seed_resolves_email_and_name_lookups() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let entity = entities::find_by_id(&application_store, project.entity_id)
                .await
                .unwrap()
                .unwrap();
            persons::create(
                &application_store,
                &NewPerson::new("Jane Example", "jane@example.com"),
            )
            .await
            .unwrap();

            let report = reconcile_yaml(
                &application_store,
                SeedModel::PersonEntityRole,
                &person_entity_role_yaml("jane@example.com", &entity.name, "manages"),
                "Firm",
                false,
                &unrestricted_actor(),
            )
            .await
            .expect("nested entity lookup resolves");
            assert_eq!(report.created, 1);
            let person = persons::find_by_email_ci(&application_store, "jane@example.com")
                .await
                .unwrap()
                .unwrap();
            assert!(
                crate::entity_roles::find(&application_store, person.id, entity.id, "manages")
                    .await
                    .unwrap()
                    .is_some()
            );

            let seed = async |yaml: String, actor: &ReconcileActor<'_>| {
                reconcile_yaml(
                    &application_store,
                    SeedModel::PersonEntityRole,
                    &yaml,
                    "Firm",
                    false,
                    actor,
                )
                .await
            };
            let again = seed(
                person_entity_role_yaml("jane@example.com", &entity.name, "manages"),
                &unrestricted_actor(),
            )
            .await
            .unwrap();
            assert_eq!((again.created, again.unchanged), (0, 1));
            let dry = ReconcileActor {
                dry_run: true,
                ..unrestricted_actor()
            };
            let planned = seed(
                person_entity_role_yaml("jane@example.com", &entity.name, "advises"),
                &dry,
            )
            .await
            .unwrap();
            assert_eq!(planned.created, 1);
            assert!(
                crate::entity_roles::find(&application_store, person.id, entity.id, "advises")
                    .await
                    .unwrap()
                    .is_none(),
                "a dry run grants nothing"
            );
            for (yaml, missing) in [
                (
                    person_entity_role_yaml("nobody@example.com", &entity.name, "manages"),
                    "unknown person",
                ),
                (
                    person_entity_role_yaml("jane@example.com", "Nobody Holdings", "manages"),
                    "unknown entity",
                ),
            ] {
                let error = seed(yaml, &unrestricted_actor()).await.expect_err(missing);
                assert!(error.to_string().contains(missing), "{error:#}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn scoped_person_entity_role_refuses_an_entity_the_project_does_not_name() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let project = project_fixture(&application_store, "acme").await;
            let other = crate::test_support::seed_entity(&application_store).await;
            let other_entity = entities::find_by_id(&application_store, other)
                .await
                .unwrap()
                .unwrap();
            persons::create(
                &application_store,
                &NewPerson::new("Jane Example", "jane@example.com"),
            )
            .await
            .unwrap();

            let own = entities::find_by_id(&application_store, project.entity_id)
                .await
                .unwrap()
                .unwrap();
            let granted = reconcile_yaml(
                &application_store,
                SeedModel::PersonEntityRole,
                &person_entity_role_yaml("jane@example.com", &own.name, "manages"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .unwrap();
            assert_eq!(granted.created, 1);
            let error = reconcile_yaml(
                &application_store,
                SeedModel::PersonEntityRole,
                &person_entity_role_yaml("jane@example.com", &other_entity.name, "manages"),
                "Firm",
                false,
                &scoped_actor("acme"),
            )
            .await
            .expect_err("a scoped session cannot grant a role on another project's entity");
            assert!(downcasts_to::<ScopeViolation>(&error, |v| matches!(
                v,
                ScopeViolation::CrossProject
            )));
        })
        .await;
    }

    #[tokio::test]
    async fn person_seed_can_rename_the_bootstrap_owner_but_not_its_role() {
        crate::test_support::with_postgres(async {
            // `reconcile_yaml` shares `people_commands::update_person` with the
            // interactive admin edit form, so it inherits the same narrower
            // invariant: only the bootstrap Owner's email and role are pinned.
            // Its name is an ordinary field, editable through this path exactly
            // like every other seeded person's.
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            persons::create(
                &application_store,
                &NewPerson::with_role("The Owner", "owner@example.com", Role::Owner),
            )
            .await
            .unwrap();

            // An Admin actor can't reach an Owner-rank row at all — the
            // pre-existing authority-rank lock refuses that outright, regardless
            // of the bootstrap pin this test covers. Only an Owner actor (equal
            // rank) reaches the bootstrap-specific pin.
            let actor = ReconcileActor {
                bootstrap_owner_email: Some("owner@example.com"),
                actor_role: Role::Owner,
                may_change_roles: true,
                project_scope: None,
                dry_run: false,
                actor_person_id: None,
            };
            let report = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("owner@example.com", "Renamed Owner"),
                "Firm",
                true,
                &actor,
            )
            .await
            .expect("a seed document may rename the bootstrap Owner");
            assert_eq!(report.updated, 1);
            let row = persons::find_by_email_ci(&application_store, "owner@example.com")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.name, "Renamed Owner");
            assert_eq!(
                row.role,
                Role::Owner,
                "the bootstrap Owner's role stays pinned through the seed path too"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn person_seed_overwrite_writes_a_case_only_email_change() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let person = persons::create(
                &application_store,
                &NewPerson::new("Recased Client", "recased.client@example.com"),
            )
            .await
            .unwrap();
            // An Admin: below Admin, editing someone off every shared matter
            // is refused (security review S3), which is not what this pins.
            let actor = ReconcileActor {
                bootstrap_owner_email: None,
                actor_role: Role::Admin,
                may_change_roles: false,
                project_scope: None,
                dry_run: true,
                actor_person_id: None,
            };
            let yaml = person_yaml("Recased.Client@Example.com", "Recased Client");

            let skipped = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                false,
                &actor,
            )
            .await
            .unwrap();
            assert_eq!((skipped.updated, skipped.unchanged), (0, 1));

            let preview = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                true,
                &actor,
            )
            .await
            .unwrap();
            assert_eq!((preview.created, preview.updated), (0, 1));
            assert_eq!(preview.records[0].changed_fields, vec!["email".to_string()]);

            let applied = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                true,
                &ReconcileActor {
                    dry_run: false,
                    ..actor
                },
            )
            .await
            .unwrap();
            assert_eq!(applied.updated, 1);
            let row = persons::find_by_email_ci(&application_store, "RECASED.CLIENT@example.com")
                .await
                .unwrap()
                .expect("a differently-cased lookup finds the Person");
            assert_eq!(row.id, person.id);
            assert_eq!(row.email, "Recased.Client@Example.com");
            assert!(
                persons::aliases(&application_store, person.id)
                    .await
                    .unwrap()
                    .is_empty(),
                "the old spelling is the same mailbox, not an alias"
            );

            let again = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &yaml,
                "Firm",
                true,
                &actor,
            )
            .await
            .unwrap();
            assert_eq!((again.updated, again.unchanged), (0, 1));
        })
        .await;
    }

    #[tokio::test]
    async fn person_seed_cannot_edit_a_higher_ranked_person() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            persons::create(
                &application_store,
                &NewPerson::with_role("Ranking Owner", "ranking-owner@example.com", Role::Owner),
            )
            .await
            .unwrap();

            let actor = ReconcileActor {
                bootstrap_owner_email: None,
                actor_role: Role::Lawyer,
                may_change_roles: false,
                project_scope: None,
                dry_run: false,
                actor_person_id: None,
            };
            let error = reconcile_yaml(
                &application_store,
                SeedModel::Person,
                &person_yaml("ranking-owner@example.com", "Hacked Name"),
                "Firm",
                true,
                &actor,
            )
            .await
            .expect_err("a lawyer-tier seed caller must not edit a higher-ranked person");
            assert!(error.to_string().contains("higher system role"));
        })
        .await;
    }

    #[test]
    fn seed_document_validation_uses_the_reconciliation_shape() {
        let valid = r"
lookup_fields:
  - email
records:
  - email: operator@example.com
    name: Operator
";
        validate_yaml(SeedModel::Person, valid).expect("valid person seed");

        let unknown_field = r"
lookup_fields:
  - email
records:
  - email: operator@example.com
    display_name: Operator
";
        assert!(validate_yaml(SeedModel::Person, unknown_field)
            .unwrap_err()
            .to_string()
            .contains("unknown field `display_name`"));

        let duplicate = r"
lookup_fields:
  - email
records:
  - email: operator@example.com
    name: One
  - email: OPERATOR@example.com
    name: Two
";
        assert!(validate_yaml(SeedModel::Person, duplicate)
            .unwrap_err()
            .to_string()
            .contains("duplicate email"));
    }

    /// The firm's own Entity is the one seeded row that takes
    /// `firm_anchor_key`, so it is the one row the `entity_firm_anchor`
    /// index can refuse (ENG-120). The seed re-runs over a live database
    /// on every boot, so it has to survive losing that write.
    ///
    /// Guieb & Shook P.C. holds its own private mailbox at the Ridgeview Mail
    /// Center, and within that mail centre the box number is the whole address
    /// — every box shares a street, suite, and ZIP, so a wrong suffix delivers
    /// the firm's mail to another entity rather than bouncing. Only the box the
    /// firm publishes seeds; any other is private runtime data.
    ///
    /// The two halves land in different layers on purpose, and this asserts
    /// both: the Entity is canonical, so every deployment carries it, while
    /// the mailbox is the Firm's own and rides the brand layer.
    #[tokio::test]
    async fn the_practice_firm_holds_mailbox_9002_at_ridgeview() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let storage = fs_storage().await;

            seed_canonical(&application_store, &storage)
                .await
                .expect("seed");
            let firm = crate::entities::find_by_name(&application_store, super::FIRM_ENTITY_NAME)
                .await
                .unwrap()
                .expect("the firm anchor is canonical, so every deployment carries it");

            // Canonical alone carries no address: the mailbox is the Firm's.
            assert!(
                crate::addresses::for_entity(&application_store, firm.id)
                    .await
                    .unwrap()
                    .is_empty(),
                "the Firm's own addresses must stay out of the canonical layer"
            );

            super::seed_brand(&application_store, super::BrandSeed::Neon)
                .await
                .expect("brand seed");
            let at_ridgeview: Vec<String> =
                crate::addresses::for_entity(&application_store, firm.id)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|a| a.line1)
                    .filter(|line| line.starts_with("5150 Mae Anne Ave"))
                    .collect();
            assert_eq!(
                at_ridgeview,
                vec!["5150 Mae Anne Ave Ste 405-9002".to_string()],
                "the firm holds exactly one box at the mail centre, and 9002 is that box"
            );

            // The box is unique across the mail center: no other seeded entity
            // may answer to it, or mail routes to whichever row is read first.
            let holders = crate::addresses::list_all(&application_store)
                .await
                .unwrap()
                .into_iter()
                .filter(|a| a.line1.ends_with("405-9002"))
                .count();
            assert_eq!(holders, 1, "one box, one holder");
        })
        .await;
    }

    #[tokio::test]
    async fn canonical_seed_keeps_the_neon_law_firm_suspended_and_apart_from_the_anchor() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();

            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed");
            super::seed_brand(&application_store, super::BrandSeed::Neon)
                .await
                .expect("brand seed");

            let mut names: Vec<String> = crate::entities::all(&application_store)
                .await
                .unwrap()
                .into_iter()
                .map(|e| e.name)
                .collect();
            names.sort();
            let mut expected = super::FIRM_ENTITY_NAMES
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>();
            expected.push(super::NEON_LAW_FIRM_NAME.to_string());
            expected.sort();
            assert_eq!(names, expected);
            let simulated =
                crate::entities::find_by_name(&application_store, super::NEON_LAW_FIRM_NAME)
                    .await
                    .unwrap()
                    .unwrap();
            assert!(simulated.firm_anchor_key.is_none());
            let simulated_firm = crate::firms::find_by_entity_id(&application_store, simulated.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(simulated_firm.status, "suspended");
            let mut report = super::SeedReport::default();
            for (active, status) in [
                (Some(true), "active"),
                (None, "active"),
                (Some(true), "active"),
                (Some(false), "suspended"),
            ] {
                super::seed_neon_law_firm(&application_store, &mut report, active)
                    .await
                    .unwrap();
                let firm = crate::firms::find_by_entity_id(&application_store, simulated.id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(firm.id, simulated_firm.id);
                assert_eq!(firm.status, status);
            }
            assert!(
                crate::firms::brand_keys_for_firm(&application_store, simulated_firm.id)
                    .await
                    .unwrap()
                    .is_empty(),
                "outside simulated staging the practice keeps `neon`"
            );
            let firm = crate::entities::find_by_name(&application_store, super::FIRM_ENTITY_NAME)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                crate::firms::find_by_entity_id(&application_store, firm.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                "active",
            );
            assert_eq!(
                firm.metadata
                    .as_ref()
                    .and_then(|m| m.get("ein"))
                    .and_then(serde_json::Value::as_str),
                Some("81-3099614")
            );
        })
        .await;
    }

    #[tokio::test]
    async fn firm_ein_seed_targets_the_anchor_even_when_an_unprotected_namesake_exists() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let mut report = super::SeedReport::default();
            super::seed_jurisdictions(&db, &mut report).await.unwrap();
            super::seed_entity_types(&db, &mut report).await.unwrap();
            let entity_type = crate::entity_types::find_by_name(&db, "Limited Liability Company")
                .await
                .unwrap()
                .unwrap();
            let jurisdiction = crate::jurisdictions::find_by_name(&db, "Nevada")
                .await
                .unwrap()
                .unwrap();
            let namesake = crate::entities::create(
                &db,
                &crate::entities::NewEntity {
                    name: super::FIRM_ENTITY_NAME.into(),
                    entity_type_id: entity_type.id,
                    jurisdiction_id: jurisdiction.id,
                    phone: None,
                    url: None,
                    accounting_contact_id: None,
                    firm_anchor_key: None,
                },
            )
            .await
            .unwrap();
            super::seed_entities(&db, super::canonical::ENTITY, "Entity.yaml", &mut report)
                .await
                .unwrap();
            super::seed_firm_ein(&db).await.unwrap();
            assert_eq!(
                crate::entities::find_by_id(&db, namesake.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .metadata,
                None
            );
            let anchor_id =
                crate::entities::firm_anchor_holder(&db, &super::FIRM_ENTITY_NAME.to_lowercase())
                    .await
                    .unwrap()
                    .unwrap();
            assert_ne!(anchor_id, namesake.id);
            let anchor = crate::entities::find_by_id(&db, anchor_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                anchor
                    .metadata
                    .as_ref()
                    .and_then(|m| m.get("ein"))
                    .and_then(serde_json::Value::as_str),
                Some("81-3099614")
            );
        })
        .await;
    }

    /// A Florida P.A. is a distinct designation under Ch. 621, Fla. Stat.,
    /// not a `Professional Corporation` — so the vocabulary needs its own
    /// entry rather than absorbing P.A.s into the nearest available form.
    #[tokio::test]
    async fn professional_association_seeds_as_its_own_entity_type() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();

            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed");

            let pa =
                crate::entity_types::find_by_name(&application_store, "Professional Association")
                    .await
                    .unwrap()
                    .expect("the professional-association type seeds");

            let pc =
                crate::entity_types::find_by_name(&application_store, "Professional Corporation")
                    .await
                    .unwrap()
                    .expect("the professional-corporation type seeds");

            assert_ne!(pa.id, pc.id, "a P.A. is not a P.C.");
        })
        .await;
    }

    /// Losing it is not hypothetical: this seed finds an existing entity
    /// by `(name, entity_type_id)`, so an anchor row carrying a different
    /// entity type is invisible to the find and reaches the create — and
    /// the index refuses it. That has to read as "already seeded", not as
    /// a failed boot.
    #[tokio::test]
    async fn a_seed_that_loses_the_firm_anchor_write_still_succeeds() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();

            // An anchor the seed's own find cannot see: right name, a type it
            // will not look under.
            let decoy_type = crate::entity_types::create(&application_store, "Decoy Type")
                .await
                .unwrap();
            let decoy_jurisdiction = jurisdictions::create(
                &application_store,
                &NewJurisdiction::new("Decoy Jurisdiction", "DJ", "state"),
            )
            .await
            .unwrap();
            crate::entities::create(
                &application_store,
                &crate::entities::NewEntity {
                    name: super::FIRM_ENTITY_NAME.into(),
                    entity_type_id: decoy_type.id,
                    jurisdiction_id: decoy_jurisdiction.id,
                    phone: None,
                    url: None,
                    accounting_contact_id: None,
                    firm_anchor_key: Some(super::FIRM_ENTITY_NAME.to_lowercase()),
                },
            )
            .await
            .unwrap();

            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("a seed that loses the anchor write must still succeed");

            let anchors = crate::entities::all(&application_store)
                .await
                .unwrap()
                .into_iter()
                .filter(|row| row.name == super::FIRM_ENTITY_NAME)
                .count();
            assert_eq!(anchors, 1, "the firm anchor must stay a single row");
        })
        .await;
    }

    #[tokio::test]
    async fn seeds_full_question_set() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let report = seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed");
            // The canonical question catalog is the closed type registry.
            // Template-specific prompt keys live after the `__` discriminator
            // in state names rather than as seeded question rows.
            let expected = QuestionType::all_tokens().len();
            let qs = crate::questions::list_all(&application_store)
                .await
                .unwrap();
            assert_eq!(qs.len(), expected);
            assert!(qs.iter().any(|q| q.code == "person"));
            assert!(qs.iter().any(|q| q.code == "people"));
            assert!(qs.iter().any(|q| q.code == "custom_text"));
            assert!(qs.iter().any(|q| q.code == "custom_single_choice"));
            assert!(qs.iter().any(|q| q.code == "custom_datetime"));
            assert_eq!(report.questions_inserted, expected);
        })
        .await;
    }

    #[tokio::test]
    async fn a_reboot_seed_never_makes_an_app_created_person_a_firm_member() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let storage = fs_storage().await;
            seed_canonical(&application_store, &storage)
                .await
                .expect("seed");
            let mut outsiders = Vec::new();
            for (name, email, role) in [
                ("Other Firm Lawyer", "lawyer@other-firm.test", Role::Lawyer),
                ("Other Firm Clerk", "clerk@other-firm.test", Role::Clerk),
            ] {
                let person =
                    persons::create(&application_store, &NewPerson::with_role(name, email, role))
                        .await
                        .unwrap();
                outsiders.push(person.id);
            }
            seed_canonical(&application_store, &storage)
                .await
                .expect("reseed");
            for person_id in outsiders {
                let memberships =
                    crate::firms::memberships_for_person(&application_store, person_id)
                        .await
                        .unwrap();
                assert!(memberships.is_empty(), "{memberships:?}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn seeds_full_jurisdiction_set() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed");
            let js = jurisdictions::list_governing(&application_store)
                .await
                .unwrap();
            // 50 states + DC + the ISO 3166-1 country set (alpha-3 codes,
            // with United States and Germany on their pre-ISO codes) + Global.
            assert_eq!(js.len(), 249);
            let codes: Vec<&str> = js.iter().map(|j| j.code.as_str()).collect();
            for code in [
                "NV", "CA", "NY", "TX", "WY", "DC", "US", "GMBH", "MEX", "CAN", "GBR",
            ] {
                assert!(codes.contains(&code), "expected `{code}` in jurisdictions");
            }
            // `jurisdiction_type` is reconciled with the seed: states are
            // `state`, sovereigns are `country` — the boundary the `country`
            // question type's option filter rides on.
            let by_code = |c: &str| js.iter().find(|j| j.code == c).unwrap();
            assert_eq!(by_code("NV").jurisdiction_type, "state");
            assert_eq!(by_code("US").jurisdiction_type, "country");
            assert_eq!(by_code("GMBH").jurisdiction_type, "country");
            assert_eq!(by_code("MEX").jurisdiction_type, "country");
            // Global is neither, so no country picker offers it.
            assert_eq!(by_code("GLOBAL").jurisdiction_type, "global");
            // The state Georgia and the country Georgia stay distinct by
            // name, so a name-keyed answer can never be ambiguous.
            assert_eq!(by_code("GA").name, "Georgia");
            assert_eq!(by_code("GEO").name, "Georgia (country)");
            // Every court row hangs from a state or country, and each courthouse can be put on a map.
            let mut courthouses = 0;
            for code in ["CA", "NV", "WA", "US"] {
                for row in jurisdictions::list_within(&application_store, code)
                    .await
                    .unwrap()
                {
                    let line = jurisdictions::lineage(&application_store, row.id)
                        .await
                        .unwrap();
                    assert_eq!(line.last().unwrap().code, code, "{}", row.code);
                    if row.jurisdiction_type == "courthouse" {
                        assert!(
                            row.point.is_some() && row.address_lines.len() > 1,
                            "{}",
                            row.code
                        );
                        courthouses += 1;
                    }
                }
            }
            assert!(courthouses > 0);
        })
        .await;
    }

    #[test]
    fn a_seeded_body_recovers_its_clause_sources_only_when_it_matches_the_seed() {
        let template = SEEDED_TEMPLATES
            .iter()
            .find(|t| t.label.ends_with("/mutual_nda.md"))
            .expect("mutual_nda is seeded");
        let composed = rules::clauses::compile(template.markdown).unwrap();
        let (_, body) = split_template(&composed).unwrap();
        let stored = String::from_utf8(normalized_body_bytes(body).into_owned()).unwrap();
        assert!(
            rules::clauses::pinned_sources(&stored).is_empty(),
            "the stored body carries no frontmatter"
        );
        let sources = seeded_clause_sources("mutual_nda", &stored).expect("the seed's own body");
        assert!(
            sources.contains(&"dispute_resolution@1".to_string()),
            "{sources:?}"
        );
        assert_eq!(
            seeded_clause_sources("mutual_nda", &format!("{stored}edited")),
            None
        );
        assert_eq!(seeded_clause_sources("not_seeded", &stored), None);
    }

    #[test]
    fn seeded_template_codes_are_derived_from_the_bundled_catalog() {
        let codes = seeded_template_codes().expect("seeded template codes");
        assert_eq!(codes.len(), SEEDED_TEMPLATES.len());
        for (template, code) in SEEDED_TEMPLATES.iter().zip(&codes) {
            assert_eq!(
                std::path::Path::new(template.label)
                    .file_stem()
                    .and_then(std::ffi::OsStr::to_str),
                Some(code.as_str()),
                "{} derives its code from its filename",
                template.label
            );
        }
        assert!(codes.iter().any(|code| code == "onboarding__letter"));
        assert!(codes.iter().any(|code| code == "offboarding__letter"));
        assert!(codes.iter().any(|code| code == "nv__llc_formation"));
        assert!(codes
            .iter()
            .any(|code| code == "civil_complaint__california"));
        assert!(codes
            .iter()
            .any(|code| code == "motion_and_memorandum__california"));
        assert!(
            !codes
                .iter()
                .any(|code| code.starts_with("onboarding__letter_")),
            "project-scoped letter variants are not seeded; one shared onboarding letter remains"
        );
    }

    /// A canonical LF template, and the byte-for-byte CRLF twin a
    /// Windows checkout materialises from it.
    ///
    /// The assertions below compare *parsed values* across the pair
    /// rather than counting errors. The failure mode this guards is
    /// silent absence — `split_template` returning `None`, or returning
    /// a frontmatter slice that happens to deserialise into different
    /// values — and neither shows up in an error count. A count-based
    /// test would have passed against the original LF-only parser on
    /// Linux and told us nothing about Windows.
    const LF_DOC: &str = "---\ncode: t__demo\ntitle: Demo\nrespondent_type: org\nkind: letter\n---\n# Body\n\nSecond paragraph.\n";

    fn crlf(s: &str) -> String {
        s.replace('\n', "\r\n")
    }

    fn parse_fm(md: &str) -> (TemplateFrontmatter, String) {
        let (fm_str, body) = split_template(md).expect("frontmatter present");
        let fm: TemplateFrontmatter = serde_yaml::from_str(fm_str).expect("frontmatter parses");
        (fm, body.to_string())
    }

    #[test]
    fn split_template_parses_the_same_values_from_lf_and_crlf() {
        let (lf, lf_body) = parse_fm(LF_DOC);
        let (crlf_fm, crlf_body) = parse_fm(&crlf(LF_DOC));

        // Every frontmatter value, not merely "it parsed".
        assert_eq!(lf.code, crlf_fm.code);
        assert_eq!(lf.title, crlf_fm.title);
        assert_eq!(lf.respondent_type, crlf_fm.respondent_type);
        assert_eq!(lf.form, crlf_fm.form);
        assert_eq!(lf.kind, crlf_fm.kind);
        assert_eq!(crlf_fm.code.as_deref(), Some("t__demo"));
        assert_eq!(crlf_fm.kind.as_deref(), Some("letter"));

        // The body is delimited at the same logical point in both. It
        // still carries CRLF here; normalisation happens at ingest.
        assert_eq!(crlf_body, crlf(&lf_body));
        assert_eq!(lf_body, "# Body\n\nSecond paragraph.\n");
    }

    #[test]
    fn split_template_accepts_a_crlf_opener_and_closer() {
        let (fm, body) =
            parse_fm("---\r\ncode: a\r\ntitle: A\r\nrespondent_type: org\r\n---\r\nbody\r\n");
        assert_eq!(fm.code.as_deref(), Some("a"));
        assert_eq!(fm.title, "A");
        assert_eq!(body, "body\r\n");
    }

    #[test]
    fn split_template_accepts_a_crlf_closer_at_eof_without_a_trailing_newline() {
        for md in [
            "---\r\ncode: a\r\ntitle: A\r\nrespondent_type: org\r\n---",
            "---\ncode: a\ntitle: A\nrespondent_type: org\n---",
        ] {
            let (fm, body) = parse_fm(md);
            assert_eq!(fm.code.as_deref(), Some("a"), "{md:?}");
            assert_eq!(fm.respondent_type, "org", "{md:?}");
            assert_eq!(body, "", "closer at EOF leaves no body: {md:?}");
        }
    }

    #[test]
    fn split_template_accepts_empty_frontmatter_in_either_ending() {
        for (md, want_body) in [
            ("---\n---\nbody\n", "body\n"),
            ("---\r\n---\r\nbody\r\n", "body\r\n"),
            ("---\n---", ""),
            ("---\r\n---\r", ""),
        ] {
            let (fm_str, body) =
                split_template(md).expect("empty frontmatter is still frontmatter");
            assert_eq!(fm_str, "", "{md:?}");
            assert_eq!(body, want_body, "{md:?}");
        }
    }

    #[test]
    fn split_template_closes_a_mixed_ending_file_at_the_first_real_delimiter() {
        // CRLF frontmatter, but the closer was written with LF. The
        // earlier of the two matches must win, so the `---` inside the
        // body is not mistaken for the closer.
        let (fm, body) = parse_fm(
            "---\r\ncode: a\r\ntitle: A\r\nrespondent_type: org\n---\nbody\n---\ntrailing\n",
        );
        assert_eq!(fm.code.as_deref(), Some("a"));
        assert_eq!(body, "body\n---\ntrailing\n");
    }

    #[test]
    fn split_template_still_reports_absent_frontmatter() {
        // The widened parser must not start accepting documents that
        // genuinely have no frontmatter — that would trade a false
        // negative for a false positive.
        for md in [
            "# no frontmatter\n",
            "",
            "--\ncode: a\n--\n",
            "---\ncode: a\n",
        ] {
            assert!(split_template(md).is_none(), "{md:?} has no frontmatter");
        }
    }

    #[test]
    fn every_bundled_template_splits_on_this_checkout() {
        // The regression that motivated the fix: on a CRLF checkout this
        // failed for all of them, and the first caller turned it into a
        // fatal boot error. Asserts against the real bundled catalog, so
        // it fails on whichever platform is actually broken.
        for template in SEEDED_TEMPLATES {
            let (fm_str, _) = split_template(template.markdown).expect(template.label);
            let fm: TemplateFrontmatter = serde_yaml::from_str(fm_str).expect(template.label);
            assert!(!fm.title.is_empty(), "{}: empty title", template.label);
            assert!(
                !template_code(template.label)
                    .expect("template code")
                    .is_empty(),
                "{}: empty filename stem",
                template.label
            );
        }
    }

    #[test]
    fn template_body_bytes_are_platform_independent() {
        // The asset-sha question from ENG-265. `ingest_content` is
        // content-addressed, so these bytes decide the `asset_id`; if an
        // LF and a CRLF checkout produced different bytes, the same
        // logical template would fork into two immutable versions
        // depending on which platform compiled the binary.
        let crlf_doc = crlf(LF_DOC);
        let lf_bytes = normalized_body_bytes(split_template(LF_DOC).expect("lf").1);
        let crlf_bytes = normalized_body_bytes(split_template(&crlf_doc).expect("crlf").1);
        assert_eq!(lf_bytes, crlf_bytes);
        assert!(
            !crlf_bytes.contains(&b'\r'),
            "normalised body must carry no carriage returns"
        );
    }

    #[tokio::test]
    async fn seeds_the_bundled_template_catalog() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let report = seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed");
            assert_eq!(
                report.templates_inserted,
                SEEDED_TEMPLATES.len(),
                "expected the full bundled template catalog to be inserted on first pass"
            );
            // Spot-check templates from across the catalog so a dropped
            // `include_str!` entry is caught, not just the retainer.
            for code in [
                "onboarding__letter",
                "offboarding__letter",
                "nv__llc_formation",
                "nv__profit_corp_formation",
                "us__form_990",
                "us__naturalization",
            ] {
                assert!(
                    crate::templates::resolve(&application_store, None, code)
                        .await
                        .unwrap()
                        .is_some(),
                    "expected bundled template `{code}` to be seeded"
                );
            }
            let tmpl = crate::templates::resolve(&application_store, None, "onboarding__letter")
                .await
                .unwrap()
                .expect("template row");
            assert_eq!(tmpl.title, "Onboarding Letter");
            assert_eq!(tmpl.respondent_type, "person_and_entity");
            assert!(tmpl.project_id.is_none(), "bundled templates are shared");
            // The body now lives in a blob — fetch it via the storage
            // accessor. Just the markdown body, no frontmatter, so the
            // renderer's dotted glossary interpolation finds
            // its targets.
            let body = crate::templates::body(&application_store, &fs_storage().await, &tmpl)
                .await
                .expect("template body in storage");
            let opening: String = body.chars().take(20).collect();
            assert!(
                !opening.starts_with("---"),
                "frontmatter in the body: {opening:?}"
            );
            assert!(body.contains("{{person__client.name}}"));
            assert!(body.contains("contact@neonlaw.com"));
            assert!(body.contains("{{project__engagement.name}}"));
            assert!(body.contains("{{custom_clauses}}"));
        })
        .await;
    }

    #[tokio::test]
    async fn template_seeder_is_idempotent_on_second_pass() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let first = seed_canonical(&application_store, &fs_storage().await)
                .await
                .unwrap();
            let second = seed_canonical(&application_store, &fs_storage().await)
                .await
                .unwrap();
            assert_eq!(first.templates_inserted, SEEDED_TEMPLATES.len());
            assert_eq!(
                second.templates_inserted, 0,
                "second pass must skip every existing template"
            );
            let count = crate::templates::list_current(&application_store)
                .await
                .unwrap()
                .into_iter()
                .filter(|t| t.code == "onboarding__letter")
                .count();
            assert_eq!(
                count, 1,
                "exactly one current onboarding letter template row"
            );
        })
        .await;
    }

    /// The firm's one engagement agreement carries the three load-bearing
    /// elements every matter needs: the AAA arbitration clause (forum
    /// selection only, with the non-waivable fee-arbitration carve-out across
    /// the three governing-law choices and the independent-counsel sentence —
    /// never a liability limitation), the `contact@neonlaw.com` reach-the-Firm
    /// clause, and the custom-clause slot extra work arrives through.
    ///
    /// These moved here when the twelve service-specific retainers retired:
    /// they were the only bodies carrying them, so without this the firm
    /// would have shipped an engagement agreement with no arbitration clause
    /// and no fee-arbitration disclosure.
    #[tokio::test]
    async fn the_retainer_carries_arbitration_contact_and_the_clause_slot() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            seed_canonical(&application_store, &fs_storage().await)
                .await
                .unwrap();
            let storage = fs_storage().await;

            // Distinctive phrases from the three clauses. Checked against the
            // body with its line wrapping collapsed, so reflowing a paragraph to
            // satisfy the Markdown linter cannot silently drop a clause from
            // this guard.
            let required = [
                "binding arbitration administered by the American Arbitration Association",
                "limit, cap, or waive our responsibility for our own work",
                "consult independent counsel before agreeing to it",
                "Write to contact@neonlaw.com",
                "{{custom_clauses}}",
                "{{client.signature}}",
                "{{firm.signature}}",
            ];

            let code = "onboarding__letter";
            let tmpl = crate::templates::resolve(&application_store, None, code)
                .await
                .unwrap()
                .expect(code);
            let body = crate::templates::body(&application_store, &storage, &tmpl)
                .await
                .expect("retainer body");
            let flat = body
                .split_whitespace()
                .filter(|token| *token != ">")
                .collect::<Vec<_>>()
                .join(" ");
            for phrase in required {
                assert!(
                    flat.contains(phrase),
                    "{code} must carry the clause phrase {phrase:?}"
                );
            }

            // The price sheet and the day-rate cadence live in the body. Extra
            // work still arrives through the custom-clause slot (ENG-146).
            assert!(
                flat.contains("We bill it monthly") && flat.contains("Base Membership"),
                "the engagement letter states the day-rate cadence and the price sheet"
            );

            // It is practice-neutral. The old body excluded litigation, which
            // would have made the firm's own litigation practice unopenable on
            // its only engagement agreement.
            assert!(
                !flat.contains("does not include litigation"),
                "the engagement agreement must not exclude the firm's own practice areas"
            );

            // The arbitration clause must not read as a liability waiver
            // (RPC 1.8(h)). Guard against a regression that re-introduces
            // limiting language.
            for forbidden in ["limit our liability", "waive any claim against the Firm"] {
                assert!(
                    !flat.contains(forbidden),
                    "{code} must not limit malpractice liability ({forbidden:?})"
                );
            }

            // Governing law is fillable per engagement (#364 pattern propagated
            // in #363): the clause names the questionnaire variable, not a
            // hardcoded jurisdiction. The token is bare, not a code span, so the
            // letter renderer fills and highlights it like every other
            // placeholder. The arbitration forum does not flex with governing
            // law.
            assert!(
                flat.contains("The law of")
                    && flat.contains("{{custom_single_choice__governing_law}}")
                    && flat.contains("governs this letter"),
                "{code} must fill governing law from the questionnaire, not hardcode it"
            );
            assert!(
                !flat.contains("decided under Nevada law"),
                "{code} must not hardcode 'decided under Nevada law'; use the fillable clause"
            );
        })
        .await;
    }

    /// ENG-559: a no-charge engagement states its fee basis — "no fee" — as
    /// a custom clause, the same slot every other fee arrangement uses. An
    /// onboarding letter carrying only this clause must clear the
    /// `clauses_required` gate `portal::retainer_walk::dispatch_signature`
    /// enforces (mirrored here as the same boolean: the custom-clause marker
    /// present with no clauses on the notation) and must render inside § I,
    /// before § II states the fee's amount and cadence.
    #[tokio::test]
    async fn no_charge_clause_clears_the_clauses_required_gate_and_renders_in_section_i() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            seed_canonical(&application_store, &fs_storage().await)
                .await
                .unwrap();
            let storage = fs_storage().await;

            let tmpl = crate::templates::resolve(&application_store, None, "onboarding__letter")
                .await
                .unwrap()
                .expect("onboarding__letter seeded");
            let raw_body = crate::templates::body(&application_store, &storage, &tmpl)
                .await
                .expect("retainer body");

            let project_id =
                crate::test_support::seed_project_id(&application_store, "No-Charge Onboarding")
                    .await;
            let person_id = crate::test_support::dri_person(&application_store).await;
            let notation_id = crate::notations::create(
                &application_store,
                &crate::notations::NewNotation::new(tmpl.id, person_id, project_id, "BEGIN"),
            )
            .await
            .expect("open notation")
            .id;

            let clauses = crate::notation_clauses::for_notation(&application_store, notation_id)
                .await
                .unwrap();
            assert!(
                raw_body.contains(crate::notation_clauses::CUSTOM_CLAUSES_MARKER)
                    && clauses.is_empty(),
                "the empty slot must fail the gate before the clause is seeded"
            );

            seed_no_charge_fee_clause(&application_store, notation_id)
                .await
                .unwrap();

            let clauses = crate::notation_clauses::for_notation(&application_store, notation_id)
                .await
                .unwrap();
            assert!(
                !(raw_body.contains(crate::notation_clauses::CUSTOM_CLAUSES_MARKER)
                    && clauses.is_empty()),
                "the seeded no-charge clause must clear the clauses_required gate"
            );

            let rendered = crate::notation_clauses::splice(&raw_body, &clauses);
            let section_i = rendered.find("## I.").expect("§ I heading present");
            let section_ii = rendered.find("## II.").expect("§ II heading present");
            let clause_pos = rendered
                .find(NO_CHARGE_FEE_CLAUSE_BODY)
                .expect("no-charge clause rendered");
            assert!(
                section_i < clause_pos && clause_pos < section_ii,
                "the no-charge clause must render inside § I, before § II"
            );
        })
        .await;
    }

    /// Re-seeding the same notation — a retried CLI command, a re-run
    /// fixture — must not double the fee-basis paragraph the client signs.
    #[tokio::test]
    async fn seed_no_charge_fee_clause_is_idempotent() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let notation_id = crate::test_support::seed_notation(&application_store).await;

            let first = seed_no_charge_fee_clause(&application_store, notation_id)
                .await
                .unwrap();
            let second = seed_no_charge_fee_clause(&application_store, notation_id)
                .await
                .unwrap();
            assert_eq!(
                first, second,
                "re-seeding must reuse the existing clause id"
            );

            let clauses = crate::notation_clauses::for_notation(&application_store, notation_id)
                .await
                .unwrap();
            assert_eq!(clauses.len(), 1, "re-seeding must not duplicate the row");
            assert_eq!(clauses[0].body_markdown, NO_CHARGE_FEE_CLAUSE_BODY);
        })
        .await;
    }

    #[tokio::test]
    async fn seed_is_idempotent() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let first = seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed 1");
            let second = seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed 2");
            assert_eq!(second.questions_inserted, 0);
            assert_eq!(second.jurisdictions_inserted, 0);
            assert_eq!(second.persons_inserted, 0);
            assert!(first.questions_inserted > 0);
            let neon = crate::brands::find_by_key(&application_store, "neon")
                .await
                .unwrap()
                .expect("neon brand");
            assert_eq!(neon.typeface.as_deref(), Some("gorp-serif"));
            assert_eq!(neon.primary_color.as_deref(), Some("#007c91"));
            let dyd = crate::brands::find_by_key(&application_store, "delete-your-data")
                .await
                .unwrap()
                .expect("delete-your-data brand");
            assert_eq!(dyd.typeface.as_deref(), Some("plus-jakarta-sans"));
            assert_eq!(dyd.primary_color.as_deref(), Some("#b91c1c"));
        })
        .await;
    }

    /// A lawyer who moves their primary address keeps the seeded one as an
    /// alias; the next boot must find them by it rather than refuse to start.
    #[tokio::test]
    async fn seed_is_idempotent_when_a_seeded_email_is_only_an_alias() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("initial seed");
            let nick = persons::find_by_email_ci(&application_store, "nick@neonlaw.com")
                .await
                .unwrap()
                .expect("nick exists");
            persons::edit(
                &application_store,
                nick.id,
                &crate::persons::PersonEdit {
                    email: Some("moved@example.test".into()),
                    ..crate::persons::PersonEdit::default()
                },
            )
            .await
            .expect("move Nick's primary address");
            persons::add_alias(&application_store, nick.id, "nick@neonlaw.com")
                .await
                .expect("keep the seeded address as an alias");

            let rerun = seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("re-seeding must resolve a seeded address held as an alias");
            assert_eq!(rerun.persons_inserted, 0);
            let holder = persons::find_by_any_email(&application_store, "nick@neonlaw.com")
                .await
                .unwrap()
                .expect("the alias still resolves");
            assert_eq!(holder.id, nick.id);
            assert_eq!(holder.email, "moved@example.test");
        })
        .await;
    }

    /// A Firm's approved email domain governs new assignments. The seed keeps
    /// the members it already has and never forces one in past the policy, so
    /// a boot after an Owner sets the domain still starts.
    #[tokio::test]
    async fn seed_is_idempotent_when_the_firm_approves_another_email_domain() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("initial seed");
            let entity = entities::find_by_name(&application_store, super::FIRM_ENTITY_NAME)
                .await
                .unwrap()
                .expect("the practice entity");
            let firm = crate::firms::find_by_entity_id(&application_store, entity.id)
                .await
                .unwrap()
                .expect("the practice Firm");
            let bot = persons::find_by_email_ci(&application_store, super::E2E_BOT_EMAIL)
                .await
                .unwrap()
                .expect("the bot exists");
            crate::firms::remove_membership(&application_store, Role::Owner, None, bot.id, firm.id)
                .await
                .expect("remove one seeded member");
            let kept = crate::firms::memberships_for_firm(&application_store, firm.id)
                .await
                .unwrap()
                .len();
            assert!(kept > 0, "a seeded member remains to be re-granted");
            crate::firms::update(
                &application_store,
                Role::Owner,
                None,
                firm.id,
                &crate::firms::FirmEdit {
                    approved_email_domain: Some("approved.example".into()),
                    ..crate::firms::FirmEdit::default()
                },
            )
            .await
            .expect("approve another domain");

            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("re-seeding must start under the Firm's email domain policy");
            let after = crate::firms::memberships_for_firm(&application_store, firm.id)
                .await
                .unwrap();
            assert_eq!(after.len(), kept);
            assert!(after.iter().all(|row| row.person_id != bot.id));
        })
        .await;
    }

    #[tokio::test]
    async fn seed_is_idempotent_when_a_seeded_email_has_different_casing() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("initial seed");
            let nick = persons::find_by_email_ci(&application_store, "nick@neonlaw.com")
                .await
                .unwrap()
                .expect("nick exists");
            persons::edit(
                &application_store,
                nick.id,
                &crate::persons::PersonEdit {
                    email: Some("Nick@NeonLaw.com".into()),
                    ..crate::persons::PersonEdit::default()
                },
            )
            .await
            .expect("re-case Nick's email");

            let rerun = seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("re-seeding must resolve case-insensitive email references");
            assert_eq!(rerun.persons_inserted, 0);
            assert_eq!(
                persons::find_by_email_ci(&application_store, "nick@neonlaw.com")
                    .await
                    .unwrap()
                    .expect("case-insensitive lookup preserves Nick")
                    .role,
                Role::Admin
            );
        })
        .await;
    }

    #[tokio::test]
    async fn seeds_attorney_credentials_with_correct_numbers() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let report = seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed");
            let nick = persons::find_by_email_ci(&application_store, "nick@neonlaw.com")
                .await
                .unwrap()
                .expect("nick exists");
            let creds = crate::credentials::for_person(&application_store, nick.id)
                .await
                .unwrap();
            assert_eq!(creds.len(), 4, "expected NV + CA + NY + WA admissions");
            // The state bar numbers are public-record disclosures; pin them
            // explicitly so a seed YAML edit can't silently change the
            // attorney advertising disclosure rendered on the firm site.
            let mut by_juris: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            for c in &creds {
                let j = jurisdictions::find_by_id(&application_store, c.jurisdiction_id)
                    .await
                    .unwrap()
                    .expect("the credential's jurisdiction is a seeded Surreal row");
                by_juris.insert(j.code, c.license_number.clone());
            }
            assert_eq!(by_juris.get("NV").map(String::as_str), Some("13400"));
            assert_eq!(by_juris.get("CA").map(String::as_str), Some("337252"));
            assert_eq!(by_juris.get("WA").map(String::as_str), Some("63446"));
            assert_eq!(by_juris.get("NY").map(String::as_str), Some("6380059"));
            assert_eq!(report.credentials_inserted, 4);
        })
        .await;
    }

    #[tokio::test]
    async fn user_role_lifts_persons_to_admin() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            seed_canonical(&application_store, &fs_storage().await)
                .await
                .expect("seed");
            let nick = persons::find_by_email_ci(&application_store, "nick@neonlaw.com")
                .await
                .unwrap()
                .expect("nick exists");
            assert_eq!(nick.role, Role::Admin);
        })
        .await;
    }

    #[test]
    fn firm_domain_convention_accepts_lowercase_neon_law_for_organization_roles() {
        use super::require_firm_domain;
        use crate::persons::Role;
        assert!(require_firm_domain("owner@neonlaw.com", Role::Owner).is_ok());
        assert!(require_firm_domain("nick@neonlaw.com", Role::Admin).is_ok());
        assert!(require_firm_domain("clerk@neonlaw.com", Role::Clerk).is_ok());
        assert!(require_firm_domain("clerk@guiebshook.com", Role::Clerk).is_ok());
    }

    #[test]
    fn firm_domain_convention_rejects_mixed_case_privileged_emails() {
        use super::require_firm_domain;
        use crate::persons::Role;
        assert!(require_firm_domain("Owner@NeonLaw.com", Role::Owner).is_err());
        let err = require_firm_domain("Nick@NeonLaw.com", Role::Admin).unwrap_err();
        assert!(
            err.to_string().contains("lowercase"),
            "error should call out lowercase, got: {err}",
        );
        assert!(require_firm_domain("nick@NEONLAW.COM", Role::Admin).is_err());
    }

    #[test]
    fn firm_domain_convention_allows_any_domain_for_client() {
        use super::require_firm_domain;
        use crate::persons::Role;
        assert!(require_firm_domain("libra@example.com", Role::Client).is_ok());
        // Client rows aren't held to lowercase here; that's a normalization
        // concern for the persons table, not the seed convention.
        assert!(require_firm_domain("Libra@Example.com", Role::Client).is_ok());
    }

    #[test]
    fn firm_domain_convention_allows_an_external_lawyer() {
        use super::require_firm_domain;
        use crate::persons::Role;
        assert!(require_firm_domain("counsel@legalaid.example", Role::Lawyer).is_ok());
    }

    #[test]
    fn question_help_text_reads_the_authored_guidance() {
        use super::question_help_text;
        // Assert the authored string, not `is_some()`: a reader that
        // resolved to the wrong question, or to a placeholder, would still
        // satisfy a presence check.
        assert_eq!(
            question_help_text("entity").as_deref(),
            Some("Select the entity record this answer refers to."),
        );
        // A `__role` state inherits the base question's guidance, stripping
        // the suffix before lookup — so every role that reuses `person` gets
        // `person`'s help text.
        assert!(question_help_text("person").is_some());
        assert_eq!(
            question_help_text("person__trustee"),
            question_help_text("person")
        );
        // An unknown code answers `None` rather than panicking or inventing
        // an empty string a surface would render as a blank line.
        assert_eq!(question_help_text("no_such_question_code"), None);
    }

    #[test]
    fn every_seeded_question_resolves_its_help_text() {
        use super::{canonical, question_help_text, QuestionPresentationRec, Records};
        // The defect this reader closes is that guidance authored for every
        // question reached nobody. Pin the whole set rather than a sample: a
        // question added without `help_text:`, or a reader that quietly
        // stopped resolving, fails here instead of degrading into a
        // questionnaire step that silently shows no guidance.
        let parsed = serde_yaml::from_str::<Records<QuestionPresentationRec>>(canonical::QUESTION)
            .expect("Question.yaml parses");
        assert!(
            !parsed.records.is_empty(),
            "Question.yaml seeds no questions"
        );
        for rec in parsed.records {
            assert!(
                question_help_text(&rec.code).is_some(),
                "question `{}` has no help_text",
                rec.code,
            );
        }
    }

    /// The seed vocabulary is exactly the closed registry — every question
    /// is a glossary ORM model (record/reference), its plural list form, or
    /// a `custom_*` primitive. No bespoke per-matter codes. This grounds
    /// `Question.yaml` to `store::question_registry::QuestionType` so the two
    /// can never drift (issue #235).
    #[test]
    fn question_yaml_is_exactly_the_registry() {
        use std::collections::BTreeSet;
        let codes: BTreeSet<String> =
            super::parse::<super::QuestionRec>(super::canonical::QUESTION, "Question.yaml")
                .unwrap()
                .into_iter()
                .map(|q| q.code)
                .collect();
        let registry: BTreeSet<String> = crate::question_registry::QuestionType::all_tokens()
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(
            codes, registry,
            "Question.yaml codes must be exactly store::question_registry::QuestionType"
        );
    }

    /// Every localized prompt maps to a real question code — no orphaned
    /// translations after a rename.
    #[test]
    fn firm_domain_convention_rejects_off_domain_organization_role_seeds() {
        use super::require_firm_domain;
        use crate::persons::Role;
        let err = require_firm_domain("libra@example.com", Role::Clerk).unwrap_err();
        assert!(
            err.to_string().contains("@guiebshook.com"),
            "error should mention the firm domain, got: {err}",
        );
        assert!(require_firm_domain("aries@mail.example.org", Role::Admin).is_err());
    }
    /// The Neon Brand seat, sample Project owner, and Neon Firm status.
    async fn neon_seat_owners_and_status(
        db: &crate::application_store::ApplicationStore,
        neon_law: uuid::Uuid,
        project_id: uuid::Uuid,
    ) -> (Option<uuid::Uuid>, Option<uuid::Uuid>, String) {
        let seat = crate::firms::firm_id_for_brand_key(db, "neon")
            .await
            .unwrap();
        let project = crate::projects::find_by_id(db, project_id)
            .await
            .unwrap()
            .unwrap();
        let firm = crate::firms::find_by_id(db, neon_law)
            .await
            .unwrap()
            .unwrap();
        (seat, project.firm_id, firm.status)
    }

    /// Staging moves its known Neon Project and caption together. Production
    /// boot does not move that Project back into the practice Firm.
    #[tokio::test]
    async fn simulated_staging_moves_only_the_known_neon_sample() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let storage = fs_storage().await;
            super::seed_canonical(&db, &storage).await.unwrap();
            let practice = crate::firms::firm_id_for_brand_key(&db, "neon")
                .await
                .unwrap()
                .unwrap();
            let neon_law = crate::firms::find_by_entity_id(&db, super::NEON_LAW_FIRM_ENTITY_ID)
                .await
                .unwrap()
                .unwrap()
                .id;
            assert_ne!(neon_law, practice);
            let entity_id = crate::test_support::seed_entity(&db).await;
            let wear_neon = |code: &'static str| crate::projects::NewProject {
                code: code.into(),
                name: code.into(),
                status: "open".into(),
                brand: "neon".into(),
                entity_id,
                firm_id: Some(practice),
                ..Default::default()
            };
            let litigation =
                crate::projects::create(&db, &wear_neon(super::SAMPLE_LITIGATION_CODE))
                    .await
                    .unwrap();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "INSERT INTO matter_caption (id,project_id,firm_id,court,case_number,\
                 judicial_officer,department,filed_on,parties,counsel,synced_at) VALUES \
                 ($1,$2,$3,ARRAY['Court'],'A-1','Judge','1','2026-01-01','[]','{}',now())",
            )
            .bind(uuid::Uuid::new_v4())
            .bind(litigation.id)
            .bind(practice)
            .execute(pg.pool())
            .await
            .unwrap();
            let state = || neon_seat_owners_and_status(&db, neon_law, litigation.id);
            let mut report = super::SeedReport::default();

            super::seed_canonical_into(&db, &storage, &mut report, Some(false))
                .await
                .unwrap();
            let held = (Some(practice), Some(practice), "suspended".to_string());
            assert_eq!(state().await, held, "only simulated staging moves `neon`");

            let moved = (Some(neon_law), Some(neon_law), "active".to_string());
            for _ in 0..2 {
                super::seed_canonical_into(&db, &storage, &mut report, Some(true))
                    .await
                    .unwrap();
                assert_eq!(state().await, moved);
            }
            let caption_firm: uuid::Uuid =
                sqlx::query_scalar("SELECT firm_id FROM matter_caption WHERE project_id=$1")
                    .bind(litigation.id)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            assert_eq!(caption_firm, neon_law);
            let practice_keys = crate::firms::brand_keys_for_firm(&db, practice)
                .await
                .unwrap();
            assert!(!practice_keys.contains(&"neon".to_string()));
            assert!(practice_keys.contains(&"guieb-shook".to_string()));

            super::seed_canonical_into(&db, &storage, &mut report, Some(false))
                .await
                .unwrap();
            let (seat, owners, _) = state().await;
            assert_eq!(
                (seat, owners),
                (Some(neon_law), Some(neon_law)),
                "a non-staging boot leaves Projects where they are and still boots"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn staging_seed_refuses_to_reown_an_unexpected_neon_project() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let storage = fs_storage().await;
            super::seed_canonical(&db, &storage).await.unwrap();
            let practice = crate::firms::firm_id_for_brand_key(&db, "neon")
                .await
                .unwrap()
                .unwrap();
            let project = crate::projects::create(
                &db,
                &crate::projects::NewProject {
                    code: "other-neon-project".into(),
                    name: "Other Neon Project".into(),
                    status: "open".into(),
                    brand: "neon".into(),
                    entity_id: crate::test_support::seed_entity(&db).await,
                    firm_id: Some(practice),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let mut report = super::SeedReport::default();
            let error = super::seed_canonical_into(&db, &storage, &mut report, Some(true))
                .await
                .unwrap_err();
            assert!(error
                .downcast_ref::<crate::firms::FirmError>()
                .is_some_and(|error| matches!(error, crate::firms::FirmError::BrandHasProjects)));
            let existing = crate::projects::find_by_id(&db, project.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(existing.firm_id, Some(practice));
            assert_eq!(
                crate::firms::firm_id_for_brand_key(&db, "neon")
                    .await
                    .unwrap(),
                Some(practice)
            );
        })
        .await;
    }

    #[tokio::test]
    async fn full_canonical_reseeds_return_brands_to_the_canonical_firm() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(crate::test_support::MemoryStorage::default());
            super::seed_canonical(&db, &storage).await.unwrap();
            let neon = crate::firms::firm_id_for_brand_key(&db, "neon")
                .await
                .unwrap()
                .unwrap();
            let (other_firm, _) =
                crate::test_support::seed_firm_with_new_brand(&db, "synthetic-practice").await;
            for key in ["neon", "daybridge"] {
                crate::firms::move_brand(&db, crate::persons::Role::Owner, None, key, other_firm)
                    .await
                    .unwrap();
            }
            let legacy = crate::firms::update(
                &db,
                crate::persons::Role::Owner,
                None,
                neon,
                &crate::firms::FirmEdit {
                    name: Some("Shook Law PLLC".to_string()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            super::seed_canonical(&db, &storage).await.unwrap();
            let renamed = crate::firms::find_by_id(&db, neon).await.unwrap().unwrap();
            assert_eq!(renamed.name, super::FIRM_ENTITY_NAME);
            assert_eq!(renamed.slug, legacy.slug);
            assert_eq!(
                crate::firms::firm_id_for_brand_key(&db, "neon")
                    .await
                    .unwrap(),
                Some(neon)
            );
            assert_eq!(
                crate::brands::find_by_key(&db, "daybridge")
                    .await
                    .unwrap()
                    .unwrap()
                    .firm_id,
                Some(neon)
            );
        })
        .await;
    }
}
