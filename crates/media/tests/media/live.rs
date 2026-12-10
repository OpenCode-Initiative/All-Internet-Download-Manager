use crate::common::*;
use aidm_media::*;
use std::ops::RangeInclusive;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Playlist with one-second segments.
fn publish(server: &Server, numbers: RangeInclusive<u32>, ended: bool) {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{}\n",
        numbers.start()
    );
    for number in numbers {
        text += &format!("#EXTINF:1,\ns{number}\n");
        server.body(&format!("/s{number}"), segment(&format!("<s{number}>")));
    }
    if ended {
        text += "#EXT-X-ENDLIST\n";
    }
    server.body("/live.m3u8", text);
}

#[tokio::test]
async fn records_hls_until_the_end_with_gaps() {
    let setup = Setup::new().await;
    publish(&setup.server, 1..=3, false);
    let info = setup.inspect("/live.m3u8").await.unwrap();
    assert!(info.live && info.duration_seconds.is_none());

    let control = Control::default();
    let run = setup.control(setup.request("/live.m3u8"), &control);
    let (outcome, ()) = tokio::join!(run, async {
        control.wait(|p| p.segments_done == 1).await;
        assert_eq!(control.now().stage, MediaStage::Recording);
        publish(&setup.server, 2..=4, false);
        control.wait(|p| p.segments_done == 2).await;
        // Segments 5 and 6 left the window unseen.
        publish(&setup.server, 7..=8, true);
    });
    let outcome = outcome.unwrap();
    assert_eq!(outcome.live_stop, Some(LiveStop::Ended));
    assert_eq!(outcome.gap_seconds, 2);
    let text = read(&outcome.path);
    for number in 1..=8 {
        let found = text.contains(&format!("<s{number}>"));
        assert_eq!(found, [3, 4, 7, 8].contains(&number), "{number}");
    }
}

#[tokio::test]
async fn lost_live_segment_becomes_a_gap() {
    let setup = Setup::new().await;
    publish(&setup.server, 1..=1, false);
    let control = Control::default();
    let run = setup.control(setup.request("/live.m3u8"), &control);
    let (outcome, ()) = tokio::join!(run, async {
        control.wait(|p| p.segments_done == 1).await;
        publish(&setup.server, 2..=3, true);
        setup.server.route("/s2", Route::Status(404));
    });
    let outcome = outcome.unwrap();
    assert_eq!(outcome.gap_seconds, 1);
    let text = read(&outcome.path);
    assert!(text.contains("<s1>") && text.contains("<s3>"));
}

#[tokio::test]
async fn recording_stops_on_request_duration_or_silence() {
    let setup = Setup::new().await;
    publish(&setup.server, 1..=3, false);
    let control = Control::default();
    let run = setup.control(setup.request("/live.m3u8"), &control);
    let (outcome, ()) = tokio::join!(run, async {
        control.wait(|p| p.segments_done == 1).await;
        control.finish.cancel();
    });
    let outcome = outcome.unwrap();
    assert_eq!(outcome.live_stop, Some(LiveStop::Finished));
    assert!(read(&outcome.path).contains("<s3>"));
    remove_temporary(&outcome.temporary).unwrap();

    let mut request = setup.request("/live.m3u8");
    request.options.max_live_seconds = Some(1);
    let outcome = setup.run(request).await.unwrap();
    assert_eq!(outcome.live_stop, Some(LiveStop::MaxDuration));

    let mut request = setup.request("/live.m3u8");
    request.live_idle = Duration::from_secs(3);
    let outcome = setup.run(request).await.unwrap();
    assert_eq!(outcome.live_stop, Some(LiveStop::Stalled));
    assert!(read(&outcome.path).contains("<s3>"));
}

#[tokio::test]
async fn interrupted_recording_is_completed_without_the_network() {
    let setup = Setup::new().await;
    publish(&setup.server, 1..=3, false);
    let control = Control::default();
    let run = setup.control(setup.request("/live.m3u8"), &control);
    let (result, ()) = tokio::join!(run, async {
        control.wait(|p| p.segments_done == 1).await;
        control.cancel.cancel();
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    setup.server.route("/live.m3u8", Route::Status(404));

    let control = Control::default();
    let run = || setup.control(setup.request("/live.m3u8"), &control);
    let outcome = run().await.unwrap();
    assert_eq!(outcome.live_stop, Some(LiveStop::Interrupted));
    assert!(read(&outcome.path).contains("<s3>"));
    // Without confirmation, the result is recognized instead of recorded again.
    assert_eq!(run().await.unwrap(), outcome);
    assert_eq!(control.now().received, 0);
}

/// Manifest of a stream that started at `start`, in Unix seconds.
fn mpd(start: i64, attributes: &str, template: &str) -> String {
    let start = chrono::DateTime::from_timestamp(start, 0).unwrap();
    format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" profiles=\"x\" minBufferTime=\"PT1S\" \
         availabilityStartTime=\"{start:?}\" {attributes}><Period id=\"p\" start=\"PT0S\">\
         <AdaptationSet mimeType=\"video/mp4\">{template}<Representation id=\"1\" \
         bandwidth=\"5\" codecs=\"avc1\"/></AdaptationSet></Period></MPD>"
    )
}

/// Serves the segments of a stream that started a minute ago.
fn serve_dash(server: &Server) -> i64 {
    server.body("/init", segment("<init>"));
    for number in 1..200 {
        server.body(&format!("/n{number}"), segment(&format!("<n{number}>")));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_secs() as i64 - 60
}

#[tokio::test]
async fn records_dash_by_number() {
    let setup = Setup::new().await;
    let start = serve_dash(&setup.server);
    let template = "<SegmentTemplate media=\"n$Number$\" initialization=\"init\" duration=\"1\"/>";
    // Without `minimumUpdatePeriod`, the manifest covers the whole stream.
    let text = mpd(start, "type=\"dynamic\"", template);
    setup.server.body("/live.mpd", text);
    let mut request = setup.request("/live.mpd");
    request.options.max_live_seconds = Some(3);
    let outcome = setup.run(request).await.unwrap();
    assert_eq!(outcome.live_stop, Some(LiveStop::MaxDuration));
    assert_eq!(outcome.gap_seconds, 0);
    let text = read(&outcome.path);
    let found = (1..200).filter(|number| text.contains(&format!("<n{number}>")));
    let found: Vec<_> = found.collect();
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[0] >= 58, "started in the old window: {found:?}");
    assert_eq!(found[2], found[0] + 2);
    assert_eq!(setup.server.headers_of("/live.mpd").len(), 1);
    assert_eq!(setup.server.headers_of("/init").len(), 1);
}

#[tokio::test]
async fn records_dash_timeline_until_it_becomes_static() {
    let setup = Setup::new().await;
    let start = serve_dash(&setup.server);
    let publish = |times: RangeInclusive<u32>, attributes: &str| {
        let template = format!(
            "<SegmentTemplate media=\"n$Time$\" initialization=\"init\"><SegmentTimeline>\
             <S t=\"{}\" d=\"1\" r=\"{}\"/></SegmentTimeline></SegmentTemplate>",
            times.start(),
            times.end() - times.start()
        );
        let text = mpd(start, attributes, &template);
        setup.server.body("/live.mpd", text);
    };
    let dynamic = "type=\"dynamic\" minimumUpdatePeriod=\"PT1S\"";
    publish(50..=52, dynamic);
    let control = Control::default();
    let run = setup.control(setup.request("/live.mpd"), &control);
    let (outcome, ()) = tokio::join!(run, async {
        // The initialization counts too.
        control.wait(|p| p.segments_done == 2).await;
        publish(51..=53, dynamic);
        control.wait(|p| p.segments_done == 3).await;
        publish(
            55..=56,
            "type=\"static\" mediaPresentationDuration=\"PT57S\"",
        );
    });
    let outcome = outcome.unwrap();
    assert_eq!(outcome.live_stop, Some(LiveStop::Ended));
    assert_eq!(outcome.gap_seconds, 1);
    let text = read(&outcome.path);
    for number in 50..=56 {
        let found = text.contains(&format!("<n{number}>"));
        assert_eq!(found, [52, 53, 55, 56].contains(&number), "{number}");
    }
}
