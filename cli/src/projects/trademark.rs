//! `navigator project trademark` — offline checks for a Trademark
//! Application kept at `trademarks/<slug>.yaml` in a Project checkout.
//!
//! The rules, the ID Manual matcher, and the ST.96 reader live in
//! [`model::trademark`]; this module reads files and prints.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use chrono::NaiveDate;
use clap::Subcommand;
use model::trademark::{
    self, id_manual, sheet, CheckReport, FeeQuote, Severity, TrademarkApplication,
};

use super::trademark_filing;
use crate::commands::diagnostic_line;

/// `navigator project trademark` verbs.
#[derive(Debug, Subcommand)]
pub enum TrademarkCmd {
    /// Check a Trademark Application YAML file and quote its USPTO fees.
    ///
    /// Exits non-zero when any finding is an error. Warnings, such as
    /// free-form identification wording, report without failing.
    Check {
        /// The application file, such as `trademarks/examplemark.yaml`.
        path: PathBuf,
        /// A Firm fee per class, in dollars, quoted on its own lines.
        #[arg(long, value_parser = parse_firm_fee)]
        firm_fee_per_class: Option<u64>,
        /// The date the check runs as of (default: today, local time).
        #[arg(long, hide = true)]
        as_of: Option<NaiveDate>,
        /// Print the findings and quote as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print the Trademark Center input sheet: every field, screen by screen.
    ///
    /// Refuses an application with any error finding, so the sheet only ever
    /// describes an application `check` passes.
    Sheet {
        /// The application file, such as `trademarks/examplemark.yaml`.
        path: PathBuf,
        /// The date the check runs as of (default: today, local time).
        #[arg(long, hide = true)]
        as_of: Option<NaiveDate>,
        /// Print the fields as a JSON array in entry order.
        #[arg(long)]
        json: bool,
    },
    /// Read a TSDR `info.xml` (WIPO ST.96) and print it as application YAML.
    ParseTsdr {
        /// The saved TSDR case-status XML file.
        path: PathBuf,
    },
    /// File an application: a resumable run from `check` to the drafted
    /// invoice.
    ///
    /// Runs `check`, stages the input sheet, and fills Trademark Center up to
    /// the signature screen, then stops: the signatory signs and the lawyer
    /// pays and submits. Run it again with `--serial` and `--receipt` to
    /// record the submission, import the TSDR record, queue its Deadlines
    /// for review, open a status Task, and offer the drafted invoice. The
    /// application's `filing` block records each step, so an interrupted run
    /// resumes where it stopped.
    File {
        /// The application file, such as `trademarks/examplemark.yaml`.
        path: PathBuf,
        /// A Firm fee per class, in dollars, for the invoice offer.
        #[arg(long, value_parser = parse_firm_fee)]
        firm_fee_per_class: Option<u64>,
        /// The serial number Trademark Center assigned on submission.
        #[arg(long, requires = "receipt")]
        serial: Option<String>,
        /// The filing receipt downloaded from Trademark Center.
        #[arg(long, requires = "serial")]
        receipt: Option<PathBuf>,
        /// A directory standing in for Trademark Center and the Navigator site.
        #[arg(long, hide = true)]
        sandbox: Option<PathBuf>,
        /// The date the run is as of (default: today, local time).
        #[arg(long, hide = true)]
        as_of: Option<NaiveDate>,
        /// The Navigator site (default: `navigator.yaml`'s host).
        #[arg(long)]
        host: Option<String>,
    },
    /// Import a filed application's TSDR record into the Project.
    ///
    /// Stages the record as an internal document under `documents/`, folds
    /// its owner, classes, and filed record into the application file, and
    /// queues each Deadline it calls for on the court-date review queue.
    /// Importing the same record again changes nothing.
    Import {
        /// The application file, such as `trademarks/examplemark.yaml`. It
        /// is created when absent.
        path: PathBuf,
        /// Read the record from TSDR with the key in `USPTO_TSDR_API_KEY`.
        #[arg(long, required_unless_present = "xml", conflicts_with = "xml")]
        serial: Option<String>,
        /// Read a TSDR `info.xml` saved earlier.
        #[arg(long)]
        xml: Option<PathBuf>,
        /// A directory standing in for TSDR and the Navigator site.
        #[arg(long, hide = true)]
        sandbox: Option<PathBuf>,
        /// The date the import runs as of (default: today, local time).
        #[arg(long, hide = true)]
        as_of: Option<NaiveDate>,
        /// The Navigator site (default: `navigator.yaml`'s host).
        #[arg(long)]
        host: Option<String>,
    },
    /// List the identification wording of registered applications under a
    /// directory, such as a Firm workspace, to reuse in a new application.
    Wording {
        /// The directory to search for `trademarks/*.yaml`.
        dir: PathBuf,
        /// Only wording containing every one of these words.
        words: Vec<String>,
        /// Only wording in this Nice class.
        #[arg(long = "class")]
        class: Option<u8>,
        /// Print the wording as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Load the USPTO ID Manual export the lawyer downloaded, as this
    /// machine's ID Manual copy.
    ///
    /// Download the entire manual with Term ID, Class, Description, and Status.
    /// `check`, `sheet`, and `id-search` use the local copy.
    IdRefresh {
        /// The CSV export downloaded from the USPTO ID Manual.
        #[arg(long)]
        from: PathBuf,
        /// The version date the USPTO shows for the export.
        #[arg(long)]
        version_date: NaiveDate,
    },
    /// Search this machine's ID Manual copy by words.
    IdSearch {
        /// Words to match against entry wording.
        #[arg(required = true)]
        words: Vec<String>,
        /// Only entries in this Nice class.
        #[arg(long = "class")]
        class: Option<u8>,
        /// Print matches as JSON.
        #[arg(long)]
        json: bool,
    },
}

fn parse_firm_fee(raw: &str) -> Result<u64, String> {
    trademark::parse_dollars(raw)
}

/// Run one `navigator project trademark` verb.
pub async fn run(action: TrademarkCmd) -> ExitCode {
    match action {
        TrademarkCmd::File {
            path,
            firm_fee_per_class,
            serial,
            receipt,
            sandbox,
            as_of,
            host,
        } => {
            let submission = serial
                .zip(receipt)
                .map(|(serial, receipt)| trademark_filing::Submission { serial, receipt });
            let outcome = async {
                let root = std::env::current_dir()?;
                trademark_filing::file(
                    &root,
                    &path,
                    &trademark_filing::Desk::new(sandbox, host),
                    as_of.unwrap_or_else(|| chrono::Local::now().date_naive()),
                    firm_fee_per_class,
                    submission,
                )
                .await
            }
            .await;
            match outcome {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("navigator: {error:#}");
                    ExitCode::FAILURE
                }
            }
        }
        TrademarkCmd::Import {
            path,
            serial,
            xml,
            sandbox,
            as_of,
            host,
        } => {
            run_import(
                &path,
                serial.as_deref(),
                xml.as_deref(),
                &trademark_filing::Desk::new(sandbox, host),
                as_of.unwrap_or_else(|| chrono::Local::now().date_naive()),
            )
            .await
        }
        TrademarkCmd::Wording {
            dir,
            words,
            class,
            json,
        } => run_wording(&dir, &words, class, json),
        TrademarkCmd::Check {
            path,
            firm_fee_per_class,
            as_of,
            json,
        } => run_check(
            &path,
            firm_fee_per_class,
            as_of.unwrap_or_else(|| chrono::Local::now().date_naive()),
            json,
        ),
        TrademarkCmd::Sheet { path, as_of, json } => run_sheet(
            &path,
            as_of.unwrap_or_else(|| chrono::Local::now().date_naive()),
            json,
        ),
        TrademarkCmd::ParseTsdr { path } => run_parse_tsdr(&path),
        TrademarkCmd::IdRefresh { from, version_date } => run_id_refresh(&from, version_date),
        TrademarkCmd::IdSearch { words, class, json } => {
            run_id_search(&words.join(" "), class, json)
        }
    }
}

/// Read and parse one application file, printing why it cannot be read.
pub(crate) fn load(path: &Path) -> Result<TrademarkApplication, ExitCode> {
    let raw = std::fs::read_to_string(path).map_err(|error| {
        eprintln!("navigator: read {}: {error}", path.display());
        ExitCode::from(2)
    })?;
    trademark::parse_yaml(&raw).map_err(|error| {
        eprintln!(
            "navigator: {} is not a Trademark Application: {error}",
            path.display()
        );
        ExitCode::from(2)
    })
}

async fn run_import(
    path: &Path,
    serial: Option<&str>,
    xml: Option<&Path>,
    desk: &trademark_filing::Desk,
    today: NaiveDate,
) -> ExitCode {
    let outcome = async {
        let record = match (xml, serial) {
            (Some(xml), _) => std::fs::read_to_string(xml)
                .map_err(|error| anyhow::anyhow!("read {}: {error}", xml.display()))?,
            (None, Some(serial)) => desk.tsdr(serial.trim()).await?,
            (None, None) => anyhow::bail!("pass --serial or --xml"),
        };
        let root = std::env::current_dir()?;
        trademark_filing::import(&root, path, &record, desk, today).await
    }
    .await;
    match outcome {
        Ok(imported) => {
            trademark_filing::report(&imported, path);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_wording(dir: &Path, words: &[String], class: Option<u8>, json: bool) -> ExitCode {
    let words: Vec<_> = words.iter().map(|word| word.to_lowercase()).collect();
    let found: Vec<_> = trademark_filing::accepted_wording(dir)
        .into_iter()
        .filter(|wording| class.is_none_or(|class| wording.class == class))
        .filter(|wording| {
            let text = wording.identification.to_lowercase();
            words.iter().all(|word| text.contains(word.as_str()))
        })
        .collect();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&found).unwrap_or_else(|_| "[]".into())
        );
    } else if found.is_empty() {
        println!("No registered wording matches.");
    } else {
        for wording in found {
            println!(
                "Class {}\t{}\tSN {}\t{}",
                wording.class, wording.identification, wording.serial_number, wording.source
            );
        }
    }
    ExitCode::SUCCESS
}

/// Where `id-refresh` keeps this machine's ID Manual copy.
fn manual_path() -> anyhow::Result<PathBuf> {
    Ok(super::pinned_gate::cache_root()?.join("navigator/trademark/id-manual.yaml"))
}

/// The dated USPTO export used to validate wording and quote fees.
pub(crate) fn manual() -> Result<id_manual::Manual, ExitCode> {
    let outcome = (|| -> anyhow::Result<id_manual::Manual> {
        let path = manual_path()?;
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_yaml::from_str(&raw)?)
    })();
    outcome.map_err(|error| {
        eprintln!(
            "navigator: cannot read a dated USPTO ID Manual export ({error}); download the entire manual as CSV \
             and run `navigator project trademark id-refresh --from <export.csv> --version-date <date>`"
        );
        ExitCode::from(2)
    })
}

fn run_id_refresh(from: &Path, version_date: NaiveDate) -> ExitCode {
    let outcome = (|| -> anyhow::Result<usize> {
        let raw = std::fs::read_to_string(from)
            .map_err(|error| anyhow::anyhow!("read {}: {error}", from.display()))?;
        let entries = id_manual::parse_export(&raw).map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            entries.iter().any(|entry| entry.status.is_acceptable()),
            "the export holds no acceptable Nice-class entry"
        );
        let count = entries.len();
        let manual = id_manual::Manual {
            version_date,
            entries,
        };
        let path = manual_path()?;
        let directory = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("ID Manual cache has no parent directory"))?;
        std::fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_yaml::to_writer(file.as_file_mut(), &manual)?;
        file.persist(path)?;
        Ok(count)
    })();
    match outcome {
        Ok(count) => {
            println!("Loaded {count} entries from the ID Manual of {version_date}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

/// Quote one argument for a POSIX shell.
fn shell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', r"'\''"))
}

/// The `navigator project invoice create` command that drafts `quote`.
#[must_use]
pub(crate) fn invoice_command(quote: &FeeQuote) -> String {
    let lines: Vec<_> = quote
        .invoice_lines()
        .iter()
        .map(|line| format!("--line {}", shell_quote(line)))
        .collect();
    format!("navigator project invoice create {}", lines.join(" "))
}

fn run_check(path: &Path, firm_fee: Option<u64>, today: NaiveDate, json: bool) -> ExitCode {
    let application = match load(path) {
        Ok(application) => application,
        Err(code) => return code,
    };
    let manual = match manual() {
        Ok(manual) => manual,
        Err(code) => return code,
    };
    let report = trademark::check(&application, &manual.entries, today);
    let quote = trademark::quote(&application, &report, firm_fee);
    if json {
        let body = serde_json::json!({
            "path": path.display().to_string(),
            "as_of": today,
            "ok": !report.has_errors(),
            "findings": report.findings,
            "identifications": report.identifications,
            "fees": quote,
            "invoice_lines": quote.invoice_lines(),
            "id_manual": manual.version_date.to_string(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string())
        );
    } else {
        print!(
            "{}",
            human_report(
                path,
                &application.mark.text,
                &manual.version_date.to_string(),
                &report,
                &quote
            )
        );
    }
    if report.has_errors() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn human_report(
    path: &Path,
    mark: &str,
    manual: &str,
    report: &CheckReport,
    quote: &FeeQuote,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for finding in &report.findings {
        let severity = match finding.severity {
            Severity::Error => rules::Severity::Error,
            Severity::Warning => rules::Severity::Warning,
        };
        let location = format!("{}: {}", path.display(), finding.location);
        let _ = writeln!(
            out,
            "{}",
            diagnostic_line(severity, &location, Some(finding.code), &finding.message)
        );
    }
    let _ = writeln!(out, "\nID Manual {manual}");
    for identification in &report.identifications {
        let kind = match identification.kind {
            id_manual::IdMatchKind::Exact => "exact",
            id_manual::IdMatchKind::FillIn => "fill_in",
            id_manual::IdMatchKind::FreeForm => "free_form",
        };
        let _ = writeln!(
            out,
            "  Class {:>2}  {kind}{}",
            identification.class,
            identification
                .entry_id
                .as_deref()
                .map(|id| format!(" ({id})"))
                .unwrap_or_default()
        );
    }
    let _ = writeln!(out, "\nFee quote");
    for line in &quote.lines {
        let class = line
            .class
            .map(|class| format!("Class {class:>2}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  {class}  {:<64} {:>12}",
            line.description,
            trademark::dollars(line.cents)
        );
    }
    let _ = writeln!(
        out,
        "  {:<74} {:>12}",
        "USPTO total",
        trademark::dollars(quote.uspto_cents)
    );
    if quote.firm_cents > 0 {
        let _ = writeln!(
            out,
            "  {:<74} {:>12}",
            "Firm total",
            trademark::dollars(quote.firm_cents)
        );
    }
    let _ = writeln!(
        out,
        "  {:<74} {:>12}",
        "Total",
        trademark::dollars(quote.total_cents)
    );
    if quote.firm_cents > 0 {
        let _ = writeln!(
            out,
            "\nDraft invoice (review, then run)\n  {}",
            invoice_command(quote)
        );
    }
    let errors = report
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Error)
        .count();
    let warnings = report.findings.len() - errors;
    let verdict = if errors == 0 { "ready" } else { "not ready" };
    let _ = writeln!(
        out,
        "\n{mark}: {verdict} to file — {errors} error(s), {warnings} warning(s)"
    );
    out
}

fn run_sheet(path: &Path, today: NaiveDate, json: bool) -> ExitCode {
    let application = match load(path) {
        Ok(application) => application,
        Err(code) => return code,
    };
    let manual = match manual() {
        Ok(manual) => manual,
        Err(code) => return code,
    };
    let report = trademark::check(&application, &manual.entries, today);
    if report.has_errors() {
        eprint!(
            "{}",
            human_report(
                path,
                &application.mark.text,
                &manual.version_date.to_string(),
                &report,
                &trademark::quote(&application, &report, None)
            )
        );
        return ExitCode::FAILURE;
    }
    let quote = trademark::quote(&application, &report, None);
    if json {
        let fields = sheet::fields(&application, &report, &quote);
        println!(
            "{}",
            serde_json::to_string_pretty(&fields).unwrap_or_else(|_| "[]".into())
        );
    } else {
        println!("ID Manual {}", manual.version_date);
        print!("{}", sheet::render(&application, &report, &quote));
    }
    ExitCode::SUCCESS
}

fn run_parse_tsdr(path: &Path) -> ExitCode {
    let xml = match std::fs::read_to_string(path) {
        Ok(xml) => xml,
        Err(error) => {
            eprintln!("navigator: read {}: {error}", path.display());
            return ExitCode::from(2);
        }
    };
    let application = match trademark::st96::parse(&xml) {
        Ok(application) => application,
        Err(error) => {
            eprintln!("navigator: {}: {error}", path.display());
            return ExitCode::from(2);
        }
    };
    match serde_yaml::to_string(&application) {
        Ok(yaml) => {
            print!("{yaml}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: write YAML: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_id_search(query: &str, class: Option<u8>, json: bool) -> ExitCode {
    let manual = match manual() {
        Ok(manual) => manual,
        Err(code) => return code,
    };
    let found = id_manual::nearest(query, class, &manual.entries, 20);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&found).unwrap_or_else(|_| "[]".into())
        );
    } else {
        println!("ID Manual {}", manual.version_date);
        if found.is_empty() {
            println!("No ID Manual entry matches `{query}`.");
        }
        for entry in found {
            println!(
                "{}\tClass {}\t{}\t{}",
                entry.id,
                entry.class,
                entry.status.code(),
                entry.text
            );
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::{run, TrademarkCmd};
    use std::process::ExitCode;

    #[tokio::test]
    async fn unreadable_inputs_stop_each_offline_verb() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.yaml");
        let garbage = dir.path().join("record.xml");
        std::fs::write(&garbage, "not an ST.96 record").unwrap();
        for action in [
            TrademarkCmd::Check {
                path: missing.clone(),
                firm_fee_per_class: None,
                as_of: None,
                json: false,
            },
            TrademarkCmd::Sheet {
                path: missing.clone(),
                as_of: None,
                json: true,
            },
            TrademarkCmd::ParseTsdr {
                path: missing.clone(),
            },
            TrademarkCmd::ParseTsdr { path: garbage },
            TrademarkCmd::IdRefresh {
                from: missing.clone(),
                version_date: chrono::NaiveDate::from_ymd_opt(2030, 1, 2).unwrap(),
            },
        ] {
            assert_eq!(run(action).await, ExitCode::from(2));
        }
        for (serial, xml) in [(None, None), (None, Some(missing.clone()))] {
            let action = TrademarkCmd::Import {
                path: missing.clone(),
                serial,
                xml,
                sandbox: None,
                as_of: None,
                host: None,
            };
            assert_eq!(run(action).await, ExitCode::FAILURE);
        }
    }

    #[tokio::test]
    async fn registered_wording_search_answers_in_text_or_json_even_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        for json in [false, true] {
            let action = TrademarkCmd::Wording {
                dir: dir.path().to_path_buf(),
                words: vec!["Software".into()],
                class: Some(9),
                json,
            };
            assert_eq!(run(action).await, ExitCode::SUCCESS);
        }
    }

    #[tokio::test]
    async fn the_id_manual_cache_is_required_then_refreshed_and_searched() {
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CACHE_HOME", cache.path());
        let search = |json: bool, words: &str| TrademarkCmd::IdSearch {
            words: vec![words.to_owned()],
            class: Some(9),
            json,
        };
        assert_eq!(run(search(false, "software")).await, ExitCode::from(2));

        let export = cache.path().join("export.csv");
        let version_date = chrono::NaiveDate::from_ymd_opt(2030, 1, 2).unwrap();
        std::fs::write(
            &export,
            "Term ID,Class,Description,Status\n009-0001,9,Downloadable software,D\n",
        )
        .unwrap();
        let refresh = || TrademarkCmd::IdRefresh {
            from: export.clone(),
            version_date,
        };
        assert_eq!(run(refresh()).await, ExitCode::from(2));
        std::fs::write(
            &export,
            "Term ID,Class,Description,Status\n009-0001,9,Downloadable software,A\n",
        )
        .unwrap();
        assert_eq!(run(refresh()).await, ExitCode::SUCCESS);

        assert_eq!(run(search(true, "software")).await, ExitCode::SUCCESS);
        assert_eq!(run(search(false, "software")).await, ExitCode::SUCCESS);
        assert_eq!(run(search(false, "zzzz")).await, ExitCode::SUCCESS);
    }

    const LICENSED: &str = "
mark:
  text: EXAMPLEMARK
  type: standard_characters
owner:
  name: Example Holdings LLC
  entity_type: limited liability company
  jurisdiction: Nevada
classes:
  - number: 9
    basis: use_in_commerce
    identification: Downloadable mobile applications for booking wardrobe styling appointments
    first_use: 2025-01-15
    first_use_in_commerce: 2025-02-01
    specimens:
      - path: blobs/specimens/2026.11.30_app-listing.png.yaml
        kind: app_store
        url: https://apps.example.com/examplemark
        accessed_on: 2026-11-30
        platform_seller: Pat Example
license:
  kind: written_license
  pointer: blobs/2025.01.10_trademark-license.pdf.yaml
";

    #[tokio::test]
    async fn the_sheet_needs_a_dated_manual_and_an_application_without_errors() {
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CACHE_HOME", cache.path());
        let write = |name: &str, contents: &str| {
            let path = cache.path().join(name);
            std::fs::write(&path, contents).unwrap();
            path
        };
        let as_of = chrono::NaiveDate::from_ymd_opt(2026, 12, 1);
        let licensed = write("examplemark.yaml", LICENSED);
        let sheet = |path: &std::path::Path, json: bool| TrademarkCmd::Sheet {
            path: path.to_path_buf(),
            as_of,
            json,
        };
        let other = write("other.yaml", "records: []\n");
        assert_eq!(run(sheet(&other, false)).await, ExitCode::from(2));
        assert_eq!(run(sheet(&licensed, false)).await, ExitCode::from(2));

        let export = write(
            "export.csv",
            "Term ID,Class,Description,Status\n\
             009-9002,9,Downloadable mobile applications for {specify the function},A\n",
        );
        let refresh = TrademarkCmd::IdRefresh {
            from: export,
            version_date: chrono::NaiveDate::from_ymd_opt(2026, 11, 28).unwrap(),
        };
        assert_eq!(run(refresh).await, ExitCode::SUCCESS);
        assert_eq!(run(sheet(&licensed, false)).await, ExitCode::SUCCESS);
        assert_eq!(run(sheet(&licensed, true)).await, ExitCode::SUCCESS);
        let unlicensed = write(
            "unlicensed.yaml",
            LICENSED.split("license:").next().unwrap(),
        );
        assert_eq!(run(sheet(&unlicensed, false)).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_tsdr_record_prints_as_yaml_and_registered_wording_is_listed() {
        let record = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../model/tests/fixtures/trademark/st96-info.xml"
        );
        let parse = TrademarkCmd::ParseTsdr {
            path: record.into(),
        };
        assert_eq!(run(parse).await, ExitCode::SUCCESS);

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("trademarks")).unwrap();
        std::fs::write(
            dir.path().join("trademarks/registered.yaml"),
            format!(
                "{LICENSED}filed:\n  serial_number: '99000001'\n  registration_number: '7000001'\n"
            ),
        )
        .unwrap();
        let wording = |words: &str| TrademarkCmd::Wording {
            dir: dir.path().to_path_buf(),
            words: vec![words.into()],
            class: Some(9),
            json: false,
        };
        assert_eq!(run(wording("Wardrobe")).await, ExitCode::SUCCESS);
        assert_eq!(run(wording("zzzz")).await, ExitCode::SUCCESS);
    }

    /// Importing a saved record writes the application beside it and exits zero.
    #[tokio::test]
    async fn a_saved_tsdr_record_imports_into_the_checkout() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_saved_tsdr_record_imports_into_the_checkout"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let record = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../model/tests/fixtures/trademark/st96-info.xml");
        let sandbox = dir.path().join(".sandbox");
        std::fs::create_dir_all(sandbox.join("tsdr")).unwrap();
        std::fs::copy(&record, sandbox.join("tsdr/sn99000001.xml")).unwrap();
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 5);
        for (serial, xml) in [
            (Some("99000001".to_string()), None),
            (None, Some(record.clone())),
        ] {
            let action = TrademarkCmd::Import {
                path: "trademarks/mark.yaml".into(),
                serial,
                xml,
                sandbox: Some(sandbox.clone()),
                as_of: day,
                host: None,
            };
            assert_eq!(run(action).await, ExitCode::SUCCESS);
        }
        assert!(dir.path().join("trademarks/mark.yaml").is_file());
        let action = TrademarkCmd::File {
            path: "trademarks/missing.yaml".into(),
            firm_fee_per_class: None,
            serial: None,
            receipt: None,
            sandbox: Some(sandbox),
            as_of: None,
            host: None,
        };
        assert_eq!(run(action).await, ExitCode::FAILURE);
    }
}
