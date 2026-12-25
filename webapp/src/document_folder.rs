//! Folder navigation over the document paths visible to this reader.
use dioxus::prelude::*;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

pub(crate) struct Folder<'a, T> {
    path: &'a str,
    pub directories: Vec<&'a str>,
    pub files: Vec<(&'a str, T)>,
}

impl<'a, T> Folder<'a, T> {
    pub fn open(requested: &'a str, documents: impl Iterator<Item = (&'a str, T)> + Clone) -> Self {
        let prefix = format!("{requested}/");
        let known =
            !requested.is_empty() && documents.clone().any(|(path, _)| path.starts_with(&prefix));
        let path = if known { requested } else { "" };
        let relative = |name: &'a str| {
            if path.is_empty() {
                Some(name)
            } else {
                name.strip_prefix(&prefix)
            }
        };
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for (name, file) in documents {
            if let Some(name) = relative(name) {
                if let Some((dir, _)) = name.split_once('/') {
                    dirs.push(dir);
                } else {
                    files.push((name, file));
                }
            }
        }
        dirs.sort_by_cached_key(|name| (name.to_lowercase(), *name));
        dirs.dedup();
        files.sort_by_cached_key(|(name, _)| (name.to_lowercase(), *name));
        Self {
            path,
            directories: dirs,
            files,
        }
    }

    pub fn navigation(&self) -> Element {
        let mut path = String::new();
        let crumbs: Vec<_> = self
            .path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|part| {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(part);
                (part, folder_href(&path))
            })
            .collect();
        rsx! {
            if let Some(((current, _), parents)) = crumbs.split_last() {
                nav { class: "document-breadcrumb", aria_label: "Document folder path",
                    a { href: "?folder=", "Documents" }
                    for (name, href) in parents {
                        span { aria_hidden: "true", " › " }
                        a { href: "{href}", "{name}" }
                    }
                    span { aria_hidden: "true", " › " }
                    span { aria_current: "page", "{current}" }
                }
            }
            if !self.directories.is_empty() {
                ul { class: "document-folders", aria_label: "Folders",
                    for name in &self.directories {
                        li {
                            a { class: "nav-btn nav-btn--secondary", href: folder_href(&if self.path.is_empty() {
                                (*name).to_owned()
                            } else { format!("{}/{name}", self.path) }),
                                span { aria_hidden: "true", "📁" }
                                "{name}"
                            }
                        }
                    }
                }
            }
        }
    }
}

fn folder_href(path: &str) -> String {
    format!("?folder={}", utf8_percent_encode(path, NON_ALPHANUMERIC))
}

#[cfg(test)]
mod tests {
    use super::Folder;

    #[test]
    fn a_folder_lists_each_subfolder_once_and_its_files_without_regard_to_case() {
        let documents = [
            ("b.pdf", 1),
            ("A.pdf", 2),
            ("drafts/one.md", 3),
            ("Drafts2/x.md", 4),
            ("drafts/two.md", 5),
        ];
        let folder = Folder::open("", documents.into_iter());
        assert_eq!(folder.directories, ["drafts", "Drafts2"]);
        assert_eq!(folder.files, [("A.pdf", 2), ("b.pdf", 1)]);
        let inside = Folder::open("drafts", documents.into_iter());
        assert!(inside.directories.is_empty());
        assert_eq!(inside.files, [("one.md", 3), ("two.md", 5)]);
    }
}
