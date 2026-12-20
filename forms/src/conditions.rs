//! Named Boolean values derived from questionnaire answers.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Expression {
    Name(String),
    All(All),
    Any(Any),
    Not(Not),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct All {
    all_of: Vec<Expression>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Any {
    any_of: Vec<Expression>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Not {
    not: Box<Expression>,
}

#[derive(Debug, Default, Deserialize)]
struct Definition {
    #[serde(default)]
    conditions: BTreeMap<String, Expression>,
}

fn definition(yaml: &str) -> Result<Definition, String> {
    if yaml.lines().any(|line| line.starts_with("conditions:")) {
        serde_yaml::from_str(yaml).map_err(|error| format!("invalid conditions: {error}"))
    } else {
        Ok(Definition::default())
    }
}

impl Expression {
    fn operands(&self, names: &mut BTreeSet<String>) -> Result<(), String> {
        let items = match self {
            Self::Name(name) => {
                names.insert(name.clone());
                return Ok(());
            }
            Self::Not(inner) => return inner.not.operands(names),
            Self::All(inner) => &inner.all_of,
            Self::Any(inner) => &inner.any_of,
        };
        if items.is_empty() {
            return Err("a condition needs at least one operand".into());
        }
        for item in items {
            item.operands(names)?;
        }
        Ok(())
    }

    fn evaluate(&self, values: &BTreeMap<String, String>) -> Option<bool> {
        match self {
            Self::Name(name) => match values.get(name)?.as_str() {
                "true" | "yes" => Some(true),
                "false" | "no" => Some(false),
                _ => None,
            },
            Self::All(inner) => inner.all_of.iter().try_fold(true, |current, item| {
                item.evaluate(values).map(|value| current && value)
            }),
            Self::Any(inner) => inner.any_of.iter().try_fold(false, |current, item| {
                item.evaluate(values).map(|value| current || value)
            }),
            Self::Not(inner) => inner.not.evaluate(values).map(|value| !value),
        }
    }
}

fn dependencies(definition: &Definition) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    definition
        .conditions
        .iter()
        .map(|(name, expression)| {
            let mut operands = BTreeSet::new();
            expression.operands(&mut operands)?;
            Ok((name.clone(), operands))
        })
        .collect()
}

fn evaluation_order(
    dependencies: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<&str>, String> {
    let mut remaining: BTreeSet<_> = dependencies.keys().map(String::as_str).collect();
    let mut ordered = Vec::with_capacity(remaining.len());
    while !remaining.is_empty() {
        let next = remaining
            .iter()
            .copied()
            .find(|name| {
                !dependencies[*name]
                    .iter()
                    .any(|operand| remaining.contains(operand.as_str()))
            })
            .ok_or_else(|| format!("cyclic condition references: {remaining:?}"))?;
        remaining.remove(next);
        ordered.push(next);
    }
    Ok(ordered)
}

/// Validate and expand the questionnaire states read by named conditions.
pub fn validate_reads(
    yaml: &str,
    states: &BTreeMap<String, BTreeMap<String, String>>,
    read: &mut BTreeSet<String>,
) -> Result<(), String> {
    let dependencies = dependencies(&definition(yaml)?)?;
    for (name, operands) in &dependencies {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            || name.contains("__")
            || states.contains_key(name)
        {
            return Err(format!("invalid or conflicting condition name `{name}`"));
        }
        for operand in operands {
            let declared_boolean =
                operand.starts_with("custom_yes_no__") && states.contains_key(operand);
            if !(declared_boolean || dependencies.contains_key(operand)) {
                return Err(format!("condition `{name}` operand `{operand}` is not a declared Boolean state or condition"));
            }
        }
    }
    for name in evaluation_order(&dependencies)?.into_iter().rev() {
        if !read.contains(name) {
            return Err(format!("condition `{name}` is never read by the body"));
        }
        read.extend(dependencies[name].iter().cloned());
    }
    Ok(())
}

/// Declared condition names in `yaml`. Parse failures yield an empty set.
#[must_use]
pub fn declared(yaml: &str) -> BTreeSet<String> {
    definition(yaml)
        .ok()
        .map(|definition| definition.conditions.into_keys().collect())
        .unwrap_or_default()
}

/// One eligibility-checklist row: an operand answer or a derived result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecklistRow {
    pub label: String,
    pub detail: String,
    pub status: String,
}

/// Each operand element and each derived result, in declaration order.
#[must_use]
pub fn checklist(yaml: &str, answers: &BTreeMap<String, String>) -> Vec<ChecklistRow> {
    let Ok(definition) = definition(yaml) else {
        return Vec::new();
    };
    let derived = values(yaml, answers);
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, expression) in &definition.conditions {
        let mut leaves = Vec::new();
        leaf_states(expression, &definition, &mut leaves, &mut BTreeSet::new());
        for state in leaves {
            if !seen.insert(state.clone()) {
                continue;
            }
            let detail = answers.get(&state).cloned().unwrap_or_default();
            rows.push(ChecklistRow {
                status: element_status(&detail).into(),
                label: state,
                detail,
            });
        }
        let result = derived.get(name).cloned().unwrap_or_default();
        rows.push(ChecklistRow {
            status: result_status(&result).into(),
            label: name.clone(),
            detail: result,
        });
    }
    rows
}

fn leaf_states(
    expression: &Expression,
    definition: &Definition,
    out: &mut Vec<String>,
    walking: &mut BTreeSet<String>,
) {
    match expression {
        Expression::Name(name) => {
            if let Some(inner) = definition.conditions.get(name) {
                if walking.insert(name.clone()) {
                    leaf_states(inner, definition, out, walking);
                    walking.remove(name);
                }
            } else if !out.iter().any(|state| state == name) {
                out.push(name.clone());
            }
        }
        Expression::Not(inner) => leaf_states(&inner.not, definition, out, walking),
        Expression::All(inner) => {
            for item in &inner.all_of {
                leaf_states(item, definition, out, walking);
            }
        }
        Expression::Any(inner) => {
            for item in &inner.any_of {
                leaf_states(item, definition, out, walking);
            }
        }
    }
}

fn element_status(value: &str) -> &'static str {
    match value {
        "true" | "yes" => "Yes",
        "false" | "no" => "No",
        _ => "Open",
    }
}

fn result_status(value: &str) -> &'static str {
    match value {
        "true" => "Met",
        "false" => "Not met",
        _ => "Open",
    }
}

/// Derive render values from stored answers. An incomplete expression returns
/// an empty value under its name, so submitted answers cannot supply a value
/// for a condition.
#[must_use]
pub fn values(yaml: &str, answers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let Ok(definition) = definition(yaml) else {
        return BTreeMap::new();
    };
    let Ok(dependencies) = dependencies(&definition) else {
        return BTreeMap::new();
    };
    let mut values = answers.clone();
    for name in dependencies.keys() {
        values.remove(name);
    }
    let Ok(ordered) = evaluation_order(&dependencies) else {
        return BTreeMap::new();
    };
    let mut derived = BTreeMap::new();
    for name in ordered {
        let value = definition.conditions[name]
            .evaluate(&values)
            .map_or_else(String::new, |value| value.to_string());
        values.insert(name.into(), value.clone());
        derived.insert(name.into(), value);
    }
    derived
}

#[cfg(test)]
mod tests {
    use super::{checklist, validate_reads, values};
    use std::collections::{BTreeMap, BTreeSet};

    const YAML: &str = "conditions:\n  result:\n    all_of: [custom_yes_no__first, {any_of: [other, {not: custom_yes_no__third}]}]\n  other: custom_yes_no__second\n";

    #[test]
    fn renders_nested_values_without_treating_unanswered_questions_as_false() {
        let mut answers = BTreeMap::from([
            ("custom_yes_no__first".into(), "yes".into()),
            ("custom_yes_no__second".into(), "false".into()),
            ("result".into(), "true".into()),
        ]);
        assert_eq!(values(YAML, &answers)["result"], "");
        answers.insert("custom_yes_no__third".into(), "no".into());
        assert_eq!(values(YAML, &answers)["result"], "true");
        answers.insert("custom_yes_no__third".into(), "yes".into());
        assert_eq!(values(YAML, &answers)["result"], "false");
    }

    #[test]
    fn eligibility_checklist_shows_each_element_and_the_result() {
        let answers = BTreeMap::from([
            ("custom_yes_no__first".into(), "yes".into()),
            ("custom_yes_no__second".into(), "yes".into()),
            ("custom_yes_no__third".into(), "no".into()),
        ]);
        let rows = checklist(YAML, &answers);
        let labels: Vec<_> = rows.iter().map(|row| row.label.as_str()).collect();
        assert!(
            labels.contains(&"custom_yes_no__first")
                && labels.contains(&"custom_yes_no__second")
                && labels.contains(&"custom_yes_no__third"),
            "each element is listed: {rows:?}"
        );
        let result = rows
            .iter()
            .find(|row| row.label == "result")
            .expect("the derived result is listed");
        assert_eq!(result.status, "Met");
        assert!(
            rows.iter()
                .filter(|row| row.label.starts_with("custom_yes_no__"))
                .all(|row| !row.status.is_empty()),
            "each element carries its own result: {rows:?}"
        );
    }

    #[test]
    fn only_reachable_conditions_consume_boolean_states() {
        let states = BTreeMap::from([
            ("custom_yes_no__first".into(), BTreeMap::new()),
            ("custom_yes_no__second".into(), BTreeMap::new()),
            ("custom_yes_no__third".into(), BTreeMap::new()),
        ]);
        let mut read = BTreeSet::from(["result".into()]);
        validate_reads(YAML, &states, &mut read).unwrap();
        assert!(read.contains("custom_yes_no__second"));
        for (yaml, diagnostic) in [
            ("conditions: {result: inner, inner: result}", "cyclic"),
            (
                "conditions: {result: custom_yes_no__missing}",
                "not a declared Boolean",
            ),
            ("conditions: {unused: custom_yes_no__first}", "never read"),
        ] {
            let mut read = BTreeSet::from(["result".into()]);
            assert!(validate_reads(yaml, &states, &mut read)
                .unwrap_err()
                .contains(diagnostic));
        }
    }

    #[test]
    fn malformed_definitions_fail_closed() {
        let states = BTreeMap::from([(
            "custom_yes_no__first".to_string(),
            BTreeMap::<String, String>::new(),
        )]);
        let empty = "conditions:\n  bad:\n    all_of: []\n";
        assert_eq!(
            validate_reads(empty, &states, &mut BTreeSet::new()).unwrap_err(),
            "a condition needs at least one operand"
        );
        assert!(values(empty, &BTreeMap::new()).is_empty());
        let named = "conditions:\n  Bad__Name: custom_yes_no__first\n";
        assert!(validate_reads(named, &states, &mut BTreeSet::new())
            .unwrap_err()
            .contains("invalid or conflicting condition name"));
        let cyclic = "conditions:\n  a: b\n  b: a\n";
        assert!(values(cyclic, &BTreeMap::new()).is_empty());
        assert!(values("conditions: [1", &BTreeMap::new()).is_empty());
        assert!(checklist("conditions: [1", &BTreeMap::new()).is_empty());
    }

    #[test]
    fn checklist_marks_open_and_unmet_rows() {
        let answers = BTreeMap::from([
            ("custom_yes_no__first".into(), "maybe".into()),
            ("custom_yes_no__second".into(), "no".into()),
        ]);
        let rows = checklist(YAML, &answers);
        let status = |label: &str| {
            rows.iter()
                .find(|row| row.label == label)
                .map(|row| row.status.clone())
                .unwrap()
        };
        assert_eq!(status("custom_yes_no__first"), "Open");
        assert_eq!(status("custom_yes_no__second"), "No");
        assert_eq!(status("other"), "Not met");
        assert_eq!(status("result"), "Open");
    }
}
