//! The `DeleteYourData` pointer to Signals, authored in the brand home catalog.
use serde::{Deserialize, Serialize};

/// Copy for the page that sends a `DeleteYourData` reader to Signals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyCopy {
    pub eyebrow: String,
}
