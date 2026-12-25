//! The Firm's confirmed, unbilled Project Costs, limited to the viewer's matters.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmExpenses {
    unavailable: bool,
    matters: Vec<MatterExpenses>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MatterExpenses {
    code: String,
    name: String,
    groups: Vec<ExpenseGroup>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ExpenseGroup {
    category: String,
    currency: String,
    total: String,
    costs: Vec<ExpenseLine>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ExpenseLine {
    id: Uuid,
    #[serde(default)]
    cents: i128,
    date: String,
    description: String,
    amount: String,
    receipt_id: Option<Uuid>,
}

#[component]
pub fn UnbilledExpenses(view: FirmExpenses) -> Element {
    rsx! {
        section { id: "firm-unbilled-expenses", class: "nav-section",
            h2 { "Unbilled expenses" }
            if view.unavailable {
                p { "Unbilled expenses are unavailable." }
            } else if view.matters.is_empty() {
                p { "No confirmed, unbilled expenses on your matters." }
            } else {
                for matter in &view.matters {
                    article { key: "{matter.code}",
                        h3 { a { class: "nav-link", href: "/app/projects/{matter.code}/billing", "{matter.name}" } }
                        div { class: "nav-table-wrap",
                            table { class: "nav-table", aria_label: "Unbilled expenses for {matter.name}",
                                thead { tr {
                                    th { scope: "col", "Category" }
                                    th { scope: "col", "Date" }
                                    th { scope: "col", "Expense" }
                                    th { scope: "col", "Amount" }
                                    th { scope: "col", "Receipt" }
                                } }
                                for group in &matter.groups {
                                    tbody { key: "{group.category}-{group.currency}",
                                        for cost in &group.costs {
                                            tr { key: "{cost.id}",
                                                td { "{group.category}" }
                                                td { "{cost.date}" }
                                                th { scope: "row", "{cost.description}" }
                                                td { "{cost.amount}" }
                                                td {
                                                    if let Some(id) = cost.receipt_id {
                                                        a { class: "nav-link", href: "/app/projects/{matter.code}/documents/{id}",
                                                            aria_label: "View receipt for {cost.description}", "View receipt" }
                                                    } else {
                                                        "Receipt missing"
                                                    }
                                                }
                                            }
                                        }
                                        tr {
                                            th { scope: "row", colspan: "3", "{group.category} total" }
                                            td { "{group.total}" }
                                            td {}
                                        }
                                    }
                                }
                                tbody {
                                    for (currency, total) in matter_totals(&matter.groups) {
                                        tr { key: "total-{currency}",
                                            th { scope: "row", colspan: "3", b { "Unbilled total" } }
                                            td { b { "{total}" } }
                                            td {}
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
}

/// A matter's unbilled total per currency, summed from its category groups' line amounts.
fn matter_totals(groups: &[ExpenseGroup]) -> Vec<(String, String)> {
    let mut totals = std::collections::BTreeMap::<String, i128>::new();
    for group in groups {
        *totals.entry(group.currency.clone()).or_default() +=
            group.costs.iter().map(|cost| cost.cents).sum::<i128>();
    }
    totals
        .into_iter()
        .map(|(currency, cents)| {
            let total = format_expense(cents, &currency);
            (currency, total)
        })
        .collect()
}

pub(crate) fn format_expense(cents: i128, currency: &str) -> String {
    if let ("USD", Ok(cents)) = (currency, i64::try_from(cents)) {
        return crate::portal_project_detail::format_usd(cents);
    }
    format!("{currency} {}.{:02}", cents / 100, cents % 100)
}

#[cfg(feature = "server")]
pub(crate) async fn load(
    application_store: &store::application_store::ApplicationStore,
    person_id: Option<Uuid>,
    role: store::persons::Role,
    firm_id: Uuid,
) -> FirmExpenses {
    let result = load_scoped(application_store, person_id, role, firm_id).await;
    match result {
        Ok(matters) => FirmExpenses {
            unavailable: false,
            matters,
        },
        Err(_) => FirmExpenses {
            unavailable: true,
            ..FirmExpenses::default()
        },
    }
}

#[cfg(feature = "server")]
async fn load_scoped(
    application_store: &store::application_store::ApplicationStore,
    person_id: Option<Uuid>,
    role: store::persons::Role,
    firm_id: Uuid,
) -> Result<Vec<MatterExpenses>, String> {
    use std::collections::HashMap;
    let mut projects =
        store::access::visible_projects_as_lawyer(application_store, person_id, role).await?;
    projects.retain(|project| project.firm_id == Some(firm_id));
    projects.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    if projects.is_empty() {
        return Ok(Vec::new());
    }
    let project_ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(|error| error.to_string())?;
    let rows = store::project_costs::for_expense_review(&pg, &project_ids, true)
        .await
        .map_err(|error| error.to_string())?;
    let mut by_project = HashMap::<_, Vec<_>>::new();
    for row in rows {
        by_project.entry(row.project_id).or_default().push(row);
    }
    Ok(projects
        .into_iter()
        .filter_map(|project| {
            let rows = by_project.remove(&project.id)?;
            Some(MatterExpenses {
                code: project.code,
                name: project.name,
                groups: group_expenses(rows),
            })
        })
        .collect())
}

#[cfg(feature = "server")]
fn group_expenses(rows: Vec<store::project_costs::ExpenseReviewRow>) -> Vec<ExpenseGroup> {
    use std::collections::BTreeMap;
    let mut groups = BTreeMap::<_, (i128, Vec<_>)>::new();
    for row in rows {
        let amount = format_expense(i128::from(row.amount_cents), &row.currency);
        let (sum, costs) = groups
            .entry((row.category.label(), row.currency))
            .or_default();
        *sum += i128::from(row.amount_cents);
        costs.push(ExpenseLine {
            id: row.id,
            cents: i128::from(row.amount_cents),
            date: row.occurred_on.to_string(),
            description: row.description,
            amount,
            receipt_id: row.receipt_id,
        });
    }
    groups
        .into_iter()
        .map(|((category, currency), (sum, costs))| ExpenseGroup {
            total: format_expense(sum, &currency),
            category: category.into(),
            currency,
            costs,
        })
        .collect()
}

#[cfg(all(feature = "server", test))]
mod tests {
    use super::*;
    use store::documents::ExpenseCategory;
    use store::project_costs::ExpenseReviewRow;

    #[test]
    fn expense_schedule_totals_by_category_and_currency_and_links_only_existing_receipts() {
        let receipt = Uuid::new_v4();
        let rows = [
            (ExpenseCategory::CourtFilingFee, "USD", 1200, Some(receipt)),
            (ExpenseCategory::CourtFilingFee, "USD", 150, None),
            (ExpenseCategory::CourtFilingFee, "CAD", 2100, None),
            (ExpenseCategory::Transcript, "USD", 900, None),
        ]
        .into_iter()
        .map(
            |(category, currency, amount_cents, receipt_id)| ExpenseReviewRow {
                id: Uuid::new_v4(),
                project_id: Uuid::nil(),
                occurred_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
                payee: "Synthetic vendor".into(),
                description: "Synthetic expense".into(),
                amount_cents,
                currency: currency.into(),
                amount_status: "confirmed".into(),
                unmatched: false,
                billing_status: "unbilled".into(),
                category,
                receipt_id,
            },
        )
        .collect();
        let groups = group_expenses(rows);
        assert_eq!(
            groups
                .iter()
                .map(|group| group.total.as_str())
                .collect::<Vec<_>>(),
            ["CAD 21.00", "$13.50", "$9.00"]
        );
        let view = FirmExpenses {
            matters: vec![MatterExpenses {
                code: "synthetic-expenses".into(),
                name: "Synthetic expenses".into(),
                groups,
            }],
            unavailable: false,
        };
        let mut dom = VirtualDom::new_with_props(UnbilledExpenses, UnbilledExpensesProps { view });
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains("/app/projects/synthetic-expenses/billing"));
        assert!(html.contains(&format!(
            "/app/projects/synthetic-expenses/documents/{receipt}"
        )));
        assert_eq!(html.matches("/documents/").count(), 1);
        assert!(html.contains("Receipt missing"));
        assert!(html.contains("Court filing fee total"));
        assert!(group_expenses(Vec::new()).is_empty());
        assert_eq!(format_expense(-250, "CAD"), "CAD -2.-50");
        let oversized = i128::from(i64::MAX) + 1;
        assert_eq!(
            format_expense(oversized, "USD"),
            format!("USD {}.{:02}", oversized / 100, oversized % 100)
        );
        assert_eq!(format_expense(0, "USD"), "$0.00");
    }

    fn render(view: FirmExpenses) -> String {
        let mut dom = VirtualDom::new_with_props(UnbilledExpenses, UnbilledExpensesProps { view });
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn unbilled_expenses_name_an_empty_schedule_and_an_unavailable_read() {
        let empty = render(FirmExpenses::default());
        assert!(empty.contains("No confirmed, unbilled expenses on your matters."));
        assert!(!empty.contains("Receipt missing"));
        let unavailable = render(FirmExpenses {
            unavailable: true,
            ..FirmExpenses::default()
        });
        assert!(unavailable.contains("Unbilled expenses are unavailable."));
    }

    #[tokio::test]
    async fn a_lawyers_schedule_is_empty_until_a_confirmed_charge_posts() {
        use store::persons::Role;
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let hidden = load(&db, Some(lawyer_id), Role::Client, firm_id).await;
            assert!(!hidden.unavailable);
            assert!(hidden.matters.is_empty());
            let project = seed_project_on_firm(&db, Some(firm_id), "Expense matter").await;
            store::projects::designate_dri(
                &db,
                project.id,
                lawyer_id,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let visible = load(&db, Some(lawyer_id), Role::Admin, firm_id).await;
            assert!(!visible.unavailable);
            assert!(visible.matters.is_empty());
            let missing = load(&db, None, Role::Admin, firm_id).await;
            assert!(!missing.unavailable);
            assert!(missing.matters.is_empty());

            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            let expense = store::project_costs::HandExpense {
                key: Uuid::now_v7(),
                occurred_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
                payee: "Example County Clerk",
                category: ExpenseCategory::CourtFilingFee,
                description: "Synthetic filing fee",
                amount_cents: 27_000,
                filename: "receipt.pdf",
                content_type: "application/pdf",
                bytes: b"%PDF-1.4 synthetic receipt",
            };
            store::project_costs::create_hand_entered(
                &db, &storage, &pg, project.id, lawyer_id, &expense,
            )
            .await
            .unwrap();
            let charged = load(&db, Some(lawyer_id), Role::Admin, firm_id).await;
            assert_eq!(charged.matters.len(), 1);
            assert_eq!(charged.matters[0].code, project.code);
            assert_eq!(charged.matters[0].groups[0].total, "$270.00");
            assert!(charged.matters[0].groups[0].costs[0].receipt_id.is_some());

            let second = seed_project_on_firm(&db, Some(firm_id), "Another expense matter").await;
            store::projects::designate_dri(
                &db,
                second.id,
                lawyer_id,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            store::project_costs::create_hand_entered(
                &db,
                &storage,
                &pg,
                second.id,
                lawyer_id,
                &store::project_costs::HandExpense {
                    key: Uuid::now_v7(),
                    ..expense
                },
            )
            .await
            .unwrap();
            let both = load(&db, Some(lawyer_id), Role::Admin, firm_id).await;
            let names: Vec<_> = both.matters.iter().map(|m| m.name.as_str()).collect();
            assert_eq!(names, ["Another expense matter", "Expense matter"]);

            store::test_support::hide_table(&pg, "project_costs").await;
            let refused = load(&db, Some(lawyer_id), Role::Admin, firm_id).await;
            store::test_support::restore_table(&pg, "project_costs").await;
            assert!(refused.unavailable && refused.matters.is_empty());
            let unconfigured = async {
                load(&db, Some(lawyer_id), Role::Admin, firm_id)
                    .await
                    .unavailable
            };
            assert!(
                store::faulty_postgres::refused_while_unconfigured(&pg, Box::pin(unconfigured))
                    .await
            );
        })
        .await;
    }
}
