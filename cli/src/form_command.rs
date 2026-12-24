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
        /// Official Washoe D-4 blank PDF for a local review fill.
        #[arg(long, requires = "answers_file")]
        source: Option<PathBuf>,
        /// Confirmed private Answers for the Washoe D-4 review fill.
        #[arg(long, requires = "source")]
        answers_file: Option<PathBuf>,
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
        FormCmd::Fill {
            form,
            project,
            out,
            source,
            answers_file,
        } => match (
            crate::form_washoe_d4::is_d4(&form),
            source.as_deref(),
            answers_file.as_deref(),
        ) {
            (true, Some(source), Some(answers)) => {
                crate::form_washoe_d4::run(&project, source, answers, out.as_deref())
            }
            (true, _, _) => Err(anyhow!("Washoe D-4 requires --source and --answers-file")),
            (false, None, None) => match std::env::current_dir() {
                Ok(current) => fill(&current, &form, &project, out.as_deref()).await,
                Err(error) => Err(error.into()),
            },
            (false, _, _) => Err(anyhow!(
                "--source and --answers-file are available for Washoe D-4"
            )),
        },
        FormCmd::WaPlan(plan) => Ok(plan.render()),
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

fn project_context(current: &Path, project: &str) -> Result<(String, FormMatter)> {
    ensure!(
        !project.is_empty()
            && project
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "supply a Project code"
    );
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
            crate::projects::workspace_root::root()?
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
        .expect("invariant: a manifest that parsed is a YAML document");
    for key in ["matter", "court_record", "representation"] {
        ensure!(facts.get(key).is_some(), "missing required key `{key}`");
    }
    let matter = serde_yaml::from_value(facts).map_err(|_| {
        anyhow!("check the matter, court_record, and representation fields in navigator.yaml")
    })?;
    Ok((host, matter))
}

async fn fill(current: &Path, form: &str, project: &str, out: Option<&Path>) -> Result<String> {
    let pinned = |blank: &[u8]| -> Result<()> {
        let form =
            forms::get(MC050)?.context("MC-050 is missing from the official forms registry")?;
        Ok(form.verify(blank)?)
    };
    fill_verified(&pinned, current, form, project, out).await
}

async fn fill_verified(
    verify: &(dyn Fn(&[u8]) -> Result<()> + Sync),
    current: &Path,
    form: &str,
    project: &str,
    out: Option<&Path>,
) -> Result<String> {
    ensure!(
        matches!(form, "mc-050" | MC050),
        "no Project-backed fill for form `{form}`"
    );
    let (host, matter) = project_context(current, project)?;
    let client = crate::remote::DocumentClient::connect(Some(&host), project).await?;
    let counsel = crate::counsel::fetch_block(client.base(), client.token(), "CA").await?;
    let answers = required_answers(&matter, &counsel)?;
    let blank = crate::forms_render::fetch_from_site(MC050, client.base(), client.token()).await?;
    verify(&blank)?;
    let pdf = review_copy(&blank, &answers)?;
    let path = write_review_copy("mc-050-", out, &pdf)?;
    Ok(format!(
        "Wrote flattened MC-050 signature page to {}",
        path.display()
    ))
}

pub(crate) fn write_review_copy(prefix: &str, out: Option<&Path>, pdf: &[u8]) -> Result<PathBuf> {
    let mut file = tempfile::Builder::new();
    file.prefix(prefix).suffix(".pdf");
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
            required(counsel.identity.counsel_email(), "counsel.email")?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use model::counsel::{CounselIdentity, CounselOffice, CredentialEdit};
    use uuid::Uuid;
    use word::matter::Party;

    fn counsel(
        status: CredentialStatus,
        office: Option<CounselOffice>,
        name: &str,
    ) -> CounselBlock {
        CounselBlock {
            identity: CounselIdentity {
                booking_url: None,
                person_id: Uuid::nil(),
                name: name.into(),
                email: "pat@example.test".into(),
                attorney_email: None,
                firm: "Sample Firm".into(),
                brand: "Neon Law".into(),
            },
            jurisdiction: "CA".into(),
            admission: Some(CredentialEdit {
                number: "123456".into(),
                status,
                license_url: None,
            }),
            office,
        }
    }

    fn office() -> CounselOffice {
        CounselOffice {
            state: "CA".into(),
            address: vec!["100 Main St".into(), "Sampleton, CA 90000".into()],
            phone: "(000) 555-0100".into(),
            fallback: false,
        }
    }

    fn form_matter(
        role: &str,
        former: FormerRepresentation,
        former_attorney: Option<&str>,
        consents: bool,
    ) -> FormMatter {
        FormMatter {
            matter: Matter {
                case_number: "00CV1".into(),
                parties: vec![Party {
                    name: "Ada Client".into(),
                    role: role.into(),
                }],
                ..Matter::default()
            },
            court_record: CourtRecord {
                county: "Sample".into(),
                branch: "Downtown".into(),
                street: "1 Court Way".into(),
                mailing_address: "PO Box 1".into(),
                city_zip: "Sampleton 90000".into(),
            },
            representation: Representation {
                party: "Ada Client".into(),
                case_name: "Client v. Other".into(),
                former,
                former_attorney: former_attorney.map(str::to_owned),
                former_counsel_consents: consents,
            },
        }
    }

    #[test]
    fn required_answers_name_the_incoming_attorney_and_the_former_representation() {
        let self_rep = required_answers(
            &form_matter(
                "Petitioner",
                FormerRepresentation::SelfRepresented,
                None,
                false,
            ),
            &counsel(CredentialStatus::Active, Some(office()), "Pat Sample"),
        )
        .unwrap();
        assert_eq!(
            self_rep["custom_text__attorney_caption"],
            "Pat Sample, SBN 123456"
        );
        assert_eq!(self_rep["custom_single_choice__party_role"], "petitioner");
        assert_eq!(self_rep[FORMER], "self");
        assert!(!self_rep.contains_key("person__former_attorney.name"));

        let attorney = required_answers(
            &form_matter(
                "Defendant",
                FormerRepresentation::Attorney,
                Some("Lee Prior"),
                true,
            ),
            &counsel(CredentialStatus::Active, Some(office()), "Pat Sample"),
        )
        .unwrap();
        assert_eq!(attorney["custom_single_choice__party_role"], "defendant");
        assert_eq!(attorney[FORMER], "attorney");
        assert_eq!(attorney["person__former_attorney.name"], "Lee Prior");
        assert_eq!(
            attorney["custom_single_choice__former_counsel_consents"],
            "1"
        );

        let other = required_answers(
            &form_matter(
                "Guardian",
                FormerRepresentation::Attorney,
                Some("Lee Prior"),
                false,
            ),
            &counsel(CredentialStatus::Active, Some(office()), "Pat Sample"),
        )
        .unwrap();
        assert_eq!(other["custom_single_choice__party_role"], "other");
        assert_eq!(other["custom_text__other_role"], "Guardian");
        assert!(!other.contains_key("custom_single_choice__former_counsel_consents"));
    }

    #[test]
    fn required_answers_refuse_a_missing_party_inactive_bar_or_empty_office() {
        let active = counsel(CredentialStatus::Active, Some(office()), "Pat Sample");
        let mut unknown_party = form_matter(
            "Petitioner",
            FormerRepresentation::SelfRepresented,
            None,
            false,
        );
        unknown_party.representation.party = "Nobody".into();
        assert!(required_answers(&unknown_party, &active)
            .unwrap_err()
            .to_string()
            .contains("representation.party"));

        assert!(required_answers(
            &form_matter(
                "Petitioner",
                FormerRepresentation::SelfRepresented,
                None,
                false
            ),
            &counsel(CredentialStatus::Inactive, Some(office()), "Pat Sample"),
        )
        .unwrap_err()
        .to_string()
        .contains("active California bar"));

        let mut empty_office = office();
        empty_office.address.clear();
        assert!(required_answers(
            &form_matter(
                "Petitioner",
                FormerRepresentation::SelfRepresented,
                None,
                false
            ),
            &counsel(CredentialStatus::Active, Some(empty_office), "Pat Sample"),
        )
        .is_err());
        assert!(required_answers(
            &form_matter(
                "Petitioner",
                FormerRepresentation::SelfRepresented,
                None,
                false
            ),
            &counsel(CredentialStatus::Active, None, "Pat Sample"),
        )
        .unwrap_err()
        .to_string()
        .contains("Counsel office"));
        assert!(required_answers(
            &form_matter("Petitioner", FormerRepresentation::Attorney, None, false),
            &active,
        )
        .unwrap_err()
        .to_string()
        .contains("former_attorney"));
        assert!(required("", "counsel.name").is_err());
        assert_eq!(required("  Pat  ", "counsel.name").unwrap(), "Pat");
    }

    #[test]
    fn a_review_copy_needs_the_official_blank_form() {
        let answers = required_answers(
            &form_matter(
                "Petitioner",
                FormerRepresentation::SelfRepresented,
                None,
                false,
            ),
            &counsel(CredentialStatus::Active, Some(office()), "Pat Sample"),
        )
        .unwrap();
        assert!(review_copy(b"%PDF-1.7 synthetic", &answers).is_err());
    }

    #[test]
    fn write_review_copy_persists_bytes_to_the_named_path() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("mc-050.pdf");
        let path = write_review_copy("mc-050-", Some(&out), b"%PDF-review").unwrap();
        assert_eq!(path, out);
        assert_eq!(std::fs::read(&path).unwrap(), b"%PDF-review");
        let scratch = write_review_copy("mc-050-", None, b"%PDF-temp").unwrap();
        assert!(scratch.extension().is_some_and(|ext| ext == "pdf"));
        assert_eq!(std::fs::read(&scratch).unwrap(), b"%PDF-temp");
        let _ = std::fs::remove_file(scratch);
    }

    #[test]
    fn project_context_needs_a_lowercase_project_code() {
        let empty = context_error(Path::new("."), "");
        assert!(empty.contains("Project code"), "{empty}");
        let mixed = context_error(Path::new("."), "Sample Matter");
        assert!(mixed.contains("Project code"), "{mixed}");
    }

    #[tokio::test]
    async fn fill_and_run_refuse_a_form_without_a_project_backed_renderer() {
        let error = fill(Path::new("."), "fl-100", "sample-matter", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("no Project-backed fill"));
        let code = run(FormCmd::Fill {
            form: "fl-100".into(),
            project: "sample-matter".into(),
            out: None,
            source: None,
            answers_file: None,
        })
        .await;
        assert_eq!(code, ExitCode::FAILURE);
        let check = run(FormCmd::Check {
            form: "not-a-form".into(),
            answers_file: PathBuf::from("missing.yaml"),
            pdf: PathBuf::from("missing.pdf"),
            new_case: true,
        })
        .await;
        assert_eq!(check, ExitCode::FAILURE);
    }

    const FACTS: &str = "matter:
  case_number: 00CV1
  parties:
    - name: Ada Client
      role: Petitioner
court_record:
  county: Sample
  branch: Downtown
  street: 1 Court Way
  mailing_address: PO Box 1
  city_zip: Sampleton 90000
representation:
  party: Ada Client
  case_name: Client v. Other
  former: self_represented
";

    fn checkout(host: &str, facts: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  name: sample-matter\n  host: {host}\n{facts}"),
        )
        .unwrap();
        dir
    }

    fn context_error(current: &Path, project: &str) -> String {
        let refusal = project_context(current, project).err();
        refusal.expect("the Project context is refused").to_string()
    }

    #[test]
    fn project_context_reads_the_nearest_matching_manifest_and_its_form_facts() {
        let dir = checkout("www.example.test", FACTS);
        let nested = dir.path().join("drafts/letters");
        std::fs::create_dir_all(&nested).unwrap();
        let (host, matter) = project_context(&nested, "sample-matter").unwrap();
        assert_eq!(host, "www.example.test");
        assert_eq!(matter.matter.case_number, "00CV1");
        assert_eq!(matter.court_record.branch, "Downtown");
        assert_eq!(matter.representation.party, "Ada Client");
        assert!(matches!(
            matter.representation.former,
            FormerRepresentation::SelfRepresented
        ));

        let missing = checkout(
            "www.example.test",
            &FACTS.replace("court_record:", "court_notes:"),
        );
        assert!(context_error(missing.path(), "sample-matter")
            .contains("missing required key `court_record`"));
        let malformed = checkout(
            "www.example.test",
            &FACTS.replace("former: self_represented", "former: unknown"),
        );
        assert!(context_error(malformed.path(), "sample-matter")
            .contains("check the matter, court_record, and representation"));
        assert!(context_error(dir.path(), "sample-absent-matter-7f3c")
            .contains("read the Project's navigator.yaml"));
    }

    #[tokio::test]
    async fn fill_refuses_a_blank_that_differs_from_the_pinned_official_form() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([
            {"id": Uuid::now_v7(), "code": "sample-matter"}
        ]))
        .await;
        answer(
            &server,
            "GET",
            "/app/api/counsel/CA",
            200,
            serde_json::to_value(counsel(
                CredentialStatus::Active,
                Some(office()),
                "Pat Sample",
            ))
            .unwrap(),
        )
        .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/app/api/forms/{MC050}/blank"
            )))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_bytes(b"%PDF-1.7 synthetic".to_vec()),
            )
            .expect(1)
            .mount(&server)
            .await;
        let dir = checkout(&server.uri(), FACTS);
        let out = dir.path().join("mc-050.pdf");
        assert!(fill(dir.path(), "mc-050", "sample-matter", Some(&out))
            .await
            .is_err());
        assert!(!out.exists());
    }

    #[tokio::test]
    async fn fill_writes_a_review_copy_from_the_projects_facts_and_counsel() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(serde_json::json!([
            {"id": Uuid::now_v7(), "code": "sample-matter"}
        ]))
        .await;
        let block = counsel(CredentialStatus::Active, Some(office()), "Pat Sample");
        let body = serde_json::to_value(&block).unwrap();
        answer(&server, "GET", "/app/api/counsel/CA", 200, body).await;
        let dir = checkout(&server.uri(), FACTS);
        let (_, matter) = project_context(dir.path(), "sample-matter").unwrap();
        let answers = required_answers(&matter, &block).unwrap();
        let lines = forms::reauthor::first_page_signing_lines(MC050);
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/app/api/forms/{MC050}/blank"
            )))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_bytes(synthetic_blank(&answers, lines)),
            )
            .mount(&server)
            .await;
        let out = dir.path().join("mc-050.pdf");
        let accept = |_: &[u8]| Ok(());
        let said = fill_verified(&accept, dir.path(), "mc-050", "sample-matter", Some(&out))
            .await
            .unwrap();
        assert!(said.contains("signature page"));
        let copy = std::fs::read(&out).unwrap();
        assert_eq!(pdf::acroform::widget_annotation_count(&copy).unwrap(), 0);
    }

    #[tokio::test]
    async fn fill_routes_source_and_answers_only_to_the_washoe_d4_review_fill() {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(subcommand)]
            form: FormCmd,
        }
        let parse = |args: &[&str]| {
            <Cli as clap::Parser>::try_parse_from(
                std::iter::once("form").chain(args.iter().copied()),
            )
            .unwrap()
            .form
        };
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("blank.pdf");
        let answers = scratch.path().join("answers.yaml");
        let (source, answers) = (source.to_str().unwrap(), answers.to_str().unwrap());
        for args in [
            vec!["fill", "washoe-d4", "--project", "sample-matter"],
            vec![
                "fill",
                "mc-050",
                "--project",
                "sample-matter",
                "--source",
                source,
                "--answers-file",
                answers,
            ],
            vec![
                "fill",
                "washoe-d4",
                "--project",
                "sample-matter",
                "--source",
                source,
                "--answers-file",
                answers,
            ],
        ] {
            assert_eq!(run(parse(&args)).await, ExitCode::FAILURE, "{args:?}");
        }
        assert!(!scratch.path().join("blank.pdf").exists());
        assert_eq!(
            run(parse(&["wa-plan", "--children"])).await,
            ExitCode::SUCCESS
        );
    }

    /// A one-page blank with a field for every value MC-050 files and the
    /// signing lines the vendored form prints.
    fn synthetic_blank(answers: &BTreeMap<String, String>, lines: &[(&str, i32, i32)]) -> Vec<u8> {
        let values = forms::fill_values(MC050, answers).unwrap().unwrap();
        let fields: Vec<_> = values
            .keys()
            .map(|name| pdf::acroform::PositionedField {
                name: name.clone(),
                page: 1,
                rect: [100.0, 100.0, 200.0, 120.0],
                checkbox: false,
            })
            .collect();
        let page = pdf::render("Substitution of Attorney").unwrap();
        let blank = pdf::acroform::with_positioned_fields(&page, &fields).unwrap();
        pdf::acroform::with_signing_lines(blank, lines).unwrap()
    }

    #[test]
    fn a_review_copy_keeps_only_the_signing_lines_its_signers_need() {
        let active = counsel(CredentialStatus::Active, Some(office()), "Pat Sample");
        let lines = forms::reauthor::first_page_signing_lines(MC050);
        let anchors = |matter: &FormMatter| {
            let answers = required_answers(matter, &active).unwrap();
            let page = review_copy(&synthetic_blank(&answers, lines), &answers).unwrap();
            assert_eq!(pdf::acroform::widget_annotation_count(&page).unwrap(), 0);
            pdf::passage::tokens(&page, "nlsig-").unwrap().len()
        };
        let own = FormerRepresentation::SelfRepresented;
        let own = form_matter("Petitioner", own, None, false);
        assert_eq!(anchors(&own), 4, "no former attorney signs");
        let former = FormerRepresentation::Attorney;
        let former = form_matter("Petitioner", former, Some("Lee Prior"), true);
        assert_eq!(anchors(&former), 6);

        let answers = required_answers(&former, &active).unwrap();
        let short = synthetic_blank(&answers, &lines[1..]);
        let error = review_copy(&short, &answers).unwrap_err().to_string();
        assert!(
            error.contains("missing, repeated or unmeasurable"),
            "{error}"
        );
    }

    /// A blank whose first page draws nothing has no signing lines to remove.
    #[test]
    fn a_blank_with_an_empty_first_page_makes_no_review_copy() {
        use lopdf::dictionary;
        let active = counsel(CredentialStatus::Active, Some(office()), "Pat Sample");
        let own = FormerRepresentation::SelfRepresented;
        let own = form_matter("Petitioner", own, None, false);
        let answers = required_answers(&own, &active).unwrap();
        let values = forms::fill_values(MC050, &answers).unwrap().unwrap();
        let mut blank = lopdf::Document::with_version("1.7");
        let pages = blank.new_object_id();
        let sheet = dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        };
        let kids = [blank.add_object(sheet.clone()), blank.add_object(sheet)];
        let kids: Vec<lopdf::Object> = kids.map(Into::into).into();
        let tree = dictionary! { "Type" => "Pages", "Count" => 2, "Kids" => kids };
        blank.set_object(pages, tree);
        let root = blank.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        blank.trailer.set("Root", root);
        let mut bytes = Vec::new();
        blank.save_to(&mut bytes).unwrap();
        let fields: Vec<_> = values
            .keys()
            .map(|name| pdf::acroform::PositionedField {
                name: name.clone(),
                page: 2,
                rect: [100.0, 100.0, 200.0, 120.0],
                checkbox: false,
            })
            .collect();
        let blank = pdf::acroform::with_positioned_fields(&bytes, &fields).unwrap();
        assert!(review_copy(&blank, &answers).is_err());
    }

    /// The Project's own checkout answers when no folder above does, and a
    /// folder that is gone holds no checkout.
    #[tokio::test]
    async fn an_unreadable_checkout_or_a_removed_folder_fills_nothing() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_unreadable_checkout_or_a_removed_folder_fills_nothing"
        )) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        let checkout = home.path().join("Navigator/sample-matter");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("navigator.yaml"), "project: [").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let expected = crate::projects::manifest::parse("project: [").unwrap_err();
        assert_eq!(
            context_error(elsewhere.path(), "sample-matter"),
            expected.clone()
        );
        std::env::set_current_dir(elsewhere.path()).unwrap();
        drop(elsewhere);
        let code = run(FormCmd::Fill {
            form: "mc-050".into(),
            project: "sample-matter".into(),
            out: None,
            source: None,
            answers_file: None,
        })
        .await;
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[test]
    fn project_facts_that_do_not_parse_are_refused_and_a_copy_names_no_missing_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("navigator.yaml"), "- not a manifest\n").unwrap();
        assert!(!context_error(dir.path(), "sample-matter").is_empty());
        let out = dir.path().join("absent/mc-050.pdf");
        assert!(write_review_copy("mc-050-", Some(&out), b"%PDF").is_err());
        assert!(!out.exists());
    }
}
