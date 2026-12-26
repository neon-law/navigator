//! Submit the complete Service List for one numbered Docket Entry.

use std::{collections::BTreeMap, process::ExitCode};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::{entries::Coordinates, nef::Notice};
use crate::projects::deadline;

#[derive(Debug, Serialize)]
struct Contact {
    name: String,
    email: String,
    represented_party: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct Lists(BTreeMap<(String, String), NoticeContacts>);

#[derive(Debug)]
struct NoticeContacts {
    case_number: String,
    contacts: BTreeMap<(String, Option<String>), Contact>,
}

#[derive(Default, Deserialize)]
pub(super) struct Counts {
    pub enqueued: usize,
    pub already_queued: usize,
}

impl Counts {
    pub fn add(&mut self, other: &Self) {
        self.enqueued += other.enqueued;
        self.already_queued += other.already_queued;
    }
}

impl Lists {
    pub fn from_notices<'a>(notices: impl Iterator<Item = (&'a str, &'a Notice)>) -> Self {
        let mut lists = Self::default();
        for (docket, notice) in notices {
            let Some(number) = notice.doc_no.as_deref() else {
                continue;
            };
            if notice.service_list.is_empty() {
                continue;
            }
            let observed = lists
                .0
                .entry((docket.to_owned(), number.to_owned()))
                .or_insert_with(|| NoticeContacts {
                    case_number: notice.case_no.clone(),
                    contacts: BTreeMap::new(),
                });
            for recipient in &notice.service_list {
                if let Some(email) = recipient.primary_email() {
                    observed
                        .contacts
                        .entry((email.to_owned(), recipient.party.clone()))
                        .or_insert_with(|| Contact {
                            name: recipient.name.clone(),
                            email: email.to_owned(),
                            represented_party: recipient.party.clone(),
                        });
                }
            }
        }
        lists
    }

    pub fn print(&self) {
        if self.0.is_empty() {
            return;
        }
        let count = self
            .0
            .values()
            .map(|group| group.contacts.len())
            .sum::<usize>();
        println!("service list: {count} contact observation(s)");
        for ((_, number), group) in &self.0 {
            for contact in group.contacts.values() {
                let detail = contact.represented_party.as_deref().map_or_else(
                    || format!("is on the service list in {}", group.case_number),
                    |party| format!("appears for {party} in {}", group.case_number),
                );
                println!(
                    "  {} · {} {detail}, per D.I. {number}",
                    contact.email, contact.name
                );
            }
        }
    }

    pub async fn enqueue(
        &self,
        coordinates: &Coordinates,
        entry: &serde_json::Value,
        saved: &serde_json::Value,
    ) -> Result<Counts> {
        let (Some(case), Some(number)) = (
            entry["docket_number"].as_str(),
            entry["entry_number"].as_str(),
        ) else {
            return Ok(Counts::default());
        };
        let Some(list) = self.0.get(&(case.to_owned(), number.to_owned())) else {
            return Ok(Counts::default());
        };
        let id: Uuid = serde_json::from_value(saved["id"].clone())
            .context("read the recorded Docket Entry id before queueing its service list")?;
        let url = format!(
            "{}/app/api/projects/{}/docket/{id}/service-list",
            coordinates.base, coordinates.project_id
        );
        if list.contacts.is_empty() {
            return Ok(Counts::default());
        }
        let contacts = list.contacts.values().collect::<Vec<_>>();
        let response = deadline::call(
            reqwest::Client::new()
                .post(&url)
                .bearer_auth(&coordinates.token)
                .json(&json!({"case_number": list.case_number, "contacts": contacts})),
            "queue service list",
        )
        .await?;
        serde_json::from_value(response).context("read the service-list queue receipt")
    }
}

pub async fn status(host: Option<&str>, project: Option<&str>) -> ExitCode {
    let result = async {
        let at = super::entries::coordinates(host, project).await?;
        deadline::call(
            reqwest::Client::new()
                .get(format!(
                    "{}/app/api/projects/{}/docket/service-list",
                    at.base, at.project_id
                ))
                .bearer_auth(at.token),
            "read docket service-list queue",
        )
        .await
    }
    .await;
    match result {
        Ok(counts) => {
            println!("{counts}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project docket service-list-status: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Lists;

    #[test]
    fn one_recipient_can_represent_two_parties_on_the_same_docket_entry() {
        let mut notice = model::nef::parse_eml(include_bytes!(
            "../../../../model/tests/fixtures/nef/bankruptcy-transfer.eml"
        ))
        .unwrap();
        let original = notice
            .service_list
            .iter()
            .find(|recipient| recipient.party.is_some())
            .unwrap()
            .clone();
        let alternate = model::nef::ServiceListEntry {
            party: Some("Synthetic second party".to_owned()),
            ..original.clone()
        };
        notice.service_list = vec![original.clone(), alternate.clone(), original];
        let lists = Lists::from_notices([("SAMPLE-42", &notice)].into_iter());
        let list = &lists.0[&("SAMPLE-42".to_owned(), notice.doc_no.unwrap())];
        assert_eq!(list.contacts.len(), 2);
        assert!(list
            .contacts
            .values()
            .any(|contact| { contact.represented_party == alternate.party }));
    }

    #[tokio::test]
    async fn only_a_recorded_entry_with_a_service_list_is_queued() {
        let mut notice = model::nef::parse_eml(include_bytes!(
            "../../../../model/tests/fixtures/nef/bankruptcy-transfer.eml"
        ))
        .unwrap();
        let number = notice.doc_no.clone().unwrap();
        let lists = Lists::from_notices([("SAMPLE-42", &notice)].into_iter());
        let coordinates = super::Coordinates {
            base: "http://127.0.0.1:1".into(),
            token: "synthetic".into(),
            project_id: uuid::Uuid::from_u128(1),
            project_code: "acme".into(),
        };
        let saved = serde_json::json!({});
        for entry in [
            serde_json::json!({"docket_number": "SAMPLE-42"}),
            serde_json::json!({"docket_number": "SAMPLE-43", "entry_number": number}),
        ] {
            let counts = lists.enqueue(&coordinates, &entry, &saved).await.unwrap();
            assert_eq!((counts.enqueued, counts.already_queued), (0, 0));
        }
        let entry = serde_json::json!({"docket_number": "SAMPLE-42", "entry_number": number});
        let error = lists
            .enqueue(&coordinates, &entry, &saved)
            .await
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("recorded Docket Entry id"),
            "{error}"
        );

        notice.service_list.clear();
        assert!(Lists::from_notices([("SAMPLE-42", &notice)].into_iter())
            .0
            .is_empty());
        notice.doc_no = None;
        assert!(Lists::from_notices([("SAMPLE-42", &notice)].into_iter())
            .0
            .is_empty());
    }

    #[tokio::test]
    async fn a_recipient_without_an_address_does_not_start_a_queue_request() {
        let mut notice = model::nef::parse_eml(include_bytes!(
            "../../../../model/tests/fixtures/nef/bankruptcy-transfer.eml"
        ))
        .unwrap();
        for recipient in &mut notice.service_list {
            recipient.emails.clear();
        }
        let lists = Lists::from_notices([("SAMPLE-42", &notice)].into_iter());
        let coordinates = super::Coordinates {
            base: "http://127.0.0.1:1".into(),
            token: "synthetic".into(),
            project_id: uuid::Uuid::from_u128(1),
            project_code: "acme".into(),
        };
        let entry = serde_json::json!({"docket_number":"SAMPLE-42", "entry_number":notice.doc_no});
        let saved = serde_json::json!({"id":uuid::Uuid::from_u128(2)});
        let counts = lists.enqueue(&coordinates, &entry, &saved).await.unwrap();
        assert_eq!((counts.enqueued, counts.already_queued), (0, 0));
    }
}
