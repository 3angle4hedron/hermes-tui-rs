//! Integration test: stack health is measured against a mock HTTP listener and
//! parsed through the public API, without touching real hubs.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use lobotomy_tui::stack::{
    Health, HttpReply, http_get, parse_free_council_seats, parse_littlebit_packs, parse_littlebit_status,
    summarize_health,
};

#[test]
fn mock_lobby_hub_health_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        let n = sock.read(&mut buf).unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        assert!(request.starts_with("GET /health HTTP/1.1"), "{request}");
        let body = r#"{"ok":true,"service":"lobby-hub","version":"0.1.0","port":8790}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(reply.as_bytes()).unwrap();
    });

    let reply = http_get(&addr, "/health", Duration::from_millis(800)).expect("mock reply");
    server.join().unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(summarize_health(&reply), (Health::Ok, "ok (lobby-hub 0.1.0)".to_string()));
}

#[test]
fn mock_powerkit_plain_ok_and_error_status() {
    let ok = HttpReply { status: 200, body: "ok\n".to_string() };
    assert_eq!(summarize_health(&ok), (Health::Ok, "ok".to_string()));
    let down = HttpReply { status: 502, body: "bad gateway".to_string() };
    assert_eq!(summarize_health(&down).0, Health::Down);
}

#[test]
fn cli_output_parsers() {
    let seats =
        "Seats: 3 ready of 13 providers\nREADY openrouter\nREADY google-ai-studio\nREADY ovhcloud-ai-endpoints\n";
    assert_eq!(parse_free_council_seats(seats), Some((3, 13)));
    let status =
        r#"{"linux": {"running": true, "port": 11435}, "s25_ultra_bridge": {"running": false, "port": 11436}}"#;
    let (health, summary) = parse_littlebit_status(status).unwrap();
    assert_eq!(health, Health::Ok);
    assert_eq!(summary, "linux running :11435, s25 stopped");
    assert_eq!(parse_littlebit_packs(r#"{"packs": [{}, {}]}"#), Some(2));
}
