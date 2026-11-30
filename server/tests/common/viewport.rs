/// Device metrics avoid Chromium's minimum desktop window width on phone checks.
pub(super) async fn set_viewport(c: &fantoccini::Client, width: u32, height: u32) {
    c.set_window_size(width, height)
        .await
        .expect("browser window");
    let session = c
        .session_id()
        .await
        .expect("WebDriver session")
        .expect("active session");
    reqwest::Client::new()
        .post(format!("{}/session/{session}/goog/cdp/execute", features::webdriver::webdriver_url().trim_end_matches('/')))
        .json(&serde_json::json!({
            "cmd": "Emulation.setDeviceMetricsOverride",
            "params": { "width": width, "height": height, "deviceScaleFactor": 1, "mobile": width < 768 },
        }))
        .send().await.expect("set device metrics")
        .error_for_status().expect("device metrics accepted");
}
