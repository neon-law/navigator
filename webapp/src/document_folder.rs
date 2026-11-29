//! Folder navigation over the document paths visible to this reader.
use dioxus::prelude::*;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

pub(crate) struct Folder<'a, T> {
    path: &'a str,
    pub directories: Vec<&'a str>,
    pub files: Vec<(&'a str, T)>,
}

impl<'a, T> Folder<'a, T> {
    pub fn open(
        requested: &'a str,
        directories: &'a [String],
        documents: impl Iterator<Item = (&'a str, T)> + Clone,
    ) -> Self {
        let prefix = format!("{requested}/");
        let known = directories
            .iter()
            .any(|dir| dir == requested || dir.starts_with(&prefix))
            || documents.clone().any(|(path, _)| path.starts_with(&prefix));
        let path = if known { requested } else { "" };
        let relative = |name: &'a str| {
            if path.is_empty() {
                Some(name)
            } else {
                name.strip_prefix(&prefix)
            }
        };
        let mut dirs: Vec<_> = directories
            .iter()
            .filter_map(|d| relative(d))
            .filter_map(|d| d.split('/').next())
            .collect();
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
            nav { class: "document-breadcrumb", aria_label: "Document folders",
                a { href: "?folder=", "Documents" }
                for (name, href) in crumbs {
                    " › "
                    a { href, "{name}" }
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
