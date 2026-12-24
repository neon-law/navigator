//! The one folder that holds Project checkouts.

use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};

/// `~/Navigator`, which need not exist yet.
pub fn root() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(root) = crate::test_paths::WORKSPACE.with(|slot| slot.borrow().clone()) {
        return Ok(root);
    }
    let home =
        std::env::home_dir().context("cannot locate the home directory for Project checkouts")?;
    below(&home)
}

fn below(home: &Path) -> Result<PathBuf> {
    ensure!(
        home.is_absolute(),
        "home directory must be an absolute path"
    );
    let root = home.join("Navigator");
    match std::fs::symlink_metadata(&root) {
        Ok(metadata) => ensure!(metadata.is_dir(), "{} is not a directory", root.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("inspect {}", root.display())),
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_home_uses_navigator_without_creating_it() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("Work")).unwrap();
        let root = below(home.path()).unwrap();
        assert_eq!(root, home.path().join("Navigator"));
        assert!(!root.exists());
        assert!(below(Path::new("relative")).is_err());
    }

    #[test]
    fn a_link_or_an_unreadable_path_is_refused_by_name() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("Navigator");
        std::os::unix::fs::symlink(home.path(), &root).unwrap();
        let error = below(home.path()).unwrap_err().to_string();
        assert_eq!(error, format!("{} is not a directory", root.display()));
        let file = home.path().join("file");
        std::fs::write(&file, "").unwrap();
        let error = below(&file).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("inspect {}", file.join("Navigator").display())
        );
    }
}
