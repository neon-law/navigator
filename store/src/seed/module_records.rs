//! Seed import for the rows behind the `estate` and `cap_table` Modules:
//! `seeds/FiduciaryRole.yaml`, `seeds/EstateAsset.yaml`, and
//! `seeds/CapTableHolding.yaml` in a Project repository.
//!
//! Each record names its Project by `project: { code }`. A scoped session
//! may omit it and always writes to its own Project; a record naming another
//! Project is refused. A Person is named by `person: { email }` and an Entity
//! by `entity: { name }`; neither is created here, so the parties import
//! first (`Person.yaml`, `Entity.yaml`). The natural key is each table's
//! unique line. An existing match is left alone unless `overwrite` asks for
//! the other fields to be replaced.

use super::{
    name_refused_record, parse_seed, OperatorEntityNameRef, OperatorPersonRef, OperatorProjectRef,
    ReconcileAction, ReconcileActor, ReconcileRecord, ReconcileReport, ScopeViolation, SeedModel,
};
use crate::application_store::ApplicationStore;
use crate::project_references::Party;
use crate::projects::Project;
use model::seed::module_records::{
    party_key, CapTableHoldingRec, EstateAssetRec, FiduciaryRoleRec,
    CAP_TABLE_HOLDING_LOOKUP_FIELDS, ESTATE_ASSET_LOOKUP_FIELDS, FIDUCIARY_ROLE_LOOKUP_FIELDS,
};

/// The Project a record writes to: the session's own under scope, or the
/// one the record names.
async fn resolve_project(
    application_store: &ApplicationStore,
    model: SeedModel,
    scope: Option<&Project>,
    named: Option<&OperatorProjectRef>,
) -> anyhow::Result<Project> {
    match (scope, named) {
        (Some(scope), Some(named)) if named.code.trim() != scope.code => {
            Err(anyhow::Error::new(ScopeViolation::CrossProject))
        }
        (Some(scope), _) => Ok(scope.clone()),
        (None, Some(named)) => crate::projects::find_by_code(application_store, named.code.trim())
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{} seed references unknown project code {:?}",
                    model.term(),
                    named.code
                )
            }),
        (None, None) => anyhow::bail!(
            "{} seed record names no project; add `project: {{ code: <code> }}`",
            model.term()
        ),
    }
}

/// The existing Person or Entity a record names.
async fn resolve_party(
    application_store: &ApplicationStore,
    model: SeedModel,
    person: Option<&OperatorPersonRef>,
    entity: Option<&OperatorEntityNameRef>,
) -> anyhow::Result<Party> {
    party_key(model, person, entity)?;
    if let Some(person) = person {
        let found = crate::persons::find_by_email_ci(application_store, person.email.trim())
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{} seed references unknown person email {:?}",
                    model.term(),
                    person.email
                )
            })?;
        return Ok(Party::person(found.id));
    }
    let entity = entity.expect("party_key admits exactly one of person or entity");
    let found = crate::entities::find_by_name(application_store, entity.name.trim())
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{} seed references unknown entity {:?}",
                model.term(),
                entity.name
            )
        })?;
    Ok(Party::entity(found.id))
}

/// What one record does to the report, given what is already stored.
enum Plan {
    New,
    Unchanged,
    Changed(Vec<String>),
}

fn record_plan(report: &mut ReconcileReport, key: String, plan: &Plan) {
    let (action, changed_fields) = match plan {
        Plan::New => {
            report.created += 1;
            (ReconcileAction::New, Vec::new())
        }
        Plan::Unchanged => {
            report.unchanged += 1;
            (ReconcileAction::Unchanged, Vec::new())
        }
        Plan::Changed(fields) => {
            report.updated += 1;
            (ReconcileAction::Changed, fields.clone())
        }
    };
    report.records.push(ReconcileRecord {
        key,
        action,
        changed_fields,
        ..ReconcileRecord::default()
    });
}

/// `Changed` with the fields that differ when `overwrite` asks for them,
/// otherwise `Unchanged`.
fn plan_existing(overwrite: bool, differing: Vec<String>) -> Plan {
    if overwrite && !differing.is_empty() {
        Plan::Changed(differing)
    } else {
        Plan::Unchanged
    }
}

fn differing<const N: usize>(pairs: [(&str, bool); N]) -> Vec<String> {
    pairs
        .into_iter()
        .filter(|(_, same)| !same)
        .map(|(name, _)| name.to_string())
        .collect()
}

pub(super) async fn reconcile_fiduciary_roles(
    application_store: &ApplicationStore,
    yaml: &str,
    overwrite: bool,
    actor: &ReconcileActor<'_>,
    scope: Option<&Project>,
) -> anyhow::Result<ReconcileReport> {
    let model = SeedModel::FiduciaryRole;
    let mut report = ReconcileReport {
        model: model.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in parse_seed::<FiduciaryRoleRec>(yaml, model, FIDUCIARY_ROLE_LOOKUP_FIELDS)?
        .into_iter()
        .enumerate()
    {
        let refused_key = format!("{} / {}", rec.role.trim(), rec.successor_order);
        async {
            let project =
                resolve_project(application_store, model, scope, rec.project.as_ref()).await?;
            let party = resolve_party(
                application_store,
                model,
                rec.person.as_ref(),
                rec.entity.as_ref(),
            )
            .await?;
            let role = rec.role.trim().to_string();
            let key = format!("{} / {role} / {}", project.code, rec.successor_order);
            let existing = crate::fiduciary_roles::find_by_slot(
                application_store,
                project.id,
                &role,
                rec.successor_order,
            )
            .await?;
            let fields = crate::fiduciary_roles::FiduciaryRoleFields {
                role,
                fiduciary: party,
                successor_order: rec.successor_order,
                notation_id: existing.as_ref().and_then(|row| row.notation_id),
            };
            let plan = match &existing {
                None => Plan::New,
                Some(row) => plan_existing(
                    overwrite,
                    differing([("fiduciary", row.fiduciary == party)]),
                ),
            };
            if !actor.dry_run {
                match (&plan, &existing) {
                    (Plan::New, _) => {
                        crate::fiduciary_roles::insert(application_store, project.id, &fields)
                            .await?;
                    }
                    (Plan::Changed(_), Some(row)) => {
                        crate::fiduciary_roles::update(
                            application_store,
                            project.id,
                            row.id,
                            &fields,
                        )
                        .await?;
                    }
                    _ => {}
                }
            }
            record_plan(&mut report, key, &plan);
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

pub(super) async fn reconcile_estate_assets(
    application_store: &ApplicationStore,
    yaml: &str,
    overwrite: bool,
    actor: &ReconcileActor<'_>,
    scope: Option<&Project>,
) -> anyhow::Result<ReconcileReport> {
    let model = SeedModel::EstateAsset;
    let mut report = ReconcileReport {
        model: model.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in parse_seed::<EstateAssetRec>(yaml, model, ESTATE_ASSET_LOOKUP_FIELDS)?
        .into_iter()
        .enumerate()
    {
        let refused_key = format!("{} / {}", rec.category.trim(), rec.description.trim());
        async {
            let project =
                resolve_project(application_store, model, scope, rec.project.as_ref()).await?;
            let fields = crate::estate_assets::EstateAssetFields {
                category: rec.category.trim().to_string(),
                description: rec.description.trim().to_string(),
                passes_by: rec.passes_by.trim().to_string(),
                funding_state: rec.funding_state.trim().to_string(),
                note: crate::matter_record_links::optional_text(rec.note.as_deref()),
            };
            let key = format!(
                "{} / {} / {}",
                project.code, fields.category, fields.description
            );
            let existing = crate::estate_assets::find_by_line(
                application_store,
                project.id,
                &fields.category,
                &fields.description,
            )
            .await?;
            let plan = match &existing {
                None => Plan::New,
                Some(row) => plan_existing(
                    overwrite,
                    differing([
                        ("passes_by", row.passes_by == fields.passes_by),
                        ("funding_state", row.funding_state == fields.funding_state),
                        ("note", row.note == fields.note),
                    ]),
                ),
            };
            if !actor.dry_run {
                match (&plan, &existing) {
                    (Plan::New, _) => {
                        crate::estate_assets::insert(application_store, project.id, &fields)
                            .await?;
                    }
                    (Plan::Changed(_), Some(row)) => {
                        crate::estate_assets::update(
                            application_store,
                            project.id,
                            row.id,
                            &fields,
                        )
                        .await?;
                    }
                    _ => {}
                }
            }
            record_plan(&mut report, key, &plan);
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

pub(super) async fn reconcile_cap_table_holdings(
    application_store: &ApplicationStore,
    yaml: &str,
    overwrite: bool,
    actor: &ReconcileActor<'_>,
    scope: Option<&Project>,
) -> anyhow::Result<ReconcileReport> {
    let model = SeedModel::CapTableHolding;
    let mut report = ReconcileReport {
        model: model.term().to_string(),
        ..ReconcileReport::default()
    };
    for (index, rec) in
        parse_seed::<CapTableHoldingRec>(yaml, model, CAP_TABLE_HOLDING_LOOKUP_FIELDS)?
            .into_iter()
            .enumerate()
    {
        let refused_key = format!(
            "{} / {}",
            party_key(model, rec.person.as_ref(), rec.entity.as_ref()).unwrap_or_default(),
            rec.share_class.trim()
        );
        async {
            let project =
                resolve_project(application_store, model, scope, rec.project.as_ref()).await?;
            let holder_key = party_key(model, rec.person.as_ref(), rec.entity.as_ref())?;
            let holder = resolve_party(
                application_store,
                model,
                rec.person.as_ref(),
                rec.entity.as_ref(),
            )
            .await?;
            let fields = crate::cap_table_holdings::CapTableHoldingFields {
                holder,
                share_class: rec.share_class.trim().to_string(),
                shares: rec.shares,
                vesting_note: crate::matter_record_links::optional_text(
                    rec.vesting_note.as_deref(),
                ),
            };
            let key = format!("{} / {holder_key} / {}", project.code, fields.share_class);
            let existing = crate::cap_table_holdings::find_by_line(
                application_store,
                project.id,
                holder,
                &fields.share_class,
            )
            .await?;
            let plan = match &existing {
                None => Plan::New,
                Some(row) => plan_existing(
                    overwrite,
                    differing([
                        ("shares", row.shares == fields.shares),
                        ("vesting_note", row.vesting_note == fields.vesting_note),
                    ]),
                ),
            };
            if !actor.dry_run {
                match (&plan, &existing) {
                    (Plan::New, _) => {
                        crate::cap_table_holdings::insert(application_store, project.id, &fields)
                            .await?;
                    }
                    (Plan::Changed(_), Some(row)) => {
                        crate::cap_table_holdings::update(
                            application_store,
                            project.id,
                            row.id,
                            &fields,
                        )
                        .await?;
                    }
                    _ => {}
                }
            }
            record_plan(&mut report, key, &plan);
            Ok::<(), anyhow::Error>(())
        }
        .await
        .map_err(|error| name_refused_record(error, index, refused_key))?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::super::{reconcile_yaml, validate_yaml};
    use super::*;
    use crate::persons::{NewPerson, Role};
    use crate::test_support::seed_entity;

    fn actor(project_scope: Option<&str>) -> ReconcileActor<'_> {
        ReconcileActor {
            bootstrap_owner_email: None,
            actor_role: if project_scope.is_some() {
                Role::Lawyer
            } else {
                Role::Owner
            },
            may_change_roles: project_scope.is_none(),
            project_scope,
            dry_run: false,
            actor_person_id: None,
        }
    }

    async fn project(application_store: &ApplicationStore, code: &str) -> Project {
        crate::test_support::seed_compiled_brands_postgres(application_store).await;
        crate::projects::create(
            application_store,
            &crate::projects::NewProject {
                code: code.into(),
                name: "Sample matter".into(),
                status: "open".into(),
                entity_id: seed_entity(application_store).await,
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }

    async fn person(application_store: &ApplicationStore, email: &str) -> uuid::Uuid {
        crate::persons::create(
            application_store,
            &NewPerson::with_role("Sample Person", email, Role::Client),
        )
        .await
        .unwrap()
        .id
    }

    async fn named_entity(application_store: &ApplicationStore, name: &str) -> uuid::Uuid {
        let (entity_type_id, jurisdiction_id) =
            crate::test_support::seed_entity_parents(application_store).await;
        crate::entities::create(
            application_store,
            &crate::entities::NewEntity {
                name: name.into(),
                entity_type_id,
                jurisdiction_id,
                phone: None,
                url: None,
                accounting_contact_id: None,
                firm_anchor_key: None,
            },
        )
        .await
        .unwrap()
        .id
    }

    async fn import(
        application_store: &ApplicationStore,
        model: SeedModel,
        yaml: &str,
        overwrite: bool,
        scope: Option<&str>,
    ) -> anyhow::Result<ReconcileReport> {
        reconcile_yaml(
            application_store,
            model,
            yaml,
            "Firm",
            overwrite,
            &actor(scope),
        )
        .await
    }

    fn counts(report: &ReconcileReport) -> (usize, usize, usize) {
        (report.created, report.updated, report.unchanged)
    }

    const FIDUCIARY_ROLES: &str = "\
lookup_fields:
  - project_id
  - role
  - successor_order
records:
  - project: { code: sample-estate }
    role: trustee
    successor_order: 1
    person: { email: grantor@example.com }
  - project: { code: sample-estate }
    role: successor_trustee
    successor_order: 1
    entity: { name: Sample Trust Company }
";

    #[tokio::test]
    async fn records_naming_an_unknown_project_person_or_entity_are_refused() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            project(&application_store, "sample-estate").await;
            person(&application_store, "grantor@example.com").await;
            let header = "lookup_fields:\n  - project_id\n  - role\n  - successor_order\nrecords:\n";
            for (record, expected) in [
                (
                    "  - project: { code: no-such-matter }\n    role: trustee\n    successor_order: 1\n    person: { email: grantor@example.com }\n",
                    "unknown project code",
                ),
                (
                    "  - role: trustee\n    successor_order: 1\n    person: { email: grantor@example.com }\n",
                    "names no project",
                ),
                (
                    "  - project: { code: sample-estate }\n    role: trustee\n    successor_order: 1\n    person: { email: nobody@example.com }\n",
                    "unknown person email",
                ),
                (
                    "  - project: { code: sample-estate }\n    role: trustee\n    successor_order: 1\n    entity: { name: No Such Trust Company }\n",
                    "unknown entity",
                ),
            ] {
                let error = import(
                    &application_store,
                    SeedModel::FiduciaryRole,
                    &format!("{header}{record}"),
                    false,
                    None,
                )
                .await
                .expect_err(expected);
                assert!(format!("{error:#}").contains(expected), "{error:#}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn fiduciary_roles_import_then_reimport_unchanged() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let estate = project(&application_store, "sample-estate").await;
            let grantor = person(&application_store, "grantor@example.com").await;
            let trust_company = named_entity(&application_store, "Sample Trust Company").await;

            let first = import(
                &application_store,
                SeedModel::FiduciaryRole,
                FIDUCIARY_ROLES,
                false,
                None,
            )
            .await
            .unwrap();
            assert_eq!(counts(&first), (2, 0, 0));
            let roster = crate::fiduciary_roles::list(&application_store, estate.id)
                .await
                .unwrap();
            assert_eq!(roster.len(), 2);
            assert_eq!(roster[0].fiduciary, Party::person(grantor));
            assert_eq!(roster[1].fiduciary, Party::entity(trust_company));

            let again = import(
                &application_store,
                SeedModel::FiduciaryRole,
                FIDUCIARY_ROLES,
                false,
                None,
            )
            .await
            .unwrap();
            assert_eq!(counts(&again), (0, 0, 2));
            assert_eq!(
                crate::fiduciary_roles::list(&application_store, estate.id)
                    .await
                    .unwrap()
                    .len(),
                2
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_fiduciary_role_moves_to_a_new_person_only_with_overwrite() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let estate = project(&application_store, "sample-estate").await;
        person(&application_store, "first@example.com").await;
        let second = person(&application_store, "second@example.com").await;
        let seed = |email: &str| {
            format!(
                "lookup_fields: [project_id, role, successor_order]\nrecords:\n  - project: {{ code: sample-estate }}\n    role: executor\n    successor_order: 1\n    person: {{ email: {email} }}\n"
            )
        };
        let first = seed("first@example.com");
        let second_yaml = seed("second@example.com");
        import(&application_store, SeedModel::FiduciaryRole, &first, false, None)
            .await
            .unwrap();
        let kept = import(
            &application_store,
            SeedModel::FiduciaryRole,
            &second_yaml,
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(counts(&kept), (0, 0, 1));
        let moved = import(&application_store, SeedModel::FiduciaryRole, &second_yaml, true, None)
            .await
            .unwrap();
        assert_eq!(counts(&moved), (0, 1, 0));
        assert_eq!(
            moved.records[0].changed_fields,
            vec!["fiduciary".to_string()]
        );
        let roster = crate::fiduciary_roles::list(&application_store, estate.id)
            .await
            .unwrap();
        assert_eq!(roster.len(), 1);
        assert_eq!(roster[0].fiduciary, Party::person(second));
    })
        .await;
    }

    const ESTATE_ASSETS: &str = "\
lookup_fields:
  - project_id
  - category
  - description
records:
  - category: real_property
    description: Primary residence
    passes_by: trust
    funding_state: in_progress
    note: Deed drafted
  - category: account
    description: Retirement account
    passes_by: beneficiary_designation
    funding_state: consent_needed
";

    #[tokio::test]
    async fn estate_assets_import_under_scope_then_reimport_unchanged() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let estate = project(&application_store, "sample-estate").await;
            let scope = Some("sample-estate");
            let first = import(
                &application_store,
                SeedModel::EstateAsset,
                ESTATE_ASSETS,
                false,
                scope,
            )
            .await
            .unwrap();
            assert_eq!(counts(&first), (2, 0, 0));
            let schedule = crate::estate_assets::list(&application_store, estate.id)
                .await
                .unwrap();
            assert_eq!(schedule.len(), 2);
            assert_eq!(schedule[1].note.as_deref(), Some("Deed drafted"));

            let again = import(
                &application_store,
                SeedModel::EstateAsset,
                ESTATE_ASSETS,
                false,
                scope,
            )
            .await
            .unwrap();
            assert_eq!(counts(&again), (0, 0, 2));

            let funded =
                ESTATE_ASSETS.replace("funding_state: in_progress", "funding_state: funded");
            let changed = import(
                &application_store,
                SeedModel::EstateAsset,
                &funded,
                true,
                scope,
            )
            .await
            .unwrap();
            assert_eq!(counts(&changed), (0, 1, 1));
            let schedule = crate::estate_assets::list(&application_store, estate.id)
                .await
                .unwrap();
            assert_eq!(schedule[1].funding_state, "funded");
        })
        .await;
    }

    #[tokio::test]
    async fn a_scoped_record_naming_another_project_is_refused() {
        crate::test_support::with_postgres(async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        project(&application_store, "sample-estate").await;
        let other = project(&application_store, "sample-transactional").await;
        let yaml = "lookup_fields: [project_id, category, description]\nrecords:\n  - project: { code: sample-transactional }\n    category: account\n    description: Checking\n    passes_by: will\n    funding_state: not_funded\n";
        let error = import(
            &application_store,
            SeedModel::EstateAsset,
            yaml,
            false,
            Some("sample-estate"),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ScopeViolation>(),
            Some(ScopeViolation::CrossProject)
        ));
        assert!(crate::estate_assets::list(&application_store, other.id)
            .await
            .unwrap()
            .is_empty());
    })
        .await;
    }

    const CAP_TABLE: &str = "\
lookup_fields:
  - project_id
  - holder_id
  - share_class
records:
  - project: { code: sample-transactional }
    person: { email: founder@example.com }
    share_class: Common
    shares: 6000000
  - project: { code: sample-transactional }
    person: { email: employee@example.com }
    share_class: Common
    shares: 250000
    vesting_note: Four years, one-year cliff
";

    #[tokio::test]
    async fn cap_table_holdings_import_then_reimport_unchanged() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            let company = project(&application_store, "sample-transactional").await;
            let founder = person(&application_store, "founder@example.com").await;
            person(&application_store, "employee@example.com").await;

            let first = import(
                &application_store,
                SeedModel::CapTableHolding,
                CAP_TABLE,
                false,
                None,
            )
            .await
            .unwrap();
            assert_eq!(counts(&first), (2, 0, 0));
            let table = crate::cap_table_holdings::list(&application_store, company.id)
                .await
                .unwrap();
            assert_eq!(table.len(), 2);
            assert_eq!(table[0].holder, Party::person(founder));
            assert_eq!(table[0].shares, 6_000_000);

            let again = import(
                &application_store,
                SeedModel::CapTableHolding,
                CAP_TABLE,
                false,
                None,
            )
            .await
            .unwrap();
            assert_eq!(counts(&again), (0, 0, 2));

            let reissued = CAP_TABLE.replace("shares: 250000", "shares: 300000");
            let model = SeedModel::CapTableHolding;
            let changed = import(&application_store, model, &reissued, true, None)
                .await
                .unwrap();
            assert_eq!(counts(&changed), (0, 1, 1));
            let shares = async || {
                let table = crate::cap_table_holdings::list(&application_store, company.id);
                table.await.unwrap()[1].shares
            };
            assert_eq!(shares().await, 300_000);
            let unknown = CAP_TABLE.replace("employee@example.com", "nobody@example.com");
            let refused = import(&application_store, model, &unknown, true, None).await;
            assert!(refused.is_err());
            assert_eq!(shares().await, 300_000);
        })
        .await;
    }

    #[tokio::test]
    async fn a_dry_run_plans_without_writing() {
        crate::test_support::with_postgres(async {
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            for code in ["sample-transactional", "sample-estate"] {
                project(&application_store, code).await;
            }
            for email in [
                "founder@example.com",
                "employee@example.com",
                "grantor@example.com",
            ] {
                person(&application_store, email).await;
            }
            named_entity(&application_store, "Sample Trust Company").await;
            for (model, yaml, scope) in [
                (SeedModel::CapTableHolding, CAP_TABLE, None),
                (SeedModel::FiduciaryRole, FIDUCIARY_ROLES, None),
                (SeedModel::EstateAsset, ESTATE_ASSETS, Some("sample-estate")),
            ] {
                let dry = ReconcileActor {
                    dry_run: true,
                    ..actor(scope)
                };
                // The second plan is the first one again: nothing was written.
                for _ in 0..2 {
                    let planned =
                        reconcile_yaml(&application_store, model, yaml, "Firm", false, &dry);
                    let planned = counts(&planned.await.unwrap());
                    assert_eq!((model.term(), planned), (model.term(), (2, 0, 0)));
                }
            }
        })
        .await;
    }

    #[test]
    fn validation_refuses_a_malformed_document() {
        let wrong_lookup = "lookup_fields: [project_id]\nrecords: []\n";
        assert!(validate_yaml(SeedModel::FiduciaryRole, wrong_lookup).is_err());
        let both = "lookup_fields: [project_id, holder_id, share_class]\nrecords:\n  - person: { email: a@example.com }\n    entity: { name: Sample Co }\n    share_class: Common\n    shares: 1\n";
        assert!(validate_yaml(SeedModel::CapTableHolding, both).is_err());
        let unknown_role = FIDUCIARY_ROLES.replace("role: trustee", "role: beneficiary");
        assert!(validate_yaml(SeedModel::FiduciaryRole, &unknown_role).is_err());
        let unknown_state = ESTATE_ASSETS.replace("consent_needed", "pending");
        assert!(validate_yaml(SeedModel::EstateAsset, &unknown_state).is_err());
        let duplicate = format!(
            "{CAP_TABLE}  - project: {{ code: sample-transactional }}\n    person: {{ email: founder@example.com }}\n    share_class: Common\n    shares: 1\n"
        );
        assert!(validate_yaml(SeedModel::CapTableHolding, &duplicate).is_err());
        for (model, yaml) in [
            (SeedModel::FiduciaryRole, FIDUCIARY_ROLES),
            (SeedModel::EstateAsset, ESTATE_ASSETS),
            (SeedModel::CapTableHolding, CAP_TABLE),
        ] {
            validate_yaml(model, yaml).unwrap();
        }
    }

    #[test]
    fn the_models_parse_from_their_seed_file_stems() {
        for (stem, model) in [
            ("FiduciaryRole", SeedModel::FiduciaryRole),
            ("EstateAsset", SeedModel::EstateAsset),
            ("CapTableHolding", SeedModel::CapTableHolding),
        ] {
            assert_eq!(SeedModel::parse(stem).unwrap(), model);
            assert_eq!(SeedModel::parse(model.term()).unwrap(), model);
        }
    }
}
