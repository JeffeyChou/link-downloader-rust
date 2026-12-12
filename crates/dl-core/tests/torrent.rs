//! Offline BitTorrent integration: a librqbit seeder on loopback, no DHT,
//! trackers, LSD or Internet peers. Content is generated locally.
use dl_core::{
    Engine, TorrentConfig,
    model::{Options, Source, Status},
};
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
    create_torrent, limits::LimitsConfig, spawn_utils::BlockingSpawner,
};
use std::{
    net::SocketAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

struct Seed {
    _dir: TempDir,
    session: Arc<Session>,
    addr: SocketAddr,
    torrent: PathBuf,
    info_hash: String,
    files: Vec<(String, Vec<u8>)>,
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1] ^ seed)
        .collect()
}

/// Seed a three-file torrent "data" with an optional upload rate limit.
async fn seed(upload_bps: Option<u32>) -> Seed {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("sub")).unwrap();
    let files = vec![
        ("a.bin".to_string(), pattern(300 * 1024 + 17, 1)),
        ("sub/b.txt".to_string(), b"small text file\n".to_vec()),
        ("c.bin".to_string(), pattern(200 * 1024, 7)),
    ];
    for (name, bytes) in &files {
        std::fs::write(data.join(name), bytes).unwrap();
    }
    let created = create_torrent(
        &data,
        CreateTorrentOptions {
            name: Some("data"),
            trackers: vec![],
            piece_length: Some(16 * 1024),
        },
        &BlockingSpawner::new(2),
    )
    .await
    .unwrap();
    let bytes = created.as_bytes().unwrap();
    let torrent = dir.path().join("data.torrent");
    std::fs::write(&torrent, &bytes).unwrap();
    let session = Session::new_with_opts(
        dir.path().to_path_buf(),
        SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            listen: Some(ListenerOptions {
                listen_addr: "127.0.0.1:0".parse().unwrap(),
                ipv4_only: true,
                ..Default::default()
            }),
            ratelimits: LimitsConfig {
                upload_bps: upload_bps.and_then(NonZeroU32::new),
                download_bps: None,
            },
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let handle = session
        .add_torrent(
            AddTorrent::TorrentFileBytes(bytes),
            Some(AddTorrentOptions {
                output_folder: Some(data.to_string_lossy().into_owned()),
                overwrite: true,
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .into_handle()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), handle.wait_until_completed())
        .await
        .expect("seeder verified its files")
        .unwrap();
    let addr = session.listen_addr().expect("seeder listens");
    Seed {
        _dir: dir,
        session,
        addr,
        torrent,
        info_hash: created.info_hash().as_string(),
        files,
    }
}

fn engine(home: &Path) -> Engine {
    Engine::open(home)
        .unwrap()
        .with_torrent_config(TorrentConfig {
            dht: false,
            trackers: false,
            metadata_timeout: Duration::from_secs(30),
            stall_timeout: Duration::from_secs(30),
        })
}
fn file_url(path: &Path) -> String {
    reqwest::Url::from_file_path(path).unwrap().into()
}
fn options(output: &Path) -> Options {
    Options {
        output: output.to_path_buf(),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn torrent_file_probe_plan_and_selected_magnet_download() {
    let seed = seed(None).await;
    let home = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let engine = engine(home.path());
    let cancel = CancellationToken::new();

    // A local .torrent needs no network to list its files.
    let probe = engine
        .probe(Source::url(file_url(&seed.torrent)), cancel.clone())
        .await
        .unwrap();
    assert_eq!(probe.content_type, "application/x-bittorrent");
    assert_eq!(probe.name, "data");
    let total: usize = seed.files.iter().map(|(_, b)| b.len()).sum();
    assert_eq!(probe.size, Some(total as u64));
    assert_eq!(probe.entries.len(), 3);
    let public = serde_json::to_string(&probe).unwrap();
    assert!(!public.contains(&seed.info_hash), "info hash stays private");

    let index = |name: &str| {
        probe
            .entries
            .iter()
            .find(|e| e.title.starts_with(name))
            .unwrap()
            .id
            .parse::<usize>()
            .unwrap()
    };
    let (a, c) = (index("a.bin"), index("c.bin"));
    // Budget is the selected byte total, refused before any transfer.
    let small = Options {
        max_bytes: 1000,
        ..options(out.path())
    };
    assert_eq!(
        engine.plan(&probe.id, small).unwrap_err().code,
        "BUDGET_EXCEEDED"
    );
    let missing = Options {
        files: Some(vec![99]),
        ..options(out.path())
    };
    assert_eq!(
        engine.plan(&probe.id, missing).unwrap_err().code,
        "NOT_FOUND"
    );
    let selected = Options {
        files: Some(vec![a, c]),
        max_bytes: (300 * 1024 + 17 + 200 * 1024) as u64,
        ..options(out.path())
    };
    let plan = engine.plan(&probe.id, selected.clone()).unwrap();
    assert_eq!(
        plan.expected_bytes,
        Some((300 * 1024 + 17 + 200 * 1024) as u64)
    );

    // A magnet with an explicit loopback peer resolves metadata and downloads.
    let magnet = format!("magnet:?xt=urn:btih:{}&x.pe={}", seed.info_hash, seed.addr);
    let task = engine
        .download(
            Source::url(magnet.clone()),
            selected.clone(),
            cancel.clone(),
        )
        .await
        .unwrap();
    assert!(matches!(task.status, Status::Completed));
    assert_eq!(task.path, out.path().join("data"));
    assert_eq!(task.artifacts.len(), 2);
    for (name, bytes) in &seed.files {
        let path = out.path().join("data").join(name);
        if name == "sub/b.txt" {
            assert!(!path.exists(), "unselected file is not published");
        } else {
            assert_eq!(&std::fs::read(&path).unwrap(), bytes, "{name}");
        }
    }
    let leftovers: Vec<_> = std::fs::read_dir(out.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, vec!["data".to_string()], "staging removed");
    let progress = engine.progress(&task.id).unwrap();
    assert_eq!(progress.durable_bytes, progress.total_bytes.unwrap());

    // Completed resume rechecks artifacts without a session; output is never overwritten.
    seed.session.stop().await;
    let again = engine.resume(&task.id, cancel.clone()).await.unwrap();
    assert!(matches!(again.status, Status::Completed));
    let exists = engine
        .download(
            Source::url(file_url(&seed.torrent)),
            selected,
            cancel.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(exists.code, "OUTPUT_EXISTS");
    std::fs::write(out.path().join("data/a.bin"), b"changed").unwrap();
    assert_eq!(
        engine.resume(&task.id, cancel).await.unwrap_err().code,
        "ARTIFACT_CHANGED"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_torrent_keeps_verified_pieces_and_resumes() {
    // ~64 KiB/s keeps the transfer running long enough to cancel mid-way.
    let seed = seed(Some(64 * 1024)).await;
    let home = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let engine = engine(home.path());
    let magnet = format!("magnet:?xt=urn:btih:{}&x.pe={}", seed.info_hash, seed.addr);
    let probe = engine
        .probe(Source::url(magnet), CancellationToken::new())
        .await
        .unwrap();
    let plan = engine.plan(&probe.id, options(out.path())).unwrap();
    let cancel = CancellationToken::new();
    let watcher = async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let progress = engine
                .saved_plan(&plan.id)
                .ok()
                .and_then(|p| p.task_id)
                .and_then(|id| engine.progress(&id).ok());
            if progress.is_some_and(|p| p.durable_bytes > 0) {
                cancel.cancel();
                return;
            }
        }
    };
    let (result, ()) = tokio::join!(engine.execute(&plan.id, cancel.clone()), watcher);
    let error = result.unwrap_err();
    assert_eq!(error.code, "CANCELLED");
    let id = error.task_id.clone().unwrap();
    let task = engine.task(&id).unwrap();
    assert!(matches!(task.status, Status::Paused));
    let kept = engine.progress(&id).unwrap().durable_bytes;
    assert!(
        kept > 0 && kept < probe.size.unwrap(),
        "partial verified bytes: {kept}"
    );
    assert!(
        !out.path().join("data").exists(),
        "nothing published before completion"
    );

    let done = engine.resume(&id, CancellationToken::new()).await.unwrap();
    assert!(matches!(done.status, Status::Completed));
    for (name, bytes) in &seed.files {
        assert_eq!(
            &std::fs::read(out.path().join("data").join(name)).unwrap(),
            bytes,
            "{name}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsafe_torrent_paths_are_refused_before_any_session_write() {
    let dir = TempDir::new().unwrap();
    // Hand-built metainfo with a `..` path component.
    let mut info =
        b"d5:filesld6:lengthi1e4:pathl2:..4:evileee4:name4:data12:piece lengthi16384e6:pieces20:"
            .to_vec();
    info.extend_from_slice(&[0u8; 20]);
    info.extend_from_slice(b"e");
    let mut bytes = b"d4:info".to_vec();
    bytes.extend_from_slice(&info);
    bytes.extend_from_slice(b"e");
    let torrent = dir.path().join("evil.torrent");
    std::fs::write(&torrent, bytes).unwrap();
    let out = dir.path().join("out");
    let error = engine(&dir.path().join("home"))
        .download(
            Source::url(file_url(&torrent)),
            options(&out),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error.code.as_str(), "UNSAFE_PATH" | "TORRENT_INVALID"),
        "{}",
        error.code
    );
    assert!(!dir.path().join("evil").exists());
    assert!(!out.exists() || std::fs::read_dir(&out).unwrap().next().is_none());
}
