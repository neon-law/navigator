//! Live-fill Project coordinates in the current repository's `navigator.yaml`.

use std::path::Path;
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};

use crate::{
    projects::{manifest, surfaces},
    remote,
};

const KEYS: [&str; 6] = [
    "lawyer_dri",
    "client_dri",
    "private_slack_channel",
    "private_notion_page",
    "calendar_id",
    "drive_folder_id",
];

/// The coordinates `navigator project set` writes onto the live Project row
/// as well as, or instead of, `navigator.yaml`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LiveFields<'a> {
    /// `--calendar`: written to `project.calendar_id` and the live row.
    pub calendar_id: Option<&'a str>,
    /// `--drive-folder`: written to `project.drive_folder_id` and the live row.
    pub drive_folder_id: Option<&'a str>,
    /// `--booking-url`: written to the live row only. The client lens reads
    /// it from there; the repository has no use for it.
    pub booking_url: Option<&'a str>,
    /// `--description`: saved on the live Project.
    pub description: Option<&'a str>,
    pub timezone: Option<&'a str>,
    /// `--jurisdiction`: written to the live row only. The onboarding Clause
    /// binding (`project.onboarding_jurisdiction`) reads the live value at
    /// render time; the repository has no use for it.
    pub jurisdiction: Option<&'a str>,
    /// `--repository-url`: the Project's exact clone URL, written to the live
    /// row only and read back. `navigator.yaml` does not record it.
    pub repository_url: Option<&'a str>,
}

impl<'a> LiveFields<'a> {
    /// The same fields with `--drive-folder` replaced by its resolved id.
    fn with_drive_folder<'b>(self, drive_folder_id: Option<&'b str>) -> LiveFields<'b>
    where
        'a: 'b,
    {
        LiveFields {
            drive_folder_id,
            ..self
        }
    }
}

/// Everything one `navigator project set` invocation was asked to do, as
/// a single argument bundle — the LAW-213 flags pushed the bare parameter
/// list past `clippy::too_many_arguments`.
pub struct SetRequest<'a> {
    pub host_override: Option<&'a str>,
    pub project_override: Option<&'a str>,
    pub from_live: bool,
    pub apply_legal_plan: bool,
    pub supplied: [Option<&'a str>; 4],
    pub live_fields: LiveFields<'a>,
    pub firm: Option<&'a str>,
    pub brand: Option<&'a str>,
    pub dry_run: bool,
}

pub async fn run(request: SetRequest<'_>) -> ExitCode {
    let dry_run = request.dry_run;
    match set(request).await {
        Ok(changed) => {
            if dry_run {
                println!(
                    "dry run — nothing written; would update: {}",
                    changed.join(", ")
                );
            } else {
                println!("updated Project settings: {}", changed.join(", "));
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project set: {error:#}");
            ExitCode::from(1)
        }
    }
}

/// Refresh only the checkout manifest from its declared live Project.
pub(super) async fn refresh_from_live(dir: &Path) -> Result<()> {
    set_at(
        dir,
        SetRequest {
            host_override: None,
            project_override: None,
            from_live: true,
            apply_legal_plan: false,
            supplied: [None; 4],
            live_fields: LiveFields::default(),
            firm: None,
            brand: None,
            dry_run: false,
        },
    )
    .await?;
    Ok(())
}

async fn set(request: SetRequest<'_>) -> Result<Vec<String>> {
    set_at(Path::new("."), request).await
}

pub(super) async fn set_at(dir: &Path, request: SetRequest<'_>) -> Result<Vec<String>> {
    if let Some(url) = request.live_fields.repository_url {
        return set_repository_url(dir, &request, url).await;
    }
    if !request.from_live
        && !request.apply_legal_plan
        && request.firm.is_none()
        && request.brand.is_none()
        && request.supplied == [None; 4]
        && request.live_fields.description.is_some()
        && request.live_fields
            == (LiveFields {
                description: request.live_fields.description,
                ..LiveFields::default()
            })
    {
        let local = manifest::read(dir).unwrap_or_default();
        let (host, project) =
            manifest_target(&local, request.host_override, request.project_override)?;
        if !request.dry_run {
            let patch = live_patch(request.live_fields, None)?;
            patch_live_row(host, project, &patch, None).await?;
        }
        return Ok(vec!["live Project description".into()]);
    }
    // Scaffold and sync also await this path. Keep the manifest and its update state off their stacks.
    Box::pin(set_coordinates(dir, request)).await
}

/// `--repository-url` alone: write the live Project row's `repository_url`,
/// then read the row back and fail unless it records exactly that URL. No
/// checkout is needed when `--host` and the Project code are supplied.
async fn set_repository_url(
    dir: &Path,
    request: &SetRequest<'_>,
    url: &str,
) -> Result<Vec<String>> {
    anyhow::ensure!(
        !request.from_live
            && !request.apply_legal_plan
            && request.firm.is_none()
            && request.brand.is_none()
            && request.supplied == [None; 4]
            && request.live_fields
                == LiveFields {
                    repository_url: Some(url),
                    ..LiveFields::default()
                },
        "--repository-url is set on its own, without other Project settings"
    );
    let local = manifest::read(dir).unwrap_or_default();
    let (host, project) = manifest_target(&local, request.host_override, request.project_override)?;
    if let Some(refusal) = model::projects::recorded_repository_url_refusal(url, project, None) {
        anyhow::bail!("--repository-url: {refusal}");
    }
    if !request.dry_run {
        let (base, token) = remote::resolve(Some(host))?;
        let id = surfaces::resolve_project_id(&base, &token, project).await?;
        let client = remote::authenticated_client_builder(&base)?.build()?;
        let route = format!("{base}/app/api/projects/{id}");
        let response = client
            .patch(&route)
            .bearer_auth(&token)
            .json(&serde_json::json!({ "repository_url": url }))
            .send()
            .await
            .context("PATCH /app/api/projects/{id}")?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::ensure!(
            status.is_success(),
            "update live Project repository_url failed: {}",
            remote::server_error(status, &body)
        );
        let response = client
            .get(&route)
            .bearer_auth(&token)
            .send()
            .await
            .context("GET /app/api/projects/{id}")?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        anyhow::ensure!(
            status.is_success(),
            "read back live Project failed: {}",
            remote::server_error(status, &body)
        );
        let live: serde_json::Value =
            serde_json::from_str(&body).context("parse GET /app/api/projects/{id}")?;
        let recorded = live["repository_url"].as_str();
        anyhow::ensure!(
            recorded == Some(url),
            "the live Project records repository_url {} after the update, not the requested URL",
            recorded.unwrap_or("(none)")
        );
    }
    Ok(vec!["live Project repository_url".into()])
}

/// A reassignment needs both DRIs in the manifest; a throwaway checkout lacks
/// them, so take the missing ones from the live row.
async fn live_dris_for_reassignment(
    host: &str,
    project: &str,
    parsed: &manifest::Manifest,
    (reassigning, lawyer, client): (bool, Option<&str>, Option<&str>),
) -> Result<(Option<String>, Option<String>)> {
    let missing =
        |declared: &Option<String>| declared.as_deref().is_none_or(manifest::is_placeholder);
    if !reassigning
        || !((lawyer.is_none() && missing(&parsed.lawyer_dri))
            || (client.is_none() && missing(&parsed.client_dri)))
    {
        return Ok((None, None));
    }
    let (base, token) = remote::resolve(Some(host))?;
    let id = surfaces::resolve_project_id(&base, &token, project).await?;
    let live = surfaces::get_handles(&base, &token, id).await?;
    Ok((
        live.lawyer_dri.first().cloned(),
        live.client_dri.first().cloned(),
    ))
}

fn request_dris<'a>(request: &SetRequest<'a>) -> (bool, Option<&'a str>, Option<&'a str>) {
    (
        request.firm.is_some() && !request.from_live,
        request.supplied[0],
        request.supplied[1],
    )
}

#[allow(clippy::too_many_lines)] // One pass reads, plans, then writes every coordinate.
async fn set_coordinates(dir: &Path, request: SetRequest<'_>) -> Result<Vec<String>> {
    let SetRequest {
        host_override,
        project_override,
        from_live,
        apply_legal_plan,
        supplied,
        live_fields,
        firm,
        brand,
        dry_run,
    } = request;
    if firm.is_some() != brand.is_some() {
        return Err(anyhow!("--firm and --brand must be supplied together"));
    }
    let [lawyer_dri, client_dri, private_slack_channel, private_notion_page] = supplied;
    let clear_slack = private_slack_channel.is_some_and(clear_collaboration_coordinate);
    let clear_notion = private_notion_page.is_some_and(clear_collaboration_coordinate);
    let clear_providers = [(clear_slack, "slack"), (clear_notion, "notion")];

    let drive_folder = drive_folder_id(live_fields.drive_folder_id)?;
    let live_fields = live_fields.with_drive_folder(drive_folder.as_deref());
    let live_patch = live_patch(live_fields, private_slack_channel.filter(|_| !clear_slack))?;
    let path = dir.join(manifest::FILE);
    if let (Some(firm), Some(brand), false, Some(host), Some(project)) =
        (firm, brand, path.exists(), host_override, project_override)
    {
        // No manifest: the live row is the only thing to reassign.
        if !dry_run {
            remote::set_project_firm_brand(host, project, firm, brand).await?;
        }
        return Ok(vec!["live Project Firm and brand".into()]);
    }
    let contents = std::fs::read_to_string(&path).context("read navigator.yaml")?;
    let parsed = manifest::parse(&contents).map_err(|error| anyhow!(error))?;
    let (host, project) = manifest_target(&parsed, host_override, project_override)?;
    check_coordinate_request(
        &request,
        &parsed,
        project,
        clear_slack || clear_notion,
        live_patch.is_empty(),
    )?;
    if apply_legal_plan {
        return apply_manifest_plan(host, project, &parsed, dry_run).await;
    }
    let ownership = manifest_ownership(host, project, firm.zip(brand), from_live).await?;
    let live_dris =
        live_dris_for_reassignment(host, project, &parsed, request_dris(&request)).await?;
    let missing_dri =
        |declared: &Option<String>| declared.as_deref().is_none_or(manifest::is_placeholder);
    let values = [
        lawyer_dri.or_else(|| {
            live_dris
                .0
                .as_deref()
                .filter(|_| missing_dri(&parsed.lawyer_dri))
        }),
        client_dri.or_else(|| {
            live_dris
                .1
                .as_deref()
                .filter(|_| missing_dri(&parsed.client_dri))
        }),
        private_slack_channel.filter(|_| !clear_slack),
        private_notion_page.filter(|_| !clear_notion),
        live_fields.calendar_id,
        live_fields.drive_folder_id,
    ]
    .map(|value| value.map(|value| value.trim().to_string()));
    let ManifestValues {
        values,
        clear_calendar,
        clear_drive_folder,
        live_plan,
    } = prepare_manifest_values(
        host,
        project,
        &parsed,
        from_live,
        values,
        [clear_slack, clear_notion],
    )
    .await?;
    if values.iter().all(Option::is_none) && live_patch.is_empty() && firm.is_none() {
        return Err(anyhow!(
            "pass --from-live, a coordinate flag, or --firm with --brand"
        ));
    }
    let (mut updated, mut changed) = apply_manifest_values(
        &parsed,
        &contents,
        values,
        clear_calendar,
        clear_drive_folder,
    )?;
    if let Some((firm, brand)) = ownership {
        updated = apply_ownership(&parsed, updated, (firm, &brand), from_live, &mut changed)?;
    }
    if let (None, Some(name)) = (&parsed.legal_plan, live_plan) {
        updated = replace_project_key(&updated, "legal_plan", &name)?;
        changed.push("legal_plan".into());
    }
    validate_manifest_update(&path, &updated)?;
    clear_private_coordinates(host, project, clear_providers, dry_run, &mut changed).await?;

    if dry_run {
        // Everything past this point is a write: the manifest file, the live
        // row patch, the Firm reassignment. The plan names all of them and
        // stops, so the preview is exactly what a non-dry run would do.
        return Ok(dry_run_plan(changed, &live_patch, firm.is_some()));
    }
    if !live_patch.is_empty() {
        patch_live_row(host, project, &live_patch, drive_folder.as_deref()).await?;
        changed.extend(live_patch.keys().map(|key| format!("live Project {key}")));
    }
    if let (Some(firm), Some(brand)) = (firm, brand) {
        remote::set_project_firm_brand(host, project, firm, brand).await?;
        changed.push("live Project Firm and brand".into());
    }
    if !changed.is_empty() && updated != contents {
        write_manifest(&path, &updated)?;
    }
    if changed.is_empty() {
        changed.push("coordinates already current".to_string());
    }
    Ok(changed)
}

fn check_coordinate_request(
    request: &SetRequest<'_>,
    parsed: &manifest::Manifest,
    project: &str,
    clears_private: bool,
    live_patch_empty: bool,
) -> Result<()> {
    if clears_private {
        anyhow::ensure!(
            parsed.project.as_deref() == Some(project),
            "clear private coordinates on the Project named in navigator.yaml"
        );
        anyhow::ensure!(
            request.firm.is_none(),
            "clear private coordinates separately from ownership changes"
        );
    }
    if request.apply_legal_plan {
        anyhow::ensure!(
            !request.from_live
                && request.firm.is_none()
                && request.supplied.iter().all(Option::is_none)
                && live_patch_empty,
            "--apply-legal-plan cannot be combined with coordinate changes"
        );
    }
    Ok(())
}

struct ManifestValues {
    values: [Option<String>; 6],
    clear_calendar: bool,
    clear_drive_folder: bool,
    live_plan: Option<String>,
}

async fn prepare_manifest_values(
    host: &str,
    project: &str,
    parsed: &manifest::Manifest,
    from_live: bool,
    mut values: [Option<String>; 6],
    clear_private: [bool; 2],
) -> Result<ManifestValues> {
    // A clear drops the manifest key and sends the empty value only to the
    // live row, since Y016 refuses an empty manifest value.
    let clear_calendar = values[4].as_deref() == Some("");
    let clear_drive_folder = values[5].as_deref() == Some("");
    let live_plan = if from_live {
        fill_from_live(host, project, &mut values).await?
    } else {
        verify_requested_notion_page(host, project, parsed, values[3].as_deref()).await?;
        None
    };
    for (value, clear) in values[2..4].iter_mut().zip(clear_private) {
        if clear {
            *value = Some(manifest::NOT_PROVISIONED.into());
        }
    }
    if clear_calendar {
        values[4] = None;
    }
    if clear_drive_folder {
        values[5] = None;
    }
    Ok(ManifestValues {
        values,
        clear_calendar,
        clear_drive_folder,
        live_plan,
    })
}

async fn clear_private_coordinates(
    host: &str,
    project: &str,
    providers: [(bool, &str); 2],
    dry_run: bool,
    changed: &mut Vec<String>,
) -> Result<()> {
    for (_, provider) in providers.into_iter().filter(|(clear, _)| *clear) {
        if !dry_run {
            clear_private_collaboration(host, project, provider).await?;
        }
        changed.push(format!("live Project private {provider} reference"));
    }
    Ok(())
}

/// Copy the site's plan name into the enclosing Project manifest.
pub(crate) fn declare_legal_plan(dir: &Path, code: &str, name: Option<&str>) -> Result<()> {
    for root in dir.ancestors() {
        let path = root.join(manifest::FILE);
        if path.is_file() {
            let contents = std::fs::read_to_string(&path).context("read navigator.yaml")?;
            let parsed = manifest::parse(&contents).map_err(|error| anyhow!(error))?;
            anyhow::ensure!(
                parsed.project.as_deref() == Some(code),
                "the site returned a different Project"
            );
            let updated = match name {
                Some(name) => replace_project_key(&contents, "legal_plan", name)?,
                None => remove_project_key(&contents, "legal_plan"),
            };
            if updated != contents {
                validate_manifest_update(&path, &updated)?;
                write_manifest(&path, &updated)?;
            }
            return Ok(());
        }
        if root.join(".git").exists() || root.join(".jj").exists() {
            break;
        }
    }
    Err(anyhow!("this directory has no navigator.yaml"))
}

fn write_manifest(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;

    let dir = path.parent().context("find the manifest directory")?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged
        .as_file()
        .set_permissions(std::fs::metadata(path)?.permissions())?;
    staged.write_all(contents.as_bytes())?;
    staged.persist(path).context("write navigator.yaml")?;
    Ok(())
}

/// Record live ownership in the manifest as the explicit Firm and brand pair.
/// `project.host` is the firm's host and names no Brand, so it never changes.
fn apply_ownership(
    parsed: &manifest::Manifest,
    mut updated: String,
    (firm, brand): (uuid::Uuid, &str),
    from_live: bool,
    changed: &mut Vec<String>,
) -> Result<String> {
    let diff = ownership_diff(parsed, firm, brand);
    if from_live {
        diff.print();
    }
    let before = updated.clone();
    updated = replace_project_key(&updated, "firm", &firm.to_string())?;
    updated = replace_project_key(&updated, "brand", brand)?;
    if updated != before {
        changed.push("manifest Firm and brand".into());
    }
    Ok(updated)
}

/// What adopting the live Firm and brand would change in the manifest, as
/// `(manifest value, live value)` pairs; a key already current is `None`.
#[derive(Debug, PartialEq, Eq)]
struct OwnershipDiff {
    firm: Option<(String, String)>,
    brand: Option<(String, String)>,
}

fn ownership_diff(declared: &manifest::Manifest, firm: uuid::Uuid, brand: &str) -> OwnershipDiff {
    let pair = |old: Option<&str>, new: &str| (old.unwrap_or("none").to_owned(), new.to_owned());
    let declared_firm = declared.firm.as_deref();
    let firm_current = declared_firm
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .is_some_and(|id| id == firm);
    OwnershipDiff {
        firm: (!firm_current).then(|| pair(declared_firm, &firm.to_string())),
        brand: (declared.brand.as_deref() != Some(brand))
            .then(|| pair(declared.brand.as_deref(), brand)),
    }
}

impl OwnershipDiff {
    fn print(&self) {
        for (key, change) in [("firm", &self.firm), ("brand", &self.brand)] {
            if let Some((old, new)) = change {
                println!("  manifest {key}: {old} -> {new}");
            }
        }
    }
}

fn manifest_target<'a>(
    manifest: &'a manifest::Manifest,
    host_override: Option<&'a str>,
    project_override: Option<&'a str>,
) -> Result<(&'a str, &'a str)> {
    let host = host_override
        .or(manifest.host.as_deref())
        .ok_or_else(|| anyhow!("navigator.yaml must declare project.host or pass --host"))?;
    let project = project_override
        .or(manifest.project.as_deref())
        .ok_or_else(|| {
            anyhow!("navigator.yaml must declare project.name or pass a Project code")
        })?;
    Ok((host, project))
}

fn validate_manifest_update(path: &Path, contents: &str) -> Result<()> {
    let findings = manifest::lint_contents(path, contents);
    if let Some(finding) = findings.into_iter().find(|finding| !finding.warning) {
        return Err(anyhow!(
            "{} ({}): {}",
            finding.code,
            finding.line,
            finding.message
        ));
    }
    Ok(())
}

async fn apply_manifest_plan(
    host: &str,
    code: &str,
    declared: &manifest::Manifest,
    dry_run: bool,
) -> Result<Vec<String>> {
    let local_host = declared
        .host
        .as_deref()
        .context("navigator.yaml has no project.host")?;
    anyhow::ensure!(
        crate::credentials::base_url(host) == crate::credentials::base_url(local_host)
            && declared.project.as_deref() == Some(code),
        "--apply-legal-plan must target the Project named in navigator.yaml"
    );
    let Some(name) = declared.legal_plan.as_deref() else {
        return Ok(vec!["no Legal Plan declared".into()]);
    };
    let (base, token) = remote::resolve(Some(host))?;
    let project = surfaces::resolve_visible_project(&base, &token, code).await?;
    declared
        .check_live_ownership(project.firm_id, project.brand.as_deref())
        .map_err(anyhow::Error::msg)?;
    let firm = project.firm_id.context("live Project has no Firm")?;
    let brand = project.brand.context("live Project has no brand")?;
    let route = format!("{base}/app/api/projects/{}/legal-plan", project.id);
    let response = remote::authenticated_client_builder(&base)?
        .timeout(std::time::Duration::from_secs(30))
        .build()?
        .patch(route)
        .bearer_auth(token)
        .json(&serde_json::json!({
            "manifest_legal_plan": { "name": name, "firm_id": firm, "brand": brand, "dry_run": dry_run }
        }))
        .send()
        .await?;
    let status = response.status();
    if status != reqwest::StatusCode::NO_CONTENT {
        let detail = response
            .json::<serde_json::Value>()
            .await
            .unwrap_or_default();
        let message = detail["message"].as_str().unwrap_or("request refused");
        anyhow::bail!("apply the manifest Legal Plan: {status} {message}");
    }
    Ok(vec!["live Project Legal Plan".into()])
}

async fn manifest_ownership(
    host: &str,
    project: &str,
    explicit: Option<(&str, &str)>,
    from_live: bool,
) -> Result<Option<(uuid::Uuid, String)>> {
    let live = if from_live {
        let (base, token) = remote::resolve(Some(host))?;
        let row = surfaces::list_visible_projects(&base, &token)
            .await?
            .into_iter()
            .find(|row| row.code == project)
            .context("no live Project")?;
        // `--from-live` is the reconcile: it adopts the live Firm and brand
        // whatever the manifest says, and reports the difference.
        Some((
            row.firm_id.context("live Project has no Firm")?,
            row.brand.context("live Project has no brand")?,
        ))
    } else {
        None
    };
    if let Some((firm, brand)) = explicit {
        let (base, token) = remote::resolve(Some(host))?;
        return Ok(Some((
            remote::resolve_firm(&base, &token, firm, Some(brand)).await?,
            brand.to_string(),
        )));
    }
    Ok(live)
}

/// The navigator.yaml text and the names of the changed keys after the
/// supplied coordinate values and explicit clears are applied to the parsed
/// manifest. Pure, so the dry-run plan and the real write share one path.
fn apply_manifest_values(
    parsed: &manifest::Manifest,
    contents: &str,
    values: [Option<String>; 6],
    clear_calendar: bool,
    clear_drive_folder: bool,
) -> Result<(String, Vec<String>)> {
    let mut updated = contents.to_string();
    let mut changed = Vec::new();
    for (key, value) in KEYS.into_iter().zip(values) {
        let Some(value) = value else { continue };
        let current = match key {
            "lawyer_dri" => parsed.lawyer_dri.as_deref(),
            "client_dri" => parsed.client_dri.as_deref(),
            "private_slack_channel" => parsed.private_slack_channel.as_deref(),
            "private_notion_page" => parsed.private_notion_page.as_deref(),
            "drive_folder_id" => parsed.drive_folder_id.as_deref(),
            _ => parsed.calendar_id.as_deref(),
        };
        if current == Some(value.as_str()) {
            continue;
        }
        updated = replace_project_key(&updated, key, &value)?;
        changed.push(key.to_string());
    }
    if clear_calendar && parsed.calendar_id.is_some() {
        updated = remove_project_key(&updated, "calendar_id");
        changed.push("calendar_id".to_string());
    }
    if clear_drive_folder && parsed.drive_folder_id.is_some() {
        updated = remove_project_key(&updated, "drive_folder_id");
        changed.push("drive_folder_id".to_string());
    }
    Ok((updated, changed))
}

async fn verify_requested_notion_page(
    host: &str,
    project: &str,
    declared: &manifest::Manifest,
    page: Option<&str>,
) -> Result<()> {
    let Some(page) = page else {
        return Ok(());
    };
    anyhow::ensure!(
        declared.project.as_deref() == Some(project),
        "--private-notion-page must target the Project named in navigator.yaml"
    );
    let (base, token) = remote::resolve(Some(host))?;
    let live_project = surfaces::resolve_visible_project(&base, &token, project).await?;
    declared
        .check_live_ownership(live_project.firm_id, live_project.brand.as_deref())
        .map_err(anyhow::Error::msg)?;
    let live = surfaces::get_handles(&base, &token, live_project.id).await?;
    check_notion_coordinate(project, page, &live)
}

fn check_notion_coordinate(
    project: &str,
    page: &str,
    live: &model::project_surfaces::ProjectHandles,
) -> Result<()> {
    anyhow::ensure!(
        live.code == project,
        "the site returned a different Project"
    );
    let live_page = live
        .private_notion_page
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    anyhow::ensure!(
        super::gate::handle_matches_live(Some(page), live_page),
        "the supplied private Notion page disagrees with the live Project; use `navigator project set --from-live`"
    );
    Ok(())
}

/// Fill each coordinate not supplied by a flag from the live Project row.
async fn fill_from_live(
    host: &str,
    project: &str,
    values: &mut [Option<String>; 6],
) -> Result<Option<String>> {
    let (base, token) = remote::resolve(Some(host))?;
    let project_id = surfaces::resolve_project_id(&base, &token, project).await?;
    let live = surfaces::get_handles(&base, &token, project_id).await?;
    anyhow::ensure!(
        live.code == project,
        "the site returned a different Project"
    );
    if let Some(page) = values[3].as_deref() {
        check_notion_coordinate(project, page, &live)?;
    }
    if !live.dangling_dri_person_ids.is_empty() {
        eprintln!(
            "navigator project set: {} DRI participation(s) on the live Project point to a \
             deleted Person and were skipped; reassign the DRI before relying on that field",
            live.dangling_dri_person_ids.len()
        );
    }
    let live_values = [
        live.lawyer_dri.first().cloned(),
        live.client_dri.first().cloned(),
        live.private_slack_channel,
        live.private_notion_page
            .filter(|value| !value.trim().is_empty())
            .or_else(|| Some(manifest::NOT_PROVISIONED.to_string())),
        live.calendar_id,
        live.drive_folder_id,
    ];
    for (target, live_value) in values.iter_mut().zip(live_values) {
        if target.is_none() {
            *target = live_value;
        }
    }
    Ok(live.legal_plan)
}

/// The plan a `--dry-run` run reports: every field the run would have
/// touched, manifest keys and live-row fields alike, without performing any
/// of it. Pure so the preview and the writing path cannot drift apart.
fn dry_run_plan(
    changed: Vec<String>,
    live_patch: &serde_json::Map<String, serde_json::Value>,
    firm_and_brand: bool,
) -> Vec<String> {
    let mut plan = changed;
    plan.extend(live_patch.keys().map(|key| format!("live Project {key}")));
    if firm_and_brand {
        plan.push("live Project Firm and brand".to_string());
    }
    if plan.is_empty() {
        plan.push("coordinates already current".to_string());
    }
    plan
}

/// The id `--drive-folder` names: a `drive.google.com` folder link or a bare
/// id, normalised to the id before anything is written. An empty value stays
/// empty, which clears the folder.
fn drive_folder_id(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(Some(String::new()));
    }
    model::projects::drive_folder_id_from_input(raw)
        .map(Some)
        .ok_or_else(|| anyhow!(model::projects::DRIVE_FOLDER_INPUT_INVALID))
}

/// Send the live-row patch, then report how the deployment checked a Drive
/// folder the patch names.
async fn patch_live_row(
    host: &str,
    project: &str,
    live_patch: &serde_json::Map<String, serde_json::Value>,
    drive_folder: Option<&str>,
) -> Result<()> {
    let drive_folder_check = remote::patch_project_fields(host, project, live_patch).await?;
    if let Some(folder) = drive_folder.filter(|id| !id.is_empty()) {
        println!(
            "drive folder {folder}: {}",
            drive_folder_check_note(drive_folder_check.as_deref())
        );
    }
    Ok(())
}

/// What the deployment's answer in
/// [`model::project_surfaces::DRIVE_FOLDER_CHECK_HEADER`] means for the
/// folder just recorded.
fn drive_folder_check_note(check: Option<&str>) -> &'static str {
    if check == Some(model::project_surfaces::DriveFolderCheck::Verified.as_str()) {
        "confirmed with Drive as a live folder in the Firm's Projects shared drive"
    } else {
        "only the id's shape was checked; the deployment has no Drive credential, so Drive validation was skipped"
    }
}

fn clear_collaboration_coordinate(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("none")
}

async fn clear_private_collaboration(host: &str, project: &str, provider: &str) -> Result<()> {
    let (base, token) = remote::resolve(Some(host))?;
    let result = remote::authenticated_client_builder(&base)?
        .build()?
        .post(format!(
            "{base}/app/api/integrations/project-resources/quarantine"
        ))
        .bearer_auth(token)
        .json(&serde_json::json!({
            "project_code": project, "provider": provider, "private_only": true
        }))
        .send()
        .await?;
    if !result.status().is_success() {
        anyhow::bail!(
            "clear private {provider} reference refused ({})",
            result.status()
        );
    }
    let report: serde_json::Value = result.json().await?;
    anyhow::ensure!(
        matches!(
            report["results"][0]["outcome"].as_str(),
            Some("quarantined" | "no_references")
        ),
        "clear private {provider} reference returned an unrecognized outcome"
    );
    Ok(())
}

/// Build the live-row patch before any file or network write.
/// Empty `LiveFields` values clear their corresponding fields. The private
/// Slack channel takes a resource URL; its not-provisioned sentinel is manifest-only.
fn live_patch(
    fields: LiveFields<'_>,
    private_slack_channel: Option<&str>,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    let mut patch = serde_json::Map::new();
    if let Some(description) = fields.description.map(str::trim) {
        patch.insert("description".into(), description.into());
    }
    if let Some(url) = private_slack_channel
        .map(str::trim)
        .filter(|url| !manifest::is_not_provisioned(url))
    {
        if !model::projects::is_valid_resource_url(url) {
            return Err(anyhow!(model::projects::RESOURCE_URL_INVALID));
        }
        patch.extend([("internal_slack_channel_url".into(), url.into())]);
    }
    if let Some(calendar_id) = fields.calendar_id.map(str::trim) {
        if !calendar_id.is_empty() && !model::projects::is_valid_calendar_id(calendar_id) {
            return Err(anyhow!(model::projects::CALENDAR_ID_INVALID));
        }
        patch.insert("calendar_id".into(), calendar_id.into());
    }
    if let Some(drive_folder_id) = fields.drive_folder_id.map(str::trim) {
        if !drive_folder_id.is_empty()
            && !model::projects::is_valid_drive_folder_id(drive_folder_id)
        {
            return Err(anyhow!(model::projects::DRIVE_FOLDER_ID_INVALID));
        }
        patch.insert("drive_folder_id".into(), drive_folder_id.into());
    }
    if let Some(booking_url) = fields.booking_url.map(str::trim) {
        if !booking_url.is_empty() && !model::projects::is_valid_resource_url(booking_url) {
            return Err(anyhow!(
                "--booking-url must be the appointment schedule's booking page, an http(s) address"
            ));
        }
        patch.insert("booking_url".into(), booking_url.into());
    }
    if let Some(zone) = fields.timezone.map(str::trim) {
        anyhow::ensure!(
            zone.is_empty() || zone.parse::<chrono_tz::Tz>().is_ok(),
            "--timezone must be an IANA time zone"
        );
        patch.insert("calendar_timezone".into(), zone.into());
    }
    if let Some(jurisdiction) = fields.jurisdiction.map(str::trim) {
        patch.insert("onboarding_jurisdiction".into(), jurisdiction.into());
    }
    Ok(patch)
}

/// Replace or add a scalar in the nested `project:` map while retaining all
/// unrelated YAML text and comments.
pub fn replace_project_key(contents: &str, key: &str, value: &str) -> Result<String> {
    let serialized = if value.contains(['\r', '\n']) {
        serde_json::to_string(value)?
    } else {
        serde_yaml::to_string(value)?.trim().to_string()
    };
    let mut lines: Vec<String> = contents.lines().map(str::to_string).collect();
    let project_line = lines
        .iter()
        .position(|line| line.trim() == "project:")
        .ok_or_else(|| anyhow!("navigator.yaml needs a nested project: map"))?;
    let mut block_end = lines.len();
    for (index, line) in lines.iter().enumerate().skip(project_line + 1) {
        if !line.trim().is_empty() && !line.trim_start().starts_with('#') {
            let indent = line.len() - line.trim_start().len();
            if indent == 0 {
                block_end = index;
                break;
            }
        }
    }
    let prefix = format!("{key}:");
    if let Some(index) = (project_line + 1..block_end).find(|index| {
        let line = lines[*index].trim_start();
        line.starts_with(&prefix) && line[prefix.len()..].starts_with(char::is_whitespace)
    }) {
        let indent = lines[index].len() - lines[index].trim_start().len();
        lines[index] = format!("{}{key}: {serialized}", " ".repeat(indent));
    } else {
        let indent = lines[project_line + 1..block_end]
            .iter()
            .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
            .map(|line| line.len() - line.trim_start().len())
            .min()
            .unwrap_or(2);
        lines.insert(
            project_line + 1,
            format!("{}{key}: {serialized}", " ".repeat(indent)),
        );
    }
    Ok(format!("{}\n", lines.join("\n")))
}

/// Drop one key from the nested `project:` map, leaving every other line.
fn remove_project_key(contents: &str, key: &str) -> String {
    let prefix = format!("{key}:");
    let mut in_project = false;
    let kept: Vec<&str> = contents
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if !trimmed.is_empty() && indent == 0 {
                in_project = line.trim() == "project:";
                return true;
            }
            !(in_project && indent > 0 && trimmed.starts_with(&prefix))
        })
        .collect();
    format!("{}\n", kept.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::{
        drive_folder_check_note, drive_folder_id, live_patch, remove_project_key,
        replace_project_key, LiveFields,
    };

    #[test]
    fn removes_only_the_nested_key() {
        let input = "version: 1\nproject:\n  name: acme\n  calendar_id: c_1@group.calendar.example.com\ncalendar_id: top\n";
        assert_eq!(
            remove_project_key(input, "calendar_id"),
            "version: 1\nproject:\n  name: acme\ncalendar_id: top\n"
        );
    }

    #[test]
    fn live_patch_carries_only_the_named_fields_and_refuses_bad_shapes() {
        assert!(live_patch(LiveFields::default(), None).unwrap().is_empty());
        let patch = live_patch(
            LiveFields {
                calendar_id: Some(" c_0123@group.calendar.example.com "),
                drive_folder_id: Some(" 1QaBcD_2-efG "),
                booking_url: Some("https://calendar.app.google/synthetic"),
                description: Some(" Synthetic scope.\n\nSecond paragraph. "),
                ..LiveFields::default()
            },
            None,
        )
        .unwrap();
        assert_eq!(patch["calendar_id"], "c_0123@group.calendar.example.com");
        assert_eq!(patch["drive_folder_id"], "1QaBcD_2-efG");
        assert_eq!(
            patch["description"],
            "Synthetic scope.\n\nSecond paragraph."
        );
        assert_eq!(
            patch["booking_url"],
            "https://calendar.app.google/synthetic"
        );
        let cleared = live_patch(
            LiveFields {
                booking_url: Some(""),
                drive_folder_id: Some(""),
                ..LiveFields::default()
            },
            None,
        )
        .unwrap();
        assert_eq!(
            cleared["booking_url"], "",
            "an empty value clears the field"
        );
        assert_eq!(
            cleared["drive_folder_id"], "",
            "an empty value clears the folder, too"
        );
        assert!(live_patch(
            LiveFields {
                calendar_id: Some("https://calendar.google.com/calendar/r"),
                ..LiveFields::default()
            },
            None
        )
        .is_err());
        assert!(live_patch(
            LiveFields {
                booking_url: Some("javascript:alert(1)"),
                ..LiveFields::default()
            },
            None
        )
        .is_err());
        for bad_drive_folder in [
            // Not an id: a link, a path, a query, whitespace, a comma
            // (the Drive list separator).
            "https://drive.google.com/drive/folders/1QaBcD",
            "folders/1QaBcD",
            "1QaBcD?resourcekey=x",
            "1QaBcD_2-efG,1AbCdE",
        ] {
            assert!(
                live_patch(
                    LiveFields {
                        drive_folder_id: Some(bad_drive_folder),
                        ..LiveFields::default()
                    },
                    None
                )
                .is_err(),
                "{bad_drive_folder} must be refused"
            );
        }
    }

    /// `--drive-folder` takes the folder's link as Drive shares it, or the
    /// bare id, and the live patch and the manifest both receive the id.
    #[test]
    fn drive_folder_accepts_a_folder_link_or_an_id_and_yields_the_id() {
        for input in [
            "1SyntheticFolderId",
            "https://drive.google.com/drive/folders/1SyntheticFolderId?usp=sharing",
            "https://drive.google.com/drive/u/1/folders/1SyntheticFolderId",
            "https://drive.google.com/open?id=1SyntheticFolderId",
        ] {
            assert_eq!(
                drive_folder_id(Some(input)).unwrap().as_deref(),
                Some("1SyntheticFolderId"),
                "{input}"
            );
        }
        assert_eq!(drive_folder_id(Some("  ")).unwrap().as_deref(), Some(""));
        assert_eq!(drive_folder_id(None).unwrap(), None);
        let refused = drive_folder_id(Some("https://example.com/drive/folders/1Synthetic"))
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("drive.google.com folder link"),
            "{refused}"
        );
    }

    /// The report names whether Drive confirmed the folder, and says plainly
    /// when only the id's shape was checked.
    #[test]
    fn the_drive_folder_note_says_whether_drive_confirmed_the_folder() {
        assert!(drive_folder_check_note(Some("verified")).contains("confirmed with Drive"));
        for check in [Some("skipped"), None] {
            assert!(
                drive_folder_check_note(check).contains("validation was skipped"),
                "{check:?}"
            );
        }
    }

    #[test]
    fn declaration_writes_the_site_name_only_in_the_matching_project() {
        let input = concat!(
            "version: 26.10.6\nproject:\n  host: neonlaw.com\n  name: synthetic-project\n",
            "  lawyer_dri: lawyer@neonlaw.com\n  client_dri: client@example.test\n",
            "  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
        );
        let (dir, path) = checkout(input);
        assert!(
            super::declare_legal_plan(dir.path(), "another-project", Some("Legal Ease")).is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), input);
        super::declare_legal_plan(dir.path(), "synthetic-project", Some("Legal Ease")).unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(updated.contains("private_notion_page: not provisioned"));
        assert_eq!(
            super::manifest::parse(&updated)
                .unwrap()
                .legal_plan
                .as_deref(),
            Some("Legal Ease")
        );
        super::declare_legal_plan(dir.path(), "synthetic-project", None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), input);
    }

    #[test]
    fn replaces_nested_value_and_preserves_unrelated_comments() {
        let input = "version: 1\nproject:\n  host: https://example.com # deployment\n  name: acme\n# keep\n";
        let output = replace_project_key(input, "lawyer_dri", "lawyer@example.com").unwrap();
        assert!(output.contains("  lawyer_dri: lawyer@example.com\n"));
        assert!(output.contains("# keep\n"));
        let replaced = replace_project_key(&output, "lawyer_dri", "new@example.com").unwrap();
        assert!(replaced.contains("lawyer_dri: new@example.com"));
        assert!(!replaced.contains("lawyer@example.com"));
        // A key lands inside the `project:` map even when another top-level
        // key follows it, and a value with a line break stays on one line.
        let trailing = "project:\n  name: acme\nreferences: []\n";
        let output = replace_project_key(trailing, "legal_plan", "one\ntwo").unwrap();
        assert_eq!(
            output,
            "project:\n  legal_plan: \"one\\ntwo\"\n  name: acme\nreferences: []\n"
        );
        let error = replace_project_key("version: 1\n", "legal_plan", "one").unwrap_err();
        assert!(error.to_string().contains("nested project: map"));
    }

    #[test]
    fn clearing_the_drive_folder_drops_its_key_and_reports_the_change() {
        let input = "version: v26.10.6\nproject:\n  host: https://example.com\n  name: acme\n  drive_folder_id: 1OLDFOLDER\n";
        let parsed = crate::projects::manifest::parse(input).unwrap();
        let values = [None, None, None, None, None, None];
        let (updated, changed) =
            super::apply_manifest_values(&parsed, input, values, false, true).unwrap();
        assert!(!updated.contains("drive_folder_id"), "{updated}");
        assert!(updated.ends_with("  name: acme\n"), "{updated}");
        assert_eq!(changed, ["drive_folder_id"]);
    }

    /// LAW-213: `--drive-folder` follows `--calendar` into the nested
    /// `project:` map, replacing an existing value in place and preserving
    /// every unrelated line and comment.
    #[test]
    fn the_drive_folder_is_written_into_the_manifest_like_the_calendar() {
        let input = "version: v26.10.6\nproject:\n  host: https://example.com # deployment\n  name: acme\n  drive_folder_id: 1OLDFOLDER\n# keep\n";
        let parsed = crate::projects::manifest::parse(input).unwrap();
        let output = replace_project_key(input, "drive_folder_id", "1QaBcD_2-efG").unwrap();
        assert!(output.contains("  drive_folder_id: 1QaBcD_2-efG\n"));
        assert!(output.contains("# keep\n"));
        assert!(!output.contains("1OLDFOLDER"));
        let reparsed = crate::projects::manifest::parse(&output).unwrap();
        assert_eq!(reparsed.drive_folder_id.as_deref(), Some("1QaBcD_2-efG"));
        assert_eq!(parsed.host, reparsed.host);
    }

    /// The dry-run plan names every write the real run would make — manifest
    /// keys, each live-row field, the Firm reassignment — and reports a
    /// no-op run as already current rather than an empty success.
    #[test]
    fn private_resource_clear_requires_the_explicit_none_request() {
        for value in ["none", " NONE "] {
            assert!(super::clear_collaboration_coordinate(value));
        }
        assert!(!super::clear_collaboration_coordinate(
            "https://slack.example.test/private"
        ));
        assert!(!super::clear_collaboration_coordinate(""));
        assert!(!super::clear_collaboration_coordinate(" not provisioned "));
    }

    #[test]
    fn the_dry_run_plan_names_every_write_the_real_run_would_make() {
        let mut patch = serde_json::Map::new();
        patch.insert(
            "calendar_id".into(),
            "c_1@group.calendar.example.com".into(),
        );
        patch.insert("drive_folder_id".into(), "1QaBcD_2-efG".into());
        assert_eq!(
            super::dry_run_plan(
                vec!["lawyer_dri".to_string(), "drive_folder_id".to_string()],
                &patch,
                true,
            ),
            [
                "lawyer_dri",
                "drive_folder_id",
                "live Project calendar_id",
                "live Project drive_folder_id",
                "live Project Firm and brand",
            ]
        );
        assert_eq!(
            super::dry_run_plan(Vec::new(), &serde_json::Map::new(), false),
            ["coordinates already current"],
            "a run with nothing to change says so"
        );
    }

    use super::{set_at, SetRequest};
    use crate::projects::test_login::{answer, site};
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, ResponseTemplate};

    const CODE: &str = "acme";
    const FIRM: &str = "11111111-1111-4111-8111-111111111111";

    /// A lint-clean manifest for `acme` on `host`.
    fn manifest_on(host: &str) -> String {
        format!(
            "version: 26.9.14\nproject:\n  host: {host}\n  name: acme\n  \
             lawyer_dri: lawyer@example.com\n  client_dri: client@example.com\n  \
             private_slack_channel: https://slack.example.com/private\n  \
             private_notion_page: https://notion.example.com/private\n  \
             calendar_id: c_0123@group.calendar.example.com\n"
        )
    }

    fn request(host: &str) -> SetRequest<'_> {
        SetRequest {
            host_override: Some(host),
            project_override: None,
            from_live: false,
            apply_legal_plan: false,
            supplied: [None; 4],
            live_fields: LiveFields::default(),
            firm: None,
            brand: None,
            dry_run: false,
        }
    }

    /// The command reports what a description-only run would change, and
    /// names a run with no Project to target.
    #[tokio::test]
    async fn the_command_reports_a_dry_run_and_names_a_missing_target() {
        let described = SetRequest {
            project_override: Some(CODE),
            live_fields: LiveFields {
                description: Some("Synthetic matter"),
                ..LiveFields::default()
            },
            dry_run: true,
            ..request("https://site.example.test")
        };
        assert_eq!(super::run(described).await, std::process::ExitCode::SUCCESS);
        let untargeted = SetRequest {
            host_override: None,
            live_fields: LiveFields {
                description: Some("Synthetic matter"),
                ..LiveFields::default()
            },
            ..request("unused")
        };
        assert_eq!(
            super::run(untargeted).await,
            std::process::ExitCode::from(1)
        );
    }

    fn checkout(manifest: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigator.yaml");
        std::fs::write(&path, manifest).unwrap();
        (dir, path)
    }

    async fn outcome(dir: &std::path::Path, request: SetRequest<'_>) -> Result<String, String> {
        set_at(dir, request)
            .await
            .map(|changed| changed.join(", "))
            .map_err(|error| format!("{error:#}"))
    }

    #[tokio::test]
    async fn clearing_private_collaboration_detaches_each_live_reference_before_writing() {
        let (server, _login) = site(json!([])).await;
        let base = server.uri();
        for provider in ["slack", "notion"] {
            Mock::given(method("POST"))
                .and(path("/app/api/integrations/project-resources/quarantine"))
                .and(body_json(json!({
                    "project_code": CODE, "provider": provider, "private_only": true
                })))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"results":[{"outcome":"quarantined"}]})),
                )
                .expect(1)
                .mount(&server)
                .await;
        }
        let original = manifest_on("site.example.test");
        let (dir, path) = checkout(&original);
        let command = |dry_run| SetRequest {
            supplied: [None, None, Some("none"), Some("none")],
            dry_run,
            ..request(&base)
        };
        let plan = outcome(dir.path(), command(true)).await.unwrap();
        assert!(plan.contains("live Project private slack reference"));
        assert!(plan.contains("live Project private notion reference"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        outcome(dir.path(), command(false)).await.unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(updated.contains("private_slack_channel: not provisioned"));
        assert!(updated.contains("private_notion_page: not provisioned"));
        server.verify().await;
    }

    #[tokio::test]
    async fn a_coordinate_flag_rewrites_only_its_manifest_key_and_a_dry_run_writes_nothing() {
        let original = manifest_on("site.example.test");
        let (dir, path) = checkout(&original);
        let dir = dir.path();
        let host = "site.example.test";
        let dri = |dry_run| SetRequest {
            supplied: [Some(" second@example.com "), None, None, None],
            dry_run,
            ..request(host)
        };
        assert_eq!(outcome(dir, dri(true)).await.unwrap(), "lawyer_dri");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(outcome(dir, dri(false)).await.unwrap(), "lawyer_dri");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original.replace("lawyer@example.com", "second@example.com")
        );
        assert_eq!(
            outcome(dir, dri(false)).await.unwrap(),
            "coordinates already current"
        );

        for (refused, expected) in [
            (request(host), "pass --from-live, a coordinate flag"),
            (
                SetRequest {
                    firm: Some("Sample Firm"),
                    ..request(host)
                },
                "--firm and --brand must be supplied together",
            ),
            (
                SetRequest {
                    supplied: [Some("not-an-email"), None, None, None],
                    ..request(host)
                },
                "lawyer_dri",
            ),
            (
                SetRequest {
                    apply_legal_plan: true,
                    from_live: true,
                    ..request(host)
                },
                "--apply-legal-plan cannot be combined with coordinate changes",
            ),
            (
                SetRequest {
                    apply_legal_plan: true,
                    project_override: Some("another"),
                    ..request(host)
                },
                "--apply-legal-plan must target the Project named in navigator.yaml",
            ),
        ] {
            let error = outcome(dir, refused).await.unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        let plan = SetRequest {
            apply_legal_plan: true,
            ..request(host)
        };
        assert_eq!(outcome(dir, plan).await.unwrap(), "no Legal Plan declared");

        let empty = tempfile::tempdir().unwrap();
        let error = outcome(empty.path(), dri(false)).await.unwrap_err();
        assert!(error.starts_with("read navigator.yaml"), "{error}");
        std::fs::write(empty.path().join("navigator.yaml"), "version: 26.9.14\n").unwrap();
        let unbound = SetRequest {
            host_override: None,
            ..dri(false)
        };
        let error = outcome(empty.path(), unbound).await.unwrap_err();
        assert!(error.contains("must declare project.host or pass --host"));
        let error = outcome(empty.path(), dri(false)).await.unwrap_err();
        assert!(error.contains("must declare project.name or pass a Project code"));
        assert_eq!(
            super::run(request(host)).await,
            std::process::ExitCode::from(1)
        );
    }

    #[tokio::test]
    async fn from_live_fills_unsupplied_coordinates_ownership_and_the_legal_plan() {
        let id = uuid::Uuid::new_v4();
        let live = json!([{"id": id, "code": CODE, "firm_id": FIRM, "brand": "sample"}]);
        let (server, _login) = site(live).await;
        let host = server.uri();
        let handles = json!({
            "code": CODE,
            "repository_url": null,
            "lawyer_dri": ["live-lawyer@example.com"],
            "client_dri": ["client@example.com"],
            "private_slack_channel": "https://slack.example.com/private",
            "private_notion_page": "https://notion.example.com/private",
            "calendar_id": "c_0123@group.calendar.example.com",
            "legal_plan": "Sample Panel",
            "dangling_dri_person_ids": [uuid::Uuid::new_v4()],
        });
        let door = format!("/app/api/project-surfaces/{id}");
        answer(&server, "GET", &door, 200, handles).await;
        let original = manifest_on("site.example.test");
        let (dir, path) = checkout(&original);
        let from_live = SetRequest {
            from_live: true,
            ..request(&host)
        };
        assert_eq!(
            outcome(dir.path(), from_live).await.unwrap(),
            "lawyer_dri, manifest Firm and brand, legal_plan"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        for line in [
            "  lawyer_dri: live-lawyer@example.com\n",
            &format!("  firm: {FIRM}\n"),
            "  brand: sample\n",
            "  legal_plan: Sample Panel\n",
        ] {
            assert!(written.contains(line), "{written}");
        }

        let absent = SetRequest {
            from_live: true,
            project_override: Some("absent"),
            ..request(&host)
        };
        let error = outcome(dir.path(), absent).await.unwrap_err();
        assert_eq!(error, "no live Project");
    }

    #[tokio::test]
    async fn from_live_reconciles_an_unprovisioned_notion_page_and_gate_accepts_it() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) =
            site(json!([{"id": id, "code": CODE, "firm_id": FIRM, "brand": "sample"}])).await;
        let host = server.uri();
        let original = format!(
            "{}  firm: {FIRM}\n  brand: sample\n",
            manifest_on("site.example.test")
        );
        let (dir, path) = checkout(&original);
        let handles = json!({
            "code": CODE, "repository_url": null,
            "lawyer_dri": ["lawyer@example.com"], "client_dri": ["client@example.com"],
            "private_slack_channel": "https://slack.example.com/private",
            "private_notion_page": null, "notion_collaboration": false,
            "calendar_id": "c_0123@group.calendar.example.com"
        });
        answer(
            &server,
            "GET",
            &format!("/app/api/project-surfaces/{id}"),
            200,
            handles.clone(),
        )
        .await;
        let handles = serde_json::from_value(handles).unwrap();
        let stale = super::manifest::parse(&original).unwrap();
        let mismatch = super::super::gate::check_manifest_handles(&stale, &handles)
            .unwrap_err()
            .to_string();
        assert!(mismatch.contains("manifest records a URL"), "{mismatch}");
        assert!(mismatch.contains("Live Project has no page"), "{mismatch}");
        assert!(
            mismatch.contains("Firm has no Notion collaboration"),
            "{mismatch}"
        );

        let supplied = SetRequest {
            supplied: [
                None,
                None,
                None,
                Some("https://notion.example.com/proposed"),
            ],
            ..request(&host)
        };
        let refusal = outcome(dir.path(), supplied).await.unwrap_err();
        assert!(
            refusal.contains("disagrees with the live Project"),
            "{refusal}"
        );

        let preview = SetRequest {
            from_live: true,
            dry_run: true,
            ..request(&host)
        };
        assert_eq!(
            outcome(dir.path(), preview).await.unwrap(),
            "private_notion_page"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        let reconcile = || SetRequest {
            from_live: true,
            ..request(&host)
        };
        assert_eq!(
            outcome(dir.path(), reconcile()).await.unwrap(),
            "private_notion_page"
        );
        let updated = std::fs::read_to_string(&path).unwrap();
        let reconciled = super::manifest::parse(&updated).unwrap();
        assert_eq!(
            reconciled.private_notion_page.as_deref(),
            Some("not provisioned")
        );
        assert_eq!(
            reconciled.private_slack_channel,
            stale.private_slack_channel
        );
        assert_eq!(reconciled.firm, stale.firm);
        assert_eq!(reconciled.brand, stale.brand);
        super::super::gate::check_manifest_handles(&reconciled, &handles).unwrap();
        assert_eq!(
            outcome(dir.path(), reconcile()).await.unwrap(),
            "coordinates already current"
        );
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| { request.method == wiremock::http::Method::GET }));
    }

    #[tokio::test]
    async fn live_fields_patch_the_project_row_and_an_empty_calendar_clears_both_records() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let host = server.uri();
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{id}")))
            .and(body_json(json!({
                "calendar_id": "",
                "drive_folder_id": "1QaBcD_2-efGhIjKlMnOpQrStUv",
                "booking_url": "https://calendar.example.com/book",
                "onboarding_jurisdiction": "NV",
                "calendar_timezone": "America/Denver",
            })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let original = manifest_on("site.example.test");
        let (dir, path) = checkout(&original);
        let fields = SetRequest {
            live_fields: LiveFields {
                calendar_id: Some(""),
                drive_folder_id: Some("1QaBcD_2-efGhIjKlMnOpQrStUv"),
                booking_url: Some("https://calendar.example.com/book"),
                jurisdiction: Some("NV"),
                timezone: Some("America/Denver"),
                ..LiveFields::default()
            },
            ..request(&host)
        };
        assert_eq!(
            outcome(dir.path(), fields).await.unwrap(),
            "drive_folder_id, calendar_id, live Project booking_url, live Project calendar_id, \
             live Project calendar_timezone, live Project drive_folder_id, live Project onboarding_jurisdiction"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains("calendar_id"), "{written}");
        assert!(written.contains("  drive_folder_id: 1QaBcD_2-efGhIjKlMnOpQrStUv\n"));
    }

    #[tokio::test]
    async fn project_description_can_be_updated_and_cleared_without_a_checkout() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let host = server.uri();
        let dir = tempfile::tempdir().unwrap();
        for description in ["Synthetic scope.\n\nSecond paragraph.", ""] {
            Mock::given(method("PATCH"))
                .and(path(format!("/app/api/projects/{id}")))
                .and(body_json(json!({ "description": description })))
                .respond_with(ResponseTemplate::new(200))
                .expect(1)
                .mount(&server)
                .await;
            let fields = SetRequest {
                project_override: Some(CODE),
                live_fields: LiveFields {
                    description: Some(description),
                    ..LiveFields::default()
                },
                ..request(&host)
            };
            assert_eq!(
                outcome(dir.path(), fields).await.unwrap(),
                "live Project description"
            );
        }
        assert!(!dir.path().join(super::manifest::FILE).exists());
    }

    #[tokio::test]
    async fn repository_url_patches_the_live_row_and_reads_it_back() {
        const URL: &str = "https://forge.example.test/sample-firm/acme";
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let host = server.uri();
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{id}")))
            .and(body_json(json!({ "repository_url": URL })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            json!({"id": id, "code": CODE, "repository_url": URL}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let fields = SetRequest {
            project_override: Some(CODE),
            live_fields: LiveFields {
                repository_url: Some(URL),
                ..LiveFields::default()
            },
            ..request(&host)
        };
        let planned = SetRequest {
            dry_run: true,
            project_override: Some(CODE),
            live_fields: LiveFields {
                repository_url: Some(URL),
                ..LiveFields::default()
            },
            ..request(&host)
        };
        for request in [planned, fields] {
            assert_eq!(
                outcome(dir.path(), request).await.unwrap(),
                "live Project repository_url"
            );
        }
        assert!(!dir.path().join(super::manifest::FILE).exists());
    }

    #[tokio::test]
    async fn repository_url_fails_when_the_read_back_differs() {
        const URL: &str = "https://forge.example.test/sample-firm/acme";
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let host = server.uri();
        answer(
            &server,
            "PATCH",
            &format!("/app/api/projects/{id}"),
            200,
            json!({}),
        )
        .await;
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            json!({"id": id, "code": CODE, "repository_url": "https://forge.example.test/other/acme"}),
        )
        .await;
        let error = outcome(
            tempfile::tempdir().unwrap().path(),
            SetRequest {
                project_override: Some(CODE),
                live_fields: LiveFields {
                    repository_url: Some(URL),
                    ..LiveFields::default()
                },
                ..request(&host)
            },
        )
        .await
        .unwrap_err();
        assert!(
            error.contains("https://forge.example.test/other/acme"),
            "{error}"
        );
    }

    /// A refused update, or a refused read-back, names the step that failed.
    #[tokio::test]
    async fn repository_url_names_a_refused_update_or_read_back() {
        const URL: &str = "https://forge.example.test/sample-firm/acme";
        for (patch_status, expected) in [
            (403, "update live Project repository_url failed"),
            (200, "read back live Project failed"),
        ] {
            let id = uuid::Uuid::new_v4();
            let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
            let host = server.uri();
            let route = format!("/app/api/projects/{id}");
            answer(&server, "PATCH", &route, patch_status, json!({})).await;
            answer(&server, "GET", &route, 500, json!({"error": "unavailable"})).await;
            let error = outcome(
                tempfile::tempdir().unwrap().path(),
                SetRequest {
                    project_override: Some(CODE),
                    live_fields: LiveFields {
                        repository_url: Some(URL),
                        ..LiveFields::default()
                    },
                    ..request(&host)
                },
            )
            .await
            .unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[tokio::test]
    async fn repository_url_refuses_a_bad_shape_or_a_combined_request_before_any_request() {
        let (server, _login) = site(json!([])).await;
        let host = server.uri();
        let dir = tempfile::tempdir().unwrap();
        for url in [
            "https://forge.example.test/sample-firm/acme.git",
            "https://forge.example.test/sample-firm/acme/",
            "https://user@forge.example.test/sample-firm/acme",
            "https://forge.example.test/sample-firm/acme?ref=main",
            "http://forge.example.test/sample-firm/acme",
            "",
        ] {
            let error = outcome(
                dir.path(),
                SetRequest {
                    project_override: Some(CODE),
                    live_fields: LiveFields {
                        repository_url: Some(url),
                        ..LiveFields::default()
                    },
                    ..request(&host)
                },
            )
            .await
            .unwrap_err();
            assert!(error.contains("--repository-url"), "{url}: {error}");
        }
        let combined = outcome(
            dir.path(),
            SetRequest {
                project_override: Some(CODE),
                live_fields: LiveFields {
                    repository_url: Some("https://forge.example.test/sample-firm/acme"),
                    description: Some("Synthetic scope."),
                    ..LiveFields::default()
                },
                ..request(&host)
            },
        )
        .await
        .unwrap_err();
        assert!(combined.contains("on its own"), "{combined}");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_declared_legal_plan_is_applied_to_the_live_project_it_names() {
        let id = uuid::Uuid::new_v4();
        let live = json!([{"id": id, "code": CODE, "firm_id": FIRM, "brand": "sample"}]);
        let (server, _login) = site(live).await;
        let host = server.uri();
        let declared = format!(
            "{}  legal_plan: Sample Panel\n  firm: {FIRM}\n  brand: sample\n",
            manifest_on(&host)
        );
        let (dir, _path) = checkout(&declared);
        let apply = |dry_run| SetRequest {
            apply_legal_plan: true,
            dry_run,
            ..request(&host)
        };
        let error = outcome(dir.path(), apply(false)).await.unwrap_err();
        assert_eq!(
            error,
            "apply the manifest Legal Plan: 404 Not Found request refused"
        );
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{id}/legal-plan")))
            .and(body_json(json!({"manifest_legal_plan": {
                "name": "Sample Panel", "firm_id": FIRM, "brand": "sample", "dry_run": true,
            }})))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        assert_eq!(
            outcome(dir.path(), apply(true)).await.unwrap(),
            "live Project Legal Plan"
        );

        let (other, _path) = checkout(&declared.replace("brand: sample", "brand: another"));
        let error = outcome(other.path(), apply(true)).await.unwrap_err();
        assert!(
            error.starts_with("navigator.yaml Firm and brand differ from the live Project: "),
            "{error}"
        );
        assert!(error.contains("brand another"), "{error}");
        assert!(error.contains("brand sample"), "{error}");
    }

    #[tokio::test]
    async fn an_explicit_firm_and_brand_reassign_the_live_project_and_the_manifest() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let host = server.uri();
        let firms = json!([{"id": FIRM, "name": "Sample Firm", "brands": ["sample"]}]);
        answer(&server, "GET", "/app/api/firms", 200, firms).await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{id}")))
            .and(body_json(json!({"firm_id": FIRM, "brand": "sample"})))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let (dir, path) = checkout(&manifest_on("site.example.test"));
        let owned = |dry_run| SetRequest {
            firm: Some("sample firm"),
            brand: Some("sample"),
            dry_run,
            ..request(&host)
        };
        let planned = "manifest Firm and brand, live Project Firm and brand";
        assert_eq!(outcome(dir.path(), owned(true)).await.unwrap(), planned);
        assert_eq!(outcome(dir.path(), owned(false)).await.unwrap(), planned);
        let written = std::fs::read_to_string(&path).unwrap();
        let owned = crate::projects::manifest::parse(&written).unwrap();
        assert_eq!(owned.firm.as_deref(), Some(FIRM));
        assert_eq!(owned.brand.as_deref(), Some("sample"));
    }

    /// ENG-1488: a throwaway checkout has no DRIs, and none of it exists in a
    /// bare directory; `--firm --brand` still reassigns, filling the manifest's
    /// DRIs from the live row.
    #[tokio::test]
    async fn firm_and_brand_fill_missing_dris_from_live_and_need_no_manifest() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let host = server.uri();
        let firms = json!([{"id": FIRM, "name": "Sample Firm", "brands": ["sample"]}]);
        answer(&server, "GET", "/app/api/firms", 200, firms).await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/projects/{id}")))
            .respond_with(ResponseTemplate::new(200))
            .expect(2)
            .mount(&server)
            .await;
        let handles = json!({
            "code": CODE, "repository_url": null,
            "lawyer_dri": ["lawyer@example.com"], "client_dri": ["client@example.com"],
            "private_slack_channel": null, "private_notion_page": null,
            "calendar_id": null, "dangling_dri_person_ids": [],
        });
        answer(
            &server,
            "GET",
            &format!("/app/api/project-surfaces/{id}"),
            200,
            handles,
        )
        .await;
        let owned = || SetRequest {
            project_override: Some(CODE),
            firm: Some("sample firm"),
            brand: Some("sample"),
            ..request(&host)
        };
        let bare = tempfile::tempdir().unwrap();
        for dry_run in [true, false] {
            let request = SetRequest { dry_run, ..owned() };
            assert_eq!(
                outcome(bare.path(), request).await.unwrap(),
                "live Project Firm and brand"
            );
        }
        let (dir, path) = checkout(
            &manifest_on("site.example.test")
                .replace("  lawyer_dri: lawyer@example.com\n", "  lawyer_dri: todo\n")
                .replace("  client_dri: client@example.com\n", ""),
        );
        outcome(dir.path(), owned()).await.unwrap();
        let written =
            crate::projects::manifest::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.lawyer_dri.as_deref(), Some("lawyer@example.com"));
        assert_eq!(written.client_dri.as_deref(), Some("client@example.com"));
    }

    /// ENG-1417: `--from-live` is the reconcile, so a manifest whose Firm and
    /// brand drifted is repaired by it rather than refused. The dry run shows
    /// the edit, and once it is applied the gate's ownership check passes.
    #[tokio::test]
    async fn from_live_repairs_a_drifted_firm_and_brand_and_turns_the_check_green() {
        const OTHER: &str = "22222222-2222-4222-8222-222222222222";
        let id = uuid::Uuid::new_v4();
        let live = json!([{"id": id, "code": CODE, "firm_id": FIRM, "brand": "sample"}]);
        let (server, _login) = site(live).await;
        let host = server.uri();
        let handles = json!({
            "code": CODE, "repository_url": null,
            "lawyer_dri": ["lawyer@example.com"], "client_dri": ["client@example.com"],
            "private_slack_channel": "https://slack.example.com/private",
            "private_notion_page": "https://notion.example.com/private",
            "calendar_id": "c_0123@group.calendar.example.com",
            "dangling_dri_person_ids": [],
        });
        answer(
            &server,
            "GET",
            &format!("/app/api/project-surfaces/{id}"),
            200,
            handles,
        )
        .await;
        let drifted = format!(
            "{}  firm: {OTHER}\n  brand: another\n",
            manifest_on("site.example.test")
        );
        let (dir, path) = checkout(&drifted);
        let from_live = |dry_run| SetRequest {
            from_live: true,
            dry_run,
            ..request(&host)
        };
        let plan = outcome(dir.path(), from_live(true)).await.unwrap();
        assert!(plan.contains("manifest Firm and brand"), "{plan}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            drifted,
            "a dry run writes nothing"
        );

        outcome(dir.path(), from_live(false)).await.unwrap();
        let repaired =
            crate::projects::manifest::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            repaired.check_live_ownership(Some(FIRM.parse().unwrap()), Some("sample")),
            Ok(())
        );
    }

    /// `project.host` is the firm's host: an ownership write keeps it and
    /// records the explicit pair whatever host it names.
    #[test]
    fn ownership_write_keeps_the_firm_host_and_records_the_pair() {
        let firm = FIRM.parse().unwrap();
        for host in ["www.guiebshook.com", "www.neonlaw.com"] {
            let yaml = manifest_on(host);
            let parsed = crate::projects::manifest::parse(&yaml).unwrap();
            let mut changed = Vec::new();
            let updated =
                super::apply_ownership(&parsed, yaml, (firm, "daybridge"), false, &mut changed)
                    .unwrap();
            let declared = crate::projects::manifest::parse(&updated).unwrap();
            assert_eq!(declared.host.as_deref(), Some(host));
            assert_eq!(declared.brand.as_deref(), Some("daybridge"));
            assert_eq!(changed, ["manifest Firm and brand"]);
            assert!(declared
                .check_live_ownership(Some(firm), Some("daybridge"))
                .is_ok());
        }
    }

    #[test]
    fn the_ownership_diff_names_each_differing_key() {
        let parse = |extra: &str| {
            crate::projects::manifest::parse(&format!(
                "project:\n  host: www.neonlaw.com\n  name: acme\n{extra}"
            ))
            .unwrap()
        };
        let firm: uuid::Uuid = FIRM.parse().unwrap();
        let diff = super::ownership_diff(
            &parse(&format!("  firm: {FIRM}\n  brand: neon\n")),
            firm,
            "vesta",
        );
        assert_eq!(diff.brand, Some(("neon".to_owned(), "vesta".to_owned())));
        assert_eq!(diff.firm, None, "an equal Firm is not a change");
        let bare = super::ownership_diff(&parse(""), firm, "vesta");
        assert_eq!(bare.firm, Some(("none".to_owned(), FIRM.to_owned())));
        assert_eq!(bare.brand, Some(("none".to_owned(), "vesta".to_owned())));
    }

    #[test]
    fn a_legal_plan_lands_only_in_the_enclosing_manifest_of_the_same_project() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        let nested = root.path().join("notes");
        std::fs::create_dir(&nested).unwrap();
        let error = super::declare_legal_plan(&nested, "sample-estate", None).unwrap_err();
        assert_eq!(error.to_string(), "this directory has no navigator.yaml");

        let manifest = root.path().join("navigator.yaml");
        std::fs::write(&manifest, "project: another-matter\n").unwrap();
        let error = super::declare_legal_plan(&nested, "sample-estate", None).unwrap_err();
        assert_eq!(error.to_string(), "the site returned a different Project");
    }

    #[test]
    fn the_private_slack_channel_is_a_resource_url_in_the_live_patch() {
        let patch = |url| super::live_patch(LiveFields::default(), Some(url));
        let sent = patch(" https://slack.example.com/private ").unwrap();
        assert_eq!(
            json!(sent),
            json!({"internal_slack_channel_url": "https://slack.example.com/private"})
        );
        assert!(patch("not a url").is_err());
        assert!(patch("not provisioned").unwrap().is_empty());
        let fields = LiveFields {
            description: Some(" Synthetic matter "),
            calendar_id: Some("c_0123@group.calendar.example.com"),
            ..LiveFields::default()
        };
        let sent = super::live_patch(fields, None).unwrap();
        assert_eq!(sent["description"], "Synthetic matter");
        let bad = LiveFields {
            calendar_id: Some("not a calendar"),
            ..LiveFields::default()
        };
        assert!(super::live_patch(bad, None).is_err());
    }

    #[tokio::test]
    async fn a_manifest_that_does_not_parse_or_a_refused_clear_changes_nothing() {
        let (server, _login) = site(json!([])).await;
        let host = server.uri();
        let (dir, path) = checkout("project: [\n");
        assert!(outcome(dir.path(), request(&host)).await.is_err());
        assert!(super::declare_legal_plan(dir.path(), CODE, Some("Sample")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "project: [\n");

        let original = manifest_on("site.example.test");
        std::fs::write(&path, &original).unwrap();
        let clear = SetRequest {
            supplied: [None, None, Some("none"), None],
            ..request(&host)
        };
        let error = outcome(dir.path(), clear).await.unwrap_err();
        assert!(error.contains("slack reference refused (404"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        // A one-line `project:` has no map to hold a coordinate.
        let flat = format!("project: {CODE}\nhost: {host}\n");
        std::fs::write(&path, &flat).unwrap();
        let named = SetRequest {
            supplied: [Some("other@example.com"), None, None, None],
            ..request(&host)
        };
        let error = outcome(dir.path(), named).await.unwrap_err();
        assert!(error.contains("needs a nested project: map"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), flat);
    }

    #[tokio::test]
    async fn an_empty_drive_folder_clears_the_manifest_key_and_the_live_row() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let route = format!("/app/api/projects/{id}");
        answer(&server, "PATCH", &route, 200, json!({})).await;
        let original = format!(
            "{}  drive_folder_id: 1QaBcD_2-efGhIjKlMnOpQrStUv\n",
            manifest_on("site.example.test")
        );
        let (dir, path) = checkout(&original);
        let host = server.uri();
        let clear = SetRequest {
            live_fields: LiveFields {
                drive_folder_id: Some(""),
                ..LiveFields::default()
            },
            ..request(&host)
        };
        outcome(dir.path(), clear).await.unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, manifest_on("site.example.test"));
    }

    #[tokio::test]
    async fn a_supplied_notion_page_must_match_the_live_project() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) =
            site(json!([{"id": id, "code": CODE, "firm_id": FIRM, "brand": "sample"}])).await;
        let live = |page: &str| {
            json!({
                "code": CODE, "repository_url": null, "lawyer_dri": [], "client_dri": [],
                "private_slack_channel": null, "private_notion_page": page,
                "calendar_id": null, "legal_plan": null, "dangling_dri_person_ids": [],
            })
        };
        let route = format!("/app/api/project-surfaces/{id}");
        answer(&server, "GET", &route, 200, live(" ")).await;
        let (dir, _path) = checkout(&manifest_on("site.example.test"));
        let host = server.uri();
        let command = || SetRequest {
            from_live: true,
            supplied: [None, None, None, Some("https://notion.example.com/other")],
            ..request(&host)
        };
        let error = outcome(dir.path(), command()).await.unwrap_err();
        assert!(error.contains("disagrees with the live Project"), "{error}");
        let supplied = "https://notion.example.com/other";
        let handles = serde_json::from_value(live(supplied)).unwrap();
        super::check_notion_coordinate(CODE, supplied, &handles).unwrap();
        assert!(super::check_notion_coordinate("other", supplied, &handles).is_err());
    }

    #[test]
    fn declaring_the_recorded_legal_plan_leaves_the_manifest_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigator.yaml");
        let yaml = "project:\n  name: sample\n  host: site.example.test\n";
        std::fs::write(&path, yaml).unwrap();
        super::declare_legal_plan(dir.path(), "sample", None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), yaml);
        assert!(super::declare_legal_plan(dir.path(), "another", None).is_err());
    }
}
