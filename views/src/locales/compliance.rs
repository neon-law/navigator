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

/// The card presenting the Firm's own practice as ongoing counsel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounselCopy {
    pub eyebrow: String,
    pub heading: String,
    pub body: String,
    pub cta_label: String,
}

/// Labels for the drawing of cloud setups feeding ongoing compliance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudCopy {
    pub alt: String,
    /// Each setup's name and the line under it, top to bottom.
    pub sources: [[String; 2]; 2],
    pub target: String,
    pub caption: String,
}

/// Copy for the compliance-readiness homepage.
///
/// [`Self::price`] is the only place the flat fee is written. It also closes
/// [`Self::auditor_note`] on the page.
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
    /// Who issues the report and the certificate, and that their fees are
    /// extra. The price closes it.
    pub auditor_note: String,
    pub fit: FitCheckCopy,
    pub testimonials_heading: String,
    /// Shown under the heading until a testimonial is published.
    pub testimonials_invitation: String,
    /// The long-term extension of the one-time project.
    pub counsel: CounselCopy,
    pub cloud: CloudCopy,
    pub closing_heading: String,
    pub closing_body: String,
}
