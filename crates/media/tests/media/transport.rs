use crate::common::*;
use crate::encrypt;
use aidm_core::{ClientOptions, ProtocolMode};
use aidm_media::*;
use hyper::Version;
use std::net::UdpSocket;
use std::time::Duration;

async fn secure(http2: bool, http3: bool, protocol: ProtocolMode) -> Setup {
    let server = Server::secure(http2, http3).await;
    let options = ClientOptions {
        protocol,
        ca_pem: vec![server.ca_pem.clone()],
        connect_timeout: Duration::from_secs(5),
        ..ClientOptions::default()
    };
    serve_master(&server);
    let video = format!("<v>{}", "v".repeat(500_000));
    server.body("/d/v", segment(&video));
    server.body(
        "/d/m.mpd",
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" profiles=\"x\" \
         minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT4S\"><Period>\
         <AdaptationSet mimeType=\"video/mp4\"><Representation id=\"1\" bandwidth=\"5\" \
         codecs=\"avc1\"><BaseURL>v</BaseURL></Representation></AdaptationSet></Period></MPD>",
    );
    Setup::with(server, &options)
}

/// Downloads over HLS and DASH and returns the HTTP versions used.
async fn download_both(setup: &Setup) -> Vec<Version> {
    let hls = setup.run(setup.request("/start")).await.unwrap();
    let text = read(&hls.path);
    assert!(text.contains("<high-1>") && text.contains("<pt-1>"));
    let dash = setup.run(setup.request("/d/m.mpd")).await.unwrap();
    assert!(read(&dash.path).ends_with(&"v".repeat(500_000)));
    setup.server.versions()
}

#[tokio::test]
async fn forced_versions_with_a_private_ca() {
    let setup = secure(true, false, ProtocolMode::Http2).await;
    let versions = download_both(&setup).await;
    assert!(versions.iter().all(|v| *v == Version::HTTP_2));

    let setup = secure(false, true, ProtocolMode::Http3).await;
    let versions = download_both(&setup).await;
    assert!(versions.iter().all(|v| *v == Version::HTTP_3));
}

#[tokio::test]
async fn unknown_ca_is_refused() {
    let server = Server::secure(true, false).await;
    serve_master(&server);
    let setup = Setup::with(server, &ClientOptions::default());
    let error = setup.inspect("/start").await.unwrap_err();
    assert!(matches!(error, Error::Network(_)), "{error:?}");
    assert!(setup.server.versions().is_empty());
}

#[tokio::test]
async fn auto_uses_advertised_http3() {
    let setup = secure(true, true, ProtocolMode::Auto).await;
    setup.server.advertise();
    let versions = download_both(&setup).await;
    assert_eq!(versions[0], Version::HTTP_2);
    assert!(versions.contains(&Version::HTTP_3), "{versions:?}");
}

#[tokio::test]
async fn auto_returns_to_tcp_when_quic_fails() {
    // Receives the packets and never answers, like a firewall.
    let (setup, silent) = loop {
        let setup = secure(true, false, ProtocolMode::Auto).await;
        // The same port may be taken on UDP: try another one.
        if let Ok(socket) = UdpSocket::bind(("127.0.0.1", setup.server.port)) {
            break (setup, socket);
        }
    };
    setup.server.advertise();
    let versions = download_both(&setup).await;
    assert!(versions.iter().all(|v| *v == Version::HTTP_2));
    // QUIC was actually attempted.
    silent.set_nonblocking(true).unwrap();
    assert!(silent.recv_from(&mut [0; 2000]).is_ok());
}

#[tokio::test]
async fn password_stays_in_the_original_origin() {
    let setup = Setup::new().await;
    let other = Server::start().await;
    let server = &setup.server;
    server.body(
        "/m.m3u8",
        format!(
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"a\",URI=\"{}/sub.m3u8\"\n\
             #EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"avc1,mp4a\",SUBTITLES=\"s\"\nv.m3u8\n",
            other.origin
        ),
    );
    server.body(
        "/v.m3u8",
        format!(
            "#EXTM3U\n#EXTINF:1,\nlocal\n#EXTINF:1,\nredirected\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"{0}/key\",IV=0x01\n#EXTINF:1,\n{0}/direct\n\
             #EXT-X-ENDLIST",
            other.origin
        ),
    );
    server.body("/local", segment("1"));
    server.route("/redirected", Route::Redirect(other.url("/target").into()));
    other.body("/target", segment("2"));
    other.body("/sub.m3u8", "#EXTM3U\n#EXTINF:1,\nsub.vtt\n#EXT-X-ENDLIST");
    other.body("/sub.vtt", "WEBVTT\n\n00:00.000 --> 00:01.000\na\n");
    other.body("/key", "0123456789abcdef");
    other.body("/direct", encrypt(1, &segment("3")));

    let auth = Some(("user".to_owned(), "pass".to_owned()));
    let url = server.url("/m.m3u8");
    let info = inspect(&setup.client, &url, &Default::default(), auth.as_ref()).await;
    let mut request = setup.request("/m.m3u8");
    request.auth = auth;
    request.options.subtitles = vec![info.unwrap().subtitles[0].id.clone()];
    setup.run(request).await.unwrap();
    for path in ["/m.m3u8", "/v.m3u8", "/local", "/redirected"] {
        let seen = server.headers_of(path);
        assert!(!seen.is_empty(), "{path}");
        for headers in seen {
            assert_eq!(headers["authorization"], "Basic dXNlcjpwYXNz", "{path}");
        }
    }
    for path in ["/sub.m3u8", "/sub.vtt", "/key", "/direct", "/target"] {
        let seen = other.headers_of(path);
        assert!(!seen.is_empty(), "{path}");
        assert!(seen.iter().all(|h| !h.contains_key("authorization")));
    }
}
