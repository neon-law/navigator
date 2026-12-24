//! Shared caption fields and final paper checks for Project pleadings.

use std::fmt::Write as _;
use word::matter::{Filing, Matter};

/// Emphasize exhibit citations in prose without changing code, links, or existing bold text.
#[must_use]
pub fn bold_exhibit_references(body: &str) -> String {
    let mut marked = String::with_capacity(body.len());
    let mut cursor = 0;
    for prose in word::paper::plain_prose_spans(body) {
        for cite in rules::court_paper::exhibit_cite_ranges(&body[prose.clone()]) {
            let start = prose.start + cite.start;
            let end = prose.start + cite.end;
            marked.push_str(&body[cursor..start]);
            marked.push_str("**");
            marked.push_str(&body[start..end]);
            marked.push_str("**");
            cursor = end;
        }
    }
    marked.push_str(&body[cursor..]);
    marked
}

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
        presentation_copy: field("presentation_copy").as_deref() == Some("true"),
    }
}

/// Words that may precede `ORDER` in an order's title: `[PROPOSED] AGREED
/// ORDER ...` is an order, `MOTION FOR ORDER ...` is not.
const ORDER_TITLE_PREFIXES: [&str; 8] = [
    "PROPOSED",
    "AGREED",
    "STIPULATED",
    "TEMPORARY",
    "AMENDED",
    "SUPPLEMENTAL",
    "FINAL",
    "EX",
];

fn is_order_title(title: &str) -> bool {
    title
        .to_ascii_uppercase()
        .replace(['[', ']'], " ")
        .split_whitespace()
        .find(|word| !ORDER_TITLE_PREFIXES.contains(word) && *word != "PARTE")
        == Some("ORDER")
}

/// Refuse a Clark County, Washington order whose labels break LCR 7(b)(2):
/// the copy filed with the Clerk says PROPOSED in its caption and footer,
/// and the presentation copy says it in neither.
///
/// # Errors
/// The labels the order is missing or must drop.
pub fn require_court_labels(matter: &Matter, filing: &Filing) -> Result<(), String> {
    if !word::matter::is_clark_county_washington(&matter.court)
        || !is_order_title(&filing.caption_title)
    {
        return Ok(());
    }
    let labeled = [
        ("caption_title", filing.caption_title.as_str()),
        ("footer_title", filing.footer_title.as_str()),
    ]
    .map(|(field, text)| (field, text.to_ascii_uppercase().contains("PROPOSED")));
    let wrong: Vec<_> = labeled
        .iter()
        .filter(|(_, has)| *has == filing.presentation_copy)
        .map(|(field, _)| *field)
        .collect();
    if wrong.is_empty() {
        Ok(())
    } else if filing.presentation_copy {
        Err(format!(
            "this order cannot be exported: a Clark County presentation copy carries no \"proposed\" in {} (LCR 7(b)(2)(B))",
            wrong.join(" or ")
        ))
    } else {
        Err(format!(
            "this order cannot be exported: Clark County files a proposed order with PROPOSED in its caption and footer; add it to {} (LCR 7(b)(2)(A)), or set presentation_copy: true for the judicial officer's copy",
            wrong.join(" and ")
        ))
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
            method: record.method.delivery_phrase().to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhibit_emphasis_preserves_markdown_and_follows_cite_grammar() {
        let body = "See Ex. A at 2–3 and Exhibits CD and F-2 to F-4.\n\n\
                    Keep **Exhibit B**, `Ex. C`, and [Ex. D](https://example.invalid).\n\n\
                    ```text\nEx. E\n```\n";
        assert_eq!(
            bold_exhibit_references(body),
            "See **Ex. A at 2–3** and **Exhibits CD and F-2 to F-4**.\n\n\
             Keep **Exhibit B**, `Ex. C`, and [Ex. D](https://example.invalid).\n\n\
             ```text\nEx. E\n```\n"
        );
    }

    fn clark() -> Matter {
        Matter {
            court: vec![
                "SUPERIOR COURT OF WASHINGTON".into(),
                "COUNTY OF CLARK".into(),
            ],
            ..Matter::default()
        }
    }

    fn order(caption_title: &str, footer_title: &str) -> Filing {
        Filing {
            caption_title: caption_title.into(),
            footer_title: footer_title.into(),
            ..Filing::default()
        }
    }

    /// LCR 7(b)(2)(A): the filed copy says PROPOSED in caption and footer.
    #[test]
    fn a_clark_county_proposed_order_is_labeled_in_caption_and_footer() {
        let labeled = order(
            "[PROPOSED] ORDER SHORTENING TIME",
            "PROPOSED ORDER SHORTENING TIME",
        );
        assert_eq!(require_court_labels(&clark(), &labeled), Ok(()));
        let unlabeled = order("ORDER SHORTENING TIME", "ORDER SHORTENING TIME");
        let refused = require_court_labels(&clark(), &unlabeled).unwrap_err();
        assert!(
            refused.contains("caption_title and footer_title"),
            "{refused}"
        );
        assert!(refused.contains("LCR 7(b)(2)(A)"), "{refused}");
        let footer_only = order("[PROPOSED] AGREED ORDER", "AGREED ORDER");
        let refused = require_court_labels(&clark(), &footer_only).unwrap_err();
        assert!(refused.contains("add it to footer_title"), "{refused}");
    }

    /// LCR 7(b)(2)(B): the judicial officer's copy says it in neither.
    #[test]
    fn a_clark_county_presentation_copy_drops_the_label() {
        let mut copy = order("ORDER SHORTENING TIME", "ORDER SHORTENING TIME");
        copy.presentation_copy = true;
        assert_eq!(require_court_labels(&clark(), &copy), Ok(()));
        copy.footer_title = "PROPOSED ORDER SHORTENING TIME".into();
        let refused = require_court_labels(&clark(), &copy).unwrap_err();
        assert!(refused.contains("in footer_title"), "{refused}");
        assert!(refused.contains("LCR 7(b)(2)(B)"), "{refused}");
    }

    /// A motion that asks for an order, or another court's order, is not
    /// held to Clark's labels.
    #[test]
    fn only_a_clark_county_order_carries_the_label_rule() {
        let motion = order("MOTION FOR ORDER SHORTENING TIME", "MOTION");
        assert_eq!(require_court_labels(&clark(), &motion), Ok(()));
        let other = Matter {
            court: vec!["SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE".into()],
            ..Matter::default()
        };
        let unlabeled = order("ORDER SHORTENING TIME", "ORDER SHORTENING TIME");
        assert_eq!(require_court_labels(&other, &unlabeled), Ok(()));
        assert!(is_order_title("Ex Parte Order Restraining"));
    }

    #[test]
    fn presentation_copy_is_read_from_frontmatter() {
        let source = "---\ncaption_title: ORDER\npresentation_copy: true\n---\nBody\n";
        assert!(filing_from(source).presentation_copy);
        assert!(!filing_from("---\ncaption_title: ORDER\n---\nBody\n").presentation_copy);
    }

    fn stipulation(fields: &str) -> Result<String, String> {
        let draft = format!("---\nkind: pleading\njurisdiction: NV\n{fields}---\nBody\n");
        compose_stipulation(&draft, "Body".into())
    }

    #[test]
    fn a_stipulation_closes_with_its_signatories_and_completed_order() {
        let rendered = stipulation(
            "signatories:\n  - {name: Sample Contact LLC, firm: Sample Firm, signed_on: 2030-01-02}\norder: IT IS SO ORDERED.\n",
        )
        .unwrap();
        assert!(rendered.contains("| Sample Firm"));
        assert!(rendered.contains(word::paper::SIGNER_BOX));
        assert!(rendered.ends_with("IT IS SO ORDERED."));
        let signed = stipulation(
            "signatories:\n  - {name: Sample Signer, firm: Sample Firm, signed_on: 2030-01-02, signature: /s/ Sample Signer}\n",
        )
        .unwrap();
        assert!(signed.contains(r"\/s\/ Sample Signer<br>"));
        let bare = stipulation("signatories: []\n").unwrap();
        assert!(bare.ends_with("Body") && !bare.contains(word::paper::PROPOSED_ORDER));
    }

    #[test]
    fn a_stipulation_refuses_a_blank_order_or_an_incomplete_signatory() {
        let refused = |fields: &str| stipulation(fields).unwrap_err();
        assert!(refused("order: ' '\n").contains("completed text"));
        assert!(refused("signatories: 7\n").contains("stipulation frontmatter"));
        let row = |rest: &str| format!("signatories:\n  - {{firm: Sample Firm, {rest}}}\n");
        assert!(refused(&row("name: ' ', signed_on: 2030-01-02")).contains("single-line name"));
        assert!(refused(&row(
            "name: sample signer, signed_on: 2030-01-02, signature: /s/ another signer"
        ))
        .contains("must match /s/"));
        assert!(refused(&row("name: sample signer, signed_on: soon")).contains("signed_on"));
    }

    #[test]
    fn a_draft_that_is_not_a_stipulation_keeps_its_body() {
        let body = "Sample motion body".to_string();
        assert_eq!(
            compose_stipulation("---\ntitle: Sample motion\n---\n", body.clone()),
            Ok(body)
        );
    }
}
