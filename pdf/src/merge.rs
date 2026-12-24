//! Compose one PDF's pages onto another's.
//!
//! The `AcroForm` packet path fills and flattens a government form whose
//! template body — the engagement terms and the signature blocks the
//! client signs — renders separately through Typst. The packet sent for
//! signature is the composition: the state's own form followed by the
//! rendered authorization. [`append_document`] deep-copies the
//! addendum's pages into the base document, remapping every reference,
//! so no object is shared between the two sources.

use std::collections::BTreeMap;

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::passage::{copy_object, inherited};
use crate::PdfError;

/// Append `addendum`'s pages after `base`'s, returning the combined PDF.
///
/// The base document's structure is untouched; addendum pages are
/// deep-copied (references remapped, inherited attributes materialised)
/// so the result renders identically to both sources rendered alone. A
/// pageless addendum returns the base unchanged.
///
/// # Errors
/// [`PdfError::Lopdf`] when either document fails to parse, a page
/// tree is malformed, or the result fails to serialise.
pub fn append_document(base: &[u8], addendum: &[u8]) -> Result<Vec<u8>, PdfError> {
    let mut doc = Document::load_mem(base)?;
    let src = Document::load_mem(addendum)?;

    let parent_pages = pages_node(&doc)?;
    let mut mapping: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();
    let mut appended: Vec<ObjectId> = Vec::new();
    for page_id in src.get_pages().values().copied() {
        appended.push(copy_page(
            &src,
            page_id,
            &mut doc,
            parent_pages,
            &mut mapping,
        )?);
    }
    if appended.is_empty() {
        return Ok(base.to_vec());
    }

    let pages_dict = doc.get_dictionary_mut(parent_pages)?;
    let count = pages_dict
        .get(b"Count")
        .and_then(Object::as_i64)
        .unwrap_or(0);
    let kids = pages_dict
        .get_mut(b"Kids")
        .and_then(Object::as_array_mut)
        .map_err(|e| PdfError::Lopdf(format!("page tree Kids: {e}")))?;
    let count = count.saturating_add_unsigned(appended.len() as u64);
    kids.extend(appended.into_iter().map(Object::Reference));
    pages_dict.set("Count", count);

    Ok(crate::saved(&mut doc)?)
}

/// The base document's root `/Pages` node, through trailer → catalog.
fn pages_node(doc: &Document) -> Result<ObjectId, PdfError> {
    let root = doc
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(|e| PdfError::Lopdf(format!("catalog: {e}")))?;
    let catalog = doc.get_dictionary(root)?;
    catalog
        .get(b"Pages")
        .and_then(Object::as_reference)
        .map_err(|e| PdfError::Lopdf(format!("page tree: {e}")))
}

/// Deep-copy one page of `src` into `out`, registering it under the
/// base page tree's `pages_id`. Copies every key the page carries
/// (references remapped through `mapping`), then materialises the
/// attributes it inherited from the source tree so the appended page
/// keeps the geometry and resources it rendered with.
pub(crate) fn copy_page(
    src: &Document,
    page_id: ObjectId,
    out: &mut Document,
    parent_pages: ObjectId,
    mapping: &mut BTreeMap<ObjectId, ObjectId>,
) -> Result<ObjectId, lopdf::Error> {
    let page_dict = src.get_dictionary(page_id)?;
    let media = inherited(src, page_dict, b"MediaBox");
    let resources = inherited(src, page_dict, b"Resources");
    let rotate = inherited(src, page_dict, b"Rotate");

    let mut new_page = Dictionary::new();
    for (key, value) in page_dict {
        if key.as_slice() == b"Parent" {
            continue;
        }
        new_page.set(key.clone(), copy_object(src, out, value, mapping));
    }
    if let Some(res) = resources {
        if !new_page.has(b"Resources") {
            new_page.set("Resources", copy_object(src, out, &res, mapping));
        }
    }
    if let Some(rot) = rotate {
        if !new_page.has(b"Rotate") {
            new_page.set("Rotate", rot);
        }
    }
    if let Some(media) = media {
        new_page.set("MediaBox", copy_object(src, out, &media, mapping));
    }
    new_page.set("Type", Object::Name(b"Page".to_vec()));
    new_page.set("Parent", Object::Reference(parent_pages));
    Ok(out.add_object(Object::Dictionary(new_page)))
}

#[cfg(test)]
mod tests {
    use super::append_document;
    use lopdf::{dictionary, Document, Object};

    /// A document whose pages inherit `extra` from the page-tree root.
    fn document(page_count: usize, extra: &lopdf::Dictionary) -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let kids: Vec<Object> = (0..page_count)
            .map(|_| {
                Object::Reference(doc.add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                }))
            })
            .collect();
        let mut pages = dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => i64::try_from(page_count).unwrap(),
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        };
        pages.extend(extra);
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        saved(&mut doc)
    }

    fn saved(doc: &mut Document) -> Vec<u8> {
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn inherited_resources_and_rotation_travel_with_the_appended_page() {
        let base = document(1, &lopdf::Dictionary::new());
        let addendum = document(
            1,
            &dictionary! {
                "Rotate" => 90,
                "Resources" => dictionary! { "ProcSet" => vec![Object::Name(b"PDF".to_vec())] },
            },
        );
        let combined = Document::load_mem(&append_document(&base, &addendum).unwrap()).unwrap();
        let pages = combined.get_pages();
        assert_eq!(pages.len(), 2);
        let appended = combined.get_dictionary(pages[&2]).unwrap();
        assert_eq!(appended.get(b"Rotate").unwrap().as_i64().unwrap(), 90);
        assert!(appended.get(b"Resources").is_ok());
        assert_eq!(
            appended.get(b"MediaBox").unwrap().as_array().unwrap().len(),
            4
        );
    }

    /// A page's own resources and rotation win over its tree's.
    #[test]
    fn an_appended_page_keeps_its_own_resources_and_rotation() {
        let base = document(1, &lopdf::Dictionary::new());
        let inherited = dictionary! {
            "Rotate" => 90,
            "Resources" => dictionary! { "ProcSet" => vec![Object::Name(b"PDF".to_vec())] },
        };
        let mut addendum = Document::load_mem(&document(1, &inherited)).unwrap();
        let page = addendum.get_pages()[&1];
        let page = addendum.get_dictionary_mut(page).unwrap();
        page.set("Rotate", 180);
        page.set("Resources", dictionary! { "Font" => dictionary! {} });
        let combined = append_document(&base, &saved(&mut addendum)).unwrap();
        let combined = Document::load_mem(&combined).unwrap();
        let appended = combined.get_dictionary(combined.get_pages()[&2]).unwrap();
        assert_eq!(appended.get(b"Rotate").unwrap().as_i64().unwrap(), 180);
        let own = appended.get(b"Resources").unwrap().as_dict().unwrap();
        assert!(own.has(b"Font") && !own.has(b"ProcSet"));
    }

    /// Nothing is appended to a base whose page tree cannot take a page.
    #[test]
    fn a_base_with_a_broken_page_tree_is_refused() {
        let addendum = document(1, &lopdf::Dictionary::new());
        let refused = |mut base: Document| {
            let error = super::pages_node(&base)
                .err()
                .or_else(|| append_document(&saved(&mut base), &addendum).err());
            assert!(matches!(error, Some(crate::PdfError::Lopdf(_))));
        };
        let whole = || Document::load_mem(&addendum).unwrap();
        let mut rootless = whole();
        rootless.trailer.remove(b"Root");
        refused(rootless);
        let mut dangling = whole();
        dangling.trailer.set("Root", (900, 0));
        refused(dangling);
        let treeless = |pages: Object| {
            let mut base = whole();
            let root = base.trailer.get(b"Root").unwrap().as_reference().unwrap();
            base.get_dictionary_mut(root).unwrap().set("Pages", pages);
            base
        };
        refused(treeless(Object::Null));
        refused(treeless(Object::Reference((900, 0))));
        let mut kidless = whole();
        let tree = super::pages_node(&kidless).unwrap();
        kidless.get_dictionary_mut(tree).unwrap().remove(b"Kids");
        refused(kidless);
    }

    #[test]
    fn a_pageless_addendum_returns_the_base_bytes() {
        let base = document(1, &lopdf::Dictionary::new());
        let empty = document(0, &lopdf::Dictionary::new());
        assert_eq!(append_document(&base, &empty).unwrap(), base);
        assert!(append_document(b"not a pdf", &base).is_err());
    }

    /// Appended pages need a catalog and a page tree to join.
    #[test]
    fn a_base_whose_catalog_is_missing_is_refused() {
        let addendum = document(1, &lopdf::Dictionary::new());
        for damage in ["Root", "Pages"] {
            let mut doc = Document::load_mem(&addendum).unwrap();
            let root = doc
                .trailer
                .get(b"Root")
                .and_then(Object::as_reference)
                .unwrap();
            if damage == "Root" {
                doc.objects.insert(root, Object::Integer(7));
            } else {
                doc.get_dictionary_mut(root).unwrap().set("Pages", (900, 0));
            }
            let mut base = Vec::new();
            doc.save_to(&mut base).unwrap();
            let error = append_document(&base, &addendum).unwrap_err();
            assert!(
                matches!(error, crate::PdfError::Lopdf(_)),
                "{damage}: {error}"
            );
        }
    }
}
