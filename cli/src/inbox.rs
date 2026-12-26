//! `navigator inbox` — the lawyer-mailbox processing backlog.
//!
//! Plan by default: listing and showing a message classify server-side and
//! record nothing. `--apply` records the classified route (idempotent),
//! posts the metadata-only Slack notice, and with `--outlook` moves the
//! Outlook copy to Archive after confirmed filing. The
//! classification itself lives behind the Navigator doors, so the CLI
//! cannot out-vote it, and nothing here sends anything.
//!
//! `inbox attachments` and `inbox process --dir` write a message's linked
//! attachments to a local directory through the same writer as
//! `mail attachments`; each file's digest must match the plan's.

use futures::{future::BoxFuture, FutureExt as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use reqwest::Method;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Subcommand)]
pub enum InboxAction {
    /// Preview a metadata-only Google Fi CSV using an explicit column mapping.
    ImportFi {
        #[arg(long)]
        file: std::path::PathBuf,
        #[arg(long)]
        mapping: std::path::PathBuf,
        /// Historical Fi account in E.164 form; it is never a live sender.
        #[arg(long)]
        account: String,
        #[arg(long)]
        brand: String,
        #[arg(long)]
        project: Option<String>,
        /// Write validated historical metadata; omitted means read-only preview.
        #[arg(long)]
        apply: bool,
        #[command(flatten)]
        host: crate::HostOpt,
    },
    /// Preview Project matches for unattributed email threads.
    AssignMatches {
        /// Preview mode. It also applies when this flag is omitted.
        #[arg(long)]
        dry_run: bool,
        /// Preview the configured mailbox and report only IDs and decisions.
        #[arg(long)]
        scheduled: bool,
        /// Print each decision-tree step that ran for every thread.
        #[arg(long)]
        explain: bool,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
    #[command(flatten)]
    Import(crate::inbox_import::InboxCmd),
    /// List the unprocessed lawyer-mailbox messages, oldest first.
    List {
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
    /// Match verified Calendar bookings and list due Legal Plan consultation follow-ups.
    PlanFollowUp {
        #[arg(long)]
        host: Option<String>,
    },
    /// Show one message's process plan, or with --apply, record it.
    Process {
        /// Inbox message id from `navigator inbox list`.
        message: Uuid,
        /// Record the classified route, notify the matter channel, and
        /// archive Outlook only after a NEF filing finishes; refusals fail in triage.
        #[arg(long)]
        apply: bool,
        /// Report the Gmail connector action needed to archive a processed message.
        #[arg(long, conflicts_with = "outlook")]
        gmail: Option<String>,
        /// Move an Outlook message ID into Archive after processing finishes.
        #[arg(long, requires = "apply")]
        outlook: Option<String>,
        /// On --apply, file an attributed message's attachments as internal
        /// documents of this kind. Without it, none file and the count shows.
        #[arg(long, value_parser = crate::parse_asset_kind)]
        kind: Option<String>,
        /// Also write the message's attachments into this directory.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
    /// List an email thread's messages and attachments with their filing
    /// state on a matter; with --confirm, file the ones not yet on file.
    File {
        /// Inbox conversation id: the last part of the thread's address.
        conversation: Uuid,
        /// Code of the matter to file to.
        #[arg(long)]
        project: String,
        /// The review revision the list printed. Files exactly that list.
        #[arg(long)]
        confirm: Option<String>,
        /// Document kind for the attachments still to file.
        #[arg(long, requires = "confirm", value_parser = crate::parse_asset_kind)]
        kind: Option<String>,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
    /// Write one message's attachments into a directory; records nothing.
    Attachments {
        /// Inbox message id from `navigator inbox list`.
        message: Uuid,
        /// Directory to write into, one file per attachment.
        #[arg(long)]
        dir: PathBuf,
        /// Only attachments whose filename matches this glob (`*`, `?`).
        #[arg(long)]
        only: Option<String>,
        /// Navigator host. Defaults to host in navigator.yaml.
        #[arg(long)]
        host: Option<String>,
    },
}

pub async fn run(action: InboxAction) -> ExitCode {
    finish(run_inner(action).await)
}

fn finish(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator inbox: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run_inner(action: InboxAction) -> Result<()> {
    match action {
        InboxAction::ImportFi {
            file,
            mapping,
            account,
            brand,
            project,
            apply,
            host,
        } => {
            crate::inbox_import::import_fi(crate::inbox_import::NewFiImport {
                file,
                mapping,
                account,
                brand,
                project,
                apply,
                host: host.host,
            })
            .await
        }

        InboxAction::Import(crate::inbox_import::InboxCmd::Import {
            source,
            mailbox,
            file,
            dir,
            project,
            dry_run,
            host,
        }) => {
            crate::inbox_import::import(crate::inbox_import::NewInboxImport {
                source,
                mailbox,
                files: file,
                dir,
                project,
                dry_run,
                host: host.host,
            })
            .await
        }
        InboxAction::AssignMatches {
            host,
            scheduled,
            explain,
            ..
        } => assign_matches(host.as_deref(), scheduled, explain).await,
        InboxAction::List { host } => list(host.as_deref()).await,
        InboxAction::PlanFollowUp { host } => plan_follow_up(host.as_deref()).await,
        InboxAction::Process {
            message,
            apply,
            gmail,
            outlook,
            kind,
            dir,
            host,
        } => {
            process(
                message,
                apply,
                outlook
                    .as_deref()
                    .map(Archive::Outlook)
                    .or_else(|| gmail.is_some().then_some(Archive::Gmail)),
                kind.as_deref(),
                dir.as_deref(),
                host.as_deref(),
            )
            .await
        }
        InboxAction::File {
            conversation,
            project,
            confirm,
            kind,
            host,
        } => {
            file_thread(
                conversation,
                &project,
                confirm.as_deref(),
                kind.as_deref(),
                host.as_deref(),
            )
            .await
        }
        InboxAction::Attachments {
            message,
            dir,
            only,
            host,
        } => {
            let (base, token) = crate::remote::resolve(host.as_deref())?;
            let view = plan(&base, &token, message).await?;
            download(&base, &token, &view, &dir, only.as_deref()).await
        }
    }
}

/// The backlog door: `GET /app/api/inbox/unprocessed`.
fn list_request(base: &str) -> (Method, String) {
    (Method::GET, format!("{base}/app/api/inbox/unprocessed"))
}

/// The process door: one constant-path POST. The plan (apply: false) and
/// the apply (apply: true) differ only in the request body — the parsed
/// message id is body data, never URL material.
fn process_request(base: &str) -> (Method, String) {
    (Method::POST, format!("{base}/app/api/inbox/process"))
}

/// The attachment door: one constant-path POST whose body names the
/// message and the asset.
fn attachment_request(base: &str) -> (Method, String) {
    (Method::POST, format!("{base}/app/api/inbox/attachment"))
}

/// The assign-matches preview uses a constant-path POST.
fn assign_matches_request(base: &str) -> (Method, String) {
    (Method::POST, format!("{base}/app/api/inbox/assign-matches"))
}

/// The body the process door reads: which message, and whether to record.
fn process_body(message: Uuid, apply: bool, kind: Option<&str>) -> serde_json::Value {
    let mut body = serde_json::json!({ "message": message, "apply": apply });
    if let Some(kind) = kind {
        body["kind"] = serde_json::json!(kind);
    }
    body
}

/// One message's plan, as the doors serve it. The body never travels.
#[derive(Debug, Deserialize)]
struct ProcessView {
    id: Uuid,
    channel: String,
    provider_message_id: Option<String>,
    external_address: String,
    subject: Option<String>,
    computed_route: String,
    computed_label: String,
    reason: String,
    recorded_route: Option<String>,
    recorded_at: Option<String>,
    #[serde(default)]
    recorded_nef_outcome: Option<String>,
    project_id: Option<Uuid>,
    #[serde(default)]
    attachments: Vec<AttachmentView>,
}

/// One linked attachment, as the plan lists it.
#[derive(Debug, Deserialize)]
struct AttachmentView {
    asset_id: Uuid,
    filename: String,
    sha256: String,
}

/// One thread's address-match proposal, as the door serves it. The
/// decision's `project_id` is set exactly when `decision` is `assigned`;
/// `reason` names why a thread stayed in the inbox.
#[derive(Debug, Deserialize)]
struct AssignMatchView {
    message: Uuid,
    from: String,
    subject: Option<String>,
    decision: MatchDecisionView,
    /// Absent from servers that predate the step log.
    #[serde(default)]
    steps: Vec<TriageStepView>,
    applied: bool,
}

/// One decision-tree step the door ran for a thread (LAW-748).
#[derive(Debug, Deserialize)]
struct TriageStepView {
    step: String,
    outcome: String,
    reason: Option<String>,
    project_id: Option<Uuid>,
    jurisdiction: Option<String>,
    court: Option<String>,
    sender_rule: Option<String>,
}

/// The `--explain` lines for one thread: one per step, in order.
fn explain_lines(steps: &[TriageStepView]) -> Vec<String> {
    use std::fmt::Write as _;
    if steps.is_empty() {
        return vec!["Steps        none reported by this server".to_owned()];
    }
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let mut line = format!(
                "{}{} {} -> {}",
                if index == 0 {
                    "Steps        "
                } else {
                    "             "
                },
                index + 1,
                step.step,
                step.outcome
            );
            if let Some(reason) = &step.reason {
                let _ = write!(line, " ({reason})");
            }
            if let Some(project) = step.project_id {
                let _ = write!(line, " matter {project}");
            }
            let tags: Vec<String> = [
                ("jurisdiction", &step.jurisdiction),
                ("court", &step.court),
                ("rule", &step.sender_rule),
            ]
            .into_iter()
            .filter_map(|(name, value)| value.as_ref().map(|v| format!("{name}={v}")))
            .collect();
            if !tags.is_empty() {
                let _ = write!(line, " [{}]", tags.join(" "));
            }
            line
        })
        .collect()
}

/// The decision the address-match made for one thread.
#[derive(Debug, Deserialize)]
struct MatchDecisionView {
    decision: String,
    project_id: Option<Uuid>,
    reason: Option<String>,
}

/// An apply's response: the recorded verdict plus the notice outcome.
#[derive(Debug, Deserialize)]
struct ProcessApplyView {
    result: ProcessView,
    route: String,
    route_label: String,
    recorded_at: String,
    already_recorded: bool,
    slack_notice: String,
    #[serde(default)]
    nef: Option<NefFiling>,
    #[serde(default)]
    attachments: AttachmentFiling,
    #[serde(default)]
    first_contact: Option<FirstContact>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum FirstContact {
    NeedsReview {
        reason: String,
        conflict_check_id: Option<Uuid>,
    },
    Draft {
        id: Uuid,
        conflict_check_id: Uuid,
        mailbox: String,
        body: String,
        gmail_draft_id: Option<String>,
    },
}

/// What filed from a non-NEF message's attachments on apply.
#[derive(Debug, Default, Deserialize)]
struct AttachmentFiling {
    filed: usize,
    unfiled: usize,
}

#[derive(Debug, Deserialize)]
struct NefFiling {
    outcome: String,
}

impl ProcessApplyView {
    fn require_completed_filing(&self) -> Result<()> {
        if self.route != "nef" {
            return Ok(());
        }
        let outcome = self.nef.as_ref().map(|filing| filing.outcome.as_str());
        match outcome {
            Some("filed" | "already_recorded" | "text_only") => Ok(()),
            Some(outcome) => Err(anyhow!(
                "NEF filing remains in triage: {outcome}; mailbox copy left in the inbox"
            )),
            None => Err(anyhow!(
                "NEF filing outcome is unconfirmed; mailbox copy left in the inbox"
            )),
        }
    }
}

async fn list(host: Option<&str>) -> Result<()> {
    let (base, token) = crate::remote::resolve(host)?;
    let (method, url) = list_request(&base);
    let request = reqwest::Client::new()
        .request(method, url)
        .bearer_auth(token);
    let contexts = ["read the inbox backlog", "read the inbox backlog response"];
    let text = door_text(request, "list", contexts).await?;
    let views: Vec<ProcessView> = serde_json::from_str(&text).context("parse the inbox backlog")?;
    if views.is_empty() {
        println!("The inbox backlog is empty.");
        return Ok(());
    }
    for view in views {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            view.id,
            view.computed_label,
            view.reason,
            view.external_address,
            view.subject.as_deref().unwrap_or_default(),
            view.recorded_nef_outcome.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

/// Preview the address and model matches for unattributed Inbox mail.
async fn assign_matches(host: Option<&str>, scheduled: bool, explain: bool) -> Result<()> {
    let (base, token) = crate::remote::resolve(host)?;
    let (method, url) = assign_matches_request(&base);
    let client = reqwest::Client::new();
    let mut body = serde_json::json!({ "apply": false });
    if scheduled {
        body["scheduled"] = true.into();
    }
    let mut printed = false;
    loop {
        let response = client
            .request(method.clone(), &url)
            .bearer_auth(&token)
            .json(&body)
            .timeout(std::time::Duration::from_secs(300))
            .send()
            .await
            .context("call the assign-matches door")?;
        let status = response.status();
        let next: Option<serde_json::Value> = response
            .headers()
            .get("x-navigator-next-cursor")
            .map(|value| serde_json::from_slice(value.as_bytes()))
            .transpose()
            .context("parse the assign-matches continuation")?;
        let text = response
            .text()
            .await
            .context("read the assign-matches response")?;
        if !status.is_success() {
            return Err(anyhow!("inbox assign-matches refused: {status} {text}"));
        }
        let views: Vec<AssignMatchView> =
            serde_json::from_str(&text).context("parse the assign-matches response")?;
        printed |= !views.is_empty();
        print_assignment_matches(&views, scheduled, explain);
        let Some(next) = next else { break };
        anyhow::ensure!(
            body.get("after") != Some(&next),
            "assign-matches continuation did not advance"
        );
        println!("Continuing with the next inbox batch.");
        body["after"] = next;
    }
    if printed {
        println!("Review each proposal and confirm the filing individually.");
    } else {
        println!("No unattributed inbox threads to review.");
    }
    Ok(())
}

fn print_assignment_matches(views: &[AssignMatchView], scheduled: bool, explain: bool) {
    for view in views {
        println!("Message      {}", view.message);
        if !scheduled {
            println!("From         {}", view.from);
            if let Some(subject) = &view.subject {
                println!("Subject      {subject}");
            }
        }
        match view.decision.decision.as_str() {
            "assigned" => println!(
                "Decision     assign to matter {}",
                view.decision
                    .project_id
                    .as_ref()
                    .map_or_else(|| "with no served project id".to_owned(), Uuid::to_string,)
            ),
            "proposed" => println!(
                "Decision     propose assignment to matter {} (lawyer confirms)",
                view.decision
                    .project_id
                    .as_ref()
                    .map_or_else(|| "with no served project id".to_owned(), Uuid::to_string,)
            ),
            "left_in_inbox" => match view.decision.reason.as_deref() {
                Some(reason) => println!("Decision     left in the inbox ({reason})"),
                None => println!("Decision     left in the inbox"),
            },
            "already_filed" => println!(
                "Decision     already filed on matter {}",
                view.decision
                    .project_id
                    .as_ref()
                    .map_or_else(|| "with no served project id".to_owned(), Uuid::to_string,)
            ),
            other => println!("Decision     {other}"),
        }
        let verb = if view.applied { "assigned" } else { "proposed" };
        println!("Applied      {verb}");
        if explain {
            for line in explain_lines(&view.steps) {
                println!("{line}");
            }
        }
        println!();
    }
}

fn print_plan(view: &ProcessView, apply: Option<&ProcessApplyView>) {
    println!("Message      {}", view.id);
    println!("Channel      {}", view.channel);
    println!("From         {}", view.external_address);
    if let Some(subject) = &view.subject {
        println!("Subject      {subject}");
    }
    if let Some(provider_message_id) = &view.provider_message_id {
        println!("Provider id  {provider_message_id}");
    }
    if let Some(project) = view.project_id {
        println!("Matter       {project}");
    }
    println!(
        "Route        {} ({})",
        view.computed_label, view.computed_route
    );
    println!("Because      {}", view.reason);
    for attachment in &view.attachments {
        println!(
            "Attachment   {}\tsha256:{}",
            attachment.filename, attachment.sha256
        );
    }
    if let Some(apply) = apply {
        let note = if apply.already_recorded {
            " (already recorded — overwritten with the same truth)"
        } else {
            ""
        };
        if view.recorded_at.is_some() {
            println!(
                "Recorded     {} ({}){}",
                apply.route_label, apply.route, note
            );
            println!("Recorded at  {}", apply.recorded_at);
        }
        println!("Slack notice {}", apply.slack_notice);
        if let Some(filing) = &apply.nef {
            println!("Filing       {}", filing.outcome);
        }
        if apply.attachments.filed > 0 {
            println!(
                "Attachments  {} filed as internal documents",
                apply.attachments.filed
            );
        }
        if apply.attachments.unfiled > 0 {
            println!(
                "Attachments  {} not filed; re-run with --apply --kind <kind> to file them",
                apply.attachments.unfiled
            );
        }
    } else {
        if let (Some(route), Some(recorded_at)) = (&view.recorded_route, &view.recorded_at) {
            println!("Recorded     {route} at {recorded_at}");
        }
        if let Some(outcome) = &view.recorded_nef_outcome {
            println!("Filing       {outcome}");
        }
    }
}

/// Read one message's plan from the process door; records nothing.
async fn plan(base: &str, token: &str, message: Uuid) -> Result<ProcessView> {
    let text = call_process(base, token, &process_body(message, false, None)).await?;
    serde_json::from_str(&text).context("parse the process plan")
}

async fn call_process(base: &str, token: &str, body: &serde_json::Value) -> Result<String> {
    let (method, url) = process_request(base);
    let request = reqwest::Client::new()
        .request(method, url)
        .bearer_auth(token)
        .json(body);
    let contexts = ["call the process door", "read the process response"];
    door_text(request, "process", contexts).await
}

/// Send one inbox door request and return its success body. `contexts` name
/// the send and the read when the transport fails; a refusal reads
/// `inbox {verb} refused: {status} {body}`.
async fn door_text(
    request: reqwest::RequestBuilder,
    verb: &str,
    [send, read]: [&'static str; 2],
) -> Result<String> {
    let response = crate::remote::send(request.timeout(std::time::Duration::from_secs(30)))
        .await
        .context(send)?;
    let status = response.status();
    let text = response.text().await.context(read)?;
    if !status.is_success() {
        return Err(anyhow!("inbox {verb} refused: {status} {text}"));
    }
    Ok(text)
}

/// An email thread's items and their state on one matter, as the door
/// serves them.
#[derive(Debug, Deserialize)]
struct ThreadReview {
    revision: String,
    messages: Vec<ThreadMessage>,
}

#[derive(Debug, Deserialize)]
struct ThreadMessage {
    message_id: Uuid,
    direction: String,
    occurred_at: String,
    state: String,
    attachments: Vec<ThreadAttachment>,
}

#[derive(Debug, Deserialize)]
struct ThreadAttachment {
    position: i64,
    filename: String,
    state: String,
}

const NOT_FILED: &str = "not_filed";

impl ThreadReview {
    fn attachments(&self) -> impl Iterator<Item = (&ThreadMessage, &ThreadAttachment)> {
        self.messages.iter().flat_map(|message| {
            message
                .attachments
                .iter()
                .map(move |attachment| (message, attachment))
        })
    }

    fn unfiled(&self) -> bool {
        self.messages
            .iter()
            .any(|message| message.state == NOT_FILED)
            || self
                .attachments()
                .any(|(_, attachment)| attachment.state == NOT_FILED)
    }
}

fn print_thread(review: &ThreadReview) {
    for message in &review.messages {
        println!(
            "Message      {}\t{}\t{}\t{}",
            message.message_id,
            message.occurred_at,
            message.direction,
            message.state.replace('_', " ")
        );
        for attachment in &message.attachments {
            println!(
                "Attachment   {}\t{}",
                attachment.filename,
                attachment.state.replace('_', " ")
            );
        }
    }
    println!("Revision     {}", review.revision);
}

/// Print the thread's list, or file it when `confirm` still names it.
async fn file_thread(
    conversation: Uuid,
    project: &str,
    confirm: Option<&str>,
    kind: Option<&str>,
    host: Option<&str>,
) -> Result<()> {
    let (base, token) = crate::remote::resolve(host)?;
    let client = reqwest::Client::new();
    let call = |body: serde_json::Value| {
        let request = client
            .post(format!("{base}/app/api/inbox/file-thread"))
            .bearer_auth(&token)
            .json(&body);
        async move {
            let contexts = ["call the file-thread door", "read the file-thread response"];
            let text = door_text(request, "file", contexts).await?;
            serde_json::from_str::<ThreadReview>(&text).context("parse the thread's filing list")
        }
    };
    let mut body = serde_json::json!({ "conversation": conversation, "project": project });
    let review = call(body.clone()).await?;
    let Some(confirm) = confirm else {
        print_thread(&review);
        if review.unfiled() {
            println!(
                "Next         navigator inbox file {conversation} --project {project} --confirm {}",
                review.revision
            );
        }
        return Ok(());
    };
    anyhow::ensure!(
        confirm == review.revision,
        "the thread changed since that list was printed; run the command without --confirm and review it again"
    );
    let mut kinds = Vec::new();
    for (message, attachment) in review.attachments() {
        if let Some(kind) = kind.filter(|_| attachment.state == NOT_FILED) {
            kinds.push(serde_json::json!({
                "message_id": message.message_id, "position": attachment.position, "kind": kind,
            }));
        }
    }
    body["approval"] = serde_json::json!({
        "review_revision": review.revision,
        "messages": review.messages.iter().map(|message| message.message_id).collect::<Vec<_>>(),
        "kinds": kinds,
    });
    print_thread(&call(body).await?);
    println!("Filing has started. Run the command without --confirm to check it.");
    Ok(())
}

/// Fetch the plan's attachments and write them into `dir`. Every name and
/// digest is checked before a byte is written: bytes that do not hash to
/// the digest the plan lists refuse the whole run.
async fn download(
    base: &str,
    token: &str,
    view: &ProcessView,
    dir: &Path,
    only: Option<&str>,
) -> Result<()> {
    use crate::mail::attachments::{
        checked_filename, disambiguate, format_report, glob_matches, write_reports,
        ExtractedAttachment,
    };
    let client = reqwest::Client::new();
    let mut fetched = Vec::new();
    for attachment in &view.attachments {
        let name = checked_filename(&attachment.filename)?;
        if only.is_some_and(|pattern| !glob_matches(pattern, &name)) {
            continue;
        }
        let (method, url) = attachment_request(base);
        let response = client
            .request(method, url)
            .bearer_auth(token)
            .json(&serde_json::json!({ "message": view.id, "asset": attachment.asset_id }))
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .context("call the attachment door")?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(anyhow!("inbox attachments refused: {status} {text}"));
        }
        let bytes = response.bytes().await.context("read the attachment")?;
        if model::documents::sha256_hex(&bytes) != attachment.sha256 {
            return Err(anyhow!(
                "{name} does not match the digest its message records; nothing was written"
            ));
        }
        fetched.push(ExtractedAttachment {
            name,
            bytes: bytes.to_vec(),
        });
    }
    if fetched.is_empty() {
        println!("No attachments matched; nothing was written");
        return Ok(());
    }
    for report in write_reports(dir, &disambiguate(fetched))? {
        println!("{}", format_report(&report));
    }
    Ok(())
}

/// The commands a dry run leaves the lawyer to choose from.
fn next_actions(view: &ProcessView, downloaded: bool) -> Vec<String> {
    let id = view.id;
    let mut actions = Vec::new();
    if view.attachments.is_empty() {
        actions.push(format!("navigator inbox process {id} --apply"));
        return actions;
    }
    if !downloaded {
        actions.push(format!("navigator inbox attachments {id} --dir <dir>"));
    }
    if view.project_id.is_some() {
        actions.push(format!(
            "navigator inbox process {id} --apply --kind <kind>"
        ));
    } else {
        actions.push(format!(
            "navigator inbox process {id} --apply  (attachments file once the conversation has a matter)"
        ));
    }
    actions
}

enum Archive<'a> {
    Gmail,
    Outlook(&'a str),
}

/// The lawyer's own mailbox: the connected account in use, a script in tests.
trait LawyerMailbox: Sync {
    /// Save the unsent first-contact reply and return its Gmail draft id.
    fn draft<'a>(
        &'a self,
        id: Uuid,
        source: &'a str,
        member: &'a str,
        mailbox: &'a str,
        body: &'a str,
    ) -> BoxFuture<'a, Result<String>>;

    /// Move the recorded Outlook message to Archive.
    fn archive<'a>(
        &'a self,
        site: (&'a str, &'a str),
        project: Uuid,
        reference: &'a str,
        recorded_id: &'a str,
    ) -> BoxFuture<'a, Result<()>>;
}

struct Connected;

impl LawyerMailbox for Connected {
    fn draft<'a>(
        &'a self,
        id: Uuid,
        source: &'a str,
        member: &'a str,
        mailbox: &'a str,
        body: &'a str,
    ) -> BoxFuture<'a, Result<String>> {
        crate::mail::save_plan_first_contact(id, source, member, mailbox, body).boxed()
    }

    fn archive<'a>(
        &'a self,
        (base, token): (&'a str, &'a str),
        project: Uuid,
        reference: &'a str,
        recorded_id: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        crate::mail::archive_outlook(base, token, project, reference, recorded_id).boxed()
    }
}

async fn process(
    message: Uuid,
    apply: bool,
    archive: Option<Archive<'_>>,
    kind: Option<&str>,
    dir: Option<&Path>,
    host: Option<&str>,
) -> Result<()> {
    process_with(&Connected, message, apply, archive, kind, dir, host).await
}

async fn process_with(
    lawyer: &dyn LawyerMailbox,
    message: Uuid,
    apply: bool,
    archive: Option<Archive<'_>>,
    kind: Option<&str>,
    dir: Option<&Path>,
    host: Option<&str>,
) -> Result<()> {
    let (base, token) = crate::remote::resolve(host)?;
    if !apply {
        let view = plan(&base, &token, message).await?;
        print_plan(&view, None);
        if let Some(dir) = dir {
            download(&base, &token, &view, dir, None).await?;
        }
        println!("Dry run — nothing recorded. Next:");
        for action in next_actions(&view, dir.is_some()) {
            println!("  {action}");
        }
        return Ok(());
    }
    let text = call_process(&base, &token, &process_body(message, true, kind)).await?;
    let apply_view: ProcessApplyView =
        serde_json::from_str(&text).context("parse the process response")?;
    print_plan(&apply_view.result, Some(&apply_view));
    if let Some(dir) = dir {
        download(&base, &token, &apply_view.result, dir, None).await?;
    }
    apply_view.require_completed_filing()?;
    if let Some(contact) = &apply_view.first_contact {
        finish_first_contact(lawyer, &base, &token, &apply_view.result, contact).await?;
        if matches!(
            contact,
            FirstContact::Draft {
                gmail_draft_id: None,
                ..
            }
        ) {
            let text = call_process(&base, &token, &process_body(message, true, kind)).await?;
            let filed: ProcessApplyView = serde_json::from_str(&text)?;
            if filed.result.recorded_at.is_none() {
                return Err(anyhow!(
                    "the reply is saved unsent and the message remains in inbox triage"
                ));
            }
        }
    }
    match archive {
        Some(Archive::Gmail) => {
            return Err(anyhow!(
                "Recording succeeded; remove INBOX with the Gmail connector or archive in Gmail. The CLI's Gmail grant does not permit label changes."
            ));
        }
        Some(Archive::Outlook(reference)) => {
            anyhow::ensure!(
                apply_view.attachments.unfiled == 0,
                "Recording succeeded; file the remaining attachments before archiving Outlook."
            );
            let project = apply_view
                .result
                .project_id
                .context("Recording succeeded; Outlook archive requires an attributed Project.")?;
            let recorded_id = apply_view.result.provider_message_id.as_deref().context(
                "Recording succeeded; Outlook archive needs a recorded Internet Message ID.",
            )?;
            lawyer
                .archive((&base, &token), project, reference, recorded_id)
                .await
                .context("Recording succeeded; archiving the Outlook copy failed")?;
            println!("Moved the Outlook message to Archive.");
        }
        None => println!("No mailbox copy requested for archive."),
    }
    Ok(())
}

async fn first_contact_service(
    base: &str,
    token: &str,
    action: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value> {
    let request = crate::remote::authenticated_client_builder(base)?
        .build()?
        .post(format!("{base}/app/api/inbox/plan-first-contact/{action}"))
        .bearer_auth(token)
        .json(&body);
    let text = door_text(
        request,
        action,
        ["reach the inbox service", "read the inbox response"],
    )
    .await?;
    serde_json::from_str(&text).context("read the first-contact result")
}

async fn finish_first_contact(
    lawyer: &dyn LawyerMailbox,
    base: &str,
    token: &str,
    message: &ProcessView,
    contact: &FirstContact,
) -> Result<()> {
    let (id, conflict_check_id, mailbox, body, gmail_draft_id) = match contact {
        FirstContact::NeedsReview {
            reason,
            conflict_check_id,
        } => {
            if let Some(id) = conflict_check_id {
                println!("Conflict Check {id}");
            }
            return Err(anyhow!("{reason} The message remains in inbox triage."));
        }
        FirstContact::Draft {
            id,
            conflict_check_id,
            mailbox,
            body,
            gmail_draft_id,
        } => (id, conflict_check_id, mailbox, body, gmail_draft_id),
    };
    if let Some(draft) = gmail_draft_id {
        println!("Unsent Gmail draft {draft}. Conflict Check {conflict_check_id}.");
        return Ok(());
    }
    let source = message
        .provider_message_id
        .as_deref()
        .ok_or_else(|| anyhow!("the first-contact message has no Message-ID"))?;
    let reservation =
        first_contact_service(base, token, "draft", serde_json::json!({ "id": id })).await?;
    let Some(attempt) = reservation
        .get("attempt")
        .and_then(serde_json::Value::as_str)
    else {
        return Err(anyhow!(
            "the first-contact draft attempt is unavailable or in progress"
        ));
    };
    let draft = lawyer
        .draft(*id, source, &message.external_address, mailbox, body)
        .await?;
    first_contact_service(
        base,
        token,
        "draft",
        serde_json::json!({
            "id": id, "attempt": attempt, "gmail_draft_id": draft,
        }),
    )
    .await?;
    println!("Unsent Gmail draft {draft}. Conflict Check {conflict_check_id}.");
    Ok(())
}

async fn plan_follow_up(host: Option<&str>) -> Result<()> {
    let (base, token) = crate::remote::resolve(host)?;
    let result = first_contact_service(&base, &token, "reconcile", serde_json::json!({})).await?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    if result
        .get("calendar_checked")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err(anyhow!("the attorney's Calendar could not be checked"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        finish, list_request, process_body, process_request, run, InboxAction, ProcessApplyView,
    };
    use crate::credentials::{Credentials, HostCredential};
    use reqwest::Method;
    use uuid::Uuid;

    #[test]
    fn the_plan_reads_and_the_apply_posts() {
        let base = "https://navigator.example.test";
        let message = Uuid::from_u128(7);
        let (method, url) = list_request(base);
        assert_eq!(method, Method::GET);
        assert_eq!(url, format!("{base}/app/api/inbox/unprocessed"));

        // One constant-path door serves both the plan and the apply: the
        // parsed message id is body data, never URL material.
        let (method, url) = process_request(base);
        assert_eq!(method, Method::POST);
        assert_eq!(url, format!("{base}/app/api/inbox/process"));

        let body = process_body(message, false, None);
        assert_eq!(body["message"], serde_json::json!(message));
        assert_eq!(body["apply"], serde_json::json!(false));
        assert!(body.get("kind").is_none(), "no kind is sent unless named");

        let body = process_body(message, true, Some("exhibit"));
        assert_eq!(body["message"], serde_json::json!(message));
        assert_eq!(body["apply"], serde_json::json!(true));
        assert_eq!(body["kind"], serde_json::json!("exhibit"));
    }

    #[test]
    fn the_apply_response_parses_as_the_door_serves_it() {
        let json = r#"{
            "result": {
                "id": "00000000-0000-0000-0000-000000000007",
                "conversation_id": "00000000-0000-0000-0000-000000000001",
                "channel": "EMAIL",
                "provider_message_id": "<caf@example.test>",
                "external_address": "ecf@example.test",
                "subject": "Notice of Electronic Filing",
                "computed_route": "nef",
                "computed_label": "NEF",
                "reason": "the subject says NOTICE of ELECTRONIC FILING",
                "recorded_route": null,
                "recorded_at": null,
                "project_id": null,
                "occurred_at": "2026-10-31T12:00:00Z",
                "inserted_at": "2026-10-31T12:00:00Z"
            },
            "route": "nef",
            "route_label": "NEF",
            "reason": "the subject says NOTICE of ELECTRONIC FILING",
            "recorded_at": "2026-10-31T12:00:00Z",
            "already_recorded": false,
            "slack_notice": "notified"
        }"#;
        let apply: ProcessApplyView = serde_json::from_str(json).unwrap();
        assert_eq!(apply.route, "nef");
        assert_eq!(apply.route_label, "NEF");
        assert!(!apply.already_recorded);
        assert_eq!(apply.slack_notice, "notified");
        assert_eq!(apply.result.computed_route, "nef");
    }

    fn applied_response() -> serde_json::Value {
        serde_json::from_str(
            r#"{
            "result": {
                "id": "00000000-0000-0000-0000-000000000007",
                "conversation_id": "00000000-0000-0000-0000-000000000001",
                "channel": "email",
                "provider_message_id": "<caf@example.test>",
                "external_address": "ecf@example.test",
                "subject": "Notice of Electronic Filing",
                "computed_route": "nef",
                "computed_label": "NEF",
                "reason": "the subject says NOTICE of ELECTRONIC FILING",
                "recorded_route": "nef",
                "recorded_at": "2026-10-31T12:00:00Z",
                "project_id": null,
                "occurred_at": "2026-10-31T12:00:00Z",
                "inserted_at": "2026-10-31T12:00:00Z"
            },
            "route": "nef",
            "route_label": "NEF",
            "reason": "the subject says NOTICE of ELECTRONIC FILING",
            "recorded_at": "2026-10-31T12:00:00Z",
            "already_recorded": false,
            "nef": {"outcome": "filed"},
            "slack_notice": "no_project"
        }"#,
        )
        .unwrap()
    }

    /// Serve one canned HTTP response on a loopback port and return the base
    /// URL the verb should be pointed at. The verb opens exactly one request
    /// against it, so a single accept is the whole server.
    async fn serve_once(status_line: &str, body: String) -> String {
        serve_each(vec![(status_line.to_owned(), body.into_bytes())]).await
    }

    /// Serve the canned responses in order, one connection each.
    async fn serve_each(responses: Vec<(String, Vec<u8>)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for (status_line, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: \
                     {}\r\nconnection: close\r\n\r\n",
                    body.len(),
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(&body).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        format!("http://{addr}")
    }

    const ATTACHMENT_BYTES: &[u8] = b"%PDF-1.4 synthetic engagement letter";

    /// A triage plan listing one attachment whose digest is `sha256`.
    fn plan_with_attachment(sha256: &str) -> String {
        let mut plan: serde_json::Value = serde_json::from_str(PLAN_JSON).unwrap();
        plan["attachments"] = serde_json::json!([{
            "asset_id": "00000000-0000-0000-0000-000000000009",
            "filename": "engagement letter.pdf",
            "position": 0,
            "sha256": sha256,
        }]);
        plan.to_string()
    }

    #[tokio::test]
    async fn attachments_writes_each_listed_file_and_a_rerun_leaves_it_alone() {
        let out = tempfile::tempdir().unwrap();
        let plan = plan_with_attachment(&model::documents::sha256_hex(ATTACHMENT_BYTES));
        for _ in 0..2 {
            let base = serve_each(vec![
                ("200 OK".into(), plan.clone().into_bytes()),
                ("200 OK".into(), ATTACHMENT_BYTES.to_vec()),
            ])
            .await;
            let _credentials = stored_login(&base);
            let exit = run(InboxAction::Attachments {
                message: Uuid::from_u128(7),
                dir: out.path().to_path_buf(),
                only: None,
                host: Some(base),
            })
            .await;
            assert_eq!(exit, std::process::ExitCode::SUCCESS);
        }
        assert_eq!(
            std::fs::read(out.path().join("engagement letter.pdf")).unwrap(),
            ATTACHMENT_BYTES
        );
    }

    #[tokio::test]
    async fn bytes_that_miss_the_listed_digest_write_nothing() {
        let out = tempfile::tempdir().unwrap();
        let base = serve_each(vec![
            (
                "200 OK".into(),
                plan_with_attachment(&model::documents::sha256_hex(b"other bytes")).into_bytes(),
            ),
            ("200 OK".into(), ATTACHMENT_BYTES.to_vec()),
        ])
        .await;
        let _credentials = stored_login(&base);

        let error = super::process(
            Uuid::from_u128(7),
            false,
            None,
            None,
            Some(out.path()),
            Some(&base),
        )
        .await
        .unwrap_err()
        .to_string();

        assert!(error.contains("does not match the digest"), "{error}");
        assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn only_skips_unmatched_attachments_without_fetching_them() {
        let out = tempfile::tempdir().unwrap();
        // One response only: a fetch of the unmatched attachment would hang.
        let base = serve_once(
            "200 OK",
            plan_with_attachment(&model::documents::sha256_hex(ATTACHMENT_BYTES)),
        )
        .await;
        let _credentials = stored_login(&base);

        let exit = run(InboxAction::Attachments {
            message: Uuid::from_u128(7),
            dir: out.path().to_path_buf(),
            only: Some("*.docx".into()),
            host: Some(base),
        })
        .await;

        assert_eq!(exit, std::process::ExitCode::SUCCESS);
        assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_dry_run_names_the_next_commands() {
        let mut view: super::ProcessView = serde_json::from_str(PLAN_JSON).unwrap();
        assert_eq!(
            super::next_actions(&view, false),
            ["navigator inbox process 00000000-0000-0000-0000-000000000007 --apply"]
        );

        view = serde_json::from_str(&plan_with_attachment("00")).unwrap();
        let triage = super::next_actions(&view, false);
        assert!(triage[0].contains("inbox attachments"), "{triage:?}");
        assert!(triage[1].contains("once the conversation has a matter"));

        view.project_id = Some(Uuid::from_u128(3));
        let attributed = super::next_actions(&view, true);
        assert_eq!(attributed.len(), 1, "already downloaded: {attributed:?}");
        assert!(attributed[0].ends_with("--apply --kind <kind>"));
    }

    /// Store a login that only the current fixture can read.
    fn stored_login(base: &str) -> (crate::test_paths::Override, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigator.json");
        let mut creds = Credentials::default();
        creds.set(
            base,
            HostCredential {
                token: "synthetic-token".into(),
                person_email: Some("lawyer@neonlaw.com".into()),
                role: Some("lawyer".into()),
                expires_at: 1_900_000_000,
            },
        );
        crate::credentials::save(&path, &creds).unwrap();
        (
            crate::test_paths::Override::new(&crate::test_paths::CREDENTIALS, path),
            dir,
        )
    }

    const BACKLOG_JSON: &str = r#"[{
        "id": "00000000-0000-0000-0000-000000000007",
        "conversation_id": "00000000-0000-0000-0000-000000000001",
        "channel": "email",
        "provider_message_id": "<caf@example.test>",
        "external_address": "ecf@example.test",
        "subject": "Notice of Electronic Filing",
        "computed_route": "nef",
        "computed_label": "NEF",
        "reason": "the subject says NOTICE of ELECTRONIC FILING",
        "recorded_route": null,
        "recorded_at": null,
        "project_id": null,
        "occurred_at": "2026-10-31T12:00:00Z",
        "inserted_at": "2026-10-31T12:00:00Z"
    }]"#;

    /// The process door's plan response: one message's view, never an array.
    const PLAN_JSON: &str = r#"{
        "id": "00000000-0000-0000-0000-000000000007",
        "conversation_id": "00000000-0000-0000-0000-000000000001",
        "channel": "email",
        "provider_message_id": "<caf@example.test>",
        "external_address": "ecf@example.test",
        "subject": "Notice of Electronic Filing",
        "computed_route": "nef",
        "computed_label": "NEF",
        "reason": "the subject says NOTICE of ELECTRONIC FILING",
        "recorded_route": null,
        "recorded_at": null,
        "project_id": null,
        "occurred_at": "2026-10-31T12:00:00Z",
        "inserted_at": "2026-10-31T12:00:00Z"
    }"#;

    #[tokio::test]
    async fn list_prints_the_backlog_from_a_mocked_door() {
        let base = serve_once("200 OK", BACKLOG_JSON.to_owned()).await;
        let _credentials = stored_login(&base);

        let exit = run(InboxAction::List { host: Some(base) }).await;

        assert_eq!(exit, std::process::ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn a_plan_against_a_mocked_door_stops_dry() {
        let base = serve_once("200 OK", PLAN_JSON.to_owned()).await;
        let _credentials = stored_login(&base);

        let exit = run(InboxAction::Process {
            message: Uuid::from_u128(7),
            apply: false,
            gmail: None,
            outlook: None,
            kind: None,
            dir: None,
            host: Some(base),
        })
        .await;

        assert_eq!(exit, std::process::ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn an_apply_against_a_mocked_door_records_and_leaves_gmail_alone() {
        let apply_json = applied_response().to_string();
        let base = serve_once("200 OK", apply_json.clone()).await;
        let _credentials = stored_login(&base);

        let exit = run(InboxAction::Process {
            message: Uuid::from_u128(7),
            apply: true,
            gmail: None,
            outlook: None,
            kind: None,
            dir: None,
            host: Some(base),
        })
        .await;

        assert_eq!(exit, std::process::ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn triage_and_unconfirmed_filings_fail_before_archiving_gmail() {
        for outcome in [
            Some("no_project"),
            Some("not_a_notice"),
            Some("no_case_number"),
            Some("future_unknown"),
            None,
        ] {
            let mut response = applied_response();
            response["nef"] = outcome.map_or(
                serde_json::Value::Null,
                |outcome| serde_json::json!({"outcome": outcome}),
            );
            let base = serve_once("200 OK", response.to_string()).await;
            let _credentials = stored_login(&base);
            let error = super::process(
                Uuid::from_u128(7),
                true,
                Some(super::Archive::Gmail),
                None,
                None,
                Some(&base),
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("NEF filing"),
                "the filing gate refuses before any Gmail adapter: {error}"
            );
            assert!(error.contains("mailbox copy left in the inbox"));
        }
    }

    #[tokio::test]
    async fn gmail_archive_explains_the_connector_action_after_recording() {
        let base = serve_once("200 OK", applied_response().to_string()).await;
        let _credentials = stored_login(&base);
        let error = super::process(
            Uuid::from_u128(7),
            true,
            Some(super::Archive::Gmail),
            None,
            None,
            Some(&base),
        )
        .await
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("Recording succeeded"));
        assert!(message.contains("remove INBOX with the Gmail connector"));
    }

    #[tokio::test]
    async fn a_refusing_door_fails_the_verb() {
        let base = serve_once("403 Forbidden", r#"{"error":"denied"}"#.to_owned()).await;
        let _credentials = stored_login(&base);

        let exit = run(InboxAction::Process {
            message: Uuid::from_u128(7),
            apply: false,
            gmail: None,
            outlook: None,
            kind: None,
            dir: None,
            host: Some(base),
        })
        .await;

        assert_eq!(exit, std::process::ExitCode::FAILURE);
    }

    #[test]
    fn finish_reports_a_failed_run() {
        let exit = finish(Err(anyhow::anyhow!("synthetic failure")));
        assert_eq!(exit, std::process::ExitCode::FAILURE);
    }

    #[test]
    fn the_assign_matches_view_reads_as_the_door_serves_it() {
        let (method, url) = super::assign_matches_request("https://navigator.example.test");
        assert_eq!(method, Method::POST);
        assert_eq!(
            url,
            "https://navigator.example.test/app/api/inbox/assign-matches"
        );

        let views: Vec<super::AssignMatchView> = serde_json::from_str(
            r#"[{
                "message": "00000000-0000-0000-0000-000000000007",
                "conversation_id": "00000000-0000-0000-0000-000000000001",
                "from": "client@example.com",
                "subject": "Retainer",
                "decision": {
                    "decision": "assigned",
                    "project_id": "00000000-0000-0000-0000-000000000003"
                },
                "applied": false
            }, {
                "message": "00000000-0000-0000-0000-000000000008",
                "conversation_id": "00000000-0000-0000-0000-000000000002",
                "from": "efiling-notice@courts.example.test",
                "subject": null,
                "decision": {"decision": "left_in_inbox", "reason": "no_match"},
                "applied": false
            }]"#,
        )
        .unwrap();
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].decision.decision, "assigned");
        assert_eq!(views[0].decision.project_id, Some(Uuid::from_u128(3)));
        assert!(!views[0].applied);
        assert_eq!(views[1].decision.decision, "left_in_inbox");
        assert_eq!(views[1].decision.reason.as_deref(), Some("no_match"));
        assert!(views[1].decision.project_id.is_none());
        assert!(!views[1].applied);
    }

    #[test]
    fn explain_prints_each_step_in_order() {
        let steps: Vec<super::TriageStepView> = serde_json::from_str(
            r#"[
                {"step": "address_match", "outcome": "continue", "reason": "no_sender_person",
                 "project_id": null, "jurisdiction": null, "court": null, "sender_rule": null},
                {"step": "jev_full", "outcome": "proposed", "reason": null,
                 "project_id": "00000000-0000-0000-0000-000000000003",
                 "jurisdiction": "NV", "court": "second_judicial_district_court",
                 "sender_rule": "washoe_eflex"}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            super::explain_lines(&steps),
            [
                "Steps        1 address_match -> continue (no_sender_person)",
                "             2 jev_full -> proposed matter 00000000-0000-0000-0000-000000000003 \
                 [jurisdiction=NV court=second_judicial_district_court rule=washoe_eflex]",
            ]
        );
        assert_eq!(
            super::explain_lines(&[]),
            ["Steps        none reported by this server"]
        );
    }

    #[tokio::test]
    async fn assign_matches_follows_the_continuation_cursor() {
        use wiremock::matchers::{body_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let cursor = serde_json::json!(["2026-01-01T00:00:00Z", Uuid::nil()]);
        Mock::given(method("POST"))
            .and(path("/app/api/inbox/assign-matches"))
            .and(body_json(
                serde_json::json!({"apply": false, "scheduled": true}),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("x-navigator-next-cursor", cursor.to_string())
                    .set_body_json(serde_json::json!([])),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/inbox/assign-matches"))
            .and(body_json(
                serde_json::json!({"apply": false, "scheduled": true, "after": cursor}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .expect(1)
            .mount(&server)
            .await;
        let base = server.uri();
        let _credentials = stored_login(&base);

        let result = super::assign_matches(Some(&base), true, false).await;

        result.unwrap();
        server.verify().await;
    }

    #[tokio::test]
    async fn assign_matches_prints_proposals_from_a_mocked_door() {
        let base = serve_once(
            "200 OK",
            r#"[
                {
                    "message": "00000000-0000-0000-0000-000000000007",
                    "conversation_id": "00000000-0000-0000-0000-000000000001",
                    "from": "client@example.com",
                    "subject": "Retainer",
                    "decision": {
                        "decision": "assigned",
                        "project_id": "00000000-0000-0000-0000-000000000003"
                    },
                    "applied": false
                },
                {
                    "message": "00000000-0000-0000-0000-000000000008",
                    "conversation_id": "00000000-0000-0000-0000-000000000002",
                    "from": "stranger@example.com",
                    "subject": null,
                    "decision": {"decision": "left_in_inbox", "reason": "no_sender_person"},
                    "applied": false
                }
            ]"#
            .to_owned(),
        )
        .await;
        let _credentials = stored_login(&base);

        let exit = run(InboxAction::AssignMatches {
            dry_run: true,
            scheduled: false,
            explain: true,
            host: Some(base),
        })
        .await;

        assert_eq!(exit, std::process::ExitCode::SUCCESS);
    }

    /// A scheduled run's log carries neither sender nor subject.
    #[tokio::test]
    async fn a_scheduled_assignment_pass_prints_its_decisions() {
        let row = serde_json::json!([{
            "message": Uuid::from_u128(7), "conversation_id": Uuid::from_u128(1),
            "from": "client@example.com", "subject": "Retainer",
            "decision": {"decision": "assigned", "project_id": Uuid::from_u128(3)},
            "applied": true
        }]);
        let base = serve_once("200 OK", row.to_string()).await;
        let _credentials = stored_login(&base);
        let exit = run(InboxAction::AssignMatches {
            dry_run: false,
            scheduled: true,
            explain: false,
            host: Some(base),
        })
        .await;
        assert_eq!(exit, std::process::ExitCode::SUCCESS);
    }

    /// A recorded, filed NEF apply response with `overrides` merged in.
    fn applied_with(overrides: &serde_json::Value) -> String {
        let mut response = applied_response();
        response["nef"] = serde_json::json!({"outcome": "filed"});
        for (key, value) in overrides.as_object().unwrap() {
            if key == "result" {
                for (field, value) in value.as_object().unwrap() {
                    response["result"][field] = value.clone();
                }
            } else {
                response[key] = value.clone();
            }
        }
        response.to_string()
    }

    /// A lawyer's mailbox that keeps what it was asked to do.
    #[derive(Default)]
    struct Kept(std::sync::Mutex<Vec<String>>);

    impl super::LawyerMailbox for Kept {
        fn draft<'a>(
            &'a self,
            _id: Uuid,
            source: &'a str,
            member: &'a str,
            mailbox: &'a str,
            body: &'a str,
        ) -> super::BoxFuture<'a, anyhow::Result<String>> {
            let kept = format!("draft {source} {member} {mailbox} {body}");
            self.0.lock().unwrap().push(kept);
            Box::pin(async { Ok("draft-9".to_owned()) })
        }

        fn archive<'a>(
            &'a self,
            _site: (&'a str, &'a str),
            _project: Uuid,
            reference: &'a str,
            recorded_id: &'a str,
        ) -> super::BoxFuture<'a, anyhow::Result<()>> {
            let kept = format!("archive {reference} {recorded_id}");
            self.0.lock().unwrap().push(kept);
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn an_attributed_outlook_message_is_archived_by_its_recorded_id() {
        let response = applied_with(&serde_json::json!({
            "result": {
                "project_id": Uuid::from_u128(3),
                "provider_message_id": "<recorded@example.test>"
            }
        }));
        let base = serve_once("200 OK", response).await;
        let _credentials = stored_login(&base);
        let kept = Kept::default();
        let archive = Some(super::Archive::Outlook("outlook-message"));
        let message = Uuid::from_u128(7);
        super::process_with(&kept, message, true, archive, None, None, Some(&base))
            .await
            .unwrap();
        assert_eq!(
            *kept.0.lock().unwrap(),
            ["archive outlook-message <recorded@example.test>"]
        );
    }

    /// The reply is saved unsent once, reported to the site, and the message
    /// leaves triage only when the site then records it.
    #[tokio::test]
    async fn a_saved_first_contact_draft_is_reported_and_must_leave_triage() {
        let contact = serde_json::json!({
            "status": "draft",
            "id": Uuid::from_u128(10),
            "conflict_check_id": Uuid::from_u128(9),
            "mailbox": "lawyer@example.test",
            "body": "Thank you for writing.",
            "gmail_draft_id": null
        });
        let applied = |recorded: serde_json::Value| {
            applied_with(&serde_json::json!({
                "route": "first_contact",
                "first_contact": contact,
                "result": {
                    "provider_message_id": "<inbound@example.test>",
                    "recorded_at": recorded
                }
            }))
        };
        let message = Uuid::from_u128(7);
        for (recorded, filed) in [
            (serde_json::json!("2026-12-01T00:00:00Z"), true),
            (serde_json::Value::Null, false),
        ] {
            let base = serve_each(
                [
                    applied(serde_json::Value::Null),
                    r#"{"attempt":"attempt-1"}"#.to_owned(),
                    "{}".to_owned(),
                    applied(recorded),
                ]
                .map(|body| ("200 OK".to_owned(), body.into_bytes()))
                .to_vec(),
            )
            .await;
            let _credentials = stored_login(&base);
            let kept = Kept::default();
            let result =
                super::process_with(&kept, message, true, None, None, None, Some(&base)).await;
            assert_eq!(result.is_ok(), filed);
            if let Err(error) = result {
                assert!(error.to_string().contains("remains in inbox triage"));
            }
            let kept = kept.0.lock().unwrap();
            assert_eq!(kept.len(), 1);
            assert!(kept[0].starts_with("draft <inbound@example.test> "));
            assert!(kept[0].ends_with(" lawyer@example.test Thank you for writing."));
        }
    }

    /// Without a configured Gmail account the connected mailbox drafts
    /// nothing, and an unreachable site archives nothing.
    #[tokio::test]
    async fn the_connected_mailbox_needs_a_configured_account_and_a_site() {
        use super::LawyerMailbox as _;
        let base = "http://127.0.0.1:1";
        let _credentials = stored_login(base);
        let draft = super::Connected.draft(
            Uuid::nil(),
            "inbound@example.test",
            "client@example.test",
            "lawyer@example.test",
            "Body",
        );
        assert!(draft.await.is_err());
        let archive = super::Connected.archive((base, "synthetic"), Uuid::nil(), "message", "id");
        assert!(archive.await.is_err());
    }

    async fn apply_outlook(response: String) -> anyhow::Result<()> {
        let base = serve_once("200 OK", response).await;
        let _credentials = stored_login(&base);
        super::process(
            Uuid::from_u128(7),
            true,
            Some(super::Archive::Outlook("outlook-message")),
            Some("exhibit"),
            None,
            Some(&base),
        )
        .await
    }

    #[tokio::test]
    async fn outlook_archive_waits_for_filed_attachments_and_an_attributed_matter() {
        let unfiled = apply_outlook(applied_with(&serde_json::json!({
            "already_recorded": true,
            "attachments": {"filed": 1, "unfiled": 2}
        })))
        .await
        .unwrap_err()
        .to_string();
        assert!(
            unfiled.contains("file the remaining attachments"),
            "{unfiled}"
        );
        let unattributed = apply_outlook(applied_with(&serde_json::json!({})))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            unattributed.contains("attributed Project"),
            "{unattributed}"
        );
        let no_message_id = apply_outlook(applied_with(&serde_json::json!({
            "result": {"project_id": Uuid::from_u128(3), "provider_message_id": null}
        })))
        .await
        .unwrap_err()
        .to_string();
        assert!(
            no_message_id.contains("Internet Message ID"),
            "{no_message_id}"
        );
    }

    #[tokio::test]
    async fn first_contact_review_keeps_the_message_in_triage_and_a_saved_draft_finishes() {
        let review = applied_with(&serde_json::json!({
            "route": "first_contact",
            "first_contact": {
                "status": "needs_review",
                "reason": "The sender matches an adverse party.",
                "conflict_check_id": Uuid::from_u128(9)
            }
        }));
        let base = serve_once("200 OK", review).await;
        let _credentials = stored_login(&base);
        let error = super::process(Uuid::from_u128(7), true, None, None, None, Some(&base))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "The sender matches an adverse party. The message remains in inbox triage."
        );
        let drafted = applied_with(&serde_json::json!({
            "route": "first_contact",
            "first_contact": {
                "status": "draft",
                "id": Uuid::from_u128(10),
                "conflict_check_id": Uuid::from_u128(9),
                "mailbox": "lawyer@example.test",
                "body": "Thank you for writing.",
                "gmail_draft_id": "draft-1"
            }
        }));
        let base = serve_once("200 OK", drafted).await;
        let _credentials = stored_login(&base);
        super::process(Uuid::from_u128(7), true, None, None, None, Some(&base))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn plan_follow_up_requires_a_checked_calendar() {
        for (checked, expected) in [
            (true, std::process::ExitCode::SUCCESS),
            (false, std::process::ExitCode::FAILURE),
        ] {
            let base = serve_once(
                "200 OK",
                serde_json::json!({"calendar_checked": checked, "due": []}).to_string(),
            )
            .await;
            let _credentials = stored_login(&base);
            let exit = run(InboxAction::PlanFollowUp { host: Some(base) }).await;
            assert_eq!(exit, expected);
        }
    }

    #[tokio::test]
    async fn a_dry_run_with_a_directory_writes_the_listed_attachments() {
        let out = tempfile::tempdir().unwrap();
        let mut plan: serde_json::Value = serde_json::from_str(&plan_with_attachment(
            &model::documents::sha256_hex(ATTACHMENT_BYTES),
        ))
        .unwrap();
        plan["project_id"] = serde_json::json!(Uuid::from_u128(3));
        plan["recorded_route"] = serde_json::json!("nef");
        plan["recorded_at"] = serde_json::json!("2026-10-31T12:00:00Z");
        plan["recorded_nef_outcome"] = serde_json::json!("filed");
        let base = serve_each(vec![
            ("200 OK".into(), plan.to_string().into_bytes()),
            ("200 OK".into(), ATTACHMENT_BYTES.to_vec()),
        ])
        .await;
        let _credentials = stored_login(&base);
        let exit = run(InboxAction::Process {
            message: Uuid::from_u128(7),
            apply: false,
            gmail: None,
            outlook: None,
            kind: None,
            dir: Some(out.path().to_path_buf()),
            host: Some(base),
        })
        .await;
        assert_eq!(exit, std::process::ExitCode::SUCCESS);
        assert_eq!(
            std::fs::read(out.path().join("engagement letter.pdf")).unwrap(),
            ATTACHMENT_BYTES
        );
    }

    #[tokio::test]
    async fn every_match_decision_is_reported_unscheduled() {
        let project = Uuid::from_u128(3);
        let views = serde_json::json!([
            {"message": Uuid::from_u128(1), "from": "a@example.test", "subject": null,
             "decision": {"decision": "assigned", "project_id": null}, "applied": true},
            {"message": Uuid::from_u128(2), "from": "b@example.test", "subject": "Re",
             "decision": {"decision": "proposed", "project_id": project}, "applied": false},
            {"message": Uuid::from_u128(4), "from": "c@example.test", "subject": "Hi",
             "decision": {"decision": "proposed", "project_id": null}, "applied": false},
            {"message": Uuid::from_u128(5), "from": "d@example.test", "subject": "Hey",
             "decision": {"decision": "left_in_inbox", "reason": null}, "applied": false},
            {"message": Uuid::from_u128(7), "from": "f@example.test", "subject": "Filed",
             "decision": {"decision": "already_filed", "project_id": project}, "applied": false},
            {"message": Uuid::from_u128(8), "from": "g@example.test", "subject": null,
             "decision": {"decision": "already_filed", "project_id": null}, "applied": false},
            {"message": Uuid::from_u128(6), "from": "e@example.test", "subject": "Yo",
             "decision": {"decision": "deferred"}, "applied": false}
        ]);
        let base = serve_once("200 OK", views.to_string()).await;
        let _credentials = stored_login(&base);
        super::assign_matches(Some(&base), false, false)
            .await
            .unwrap();
        let empty = serve_once("200 OK", "[]".into()).await;
        let _credentials = stored_login(&empty);
        super::assign_matches(Some(&empty), false, false)
            .await
            .unwrap();
        let refused = serve_once("500 Internal Server Error", "{}".into()).await;
        let _credentials = stored_login(&refused);
        let error = super::assign_matches(Some(&refused), false, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("assign-matches refused: 500"), "{error}");
    }

    /// A first-contact reply with no saved Gmail draft needs the inbound
    /// Message-ID and a reserved attempt before anything is drafted.
    #[tokio::test]
    async fn a_first_contact_draft_needs_a_message_id_and_a_reserved_attempt() {
        let contact = serde_json::json!({
            "status": "draft",
            "id": Uuid::from_u128(10),
            "conflict_check_id": Uuid::from_u128(9),
            "mailbox": "lawyer@example.test",
            "body": "Thank you for writing.",
            "gmail_draft_id": null
        });
        let out = tempfile::tempdir().unwrap();
        let unidentified = applied_with(&serde_json::json!({
            "route": "first_contact",
            "first_contact": contact,
            "result": {"provider_message_id": null, "subject": null}
        }));
        let base = serve_once("200 OK", unidentified).await;
        let _credentials = stored_login(&base);
        let message = Uuid::from_u128(7);
        let error = super::process(message, true, None, None, Some(out.path()), Some(&base))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, "the first-contact message has no Message-ID");

        let drafted = applied_with(&serde_json::json!({
            "route": "first_contact",
            "first_contact": contact
        }));
        let base = serve_each(vec![
            ("200 OK".into(), drafted.into_bytes()),
            ("200 OK".into(), b"{}".to_vec()),
        ])
        .await;
        let _credentials = stored_login(&base);
        let error = super::process(message, true, None, None, None, Some(&base))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "the first-contact draft attempt is unavailable or in progress"
        );
    }

    #[tokio::test]
    async fn a_refused_attachment_writes_nothing() {
        let out = tempfile::tempdir().unwrap();
        let plan = plan_with_attachment(&model::documents::sha256_hex(ATTACHMENT_BYTES));
        let base = serve_each(vec![
            ("200 OK".into(), plan.into_bytes()),
            ("403 Forbidden".into(), b"{}".to_vec()),
        ])
        .await;
        let _credentials = stored_login(&base);
        let exit = run(InboxAction::Attachments {
            message: Uuid::from_u128(7),
            dir: out.path().to_path_buf(),
            only: None,
            host: Some(base),
        })
        .await;
        assert_eq!(exit, std::process::ExitCode::FAILURE);
        assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 0);
    }
}
