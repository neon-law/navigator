//! The operator resumes the recorded follow-up without applying it twice.
use std::process::Output;

use store::{project_code_rename, projects};

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[tokio::test]
async fn a_project_code_rename_reports_and_resumes_the_pending_repository_url() {
    store::test_support::with_native_application_fixture(|db, pg| async move {
        let (firm, _) =
            store::test_support::seed_firm_with_new_brand(&db, "synthetic-rename-firm").await;
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Rename Project")
                .await;
        let old_url = format!("https://forge.example.test/synthetic/{}.git", project.code);
        projects::set_repository_url(&db, project.id, Some(old_url.as_str()))
            .await
            .unwrap();
        let renamed =
            project_code_rename::rename_project_code(&db, project.id, "synthetic-revised-project")
                .await
                .unwrap();
        let id = renamed.job.id.to_string();
        let scratch = tempfile::tempdir().unwrap();
        let options = pg.pool().connect_options();
        let command_for = |id: &str, args: &[&str]| {
            let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_hudson"));
            command
                .env_clear()
                .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|path| ("LLVM_PROFILE_FILE", path)))
                .current_dir(scratch.path())
                .env("NAVIGATOR_POSTGRES_HOST", options.get_host())
                .env("NAVIGATOR_POSTGRES_PORT", options.get_port().to_string())
                .env(
                    "NAVIGATOR_POSTGRES_DATABASE",
                    options.get_database().unwrap(),
                )
                .env("NAVIGATOR_POSTGRES_USER", options.get_username())
                .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
                .env("NAVIGATOR_POSTGRES_SSLMODE", "disable")
                .args(["ops", "forgejo", "apply-project-code-rename", "--job", id])
                .args(args);
            command
        };
        let command = |args: &[&str]| command_for(&id, args);
        let pending = stdout(&command(&[]).output().await.unwrap());
        assert!(pending.contains("pending repository_url"));
        assert!(pending.contains("pending project_folder_root"));

        // The operator already renamed the repository and records that fact.
        // Applying with no Forgejo endpoint then repairs only the recorded URL.
        let confirmed = stdout(
            &command(&["--complete", "forgejo_repository"])
                .output()
                .await
                .unwrap(),
        );
        assert!(confirmed.contains("done forgejo_repository"));
        let unknown = command(&["--complete", "unknown"]).output().await.unwrap();
        assert!(!unknown.status.success());
        for _ in 0..2 {
            let applied = stdout(&command(&["--apply"]).output().await.unwrap());
            assert!(applied.contains("done repository_url"));
            assert!(applied.contains("pending project_folder_root"));
        }
        let project = projects::find_by_id(&db, project.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(project.code, "synthetic-revised-project");
        assert_eq!(
            project.repository_url.as_deref(),
            Some("https://forge.example.test/synthetic/synthetic-revised-project.git")
        );

        // A Project with no Firm owes no Forgejo rename, and one with no recorded URL owes no URL repair.
        let bare =
            store::test_support::seed_project_on_firm(&db, None, "Synthetic Bare Project").await;
        let renamed = project_code_rename::rename_project_code(&db, bare.id, "synthetic-bare-code")
            .await
            .unwrap();
        let id = renamed.job.id.to_string();
        let applied = stdout(&command_for(&id, &["--apply"]).output().await.unwrap());
        assert!(!applied.contains("forgejo_repository"), "{applied}");
        assert!(!applied.contains("repository_url"), "{applied}");
        assert!(applied.contains("pending project_folder_root"), "{applied}");
    })
    .await;
}
