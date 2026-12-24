//! Copy for the flat-fee compliance-readiness home page.

use serde::{Deserialize, Serialize};

/// One fit-check question and its answers, best fit first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FitQuestionCopy {
    pub legend: String,
    pub options: Vec<String>,
    /// Whether the last answer alone rules out the flat fee.
    #[serde(default)]
    pub decisive: bool,
}

/// A fit-check result: the line announced, and the sentence under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FitResultCopy {
    pub title: String,
    pub body: String,
}

/// The fit check. Its answers stay in the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FitCheckCopy {
    pub heading: String,
    pub body: String,
    pub questions: Vec<FitQuestionCopy>,
    /// Shown before any answer.
    pub start: FitResultCopy,
    /// Shown while answers are missing. The count of them leads its title.
    pub remaining: FitResultCopy,
    pub good: FitResultCopy,
    pub possible: FitResultCopy,
    pub unlikely: FitResultCopy,
}

/// Copy for the compliance-readiness homepage.
///
/// [`Self::price`] is the only place the flat fee is written. It follows
/// [`Self::included_heading`] and [`Self::excluded_heading`] on the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComplianceCopy {
    pub price: String,
    pub fit_label: String,
    pub booking_label: String,
    pub hero_alt: String,
    /// The four framework labels drawn on the hero's boxes, top to bottom.
    pub hero_labels: [String; 4],
    pub frameworks_heading: String,
    pub frameworks: Vec<[String; 2]>,
    pub included_heading: String,
    pub included: Vec<String>,
    pub excluded_heading: String,
    pub excluded: Vec<String>,
    pub fit: FitCheckCopy,
    pub addons_heading: String,
    pub addons_note: String,
    pub addons: Vec<[String; 2]>,
    pub questions_heading: String,
    pub questions: Vec<[String; 2]>,
    pub closing_heading: String,
    pub closing_body: String,
    /// Who issues what, and who provides the service.
    pub notices: Vec<String>,
}
