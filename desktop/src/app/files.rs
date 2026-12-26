//! The macOS Files pane and its read-only Project file previews.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use desktop::files::{home_label, Entry, Preview as Contents, Workspace};
use dioxus::desktop::wry::http::{header, Request, Response, StatusCode};
use dioxus::desktop::wry::RequestAsyncResponder;
use dioxus::prelude::*;
use percent_encoding::{percent_decode_str, percent_encode, NON_ALPHANUMERIC};

/// The scheme PDF frames load from. Dioxus refuses frames on its own scheme.
pub(super) const PDF_SCHEME: &str = "navigator-pdf";

fn workspace_root() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join("Navigator"))
}

fn pdf_url(path: &Path) -> String {
    let path = percent_encode(path.as_os_str().as_bytes(), NON_ALPHANUMERIC);
    format!("{PDF_SCHEME}://file/{path}")
}

fn pdf_path(url_path: &str) -> PathBuf {
    let bytes: Vec<u8> = percent_decode_str(url_path.trim_start_matches('/')).collect();
    PathBuf::from(OsStr::from_bytes(&bytes))
}

/// Answer a PDF frame with a file the Files pane can show.
pub(super) fn serve_pdf(request: &Request<Vec<u8>>, responder: RequestAsyncResponder) {
    let path = pdf_path(request.uri().path());
    std::thread::spawn(move || {
        let bytes = workspace_root()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
            .and_then(|root| Workspace::open(&root)?.pdf(&path));
        let (status, kind, body) = match bytes {
            Ok(bytes) => (StatusCode::OK, "application/pdf", bytes),
            Err(error) => (
                StatusCode::NOT_FOUND,
                "text/plain; charset=utf-8",
                error.to_string().into_bytes(),
            ),
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(kind));
        headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        responder.respond(response);
    });
}

#[component]
pub(super) fn Browse() -> Element {
    let root = use_hook(workspace_root);
    let label = root
        .as_ref()
        .zip(std::env::home_dir())
        .map(|(root, home)| home_label(root, &home));
    let mut workspace = use_resource(move || {
        let root = root.clone();
        async move {
            let root = root.ok_or("This account has no home folder.")?;
            read_disk(move || Workspace::open(&root)).await
        }
    });

    rsx! {
        match &*workspace.read() {
            Some(Ok(opened)) => rsx! { Browser { workspace: opened.clone(), label } },
            Some(Err(error)) => rsx! {
                div { class: "panel-message", role: "status",
                    h2 { "Workspace unavailable" }
                    if let Some(root) = label { p { "{root}" } }
                    p { "{error}" }
                    p { "Open Sync to create ~/Navigator, then retry." }
                    button { onclick: move |_| workspace.restart(), "Retry" }
                }
            },
            None => rsx! { p { class: "panel-message", role: "status", "Opening workspace…" } },
        }
    }
}

#[component]
fn Browser(workspace: Workspace, label: Option<String>) -> Element {
    let selected = use_signal(|| None::<PathBuf>);
    let mut refresh = use_signal(|| 0_u64);
    use_context_provider(|| workspace);
    rsx! {
        div { class: "workbench",
            aside { class: "sidebar",
                div { class: "sidebar-heading",
                    h2 { "Files" }
                    button { class: "sidebar-action", onclick: move |_| refresh += 1, "Refresh" }
                }
                if let Some(label) = label { p { class: "root-label", title: "{label}", "{label}" } }
                FileTree { key: "{refresh}", path: PathBuf::new(), selected }
            }
            section { class: "editor", aria_label: "File preview",
                if let Some(path) = selected() {
                    Preview { key: "{refresh}-{path:?}", path }
                } else {
                    div { class: "panel-message",
                        h2 { "Select a file" }
                        p { "Open a folder in the sidebar to preview its text files and PDFs." }
                    }
                }
            }
        }
    }
}

#[component]
fn FileTree(path: PathBuf, selected: Signal<Option<PathBuf>>) -> Element {
    let workspace = use_context::<Workspace>();
    let empty = if path.as_os_str().is_empty() {
        "No Project files"
    } else {
        "Empty folder"
    };
    let mut entries = use_resource(move || {
        let workspace = workspace.clone();
        let path = path.clone();
        async move { read_disk(move || workspace.entries(&path)).await }
    });
    rsx! {
        match &*entries.read() {
            Some(Ok(items)) if items.is_empty() => rsx! { p { class: "tree-note", "{empty}" } },
            Some(Ok(items)) => rsx! {
                ul { class: "file-tree",
                    for entry in items {
                        FileRow { key: "{entry.path:?}", entry: entry.clone(), selected }
                    }
                }
            },
            Some(Err(error)) => rsx! {
                p { class: "tree-note", role: "status", "{error}" }
                button { onclick: move |_| entries.restart(), "Retry" }
            },
            None => rsx! { p { class: "tree-note", role: "status", "Loading…" } },
        }
    }
}

#[component]
fn FileRow(entry: Entry, mut selected: Signal<Option<PathBuf>>) -> Element {
    let mut expanded = use_signal(|| false);
    let path = entry.path.clone();
    let pressed = (!entry.directory).then(|| selected.read().as_ref() == Some(&path));
    let is_expanded = entry.directory.then_some(expanded());
    rsx! {
        li {
            button {
                class: "tree-row",
                aria_expanded: is_expanded,
                aria_pressed: pressed,
                title: "{entry.name}",
                onclick: move |_| {
                    if entry.directory {
                        expanded.toggle();
                    } else {
                        selected.set(Some(path.clone()));
                    }
                },
                span { class: "tree-icon", aria_hidden: true,
                    if entry.directory { if expanded() { "▾" } else { "▸" } } else { "·" }
                }
                span { "{entry.name}" }
            }
            if entry.directory && expanded() {
                FileTree { path: entry.path, selected }
            }
        }
    }
}

#[component]
fn Preview(path: PathBuf) -> Element {
    let workspace = use_context::<Workspace>();
    let requested = path.clone();
    let contents = use_resource(move || {
        let workspace = workspace.clone();
        let path = requested.clone();
        async move { read_disk(move || workspace.preview(&path)).await }
    });
    let title = path.display();
    let filename = path
        .file_name()
        .map_or_else(|| path.as_path(), Path::new)
        .display();
    rsx! {
        div { class: "editor-tab", title: "{title}", "{filename}" }
        div { class: "editor-path", "{title}" }
        match &*contents.read() {
            Some(Ok(Contents::Pdf)) => rsx! {
                iframe { class: "pdf", src: pdf_url(&path), title: "{filename}" }
            },
            Some(Ok(Contents::Text(source))) => {
                let numbers = (1..=source.split('\n').count()).map(|line| line.to_string()).collect::<Vec<_>>().join("\n");
                rsx! {
                    div { class: "source", tabindex: "0", aria_label: "Read-only file contents",
                        pre { class: "line-numbers", aria_hidden: true, "{numbers}" }
                        pre { code { "{source}" } }
                    }
                }
            },
            Some(Err(error)) => rsx! { p { class: "panel-message", role: "status", "{error}" } },
            None => rsx! { p { class: "panel-message", role: "status", "Reading file…" } },
        }
    }
}

async fn read_disk<T: Send + 'static>(
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(read)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pdf_address_keeps_the_exact_path() {
        for name in ["a b (c) #1?.pdf", "50%25.pdf", "é.pdf"] {
            let path = Path::new("sample/documents").join(name);
            let url: dioxus::desktop::wry::http::Uri = pdf_url(&path).parse().unwrap();
            assert_eq!(url.query(), None);
            assert_eq!(pdf_path(url.path()), path);
        }
    }
}
