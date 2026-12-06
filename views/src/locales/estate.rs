//! Copy for estate planning.
use serde::{Deserialize, Serialize};

/// Vesta's one-page offer, authored in the brand's home catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EstateCopy {
    pub process_link: String,
    pub plan_label: String,
    pub plan_description: String,
    pub features: Vec<String>,
    pub fee_note: String,
    pub nevada_label: String,
    pub nevada_heading: String,
    pub nevada_body: String,
    pub nevada_points: Vec<[String; 2]>,
    pub nevada_note: String,
    pub nevada_details_label: String,
    pub video_updates_label: String,
    pub video_updates_body: String,
    pub video_updates_blog_label: String,
    pub testimonials_label: String,
    pub video_label: String,
    pub video_src: String,
    pub astrology_label: String,
    pub astrology_heading: String,
    pub astrology_body: String,
    pub astrology_chart_link: String,
    pub cosmos_label: String,
    pub cosmos_note: String,
    pub aster_name: String,
    pub aster_description: String,
    pub cosmos_themes: Vec<[String; 4]>,
    pub process_label: String,
    pub process_heading: String,
    pub steps: Vec<[String; 2]>,
    pub record_label: String,
    pub record_unit: String,
    pub record_status: String,
    pub record_heading: String,
    pub record_body: String,
    pub record_note: String,
    pub closing_heading: String,
    pub closing_body: String,
    /// Sibling practices this home points a reader to, such as
    /// DeleteYourData.com.
    #[serde(default)]
    pub sibling_practices: Vec<super::SiblingPracticeCopy>,
}
