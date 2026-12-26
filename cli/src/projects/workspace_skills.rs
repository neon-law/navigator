//! The workspace root `navigator sync` maintains around the Project checkouts.
//!
//! Two layers of agent instructions meet here. The generic layer ships in this
//! release: the root `AGENTS.md` and [`project_scaffold::WORKSPACE_SKILLS`].
//! Each Firm's layer is its private rules repository, checked out at
//! `.firm/<firm-slug>/` (`AGENTS.md` plus `skills/<skill>/SKILL.md`). The host
//! names each repository from the Firm's own binding
//! (`GET /app/api/firm-libraries`), so no repository URL is compiled in.
//!
//! A Project checkout sees the generic layer plus its own Firm's skills and
//! rules, and never another Firm's: its git-ignored `.claude/skills/` holds
//! one relative link per skill, and its `.claude/rules/AGENTS.md` links the
//! repository's `AGENTS.md`. The Firm's skill takes precedence over a same-named Navigator default.
//! Each Firm fails closed on its own: an unreadable
//! host or an unreachable repository leaves the generic layer and every other
//! Firm in place, and sync names what is missing. A checkout whose Firm
//! cannot be resolved keeps the Firm links it already has rather than losing
//! them to a pass that cannot re-derive them.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use toml_edit::{value, DocumentMut, Item, Table};

use super::manifest;
use super::workspace_skill_commands::Ledger;
use crate::remote;

/// The generic workspace `AGENTS.md`. Its first line marks it as owned, so a
/// hand-written file is never overwritten.
pub const WORKSPACE_AGENTS: &str = include_str!("workspace_agents.md");
const OWNED_MARKER: &str = "<!-- navigator: workspace AGENTS.md.";
/// Where each Firm's rules repository is checked out, one folder per Firm slug.
pub const FIRM_DIRECTORY: &str = ".firm";
/// Separate Firm Library checkouts when the Firm has a distinct rules repository.
pub(super) const FIRM_LIBRARY_DIRECTORY: &str = ".firm-library";
/// The names sync wrote under `.agents/skills/`, one per line: `skill:<name>`
/// for a generic skill and `firm:<slug>` for a Firm namespace. A name not
/// listed is local and never removed.
const OWNED_FILE: &str = ".navigator-owned";
pub(super) const SKILLS: &str = ".agents/skills";
pub(super) const CLAUDE_SKILLS: &str = ".claude/skills";
/// The git-ignored folder where each checkout's own Firm's rules load: one
/// link, `AGENTS.md`, into `.firm/<that checkout's Firm slug>/AGENTS.md`.
const CLAUDE_RULES: &str = ".claude/rules";
pub(super) const CODEX_OVERRIDE: &str = "AGENTS.override.md";
const CODEX_CONFIG: &str = ".codex/config.toml";
const CODEX_OWNER_PREFIX: &str = "<!-- navigator: Firm ";
/// Relative link prefixes sync writes, and so recognizes as its own. The
/// rules prefix reaches a checkout's `.claude/rules/AGENTS.md` into the Firm
/// Library checkout itself, `<root>/.firm/<slug>/AGENTS.md`.
const ROOT_LINK: &str = "../../.agents/skills/";
pub(crate) const PROJECT_LINK: &str = "../../../.agents/skills/";
const FIRM_RULES_LINK: &str = "../../../.firm/";

#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir as symlink;

/// One Project checkout under the root, as its manifest declares it.
#[derive(Debug, Clone)]
pub struct Checkout {
    pub dir: PathBuf,
    pub code: String,
    pub host: Option<String>,
    pub firm: Option<String>,
}

/// Immediate visible directories with a Project manifest, in stable order.
pub(super) fn project_directories(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(root)?.flatten() {
        if !entry.file_name().to_string_lossy().starts_with('.')
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry.path().join(manifest::FILE).is_file()
        {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

/// Every child folder carrying a readable `navigator.yaml`.
#[must_use]
pub fn checkouts(root: &Path) -> Vec<Checkout> {
    project_directories(root)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|dir| {
            let code = dir.file_name()?.to_string_lossy().into_owned();
            let manifest = manifest::read(&dir)?;
            Some(Checkout {
                dir,
                code,
                host: manifest::non_empty(manifest.host.as_deref())
                    .map(|host| crate::credentials::base_url(&host)),
                firm: manifest::non_empty(manifest.firm.as_deref()),
            })
        })
        .collect()
}

/// What one sync pass did, or in a dry run would do.
#[derive(Debug, Default)]
pub struct Report {
    pub changes: Vec<String>,
    pub notes: Vec<String>,
    pub moves: Vec<String>,
    /// Something a Firm or host needs before its layer is complete.
    pub missing: Vec<String>,
    /// A path a release sync left unwritten because only the release's own
    /// canonical `.gitignore`, which the bump delivers, ignores it.
    pub pending: Vec<String>,
}

impl Report {
    fn absorb(&mut self, mut other: Self) {
        self.changes.append(&mut other.changes);
        self.notes.append(&mut other.notes);
        self.moves.append(&mut other.moves);
        self.missing.append(&mut other.missing);
        self.pending.append(&mut other.pending);
    }

    pub(super) fn print_moves(&self, dry_run: bool) {
        let verb = if dry_run { "would " } else { "" };
        for entry in &self.moves {
            eprintln!("workspace: {verb}{entry}");
        }
    }

    pub fn print(&self, dry_run: bool) {
        let verb = if dry_run { "would " } else { "" };
        for change in &self.changes {
            eprintln!("workspace: {verb}{change}");
        }
        self.print_moves(dry_run);
        for note in &self.notes {
            eprintln!("workspace: {note}");
        }
        for missing in &self.missing {
            eprintln!("workspace: missing: {missing}");
        }
    }
}

/// Write the generic layer, link each present Firm library, and scope every
/// checkout's `.claude/skills/` and `.claude/rules/`. `project_firms` maps a
/// checkout's code to its Firm slug; a checkout absent from it gets the
/// generic layer only. `preserve` names checkouts whose Firm could not be
/// resolved this pass: they keep the Firm skill and rules links they already
/// have rather than losing them to a pass that cannot re-derive them.
#[allow(clippy::too_many_lines)]
pub fn materialize(
    root: &Path,
    generic: &[(&str, &str)],
    project_firms: &BTreeMap<String, String>,
    preserve: &BTreeSet<String>,
    dry_run: bool,
) -> Result<Report> {
    materialize_selected(root, generic, project_firms, preserve, dry_run, None)
}

#[allow(clippy::too_many_lines)]
fn materialize_selected(
    root: &Path,
    generic: &[(&str, &str)],
    project_firms: &BTreeMap<String, String>,
    preserve: &BTreeSet<String>,
    dry_run: bool,
    selected: Option<&BTreeSet<String>>,
) -> Result<Report> {
    let mut report = Report::default();
    let mut io = Writer {
        dry_run,
        release: selected.is_some(),
        report: &mut report,
    };
    let _lock = Ledger::lock_for_sync(root, dry_run)?;
    let mut ledger = Ledger::load(root)?;
    restore_agents(root, &mut io)?;
    let skills = root.join(SKILLS);
    let owned = read_owned(&skills);
    let mut now_owned = BTreeSet::new();

    let mut installed_generic = Vec::new();
    for (name, contents) in generic {
        let key = format!("skill:{name}");
        if !owned.contains(&key)
            && !ledger.install_release(
                root,
                name,
                contents,
                owned.contains(&format!("firm:{name}")),
                dry_run,
                io.report,
            )?
        {
            continue;
        }
        io.write(
            &skills.join(name).join("SKILL.md"),
            contents,
            &format!("{SKILLS}/{name}"),
        )?;
        io.supporting_files(&skills.join(name), name)?;
        now_owned.insert(key);
        installed_generic.push((*name, *contents));
    }
    let release_catalog = generic;
    let generic = installed_generic.as_slice();

    let checkouts = checkouts(root);
    let codes: Vec<String> = checkouts.iter().map(|c| c.code.clone()).collect();
    let mut active_firms: BTreeSet<&str> = project_firms.values().map(String::as_str).collect();
    let preserved_links: Vec<_> = checkouts
        .iter()
        .filter(|c| {
            preserve.contains(&c.code) || selected.is_some_and(|codes| !codes.contains(&c.code))
        })
        .flat_map(|c| existing_firm_links(&c.dir.join(CLAUDE_SKILLS)).into_values())
        .collect();
    active_firms.extend(preserved_links.iter().filter_map(|link| {
        link.strip_prefix(PROJECT_LINK)?
            .split_once('/')
            .map(|(slug, _)| slug)
    }));
    let firms = firm_skills(root, &codes, &active_firms, io.report);
    for (slug, names) in &firms {
        let namespace = skills.join(slug);
        let wanted: BTreeMap<String, String> = names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    format!("../../../{FIRM_DIRECTORY}/{slug}/skills/{name}"),
                )
            })
            .collect();
        io.links(
            &namespace,
            &wanted,
            "../../../",
            &format!("{SKILLS}/{slug}"),
            "SKILL.md",
        )?;
        now_owned.insert(format!("firm:{slug}"));
    }
    for stale in owned.difference(&now_owned) {
        let (kind, name) = stale
            .split_once(':')
            .expect("invariant: read_owned keeps only `skill:` and `firm:` entries");
        let dir = skills.join(name);
        let label = format!("{SKILLS}/{name}");
        match kind {
            "firm" if now_owned.contains(&format!("skill:{name}")) => {
                io.links(&dir, &BTreeMap::new(), "../../../", &label, "SKILL.md")?;
            }
            "skill" if now_owned.contains(&format!("firm:{name}")) => {
                if dir.join("SKILL.md").is_file() {
                    io.report
                        .changes
                        .push(format!("remove stale {label}/SKILL.md"));
                    if !io.dry_run {
                        std::fs::remove_file(dir.join("SKILL.md"))?;
                    }
                }
            }
            _ => io.remove_dir(&dir, &label)?,
        }
    }
    if owned != now_owned {
        let mut listing: Vec<&str> = now_owned.iter().map(String::as_str).collect();
        listing.push("");
        io.write(&skills.join(OWNED_FILE), &listing.join("\n"), "")?;
    }

    ledger.finish(root, &now_owned, release_catalog, dry_run, io.report)?;
    let mut root_links: BTreeMap<String, String> = generic
        .iter()
        .map(|(name, _)| ((*name).to_string(), format!("{ROOT_LINK}{name}")))
        .collect();
    let single_firm_workspace =
        selected.is_none() && preserve.is_empty() && project_firms.len() == checkouts.len();
    if let Some((slug, names)) = firms
        .first_key_value()
        .filter(|_| single_firm_workspace && active_firms.len() == 1)
    {
        for name in names {
            let link = format!("{ROOT_LINK}{slug}/{name}");
            // A Firm-only skill answers to its own name too, as it does in
            // every checkout, so the workspace root resolves the same names.
            if root_links.insert(name.clone(), link).is_some() {
                io.report.notes.push(format!(
                    "workspace: Firm `{slug}` skill {name} overrides Navigator {}",
                    crate::display_version()
                ));
            }
        }
    }
    for (slug, names) in &firms {
        for name in names {
            root_links
                .entry(format!("{slug}-{name}"))
                .or_insert_with(|| format!("{ROOT_LINK}{slug}/{name}"));
        }
    }
    if [".claude", CLAUDE_SKILLS].into_iter().any(|path| {
        std::fs::symlink_metadata(root.join(path)).is_ok_and(|metadata| metadata.is_symlink())
    }) {
        io.report.notes.push(format!(
            "workspace {CLAUDE_SKILLS} resolves through a symlink; links were skipped"
        ));
    } else {
        Ledger::keep_local_links(root, &mut root_links)?;
        io.links(
            &root.join(CLAUDE_SKILLS),
            &root_links,
            ROOT_LINK,
            CLAUDE_SKILLS,
            "SKILL.md",
        )?;
    }

    for checkout in checkouts {
        if selected.is_some_and(|codes| !codes.contains(&checkout.code)) {
            continue;
        }
        link_checkout(
            &mut io,
            root,
            &checkout,
            generic,
            &firms,
            project_firms,
            preserve,
        )?;
    }
    Ok(report)
}

/// Scope one checkout's `.claude/skills/` and `.claude/rules/` to the generic
/// layer plus its own Firm's skills and rules — never another Firm's.
#[allow(clippy::too_many_arguments)]
fn link_checkout(
    io: &mut Writer<'_>,
    root: &Path,
    checkout: &Checkout,
    generic: &[(&str, &str)],
    firms: &BTreeMap<String, Vec<String>>,
    project_firms: &BTreeMap<String, String>,
    preserve: &BTreeSet<String>,
) -> Result<()> {
    let firm = project_firms.get(&checkout.code);
    let mut links: BTreeMap<String, String> = generic
        .iter()
        .map(|(name, _)| ((*name).to_string(), format!("{PROJECT_LINK}{name}")))
        .collect();
    if let Some((slug, names)) = firm.and_then(|slug| firms.get(slug).map(|names| (slug, names))) {
        for name in names {
            let prior = links.insert(name.clone(), format!("{PROJECT_LINK}{slug}/{name}"));
            if prior.is_some() {
                io.report.notes.push(format!(
                    "{}: Firm `{slug}` skill {name} overrides Navigator {}",
                    checkout.code,
                    crate::display_version()
                ));
            }
        }
    } else if preserve.contains(&checkout.code) {
        for (name, link) in existing_firm_links(&checkout.dir.join(CLAUDE_SKILLS)) {
            links.entry(name).or_insert(link);
        }
    }
    for (name, _) in generic {
        if checkout
            .dir
            .join(SKILLS)
            .join(name)
            .join("SKILL.md")
            .is_file()
        {
            links.remove(*name);
            io.report.notes.push(format!(
                "{}: Project skill {name} shadows the workspace skill",
                checkout.code
            ));
        }
    }
    // This checkout's own Firm's rules, loaded the same way its skills
    // are: one link into `.firm/<its slug>/AGENTS.md`. A Firm with no
    // rules file links none, and no checkout ever links another Firm's.
    let mut rules = BTreeMap::new();
    if let Some(slug) = firm.filter(|slug| firm_rules_path(root, slug).is_some()) {
        rules.insert(
            "AGENTS.md".to_string(),
            format!("{FIRM_RULES_LINK}{slug}/AGENTS.md"),
        );
    } else if preserve.contains(&checkout.code) {
        rules.extend(existing_firm_links(&checkout.dir.join(CLAUDE_RULES)));
    }
    if !ignores_synced_agent_state(&checkout.dir) {
        if io.release
            && covered_once_bumped(&checkout.dir, &format!("{CLAUDE_SKILLS}/"))?
            && covered_once_bumped(&checkout.dir, &format!("{CLAUDE_RULES}/"))?
        {
            io.report.pending.push(format!(
                "{}: `{CLAUDE_SKILLS}/` and `{CLAUDE_RULES}/` are covered once the bump lands",
                checkout.code
            ));
            return Ok(());
        }
        io.report.missing.push(format!(
            "{}: `.gitignore` lacks `{CLAUDE_SKILLS}/` and `{CLAUDE_RULES}/`; \
             run `navigator project repository sync-skills` there",
            checkout.code
        ));
        return Ok(());
    }
    let label = format!("{code}/{CLAUDE_SKILLS}", code = checkout.code);
    io.links(
        &checkout.dir.join(CLAUDE_SKILLS),
        &links,
        PROJECT_LINK,
        &label,
        "SKILL.md",
    )?;
    io.links(
        &checkout.dir.join(CLAUDE_RULES),
        &rules,
        FIRM_RULES_LINK,
        &format!("{}/{}", checkout.code, CLAUDE_RULES),
        "AGENTS.md",
    )?;
    sync_codex_override(
        io,
        root,
        checkout,
        firm.map(String::as_str),
        preserve.contains(&checkout.code),
    )
}

pub(super) fn codex_override_firm(contents: &str) -> Option<&str> {
    contents
        .lines()
        .next()?
        .strip_prefix(CODEX_OWNER_PREFIX)?
        .strip_suffix(" -->")
        .filter(|slug| model::workspace::is_valid_slug(slug))
}

fn sync_codex_override(
    io: &mut Writer<'_>,
    root: &Path,
    checkout: &Checkout,
    firm: Option<&str>,
    preserve: bool,
) -> Result<()> {
    use std::io::Write as _;

    let path = checkout.dir.join(CODEX_OVERRIDE);
    let local = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => Some(std::fs::read_to_string(&path)?),
        Ok(_) => Some(String::new()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let owner = local.as_deref().and_then(codex_override_firm);
    let label = format!("{}/{CODEX_OVERRIDE}", checkout.code);
    if local.is_some() && owner.is_none() {
        io.report.missing.push(format!(
            "{label} is locally managed and takes precedence in Codex"
        ));
        return Ok(());
    }
    let base = checkout.dir.join("AGENTS.md");
    let firm_rules = firm
        .filter(|slug| model::workspace::is_valid_slug(slug))
        .and_then(|slug| firm_rules_path(root, slug).map(|path| (slug, path)))
        .filter(|_| base.is_file());
    let Some((slug, firm_rules)) = firm_rules else {
        if let Some(owner) = owner {
            if preserve && checkout.firm.as_deref().is_none_or(|firm| firm == owner) {
                return Ok(());
            }
            io.report.changes.push(format!("remove stale {label}"));
            if !io.dry_run {
                std::fs::remove_file(path)?;
            }
        }
        return Ok(());
    };
    if !super::lifecycle::git(&checkout.dir, &["check-ignore", "-q", "--", CODEX_OVERRIDE])?
        .status
        .success()
    {
        if io.release && covered_once_bumped(&checkout.dir, CODEX_OVERRIDE)? {
            io.report
                .pending
                .push(format!("{label} is covered once the bump lands"));
            return Ok(());
        }
        io.report.missing.push(format!(
            "{label} must be untracked and ignored; run navigator project repository sync-skills there"
        ));
        return Ok(());
    }
    let canonical = std::fs::read_to_string(base)?;
    let firm_rules = std::fs::read_to_string(firm_rules)?;
    let contents =
        format!("{CODEX_OWNER_PREFIX}{slug} -->\n\n{canonical}\n\n# Firm rules\n\n{firm_rules}");
    if local.as_deref() == Some(&contents) {
        return Ok(());
    }
    io.report.changes.push(format!("refresh {label}"));
    if !io.dry_run {
        let mut file = tempfile::Builder::new()
            .suffix(".local")
            .tempfile_in(&checkout.dir)?;
        file.write_all(contents.as_bytes())?;
        file.persist(path)?;
    }
    Ok(())
}

/// The sync-written links in `dir` that reach into a Firm library, name →
/// target. A checkout whose Firm cannot be resolved keeps exactly these,
/// rather than losing them to a pass that cannot re-derive them.
fn existing_firm_links(dir: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(target) = std::fs::read_link(entry.path()) else {
            continue;
        };
        let target = target.to_string_lossy().into_owned();
        // Sync's own two conventions: checkout skill links into the
        // `.agents/skills/` namespace and rules links into `.firm/`.
        if target.starts_with(PROJECT_LINK) || target.contains(FIRM_DIRECTORY) {
            found.insert(entry.file_name().to_string_lossy().into_owned(), target);
        }
    }
    found
}

fn firm_rules_path(root: &Path, slug: &str) -> Option<PathBuf> {
    if !model::workspace::is_valid_slug(slug) {
        return None;
    }
    let dir = root.join(FIRM_DIRECTORY).join(slug);
    let rules = dir.join("AGENTS.md");
    (std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())
        && std::fs::symlink_metadata(&rules).is_ok_and(|meta| meta.is_file()))
    .then_some(rules)
}

/// Each present Firm library's skills, by slug. A skill without a `SKILL.md`,
/// or one naming a Project code in this workspace, is not linked.
fn firm_skills(
    root: &Path,
    codes: &[String],
    active_firms: &BTreeSet<&str>,
    report: &mut Report,
) -> BTreeMap<String, Vec<String>> {
    let mut firms = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(root.join(FIRM_DIRECTORY)) else {
        return firms;
    };
    for entry in entries.flatten() {
        let slug = entry.file_name().to_string_lossy().into_owned();
        if !active_firms.contains(slug.as_str())
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        let skills = entry.path().join("skills");
        if !std::fs::symlink_metadata(&skills).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let mut names = Vec::new();
        for skill in std::fs::read_dir(skills).into_iter().flatten().flatten() {
            let name = skill.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !skill.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = skill.path().join("SKILL.md");
            let Ok(contents) = std::fs::symlink_metadata(&path).and_then(|metadata| {
                if metadata.is_file() {
                    std::fs::read_to_string(&path)
                } else {
                    Err(std::io::ErrorKind::InvalidData.into())
                }
            }) else {
                report.missing.push(format!(
                    "{FIRM_DIRECTORY}/{slug}/skills/{name} has no SKILL.md"
                ));
                continue;
            };
            if let Some(code) = codes.iter().find(|code| contents.contains(code.as_str())) {
                report.missing.push(format!(
                    "{FIRM_DIRECTORY}/{slug}/skills/{name} names Project `{code}`; not linked"
                ));
                continue;
            }
            names.push(name);
        }
        names.sort();
        firms.insert(slug, names);
    }
    firms
}

fn restore_agents(root: &Path, io: &mut Writer<'_>) -> Result<()> {
    let path = root.join("AGENTS.md");
    match std::fs::read_to_string(&path) {
        Ok(current) if current == WORKSPACE_AGENTS => Ok(()),
        Ok(current) if !current.starts_with(OWNED_MARKER) => {
            io.report.notes.push(
                "AGENTS.md is hand-written and left alone; move its Firm rules to the Firm rules repository's AGENTS.md, then delete it so sync can restore the generic copy".into(),
            );
            Ok(())
        }
        _ => io.write(&path, WORKSPACE_AGENTS, "AGENTS.md"),
    }
}

pub(super) fn read_owned(skills: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(skills.join(OWNED_FILE))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("skill:") || line.starts_with("firm:"))
        .filter(|line| {
            line.split_once(':')
                .is_some_and(|(_, name)| model::workspace::is_valid_slug(name))
        })
        .map(str::to_string)
        .collect()
}

/// Whether the checkout's `.gitignore` hides the git-ignored agent state sync
/// maintains there: the skill links and the Firm rules link.
fn ignores_synced_agent_state(checkout: &Path) -> bool {
    let gitignore = std::fs::read_to_string(checkout.join(".gitignore")).unwrap_or_default();
    let hides = |path: &str| {
        gitignore
            .lines()
            .any(|line| matches!(line.trim(), seen if seen == path || seen == format!("/{path}")))
    };
    hides(&format!("{CLAUDE_SKILLS}/")) && hides(&format!("{CLAUDE_RULES}/"))
}

/// Whether `path` is untracked in `checkout` and this release's canonical
/// `.gitignore` ignores it there. The bump delivers that file, so such a path
/// waits for the bump rather than holding it; a tracked path is exposed.
fn covered_once_bumped(checkout: &Path, path: &str) -> Result<bool> {
    let tracked = super::lifecycle::git(checkout, &["ls-files", "--", path])?;
    if !tracked.status.success() || !tracked.stdout.is_empty() {
        return Ok(false);
    }
    let mut canonical = tempfile::NamedTempFile::new()?;
    canonical.write_all(project_scaffold::ROOT_GITIGNORE.as_bytes())?;
    let excludes = format!("core.excludesFile={}", canonical.path().display());
    Ok(super::lifecycle::git(
        checkout,
        &["-c", &excludes, "check-ignore", "-q", "--", path],
    )?
    .status
    .success())
}

struct Writer<'a> {
    dry_run: bool,
    /// A release's selected sync, whose bump delivers the canonical `.gitignore`.
    release: bool,
    report: &'a mut Report,
}

impl Writer<'_> {
    /// Write `contents` unless the file already holds them. An empty `label`
    /// writes without reporting (sync's own bookkeeping).
    fn write(&mut self, path: &Path, contents: &str, label: &str) -> Result<()> {
        if std::fs::read_to_string(path).is_ok_and(|current| current == contents) {
            return Ok(());
        }
        if !label.is_empty() {
            let verb = if path.exists() { "restore" } else { "add" };
            self.report.changes.push(format!("{verb} {label}"));
        }
        if self.dry_run {
            return Ok(());
        }
        crate::files::create_parent(path)?;
        std::fs::write(path, contents).with_context(|| format!("write {}", path.display()))
    }

    /// Make the release skill at `dir` carry exactly its embedded supporting
    /// files: write each one that differs and remove any other file in the
    /// folders they live in. One report line names the skill and the count.
    fn supporting_files(&mut self, dir: &Path, name: &str) -> Result<()> {
        let files = project_scaffold::workspace_skills::supporting_files(name);
        let wanted: BTreeSet<PathBuf> = files.iter().map(|(path, _)| dir.join(path)).collect();
        let mut changed = 0;
        for (path, contents) in &files {
            let path = dir.join(path);
            if std::fs::read_to_string(&path).is_ok_and(|current| current == *contents) {
                continue;
            }
            changed += 1;
            self.write(&path, contents, "")?;
        }
        let folders: BTreeSet<&Path> = wanted.iter().filter_map(|path| path.parent()).collect();
        for folder in folders.into_iter().filter(|folder| *folder != dir) {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.path().is_file() && !wanted.contains(&entry.path()) {
                    changed += 1;
                    if !self.dry_run {
                        std::fs::remove_file(entry.path())?;
                    }
                }
            }
        }
        if changed > 0 {
            self.report.changes.push(format!(
                "update {SKILLS}/{name}: {changed} supporting files"
            ));
        }
        Ok(())
    }

    fn remove_dir(&mut self, path: &Path, label: &str) -> Result<()> {
        if std::fs::symlink_metadata(path).is_err() {
            return Ok(());
        }
        self.report.changes.push(format!("remove stale {label}"));
        if !self.dry_run {
            std::fs::remove_dir_all(path).with_context(|| format!("remove {}", path.display()))?;
        }
        Ok(())
    }

    /// Make `dir` hold exactly `wanted` (name → relative target) among the
    /// links sync owns: those whose target starts with `ours`. A real folder
    /// or a foreign link of the same name is local and stays.
    fn links(
        &mut self,
        dir: &Path,
        wanted: &BTreeMap<String, String>,
        ours: &str,
        label: &str,
        resolves: &str,
    ) -> Result<()> {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(target) = std::fs::read_link(entry.path()) else {
                    continue;
                };
                let target = target.to_string_lossy();
                if target.starts_with(ours) && !wanted.contains_key(&name) {
                    self.report.changes.push(format!("unlink {label}/{name}"));
                    if !self.dry_run {
                        std::fs::remove_file(entry.path())?;
                    }
                }
            }
        }
        for (name, target) in wanted {
            let path = dir.join(name);
            match std::fs::read_link(&path) {
                Ok(current) if current == Path::new(target) => continue,
                Ok(current) if current.to_string_lossy().starts_with(ours) => {
                    self.report.changes.push(format!("relink {label}/{name}"));
                    if !self.dry_run {
                        std::fs::remove_file(&path)?;
                    }
                }
                Ok(_) => {
                    self.report.notes.push(format!(
                        "{label}/{name} is a local link and shadows the synced skill"
                    ));
                    continue;
                }
                Err(_) if std::fs::symlink_metadata(&path).is_ok() => {
                    self.report.notes.push(format!(
                        "{label}/{name} is a local skill and shadows the synced one"
                    ));
                    continue;
                }
                Err(_) => self.report.changes.push(format!("link {label}/{name}")),
            }
            if self.dry_run {
                continue;
            }
            std::fs::create_dir_all(dir)?;
            symlink(target, &path).with_context(|| format!("link {}", path.display()))?;
            // A skill link reaches a skill directory (check for `resolves`
            // inside it); a rules link reaches the document itself.
            let link_ok = std::fs::metadata(&path)
                .is_ok_and(|meta| meta.is_file() || path.join(resolves).is_file());
            if !link_ok {
                self.report
                    .missing
                    .push(format!("{label}/{name} does not resolve to {resolves}"));
            }
        }
        Ok(())
    }
}

/// A Firm and its library on one host, as `GET /app/api/firm-libraries` lists it.
#[derive(Clone, Debug, Deserialize)]
struct FirmLibrary {
    firm_id: Option<uuid::Uuid>,
    slug: String,
    repository_url: Option<String>,
    #[serde(default, deserialize_with = "supplied_rules_url")]
    rules_repository_url: RulesBinding,
}

#[derive(Clone, Debug, Default)]
enum RulesBinding {
    #[default]
    Missing,
    Unconfigured,
    Configured(String),
}

fn supplied_rules_url<'de, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<RulesBinding, D::Error> {
    Option::<String>::deserialize(value)
        .map(|url| url.map_or(RulesBinding::Unconfigured, RulesBinding::Configured))
}

#[derive(PartialEq, Eq)]
struct FirmRulesSource {
    id: Option<uuid::Uuid>,
    url: Option<String>,
    library: bool,
    library_url: Option<String>,
}

impl FirmLibrary {
    fn source(&self) -> FirmRulesSource {
        let (url, library) = match &self.rules_repository_url {
            RulesBinding::Missing => (self.repository_url.clone(), true),
            RulesBinding::Unconfigured => (None, false),
            RulesBinding::Configured(url) => (Some(url.clone()), false),
        };
        FirmRulesSource {
            id: self.firm_id,
            url,
            library,
            library_url: self.repository_url.clone(),
        }
    }
}

impl FirmRulesSource {
    fn separate_library(&self) -> Option<Self> {
        let url = self.library_url.as_ref()?;
        (self.url.as_ref() != Some(url)).then(|| Self {
            id: self.id,
            url: Some(url.clone()),
            library: true,
            library_url: Some(url.clone()),
        })
    }
}

pub(super) fn is_staging_site(base: &str) -> bool {
    reqwest::Url::parse(base)
        .is_ok_and(|url| url.host_str().is_some_and(views::brand::is_staging_host))
}

fn preferred_source(
    slug: &str,
    choices: &BTreeMap<String, FirmLibrary>,
    staging_workspace: Option<bool>,
    report: &mut Report,
) -> Option<FirmRulesSource> {
    let mut entries = choices.values();
    let first = entries.next()?.source();
    if entries.all(|binding| binding.source() == first) {
        return Some(first);
    }
    let options: Vec<_> = choices
        .iter()
        .map(|(host, binding)| {
            let rules_url = match &binding.rules_repository_url {
                RulesBinding::Missing => "(absent)",
                RulesBinding::Unconfigured => "(unconfigured)",
                RulesBinding::Configured(url) => url,
            };
            format!(
                "{host}: repository_url={}, rules_repository_url={rules_url}",
                binding
                    .repository_url
                    .as_deref()
                    .unwrap_or("(unconfigured)")
            )
        })
        .collect();

    let chosen = staging_workspace.and_then(|staging| {
        let mut preferred = choices
            .iter()
            .filter(|(host, _)| is_staging_site(host) == staging);
        let (host, row) = preferred.next()?;
        let candidate = row.source();
        preferred
            .all(|(_, other)| other.source() == candidate)
            .then_some((host, candidate))
    });
    let conflict = format!(
        "Firm `{slug}` has conflicting rules bindings: {}",
        options.join(" | ")
    );
    if let Some((host, chosen)) = chosen {
        report.notes.push(format!(
            "{conflict}; using {host} for checkouts with that binding"
        ));
        Some(chosen)
    } else {
        report.missing.push(conflict);
        None
    }
}

/// Resolve every checkout's Firm, check out or fast-forward each Firm's
/// library, then [`materialize`]. Network failures land in the report, never
/// abort the pass; only a local write failure is an error.
#[allow(clippy::too_many_lines)]
pub async fn sync(root: &Path, default_host: &str, dry_run: bool) -> Result<Report> {
    sync_selected(root, default_host, dry_run, None).await
}

pub(super) async fn sync_selected(
    root: &Path,
    default_host: &str,
    dry_run: bool,
    selected: Option<&BTreeSet<String>>,
) -> Result<Report> {
    let mut report = Report::default();
    let all = checkouts(root);
    let hosts = selected_checkouts_by_host(&all, default_host, selected);

    let mut project_firms = BTreeMap::new();
    let mut observed: BTreeMap<String, BTreeMap<String, FirmLibrary>> = BTreeMap::new();
    let mut project_hosts = BTreeMap::new();
    // Keep a cache whose Firm is named or resolved, even during a disagreement.
    let mut named_firms: BTreeSet<String> = all
        .iter()
        .filter_map(|checkout| checkout.firm.clone())
        .collect();
    let mut unresolved = BTreeSet::new();
    let mut every_host_read = true;
    for (host, members) in &hosts {
        let (firms, libs, unresolved_here) =
            resolve_host_firms(host, members, &mut report, &mut every_host_read).await;
        for (firm, row) in libs {
            observed.entry(firm).or_default().insert(host.clone(), row);
        }
        project_hosts.extend(firms.keys().map(|code| (code.clone(), host.as_str())));
        project_firms.extend(firms);
        unresolved.extend(unresolved_here);
    }
    named_firms.extend(observed.keys().cloned());

    // A partial or unreadable workspace can have existing links whose host
    // could not be checked. Do not replace their source with an environment
    // preference until every checkout's binding is known.
    let staging_workspace = (selected.is_none() && every_host_read && unresolved.is_empty())
        .then(|| is_staging_site(&crate::credentials::base_url(default_host)));
    let libraries: BTreeMap<_, _> = observed
        .iter()
        .filter_map(|(slug, choices)| {
            preferred_source(slug, choices, staging_workspace, &mut report)
                .map(|source| (slug.clone(), source))
        })
        .collect();
    if selected.is_some() {
        let holds = firm_library_release_holds(&libraries, |url| {
            super::forge_forgejo::ForgejoForge::from_remote_with(url, |origin| {
                crate::forgejo_release::cached_git_credential(origin).map(|(token, _)| token)
            })
        })
        .await;
        if !holds.is_empty() {
            report.missing.extend(holds);
            return Ok(report);
        }
    }
    let firm_root = root.join(FIRM_DIRECTORY);
    let available = sync_libraries(&firm_root, &libraries, dry_run, &mut report).await;
    let separate_libraries = libraries
        .iter()
        .filter_map(|(slug, source)| {
            source
                .separate_library()
                .map(|library| (slug.clone(), library))
        })
        .collect();
    let library_root = root.join(FIRM_LIBRARY_DIRECTORY);
    sync_libraries(&library_root, &separate_libraries, dry_run, &mut report).await;
    // An unresolved UUID cannot identify its existing slug-named library for cleanup.
    let unresolved_id = all.iter().any(|checkout| {
        !project_firms.contains_key(&checkout.code)
            && checkout
                .firm
                .as_deref()
                .is_some_and(|s| uuid::Uuid::try_parse(s).is_ok())
    });
    if selected.is_none() && every_host_read && !unresolved_id {
        for (dir, wanted) in [
            (&firm_root, &libraries),
            (&library_root, &separate_libraries),
        ] {
            remove_unused_libraries(dir, wanted, &named_firms, dry_run, &mut report).await;
        }
    }

    project_firms.retain(|code, slug| {
        available.contains(slug)
            && project_hosts.get(code).is_some_and(|host| {
                observed
                    .get(slug)
                    .and_then(|bindings| bindings.get(*host))
                    .is_some_and(|binding| libraries.get(slug) == Some(&binding.source()))
            })
    });
    let firms = &project_firms;
    report.absorb(link_projects(
        root,
        &all,
        firms,
        &project_hosts,
        &unresolved,
        dry_run,
        selected,
    )?);
    Ok(report)
}

/// Register each Project's Firm connector, then link the skills and rules it reads.
fn link_projects(
    root: &Path,
    checkouts: &[Checkout],
    project_firms: &BTreeMap<String, String>,
    project_hosts: &BTreeMap<String, &str>,
    unresolved: &BTreeSet<String>,
    dry_run: bool,
    selected: Option<&BTreeSet<String>>,
) -> Result<Report> {
    let mut report = Report::default();
    let release = selected.is_some();
    sync_firm_connectors(
        checkouts,
        project_firms,
        project_hosts,
        dry_run,
        release,
        &mut report,
    )?;
    report.absorb(materialize_selected(
        root,
        project_scaffold::WORKSPACE_SKILLS,
        project_firms,
        unresolved,
        dry_run,
        selected,
    )?);
    Ok(report)
}

fn sync_firm_connectors(
    checkouts: &[Checkout],
    project_firms: &BTreeMap<String, String>,
    project_hosts: &BTreeMap<String, &str>,
    dry_run: bool,
    release: bool,
    report: &mut Report,
) -> Result<()> {
    for checkout in checkouts
        .iter()
        .filter(|checkout| project_firms.contains_key(&checkout.code))
    {
        if let Some(host) = project_hosts.get(&checkout.code) {
            sync_firm_connector(&checkout.dir, host, dry_run, release, report)?;
        }
    }
    Ok(())
}

/// Register a project-local streamable HTTPS endpoint. The client handles
/// the site's OAuth discovery and keeps its own token out of the workspace.
fn sync_firm_connector(
    checkout: &Path,
    host: &str,
    dry_run: bool,
    release: bool,
    report: &mut Report,
) -> Result<()> {
    let Some(url) = url::Url::parse(host).ok().filter(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some()
    }) else {
        return Ok(());
    };
    let origin = url.origin().ascii_serialization();
    let url = format!("{origin}/app/mcp");
    let previous_url = format!("{origin}/mcp");
    let config_dir = checkout.join(".codex");
    let config = config_dir.join("config.toml");
    if checkout.join(".git").exists()
        && !super::lifecycle::git(checkout, &["check-ignore", "-q", "--", CODEX_CONFIG])?
            .status
            .success()
    {
        if release && covered_once_bumped(checkout, CODEX_CONFIG)? {
            report.pending.push(format!(
                "{}: `/{CODEX_CONFIG}` is covered once the bump lands",
                checkout.display()
            ));
            return Ok(());
        }
        report.missing.push(format!(
            "{}: ignore the local Codex config before registering a Firm connector",
            checkout.display()
        ));
        return Ok(());
    }
    if config_dir
        .symlink_metadata()
        .is_ok_and(|meta| !meta.is_dir())
        || config.symlink_metadata().is_ok_and(|meta| !meta.is_file())
    {
        report.missing.push(format!(
            "{}: local connector config is not a regular workspace file",
            checkout.display()
        ));
        return Ok(());
    }
    let mut document = match std::fs::read_to_string(&config) {
        Ok(contents) => {
            let Ok(document) = contents.parse::<DocumentMut>() else {
                report.missing.push(format!(
                    "{}: existing Codex config is invalid TOML",
                    checkout.display()
                ));
                return Ok(());
            };
            document
        }
        Err(error) if error.kind() == ErrorKind::NotFound => DocumentMut::new(),
        Err(error) => return Err(error.into()),
    };
    if !document.as_table().contains_key("mcp_servers") {
        document["mcp_servers"] = Item::Table(Table::new());
    }
    let Some(servers) = document["mcp_servers"].as_table_like_mut() else {
        report.missing.push(format!(
            "{}: existing mcp_servers config is not a table",
            checkout.display()
        ));
        return Ok(());
    };
    if let Some(existing) = servers.get_mut("navigator_firm") {
        let entry = existing.as_table_like_mut();
        let existing_url = entry
            .as_ref()
            .and_then(|entry| entry.get("url"))
            .and_then(Item::as_str);
        match existing_url {
            Some(current) if current == url => return Ok(()),
            Some(current) if current == previous_url => {
                entry
                    .expect("the legacy URL came from a table")
                    .insert("url", value(url));
            }
            _ => {
                report.missing.push(format!(
                    "{}: existing Navigator connector points to a different site",
                    checkout.display()
                ));
                return Ok(());
            }
        }
    } else {
        let mut connector = Table::new();
        connector.insert("url", value(url));
        servers.insert("navigator_firm", Item::Table(connector));
    }
    report.changes.push(format!(
        "Register the Firm MCP connector in {}",
        config.display()
    ));
    persist_connector_config(&config, &document, dry_run)
}

fn persist_connector_config(config: &Path, document: &DocumentMut, dry_run: bool) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    let directory = config.parent().context("connector config has a parent")?;
    std::fs::create_dir_all(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(document.to_string().as_bytes())?;
    temp.persist(config)?;
    Ok(())
}

#[cfg(test)]
mod firm_connector_tests {
    use super::{sync_firm_connector, Report};

    #[test]
    fn connector_sync_preserves_user_config_and_does_not_save_credentials() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(".codex");
        std::fs::create_dir(&directory).unwrap();
        let config = directory.join("config.toml");
        let original = "[mcp_servers.other]\nurl = \"https://tools.example.test/mcp\"\n";
        std::fs::write(&config, original).unwrap();
        let mut report = Report::default();
        sync_firm_connector(
            root.path(),
            "https://firm.example.test",
            true,
            false,
            &mut report,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), original);
        sync_firm_connector(
            root.path(),
            "https://firm.example.test",
            false,
            false,
            &mut report,
        )
        .unwrap();
        let written = std::fs::read_to_string(&config).unwrap();
        assert!(written.contains(original));
        assert!(written.contains("https://firm.example.test/app/mcp"));
        assert!(!written.contains("token"));
        sync_firm_connector(
            root.path(),
            "https://different.example.test",
            false,
            false,
            &mut report,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), written);
        assert_eq!(report.missing.len(), 1);
    }

    #[test]
    fn a_checkout_without_codex_config_gets_one_with_the_firm_connector() {
        let root = tempfile::tempdir().unwrap();
        let mut report = Report::default();
        sync_firm_connector(
            root.path(),
            "https://firm.example.test/app",
            false,
            false,
            &mut report,
        )
        .unwrap();
        let written = std::fs::read_to_string(root.path().join(".codex/config.toml")).unwrap();
        assert!(
            written.contains("[mcp_servers.navigator_firm]"),
            "{written}"
        );
        assert!(
            written.contains("https://firm.example.test/app/mcp"),
            "{written}"
        );
        assert_eq!(report.changes.len(), 1);
    }

    #[test]
    fn connector_sync_moves_the_legacy_url_on_the_same_brand() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(".codex");
        std::fs::create_dir(&directory).unwrap();
        let config = directory.join("config.toml");
        std::fs::write(
            &config,
            r#"[mcp_servers.navigator_firm]
url = "https://firm.example.test/mcp"
enabled = false
"#,
        )
        .unwrap();
        let mut report = Report::default();
        sync_firm_connector(
            root.path(),
            "https://firm.example.test",
            false,
            false,
            &mut report,
        )
        .unwrap();
        let updated = std::fs::read_to_string(config).unwrap();
        assert!(updated.contains("https://firm.example.test/app/mcp"));
        assert!(updated.contains("enabled = false"));
        assert_eq!(report.changes.len(), 1);
        assert!(report.missing.is_empty());
    }

    #[test]
    fn connector_sync_names_an_unusable_config_instead_of_rewriting_it() {
        let sync = |root: &std::path::Path| {
            let mut report = Report::default();
            sync_firm_connector(root, "https://firm.example.test", false, false, &mut report)
                .unwrap();
            report.missing
        };
        for (config, expected) in [
            ("not = [valid", "invalid TOML"),
            ("mcp_servers = 7\n", "not a table"),
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join(".codex")).unwrap();
            std::fs::write(root.path().join(".codex/config.toml"), config).unwrap();
            let missing = sync(root.path());
            assert!(missing[0].contains(expected), "{missing:?}");
            assert_eq!(
                std::fs::read_to_string(root.path().join(".codex/config.toml")).unwrap(),
                config
            );
        }
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".codex"), "a file").unwrap();
        assert!(sync(root.path())[0].contains("not a regular workspace file"));
        // Only an https site with no credentials in its URL is registered.
        let mut report = Report::default();
        for host in ["http://firm.example.test", "https://user@firm.example.test"] {
            sync_firm_connector(root.path(), host, false, false, &mut report).unwrap();
        }
        assert!(report.missing.is_empty() && report.changes.is_empty());
    }

    /// A release whose canonical `.gitignore` adds `/.codex/config.toml`
    /// does not hold checkouts whose committed `.gitignore` predates it.
    #[test]
    fn a_path_the_release_gitignore_adds_waits_for_the_bump_unless_tracked() {
        let git = |dir: &std::path::Path, args: &[&str]| {
            super::super::lifecycle::git(dir, args)
                .unwrap()
                .status
                .success()
        };
        let older = project_scaffold::ROOT_GITIGNORE.replace("/.codex/config.toml\n", "");
        assert_ne!(older, project_scaffold::ROOT_GITIGNORE);
        let root = tempfile::tempdir().unwrap();
        let mut report = Report::default();
        for code in ["alpha", "beta", "gamma"] {
            let dir = root.path().join(code);
            std::fs::create_dir(&dir).unwrap();
            assert!(git(&dir, &["init", "--quiet"]));
            std::fs::write(dir.join(".gitignore"), &older).unwrap();
            if code != "beta" {
                std::fs::create_dir(dir.join(".codex")).unwrap();
                std::fs::write(dir.join(".codex/config.toml"), "# local\n").unwrap();
            }
            if code == "gamma" {
                assert!(git(&dir, &["add", "--", ".codex/config.toml"]));
            }
            sync_firm_connector(&dir, "https://firm.example.test", true, true, &mut report)
                .unwrap();
        }
        assert_eq!(report.missing.len(), 1, "{:?}", report.missing);
        assert!(report.missing[0].contains("gamma"));
        assert_eq!(report.pending.len(), 2, "{:?}", report.pending);
        assert!(report
            .pending
            .iter()
            .all(|row| row.contains("`/.codex/config.toml` is covered once the bump lands")));
        for code in ["alpha", "beta"] {
            let dir = root.path().join(code);
            std::fs::write(dir.join(".gitignore"), project_scaffold::ROOT_GITIGNORE).unwrap();
            assert!(git(
                &dir,
                &["check-ignore", "-q", "--", ".codex/config.toml"]
            ));
            assert!(
                !dir.join(".git/info/exclude").exists()
                    || !std::fs::read_to_string(dir.join(".git/info/exclude"))
                        .unwrap()
                        .contains(".codex")
            );
        }
    }
}

fn selected_checkouts_by_host<'a>(
    checkouts: &'a [Checkout],
    default_host: &str,
    selected: Option<&BTreeSet<String>>,
) -> BTreeMap<String, Vec<&'a Checkout>> {
    let mut hosts: BTreeMap<String, Vec<&Checkout>> = BTreeMap::new();
    for checkout in checkouts {
        if selected.is_some_and(|codes| !codes.contains(&checkout.code)) {
            continue;
        }
        let host = checkout
            .host
            .clone()
            .unwrap_or_else(|| crate::credentials::base_url(default_host));
        hosts.entry(host).or_default().push(checkout);
    }
    hosts
}

async fn firm_library_release_holds(
    firms: &BTreeMap<String, FirmRulesSource>,
    forge: impl Fn(&str) -> Result<super::forge_forgejo::ForgejoForge>,
) -> Vec<String> {
    let mut holds = Vec::new();
    for (slug, source) in firms {
        if !model::workspace::is_valid_slug(slug) {
            continue;
        }
        if let Some(url) = &source.library_url {
            let result = match forge(url) {
                Ok(forge) => forge.verify_firm_library().await,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                holds.push(format!(
                    "Firm `{slug}` library: {error:#}. Inspect the binding with `navigator site firm library` and ask a Firm administrator to verify access. To provision a missing Library, run `navigator site firm provision-forgejo {slug} --library --host <host>` as a Firm administrator."
                ));
            }
        } else if source.library || source.url.is_some() {
            holds.push(format!(
                "Firm `{slug}`: no Firm Library repository is recorded. Inspect the binding with `navigator site firm library` and have a Firm administrator run `navigator site firm provision-forgejo {slug} --library --host <host>`."
            ));
        }
    }
    holds
}

async fn sync_libraries<'a>(
    firm_root: &Path,
    libraries: &'a BTreeMap<String, FirmRulesSource>,
    dry_run: bool,
    report: &mut Report,
) -> BTreeSet<&'a String> {
    let mut available = BTreeSet::new();
    for (slug, source) in libraries {
        if !model::workspace::is_valid_slug(slug) {
            report
                .missing
                .push(format!("Firm slug `{slug}` is not a valid folder name"));
            continue;
        }
        let Some(url) = &source.url else {
            if source.library {
                report.missing.push(format!(
                    "Firm `{slug}` has no Firm Library repository on its host"
                ));
            }
            continue;
        };
        let folder = firm_root.join(slug);
        let matches_binding = checked_out_from(&folder, url);
        if dry_run {
            if matches_binding {
                available.insert(slug);
            }
            continue;
        }
        if let Err(error) = checkout_library(firm_root, slug, url).await {
            let label = if source.library {
                "library"
            } else {
                "rules repository"
            };
            report
                .missing
                .push(format!("Firm `{slug}` {label} {url}: {error:#}"));
        } else {
            available.insert(slug);
            continue;
        }
        if matches_binding {
            available.insert(slug);
        }
    }
    available
}

pub(crate) async fn list_firm_libraries<T: serde::de::DeserializeOwned>(
    base: &str,
    token: &str,
) -> Result<Vec<T>> {
    let response = remote::authenticated_client_builder(base)?
        .timeout(std::time::Duration::from_secs(30))
        .build()?
        .get(format!("{base}/app/api/firm-libraries"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    Ok(response.json().await?)
}

/// Resolve one host's checkouts against its Firm listing: checkout code →
/// Firm slug, Firm slug → library repository URL, and the codes left
/// unresolved (their Firm is refused or the host could not be read). The
/// caller preserves unresolved checkouts' existing links.
fn branded_project_firm(
    projects: &[super::surfaces::VisibleProject],
    code: &str,
    brand: views::brand::BrandKey,
) -> Option<uuid::Uuid> {
    let mut candidates = projects.iter().filter(|project| project.code == code);
    let project = candidates.next()?;
    if candidates.next().is_some() || project.brand.as_deref() != Some(brand.as_str()) {
        return None;
    }
    project.firm_id
}

async fn read_brand_hosted_firms(
    host: &str,
    members: &[&Checkout],
    report: &mut Report,
    unresolved: &mut BTreeSet<String>,
    every_host_read: &mut bool,
) -> BTreeMap<String, uuid::Uuid> {
    let brand = url::Url::parse(host)
        .ok()
        .and_then(|url| {
            let domain = url.host_str()?;
            views::brand::registered_brand_key(domain)
                .or_else(|| views::brand::brand_key_for_apex(domain))
        })
        .filter(|brand| *brand != views::brand::BrandKey::Neon);
    let Some(brand) = brand else {
        return BTreeMap::new();
    };
    if members.iter().all(|checkout| checkout.firm.is_some()) {
        return BTreeMap::new();
    }

    let visible = match async {
        let (base, token) = remote::resolve(Some(host))?;
        super::surfaces::list_visible_projects(&base, &token).await
    }
    .await
    {
        Ok(projects) => projects,
        Err(error) => {
            *every_host_read = false;
            unresolved.extend(
                members
                    .iter()
                    .filter(|checkout| checkout.firm.is_none())
                    .map(|checkout| checkout.code.clone()),
            );
            report.missing.push(format!(
                "could not read Project ownership on {host}: {error:#}"
            ));
            return BTreeMap::new();
        }
    };
    members
        .iter()
        .filter(|checkout| checkout.firm.is_none())
        .filter_map(|checkout| {
            let firm = branded_project_firm(&visible, &checkout.code, brand)?;
            Some((checkout.code.clone(), firm))
        })
        .collect()
}

async fn resolve_host_firms(
    host: &str,
    members: &[&Checkout],
    report: &mut Report,
    every_host_read: &mut bool,
) -> (
    BTreeMap<String, String>,
    BTreeMap<String, FirmLibrary>,
    BTreeSet<String>,
) {
    let mut project_firms = BTreeMap::new();
    let mut libraries = BTreeMap::new();
    let mut unresolved = BTreeSet::new();
    let listed = match async {
        let (base, token) = remote::resolve(Some(host))?;
        list_firm_libraries::<FirmLibrary>(&base, &token).await
    }
    .await
    {
        Ok(listed) => listed,
        Err(error) => {
            *every_host_read = false;
            if error
                .downcast_ref::<reqwest::Error>()
                .is_some_and(|error| error.status().is_none_or(|status| status.is_server_error()))
            {
                unresolved.extend(members.iter().map(|checkout| checkout.code.clone()));
            }
            report
                .missing
                .push(format!("could not read {host}: {error:#}"));
            return (project_firms, libraries, unresolved);
        }
    };
    // Older hosts only describe the Firm Library. Keep their existing local
    // links if membership could not be resolved. A rules-aware listing is
    // authoritative for which bindings the current session may use.
    let library_only = listed
        .iter()
        .all(|firm| matches!(firm.rules_repository_url, RulesBinding::Missing));
    let live_firms = if library_only {
        BTreeMap::new()
    } else {
        read_brand_hosted_firms(host, members, report, &mut unresolved, every_host_read).await
    };
    for checkout in members {
        let matched = match checkout.firm.as_deref() {
            Some(reference) => {
                let id = uuid::Uuid::try_parse(reference).ok();
                listed.iter().find(|firm| match id {
                    Some(id) => firm.firm_id == Some(id),
                    None => firm.slug == reference,
                })
            }
            None => live_firms
                .get(&checkout.code)
                .and_then(|id| listed.iter().find(|firm| firm.firm_id == Some(*id))),
        };
        let library = match (matched, &checkout.firm, listed.as_slice()) {
            (Some(library), _, _) => library,
            (None, Some(slug), []) => {
                unresolved.insert(checkout.code.clone());
                report.missing.push(format!(
                    "{}: {host} lists no Firms for your session; run \
                     `navigator site login --host {host}` — if you do belong to Firm \
                     `{slug}`, its admin or the deployment's Owner must add you there",
                    checkout.code
                ));
                continue;
            }
            (None, Some(slug), _) => {
                if library_only {
                    unresolved.insert(checkout.code.clone());
                }
                report.missing.push(format!(
                    "{}: you are not a member of Firm `{slug}` on {host}; a Firm admin \
                     or the deployment's Owner must add you on the site (there is no \
                     self-serve join), then run `navigator sync` again",
                    checkout.code
                ));
                continue;
            }
            (None, None, [only]) if library_only => only,
            (None, None, _) => {
                if library_only {
                    unresolved.insert(checkout.code.clone());
                }
                report.missing.push(format!(
                    "{}: navigator.yaml names no `firm` and {host} lists {} Firms for you",
                    checkout.code,
                    listed.len()
                ));
                continue;
            }
        };
        libraries.insert(library.slug.clone(), library.clone());
        project_firms.insert(checkout.code.clone(), library.slug.clone());
    }
    (project_firms, libraries, unresolved)
}

fn checked_out_from(dir: &Path, url: &str) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())
        && super::lifecycle::git_text(dir, &["config", "--local", "--get", "remote.origin.url"])
            .is_ok_and(|origin| origin.trim() == url)
}

/// Clone a Firm library into `.firm/<slug>`, or fast-forward an existing one
/// whose working copy has no local edits.
async fn checkout_library(firm_root: &Path, slug: &str, url: &str) -> Result<()> {
    use super::watch::command;
    anyhow::ensure!(
        url.starts_with("https://") || url.starts_with("ssh://") || url.starts_with("git@"),
        "unsupported repository transport"
    );
    let dir = firm_root.join(slug);
    if std::fs::symlink_metadata(&dir).is_err() {
        std::fs::create_dir_all(firm_root)?;
        let staging = tempfile::tempdir_in(firm_root)?;
        command(
            staging.path(),
            "jj",
            &[
                "git",
                "clone",
                "--colocate",
                "--branch",
                "main",
                "--",
                url,
                "checkout",
            ],
        )
        .await?;
        std::fs::rename(staging.path().join("checkout"), &dir).context("publish Firm library")?;
        eprintln!("Cloned Firm library {slug}");
        return Ok(());
    }
    anyhow::ensure!(
        checked_out_from(&dir, url),
        "the checkout has a different origin; move it aside and sync again"
    );
    command(&dir, "jj", &["git", "fetch", "--branch", "main"]).await?;
    let edits = command(&dir, "jj", &["diff", "--summary", "-r", "@"]).await?;
    anyhow::ensure!(
        edits.trim().is_empty(),
        "has local edits; land them through a reviewed change, then sync again"
    );
    let parent = command(
        &dir,
        "jj",
        &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
    )
    .await?;
    let main = command(
        &dir,
        "jj",
        &["log", "--no-graph", "-r", "main@origin", "-T", "commit_id"],
    )
    .await?;
    if parent.trim() != main.trim() {
        command(&dir, "jj", &["new", "main@origin"]).await?;
    }
    Ok(())
}

/// Remove a `.firm/<slug>` whose Firm no longer backs any checkout, unless it
/// holds local edits or a manifest still names it: a checkout whose Firm this
/// pass could not resolve must not cost its Firm the checked-out library.
async fn remove_unused_libraries(
    firm_root: &Path,
    wanted: &BTreeMap<String, FirmRulesSource>,
    named: &BTreeSet<String>,
    dry_run: bool,
    report: &mut Report,
) {
    let Ok(entries) = std::fs::read_dir(firm_root) else {
        return;
    };
    let directory = firm_root.file_name().unwrap_or_default().to_string_lossy();
    for entry in entries.flatten() {
        let slug = entry.file_name().to_string_lossy().into_owned();
        if slug.starts_with('.')
            || wanted.contains_key(&slug)
            || named.contains(&slug)
            || !entry.path().is_dir()
        {
            continue;
        }
        let edits =
            super::watch::command(&entry.path(), "jj", &["diff", "--summary", "-r", "@"]).await;
        if !edits.is_ok_and(|edits| edits.trim().is_empty()) {
            report.notes.push(format!(
                "{directory}/{slug} backs no checkout but has local edits; left in place"
            ));
            continue;
        }
        report.changes.push(format!(
            "remove {directory}/{slug}: no checkout uses this Firm"
        ));
        if !dry_run {
            if let Err(error) = std::fs::remove_dir_all(entry.path()) {
                report
                    .missing
                    .push(format!("remove {directory}/{slug}: {error}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Codex override is written only where Git ignores it: a release
    /// sync waits for the bump's ignore rule, any other sync names the fix, a
    /// preserved owner is kept, and a path that is not a file is left alone.
    #[test]
    fn a_codex_override_waits_for_its_ignore_rule_and_keeps_a_preserved_owner() {
        let root = tempfile::tempdir().unwrap();
        let rules = root.path().join(FIRM_DIRECTORY).join("sample");
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::write(rules.join("AGENTS.md"), "# Firm rules\n").unwrap();
        let dir = root.path().join("matter");
        std::fs::create_dir(&dir).unwrap();
        super::super::lifecycle::git_text(&dir, &["init", "-q"]).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "# Project rules\n").unwrap();
        let checkout = Checkout {
            dir: dir.clone(),
            code: "matter".into(),
            host: None,
            firm: None,
        };
        let sync = |release: bool, firm: Option<&str>, preserve: bool| {
            let mut report = Report::default();
            let mut io = Writer {
                dry_run: false,
                release,
                report: &mut report,
            };
            sync_codex_override(&mut io, root.path(), &checkout, firm, preserve).unwrap();
            report
        };
        let label = format!("matter/{CODEX_OVERRIDE}");
        let unignored = sync(false, Some("sample"), false);
        assert_eq!(unignored.missing.len(), 1);
        assert!(unignored.missing[0].starts_with(&format!("{label} must be untracked and ignored")));
        let bumping = sync(true, Some("sample"), false);
        assert!(bumping.missing.is_empty());
        assert_eq!(
            bumping.pending,
            [format!("{label} is covered once the bump lands")]
        );
        assert!(!dir.join(CODEX_OVERRIDE).exists());

        let mut report = Report::default();
        let mut io = Writer {
            dry_run: false,
            release: true,
            report: &mut report,
        };
        let broken = super::super::test_git::break_command(&["-c"]);
        assert!(
            sync_codex_override(&mut io, root.path(), &checkout, Some("sample"), false).is_err()
        );
        drop(broken);
        let below_a_file = Checkout {
            dir: dir.join("AGENTS.md"),
            code: "matter".into(),
            host: None,
            firm: None,
        };
        assert!(
            sync_codex_override(&mut io, root.path(), &below_a_file, None, false).is_err(),
            "an override that cannot be inspected is not treated as absent"
        );

        let owned = format!("{CODEX_OWNER_PREFIX}sample -->\n");
        std::fs::write(dir.join(CODEX_OVERRIDE), &owned).unwrap();
        assert!(sync(false, None, true).changes.is_empty());
        // A Project that names its Firm keeps only that Firm's override.
        for (named, kept) in [("sample", true), ("other", false)] {
            let mut report = Report::default();
            let mut io = Writer {
                dry_run: true,
                release: false,
                report: &mut report,
            };
            let checkout = Checkout {
                dir: dir.clone(),
                code: "matter".into(),
                host: None,
                firm: Some(named.into()),
            };
            sync_codex_override(&mut io, root.path(), &checkout, None, true).unwrap();
            assert_eq!(report.changes.is_empty(), kept, "{named}");
        }
        let mut preview = Report::default();
        let mut io = Writer {
            dry_run: true,
            release: false,
            report: &mut preview,
        };
        sync_codex_override(&mut io, root.path(), &checkout, None, false).unwrap();
        assert_eq!(preview.changes, [format!("remove stale {label}")]);
        assert_eq!(
            std::fs::read_to_string(dir.join(CODEX_OVERRIDE)).unwrap(),
            owned
        );
        std::fs::remove_file(dir.join(CODEX_OVERRIDE)).unwrap();
        std::fs::create_dir(dir.join(CODEX_OVERRIDE)).unwrap();
        let managed = sync(false, Some("sample"), false);
        assert_eq!(
            managed.missing,
            [format!(
                "{label} is locally managed and takes precedence in Codex"
            )]
        );
    }

    #[test]
    fn a_distinct_rules_binding_does_not_replace_the_clause_library() {
        let library = "https://forge.example.test/sample/library.git";
        let workspace = "https://forge.example.test/sample/workspace.git";
        let mut firm = FirmLibrary {
            firm_id: None,
            slug: "sample".into(),
            repository_url: Some(library.into()),
            rules_repository_url: RulesBinding::Configured(workspace.into()),
        };
        let source = firm.source();
        assert_eq!(source.url.as_deref(), Some(workspace));
        assert_eq!(
            source.separate_library().unwrap().url.as_deref(),
            Some(library)
        );

        firm.rules_repository_url = RulesBinding::Missing;
        assert!(firm.source().separate_library().is_none());
    }

    #[test]
    fn workspace_prefers_its_environment_without_merging_distinct_firm_identities() {
        let production = "https://example.test";
        let staging = "https://www.neonlaw.com";
        let row = |id, url| {
            serde_json::from_value::<FirmLibrary>(serde_json::json!({
                "firm_id": id, "slug": "sample-firm", "repository_url": null,
                "rules_repository_url": url,
            }))
            .unwrap()
        };
        let choices = BTreeMap::from([
            (
                production.into(),
                row(
                    uuid::Uuid::now_v7(),
                    "https://forge.example.test/sample-firm/rules",
                ),
            ),
            (
                staging.into(),
                row(
                    uuid::Uuid::now_v7(),
                    "https://forge.example.test/sandbox-firm/rules",
                ),
            ),
        ]);
        let mut report = Report::default();
        assert!(preferred_source("sample-firm", &choices, None, &mut report).is_none());
        let note = &report.missing[0];
        for snippet in [
            production,
            staging,
            "repository_url=(unconfigured)",
            "sample-firm/rules",
            "sandbox-firm/rules",
        ] {
            assert!(note.contains(snippet), "{note}");
        }
        let preferred =
            preferred_source("sample-firm", &choices, Some(false), &mut report).unwrap();
        assert!(preferred == choices[production].source());
        assert!(preferred != choices[staging].source());
        let preferred = preferred_source("sample-firm", &choices, Some(true), &mut report).unwrap();
        assert!(preferred == choices[staging].source());
    }

    const GENERIC: &[(&str, &str)] = &[
        (
            "records-subpoena",
            "---\nname: records-subpoena\n---\nScope widely.\n",
        ),
        (
            "email-draft",
            "---\nname: email-draft\n---\nGeneric voice.\n",
        ),
    ];

    #[test]
    fn brand_hosted_firm_requires_a_unique_project_on_the_same_brand() {
        use super::super::surfaces::VisibleProject;
        use views::brand::BrandKey;

        let firm_id = uuid::Uuid::new_v4();
        let make_project = |brand: BrandKey| VisibleProject {
            id: uuid::Uuid::new_v4(),
            code: "sample-project".to_owned(),
            firm_id: Some(firm_id),
            brand: Some(brand.as_str().to_owned()),
            status: None,
        };
        let projects = [make_project(BrandKey::Daybridge)];
        assert_eq!(
            super::branded_project_firm(&projects, "sample-project", BrandKey::Daybridge),
            Some(firm_id)
        );
        assert_eq!(
            super::branded_project_firm(&projects, "sample-project", BrandKey::Neon),
            None
        );
        let duplicate = [
            make_project(BrandKey::Daybridge),
            make_project(BrandKey::Daybridge),
        ];
        assert_eq!(
            super::branded_project_firm(&duplicate, "sample-project", BrandKey::Daybridge),
            None
        );
    }

    #[tokio::test]
    async fn a_brand_host_without_a_session_leaves_its_unnamed_checkouts_unresolved() {
        use views::brand::BrandKey;
        let elsewhere = wiremock::MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&elsewhere.uri()).await;
        let host = format!("https://{}", BrandKey::Daybridge.apex().unwrap());
        let checkout = |code: &str, firm: Option<&str>| Checkout {
            dir: PathBuf::from(code),
            code: code.to_owned(),
            host: Some(host.clone()),
            firm: firm.map(str::to_owned),
        };
        let (named, unnamed) = (checkout("named", Some("firm-a")), checkout("unnamed", None));
        let mut report = Report::default();
        let mut unresolved = BTreeSet::new();
        let mut every_host_read = true;
        let firms = read_brand_hosted_firms(
            &host,
            &[&named],
            &mut report,
            &mut unresolved,
            &mut every_host_read,
        )
        .await;
        assert!(firms.is_empty() && every_host_read && report.missing.is_empty());

        let firms = read_brand_hosted_firms(
            &host,
            &[&named, &unnamed],
            &mut report,
            &mut unresolved,
            &mut every_host_read,
        )
        .await;
        assert!(firms.is_empty());
        assert!(!every_host_read);
        assert_eq!(unresolved, BTreeSet::from(["unnamed".to_owned()]));
        assert!(report.missing[0].contains("could not read Project ownership"));

        let neon = read_brand_hosted_firms(
            &elsewhere.uri(),
            &[&unnamed],
            &mut report,
            &mut unresolved,
            &mut every_host_read,
        )
        .await;
        assert!(neon.is_empty());

        // Signed in, an unnamed checkout takes the Firm of its own Project.
        let firm = uuid::Uuid::from_u128(3);
        crate::projects::test_login::serve(&host, &elsewhere.uri());
        crate::projects::test_login::answer(
            &elsewhere,
            "GET",
            "/app/api/projects",
            200,
            serde_json::json!([{"id": uuid::Uuid::from_u128(4), "code": "unnamed",
                "firm_id": firm, "brand": BrandKey::Daybridge.as_str()}]),
        )
        .await;
        let mut every_host_read = true;
        let firms = read_brand_hosted_firms(
            &host,
            &[&named, &unnamed],
            &mut Report::default(),
            &mut unresolved,
            &mut every_host_read,
        )
        .await;
        assert_eq!(firms, BTreeMap::from([("unnamed".to_owned(), firm)]));
        assert!(every_host_read);

        // Its library is that Firm's, from the same host's listing.
        let rules = "https://forge.example.test/sample/rules.git";
        crate::projects::test_login::answer(
            &elsewhere,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([
                {"slug": "other-firm", "rules_repository_url": null, "repository_url": null},
                {"firm_id": firm, "slug": "sample-firm", "rules_repository_url": rules,
                 "repository_url": null}
            ]),
        )
        .await;
        let mut report = Report::default();
        let (slugs, ..) =
            resolve_host_firms(&host, &[&unnamed], &mut report, &mut every_host_read).await;
        let unnamed = ("unnamed".to_owned(), "sample-firm".to_owned());
        assert_eq!(slugs, BTreeMap::from([unnamed]), "{:?}", report.missing);
    }

    fn project(root: &Path, code: &str, firm: &str) {
        let dir = root.join(code);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("navigator.yaml"),
            format!("project: {code}\nhost: https://example.test\nfirm: {firm}\n"),
        )
        .unwrap();
        std::fs::write(dir.join(".gitignore"), ".claude/skills/\n.claude/rules/\n").unwrap();
    }

    #[test]
    fn workspace_skill_updates_both_checkouts_and_reports_a_project_shadow() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        project(root.path(), "beta-matter", "firm-b");
        let path = root
            .path()
            .join("beta-matter/.agents/skills/case-timeline/SKILL.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "Project review").unwrap();
        let sync = |text| {
            materialize(
                root.path(),
                &[("case-timeline", text)],
                &BTreeMap::new(),
                &BTreeSet::new(),
                false,
            )
            .unwrap()
        };
        let report = sync("First review");
        assert!(report
            .notes
            .iter()
            .any(|note| note.contains("beta-matter: Project skill case-timeline")));
        sync("Revised review");
        let root_link = root.path().join(CLAUDE_SKILLS).join("case-timeline");
        let alpha_link = root
            .path()
            .join("alpha-matter")
            .join(CLAUDE_SKILLS)
            .join("case-timeline");
        let beta_link = root
            .path()
            .join("beta-matter")
            .join(CLAUDE_SKILLS)
            .join("case-timeline");
        assert_eq!(skill_text(&root_link), "Revised review");
        assert_eq!(skill_text(&alpha_link), "Revised review");
        assert!(!beta_link.exists());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "Project review");
        assert!(!root
            .path()
            .join("alpha-matter/.agents/skills/case-timeline")
            .exists());
    }

    #[test]
    fn today_skill_upgrade_preserves_local_workspace_and_project_instructions() {
        let root = tempfile::tempdir().unwrap();
        let workspace_agents = root.path().join("AGENTS.md");
        std::fs::write(&workspace_agents, "Local workspace instructions").unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        let checkout = root.path().join("alpha-matter");
        let project_agents = checkout.join("AGENTS.md");
        std::fs::write(&project_agents, "Local Project instructions").unwrap();
        let local_skill = root.path().join(SKILLS).join("local-review");
        std::fs::create_dir_all(&local_skill).unwrap();
        std::fs::write(local_skill.join("SKILL.md"), "Local review").unwrap();

        let project_firms = firms(&[("alpha-matter", "firm-a")]);
        let selected = BTreeSet::from(["alpha-matter".to_owned()]);
        let sync = |contents, dry_run| {
            materialize_selected(
                root.path(),
                &[("today", contents)],
                &project_firms,
                &BTreeSet::new(),
                dry_run,
                Some(&selected),
            )
            .unwrap()
        };
        let (name, current) = project_scaffold::WORKSPACE_SKILLS
            .iter()
            .find(|(name, _)| *name == "today")
            .unwrap();
        let installed = root.path().join(SKILLS).join(name);
        let root_link = root.path().join(CLAUDE_SKILLS).join(name);
        let checkout_link = checkout.join(CLAUDE_SKILLS).join(name);
        sync("Older brief", false);
        assert!(!sync(current, true).changes.is_empty());
        assert_eq!(skill_text(&installed), "Older brief");

        sync(current, false);
        for path in [installed, root_link, checkout_link] {
            assert_eq!(skill_text(&path), *current);
        }
        assert!(sync(current, false).changes.is_empty());
        assert_eq!(skill_text(&local_skill), "Local review");
        assert_eq!(
            std::fs::read_to_string(workspace_agents).unwrap(),
            "Local workspace instructions"
        );
        assert_eq!(
            std::fs::read_to_string(project_agents).unwrap(),
            "Local Project instructions"
        );
    }

    fn firm_skill(root: &Path, slug: &str, name: &str, body: &str) {
        let dir = root
            .join(FIRM_DIRECTORY)
            .join(slug)
            .join("skills")
            .join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body).unwrap();
    }

    fn firms(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(code, slug)| ((*code).to_string(), (*slug).to_string()))
            .collect()
    }

    fn skill_text(path: &Path) -> String {
        std::fs::read_to_string(path.join("SKILL.md")).unwrap()
    }

    /// A checkout bound to `host` and `firm`, or one naming neither.
    fn hosted(root: &Path, code: &str, binding: Option<(&str, Option<&str>)>) {
        let dir = root.join(code);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = match binding {
            Some((host, Some(firm))) => {
                format!("project:\n  name: {code}\n  host: {host}\n  firm: {firm}\n")
            }
            Some((host, None)) => format!("project:\n  name: {code}\n  host: {host}\n"),
            None => format!("project: {code}\n"),
        };
        std::fs::write(dir.join("navigator.yaml"), manifest).unwrap();
        std::fs::write(dir.join(".gitignore"), ".claude/skills/\n.claude/rules/\n").unwrap();
    }

    /// A checkout whose ignore rules Git cannot read gets no connector, and the sync stops before it links skills.
    #[test]
    fn a_checkout_git_cannot_read_stops_the_links() {
        let root = tempfile::tempdir().unwrap();
        hosted(root.path(), "matter", None);
        let dir = root.path().join("matter");
        super::super::lifecycle::git_text(&dir, &["init", "-q"]).unwrap();
        let firms = BTreeMap::from([("matter".to_owned(), "sample-firm".to_owned())]);
        let hosts = BTreeMap::from([("matter".to_owned(), "https://site.example.test")]);
        let none = BTreeSet::new();
        let all = checkouts(root.path());
        let _broken = super::super::test_git::break_command(&["check-ignore"]);
        assert!(link_projects(root.path(), &all, &firms, &hosts, &none, false, None).is_err());
        assert!(!dir.join(".codex").exists());
        assert!(!root.path().join(CLAUDE_SKILLS).exists());
    }

    #[tokio::test]
    async fn sync_names_what_each_firm_or_host_is_missing_and_a_dry_run_writes_nothing() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([])).await;
        let host = server.uri();
        let libraries = serde_json::json!([
            {"slug": "sample-firm", "repository_url": "https://forge.example.test/sample-firm/library"},
            {"slug": "bare-firm", "repository_url": null},
            {"slug": "invalid slug", "repository_url": null},
        ]);
        answer(&server, "GET", "/app/api/firm-libraries", 200, libraries).await;
        let root = tempfile::tempdir().unwrap();
        let here = host.as_str();
        hosted(root.path(), "alpha", Some((here, Some("sample-firm"))));
        hosted(root.path(), "beta", Some((here, Some("unlisted-firm"))));
        hosted(root.path(), "gamma", Some((here, None)));
        hosted(root.path(), "delta", Some((here, Some("bare-firm"))));
        hosted(root.path(), "epsilon", Some((here, Some("invalid slug"))));
        hosted(root.path(), "eta", None);
        let elsewhere = ("signed-out.example.test", Some("sample-firm"));
        hosted(root.path(), "zeta", Some(elsewhere));

        let report = sync(root.path(), &host, true).await.unwrap();
        report.print(true);
        for expected in [
            "could not read https://signed-out.example.test: ".to_string(),
            format!(
                "beta: you are not a member of Firm `unlisted-firm` on {host}; a Firm admin \
                 or the deployment's Owner must add you on the site (there is no \
                 self-serve join), then run `navigator sync` again"
            ),
            format!("gamma: navigator.yaml names no `firm` and {host} lists 3 Firms for you"),
            format!("eta: navigator.yaml names no `firm` and {host} lists 3 Firms for you"),
            "Firm `bare-firm` has no Firm Library repository on its host".to_string(),
            "Firm slug `invalid slug` is not a valid folder name".to_string(),
        ] {
            assert!(
                report
                    .missing
                    .iter()
                    .any(|line| line.starts_with(&expected)),
                "missing `{expected}` in {:?}",
                report.missing
            );
        }
        assert!(!report.changes.is_empty());
        assert!(!root.path().join("AGENTS.md").exists());
        assert!(!root.path().join(FIRM_DIRECTORY).exists());
    }

    #[tokio::test]
    async fn firm_library_release_holds_without_a_library_even_with_bound_rules() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([])).await;
        let host = server.uri();
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([{
                "slug": "sample-firm",
                "repository_url": null,
                "rules_repository_url": "https://forge.example.test/sample-firm/rules.git"
            }]),
        )
        .await;
        let root = tempfile::tempdir().unwrap();
        hosted(root.path(), "sample", Some((&host, Some("sample-firm"))));
        let selected = BTreeSet::from(["sample".to_owned()]);
        let preview = sync_selected(root.path(), &host, true, Some(&selected))
            .await
            .unwrap();
        assert_eq!(preview.missing.len(), 1, "{:?}", preview.missing);
        assert!(preview.missing[0].contains("no Firm Library repository is recorded"));
        assert!(preview.missing[0].contains("navigator site firm library"));

        let live = sync_selected(root.path(), &host, false, Some(&selected))
            .await
            .unwrap();
        assert_eq!(live.missing, preview.missing);
        assert!(!root.path().join(FIRM_DIRECTORY).exists());
        assert!(!root.path().join(FIRM_LIBRARY_DIRECTORY).exists());
    }

    #[tokio::test]
    async fn firm_library_release_checks_a_shared_rules_repository_and_clears_the_hold() {
        use crate::projects::forge_forgejo::ForgejoForge;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let origin = server.uri();
        let url = format!("{origin}/sample-firm/library.git");
        let firm = FirmLibrary {
            firm_id: None,
            slug: "sample-firm".into(),
            repository_url: Some(url.clone()),
            rules_repository_url: RulesBinding::Configured(url.clone()),
        };
        let firms = BTreeMap::from([(firm.slug.clone(), firm.source())]);
        let forge = |bound: &str| {
            assert_eq!(bound, url);
            ForgejoForge::new(&origin, "sample-firm/library", "fixture-only".into())
        };
        let repository = "/api/v1/repos/sample-firm/library";
        {
            let _missing = Mock::given(method("GET"))
                .and(path(repository))
                .and(header("authorization", "Bearer fixture-only"))
                .respond_with(ResponseTemplate::new(404))
                .expect(1)
                .mount_as_scoped(&server)
                .await;
            let holds = firm_library_release_holds(&firms, forge).await;
            assert_eq!(holds.len(), 1);
            assert!(holds[0].contains("absent or hidden"), "{holds:?}");
        }
        Mock::given(method("GET"))
            .and(path(repository))
            .and(header("authorization", "Bearer fixture-only"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"empty": false})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{repository}/branches/main")))
            .and(header("authorization", "Bearer fixture-only"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "name": "main", "commit": {"id": "0".repeat(40)}
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert!(firm_library_release_holds(&firms, forge).await.is_empty());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn bound_rules_repositories_refresh_independently_and_keep_local_edits() {
        use crate::projects::lifecycle::git_text;
        use crate::projects::test_login::{jj_stand_in, site};
        use wiremock::matchers::{method, path};

        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::bound_rules_repositories_refresh_independently_and_keep_local_edits"
        )) {
            return;
        }
        let (server, _login) = site(serde_json::json!([])).await;
        let _jj = jj_stand_in();
        let temp = tempfile::tempdir().unwrap();
        let publish = |slug: &str, body: &str| {
            let bare = temp.path().join(format!("{slug}.git"));
            let seed = temp.path().join(slug);
            let skill = seed.join("skills/intake/SKILL.md");
            if !seed.exists() {
                std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
                git_text(
                    temp.path(),
                    &["init", "--quiet", "--bare", bare.to_str().unwrap()],
                )
                .unwrap();
                git_text(&seed, &["init", "--quiet", "--initial-branch=main"]).unwrap();
            }
            std::fs::write(&skill, body).unwrap();
            git_text(&seed, &["add", "--all"]).unwrap();
            let commit = [
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--no-gpg-sign",
                "--quiet",
                "-m",
                "Rules",
            ];
            git_text(&seed, &commit).unwrap();
            git_text(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]).unwrap();
            bare
        };
        let url = "https://forge.example.test/renamed-alpha/team-rules.git";
        let second_url = "https://forge.example.test/renamed-beta/team-rules.git";
        let library_url = "https://forge.example.test/renamed-alpha/library.git";
        for (idx, slug, body, url) in [
            (0, "alpha", "First.\n", url),
            (1, "beta", "Beta.\n", second_url),
            (2, "alpha-library", "Library.\n", library_url),
        ] {
            let bare = publish(slug, body);
            std::env::set_var(
                format!("GIT_CONFIG_KEY_{idx}"),
                format!("url.{}.insteadOf", bare.display()),
            );
            std::env::set_var(format!("GIT_CONFIG_VALUE_{idx}"), url);
        }
        std::env::set_var("GIT_CONFIG_COUNT", "3");
        let host = server.uri();
        let root = temp.path().join("checkouts");
        let firm_id = uuid::Uuid::now_v7().to_string();
        hosted(&root, "alpha", Some((&host, Some(&firm_id))));
        hosted(&root, "beta", Some((&host, Some(&firm_id))));
        hosted(&root, "second", Some((&host, Some("second-firm"))));
        hosted(&root, "other", Some((&host, Some("other-firm"))));
        let library = root.join(FIRM_DIRECTORY).join("sample-firm");
        let linked = root.join("alpha").join(CLAUDE_SKILLS).join("intake");
        {
            let listed = serde_json::json!([
                {"firm_id": firm_id, "slug": "sample-firm", "rules_repository_url": url,
                 "repository_url": library_url},
                {"slug":"second-firm", "rules_repository_url":second_url, "repository_url":null}
            ]);
            let _libraries = wiremock::Mock::given(method("GET"))
                .and(path("/app/api/firm-libraries"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(listed))
                .mount_as_scoped(&server)
                .await;
            let report = sync(&root, &host, false).await.unwrap();
            assert_eq!(report.missing.len(), 1, "{:?}", report.missing);
            assert!(report.missing[0].contains("other-firm"));
            assert!(!root
                .join("other")
                .join(CLAUDE_SKILLS)
                .join("intake")
                .exists());
            assert!(skill_text(&linked).ends_with("First.\n"));
            assert_eq!(
                skill_text(
                    &root
                        .join(FIRM_LIBRARY_DIRECTORY)
                        .join("sample-firm/skills/intake")
                ),
                "Library.\n"
            );
            assert_eq!(
                skill_text(&root.join("second").join(CLAUDE_SKILLS).join("intake")),
                "Beta.\n"
            );
            assert_eq!(
                skill_text(&root.join("beta").join(CLAUDE_SKILLS).join("intake")),
                skill_text(&linked)
            );
            let workspace_link = root.join(CLAUDE_SKILLS).join("sample-firm-intake");
            std::fs::remove_file(&workspace_link).unwrap();
            let preview = sync(&root, &host, true).await.unwrap();
            assert!(preview
                .changes
                .iter()
                .any(|line| line.contains("sample-firm-intake")));
            assert!(!preview
                .changes
                .iter()
                .any(|line| line.starts_with("remove .firm/")));
            assert!(!workspace_link.exists());

            std::fs::remove_dir_all(root.join("other")).unwrap();
            publish("alpha", "Second.\n");
            sync(&root, &host, false).await.unwrap();
            assert!(skill_text(&linked).ends_with("Second.\n"));
            assert_eq!(skill_text(&workspace_link), skill_text(&linked));
            assert_eq!(
                skill_text(&root.join("second").join(CLAUDE_SKILLS).join("intake")),
                "Beta.\n"
            );

            std::fs::write(library.join(".jj/diff"), "M skills/intake/SKILL.md\n").unwrap();
            let report = sync(&root, &host, false).await.unwrap();
            assert_eq!(
                report.missing,
                vec![format!(
                    "Firm `sample-firm` rules repository {url}: has local edits; land them through a \
                     reviewed change, then sync again"
                )]
            );
        }

        std::fs::remove_dir_all(root.join("beta")).unwrap();
        std::fs::remove_dir_all(root.join("second")).unwrap();
        std::fs::write(root.join("alpha/navigator.yaml"), "project: alpha\n").unwrap();
        // The session lists a different Firm, without a rules repository.
        let none = serde_json::json!([{"slug": "unrelated-firm", "rules_repository_url": null}]);
        crate::projects::test_login::answer(&server, "GET", "/app/api/firm-libraries", 200, none)
            .await;
        let kept = sync(&root, &host, false).await.unwrap();
        assert!(kept.notes.iter().any(|note| note.contains("left in place")));
        assert!(library.is_dir());
        assert!(!linked.exists());
        std::fs::remove_file(library.join(".jj/diff")).unwrap();
        let planned = sync(&root, &host, true).await.unwrap();
        let removal = format!("remove {FIRM_DIRECTORY}/sample-firm: no checkout uses this Firm");
        assert!(planned.changes.contains(&removal), "{:?}", planned.changes);
        assert!(library.is_dir());
        let removed = sync(&root, &host, false).await.unwrap();
        assert!(removed.changes.contains(&removal));
        assert!(!library.exists());
        // A library folder that cannot be removed is named, not skipped.
        let firms = library.parent().unwrap();
        std::fs::create_dir_all(firms.join("former-firm/.jj")).unwrap();
        let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
        std::fs::set_permissions(firms, mode(0o555)).unwrap();
        let kept = sync(&root, &host, false).await.unwrap();
        std::fs::set_permissions(firms, mode(0o755)).unwrap();
        let unremoved = format!("remove {FIRM_DIRECTORY}/former-firm: ");
        assert!(
            kept.missing.iter().any(|line| line.starts_with(&unremoved)),
            "{:?} {:?}",
            kept.missing,
            kept.notes
        );
        for variable in [
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
            "GIT_CONFIG_KEY_1",
            "GIT_CONFIG_VALUE_1",
            "GIT_CONFIG_KEY_2",
            "GIT_CONFIG_VALUE_2",
        ] {
            std::env::remove_var(variable);
        }
    }

    #[tokio::test]
    async fn the_sole_firm_backs_an_unnamed_checkout_and_an_unreachable_library_is_reported() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([])).await;
        let host = server.uri();
        let libraries =
            serde_json::json!([{"slug": "sample-firm", "repository_url": "/srv/git/library"}]);
        answer(&server, "GET", "/app/api/firm-libraries", 200, libraries).await;
        let root = tempfile::tempdir().unwrap();
        hosted(root.path(), "alpha", None);
        let stale = root.path().join(FIRM_DIRECTORY).join("former-firm");
        std::fs::create_dir_all(&stale).unwrap();

        let report = sync(root.path(), &host, false).await.unwrap();
        report.print(false);
        assert_eq!(
            report.missing,
            vec!["Firm `sample-firm` library /srv/git/library: unsupported repository transport"]
        );
        assert!(report.notes.contains(&format!(
            "{FIRM_DIRECTORY}/former-firm backs no checkout but has local edits; left in place"
        )));
        assert!(stale.is_dir());
        assert!(root.path().join("AGENTS.md").is_file());
    }

    #[test]
    fn an_empty_root_gets_agents_skills_and_relative_claude_links() {
        let root = tempfile::tempdir().unwrap();
        let catalog = project_scaffold::WORKSPACE_SKILLS;
        let report = materialize(
            root.path(),
            catalog,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("AGENTS.md")).unwrap(),
            WORKSPACE_AGENTS
        );
        let link = root.path().join(CLAUDE_SKILLS).join("push-changes");
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("../../.agents/skills/push-changes")
        );
        assert_eq!(
            skill_text(&link),
            skill_text(&root.path().join(SKILLS).join("push-changes"))
        );
        assert!(report.missing.is_empty(), "{:?}", report.missing);
        let again = materialize(
            root.path(),
            catalog,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert!(again.changes.is_empty(), "{:?}", again.changes);

        // The court-filing skill carries its court files, reachable through the
        // root link; a drifted one is restored and a retired one removed.
        let courts = root.path().join(CLAUDE_SKILLS).join("court-filing/courts");
        let clark = courts.join("clark-county-nv-efiling.md");
        let canonical = std::fs::read_to_string(&clark).unwrap();
        assert!(canonical.starts_with("---\nname: clark-county-nv-efiling\n"));
        std::fs::write(&clark, "drifted\n").unwrap();
        std::fs::write(courts.join("retired-county-nv-filing.md"), "old\n").unwrap();
        let repaired = materialize(
            root.path(),
            catalog,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert_eq!(
            repaired.changes,
            [format!("update {SKILLS}/court-filing: 2 supporting files")]
        );
        assert_eq!(std::fs::read_to_string(&clark).unwrap(), canonical);
        assert!(!courts.join("retired-county-nv-filing.md").exists());
    }

    #[test]
    fn a_symlinked_claude_directory_keeps_its_links_untouched() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), root.path().join(".claude")).unwrap();
        let report = materialize(
            root.path(),
            project_scaffold::WORKSPACE_SKILLS,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert!(
            report
                .notes
                .iter()
                .any(|note| note.contains("resolves through a symlink")),
            "{:?}",
            report.notes
        );
        assert!(std::fs::read_dir(elsewhere.path())
            .unwrap()
            .next()
            .is_none());
        report.print_moves(true);
    }

    #[test]
    fn a_drifted_owned_skill_is_restored_a_stale_one_removed_and_a_local_one_kept() {
        let root = tempfile::tempdir().unwrap();
        materialize(
            root.path(),
            GENERIC,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        let skills = root.path().join(SKILLS);
        std::fs::write(skills.join("records-subpoena/SKILL.md"), "edited").unwrap();
        std::fs::create_dir_all(skills.join("my-notes")).unwrap();
        std::fs::write(skills.join("my-notes/SKILL.md"), "mine").unwrap();

        let dry = materialize(
            root.path(),
            &GENERIC[..1],
            &BTreeMap::new(),
            &BTreeSet::new(),
            true,
        )
        .unwrap();
        assert!(dry
            .changes
            .contains(&format!("restore {SKILLS}/records-subpoena")));
        assert!(dry
            .changes
            .contains(&format!("remove stale {SKILLS}/email-draft")));
        assert_eq!(
            std::fs::read_to_string(skills.join("records-subpoena/SKILL.md")).unwrap(),
            "edited"
        );

        materialize(
            root.path(),
            &GENERIC[..1],
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert_eq!(skill_text(&skills.join("records-subpoena")), GENERIC[0].1);
        assert!(!skills.join("email-draft").exists());
        assert!(
            std::fs::symlink_metadata(root.path().join(CLAUDE_SKILLS).join("email-draft")).is_err()
        );
        assert_eq!(
            std::fs::read_to_string(skills.join("my-notes/SKILL.md")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn a_hand_written_agents_file_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "Firm rules\n").unwrap();
        let report = materialize(
            root.path(),
            GENERIC,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("AGENTS.md")).unwrap(),
            "Firm rules\n"
        );
        assert!(report
            .notes
            .iter()
            .any(|note| note.contains("hand-written")));
    }

    #[test]
    fn a_firm_override_is_scoped_to_its_projects_and_its_single_firm_workspace() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        project(root.path(), "beta-matter", "firm-b");
        firm_skill(root.path(), "firm-a", "email-draft", "A voice\n");
        firm_skill(root.path(), "firm-a", "certified-mail", "A vendor\n");
        firm_skill(root.path(), "firm-b", "certified-mail", "B vendor\n");
        let report = materialize(
            root.path(),
            GENERIC,
            &firms(&[("alpha-matter", "firm-a"), ("beta-matter", "firm-b")]),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert!(report.missing.is_empty(), "{:?}", report.missing);

        let alpha = root.path().join("alpha-matter").join(CLAUDE_SKILLS);
        assert_eq!(skill_text(&alpha.join("email-draft")), "A voice\n");
        assert_eq!(
            skill_text(&root.path().join(SKILLS).join("firm-a/email-draft")),
            "A voice\n"
        );
        assert_eq!(skill_text(&alpha.join("certified-mail")), "A vendor\n");
        assert_eq!(skill_text(&alpha.join("records-subpoena")), GENERIC[0].1);
        let beta = root.path().join("beta-matter").join(CLAUDE_SKILLS);
        assert_eq!(skill_text(&beta.join("certified-mail")), "B vendor\n");
        assert_eq!(skill_text(&beta.join("email-draft")), GENERIC[1].1);
        assert!(report.notes.iter().any(|note| note.contains(&format!(
            "skill email-draft overrides Navigator {}",
            crate::display_version()
        ))));
        assert_eq!(
            skill_text(&root.path().join(CLAUDE_SKILLS).join("email-draft")),
            GENERIC[1].1
        );

        let namespaced = root
            .path()
            .join(SKILLS)
            .join("firm-b")
            .join("certified-mail");
        assert_eq!(skill_text(&namespaced), "B vendor\n");
        assert_eq!(
            skill_text(
                &root
                    .path()
                    .join(CLAUDE_SKILLS)
                    .join("firm-a-certified-mail")
            ),
            "A vendor\n"
        );
        assert!(!root
            .path()
            .join(CLAUDE_SKILLS)
            .join("certified-mail")
            .exists());
    }

    #[test]
    fn a_workspace_alias_requires_all_checkouts_to_resolve_to_one_firm() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        firm_skill(root.path(), "firm-a", "email-draft", "A voice\n");
        firm_skill(root.path(), "firm-a", "legal-council", "A bench\n");
        let scope = firms(&[("alpha-matter", "firm-a")]);
        let report = materialize(root.path(), GENERIC, &scope, &BTreeSet::new(), false).unwrap();
        assert!(report
            .notes
            .iter()
            .any(|note| note.starts_with("workspace: Firm")));
        let active = root.path().join(CLAUDE_SKILLS).join("email-draft");
        assert_eq!(skill_text(&active), "A voice\n");
        let firm_only = root.path().join(CLAUDE_SKILLS).join("legal-council");
        assert_eq!(skill_text(&firm_only), "A bench\n");
        assert_eq!(
            skill_text(&root.path().join(CLAUDE_SKILLS).join("firm-a-legal-council")),
            "A bench\n"
        );
        assert_eq!(
            skill_text(&root.path().join(SKILLS).join("email-draft")),
            GENERIC[1].1
        );

        project(root.path(), "unknown-matter", "unknown-firm");
        materialize(
            root.path(),
            GENERIC,
            &scope,
            &BTreeSet::from(["unknown-matter".to_string()]),
            false,
        )
        .unwrap();
        assert_eq!(skill_text(&active), GENERIC[1].1);
        assert_eq!(
            skill_text(
                &root
                    .path()
                    .join("alpha-matter")
                    .join(CLAUDE_SKILLS)
                    .join("email-draft")
            ),
            "A voice\n"
        );
    }

    #[test]
    fn a_removed_firm_library_takes_its_namespace_and_links_with_it() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        firm_skill(root.path(), "firm-a", "certified-mail", "A vendor\n");
        let scope = firms(&[("alpha-matter", "firm-a")]);
        materialize(root.path(), GENERIC, &scope, &BTreeSet::new(), false).unwrap();
        std::fs::remove_dir_all(root.path().join(FIRM_DIRECTORY).join("firm-a")).unwrap();
        materialize(root.path(), GENERIC, &scope, &BTreeSet::new(), false).unwrap();
        assert!(!root.path().join(SKILLS).join("firm-a").exists());
        let alpha = root.path().join("alpha-matter").join(CLAUDE_SKILLS);
        assert!(std::fs::symlink_metadata(alpha.join("certified-mail")).is_err());
        assert!(std::fs::symlink_metadata(
            root.path()
                .join(CLAUDE_SKILLS)
                .join("firm-a-certified-mail")
        )
        .is_err());
    }

    /// A person's own link or folder under the workspace's Claude skills
    /// keeps its name, and a dry run names a relink without making it.
    #[test]
    fn a_local_link_or_folder_shadows_a_synced_skill_and_a_dry_run_leaves_a_relink_undone() {
        let root = tempfile::tempdir().unwrap();
        let claude = root.path().join(CLAUDE_SKILLS);
        let (linked, folder) = (claude.join(GENERIC[0].0), claude.join(GENERIC[1].0));
        std::fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink("/elsewhere", &linked).unwrap();
        let sync = |dry_run| {
            materialize(
                root.path(),
                GENERIC,
                &BTreeMap::new(),
                &BTreeSet::new(),
                dry_run,
            )
            .unwrap()
        };
        let notes = sync(false).notes.join("\n");
        assert!(
            notes.contains("records-subpoena is a local link"),
            "{notes}"
        );
        assert!(notes.contains("email-draft is a local skill"), "{notes}");
        assert_eq!(
            std::fs::read_link(&linked).unwrap(),
            Path::new("/elsewhere")
        );
        assert!(folder.is_dir() && !folder.is_symlink());

        std::fs::remove_file(&linked).unwrap();
        let drifted = format!("{ROOT_LINK}{}", GENERIC[1].0);
        std::os::unix::fs::symlink(&drifted, &linked).unwrap();
        let dry = sync(true);
        let relink = format!("relink {CLAUDE_SKILLS}/{}", GENERIC[0].0);
        assert!(dry.changes.contains(&relink), "{:?}", dry.changes);
        assert_eq!(std::fs::read_link(&linked).unwrap(), Path::new(&drifted));
    }

    /// A name that passes between the release layer and a Firm namespace
    /// keeps only the files of the layer that owns it now.
    #[test]
    fn a_name_passing_between_a_release_skill_and_a_firm_namespace_changes_hands() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "sample");
        firm_skill(root.path(), "sample", "certified-mail", "A vendor\n");
        let release: &[(&str, &str)] = &[("sample", "---\nname: sample\n---\nRelease.\n")];
        let (unscoped, scope) = (BTreeMap::new(), firms(&[("alpha-matter", "sample")]));
        let namespace = root.path().join(SKILLS).join("sample");
        let sync = |catalog, scope| {
            materialize(root.path(), catalog, scope, &BTreeSet::new(), false).unwrap()
        };
        sync(release, &unscoped);
        assert_eq!(skill_text(&namespace), release[0].1);

        std::fs::remove_file(namespace.join("SKILL.md")).unwrap();
        let gone = materialize(root.path(), &[], &scope, &BTreeSet::new(), true).unwrap();
        let removed = format!("remove stale {SKILLS}/sample/SKILL.md");
        assert!(!gone.changes.contains(&removed), "{:?}", gone.changes);
        sync(release, &unscoped);

        let to_firm = sync(&[], &scope);
        let removed = format!("remove stale {SKILLS}/sample/SKILL.md");
        assert!(to_firm.changes.contains(&removed), "{:?}", to_firm.changes);
        assert!(!namespace.join("SKILL.md").exists());
        assert!(namespace.join("certified-mail").is_symlink());

        let to_release = sync(release, &unscoped);
        let unlinked = format!("unlink {SKILLS}/sample/certified-mail");
        assert!(
            to_release.changes.contains(&unlinked),
            "{:?}",
            to_release.changes
        );
        assert_eq!(skill_text(&namespace), release[0].1);
        assert!(std::fs::symlink_metadata(namespace.join("certified-mail")).is_err());
    }

    #[test]
    fn firm_rules_cannot_resolve_through_links_into_another_firm() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        firm_skill(root.path(), "firm-b", "intake", "Firm B intake\n");
        let firms_dir = root.path().join(FIRM_DIRECTORY);
        std::fs::write(firms_dir.join("firm-b/AGENTS.md"), "Firm B rules\n").unwrap();
        let alpha = firms_dir.join("firm-a");
        std::fs::create_dir(&alpha).unwrap();
        symlink("../firm-b/skills", alpha.join("skills")).unwrap();
        symlink("../firm-b/AGENTS.md", alpha.join("AGENTS.md")).unwrap();

        materialize(
            root.path(),
            GENERIC,
            &firms(&[("alpha-matter", "firm-a")]),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        let project = root.path().join("alpha-matter");
        assert!(!project.join(CLAUDE_SKILLS).join("intake").exists());
        assert!(!project.join(CLAUDE_RULES).join("AGENTS.md").exists());
    }

    #[test]
    fn a_firm_skill_naming_a_project_code_or_lacking_skill_md_is_not_linked() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        firm_skill(
            root.path(),
            "firm-a",
            "leaky",
            "See alpha-matter for the facts.\n",
        );
        std::fs::create_dir_all(root.path().join(FIRM_DIRECTORY).join("firm-a/skills/empty"))
            .unwrap();
        let report = materialize(
            root.path(),
            GENERIC,
            &firms(&[("alpha-matter", "firm-a")]),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        let alpha = root.path().join("alpha-matter").join(CLAUDE_SKILLS);
        assert!(std::fs::symlink_metadata(alpha.join("leaky")).is_err());
        assert!(report
            .missing
            .iter()
            .any(|m| m.contains("names Project `alpha-matter`")));
        assert!(report
            .missing
            .iter()
            .any(|m| m.contains("empty has no SKILL.md")));
    }

    #[test]
    fn a_checkout_without_the_ignore_line_is_reported_not_written() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        std::fs::write(root.path().join("alpha-matter/.gitignore"), "/documents/\n").unwrap();
        let report = materialize(
            root.path(),
            GENERIC,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert!(!root
            .path()
            .join("alpha-matter")
            .join(CLAUDE_SKILLS)
            .exists());
        assert!(report
            .missing
            .iter()
            .any(|m| m.contains("lacks `.claude/skills/`")));
    }

    /// LAW-551: two Firms, each with distinct skills and rules, and two
    /// checkouts pointing at different Firms — each checkout resolves exactly
    /// its own Firm's skills and rules, and none of the other Firm's.
    #[test]
    fn each_checkout_loads_only_its_own_firms_rules_and_skills() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        project(root.path(), "beta-matter", "firm-b");
        firm_skill(root.path(), "firm-a", "intake", "A intake\n");
        firm_skill(root.path(), "firm-b", "intake", "B intake\n");
        for (slug, voice) in [("firm-a", "A rules\n"), ("firm-b", "B rules\n")] {
            let dir = root.path().join(FIRM_DIRECTORY).join(slug);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("AGENTS.md"), voice).unwrap();
        }
        let report = materialize(
            root.path(),
            GENERIC,
            &firms(&[("alpha-matter", "firm-a"), ("beta-matter", "firm-b")]),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert!(report.missing.is_empty(), "{:?}", report.missing);

        let rules = |code: &str, slug: &str| {
            let link = root.path().join(code).join(CLAUDE_RULES).join("AGENTS.md");
            assert_eq!(
                std::fs::read_link(&link).unwrap(),
                Path::new(&format!("{FIRM_RULES_LINK}{slug}/AGENTS.md"))
            );
            std::fs::read_to_string(link).unwrap()
        };
        assert_eq!(rules("alpha-matter", "firm-a"), "A rules\n");
        assert_eq!(rules("beta-matter", "firm-b"), "B rules\n");
        let alpha = root.path().join("alpha-matter").join(CLAUDE_SKILLS);
        assert_eq!(skill_text(&alpha.join("intake")), "A intake\n");
        let beta = root.path().join("beta-matter").join(CLAUDE_SKILLS);
        assert_eq!(skill_text(&beta.join("intake")), "B intake\n");

        // The links are idempotent: a second pass writes nothing.
        let again = materialize(
            root.path(),
            GENERIC,
            &firms(&[("alpha-matter", "firm-a"), ("beta-matter", "firm-b")]),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert!(again.changes.is_empty(), "{:?}", again.changes);
    }

    #[test]
    fn codex_instructions_follow_the_firm_without_replacing_the_project_contract() {
        let root = tempfile::tempdir().unwrap();
        for (code, firm) in [("alpha-matter", "firm-a"), ("beta-matter", "firm-b")] {
            project(root.path(), code, firm);
            let checkout = root.path().join(code);
            assert!(
                super::super::lifecycle::git(&checkout, &["init", "--quiet"])
                    .unwrap()
                    .status
                    .success()
            );
            std::fs::write(
                checkout.join(".gitignore"),
                project_scaffold::ROOT_GITIGNORE,
            )
            .unwrap();
            std::fs::write(checkout.join("AGENTS.md"), "Canonical project contract\n").unwrap();
            let library = root.path().join(FIRM_DIRECTORY).join(firm);
            std::fs::create_dir_all(&library).unwrap();
            std::fs::write(
                library.join("AGENTS.md"),
                format!("Synthetic rules for {firm}\n"),
            )
            .unwrap();
        }
        let sync = |pairs: &[(&str, &str)], dry_run| {
            materialize(
                root.path(),
                GENERIC,
                &firms(pairs),
                &BTreeSet::new(),
                dry_run,
            )
            .unwrap()
        };
        let alpha = root.path().join("alpha-matter").join(CODEX_OVERRIDE);
        let beta = root.path().join("beta-matter").join(CODEX_OVERRIDE);
        let pairs = [("alpha-matter", "firm-a"), ("beta-matter", "firm-b")];
        assert!(sync(&pairs, true).missing.is_empty());
        assert!(!alpha.exists());
        assert!(sync(&pairs, false).missing.is_empty());
        let a = std::fs::read_to_string(&alpha).unwrap();
        let b = std::fs::read_to_string(&beta).unwrap();
        assert_eq!(codex_override_firm(&a), Some("firm-a"));
        assert_eq!(codex_override_firm(&b), Some("firm-b"));
        assert!(
            a.contains("Canonical project contract") && a.contains("Synthetic rules for firm-a")
        );
        assert!(!a.contains("firm-b"));
        assert!(!b.contains("firm-a"));
        assert!(sync(&pairs, false).changes.is_empty());

        assert!(sync(&[("alpha-matter", "firm-b")], false)
            .missing
            .is_empty());
        let a = std::fs::read_to_string(&alpha).unwrap();
        assert_eq!(codex_override_firm(&a), Some("firm-b"));
        assert!(!a.contains("firm-a"));
        assert!(!beta.exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("alpha-matter/AGENTS.md")).unwrap(),
            "Canonical project contract\n"
        );
        std::fs::write(&alpha, "Local instructions\n").unwrap();
        assert_eq!(sync(&pairs, false).missing.len(), 1);
        assert_eq!(
            std::fs::read_to_string(alpha).unwrap(),
            "Local instructions\n"
        );
    }

    /// LAW-550: a checkout whose Firm cannot be resolved this pass keeps the
    /// Firm skill and rules links it already has. Without preservation the
    /// same pass unlinks them.
    #[test]
    fn a_checkout_whose_firm_cannot_be_resolved_keeps_its_firm_links() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "firm-a");
        let skills = root.path().join("alpha-matter").join(CLAUDE_SKILLS);
        std::fs::create_dir_all(&skills).unwrap();
        symlink(
            "../../../.agents/skills/firm-a/certified-mail",
            skills.join("certified-mail"),
        )
        .unwrap();
        let rules = root.path().join("alpha-matter").join(CLAUDE_RULES);
        std::fs::create_dir_all(&rules).unwrap();
        symlink("../../../.firm/firm-a/AGENTS.md", rules.join("AGENTS.md")).unwrap();

        let kept = materialize(
            root.path(),
            GENERIC,
            &BTreeMap::new(),
            &BTreeSet::from(["alpha-matter".to_string()]),
            false,
        )
        .unwrap();
        assert!(std::fs::symlink_metadata(skills.join("certified-mail")).is_ok());
        assert_eq!(
            std::fs::read_link(rules.join("AGENTS.md")).unwrap(),
            Path::new("../../../.firm/firm-a/AGENTS.md")
        );
        assert!(
            !kept
                .changes
                .iter()
                .any(|change| change.contains("unlink") || change.contains("remove")),
            "{:?}",
            kept.changes
        );

        let unkept = materialize(
            root.path(),
            GENERIC,
            &BTreeMap::new(),
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        assert!(unkept
            .changes
            .iter()
            .any(|change| change.contains("unlink")));
        assert!(std::fs::symlink_metadata(skills.join("certified-mail")).is_err());
        assert!(std::fs::symlink_metadata(rules.join("AGENTS.md")).is_err());
    }

    /// A checkout bound to `host` naming Firm `sample-firm`, seeded with the
    /// sync-written links a resolved pass leaves behind plus its checked-out
    /// library directory.
    fn refused_checkout(
        host: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        tempfile::TempDir,
    ) {
        let root = tempfile::tempdir().unwrap();
        hosted(root.path(), "alpha", Some((host, Some("sample-firm"))));
        let skills = root.path().join("alpha").join(CLAUDE_SKILLS);
        std::fs::create_dir_all(&skills).unwrap();
        symlink(
            "../../../.agents/skills/sample-firm/intake",
            skills.join("intake"),
        )
        .unwrap();
        let rules = root.path().join("alpha").join(CLAUDE_RULES);
        std::fs::create_dir_all(&rules).unwrap();
        symlink(
            "../../../.firm/sample-firm/AGENTS.md",
            rules.join("AGENTS.md"),
        )
        .unwrap();
        let library = root.path().join(FIRM_DIRECTORY).join("sample-firm");
        std::fs::create_dir_all(&library).unwrap();
        (skills, rules, library, root)
    }

    /// LAW-550: an empty Firm listing reads as a session problem, not as the
    /// plain non-member refusal, and the checkout keeps its existing Firm
    /// links and its checked-out library.
    #[tokio::test]
    async fn an_empty_listing_points_at_the_session_and_keeps_the_links_and_library() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([])).await;
        let host = server.uri();
        let (skills, _rules, library, root) = refused_checkout(&host);
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([]),
        )
        .await;
        let report = sync(root.path(), &host, false).await.unwrap();
        assert!(
            report
                .missing
                .iter()
                .any(|line| line.contains("lists no Firms for your session")
                    && line.contains("site login")),
            "{:?}",
            report.missing
        );
        assert!(!report
            .missing
            .iter()
            .any(|line| line.contains("you are not a member of Firm `sample-firm`")));
        assert!(std::fs::symlink_metadata(skills.join("intake")).is_ok());
        assert!(library.is_dir());
    }

    /// LAW-550: a listing that legitimately omits the checkout's Firm is
    /// refused with the fix named — an Owner/admin must add the caller, since
    /// there is no self-serve join — and neither the links nor the library
    /// are removed.
    #[tokio::test]
    async fn an_omitted_firm_is_refused_with_the_fix_and_keeps_its_links_and_library() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([])).await;
        let host = server.uri();
        let (skills, rules, library, root) = refused_checkout(&host);
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([{"slug": "other-firm", "repository_url": null}]),
        )
        .await;
        let report = sync(root.path(), &host, false).await.unwrap();
        assert!(
            report.missing.iter().any(|line| line
                .contains("you are not a member of Firm `sample-firm`")
                && line.contains("no self-serve join")),
            "{:?}",
            report.missing
        );
        assert!(std::fs::symlink_metadata(skills.join("intake")).is_ok());
        assert!(std::fs::symlink_metadata(rules.join("AGENTS.md")).is_ok());
        assert!(library.is_dir());
    }

    #[tokio::test]
    async fn an_unlisted_firm_id_keeps_the_clone_and_removes_unavailable_rules_links() {
        use crate::projects::test_login::{answer, jj_stand_in, site};
        let (server, _login) = site(serde_json::json!([])).await;
        let _jj = jj_stand_in();
        let host = server.uri();
        let (skills, rules, library, root) = refused_checkout(&host);
        let firm_id = uuid::Uuid::now_v7().to_string();
        hosted(root.path(), "alpha", Some((&host, Some(&firm_id))));
        hosted(root.path(), "beta", Some((&host, Some(&firm_id))));
        std::fs::create_dir(library.join(".jj")).unwrap();
        firm_skill(
            root.path(),
            "sample-firm",
            "intake",
            "Synthetic supplemental skill\n",
        );
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([
                {"slug": "other-firm", "repository_url": null, "rules_repository_url": null}
            ]),
        )
        .await;
        let preview = sync(root.path(), &host, true).await.unwrap();
        assert!(!preview
            .changes
            .iter()
            .any(|line| line.starts_with("remove .firm/")));
        sync(root.path(), &host, false).await.unwrap();
        assert!(std::fs::symlink_metadata(skills.join("intake")).is_err());
        assert!(std::fs::symlink_metadata(rules.join("AGENTS.md")).is_err());
        assert!(!root.path().join(SKILLS).join("sample-firm").exists());
        assert!(library.is_dir());
    }

    /// Each path a pass cannot write stops it with an error, whatever layer the
    /// path belongs to.
    #[test]
    fn a_pass_stops_at_the_first_path_it_cannot_write() {
        let prepared = |blocked: &str| {
            let root = tempfile::tempdir().unwrap();
            project(root.path(), "alpha-matter", "sample");
            firm_skill(root.path(), "sample", "certified-mail", "A vendor\n");
            std::fs::write(root.path().join(".firm/sample/AGENTS.md"), "# Rules\n").unwrap();
            let path = root.path().join(blocked);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "a file where a folder belongs\n").unwrap();
            root
        };
        let scope = firms(&[("alpha-matter", "sample")]);
        for blocked in [
            ".agents/skills/sample",
            CLAUDE_SKILLS,
            "alpha-matter/.claude/skills",
            "alpha-matter/.claude/rules",
        ] {
            let root = prepared(blocked);
            let run =
                |dry_run| materialize(root.path(), GENERIC, &scope, &BTreeSet::new(), dry_run);
            assert!(run(true).is_ok(), "{blocked}");
            assert!(run(false).is_err(), "{blocked}");
            assert!(root.path().join(blocked).is_file(), "{blocked}");
        }

        let owned = |root: &Path, listing: &str| {
            std::fs::create_dir_all(root.join(SKILLS)).unwrap();
            std::fs::write(root.join(SKILLS).join(OWNED_FILE), listing).unwrap();
        };
        let root = prepared(".agents/skills/retired");
        owned(root.path(), "unlabelled\nskill:retired\nfirm:absent\n");
        let run = |root: &Path| materialize(root, GENERIC, &scope, &BTreeSet::new(), false);
        let error = run(root.path()).unwrap_err();
        assert!(error.to_string().starts_with("remove "), "{error:#}");

        let root = prepared("unrelated.txt");
        let (name, _) = GENERIC[0];
        owned(root.path(), &format!("skill:{name}\n"));
        std::fs::create_dir_all(root.path().join(SKILLS).join(name).join("SKILL.md")).unwrap();
        let error = run(root.path()).unwrap_err();
        assert!(error.to_string().starts_with("write "), "{error:#}");

        // A Firm-prefixed alias can exceed what the filesystem allows for a name.
        let root = prepared("unrelated.txt");
        firm_skill(root.path(), "sample", &"a".repeat(252), "Long\n");
        let error = run(root.path()).unwrap_err();
        assert!(error.to_string().starts_with("link "), "{error:#}");
    }

    /// A release asks each Firm Library with the grant Git has cached for it.
    #[tokio::test]
    async fn a_release_reads_each_library_with_the_cached_forge_grant() {
        use crate::projects::{test_forge, test_login};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_release_reads_each_library_with_the_cached_forge_grant"
        )) {
            return;
        }
        let (server, _login) = test_login::site(serde_json::json!([])).await;
        let host = server.uri();
        let forge = test_forge::TestForge::start("sample-firm/library").await;
        forge.cache_credential();
        test_login::answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([{
                "slug": "sample-firm", "repository_url": forge.remote(), "rules_repository_url": null
            }]),
        )
        .await;
        let root = tempfile::tempdir().unwrap();
        hosted(root.path(), "sample", Some((&host, Some("sample-firm"))));
        let selected = BTreeSet::from(["sample".to_owned()]);
        let report = sync_selected(root.path(), &host, true, Some(&selected))
            .await
            .unwrap();
        assert!(
            !report
                .missing
                .iter()
                .any(|missing| missing.contains("no Firm Library repository")),
            "{:?}",
            report.missing
        );
        let asked = forge.server.received_requests().await.unwrap();
        assert!(asked
            .iter()
            .all(|request| request.headers.contains_key("authorization")));
        assert!(!asked.is_empty());
        let mut moved = Report::default();
        moved.moves.push("move sample".to_owned());
        moved.print_moves(true);
        assert_eq!(moved.moves, ["move sample"]);
    }

    /// A skill folder that is hidden or whose `SKILL.md` is not a file is not
    /// linked, and a link that resolves nowhere is reported.
    #[test]
    fn unusable_skills_and_dangling_links_are_reported() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "sample");
        firm_skill(root.path(), "sample", "certified-mail", "A vendor\n");
        let skills = root.path().join(".firm/sample/skills");
        std::fs::create_dir_all(skills.join(".cache")).unwrap();
        std::fs::create_dir_all(skills.join("broken/SKILL.md")).unwrap();
        let elsewhere = root.path().join("elsewhere/deeper/still");
        std::fs::create_dir_all(&elsewhere).unwrap();
        symlink(&elsewhere, root.path().join("alpha-matter/.claude")).unwrap();
        let scope = firms(&[("alpha-matter", "sample")]);
        let report = materialize(root.path(), GENERIC, &scope, &BTreeSet::new(), false).unwrap();
        let missing = report.missing.join("\n");
        assert!(
            missing.contains(".firm/sample/skills/broken has no SKILL.md"),
            "{missing}"
        );
        assert!(
            missing.contains("certified-mail does not resolve to SKILL.md"),
            "{missing}"
        );
        assert!(!missing.contains(".cache"), "{missing}");
        assert_eq!(firm_rules_path(root.path(), "Not A Slug"), None);
    }

    /// A dry run counts every stale file a pass would remove and removes none.
    #[test]
    fn a_dry_run_names_stale_files_without_removing_them() {
        let root = tempfile::tempdir().unwrap();
        project(root.path(), "alpha-matter", "sample");
        firm_skill(root.path(), "sample", "certified-mail", "A vendor\n");
        let release = project_scaffold::WORKSPACE_SKILLS;
        let (name, extra) = release
            .iter()
            .find_map(|(name, _)| {
                let files = project_scaffold::workspace_skills::supporting_files(name);
                files
                    .first()
                    .map(|(path, _)| (*name, Path::new(path).with_file_name("stale.txt")))
            })
            .unwrap();
        let catalog: Vec<_> = release
            .iter()
            .filter(|(skill, _)| *skill == name)
            .copied()
            .collect();
        let passing = [("sample", "---\nname: sample\n---\nRelease.\n"), catalog[0]];
        let (unscoped, scope) = (BTreeMap::new(), firms(&[("alpha-matter", "sample")]));
        let none = BTreeSet::new();
        materialize(root.path(), &passing, &unscoped, &none, false).unwrap();
        let stale = root.path().join(SKILLS).join(name).join(extra);
        std::fs::write(&stale, "left over\n").unwrap();
        let preview = materialize(root.path(), &catalog, &scope, &none, true).unwrap();
        let changes = preview.changes.join("\n");
        assert!(
            changes.contains(&format!("remove stale {SKILLS}/sample/SKILL.md")),
            "{changes}"
        );
        assert!(
            changes.contains(&format!("update {SKILLS}/{name}: 1 supporting files")),
            "{changes}"
        );
        assert!(stale.is_file());
        materialize(root.path(), &catalog, &scope, &none, false).unwrap();
        assert!(!stale.exists());
    }

    /// A release refreshes only the checkouts it names, and leaves one whose
    /// ignore rules arrive with the bump for that bump.
    #[test]
    fn a_release_pass_touches_only_its_selected_checkouts() {
        let root = tempfile::tempdir().unwrap();
        for code in ["alpha-matter", "beta-matter"] {
            project(root.path(), code, "sample");
            let dir = root.path().join(code);
            super::super::lifecycle::git_text(&dir, &["init", "-q"]).unwrap();
            std::fs::write(dir.join(".gitignore"), "").unwrap();
            // A folder of the checkout's own is not one of sync's links.
            std::fs::create_dir_all(dir.join(CLAUDE_SKILLS).join("local")).unwrap();
        }
        let selected = BTreeSet::from(["alpha-matter".to_owned()]);
        let none = BTreeMap::new();
        let report = materialize_selected(
            root.path(),
            GENERIC,
            &none,
            &selected,
            false,
            Some(&selected),
        )
        .unwrap();
        assert_eq!(report.pending.len(), 1, "{report:?}");
        assert!(
            report.pending[0].starts_with("alpha-matter: "),
            "{report:?}"
        );
        let all = checkouts(root.path());
        let hosts = selected_checkouts_by_host(&all, "https://example.test", Some(&selected));
        assert_eq!(hosts["https://example.test"].len(), 1);
        // A checkout whose host was not read this pass gets no connector.
        let scope = firms(&[("alpha-matter", "sample")]);
        let mut report = Report::default();
        sync_firm_connectors(&all, &scope, &BTreeMap::new(), false, false, &mut report).unwrap();
        assert!(
            report.changes.is_empty() && report.missing.is_empty(),
            "{report:?}"
        );
    }

    /// Bindings that disagree are listed as each host states them; two hosts of
    /// the preferred environment that agree settle it.
    #[test]
    fn conflicting_bindings_are_listed_as_each_host_states_them() {
        let row = |rules: RulesBinding| FirmLibrary {
            firm_id: None,
            slug: "sample".into(),
            repository_url: None,
            rules_repository_url: rules,
        };
        let rules =
            || RulesBinding::Configured("https://forge.example.test/sample/rules.git".into());
        let choices = BTreeMap::from([
            (
                "https://a.example.test".to_owned(),
                row(RulesBinding::Missing),
            ),
            (
                "https://b.example.test".to_owned(),
                row(RulesBinding::Unconfigured),
            ),
            ("https://c.example.test".to_owned(), row(rules())),
        ]);
        let mut report = Report::default();
        assert!(preferred_source("sample", &choices, Some(false), &mut report).is_none());
        assert!(report.missing[0].contains("(absent)"), "{report:?}");
        assert!(
            report.missing[0].contains("rules_repository_url=(unconfigured)"),
            "{report:?}"
        );
    }

    /// A Library the release cannot verify holds it, naming the Firm and why.
    #[tokio::test]
    async fn each_library_a_release_cannot_verify_holds_it() {
        let source = |library_url: Option<&str>, url: Option<&str>| FirmRulesSource {
            id: None,
            url: url.map(str::to_owned),
            library: false,
            library_url: library_url.map(str::to_owned),
        };
        let refused = "https://forge.example.test/refused/library.git";
        let firms = BTreeMap::from([
            ("Not A Slug".to_owned(), source(Some(refused), None)),
            ("refused".to_owned(), source(Some(refused), None)),
            ("unbound".to_owned(), source(None, Some(refused))),
            ("unconfigured".to_owned(), source(None, None)),
            (
                "unreachable".to_owned(),
                source(Some("http://127.0.0.1:1/a/library.git"), None),
            ),
        ]);
        let holds = firm_library_release_holds(&firms, |url| {
            anyhow::ensure!(url != refused, "no session for this forge");
            super::super::forge_forgejo::ForgejoForge::new(
                "http://127.0.0.1:1",
                "a/library",
                "t".into(),
            )
        })
        .await;
        assert_eq!(holds.len(), 3, "{holds:?}");
        assert!(holds[0].contains("no session for this forge"), "{holds:?}");
        assert!(
            holds[1].contains("no Firm Library repository is recorded"),
            "{holds:?}"
        );
    }

    /// A host that fails its Firm listing leaves its checkouts as they were.
    #[tokio::test]
    async fn a_failing_host_leaves_every_checkout_on_it_unresolved() {
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        let root = tempfile::tempdir().unwrap();
        hosted(
            root.path(),
            "alpha",
            Some(("http://127.0.0.1:1", Some("sample"))),
        );
        let all = checkouts(root.path());
        let members: Vec<_> = all.iter().collect();
        let mut report = Report::default();
        let mut every_host_read = true;
        let (firms, libraries, unresolved) = resolve_host_firms(
            "http://127.0.0.1:1",
            &members,
            &mut report,
            &mut every_host_read,
        )
        .await;
        assert!(firms.is_empty() && libraries.is_empty() && !every_host_read);
        assert_eq!(
            unresolved,
            BTreeSet::from(["alpha".to_owned()]),
            "{report:?}"
        );

        // A connector file that is not text is an error, not an empty config.
        let config = root.path().join("alpha/.codex/config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, b"\xff").unwrap();
        let alpha = root.path().join("alpha");
        assert!(
            sync_firm_connector(&alpha, "https://a.example.test", false, false, &mut report)
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_blocked_workspace_and_a_bracketed_host_are_named_for_sign_in() {
        use crate::projects::workspace_sessions::check;
        let dir = tempfile::tempdir().unwrap();
        let _login = crate::projects::test_login::signed_in("https://site.example.test").await;
        let error = check(dir.path(), Some("http://[::1]:9"), true)
            .await
            .unwrap_err();
        let hint = "navigator site login --host 'http://[::1]:9'";
        assert!(error.to_string().contains(hint), "{error}");
        let file = dir.path().join("file");
        std::fs::write(&file, b"a file").unwrap();
        assert!(check(&dir.path().join("absent"), None, true).await.is_ok());
        assert!(check(&file, None, true).await.is_err());
        assert!(check(&file.join("below"), None, true).await.is_err());
    }
}
