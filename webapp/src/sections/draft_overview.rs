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
            Marker::Placeholder(state) => {
                form.states.contains_key(state) && !answered.contains(state.as_str())
            }
            _ => true,
        }
    }

    fn describe(finding: &Finding, form: &Questionnaire) -> (String, String) {
        if let Marker::Placeholder(state) = &finding.marker {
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
    }
}

#[cfg(feature = "server")]
pub(super) use server::load;
