//! Read-only access to one local workspace.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags};

pub const ROOT_ENV: &str = "NAVIGATOR_WORKSPACE_ROOT";
const PREVIEW_LIMIT: u64 = 256 * 1024;
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[must_use]
pub fn root_path(home: &Path, configured: Option<&Path>) -> PathBuf {
    home.join(
        configured
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("Navigator")),
    )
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

    pub fn entries(&self, path: &Path) -> io::Result<Vec<Entry>> {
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
            let kind = match entry.file_type() {
                FileType::Unknown => match fs::statat(&folder, name, fs::AtFlags::SYMLINK_NOFOLLOW)
                {
                    Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                    Err(rustix::io::Errno::NOENT) => continue,
                    Err(error) => return Err(error.into()),
                },
                kind => kind,
            };
            if matches!(kind, FileType::Directory | FileType::RegularFile) {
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

    pub fn preview(&self, path: &Path) -> io::Result<String> {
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
    fn the_override_selects_one_root() {
        let home = Path::new("/example");
        assert_eq!(root_path(home, None), home.join("Navigator"));
        assert_eq!(root_path(home, Some(Path::new(""))), home.join("Navigator"));
        assert_eq!(
            root_path(home, Some(Path::new("Drive Backup"))),
            home.join("Drive Backup")
        );
        assert_eq!(
            root_path(home, Some(Path::new("/backup"))),
            Path::new("/backup")
        );
    }

    #[test]
    fn the_tree_previews_text_and_skips_repository_internals() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("sample")).unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        fs::write(root.path().join("README.md"), "Hello\n").unwrap();
        fs::write(root.path().join("sample/notes.txt"), "A note").unwrap();
        let workspace = Workspace::open(root.path()).unwrap();

        let entries = workspace.entries(Path::new("")).unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["sample", "README.md"]
        );
        assert!(entries[0].directory);
        let nested = workspace.entries(&entries[0].path).unwrap();
        assert_eq!(workspace.preview(&nested[0].path).unwrap(), "A note");
    }

    #[test]
    fn links_and_paths_outside_the_root_stay_closed() {
        let outside = tempfile::tempdir().unwrap();
        let root = outside.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(outside.path().join("outside.txt"), "outside").unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("file.txt"), "inside").unwrap();
        symlink(&root, outside.path().join("linked-root")).unwrap();
        let workspace = Workspace::open(&root).unwrap();

        assert!(Workspace::open(&outside.path().join("linked-root/")).is_err());
        assert!(workspace.preview(Path::new("../outside.txt")).is_err());
        assert!(workspace
            .preview(&outside.path().join("outside.txt"))
            .is_err());

        let entries = workspace.entries(Path::new("")).unwrap();
        fs::remove_dir(root.join("folder")).unwrap();
        fs::remove_file(root.join("file.txt")).unwrap();
        symlink(outside.path(), root.join("folder")).unwrap();
        symlink(outside.path().join("outside.txt"), root.join("file.txt")).unwrap();
        assert!(workspace.entries(&entries[0].path).is_err());
        assert!(workspace
            .preview(&entries[0].path.join("outside.txt"))
            .is_err());
        assert!(workspace.preview(&entries[1].path).is_err());
        assert!(workspace.entries(Path::new("")).unwrap().is_empty());
    }

    #[test]
    fn only_bounded_utf8_regular_files_can_be_previewed() {
        let root = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(root.path()).unwrap();
        fs::write(root.path().join("binary"), [0]).unwrap();
        fs::write(root.path().join("invalid"), [0xff]).unwrap();
        fs::write(
            root.path().join("large"),
            vec![b'a'; usize::try_from(PREVIEW_LIMIT).unwrap() + 1],
        )
        .unwrap();
        fs::create_dir(root.path().join("folder")).unwrap();
        assert!(std::process::Command::new("mkfifo")
            .arg(root.path().join("pipe"))
            .status()
            .unwrap()
            .success());

        for path in ["", "folder", "pipe", "binary", "invalid", "large"] {
            assert!(workspace.preview(Path::new(path)).is_err(), "{path}");
        }
    }
}
