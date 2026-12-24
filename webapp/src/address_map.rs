//! Project and Firm address presentation. A preview travels with its authorized
//! view as an inline raster, so there is no address or tile URL to fetch.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostalAddress {
    pub lines: Vec<String>,
    pub map: Option<AddressMap>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressMap {
    pub(crate) png: String,
    // Marker position in tenths of a percent within the tile.
    pub(crate) x: u16,
    pub(crate) y: u16,
}

#[component]
pub fn AddressDisplay(address: PostalAddress) -> Element {
    rsx! {
        div { class: "postal-address",
            for line in &address.lines {
                span { class: "postal-address__line", "{line}" }
            }
            if let Some(map) = &address.map {
                figure { class: "postal-address__map",
                    div { class: "postal-address__tile",
                        img { src: "data:image/png;base64,{map.png}", alt: "Map preview of this address", width: "256", height: "256" }
                        span {
                            class: "postal-address__pin",
                            style: "left:{f32::from(map.x) / 10.0}%;top:{f32::from(map.y) / 10.0}%",
                            aria_hidden: "true",
                        }
                    }
                    figcaption {
                        a { href: "https://www.openstreetmap.org/copyright", rel: "noreferrer", "© OpenStreetMap contributors" }
                    }
                }
            }
        }
    }
}

#[cfg(feature = "server")]
mod server {
    use super::{AddressMap, PostalAddress};
    use base64::Engine as _;
    use reqwest::Url;
    use sha2::{Digest as _, Sha256};
    use std::{
        collections::HashMap,
        fmt::Write as _,
        path::{Path, PathBuf},
        sync::LazyLock,
        time::Duration,
    };
    use store::addresses::{Address, AddressPoint};

    static HTTP: LazyLock<Option<reqwest::Client>> = LazyLock::new(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .ok()
    });

    #[derive(serde::Deserialize)]
    struct Candidate {
        lat: String,
        lon: String,
        address: HashMap<String, String>,
    }

    fn private_search(value: &str) -> Option<Url> {
        let mut url = Url::parse(value).ok()?;
        let host = url.host_str()?;
        if !(host.ends_with(".svc.cluster.local") || matches!(host, "127.0.0.1" | "[::1]"))
            || !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        url.path_segments_mut().ok()?.pop_if_empty().push("search");
        Some(url)
    }

    fn matching_point(
        candidates: &[Candidate],
        number: &str,
        street: &str,
        postcode: &str,
        country: &str,
    ) -> Option<AddressPoint> {
        let [candidate] = candidates else { return None };
        let matches = |key: &str, value: &str| {
            candidate
                .address
                .get(key)
                .is_some_and(|found| found.eq_ignore_ascii_case(value))
        };
        if !matches("house_number", number)
            || !matches("road", street)
            || !matches("postcode", postcode)
            || !matches("country_code", country)
        {
            return None;
        }
        AddressPoint::new(candidate.lon.parse().ok()?, candidate.lat.parse().ok()?)
    }

    async fn resolve(address: &Address) -> Option<AddressPoint> {
        let (number, street) = address.line1.trim().split_once(char::is_whitespace)?;
        if !number.bytes().any(|byte| byte.is_ascii_digit())
            || !number
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || street.trim().is_empty()
            || address.postal_code.is_empty()
            || address.country.len() != 2
        {
            return None;
        }
        let url = private_search(&std::env::var("NAVIGATOR_NOMINATIM_URL").ok()?)?;
        let candidates: Vec<Candidate> = HTTP
            .as_ref()?
            .get(url)
            .query(&[
                ("street", address.line1.as_str()),
                ("city", address.city.as_str()),
                ("state", address.region.as_str()),
                ("postalcode", address.postal_code.as_str()),
                ("countrycodes", address.country.as_str()),
                ("addressdetails", "1"),
                ("format", "jsonv2"),
                ("limit", "2"),
            ])
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
        let point = matching_point(
            &candidates,
            number,
            street.trim(),
            &address.postal_code,
            &address.country,
        )?;
        store::addresses::record_point(address, point)
            .await
            .ok()?
            .then_some(point)
    }

    const ZOOM: u32 = 16;

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn tile(point: AddressPoint) -> Option<(u32, u32, u16, u16)> {
        let (longitude, latitude) = point.degrees();
        if latitude.abs() > 85.051_128_7 {
            return None;
        }
        let side = f64::from(1_u32 << ZOOM);
        let x = ((longitude + 180.0) / 360.0 * side).rem_euclid(side);
        let y = ((1.0 - latitude.to_radians().tan().asinh() / std::f64::consts::PI) * 0.5 * side)
            .clamp(0.0, side - f64::EPSILON * side);
        Some((
            x as u32,
            y as u32,
            (x.fract() * 1000.0) as u16,
            (y.fract() * 1000.0) as u16,
        ))
    }

    fn read_png(path: PathBuf) -> Option<String> {
        use std::io::Read as _;
        const LIMIT: u64 = 512 * 1024;
        let mut png = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(LIMIT + 1)
            .read_to_end(&mut png)
            .ok()?;
        (png.len() as u64 <= LIMIT && png.starts_with(b"\x89PNG\r\n\x1a\n"))
            .then(|| base64::engine::general_purpose::STANDARD.encode(png))
    }

    fn osm_directory() -> Option<PathBuf> {
        std::env::var_os("NAVIGATOR_OSM_DIRECTORY").map(PathBuf::from)
    }

    fn preview(directory: &Path, point: AddressPoint) -> Option<AddressMap> {
        let (column, row, x, y) = tile(point)?;
        let png = read_png(directory.join(format!("{ZOOM}/{column}/{row}.png")))?;
        Some(AddressMap { png, x, y })
    }

    /// The caller has already authorized the address. Neither its exact point
    /// nor the tile coordinates need to be serialized to the browser.
    pub async fn from_address(address: Address) -> PostalAddress {
        let point = match address.point {
            Some(point) => Some(point),
            None => resolve(&address).await,
        };
        placed(&address, point, osm_directory().as_deref())
    }

    fn placed(
        address: &Address,
        point: Option<AddressPoint>,
        directory: Option<&Path>,
    ) -> PostalAddress {
        PostalAddress {
            lines: address.postal_lines(),
            map: point.and_then(|point| preview(directory?, point)),
        }
    }

    /// Published and Project-authored address text can be provisioned with an
    /// offline point in the same local map corpus. Exact text keys prevent an
    /// edited location from reusing its previous map.
    pub fn from_lines(lines: Vec<String>) -> PostalAddress {
        let map = lines_map(osm_directory().as_deref(), &lines);
        PostalAddress { lines, map }
    }

    fn lines_map(directory: Option<&Path>, lines: &[String]) -> Option<AddressMap> {
        use std::io::Read as _;

        let directory = directory?;
        let key = Sha256::digest(lines.join("\n").as_bytes());
        let mut filename = String::new();
        for byte in key {
            write!(filename, "{byte:02x}").ok()?;
        }
        let path = directory.join("addresses").join(filename);
        let mut text = String::new();
        std::fs::File::open(path)
            .ok()?
            .take(128)
            .read_to_string(&mut text)
            .ok()?;
        let (longitude, latitude) = text.trim().split_once(',')?;
        preview(
            directory,
            AddressPoint::new(longitude.parse().ok()?, latitude.parse().ok()?)?,
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const PNG: &[u8] = b"\x89PNG\r\n\x1a\nexample";

        fn scratch(name: &str) -> PathBuf {
            let directory = std::env::temp_dir().join(format!(
                "webapp-address-map-{name}-{}",
                uuid::Uuid::now_v7()
            ));
            std::fs::create_dir_all(&directory).unwrap();
            directory
        }

        fn address(line1: &str, postal_code: &str, country: &str) -> Address {
            Address {
                id: uuid::Uuid::now_v7(),
                person_id: None,
                entity_id: None,
                line1: line1.into(),
                line2: None,
                city: "Example City".into(),
                region: "NV".into(),
                postal_code: postal_code.into(),
                country: country.into(),
                point: None,
                inserted_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            }
        }

        #[test]
        fn a_point_lands_on_its_zoom_tile_and_polar_points_have_none() {
            let origin = AddressPoint::new(0.0, 0.0).unwrap();
            assert_eq!(tile(origin), Some((32_768, 32_768, 0, 0)));
            let (column, row, _, _) = tile(AddressPoint::new(-115.0, 36.0).unwrap()).unwrap();
            assert!(column < 32_768 && row < 32_768);
            assert!(tile(AddressPoint::new(0.0, 89.0).unwrap()).is_none());
        }

        #[test]
        fn only_a_bounded_png_file_becomes_a_preview() {
            let directory = scratch("png");
            let origin = AddressPoint::new(0.0, 0.0).unwrap();
            assert!(preview(&directory, origin).is_none());
            let tile_path = directory.join("16/32768/32768.png");
            std::fs::create_dir_all(tile_path.parent().unwrap()).unwrap();
            std::fs::write(&tile_path, b"not a png").unwrap();
            assert!(preview(&directory, origin).is_none());
            let mut oversized = PNG.to_vec();
            oversized.resize(512 * 1024 + 1, 0);
            std::fs::write(&tile_path, &oversized).unwrap();
            assert!(preview(&directory, origin).is_none());
            std::fs::write(&tile_path, PNG).unwrap();
            let map = preview(&directory, origin).unwrap();
            assert_eq!(
                map.png,
                base64::engine::general_purpose::STANDARD.encode(PNG)
            );
            assert_eq!((map.x, map.y), (0, 0));
            std::fs::remove_dir_all(directory).unwrap();
        }

        #[test]
        fn address_text_finds_its_provisioned_point_by_exact_key() {
            let directory = scratch("lines");
            let lines = vec!["12 Main St".to_string(), "Example City".to_string()];
            assert!(lines_map(Some(&directory), &lines).is_none());
            let tile_path = directory.join("16/32768/32768.png");
            std::fs::create_dir_all(tile_path.parent().unwrap()).unwrap();
            std::fs::write(&tile_path, PNG).unwrap();
            let mut key = String::new();
            for byte in Sha256::digest(lines.join("\n").as_bytes()) {
                write!(key, "{byte:02x}").unwrap();
            }
            std::fs::create_dir_all(directory.join("addresses")).unwrap();
            std::fs::write(directory.join("addresses").join(&key), "not a point").unwrap();
            assert!(lines_map(Some(&directory), &lines).is_none());
            for (text, found) in [("0,0\n", true), ("0,north\n", false)] {
                std::fs::write(directory.join("addresses").join(&key), text).unwrap();
                assert_eq!(lines_map(Some(&directory), &lines).is_some(), found);
            }
            let edited = vec!["14 Main St".to_string(), "Example City".to_string()];
            assert!(lines_map(Some(&directory), &edited).is_none());
            std::fs::remove_dir_all(directory).unwrap();
        }

        #[tokio::test]
        async fn an_address_that_cannot_name_one_house_is_not_geocoded() {
            for candidate in [
                address("Main St", "00001", "US"),
                address("Twelve Main St", "00001", "US"),
                address("12/3 Main St", "00001", "US"),
                address("12 ", "00001", "US"),
                address("12 Main St", "", "US"),
                address("12 Main St", "00001", "USA"),
                // A well-formed address still needs a configured private geocoder.
                address("12 Main St", "00001", "US"),
            ] {
                assert!(resolve(&candidate).await.is_none(), "{}", candidate.line1);
            }
            let unplaced = from_address(address("Main St", "00001", "US")).await;
            assert!(!unplaced.lines.is_empty() && unplaced.map.is_none());
            let mut known = address("12 Main St", "00001", "US");
            known.point = AddressPoint::new(0.0, 0.0);
            assert!(from_address(known.clone()).await.map.is_none());
            // With the private map corpus configured, a placed address shows its tile.
            let directory = scratch("placed");
            let tile_path = directory.join("16/32768/32768.png");
            std::fs::create_dir_all(tile_path.parent().unwrap()).unwrap();
            std::fs::write(&tile_path, PNG).unwrap();
            assert!(placed(&known, known.point, Some(&directory)).map.is_some());
            assert!(from_lines(vec!["Example".into()]).map.is_none());
        }

        /// Configure a loopback geocoder that answers one search with `house` on Main St.
        async fn geocoder(house: &str) -> tokio::task::JoinHandle<String> {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

            let body = format!(
                r#"[{{"lat":"36","lon":"-115","address":{{"house_number":"{house}","road":"Main St","postcode":"00001","country_code":"us"}}}}]"#
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0_u8; 4096];
                let read = socket.read(&mut request).await.unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                String::from_utf8_lossy(&request[..read]).into_owned()
            });
            std::env::set_var(
                "NAVIGATOR_NOMINATIM_URL",
                format!("http://127.0.0.1:{port}/nominatim/"),
            );
            server
        }

        /// A configured loopback geocoder is asked for exactly one structured
        /// address; an answer naming a different house is not a point.
        #[tokio::test]
        async fn a_loopback_geocoder_answer_must_name_the_same_house() {
            let server = geocoder("14").await;
            assert!(resolve(&address("12 Main St", "00001", "US"))
                .await
                .is_none());
            let request = server.await.unwrap();
            let line = request.lines().next().unwrap();
            assert!(line.starts_with("GET /nominatim/search?"), "{line}");
            for pair in [
                "street=12+Main+St",
                "postalcode=00001",
                "countrycodes=US",
                "format=jsonv2",
                "limit=2",
            ] {
                assert!(line.contains(pair), "{pair} missing from {line}");
            }
        }

        #[tokio::test]
        async fn a_matching_answer_is_recorded_once_on_the_stored_address() {
            store::test_support::with_postgres(async {
                let db = store::test_support::uninitialized_store();
                let person = store::test_support::dri_person(&db).await;
                let stored = store::addresses::create(
                    &db,
                    &store::addresses::NewAddress {
                        person_id: Some(person),
                        entity_id: None,
                        line1: "12 Main St".into(),
                        line2: None,
                        city: "Example City".into(),
                        region: "NV".into(),
                        postal_code: "00001".into(),
                        country: "US".into(),
                    },
                )
                .await
                .unwrap();
                let point = AddressPoint::new(-115.0, 36.0);
                let first = geocoder("12").await;
                assert_eq!(resolve(&stored).await, point);
                first.await.unwrap();
                let saved = store::addresses::find_by_id(&db, stored.id).await.unwrap();
                assert_eq!(saved.unwrap().point, point);
                // The row now carries a point, so a stale copy of it records nothing.
                let second = geocoder("12").await;
                assert!(resolve(&stored).await.is_none());
                second.await.unwrap();
            })
            .await;
        }

        #[test]
        fn only_a_cluster_or_loopback_geocoder_is_searched() {
            assert_eq!(
                private_search("http://127.0.0.1:8080/nominatim/")
                    .unwrap()
                    .as_str(),
                "http://127.0.0.1:8080/nominatim/search"
            );
            for refused in [
                "not a url",
                "ftp://geo.maps.svc.cluster.local",
                "http://geo.maps.svc.cluster.local/?q=1",
                "http://geo.maps.svc.cluster.local/#top",
                "http://user:secret@127.0.0.1",
            ] {
                assert!(private_search(refused).is_none(), "{refused}");
            }
        }

        #[test]
        fn geocoding_is_private_and_requires_one_house_match() {
            assert!(private_search("https://nominatim.openstreetmap.org").is_none());
            let endpoint = "http://geo.maps.svc.cluster.local";
            assert!(private_search(endpoint).is_some());
            let mut with_credentials = Url::parse(endpoint).unwrap();
            with_credentials.set_username("example").unwrap();
            assert!(private_search(with_credentials.as_str()).is_none());
            assert!(matching_point(&[], "12", "Main St", "00001", "us").is_none());
            let candidate = || Candidate {
                lat: "36".into(),
                lon: "-115".into(),
                address: [
                    ("house_number", "12"),
                    ("road", "Main St"),
                    ("postcode", "00001"),
                    ("country_code", "us"),
                ]
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .into(),
            };
            assert!(
                matching_point(&[candidate(), candidate()], "12", "Main St", "00001", "us")
                    .is_none()
            );
            assert!(matching_point(&[candidate()], "13", "Main St", "00001", "us").is_none());
            assert_eq!(
                matching_point(&[candidate()], "12", "Main St", "00001", "us"),
                AddressPoint::new(-115.0, 36.0)
            );
        }
    }
}

#[cfg(feature = "server")]
pub(crate) use server::{from_address, from_lines};

#[cfg(test)]
mod tests {
    use super::{AddressDisplay, AddressDisplayProps, AddressMap, PostalAddress};

    fn render(address: PostalAddress) -> String {
        dioxus_ssr::render_element(AddressDisplay(AddressDisplayProps { address }))
    }

    #[test]
    fn an_address_renders_its_lines_and_an_attributed_inline_map() {
        let lines = vec!["12 Main St".to_string(), "Example City".to_string()];
        let plain = render(PostalAddress {
            lines: lines.clone(),
            map: None,
        });
        assert!(plain.contains("12 Main St") && plain.contains("Example City"));
        assert!(!plain.contains("<img"), "{plain}");
        let mapped = render(PostalAddress {
            lines,
            map: Some(AddressMap {
                png: "UE5H".into(),
                x: 125,
                y: 500,
            }),
        });
        assert!(
            mapped.contains(r#"src="data:image/png;base64,UE5H""#),
            "{mapped}"
        );
        assert!(mapped.contains("left:12.5%;top:50%"), "{mapped}");
        assert!(mapped.contains("OpenStreetMap contributors"), "{mapped}");
    }
}
