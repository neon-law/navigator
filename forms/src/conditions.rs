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
    use super::{validate_reads, values};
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
}
