//! Tests with a local server, synthetic manifests and a fake ffmpeg.

mod common;
mod live;
mod resume;
mod subtitles;
mod transport;

use aes::Aes128;
use aidm_core::{ClientOptions, HttpClient, Url};
use aidm_media::*;
use cbc::cipher::{Array, BlockModeEncrypt, KeyIvInit};
use common::*;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use tokio::time::{sleep, timeout};

/// AES-128-CBC with the key `0123456789abcdef`.
fn encrypt(iv: u128, text: &[u8]) -> Vec<u8> {
    let padding = 16 - text.len() % 16;
    let mut data = [text, &vec![padding as u8; padding]].concat();
    let mut cipher =
        cbc::Encryptor::<Aes128>::new(&Array(*b"0123456789abcdef"), &Array(iv.to_be_bytes()));
    let (blocks, _) = Array::slice_as_chunks_mut(&mut data);
    cipher.encrypt_blocks(blocks);
    data
}

#[tokio::test]
async fn inspects_and_selects_hls_tracks() {
    let setup = Setup::new().await;
    serve_master(&setup.server);
    let info = setup.inspect("/start").await.unwrap();
    assert_eq!(info.duration_seconds, Some(4.0));
    assert_eq!((info.videos.len(), info.audios.len()), (2, 2));
    let best = &info.videos[0];
    assert_eq!((best.height, best.bandwidth), (Some(1080), Some(900)));
    assert_eq!((best.fps, best.audio_ids.len()), (Some(50.0), 2));
    assert_eq!(best.default_audio_id.as_ref(), Some(&info.audios[0].id));
    let json = serde_json::to_value(&info).unwrap();
    assert_eq!(json["kind"], "hls");
    assert!(json["videos"][0]["defaultAudioId"].is_string());

    let control = Control::default();
    let outcome = setup.control(setup.request("/start"), &control).await;
    let outcome = outcome.unwrap();
    remove_temporary(&outcome.temporary).unwrap();
    let progress = control.now();
    assert_eq!(progress.stage, MediaStage::Finished);
    assert_eq!((progress.segments_done, progress.segments_total), (4, 4));
    assert_eq!(progress.bytes, 60);
    let text = read(&outcome.path);
    let video = text.find("<high-0>").unwrap();
    assert!(video < text.find("<high-1>").unwrap());
    assert!(text.contains("<pt-0>") && !text.contains("<en-0>"));
    assert!(text.contains("-protocol_whitelist\nfile\n") && text.contains("-c\ncopy\n"));
    assert!(text.contains("-map\n0:V:0?\n-map\n1:a:0\n"));
    assert!(!text.contains("http"));
    // Only the result remains, and a new download does not overwrite it.
    assert_eq!(setup.files(), ["master.mp4"]);

    let mut request = setup.request("/start");
    request.options.video = TrackChoice::Id(info.videos[1].id.clone());
    request.options.audio = TrackChoice::Id(info.audios[1].id.clone());
    request.file_name = Some("../master.mp4".into());
    let second = setup.run(request).await.unwrap();
    assert_eq!(second.path.parent().unwrap(), setup.out());
    let text = read(&second.path);
    assert!(text.contains("<low-0>") && text.contains("<en-1>"));

    setup.run(setup.request("/start")).await.unwrap();
    assert!(setup.files().contains(&"master (1).mp4".to_owned()));

    let mut request = setup.request("/start");
    request.options.video = TrackChoice::None;
    let audio = setup.run(request).await.unwrap();
    assert_eq!(audio.path.extension().unwrap(), "m4a");
    let mut request = setup.request("/start");
    request.options.video = TrackChoice::Id("x".into());
    assert!(matches!(setup.run(request).await, Err(Error::UnknownTrack)));
}

#[tokio::test]
async fn decrypts_aes_with_map_ranges_and_discontinuity() {
    let setup = Setup::new().await;
    let long = "x".repeat(100_000);
    let first = encrypt(5, b"<first>");
    let second = encrypt(6, format!("<{long}>").as_bytes());
    let explicit = encrypt(0xab, b"<explicit 16 b.>");
    let server = &setup.server;
    server.body("/key", "0123456789abcdef");
    server.body("/init", [segment("<init>"), b"junk".to_vec()].concat());
    server.body("/all", [first.clone(), second.clone()].concat());
    server.body("/explicit", explicit);
    server.body(
        "/m.m3u8",
        format!(
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:5\n#EXT-X-MAP:URI=\"init\",BYTERANGE=\"14@0\"\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n\
             #EXTINF:1,\n#EXT-X-BYTERANGE:{}@0\nall\n#EXTINF:1,\n#EXT-X-BYTERANGE:{}\nall\n\
             #EXT-X-DISCONTINUITY\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\",IV=0xAB\n\
             #EXTINF:3,\nexplicit\n#EXT-X-ENDLIST",
            first.len(),
            second.len()
        ),
    );
    let outcome = setup.run(setup.request("/m.m3u8")).await.unwrap();
    let text = read(&outcome.path);
    assert!(text.contains(&format!("<init><first><{long}>\n[part]")));
    assert!(text.ends_with("<init><explicit 16 b.>"));
    assert!(text.contains("duration 2.000000") && text.contains("duration 3.000000"));
    assert_eq!(server.headers_of("/key").len(), 1);

    // A wrong key fails without publishing anything.
    server.body("/key", "0000000000000000");
    let result = setup.run(setup.request("/m.m3u8")).await;
    assert!(matches!(result, Err(Error::InvalidResponse(_))));
    server.body("/key", "short");
    let result = setup.run(setup.request("/m.m3u8")).await;
    assert!(matches!(result, Err(Error::InvalidResponse(_))));
}

#[tokio::test]
async fn downloads_dash_template_and_single_file() {
    let setup = Setup::new().await;
    let server = &setup.server;
    // Larger than an 8 MiB chunk.
    let audio = segment(&format!("<a>{}</a>", "y".repeat(9 * 1024 * 1024)));
    server.body("/d/audio.mp4", audio.clone());
    server.body("/d/v/init", segment("<init>"));
    server.route("/d/v/1", Route::Flaky(2, segment("<v1>")));
    server.body("/d/v/2", segment("<v2>"));
    server.body(
        "/d/m.mpd",
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" profiles=\"x\" \
         minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT4S\"><Period>\
         <AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate media=\"v/$Number$\" \
         initialization=\"v/init\" duration=\"2\"/><Representation id=\"1\" bandwidth=\"5\" \
         width=\"16\" height=\"9\" codecs=\"avc1\"/></AdaptationSet>\
         <AdaptationSet mimeType=\"audio/mp4\" lang=\"pt\"><Representation id=\"2\" \
         bandwidth=\"1\" codecs=\"mp4a\"><BaseURL>audio.mp4</BaseURL></Representation>\
         </AdaptationSet></Period></MPD>",
    );
    let info = setup.inspect("/d/m.mpd").await.unwrap();
    assert_eq!(info.kind, MediaKind::Dash);
    assert_eq!(info.audios[0].language.as_deref(), Some("pt"));
    let outcome = setup.run(setup.request("/d/m.mpd")).await.unwrap();
    let bytes = fs::read(&outcome.path).unwrap();
    assert!(bytes.ends_with(&audio));
    let text = String::from_utf8_lossy(&bytes[..2000]).into_owned();
    let init = text.find("<init>").unwrap();
    assert!(init < text.find("<v1>").unwrap() && text.contains("<v2>"));
    // Two failures and one success; a probe and two chunks.
    assert_eq!(server.headers_of("/d/v/1").len(), 3);
    assert_eq!(server.headers_of("/d/audio.mp4").len(), 3);
}

#[tokio::test]
async fn cancels_and_resumes_complete_segments() {
    let setup = Setup::new().await;
    serve_master(&setup.server);
    setup.server.route("/v/pt-1", Route::Hang);
    let control = Control::default();
    let run = setup.control(setup.request("/start"), &control);
    let (result, ()) = tokio::join!(run, async {
        control.wait(|p| p.segments_done == 3).await;
        // The same media cannot be downloaded twice at the same time.
        let busy = setup.run(setup.request("/start")).await;
        assert!(matches!(busy, Err(Error::Busy)), "{busy:?}");
        control.cancel.cancel();
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    let files = setup.files();
    assert_eq!(files.len(), 1);
    assert!(files[0].starts_with("aidm-media-"));

    setup.server.body("/v/pt-1", segment("<pt-1>"));
    // An ffmpeg failure keeps the segments.
    let fail = setup.root.path().join("fake-fail");
    fs::write(&fail, "").unwrap();
    let error = setup.run(setup.request("/start")).await.unwrap_err();
    assert!(error.to_string().contains("simulated failure"), "{error}");
    fs::remove_file(fail).unwrap();

    // Cancelling during the join stops ffmpeg.
    let hang = setup.root.path().join("fake-hang");
    fs::write(&hang, "").unwrap();
    let control = Control::default();
    let both = async {
        tokio::join!(setup.control(setup.request("/start"), &control), async {
            control.wait(|p| p.stage == MediaStage::Muxing).await;
            // While ffmpeg runs, there is no second copy of the content.
            let folder = control.now().temporary.unwrap();
            while fs::read_dir(&folder).unwrap().any(|entry| {
                let name = entry.unwrap().file_name();
                name.to_string_lossy().ends_with(".seg")
            }) {
                sleep(Duration::from_millis(10)).await;
            }
            sleep(Duration::from_millis(300)).await;
            control.cancel.cancel();
        })
    };
    let (result, ()) = timeout(Duration::from_secs(20), both).await.unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    fs::remove_file(hang).unwrap();

    let outcome = setup.run(setup.request("/start")).await.unwrap();
    assert_eq!(outcome.resumed_segments, 4);
    assert_eq!(setup.server.headers_of("/v/high-0").len(), 1);
    assert!(read(&outcome.path).contains("<pt-1>"));
    assert_eq!(setup.files(), ["master.mp4"]);
}

#[tokio::test]
async fn keeps_credentials_in_the_original_origin() {
    let setup = Setup::new().await;
    let other = Server::start().await;
    let server = &setup.server;
    server.body(
        "/m.m3u8",
        format!(
            "#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:1,\nlocal\n#EXTINF:1,\n{0}/direct\n\
             #EXTINF:1,\nredirected\n#EXTINF:1,\n{0}/back\n#EXT-X-ENDLIST",
            other.origin
        ),
    );
    server.body("/local", segment("1"));
    server.route("/redirected", Route::Redirect(other.url("/target").into()));
    server.body("/returned", segment("4"));
    other.body("/direct", segment("2"));
    other.body("/target", segment("3"));
    other.route("/back", Route::Redirect(server.url("/returned").into()));

    let mut request = setup.request("/m.m3u8");
    for (name, value) in [
        ("cookie", "secret"),
        ("authorization", "secret"),
        ("x-token", "secret"),
        ("referer", "http://site.example/page?secret"),
        ("user-agent", "test"),
    ] {
        request.headers.insert(name, value.parse().unwrap());
    }
    setup.run(request).await.unwrap();
    for path in ["/m.m3u8", "/local", "/redirected"] {
        let headers = &server.headers_of(path)[0];
        for name in ["cookie", "authorization", "x-token"] {
            assert_eq!(headers[name], "secret");
        }
    }
    let mut foreign = server.headers_of("/returned");
    for path in ["/direct", "/target", "/back"] {
        foreign.extend(other.headers_of(path));
    }
    assert_eq!(foreign.len(), 4);
    for headers in foreign {
        assert!(!format!("{headers:?}").contains("secret"), "{headers:?}");
        assert_eq!(headers["user-agent"], "test");
        assert_eq!(headers["referer"], "http://site.example/");
    }
}

#[tokio::test]
async fn refuses_drm_and_unknown_content() {
    let setup = Setup::new().await;
    let server = &setup.server;
    server.body(
        "/drm",
        "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\",KEYFORMAT=\"com.apple.streamingkeydelivery\"\n#EXTINF:1,\ns\n#EXT-X-ENDLIST",
    );
    server.body("/html", "<html>MP</html>");
    server.body("/huge", vec![b' '; 17 * 1024 * 1024]);
    server.body("/evil", "#EXTM3U\n#EXTINF:1,\nhtml\n#EXT-X-ENDLIST");
    assert!(matches!(
        setup.inspect("/drm").await,
        Err(Error::Protected(_))
    ));
    assert!(matches!(
        setup.inspect("/html").await,
        Err(Error::Manifest(_))
    ));
    assert!(matches!(setup.inspect("/huge").await, Err(Error::Limit(_))));
    assert!(setup.run(setup.request("/drm")).await.is_err());
    assert!(setup.files().is_empty());
    // Content that is not media never reaches ffmpeg.
    let result = setup.run(setup.request("/evil")).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[tokio::test]
async fn missing_ffmpeg_fails_before_any_request() {
    let setup = Setup::new().await;
    serve_master(&setup.server);
    let mut request = setup.request("/start");
    request.ffmpeg = Some(setup.root.path().join("missing"));
    assert!(matches!(
        setup.run(request).await,
        Err(Error::FfmpegMissing)
    ));
    assert!(setup.server.state.requests.lock().unwrap().is_empty());
    assert!(setup.files().is_empty());
}

#[tokio::test]
async fn errors_do_not_reveal_urls() {
    let mut url: Url = "http://127.0.0.1:1/m?token=secret".parse().unwrap();
    url.set_password(Some("secret")).unwrap();
    let client = HttpClient::new(&ClientOptions::default()).unwrap().into();
    // No slow retries: the port refuses the connection.
    let error = inspect(&client, &url, &Default::default(), None)
        .await
        .unwrap_err();
    assert!(!format!("{error} {error:?}").contains("secret"));
}

#[tokio::test]
async fn extracts_audio_from_the_smallest_variant_that_has_it() {
    let setup = Setup::new().await;
    let server = &setup.server;
    server.body(
        "/m.m3u8",
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"avc1.4d\"\nmute.m3u8\n\
         #EXT-X-STREAM-INF:BANDWIDTH=2,CODECS=\"avc1.4d,mp4a.40.2\"\nsmaller.m3u8\n\
         #EXT-X-STREAM-INF:BANDWIDTH=9,CODECS=\"avc1.64,mp4a.40.2\"\nlarger.m3u8\n",
    );
    for name in ["mute", "smaller", "larger"] {
        let list = format!("#EXTM3U\n#EXTINF:1,\n{name}\n#EXT-X-ENDLIST");
        server.body(&format!("/{name}.m3u8"), list);
        server.body(&format!("/{name}"), segment(&format!("<{name}>")));
    }
    let mut request = setup.request("/m.m3u8");
    request.options.video = TrackChoice::None;
    let outcome = setup.run(request).await.unwrap();
    assert_eq!(outcome.path.extension().unwrap(), "m4a");
    let text = read(&outcome.path);
    assert!(text.contains("<smaller>") && text.contains("-map\n0:a:0?\n"));
    assert!(!text.contains("0:V") && text.contains("-c\ncopy\n"));
}

#[tokio::test]
async fn hls_variables_and_declared_gaps() {
    let setup = Setup::new().await;
    setup.server.body(
        "/m.m3u8",
        "#EXTM3U\n#EXT-X-DEFINE:NAME=\"dir\",VALUE=\"folder\"\n\
         #EXT-X-DEFINE:QUERYPARAM=\"end\"\n#EXTINF:2,\n{$dir}/{$end}\n\
         #EXT-X-GAP\n#EXTINF:2,\nmissing\n#EXTINF:2,\ns3\n#EXT-X-ENDLIST",
    );
    setup.server.body("/folder/s1", segment("<s1>"));
    setup.server.body("/s3", segment("<s3>"));
    let outcome = setup.run(setup.request("/m.m3u8?end=s1")).await.unwrap();
    assert_eq!(outcome.gap_seconds, 2);
    let text = read(&outcome.path);
    assert!(text.contains("<s1>") && text.contains("<s3>"));
    assert!(setup.server.headers_of("/missing").is_empty());
}

#[tokio::test]
async fn incompatible_dash_periods_are_refused() {
    let setup = Setup::new().await;
    let period = |codecs: &str| {
        format!(
            "<Period duration=\"PT2S\"><AdaptationSet mimeType=\"video/mp4\">\
             <SegmentTemplate media=\"v\" duration=\"2\"/><Representation id=\"1\" \
             bandwidth=\"5\" codecs=\"{codecs}\"/></AdaptationSet></Period>"
        )
    };
    let serve = |second: &str| {
        let text = format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" profiles=\"x\" \
             minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT4S\">{}{}</MPD>",
            period("avc1.64001f"),
            period(second)
        );
        setup.server.body("/m.mpd", text);
    };
    setup.server.body("/v", segment("<v>"));
    serve("hvc1.1.6.L93");
    let result = setup.run(setup.request("/m.mpd")).await;
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    assert!(setup.files().is_empty());
    serve("avc1.64001f");
    let outcome = setup.run(setup.request("/m.mpd")).await.unwrap();
    assert_eq!(read(&outcome.path).matches("<v>").count(), 2);
}

/// Set AIDM_FFMPEG to the executable, or leave it on the PATH.
#[tokio::test]
#[ignore = "requires the real ffmpeg"]
async fn real_ffmpeg_joins_hls_and_dash() {
    let setup = Setup::new().await;
    let ffmpeg = std::env::var_os("AIDM_FFMPEG").map_or("ffmpeg".into(), PathBuf::from);
    let source = setup.root.path().join("src");
    fs::create_dir(&source).unwrap();
    let run = |args: &str| {
        let output = Command::new(&ffmpeg)
            .current_dir(&source)
            .args(args.split_whitespace())
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{errors}");
        errors
    };
    let input = "-v error -f lavfi -i testsrc=d=6:s=320x240:r=25 -f lavfi -i sine=d=6 \
                 -c:v mpeg4 -g 25 -c:a aac";
    run(&format!(
        "{input} -f hls -hls_time 2 -hls_list_size 0 ts.m3u8"
    ));
    run(&format!(
        "{input} -f hls -hls_time 2 -hls_list_size 0 -hls_segment_type fmp4 fmp4.m3u8"
    ));
    run(&format!("{input} -f dash -seg_duration 2 dash.mpd"));
    // Two parts, to exercise the concat list.
    let text = fs::read_to_string(source.join("ts.m3u8")).unwrap();
    let split = text.rfind("#EXTINF").unwrap();
    let text = format!("{}#EXT-X-DISCONTINUITY\n{}", &text[..split], &text[split..]);
    fs::write(source.join("parts.m3u8"), text).unwrap();
    for entry in fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let content = fs::read(entry.path()).unwrap();
        setup.server.body(&format!("/{name}"), content);
    }
    for manifest in ["ts.m3u8", "fmp4.m3u8", "dash.mpd", "parts.m3u8"] {
        let mut request = setup.request(&format!("/{manifest}"));
        request.ffmpeg = Some(ffmpeg.clone());
        let outcome = setup.run(request).await.unwrap();
        fs::copy(&outcome.path, source.join("result.mp4")).unwrap();
        let errors = run("-v error -i result.mp4 -map 0:v:0 -map 0:a:0 -f null -");
        assert!(errors.is_empty(), "{manifest}: {errors}");
        let info = run("-hide_banner -i result.mp4 -map 0 -f null -");
        assert!(info.contains("Duration: 00:00:06"), "{manifest}: {info}");
    }

    // The cue stays at the same moment, both embedded and beside the file.
    setup.server.body(
        "/master.m3u8",
        "#EXTM3U\n#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"a\",LANGUAGE=\"pt\",URI=\"sub.m3u8\"\n\
         #EXT-X-STREAM-INF:BANDWIDTH=1,SUBTITLES=\"s\"\nts.m3u8\n",
    );
    let list = "#EXTM3U\n#EXTINF:6,\nsub.vtt\n#EXT-X-ENDLIST";
    setup.server.body("/sub.m3u8", list);
    // ffmpeg's MPEG-TS starts at 1.4 s (126000 on the 90 kHz clock).
    setup.server.body(
        "/sub.vtt",
        "WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:126000,LOCAL:00:00:00.000\n\n\
         00:02.000 --> 00:03.000\nspeech\n",
    );
    let info = setup.inspect("/master.m3u8").await.unwrap();
    for output in [SubtitleOutput::Embedded, SubtitleOutput::Separate] {
        let mut request = setup.request("/master.m3u8");
        request.ffmpeg = Some(ffmpeg.clone());
        request.options.subtitles = vec![info.subtitles[0].id.clone()];
        request.options.subtitle_output = output;
        let outcome = setup.run(request).await.unwrap();
        let text = match outcome.subtitles.first() {
            Some(path) => read(path),
            None => {
                fs::copy(&outcome.path, source.join("result.mp4")).unwrap();
                run("-v error -y -i result.mp4 -map 0:s:0 -f webvtt result.vtt");
                read(&source.join("result.vtt"))
            }
        };
        let time = text.split(" --> ").next().unwrap();
        let time = time.rsplit([':', '\n']).next().unwrap();
        let time: f64 = time.parse().unwrap();
        assert!((time - 2.0).abs() < 0.1, "{text}");
    }

    // Audio only, copied from a video.
    let mut request = setup.request("/ts.m3u8");
    request.ffmpeg = Some(ffmpeg.clone());
    request.options.video = TrackChoice::None;
    let outcome = setup.run(request).await.unwrap();
    fs::copy(&outcome.path, source.join("result.m4a")).unwrap();
    let info = run("-hide_banner -i result.m4a -map 0 -f null -");
    assert!(
        info.contains("Audio: aac") && !info.contains("Video:"),
        "{info}"
    );
}
