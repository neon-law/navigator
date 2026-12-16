use std::fs;

use serde_json::json;
use uuid::Uuid;
use wiremock::{
    matchers::{body_json, header, method, path},
    Mock, ResponseTemplate,
};

use crate::site::Site;

fn checkout(site: &Site) {
    fs::write(
        site.dir.path().join("navigator.yaml"),
        format!(
            "version: v26.10.6\nproject:\n  name: sample\n  host: {}\n",
            site.server.uri()
        ),
    )
    .unwrap();
}

fn numbered_pdf() -> Vec<u8> {
    use lopdf::{dictionary, Document, Object, Stream};
    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let font = pdf.add_object(
        dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"},
    );
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 11 Tf 72 650 Td (No. 00-0-00000-00) Tj ET".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! {"Font" => dictionary! {"F1" => font}}, "Contents" => contents,
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
        }),
    );
    let catalog = pdf.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
    pdf.trailer.set("Root", catalog);
    let mut out = Vec::new();
    pdf.save_to(&mut out).unwrap();
    out
}

#[tokio::test]
async fn a_rejected_packet_receipt_reuses_the_recorded_transaction() {
    let site = Site::start().await;
    checkout(&site);
    let root = site.dir.path();
    fs::write(
        root.join("packet.yaml"),
        "court: wa-clark-superior
case_number: '00-0-00000-00'
new_case:
  cover_sheet: cover.pdf
  initiating_paper: petition.pdf
  intake_email: synthetic-intake
  fee_receipt: 00000000-0000-4000-8000-000000000001
  cause_number_notice: synthetic-clerk-assignment
  initial_papers: [petition]
  service_papers: [petition]
",
    )
    .unwrap();
    let bytes = numbered_pdf();
    fs::write(root.join("petition.pdf"), &bytes).unwrap();
    fs::write(root.join("reply.eml"),
        "From: clerk@example.test\r\nMessage-ID: <rejected@example.test>\r\n\r\nSynthetic rejection\r\n").unwrap();
    let asset = Uuid::now_v7();
    let asset_id = asset.to_string();
    let receipt = model::documents::sha256_hex(b"rejected@example.test");
    let efilings = site.door("efilings");
    Mock::given(method("GET"))
        .and(path(format!(
            "/app/projects/sample/documents/{asset}/download"
        )))
        .and(header("authorization", "Bearer navigator-session"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(bytes.clone(), "application/pdf"))
        .expect(1)
        .mount(&site.server)
        .await;
    site.answer("GET", &efilings, 200, json!([])).await;
    let row = json!({
        "transaction_id": format!("clark-{receipt}"),
        "status": "rejected",
        "efsp": "Clark County Serv-U",
        "court": "Clark County Superior Court",
        "case_number": "00-0-00000-00",
        "submitted_document_id": asset,
    });
    Mock::given(method("POST"))
        .and(path(&efilings))
        .and(header("authorization", "Bearer navigator-session"))
        .and(body_json(row.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(&row))
        .expect(1)
        .mount(&site.server)
        .await;
    let args = [
        "project",
        "packet",
        "clark",
        "record",
        ".",
        "reply.eml",
        "--submitted",
        "petition.pdf",
        "--submitted-asset",
        &asset_id,
        "--rejected",
    ];
    assert!(site.navigator(&args).await.succeeded().contains(&receipt));
    site.server.verify().await;
    site.server.reset().await;
    site.answer(
        "GET",
        "/app/api/projects",
        200,
        json!([{"id":site.project,"code":"sample"}]),
    )
    .await;
    site.answer("GET", &efilings, 200, json!([row])).await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/app/projects/sample/documents/{asset}/download"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_raw(bytes, "application/pdf"))
        .mount(&site.server)
        .await;
    assert!(site.navigator(&args).await.succeeded().contains(&receipt));
    let requests = site.server.received_requests().await.unwrap();
    assert!(requests
        .iter()
        .all(|request| request.method.as_str() == "GET"));
    let status = site
        .navigator(&["project", "packet", "clark", "status", "."])
        .await;
    let status = status.succeeded();
    assert!(status.contains(&format!("petition · {receipt} · rejected")));
    assert!(status.contains("petition · awaiting accepted receipt"));
    assert!(status.contains("Completed service: pending"));
}

#[tokio::test]
async fn packet_service_records_only_the_address_and_document_shown_in_the_plan() {
    let site = Site::start().await;
    checkout(&site);
    let folder = site.dir.path().join("documents/packet");
    let ready = folder.join("File-Ready");
    fs::create_dir_all(&ready).unwrap();
    fs::write(ready.join("2027.02.10_notice.pdf"), numbered_pdf()).unwrap();
    fs::write(
        folder.join("packet.yaml"),
        "recipients:
  - name: Synthetic Recipient
    role: party
    method: personal
    address: Synthetic Delivery Address
declarant:
  name: Synthetic Declarant
  business_address: Synthetic Business Address
  executed_at: Sample City
",
    )
    .unwrap();
    let command = ["project", "packet", "serve", "documents/packet"];
    site.navigator(&command)
        .await
        .refused(2, "pass --served-on");
    let mut dry_run = command.to_vec();
    dry_run.extend(["--dry-run", "--out", "declaration.md"]);
    assert!(site
        .navigator(&dry_run)
        .await
        .succeeded()
        .contains("dry run"));
    let declaration = fs::read_to_string(site.dir.path().join("declaration.md")).unwrap();
    assert!(declaration.contains("Synthetic Recipient"));
    assert!(declaration.contains("Synthetic Delivery Address: Notice."));
    assert!(site.server.received_requests().await.unwrap().is_empty());

    let service = site.door("service");
    let delivery = json!({
        "slug": "packet/File-Ready/2027.02.10_notice.pdf",
        "recipient": "Synthetic Recipient",
        "method": "personal",
        "served_on": "2027-02-10",
        "address": "Synthetic Delivery Address",
        "declarant": "Synthetic Declarant",
    });
    Mock::given(method("POST"))
        .and(path(service))
        .and(header("authorization", "Bearer navigator-session"))
        .and(body_json(delivery))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"recorded": true})))
        .expect(1)
        .mount(&site.server)
        .await;
    let mut record = command.to_vec();
    record.extend(["--served-on", "2027-02-10"]);
    assert!(site
        .navigator(&record)
        .await
        .succeeded()
        .contains("recorded 1 service record"));
    site.server.verify().await;
}

#[tokio::test]
async fn a_continued_hearing_queues_only_the_confirmed_time_and_cited_dependent_date() {
    let site = Site::start().await;
    checkout(&site);
    let root = site.dir.path();
    fs::write(
        root.join("packet.yaml"),
        "court: wa-clark-superior
new_case:
  cover_sheet: cover.pdf
  initiating_paper: petition.pdf
  initial_papers: [petition]
  service_papers: [petition]
  hearings:
    - requested: 2027-02-10T17:00:00Z
      request: first request
      confirmation:
        at: 2027-02-10T17:00:00Z
        evidence: first confirmation
    - requested: 2027-02-17T17:00:00Z
      request: continued request
      continuance: order granting continuance
      confirmation:
        at: 2027-02-17T17:00:00Z
        evidence: continued confirmation
      deadlines:
        - task: File supporting papers
          owner: Counsel
          trigger: Confirmed hearing
          authority: Synthetic rule
          due_pacific: 2027-02-12
",
    )
    .unwrap();
    let output = site
        .navigator(&["project", "packet", "clark", "status", "."])
        .await;
    let status = output.succeeded();
    assert!(status.contains("2027-02-17 09:00 PST"));
    assert!(status.contains("order granting continuance"));
    assert!(status.contains("2027-02-12 Pacific"));

    let mut hearing = json!({"request_id":Uuid::now_v7(),
        "draft":{"category":"hearing", "due_at":"2027-02-10T17:00:00Z"}});
    let mut papers = json!({"request_id":Uuid::now_v7(),
        "draft":{"category":"filing", "title":"File supporting papers", "due_on":"2027-02-13"}});
    let queue = [
        "project",
        "packet",
        "clark",
        "queue-dates",
        ".",
        "--file",
        "proposals.json",
    ];
    let write = |input: &serde_json::Value| {
        fs::write(root.join("proposals.json"), input.to_string()).unwrap()
    };
    write(&hearing);
    site.navigator(&queue)
        .await
        .refused(2, "propose the confirmed hearing time");
    hearing["draft"]["due_at"] = json!("2027-02-17T17:00:00Z");
    write(&hearing);
    site.navigator(&queue)
        .await
        .refused(2, "target the existing hearing Deadline");
    hearing["target_deadline_id"] = json!(Uuid::now_v7());
    write(&json!([hearing, papers]));
    site.navigator(&queue)
        .await
        .refused(2, "must match a task and Pacific date");
    assert!(site.server.received_requests().await.unwrap().is_empty());

    papers["draft"]["due_on"] = json!("2027-02-12");
    for row in [&hearing, &papers] {
        Mock::given(method("POST"))
            .and(path(site.door("court-date-proposals")))
            .and(body_json(row))
            .and(header("authorization", "Bearer navigator-session"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"request_id":row["request_id"]})),
            )
            .expect(1)
            .mount(&site.server)
            .await;
    }
    write(&json!([hearing, papers]));
    let run = site.navigator(&queue).await;
    let rows: serde_json::Value = serde_json::from_str(run.succeeded()).unwrap();
    assert_eq!(
        rows["proposals"],
        json!([
            {"request_id":hearing["request_id"]}, {"request_id":papers["request_id"]}
        ])
    );
    site.server.verify().await;
}
