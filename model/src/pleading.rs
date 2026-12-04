//! Shared caption fields and final paper checks for Project pleadings.

use std::fmt::Write as _;
use word::matter::{Filing, Matter};

/// A notation's own caption fields, from its frontmatter.
#[must_use]
pub fn filing_from(contents: &str) -> Filing {
    let field = |key: &str| {
        rules::frontmatter::extract(contents)
            .and_then(|fm| rules::frontmatter::field(fm, key))
            .filter(|value| !value.is_empty())
    };
    Filing {
        short_caption: field("short_caption").as_deref() == Some("true"),
        caption_title: field("caption_title").unwrap_or_default(),
        footer_title: field("footer_title").unwrap_or_default(),
        hearing_date: field("hearing_date"),
        hearing_time: field("hearing_time"),
        reservation_id: field("reservation_id"),
        document_code: field("document_code"),
    }
}

#[derive(serde::Deserialize)]
struct Signatory {
    firm: String,
    name: String,
    signed_on: String,
    signature: Option<String>,
}

#[derive(serde::Deserialize)]
struct Stipulation {
    #[serde(default)]
    signatories: Vec<Signatory>,
    order: Option<String>,
}

/// Compose the optional signature columns and separate order for a Nevada
/// stipulation. An absent signature leaves a signing rule for counsel.
///
/// # Errors
/// Invalid signatory fields, dates, signatures, or unfinished order text.
pub fn compose_stipulation(draft: &str, body: String) -> Result<String, String> {
    let Some(frontmatter) = rules::frontmatter::extract(draft)
        .filter(|value| rules::frontmatter::is_nevada_stipulation(value))
    else {
        return Ok(body);
    };
    let filing: Stipulation = serde_yaml::from_str(frontmatter)
        .map_err(|error| format!("stipulation frontmatter: {error}"))?;
    let mut rendered = format!("{}\n\n{}", word::paper::STIPULATION, body.trim());
    if !filing.signatories.is_empty() {
        let (firms, details): (Vec<_>, Vec<_>) = filing
            .signatories
            .iter()
            .map(signatory_column)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .unzip();
        let columns = vec!["---"; firms.len()].join(" | ");
        let _ = write!(
            rendered,
            "\n\n| {} |\n| {columns} |\n| {} |",
            firms.join(" | "),
            details.join(" | ")
        );
    }
    if let Some(order) = filing.order {
        let order = order.trim();
        if order.is_empty() || !rules::final_document::scan(order).is_empty() {
            return Err("stipulation order must contain completed text".into());
        }
        let _ = write!(rendered, "\n\n{}\n\n{order}", word::paper::PROPOSED_ORDER);
    }
    Ok(rendered)
}

fn signatory_column(signatory: &Signatory) -> Result<(String, String), String> {
    let name = signatory.name.trim();
    let firm = signatory.firm.trim();
    if name.is_empty()
        || firm.is_empty()
        || name.contains(['\n', '\r'])
        || firm.contains(['\n', '\r'])
    {
        return Err("signatories each need a single-line name and firm".into());
    }
    let date = word::matter::date_line(&signatory.signed_on)
        .ok_or("signatories each need a signed_on calendar date")?;
    let signature = match signatory.signature.as_deref().map(str::trim) {
        Some(signature) if signature.strip_prefix("/s/ ") == Some(name) => {
            format!(
                "{}<br>{}",
                signature_text(signature),
                word::paper::SIGNER_BOX
            )
        }
        None => word::paper::SIGNER_BOX.into(),
        Some(_) => return Err("a signatory signature must match /s/ followed by its name".into()),
    };
    Ok((
        signature_text(firm),
        format!("{date}<br>{signature}<br>{}", signature_text(name)),
    ))
}

fn signature_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn require_assigned(matter: &Matter) -> Result<(), String> {
    let pending: Vec<_> = [
        ("matter.department", matter.department.as_str()),
        ("matter.judicial_officer", matter.judicial_officer.as_str()),
    ]
    .into_iter()
    .filter_map(|(field, value)| {
        value
            .trim()
            .eq_ignore_ascii_case(word::matter::PENDING)
            .then_some(field)
    })
    .collect();
    if pending.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "this pleading cannot be exported: {} pending; record the court's assignment or use --preview",
            pending.join(", ")
        ))
    }
}

#[must_use]
pub fn certificate(
    title: &str,
    matter: &Matter,
    records: &[crate::project_service::ServiceRecord],
) -> Option<String> {
    let served: Vec<word::service::Served> = records
        .iter()
        .map(|record| word::service::Served {
            recipient: record.recipient.clone(),
            counsel_for: record.counsel_for.clone(),
            method: record.method.certificate_phrase().to_string(),
            served_on: court_date(record.served_on),
            address: record.address.clone(),
        })
        .collect();
    let executed_on = records
        .iter()
        .map(|record| record.served_on)
        .max()
        .map(court_date)
        .unwrap_or_default();
    let declarant_name = records
        .first()
        .map(|record| record.declarant.clone())
        .unwrap_or_default();
    let executed_at = matter.counsel.address.last().cloned().unwrap_or_default();
    let declarant = word::service::Declarant {
        name: declarant_name,
        business_address: matter.counsel.address.join(", "),
        executed_on,
        executed_at,
    };
    word::service::compose(title, &served, &declarant)
}

/// `2026-03-05` as a court writes it: `March 5, 2026`.
fn court_date(date: chrono::NaiveDate) -> String {
    word::matter::display_date(&date.format("%Y-%m-%d").to_string()).unwrap_or_default()
}
