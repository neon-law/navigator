//! `GET /app/api/retainers`: every retainer revision the caller's Firms
//! publish, with its effective date and flat fee, and the open Projects
//! whose engagement pins it (LAW-666). The pin is read from each Notation's
//! compiled Template snapshot, which never resolves the library again, so a
//! later revision leaves an executed engagement listed where it was signed.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use uuid::Uuid;

use super::{ApiError, ApiState, LawyerSession};

/// One Notation pinned to a revision.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct ProjectPin {
    pub project: String,
    /// `key@n`, `key@n <variant>`, or `key@n override`.
    pub pin: String,
    pub notation: String,
}

/// One revision of a Brand retainer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RevisionUsage {
    /// `key@n`.
    pub source: String,
    /// `None` when no Firm Library the caller reaches publishes it.
    pub effective: Option<chrono::NaiveDate>,
    pub flat_fee_usd: Option<u64>,
    /// The highest active revision of its key.
    pub current: bool,
    pub retired: bool,
    /// Named variants of this revision.
    pub variants: Vec<String>,
    pub projects: Vec<ProjectPin>,
}

/// The participation-scoped report.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct RetainerUsage {
    pub revisions: Vec<RevisionUsage>,
    /// Templates whose body could not be read, so their pins are unknown.
    pub unreadable_templates: usize,
}

/// Join the published revisions with the pins read from open Projects.
pub(crate) fn report(
    library: &[rules::retainers::Revision],
    pins: Vec<(rules::retainers::Pin, ProjectPin)>,
) -> Vec<RevisionUsage> {
    let mut revisions = BTreeMap::<(String, i32), RevisionUsage>::new();
    let mut current = BTreeMap::<&str, i32>::new();
    for revision in library {
        if revision.variant.is_none() && revision.retired_at.is_none() {
            let latest = current.entry(&revision.key).or_insert(revision.version);
            *latest = (*latest).max(revision.version);
        }
    }
    for revision in library {
        let entry = revisions
            .entry((revision.key.clone(), revision.version))
            .or_insert_with(|| RevisionUsage {
                source: format!("{}@{}", revision.key, revision.version),
                effective: Some(revision.effective),
                flat_fee_usd: None,
                current: current.get(revision.key.as_str()) == Some(&revision.version),
                retired: revision.retired_at.is_some(),
                variants: Vec::new(),
                projects: Vec::new(),
            });
        match &revision.variant {
            Some(variant) => entry.variants.push(variant.clone()),
            None => entry.flat_fee_usd = Some(revision.terms.flat_fee_usd),
        }
    }
    for (pin, project) in pins {
        let Some((key, version)) = pin
            .source
            .split_once('@')
            .and_then(|(key, version)| Some((key.to_string(), version.parse().ok()?)))
        else {
            continue;
        };
        revisions
            .entry((key, version))
            .or_insert_with(|| RevisionUsage {
                source: pin.source.clone(),
                effective: None,
                flat_fee_usd: None,
                current: false,
                retired: false,
                variants: Vec::new(),
                projects: Vec::new(),
            })
            .projects
            .push(project);
    }
    revisions
        .into_values()
        .map(|mut revision| {
            revision.projects.sort();
            revision.variants.sort();
            revision
        })
        .collect()
}

pub(super) async fn retainer_usage(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
) -> Result<Response, ApiError> {
    if lawyer.0.scope.is_some() {
        return Ok(axum::http::StatusCode::FORBIDDEN.into_response());
    }
    let db = &state.application_store;
    let projects = store::access::visible_projects_as_lawyer(db, lawyer.0.person_id, lawyer.0.role)
        .await
        .map_err(ApiError::Db)?
        .into_iter()
        .filter(|project| project.status == "open")
        .map(|project| (project.id, project))
        .collect::<BTreeMap<_, _>>();
    let mut library = Vec::new();
    for firm in projects
        .values()
        .filter_map(|project| project.firm_id)
        .collect::<BTreeSet<Uuid>>()
    {
        match store::firm_library::clauses_from_forgejo(db, firm).await {
            Ok(clauses) => library.extend(
                clauses
                    .into_iter()
                    .filter_map(|clause| clause.retainer.map(|revision| *revision)),
            ),
            Err(error) => tracing::warn!(%firm, %error, "retainer usage: Firm Library unreadable"),
        }
    }
    let ids: Vec<_> = projects.keys().copied().collect();
    let notations = if ids.is_empty() {
        Vec::new()
    } else {
        store::notations::list_by_projects(db, &ids)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?
    };
    let mut snapshots = BTreeMap::<Uuid, Option<rules::retainers::Pin>>::new();
    let mut unreadable_templates = 0;
    let mut pins = Vec::new();
    for notation in notations {
        if let std::collections::btree_map::Entry::Vacant(slot) =
            snapshots.entry(notation.template_id)
        {
            let template = store::templates::find_by_id(db, notation.template_id)
                .await
                .map_err(|error| ApiError::Db(error.to_string()))?;
            let body = match template {
                Some(template) => store::templates::body(db, &state.storage, &template)
                    .await
                    .map_err(|_| unreadable_templates += 1)
                    .ok(),
                None => None,
            };
            slot.insert(body.as_deref().and_then(rules::retainers::pinned));
        }
        let (Some(Some(pin)), Some(project)) = (
            snapshots.get(&notation.template_id),
            projects.get(&notation.project_id),
        ) else {
            continue;
        };
        pins.push((
            pin.clone(),
            ProjectPin {
                project: project.code.clone(),
                pin: pin.label(),
                notation: notation.id.to_string(),
            },
        ));
    }
    let usage = RetainerUsage {
        revisions: report(&library, pins),
        unreadable_templates,
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(usage)).into_response())
}

#[cfg(test)]
mod tests {
    use super::{report, ProjectPin};

    const LIBRARY: &str = r"
sample_divorce_retainer@1:
  effective: 2026-01-01
  flat_fee_usd: 1500
  installments: [{amount_usd: 1500, due: on signing}]
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded.
  body: 'The flat fee is {{flat_fee}}. {{refund}}'
sample_divorce_retainer@2:
  effective: 2026-06-01
  flat_fee_usd: 2500
  installments: [{amount_usd: 2500, due: on signing}]
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded.
  variants:
    negotiation:
      flat_fee_usd: 1
      installments: [{amount_usd: 1, due: on signing}]
  body: 'The flat fee is {{flat_fee}}. {{refund}}'
";

    fn pin(source: &str, project: &str) -> (rules::retainers::Pin, ProjectPin) {
        let pin = rules::retainers::Pin {
            source: source.into(),
            ..rules::retainers::Pin::default()
        };
        let label = pin.label();
        (
            pin,
            ProjectPin {
                project: project.into(),
                pin: label,
                notation: format!("{project}-notation"),
            },
        )
    }

    #[test]
    fn a_published_revision_leaves_the_signed_project_on_its_own_revision() {
        let second = rules::retainers::parse_library(LIBRARY).unwrap();
        let usage = report(
            &second,
            vec![pin("sample_divorce_retainer@2", "sample-matter")],
        );
        assert_eq!(usage.len(), 2);
        assert!(usage[1].current);
        assert_eq!(usage[1].variants, ["negotiation"]);
        assert_eq!(usage[1].flat_fee_usd, Some(2500));

        let third = rules::retainers::parse_library(&format!(
            "{LIBRARY}sample_divorce_retainer@3:\n  effective: 2027-01-01\n  flat_fee_usd: 3000\n  \
             installments: [{{amount_usd: 3000, due: on signing}}]\n  scope: An uncontested dissolution.\n  \
             refund: Any unearned part of the fee is refunded.\n  body: 'The flat fee is {{{{flat_fee}}}}. {{{{refund}}}}'\n"
        ))
        .unwrap();
        let usage = report(
            &third,
            vec![pin("sample_divorce_retainer@2", "sample-matter")],
        );
        let sources: Vec<_> = usage
            .iter()
            .map(|revision| revision.source.as_str())
            .collect();
        assert_eq!(
            sources,
            [
                "sample_divorce_retainer@1",
                "sample_divorce_retainer@2",
                "sample_divorce_retainer@3"
            ]
        );
        assert!(!usage[1].current && usage[2].current);
        assert_eq!(usage[1].projects[0].project, "sample-matter");
        assert!(usage[2].projects.is_empty());
    }

    #[test]
    fn a_pin_no_reachable_library_publishes_is_still_reported() {
        let usage = report(&[], vec![pin("sample_divorce_retainer@4", "sample-matter")]);
        assert_eq!(usage[0].source, "sample_divorce_retainer@4");
        assert_eq!(usage[0].effective, None);
    }

    #[test]
    fn a_pin_without_a_revision_is_skipped_and_projects_sort() {
        let usage = report(
            &[],
            vec![
                pin("unversioned-source", "later-matter"),
                pin("sample_divorce_retainer@4", "zeta-matter"),
                pin("sample_divorce_retainer@4", "alpha-matter"),
            ],
        );
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].source, "sample_divorce_retainer@4");
        let projects: Vec<_> = usage[0]
            .projects
            .iter()
            .map(|project| project.project.as_str())
            .collect();
        assert_eq!(projects, ["alpha-matter", "zeta-matter"]);
    }
}
