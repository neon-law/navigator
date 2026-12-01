//! `hudson ops notices` — regenerate the third-party licence notices that
//! ship with the downloadable `navigator` binary.
//!
//! A statically linked Rust binary carries the compiled form of every crate in
//! its dependency tree, and the permissive licences those crates use — the set
//! `deny.toml` allows — each require their notice to travel with the
//! distributed work. Apache-2.0 section 4 says so explicitly; MIT, ISC, and the
//! BSD family all require the copyright notice to be retained, so this file has
//! to exist and stay current.
//!
//! **Deduplicated by text.** Concatenating 1,300-odd licence files verbatim
//! produces megabytes in which the same Apache-2.0 body appears hundreds of
//! times. Instead every *distinct* licence text is emitted once, listing the
//! crates that carry it. Nothing is summarised or rewritten: each text appears
//! in full, which is what the licences require. Only the repetition goes.
//!
//! **Over-inclusive on purpose.** The crate set comes from `Cargo.lock`, which
//! is a superset of what any one binary links: it includes dev-dependencies and
//! crates for other target platforms. Naming a crate whose code did not ship is
//! harmless; omitting one whose code did is the compliance failure. When the
//! set is later narrowed, narrow it deliberately.
//!
//! **An unpacked source is a precondition, not an outcome.** Licence text is
//! read from `$CARGO_HOME/registry/src`, which cargo populates per crate as it
//! unpacks one — `cargo fetch` unpacks every target platform's graph, while a
//! build unpacks only the platform it built for. A crate whose source is absent
//! therefore says nothing about that crate's licence; it says this machine never
//! unpacked it. Folding that into the no-licence-file list would publish one
//! machine's gap as the crate's, so an absent source refuses the run instead.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use views::brand::{BrandKey, DEFAULT_BRANDING};

/// One crate in the dependency tree, as `Cargo.lock` names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Crate {
    pub name: String,
    pub version: String,
}

impl std::fmt::Display for Crate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.name, self.version)
    }
}

/// Filenames that carry a licence or attribution notice. Matched
/// case-insensitively against the file *stem* so `LICENSE`, `LICENSE-MIT`,
/// `LICENCE.txt`, `COPYING`, and `NOTICE` all land.
fn is_notice_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let named_like_a_notice = ["license", "licence", "copying", "notice"]
        .iter()
        .any(|stem| lower.starts_with(stem));
    // `LICENSE.spdx` and `license.toml` are metadata, not the text. Compared
    // through `Path::extension` on the already-lowercased name so the check is
    // case-insensitive by construction.
    let extension = Path::new(&lower)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    named_like_a_notice && !matches!(extension, "spdx" | "toml")
}

/// Every registry crate in a `Cargo.lock`, sorted and deduplicated.
///
/// Workspace members have no `source` key and are excluded: they are the
/// Firm's own code, governed by root `LICENSE`, and are not third-party.
pub fn registry_crates(lockfile: &str) -> Vec<Crate> {
    let doc: toml::Value = match toml::from_str(lockfile) {
        Ok(doc) => doc,
        Err(_) => return Vec::new(),
    };
    let Some(packages) = doc.get("package").and_then(|p| p.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<Crate> = packages
        .iter()
        .filter(|pkg| {
            pkg.get("source")
                .and_then(|s| s.as_str())
                .is_some_and(|s| s.starts_with("registry+"))
        })
        .filter_map(|pkg| {
            Some(Crate {
                name: pkg.get("name")?.as_str()?.to_string(),
                version: pkg.get("version")?.as_str()?.to_string(),
            })
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `$CARGO_HOME/registry/src/<index>/`, for every index present. A machine that
/// has fetched from more than one registry mirror has more than one.
fn registry_src_roots() -> Vec<PathBuf> {
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    let Some(src) = cargo_home.map(|h| h.join("registry").join("src")) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&src) else {
        return Vec::new();
    };
    let mut roots: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    roots.sort();
    roots
}

/// What this machine's registry can say about one crate's notices.
///
/// The two cases are not interchangeable, and conflating them is how a notices
/// file under-attributes: `Absent` is a fact about the machine, while
/// `Present(vec![])` is a fact about the crate's published archive.
enum Sources {
    /// No unpacked source directory under any registry root.
    Absent,
    /// The source is unpacked. Carries every notice text found in it, which is
    /// empty for a crate that publishes none.
    Present(Vec<String>),
}

/// The notice texts a single crate's extracted source carries, sorted by
/// filename so the output does not depend on directory iteration order.
fn notices_for(roots: &[PathBuf], krate: &Crate) -> Sources {
    let dir_name = format!("{}-{}", krate.name, krate.version);
    let mut unpacked = false;
    let mut texts = Vec::new();
    for root in roots {
        let dir = root.join(&dir_name);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        unpacked = true;
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_notice_file)
            })
            .collect();
        files.sort();
        for file in files {
            if let Ok(body) = fs::read_to_string(&file) {
                let trimmed = body.trim();
                if !trimmed.is_empty() {
                    texts.push(trimmed.to_string());
                }
            }
        }
        if !texts.is_empty() {
            break;
        }
    }
    if unpacked {
        Sources::Present(texts)
    } else {
        Sources::Absent
    }
}

/// The SPDX expression a crate declares in its own manifest.
///
/// Most crates that ship no licence *file* still declare `license = "MIT OR
/// Apache-2.0"` in `Cargo.toml` — publishing the text is conventional, not
/// required by crates.io. That declaration is the attribution for those crates,
/// and the full text of the licence it names is already in this file from the
/// hundreds of crates that do ship it.
fn declared_license(roots: &[PathBuf], krate: &Crate) -> Option<String> {
    let dir_name = format!("{}-{}", krate.name, krate.version);
    for root in roots {
        let Ok(body) = fs::read_to_string(root.join(&dir_name).join("Cargo.toml")) else {
            continue;
        };
        let Ok(doc) = toml::from_str::<toml::Value>(&body) else {
            continue;
        };
        let Some(package) = doc.get("package") else {
            continue;
        };
        if let Some(spdx) = package.get("license").and_then(|l| l.as_str()) {
            return Some(spdx.to_string());
        }
        if let Some(file) = package.get("license-file").and_then(|l| l.as_str()) {
            return Some(format!("see bundled {file}"));
        }
    }
    None
}

/// A crate carrying no licence file, with whatever its manifest declares.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Undeclared {
    pub krate: Crate,
    pub spdx: Option<String>,
}

/// The grouped notice set: distinct licence text to the crates carrying it,
/// plus the crates that ship no licence file.
pub struct Notices {
    /// Licence text to the crates that carry it. `BTreeMap` keyed by text keeps
    /// the rendering deterministic without a separate sort.
    pub by_text: BTreeMap<String, Vec<Crate>>,
    /// Crates whose published archive contains no licence file.
    pub gaps: Vec<Undeclared>,
    /// Crates with no unpacked source on this machine, so nothing was read for
    /// them at all. No licensing statement can be made from this, which is why
    /// a non-empty set refuses the run rather than rendering.
    pub absent: Vec<Crate>,
}

/// Group every crate's notice texts, collapsing identical texts.
pub fn collect(roots: &[PathBuf], crates: &[Crate]) -> Notices {
    let mut by_text: BTreeMap<String, Vec<Crate>> = BTreeMap::new();
    let mut gaps = Vec::new();
    let mut absent = Vec::new();
    for krate in crates {
        match notices_for(roots, krate) {
            Sources::Absent => absent.push(krate.clone()),
            Sources::Present(texts) if texts.is_empty() => gaps.push(Undeclared {
                krate: krate.clone(),
                spdx: declared_license(roots, krate),
            }),
            Sources::Present(texts) => {
                for text in texts {
                    by_text.entry(text).or_default().push(krate.clone());
                }
            }
        }
    }
    for crates in by_text.values_mut() {
        crates.sort();
        crates.dedup();
    }
    gaps.sort();
    absent.sort();
    Notices {
        by_text,
        gaps,
        absent,
    }
}

/// Render the notices file. Plain text, not Markdown: licence bodies carry
/// their own wrapping and would fail the workspace Markdown line-width rule,
/// and a notices file is conventionally plain text anyway.
pub fn render(notices: &Notices) -> String {
    let mut out = String::new();
    out.push_str(
        "THIRD-PARTY NOTICES\n\
         ===================\n\n\
         The Neon Law Navigator `navigator` binary is copyright Neon Law IP LLC and is\n\
         licensed under MIT OR Apache-2.0; see LICENSE. It incorporates the third-party\n\
         open-source components listed below, each governed by its own licence, reproduced\n\
         here in full.\n\n\
         Font licensing is separate from this notice: the GORP Serif web font is documented in\n\
         server/public/fonts/gorp-serif/LICENSE.txt, and the Tinos face is governed by\n\
         pdf/assets/fonts/Tinos/OFL.txt.\n\n\
         The CLax report overlay under server/public/vendor/clax/ is licensed LGPL-2.1-only; its\n\
         licence is server/public/vendor/clax/LICENSE. It is served only when a deployment sets\n\
         CLAX_FEEDBACK_ENABLED=true.\n\n\
         Names and marks. The licence above covers this project's source and templates. It does\n\
         not cover anyone's names or marks, and nothing here grants a right to use one.\n\
         \n\
         Service providers. Array, DocuSign, GitHub, Google Cloud, Mercury, SendGrid, Slack,\n\
         and Twilio are names of third-party services, owned by their respective owners.\n\
         They appear only to identify services this project integrates with or the firm uses,\n\
         and imply no affiliation, sponsorship, or endorsement. Code here that calls a provider's\n\
         public API is first-party work under the licence above. A provider's own SDKs,\n\
         documentation, assets, and terms are not part of this project, are not reproduced in it,\n\
         and stay under that provider's terms.\n\
         \n",
    );
    for paragraph in firm_paragraphs() {
        out.push_str(&paragraph);
        out.push_str("\n\n");
    }
    out.push_str(
        "Other organizations. Justice Technology Association appears as a membership badge, and\n\
         PandA Law as a firm to which DeleteYourDebt.com refers visitors. Both names belong to\n\
         those organizations and imply no endorsement of or by this project.\n\
         \n\
         Identical licence texts are listed once with every crate that carries them. This file\n\
         is generated by `hudson ops notices` from Cargo.lock; do not edit it by hand.\n\n",
    );

    for (text, crates) in &notices.by_text {
        out.push_str(&"-".repeat(88));
        out.push('\n');
        for krate in crates {
            let _ = writeln!(out, "{krate}");
        }
        out.push('\n');
        out.push_str(text);
        out.push_str("\n\n");
    }

    if !notices.gaps.is_empty() {
        out.push_str(&"-".repeat(88));
        out.push_str(
            "\nThe following crates publish no licence file in their crates.io archive — shipping\n\
             the text is conventional, not required — and declare their licence in the manifest\n\
             instead. Each declared licence is one of the permissive licences allowed by\n\
             deny.toml, and the full text of every one of them appears above, reproduced from\n\
             the crates that do ship it.\n\n",
        );
        for gap in &notices.gaps {
            let _ = match &gap.spdx {
                Some(spdx) => writeln!(out, "{}  —  {spdx}", gap.krate),
                None => writeln!(out, "{}  —  no licence declared", gap.krate),
            };
        }
        out.push('\n');
    }

    // Unreachable through `run`, which refuses before rendering. Rendered
    // anyway so that no caller can quietly produce an under-attributing file:
    // the incompleteness is stated where a reader would look for the licence.
    if !notices.absent.is_empty() {
        out.push_str(&"-".repeat(88));
        out.push_str(
            "\nSOURCE NOT AVAILABLE — this file is incomplete and must not be distributed. The\n\
             crates below have no unpacked source under $CARGO_HOME/registry/src on the machine\n\
             that generated it, so their licences were never read. This says nothing about what\n\
             those crates license under. Run `cargo fetch` and regenerate.\n\n",
        );
        for krate in &notices.absent {
            let _ = writeln!(out, "{krate}");
        }
        out.push('\n');
    }

    out
}

/// What an operator reads when the registry is only partly unpacked.
///
/// The column the hand-written header wraps at; generated paragraphs match it.
const WRAP_WIDTH: usize = 88;

/// One paragraph per rights holder, in brand registry order. The operating
/// Firm can change independently of the licence grant for the brand material.
fn firm_paragraphs() -> Vec<String> {
    let house = DEFAULT_BRANDING.firm.legal_entity;
    let mut firms: Vec<(&'static str, Vec<BrandKey>)> = Vec::new();
    for key in BrandKey::ALL {
        let entity = match key {
            // NOTICE addresses the registered NEON LAW mark.
            BrandKey::Neon => continue,
            BrandKey::GuiebShook => house,
            BrandKey::DeleteYourData
            | BrandKey::DeleteYourDebt
            | BrandKey::Vesta
            | BrandKey::Misericordia
            | BrandKey::Abhaya
            | BrandKey::Summons
            | BrandKey::Daybridge
            | BrandKey::CyberInjuryLaw
            | BrandKey::Aegis
            | BrandKey::Groundwork
            | BrandKey::LexTecnica
            | BrandKey::IepDefenders
            | BrandKey::SameDayLegal => views::brand::LEX_TECNICA_LEGAL_ENTITY,
        };
        match firms.iter_mut().find(|(known, _)| *known == entity) {
            Some((_, keys)) => keys.push(*key),
            None => firms.push((entity, vec![*key])),
        }
    }
    firms
        .into_iter()
        .map(|(entity, keys)| {
            let names: Vec<&str> = keys
                .iter()
                .map(|key| key.resolve_branding(&DEFAULT_BRANDING).firm.site_name)
                .collect();
            let text = if entity == house {
                format!(
                    "{entity} brands. {entity} trades under these names: {}. Whatever rights \
                     {entity} or its affiliates hold in those names are reserved, and this \
                     project grants none. NEON LAW is addressed in NOTICE.",
                    list(&names)
                )
            } else {
                let copy: Vec<String> = keys
                    .iter()
                    .map(|key| format!("neon/locales/en/{}/", key.as_str()))
                    .collect();
                // A brand keeps its logos in its own directory, or, for the
                // older ones, as a single file named for the brand.
                let logos: Vec<String> = keys
                    .iter()
                    .map(|key| {
                        let dir = format!("/public/brand/{}/", key.as_str());
                        let logo = key.resolve_branding(&DEFAULT_BRANDING).firm.logo_href;
                        format!("server{}", if logo.starts_with(&dir) { &dir } else { logo })
                    })
                    .collect();
                let marks: Vec<String> = names.iter().map(|name| name.to_uppercase()).collect();
                format!(
                    "{entity} brands. [Draft — pending review by counsel.] {} material belongs to \
                     {entity}: the page copy under {}, the logos under {}, and the names, marks, \
                     contact details, disclaimers, and brand presentation for those brands in \
                     views/src/brand.rs and views/src/brand_presentation.rs. The licence above \
                     does not cover that material and grants no right to copy or use it, or the \
                     names {}. Permission must come from {entity} in writing.",
                    list(&names),
                    list(&copy),
                    list(&logos),
                    list_or(&marks),
                )
            };
            wrap(&text)
        })
        .collect()
}

/// `a`, `a and b`, or `a, b, and c`.
fn list<S: AsRef<str>>(items: &[S]) -> String {
    join(items, "and")
}

/// `a`, `a or b`, or `a, b, or c`.
fn list_or<S: AsRef<str>>(items: &[S]) -> String {
    join(items, "or")
}

fn join<S: AsRef<str>>(items: &[S], conjunction: &str) -> String {
    let items: Vec<&str> = items.iter().map(AsRef::as_ref).collect();
    match items.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [first, second] => format!("{first} {conjunction} {second}"),
        [init @ .., last] => format!("{}, {conjunction} {last}", init.join(", ")),
    }
}

/// Greedy word wrap at [`WRAP_WIDTH`] columns, measured in characters.
fn wrap(text: &str) -> String {
    let mut out = String::new();
    let mut column = 0;
    for word in text.split_whitespace() {
        let width = word.chars().count();
        if column > 0 && column + 1 + width > WRAP_WIDTH {
            out.push('\n');
            column = 0;
        } else if column > 0 {
            out.push(' ');
            column += 1;
        }
        out.push_str(word);
        column += width;
    }
    out
}

/// A pure function so the message an operator has to act on is covered by a
/// test rather than only by running the command. Names at most ten crates: the
/// remedy is the same for one as for four hundred, and a full list buries it.
fn absent_source_error(absent: &[Crate], total: usize) -> String {
    const SHOWN: usize = 10;
    let mut out = format!(
        "navigator: ops notices: {} of {total} crates in Cargo.lock have no unpacked source \
         under $CARGO_HOME/registry/src, so their licences could not be read. \
         Run `cargo fetch` and try again.\n",
        absent.len()
    );
    for krate in absent.iter().take(SHOWN) {
        let _ = writeln!(out, "  {krate}");
    }
    if absent.len() > SHOWN {
        let _ = writeln!(out, "  … and {} more", absent.len() - SHOWN);
    }
    out
}

/// Entry point for `hudson ops notices`.
pub fn run(out_path: &Path, check: bool) -> ExitCode {
    let lockfile = match fs::read_to_string("Cargo.lock") {
        Ok(body) => body,
        Err(e) => {
            eprintln!("navigator: ops notices: read Cargo.lock: {e}");
            return ExitCode::from(2);
        }
    };
    let crates = registry_crates(&lockfile);
    if crates.is_empty() {
        eprintln!("navigator: ops notices: no registry crates in Cargo.lock");
        return ExitCode::from(2);
    }
    let roots = registry_src_roots();
    if roots.is_empty() {
        eprintln!(
            "navigator: ops notices: no crate sources under $CARGO_HOME/registry/src — \
             run `cargo fetch` first"
        );
        return ExitCode::from(2);
    }
    let notices = collect(&roots, &crates);
    // Refuse before rendering. An absent source is not a licence fact about the
    // crate, so there is no honest way to put it in the file: reading a partial
    // registry and shipping the result is exactly the under-attribution this
    // command exists to prevent. `cargo fetch` unpacks every target's graph.
    if !notices.absent.is_empty() {
        eprint!("{}", absent_source_error(&notices.absent, crates.len()));
        return ExitCode::from(2);
    }
    let rendered = render(&notices);

    if check {
        let current = fs::read_to_string(out_path).unwrap_or_default();
        if current == rendered {
            println!(
                "navigator: ops notices: {} is current ({} crates, {} distinct licence texts)",
                out_path.display(),
                crates.len(),
                notices.by_text.len()
            );
            return ExitCode::SUCCESS;
        }
        eprintln!("hudson ops notices: output is stale — rerun without --check and commit it");
        return ExitCode::from(1);
    }

    if let Err(e) = fs::write(out_path, &rendered) {
        eprintln!("navigator: ops notices: write {}: {e}", out_path.display());
        return ExitCode::from(2);
    }
    println!(
        "navigator: ops notices: wrote {} — {} crates, {} distinct licence texts, {} gap(s)",
        out_path.display(),
        crates.len(),
        notices.by_text.len(),
        notices.gaps.len()
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::{
        absent_source_error, collect, declared_license, is_notice_file, list, list_or,
        registry_crates, registry_src_roots, render, wrap, Crate, Undeclared, WRAP_WIDTH,
    };
    use std::path::Path;
    use views::brand::{BrandKey, DEFAULT_BRANDING};

    #[test]
    fn notice_filenames_match_the_conventional_spellings() {
        for name in [
            "LICENSE",
            "LICENSE-MIT",
            "LICENSE-APACHE",
            "licence.txt",
            "COPYING",
            "NOTICE",
        ] {
            assert!(is_notice_file(name), "{name} should be a notice file");
        }
        for name in [
            "src",
            "Cargo.toml",
            "license.toml",
            "LICENSE.spdx",
            "README",
        ] {
            assert!(!is_notice_file(name), "{name} should not be a notice file");
        }
    }

    /// Workspace members carry no `source` key and are the Firm's own code.
    #[test]
    fn only_registry_crates_are_third_party() {
        let lock = r#"
[[package]]
name = "cli"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "local-path-dep"
version = "0.2.0"
source = "git+https://example.invalid/repo"
"#;
        assert_eq!(
            registry_crates(lock),
            vec![Crate {
                name: "serde".into(),
                version: "1.0.0".into()
            }]
        );
    }

    #[test]
    fn malformed_lockfile_yields_no_crates_rather_than_panicking() {
        assert!(registry_crates("this is not toml {{{").is_empty());
    }

    /// The dedup is the whole point: one Apache-2.0 body, every crate listed.
    #[test]
    fn identical_texts_collapse_into_one_entry() {
        let mut notices = collect(&[], &[]);
        let shared = "Apache License, Version 2.0 …".to_string();
        notices.by_text.insert(
            shared,
            vec![
                Crate {
                    name: "aaa".into(),
                    version: "1.0.0".into(),
                },
                Crate {
                    name: "zzz".into(),
                    version: "2.0.0".into(),
                },
            ],
        );

        let out = render(&notices);
        assert_eq!(
            out.matches("Apache License, Version 2.0").count(),
            1,
            "the shared text must appear exactly once"
        );
        assert!(out.contains("aaa 1.0.0"));
        assert!(out.contains("zzz 2.0.0"));
    }

    /// A crate this machine never unpacked is a fact about the machine. Putting
    /// it in the no-licence-file list publishes that gap as the crate's, which
    /// is how a permissive licence's notice silently fails to ship.
    #[test]
    fn a_crate_with_no_unpacked_source_is_absent_not_a_gap() {
        let never_fetched = Crate {
            name: "never-fetched".into(),
            version: "9.9.9".into(),
        };
        let notices = collect(&[], std::slice::from_ref(&never_fetched));
        assert_eq!(notices.absent, vec![never_fetched]);
        assert!(
            notices.gaps.is_empty(),
            "an unread crate must not be reported as publishing no licence file"
        );
    }

    /// Rendered loudly too, so no caller can quietly produce a file that
    /// under-attributes: `run` refuses, and the text refuses with it.
    #[test]
    fn an_absent_source_renders_a_refusal_not_a_licence_claim() {
        let notices = collect(
            &[],
            &[Crate {
                name: "never-fetched".into(),
                version: "9.9.9".into(),
            }],
        );
        let out = render(&notices);
        assert!(out.contains("SOURCE NOT AVAILABLE"));
        assert!(out.contains("never-fetched 9.9.9"));
        assert!(out.contains("cargo fetch"));
        assert!(
            !out.contains("publish no licence file"),
            "an unread crate must not be described as publishing no licence file"
        );
    }

    /// The other half of the split, and the case the gap list actually
    /// describes: the source IS unpacked and ships no notice file, so the
    /// manifest declaration is the attribution.
    #[test]
    fn a_crate_whose_source_ships_no_licence_file_is_a_gap() {
        let root = tempfile::tempdir().expect("tempdir");
        let krate = Crate {
            name: "no-licence-file".into(),
            version: "1.0.0".into(),
        };
        let dir = root.path().join("no-licence-file-1.0.0");
        std::fs::create_dir(&dir).expect("create crate dir");
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"no-licence-file\"\nlicense = \"MIT OR Apache-2.0\"\n",
        )
        .expect("write manifest");

        let notices = collect(&[root.path().to_path_buf()], std::slice::from_ref(&krate));
        assert!(
            notices.absent.is_empty(),
            "the source is unpacked, so this is not an absent-source case"
        );
        assert_eq!(
            notices.gaps,
            vec![Undeclared {
                krate,
                spdx: Some("MIT OR Apache-2.0".into())
            }]
        );
        let out = render(&notices);
        assert!(out.contains("publish no licence file"));
        assert!(out.contains("no-licence-file 1.0.0  —  MIT OR Apache-2.0"));
        assert!(!out.contains("SOURCE NOT AVAILABLE"));
    }

    /// Unpacked, no notice file, and no manifest declaration either — the one
    /// genuinely unattributed case, which must still be named.
    #[test]
    fn an_unpacked_crate_declaring_nothing_is_named_as_undeclared() {
        let root = tempfile::tempdir().expect("tempdir");
        let krate = Crate {
            name: "silent".into(),
            version: "0.1.0".into(),
        };
        std::fs::create_dir(root.path().join("silent-0.1.0")).expect("create crate dir");

        let notices = collect(&[root.path().to_path_buf()], std::slice::from_ref(&krate));
        assert!(notices.absent.is_empty());
        assert_eq!(notices.gaps, vec![Undeclared { krate, spdx: None }]);
        assert!(render(&notices).contains("silent 0.1.0  —  no licence declared"));
    }

    /// And the ordinary path: an unpacked crate carrying a notice file is
    /// attributed from its text, in neither exception list.
    #[test]
    fn an_unpacked_crate_carrying_a_licence_file_is_attributed() {
        let root = tempfile::tempdir().expect("tempdir");
        let krate = Crate {
            name: "with-licence".into(),
            version: "2.0.0".into(),
        };
        let dir = root.path().join("with-licence-2.0.0");
        std::fs::create_dir(&dir).expect("create crate dir");
        std::fs::write(
            dir.join("LICENSE-MIT"),
            "MIT License\n\nPermission is hereby granted",
        )
        .expect("write licence");

        let notices = collect(&[root.path().to_path_buf()], std::slice::from_ref(&krate));
        assert!(notices.absent.is_empty());
        assert!(notices.gaps.is_empty());
        let out = render(&notices);
        assert!(out.contains("with-licence 2.0.0"));
        assert!(out.contains("Permission is hereby granted"));
    }

    /// The operator-facing remedy. It must name the count, the remedy, and
    /// enough crates to recognise the shape — without printing four hundred
    /// lines that bury the one instruction that matters.
    #[test]
    fn the_absent_source_error_names_the_count_and_the_remedy() {
        let absent: Vec<Crate> = (0..12)
            .map(|i| Crate {
                name: format!("crate-{i:02}"),
                version: "1.0.0".into(),
            })
            .collect();
        let msg = absent_source_error(&absent, 1261);
        assert!(msg.contains("12 of 1261 crates"), "{msg}");
        assert!(msg.contains("cargo fetch"), "{msg}");
        assert!(msg.contains("crate-00 1.0.0"), "{msg}");
        assert!(msg.contains("crate-09 1.0.0"), "{msg}");
        assert!(!msg.contains("crate-10"), "only ten are named: {msg}");
        assert!(msg.contains("… and 2 more"), "{msg}");
    }

    /// Ten or fewer are all named, with no dangling "and 0 more".
    #[test]
    fn a_short_absent_list_is_named_in_full() {
        let absent = vec![Crate {
            name: "only-one".into(),
            version: "0.1.0".into(),
        }];
        let msg = absent_source_error(&absent, 3);
        assert!(msg.contains("1 of 3 crates"), "{msg}");
        assert!(msg.contains("only-one 0.1.0"), "{msg}");
        assert!(!msg.contains("more"), "{msg}");
    }

    /// The generated header names the copyright holder, not the publisher.
    ///
    /// A holder of this binary may have neither the repository nor a release
    /// archive, so the header is where they learn whose work it is and under
    /// what terms. That is the copyright holder — Neon Law IP LLC — because the
    /// notice a recipient relies on for permission has to name whoever can give
    /// it. `cli/tests/license_of_record.rs` holds the same claim across the
    /// terms files.
    #[test]
    fn rendered_header_names_the_owner_and_points_at_the_licence() {
        let notices = collect(&[], &[]);
        let out = render(&notices);
        assert!(out.contains("Neon Law IP LLC"), "{out}");
        assert!(
            !out.contains(&["Neon", "Law", "Foundation"].join(" ")),
            "{out}"
        );
        assert!(out.contains("LICENSE"));
        assert!(out.contains("licensed under MIT OR Apache-2.0; see LICENSE"));
        assert!(
            out.contains("server/public/fonts/gorp-serif/LICENSE.txt"),
            "{out}"
        );
        assert!(out.contains("pdf/assets/fonts/Tinos/OFL.txt"), "{out}");
    }

    /// The header is where a recipient learns that other companies' names are
    /// not part of the grant, so every name the repository shows has to be in
    /// it. A provider listed here is the claim "this is not ours"; a name
    /// missing from it is a name a reader may assume is.
    #[test]
    fn rendered_header_disclaims_every_third_party_name_it_shows() {
        // Flattened: a generated paragraph may wrap inside a name.
        let out = render(&collect(&[], &[])).replace('\n', " ");
        for provider in [
            "Array",
            "DocuSign",
            "GitHub",
            "Google Cloud",
            "Mercury",
            "SendGrid",
            "Slack",
            "Twilio",
        ] {
            assert!(out.contains(provider), "{provider} missing: {out}");
        }
        for organization in ["Justice Technology Association", "PandA Law"] {
            assert!(out.contains(organization), "{organization} missing: {out}");
        }
        // Every firm the brand registry encodes, and every name it trades
        // under, is disclaimed — so a firm added to the registry cannot ship
        // in the notices without a paragraph of its own.
        for key in BrandKey::ALL {
            let brand = key.resolve_branding(&DEFAULT_BRANDING).firm;
            assert!(
                out.contains(brand.legal_entity),
                "{} missing: {out}",
                brand.legal_entity
            );
            if *key != BrandKey::Neon {
                assert!(
                    out.contains(brand.site_name),
                    "{} missing: {out}",
                    brand.site_name
                );
            }
        }
        assert!(
            out.contains("nothing here grants a right to use one"),
            "{out}"
        );
        assert!(
            out.contains("first-party work under the licence above"),
            "{out}"
        );
    }
    /// The deployment's own firm licenses its copy under the project licence
    /// and reserves only its names. Guieb & Shook P.C.'s paragraph therefore
    /// lists its practice names and nothing more.
    #[test]
    fn the_deployments_own_firm_reserves_its_names_and_licenses_the_rest() {
        let out = render(&collect(&[], &[]));
        let house = DEFAULT_BRANDING.firm.legal_entity;
        let paragraph = out
            .split("\n\n")
            .find(|paragraph| paragraph.starts_with(&format!("{house} brands.")))
            .unwrap_or_else(|| panic!("no paragraph for {house}: {out}"));
        let flat = paragraph.replace('\n', " ");
        assert!(flat.contains("these names: Guieb & Shook."), "{flat}");
        assert!(flat.contains("NEON LAW is addressed in NOTICE."), "{flat}");
        assert!(!flat.contains("Permission must come from"), "{flat}");
    }

    /// A firm that is not the deployment's own — Lex Tecnica, Ltd. today — is
    /// outside the grant entirely: its copy, logos, and brand presentation are
    /// named, with the same reservation NOTICE states, and the paths the
    /// paragraph points a reader at exist in the tree.
    #[test]
    fn another_firms_brands_are_excluded_from_the_grant_at_real_paths() {
        let out = render(&collect(&[], &[]));
        let paragraph = out
            .split("\n\n")
            .find(|paragraph| paragraph.starts_with("Lex Tecnica, Ltd. brands."))
            .unwrap_or_else(|| panic!("no paragraph for Lex Tecnica, Ltd.: {out}"));
        let flat = paragraph.replace('\n', " ");
        for phrase in [
            "[Draft — pending review by counsel.]",
            "IEP Defenders, and Same Day Legal material belongs to Lex Tecnica, Ltd.",
            "Vesta Estate Planning, Misericordia Injury Law, Abhaya Immigration,",
            "IEP DEFENDERS, or SAME DAY LEGAL",
            "Permission must come from Lex Tecnica, Ltd. in writing.",
            "views/src/brand.rs and views/src/brand_presentation.rs",
        ] {
            assert!(flat.contains(phrase), "{phrase:?} missing: {flat}");
        }
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for path in [
            "neon/locales/en/lex-tecnica/",
            "neon/locales/en/iep-defenders/",
            "neon/locales/en/vesta/",
            "server/public/brand/lex-tecnica/",
            "server/public/brand/iep-defenders/",
            "server/public/brand/vesta.svg",
        ] {
            assert!(flat.contains(path), "{path} missing: {flat}");
            assert!(workspace.join(path).exists(), "{path} is not in the tree");
        }
    }

    /// Generated paragraphs wrap like the hand-written ones, so the file keeps
    /// the plain-text width its header promises.
    #[test]
    fn generated_paragraphs_wrap_at_the_header_width() {
        let out = render(&collect(&[], &[]));
        let header = out.split("----").next().unwrap_or_default();
        for line in header.lines() {
            assert!(
                line.chars().count() <= WRAP_WIDTH,
                "{} columns: {line}",
                line.chars().count()
            );
        }
        assert_eq!(wrap(""), "");
        assert_eq!(wrap("one  two"), "one two");
        let long = wrap(&"word ".repeat(40));
        assert!(long.lines().all(|line| line.len() <= WRAP_WIDTH), "{long}");
        assert_eq!(long.lines().count(), 3, "{long}");
        let wide = "x".repeat(WRAP_WIDTH + 5);
        assert_eq!(wrap(&format!("hi {wide}")), format!("hi\n{wide}"));
    }

    #[test]
    fn registry_rows_need_a_name_a_version_and_a_registry_source() {
        assert!(registry_crates("package = []").is_empty());
        assert!(registry_crates("[workspace]\nmembers = []\n").is_empty());
        let lock = r#"
[[package]]
name = "nameless-version-only"
source = "registry+https://example.test/index"

[[package]]
name = "versionless"
source = "registry+https://example.test/index"

[[package]]
name = "dup"
version = "1.0.0"
source = "registry+https://example.test/index"

[[package]]
name = "dup"
version = "1.0.0"
source = "registry+https://example.test/index"

[[package]]
name = "git-dep"
version = "1.0.0"
source = "git+https://example.test/repo"
"#;
        let crates = registry_crates(lock);
        assert_eq!(
            crates,
            vec![Crate {
                name: "dup".into(),
                version: "1.0.0".into(),
            }]
        );
        assert_eq!(crates[0].to_string(), "dup 1.0.0");
    }

    #[test]
    fn lists_name_zero_one_or_two_items() {
        let none: [&str; 0] = [];
        assert_eq!(list(&none), "");
        assert_eq!(list(&["only"]), "only");
        assert_eq!(list(&["alpha", "beta"]), "alpha and beta");
        assert_eq!(list_or(&["alpha", "beta"]), "alpha or beta");
    }

    #[test]
    fn blank_or_non_utf8_notices_are_skipped_and_the_first_root_wins() {
        assert!(!is_notice_file("license.TOML"));
        assert!(is_notice_file("COPYING.rst"));

        let first = tempfile::tempdir().expect("first root");
        let second = tempfile::tempdir().expect("second root");
        let krate = Crate {
            name: "shared".into(),
            version: "1.0.0".into(),
        };
        let earlier = first.path().join("shared-1.0.0");
        let later = second.path().join("shared-1.0.0");
        std::fs::create_dir_all(&earlier).expect("first crate");
        std::fs::create_dir_all(&later).expect("second crate");
        std::fs::write(earlier.join("LICENSE"), "  \n").expect("blank");
        std::fs::write(earlier.join("NOTICE"), [0xff, 0xfe]).expect("binary");
        std::fs::write(earlier.join("LICENSE-MIT"), "First licence text\n").expect("first text");
        std::fs::write(later.join("LICENSE"), "Second licence text\n").expect("second text");
        std::fs::write(earlier.join("Cargo.toml"), "this is not a manifest [\n")
            .expect("broken manifest");
        std::fs::write(
            later.join("Cargo.toml"),
            "[package]\nname = \"shared\"\nlicense-file = \"COPYING\"\n",
        )
        .expect("license-file manifest");

        let notices = collect(
            &[first.path().to_path_buf(), second.path().to_path_buf()],
            &[krate.clone(), krate.clone()],
        );
        assert!(notices.gaps.is_empty());
        assert!(notices.absent.is_empty());
        let (text, crates) = notices.by_text.iter().next().expect("one text");
        assert_eq!(text, "First licence text");
        assert_eq!(crates, &vec![krate]);
        assert!(!render(&notices).contains("Second licence text"));

        let declared = Crate {
            name: "file-only".into(),
            version: "0.1.0".into(),
        };
        assert_eq!(
            declared_license(
                &[first.path().to_path_buf(), second.path().to_path_buf()],
                &Crate {
                    name: "shared".into(),
                    version: "1.0.0".into(),
                },
            )
            .as_deref(),
            Some("see bundled COPYING")
        );
        std::fs::create_dir(first.path().join("file-only-0.1.0")).expect("empty crate");
        std::fs::write(
            first.path().join("file-only-0.1.0/Cargo.toml"),
            "license = \"MIT\"\n",
        )
        .expect("no package table");
        assert_eq!(
            declared_license(&[first.path().to_path_buf()], &declared),
            None
        );
    }

    #[test]
    fn registry_roots_are_the_directories_under_the_cargo_home_index() {
        struct CargoHome {
            previous: Option<std::ffi::OsString>,
        }
        impl CargoHome {
            fn set(path: &std::path::Path) -> Self {
                let previous = std::env::var_os("CARGO_HOME");
                std::env::set_var("CARGO_HOME", path);
                Self { previous }
            }
        }
        impl Drop for CargoHome {
            fn drop(&mut self) {
                match &self.previous {
                    Some(value) => std::env::set_var("CARGO_HOME", value),
                    None => std::env::remove_var("CARGO_HOME"),
                }
            }
        }

        let home = tempfile::tempdir().expect("cargo home");
        let _guard = CargoHome::set(home.path());
        assert!(registry_src_roots().is_empty());
        std::fs::create_dir_all(home.path().join("registry")).expect("registry");
        std::fs::write(home.path().join("registry/src"), b"not a directory").expect("file src");
        assert!(registry_src_roots().is_empty());
        std::fs::remove_file(home.path().join("registry/src")).expect("remove file");
        let src = home.path().join("registry/src");
        std::fs::create_dir(&src).expect("src");
        std::fs::write(src.join("not-a-directory"), b"file").expect("file");
        std::fs::create_dir(src.join("index.example.test")).expect("index");
        assert_eq!(registry_src_roots(), vec![src.join("index.example.test")]);
    }
}
