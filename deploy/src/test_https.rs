//! Keep the clients that name a fixed Google or provider origin on this machine.

use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};

/// Send every HTTPS request of this test process to a local proxy that opens no tunnel. The returned list holds
/// the `host:port` of each refused tunnel, so a test sees which provider a client would have called.
pub(crate) fn refuse_https() -> Arc<Mutex<Vec<String>>> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    for key in ["HTTPS_PROXY", "https_proxy"] {
        std::env::set_var(key, &proxy);
    }
    for key in ["NO_PROXY", "no_proxy", "ALL_PROXY", "all_proxy"] {
        std::env::remove_var(key);
    }
    let refused = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&refused);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0_u8; 8192];
            let read = stream.read(&mut request).unwrap_or(0);
            let line = String::from_utf8_lossy(&request[..read]).into_owned();
            let target = line.split(' ').nth(1).unwrap_or_default();
            seen.lock().unwrap().push(target.to_owned());
            let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\n\r\n");
        }
    });
    refused
}

/// Refuse every HTTPS tunnel, and sign in through a runtime identity whose token endpoint is a local stub.
pub(crate) async fn offline_google() -> (Arc<Mutex<Vec<String>>>, wiremock::MockServer) {
    let refused = refuse_https();
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "runtime-identity", "token_type": "Bearer", "expires_in": 3600
            })),
        )
        .mount(&server)
        .await;
    let credential = serde_json::json!({
        "type": "authorized_user", "client_id": "synthetic-client", "client_secret": "synthetic",
        "refresh_token": "synthetic-refresh", "token_uri": server.uri()
    });
    std::env::set_var(
        "GOOGLE_APPLICATION_CREDENTIALS_JSON",
        credential.to_string(),
    );
    (refused, server)
}
