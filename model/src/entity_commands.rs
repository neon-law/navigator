//! Validation an entity write runs before it reaches the store.

/// Refuse entity metadata whose `ein` is not formatted `NN-NNNNNNN`.
///
/// # Errors
/// The refusal, as the sentence shown to the operator.
pub fn validate_metadata(
    metadata: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<(), &'static str> {
    if let Some(ein) = metadata.and_then(|m| m.get("ein")) {
        let valid = ein.as_str().is_some_and(|value| {
            value.len() == 10
                && value.bytes().enumerate().all(|(i, byte)| {
                    if i == 2 {
                        byte == b'-'
                    } else {
                        byte.is_ascii_digit()
                    }
                })
        });
        if !valid {
            return Err("EIN must be a string formatted as NN-NNNNNNN.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_metadata;

    fn metadata(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::from_iter([("ein".to_string(), value)])
    }

    #[test]
    fn only_a_formatted_ein_string_passes() {
        assert_eq!(validate_metadata(None), Ok(()));
        let empty = serde_json::Map::new();
        assert_eq!(validate_metadata(Some(&empty)), Ok(()));
        assert_eq!(
            validate_metadata(Some(&metadata(serde_json::json!("12-3456789")))),
            Ok(())
        );
        for bad in [
            serde_json::json!("123456789"),
            serde_json::json!("12-345678X"),
            serde_json::json!("1-23456789"),
            serde_json::json!(123_456_789),
        ] {
            assert_eq!(
                validate_metadata(Some(&metadata(bad))),
                Err("EIN must be a string formatted as NN-NNNNNNN.")
            );
        }
    }
}
