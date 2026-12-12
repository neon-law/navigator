//! Measure numbered signer anchors from a rendered PDF.

use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum PlacementError {
    #[error(transparent)]
    Read(#[from] crate::PassageError),
    #[error("could not measure signing anchor {0}")]
    Unmeasured(String),
    #[error("the rendered PDF has no signing anchors")]
    NoAnchors,
    #[error("signing anchor ordinals exceed the rendered field count")]
    TooManyOrdinals,
}

#[derive(Serialize)]
pub struct MeasuredPlacements {
    pub fields: Vec<SignaturePlacement>,
    pub duplicate_anchors: Vec<String>,
    pub missing_anchors: Vec<String>,
}

#[derive(Serialize)]
pub struct SignaturePlacement {
    pub role: String,
    pub field: String,
    pub anchor: String,
    pub page: usize,
    pub page_width: f64,
    pub page_height: f64,
    pub x: f64,
    pub y: f64,
}

/// Coordinates are PDF points from the top left, with one-based page numbers.
///
/// # Errors
/// Returns an error if the PDF or anchor geometry cannot be read.
pub fn measure(bytes: &[u8]) -> Result<MeasuredPlacements, PlacementError> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut fields = Vec::new();
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    let mut ordinals = BTreeMap::<(String, String), BTreeSet<usize>>::new();
    for token in crate::tokens(bytes, "nlsig-")? {
        let Some(anchor) = token.text.strip_prefix("nlsig-") else {
            continue;
        };
        let mut parts = anchor.rsplitn(3, '-');
        let (Some(ordinal), Some(field), Some(role)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(ordinal) = ordinal.parse::<usize>() else {
            continue;
        };
        if !word::paper::SIGNING_FIELDS.contains(&field) || role.is_empty() || ordinal == 0 {
            continue;
        }
        let rect = token
            .rect
            .ok_or_else(|| PlacementError::Unmeasured(token.text.clone()))?;
        if !seen.insert(token.text.clone()) {
            duplicates.insert(token.text.clone());
        }
        ordinals
            .entry((role.to_owned(), field.to_owned()))
            .or_default()
            .insert(ordinal);
        fields.push(SignaturePlacement {
            role: role.to_owned(),
            field: field.to_owned(),
            anchor: token.text,
            page: token.page_index + 1,
            page_width: token.page_width,
            page_height: token.page_height,
            x: rect.x,
            y: rect.y,
        });
    }
    if fields.is_empty() {
        return Err(PlacementError::NoAnchors);
    }
    let mut missing_anchors = Vec::new();
    for ((role, field), ordinals) in ordinals {
        let (mut previous, mut current) = (0, 0);
        for ordinal in ordinals {
            current += 1;
            if ordinal > previous + 1 {
                // A malformed PDF must not expand a large suffix into an unbounded report.
                if ordinal - current > fields.len() {
                    return Err(PlacementError::TooManyOrdinals);
                }
                for missing in previous + 1..ordinal {
                    missing_anchors.push(word::paper::signature_anchor(&role, &field, missing));
                }
            }
            previous = ordinal;
        }
    }
    Ok(MeasuredPlacements {
        fields,
        duplicate_anchors: duplicates.into_iter().collect(),
        missing_anchors,
    })
}
