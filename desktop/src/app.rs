//! The window and the `navigator` child process behind it.

mod chats;
mod files;

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use desktop::{files::FileView, site, ProjectState, Status, Watch};
use dioxus::desktop::tao::event::Event;
use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

const STYLE: &str = include_str!("app.css");
/// How long to wait before starting a watch that ended.
const RETRY: Duration = Duration::from_secs(30);

/// The running watch, so quitting the app also ends it.
static WATCH: Mutex<Option<Child>> = Mutex::new(None);

pub fn launch() {
    let window = WindowBuilder::new()
        .with_title("Navigator")
        .with_inner_size(LogicalSize::new(1120.0, 760.0))
        .with_min_inner_size(LogicalSize::new(600.0, 420.0));
    let config = Config::new()
        .with_window(window)
        .with_menu(None)
        .with_custom_event_handler(|event, _| {
            if matches!(event, Event::LoopDestroyed) {
                stop_watch();
            }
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
fn start_watch(host: &str) -> Result<UnboundedReceiver<String>> {
    stop_watch();
    let mut child = navigator()
        .args(["project", "watch", "--json", "--host", host])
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

/// The folder of Project checkouts, as Navigator's command selects it.
async fn workspace_root(host: Option<String>) -> Result<PathBuf, String> {
    let mut command = navigator();
    command.args(["project", "root"]);
    if let Some(host) = host {
        command.args(["--host", &host]);
    }
    let output = tokio::task::spawn_blocking(move || command.output())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("Navigator's command could not start: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches('\n')
        .into())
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
    Mail,
    Chats,
    Sync,
}

#[component]
fn App() -> Element {
    let host = use_signal(saved_site);
    let mut pane = use_signal(|| Pane::Files);
    let mut mail_opened = use_signal(|| false);
    rsx! {
        style { {STYLE} }
        main { class: "app-shell",
            header { class: "toolbar",
                h1 { "Navigator" }
                nav { aria_label: "Navigator views",
                    for (view, label) in [(Pane::Files, "Files"), (Pane::Mail, "Mail"), (Pane::Chats, "Chats"), (Pane::Sync, "Sync")] {
                        button {
                            key: "{label}",
                            aria_pressed: pane() == view,
                            onclick: move |_| {
                                if view == Pane::Mail {
                                    mail_opened.set(true);
                                }
                                pane.set(view);
                            },
                            "{label}"
                        }
                    }
                }
            }
            section {
                class: "app-pane",
                aria_label: "Files",
                hidden: pane() != Pane::Files,
                files::Browse { view: FileView::Files }
            }
            if mail_opened() {
                section {
                    class: "app-pane",
                    aria_label: "Mail",
                    hidden: pane() != Pane::Mail,
                    files::Browse { view: FileView::Mail }
                }
            }
            section { class: "app-pane", aria_label: "Chats", hidden: pane() != Pane::Chats, chats::Chats {} }
            section { class: "app-pane sync-pane", aria_label: "Sync", hidden: pane() != Pane::Sync,
                match host() {
                    Some(name) => rsx! { Sync { key: "{name}", name: name.clone(), host } },
                    None => rsx! { ChooseSite { host } },
                }
            }
        }
    }
}

#[component]
fn ChooseSite(host: Signal<Option<String>>) -> Element {
    let mut error = use_signal(|| None::<String>);
    rsx! {
        h1 { "Navigator" }
        p { "Enter your Navigator site. The app keeps your Projects in the shared folder each Firm chose." }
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
                    Ok(()) => host.set(Some(name)),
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
fn Sync(name: String, host: Signal<Option<String>>) -> Element {
    let mut status = use_signal(Status::default);
    let mut signing_in = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    let watched = name.clone();
    let mut watch = use_future(move || {
        let host = watched.clone();
        async move {
            loop {
                match start_watch(&host) {
                    Ok(mut lines) => {
                        while let Some(line) = lines.recv().await {
                            status.write().read(&line);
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
            on_change_site: move |()| {
                stop_watch();
                host.set(None);
            },
            on_sign_in: move |()| {
                let host = login_host.clone();
                async move {
                    signing_in.set(true);
                    notice.set(None);
                    match sign_in(host).await {
                        Ok(()) => watch.restart(),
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
    name: String,
    status: Status,
    signing_in: bool,
    notice: Option<String>,
    on_change_site: EventHandler<()>,
    on_sign_in: EventHandler<()>,
) -> Element {
    rsx! {
        header {
            h1 { "Navigator" }
            button {
                class: "quiet",
                aria_label: "Change site, now {name}",
                onclick: move |_| on_change_site.call(()),
                "{name}"
            }
        }
        p { role: "status", class: "headline", "{status.headline()}" }
        if let Some(message) = notice {
            p { role: "alert", class: "alert", "{message}" }
        }
        if matches!(status.watch, Watch::SignInRequired(_)) {
            button {
                disabled: signing_in,
                onclick: move |_| on_sign_in.call(()),
                if signing_in { "Finish in your browser…" } else { "Sign in" }
            }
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
                    if let Some(message) = &project.message {
                        small { "{message}" }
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
                name: "www.example.com",
                status,
                signing_in: false,
                notice: None,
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
    fn the_window_shows_the_folder_and_each_project() {
        let html = page(&[
            r#"{"event":"started","directories":["/synthetic/Example Team","/synthetic/Other Team"]}"#,
            r#"{"event":"project","code":"sample-divorce","state":"needs_attention","message":"no repository URL is visible"}"#,
            r#"{"event":"project","code":"sample-estate","state":"synced"}"#,
            r#"{"event":"project","code":"sample-litigation","state":"local_work","message":"kept local work, behind by 2"}"#,
            r#"{"event":"pass","projects":3}"#,
        ]);
        for text in [
            "1 Project needs attention",
            "/synthetic/Example Team",
            "/synthetic/Other Team",
            "Your edits kept",
            "no repository URL is visible",
        ] {
            assert!(html.contains(text), "{text}: {html}");
        }
        assert!(!html.contains("Sign in"), "{html}");
    }

    #[test]
    fn a_signed_out_person_is_offered_sign_in() {
        let html = page(&[r#"{"event":"sign_in_required","message":"expired"}"#]);
        assert!(html.contains("Sign in to keep syncing"), "{html}");
        assert!(html.contains(">Sign in</button>"), "{html}");
    }
}
