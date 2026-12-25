//! Canonical YAML for Project manifests, Firm libraries, and Draft headers.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{ensure, Context as _, Result};
use serde_yaml::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Manifest,
    Library,
    Draft,
}

struct Rewrite {
    path: PathBuf,
    before: String,
    after: String,
}

pub(crate) fn run(root: &Path, check: bool) -> ExitCode {
    match apply(root, check) {
        Ok(true) => ExitCode::FAILURE,
        Ok(false) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator format: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn apply(root: &Path, check: bool) -> Result<bool> {
    apply_included(root, check, |_| true)
}

pub(crate) fn apply_included(
    root: &Path,
    check: bool,
    include: impl Fn(&Path) -> bool,
) -> Result<bool> {
    let (root, rewrites) = plan(root, &include)?;
    for rewrite in &rewrites {
        let path = root.join(&rewrite.path);
        if check {
            eprintln!("{}: run navigator format", path.display());
        } else {
            rewrite.write(&path)?;
            println!("formatted {}", path.display());
        }
    }
    Ok(check && !rewrites.is_empty())
}

pub(crate) fn gate(
    root: &Path,
    include: &dyn Fn(&Path) -> bool,
) -> Vec<crate::commands::GateError> {
    match plan(root, include) {
        Ok((_, rewrites)) => rewrites
            .into_iter()
            .map(|rewrite| crate::commands::GateError {
                location: rewrite.path.display().to_string(),
                code: None,
                message: "YAML formatting differs; run navigator format".to_owned(),
            })
            .collect(),
        Err(error) => vec![crate::commands::GateError {
            location: ".".to_owned(),
            code: None,
            message: format!("YAML format check: {error:#}"),
        }],
    }
}

fn plan(root: &Path, include: &dyn Fn(&Path) -> bool) -> Result<(PathBuf, Vec<Rewrite>)> {
    let root = root
        .canonicalize()
        .context("open the requested directory")?;
    ensure!(root.is_dir(), "the format target must be a directory");
    let mut files = vec![
        (root.join("navigator.yaml"), Source::Manifest),
        (root.join("clauses/library.yaml"), Source::Library),
        (root.join("retainers/library.yaml"), Source::Library),
    ];
    for name in ["drafts", "templates"] {
        let dir = root.join(name);
        if !dir.is_dir() || dir.symlink_metadata()?.is_symlink() {
            continue;
        }
        for entry in walkdir::WalkDir::new(dir).sort_by_file_name() {
            let entry = entry?;
            if entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "md")
            {
                files.push((entry.into_path(), Source::Draft));
            }
        }
    }
    let mut changes = Vec::new();
    for (path, kind) in files {
        if !include(&path) || !path.is_file() || path.symlink_metadata()?.is_symlink() {
            continue;
        }
        let relative = path
            .strip_prefix(&root)
            .context("choose a source in the repository")?;
        ensure!(
            path.canonicalize()?.starts_with(&root),
            "{} resolves outside the requested directory",
            relative.display()
        );
        let before =
            fs::read_to_string(&path).with_context(|| format!("read {}", relative.display()))?;
        let after = format_source(&before, kind)
            .with_context(|| format!("format {}", relative.display()))?;
        if after != before {
            changes.push(Rewrite {
                path: relative.to_owned(),
                before,
                after,
            });
        }
    }
    Ok((root, changes))
}

impl Rewrite {
    fn write(&self, path: &Path) -> Result<()> {
        self.write_with(path, &|staged, path| staged.persist(path).map(drop))
    }

    fn write_with(
        &self,
        path: &Path,
        replace: &dyn Fn(
            tempfile::NamedTempFile,
            &Path,
        ) -> std::result::Result<(), tempfile::PersistError>,
    ) -> Result<()> {
        let directory = path.parent().context("the file has no parent")?;
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(self.after.as_bytes())?;
        staged
            .as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
        ensure!(
            fs::read_to_string(path)? == self.before,
            "{} changed while formatting; rerun navigator format",
            path.display()
        );
        // The refusal's staged file is removed here, not when the caller drops the error.
        let replaced = replace(staged, path).map_err(|refused| refused.error);
        replaced.with_context(|| format!("replace {}", path.display()))?;
        Ok(())
    }
}

fn format_source(text: &str, kind: Source) -> Result<String> {
    if kind == Source::Draft {
        let Some((header, body)) = rules::frontmatter::split(text) else {
            return Ok(text.to_owned());
        };
        if header.trim().is_empty() {
            return Ok(text.to_owned());
        }
        let header = format_yaml(header, kind)?;
        return Ok(format!("---\n{header}---\n{body}"));
    }
    format_yaml(text, kind)
}

fn format_yaml(text: &str, kind: Source) -> Result<String> {
    let mut document: Value = serde_yaml::from_str(text).context("read YAML")?;
    // Keep an empty file empty instead of replacing it with a null document.
    if text.trim().is_empty() {
        return Ok(text.to_owned());
    }
    let mut bodies = Vec::new();
    if kind == Source::Library {
        let mut prefix = "NAVIGATOR_FORMAT_BODY_".to_owned();
        while text.contains(&prefix) {
            prefix.push('_');
        }
        collect_bodies(&mut document, &prefix, &mut bodies);
    }
    let mut rendered = serde_yaml::to_string(&document)?;
    for (marker, body) in bodies {
        let start = rendered
            .find(&marker)
            .context("find the serialized body marker")?;
        let key_start = rendered[..start].rfind('\n').map_or(0, |line| line + 1);
        let indent = rendered[key_start..start]
            .bytes()
            .take_while(|byte| *byte == b' ')
            .count()
            + 2;
        let block = render_body(&body, indent);
        let end = start + marker.len();
        ensure!(
            rendered.as_bytes().get(end) == Some(&b'\n'),
            "the serialized Clause body marker must end its line"
        );
        rendered.replace_range(start..=end, &block);
    }
    if kind == Source::Draft {
        let fits = |yaml: &str| {
            yaml.lines()
                .all(|line| line.chars().count() <= rules::S101LineLength::DEFAULT_MAX)
        };
        // YAML emission can collapse a folded scalar into one overlong line.
        // Keep an authored header that already satisfies the Draft line limit.
        if fits(text) && !fits(&rendered) {
            return Ok(format!("{text}\n"));
        }
    }
    // Use the authored header when it already has canonical YAML. If a
    // further rewrite would discard attached comments, keep the source.
    if kind != Source::Manifest {
        return preserve_comments(text, &rendered);
    }
    Ok(rendered)
}

fn collect_bodies(node: &mut Value, prefix: &str, bodies: &mut Vec<(String, String)>) {
    match node {
        Value::Mapping(map) => {
            for (key, value) in map.iter_mut() {
                if key.as_str() == Some("body") {
                    if let Value::String(body) = value {
                        if !body.is_empty() {
                            let marker = format!("{prefix}{}", bodies.len());
                            let previous = std::mem::replace(body, marker.clone());
                            bodies.push((marker, previous));
                        }
                    }
                } else {
                    collect_bodies(value, prefix, bodies);
                }
            }
        }
        Value::Sequence(sequence) => {
            for element in sequence {
                collect_bodies(element, prefix, bodies);
            }
        }
        _ => {}
    }
}

fn render_body(body: &str, indent: usize) -> String {
    let padding = " ".repeat(indent);
    let trailing_breaks = body.bytes().rev().take_while(|byte| *byte == b'\n').count();
    let explicit_indent = body
        .lines()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.starts_with(' '));
    let indicator = if explicit_indent { "2" } else { "" };
    let chomp = match trailing_breaks {
        0 => "-",
        1 => "",
        _ => "+",
    };
    let mut block = format!("|{indicator}{chomp}\n");
    let mut fence: Option<(char, usize)> = None;
    for line in body.split_terminator('\n') {
        let mut rest = line;
        let in_fence = fence.is_some();
        if let Some((delimiter, width, closes)) = fence_marker(line) {
            if let Some((opening, minimum)) = fence {
                if delimiter == opening && width >= minimum && closes {
                    fence = None;
                }
            } else {
                fence = Some((delimiter, width));
            }
        }
        // Preserve Markdown indentation, headings, lists, tables, and
        // adjacent nonbreaking spaces while reflowing long prose lines.
        if in_fence
            || fence.is_some()
            || rest.starts_with(|ch: char| ch.is_whitespace() || "#-|>`*".contains(ch))
            || rest.contains("{{")
        {
            let _ = writeln!(block, "{padding}{rest}");
            continue;
        }
        let width = 120_usize.saturating_sub(indent);
        while rest.chars().count() > width {
            let Some(split) = rest
                .char_indices()
                .take(width + 1)
                .filter(|(_, ch)| *ch == ' ')
                .map(|(index, _)| index)
                .filter(|index| *index > 0)
                .last()
            else {
                break;
            };
            let _ = writeln!(block, "{padding}{}", &rest[..split]);
            rest = &rest[split + 1..];
        }
        if !rest.is_empty() {
            block.push_str(&padding);
            block.push_str(rest);
        }
        block.push('\n');
    }
    block
}

fn fence_marker(line: &str) -> Option<(char, usize, bool)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let delimiter = trimmed
        .chars()
        .next()
        .filter(|ch| matches!(ch, '`' | '~'))?;
    let width = trimmed.chars().take_while(|ch| *ch == delimiter).count();
    (width >= 3).then(|| (delimiter, width, trimmed[width..].trim().is_empty()))
}

fn preserve_comments(original: &str, rendered: &str) -> Result<String> {
    let mut leading = String::new();
    let mut body = String::new();
    let mut comment_after_content = false;
    let mut started = false;
    let mut scalar_indent = None;
    for line in original.lines() {
        let indent = line.bytes().take_while(|byte| *byte == b' ').count();
        if scalar_indent.is_some_and(|block| indent > block || line.trim().is_empty()) {
            body.push_str(line);
            body.push('\n');
            continue;
        }
        let comment = comment_start(line);
        let data = comment.map_or(line, |index| &line[..index]).trim_end();
        if !started && (data.is_empty() || data.trim_start().starts_with('#')) {
            leading.push_str(line);
            leading.push('\n');
            continue;
        }
        started = true;
        if comment.is_some() {
            comment_after_content = true;
        }
        scalar_indent = data.rsplit_once(':').and_then(|(_, tail)| {
            let trimmed = tail.trim_start();
            matches!(trimmed.as_bytes().first(), Some(b'|' | b'>')).then_some(indent)
        });
        if !data.is_empty() || comment.is_none() {
            body.push_str(data);
            body.push('\n');
        }
    }
    if comment_after_content {
        ensure!(
            body == rendered,
            "formatting would move an inline or attached YAML comment; keep it with its field while formatting"
        );
        return Ok(original.to_owned());
    }
    Ok(leading + rendered)
}

fn comment_start(line: &str) -> Option<usize> {
    let mut quote = None;
    let mut previous = ' ';
    for (index, ch) in line.char_indices() {
        match (quote, ch) {
            (None, '#') if previous.is_whitespace() => return Some(index),
            (None, '\'' | '"') if previous.is_whitespace() || "[{,:".contains(previous) => {
                quote = Some(ch);
            }
            (Some(delimiter), ch) if delimiter == ch && previous != '\\' => quote = None,
            _ => {}
        }
        previous = ch;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{apply, format_source, Source};

    #[test]
    fn formatter_reflows_library_prose_and_preserves_draft_body_bytes() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("clauses/library.yaml");
        std::fs::create_dir(library.parent().unwrap()).unwrap();
        let words = "Plain synthetic agreement wording with the same words. ".repeat(4);
        std::fs::write(
            &library,
            format!(
                "example@1:\n      body: |-\n          {}\n",
                words.trim_end()
            ),
        )
        .unwrap();

        let draft = root.path().join("drafts/letter.md");
        std::fs::create_dir(draft.parent().unwrap()).unwrap();
        let body = "\n# A synthetic letter\r\n\r\nText stays byte-for-byte.\n";
        std::fs::write(
            &draft,
            format!("---\nkind: letter\nitems:\n    - one\n---\n{body}"),
        )
        .unwrap();

        assert!(apply(root.path(), true).unwrap());
        assert!(!apply(root.path(), false).unwrap());
        assert!(!apply(root.path(), true).unwrap());
        assert!(std::fs::read_to_string(draft).unwrap().ends_with(body));

        let format = std::fs::read_to_string(library).unwrap();
        assert!(format.lines().all(|line| line.chars().count() <= 120));
        let parsed: serde_yaml::Value = serde_yaml::from_str(&format).unwrap();
        assert_eq!(
            parsed["example@1"]["body"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>(),
            words.split_whitespace().collect::<Vec<_>>()
        );
    }

    #[test]
    fn formatting_keeps_wrapped_draft_fields_within_the_line_limit() {
        let line = "Synthetic prompt wording that remains readable when wrapped in the Draft.";
        let body = "\nDraft content stays unchanged.\n";
        let draft = format!("---\nkind: letter\nprompt: >-\n  {line}\n  {line}\n---\n{body}");
        let formatted = format_source(&draft, Source::Draft).unwrap();
        let (header, rendered_body) = rules::frontmatter::split(&formatted).unwrap();
        assert!(header.lines().all(|line| line.chars().count() <= 120));
        assert_eq!(
            rules::frontmatter::field(header, "prompt").unwrap(),
            format!("{line} {line}")
        );
        assert_eq!(rendered_body, body);
        assert_eq!(formatted, format_source(&formatted, Source::Draft).unwrap());
    }

    #[test]
    fn canonical_library_body_preserves_initial_indent_and_fenced_code() {
        let code = "code that must remain one physical line ".repeat(5);
        let input = format!(
            "example@1:\n  body: |2-\n      indented\n    ~~~ text\n    {}\n    ~~~",
            code.trim_end()
        );
        let before: serde_yaml::Value = serde_yaml::from_str(&input).unwrap();
        let formatted = format_source(&input, Source::Library).unwrap();
        let after: serde_yaml::Value = serde_yaml::from_str(&formatted).unwrap();
        assert_eq!(before, after);
        assert_eq!(
            formatted,
            format_source(&formatted, Source::Library).unwrap()
        );
    }

    #[test]
    fn format_gate_respects_its_source_filter() {
        let root = tempfile::tempdir().unwrap();
        let drafts = root.path().join("drafts");
        std::fs::create_dir(&drafts).unwrap();
        let ignored = drafts.join("ignored_local.md");
        std::fs::write(&ignored, "---\nlocal: [unterminated\n---\n").unwrap();

        assert_eq!(super::gate(root.path(), &|_| true).len(), 1);
        assert!(
            super::gate(root.path(), &|path| path.file_name() != ignored.file_name()).is_empty()
        );
    }

    #[test]
    fn manifest_comments_are_removed_and_authored_markdown_is_untouched() {
        assert_eq!(
            format_source("# Project\nproject: { name: example }\n", Source::Manifest).unwrap(),
            "project:\n  name: example\n"
        );
        let body = "# No header\n\nMarkdown stays as written.\n";
        assert_eq!(format_source(body, Source::Draft).unwrap(), body);
    }

    #[test]
    fn run_maps_a_clean_tree_a_pending_rewrite_and_a_bad_target_to_exit_codes() {
        use std::process::ExitCode;
        let root = tempfile::tempdir().unwrap();
        assert_eq!(super::run(root.path(), true), ExitCode::SUCCESS);
        let manifest = root.path().join("navigator.yaml");
        std::fs::write(&manifest, "project: { name: example }\n").unwrap();
        assert_eq!(super::run(root.path(), true), ExitCode::FAILURE);
        let gated = super::gate(root.path(), &|_| true);
        assert_eq!(gated.len(), 1);
        assert_eq!(gated[0].location, "navigator.yaml");
        assert!(gated[0].message.contains("run navigator format"));
        assert_eq!(super::run(root.path(), false), ExitCode::SUCCESS);
        assert_eq!(
            std::fs::read_to_string(&manifest).unwrap(),
            "project:\n  name: example\n"
        );
        assert_eq!(
            super::run(&root.path().join("missing"), true),
            ExitCode::from(2)
        );
        assert_eq!(super::run(&manifest, true), ExitCode::from(2));
    }

    #[test]
    fn sequence_bodies_empty_headers_and_keep_and_strip_chomping_round_trip() {
        let library = "clauses:\n- id: one\n  body: \"Kept with two breaks.\\n\\n\"\n- id: two\n  body: \"No trailing break\"\n- id: three\n  body: \"\"\n";
        let formatted = format_source(library, Source::Library).unwrap();
        assert!(formatted.contains("body: |+"), "{formatted}");
        assert!(formatted.contains("body: |-"), "{formatted}");
        let before: serde_yaml::Value = serde_yaml::from_str(library).unwrap();
        let after: serde_yaml::Value = serde_yaml::from_str(&formatted).unwrap();
        assert_eq!(before, after);

        // A marker-like word in the text pushes the body marker longer.
        let collides = "note: NAVIGATOR_FORMAT_BODY_ appears here\nitem:\n  body: \"text\\n\"\n";
        let formatted = format_source(collides, Source::Library).unwrap();
        assert!(formatted.contains("NAVIGATOR_FORMAT_BODY_ appears here"));
        assert!(formatted.contains("body: |\n    text\n"), "{formatted}");

        assert_eq!(format_source("", Source::Library).unwrap(), "");
        let empty_header = "---\n\n---\nbody\n";
        assert_eq!(
            format_source(empty_header, Source::Draft).unwrap(),
            empty_header
        );
    }

    #[test]
    fn attached_comments_survive_only_when_formatting_keeps_their_fields() {
        let commented = "kind: letter # the frame\ntitle: 'A # not a comment'\n";
        assert_eq!(
            format_source(commented, Source::Library).unwrap(),
            commented
        );
        let moved = "---\nitems: [one, two] # inline\n---\nbody\n";
        let error = format_source(moved, Source::Draft).unwrap_err();
        assert!(format!("{error:#}").contains("YAML comment"), "{error:#}");
        let leading = "# A leading note\nexample@1:\n  body: |\n    Text.\n";
        let formatted = format_source(leading, Source::Library).unwrap();
        assert!(formatted.starts_with("# A leading note\n"), "{formatted}");
        assert!(format_source("key: [unterminated", Source::Manifest).is_err());
    }

    #[test]
    fn comment_start_ignores_hashes_inside_quotes_and_words() {
        assert_eq!(super::comment_start("key: value # note"), Some(11));
        assert_eq!(super::comment_start("key: \"a # b\""), None);
        assert_eq!(super::comment_start("key: a#b"), None);
        assert_eq!(
            super::comment_start("key: \"esc \\\" # in\" # out"),
            Some(19)
        );
        assert_eq!(super::fence_marker("    ```"), None);
        assert_eq!(super::fence_marker("~~~~ rust"), Some(('~', 4, false)));
        assert_eq!(super::fence_marker("``"), None);
    }

    #[test]
    fn the_gate_names_each_file_that_would_change_or_cannot_be_read() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("navigator.yaml");
        std::fs::write(&manifest, "project:\n        name: sample-matter\n").unwrap();
        let found = super::gate(root.path(), &|_| true);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].location, "navigator.yaml");
        assert!(found[0].message.contains("run navigator format"));
        assert!(super::gate(root.path(), &|_| false).is_empty());

        std::fs::write(&manifest, b"\xff\xfe").unwrap();
        let unread = super::gate(root.path(), &|_| true);
        assert!(unread[0].message.contains("read navigator.yaml"));

        std::fs::remove_file(&manifest).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("library.yaml"), "a: 1\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("clauses")).unwrap();
        let escaped = super::gate(root.path(), &|_| true);
        assert!(escaped[0].message.contains("resolves outside"));
    }

    /// A file edited after it was read keeps the later edit.
    #[test]
    fn a_rewrite_never_replaces_a_later_edit() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("navigator.yaml");
        std::fs::write(&manifest, "later: edit\n").unwrap();
        let rewrite = super::Rewrite {
            path: "navigator.yaml".into(),
            before: "earlier: text\n".into(),
            after: "formatted: text\n".into(),
        };
        let error = rewrite.write(&manifest).unwrap_err().to_string();
        assert!(error.contains("changed while formatting"), "{error}");
        assert_eq!(std::fs::read(&manifest).unwrap(), b"later: edit\n");
    }

    /// A replacement that the filesystem refuses is reported, and leaves the file as it was with no staged copy.
    #[test]
    fn a_refused_replacement_keeps_the_file_and_leaves_nothing_behind() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("navigator.yaml");
        std::fs::write(&manifest, "earlier: text\n").unwrap();
        let rewrite = super::Rewrite {
            path: "navigator.yaml".into(),
            before: "earlier: text\n".into(),
            after: "formatted: text\n".into(),
        };
        let refuse = |file, _: &std::path::Path| {
            Err(tempfile::PersistError {
                error: std::io::ErrorKind::ReadOnlyFilesystem.into(),
                file,
            })
        };
        let error = rewrite.write_with(&manifest, &refuse).unwrap_err();
        assert!(error.to_string().starts_with("replace "), "{error}");
        assert!(format!("{error:#}").contains("read-only"), "{error:#}");
        assert_eq!(std::fs::read(&manifest).unwrap(), b"earlier: text\n");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    /// A word longer than the line limit stays whole, and a `body` that is
    /// not text stays as written.
    #[test]
    fn an_unbreakable_word_and_a_body_that_is_not_text_survive() {
        let word = "x".repeat(130);
        let source = format!("example@1:\n  body: |-\n    {word}\n  other:\n    body: 3\n");
        let formatted = format_source(&source, Source::Library).unwrap();
        let parsed: serde_yaml::Value = serde_yaml::from_str(&formatted).unwrap();
        assert_eq!(parsed["example@1"]["body"].as_str(), Some(word.as_str()));
        assert_eq!(parsed["example@1"]["other"]["body"].as_i64(), Some(3));
    }

    /// The gate names each file whose layout would change, and nothing else.
    #[test]
    fn the_gate_names_the_file_that_needs_formatting() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("clauses/library.yaml");
        std::fs::create_dir(library.parent().unwrap()).unwrap();
        std::fs::write(&library, "example@1:\n      body: |-\n          Plain.\n").unwrap();
        let findings = super::gate(root.path(), &|_| true);
        assert_eq!(findings.len(), 1);
        assert!(findings[0].location.ends_with("clauses/library.yaml"));
        assert!(findings[0].message.contains("run navigator format"));
        apply(root.path(), false).unwrap();
        assert!(super::gate(root.path(), &|_| true).is_empty());
    }
}
