//! A Project's Navigator version is what its repository's `navigator.yaml` pins.

#[path = "support/native_project.rs"]
mod native_project;

use store::application_store::ApplicationStore;
use store::projects::{find_by_id, record_manifest, Project};

async fn read(id: uuid::Uuid) -> Project {
    find_by_id(&ApplicationStore::uninitialized(), id)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn the_recorded_version_follows_the_manifest() {
    store::test_support::with_postgres(async {
        let id = native_project::create("navigator-version").await.id;
        assert_eq!(read(id).await.navigator_version, None);

        let manifest = Some("version: 26.12.1\nproject:\n  name: sample-estate\n");
        record_manifest(id, manifest).await.unwrap();
        let recorded = read(id).await;
        assert_eq!(recorded.navigator_version.as_deref(), Some("26.12.1"));

        record_manifest(id, manifest).await.unwrap();
        assert_eq!(read(id).await, recorded, "an unchanged pin writes nothing");

        // No manifest, no pin, and text that is not a manifest are all unknown.
        for unknown in [None, Some("project:\n  name: sample-estate\n"), Some("- [")] {
            record_manifest(id, manifest).await.unwrap();
            record_manifest(id, unknown).await.unwrap();
            assert_eq!(read(id).await.navigator_version, None, "{unknown:?}");
        }
    })
    .await;
}
