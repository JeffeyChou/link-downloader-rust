use super::*;
use dl_core::media::Tools;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
fn tool(dir: &TempDir, metadata: serde_json::Value) -> Tools {
    let path = dir.path().join("extractor");
    let escaped = metadata.to_string().replace('\'', "'\"'\"'");
    std::fs::write(
        &path,
        format!("#!/bin/sh\ncat >/dev/null\nprintf '%s' '{escaped}'\n"),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    Tools {
        yt_dlp: path,
        ffmpeg: "ffmpeg".into(),
    }
}
#[tokio::test]
async fn optional_extractor_native_transfer_and_saved_parent() {
    let page = Fixture::new(Mode::Html, 20, false);
    let bytes = Fixture::new(Mode::Ranges, 65536, false);
    let dir = TempDir::new().unwrap();
    let tools = tool(
        &dir,
        json!({"title":"Demo","formats":[{"format_id":"18","url":bytes.url,"protocol":"http","ext":"mp4","vcodec":"avc","acodec":"aac","height":360,"filesize":65536}]}),
    );
    let engine = Engine::open_with_tools(dir.path().join("state"), tools.clone()).unwrap();
    let task = engine
        .download(page.source(), options(&dir), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(task.children.len(), 1);
    assert!(task.variant.is_some());
    assert_eq!(std::fs::read(&task.path).unwrap(), *bytes.data);
    assert!(matches!(task.status, Status::Completed));
    drop(engine);
    let reopened = Engine::open_with_tools(dir.path().join("state"), tools).unwrap();
    assert_eq!(
        reopened
            .resume(&task.id, CancellationToken::new())
            .await
            .unwrap()
            .id,
        task.id
    );
}
#[tokio::test]
async fn collections_never_implicitly_download_all() {
    let page = Fixture::new(Mode::Html, 20, false);
    let bytes = Fixture::new(Mode::Ranges, 1024, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open_with_tools(
        dir.path().join("state"),
        tool(
            &dir,
            json!({"title":"Collection","entries":[{"title":"Chosen","url":bytes.url}]}),
        ),
    )
    .unwrap();
    let error = engine
        .download(page.source(), options(&dir), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, "SELECTION_REQUIRED");
    assert!(engine.tasks().unwrap().is_empty());
    let p = engine
        .probe(page.source(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(p.entries.len(), 1);
    assert!(!serde_json::to_string(&p).unwrap().contains(&bytes.url));
    let child = engine
        .expand(&p.id, &p.entries[0].id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(child.size, Some(1024));
}
#[tokio::test]
async fn media_child_cancellation_resumes_without_duplicate_output() {
    let page = Fixture::new(Mode::Html, 20, false);
    let bytes = Fixture::new(Mode::Ranges, 5 << 20, true);
    let dir = TempDir::new().unwrap();
    let engine=Engine::open_with_tools(dir.path().join("state"),tool(&dir,json!({"title":"Pause","formats":[{"format_id":"18","url":bytes.url,"protocol":"http","ext":"mp4","vcodec":"avc","acodec":"aac","height":360,"filesize":5<<20}]}))).unwrap();
    let probe = engine
        .probe(page.source(), CancellationToken::new())
        .await
        .unwrap();
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        stop.cancel();
    });
    let error = engine
        .download_probe(&probe.id, options(&dir), token)
        .await
        .unwrap_err();
    assert_eq!(error.code, "CANCELLED");
    let id = error.task_id.clone().unwrap();
    let paused = engine.task(&id).unwrap();
    assert_eq!(paused.children.len(), 1);
    let done = engine.resume(&id, CancellationToken::new()).await.unwrap();
    assert_eq!(done.children, paused.children);
    assert_eq!(std::fs::read(done.path).unwrap(), *bytes.data);
}
#[tokio::test]
#[ignore = "requires local ffmpeg and ffprobe; run explicitly for executable integration"]
async fn real_ffmpeg_stream_copy_merge() {
    let dir = TempDir::new().unwrap();
    let video = dir.path().join("v.mp4");
    let audio = dir.path().join("a.m4a");
    let result = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=128x72:r=10",
            "-t",
            "1",
            "-an",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&video)
        .status()
        .unwrap();
    assert!(result.success());
    let result = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440",
            "-t",
            "1",
            "-vn",
            "-c:a",
            "aac",
        ])
        .arg(&audio)
        .status()
        .unwrap();
    assert!(result.success());
    let v = Fixture::with_bytes(Mode::Ranges, std::fs::read(video).unwrap(), false);
    let a = Fixture::with_bytes(Mode::Ranges, std::fs::read(audio).unwrap(), false);
    let page = Fixture::new(Mode::Html, 20, false);
    let tools = tool(
        &dir,
        json!({"title":"Real merge","formats":[{"format_id":"a","url":a.url,"protocol":"http","ext":"m4a","vcodec":"none","acodec":"aac","filesize":a.data.len()},{"format_id":"v","url":v.url,"protocol":"http","ext":"mp4","vcodec":"avc","acodec":"none","height":72,"filesize":v.data.len()}]}),
    );
    let engine = Engine::open_with_tools(dir.path().join("state"), tools).unwrap();
    let task = engine
        .download(page.source(), options(&dir), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(task.children.len(), 2);
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type",
            "-of",
            "json",
        ])
        .arg(task.path)
        .output()
        .unwrap();
    assert!(output.status.success());
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let streams = metadata["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2);
    assert!(streams.iter().any(|s| s["codec_type"] == "video"));
    assert!(streams.iter().any(|s| s["codec_type"] == "audio"));
}

#[tokio::test]
async fn media_refresh_retains_exact_variant_and_child() {
    let page = Fixture::new(Mode::Html, 20, false);
    let bytes = Fixture::new(Mode::Ranges, 5 << 20, true);
    let dir = TempDir::new().unwrap();
    let metadata = |url: String| json!({"title":"Refresh","formats":[{"format_id":"18","url":url,"protocol":"http","ext":"mp4","vcodec":"avc","acodec":"aac","height":360,"filesize":5<<20}]});
    let engine = Engine::open_with_tools(
        dir.path().join("state"),
        tool(&dir, metadata(bytes.url.clone())),
    )
    .unwrap();
    let probe = engine
        .probe(page.source(), CancellationToken::new())
        .await
        .unwrap();
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        stop.cancel();
    });
    let error = engine
        .download_probe(&probe.id, options(&dir), token)
        .await
        .unwrap_err();
    let id = error.task_id.clone().unwrap();
    let before = engine.task(&id).unwrap();
    tool(&dir, metadata(format!("{}?token=rotated", bytes.url)));
    let refreshed = engine
        .refresh_source(&id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(refreshed.variant, before.variant);
    assert_eq!(refreshed.children, before.children);
    let done = engine.resume(&id, CancellationToken::new()).await.unwrap();
    assert_eq!(std::fs::read(done.path).unwrap(), *bytes.data);
}

#[tokio::test]
async fn progress_does_not_claim_all_inputs_from_an_incomplete_child_set() {
    let page = Fixture::new(Mode::Html, 20, false);
    let video = Fixture::new(Mode::Ranges, 5 << 20, true);
    let audio = Fixture::new(Mode::Ranges, 128, false);
    let dir = TempDir::new().unwrap();
    let engine=Engine::open_with_tools(dir.path().join("state"),tool(&dir,json!({"title":"Progress","formats":[{"format_id":"v","url":video.url,"protocol":"http","ext":"mp4","vcodec":"avc","acodec":"none","height":720,"filesize":5<<20},{"format_id":"a","url":audio.url,"protocol":"http","ext":"m4a","vcodec":"none","acodec":"aac","filesize":128}]}))).unwrap();
    let probe = engine
        .probe(page.source(), CancellationToken::new())
        .await
        .unwrap();
    let token = CancellationToken::new();
    let stop = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        stop.cancel();
    });
    let mut opts = options(&dir);
    opts.connections = 1;
    let error = engine
        .download_probe(&probe.id, opts, token)
        .await
        .unwrap_err();
    assert_eq!(error.code, "CANCELLED");
    let id = error.task_id.as_ref().unwrap();
    let task = engine.task(id).unwrap();
    assert_eq!(task.input_count, Some(2));
    assert_eq!(task.children.len(), 1);
    assert_eq!(engine.progress(id).unwrap().total_bytes, None);
    assert_eq!(audio.requests.load(Ordering::Relaxed), 0);
}

// Gopeed handoff: dl resolves, the front end transfers, dl merges afterwards.
#[tokio::test]
async fn handoff_exports_public_requests_and_plans_merges() {
    let page = Fixture::new(Mode::Html, 20, false);
    let video = Fixture::new(Mode::Ranges, 4096, false);
    let audio = Fixture::new(Mode::Ranges, 1024, false);
    let dir = TempDir::new().unwrap();
    let split = json!({"title":"Split","http_headers":{"User-Agent":"ua","Referer":"https://site.example/"},"formats":[
        {"format_id":"v","url":video.url,"protocol":"https","ext":"mp4","vcodec":"avc","acodec":"none","height":720,"filesize":4096},
        {"format_id":"a","url":audio.url,"protocol":"https","ext":"m4a","vcodec":"none","acodec":"aac","filesize":1024}]});
    let engine = Engine::open_with_tools(dir.path().join("state"), tool(&dir, split)).unwrap();
    let handoff = engine
        .handoff(page.source(), options(&dir), true, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(handoff.name, "Split");
    assert!(handoff.merge.is_some());
    let names: Vec<_> = handoff.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Split.track0.mp4", "Split.track1.m4a"]);
    assert_eq!(handoff.files[0].url, video.url);
    assert_eq!(handoff.files[0].headers["Referer"], "https://site.example/");
    // Nothing is transferred or queued by a handoff.
    assert!(engine.tasks().unwrap().is_empty());
    assert_eq!(video.requests.load(Ordering::Relaxed), 0);

    let dir = TempDir::new().unwrap();
    let cookie = json!({"title":"Private","http_headers":{"Cookie":"session=secret"},"formats":[
        {"format_id":"18","url":video.url,"protocol":"https","ext":"mp4","vcodec":"avc","acodec":"aac","height":360,"filesize":4096}]});
    let engine = Engine::open_with_tools(dir.path().join("state"), tool(&dir, cookie)).unwrap();
    let error = engine
        .handoff(page.source(), options(&dir), true, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, "COOKIE_SCOPE");
    assert!(!serde_json::to_string(&error).unwrap().contains("secret"));

    let dir = TempDir::new().unwrap();
    let playlist = Fixture::with_bytes(
        Mode::Sequential,
        b"#EXTM3U\n#EXTINF:1,\na.ts\n#EXT-X-ENDLIST\n".to_vec(),
        false,
    );
    let hls = json!({"title":"Stream","formats":[
        {"format_id":"h","url":format!("{}/x.m3u8", playlist.url),"protocol":"m3u8_native","ext":"mp4","vcodec":"avc","acodec":"aac","height":360,"filesize":4096}]});
    let engine = Engine::open_with_tools(dir.path().join("state"), tool(&dir, hls)).unwrap();
    let h = engine
        .handoff(page.source(), options(&dir), true, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(h.files[0].name, "Stream.ts");
    assert!(h.files[0].url.ends_with("/x.m3u8"));
}

#[tokio::test]
async fn handoff_direct_files_respect_the_budget() {
    let bytes = Fixture::new(Mode::Ranges, 4096, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let handoff = engine
        .handoff(
            bytes.source(),
            options(&dir),
            true,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(handoff.files.len(), 1);
    assert_eq!(handoff.files[0].size, Some(4096));
    assert!(handoff.merge.is_none());
    let small = Options {
        max_bytes: 100,
        ..options(&dir)
    };
    let error = engine
        .handoff(bytes.source(), small, true, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, "BUDGET_EXCEEDED");
}
