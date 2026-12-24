//! A settings source with fixed entries.

/// Look a name up in `settings`; every other name is unset.
pub(crate) fn lookup(settings: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let settings: Vec<(String, String)> = settings
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    move |key| {
        settings
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }
}
