use super::{CourtNotice, CourtRule};

const NORTHERN_CALIFORNIA: CourtRule = CourtRule {
    jurisdiction: "US",
    state: Some("CA"),
    court: "northern_district_california",
    forums: &[
        "northern_district_california",
        "northern district of california",
        "u.s. district court, california northern district",
        "united states district court, northern district of california",
    ],
    name: "federal_cm_ecf",
};

const DELAWARE_BANKRUPTCY: CourtRule = CourtRule {
    jurisdiction: "US",
    state: Some("DE"),
    court: "delaware_bankruptcy_court",
    forums: &[
        "delaware_bankruptcy_court",
        "district of delaware bankruptcy court",
        "u.s. bankruptcy court, district of delaware",
        "united states bankruptcy court, district of delaware",
    ],
    name: "federal_cm_ecf",
};

pub(super) const PACER: CourtRule = CourtRule {
    jurisdiction: "US",
    state: None,
    court: "",
    forums: &[],
    name: "pacer_account",
};

fn subject_docket(subject: &str) -> Option<&str> {
    let remainder = subject
        .strip_prefix("Activity in Case ")
        .or_else(|| subject.strip_prefix("Ch-11 "))?;
    let docket = remainder.split_whitespace().next()?;
    let has_serial = docket
        .split('-')
        .any(|part| part.len() >= 4 && part.bytes().all(|byte| byte.is_ascii_digit()));
    (has_serial
        && docket.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && docket
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b':')))
    .then_some(docket)
}

fn registered_court(local: &str, domain: &str) -> Option<CourtRule> {
    if !crate::inbound_email::federal_notice_sender(local, domain) {
        return None;
    }
    match domain {
        "cand.uscourts.gov" => Some(NORTHERN_CALIFORNIA),
        "deb.uscourts.gov" => Some(DELAWARE_BANKRUPTCY),
        _ => None,
    }
}

pub(super) fn notice(from: &str, subject: &str, body: &str) -> Option<CourtNotice> {
    let address = crate::inbox::extract_addr(from).to_ascii_lowercase();
    let (local, domain) = address.rsplit_once('@')?;
    let rule = registered_court(local, domain)?;
    Some(court_notice(rule, subject, body))
}

fn court_notice(rule: CourtRule, subject: &str, body: &str) -> CourtNotice {
    let docket_number = store::nef::parse_text(body, &[])
        .ok()
        .map(|notice| notice.case_no)
        .or_else(|| subject_docket(subject).map(str::to_owned));
    CourtNotice {
        rule,
        kind: None,
        docket_number,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn federal_notice_paths_reuse_the_ordinary_nef_parser() {
        let district_rule = registered_court("ecf-cand", "cand.uscourts.gov").unwrap();
        let district = court_notice(
            district_rule,
            "Synthetic filing",
            "U.S. District Court\nCalifornia Northern District\nNotice of Electronic Filing\nCase Number: 0:00-cv-00001-ABC\nDocument Number: 1\nDocket Text: Synthetic filing.",
        );
        assert_eq!(district.rule.jurisdiction, "US");
        assert_eq!(district.rule.state, Some("CA"));
        assert_eq!(district.rule.court, NORTHERN_CALIFORNIA.court);
        assert_eq!(district.docket_number.as_deref(), Some("0:00-cv-00001-ABC"));

        let bankruptcy_rule = registered_court("debdb_ecf_reply", "deb.uscourts.gov").unwrap();
        let bankruptcy = court_notice(
            bankruptcy_rule,
            "Synthetic filing",
            "U.S. Bankruptcy Court\nDistrict of Delaware\nNotice of Electronic Filing\nCase Number: 00-00002-XYZ\nDocument Number: 2\nDocket Text: Synthetic filing.",
        );
        assert_eq!(bankruptcy.rule.state, Some("DE"));
        assert_eq!(bankruptcy.rule.court, DELAWARE_BANKRUPTCY.court);
        assert_eq!(bankruptcy.docket_number.as_deref(), Some("00-00002-XYZ"));
    }

    #[test]
    fn federal_subject_fallback_requires_a_case_number_and_registered_sender() {
        assert_eq!(
            subject_docket("Activity in Case 0:00-cv-00001-ABC Synthetic filing"),
            Some("0:00-cv-00001-ABC")
        );
        assert_eq!(
            subject_docket("Ch-11 00-00002-XYZ Synthetic filing"),
            Some("00-00002-XYZ")
        );
        assert_eq!(subject_docket("Ch-11 Current Synthetic filing"), None);
        assert!(registered_court("ecf-cand", "cand.uscourts.gov.example.test").is_none());
        assert!(registered_court("reporter", "cand.uscourts.gov").is_none());
        // A genuine court notice from a court with no rule stays unrouted.
        assert!(registered_court("ecf-example", "example.uscourts.gov").is_none());
    }

    /// Without a readable notice body, the subject names the case.
    #[test]
    fn an_unreadable_notice_takes_its_case_number_from_the_subject() {
        let subject = "Activity in Case 0:00-cv-00001-ABC Synthetic filing";
        let sender = ["ecf-cand", "cand.uscourts.gov"].join("@");
        let read = notice(&sender, subject, "").unwrap();
        assert_eq!(read.docket_number.as_deref(), Some("0:00-cv-00001-ABC"));
    }
}
