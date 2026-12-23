use super::{CourtNotice, CourtRule, ReceiptKind};

const RULE: &str = "odyssey_efiling";
const SAN_LUIS_OBISPO: CourtRule = CourtRule {
    jurisdiction: "CA",
    state: None,
    court: "san_luis_obispo_superior_court",
    forums: &[
        "san_luis_obispo_superior_court",
        "san luis obispo superior court",
        "superior court of california, county of san luis obispo",
    ],
    name: RULE,
};
const CLARK_NV: CourtRule = CourtRule {
    jurisdiction: "NV",
    state: None,
    court: "eighth_judicial_district_court",
    forums: &[
        "eighth_judicial_district_court",
        "eighth judicial district court",
        "clark county - district court",
    ],
    name: RULE,
};

fn state(body: &str) -> Option<&'static str> {
    let mut california = false;
    let mut nevada = false;
    for line in body.lines() {
        let line = line.trim().to_ascii_lowercase();
        california |= line.starts_with("california efiling disclaimer:");
        nevada |= line.starts_with("nevada efiling disclaimer:");
        for url in line.split_whitespace().filter_map(|word| {
            url::Url::parse(word.trim_matches(['<', '>', '(', ')', '[', ']', '"'])).ok()
        }) {
            california |=
                url.scheme() == "https" && url.host_str() == Some("california-efm.tylertech.cloud");
            nevada |=
                url.scheme() == "https" && url.host_str() == Some("nevada-efm.tylertech.cloud");
        }
    }
    match (california, nevada) {
        (true, false) => Some("CA"),
        (false, true) => Some("NV"),
        _ => None,
    }
}

fn forum(body: &str) -> Option<String> {
    let details = body
        .lines()
        .skip_while(|line| !line.trim().eq_ignore_ascii_case("Filing Details"))
        .skip(1)
        .take_while(|line| {
            let line = line.trim();
            !["Fee Details", "Document Details"]
                .iter()
                .any(|heading| line.eq_ignore_ascii_case(heading))
        });
    let mut courts = details.filter_map(|line| {
        let (label, value) = line.trim().split_once(':')?;
        label
            .eq_ignore_ascii_case("Court")
            .then(|| value.trim().to_ascii_lowercase())
    });
    courts
        .next()
        .filter(|first| courts.all(|court| &court == first))
}

fn docket_from_subject(subject: &str, court: &str) -> Option<String> {
    let subject = subject.to_ascii_uppercase();
    let (_, rest) = subject.split_once("CASE NO. ")?;
    let docket = rest
        .split_ascii_whitespace()
        .next()?
        .trim_end_matches([',', ';', '.']);
    let valid = match (court, docket.as_bytes()) {
        ("san_luis_obispo_superior_court", [a, b, b'C', b'V', b'-', serial @ ..]) => {
            a.is_ascii_digit()
                && b.is_ascii_digit()
                && serial.len() == 4
                && serial.iter().all(u8::is_ascii_digit)
        }
        (
            "eighth_judicial_district_court",
            [b'A'..=b'D', b'-', a, b, b'-', s1, s2, s3, s4, s5, s6, b'-', suffix],
        ) => {
            [a, b, s1, s2, s3, s4, s5, s6]
                .into_iter()
                .all(u8::is_ascii_digit)
                && suffix.is_ascii_uppercase()
        }
        _ => false,
    };
    valid.then(|| docket.to_owned())
}

pub(super) fn notice(subject: &str, body: &str) -> CourtNotice {
    let jurisdiction = state(body).unwrap_or_default();
    let forum = forum(body);
    let rule = match (jurisdiction, forum.as_deref()) {
        ("CA", Some("slo - civil")) => SAN_LUIS_OBISPO,
        ("NV", Some("clark county - district court")) => CLARK_NV,
        _ => CourtRule {
            jurisdiction,
            state: None,
            court: "unmapped",
            forums: &[],
            name: RULE,
        },
    };
    let kind = match subject
        .split_ascii_whitespace()
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("submitted") => ReceiptKind::Submitted,
        Some("accepted") => ReceiptKind::Accepted,
        Some("rejected") => ReceiptKind::Rejected,
        Some("served") => ReceiptKind::Served,
        _ => ReceiptKind::Unknown,
    };
    CourtNotice {
        rule,
        kind: Some(kind),
        docket_number: docket_from_subject(subject, rule.court),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_sender_notice_needs_the_state_and_court_to_extract_a_docket() {
        let california = notice(
            "Submitted Filing Notification for Case No. 00CV-0000 (Party A vs Party B)",
            "Need help? https://california-efm.tylertech.cloud/ofsweb\nFiling Details\n  Court: SLO - Civil\nFee Details",
        );
        assert_eq!(california.rule.jurisdiction, "CA");
        assert_eq!(california.rule.court, SAN_LUIS_OBISPO.court);
        assert_eq!(california.docket_number.as_deref(), Some("00CV-0000"));
        assert_eq!(california.kind, Some(ReceiptKind::Submitted));

        let nevada = notice(
            "Accepted Filing Notification for Case No. D-00-000000-A",
            "Filing Details\n  Court: Clark County - District Court\nNevada EFiling Disclaimer: Public notice.",
        );
        assert_eq!(nevada.rule.jurisdiction, "NV");
        assert_eq!(nevada.rule.court, CLARK_NV.court);
        assert_eq!(nevada.docket_number.as_deref(), Some("D-00-000000-A"));
        assert_eq!(nevada.kind, Some(ReceiptKind::Accepted));
    }

    #[test]
    fn an_unmapped_court_keeps_its_state_without_a_case_lookup() {
        let subject = "Rejected Filing Notification for Case No. 00CV-0000";
        let ca = "California EFiling Disclaimer: Public notice.";
        let details = "Filing Details\nCourt: Synthetic Unknown Court";
        let unknown_court = notice(subject, &format!("{ca}\n{details}"));
        assert_eq!(unknown_court.rule.jurisdiction, "CA");
        assert_eq!(unknown_court.rule.court, "unmapped");
        assert!(unknown_court.docket_number.is_none());

        let mismatched_court = notice(
            subject,
            &format!("{ca}\nFiling Details\nCourt: Clark County - District Court"),
        );
        assert_eq!(mismatched_court.rule.court, "unmapped");
        assert!(mismatched_court.docket_number.is_none());

        let lookalike_host = notice(
            subject,
            "https://california-efm.tylertech.cloud.example.test\nFiling Details\nCourt: SLO - Civil",
        );
        assert!(lookalike_host.rule.jurisdiction.is_empty());
        assert!(lookalike_host.docket_number.is_none());
    }

    #[test]
    fn a_served_or_unknown_notice_names_its_kind_and_two_courts_name_none() {
        let served = notice("Served filing", "");
        assert_eq!(served.kind, Some(ReceiptKind::Served));
        assert_eq!(notice("Synthetic", "").kind, Some(ReceiptKind::Unknown));
        let details = |second: &str| {
            format!("Filing Details\n  Court: SLO - Civil\n  Court: {second}\nFee Details")
        };
        assert_eq!(
            forum(&details("SLO - Civil")).as_deref(),
            Some("slo - civil")
        );
        assert_eq!(forum(&details("Another Court")), None);
    }
}
