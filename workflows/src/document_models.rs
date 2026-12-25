//! The deployment's Vertex access, for the models a Firm lets read its
//! documents. The Firm names the location and the models
//! ([`store::document_index::Models`]); the deployment names only the Google
//! Cloud project that hosts them.

use std::sync::Arc;

use cloud::{
    EmbeddingRequest, EmbeddingTask, GeminiVertexAdapter, MetadataTokenSource, VertexError,
    VertexRequest, VertexResponse, VertexTokenSource, DEFAULT_METADATA_TOKEN_URL,
};
use store::document_index::Embedding;

use crate::email_summary_config::{harness_override, GCP_PROJECT_ENV};

/// Points the adapter at a test double, only under `NAVIGATOR_CI_HARNESS=1`.
const BASE_URL_ENV: &str = "NAVIGATOR_DOCUMENT_VERTEX_BASE_URL";

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Vertex calls on document text.
#[derive(Clone)]
pub struct DocumentModels {
    project_id: String,
    gemini: GeminiVertexAdapter,
}

impl DocumentModels {
    /// `None` when the deployment names no Google Cloud project.
    ///
    /// # Errors
    /// When an endpoint override is set outside the test harness.
    pub fn from_env() -> Result<Option<Self>, BoxError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Testable seam for [`Self::from_env`].
    ///
    /// # Errors
    /// See [`Self::from_env`].
    pub fn from_lookup<F: Fn(&str) -> Option<String>>(get: F) -> Result<Option<Self>, BoxError> {
        let Some(project_id) = get(GCP_PROJECT_ENV).filter(|id| !id.trim().is_empty()) else {
            return Ok(None);
        };
        let metadata = harness_override(&get, "GOOGLE_METADATA_URL")?
            .unwrap_or_else(|| DEFAULT_METADATA_TOKEN_URL.to_owned());
        let base_url = harness_override(&get, BASE_URL_ENV)?;
        let models = Self::connected(project_id, MetadataTokenSource::new(metadata), base_url)?;
        Ok(Some(models))
    }

    fn connected(
        project_id: String,
        tokens: Result<MetadataTokenSource, VertexError>,
        base_url: Option<String>,
    ) -> Result<Self, VertexError> {
        Self::new(project_id, Arc::new(tokens?), base_url)
    }

    /// # Errors
    /// When the HTTP client cannot be built.
    pub fn new(
        project_id: impl Into<String>,
        tokens: Arc<dyn VertexTokenSource>,
        base_url: Option<String>,
    ) -> Result<Self, VertexError> {
        let mut gemini = GeminiVertexAdapter::new(tokens)?;
        if let Some(base_url) = base_url {
            gemini = gemini.with_base_url(base_url);
        }
        Ok(Self {
            project_id: project_id.into(),
            gemini,
        })
    }

    /// Embed one passage or question with the Firm's chosen model.
    ///
    /// # Errors
    /// [`VertexError`] when the call fails or answers another size of vector.
    pub async fn embed(
        &self,
        location: &str,
        embedding: &Embedding,
        task: EmbeddingTask,
        text: &str,
    ) -> Result<Vec<f32>, VertexError> {
        self.gemini
            .embed(&EmbeddingRequest {
                project_id: &self.project_id,
                location,
                model: &embedding.model,
                dimensions: usize::try_from(embedding.dimensions)
                    .map_err(|_| VertexError::Configuration)?,
                task,
                text,
            })
            .await
    }

    /// Run one bounded prompt; this fills in the deployment's project.
    ///
    /// # Errors
    /// [`VertexError`] when the call fails.
    pub async fn generate(
        &self,
        mut request: VertexRequest,
    ) -> Result<VertexResponse, VertexError> {
        request.project_id.clone_from(&self.project_id);
        self.gemini.generate_content(&request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deployment_with_no_project_has_no_models_and_overrides_need_the_harness() {
        for (value, configured) in [(None, false), (Some(" "), false), (Some("synthetic"), true)] {
            let models = DocumentModels::from_lookup(|key| {
                value.filter(|_| key == GCP_PROJECT_ENV).map(str::to_owned)
            });
            assert_eq!(models.unwrap().is_some(), configured, "{value:?}");
        }
        let project = |key: &str| (key == GCP_PROJECT_ENV).then(|| "synthetic".to_owned());
        let hosted = |key: &str| {
            project(key).or_else(|| (key == BASE_URL_ENV).then(|| "http://example.test".into()))
        };
        assert!(DocumentModels::from_lookup(hosted).is_err());
        let harness =
            |key: &str| hosted(key).or_else(|| (key == "NAVIGATOR_CI_HARNESS").then(|| "1".into()));
        assert!(DocumentModels::from_lookup(harness).unwrap().is_some());
    }

    #[test]
    fn a_deployment_whose_token_source_cannot_be_built_has_no_models() {
        let refused = Err(VertexError::Configuration);
        let models = DocumentModels::connected("synthetic".into(), refused, None);
        assert!(matches!(models.err(), Some(VertexError::Configuration)));
    }

    #[test]
    fn a_metadata_override_needs_the_harness() {
        let hosted = |key: &str| match key {
            GCP_PROJECT_ENV => Some("synthetic".to_owned()),
            "GOOGLE_METADATA_URL" => Some("http://example.test".to_owned()),
            _ => None,
        };
        assert!(DocumentModels::from_lookup(hosted).is_err());
    }
}
