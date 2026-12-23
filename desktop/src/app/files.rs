use std::io;
use std::path::{Path, PathBuf};

use desktop::files::{root_path, Entry, FileView, Workspace, ROOT_ENV};
use dioxus::prelude::*;

#[component]
pub(super) fn Browse(view: FileView) -> Element {
    let configured = std::env::var_os(ROOT_ENV).map(PathBuf::from);
    let root = use_hook(|| {
        std::env::home_dir()
            .map(|home| root_path(&home, configured.as_deref()))
            .or_else(|| configured.filter(|path| path.is_absolute()))
    });
    let label = root.as_ref().map(|path| path.display().to_string());
    let mut workspace = use_resource(move || {
        let root = root.clone();
        async move {
            let root = root.ok_or("Set NAVIGATOR_WORKSPACE_ROOT to an absolute folder path.")?;
            read_disk(move || Workspace::open(&root)).await
        }
    });

    rsx! {
        match &*workspace.read() {
            Some(Ok(opened)) => rsx! { Browser { workspace: opened.clone(), label, view } },
            Some(Err(error)) => rsx! {
                div { class: "panel-message", role: "status",
                    h2 { "Workspace unavailable" }
                    if let Some(root) = label { p { "{root}" } }
                    p { "{error}" }
                    p { "Create ~/Navigator or set NAVIGATOR_WORKSPACE_ROOT to your local backup folder and relaunch." }
                    button { onclick: move |_| workspace.restart(), "Retry" }
                }
            },
            None => rsx! { p { class: "panel-message", role: "status", "Opening workspace…" } },
        }
    }
}

#[component]
fn Browser(workspace: Workspace, label: Option<String>, view: FileView) -> Element {
    let selected = use_signal(|| None::<PathBuf>);
    let mut refresh = use_signal(|| 0_u64);
    use_context_provider(|| (workspace, view));
    let heading = match view {
        FileView::Files => "Files",
        FileView::Mail => "Mail",
    };
    rsx! {
        div { class: "workbench",
            aside { class: "sidebar",
                div { class: "sidebar-heading",
                    h2 { "{heading}" }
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
                        p { "Open a folder in the sidebar to preview its text files." }
                    }
                }
            }
        }
    }
}

#[component]
fn FileTree(path: PathBuf, selected: Signal<Option<PathBuf>>) -> Element {
    let (workspace, view) = use_context::<(Workspace, FileView)>();
    let empty = match (path.as_os_str().is_empty(), view) {
        (true, FileView::Files) => "No Project files",
        (true, FileView::Mail) => "No saved mail",
        (false, _) => "Empty folder",
    };
    let mut entries = use_resource(move || {
        let workspace = workspace.clone();
        let path = path.clone();
        async move { read_disk(move || workspace.entries(view, &path)).await }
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
    let (workspace, view) = use_context::<(Workspace, FileView)>();
    let requested = path.clone();
    let text = use_resource(move || {
        let workspace = workspace.clone();
        let path = requested.clone();
        async move { read_disk(move || workspace.preview(view, &path)).await }
    });
    let title = path.display();
    let filename = path
        .file_name()
        .map_or_else(|| path.as_path(), Path::new)
        .display();
    rsx! {
        div { class: "editor-tab", title: "{title}", "{filename}" }
        div { class: "editor-path", "{title}" }
        match &*text.read() {
            Some(Ok(source)) => {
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
