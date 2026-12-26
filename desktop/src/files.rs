//! Read-only access to one local workspace.

use std::collections::BTreeMap;
use std::ffi::{CStr, OsStr};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags};

use crate::markdown::Markdown;

const PREVIEW_LIMIT: u64 = 256 * 1024;
const PDF_SIGNATURE: &[u8] = b"%PDF-";
const MEDIA_HEADER_LIMIT: u64 = 1024;
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn includes_file_path(path: &Path, directory: bool) -> bool {
    if path
        .components()
        .any(|part| matches!(part, Component::Normal(name) if !visible_name(name.as_bytes())))
    {
        return false;
    }
    let mut parts = path.components();
    let (Some(Component::Normal(_)), Some(Component::Normal(section))) =
        (parts.next(), parts.next())
    else {
        return false;
    };
    let child = parts.next();
    match section.to_str() {
        Some("README.md") => !directory && child.is_none(),
        Some("documents") => {
            child != Some(Component::Normal(OsStr::new("mail"))) && (directory || child.is_some())
        }
        Some("drafts") => directory || child.is_some(),
        // The tree leaves mail out; a link can open an attachment filed from it.
        Some("mail") => {
            !directory
                && child.is_some()
                && !path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("eml"))
        }
        _ => false,
    }
}

/// Where sync keeps each Firm's rules repository and separate Firm Library.
const FIRM_FOLDERS: [(&str, &str); 2] = [(".firm", "Rules"), (".firm-library", "Library")];

fn includes_library_path(path: &Path, directory: bool) -> bool {
    let mut parts = path.components().map(|part| match part {
        Component::Normal(name) if visible_name(name.as_bytes()) => Some(name),
        _ => None,
    });
    let (Some(Some(folder)), Some(Some(firm))) = (parts.next(), parts.next()) else {
        return false;
    };
    let mut inside = parts.peekable();
    FIRM_FOLDERS.iter().any(|(name, _)| folder == *name)
        && firm_name(firm)
        && (directory || inside.peek().is_some())
        && inside.all(|part| part.is_some())
}

/// Sync clones into a dot folder first, then renames it to the Firm's slug.
fn firm_name(name: &OsStr) -> bool {
    !name.as_bytes().starts_with(b".")
}

fn visible_name(name: &[u8]) -> bool {
    !matches!(name, b"." | b".." | b".git" | b".jj" | b".DS_Store")
}

fn outside_view() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "This path is outside the current view",
    )
}

/// The type the directory listing `reported`, or the file's own when the filesystem reports none.
/// `None` once the file is gone.
fn file_kind(folder: &OwnedFd, name: &CStr, reported: FileType) -> io::Result<Option<FileType>> {
    if reported != FileType::Unknown {
        return Ok(Some(reported));
    }
    match fs::statat(folder, name, fs::AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub directory: bool,
}

/// One Firm's shared files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Firm {
    pub slug: String,
    /// The repository's own files, or a Rules and a Library folder when the Firm keeps two.
    pub entries: Vec<Entry>,
}

/// How the preview shows a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preview {
    Text(String),
    Markdown(Markdown),
    Media(MediaKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Pdf,
    Mp4,
    QuickTime,
    WebM,
}

impl MediaKind {
    fn detect(path: &Path, header: &[u8]) -> Option<Self> {
        if header.starts_with(PDF_SIGNATURE) {
            return Some(Self::Pdf);
        }
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match (extension.as_str(), header.get(4..8)) {
            ("pdf", _)
                if header
                    .windows(PDF_SIGNATURE.len())
                    .any(|part| part == PDF_SIGNATURE) =>
            {
                Some(Self::Pdf)
            }
            ("mp4" | "m4v", Some(b"ftyp" | b"moov" | b"mdat")) => Some(Self::Mp4),
            ("mov", Some(b"ftyp" | b"moov" | b"mdat" | b"wide")) => Some(Self::QuickTime),
            ("webm", _) if header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) => Some(Self::WebM),
            _ => None,
        }
    }

    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Mp4 => "video/mp4",
            Self::QuickTime => "video/quicktime",
            Self::WebM => "video/webm",
        }
    }
}

/// Whether the file previews as Markdown and opens in a Markdown editor.
#[must_use]
pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

fn media_header(file: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MEDIA_HEADER_LIMIT).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// `path` with the `home` folder written as `~`.
#[must_use]
pub fn home_label(path: &Path, home: &Path) -> String {
    path.strip_prefix(home).map_or_else(
        |_| path.display().to_string(),
        |rest| Path::new("~").join(rest).display().to_string(),
    )
}

/// Which files of the folder a [`Workspace`] shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// Each Project's README, documents and drafts.
    Projects,
    /// Each Firm's rules repository and Firm Library.
    Library,
}

impl View {
    fn includes(self, path: &Path, directory: bool) -> bool {
        match self {
            Self::Projects => includes_file_path(path, directory),
            Self::Library => includes_library_path(path, directory),
        }
    }
}

#[derive(Clone)]
pub struct Workspace {
    root: Arc<OwnedFd>,
    path: PathBuf,
    view: View,
}

impl PartialEq for Workspace {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.root, &other.root) && self.view == other.view
    }
}

impl Workspace {
    pub fn open(path: &Path, view: View) -> io::Result<Self> {
        // Strip trailing separators and "." so NOFOLLOW also applies to the root.
        let path: PathBuf = path.components().collect();
        Ok(Self {
            root: Arc::new(fs::open(&path, DIR_FLAGS, Mode::empty())?),
            path,
            view,
        })
    }

    fn directory(&self, path: &Path) -> io::Result<OwnedFd> {
        let start = fs::openat(&*self.root, ".", DIR_FLAGS, Mode::empty())?;
        // Walk from the open root descriptor. NOFOLLOW applies even if a
        // folder is replaced by a symlink after it appeared in the tree.
        path.components().try_fold(start, |parent, part| {
            let Component::Normal(name) = part else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Expected a workspace path",
                ));
            };
            Ok(fs::openat(parent, name, DIR_FLAGS, Mode::empty())?)
        })
    }

    pub fn entries(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let project_root = self.view == View::Projects && path.components().count() <= 1;
        if !project_root && !self.view.includes(path, true) {
            return Err(outside_view());
        }
        let mut entries = self.visible_children(path)?;
        entries.retain(|entry| !entry.directory || self.contains_file(&entry.path));
        Ok(entries)
    }

    /// The Firms with synced files, for [`View::Library`].
    pub fn firms(&self) -> io::Result<Vec<Firm>> {
        let mut firms = BTreeMap::<String, Vec<Entry>>::new();
        for (folder, label) in FIRM_FOLDERS {
            let found = match self.read_entries(Path::new(folder)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                found => found?,
            };
            for entry in found {
                let firm = entry.directory && firm_name(OsStr::new(&entry.name));
                if firm && self.contains_file(&entry.path) {
                    firms.entry(entry.name).or_default().push(Entry {
                        name: label.into(),
                        ..entry
                    });
                }
            }
        }
        firms
            .into_iter()
            .map(|(slug, entries)| {
                let entries = match entries.as_slice() {
                    [only] => self.entries(&only.path)?,
                    _ => entries,
                };
                Ok(Firm { slug, entries })
            })
            .collect()
    }

    fn visible_children(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let mut entries = self.read_entries(path)?;
        entries.retain(|entry| {
            if path.as_os_str().is_empty() {
                entry.directory
            } else {
                self.view.includes(&entry.path, entry.directory)
            }
        });
        Ok(entries)
    }

    fn contains_file(&self, path: &Path) -> bool {
        let mut pending = vec![path.to_owned()];
        while let Some(folder) = pending.pop() {
            match self.visible_children(&folder) {
                Ok(entries) => {
                    for entry in entries {
                        if !entry.directory {
                            return true;
                        }
                        pending.push(entry.path);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return true,
                Err(_) => {}
            }
        }
        false
    }

    fn read_entries(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let folder = self.directory(path)?;
        let mut entries = Vec::new();
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if !visible_name(name.to_bytes()) {
                continue;
            }
            let kind = file_kind(&folder, name, entry.file_type())?;
            if let Some(kind @ (FileType::Directory | FileType::RegularFile)) = kind {
                let file = OsStr::from_bytes(name.to_bytes());
                entries.push(Entry {
                    path: path.join(file),
                    name: file.to_string_lossy().into_owned(),
                    directory: kind == FileType::Directory,
                });
            }
        }
        entries.sort_by(|left, right| {
            right
                .directory
                .cmp(&left.directory)
                .then_with(|| left.path.cmp(&right.path))
        });
        Ok(entries)
    }

    fn file(&self, path: &Path) -> io::Result<File> {
        if !self.view.includes(path, false) {
            return Err(outside_view());
        }
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a file in the workspace",
            ));
        };
        let parent = self.directory(parent)?;
        let file = fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        if FileType::from_raw_mode(fs::fstat(&file)?.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Only regular files can be previewed",
            ));
        }

        Ok(File::from(file))
    }

    pub fn preview(&self, path: &Path) -> io::Result<Preview> {
        let mut file = self.file(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::new(
                error.kind(),
                "This file is not on this Mac. Open Sync, choose Sync now, then Refresh.",
            ),
            _ => error,
        })?;
        let mut bytes = media_header(&mut file)?;
        if let Some(kind) = MediaKind::detect(path, &bytes) {
            return Ok(Preview::Media(kind));
        }
        file.take(PREVIEW_LIMIT + 1 - bytes.len() as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > PREVIEW_LIMIT {
            return Err(invalid_data("This file exceeds the 256 KiB preview limit"));
        }
        if bytes.contains(&0) {
            return Err(invalid_data("This file is not plain text"));
        }
        let source =
            String::from_utf8(bytes).map_err(|_| invalid_data("This file is not UTF-8 text"))?;
        Ok(if is_markdown(path) {
            Preview::Markdown(Markdown::new(path, source))
        } else {
            Preview::Text(source)
        })
    }

    /// Where a Markdown file in this view is on disk, for an editor to open.
    pub fn markdown(&self, path: &Path) -> io::Result<PathBuf> {
        if !is_markdown(path) {
            return Err(invalid_data("This file is not Markdown"));
        }
        self.file(path)?;
        Ok(self.path.join(path))
    }

    /// Open a PDF or video from the Files view, positioned at its start.
    pub fn media(&self, path: &Path) -> io::Result<(File, MediaKind)> {
        let mut file = self.file(path)?;
        let kind = MediaKind::detect(path, &media_header(&mut file)?)
            .ok_or_else(|| invalid_data("This file is not a supported PDF or video"))?;
        file.rewind()?;
        Ok((file, kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn files_only_lists_and_previews_project_documents_drafts_and_readme() {
        let root = tempfile::tempdir().unwrap();
        let sample = root.path().join("sample");
        for folder in [
            "documents/mail",
            "documents/empty/nested",
            "documents/visible/nested",
            "drafts",
            "mail",
            "notes",
            ".git",
        ] {
            fs::create_dir_all(sample.join(folder)).unwrap();
        }
        for (path, body) in [
            ("README.md", "Hello\n"),
            ("documents/outline.md", "An outline"),
            ("documents/visible/nested/example.txt", "A nested file"),
            ("drafts/letter.md", "A draft"),
            ("mail/message.eml", "A saved message"),
            ("mail/attachment.txt", "An attachment"),
            ("documents/mail/older.eml", "An older saved message"),
            ("notes/notes.txt", "A note"),
            ("navigator.yaml", "project: sample"),
        ] {
            fs::write(sample.join(path), body).unwrap();
        }
        fs::create_dir_all(root.path().join("other/drafts/empty")).unwrap();
        fs::create_dir_all(root.path().join("other/documents/mail")).unwrap();
        fs::write(root.path().join("other/documents/mail/message.eml"), "Mail").unwrap();
        fs::write(sample.join("documents/empty/nested/.DS_Store"), "Metadata").unwrap();
        symlink(
            "../../outline.md",
            sample.join("documents/empty/nested/link"),
        )
        .unwrap();
        fs::write(root.path().join("README.md"), "Outside a checkout").unwrap();

        let workspace = Workspace::open(root.path(), View::Projects).unwrap();
        let names = |path| {
            workspace
                .entries(Path::new(path))
                .unwrap()
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(""), ["sample"]);
        assert_eq!(names("sample"), ["documents", "drafts", "README.md"]);
        assert_eq!(names("sample/documents"), ["visible", "outline.md"]);
        assert_eq!(names("sample/documents/visible"), ["nested"]);
        assert_eq!(names("sample/documents/visible/nested"), ["example.txt"]);
        assert_eq!(
            workspace.preview(Path::new("sample/README.md")).unwrap(),
            Preview::Markdown(Markdown {
                body: "Hello\n".into(),
                frontmatter: Vec::new(),
                diagnostics: Vec::new(),
            })
        );

        assert_eq!(
            workspace
                .preview(Path::new("sample/mail/attachment.txt"))
                .unwrap(),
            Preview::Text("An attachment".into())
        );

        for path in [
            "sample/mail/message.eml",
            "sample/documents/mail/older.eml",
            "sample/notes/notes.txt",
            "sample/navigator.yaml",
        ] {
            let path = Path::new(path);
            assert!(workspace.preview(path).is_err(), "{path:?}");
            let visible = workspace
                .entries(path.parent().unwrap())
                .unwrap_or_default();
            assert!(visible.iter().all(|entry| entry.path != path), "{path:?}");
        }
    }

    fn write(root: &Path, path: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "Synthetic\n").unwrap();
    }

    #[test]
    fn the_library_lists_every_file_of_each_firm_once() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(root.path(), View::Library).unwrap();
        assert!(workspace.firms().unwrap().is_empty());
        for path in [
            ".firm/shared-firm/AGENTS.md",
            ".firm/shared-firm/library.yaml",
            ".firm/shared-firm/drafts/letter.md",
            ".firm/shared-firm/clauses/library.yaml",
            ".firm/shared-firm/skills/review/SKILL.md",
            ".firm/shared-firm/.git/config",
            ".firm/shared-firm/.jj/repo",
            ".firm/two-repositories/skills/review/SKILL.md",
            ".firm-library/two-repositories/retainers/library.yaml",
            ".firm/.tmpclone/checkout/README.md",
            ".firm/loose.md",
            "sample/README.md",
        ] {
            write(root.path(), path);
        }
        fs::create_dir_all(root.path().join(".firm/empty-firm/drafts")).unwrap();

        let firms = workspace.firms().unwrap();
        let names = |entries: &[Entry]| {
            let names: Vec<_> = entries.iter().map(|entry| entry.name.clone()).collect();
            names.join(" ")
        };
        let listed: Vec<_> = firms
            .iter()
            .map(|firm| (firm.slug.as_str(), names(&firm.entries)))
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "shared-firm",
                    "clauses drafts skills AGENTS.md library.yaml".to_owned()
                ),
                ("two-repositories", "Rules Library".to_owned()),
            ]
        );
        for (folder, inside) in [
            (&firms[1].entries[0].path, "skills"),
            (&firms[1].entries[1].path, "retainers"),
        ] {
            assert_eq!(names(&workspace.entries(folder).unwrap()), inside);
        }
        let manifest = Path::new(".firm/shared-firm/library.yaml");
        assert_eq!(
            workspace.preview(manifest).unwrap(),
            Preview::Text("Synthetic\n".into())
        );
        let projects = Workspace::open(root.path(), View::Projects).unwrap();
        assert!(projects.preview(manifest).is_err());
        assert_eq!(names(&projects.entries(Path::new("")).unwrap()), "sample");
    }

    #[test]
    fn the_library_refuses_links_and_everything_outside_a_firm() {
        let root = tempfile::tempdir().unwrap();
        for path in [
            ".firm/sample-firm/README.md",
            ".firm/sample-firm/.git/config",
            ".firm/.tmpclone/README.md",
            ".firm/loose.md",
            "sample/README.md",
        ] {
            write(root.path(), path);
        }
        symlink(
            root.path().join("sample"),
            root.path().join(".firm/sample-firm/linked"),
        )
        .unwrap();
        let workspace = Workspace::open(root.path(), View::Library).unwrap();
        for path in [
            ".firm/sample-firm/.git/config",
            ".firm/sample-firm/linked/README.md",
            ".firm/sample-firm/../../sample/README.md",
            ".firm/.tmpclone/README.md",
            ".firm/loose.md",
            "sample/README.md",
        ] {
            assert!(workspace.preview(Path::new(path)).is_err(), "{path}");
        }
        for path in ["", ".firm", "sample", ".firm/sample-firm/linked"] {
            assert!(workspace.entries(Path::new(path)).is_err(), "{path}");
        }
        assert_eq!(workspace.firms().unwrap()[0].entries.len(), 1);

        symlink(root.path().join(".firm"), root.path().join(".firm-library")).unwrap();
        assert!(workspace.firms().is_err());
    }

    #[test]
    fn only_markdown_in_the_view_resolves_to_its_file_on_disk() {
        let root = tempfile::tempdir().unwrap();
        for path in [
            "sample/drafts/letter.md",
            "sample/documents/letter.pdf",
            "sample/notes/private.md",
            ".firm/sample-firm/AGENTS.md",
        ] {
            write(root.path(), path);
        }
        symlink(
            root.path().join("sample/notes/private.md"),
            root.path().join("sample/drafts/link.md"),
        )
        .unwrap();
        for (view, path) in [
            (View::Projects, "sample/drafts/letter.md"),
            (View::Library, ".firm/sample-firm/AGENTS.md"),
        ] {
            let workspace = Workspace::open(root.path(), view).unwrap();
            assert_eq!(
                workspace.markdown(Path::new(path)).unwrap(),
                root.path().join(path)
            );
        }
        let projects = Workspace::open(root.path(), View::Projects).unwrap();
        for path in [
            "sample/documents/letter.pdf",
            "sample/drafts/link.md",
            "sample/drafts/removed.md",
            "sample/notes/private.md",
            ".firm/sample-firm/AGENTS.md",
        ] {
            assert!(projects.markdown(Path::new(path)).is_err(), "{path}");
        }
    }

    #[test]
    fn a_file_that_is_not_synced_says_how_to_get_it() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("sample/documents")).unwrap();
        let workspace = Workspace::open(root.path(), View::Projects).unwrap();
        let error = workspace
            .preview(Path::new("sample/documents/absent.pdf"))
            .unwrap_err();
        assert!(error.to_string().contains("Sync now"), "{error}");
    }

    #[test]
    fn links_and_paths_outside_the_root_stay_closed() {
        let outside = tempfile::tempdir().unwrap();
        let root = outside.path().join("workspace");
        let sample = root.join("sample");
        fs::create_dir_all(sample.join("documents")).unwrap();
        fs::write(sample.join("documents/inside.txt"), "inside").unwrap();
        fs::write(outside.path().join("outside.txt"), "outside").unwrap();
        fs::write(sample.join("README.md"), "inside").unwrap();
        symlink(&root, outside.path().join("linked-root")).unwrap();
        let workspace = Workspace::open(&root, View::Projects).unwrap();

        assert!(Workspace::open(&outside.path().join("linked-root/"), View::Projects).is_err());
        assert!(workspace
            .preview(Path::new("sample/documents/../../../outside.txt"))
            .is_err());
        assert!(workspace
            .preview(&outside.path().join("outside.txt"))
            .is_err());
        let nameless = workspace.preview(Path::new("sample/documents/.."));
        assert_eq!(
            nameless.unwrap_err().to_string(),
            "Expected a file in the workspace"
        );

        let entries = workspace.entries(Path::new("sample")).unwrap();
        fs::remove_dir_all(sample.join("documents")).unwrap();
        assert!(!workspace.contains_file(&entries[0].path));
        fs::remove_file(sample.join("README.md")).unwrap();
        symlink(outside.path(), sample.join("documents")).unwrap();
        symlink(outside.path().join("outside.txt"), sample.join("README.md")).unwrap();
        assert!(workspace.entries(&entries[0].path).is_err());
        assert!(workspace
            .preview(&entries[0].path.join("outside.txt"))
            .is_err());
        assert!(workspace.preview(&entries[1].path).is_err());
        assert!(workspace.entries(Path::new("")).unwrap().is_empty());
    }

    #[test]
    fn an_unreadable_folder_stays_visible_and_reports_the_error_when_opened() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("sample/documents");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("example.txt"), "Text").unwrap();
        let workspace = Workspace::open(root.path(), View::Projects).unwrap();
        let original_permissions = fs::metadata(&folder).unwrap().permissions();

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        let visible = workspace.entries(Path::new("sample"));
        let opened = workspace.entries(Path::new("sample/documents"));
        fs::set_permissions(folder, original_permissions).unwrap();

        assert_eq!(visible.unwrap()[0].path, Path::new("sample/documents"));
        assert_eq!(opened.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_workspace_equals_its_clones_only() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(root.path(), View::Projects).unwrap();
        assert!(workspace == workspace.clone());
        assert!(workspace != Workspace::open(root.path(), View::Projects).unwrap());
        let library = Workspace {
            view: View::Library,
            ..workspace.clone()
        };
        assert!(workspace != library);
    }

    #[test]
    fn a_filesystem_that_reports_no_type_is_asked_for_each_file() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("folder")).unwrap();
        fs::write(root.path().join("file"), "text").unwrap();
        symlink("file", root.path().join("link")).unwrap();
        let folder = Workspace::open(root.path(), View::Projects)
            .unwrap()
            .directory(Path::new(""))
            .unwrap();
        for (name, kind) in [
            (c"folder", Some(FileType::Directory)),
            (c"file", Some(FileType::RegularFile)),
            (c"link", Some(FileType::Symlink)),
            (c"removed", None),
        ] {
            assert_eq!(file_kind(&folder, name, FileType::Unknown).unwrap(), kind);
        }
        let long = std::ffi::CString::new("a".repeat(5000)).unwrap();
        let error = file_kind(&folder, &long, FileType::Unknown).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidFilename);
    }

    #[test]
    fn only_bounded_utf8_regular_files_can_be_previewed() {
        let root = tempfile::tempdir().unwrap();
        let docs = root.path().join("sample/documents");
        fs::create_dir_all(&docs).unwrap();
        let workspace = Workspace::open(root.path(), View::Projects).unwrap();
        fs::write(docs.join("binary"), [0]).unwrap();
        fs::write(docs.join("invalid"), [0xff]).unwrap();
        fs::write(
            docs.join("large"),
            vec![b'a'; usize::try_from(PREVIEW_LIMIT).unwrap() + 1],
        )
        .unwrap();
        fs::create_dir(docs.join("folder")).unwrap();
        assert!(std::process::Command::new("mkfifo")
            .arg(docs.join("pipe"))
            .status()
            .unwrap()
            .success());

        for file in ["folder", "pipe", "binary", "invalid", "large"] {
            let path = Path::new("sample/documents").join(file);
            assert!(workspace.preview(&path).is_err(), "{file}");
        }
    }

    #[test]
    fn a_pdf_is_recognized_by_its_content_and_read_from_visible_paths_only() {
        let root = tempfile::tempdir().unwrap();
        let sample = root.path().join("sample");
        fs::create_dir_all(sample.join("documents")).unwrap();
        fs::create_dir_all(sample.join("notes")).unwrap();
        let mut body = b"\x00\n%PDF-1.7\n\0".to_vec();
        body.resize(usize::try_from(PREVIEW_LIMIT).unwrap() + 1, 0xff);
        fs::write(sample.join("documents/letter.pdf"), &body).unwrap();
        fs::write(sample.join("documents/no-extension"), b"%PDF-1.7\n").unwrap();
        fs::write(sample.join("documents/text.pdf"), "text").unwrap();
        fs::write(sample.join("notes/private.pdf"), &body).unwrap();
        symlink(
            sample.join("notes/private.pdf"),
            sample.join("documents/link.pdf"),
        )
        .unwrap();
        fs::create_dir(sample.join("documents/.jj")).unwrap();
        fs::write(sample.join("documents/.jj/hidden.pdf"), &body).unwrap();

        let workspace = Workspace::open(root.path(), View::Projects).unwrap();
        let letter = Path::new("sample/documents/letter.pdf");
        assert_eq!(
            workspace.preview(letter).unwrap(),
            Preview::Media(MediaKind::Pdf)
        );
        let (mut file, kind) = workspace.media(letter).unwrap();
        let mut contents = Vec::new();
        file.read_to_end(&mut contents).unwrap();
        assert_eq!(kind, MediaKind::Pdf);
        assert_eq!(kind.content_type(), "application/pdf");
        assert_eq!(contents, body);
        assert_eq!(
            workspace
                .preview(Path::new("sample/documents/no-extension"))
                .unwrap(),
            Preview::Media(MediaKind::Pdf)
        );
        for path in [
            "documents/text.pdf",
            "documents/link.pdf",
            "documents/.jj/hidden.pdf",
            "notes/private.pdf",
        ] {
            let path = Path::new("sample").join(path);
            assert!(workspace.media(&path).is_err(), "{path:?}");
        }
    }

    #[test]
    fn common_videos_do_not_use_the_text_preview_limit() {
        let root = tempfile::tempdir().unwrap();
        let docs = root.path().join("sample/documents");
        fs::create_dir_all(&docs).unwrap();
        let workspace = Workspace::open(root.path(), View::Projects).unwrap();
        for (name, header, kind, content_type) in [
            (
                "clip.mp4",
                b"\0\0\0\x18ftyp".as_slice(),
                MediaKind::Mp4,
                "video/mp4",
            ),
            (
                "clip.MOV",
                b"\0\0\0\x08wide".as_slice(),
                MediaKind::QuickTime,
                "video/quicktime",
            ),
            (
                "clip.webm",
                b"\x1a\x45\xdf\xa3".as_slice(),
                MediaKind::WebM,
                "video/webm",
            ),
        ] {
            let file = File::create(docs.join(name)).unwrap();
            io::Write::write_all(&mut &file, header).unwrap();
            file.set_len(PREVIEW_LIMIT + 1).unwrap();
            let path = Path::new("sample/documents").join(name);
            assert_eq!(workspace.preview(&path).unwrap(), Preview::Media(kind));
            assert_eq!(
                workspace.media(&path).unwrap().1.content_type(),
                content_type
            );
        }
        fs::write(docs.join("fake.mp4"), "Just text").unwrap();
        let fake = Path::new("sample/documents/fake.mp4");
        assert_eq!(
            workspace.preview(fake).unwrap(),
            Preview::Text("Just text".into())
        );
        assert!(workspace.media(fake).is_err());
    }

    #[test]
    fn the_home_folder_is_written_as_a_tilde() {
        let home = Path::new("/synthetic/person");
        assert_eq!(home_label(&home.join("Navigator"), home), "~/Navigator");
        assert_eq!(
            home_label(Path::new("/synthetic/personal"), home),
            "/synthetic/personal"
        );
    }
}
