//! Stage a single timekeeper's explicit billing trailer from a Project checkout.
use std::{
    io::Write as _,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{manifest, surfaces};

fn trailer_lines(description: &str) -> impl Iterator<Item = &str> {
    description
        .lines()
        .rev()
        .skip_while(|line| line.trim().is_empty())
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.strip_prefix("Billing-Time:"))
}

/// Format: Billing-Time: <hours in tenths> <work date> <entry UUID>.
/// Only machine fields leave the checkout. The lawyer supplies the client narrative at review.
fn trailer(description: &str) -> Result<(i32, NaiveDate, Uuid)> {
    let mut lines = trailer_lines(description);
    let fields: Vec<_> = lines
        .next()
        .context(
            "missing Billing-Time trailer; supply --hours and --date to navigator jj stage-time",
        )?
        .strip_prefix(' ')
        .context("leave a space after Billing-Time:")?
        .split_whitespace()
        .collect();
    ensure!(
        lines.next().is_none() && fields.len() == 3,
        "expected one Billing-Time trailer with hours, date, and UUID"
    );
    Ok((
        parse_tenths(fields[0])?,
        fields[1].parse()?,
        fields[2].parse()?,
    ))
}

fn parse_tenths(hours: &str) -> Result<i32> {
    let (whole, fraction) = hours
        .split_once('.')
        .context("use hours in exact tenths, such as 0.2")?;
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && fraction.len() == 1
            && fraction.as_bytes()[0].is_ascii_digit(),
        "use hours in exact tenths"
    );
    let tenths = whole
        .parse::<i32>()?
        .checked_mul(10)
        .and_then(|v| v.checked_add(i32::from(fraction.as_bytes()[0] - b'0')))
        .context("invalid hours")?;
    ensure!(
        (1..=240).contains(&tenths),
        "hours must be between 0.1 and 24.0"
    );
    Ok(tenths)
}

/// Snapshot change metadata without passing description text through a shell.
#[derive(Deserialize)]
pub(super) struct JujutsuChange {
    pub commit_id: String,
    pub change_id: String,
    pub description: String,
    author: String,
    pub signed: bool,
    pub conflict: bool,
    pub divergent: bool,
}

pub(super) fn changes(dir: &Path, revision: &str) -> Result<Vec<JujutsuChange>> {
    ensure!(dir.join(".jj").is_dir(), "run from a Jujutsu checkout root");
    let template = r#"json({"commit_id" => commit_id, "change_id" => change_id, "description" => description, "author" => author.email(), "signed" => if(signature, true, false), "conflict" => conflict, "divergent" => divergent}) ++ "\n""#;
    let output = Command::new("jj")
        .current_dir(dir)
        .args([
            "log",
            "--no-graph",
            "--no-pager",
            "-r",
            revision,
            "-T",
            template,
        ])
        .output()
        .context("read Jujutsu changes")?;
    ensure!(output.status.success(), "could not read Jujutsu revisions");
    String::from_utf8(output.stdout)?
        .lines()
        .map(|line| serde_json::from_str(line).context("decode Jujutsu change"))
        .collect()
}

pub(super) fn change(dir: &Path, revision: &str) -> Result<JujutsuChange> {
    let mut selected = changes(dir, revision)?;
    ensure!(selected.len() == 1, "select exactly one Jujutsu change");
    Ok(selected.remove(0))
}

#[derive(Serialize)]
struct Annotation<'a> {
    id: Uuid,
    change_id: &'a str,
    commit_id: &'a str,
    tenths: i32,
    performed_on: NaiveDate,
    /// The invoice wording: the change's message and the files it touched. With it, the time is entered at once;
    /// without it, the lawyer writes the wording at review (Nick and Waleed, 2026-12-07).
    #[serde(skip_serializing_if = "Option::is_none")]
    narrative: Option<String>,
}

/// The change's message without its trailer block, then the files it changed: the time entry's description.
fn narrative(description: &str, files: &[String]) -> Option<String> {
    use std::fmt::Write as _;
    const SHOWN: usize = 5;
    let lines: Vec<&str> = description.lines().collect();
    let mut end = lines.len();
    while end > 0 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    // The last paragraph is trailers (`Billing-Time:`, `Signed-off-by:` …) when every line is `Hyphenated-Key: value`.
    let start = lines[..end]
        .iter()
        .rposition(|line| line.trim().is_empty())
        .map_or(0, |blank| blank + 1);
    if start < end
        && lines[start..end].iter().all(|line| {
            line.split_once(':').is_some_and(|(key, _)| {
                key.contains('-') && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        })
    {
        end = start;
    }
    let message = lines[..end].join("\n").trim().to_owned();
    if message.is_empty() {
        return None;
    }
    let mut text = message;
    if !files.is_empty() {
        let names: Vec<&str> = files
            .iter()
            .take(SHOWN)
            .map(|path| path.rsplit('/').next().unwrap_or(path))
            .collect();
        let more = files.len().saturating_sub(SHOWN);
        text.push_str("\n\nFiles: ");
        text.push_str(&names.join(", "));
        if more > 0 {
            let _ = write!(text, " (+{more} more)");
        }
    }
    Some(text.chars().take(2000).collect())
}

/// The paths a change touched, read without a shell.
fn changed_files(dir: &Path, commit_id: &str) -> Vec<String> {
    Command::new("jj")
        .current_dir(dir)
        .args(["diff", "--name-only", "--no-pager", "-r", commit_id])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| {
            text.lines()
                .map(str::to_owned)
                .filter(|line| !line.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn annotations<'a>(
    changes: &'a [JujutsuChange],
    email: &str,
    explicit: bool,
    files: &dyn Fn(&str) -> Vec<String>,
) -> Result<Vec<Annotation<'a>>> {
    let mut annotations = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for change in changes {
        if !change.author.eq_ignore_ascii_case(email) {
            ensure!(
                !explicit,
                "the signed-in timekeeper must match the change author"
            );
            eprintln!(
                "billing: the author must stage time for change {}",
                change.change_id
            );
            continue;
        }
        ensure!(
            !change.conflict && !change.divergent,
            "resolve the change before staging time"
        );
        let (tenths, performed_on, id) = trailer(&change.description)
            .with_context(|| format!("read billing trailer on change {}", change.change_id))?;
        ensure!(
            ids.insert(id),
            "billing annotation UUID is reused on multiple changes"
        );
        annotations.push(Annotation {
            id,
            change_id: &change.change_id,
            commit_id: &change.commit_id,
            tenths,
            performed_on,
            narrative: narrative(&change.description, &files(&change.commit_id)),
        });
    }
    Ok(annotations)
}

fn description_for_time(description: &str, tenths: i32, date: NaiveDate) -> Result<Option<String>> {
    if trailer_lines(description).next().is_some() {
        let (saved_hours, saved_date, _) = trailer(description)?;
        ensure!(
            (saved_hours, saved_date) == (tenths, date),
            "the change already has different hours or a different work date"
        );
        return Ok(None);
    }

    let trailer = format!(
        "Billing-Time: {}.{} {date} {}",
        tenths / 10,
        tenths % 10,
        Uuid::new_v4()
    );
    let description = description.trim_end_matches(['\r', '\n']);
    Ok(Some(if description.is_empty() {
        trailer
    } else {
        format!("{description}\n\n{trailer}")
    }))
}

fn annotate(
    dir: &Path,
    selected: &JujutsuChange,
    hours: &str,
    date: NaiveDate,
) -> Result<JujutsuChange> {
    ensure!(
        !selected.conflict && !selected.divergent,
        "resolve the change before staging time"
    );
    ensure!(
        date <= chrono::Utc::now().date_naive(),
        "the work date cannot be in the future"
    );
    let tenths = parse_tenths(hours)?;
    let current = change(dir, &selected.change_id)?;
    ensure!(
        current.commit_id == selected.commit_id,
        "the change moved while preparing the annotation; retry"
    );
    let expected =
        if let Some(description) = description_for_time(&current.description, tenths, date)? {
            let expected = trailer(&description)?;
            let mut process = Command::new("jj")
                .current_dir(dir)
                .args(["describe", "--stdin", "--revision", &current.commit_id])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .context("start Jujutsu description update")?;
            let written = process
                .stdin
                .take()
                .context("open Jujutsu's input")
                .and_then(|mut stdin| {
                    stdin
                        .write_all(description.as_bytes())
                        .context("write the Billing Annotation")
                });
            let status = process
                .wait()
                .context("wait for the Jujutsu description update")?;
            written?;
            ensure!(
                status.success(),
                "Jujutsu could not update the selected change description"
            );
            expected
        } else {
            trailer(&current.description)?
        };

    let annotated = change(dir, &selected.change_id)?;
    ensure!(
        trailer(&annotated.description)? == expected,
        "the change's Billing Annotation differs from the requested time"
    );
    ensure!(
        annotated.signed,
        "sign the annotated change before staging time"
    );
    Ok(annotated)
}

pub async fn stage_in(dir: &Path, revision: &str, time: Option<(&str, NaiveDate)>) -> Result<()> {
    let change = change(dir, revision)?;
    stage_changes(dir, vec![change], true, time).await
}

pub(super) async fn stage_outgoing(dir: &Path, mut changes: Vec<JujutsuChange>) -> Result<()> {
    changes.retain(|change| trailer_lines(&change.description).next().is_some());
    stage_changes(dir, changes, false, None).await
}

async fn stage_changes(
    dir: &Path,
    mut changes: Vec<JujutsuChange>,
    explicit: bool,
    time: Option<(&str, NaiveDate)>,
) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let session = Session::open(dir).await?;
    if let Some((hours, date)) = time {
        let [selected] = changes.as_mut_slice() else {
            anyhow::bail!("select exactly one Jujutsu change");
        };
        ensure!(
            selected.author.eq_ignore_ascii_case(&session.email),
            "the signed-in timekeeper must match the change author"
        );
        *selected = annotate(dir, selected, hours, date)?;
    }
    let annotations = annotations(&changes, &session.email, explicit, &|commit| {
        changed_files(dir, commit)
    })?;
    session.post(annotations, explicit).await
}

/// The Project and the signed-in timekeeper a checkout stages time for.
struct Session {
    base: String,
    token: String,
    project: String,
    email: String,
}

impl Session {
    async fn open(dir: &Path) -> Result<Self> {
        let manifest = manifest::read(dir).context("missing Project manifest")?;
        let host = manifest.host.context("missing Project host")?;
        let project = manifest.project.context("missing Project code")?;
        let crate::remote::MatchingSession::Valid(base, token) =
            crate::remote::matching_stored_session(&host)?
        else {
            anyhow::bail!("sign in to the host in navigator.yaml before staging time")
        };
        let email = crate::login::fetch_whoami(&base, &token)
            .await?
            .email
            .context("the signed-in timekeeper needs a session email")?;
        Ok(Self {
            base,
            token,
            project,
            email,
        })
    }

    /// Send each annotation to Project Billing. A repeated annotation id is recorded once.
    async fn post(&self, annotations: Vec<Annotation<'_>>, explicit: bool) -> Result<()> {
        if annotations.is_empty() {
            return Ok(());
        }
        let Self {
            base,
            token,
            project,
            ..
        } = self;
        let project_id = surfaces::resolve_project_id(base, token, project).await?;
        let http = crate::remote::authenticated_client_builder(base)?
            .timeout(Duration::from_secs(30))
            .build()?;
        let endpoint = format!("{base}/app/api/projects/{project_id}/billing-annotations");
        for annotation in annotations {
            let response = http
                .post(&endpoint)
                .bearer_auth(token)
                .json(&annotation)
                .send()
                .await?;
            ensure!(
                response.status().is_success(),
                "staging change {} refused ({})",
                annotation.change_id,
                response.status()
            );
            let entered = response
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|body| body["entered"].as_bool())
                .unwrap_or(false);
            if entered {
                println!("billing: entered time for change {}", annotation.change_id);
            } else if !explicit || annotation.narrative.is_some() {
                println!("billing: staged change {} for review", annotation.change_id);
            }
        }
        Ok(())
    }
}

/// The work days a backfill reads, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub since: NaiveDate,
    pub until: NaiveDate,
}

impl Span {
    /// `since` is a date (YYYY-MM-DD), `today`, `yesterday`, `this-week`, `last-week` (Monday to Sunday), or a
    /// count of days or weeks ending today (`7d`, `2w`). `until` defaults to today, or to the Sunday of `last-week`.
    pub fn parse(since: &str, until: Option<NaiveDate>, today: NaiveDate) -> Result<Self> {
        use chrono::{Datelike as _, Days};
        let back = |days: u64| {
            today
                .checked_sub_days(Days::new(days))
                .context("the span starts too long ago")
        };
        let monday = back(u64::from(today.weekday().num_days_from_monday()))?;
        let (start, end) = match since {
            "today" => (today, today),
            "yesterday" => (back(1)?, back(1)?),
            "this-week" => (monday, today),
            "last-week" => {
                ensure!(until.is_none(), "last-week already ends on its Sunday; drop --until");
                let sunday = monday.pred_opt().context("the span starts too long ago")?;
                (sunday - Days::new(6), sunday)
            }
            relative if relative.ends_with(['d', 'w']) => {
                let (count, unit) = relative.split_at(relative.len() - 1);
                let count: u64 = count
                    .parse()
                    .ok()
                    .filter(|count| *count > 0)
                    .with_context(|| format!("use a positive count such as 7d or 2w, not {relative}"))?;
                let days = if unit == "w" { count * 7 } else { count };
                (back(days - 1)?, today)
            }
            date => (
                date.parse().with_context(|| {
                    format!("--since takes YYYY-MM-DD, today, yesterday, this-week, last-week, 7d or 2w, not {date}")
                })?,
                today,
            ),
        };
        let until = until.unwrap_or(end);
        ensure!(start <= until, "the span starts after it ends");
        Ok(Self {
            since: start,
            until,
        })
    }

    /// The changes authored on these days, as a Jujutsu revset.
    fn revset(self) -> String {
        let after = self.until.succ_opt().unwrap_or(self.until);
        format!(
            r#"author_date(after:"{}") & ~author_date(after:"{after}") & ~root()"#,
            self.since
        )
    }
}

/// A backfill's changes by what can be staged: only the timekeeper's own changes with a message count.
#[derive(Default)]
struct Selection {
    timed: Vec<JujutsuChange>,
    untimed: Vec<JujutsuChange>,
    unresolved: Vec<JujutsuChange>,
}

fn select(changes: Vec<JujutsuChange>, email: &str) -> Selection {
    let mut selection = Selection::default();
    for change in changes {
        if !change.author.eq_ignore_ascii_case(email) || change.description.trim().is_empty() {
            continue;
        }
        let bucket = if change.conflict || change.divergent {
            &mut selection.unresolved
        } else if trailer_lines(&change.description).next().is_some() {
            &mut selection.timed
        } else {
            &mut selection.untimed
        };
        bucket.push(change);
    }
    selection
}

/// Stage every Billing Annotation the signed-in timekeeper wrote in `span`, and list their changes without one.
/// Re-running a span is safe: Project Billing records each annotation id once.
pub async fn backfill(dir: &Path, span: Span) -> Result<()> {
    let changes = changes(dir, &span.revset())?;
    let session = Session::open(dir).await?;
    let Selection {
        timed,
        untimed,
        unresolved,
    } = select(changes, &session.email);
    for change in &unresolved {
        eprintln!(
            "billing: resolve change {} before staging its time",
            change.change_id
        );
    }
    for change in &untimed {
        let subject = change.description.lines().next().unwrap_or_default();
        println!(
            "billing: no hours on change {}: {subject}",
            change.change_id
        );
    }
    if !untimed.is_empty() {
        println!("billing: add hours with navigator jj stage-time --revision <change> --hours <h> --date <YYYY-MM-DD>");
    }
    let annotations = annotations(&timed, &session.email, false, &|commit| {
        changed_files(dir, commit)
    })?;
    let staged = annotations.len();
    session.post(annotations, false).await?;
    println!(
        "billing: {} to {}: {staged} with hours, {} without",
        span.since,
        span.until,
        untimed.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_login::{answer, site};
    use serde_json::json;

    const ROW: &str = "Billing-Time: 0.2 2026-11-20 00000000-0000-4000-8000-000000000001";

    #[test]
    fn a_change_message_and_its_files_become_the_time_description() {
        let description = format!("Draft the opposition to the motion to compel\n\nCites the meet-and-confer letters.\n\n{ROW}\nSigned-off-by: Nick\n");
        let files = (1..=7)
            .map(|n| format!("documents/Work Product/file-{n}.md"))
            .collect::<Vec<_>>();
        let text = narrative(&description, &files).unwrap();
        assert!(text.starts_with(
            "Draft the opposition to the motion to compel\n\nCites the meet-and-confer letters."
        ));
        assert!(!text.contains("Billing-Time"));
        assert!(text
            .ends_with("Files: file-1.md, file-2.md, file-3.md, file-4.md, file-5.md (+2 more)"));
        // A change with only its trailer has no wording: the lawyer writes it at review.
        assert_eq!(narrative(&format!("{ROW}\n"), &files), None);
        assert_eq!(narrative("Short note", &[]).as_deref(), Some("Short note"));
        assert_eq!(
            narrative("Research: statute of limitations", &[]).as_deref(),
            Some("Research: statute of limitations")
        );
    }

    fn authored(author: &str, description: &str) -> JujutsuChange {
        JujutsuChange {
            commit_id: "commit-one".into(),
            change_id: "change-one".into(),
            description: description.into(),
            author: author.into(),
            signed: true,
            conflict: false,
            divergent: false,
        }
    }

    #[test]
    fn explicit_time_preserves_the_description_and_the_retry_identity() {
        let date = "2026-11-20".parse().unwrap();
        let source = "Subject\n\n  Private note with formatting.\n";
        let described = description_for_time(source, 2, date).unwrap().unwrap();
        assert!(described
            .starts_with("Subject\n\n  Private note with formatting.\n\nBilling-Time: 0.2 "));
        let (tenths, saved_date, id) = trailer(&described).unwrap();
        assert_eq!((tenths, saved_date), (2, date));
        assert!(!id.is_nil());
        assert!(description_for_time(&described, 2, date).unwrap().is_none());
        assert!(description_for_time(&described, 3, date).is_err());
        assert!(description_for_time(&format!("{described}\n{ROW}"), 2, date).is_err());
    }

    #[tokio::test]
    async fn staging_posts_the_signed_in_authors_trailer_to_project_billing() {
        use wiremock::matchers::{body_json, method, path};
        let id = Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let host = server.uri();
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("navigator.yaml");
        let mine = || vec![authored("lawyer@example.com", &format!("Subject\n\n{ROW}"))];
        let root = dir.path();
        let stage = |changes| async move {
            stage_outgoing(root, changes)
                .await
                .map_err(|error| error.to_string())
        };

        assert_eq!(stage(Vec::new()).await, Ok(()));
        assert_eq!(
            stage(vec![authored("lawyer@example.com", "No trailer")]).await,
            Ok(())
        );
        assert_eq!(
            stage(mine()).await,
            Err("missing Project manifest".to_string())
        );
        let elsewhere = "project:\n  name: sample-matter\n  host: signed-out.example.test\n";
        std::fs::write(&manifest, elsewhere).unwrap();
        assert_eq!(
            stage(mine()).await,
            Err("sign in to the host in navigator.yaml before staging time".to_string())
        );

        std::fs::write(
            &manifest,
            elsewhere.replace("signed-out.example.test", &host),
        )
        .unwrap();
        let whoami = "/auth/cli/whoami";
        {
            let anonymous = json!({"role": "lawyer", "exp": 4_102_444_800_i64});
            let _whoami = wiremock::Mock::given(method("GET"))
                .and(path(whoami))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(anonymous))
                .mount_as_scoped(&server)
                .await;
            assert_eq!(
                stage(mine()).await,
                Err("the signed-in timekeeper needs a session email".to_string())
            );
        }
        let lawyer =
            json!({"email": "Lawyer@example.com", "role": "lawyer", "exp": 4_102_444_800_i64});
        answer(&server, "GET", whoami, 200, lawyer).await;
        assert_eq!(
            stage(vec![authored(
                "other@example.com",
                &format!("Subject\n\n{ROW}")
            )])
            .await,
            Ok(())
        );
        assert_eq!(
            stage(mine()).await,
            Err("staging change change-one refused (404 Not Found)".to_string())
        );
        wiremock::Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{id}/billing-annotations")))
            .and(body_json(json!({
                "id": "00000000-0000-4000-8000-000000000001",
                "change_id": "change-one",
                "commit_id": "commit-one",
                "tenths": 2,
                "performed_on": "2026-11-20",
                "narrative": "Subject",
            })))
            .respond_with(wiremock::ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(stage(mine()).await, Ok(()));
    }

    #[tokio::test]
    async fn changes_are_read_only_from_a_jujutsu_checkout_root() {
        let _jj = crate::projects::test_login::jj_stand_in();
        let dir = tempfile::tempdir().unwrap();
        let error = stage_in(dir.path(), "@", None).await.unwrap_err();
        assert_eq!(error.to_string(), "run from a Jujutsu checkout root");

        let store = dir.path().join(".jj");
        std::fs::create_dir(&store).unwrap();
        let record = json!({
            "commit_id": "commit-one", "change_id": "change-one", "description": "Subject\n",
            "author": "lawyer@example.com", "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(store.join("log"), format!("{record}\n")).unwrap();
        let selected = change(dir.path(), "@").unwrap();
        assert_eq!(selected.change_id, "change-one");
        assert!(selected.signed && !selected.conflict && !selected.divergent);

        std::fs::write(store.join("log"), format!("{record}\n{record}\n")).unwrap();
        let error = change(dir.path(), "@-::@").err().unwrap();
        assert_eq!(error.to_string(), "select exactly one Jujutsu change");
        std::fs::write(store.join("log"), "not a record\n").unwrap();
        let error = change(dir.path(), "@").err().unwrap();
        assert_eq!(error.to_string(), "decode Jujutsu change");
    }

    #[test]
    fn a_conflicted_change_or_a_reused_annotation_is_refused() {
        let description = format!("Subject\n\n{ROW}");
        let conflicted = JujutsuChange {
            conflict: true,
            ..authored("lawyer@example.com", &description)
        };
        let error = annotations(&[conflicted], "lawyer@example.com", true, &|_| Vec::new())
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "resolve the change before staging time");
        let twice = [
            authored("lawyer@example.com", &description),
            authored("lawyer@example.com", &description),
        ];
        let error = annotations(&twice, "lawyer@example.com", true, &|_| Vec::new())
            .err()
            .unwrap();
        assert!(error.to_string().contains("reused on multiple changes"));
        let untagged = [authored("lawyer@example.com", "Subject")];
        let error = annotations(&untagged, "lawyer@example.com", true, &|_| Vec::new())
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("read billing trailer on change change-one"));
    }

    #[test]
    fn automatic_staging_attributes_only_the_authenticated_authors_changes() {
        let changes = [
            JujutsuChange {
                commit_id: "commit-one".into(),
                change_id: "change-one".into(),
                description: "Change one\n\nBilling-Time: 0.2 2026-11-20 00000000-0000-4000-8000-000000000001".into(),
                author: "Lawyer@example.com".into(),
                signed: true,
                conflict: false,
                divergent: false,
            },
            JujutsuChange {
                commit_id: "commit-two".into(),
                change_id: "change-two".into(),
                description: "Change two\n\nBilling-Time: 0.3 2026-11-20 00000000-0000-4000-8000-000000000002".into(),
                author: "other@example.com".into(),
                signed: true,
                conflict: false,
                divergent: false,
            },
        ];
        let rows = annotations(&changes, "lawyer@example.com", false, &|_| Vec::new()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            serde_json::to_value(&rows[0]).unwrap(),
            serde_json::json!({
                "id": "00000000-0000-4000-8000-000000000001",
                "change_id": "change-one",
                "commit_id": "commit-one",
                "tenths": 2,
                "performed_on": "2026-11-20",
                "narrative": "Change one"
            })
        );
        assert!(annotations(&changes[1..], "lawyer@example.com", true, &|_| Vec::new()).is_err());
    }

    #[test]
    fn only_one_explicit_final_trailer_can_stage_exact_tenths() {
        let row = "Billing-Time: 0.2 2026-11-20 00000000-0000-4000-8000-000000000001";
        let description = format!("Private subject\n\n{row}\n");
        assert_eq!(trailer_lines(&description).count(), 1);
        assert_eq!(
            trailer_lines(&format!("{row}\n\nUnrelated body")).count(),
            0
        );
        assert_eq!(trailer_lines("Private subject\n\nBilling-Time:").count(), 1);
        assert_eq!(trailer(&description).unwrap().0, 2);
        assert_eq!(trailer(&description.replace('\n', "\r\n")).unwrap().0, 2);
        for invalid in [
            row.replace("0.2", "0.01"),
            row.replace("0.2", "24.1"),
            row.replace("0.2", "-0.2"),
            format!("{row}\n{row}"),
            format!("{row}\nBilling-Time:"),
            format!("{row}\n\nUnrelated body"),
            format!("{row}\r\n\r\nUnrelated body"),
        ] {
            assert!(trailer(&invalid).is_err());
        }
    }

    #[test]
    fn a_backfill_span_reads_dates_relative_counts_and_weeks() {
        let day = |text: &str| -> NaiveDate { text.parse().unwrap() };
        // Wednesday, 9 December 2026.
        let today = day("2026-12-09");
        let span = |since: &str, until: Option<&str>| {
            Span::parse(since, until.map(day), today)
                .map(|span| (span.since.to_string(), span.until.to_string()))
                .map_err(|error| error.to_string())
        };
        let ok = |since: &str, until: &str| Ok((since.to_owned(), until.to_owned()));
        assert_eq!(span("2026-12-01", None), ok("2026-12-01", "2026-12-09"));
        assert_eq!(
            span("2026-11-01", Some("2026-11-30")),
            ok("2026-11-01", "2026-11-30")
        );
        assert_eq!(span("today", None), ok("2026-12-09", "2026-12-09"));
        assert_eq!(span("yesterday", None), ok("2026-12-08", "2026-12-08"));
        assert_eq!(span("this-week", None), ok("2026-12-07", "2026-12-09"));
        assert_eq!(span("last-week", None), ok("2026-11-30", "2026-12-06"));
        assert_eq!(span("7d", None), ok("2026-12-03", "2026-12-09"));
        assert_eq!(span("1d", None), ok("2026-12-09", "2026-12-09"));
        assert_eq!(span("2w", None), ok("2026-11-26", "2026-12-09"));
        assert!(span("last-week", Some("2026-12-06"))
            .unwrap_err()
            .contains("drop --until"));
        assert!(span("0d", None).unwrap_err().contains("positive count"));
        assert!(span("soon", None).unwrap_err().contains("--since takes"));
        assert!(span("2026-12-10", None)
            .unwrap_err()
            .contains("starts after it ends"));
        assert_eq!(
            Span::parse("last-week", None, today).unwrap().revset(),
            r#"author_date(after:"2026-11-30") & ~author_date(after:"2026-12-07") & ~root()"#
        );
    }

    #[test]
    fn a_backfill_selects_only_the_timekeepers_described_changes() {
        let timed = format!("Draft the motion\n\n{ROW}");
        let changes = vec![
            authored("Lawyer@example.com", &timed),
            authored("lawyer@example.com", "Research the statute\n"),
            authored("lawyer@example.com", "  \n"),
            authored("other@example.com", &timed),
            JujutsuChange {
                conflict: true,
                ..authored("lawyer@example.com", &timed)
            },
            JujutsuChange {
                divergent: true,
                ..authored("lawyer@example.com", "Untimed and divergent")
            },
        ];
        let Selection {
            timed,
            untimed,
            unresolved,
        } = select(changes, "lawyer@example.com");
        assert_eq!(timed.len(), 1);
        assert!(timed[0].description.starts_with("Draft the motion"));
        assert_eq!(untimed.len(), 1);
        assert!(untimed[0].description.starts_with("Research the statute"));
        assert_eq!(unresolved.len(), 2);
    }

    #[tokio::test]
    async fn a_backfill_stages_the_spans_timed_changes_once_each() {
        use wiremock::matchers::{method, path};
        let _jj = crate::projects::test_login::jj_stand_in();
        let id = Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let dir = tempfile::tempdir().unwrap();
        let span = Span::parse("last-week", None, "2026-12-09".parse().unwrap()).unwrap();
        let error = backfill(dir.path(), span).await.unwrap_err();
        assert_eq!(error.to_string(), "run from a Jujutsu checkout root");

        let store = dir.path().join(".jj");
        std::fs::create_dir(&store).unwrap();
        let record = |change: &str, author: &str, description: String| {
            json!({
                "commit_id": format!("commit-{change}"), "change_id": change, "description": description,
                "author": author, "signed": true, "conflict": false, "divergent": false,
            })
        };
        let second = ROW.replace("000000000001", "000000000002");
        let log = [
            record(
                "one",
                "lawyer@example.com",
                format!("Draft the motion\n\n{ROW}"),
            ),
            record(
                "two",
                "lawyer@example.com",
                format!("Revise the motion\n\n{second}"),
            ),
            record(
                "three",
                "lawyer@example.com",
                "Call with the client\n".into(),
            ),
            record("four", "other@example.com", format!("Their work\n\n{ROW}")),
            json!({
                "commit_id": "commit-five", "change_id": "five", "description": "Merge the drafts\n",
                "author": "lawyer@example.com", "signed": true, "conflict": true, "divergent": false,
            }),
        ]
        .map(|record| format!("{record}\n"))
        .concat();
        std::fs::write(store.join("log"), log).unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!(
                "project:\n  name: sample-matter\n  host: {}\n",
                server.uri()
            ),
        )
        .unwrap();
        let lawyer =
            json!({"email": "lawyer@example.com", "role": "lawyer", "exp": 4_102_444_800_i64});
        answer(&server, "GET", "/auth/cli/whoami", 200, lawyer).await;
        wiremock::Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{id}/billing-annotations")))
            .respond_with(
                wiremock::ResponseTemplate::new(201).set_body_json(json!({"entered": true})),
            )
            .expect(4)
            .mount(&server)
            .await;
        // Running the same span twice sends the same annotation ids; the server keeps one of each.
        backfill(dir.path(), span).await.unwrap();
        backfill(dir.path(), span).await.unwrap();
        let calls = std::fs::read_to_string(store.join("calls")).unwrap();
        assert!(
            calls.contains(r#"author_date(after:"2026-11-30") & ~author_date(after:"2026-12-07")"#),
            "{calls}"
        );
        let posted: Vec<String> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .map(|request| {
                serde_json::from_slice::<serde_json::Value>(&request.body).unwrap()["change_id"]
                    .to_string()
            })
            .collect();
        assert_eq!(posted, [r#""one""#, r#""two""#, r#""one""#, r#""two""#]);
    }

    #[tokio::test]
    async fn explicit_time_writes_its_trailer_once_and_stages_it() {
        use wiremock::matchers::{method, path};
        let _jj = crate::projects::test_login::jj_stand_in();
        let id = Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join(".jj");
        std::fs::create_dir(&store).unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!(
                "project:\n  name: sample-matter\n  host: {}\n",
                server.uri()
            ),
        )
        .unwrap();
        let log = |author: &str| {
            let record = json!({
                "commit_id": "commit-one", "change_id": "one", "description": "Draft the \"motion\"\n",
                "author": author, "signed": true, "conflict": false, "divergent": false,
            });
            std::fs::write(store.join("log"), format!("{record}\n")).unwrap();
        };
        let lawyer =
            json!({"email": "lawyer@example.com", "role": "lawyer", "exp": 4_102_444_800_i64});
        answer(&server, "GET", "/auth/cli/whoami", 200, lawyer).await;
        wiremock::Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{id}/billing-annotations")))
            .respond_with(wiremock::ResponseTemplate::new(201))
            .expect(2)
            .mount(&server)
            .await;
        let day: NaiveDate = "2026-11-20".parse().unwrap();
        let stage = |hours: &'static str, date: NaiveDate| {
            let dir = dir.path().to_path_buf();
            async move {
                stage_in(&dir, "@", Some((hours, date)))
                    .await
                    .map_err(|error| error.to_string())
            }
        };

        // Someone else's change takes no time from this timekeeper.
        log("other@example.com");
        assert_eq!(
            stage("0.2", day).await,
            Err("the signed-in timekeeper must match the change author".into())
        );
        log("lawyer@example.com");
        assert!(stage(
            "0.2",
            chrono::Utc::now().date_naive() + chrono::Days::new(2)
        )
        .await
        .is_err());
        // The trailer is written onto the change, and staging the same time again leaves it alone.
        stage("0.2", day).await.unwrap();
        let described = std::fs::read_to_string(store.join("log")).unwrap();
        let (tenths, performed_on, annotation) =
            trailer(&change(dir.path(), "@").unwrap().description).unwrap();
        assert_eq!((tenths, performed_on), (2, day), "{described}");
        stage("0.2", day).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(store.join("log")).unwrap(),
            described
        );
        assert_eq!(
            stage("0.3", day).await,
            Err("the change already has different hours or a different work date".into())
        );
        let posted: Vec<serde_json::Value> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect();
        assert_eq!(posted.len(), 2);
        assert!(posted
            .iter()
            .all(|body| body["id"] == json!(annotation) && body["tenths"] == 2));
    }

    #[tokio::test]
    async fn an_explicit_change_with_its_files_is_entered_at_once() {
        use wiremock::matchers::{body_json, method, path};
        let _jj = crate::projects::test_login::jj_stand_in();
        let id = Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!(
                "project:\n  name: sample-matter\n  host: {}\n",
                server.uri()
            ),
        )
        .unwrap();
        let store = dir.path().join(".jj");
        std::fs::create_dir(&store).unwrap();
        let record = json!({
            "commit_id": "commit-one", "change_id": "change-one",
            "description": format!("Subject\n\n{ROW}\n"),
            "author": "lawyer@example.com", "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(store.join("log"), format!("{record}\n")).unwrap();
        std::fs::write(store.join("diff"), "documents/brief.md\n\nnotes/call.md\n").unwrap();
        assert_eq!(
            changed_files(dir.path(), "commit-one"),
            ["documents/brief.md", "notes/call.md"]
        );
        let lawyer =
            json!({"email": "lawyer@example.com", "role": "lawyer", "exp": 4_102_444_800_i64});
        answer(&server, "GET", "/auth/cli/whoami", 200, lawyer).await;
        wiremock::Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{id}/billing-annotations")))
            .and(body_json(json!({
                "id": "00000000-0000-4000-8000-000000000001",
                "change_id": "change-one",
                "commit_id": "commit-one",
                "tenths": 2,
                "performed_on": "2026-11-20",
                "narrative": "Subject\n\nFiles: brief.md, call.md",
            })))
            .respond_with(
                wiremock::ResponseTemplate::new(201).set_body_json(json!({"entered": true})),
            )
            .expect(2)
            .mount(&server)
            .await;
        stage_in(dir.path(), "@", None).await.unwrap();
        // Naming the time the change already carries stages it again without rewriting it.
        let date = "2026-11-20".parse().unwrap();
        stage_in(dir.path(), "@", Some(("0.2", date)))
            .await
            .unwrap();
        let tomorrow = chrono::Utc::now().date_naive() + chrono::Days::new(1);
        let error = stage_in(dir.path(), "@", Some(("0.2", tomorrow)))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "the work date cannot be in the future");
        // Outside a Jujutsu checkout the stand-in fails, and a change lists no files.
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(changed_files(elsewhere.path(), "commit-one").is_empty());
    }
}
