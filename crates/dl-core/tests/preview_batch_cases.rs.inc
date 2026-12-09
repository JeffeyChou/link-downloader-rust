use super::*;
#[tokio::test]
async fn preview_cache_bounds_and_private_source() {
    let mut encoded = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(640, 360, image::Rgba([1, 2, 3, 255]))
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let image = Fixture::with_bytes(Mode::Image, encoded.into_inner(), false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let probe = engine
        .probe(image.source(), CancellationToken::new())
        .await
        .unwrap();
    assert!(probe.preview);
    let preview = engine
        .preview(&probe.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((preview.width, preview.height), (320, 180));
    assert_eq!(preview.rgba.len(), 320 * 180 * 4);
    assert!(preview.path.exists());
    let requests = image.requests.load(Ordering::Relaxed);
    engine
        .preview(&probe.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(image.requests.load(Ordering::Relaxed), requests);
    let public = serde_json::to_string(&preview).unwrap();
    assert!(!public.contains("rgba"));
    assert!(!public.contains(&image.url));
    for mode in [Mode::Image, Mode::UnknownImage] {
        let large = Fixture::new(mode, (8 << 20) + 1, false);
        let p = engine
            .probe(large.source(), CancellationToken::new())
            .await
            .unwrap();
        let fault = engine
            .preview(&p.id, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(
            fault.code,
            "PREVIEW_TOO_LARGE",
            "size={:?} actual={} fault={fault:?}",
            p.size,
            large.data.len()
        );
    }
}
#[tokio::test]
async fn explicit_collection_and_shared_batch_budget() {
    let first = Fixture::new(Mode::Ranges, 1024, false);
    let second = Fixture::new(Mode::Ranges, 2048, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let mut a = first.source();
    a.name = Some("first.bin".into());
    let mut b = second.source();
    b.name = Some("second.bin".into());
    let collection = engine
        .register_collection("My selection", vec![a, b])
        .unwrap();
    assert!(engine.tasks().unwrap().is_empty());
    assert!(
        !serde_json::to_string(&collection)
            .unwrap()
            .contains(&first.url)
    );
    let mut ids = vec![];
    for entry in collection.entries {
        ids.push(
            engine
                .expand(&collection.id, &entry.id, CancellationToken::new())
                .await
                .unwrap()
                .id,
        );
    }
    assert_eq!(
        engine.plan_batch(&[], options(&dir)).unwrap_err().code,
        "SELECTION_REQUIRED"
    );
    let mut cap = options(&dir);
    cap.max_bytes = 2500;
    assert_eq!(
        engine.plan_batch(&ids, cap).unwrap_err().code,
        "BUDGET_EXCEEDED"
    );
    assert!(engine.tasks().unwrap().is_empty());
    let plan = engine.plan_batch(&ids, options(&dir)).unwrap();
    let done = engine
        .execute_batch(&plan.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.charged_bytes, 3072);
    assert_eq!(done.tasks.len(), 2);
    let again = engine
        .execute_batch(&plan.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        again.tasks.iter().map(|t| &t.id).collect::<Vec<_>>(),
        done.tasks.iter().map(|t| &t.id).collect::<Vec<_>>()
    );
    assert_eq!(
        engine.progress(&done.tasks[1].id).unwrap().durable_bytes,
        2048
    );
}
#[tokio::test]
async fn unknown_batch_cannot_spend_budget_per_file() {
    let source = Fixture::new(Mode::Unknown, 1024, false);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let mut ids = vec![];
    for name in ["first.bin", "second.bin"] {
        let mut s = source.source();
        s.name = Some(name.into());
        ids.push(engine.probe(s, CancellationToken::new()).await.unwrap().id);
    }
    let mut cap = options(&dir);
    cap.allow_unknown = true;
    cap.max_bytes = 1500;
    let plan = engine.plan_batch(&ids, cap).unwrap();
    let fault = engine
        .execute_batch(&plan.id, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(fault.code, "BUDGET_EXCEEDED");
    assert_eq!(fault.batch_id.as_deref(), Some(plan.id.as_str()));
    assert!(dir.path().join("out/first.bin").exists());
    assert!(!dir.path().join("out/second.bin").exists());
}
#[tokio::test]
async fn adopting_a_partial_plan_reduces_its_remaining_budget() {
    let source = Fixture::new(Mode::Unknown, 4 << 20, true);
    let dir = TempDir::new().unwrap();
    let engine = Engine::open(dir.path().join("state")).unwrap();
    let mut ids = vec![];
    for name in ["a.bin", "b.bin"] {
        let mut s = source.source();
        s.name = Some(name.into());
        ids.push(engine.probe(s, CancellationToken::new()).await.unwrap().id);
    }
    let mut options = options(&dir);
    options.allow_unknown = true;
    options.max_bytes = 5 << 20;
    let batch = engine.plan_batch(&ids, options).unwrap();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        stop.cancel();
    });
    let paused = engine
        .execute(&batch.plans[1].id, cancel)
        .await
        .unwrap_err();
    assert_eq!(paused.code, "CANCELLED");
    let fault = engine
        .execute_batch(&batch.id, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(fault.code, "BUDGET_EXCEEDED");
    assert!(dir.path().join("out/a.bin").exists());
    assert!(!dir.path().join("out/b.bin").exists());
    assert_eq!(
        engine
            .task(paused.task_id.as_ref().unwrap())
            .unwrap()
            .options
            .max_bytes,
        1 << 20
    );
}
