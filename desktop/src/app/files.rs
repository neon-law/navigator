//! The macOS Files and Library panes and their read-only file previews.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use desktop::files::{
    home_label, is_markdown, Entry, MediaKind, Preview as Contents, View, Workspace,
};
use desktop::markdown::Markdown;
use dioxus::prelude::*;
use lsp_types::{DiagnosticSeverity, NumberOrString};

use super::media::MediaSource;

fn workspace_root() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join("Navigator"))
}

/// What the Library pane needs from the last sync.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Refreshed {
    pub count: usize,
    pub missing: Vec<String>,
}

/// One pane over the Navigator Folder. The Library reloads after each `refreshed` sync.
#[component]
pub(super) fn Browse(
    view: View,
    refreshed: ReadSignal<Refreshed>,
    selected: Signal<Option<PathBuf>>,
) -> Element {
    let root = use_hook(workspace_root);
    let label = root
        .as_ref()
        .zip(std::env::home_dir())
        .map(|(root, home)| home_label(root, &home));
    let mut workspace = use_resource(move || {
        let root = root.clone();
        async move {
            let root = root.ok_or("This account has no home folder.")?;
            let opened = read_disk(move || Workspace::open(&root, view)).await?;
            let media = MediaSource::start(opened.clone())
                .await
                .map_err(|error| error.to_string());
            Ok::<_, String>((opened, media))
        }
    });

    rsx! {
        match &*workspace.read() {
            Some(Ok((opened, media))) => rsx! { Browser { workspace: opened.clone(), view, refreshed, media: media.clone(), label, selected } },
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
fn Browser(
    workspace: Workspace,
    view: View,
    refreshed: ReadSignal<Refreshed>,
    media: Result<MediaSource, String>,
    label: Option<String>,
    selected: Signal<Option<PathBuf>>,
) -> Element {
    let mut refresh = use_signal(|| 0_u64);
    use_context_provider(|| workspace);
    let _ = use_context_provider(|| media);
    rsx! {
        div { class: "workbench",
            aside { class: "sidebar",
                div { class: "sidebar-heading",
                    h2 { if view == View::Library { "Library" } else { "Files" } }
                    button { class: "sidebar-action", onclick: move |_| refresh += 1, "Refresh" }
                }
                if let Some(label) = label { p { class: "root-label", title: "{label}", "{label}" } }
                match view {
                    View::Projects => rsx! { FileTree { key: "{refresh}", path: PathBuf::new(), selected } },
                    View::Library => rsx! { Firms { key: "{refresh}", refreshed, selected } },
                }
            }
            section { class: "editor", aria_label: "File preview",
                if let Some(path) = selected() {
                    Preview { key: "{refresh}-{path:?}", path }
                } else {
                    div { class: "panel-message",
                        h2 { "Select a file" }
                        p { "Preview PDFs, videos and text files from the sidebar." }
                    }
                }
            }
        }
    }
}

/// Every Firm's shared files, and what the last sync could not refresh.
#[component]
fn Firms(refreshed: ReadSignal<Refreshed>, selected: Signal<Option<PathBuf>>) -> Element {
    let workspace = use_context::<Workspace>();
    let mut firms = use_resource(move || {
        let workspace = workspace.clone();
        let sync = refreshed.read().count;
        async move { (sync, read_disk(move || workspace.firms()).await) }
    });
    rsx! {
        for item in &refreshed.read().missing {
            p { key: "{item}", class: "tree-note alert", role: "status", "Not updated: {item}" }
        }
        match &*firms.read() {
            Some((_, Ok(firms))) if firms.is_empty() => rsx! {
                p { class: "tree-note", "No Firm files yet. Open Sync to download them." }
            },
            Some((sync, Ok(firms))) => rsx! {
                for firm in firms {
                    section { key: "{sync}-{firm.slug}", class: "firm-files", aria_label: "{firm.slug}",
                        h3 { "{firm.slug}" }
                        ul { class: "file-tree",
                            for entry in &firm.entries {
                                FileRow { key: "{entry.path:?}", entry: entry.clone(), selected }
                            }
                        }
                    }
                }
            },
            Some((_, Err(error))) => rsx! {
                p { class: "tree-note", role: "status", "{error}" }
                button { onclick: move |_| firms.restart(), "Retry" }
            },
            None => rsx! { p { class: "tree-note", role: "status", "Loading…" } },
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
        div { class: "editor-path",
            span { "{title}" }
            if is_markdown(&path) { OpenInZed { path: path.clone() } }
        }
        match &*contents.read() {
            Some(Ok(Contents::Media(kind))) => rsx! {
                MediaPreview { path: path.clone(), kind: *kind, filename: filename.to_string() }
            },
            Some(Ok(Contents::Markdown(markdown))) => rsx! {
                MarkdownPreview { markdown: markdown.clone() }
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

/// macOS finds the app by its identifier, so Zed's command-line tool is not needed.
const ZED: &str = "dev.zed.Zed";

#[component]
fn OpenInZed(path: PathBuf) -> Element {
    let workspace = use_context::<Workspace>();
    let mut problem = use_signal(|| None::<String>);
    let open = move |_| {
        let workspace = workspace.clone();
        let path = path.clone();
        async move {
            let opened = read_disk(move || {
                let file = workspace.markdown(&path)?;
                Command::new("/usr/bin/open")
                    .args(["-b", ZED])
                    .arg(file)
                    .output()
            });
            problem.set(
                opened
                    .await
                    .map_or_else(Some, |output| zed_problem(&output)),
            );
        }
    };
    rsx! {
        if let Some(problem) = problem() { span { class: "alert", role: "alert", "{problem}" } }
        button { class: "sidebar-action", onclick: open, "Open in Zed" }
    }
}

/// What to tell the person when macOS did not open the file.
fn zed_problem(output: &Output) -> Option<String> {
    if output.status.success() {
        return None;
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Some(if error.contains(ZED) {
        "Zed is not installed. Install it from zed.dev, then try again.".into()
    } else {
        format!("Zed could not open this file. {}", error.trim())
    })
}

#[component]
fn MarkdownPreview(markdown: Markdown) -> Element {
    let mut expanded = use_signal(|| None::<usize>);
    let open = expanded();
    let field = open.and_then(|index| markdown.frontmatter.get(index));
    let count = markdown.diagnostics.len();
    rsx! {
        if !markdown.frontmatter.is_empty() {
            div { class: "frontmatter-strip", role: "group", aria_label: "YAML frontmatter",
                for (index, field) in markdown.frontmatter.iter().enumerate() {
                    button {
                        key: "{index}",
                        aria_expanded: open == Some(index),
                        aria_controls: "frontmatter-value",
                        title: "{field.name}",
                        onclick: move |_| expanded.set((expanded() != Some(index)).then_some(index)),
                        "{field.name}"
                    }
                }
            }
            pre {
                id: "frontmatter-value",
                hidden: field.is_none(),
                tabindex: "0",
                aria_label: field.map(|field| field.name.as_str()),
                if let Some(field) = field {
                    code { "{field.value}" }
                }
            }
        }
        if count > 0 {
            details { class: "markdown-diagnostics",
                summary { "Markdown diagnostics ({count})" }
                ul { aria_label: "Diagnostics by original file line", tabindex: "0",
                    for diagnostic in &markdown.diagnostics {
                        {
                            let line = diagnostic.range.start.line + 1;
                            let level = if diagnostic.severity == Some(DiagnosticSeverity::ERROR) { "Error" } else { "Warning" };
                            let code = match &diagnostic.code {
                                Some(NumberOrString::String(code)) => code.as_str(),
                                _ => "",
                            };
                            rsx! {
                                li {
                                    strong { "File line {line} · {level} {code}" }
                                    span { "{diagnostic.message}" }
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "source markdown-source", tabindex: "0", aria_label: "Read-only Markdown contents",
            pre { code { "{markdown.body}" } }
        }
    }
}

#[component]
fn MediaPreview(path: PathBuf, kind: MediaKind, filename: String) -> Element {
    let source = use_context::<Result<MediaSource, String>>();
    let mut failed = use_signal(|| false);
    let url = match source {
        Ok(source) => source.url(&path),
        Err(error) => return rsx! { p { class: "panel-message", role: "status", "{error}" } },
    };
    rsx! {
        if kind == MediaKind::Pdf {
            // WebKit loads the PDF as a media resource within the Files pane.
            embed { class: "media-preview", src: url, r#type: "application/pdf", aria_label: "{filename}" }
        } else if failed() {
            p { class: "panel-message", role: "status", "This video could not be played." }
        } else {
            video {
                class: "media-preview", src: url, aria_label: "{filename}", controls: true,
                preload: "metadata", onerror: move |_| failed.set(true),
            }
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
    use dioxus::dioxus_core::Mutation;
    use dioxus::html::{PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData};
    use std::rc::Rc;

    #[test]
    fn a_frontmatter_field_expands_and_collapses_above_the_markdown() {
        let mut dom = VirtualDom::new_with_props(
            MarkdownPreview,
            MarkdownPreviewProps {
                markdown: Markdown {
                    body: "# Preview".into(),
                    frontmatter: vec![desktop::markdown::FrontmatterField {
                        name: "title".into(),
                        value: "An example title".into(),
                    }],
                    diagnostics: vec![lsp_types::Diagnostic {
                        range: lsp_types::Range {
                            start: lsp_types::Position::new(5, 0),
                            end: lsp_types::Position::new(5, 121),
                        },
                        severity: Some(DiagnosticSeverity::ERROR),
                        code: Some(NumberOrString::String("S101".into())),
                        message: "Line exceeds the 120-character limit".into(),
                        ..Default::default()
                    }],
                },
            },
        );
        dioxus::html::set_event_converter(Box::new(SerializedHtmlEventConverter));
        let button = dom
            .rebuild_to_vec()
            .edits
            .into_iter()
            .find_map(|edit| match edit {
                Mutation::NewEventListener { name, id } if name == "click" => Some(id),
                _ => None,
            })
            .expect("the field toggle should receive clicks");
        let collapsed = dioxus_ssr::render(&dom);
        assert!(collapsed.contains("YAML frontmatter"));
        assert!(collapsed.contains("# Preview"));
        assert!(collapsed.contains("File line 6 · Error S101"));
        assert!(!collapsed.contains("An example title"));

        let click = |dom: &mut VirtualDom| {
            let event = Rc::new(PlatformEventData::new(Box::new(
                SerializedMouseData::default(),
            )));
            dom.runtime()
                .handle_event("click", Event::new(event, true), button);
            dom.render_immediate_to_vec();
        };
        click(&mut dom);
        let opened = dioxus_ssr::render(&dom);
        assert!(opened.contains("aria-expanded=true"), "{opened}");
        assert!(opened.find("An example title").unwrap() < opened.find("# Preview").unwrap());

        click(&mut dom);
        assert!(!dioxus_ssr::render(&dom).contains("An example title"));
    }

    #[component]
    fn Pane(workspace: Workspace, missing: Vec<String>) -> Element {
        let refreshed = use_signal(|| Refreshed { count: 1, missing });
        let selected = use_signal(|| None::<PathBuf>);
        rsx! {
            Browser {
                workspace,
                view: View::Library,
                refreshed,
                media: Err::<MediaSource, _>("No media here".to_owned()),
                label: None,
                selected,
            }
        }
    }

    async fn library(root: &Path, missing: &[&str]) -> String {
        let workspace = Workspace::open(root, View::Library).unwrap();
        let missing = missing.iter().map(|&item| item.to_owned()).collect();
        let mut dom = VirtualDom::new_with_props(Pane, PaneProps { workspace, missing });
        dom.rebuild_in_place();
        dom.wait_for_suspense().await;
        while dioxus_ssr::render(&dom).contains("Loading…") {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::core::NoOpMutations);
        }
        dioxus_ssr::render(&dom)
    }

    #[component]
    fn Selected(workspace: Workspace, path: PathBuf) -> Element {
        use_context_provider(|| workspace);
        let _ = use_context_provider(|| Err::<MediaSource, _>("No media here".to_owned()));
        rsx! { Preview { path } }
    }

    #[test]
    fn only_markdown_offers_zed() {
        let root = tempfile::tempdir().unwrap();
        for (path, offered) in [
            ("sample/drafts/letter.md", true),
            ("sample/documents/letter.pdf", false),
        ] {
            let workspace = Workspace::open(root.path(), View::Projects).unwrap();
            let path = path.into();
            let mut dom = VirtualDom::new_with_props(Selected, SelectedProps { workspace, path });
            dom.rebuild_in_place();
            let html = dioxus_ssr::render(&dom);
            assert_eq!(html.contains("Open in Zed"), offered, "{html}");
        }
    }

    #[test]
    fn a_missing_zed_is_named() {
        let open = |script: &str| {
            let output = Command::new("sh").args(["-c", script]).output().unwrap();
            zed_problem(&output)
        };
        assert_eq!(open("exit 0"), None);
        let missing = open("echo 'no application with bundle identifier dev.zed.Zed.' >&2; exit 1");
        assert!(missing.unwrap().starts_with("Zed is not installed."));
        let other = open("echo 'The file cannot be opened.' >&2; exit 1").unwrap();
        assert_eq!(
            other,
            "Zed could not open this file. The file cannot be opened."
        );
    }

    #[tokio::test]
    async fn the_library_groups_files_by_firm_and_says_what_did_not_update() {
        let root = tempfile::tempdir().unwrap();
        let html = library(root.path(), &[]).await;
        assert!(html.contains("Open Sync to download them."), "{html}");
        assert!(!html.contains("Not updated"), "{html}");

        for folder in [".firm/sample-firm", ".firm-library/sample-firm"] {
            let folder = root.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("README.md"), "Synthetic").unwrap();
        }
        let html = library(root.path(), &["Firm `sample-firm` has local edits"]).await;
        for text in [
            "<h2>Library</h2>",
            "<h3>sample-firm</h3>",
            "<span>Rules</span>",
            "<span>Library</span>",
            "Not updated: Firm `sample-firm` has local edits",
        ] {
            assert!(html.contains(text), "{text}: {html}");
        }
    }
}
