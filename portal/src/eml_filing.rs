//! Filing a raw `.eml` as a matter Communication — the `POST
//! /app/api/projects/{id}/mail/eml` door's parsing half.
//!
//! The caller supplies bytes it already has (a saved copy, a downloaded
//! export), so no per-machine Gmail OAuth grant is involved: the door parses
//! the MIME here and files the message through the same
//! `(channel, source_ref)` idempotent ingest every email Communication uses.
//! The handler decides direction from the Firm's own addresses, on the sender
//! and on every recipient ([`header_addresses`]).

/// Reasons a raw `.eml` cannot file.
#[derive(Debug, thiserror::Error)]
pub enum EmlParseError {
    #[error("the bytes are not a MIME email message")]
    NotMime,
    #[error("the .eml has no Date header")]
    NoDate,
    #[error("the .eml Date header is out of range")]
    BadDate,
    #[error("the .eml has no supported text body")]
    NoBody,
}

/// Compare the formatted From header used by reference filings with the mailbox.
#[must_use]
pub fn reference_sender_matches(from: &str, mailbox: &str) -> bool {
    let from = from.trim();
    let address = from
        .strip_suffix('>')
        .and_then(|value| value.rsplit_once('<'))
        .map_or(from, |(_, address)| address.trim());
    let mailbox = mailbox.trim();
    !mailbox.is_empty() && address.eq_ignore_ascii_case(mailbox)
}

/// The addresses in a formatted `To` or `Cc` header, each as `Name <a@b>` or
/// `a@b`. A comma inside a display name stays with the address it precedes.
#[must_use]
pub fn header_addresses(header: &str) -> Vec<String> {
    let mut addresses = Vec::new();
    let mut name = String::new();
    for piece in header.split(',') {
        if !name.is_empty() {
            name.push(',');
        }
        name.push_str(piece);
        if piece.contains('@') {
            addresses.push(std::mem::take(&mut name).trim().to_owned());
        }
    }
    addresses
}

/// One raw `.eml` parsed into everything filing needs. Pure, so the door's
/// tests and the handler agree on shape by construction.
pub struct ParsedEml {
    /// The message's own reference — Message-ID without the angle brackets,
    /// else a content digest — that the source reference and attachment
    /// slugs derive from.
    pub message_ref: String,
    /// External id the communication dedupes on: `eml:` plus the Message-ID
    /// (angle brackets dropped), or a content digest for messages that never
    /// carried one.
    pub source_ref: String,
    /// `inbound`, unless the optional mailbox matches `From`; the handler
    /// settles it against the Firm's own addresses.
    pub direction: &'static str,
    /// `From` header text, `Name <a@b>` when a display name is present.
    pub from: String,
    /// `To` header text, same shape.
    pub to: String,
    /// `Cc` header text, same shape.
    pub cc: String,
    pub subject: Option<String>,
    /// The Date header as an RFC 3339 instant (read as UTC).
    pub at: String,
    /// The message's trimmed plain-text body.
    pub body: String,
    /// Every attachment part, names and bytes included, except inline images.
    pub attachments: Vec<crate::inbound_email::InboundAttachment>,
    /// Filenames of the images the HTML body shows inline by `cid:` (a
    /// signature logo), which file nowhere.
    pub inline_images: Vec<String>,
}

/// Parse raw `.eml` bytes for filing. `mailbox`, when given, marks a message
/// from that address as outbound.
///
/// # Errors
///
/// [`EmlParseError`] when the bytes are not MIME, carry no Date header (or an
/// out-of-range one), or have no supported text body.
pub fn parse_eml(raw: &[u8], mailbox: Option<&str>) -> Result<ParsedEml, EmlParseError> {
    let message = mail_parser::MessageParser::default()
        .parse(raw)
        .ok_or(EmlParseError::NotMime)?;
    // A filing-able message always carries a From; bytes without one are not
    // an email at all (mail_parser coerces arbitrary text into a header-less
    // plain-text message).
    if message.from().is_none() {
        return Err(EmlParseError::NotMime);
    }
    let at = eml_sent_at(message.date())?;
    let body = message
        .body_text(0)
        .map(|body| crate::email_threads::strip_quoted(&body).trim().to_string())
        .unwrap_or_default();
    let from = address_text(message.from());
    let to = address_text(message.to());
    let cc = address_text(message.cc());
    let direction = match mailbox {
        Some(mailbox) if from_address(message.from()) == mailbox.trim().to_ascii_lowercase() => {
            "outbound"
        }
        _ => "inbound",
    };
    let message_ref = eml_message_ref(message.message_id(), raw);
    let html = message.body_html(0).unwrap_or_default();
    let (inline, attachments): (Vec<_>, Vec<_>) = message
        .attachments()
        .map(|part| {
            let filed = crate::inbound_email::inbound_attachment(&part);
            let shown = store::mail_attachments::is_shown_in_body(
                &filed.filename,
                &filed.content_type,
                filed.bytes.len(),
                part.is_inline(),
                part.content_id(),
                &html,
            );
            (shown, filed)
        })
        .partition(|(shown, _)| *shown);
    if body.is_empty() && attachments.is_empty() {
        return Err(EmlParseError::NoBody);
    }
    Ok(ParsedEml {
        message_ref: message_ref.clone(),
        source_ref: format!("eml:{message_ref}"),
        direction,
        from,
        to,
        cc,
        subject: message.subject().map(str::to_string),
        at,
        body,
        attachments: attachments.into_iter().map(|(_, part)| part).collect(),
        inline_images: inline.into_iter().map(|(_, part)| part.filename).collect(),
    })
}

/// The Date header converted from the sender's offset to UTC.
fn eml_sent_at(date: Option<mail_parser::DateTime>) -> Result<String, EmlParseError> {
    let date = date.ok_or(EmlParseError::NoDate)?;
    chrono::NaiveDate::from_ymd_opt(
        i32::from(date.year),
        u32::from(date.month),
        u32::from(date.day),
    )
    .and_then(|sent| {
        sent.and_hms_opt(
            u32::from(date.hour),
            u32::from(date.minute),
            u32::from(date.second),
        )
    })
    .and_then(|_| chrono::DateTime::from_timestamp(date.to_timestamp(), 0))
    .map(|sent| sent.to_rfc3339())
    .ok_or(EmlParseError::BadDate)
}

/// The message reference inside a filed `.eml`'s source reference: its
/// Message-ID without the angle brackets, else a content digest for messages
/// that never carried one.
fn eml_message_ref(message_id: Option<&str>, bytes: &[u8]) -> String {
    use sha2::Digest as _;
    if let Some(id) = message_id.map(str::trim).filter(|id| !id.is_empty()) {
        return id.trim_matches(['<', '>']).to_string();
    }
    let digest = sha2::Sha256::digest(bytes);
    format!(
        "sha256:{:02x}",
        digest
            .iter()
            .take(8)
            .fold(0u128, |acc, b| (acc << 8) | u128::from(*b))
    )
}

/// `From`/`To` as the filed Communication shows them: `Name <a@b>` when the
/// message carries a display name, the bare address otherwise.
fn address_text(address: Option<mail_parser::AddressList<'_>>) -> String {
    address.map_or_else(String::new, |list| {
        list.mailboxes()
            .map(mailbox_text)
            .collect::<Vec<_>>()
            .join(", ")
    })
}

fn mailbox_text(mailbox: mail_parser::Mailbox<'_>) -> String {
    match (mailbox.name(), mailbox.address()) {
        (Some(name), Some(address)) => format!("{name} <{address}>"),
        (Some(name), None) => name.to_string(),
        (None, Some(address)) => address.to_string(),
        (None, None) => String::new(),
    }
}

/// The bare lowercase address of a header's first recipient — what a
/// `mailbox` match compares against.
fn from_address(address: Option<mail_parser::AddressList<'_>>) -> String {
    address
        .and_then(|list| {
            list.mailboxes()
                .find_map(|mailbox| mailbox.address().map(str::to_ascii_lowercase))
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mailbox_shows_whichever_part_the_message_carries() {
        for (raw, shown) in [
            ("Aries <aries@example.com>", "Aries <aries@example.com>"),
            ("aries@example.com", "aries@example.com"),
            ("Aries <>", "Aries"),
            ("<>", ""),
        ] {
            let raw = format!("From: aries@example.com\r\nTo: {raw}\r\n\r\nHi\r\n");
            let message = mail_parser::MessageParser::default()
                .parse(raw.as_bytes())
                .unwrap();
            assert_eq!(super::address_text(message.to()), shown);
        }
    }

    #[test]
    fn header_addresses_keep_a_comma_inside_a_display_name() {
        assert_eq!(
            header_addresses("Example, Pat <pat@example.test>, desk@example.test"),
            ["Example, Pat <pat@example.test>", "desk@example.test"]
        );
        assert!(header_addresses("").is_empty());
    }

    const PLAIN: &str = "Message-ID: <abc-123@example.test>\r\n\
From: Client <client@example.test>\r\n\
To: lawyer@neonlaw.test\r\n\
Subject: Retainer questions\r\n\
Date: Fri, 30 Oct 2026 14:03:00 +0000\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Can I sign electronically?\r\n";

    #[test]
    fn a_cid_image_the_html_shows_is_inline_and_files_nowhere() {
        let raw = "Message-ID: <inline-1@example.test>\r\n\
From: client@example.test\r\n\
To: Front Desk <>\r\n\
Subject: Logo\r\n\
Date: Fri, 30 Oct 2026 14:03:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>Signed copy attached.</p><img src=\"cid:logo-1\">\r\n\
--b\r\n\
Content-Type: image/png; name=\"logo.png\"\r\n\
Content-ID: <logo-1>\r\n\
Content-Disposition: inline; filename=\"logo.png\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0KGgo=\r\n\
--b\r\n\
Content-Type: image/png; name=\"scan.png\"\r\n\
Content-ID: <scan-1>\r\n\
Content-Disposition: attachment; filename=\"scan.png\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
iVBORw0KGgo=\r\n\
--b--\r\n";
        let parsed = parse_eml(raw.as_bytes(), None).unwrap();
        assert_eq!(parsed.inline_images, vec!["logo.png".to_string()]);
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.from, "client@example.test");
    }

    #[test]
    fn bytes_without_a_from_header_are_not_an_email() {
        let raw = PLAIN.replace("From: Client <client@example.test>\r\n", "");
        assert!(matches!(
            parse_eml(raw.as_bytes(), None),
            Err(EmlParseError::NotMime)
        ));
    }

    #[test]
    fn reference_filing_matches_the_address_not_the_display_name() {
        assert!(reference_sender_matches(
            "Lawyer <Lawyer@Example.test>",
            " lawyer@example.test "
        ));
        assert!(!reference_sender_matches(
            "lawyer@example.test <other@example.test>",
            "lawyer@example.test"
        ));
    }

    #[test]
    fn filing_uses_only_the_messages_own_text() {
        let raw = PLAIN.replace(
            "Can I sign electronically?",
            "Can I sign electronically?\r\n-- \r\nSignature\r\nOn Friday wrote:\r\n> quoted history",
        );
        let parsed = parse_eml(raw.as_bytes(), None).unwrap();
        assert_eq!(parsed.body, "Can I sign electronically?");
        assert!(!parsed.body.contains("Signature"));
        assert!(!parsed.body.contains("quoted history"));
    }

    #[test]
    fn a_plain_eml_parses_with_its_headers_and_eml_scoped_source_ref() {
        let parsed = parse_eml(PLAIN.as_bytes(), None).expect("a plain .eml parses");
        assert_eq!(parsed.direction, "inbound");
        assert_eq!(parsed.from, "Client <client@example.test>");
        assert_eq!(parsed.to, "lawyer@neonlaw.test");
        assert_eq!(parsed.subject.as_deref(), Some("Retainer questions"));
        assert_eq!(parsed.at, "2026-10-30T14:03:00+00:00");
        assert_eq!(parsed.body, "Can I sign electronically?");
        assert_eq!(parsed.source_ref, "eml:abc-123@example.test");
        assert!(parsed.attachments.is_empty());
    }

    #[test]
    fn filing_converts_the_sender_offset_to_utc() {
        let raw = PLAIN.replace("30 Oct 2026 14:03:00 +0000", "30 Oct 2026 02:03:00 +0800");
        let parsed = parse_eml(raw.as_bytes(), None).expect("a dated .eml parses");
        assert_eq!(parsed.at, "2026-10-29T18:03:00+00:00");
    }

    #[test]
    fn the_firm_mailbox_marks_a_message_outbound() {
        let parsed =
            parse_eml(PLAIN.as_bytes(), Some("counsel@neonlaw.test")).expect("a plain .eml parses");
        assert_eq!(parsed.direction, "inbound", "the sender is not the mailbox");
        let parsed =
            parse_eml(PLAIN.as_bytes(), Some("CLIENT@example.test")).expect("a plain .eml parses");
        assert_eq!(
            parsed.direction, "outbound",
            "the match is case-insensitive"
        );
    }

    #[test]
    fn a_message_without_a_message_id_dedupes_on_a_content_digest() {
        const NO_ID: &str = "From: client@example.test\r\n\
To: lawyer@neonlaw.test\r\n\
Date: Fri, 30 Oct 2026 14:03:00 +0000\r\n\
Content-Type: text/plain\r\n\
\r\n\
Hello\r\n";
        let parsed = parse_eml(NO_ID.as_bytes(), None).expect("parses without a Message-ID");
        let expected = {
            use sha2::Digest as _;
            let digest = sha2::Sha256::digest(NO_ID.as_bytes());
            format!(
                "eml:sha256:{:02x}",
                digest
                    .iter()
                    .take(8)
                    .fold(0u128, |acc, b| (acc << 8) | u128::from(*b))
            )
        };
        assert_eq!(parsed.source_ref, expected);
    }

    #[test]
    fn non_mime_bytes_no_body_and_no_date_are_named_failures() {
        const NO_BODY: &str = "From: client@example.test\r\n\
To: lawyer@neonlaw.test\r\n\
Subject: Empty\r\n\
Date: Fri, 30 Oct 2026 14:03:00 +0000\r\n\
Content-Type: text/plain\r\n\
\r\n\
   \r\n";
        const NO_DATE: &str = "From: client@example.test\r\n\
To: lawyer@neonlaw.test\r\n\
Content-Type: text/plain\r\n\
\r\n\
Hello\r\n";
        assert!(matches!(
            parse_eml(b"not a MIME message", None),
            Err(EmlParseError::NotMime)
        ));
        assert!(matches!(
            parse_eml(NO_BODY.as_bytes(), None),
            Err(EmlParseError::NoBody)
        ));
        assert!(matches!(
            parse_eml(NO_DATE.as_bytes(), None),
            Err(EmlParseError::NoDate)
        ));
    }

    #[test]
    fn attachment_parts_carry_names_and_bytes() {
        const WITH_ATTACHMENT: &str = "From: client@example.test\r\n\
To: lawyer@neonlaw.test\r\n\
Subject: The signed order\r\n\
Date: Fri, 30 Oct 2026 14:03:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"BOUND\"\r\n\
\r\n\
--BOUND\r\n\
Content-Type: text/plain\r\n\
\r\n\
See the attached order.\r\n\
--BOUND\r\n\
Content-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"order.pdf\"\r\n\
\r\n\
%PDF-1.4\r\n\
--BOUND--\r\n";
        let parsed = parse_eml(WITH_ATTACHMENT.as_bytes(), None).expect("a multipart .eml parses");
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "order.pdf");
        assert_eq!(parsed.attachments[0].content_type, "application/pdf");
        assert_eq!(parsed.attachments[0].bytes, b"%PDF-1.4");
        let attachment_only = WITH_ATTACHMENT.replace("See the attached order.", "");
        let parsed =
            parse_eml(attachment_only.as_bytes(), None).expect("an attachment-only message files");
        assert!(parsed.body.is_empty());
        assert_eq!(parsed.attachments[0].filename, "order.pdf");
    }
}
