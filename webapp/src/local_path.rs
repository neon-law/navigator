//! The one guard every form's "go back to" field passes through: a path on this site, never another origin.

/// Whether `candidate` is a path on this site that is safe to redirect to: it starts with `/`, names no other host
/// (`//`), and carries no backslash, fragment or control character, any of which a browser may read as something
/// else. Callers narrow it further to the pages their form may return to.
#[must_use]
pub fn is_local(candidate: &str) -> bool {
    candidate.starts_with('/')
        && !candidate.contains("//")
        && !candidate.contains(['\\', '#'])
        && !candidate.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::is_local;

    #[test]
    fn only_a_path_on_this_site_is_local() {
        assert!(is_local("/app/projects/tansy/finances"));
        assert!(is_local("/app/deadlines?owner=me&from=2026-12-01"));
        for refused in [
            "//evil.example/",
            "https://evil.example/",
            "/app/\\evil.example",
            "/app/projects#top",
            "/app/x?next=//evil.example",
            "/app/\nx",
            "app/projects",
            "",
        ] {
            assert!(!is_local(refused), "{refused:?}");
        }
    }
}
