//! Fill official court forms from a checked-out Project and its signed-in Counsel.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, ensure, Context, Result};
use clap::Subcommand;
use model::counsel::{CounselBlock, CredentialStatus};
use serde::Deserialize;
use word::matter::Matter;

const MC050: &str = "ca__substitution_of_attorney";
const FORMER: &str = "custom_single_choice__former_representation";

#[derive(Subcommand)]
pub(crate) enum FormCmd {
    /// Fill the official form and write its printable review copy.
    Fill {
        /// Form code, such as mc-050.
        form: String,
        /// The code of the checked-out Project.
        #[arg(long)]
        project: String,
        /// Local PDF path. If omitted, write a private temporary file.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// List statewide Washington dissolution forms and the supplied local filing configuration.
    WaPlan(crate::form_washington::Plan),
    /// Check a private Washington family-law review PDF against confirmed Answers.
    Check {
        form: String,
        #[arg(long)]
        answers_file: PathBuf,
        #[arg(long)]
        pdf: PathBuf,
        /// Review an opening packet before the clerk assigns a case number.
        #[arg(long)]
        new_case: bool,
    },
}

pub(crate) async fn run(action: FormCmd) -> ExitCode {
    let result = match action {
        FormCmd::Fill { form, project, out } => fill(&form, &project, out.as_deref()).await,
        FormCmd::WaPlan(plan) => plan.render(),
        FormCmd::Check {
            form,
            answers_file,
            pdf,
            new_case,
        } => crate::form_washington::check(&form, &answers_file, &pdf, new_case),
    };
    crate::billing::finish("form", result)
}

#[derive(Deserialize)]
struct FormMatter {
    matter: Matter,
    court_record: CourtRecord,
    representation: Representation,
}

#[derive(Deserialize)]
struct CourtRecord {
    county: String,
    branch: String,
    street: String,
    mailing_address: String,
    city_zip: String,
}

#[derive(Deserialize)]
struct Representation {
    party: String,
    case_name: String,
    former: FormerRepresentation,
    former_attorney: Option<String>,
    #[serde(default)]
    former_counsel_consents: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FormerRepresentation {
    SelfRepresented,
    Attorney,
}

fn project_context(project: &str) -> Result<(String, FormMatter)> {
    ensure!(
        !project.is_empty()
            && project
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "supply a Project code"
    );
    let current = std::env::current_dir()?;
    let manifest = current
        .ancestors()
        .map(|dir| dir.join("navigator.yaml"))
        .find(|path| {
            std::fs::read_to_string(path).is_ok_and(|contents| {
                crate::projects::manifest::parse(&contents)
                    .is_ok_and(|declaration| declaration.project.as_deref() == Some(project))
            })
        })
        .unwrap_or(
            crate::projects::workspace_root::selected(None)?
                .join(project)
                .join("navigator.yaml"),
        );
    let contents =
        std::fs::read_to_string(&manifest).context("read the Project's navigator.yaml")?;
    let declaration =
        crate::projects::manifest::parse(&contents).map_err(|error| anyhow!(error))?;
    ensure!(
        declaration.project.as_deref() == Some(project),
        "navigator.yaml names a different Project"
    );
    let host = declaration.host.context("missing Project host")?;
    let facts: serde_yaml::Value = serde_yaml::from_str(&contents)
        .map_err(|_| anyhow!("read Project facts in navigator.yaml"))?;
    for key in ["matter", "court_record", "representation"] {
        ensure!(facts.get(key).is_some(), "missing required key `{key}`");
    }
    let matter = serde_yaml::from_value(facts).map_err(|_| {
        anyhow!("check the matter, court_record, and representation fields in navigator.yaml")
    })?;
    Ok((host, matter))
}

async fn fill(form: &str, project: &str, out: Option<&Path>) -> Result<String> {
    ensure!(
        matches!(form, "mc-050" | MC050),
        "no Project-backed fill for form `{form}`"
    );
    let (host, matter) = project_context(project)?;
    let client = crate::remote::DocumentClient::connect(Some(&host), project).await?;
    let counsel = crate::counsel::fetch_block(client.base(), client.token(), "CA").await?;
    let answers = required_answers(&matter, &counsel)?;
    let form = forms::get(MC050)?.context("MC-050 is missing from the official forms registry")?;
    let blank = crate::forms_render::fetch_from_site(MC050, client.base(), client.token()).await?;
    form.verify(&blank)?;
    let pdf = review_copy(&blank, &answers)?;
    let path = write_review_copy(out, &pdf)?;
    Ok(format!(
        "Wrote flattened MC-050 signature page to {}",
        path.display()
    ))
}

fn write_review_copy(out: Option<&Path>, pdf: &[u8]) -> Result<PathBuf> {
    let mut file = tempfile::Builder::new();
    file.prefix("mc-050-").suffix(".pdf");
    let mut temp = if let Some(out) = out {
        file.tempfile_in(
            out.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?
    } else {
        file.tempfile()?
    };
    temp.write_all(pdf)?;
    if let Some(out) = out {
        temp.persist(out)?;
        Ok(out.to_path_buf())
    } else {
        Ok(temp.keep()?.1)
    }
}

fn required(value: &str, key: &str) -> Result<String> {
    let value = value.trim();
    ensure!(!value.is_empty(), "missing required key `{key}`");
    Ok(value.to_owned())
}

fn required_answers(
    matter: &FormMatter,
    counsel: &CounselBlock,
) -> Result<BTreeMap<String, String>> {
    let record = &matter.court_record;
    let representation = &matter.representation;
    let party = matter
        .matter
        .parties
        .iter()
        .find(|party| party.name == representation.party)
        .context("representation.party must match a named matter party")?;
    let admission = counsel
        .admission
        .as_ref()
        .filter(|row| row.status == CredentialStatus::Active)
        .context("missing an active California bar admission for Counsel")?;
    let office = counsel.office.as_ref().context("missing Counsel office")?;
    let (city, street) = office
        .address
        .split_last()
        .context("missing Counsel office address")?;
    let name = required(&counsel.identity.name, "counsel.name")?;
    let number = required(&admission.number, "counsel.bar_number")?;
    let firm = required(&counsel.identity.firm, "counsel.firm")?;
    let address = required(&street.join(", "), "counsel.street")?;
    let city = required(city, "counsel.city_zip")?;
    let role = required(&party.role, "party.role")?;
    let mut out: BTreeMap<String, String> = [
        (
            "custom_text__attorney_caption",
            format!("{name}, SBN {number}"),
        ),
        ("entity__incoming_firm.name", firm.clone()),
        ("custom_text__attorney_street", address.clone()),
        ("custom_text__attorney_city", city.clone()),
        (
            "custom_phone__attorney_phone",
            required(&office.phone, "counsel.phone")?,
        ),
        (
            "person__firm.email",
            required(&counsel.identity.email, "counsel.email")?,
        ),
        ("person__client.name", required(&party.name, "party.name")?),
        (
            "custom_text__county",
            required(&record.county, "court_record.county")?,
        ),
        (
            "custom_text__court_street",
            required(&record.street, "court_record.street")?,
        ),
        (
            "custom_text__court_mail",
            required(&record.mailing_address, "court_record.mailing_address")?,
        ),
        (
            "custom_text__court_city",
            required(&record.city_zip, "court_record.city_zip")?,
        ),
        (
            "custom_text__branch",
            required(&record.branch, "court_record.branch")?,
        ),
        (
            "custom_text__caption",
            required(&representation.case_name, "representation.case_name")?,
        ),
        (
            "custom_text__case_number",
            required(&matter.matter.case_number, "matter.case_number")?,
        ),
        ("person__firm.name", name),
        ("custom_text__bar_number", number),
        (
            "custom_text__firm_address",
            format!("{firm}\n{address}\n{city}"),
        ),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value))
    .collect();
    add_representation_answers(&mut out, representation, role)?;
    Ok(out)
}

fn add_representation_answers(
    out: &mut BTreeMap<String, String>,
    representation: &Representation,
    role: String,
) -> Result<()> {
    let role_key = role.to_ascii_lowercase();
    if matches!(
        role_key.as_str(),
        "petitioner" | "respondent" | "plaintiff" | "defendant"
    ) {
        out.insert("custom_single_choice__party_role".into(), role_key);
    } else {
        out.insert("custom_single_choice__party_role".into(), "other".into());
        out.insert("custom_text__other_role".into(), role);
    }
    match representation.former {
        FormerRepresentation::SelfRepresented => {
            out.insert(FORMER.into(), "self".into());
        }
        FormerRepresentation::Attorney => {
            let former = representation
                .former_attorney
                .as_deref()
                .unwrap_or_default();
            out.insert(
                "person__former_attorney.name".into(),
                required(former, "representation.former_attorney")?,
            );
            out.insert(FORMER.into(), "attorney".into());
            if representation.former_counsel_consents {
                out.insert(
                    "custom_single_choice__former_counsel_consents".into(),
                    "1".into(),
                );
            }
        }
    }
    Ok(())
}

fn review_copy(blank: &[u8], answers: &BTreeMap<String, String>) -> Result<Vec<u8>> {
    let values =
        forms::fill_values(MC050, answers)?.context("MC-050 has no verified field manifest")?;
    let filled = pdf::fill_acroform(blank, &values)?;
    let flattened = pdf::flatten(&filled)?;
    let page = pdf::passage::page_render(&flattened, 0)?;
    let page = if answers.get(FORMER).is_some_and(|value| value == "self") {
        pdf::acroform::without_signing_lines(
            &page,
            &[
                "nlsig-former_attorney-signature-1",
                "nlsig-former_attorney-date-1",
            ],
        )?
    } else {
        page
    };
    ensure!(
        pdf::acroform::widget_annotation_count(&page)? == 0,
        "MC-050 still has interactive fields"
    );
    let placements = pdf::passage::tokens(&page, "nlsig-")?;
    let expected = forms::reauthor::first_page_signing_lines(MC050);
    let self_represented = answers.get(FORMER).is_some_and(|value| value == "self");
    for &(anchor, _, _) in expected {
        let matches: Vec<_> = placements
            .iter()
            .filter(|token| token.text == anchor)
            .collect();
        if self_represented && anchor.starts_with("nlsig-former_attorney-") {
            ensure!(matches.is_empty(), "unexpected signing field `{anchor}`");
        } else {
            ensure!(
                matches.len() == 1 && matches[0].rect.is_some(),
                "missing, repeated or unmeasurable signing field `{anchor}`"
            );
        }
    }
    Ok(page)
}
