//! Review journeys with page scripts disabled.
//!
//! Sign-in runs through the identity provider's scripted form, so each journey
//! signs in with a scripted session and carries its cookies — read and written
//! through WebDriver's cookie endpoints — into a scriptless session. Every
//! later step is a page load, a native form, or an element read.

use std::time::Duration;

use fantoccini::{Client, Locator};
use features::webdriver::{
    base_url, login_as_admin, login_as_client, login_as_lawyer, new_client_or_skip,
};
use uuid::Uuid;

use super::scriptless::{carry_session, scriptless_client};

/// A scriptless session holding the cookies `login` set in a scripted one.
async fn signed_in(login: impl AsyncFnOnce(&Client)) -> Option<Client> {
    let scripted = new_client_or_skip().await?;
    login(&scripted).await;
    let c = scriptless_client().await?;
    carry_session(&scripted, &c).await;
    scripted.close().await.unwrap();
    Some(c)
}

async fn main_text(c: &Client) -> String {
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("main, #graph-view"))
        .await
        .expect("a rendered page")
        .text()
        .await
        .unwrap()
}

async fn type_into(c: &Client, css: &str, value: &str) {
    c.find(Locator::Css(css))
        .await
        .unwrap_or_else(|_| panic!("field `{css}`"))
        .send_keys(value)
        .await
        .unwrap();
}

async fn submit(c: &Client, css: &str) {
    c.find(Locator::Css(css))
        .await
        .unwrap_or_else(|_| panic!("submit `{css}`"))
        .click()
        .await
        .unwrap();
}

/// A synthetic matter where the bundled client and lawyer participate.
async fn synthetic_matter(
    db: &store::application_store::ApplicationStore,
) -> store::projects::Project {
    let unique = Uuid::now_v7();
    let project = store::projects::create(
        db,
        &store::projects::NewProject {
            code: format!("scriptless-review-{unique}"),
            name: format!("Scriptless Review {unique}"),
            status: "open".into(),
            entity_id: super::seed_browser_entity(db).await,
            ..Default::default()
        },
    )
    .await
    .expect("seed the synthetic review matter");
    for (email, participation) in [
        ("client@neonlaw.com", "client"),
        ("lawyer@neonlaw.com", "lawyer"),
    ] {
        let person = store::persons::find_by_email_ci(db, email)
            .await
            .unwrap()
            .expect("the bundled fixture person");
        store::projects::add_participation(db, project.id, person.id, participation)
            .await
            .unwrap();
    }
    project
}

#[tokio::test]
async fn a_client_comments_and_reads_the_thread_without_scripts() {
    let Some(c) = signed_in(login_as_client).await else {
        return;
    };
    let db = super::postgres_browser_store()
        .await
        .expect("PostgreSQL fixture");
    let project = synthetic_matter(&db).await;
    let client = store::persons::find_by_email_ci(&db, "client@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let template = store::templates::resolve(&db, None, "onboarding__letter")
        .await
        .unwrap()
        .expect("the shipped onboarding template");
    let notation = store::notations::create(
        &db,
        &store::notations::NewNotation::new(
            template.id,
            client.id,
            project.id,
            workflows::StateName::BEGIN,
        ),
    )
    .await
    .unwrap();
    let doc = store::review_documents::create(
        &db,
        &store::review_documents::NewReviewDocument {
            notation_id: notation.id,
            kind: "will",
            title: "Synthetic Will",
            body_html: "<p>I leave the house to Ada.</p>",
        },
    )
    .await
    .unwrap();
    store::review_documents::set_status(&db, doc, store::review_documents::STATUS_PENDING_REVIEW)
        .await
        .unwrap();
    let page = format!(
        "{}/portal/projects/{}/review/{doc}",
        base_url(),
        project.code
    );

    c.goto(&page).await.unwrap();
    type_into(&c, "textarea[name='quoted_text']", "the house").await;
    type_into(&c, "textarea[name='body']", "Which house is meant?").await;
    submit(&c, "form.nr-composer button[type='submit']").await;
    let thread = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#comments blockquote"))
        .await
        .expect("the posted comment in the server-rendered thread");
    assert_eq!(thread.text().await.unwrap(), "the house");
    assert!(main_text(&c).await.contains("Which house is meant?"));
    c.close().await.unwrap();

    // An Admin with no participation on the matter is refused the draft.
    let Some(c) = signed_in(login_as_admin).await else {
        return;
    };
    c.goto(&page).await.unwrap();
    let body = c
        .find(Locator::Css("body"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        !body.contains("Which house is meant?") && !body.contains("Synthetic Will"),
        "{body}"
    );
    assert!(c
        .find_all(Locator::Css("form.nr-composer"))
        .await
        .unwrap()
        .is_empty());
    c.close().await.unwrap();
}

#[tokio::test]
async fn a_lawyer_returns_a_court_date_and_reads_relationships_without_scripts() {
    let Some(c) = signed_in(login_as_lawyer).await else {
        return;
    };
    let db = super::postgres_browser_store()
        .await
        .expect("PostgreSQL fixture");
    let project = synthetic_matter(&db).await;
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let draft: store::deadline_proposals::Draft = serde_json::from_value(serde_json::json!({
        "kind": "signed_order",
        "title": "Scriptless response deadline",
        "timezone": "America/Los_Angeles",
        "due_on": "2030-03-10",
        "evidence": [],
    }))
    .unwrap();
    let proposal = Uuid::new_v4();
    store::deadline_proposals::stage(&pg, project.id, proposal, None, &draft)
        .await
        .unwrap();
    let queue = format!(
        "{}/app/projects/{}/deadlines?review=court-dates",
        base_url(),
        project.code
    );
    let graph = format!("{}/app/projects/{}/graph", base_url(), project.code);

    c.goto(&queue).await.unwrap();
    type_into(
        &c,
        &format!("#return-{proposal}"),
        "Attach the signed order.",
    )
    .await;
    submit(
        &c,
        &format!("#proposal-{proposal} form[action$='/return'] button"),
    )
    .await;
    // The proposal article is already on the pending page. Wait for the
    // heading that exists only after the native return POST redirects.
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&format!("#proposal-{proposal} h4")))
        .await
        .expect("the returned-for-correction heading");
    let text = main_text(&c).await;
    assert!(
        text.contains("Returned for correction") && text.contains("Attach the signed order."),
        "{text}"
    );

    // The relationship list is server output; the drawing is an enhancement.
    c.goto(&graph).await.unwrap();
    let list = c
        .find(Locator::Css("#graph-relationships"))
        .await
        .expect("the server-rendered relationship list");
    assert_eq!(list.text().await.unwrap(), "Relationships");
    c.close().await.unwrap();

    let Some(c) = signed_in(login_as_admin).await else {
        return;
    };
    for path in [&queue, &graph] {
        c.goto(path).await.unwrap();
        assert!(c
            .find_all(Locator::Css(
                "#graph-relationships, form[action$='/return']"
            ))
            .await
            .unwrap()
            .is_empty());
    }
    c.close().await.unwrap();
}
