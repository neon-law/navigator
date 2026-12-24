//! Copy for estate planning.
use serde::{Deserialize, Serialize};

/// Vesta's one-page offer, authored in the brand's home catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EstateCopy {
    pub process_link: String,
    pub booking_label: String,
    pub plan_label: String,
    pub plan_description: String,
    pub features: Vec<String>,
    pub fee_note: String,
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
    pub closing_heading: String,
    pub closing_body: String,
}
