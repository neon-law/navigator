//! Read-only access to one local workspace.

use std::ffi::{CStr, OsStr};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags};

const PREVIEW_LIMIT: u64 = 256 * 1024;
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileView {
    Files,
    Mail,
}

impl FileView {
    fn includes(self, path: &Path, directory: bool) -> bool {
        let mut parts = path.components();
        let (Some(Component::Normal(_)), Some(Component::Normal(section))) =
            (parts.next(), parts.next())
        else {
            return false;
        };
        let child = parts.next();
        let legacy_mail = child == Some(Component::Normal(OsStr::new("mail")));
        match (self, section.to_str()) {
            (Self::Files, Some("README.md")) => !directory && child.is_none(),
            (Self::Files, Some("documents")) => !legacy_mail && (directory || child.is_some()),
            (Self::Files, Some("drafts")) | (Self::Mail, Some("mail")) => {
                directory || child.is_some()
            }
            (Self::Mail, Some("documents")) => legacy_mail && (directory || parts.next().is_some()),
            _ => false,
        }
    }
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

#[derive(Clone)]
pub struct Workspace(Arc<OwnedFd>);

impl PartialEq for Workspace {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Workspace {
    pub fn open(path: &Path) -> io::Result<Self> {
        // Strip trailing separators and "." so NOFOLLOW also applies to the root.
        let path: PathBuf = path.components().collect();
        Ok(Self(Arc::new(fs::open(path, DIR_FLAGS, Mode::empty())?)))
    }

    fn directory(&self, path: &Path) -> io::Result<OwnedFd> {
        let start = fs::openat(&*self.0, ".", DIR_FLAGS, Mode::empty())?;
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

    pub fn entries(&self, view: FileView, path: &Path) -> io::Result<Vec<Entry>> {
        match path.components().count() {
            0 => {
                let mut projects = self.read_entries(path)?;
                projects.retain(|entry| {
                    entry.directory
                        && self
                            .project_entries(view, &entry.path)
                            .is_ok_and(|items| !items.is_empty())
                });
                Ok(projects)
            }
            1 => self.project_entries(view, path),
            _ if view.includes(path, true) => {
                let mut entries = self.read_entries(path)?;
                entries.retain(|entry| view.includes(&entry.path, entry.directory));
                Ok(entries)
            }
            _ => Err(outside_view()),
        }
    }

    fn project_entries(&self, view: FileView, project: &Path) -> io::Result<Vec<Entry>> {
        let mut entries = self.read_entries(project)?;
        if view == FileView::Mail
            && entries
                .iter()
                .any(|entry| entry.directory && entry.name == "documents")
            && self.directory(&project.join("documents/mail")).is_ok()
        {
            // Older checkouts can still hold mail alongside Documents.
            entries.push(Entry {
                path: project.join("documents/mail"),
                name: "documents/mail".into(),
                directory: true,
            });
        }
        entries.retain(|entry| view.includes(&entry.path, entry.directory));
        Ok(entries)
    }

    fn read_entries(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let folder = self.directory(path)?;
        let mut entries = Vec::new();
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(
                name.to_bytes(),
                b"." | b".." | b".git" | b".jj" | b".DS_Store"
            ) {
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

    pub fn preview(&self, view: FileView, path: &Path) -> io::Result<String> {
        if !view.includes(path, false) {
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

        let mut bytes = Vec::new();
        File::from(file)
            .take(PREVIEW_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > PREVIEW_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "This file exceeds the 256 KiB preview limit",
            ));
        }
        if bytes.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "This file is not plain text",
            ));
        }
        String::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "This file is not UTF-8 text"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn files_and_mail_only_list_and_preview_their_own_checkout_content() {
        let root = tempfile::tempdir().unwrap();
        let sample = root.path().join("sample");
        for folder in ["documents/mail", "drafts", "mail", "notes", ".git"] {
            fs::create_dir_all(sample.join(folder)).unwrap();
        }
        for (path, body) in [
            ("README.md", "Hello\n"),
            ("documents/outline.md", "An outline"),
            ("drafts/letter.md", "A draft"),
            ("mail/message.eml", "A saved message"),
            ("documents/mail/older.eml", "An older saved message"),
            ("notes/notes.txt", "A note"),
            ("navigator.yaml", "project: sample"),
        ] {
            fs::write(sample.join(path), body).unwrap();
        }
        fs::create_dir(root.path().join("other")).unwrap();
        fs::write(root.path().join("README.md"), "Outside a checkout").unwrap();

        let workspace = Workspace::open(root.path()).unwrap();
        let names = |view, path| {
            workspace
                .entries(view, Path::new(path))
                .unwrap()
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(FileView::Files, ""), ["sample"]);
        assert_eq!(
            names(FileView::Files, "sample"),
            ["documents", "drafts", "README.md"]
        );
        assert_eq!(names(FileView::Files, "sample/documents"), ["outline.md"]);
        assert_eq!(names(FileView::Mail, ""), ["sample"]);
        assert_eq!(names(FileView::Mail, "sample"), ["mail", "documents/mail"]);
        assert_eq!(
            names(FileView::Mail, "sample/documents/mail"),
            ["older.eml"]
        );
        assert_eq!(
            workspace
                .preview(FileView::Files, Path::new("sample/README.md"))
                .unwrap(),
            "Hello\n"
        );
        assert_eq!(
            workspace
                .preview(FileView::Mail, Path::new("sample/mail/message.eml"))
                .unwrap(),
            "A saved message"
        );

        for (view, path) in [
            (FileView::Files, "sample/mail/message.eml"),
            (FileView::Files, "sample/documents/mail/older.eml"),
            (FileView::Files, "sample/notes/notes.txt"),
            (FileView::Files, "sample/navigator.yaml"),
            (FileView::Mail, "sample/drafts/letter.md"),
            (FileView::Mail, "sample/documents/outline.md"),
        ] {
            let path = Path::new(path);
            assert!(workspace.preview(view, path).is_err(), "{path:?}");
            let visible = workspace
                .entries(view, path.parent().unwrap())
                .unwrap_or_default();
            assert!(visible.iter().all(|entry| entry.path != path), "{path:?}");
        }
    }

    #[test]
    fn links_and_paths_outside_the_root_stay_closed() {
        let outside = tempfile::tempdir().unwrap();
        let root = outside.path().join("workspace");
        let sample = root.join("sample");
        fs::create_dir_all(sample.join("documents")).unwrap();
        fs::write(outside.path().join("outside.txt"), "outside").unwrap();
        fs::write(sample.join("README.md"), "inside").unwrap();
        symlink(&root, outside.path().join("linked-root")).unwrap();
        let workspace = Workspace::open(&root).unwrap();
        let view = FileView::Files;

        assert!(Workspace::open(&outside.path().join("linked-root/")).is_err());
        assert!(workspace
            .preview(view, Path::new("sample/documents/../../../outside.txt"))
            .is_err());
        assert!(workspace
            .preview(view, &outside.path().join("outside.txt"))
            .is_err());
        let nameless = workspace.preview(view, Path::new("sample/documents/.."));
        assert_eq!(
            nameless.unwrap_err().to_string(),
            "Expected a file in the workspace"
        );

        let entries = workspace.entries(view, Path::new("sample")).unwrap();
        fs::remove_dir(sample.join("documents")).unwrap();
        fs::remove_file(sample.join("README.md")).unwrap();
        symlink(outside.path(), sample.join("documents")).unwrap();
        symlink(outside.path().join("outside.txt"), sample.join("README.md")).unwrap();
        assert!(workspace.entries(view, &entries[0].path).is_err());
        assert!(workspace
            .preview(view, &entries[0].path.join("outside.txt"))
            .is_err());
        assert!(workspace.preview(view, &entries[1].path).is_err());
        assert!(workspace.entries(view, Path::new("")).unwrap().is_empty());
    }

    #[test]
    fn a_workspace_equals_its_clones_only() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(root.path()).unwrap();
        assert!(workspace == workspace.clone());
        assert!(workspace != Workspace::open(root.path()).unwrap());
    }

    #[test]
    fn a_filesystem_that_reports_no_type_is_asked_for_each_file() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("folder")).unwrap();
        fs::write(root.path().join("file"), "text").unwrap();
        symlink("file", root.path().join("link")).unwrap();
        let folder = Workspace::open(root.path())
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
        let workspace = Workspace::open(root.path()).unwrap();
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
            assert!(workspace.preview(FileView::Files, &path).is_err(), "{file}");
        }
    }
}
