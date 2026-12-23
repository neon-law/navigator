//! HTTP origins that fail in ways a scripted mock server cannot.

use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};

/// An origin nothing listens on.
pub(crate) const DEAD_ORIGIN: &str = "http://127.0.0.1:1";

/// An origin whose every successful answer breaks off before its stated length.
pub(crate) fn truncating_origin() -> String {
    answering("HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 64\r\n\r\n{".into())
}

/// An origin whose every successful answer states no length and runs past 4 MiB.
pub(crate) fn endless_origin() -> String {
    let head = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
    answering(format!("{head}{}", " ".repeat((4 << 20) + 1)))
}

fn answering(answer: String) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0_u8; 8192]);
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    origin
}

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
