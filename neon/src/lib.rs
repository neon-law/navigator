//! `neonlaw.com` — Neon Law's public face, over the mounted Navigator
//! application.
//!
//! One crate, one binary — the `neon-server` image — serving every house
//! brand this repository registers. Each request's `Host:` header resolves
//! to its own [`views::brand::BrandKey`], so the same running process renders
//! Neon Law's chrome on its own hosts and a second house brand's on its own,
//! from the one composed router this crate declares. Neon Law is the practice
//! of Guieb & Shook P.C., and every page this crate serves is a house brand
//! Guieb & Shook P.C. operates.
//!
//! This crate owns the public surface outright: its marketing copy, its page
//! compositions, and its path table. `portal` owns the authenticated
//! application underneath.
//!
//! The composition lives here rather than in `main` so the binary and the tests
//! that exercise its router are the same expression. A test that restated the
//! composition would pass while the deployed binary served something else,
//! which is exactly how a public surface goes quietly wrong.

// The public face is these three modules; the crate exports only the
// composition entry points below, so the site's copy is not API.
mod firm_copy;
mod firm_pages;
mod guieb_shook;
mod locales;

use portal::hosting::{BrandSeed, PublicRouter, Site};
use portal::AppState;
use views::brand::BrandKey;

pub use firm_pages::firm_public_dioxus_routers;

/// Every path this site registers, public and gated alike.
///
/// A *declaration*, not an access rule: [`portal::bootstrap`] checks it against
/// `portal::RESERVED_PATH_PREFIXES` so it can never shadow a Navigator-owned
/// surface. Access is decided by the route layers and the embedded policy.
///
/// The firm's pages hold the root, which is the site's whole surface.
pub const PUBLIC_PATHS: &[&str] = &[
    // --- The firm ---------------------------------------------------------
    "/",
    // Answers a 301 to the data-removal practice, not a page. The consumer
    // plan it served is retired; the path stays declared because it is still
    // a route this site answers, and its published links must resolve.
    //
    // It is deliberately absent from `sitemap_paths`, which is a different
    // question: this table is what the app answers, a sitemap is what we ask
    // a crawler to index, and a redirect belongs in the first but not the
    // second.
    "/personal",
    "/consultation",
    "/services",
    "/pricing",
    views::brand::VESTA_PROBATE_PATH,
    "/ppp",
    "/start/{service_id}",
    "/disputes",
    // Answers a 301 to `/`, like `/personal` above: the business counsel
    // page is retired.
    "/business",
    // Answers a 301 to `/`, the canonical Navigator homepage. Published
    // product links keep resolving.
    "/navigator",
    "/legal-aid",
    "/lawyers",
    // The Neon-hosted gateway to the DeleteYourDebt.com practice. Neon-only —
    // 404s on every other registered brand host; see
    // `views::brand::BrandKey::publishes_firm_path`.
    "/delete-your-debt",
    // The Neon-hosted gateway to the DeleteYourData.com practice. Same
    // Neon-only shape as `/delete-your-debt` above.
    "/delete-your-data",
    // The Neon-hosted gateway to the Vesta Estate Planning practice. Same
    // Neon-only shape as `/delete-your-debt` above.
    "/estate-planning",
    // The Neon-hosted gateway to the Daybridge Divorce practice. Same
    // Neon-only shape as `/delete-your-debt` above.
    "/divorce",
    "/notations",
    "/notations/about",
    "/notations/{slug}",
    "/contact",
    "/contact.html",
    "/index.html",
    "/our-story",
    "/our-story.html",
    "/practice/{slug}",
    "/attorneys/{slug}",
    "/legal/{slug}",
    "/contact/sent",
    views::brand::VESTA_PLAN_PATH,
    views::brand::VESTA_APPLE_PLAN_PATH,
    "/leads",
    "/leads/confirm",
    "/team",
    "/team/nick",
    "/team/waleed",
    "/blog",
    "/blog/{slug}",
    "/testimonials",
    // The talks catalog and every talk beneath it. Anonymous like the rest of
    // this table: a talk is published to be read.
    "/presentations",
    "/presentations/{slug}",
    "/presentations/{slug}/slides",
    "/presentations/{slug}/step/{step}",
    "/presentations/{slug}/display/{step}",
    "/presentations/{slug}/certificate",
    "/presentations/{slug}/certificate/sent",
    PRESENTATION_STARS_PATH,
    // The public Navigator workshop materials remain under their original
    // paths; the retired index itself redirects to `/presentations`.
    "/workshops",
    "/workshops/{slug}",
    "/workshops/{slug}/slides",
    "/workshops/{slug}/step/{step}",
    "/workshops/{slug}/display/{step}",
    "/workshops/{slug}/certificate",
    "/workshops/{slug}/certificate/sent",
    // --- Shared -----------------------------------------------------------
    "/privacy",
    "/terms",
    "/robots.txt",
    "/sitemap.xml",
    "/llms.txt",
];

const PRESENTATION_STARS_PATH: &str = "/presentations/github-stars.json";

/// The site's crawlable pages: the firm's marketing surface, `/blog` (its posts are
/// added from the database by the host), the talks catalog expanded over the
/// `presentations` materials.
///
/// Derived from [`PUBLIC_PATHS`] but not equal to it. That table declares
/// everything the site registers, including gated pages, the crawler documents
/// `portal` adds for itself, and the `{slug}` patterns a crawler cannot follow;
/// this is the subset a stranger can actually read, at concrete URLs.
///
/// A talk's projector face (`/display/{step}`) and its certificate confirmation
/// are left out for the same reason a crawler is not sent to a print dialog:
/// they are states of a session, not documents.
#[must_use]
pub fn sitemap_paths(state: &AppState, key: BrandKey) -> std::collections::BTreeSet<String> {
    let mut paths = sitemap_for(state.workshops.materials(), key);
    if key == BrandKey::Neon && views::brand::firm_family().is_empty() {
        paths.insert("/contact".to_string());
    }
    paths
}

/// [`sitemap_paths`] over the catalog's materials alone.
#[must_use]
pub fn sitemap_for(
    materials: &[portal::WorkshopMaterial],
    key: BrandKey,
) -> std::collections::BTreeSet<String> {
    match key {
        // These brands publish their offer on the homepage and keep office
        // details and testimonials on their own pages.
        BrandKey::DeleteYourData
        | BrandKey::Daybridge
        | BrandKey::Abhaya
        | BrandKey::DeleteYourDebt => ["/", "/contact", "/testimonials"]
            .iter()
            .map(|path| (*path).to_string())
            .collect(),
        BrandKey::Vesta => [
            "/",
            "/contact",
            "/testimonials",
            views::brand::VESTA_PROBATE_PATH,
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        BrandKey::GuiebShook => guieb_shook::public_pages()
            .map(|(path, _)| path.to_string())
            .chain(
                [
                    "/",
                    "/contact",
                    "/testimonials",
                    "/team",
                    "/team/nick",
                    "/team/waleed",
                ]
                .into_iter()
                .map(str::to_string),
            )
            .collect(),
        BrandKey::Neon => {
            let mut paths: std::collections::BTreeSet<String> = [
                "/",
                "/legal-aid",
                "/lawyers",
                "/delete-your-debt",
                "/delete-your-data",
                "/estate-planning",
                "/divorce",
                "/notations",
                "/notations/about",
                "/blog",
                "/presentations",
            ]
            .iter()
            .map(|path| (*path).to_string())
            .collect();
            for material in materials.iter().filter(|material| {
                matches!(material.category.as_str(), "presentations" | "workshops")
            }) {
                let path = format!("/{}/{}", material.category, material.slug);
                paths.insert(path.clone());
                paths.insert(format!("{path}.md"));
                paths.insert(format!("{path}/slides"));
                for step in 1..=material.sections.len() {
                    paths.insert(format!("{path}/step/{step}"));
                }
            }
            paths
        }
    }
}

/// The `llms.txt` index for a practice brand, described in its own `Branding`.
///
/// Lifted out of [`llms_txt`] because every practice brand answers this the
/// same way — the arm would otherwise repeat once per brand, and the five of
/// them pushed that function past its length limit.
fn practice_brand_llms_txt(key: BrandKey) -> portal::LlmsTxt {
    let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
    let mark = branding.firm.site_name;
    portal::LlmsTxt {
        title: mark.to_string(),
        summary: branding.mission_description.to_string(),
        introduction: None,
        pages: vec![portal::LlmsTxtLink {
            title: mark.to_string(),
            path: "/".to_string(),
            description: branding.mission_description.to_string(),
        }],
        sections: Vec::new(),
    }
}

/// The site's `/llms.txt`: what a crawler has reached at `neonlaw.com`, and the
/// pages it may read there.
///
/// The firm's practice and its flat-fee routine work, in the order a reader
/// meets them. Every entry is a page this host serves anonymously; the
/// individual posts a crawler walks from `/blog` are enumerated by
/// [`sitemap_paths`] rather than curated here.
#[must_use]
pub fn llms_txt(state: &AppState, key: BrandKey) -> portal::LlmsTxt {
    let mut index = llms_for(state.workshops.materials(), key);
    if key == BrandKey::Neon && views::brand::firm_family().is_empty() {
        index.pages.push(indexed_page(
            "Contact",
            "/contact",
            "How to reach the firm about a matter.",
        ));
    }
    index
}

/// [`llms_txt`] over the catalog's materials alone.
#[must_use]
pub fn llms_for(materials: &[portal::WorkshopMaterial], key: BrandKey) -> portal::LlmsTxt {
    match key {
        // Each practice brand indexes the two pages it serves, from its own
        // compiled `Branding` — the descriptions are the brand's own words,
        // never another brand's.
        key @ (BrandKey::Vesta
        | BrandKey::Abhaya
        | BrandKey::DeleteYourDebt
        | BrandKey::Daybridge) => practice_brand_llms_txt(key),
        BrandKey::GuiebShook => {
            let mut index = practice_brand_llms_txt(BrandKey::GuiebShook);
            index.pages.push(indexed_page(
                "Team",
                "/team",
                "A short directory that links to each person's profile.",
            ));
            index
        }
        BrandKey::DeleteYourData => {
            let branding = &views::brand::DELETE_YOUR_DATA_BRANDING;
            let mark = branding.firm.site_name;
            let legal_entity = branding.firm.legal_entity;
            portal::LlmsTxt {
                title: mark.to_string(),
                summary: branding.mission_description.to_string(),
                introduction: None,
                pages: vec![
                    portal::LlmsTxtLink {
                        title: mark.to_string(),
                        path: "/".to_string(),
                        description: branding.mission_description.to_string(),
                    },
                    portal::LlmsTxtLink {
                        title: "Contact".to_string(),
                        path: "/contact".to_string(),
                        description: format!(
                            "How to reach {mark}, a practice of {legal_entity}, about a \
                             data-deletion request."
                        ),
                    },
                ],
                sections: Vec::new(),
            }
        }
        BrandKey::Neon => {
            let mark = views::brand::FIRM_BRAND.site_name;
            portal::LlmsTxt {
                title: mark.to_string(),
                summary: locales::neon_home(&views::brand::DEFAULT_BRANDING).meta_description,
                introduction: Some(include_str!("llms-navigator.md")),
                pages: indexed_pages(mark),
                sections: [("Workshop Corpus", "workshops")]
                    .into_iter()
                    .map(|(heading, category)| portal::LlmsTxtSection {
                        heading: heading.to_string(),
                        links: materials
                            .iter()
                            .filter(|material| material.category == category)
                            .map(|material| portal::LlmsTxtLink {
                                title: material.title.clone(),
                                path: format!("/{}/{}.md", material.category, material.slug),
                                description: material.description.clone(),
                            })
                            .collect(),
                    })
                    .collect(),
            }
        }
    }
}

fn indexed_page(title: &str, path: &str, description: &str) -> portal::LlmsTxtLink {
    portal::LlmsTxtLink {
        title: title.to_string(),
        path: path.to_string(),
        description: description.to_string(),
    }
}

/// The pages `/llms.txt` lists, in the order a reader meets them: the firm's
/// practice, then everything it publishes beside it.
fn indexed_pages(mark: &str) -> Vec<portal::LlmsTxtLink> {
    let mut pages = vec![
        indexed_page(
            mark,
            "/",
            &locales::neon_home(&views::brand::DEFAULT_BRANDING).meta_description,
        ),
        indexed_page(
            "Lawyers",
            "/lawyers",
            &locales::lawyers(&views::brand::DEFAULT_BRANDING).meta_description,
        ),
        indexed_page(
            "Debt relief with PandA Law",
            "/delete-your-debt",
            "Neon's gateway page naming DeleteYourDebt.com as \
             a way to work with PandA Law on debt relief in Nevada, Washington, New York, \
             and California, with in-person meetings in Brooklyn. No result is promised.",
        ),
        indexed_page(
            "Privacy and data removal",
            "/delete-your-data",
            "Neon's gateway page naming DeleteYourData.com as \
             the destination for data-removal and privacy-protection work: data removal \
             and non-legal privacy protection for $29/mo or $290/year prepaid, with basic form filings such as forming an LLC included. Government fees are separate. Credit monitoring is available as an opt-in. It \
             does not promise every piece of personal information can be removed.",
        ),
    ];
    pages.extend([
        indexed_page(
            "Estate planning",
            "/estate-planning",
            "Neon's gateway page naming Vesta Estate Planning \
             as the destination for estate plans tailored to each person, including \
             wills, trusts, powers of attorney, and health-care directives. \
             Nevada asset protection planning is assessed under applicable law. \
             No tax, probate, or asset-protection outcome is promised.",
        ),
        indexed_page(
            "Divorce",
            "/divorce",
            "Neon's gateway page naming Daybridge Divorce as the destination. \
             Talk with a lawyer about agreed or contested divorce. Joint \
             representation is subject to applicable rules, conflict review, and \
             informed written consent. No result or timeline is promised.",
        ),
        indexed_page(
            "Legal Aid",
            "/legal-aid",
            "Hosted Navigator for legal aid organizations: a monthly price per user plus model \
             tokens, with the organization's own brand name and Forgejo instance included.",
        ),
        indexed_page(
            "Presentations",
            "/presentations",
            "Talks we give on building legal software; every talk below reads beneath it.",
        ),
        indexed_page(
            "Writing",
            "/blog",
            "Posts from the firm on litigation, company counsel, and building legal software.",
        ),
        indexed_page(
            "Notations",
            "/notations",
            "The firm's sample engagement letters and the government forms Navigator files.",
        ),
    ]);
    pages
}

/// The site's public Axum table: the crawler documents, and the one write on
/// each workshop or presentation surface.
///
/// Every *page* renders through the Dioxus SSR port, so it arrives via
/// [`public_dioxus_routers`] rather than this table; a certificate `POST` is
/// not a page, which is why it mounts here.
pub fn public_routes() -> PublicRouter<AppState> {
    portal::catalog_presentation_command_routes().merge(portal::host_crawler_and_legal_routes(
        sitemap_paths,
        llms_txt,
    ))
}

/// Every Dioxus SSR router the site mounts: the firm's pages at the root, and
/// the two legal documents beside them.
///
/// This is the Dioxus half of the surface; [`public_routes`] is the Axum half.
/// Both must be composed, or the binary serves nothing on the missing half's
/// paths.
#[must_use]
pub fn public_dioxus_routers(state: &AppState) -> Vec<PublicRouter> {
    let mut routers = legal_dioxus_routers();
    routers.append(&mut firm_public_dioxus_routers(state));
    routers
}

/// The site's two legal documents (`/privacy`, `/terms`), rendered from this
/// crate's own `CommonMark` bodies.
///
/// Both carry the text-messaging (SMS) program terms, which is where the
/// message-frequency, opt-out, and carrier-liability disclosures live.
fn legal_dioxus_routers() -> Vec<PublicRouter> {
    portal::dioxus_app::legal_dioxus_routers(
        include_str!("../content/privacy.md"),
        include_str!("../content/terms.md"),
    )
}

/// The whole site: what `main` hands to the shared run loop.
#[must_use]
pub fn brand() -> Site {
    Site {
        key: "neon",
        seed: BrandSeed::Neon,
        service_name: "neon-server",
        portal_only: false,
        public_routes: public_routes(),
        public_paths: PUBLIC_PATHS,
        public_dioxus: Box::new(public_dioxus_routers),
    }
}

#[cfg(test)]
mod tests {
    use views::brand::BrandKey;

    /// The served sitemap and `llms.txt` index the state's workshop catalog
    /// on top of each brand's own pages.
    #[tokio::test]
    async fn the_served_index_covers_each_brands_own_pages() {
        let state = portal::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        for key in [BrandKey::Neon, BrandKey::Vesta] {
            let paths = super::sitemap_paths(&state, key);
            assert!(paths.is_superset(&super::sitemap_for(&[], key)));
            assert!(paths.contains("/"));
            let index = super::llms_txt(&state, key);
            assert!(index.pages.len() >= super::llms_for(&[], key).pages.len());
            assert!(!index.title.is_empty());
        }
    }

    async fn contact_status(state: &portal::AppState) -> axum::http::StatusCode {
        use tower::ServiceExt as _;
        let request = axum::http::Request::get("/contact")
            .extension(BrandKey::Neon)
            .body(axum::body::Body::empty())
            .unwrap();
        super::firm_pages::firm_public_dioxus_routers(state)
            .into_iter()
            .fold(axum::Router::new(), axum::Router::merge)
            .oneshot(request)
            .await
            .unwrap()
            .status()
    }

    /// A deployment that names its own Firm has no Guieb & Shook family to send a reader to, so it indexes its
    /// own contact page and never redirects it.
    #[tokio::test]
    async fn a_single_firm_deployment_keeps_and_indexes_its_own_contact_page() {
        let mut state = portal::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        assert!(!super::sitemap_paths(&state, BrandKey::Neon).contains("/contact"));
        assert!(contact_status(&state).await.is_redirection());
        let manifest = views::brand_bundle::BrandManifest {
            version: views::brand_bundle::SCHEMA_VERSION,
            brand: views::brand_bundle::Brand {
                firm: Some("Example Firm".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let branding = views::brand::Branding::from_manifest(&manifest);
        state.brand_bundle = Some(views::brand_bundle::BrandBundle {
            manifest,
            directory: std::path::PathBuf::new(),
        });
        views::brand::scope(branding, async {
            assert!(super::sitemap_paths(&state, BrandKey::Neon).contains("/contact"));
            let index = super::llms_txt(&state, BrandKey::Neon);
            assert!(index.pages.iter().any(|page| page.path == "/contact"));
            assert!(!contact_status(&state).await.is_redirection());
        })
        .await;
    }
}
