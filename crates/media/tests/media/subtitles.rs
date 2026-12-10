use crate::common::*;
use aidm_media::*;

const VTT: &str = "WEBVTT\n\n00:01.000 --> 00:02.000\nHello\n";

#[tokio::test]
async fn hls_subtitles_go_inside_or_beside() {
    let setup = Setup::new().await;
    serve_master(&setup.server);
    let media = "#EXTM3U\n\
        #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"Brazil\",LANGUAGE=\"pt\",URI=\"sub.m3u8\"\n\
        #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"Broken\",LANGUAGE=\"en\",URI=\"broken.m3u8\"\n";
    let master = MASTER
        .replace("AUDIO=\"g\"", "AUDIO=\"g\",SUBTITLES=\"s\"")
        .replace("#EXTM3U\n", media);
    let server = &setup.server;
    server.body("/v/master.m3u8", master);
    for (name, body) in [("sub", VTT), ("broken", "<html>")] {
        let list = format!("#EXTM3U\n#EXTINF:4,\n{name}.vtt\n#EXT-X-ENDLIST");
        server.body(&format!("/v/{name}.m3u8"), list);
        server.body(&format!("/v/{name}.vtt"), body);
    }
    let info = setup.inspect("/start").await.unwrap();
    let names: Vec<_> = info.subtitles.iter().map(|s| s.name.as_deref()).collect();
    assert_eq!(names, [Some("Brazil"), Some("Broken")]);

    let mut request = setup.request("/start");
    request.options.subtitles = vec![info.subtitles[0].id.clone()];
    let outcome = setup.run(request.clone()).await.unwrap();
    let text = read(&outcome.path);
    assert!(text.contains("-f\nwebvtt\n") && text.contains("-map\n2:s:0\n"));
    assert!(text.contains("-c:s\nmov_text\n") && text.contains("language=por\n"));
    assert!(text.contains("01.000 --> 00:00:02.000") && text.contains("Hello"));
    assert!(outcome.subtitles.is_empty());

    // An invalid subtitle does not block the video.
    request.options.subtitles = info.subtitles.iter().map(|s| s.id.clone()).collect();
    request.options.subtitle_output = SubtitleOutput::Separate;
    request.file_name = Some("movie".into());
    let outcome = setup.run(request).await.unwrap();
    assert_eq!(outcome.subtitles, [setup.out().join("movie.pt.vtt")]);
    assert_eq!(outcome.skipped_subtitles, [info.subtitles[1].id.clone()]);
    assert!(read(&outcome.subtitles[0]).contains("Hello"));
    assert!(!read(&outcome.path).contains("mov_text"));
    assert_eq!(setup.files(), ["master.mp4", "movie.mp4", "movie.pt.vtt"]);
}

#[tokio::test]
async fn dash_period_from_xlink_with_subtitles() {
    let setup = Setup::new().await;
    let server = &setup.server;
    server.body(
        "/m.mpd",
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         type=\"static\" profiles=\"x\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT4S\">\
         <Period xlink:href=\"period.xml\" xlink:actuate=\"onLoad\"/></MPD>",
    );
    server.body(
        "/period.xml",
        "<Period xmlns=\"urn:mpeg:dash:schema:mpd:2011\" duration=\"PT4S\">\
         <AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate media=\"v$Number$\" \
         duration=\"2\"/><Representation id=\"1\" bandwidth=\"5\" codecs=\"avc1,mp4a\"/>\
         </AdaptationSet><AdaptationSet mimeType=\"text/vtt\" lang=\"pt\">\
         <Representation id=\"2\" bandwidth=\"1\"><BaseURL>s.vtt</BaseURL></Representation>\
         </AdaptationSet></Period>",
    );
    server.body("/v1", segment("<v1>"));
    server.body("/v2", segment("<v2>"));
    server.body("/s.vtt", VTT);
    let info = setup.inspect("/m.mpd").await.unwrap();
    assert_eq!(info.subtitles[0].language.as_deref(), Some("pt"));
    let mut request = setup.request("/m.mpd");
    request.options.subtitles = vec![info.subtitles[0].id.clone()];
    let text = read(&setup.run(request).await.unwrap().path);
    assert!(text.contains("<v2>") && text.contains("Hello"));
}
