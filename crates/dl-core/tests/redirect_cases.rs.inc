use super::*;
fn serve_once(response: String) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/blob", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < until =>
                {
                    thread::sleep(Duration::from_millis(2))
                }
                Err(_) => return String::new(),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut bytes = vec![];
        let mut byte = [0];
        while bytes.len() < 8192 && !bytes.ends_with(b"\r\n\r\n") {
            if socket.read(&mut byte).unwrap_or(0) == 0 {
                break;
            }
            bytes.push(byte[0]);
        }
        let _ = socket.write_all(response.as_bytes());
        String::from_utf8_lossy(&bytes).into_owned()
    });
    (url, worker)
}
fn redirect(target: &str) -> (String, thread::JoinHandle<String>) {
    serve_once(format!(
        "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ))
}
#[tokio::test]
async fn cross_origin_redirects_never_receive_caller_credentials() {
    let destination = Fixture::new(Mode::Ranges, 4096, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    for key in ["Authorization", "Cookie", "X-Api-Key", "Referer"] {
        let (url, server) = redirect(&destination.url);
        let mut source = Source::url(url);
        source
            .headers
            .insert(key.into(), "private-credential".into());
        let error = engine
            .probe(source, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.code, "REDIRECT_REJECTED");
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("private-credential")
        );
        assert!(server.join().unwrap().contains("private-credential"));
        assert_eq!(destination.requests.load(Ordering::Relaxed), 0);
    }
}
#[tokio::test]
async fn public_redirects_work_without_leaking_signed_referers() {
    let(destination,target)=serve_once("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx".into());
    let (url, origin) = redirect(&destination);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let probe = engine
        .probe(
            Source::url(format!("{url}?token=private-signature")),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(probe.size, Some(1));
    origin.join().unwrap();
    let headers = target.join().unwrap();
    assert!(!headers.to_ascii_lowercase().contains("referer:"));
    assert!(!headers.contains("private-signature"));
}
#[tokio::test]
async fn redirects_cannot_add_embedded_credentials() {
    let destination = Fixture::new(Mode::Ranges, 4096, false);
    let target = destination
        .url
        .replacen("http://", "http://user:password@", 1);
    let (url, origin) = redirect(&target);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let error = engine
        .probe(Source::url(url), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, "REDIRECT_REJECTED");
    origin.join().unwrap();
    assert_eq!(destination.requests.load(Ordering::Relaxed), 0);
}
#[tokio::test]
async fn invalid_and_framing_headers_fail_without_network() {
    let destination = Fixture::new(Mode::Ranges, 4096, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    for (key, value) in [
        ("Bad Header", "x"),
        ("X-Api-Key", "secret-marker-901\ninjected"),
        ("Transfer-Encoding", "chunked"),
        ("Connection", "upgrade"),
    ] {
        let mut source = destination.source();
        source.headers.insert(key.into(), value.into());
        let error = engine
            .probe(source, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.code, "INVALID_HEADER");
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("secret-marker-901")
        );
    }
    assert_eq!(destination.requests.load(Ordering::Relaxed), 0);
}
