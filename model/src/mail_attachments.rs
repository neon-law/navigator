//! How an inbound email attachment is named and screened before it is filed
//! as a matter document.
//!
//! Every filed row needs a slug — `project gate --check` fails a Project on
//! any live row without one — and a slug's file name must follow the
//! `YYYY.MM.DD_name.ext` convention (`C004`), because `project sync` writes
//! the bytes under it. Signature logos and other inline images ride on every
//! message of a thread; they are not documents, and filing them buries the
//! real attachments under copies of one logo.

use chrono::NaiveDate;

/// The provenance identifier shared by an RFC 822 message's filed attachments.
#[must_use]
pub fn eml_provenance_id(message_ref: &str) -> String {
    message_ref
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Suffixes in the Project scaffold gitignore that match a path component in
/// any directory (`*.local`, `*.pdf`, `*.docx`).
const GITIGNORED_COMPONENT_SUFFIXES: [&str; 3] = [".local", ".pdf", ".docx"];

/// The `Emails/` folder segment for `message_ref`.
///
/// The stored filename keeps [`eml_provenance_id`], dots included, so a refile
/// still finds the same document. A segment whose name matches the scaffold
/// gitignore is never committed, so those segments replace `.` with `-` and
/// append a short digest of the provenance id. Two Message-IDs that differ
/// only by `.` stay in different folders.
#[must_use]
pub fn eml_directory_segment(message_ref: &str) -> String {
    let id = eml_provenance_id(message_ref);
    if !gitignored_path_component(&id) {
        return id;
    }
    let safe = id.replace('.', "-");
    let digest = crate::documents::sha256_hex(id.as_bytes());
    let short = digest
        .get(..8)
        .expect("invariant: sha256 hex is 64 characters");
    format!("{safe}-{short}")
}

fn gitignored_path_component(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    GITIGNORED_COMPONENT_SUFFIXES
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// The largest image still read as a signature or inline graphic whatever
/// its name. A scan or photo of a document is far larger.
pub const INLINE_IMAGE_MAX_BYTES: usize = 32 * 1024;

const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "bmp", "webp", "tif"];

/// The attachment's base name, never blank, carrying an extension
/// (`.bin` when it has none), so it can back a slug.
#[must_use]
pub fn filename_with_extension(filename: &str) -> String {
    let base = filename
        .rsplit(['/', '\\'])
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("attachment");
    match base.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => base.to_string(),
        _ => format!("{base}.bin"),
    }
}

/// The name of an attachment part that carries none, from its media type: a
/// meeting request is `invite.ics`, any other part `attachment` with its
/// type's extension, and `.bin` only when the type is unknown.
#[must_use]
pub fn unnamed_part_filename(content_type: &str) -> &'static str {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match essence.as_str() {
        "text/calendar" => "invite.ics",
        "application/pdf" => "attachment.pdf",
        "application/msword" => "attachment.doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            "attachment.docx"
        }
        "application/vnd.ms-excel" => "attachment.xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "attachment.xlsx",
        "application/zip" => "attachment.zip",
        "message/rfc822" => "attachment.eml",
        "image/png" => "attachment.png",
        "image/jpeg" | "image/jpg" => "attachment.jpg",
        "image/gif" => "attachment.gif",
        "image/tiff" => "attachment.tif",
        "text/plain" => "attachment.txt",
        "text/html" => "attachment.html",
        "text/csv" => "attachment.csv",
        _ => "attachment.bin",
    }
}

/// The deterministic slug for part `index` of the message `message_id`,
/// received on `received_on`: `mail/<message_id>/<YYYY.MM.DD>_<name>-<index>.<ext>`.
/// `filename` should already carry its extension
/// ([`filename_with_extension`]); the extension keeps its case, because a
/// committed pointer's name follows the stored filename's.
#[must_use]
pub fn slug(message_id: &str, index: usize, filename: &str, received_on: NaiveDate) -> String {
    let filename = filename_with_extension(filename);
    let (stem, extension) = filename
        .rsplit_once('.')
        .unwrap_or((filename.as_str(), "bin"));
    let name = rules::c004::name_slug(stem).unwrap_or_else(|| "attachment".to_string());
    format!(
        "mail/{message_id}/{}_{name}-{index}.{extension}",
        received_on.format("%Y.%m.%d")
    )
}

/// True when the attachment reads as a signature logo or inline image
/// rather than a document: an image named the way mail clients name inline
/// parts (`image.png`, `image001.png`, `Outlook-…`, `…signature…`,
/// `…logo…`), or any image no larger than [`INLINE_IMAGE_MAX_BYTES`].
#[must_use]
pub fn is_inline_image(filename: &str, content_type: &str, size: usize) -> bool {
    let lower = filename.trim().to_ascii_lowercase();
    let (stem, extension) = lower.rsplit_once('.').unwrap_or((lower.as_str(), ""));
    let is_image = content_type
        .trim()
        .to_ascii_lowercase()
        .starts_with("image/")
        || IMAGE_EXTENSIONS.contains(&extension);
    if !is_image {
        return false;
    }
    let mail_client_name = stem
        .strip_prefix("image")
        .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
        || stem.starts_with("outlook-")
        || stem.contains("signature")
        || stem.contains("logo");
    mail_client_name || size <= INLINE_IMAGE_MAX_BYTES
}

/// True for an image part the message body displays rather than carries: one
/// the HTML shows by `cid:`, or one the sender marked inline that also reads
/// as a logo or signature graphic ([`is_inline_image`]). An image sent as an
/// attachment is a document however small it is.
#[must_use]
pub fn is_shown_in_body(
    filename: &str,
    content_type: &str,
    size: usize,
    marked_inline: bool,
    content_id: Option<&str>,
    html: &str,
) -> bool {
    if !content_type.to_ascii_lowercase().starts_with("image/") {
        return false;
    }
    content_id.is_some_and(|id| html.contains(&format!("cid:{id}")))
        || (marked_inline && is_inline_image(filename, content_type, size))
}

#[cfg(test)]
mod tests {
    use super::{
        eml_directory_segment, eml_provenance_id, filename_with_extension, is_inline_image,
        is_shown_in_body, slug, unnamed_part_filename, INLINE_IMAGE_MAX_BYTES,
    };
    use chrono::NaiveDate;

    #[test]
    fn a_message_id_host_git_would_hide_names_a_trackable_folder() {
        let hidden = "server.root.local";
        let segment = eml_directory_segment(hidden);
        assert_eq!(segment, "server-root-local-053d0696");
        assert_ne!(segment, eml_directory_segment("server-root-local"));
        assert_eq!(
            eml_directory_segment("signing-1@example.test"),
            eml_provenance_id("signing-1@example.test")
        );
        let upper = eml_directory_segment("Server.ROOT.LOCAL");
        assert!(
            !upper.to_ascii_lowercase().ends_with(".local") && !upper.contains('.'),
            "{upper}"
        );
    }

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 13).unwrap()
    }

    #[test]
    fn slug_names_the_message_and_part_and_follows_the_filename_convention() {
        let slug = slug("0193a", 2, "Signed Intake Form.PDF", day());
        assert_eq!(slug, "mail/0193a/2026.11.13_signed-intake-form-2.PDF");
        let name = slug.rsplit('/').next().unwrap();
        assert!(rules::c004::is_conventional_filename(name), "{name}");
    }

    #[test]
    fn slug_survives_names_with_nothing_to_keep() {
        assert_eq!(
            slug("m", 0, "", day()),
            "mail/m/2026.11.13_attachment-0.bin"
        );
        assert_eq!(
            slug("m", 1, "???.pdf", day()),
            "mail/m/2026.11.13_attachment-1.pdf"
        );
    }

    #[test]
    fn filename_gains_an_extension_only_when_it_has_none() {
        assert_eq!(filename_with_extension("letter.pdf"), "letter.pdf");
        assert_eq!(filename_with_extension("notes"), "notes.bin");
        assert_eq!(filename_with_extension(" "), "attachment.bin");
        assert_eq!(filename_with_extension("dir/.hidden"), ".hidden.bin");
        assert_eq!(filename_with_extension("C:\\scan.tif"), "scan.tif");
    }

    #[test]
    fn an_unnamed_part_is_named_from_its_media_type() {
        for (content_type, expected) in [
            ("text/calendar", "invite.ics"),
            ("Text/Calendar; method=REQUEST", "invite.ics"),
            ("application/pdf", "attachment.pdf"),
            ("message/rfc822", "attachment.eml"),
            ("image/png", "attachment.png"),
            ("image/jpeg", "attachment.jpg"),
            ("text/plain", "attachment.txt"),
            ("application/octet-stream", "attachment.bin"),
            ("", "attachment.bin"),
        ] {
            assert_eq!(unnamed_part_filename(content_type), expected);
        }
    }

    #[test]
    fn mail_client_inline_names_are_inline_at_any_size() {
        let big = INLINE_IMAGE_MAX_BYTES * 10;
        for name in [
            "image.png",
            "image001.png",
            "Outlook-abc123.gif",
            "Email Signature.png",
            "firm-logo.jpg",
        ] {
            assert!(is_inline_image(name, "image/png", big), "{name}");
        }
    }

    #[test]
    fn small_images_are_inline_and_large_photos_are_documents() {
        assert!(is_inline_image("facebook.png", "image/png", 4_000));
        assert!(!is_inline_image(
            "damage-photo.jpg",
            "image/jpeg",
            2_000_000
        ));
        assert!(is_inline_image("icon", "IMAGE/GIF", 100));
        assert!(is_inline_image(
            "icon.webp",
            "application/octet-stream",
            100
        ));
    }

    #[test]
    fn documents_are_never_inline_however_small_or_named() {
        assert!(!is_inline_image(
            "signature-page.pdf",
            "application/pdf",
            10
        ));
        assert!(!is_inline_image("image001.docx", "application/msword", 10));
    }

    #[test]
    fn only_images_the_body_displays_are_left_out() {
        let shown = |name, mime, size, inline, id, html| {
            is_shown_in_body(name, mime, size, inline, id, html)
        };
        let html = "<img src=\"cid:logo-1\">";
        assert!(shown(
            "a.png",
            "image/png",
            90_000,
            false,
            Some("logo-1"),
            html
        ));
        assert!(shown("mark.png", "image/png", 900, true, None, ""));
        assert!(!shown("mark.png", "image/png", 900, false, None, ""));
        assert!(!shown(
            "photo.jpg",
            "image/jpeg",
            900_000,
            true,
            Some("x"),
            html
        ));
        assert!(!shown(
            "page.pdf",
            "application/pdf",
            900,
            true,
            Some("logo-1"),
            html
        ));
    }

    #[test]
    fn an_unnamed_word_document_keeps_its_word_extension() {
        assert_eq!(
            unnamed_part_filename("Application/vnd.openxmlformats-officedocument.wordprocessingml.document; charset=binary"),
            "attachment.docx"
        );
    }
}
