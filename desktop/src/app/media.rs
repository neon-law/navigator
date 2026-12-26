//! Loopback file previews for the macOS web view's PDF and video players.

use std::ffi::OsStr;
use std::io::SeekFrom;
use std::net::Ipv4Addr;
use std::ops::RangeInclusive;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{routing::get, Router};
use desktop::files::Workspace;
use percent_encoding::{percent_decode_str, percent_encode, NON_ALPHANUMERIC};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpListener;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

#[derive(Clone, PartialEq)]
pub(super) struct MediaSource(String);

impl MediaSource {
    pub(super) async fn start(workspace: Workspace) -> std::io::Result<Self> {
        // WebKit's video player makes its own HTTP byte-range requests. An app-local
        // capability restricts the loopback endpoint to URLs the Files pane generates.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let prefix = format!("/{}/", Uuid::new_v4().simple());
        let url = format!("http://{}{prefix}", listener.local_addr()?);
        let router = Router::new()
            .route("/{*path}", get(serve))
            .with_state(MediaRequest { workspace, prefix });
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self(url))
    }

    pub(super) fn url(&self, path: &Path) -> String {
        let path = percent_encode(path.as_os_str().as_bytes(), NON_ALPHANUMERIC);
        format!("{}{path}", self.0)
    }
}

#[derive(Clone)]
struct MediaRequest {
    workspace: Workspace,
    prefix: String,
}

fn path_from_url(url: &Uri, prefix: &str) -> Option<PathBuf> {
    let encoded = url.path().strip_prefix(prefix)?;
    let bytes: Vec<u8> = percent_decode_str(encoded).collect();
    Some(PathBuf::from(OsStr::from_bytes(&bytes)))
}

fn single_range(header: &HeaderValue, length: u64) -> Option<RangeInclusive<u64>> {
    let ranges = http_range_header::parse_range_header(header.to_str().ok()?)
        .ok()?
        .validate(length)
        .ok()?;
    let [range] = ranges.as_slice() else {
        return None;
    };
    Some(range.clone())
}

async fn serve(State(request): State<MediaRequest>, url: Uri, headers: HeaderMap) -> Response {
    let Some(path) = path_from_url(&url, &request.prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(Ok((file, kind))) =
        tokio::task::spawn_blocking(move || request.workspace.media(&path)).await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut file = tokio::fs::File::from_std(file);
    let Ok(metadata) = file.metadata().await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let length = metadata.len();
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, kind.content_type())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    let size = if let Some(header) = headers.get(header::RANGE) {
        let Some(range) = single_range(header, length) else {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{length}"))],
            )
                .into_response();
        };
        let (start, end) = range.into_inner();
        if file.seek(SeekFrom::Start(start)).await.is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        response = response.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{length}"),
        );
        end - start + 1
    } else {
        length
    };
    response
        .header(header::CONTENT_LENGTH, size)
        .body(Body::from_stream(ReaderStream::new(file.take(size))))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use std::fs::{self, File};
    use std::io::{Seek, Write};

    #[test]
    fn a_media_address_keeps_the_exact_path() {
        let prefix = "/preview/";
        let source = MediaSource(format!("http://127.0.0.1:12345{prefix}"));
        let names = [
            b"a b (c) #1?.pdf".as_slice(),
            b"50%25.pdf",
            "é.pdf".as_bytes(),
            b"\xff.pdf",
        ];
        for name in names {
            let path = Path::new("sample/documents").join(OsStr::from_bytes(name));
            let url: Uri = source.url(&path).parse().unwrap();
            assert_eq!(url.query(), None);
            assert_eq!(path_from_url(&url, prefix).unwrap(), path);
            assert!(path_from_url(&url, "/another/").is_none());
        }
    }

    #[tokio::test]
    async fn large_media_supports_bounded_byte_ranges_and_rejects_other_requests() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("sample/documents");
        fs::create_dir_all(&directory).unwrap();
        let prefix = "/preview/";
        let source = MediaSource(format!("http://127.0.0.1:12345{prefix}"));
        let request = MediaRequest {
            workspace: Workspace::open(root.path(), desktop::files::View::Projects).unwrap(),
            prefix: prefix.into(),
        };
        for (name, signature, kind) in [
            ("large.pdf", b"%PDF-1.7".as_slice(), "application/pdf"),
            ("large.mp4", b"\0\0\0\x18ftyp".as_slice(), "video/mp4"),
        ] {
            let mut file = File::create(directory.join(name)).unwrap();
            file.write_all(signature).unwrap();
            let tail = 300 * 1024 * 1024;
            file.seek(SeekFrom::Start(tail)).unwrap();
            file.write_all(b"end").unwrap();
            let uri: Uri = source
                .url(&Path::new("sample/documents").join(name))
                .parse()
                .unwrap();
            let response = serve(State(request.clone()), uri.clone(), HeaderMap::new()).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CONTENT_TYPE], kind);
            assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
            assert_eq!(
                response.headers()[header::CONTENT_LENGTH],
                (tail + 3).to_string()
            );

            let ranges = [(header::RANGE, HeaderValue::from_static("bytes=-3"))]
                .into_iter()
                .collect();
            let response = serve(State(request.clone()), uri.clone(), ranges).await;
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(response.headers()[header::CONTENT_LENGTH], "3");
            assert_eq!(
                response.headers()[header::CONTENT_RANGE],
                format!("bytes {tail}-{}/{}", tail + 2, tail + 3)
            );
            assert_eq!(
                to_bytes(response.into_body(), 3).await.unwrap().as_ref(),
                b"end"
            );

            let ranges = [(header::RANGE, HeaderValue::from_static("bytes=9999999999-"))]
                .into_iter()
                .collect();
            let response = serve(State(request.clone()), uri, ranges).await;
            assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
            assert_eq!(
                response.headers()[header::CONTENT_RANGE],
                format!("bytes */{}", tail + 3)
            );
        }
        for path in [
            "/another/sample%2Fdocuments%2Flarge.pdf",
            "/preview/sample%2Fdocuments%2F..%2F..%2Fprivate.pdf",
        ] {
            let response = serve(
                State(request.clone()),
                path.parse().unwrap(),
                HeaderMap::new(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }
}
