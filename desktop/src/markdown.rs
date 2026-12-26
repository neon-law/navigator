//! Read-only Markdown processing for the Files pane.

use std::path::Path;

use lsp_types::Diagnostic;
use rules::{frontmatter, S102LinePacking};
use serde_yaml::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Markdown {
    pub body: String,
    pub frontmatter: Vec<FrontmatterField>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontmatterField {
    pub name: String,
    pub value: String,
}

impl Markdown {
    pub(crate) fn new(path: &Path, source: String) -> Self {
        let (file, violations) =
            lsp::diagnostics::lint_buffer_without_checkout(path.to_owned(), source);
        let mut diagnostics: Vec<_> = violations
            .iter()
            .map(|violation| lsp::violation_to_diagnostic(&file.contents, violation))
            .collect();
        diagnostics.sort_by_key(|diagnostic| diagnostic.range.start);

        let frontmatter = frontmatter::extract(&file.contents)
            .filter(|yaml| !yaml.trim().is_empty())
            .map(fields)
            .unwrap_or_default();
        Self {
            body: S102LinePacking::default().format_body(&file),
            frontmatter,
            diagnostics,
        }
    }
}

fn fields(yaml: &str) -> Vec<FrontmatterField> {
    let mut fields = Vec::new();
    if let Ok(mapping) = serde_yaml::from_str::<serde_yaml::Mapping>(yaml) {
        for (key, value) in mapping {
            if let Value::String(name) = key {
                if let Ok(value) = serde_yaml::to_string(&value) {
                    fields.push(FrontmatterField { name, value });
                }
            }
        }
    }
    fields.push(FrontmatterField {
        name: "YAML source".to_owned(),
        value: yaml.to_owned(),
    });
    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::NumberOrString;

    #[test]
    fn previews_fields_and_packs_prose_to_column_120_with_original_lsp_positions() {
        let word = "é".repeat(118);
        let source = format!(
            "---\r\ntitle: Example\r\ntags:\r\n  - sample\r\n---\r\n\r\n{word} a b\r\nc d\r\n\r\n{}\r\n\r\n```text\r\n{word} a b\r\n```\r\n",
            "word ".repeat(30).trim_end()
        );
        let markdown = Markdown::new(Path::new("sample/drafts/example.md"), source);

        assert_eq!(
            markdown
                .frontmatter
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["title", "tags", "YAML source"]
        );
        assert_eq!(markdown.frontmatter[0].value, "Example\n");
        assert_eq!(markdown.frontmatter[1].value, "- sample\n");
        let lines: Vec<_> = markdown.body.lines().collect();
        assert_eq!(lines[1], format!("{word} a"));
        assert_eq!(lines[1].chars().count(), 120);
        assert_eq!(lines[2], "b c d");
        assert_eq!(lines[4].chars().count(), 119);
        assert_eq!(lines[5], "word word word word word word");
        assert_eq!(lines[8], format!("{word} a b"));
        assert!(markdown.body.contains("\r\nb c d\r\n"));
        assert!(markdown.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == Some(NumberOrString::String("S101".into()))
                && diagnostic.range.start.line == 6
        }));
    }

    #[test]
    fn keeps_invalid_frontmatter_visible_and_preserves_markdown_without_a_block() {
        let path = Path::new("sample/README.md");
        let markdown = Markdown::new(path, "---\ntitle: [\n---\n# Body\n".into());
        assert_eq!(markdown.frontmatter.len(), 1);
        assert_eq!(markdown.frontmatter[0].value, "title: [");
        assert_eq!(markdown.body, "# Body\n");

        let markdown = Markdown::new(path, "# Plain Markdown\n\n---\n\nText.\n".into());
        assert!(markdown.frontmatter.is_empty());
        assert_eq!(markdown.body, "# Plain Markdown\n\n---\n\nText.\n");

        let markdown = Markdown::new(path, "---\n1: one\n---\nA short\nparagraph.\n".into());
        assert_eq!(markdown.frontmatter.len(), 1);
        assert_eq!(markdown.frontmatter[0].value, "1: one");
        assert_eq!(markdown.body, "A short paragraph.\n");
    }

    #[test]
    fn keeps_setext_titles_fenced_examples_and_tables_intact() {
        let long = "words ".repeat(25);
        let long = long.trim_end();
        let body = format!(
            "{long}\n===\n\n````markdown\n```text\n{long}\n```\n````\n\nFirst | Second\n--- | ---\nOne | Two\nThree | Four\n"
        );
        let markdown = Markdown::new(
            Path::new("sample/README.md"),
            format!("---\n--- \n{long}\n---\n{body}"),
        );
        assert_eq!(markdown.body, body);
    }
}
