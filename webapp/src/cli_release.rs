//! Where the public reads the `navigator` CLI from, and at which version.
//!
//! Every release attaches its archives to a **public GitHub Release on
//! `neon-law/navigator`**, so `/lawyers` links those bytes directly.
//! MIT OR Apache-2.0 permits redistribution under either license.
//!
//! # The version is the deployment's own release tag
//!
//! `deploy.yml`'s `release-version` job refuses any tag whose value differs from
//! `[workspace.package].version`, so three things that could drift are the same
//! string by gate: the pushed Git tag, the manifest, and `NAVIGATOR_RELEASE_TAG`
//! as `images/Containerfile.neon` bakes it into the image. [`release_version`]
//! therefore prefers the environment — that is the *deployed* answer, and the
//! only one that stays true when a container outlives its source tree — and
//! falls back to the manifest version compiled in, which is what makes a local
//! `cargo run` link real archives instead of rendering a dead `unknown` URL.
//!
//! # What is published, and what is not
//!
//! Two archives per release, one per platform in [`PLATFORMS`]. macOS is
//! **arm64 only** and Linux is **`x86_64` glibc only** — `deploy.yml` builds no
//! Intel Mac and no arm64 Linux archive, so each box says which machine it is
//! for rather than letting a reader discover it from a binary that will not run.
//!
//! Homebrew is the recommended macOS route, and not merely as a convenience.
//! The released Mach-O is unsigned and unnotarized: a browser download carries
//! `com.apple.quarantine`, which Gatekeeper refuses outright, while `brew`
//! fetches with `curl` and sets no such attribute — the same bytes run. Until
//! Developer ID signing lands, the macOS box has to name the tap.

use crate::components::PlatformMark;

/// The release download root of the public distribution host.
///
/// A GitHub Release asset URL is `…/releases/download/{tag}/{filename}`, and the
/// tag is the version — so a reader who mistrusts the page can check the link
/// against the Releases page and see the same two strings.
pub const RELEASE_DOWNLOAD_BASE: &str = "https://github.com/neon-law/navigator/releases/download";

/// The Releases index, for a reader who wants an older version or the notes.
pub const RELEASES_HREF: &str = "https://github.com/neon-law/navigator/releases";

/// The tap-qualified formula. The tap is a **separate repository**
/// (`neon-law/homebrew-navigator`), which is why the formula is named with its
/// tap rather than bare: `brew` resolves the tap on first install.
macro_rules! homebrew_formula {
    () => {
        "neon-law/navigator/navigator"
    };
}

pub const HOMEBREW_FORMULA: &str = homebrew_formula!();

/// The one command that installs the CLI, and upgrades it in place.
///
/// Homebrew treats a tap-qualified `brew install` of an already-installed
/// formula as an upgrade, so `/lawyers` publishes this line once rather than
/// a second `brew upgrade` copy of the same formula.
pub const HOMEBREW_INSTALL_COMMAND: &str = concat!("brew install ", homebrew_formula!());

/// The tap that holds the formula: its owner and name, without the formula.
pub const HOMEBREW_TAP: &str = "neon-law/navigator";

/// Homebrew 7 refuses to load a formula from a third-party tap until the tap is
/// trusted, so this line runs before the install command.
pub const HOMEBREW_TRUST_COMMAND: &str = "brew trust neon-law/navigator";

/// The commands a reader runs, in order, to install or upgrade the CLI.
pub const HOMEBREW_COMMANDS: [&str; 2] = [HOMEBREW_TRUST_COMMAND, HOMEBREW_INSTALL_COMMAND];

/// One platform a release publishes an archive for.
pub struct PublicPlatform {
    /// The word that appears in the archive filename.
    pub slug: &'static str,
    /// What the box calls it.
    pub label: &'static str,
    /// Which machine the archive actually runs on. On the page, not in a
    /// footnote: the release builds one architecture per platform.
    pub detail: &'static str,
    /// The archive's extension, which differs by platform.
    pub extension: &'static str,
    /// The line mark the box opens on.
    pub mark: PlatformMark,
}

/// The two archives a release publishes, **in the order the page shows them**:
/// macOS, then Linux. Navigator is built for Macs and for containers in the
/// cloud; there is no Windows archive.
///
/// The order is the layout: this slice is what puts macOS first rather than a
/// separate index — and macOS earns it: it is the platform most of the firm's
/// readers are on, and the one whose box carries the Homebrew route.
///
/// Every field pairs with something in `deploy.yml`: `slug` and `extension`
/// compose the filename its `release-cli-build-*` jobs write, and `detail`
/// states the architecture each job's own comment records.
pub const PLATFORMS: &[PublicPlatform] = &[
    PublicPlatform {
        slug: "macos",
        label: "macOS",
        detail: "Apple silicon · tar.gz",
        extension: "tar.gz",
        mark: PlatformMark::Laptop,
    },
    PublicPlatform {
        slug: "linux",
        label: "Linux",
        detail: "x86_64 · glibc · tar.gz",
        extension: "tar.gz",
        mark: PlatformMark::Terminal,
    },
];

/// The release this deployment runs, and the version its download links name.
///
/// `NAVIGATOR_RELEASE_TAG` first: it is what the image was built with, so it is
/// the honest answer for a running container. `unknown` is
/// `images/Containerfile.neon`'s own default for a build that was handed no
/// `--build-arg`, so it is treated as absent rather than published as a version.
///
/// The fallback is the compiled-in manifest version, which the release gate pins
/// equal to the tag. It cannot be wrong in a way the environment would have
/// fixed: a source tree at `26.8.20` has no other release to point at.
#[cfg(feature = "server")]
#[must_use]
pub fn release_version() -> String {
    std::env::var("NAVIGATOR_RELEASE_TAG")
        .ok()
        .filter(|tag| !tag.is_empty() && tag != "unknown")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// The archive filename one platform publishes for `version`.
///
/// Must match what `deploy.yml` packages and `gh release upload` attaches. The
/// release workflow attaches. The tests below pin that contract.
#[must_use]
pub fn asset_filename(version: &str, platform: &PublicPlatform) -> String {
    format!(
        "navigator-{version}-{}.{}",
        platform.slug, platform.extension
    )
}

/// The public download URL for one platform's archive at `version`.
#[must_use]
pub fn asset_href(version: &str, platform: &PublicPlatform) -> String {
    format!(
        "{RELEASE_DOWNLOAD_BASE}/{version}/{}",
        asset_filename(version, platform)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two URLs the page publishes, spelled out against a fixed version.
    ///
    /// Written as literals rather than composed a second way: a test that
    /// rebuilds the URL with the same `format!` proves only that `format!` is
    /// deterministic. These strings are what a reader's browser asks GitHub for,
    /// and they have to match the tag-exact names `deploy.yml`'s
    /// `gh release upload` lines attach (`navigator-${TAG}-macos.tar.gz`,
    /// `navigator-${TAG}-linux.tar.gz`).
    #[test]
    fn the_download_urls_match_the_names_the_release_attaches() {
        let hrefs: Vec<String> = PLATFORMS
            .iter()
            .map(|platform| asset_href("26.8.20", platform))
            .collect();
        assert_eq!(
            hrefs,
            vec![
                "https://github.com/neon-law/navigator/releases/download/26.8.20/navigator-26.8.20-macos.tar.gz",
                "https://github.com/neon-law/navigator/releases/download/26.8.20/navigator-26.8.20-linux.tar.gz",
            ]
        );
    }

    /// The download root names the tap repository, never the source tree.
    /// ENG-931: the source repository will not stay public, so every public
    /// download link must resolve against a host that does.
    #[test]
    fn the_download_root_names_the_tap_not_the_source_tree() {
        assert_eq!(
            RELEASE_DOWNLOAD_BASE,
            "https://github.com/neon-law/navigator/releases/download"
        );
        assert_eq!(
            RELEASES_HREF,
            "https://github.com/neon-law/navigator/releases"
        );
    }

    /// A `-hotfix.N` tag is a legal release version, and it reaches the URL
    /// verbatim. The prerelease suffix contains a `.` and a `-`, so a filename
    /// composed by splitting or trimming the version would quietly produce a
    /// 404 on exactly the release someone is in a hurry to install.
    #[test]
    fn a_hotfix_version_reaches_the_url_verbatim() {
        let linux = &PLATFORMS[1];
        assert_eq!(
            asset_filename("26.8.20-hotfix.4", linux),
            "navigator-26.8.20-hotfix.4-linux.tar.gz"
        );
        assert!(asset_href("26.8.20-hotfix.4", linux)
            .ends_with("/26.8.20-hotfix.4/navigator-26.8.20-hotfix.4-linux.tar.gz"));
    }

    /// macOS, then Linux — the order the boxes appear in. The slice *is* the
    /// layout, so a reordering here silently moves the boxes on the page; this
    /// is what notices.
    #[test]
    fn macos_comes_before_linux() {
        let labels: Vec<&str> = PLATFORMS.iter().map(|p| p.label).collect();
        assert_eq!(labels, vec!["macOS", "Linux"]);
    }

    /// Each box states its architecture. The release builds one per platform,
    /// so a reader on an Intel Mac or an arm64 Linux box has to be able to see
    /// that this archive is not for them before they download it.
    #[test]
    fn every_platform_states_which_machine_its_archive_runs_on() {
        for platform in PLATFORMS {
            assert!(
                !platform.detail.is_empty(),
                "{} states its architecture",
                platform.label
            );
        }
        assert!(
            PLATFORMS[0].detail.contains("Apple silicon"),
            "the macOS archive is arm64 only, and says so: {}",
            PLATFORMS[0].detail
        );
    }

    /// The formula is tap-qualified. A bare `brew install navigator` resolves
    /// against homebrew-core, which has no such formula — so the tap has to be
    /// in the command a reader copies.
    #[test]
    fn the_homebrew_command_names_the_tap() {
        assert!(
            HOMEBREW_INSTALL_COMMAND.ends_with(HOMEBREW_FORMULA),
            "the install command installs the tap-qualified formula: {HOMEBREW_INSTALL_COMMAND}"
        );
        assert_eq!(HOMEBREW_FORMULA.split('/').count(), 3, "owner/tap/formula");
        assert!(
            HOMEBREW_INSTALL_COMMAND.starts_with("brew install "),
            "a reader pastes this into a shell: {HOMEBREW_INSTALL_COMMAND}"
        );
        assert_eq!(
            HOMEBREW_INSTALL_COMMAND,
            format!("brew install {HOMEBREW_FORMULA}"),
            "the published command is derived from the formula, not a second spelling"
        );
    }

    /// Homebrew 7 will not load the formula until its tap is trusted, so the
    /// trust line names the formula's own tap and comes first.
    #[test]
    fn the_homebrew_commands_trust_the_tap_before_installing() {
        assert!(HOMEBREW_FORMULA.starts_with(&format!("{HOMEBREW_TAP}/")));
        assert_eq!(HOMEBREW_TRUST_COMMAND, format!("brew trust {HOMEBREW_TAP}"));
        assert_eq!(
            HOMEBREW_COMMANDS,
            [HOMEBREW_TRUST_COMMAND, HOMEBREW_INSTALL_COMMAND]
        );
    }

    /// `docs/gitops.md`'s Homebrew section names the same install command the
    /// page publishes, so a tap rename cannot leave the doc describing a formula
    /// nobody can paste.
    #[test]
    fn gitops_names_the_published_install_command() {
        let gitops = include_str!("../../docs/gitops.md");
        let section = gitops
            .split("\n### The Homebrew tap\n")
            .nth(1)
            .and_then(|rest| rest.split("\n### ").next())
            .expect("gitops.md has a Homebrew tap section");
        assert!(
            section.contains(HOMEBREW_INSTALL_COMMAND),
            "the tap section must name {HOMEBREW_INSTALL_COMMAND}: {section}"
        );
        let install_hits = section.matches(HOMEBREW_INSTALL_COMMAND).count();
        assert_eq!(
            install_hits, 1,
            "one published command, not a second spelling of the same formula: {section}"
        );
    }

    /// With no release stamped, the version is the manifest's — never the
    /// `unknown` the image defaults to, which would compose a URL that 404s.
    ///
    /// The variable is read at call time and this test does not set it, so it
    /// asserts what it can without racing a sibling test over process
    /// environment: whatever `release_version` returns, it is a version and not
    /// the sentinel.
    #[cfg(feature = "server")]
    #[test]
    fn the_version_is_never_the_unknown_sentinel() {
        let version = release_version();
        assert_ne!(version, "unknown");
        assert!(!version.is_empty());
        assert!(
            version.starts_with(|c: char| c.is_ascii_digit()),
            "a version opens on a digit: {version}"
        );
    }
}
