//! Per-deployment Google service account and GKE Workload Identity bindings.
//!
//! The embedded manifests bind both runtime Kubernetes service accounts to
//! this GSA. Provisioning it here keeps `ops gcp setup` honest for an empty
//! project: Secret Manager and bucket access need no undocumented manual IAM.

use super::client::{GcpClient, ShellResult};
use super::error::{SetupError, SetupResult};
use super::SetupConfig;

const PROJECT_ROLES: &[&str] = &[
    "roles/secretmanager.secretAccessor",
    "roles/aiplatform.user",
];
/// The release workflow gets object creation only on one deployment's logs
/// bucket. `ObjectCreator` cannot read, list, overwrite, or delete transcripts.
pub(super) const RELEASE_SHIP_ACCOUNT_ID: &str = "navigator-release-ship";
const RELEASE_TRANSCRIPT_ROLE: &str = "roles/storage.objectCreator";
#[cfg(test)]
const RELEASE_TRANSCRIPT_PERMISSIONS: &[&str] = &[
    "orgpolicy.policy.get",
    "resourcemanager.projects.get",
    "resourcemanager.projects.list",
    "storage.folders.create",
    "storage.managedFolders.create",
    "storage.multipartUploads.abort",
    "storage.multipartUploads.create",
    "storage.multipartUploads.listParts",
    "storage.objects.create",
    "storage.objects.createContext",
];
const KUBERNETES_SERVICE_ACCOUNTS: &[&str] = &["navigator-web", "workflows-service"];
/// The Kubernetes service account behind the WAL archive and base-backup
/// workloads.
const POSTGRES_BACKUP_KUBERNETES_ACCOUNT: &str = "navigator-postgres-backup";
/// The backup account's unconditional roles: create and read. Neither holds
/// `storage.objects.delete`, and Cloud Storage replaces an object only by
/// deleting its live generation, so neither can delete or overwrite a backup.
const POSTGRES_BACKUP_ROLES: &[&str] =
    &["roles/storage.objectCreator", "roles/storage.objectViewer"];
/// The receiver re-copies the in-progress `.partial` WAL segment as it grows,
/// which replaces that object. This role is granted only on objects whose
/// name ends in `.partial`; base backups and finished segments stay out of
/// its reach.
const POSTGRES_PARTIAL_WAL_ROLE: &str = "roles/storage.objectUser";
/// The Kubernetes service account `CloudNativePG` creates for the Cluster
/// `navigator-pg`; its Barman Cloud sidecar archives under `cnpg/` with the
/// backup account's create and read roles.
const CNPG_KUBERNETES_ACCOUNT: &str = "navigator-pg";
/// Barman writes a base backup's `backup.info` when the backup starts and
/// replaces it when the backup ends, so this one name under `cnpg/` may be
/// replaced. Nothing else is.
const CNPG_BACKUP_INFO_ROLE: &str = "roles/storage.objectUser";
/// Barman checks the destination by reading the bucket's own metadata
/// (`storage.buckets.get`), which no object role holds. This legacy role adds
/// that and listing, and no object reads or writes.
const CNPG_BUCKET_ROLE: &str = "roles/storage.legacyBucketReader";
/// The restore drill's own Kubernetes service account: read and list only.
const POSTGRES_RESTORE_KUBERNETES_ACCOUNT: &str = "navigator-postgres-restore-reader";
const POSTGRES_RESTORE_ROLE: &str = "roles/storage.objectViewer";
#[cfg(test)]
const OBJECT_CREATOR_PERMISSIONS: &[&str] = RELEASE_TRANSCRIPT_PERMISSIONS;
#[cfg(test)]
const OBJECT_VIEWER_PERMISSIONS: &[&str] = &[
    "resourcemanager.projects.get",
    "resourcemanager.projects.list",
    "storage.folders.get",
    "storage.folders.list",
    "storage.managedFolders.get",
    "storage.managedFolders.list",
    "storage.objects.get",
    "storage.objects.list",
];
/// The archive writer probes its bucket's retention policy before every
/// write (`storage.buckets.get`), which `objectAdmin` does not include. This
/// is the smallest predefined role that does; it adds list and nothing that
/// deletes. Granted by setup so a reconcile cannot drop it — the 2026-11-05
/// outage was four days of every write failing on exactly this permission.
pub(super) const ARCHIVE_PROBE_ROLE: &str = "roles/storage.legacyBucketReader";

/// Create the runtime GSA and idempotently bind its direct GCP access. The GKE
/// workload identity bindings are a separate step because the cluster must
/// first create the project's `<project>.svc.id.goog` pool.
pub async fn ensure_runtime_identity(
    client: &GcpClient,
    project_id: &str,
    config: &SetupConfig,
    buckets: &[&str],
) -> SetupResult<()> {
    let account_id = &config.google_service_account_id;
    let gsa = format!("{account_id}@{project_id}.iam.gserviceaccount.com");

    create_service_account(
        client,
        project_id,
        account_id,
        &format!("Navigator deployment {account_id}"),
        "create deployment Google service account",
    )
    .await?;
    create_service_account(
        client,
        project_id,
        &config.drive_service_account_id,
        &format!(
            "Navigator Workspace Drive {}",
            config.drive_service_account_id
        ),
        "create deployment Workspace Drive service account",
    )
    .await?;
    bind_project_roles(client, project_id, &gsa).await?;
    bind_bucket_roles(client, &gsa, buckets).await?;
    bind_token_creator(
        client,
        project_id,
        &gsa,
        &gsa,
        "bind deployment self-signing role",
    )
    .await?;
    // The Workspace delegation is keyless: the runtime identity signs the
    // Drive account's delegation JWT (`cloud::delegation`).
    bind_token_creator(
        client,
        project_id,
        &format!(
            "{}@{project_id}.iam.gserviceaccount.com",
            config.drive_service_account_id
        ),
        &gsa,
        "bind Workspace delegation signing role",
    )
    .await
}

pub(super) async fn create_service_account(
    client: &GcpClient,
    project_id: &str,
    account_id: &str,
    display_name: &str,
    operation: &'static str,
) -> SetupResult<()> {
    classify(
        client
            .shell_out(
                "gcloud",
                &[
                    "iam",
                    "service-accounts",
                    "create",
                    account_id,
                    "--project",
                    project_id,
                    "--display-name",
                    display_name,
                ],
            )
            .await?,
        operation,
    )
}

async fn bind_project_roles(client: &GcpClient, project_id: &str, gsa: &str) -> SetupResult<()> {
    for role in PROJECT_ROLES {
        classify(
            client
                .shell_out(
                    "gcloud",
                    &[
                        "projects",
                        "add-iam-policy-binding",
                        project_id,
                        "--member",
                        &format!("serviceAccount:{gsa}"),
                        "--role",
                        role,
                        "--condition=None",
                    ],
                )
                .await?,
            "bind deployment project role",
        )?;
    }
    Ok(())
}

/// Let the runtime identity read the archive bucket's own metadata — the
/// retention-policy probe every archive write starts with. Additive and
/// idempotent like the other bucket bindings.
pub async fn ensure_archive_probe(
    client: &GcpClient,
    project_id: &str,
    config: &SetupConfig,
    bucket: &str,
) -> SetupResult<()> {
    let gsa = format!(
        "{}@{project_id}.iam.gserviceaccount.com",
        config.google_service_account_id
    );
    classify(
        client
            .shell_out(
                "gcloud",
                &[
                    "storage",
                    "buckets",
                    "add-iam-policy-binding",
                    &format!("gs://{bucket}"),
                    "--member",
                    &format!("serviceAccount:{gsa}"),
                    "--role",
                    ARCHIVE_PROBE_ROLE,
                ],
            )
            .await?,
        "bind archive bucket probe role",
    )
}

async fn bind_bucket_roles(client: &GcpClient, gsa: &str, buckets: &[&str]) -> SetupResult<()> {
    for bucket in buckets {
        classify(
            client
                .shell_out(
                    "gcloud",
                    &[
                        "storage",
                        "buckets",
                        "add-iam-policy-binding",
                        &format!("gs://{bucket}"),
                        "--member",
                        &format!("serviceAccount:{gsa}"),
                        "--role",
                        "roles/storage.objectAdmin",
                    ],
                )
                .await?,
            "bind deployment bucket role",
        )?;
    }
    Ok(())
}

/// Ensure the deployment's release identity can write only fresh ship
/// transcripts under `ship/` in this deployment's own logs bucket.
pub async fn ensure_ship_transcript_writer(
    client: &GcpClient,
    project_id: &str,
    logs_bucket: &str,
) -> SetupResult<()> {
    let account_id = RELEASE_SHIP_ACCOUNT_ID;
    let gsa = format!("{account_id}@{project_id}.iam.gserviceaccount.com");
    create_service_account(
        client,
        project_id,
        account_id,
        "Navigator release ship",
        "create release ship service account",
    )
    .await?;

    // `gcloud ... add-iam-policy-binding` merges this binding into the current
    // bucket policy; rerunning setup therefore leaves an existing grant alone.
    let condition = format!(
        "expression=resource.type == 'storage.googleapis.com/Object' && \
         resource.name.startsWith('projects/_/buckets/{logs_bucket}/objects/ship/'),\
         title=navigator-ship-transcripts,description=Limit release writes to new ship transcripts"
    );
    classify(
        client
            .shell_out(
                "gcloud",
                &[
                    "storage",
                    "buckets",
                    "add-iam-policy-binding",
                    &format!("gs://{logs_bucket}"),
                    "--member",
                    &format!("serviceAccount:{gsa}"),
                    "--role",
                    RELEASE_TRANSCRIPT_ROLE,
                    "--condition",
                    &condition,
                ],
            )
            .await?,
        "bind release transcript writer role",
    )
}

/// Grant this deployment's backups bucket to its two PostgreSQL Kubernetes
/// accounts, and to nothing else: the backup account creates and reads, and
/// replaces only `.partial` WAL objects; the restore drill account reads. The
/// members are GKE Workload Identity principals directly; no Google service
/// account stands in between.
pub async fn ensure_postgres_backup_access(
    client: &GcpClient,
    project_id: &str,
    config: &SetupConfig,
    backups_bucket: &str,
) -> SetupResult<()> {
    let member = |account: &str| {
        format!(
            "serviceAccount:{project_id}.svc.id.goog[{}/{account}]",
            config.kubernetes_namespace
        )
    };
    let partial = format!(
        "expression=resource.name.startsWith('projects/_/buckets/{backups_bucket}/objects/') && \
         resource.name.endsWith('.partial'),\
         title=navigator-postgres-partial-wal,description=Replace only in-progress WAL segments"
    );
    let backup_info = format!(
        "expression=resource.name.startsWith('projects/_/buckets/{backups_bucket}/objects/cnpg/') && \
         resource.name.endsWith('/backup.info'),\
         title=navigator-pg-backup-info,description=Replace only CNPG base backup status files"
    );
    let grants = POSTGRES_BACKUP_ROLES
        .iter()
        .map(|role| (POSTGRES_BACKUP_KUBERNETES_ACCOUNT, *role, None))
        .chain([
            (
                POSTGRES_BACKUP_KUBERNETES_ACCOUNT,
                POSTGRES_PARTIAL_WAL_ROLE,
                Some(partial.as_str()),
            ),
            (
                POSTGRES_RESTORE_KUBERNETES_ACCOUNT,
                POSTGRES_RESTORE_ROLE,
                None,
            ),
        ])
        .chain(
            POSTGRES_BACKUP_ROLES
                .iter()
                .map(|role| (CNPG_KUBERNETES_ACCOUNT, *role, None)),
        )
        .chain([
            (
                CNPG_KUBERNETES_ACCOUNT,
                CNPG_BACKUP_INFO_ROLE,
                Some(backup_info.as_str()),
            ),
            (CNPG_KUBERNETES_ACCOUNT, CNPG_BUCKET_ROLE, None),
        ]);
    // `gcloud ... add-iam-policy-binding` merges each binding into the current
    // bucket policy; rerunning setup therefore leaves an existing grant alone.
    for (account, role, condition) in grants {
        let bucket = format!("gs://{backups_bucket}");
        let member = member(account);
        let mut args = vec![
            "storage",
            "buckets",
            "add-iam-policy-binding",
            &bucket,
            "--member",
            &member,
            "--role",
            role,
        ];
        if let Some(condition) = condition {
            args.extend(["--condition", condition]);
        }
        classify(
            client.shell_out("gcloud", &args).await?,
            "bind PostgreSQL backup bucket role",
        )?;
    }
    Ok(())
}

pub async fn bind_kubernetes_accounts(
    client: &GcpClient,
    project_id: &str,
    config: &SetupConfig,
) -> SetupResult<()> {
    let gsa = format!(
        "{}@{project_id}.iam.gserviceaccount.com",
        config.google_service_account_id
    );
    for ksa in KUBERNETES_SERVICE_ACCOUNTS {
        let member = format!(
            "serviceAccount:{project_id}.svc.id.goog[{}/{ksa}]",
            config.kubernetes_namespace
        );
        classify(
            client
                .shell_out(
                    "gcloud",
                    &[
                        "iam",
                        "service-accounts",
                        "add-iam-policy-binding",
                        &gsa,
                        "--project",
                        project_id,
                        "--role",
                        "roles/iam.workloadIdentityUser",
                        "--member",
                        &member,
                    ],
                )
                .await?,
            "bind deployment Kubernetes service account",
        )?;
    }
    Ok(())
}

/// Let `member` sign as `account`.
async fn bind_token_creator(
    client: &GcpClient,
    project_id: &str,
    account: &str,
    member: &str,
    operation: &'static str,
) -> SetupResult<()> {
    classify(
        client
            .shell_out(
                "gcloud",
                &[
                    "iam",
                    "service-accounts",
                    "add-iam-policy-binding",
                    account,
                    "--project",
                    project_id,
                    "--role",
                    "roles/iam.serviceAccountTokenCreator",
                    "--member",
                    &format!("serviceAccount:{member}"),
                ],
            )
            .await?,
        operation,
    )
}

pub(super) fn classify(result: ShellResult, operation: &'static str) -> SetupResult<()> {
    if result.succeeded() || result.is_already_exists() {
        return Ok(());
    }
    Err(SetupError::ShellFailed {
        operation,
        command: result.command_line,
        exit: result.exit,
        stderr: result.stderr,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::devx::gcp::client::StaticToken;

    #[test]
    fn a_shell_grant_passes_when_it_succeeds_or_already_exists_and_otherwise_fails() {
        let result = |exit: i32, stderr: &str| ShellResult {
            exit,
            command_line: "gcloud iam service-accounts add-iam-policy-binding".into(),
            stderr: stderr.into(),
        };
        assert!(classify(result(0, ""), "bind").is_ok());
        assert!(classify(result(1, "ERROR: Resource already exists"), "bind").is_ok());
        match classify(result(2, "PERMISSION_DENIED"), "bind") {
            Err(SetupError::ShellFailed {
                operation,
                exit,
                stderr,
                ..
            }) => assert_eq!(
                (operation, exit, stderr.as_str()),
                ("bind", 2, "PERMISSION_DENIED")
            ),
            other => panic!("expected a shell failure, got {other:?}"),
        }
    }

    #[test]
    fn release_transcript_role_has_no_object_read_list_overwrite_or_delete_permission() {
        assert_eq!(RELEASE_TRANSCRIPT_ROLE, "roles/storage.objectCreator");
        assert!(RELEASE_TRANSCRIPT_PERMISSIONS.contains(&"storage.objects.create"));
        for forbidden in [
            "storage.objects.get",
            "storage.objects.list",
            "storage.objects.update",
            "storage.objects.delete",
        ] {
            assert!(!RELEASE_TRANSCRIPT_PERMISSIONS.contains(&forbidden));
        }
    }

    #[tokio::test]
    async fn ship_transcript_grant_is_per_deployment_and_prefix_scoped() {
        let client = GcpClient::new(Arc::new(StaticToken("t".into()))).with_dry_run();
        ensure_ship_transcript_writer(&client, "example-prod", "example-prod-logs")
            .await
            .unwrap();
        ensure_ship_transcript_writer(&client, "example-prod", "example-prod-logs")
            .await
            .unwrap();
        let calls = client.recorded_calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[1].url, calls[3].url, "the repeated binding is stable");
        assert!(calls[0].url.contains(
            "gcloud iam service-accounts create navigator-release-ship --project example-prod"
        ));
        let command = calls[1].url.as_str();
        assert!(command.contains("gs://example-prod-logs"));
        assert!(command.contains("navigator-release-ship@example-prod.iam.gserviceaccount.com"));
        assert!(command.contains(RELEASE_TRANSCRIPT_ROLE));
        assert!(command.contains("projects/_/buckets/example-prod-logs/objects/ship/"));
    }

    #[test]
    fn postgres_backup_account_cannot_delete_or_overwrite_and_the_drill_cannot_write() {
        assert_eq!(
            POSTGRES_BACKUP_ROLES,
            ["roles/storage.objectCreator", "roles/storage.objectViewer"]
        );
        assert_eq!(POSTGRES_RESTORE_ROLE, "roles/storage.objectViewer");
        let backup: Vec<_> = OBJECT_CREATOR_PERMISSIONS
            .iter()
            .chain(OBJECT_VIEWER_PERMISSIONS)
            .collect();
        assert!(backup.contains(&&"storage.objects.create"));
        for forbidden in [
            "storage.objects.delete",
            "storage.objects.update",
            "storage.objects.move",
            "storage.objects.setIamPolicy",
        ] {
            assert!(!backup.contains(&&forbidden), "{forbidden}");
            assert!(
                !OBJECT_VIEWER_PERMISSIONS.contains(&forbidden),
                "{forbidden}"
            );
        }
        assert!(!OBJECT_VIEWER_PERMISSIONS.contains(&"storage.objects.create"));
    }

    #[tokio::test]
    async fn postgres_backup_grants_name_only_the_postgres_kubernetes_accounts() {
        let client = GcpClient::new(Arc::new(StaticToken("t".into()))).with_dry_run();
        let config = SetupConfig {
            kubernetes_namespace: "example-a".into(),
            ..SetupConfig::default()
        };
        ensure_postgres_backup_access(
            &client,
            "example-prod",
            &config,
            "example-prod-postgres-backups",
        )
        .await
        .unwrap();

        let commands: Vec<_> = client
            .recorded_calls()
            .into_iter()
            .map(|call| call.url)
            .collect();
        assert_eq!(
            commands.len(),
            8,
            "bucket bindings only, no GSA: {commands:?}"
        );
        let backup = "serviceAccount:example-prod.svc.id.goog[example-a/navigator-postgres-backup]";
        let drill =
            "serviceAccount:example-prod.svc.id.goog[example-a/navigator-postgres-restore-reader]";
        let cnpg = "serviceAccount:example-prod.svc.id.goog[example-a/navigator-pg]";
        for command in &commands {
            assert!(command.contains(
                "gcloud storage buckets add-iam-policy-binding gs://example-prod-postgres-backups"
            ));
            assert!(!command.contains("objectAdmin"), "{command}");
        }
        for (index, member, role) in [
            (0, backup, "roles/storage.objectCreator"),
            (1, backup, "roles/storage.objectViewer"),
            (2, backup, "roles/storage.objectUser"),
            (3, drill, "roles/storage.objectViewer"),
            (4, cnpg, "roles/storage.objectCreator"),
            (5, cnpg, "roles/storage.objectViewer"),
            (6, cnpg, "roles/storage.objectUser"),
            (7, cnpg, "roles/storage.legacyBucketReader"),
        ] {
            let command = &commands[index];
            assert!(
                command.contains(&format!("--member {member} --role {role}")),
                "{command}"
            );
            // Only the replace grants are conditioned: `.partial` WAL and
            // CNPG's `backup.info`.
            assert_eq!(
                command.contains("--condition"),
                role == "roles/storage.objectUser",
                "{command}"
            );
        }
        assert!(commands[2].contains(
            "resource.name.startsWith('projects/_/buckets/example-prod-postgres-backups/objects/') \
             && resource.name.endsWith('.partial')"
        ));
        assert!(commands[6].contains(
            "resource.name.startsWith('projects/_/buckets/example-prod-postgres-backups/objects/cnpg/') \
             && resource.name.endsWith('/backup.info')"
        ));
    }

    #[tokio::test]
    async fn dry_run_records_per_deployment_identity_and_bindings() {
        let client = GcpClient::new(Arc::new(StaticToken("t".into()))).with_dry_run();
        let config = SetupConfig {
            google_service_account_id: "example-a-web".into(),
            drive_service_account_id: "example-a-drive".into(),
            kubernetes_namespace: "example-a".into(),
            ..SetupConfig::default()
        };

        ensure_runtime_identity(
            &client,
            "neon-law-test",
            &config,
            &[
                "example-a-assets",
                "example-a-documents",
                "example-a-exports",
                "example-a-logs",
                "example-a-applications",
            ],
        )
        .await
        .unwrap();
        bind_kubernetes_accounts(&client, "neon-law-test", &config)
            .await
            .unwrap();

        let plan = client
            .recorded_calls()
            .iter()
            .map(|call| format!("{} {}", call.url, call.body.as_deref().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(plan.contains("example-a-web"));
        assert!(plan.contains("example-a-drive"));
        assert!(plan.contains("roles/secretmanager.secretAccessor"));
        assert!(plan.contains("roles/aiplatform.user"));
        assert!(plan.contains("roles/storage.objectAdmin"));
        assert!(plan.contains("gs://example-a-applications"));
        assert!(!plan.contains("allUsers"));
        assert!(!plan.contains("roles/storage.objectViewer"));
        assert!(plan.contains("neon-law-test.svc.id.goog[example-a/navigator-web]"));
        assert!(plan.contains("neon-law-test.svc.id.goog[example-a/workflows-service]"));
        assert!(plan.contains("roles/iam.serviceAccountTokenCreator"));
        // The runtime identity may sign as the Workspace account.
        assert!(client.recorded_calls().iter().any(|call| {
            let command = call.url.as_str();
            command.contains("add-iam-policy-binding example-a-drive@")
                && command.contains("roles/iam.serviceAccountTokenCreator")
                && command.contains("--member serviceAccount:example-a-web@")
        }));
        assert_eq!(client.recorded_calls().len(), 13);
    }

    /// ENG-1039: the archive writer can probe its bucket's policy, and that
    /// grant is part of setup rather than a hand-applied fix a reconcile
    /// would drop.
    #[tokio::test]
    async fn archive_probe_grant_is_bucket_get_on_the_archive_bucket_only() {
        let client = GcpClient::new(Arc::new(StaticToken("t".into()))).with_dry_run();
        let config = SetupConfig {
            google_service_account_id: "example-a-web".into(),
            ..SetupConfig::default()
        };
        super::ensure_archive_probe(&client, "example-deploy", &config, "example-archives")
            .await
            .unwrap();
        let calls = client.recorded_calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        let command = calls[0].url.as_str();
        assert!(command.contains("gs://example-archives"), "{command}");
        assert!(
            command.contains("serviceAccount:example-a-web@example-deploy.iam.gserviceaccount.com"),
            "{command}"
        );
        assert!(command.contains(super::ARCHIVE_PROBE_ROLE), "{command}");
        assert!(!command.contains("objectAdmin"), "{command}");
    }

    /// The first refused grant stops the setup and is named, with the
    /// provider's own reason.
    #[tokio::test]
    async fn a_refused_grant_stops_the_setup_and_is_named() {
        let client = GcpClient::new(Arc::new(StaticToken("t".into())));
        let config = SetupConfig::default();
        let project = "example-project";
        for (refused, operation) in [
            (PROJECT_ROLES[0], "bind deployment project role"),
            ("gs://example-assets", "bind deployment bucket role"),
        ] {
            let _tools = crate::test_env::cloud_tools_refusing(refused);
            let error = ensure_runtime_identity(&client, project, &config, &["example-assets"])
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(operation), "{error}");
            assert!(error.contains("PERMISSION_DENIED"), "{error}");
        }
        let _tools = crate::test_env::cloud_tools_refusing("add-iam-policy-binding");
        let backup = ensure_postgres_backup_access(&client, project, &config, "example-backups")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            backup.contains("bind PostgreSQL backup bucket role"),
            "{backup}"
        );
        let error = bind_kubernetes_accounts(&client, project, &config)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("bind deployment Kubernetes service account"));
    }
}
