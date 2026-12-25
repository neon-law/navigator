use super::*;
use serde_json::json;
use wiremock::matchers::{body_bytes, body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DRIVE: &str = "export-drive";
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[derive(Debug)]
struct StaticToken;

#[async_trait]
impl google_cloud_token::TokenSource for StaticToken {
    async fn token(&self) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        Ok("Bearer test-token".into())
    }
}

fn drive(server: &MockServer) -> GoogleDrive {
    GoogleDrive::from_parts(DRIVE.into(), Arc::new(StaticToken), &server.uri())
}

fn stored(id: &str, name: &str, parent: &str) -> serde_json::Value {
    json!({
        "id": id, "name": name, "mimeType": "text/plain", "size": "3",
        "sha256Checksum": ABC, "driveId": DRIVE, "parents": [parent], "trashed": false
    })
}

fn at(id: &str, project_id: Uuid) -> ExportPlacement<'_> {
    ExportPlacement {
        id,
        project_id,
        parent_id: "folder",
        name: "notice.txt",
    }
}

#[tokio::test]
async fn sharing_is_restricted_only_when_both_limits_are_on() {
    for (restrictions, expected) in [
        (
            json!({"domainUsersOnly": true, "driveMembersOnly": true}),
            true,
        ),
        (
            json!({"domainUsersOnly": true, "driveMembersOnly": false}),
            false,
        ),
        (
            json!({"domainUsersOnly": false, "driveMembersOnly": true}),
            false,
        ),
        (json!({}), false),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/drives/{DRIVE}")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "restrictions": restrictions })),
            )
            .mount(&server)
            .await;
        assert_eq!(
            drive(&server).sharing_is_restricted().await.unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn an_upload_session_stores_the_file_under_its_reserved_id() {
    let server = MockServer::start().await;
    let project = Uuid::new_v4();
    Mock::given(method("POST"))
        .and(path("/upload/files"))
        .and(query_param("uploadType", "resumable"))
        .and(query_param("supportsAllDrives", "true"))
        .and(header("X-Upload-Content-Length", "3"))
        .and(body_partial_json(json!({
            "id": "reserved", "name": "notice.txt", "parents": ["folder"],
            "appProperties": { "navigatorProject": project }
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Location", format!("{}/session", server.uri()).as_str()),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/session"))
        .and(body_bytes(b"abc".to_vec()))
        .respond_with(ResponseTemplate::new(200).set_body_json(stored(
            "reserved",
            "notice.txt",
            "folder",
        )))
        .expect(1)
        .mount(&server)
        .await;
    let item = drive(&server)
        .create_file(at("reserved", project), "text/plain", b"abc".to_vec())
        .await
        .unwrap();
    assert_eq!(item.sha256.as_deref(), Some(ABC));
    assert_eq!(item.size_bytes, Some(3));
}

#[tokio::test]
async fn a_conflicting_create_returns_the_item_that_already_holds_the_id() {
    let server = MockServer::start().await;
    for create in ["/upload/files", "/files"] {
        Mock::given(method("POST"))
            .and(path(create))
            .respond_with(ResponseTemplate::new(409))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/files/reserved"))
        .respond_with(ResponseTemplate::new(200).set_body_json(stored(
            "reserved",
            "notice.txt",
            "folder",
        )))
        .expect(2)
        .mount(&server)
        .await;
    let drive = drive(&server);
    let place = at("reserved", Uuid::new_v4());
    let file = drive
        .create_file(place, "text/plain", b"abc".to_vec())
        .await
        .unwrap();
    assert_eq!(file.id, "reserved");
    assert_eq!(
        drive.create_export_folder(place).await.unwrap().id,
        "reserved"
    );
}

#[tokio::test]
async fn replacing_and_placing_keep_the_file_id() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path("/upload/files/file"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Location", format!("{}/session", server.uri()).as_str()),
        )
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/session"))
        .respond_with(ResponseTemplate::new(200).set_body_json(stored("file", "old.txt", "old")))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/files/file"))
        .and(query_param("addParents", "new"))
        .and(query_param("removeParents", "old"))
        .and(body_partial_json(
            json!({"name": "new.txt", "trashed": false}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(stored("file", "new.txt", "new")))
        .expect(1)
        .mount(&server)
        .await;
    let drive = drive(&server);
    let item = drive
        .replace_file("file", "text/plain", b"abc".to_vec())
        .await
        .unwrap();
    let placed = drive.place(&item, "new.txt", "new").await.unwrap();
    assert_eq!(
        (placed.id.as_str(), placed.parent_id.as_str()),
        ("file", "new")
    );
}

#[tokio::test]
async fn a_listing_reads_every_page_of_the_projects_own_items() {
    let server = MockServer::start().await;
    let project = Uuid::new_v4();
    let query = format!(
        "appProperties has {{ key='navigatorProject' and value='{project}' }} and trashed = false"
    );
    Mock::given(method("GET"))
        .and(path("/files"))
        .and(query_param("pageToken", "next"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "files": [stored("two", "two.txt", "folder")] })),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/files"))
        .and(query_param("q", query))
        .and(query_param("driveId", DRIVE))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "files": [stored("one", "one.txt", "folder")], "nextPageToken": "next"
        })))
        .mount(&server)
        .await;
    let ids: Vec<String> = drive(&server)
        .list_project(project)
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(ids, ["one", "two"]);
}

#[tokio::test]
async fn a_repeating_page_token_stops_the_listing() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/files"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"files": [], "nextPageToken": "same"})),
        )
        .mount(&server)
        .await;
    assert!(matches!(
        drive(&server).list_project(Uuid::new_v4()).await,
        Err(DriveError::TreeBoundary)
    ));
}

#[tokio::test]
async fn an_item_outside_the_export_drive_is_refused() {
    let server = MockServer::start().await;
    let mut elsewhere = stored("file", "a.txt", "folder");
    elsewhere["driveId"] = "projects-drive".into();
    let mut orphan = stored("orphan", "a.txt", "folder");
    orphan["parents"] = json!([]);
    for (id, body) in [("file", elsewhere), ("orphan", orphan)] {
        Mock::given(method("GET"))
            .and(path(format!("/files/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        assert!(matches!(
            drive(&server).item(id).await,
            Err(DriveError::TreeBoundary)
        ));
    }
}

#[tokio::test]
async fn an_absent_file_reads_as_none_and_deletes_as_done() {
    let server = MockServer::start().await;
    for (id, status) in [("gone", 404), ("locked", 403)] {
        for verb in ["GET", "DELETE"] {
            Mock::given(method(verb))
                .and(path(format!("/files/{id}")))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
        }
    }
    let drive = drive(&server);
    assert_eq!(drive.item("gone").await.unwrap(), None);
    drive.delete("gone").await.unwrap();
    assert!(matches!(
        drive.item("locked").await,
        Err(DriveError::Api { status: 403, .. })
    ));
    assert!(matches!(
        drive.delete("locked").await,
        Err(DriveError::Api { status: 403, .. })
    ));
}

#[tokio::test]
async fn an_upload_without_a_session_address_is_refused() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/upload/files"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    assert!(matches!(
        drive(&server)
            .create_file(at("reserved", Uuid::new_v4()), "text/plain", Vec::new())
            .await,
        Err(DriveError::TreeBoundary)
    ));
}

#[tokio::test]
async fn the_production_upload_address_is_googles_upload_host_path() {
    let drive = GoogleDrive::from_parts(DRIVE.into(), Arc::new(StaticToken), DRIVE_BASE_URL);
    assert_eq!(
        drive.upload_url(),
        "https://www.googleapis.com/upload/drive/v3/files"
    );
}

#[tokio::test]
async fn an_id_is_reserved_through_the_drive() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/files/generateIds"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ids": ["reserved"]})))
        .mount(&server)
        .await;
    assert_eq!(drive(&server).allocate_id().await.unwrap(), "reserved");
}

/// Google can accept a session and then refuse the bytes, or answer with a page instead of JSON.
#[tokio::test]
async fn a_refused_or_unreadable_answer_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/upload/files"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("location", format!("{}/session", server.uri()).as_str()),
        )
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/session"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let refused = drive(&server)
        .create_file(
            at("reserved", Uuid::new_v4()),
            "text/plain",
            b"abc".to_vec(),
        )
        .await;
    assert!(matches!(refused, Err(DriveError::Api { status: 503, .. })));

    Mock::given(method("GET"))
        .and(path("/files"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&server)
        .await;
    let unreadable = drive(&server).list_project(Uuid::new_v4()).await;
    assert!(matches!(unreadable, Err(DriveError::Response { .. })));
}

/// The deployment's Drive account opens any export drive except the one ingest reads.
#[tokio::test]
async fn an_export_drive_opens_apart_from_the_projects_drive() {
    let prefix = DriveWorkspace::NeonLaw.env_prefix();
    for (suffix, value) in [
        ("PROJECTS_DRIVE_ID", "projects-drive"),
        ("DELEGATED_USER", "lawyer@example.test"),
        (
            "SERVICE_ACCOUNT",
            "example-drive@example-project.iam.gserviceaccount.com",
        ),
    ] {
        std::env::set_var(format!("{prefix}_{suffix}"), value);
    }
    let _identity = crate::delegation::tests::runtime_identity().await;
    assert!(GoogleExportDrives.open(DRIVE).await.is_ok());
    assert!(matches!(
        GoogleExportDrives.open("projects-drive").await.err(),
        Some(DriveError::TreeBoundary)
    ));
    std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS_JSON", "not a credential");
    assert!(matches!(
        GoogleExportDrives.open(DRIVE).await.err(),
        Some(DriveError::Authentication)
    ));
}
