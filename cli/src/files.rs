//! File operations that name the path they failed on.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("read {}", path.display()))
}

pub(crate) fn read_to_string(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))
}

pub(crate) fn write(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    std::fs::write(path, contents.as_ref()).with_context(|| format!("write {}", path.display()))
}

/// Write `bytes` through `file`, the open handle on `path`.
pub(crate) fn write_open(mut file: &File, path: &Path, bytes: &[u8]) -> Result<()> {
    file.write_all(bytes)
        .with_context(|| format!("write {}", path.display()))
}

/// [`write_open`], then wait until the bytes reach the disk.
pub(crate) fn write_durable(file: &File, path: &Path, bytes: &[u8]) -> Result<()> {
    write_open(file, path, bytes)?;
    file.sync_all()
        .with_context(|| format!("flush {}", path.display()))
}

pub(crate) fn create_dir_all(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).with_context(|| format!("create {}", path.display()))
}

/// Create the folder that holds `path`. A bare filename needs none.
pub(crate) fn create_parent(path: &Path) -> Result<()> {
    create_dir_all(path.parent().unwrap_or(Path::new("")))
}

pub(crate) fn remove_file(path: &Path) -> Result<()> {
    std::fs::remove_file(path).with_context(|| format!("remove {}", path.display()))
}

pub(crate) fn remove_dir_all(path: &Path) -> Result<()> {
    std::fs::remove_dir_all(path).with_context(|| format!("remove {}", path.display()))
}

/// The paths directly inside `dir`.
pub(crate) fn list(dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::read_dir(dir)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect()
        })
        .with_context(|| format!("list {}", dir.display()))
}

/// The UTF-8 filename `path` ends with.
pub(crate) fn name(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("{} has no UTF-8 filename", path.display()))
}

/// Every entry below `dir`, itself included, never following a symlink.
pub(crate) fn walk(dir: &Path) -> Result<Vec<walkdir::DirEntry>> {
    walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("walk {}", dir.display()))
}

/// `path` relative to the folder `base` that holds it.
pub(crate) fn below<'a>(path: &'a Path, base: &Path) -> Result<&'a Path> {
    path.strip_prefix(base)
        .map_err(|_| anyhow!("{} is outside {}", path.display(), base.display()))
}

/// A path whose permissions change until this value drops.
#[cfg(test)]
pub(crate) struct Locked(PathBuf);

#[cfg(test)]
impl Locked {
    /// Leave `path` readable and refuse every write below it.
    pub(crate) fn new(path: &Path) -> Self {
        Self::with_mode(path, 0o500)
    }

    pub(crate) fn with_mode(path: &Path, mode: u32) -> Self {
        chmod(path, mode);
        Self(path.to_path_buf())
    }
}

#[cfg(test)]
impl Drop for Locked {
    fn drop(&mut self) {
        chmod(&self.0, 0o700);
    }
}

#[cfg(test)]
pub(crate) fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::{
        below, create_dir_all, create_parent, list, name, read, read_to_string, remove_dir_all,
        remove_file, walk, write, write_durable, write_open,
    };

    /// Each failure names its verb and its path, and keeps the system's cause.
    #[test]
    fn a_failed_operation_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        write(&file, "text").unwrap();
        assert_eq!(read(&file).unwrap(), b"text");
        assert_eq!(read_to_string(&file).unwrap(), "text");
        let under = file.join("under");
        for (verb, error) in [
            ("read", read(&under).unwrap_err()),
            ("read", read_to_string(&under).unwrap_err()),
            ("write", write(&under, "text").unwrap_err()),
            ("create", create_dir_all(&under).unwrap_err()),
            ("remove", remove_file(&under).unwrap_err()),
            ("remove", remove_dir_all(&under).unwrap_err()),
            ("list", list(&under).unwrap_err()),
            ("walk", walk(&under).unwrap_err()),
        ] {
            assert_eq!(error.to_string(), format!("{verb} {}", under.display()));
            assert_eq!(
                error.chain().count(),
                if verb == "walk" { 3 } else { 2 },
                "{error:?}"
            );
        }
    }

    #[test]
    fn an_open_file_that_takes_no_bytes_or_cannot_flush_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        write_durable(&std::fs::File::create(&path).unwrap(), &path, b"text").unwrap();
        assert_eq!(read(&path).unwrap(), b"text");
        let read_only = std::fs::File::open(&path).unwrap();
        for error in [
            write_open(&read_only, &path, b"more").unwrap_err(),
            write_durable(&read_only, &path, b"more").unwrap_err(),
        ] {
            assert_eq!(error.to_string(), format!("write {}", path.display()));
        }
        // A pipe takes the bytes and has no disk to flush them to.
        let (_reader, writer) = std::io::pipe().unwrap();
        let writer = std::fs::File::from(std::os::fd::OwnedFd::from(writer));
        let error = write_durable(&writer, &path, b"text").unwrap_err();
        assert_eq!(error.to_string(), format!("flush {}", path.display()));
    }

    #[test]
    fn a_path_without_a_utf8_filename_has_no_name() {
        use std::os::unix::ffi::OsStrExt as _;
        assert_eq!(name("folder/note.txt".as_ref()).unwrap(), "note.txt");
        for unnamed in [&b"/"[..], b"folder/note-\xff.txt"] {
            let path = std::path::Path::new(std::ffi::OsStr::from_bytes(unnamed));
            let error = name(path).unwrap_err().to_string();
            assert!(error.ends_with("has no UTF-8 filename"), "{error}");
        }
    }

    #[test]
    fn a_walk_lists_a_link_without_following_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink(dir.path(), folder.join("loop")).unwrap();
        let found = walk(&folder).unwrap();
        assert_eq!(found.len(), 2);
        assert!(found[1].file_type().is_symlink());
        remove_dir_all(&folder).unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn a_parent_is_created_only_when_the_path_names_one() {
        let dir = tempfile::tempdir().unwrap();
        create_parent(&dir.path().join("a/b/file")).unwrap();
        assert!(dir.path().join("a/b").is_dir());
        create_parent(std::path::Path::new("file")).unwrap();
        create_parent(std::path::Path::new("/")).unwrap();
        assert!(!std::path::Path::new("file").exists());
    }

    #[test]
    fn a_path_outside_its_folder_is_refused() {
        let base = std::path::Path::new("/checkout/blobs");
        assert_eq!(
            below(&base.join("a/b.yaml"), base).unwrap(),
            std::path::Path::new("a/b.yaml")
        );
        let error = below(std::path::Path::new("/other/b.yaml"), base).unwrap_err();
        assert_eq!(
            error.to_string(),
            "/other/b.yaml is outside /checkout/blobs"
        );
    }
}
