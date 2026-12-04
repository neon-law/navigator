//! Saved eFileNV service notices with PDFs already attached.

use std::sync::Arc;

use chrono::NaiveDate;
use mail_parser::MessageParser;

pub(super) struct ServiceNotice {
    pub case_number: String,
    pub received_on: Option<NaiveDate>,
    pub title: String,
    pub attachments: Vec<Arc<[u8]>>,
}

pub(super) fn parse(raw: &[u8]) -> Option<ServiceNotice> {
    let message = MessageParser::default().parse(raw)?;
    let subject = message.subject()?.trim();
    if !subject
        .to_ascii_lowercase()
        .starts_with("notification of service")
    {
        return None;
    }
    let body = message.body_text(0)?;
    let provider = subject.to_ascii_lowercase().contains("efilenv")
        || body.to_ascii_lowercase().contains("efilenv")
        || message
            .from()
            .and_then(|from| from.first())
            .and_then(|from| from.address())
            .and_then(|address| address.rsplit_once('@'))
            .is_some_and(|(_, domain)| {
                let domain = domain.to_ascii_lowercase();
                domain == "tylerhost.net"
                    || domain.ends_with(".tylerhost.net")
                    || domain == "tylertech.cloud"
                    || domain.ends_with(".tylertech.cloud")
            });
    if !provider {
        return None;
    }
    let fields = crate::projects::efiling::labelled_fields(&body);
    let field = |labels: &[&str]| {
        fields
            .iter()
            .find(|(label, _)| labels.contains(&label.as_str()))
            .map(|(_, value)| value.clone())
    };
    let case_number = field(&["case number", "case no.", "case no", "case #"])?;
    let title = field(&["filing description", "document title", "filing code"])
        .unwrap_or_else(|| "Notification of Service".into());
    let received_on = message.date().and_then(|date| {
        NaiveDate::from_ymd_opt(
            i32::from(date.year),
            u32::from(date.month),
            u32::from(date.day),
        )
    });
    let attachments = message
        .attachments()
        .filter_map(|part| {
            let bytes = part.decoded();
            super::ingest::is_pdf(&bytes).then(|| Arc::from(bytes.into_owned()))
        })
        .collect();
    Some(ServiceNotice {
        case_number,
        received_on,
        title,
        attachments,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::parse;

    pub(crate) const NOTICE: &str = concat!(
        "From: clerk@example.test\r\n",
        "Date: Fri, 04 Dec 2026 10:00:00 -0800\r\n",
        "Subject: Notification of Service - eFileNV\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=notice\r\n\r\n",
        "--notice\r\nContent-Type: text/plain\r\n\r\n",
        "Case Number: D-26-000001-D\r\n",
        "Filing Description: Notice of Hearing\r\n",
        "--notice\r\nContent-Type: application/pdf\r\n",
        "Content-Disposition: attachment; filename=synthetic.pdf\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\n",
        "JVBERi0xLjQK\r\n--notice--\r\n",
    );

    #[test]
    fn a_service_notice_names_the_case_and_carries_its_pdf_without_a_number() {
        let notice = parse(NOTICE.as_bytes()).unwrap();
        assert_eq!(notice.case_number, "D-26-000001-D");
        assert_eq!(notice.title, "Notice of Hearing");
        assert_eq!(notice.attachments[0].as_ref(), b"%PDF-1.4\n");
        let unrelated = NOTICE.replace(" - eFileNV", "");
        assert!(parse(unrelated.as_bytes()).is_none());
    }
}
