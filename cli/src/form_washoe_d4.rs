//! Fill the pinned Washoe D-4 joint petition as a private review copy.

use std::{collections::BTreeMap, fmt::Write as _, path::Path};

use anyhow::{anyhow, ensure, Context, Result};
use chrono::NaiveDate;
use lopdf::{Document, Object};
use serde::Deserialize;

pub(crate) const CODE: &str = forms::WASHOE_D4;
const APPENDIX_PAGE: u32 = 29;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    children: Vec<Child>,
    nevada_residency: bool,
    #[serde(default)]
    text_fields: BTreeMap<String, String>,
    #[serde(default)]
    checked_boxes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Child {
    name: String,
    born_on: NaiveDate,
    sex: Option<Sex>,
    residences: Vec<Residence>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Sex {
    Male,
    Female,
}

impl Sex {
    const fn label(self) -> &'static str {
        match self {
            Self::Male => "Male",
            Self::Female => "Female",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Residence {
    moved_on: NaiveDate,
    address: String,
    occupant: String,
    relationship: String,
}

pub(crate) fn is_d4(code: &str) -> bool {
    matches!(code, "washoe-d4" | CODE)
}

pub(crate) fn run(
    project: &str,
    source: &Path,
    answers: &Path,
    out: Option<&Path>,
) -> Result<String> {
    let form = forms::get(CODE)?.context("Washoe D-4 is missing from the forms registry")?;
    review(
        (&std::env::current_dir()?, form.pinned_sha256()),
        project,
        source,
        answers,
        out,
    )
}

/// Fill the blank `pin` admits for the Project checkout around `here`.
fn review(
    (here, pin): (&Path, &str),
    project: &str,
    source: &Path,
    answers: &Path,
    out: Option<&Path>,
) -> Result<String> {
    let manifest = local_project(here, project)?;
    let case = manifest
        .get("matter")
        .and_then(|matter| matter.get("case_number"))
        .and_then(serde_yaml::Value::as_str)
        .unwrap_or_default();
    let blank = std::fs::read(source).context("read the official Washoe D-4 blank")?;
    verify_source(&blank, pin)?;
    let answers = std::fs::read(answers).context("read the private D-4 Answers")?;
    let rendered = prepare_review(&blank, &read_answers(&answers)?, case)?;
    let path = super::form_command::write_review_copy("washoe-d4-", out, &rendered)?;
    Ok(format!(
        "Wrote Washoe D-4 counsel-review copy to {}",
        path.display()
    ))
}

fn verify_source(blank: &[u8], checksum: &str) -> Result<()> {
    forms::verify_sha256(checksum, blank).context("the Washoe D-4 source revision changed")
}

fn read_answers(answers: &[u8]) -> Result<Answers> {
    serde_yaml::from_slice(answers).map_err(|error| {
        // YAML diagnostics can include excerpts from private Answers.
        let location = error
            .location()
            .map_or_else(String::new, |at| format!(" at line {}", at.line()));
        anyhow!("check the D-4 Answers schema{location}")
    })
}

fn local_project(here: &Path, project: &str) -> Result<serde_yaml::Value> {
    let manifest = here
        .ancestors()
        .map(|root| root.join("navigator.yaml"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| anyhow!("run from the Project checkout"))?;
    let text = std::fs::read_to_string(manifest).context("read the Project manifest")?;
    let declaration = crate::projects::manifest::parse(&text)
        .map_err(|_| anyhow!("check the Project manifest"))?;
    ensure!(
        declaration.project.as_deref() == Some(project),
        "the checkout names another Project"
    );
    Ok(serde_yaml::from_str(&text).expect("invariant: a manifest that parsed is a YAML document"))
}

fn prepare_review(blank: &[u8], answers: &Answers, case: &str) -> Result<Vec<u8>> {
    pdf::validate_pdf(blank)?;
    let descriptions = pdf::acroform::field_descriptions(blank)?;
    let mut fields = BTreeMap::new();
    for (name, value) in &answers.text_fields {
        use pdf::acroform::FieldKind;
        let eligible = descriptions
            .get(name)
            .is_some_and(|field| field.kind == FieldKind::Text);
        ensure!(
            eligible,
            "the reviewed D-4 revision has no text field named {name}"
        );
        ensure!(
            !matches!(
                name.as_str(),
                "Date of Petitioner 1's signature" | "Date of Petitioner 2's signature"
            ),
            "leave the dates for the petitioners to enter when signing"
        );
        fields.insert(name.clone(), value.clone());
    }
    for name in &answers.checked_boxes {
        ensure!(
            descriptions
                .get(name)
                .is_some_and(|field| field.values.contains("Yes")),
            "the reviewed D-4 revision has no Yes checkbox named {name}"
        );
        fields.insert(name.clone(), "Yes".to_owned());
    }
    ensure!(
        !answers.children.is_empty(),
        "D-4 requires the minor children's residence information"
    );
    fields.insert("Case number".to_owned(), case.to_owned());
    for check in [39, 40, 44, 45, 52, 53, 60, 61] {
        fields.remove(&format!("Check Box{check}"));
    }
    let residency_checkbox = if answers.nevada_residency { 39 } else { 40 };
    fields.insert(format!("Check Box{residency_checkbox}"), "Yes".into());
    let continuation = add_children(&mut fields, &answers.children, case)?;
    let filled = pdf::fill_acroform(blank, &fields)
        .map_err(|_| anyhow!("a confirmed Answer does not match the pinned D-4 field layer"))?;
    match continuation {
        Some(pages) => insert_continuation(&filled, &pdf::render(&pages)?),
        None => Ok(filled),
    }
}

fn add_children(
    fields: &mut BTreeMap<String, String>,
    children: &[Child],
    case: &str,
) -> Result<Option<String>> {
    let mut continuation = String::new();
    for (index, child) in children.iter().enumerate() {
        let number = index + 1;
        ensure!(
            !child.name.trim().is_empty() && !child.residences.is_empty(),
            "child {number} needs a name and confirmed residence history"
        );
        if index < 3 {
            child_fields(fields, number, child);
        }
        let skip = if index < 3 { 3 } else { 0 };
        if let Some(extra) = child.residences.get(skip..).filter(|rows| !rows.is_empty()) {
            let name = pdf::escape_typst_markup(&child.name);
            let birth = child.born_on.format("%m/%d/%Y");
            let sex = child
                .sex
                .map_or(String::new(), |sex| format!(", {}", sex.label()));
            let _ = writeln!(
                continuation,
                "\n== Child {number}: {name}\n\nDate of birth: {birth}{sex}"
            );
            for row in extra {
                let moved = row.moved_on.format("%m/%d/%Y");
                let address = pdf::escape_typst_markup(&row.address);
                let occupant = pdf::escape_typst_markup(&row.occupant);
                let relationship = pdf::escape_typst_markup(&row.relationship);
                let _ = writeln!(
                    continuation,
                    "\n- Moved {moved}; address: {address}; lived with: {occupant}; relationship: {relationship}."
                );
            }
        }
    }
    if continuation.is_empty() {
        return Ok(None);
    }
    let case = pdf::escape_typst_markup(case);
    Ok(Some(format!(
        "#set page(paper: \"us-letter\", margin: 0.8in)\n= D-4 Joint Petition — Minor Children Continuation\n\nCase number: {case}\n{continuation}"
    )))
}

fn child_fields(fields: &mut BTreeMap<String, String>, number: usize, child: &Child) {
    fields.insert(format!("Child {number}'s name"), child.name.clone());
    fields.insert(
        format!("Child {number}'s date of birth"),
        child.born_on.format("%m/%d/%Y").to_string(),
    );
    if let Some(sex) = child.sex {
        let offset = usize::from(matches!(sex, Sex::Female));
        fields.insert(
            format!("Check Box{}", [44, 52, 60][number - 1] + offset),
            "Yes".into(),
        );
    }
    for (index, residence) in child.residences.iter().take(3).enumerate() {
        let suffix = "_".repeat(index);
        let address = if number == 3 && index > 0 {
            "addresss"
        } else {
            "address"
        };
        fields.insert(
            format!("Child {number}'s {address}{suffix}"),
            residence.address.clone(),
        );
        fields.insert(
            format!("Date Child {number} moved here{suffix}"),
            residence.moved_on.format("%m/%d/%Y").to_string(),
        );
        fields.insert(
            format!("People with whom Child {number} lived{suffix}"),
            residence.occupant.clone(),
        );
        fields.insert(
            format!("Relationship to Child {number}{suffix}"),
            residence.relationship.clone(),
        );
    }
}

fn insert_continuation(filled: &[u8], continuation: &[u8]) -> Result<Vec<u8>> {
    let original = Document::load_mem(filled)?;
    let original_pages = original.get_pages();
    let appendix = *original_pages
        .get(&APPENDIX_PAGE)
        .context("the Appendix A boundary is missing")?;
    let mut packet = Document::load_mem(&pdf::append_document(filled, continuation)?)?;
    let pages: Vec<_> = packet
        .get_pages()
        .into_values()
        .skip(original_pages.len())
        .collect();
    let first = *pages.first().context("the continuation has no pages")?;
    let root = packet
        .get_dictionary(first)?
        .get(b"Parent")?
        .as_reference()?;
    let siblings = packet
        .get_dictionary_mut(root)?
        .get_mut(b"Kids")?
        .as_array_mut()?;
    siblings.retain(|page| {
        page.as_reference()
            .ok()
            .is_none_or(|id| !pages.contains(&id))
    });

    let parent = packet
        .get_dictionary(appendix)?
        .get(b"Parent")?
        .as_reference()?;
    let siblings = packet
        .get_dictionary_mut(parent)?
        .get_mut(b"Kids")?
        .as_array_mut()?;
    let index = siblings
        .iter()
        .position(|page| page.as_reference().ok() == Some(appendix))
        .context("find Appendix A in the official page sequence")?;
    siblings.splice(index..index, pages.iter().copied().map(Object::Reference));
    for id in &pages {
        packet
            .get_dictionary_mut(*id)?
            .set("Parent", Object::Reference(parent));
    }
    let mut container = parent;
    let added = i64::try_from(pages.len())?;
    while container != root {
        let node = packet.get_dictionary_mut(container)?;
        let count = node.get(b"Count")?.as_i64()?;
        node.set("Count", count + added);
        container = node.get(b"Parent")?.as_reference()?;
    }
    let mut output = Vec::new();
    packet.save_to(&mut output)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fourth_child_gets_a_continuation_without_replacing_any_official_rows() {
        let children = (1..=4)
            .map(|number| Child {
                name: format!("Synthetic Child {number}"),
                born_on: "2021-07-11".parse().unwrap(),
                sex: None,
                residences: vec![Residence {
                    moved_on: "2021-10-12".parse().unwrap(),
                    address: format!("Synthetic address {number}"),
                    occupant: "Synthetic Parent".into(),
                    relationship: "Parent".into(),
                }],
            })
            .collect::<Vec<_>>();
        let mut fields = BTreeMap::new();
        let continuation = add_children(&mut fields, &children, "SYNTHETIC-42")
            .unwrap()
            .unwrap();
        assert_eq!(fields["Child 3's address"], "Synthetic address 3");
        assert!(!fields.contains_key("Child 4's name"));
        assert!(continuation.contains("Child 4: Synthetic Child 4"));
        assert!(continuation.contains("address: Synthetic address 4"));
    }

    fn residence(address: &str) -> Residence {
        Residence {
            moved_on: "2021-10-12".parse().unwrap(),
            address: address.into(),
            occupant: "Synthetic Parent".into(),
            relationship: "Parent".into(),
        }
    }

    fn child(name: &str, sex: Option<Sex>, residences: Vec<Residence>) -> Child {
        Child {
            name: name.into(),
            born_on: "2021-07-11".parse().unwrap(),
            sex,
            residences,
        }
    }

    #[test]
    fn sex_and_later_residences_fill_the_official_rows_before_any_continuation() {
        let children = [
            child("Synthetic Son", Some(Sex::Male), vec![residence("First")]),
            child(
                "Synthetic Daughter",
                Some(Sex::Female),
                vec![residence("Second")],
            ),
            child(
                "Synthetic Third",
                Some(Sex::Female),
                vec![residence("Third A"), residence("Third B")],
            ),
        ];
        let mut fields = BTreeMap::new();
        assert_eq!(
            add_children(&mut fields, &children, "SAMPLE-42").unwrap(),
            None
        );
        assert_eq!(fields["Check Box44"], "Yes");
        assert_eq!(fields["Check Box53"], "Yes");
        assert_eq!(fields["Check Box61"], "Yes");
        assert_eq!(fields["Child 3's addresss_"], "Third B");
        assert_eq!(fields["Date Child 3 moved here_"], "10/12/2021");

        let long = [child(
            "Synthetic Daughter",
            Some(Sex::Female),
            (1..=4).map(|n| residence(&format!("Home {n}"))).collect(),
        )];
        let continuation = add_children(&mut fields, &long, "SAMPLE-42")
            .unwrap()
            .unwrap();
        assert!(continuation.contains("Date of birth: 07/11/2021, Female"));
        assert!(continuation.contains("address: Home 4"));
        assert!(!continuation.contains("Home 3"));
        let son = [child("Synthetic Son", Some(Sex::Male), Vec::new())];
        assert!(add_children(&mut fields, &son, "SAMPLE-42")
            .unwrap_err()
            .to_string()
            .contains("child 1 needs a name"));
        assert_eq!(Sex::Male.label(), "Male");
    }

    #[test]
    fn a_review_without_a_continuation_refuses_unknown_fields_and_missing_children() {
        use pdf::acroform::FieldSpec;

        let mut fields = [
            "Case number",
            "Child 1's name",
            "Child 1's date of birth",
            "Child 1's address",
            "Date Child 1 moved here",
            "People with whom Child 1 lived",
            "Relationship to Child 1",
        ]
        .map(|name| FieldSpec::Text { name: name.into() })
        .to_vec();
        fields.push(FieldSpec::Checkbox {
            name: "Check Box40".into(),
            on_state: "Yes".into(),
        });
        let blank = pdf::acroform::blank_acroform_with(&fields);
        let mut answers = Answers {
            children: Vec::new(),
            nevada_residency: false,
            text_fields: BTreeMap::new(),
            checked_boxes: Vec::new(),
        };
        let refusal = |answers: &Answers| {
            prepare_review(&blank, answers, "SAMPLE-42")
                .unwrap_err()
                .to_string()
        };
        assert!(refusal(&answers).contains("minor children's residence"));
        answers.text_fields.insert("Unknown".into(), "x".into());
        assert!(refusal(&answers).contains("no text field named Unknown"));
        answers.text_fields.clear();
        answers.checked_boxes.push("Case number".into());
        assert!(refusal(&answers).contains("no Yes checkbox named Case number"));
        answers.checked_boxes.clear();
        answers
            .children
            .push(child("Synthetic Child", None, vec![residence("First")]));
        let numberless = pdf::acroform::blank_acroform_with(&fields[1..]);
        let error = prepare_review(&numberless, &answers, "SAMPLE-42").unwrap_err();
        assert!(error.to_string().contains("pinned D-4 field layer"));
        let review = prepare_review(&blank, &answers, "SAMPLE-42").unwrap();
        assert_eq!(
            pdf::acroform::read_field_value(&review, "Child 1's name").as_deref(),
            Some("Synthetic Child")
        );
        assert_eq!(Document::load_mem(&review).unwrap().get_pages().len(), 1);
    }

    #[test]
    fn the_command_refuses_a_blank_that_is_not_the_pinned_revision() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_command_refuses_a_blank_that_is_not_the_pinned_revision"
        )) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("navigator.yaml"),
            "project:\n  name: sample\n  host: navigator.example.test\nmatter:\n  case_number: SAMPLE-42\n",
        )
        .unwrap();
        let source = temp.path().join("blank.pdf");
        let answers = temp.path().join("answers.yaml");
        std::env::set_current_dir(temp.path()).unwrap();
        assert!(run("sample", &source, &answers, None)
            .unwrap_err()
            .to_string()
            .contains("official Washoe D-4 blank"));
        std::fs::write(&source, b"changed synthetic blank").unwrap();
        assert!(run("sample", &source, &answers, None)
            .unwrap_err()
            .to_string()
            .contains("source revision changed"));
        assert!(is_d4("washoe-d4") && is_d4(CODE) && !is_d4("other"));
    }

    fn reviewed_blank(fields: &[pdf::acroform::FieldSpec]) -> (Vec<u8>, lopdf::ObjectId) {
        use lopdf::dictionary;

        let mut blank = Document::load_mem(&pdf::acroform::blank_acroform_with(fields)).unwrap();
        let first = blank.get_pages()[&1];
        let root = blank
            .get_dictionary(first)
            .unwrap()
            .get(b"Parent")
            .unwrap()
            .as_reference()
            .unwrap();
        let mut ids = vec![first];
        for _ in 2..=35 {
            ids.push(blank.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(root),
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            }));
        }
        let appendix = blank.add_object(dictionary! {
            "Type" => "Pages",
            "Parent" => Object::Reference(root),
            "Kids" => ids[28..].iter().copied().map(Object::Reference).collect::<Vec<_>>(),
            "Count" => 7,
        });
        for id in &ids[28..] {
            blank
                .get_dictionary_mut(*id)
                .unwrap()
                .set("Parent", appendix);
        }
        let pages = blank.get_dictionary_mut(root).unwrap();
        pages.set(
            "Kids",
            ids[..28]
                .iter()
                .copied()
                .chain([appendix])
                .map(Object::Reference)
                .collect::<Vec<_>>(),
        );
        pages.set("Count", 35);
        let mut bytes = Vec::new();
        blank.save_to(&mut bytes).unwrap();
        (bytes, ids[28])
    }

    #[test]
    fn local_project_and_answers_gates_refuse_another_project_and_keep_private_errors_generic() {
        let temp = tempfile::tempdir().unwrap();
        let nested = temp.path().join("documents");
        std::fs::create_dir(&nested).unwrap();
        let manifest = temp.path().join("navigator.yaml");
        assert!(local_project(&nested, "sample")
            .unwrap_err()
            .to_string()
            .contains("checkout"));
        std::fs::write(
            &manifest,
            "project:\n  name: sample\n  host: navigator.example.test\nmatter:\n  case_number: SAMPLE-42\n",
        )
        .unwrap();
        let declaration = local_project(&nested, "sample").unwrap();
        assert_eq!(
            declaration["matter"]["case_number"].as_str(),
            Some("SAMPLE-42")
        );
        assert!(local_project(&nested, "other")
            .unwrap_err()
            .to_string()
            .contains("another Project"));
        let twice = "project:\n  name: sample\nnotes: 1\nnotes: 2\n";
        for unreadable in ["project: [", twice] {
            std::fs::write(&manifest, unreadable).unwrap();
            let error = local_project(&nested, "sample").unwrap_err().to_string();
            assert!(error.contains("Project manifest"), "{error}");
        }

        let disclosure = read_answers(b"children: []\nnevada_residency: SyntheticPrivateMarker")
            .err()
            .unwrap()
            .to_string();
        assert!(disclosure.contains("Answers schema at line"));
        assert!(!disclosure.contains("SyntheticPrivateMarker"));
        assert!(verify_source(
            b"changed synthetic blank",
            forms::get(CODE).unwrap().unwrap().pinned_sha256()
        )
        .unwrap_err()
        .to_string()
        .contains("source revision changed"));
    }

    #[test]
    fn the_review_copy_keeps_worksheet_fields_and_inserts_the_continuation_before_appendix_a() {
        use pdf::acroform::FieldSpec;

        let children = (1..=4)
            .map(|number| Child {
                name: format!("Synthetic Child {number}"),
                born_on: "2021-07-11".parse().unwrap(),
                sex: None,
                residences: vec![Residence {
                    moved_on: "2021-10-12".parse().unwrap(),
                    address: format!("Synthetic address {number}"),
                    occupant: "Synthetic Parent".into(),
                    relationship: "Parent".into(),
                }],
            })
            .collect::<Vec<_>>();
        let worksheet = "Parent 1's TOTAL gross monthly income_zz";
        let mut names = BTreeMap::new();
        add_children(&mut names, &children, "SAMPLE-42").unwrap();
        let mut fields = names
            .into_keys()
            .chain(["Case number".into(), worksheet.into()])
            .map(|name| FieldSpec::Text { name })
            .collect::<Vec<_>>();
        fields.push(FieldSpec::Checkbox {
            name: "Check Box39".into(),
            on_state: "Yes".into(),
        });
        fields.push(FieldSpec::Text {
            name: "Date of Petitioner 1's signature".into(),
        });
        let (blank, appendix) = reviewed_blank(&fields);
        verify_source(&blank, &forms::sha256_hex(&blank)).unwrap();
        let fixture = serde_json::json!({
            "children": children.iter().map(|child| serde_json::json!({
                "name": child.name,
                "born_on": child.born_on,
                "residences": [{
                    "moved_on": child.residences[0].moved_on,
                    "address": child.residences[0].address,
                    "occupant": child.residences[0].occupant,
                    "relationship": child.residences[0].relationship
                }]
            })).collect::<Vec<_>>(),
            "nevada_residency": true,
            "text_fields": { (worksheet): "4200" },
            "checked_boxes": ["Check Box39"]
        });
        let mut answers = read_answers(&serde_json::to_vec(&fixture).unwrap()).unwrap();
        answers.text_fields.insert(
            "Date of Petitioner 1's signature".into(),
            "07/12/2026".into(),
        );
        assert!(prepare_review(&blank, &answers, "SAMPLE-42")
            .unwrap_err()
            .to_string()
            .contains("when signing"));
        answers
            .text_fields
            .remove("Date of Petitioner 1's signature");
        let review = prepare_review(&blank, &answers, "SAMPLE-42").unwrap();
        let saved = Document::load_mem(&review).unwrap();
        let pages = saved.get_pages();
        assert_eq!(pages.len(), 36);
        assert_eq!(pages[&30], appendix);
        assert_eq!(
            pdf::acroform::read_field_value(&review, worksheet).as_deref(),
            Some("4200")
        );
        assert_eq!(
            pdf::passage::occurrence_count(&review, "Synthetic Child 4").unwrap(),
            1
        );

        // The command writes that copy with the checkout's case number.
        let checkout = tempfile::tempdir().unwrap();
        let at = |name: &str| checkout.path().join(name);
        std::fs::write(
            at("navigator.yaml"),
            "project:\n  name: sample\n  host: navigator.example.test\nmatter:\n  case_number: SAMPLE-42\n",
        )
        .unwrap();
        std::fs::write(at("blank.pdf"), &blank).unwrap();
        let pin = forms::sha256_hex(&blank);
        let out = at("review.pdf");
        let write = || {
            super::review(
                (checkout.path(), &pin),
                "sample",
                &at("blank.pdf"),
                &at("answers.json"),
                Some(&out),
            )
        };
        assert!(write().unwrap_err().to_string().contains("private D-4"));
        std::fs::write(at("answers.json"), serde_json::to_vec(&fixture).unwrap()).unwrap();
        assert!(write().unwrap().ends_with("review.pdf"));
        let written = std::fs::read(&out).unwrap();
        assert_eq!(
            pdf::acroform::read_field_value(&written, "Case number").as_deref(),
            Some("SAMPLE-42")
        );
    }
}
