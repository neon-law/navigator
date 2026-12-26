//! The matter's engagement and offboarding letters, previewed in place on the
//! lawyer's project page.
//!
//! The engagement letter always has a card. The offboarding letter has one
//! once the matter is closed or a letter is filed. Each card draws the newest
//! filed PDF through the vendored PDF.js viewer, and, when the Firm signs
//! through `DocuSign`, the envelope that letter went out in beneath it.
//!
//! The viewer reads only a fingerprinted, time-bound link
//! ([`crate::document_link::DocumentLinkSigner`]). Without a signer there is
//! no preview, never a bare download path.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One filed letter the card previews.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiledLetter {
    pub filename: String,
    /// The document's own page.
    pub document_href: String,
    /// The signed, expiring download link PDF.js reads; `None` for a file
    /// that is not a PDF or when no link could be signed.
    pub viewer_src: Option<String>,
}

/// The `DocuSign` envelope a letter went out in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LetterEnvelope {
    pub id: String,
    pub status: String,
    /// The envelope's page in `DocuSign`.
    pub href: String,
    pub signers: Vec<String>,
}

/// One letter card.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LetterPreview {
    pub heading: String,
    pub filed: Option<FiledLetter>,
    /// The Firm signs through `DocuSign`, so the card reports the envelope.
    pub docusign: bool,
    pub envelope: Option<LetterEnvelope>,
}

/// What the loader knows about each letter's signing, keyed for matching.
#[cfg(feature = "server")]
pub struct SigningFacts<'a> {
    /// The latest `DocuSign` envelope id of each Onboarding run, by Notation.
    pub run_envelopes: &'a std::collections::HashMap<uuid::Uuid, String>,
    /// The provider's own reads of the matter's envelopes.
    pub envelopes: &'a [store::project_envelopes::ExternalEnvelope],
}

/// The cards for a matter: the engagement letter always, the offboarding
/// letter when the matter is closed or one is filed. `signed_link` returns the
/// fingerprinted download link for an asset, or `None` without a signer.
#[cfg(feature = "server")]
#[must_use]
pub fn letters(
    code: &str,
    assets: &[store::assets::Asset],
    runs: &[crate::sections::engagement::OnboardingRun],
    signing: &SigningFacts<'_>,
    docusign: bool,
    closed: bool,
    signed_link: impl Fn(&store::assets::Asset) -> Option<String>,
) -> Vec<LetterPreview> {
    let newest = |keep: &dyn Fn(&store::assets::Asset) -> bool| {
        assets
            .iter()
            .filter(|asset| keep(asset))
            .max_by_key(|asset| {
                (
                    crate::project_document_detail::is_pdf_candidate(
                        &asset.content_type,
                        asset.filename.as_deref(),
                    ),
                    asset.inserted_at,
                )
            })
    };
    let engagement = newest(&|asset| {
        crate::sections::engagement::filing_run(asset, runs).is_some()
            || store::projects::template_opens_a_matter(asset.kind.as_deref())
    });
    let offboarding =
        newest(&|asset| store::projects::template_closes_a_matter(asset.kind.as_deref()));
    let card = |heading: &str, asset: Option<&store::assets::Asset>| LetterPreview {
        heading: heading.to_string(),
        filed: asset.map(|asset| FiledLetter {
            filename: asset
                .filename
                .clone()
                .unwrap_or_else(|| heading.to_string()),
            document_href: format!("/app/projects/{code}/documents/{}", asset.id),
            viewer_src: crate::project_document_detail::is_pdf_candidate(
                &asset.content_type,
                asset.filename.as_deref(),
            )
            .then(|| signed_link(asset))
            .flatten(),
        }),
        docusign,
        envelope: asset
            .filter(|_| docusign)
            .and_then(|asset| envelope_for(asset, runs, signing)),
    };
    let mut cards = vec![card("Engagement letter", engagement)];
    if closed || offboarding.is_some() {
        cards.push(card("Offboarding letter", offboarding));
    }
    cards
}

/// The envelope a filed letter went out in: the one `DocuSign` filed it from,
/// else the latest envelope of the Onboarding run whose PDF it is.
#[cfg(feature = "server")]
fn envelope_for(
    asset: &store::assets::Asset,
    runs: &[crate::sections::engagement::OnboardingRun],
    signing: &SigningFacts<'_>,
) -> Option<LetterEnvelope> {
    let id = asset
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("docusign_envelope_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            let run = crate::sections::engagement::filing_run(asset, runs)?;
            signing.run_envelopes.get(&run.notation_id).cloned()
        })?;
    let observed = signing
        .envelopes
        .iter()
        .find(|envelope| envelope.envelope_id.to_string() == id);
    Some(LetterEnvelope {
        href: store::signatures::SignatureProvider::DocuSign.deep_link(&id),
        status: observed.map_or_else(|| "sent".to_string(), |e| e.status.clone()),
        signers: observed
            .map(|envelope| {
                envelope
                    .signers
                    .iter()
                    .map(|s| format!("{} ({})", s.name, s.status))
                    .collect()
            })
            .unwrap_or_default(),
        id,
    })
}

/// The letter cards, each a PDF.js preview with its `DocuSign` envelope.
#[component]
pub fn LifecycleLetters(letters: Vec<LetterPreview>) -> Element {
    rsx! {
        for letter in letters.iter() {
            section { class: "card matter-letter", key: "{letter.heading}",
                div { class: "card-head", h2 { "{letter.heading}" } }
                match letter.filed.as_ref() {
                    None => rsx! { p { class: "nav-muted", "No {letter.heading.to_lowercase()} is on file yet." } },
                    Some(filed) => rsx! {
                        p { a { class: "nav-link", href: "{filed.document_href}", "{filed.filename}" } }
                        if let Some(src) = filed.viewer_src.as_deref() {
                            {crate::project_document_detail::pdf_mount(src, &filed.filename)}
                        } else {
                            p { class: "nav-muted", "No preview: open the document to read it." }
                        }
                    },
                }
                if letter.docusign && letter.filed.is_some() {
                    div { class: "matter-letter__esign",
                        strong { "DocuSign" }
                        match letter.envelope.as_ref() {
                            None => rsx! { p { class: "nav-muted", "No DocuSign envelope is recorded for this letter." } },
                            Some(envelope) => rsx! {
                                p {
                                    a { class: "nav-link", href: "{envelope.href}", code { "{envelope.id}" } }
                                    " "
                                    span { class: "status-chip", "{envelope.status}" }
                                }
                                for signer in envelope.signers.iter() {
                                    p { "{signer}" }
                                }
                            },
                        }
                    }
                }
            }
        }
        if letters.iter().any(|l| l.filed.as_ref().is_some_and(|f| f.viewer_src.is_some())) {
            document::Script { src: crate::project_document_detail::PDF_VIEWER_SCRIPT_HREF, defer: true }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FiledLetter, LetterEnvelope, LetterPreview, LifecycleLetters};
    use dioxus::prelude::*;

    fn render(letters: Vec<LetterPreview>) -> String {
        let mut dom = VirtualDom::new_with_props(
            |props: Vec<LetterPreview>| rsx! { LifecycleLetters { letters: props } },
            letters,
        );
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn filed(src: Option<&str>) -> FiledLetter {
        FiledLetter {
            filename: "engagement-letter.pdf".into(),
            document_href: "/app/projects/X/documents/Y".into(),
            viewer_src: src.map(str::to_string),
        }
    }

    #[test]
    fn a_filed_pdf_mounts_pdfjs_on_its_signed_link_with_the_envelope_beneath() {
        let html = render(vec![LetterPreview {
            heading: "Engagement letter".into(),
            filed: Some(filed(Some(
                "/app/projects/X/documents/Y/download?fp=f&expires=1&sig=s",
            ))),
            docusign: true,
            envelope: Some(LetterEnvelope {
                id: "env-1".into(),
                status: "completed".into(),
                href: "https://app.docusign.com/documents/details/env-1".into(),
                signers: vec!["Pat Client (completed)".into()],
            }),
        }]);
        assert!(
            html.contains(r#"data-pdf-src="/app/projects/X/documents/Y/download?fp=f&#38;expires=1&#38;sig=s""#),
            "{html}"
        );
        assert!(
            html.contains("app.docusign.com/documents/details/env-1"),
            "{html}"
        );
        assert!(html.contains(">completed<"), "{html}");
        assert!(html.contains("Pat Client (completed)"), "{html}");
    }

    #[test]
    fn no_signed_link_means_no_viewer_and_no_docusign_firm_means_no_envelope_block() {
        let html = render(vec![LetterPreview {
            heading: "Engagement letter".into(),
            filed: Some(filed(None)),
            docusign: false,
            envelope: None,
        }]);
        assert!(!html.contains("data-pdf-src"), "{html}");
        assert!(!html.contains("DocuSign"), "{html}");
        assert!(html.contains("No preview"), "{html}");
    }

    #[test]
    fn an_unfiled_letter_says_so() {
        let html = render(vec![LetterPreview {
            heading: "Offboarding letter".into(),
            filed: None,
            docusign: true,
            envelope: None,
        }]);
        assert!(
            html.contains("No offboarding letter is on file yet."),
            "{html}"
        );
        assert!(!html.contains("DocuSign"), "{html}");
    }

    #[cfg(feature = "server")]
    mod server {
        use crate::sections::engagement::tests::server::asset;
        use std::collections::HashMap;

        fn cards(
            assets: &[store::assets::Asset],
            docusign: bool,
            closed: bool,
        ) -> Vec<super::LetterPreview> {
            let run_envelopes = HashMap::new();
            let facts = super::super::SigningFacts {
                run_envelopes: &run_envelopes,
                envelopes: &[],
            };
            super::super::letters("X", assets, &[], &facts, docusign, closed, |a| {
                Some(format!(
                    "signed:{}",
                    a.filename.as_deref().unwrap_or_default()
                ))
            })
        }

        #[test]
        fn engagement_is_always_carded_and_offboarding_only_once_it_applies() {
            let open = cards(&[], true, false);
            assert_eq!(open.len(), 1);
            assert_eq!(open[0].heading, "Engagement letter");
            assert!(open[0].filed.is_none());
            assert_eq!(cards(&[], true, true).len(), 2);
            let mut unnamed = asset("letter.pdf", "onboarding", "internal", 1);
            unnamed.filename = None;
            let filed = cards(&[unnamed], true, false);
            assert_eq!(
                filed[0].filed.as_ref().unwrap().filename,
                "Engagement letter"
            );
            let filed = cards(
                &[asset("closing.pdf", "offboarding", "internal", 1)],
                true,
                false,
            );
            assert_eq!(
                filed[1].filed.as_ref().unwrap().viewer_src.as_deref(),
                Some("signed:closing.pdf")
            );
        }

        #[test]
        fn the_newest_pdf_letter_previews_and_carries_its_docusign_envelope() {
            let mut signed = asset("new.pdf", "onboarding", "internal", 1);
            signed.metadata = Some(serde_json::json!({"docusign_envelope_id": "env-9"}));
            let mut word = asset("newest.docx", "onboarding", "internal", 0);
            word.content_type =
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document".into();
            let assets = [asset("old.pdf", "onboarding", "internal", 9), signed, word];
            let card = &cards(&assets, true, false)[0];
            assert_eq!(
                card.filed.as_ref().unwrap().viewer_src.as_deref(),
                Some("signed:new.pdf")
            );
            let envelope = card.envelope.as_ref().unwrap();
            assert_eq!(envelope.id, "env-9");
            assert!(envelope.href.ends_with("/env-9"));
            assert!(cards(&assets, false, false)[0].envelope.is_none());
        }

        #[test]
        fn a_generated_letter_carries_its_runs_envelope_as_the_provider_reads_it() {
            let notation_id = uuid::Uuid::now_v7();
            let mut generated = asset("letter.pdf", "document", "internal", 1);
            generated.storage_key = store::notations::document_pdf_storage_key(notation_id);
            let runs = [crate::sections::engagement::OnboardingRun {
                notation_id,
                title: "Engagement letter".into(),
                state: "END".into(),
                seal: None,
            }];
            let envelope_id = uuid::Uuid::now_v7();
            let run_envelopes = HashMap::from([(notation_id, envelope_id.to_string())]);
            let observed: store::project_envelopes::ExternalEnvelope =
                serde_json::from_value(serde_json::json!({
                    "envelopeId": envelope_id, "status": "completed", "completedDateTime": null,
                    "signers": [{
                        "name": "Pat Client", "email": "pat@example.test",
                        "status": "completed", "signedDateTime": null,
                    }],
                }))
                .unwrap();
            let facts = super::super::SigningFacts {
                run_envelopes: &run_envelopes,
                envelopes: std::slice::from_ref(&observed),
            };
            let cards =
                super::super::letters("X", &[generated], &runs, &facts, true, false, |_| None);
            let envelope = cards[0].envelope.as_ref().unwrap();
            assert_eq!(envelope.id, envelope_id.to_string());
            assert_eq!(envelope.status, "completed");
            assert_eq!(envelope.signers, ["Pat Client (completed)"]);
        }
    }

    #[test]
    fn a_filed_letter_without_an_envelope_says_none_is_recorded() {
        let html = render(vec![LetterPreview {
            heading: "Engagement letter".into(),
            filed: Some(filed(None)),
            docusign: true,
            envelope: None,
        }]);
        assert!(html.contains("No DocuSign envelope is recorded for this letter."),);
    }
}
