//! CLI read of the lawyer workspace's coverage board.

use std::process::ExitCode;

use chrono::NaiveDate;
use clap::Args;
use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use model::hearing_coverage::{Board, API_PATH};
use uuid::Uuid;

#[derive(Args)]
pub struct CoverageArgs {
    /// First court-local day.
    #[arg(long)]
    from: Option<NaiveDate>,
    /// Last court-local day, inclusive.
    #[arg(long)]
    through: Option<NaiveDate>,
    /// Responsible or covering Person ID.
    #[arg(long)]
    lawyer: Option<Uuid>,
    /// Court jurisdiction.
    #[arg(long)]
    state: Option<String>,
    #[arg(long, value_parser = ["remote-approved", "remote-requested", "in-person", "unknown"])]
    mode: Option<String>,
    #[arg(long)]
    needs_coverage: bool,
    /// Output the board as JSON.
    #[arg(long)]
    json: bool,
}

pub(crate) async fn run(args: CoverageArgs, host: Option<&str>) -> anyhow::Result<ExitCode> {
    let (base, token) = crate::remote::resolve(host)?;
    let client = crate::remote::authenticated_client_builder(&base)?.build()?;
    let mut url = reqwest::Url::parse(&format!("{base}{API_PATH}"))?;
    {
        let mut query = url.query_pairs_mut();
        for (name, value) in [
            ("from", args.from.map(|date| date.to_string())),
            ("through", args.through.map(|date| date.to_string())),
            ("lawyer", args.lawyer.map(|id| id.to_string())),
            ("state", args.state),
            ("mode", args.mode.map(|mode| mode.replace('-', "_"))),
        ] {
            if let Some(value) = value {
                query.append_pair(name, &value);
            }
        }
        query.append_pair(
            "needs_coverage",
            if args.needs_coverage { "true" } else { "false" },
        );
    }
    let board: Board = super::deadline_brief::list(&client, url.to_string(), &token).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&board)?);
    } else {
        let mut table = Table::new();
        table
            .load_style(UTF8_FULL)
            .set_content_arrangement(ContentArrangement::Dynamic);
        table.set_header([
            "Court-local start",
            "Hearing",
            "Matter",
            "Court",
            "Judicial officer",
            "Mode",
            "Responsible lawyer",
            "Covering lawyer",
            "Coverage",
            "Readiness",
            "Flags",
        ]);
        for row in &board.rows {
            let start = row.starts_at.format("%Y-%m-%d %H:%M %:z");
            let zone = row.zone.as_deref().unwrap_or("");
            let mode = row.mode.label();
            let mode = row.travel_minutes.map_or_else(
                || mode.to_owned(),
                |minutes| format!("{mode} ({minutes} min travel)"),
            );
            table.add_row([
                format!("{start} {zone}"),
                row.title.clone(),
                row.project.clone(),
                row.court.as_deref().unwrap_or("Unverified").into(),
                row.judicial_officer
                    .as_deref()
                    .unwrap_or("Unverified")
                    .into(),
                mode,
                row.responsible_name
                    .as_deref()
                    .unwrap_or("Unassigned")
                    .into(),
                row.covering_name.as_deref().unwrap_or("—").into(),
                row.coverage_status().into(),
                row.readiness()
                    .into_iter()
                    .map(|(item, status)| format!("{item}: {status}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                row.flags
                    .iter()
                    .map(|flag| flag.label())
                    .collect::<Vec<_>>()
                    .join(", "),
            ]);
        }
        println!("{table}");
        println!("Google Calendar last synced at: {}", board.synced_label());
        if !board.unreadable_calendars.is_empty() {
            eprintln!(
                "Unreadable Project Calendars: {}",
                board.unreadable_calendars.join(", ")
            );
        }
    }
    Ok(crate::commands::passed(
        board.unreadable_calendars.is_empty(),
    ))
}
