//! Directory walking, file filtering, and rule orchestration.
//!
//! The engine reads markdown files under a directory, applies every
//! configured rule to each one, and returns the aggregated violations.
//! Non-markdown files, hidden directories other than the canonical `.agents/`
//! skill catalog, and `target/` are skipped by default; every other `.md` is
//! linted, and `classify_source` decides which rule set each one earns.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use walkdir::WalkDir;

use crate::{s106::S106MarkdownHygiene, Rule, SourceFile, Violation};

/// Decodes a markdown file's raw bytes as UTF-8, emitting a synthetic
/// `S106` violation (naming the path and the offending byte offset) when
/// the bytes are not valid UTF-8. Returns `Err` only for filesystem
/// failures — a decoding failure is a *violation*, not an error, so a
/// corrupt file is reported and the walk continues.
fn decode_source(path: &Path, contents: &[u8]) -> (SourceFile, Option<Violation>) {
    match std::str::from_utf8(contents) {
        Ok(text) => (
            SourceFile {
                path: path.to_path_buf(),
                contents: text.to_string(),
            },
            None,
        ),
        Err(err) => {
            // The lossy text still feeds the rules so every fixpoint
            // linter (M009 trailing spaces and friends) can run over
            // what survives; the S106 violation is what fails the gate.
            let violation = S106MarkdownHygiene::decode_violation(path, err.valid_up_to());
            (
                SourceFile {
                    path: path.to_path_buf(),
                    contents: String::from_utf8_lossy(contents).into_owned(),
                },
                Some(violation),
            )
        }
    }
}

/// The result of linting a directory: how many files were inspected
/// and every violation produced.
#[derive(Debug, Default)]
pub struct LintReport {
    pub files_scanned: usize,
    pub violations: Vec<Violation>,
}

/// The validation family a Markdown file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    /// Ordinary prose/content Markdown: READMEs, docs, blog posts,
    /// marketing pages, and other files whose frontmatter is not the
    /// Neon Law Navigator notation contract.
    Markdown,
    /// A Neon Law Navigator notation Template: the static blueprint that declares
    /// a questionnaire/workflow and becomes a running Notation later.
    NotationTemplate,
    /// A dated public event: markdown under
    /// `web/content/events/` whose frontmatter declares a `starts_at`
    /// timestamp. An event never declares a questionnaire/workflow, and a
    /// notation template never declares a timestamp — see [`E002`].
    ///
    /// [`E002`]: crate::E002EventTemplateExclusive
    Event,
    /// A published blog post under `web/content/blog/`: dated markdown
    /// (`YYYYMMDD_slug.md`) carrying a `title` and `description`. Not a
    /// notation template — it gets the prose rules plus the content-page
    /// frontmatter rules (`C001`/`C002`) and the dated-filename rule
    /// (`C003`).
    BlogPost,
    /// A public workshop / teaching page under `web/content/workshops/`,
    /// carrying a `title` and `description`. Gets the prose rules plus the
    /// shared content-page rules (`C001`/`C002`).
    Workshop,
    /// Markdown slides with a checked outline.
    Presentation,
    /// A GitHub intake notation under `templates/github/`: the
    /// questionnaire that gathers what an issue or pull request needs, and
    /// the body that renders it. It carries a questionnaire like a notation
    /// template but is not a legal instrument, so it gets the
    /// questionnaire-grammar rules plus `N119` and none of the legal
    /// contract — see [`navigator_github_rules`].
    Github,
}

impl LintReport {
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    /// True when at least one violation is [`crate::Severity::Error`].
    ///
    /// `navigator project gate` fails the gate on this rather than on the
    /// mere presence of any violation, so [`crate::Severity::Warning`]
    /// advisories (e.g. "step not built yet") are reported without
    /// failing the build.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.violations
            .iter()
            .any(|v| crate::severity_for_code(v.code) == crate::Severity::Error)
    }
}

/// Decides whether a directory or file should be visited.
pub trait FileFilter: Send + Sync {
    fn include_dir(&self, path: &Path) -> bool;
    fn include_file(&self, path: &Path) -> bool;
}

/// The default filter: include the canonical `.agents/` skill catalog, skip
/// other hidden directories (`.git`, `.build`, `.claude`, `.codex`, …),
/// dependency and build output directories (`node_modules/`, `dist/`, and
/// `target/`), and lint every other `*.md` file.
///
/// Classification (`classify_source`) is what now decides a file's rule
/// set — a file with no notation frontmatter classifies as prose
/// [`DocumentKind::Markdown`] and is held only to the Markdown rules — so
/// there is no default name/directory allowlist: `validate` sees the whole
/// tree. `excluded_names` and `excluded_directories` remain as data (empty
/// by default) so a caller can still skip a vendored or generated subtree.
#[derive(Default)]
pub struct DefaultFileFilter {
    pub excluded_names: Vec<String>,
    pub excluded_directories: Vec<String>,
}

impl FileFilter for DefaultFileFilter {
    fn include_dir(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return true;
        };
        // `.agents/skills` is the one skill catalog, so it is the one hidden
        // directory worth walking. Everything else hidden is VCS, build, or
        // harness-local output — including `.claude/worktrees`, which holds
        // whole second copies of this tree and must never be linted as part
        // of it.
        if name.starts_with('.') && name != ".agents" {
            return false;
        }
        if matches!(name, "target" | "node_modules" | "dist") {
            return false;
        }
        !self.excluded_directories.iter().any(|n| n == name)
    }

    fn include_file(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let is_md = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
        if !is_md {
            return false;
        }
        if self.excluded_names.iter().any(|n| n == name) {
            return false;
        }
        // Reject if any ancestor directory matches an excluded name.
        for ancestor in path.components() {
            if let std::path::Component::Normal(seg) = ancestor {
                if let Some(s) = seg.to_str() {
                    if self.excluded_directories.iter().any(|n| n == s) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// Orchestrates a set of [`Rule`]s over a directory of markdown files.
pub struct RuleEngine {
    rules: Vec<Box<dyn Rule>>,
    filter: Box<dyn FileFilter>,
}

impl RuleEngine {
    #[must_use]
    pub fn new(rules: Vec<Box<dyn Rule>>) -> Self {
        Self {
            rules,
            filter: Box::new(DefaultFileFilter::default()),
        }
    }

    #[must_use]
    pub fn with_filter(mut self, filter: Box<dyn FileFilter>) -> Self {
        self.filter = filter;
        self
    }

    /// Walk `dir`, lint every included markdown file, and return the
    /// aggregated report. Returns an `io::Error` if the directory
    /// can't be read or a file fails to load.
    pub fn lint_directory(&self, dir: &Path) -> io::Result<LintReport> {
        let mut report = LintReport::default();
        for entry in WalkDir::new(dir)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.file_type().is_dir() && e.depth() > 0 {
                    self.filter.include_dir(e.path())
                } else {
                    true
                }
            })
        {
            let entry = entry.map_err(io::Error::other)?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if !self.filter.include_file(path) {
                continue;
            }
            let (file, decode_violation) = {
                let bytes = fs::read(path)?;
                decode_source(path, &bytes)
            };
            if let Some(violation) = decode_violation {
                report.violations.push(violation);
            }
            for rule in &self.rules {
                report.violations.extend(rule.lint(&file));
            }
            report.files_scanned += 1;
        }
        Ok(report)
    }
}

/// A rule engine that chooses the rule set per file.
///
/// Prose Markdown gets [`navigator_markdown_only_rules`]; notation
/// templates get [`navigator_default_rules`]. This is the workspace-wide
/// mode for mixed trees where marketing/blog/docs files and notation
/// templates can all carry YAML frontmatter without sharing the same
/// semantic contract.
pub struct ClassifiedRuleEngine {
    filter: Box<dyn FileFilter>,
    valid_question_codes: Vec<String>,
    form_pins: std::collections::BTreeMap<String, String>,
}

impl ClassifiedRuleEngine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            filter: Box::new(DefaultFileFilter::default()),
            valid_question_codes: canonical_question_codes(),
            form_pins: std::collections::BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn with_question_codes(mut self, codes: Vec<String>) -> Self {
        self.valid_question_codes = codes;
        self
    }

    #[must_use]
    pub fn with_filter(mut self, filter: Box<dyn FileFilter>) -> Self {
        self.filter = filter;
        self
    }

    /// Compare explicitly pinned form notations to the current published pins.
    #[must_use]
    pub fn with_form_pins(mut self, pins: impl IntoIterator<Item = (String, String)>) -> Self {
        self.form_pins = pins.into_iter().collect();
        self
    }

    /// Walk `dir`, classify every included markdown file, and lint it
    /// with the matching Neon Law Navigator rule set.
    pub fn lint_directory(&self, dir: &Path) -> io::Result<LintReport> {
        let mut report = LintReport::default();
        for entry in WalkDir::new(dir)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.file_type().is_dir() && e.depth() > 0 {
                    self.filter.include_dir(e.path())
                } else {
                    true
                }
            })
        {
            let entry = entry.map_err(io::Error::other)?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if !self.filter.include_file(path) {
                continue;
            }
            let (file, decode_violation) = {
                let bytes = fs::read(path)?;
                decode_source(path, &bytes)
            };
            if let Some(violation) = decode_violation {
                report.violations.push(violation);
            }
            report.violations.extend(lint_source_classified_with_codes(
                &file,
                &self.valid_question_codes,
            ));
            report
                .violations
                .extend(form_pin_warning(&file, &self.form_pins));
            report.files_scanned += 1;
        }
        Ok(report)
    }
}

fn form_pin_warning(
    file: &SourceFile,
    pins: &std::collections::BTreeMap<String, String>,
) -> Option<Violation> {
    let frontmatter = crate::frontmatter::extract(&file.contents)?;
    let code = crate::frontmatter::field(frontmatter, "form")?;
    let declared = crate::frontmatter::field(frontmatter, "form_sha256")?;
    let expected = pins.get(&code)?;
    (declared != *expected).then(|| Violation {
        path: file.path.clone(),
        line: 1,
        range: 0..0,
        code: "N135",
        message: format!(
            "form `{code}` pins a superseded revision; review the current official blank"
        ),
    })
}

impl Default for ClassifiedRuleEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Cross-file check (`N111`): every notation template's filename stem —
/// the identifier that uniquely identifies a template — must be unique
/// across `dir`. A duplicate stem means two
/// templates claim the same identity, which breaks import and the
/// per-Project archive key, so it is reported as a violation on the
/// second (and later) file in sorted-path order. This is a directory
/// pass, not a per-file [`Rule`], because uniqueness is only visible
/// across the whole tree.
pub fn code_uniqueness_violations(
    dir: &Path,
    filter: &dyn FileFilter,
) -> io::Result<Vec<Violation>> {
    use std::collections::HashMap;

    // Collect (path, code) for every classified NotationTemplate, then
    // sort by path so "first declaration" is deterministic regardless of
    // filesystem walk order.
    let mut entries: Vec<(PathBuf, String, String)> = Vec::new();
    for entry in WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() && e.depth() > 0 {
                filter.include_dir(e.path())
            } else {
                true
            }
        })
    {
        let entry = entry.map_err(io::Error::other)?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !filter.include_file(path) {
            continue;
        }
        let contents = fs::read_to_string(path)?;
        let file = SourceFile {
            path: PathBuf::from(path),
            contents,
        };
        if classify_source(&file) != DocumentKind::NotationTemplate {
            continue;
        }
        let Some(code) = file
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !code.is_empty() {
            entries.push((file.path, code, file.contents));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut first_seen: HashMap<String, PathBuf> = HashMap::new();
    let mut violations = Vec::new();
    for (path, code, contents) in entries {
        if let Some(prev) = first_seen.get(&code) {
            violations.push(Violation {
                code: "N111",
                path: path.clone(),
                line: 1,
                range: crate::line_byte_range(&contents, 1),
                message: format!(
                    "Duplicate template filename stem `{code}`; already used by `{}`",
                    prev.display()
                ),
            });
        } else {
            first_seen.insert(code, path);
        }
    }
    Ok(violations)
}

/// Cross-file check (`N124`): every notation template code named by a
/// services catalog must be declared under `templates/notations/`. A dangling
/// reference would leave a public service with no notation to open.
pub fn service_template_violations(
    dir: &Path,
    filter: &dyn FileFilter,
) -> io::Result<Vec<Violation>> {
    #[derive(Debug, Deserialize)]
    struct ServicesCatalog {
        #[serde(default)]
        services: Vec<ServiceReference>,
    }

    #[derive(Debug, Deserialize)]
    struct ServiceReference {
        id: String,
        #[serde(default)]
        template: Option<String>,
    }

    let mut template_codes = std::collections::BTreeSet::new();
    let mut catalogs = Vec::new();

    for entry in WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() && e.depth() > 0 {
                filter.include_dir(e.path())
            } else {
                true
            }
        })
    {
        let entry = entry.map_err(io::Error::other)?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let is_services_catalog =
            path.file_name().and_then(|name| name.to_str()) == Some("services-catalog.yaml");
        if !filter.include_file(path) && !is_services_catalog {
            continue;
        }
        let contents = fs::read_to_string(path)?;

        if is_services_catalog {
            if let Ok(catalog) = serde_yaml::from_str::<ServicesCatalog>(&contents) {
                catalogs.push((path.to_path_buf(), contents.clone(), catalog.services));
            }
        }

        if is_notation_catalog_path(path) {
            let file = SourceFile {
                path: path.to_path_buf(),
                contents,
            };
            if classify_source(&file) == DocumentKind::NotationTemplate {
                let code = file.path.file_stem().and_then(|stem| stem.to_str());
                template_codes.extend(code.map(str::to_string));
            }
        }
    }

    let mut violations = Vec::new();
    for (path, contents, services) in catalogs {
        for service in services {
            let Some(template) = service.template else {
                continue;
            };
            if template_codes.contains(&template) {
                continue;
            }
            let line = contents
                .lines()
                .enumerate()
                .find_map(|(index, line)| {
                    (line.contains("template:") && line.contains(&template)).then_some(index + 1)
                })
                .unwrap_or(1);
            violations.push(Violation {
                code: "N124",
                path: path.clone(),
                line,
                range: crate::line_byte_range(&contents, line),
                message: format!(
                    "Service `{}` names notation template `{template}`, but no template with that code exists under `templates/notations/`",
                    service.id
                ),
            });
        }
    }
    Ok(violations)
}

fn is_notation_catalog_path(path: &Path) -> bool {
    let components: Vec<_> = path.components().collect();
    components.windows(2).any(|pair| {
        pair[0].as_os_str() == std::ffi::OsStr::new("templates")
            && pair[1].as_os_str() == std::ffi::OsStr::new("notations")
    })
}

#[derive(Debug, Deserialize)]
struct CanonicalQuestions {
    records: Vec<CanonicalQuestion>,
}

#[derive(Debug, Deserialize)]
struct CanonicalQuestion {
    code: String,
}

/// The canonical seeded question-code registry, bundled from
/// `store/seeds/Question.yaml` so the CLI, LSP, and CI all validate
/// notation templates against the same list the workspace seeds.
#[must_use]
pub fn canonical_question_codes() -> Vec<String> {
    const QUESTION_YAML: &str = include_str!("../../store/seeds/Question.yaml");
    serde_yaml::from_str::<CanonicalQuestions>(QUESTION_YAML)
        .expect("embedded store/seeds/Question.yaml must deserialize for N104 validation")
        .records
        .into_iter()
        .map(|q| q.code)
        .collect()
}

/// The canonical Neon Law Navigator rule set, in the stable presentation
/// order. `N104` validates questionnaire states against the canonical
/// `store/seeds/Question.yaml` question-code list by default.
#[must_use]
#[allow(clippy::too_many_lines)] // One flat registry list; its order is pinned by a test.
pub fn navigator_default_rules() -> Vec<Box<dyn Rule>> {
    use crate::{
        E002EventTemplateExclusive, F101FrontmatterTitle, F102RespondentType,
        F103SnakeCaseFilename, F104FlowQuestionCodes, F105ConfidentialRequired,
        F106LawyerReviewRequired, F107SignaturePlaceholders, F108TemplateCodeRequired,
        F109OutputFormat, F110JurisdictionPath, F112WorkflowStepNotBuilt, F113TypeGrounding,
        F114ForParentOrdering, F115PathResolution, F116LawyerReviewGatesSubmission,
        F117GlossaryBackedCustomText, F118QuestionnaireRoutes, F120BodyStateGrounding,
        F121GeneratePdfPrecedesSignature, F122QuestionnaireStateIsRead, F123HarvardOutlineRequired,
        F125OutlineSubsectionIsQuoted, F128OriginUrlOnlyOnForms, F129AudiencesOnlyCustom,
        F130PleadingBodyHasNoCaption, F131TemplateHasNoDraftingMarkers,
        F133PleadingDocketUndeclared, M001HeadingIncrement, M003HeadingStyle, M004ULStyle,
        M005ListIndent, M007ULIndent, M009NoTrailingSpaces, M010NoHardTabs, M011NoReversedLinks,
        M012NoMultipleBlanks, M018NoMissingSpaceATX, M019NoMultipleSpaceATX,
        M020NoMissingSpaceClosedATX, M021NoMultipleSpaceClosedATX, M022BlanksAroundHeadings,
        M023HeadingStartLeft, M024NoDuplicateHeading, M025SingleH1, M026NoTrailingPunctuation,
        M027NoMultipleSpaceBlockquote, M028NoBlanksBlockquote, M029OLPrefix, M030ListMarkerSpace,
        M031BlanksAroundFences, M032BlanksAroundLists, M034NoBareUrls, M035HRStyle,
        M037NoSpaceInEmphasis, M038NoSpaceInCode, M039NoSpaceInLinks, M040FencedCodeLanguage,
        M042NoEmptyLinks, M045NoAltText, M046CodeBlockStyle, M047SingleTrailingNewline,
        M048CodeFenceStyle, M049EmphasisStyle, M050StrongStyle, M051LinkFragments,
        M052ReferenceLinksImages, M053LinkImageReferenceDefinitions, M054LinkImageStyle,
        M055TablePipeStyle, M056TableColumnCount, M057RelativeLinkResolves, M058BlanksAroundTables,
        M059DescriptiveLinkText, M060TableColumnStyle, M061WebPortableLink, S101LineLength,
        S102LinePacking, S103KindEnum, S104MissingKind,
    };
    vec![
        Box::new(S101LineLength::default()),
        // S102 sits next to S101: the two line-length rules are a pair,
        // one policing the upper bound and one the lower. It runs on
        // notation templates as well as prose because a notation body is
        // the text a client reads off a rendered instrument, so a ragged
        // wrap shows up in the PDF. The rule already holds back every
        // construct in a template whose line breaks carry meaning —
        // frontmatter outside a folded scalar, fenced blocks, tables,
        // headings, list items, and any line ending in a hard break, which
        // is what a signature block is made of.
        Box::new(S102LinePacking::default()),
        // S103/S104 are cross-cutting (they validate the `kind:`
        // discriminator on every file), so they live in the default set
        // and survive the markdown-only filter, which only drops the N and
        // E families. S103 checks a declared value; S104 checks that a file
        // carrying notation/event structure declared one at all.
        Box::new(S103KindEnum),
        Box::new(S104MissingKind),
        Box::new(crate::S105DocumentTerminology),
        // S106 is cross-cutting like the kind checks: encoding hygiene is
        // a property of every Markdown file, template or prose. See the
        // rule's module doc for the PR #142 corruption it exists to catch.
        Box::new(crate::s106::S106MarkdownHygiene),
        // S107 reads only `.agents/skills/*/SKILL.md`: a filing skill's
        // metadata is what makes courts searchable by vendor and county.
        Box::new(crate::S107CourtFilingMetadata),
        Box::new(F101FrontmatterTitle),
        Box::new(F102RespondentType),
        Box::new(F103SnakeCaseFilename),
        Box::new(F104FlowQuestionCodes::new(canonical_question_codes())),
        Box::new(F105ConfidentialRequired),
        Box::new(F106LawyerReviewRequired),
        Box::new(F107SignaturePlaceholders),
        Box::new(F108TemplateCodeRequired),
        Box::new(F109OutputFormat),
        Box::new(F110JurisdictionPath),
        Box::new(F112WorkflowStepNotBuilt),
        Box::new(F113TypeGrounding),
        Box::new(F114ForParentOrdering),
        Box::new(F115PathResolution),
        Box::new(F116LawyerReviewGatesSubmission),
        Box::new(F117GlossaryBackedCustomText),
        Box::new(F118QuestionnaireRoutes),
        Box::new(F120BodyStateGrounding),
        Box::new(F121GeneratePdfPrecedesSignature),
        Box::new(F122QuestionnaireStateIsRead),
        Box::new(F123HarvardOutlineRequired),
        // N125 sits beside N123: it reports the subsection N123 cannot
        // see, because a flush-left bold-led paragraph never enters the
        // heading list or the block-quote pass.
        Box::new(F125OutlineSubsectionIsQuoted),
        Box::new(F128OriginUrlOnlyOnForms),
        Box::new(F129AudiencesOnlyCustom),
        Box::new(F130PleadingBodyHasNoCaption),
        Box::new(F131TemplateHasNoDraftingMarkers),
        Box::new(crate::clauses::ClauseReferences::default()),
        // N133 sits beside N132 in presentation order: both speak to how a
        // Project pleading binds its case. It is an advisory — the renderer
        // already refuses an undeclared case number at render time — so the
        // severity map in lib.rs keeps it a Warning.
        Box::new(F133PleadingDocketUndeclared),
        Box::new(crate::F134AgreementLetterOutput),
        Box::new(crate::F136OnboardingClientSignature),
        // Mutual exclusivity runs on templates too: a template that wrongly
        // declares a `starts_at` timestamp is flagged here (the event side
        // is enforced by `navigator_event_rules`).
        Box::new(E002EventTemplateExclusive),
        Box::new(M001HeadingIncrement),
        Box::new(M003HeadingStyle),
        Box::new(M004ULStyle),
        Box::new(M005ListIndent),
        Box::new(M007ULIndent),
        Box::new(M009NoTrailingSpaces),
        Box::new(M010NoHardTabs),
        Box::new(M011NoReversedLinks),
        Box::new(M012NoMultipleBlanks),
        Box::new(M018NoMissingSpaceATX),
        Box::new(M019NoMultipleSpaceATX),
        Box::new(M020NoMissingSpaceClosedATX),
        Box::new(M021NoMultipleSpaceClosedATX),
        Box::new(M022BlanksAroundHeadings),
        Box::new(M023HeadingStartLeft),
        Box::new(M024NoDuplicateHeading),
        Box::new(M025SingleH1),
        Box::new(M026NoTrailingPunctuation),
        Box::new(M027NoMultipleSpaceBlockquote),
        Box::new(M028NoBlanksBlockquote),
        Box::new(M029OLPrefix),
        Box::new(M030ListMarkerSpace),
        Box::new(M031BlanksAroundFences),
        Box::new(M032BlanksAroundLists),
        Box::new(M034NoBareUrls),
        Box::new(M035HRStyle),
        Box::new(M037NoSpaceInEmphasis),
        Box::new(M038NoSpaceInCode),
        Box::new(M039NoSpaceInLinks),
        Box::new(M040FencedCodeLanguage),
        Box::new(M042NoEmptyLinks),
        Box::new(M045NoAltText),
        Box::new(M046CodeBlockStyle),
        Box::new(M047SingleTrailingNewline),
        Box::new(M048CodeFenceStyle),
        Box::new(M049EmphasisStyle),
        Box::new(M050StrongStyle),
        Box::new(M051LinkFragments),
        Box::new(M052ReferenceLinksImages),
        Box::new(M053LinkImageReferenceDefinitions),
        Box::new(M054LinkImageStyle),
        Box::new(M055TablePipeStyle),
        Box::new(M056TableColumnCount),
        Box::new(M057RelativeLinkResolves),
        Box::new(M058BlanksAroundTables),
        Box::new(M059DescriptiveLinkText),
        Box::new(M060TableColumnStyle),
        Box::new(M061WebPortableLink),
    ]
}

/// The default notation-template rules with strict question-code
/// validation enabled by a caller-supplied registry. No database is
/// touched here; callers decide whether and how to load the codes.
#[must_use]
pub fn navigator_default_rules_with_codes(valid_codes: &[String]) -> Vec<Box<dyn Rule>> {
    let mut rules = navigator_default_rules();
    for rule in &mut rules {
        if rule.code() == "N104" {
            *rule = Box::new(crate::F104FlowQuestionCodes::new(
                valid_codes.iter().cloned(),
            ));
        }
    }
    rules
}

/// The Markdown-only subset of [`navigator_default_rules`] — every
/// rule except the N-family, plus `M036`. Suitable for linting arbitrary
/// prose markdown (READMEs, blog posts, marketing copy) that doesn't
/// carry the Neon Law Navigator notation frontmatter.
///
/// `S102` (line-packing) comes from the default set, since the files that
/// render into a signed instrument need their wrap checked and the rule's
/// own guards already spare structured YAML. Only [`navigator_github_rules`]
/// opts out, and it says why.
#[must_use]
pub fn navigator_markdown_only_rules() -> Vec<Box<dyn Rule>> {
    // Drop both the N-family (notation) and the E-family (event) rules:
    // plain prose is neither a template nor an event. The event rules are
    // re-added explicitly by `navigator_event_rules`.
    let mut rules: Vec<Box<dyn Rule>> = navigator_default_rules()
        .into_iter()
        .filter(|r| !r.code().starts_with('N') && !r.code().starts_with('E'))
        .collect();
    // M036 (emphasis-as-heading) is prose-only, not in the default
    // (notation-template) set: legal template bodies legitimately set
    // standalone bold labels in signature blocks (`**Employee**`), which
    // are not headings. Slot it in canonical order, right after M035.
    let insert_m036 = rules
        .iter()
        .position(|r| r.code() == "M035")
        .map_or(rules.len(), |i| i + 1);
    rules.insert(insert_m036, Box::new(crate::M036NoEmphasisAsHeading));
    // S102 needs no insert: it lives in the default set and survives the
    // N/E filter, exactly like S101 and the kind checks.
    rules
}

/// The rule set for a dated public event markdown file.
///
/// Events get the prose Markdown rules (so headings, links, and the
/// 120-character budget are still enforced on the body), the shared
/// content-page rules (`C001`/`C002` — an event page needs a `title` and
/// a `description` the same way a blog post does), plus the E-family
/// event-contract rules. They deliberately do *not* get the N-family
/// notation rules — an event is not a template.
#[must_use]
pub fn navigator_event_rules() -> Vec<Box<dyn Rule>> {
    use crate::{E001EventTimestamp, E002EventTemplateExclusive, E004EventLumaLink};
    let mut rules = navigator_content_page_rules();
    rules.push(Box::new(E001EventTimestamp));
    rules.push(Box::new(E002EventTemplateExclusive));
    rules.push(Box::new(E004EventLumaLink));
    rules
}

/// Prose Markdown rules plus the shared content-page frontmatter rules
/// (`C001` title, `C002` description). This is the base for every
/// published `web/content` page that is not a notation template —
/// events, blog posts, and workshops — each of which then adds its
/// own kind-specific rule(s).
#[must_use]
fn navigator_content_page_rules() -> Vec<Box<dyn Rule>> {
    use crate::{C001ContentTitle, C002ContentDescription};
    let mut rules = navigator_markdown_only_rules();
    rules.push(Box::new(C001ContentTitle));
    rules.push(Box::new(C002ContentDescription));
    rules
}

/// The rule set for a blog post under `web/content/blog/`: the shared
/// content-page rules plus `C003`, which pins the `YYYYMMDD_slug.md`
/// filename the loader silently depends on.
#[must_use]
pub fn navigator_blog_rules() -> Vec<Box<dyn Rule>> {
    let mut rules = navigator_content_page_rules();
    rules.push(Box::new(crate::C003BlogFilename));
    rules
}

/// The rule set for a public workshop page under
/// `web/content/workshops/`: the shared content-page rules (a workshop
/// page needs a `title` and `description` like any other content page).
/// It carries no kind-specific filename rule — workshop materials are
/// named by topic, not a dated/quarterly convention.
#[must_use]
pub fn navigator_workshop_rules() -> Vec<Box<dyn Rule>> {
    navigator_content_page_rules()
}

/// The N-family rules a `kind: github` notation is held to.
///
/// A GitHub notation borrows the questionnaire grammar, so every rule that
/// checks *that grammar* applies: the states are typed (`N113`), the chain
/// is linear (`N118`), the body's placeholders resolve against declared
/// states (`N115` for the dotted paths, `N120` for the bare typed tokens),
/// every state it declares is read back by that body (`N122`), and every
/// custom question is defined (`N104`, in questionnaire-only mode — a
/// GitHub notation renders a body and stops, so it declares no
/// `workflow:`).
///
/// Everything the legal contract adds is deliberately absent, because a
/// GitHub notation has nothing for those rules to check: no respondent
/// (`N102`), no confidentiality classification (`N105`), no lawyer review or
/// outbound submission to gate (`N106`, `N116`), no signature block
/// (`N107`), no render format or unique filename code (`N108`, `N109`, `N111`), no
/// jurisdiction or legal shelf (`N110`), and no `__for_` role nesting
/// (`N114`). `N117`'s free-text allowlist is legal-glossary reasoning — it
/// exists so client facts get typed states instead of prose — and a GitHub
/// notation holds no client facts at all, only engineering narrative, so it
/// is not applied here.
const GITHUB_NOTATION_RULE_CODES: &[&str] = &[
    "N101", "N103", "N104", "N113", "N115", "N118", "N120", "N122",
];

/// The rule set for a GitHub intake notation under `templates/github/`.
///
/// Built from the notation set rather than the prose set on purpose: it
/// keeps `S101`'s hard 120-character limit but not `S102`'s greedy reflow,
/// which fights a file whose prose sits alongside structured YAML.
#[must_use]
pub fn navigator_github_rules() -> Vec<Box<dyn Rule>> {
    navigator_github_rules_with_codes(&canonical_question_codes())
}

/// [`navigator_github_rules`] with a caller-supplied question-code registry.
#[must_use]
pub fn navigator_github_rules_with_codes(valid_codes: &[String]) -> Vec<Box<dyn Rule>> {
    let mut rules: Vec<Box<dyn Rule>> = navigator_default_rules()
        .into_iter()
        .filter(|rule| {
            let code = rule.code();
            // S102 is dropped here and nowhere else. A GitHub intake
            // notation renders into an issue body rather than an
            // instrument somebody signs, and its prose sits inline with
            // structured YAML that the greedy reflow fights.
            if code == "S102" {
                return false;
            }
            let family = code.starts_with('N') || code.starts_with('E');
            !family || GITHUB_NOTATION_RULE_CODES.contains(&code)
        })
        .collect();
    for rule in &mut rules {
        if rule.code() == "N104" {
            *rule = Box::new(crate::F104FlowQuestionCodes::questionnaire_only(
                valid_codes.iter().cloned(),
            ));
        }
    }
    rules.push(Box::new(crate::F119GithubNotation));
    rules
}

/// Classify a source file before choosing its validation rule set.
///
/// Classification reads the declared `kind:` and **only** that — it does
/// not infer the family from a `questionnaire:`/`workflow:` block, a
/// `starts_at:` timestamp, or the file's path. A declared `kind:` names
/// the family outright; a file that declares none (or an unrecognized
/// value) is plain prose [`DocumentKind::Markdown`]. [`crate::S103KindEnum`]
/// flags a bad value and [`crate::S104MissingKind`] flags a file that
/// carries notation/event structure yet forgot to declare a kind, so a
/// real template can never silently classify as prose.
#[must_use]
pub fn classify_source(file: &SourceFile) -> DocumentKind {
    let Some(kind) = crate::kind::declared(&file.contents) else {
        return DocumentKind::Markdown;
    };
    // A matter page kind is declared in a Project manifest's `pages:`
    // block, never in Markdown frontmatter. Such a file is prose, and
    // `S103` refuses its `kind:` with a pointer to `pages:`.
    if kind.is_dashboard() {
        return DocumentKind::Markdown;
    }
    match kind {
        crate::kind::Kind::Event => DocumentKind::Event,
        crate::kind::Kind::Post => DocumentKind::BlogPost,
        crate::kind::Kind::Workshop => DocumentKind::Workshop,
        crate::kind::Kind::Presentation => DocumentKind::Presentation,
        crate::kind::Kind::Github => DocumentKind::Github,
        // The content kinds are exhausted above; every other kind is held to
        // the notation rules.
        _ => DocumentKind::NotationTemplate,
    }
}

/// The rule set for a Project manifest's `pages:` block: the D-family
/// rules that check each declared [Matter Page](crate::pages) against its
/// kind's skeleton. The CLI's manifest pass runs it over `navigator.yaml`;
/// it is never selected for a Markdown file.
#[must_use]
pub fn navigator_pages_rules() -> Vec<Box<dyn Rule>> {
    vec![
        Box::new(crate::D001UnknownSection),
        Box::new(crate::D002OutOfCatalogSection),
        Box::new(crate::D003RequiredSection),
        Box::new(crate::D004LensComposition),
        Box::new(crate::D005LensSection),
    ]
}

/// Every D-family violation in a `navigator.yaml`'s `pages:` block.
#[must_use]
pub fn lint_pages(file: &SourceFile) -> Vec<Violation> {
    navigator_pages_rules()
        .iter()
        .flat_map(|rule| rule.lint(file))
        .collect()
}

#[must_use]
pub fn navigator_classified_rules(file: &SourceFile) -> Vec<Box<dyn Rule>> {
    navigator_classified_rules_with_codes(file, &canonical_question_codes())
}

#[must_use]
pub fn navigator_classified_rules_with_codes(
    file: &SourceFile,
    valid_codes: &[String],
) -> Vec<Box<dyn Rule>> {
    match classify_source(file) {
        DocumentKind::Markdown => navigator_markdown_only_rules(),
        DocumentKind::NotationTemplate => navigator_default_rules_with_codes(valid_codes),
        DocumentKind::Event => navigator_event_rules(),
        DocumentKind::BlogPost => navigator_blog_rules(),
        DocumentKind::Workshop => navigator_workshop_rules(),
        DocumentKind::Presentation => vec![
            Box::new(crate::S103KindEnum),
            Box::new(crate::S104MissingKind),
            Box::new(crate::presentation::PresentationOutline),
        ],
        DocumentKind::Github => navigator_github_rules_with_codes(valid_codes),
    }
}

#[must_use]
pub fn lint_source_classified(file: &SourceFile) -> Vec<Violation> {
    lint_source_classified_with_codes(file, &canonical_question_codes())
}

/// Rules that read the checkout around a file, not just its bytes. `M057`
/// resolves each relative link against the files beside it on disk; a
/// server holding only a pushed template has no checkout to resolve
/// against, so it would flag every relative link. `navigator project gate`
/// and `navigator notation preview --offline` run it from the checkout.
pub const CHECKOUT_ONLY_RULE_CODES: &[&str] = &["M057"];

/// Every Error-severity violation in one template, under the rule set
/// `navigator project gate` selects for it: the classified set with the
/// canonical question-code registry. The local half of the single
/// blocking verdict — `navigator notation preview --offline` reports it.
#[must_use]
pub fn blocking_violations(file: &SourceFile) -> Vec<Violation> {
    lint_source_classified(file)
        .into_iter()
        .filter(|violation| crate::severity_for_code(violation.code) == crate::Severity::Error)
        .collect()
}

/// The blocking verdict on a template held as bytes with no checkout around
/// it — what the server refuses at draft push and notation create. A
/// blueprint is a template by where it sits, so it always gets the notation
/// set the gate selects for a template (the canonical question registry
/// included), less [`CHECKOUT_ONLY_RULE_CODES`]. A file that declares no
/// `kind:` meets the same refusal in the gate through `S104`'s template-lane
/// check. A template the gate passes is never refused here for a rule the
/// gate did not run.
#[must_use]
pub fn blocking_violations_without_checkout(file: &SourceFile) -> Vec<Violation> {
    blocking_violations_with_expansion(file, file)
}

/// Validate a Draft against authored formatting and its expanded meaning.
#[must_use]
pub fn blocking_violations_with_expansion(
    authored: &SourceFile,
    expanded: &SourceFile,
) -> Vec<Violation> {
    navigator_default_rules()
        .iter()
        .filter(|rule| !CHECKOUT_ONLY_RULE_CODES.contains(&rule.code()))
        .flat_map(|rule| rule.lint(source_for_rule(rule.code(), authored, expanded)))
        .filter(|violation| crate::severity_for_code(violation.code) == crate::Severity::Error)
        .collect()
}

/// Formatting findings point to authored text. Notation rules check the
/// questionnaire and body after Clause composition.
#[must_use]
pub fn source_for_rule<'a>(
    code: &str,
    authored: &'a SourceFile,
    expanded: &'a SourceFile,
) -> &'a SourceFile {
    if code.starts_with('M') || matches!(code, "S101" | "S102" | "S106") {
        authored
    } else {
        expanded
    }
}

fn lint_source_classified_with_codes(file: &SourceFile, valid_codes: &[String]) -> Vec<Violation> {
    let rule_set = navigator_classified_rules_with_codes(file, valid_codes);
    rule_set.iter().flat_map(|r| r.lint(file)).collect()
}

#[cfg(test)]
mod tests {
    use super::{
        canonical_question_codes, classify_source, lint_source_classified, navigator_default_rules,
        ClassifiedRuleEngine, DefaultFileFilter, DocumentKind, FileFilter, RuleEngine,
    };
    use crate::{F101FrontmatterTitle, F102RespondentType, Rule, S101LineLength};
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    fn write(dir: &Path, rel: &str, contents: &str) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    /// Minimal three-rule set used by the engine integration tests
    /// that assert specific violation counts. The full default rule
    /// set is exercised by the parity test below.
    fn minimal_engine_rules() -> Vec<Box<dyn Rule>> {
        vec![
            Box::new(S101LineLength::default()),
            Box::new(F101FrontmatterTitle),
            Box::new(F102RespondentType),
        ]
    }

    fn source(path: &str, contents: &str) -> crate::SourceFile {
        crate::SourceFile {
            path: PathBuf::from(path),
            contents: contents.to_string(),
        }
    }

    #[test]
    fn default_filter_includes_every_markdown_file() {
        // Classification chooses the rule set after the default filter
        // presents every Markdown file, including README and CLAUDE.
        let f = DefaultFileFilter::default();
        assert!(f.include_file(Path::new("foo/bar.md")));
        assert!(f.include_file(Path::new("foo/README.md")));
        assert!(f.include_file(Path::new("foo/CLAUDE.md")));
        assert!(!f.include_file(Path::new("foo/notes.txt")));
    }

    #[test]
    fn filter_honors_explicit_excludes_as_data() {
        // The name/directory allowlists still work when a caller sets them;
        // they are just empty by default.
        let f = DefaultFileFilter {
            excluded_names: vec!["SKIP.md".to_string()],
            excluded_directories: vec!["vendored".to_string()],
        };
        assert!(!f.include_file(Path::new("foo/SKIP.md")));
        assert!(!f.include_file(Path::new("vendored/thing.md")));
        assert!(!f.include_dir(Path::new("foo/vendored")));
        assert!(f.include_file(Path::new("foo/keep.md")));
    }

    #[test]
    fn default_filter_includes_canonical_skills_and_skips_other_hidden_dirs() {
        let f = DefaultFileFilter::default();
        assert!(f.include_dir(Path::new("foo/.agents")));
        assert!(!f.include_dir(Path::new("foo/.git")));
        assert!(!f.include_dir(Path::new("foo/.claude")));
        assert!(!f.include_dir(Path::new("foo/.codex")));
        assert!(!f.include_dir(Path::new("foo/target")));
        assert!(!f.include_dir(Path::new("foo/node_modules")));
        assert!(!f.include_dir(Path::new("foo/dist")));
        assert!(f.include_dir(Path::new("foo/src")));
    }

    #[test]
    fn engine_returns_empty_report_for_directory_with_no_markdown() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "notes.txt", "not markdown");
        let report = RuleEngine::new(minimal_engine_rules())
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 0);
        assert!(report.is_clean());
    }

    #[test]
    fn has_errors_ignores_warning_severity_violations() {
        // A report carrying only a Warning-severity advisory (N112) is
        // not clean, but must not fail the gate.
        let report = super::LintReport {
            files_scanned: 1,
            violations: vec![crate::Violation {
                code: "N112",
                path: PathBuf::from("trust.md"),
                line: 1,
                range: 0..0,
                message: "step not built yet".to_string(),
            }],
        };
        assert!(
            !report.is_clean(),
            "a warning is still a reported violation"
        );
        assert!(!report.has_errors(), "a warning must not fail the gate");
    }

    #[test]
    fn has_errors_is_true_when_an_error_violation_is_present() {
        let report = super::LintReport {
            files_scanned: 1,
            violations: vec![crate::Violation {
                code: "N104",
                path: PathBuf::from("trust.md"),
                line: 1,
                range: 0..0,
                message: "unknown step".to_string(),
            }],
        };
        assert!(report.has_errors());
    }

    #[test]
    fn engine_lints_valid_file_with_no_violations() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "trust.md",
            "---\ntitle: Trust\nrespondent_type: entity\n---\n\nBody.",
        );
        let report = RuleEngine::new(minimal_engine_rules())
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 1);
        assert!(report.is_clean(), "{:?}", report.violations);
    }

    #[test]
    fn engine_aggregates_violations_across_rules_and_files() {
        let dir = TempDir::new().unwrap();
        // File 1: line too long AND missing respondent_type.
        write(
            dir.path(),
            "a.md",
            &format!("---\ntitle: A\n---\n\n{}", "x".repeat(121)),
        );
        // File 2: missing title.
        write(
            dir.path(),
            "sub/b.md",
            "---\nrespondent_type: person\n---\n",
        );
        // File 3: valid — should produce no violations.
        write(
            dir.path(),
            "c.md",
            "---\ntitle: C\nrespondent_type: person_and_entity\n---\n",
        );
        let report = RuleEngine::new(minimal_engine_rules())
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 3);
        let codes: Vec<&str> = report.violations.iter().map(|v| v.code).collect();
        assert!(codes.contains(&"S101"));
        assert!(codes.contains(&"N101"));
        assert!(codes.contains(&"N102"));
        // No false positives from c.md.
        assert_eq!(report.violations.len(), 3);
    }

    /// Stable presentation order of the default rule set. Embedded
    /// literally so this test fails loudly if a future change
    /// silently reorders or drops a rule.
    const EXPECTED_DEFAULT_RULE_CODES: &[&str] = &[
        "S101", "S102", "S103", "S104", "S105", "S106", "S107", "N101", "N102", "N103", "N104",
        "N105", "N106", "N107", "N108", "N109", "N110", "N112", "N113", "N114", "N115", "N116",
        "N117", "N118", "N120", "N121", "N122", "N123", "N125", "N128", "N129", "N130", "N131",
        "N132", "N133", "N134", "N136", "E002", "M001", "M003", "M004", "M005", "M007", "M009",
        "M010", "M011", "M012", "M018", "M019", "M020", "M021", "M022", "M023", "M024", "M025",
        "M026", "M027", "M028", "M029", "M030", "M031", "M032", "M034", "M035", "M037", "M038",
        "M039", "M040", "M042", "M045", "M046", "M047", "M048", "M049", "M050", "M051", "M052",
        "M053", "M054", "M055", "M056", "M057", "M058", "M059", "M060", "M061",
    ];

    #[test]
    fn navigator_default_rule_codes_are_stable() {
        let actual_codes: Vec<&'static str> =
            navigator_default_rules().iter().map(|r| r.code()).collect();
        assert_eq!(
            actual_codes, EXPECTED_DEFAULT_RULE_CODES,
            "default rule set order drifted; update EXPECTED_DEFAULT_RULE_CODES intentionally if this was on purpose"
        );
    }

    #[test]
    fn canonical_question_codes_include_custom_text() {
        let codes = canonical_question_codes();
        assert!(
            codes.iter().any(|code| code == "custom_text"),
            "canonical question registry should include the reusable custom_text prompt code"
        );
    }

    #[test]
    fn letter_output_on_agreements_is_advisory() {
        for (kind, output, warns) in [
            ("agreement", "output: letter\n", true),
            ("agreement", "output: client_letter\n", true),
            ("agreement", "output: contract\n", false),
            ("agreement", "", false),
            ("letter", "output: letter\n", false),
            ("letter", "output: client_letter\n", false),
        ] {
            let file = source(
                "templates/sample.md",
                &format!("---\nkind: {kind}\n{output}---\n"),
            );
            let warnings: Vec<_> = super::lint_source_classified(&file)
                .into_iter()
                .filter(|violation| violation.code == "N134")
                .collect();
            assert_eq!(warnings.len(), usize::from(warns), "{kind} {output}");
            for warning in warnings {
                assert_eq!(
                    crate::severity_for_code(warning.code),
                    crate::Severity::Warning
                );
                assert!(warning
                    .message
                    .contains("Use `output: contract` or omit `output:`"));
            }
        }
    }

    /// LAW-30: a notation template renders into an instrument somebody
    /// signs, so `S102` runs on it and a body wrapped at 40 characters is
    /// reported.
    #[test]
    fn s102_runs_on_a_notation_template() {
        let file = source(
            "templates/onboarding__letter.md",
            "---\nkind: onboarding\n---\n\nShort line.\nAnother short line.\n",
        );
        assert_eq!(
            super::classify_source(&file),
            DocumentKind::NotationTemplate
        );
        let codes: Vec<&'static str> = super::navigator_classified_rules(&file)
            .iter()
            .map(|r| r.code())
            .collect();
        assert!(
            codes.contains(&"S102"),
            "a notation body renders into a signed document; it earns the packing rule",
        );

        let violations: Vec<crate::Violation> = super::navigator_classified_rules(&file)
            .iter()
            .flat_map(|r| r.lint(&file))
            .filter(|v| v.code == "S102")
            .collect();
        assert_eq!(
            violations.len(),
            1,
            "the under-packed body pair should report exactly once",
        );
    }

    /// The guard that makes the rule safe on a legal template: a signature
    /// block is a stack of hard-broken lines, and packing them would
    /// collapse the block on the rendered PDF.
    #[test]
    fn s102_leaves_a_signature_block_alone_on_a_notation_template() {
        let file = source(
            "templates/onboarding__letter.md",
            "---\nkind: onboarding\n---\n\nBy: {{firm.signature}}\\\nDate: {{firm.date}}\\\n\
             By: {{client.signature}}\\\nDate: {{client.date}}\\\n",
        );
        let violations: Vec<crate::Violation> = super::navigator_classified_rules(&file)
            .iter()
            .flat_map(|r| r.lint(&file))
            .filter(|v| v.code == "S102")
            .collect();
        assert!(
            violations.is_empty(),
            "hard-broken signature lines must never be packed: {violations:?}",
        );
    }

    #[test]
    fn navigator_markdown_only_rules_drop_n_family_and_add_m036() {
        use super::navigator_markdown_only_rules;
        let codes: Vec<&'static str> = navigator_markdown_only_rules()
            .iter()
            .map(|r| r.code())
            .collect();
        assert!(codes.iter().all(|c| !c.starts_with('N')));
        // The markdown-only set drops the event family too.
        assert!(codes.iter().all(|c| !c.starts_with('E')));
        let mut expected: Vec<&str> = EXPECTED_DEFAULT_RULE_CODES
            .iter()
            .copied()
            .filter(|c| !c.starts_with('N') && !c.starts_with('E'))
            .collect();
        // M036 (emphasis-as-heading) is prose-only — added to this set
        // rather than the default one — and sits in canonical order,
        // right after M035.
        let m036_pos = expected.iter().position(|c| *c == "M035").unwrap() + 1;
        expected.insert(m036_pos, "M036");
        // S102 is inherited from the default set rather than inserted
        // here, so it is already in `expected` at its canonical position.
        assert!(codes.contains(&"S102"));
        assert_eq!(codes, expected);
    }

    /// The GitHub set is the questionnaire-grammar subset plus `N119` — no
    /// more, no less. Pinned as an exact list so adding a legal rule to the
    /// default set cannot silently start applying it to a shelf that has
    /// nothing for it to check.
    #[test]
    fn navigator_github_rules_keep_the_questionnaire_subset_and_add_n119() {
        use super::{navigator_github_rules, GITHUB_NOTATION_RULE_CODES};
        let codes: Vec<&'static str> = navigator_github_rules().iter().map(|r| r.code()).collect();

        let n_codes: Vec<&str> = codes
            .iter()
            .copied()
            .filter(|c| c.starts_with('N'))
            .collect();
        let mut expected: Vec<&str> = GITHUB_NOTATION_RULE_CODES.to_vec();
        expected.push("N119");
        assert_eq!(n_codes, expected);

        // The legal contract is absent: no respondent, confidentiality,
        // lawyer review, signature, catalog code, jurisdiction, or the
        // free-text allowlist that exists to keep client facts typed.
        for absent in [
            "N102", "N105", "N106", "N107", "N108", "N109", "N110", "N112", "N114", "N116", "N117",
            "N121",
        ] {
            assert!(
                !codes.contains(&absent),
                "{absent} is legal-contract only and must not run on a GitHub notation",
            );
        }
        // The event family never applies, and the prose-only reflow rule
        // (S102) stays off a file whose text sits beside structured YAML.
        assert!(codes.iter().all(|c| !c.starts_with('E')));
        assert!(!codes.contains(&"S102"));
        // The cross-cutting kind checks and the hard line limit still run.
        for present in ["S101", "S103", "S104"] {
            assert!(codes.contains(&present), "{present} must still run");
        }
    }

    /// A GitHub notation classifies from its declared kind, and the
    /// classifier hands it the GitHub rule set.
    #[test]
    fn a_github_notation_classifies_and_gets_its_own_rule_set() {
        let file = source(
            "templates/github/create_issue.md",
            "---\nkind: github\ntitle: T\n---\n\nBody.\n",
        );
        assert_eq!(classify_source(&file), DocumentKind::Github);
        let codes: Vec<&'static str> = super::super::navigator_classified_rules(&file)
            .iter()
            .map(|r| r.code())
            .collect();
        assert!(codes.contains(&"N119"), "got {codes:?}");
        assert!(!codes.contains(&"N110"), "got {codes:?}");
    }

    /// `N104` in questionnaire-only mode still validates the questionnaire —
    /// it only stops demanding a `workflow:` a GitHub notation would never
    /// run. The two halves are asserted together so the relaxation cannot
    /// quietly widen into "skip the questionnaire too".
    #[test]
    fn questionnaire_only_n104_drops_the_workflow_requirement_and_nothing_else() {
        use crate::{F104FlowQuestionCodes, Rule};
        let no_workflow = source(
            "templates/github/create_issue.md",
            "---\nkind: github\ntitle: T\nquestionnaire:\n  BEGIN:\n    _: custom_text__x\n  \
             custom_text__x:\n    _: END\n  END: {}\nprompts:\n  x: P\n---\n\nBody.\n",
        );
        let codes = canonical_question_codes();
        assert!(
            F104FlowQuestionCodes::questionnaire_only(codes.clone())
                .lint(&no_workflow)
                .is_empty(),
            "a GitHub notation needs no workflow",
        );
        assert!(
            F104FlowQuestionCodes::new(codes.clone())
                .lint(&no_workflow)
                .iter()
                .any(|v| v.message.contains("Missing required `workflow` key")),
            "the legal mode still demands one",
        );

        // The questionnaire half is untouched: an undefined custom question
        // is still flagged in questionnaire-only mode.
        let undefined = source(
            "templates/github/create_issue.md",
            "---\nkind: github\ntitle: T\nquestionnaire:\n  BEGIN:\n    _: custom_text__x\n  \
             custom_text__x:\n    _: END\n  END: {}\n---\n\nBody.\n",
        );
        assert!(
            F104FlowQuestionCodes::questionnaire_only(codes)
                .lint(&undefined)
                .iter()
                .any(|v| v.message.contains("prompts")),
            "questionnaire validation must still run",
        );
    }

    #[test]
    fn classifier_treats_code_alone_as_markdown() {
        let file = source(
            "web/content/marketing/service.md",
            "---\ntitle: Service\ncode: sample\n---\n\nBody.\n",
        );
        assert_eq!(classify_source(&file), DocumentKind::Markdown);
    }

    #[test]
    fn publish_frontmatter_does_not_change_markdown_classification_or_validation() {
        let file = source(
            "docs/public-guide.md",
            "---\npublish: true\n---\n\n# Public guide\n",
        );
        assert_eq!(classify_source(&file), DocumentKind::Markdown);
        assert!(
            lint_source_classified(&file).is_empty(),
            "the docs publication flag is not a rules frontmatter key"
        );
    }

    #[test]
    fn structure_without_a_declared_kind_is_plain_markdown() {
        // Classification does not infer from structure: a file that
        // declares a questionnaire/workflow but no `kind:` is plain
        // Markdown (S104 flags the omission separately — see its tests).
        let questionnaire = source(
            "draft.md",
            "---\ntitle: Draft\nquestionnaire:\n  BEGIN:\n    _: END\n---\n",
        );
        let workflow = source(
            "draft.md",
            "---\ntitle: Draft\nworkflow:\n  BEGIN:\n    created: END\n---\n",
        );
        assert_eq!(classify_source(&questionnaire), DocumentKind::Markdown);
        assert_eq!(classify_source(&workflow), DocumentKind::Markdown);
    }

    #[test]
    fn a_declared_kind_names_the_family_directly() {
        // Every notation-family kind classifies as a notation template,
        // regardless of path or whether a questionnaire block is present.
        for value in [
            "letter",
            "filing",
            "will",
            "trust",
            "directive",
            "agreement",
            "onboarding",
            "offboarding",
            "memo",
        ] {
            let file = source(
                "anywhere.md",
                &format!("---\ntitle: T\nkind: {value}\n---\n"),
            );
            assert_eq!(
                classify_source(&file),
                DocumentKind::NotationTemplate,
                "kind `{value}` should classify as a notation template",
            );
        }
        // Content kinds map to their family regardless of path.
        let event = source("anywhere.md", "---\ntitle: T\nkind: event\n---\n");
        assert_eq!(classify_source(&event), DocumentKind::Event);
        let post = source("anywhere.md", "---\ntitle: T\nkind: post\n---\n");
        assert_eq!(classify_source(&post), DocumentKind::BlogPost);
        let workshop = source("anywhere.md", "---\ntitle: T\nkind: workshop\n---\n");
        assert_eq!(classify_source(&workshop), DocumentKind::Workshop);
    }

    #[test]
    fn unrecognized_kind_classifies_as_markdown() {
        // A bad `kind:` value names no family, so the file is plain
        // Markdown (S103 reports the bad value separately).
        let file = source(
            "draft.md",
            "---\ntitle: T\nkind: bogus\nworkflow:\n  BEGIN:\n    created: END\n---\n",
        );
        assert_eq!(classify_source(&file), DocumentKind::Markdown);
    }

    #[test]
    fn a_templates_path_alone_does_not_classify() {
        // Classification is declaration-driven, not path-driven: a file
        // under `templates/` with no `kind:` is plain Markdown.
        let plain = source("templates/trust/draft.md", "Plain body.\n");
        assert_eq!(classify_source(&plain), DocumentKind::Markdown);
        let titled = source("templates/trust/draft.md", "---\ntitle: T\n---\n\nBody.\n");
        assert_eq!(classify_source(&titled), DocumentKind::Markdown);
    }

    #[test]
    fn a_content_path_alone_does_not_classify() {
        // Path does not classify content pages either: a blog or workshop
        // file that forgets its `kind:` is plain Markdown (the corpus guard
        // test keeps the real content roots honest).
        let blog = source(
            "web/content/blog/20260625_going_all_in_on_rust.md",
            "---\ntitle: Going All-In on Rust\ndescription: Why.\n---\n\nBody.\n",
        );
        assert_eq!(classify_source(&blog), DocumentKind::Markdown);
        let workshop = source(
            "server/content/workshops/navigator/DEPLOY.md",
            "---\ntitle: Deploy\ndescription: How.\n---\n\nBody.\n",
        );
        assert_eq!(classify_source(&workshop), DocumentKind::Markdown);
    }

    #[test]
    fn blog_post_requires_title_description_and_dated_filename() {
        // A misnamed, under-specified post trips all three content rules:
        // missing title (C001), missing description (C002), bad filename
        // (C003) — none of which the loader would report; it would just
        // drop the post.
        let file = source(
            "web/content/blog/draft.md",
            "---\nkind: post\nslug: x\n---\n\nBody.\n",
        );
        let codes: Vec<&str> = lint_source_classified(&file)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(codes.contains(&"C001"), "expected C001, got {codes:?}");
        assert!(codes.contains(&"C002"), "expected C002, got {codes:?}");
        assert!(codes.contains(&"C003"), "expected C003, got {codes:?}");
        assert!(
            !codes.iter().any(|c| c.starts_with('N')),
            "a blog post is not a notation template: {codes:?}"
        );
    }

    #[test]
    fn plain_prose_never_gets_content_page_rules() {
        // A README-style prose doc has no title/description requirement —
        // the C-family must not leak onto ordinary Markdown.
        let file = source("docs/some-guide.md", "# Guide\n\nProse body.\n");
        let codes: Vec<&str> = lint_source_classified(&file)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(
            codes.is_empty(),
            "prose markdown must not trip C-family rules: {codes:?}"
        );
    }

    #[test]
    fn template_with_only_workflow_is_flagged_for_missing_questionnaire() {
        // The "both or neither" invariant: declaring one machine
        // classifies the file as a template (||), and N104 then requires
        // the other. A half-declared template never lints clean.
        let workflow_only = source(
            "templates/notations/neon_law/draft.md",
            "---\nkind: onboarding\ntitle: Draft\ncode: x__draft\nworkflow:\n  BEGIN:\n    created: END\n---\n",
        );
        let codes: Vec<&str> = lint_source_classified(&workflow_only)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(codes.contains(&"N104"), "expected N104, got {codes:?}");
        assert!(
            lint_source_classified(&workflow_only)
                .iter()
                .any(|v| v.code == "N104" && v.message.contains("questionnaire")),
            "N104 should name the missing questionnaire"
        );

        let questionnaire_only = source(
            "templates/notations/neon_law/draft.md",
            "---\nkind: onboarding\ntitle: Draft\ncode: x__draft\nquestionnaire:\n  BEGIN:\n    _: END\n---\n",
        );
        assert!(
            lint_source_classified(&questionnaire_only)
                .iter()
                .any(|v| v.code == "N104" && v.message.contains("workflow")),
            "N104 should name the missing workflow"
        );
    }

    #[test]
    fn declared_event_with_a_questionnaire_trips_e002() {
        // A file declared `kind: event` classifies as an Event; if it also
        // (wrongly) declares a questionnaire, E002 flags the conflict.
        let file = source(
            "web/content/events/20260702_bad.md",
            "---\nkind: event\nstarts_at: \"2026-07-02T11:00:00\"\nquestionnaire:\n  BEGIN:\n    _: END\n---\n",
        );
        assert_eq!(classify_source(&file), DocumentKind::Event);
        let codes: Vec<&str> = lint_source_classified(&file)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(codes.contains(&"E002"), "expected E002, got {codes:?}");
    }

    #[test]
    fn event_rules_apply_e_family_not_n_family() {
        // An event missing its timezone trips E001 but never an N-rule.
        let file = source(
            "web/content/events/20260702_x.md",
            "---\nkind: event\ntitle: X\nstarts_at: \"2026-07-02T11:00:00\"\nluma_url: https://luma.com/x\n---\n\nBody.\n",
        );
        let codes: Vec<&str> = lint_source_classified(&file)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(codes.contains(&"E001"), "expected E001, got {codes:?}");
        assert!(codes.iter().all(|c| !c.starts_with('N')));
    }

    #[test]
    fn template_with_timestamp_trips_e002() {
        let file = source(
            "templates/trust/draft.md",
            "---\nkind: filing\ntitle: T\ncode: x\nworkflow:\n  BEGIN:\n    a: END\nstarts_at: \"2026-07-02T11:00:00\"\n---\n",
        );
        let codes: Vec<&str> = lint_source_classified(&file)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(codes.contains(&"E002"), "expected E002, got {codes:?}");
    }

    #[test]
    fn classified_lint_does_not_apply_n_rules_to_code_only_content() {
        let file = source(
            "web/content/marketing/service.md",
            "---\ntitle: Service\ncode: sample\n---\n\nBody.\n",
        );
        let codes: Vec<&str> = lint_source_classified(&file)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(
            codes.is_empty(),
            "code-only content frontmatter must stay prose markdown, got {codes:?}",
        );
    }

    #[test]
    fn classified_lint_derives_code_from_template_filename() {
        let file = source(
            "onboarding__letter.md",
            r"---
kind: onboarding
title: Draft
respondent_type: person
confidential: true
questionnaire:
  BEGIN:
    created: person__client
  person__client:
    answered: END
workflow:
  BEGIN:
    created: lawyer_review
  lawyer_review:
    approved: END
---
Body.
",
        );
        let codes: Vec<&str> = lint_source_classified(&file)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(
            !codes.contains(&"N108"),
            "filename-derived template code needs no frontmatter field, got {codes:?}"
        );
    }

    #[test]
    fn classified_lint_rejects_unknown_question_code_from_canonical_registry() {
        let file = source(
            "templates/custom/draft.md",
            r"---
kind: onboarding
title: Draft
respondent_type: person
code: draft__unknown_question
confidential: true
questionnaire:
  BEGIN:
    _: not_a_seeded_question
  not_a_seeded_question:
    _: END
workflow:
  BEGIN:
    _: lawyer_review
  lawyer_review:
    _: END
---
Body.
",
        );
        let violations = lint_source_classified(&file);
        assert!(
            violations
                .iter()
                .any(|v| v.code == "N104" && v.message.contains("not_a_seeded_question")),
            "expected N104 for unknown canonical question code, got {violations:?}"
        );
    }

    #[test]
    fn classified_engine_lints_a_mixed_tree_from_the_filesystem_alone() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "web/content/marketing/service.md",
            "---\ntitle: Service\ncode: sample\n---\n\nBody.\n",
        );
        write(
            dir.path(),
            "templates/notations/neon_law/sample_trust.md",
            r"---
kind: trust
title: Nevada Trust
respondent_type: entity
jurisdiction: NV
confidential: true
questionnaire:
  BEGIN:
    created: person__client
  person__client:
    answered: END
workflow:
  BEGIN:
    created: lawyer_review
  lawyer_review:
    approved: END
---
Settlor: {{person__client.name}}
",
        );
        let report = ClassifiedRuleEngine::new()
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 2);
        // The trust template's `lawyer_review` gate is a mandatory human
        // step (StepStatus::Human), not deferred automation, so it earns
        // no advisory — the report is strictly clean.
        assert!(report.violations.is_empty(), "{:?}", report.violations);
    }

    #[test]
    fn code_uniqueness_flags_duplicate_filename_stems() {
        use super::code_uniqueness_violations;
        let dir = TempDir::new().unwrap();
        let tmpl = "---\nkind: trust\ntitle: T\nquestionnaire:\n  BEGIN:\n    _: END\n---\nBody.\n";
        // Two files have the `sample__trust` stem; one is unique. A stale
        // frontmatter value does not change the filename-derived identity.
        write(dir.path(), "templates/a/sample__trust.md", tmpl);
        write(
            dir.path(),
            "templates/b/sample__trust.md",
            &tmpl.replace("title: T", "title: T\ncode: different__code"),
        );
        write(dir.path(), "templates/c/sample__will.md", tmpl);
        let v = code_uniqueness_violations(dir.path(), &DefaultFileFilter::default()).unwrap();
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(v[0].code, "N111");
        // The second file in sorted order is the one flagged.
        let shown = &v[0].path;
        assert!(shown.ends_with("templates/b/sample__trust.md"), "{shown:?}");
        assert!(v[0].message.contains("sample__trust"));
    }

    #[test]
    fn engine_scans_readme_claude_but_skips_hidden_dirs_and_target() {
        let dir = TempDir::new().unwrap();
        // README/CLAUDE are not name-excluded: they are scanned like any
        // other markdown. Hidden directories and `target/` are skipped at the
        // walk level.
        write(dir.path(), "README.md", &"x".repeat(200));
        write(dir.path(), "CLAUDE.md", &"x".repeat(200));
        write(dir.path(), ".hidden/inside.md", &"x".repeat(200));
        write(dir.path(), "target/build.md", &"x".repeat(200));
        write(
            dir.path(),
            "good.md",
            "---\ntitle: Good\nrespondent_type: entity\n---\n",
        );
        let report = RuleEngine::new(minimal_engine_rules())
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 3);
        // good.md is clean; README/CLAUDE trip S101 (long line) and, lacking
        // frontmatter, the N101/N102 rules in this minimal set.
        assert!(report
            .violations
            .iter()
            .all(|v| v.path.ends_with("README.md") || v.path.ends_with("CLAUDE.md")));
        assert!(!report.is_clean());
    }

    #[test]
    fn a_custom_filter_narrows_both_engines() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "keep.md", "# Keep\n");
        write(dir.path(), "skip.md", "# Skip\n");
        write(dir.path(), "vendor/inner.md", "# Inner\n");
        let filter = || DefaultFileFilter {
            excluded_names: vec!["skip.md".to_string()],
            excluded_directories: vec!["vendor".to_string()],
        };
        let report = RuleEngine::new(minimal_engine_rules())
            .with_filter(Box::new(filter()))
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 1);
        let report = ClassifiedRuleEngine::new()
            .with_question_codes(Vec::new())
            .with_filter(Box::new(filter()))
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 1);
        assert!(!filter().include_file(Path::new("vendor/inner.md")));
        assert!(!filter().include_file(Path::new("..")));
        assert!(filter().include_dir(Path::new("..")));
    }

    #[test]
    fn a_superseded_form_pin_is_reported_and_a_current_one_is_not() {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            "a.md",
            "---\ntitle: T\nform: sample_form\nform_sha256: old\n---\n\n# T\n",
        );
        let pinned = |pin: &str| {
            ClassifiedRuleEngine::new()
                .with_form_pins([("sample_form".to_string(), pin.to_string())])
                .lint_directory(dir.path())
                .unwrap()
                .violations
                .iter()
                .filter(|v| v.code == "N135")
                .count()
        };
        assert_eq!(pinned("new"), 1);
        assert_eq!(pinned("old"), 0);
    }

    #[test]
    fn a_workshop_page_is_held_to_the_content_page_rules() {
        let page = source(
            "web/content/workshops/x.md",
            "---\nkind: workshop\n---\n\n# X\n",
        );
        let codes: Vec<&str> = lint_source_classified(&page)
            .iter()
            .map(|v| v.code)
            .collect();
        assert!(
            codes.contains(&"C001") || codes.contains(&"C002"),
            "{codes:?}"
        );
        assert_eq!(
            super::blocking_violations(&source("notes.md", "# Notes\n\nPlain prose.\n")),
            Vec::new()
        );
    }

    #[test]
    fn the_default_classified_engine_scans_with_the_default_filter() {
        let dir = TempDir::new().unwrap();
        write(dir.path(), "notes.md", "# Notes\n\nPlain prose.\n");
        write(dir.path(), "target/skipped.md", "# Skipped\n");
        write(dir.path(), "notes.txt", "not markdown\n");
        let report = ClassifiedRuleEngine::default()
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.files_scanned, 1);
        let named = DefaultFileFilter {
            excluded_names: Vec::new(),
            excluded_directories: vec!["archive".to_string()],
        };
        assert!(!named.include_file(Path::new("docs/archive/old.md")));
        assert!(named.include_file(Path::new("docs/current/new.md")));
    }

    #[test]
    fn a_plain_document_is_not_classified_as_a_template() {
        for contents in ["---\nkind: docket_deadline_board\n---\nBody.\n", "Prose.\n"] {
            let file = crate::SourceFile {
                path: PathBuf::from("a.md"),
                contents: contents.to_string(),
            };
            assert_eq!(classify_source(&file), DocumentKind::Markdown);
        }
    }

    #[test]
    fn the_default_filter_refuses_build_output_and_a_nameless_path() {
        let filter = DefaultFileFilter::default();
        assert!(!filter.include_file(Path::new("/")));
        assert!(!filter.include_dir(Path::new("docs/target")));
        assert!(!filter.include_file(Path::new("notes.txt")));
        assert!(filter.include_file(Path::new("docs/notes.md")));
    }

    #[test]
    fn a_file_that_is_not_utf8_is_reported_instead_of_passing() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.md"), [b'#', b' ', 0xff, b'\n']).unwrap();
        let report = RuleEngine::new(Vec::new())
            .lint_directory(dir.path())
            .unwrap();
        assert_eq!(report.violations.len(), 1);
    }

    #[test]
    fn a_repeated_code_is_judged_only_between_notation_templates() {
        let dir = TempDir::new().unwrap();
        let template = "---\nkind: onboarding\ntitle: T\nquestionnaire:\n  BEGIN:\n    _: END\n  END: {}\n---\n\nBody.\n";
        write(dir.path(), "a/letter.md", template);
        write(dir.path(), "b/letter.md", "# Plain prose\n");
        write(dir.path(), "b/letter.txt", template);
        let found = |dir: &Path| {
            super::code_uniqueness_violations(dir, &DefaultFileFilter::default())
                .unwrap()
                .len()
        };
        assert_eq!(found(dir.path()), 0);
        write(dir.path(), "c/letter.md", template);
        assert_eq!(found(dir.path()), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_whose_name_is_not_utf_8_matches_no_exclusion() {
        use std::os::unix::ffi::OsStrExt;
        let filter = DefaultFileFilter {
            excluded_directories: vec!["vendored".to_string()],
            ..DefaultFileFilter::default()
        };
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"\xff\xfe"));
        assert!(filter.include_file(&odd.join("note.md")));
        assert!(!filter.include_file(&odd.join("vendored/note.md")));
    }

    /// APFS refuses such a name, so only Linux can hold the file.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_template_whose_name_is_not_utf_8_claims_no_code() {
        use std::os::unix::ffi::OsStrExt;

        struct EveryFile;
        impl FileFilter for EveryFile {
            fn include_dir(&self, _: &Path) -> bool {
                true
            }
            fn include_file(&self, path: &Path) -> bool {
                path.extension().is_some_and(|ext| ext == "md")
            }
        }

        let dir = TempDir::new().unwrap();
        let template = "---\nkind: letter\ntitle: T\n---\nBody.\n";
        write(dir.path(), "templates/notations/named.md", template);
        for lane in ["templates/notations/a", "templates/notations/b"] {
            fs::create_dir_all(dir.path().join(lane)).unwrap();
            // The filter reads names as text, so `include_file` skips this
            // one; a filter that admits every file still finds no code.
            let name = std::ffi::OsStr::from_bytes(b"\xff\xfe.md");
            fs::write(dir.path().join(lane).join(name), template).unwrap();
        }
        write(
            dir.path(),
            "services-catalog.yaml",
            "services:\n  - id: known\n    template: named\n  - id: dangling\n    template: missing\n",
        );
        assert!(super::code_uniqueness_violations(dir.path(), &EveryFile)
            .unwrap()
            .is_empty());
        let found = super::service_template_violations(dir.path(), &EveryFile).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("missing"), "{found:?}");
    }
}
