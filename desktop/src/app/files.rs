//! The macOS Files pane and its read-only Project file previews.

use std::io;
use std::path::{Path, PathBuf};

use desktop::files::{home_label, Entry, MediaKind, Preview as Contents, Workspace};
use desktop::markdown::Markdown;
use dioxus::prelude::*;
use lsp_types::{DiagnosticSeverity, NumberOrString};

use super::media::MediaSource;

fn workspace_root() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join("Navigator"))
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
            let opened = read_disk(move || Workspace::open(&root)).await?;
            let media = MediaSource::start(opened.clone())
                .await
                .map_err(|error| error.to_string());
            Ok::<_, String>((opened, media))
        }
    });

    rsx! {
        match &*workspace.read() {
            Some(Ok((opened, media))) => rsx! { Browser { workspace: opened.clone(), media: media.clone(), label } },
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
    media: Result<MediaSource, String>,
    label: Option<String>,
) -> Element {
    let selected = use_signal(|| None::<PathBuf>);
    let mut refresh = use_signal(|| 0_u64);
    use_context_provider(|| workspace);
    let _ = use_context_provider(|| media);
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
                        p { "Preview PDFs, videos and text files from the sidebar." }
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
}
