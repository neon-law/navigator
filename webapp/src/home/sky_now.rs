//! The sky over San Francisco now: the hour from the clock, and the weather from the National Weather Service.
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;

use super::golden_gate::{Scene, Sky, Weather};

/// The station at San Francisco International Airport. The request carries nothing about the visitor.
const STATION: &str = "https://api.weather.gov/stations/KSFO/observations/latest";
const KEEP: Duration = Duration::from_mins(15);

/// The last weather read, and when the server last asked.
type Report = Mutex<(Weather, Option<Instant>)>;

static LAST: Report = Mutex::new((Weather::Clear, None));

/// The present scene. A stale report is refreshed behind the page, so a slow or absent service never delays a visitor.
pub(super) fn scene() -> Scene {
    let (weather, _) = weather(&LAST, STATION);
    Scene {
        sky: Sky::now(),
        weather,
        chosen: false,
    }
}

/// The last weather read, and the refresh this call started when that report was stale.
fn weather(report: &'static Report, station: &'static str) -> (Weather, Option<JoinHandle<()>>) {
    let mut last = report.lock().unwrap_or_else(PoisonError::into_inner);
    let fresh = last.1.is_some_and(|asked| asked.elapsed() <= KEEP);
    let refresh = (!fresh).then(|| {
        last.1 = Some(Instant::now());
        tokio::spawn(async move {
            if let Some(weather) = observe(station).await {
                report.lock().unwrap_or_else(PoisonError::into_inner).0 = weather;
            }
        })
    });
    (last.0, refresh)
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
    use axum::http::StatusCode;

    const RAIN: &str = r#"{"properties":{"textDescription":"Light Rain"}}"#;
    const OK: StatusCode = StatusCode::OK;
    const DOWN: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

    async fn station(status: StatusCode, body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(move || async move {
            (status, [("content-type", "application/geo+json")], body)
        });
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    }

    #[tokio::test]
    async fn a_station_report_names_the_weather_and_a_failure_names_none() {
        assert_eq!(observe(&station(OK, RAIN).await).await, Some(Weather::Rain));
        let blank = r#"{"properties":{"textDescription":""}}"#;
        assert_eq!(observe(&station(OK, blank).await).await, None);
        assert_eq!(observe(&station(DOWN, RAIN).await).await, None);
    }

    #[tokio::test]
    async fn a_page_shows_the_last_report_and_refreshes_a_stale_one_behind_it() {
        for (status, then) in [(OK, Weather::Rain), (DOWN, Weather::Fog)] {
            let report: &'static Report = Box::leak(Box::new(Mutex::new((Weather::Fog, None))));
            let url: &'static str = station(status, RAIN).await.leak();

            let (shown, refresh) = weather(report, url);
            assert_eq!(shown, Weather::Fog, "the page does not wait for the report");
            refresh
                .expect("a report never asked for is stale")
                .await
                .unwrap();

            let (shown, refresh) = weather(report, url);
            assert_eq!(shown, then, "{status}");
            assert!(refresh.is_none(), "a fresh report is not asked for again");
        }
    }
}
