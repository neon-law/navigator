//! What a Legal Plan matter shows on every tab: whose plan it is, how to reach the plan, and what the plan has been
//! billed and has paid. The Communications tab adds the matter's dated history with the plan.
//!
//! Firm-side only: [`plan_firm`] admits a participant on the Firm's side who may read its directory. An amount the
//! records cannot settle reads [`NOT_RECORDED`], never zero and never an estimate.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::lawyer_project_communications::CommunicationRow;

#[cfg(any(feature = "server", test))]
const NOT_RECORDED: &str = "Not recorded";

/// The plan's identity and money on one matter, server-formatted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanHeader {
    pub name: String,
    pub case_number: Option<String>,
    /// The site path of the Firm's logo for this plan.
    pub logo: Option<String>,
    pub portal: Option<String>,
    /// A `mailto:` link to the plan with this case in the subject.
    pub draft: Option<String>,
    /// The address the Firm writes from on every plan matter.
    pub firm_email: Option<String>,
    pub billing: PlanBilling,
}

/// One figure in the billing strip.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanFigure {
    pub label: String,
    pub value: String,
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanBilling {
    pub figures: Vec<PlanFigure>,
    /// How much of an hourly or dollar cap is used, at most 100.
    pub used_percent: Option<i64>,
    /// What the lawyer must act on: the next filing date, then any missing terms.
    pub notices: Vec<String>,
}

/// One dated exchange with the plan: a claim event, or a filed email.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLogRow {
    /// ISO `yyyy-mm-dd`.
    pub date: String,
    pub to_plan: bool,
    pub what: String,
    pub detail: String,
    /// The filed email, which opens in the tab's reading dialog.
    pub message: Option<CommunicationRow>,
}

/// The Firm whose Legal Plan records this viewer may read on `project`.
#[cfg(feature = "server")]
pub(crate) async fn plan_firm(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    viewer: store::access::MatterViewer,
    role: store::persons::Role,
    person: Option<uuid::Uuid>,
) -> Result<Option<uuid::Uuid>, ServerFnError> {
    let Some(firm) = project.firm_id.filter(|_| viewer.is_firm_side()) else {
        return Ok(None);
    };
    let allowed = store::firm_capability::FirmCapability::ViewDirectory
        .resolve(application_store, role, person, firm)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?
        .is_allowed();
    Ok(allowed.then_some(firm))
}

/// The header for a matter with a linked plan, and the plan's own record for [`log`].
#[cfg(feature = "server")]
pub(crate) async fn read(
    pg: &store::postgres::PostgresDb,
    firm: uuid::Uuid,
    project: &store::projects::Project,
) -> Result<Option<(PlanHeader, store::legal_plans::LegalPlan)>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use store::{legal_plans, plan_billable, plan_claims};

    let Some(plan_id) = project.legal_plan_id else {
        return Ok(None);
    };
    let Some(plan) = legal_plans::find(pg, firm, plan_id)
        .await
        .map_err(server_error)?
    else {
        return Ok(None);
    };
    let terms = legal_plans::project_benefit_terms(pg, firm, project.id)
        .await
        .map_err(server_error)?;
    let report = plan_billable::read(pg, firm, &[project.id])
        .await
        .map_err(server_error)?;
    let mut connection = pg.pool().acquire().await.map_err(server_error)?;
    let next_filing = plan_claims::for_matter_billing(&mut connection, project, firm)
        .await
        .map_err(server_error)?
        .into_iter()
        .filter_map(|claim| claim.billing.filing?.due_on)
        .min();
    let billing = report
        .plans
        .into_values()
        .flat_map(|plan| plan.matters)
        .next()
        .map(|matter| plan_billing(&matter, terms.as_ref(), next_filing))
        .unwrap_or_default();
    let header = PlanHeader {
        name: plan.name.clone(),
        case_number: project.plan_case_number.clone(),
        logo: plan
            .logo_object_key
            .as_ref()
            .map(|key| format!("/assets/{key}")),
        portal: plan
            .portal
            .clone()
            .filter(|portal| portal.starts_with("https://")),
        draft: plan
            .email()
            .and_then(|email| draft_href(&email, project.plan_case_number.as_deref())),
        firm_email: legal_plans::contact_email(pg, firm)
            .await
            .map_err(server_error)?,
        billing,
    };
    Ok(Some((header, plan)))
}

/// The matter's history with the plan, newest first: claim events, and the filed email the plan sent or received.
#[cfg(feature = "server")]
pub(crate) async fn log(
    pg: &store::postgres::PostgresDb,
    plan: &store::legal_plans::LegalPlan,
    project: uuid::Uuid,
    correspondence: &[CommunicationRow],
) -> Result<Vec<PlanLogRow>, ServerFnError> {
    let exchanges = store::plan_claims::exchanges(pg, project, plan.firm_id)
        .await
        .map_err(crate::lawyer_project_detail::server_error)?;
    Ok(log_rows(exchanges, plan, correspondence))
}

#[cfg(any(feature = "server", test))]
fn log_rows(
    exchanges: Vec<store::plan_claims::PlanExchange>,
    plan: &store::legal_plans::LegalPlan,
    correspondence: &[CommunicationRow],
) -> Vec<PlanLogRow> {
    use crate::portal_project_detail::format_usd;
    let claims = exchanges.into_iter().map(|exchange| PlanLogRow {
        date: exchange.occurred_on.to_string(),
        to_plan: exchange.to_plan,
        what: exchange.what.to_owned(),
        detail: std::iter::once(exchange.benefit)
            .chain(exchange.cents.map(format_usd))
            .chain(exchange.reference.map(|number| format!("ref {number}")))
            .collect::<Vec<_>>()
            .join(" · "),
        message: None,
    });
    let mail = correspondence
        .iter()
        .filter(|row| row.channel.starts_with("email_"))
        .filter(|row| {
            row.counterparty
                .as_deref()
                .is_some_and(|counterparty| plan.wrote(counterparty))
        })
        .map(|row| {
            let to_plan = row.channel == "email_outbound";
            PlanLogRow {
                date: row.occurred_at.chars().take(10).collect(),
                to_plan,
                what: if to_plan {
                    "Email sent"
                } else {
                    "Email received"
                }
                .to_owned(),
                detail: row.subject.clone().unwrap_or_else(|| "No subject".into()),
                message: Some(row.clone()),
            }
        });
    let mut rows: Vec<PlanLogRow> = claims.chain(mail).collect();
    rows.sort_by(|a, b| b.date.cmp(&a.date));
    rows
}

#[cfg(any(feature = "server", test))]
fn hours(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// The strip's figures, from the same assessment the Firm's plan billable report prints.
#[cfg(any(feature = "server", test))]
fn plan_billing(
    matter: &store::plan_billable::MatterBillable,
    terms: Option<&store::legal_plans::PlanBenefitTerms>,
    next_filing: Option<chrono::NaiveDate>,
) -> PlanBilling {
    use crate::portal_project_detail::format_usd;
    use store::legal_plans::PlanCapShape;

    let money = |cents: Option<i64>| cents.map_or_else(|| NOT_RECORDED.to_owned(), format_usd);
    let hourly = |rate: i32| format!("{} an hour", format_usd(i64::from(rate)));
    let logged = matter.attorney_minutes + matter.paralegal_minutes;
    let total = matter
        .claimed_cents
        .zip(matter.plan_cents)
        .map(|(filed, unfiled)| filed + unfiled);
    let cap_cents = terms.and_then(|terms| match terms.cap_shape {
        PlanCapShape::HourlyCap => store::legal_plans::verified_hourly_ceiling(terms),
        PlanCapShape::DollarCap | PlanCapShape::FlatFee => terms.cap_cents.map(i64::from),
        PlanCapShape::ContestedUncontested | PlanCapShape::ConsultOnly => None,
    });
    let rate = terms.and_then(|terms| terms.plan_rate_cents_per_hour);
    let cap_note = terms.map_or_else(
        || "No benefit terms on this matter".to_owned(),
        |terms| match terms.cap_shape {
            PlanCapShape::HourlyCap => [
                terms.cap_minutes.map(|minutes| hours(i64::from(minutes))),
                rate.map(|rate| format!("at {}", hourly(rate))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
            PlanCapShape::DollarCap => {
                rate.map_or_else(String::new, |rate| format!("At {}", hourly(rate)))
            }
            PlanCapShape::FlatFee => "Flat fee".to_owned(),
            PlanCapShape::ContestedUncontested => {
                "Contested or uncontested is undecided".to_owned()
            }
            PlanCapShape::ConsultOnly => "Consultation only".to_owned(),
        },
    );
    let used_percent = terms.and_then(|terms| {
        let (used, cap) = match terms.cap_shape {
            PlanCapShape::HourlyCap => (logged, i64::from(terms.cap_minutes?)),
            PlanCapShape::DollarCap => (total?, i64::from(terms.cap_cents?)),
            _ => return None,
        };
        (cap > 0).then(|| (used.saturating_mul(100) / cap).clamp(0, 100))
    });
    let member_rate = terms.and_then(|terms| terms.member_rate_cents_per_hour);
    let figure = |label: &str, value: String, note: String| PlanFigure {
        label: label.to_owned(),
        value,
        note,
    };
    let mut notices: Vec<String> = next_filing
        .map(|due| format!("Next claim due {}", due.format("%b %-d, %Y")))
        .into_iter()
        .collect();
    if !matter.missing_terms.is_empty() {
        notices.push(format!("Missing: {}", matter.missing_terms.join(", ")));
    }
    PlanBilling {
        figures: vec![
            figure("Plan pays up to", money(cap_cents), cap_note),
            figure(
                "Worked, unfiled",
                money(matter.plan_cents),
                format!("{} logged", hours(logged)),
            ),
            figure(
                "Filed with plan",
                money(matter.claimed_cents),
                String::new(),
            ),
            figure(
                "Received",
                format_usd(matter.paid_cents),
                total.map_or_else(
                    || "Total billing not recorded".to_owned(),
                    |total| format!("of {} total billing", format_usd(total)),
                ),
            ),
            figure(
                "Member rate past the cap",
                match member_rate {
                    None => NOT_RECORDED.to_owned(),
                    Some(0) => "Nothing".to_owned(),
                    Some(rate) => hourly(rate),
                },
                matter
                    .member_cents
                    .filter(|cents| *cents > 0)
                    .map(|cents| format!("{} so far", format_usd(cents)))
                    .unwrap_or_default(),
            ),
        ],
        used_percent,
        notices,
    }
}

/// The plan's logo or name, its case number, both addresses and its portal, then the billing strip.
pub fn plan_header(plan: &PlanHeader) -> Element {
    let billing = &plan.billing;
    rsx! {
        section { class: "plan-head", "aria-label": "Legal Plan",
            div { class: "plan-chip",
                if let Some(logo) = &plan.logo {
                    img { class: "plan-logo", src: "{logo}", alt: "{plan.name}" }
                } else {
                    b { "{plan.name}" }
                }
                if let Some(case) = &plan.case_number { span { "Case " span { class: "code", "{case}" } } }
                if let Some(email) = &plan.firm_email { span { "Write from " b { "{email}" } } }
                if let Some(portal) = &plan.portal {
                    a { class: "nav-link", href: "{portal}", target: "_blank", rel: "noreferrer", "Open plan portal" }
                }
            }
            div { class: "plan-figures",
                for figure in &billing.figures {
                    div { class: "plan-figure",
                        span { class: "label", "{figure.label}" }
                        span { class: "v", "{figure.value}" }
                        if !figure.note.is_empty() { span { class: "s", "{figure.note}" } }
                    }
                }
            }
            if let Some(used) = billing.used_percent {
                div { class: "plan-used",
                    progress { max: "100", value: "{used}", "aria-label": "Benefit used" }
                    span { class: "small muted", "{used}% of the benefit used" }
                }
            }
            for notice in &billing.notices { p { class: "plan-notice", "{notice}" } }
        }
    }
}

#[cfg(any(feature = "server", test))]
fn draft_href(email: &str, case_number: Option<&str>) -> Option<String> {
    let mut link = url::Url::parse(&format!("mailto:{email}")).ok()?;
    if let Some(case) = case_number {
        let subject = url::form_urlencoded::byte_serialize(format!("Case {case}").as_bytes())
            .collect::<String>()
            .replace('+', "%20");
        link.set_query(Some(&format!("subject={subject}")));
    }
    Some(link.into())
}

/// The matter's dated history with its plan, above the Communications feed.
pub fn plan_log(plan: &PlanHeader, rows: &[PlanLogRow]) -> Element {
    rsx! {
        section { class: "card plan-log", "aria-label": "With {plan.name}",
            div { class: "filters",
                h2 { class: "grow", "With {plan.name}" }
                if let Some(email) = &plan.firm_email {
                    span { class: "small muted", "Choose {email} as the sender" }
                }
                if let Some(href) = &plan.draft {
                    a { class: "btn", href: "{href}", "Draft to {plan.name}" }
                }
            }
            if rows.is_empty() {
                div { class: "empty", "Nothing filed with the plan yet. Filed email and claims appear here." }
            } else {
                table { class: "table", "aria-label": "Plan history",
                    thead { tr {
                        th { scope: "col", "Date" }
                        th { scope: "col", "Direction" }
                        th { scope: "col", "What" }
                        th { scope: "col", "Detail" }
                    } }
                    tbody {
                        for row in rows {
                            tr {
                                td { time { datetime: "{row.date}", "{row.date}" } }
                                td { if row.to_plan { "To plan" } else { "From plan" } }
                                td { "{row.what}" }
                                td {
                                    if let Some(message) = &row.message {
                                        button { class: "nav-row-open", r#type: "button", "command": "show-modal",
                                            "commandfor": "communication-{message.id}", "aria-haspopup": "dialog",
                                            "{row.detail}"
                                        }
                                    } else {
                                        "{row.detail}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::legal_plans::{LegalPlan, PlanBenefitTerms, PlanCapShape};
    use store::plan_billable::{BillableStatus, MatterBillable};
    use store::plan_claims::PlanExchange;

    fn terms(cap_shape: PlanCapShape) -> PlanBenefitTerms {
        PlanBenefitTerms {
            cap_shape,
            cap_cents: Some(200_000),
            cap_minutes: Some(600),
            contested_cap_cents: None,
            plan_rate_cents_per_hour: Some(7_000),
            paralegal_rate_cents_per_hour: None,
            member_rate_cents_per_hour: Some(18_750),
        }
    }

    fn matter() -> MatterBillable {
        MatterBillable {
            project: "sample".into(),
            plan_case_number: Some("sample-case".into()),
            attorney_minutes: 630,
            paralegal_minutes: 45,
            plan_cents: Some(40_000),
            member_cents: Some(23_437),
            expenses_cents: Some(0),
            claimed_cents: Some(30_000),
            paid_cents: 10_000,
            status: BillableStatus::ReadyToClaim,
            missing_terms: Vec::new(),
        }
    }

    fn values(billing: &PlanBilling) -> Vec<(&str, &str)> {
        billing
            .figures
            .iter()
            .map(|figure| (figure.value.as_str(), figure.note.as_str()))
            .collect()
    }

    fn header(billing: PlanBilling) -> PlanHeader {
        PlanHeader {
            name: "Example Plan".into(),
            case_number: Some("sample case".into()),
            logo: Some("/assets/brand/plans/example.svg".into()),
            portal: Some("https://plan.example/portal".into()),
            draft: draft_href("support@plan.example", Some("sample case")),
            firm_email: Some("contact@firm.example".into()),
            billing,
        }
    }

    #[test]
    fn an_hourly_benefit_shows_its_ceiling_use_and_total_billing() {
        let due = chrono::NaiveDate::from_ymd_opt(2027, 1, 4);
        let billing = plan_billing(&matter(), Some(&terms(PlanCapShape::HourlyCap)), due);
        assert_eq!(
            values(&billing),
            [
                ("$700.00", "10 h at $70.00 an hour"),
                ("$400.00", "11 h 15 min logged"),
                ("$300.00", ""),
                ("$100.00", "of $700.00 total billing"),
                ("$187.50 an hour", "$234.37 so far"),
            ]
        );
        assert_eq!(billing.used_percent, Some(100));
        assert_eq!(billing.notices, ["Next claim due Jan 4, 2027"]);
    }

    #[test]
    fn each_benefit_shape_reads_in_its_own_words() {
        let read = |terms: PlanBenefitTerms| {
            let billing = plan_billing(&matter(), Some(&terms), None);
            let cap = &billing.figures[0];
            (cap.value.clone(), cap.note.clone(), billing.used_percent)
        };
        let row = |value: &str, note: &str, used| (value.to_owned(), note.to_owned(), used);
        assert_eq!(
            read(terms(PlanCapShape::DollarCap)),
            row("$2,000.00", "At $70.00 an hour", Some(35))
        );
        assert_eq!(
            read(PlanBenefitTerms {
                plan_rate_cents_per_hour: None,
                ..terms(PlanCapShape::DollarCap)
            }),
            row("$2,000.00", "", Some(35))
        );
        assert_eq!(
            read(terms(PlanCapShape::FlatFee)),
            row("$2,000.00", "Flat fee", None)
        );
        assert_eq!(
            read(terms(PlanCapShape::ContestedUncontested)),
            row(NOT_RECORDED, "Contested or uncontested is undecided", None)
        );
        assert_eq!(
            read(terms(PlanCapShape::ConsultOnly)),
            row(NOT_RECORDED, "Consultation only", None)
        );
    }

    #[test]
    fn an_unsettled_amount_is_named_missing_and_never_zero() {
        let unknown = MatterBillable {
            attorney_minutes: 45,
            paralegal_minutes: 0,
            plan_cents: None,
            member_cents: None,
            claimed_cents: None,
            paid_cents: 0,
            missing_terms: vec!["cap", "plan rate"],
            ..matter()
        };
        let billing = plan_billing(&unknown, None, None);
        assert_eq!(
            values(&billing),
            [
                (NOT_RECORDED, "No benefit terms on this matter"),
                (NOT_RECORDED, "45 min logged"),
                (NOT_RECORDED, ""),
                ("$0.00", "Total billing not recorded"),
                (NOT_RECORDED, ""),
            ]
        );
        assert_eq!(billing.used_percent, None);
        assert_eq!(billing.notices, ["Missing: cap, plan rate"]);
        let free = PlanBenefitTerms {
            member_rate_cents_per_hour: Some(0),
            ..terms(PlanCapShape::DollarCap)
        };
        let billing = plan_billing(&unknown, Some(&free), None);
        assert_eq!(billing.figures[4].value, "Nothing");
    }

    #[test]
    fn the_header_shows_the_logo_or_the_name() {
        let billing = plan_billing(&matter(), Some(&terms(PlanCapShape::HourlyCap)), None);
        let mut plan = header(billing);
        let html = dioxus_ssr::render_element(plan_header(&plan));
        for part in [
            r#"src="/assets/brand/plans/example.svg""#,
            r#"alt="Example Plan""#,
            "sample case",
            "contact@firm.example",
            r#"href="https://plan.example/portal""#,
            "Plan pays up to",
            "of $700.00 total billing",
            "100% of the benefit used",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
        plan.logo = None;
        let html = dioxus_ssr::render_element(plan_header(&plan));
        assert!(html.contains("<b>Example Plan</b>") && !html.contains("<img"));
    }

    #[test]
    fn the_log_joins_claims_and_plan_email_newest_first() {
        let plan = LegalPlan {
            id: uuid::Uuid::nil(),
            firm_id: uuid::Uuid::nil(),
            name: "Example Plan".into(),
            contact: Some("support@plan.example".into()),
            portal: None,
            acceptance_sla_hours: None,
            turnaround_sla_days: None,
            reporting_requirements: None,
            inserted_at: chrono::Utc::now(),
            claim_filing: None,
            logo_object_key: None,
        };
        let mail =
            |id: &str, channel: &str, from: Option<&str>, subject: Option<&str>, at: &str| {
                CommunicationRow {
                    id: id.into(),
                    channel: channel.into(),
                    counterparty: from.map(Into::into),
                    subject: subject.map(Into::into),
                    occurred_at: at.into(),
                    ..CommunicationRow::default()
                }
            };
        let rows = log_rows(
            vec![PlanExchange {
                occurred_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
                to_plan: true,
                what: "Claim filed",
                benefit: "SAMPLE".into(),
                cents: Some(30_000),
                reference: Some("R-1".into()),
            }],
            &plan,
            &[
                mail(
                    "a",
                    "email_inbound",
                    Some("desk@plan.example"),
                    None,
                    "2026-12-01T09:00:00Z",
                ),
                mail(
                    "b",
                    "email_outbound",
                    Some("support@plan.example"),
                    Some("Hours"),
                    "2026-12-03T09:00:00Z",
                ),
                mail(
                    "c",
                    "email_inbound",
                    Some("member@example.com"),
                    Some("Hi"),
                    "2026-12-04T09:00:00Z",
                ),
                mail(
                    "d",
                    "email_inbound",
                    None,
                    Some("Unknown"),
                    "2026-12-04T09:00:00Z",
                ),
                mail(
                    "e",
                    "call",
                    Some("support@plan.example"),
                    None,
                    "2026-12-04T09:00:00Z",
                ),
            ],
        );
        let read: Vec<_> = rows
            .iter()
            .map(|row| (row.what.as_str(), row.to_plan, row.detail.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("Email sent", true, "Hours"),
                ("Claim filed", true, "SAMPLE · $300.00 · ref R-1"),
                ("Email received", false, "No subject"),
            ]
        );
        let html = dioxus_ssr::render_element(plan_log(&header(PlanBilling::default()), &rows));
        for part in [
            "With Example Plan",
            r#"href="mailto:support@plan.example?subject=Case%20sample%20case""#,
            "Choose contact@firm.example as the sender",
            r#"commandfor="communication-b""#,
            "From plan",
        ] {
            assert!(html.contains(part), "missing {part}");
        }
    }

    #[test]
    fn an_empty_log_says_so_and_a_plan_without_an_address_offers_no_draft() {
        let html = dioxus_ssr::render_element(plan_log(&PlanHeader::default(), &[]));
        assert!(html.contains("Nothing filed with the plan yet"));
        assert!(!html.contains("mailto:"));
        assert_eq!(
            draft_href("support@plan.example", None).as_deref(),
            Some("mailto:support@plan.example")
        );
    }

    #[tokio::test]
    async fn only_the_firm_side_of_a_matter_reads_the_header_of_its_own_firm_s_plan() {
        use store::access::MatterViewer;
        use store::persons::Role;

        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "sample").await;
            let mut project = store::test_support::seed_project(&db, "Sample matter").await;
            project.firm_id = Some(firm);
            let viewer = async |project: &store::projects::Project, viewer| {
                plan_firm(&db, project, viewer, Role::Owner, None)
                    .await
                    .unwrap()
            };
            assert_eq!(viewer(&project, MatterViewer::Lawyer).await, Some(firm));
            assert_eq!(viewer(&project, MatterViewer::Client).await, None);

            assert!(read(&pg, firm, &project).await.unwrap().is_none());
            let plan = store::legal_plans::create(
                &pg,
                firm,
                &store::legal_plans::NewLegalPlan {
                    name: "Example Plan".into(),
                    contact: Some("support@plan.example".into()),
                    portal: Some("https://plan.example".into()),
                    acceptance_sla_hours: None,
                    turnaround_sla_days: None,
                    reporting_requirements: None,
                },
            )
            .await
            .unwrap();
            project.legal_plan_id = Some(plan.id);
            let (header, _) = read(&pg, firm, &project).await.unwrap().unwrap();
            assert_eq!(header.name, "Example Plan");
            assert_eq!(header.portal.as_deref(), Some("https://plan.example"));
            let elsewhere = read(&pg, uuid::Uuid::now_v7(), &project).await.unwrap();
            assert!(elsewhere.is_none());
        })
        .await;
    }
}
