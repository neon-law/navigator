//! The Trademark Center input sheet: every field a lawyer enters in USPTO
//! Trademark Center for one [`TrademarkApplication`], screen by screen in
//! entry order, so the browser entry is copying rather than drafting.
//!
//! The sheet ends at the signature screen. Signing the verified statement,
//! paying, and submitting belong to the signatory and the lawyer.

use std::fmt::Write as _;

use chrono::NaiveDate;
use serde::Serialize;

use super::id_manual::IdMatchKind;
use super::{
    dollars, CheckReport, FeeQuote, FilingBasis, LicenseKind, MarkType, SpecimenKind,
    TrademarkApplication,
};

/// One Trademark Center screen, in the order the entry visits them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    Applicant,
    Mark,
    GoodsAndServices,
    Basis,
    AdditionalStatements,
    Fees,
    Signature,
}

impl Screen {
    /// Every screen, in entry order.
    pub const ALL: [Self; 7] = [
        Self::Applicant,
        Self::Mark,
        Self::GoodsAndServices,
        Self::Basis,
        Self::AdditionalStatements,
        Self::Fees,
        Self::Signature,
    ];

    /// The screen's heading on the sheet.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Applicant => "Applicant",
            Self::Mark => "Mark",
            Self::GoodsAndServices => "Goods and services",
            Self::Basis => "Filing basis and specimens",
            Self::AdditionalStatements => "Additional statements",
            Self::Fees => "Fees",
            Self::Signature => "Signature",
        }
    }
}

/// One field to enter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Field {
    pub screen: Screen,
    pub label: String,
    pub value: String,
}

/// The value a field shows when the application file does not hold it.
const FROM_ENTITY: &str = "(enter from the owner's Entity record)";

/// The instruction the signature screen carries.
pub const STOP: &str = "Stop here. The signatory signs the verified statement through Trademark \
                        Center's e-signature, and the lawyer pays and submits. Navigator never \
                        signs, pays, or submits.";

/// Trademark Center's date entry format.
fn date(day: Option<NaiveDate>) -> String {
    day.map_or_else(
        || "(missing)".into(),
        |day| day.format("%m/%d/%Y").to_string(),
    )
}

/// The fields gathered so far, in entry order.
#[derive(Default)]
struct Sheet(Vec<Field>);

impl Sheet {
    fn add(&mut self, screen: Screen, label: impl Into<String>, value: impl Into<String>) {
        self.0.push(Field {
            screen,
            label: label.into(),
            value: value.into(),
        });
    }

    fn applicant_and_mark(&mut self, application: &TrademarkApplication) {
        let owner = &application.owner;
        self.add(Screen::Applicant, "Owner name", owner.name.clone());
        self.add(
            Screen::Applicant,
            "Owner entity type",
            owner.entity_type.clone(),
        );
        self.add(
            Screen::Applicant,
            "State or country of organization",
            owner.jurisdiction.clone(),
        );
        self.add(Screen::Applicant, "Owner address and email", FROM_ENTITY);
        let mark_type = match application.mark.mark_type {
            MarkType::StandardCharacters => "Standard characters",
            MarkType::SpecialForm => "Special form (attach the drawing)",
        };
        self.add(Screen::Mark, "Mark type", mark_type);
        self.add(Screen::Mark, "Mark", application.mark.text.clone());
    }

    fn goods_and_services(&mut self, application: &TrademarkApplication, report: &CheckReport) {
        for (class, identification) in application.classes.iter().zip(&report.identifications) {
            let n = class.number;
            self.add(
                Screen::GoodsAndServices,
                format!("Class {n} identification"),
                class.identification.trim(),
            );
            let entry = match (identification.kind, identification.entry_id.as_deref()) {
                (IdMatchKind::Exact, Some(id)) => format!("{id} (as written)"),
                (IdMatchKind::FillIn, Some(id)) => format!("{id} (fill-in completed)"),
                _ => "Free-form wording (surcharge applies)".into(),
            };
            self.add(
                Screen::GoodsAndServices,
                format!("Class {n} ID Manual entry"),
                entry,
            );
        }
    }

    fn basis(&mut self, application: &TrademarkApplication) {
        for class in &application.classes {
            let n = class.number;
            let basis = match class.basis {
                FilingBasis::UseInCommerce => "Section 1(a), use in commerce",
                FilingBasis::IntentToUse => "Section 1(b), intent to use",
            };
            self.add(Screen::Basis, format!("Class {n} basis"), basis);
            if class.basis == FilingBasis::IntentToUse {
                continue;
            }
            self.add(
                Screen::Basis,
                format!("Class {n} date of first use anywhere"),
                date(class.first_use),
            );
            self.add(
                Screen::Basis,
                format!("Class {n} date of first use in commerce"),
                date(class.first_use_in_commerce),
            );
            for (index, specimen) in class.specimens.iter().enumerate() {
                let k = index + 1;
                self.add(
                    Screen::Basis,
                    format!("Class {n} specimen {k} file"),
                    specimen.path.trim(),
                );
                if specimen.kind != SpecimenKind::Physical {
                    self.add(
                        Screen::Basis,
                        format!("Class {n} specimen {k} URL"),
                        specimen.url.clone().unwrap_or_else(|| "(missing)".into()),
                    );
                    self.add(
                        Screen::Basis,
                        format!("Class {n} specimen {k} access date"),
                        date(specimen.accessed_on),
                    );
                }
            }
        }
    }

    fn statements_fees_and_signature(
        &mut self,
        application: &TrademarkApplication,
        quote: &FeeQuote,
    ) {
        let control = application.license.as_ref().map_or_else(
            || "None".to_string(),
            |license| {
                let kind = match license.kind {
                    LicenseKind::RelatedCompany => "Related-company use",
                    LicenseKind::WrittenLicense => "Use under a written license",
                };
                format!(
                    "{kind} (15 U.S.C. 1055); evidence {}",
                    license.pointer.trim()
                )
            },
        );
        self.add(
            Screen::AdditionalStatements,
            "Use by a related company",
            control,
        );
        for line in quote
            .lines
            .iter()
            .filter(|line| line.description != "Firm fee")
        {
            let class = line
                .class
                .map(|class| format!("Class {class} "))
                .unwrap_or_default();
            self.add(
                Screen::Fees,
                format!("{class}{}", line.description),
                dollars(line.cents),
            );
        }
        self.add(Screen::Fees, "USPTO total", dollars(quote.uspto_cents));
        let signatory = application.signer.as_ref().map_or_else(
            || "(record a `signer` before filing)".to_string(),
            |signer| format!("{}, {}", signer.name.trim(), signer.capacity.trim()),
        );
        self.add(Screen::Signature, "Signatory", signatory);
        self.add(Screen::Signature, "Stop", STOP);
    }
}

/// Every field of the sheet, in screen order.
#[must_use]
pub fn fields(
    application: &TrademarkApplication,
    report: &CheckReport,
    quote: &FeeQuote,
) -> Vec<Field> {
    let mut sheet = Sheet::default();
    sheet.applicant_and_mark(application);
    sheet.goods_and_services(application, report);
    sheet.basis(application);
    sheet.statements_fees_and_signature(application, quote);
    sheet.0
}

/// The sheet as Markdown: one numbered section per screen, one table row per
/// field.
#[must_use]
pub fn render(
    application: &TrademarkApplication,
    report: &CheckReport,
    quote: &FeeQuote,
) -> String {
    let fields = fields(application, report, quote);
    let mut out = format!(
        "# Trademark Center input sheet: {}\n",
        application.mark.text.trim()
    );
    for (index, screen) in Screen::ALL.iter().enumerate() {
        let _ = write!(
            out,
            "\n## {}. {}\n\n| Field | Value |\n| --- | --- |\n",
            index + 1,
            screen.title()
        );
        for field in fields.iter().filter(|field| field.screen == *screen) {
            let _ = writeln!(
                out,
                "| {} | {} |",
                field.label.replace('|', "\\|"),
                field.value.replace('|', "\\|")
            );
        }
    }
    out
}
