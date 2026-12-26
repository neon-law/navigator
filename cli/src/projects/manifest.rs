//! Project-repository `navigator.yaml` — one accepted key set, one reader.
//!
//! `navigator project gate` and `navigator project drift` share this list so
//! a key one side honours cannot be a key the other refuses. Unknown keys are
//! refused by name. There is no per-repository exemption key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The filename a Project repository declares itself in.
pub const FILE: &str = "navigator.yaml";
/// The retired `.yml` spelling. A file of this name is a rename, not a second
/// schema.
pub const RETIRED_FILE: &str = "navigator.yml";

/// `Y004` — `host` must be a hostname.
pub const HOST_CODE: &str = "Y004";
/// `Y005` — `project` must be a Navigator Project code.
pub const PROJECT_CODE: &str = "Y005";
/// `Y006` — a top-level key outside the accepted set.
pub const UNKNOWN_KEY_CODE: &str = "Y006";
/// `Y007` — `no_live_row` must be a non-empty reason string.
pub const ROWLESS_CODE: &str = "Y007";
/// `Y008` — the manifest is `navigator.yaml`, not `navigator.yml`.
pub const RENAME_CODE: &str = "Y008";
/// `Y011` — a Project manifest must not carry YAML comment tokens.
pub const COMMENT_CODE: &str = "Y011";
/// `Y012` — `version` must be an exact release tag.
pub const VERSION_CODE: &str = "Y012";
/// `Y013` — the flat manifest shape is deprecated.
pub const DEPRECATED_CODE: &str = "Y013";
/// `Y015` — a `skills:` entry must carry `jurisdiction`, `practice_area`, and `version`.
pub const SKILLS_CODE: &str = "Y015";
/// `Y016` — required Project coordinates must be present and populated;
/// declared Firm/brand ownership must be a UUID/key pair.
pub const HANDLE_CODE: &str = "Y016";
/// `Y020` — `dockets:` must be a list of non-empty case numbers.
pub const DOCKETS_CODE: &str = "Y020";
/// `Y021` — `pages:` must be a list of well-shaped entries with unique,
/// URL-safe slugs.
pub const PAGES_CODE: &str = "Y021";
/// `Y023` — a section declared in `pages:` reads a data source the live
/// matter holds no rows of. A warning: a new matter's empty state is valid.
/// The live half of `navigator project gate` reports it
/// (`projects::gate::section_data_findings`).
pub const SECTION_DATA_CODE: &str = "Y023";
/// `Y024` — the `scrapers:` section is not shaped as the scraper commands
/// parse it.
pub const SCRAPERS_CODE: &str = "Y024";
/// `Y029` — a historical `DocuSign` retainer must name a provider, envelope and existing signed PDF slug.
pub const ESIGNATURE_RETAINER_CODE: &str = "Y029";
/// `Y030` — `project.engagement` and `project.offboarding` name the committed
/// pointers of the letters that open and close the engagement, and every such
/// letter sits in `documents/Engagement/`.
pub const ENGAGEMENT_CODE: &str = "Y030";

/// Every top-level key `navigator.yaml` may carry.
///
/// Drift's reader deserializes this same set (and only this set of *named*
/// fields). Adding a key means adding it here, in [`Manifest`], and in the
/// covering test that asserts the two agree.
pub const ACCEPTED_KEYS: &[&str] = &[
    "allowed_hosts",
    "allowed_links",
    "allowed_prefixes",
    "dockets",
    "host",
    "matter",
    "no_live_row",
    "pages",
    "project",
    "scrapers",
    "skills",
    "version",
];

const PROJECT_KEYS: &[&str] = &[
    "firm",
    "brand",
    "calendar_id",
    "client_dri",
    "drive_folder_id",
    "engagement",
    "esignature_retainer",
    "firm_office",
    "jurisdiction",
    "host",
    "lawyer_dri",
    "legal_plan",
    "name",
    "offboarding",
    "private_notion_page",
    "private_slack_channel",
    "shared_notion_page",
    "shared_slack_channel",
];

const HANDLE_KEYS: &[&str] = &[
    "lawyer_dri",
    "legal_plan",
    "client_dri",
    "private_slack_channel",
    "private_notion_page",
    "shared_slack_channel",
    "shared_notion_page",
    "calendar_id",
    "drive_folder_id",
    "firm_office",
    "jurisdiction",
];

const REQUIRED_HANDLE_KEYS: &[&str] = &[
    "lawyer_dri",
    "client_dri",
    "private_slack_channel",
    "private_notion_page",
];

/// The literal `project.private_slack_channel`/`project.private_notion_page`
/// value a manifest writes when the Project genuinely has no live channel or
/// page yet — a real, common resting state, not an oversight (Slack and
/// Notion are optional integrations; not every matter runs either one).
///
/// This is not a placeholder: [`is_placeholder`] catches "someone forgot to
/// fill this in" (`todo`, `<INSERT ...>`); this sentinel means "there is
/// nothing to fill in." `Y016` (`lint_handle`) accepts it as a valid shape
/// for these two keys only — `lawyer_dri`/`client_dri` stay a hard
/// requirement, because every matter has both.
///
/// Accepting the word alone would let a manifest claim "not provisioned"
/// forever, even after Slack or Notion is set up live, so nothing here
/// checks it against reality — that is
/// `crate::projects::gate::check_live_handles`'s job. Its
/// `handle_matches_live` only accepts this sentinel when the live
/// coordinate is actually absent, so the live gate — not this offline
/// lint — is what keeps the claim honest.
pub const NOT_PROVISIONED: &str = "not provisioned";

/// Whether `value` is the [`NOT_PROVISIONED`] sentinel, ignoring case and
/// surrounding whitespace the way [`is_placeholder`] does for its own set of
/// words.
#[must_use]
pub fn is_not_provisioned(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case(NOT_PROVISIONED)
}

/// One `skills:` entry — a Project Skill catalog `(jurisdiction,
/// practice_area)` pinned at a specific `version`, recorded by `navigator
/// project skill use` and read back by `navigator project skill status` and
/// `navigator project gate --check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillPin {
    pub jurisdiction: String,
    pub practice_area: String,
    pub version: String,
}

/// A `DocuSign` retainer declaration is a pointer to evidence for verification.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EsignatureRetainer {
    pub provider: RetainerProvider,
    pub envelope_id: uuid::Uuid,
    pub signed_document: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetainerProvider {
    Docusign,
}

fn parse_esignature_retainer(value: &serde_yaml::Value) -> Result<EsignatureRetainer, String> {
    const CONTRACT: &str = "project.esignature_retainer requires provider: docusign, a non-nil envelope_id, and the signed PDF slug";
    let declaration: EsignatureRetainer =
        serde_yaml::from_value(value.clone()).map_err(|_| CONTRACT.to_owned())?;
    let slug = &declaration.signed_document;
    if declaration.envelope_id.is_nil()
        || !slug.ends_with("_signed.pdf")
        || slug.contains(['\\', ':'])
        || slug.split('/').any(|part| {
            part.trim().is_empty()
                || matches!(part, "." | "..")
                || part.chars().any(char::is_control)
        })
        || slug.starts_with("blobs/")
        || slug.starts_with("documents/")
    {
        return Err(CONTRACT.into());
    }
    Ok(declaration)
}

/// A Project repository's root manifest.
///
/// Unknown keys are not stored: [`lint`] refuses them before a caller reads
/// this struct. The `no_live_row` field stays untyped so `true` cannot coerce
/// into a plausible reason.
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub version: Option<String>,
    pub host: Option<String>,
    pub project: Option<String>,
    pub firm: Option<String>,
    pub brand: Option<String>,
    pub lawyer_dri: Option<String>,
    pub client_dri: Option<String>,
    pub private_slack_channel: Option<String>,
    pub private_notion_page: Option<String>,
    /// The Project's shared Google Calendar id. Optional: `navigator project
    /// setup` creates the calendar and `navigator project set --calendar`
    /// records it here.
    pub calendar_id: Option<String>,
    /// The Firm-owned Legal Plan name. Plan case and member data stay in Navigator.
    pub legal_plan: Option<String>,
    /// The Project's Drive ingest folder id. Optional: `navigator project
    /// setup` creates or adopts the folder and `navigator project set
    /// --drive-folder` records it here.
    pub drive_folder_id: Option<String>,
    /// The pointer of the letter that opens the engagement, as its path from
    /// the repository root: `blobs/Engagement/<name>.yaml`.
    pub engagement: Option<String>,
    /// The pointer of the letter that closes the engagement. Optional: an
    /// open matter has none.
    pub offboarding: Option<String>,
    /// Signed retainer to verify against the owning Firm's provider.
    pub esignature_retainer: Option<EsignatureRetainer>,
    /// The Project’s governing jurisdiction code.
    pub jurisdiction: Option<String>,
    /// The Firm Office this matter prints, as a two-letter state code.
    pub firm_office: Option<String>,
    pub no_live_row: Option<serde_yaml::Value>,
    pub allowed_hosts: BTreeMap<String, String>,
    pub allowed_links: BTreeMap<String, String>,
    pub allowed_prefixes: BTreeMap<String, String>,
    pub skills: Vec<SkillPin>,
    /// The case numbers whose court notices belong to this Project, read by
    /// `navigator project docket ingest`.
    pub dockets: Vec<String>,
    /// The matter pages this Project declares, in order. `navigator project
    /// sync` stores them with the Project, and the matter page renders them.
    pub pages: Vec<rules::pages::PageEntry>,
    /// The raw `scrapers:` section, carried untyped: its shape is owned by
    /// `crate::scraper_config`, the one reader the lint (`Y024`) and the
    /// `hudson scraper` commands share.
    pub scrapers: Option<serde_yaml::Value>,
}

impl Manifest {
    /// Refuse drift from declared ownership; an absent pair can be filled from
    /// live. The refusal names both sides so the repair is visible.
    pub fn check_live_ownership(
        &self,
        firm_id: Option<uuid::Uuid>,
        brand: Option<&str>,
    ) -> Result<(), String> {
        if self.firm.is_none() && self.brand.is_none() {
            return Ok(());
        }
        match (
            self.firm
                .as_deref()
                .and_then(|id| uuid::Uuid::parse_str(id).ok()),
            self.brand.as_deref(),
        ) {
            (Some(firm), Some(key)) if Some(firm) == firm_id && Some(key) == brand => Ok(()),
            _ => Err(format!(
                "navigator.yaml Firm and brand differ from the live Project: \
                 manifest firm {}, brand {}; live firm {}, brand {}",
                self.firm.as_deref().unwrap_or("none"),
                self.brand.as_deref().unwrap_or("none"),
                firm_id.map_or_else(|| "none".to_owned(), |id| id.to_string()),
                brand.unwrap_or("none"),
            )),
        }
    }

    /// The Firm Office a notation prints: `project.firm_office` when named,
    /// else the notation's jurisdiction.
    #[must_use]
    pub fn office_selector<'a>(&'a self, jurisdiction: &'a str) -> &'a str {
        self.firm_office
            .as_deref()
            .filter(|code| !code.is_empty())
            .unwrap_or(jurisdiction)
    }
}

/// One manifest finding, with a Y-family rule code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFinding {
    pub path: PathBuf,
    pub line: usize,
    pub code: &'static str,
    pub message: String,
    pub warning: bool,
}

impl ManifestFinding {
    pub fn at(path: &Path, line: usize, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            line,
            code,
            message: message.into(),
            warning: false,
        }
    }

    fn warning(path: &Path, line: usize, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            line,
            code,
            message: message.into(),
            warning: true,
        }
    }
}

/// Lint the Project manifest at `root`, if one is present.
///
/// A missing `navigator.yaml` is not a finding here — layout reports that
/// when the tree is a Project repository. A root `navigator.yml` is always
/// a rename finding.
#[must_use]
pub fn lint(root: &Path) -> Vec<ManifestFinding> {
    let mut findings = Vec::new();
    let retired = root.join(RETIRED_FILE);
    if retired.is_file() {
        findings.push(ManifestFinding::at(
            &retired,
            1,
            RENAME_CODE,
            "the manifest is navigator.yaml, rename it",
        ));
    }
    let path = root.join(FILE);
    let Ok(contents) = std::fs::read_to_string(&path) else {
        return findings;
    };
    findings.extend(lint_contents(&path, &contents));
    findings.extend(lint_draft_targets(root, &path, &contents));
    findings.extend(lint_engagement(root, &path, &contents));
    findings
}

/// Hold the letters that open and close the engagement to `Engagement/`, and
/// the manifest to naming them. A committed letter the manifest does not name
/// is a warning; a wrong name or a letter kept elsewhere is an error.
fn lint_engagement(root: &Path, path: &Path, contents: &str) -> Vec<ManifestFinding> {
    use model::document_pointers::MatterFolder;

    // Another finding owns a manifest or pointer that does not parse.
    let (Ok(manifest), Ok(pointers)) = (
        parse(contents),
        crate::document_sync::committed_pointers(root, |_| true),
    ) else {
        return Vec::new();
    };
    let folder = root
        .join(crate::document_sync::DOCUMENT_DIRECTORY)
        .join(MatterFolder::Engagement.as_str());
    let mut findings = Vec::new();
    for (key, kind, declared) in [
        ("engagement", "onboarding", &manifest.engagement),
        ("offboarding", "offboarding", &manifest.offboarding),
    ] {
        let mut letters = Vec::new();
        for committed in pointers.iter().filter(|found| found.pointer.kind == kind) {
            let name = committed.relative.display().to_string();
            // A provider import keeps the placement its provider gave it.
            if committed.pointer.checkout_path.is_none()
                && !crate::document_layout::document_path(root, &committed.slug, &committed.pointer)
                    .starts_with(&folder)
            {
                findings.push(ManifestFinding::at(
                    &root.join(&committed.relative),
                    1,
                    ENGAGEMENT_CODE,
                    format!("a `kind: {kind}` document belongs in documents/Engagement/; move its bytes there and run `navigator project sync`"),
                ));
            }
            let slug = committed.slug.to_string_lossy();
            // An onboarding draft can be filed before it is signed.
            if !slug.ends_with("_certificate.pdf")
                && (kind == "offboarding" || slug.ends_with("_signed.pdf"))
            {
                letters.push(name);
            }
        }
        match declared {
            Some(declared) => {
                let target = pointers
                    .iter()
                    .find(|found| found.relative == Path::new(declared));
                if !target.is_some_and(|found| {
                    found.pointer.kind == kind
                        && !found.slug.to_string_lossy().ends_with("_certificate.pdf")
                }) {
                    findings.push(ManifestFinding::at(
                        path,
                        1,
                        ENGAGEMENT_CODE,
                        format!("`project.{key}: {declared}` must be the path of a committed `kind: {kind}` letter, such as blobs/Engagement/<name>_signed.pdf.yaml"),
                    ));
                }
            }
            None if !letters.is_empty() => findings.push(ManifestFinding::warning(
                path,
                1,
                ENGAGEMENT_CODE,
                format!(
                    "`project.{key}` is not declared; name the letter: {}",
                    letters.join(", ")
                ),
            )),
            None => {}
        }
    }
    if let (Some(engagement), Some(retainer)) =
        (&manifest.engagement, &manifest.esignature_retainer)
    {
        let signed =
            crate::document_sync::pointer_path_for_slug(root, Path::new(&retainer.signed_document));
        if signed != root.join(engagement) {
            findings.push(ManifestFinding::at(
                path,
                1,
                ENGAGEMENT_CODE,
                "`project.engagement` and `project.esignature_retainer.signed_document` must name the same letter",
            ));
        }
    }
    findings
}

/// Resolve draft references against the working tree and Git index. Shape-only
/// consumers can validate unsaved manifests without a repository via `lint_contents`.
fn lint_draft_targets(root: &Path, path: &Path, contents: &str) -> Vec<ManifestFinding> {
    let Ok(manifest) = parse(contents) else {
        return Vec::new();
    };
    manifest.pages.iter().filter_map(|page| {
        let draft = page.draft.as_deref()?;
        let relative = Path::new(draft);
        let mut components = relative.components();
        let admitted = matches!(components.next(), Some(std::path::Component::Normal(name))
            if name == "drafts" || name == "templates")
            && components.clone().next().is_some()
            && components.all(|part| matches!(part, std::path::Component::Normal(_)))
            && !draft.contains('\\');
        let target = root.join(relative);
        let within_root = root.canonicalize().ok().zip(target.canonicalize().ok())
            .is_some_and(|(root, target)| {
                target.starts_with(root.join("drafts")) || target.starts_with(root.join("templates"))
            });
        let tracked = admitted && std::process::Command::new("git")
            .args(["--literal-pathspecs", "ls-files", "--error-unmatch", "--", draft])
            .current_dir(root)
            .output()
            .is_ok_and(|output| output.status.success());
        let regular_file = target.symlink_metadata().is_ok_and(|metadata| metadata.is_file());
        if admitted && regular_file && within_root && tracked {
            return None;
        }
        let line = rules::pages::declared_pages(contents).iter()
            .find(|declared| declared.slug == page.slug)
            .map_or(1, |declared| declared.line_of(contents, "draft"));
        Some(ManifestFinding::at(path, line, "Y026", format!(
            "`pages:` draft `{draft}` must resolve to an existing tracked regular file under drafts/ or templates/"
        )))
    }).collect()
}

/// YAML comment tokens, not a `#` grep: quoted and block scalars keep their
/// hashes as content. Reasons belong on the pull request and in the contract.
fn lint_comments(path: &Path, contents: &str) -> Vec<ManifestFinding> {
    yaml_comment_lines(contents)
        .into_iter()
        .map(|line| {
            ManifestFinding::at(
                path,
                line,
                COMMENT_CODE,
                "navigator.yaml must not contain comments; record the reason \
                 in the pull request that adds the entry and in the repository \
                 contract",
            )
        })
        .collect()
}

/// 1-based lines that a YAML scanner treats as comments.
fn yaml_comment_lines(contents: &str) -> Vec<usize> {
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    let bytes = contents.as_bytes();
    let mut i = 0;
    let mut line = 1;
    let mut lines = Vec::new();
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if is_quote_start(bytes, i) => skip_single_quoted(bytes, &mut i, &mut line),
            b'"' if is_quote_start(bytes, i) => skip_double_quoted(bytes, &mut i, &mut line),
            b'|' | b'>' if is_block_scalar_header(bytes, i) => {
                if let Some(comment_line) = comment_on_rest_of_line(bytes, i, line) {
                    lines.push(comment_line);
                }
                skip_block_scalar(bytes, &mut i, &mut line);
            }
            b'#' if is_comment_start(bytes, i) => {
                lines.push(line);
                skip_to_eol(bytes, &mut i, &mut line);
            }
            b'\n' => {
                line += 1;
                i += 1;
            }
            b'\r' => {
                i += 1;
                if i < bytes.len() && bytes[i] == b'\n' {
                    i += 1;
                }
                line += 1;
            }
            _ => i += 1,
        }
    }
    lines
}

fn is_comment_start(bytes: &[u8], i: usize) -> bool {
    i == 0
        || bytes[i - 1] == b' '
        || bytes[i - 1] == b'\t'
        || bytes[i - 1] == b'\n'
        || bytes[i - 1] == b'\r'
}

/// A quote opens a scalar only at a token boundary. An apostrophe inside a
/// plain value (`the author's closed file`) is content; treating it as a
/// quote start would skip the rest of the document and hide a later comment.
fn is_quote_start(bytes: &[u8], i: usize) -> bool {
    if i == 0 {
        return true;
    }
    matches!(
        bytes[i - 1],
        b':' | b'[' | b'{' | b',' | b' ' | b'\t' | b'\n' | b'\r'
    )
}

fn comment_on_rest_of_line(bytes: &[u8], mut i: usize, line: usize) -> Option<usize> {
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => return None,
            b'#' if is_comment_start(bytes, i) => return Some(line),
            _ => i += 1,
        }
    }
    None
}

fn is_block_scalar_header(bytes: &[u8], i: usize) -> bool {
    let rest = std::str::from_utf8(&bytes[i..]).unwrap_or_default();
    let line = rest
        .split('\n')
        .next()
        .unwrap_or(rest)
        .trim_end_matches('\r');
    let mut chars = line.chars();
    match chars.next() {
        Some('|' | '>') => {}
        _ => return false,
    }
    for ch in chars.by_ref() {
        match ch {
            '0'..='9' | '+' | '-' | ' ' | '\t' => {}
            '#' => return true,
            _ => return false,
        }
    }
    true
}

fn skip_to_eol(bytes: &[u8], i: &mut usize, line: &mut usize) {
    while *i < bytes.len() {
        match bytes[*i] {
            b'\n' => {
                *line += 1;
                *i += 1;
                return;
            }
            b'\r' => {
                *i += 1;
                if *i < bytes.len() && bytes[*i] == b'\n' {
                    *i += 1;
                }
                *line += 1;
                return;
            }
            _ => *i += 1,
        }
    }
}

fn skip_single_quoted(bytes: &[u8], i: &mut usize, line: &mut usize) {
    *i += 1;
    while *i < bytes.len() {
        match bytes[*i] {
            b'\'' => {
                *i += 1;
                if *i < bytes.len() && bytes[*i] == b'\'' {
                    *i += 1;
                    continue;
                }
                return;
            }
            b'\n' => {
                *line += 1;
                *i += 1;
            }
            b'\r' => {
                *i += 1;
                if *i < bytes.len() && bytes[*i] == b'\n' {
                    *i += 1;
                }
                *line += 1;
            }
            _ => *i += 1,
        }
    }
}

fn skip_double_quoted(bytes: &[u8], i: &mut usize, line: &mut usize) {
    *i += 1;
    while *i < bytes.len() {
        match bytes[*i] {
            b'\\' => {
                *i += 1;
                if *i < bytes.len() {
                    if bytes[*i] == b'\n' {
                        *line += 1;
                    } else if bytes[*i] == b'\r' {
                        *i += 1;
                        if *i < bytes.len() && bytes[*i] == b'\n' {
                            *i += 1;
                        }
                        *line += 1;
                        continue;
                    }
                    *i += 1;
                }
            }
            b'"' => {
                *i += 1;
                return;
            }
            b'\n' => {
                *line += 1;
                *i += 1;
            }
            b'\r' => {
                *i += 1;
                if *i < bytes.len() && bytes[*i] == b'\n' {
                    *i += 1;
                }
                *line += 1;
            }
            _ => *i += 1,
        }
    }
}

fn skip_block_scalar(bytes: &[u8], i: &mut usize, line: &mut usize) {
    skip_to_eol(bytes, i, line);
    let mut content_indent: Option<usize> = None;
    while *i < bytes.len() {
        let start = *i;
        let indent = leading_indent(bytes, *i);
        if !line_is_blank(bytes, *i) {
            match content_indent {
                None => content_indent = Some(indent),
                Some(min) if indent < min => {
                    *i = start;
                    return;
                }
                Some(_) => {}
            }
        }
        skip_to_eol(bytes, i, line);
    }
}

fn leading_indent(bytes: &[u8], mut i: usize) -> usize {
    let mut n = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' => {
                n += 1;
                i += 1;
            }
            _ => break,
        }
    }
    n
}

fn line_is_blank(bytes: &[u8], mut i: usize) -> bool {
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' => i += 1,
            b'\n' | b'\r' => return true,
            _ => return false,
        }
    }
    true
}

/// Lint already-read YAML. Used by tests and by [`lint`].
#[must_use]
pub fn lint_contents(path: &Path, contents: &str) -> Vec<ManifestFinding> {
    let mut findings = lint_comments(path, contents);
    let document: serde_yaml::Value = match serde_yaml::from_str(contents) {
        Ok(document) => document,
        Err(error) => {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                format!("navigator.yaml is not valid YAML: {error}"),
            ));
            return findings;
        }
    };
    let Some(mapping) = document.as_mapping() else {
        findings.push(ManifestFinding::at(
            path,
            1,
            UNKNOWN_KEY_CODE,
            format!(
                "navigator.yaml must be a mapping of {}; got a non-mapping document",
                accepted_keys_phrase()
            ),
        ));
        return findings;
    };
    findings.extend(lint_keys(path, mapping));
    findings.extend(lint_version(path, mapping));
    match mapping.get("project") {
        Some(serde_yaml::Value::Mapping(project)) => {
            findings.extend(lint_nested_project(path, project));
        }
        Some(serde_yaml::Value::String(_)) => {
            if mapping.contains_key("version") {
                findings.push(ManifestFinding::at(
                    path,
                    1,
                    PROJECT_CODE,
                    "`project` must be a map with `host` and `name` when `version` is present",
                ));
            } else {
                findings.push(ManifestFinding::warning(
                    path,
                    1,
                    DEPRECATED_CODE,
                    "flat `host:`/`project:` is deprecated; use `version:` and `project.host`/`project.name`",
                ));
                findings.extend(lint_flat_host(path, mapping));
                findings.extend(lint_flat_project(path, mapping));
            }
        }
        Some(_) => findings.push(ManifestFinding::at(
            path,
            1,
            PROJECT_CODE,
            "`project` must be a Project code or a map with `host` and `name`",
        )),
        None => {
            findings.extend(lint_flat_host(path, mapping));
            findings.extend(lint_flat_project(path, mapping));
        }
    }
    if let Some(project) = mapping
        .get("project")
        .and_then(serde_yaml::Value::as_mapping)
    {
        if project.contains_key("firm") || project.contains_key("brand") {
            let firm = project.get("firm").and_then(serde_yaml::Value::as_str);
            let brand = project.get("brand").and_then(serde_yaml::Value::as_str);
            if firm.is_none_or(|id| uuid::Uuid::parse_str(id).is_err())
                || brand.is_none_or(|key| key.trim().is_empty())
            {
                findings.push(ManifestFinding::at(path, 1, HANDLE_CODE,
                    "project.firm must be a UUID and project.brand a non-empty key; declare both together"));
            }
        }
    }
    findings.extend(lint_rowless(path, mapping));
    findings.extend(lint_skills(path, mapping));
    findings.extend(lint_dockets(path, mapping));
    findings.extend(lint_pages(path, contents));
    findings.extend(lint_matter(path, mapping, contents));
    findings.extend(lint_allowlist_shapes(path, mapping));
    findings.extend(lint_scrapers(path, mapping));
    if let Ok(manifest) = parse(contents) {
        findings.extend(lint_allowlists(path, &manifest));
    }
    findings
}

/// `Y019` — a `matter:` block must name every field a pleading's caption
/// needs. A block that does not parse is an error; an incomplete one is a
/// warning, because a pleading is a draft until its final render, which
/// refuses the same gap (LAW-361).
fn lint_matter(path: &Path, mapping: &serde_yaml::Mapping, contents: &str) -> Vec<ManifestFinding> {
    let Some(block) = mapping.get(super::matter::KEY) else {
        return Vec::new();
    };
    match serde_yaml::from_value::<word::matter::Matter>(block.clone()) {
        Ok(mut matter) => {
            // Counsel's office details a render fills from the Firm's
            // office are not missing (LAW-329).
            super::matter::with_office_defaults(&mut matter, contents, "");
            let missing = matter.missing();
            if missing.is_empty() {
                return Vec::new();
            }
            vec![ManifestFinding::warning(
                path,
                1,
                super::matter::CODE,
                format!(
                    "a pleading's matter is incomplete: missing or malformed {}; a final render refuses until it is complete",
                    missing.join(", ")
                ),
            )]
        }
        Err(error) => vec![ManifestFinding::at(
            path,
            1,
            super::matter::CODE,
            format!("a pleading's matter is incomplete: `matter:` is malformed: {error}"),
        )],
    }
}

/// `Y015` — each `skills:` entry must be a map carrying non-empty
/// `jurisdiction`, `practice_area`, and `version` text. Whether the pair
/// still resolves against the compiled-in catalog is a separate question —
/// `navigator project gate --check` (not this offline lint) answers it,
/// because only the CLI binary carries the catalog.
fn lint_skills(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    let Some(value) = mapping.get("skills") else {
        return Vec::new();
    };
    let Some(items) = value.as_sequence() else {
        return vec![ManifestFinding::at(
            path,
            1,
            SKILLS_CODE,
            "`skills:` must be a list of {jurisdiction, practice_area, version} entries",
        )];
    };
    let mut findings = Vec::new();
    for item in items {
        let Some(entry) = item.as_mapping() else {
            findings.push(ManifestFinding::at(
                path,
                1,
                SKILLS_CODE,
                "each `skills:` entry must be a map of jurisdiction, practice_area, and version",
            ));
            continue;
        };
        for key in ["jurisdiction", "practice_area", "version"] {
            if entry.get(key).and_then(scalar_string).is_none() {
                findings.push(ManifestFinding::at(
                    path,
                    1,
                    SKILLS_CODE,
                    format!("each `skills:` entry must carry a non-empty `{key}`"),
                ));
            }
        }
    }
    findings
}

/// `Y024` — the `scrapers:` section must be shaped as the scraper
/// commands parse it. The shape is owned by `crate::scraper_config`, so a
/// manifest the lint passes is a manifest `scraper sites` can read.
fn lint_scrapers(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    let Some(section) = mapping.get("scrapers") else {
        return Vec::new();
    };
    match crate::scraper_config::parse_value(section) {
        Ok(_) => Vec::new(),
        Err(error) => vec![ManifestFinding::at(
            path,
            1,
            SCRAPERS_CODE,
            error.to_string(),
        )],
    }
}

/// `Y020` — `dockets:` is a list of non-empty case numbers.
fn lint_dockets(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    match parse_dockets(mapping) {
        Ok(_) => Vec::new(),
        Err(message) => vec![ManifestFinding::at(path, 1, DOCKETS_CODE, message)],
    }
}

/// `Y021` for the shape of `pages:`, then the D-family for each entry's
/// composition against its kind's skeleton — the same rules the LSP would
/// show, so a page and its validator cannot disagree.
fn lint_pages(path: &Path, contents: &str) -> Vec<ManifestFinding> {
    let mut findings: Vec<ManifestFinding> = rules::pages::shape_problems(contents)
        .into_iter()
        .map(|(line, message)| ManifestFinding::at(path, line, PAGES_CODE, message))
        .collect();
    let file = rules::SourceFile {
        path: path.to_path_buf(),
        contents: contents.to_string(),
    };
    findings.extend(rules::lint_pages(&file).into_iter().map(|violation| {
        ManifestFinding::at(path, violation.line, violation.code, violation.message)
    }));
    findings
}

/// Each allowlist is a map of `host: reason`. A list, or any other shape,
/// fails here rather than leaving every later reader of the manifest unable
/// to parse it.
fn lint_allowlist_shapes(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    ["allowed_hosts", "allowed_links", "allowed_prefixes"]
        .into_iter()
        .filter_map(|key| parse_reason_map(mapping, key).err())
        .map(|message| ManifestFinding::at(path, 1, UNKNOWN_KEY_CODE, message))
        .collect()
}

/// Allowlist map values are claims: each host or prefix needs a non-empty
/// reason. The maps themselves are what the origin scanner reads, keyed by
/// bare host for `allowed_hosts` and `allowed_links`.
fn lint_allowlists(path: &Path, manifest: &Manifest) -> Vec<ManifestFinding> {
    let mut findings = Vec::new();
    for (key, map) in [
        ("allowed_hosts", &manifest.allowed_hosts),
        ("allowed_links", &manifest.allowed_links),
    ] {
        for entry in map.keys() {
            if let Some(host) = url_host(entry) {
                findings.push(ManifestFinding::at(
                    path,
                    1,
                    UNKNOWN_KEY_CODE,
                    format!("`{key}` entry `{entry}` is a URL; list its host `{host}` instead"),
                ));
            }
        }
    }
    for (host, reason) in &manifest.allowed_hosts {
        if reason.trim().is_empty() {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                format!("`allowed_hosts` entry `{host}` must give a reason"),
            ));
        }
    }
    for (prefix, reason) in &manifest.allowed_prefixes {
        if reason.trim().is_empty() {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                format!("`allowed_prefixes` entry `{prefix}` must give a reason"),
            ));
        }
    }
    for (host, reason) in &manifest.allowed_links {
        if reason.trim().is_empty() {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                format!("`allowed_links` entry `{host}` must give a reason"),
            ));
        }
    }
    let _ = manifest.host.as_deref();
    findings
}

fn lint_keys(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    let mut findings = Vec::new();
    for key in mapping.keys() {
        let Some(name) = key.as_str() else {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                format!(
                    "navigator.yaml top-level keys must be strings; expected one of {}",
                    accepted_keys_phrase()
                ),
            ));
            continue;
        };
        if !ACCEPTED_KEYS.contains(&name) {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                format!(
                    "unknown key `{name}`; expected one of {}",
                    accepted_keys_phrase()
                ),
            ));
        }
    }
    findings
}

fn lint_version(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    match mapping.get("version") {
        None => Vec::new(),
        Some(value) => match scalar_string(value) {
            Some(version) if crate::release::is_release_version(&version) => Vec::new(),
            Some(version) => vec![ManifestFinding::at(
                path,
                1,
                VERSION_CODE,
                format!("version must be an exact release tag, not '{version}'."),
            )],
            None => vec![ManifestFinding::at(
                path,
                1,
                VERSION_CODE,
                "version must be an exact release tag, not ''.",
            )],
        },
    }
}

fn lint_flat_host(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    match mapping.get("host") {
        Some(host) => match host_string(host) {
            None => vec![ManifestFinding::at(
                path,
                1,
                HOST_CODE,
                "`host` must be a hostname",
            )],
            Some(host) if !is_hostname(&host) => vec![ManifestFinding::at(
                path,
                1,
                HOST_CODE,
                format!("`host: {host}` is not a hostname"),
            )],
            Some(_) => Vec::new(),
        },
        None => vec![ManifestFinding::at(
            path,
            1,
            HOST_CODE,
            "`host` is required and must be a hostname",
        )],
    }
}

fn lint_flat_project(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    match mapping.get("project").and_then(scalar_string) {
        Some(code) if model::projects::is_valid_code(&code) => Vec::new(),
        Some(code) => vec![ManifestFinding::at(
            path,
            1,
            PROJECT_CODE,
            format!("`project: {code}` is not a valid Project code"),
        )],
        None if mapping.contains_key("project") => vec![ManifestFinding::at(
            path,
            1,
            PROJECT_CODE,
            "`project` must be a Project code",
        )],
        None => vec![ManifestFinding::at(
            path,
            1,
            PROJECT_CODE,
            "`project` is required and must be a valid Project code",
        )],
    }
}

fn lint_nested_project(path: &Path, project: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    let mut findings = Vec::new();
    for key in project.keys() {
        let Some(name) = key.as_str() else {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                "navigator.yaml project-map keys must be strings",
            ));
            continue;
        };
        if !PROJECT_KEYS.contains(&name) {
            findings.push(ManifestFinding::at(
                path,
                1,
                UNKNOWN_KEY_CODE,
                format!(
                    "unknown project key `{name}`; expected one of {}",
                    PROJECT_KEYS.join(", ")
                ),
            ));
        }
    }

    if let Some(value) = project.get("esignature_retainer") {
        if let Err(message) = parse_esignature_retainer(value) {
            findings.push(ManifestFinding::at(
                path,
                1,
                ESIGNATURE_RETAINER_CODE,
                message,
            ));
        }
    }

    for key in ["engagement", "offboarding"] {
        if project
            .get(key)
            .is_some_and(|value| parse_text(value).is_err())
        {
            findings.push(ManifestFinding::at(
                path,
                1,
                ENGAGEMENT_CODE,
                format!("`project.{key}` must be the path of a committed letter under blobs/"),
            ));
        }
    }

    let Some(host) = project.get("host").and_then(scalar_string) else {
        findings.push(ManifestFinding::at(
            path,
            1,
            HOST_CODE,
            "`project.host` is required and must be a hostname",
        ));
        return findings;
    };
    if !is_hostname(&host) {
        findings.push(ManifestFinding::at(
            path,
            1,
            HOST_CODE,
            format!("`project.host: {host}` is not a hostname"),
        ));
    }

    match project.get("name").and_then(scalar_string) {
        Some(name) if model::projects::is_valid_code(&name) => {}
        Some(name) => findings.push(ManifestFinding::at(
            path,
            1,
            PROJECT_CODE,
            format!("`project.name: {name}` is not a valid Project code"),
        )),
        None => findings.push(ManifestFinding::at(
            path,
            1,
            PROJECT_CODE,
            "`project.name` is required and must be a Project code",
        )),
    }

    for key in REQUIRED_HANDLE_KEYS {
        if !project.contains_key(*key) {
            findings.push(ManifestFinding::at(
                path,
                1,
                HANDLE_CODE,
                format!(
                    "`project.{key}` is required; populate it with `navigator project set --{}`",
                    key.replace('_', "-")
                ),
            ));
        }
    }
    for key in HANDLE_KEYS {
        if let Some(value) = project.get(*key) {
            findings.extend(lint_handle(path, key, value));
        }
    }
    findings
}

fn legal_plan_name(value: &serde_yaml::Value) -> Option<&str> {
    value
        .as_str()
        .filter(|name| !name.trim().is_empty() && name.len() <= 200)
        .map(str::trim)
}

fn lint_handle(path: &Path, key: &str, value: &serde_yaml::Value) -> Vec<ManifestFinding> {
    let text = if key == "legal_plan" {
        legal_plan_name(value).map(str::to_string)
    } else {
        scalar_string(value)
    };
    let Some(value) = text else {
        return vec![ManifestFinding::at(
            path,
            1,
            HANDLE_CODE,
            format!("`project.{key}` must be non-empty text"),
        )];
    };
    if key != "legal_plan" && is_placeholder(&value) {
        return vec![ManifestFinding::at(
            path,
            1,
            HANDLE_CODE,
            format!(
                "`project.{key}` is a placeholder; populate it with `navigator project set --{}`",
                key.replace('_', "-")
            ),
        )];
    }
    if matches!(key, "private_slack_channel" | "private_notion_page") && is_not_provisioned(&value)
    {
        return Vec::new();
    }
    let valid = match key {
        "lawyer_dri" | "client_dri" => is_email(&value),
        "private_slack_channel"
        | "private_notion_page"
        | "shared_slack_channel"
        | "shared_notion_page" => is_https_url(&value),
        "legal_plan" => true,
        "jurisdiction" | "firm_office" => {
            value.len() == 2 && value.bytes().all(|byte| byte.is_ascii_uppercase())
        }
        "calendar_id" => model::projects::is_valid_calendar_id(&value),
        "drive_folder_id" => model::projects::is_valid_drive_folder_id(&value),
        _ => false,
    };
    if valid {
        Vec::new()
    } else {
        vec![ManifestFinding::at(
            path,
            1,
            HANDLE_CODE,
            format!("`project.{key}` has the wrong shape"),
        )]
    }
}

pub(super) fn is_placeholder(value: &str) -> bool {
    let value = value.trim();
    let normalized = value.to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "todo" | "tbd" | "placeholder" | "insert"
    ) || normalized.starts_with("insert ")
        || (value.starts_with('<') && value.ends_with('>'))
}

fn is_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !value.chars().any(char::is_whitespace)
        && domain.contains('.')
}

fn is_https_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https" && url.host_str().is_some_and(|host| !host.is_empty())
    })
}

fn lint_rowless(path: &Path, mapping: &serde_yaml::Mapping) -> Vec<ManifestFinding> {
    match mapping.get("no_live_row") {
        None => Vec::new(),
        Some(serde_yaml::Value::String(reason)) if !reason.trim().is_empty() => Vec::new(),
        Some(serde_yaml::Value::String(_)) => vec![ManifestFinding::at(
            path,
            1,
            ROWLESS_CODE,
            "`no_live_row:` must give the reason this repository has no live row",
        )],
        Some(_) => vec![ManifestFinding::at(
            path,
            1,
            ROWLESS_CODE,
            "`no_live_row:` must be the reason this repository has no live row, written as text",
        )],
    }
}

/// Parse a manifest that has already passed [`lint_contents`] (or a fixture
/// known to be well-shaped). Unknown keys are ignored here the way serde
/// default-denies nothing: callers that need the closed set call [`lint`].
/// Read and parse `navigator.yaml` from `dir`. `None` covers both a missing
/// file and one that fails to parse — callers that only want an optional
/// fallback (a default `--host` or Project code) treat both the same way,
/// the same as `project gate`'s own live-status check does.
#[must_use]
pub fn read(dir: &Path) -> Option<Manifest> {
    let contents = std::fs::read_to_string(dir.join(FILE)).ok()?;
    parse(&contents).ok()
}

/// Trim a manifest field to `None` if it is missing or blank, so a
/// `host: ""` or all-whitespace value can never masquerade as declared.
pub fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub fn parse(contents: &str) -> Result<Manifest, String> {
    let document: serde_yaml::Value = serde_yaml::from_str(contents)
        .map_err(|error| format!("navigator.yaml is not valid YAML: {error}"))?;
    let mapping = document
        .as_mapping()
        .ok_or_else(|| "navigator.yaml must be a mapping".to_string())?;
    let version = rules::project_manifest::pinned_version_in(mapping)?;
    let (host, project, project_map) = match mapping.get("project") {
        Some(serde_yaml::Value::Mapping(project)) => (
            Some(required_text(project, "host")?),
            Some(required_text(project, "name")?),
            Some(project),
        ),
        Some(value) => (
            mapping.get("host").map(parse_text).transpose()?,
            Some(required_text_value(value, "project")?),
            None,
        ),
        None => (mapping.get("host").map(parse_text).transpose()?, None, None),
    };
    let values = |key: &str| {
        project_map
            .and_then(|project| project.get(key))
            .map(parse_text)
            .transpose()
    };
    Ok(Manifest {
        version,
        host,
        project,
        firm: values("firm")?,
        brand: values("brand")?,
        lawyer_dri: values("lawyer_dri")?,
        client_dri: values("client_dri")?,
        private_slack_channel: values("private_slack_channel")?,
        private_notion_page: values("private_notion_page")?,
        calendar_id: values("calendar_id")?,
        legal_plan: project_map
            .and_then(|project| project.get("legal_plan"))
            .map(|value| {
                legal_plan_name(value).map(str::to_string).ok_or_else(|| {
                    "navigator.yaml project.legal_plan must be a non-empty Legal Plan name"
                        .to_string()
                })
            })
            .transpose()?,
        drive_folder_id: values("drive_folder_id")?,
        engagement: values("engagement")?,
        offboarding: values("offboarding")?,
        esignature_retainer: project_map
            .and_then(|project| project.get("esignature_retainer"))
            .map(parse_esignature_retainer)
            .transpose()?,
        jurisdiction: values("jurisdiction")?,
        firm_office: values("firm_office")?,
        no_live_row: mapping.get("no_live_row").cloned(),
        allowed_hosts: parse_reason_map(mapping, "allowed_hosts")?,
        allowed_links: parse_reason_map(mapping, "allowed_links")?,
        allowed_prefixes: parse_reason_map(mapping, "allowed_prefixes")?,
        skills: parse_skills(mapping)?,
        dockets: parse_dockets(mapping)?,
        pages: rules::pages::entries(mapping)?,
        scrapers: mapping.get("scrapers").cloned(),
    })
}

fn parse_dockets(mapping: &serde_yaml::Mapping) -> Result<Vec<String>, String> {
    let Some(value) = mapping.get("dockets") else {
        return Ok(Vec::new());
    };
    value
        .as_sequence()
        .ok_or_else(|| "navigator.yaml dockets must be a list of case numbers".to_string())?
        .iter()
        .map(|item| {
            scalar_string(item)
                .map(|case| case.trim().to_string())
                .filter(|case| !case.is_empty())
                .ok_or_else(|| {
                    "each navigator.yaml dockets entry must be a case number".to_string()
                })
        })
        .collect()
}

fn parse_skills(mapping: &serde_yaml::Mapping) -> Result<Vec<SkillPin>, String> {
    let Some(value) = mapping.get("skills") else {
        return Ok(Vec::new());
    };
    let items = value
        .as_sequence()
        .ok_or_else(|| "navigator.yaml skills must be a list".to_string())?;
    items
        .iter()
        .map(|item| {
            let entry = item
                .as_mapping()
                .ok_or_else(|| "navigator.yaml skills entry must be a map".to_string())?;
            Ok(SkillPin {
                jurisdiction: required_text(entry, "jurisdiction")?,
                practice_area: required_text(entry, "practice_area")?,
                version: required_text(entry, "version")?,
            })
        })
        .collect()
}

/// Pin `(jurisdiction, practice_area)` at `version` in a `navigator.yaml`'s
/// `skills:` list, matching an existing entry case-insensitively. Returns
/// the rewritten contents and whether anything changed — a caller writes
/// the file only when it did, so re-pinning the same version is a byte-for-
/// byte no-op rather than a reformat.
///
/// # Errors
///
/// A string error if `contents` is not valid YAML, is not a mapping, or
/// already carries a non-list `skills:` key.
pub fn pin_skill(
    contents: &str,
    jurisdiction: &str,
    practice_area: &str,
    version: &str,
) -> Result<(String, bool), String> {
    let mut document: serde_yaml::Value = serde_yaml::from_str(contents)
        .map_err(|error| format!("navigator.yaml is not valid YAML: {error}"))?;
    let mapping = document
        .as_mapping_mut()
        .ok_or_else(|| "navigator.yaml must be a mapping".to_string())?;

    let mut skills: Vec<serde_yaml::Value> = match mapping.get("skills") {
        Some(serde_yaml::Value::Sequence(items)) => items.clone(),
        Some(_) => return Err("navigator.yaml `skills` must be a list".to_string()),
        None => Vec::new(),
    };

    let mut changed = false;
    let mut found = false;
    for item in &mut skills {
        let Some(entry) = item.as_mapping_mut() else {
            continue;
        };
        let entry_jurisdiction = entry
            .get("jurisdiction")
            .and_then(scalar_string)
            .unwrap_or_default();
        let entry_practice_area = entry
            .get("practice_area")
            .and_then(scalar_string)
            .unwrap_or_default();
        if entry_jurisdiction.eq_ignore_ascii_case(jurisdiction)
            && entry_practice_area.eq_ignore_ascii_case(practice_area)
        {
            found = true;
            let current_version = entry
                .get("version")
                .and_then(scalar_string)
                .unwrap_or_default();
            if current_version != version {
                entry.insert(
                    serde_yaml::Value::String("version".to_string()),
                    serde_yaml::Value::String(version.to_string()),
                );
                changed = true;
            }
        }
    }
    if !found {
        let mut entry = serde_yaml::Mapping::new();
        entry.insert(
            serde_yaml::Value::String("jurisdiction".to_string()),
            serde_yaml::Value::String(jurisdiction.to_string()),
        );
        entry.insert(
            serde_yaml::Value::String("practice_area".to_string()),
            serde_yaml::Value::String(practice_area.to_string()),
        );
        entry.insert(
            serde_yaml::Value::String("version".to_string()),
            serde_yaml::Value::String(version.to_string()),
        );
        skills.push(serde_yaml::Value::Mapping(entry));
        changed = true;
    }

    if !changed {
        return Ok((contents.to_string(), false));
    }
    mapping.insert(
        serde_yaml::Value::String("skills".to_string()),
        serde_yaml::Value::Sequence(skills),
    );
    let serialized = serde_yaml::to_string(&document)
        .expect("invariant: a parsed YAML document with string entries added serializes");
    Ok((serialized, true))
}

fn parse_text(value: &serde_yaml::Value) -> Result<String, String> {
    scalar_string(value).ok_or_else(|| "value must be non-empty text".to_string())
}

fn required_text(mapping: &serde_yaml::Mapping, key: &str) -> Result<String, String> {
    mapping
        .get(key)
        .ok_or_else(|| format!("navigator.yaml project.{key} is required"))
        .and_then(parse_text)
}

fn required_text_value(value: &serde_yaml::Value, key: &str) -> Result<String, String> {
    parse_text(value).map_err(|_| format!("navigator.yaml {key} must be non-empty text"))
}

fn parse_reason_map(
    mapping: &serde_yaml::Mapping,
    key: &str,
) -> Result<BTreeMap<String, String>, String> {
    mapping.get(key).map_or_else(
        || Ok(BTreeMap::new()),
        |value| {
            value
                .as_mapping()
                .ok_or_else(|| {
                    let entry = if key == "allowed_prefixes" {
                        "prefix"
                    } else {
                        "host"
                    };
                    format!("navigator.yaml {key} must be a map of {entry}: reason")
                })?
                .iter()
                .map(|(key, value)| {
                    let key = parse_text(key)?;
                    Ok((key, parse_text(value)?))
                })
                .collect()
        },
    )
}

/// The host of an allowlist entry written as a URL, or `None` for a bare host.
fn url_host(entry: &str) -> Option<String> {
    let parsed = url::Url::parse(entry).ok()?;
    parsed.host_str().map(str::to_string)
}

fn accepted_keys_phrase() -> String {
    ACCEPTED_KEYS.join(", ")
}

fn scalar_string(value: &serde_yaml::Value) -> Option<String> {
    value
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn host_string(value: &serde_yaml::Value) -> Option<String> {
    scalar_string(value)
}

/// A hostname: labels of letters, digits, and hyphens, joined by dots, with
/// no empty first (or any) label. No scheme, port, or path.
pub fn is_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    if host.contains('/') || host.contains(':') || host.contains(' ') {
        return false;
    }
    host.split('.').all(is_dns_label)
}

fn is_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let first = bytes[0];
    let last = bytes[bytes.len() - 1];
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

#[cfg(test)]
mod tests {
    #[test]
    fn esignature_retainer_requires_an_exact_docusign_envelope_and_safe_slug() {
        let valid = "project:\n  host: example.test\n  name: example-project\n  esignature_retainer:\n    provider: docusign\n    envelope_id: 04546078-2964-4ceb-bc04-58cb6dfba2a3\n    signed_document: onboarding/engagement-letter_signed.pdf\n";
        assert_eq!(
            parse(valid)
                .unwrap()
                .esignature_retainer
                .unwrap()
                .signed_document,
            "onboarding/engagement-letter_signed.pdf"
        );
        for invalid in [
            valid.replace("provider: docusign", "provider: other"),
            valid.replace(
                "04546078-2964-4ceb-bc04-58cb6dfba2a3",
                "00000000-0000-0000-0000-000000000000",
            ),
            valid.replace("onboarding/engagement-letter", "../engagement-letter"),
            valid.replace("_signed.pdf", "_certificate.pdf"),
            valid.replace("signed_document:", "unexpected:"),
        ] {
            assert!(parse(&invalid).is_err());
            assert!(
                lint_contents(std::path::Path::new("navigator.yaml"), &invalid)
                    .iter()
                    .any(|finding| finding.code == ESIGNATURE_RETAINER_CODE)
            );
        }
    }

    use super::*;
    use std::collections::BTreeSet;

    const LETTER: &str = "Engagement/2026.12.04_engagement-letter_signed.pdf";
    const CLOSING: &str = "Engagement/2026.12.20_closing-letter_signed.pdf";

    /// The `Y030` findings for a checkout holding `pointers` (slug, kind,
    /// extra YAML) whose manifest carries `declared` under `project:`.
    fn engagement_findings(
        pointers: &[(&str, &str, &str)],
        declared: &str,
    ) -> Vec<ManifestFinding> {
        let root = tempfile::tempdir().unwrap();
        for (slug, kind, extra) in pointers {
            let path = crate::document_sync::pointer_path_for_slug(root.path(), Path::new(slug));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let sha = "0".repeat(64);
            std::fs::write(
                path,
                format!("kind: {kind}\nvisibility: internal\n{extra}current_version:\n  version: 1\n  asset_id: 01900000-0000-7000-8000-000000000001\n  created_at: 2026-12-04T00:00:00Z\n  sha256: '{sha}'\n  size_bytes: 1\n"),
            )
            .unwrap();
        }
        std::fs::write(
            root.path().join(FILE),
            format!("project:\n  host: example.test\n  name: example-project\n{declared}"),
        )
        .unwrap();
        lint(root.path())
            .into_iter()
            .filter(|finding| finding.code == ENGAGEMENT_CODE)
            .collect()
    }

    #[test]
    fn a_manifest_names_the_letters_that_open_and_close_the_engagement() {
        let both = [(LETTER, "onboarding", ""), (CLOSING, "offboarding", "")];
        let declared =
            format!("  engagement: blobs/{LETTER}.yaml\n  offboarding: blobs/{CLOSING}.yaml\n");
        assert_eq!(engagement_findings(&both, &declared), []);
        let manifest = parse(&format!(
            "project:\n  host: example.test\n  name: example-project\n{declared}"
        ))
        .unwrap();
        assert_eq!(manifest.engagement, Some(format!("blobs/{LETTER}.yaml")));
        assert_eq!(manifest.offboarding, Some(format!("blobs/{CLOSING}.yaml")));

        // Each committed letter the manifest leaves out is one warning.
        let undeclared = engagement_findings(&both, "");
        assert_eq!(undeclared.len(), 2);
        assert!(undeclared.iter().all(|finding| finding.warning));
        assert!(undeclared[0].message.contains(LETTER));
        assert!(undeclared[1].message.contains(CLOSING));
    }

    #[test]
    fn a_matter_without_a_signed_letter_declares_nothing() {
        let certificate = "Engagement/2026.12.04_engagement-letter_certificate.pdf";
        for pointers in [
            vec![],
            vec![("Engagement/draft.pdf", "onboarding", "")],
            vec![(certificate, "onboarding", "")],
        ] {
            assert_eq!(engagement_findings(&pointers, ""), []);
        }
    }

    #[test]
    fn a_declared_letter_must_be_a_committed_pointer_of_its_kind() {
        let certificate = "Engagement/2026.12.04_engagement-letter_certificate.pdf";
        let pointers = [
            (LETTER, "onboarding", ""),
            (certificate, "onboarding", ""),
            (CLOSING, "offboarding", ""),
        ];
        for wrong in [
            format!("blobs/{CLOSING}.yaml"),
            format!("blobs/{certificate}.yaml"),
            "blobs/Engagement/missing.pdf.yaml".to_string(),
            LETTER.to_string(),
        ] {
            let findings = engagement_findings(
                &pointers,
                &format!("  engagement: {wrong}\n  offboarding: blobs/{CLOSING}.yaml\n"),
            );
            assert_eq!(findings.len(), 1, "{wrong}: {findings:?}");
            assert!(!findings[0].warning);
            assert!(findings[0].message.contains(&wrong));
        }
    }

    #[test]
    fn a_declared_letter_must_be_text() {
        for key in ["engagement", "offboarding"] {
            let findings = engagement_findings(&[], &format!("  {key}: [letter]\n"));
            assert_eq!(findings.len(), 1);
            assert!(findings[0].message.contains(key));
        }
    }

    #[test]
    fn an_engagement_letter_kept_outside_the_engagement_folder_is_refused() {
        let slug = "2026.12.04_engagement-letter_signed.pdf";
        let declared = format!("  engagement: blobs/{slug}.yaml\n");
        let elsewhere =
            engagement_findings(&[(slug, "onboarding", "folder: Work Product\n")], &declared);
        assert_eq!(elsewhere.len(), 1);
        assert!(elsewhere[0].message.contains("documents/Engagement/"));
        assert!(!elsewhere[0].warning);
        // The kind places a rootless slug, and a provider import keeps its own place.
        for extra in ["", "checkout_path: Imported/letter.pdf\n"] {
            assert_eq!(
                engagement_findings(&[(slug, "onboarding", extra)], &declared),
                []
            );
        }
        // An earlier `blobs/onboarding/` pointer already resolves there.
        assert_eq!(
            engagement_findings(
                &[("onboarding/letter_signed.pdf", "onboarding", "")],
                "  engagement: blobs/onboarding/letter_signed.pdf.yaml\n"
            ),
            []
        );
    }

    #[test]
    fn the_engagement_and_the_retainer_name_one_letter() {
        let retainer = |slug: &str| {
            format!("  engagement: blobs/{LETTER}.yaml\n  esignature_retainer:\n    provider: docusign\n    envelope_id: 04546078-2964-4ceb-bc04-58cb6dfba2a3\n    signed_document: {slug}\n")
        };
        let pointers = [(LETTER, "onboarding", "")];
        assert_eq!(engagement_findings(&pointers, &retainer(LETTER)), []);
        let differs = engagement_findings(&pointers, &retainer("Engagement/other_signed.pdf"));
        assert_eq!(differs.len(), 1);
        assert!(differs[0].message.contains("same letter"));
    }

    fn codes(contents: &str) -> Vec<&'static str> {
        lint_contents(Path::new("navigator.yaml"), contents)
            .into_iter()
            .map(|f| f.code)
            .collect()
    }

    const SCRAPERS_SECTION: &str = concat!(
        "version: 26.10.31\n",
        "project:\n",
        "  host: www.neonlaw.com\n",
        "  name: acme\n",
        "scrapers:\n",
        "  sites:\n",
        "    la-superior:\n",
        "      adapter: la-superior\n",
        "      portal_url: https://canvas.lasuperiorcourt.org\n",
    );

    #[test]
    fn a_project_jurisdiction_is_read_from_the_project_mapping() {
        let source =
            "project:\n  host: navigator.example.test\n  name: sample-matter\n  jurisdiction: NV\n";
        let manifest = parse(source).unwrap();
        assert_eq!(manifest.jurisdiction.as_deref(), Some("NV"));
        assert!(!lint_contents(Path::new(FILE), source)
            .iter()
            .any(|finding| finding.message.contains("jurisdiction")));
    }

    #[test]
    fn a_project_firm_office_is_read_from_the_project_mapping() {
        let source = "project:\n  host: navigator.example.test\n  name: sample-matter\n  \
             firm_office: NV\n";
        let manifest = parse(source).unwrap();
        assert_eq!(manifest.firm_office.as_deref(), Some("NV"));
        assert_eq!(manifest.office_selector("WA"), "NV");
        assert!(!lint_contents(Path::new(FILE), source)
            .iter()
            .any(|finding| finding.message.contains("firm_office")));
        assert!(lint_contents(
            Path::new(FILE),
            "project:\n  host: navigator.example.test\n  name: sample-matter\n  firm_office: nv\n",
        )
        .iter()
        .any(|finding| finding
            .message
            .contains("`project.firm_office` has the wrong shape")));
    }

    #[test]
    fn ownership_requires_a_uuid_and_brand_together() {
        for fields in [
            "  firm: example\n  brand: sample\n",
            "  brand: sample\n",
            "  firm: 00000000-0000-0000-0000-000000000001\n",
        ] {
            let yaml = format!("project:\n  host: example.test\n  name: sample\n{fields}");
            assert!(lint_contents(Path::new(FILE), &yaml)
                .iter()
                .any(|finding| finding.code == HANDLE_CODE
                    && finding.message.contains("project.firm")));
        }
    }

    #[test]
    fn project_declares_firm_and_brand() {
        let yaml = "project:\n  host: example.test\n  name: sample\n  firm: 00000000-0000-0000-0000-000000000001\n  brand: sample-brand\n";
        assert!(!lint_contents(Path::new(FILE), yaml)
            .iter()
            .any(|f| f.code == UNKNOWN_KEY_CODE));
        let parsed = parse(yaml).unwrap();
        assert_eq!(
            parsed.firm.as_deref(),
            Some("00000000-0000-0000-0000-000000000001")
        );
        assert_eq!(parsed.brand.as_deref(), Some("sample-brand"));
    }

    #[test]
    fn a_well_shaped_scrapers_section_parses_into_the_manifest() {
        let manifest = parse(SCRAPERS_SECTION).expect("the section deserializes");
        let parsed = crate::scraper_config::parse_value(
            manifest.scrapers.as_ref().expect("the section is carried"),
        )
        .expect("the section parses");
        assert_eq!(parsed.sites.len(), 1);
        let entry = parsed
            .find_site(&crate::scraper_config::SiteKey::new("la-superior").expect("valid key"))
            .expect("configured");
        assert_eq!(entry.adapter, "la-superior");
        let findings = codes(SCRAPERS_SECTION);
        assert!(
            !findings.contains(&SCRAPERS_CODE),
            "no Y024 findings, found: {findings:?}"
        );
    }

    #[test]
    fn a_malformed_scrapers_section_is_a_y024_finding() {
        let yaml = "scrapers:\n  sites:\n  - not-a-map\n";
        let codes_found = codes(yaml);
        assert!(
            codes_found.contains(&SCRAPERS_CODE),
            "Y024 fires: {codes_found:?}"
        );
        let findings = lint_contents(Path::new("navigator.yaml"), yaml);
        let finding = findings
            .iter()
            .find(|finding| finding.code == SCRAPERS_CODE)
            .expect("Y024 present");
        assert!(finding
            .message
            .contains("`scrapers.sites:` must be a mapping"));
    }

    #[test]
    fn a_manifest_without_scrapers_lints_clean() {
        assert!(!codes("host: www.neonlaw.com\nproject: acme\n").contains(&SCRAPERS_CODE));
    }

    #[test]
    fn accepted_keys_and_drift_reader_agree() {
        // Drift deserializes these named fields on `drift::Manifest`. Keep the
        // lists identical so a new key cannot land on one side only.
        const DRIFT_READER_KEYS: &[&str] = &[
            "allowed_hosts",
            "allowed_links",
            "allowed_prefixes",
            "dockets",
            "host",
            "matter",
            "no_live_row",
            "pages",
            "project",
            "scrapers",
            "skills",
            "version",
        ];
        assert_eq!(
            BTreeSet::from_iter(ACCEPTED_KEYS.iter().copied()),
            BTreeSet::from_iter(DRIFT_READER_KEYS.iter().copied())
        );
        let yaml = concat!(
            "host: www.neonlaw.com\n",
            "project: acme\n",
            "no_live_row: the matter closed\n",
            "allowed_hosts:\n",
            "  www.w3.org: XML namespace\n",
            "allowed_links:\n",
            "  courts.example: civil-procedure citation\n",
            "allowed_prefixes:\n",
            "  \"https://react.dev/errors/\": React minified errors\n",
        );
        let parsed = parse(yaml).expect("accepted keys deserialize");
        assert_eq!(parsed.host.as_deref(), Some("www.neonlaw.com"));
        assert_eq!(parsed.project.as_deref(), Some("acme"));
        assert_eq!(parsed.allowed_hosts.len(), 1);
        assert_eq!(parsed.allowed_links.len(), 1);
        assert_eq!(parsed.allowed_prefixes.len(), 1);
        assert_eq!(codes(yaml), vec![DEPRECATED_CODE]);
    }

    const NESTED: &str = "version: 26.10.6\nproject:\n  host: h.example.com\n  name: acme\n";

    /// A `pages:` fixture shared with the rules crate's acceptance test.
    fn pages_fixture(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../rules/tests/fixtures/pages")
            .join(name);
        crate::files::read_to_string(&path).unwrap()
    }

    fn pages_codes(name: &str) -> Vec<&'static str> {
        let body = pages_fixture(name);
        let yaml = if body.starts_with("pages:") {
            format!("{NESTED}{body}")
        } else {
            body
        };
        codes(&yaml)
            .into_iter()
            .filter(|code| *code == PAGES_CODE || code.starts_with('D'))
            .collect()
    }

    #[test]
    fn a_valid_pages_block_parses_and_lints_clean() {
        let manifest = parse(&pages_fixture("valid.yaml")).expect("pages deserialize");
        assert_eq!(manifest.pages.len(), 2);
        assert_eq!(manifest.pages[0].slug, "timeline");
        assert_eq!(
            manifest.pages[1].draft.as_deref(),
            Some("drafts/engagement.md")
        );
        assert!(pages_codes("valid.yaml").is_empty());
    }

    #[test]
    fn a_duplicate_slug_is_y021() {
        assert_eq!(pages_codes("y021_duplicate_slug.yaml"), [PAGES_CODE]);
    }

    #[test]
    fn page_compositions_surface_their_d_codes_through_the_manifest_pass() {
        assert_eq!(pages_codes("d002_out_of_catalog.yaml"), ["D002"]);
        assert_eq!(pages_codes("d003_missing_boundary_note.yaml"), ["D003"]);
        assert_eq!(pages_codes("d005_lawyer_only_on_client.yaml"), ["D005"]);
    }

    #[test]
    fn a_pages_finding_points_at_the_entry_line() {
        let yaml = format!(
            "{NESTED}pages:\n  - slug: Bad_Slug\n    kind: authority_library\n    title: T\n    \
             lenses:\n      lawyer: [authority_table, boundary_note, provenance_statement]\n"
        );
        let findings = lint_contents(Path::new("navigator.yaml"), &yaml);
        let finding = findings
            .iter()
            .find(|f| f.code == PAGES_CODE)
            .expect("a malformed slug is Y021");
        assert_eq!(finding.line, 6);
        assert!(!finding.warning);
    }

    #[test]
    fn a_listed_allowlist_fails_offline_with_its_shape() {
        let yaml = format!("{NESTED}allowed_links:\n  - https://www.example.com\n");
        let findings = lint_contents(Path::new("navigator.yaml"), &yaml);
        let shape = findings
            .iter()
            .find(|finding| finding.message.contains("allowed_links"))
            .expect("a listed allowed_links is a finding, not a silent skip");
        assert_eq!(shape.code, UNKNOWN_KEY_CODE);
        assert!(!shape.warning);
        assert!(shape.message.contains("host: reason"), "{}", shape.message);
    }

    #[test]
    fn an_allowlist_key_names_a_host_not_a_url() {
        let yaml = format!("{NESTED}allowed_links:\n  https://www.example.com: citation\n");
        let findings = lint_contents(Path::new("navigator.yaml"), &yaml);
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("`www.example.com`")),
            "{findings:?}"
        );
        let host_only = format!("{NESTED}allowed_links:\n  www.example.com: citation\n");
        let found = codes(&host_only);
        assert!(!found.contains(&UNKNOWN_KEY_CODE), "{found:?}");
    }

    #[test]
    fn dockets_is_a_list_of_case_numbers() {
        let parsed = parse("host: h.example.com\nproject: acme\ndockets:\n  - 9:26-cv-00042\n")
            .expect("a list of case numbers parses");
        assert_eq!(parsed.dockets, vec!["9:26-cv-00042".to_string()]);
        // A state-court case number of any shape is a docket: California's
        // and Nevada's `<L>-<YY>-<NNNNNN>-<L>` alike (LAW-246).
        for case_number in ["26-10042", "00CV000000", "D-26-000000-D"] {
            assert!(
                !codes(&format!(
                    "host: h.example.com\nproject: acme\ndockets:\n  - {case_number}\n"
                ))
                .contains(&DOCKETS_CODE),
                "{case_number}"
            );
        }
        for malformed in [
            "dockets: 26-10042\n",
            "dockets:\n  - \"\"\n",
            "dockets:\n  - [a]\n",
        ] {
            let yaml = format!("host: h.example.com\nproject: acme\n{malformed}");
            assert!(
                codes(&yaml).contains(&DOCKETS_CODE),
                "{malformed:?} must be Y020"
            );
        }
    }

    #[test]
    fn a_matter_block_is_checked_field_by_field() {
        let complete = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/synthetic_matter/navigator.yaml"),
        )
        .unwrap();
        assert!(!codes(&complete).contains(&"Y019"));
        let without_appears_for =
            complete.replace("    appears_for: Plaintiff SAMPLE HOLDINGS\n", "");
        let findings = lint_contents(Path::new("navigator.yaml"), &without_appears_for);
        let finding = findings.iter().find(|f| f.code == "Y019").unwrap();
        assert!(
            finding.message.contains("matter.counsel.appears_for"),
            "{finding:?}"
        );
        assert!(finding.warning, "an incomplete matter warns: {finding:?}");
        let unassigned = complete
            .lines()
            .filter(|line| {
                let line = line.trim_start();
                !["department:", "judicial_officer:", "filed_on:"]
                    .iter()
                    .any(|key| line.starts_with(key))
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !codes(&unassigned).contains(&"Y019"),
            "an unassigned department, judge, and filed date are not findings"
        );
        let cross = "  cross_action:\n    parties:\n      - name: EXAMPLE CROSS\n        role: Cross-Complainant\n    fictitious: ROES 1 through 5, inclusive\n  counsel:\n";
        let lone = complete.replacen("  counsel:\n", cross, 1);
        let findings = lint_contents(Path::new("navigator.yaml"), &lone);
        let finding = findings.iter().find(|f| f.code == "Y019").unwrap();
        assert!(
            finding.message.contains("matter.cross_action.parties"),
            "a cross-action needs both its sides: {finding:?}"
        );
        let paired = complete.replacen(
            "  counsel:\n",
            &cross.replace(
                "    fictitious:",
                "      - name: EXAMPLE CROSS-DEFENDANT\n        role: Cross-Defendant\n    fictitious:",
            ),
            1,
        );
        assert!(!codes(&paired).contains(&"Y019"), "{paired}");
        let typo = complete.replace("case_number:", "case_numbr:");
        let findings = lint_contents(Path::new("navigator.yaml"), &typo);
        let finding = findings.iter().find(|f| f.code == "Y019").unwrap();
        assert!(!finding.warning, "a malformed matter fails: {finding:?}");
    }

    #[test]
    fn nested_manifest_reads_release_and_handles() {
        let yaml = concat!(
            "version: 26.9.14\n",
            "project:\n",
            "  host: www.neonlaw.com\n",
            "  name: acme\n",
            "  lawyer_dri: lawyer@example.com\n",
            "  client_dri: client@example.com\n",
            "  private_slack_channel: https://slack.example.com/private\n",
            "  private_notion_page: https://notion.example.com/private\n",
            "  calendar_id: c_0123@group.calendar.example.com\n",
            "  legal_plan: Sample Panel\n",
        );
        let parsed = parse(yaml).expect("nested manifest deserializes");
        assert_eq!(
            parsed.calendar_id.as_deref(),
            Some("c_0123@group.calendar.example.com")
        );
        assert_eq!(parsed.legal_plan.as_deref(), Some("Sample Panel"));
        assert_eq!(parsed.version.as_deref(), Some("26.9.14"));
        assert_eq!(parsed.host.as_deref(), Some("www.neonlaw.com"));
        assert_eq!(parsed.project.as_deref(), Some("acme"));
        assert_eq!(parsed.lawyer_dri.as_deref(), Some("lawyer@example.com"));
        assert!(lint_contents(Path::new(FILE), yaml).is_empty());
    }

    #[test]
    fn required_project_handles_cannot_be_missing() {
        let findings = lint_contents(
            Path::new(FILE),
            "version: 26.9.14\nproject:\n  host: www.neonlaw.com\n  name: acme\n",
        );
        for key in [
            "lawyer_dri",
            "client_dri",
            "private_slack_channel",
            "private_notion_page",
        ] {
            assert!(
                findings.iter().any(|finding| finding
                    .message
                    .contains(&format!("`project.{key}` is required"))),
                "missing `{key}` must be an error: {findings:?}"
            );
        }
        assert!(findings.iter().all(|finding| !finding.warning));
    }

    #[test]
    fn required_project_handles_reject_placeholders_and_wrong_shapes() {
        let findings = lint_contents(
            Path::new(FILE),
            concat!(
                "version: 26.9.14\nproject:\n",
                "  host: www.neonlaw.com\n  name: acme\n",
                "  lawyer_dri: INSERT LAWYER DRI EMAIL\n",
                "  client_dri: todo\n",
                "  private_slack_channel: not-a-url\n",
                "  private_notion_page: INSERT PRIVATE NOTION PAGE URL\n",
            ),
        );
        for key in [
            "lawyer_dri",
            "client_dri",
            "private_slack_channel",
            "private_notion_page",
        ] {
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.message.contains(&format!("`project.{key}`"))),
                "invalid `{key}` must be an error: {findings:?}"
            );
        }
        for key in ["lawyer_dri", "client_dri", "private_notion_page"] {
            assert!(
                findings.iter().any(|finding| {
                    finding.message.contains(&format!("`project.{key}`"))
                        && finding.message.contains("placeholder")
                }),
                "placeholder `{key}` must be identified: {findings:?}"
            );
        }
        assert!(findings.iter().all(|finding| !finding.warning));
    }

    /// `Y016`: a Project that genuinely has no live Slack channel or Notion
    /// page yet may say so explicitly, rather than being forced to invent a
    /// URL or leave the key missing. `lawyer_dri`/`client_dri` get no such
    /// out — every matter has both.
    #[test]
    fn not_provisioned_is_accepted_for_slack_and_notion_but_not_for_dri() {
        let yaml = concat!(
            "version: 26.9.14\nproject:\n",
            "  host: www.neonlaw.com\n  name: acme\n",
            "  lawyer_dri: lawyer@example.com\n",
            "  client_dri: client@example.com\n",
            "  private_slack_channel: Not Provisioned\n",
            "  private_notion_page: not provisioned\n",
        );
        let findings = lint_contents(Path::new(FILE), yaml);
        assert!(findings.is_empty(), "{findings:?}");
        let parsed = parse(yaml).expect("parses");
        assert_eq!(
            parsed.private_slack_channel.as_deref(),
            Some("Not Provisioned")
        );

        let dri_sentinel = concat!(
            "version: 26.9.14\nproject:\n",
            "  host: www.neonlaw.com\n  name: acme\n",
            "  lawyer_dri: not provisioned\n",
            "  client_dri: client@example.com\n",
            "  private_slack_channel: not provisioned\n",
            "  private_notion_page: not provisioned\n",
        );
        let found = codes(dri_sentinel);
        let rule = "`lawyer_dri` must still require a real email";
        assert!(found.contains(&HANDLE_CODE), "{rule}: {found:?}");
    }

    /// `Y016`: `calendar_id` is optional, but when present it must be a
    /// Google Calendar id, never a URL or a placeholder.
    #[test]
    fn calendar_id_is_optional_and_must_be_a_calendar_id() {
        let base = concat!(
            "version: 26.9.14\nproject:\n",
            "  host: www.neonlaw.com\n  name: acme\n",
            "  lawyer_dri: lawyer@example.com\n",
            "  client_dri: client@example.com\n",
            "  private_slack_channel: not provisioned\n",
            "  private_notion_page: not provisioned\n",
        );
        assert!(lint_contents(Path::new(FILE), base).is_empty());
        for bad in [
            "https://calendar.google.com/calendar/r?cid=abc",
            "INSERT CALENDAR ID",
            "two words",
        ] {
            let yaml = format!("{base}  calendar_id: {bad}\n");
            let findings = lint_contents(Path::new(FILE), &yaml);
            assert!(
                findings.iter().any(|finding| finding.code == HANDLE_CODE
                    && finding.message.contains("`project.calendar_id`")),
                "`{bad}` must be refused: {findings:?}"
            );
        }
    }

    #[test]
    fn malformed_nested_manifest_reports_one_manifest_finding() {
        let findings = lint_contents(
            Path::new(FILE),
            "version: 26.9.14\nproject:\n  host: [www.neonlaw.com]\n  name: acme\n",
        );
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].path, Path::new(FILE));
        assert_eq!(findings[0].code, HOST_CODE);
    }

    #[test]
    fn version_must_be_an_exact_release_tag() {
        for version in ["latest", "main", "HEAD", ""] {
            let yaml = format!(
                "version: \"{version}\"\nproject:\n  host: www.neonlaw.com\n  name: acme\n"
            );
            let finding = lint_contents(Path::new(FILE), &yaml)
                .into_iter()
                .find(|finding| finding.code == VERSION_CODE)
                .expect("invalid version finding");
            assert!(finding
                .message
                .contains("version must be an exact release tag"));
        }
    }

    #[test]
    fn host_must_be_a_hostname() {
        assert!(codes("host: https://www.neonlaw.com\nproject: acme\n").contains(&HOST_CODE));
        assert!(codes("host: www.neonlaw.com/app\nproject: acme\n").contains(&HOST_CODE));
        assert!(codes("host: .neonlaw.com\nproject: acme\n").contains(&HOST_CODE));
        assert!(codes("project: acme\n").contains(&HOST_CODE));
        assert!(!codes("host: www.neonlaw.com\nproject: acme\n").contains(&HOST_CODE));
        assert!(is_hostname("www.neonlaw.com"));
        assert!(is_hostname("localhost"));
        assert!(!is_hostname(".test"));
        assert!(!is_hostname("example.com:443"));
    }

    #[test]
    fn project_must_be_a_valid_code() {
        assert!(codes("host: www.neonlaw.com\nproject: Not A Code\n").contains(&PROJECT_CODE));
        assert!(codes("host: www.neonlaw.com\n").contains(&PROJECT_CODE));
        assert!(!codes("host: www.neonlaw.com\nproject: acme\n").contains(&PROJECT_CODE));
    }

    #[test]
    fn unknown_key_names_the_known_set() {
        let findings = lint_contents(
            Path::new("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\nexempt_roots: [docs]\n",
        );
        let unknown = findings
            .iter()
            .find(|f| f.code == UNKNOWN_KEY_CODE)
            .expect("unknown key");
        assert!(unknown.message.contains("exempt_roots"));
        assert!(unknown.message.contains("host"));
        assert!(unknown.message.contains("project"));
        assert!(unknown.message.contains("no_live_row"));
        assert!(unknown.message.contains("allowed_hosts"));
        assert!(unknown.message.contains("allowed_links"));
        assert!(unknown.message.contains("allowed_prefixes"));
    }

    #[test]
    fn no_live_row_must_be_a_non_empty_reason() {
        let boolean = lint_contents(
            Path::new("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\nno_live_row: true\n",
        );
        assert!(boolean
            .iter()
            .any(|f| f.code == ROWLESS_CODE && f.message.contains("written as text")));
        let empty = lint_contents(
            Path::new("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\nno_live_row: \"\"\n",
        );
        assert!(empty
            .iter()
            .any(|f| f.code == ROWLESS_CODE && f.message.contains("must give the reason")));
        assert!(lint_contents(
            Path::new("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\nno_live_row: the matter closed\n"
        )
        .iter()
        .all(|finding| finding.warning));
    }

    #[test]
    fn a_comment_token_is_refused_and_a_hash_in_a_quoted_scalar_is_not() {
        let commented = lint_contents(
            Path::new("navigator.yaml"),
            "host: www.neonlaw.com\n# record the exemption in the pull request\nproject: acme\n",
        );
        let finding = commented
            .iter()
            .find(|f| f.code == COMMENT_CODE)
            .expect("comment token");
        assert_eq!(finding.line, 2);
        assert!(
            finding.message.contains("pull request"),
            "{}",
            finding.message
        );
        assert!(
            finding.message.contains("repository contract"),
            "{}",
            finding.message
        );
        let trailing = lint_contents(
            Path::new("navigator.yaml"),
            "host: www.neonlaw.com  # hostname of the deployment\nproject: acme\n",
        );
        assert!(
            trailing
                .iter()
                .any(|f| f.code == COMMENT_CODE && f.line == 1),
            "{trailing:?}"
        );
        let quoted = concat!(
            "host: www.neonlaw.com\n",
            "project: acme\n",
            "allowed_prefixes:\n",
            "  \"https://react.dev/errors/#\": React minified errors\n",
        );
        let found = codes(quoted);
        assert!(!found.contains(&COMMENT_CODE), "{found:?}");
        let quoted_value = "host: www.neonlaw.com\nproject: \"acme # synthetic\"\n";
        assert!(!codes(quoted_value).contains(&COMMENT_CODE));
        let single_quoted = "host: www.neonlaw.com\nproject: 'acme # synthetic'\n";
        assert!(!codes(single_quoted).contains(&COMMENT_CODE));
        let flow = concat!(
            "host: www.neonlaw.com\n",
            "project: acme\n",
            "allowed_prefixes: [\"https://react.dev/errors/#\", 'https://doc.rust-lang.org/error_codes/#']\n",
        );
        let found = codes(flow);
        assert!(!found.contains(&COMMENT_CODE), "{found:?}");
        let apostrophe_then_comment = concat!(
            "host: www.neonlaw.com\n",
            "project: acme\n",
            "no_live_row: the author's closed file # record the reason\n",
        );
        let found = codes(apostrophe_then_comment);
        assert!(found.contains(&COMMENT_CODE), "{found:?}");
        let bom = concat!(
            "\u{feff}",
            "# record the exemption in the pull request\n",
            "host: www.neonlaw.com\n",
            "project: acme\n",
        );
        let bom_findings = lint_contents(Path::new("navigator.yaml"), bom);
        assert!(
            bom_findings
                .iter()
                .any(|f| f.code == COMMENT_CODE && f.line == 1),
            "{bom_findings:?}"
        );
        let block = concat!(
            "host: www.neonlaw.com\n",
            "project: acme\n",
            "no_live_row: |\n",
            "  the matter closed; # this hash is scalar content\n",
        );
        assert!(!codes(block).contains(&COMMENT_CODE));
    }

    #[test]
    fn yml_spelling_is_a_rename() {
        let dir = std::env::temp_dir().join(format!(
            "navigator-manifest-yml-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(RETIRED_FILE),
            "host: www.neonlaw.com\nproject: acme\n",
        )
        .unwrap();
        let findings = lint(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(findings
            .iter()
            .any(|f| f.code == RENAME_CODE
                && f.message == "the manifest is navigator.yaml, rename it"));
    }

    /// The flat form needs a hostname `host`, and the project map needs
    /// string keys.
    #[test]
    fn a_non_string_host_or_project_key_is_a_manifest_finding() {
        for (manifest, code, message) in [
            (
                "host: [www.neonlaw.com]\nproject: acme\n",
                HOST_CODE,
                "`host` must be a hostname",
            ),
            (
                "version: 26.9.26\nproject:\n  1: acme\n",
                UNKNOWN_KEY_CODE,
                "project-map keys must be strings",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(FILE), manifest).unwrap();
            let findings = lint(dir.path());
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.code == code && finding.message.contains(message)),
                "{manifest}: {findings:?}"
            );
        }
    }

    #[test]
    fn skills_entries_parse_into_pins() {
        let yaml = concat!(
            "host: www.neonlaw.com\n",
            "project: acme\n",
            "skills:\n",
            "  - jurisdiction: NV\n",
            "    practice_area: estates\n",
            "    version: \"1\"\n",
            "  - jurisdiction: TX\n",
            "    practice_area: probate\n",
            "    version: \"1\"\n",
        );
        let findings = lint_contents(Path::new(FILE), yaml);
        assert!(findings.iter().all(|f| f.warning), "{findings:?}");
        let parsed = parse(yaml).expect("skills parse");
        assert_eq!(parsed.skills.len(), 2);
        assert_eq!(parsed.skills[0].jurisdiction, "NV");
        assert_eq!(parsed.skills[0].practice_area, "estates");
        assert_eq!(parsed.skills[0].version, "1");
    }

    #[test]
    fn a_skills_entry_missing_a_field_is_flagged() {
        let yaml = concat!(
            "host: www.neonlaw.com\n",
            "project: acme\n",
            "skills:\n",
            "  - jurisdiction: NV\n",
            "    version: \"1\"\n",
        );
        let findings = lint_contents(Path::new(FILE), yaml);
        assert!(
            findings
                .iter()
                .any(|f| f.code == SKILLS_CODE && f.message.contains("practice_area")),
            "{findings:?}"
        );
    }

    #[test]
    fn a_non_list_skills_key_is_flagged() {
        let yaml = "host: www.neonlaw.com\nproject: acme\nskills: nv/estates\n";
        let findings = lint_contents(Path::new(FILE), yaml);
        assert!(findings.iter().any(|f| f.code == SKILLS_CODE));
    }

    #[test]
    fn pin_skill_appends_a_new_entry() {
        let yaml = "host: www.neonlaw.com\nproject: acme\n";
        let (updated, changed) = pin_skill(yaml, "NV", "estates", "1").expect("pin");
        assert!(changed);
        let parsed = parse(&updated).expect("parses");
        assert_eq!(parsed.skills.len(), 1);
        assert_eq!(parsed.skills[0].jurisdiction, "NV");
        assert_eq!(parsed.skills[0].practice_area, "estates");
        assert_eq!(parsed.skills[0].version, "1");
    }

    #[test]
    fn pin_skill_is_a_no_op_when_already_pinned_at_the_same_version() {
        let yaml = "host: www.neonlaw.com\nproject: acme\n";
        let (once, _) = pin_skill(yaml, "NV", "estates", "1").expect("pin");
        let (twice, changed) = pin_skill(&once, "nv", "estates", "1").expect("pin again");
        assert!(!changed, "re-pinning the same version must be a no-op");
        assert_eq!(once, twice);
    }

    #[test]
    fn pin_skill_updates_the_version_on_an_existing_pin() {
        let yaml = "host: www.neonlaw.com\nproject: acme\n";
        let (once, _) = pin_skill(yaml, "NV", "estates", "1").expect("pin");
        let (both, changed) = pin_skill(&once, "CA", "probate", "7").expect("second pin");
        assert!(changed && both.contains("estates") && both.contains("probate"));
        let (updated, changed) = pin_skill(&once, "NV", "estates", "2").expect("re-pin");
        assert!(changed);
        let parsed = parse(&updated).expect("parses");
        assert_eq!(
            parsed.skills.len(),
            1,
            "a version bump updates in place, not a duplicate"
        );
        assert_eq!(parsed.skills[0].version, "2");
    }

    #[test]
    fn the_firm_host_implies_no_brand() {
        let project = parse("project:\n  host: www.guiebshook.com\n  name: sample\n").unwrap();
        let firm = uuid::Uuid::from_u128(1);
        assert_eq!(
            project.check_live_ownership(Some(firm), Some("daybridge")),
            Ok(())
        );
    }

    /// A drifted Firm or brand names both sides, so the repair is visible
    /// without reading the live row some other way.
    #[test]
    fn a_live_ownership_mismatch_names_the_manifest_and_the_live_sides() {
        const FIRM: &str = "11111111-1111-4111-8111-111111111111";
        const OTHER: &str = "22222222-2222-4222-8222-222222222222";
        let manifest = |extra: &str| {
            parse(&format!(
                "project:\n  host: www.neonlaw.com\n  name: acme\n{extra}"
            ))
            .expect("parses")
        };
        let owned = manifest(&format!("  firm: {FIRM}\n  brand: vesta\n"));
        let live_firm = uuid::Uuid::parse_str(FIRM).unwrap();
        assert_eq!(
            owned.check_live_ownership(Some(live_firm), Some("vesta")),
            Ok(())
        );
        let error = owned
            .check_live_ownership(Some(uuid::Uuid::parse_str(OTHER).unwrap()), Some("neon"))
            .unwrap_err();
        assert_eq!(
            error,
            format!(
                "navigator.yaml Firm and brand differ from the live Project: \
                 manifest firm {FIRM}, brand vesta; live firm {OTHER}, brand neon"
            )
        );
        let none = manifest("").check_live_ownership(None, None);
        assert_eq!(none, Ok(()), "a manifest with neither claims nothing");
        let half = manifest("  brand: vesta\n")
            .check_live_ownership(Some(live_firm), Some("vesta"))
            .unwrap_err();
        assert!(half.contains("manifest firm none, brand vesta"), "{half}");
    }

    #[test]
    fn a_non_string_top_level_key_is_named_with_the_accepted_keys() {
        let findings = lint_contents(Path::new(FILE), "1: one\nproject:\n  name: sample\n");
        assert!(
            findings
                .iter()
                .any(|finding| finding.code == UNKNOWN_KEY_CODE
                    && finding.message.contains("top-level keys must be strings")),
            "{findings:?}"
        );
    }

    fn handles(extra: &str) -> String {
        let lawyer = format!("{}@{}", "lawyer", "example.test");
        let client = format!("{}@{}", "client", "example.test");
        format!(
            "version: 26.9.14\nproject:\n  host: www.neonlaw.com\n  name: acme\n  \
             lawyer_dri: {lawyer}\n  client_dri: {client}\n  \
             private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n{extra}"
        )
    }

    #[test]
    fn optional_handles_reject_the_wrong_shape_and_blank_allowlist_reasons() {
        let http = format!("http://{}/room", "slack.example.test");
        let findings = lint_contents(
            Path::new(FILE),
            &handles(&format!(
                "  shared_slack_channel: {http}\n  jurisdiction: nv\n  drive_folder_id: has space\n  \
                 legal_plan: \"   \"\n  nickname: extra\n"
            )),
        );
        for needle in [
            "`project.shared_slack_channel` has the wrong shape",
            "`project.jurisdiction` has the wrong shape",
            "`project.drive_folder_id` has the wrong shape",
            "`project.legal_plan` must be non-empty text",
            "unknown project key `nickname`",
        ] {
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.message.contains(needle)),
                "{needle}: {findings:?}"
            );
        }
        let recorded = lint_contents(
            Path::new(FILE),
            &handles(
                "  jurisdiction: NV\n  drive_folder_id: folder_1\n  legal_plan: Sample Panel\n",
            ),
        );
        assert!(recorded.is_empty(), "{recorded:?}");
        let long = "n".repeat(201);
        assert!(lint_contents(
            Path::new(FILE),
            &handles(&format!("  legal_plan: {long}\n"))
        )
        .iter()
        .any(|finding| finding
            .message
            .contains("`project.legal_plan` must be non-empty text")));
        let yaml = format!(
            "{NESTED}allowed_hosts:\n  example.test: \"  \"\nallowed_prefixes:\n  /docs: \"\"\n\
             allowed_links:\n  example.test: \" \"\n"
        );
        let reasons = lint_contents(Path::new(FILE), &yaml);
        assert!(
            reasons
                .iter()
                .any(|finding| finding.message.contains("value must be non-empty text")),
            "{reasons:?}"
        );
        let mut parsed = parse(&handles("")).expect("a complete project manifest");
        parsed
            .allowed_hosts
            .insert("example.test".into(), "  ".into());
        parsed
            .allowed_prefixes
            .insert("/docs".into(), String::new());
        parsed
            .allowed_links
            .insert("https://example.test/room".into(), " ".into());
        let reasons = lint_allowlists(Path::new(FILE), &parsed);
        for key in ["allowed_hosts", "allowed_prefixes", "allowed_links"] {
            assert!(
                reasons.iter().any(|finding| finding.message.contains(key)
                    && finding.message.contains("must give a reason")),
                "{key}: {reasons:?}"
            );
        }
        assert!(reasons
            .iter()
            .any(|finding| finding.message.contains("is a URL; list its host")));
        assert!(is_not_provisioned("  Not Provisioned  "));
        assert!(!is_not_provisioned("todo"));
        assert_eq!(non_empty(Some("  ")), None);
        assert_eq!(non_empty(Some(" acme ")).as_deref(), Some("acme"));
        assert!(parse("[]").unwrap_err().contains("must be a mapping"));
        assert!(read(Path::new("missing-manifest-dir")).is_none());
        assert!(!is_hostname(&format!("{}.com", "a".repeat(64))));
        assert!(!is_hostname("example.test."));
        assert!(!is_hostname("exam ple.test"));
        assert!(!is_hostname("-example.test"));
        assert!(!is_hostname(&"a".repeat(254)));
    }

    #[test]
    fn comments_respect_folds_escapes_and_crlf_and_skills_skip_a_non_map() {
        let folded =
            "host: www.neonlaw.com\nproject: acme\nno_live_row: >\n  hash # stays\nhost_note: x\n";
        assert!(!codes(folded).contains(&COMMENT_CODE), "{folded}");
        let header =
            "no_live_row: | # header comment\n  body\nhost: www.neonlaw.com\nproject: acme\n";
        assert!(codes(header).contains(&COMMENT_CODE));
        let crlf = "# note\r\nhost: www.neonlaw.com\r\nproject: acme\n";
        let lines = lint_contents(Path::new(FILE), crlf);
        assert!(lines
            .iter()
            .any(|finding| finding.code == COMMENT_CODE && finding.line == 1));
        let escaped = "project: \"line\\\nmore\"\n# after\nhost: www.neonlaw.com\n";
        assert!(codes(escaped).contains(&COMMENT_CODE));
        let doubled = "project: 'it''s fine'\n# after\nhost: www.neonlaw.com\n";
        assert!(codes(doubled).contains(&COMMENT_CODE));
        assert!(!codes("project: \"never ends").contains(&COMMENT_CODE));
        let skills = "host: www.neonlaw.com\nproject: acme\nskills:\n  - plain\n";
        assert!(lint_contents(Path::new(FILE), skills)
            .iter()
            .any(
                |finding| finding.code == SKILLS_CODE && finding.message.contains("must be a map")
            ));
        assert!(pin_skill("[1]", "NV", "estates", "1").is_err());
        // A block scalar's header can be the last thing in the file.
        assert!(super::yaml_comment_lines("note: |").is_empty());
        assert_eq!(super::yaml_comment_lines("note: | # why"), [1]);
        // A key with no shape of its own is refused, not passed.
        let value = serde_yaml::Value::String("value".into());
        assert_eq!(super::lint_handle(Path::new("n"), "other", &value).len(), 1);
        assert!(pin_skill("skills: nv\n", "NV", "estates", "1").is_err());
        let (rewritten, changed) = pin_skill(
            "host: www.neonlaw.com\nskills:\n  - plain\n",
            "NV",
            "estates",
            "1",
        )
        .expect("non-map entry is skipped");
        assert!(changed);
        assert!(rewritten.contains("practice_area"));
    }

    #[test]
    fn a_page_draft_must_be_a_tracked_file_under_drafts_or_templates() {
        let root = tempfile::tempdir().expect("temp");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(args)
                .output()
                .expect("git");
            assert!(output.status.success(), "{args:?}");
        };
        git(&["init", "-b", "main"]);
        let email = format!("{}@{}", "fixture", "example.test");
        git(&["config", "user.email", &email]);
        git(&["config", "user.name", "Fixture"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::create_dir(root.path().join("drafts")).expect("drafts");
        std::fs::write(root.path().join("drafts/engagement.md"), "draft\n").expect("draft");
        let yaml = pages_fixture("valid.yaml");
        std::fs::write(root.path().join(FILE), &yaml).expect("manifest");
        git(&["add", "drafts/engagement.md", FILE]);
        git(&["commit", "-m", "draft"]);
        assert!(lint(root.path())
            .iter()
            .all(|finding| finding.code != "Y026"));
        std::fs::write(
            root.path().join(FILE),
            yaml.replace("drafts/engagement.md", "notes/nope.md"),
        )
        .expect("retarget");
        let drafts: Vec<_> = lint(root.path())
            .into_iter()
            .filter(|finding| finding.code == "Y026")
            .collect();
        assert_eq!(drafts.len(), 1, "{drafts:?}");
        assert!(drafts[0].message.contains("notes/nope.md"));
    }

    #[test]
    fn comment_lines_survive_multiline_quotes_and_carriage_returns() {
        // Quoted scalars span lines with escapes, doubled apostrophes, and
        // CRLF endings; the comment after them is still on its own line.
        let contents = "a: 'it''s\r\n  still quoted'\r\nb: \"line\\\r\n  next\\\"\r\n  more\"\r\nc: 'x\n  y'\nd: \"p\n  q\"\nr: \"\\\n\"\r# note\n";
        assert_eq!(yaml_comment_lines(contents), [12]);
        // A block scalar holds hashes until it dedents; a tab-indented line
        // is still inside it; the header itself can carry a comment.
        let block =
            "pages: |  # header\n  # content\n  \t# tabbed\n\n  text\r\nnext: 1 # trailing\n";
        assert_eq!(yaml_comment_lines(block), [1, 6]);
        assert!(!is_block_scalar_header(b"|x", 0));
        assert!(is_block_scalar_header(b"|2-", 0));
        assert!(!is_block_scalar_header(b"a", 0));
    }

    #[test]
    fn a_non_mapping_or_invalid_document_is_one_finding() {
        let path = Path::new("navigator.yaml");
        for (contents, expected) in [
            ("[unclosed", "is not valid YAML"),
            ("- a list\n", "non-mapping document"),
            (
                "version: \"1.0.0\"\nproject: sample-matter\n",
                "must be a map with `host` and `name`",
            ),
            ("project: 7\n", "must be a Project code or a map"),
            (
                "version: \"1.0.0\"\nproject:\n  host: not a host\n  name: Not_Valid\n",
                "is not a hostname",
            ),
        ] {
            let findings = lint_contents(path, contents);
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.message.contains(expected)),
                "{contents}: {findings:?}"
            );
        }
        let findings = lint_contents(
            path,
            "version: \"1.0.0\"\nproject:\n  host: example.test\n  name: Not_Valid\n",
        );
        assert!(findings
            .iter()
            .any(|finding| finding.message.contains("is not a valid Project code")));
        let findings = lint_contents(path, "version: \"1.0.0\"\nproject:\n  host: example.test\n");
        assert!(findings
            .iter()
            .any(|finding| finding.message.contains("`project.name` is required")));
    }

    #[test]
    fn scalar_boundaries_at_the_edges_of_the_text_hide_no_comment() {
        let path = Path::new("navigator.yaml");
        let commented = |contents: &str| lint_comments(path, contents).len();
        assert_eq!(commented("'quoted # text': value\n"), 0);
        assert_eq!(commented("key: \"trailing \\"), 0);
        assert_eq!(commented("key: |\n  text # kept\n  "), 0);
        assert_eq!(commented("key: \"folded \\\r\n # text\"\n"), 0);
        assert_eq!(commented("key: |2 # note\n  text\n"), 1);
    }

    #[test]
    fn a_project_that_is_not_a_scalar_and_an_unreadable_manifest_are_named() {
        let path = Path::new("navigator.yaml");
        let mapping: serde_yaml::Mapping = serde_yaml::from_str("project: [a, b]\n").unwrap();
        let findings = lint_flat_project(path, &mapping);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].message, "`project` must be a Project code");
        let error = pin_skill("skills: [\n", "nv", "estates", "1").unwrap_err();
        assert!(error.contains("not valid YAML"), "{error}");
        let listed = "skills:\n  - plain\n  - jurisdiction: NV\n    practice_area: estates\n";
        let (updated, changed) = pin_skill(listed, "nv", "estates", "2").unwrap();
        assert!(changed);
        assert!(updated.contains("version: '2'"), "{updated}");
    }
}
