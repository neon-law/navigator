//! The redirect server as Cloud Run starts and stops it.

use std::process::Command;
use std::time::Duration;

#[tokio::test]
async fn the_server_redirects_on_its_assigned_port_and_stops_cleanly_when_told_to() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let mut server = Command::new(env!("CARGO_BIN_EXE_redirect"))
        .env("PORT", port.to_string())
        .spawn()
        .unwrap();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let request = || client.get(format!("http://127.0.0.1:{port}/")).send();
    let mut answer = request().await;
    for _ in 0..200 {
        if answer.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        answer = request().await;
    }
    // Terminate before asserting, so a failure leaves no server behind.
    let pid = server.id().to_string();
    let told = Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    let stopped = server.wait().unwrap();
    assert_eq!(answer.unwrap().status(), reqwest::StatusCode::NOT_FOUND);
    assert!(told.success());
    assert!(stopped.success(), "{stopped}");
}
