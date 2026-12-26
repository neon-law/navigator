//! The window and the `navigator` child process behind it.

mod chats;
mod files;
mod media;

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Local;
use desktop::files::View;
use desktop::{site, ProjectState, Status, Watch};
use dioxus::desktop::tao::event::Event;
use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;
use model::document_pointers::desktop_link_path;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::sync::watch;

const STYLE: &str = include_str!("app.css");
/// How long to wait before starting a watch that ended.
const RETRY: Duration = Duration::from_secs(30);

/// The running watch, so quitting the app also ends it.
static WATCH: Mutex<Option<Child>> = Mutex::new(None);

/// The file the last opened link names. It keeps a link that started the app
/// until the window is ready to show it.
static LINKED_FILE: LazyLock<watch::Sender<Option<PathBuf>>> =
    LazyLock::new(|| watch::Sender::new(None));

fn open_links<'a>(links: impl IntoIterator<Item = &'a str>) {
    if let Some(path) = links.into_iter().find_map(desktop_link_path) {
        LINKED_FILE.send_replace(Some(path));
    }
}

pub fn launch() {
    let window = WindowBuilder::new()
        .with_title("Navigator")
        .with_inner_size(LogicalSize::new(1120.0, 760.0))
        .with_min_inner_size(LogicalSize::new(600.0, 420.0));
    let config = Config::new()
        .with_window(window)
        .with_menu(None)
        .with_custom_event_handler(|event, _| match event {
            Event::LoopDestroyed => stop_watch(),
            Event::Opened { urls } => open_links(urls.iter().map(AsRef::as_ref)),
            _ => {}
        });
    LaunchBuilder::desktop().with_cfg(config).launch(App);
}

/// The CLI inside the app bundle, or the one on `PATH` in development.
fn navigator() -> Command {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources/bin/navigator")))
        .filter(|path| path.is_file());
    let mut command = Command::new(bundled.unwrap_or_else(|| "navigator".into()));
    // Finder starts apps without the shell's PATH, and the watch runs `jj`.
    let path = std::env::var("PATH").unwrap_or_default();
    command.env("PATH", format!("{path}:/opt/homebrew/bin:/usr/local/bin"));
    command.stdin(Stdio::null());
    command
}

fn stop_watch() {
    let child = WATCH.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Start the watch in place of any running one; the lines end when it does.
/// Without a host the command discovers sites from checkouts and saved sessions.
fn start_watch(host: Option<&str>) -> Result<UnboundedReceiver<String>> {
    stop_watch();
    let mut child = navigator()
        .args(["project", "watch", "--json", "--sync-on-stdin"])
        .args(host.iter().flat_map(|host| ["--host", host]))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Navigator's command could not start")?;
    let output = child.stdout.take().context("read the watch output")?;
    *WATCH.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
    let (send, receive) = unbounded_channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    Ok(receive)
}

/// Wake the existing watch. A closed pipe means it needs to be started again.
fn request_sync() -> Result<bool> {
    let mut watch = WATCH.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(input) = watch.as_mut().and_then(|child| child.stdin.as_mut()) else {
        return Ok(false);
    };
    match input.write_all(b"sync\n") {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(error).context("Request a sync"),
    }
}

fn site_file() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join("Library/Application Support/Navigator/site"))
}

fn saved_site() -> Option<String> {
    site(&std::fs::read_to_string(site_file()?).ok()?)
}

fn save_site(host: &str) -> Result<()> {
    let file = site_file().context("cannot locate the home directory")?;
    std::fs::create_dir_all(file.parent().context("settings folder")?)?;
    Ok(std::fs::write(file, host)?)
}

/// Run `navigator site login`, which opens the browser and waits for it.
async fn sign_in(host: String) -> Result<()> {
    let mut command = navigator();
    command.args(["site", "login", "--host", &host]);
    let output = tokio::task::spawn_blocking(move || command.output()).await??;
    anyhow::ensure!(
        output.status.success(),
        "Sign-in did not finish. Try again."
    );
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Files,
    Library,
    Chats,
    Sync,
}

#[derive(Clone, PartialEq)]
enum SyncMode {
    Automatic,
    Site(String),
    ChooseSite,
}

#[component]
fn App() -> Element {
    rsx! { Shell { site: saved_site() } }
}

#[component]
fn Shell(site: Option<String>) -> Element {
    let mut sync = use_signal(|| SyncMode::Automatic);
    let mut pane = use_signal(|| Pane::Chats);
    let mut status = use_signal(Status::default);
    let refreshed = use_memo(move || {
        let status = status.read();
        files::Refreshed {
            count: status.skill_refreshes,
            missing: status.missing_skills.clone(),
        }
    });
    // Each mode starts its own watch, so it starts from an empty status too.
    let mut switch = move |mode| {
        status.set(Status::default());
        sync.set(mode);
    };
    let mut selected = use_signal(|| None::<PathBuf>);
    let library_selected = use_signal(|| None::<PathBuf>);
    use_future(move || async move {
        let mut linked = LINKED_FILE.subscribe();
        loop {
            let path = linked.borrow_and_update().clone();
            if path.is_some() {
                selected.set(path);
                pane.set(Pane::Files);
            }
            if linked.changed().await.is_err() {
                return;
            }
        }
    });
    let automatic_key = "automatic";
    rsx! {
        style { {STYLE} }
        main { class: "app-shell",
            header { class: "toolbar",
                h1 { "Navigator" }
                nav { aria_label: "Navigator views",
                    for (view, label) in [(Pane::Chats, "Chats"), (Pane::Files, "Files"), (Pane::Library, "Library"), (Pane::Sync, "Sync")] {
                        button {
                            key: "{label}",
                            aria_pressed: pane() == view,
                            onclick: move |_| pane.set(view),
                            "{label}"
                        }
                    }
                }
            }
            section {
                class: "app-pane",
                aria_label: "Files",
                hidden: pane() != Pane::Files,
                files::Browse { view: View::Projects, refreshed, selected }
            }
            section { class: "app-pane", aria_label: "Library", hidden: pane() != Pane::Library,
                files::Browse { view: View::Library, refreshed, selected: library_selected }
            }
            section { class: "app-pane", aria_label: "Chats", hidden: pane() != Pane::Chats, chats::Chats {} }
            section { class: "app-pane sync-pane", aria_label: "Sync", hidden: pane() != Pane::Sync,
                match sync() {
                    SyncMode::Automatic => rsx! {
                        Sync {
                            key: "{automatic_key}",
                            name: None,
                            status,
                            on_site_required: move |()| switch(site.clone().map_or(SyncMode::ChooseSite, SyncMode::Site)),
                            on_change_site: |()| (),
                            on_signed_in: |()| (),
                        }
                    },
                    SyncMode::Site(name) => rsx! {
                        Sync {
                            key: "site-{name}",
                            name: Some(name.clone()),
                            status,
                            on_site_required: move |()| switch(SyncMode::ChooseSite),
                            on_change_site: move |()| switch(SyncMode::ChooseSite),
                            on_signed_in: move |()| switch(SyncMode::Automatic),
                        }
                    },
                    SyncMode::ChooseSite => rsx! {
                        ChooseSite { on_choose: move |name| switch(SyncMode::Site(name)) }
                    },
                }
            }
        }
    }
}

#[component]
fn ChooseSite(on_choose: EventHandler<String>) -> Element {
    let mut error = use_signal(|| None::<String>);
    rsx! {
        h1 { "Navigator" }
        p { "Enter your Navigator site. The app keeps your Projects in ~/Navigator." }
        form {
            onsubmit: move |event| {
                event.prevent_default();
                let typed = event.get_first("site");
                let Some(FormValue::Text(typed)) = typed else { return };
                let Some(name) = site(&typed) else {
                    error.set(Some("Enter a site such as www.example.com.".into()));
                    return;
                };
                match save_site(&name) {
                    Ok(()) => on_choose.call(name),
                    Err(failure) => error.set(Some(format!("{failure:#}"))),
                }
            },
            label { r#for: "site", "Site" }
            input { id: "site", name: "site", placeholder: "www.example.com", autofocus: true, spellcheck: false }
            if let Some(message) = error() {
                p { role: "alert", class: "alert", "{message}" }
            }
            button { r#type: "submit", "Continue" }
        }
    }
}

#[component]
fn Sync(
    name: Option<String>,
    mut status: Signal<Status>,
    on_site_required: EventHandler<()>,
    on_change_site: EventHandler<()>,
    on_signed_in: EventHandler<()>,
) -> Element {
    let mut signing_in = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    let watched = name.clone();
    let mut watch = use_future(move || {
        let host = watched.clone();
        async move {
            loop {
                match start_watch(host.as_deref()) {
                    Ok(mut lines) => {
                        while let Some(line) = lines.recv().await {
                            status.write().read(&line);
                            if status.peek().watch == Watch::SiteRequired {
                                stop_watch();
                                on_site_required.call(());
                                return;
                            }
                        }
                        status.write().stopped();
                    }
                    Err(error) => status.write().watch = Watch::Failed(format!("{error:#}")),
                }
                tokio::time::sleep(RETRY).await;
            }
        }
    });
    let login_host = name.clone();
    rsx! {
        StatusView {
            name,
            status: status(),
            signing_in: signing_in(),
            notice: notice(),
            on_sync_now: move |()| {
                notice.set(None);
                match request_sync() {
                    Ok(requested) => {
                        status.write().watch = Watch::Syncing;
                        if !requested {
                            watch.restart();
                        }
                    }
                    Err(error) => notice.set(Some(format!("{error:#}"))),
                }
            },
            on_change_site: move |()| {
                stop_watch();
                on_change_site.call(());
            },
            on_sign_in: move |()| {
                let host = status().sign_in_host.or(login_host.clone());
                let watching_all_sites = login_host.is_none();
                async move {
                    let Some(host) = host else { return };
                    signing_in.set(true);
                    notice.set(None);
                    match sign_in(host).await {
                        Ok(()) if watching_all_sites => watch.restart(),
                        Ok(()) => on_signed_in.call(()),
                        Err(error) => notice.set(Some(format!("{error:#}"))),
                    }
                    signing_in.set(false);
                }
            },
        }
    }
}

/// What the window shows once a site is chosen.
#[component]
fn StatusView(
    name: Option<String>,
    status: Status,
    signing_in: bool,
    notice: Option<String>,
    on_sync_now: EventHandler<()>,
    on_change_site: EventHandler<()>,
    on_sign_in: EventHandler<()>,
) -> Element {
    rsx! {
        header {
            h1 { "Navigator" }
            if let Some(name) = name {
                button {
                    class: "quiet",
                    aria_label: "Change site, now {name}",
                    onclick: move |_| on_change_site.call(()),
                    "{name}"
                }
            }
        }
        div { class: "sync-actions",
            p { role: "status", class: "headline", "{status.headline()}" }
            button {
                disabled: matches!(status.watch, Watch::Starting | Watch::Syncing | Watch::SignInRequired(_)),
                onclick: move |_| on_sync_now.call(()),
                "Sync now"
            }
        }
        if let Some(at) = status.last_synced {
            p { class: "sync-time",
                "Last synced "
                time { datetime: at.to_rfc3339(), {at.with_timezone(&Local).format("%b %-d, %Y at %-I:%M %p").to_string()} }
            }
        }
        if let Some(message) = notice {
            p { role: "alert", class: "alert", "{message}" }
        }
        if matches!(status.watch, Watch::SignInRequired(_)) {
            button {
                disabled: signing_in,
                onclick: move |_| on_sign_in.call(()),
                if signing_in {
                    "Finish in your browser…"
                } else if let Some(host) = &status.sign_in_host {
                    "Sign in to {host}"
                } else {
                    "Sign in"
                }
            }
        }
        for item in &status.missing_skills {
            p { key: "{item}", class: "alert", "Skills: {item}" }
        }
        for folder in status.folders.clone() {
            section { key: "{folder}", class: "folder",
                span { "{folder}" }
            }
        }
        ul {
            for (code , project) in status.projects.iter() {
                li { key: "{code}",
                    strong { "{code}" }
                    span { class: if project.state == ProjectState::NeedsAttention { "alert" }, "{project.state.label()}" }
                    small { {project.version_label()} }
                    if let Some(message) = &project.message {
                        small { "{message}" }
                    }
                }
            }
        }
        section { class: "pull-log", aria_labelledby: "changes-pulled",
            h2 { id: "changes-pulled", "Changes pulled" }
            if status.pulls.is_empty() {
                p { "No changes pulled yet." }
            } else {
                ul {
                    for (index, pull) in status.pulls.iter().enumerate() {
                        li { key: "{index}",
                            strong { "{pull.code}" }
                            time { datetime: pull.at.to_rfc3339(), {pull.at.with_timezone(&Local).format("%b %-d at %-I:%M %p").to_string()} }
                            small { {pull.change.label()} }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn Page(status: Status) -> Element {
        rsx! {
            StatusView {
                name: "www.example.com".to_owned(),
                status,
                signing_in: false,
                notice: None,
                on_sync_now: |()| (),
                on_change_site: |()| (),
                on_sign_in: |()| (),
            }
        }
    }

    fn page(lines: &[&str]) -> String {
        let mut status = Status::default();
        for line in lines {
            status.read(line);
        }
        let mut dom = VirtualDom::new_with_props(Page, PageProps { status });
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn a_successful_pull_shows_sync_controls_time_and_activity() {
        let html = page(&[
            r#"{"event":"checking"}"#,
            r#"{"event":"pulled","code":"sample-estate","change":{"kind":"downloaded","path":"documents/example.pdf"}}"#,
            r#"{"event":"project","code":"sample-estate","state":"synced"}"#,
            r#"{"event":"pass","projects":1}"#,
        ]);
        for text in [
            "Sync now",
            "Last synced",
            "<time datetime=",
            "Changes pulled",
            "Downloaded documents/example.pdf",
        ] {
            assert!(html.contains(text), "{html}");
        }
        assert!(!html.contains("disabled"), "{html}");
    }

    #[test]
    fn the_window_shows_the_folder_and_each_project() {
        let html = page(&[
            r#"{"event":"started","directories":["/synthetic/Example Team","/synthetic/Other Team"]}"#,
            r#"{"event":"project","code":"sample-divorce","state":"needs_attention","message":"no repository URL is visible"}"#,
            r#"{"event":"project","code":"sample-estate","state":"synced","navigator_version":"26.12.1"}"#,
            r#"{"event":"project","code":"sample-litigation","state":"local_work","message":"kept local work, behind by 2"}"#,
            r#"{"event":"pass","projects":3}"#,
        ]);
        for text in [
            "1 Project needs attention",
            "/synthetic/Example Team",
            "/synthetic/Other Team",
            "Your edits kept",
            "no repository URL is visible",
            "<small>Navigator 26.12.1</small>",
            "<small>Navigator version unknown</small>",
        ] {
            assert!(html.contains(text), "{text}: {html}");
        }
        assert!(!html.contains("Sign in"), "{html}");
    }

    #[test]
    fn the_app_opens_on_chats() {
        let mut dom = VirtualDom::new_with_props(
            Shell,
            ShellProps {
                site: Some("remembered.example.test".into()),
            },
        );
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        let pressed = html.split("aria-pressed=true>").nth(1).unwrap_or(&html);
        assert!(pressed.starts_with("Chats"), "{html}");
        assert!(html.contains(r#"aria-label="Files" hidden"#), "{html}");
        assert!(!html.contains(r#"aria-label="Chats" hidden"#), "{html}");
        assert!(html.contains("Starting…"), "{html}");
        assert!(!html.contains("remembered.example.test"), "{html}");
    }

    #[tokio::test]
    async fn an_opened_link_shows_its_file() {
        open_links([
            "https://www.example.com/",
            "navigator://files/sample/notes/a.md",
        ]);
        assert_eq!(*LINKED_FILE.borrow(), None);
        open_links(["navigator://files/sample-estate/documents/Work%20Product/memo.md"]);
        let mut dom = VirtualDom::new_with_props(Shell, ShellProps { site: None });
        dom.rebuild_in_place();
        let shown = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                dom.wait_for_work().await;
                dom.render_immediate(&mut dioxus::core::NoOpMutations);
                let html = dioxus_ssr::render(&dom);
                if html.contains(r#"aria-label="Chats" hidden"#) {
                    return html;
                }
            }
        })
        .await
        .expect("the link opens Files");
        assert!(!shown.contains(r#"aria-label="Files" hidden"#), "{shown}");
        LINKED_FILE.send_replace(None);
    }

    #[test]
    fn the_toolbar_offers_the_library() {
        let mut dom = VirtualDom::new_with_props(Shell, ShellProps { site: None });
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains(">Library</button>"), "{html}");
        assert!(html.contains(r#"aria-label="Library" hidden"#), "{html}");
    }

    #[test]
    fn a_signed_out_person_is_offered_sign_in() {
        let html = page(&[r#"{"event":"sign_in_required","message":"expired"}"#]);
        assert!(html.contains("Sign in to keep syncing"), "{html}");
        assert!(html.contains(">Sign in</button>"), "{html}");
        let html = page(&[
            r#"{"event":"sign_in_required","host":"https://two.example.com","message":"expired"}"#,
            r#"{"event":"skills","changes":0,"missing":["Firm rules need access"]}"#,
        ]);
        for text in [
            "Sign in to https://two.example.com",
            "Skills: Firm rules need access",
        ] {
            assert!(html.contains(text), "{html}");
        }
    }
}
