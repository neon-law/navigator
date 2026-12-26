//! The checked Markdown outline shared by presentation renderers.

use crate::{frontmatter, line_byte_range, Rule, SourceFile, Violation};

#[derive(Debug)]
pub struct Presentation<'a> {
    pub title: &'a str,
    pub slides: Vec<Slide<'a>>,
}

#[derive(Debug)]
pub struct Slide<'a> {
    pub title: &'a str,
    pub face: &'a str,
    pub notes: &'a str,
}

#[derive(Debug)]
pub struct PresentationError {
    pub line: usize,
    pub message: &'static str,
}

impl<'a> Presentation<'a> {
    /// Parse the presentation outline and keep speaker notes separate from slide faces.
    pub fn parse(source: &'a str) -> Result<Self, PresentationError> {
        let fail = |line, message| PresentationError { line, message };
        let (yaml, body) = frontmatter::split(source)
            .ok_or_else(|| fail(1, "A presentation starts with YAML frontmatter"))?;
        let fields: serde_yaml::Mapping = serde_yaml::from_str(yaml)
            .map_err(|_| fail(1, "Use valid YAML in the presentation frontmatter"))?;
        let kind = fields.get("kind").and_then(serde_yaml::Value::as_str);
        if kind.map(str::trim) != Some(crate::Kind::Presentation.as_str()) {
            return Err(fail(1, "Declare `kind: presentation`"));
        }
        let first_line = source[..source.len() - body.len()].lines().count() + 1;
        let deck = Self::parse_outline(body, first_line)?;
        if fields.get("title").and_then(serde_yaml::Value::as_str) != Some(deck.title) {
            return Err(fail(
                1,
                "The frontmatter title must match the level-one title",
            ));
        }
        Ok(deck)
    }

    fn parse_outline(body: &'a str, first_line: usize) -> Result<Self, PresentationError> {
        let fail = |line, message| PresentationError { line, message };
        let mut deck_title = None;
        let mut slides = Vec::new();
        let mut chapters = Vec::new();
        let mut active: Option<OpenSlide<'_>> = None;
        let mut offset = 0;

        for (index, raw) in body.split_inclusive('\n').enumerate() {
            let line = first_line + index;
            let start = offset;
            offset += raw.len();
            let text = raw.trim_end();
            let trimmed = text.trim_start();
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                return Err(fail(
                    line,
                    "Use paragraphs and lists in presentation slides",
                ));
            }
            if active
                .as_mut()
                .is_some_and(|slide| slide.consume_notes_line(text, start))
            {
                continue;
            }
            if let Some(title) = text.strip_prefix("# ") {
                if deck_title.is_some() || title.trim().is_empty() || !chapters.is_empty() {
                    return Err(fail(
                        line,
                        "Use one level-one presentation title before the chapters",
                    ));
                }
                deck_title = Some(title.trim());
            } else if let Some(chapter) = text.strip_prefix("## ") {
                if deck_title.is_none() {
                    return Err(fail(
                        line,
                        "Put the level-one title before the first chapter",
                    ));
                }
                if let Some(slide) = active.take() {
                    slides.push(slide.finish(body, start));
                } else if !chapters.is_empty() {
                    return Err(fail(line, "Give each chapter at least one slide"));
                }
                chapters.push(chapter.trim());
            } else if let Some(title) = text.strip_prefix("### ") {
                if chapters.is_empty() || title.trim().is_empty() {
                    return Err(fail(line, "Put each titled slide under a chapter"));
                }
                if let Some(slide) = active.take() {
                    slides.push(slide.finish(body, start));
                }
                active = Some(OpenSlide {
                    title: title.trim(),
                    body_start: offset,
                    notes: None,
                });
            } else if text == "---" {
                let Some(slide) = active.as_mut() else {
                    return Err(fail(line, "Put the notes divider inside a slide"));
                };
                if slide.notes.is_some() {
                    return Err(fail(line, "Use one notes divider per slide"));
                }
                slide.notes = Some(Notes {
                    face_end: start,
                    start: offset,
                    end: None,
                });
            } else if text == "<!-- end-notes -->" {
                return Err(fail(line, "Close speaker notes only after a notes divider"));
            } else if text.starts_with('#') {
                return Err(fail(
                    line,
                    "Use only level-one, level-two, and level-three headings",
                ));
            } else if !text.is_empty() && chapters.is_empty() {
                return Err(fail(line, "Put presentation text inside a chapter"));
            } else if !text.is_empty() && active.as_ref().is_some_and(|slide| slide.notes.is_some())
            {
                return Err(fail(line, "Put text after speaker notes in the next slide"));
            }
        }
        let title =
            deck_title.ok_or_else(|| fail(first_line, "Add a level-one presentation title"))?;
        let slide =
            active.ok_or_else(|| fail(first_line, "End with a chapter containing a slide"))?;
        let last_line = first_line + body.lines().count().saturating_sub(1);
        slides.push(slide.finish_at_end(body, last_line)?);
        if chapters.first() != Some(&"Intro") || chapters.last() != Some(&"Wrap Up") {
            return Err(fail(
                first_line,
                "Begin with an Intro chapter and end with a Wrap Up chapter",
            ));
        }
        Ok(Self { title, slides })
    }
}

struct OpenSlide<'a> {
    title: &'a str,
    body_start: usize,
    notes: Option<Notes>,
}

struct Notes {
    face_end: usize,
    start: usize,
    end: Option<usize>,
}

impl<'a> OpenSlide<'a> {
    fn consume_notes_line(&mut self, text: &str, offset: usize) -> bool {
        let Some(notes) = self.notes.as_mut().filter(|notes| notes.end.is_none()) else {
            return false;
        };
        if text == "<!-- end-notes -->" {
            notes.end = Some(offset);
        }
        true
    }

    fn finish_at_end(self, body: &'a str, line: usize) -> Result<Slide<'a>, PresentationError> {
        if self.notes.as_ref().is_some_and(|notes| notes.end.is_none()) {
            return Err(PresentationError {
                line,
                message: "Close speaker notes with <!-- end-notes -->",
            });
        }
        Ok(self.finish(body, body.len()))
    }

    fn finish(self, body: &'a str, end: usize) -> Slide<'a> {
        let (face_end, notes) = self.notes.map_or((end, ""), |notes| {
            (
                notes.face_end,
                body[notes.start..notes.end.unwrap_or(end)].trim(),
            )
        });
        Slide {
            title: self.title,
            face: body[self.body_start..face_end].trim(),
            notes,
        }
    }
}

/// Validate the same outline that presentation renderers read.
pub struct PresentationOutline;

impl Rule for PresentationOutline {
    fn code(&self) -> &'static str {
        "S108"
    }

    fn lint(&self, file: &SourceFile) -> Vec<Violation> {
        match Presentation::parse(&file.contents) {
            Ok(_) => vec![],
            Err(error) => vec![Violation {
                code: self.code(),
                path: file.path.clone(),
                line: error.line,
                range: line_byte_range(&file.contents, error.line),
                message: error.message.to_owned(),
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_outline_keeps_notes_out_of_the_slide_face() {
        let contents = "---\nkind: presentation\ntitle: Example\n---\n\
            # Example\n\n## Intro\n\n### First\n\n- A point\n\n---\n\nA note.\n\n<!-- end-notes -->\n\n\
            ## Wrap Up\n\n### Next\n\n- Another point\n";
        let deck = Presentation::parse(contents).unwrap();
        assert_eq!(deck.slides[0].face, "- A point");
        assert_eq!(deck.slides[0].notes, "A note.");
        assert_eq!(deck.slides[1].title, "Next");

        let mut file = SourceFile {
            path: "example.md".into(),
            contents: contents.to_owned(),
        };
        assert!(crate::blocking_violations(&file).is_empty());
        file.contents = contents.replace("### First", "#### First");
        assert!(crate::blocking_violations(&file)
            .iter()
            .any(|error| error.code == "S108" && error.line == 9));
    }

    #[test]
    fn headings_inside_speaker_notes_cannot_start_slides() {
        let source = "---\nkind: presentation\ntitle: Example\n---\n\
            # Example\n\n## Intro\n\n### First\n\nPublic face.\n\n---\n\n\
            # Note title\n\n## Note section\n\n### Note topic\n\n#### Detail\n\nPrivate text.\n\n\
            <!-- end-notes -->\n\n### Second\n\nAnother face.\n\n\
            ## Wrap Up\n\n### Last\n\nClosing face.\n";
        let deck = Presentation::parse(source).unwrap();
        let slides: Vec<_> = deck.slides.iter().map(|slide| slide.title).collect();
        assert_eq!(slides, ["First", "Second", "Last"]);
        assert_eq!(deck.slides[0].face, "Public face.");
        assert_eq!(
            deck.slides[0].notes,
            "# Note title\n\n## Note section\n\n### Note topic\n\n#### Detail\n\nPrivate text."
        );
        assert!(Presentation::parse(&source.replace("<!-- end-notes -->", "")).is_err());
    }

    #[test]
    fn rejects_incomplete_or_ambiguous_outlines() {
        let header = "---\nkind: presentation\ntitle: Example\n---\n";
        let body = "# Example\n\n## Intro\n\n### First\n\nFace\n\n## Wrap Up\n\n### Last\n";
        assert!(Presentation::parse(body).is_err());
        let invalid_yaml = format!("---\nkind: presentation\ntitle: [\n---\n{body}");
        let error = Presentation::parse(&invalid_yaml).unwrap_err();
        assert_eq!(error.line, 1);
        assert_eq!(
            error.message,
            "Use valid YAML in the presentation frontmatter"
        );
        for header in [
            "---\nkind: post\ntitle: Example\n---\n",
            "---\nkind: presentation\ntitle: Mismatch\n---\n",
        ] {
            assert!(Presentation::parse(&format!("{header}{body}")).is_err());
        }
        for body in [
            "",
            "## Intro\n",
            "# Example\n\n## Intro\n\n# Duplicate\n",
            "# Example\n\n## Intro\n\n## Wrap Up\n\n### Last\n",
            "# Example\n\n### Missing chapter\n",
            "# Example\n\n---\n",
            "# Example\n\n<!-- end-notes -->\n",
            "# Example\n\nText before a chapter.\n",
            "# Example\n\n## Intro\n",
            "# Example\n\n## Intro\n\n### No wrap up\n",
            "# Example\n\n## Intro\n\n### First\n\n```text\n",
            "# Example\n\n## Intro\n\n### First\n\n---\n\nNotes\n\n<!-- end-notes -->\n\n---\n",
            "# Example\n\n## Intro\n\n### First\n\n---\n\nNotes\n\n<!-- end-notes -->\n\nExtra\n",
        ] {
            assert!(
                Presentation::parse(&format!("{header}{body}")).is_err(),
                "{body}"
            );
        }
    }
}
