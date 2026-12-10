use crate::common::*;
use aidm_core::Limiter;
use aidm_media::*;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The same content, with a new signature on each URL.
fn serve_signed(server: &Server, token: &str) {
    server.body(
        "/m.m3u8",
        format!(
            "#EXTM3U\n#EXTINF:2,\na?token={token}\n#EXTINF:2,\nb?token={token}\n\
             #EXTINF:2,\nc?token={token}\n#EXT-X-ENDLIST"
        ),
    );
}

/// Leaves two of the three segments done.
async fn interrupt(setup: &Setup) {
    let server = &setup.server;
    serve_signed(server, "old");
    server.body("/a", segment("<a1>"));
    server.body("/b", segment("<b1>"));
    server.route("/c", Route::Hang);
    let control = Control::default();
    let run = setup.control(setup.request("/m.m3u8?token=old"), &control);
    let (result, ()) = tokio::join!(run, async {
        control.wait(|p| p.segments_done == 2).await;
        control.cancel.cancel();
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    server.body("/c", segment("<c1>"));
}

#[tokio::test]
async fn new_signatures_reuse_only_the_same_content() {
    for changed in [false, true] {
        let setup = Setup::new().await;
        interrupt(&setup).await;
        serve_signed(&setup.server, "new");
        if changed {
            // Same size, different content.
            setup.server.body("/a", segment("<a2>"));
            setup.server.body("/b", segment("<b2>"));
        }
        let request = setup.request("/m.m3u8?token=new");
        let outcome = setup.run(request).await.unwrap();
        assert_eq!(outcome.resumed_segments, if changed { 0 } else { 2 });
        let text = read(&outcome.path);
        assert_eq!(text.contains("<a1>") || text.contains("<b1>"), !changed);
        assert_eq!(text.contains("<a2>") && text.contains("<b2>"), changed);
        assert!(text.contains("<c1>"));
        assert_eq!(setup.files(), ["m.mp4"]);
    }
}

#[tokio::test]
async fn choices_survive_storage_and_new_signatures() {
    let setup = Setup::new().await;
    serve_master(&setup.server);
    let before = setup.inspect("/start").await.unwrap();
    let options = MediaOptions {
        video: TrackChoice::Id(before.videos[1].id.clone()),
        audio: TrackChoice::Id(before.audios[1].id.clone()),
        ..Default::default()
    };
    let stored = serde_json::to_string(&options).unwrap();

    let signed = MASTER.replace(".m3u8", ".m3u8?token=new");
    setup.server.body("/v/master.m3u8", signed);
    let after = setup.inspect("/start").await.unwrap();
    assert_eq!(
        serde_json::to_value(&after).unwrap(),
        serde_json::to_value(&before).unwrap()
    );
    let mut request = setup.request("/start");
    request.options = serde_json::from_str(&stored).unwrap();
    assert_eq!(request.options, options);
    let text = read(&setup.run(request).await.unwrap().path);
    assert!(text.contains("<low-0>") && text.contains("<en-0>"));
}

#[tokio::test]
async fn finished_result_is_recognized_until_confirmed() {
    let setup = Setup::new().await;
    serve_master(&setup.server);
    let request = || setup.request("/start");
    let control = Control::default();
    let first = setup.control(request(), &control).await.unwrap();
    assert_eq!(control.now().temporary.as_ref(), Some(&first.temporary));
    let second = setup.control(request(), &control).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(setup.server.headers_of("/v/high-0").len(), 1);

    // Crash between recording and moving, with the URL already expired.
    setup.server.route("/start", Route::Status(403));
    let unpublish = |reserved: &str| {
        fs::rename(&first.path, first.temporary.join("output.tmp")).unwrap();
        fs::write(&first.path, reserved).unwrap();
    };
    let content = fs::read(&first.path).unwrap();
    unpublish("");
    let found = finished(&request(), &first.temporary).unwrap();
    assert_eq!(found.as_ref(), Some(&first));
    assert_eq!(fs::read(&first.path).unwrap(), content);

    // A user file at the reserved name is not overwritten.
    unpublish("user file");
    assert_eq!(finished(&request(), &first.temporary).unwrap(), None);
    assert_eq!(read(&first.path), "user file");

    // Without the result, it downloads again.
    serve_master(&setup.server);
    let again = setup.control(request(), &control).await.unwrap();
    assert_ne!(again.path, first.path);
    assert_eq!(setup.server.headers_of("/v/high-0").len(), 2);
    fs::remove_file(&again.path).unwrap();
    assert_eq!(finished(&request(), &again.temporary).unwrap(), None);
    let again = setup.control(request(), &control).await.unwrap();
    assert_eq!(setup.server.headers_of("/v/high-0").len(), 3);

    // Another name is another request, but the first one keeps its file.
    fs::rename(&again.path, again.temporary.join("output.tmp")).unwrap();
    fs::write(&again.path, "").unwrap();
    let mut other = request();
    other.file_name = Some("other".into());
    let other = setup.run(other).await.unwrap();
    assert_eq!(other.path.file_name().unwrap(), "other.mp4");
    assert_eq!(fs::metadata(&again.path).unwrap().len(), again.size);
    assert_eq!(finished(&request(), &again.temporary).unwrap(), None);
}

#[tokio::test]
async fn received_counts_failures_and_not_the_reused() {
    let setup = Setup::new().await;
    let manifest = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF:1,\ns\n#EXT-X-ENDLIST";
    setup.server.body("/m.m3u8", manifest);
    setup.server.body("/key", "0000000000000000");
    setup.server.body("/s", vec![7; 1600]);
    let control = Control::default();
    let result = setup.control(setup.request("/m.m3u8"), &control).await;
    assert!(matches!(result, Err(Error::InvalidResponse(_))));
    let progress = control.now();
    assert_eq!(progress.bytes, 0);
    assert_eq!(progress.received, manifest.len() as u64 + 16 + 1600);

    let setup = Setup::new().await;
    interrupt(&setup).await;
    let control = Control::default();
    let request = setup.request("/m.m3u8?token=old");
    setup.control(request, &control).await.unwrap();
    let progress = control.now();
    let segment = segment("<a1>").len() as u64;
    assert_eq!(progress.bytes, 3 * segment);
    let Some(Route::Body(manifest)) = setup.server.route_of("/m.m3u8") else {
        unreachable!()
    };
    assert_eq!(progress.received, manifest.len() as u64 + segment);
}

#[tokio::test]
async fn limits_smoothly_and_follows_changes() {
    const SIZE: u64 = 300_000;
    let setup = Setup::new().await;
    let manifest = "#EXTM3U\n#EXTINF:1,\ns\n#EXT-X-ENDLIST";
    setup.server.body("/m.m3u8", manifest);
    let body = segment(&"x".repeat(SIZE as usize));
    setup.server.body("/s", body);
    let mut request = setup.request("/m.m3u8");
    let slow = Arc::new(Limiter::new(100_000));
    // The lowest limit applies.
    request.limiters = vec![Arc::new(Limiter::new(10_000_000)), slow.clone()];
    let control = Control::default();
    let start = Instant::now();
    let run = setup.control(request, &control);
    let (outcome, ()) = tokio::join!(run, async {
        let mut steps = Vec::new();
        while steps.last().is_none_or(|bytes| *bytes < 100_000) {
            let last = steps.last().copied().unwrap_or(0);
            control.wait(|p| p.bytes > last).await;
            steps.push(control.now().bytes);
        }
        assert!(start.elapsed() >= Duration::from_millis(700));
        assert!(steps.len() >= 5, "progress in jumps: {steps:?}");
        // At this rate, the rest would take days.
        slow.set_rate(1);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(control.now().bytes < SIZE);
        slow.set_rate(0);
        control.wait(|p| p.stage == MediaStage::Finished).await;
    });
    outcome.unwrap();
}
