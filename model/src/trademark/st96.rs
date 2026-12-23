//! Read a USPTO TSDR `casestatus` `info.xml` — a WIPO ST.96 trademark
//! transaction — into a [`TrademarkApplication`], so a filed application can
//! seed a new one.
//!
//! Elements are matched by local name, so any namespace prefix (`ns2:`,
//! `tmk:`, `com:`, or none) reads the same.

use chrono::NaiveDate;
use roxmltree::{Document, Node};

use super::{
    FiledRecord, FilingBasis, GoodsServicesClass, Mark, MarkType, Owner, TrademarkApplication,
};

/// Why an ST.96 document could not be read.
#[derive(Debug, thiserror::Error)]
pub enum St96Error {
    #[error("the file is not well-formed XML: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("the file has no ST.96 `Trademark` element")]
    NoTrademark,
}

fn named<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.descendants()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

fn all_named<'a, 'input>(
    node: Node<'a, 'input>,
    name: &'a str,
) -> impl Iterator<Item = Node<'a, 'input>> + 'a {
    node.descendants()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

fn text(node: Node<'_, '_>, name: &str) -> Option<String> {
    named(node, name)
        .and_then(|found| found.text())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Read an ST.96 date: `2025-03-04`, `2025-03-04-05:00`, or `20250304`.
fn date(node: Node<'_, '_>, name: &str) -> Option<NaiveDate> {
    let raw = text(node, name)?;
    let dashed = raw
        .get(..10)
        .filter(|head| head.as_bytes().get(4) == Some(&b'-'));
    match dashed {
        Some(head) => NaiveDate::parse_from_str(head, "%Y-%m-%d").ok(),
        None => NaiveDate::parse_from_str(raw.get(..8)?, "%Y%m%d").ok(),
    }
}

fn indicator(node: Node<'_, '_>, name: &str) -> bool {
    text(node, name).is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

/// Parse an ST.96 trademark transaction.
pub fn parse(xml: &str) -> Result<TrademarkApplication, St96Error> {
    let document = Document::parse(xml)?;
    let trademark = named(document.root(), "Trademark").ok_or(St96Error::NoTrademark)?;
    let mark_type = match text(trademark, "MarkFeatureCategory") {
        Some(category) if !category.to_lowercase().contains("standard character") => {
            MarkType::SpecialForm
        }
        _ => MarkType::StandardCharacters,
    };
    let applicant = named(trademark, "Applicant");
    let owner = Owner {
        name: applicant
            .and_then(|node| {
                text(node, "OrganizationStandardName")
                    .or_else(|| text(node, "EntityName"))
                    .or_else(|| text(node, "PersonFullName"))
            })
            .unwrap_or_default(),
        entity_type: applicant
            .and_then(|node| text(node, "LegalEntityName"))
            .unwrap_or_default(),
        jurisdiction: applicant
            .and_then(|node| {
                text(node, "IncorporationState").or_else(|| text(node, "IncorporationCountryCode"))
            })
            .unwrap_or_default(),
    };
    let classes = all_named(trademark, "GoodsServices")
        .filter_map(goods_services)
        .collect();
    let status = text(trademark, "MarkCurrentStatusExternalDescriptionText");
    Ok(TrademarkApplication {
        mark: Mark {
            text: text(trademark, "MarkVerbalElementText").unwrap_or_default(),
            mark_type,
        },
        owner,
        classes,
        license: None,
        signer: None,
        filing: None,
        filed: Some(FiledRecord {
            serial_number: named(trademark, "ApplicationNumber")
                .and_then(|node| text(node, "ApplicationNumberText")),
            registration_number: text(trademark, "RegistrationNumber"),
            filing_date: date(trademark, "ApplicationDate"),
            registration_date: date(trademark, "RegistrationDate"),
            status,
            publication_date: date(trademark, "PublicationDate"),
            allowance_date: date(trademark, "AllowanceNoticeDate"),
            office_action_date: latest_office_action(trademark),
            ..FiledRecord::default()
        }),
    })
}

/// The date of the latest prosecution event that e-mailed an office action
/// (a non-final action or a final refusal).
fn latest_office_action(trademark: Node<'_, '_>) -> Option<NaiveDate> {
    all_named(trademark, "MarkEvent")
        .filter(|event| {
            text(*event, "MarkEventDescriptionText").is_some_and(|description| {
                let description = description.to_uppercase();
                description.contains("NON-FINAL ACTION") || description.contains("FINAL REFUSAL")
            })
        })
        .filter_map(|event| date(event, "MarkEventDate"))
        .max()
}

/// One `GoodsServices` element as a class. The Nice classification is read;
/// a `Domestic` (pre-1973 United States) class beside it is not a class of
/// the application.
fn goods_services(node: Node<'_, '_>) -> Option<GoodsServicesClass> {
    let description = all_named(node, "ClassDescription").find(|description| {
        text(*description, "ClassificationKindCode")
            .is_none_or(|kind| kind.eq_ignore_ascii_case("nice"))
    })?;
    let number = text(description, "ClassNumber")?
        .trim_start_matches('0')
        .parse()
        .ok()?;
    let identification = text(description, "GoodsServicesDescriptionText")
        .or_else(|| text(node, "GoodsServicesDescriptionText"))
        .unwrap_or_default();
    let basis_node =
        named(node, "NationalCurrentBasis").or_else(|| named(node, "NationalFilingBasis"));
    let basis = match basis_node {
        Some(basis) if indicator(basis, "BasisUseIndicator") => FilingBasis::UseInCommerce,
        Some(basis) if indicator(basis, "BasisIntentToUseIndicator") => FilingBasis::IntentToUse,
        _ if named(node, "FirstUsedCommerceDate").is_some() => FilingBasis::UseInCommerce,
        _ => FilingBasis::IntentToUse,
    };
    Some(GoodsServicesClass {
        number,
        basis,
        identification,
        id_manual: None,
        first_use: date(node, "FirstUsedDate"),
        first_use_in_commerce: date(node, "FirstUsedCommerceDate"),
        specimens: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::{parse, St96Error};
    use crate::trademark::{FilingBasis, MarkType};

    fn fixture() -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/trademark/st96-info.xml");
        std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    fn day(raw: &str) -> NaiveDate {
        raw.parse().unwrap()
    }

    #[test]
    fn the_fixture_reads_mark_owner_record_and_classes() {
        let application = parse(&fixture()).unwrap();
        assert_eq!(application.mark.text, "EXAMPLEMARK");
        assert_eq!(application.mark.mark_type, MarkType::StandardCharacters);
        assert_eq!(application.owner.name, "Example Holdings LLC");
        assert_eq!(application.owner.entity_type, "limited liability company");
        assert_eq!(application.owner.jurisdiction, "NV");
        let filed = application.filed.as_ref().unwrap();
        assert_eq!(filed.serial_number.as_deref(), Some("99000001"));
        assert_eq!(filed.registration_number.as_deref(), Some("9000001"));
        assert_eq!(filed.filing_date, Some(day("2025-03-04")));
        assert_eq!(filed.registration_date, Some(day("2026-02-10")));
        assert_eq!(filed.status.as_deref(), Some("Registered."));
        assert_eq!(filed.publication_date, Some(day("2025-09-16")));
        assert_eq!(filed.allowance_date, None);
        assert_eq!(filed.office_action_date, Some(day("2025-07-08")));

        assert_eq!(application.classes.len(), 2);
        let (software, styling) = (&application.classes[0], &application.classes[1]);
        assert_eq!(software.number, 9);
        assert_eq!(software.basis, FilingBasis::UseInCommerce);
        assert!(software
            .identification
            .starts_with("Downloadable mobile applications for"));
        assert_eq!(software.first_use, Some(day("2024-01-15")));
        assert_eq!(software.first_use_in_commerce, Some(day("2024-02-01")));
        assert_eq!(styling.number, 45);
        assert_eq!(styling.basis, FilingBasis::IntentToUse);
        assert_eq!(styling.identification, "Personal wardrobe styling services");
        assert_eq!(styling.first_use, None);
    }

    #[test]
    fn any_namespace_prefix_or_none_reads_the_same() {
        let expected = parse(&fixture()).unwrap();
        let tmk = fixture()
            .replace("ns2:", "tmk:")
            .replace("xmlns:ns2=", "xmlns:tmk=");
        assert_eq!(parse(&tmk).unwrap(), expected);
        let default_namespace = fixture()
            .replace("ns2:", "")
            .replace("xmlns:ns2=", "xmlns=");
        assert_eq!(parse(&default_namespace).unwrap(), expected);
    }

    #[test]
    fn a_special_form_category_reads_as_special_form() {
        let xml = fixture().replace("Standard character mark", "Illustration: Drawing or design");
        assert_eq!(parse(&xml).unwrap().mark.mark_type, MarkType::SpecialForm);
    }

    #[test]
    fn a_document_without_a_trademark_is_refused() {
        assert!(matches!(parse("<root/>"), Err(St96Error::NoTrademark)));
        assert!(matches!(parse("<root>"), Err(St96Error::Xml(_))));
    }

    #[test]
    fn the_parsed_application_round_trips_through_yaml() {
        let application = parse(&fixture()).unwrap();
        let yaml = serde_yaml::to_string(&application).unwrap();
        assert_eq!(crate::trademark::parse_yaml(&yaml).unwrap(), application);
    }

    #[test]
    fn a_class_without_a_use_indicator_reads_its_basis_from_the_first_use_date() {
        let class = |number: &str, rest: &str| {
            format!("<GoodsServices><ClassDescription><ClassNumber>{number}</ClassNumber></ClassDescription>{rest}</GoodsServices>")
        };
        let xml = format!(
            "<Transaction><Trademark>{}{}{}{}{}</Trademark></Transaction>",
            class("009", "<NationalFilingBasis><BasisIntentToUseIndicator>true</BasisIntentToUseIndicator></NationalFilingBasis>"),
            class("025", "<NationalFilingBasis><BasisUseIndicator>false</BasisUseIndicator></NationalFilingBasis><FirstUsedCommerceDate>20250304</FirstUsedCommerceDate>"),
            class("045", "<GoodsServicesDescriptionText>Styling services</GoodsServicesDescriptionText>"),
            class("nine", ""),
            "<GoodsServices><ClassDescription><ClassificationKindCode>Domestic</ClassificationKindCode><ClassNumber>100</ClassNumber></ClassDescription></GoodsServices>",
        );
        let application = parse(&xml).unwrap();
        let read: Vec<_> = application
            .classes
            .iter()
            .map(|class| (class.number, class.basis))
            .collect();
        assert_eq!(
            read,
            [
                (9, FilingBasis::IntentToUse),
                (25, FilingBasis::UseInCommerce),
                (45, FilingBasis::IntentToUse)
            ]
        );
        assert_eq!(
            application.classes[1].first_use_in_commerce,
            Some(day("2025-03-04"))
        );
        assert_eq!(application.classes[2].identification, "Styling services");
        assert_eq!(application.mark.text, "");
        assert_eq!(application.owner.name, "");
    }

    #[test]
    fn a_natural_person_from_abroad_is_the_owner_and_keeps_a_country() {
        let owner = |inner: &str| {
            let xml = format!(
                "<Transaction><Trademark><Applicant>{inner}</Applicant></Trademark></Transaction>"
            );
            parse(&xml).unwrap().owner
        };
        let person = owner("<PersonFullName>Sample Contact</PersonFullName><IncorporationCountryCode>CA</IncorporationCountryCode>");
        assert_eq!(person.name, "Sample Contact");
        assert_eq!(person.jurisdiction, "CA");
        assert_eq!(
            owner("<EntityName>Sample LLC</EntityName>").name,
            "Sample LLC"
        );
    }
}
