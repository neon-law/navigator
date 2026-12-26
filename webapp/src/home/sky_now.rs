//! The sky over San Francisco now: the hour from the clock, and the weather from the National Weather Service.
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::golden_gate::{Scene, Sky, Weather};

/// The station at San Francisco International Airport. The request carries nothing about the visitor.
const STATION: &str = "https://api.weather.gov/stations/KSFO/observations/latest";
const KEEP: Duration = Duration::from_mins(15);

/// The last weather read, and when the server last asked.
static LAST: Mutex<(Weather, Option<Instant>)> = Mutex::new((Weather::Clear, None));

/// The present scene. A stale report is refreshed behind the page, so a slow or absent service never delays a visitor.
pub(super) fn scene() -> Scene {
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if last.1.is_none_or(|asked| asked.elapsed() > KEEP) {
        last.1 = Some(Instant::now());
        tokio::spawn(async {
            if let Some(weather) = observe(STATION).await {
                LAST.lock().unwrap_or_else(PoisonError::into_inner).0 = weather;
            }
        });
    }
    Scene {
        sky: Sky::now(),
        weather: last.0,
        chosen: false,
    }
}

async fn observe(station: &str) -> Option<Weather> {
    #[derive(serde::Deserialize)]
    struct Observation {
        properties: Properties,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Properties {
        text_description: String,
    }
    static HTTP: LazyLock<Option<reqwest::Client>> = LazyLock::new(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .user_agent("navigator")
            .build()
            .ok()
    });
    let response = HTTP.as_ref()?.get(station).send().await.ok()?;
    let report: Observation = response.error_for_status().ok()?.json().await.ok()?;
    let words = report.properties.text_description;
    (!words.trim().is_empty()).then(|| Weather::from_report(&words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_station_report_names_the_weather_and_a_failure_names_none() {
        async fn serve(status: axum::http::StatusCode, body: &'static str) -> Option<Weather> {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let app = axum::Router::new().fallback(move || async move {
                (status, [("content-type", "application/geo+json")], body)
            });
            tokio::spawn(async move { axum::serve(listener, app).await });
            observe(&url).await
        }
        let ok = axum::http::StatusCode::OK;
        let rain = r#"{"properties":{"textDescription":"Light Rain"}}"#;
        assert_eq!(serve(ok, rain).await, Some(Weather::Rain));
        let blank = r#"{"properties":{"textDescription":""}}"#;
        assert_eq!(serve(ok, blank).await, None);
        let down = axum::http::StatusCode::SERVICE_UNAVAILABLE;
        assert_eq!(serve(down, rain).await, None);
    }
}
