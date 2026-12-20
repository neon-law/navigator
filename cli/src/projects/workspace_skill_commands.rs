//! Inventory and reviewed promotion of workspace-local Agent Skills.

mod review;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTime;

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use clap::{Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::workspace_skills::{read_owned, Report, CLAUDE_SKILLS, FIRM_DIRECTORY, SKILLS};

const LEDGER: &str = ".navigator-moves.json";
const MARKER: &str = "navigator: skill move";

#[derive(Subcommand)]
pub(crate) enum SkillCommand {
    /// List installed Agent Skills and report overlaps between layers.
    List {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        /// Keep skills whose `metadata:` holds KEY=VALUE, case-insensitively;
        /// repeat to require several (`--metadata vendor=tyler`).
        #[arg(long = "metadata", value_name = "KEY=VALUE", value_parser = parse_filter)]
        filters: Vec<(String, String)>,
        /// Shorthand for `--metadata vendor=<VENDOR>`.
        #[arg(long)]
        vendor: Option<String>,
        /// Shorthand for `--metadata county=<COUNTY>`.
        #[arg(long)]
        county: Option<String>,
        /// Shorthand for `--metadata jurisdiction=<CODE>`.
        #[arg(long)]
        jurisdiction: Option<String>,
        /// Shorthand for `--metadata efiling-system=<SYSTEM>`.
        #[arg(long)]
        efiling_system: Option<String>,
    },
    /// Submit a workspace-local Agent Skill for review in a managed layer.
    Move {
        name: String,
        #[arg(long, value_enum)]
        to: LayerTarget,
        /// Workspace root (defaults to the configured workspace).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Firm slug when the workspace has more than one Firm Rules Repository.
        #[arg(long)]
        firm: Option<String>,
        /// Navigator site used to resolve private terms for a release move.
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum LayerTarget {
    Firm,
    Release,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Layer {
    Release,
    Firm,
    WorkspaceLocal,
    UserLevel,
}

impl Layer {
    const fn label(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Firm => "firm",
            Self::WorkspaceLocal => "workspace-local",
            Self::UserLevel => "user-level",
        }
    }
}

#[derive(Serialize)]
struct Row {
    name: String,
    layer: Layer,
    source_path: PathBuf,
    description: String,
    /// The frontmatter's `metadata:` map; a court-filing skill's court,
    /// county, vendor, and e-filing system.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    metadata: BTreeMap<String, String>,
    flags: BTreeSet<&'static str>,
    #[serde(skip)]
    digest: Option<String>,
    #[serde(skip)]
    modified: Option<SystemTime>,
}

fn folders(root: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut folders = BTreeMap::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(folders),
        Err(error) => return Err(error).with_context(|| format!("read {}", root.display())),
    };
    for entry in entries {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            if !name.starts_with('.') && entry.path().is_dir() {
                folders.insert(name, entry.path());
            }
        }
    }
    Ok(folders)
}

fn description(contents: &str) -> String {
    #[derive(Deserialize)]
    struct Header {
        description: String,
    }
    rules::frontmatter::extract(contents)
        .and_then(|header| serde_yaml::from_str::<Header>(header).ok())
        .map_or_else(String::new, |header| header.description.trim().into())
}

fn metadata(contents: &str) -> BTreeMap<String, String> {
    rules::frontmatter::extract(contents)
        .and_then(rules::court_filing::metadata)
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn parse_filter(text: &str) -> Result<(String, String), String> {
    let (key, value) = text
        .split_once('=')
        .ok_or_else(|| "expected KEY=VALUE, such as vendor=tyler".to_string())?;
    Ok((key.trim().to_string(), value.trim().to_string()))
}

/// Whether every filter names a `metadata:` key the row holds with that value.
fn matches(row: &Row, filters: &[(String, String)]) -> bool {
    filters.iter().all(|(key, value)| {
        row.metadata
            .get(key)
            .is_some_and(|held| held.eq_ignore_ascii_case(value))
    })
}

fn rows_from(
    dirs: BTreeMap<String, PathBuf>,
    layer: impl Fn(&str) -> Layer,
    rows: &mut Vec<Row>,
) -> Result<()> {
    for (name, dir) in dirs {
        let path = dir.join("SKILL.md");
        let contents = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        rows.push(Row {
            layer: layer(&name),
            name,
            source_path: path,
            description: description(&contents),
            metadata: metadata(&contents),
            flags: BTreeSet::new(),
            digest: Snapshot::read(&dir.canonicalize()?)
                .ok()
                .map(|snapshot| snapshot.digest()),
            modified: fs::metadata(dir.join("SKILL.md"))
                .and_then(|m| m.modified())
                .ok(),
        });
        // A court file is listed by its own name so `--vendor` and friends find it.
        let Some(layer_name) = rows.last().map(|row| row.layer) else {
            continue;
        };
        for entry in fs::read_dir(dir.join("courts")).into_iter().flatten() {
            let path = entry?.path();
            let (Some(stem), Ok(contents)) = (
                path.file_stem().and_then(|stem| stem.to_str()),
                fs::read_to_string(&path),
            ) else {
                continue;
            };
            rows.push(Row {
                name: stem.into(),
                layer: layer_name,
                description: description(&contents),
                metadata: metadata(&contents),
                flags: BTreeSet::new(),
                digest: None,
                modified: None,
                source_path: path,
            });
        }
    }
    Ok(())
}

fn inventory(root: &Path, home: &Path) -> Result<Vec<Row>> {
    let skills = root.join(SKILLS);
    let owned = read_owned(&skills);
    let mut rows = Vec::new();
    rows_from(
        folders(&skills)?,
        |name| {
            if owned.contains(&format!("skill:{name}")) {
                Layer::Release
            } else {
                Layer::WorkspaceLocal
            }
        },
        &mut rows,
    )?;
    for firm in folders(&root.join(FIRM_DIRECTORY))?.into_values() {
        rows_from(folders(&firm.join("skills"))?, |_| Layer::Firm, &mut rows)?;
    }
    rows_from(
        folders(&home.join(CLAUDE_SKILLS))?,
        |_| Layer::UserLevel,
        &mut rows,
    )?;
    // A local collision can prevent sync from installing the embedded copy.
    for (name, contents) in project_scaffold::WORKSPACE_SKILLS {
        if rows.iter().any(|row| row.name == *name)
            && !rows
                .iter()
                .any(|row| row.name == *name && row.layer == Layer::Release)
        {
            rows.push(Row {
                name: (*name).into(),
                layer: Layer::Release,
                source_path: PathBuf::from(format!("embedded:{SKILLS}/{name}/SKILL.md")),
                description: description(contents),
                metadata: metadata(contents),
                flags: BTreeSet::from(["embedded"]),
                digest: Some(Snapshot::single(contents).digest()),
                modified: None,
            });
        }
    }
    rows.sort_by(|a, b| {
        (&a.name, a.layer, &a.source_path).cmp(&(&b.name, b.layer, &b.source_path))
    });
    let mut start = 0;
    while start < rows.len() {
        let count = rows[start..].partition_point(|row| row.name == rows[start].name);
        flag_overlaps(&mut rows[start..start + count]);
        start += count;
    }
    Ok(rows)
}

fn flag_overlaps(rows: &mut [Row]) {
    let release = rows.iter().any(|row| row.layer == Layer::Release);
    let firm = rows.iter().any(|row| row.layer == Layer::Firm);
    let workspace_modified = rows
        .iter()
        .filter(|row| row.layer != Layer::UserLevel)
        .filter_map(|row| row.modified)
        .max();
    let mut counts = BTreeMap::new();
    for digest in rows.iter().filter_map(|row| row.digest.as_ref()) {
        *counts.entry(digest.clone()).or_insert(0) += 1;
    }
    for row in rows {
        if row
            .digest
            .as_ref()
            .and_then(|digest| counts.get(digest))
            .is_some_and(|count| *count > 1)
        {
            row.flags.insert("identical-duplicate");
        }
        match row.layer {
            Layer::WorkspaceLocal if release || firm => {
                row.flags.insert("shadows-managed");
            }
            Layer::Firm if release => {
                row.flags.insert("release-wins");
            }
            Layer::UserLevel
                if row
                    .modified
                    .zip(workspace_modified)
                    .is_some_and(|(user, workspace)| user < workspace) =>
            {
                row.flags.insert("older-than-workspace");
            }
            _ => {}
        }
    }
}

pub(crate) async fn run(action: SkillCommand) -> ExitCode {
    let result = match action {
        SkillCommand::List {
            dir,
            json,
            mut filters,
            vendor,
            county,
            jurisdiction,
            efiling_system,
        } => {
            for (key, value) in [
                ("vendor", vendor),
                ("county", county),
                ("jurisdiction", jurisdiction),
                ("efiling-system", efiling_system),
            ] {
                filters.extend(value.map(|value| (key.to_string(), value)));
            }
            list(dir.as_deref(), json, &filters)
        }
        SkillCommand::Move {
            name,
            to,
            dir,
            firm,
            host,
            dry_run,
        } => {
            review::move_skill(
                &name,
                to,
                dir.as_deref(),
                firm.as_deref(),
                host.as_deref(),
                dry_run,
            )
            .await
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator skill: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn workspace(dir: Option<&Path>) -> Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    let configured = std::env::var_os(super::workspace_root::WORKSPACE_ROOT_ENV)
        .is_some_and(|value| !value.is_empty());
    let detected = (!configured && cwd.join(SKILLS).is_dir()).then_some(cwd.as_path());
    super::workspace_root::selected(dir.or(detected))
}

fn list(dir: Option<&Path>, json: bool, filters: &[(String, String)]) -> Result<()> {
    let root = workspace(dir)?;
    let home = std::env::home_dir().context("cannot locate user-level Agent Skills")?;
    let mut rows = inventory(&root, &home)?;
    rows.retain(|row| matches(row, filters));
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        println!("NAME\tLAYER\tSOURCE\tDESCRIPTION\tFLAGS\tMETADATA");
        for row in rows {
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}",
                row.name,
                row.layer.label(),
                row.source_path.display(),
                row.description
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                row.flags.into_iter().collect::<Vec<_>>().join(", "),
                row.metadata
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    Ok(())
}

#[derive(Clone)]
struct SkillFile {
    bytes: Vec<u8>,
    executable: bool,
}

struct Snapshot(BTreeMap<PathBuf, SkillFile>);

impl Snapshot {
    fn single(markdown: &str) -> Self {
        Self(BTreeMap::from([(
            PathBuf::from("SKILL.md"),
            SkillFile {
                bytes: markdown.as_bytes().into(),
                executable: false,
            },
        )]))
    }

    fn read(root: &Path) -> Result<Self> {
        ensure!(
            fs::symlink_metadata(root)?.is_dir(),
            "skill directory must be a real directory"
        );
        let mut files = BTreeMap::new();
        for item in walkdir::WalkDir::new(root).min_depth(1) {
            let item = item?;
            let path = item.path();
            ensure!(
                item.file_type().is_file() || item.file_type().is_dir(),
                "skill contains a link or special file at {}",
                path.strip_prefix(root)?.display()
            );
            if item.file_type().is_file() {
                let relative = path.strip_prefix(root)?;
                ensure!(
                    relative.to_str().is_some(),
                    "skill file paths must be UTF-8"
                );
                ensure!(
                    !relative
                        .iter()
                        .any(|part| part.eq_ignore_ascii_case(".git")),
                    "skill contains Git metadata"
                );
                files.insert(
                    relative.to_owned(),
                    SkillFile {
                        bytes: fs::read(path)?,
                        executable: fs::metadata(path)?.permissions().mode() & 0o111 != 0,
                    },
                );
            }
        }
        let snapshot = Self(files);
        snapshot.markdown()?;
        Ok(snapshot)
    }

    fn markdown(&self) -> Result<&str> {
        let file = self
            .0
            .get(Path::new("SKILL.md"))
            .context("skill has no SKILL.md")?;
        std::str::from_utf8(&file.bytes).context("SKILL.md must be UTF-8")
    }

    fn digest(&self) -> String {
        let mut digest = Sha256::new();
        for (path, file) in &self.0 {
            let path = path.as_os_str().as_encoded_bytes();
            digest.update(path.len().to_be_bytes());
            digest.update(path);
            digest.update([u8::from(file.executable)]);
            digest.update(file.bytes.len().to_be_bytes());
            digest.update(&file.bytes);
        }
        URL_SAFE_NO_PAD.encode(digest.finalize())
    }

    fn write_to(&self, root: &Path) -> Result<()> {
        for (path, file) in &self.0 {
            let dest = root.join(path);
            fs::create_dir_all(dest.parent().context("skill file has no parent")?)?;
            fs::write(&dest, &file.bytes)?;
            if file.executable {
                fs::set_permissions(dest, fs::Permissions::from_mode(0o755))?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Destination {
    Firm(String),
    Release,
}

impl Destination {
    fn label(&self) -> String {
        match self {
            Self::Firm(slug) => format!("Firm {slug}"),
            Self::Release => "release".into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Pending {
    name: String,
    destination: Destination,
    id: Uuid,
    source_digest: String,
    reviewed_digest: String,
    review_url: Option<String>,
}

impl Pending {
    fn marker(&self) -> String {
        format!("<!-- {MARKER} {} -->", self.id)
    }

    fn installed(&self, snapshot: &Snapshot) -> bool {
        // A later edit carries forward the marker from the reviewed revision.
        self.review_url.is_some()
            && (snapshot.digest() == self.reviewed_digest
                || snapshot
                    .markdown()
                    .is_ok_and(|text| text.lines().any(|line| line == self.marker())))
    }
}

#[derive(Default)]
pub(super) struct Ledger(BTreeMap<String, Pending>);

impl Ledger {
    pub(super) fn load(root: &Path) -> Result<Self> {
        let path = root.join(SKILLS).join(LEDGER);
        let content = match fs::read(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error).context("read the pending skill moves"),
        };
        let entries: BTreeMap<String, Pending> =
            serde_json::from_slice(&content).context("read the pending skill moves")?;
        for (name, item) in &entries {
            ensure!(
                name == &item.name && model::workspace::is_valid_slug(name),
                "invalid name in the skill move ledger"
            );
            if let Destination::Firm(slug) = &item.destination {
                ensure!(
                    model::workspace::is_valid_slug(slug),
                    "invalid Firm in the skill move ledger"
                );
            }
        }
        Ok(Self(entries))
    }

    fn save(&self, root: &Path) -> Result<()> {
        let dir = root.join(SKILLS);
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        serde_json::to_writer_pretty(&mut file, &self.0)?;
        writeln!(file)?;
        file.as_file().sync_all()?;
        file.persist(dir.join(LEDGER))
            .context("save pending skill moves")?;
        Ok(())
    }

    fn lock(root: &Path) -> Result<File> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join(SKILLS).join(".navigator-moves.lock"))?;
        file.try_lock()
            .context("another skill move or sync is in progress")?;
        Ok(file)
    }

    pub(super) fn lock_for_sync(root: &Path, dry_run: bool) -> Result<Option<File>> {
        if dry_run || !root.join(SKILLS).join(LEDGER).exists() {
            return Ok(None);
        }
        Self::lock(root).map(Some)
    }

    pub(super) fn install_release(
        &self,
        root: &Path,
        name: &str,
        contents: &str,
        former_firm_namespace: bool,
        dry_run: bool,
        report: &mut Report,
    ) -> Result<bool> {
        let dir = root.join(SKILLS).join(name);
        let document = dir.join("SKILL.md");
        if former_firm_namespace
            && fs::symlink_metadata(&document)
                .is_err_and(|error| error.kind() == ErrorKind::NotFound)
            && fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir())
        {
            return Ok(true);
        }
        if fs::symlink_metadata(&dir).is_err_and(|error| error.kind() == ErrorKind::NotFound) {
            return Ok(true);
        }
        let desired = Snapshot::single(contents);
        if let Some(item) = self
            .0
            .get(name)
            .filter(|item| item.destination == Destination::Release && item.installed(&desired))
        {
            if Snapshot::read(&dir).is_ok_and(|source| {
                let digest = source.digest();
                source.0.len() == 1 && (digest == item.source_digest || digest == desired.digest())
            }) {
                // Both layers use this path. Replace the single file atomically after
                // staging and reading the release bytes, then record release ownership.
                if !dry_run && fs::read_to_string(&document)? != contents {
                    let mut staged = tempfile::NamedTempFile::new_in(&dir)?;
                    staged.write_all(contents.as_bytes())?;
                    staged.as_file().sync_all()?;
                    ensure!(
                        fs::read_to_string(staged.path())? == contents,
                        "verify staged release skill"
                    );
                    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o644))?;
                    staged.persist(&document)?;
                }
                return Ok(true);
            }
        }
        report.notes.push(format!(
            "workspace-local {name} shadows the release skill; kept the local directory"
        ));
        Ok(false)
    }

    pub(super) fn keep_local_links(
        root: &Path,
        links: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        for (name, dir) in folders(&root.join(SKILLS))? {
            if !dir.join("SKILL.md").is_file() {
                continue;
            }
            let expected = PathBuf::from(SKILLS).join(&name);
            if let Some(target) = local_link(root, &name, &expected) {
                links
                    .entry(name)
                    .or_insert_with(|| target.to_string_lossy().into_owned());
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        root: &Path,
        owned: &BTreeSet<String>,
        catalog: &[(&str, &str)],
        dry_run: bool,
        report: &mut Report,
    ) -> Result<()> {
        let mut finished = Vec::new();
        for (name, item) in &self.0 {
            if finish_one(root, item, owned, catalog, dry_run, report)? {
                finished.push(name.clone());
            }
        }
        if !dry_run && !finished.is_empty() {
            self.0.retain(|name, _| !finished.contains(name));
            self.save(root)?;
        }
        Ok(())
    }
}

fn local_link(root: &Path, name: &str, local: &Path) -> Option<PathBuf> {
    if ![".claude", CLAUDE_SKILLS]
        .into_iter()
        .all(|path| fs::symlink_metadata(root.join(path)).is_ok_and(|metadata| metadata.is_dir()))
    {
        return None;
    }
    let target = fs::read_link(root.join(CLAUDE_SKILLS).join(name)).ok()?;
    (target == Path::new("../..").join(local) || target == root.join(local)).then_some(target)
}

fn finish_one(
    root: &Path,
    item: &Pending,
    owned: &BTreeSet<String>,
    catalog: &[(&str, &str)],
    dry_run: bool,
    report: &mut Report,
) -> Result<bool> {
    let name = &item.name;
    if let Some(home) = std::env::home_dir() {
        let user = home.join(CLAUDE_SKILLS).join(name);
        if user.join("SKILL.md").is_file() {
            report.moves.push(format!(
                "keep user-level copy of {name} at {}",
                user.display()
            ));
        }
    }
    let relative = PathBuf::from(SKILLS).join(name);
    let local = root.join(&relative);
    if ![".agents", SKILLS]
        .into_iter()
        .all(|path| fs::symlink_metadata(root.join(path)).is_ok_and(|metadata| metadata.is_dir()))
    {
        return Ok(false);
    }
    let installed = match &item.destination {
        Destination::Release if owned.contains(&format!("skill:{name}")) => local.clone(),
        Destination::Firm(slug) if owned.contains(&format!("firm:{slug}")) => {
            let source = root
                .join(FIRM_DIRECTORY)
                .join(slug)
                .join("skills")
                .join(name);
            let link = root.join(SKILLS).join(slug).join(name);
            if fs::read_link(&link).ok()
                != Some(
                    PathBuf::from("../../..")
                        .join(FIRM_DIRECTORY)
                        .join(slug)
                        .join("skills")
                        .join(name),
                )
            {
                return Ok(false);
            }
            source
        }
        _ => return Ok(false),
    };
    if !Snapshot::read(&installed).is_ok_and(|content| item.installed(&content)) {
        return Ok(false);
    }
    if installed == local {
        report.moves.push(format!(
            "complete move of {name} to release; use the installed release skill"
        ));
        return Ok(true);
    }
    // The checkout can acquire a release skill with this name while the Firm review is open.
    if catalog.iter().any(|(release, _)| *release == name) {
        report.moves.push(format!(
            "release skill {name} takes precedence over the Firm skill; move still pending"
        ));
        return Ok(false);
    }
    match Snapshot::read(&local) {
        Ok(source) if source.digest() == item.source_digest => {
            if !dry_run {
                fs::remove_dir_all(&local)?;
            }
            report.moves.push(format!(
                "remove workspace-local {name}; installed in {}",
                item.destination.label()
            ));
        }
        Err(_)
            if fs::symlink_metadata(&local)
                .is_err_and(|error| error.kind() == ErrorKind::NotFound) => {}
        _ => {
            report.moves.push(format!(
                "keep workspace-local {name} because it changed after review was opened"
            ));
            return Ok(false);
        }
    }
    if local_link(root, name, &relative).is_some() {
        if !dry_run {
            fs::remove_file(root.join(CLAUDE_SKILLS).join(name))?;
        }
        report
            .moves
            .push(format!("unlink workspace-local {CLAUDE_SKILLS}/{name}"));
    }
    Ok(true)
}
