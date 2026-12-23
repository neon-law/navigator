//! Browser-owned original inputs; deliberately neither Debug nor serializable as a view.

#[derive(Clone, PartialEq)]
pub(super) struct Draft {
    pub precision: String,
    pub date: String,
    pub time: String,
    pub zone: String,
    pub offset_seconds: String,
    pub uncertainty_seconds: String,
    pub longitude: String,
    pub latitude: String,
    pub city: String,
    pub country: String,
    pub bodies: Vec<String>,
    pub houses: String,
    pub consent: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            precision: "exact".into(),
            date: String::new(),
            time: String::new(),
            zone: String::new(),
            offset_seconds: String::new(),
            uncertainty_seconds: String::new(),
            longitude: String::new(),
            latitude: String::new(),
            city: String::new(),
            country: String::new(),
            bodies: ephemeris::lines::LINE_BODIES
                .into_iter()
                .map(|body| body.name().to_owned())
                .collect(),
            houses: "none".into(),
            consent: false,
        }
    }
}

/// The bodies a personal chart selects by default: the planets, Chiron, the
/// true lunar nodes, and Lilith.
const PERSONAL_BODIES: [ephemeris::lines::LineBody; 14] = {
    use ephemeris::lines::LineBody;
    [
        LineBody::Sun,
        LineBody::Moon,
        LineBody::Mercury,
        LineBody::Venus,
        LineBody::Mars,
        LineBody::Jupiter,
        LineBody::Saturn,
        LineBody::Uranus,
        LineBody::Neptune,
        LineBody::Pluto,
        LineBody::Chiron,
        LineBody::TrueNode,
        LineBody::TrueSouthNode,
        LineBody::MeanLilith,
    ]
};

/// Longest accepted city or country name.
const MAX_PLACE_CHARS: usize = 128;

impl Draft {
    /// A blank personal chart: exact clock, Placidus houses, default bodies.
    pub fn personal() -> Self {
        Self {
            bodies: PERSONAL_BODIES
                .into_iter()
                .map(|body| body.name().to_owned())
                .collect(),
            houses: "placidus".into(),
            ..Self::default()
        }
    }

    fn selection_is_supported(&self) -> bool {
        matches!(
            self.houses.as_str(),
            "none" | "equal" | "whole_sign" | "placidus"
        ) && self.bodies.len() <= ephemeris::lines::CHART_BODIES.len()
            && !self.bodies.iter().enumerate().any(|(index, name)| {
                self.bodies[..index].contains(name)
                    || !ephemeris::lines::CHART_BODIES
                        .iter()
                        .any(|body| body.name() == name)
            })
    }

    /// The personal chart request: a birth date, local clock, and place the
    /// server resolves through its offline index.
    pub fn personal_payload(&self, saved: bool) -> Result<serde_json::Value, &'static str> {
        use chrono::Datelike;
        const INVALID: &str = "Check the birth date, local birth time, city and country.";
        if !self.consent {
            return Err("Explicit consent for personal reflection is required.");
        }
        if !self.selection_is_supported() {
            return Err("Choose only supported bodies and house conventions.");
        }
        let mut payload = serde_json::json!({
            "consent": true,
            "purpose": "personal_reflection",
            "bodies": self.bodies,
            "houses": self.houses,
        });
        if saved {
            return Ok(payload);
        }
        let date = self
            .date
            .parse::<chrono::NaiveDate>()
            .map_err(|_| INVALID)?;
        let time = chrono::NaiveTime::parse_from_str(&self.time, "%H:%M:%S")
            .or_else(|_| chrono::NaiveTime::parse_from_str(&self.time, "%H:%M"))
            .map_err(|_| INVALID)?;
        if !(1900..=2049).contains(&date.year())
            || [&self.city, &self.country]
                .iter()
                .any(|name| name.trim().is_empty() || name.chars().count() > MAX_PLACE_CHARS)
        {
            return Err(INVALID);
        }
        payload["birth"] = serde_json::json!({
            "date": date,
            "time": time.format("%H:%M:%S").to_string(),
            "city": self.city.trim(),
            "country": self.country.trim(),
        });
        Ok(payload)
    }

    pub fn payload(&self) -> Result<serde_json::Value, &'static str> {
        use chrono::{Datelike, Timelike};
        use serde_json::json;
        const INVALID: &str =
            "Check the birth date, clock, time zone, explicit offset and location.";
        if !self.consent {
            return Err("Explicit consent for personal reflection is required.");
        }
        let date = self
            .date
            .parse::<chrono::NaiveDate>()
            .map_err(|_| INVALID)?;
        if !(1900..=2049).contains(&date.year())
            || self.zone.trim().is_empty()
            || self.zone.len() > 64
        {
            return Err(INVALID);
        }
        let longitude = self.longitude.parse::<f64>().map_err(|_| INVALID)?;
        let latitude = self.latitude.parse::<f64>().map_err(|_| INVALID)?;
        if !longitude.is_finite()
            || !(-180.0..=180.0).contains(&longitude)
            || !latitude.is_finite()
            || !(-90.0..=90.0).contains(&latitude)
        {
            return Err(INVALID);
        }
        if !self.selection_is_supported() {
            return Err("Choose only supported bodies and house conventions.");
        }
        let birth_time = match self.precision.as_str() {
            "unknown" => json!({"precision":"unknown","date":date,"zone":self.zone}),
            "exact" | "approximate" => {
                let time = chrono::NaiveTime::parse_from_str(&self.time, "%H:%M:%S%.f")
                    .or_else(|_| chrono::NaiveTime::parse_from_str(&self.time, "%H:%M"))
                    .map_err(|_| INVALID)?;
                if time.nanosecond() >= 1_000_000_000 {
                    return Err(INVALID);
                }
                let offset = if self.offset_seconds.trim().is_empty() {
                    None
                } else {
                    let value = self.offset_seconds.parse::<i32>().map_err(|_| INVALID)?;
                    if !(-86_400..=86_400).contains(&value) {
                        return Err(INVALID);
                    }
                    Some(value)
                };
                let mut birth = json!({"precision":self.precision,"local":date.and_time(time),"zone":self.zone,"offset_seconds":offset});
                if self.precision == "approximate" {
                    let uncertainty = self
                        .uncertainty_seconds
                        .parse::<u32>()
                        .ok()
                        .filter(|value| *value > 0)
                        .ok_or(INVALID)?;
                    birth["uncertainty_seconds"] = json!(uncertainty);
                }
                birth
            }
            _ => return Err(INVALID),
        };
        Ok(
            json!({"consent":true,"purpose":"personal_reflection","birth_time":birth_time,
            "longitude_deg":longitude,"latitude_deg":latitude,"bodies":self.bodies,
            "houses":if self.precision == "exact" { self.houses.as_str() } else { "none" }}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Draft {
        Draft {
            date: "2000-01-01".into(),
            time: "12:00".into(),
            zone: "UTC".into(),
            longitude: "0".into(),
            latitude: "0".into(),
            consent: true,
            ..Draft::default()
        }
    }

    #[test]
    fn unknown_clock_has_only_date_and_zone_without_an_invented_instant() {
        let draft = Draft {
            precision: "unknown".into(),
            time: "invalid unused clock".into(),
            offset_seconds: "invalid unused offset".into(),
            houses: "whole_sign".into(),
            ..input()
        };
        let value = draft
            .payload()
            .expect("unknown clock remains a date and zone");
        assert_eq!(
            value["birth_time"],
            serde_json::json!({"precision":"unknown","date":"2000-01-01","zone":"UTC"})
        );
        assert_eq!(value["houses"], "none");
    }

    #[test]
    fn exact_and_approximate_payloads_preserve_explicit_clock_offset_and_uncertainty() {
        let mut draft = input();
        draft.time = "12:00:00.123456789".into();
        draft.offset_seconds = "0".into();
        draft.houses = "equal".into();
        let exact = draft.payload().unwrap();
        assert_eq!(
            exact["birth_time"]["local"],
            "2000-01-01T12:00:00.123456789"
        );
        assert_eq!(exact["birth_time"]["offset_seconds"], 0);
        assert_eq!(exact["houses"], "equal");
        draft.precision = "approximate".into();
        draft.uncertainty_seconds = "300".into();
        let approximate = draft.payload().unwrap();
        assert_eq!(approximate["birth_time"]["uncertainty_seconds"], 300);
        assert_eq!(approximate["houses"], "none");
        assert_eq!(approximate["purpose"], "personal_reflection");
    }

    #[test]
    fn consent_and_invalid_or_unsupported_selections_fail_closed_with_static_errors() {
        let private_marker = "synthetic-private-input";
        for draft in [
            Draft {
                consent: false,
                ..input()
            },
            Draft {
                date: private_marker.into(),
                ..input()
            },
            Draft {
                precision: "unsupported".into(),
                ..input()
            },
            Draft {
                longitude: "NaN".into(),
                ..input()
            },
            Draft {
                houses: "koch".into(),
                ..input()
            },
            Draft {
                bodies: vec!["black_moon".into()],
                ..input()
            },
            Draft {
                precision: "approximate".into(),
                uncertainty_seconds: "0".into(),
                ..input()
            },
        ] {
            let Err(message) = draft.payload() else {
                panic!("invalid input must be refused");
            };
            assert!(!message.contains(private_marker));
        }
    }

    fn personal() -> Draft {
        Draft {
            date: "2000-01-01".into(),
            time: "12:00".into(),
            city: " Synthetic City ".into(),
            country: "US".into(),
            consent: true,
            ..Draft::personal()
        }
    }

    #[test]
    fn a_saved_profile_calculation_sends_consent_and_options_without_birth_fields() {
        let mut draft = Draft::personal();
        assert!(draft.personal_payload(true).is_err());
        draft.consent = true;
        let payload = draft.personal_payload(true).unwrap();
        assert_eq!(payload["purpose"], "personal_reflection");
        assert_eq!(payload["consent"], true);
        assert!(payload.get("birth").is_none());
        assert_eq!(payload["houses"], "placidus");
    }

    #[test]
    fn a_personal_payload_carries_the_place_not_coordinates() {
        let value = personal()
            .personal_payload(false)
            .expect("complete personal input");
        assert_eq!(
            value["birth"],
            serde_json::json!({"date":"2000-01-01","time":"12:00:00","city":"Synthetic City","country":"US"})
        );
        assert_eq!(value["houses"], "placidus");
        let bodies = value["bodies"].as_array().expect("bodies");
        for name in [
            "true_node",
            "true_south_node",
            "mean_lilith",
            "chiron",
            "pluto",
        ] {
            assert!(bodies.iter().any(|body| body == name), "{name} is selected");
        }
        assert!(value.get("longitude_deg").is_none() && value.get("birth_time").is_none());
    }

    #[test]
    fn a_personal_payload_requires_consent_a_clock_and_a_place() {
        for draft in [
            Draft {
                consent: false,
                ..personal()
            },
            Draft {
                time: String::new(),
                ..personal()
            },
            Draft {
                city: "  ".into(),
                ..personal()
            },
            Draft {
                country: "x".repeat(129),
                ..personal()
            },
            Draft {
                houses: "koch".into(),
                ..personal()
            },
        ] {
            assert!(draft.personal_payload(false).is_err());
        }
    }

    #[test]
    fn an_impossible_year_leap_second_or_offset_is_refused() {
        for refused in [
            Draft {
                date: "1800-01-01".into(),
                ..input()
            },
            Draft {
                zone: " ".into(),
                ..input()
            },
            Draft {
                time: "23:59:60".into(),
                ..input()
            },
            Draft {
                offset_seconds: "90000".into(),
                ..input()
            },
            Draft {
                offset_seconds: "east".into(),
                ..input()
            },
        ] {
            assert_eq!(
                refused.payload().unwrap_err(),
                "Check the birth date, clock, time zone, explicit offset and location."
            );
        }
    }
}
