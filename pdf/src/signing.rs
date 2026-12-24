//! Measure signer anchors and check fixed placements in a PDF.

use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::BTreeMap;

/// A fixed provider tab in points from the top left, on a one-based page.
pub struct FixedPlacement<'a> {
    pub label: &'a str,
    pub page: usize,
    pub x: u32,
    pub y: u32,
    pub width: Option<u32>,
}

/// Validate fixed placements against the exact PDF sent to the provider.
///
/// Require a zero-origin `MediaBox`, an identical or absent `CropBox`, zero
/// rotation, and one PDF point per user-space unit on each addressed page.
/// Check the tab origin and any explicit width against that page.
pub fn validate_fixed_placements<'a>(
    bytes: &[u8],
    placements: impl IntoIterator<Item = FixedPlacement<'a>>,
) -> Result<(), String> {
    let mut placements = placements.into_iter().peekable();
    if placements.peek().is_none() {
        return Ok(());
    }
    let document = Document::load_mem(bytes).map_err(|error| error.to_string())?;
    let pages = document.get_pages();
    let mut sizes = BTreeMap::new();
    for placement in placements {
        let page = u32::try_from(placement.page)
            .ok()
            .and_then(|number| pages.get(&number))
            .ok_or_else(|| format!("{}: outside page {}", placement.label, placement.page))?;
        let (width, height) = match sizes.entry(*page) {
            std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let size = fixed_page_size(&document, *page).ok_or_else(|| {
                    format!(
                        "{}: page {} needs an unrotated, uncropped PDF with standard point geometry",
                        placement.label, placement.page
                    )
                })?;
                *entry.insert(size)
            }
        };
        let x = f64::from(placement.x);
        let y = f64::from(placement.y);
        if x >= width || y >= height || x + f64::from(placement.width.unwrap_or(0)) > width {
            return Err(format!(
                "{}: outside page {}",
                placement.label, placement.page
            ));
        }
    }
    Ok(())
}

fn fixed_page_size(document: &Document, page: ObjectId) -> Option<(f64, f64)> {
    let page_dict = document.get_dictionary(page).ok()?;
    if page_dict.has(b"UserUnit")
        && !page_dict
            .get_deref(b"UserUnit", document)
            .ok()?
            .as_float_f64()
            .ok()?
            .total_cmp(&1.0)
            .is_eq()
    {
        return None;
    }
    let media = page_box(page_attribute(document, page_dict, b"MediaBox").ok()??)?;
    if let Some(crop) = page_attribute(document, page_dict, b"CropBox").ok()? {
        let crop = page_box(crop)?;
        if media
            .iter()
            .zip(crop)
            .any(|(media, crop)| !media.total_cmp(&crop).is_eq())
        {
            return None;
        }
    }
    let rotation = match page_attribute(document, page_dict, b"Rotate").ok()? {
        Some(value) => value.as_i64().ok()?,
        None => 0,
    };
    let [left, bottom, right, top] = media;
    (left.abs() <= f64::EPSILON
        && bottom.abs() <= f64::EPSILON
        && right > 0.0
        && top > 0.0
        && rotation.rem_euclid(360) == 0)
        .then_some((right, top))
}

fn page_box(value: &Object) -> Option<[f64; 4]> {
    let [left, bottom, right, top] = value.as_array().ok()?.as_slice() else {
        return None;
    };
    let bounds = [
        left.as_float_f64().ok()?,
        bottom.as_float_f64().ok()?,
        right.as_float_f64().ok()?,
        top.as_float_f64().ok()?,
    ];
    bounds
        .iter()
        .all(|coordinate| coordinate.is_finite())
        .then_some(bounds)
}

// Preserve the distinction between a missing optional inherited attribute
// and an unreadable PDF reference. Bound the walk even if parents form a cycle.
fn page_attribute<'a>(
    document: &'a Document,
    mut node: &'a Dictionary,
    key: &[u8],
) -> lopdf::Result<Option<&'a Object>> {
    let mut visited = std::collections::BTreeSet::new();
    loop {
        if node.has(key) {
            return node.get_deref(key, document).map(Some);
        }
        if !node.has(b"Parent") {
            return Ok(None);
        }
        let parent = node.get(b"Parent")?.as_reference()?;
        if !visited.insert(parent) {
            return Err(lopdf::Error::ReferenceCycle(parent));
        }
        node = document.get_dictionary(parent)?;
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_placements_refuse_inherited_crops_rotation_and_page_scaling() {
        let blank = crate::blank_acroform(&[]);
        let placement = |label, x| FixedPlacement {
            label,
            page: 1,
            x,
            y: 60,
            width: Some(100),
        };
        let check =
            |bytes: &[u8]| validate_fixed_placements(bytes, vec![placement("mailing_date", 40)]);
        assert!(check(&blank).is_ok());
        assert!(validate_fixed_placements(b"unread", vec![]).is_ok());
        let error = validate_fixed_placements(
            &blank,
            vec![placement("mailing_date", 40), placement("signature", 5_000)],
        )
        .unwrap_err();
        assert_eq!(error, "signature: outside page 1");
        for (key, value) in [
            (
                b"CropBox".as_slice(),
                Object::Array(vec![
                    Object::Integer(10),
                    Object::Integer(10),
                    Object::Integer(600),
                    Object::Integer(780),
                ]),
            ),
            (b"Rotate", Object::Integer(90)),
            (b"UserUnit", Object::Integer(2)),
        ] {
            let mut doc = Document::load_mem(&blank).unwrap();
            let page = doc.get_pages()[&1];
            let id = if key == b"UserUnit" {
                page
            } else {
                doc.get_dictionary(page)
                    .unwrap()
                    .get(b"Parent")
                    .unwrap()
                    .as_reference()
                    .unwrap()
            };
            doc.get_dictionary_mut(id).unwrap().set(key, value);
            let mut changed = Vec::new();
            doc.save_to(&mut changed).unwrap();
            assert!(check(&changed).unwrap_err().contains("page 1"));
        }
    }

    fn placement(label: &str, page: usize, x: u32, width: Option<u32>) -> FixedPlacement<'_> {
        FixedPlacement {
            label,
            page,
            x,
            y: 60,
            width,
        }
    }

    fn edited_page(edit: impl FnOnce(&mut Document, ObjectId)) -> Vec<u8> {
        let mut doc = Document::load_mem(&crate::blank_acroform(&[])).unwrap();
        let page = doc.get_pages()[&1];
        edit(&mut doc, page);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn fixed_placements_check_every_tab_against_its_own_page() {
        let blank = crate::blank_acroform(&[]);
        assert!(validate_fixed_placements(b"not a pdf", []).is_ok());
        assert!(validate_fixed_placements(b"not a pdf", [placement("date", 1, 40, None)]).is_err());
        let two = [
            placement("date", 1, 40, None),
            placement("name", 1, 80, Some(100)),
        ];
        assert!(validate_fixed_placements(&blank, two).is_ok());
        for (tab, refusal) in [
            (placement("wide", 1, 600, Some(100)), "wide: outside page 1"),
            (placement("far", 1, 612, None), "far: outside page 1"),
            (placement("absent", 2, 40, None), "absent: outside page 2"),
        ] {
            assert_eq!(
                validate_fixed_placements(&blank, [tab]).unwrap_err(),
                refusal
            );
        }
    }

    #[test]
    fn fixed_placements_accept_a_matching_crop_and_refuse_unreadable_geometry() {
        let media = || Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]);
        let check =
            |bytes: &[u8]| validate_fixed_placements(bytes, [placement("date", 1, 40, None)]);
        let same_crop = edited_page(|doc, page| {
            let page = doc.get_dictionary_mut(page).unwrap();
            page.set("CropBox", media());
            page.set("UserUnit", Object::Integer(1));
            page.set("Rotate", Object::Integer(360));
        });
        assert!(check(&same_crop).is_ok());
        let short_box = edited_page(|doc, page| {
            let short = Object::Array(vec![0.into(), 0.into(), 612.into()]);
            doc.get_dictionary_mut(page).unwrap().set("MediaBox", short);
        });
        assert!(check(&short_box)
            .unwrap_err()
            .contains("standard point geometry"));
        let shifted = edited_page(|doc, page| {
            let shifted = Object::Array(vec![10.into(), 0.into(), 612.into(), 792.into()]);
            doc.get_dictionary_mut(page)
                .unwrap()
                .set("MediaBox", shifted);
        });
        assert!(check(&shifted)
            .unwrap_err()
            .contains("standard point geometry"));
        let cyclic = edited_page(|doc, page| {
            let parent = doc
                .get_dictionary(page)
                .unwrap()
                .get(b"Parent")
                .unwrap()
                .clone();
            let parent = parent.as_reference().unwrap();
            doc.get_dictionary_mut(page).unwrap().remove(b"MediaBox");
            let pages = doc.get_dictionary_mut(parent).unwrap();
            pages.remove(b"MediaBox");
            pages.set("Parent", Object::Reference(parent));
        });
        assert!(check(&cyclic)
            .unwrap_err()
            .contains("standard point geometry"));
    }

    fn anchored(lines: &[(&str, i32, i32)]) -> Vec<u8> {
        crate::acroform::with_signing_lines(crate::blank_acroform(&[]), lines).unwrap()
    }

    #[test]
    fn measured_anchors_report_duplicates_and_gaps_per_signer_field() {
        let pdf = anchored(&[
            ("nlsig-client-signature-1", 80, 700),
            ("nlsig-client-signature-3", 80, 600),
            ("nlsig-client-signature-3", 80, 500),
            ("nlsig-client-date-1", 300, 700),
            ("nlsig-client-stamp-1", 300, 600),
            ("nlsig-client-date-0", 300, 500),
            ("nlsig-client-date-x", 300, 400),
            ("nlsig--date-2", 300, 300),
            ("nlsig-date-4", 300, 200),
        ]);
        let measured = measure(&pdf).unwrap();
        let mut anchors: Vec<_> = measured.fields.iter().map(|f| f.anchor.as_str()).collect();
        anchors.sort_unstable();
        assert_eq!(
            anchors,
            [
                "nlsig-client-date-1",
                "nlsig-client-signature-1",
                "nlsig-client-signature-3",
                "nlsig-client-signature-3"
            ]
        );
        assert_eq!(measured.duplicate_anchors, ["nlsig-client-signature-3"]);
        assert_eq!(measured.missing_anchors, ["nlsig-client-signature-2"]);
        let first = &measured.fields[0];
        assert_eq!(
            (first.role.as_str(), first.field.as_str()),
            ("client", "signature")
        );
        assert_eq!(first.page, 1);
        assert!(first.x >= 79.0 && first.x <= 81.0 && first.y < first.page_height);
    }

    #[test]
    fn measurement_refuses_pdfs_without_usable_anchors() {
        assert!(matches!(
            measure(b"not a pdf"),
            Err(PlacementError::Read(_))
        ));
        assert!(matches!(
            measure(&anchored(&[("nlsig-client-stamp-1", 80, 700)])),
            Err(PlacementError::NoAnchors)
        ));
        assert!(matches!(
            measure(&anchored(&[("nlsig-client-date-9000", 80, 700)])),
            Err(PlacementError::TooManyOrdinals)
        ));
        let mut doc = Document::load_mem(&anchored(&[("nlsig-client-date-1", 80, 700)])).unwrap();
        let fonts: Vec<_> = doc
            .objects
            .iter()
            .filter(|(_, object)| object.as_dict().is_ok_and(|d| d.has(b"Widths")))
            .map(|(id, _)| *id)
            .collect();
        for font in fonts {
            doc.get_dictionary_mut(font).unwrap().remove(b"Widths");
        }
        let mut unmeasured = Vec::new();
        doc.save_to(&mut unmeasured).unwrap();
        assert!(matches!(
            measure(&unmeasured),
            Err(PlacementError::Unmeasured(anchor)) if anchor == "nlsig-client-date-1"
        ));
    }

    #[test]
    fn no_placements_need_no_geometry_and_a_shared_page_is_measured_once() {
        assert_eq!(validate_fixed_placements(b"not a pdf", []), Ok(()));
        let blank = crate::blank_acroform(&[]);
        let near = placement("near", 1, 40, Some(100));
        let far = placement("far", 1, 5_000, None);
        let refused = validate_fixed_placements(&blank, [near, far]).unwrap_err();
        assert!(refused.contains("far: outside page 1"));
    }

    #[test]
    fn fixed_placements_on_one_page_share_its_size_and_none_need_no_pdf() {
        assert_eq!(validate_fixed_placements(b"not a pdf", []), Ok(()));
        assert!(validate_fixed_placements(b"not a pdf", [placement("a", 1, 40, None)]).is_err());
        let blank = crate::blank_acroform(&[]);
        let on_page = |x| {
            [
                placement("first", 1, 40, None),
                placement("second", 1, x, Some(10)),
            ]
        };
        assert_eq!(validate_fixed_placements(&blank, on_page(80)), Ok(()));
        assert!(validate_fixed_placements(&blank, on_page(5_000))
            .unwrap_err()
            .contains("second"));
    }
}
