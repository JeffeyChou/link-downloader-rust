//! `dl serve` wiring: loopback bind, token file, bearer auth and Host checks.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
};

fn request(
    port: u16,
    host: &str,
    auth: Option<&str>,
    method: &str,
    path: &str,
    body: &str,
) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let auth = auth
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn serve_requires_loopback_host_and_token() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dl"))
        .args(["serve", "--port", "0", "--data"])
        .arg(home.path())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    if stderr.read_line(&mut line).unwrap() == 0 || !line.contains("127.0.0.1:") {
        // A crashed process can leave an empty line before the diagnostic.
        // Keep credentials out of the test log, even on startup failures.
        let _ = child.kill();
        let status = child.wait().unwrap();
        panic!("dl serve failed before reporting its loopback listener ({status})");
    }
    let port: u16 = line
        .split("127.0.0.1:")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap()
        .parse()
        .unwrap();
    let token = std::fs::read_to_string(home.path().join("serve-token")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.path().join("serve-token"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "token must be private");
    }
    let host = format!("127.0.0.1:{port}");
    let health = request(port, &host, None, "GET", "/v1/health", "");
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");
    let chooser = request(port, &host, None, "GET", "/v1/gopeed/login-window", "");
    assert!(chooser.starts_with("HTTP/1.1 200") && chooser.contains("改用浏览器登录"));
    assert!(
        chooser
            .to_lowercase()
            .contains("referrer-policy: no-referrer")
    );
    assert!(!chooser.contains(&token));
    for auth in [None, Some(token.as_str())] {
        let response = request(
            port,
            &host,
            auth,
            "POST",
            "/v1/gopeed/login-window",
            r#"{"action":"browser"}"#,
        );
        assert!(
            response.starts_with("HTTP/1.1 404"),
            "Window action needs a distinct per-window capability"
        );
    }
    let body = r#"{"url":"not a url"}"#;
    let missing = request(port, &host, None, "POST", "/v1/gopeed/resolve", body);
    assert!(missing.starts_with("HTTP/1.1 401"), "{missing}");
    let wrong = request(port, &host, Some("x"), "POST", "/v1/gopeed/resolve", body);
    assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");
    let rebinding = request(
        port,
        &format!("evil.example:{port}"),
        Some(&token),
        "POST",
        "/v1/gopeed/resolve",
        body,
    );
    assert!(rebinding.starts_with("HTTP/1.1 403"), "{rebinding}");
    let invalid = request(
        port,
        &host,
        Some(&token),
        "POST",
        "/v1/gopeed/resolve",
        body,
    );
    assert!(invalid.starts_with("HTTP/1.1 400"), "{invalid}");
    assert!(invalid.contains("\"code\""), "{invalid}");
    let unknown = request(
        port,
        &host,
        Some(&token),
        "POST",
        "/v1/gopeed/resolve",
        r#"{"url":"https://a/","cookie":"x"}"#,
    );
    assert!(
        unknown.starts_with("HTTP/1.1 4"),
        "unknown fields are refused: {unknown}"
    );
    child.kill().unwrap();
    child.wait().unwrap();
}
