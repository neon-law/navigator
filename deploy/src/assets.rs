//! `hudson ops assets build` — transcode curated source photos into the
//! responsive web variants consumed by the browser surface.
//!
//! The manifest ([`views::assets::GALLERY`]) and the width set
//! ([`views::assets::WIDTHS`]) are the single source of truth, shared
//! with the view layer — so adding a photo is a manifest edit, never a
//! change here. For each photo we decode the source JPEG once, then
//! emit every width as AVIF, lossy WebP, and JPEG (the three formats
//! the `<picture>` element negotiates, smallest first). Output lands
//! under `<out>/img/<slug>/<slug>-<width>w.<ext>`, which is exactly
//! what the `/public` mount (and, in production, the CDN bucket) serves.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use cloud::{GcsStorage, GcsStorageConfig, StorageService};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ExtendedColorType, ImageEncoder};
use include_dir::{include_dir, Dir};
use rgb::FromSlice;
use views::assets::{GALLERY, WIDTHS};

/// `Cache-Control` stamped on every uploaded variant: cacheable by any
/// shared cache for ~1 week. Crucially **not** `immutable` — the
/// variant URLs carry no cache-bust token (`views::assets` dropped
/// `?v=`), so `immutable` would turn "stale for a week" into "stale
/// forever." A bounded max-age means a re-`build` + re-`upload` is
/// picked up once the week elapses.
const ASSET_CACHE_CONTROL: &str = "public, max-age=604800";

/// One web font family the deployment serves from its public assets bucket:
/// the directory it publishes under and the filename stem its faces
/// carry. `upload_font_family` and `font_family_refs` are generic over this,
/// so a brand's typeface is a row in [`BUCKET_FONT_FAMILIES`] rather than a
/// second copy of the upload/verify machinery.
///
/// `dir` and `stem` are the same pair `portal::dioxus_app`'s
/// `bucket_font_head` splits out of its `"<dir>/<stem>"` argument, and the two
/// derive the object key the same way — so the only thing the operator lane
/// and the browser surface can disagree about is which families exist, which
/// is what `published_font_families_cover_every_bucket_face_a_brand_emits`
/// holds.
pub struct FontFamily {
    /// Human-readable name for CLI output (e.g. "GORP", "Plus Jakarta Sans").
    label: &'static str,
    /// Directory under `fonts/`, matching the brand's typeface id.
    dir: &'static str,
    /// Filename stem the faces share (e.g. `EBGaramond`).
    stem: &'static str,
    weights: &'static [(&'static str, &'static str)],
}

impl FontFamily {
    /// The bucket prefix this family's objects publish under.
    fn prefix(&self) -> String {
        format!("fonts/{}", self.dir)
    }

    /// The WOFF2 filenames the operator's delivery directory must hold, which
    /// are also the object basenames.
    fn files(&self) -> impl Iterator<Item = String> + '_ {
        self.weights
            .iter()
            .map(|(name, _)| format!("{}-{name}.woff2", self.stem))
    }
}

const REGULAR_AND_BOLD: &[(&str, &str)] = &[("Regular", "400"), ("Bold", "700")];

/// The full GORP Serif family the portal serves. Licensed operators publish
/// the WOFF2 files to the public assets bucket under their webfont license.
pub const GORP_SERIF: FontFamily = FontFamily {
    label: "GORP",
    dir: "gorp-serif",
    stem: "GORPSerif",
    weights: views::assets::GORP_SERIF_WEIGHTS,
};

/// DeleteYourData.com's Plus Jakarta Sans faces. Unlike GORP, the font itself
/// is OFL-1.1 (freely redistributable) — nothing here legally requires
/// keeping the bytes out of git — but this brand's faces are bucket-served on
/// the same operator-upload lane as GORP's anyway, so a fresh clone needs no
/// font bytes at all and every deployment's font delivery goes through one
/// mechanism rather than two.
pub const PLUS_JAKARTA_SANS: FontFamily = FontFamily {
    label: "Plus Jakarta Sans",
    dir: "plus-jakarta-sans",
    stem: "PlusJakartaSans",
    weights: REGULAR_AND_BOLD,
};

/// Vesta Estate Planning's single face for headings and body copy.
pub const EB_GARAMOND: FontFamily = FontFamily {
    label: "EB Garamond",
    dir: "eb-garamond",
    stem: "EBGaramond",
    weights: REGULAR_AND_BOLD,
};

/// Vesta Estate Planning's body face.
pub const SOURCE_SANS_3: FontFamily = FontFamily {
    label: "Source Sans 3",
    dir: "source-sans-3",
    stem: "SourceSans3",
    weights: REGULAR_AND_BOLD,
};

/// Daybridge Divorce's single face.
pub const SOURCE_SERIF_4: FontFamily = FontFamily {
    label: "Source Serif 4",
    dir: "source-serif-4",
    stem: "SourceSerif4",
    weights: REGULAR_AND_BOLD,
};

/// Abhaya Immigration's single face. The bucket holds latin instances while
/// the English-only invariant holds; `views::brand_presentation` chose Mukta
/// for its Devanagari coverage, so a future Hindi surface has to take these
/// bytes from the upstream release rather than from a latin-subset endpoint.
pub const MUKTA: FontFamily = FontFamily {
    label: "Mukta",
    dir: "mukta",
    stem: "Mukta",
    weights: REGULAR_AND_BOLD,
};

/// Public Sans, a catalog typeface any Brand may choose.
pub const PUBLIC_SANS: FontFamily = FontFamily {
    label: "Public Sans",
    dir: "public-sans",
    stem: "PublicSans",
    weights: REGULAR_AND_BOLD,
};

/// Libre Franklin, a catalog typeface any Brand may choose.
pub const LIBRE_FRANKLIN: FontFamily = FontFamily {
    label: "Libre Franklin",
    dir: "libre-franklin",
    stem: "LibreFranklin",
    weights: REGULAR_AND_BOLD,
};

/// Cinch Compliance's single face.
pub const FIRA_SANS: FontFamily = FontFamily {
    label: "Fira Sans",
    dir: "fira-sans",
    stem: "FiraSans",
    weights: REGULAR_AND_BOLD,
};

/// Every family this binary publishes and verifies — the one list both halves
/// of the font lane read.
///
/// `--family` names an entry, `verify` probes every entry's faces, and the
/// orphan scan spares them, so a family joins all three at once instead of
/// one and not the others. That is the whole defect this table replaces: the
/// five practice brands shipped six bucket-served families while two
/// hand-written `refs.extend` lines named two, and `assets verify` reported a
/// clean origin over a deployment serving none of the other six.
pub const BUCKET_FONT_FAMILIES: &[&FontFamily] = &[
    &GORP_SERIF,
    &PLUS_JAKARTA_SANS,
    &EB_GARAMOND,
    &SOURCE_SANS_3,
    &SOURCE_SERIF_4,
    &MUKTA,
    &PUBLIC_SANS,
    &LIBRE_FRANKLIN,
    &FIRA_SANS,
];

/// Slide markdown is embedded in the release binary so `ops ship` can discover
/// every presentation/workshop `](img/…)` key without depending on an operator
/// checkout. The standalone CLI archive contains only the binary and licence
/// files.
static SLIDE_CONTENT: Dir<'static> =
    include_dir!("$CARGO_MANIFEST_DIR/../server/content/workshops");

/// The full GORP Serif desktop family (the licensed `.otf` faces from the
/// `TrashType` delivery), packaged as one ZIP. Firm workers download it from
/// `/app/team/fonts/gorp-serif.zip`. Unlike the public WOFF2 web faces, this key
/// lives in the *private* documents bucket so the authorization gate cannot be bypassed
/// by a direct object URL; like the WOFF2 bytes it is an operator asset and
/// never committed to this repository, whose licence does not extend to the
/// font.
const GORP_OTF_ZIP_KEY: &str = "fonts/gorp-serif/gorp-serif-otf.zip";

/// The six `.otf` weights the licensed GORP Serif desktop delivery ships.
/// The upload requires every weight before replacing the installable bundle.
const GORP_OTF_FILES: [&str; 6] = [
    "GORPSerif-Bold.otf",
    "GORPSerif-ExtraLight.otf",
    "GORPSerif-Light.otf",
    "GORPSerif-Medium.otf",
    "GORPSerif-Regular.otf",
    "GORPSerif-Semibold.otf",
];

/// JPEG quality (0–100). 82 is a good photographic sweet spot —
/// visually lossless at typical viewing sizes without bloating bytes.
const JPEG_QUALITY: u8 = 82;

/// WebP quality (0–100). WebP at 80 typically lands ~30% under the
/// equivalent JPEG with no visible difference.
const WEBP_QUALITY: f32 = 80.0;

/// AVIF quality (0–100). 70 is a sound web default — AVIF at this
/// quality typically lands ~20–30% under the equivalent WebP.
const AVIF_QUALITY: f32 = 70.0;

/// AVIF encoder speed (0 slowest/smallest – 10 fastest/largest). 6
/// keeps the whole gallery encode under a minute while staying near
/// the small-file end of the curve.
const AVIF_SPEED: u8 = 6;

/// Entry point for `hudson ops assets build`. `only` narrows the run to the
/// named manifest slugs.
pub fn run_build(src: &Path, out: &Path, only: &[String]) -> ExitCode {
    let selected = match select(only) {
        Ok(selected) => selected,
        Err(e) => {
            eprintln!("navigator: assets build: {e:#}");
            return ExitCode::from(2);
        }
    };
    let count = selected.len();
    match build(src, out, &selected) {
        Ok(variants) => {
            println!(
                "navigator: built {variants} variant(s) for {count} photo(s) under {}",
                out.join("img").display(),
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("navigator: assets build: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Resolve `--only` slugs against the manifest.
///
/// Empty means the whole gallery. Naming a slug that is not in the
/// manifest is an error rather than an empty run: a typo'd `--only` that
/// silently built nothing would look exactly like a successful build,
/// and the missing variants would not surface until the page 404s.
fn select(only: &[String]) -> anyhow::Result<Vec<&'static views::assets::GalleryImage>> {
    if only.is_empty() {
        return Ok(GALLERY.iter().collect());
    }
    only.iter()
        .map(|slug| {
            GALLERY
                .iter()
                .find(|image| image.slug == slug)
                .with_context(|| {
                    let known = GALLERY
                        .iter()
                        .map(|image| image.slug)
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("`{slug}` is not in the manifest — known slugs: {known}")
                })
        })
        .collect()
}

fn build(
    src: &Path,
    out: &Path,
    selected: &[&'static views::assets::GalleryImage],
) -> anyhow::Result<usize> {
    let img_root = out.join("img");
    let mut variants = 0usize;
    for g in selected {
        let src_path = src.join(g.source);
        let decoded = image::open(&src_path)
            .with_context(|| format!("open source `{}`", src_path.display()))?;
        let (ow, oh) = (decoded.width(), decoded.height());
        anyhow::ensure!(
            ow > 0 && oh > 0,
            "source `{}` has zero dimension",
            src_path.display()
        );

        let dir = img_root.join(g.slug);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create output dir `{}`", dir.display()))?;

        for &w in &WIDTHS {
            // Preserve the photo's native aspect; CSS `object-fit:cover`
            // crops to the display ratio box, so the stored variant is
            // never letterboxed or distorted here.
            let h = u32::try_from(u64::from(w) * u64::from(oh) / u64::from(ow))
                .unwrap_or(u32::MAX)
                .max(1);
            let rgb = decoded.resize_exact(w, h, FilterType::Lanczos3).to_rgb8();

            // ── JPEG (universal fallback) ──
            let jpg = dir.join(format!("{}-{w}w.jpg", g.slug));
            let file = std::fs::File::create(&jpg)
                .with_context(|| format!("create `{}`", jpg.display()))?;
            JpegEncoder::new_with_quality(std::io::BufWriter::new(file), JPEG_QUALITY)
                .write_image(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
                .with_context(|| format!("encode `{}`", jpg.display()))?;

            // ── WebP (smaller, modern browsers) ──
            let webp_path = dir.join(format!("{}-{w}w.webp", g.slug));
            let encoded = webp::Encoder::from_rgb(rgb.as_raw(), w, h).encode(WEBP_QUALITY);
            std::fs::write(&webp_path, &*encoded)
                .with_context(|| format!("write `{}`", webp_path.display()))?;

            // ── AVIF (smallest; the negotiated first choice) ──
            let avif_path = dir.join(format!("{}-{w}w.avif", g.slug));
            let avif = ravif::Encoder::new()
                .with_quality(AVIF_QUALITY)
                .with_speed(AVIF_SPEED)
                .encode_rgb(ravif::Img::new(
                    rgb.as_raw().as_rgb(),
                    w as usize,
                    h as usize,
                ))
                .with_context(|| format!("encode `{}`", avif_path.display()))?;
            std::fs::write(&avif_path, &avif.avif_file)
                .with_context(|| format!("write `{}`", avif_path.display()))?;

            variants += 3;
        }
        println!(
            "  {:<24} {ow}x{oh} → {} widths × (avif, webp, jpg)",
            g.slug,
            WIDTHS.len()
        );
    }
    Ok(variants)
}

/// The environment variable naming the public `<project>-assets` bucket.
pub(crate) const ASSETS_BUCKET_ENV: &str = "NAVIGATOR_ASSETS_BUCKET";

/// The emulator override `pull` and `orphans` honor; ADC against real GCS otherwise.
fn storage_endpoint() -> Option<String> {
    std::env::var("NAVIGATOR_STORAGE_ENDPOINT")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Run one `hudson ops <command>` operation against a GCS bucket through ADC,
/// reporting any failure as `navigator: <command>: …` with exit code `2`.
/// `bucket` falls back to `bucket_env`, and a blank name is refused before
/// any client is built.
pub(crate) fn with_bucket<F, Fut>(
    command: &str,
    bucket: Option<String>,
    bucket_env: &str,
    endpoint: Option<String>,
    operation: F,
) -> ExitCode
where
    F: FnOnce(GcsStorage, String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    let outcome = bucket
        .or_else(|| std::env::var(bucket_env).ok())
        .filter(|name| !name.trim().is_empty())
        .with_context(|| format!("no bucket — pass --bucket or set {bucket_env}"))
        .and_then(|bucket| {
            let runtime = tokio::runtime::Runtime::new().context("tokio runtime")?;
            runtime.block_on(async {
                let storage = GcsStorage::new_from_config(GcsStorageConfig {
                    bucket: bucket.clone(),
                    endpoint,
                })
                .await
                .map_err(|e| anyhow::anyhow!("open bucket `{bucket}`: {e}"))?;
                operation(storage, bucket).await
            })
        });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("navigator: {command}: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Entry point for `hudson ops assets upload`. `bucket` defaults to the
/// `NAVIGATOR_ASSETS_BUCKET` env var (the public `<project>-assets`
/// bucket, distinct from the app's documents bucket
/// `NAVIGATOR_DOCUMENTS_BUCKET`) so an upload can never accidentally
/// write photos into the documents bucket.
pub fn run_upload(dir: &Path, bucket: Option<String>) -> ExitCode {
    upload_to(dir, bucket, None)
}

fn upload_to(dir: &Path, bucket: Option<String>, endpoint: Option<String>) -> ExitCode {
    with_bucket(
        "assets upload",
        bucket,
        ASSETS_BUCKET_ENV,
        endpoint,
        |storage, bucket| async move {
            let n = upload(&storage, dir).await?;
            println!("navigator: uploaded {n} variant(s) to gs://{bucket}/img");
            Ok(())
        },
    )
}

/// Entry point for `hudson ops assets fonts upload`. Font files use the
/// same public assets bucket as images, under a `fonts/<dir>/` prefix per
/// family, so the tree never carries WOFF2 bytes — proprietary in GORP's case
/// and merely redundant in the rest.
pub fn run_upload_fonts(dir: &Path, bucket: Option<String>, family: &FontFamily) -> ExitCode {
    upload_fonts_to(dir, bucket, family, None)
}

fn upload_fonts_to(
    dir: &Path,
    bucket: Option<String>,
    family: &FontFamily,
    endpoint: Option<String>,
) -> ExitCode {
    with_bucket(
        "assets fonts upload",
        bucket,
        ASSETS_BUCKET_ENV,
        endpoint,
        |storage, bucket| async move {
            let n = upload_font_family(&storage, dir, family).await?;
            println!(
                "navigator: uploaded {n} {} face(s) to gs://{bucket}/{}",
                family.label,
                family.prefix()
            );
            Ok(())
        },
    )
}

/// Entry point for `hudson ops assets fonts upload-desktop`. Packages the licensed
/// GORP Serif `.otf` desktop family in `dir` into a single ZIP and uploads it
/// to `fonts/gorp-serif/gorp-serif-otf.zip`.
///
/// Unlike the WOFF2 web faces (`upload`), which live in the *public* assets
/// bucket because browsers fetch them auth-free, the installable desktop
/// family is a restricted download: it goes to the *private* documents bucket
/// (`NAVIGATOR_DOCUMENTS_BUCKET`), so the only way to the bytes is through the
/// policy-gated `/app/team/fonts/gorp-serif.zip` route — a predictable public URL
/// can never bypass authorization. ADC auth; the `.otf` source is never
/// committed.
pub fn run_upload_desktop_fonts(dir: &Path, bucket: Option<String>) -> ExitCode {
    upload_desktop_fonts_to(dir, bucket, None)
}

fn upload_desktop_fonts_to(
    dir: &Path,
    bucket: Option<String>,
    endpoint: Option<String>,
) -> ExitCode {
    with_bucket(
        "assets fonts upload-desktop",
        bucket,
        "NAVIGATOR_DOCUMENTS_BUCKET",
        endpoint,
        |storage, bucket| async move {
            let n = upload_gorp_otf_zip(&storage, dir).await?;
            println!("navigator: packaged {n} OTF face(s) → gs://{bucket}/{GORP_OTF_ZIP_KEY}");
            Ok(())
        },
    )
}

/// Entry point for `hudson ops assets pull` — the inverse of `upload`, for
/// local development. `server/public/img/` is gitignored (photos live only
/// in the public assets bucket, never in git, never baked into the
/// image), so a fresh clone serves empty photo slots. This downloads
/// every built variant under the bucket's `img/` prefix into `out`
/// (default `server/public/img`) so the `/public` mount has the photos
/// again — no source JPEGs or a re-`build` required. Read-only against
/// the bucket; `bucket` defaults to `NAVIGATOR_ASSETS_BUCKET`.
pub fn run_pull(out: &Path, bucket: Option<String>) -> ExitCode {
    with_bucket(
        "assets pull",
        bucket,
        ASSETS_BUCKET_ENV,
        storage_endpoint(),
        |storage, bucket| async move {
            let n = download(&storage, out).await?;
            println!(
                "navigator: pulled {n} variant(s) from gs://{bucket}/img into {}",
                out.display()
            );
            Ok(())
        },
    )
}

/// Report bucket objects nothing on the site reaches, optionally posting
/// the result to the ops Slack channel.
///
/// Deliberately **report-only**: it never deletes. The reachable set is a
/// union across two crates, and if it is ever wrong the failure mode of a
/// pruning tool is deleting live production photographs. A human reads
/// this and removes what they recognize.
pub fn run_orphans(content_root: &Path, bucket: Option<String>) -> ExitCode {
    with_bucket(
        "assets orphans",
        bucket,
        ASSETS_BUCKET_ENV,
        storage_endpoint(),
        |storage, bucket| async move {
            let reachable = reachable_image_keys(content_root)?;
            let listings = storage
                .list("img/")
                .await
                .map_err(|e| anyhow::anyhow!("list `img/` in `{bucket}`: {e}"))?;
            let listed: Vec<String> = listings.into_iter().map(|l| l.key).collect();
            let orphans = orphan_keys(&listed, &reachable);
            let held = listed.len().saturating_sub(orphans.len());
            // Orphans are a finding to act on, never a build failure: the tree
            // is legitimately dirty between a deck edit and its cleanup.
            println!("{}", orphan_report(&bucket, &orphans, held));
            Ok(())
        },
    )
}

/// Every markdown image target under `content_root` that points at a
/// public image asset (`![alt](img/<slug>/<file>)`). These are the keys
/// a browser fetches from the public origin (`server/public/img/` locally,
/// `NAVIGATOR_ASSET_BASE_URL` in production) — and, because
/// `server/public/img/` is gitignored, the ones that silently 404 if the
/// object was never uploaded. Returned deduped and sorted so the
/// verify report is stable.
fn content_image_refs(content_root: &Path) -> anyhow::Result<BTreeSet<String>> {
    anyhow::ensure!(
        content_root.is_dir(),
        "content directory `{}` does not exist",
        content_root.display()
    );
    let mut refs = BTreeSet::new();
    for entry in walkdir::WalkDir::new(content_root).follow_links(false) {
        let entry = entry.with_context(|| format!("walk `{}`", content_root.display()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read `{}`", path.display()))?;
        for r in parse_image_refs(&text) {
            refs.insert(r);
        }
    }
    if is_site_content_root(content_root) {
        for markdown in store::seed::seeded_post_markdown()? {
            refs.extend(parse_image_refs(&markdown));
        }
    }
    Ok(refs)
}

/// Whether `content_root` is the site's own `server/content` tree. That tree
/// is the source of truth for the media a deployment must publish, and since
/// Posts moved from `server/content/blog` into the store's seeds it holds only
/// part of it: the seeded Posts' images count too. A scratch directory a test
/// builds does not.
fn is_site_content_root(content_root: &Path) -> bool {
    content_root.ends_with("server/content")
}

fn embedded_content_image_refs(dir: &Dir<'_>, refs: &mut BTreeSet<String>) {
    for file in dir.files() {
        if file.path().extension().and_then(|ext| ext.to_str()) == Some("md") {
            if let Some(markdown) = file.contents_utf8() {
                refs.extend(parse_image_refs(markdown));
            }
        }
    }
    for child in dir.dirs() {
        embedded_content_image_refs(child, refs);
    }
}

/// Every bucket-lane image or video a released presentation/workshop can
/// request, carried inside the standalone CLI that performs a ship.
fn bundled_slide_asset_keys() -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    embedded_content_image_refs(&SLIDE_CONTENT, &mut keys);
    keys
}

fn brand_media_keys() -> impl Iterator<Item = &'static str> {
    [
        views::assets::HOME_PRESENTATION_KEY,
        views::assets::VESTA_EXPLAINER_KEY,
        views::assets::ASTER_BOARD_KEY,
        views::assets::ABHAYA_COMMUNITY_PHOTO_KEY,
        views::assets::GUIEB_SHOOK_HOME_PHOTO_KEY,
        views::assets::GUIEB_SHOOK_GVC_BADGE_KEY,
    ]
    .into_iter()
    .chain(views::assets::GUIEB_SHOOK_WEBSITE_ASSETS.iter().copied())
    .chain(views::assets::VESTA_UPDATE_VIDEO_KEYS.iter().copied())
    .chain(views::assets::VESTA_PHOTOS.iter().map(|(key, _)| *key))
    .chain(
        views::assets::NAVIGATOR_MATTER_PAGE_SCREENSHOTS
            .iter()
            .copied(),
    )
    .chain(views::assets::ARCHITECTURE_PHOTOS.iter().copied())
}

/// Every bucket key under `img/` the site can actually reach.
///
/// Markdown, responsive photos, and the replaceable home presentation.
/// Markdown content contributes `](img/…)` references. The
/// `views::assets::GALLERY` manifest contributes the responsive variants
/// its photos are served as — those are referenced from **Rust views**
/// through `responsive_picture`, never from markdown, so a sweep of the
/// content tree alone sees none of them. Reporting on the markdown half
/// by itself would name every production photograph as unreferenced.
fn reachable_image_keys(content_root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let mut keys = content_image_refs(content_root)?;
    keys.extend(gallery_variant_keys());
    keys.extend(brand_media_keys().map(str::to_owned));
    Ok(keys)
}

/// Every public asset key the site loads and therefore every key `verify`
/// must find published: the reachable `img/` set plus the licensed faces.
///
/// Built on [`reachable_image_keys`] rather than on [`content_image_refs`]
/// directly, so `verify` and `orphan` cannot disagree about what the site
/// reaches. They are the two halves of one reconciliation — `orphan` names
/// keys the site does not use, `verify` names keys the site uses and the
/// origin does not serve — and a photo that enters one definition without
/// the other goes unwatched by exactly one of them.
///
/// # Errors
///
/// Propagates a missing or unwalkable `content_root` from
/// [`content_image_refs`].
pub(crate) fn published_asset_refs(content_root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let mut refs = reachable_image_keys(content_root)?;
    // The licensed faces are published by `assets fonts upload`, never by a
    // build step, so they are exactly as droppable as an unuploaded hero.
    for family in BUCKET_FONT_FAMILIES {
        refs.extend(font_family_refs(family));
    }
    Ok(refs)
}

/// Every key `assets build` emits for the manifest: one per photo, per
/// width, per format. Mirrors `upload`'s keying so the strings compare
/// equal to what the bucket actually holds.
fn gallery_variant_keys() -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for image in GALLERY {
        for width in WIDTHS {
            for ext in ["avif", "webp", "jpg"] {
                keys.insert(format!(
                    "img/{slug}/{slug}-{width}w.{ext}",
                    slug = image.slug
                ));
            }
        }
    }
    keys
}

/// Bucket keys that nothing on the site reaches, given everything it does.
///
/// Scoped to the `img/` prefix — the only lane `upload` writes — so the
/// separately managed `fonts/` objects are never reported and never at
/// risk. Sorted for a stable report.
fn orphan_keys(listed: &[String], reachable: &BTreeSet<String>) -> Vec<String> {
    let mut orphans: Vec<String> = listed
        .iter()
        .filter(|key| key.starts_with("img/"))
        .filter(|key| !reachable.contains(key.as_str()))
        .cloned()
        .collect();
    orphans.sort();
    orphans.dedup();
    orphans
}

/// The report body, as posted to Slack and printed to stdout.
///
/// Names only bucket object keys, which are already public URLs on the
/// asset origin — so this crosses no trust boundary the bucket itself did
/// not already cross. It carries no client, matter, or personal data,
/// which is what lets an ops channel receive it at all.
fn orphan_report(bucket: &str, orphans: &[String], held: usize) -> String {
    if orphans.is_empty() {
        return format!(
            "Assets: no orphans in `{bucket}` — every object under `img/` is reachable \
             from content or the gallery manifest ({held} held)."
        );
    }
    let mut out = format!(
        "Assets: {} unreachable object(s) in `{bucket}` — published but referenced by \
         nothing on the site ({held} held):\n",
        orphans.len()
    );
    for key in orphans {
        let _ = writeln!(out, "• {key}");
    }
    out.push_str(
        "`upload` never deletes, so these stay publicly fetchable until removed by hand. \
         Review before deleting: this reports, it does not prune.",
    );
    out
}

/// Pull every `img/…` target out of a markdown body. Matches the
/// `CommonMark` image tail `](img/…)` — the same `img/<slug>/<file>` form
/// the blog/marketing loaders route through `views::assets::asset_url`
/// — and stops at the first `)`, whitespace, or title quote so an
/// optional `"title"` or trailing prose never leaks into the key. Split
/// from [`content_image_refs`] so the parsing is unit-tested without a
/// filesystem.
fn parse_image_refs(markdown: &str) -> Vec<String> {
    const NEEDLE: &str = "](img/";
    let mut refs = Vec::new();
    let mut cursor = 0;
    while let Some(hit) = markdown[cursor..].find(NEEDLE) {
        // Target starts right after the `](`, i.e. at the `img/`.
        let start = cursor + hit + "](".len();
        let rest = &markdown[start..];
        let end = rest
            .find(|c: char| c == ')' || c == '"' || c.is_whitespace())
            .unwrap_or(rest.len());
        if end > 0 {
            refs.push(rest[..end].to_string());
        }
        cursor = start + end;
    }
    refs
}

/// The public asset keys the design system loads from Rust rather than from
/// markdown: `family`'s faces, which `portal::dioxus_app` preloads in the
/// head of every page the brands wearing them serve. [`parse_image_refs`]
/// only ever sees `](img/…)` in content, so without these the gate reports
/// success while every page silently falls back to its system font —
/// `font-display: swap` means a missing face degrades quietly rather than
/// erroring, so nothing else catches it.
fn font_family_refs(family: &FontFamily) -> impl Iterator<Item = String> + '_ {
    let prefix = family.prefix();
    family.files().map(move |file| format!("{prefix}/{file}"))
}

/// Join a public asset base URL with a repo-relative `img/…` key, the
/// same way [`views::assets::asset_url`] does (trim one interior slash),
/// so `verify` fetches exactly the URL the rendered page would.
fn join_public_url(base: &str, rel: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        rel.trim_start_matches('/')
    )
}

/// Existence probe for one public asset URL. `Ok(true)` = served,
/// `Ok(false)` = a definitive `404` (the object was never uploaded),
/// `Err` = the answer is unknown (transport failure, or a status that is
/// neither success nor `404`) — kept distinct so a flaky network reads
/// as "couldn't verify," never as "missing." Uses `HEAD`, falling back
/// to a single-byte ranged `GET` for an origin that rejects `HEAD`.
async fn asset_exists(client: &reqwest::Client, url: &str) -> anyhow::Result<bool> {
    let head = client
        .head(url)
        .send()
        .await
        .with_context(|| format!("HEAD {url}"))?;
    let status = head.status();
    if status.is_success() {
        return Ok(true);
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    if status == reqwest::StatusCode::METHOD_NOT_ALLOWED {
        let got = client
            .get(url)
            .header(reqwest::header::RANGE, "bytes=0-0")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        if got.status().is_success() {
            return Ok(true);
        }
        if got.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        anyhow::bail!("unexpected status {} for GET {url}", got.status());
    }
    anyhow::bail!("unexpected status {status} for HEAD {url}");
}

/// "Does this public URL serve a live object?" behind a trait so the
/// reconcile loop is exercised in unit tests against a fake, while the
/// real run drives [`HttpProbe`] (an auth-free HTTP `HEAD`).
#[async_trait::async_trait]
trait AssetProbe: Sync {
    async fn exists(&self, url: &str) -> anyhow::Result<bool>;
}

/// The production probe: a live `HEAD`/`GET` via [`asset_exists`].
struct HttpProbe {
    client: reqwest::Client,
}

#[async_trait::async_trait]
impl AssetProbe for HttpProbe {
    async fn exists(&self, url: &str) -> anyhow::Result<bool> {
        asset_exists(&self.client, url).await
    }
}

/// Outcome of reconciling the content references against the origin:
/// how many were checked, which are definitively missing (`404`), and
/// which could not be checked (transport failure / unexpected status).
struct VerifyReport {
    checked: usize,
    missing: Vec<String>,
    unknown: Vec<String>,
}

/// Probe every reference against `base_url` and bucket the results.
/// Decoupled from the HTTP client and the process so a fake `probe`
/// drives it deterministically in tests; the join is applied here so a
/// test also proves the URL the origin is asked for.
async fn verify_refs(
    probe: &dyn AssetProbe,
    base_url: &str,
    refs: &BTreeSet<String>,
) -> VerifyReport {
    let mut missing = Vec::new();
    let mut unknown = Vec::new();
    for rel in refs {
        let url = join_public_url(base_url, rel);
        match probe.exists(&url).await {
            Ok(true) => {}
            Ok(false) => missing.push(rel.clone()),
            Err(e) => unknown.push(format!("{rel}: {e:#}")),
        }
    }
    VerifyReport {
        checked: refs.len(),
        missing,
        unknown,
    }
}

/// How long the post-roll probe keeps retrying references it could not check.
/// A 502 straight after `kubectl rollout status` is the load balancer still
/// shifting backends (run 38243687689 got a 502 for all 167 keys, and the
/// same URLs answered 200 minutes later), so the window is a couple of minutes.
const POST_ROLL_PROBE_ATTEMPTS: u32 = 8;
const POST_ROLL_PROBE_DELAY: std::time::Duration = std::time::Duration::from_secs(15);

/// [`verify_refs`], re-probing only the references that could not be checked
/// (transport failure or an unexpected status such as `502`) up to `attempts`
/// times, `delay` apart. A definitive `404` is never retried: that object is
/// missing, and waiting does not publish it.
async fn verify_refs_with_retry(
    probe: &dyn AssetProbe,
    base_url: &str,
    refs: &BTreeSet<String>,
    attempts: u32,
    delay: std::time::Duration,
) -> VerifyReport {
    let mut report = verify_refs(probe, base_url, refs).await;
    for attempt in 1..attempts {
        if report.unknown.is_empty() {
            break;
        }
        eprintln!(
            "==> {} public asset(s) could not be checked; retrying in {}s (attempt {}/{attempts})",
            report.unknown.len(),
            delay.as_secs(),
            attempt + 1
        );
        tokio::time::sleep(delay).await;
        let pending: BTreeSet<String> = refs
            .iter()
            .filter(|rel| {
                let prefix = format!("{rel}: ");
                report.unknown.iter().any(|line| line.starts_with(&prefix))
            })
            .cloned()
            .collect();
        let retry = verify_refs(probe, base_url, &pending).await;
        report.missing.extend(retry.missing);
        report.unknown = retry.unknown;
    }
    report
}

/// Reconcile the complete slide-media key set against a storage backend.
/// Direct bucket metadata is the deploy preflight: it checks the selected
/// deployment's destination before any rollout mutation and does not depend
/// on which release the public hostname currently serves.
async fn verify_storage_refs(
    storage: &dyn StorageService,
    refs: &BTreeSet<String>,
) -> VerifyReport {
    let mut missing = Vec::new();
    let mut unknown = Vec::new();
    for rel in refs {
        match storage.exists(rel).await {
            Ok(true) => {}
            Ok(false) => missing.push(rel.clone()),
            Err(e) => unknown.push(format!("{rel}: {e}")),
        }
    }
    VerifyReport {
        checked: refs.len(),
        missing,
        unknown,
    }
}

fn storage_report_result(report: &VerifyReport, bucket: &str) -> anyhow::Result<()> {
    if report.missing.is_empty() && report.unknown.is_empty() {
        eprintln!(
            "==> asset preflight: all {} public asset(s) exist in gs://{bucket}",
            report.checked
        );
        return Ok(());
    }

    let mut detail = String::new();
    for key in &report.missing {
        let _ = writeln!(detail, "\n  missing: gs://{bucket}/{key}");
    }
    for line in &report.unknown {
        let _ = writeln!(detail, "\n  unknown: gs://{bucket}/{line}");
    }
    anyhow::bail!(
        "public asset preflight failed for gs://{bucket}: {} missing, {} could not be checked.\
         {detail}\nPublish every required public asset to this deployment's bucket before shipping.",
        report.missing.len(),
        report.unknown.len()
    )
}

/// The preflight decision, against any storage backend. Split from the GCS
/// client construction below so the whole judgement — a pass, a named
/// missing key, an unreadable bucket — is proven against a filesystem
/// backend and a failing fake instead of a real deployment's bucket.
/// `refs` is the checkout's [`applicable_asset_refs`] inventory, the same
/// keys the post-roll origin probe checks.
async fn verify_required_public_assets(
    storage: &dyn StorageService,
    bucket: &str,
    refs: &BTreeSet<String>,
) -> anyhow::Result<()> {
    let report = verify_storage_refs(storage, refs).await;
    storage_report_result(&report, bucket)
}

/// Refuse an image or full roll unless every applicable public asset exists
/// in the selected deployment's bucket. The set is [`applicable_asset_refs`]
/// for `root`: the same keys the post-roll origin probe checks for this
/// checkout. A missing object or an unreadable bucket fails here, before any
/// rollout. Restart-only ships do not call this because they change no
/// content or image version.
pub(crate) fn verify_required_public_assets_bucket(
    root: &Path,
    bucket: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(!bucket.trim().is_empty(), "assets bucket is blank");
    let refs = applicable_asset_refs(root)?;
    let runtime = tokio::runtime::Runtime::new().context("create asset preflight runtime")?;
    runtime.block_on(async {
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: bucket.to_string(),
            endpoint: None,
        })
        .await
        .with_context(|| format!("open public assets bucket `gs://{bucket}`"))?;
        verify_required_public_assets(&storage, bucket, &refs).await
    })
}

/// Render a [`VerifyReport`] and return its process exit code: `0` only
/// when nothing is missing and nothing was unknown, else `2` with the
/// offending URLs printed. Returns the raw code (not `ExitCode`, which is
/// opaque) so the decision is unit-tested without a network.
fn report_exit(report: &VerifyReport, base_url: &str) -> u8 {
    if report.missing.is_empty() && report.unknown.is_empty() {
        println!(
            "navigator: assets verify: all {} public asset(s) are published at {base_url}",
            report.checked
        );
        return 0;
    }
    if !report.missing.is_empty() {
        eprintln!(
            "navigator: assets verify: {} public asset(s) are NOT published at {base_url} \
             (run `hudson ops assets upload` for an image, `hudson ops assets fonts upload` for a font):",
            report.missing.len()
        );
        for rel in &report.missing {
            eprintln!("  ✗ {}", join_public_url(base_url, rel));
        }
    }
    if !report.unknown.is_empty() {
        eprintln!(
            "navigator: assets verify: {} public asset(s) could not be checked:",
            report.unknown.len()
        );
        for line in &report.unknown {
            eprintln!("  ? {line}");
        }
    }
    2
}

/// Resolve the public origin for verify/fetch: explicit flag/env, or
/// fail with a command-specific message when unset/blank.
fn resolve_public_origin(base_url: Option<String>, command: &str) -> Result<String, u8> {
    match base_url.or_else(|| std::env::var("NAVIGATOR_ASSET_BASE_URL").ok()) {
        Some(b) if !b.trim().is_empty() => Ok(b),
        _ => {
            eprintln!(
                "navigator: assets {command}: no public origin — pass --base-url or set \
                 NAVIGATOR_ASSET_BASE_URL"
            );
            Err(2)
        }
    }
}

/// The whole verify flow as an async function returning the raw exit
/// code (`0`/`2`): resolve the origin, gather the content references,
/// then probe each over HTTP. Split from [`run_verify`] (which only owns
/// the tokio runtime) so every branch — no origin, walk error, empty
/// tree, and the live probe against a real origin — is unit-tested with
/// a `wiremock` server, no network needed.
async fn verify_content(content_dir: &Path, base_url: Option<String>) -> u8 {
    let base_url = match resolve_public_origin(base_url, "verify") {
        Ok(b) => b,
        Err(code) => return code,
    };
    let refs = match published_asset_refs(content_dir) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("navigator: assets verify: {e:#}");
            return 2;
        }
    };
    let client = match reqwest::Client::builder().build() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("navigator: assets verify: http client: {e}");
            return 2;
        }
    };
    let probe = HttpProbe { client };
    let report = verify_refs(&probe, &base_url, &refs).await;
    report_exit(&report, &base_url)
}

/// Verify the public asset origin and return an error for a missing or
/// unreachable key. `ops ship` uses this Result-returning seam after a live
/// roll; the CLI command above keeps its process-exit-code interface.
pub(crate) fn verify_public_asset_origin(content_dir: &Path, base_url: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!base_url.trim().is_empty(), "public asset origin is blank");
    let runtime = tokio::runtime::Runtime::new().context("create asset verification runtime")?;
    runtime.block_on(async {
        let refs = published_asset_refs(content_dir)?;
        verify_public_origin_refs(base_url, &refs).await
    })
}

/// Every public asset key this binary can name without a content checkout:
/// the presentation/workshop `](img/…)` references embedded in
/// [`SLIDE_CONTENT`], the gallery variants the Rust views render, and the
/// licensed faces. It is [`published_asset_refs`] minus the markdown that only
/// exists on disk (the blog), so it is a strict subset of what a source
/// checkout verifies and never a superset.
pub(crate) fn embedded_asset_refs() -> BTreeSet<String> {
    let mut refs = bundled_slide_asset_keys();
    refs.extend(gallery_variant_keys());
    refs.extend(brand_media_keys().map(str::to_owned));
    for family in BUCKET_FONT_FAMILIES {
        refs.extend(font_family_refs(family));
    }
    refs
}

/// The public asset keys a ship from `root` must prove, before the roll and
/// after it.
///
/// When `server/content` is a directory, that is every markdown `](img/…)`
/// reference in the tree, every gallery variant, the brand media the views
/// load by key, and every licensed webfont face — [`published_asset_refs`].
/// When it is not, the deploy-only checkout, [`embedded_asset_refs`] replaces
/// the on-disk markdown with the workshop references embedded in this binary
/// and keeps the gallery, brand media, and fonts. A file at `server/content`
/// is not a tree, so it uses the embedded inventory.
pub(crate) fn applicable_asset_refs(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let content_root = root.join("server/content");
    if content_root.is_dir() {
        published_asset_refs(&content_root)
    } else {
        Ok(embedded_asset_refs())
    }
}

/// [`verify_public_asset_origin`] for a roll driven from a deploy-only tree,
/// where no `server/content` exists to walk: the same public-origin probe,
/// over [`embedded_asset_refs`] instead of the on-disk tree. `ops ship` falls
/// back to this seam and says so, because the blog's references are the one
/// thing it cannot see.
pub(crate) fn verify_public_asset_origin_embedded(base_url: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!base_url.trim().is_empty(), "public asset origin is blank");
    let runtime = tokio::runtime::Runtime::new().context("create asset verification runtime")?;
    runtime.block_on(async { verify_public_origin_refs(base_url, &embedded_asset_refs()).await })
}

/// The probe and verdict shared by both post-roll entry points: HEAD every
/// key at `base_url` and fail naming each missing or unknown one.
async fn verify_public_origin_refs(base_url: &str, refs: &BTreeSet<String>) -> anyhow::Result<()> {
    let client = reqwest::Client::builder()
        .build()
        .context("build the public asset verification client")?;
    let report = verify_refs_with_retry(
        &HttpProbe { client },
        base_url,
        refs,
        POST_ROLL_PROBE_ATTEMPTS,
        POST_ROLL_PROBE_DELAY,
    )
    .await;
    if report.missing.is_empty() && report.unknown.is_empty() {
        eprintln!(
            "==> post-roll asset verification OK ({} public asset(s) at {base_url})",
            report.checked
        );
        return Ok(());
    }

    let mut detail = String::new();
    for key in &report.missing {
        let _ = writeln!(detail, "\n  missing: {}", join_public_url(base_url, key));
    }
    for unknown in &report.unknown {
        let _ = writeln!(detail, "\n  unknown: {unknown}");
    }
    anyhow::bail!(
        "post-roll public asset verification failed at {base_url}: {} missing, {} could not be checked.{detail}",
        report.missing.len(),
        report.unknown.len()
    )
}

/// Entry point for `hudson ops assets verify` — reconcile everything the site
/// loads from the public origin against what is actually published there.
/// That is every `![](img/…)` reference under `content_dir`, every
/// `views::assets::GALLERY` variant the Rust views render, and the
/// licensed GORP faces, each of which must resolve to a live object at
/// `base_url` (default `NAVIGATOR_ASSET_BASE_URL`). Neither is built or
/// uploaded by CI — `server/public/img/` is gitignored and the WOFF2 bytes are
/// operator assets — so a deploy can otherwise ship a hero or a typeface
/// that 404s; this is the gate that catches it. Auth-free — it fetches the
/// public URL exactly as a browser would, so it works against any CDN
/// origin, not just GCS. Exit `2` if any reference is missing or could not
/// be checked.
pub fn run_verify(content_dir: &Path, base_url: Option<String>) -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("navigator: assets verify: tokio runtime: {e}");
            return ExitCode::from(2);
        }
    };
    ExitCode::from(runtime.block_on(verify_content(content_dir, base_url)))
}

/// Outcome of downloading every content-referenced `img/…` object from a
/// public HTTP origin into a local tree (for baking into the KIND image).
struct FetchReport {
    fetched: usize,
    missing: Vec<String>,
    errored: Vec<String>,
}

/// Render a [`FetchReport`] and return its process exit code.
fn fetch_report_exit(report: &FetchReport, base_url: &str, out: &Path) -> u8 {
    if report.missing.is_empty() && report.errored.is_empty() {
        println!(
            "navigator: assets fetch-referenced: fetched {} content image(s) from {base_url} into {}",
            report.fetched,
            out.display()
        );
        return 0;
    }
    if !report.missing.is_empty() {
        eprintln!(
            "navigator: assets fetch-referenced: {} content image(s) are NOT published at \
             {base_url} (run `hudson ops assets upload`):",
            report.missing.len()
        );
        for rel in &report.missing {
            eprintln!("  ✗ {}", join_public_url(base_url, rel));
        }
    }
    if !report.errored.is_empty() {
        eprintln!(
            "navigator: assets fetch-referenced: {} content image(s) could not be downloaded:",
            report.errored.len()
        );
        for line in &report.errored {
            eprintln!("  ? {line}");
        }
    }
    2
}

/// Download one public asset URL into `dest`. `Ok(true)` when bytes were
/// written, `Ok(false)` on a definitive `404`, `Err` on transport or
/// unexpected status.
async fn fetch_asset(client: &reqwest::Client, url: &str, dest: &Path) -> anyhow::Result<bool> {
    let resp = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("GET {url}"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    if !status.is_success() {
        anyhow::bail!("unexpected status {status} for GET {url}");
    }
    let bytes = resp
        .bytes()
        .await
        .with_context(|| format!("read body from GET {url}"))?;
    write_file(dest, &bytes)?;
    Ok(true)
}

/// Rebuild a destination from a public `img/…` reference without letting
/// malformed content escape the chosen output root.
fn destination_for_ref(out: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let mut dest = out.to_path_buf();
    for seg in rel.split('/') {
        anyhow::ensure!(
            !seg.is_empty() && seg != "." && seg != "..",
            "refusing unsafe asset reference `{rel}`"
        );
        dest.push(seg);
    }
    Ok(dest)
}

/// Download every content-referenced `img/…` object from `base_url` into
/// `out` (e.g. `server/public` so `img/slug/file.png` lands at
/// `server/public/img/slug/file.png`). Auth-free HTTP — the same public
/// origin `verify` probes, but this writes the bytes for the KIND image
/// bake instead of only checking existence.
async fn fetch_referenced_content(content_dir: &Path, base_url: Option<String>, out: &Path) -> u8 {
    let base_url = match resolve_public_origin(base_url, "fetch-referenced") {
        Ok(b) => b,
        Err(code) => return code,
    };
    let refs = match content_image_refs(content_dir) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("navigator: assets fetch-referenced: {e:#}");
            return 2;
        }
    };
    if refs.is_empty() {
        println!(
            "navigator: assets fetch-referenced: no content image references under {}",
            content_dir.display()
        );
        return 0;
    }
    let client = match reqwest::Client::builder().build() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("navigator: assets fetch-referenced: http client: {e}");
            return 2;
        }
    };
    let mut report = FetchReport {
        fetched: 0,
        missing: Vec::new(),
        errored: Vec::new(),
    };
    for rel in &refs {
        let url = join_public_url(&base_url, rel);
        let dest = match destination_for_ref(out, rel) {
            Ok(path) => path,
            Err(e) => {
                report.errored.push(format!("{rel}: {e:#}"));
                continue;
            }
        };
        match fetch_asset(&client, &url, &dest).await {
            Ok(true) => report.fetched += 1,
            Ok(false) => report.missing.push(rel.clone()),
            Err(e) => report.errored.push(format!("{rel}: {e:#}")),
        }
    }
    fetch_report_exit(&report, &base_url, out)
}

/// Entry point for `hudson ops assets fetch-referenced` — hydrate the gitignored
/// `server/public/img/` tree from a public HTTP origin so the `navigator-web`
/// Docker image can serve content heroes in KIND. No GCP ADC: the origin
/// is whatever `verify` would probe (`NAVIGATOR_ASSET_BASE_URL` or
/// `--base-url`). Exit `2` if any reference is missing or could not be
/// downloaded.
pub fn run_fetch_referenced(content_dir: &Path, out: &Path, base_url: Option<String>) -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("navigator: assets fetch-referenced: tokio runtime: {e}");
            return ExitCode::from(2);
        }
    };
    ExitCode::from(runtime.block_on(fetch_referenced_content(content_dir, base_url, out)))
}

const STUB_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae,
    0x42, 0x60, 0x82,
];

/// A minimal but real WOFF2: one empty `.notdef` glyph and only the tables
/// a browser requires to parse the face. Mirrors [`STUB_PNG`] — the KIND
/// `/public` mount must serve decodable bytes at the verified key, not a
/// placeholder that merely answers a HEAD.
const STUB_WOFF2: &[u8] = &[
    b'w', b'O', b'F', b'2', 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x2c, 0x00, 0x0a, 0x00, 0x00,
    0x00, 0x00, 0x02, 0xac, 0x00, 0x00, 0x00, 0xe3, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x06, 0x60, 0x00, 0x2c, 0x0a, 0x01, 0x2a, 0x01, 0x36, 0x02, 0x24, 0x03, 0x04, 0x0b, 0x04, 0x00,
    0x04, 0x20, 0x05, 0x81, 0x4c, 0x07, 0x20, 0x1b, 0x1f, 0x02, 0x00, 0x1e, 0x85, 0x71, 0xc3, 0xdd,
    0x62, 0x7d, 0x19, 0x3f, 0x44, 0x39, 0x1b, 0x7e, 0x89, 0x21, 0x82, 0xaf, 0xbd, 0x6e, 0xdf, 0xdd,
    0x4f, 0x69, 0xc5, 0x26, 0xc6, 0xe0, 0x90, 0x74, 0x27, 0x31, 0x02, 0x2b, 0x19, 0x94, 0x60, 0xe2,
    0xe8, 0x96, 0x53, 0xb7, 0x5d, 0xc4, 0xd2, 0x0d, 0xe5, 0xa9, 0x1a, 0x94, 0x2e, 0x3b, 0xc8, 0x11,
    0x04, 0x41, 0x76, 0x1b, 0x01, 0x87, 0x47, 0x95, 0xe5, 0x8e, 0x7f, 0xb7, 0xfd, 0x83, 0xbc, 0x85,
    0x2d, 0xe0, 0xd8, 0x93, 0x87, 0x96, 0x48, 0x5b, 0x9c, 0x48, 0x14, 0xa7, 0x1c, 0x58, 0xa6, 0x91,
    0x24, 0x94, 0xde, 0xb0, 0x95, 0xf0, 0x28, 0xa5, 0x39, 0x76, 0x3b, 0xdc, 0x52, 0x8e, 0xdf, 0x78,
    0x51, 0x54, 0x92, 0xae, 0xa0, 0xe6, 0x63, 0xb1, 0x22, 0xaf, 0x00, 0x8e, 0xbf, 0x49, 0xc8, 0x98,
    0xca, 0x02, 0x53, 0x95, 0x25, 0x92, 0x04, 0xa5, 0x50, 0x8a, 0x00, 0x04, 0x48, 0x00, 0x00, 0xa8,
    0x00, 0x10, 0x08, 0x4e, 0xff, 0xbf, 0xcd, 0x41, 0x7f, 0xe4, 0x7c, 0x81, 0xf7, 0xe7, 0xcb, 0x47,
    0x6c, 0x01, 0x59, 0x02, 0xa1, 0xd7, 0xc5, 0x2f, 0x12, 0x90, 0x83, 0xe5, 0x18, 0xd3, 0xe3, 0xeb,
    0x6e, 0x24, 0x0d, 0xfd, 0x63, 0x24, 0x0d, 0x7d, 0x01, 0xea, 0x66, 0x66, 0xb2, 0xa8, 0x5a, 0xc2,
    0xd6, 0x79, 0x0e, 0x49, 0xdf, 0x75, 0xaf, 0x3b, 0x7b, 0xba, 0xc3, 0xb5, 0xc1, 0xb0, 0xdf, 0x51,
    0x46, 0x24, 0x2b, 0x8a, 0x77, 0x49, 0x03, 0xdf, 0xe6, 0x80, 0xae, 0xa7, 0x7a, 0x44, 0xc1, 0x74,
    0x8b, 0x0b, 0x07, 0x6c, 0x9b, 0xcf, 0x14, 0xeb, 0x59, 0x03, 0x00, 0x00,
];

/// A minimal but real MP4: a single 16x16 black H.264 frame, `yuv420p`, with
/// `faststart` applied. Mirrors [`STUB_PNG`] and [`STUB_WOFF2`] — the KIND
/// `/public` mount must serve bytes a browser can actually decode at the
/// verified key, because a slide renders a `<video>` there and a file that
/// merely answers a HEAD would still show a broken player.
const STUB_MP4: &[u8] = &[
    0x00, 0x00, 0x00, 0x20, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6f, 0x6d, 0x00, 0x00, 0x02, 0x00,
    0x69, 0x73, 0x6f, 0x6d, 0x69, 0x73, 0x6f, 0x32, 0x61, 0x76, 0x63, 0x31, 0x6d, 0x70, 0x34, 0x31,
    0x00, 0x00, 0x03, 0x15, 0x6d, 0x6f, 0x6f, 0x76, 0x00, 0x00, 0x00, 0x6c, 0x6d, 0x76, 0x68, 0x64,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xe8,
    0x00, 0x00, 0x03, 0xe8, 0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x02, 0x3f, 0x74, 0x72, 0x61, 0x6b, 0x00, 0x00, 0x00, 0x5c,
    0x74, 0x6b, 0x68, 0x64, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xe8, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00,
    0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24, 0x65, 0x64, 0x74, 0x73,
    0x00, 0x00, 0x00, 0x1c, 0x65, 0x6c, 0x73, 0x74, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x00, 0x00, 0x03, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0xb7,
    0x6d, 0x64, 0x69, 0x61, 0x00, 0x00, 0x00, 0x20, 0x6d, 0x64, 0x68, 0x64, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x40, 0x00,
    0x55, 0xc4, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x68, 0x64, 0x6c, 0x72, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x76, 0x69, 0x64, 0x65, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x56, 0x69, 0x64, 0x65, 0x6f, 0x48, 0x61, 0x6e, 0x64, 0x6c, 0x65, 0x72,
    0x00, 0x00, 0x00, 0x01, 0x62, 0x6d, 0x69, 0x6e, 0x66, 0x00, 0x00, 0x00, 0x14, 0x76, 0x6d, 0x68,
    0x64, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x24, 0x64, 0x69, 0x6e, 0x66, 0x00, 0x00, 0x00, 0x1c, 0x64, 0x72, 0x65, 0x66, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x75, 0x72, 0x6c, 0x20, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x01, 0x22, 0x73, 0x74, 0x62, 0x6c, 0x00, 0x00, 0x00, 0xbe, 0x73, 0x74, 0x73,
    0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xae, 0x61, 0x76, 0x63,
    0x31, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x10, 0x00, 0x48, 0x00,
    0x00, 0x00, 0x48, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x15, 0x4c, 0x61, 0x76, 0x63,
    0x36, 0x32, 0x2e, 0x32, 0x38, 0x2e, 0x31, 0x30, 0x32, 0x20, 0x6c, 0x69, 0x62, 0x78, 0x32, 0x36,
    0x34, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0xff, 0xff, 0x00,
    0x00, 0x00, 0x34, 0x61, 0x76, 0x63, 0x43, 0x01, 0x64, 0x00, 0x0a, 0xff, 0xe1, 0x00, 0x17, 0x67,
    0x64, 0x00, 0x0a, 0xac, 0xd9, 0x5e, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03,
    0x00, 0x08, 0x3c, 0x48, 0x96, 0x58, 0x01, 0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfd,
    0xf8, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x10, 0x70, 0x61, 0x73, 0x70, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x14, 0x62, 0x74, 0x72, 0x74, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x16, 0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x73, 0x74, 0x74, 0x73, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x40, 0x00, 0x00,
    0x00, 0x00, 0x1c, 0x73, 0x74, 0x73, 0x63, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x14, 0x73,
    0x74, 0x73, 0x7a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xc5, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x00, 0x14, 0x73, 0x74, 0x63, 0x6f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x03, 0x45, 0x00, 0x00, 0x00, 0x62, 0x75, 0x64, 0x74, 0x61, 0x00, 0x00, 0x00, 0x5a, 0x6d,
    0x65, 0x74, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x21, 0x68, 0x64, 0x6c, 0x72, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x6d, 0x64, 0x69, 0x72, 0x61, 0x70, 0x70, 0x6c, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x69, 0x6c, 0x73, 0x74,
    0x00, 0x00, 0x00, 0x25, 0xa9, 0x74, 0x6f, 0x6f, 0x00, 0x00, 0x00, 0x1d, 0x64, 0x61, 0x74, 0x61,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x4c, 0x61, 0x76, 0x66, 0x36, 0x32, 0x2e, 0x31,
    0x32, 0x2e, 0x31, 0x30, 0x32, 0x00, 0x00, 0x00, 0x08, 0x66, 0x72, 0x65, 0x65, 0x00, 0x00, 0x02,
    0xcd, 0x6d, 0x64, 0x61, 0x74, 0x00, 0x00, 0x02, 0xad, 0x06, 0x05, 0xff, 0xff, 0xa9, 0xdc, 0x45,
    0xe9, 0xbd, 0xe6, 0xd9, 0x48, 0xb7, 0x96, 0x2c, 0xd8, 0x20, 0xd9, 0x23, 0xee, 0xef, 0x78, 0x32,
    0x36, 0x34, 0x20, 0x2d, 0x20, 0x63, 0x6f, 0x72, 0x65, 0x20, 0x31, 0x36, 0x35, 0x20, 0x72, 0x33,
    0x32, 0x32, 0x32, 0x20, 0x62, 0x33, 0x35, 0x36, 0x30, 0x35, 0x61, 0x20, 0x2d, 0x20, 0x48, 0x2e,
    0x32, 0x36, 0x34, 0x2f, 0x4d, 0x50, 0x45, 0x47, 0x2d, 0x34, 0x20, 0x41, 0x56, 0x43, 0x20, 0x63,
    0x6f, 0x64, 0x65, 0x63, 0x20, 0x2d, 0x20, 0x43, 0x6f, 0x70, 0x79, 0x6c, 0x65, 0x66, 0x74, 0x20,
    0x32, 0x30, 0x30, 0x33, 0x2d, 0x32, 0x30, 0x32, 0x35, 0x20, 0x2d, 0x20, 0x68, 0x74, 0x74, 0x70,
    0x3a, 0x2f, 0x2f, 0x77, 0x77, 0x77, 0x2e, 0x76, 0x69, 0x64, 0x65, 0x6f, 0x6c, 0x61, 0x6e, 0x2e,
    0x6f, 0x72, 0x67, 0x2f, 0x78, 0x32, 0x36, 0x34, 0x2e, 0x68, 0x74, 0x6d, 0x6c, 0x20, 0x2d, 0x20,
    0x6f, 0x70, 0x74, 0x69, 0x6f, 0x6e, 0x73, 0x3a, 0x20, 0x63, 0x61, 0x62, 0x61, 0x63, 0x3d, 0x31,
    0x20, 0x72, 0x65, 0x66, 0x3d, 0x33, 0x20, 0x64, 0x65, 0x62, 0x6c, 0x6f, 0x63, 0x6b, 0x3d, 0x31,
    0x3a, 0x30, 0x3a, 0x30, 0x20, 0x61, 0x6e, 0x61, 0x6c, 0x79, 0x73, 0x65, 0x3d, 0x30, 0x78, 0x33,
    0x3a, 0x30, 0x78, 0x31, 0x31, 0x33, 0x20, 0x6d, 0x65, 0x3d, 0x68, 0x65, 0x78, 0x20, 0x73, 0x75,
    0x62, 0x6d, 0x65, 0x3d, 0x37, 0x20, 0x70, 0x73, 0x79, 0x3d, 0x31, 0x20, 0x70, 0x73, 0x79, 0x5f,
    0x72, 0x64, 0x3d, 0x31, 0x2e, 0x30, 0x30, 0x3a, 0x30, 0x2e, 0x30, 0x30, 0x20, 0x6d, 0x69, 0x78,
    0x65, 0x64, 0x5f, 0x72, 0x65, 0x66, 0x3d, 0x31, 0x20, 0x6d, 0x65, 0x5f, 0x72, 0x61, 0x6e, 0x67,
    0x65, 0x3d, 0x31, 0x36, 0x20, 0x63, 0x68, 0x72, 0x6f, 0x6d, 0x61, 0x5f, 0x6d, 0x65, 0x3d, 0x31,
    0x20, 0x74, 0x72, 0x65, 0x6c, 0x6c, 0x69, 0x73, 0x3d, 0x31, 0x20, 0x38, 0x78, 0x38, 0x64, 0x63,
    0x74, 0x3d, 0x31, 0x20, 0x63, 0x71, 0x6d, 0x3d, 0x30, 0x20, 0x64, 0x65, 0x61, 0x64, 0x7a, 0x6f,
    0x6e, 0x65, 0x3d, 0x32, 0x31, 0x2c, 0x31, 0x31, 0x20, 0x66, 0x61, 0x73, 0x74, 0x5f, 0x70, 0x73,
    0x6b, 0x69, 0x70, 0x3d, 0x31, 0x20, 0x63, 0x68, 0x72, 0x6f, 0x6d, 0x61, 0x5f, 0x71, 0x70, 0x5f,
    0x6f, 0x66, 0x66, 0x73, 0x65, 0x74, 0x3d, 0x2d, 0x32, 0x20, 0x74, 0x68, 0x72, 0x65, 0x61, 0x64,
    0x73, 0x3d, 0x31, 0x20, 0x6c, 0x6f, 0x6f, 0x6b, 0x61, 0x68, 0x65, 0x61, 0x64, 0x5f, 0x74, 0x68,
    0x72, 0x65, 0x61, 0x64, 0x73, 0x3d, 0x31, 0x20, 0x73, 0x6c, 0x69, 0x63, 0x65, 0x64, 0x5f, 0x74,
    0x68, 0x72, 0x65, 0x61, 0x64, 0x73, 0x3d, 0x30, 0x20, 0x6e, 0x72, 0x3d, 0x30, 0x20, 0x64, 0x65,
    0x63, 0x69, 0x6d, 0x61, 0x74, 0x65, 0x3d, 0x31, 0x20, 0x69, 0x6e, 0x74, 0x65, 0x72, 0x6c, 0x61,
    0x63, 0x65, 0x64, 0x3d, 0x30, 0x20, 0x62, 0x6c, 0x75, 0x72, 0x61, 0x79, 0x5f, 0x63, 0x6f, 0x6d,
    0x70, 0x61, 0x74, 0x3d, 0x30, 0x20, 0x63, 0x6f, 0x6e, 0x73, 0x74, 0x72, 0x61, 0x69, 0x6e, 0x65,
    0x64, 0x5f, 0x69, 0x6e, 0x74, 0x72, 0x61, 0x3d, 0x30, 0x20, 0x62, 0x66, 0x72, 0x61, 0x6d, 0x65,
    0x73, 0x3d, 0x33, 0x20, 0x62, 0x5f, 0x70, 0x79, 0x72, 0x61, 0x6d, 0x69, 0x64, 0x3d, 0x32, 0x20,
    0x62, 0x5f, 0x61, 0x64, 0x61, 0x70, 0x74, 0x3d, 0x31, 0x20, 0x62, 0x5f, 0x62, 0x69, 0x61, 0x73,
    0x3d, 0x30, 0x20, 0x64, 0x69, 0x72, 0x65, 0x63, 0x74, 0x3d, 0x31, 0x20, 0x77, 0x65, 0x69, 0x67,
    0x68, 0x74, 0x62, 0x3d, 0x31, 0x20, 0x6f, 0x70, 0x65, 0x6e, 0x5f, 0x67, 0x6f, 0x70, 0x3d, 0x30,
    0x20, 0x77, 0x65, 0x69, 0x67, 0x68, 0x74, 0x70, 0x3d, 0x32, 0x20, 0x6b, 0x65, 0x79, 0x69, 0x6e,
    0x74, 0x3d, 0x32, 0x35, 0x30, 0x20, 0x6b, 0x65, 0x79, 0x69, 0x6e, 0x74, 0x5f, 0x6d, 0x69, 0x6e,
    0x3d, 0x31, 0x20, 0x73, 0x63, 0x65, 0x6e, 0x65, 0x63, 0x75, 0x74, 0x3d, 0x34, 0x30, 0x20, 0x69,
    0x6e, 0x74, 0x72, 0x61, 0x5f, 0x72, 0x65, 0x66, 0x72, 0x65, 0x73, 0x68, 0x3d, 0x30, 0x20, 0x72,
    0x63, 0x5f, 0x6c, 0x6f, 0x6f, 0x6b, 0x61, 0x68, 0x65, 0x61, 0x64, 0x3d, 0x34, 0x30, 0x20, 0x72,
    0x63, 0x3d, 0x63, 0x72, 0x66, 0x20, 0x6d, 0x62, 0x74, 0x72, 0x65, 0x65, 0x3d, 0x31, 0x20, 0x63,
    0x72, 0x66, 0x3d, 0x32, 0x33, 0x2e, 0x30, 0x20, 0x71, 0x63, 0x6f, 0x6d, 0x70, 0x3d, 0x30, 0x2e,
    0x36, 0x30, 0x20, 0x71, 0x70, 0x6d, 0x69, 0x6e, 0x3d, 0x30, 0x20, 0x71, 0x70, 0x6d, 0x61, 0x78,
    0x3d, 0x36, 0x39, 0x20, 0x71, 0x70, 0x73, 0x74, 0x65, 0x70, 0x3d, 0x34, 0x20, 0x69, 0x70, 0x5f,
    0x72, 0x61, 0x74, 0x69, 0x6f, 0x3d, 0x31, 0x2e, 0x34, 0x30, 0x20, 0x61, 0x71, 0x3d, 0x31, 0x3a,
    0x31, 0x2e, 0x30, 0x30, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x65, 0x88, 0x84, 0x00, 0x15, 0xff,
    0xfe, 0xf7, 0xc9, 0xef, 0xc0, 0xa6, 0xeb, 0xdb, 0xdf, 0x81,
];

/// Tiny valid bytes for a referenced asset's extension. CI stubs only need
/// browser-decodable bytes at the same path as the verified public object.
fn placeholder_bytes_for(rel: &str) -> anyhow::Result<Vec<u8>> {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => {
            let rgb = [0xee, 0xee, 0xee];
            let mut bytes = Vec::new();
            JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY)
                .write_image(&rgb, 1, 1, ExtendedColorType::Rgb8)
                .context("encode jpeg placeholder")?;
            Ok(bytes)
        }
        "png" => Ok(STUB_PNG.to_vec()),
        "svg" => Ok(br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#.to_vec()),
        "webp" => {
            let encoded = webp::Encoder::from_rgb(&[0xee, 0xee, 0xee], 1, 1).encode(WEBP_QUALITY);
            Ok(encoded.to_vec())
        }
        "avif" => {
            let rgb = [0xee, 0xee, 0xee];
            let avif = ravif::Encoder::new()
                .with_quality(AVIF_QUALITY)
                .with_speed(AVIF_SPEED)
                .encode_rgb(ravif::Img::new(rgb.as_rgb(), 1, 1))
                .context("encode avif placeholder")?;
            Ok(avif.avif_file)
        }
        "woff2" => Ok(STUB_WOFF2.to_vec()),
        // A slide can reference a clip, and the deploy lane stubs every
        // content reference before verifying it. Without this arm a deck
        // carrying a video fails `stub-referenced` outright.
        "mp4" => Ok(STUB_MP4.to_vec()),
        _ => anyhow::bail!("unsupported asset extension for `{rel}`"),
    }
}

/// Write `bytes` to `dest`, creating the folders above it first.
fn write_file(dest: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create `{}`", parent.display()))?;
    }
    std::fs::write(dest, bytes).with_context(|| format!("write `{}`", dest.display()))
}

/// Write placeholder bytes for every asset [`published_asset_refs`] verifies
/// into `out`. The public-origin verifier owns publication correctness; this
/// only materializes local bytes for an ephemeral KIND image. Neither the
/// photos nor the WOFF2 bytes are in the tree — both are gitignored and
/// excluded from a normal image build — so both are stubbed here and
/// un-ignored by the deploy workflow before the bake, which is what lets the
/// KIND origin serve every verified key.
fn stub_referenced_content(content_dir: &Path, out: &Path) -> u8 {
    let refs = match published_asset_refs(content_dir) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("navigator: assets stub-referenced: {e:#}");
            return 2;
        }
    };

    let mut written = 0usize;
    let mut errored = Vec::new();
    for rel in &refs {
        match (
            destination_for_ref(out, rel),
            placeholder_bytes_for(rel).with_context(|| format!("build placeholder for `{rel}`")),
        ) {
            (Ok(dest), Ok(bytes)) => match write_file(&dest, &bytes) {
                Ok(()) => written += 1,
                Err(e) => errored.push(format!("{rel}: {e:#}")),
            },
            (Err(e), _) | (_, Err(e)) => errored.push(format!("{rel}: {e:#}")),
        }
    }

    if errored.is_empty() {
        println!(
            "navigator: assets stub-referenced: wrote {written} placeholder asset(s) into {}",
            out.display()
        );
        0
    } else {
        eprintln!(
            "navigator: assets stub-referenced: {} public asset(s) could not be stubbed:",
            errored.len()
        );
        for line in errored {
            eprintln!("  ? {line}");
        }
        2
    }
}

/// Entry point for `hudson ops assets stub-referenced`.
pub fn run_stub_referenced(content_dir: &Path, out: &Path) -> ExitCode {
    ExitCode::from(stub_referenced_content(content_dir, out))
}

/// The content type for an asset under `server/public/img/`, keyed off its
/// extension. The three formats `hudson ops assets build` emits (AVIF/WebP/JPEG)
/// plus `png` for hand-authored blog/illustration heroes are carried;
/// anything else under `dir` (a stray `.DS_Store`, an editor temp file)
/// is skipped rather than pushed with a wrong type.
fn content_type_for(ext: &str) -> Option<&'static str> {
    match ext {
        "avif" => Some("image/avif"),
        "webp" => Some("image/webp"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        // Not a `build` re-encode variant — `png` carries hand-authored
        // blog/illustration assets dropped straight under
        // `server/public/img/<slug>/` (e.g. a painted hero), where JPEG's
        // ringing on sharp edges would show. `upload`/`pull` carry the
        // bytes through untouched.
        "png" => Some("image/png"),
        // Video for a slide or a post, dropped under the same prefix and
        // carried through untouched — nothing here transcodes. A markdown
        // `![caption](img/<slug>/clip.mp4)` renders as `<video>`. MP4 is the
        // only accepted format, matching `views::markdown::VIDEO_EXTENSIONS`;
        // `every_renderable_video_extension_is_uploadable` fails the build if
        // the two ever diverge, because an extension the renderer accepts but
        // this does not uploads as nothing and 404s in every deployment.
        "mp4" => Some("video/mp4"),
        _ => None,
    }
}

/// Walk `dir` and `put_cached` every recognized image variant under the
/// key `img/<path-relative-to-dir>` (e.g. `img/lake-tahoe/lake-tahoe-400w.avif`).
/// Decoupled from backend construction so tests drive it against the
/// `Fs` backend. Returns the count of objects uploaded.
async fn upload(storage: &dyn StorageService, dir: &Path) -> anyhow::Result<usize> {
    anyhow::ensure!(
        dir.is_dir(),
        "asset directory `{}` does not exist — run `hudson ops assets build` first",
        dir.display()
    );
    let mut uploaded = 0usize;
    for entry in walkdir::WalkDir::new(dir).follow_links(false) {
        let entry = entry.with_context(|| format!("walk `{}`", dir.display()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let Some(content_type) = content_type_for(&ext) else {
            continue;
        };
        let rel = path
            .strip_prefix(dir)
            .with_context(|| format!("`{}` not under `{}`", path.display(), dir.display()))?;
        // Keys always use `/`; build from components rather than the
        // platform's path spelling.
        let rel_key = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let key = format!("img/{rel_key}");
        let bytes = std::fs::read(path).with_context(|| format!("read `{}`", path.display()))?;
        storage
            .put_cached(&key, &bytes, content_type, ASSET_CACHE_CONTROL)
            .await
            .with_context(|| format!("upload `{key}`"))?;
        println!("  → {key} ({content_type}, {} bytes)", bytes.len());
        uploaded += 1;
    }
    // A publish that published nothing is a failure, not a success. The tree
    // is gitignored, so a fresh checkout has an empty (or image-free) one, and
    // reporting `uploaded 0 variant(s)` with exit 0 reads to an operator as
    // "the photos are live" while the bucket stays empty.
    anyhow::ensure!(
        uploaded > 0,
        "no image variants under `{}` — run `hudson ops assets build` first",
        dir.display()
    );
    Ok(uploaded)
}

/// Upload precisely `family`'s licensed faces. Refusing a partial directory
/// prevents a deploy that claims Bold support while serving a synthetic
/// browser-generated weight instead.
async fn upload_font_family(
    storage: &dyn StorageService,
    dir: &Path,
    family: &FontFamily,
) -> anyhow::Result<usize> {
    anyhow::ensure!(
        dir.is_dir(),
        "{} font directory `{}` does not exist",
        family.label,
        dir.display()
    );
    for file in family.files() {
        let path = dir.join(&file);
        anyhow::ensure!(
            path.is_file(),
            "required {} font `{}` is missing",
            family.label,
            path.display()
        );
    }
    let prefix = family.prefix();
    let mut uploaded = 0;
    for file in family.files() {
        let path = dir.join(&file);
        let bytes = std::fs::read(&path).with_context(|| format!("read `{}`", path.display()))?;
        let key = format!("{prefix}/{file}");
        storage
            .put_cached(&key, &bytes, "font/woff2", ASSET_CACHE_CONTROL)
            .await
            .with_context(|| format!("upload `{key}`"))?;
        println!("  → {key} (font/woff2, {} bytes)", bytes.len());
        uploaded += 1;
    }
    Ok(uploaded)
}

/// Package every `.otf` face in `dir` into one deflate-compressed ZIP.
///
/// Entries are sorted by filename and stamped with a fixed timestamp so the
/// archive is byte-stable across runs and hosts — a re-run only re-uploads
/// when the fonts themselves change. Directory-name components are stripped so
/// the archive is flat (`GORPSerif-Bold.otf`, not `GORP Serif/…`). Returns the
/// face count. A directory missing any expected face (see [`GORP_OTF_FILES`])
/// is refused, so a re-run cannot overwrite the canonical bundle with a
/// partial family a firm worker would download expecting every weight.
fn build_gorp_otf_zip(dir: &Path) -> anyhow::Result<(Vec<u8>, usize)> {
    use std::io::Write as _;

    anyhow::ensure!(
        dir.is_dir(),
        "OTF font directory `{}` does not exist",
        dir.display()
    );
    // Propagate a per-entry read error rather than dropping it: silently
    // skipping an unreadable entry could package a partial family and
    // overwrite the canonical bundle with fewer faces than the delivery.
    let mut faces: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("read `{}`", dir.display()))? {
        let entry = entry.with_context(|| format!("read an entry in `{}`", dir.display()))?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("otf"))
        {
            faces.push(path);
        }
    }
    faces.sort();
    // Reject a partial delivery: the family ships a fixed set of faces, so a
    // directory missing any expected one would otherwise overwrite the
    // canonical bundle with fewer faces than the family. This also covers the
    // degenerate empty directory.
    for file in GORP_OTF_FILES {
        anyhow::ensure!(
            dir.join(file).is_file(),
            "required GORP OTF face `{}` is missing",
            dir.join(file).display()
        );
    }

    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        // A fixed 1980-01-01 timestamp (the ZIP epoch) keeps the archive
        // deterministic — the face bytes, not the packaging run, decide it.
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .last_modified_time(zip::DateTime::default());
        for path in &faces {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .with_context(|| format!("non-UTF-8 font name `{}`", path.display()))?;
            let bytes =
                std::fs::read(path).with_context(|| format!("read `{}`", path.display()))?;
            zip.start_file(name, opts)
                .with_context(|| format!("zip entry `{name}`"))?;
            zip.write_all(&bytes)
                .with_context(|| format!("write `{name}`"))?;
        }
        zip.finish().context("finish ZIP")?;
    }
    Ok((cursor.into_inner(), faces.len()))
}

/// Build the GORP Serif desktop ZIP from `dir` and upload it to the private
/// documents bucket. Decoupled from backend construction so tests drive it
/// against the `Fs` backend. Returns the number of faces packaged. A plain
/// `put` (no `Cache-Control`) is deliberate: the object is private and only
/// ever streamed through the gated route, so no shared cache should hold it.
async fn upload_gorp_otf_zip(storage: &dyn StorageService, dir: &Path) -> anyhow::Result<usize> {
    let (zip_bytes, faces) = build_gorp_otf_zip(dir)?;
    storage
        .put(GORP_OTF_ZIP_KEY, &zip_bytes, "application/zip")
        .await
        .with_context(|| format!("upload `{GORP_OTF_ZIP_KEY}`"))?;
    println!(
        "  → {GORP_OTF_ZIP_KEY} (application/zip, {} bytes)",
        zip_bytes.len()
    );
    Ok(faces)
}

/// List the bucket's `img/` prefix and write each built variant to
/// `out/<key-without-"img/">` — the inverse of [`upload`]'s keying, so a
/// pulled tree is byte-identical to what `build` would produce. Skips
/// any object that isn't one of the three built formats (defensive: the
/// bucket's `img/` lane only ever holds variants). Decoupled from
/// backend construction so tests drive it against the `Fs` backend.
/// Returns the count of variants written.
async fn download(storage: &dyn StorageService, out: &Path) -> anyhow::Result<usize> {
    let listings = storage
        .list("img/")
        .await
        .context("list the bucket's `img/` prefix")?;
    let mut listed_under_img = 0usize;
    let mut pulled = 0usize;
    for listing in listings {
        let key = listing.key;
        let Some(rel) = key.strip_prefix("img/").filter(|r| !r.is_empty()) else {
            continue;
        };
        listed_under_img += 1;
        let ext = Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if content_type_for(&ext).is_none() {
            continue;
        }
        // Rebuild the destination from `/`-separated key segments,
        // refusing empty/`.`/`..` so a malformed key can't escape `out`.
        let mut dest = out.to_path_buf();
        for seg in rel.split('/') {
            anyhow::ensure!(
                !seg.is_empty() && seg != "." && seg != "..",
                "refusing unsafe object key `{key}`"
            );
            dest.push(seg);
        }
        let obj = storage
            .get(&key)
            .await
            .with_context(|| format!("download `{key}`"))?;
        write_file(&dest, &obj.bytes)?;
        println!("  ← {key} → {} ({} bytes)", dest.display(), obj.bytes.len());
        pulled += 1;
    }
    anyhow::ensure!(
        pulled > 0,
        "{}",
        if listed_under_img == 0 {
            "no objects under `img/` in the bucket — populate it first with \
             `hudson ops assets build` + `hudson ops assets upload`"
        } else {
            "objects exist under `img/`, but none are supported image variants \
             (.avif, .webp, .jpg, .jpeg, .png)"
        }
    );
    Ok(pulled)
}

#[cfg(test)]
mod tests {
    use super::{
        applicable_asset_refs, asset_exists, brand_media_keys, build_gorp_otf_zip,
        bundled_slide_asset_keys, content_image_refs, content_type_for, destination_for_ref,
        download, embedded_asset_refs, fetch_asset, fetch_referenced_content, fetch_report_exit,
        font_family_refs, gallery_variant_keys, join_public_url, orphan_keys, orphan_report,
        parse_image_refs, placeholder_bytes_for, published_asset_refs, reachable_image_keys,
        report_exit, resolve_public_origin, run_build, run_fetch_referenced, run_orphans, run_pull,
        run_upload, run_upload_desktop_fonts, run_upload_fonts, select, stub_referenced_content,
        upload, upload_desktop_fonts_to, upload_font_family, upload_fonts_to, upload_gorp_otf_zip,
        upload_to, verify_content, verify_public_asset_origin, verify_public_asset_origin_embedded,
        verify_refs, verify_refs_with_retry, verify_required_public_assets,
        verify_required_public_assets_bucket, verify_storage_refs, AssetProbe, FetchReport,
        VerifyReport, ASSET_CACHE_CONTROL, BUCKET_FONT_FAMILIES, GORP_OTF_ZIP_KEY, GORP_SERIF,
    };
    use cloud::{FsStorage, ObjectListing, StorageError, StorageService, StoredObject};
    use std::collections::BTreeSet;
    use std::fs;
    use std::process::ExitCode;
    use std::time::Duration;
    use tempfile::TempDir;
    use views::assets::{GALLERY, WIDTHS};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// One manifest photo encodes every width as AVIF, WebP, and JPEG.
    #[test]
    fn one_gallery_photo_encodes_every_width_and_an_unknown_slug_is_refused() {
        use image::codecs::jpeg::JpegEncoder;
        use image::{ExtendedColorType, ImageEncoder};

        let src = tempfile::tempdir().expect("source");
        let rgb = image::RgbImage::from_pixel(8, 8, image::Rgb([12, 34, 56]));
        let source = src.path().join(GALLERY[0].source);
        let file = fs::File::create(&source).expect("source file");
        JpegEncoder::new_with_quality(file, 80)
            .write_image(rgb.as_raw(), 8, 8, ExtendedColorType::Rgb8)
            .expect("encode source");
        let out = tempfile::tempdir().expect("output");
        let code = run_build(src.path(), out.path(), &[GALLERY[0].slug.to_string()]);
        assert_eq!(code, ExitCode::SUCCESS);
        let dir = out.path().join("img").join(GALLERY[0].slug);
        for width in WIDTHS {
            for ext in ["avif", "webp", "jpg"] {
                let variant = dir.join(format!("{}-{width}w.{ext}", GALLERY[0].slug));
                assert!(variant.is_file(), "{}", variant.display());
            }
        }
        let missing = run_build(src.path(), out.path(), &["not-a-gallery-slug".into()]);
        assert_eq!(missing, ExitCode::from(2));
    }

    struct ListingOnlyStorage {
        keys: Vec<String>,
    }

    #[async_trait::async_trait]
    impl StorageService for ListingOnlyStorage {
        async fn put(
            &self,
            _key: &str,
            _bytes: &[u8],
            _content_type: &str,
        ) -> Result<(), StorageError> {
            Err(StorageError::Unsupported("ListingOnlyStorage put"))
        }

        async fn get(&self, key: &str) -> Result<StoredObject, StorageError> {
            Ok(StoredObject {
                modified: None,
                key: key.to_string(),
                bytes: b"bytes".to_vec(),
                content_type: "image/avif".to_string(),
            })
        }

        async fn delete(&self, _key: &str) -> Result<(), StorageError> {
            Err(StorageError::Unsupported("ListingOnlyStorage delete"))
        }

        async fn list(&self, prefix: &str) -> Result<Vec<ObjectListing>, StorageError> {
            Ok(self
                .keys
                .iter()
                .filter(|key| key.starts_with(prefix))
                .map(|key| ObjectListing {
                    key: key.clone(),
                    size_bytes: 1,
                })
                .collect())
        }

        async fn signed_url(
            &self,
            _key: &str,
            _expires_in: Duration,
        ) -> Result<String, StorageError> {
            Err(StorageError::Unsupported(
                "ListingOnlyStorage has no signed URL",
            ))
        }
    }

    #[test]
    fn parse_image_refs_extracts_img_targets_and_ignores_other_links() {
        let md = "\
![Ferris](img/going-all-in-on-rust/ferris-rust-logo-nlf-20260705.png)\n\
Some prose with a [doc link](/docs/assets) and an external \
[site](https://example.com/img/not-an-asset.png).\n\
![Tahoe](img/lake-tahoe/lake-tahoe-800w.avif \"a title\")\n\
Inline raw-HTML tile: <div>![Team](img/thanks-apple/team-lunch.jpg)</div>\n";
        let refs = parse_image_refs(md);
        assert_eq!(
            refs,
            vec![
                "img/going-all-in-on-rust/ferris-rust-logo-nlf-20260705.png".to_string(),
                // The `"a title"` suffix is dropped at the space.
                "img/lake-tahoe/lake-tahoe-800w.avif".to_string(),
                "img/thanks-apple/team-lunch.jpg".to_string(),
            ],
            "only `](img/…)` targets are keys; site links and doc links are not"
        );
    }

    #[test]
    fn content_image_refs_walks_the_tree_dedupes_and_sorts() {
        let dir = TempDir::new().unwrap();
        let blog = dir.path().join("blog");
        fs::create_dir_all(&blog).unwrap();
        // Two posts, one image repeated across them plus a unique one, a
        // video written with the same image syntax (the extractor is
        // extension-agnostic — it must discover the mp4 lane too), and a
        // non-markdown file that must be ignored.
        fs::write(
            blog.join("a.md"),
            "![hero](img/slug-a/hero.png)\n![clip](img/slug-a/demo.mp4)\n![shared](img/common/logo.png)\n",
        )
        .unwrap();
        fs::write(
            blog.join("b.md"),
            "![shared](img/common/logo.png)\ntext ![two](img/slug-b/two.jpg)\n",
        )
        .unwrap();
        fs::write(blog.join("notes.txt"), "![nope](img/ignored/x.png)").unwrap();

        let refs = content_image_refs(dir.path()).unwrap();
        assert_eq!(
            refs.into_iter().collect::<Vec<_>>(),
            vec![
                "img/common/logo.png".to_string(),
                "img/slug-a/demo.mp4".to_string(),
                "img/slug-a/hero.png".to_string(),
                "img/slug-b/two.jpg".to_string(),
            ],
            "deduped across files, sorted, images and video, and only from `.md`"
        );
    }

    #[test]
    fn content_image_refs_errors_when_the_dir_is_missing() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("no-such-content");
        let err = content_image_refs(&missing).unwrap_err();
        assert!(err.to_string().contains("does not exist"));
    }

    #[test]
    fn the_site_content_root_also_counts_the_seeded_posts_images() {
        // Posts live in the store's seeds, not under `server/content/blog`, so
        // their images are named by no Markdown file in the tree. The publish
        // gate must still know them, or a Post could ship with a 404 photo.
        let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../server/content");
        let refs = content_image_refs(&content).unwrap();
        assert!(
            refs.contains("img/thanks-apple/collage-6.jpg"),
            "a seeded Post's image must be discovered, got: {refs:?}"
        );
        let scratch = TempDir::new().unwrap();
        assert!(
            content_image_refs(scratch.path()).unwrap().is_empty(),
            "a scratch content directory does not inherit the site's seeded Posts"
        );
    }

    #[test]
    fn content_image_refs_reads_the_real_content_tree() {
        // Guards that the extractor stays wired to the actual repo layout:
        // the workspace `server/content` tree is the single source of truth
        // for which media the deployments must publish, so it must yield
        // every published medium `verify` is meant to gate. If the loaders'
        // image syntax ever changes, this fails instead of verify silently
        // checking nothing.
        let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../server/content");
        let refs = content_image_refs(&content).unwrap();
        assert!(
            refs.contains("img/going-all-in-on-rust/ferris-training-hero.png"),
            "the Rust post hero must be discovered, got: {refs:?}"
        );
        // The Rust in Peace slide media the publish gate must know to check:
        // the deck's cover image and the Las Vegas Ruby Group logo, each a
        // slide image on the bucket lane. Pinning them here means a deck can
        // never again reference media the reference set — and so the publish
        // gate — does not know to check for. (The mp4 placeholder clip was
        // retired with the Delete Your Data talk; the extractor's
        // extension-agnostic discovery — videos included — is pinned by
        // `content_image_refs_walks_the_tree_dedupes_and_sorts`.)
        assert!(
            refs.contains("img/rust-in-peace/cover.png"),
            "the Rust in Peace cover image must be discovered, got: {refs:?}"
        );
        assert!(
            refs.contains("img/lvrug/lvrug.png"),
            "the Rust in Peace slide image must be discovered, got: {refs:?}"
        );
        assert!(
            refs.iter().all(|r| r.starts_with("img/")),
            "every discovered reference is an `img/` key, got: {refs:?}"
        );
    }

    const EXPECTED_WORKSHOP_ASSETS: &[&str] = &[
        "img/guieb-shook/manhattan-1.jpg",
        "img/guieb-shook/portraits/nick-shook-square.jpg",
        "img/guieb-shook/portraits/waleed-amer-square.jpg",
        "img/agentic-lawyering/bigfoot-deadlines.jpg",
        "img/agentic-lawyering/estate-of-bigfoot.jpg",
        "img/agentic-lawyering/forgejo-bump-pr.jpg",
        "img/agentic-lawyering/forgejo-sample-estate.jpg",
        "img/agentic-lawyering/inbox-email.jpg",
        "img/agentic-lawyering/inbox-list.jpg",
        "img/agentic-lawyering/littlefoot-grieving-father.png",
        "img/agentic-lawyering/navigator-project-center.png",
        "img/delete-your-data/01-original.png",
        "img/delete-your-data/02-signup.png",
        "img/delete-your-data/03-business.png",
        "img/delete-your-data/04-registry.png",
        "img/delete-your-data/05-channels.png",
        "img/delete-your-data/06-meta.png",
        "img/delete-your-data/07-fabric.png",
        "img/delete-your-data/08-vertex.png",
        "img/delete-your-data/09-cases.png",
        "img/delete-your-data/10-trust.png",
        "img/delete-your-data/11-limits.png",
        "img/delete-your-data/12-successor.png",
        "img/delete-your-data/13-instructions.png",
        "img/delete-your-data/14-preserve.png",
        "img/delete-your-data/15-oregon.png",
        "img/delete-your-data/16-california.png",
        "img/delete-your-data/17-washington.png",
        "img/delete-your-data/18-boundaries.png",
        "img/delete-your-data/19-hygiene.png",
        "img/delete-your-data/20-choice.png",
        "img/delete-your-data/teaching-agents-ghibli.png",
        "img/delete-your-data/kubernetes-job.png",
        "img/delete-your-data/art-01.png",
        "img/delete-your-data/art-02.png",
        "img/delete-your-data/art-03.png",
        "img/delete-your-data/art-04.png",
        "img/delete-your-data/art-05.png",
        "img/delete-your-data/art-06.png",
        "img/delete-your-data/art-07.png",
        "img/delete-your-data/art-08.png",
        "img/delete-your-data/art-09.png",
        "img/delete-your-data/art-10.png",
        "img/delete-your-data/art-11.png",
        "img/delete-your-data/art-12.png",
        "img/delete-your-data/art-13.png",
        "img/delete-your-data/art-14.png",
        "img/delete-your-data/art-15.png",
        "img/delete-your-data/art-16.png",
        "img/delete-your-data/art-17.png",
        "img/delete-your-data/art-18.png",
        "img/delete-your-data/art-19.png",
        "img/delete-your-data/art-20.png",
        "img/delete-your-data/art-21.png",
        "img/delete-your-data/art-22.png",
        "img/delete-your-data/art-23.png",
        "img/delete-your-data/art-24.png",
        "img/delete-your-data/art-25.png",
        "img/delete-your-data/art-26.png",
        "img/delete-your-data/art-27.png",
        "img/delete-your-data/art-28.png",
        "img/delete-your-data/art-29.png",
        "img/delete-your-data/art-30.png",
        "img/delete-your-data/art-31.png",
        "img/delete-your-data/art-32.png",
        "img/delete-your-data/art-33.png",
        "img/delete-your-data/software-factory-ghibli.png",
        "img/delete-your-data/unclaimed-property-ghibli.png",
        "img/rust-in-peace/cover.png",
        "img/lvrug/lvrug.png",
        "img/rust-in-peace/apple-teaching.jpg",
        "img/rust-in-peace/apple-team.jpg",
        "img/rust-in-peace/clippy-for-law.png",
        "img/rust-in-peace/cloud-gcp.png",
        "img/rust-in-peace/cloud-iceberg-backups.png",
        "img/rust-in-peace/cloud-saas.png",
        "img/rust-in-peace/continuous-feedback.png",
        "img/rust-in-peace/data-documents.png",
        "img/rust-in-peace/data-people.png",
        "img/rust-in-peace/data-project.png",
        "img/rust-in-peace/devx-agent-skills.png",
        "img/rust-in-peace/devx-glossary-ontology.png",
        "img/rust-in-peace/devx-monorepo.png",
        "img/rust-in-peace/devx-one-flow-worktree-pr.png",
        "img/rust-in-peace/everyone-loves-vibing.png",
        "img/rust-in-peace/ferris-access-to-justice.png",
        "img/rust-in-peace/ferris-gke-autopilot.png",
        "img/rust-in-peace/ferris-green-wood-farewell.png",
        "img/rust-in-peace/ferris-races-the-hare.png",
        "img/rust-in-peace/ferris-shared-governance.png",
        "img/rust-in-peace/ferris-signs-rust-document.png",
        "img/rust-in-peace/ferris-three-way-pointing.png",
        "img/rust-in-peace/ferris-web-cli-mcp.png",
        "img/rust-in-peace/intake-customer-conversion.png",
        "img/rust-in-peace/kiwi-rainbow.jpg",
        "img/rust-in-peace/new-york-lawyer-decision.jpg",
        "img/rust-in-peace/project-lifecycle.png",
        "img/rust-in-peace/retainer-agreement-preview.png",
        "img/rust-in-peace/rust-community-meetup.png",
        "img/rust-in-peace/tests-checks-passed.png",
        "img/welcome-to-neon-law/business-support.png",
        "img/welcome-to-neon-law/common-contracts.png",
        "img/welcome-to-neon-law/meeting.png",
        "img/welcome-to-neon-law/navigator.png",
        "img/welcome-to-neon-law/privacy.png",
        "img/welcome-to-neon-law/shared-standards.png",
        "img/welcome-to-neon-law/sound-advice.png",
        "img/welcome-to-neon-law/transparent-billing.png",
    ];

    #[test]
    fn bundled_slide_asset_keys_carry_every_workshop_image_into_ship() {
        let refs = bundled_slide_asset_keys();
        let expected: BTreeSet<String> = EXPECTED_WORKSHOP_ASSETS
            .iter()
            .copied()
            .map(String::from)
            .collect();
        assert_eq!(
            refs, expected,
            "the standalone ship binary must carry the exact workshop media set"
        );
    }

    #[tokio::test]
    async fn storage_verifier_reports_every_missing_bucket_key() {
        let bucket = TempDir::new().unwrap();
        let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
        storage
            .put("img/present.png", b"present", "image/png")
            .await
            .unwrap();
        let refs = ["img/missing.png", "img/present.png"]
            .into_iter()
            .map(String::from)
            .collect();

        let report = verify_storage_refs(&storage, &refs).await;

        assert_eq!(report.checked, 2);
        assert_eq!(report.missing, vec!["img/missing.png".to_string()]);
        assert!(report.unknown.is_empty(), "got: {:?}", report.unknown);
    }

    fn content_checkout() -> (TempDir, std::path::PathBuf) {
        let root = TempDir::new().unwrap();
        let content = root.path().join("server/content");
        fs::create_dir_all(content.join("blog")).unwrap();
        fs::write(content.join("blog/post.md"), "![hero](img/demo/hero.png)\n").unwrap();
        (root, content)
    }

    async fn seed_present_keys(storage: &FsStorage, refs: &BTreeSet<String>, skip: Option<&str>) {
        for key in refs {
            if Some(key.as_str()) == skip {
                continue;
            }
            storage
                .put(key, b"bytes", "application/octet-stream")
                .await
                .unwrap();
        }
    }

    async fn mount_inventory(server: &MockServer, refs: &BTreeSet<String>, missing: Option<&str>) {
        for rel in refs {
            let status = if Some(rel.as_str()) == missing {
                404
            } else {
                200
            };
            Mock::given(method("HEAD"))
                .and(path(format!("/{rel}")))
                .respond_with(ResponseTemplate::new(status))
                .mount(server)
                .await;
        }
    }

    #[test]
    fn preflight_and_post_roll_share_one_applicable_inventory() {
        let deploy_only = TempDir::new().unwrap();
        let embedded = applicable_asset_refs(deploy_only.path()).unwrap();
        assert_eq!(embedded, embedded_asset_refs());
        let slides = bundled_slide_asset_keys();
        assert!(slides.is_subset(&embedded));
        assert!(gallery_variant_keys().is_subset(&embedded));
        assert_eq!(
            gallery_variant_keys().len(),
            GALLERY.len() * WIDTHS.len() * 3
        );
        for key in brand_media_keys() {
            assert!(embedded.contains(key), "missing brand media {key}");
        }
        for (key, _) in views::assets::VESTA_PHOTOS {
            assert!(embedded.contains(key), "missing Vesta photo {key}");
        }
        for family in BUCKET_FONT_FAMILIES {
            for rel in font_family_refs(family) {
                assert!(embedded.contains(&rel), "missing font {rel}");
            }
        }
        assert!(
            !gallery_variant_keys().is_subset(&slides),
            "gallery variants are required assets beyond the workshop slides"
        );

        let (checkout, content) = content_checkout();
        let from_tree = applicable_asset_refs(checkout.path()).unwrap();
        assert_eq!(from_tree, published_asset_refs(&content).unwrap());
        assert!(from_tree.contains("img/demo/hero.png"));
        assert!(gallery_variant_keys().is_subset(&from_tree));
        for key in brand_media_keys() {
            assert!(from_tree.contains(key), "missing brand media {key}");
        }
        for (key, _) in views::assets::VESTA_PHOTOS {
            assert!(from_tree.contains(key), "missing Vesta photo {key}");
        }
        let slide = slides.iter().next().expect("workshop media").clone();
        assert!(embedded.contains(&slide));
        assert!(
            !from_tree.contains(&slide),
            "a content checkout verifies the markdown on disk, not a second copy of it"
        );

        let stray = TempDir::new().unwrap();
        fs::create_dir_all(stray.path().join("server")).unwrap();
        fs::write(stray.path().join("server/content"), b"").unwrap();
        assert_eq!(
            applicable_asset_refs(stray.path()).unwrap(),
            embedded_asset_refs()
        );
    }

    #[tokio::test]
    async fn a_missing_gallery_variant_fails_preflight_and_the_origin_probe() {
        let withheld = gallery_variant_keys()
            .into_iter()
            .next()
            .expect("the manifest publishes variants");
        for root in [TempDir::new().unwrap(), content_checkout().0] {
            let refs = applicable_asset_refs(root.path()).unwrap();
            assert!(refs.contains(&withheld));
            let bucket = TempDir::new().unwrap();
            let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
            seed_present_keys(&storage, &refs, Some(&withheld)).await;
            let error = verify_required_public_assets(&storage, "example-assets", &refs)
                .await
                .expect_err("one unpublished gallery variant blocks the roll")
                .to_string();
            assert!(
                error.contains("1 missing, 0 could not be checked"),
                "{error}"
            );
            assert!(
                error.contains(&format!("missing: gs://example-assets/{withheld}")),
                "{error}"
            );
            assert!(
                error.contains("Publish every required public asset"),
                "{error}"
            );
        }

        let refs = embedded_asset_refs();
        let server = MockServer::start().await;
        mount_inventory(&server, &refs, Some(&withheld)).await;
        let base_url = server.uri();
        let message = std::thread::spawn(move || verify_public_asset_origin_embedded(&base_url))
            .join()
            .expect("asset verification thread")
            .expect_err("a missing gallery variant fails the origin probe")
            .to_string();
        assert!(
            message.contains("1 missing, 0 could not be checked"),
            "{message}"
        );
        assert!(message.contains(&withheld), "{message}");
    }

    #[tokio::test]
    async fn a_missing_font_fails_preflight_and_the_origin_probe() {
        let withheld = font_family_refs(BUCKET_FONT_FAMILIES[0])
            .next()
            .expect("a licensed family publishes a face");
        for root in [TempDir::new().unwrap(), content_checkout().0] {
            let refs = applicable_asset_refs(root.path()).unwrap();
            assert!(refs.contains(&withheld));
            let bucket = TempDir::new().unwrap();
            let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
            seed_present_keys(&storage, &refs, Some(&withheld)).await;
            let error = verify_required_public_assets(&storage, "example-assets", &refs)
                .await
                .expect_err("one unpublished font blocks the roll")
                .to_string();
            assert!(
                error.contains("1 missing, 0 could not be checked"),
                "{error}"
            );
            assert!(
                error.contains(&format!("missing: gs://example-assets/{withheld}")),
                "{error}"
            );
        }

        let refs = embedded_asset_refs();
        let server = MockServer::start().await;
        mount_inventory(&server, &refs, Some(&withheld)).await;
        let base_url = server.uri();
        let message = std::thread::spawn(move || verify_public_asset_origin_embedded(&base_url))
            .join()
            .expect("asset verification thread")
            .expect_err("a missing font fails the origin probe")
            .to_string();
        assert!(message.contains(&withheld), "{message}");
        assert!(
            message.contains("1 missing, 0 could not be checked"),
            "{message}"
        );
    }

    /// The bucket `example-assets` behind an endpoint that refuses every call.
    async fn refusing_bucket() -> (MockServer, cloud::GcsStorage) {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(403).set_body_string("access is denied"))
            .mount(&server)
            .await;
        let storage = cloud::GcsStorage::new_from_config(cloud::GcsStorageConfig {
            bucket: "example-assets".to_owned(),
            endpoint: Some(server.uri()),
        })
        .await
        .unwrap();
        (server, storage)
    }

    #[tokio::test]
    async fn unreadable_storage_fails_the_preflight() {
        let root = TempDir::new().unwrap();
        let refs = applicable_asset_refs(root.path()).unwrap();
        let (_server, storage) = refusing_bucket().await;
        let error = verify_required_public_assets(&storage, "example-assets", &refs)
            .await
            .expect_err("an unreadable bucket is not a published bucket")
            .to_string();
        assert!(
            error.contains(&format!("0 missing, {} could not be checked", refs.len())),
            "{error}"
        );
        assert!(error.contains("403 Forbidden"), "{error}");
        assert!(
            error.contains("Publish every required public asset"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_complete_inventory_passes_preflight_and_the_origin_probe() {
        let deploy_only = TempDir::new().unwrap();
        let embedded = applicable_asset_refs(deploy_only.path()).unwrap();
        let bucket = TempDir::new().unwrap();
        let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
        seed_present_keys(&storage, &embedded, None).await;
        verify_required_public_assets(&storage, "example-assets", &embedded)
            .await
            .expect("a complete deploy-only inventory is shippable");

        let server = MockServer::start().await;
        mount_inventory(&server, &embedded, None).await;
        let base_url = server.uri();
        std::thread::spawn(move || verify_public_asset_origin_embedded(&base_url))
            .join()
            .expect("asset verification thread")
            .expect("a complete embedded origin passes");

        let (checkout, content) = content_checkout();
        let from_tree = applicable_asset_refs(checkout.path()).unwrap();
        let tree_bucket = TempDir::new().unwrap();
        let tree_storage = FsStorage::new(tree_bucket.path().to_path_buf())
            .await
            .unwrap();
        seed_present_keys(&tree_storage, &from_tree, None).await;
        verify_required_public_assets(&tree_storage, "example-assets", &from_tree)
            .await
            .expect("a complete content inventory is shippable");

        let origin = MockServer::start().await;
        mount_inventory(&origin, &from_tree, None).await;
        let origin_url = origin.uri();
        let content_dir = content.clone();
        std::thread::spawn(move || verify_public_asset_origin(&content_dir, &origin_url))
            .join()
            .expect("asset verification thread")
            .expect("a complete content origin passes");
    }

    #[test]
    fn preflight_refuses_a_blank_bucket_before_opening_a_client() {
        let root = TempDir::new().unwrap();
        let error = verify_required_public_assets_bucket(root.path(), "   ")
            .expect_err("a blank coordinate cannot be verified")
            .to_string();
        assert!(error.contains("assets bucket is blank"), "got: {error}");
    }

    /// The bucket-lane commands that reach real GCS all refuse a blank
    /// coordinate before a client is opened, the same guard the ship
    /// preflight above applies. Exit 2 with a named coordinate beats an
    /// opaque ADC failure.
    #[test]
    fn every_bucket_command_reports_a_missing_bucket_without_touching_the_network() {
        let dir = TempDir::new().unwrap();
        assert_eq!(
            run_upload(dir.path(), Some("   ".to_string())),
            ExitCode::from(2)
        );
        assert_eq!(
            run_pull(dir.path(), Some("   ".to_string())),
            ExitCode::from(2)
        );
        assert_eq!(
            run_orphans(dir.path(), Some("   ".to_string())),
            ExitCode::from(2)
        );
    }

    #[test]
    fn placeholder_bytes_for_emits_decodable_bytes_for_every_supported_extension() {
        // The stub only has to be a valid, browser-decodable file of the
        // referenced type so the KIND `/public` mount serves real bytes at
        // the verified key. Assert the container magic for each format the
        // gallery pipeline emits (`assets build`) plus hand-authored PNG.
        let png = placeholder_bytes_for("img/slug/hero.png").unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "png magic");

        // A deck slide can reference a clip, and the deploy lane stubs every
        // content reference before verifying it — without this the whole
        // `stub-referenced` step fails on a deck carrying a video.
        let mp4 = placeholder_bytes_for("img/slug/clip.mp4").unwrap();
        assert_eq!(&mp4[4..8], b"ftyp", "mp4 magic: an ISO base media box");
        assert!(
            mp4.windows(4).any(|w| w == b"moov") && mp4.windows(4).any(|w| w == b"mdat"),
            "the stub must be a real, decodable MP4, not an empty container"
        );

        for jpg_ref in ["img/slug/photo.jpg", "img/slug/photo.jpeg"] {
            let jpg = placeholder_bytes_for(jpg_ref).unwrap();
            assert_eq!(&jpg[..2], &[0xff, 0xd8], "jpeg SOI for {jpg_ref}");
        }

        let webp = placeholder_bytes_for("img/slug/photo.webp").unwrap();
        assert_eq!(&webp[..4], b"RIFF", "webp RIFF header");
        assert_eq!(&webp[8..12], b"WEBP", "webp form type");

        let avif = placeholder_bytes_for("img/slug/photo.avif").unwrap();
        assert_eq!(&avif[4..8], b"ftyp", "avif ftyp box");
        assert_eq!(&avif[8..12], b"avif", "avif major brand");

        // The licensed faces are stubbed on the same seam as the photos, so
        // the KIND image serves a parseable font rather than bytes that only
        // answer a HEAD.
        let woff2 = placeholder_bytes_for("fonts/gorp-serif/GORPSerif-Bold.woff2").unwrap();
        assert_eq!(&woff2[..4], b"wOF2", "woff2 signature");
        // `totalCompressedSize` (offset 20) must describe a non-empty
        // brotli stream — a truncated const would still carry the magic.
        assert!(
            u32::from_be_bytes(woff2[20..24].try_into().unwrap()) > 0,
            "woff2 must carry a compressed table stream"
        );
    }

    #[test]
    fn placeholder_bytes_for_uses_case_insensitive_extensions() {
        // Content can reference `.JPG`/`.PNG`; the match lower-cases first.
        let png = placeholder_bytes_for("img/slug/HERO.PNG").unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let jpg = placeholder_bytes_for("img/slug/PHOTO.JPG").unwrap();
        assert_eq!(&jpg[..2], &[0xff, 0xd8]);
    }

    #[test]
    fn placeholder_bytes_for_rejects_an_unsupported_extension() {
        // A format outside the gallery pipeline (or a missing extension)
        // fails loudly rather than writing a wrong-typed placeholder, so a
        // genuinely new content format is a deliberate CLI change, not a
        // silent mis-served stub.
        let err = placeholder_bytes_for("img/slug/logo.gif").unwrap_err();
        assert!(
            err.to_string().contains("unsupported asset extension"),
            "got: {err}"
        );
        let no_ext = placeholder_bytes_for("img/slug/noext").unwrap_err();
        assert!(no_ext.to_string().contains("unsupported asset extension"));
    }

    #[test]
    fn destination_for_ref_builds_nested_paths_under_the_output_root() {
        let out = TempDir::new().unwrap();
        let dest = destination_for_ref(out.path(), "img/slug/file.png").unwrap();
        assert_eq!(dest, out.path().join("img").join("slug").join("file.png"));
    }

    #[test]
    fn destination_for_ref_refuses_traversal_and_empty_segments() {
        let out = TempDir::new().unwrap();
        for unsafe_ref in ["img/../escape.png", "img/./slug/file.png", "img//file.png"] {
            let err = destination_for_ref(out.path(), unsafe_ref).unwrap_err();
            assert!(
                err.to_string().contains("refusing unsafe asset reference"),
                "{unsafe_ref} must be rejected, got: {err}"
            );
        }
    }

    #[test]
    fn join_public_url_matches_the_asset_seam_for_local_and_cdn_bases() {
        // Local `/public` mount and a production CDN origin both collapse
        // exactly one interior slash — the same join `asset_url` performs.
        assert_eq!(
            join_public_url("/public", "img/going-all-in-on-rust/ferris.png"),
            "/public/img/going-all-in-on-rust/ferris.png"
        );
        assert_eq!(
            join_public_url(
                "https://storage.googleapis.com/proj-assets/",
                "img/lake-tahoe/lake-tahoe-800w.avif"
            ),
            "https://storage.googleapis.com/proj-assets/img/lake-tahoe/lake-tahoe-800w.avif"
        );
    }

    #[test]
    fn explicit_public_origin_supports_local_and_gcp_gates() {
        assert_eq!(
            resolve_public_origin(Some("http://localhost:8080/public".to_string()), "verify")
                .unwrap(),
            "http://localhost:8080/public"
        );
        assert_eq!(
            resolve_public_origin(
                Some("https://storage.googleapis.com/proj-assets".to_string()),
                "verify"
            )
            .unwrap(),
            "https://storage.googleapis.com/proj-assets"
        );
        assert_eq!(
            resolve_public_origin(Some("   ".to_string()), "verify").unwrap_err(),
            2
        );
    }

    /// A probe backed by in-memory sets so `verify_refs` is driven
    /// without a network: a URL in `present` exists, one in `errored`
    /// fails the check, anything else is a definitive miss.
    struct FakeProbe {
        present: BTreeSet<String>,
        errored: BTreeSet<String>,
    }

    #[async_trait::async_trait]
    impl AssetProbe for FakeProbe {
        async fn exists(&self, url: &str) -> anyhow::Result<bool> {
            if self.errored.contains(url) {
                anyhow::bail!("probe boom for {url}");
            }
            Ok(self.present.contains(url))
        }
    }

    #[tokio::test]
    async fn verify_refs_buckets_present_missing_and_unknown_by_joined_url() {
        let refs: BTreeSet<String> = ["img/a/present.png", "img/b/missing.png", "img/c/boom.png"]
            .into_iter()
            .map(String::from)
            .collect();
        // The probe is keyed by the *joined* URL, so a hit here also
        // proves `verify_refs` asked the origin for the right path.
        let probe = FakeProbe {
            present: ["/public/img/a/present.png"]
                .into_iter()
                .map(String::from)
                .collect(),
            errored: ["/public/img/c/boom.png"]
                .into_iter()
                .map(String::from)
                .collect(),
        };
        let report = verify_refs(&probe, "/public", &refs).await;
        assert_eq!(report.checked, 3);
        assert_eq!(report.missing, vec!["img/b/missing.png".to_string()]);
        assert_eq!(report.unknown.len(), 1);
        assert!(
            report.unknown[0].starts_with("img/c/boom.png: "),
            "unknown entry is labelled by its reference, got: {}",
            report.unknown[0]
        );
    }

    /// Errors on the first `failures` probes of each URL, then answers present.
    struct FlakyProbe {
        failures: u32,
        seen: std::sync::Mutex<std::collections::HashMap<String, u32>>,
    }

    #[async_trait::async_trait]
    impl AssetProbe for FlakyProbe {
        async fn exists(&self, url: &str) -> anyhow::Result<bool> {
            let mut seen = self.seen.lock().unwrap();
            let n = seen.entry(url.to_string()).or_default();
            *n += 1;
            if *n <= self.failures {
                anyhow::bail!("unexpected status 502 Bad Gateway for HEAD {url}");
            }
            Ok(true)
        }
    }

    #[tokio::test]
    async fn verify_refs_with_retry_recovers_from_a_transient_502() {
        let refs: BTreeSet<String> = ["img/a.png", "img/b.png"]
            .into_iter()
            .map(String::from)
            .collect();
        let probe = FlakyProbe {
            failures: 2,
            seen: std::sync::Mutex::default(),
        };
        let report =
            verify_refs_with_retry(&probe, "/public", &refs, 4, std::time::Duration::ZERO).await;
        assert!(
            report.missing.is_empty() && report.unknown.is_empty(),
            "{:?}",
            report.unknown
        );
    }

    #[tokio::test]
    async fn verify_refs_with_retry_gives_up_on_a_persistent_502() {
        let refs: BTreeSet<String> = ["img/a.png"].into_iter().map(String::from).collect();
        let probe = FlakyProbe {
            failures: 99,
            seen: std::sync::Mutex::default(),
        };
        let report =
            verify_refs_with_retry(&probe, "/public", &refs, 3, std::time::Duration::ZERO).await;
        assert_eq!(report.unknown.len(), 1);
    }

    #[tokio::test]
    async fn verify_refs_with_retry_never_retries_a_definitive_miss() {
        let refs: BTreeSet<String> = ["img/gone.png"].into_iter().map(String::from).collect();
        let probe = FakeProbe {
            present: BTreeSet::new(),
            errored: BTreeSet::new(),
        };
        let report =
            verify_refs_with_retry(&probe, "/public", &refs, 5, std::time::Duration::ZERO).await;
        assert_eq!(report.missing, vec!["img/gone.png".to_string()]);
    }

    #[test]
    fn report_exit_is_success_only_when_nothing_is_missing_or_unknown() {
        let clean = VerifyReport {
            checked: 3,
            missing: vec![],
            unknown: vec![],
        };
        assert_eq!(report_exit(&clean, "https://cdn.example/assets"), 0);

        let has_missing = VerifyReport {
            checked: 2,
            missing: vec!["img/x/hero.png".to_string()],
            unknown: vec![],
        };
        assert_eq!(report_exit(&has_missing, "https://cdn.example/assets"), 2);

        let has_unknown = VerifyReport {
            checked: 1,
            missing: vec![],
            unknown: vec!["img/y/z.png: transport error".to_string()],
        };
        assert_eq!(report_exit(&has_unknown, "https://cdn.example/assets"), 2);
    }

    #[tokio::test]
    async fn asset_exists_maps_head_get_and_error_statuses() {
        let server = MockServer::start().await;
        // 200 on HEAD → present.
        Mock::given(method("HEAD"))
            .and(path("/img/present.png"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        // 404 on HEAD → definitively missing.
        Mock::given(method("HEAD"))
            .and(path("/img/missing.png"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        // 405 on HEAD, 206 on the ranged GET fallback → present.
        Mock::given(method("HEAD"))
            .and(path("/img/head-405.png"))
            .respond_with(ResponseTemplate::new(405))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/img/head-405.png"))
            .respond_with(ResponseTemplate::new(206))
            .mount(&server)
            .await;
        // 405 on HEAD, 404 on the GET fallback → missing.
        Mock::given(method("HEAD"))
            .and(path("/img/head-405-gone.png"))
            .respond_with(ResponseTemplate::new(405))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/img/head-405-gone.png"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        // 500 on HEAD → not success, not 404 → unknown (Err).
        Mock::given(method("HEAD"))
            .and(path("/img/boom.png"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let base = server.uri();

        assert!(asset_exists(&client, &format!("{base}/img/present.png"))
            .await
            .unwrap());
        assert!(!asset_exists(&client, &format!("{base}/img/missing.png"))
            .await
            .unwrap());
        assert!(asset_exists(&client, &format!("{base}/img/head-405.png"))
            .await
            .unwrap());
        assert!(
            !asset_exists(&client, &format!("{base}/img/head-405-gone.png"))
                .await
                .unwrap()
        );
        assert!(asset_exists(&client, &format!("{base}/img/boom.png"))
            .await
            .is_err());
    }

    /// Write one blog post referencing `img/<rel>` into a fresh content
    /// dir and return it, so `verify_content` has a real tree to walk.
    fn content_dir_referencing(rel: &str) -> TempDir {
        let dir = TempDir::new().unwrap();
        let blog = dir.path().join("blog");
        fs::create_dir_all(&blog).unwrap();
        fs::write(blog.join("post.md"), format!("![hero]({rel})\n")).unwrap();
        dir
    }

    #[tokio::test]
    async fn verify_content_returns_2_when_no_origin_is_configured() {
        // A blank `--base-url` resolves to the no-origin branch without
        // touching the process env.
        let dir = content_dir_referencing("img/demo/hero.png");
        assert_eq!(verify_content(dir.path(), Some("   ".to_string())).await, 2);
    }

    #[tokio::test]
    async fn verify_content_returns_2_when_the_content_dir_is_missing() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("no-such-content");
        assert_eq!(
            verify_content(&missing, Some("https://cdn.example".to_string())).await,
            2
        );
    }

    /// Publish the licensed faces on `server`. `verify_content` probes them on
    /// every run, so any case that expects success must serve them.
    async fn mount_published_fonts(server: &MockServer) {
        for rel in BUCKET_FONT_FAMILIES
            .iter()
            .flat_map(|family| font_family_refs(family))
        {
            Mock::given(method("HEAD"))
                .and(path(format!("/{rel}")))
                .respond_with(ResponseTemplate::new(200))
                .mount(server)
                .await;
        }
    }

    /// Publish every `GALLERY` variant on `server`. Those keys are referenced
    /// from Rust views, so `verify_content` probes them on every run and any
    /// case expecting success must serve them too.
    async fn mount_published_gallery(server: &MockServer) {
        for rel in gallery_variant_keys() {
            Mock::given(method("HEAD"))
                .and(path(format!("/{rel}")))
                .respond_with(ResponseTemplate::new(200))
                .mount(server)
                .await;
        }
        for key in brand_media_keys() {
            Mock::given(method("HEAD"))
                .and(path(format!("/{key}")))
                .respond_with(ResponseTemplate::new(200))
                .mount(server)
                .await;
        }
    }

    #[tokio::test]
    async fn verify_content_probes_the_fonts_even_when_the_tree_has_no_images() {
        let server = MockServer::start().await;
        mount_published_fonts(&server).await;
        mount_published_gallery(&server).await;
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("blog")).unwrap();
        assert_eq!(verify_content(dir.path(), Some(server.uri())).await, 0);
    }

    #[tokio::test]
    async fn verify_content_fails_when_a_gallery_photo_is_not_published() {
        // The other half of the production bug: the origin serves the licensed
        // faces and every markdown hero, but the manifest photos were never
        // uploaded. They are referenced from Rust `<picture>` elements, never
        // from markdown, so a content-tree sweep alone reports success while
        // every gallery tile on the site is a broken image.
        let server = MockServer::start().await;
        mount_published_fonts(&server).await;
        Mock::given(method("HEAD"))
            .and(path("/img/demo/hero.png"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let mut keys = gallery_variant_keys().into_iter();
        let withheld = keys.next().expect("the manifest publishes variants");
        for rel in keys {
            Mock::given(method("HEAD"))
                .and(path(format!("/{rel}")))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
        }
        Mock::given(method("HEAD"))
            .and(path(format!("/{withheld}")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let dir = content_dir_referencing("img/demo/hero.png");
        assert_eq!(verify_content(dir.path(), Some(server.uri())).await, 2);
    }

    /// The defect this issue names, at the gate: an origin that serves every
    /// image and both original families but is missing one practice brand's
    /// face must fail, not pass. Before the table this probe did not exist
    /// for six of the eight families, so a deployment could serve half the
    /// site's typefaces and report a clean origin.
    #[tokio::test]
    async fn verify_content_fails_when_one_practice_brand_face_is_not_published() {
        let server = MockServer::start().await;
        mount_published_gallery(&server).await;
        let withheld = "fonts/mukta/Mukta-Bold.woff2".to_string();
        let published: BTreeSet<String> = BUCKET_FONT_FAMILIES
            .iter()
            .flat_map(|family| font_family_refs(family))
            .collect();
        assert!(
            published.contains(&withheld),
            "the withheld key must be one the table publishes"
        );
        for rel in published.iter().filter(|rel| **rel != withheld) {
            Mock::given(method("HEAD"))
                .and(path(format!("/{rel}")))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
        }
        Mock::given(method("HEAD"))
            .and(path(format!("/{withheld}")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("blog")).unwrap();
        assert_eq!(verify_content(dir.path(), Some(server.uri())).await, 2);
    }

    #[test]
    fn verify_and_orphan_agree_on_the_reachable_image_keys() {
        // THE guard against the two halves drifting apart again. `orphan` asks
        // which published keys nothing reaches; `verify` asks which reached
        // keys are unpublished. Both must mean the same thing by "reached", so
        // a photo added to the manifest cannot enter one definition alone.
        let dir = content_dir_referencing("img/demo/hero.png");
        let refs = published_asset_refs(dir.path()).unwrap();
        let reachable = reachable_image_keys(dir.path()).unwrap();
        let image_refs: BTreeSet<String> = refs
            .iter()
            .filter(|key| key.starts_with("img/"))
            .cloned()
            .collect();
        assert_eq!(image_refs, reachable);
        assert!(refs.contains(views::assets::HOME_PRESENTATION_KEY));
        assert!(refs.contains(views::assets::VESTA_EXPLAINER_KEY));
        for key in views::assets::VESTA_UPDATE_VIDEO_KEYS {
            assert!(refs.contains(key));
        }
        for key in gallery_variant_keys() {
            assert!(refs.contains(&key), "verify must probe `{key}`");
        }
        for key in BUCKET_FONT_FAMILIES
            .iter()
            .flat_map(|family| font_family_refs(family))
        {
            assert!(refs.contains(&key), "verify must probe `{key}`");
        }
    }

    #[test]
    fn stub_referenced_content_materializes_every_asset_the_verifier_checks() {
        let content = content_dir_referencing("img/demo/hero.png");
        let out = TempDir::new().unwrap();
        let expected = published_asset_refs(content.path()).unwrap();

        assert_eq!(stub_referenced_content(content.path(), out.path()), 0);
        for rel in expected {
            let destination = destination_for_ref(out.path(), &rel).unwrap();
            assert!(
                destination.is_file(),
                "stub-referenced must materialize verifier key `{rel}` at {}",
                destination.display()
            );
        }
    }

    #[tokio::test]
    async fn verify_content_fails_when_a_licensed_font_is_not_published() {
        // The production bug this gate exists to catch: the bucket serves every
        // content image, but `assets fonts upload` was never run, so each page
        // 404s its GORP faces and silently falls back to Georgia.
        let server = MockServer::start().await;
        Mock::given(method("HEAD"))
            .and(path("/img/demo/hero.png"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("HEAD"))
            .and(path("/fonts/gorp-serif/GORPSerif-Bold.woff2"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("HEAD"))
            .and(path("/fonts/gorp-serif/GORPSerif-Regular.woff2"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let dir = content_dir_referencing("img/demo/hero.png");
        assert_eq!(verify_content(dir.path(), Some(server.uri())).await, 2);
    }

    #[tokio::test]
    async fn verify_content_passes_when_the_referenced_image_is_published() {
        let server = MockServer::start().await;
        mount_published_fonts(&server).await;
        mount_published_gallery(&server).await;
        Mock::given(method("HEAD"))
            .and(path("/img/demo/hero.png"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let dir = content_dir_referencing("img/demo/hero.png");
        assert_eq!(verify_content(dir.path(), Some(server.uri())).await, 0);
    }

    #[tokio::test]
    async fn verify_public_asset_origin_returns_ok_for_a_complete_origin() {
        let server = MockServer::start().await;
        mount_published_fonts(&server).await;
        mount_published_gallery(&server).await;
        Mock::given(method("HEAD"))
            .and(path("/img/demo/hero.png"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let dir = content_dir_referencing("img/demo/hero.png");
        let content_dir = dir.path().to_path_buf();
        let base_url = server.uri();
        let result =
            std::thread::spawn(move || verify_public_asset_origin(&content_dir, &base_url))
                .join()
                .expect("asset verification thread should not panic");
        assert!(
            result.is_ok(),
            "complete public origin should pass: {result:?}"
        );
    }

    #[tokio::test]
    async fn verify_public_asset_origin_reports_missing_keys() {
        let server = MockServer::start().await;
        let dir = content_dir_referencing("img/demo/hero.png");
        let content_dir = dir.path().to_path_buf();
        let base_url = server.uri();
        let error = std::thread::spawn(move || verify_public_asset_origin(&content_dir, &base_url))
            .join()
            .expect("asset verification thread should not panic")
            .expect_err("an origin missing referenced assets must fail");
        let message = format!("{error:#}");
        assert!(message.contains("post-roll public asset verification failed"));
        assert!(message.contains("missing:"));
    }

    #[test]
    fn embedded_asset_refs_are_the_checkout_set_minus_the_on_disk_markdown() {
        // ENG-552. The deploy-only fallback must name every key a source
        // checkout would that this binary can know without a tree: the
        // embedded slides, the gallery variants, and the licensed faces. A
        // tree holding only the embedded markdown therefore verifies the
        // identical set, and the embedded set never exceeds a checkout's.
        let refs = embedded_asset_refs();
        let slides = bundled_slide_asset_keys();
        assert!(
            slides.iter().any(|key| key.starts_with("img/")),
            "the embedded workshops must reference at least one public image"
        );
        assert!(slides.is_subset(&refs));
        assert!(gallery_variant_keys().is_subset(&refs));
        assert!(refs.contains(views::assets::HOME_PRESENTATION_KEY));
        assert!(refs.contains(views::assets::VESTA_EXPLAINER_KEY));
        for key in views::assets::VESTA_UPDATE_VIDEO_KEYS {
            assert!(refs.contains(key));
        }
        for family in BUCKET_FONT_FAMILIES {
            for rel in font_family_refs(family) {
                assert!(refs.contains(&rel), "missing font key {rel}");
            }
        }

        let dir = TempDir::new().unwrap();
        write_embedded_dir(&super::SLIDE_CONTENT, dir.path());
        let from_tree = published_asset_refs(dir.path()).unwrap();
        assert_eq!(from_tree, refs);
    }

    /// Materialise an embedded [`include_dir::Dir`] under `root`, preserving
    /// its relative layout, so an on-disk walk can be compared with it.
    fn write_embedded_dir(dir: &include_dir::Dir<'_>, root: &std::path::Path) {
        for file in dir.files() {
            let dest = root.join(file.path());
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, file.contents()).unwrap();
        }
        for child in dir.dirs() {
            write_embedded_dir(child, root);
        }
    }

    #[tokio::test]
    async fn verify_public_asset_origin_embedded_passes_when_every_key_is_served() {
        let server = MockServer::start().await;
        mount_published_fonts(&server).await;
        mount_published_gallery(&server).await;
        for rel in bundled_slide_asset_keys() {
            Mock::given(method("HEAD"))
                .and(path(format!("/{rel}")))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
        }
        let base_url = server.uri();
        let result = std::thread::spawn(move || verify_public_asset_origin_embedded(&base_url))
            .join()
            .expect("asset verification thread should not panic");
        assert!(
            result.is_ok(),
            "complete public origin should pass: {result:?}"
        );
    }

    #[tokio::test]
    async fn verify_public_asset_origin_embedded_reports_a_missing_slide_asset() {
        // Fonts and gallery published, the workshop images not: the fallback
        // must fail on exactly the keys it exists to cover.
        let server = MockServer::start().await;
        mount_published_fonts(&server).await;
        mount_published_gallery(&server).await;
        let base_url = server.uri();
        let error = std::thread::spawn(move || verify_public_asset_origin_embedded(&base_url))
            .join()
            .expect("asset verification thread should not panic")
            .expect_err("an origin missing embedded slide assets must fail");
        let message = format!("{error:#}");
        assert!(message.contains("post-roll public asset verification failed"));
        assert!(message.contains("missing:"));
        let first_slide = bundled_slide_asset_keys()
            .into_iter()
            .next()
            .expect("the embedded workshops reference at least one asset");
        assert!(message.contains(&first_slide), "{message}");
    }

    #[test]
    fn verify_public_asset_origin_embedded_refuses_a_blank_origin() {
        let error = verify_public_asset_origin_embedded("  ").expect_err("blank origin");
        assert!(error.to_string().contains("public asset origin is blank"));
    }

    #[tokio::test]
    async fn verify_content_fails_when_the_referenced_image_404s() {
        let server = MockServer::start().await;
        mount_published_fonts(&server).await;
        Mock::given(method("HEAD"))
            .and(path("/img/demo/hero.png"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let dir = content_dir_referencing("img/demo/hero.png");
        assert_eq!(verify_content(dir.path(), Some(server.uri())).await, 2);
    }

    #[tokio::test]
    async fn fetch_referenced_content_writes_bytes_from_the_public_origin() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/img/demo/hero.png"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"png-bytes"))
            .mount(&server)
            .await;
        let content = content_dir_referencing("img/demo/hero.png");
        let out = TempDir::new().unwrap();
        assert_eq!(
            fetch_referenced_content(content.path(), Some(server.uri()), out.path()).await,
            0
        );
        assert_eq!(
            fs::read(out.path().join("img/demo/hero.png")).unwrap(),
            b"png-bytes"
        );
    }

    #[tokio::test]
    async fn fetch_referenced_content_returns_2_when_no_origin_is_configured() {
        let content = content_dir_referencing("img/demo/hero.png");
        let out = TempDir::new().unwrap();
        assert_eq!(
            fetch_referenced_content(content.path(), Some("   ".to_string()), out.path()).await,
            2
        );
    }

    #[tokio::test]
    async fn fetch_referenced_content_returns_2_when_the_content_dir_is_missing() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("no-such-content");
        let out = TempDir::new().unwrap();
        assert_eq!(
            fetch_referenced_content(
                &missing,
                Some("https://cdn.example".to_string()),
                out.path()
            )
            .await,
            2
        );
    }

    #[tokio::test]
    async fn fetch_referenced_content_succeeds_when_the_tree_has_no_image_references() {
        let content = TempDir::new().unwrap();
        fs::create_dir_all(content.path().join("blog")).unwrap();
        let out = TempDir::new().unwrap();
        assert_eq!(
            fetch_referenced_content(
                content.path(),
                Some("https://cdn.example".to_string()),
                out.path()
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn fetch_referenced_content_records_transport_failures_as_errored() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let content = content_dir_referencing("img/demo/hero.png");
        let out = TempDir::new().unwrap();
        assert_eq!(
            fetch_referenced_content(
                content.path(),
                Some(format!("http://127.0.0.1:{port}")),
                out.path()
            )
            .await,
            2
        );
        assert!(!out.path().join("img/demo/hero.png").exists());
    }

    #[tokio::test]
    async fn fetch_referenced_content_fails_when_the_referenced_image_404s() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/img/demo/hero.png"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let content = content_dir_referencing("img/demo/hero.png");
        let out = TempDir::new().unwrap();
        assert_eq!(
            fetch_referenced_content(content.path(), Some(server.uri()), out.path()).await,
            2
        );
        assert!(!out.path().join("img/demo/hero.png").exists());
    }

    #[tokio::test]
    async fn fetch_asset_maps_get_statuses_like_verify() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/img/present.png"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ok"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/img/missing.png"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let out = TempDir::new().unwrap();
        let base = server.uri();
        assert!(fetch_asset(
            &client,
            &format!("{base}/img/present.png"),
            &out.path().join("present.png")
        )
        .await
        .unwrap());
        assert!(!fetch_asset(
            &client,
            &format!("{base}/img/missing.png"),
            &out.path().join("missing.png")
        )
        .await
        .unwrap());
    }

    #[tokio::test]
    async fn fetch_asset_errors_on_an_unexpected_status() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/img/boom.png"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let out = TempDir::new().unwrap();
        let err = fetch_asset(
            &client,
            &format!("{}/img/boom.png", server.uri()),
            &out.path().join("boom.png"),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("unexpected status"), "got: {err}");
    }

    #[test]
    fn fetch_report_exit_is_success_only_when_nothing_is_missing_or_errored() {
        let out = TempDir::new().unwrap();
        let clean = FetchReport {
            fetched: 2,
            missing: vec![],
            errored: vec![],
        };
        assert_eq!(
            fetch_report_exit(&clean, "https://cdn.example", out.path()),
            0
        );

        let has_missing = FetchReport {
            fetched: 1,
            missing: vec!["img/x/hero.png".to_string()],
            errored: vec![],
        };
        assert_eq!(
            fetch_report_exit(&has_missing, "https://cdn.example", out.path()),
            2
        );

        let has_errored = FetchReport {
            fetched: 0,
            missing: vec![],
            errored: vec!["img/y/z.png: transport error".to_string()],
        };
        assert_eq!(
            fetch_report_exit(&has_errored, "https://cdn.example", out.path()),
            2
        );

        let has_both = FetchReport {
            fetched: 0,
            missing: vec!["img/x/hero.png".to_string()],
            errored: vec!["img/y/z.png: transport error".to_string()],
        };
        assert_eq!(
            fetch_report_exit(&has_both, "https://cdn.example", out.path()),
            2
        );
    }

    #[test]
    fn run_fetch_referenced_returns_success_exit_code_on_happy_path() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/img/demo/hero.png"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"png-bytes"))
                .mount(&server)
                .await;
            let content = content_dir_referencing("img/demo/hero.png");
            let out = TempDir::new().unwrap();
            let server_uri = server.uri();
            let content_path = content.path().to_path_buf();
            let out_path = out.path().to_path_buf();
            let code = tokio::task::spawn_blocking(move || {
                run_fetch_referenced(&content_path, &out_path, Some(server_uri))
            })
            .await
            .unwrap();
            assert_eq!(code, ExitCode::from(0));
            assert_eq!(
                fs::read(out.path().join("img/demo/hero.png")).unwrap(),
                b"png-bytes"
            );
        });
    }

    #[tokio::test]
    async fn asset_exists_errors_on_a_dead_origin() {
        // Bind then drop a listener to claim a port that now refuses
        // connections — a transport failure must surface as Err (unknown),
        // never a false "missing".
        //
        // The freed ephemeral port returns to the OS pool, so a parallel test
        // (e.g. a wiremock `MockServer`) can reclaim it in the window before
        // the HEAD lands and answer with a 404, turning the expected transport
        // Err into `Ok(false)`. That is the port only, not `asset_exists`: on a
        // genuinely dead origin the request always fails to connect. Re-pick a
        // fresh port when we catch that race so the assertion stays honest.
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        for attempt in 1..=16 {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            match asset_exists(&client, &format!("http://127.0.0.1:{port}/img/x.png")).await {
                Err(err) => {
                    assert!(
                        err.to_string().contains("HEAD"),
                        "transport failure is labelled with the request, got: {err}"
                    );
                    return;
                }
                // The freed port was reclaimed and answered; fall through to a
                // fresh port unless we have exhausted every attempt.
                Ok(exists) => assert!(
                    attempt < 16,
                    "asset_exists never surfaced a transport error for a dead origin \
                     after {attempt} attempts (last returned Ok({exists}))"
                ),
            }
        }
    }

    /// The renderer and the asset pipeline each keep their own list of what
    /// counts as a video, in different crates. They must agree: an extension
    /// `views::markdown` upgrades to a `<video>` element but `upload` skips
    /// would publish nothing while reporting success, leaving a player
    /// pointed at a 404 in every deployment — and `assets verify` reports
    /// that as a missing object rather than as the mismatch it is. Pin the
    /// direction that actually breaks a page.
    /// THE guard on this feature. Every `GALLERY` photograph is referenced
    /// from Rust views via `responsive_picture`, never from markdown — so a
    /// reachable set built from the content sweep alone reports all of them
    /// as orphans. A human trusting that report would delete the entire
    /// production photo library. Pin that the manifest's variants are
    /// reachable even when no markdown mentions them at all.
    #[test]
    fn a_gallery_photo_is_never_reported_as_an_orphan() {
        let dir = TempDir::new().unwrap();
        let content = dir.path().join("content");
        fs::create_dir_all(&content).unwrap();
        // Content that references nothing — the worst case for the sweep.
        fs::write(content.join("post.md"), "# A post with no images\n").unwrap();

        let reachable = reachable_image_keys(&content).unwrap();
        assert!(
            !GALLERY.is_empty(),
            "the manifest must be non-empty for this guard to mean anything"
        );
        // Build what the bucket holds independently of the production
        // helper. Deriving it from `gallery_variant_keys` would move both
        // sides of the comparison together, so a helper that returned
        // nothing would still "pass" the orphan assertion below.
        let listed: Vec<String> = GALLERY
            .iter()
            .flat_map(|image| {
                WIDTHS.iter().flat_map(move |width| {
                    ["avif", "webp", "jpg"].into_iter().map(move |ext| {
                        format!("img/{slug}/{slug}-{width}w.{ext}", slug = image.slug)
                    })
                })
            })
            .collect();
        assert_eq!(
            listed.len(),
            GALLERY.len() * WIDTHS.len() * 3,
            "every photo contributes one object per width per format"
        );
        let orphans = orphan_keys(&listed, &reachable);
        assert!(
            orphans.is_empty(),
            "gallery variants must never be reported as orphans — reporting these \
             would invite deleting every production photograph. Got: {orphans:?}"
        );
    }

    /// The other half: an object nothing references *is* reported, and the
    /// separately managed `fonts/` lane is never in scope.
    #[test]
    fn orphan_keys_reports_the_unreferenced_and_ignores_other_prefixes() {
        let mut reachable = BTreeSet::new();
        reachable.insert("img/lvrug/lvrug.png".to_string());
        let listed = vec![
            "img/lvrug/lvrug.png".to_string(),
            "img/retired-deck/clip.mp4".to_string(),
            "fonts/gorp-serif/GORPSerif-Bold.woff2".to_string(),
        ];
        assert_eq!(
            orphan_keys(&listed, &reachable),
            vec!["img/retired-deck/clip.mp4".to_string()],
            "only unreferenced `img/` keys are orphans; `fonts/` is out of scope"
        );
    }

    /// The report is what reaches Slack, so pin that it names the finding
    /// and says plainly that nothing was deleted.
    #[test]
    fn orphan_report_states_the_finding_and_that_it_prunes_nothing() {
        let clean = orphan_report("neon-production-assets", &[], 126);
        assert!(clean.contains("no orphans"), "got: {clean}");
        assert!(clean.contains("126 held"), "got: {clean}");

        let found = orphan_report(
            "neon-production-assets",
            &["img/retired-deck/clip.mp4".to_string()],
            126,
        );
        assert!(found.contains("img/retired-deck/clip.mp4"), "got: {found}");
        assert!(
            found.contains("publicly fetchable"),
            "the report must say an unreferenced object is still reachable: {found}"
        );
        assert!(
            found.contains("does not prune"),
            "the report must be explicit that it deleted nothing: {found}"
        );
    }

    #[test]
    fn every_renderable_video_extension_is_uploadable() {
        for ext in views::markdown::VIDEO_EXTENSIONS {
            let content_type = content_type_for(ext);
            assert!(
                content_type.is_some(),
                "`views::markdown::VIDEO_EXTENSIONS` renders `.{ext}` as a video, but \
                 `content_type_for` skips it — a slide using it would upload nothing \
                 and serve a 404. Add it here or drop it there."
            );
            assert!(
                content_type.is_some_and(|ct| ct.starts_with("video/")),
                "`.{ext}` must upload with a video content type, got {content_type:?}"
            );
        }
    }

    #[test]
    fn content_type_covers_the_built_formats_plus_png_and_skips_others() {
        assert_eq!(content_type_for("avif"), Some("image/avif"));
        assert_eq!(content_type_for("webp"), Some("image/webp"));
        assert_eq!(content_type_for("jpg"), Some("image/jpeg"));
        assert_eq!(content_type_for("jpeg"), Some("image/jpeg"));
        // Video rides the same prefix, carried through untouched. This list
        // must stay in step with `views::markdown::VIDEO_EXTENSIONS`: an
        // extension the renderer upgrades to `<video>` but this skips would
        // upload as nothing and then 404 in every deployment.
        assert_eq!(content_type_for("mp4"), Some("video/mp4"));
        // Every other container is skipped — nothing here transcodes, and a
        // second format would be an alternative to choose between rather than
        // a fallback, because the rendered `<video>` carries a single `src`.
        assert_eq!(content_type_for("webm"), None);
        assert_eq!(content_type_for("mov"), None);
        assert_eq!(content_type_for("mkv"), None);
        // PNG rides the same lane for hand-authored blog/illustration heroes.
        assert_eq!(content_type_for("png"), Some("image/png"));
        assert_eq!(content_type_for("txt"), None);
        assert_eq!(content_type_for("DS_Store"), None);
    }

    #[tokio::test]
    async fn upload_keys_each_variant_under_img_and_skips_non_images() {
        // Lay out a slug directory the way `hudson ops assets build` does,
        // plus a stray non-image file that must not be uploaded.
        let dir = TempDir::new().unwrap();
        let slug = dir.path().join("lake-tahoe");
        fs::create_dir_all(&slug).unwrap();
        fs::write(slug.join("lake-tahoe-400w.avif"), b"avif").unwrap();
        fs::write(slug.join("lake-tahoe-400w.webp"), b"webp").unwrap();
        fs::write(slug.join("lake-tahoe-400w.jpg"), b"jpg").unwrap();
        fs::write(slug.join(".DS_Store"), b"junk").unwrap();

        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        let n = upload(&storage, dir.path()).await.unwrap();
        assert_eq!(
            n, 3,
            "the three image variants upload, the stray file does not"
        );

        // Keys are `img/<slug>/<file>`; the default `put_cached` on the
        // Fs backend falls back to `put`, so the bytes round-trip.
        let got = storage
            .get("img/lake-tahoe/lake-tahoe-400w.avif")
            .await
            .unwrap();
        assert_eq!(got.bytes, b"avif");
        assert_eq!(got.content_type, "image/avif");
        // The non-image stray was never stored under any key.
        assert!(storage.get("img/lake-tahoe/.DS_Store").await.is_err());
    }

    #[tokio::test]
    async fn upload_errors_when_the_tree_holds_no_images() {
        // `server/public/img/` is gitignored, so this is what a fresh checkout
        // looks like. Reporting success here tells an operator the photos are
        // published when nothing was written.
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("notes.txt"), b"not an image").unwrap();
        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        let err = upload(&storage, dir.path()).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("assets build"),
            "must name the build step: {err:#}"
        );
    }

    #[tokio::test]
    async fn upload_errors_when_dir_is_missing() {
        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        let missing = store_dir.path().join("no-such-img-tree");
        let err = upload(&storage, &missing).await.unwrap_err();
        assert!(err.to_string().contains("does not exist"));
    }

    #[tokio::test]
    async fn upload_gorp_fonts_publishes_all_six_faces_under_the_font_prefix() {
        let source = TempDir::new().unwrap();
        for name in [
            "ExtraLight",
            "Light",
            "Regular",
            "Medium",
            "Semibold",
            "Bold",
        ] {
            fs::write(
                source.path().join(format!("GORPSerif-{name}.woff2")),
                name.as_bytes(),
            )
            .unwrap();
        }

        let bucket = TempDir::new().unwrap();
        let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
        assert_eq!(
            upload_font_family(&storage, source.path(), &GORP_SERIF)
                .await
                .unwrap(),
            6
        );

        let regular = storage
            .get("fonts/gorp-serif/GORPSerif-Regular.woff2")
            .await
            .unwrap();
        assert_eq!(regular.bytes, b"Regular");
        assert_eq!(regular.content_type, "font/woff2");
        assert_eq!(
            storage
                .get("fonts/gorp-serif/GORPSerif-Bold.woff2")
                .await
                .unwrap()
                .bytes,
            b"Bold"
        );
    }

    #[test]
    fn run_upload_fonts_reports_a_missing_bucket_without_touching_the_network() {
        // A blank `--bucket` fails the non-empty guard and short-circuits
        // before any tokio runtime or GCS client is constructed, so the
        // operator gets exit 2 rather than an opaque auth failure.
        let dir = TempDir::new().unwrap();
        let code = run_upload_fonts(dir.path(), Some("   ".to_string()), &GORP_SERIF);
        assert_eq!(code, ExitCode::from(2));
    }

    #[tokio::test]
    async fn upload_gorp_fonts_rejects_a_partial_licensed_delivery() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("GORPSerif-Regular.woff2"), b"regular").unwrap();
        let bucket = TempDir::new().unwrap();
        let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();

        let err = upload_font_family(&storage, source.path(), &GORP_SERIF)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("GORPSerif-ExtraLight.woff2"));
        assert!(storage
            .get("fonts/gorp-serif/GORPSerif-Regular.woff2")
            .await
            .is_err());
    }

    /// Every family in the table publishes all faces under its own prefix as
    /// `font/woff2` — the acceptance test for `--family <name>`, run over the
    /// whole table rather than over one family, because a row that names a
    /// directory or a stem the brand does not use publishes objects no page
    /// ever fetches.
    #[tokio::test]
    async fn upload_font_family_publishes_every_table_family_under_its_own_prefix() {
        for family in BUCKET_FONT_FAMILIES {
            let source = TempDir::new().unwrap();
            for (index, file) in family.files().enumerate() {
                fs::write(
                    source.path().join(&file),
                    format!("face-{index}").as_bytes(),
                )
                .unwrap();
            }

            let bucket = TempDir::new().unwrap();
            let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
            assert_eq!(
                upload_font_family(&storage, source.path(), family)
                    .await
                    .unwrap(),
                family.files().count(),
                "{} publishes all declared weights",
                family.label
            );

            for (index, key) in font_family_refs(family).enumerate() {
                let object = storage.get(&key).await.unwrap();
                assert_eq!(object.bytes, format!("face-{index}").as_bytes());
                assert_eq!(object.content_type, "font/woff2", "{key}");
            }
        }
    }

    /// `published_asset_refs` must name all faces of every family in the
    /// table, or `assets verify` reports success on a deployment that never
    /// uploaded them — the silent-fallback gap `font_family_refs`'s own doc
    /// comment warns about, and the one six families sat inside.
    #[test]
    fn published_asset_refs_names_all_faces_of_every_font_family() {
        let content = TempDir::new().unwrap();
        let refs = published_asset_refs(content.path()).unwrap();
        let mut probed = 0;
        for family in BUCKET_FONT_FAMILIES {
            for key in font_family_refs(family) {
                assert!(refs.contains(&key), "verify must probe `{key}`: {refs:?}");
                probed += 1;
            }
        }
        assert_eq!(
            probed,
            BUCKET_FONT_FAMILIES
                .iter()
                .map(|family| family.files().count())
                .sum::<usize>()
        );
    }

    /// The tracked half of the font lane: faces whose WOFF2 bytes ship in
    /// this repository rather than through an operator upload (Tinos today).
    /// A brand's face is legitimate if it is delivered by one of the two
    /// lanes, so the guard below has to see both.
    const TRACKED_PUBLIC_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public");

    /// Pull every `fonts/…woff2` key out of a rendered head fragment — both
    /// the preload `href` and the `@font-face` `src` resolve to the same
    /// object, so the set is what that brand actually asks a browser to
    /// fetch, whatever asset origin this process is configured with.
    fn emitted_font_keys(fragment: &str) -> BTreeSet<String> {
        const SUFFIX: &str = ".woff2";
        let mut keys = BTreeSet::new();
        let mut cursor = 0;
        while let Some(hit) = fragment[cursor..].find("fonts/") {
            let start = cursor + hit;
            let Some(end) = fragment[start..]
                .find(SUFFIX)
                .map(|o| start + o + SUFFIX.len())
            else {
                break;
            };
            keys.insert(fragment[start..end].to_string());
            cursor = end;
        }
        keys
    }

    /// Every face the site can ask a browser to fetch is delivered by a lane
    /// this repository knows about: published by [`BUCKET_FONT_FAMILIES`], or
    /// tracked under `server/public`.
    ///
    /// The analogue of `store::seed`'s `compiled_brands_cover_every_closed_brand_key`,
    /// and for the same reason: five practice brands landed six bucket-served
    /// families while this binary's family list held two, so `assets verify`
    /// reported a clean origin over six families it never probed and
    /// `assets fonts upload` could not publish. Nothing else catches it —
    /// `font-display: swap` renders the fallback and moves on.
    ///
    /// Two emitters, because a face reaches a browser two ways and either can
    /// name a family this binary cannot publish. `portal::dioxus_app`'s head
    /// fragment is what a compiled brand's host serves; `views`'s typeface
    /// catalog is what a *runtime* brand picks from in `/app/brands`, rendered
    /// into its `brand-{key}-tokens.css`. A tenth typeface fails here until it
    /// joins the table, whichever door it came in by.
    #[test]
    fn published_font_families_cover_every_bucket_face_the_site_emits() {
        let published: BTreeSet<String> = BUCKET_FONT_FAMILIES
            .iter()
            .flat_map(|family| font_family_refs(family))
            .collect();
        let tracked = std::path::Path::new(TRACKED_PUBLIC_ROOT);

        let mut emitted = BTreeSet::new();
        for key in views::brand::BrandKey::ALL {
            emitted.extend(emitted_font_keys(portal::dioxus_app::font_head(*key)));
        }
        for face in views::brand_presentation::TYPEFACES {
            if let Some(css) = views::brand_presentation::font_face_for(Some(face.id), None) {
                emitted.extend(emitted_font_keys(&css));
            }
        }
        assert!(
            emitted.len() >= 2 * BUCKET_FONT_FAMILIES.len(),
            "the extraction found {} faces, fewer than the table publishes — \
             it stopped seeing what the site emits: {emitted:?}",
            emitted.len()
        );

        let unpublishable: BTreeSet<&String> = emitted
            .iter()
            .filter(|face| !published.contains(*face) && !tracked.join(face).is_file())
            .collect();
        assert!(
            unpublishable.is_empty(),
            "these faces are emitted by the site but neither published by \
             `assets fonts upload` nor tracked under server/public: {unpublishable:?}"
        );
    }

    /// Every family the table publishes is one `--family` can name, under the
    /// directory it publishes to.
    ///
    /// The upload half of the same registry the guard above holds the verify
    /// half of: a row nothing can select is a family an operator has no way
    /// to publish, which is how six of these families came to be filled out
    /// of band. Spelling the value as the bucket directory means the command
    /// an operator types and the prefix it writes to are one string.
    #[test]
    fn font_family_arg_names_every_bucket_family() {
        use clap::ValueEnum as _;

        let selectable: BTreeSet<String> = crate::FontFamilyArg::value_variants()
            .iter()
            .map(|arg| {
                let value = arg
                    .to_possible_value()
                    .expect("every --family variant is selectable")
                    .get_name()
                    .to_string();
                assert_eq!(
                    format!("fonts/{value}"),
                    arg.resolve().prefix(),
                    "`--family {value}` must be spelled as its bucket directory"
                );
                value
            })
            .collect();
        let published: BTreeSet<String> = BUCKET_FONT_FAMILIES
            .iter()
            .map(|family| family.dir.to_string())
            .collect();
        assert_eq!(
            selectable, published,
            "every BUCKET_FONT_FAMILIES row needs a --family variant, and vice versa"
        );
    }

    /// Every family's licence notice is tracked even though its bytes are
    /// not.
    ///
    /// We redistribute these faces from our own buckets, so the grant has to
    /// travel with them; the notice is the one part of a bucket-served family
    /// that belongs in this tree. Each file is the upstream text verbatim —
    /// some name the family in their copyright line and some (Mukta, the
    /// Source families) name only the foundry, so the directory is what ties
    /// a notice to its faces.
    #[test]
    fn every_bucket_font_family_tracks_its_licence_notice() {
        for family in BUCKET_FONT_FAMILIES {
            let dir = std::path::Path::new(TRACKED_PUBLIC_ROOT).join(family.prefix());
            let notice = ["OFL.txt", "LICENSE.txt"]
                .iter()
                .map(|name| dir.join(name))
                .find(|path| path.is_file())
                .unwrap_or_else(|| {
                    panic!(
                        "{} is served from our bucket with no licence notice under {}",
                        family.label,
                        dir.display()
                    )
                });
            let text = fs::read_to_string(&notice).unwrap();
            assert!(
                text.to_lowercase().contains("copyright"),
                "{} carries no copyright line",
                notice.display()
            );
            if notice.ends_with("OFL.txt") {
                assert!(
                    text.contains("SIL Open Font License, Version 1.1"),
                    "{} must be the OFL 1.1 grant itself, not a pointer to it",
                    notice.display()
                );
            }
        }
    }

    /// Stage the full licensed family so `build`/`upload` accept the delivery.
    fn stage_full_gorp_family(dir: &std::path::Path) {
        for (i, file) in super::GORP_OTF_FILES.iter().enumerate() {
            fs::write(dir.join(file), format!("otf-{i}").as_bytes()).unwrap();
        }
    }

    #[tokio::test]
    async fn upload_gorp_otf_zip_packages_the_full_family_as_one_zip_object() {
        let source = TempDir::new().unwrap();
        stage_full_gorp_family(source.path());
        // A stray non-manifest file must be ignored, not packaged.
        fs::write(source.path().join("readme.txt"), b"license").unwrap();

        let bucket = TempDir::new().unwrap();
        let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
        assert_eq!(
            upload_gorp_otf_zip(&storage, source.path()).await.unwrap(),
            6
        );

        let obj = storage.get(GORP_OTF_ZIP_KEY).await.unwrap();
        assert_eq!(obj.content_type, "application/zip");
        // The bytes are a real ZIP carrying exactly the manifest faces, flat.
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(obj.bytes)).expect("valid zip");
        assert_eq!(archive.len(), 6);
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        assert_eq!(names, super::GORP_OTF_FILES);
    }

    #[tokio::test]
    async fn build_gorp_otf_zip_is_byte_stable_across_runs() {
        // A re-run over unchanged faces must yield identical bytes, so the
        // object only churns when the fonts themselves change.
        let source = TempDir::new().unwrap();
        stage_full_gorp_family(source.path());
        let (first, _) = build_gorp_otf_zip(source.path()).unwrap();
        let (second, _) = build_gorp_otf_zip(source.path()).unwrap();
        assert_eq!(first, second);
    }

    #[tokio::test]
    async fn build_gorp_otf_zip_refuses_a_directory_with_no_faces() {
        let source = TempDir::new().unwrap();
        fs::write(source.path().join("GORPSerif-Regular.woff2"), b"web-only").unwrap();
        let err = build_gorp_otf_zip(source.path()).unwrap_err();
        assert!(err.to_string().contains("required GORP OTF face"));
    }

    #[tokio::test]
    async fn build_gorp_otf_zip_rejects_a_partial_licensed_delivery() {
        // Every weight but one: a nonempty set must still be rejected, or the
        // upload would overwrite the canonical bundle with a partial family
        // missing a weight.
        let source = TempDir::new().unwrap();
        stage_full_gorp_family(source.path());
        fs::remove_file(source.path().join("GORPSerif-Semibold.otf")).unwrap();
        let err = build_gorp_otf_zip(source.path()).unwrap_err();
        assert!(err.to_string().contains("GORPSerif-Semibold.otf"));
        assert!(err.to_string().contains("missing"));
    }

    #[test]
    fn run_upload_desktop_fonts_reports_a_missing_bucket_without_touching_the_network() {
        let dir = TempDir::new().unwrap();
        let code = run_upload_desktop_fonts(dir.path(), Some("   ".to_string()));
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn cache_control_is_bounded_not_immutable() {
        // The variant URLs carry no `?v=` token, so the TTL must be
        // bounded — `immutable` would pin a stale photo forever.
        assert!(ASSET_CACHE_CONTROL.contains("max-age=604800"));
        assert!(!ASSET_CACHE_CONTROL.contains("immutable"));
    }

    #[tokio::test]
    async fn download_restores_each_variant_under_out_stripping_the_img_prefix() {
        // Seed the bucket the way `upload` keys it: `img/<slug>/<file>`,
        // plus a stray non-image key that `download` must skip.
        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        storage
            .put("img/lake-tahoe/lake-tahoe-400w.avif", b"avif", "image/avif")
            .await
            .unwrap();
        storage
            .put("img/lake-tahoe/lake-tahoe-400w.webp", b"webp", "image/webp")
            .await
            .unwrap();
        storage
            .put("img/lake-tahoe/lake-tahoe-400w.jpg", b"jpg", "image/jpeg")
            .await
            .unwrap();
        storage
            .put("img/lake-tahoe/notes.txt", b"junk", "text/plain")
            .await
            .unwrap();

        let out = TempDir::new().unwrap();
        let n = download(&storage, out.path()).await.unwrap();
        assert_eq!(
            n, 3,
            "the three image variants land, the stray file does not"
        );

        // The `img/` prefix is stripped; bytes round-trip under `out`.
        assert_eq!(
            fs::read(out.path().join("lake-tahoe/lake-tahoe-400w.avif")).unwrap(),
            b"avif"
        );
        assert_eq!(
            fs::read(out.path().join("lake-tahoe/lake-tahoe-400w.webp")).unwrap(),
            b"webp"
        );
        assert_eq!(
            fs::read(out.path().join("lake-tahoe/lake-tahoe-400w.jpg")).unwrap(),
            b"jpg"
        );
        // The non-image was never written.
        assert!(!out.path().join("lake-tahoe/notes.txt").exists());
    }

    #[tokio::test]
    async fn download_errors_when_the_bucket_has_no_variants() {
        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        let out = TempDir::new().unwrap();
        let err = download(&storage, out.path()).await.unwrap_err();
        assert!(
            err.to_string().contains("no objects under `img/`"),
            "empty bucket should guide the user, got: {err}"
        );
    }

    #[tokio::test]
    async fn download_rejects_unsafe_object_keys() {
        let storage = ListingOnlyStorage {
            keys: vec!["img/../../../etc/passwd.avif".to_string()],
        };
        let out = TempDir::new().unwrap();
        let err = download(&storage, out.path()).await.unwrap_err();
        assert!(
            err.to_string().contains("refusing unsafe object key"),
            "unsafe object key should fail before writing outside out, got: {err}"
        );
        assert!(
            !out.path().join("etc/passwd.avif").exists(),
            "unsafe key must not be written under the output directory"
        );
    }

    #[tokio::test]
    async fn download_distinguishes_non_image_objects_from_empty_bucket() {
        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        storage
            .put("img/lake-tahoe/notes.txt", b"junk", "text/plain")
            .await
            .unwrap();
        let out = TempDir::new().unwrap();
        let err = download(&storage, out.path()).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("none are supported image variants"),
            "non-image objects should get a precise diagnostic, got: {err}"
        );
    }

    #[tokio::test]
    async fn upload_then_download_round_trips_the_tree_byte_for_byte() {
        // Build a slug dir, upload it to an Fs-backed bucket, then pull
        // it into a fresh dir — the result is identical to the source.
        let src = TempDir::new().unwrap();
        let slug = src.path().join("lantana");
        fs::create_dir_all(&slug).unwrap();
        fs::write(slug.join("lantana-800w.avif"), b"AVIF-bytes").unwrap();
        fs::write(slug.join("lantana-800w.jpg"), b"JPEG-bytes").unwrap();

        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        assert_eq!(upload(&storage, src.path()).await.unwrap(), 2);

        let out = TempDir::new().unwrap();
        assert_eq!(download(&storage, out.path()).await.unwrap(), 2);
        assert_eq!(
            fs::read(out.path().join("lantana/lantana-800w.avif")).unwrap(),
            b"AVIF-bytes"
        );
        assert_eq!(
            fs::read(out.path().join("lantana/lantana-800w.jpg")).unwrap(),
            b"JPEG-bytes"
        );
    }

    #[tokio::test]
    async fn png_blog_image_uploads_and_round_trips_with_its_content_type() {
        // A hand-authored blog hero is a raw `.png` dropped straight
        // under `server/public/img/<slug>/` — not a `build` variant. It must
        // upload (keyed under `img/`, content-type `image/png`) and pull
        // back byte-for-byte so a fresh clone serves it from `/public`.
        let src = TempDir::new().unwrap();
        let slug = src.path().join("going-all-in-on-rust");
        fs::create_dir_all(&slug).unwrap();
        fs::write(slug.join("ferris.png"), b"PNG-bytes").unwrap();

        let store_dir = TempDir::new().unwrap();
        let storage = FsStorage::new(store_dir.path().to_path_buf())
            .await
            .unwrap();
        assert_eq!(upload(&storage, src.path()).await.unwrap(), 1);

        let stored = storage
            .get("img/going-all-in-on-rust/ferris.png")
            .await
            .unwrap();
        assert_eq!(stored.bytes, b"PNG-bytes");
        assert_eq!(stored.content_type, "image/png");

        let out = TempDir::new().unwrap();
        assert_eq!(download(&storage, out.path()).await.unwrap(), 1);
        assert_eq!(
            fs::read(out.path().join("going-all-in-on-rust/ferris.png")).unwrap(),
            b"PNG-bytes"
        );
    }

    #[test]
    fn no_only_flag_selects_the_whole_manifest() {
        use super::GALLERY;
        assert_eq!(select(&[]).unwrap().len(), GALLERY.len());
    }

    #[test]
    fn only_narrows_the_build_to_the_named_slugs() {
        // Adding one photo must not require every other photo's source
        // JPEG on disk, which is what the unfiltered walk demands.
        let selected = select(&["lake-tahoe".to_string()]).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].slug, "lake-tahoe");
    }

    #[test]
    fn an_unknown_only_slug_fails_and_lists_the_manifest() {
        // A typo that silently built nothing would be indistinguishable
        // from a successful build until the page 404s in production.
        let err = select(&["lake-taho".to_string()]).unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains("lake-taho"), "{message}");
        assert!(
            message.contains("lake-tahoe"),
            "names the real slug: {message}"
        );
    }

    /// `pull` and `orphans` honor the emulator endpoint: both read the same
    /// listing, `orphans` reports without writing, and `pull` restores only
    /// image variants under the output root.
    #[test]
    fn pull_and_orphans_read_the_bucket_at_the_configured_emulator() {
        use wiremock::matchers::{path_regex, query_param};
        let object = |name: &str| {
            serde_json::json!({
                "kind": "storage#object", "name": name, "bucket": "example-assets",
                "selfLink": format!("http://example.com/{name}"),
                "mediaLink": format!("http://example.com/{name}?alt=media"),
                "id": format!("example-assets/{name}/1"), "generation": "1",
                "metageneration": "1", "size": "4"
            })
        };
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/storage/v1/b/example-assets/o"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "kind": "storage#objects",
                    "items": [object("img/unreferenced/old.avif"), object("img/notes.txt")]
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex("^/storage/v1/b/example-assets/o/."))
                .and(query_param("alt", "media"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"avif".to_vec()))
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex("^/storage/v1/b/example-assets/o/."))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(object("img/unreferenced/old.avif")),
                )
                .with_priority(2)
                .mount(&server)
                .await;
            server
        });
        let previous = crate::test_env::RestoreEnv::of(["NAVIGATOR_STORAGE_ENDPOINT"]);
        std::env::set_var("NAVIGATOR_STORAGE_ENDPOINT", server.uri());
        let content = content_dir_referencing("img/demo/hero.png");
        let out = TempDir::new().unwrap();
        let orphans = run_orphans(content.path(), Some("example-assets".into()));
        let pulled = run_pull(out.path(), Some("example-assets".into()));
        drop(previous);
        assert_eq!(orphans, ExitCode::SUCCESS);
        assert_eq!(pulled, ExitCode::SUCCESS);
        assert_eq!(
            fs::read(out.path().join("unreferenced/old.avif")).unwrap(),
            b"avif"
        );
        assert!(!out.path().join("notes.txt").exists());
        drop(server_runtime);
    }

    #[test]
    fn verify_and_stub_report_an_unreadable_tree_as_exit_two() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("no-such-content");
        assert_eq!(
            super::run_verify(&missing, Some("https://cdn.example.com".into())),
            ExitCode::from(2)
        );
        assert_eq!(
            super::run_stub_referenced(&missing, dir.path()),
            ExitCode::from(2)
        );

        // Every destination sits under a plain file, so no stub can be written.
        let content = content_dir_referencing("img/demo/hero.png");
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, b"not a directory").unwrap();
        assert_eq!(
            super::run_stub_referenced(content.path(), &blocked),
            ExitCode::from(2)
        );
    }

    #[test]
    fn a_bucket_operation_without_a_bucket_name_is_refused_before_it_runs() {
        let ran = std::cell::Cell::new(false);
        for bucket in [None, Some("  ".to_owned())] {
            let code = super::with_bucket(
                "assets upload",
                bucket,
                "NAVIGATOR_EXAMPLE_UNSET_BUCKET",
                None,
                |_, _| {
                    ran.set(true);
                    async { Ok(()) }
                },
            );
            assert_eq!(code, ExitCode::from(2));
        }
        assert!(!ran.get());

        let dir = TempDir::new().unwrap();
        let blank = || Some(" ".to_owned());
        for code in [
            super::run_upload(dir.path(), blank()),
            super::run_upload_fonts(dir.path(), blank(), &super::GORP_SERIF),
            super::run_upload_desktop_fonts(dir.path(), blank()),
            super::run_pull(dir.path(), blank()),
            super::run_orphans(dir.path(), blank()),
        ] {
            assert_eq!(code, ExitCode::from(2));
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// An upload the bucket never received is a failed command, whichever tree it was publishing.
    #[test]
    fn upload_commands_fail_when_the_bucket_is_out_of_reach() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (refused, _identity) = runtime.block_on(crate::test_https::offline_google());
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("demo")).unwrap();
        fs::write(dir.path().join("demo/hero.png"), b"png").unwrap();
        stage_full_gorp_family(dir.path());
        for file in GORP_SERIF.files() {
            fs::write(dir.path().join(file), b"face").unwrap();
        }
        let bucket = || Some("example-assets".to_owned());
        for upload in [
            &(|| run_upload(dir.path(), bucket())) as &dyn Fn() -> ExitCode,
            &|| run_upload_fonts(dir.path(), bucket(), &GORP_SERIF),
            &|| run_upload_desktop_fonts(dir.path(), bucket()),
        ] {
            refused.lock().unwrap().clear();
            assert_eq!(upload(), ExitCode::from(2));
            assert!(!refused.lock().unwrap().is_empty());
        }
    }

    /// The ship preflight refuses to roll while the assets bucket cannot be read.
    #[test]
    fn an_unreachable_assets_bucket_refuses_the_roll() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (refused, _identity) = runtime.block_on(crate::test_https::offline_google());
        let root = TempDir::new().unwrap();
        let error = verify_required_public_assets_bucket(root.path(), "example-assets")
            .unwrap_err()
            .to_string();
        std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS_JSON");
        assert!(error.contains("0 missing"));
        assert!(error.contains("could not be checked"));
        assert!(refused
            .lock()
            .unwrap()
            .iter()
            .all(|host| host == "storage.googleapis.com:443"));
    }

    #[test]
    fn a_build_that_cannot_read_or_write_exits_two() {
        let src = TempDir::new().unwrap();
        let out = TempDir::new().unwrap();
        let slug = [GALLERY[0].slug.to_string()];
        assert_eq!(run_build(src.path(), out.path(), &slug), ExitCode::from(2));
        image::RgbImage::from_pixel(8, 8, image::Rgb([12, 34, 56]))
            .save(src.path().join(GALLERY[0].source))
            .unwrap();
        let dir = out.path().join("img").join(GALLERY[0].slug);
        let first = |ext: &str| dir.join(format!("{}-{}w.{ext}", GALLERY[0].slug, WIDTHS[0]));
        // A directory where a variant belongs stops the build at that variant.
        for ext in ["jpg", "webp", "avif"] {
            fs::create_dir_all(first(ext)).unwrap();
            assert_eq!(run_build(src.path(), out.path(), &slug), ExitCode::from(2));
            fs::remove_dir(first(ext)).unwrap();
        }
        let blocked = src.path().join("blocked");
        fs::write(&blocked, b"a file").unwrap();
        assert_eq!(run_build(src.path(), &blocked, &slug), ExitCode::from(2));
    }

    #[tokio::test]
    async fn a_failed_upload_names_the_key_it_was_writing() {
        let (_server, refused) = refusing_bucket().await;
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("hero.png"), b"png").unwrap();
        stage_full_gorp_family(dir.path());
        for file in GORP_SERIF.files() {
            fs::write(dir.path().join(file), b"face").unwrap();
        }
        let image = upload(&refused, dir.path()).await.unwrap_err();
        assert_eq!(image.to_string(), "upload `img/hero.png`");
        let font = upload_font_family(&refused, dir.path(), &GORP_SERIF)
            .await
            .unwrap_err();
        assert!(font.to_string().starts_with("upload `"));
        assert!(font.to_string().contains(&GORP_SERIF.prefix()));
        let bundle = upload_gorp_otf_zip(&refused, dir.path()).await.unwrap_err();
        assert_eq!(bundle.to_string(), format!("upload `{GORP_OTF_ZIP_KEY}`"));
        let absent = dir.path().join("absent");
        let missing = upload_font_family(&refused, &absent, &GORP_SERIF)
            .await
            .unwrap_err();
        assert!(missing.to_string().contains("does not exist"));
        let missing = upload_gorp_otf_zip(&refused, &absent).await.unwrap_err();
        assert!(missing.to_string().contains("does not exist"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_source_file_is_never_published() {
        use std::os::unix::fs::PermissionsExt as _;
        let seal = |path: &std::path::Path| {
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        };
        let dir = TempDir::new().unwrap();
        stage_full_gorp_family(dir.path());
        for file in GORP_SERIF.files() {
            fs::write(dir.path().join(&file), b"face").unwrap();
            seal(&dir.path().join(&file));
        }
        fs::write(dir.path().join("hero.png"), b"png").unwrap();
        seal(&dir.path().join("hero.png"));
        seal(&dir.path().join(super::GORP_OTF_FILES[0]));
        let bucket = TempDir::new().unwrap();
        let storage = FsStorage::new(bucket.path().to_path_buf()).await.unwrap();
        let image = upload(&storage, dir.path()).await.unwrap_err();
        assert!(image.to_string().starts_with("read `"));
        let font = upload_font_family(&storage, dir.path(), &GORP_SERIF).await;
        assert!(font.unwrap_err().to_string().starts_with("read `"));
        let bundle = upload_gorp_otf_zip(&storage, dir.path()).await.unwrap_err();
        assert!(bundle.to_string().starts_with("read `"));
        assert!(storage.list("").await.unwrap().is_empty());

        let content = content_dir_referencing("img/demo/hero.png");
        seal(&content.path().join("blog/post.md"));
        let unread = content_image_refs(content.path()).unwrap_err();
        assert!(unread.to_string().starts_with("read `"));
    }

    /// A listed object that cannot be read, or has no room on disk, stops the pull and names itself.
    #[tokio::test]
    async fn a_pull_that_cannot_read_or_write_an_object_names_it() {
        let storage = ListingOnlyStorage {
            keys: vec!["img/".into(), "img/demo/hero.avif".into()],
        };
        let out = TempDir::new().unwrap();
        assert_eq!(download(&storage, out.path()).await.unwrap(), 1);
        fs::remove_file(out.path().join("demo/hero.avif")).unwrap();
        fs::create_dir(out.path().join("demo/hero.avif")).unwrap();
        let blocked = download(&storage, out.path()).await.unwrap_err();
        assert!(blocked.to_string().starts_with("write `"));
        fs::remove_dir_all(out.path().join("demo")).unwrap();
        fs::write(out.path().join("demo"), b"a file").unwrap();
        let blocked = download(&storage, out.path()).await.unwrap_err();
        assert!(blocked.to_string().starts_with("create `"));
    }

    #[tokio::test]
    async fn a_download_that_breaks_off_or_has_no_room_is_an_error() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let broken = format!("http://{}/hero.png", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0_u8; 1024]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 64\r\n\r\nshort");
        });
        let client = reqwest::Client::new();
        let out = TempDir::new().unwrap();
        let dest = out.path().join("img/hero.png");
        let error = fetch_asset(&client, &broken, &dest).await.unwrap_err();
        assert!(error.to_string().starts_with("read body from GET"));
        assert!(!dest.exists());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"png".to_vec()))
            .mount(&server)
            .await;
        let url = server.uri();
        fs::write(out.path().join("img"), b"a file").unwrap();
        let error = fetch_asset(&client, &url, &dest).await.unwrap_err();
        assert!(error.to_string().starts_with("create `"));
        let error = fetch_asset(&client, &url, out.path()).await.unwrap_err();
        assert!(error.to_string().starts_with("write `"));
    }

    /// `HEAD` alone cannot settle a host that refuses it, and an odd `GET` status settles nothing either.
    #[tokio::test]
    async fn an_unexpected_ranged_get_status_leaves_the_asset_unknown() {
        let server = MockServer::start().await;
        Mock::given(method("HEAD"))
            .respond_with(ResponseTemplate::new(405))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let error = asset_exists(&reqwest::Client::new(), &server.uri())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("503"));
    }

    #[tokio::test]
    async fn an_unsafe_reference_is_reported_and_never_fetched() {
        let server = MockServer::start().await;
        let content = content_dir_referencing("img/../outside.png");
        let out = TempDir::new().unwrap();
        let code = fetch_referenced_content(content.path(), Some(server.uri()), out.path()).await;
        assert_eq!(code, 2);
        assert!(server.received_requests().await.unwrap().is_empty());
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_post_roll_check_lists_what_it_could_not_check() {
        let server = MockServer::start().await;
        Mock::given(path("/img/gone.png"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let refs = BTreeSet::from(["img/gone.png".to_string(), "img/odd.png".to_string()]);
        Mock::given(path("/img/odd.png"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let error = super::verify_public_origin_refs(&server.uri(), &refs)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("1 missing, 1 could not be checked"));
        assert!(error.contains("unknown: img/odd.png: "));
    }

    /// A nested key comes back below the output directory with its own bytes.
    #[tokio::test]
    async fn a_pull_restores_nested_images_byte_for_byte() {
        let root = TempDir::new().unwrap();
        let storage = FsStorage::new(root.path().join("store")).await.unwrap();
        storage
            .put("img/deep/er/hero.png", b"png", "image/png")
            .await
            .unwrap();
        let out = root.path().join("out");
        assert_eq!(download(&storage, &out).await.unwrap(), 1);
        assert_eq!(fs::read(out.join("deep/er/hero.png")).unwrap(), b"png");
    }

    #[test]
    fn a_stub_is_written_below_folders_that_do_not_exist_yet() {
        let root = TempDir::new().unwrap();
        let dest = root.path().join("a/b/stub.png");
        super::write_file(&dest, b"stub").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"stub");
        let blocked = super::write_file(&dest.join("below"), b"stub").unwrap_err();
        assert!(blocked.to_string().starts_with("create `"));
        for folder in [root.path(), std::path::Path::new("/")] {
            let refused = super::write_file(folder, b"stub").unwrap_err();
            assert!(refused.to_string().starts_with("write `"));
        }
    }

    /// The origin comes from the flag, then the environment; a blank one is refused.
    #[test]
    fn the_public_origin_falls_back_to_the_environment() {
        std::env::set_var("NAVIGATOR_ASSET_BASE_URL", "https://assets.example.test");
        let resolved =
            |flag: Option<&str>| super::resolve_public_origin(flag.map(str::to_owned), "verify");
        assert_eq!(resolved(None).unwrap(), "https://assets.example.test");
        assert_eq!(
            resolved(Some("http://127.0.0.1")).unwrap(),
            "http://127.0.0.1"
        );
        assert_eq!(resolved(Some(" ")), Err(2));
        std::env::remove_var("NAVIGATOR_ASSET_BASE_URL");
        assert_eq!(resolved(None), Err(2));
    }

    /// Every object an upload command writes lands in the bucket it names,
    /// and a storage refusal is the command's exit code.
    #[test]
    fn each_upload_command_writes_its_objects_and_reports_a_refusal() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(wiremock::matchers::path_regex(
                "^(/upload)?/storage/v1/b/fixture/o",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "selfLink": "http://localhost/", "mediaLink": "http://localhost/",
                "name": "fixture", "id": "fixture", "bucket": "fixture",
                "generation": "1", "metageneration": "1", "size": "1",
            })))
            .mount(&server)
            .await;
            server
        });
        let images = tempfile::tempdir().unwrap();
        std::fs::write(images.path().join("hero-480w.jpg"), b"synthetic").unwrap();
        let family = BUCKET_FONT_FAMILIES[0];
        let faces = tempfile::tempdir().unwrap();
        for face in family.files() {
            std::fs::write(faces.path().join(face), b"synthetic").unwrap();
        }
        let desktop = tempfile::tempdir().unwrap();
        for face in super::GORP_OTF_FILES {
            std::fs::write(desktop.path().join(face), b"synthetic").unwrap();
        }
        let run = |bucket: &str| {
            let bucket = || Some(bucket.to_owned());
            [
                upload_to(images.path(), bucket(), Some(server.uri())),
                upload_fonts_to(faces.path(), bucket(), family, Some(server.uri())),
                upload_desktop_fonts_to(desktop.path(), bucket(), Some(server.uri())),
            ]
        };
        assert_eq!(run("fixture"), [ExitCode::SUCCESS; 3]);
        let written = runtime
            .block_on(server.received_requests())
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .map(|request| format!("{} {}", request.url, String::from_utf8_lossy(&request.body)))
            .collect::<Vec<_>>();
        assert_eq!(written.len(), 2 + family.files().count());
        assert!(written.iter().any(|sent| sent.contains("hero-480w.jpg")));
        assert_eq!(run("refused"), [ExitCode::from(2); 3]);
    }

    /// A bucket that refuses reads stops the commands that read it. A listed
    /// object that cannot be fetched is named.
    #[test]
    fn a_bucket_that_refuses_reads_fails_pull_and_orphans() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (server, storage) = runtime.block_on(refusing_bucket());
        let _restore = crate::test_env::RestoreEnv::of(["NAVIGATOR_STORAGE_ENDPOINT"]);
        std::env::set_var("NAVIGATOR_STORAGE_ENDPOINT", server.uri());
        let content = content_dir_referencing("img/demo/hero.png");
        let out = TempDir::new().unwrap();
        let bucket = || Some("example-assets".to_owned());
        assert_eq!(run_orphans(content.path(), bucket()), ExitCode::from(2));
        assert_eq!(run_pull(out.path(), bucket()), ExitCode::from(2));
        let key = "img/demo/hero.png";
        runtime.block_on(
            Mock::given(method("GET"))
                .and(path("/storage/v1/b/example-assets/o"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "kind": "storage#objects",
                    "items": [{
                        "kind": "storage#object", "name": key, "bucket": "example-assets",
                        "selfLink": "http://example.com/o", "mediaLink": "http://example.com/m",
                        "id": "example-assets/o/1", "generation": "1", "metageneration": "1",
                        "size": "4"
                    }]
                })))
                .with_priority(1)
                .mount(&server),
        );
        let error = runtime
            .block_on(download(&storage, out.path()))
            .unwrap_err();
        assert_eq!(error.to_string(), format!("download `{key}`"));
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    }

    /// With no usable Google identity the bucket never opens, and the command says so.
    #[test]
    fn a_bucket_that_cannot_be_opened_fails_before_any_work_runs() {
        let _restore =
            crate::test_env::RestoreEnv::of(["PATH", "GOOGLE_APPLICATION_CREDENTIALS_JSON"]);
        let root = TempDir::new().unwrap();
        std::env::set_var("PATH", root.path());
        std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS_JSON", "not a credential");
        fs::write(root.path().join("hero.png"), b"png").unwrap();
        assert_eq!(
            run_upload(root.path(), Some("example-assets".to_owned())),
            ExitCode::from(2)
        );
        let error = verify_required_public_assets_bucket(root.path(), "example-assets")
            .unwrap_err()
            .to_string();
        assert_eq!(error, "open public assets bucket `gs://example-assets`");
    }

    /// A folder the walk cannot open is an error, never a smaller upload.
    #[tokio::test]
    async fn an_unreadable_folder_stops_every_walk() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = TempDir::new().unwrap();
        let storage = FsStorage::new(root.path().join("store")).await.unwrap();
        let tree = root.path().join("tree");
        let closed = tree.join("closed");
        fs::create_dir_all(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let uploaded = upload(&storage, &tree).await.unwrap_err().to_string();
        let scanned = content_image_refs(&tree).unwrap_err().to_string();
        let packed = build_gorp_otf_zip(&closed).unwrap_err().to_string();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(uploaded, format!("walk `{}`", tree.display()));
        assert_eq!(scanned, format!("walk `{}`", tree.display()));
        assert_eq!(packed, format!("read `{}`", closed.display()));
    }

    /// A font whose name is not UTF-8 cannot be a ZIP entry. Only Linux file systems store one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_desktop_font_with_a_non_utf8_name_is_refused() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = TempDir::new().unwrap();
        stage_full_gorp_family(dir.path());
        fs::write(
            dir.path().join(std::ffi::OsStr::from_bytes(b"\xff.otf")),
            b"face",
        )
        .unwrap();
        let error = build_gorp_otf_zip(dir.path()).unwrap_err().to_string();
        assert!(error.starts_with("non-UTF-8 font name"), "{error}");
    }

    #[test]
    fn only_embedded_markdown_contributes_image_references() {
        use include_dir::{Dir, DirEntry, File};
        static ENTRIES: [DirEntry<'static>; 3] = [
            DirEntry::File(File::new("deck.md", b"![a](img/demo/a.png)")),
            DirEntry::File(File::new("notes.txt", b"![b](img/demo/b.png)")),
            DirEntry::File(File::new("broken.md", b"\xff![c](img/demo/c.png)")),
        ];
        let mut refs = BTreeSet::new();
        super::embedded_content_image_refs(&Dir::new("", &ENTRIES), &mut refs);
        assert_eq!(refs, BTreeSet::from(["img/demo/a.png".to_owned()]));
    }

    /// An origin that rejects `HEAD` and then goes away is unknown, not missing.
    #[tokio::test]
    async fn an_origin_lost_between_head_and_get_is_an_unknown_answer() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/img/a.png", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 1024];
            let read = stream.read(&mut request).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 405 Method Not Allowed\r\nconnection: close\r\ncontent-length: 0\r\n\r\n",
                )
                .unwrap();
            // The next connection is dropped unanswered.
            drop(stream);
            drop(listener.accept());
            request[..read].starts_with(b"HEAD ")
        });
        let error = asset_exists(&reqwest::Client::new(), &url)
            .await
            .unwrap_err()
            .to_string();
        assert!(served.join().unwrap());
        assert_eq!(error, format!("GET {url}"));
    }
}
