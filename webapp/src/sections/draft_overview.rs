use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// A Draft finding with its exact source line when a published revision is available.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftFinding {
    pub label: String,
    pub source: String,
    pub href: Option<String>,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftOverview {
    pub facts: Vec<DraftFinding>,
    pub outline: Vec<DraftFinding>,
    pub unavailable: bool,
}

#[component]
pub(crate) fn DraftOverviewSection(view: DraftOverview, outline: bool) -> Element {
    let (name, title, empty, rows) = if outline {
        (
            "claims_and_defenses",
            "Claims and defenses",
            "No claims or defenses in the reviewed Drafts.",
            view.outline,
        )
    } else {
        (
            "open_facts",
            "Open facts",
            "No open facts in the reviewed Drafts.",
            view.facts,
        )
    };
    let heading = format!("section-{name}");
    rsx! {
        section { class: "matter-section", "data-section": name, aria_labelledby: "{heading}",
            crate::components::Card {
                header: rsx! { h2 { id: "{heading}", "{title}" } },
                if view.unavailable {
                    p { "Some Drafts could not be verified." }
                }
                if rows.is_empty() && !view.unavailable {
                    p { class: "matter-section__empty", "{empty}" }
                }
                if !rows.is_empty() {
                    ul { class: "matter-section__rows",
                        for row in rows {
                            li { class: "matter-section__row",
                                strong { "{row.label}" }
                                if let Some(href) = row.href {
                                    " · " a { href, "{row.source}" }
                                } else {
                                    " · " span { "{row.source}" }
                                }
                                " · " span { "{row.detail}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(feature = "server")]
mod server {
    use super::{DraftFinding, DraftOverview};
    use rules::final_document::{Finding, Marker};
    use std::{
        collections::{BTreeMap, BTreeSet},
        path::Path,
        sync::Arc,
    };

    /// The Draft's existing questionnaire declarations, without unrelated frontmatter.
    #[derive(Default, serde::Deserialize)]
    struct Questionnaire {
        #[serde(default)]
        prompts: BTreeMap<String, String>,
        #[serde(default)]
        audiences: BTreeMap<String, String>,
        #[serde(default, rename = "questionnaire")]
        states: BTreeMap<String, serde_yaml::Value>,
        kind: Option<String>,
    }

    struct Draft<'a> {
        name: &'a str,
        text: &'a str,
        source_href: Option<&'a str>,
    }

    impl Draft<'_> {
        fn at(&self, line: usize, label: String, detail: String) -> DraftFinding {
            DraftFinding {
                label,
                source: format!("{} line {line}", self.name),
                href: self.source_href.map(|href| format!("{href}#L{line}")),
                detail,
            }
        }
    }

    fn questionnaire_key<'a>(declarations: &BTreeMap<String, String>, state: &'a str) -> &'a str {
        if declarations.contains_key(state) {
            return state;
        }
        state.split_once("__").map_or(state, |(_, label)| label)
    }

    fn unresolved(finding: &Finding, form: &Questionnaire, answered: &BTreeSet<&str>) -> bool {
        match &finding.marker {
            Marker::Placeholder(state) | Marker::EmptyLoop(state) => {
                form.states.contains_key(state) && !answered.contains(state.as_str())
            }
            _ => true,
        }
    }

    fn describe(finding: &Finding, form: &Questionnaire) -> (String, String) {
        if let Marker::Placeholder(state) | Marker::EmptyLoop(state) = &finding.marker {
            let prompt_key = questionnaire_key(&form.prompts, state);
            let audience_key = questionnaire_key(&form.audiences, state);
            return (
                form.prompts
                    .get(prompt_key)
                    .cloned()
                    .unwrap_or_else(|| state.to_owned()),
                match form.audiences.get(audience_key).map(String::as_str) {
                    Some("client") => "Client answer needed",
                    Some("lawyer") => "Lawyer answer needed",
                    _ => "Counsel to determine who answers",
                }
                .into(),
            );
        }
        let label = match &finding.marker {
            Marker::Bracket(label) | Marker::Note(label) | Marker::Instruction(label) => {
                label.clone()
            }
            _ => "Unresolved drafting item".into(),
        };
        (label, "Lawyer review needed".into())
    }

    fn starts_claim_or_defense(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        lower.contains("cause of action")
            || lower
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|word| matches!(word, "claim" | "claims" | "defense" | "defenses"))
    }

    fn derive(draft: &Draft<'_>, answered: &BTreeSet<&str>, overview: &mut DraftOverview) {
        let (frontmatter, body) = rules::frontmatter::split(draft.text).unwrap_or(("", draft.text));
        let form: Questionnaire = rules::deserialize_frontmatter(frontmatter).unwrap_or_default();
        let offset = draft.text[..draft.text.len() - body.len()].lines().count();
        let findings = rules::final_document::scan(body)
            .into_iter()
            .filter(|finding| unresolved(finding, &form, answered))
            .collect::<Vec<_>>();
        overview.facts.extend(findings.iter().map(|finding| {
            let (label, detail) = describe(finding, &form);
            draft.at(offset + finding.line, label, detail)
        }));
        if form.kind.as_deref() == Some("pleading") {
            add_outline(draft, offset, &findings, overview);
        }
    }

    fn add_outline(
        draft: &Draft<'_>,
        offset: usize,
        findings: &[Finding],
        overview: &mut DraftOverview,
    ) {
        let body_lines = rules::frontmatter::body_lines(draft.text);
        let parsed = views::harvard_outline::parse(draft.text);
        let mut headings = Vec::new();
        let mut remaining = body_lines.as_slice();
        let mut inside_claim = false;
        for unit in parsed.units.iter().filter(|unit| unit.kind.is_outline()) {
            let matched = remaining.iter().position(|(_, line)| {
                let line = line.trim_end();
                !unit.markdown.trim().is_empty() && line.ends_with(unit.markdown.trim())
            });
            let Some(index) = matched else {
                continue;
            };
            let (line, _) = remaining[index];
            remaining = &remaining[index + 1..];
            if unit.depth <= 1 {
                inside_claim = starts_claim_or_defense(&unit.markdown);
            }
            headings.push((line, unit, inside_claim));
        }
        for (index, &(line, unit, visible)) in headings.iter().enumerate() {
            if !visible {
                continue;
            }
            let end = headings[index + 1..]
                .iter()
                .find(|(_, next, _)| next.depth <= unit.depth)
                .map_or(usize::MAX, |(line, _, _)| *line);
            let count = findings
                .iter()
                .filter(|finding| {
                    let source_line = offset + finding.line;
                    (line..end).contains(&source_line)
                })
                .count();
            let label = format!("{} {}", unit.path, unit.markdown).trim().to_owned();
            overview
                .outline
                .push(draft.at(line, label, format!("{count} open")));
        }
    }

    fn source_href(
        project: &store::projects::Project,
        revision: &str,
        path: &str,
    ) -> Option<String> {
        let repository = url::Url::parse(project.repository_url.as_deref()?).ok()?;
        if !matches!(repository.scheme(), "https" | "http")
            || !repository.username().is_empty()
            || repository.password().is_some()
            || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        let base = repository
            .as_str()
            .trim_end_matches('/')
            .trim_end_matches(".git");
        Some(format!("{base}/src/commit/{revision}/{path}"))
    }

    pub(crate) async fn load(
        db: &store::application_store::ApplicationStore,
        storage: &Arc<dyn cloud::StorageService>,
        project: &store::projects::Project,
    ) -> Result<DraftOverview, String> {
        let mut overview = DraftOverview::default();
        let published = match store::template_source::forgejo_draft_tree(db, project).await {
            Ok(tree) => tree,
            Err(error) => {
                tracing::warn!(%error, project_id = %project.id, "could not verify Draft overview source");
                overview.unavailable = true;
                None
            }
        };
        summarize(db, storage, project, published, overview).await
    }

    async fn summarize(
        db: &store::application_store::ApplicationStore,
        storage: &Arc<dyn cloud::StorageService>,
        project: &store::projects::Project,
        published: Option<store::template_source::PublishedDraftTree>,
        mut overview: DraftOverview,
    ) -> Result<DraftOverview, String> {
        let templates = store::templates::list_for_project(db, project.id)
            .await
            .map_err(|error| error.to_string())?;
        let runs = store::notations::list_by_project(db, project.id)
            .await
            .map_err(|error| error.to_string())?;
        let answers = store::answers::current_for_project(db, project.id)
            .await
            .map_err(|error| error.to_string())?;
        let answer_states = |code: &str, revision: Option<&str>| {
            let current = templates.iter().find(|template| {
                template.code == code
                    && revision.is_none_or(|pin| template.source_commit_sha.as_deref() == Some(pin))
            })?;
            let run = runs.iter().rev().find(|run| {
                run.template_id == current.id
                    && run.superseded_at.is_none()
                    && run.state != store::notations::RETIRED
            })?;
            Some(
                answers
                    .iter()
                    .filter(|answer| {
                        answer.notation_id == run.id
                            && answer.source != store::answers::SOURCE_EXTRACTED
                            && !answer.value.trim().is_empty()
                    })
                    .filter_map(|answer| answer.step.as_deref())
                    .collect::<BTreeSet<_>>(),
            )
        };
        if let Some(tree) = published {
            for (path, bytes) in &tree.files {
                let Some(code) = Path::new(path)
                    .file_stem()
                    .and_then(std::ffi::OsStr::to_str)
                else {
                    continue;
                };
                let Ok(text) = std::str::from_utf8(bytes) else {
                    overview.unavailable = true;
                    continue;
                };
                let href = source_href(project, &tree.revision, path);
                derive(
                    &Draft {
                        name: path,
                        text,
                        source_href: href.as_deref(),
                    },
                    &answer_states(code, Some(&tree.revision)).unwrap_or_default(),
                    &mut overview,
                );
            }
        } else {
            for template in &templates {
                let Ok(text) = store::templates::body(db, storage, template).await else {
                    overview.unavailable = true;
                    continue;
                };
                derive(
                    &Draft {
                        name: &template.title,
                        text: &text,
                        source_href: None,
                    },
                    &answer_states(&template.code, None).unwrap_or_default(),
                    &mut overview,
                );
            }
        }
        Ok(overview)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_draft_overview_lists_open_facts_and_claim_subsections() {
            let text = "---\nkind: pleading\nprompts:\n  city: Which city?\naudiences:\n  city: client\nquestionnaire:\n  custom_text__city: {}\n  custom_text__amount: {}\n---\n\n# I. First Cause of Action\n\n[INSERT DATE]\n\n## A. Facts\n\n{{custom_text__city}} {{custom_text__amount}}\n\n# II. Background\n\n{{firm.legal_name}}";
            let draft = Draft {
                name: "drafts/complaint.md",
                text,
                source_href: Some("https://forge.example/record"),
            };
            let mut overview = DraftOverview::default();
            derive(
                &draft,
                &BTreeSet::from(["custom_text__amount"]),
                &mut overview,
            );
            assert_eq!(overview.facts.len(), 2);
            assert_eq!(overview.facts[1].label, "Which city?");
            assert_eq!(overview.facts[1].detail, "Client answer needed");
            assert_eq!(
                overview.facts[1].href.as_deref(),
                Some("https://forge.example/record#L18")
            );
            assert_eq!(overview.outline.len(), 2);
            assert_eq!(overview.outline[0].detail, "2 open");
            assert_eq!(overview.outline[1].detail, "1 open");
        }

        /// A subsection wrapped over two source lines has no one line to link to, and the rest are still listed.
        #[test]
        fn a_wrapped_subsection_is_left_out_of_the_outline() {
            let text = "---\nkind: pleading\n---\n\n# I. First Cause of Action\n\n> **A. Facts.** Facts wrapped\n> over two lines.\n\n## B. Relief\n\nSynthetic.";
            let draft = Draft {
                name: "drafts/complaint.md",
                text,
                source_href: None,
            };
            let mut overview = DraftOverview::default();
            derive(&draft, &BTreeSet::new(), &mut overview);
            assert_eq!(overview.outline.len(), 2, "{:?}", overview.outline);
        }

        fn finding(marker: Marker) -> Finding {
            Finding { line: 1, marker }
        }

        #[test]
        fn each_open_item_names_who_answers_it() {
            let form: Questionnaire = serde_yaml::from_str(
                "prompts:\n  fee: What fee?\naudiences:\n  fee: lawyer\n  venue: opposing\nquestionnaire:\n  custom_text__fee: {}\n  venue: {}\n",
            )
            .unwrap();
            let placeholder = |state: &str| finding(Marker::Placeholder(state.into()));
            assert_eq!(
                describe(&placeholder("custom_text__fee"), &form),
                ("What fee?".into(), "Lawyer answer needed".into())
            );
            assert_eq!(
                describe(&placeholder("venue"), &form),
                ("venue".into(), "Counsel to determine who answers".into())
            );
            for (marker, label) in [
                (Marker::Bracket("[NAME]".into()), "[NAME]"),
                (Marker::Note("check venue".into()), "check venue"),
                (Marker::Instruction("Drafter".into()), "Drafter"),
                (Marker::Blank, "Unresolved drafting item"),
                (Marker::Service, "Unresolved drafting item"),
            ] {
                assert_eq!(
                    describe(&finding(marker), &form),
                    (label.into(), "Lawyer review needed".into())
                );
            }
            let answered = BTreeSet::from(["venue"]);
            assert!(!unresolved(&placeholder("venue"), &form, &answered));
            assert!(unresolved(
                &placeholder("custom_text__fee"),
                &form,
                &answered
            ));
            assert!(!unresolved(
                &placeholder("firm.legal_name"),
                &form,
                &answered
            ));
            assert!(unresolved(&finding(Marker::Blank), &form, &answered));
        }

        #[test]
        fn claims_and_defenses_are_recognized_as_whole_words() {
            assert!(starts_claim_or_defense("First Cause of Action"));
            assert!(starts_claim_or_defense("Affirmative Defenses"));
            assert!(starts_claim_or_defense("Claim for relief"));
            assert!(!starts_claim_or_defense("Claimant background"));
        }

        #[test]
        fn a_draft_without_frontmatter_lists_facts_but_no_outline() {
            let mut overview = DraftOverview::default();
            derive(
                &Draft {
                    name: "Engagement letter",
                    text: "# I. First Claim\n\n[INSERT FEE]\n",
                    source_href: None,
                },
                &BTreeSet::new(),
                &mut overview,
            );
            assert_eq!(overview.facts.len(), 1);
            assert_eq!(overview.facts[0].source, "Engagement letter line 3");
            assert!(overview.facts[0].href.is_none());
            assert!(overview.outline.is_empty());
        }

        fn project(repository_url: Option<&str>) -> store::projects::Project {
            serde_json::from_value(serde_json::json!({
                "id": uuid::Uuid::nil(), "code": "example", "name": "Example", "status": "open",
                "brand": "neon", "entity_id": uuid::Uuid::nil(), "repository_url": repository_url,
                "inserted_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
            }))
            .unwrap()
        }

        #[test]
        fn a_source_link_needs_a_plain_web_repository_and_a_commit() {
            assert_eq!(
                source_href(
                    &project(Some("https://forge.example.com/firm/example.git")),
                    "abc123",
                    "drafts/complaint.md"
                )
                .as_deref(),
                Some(
                    "https://forge.example.com/firm/example/src/commit/abc123/drafts/complaint.md"
                )
            );
            for refused in [
                None,
                Some("not a url"),
                Some("ssh://forge.example.com/firm/example"),
                Some("https://user:secret@forge.example.com/firm/example"),
            ] {
                assert!(source_href(&project(refused), "abc123", "a.md").is_none());
            }
            assert!(source_href(
                &project(Some("https://forge.example.com/firm/example")),
                "main",
                "a.md"
            )
            .is_none());
        }

        /// The matter's current Drafts feed the overview: answered states drop out, a pinned pleading adds its
        /// claims, and a Draft whose body cannot be read marks the overview as unverified.
        #[tokio::test]
        async fn the_overview_reads_the_matters_current_drafts_and_their_answers() {
            store::test_support::with_native_application_fixture(|db, _| async move {
                let storage: Arc<dyn cloud::StorageService> =
                    Arc::new(store::test_support::MemoryStorage::default());
                let project = store::test_support::seed_project(&db, "Synthetic overview").await;
                let person = store::test_support::dri_person(&db).await;
                let empty = load(&db, &storage, &project).await.unwrap();
                assert_eq!(empty, DraftOverview::default());

                let text = "---\nkind: pleading\nprompts:\n  city: Which city?\naudiences:\n  city: client\n\
                            questionnaire:\n  custom_text__city: {}\n  custom_text__venue: {}\n---\n\n\
                            # I. First Cause of Action\n\n{{custom_text__city}} {{custom_text__venue}}\n";
                let asset_id = store::assets::ingest_content(&db, &storage, text.as_bytes(), "text/markdown")
                    .await
                    .unwrap();
                let complaint = store::templates::save_version(
                    &db,
                    Some(project.id),
                    "synthetic-complaint",
                    store::templates::Version {
                        title: "Synthetic complaint".into(),
                        respondent_type: "person".into(),
                        asset_id: Some(asset_id),
                        form_code: None,
                        kind: Some("pleading".into()),
                        source_commit_sha: Some(store::test_support::SYNTHETIC_COMMIT_SHA.into()),
                    },
                )
                .await
                .unwrap()
                .into_model()
                .id;
                let overview = load(&db, &storage, &project).await.unwrap();
                assert!(!overview.unavailable);
                assert_eq!(overview.facts.len(), 2);
                assert_eq!(overview.facts[0].source, "Synthetic complaint line 14");
                assert_eq!(overview.outline[0].detail, "2 open");

                let run = store::notations::create(
                    &db,
                    &store::notations::NewNotation::new(complaint, person, project.id, "BEGIN"),
                )
                .await
                .unwrap();
                let state = "custom_text__venue";
                let question = store::questions::find_or_create(
                    &db,
                    &store::questions::NewQuestion::new(state, "Venue", "text"),
                )
                .await
                .unwrap();
                let answer = store::answers::NewAnswer::new(
                    question.id,
                    person,
                    store::answers::primitive("Example County"),
                )
                .in_notation(run.id, state);
                store::answers::record(&db, &answer).await.unwrap();
                store::test_support::seed_unpinned_project_template(
                    &db,
                    project.id,
                    "synthetic-unread",
                    "Unread Draft",
                    "person",
                    None,
                )
                .await;
                let overview = load(&db, &storage, &project).await.unwrap();
                assert!(overview.unavailable);
                assert_eq!(overview.facts.len(), 1);
                assert_eq!(overview.facts[0].label, "Which city?");
                assert_eq!(overview.outline[0].detail, "1 open");

                // Published Drafts count only the answers given to their own revision.
                let published = |revision: &str, bytes: &[u8]| {
                    Some(store::template_source::PublishedDraftTree {
                        revision: revision.into(),
                        files: vec![
                            ("..".into(), Vec::new()),
                            ("drafts/synthetic-complaint.md".into(), bytes.to_vec()),
                        ],
                    })
                };
                let read = |tree| summarize(&db, &storage, &project, tree, DraftOverview::default());
                let pinned = published(store::test_support::SYNTHETIC_COMMIT_SHA, text.as_bytes());
                let current = read(pinned).await.unwrap();
                assert!(!current.unavailable);
                assert_eq!(current.facts.len(), 1);
                assert_eq!(current.facts[0].label, "Which city?");
                assert_eq!(current.facts[0].source, "drafts/synthetic-complaint.md line 14");
                let later = read(published("another-revision", text.as_bytes())).await.unwrap();
                assert_eq!(later.facts.len(), 2);
                let unreadable = read(published("another-revision", b"\xff")).await.unwrap();
                assert!(unreadable.unavailable && unreadable.facts.is_empty());
                let pg = store::postgres::PostgresDb::application().await.unwrap();
                for table in ["template", "notation", "answer"] {
                    store::test_support::hide_table(&pg, table).await;
                    assert!(load(&db, &storage, &project).await.is_err());
                    store::test_support::restore_table(&pg, table).await;
                }
            })
            .await;
        }

        /// A matter whose repository sits on the configured forge, but whose Firm projects no forge
        /// identity, cannot verify its published Drafts: the overview says so rather than reading stale bodies.
        #[tokio::test]
        async fn a_forge_matter_without_a_projected_identity_is_unverified() {
            store::test_support::with_native_application_fixture(|db, _| async move {
                let storage: Arc<dyn cloud::StorageService> =
                    Arc::new(store::test_support::MemoryStorage::default());
                let mut project =
                    store::test_support::seed_project(&db, "Synthetic forge overview").await;
                project.firm_id = None;
                project.repository_url = Some("https://forge.example.com/synthetic/matter".into());
                std::env::set_var(
                    cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
                    "https://forge.example.com",
                );
                let overview = load(&db, &storage, &project).await.unwrap();
                std::env::remove_var(cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV);
                assert!(overview.unavailable);
            })
            .await;
        }
    }
}

#[cfg(feature = "server")]
pub(super) use server::load;

#[cfg(test)]
mod tests {
    use super::{DraftFinding, DraftOverview, DraftOverviewSection, DraftOverviewSectionProps};

    fn render(view: DraftOverview, outline: bool) -> String {
        dioxus_ssr::render_element(DraftOverviewSection(DraftOverviewSectionProps {
            view,
            outline,
        }))
    }

    fn finding(label: &str, href: Option<&str>) -> DraftFinding {
        DraftFinding {
            label: label.into(),
            source: "complaint.md line 4".into(),
            href: href.map(Into::into),
            detail: "Client answer needed".into(),
        }
    }

    #[test]
    fn each_section_lists_its_own_rows_with_their_source_lines() {
        let view = DraftOverview {
            facts: vec![
                finding("Which city?", Some("https://forge.example.com/a#L4")),
                finding("[INSERT DATE]", None),
            ],
            outline: vec![finding("I. First Cause of Action", None)],
            unavailable: false,
        };
        let facts = render(view.clone(), false);
        assert!(facts.contains(r#"data-section="open_facts""#), "{facts}");
        assert!(
            facts.contains(r#"<a href="https://forge.example.com/a#L4">complaint.md line 4</a>"#),
            "{facts}"
        );
        assert!(
            facts.contains("<span>complaint.md line 4</span>"),
            "{facts}"
        );
        assert!(!facts.contains("First Cause of Action"), "{facts}");
        let outline = render(view, true);
        assert!(outline.contains("Claims and defenses"), "{outline}");
        assert!(outline.contains("I. First Cause of Action"), "{outline}");
        assert!(!outline.contains("Which city?"), "{outline}");
    }

    #[test]
    fn an_empty_section_says_so_unless_a_draft_could_not_be_verified() {
        let empty = render(DraftOverview::default(), false);
        assert!(
            empty.contains("No open facts in the reviewed Drafts."),
            "{empty}"
        );
        let empty = render(DraftOverview::default(), true);
        assert!(empty.contains("No claims or defenses in the reviewed Drafts."));
        let unverified = render(
            DraftOverview {
                unavailable: true,
                ..DraftOverview::default()
            },
            false,
        );
        assert!(unverified.contains("Some Drafts could not be verified."));
        assert!(!unverified.contains("No open facts"), "{unverified}");
    }
}
