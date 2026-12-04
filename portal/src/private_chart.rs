//! Private, request-local Astrology Chart calculation.
//!
//! Consent authorizes this response only. Neither original input nor results enter a
//! shared cache, a standing store, a recovery archive, or a public map adapter.

use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::Arc;

use axum::extract::{rejection::JsonRejection, Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use ephemeris::{
    AstrologyChartProvider, AstrologyChartRequest, BirthTime, ChartError, HouseSystem,
    LocalBirthTime,
};
use serde::Deserialize;
use uuid::Uuid;
use webapp::astrology_chart::calculated::CalculatedChart;

use crate::api::{ApiState, AuthedSession};

const PATH_SUFFIX: &str = "/astrology-chart";
/// The signed-in Person's own chart door, outside any Project.
pub(crate) const PERSONAL_PATH: &str = "/app/api/astrology-chart";
/// Longest accepted city or country name.
const MAX_PLACE_CHARS: usize = 128;
pub(crate) const MAX_BODY_BYTES: usize = 16 * 1024;

/// Immutable verified sources may be shared; personal calculation results may not.
trait CalculateChart: Send + Sync {
    fn calculate(&self, request: &AstrologyChartRequest) -> Result<CalculatedChart, ChartError>;
}

impl CalculateChart for AstrologyChartProvider {
    fn calculate(&self, request: &AstrologyChartRequest) -> Result<CalculatedChart, ChartError> {
        let result = self.calculate_uncached(request)?;
        CalculatedChart::from_response(&result)
    }
}

/// The loaded calculator, once verified sources are available. Loading from
/// object storage finishes after boot, so the door answers 503 until then.
#[derive(Clone, Default)]
pub(crate) struct ChartCalculator(Arc<std::sync::OnceLock<Arc<dyn CalculateChart>>>);

/// The object-storage prefix that holds the pinned kernels, by manifest name.
pub(crate) const STORAGE_PREFIX: &str = "ephemeris/";

fn manifest() -> Result<ephemeris::EphemerisManifest, serde_json::Error> {
    serde_json::from_str(include_str!("../../ephemeris/manifest.json"))
}

fn unavailable() {
    tracing::warn!("private chart calculation unavailable: verified sources required");
}

/// Pinned kernel bytes already read from object storage.
struct FetchedStore(std::collections::HashMap<String, Vec<u8>>);

impl ephemeris::EphemerisStore for FetchedStore {
    fn read(&self, name: &str) -> Result<Vec<u8>, ephemeris::EphemerisError> {
        self.0
            .get(name)
            .cloned()
            .ok_or_else(|| ephemeris::EphemerisError::Io {
                path: format!("{STORAGE_PREFIX}{name}"),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "kernel not stored"),
            })
    }
}

impl ChartCalculator {
    fn ready(provider: AstrologyChartProvider) -> Self {
        let calculator = Self::default();
        let _ = calculator.0.set(Arc::new(provider));
        calculator
    }

    fn get(&self) -> Option<Arc<dyn CalculateChart>> {
        self.0.get().cloned()
    }

    /// Load verified kernels from `NAVIGATOR_EPHEMERIS_DIR` when it is set
    /// (local development), otherwise from the deployment's private object
    /// storage under [`STORAGE_PREFIX`]. Either way every file must match its
    /// pinned SHA-256; a missing or unverified source keeps the door at 503.
    pub(crate) fn from_env_or_storage(storage: Arc<dyn cloud::StorageService>) -> Self {
        if std::env::var_os(ephemeris::DATA_DIR_ENV).is_some() {
            let loaded = manifest()
                .map_err(|error| error.to_string())
                .and_then(|manifest| {
                    let store =
                        ephemeris::FilesystemStore::from_env().map_err(|e| e.to_string())?;
                    AstrologyChartProvider::load(&store, &manifest, NonZeroUsize::MIN)
                        .map_err(|e| e.to_string())
                });
            return loaded.map_or_else(
                |_| {
                    unavailable();
                    Self::default()
                },
                Self::ready,
            );
        }
        let calculator = Self::default();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let slot = calculator.clone();
            runtime.spawn(async move { slot.load_from_storage(storage.as_ref()).await });
        }
        calculator
    }

    async fn load_from_storage(&self, storage: &dyn cloud::StorageService) {
        let Ok(manifest) = manifest() else {
            return unavailable();
        };
        let mut files = std::collections::HashMap::new();
        for file in &manifest.files {
            match storage.get(&format!("{STORAGE_PREFIX}{}", file.name)).await {
                Ok(object) => {
                    files.insert(file.name.clone(), object.bytes);
                }
                Err(_) => return unavailable(),
            }
        }
        let store = FetchedStore(files);
        let loaded = tokio::task::spawn_blocking(move || {
            AstrologyChartProvider::load(&store, &manifest, NonZeroUsize::MIN)
        })
        .await;
        match loaded {
            Ok(Ok(provider)) => {
                let _ = self.0.set(Arc::new(provider));
                tracing::info!("private chart calculation loaded verified kernels from storage");
            }
            _ => unavailable(),
        }
    }
}

/// Keep an explicitly supplied in-process calculator when composing the router.
pub(crate) async fn inject_calculator(
    State(calculator): State<ChartCalculator>,
    mut request: Request,
    next: Next,
) -> Response {
    if request.extensions().get::<ChartCalculator>().is_none() {
        request.extensions_mut().insert(calculator);
    }
    next.run(request).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChartInput {
    consent: bool,
    purpose: Purpose,
    birth_time: BirthInput,
    longitude_deg: f64,
    latitude_deg: f64,
    bodies: Vec<String>,
    #[serde(default)]
    houses: Houses,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Purpose {
    PersonalReflection,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Houses {
    #[default]
    None,
    Equal,
    WholeSign,
    Placidus,
}

/// The signed-in Person's own chart: a birth date, an optional local clock,
/// and a birth place the offline index resolves to coordinates and the
/// historical UTC offset.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PersonalChartInput {
    consent: bool,
    purpose: Purpose,
    birth: Option<PlaceBirth>,
    bodies: Vec<String>,
    #[serde(default)]
    houses: Houses,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceBirth {
    date: NaiveDate,
    time: Option<NaiveTime>,
    city: String,
    country: String,
}

/// Request one chart for these civil inputs, with the selected bodies and houses.
fn chart_request(
    birth_time: BirthTime,
    longitude_deg: f64,
    latitude_deg: f64,
    bodies: &[String],
    houses: &Houses,
) -> Result<AstrologyChartRequest, ()> {
    let mut request = AstrologyChartRequest::new(birth_time, longitude_deg, latitude_deg);
    request.bodies = bodies
        .iter()
        .map(|name| {
            ephemeris::lines::CHART_BODIES
                .into_iter()
                .find(|body| body.name() == name)
                .ok_or(())
        })
        .collect::<Result<_, _>>()?;
    request.settings.houses = match houses {
        Houses::None => HouseSystem::None,
        Houses::Equal => HouseSystem::Equal,
        Houses::WholeSign => HouseSystem::WholeSign,
        Houses::Placidus => HouseSystem::Placidus,
    };
    request.resolve().map_err(|_| ())?;
    Ok(request)
}

/// Why a birth place could not become a chart request.
enum PlaceRefusal {
    Unknown,
    Invalid,
}

impl PlaceBirth {
    fn request(
        self,
        bodies: &[String],
        houses: &Houses,
    ) -> Result<AstrologyChartRequest, PlaceRefusal> {
        let PlaceBirth {
            date,
            time,
            city,
            country,
        } = self;
        if [&city, &country]
            .iter()
            .any(|name| name.trim().is_empty() || name.chars().count() > MAX_PLACE_CHARS)
        {
            return Err(PlaceRefusal::Invalid);
        }
        let place = geotime::resolve(city.trim(), country.trim(), date, time)
            .map_err(|_| PlaceRefusal::Unknown)?;
        let birth_time = if time.is_some() {
            BirthTime::Exact(LocalBirthTime {
                local: place.local,
                zone: place.zone,
                offset_seconds: Some(place.offset.local_minus_utc()),
            })
        } else {
            BirthTime::Unknown {
                date,
                zone: place.zone,
            }
        };
        chart_request(birth_time, place.longitude, place.latitude, bodies, houses)
            .map_err(|()| PlaceRefusal::Invalid)
    }
}

#[derive(Deserialize)]
#[serde(tag = "precision", rename_all = "snake_case", deny_unknown_fields)]
enum BirthInput {
    Exact {
        local: NaiveDateTime,
        zone: String,
        offset_seconds: Option<i32>,
    },
    Approximate {
        local: NaiveDateTime,
        zone: String,
        offset_seconds: Option<i32>,
        uncertainty_seconds: NonZeroU32,
    },
    Unknown {
        date: NaiveDate,
        zone: String,
    },
}

impl ChartInput {
    fn request(self) -> Result<AstrologyChartRequest, ()> {
        let birth_time = match self.birth_time {
            BirthInput::Exact {
                local,
                zone,
                offset_seconds,
            } => BirthTime::Exact(LocalBirthTime {
                local,
                zone: zone.parse().map_err(|_| ())?,
                offset_seconds,
            }),
            BirthInput::Approximate {
                local,
                zone,
                offset_seconds,
                uncertainty_seconds,
            } => BirthTime::Approximate {
                local: LocalBirthTime {
                    local,
                    zone: zone.parse().map_err(|_| ())?,
                    offset_seconds,
                },
                uncertainty_seconds,
            },
            BirthInput::Unknown { date, zone } => BirthTime::Unknown {
                date,
                zone: zone.parse().map_err(|_| ())?,
            },
        };
        chart_request(
            birth_time,
            self.longitude_deg,
            self.latitude_deg,
            &self.bodies,
            &self.houses,
        )
    }
}

fn refusal(status: StatusCode, message: &'static str) -> Response {
    (status, message).into_response()
}

pub(crate) async fn calculate(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    Path(project_id): Path<Uuid>,
    calculator: Option<Extension<ChartCalculator>>,
    body: Result<Json<ChartInput>, JsonRejection>,
) -> Response {
    // A client view is read-only even when its original actor has a firm-side role.
    if session.viewing_as_dri.is_some() {
        return refusal(StatusCode::FORBIDDEN, "read-only view");
    }
    let viewer = store::access::matter_viewer(
        &state.application_store,
        session.person_id,
        session.role,
        project_id,
    )
    .await;
    if !matches!(
        viewer,
        Ok(Some(
            store::access::MatterViewer::Lawyer
                | store::access::MatterViewer::LawyerDri
                | store::access::MatterViewer::Client
                | store::access::MatterViewer::ClientDri
        ))
    ) {
        return refusal(StatusCode::NOT_FOUND, "matter not found");
    }
    let input = match body {
        Ok(Json(input)) => input,
        Err(error) => return body_refusal(&error),
    };
    // The closed purpose enum cannot repurpose consent for storage or publication.
    let Purpose::PersonalReflection = &input.purpose;
    if !input.consent {
        return consent_refusal();
    }
    let Ok(request) = input.request() else {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid birth time, location, or calculation selection",
        );
    };
    respond(calculator, &request)
}

/// Calculate the signed-in Person's own chart from a birth date, clock, and
/// place. Any interactive session may calculate; CI and other scoped
/// machine sessions and read-only client views are refused.
pub(crate) async fn calculate_personal(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    calculator: Option<Extension<ChartCalculator>>,
    body: Result<Json<PersonalChartInput>, JsonRejection>,
) -> Response {
    personal_response(&state.application_store, session, calculator, body).await
}

async fn personal_response(
    application_store: &store::application_store::ApplicationStore,
    session: crate::session::SessionData,
    calculator: Option<Extension<ChartCalculator>>,
    body: Result<Json<PersonalChartInput>, JsonRejection>,
) -> Response {
    if session.viewing_as_dri.is_some() {
        return refusal(StatusCode::FORBIDDEN, "read-only view");
    }
    if session.scope.is_some() || session.source == crate::session::SessionSource::Ci {
        return refusal(StatusCode::FORBIDDEN, "machine sessions cannot calculate");
    }
    let input = match body {
        Ok(Json(input)) => input,
        Err(error) => return body_refusal(&error),
    };
    let Purpose::PersonalReflection = &input.purpose;
    if !input.consent {
        return consent_refusal();
    }
    let birth = if let Some(birth) = input.birth {
        birth
    } else {
        let Some(person_id) = crate::profile_birth_details::profile_person(&session) else {
            return refusal(StatusCode::FORBIDDEN, "a Vesta profile session is required");
        };
        let Ok(db) = application_store.postgres().await else {
            return refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "profile details are unavailable",
            );
        };
        match store::person_birth_details::read(&db, person_id).await {
            Ok(Some(birth)) => PlaceBirth {
                date: birth.birth_date,
                time: Some(birth.birth_time),
                city: birth.city,
                country: birth.country,
            },
            Ok(None) => {
                return refusal(StatusCode::NOT_FOUND, "save birth details in your profile")
            }
            Err(_) => {
                return refusal(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "profile details are unavailable",
                )
            }
        }
    };
    match birth.request(&input.bodies, &input.houses) {
        Ok(request) => respond(calculator, &request),
        Err(PlaceRefusal::Unknown) => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the birth city or country is not in the place index",
        ),
        Err(PlaceRefusal::Invalid) => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid birth date, time, place, or calculation selection",
        ),
    }
}

fn body_refusal(error: &JsonRejection) -> Response {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            "calculation input is too large",
        )
    } else {
        refusal(StatusCode::BAD_REQUEST, "invalid calculation input")
    }
}

fn consent_refusal() -> Response {
    refusal(
        StatusCode::UNPROCESSABLE_ENTITY,
        "explicit calculation consent is required",
    )
}

fn respond(
    calculator: Option<Extension<ChartCalculator>>,
    request: &AstrologyChartRequest,
) -> Response {
    let Some(calculator) = calculator.and_then(|Extension(calculator)| calculator.get()) else {
        return refusal(
            StatusCode::SERVICE_UNAVAILABLE,
            "verified calculation sources are unavailable",
        );
    };
    // Bodies use already loaded source bytes, with no I/O or queued work.
    // All retained personal values belong to this calculation and response.
    match calculator.calculate(request) {
        Ok(chart) => Json(chart).into_response(),
        Err(_) => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "calculation is unavailable for this input",
        ),
    }
}

/// Wrap the session/policy/CSRF stack so early refusals are private too.
pub(crate) async fn no_store(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let is_chart = path == PERSONAL_PATH
        || (path.starts_with("/app/api/projects/") && path.ends_with(PATH_SUFFIX));
    let mut response = if is_chart && request.uri().query().is_some() {
        refusal(
            StatusCode::BAD_REQUEST,
            "submit calculation inputs in the request body",
        )
    } else {
        next.run(request).await
    };
    if is_chart {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{DriView, SessionData, SessionSource};
    use std::sync::Mutex;

    /// What reached the calculator.
    #[derive(Clone)]
    struct Seen {
        longitude: f64,
        latitude: f64,
        bodies: Vec<&'static str>,
        houses: HouseSystem,
        offset: Option<i32>,
    }

    /// Records what reached the calculator, then declines to calculate.
    #[derive(Default)]
    struct Recorder(Mutex<Option<Seen>>);

    impl CalculateChart for Recorder {
        fn calculate(
            &self,
            request: &AstrologyChartRequest,
        ) -> Result<CalculatedChart, ChartError> {
            let offset = match &request.birth_time {
                BirthTime::Exact(local) => local.offset_seconds,
                _ => None,
            };
            *self.0.lock().expect("recorder lock") = Some(Seen {
                longitude: request.longitude_deg,
                latitude: request.latitude_deg,
                bodies: request.bodies.iter().map(|body| body.name()).collect(),
                houses: request.settings.houses.clone(),
                offset,
            });
            Err(ChartError::CalculationFailed)
        }
    }

    fn input(city: &str, consent: bool) -> Json<PersonalChartInput> {
        Json(
            serde_json::from_value(serde_json::json!({
                "consent": consent,
                "purpose": "personal_reflection",
                "birth": {"date": "1990-06-15", "time": "10:30", "city": city, "country": "US"},
                "bodies": ["sun", "true_node", "true_south_node", "mean_lilith"],
                "houses": "placidus",
            }))
            .expect("valid synthetic input"),
        )
    }

    async fn status(
        session: SessionData,
        calculator: Option<Arc<dyn CalculateChart>>,
        body: Json<PersonalChartInput>,
    ) -> StatusCode {
        let chart = ChartCalculator::default();
        if let Some(calculator) = calculator {
            let _ = chart.0.set(calculator);
        }
        personal_response(
            &store::application_store::ApplicationStore::uninitialized(),
            session,
            Some(Extension(chart)),
            Ok(body),
        )
        .await
        .status()
    }

    fn person() -> SessionData {
        SessionData::fresh("synthetic-person", store::persons::Role::Client)
    }

    #[tokio::test]
    async fn machine_sessions_and_read_only_views_cannot_calculate() {
        let mut ci = person();
        ci.source = SessionSource::Ci;
        assert_eq!(
            status(ci, None, input("New York City", true)).await,
            StatusCode::FORBIDDEN
        );
        let mut viewing = person();
        viewing.viewing_as_dri = Some(DriView {
            actor_sub: "synthetic-actor".into(),
            actor_email: None,
            actor_person_id: None,
            target_name: "Synthetic Client".into(),
            target_email: "client@example.com".into(),
            project_code: None,
        });
        assert_eq!(
            status(viewing, None, input("New York City", true)).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn consent_a_known_place_and_loaded_sources_are_required() {
        assert_eq!(
            status(person(), None, input("New York City", false)).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let recorder = Arc::new(Recorder::default());
        assert_eq!(
            status(
                person(),
                Some(recorder.clone()),
                input("Atlantis Synthetic", true)
            )
            .await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert!(recorder.0.lock().expect("recorder lock").is_none());
        assert_eq!(
            status(person(), None, input("New York City", true)).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn the_birth_place_resolves_to_coordinates_and_its_historical_offset() {
        let recorder = Arc::new(Recorder::default());
        status(
            person(),
            Some(recorder.clone()),
            input("New York City", true),
        )
        .await;
        let seen = recorder
            .0
            .lock()
            .expect("recorder lock")
            .clone()
            .expect("the calculator received the resolved request");
        assert!((seen.longitude - (-74.005_97)).abs() < 1e-5);
        assert!((seen.latitude - 40.714_27).abs() < 1e-5);
        assert_eq!(
            seen.offset,
            Some(-4 * 3600),
            "June 1990 is daylight time in New York"
        );
        assert_eq!(seen.houses, HouseSystem::Placidus);
        assert_eq!(
            seen.bodies,
            ["sun", "true_node", "true_south_node", "mean_lilith"]
        );
    }

    #[tokio::test]
    async fn personal_chart_responses_are_private_and_refuse_query_inputs() {
        use tower::ServiceExt;
        let app = axum::Router::new()
            .route(
                PERSONAL_PATH,
                axum::routing::post(|| async { "calculated" }),
            )
            .layer(axum::middleware::from_fn(no_store));
        for uri in [
            PERSONAL_PATH.to_owned(),
            format!("{PERSONAL_PATH}?city=synthetic"),
        ] {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::post(&uri)
                        .body(axum::body::Body::empty())
                        .expect("request"),
                )
                .await
                .expect("response");
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            if uri.contains('?') {
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            }
        }
    }

    #[tokio::test]
    async fn kernels_load_from_private_storage_only_when_every_pin_verifies() {
        let root = tempfile::tempdir().expect("temporary storage");
        let storage = cloud::fs::FsStorage::new(root.path())
            .await
            .expect("storage");
        let calculator = ChartCalculator::default();
        calculator.load_from_storage(&storage).await;
        assert!(
            calculator.get().is_none(),
            "missing kernels keep the door closed"
        );
        for file in manifest().expect("pinned manifest").files {
            cloud::StorageService::put(
                &storage,
                &format!("{STORAGE_PREFIX}{}", file.name),
                b"not the pinned kernel",
                "application/octet-stream",
            )
            .await
            .expect("stored");
        }
        calculator.load_from_storage(&storage).await;
        assert!(
            calculator.get().is_none(),
            "unverified bytes keep the door closed"
        );
        let Some(dir) = std::env::var_os(ephemeris::DATA_DIR_ENV) else {
            eprintln!("skipping verified load: pinned reference kernels are unavailable");
            return;
        };
        for file in manifest().expect("pinned manifest").files {
            let bytes = std::fs::read(std::path::Path::new(&dir).join(&file.name)).expect("kernel");
            cloud::StorageService::put(
                &storage,
                &format!("{STORAGE_PREFIX}{}", file.name),
                &bytes,
                "application/octet-stream",
            )
            .await
            .expect("stored");
        }
        calculator.load_from_storage(&storage).await;
        assert!(
            calculator.get().is_some(),
            "verified kernels load from storage"
        );
    }
}
