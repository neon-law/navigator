//! The saved questionnaire answers file: one `state: value` YAML pair per
//! answered question, written by `--save-answers` and read by
//! `--answers-from` / `--answers-file`. A notation's interpolated fields are
//! a pure function of its filed answers, so a second notation prefilled from
//! a first one's file renders identical fields — the round trip
//! `--save-answers` and `--answers-from` close.
//!
//! Answers with no `state_name` (provenance-only rows the walker wrote for
//! questions outside the chain) have no state to key them and are skipped on
//! save; a state answered more than once keeps the last filed value.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;

/// One filed answer, in the shape `GET /app/api/notations/:id/answers`
/// returns. A local mirror of `remote::NotationAnswer` so this module stays
/// pure and unit-testable without an HTTP door.
#[derive(Debug, serde::Deserialize, Serialize)]
pub struct FiledAnswer {
    pub state_name: Option<String>,
    pub value: serde_json::Value,
}

/// Serialize filed answers to the on-disk `state: value` YAML map.
///
/// # Errors
///
/// Answers with no `state_name` are skipped; a state answered more than once
/// keeps the last filed value.
pub fn answers_to_yaml(answers: &[FiledAnswer]) -> Result<String> {
    let mut map = BTreeMap::new();
    for answer in answers {
        let Some(state) = answer.state_name.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let value = serde_yaml::to_value(&answer.value).map_err(|error| {
            anyhow::anyhow!("answer for `{state}` is not representable: {error}")
        })?;
        map.insert(state.to_string(), value);
    }
    serde_yaml::to_string(&map).context("serialize answers file")
}

/// Write filed answers to `path` as the `state: value` YAML map.
///
/// Returns how many states were saved.
///
/// # Errors
///
/// Serialization or file-write failures surface with the path named.
pub fn save_answers_file(path: &Path, answers: &[FiledAnswer]) -> Result<usize> {
    let yaml = answers_to_yaml(answers)?;
    std::fs::write(path, &yaml)
        .with_context(|| format!("write answers file {}", path.display()))?;
    Ok(answers
        .iter()
        .filter_map(|a| a.state_name.as_deref().filter(|s| !s.is_empty()))
        .count())
}

/// The parsed `state: value` map `--answers-from` / `--answers-file` reads.
pub type SavedAnswers = BTreeMap<String, serde_yaml::Value>;

/// Full answers-file shape for `--help`. Terminal headlines stop at the first
/// colon, so this text is attached with `after_long_help` and is not shortened.
pub const ANSWERS_FILE_HELP: &str = "\
Answers file shape

The file is one YAML map. Each key is a question code. Each value is that question's answer.
`site notation answers --save-answers` writes this map. `site notation fill --answers-from` reads it.

A single-choice question uses the choice value:

  custom_single_choice__governing_law: nevada

A text question uses the text:

  client_full_name: Ada Example

A schedule uses a list of row maps:

  schedule__items:
    - {label: Alpha}
    - {label: Beta}
";

/// Read and parse a saved answers file.
///
/// # Errors
///
/// A missing file, invalid YAML, or a document that is not a mapping fails
/// with the path and the expected shape named — a malformed file must stop
/// the prefill, never silently drop answers.
pub fn load_answers_file(path: &Path) -> Result<SavedAnswers> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read answers file {}", path.display()))?;
    let value: serde_yaml::Value = serde_yaml::from_str(&text)
        .with_context(|| format!("parse answers file {} as YAML", path.display()))?;
    let serde_yaml::Value::Mapping(map) = value else {
        anyhow::bail!(
            "answers file {} must be a `state: value` map (as `--save-answers` writes), got {}",
            path.display(),
            yaml_kind(&value),
        );
    };
    let mut saved = SavedAnswers::new();
    for (key, value) in map {
        let Some(state) = key.as_str() else {
            anyhow::bail!("answers file {} has a non-string state key; every key must be a question code like `entity__company`", path.display());
        };
        saved.insert(state.to_string(), value);
    }
    Ok(saved)
}

pub(crate) struct PdfAnswers {
    pub(crate) values: Vec<(String, String)>,
    pub(crate) sources: BTreeMap<String, &'static str>,
}

impl PdfAnswers {
    pub(crate) fn with_overrides(
        mut fields: BTreeMap<String, String>,
        mut sources: BTreeMap<String, &'static str>,
        overrides: Vec<(String, String)>,
    ) -> Self {
        for (field, value) in overrides {
            let source = if fields.insert(field.clone(), value).is_some() {
                "--answer override"
            } else {
                "--answer"
            };
            sources.insert(field, source);
        }
        Self {
            values: fields.into_iter().collect(),
            sources,
        }
    }
}

/// Read scalars, record properties, and people rows for PDF rendering.
pub(crate) fn pdf_answers(path: &Path, overrides: Vec<(String, String)>) -> Result<PdfAnswers> {
    let fields = pdf_fields(load_answers_file(path)?)?;
    let sources = fields
        .keys()
        .map(|field| (field.clone(), "local Answers file"))
        .collect();
    Ok(PdfAnswers::with_overrides(fields, sources, overrides))
}

#[must_use]
pub fn pdf_placeholders(text: &str) -> std::collections::BTreeSet<&str> {
    text.split("{{")
        .skip(1)
        .filter_map(|part| part.split_once("}}"))
        .map(|(field, _)| field.trim())
        .filter(|field| {
            !field.is_empty()
                && field
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.'))
        })
        .collect()
}

pub(crate) fn report_pdf_sources(
    placeholders: std::collections::BTreeSet<&str>,
    sources: &BTreeMap<String, &str>,
    firm_name_resolved: bool,
) {
    for field in placeholders {
        let source = pdf_answer_source(field, sources, firm_name_resolved);
        eprintln!("navigator: {field} — {source}");
    }
}

fn pdf_answer_source<'a>(
    field: &str,
    sources: &BTreeMap<String, &'a str>,
    firm_name_resolved: bool,
) -> &'a str {
    sources.get(field).copied().unwrap_or_else(|| {
        if firm_name_resolved && field == "firm.legal_name" {
            "Firm identity"
        } else if field.starts_with("project__") || field.starts_with("entity__client") {
            "unanswered; check the Project store or provide --answer"
        } else if field.starts_with("person__client_dri")
            || field.starts_with("person__firm_attorney")
        {
            "unanswered; check the manifest and Project participation or provide --answer"
        } else {
            "unanswered; use saved Answers or provide --answer"
        }
    })
}

pub fn pdf_fields(saved: SavedAnswers) -> Result<BTreeMap<String, String>> {
    let mut fields = BTreeMap::new();
    for (state, saved) in saved {
        let value = saved.get("value").unwrap_or(&saved);
        match value {
            serde_yaml::Value::Mapping(properties) => {
                fields.extend(
                    pdf_record(&state, properties)?
                        .into_iter()
                        .map(|(key, text)| (format!("{state}.{key}"), text)),
                );
            }
            serde_yaml::Value::Sequence(rows) => {
                let rows = rows
                    .iter()
                    .enumerate()
                    .map(|(index, row)| {
                        let path = format!("{state}.{index}");
                        let properties = row.as_mapping().with_context(|| {
                            format!("PDF answer `{path}` needs a map of scalar properties")
                        })?;
                        pdf_record(&path, properties)
                    })
                    .collect::<Result<Vec<_>>>()?;
                fields.insert(state.clone(), serde_json::to_string(&rows)?);
            }
            _ => {
                fields.insert(
                    state.clone(),
                    saved_scalar(value)
                        .with_context(|| format!("read saved Answer for `{state}`"))?,
                );
            }
        }
        for property in ["id", "name"] {
            if let Some(value) = saved.get(property) {
                fields.insert(format!("{state}.{property}"), saved_scalar(value)?);
            }
        }
    }
    Ok(fields)
}

fn pdf_record<'a>(
    path: &str,
    properties: &'a serde_yaml::Mapping,
) -> Result<BTreeMap<&'a str, String>> {
    properties
        .iter()
        .map(|(key, value)| {
            let key = key
                .as_str()
                .with_context(|| format!("PDF answer `{path}` needs text property names"))?;
            let text =
                saved_scalar(value).with_context(|| format!("read PDF answer `{path}.{key}`"))?;
            Ok((key, text))
        })
        .collect()
}

/// The scalar text of a saved answer, as the step route's `value` field
/// accepts. Non-scalar saved values (a `people_list` row set or a schedule
/// table) have no single form field and are refused — prefill walks scalar
/// questions; an aggregate question must be answered interactively.
///
/// # Errors
///
/// A saved value that is not a string, number, or boolean.
pub fn saved_scalar(value: &serde_yaml::Value) -> Result<String> {
    match value {
        serde_yaml::Value::String(text) => Ok(text.clone()),
        serde_yaml::Value::Number(number) => Ok(number.to_string()),
        serde_yaml::Value::Bool(flag) => Ok(flag.to_string()),
        other => Err(anyhow::anyhow!(
            "saved answer is a {}; the step route takes a scalar — answer this question interactively",
            yaml_kind(other),
        )),
    }
}

fn yaml_kind(value: &serde_yaml::Value) -> &'static str {
    match value {
        serde_yaml::Value::Null => "null",
        serde_yaml::Value::Bool(_) => "boolean",
        serde_yaml::Value::Number(_) => "number",
        serde_yaml::Value::String(_) => "string",
        serde_yaml::Value::Sequence(_) => "list",
        serde_yaml::Value::Mapping(_) | serde_yaml::Value::Tagged(_) => "map",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pdf_source_report_tracks_firm_name_resolution() {
        let field = "firm.legal_name";
        let mut sources = std::collections::BTreeMap::new();
        assert_eq!(
            super::pdf_answer_source(field, &sources, true),
            "Firm identity"
        );
        assert!(super::pdf_answer_source(field, &sources, false).starts_with("unanswered"));
        sources.insert(field.to_string(), "--answer");
        assert_eq!(super::pdf_answer_source(field, &sources, true), "--answer");
        assert!(super::pdf_answer_source("other", &sources, true).starts_with("unanswered"));
        // An unanswered field names where its answer normally comes from.
        for (field, origin) in [
            ("project__matter.name", "check the Project store"),
            ("entity__client.name", "check the Project store"),
            (
                "person__client_dri.email",
                "check the manifest and Project participation",
            ),
            (
                "person__firm_attorney.name",
                "check the manifest and Project participation",
            ),
            ("custom_text__note", "use saved Answers"),
        ] {
            let source = super::pdf_answer_source(field, &sources, true);
            assert!(source.contains(origin), "{field}: {source}");
        }
    }

    use super::{answers_to_yaml, load_answers_file, save_answers_file, saved_scalar};
    use serde_json::json;
    use std::path::Path;

    fn filed_answer(state: Option<&str>, value: serde_json::Value) -> super::FiledAnswer {
        super::FiledAnswer {
            state_name: state.map(str::to_string),
            value,
        }
    }

    #[test]
    fn pdf_yaml_answers_preserve_reference_fields_and_explicit_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.yaml");
        std::fs::write(
            &path,
            "governing_law: Nevada\nclient: { value: Example, name: Example, id: example-id }\n",
        )
        .unwrap();
        let answers =
            super::pdf_answers(&path, vec![("governing_law".into(), "Oregon".into())]).unwrap();
        let fields: std::collections::BTreeMap<_, _> = answers.values.into_iter().collect();
        assert_eq!(answers.sources["governing_law"], "--answer override");
        assert_eq!(answers.sources["client.id"], "local Answers file");
        assert_eq!(fields["governing_law"], "Oregon");
        assert_eq!(fields["client"], "Example");
        assert_eq!(fields["client.id"], "example-id");
        assert_eq!(fields["client.name"], "Example");
        std::fs::write(&path, "[").unwrap();
        assert!(super::pdf_answers(&path, Vec::new()).is_err());
    }

    #[test]
    fn answers_write_a_state_value_map_and_read_back_identical() {
        let answers = vec![
            filed_answer(Some("person__client"), json!("Libra Example")),
            filed_answer(Some("entity__company"), json!("Example Holdings LLC")),
            filed_answer(Some("usd__fee"), json!(2500)),
        ];
        let yaml = answers_to_yaml(&answers).unwrap();
        let parsed: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
        let map = parsed.as_mapping().unwrap();
        assert_eq!(map.len(), 3);
        assert_eq!(
            saved_scalar(&map["person__client"]).unwrap(),
            "Libra Example"
        );
        assert_eq!(saved_scalar(&map["usd__fee"]).unwrap(), "2500");
    }

    #[test]
    fn a_state_answered_twice_keeps_the_last_filed_value() {
        let answers = vec![
            filed_answer(Some("person__client"), json!("Earlier")),
            filed_answer(Some("person__client"), json!("Later")),
        ];
        let yaml = answers_to_yaml(&answers).unwrap();
        assert!(yaml.contains("Later"));
        assert!(!yaml.contains("Earlier"));
    }

    #[test]
    fn answers_without_a_state_name_are_skipped() {
        let answers = vec![filed_answer(None, json!("orphan"))];
        let yaml = answers_to_yaml(&answers).unwrap();
        assert_eq!(yaml.trim(), "{}");
    }

    #[test]
    fn a_malformed_answers_file_names_the_path_and_the_expected_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.yaml");
        std::fs::write(&path, "- just\n- a\n- list\n").unwrap();
        let error = load_answers_file(&path).unwrap_err().to_string();
        assert!(error.contains(path.display().to_string().as_str()));
        assert!(error.contains("state: value"));
    }

    #[test]
    fn an_unparseable_answers_file_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.yaml");
        std::fs::write(&path, "state: [unclosed\n").unwrap();
        let error = load_answers_file(&path).unwrap_err().to_string();
        assert!(error.contains("parse answers file"));
    }

    #[test]
    fn a_missing_answers_file_names_the_path() {
        let error = load_answers_file(Path::new("/nonexistent/answers.yaml"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("read answers file"));
    }

    #[test]
    fn a_non_string_state_key_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.yaml");
        std::fs::write(&path, "1: value\n").unwrap();
        let error = load_answers_file(&path).unwrap_err().to_string();
        assert!(error.contains("non-string state key"));
    }

    #[test]
    fn save_and_load_round_trip_the_same_map() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.yaml");
        let answers = vec![
            filed_answer(Some("person__client"), json!("P001 Client")),
            filed_answer(Some("custom_text__notes"), json!("")),
        ];
        let saved_count = save_answers_file(&path, &answers).unwrap();
        assert_eq!(saved_count, 2);
        let loaded = load_answers_file(&path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(
            saved_scalar(&loaded["person__client"]).unwrap(),
            "P001 Client"
        );
        assert_eq!(saved_scalar(&loaded["custom_text__notes"]).unwrap(), "");
    }

    #[test]
    fn a_non_scalar_saved_value_is_refused_with_its_kind_named() {
        let value: serde_yaml::Value = serde_yaml::from_str("rows:\n  - one\n  - two").unwrap();
        let map = value.as_mapping().unwrap();
        let rows = map.get(serde_yaml::Value::from("rows")).unwrap();
        let error = saved_scalar(rows).unwrap_err().to_string();
        assert!(error.contains("list"));
        let kind_named = |yaml: &str| {
            let value: serde_yaml::Value = serde_yaml::from_str(yaml).unwrap();
            saved_scalar(&value).unwrap_err().to_string()
        };
        assert!(kind_named("~").contains("saved answer is a null"));
        assert!(kind_named("{a: b}").contains("saved answer is a map"));
        assert!(kind_named("!tagged value").contains("saved answer is a map"));
        assert_eq!(
            saved_scalar(&serde_yaml::Value::from(true)).unwrap(),
            "true"
        );
        assert_eq!(saved_scalar(&serde_yaml::Value::from(7)).unwrap(), "7");
    }

    #[test]
    fn an_answers_file_holding_one_scalar_is_refused_with_its_kind_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.yaml");
        for (yaml, kind) in [("true", "boolean"), ("7", "number"), ("text", "string")] {
            std::fs::write(&path, yaml).unwrap();
            let error = load_answers_file(&path).unwrap_err().to_string();
            assert!(error.ends_with(kind));
        }
    }

    fn saved(yaml: &str) -> super::SavedAnswers {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("answers.yaml");
        std::fs::write(&path, yaml).unwrap();
        super::load_answers_file(&path).unwrap()
    }

    #[test]
    fn pdf_fields_flatten_records_rows_and_picker_properties() {
        let fields = super::pdf_fields(saved(
            "petitioner:\n  value:\n    name: Alex Example\n    age: 41\n\
             children:\n  - name: Sam Example\n    minor: true\n\
             county:\n  value: King\n  id: county-7\n  name: King County\n",
        ))
        .unwrap();
        assert_eq!(fields["petitioner.name"], "Alex Example");
        assert_eq!(fields["petitioner.age"], "41");
        assert_eq!(
            fields["children"],
            r#"[{"minor":"true","name":"Sam Example"}]"#
        );
        assert_eq!(fields["county"], "King");
        assert_eq!(fields["county.id"], "county-7");
        assert_eq!(fields["county.name"], "King County");

        let schedule = super::pdf_fields(saved(
            "schedule__items:\n  - {label: \"Alpha\"}\n  - {label: \"Beta\"}\n",
        ))
        .unwrap();
        assert_eq!(
            schedule["schedule__items"],
            r#"[{"label":"Alpha"},{"label":"Beta"}]"#
        );

        for (yaml, expected) in [
            ("rows:\n  - plain\n", "needs a map of scalar properties"),
            (
                "record:\n  value:\n    7: seven\n",
                "needs text property names",
            ),
            (
                "record:\n  value:\n    nested: [a]\n",
                "read PDF answer `record.nested`",
            ),
            ("blank: null\n", "read saved Answer for `blank`"),
        ] {
            let error = super::pdf_fields(saved(yaml)).unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn an_answers_file_that_cannot_be_written_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let error = super::save_answers_file(dir.path(), &[]).unwrap_err();
        assert!(
            error.to_string().starts_with("write answers file"),
            "{error}"
        );
    }

    /// The refusal tells the lawyer which kind of value it could not send.
    #[test]
    fn an_answer_with_no_form_field_is_refused_by_kind() {
        use serde_yaml::Value;
        for (value, kind) in [
            (Value::Null, "null"),
            (Value::Sequence(Vec::new()), "list"),
            (Value::Mapping(serde_yaml::Mapping::new()), "map"),
        ] {
            let refusal = saved_scalar(&value).unwrap_err().to_string();
            assert!(refusal.contains(&format!("saved answer is a {kind};")));
        }
    }
}
