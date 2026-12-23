//! The Dioxus Components — the design system rebuilt as Dioxus components
//! (issue #641, Phase 2).
//!
//! These are the successors to the builders in `views::components`,
//! styled by the Dioxus Components theme (`server/public/css/theme.css`) rather
//! than Bootstrap. `/design` ([`crate::design`]) renders them as the living
//! contract. The set grows a batch per PR — this module is the migration
//! checklist.
//!
//! # The leaf rule
//!
//! This module is a **leaf**: it imports no application module. No router, no
//! session, no `AppState`, no data access — a component takes the data and the
//! callbacks it needs as props, and a navigable one takes an `href` and renders
//! a plain anchor. That is what lets the same component render a server-only
//! marketing page that ships no hydration bundle *and* an interactive
//! authenticated page: navigation is injected at the call site rather than
//! imported here.
//!
//! Colour is the same story one level down. A component emits a semantic class
//! name and every value resolves through a `--nav-*` custom property, so
//! whichever brands share this surface each supply their own values. A literal
//! colour in a component pins one brand's identity into code every brand consumes.
//!
//! Both rules are enforced by the tests at the bottom of this file rather than
//! stated only here — a boundary that lives in a comment erodes on the first
//! deadline.

pub mod accordion;
pub mod action_list;
pub mod app_navbar;
pub mod aster;
pub mod avatar;
pub mod badge;
pub mod bill_mark;
pub mod breadcrumb;
pub mod callout;
pub mod card;
pub mod catalog_hero;
pub mod citation_highlight;
pub mod cite_check;
pub mod code;
pub mod color_picker;
pub mod confirm_delete;
pub mod copy_runs;
pub mod data_table;
pub mod disclaimer;
pub mod empty;
pub mod fact_grid;
pub mod feed;
pub mod focus;
pub mod form;
pub mod github_stars;
pub mod honeypot;
pub mod icon;
pub mod links;
pub mod local_time;
pub mod navigator_chrome;
pub mod notation_document;
pub mod pagination;
pub mod paid_into;
pub mod panel;
pub mod people_list;
pub mod person_picker;
pub mod platform_mark;
pub mod practice_card;
pub mod pricing;
pub mod progress;
pub mod public_shell;
pub mod question_stage;
pub mod resource_mark;
pub mod row_actions;
pub mod sample_matters_banner;
pub mod separator;
pub mod signature_seal;
pub mod site_footer;
pub mod site_header;
pub mod social;
pub mod social_mark;
pub(crate) mod stage_graph;
pub mod stat_band;
pub mod status_strip;
pub mod tabs;
pub mod testimonial;
mod time_entry_editor;
pub mod toast;
pub mod toggle_group;

pub use accordion::Accordion;
pub use action_list::{ActionItem, ActionList};
pub use app_navbar::{AppLogo, AppNavLink, AppNavbar, AppProfileMenu};
pub use avatar::{initials, Avatar};
pub use badge::{Badge, BadgeTone};
pub(crate) use bill_mark::BillMarkGlyph;
pub use breadcrumb::{BackBreadcrumb, LawyerPortalBreadcrumb};
pub use callout::{Callout, CalloutTone};
pub use card::Card;
pub use catalog_hero::{CatalogHero, CATALOG_STYLESHEET_HREF};
pub use citation_highlight::{CitationHighlight, CitationRect};
pub use cite_check::{
    CiteCheckCitation, CiteCheckPane, CiteCheckSide, CiteCheckStatus, CiteCheckView,
};
pub use code::CodeBlock;
pub(crate) use code::PlainCodeBlock;
pub use color_picker::ColorPicker;
pub use confirm_delete::ConfirmDelete;
pub use copy_runs::{wire_runs, CopyRun, RunParagraph};
pub use data_table::{Column, DataTable, Direction, SortState};
pub use disclaimer::LegalBlueprintDisclaimer;
pub use empty::Empty;
pub use fact_grid::{FactCard, FactGrid};
pub use feed::{Feed, FeedAccent, FeedPost, FeedSource};
pub use focus::{
    ChoiceGroup, ChoiceGroupOption, Hero, HeroAlign, HeroLevel, Stage, StageWidth, StepList,
    StepMeta, Stepper, StepperPanel,
};
#[cfg(test)]
pub(crate) use form::assert_forms_accessible;
pub(crate) use form::escape_rcdata;
pub use form::{
    question_fields, Choice, Field, FieldKind, FormCard, Heading, QuestionFieldContext,
};
pub use github_stars::{GitHubStars, StarRepoButton};
pub use honeypot::Honeypot;
pub use icon::{Icon, IconName, LIBRA_SCALES};
pub use links::{is_external_href, ExternalLink};
pub use local_time::{utc_label, LocalTime};
pub use navigator_chrome::{
    NavigatorDestination, NavigatorFooter, NavigatorFooterLink, NavigatorNavbar, NavigatorShell,
};
pub use notation_document::{
    NotationBlock, NotationBlockKind, NotationDocument, NotationDocumentData, NotationRun,
    NotationSection, OpenTermLink, NOTATION_DOCUMENT_STYLESHEET_HREF,
};
pub use pagination::Pagination;
pub use paid_into::{PaidInto, PaidIntoChip, PaidIntoPath};
pub use panel::Panel;
pub use people_list::PeopleListInputs;
pub use person_picker::{PersonChoice, PersonPicker};
pub use platform_mark::PlatformMark;
pub(crate) use platform_mark::PlatformMarkGlyph;
pub use practice_card::PracticeMark;
pub(crate) use practice_card::{PracticeCard, PracticeMarkGlyph};
pub use pricing::{DayRateBadge, PricingCard, PricingSection};
pub use progress::Progress;
pub use public_shell::{PublicShell, PUBLIC_SHELL_MARKER};
pub use question_stage::QuestionStage;
pub use row_actions::RowActions;
#[cfg(feature = "server")]
pub use sample_matters_banner::render_sample_matters_banner;
pub use sample_matters_banner::{SampleMattersBanner, SAMPLE_MATTERS_BANNER_ID};
pub use separator::{Separator, SeparatorOrientation};
pub use signature_seal::{
    provider_label, signed_on, SealRole, SealSigner, SealState, SignatureSeal, SignatureSealData,
};
pub use site_footer::{
    FooterAttorney, FooterBarLicense, FooterMembership, FooterNavLink, FooterOffice,
    FooterSocialLink, SiteFooterLegal, FOOTER_TAGLINE,
};
pub(crate) use social_mark::SocialMarkGlyph;
pub use stat_band::{StatEntry, StatGrid};
pub use status_strip::{StatusCell, StatusStrip};
pub(crate) use time_entry_editor::{
    project_edit_drawer, time_entry_edit_fields, PROJECT_EDIT_ACTIVITY_LIST,
};
pub use toggle_group::{ToggleGroup, ToggleOption};
// `pub(crate)`, not `pub`: these two are reused by `crate::litigation_page`
// for the same channel links outside the footer, but they are not part of
// this crate's public component API.
pub(crate) use site_footer::tel_href;
pub(crate) use site_header::BrandFavicon;
pub use site_header::{SiteHeader, SiteNavLink};
pub(crate) use social::canonical_url;
pub use social::SocialMeta;
pub use tabs::{Tab, Tabs};
pub use testimonial::{TestimonialCard, TestimonialCards, TestimonialSection};
pub use toast::{Toast, ToastTone};

/// The same-origin href of the Dioxus Components theme stylesheet, served by
/// `web`'s static `/public` route. Rendered into the page head by the pages
/// that adopt the theme (via `dioxus::document::Stylesheet`), so the not-yet
/// migrated pages keep Bootstrap until their Phase 3 cluster moves.
pub const THEME_STYLESHEET_HREF: &str = "/public/css/theme.css";

/// The shared commitment-page treatment used by the firm's recurring-fee
/// offers. Both the company-side and personal-side pages load it after their
/// page-specific layers so the hero, benefit row, and offer card stay aligned.
pub const COMMITMENT_STYLESHEET_HREF: &str = "/public/css/commitment.css";

#[cfg(test)]
mod leaf_contract {
    use std::path::{Path, PathBuf};

    /// Read `path` as code: line comments dropped, and everything from this
    /// test module onwards discarded. Prose may *name* a forbidden crate to
    /// explain why it is forbidden; the rule is about what the code reaches
    /// for, so both tests read this rather than the raw file. Line numbers are
    /// preserved (a stripped line becomes an empty one) so a failure points at
    /// the real line.
    fn code_of(path: &Path) -> String {
        let raw = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let raw = raw.split("mod leaf_contract").next().unwrap_or_default();
        raw.lines()
            .map(|line| {
                if line.trim_start().starts_with("//") {
                    ""
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Every source file that makes up the theme: this module plus each
    /// component beside it, as code.
    fn component_sources() -> Vec<(PathBuf, String)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = vec![root.join("src/components.rs")];
        let dir = std::fs::read_dir(root.join("src/components")).expect("read src/components");
        for entry in dir {
            let path = entry.expect("dir entry").path();
            if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
        files.sort();
        files
            .into_iter()
            .map(|path| {
                let body = code_of(&path);
                (path, body)
            })
            .collect()
    }

    /// The application crates and identifiers a themed component may never
    /// reach for. `portal` is the router and application state, `server` the
    /// binary that mounts it, `store`/`cloud` the data and object
    /// layers, and `dioxus_router` the navigation import the injected-link
    /// contract exists to avoid.
    ///
    /// `views` is deliberately absent: `code.rs` calls its pure `syntect`
    /// highlighter inside a `#[server]` body. That is a rendering helper with
    /// no request, session, or route in it — extend this list, never that
    /// exception, when the boundary needs to tighten.
    const FORBIDDEN: &[&str] = &[
        "portal::",
        "use portal",
        "server::",
        "store::",
        "use store",
        "cloud::",
        "dioxus_router",
        "dioxus::router",
        "AppState",
        "SessionData",
        "use_navigator",
        "use_route",
    ];

    /// The theme imports from no application module. The TypeScript design
    /// system this theme replaced enforced the same boundary with an executable
    /// test, and that is why it held; this is the Rust port of that test.
    #[test]
    fn components_import_no_app_crate() {
        for (path, source) in component_sources() {
            for needle in FORBIDDEN {
                let shown = path.display();
                assert!(
                    !source.contains(needle),
                    "{shown} reaches for `{needle}`. The Dioxus Components theme is a leaf: \
                     components take data and callbacks as props, and a navigable component \
                     takes an `href` and renders a plain anchor. Move the application \
                     dependency to the page that mounts the component.",
                );
            }
        }
    }

    /// Every public `#[component]` in the theme, by name.
    ///
    /// A private helper component (`fn Foo`, no `pub`) is an implementation
    /// detail of the component that owns it and renders only through that
    /// owner, so it is deliberately excluded: it reaches the gallery — and the
    /// accessibility gate — through its parent.
    fn public_theme_components() -> Vec<(PathBuf, String)> {
        let mut found = Vec::new();
        for (path, source) in component_sources() {
            let mut lines = source.lines().peekable();
            while let Some(line) = lines.next() {
                if line.trim() != "#[component]" {
                    continue;
                }
                // The signature may not be the very next line (props
                // attributes, `#[allow]`), so scan forward to the first `fn`.
                for candidate in lines.by_ref() {
                    let trimmed = candidate.trim_start();
                    if let Some(rest) = trimmed.strip_prefix("pub fn ") {
                        let name: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if !name.is_empty() {
                            found.push((path.clone(), name));
                        }
                        break;
                    }
                    if trimmed.starts_with("fn ") {
                        break;
                    }
                }
            }
        }
        found
    }

    /// Every public component appears in the `/design` gallery.
    ///
    /// This is the rule that keeps the accessibility gate from having to walk
    /// every page. `server/tests/accessibility_e2e.rs` audits `/design` as one
    /// full document, so a `FormCard` label defect or an unnamed icon button
    /// fails once, in the component gate, instead of being discovered
    /// separately on each of the twenty-odd pages that mount it. That only
    /// holds while the gallery is complete — a component absent from `/design`
    /// is a component no browser gate renders. So the gallery is not a
    /// hand-kept list that drifts: adding a public component to the theme
    /// fails this test until the component is shown, which is what makes the
    /// coverage maintain itself rather than needing a sweep of every page.
    #[test]
    fn every_public_component_is_shown_in_the_design_gallery() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let gallery = code_of(&root.join("src/design.rs"));

        let missing: Vec<String> = public_theme_components()
            .into_iter()
            .filter(|(_, name)| {
                // Word-boundary match: `Card` must not be satisfied by
                // `PricingCard`, or a renamed component would slip through on
                // a substring of an unrelated one.
                !gallery
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|token| token == name)
            })
            .map(|(path, name)| {
                format!(
                    "{name} ({})",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )
            })
            .collect();

        let listed = missing.join("\n  ");
        assert!(
            missing.is_empty(),
            "these public components are not rendered in `/design`:\n  {listed}\n\
             The gallery is what the accessibility gate audits, so a component \
             missing here is a component no browser test ever renders. Show it \
             in `webapp/src/design.rs` (or make it private, if it only ever \
             renders through another component).",
        );
    }

    /// Every `--nav-*` name in `css` that `prefix` introduces: `var(--nav-x`
    /// yields `--nav-x` for `prefix = "var("`, and a declaration `--nav-x:`
    /// yields it for `prefix = ""` with `suffix = ':'`. A name must have at
    /// least one character after `--nav-`.
    fn nav_names(
        css: &str,
        prefix: &str,
        suffix: Option<char>,
    ) -> std::collections::BTreeSet<String> {
        let needle = format!("{prefix}--nav-");
        let mut names = std::collections::BTreeSet::new();
        for (start, _) in css.match_indices(&needle) {
            let rest = &css[start + prefix.len() + "--nav-".len()..];
            let tail: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            if tail.is_empty() {
                continue;
            }
            if let Some(end) = suffix {
                if !rest[tail.len()..].trim_start().starts_with(end) {
                    continue;
                }
            }
            names.insert(format!("--nav-{tail}"));
        }
        names
    }

    /// Every `--nav-*` token a component reads is declared in `tokens.css`.
    ///
    /// The readers are the theme stylesheet the components are styled by,
    /// each component source, and the gallery. A name declared inside
    /// `theme.css` itself (a component-local property such as
    /// `--nav-toast-accent`) counts as declared. Test modules are excluded:
    /// they may pass deliberately foreign values through a prop.
    #[test]
    fn every_nav_token_a_component_reads_is_defined() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |path: PathBuf| {
            std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        };
        let tokens = read(root.join("../server/public/css/tokens.css"));
        let theme = read(root.join("../server/public/css/theme.css"));

        let mut declared = nav_names(&tokens, "", Some(':'));
        declared.extend(nav_names(&theme, "", Some(':')));

        let mut readers = vec![("theme.css".to_string(), theme.clone())];
        let mut rust_files: Vec<PathBuf> =
            component_sources().into_iter().map(|(p, _)| p).collect();
        rust_files.push(root.join("src/design.rs"));
        for path in rust_files {
            let raw = read(path.clone());
            let code = raw
                .split("#[cfg(test)]")
                .next()
                .unwrap_or_default()
                .to_string();
            readers.push((path.display().to_string(), code));
        }

        let missing: Vec<String> = readers
            .iter()
            .flat_map(|(file, source)| {
                nav_names(source, "var(", None)
                    .into_iter()
                    .filter(|name| !declared.contains(name))
                    .map(move |name| format!("{name} (read by {file})"))
            })
            .collect();
        let listed = missing.join("\n  ");
        assert!(
            missing.is_empty(),
            "these `--nav-*` tokens are read but `server/public/css/tokens.css` does not \
             declare them:\n  {listed}\nDeclare each in tokens.css, with a dark value when it differs.",
        );
    }

    #[test]
    fn nav_names_reads_reads_and_declarations() {
        let css = ".a { --nav-local: 1px; color: var(--nav-color-text); } x { gap: var(--nav-…) }";
        let reads = nav_names(css, "var(", None);
        assert_eq!(
            reads.into_iter().collect::<Vec<_>>(),
            vec!["--nav-color-text"]
        );
        let declared = nav_names(css, "", Some(':'));
        assert_eq!(
            declared.into_iter().collect::<Vec<_>>(),
            vec!["--nav-local"]
        );
    }

    /// A component declares no literal colour. Every value resolves through a
    /// `--nav-*` custom property, so one component surface serves every brand.
    #[test]
    fn components_declare_no_literal_colors() {
        // A hex colour (`#06b6d4`), or a functional colour notation. Matching
        // on the source text keeps the rule cheap and readable; the components
        // carry no CSS beyond the occasional custom-property passthrough.
        let literal_color = |line: &str| {
            ["rgb(", "rgba(", "hsl("].iter().any(|f| line.contains(f))
                || line.split('#').skip(1).any(|rest| {
                    let hex: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
                    matches!(hex.len(), 3 | 6)
                        && rest
                            .chars()
                            .nth(hex.len())
                            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
                })
        };

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let gallery = root.join("src/design.rs");
        let mut sources = component_sources();
        sources.push((gallery.clone(), code_of(&gallery)));

        for (path, source) in sources {
            // `resource_mark` draws third-party logos — Slack's pinwheel,
            // Google Drive's triangle — in their owners' colours. Those are
            // exempt because the rule's reason does not reach them: a `--nav-*`
            // token exists so one component serves three *firm* brands, and
            // Slack's crimson is not one of our brands to re-theme. A
            // deployment-varying Slack logo would be a wrong Slack logo. Every
            // other component, this file included, still resolves every colour
            // through a token.
            if path
                .file_name()
                .is_some_and(|name| name == "resource_mark.rs")
            {
                continue;
            }
            for (number, line) in source.lines().enumerate() {
                let (shown, at) = (path.display(), number + 1);
                assert!(
                    !literal_color(line),
                    "{shown}:{at} declares a literal colour:\n{line}\nUse a `--nav-*` token: a literal \
                     value pins one brand's identity into shared code.",
                );
            }
        }
    }
}

#[cfg(test)]
mod control_contract {
    use std::path::{Path, PathBuf};

    /// Page modules that still write a visible control by hand. A file may
    /// only go down; delete its row when the page reaches zero.
    const RAW_CONTROL_DEBT: &[(&str, usize)] = &[
        ("conversation.rs", 1),
        ("services_search.rs", 1),
        // The application redesign renders the approved prototype's own markup so its stylesheet, carried over byte
        // for byte, styles it exactly (docs/design-mockups.md, "The one exception"). Its controls carry the
        // prototype's classes (`field`, `btn`, `seg`, `chip`, `check`) rather than `nav-*`.
        ("workspace_agenda/home.rs", 7),
        ("workspace_agenda/calendar.rs", 3),
        ("workspace_agenda/deadlines.rs", 6),
        ("workspace_agenda/tasks.rs", 6),
        ("workspace_contacts.rs", 8),
        ("workspace_documents.rs", 7),
        ("lawyer_dashboard/reports.rs", 1),
        ("gov_forms.rs", 1),
        ("brand_blog_posts.rs", 1),
        ("inbox.rs", 1),
        ("project_list.rs", 4),
        ("redesign.rs", 6),
        ("billing_dashboard.rs", 14),
        // The rate field is available to Firm principals.
        ("billing_entry.rs", 33),
        ("billing_expenses.rs", 11),
        // 15: the Rates page, whose forms only a firm principal sees (Waleed, 2026-12-05).
        ("billing_pages.rs", 15),
        ("lawyer_dashboard/billing.rs", 9),
        ("matter_redesign.rs", 8),
    ];

    /// Read a page module as code: line comments are removed while line
    /// numbers remain intact, so prose cannot look like an RSX opener and a
    /// failure still points at the real source line.
    fn code_of(path: &Path) -> String {
        let raw = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        raw.lines()
            .map(|line| {
                if line.trim_start().starts_with("//") {
                    ""
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn collect_page_sources(directory: &Path, files: &mut Vec<PathBuf>) {
        let entries = std::fs::read_dir(directory)
            .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()));
        for entry in entries {
            let path = entry
                .unwrap_or_else(|error| panic!("read entry in {}: {error}", directory.display()))
                .path();
            if path.is_dir() {
                if path.file_name().is_none_or(|name| name != "components") {
                    collect_page_sources(&path, files);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && path
                    .file_name()
                    .is_none_or(|name| name != "components.rs" && name != "design.rs")
            {
                files.push(path);
            }
        }
    }

    /// Every `webapp/src/**/*.rs` page source except the component library,
    /// its root module, and the gallery.
    fn page_sources() -> Vec<(PathBuf, String)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        collect_page_sources(&root.join("src"), &mut files);
        files.sort();
        files
            .into_iter()
            .map(|path| {
                let source = code_of(&path);
                (path, source)
            })
            .collect()
    }

    /// Find literal RSX control openers and return their complete element
    /// bodies. Braces inside interpolation strings are paired by the RSX
    /// source, so a small depth scan is enough and keeps this test independent
    /// of a parser crate.
    fn control_elements(source: &str) -> Vec<(usize, &'static str, String)> {
        let mut controls = Vec::new();
        let tags = ["input", "select", "textarea", "button"];
        let lines: Vec<&str> = source.lines().collect();
        for (line_index, line) in lines.iter().enumerate() {
            let prefix_len = source
                .lines()
                .take(line_index)
                .map(|line| line.len() + 1)
                .sum::<usize>();
            for (tag_start, _) in line.char_indices() {
                let Some(tag) = tags.iter().find(|tag| line[tag_start..].starts_with(**tag)) else {
                    continue;
                };
                let before = line[..tag_start].chars().next_back();
                if before.is_some_and(|character| character.is_alphanumeric() || character == '_') {
                    continue;
                }
                let after_tag = &line[tag_start + tag.len()..];
                if !after_tag.trim_start().starts_with('{') {
                    continue;
                }
                let opener = prefix_len + tag_start + tag.len();
                let Some(open_brace) = source[opener..].find('{').map(|offset| opener + offset)
                else {
                    continue;
                };
                let mut depth = 0usize;
                let mut end = open_brace;
                for (offset, character) in source[open_brace..].char_indices() {
                    match character {
                        '{' => depth += 1,
                        '}' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                end = open_brace + offset + character.len_utf8();
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                controls.push((line_index + 1, *tag, source[open_brace..end].to_string()));
            }
        }
        controls
    }

    #[test]
    fn raw_control_scanner_finds_an_inline_nested_control() {
        let controls =
            control_elements(r#"rsx! { label { \"Email\" input { r#type: \"email\" } } }"#);
        assert_eq!(controls.len(), 1);
        assert_eq!(controls[0].0, 1);
        assert_eq!(controls[0].1, "input");
    }

    fn is_library_control(body: &str) -> bool {
        body.contains("type: \"hidden\"") || body.contains("class: \"nav-")
    }

    #[test]
    fn page_modules_render_controls_through_the_library() {
        for (path, source) in page_sources() {
            let raw: Vec<_> = control_elements(&source)
                .into_iter()
                .filter(|(_, _, body)| !is_library_control(body))
                .collect();
            let budget = RAW_CONTROL_DEBT
                .iter()
                .find(|(file, _)| path.ends_with(file))
                .map_or(0, |(_, count)| *count);
            let (shown, found) = (path.display(), raw.len());
            let first = raw.first().map_or(0, |control| control.0);
            assert!(
                found <= budget,
                "{shown}: {found} raw control(s), budget {budget}. A page names the field; the library \
                 renders the control — use `Field`/`FormCard` (components/form.rs) or carry a \
                 `nav-*` class. First offender: line {first}.",
            );
            assert!(
                found == budget,
                "{shown}: raw controls fell to {found} under a budget of {budget} — lower the row in \
                 RAW_CONTROL_DEBT (delete it at zero) so the ratchet holds.",
            );
        }
    }

    #[test]
    fn raw_control_debt_names_only_files_that_exist() {
        let sources = page_sources();
        for (file, _) in RAW_CONTROL_DEBT {
            assert!(
                sources.iter().any(|(path, _)| path.ends_with(file)),
                "RAW_CONTROL_DEBT names missing page source {file}"
            );
        }
    }

    /// Characters a page may not draw as an icon: arrows, checks, crosses,
    /// stars, warnings, and disclosure triangles. Each has an [`super::IconName`].
    /// `×` is left out on purpose — it is the multiplication sign in
    /// `1080×1920`, not a close control.
    const GLYPH_ICONS: &[char] = &[
        '←', '→', '↑', '↓', '↗', '↘', '↩', '↪', '✓', '✔', '✗', '✘', '✕', '✖', '★', '☆', '⚠', '▸',
        '▾', '▶', '◀', '►',
    ];

    /// Page modules that still draw an icon as a text glyph — mostly a `← Back`
    /// link that `BackBreadcrumb` already renders with `IconName::ArrowLeft`. A
    /// file may only go down; delete its row when the page reaches zero.
    const GLYPH_ICON_DEBT: &[(&str, usize)] = &[
        ("admin_people_new.rs", 1),
        ("blog_post.rs", 1),
        ("brands_edit.rs", 2),
        ("brands_new.rs", 2),
        ("catalog_certificate_sent.rs", 1),
        ("catalog_display.rs", 1),
        ("catalog_index.rs", 1),
        ("catalog_material.rs", 1),
        ("catalog_slides.rs", 1),
        ("catalog_step.rs", 4),
        ("clause_editor.rs", 1),
        ("clause_library.rs", 2),
        ("conversation.rs", 1),
        ("entity_edit.rs", 2),
        ("entity_new.rs", 1),
        ("firm_edit.rs", 2),
        ("firm_move.rs", 1),
        ("firm_new.rs", 1),
        ("firm_show.rs", 2),
        ("graph_views.rs", 3),
        ("home/company.rs", 5),
        ("home/privacy.rs", 2),
        ("home/sibling_practice.rs", 1),
        ("lawyer_project_notations.rs", 2),
        ("letter_detail.rs", 2),
        ("notation_outline.rs", 1),
        ("notations_about.rs", 2),
        ("person_show.rs", 2),
        ("playbooks.rs", 3),
        ("project_participation.rs", 1),
        ("retainer_start.rs", 2),
        ("review.rs", 1),
        ("template_gallery.rs", 1),
        ("walker_step.rs", 1),
    ];

    /// Lines of shipped code (above the file's test module) whose string
    /// literal carries a glyph icon.
    fn glyph_icon_lines(source: &str) -> Vec<usize> {
        source
            .lines()
            .take_while(|line| !line.trim_start().starts_with("#[cfg(test)]"))
            .enumerate()
            .filter(|(_, line)| line.contains('"') && line.contains(GLYPH_ICONS))
            .map(|(index, _)| index + 1)
            .collect()
    }

    #[test]
    fn glyph_scanner_skips_tests_and_dimensions() {
        let source = "a { \"← Back\" }\nb { \"1080×1920\" }\n#[cfg(test)]\nc { \"→\" }";
        assert_eq!(glyph_icon_lines(source), vec![1]);
    }

    /// Icons come from the library: a page draws `Icon { name: IconName::… }`
    /// (with a `label` when the icon carries meaning), never a text glyph that
    /// screen readers announce as "leftwards arrow".
    #[test]
    fn page_modules_draw_icons_through_the_library() {
        for (path, source) in page_sources() {
            let lines = glyph_icon_lines(&source);
            let budget = GLYPH_ICON_DEBT
                .iter()
                .find(|(file, _)| path.ends_with(file))
                .map_or(0, |(_, count)| *count);
            let (shown, found) = (path.display(), lines.len());
            let first = lines.first().copied().unwrap_or(0);
            assert!(
                found <= budget,
                "{shown}: {found} glyph icon(s), budget {budget}. Draw it with `Icon {{ name: IconName::… }}` \
                 (components/icon.rs), or `BackBreadcrumb` for a back link. First offender: line {first}.",
            );
            assert!(
                found == budget,
                "{shown}: glyph icons fell to {found} under a budget of {budget} — lower the row in \
                 GLYPH_ICON_DEBT (delete it at zero) so the ratchet holds.",
            );
        }
    }

    #[test]
    fn the_component_library_draws_no_glyph_icons() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/components");
        for entry in std::fs::read_dir(&root).expect("read components") {
            let path = entry.expect("components entry").path();
            let lines = glyph_icon_lines(&code_of(&path));
            let shown = path.display();
            assert!(
                lines.is_empty(),
                "{shown}: a library component draws a glyph icon at line {lines:?}; use `Icon`.",
            );
        }
    }

    #[test]
    fn glyph_icon_debt_names_only_files_that_exist() {
        let sources = page_sources();
        for (file, _) in GLYPH_ICON_DEBT {
            assert!(
                sources.iter().any(|(path, _)| path.ends_with(file)),
                "GLYPH_ICON_DEBT names missing page source {file}"
            );
        }
    }
}
