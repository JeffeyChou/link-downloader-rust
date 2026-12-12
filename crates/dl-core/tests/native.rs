use dl_core::{
    Engine,
    model::{Options, Source, Status},
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
enum Mode {
    Ranges,
    Sequential,
    Unknown,
    BadRange,
    IgnoreRangesAfterProbe,
    FullResponseChangedValidator,
    RangeProbeThenFull,
    Html,
    Image,
    UnknownImage,
}
struct Fixture {
    url: String,
    data: Arc<Vec<u8>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    requests: Arc<AtomicUsize>,
    etag: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
}
impl Fixture {
    fn new(mode: Mode, size: usize, slow: bool) -> Self {
        Self::with_bytes(mode, (0..size).map(|i| (i % 251) as u8).collect(), slow)
    }
    fn with_bytes(mode: Mode, bytes: Vec<u8>, slow: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/fixture.bin", listener.local_addr().unwrap());
        let data = Arc::new(bytes);
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicUsize::new(0));
        let etag = Arc::new(AtomicUsize::new(1));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let thread = {
            let (stop, data, requests, etag, active, max_active) = (
                stop.clone(),
                data.clone(),
                requests.clone(),
                etag.clone(),
                active.clone(),
                max_active.clone(),
            );
            thread::spawn(move || {
                let mut workers = vec![];
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((socket, _)) => {
                            let (data, requests, etag, active, max_active) = (
                                data.clone(),
                                requests.clone(),
                                etag.clone(),
                                active.clone(),
                                max_active.clone(),
                            );
                            workers.push(thread::spawn(move || {
                                let n = active.fetch_add(1, Ordering::SeqCst) + 1;
                                max_active.fetch_max(n, Ordering::SeqCst);
                                let _ = serve(socket, mode, &data, slow, &requests, &etag);
                                active.fetch_sub(1, Ordering::SeqCst);
                            }));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2))
                        }
                        Err(_) => break,
                    }
                }
                for worker in workers {
                    let _ = worker.join();
                }
            })
        };
        Self {
            url,
            data,
            stop,
            thread: Some(thread),
            requests,
            etag,
            max_active,
        }
    }
    fn source(&self) -> Source {
        Source::url(self.url.clone())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
fn serve(
    mut socket: TcpStream,
    mode: Mode,
    data: &[u8],
    slow: bool,
    requests: &AtomicUsize,
    etag: &AtomicUsize,
) -> std::io::Result<()> {
    // macOS can inherit the listener's O_NONBLOCK on accepted sockets. These
    // per-connection worker threads deliberately use blocking read/write_all.
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut request = Vec::new();
    let mut buf = [0; 1024];
    while !request.windows(4).any(|v| v == b"\r\n\r\n") && request.len() < 16384 {
        let n = socket.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        };
        request.extend_from_slice(&buf[..n]);
    }
    let request_number = requests.fetch_add(1, Ordering::Relaxed) + 1;
    let text = String::from_utf8_lossy(&request);
    let range = text.lines().find_map(|line| {
        line.to_ascii_lowercase()
            .strip_prefix("range: bytes=")
            .map(str::to_owned)
    });
    let content_type = if matches!(mode, Mode::Html) {
        "text/html"
    } else if matches!(mode, Mode::Image | Mode::UnknownImage) {
        "image/png"
    } else {
        "application/octet-stream"
    };
    let mut start = 0;
    let mut end = data.len();
    let mut status = "200 OK";
    let mut extra = String::new();
    let ignore_range = matches!(
        mode,
        Mode::IgnoreRangesAfterProbe | Mode::FullResponseChangedValidator
    ) && range.is_some()
        && range.as_deref() != Some("0-0")
        || matches!(mode, Mode::RangeProbeThenFull) && request_number > 1;
    if matches!(
        mode,
        Mode::Ranges
            | Mode::BadRange
            | Mode::Image
            | Mode::IgnoreRangesAfterProbe
            | Mode::FullResponseChangedValidator
            | Mode::RangeProbeThenFull
    ) && !ignore_range
        && let Some(range) = range
    {
        let (a, b) = range.split_once('-').unwrap();
        start = a.parse().unwrap();
        end = (b.parse::<usize>().unwrap() + 1).min(data.len());
        if start >= data.len() {
            status = "416 Range Not Satisfiable";
            extra = format!("Content-Range: bytes */{}\r\n", data.len());
            start = 0;
            end = 0;
        } else {
            status = "206 Partial Content";
            let wrong = usize::from(matches!(mode, Mode::BadRange) && end - start > 1);
            extra = format!(
                "Content-Range: bytes {}-{}/{}\r\n",
                start + wrong,
                end - 1,
                data.len()
            );
        }
    }
    let length = if matches!(mode, Mode::Unknown | Mode::UnknownImage) {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", end - start)
    };
    write!(
        socket,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nETag: \"v{}\"\r\n{extra}{length}Connection: close\r\n\r\n",
        etag.load(Ordering::Relaxed)
            + usize::from(ignore_range && matches!(mode, Mode::FullResponseChangedValidator))
    )?;
    for chunk in data[start..end].chunks(32768) {
        if slow {
            thread::sleep(Duration::from_millis(4));
        }
        socket.write_all(chunk)?;
    }
    Ok(())
}
fn options(dir: &TempDir) -> Options {
    Options {
        output: dir.path().join("out"),
        connections: 4,
        ..Options::default()
    }
}

#[tokio::test]
async fn parallel_transfer_and_idempotent_resume() {
    let fixture = Fixture::new(Mode::Ranges, 5 << 20, true);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let task = engine
        .download(fixture.source(), options(&dir), CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(task.status, Status::Completed));
    assert_eq!(std::fs::read(&task.path).unwrap(), *fixture.data);
    assert!(fixture.max_active.load(Ordering::Relaxed) > 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&task.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let requests = fixture.requests.load(Ordering::Relaxed);
    let same = engine
        .resume(&task.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(same.id, task.id);
    assert_eq!(fixture.requests.load(Ordering::Relaxed), requests);
    std::fs::write(&task.path, b"modified").unwrap();
    assert_eq!(
        engine
            .resume(&task.id, CancellationToken::new())
            .await
            .unwrap_err()
            .code,
        "ARTIFACT_CHANGED"
    );
}
#[tokio::test]
async fn fresh_whole_file_200_is_safe_but_still_checks_validators() {
    for mode in [
        Mode::IgnoreRangesAfterProbe,
        Mode::FullResponseChangedValidator,
    ] {
        let fixture = Fixture::new(mode, 1 << 20, false);
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path().join("state")).unwrap();
        let result = engine
            .download(fixture.source(), options(&dir), CancellationToken::new())
            .await;
        if matches!(mode, Mode::FullResponseChangedValidator) {
            let error = result.unwrap_err();
            assert_eq!(error.code, "SOURCE_CHANGED");
            assert_eq!(
                engine
                    .progress(error.task_id.as_ref().unwrap())
                    .unwrap()
                    .durable_bytes,
                0
            );
        } else {
            let task = result.unwrap();
            assert_eq!(std::fs::read(task.path).unwrap(), *fixture.data);
        }
    }
}
#[tokio::test]
async fn fresh_probe_execution_tolerates_capability_only_changes() {
    for frozen_plan in [false, true] {
        let fixture = Fixture::new(Mode::RangeProbeThenFull, 1 << 20, false);
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path().join("state")).unwrap();
        let probe = engine
            .probe(fixture.source(), CancellationToken::new())
            .await
            .unwrap();
        assert!(probe.range);
        let task = if frozen_plan {
            let plan = engine.plan(&probe.id, options(&dir)).unwrap();
            engine
                .execute(&plan.id, CancellationToken::new())
                .await
                .unwrap()
        } else {
            engine
                .download_probe(&probe.id, options(&dir), CancellationToken::new())
                .await
                .unwrap()
        };
        assert_eq!(std::fs::read(task.path).unwrap(), *fixture.data);
    }
}
#[tokio::test]
async fn a_200_never_substitutes_for_a_parallel_subrange() {
    let fixture = Fixture::new(Mode::IgnoreRangesAfterProbe, 5 << 20, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let error = engine
        .download(fixture.source(), options(&dir), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, "SOURCE_CHANGED");
    assert_eq!(
        engine
            .progress(error.task_id.as_ref().unwrap())
            .unwrap()
            .durable_bytes,
        0
    );
}
#[tokio::test]
async fn a_200_never_appends_to_a_partial_whole_file() {
    for mode in [Mode::IgnoreRangesAfterProbe, Mode::RangeProbeThenFull] {
        let fixture = Fixture::new(mode, 5 << 20, true);
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path().join("state")).unwrap();
        let observer = Engine::open(dir.path().join("state")).unwrap();
        let cancel = CancellationToken::new();
        let signal = cancel.clone();
        let watch = tokio::spawn(async move {
            for _ in 0..200 {
                if observer
                    .tasks()
                    .unwrap()
                    .iter()
                    .any(|task| observer.progress(&task.id).unwrap().durable_bytes > 0)
                {
                    signal.cancel();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            signal.cancel();
        });
        let mut opts = options(&dir);
        opts.connections = 1;
        let error = engine
            .download(fixture.source(), opts, cancel)
            .await
            .unwrap_err();
        watch.await.unwrap();
        assert_eq!(error.code, "CANCELLED");
        let id = error.task_id.clone().unwrap();
        let done = engine.progress(&id).unwrap().durable_bytes;
        assert!(done > 0);
        let partial = dir.path().join("out").join(format!(".dl-{id}.part"));
        let before = std::fs::read(&partial).unwrap();
        assert_eq!(
            engine
                .resume(&id, CancellationToken::new())
                .await
                .unwrap_err()
                .code,
            "SOURCE_CHANGED"
        );
        assert_eq!(engine.progress(&id).unwrap().durable_bytes, done);
        assert_eq!(std::fs::read(partial).unwrap(), before);
    }
}
#[tokio::test]
async fn sequential_and_empty_files() {
    for (mode, size) in [(Mode::Sequential, 10000), (Mode::Ranges, 0)] {
        let fixture = Fixture::new(mode, size, false);
        let dir = TempDir::new().unwrap();
        let engine = Engine::open(dir.path().join("state")).unwrap();
        let task = engine
            .download(fixture.source(), options(&dir), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(std::fs::read(task.path).unwrap(), *fixture.data);
    }
}
#[tokio::test]
async fn cancellation_checkpoint_and_process_restart() {
    let fixture = Fixture::new(Mode::Ranges, 5 << 20, true);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.cancel();
    });
    let fault = engine
        .download(fixture.source(), options(&dir), token)
        .await
        .unwrap_err();
    assert_eq!(fault.code, "CANCELLED");
    let id = fault.task_id.clone().unwrap();
    assert!(matches!(engine.task(&id).unwrap().status, Status::Paused));
    drop(engine);
    let reopened = Engine::open(dir.path().join("state")).unwrap();
    let task = reopened
        .resume(&id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(std::fs::read(task.path).unwrap(), *fixture.data);
}
#[tokio::test]
async fn changed_validator_refuses_append() {
    let fixture = Fixture::new(Mode::Ranges, 5 << 20, true);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        stop.cancel();
    });
    let fault = engine
        .download(fixture.source(), options(&dir), token)
        .await
        .unwrap_err();
    fixture.etag.store(2, Ordering::Relaxed);
    let error = engine
        .resume(fault.task_id.as_ref().unwrap(), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, "SOURCE_CHANGED");
}
#[tokio::test]
async fn malformed_range_does_not_complete() {
    let fixture = Fixture::new(Mode::BadRange, 2 << 20, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let fault = engine
        .download(fixture.source(), options(&dir), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(fault.code, "SOURCE_CHANGED");
    assert!(!dir.path().join("out/fixture.bin").exists());
    assert!(fault.task_id.is_some());
}
#[tokio::test]
async fn budgets_and_html_are_explicit() {
    for (mode, expected) in [
        (Mode::Ranges, "BUDGET_EXCEEDED"),
        (Mode::Unknown, "SIZE_UNKNOWN"),
        (Mode::Html, "NEEDS_EXTRACTOR"),
    ] {
        let fixture = Fixture::new(mode, 4096, false);
        let dir = TempDir::new().unwrap();
        // Exercise the missing-extractor path even if the host has yt-dlp.
        let tools = dl_core::media::Tools {
            yt_dlp: dir.path().join("absent-extractor"),
            ..Default::default()
        };
        let engine = Engine::open_with_tools(dir.path().join("state"), tools).unwrap();
        let mut opts = options(&dir);
        opts.max_bytes = 1024;
        let fault = engine
            .download(fixture.source(), opts, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(fault.code, expected);
        assert!(engine.tasks().unwrap().is_empty());
    }
}
#[tokio::test]
async fn unknown_stream_is_stopped_before_extra_disk_write() {
    let fixture = Fixture::new(Mode::Unknown, 65536, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let mut opts = options(&dir);
    opts.max_bytes = 1024;
    opts.allow_unknown = true;
    let fault = engine
        .download(fixture.source(), opts, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(fault.code, "BUDGET_EXCEEDED");
    assert!(!dir.path().join("out/fixture.bin").exists());
    for file in std::fs::read_dir(dir.path().join("out")).unwrap() {
        assert!(file.unwrap().metadata().unwrap().len() <= 1024);
    }
}
#[tokio::test]
async fn public_probe_does_not_expose_credentials() {
    let fixture = Fixture::new(Mode::Ranges, 1024, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let mut source = fixture.source();
    source.url += "?token=secret";
    source
        .headers
        .insert("Authorization".into(), "Bearer secret".into());
    let probe = engine
        .probe(source, CancellationToken::new())
        .await
        .unwrap();
    let json = serde_json::to_string(&probe).unwrap();
    assert!(!json.contains("secret"));
    assert!(!json.contains("127.0.0.1"));
}
#[cfg(unix)]
#[path = "media_cases.rs.inc"]
mod media_cases;
#[path = "preview_batch_cases.rs.inc"]
mod preview_batch_cases;

#[tokio::test]
async fn verified_source_replacement_preserves_checkpoints() {
    let fixture = Fixture::new(Mode::Ranges, 5 << 20, true);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(45)).await;
        stop.cancel();
    });
    let error = engine
        .download(fixture.source(), options(&dir), token)
        .await
        .unwrap_err();
    let id = error.task_id.clone().unwrap();
    fixture.etag.store(2, Ordering::Relaxed);
    let error = engine
        .replace_source(
            &id,
            Source::url(format!("{}?token=rejected", fixture.url)),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, "SOURCE_CHANGED");
    fixture.etag.store(1, Ordering::Relaxed);
    let paused = engine
        .replace_source(
            &id,
            Source::url(format!("{}?token=rotated", fixture.url)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!serde_json::to_string(&paused).unwrap().contains("rotated"));
    let conn = rusqlite::Connection::open(dir.path().join("state/state.sqlite3")).unwrap();
    let source: String = conn
        .query_row(
            "SELECT source FROM probes WHERE id=?1",
            [&paused.probe_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(source.contains("rotated"));
    let done = engine.resume(&id, CancellationToken::new()).await.unwrap();
    assert_eq!(std::fs::read(done.path).unwrap(), *fixture.data);
}

mod job_cases {
    include!("job_cases.rs.inc");
}
mod redirect_cases {
    include!("redirect_cases.rs.inc");
}
