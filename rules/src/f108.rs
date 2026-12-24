//! `N108` — notation template codes come from their filename.

use crate::{frontmatter, line_byte_range, Rule, SourceFile, TextEdit, Violation};

pub struct F108TemplateCodeRequired;

impl F108TemplateCodeRequired {
    pub const CODE: &'static str = "N108";
}

impl Rule for F108TemplateCodeRequired {
    fn code(&self) -> &'static str {
        Self::CODE
    }

    fn lint(&self, file: &SourceFile) -> Vec<Violation> {
        let Some(fm) = frontmatter::extract(&file.contents) else {
            return Vec::new();
        };
        if frontmatter::field(fm, "code").is_none() {
            return Vec::new();
        }
        let stem = file
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        let message = format!(
            "Frontmatter `code:` is no longer accepted; filename stem `{stem}` is the template code"
        );
        let line = fm
            .lines()
            .position(|line| line.starts_with("code:"))
            .map_or(1, |index| index + 2);
        vec![Violation {
            code: Self::CODE,
            path: file.path.clone(),
            line,
            range: line_byte_range(&file.contents, line),
            message,
        }]
    }

    fn fix(&self, file: &SourceFile, violation: &Violation) -> Option<TextEdit> {
        let start = violation.range.start;
        let line = file.contents.get(start..)?;
        let terminator = line.find('\n').map_or(line.len(), |end| end + 1);
        Some(TextEdit {
            range: start..start + terminator,
            new_text: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::F108TemplateCodeRequired;
    use crate::{Rule, SourceFile};
    use std::path::PathBuf;

    fn file(body: &str) -> SourceFile {
        SourceFile {
            path: PathBuf::from("onboarding__letter.md"),
            contents: body.to_string(),
        }
    }

    #[test]
    fn accepts_missing_code() {
        assert!(F108TemplateCodeRequired
            .lint(&file("---\ntitle: T\n---\n"))
            .is_empty());
    }

    #[test]
    fn rejects_frontmatter_code_that_matches_the_filename() {
        let violation = F108TemplateCodeRequired
            .lint(&file("---\ntitle: T\ncode: onboarding__letter\n---\n"))
            .remove(0);
        assert_eq!(violation.code, "N108");
        assert!(violation.message.contains("no longer accepted"));
        assert!(violation.message.contains("onboarding__letter"));
    }

    #[test]
    fn removes_frontmatter_code_that_does_not_match_the_filename() {
        let source = file("---\ntitle: T\ncode: stale_code\n---\n");
        let violation = F108TemplateCodeRequired.lint(&source).remove(0);
        assert_eq!(violation.code, "N108");
        assert!(violation.message.contains("no longer accepted"));
        assert!(violation.message.contains("onboarding__letter"));
        let edit = F108TemplateCodeRequired
            .fix(&source, &violation)
            .expect("frontmatter code can be removed safely");
        let mut fixed = source.contents.clone();
        fixed.replace_range(edit.range, &edit.new_text);
        assert_eq!(fixed, "---\ntitle: T\n---\n");
    }

    #[test]
    fn a_file_without_frontmatter_is_left_alone() {
        assert!(F108TemplateCodeRequired
            .lint(&file("# Body only\n"))
            .is_empty());
    }
}
