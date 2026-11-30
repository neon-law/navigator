#[derive(Debug)]
pub(super) struct Cdp {
    pub(super) command: &'static str,
    pub(super) params: serde_json::Value,
}

impl fantoccini::wd::WebDriverCompatibleCommand for Cdp {
    fn endpoint(
        &self,
        base_url: &url::Url,
        session_id: Option<&str>,
    ) -> Result<url::Url, url::ParseError> {
        base_url.join(&format!(
            "session/{}/goog/cdp/execute",
            session_id.unwrap_or_default()
        ))
    }

    fn method_and_body(&self, _request_url: &url::Url) -> (axum::http::Method, Option<String>) {
        (
            axum::http::Method::POST,
            Some(serde_json::json!({"cmd": self.command, "params": self.params}).to_string()),
        )
    }
}

/// Device metrics avoid Chromium's minimum desktop window width on phone checks.
pub(super) async fn set_viewport(c: &fantoccini::Client, width: u32, height: u32) {
    c.set_window_size(width, height)
        .await
        .expect("browser window");
    c.issue_cmd(Cdp {
        command: "Emulation.setDeviceMetricsOverride",
        params: serde_json::json!({
            "width": width, "height": height, "deviceScaleFactor": 1, "mobile": width < 768
        }),
    })
    .await
    .expect("device metrics accepted");
}
