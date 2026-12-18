use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use reqwest::StatusCode;
use sqlx::postgres::PgConnectOptions;
use uuid::Uuid;

use super::{
    api, oidc, replace_pod, uid, verify_repository_row, verify_retained, CookieJar, Forward,
    KindConfig, Kube, Outcome, Seed, ALLOWED_IDENTITY, DATA_CLAIM, OWNER, POD, POSTGRES_POD,
    REPOSITORY,
};

const ATTACHMENT: &[u8] = b"Navigator KIND release attachment\n";
const OWNER_EMAIL: &str = "owner@neonlaw.com";
const CONTACT_EMAIL: &str = "kind-release-contact@example.test";
const CONTACT_NAME: &str = "Synthetic Release Contact";
const WEB: &str = "deployment/navigator-web";
const WEB_SELECTOR: &str = "app=navigator-web";

pub(super) struct ApplicationProof {
    admin: store::postgres::PostgresDb,
    person: Uuid,
    workflow: String,
}

pub(super) fn verify_application(
    cfg: &KindConfig,
    kube: &Kube,
    runtime: &tokio::runtime::Runtime,
    http: &reqwest::Client,
    postgres: &PgConnectOptions,
    seed: &Seed,
) -> Result<ApplicationProof> {
    let namespace: Uuid = uid(kube, "namespace", kube.namespace())?.parse()?;
    let database = store::postgres::native_origin::database_name(namespace)?;
    let app = runtime
        .block_on(store::postgres::PostgresDb::connect(
            postgres
                .clone()
                .database(&database)
                .username("navigator_app")
                .password(&seed.app_password),
        ))
        .context("connect the Navigator runtime login over TLS")?;
    runtime.block_on(async {
        let (tls, isolated): (bool, bool) = sqlx::query_as(
            "SELECT ssl, NOT has_database_privilege(current_user, 'forgejo', 'CONNECT') \
             FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
        )
        .fetch_one(app.pool())
        .await?;
        ensure!(
            tls && isolated,
            "Navigator runtime login lacked TLS or could access the Forgejo database"
        );
        Ok::<(), anyhow::Error>(())
    })?;
    eprintln!("PASS: Navigator runtime uses TLS and lacks CONNECT to the Forgejo database");
    let person = runtime.block_on(write_record(kube, http, cfg.web_port))?;
    let admin = runtime.block_on(store::postgres::PostgresDb::connect(
        postgres.clone().database(&database),
    ))?;
    let workflow = runtime.block_on(recover_workflow(kube, http, &admin))?;

    Ok(ApplicationProof {
        admin,
        person,
        workflow,
    })
}

pub(super) struct RetentionCheck<'a> {
    pub(super) token: &'a str,
    pub(super) sha: &'a str,
    pub(super) proof: &'a ApplicationProof,
    pub(super) attachment: u64,
    pub(super) web_image: &'a str,
    pub(super) operator_image: &'a str,
}

pub(super) fn verify(
    cfg: &KindConfig,
    kube: &Kube,
    runtime: &tokio::runtime::Runtime,
    http: &reqwest::Client,
    check: &RetentionCheck<'_>,
) -> Result<()> {
    let &RetentionCheck {
        token,
        sha,
        proof,
        attachment,
        web_image,
        operator_image,
    } = check;
    let postgres_pod = uid(kube, "pod", POSTGRES_POD)?;
    let forgejo_pod = uid(kube, "pod", POD)?;
    let postgres_claim = uid(kube, "pvc", "data-navigator-postgres-0")?;
    let forgejo_claim = uid(kube, "pvc", DATA_CLAIM)?;
    super::super::cluster::kind_release::run(cfg, web_image, operator_image, None)?;
    kube.run(&[
        "delete",
        "pod",
        POSTGRES_POD,
        "--wait=true",
        "--timeout=120s",
    ])?;
    kube.wait_rollout("statefulset/navigator-postgres", "300s")?;
    replace_pod(kube)?;
    ensure!(
        uid(kube, "pod", POSTGRES_POD)? != postgres_pod,
        "PostgreSQL pod UID did not change"
    );
    ensure!(
        uid(kube, "pod", POD)? != forgejo_pod,
        "Forgejo pod UID did not change"
    );
    ensure!(
        uid(kube, "pvc", "data-navigator-postgres-0")? == postgres_claim,
        "PostgreSQL claim UID changed"
    );
    ensure!(
        uid(kube, "pvc", DATA_CLAIM)? == forgejo_claim,
        "Forgejo claim UID changed"
    );
    eprintln!("PASS: PostgreSQL and Forgejo pod UIDs changed");
    eprintln!("PASS: PostgreSQL and Forgejo retained both PVC UIDs");

    let forge = Forward::open(kube)?;
    runtime.block_on(async {
        verify_retained(http, &forge.origin, token, sha).await?;
        let mut forge_session = CookieJar::default();
        ensure!(
            oidc::sign_in(http, &forge.origin, ALLOWED_IDENTITY, &mut forge_session).await?
                == Outcome::SignedIn,
            "the retained Forgejo account could not sign in"
        );
        read_attachment(http, &forge.origin, token, &forge_session, attachment).await?;
        let web = Forward::web(kube, cfg.web_port)?;
        ready(http, &web.origin).await?;
        let session = oidc::navigator_session(http, &web.origin, OWNER_EMAIL).await?;
        read_record(http, &web.origin, &session, proof.person).await?;
        let saved = wait_for_workflow(&proof.admin, &proof.workflow, "SUCCESS", 2).await?;
        ensure!(
            saved.0 == "kind-release-web",
            "DBOS executor identity changed"
        );
        Ok::<(), anyhow::Error>(())
    })?;
    verify_repository_row(kube)?;
    eprintln!("PASS: fresh clone, attachment bytes, authenticated application record, and DBOS checkpoints survived reapply and pod replacement");
    Ok(())
}

pub(super) async fn create_attachment(
    http: &reqwest::Client,
    forge: &str,
    token: &str,
    session: &CookieJar,
    sha: &str,
) -> Result<u64> {
    let releases = format!("{forge}/api/v1/repos/{OWNER}/{REPOSITORY}/releases");
    let release: serde_json::Value = api(http, token, reqwest::Method::POST, &releases)
        .json(&serde_json::json!({"tag_name": "kind-retention", "target_commitish": sha, "name": "KIND retention"}))
        .send().await?.error_for_status()?.json().await?;
    let id = release["id"]
        .as_u64()
        .context("Forgejo release ID missing")?;
    let asset: serde_json::Value = api(
        http,
        token,
        reqwest::Method::POST,
        &format!("{releases}/{id}/assets"),
    )
    .query(&[("name", "retention.txt")])
    .multipart(reqwest::multipart::Form::new().part(
        "attachment",
        reqwest::multipart::Part::bytes(ATTACHMENT).file_name("retention.txt"),
    ))
    .send()
    .await?
    .error_for_status()?
    .json()
    .await?;
    let asset_id = asset["id"]
        .as_u64()
        .context("Forgejo attachment ID missing")?;
    read_attachment(http, forge, token, session, asset_id).await?;
    Ok(asset_id)
}

async fn read_attachment(
    http: &reqwest::Client,
    forge: &str,
    token: &str,
    session: &CookieJar,
    asset: u64,
) -> Result<()> {
    let url = format!("{forge}/api/v1/repos/{OWNER}/{REPOSITORY}/releases/tags/kind-retention");
    let release: serde_json::Value = api(http, token, reqwest::Method::GET, &url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let link = release["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|entry| entry["id"] == asset))
        .and_then(|item| item["browser_download_url"].as_str())
        .context("the retained Forgejo attachment is missing")?;
    let path = url::Url::parse(link)?.path().to_owned();
    let response = http
        .get(format!("{forge}{path}"))
        .header(
            "cookie",
            session.header().context("Forgejo session is missing")?,
        )
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response.bytes().await?.as_ref() == ATTACHMENT,
        "Forgejo attachment bytes differ"
    );
    Ok(())
}

async fn ready(http: &reqwest::Client, web: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let response = http
            .get(format!("{web}/app/readyz"))
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        if response.status() == StatusCode::OK && response.text().await?.trim() == "ready" {
            http.get(format!("{web}/app/health"))
                .send()
                .await?
                .error_for_status()?;
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "Navigator health or dependency readiness did not converge"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn write_record(kube: &Kube, http: &reqwest::Client, web_port: u16) -> Result<Uuid> {
    let forward = Forward::web(kube, web_port)?;
    let web = &forward.origin;
    ready(http, web).await?;
    let session = oidc::navigator_session(http, web, OWNER_EMAIL).await?;
    let profile = http
        .get(format!("{web}/app/profile"))
        .header(
            "cookie",
            session
                .header()
                .context("Navigator did not set a session cookie")?,
        )
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let selector =
        scraper::Selector::parse("input[name=_csrf][value]").expect("static CSRF selector");
    let csrf = scraper::Html::parse_document(&profile)
        .select(&selector)
        .next()
        .and_then(|field| field.value().attr("value"))
        .context("the authenticated Navigator profile has no CSRF token")?
        .to_owned();
    let response = http
        .post(format!("{web}/app/api/people"))
        .header(
            "cookie",
            session.header().context("Navigator session expired")?,
        )
        .header("origin", web)
        .header("x-csrf-token", csrf)
        .json(&serde_json::json!({
            "name": CONTACT_NAME,
            "email": CONTACT_EMAIL,
        }))
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::CREATED,
        "authenticated Person creation returned {}",
        response.status()
    );
    let created: serde_json::Value = response.json().await?;
    let id = created["id"]
        .as_str()
        .context("the created Person has no ID")?
        .parse()?;
    read_record(http, web, &session, id).await?;
    eprintln!("PASS: Navigator health and authenticated Person creation and read");
    Ok(id)
}

async fn read_record(
    http: &reqwest::Client,
    web: &str,
    session: &CookieJar,
    id: Uuid,
) -> Result<()> {
    let response = http
        .get(format!("{web}/app/api/people/{id}"))
        .header(
            "cookie",
            session.header().context("Navigator session expired")?,
        )
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::OK,
        "authenticated Person read returned {}",
        response.status()
    );
    let record: serde_json::Value = response.json().await?;
    ensure!(
        record["id"] == id.to_string()
            && record["email"] == CONTACT_EMAIL
            && record["name"] == CONTACT_NAME,
        "Navigator did not return the created synthetic Person"
    );
    Ok(())
}

async fn recover_workflow(
    kube: &Kube,
    http: &reqwest::Client,
    pg: &store::postgres::PostgresDb,
) -> Result<String> {
    let ingress = Forward::to(kube, WEB, 9083)?;
    let token = kube
        .secret("navigator-postgres-dbos")?
        .and_then(|mut value| value.remove("ingress-token"))
        .context("DBOS ingress token missing")?;
    let mut lock = pg.pool().begin().await?;
    sqlx::query("LOCK TABLE public.matter_workspace_turn IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await?;
    let key = format!("manual-{}", Uuid::new_v4());
    let response = http
        .post(format!("{}/internal/dbos/schedules", ingress.origin))
        .bearer_auth(token)
        .json(&serde_json::json!({"service": "AssistantChatPurge", "run_key": key}))
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::ACCEPTED,
        "cohosted DBOS rejected the synthetic workflow: {}",
        response.status()
    );
    let receipt: serde_json::Value = response.json().await?;
    let id = receipt["workflow_id"]
        .as_str()
        .context("DBOS workflow ID missing")?;
    ensure!(
        id == format!("AssistantChatPurge:{key}"),
        "unexpected DBOS workflow ID"
    );
    let before = wait_for_workflow(pg, id, "PENDING", 1).await?;
    let old_pod = web_pod(kube)?;
    let old_uid = uid(kube, "pod", &old_pod)?;
    drop(ingress);
    kube.run(&["scale", WEB, "--replicas=0"])?;
    kube.run(&[
        "wait",
        "--for=delete",
        &format!("pod/{old_pod}"),
        "--timeout=120s",
    ])?;
    let fenced = wait_for_workflow(pg, id, "PENDING", 1).await?;
    ensure!(
        fenced == before,
        "workflow history changed before the old pod was fenced"
    );
    lock.rollback().await?;
    kube.run(&["scale", WEB, "--replicas=1"])?;
    kube.wait_rollout(WEB, "300s")?;
    ensure!(
        uid(kube, "pod", &web_pod(kube)?)? != old_uid,
        "the web pod was not replaced"
    );
    let after = wait_for_workflow(pg, id, "SUCCESS", 2).await?;
    ensure!(
        after.0 == before.0 && after.1 == before.1,
        "DBOS executor or application version changed during recovery"
    );
    eprintln!(
        "PASS: cohosted DBOS resumed the pending workflow after web replacement on {} / {}",
        after.0, after.1
    );
    Ok(id.to_owned())
}

fn web_pod(kube: &Kube) -> Result<String> {
    let pod = kube.output(&[
        "get",
        "pod",
        "-l",
        WEB_SELECTOR,
        "-o",
        "jsonpath={.items[0].metadata.name}",
    ])?;
    ensure!(!pod.trim().is_empty(), "Navigator web pod is missing");
    Ok(pod)
}

async fn wait_for_workflow(
    pg: &store::postgres::PostgresDb,
    id: &str,
    status: &str,
    checkpoints: i64,
) -> Result<(String, String, i64)> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let row: Option<(String, String, String, i64)> = sqlx::query_as(
            "SELECT status, executor_id, application_version, \
             (SELECT count(*) FROM dbos.operation_outputs WHERE workflow_uuid = $1) \
             FROM dbos.workflow_status WHERE workflow_uuid = $1",
        )
        .bind(id)
        .fetch_optional(pg.pool())
        .await?;
        if let Some((actual, executor, version, count)) = row {
            if actual == status && count == checkpoints {
                return Ok((executor, version, count));
            }
            ensure!(
                actual == "PENDING" || actual == status,
                "DBOS workflow ended in {actual}, waiting for {status}"
            );
        }
        ensure!(
            Instant::now() < deadline,
            "DBOS workflow did not reach {status} with {checkpoints} checkpoints"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
