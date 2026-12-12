//! Engine tests against real HTTP servers on 127.0.0.1.

mod common;

use aidm_core::{
    CancellationToken, ClientOptions, DownloadRequest, Error, HttpClient, Limiter, Outcome,
    Progress, ProtocolMode, Result, Version, download, header,
};
use bytes::Bytes;
use common::proxy::{self, Kind, Proxy};
use common::{Behavior, Protocol, Server, content};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::watch;

const MIB: usize = 1024 * 1024;

const ALL: [(Protocol, ProtocolMode, Version); 3] = [
    (Protocol::Http1, ProtocolMode::Http1, Version::HTTP_11),
    (Protocol::Http2, ProtocolMode::Http2, Version::HTTP_2),
    (Protocol::Http3, ProtocolMode::Http3, Version::HTTP_3),
];

fn file(size: usize) -> Behavior {
    Behavior {
        content: content(size, 1),
        etag: Some("\"v1\""),
        ..Behavior::default()
    }
}

/// Slow enough to be interrupted.
fn slow_file(size: usize) -> Behavior {
    Behavior {
        rate: Some(MIB as u64),
        ..file(size)
    }
}

fn client(server: &Server, protocol: ProtocolMode) -> Arc<HttpClient> {
    let options = ClientOptions {
        protocol,
        ca_pem: vec![server.ca_pem.clone()],
        connect_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_secs(5),
        ..ClientOptions::default()
    };
    Arc::new(HttpClient::new(&options).unwrap())
}

fn request(server: &Server, directory: &TempDir) -> DownloadRequest {
    let url = server.url("/file.bin").parse().unwrap();
    let mut request = DownloadRequest::new(url, directory.path());
    request.connections = 4;
    request.min_segment = 64 * 1024;
    request
}

async fn run(client: Arc<HttpClient>, request: DownloadRequest) -> Result<Outcome> {
    let (progress, _) = watch::channel(Progress::default());
    let download = download(client, request, progress, CancellationToken::new());
    tokio::time::timeout(Duration::from_secs(60), download)
        .await
        .expect("the download hung")
}

async fn run_auto(server: &Server, directory: &TempDir) -> Result<Outcome> {
    run(
        client(server, ProtocolMode::Auto),
        request(server, directory),
    )
    .await
}

/// Cancels once `bytes` have been written.
async fn interrupt(client: Arc<HttpClient>, request: DownloadRequest, bytes: u64) {
    let (sender, mut receiver) = watch::channel(Progress::default());
    let cancel = CancellationToken::new();
    let task = tokio::spawn(download(client, request, sender, cancel.clone()));
    receiver
        .wait_for(|progress| progress.downloaded >= bytes)
        .await
        .expect("finished before the cancellation");
    cancel.cancel();
    assert!(matches!(task.await.unwrap(), Err(Error::Cancelled)));
}

/// `assert_eq!` would dump megabytes to the terminal.
fn assert_content(path: &Path, expected: &Bytes) {
    let actual = std::fs::read(path).unwrap();
    assert_eq!(actual.len(), expected.len());
    let difference = actual.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(difference, None, "first differing byte");
}

fn names(directory: &TempDir) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn segmented_in_every_version() {
    for (protocol, mode, version) in ALL {
        let server = Server::start(protocol, slow_file(3 * MIB + 123)).await;
        let directory = TempDir::new().unwrap();
        let outcome = run(client(&server, mode), request(&server, &directory))
            .await
            .unwrap();

        assert_eq!(outcome.version, version);
        assert_eq!(outcome.size, 3 * MIB as u64 + 123);
        assert_eq!(outcome.resumed_from, 0);
        assert_content(&outcome.path, &server.behavior().content);
        assert_eq!(names(&directory), ["file.bin"]);
        assert!(server.peak() >= 4, "{protocol:?}");
        assert!(server.seen().iter().all(|seen| seen.version == version));
        if protocol != Protocol::Http1 {
            assert_eq!(server.connections(), 2, "{protocol:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_mode_works_with_each_tcp_version() {
    for (protocol, version) in [
        (Protocol::Plain, Version::HTTP_11),
        (Protocol::Http1, Version::HTTP_11),
        (Protocol::Http2, Version::HTTP_2),
    ] {
        let server = Server::start(protocol, file(2 * MIB)).await;
        let directory = TempDir::new().unwrap();
        let outcome = run_auto(&server, &directory).await.unwrap();
        assert_eq!(outcome.version, version);
        assert_content(&outcome.path, &server.behavior().content);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn forced_version_never_falls_back() {
    let server = Server::start(Protocol::Http1, file(MIB)).await;
    for mode in [ProtocolMode::Http2, ProtocolMode::Http3] {
        let directory = TempDir::new().unwrap();
        let mut request = request(&server, &directory);
        request.max_retries = 0;
        assert!(run(client(&server, mode), request).await.is_err());
        assert!(names(&directory).is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_in_every_version() {
    for (protocol, mode, version) in ALL {
        let size = 4 * MIB;
        let server = Server::start(protocol, slow_file(size)).await;
        let directory = TempDir::new().unwrap();
        interrupt(
            client(&server, mode),
            request(&server, &directory),
            MIB as u64,
        )
        .await;
        assert_eq!(
            names(&directory),
            ["file.bin.aidmpart", "file.bin.aidmpart.json"]
        );

        // Waits for the server to notice the old responses ended.
        tokio::time::sleep(Duration::from_millis(500)).await;
        server.behavior().rate = None;
        let before = server.sent();
        let mut request = request(&server, &directory);
        // Without new splits, each missing byte is requested exactly once.
        request.min_segment = size as u64;
        let outcome = run(client(&server, mode), request).await.unwrap();

        assert_eq!(outcome.version, version);
        assert!(outcome.resumed_from >= MIB as u64);
        assert_content(&outcome.path, &server.behavior().content);
        let probe = 1;
        assert_eq!(
            server.sent() - before,
            size as u64 - outcome.resumed_from + probe,
            "{protocol:?}"
        );
        assert_eq!(names(&directory), ["file.bin"]);
    }
}

/// The partial file and its state stay in the work folder; the destination only
/// receives the finished file, and the folder is gone at the end.
#[tokio::test(flavor = "multi_thread")]
async fn work_dir_keeps_the_partial_out_of_the_destination() {
    let (protocol, mode, _) = ALL[0];
    let size = 4 * MIB;
    let server = Server::start(protocol, slow_file(size)).await;
    let directory = TempDir::new().unwrap();
    let temporary = TempDir::new().unwrap();
    let work = temporary.path().join(".aidm-test");
    let with_work = |server: &Server| {
        let mut request = request(server, &directory);
        request.work_dir = Some(work.clone());
        request
    };
    interrupt(client(&server, mode), with_work(&server), MIB as u64).await;
    assert!(names(&directory).is_empty());
    let mut parked: Vec<_> = std::fs::read_dir(&work)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    parked.sort();
    assert_eq!(parked, ["file.bin.aidmpart", "file.bin.aidmpart.json"]);

    tokio::time::sleep(Duration::from_millis(500)).await;
    server.behavior().rate = None;
    let outcome = run(client(&server, mode), with_work(&server))
        .await
        .unwrap();
    assert!(outcome.resumed_from >= MIB as u64);
    assert_eq!(outcome.path, directory.path().join("file.bin"));
    assert_content(&outcome.path, &server.behavior().content);
    assert_eq!(names(&directory), ["file.bin"]);
    assert!(!work.exists());
}

/// A given name without extension (the end of an extension-less URL) gets the
/// one of the content type; a name with an extension stays as it is.
#[tokio::test(flavor = "multi_thread")]
async fn given_name_without_extension_gets_the_content_type_one() {
    let (protocol, mode, _) = ALL[0];
    let server = Server::start(
        protocol,
        Behavior {
            content_type: Some("image/gif"),
            ..file(64 * 1024)
        },
    )
    .await;
    let directory = TempDir::new().unwrap();
    for (given, saved) in [("1796", "1796.gif"), ("photo.jpg", "photo.jpg")] {
        let mut request = request(&server, &directory);
        request.file_name = Some(given.into());
        let outcome = run(client(&server, mode), request).await.unwrap();
        assert_eq!(outcome.path, directory.path().join(saved));
    }
    assert_eq!(names(&directory), ["1796.gif", "photo.jpg"]);
}

/// A partial file next to the destination resumes where it stopped, even when
/// a work folder is configured afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn partial_beside_the_destination_still_resumes_with_work_dir() {
    let (protocol, mode, _) = ALL[0];
    let server = Server::start(protocol, slow_file(4 * MIB)).await;
    let directory = TempDir::new().unwrap();
    interrupt(
        client(&server, mode),
        request(&server, &directory),
        MIB as u64,
    )
    .await;

    tokio::time::sleep(Duration::from_millis(500)).await;
    server.behavior().rate = None;
    let temporary = TempDir::new().unwrap();
    let work = temporary.path().join(".aidm-test");
    let mut request = request(&server, &directory);
    request.work_dir = Some(work.clone());
    let outcome = run(client(&server, mode), request).await.unwrap();
    assert!(outcome.resumed_from >= MIB as u64);
    assert_content(&outcome.path, &server.behavior().content);
    assert_eq!(names(&directory), ["file.bin"]);
    assert!(!work.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_with_last_modified_only() {
    let mut behavior = slow_file(2 * MIB);
    behavior.etag = None;
    behavior.last_modified = Some("Tue, 08 Dec 2026 10:00:00 GMT");
    let server = Server::start(Protocol::Plain, behavior).await;
    let directory = TempDir::new().unwrap();
    let client = client(&server, ProtocolMode::Auto);
    interrupt(client.clone(), request(&server, &directory), 300_000).await;
    let outcome = run(client, request(&server, &directory)).await.unwrap();
    assert!(outcome.resumed_from >= 300_000);
    assert_content(&outcome.path, &server.behavior().content);
}

#[tokio::test(flavor = "multi_thread")]
async fn restarts_when_file_changed_between_runs() {
    let server = Server::start(Protocol::Plain, slow_file(2 * MIB)).await;
    let directory = TempDir::new().unwrap();
    let client = client(&server, ProtocolMode::Auto);
    interrupt(client.clone(), request(&server, &directory), 300_000).await;
    *server.behavior() = Behavior {
        content: content(2 * MIB, 2),
        etag: Some("\"v2\""),
        ..Behavior::default()
    };
    let outcome = run(client, request(&server, &directory)).await.unwrap();
    assert_eq!(outcome.resumed_from, 0);
    assert_content(&outcome.path, &server.behavior().content);
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_option_ignores_saved_progress() {
    let server = Server::start(Protocol::Plain, slow_file(2 * MIB)).await;
    let directory = TempDir::new().unwrap();
    let client = client(&server, ProtocolMode::Auto);
    interrupt(client.clone(), request(&server, &directory), 300_000).await;
    let mut request = request(&server, &directory);
    request.restart = true;
    let outcome = run(client, request).await.unwrap();
    assert_eq!(outcome.resumed_from, 0);
    assert_content(&outcome.path, &server.behavior().content);
}

#[tokio::test(flavor = "multi_thread")]
async fn detects_change_during_download() {
    for ignore_if_range in [false, true] {
        let mut behavior = slow_file(4 * MIB);
        // The probe and the first segment still see the old version.
        behavior.etag_after = Some((3, "\"v2\""));
        behavior.ignore_if_range = ignore_if_range;
        let server = Server::start(Protocol::Plain, behavior).await;
        let directory = TempDir::new().unwrap();
        let error = run_auto(&server, &directory).await.unwrap_err();
        assert!(matches!(error, Error::Changed), "{error}");
        assert!(!directory.path().join("file.bin").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn accepts_server_without_range() {
    for (protocol, mode, version) in ALL {
        let mut behavior = file(3 * MIB + 7);
        behavior.ignore_range = true;
        let server = Server::start(protocol, behavior).await;
        let directory = TempDir::new().unwrap();
        let outcome = run(client(&server, mode), request(&server, &directory))
            .await
            .unwrap();
        assert_eq!(outcome.version, version);
        assert_content(&outcome.path, &server.behavior().content);
        assert_eq!(server.seen().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cut_stream_without_range_starts_over() {
    let mut behavior = file(2 * MIB);
    behavior.ignore_range = true;
    (behavior.cuts, behavior.cut_after) = (1, MIB);
    let server = Server::start(Protocol::Plain, behavior).await;
    let directory = TempDir::new().unwrap();
    let outcome = run_auto(&server, &directory).await.unwrap();
    assert_content(&outcome.path, &server.behavior().content);
    assert_eq!(server.seen().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_empty_file() {
    for ignore_range in [false, true] {
        let mut behavior = file(0);
        behavior.ignore_range = ignore_range;
        let server = Server::start(Protocol::Plain, behavior).await;
        let directory = TempDir::new().unwrap();
        let outcome = run_auto(&server, &directory).await.unwrap();
        assert_eq!(outcome.size, 0);
        assert_eq!(std::fs::metadata(outcome.path).unwrap().len(), 0);
        assert_eq!(names(&directory), ["file.bin"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_wrong_content_range() {
    let mut behavior = file(MIB);
    behavior.wrong_range = true;
    let server = Server::start(Protocol::Plain, behavior).await;
    let directory = TempDir::new().unwrap();
    let error = run_auto(&server, &directory).await.unwrap_err();
    assert!(matches!(error, Error::InvalidResponse(_)), "{error}");
    assert!(!directory.path().join("file.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn recovers_from_cut_connections() {
    for (protocol, mode, _) in ALL {
        let mut behavior = file(3 * MIB);
        (behavior.cuts, behavior.cut_after) = (5, 200_000);
        let server = Server::start(protocol, behavior).await;
        let directory = TempDir::new().unwrap();
        let outcome = run(client(&server, mode), request(&server, &directory))
            .await
            .unwrap();
        assert_content(&outcome.path, &server.behavior().content);
        assert_eq!(server.behavior().cuts, 0, "{protocol:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn uses_fewer_connections_when_server_refuses() {
    let mut behavior = slow_file(4 * MIB);
    behavior.max_active = Some(3);
    let server = Server::start(Protocol::Plain, behavior).await;
    let directory = TempDir::new().unwrap();
    let mut request = request(&server, &directory);
    request.connections = 8;
    let outcome = run(client(&server, ProtocolMode::Auto), request)
        .await
        .unwrap();
    assert_content(&outcome.path, &server.behavior().content);
    assert!(server.rejected() > 0);
    assert_eq!(server.peak(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn respects_speed_limit() {
    let server = Server::start(Protocol::Plain, file(3 * MIB)).await;
    let directory = TempDir::new().unwrap();
    let mut request = request(&server, &directory);
    request.limiters = vec![Arc::new(Limiter::new(MIB as u64))];
    let start = Instant::now();
    let outcome = run(client(&server, ProtocolMode::Auto), request)
        .await
        .unwrap();
    let elapsed = start.elapsed().as_secs_f64();
    assert_content(&outcome.path, &server.behavior().content);
    // The generous upper bound covers busy machines.
    assert!((2.8..6.0).contains(&elapsed), "{elapsed} s");
}

/// HTTP/2 delivers small chunks, which must not lower the requested speed.
#[tokio::test(flavor = "multi_thread")]
async fn speed_limit_is_accurate_with_small_chunks() {
    let server = Server::start(Protocol::Http2, file(24 * MIB)).await;
    let directory = TempDir::new().unwrap();
    let mut request = request(&server, &directory);
    request.connections = 1;
    request.limiters = vec![Arc::new(Limiter::new(12 * MIB as u64))];
    let start = Instant::now();
    run(client(&server, ProtocolMode::Http2), request)
        .await
        .unwrap();
    let elapsed = start.elapsed().as_secs_f64();
    assert!((1.8..5.0).contains(&elapsed), "{elapsed} s");
}

/// The same limit applies to the sum of the downloads, along with each one's own.
#[tokio::test(flavor = "multi_thread")]
async fn downloads_share_a_limit() {
    let server = Server::start(Protocol::Plain, file(2 * MIB)).await;
    let client = client(&server, ProtocolMode::Auto);
    let shared = Arc::new(Limiter::new(MIB as u64));
    let start = Instant::now();
    let downloads = [(); 2].map(|()| {
        let (client, shared) = (client.clone(), shared.clone());
        let directory = TempDir::new().unwrap();
        let mut request = request(&server, &directory);
        request.limiters = vec![Arc::new(Limiter::new(1024 * MIB as u64)), shared];
        async move {
            run(client, request).await.unwrap();
            drop(directory);
        }
    });
    futures_util::future::join_all(downloads).await;
    let elapsed = start.elapsed().as_secs_f64();
    assert!(elapsed > 3.8, "{elapsed} s");
}

#[tokio::test(flavor = "multi_thread")]
async fn limit_changes_and_cancellation_interrupt_the_wait() {
    let server = Server::start(Protocol::Plain, file(4 * MIB)).await;
    let client = client(&server, ProtocolMode::Auto);
    for cancels in [false, true] {
        let directory = TempDir::new().unwrap();
        let limiter = Arc::new(Limiter::new(1));
        let mut request = request(&server, &directory);
        request.limiters = vec![limiter.clone()];
        let (progress, _) = watch::channel(Progress::default());
        let cancel = CancellationToken::new();
        let task = tokio::spawn(download(client.clone(), request, progress, cancel.clone()));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!task.is_finished());
        if cancels {
            cancel.cancel();
        } else {
            limiter.set_rate(0);
        }
        let result = tokio::time::timeout(Duration::from_secs(20), task)
            .await
            .expect("kept waiting on the old rate")
            .unwrap();
        assert_eq!(matches!(result, Err(Error::Cancelled)), cancels);
        assert_eq!(result.is_ok(), !cancels);
    }
}

/// Progress follows the limit even when the network delivers large chunks.
#[tokio::test(flavor = "multi_thread")]
async fn slow_progress_is_smooth_and_survives_cancellation() {
    const RATE: u64 = 200_000;
    for ignore_range in [false, true] {
        let behavior = Behavior {
            ignore_range,
            ..file(8 * MIB)
        };
        let server = Server::start(Protocol::Plain, behavior).await;
        let client = client(&server, ProtocolMode::Auto);
        let directory = TempDir::new().unwrap();
        let mut limited = request(&server, &directory);
        limited.connections = 1;
        limited.limiters = vec![Arc::new(Limiter::new(RATE))];
        let (sender, mut progress) = watch::channel(Progress::default());
        let cancel = CancellationToken::new();
        let start = Instant::now();
        let task = tokio::spawn(download(client.clone(), limited, sender, cancel.clone()));
        let (mut last, mut jump) = (0, 0);
        while start.elapsed() < Duration::from_secs(8) {
            let _ = tokio::time::timeout(Duration::from_secs(1), progress.changed()).await;
            let downloaded = progress.borrow_and_update().downloaded;
            jump = jump.max(downloaded - last);
            last = downloaded;
        }
        assert!(jump < RATE, "jumped {jump} bytes");
        cancel.cancel();
        assert!(matches!(task.await.unwrap(), Err(Error::Cancelled)));
        if !ignore_range {
            let outcome = run(client, request(&server, &directory)).await.unwrap();
            assert!(outcome.resumed_from > RATE * 6, "{}", outcome.resumed_from);
            assert_content(&outcome.path, &server.behavior().content);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn verifies_sha256() {
    let server = Server::start(Protocol::Plain, file(MIB)).await;
    let directory = TempDir::new().unwrap();
    let client = client(&server, ProtocolMode::Auto);
    let mut request = request(&server, &directory);
    request.sha256 = Some([0; 32]);
    let error = run(client.clone(), request.clone()).await.unwrap_err();
    assert!(matches!(error, Error::Checksum { .. }), "{error}");
    assert!(!directory.path().join("file.bin").exists());

    request.sha256 = Some(Sha256::digest(&server.behavior().content).into());
    let outcome = run(client, request).await.unwrap();
    assert_eq!(outcome.resumed_from, 0);
    assert_content(&outcome.path, &server.behavior().content);
}

#[tokio::test(flavor = "multi_thread")]
async fn never_overwrites_existing_file() {
    let server = Server::start(Protocol::Plain, slow_file(2 * MIB)).await;
    let directory = TempDir::new().unwrap();
    let existing = directory.path().join("file.bin");
    std::fs::write(&existing, "original").unwrap();

    let (sender, mut receiver) = watch::channel(Progress::default());
    let task = tokio::spawn(download(
        client(&server, ProtocolMode::Auto),
        request(&server, &directory),
        sender,
        CancellationToken::new(),
    ));
    receiver.wait_for(|p| p.downloaded > 0).await.unwrap();
    // Another program takes the chosen name during the download.
    let second = directory.path().join("file (1).bin");
    std::fs::write(&second, "intruder").unwrap();

    let outcome = task.await.unwrap().unwrap();
    assert_content(&outcome.path, &server.behavior().content);
    assert_eq!(std::fs::read(existing).unwrap(), b"original");
    assert_eq!(std::fs::read(second).unwrap(), b"intruder");
    assert_eq!(outcome.path, directory.path().join("file (2).bin"));
}

fn with_secrets(server: &Server, directory: &TempDir) -> DownloadRequest {
    let mut request = request(server, directory);
    request.url = server.url("/redirect").parse().unwrap();
    request.auth = Some(("user".into(), "password".into()));
    for (name, value) in [
        ("cookie", "session=secret"),
        ("x-api-key", "secret"),
        ("user-agent", "browser"),
        ("referer", "https://example.test/page?token=secret"),
    ] {
        request.headers.insert(
            header::HeaderName::from_static(name),
            header::HeaderValue::from_static(value),
        );
    }
    request
}

#[tokio::test(flavor = "multi_thread")]
async fn redirect_to_other_origin_drops_credentials() {
    for (protocol, mode, _) in ALL {
        let target = Server::start(protocol, file(MIB)).await;
        let mut behavior = file(0);
        behavior.redirect = Some(target.url("/final.bin"));
        let origin = Server::start(protocol, behavior).await;
        let options = ClientOptions {
            protocol: mode,
            ca_pem: vec![origin.ca_pem.clone(), target.ca_pem.clone()],
            ..ClientOptions::default()
        };
        let directory = TempDir::new().unwrap();
        let outcome = run(
            Arc::new(HttpClient::new(&options).unwrap()),
            with_secrets(&origin, &directory),
        )
        .await
        .unwrap();

        assert_eq!(outcome.path, directory.path().join("final.bin"));
        assert_content(&outcome.path, &target.behavior().content);
        let secrets = ["authorization", "cookie", "x-api-key"];
        for seen in origin.seen().iter() {
            for name in secrets {
                assert!(seen.headers.contains_key(name), "{name}");
            }
        }
        assert!(target.seen().len() > 1);
        for seen in target.seen().iter() {
            for name in secrets {
                assert!(!seen.headers.contains_key(name), "{name} leaked");
            }
            assert_eq!(seen.headers["user-agent"], "browser");
            assert_eq!(seen.headers["referer"], "https://example.test/");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn redirect_in_same_origin_keeps_credentials() {
    let mut behavior = file(MIB);
    behavior.redirect = Some("/final.bin".into());
    let server = Server::start(Protocol::Plain, behavior).await;
    let directory = TempDir::new().unwrap();
    let outcome = run(
        client(&server, ProtocolMode::Auto),
        with_secrets(&server, &directory),
    )
    .await
    .unwrap();
    assert_content(&outcome.path, &server.behavior().content);
    assert!(server.seen().iter().any(|seen| seen.path == "/final.bin"));
    for seen in server.seen().iter() {
        assert_eq!(seen.headers["authorization"], "Basic dXNlcjpwYXNzd29yZA==");
        assert_eq!(seen.headers["x-api-key"], "secret");
    }
}

/// Repeating the redirect for every segment would hit the original URL once per
/// connection, which some servers refuse.
#[tokio::test(flavor = "multi_thread")]
async fn segments_go_straight_to_the_redirect_target() {
    let mut behavior = file(4 * MIB);
    behavior.redirect = Some("/final.bin".into());
    let server = Server::start(Protocol::Plain, behavior).await;
    let directory = TempDir::new().unwrap();
    let mut request = request(&server, &directory);
    request.url = server.url("/redirect").parse().unwrap();
    request.connections = 8;
    let outcome = run(client(&server, ProtocolMode::Auto), request)
        .await
        .unwrap();
    assert_content(&outcome.path, &server.behavior().content);
    let seen = server.seen();
    assert_eq!(
        seen.iter().filter(|seen| seen.path == "/redirect").count(),
        1
    );
    assert!(seen.iter().filter(|seen| seen.path == "/final.bin").count() > 2);
}

/// The address the redirect led to stops working (an expired token): the
/// segments ask the original URL again and continue with the new address.
#[tokio::test(flavor = "multi_thread")]
async fn refused_redirect_target_is_fetched_again() {
    let mut behavior = file(4 * MIB);
    behavior.redirect = Some("/final.bin".into());
    behavior.token_uses = Some(3);
    let server = Server::start(Protocol::Plain, behavior).await;
    let directory = TempDir::new().unwrap();
    let mut request = request(&server, &directory);
    request.url = server.url("/redirect").parse().unwrap();
    request.connections = 4;
    let outcome = run(client(&server, ProtocolMode::Auto), request)
        .await
        .unwrap();
    assert_content(&outcome.path, &server.behavior().content);
    assert!(
        server
            .seen()
            .iter()
            .filter(|seen| seen.path == "/redirect")
            .count()
            > 1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_bad_redirects() {
    for (target, requests) in [("/redirect", 11), ("file:///etc/passwd", 1)] {
        let mut behavior = file(MIB);
        behavior.redirect = Some(target.into());
        let server = Server::start(Protocol::Plain, behavior).await;
        let directory = TempDir::new().unwrap();
        let error = run(
            client(&server, ProtocolMode::Auto),
            with_secrets(&server, &directory),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, Error::InvalidResponse(_)), "{error}");
        assert_eq!(server.seen().len(), requests);
    }
}

/// Measures the gain against a server that limits each connection to 1 MiB/s.
/// To see the numbers: `cargo test -p aidm-core --test download gain -- --nocapture`.
#[tokio::test(flavor = "multi_thread")]
async fn several_connections_gain_speed() {
    let server = Server::start(Protocol::Plain, slow_file(8 * MIB)).await;
    let mut times = Vec::new();
    for connections in [1, 2, 4, 8] {
        let directory = TempDir::new().unwrap();
        let mut request = request(&server, &directory);
        request.connections = connections;
        let client = client(&server, ProtocolMode::Http1);
        let start = Instant::now();
        let outcome = run(client, request).await.unwrap();
        let elapsed = start.elapsed().as_secs_f64();
        assert_content(&outcome.path, &server.behavior().content);
        times.push(elapsed);
        println!(
            "{connections} connections: {elapsed:.2} s, {:.2} MiB/s, {:.2}x gain",
            8.0 / elapsed,
            times[0] / elapsed
        );
    }
    assert!(times[0] / times[3] > 3.0, "{times:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_uses_advertised_http3() {
    let server = Server::start(Protocol::All, file(2 * MIB)).await;
    let client = client(&server, ProtocolMode::Auto);
    let directory = TempDir::new().unwrap();
    let mut single = request(&server, &directory);
    single.connections = 1;

    // Without an advertisement, nothing goes over UDP.
    let outcome = run(client.clone(), single.clone()).await.unwrap();
    assert_eq!(outcome.version, Version::HTTP_2);

    server.advertise_http3();
    let outcome = run(client.clone(), single).await.unwrap();
    assert_eq!(outcome.version, Version::HTTP_3);
    assert_content(&outcome.path, &server.behavior().content);

    // With several connections, HTTP/1.1 stays first.
    let outcome = run(client, request(&server, &directory)).await.unwrap();
    assert_eq!(outcome.version, Version::HTTP_11);
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_http3_continues_over_tcp() {
    let behavior = Behavior {
        cuts: 1,
        cut_after: MIB,
        ..file(3 * MIB)
    };
    let server = Server::start(Protocol::All, behavior).await;
    server.advertise_http3();
    let directory = TempDir::new().unwrap();
    let mut single = request(&server, &directory);
    single.connections = 1;
    // Switching versions does not use up retries.
    single.max_retries = 0;
    let outcome = run(client(&server, ProtocolMode::Auto), single)
        .await
        .unwrap();

    assert_eq!(outcome.version, Version::HTTP_2);
    assert_content(&outcome.path, &server.behavior().content);
    let seen = server.seen();
    let versions: Vec<_> = seen.iter().map(|seen| seen.version).collect();
    assert_eq!(
        versions,
        [Version::HTTP_2, Version::HTTP_3, Version::HTTP_2]
    );
    let range = seen[2].headers[header::RANGE].to_str().unwrap();
    assert!(
        !range.starts_with("bytes=0-"),
        "started over from zero: {range}"
    );
}

/// As on networks that silently drop UDP.
#[tokio::test(flavor = "multi_thread")]
async fn blocked_http3_falls_back_and_is_remembered() {
    let (server, socket) = loop {
        let server = Server::start(Protocol::Http2, file(MIB)).await;
        if let Ok(socket) = tokio::net::UdpSocket::bind(("127.0.0.1", server.port())).await {
            break (server, socket);
        }
    };
    server.advertise_http3();
    let attempts = Arc::new(Mutex::new(HashSet::new()));
    let received = attempts.clone();
    tokio::spawn(async move {
        let mut packet = [0; 2048];
        while let Ok(size) = socket.recv(&mut packet).await {
            // The connection ID repeats in retransmissions.
            if size > 6 && packet[0] & 0x80 != 0 {
                let end = 6 + usize::from(packet[5]);
                received.lock().unwrap().insert(packet[6..end].to_vec());
            }
        }
    });

    let options = ClientOptions {
        ca_pem: vec![server.ca_pem.clone()],
        connect_timeout: Duration::from_secs(1),
        ..ClientOptions::default()
    };
    let client = Arc::new(HttpClient::new(&options).unwrap());
    let directory = TempDir::new().unwrap();
    let mut single = request(&server, &directory);
    single.connections = 1;
    single.max_retries = 0;
    for _ in 0..2 {
        let outcome = run(client.clone(), single.clone()).await.unwrap();
        assert_eq!(outcome.version, Version::HTTP_2);
        assert_content(&outcome.path, &server.behavior().content);
        assert_eq!(attempts.lock().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_version_is_not_tried_again() {
    let server = Server::start(Protocol::Http2, file(MIB)).await;
    let client = client(&server, ProtocolMode::Auto);
    let directory = TempDir::new().unwrap();
    run(client.clone(), request(&server, &directory))
        .await
        .unwrap();
    let refused = server.refused();
    assert!(refused > 0, "HTTP/1.1 should have been tried");

    let outcome = run(client, request(&server, &directory)).await.unwrap();
    assert_eq!(outcome.version, Version::HTTP_2);
    assert_eq!(server.refused(), refused);
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_chooses_the_version_and_protects_headers() {
    let server = Server::start(Protocol::All, file(MIB)).await;
    server.advertise_http3();
    let client = client(&server, ProtocolMode::Auto);
    let url = server.url("/range").parse().unwrap();
    let other = "https://other.test/".parse().unwrap();
    let mut headers = header::HeaderMap::new();
    headers.insert(header::COOKIE, "session=1".parse().unwrap());
    headers.insert(header::RANGE, "bytes=10-19".parse().unwrap());

    for (trusted, version) in [(&url, Version::HTTP_2), (&other, Version::HTTP_3)] {
        let response = client.fetch(&url, &headers, trusted).await.unwrap();
        assert_eq!(response.version(), version);
        assert_eq!(response.status(), 206);
        let body = client.read_body(response, 10).await.unwrap();
        assert_eq!(body, server.behavior().content[10..20]);
        let seen = server.seen();
        let cookie = seen.last().unwrap().headers.get(header::COOKIE);
        assert_eq!(cookie.is_some(), trusted == &url);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn read_body_enforces_the_limit() {
    for unknown_size in [false, true] {
        let behavior = Behavior {
            unknown_size,
            ..file(100_000)
        };
        let server = Server::start(Protocol::Plain, behavior).await;
        let client = client(&server, ProtocolMode::Auto);
        let url = server.url("/").parse().unwrap();
        let headers = header::HeaderMap::new();
        let response = client.fetch(&url, &headers, &url).await.unwrap();
        let body = client.read_body(response, 100_000).await.unwrap();
        assert_eq!(body, server.behavior().content);

        let response = client.fetch(&url, &headers, &url).await.unwrap();
        let result = client.read_body(response, 99_999).await;
        assert!(matches!(result, Err(Error::InvalidResponse(_))));

        server.behavior().max_active = Some(0);
        let result = client.fetch(&url, &headers, &url).await;
        assert!(matches!(
            result,
            Err(Error::Status {
                code: 503,
                retry_after: Some(_)
            })
        ));
    }
}

async fn through_proxy(
    server: &Server,
    directory: &TempDir,
    proxy: String,
    host: &str,
) -> Result<Outcome> {
    let options = ClientOptions {
        proxy: Some(proxy),
        ca_pem: vec![server.ca_pem.clone()],
        ..ClientOptions::default()
    };
    let mut request = request(server, directory);
    request.url.set_host(Some(host)).unwrap();
    request.max_retries = 0;
    run(Arc::new(HttpClient::new(&options).unwrap()), request).await
}

/// With `https`, the HTTP proxy uses `CONNECT`. Without TLS, it gets the full URL.
const PROXIES: [(Kind, &str, Protocol, &str); 4] = [
    (Kind::Http, "http", Protocol::Plain, "file.test"),
    (Kind::Http, "http", Protocol::All, "127.0.0.1"),
    (Kind::Socks5, "socks5h", Protocol::Plain, "file.test"),
    (Kind::Socks5, "socks5", Protocol::All, "127.0.0.1"),
];

#[tokio::test(flavor = "multi_thread")]
async fn downloads_through_proxies() {
    for (kind, scheme, protocol, host) in PROXIES {
        for authenticated in [false, true] {
            let case = format!("{scheme} {protocol:?} {authenticated}");
            let server = Server::start(protocol, file(MIB)).await;
            if protocol == Protocol::All {
                // HTTP/3 would bypass the proxy.
                server.advertise_http3();
            }
            let proxy = Proxy::start(kind, authenticated).await;
            let user = if authenticated {
                format!("{}:{}@", proxy::USER, proxy::PASSWORD)
            } else {
                String::new()
            };
            let url = format!("{scheme}://{user}{}", proxy.address);
            let directory = TempDir::new().unwrap();
            let outcome = through_proxy(&server, &directory, url, host)
                .await
                .unwrap_or_else(|error| panic!("{case}: {error}"));

            assert_content(&outcome.path, &server.behavior().content);
            assert_eq!(proxy.refused(), 0, "{case}");
            let target = format!("{host}:{}", server.port());
            let targets = proxy.targets();
            assert!(targets.iter().all(|seen| *seen == target), "{case}");
            // No connection arrived from outside the proxy.
            assert!(server.connections() > 0, "{case}");
            assert!(server.connections() <= targets.len(), "{case}");
            for seen in server.seen().iter() {
                assert_ne!(seen.version, Version::HTTP_3, "{case}");
                let leaked = seen.headers.contains_key(header::PROXY_AUTHORIZATION);
                assert!(!leaked, "{case}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_proxy_password_fails_without_leaking() {
    for (kind, scheme, protocol, host) in PROXIES {
        let server = Server::start(protocol, file(MIB)).await;
        let proxy = Proxy::start(kind, true).await;
        for user in ["", "ana:wrong-password@"] {
            let refused = proxy.refused();
            let url = format!("{scheme}://{user}{}", proxy.address);
            let directory = TempDir::new().unwrap();
            let error = through_proxy(&server, &directory, url, host)
                .await
                .unwrap_err();
            assert!(proxy.refused() > refused, "{scheme} {protocol:?}: {error}");
            assert!(!format!("{error} {error:?}").contains("wrong-password"));
            // Nor does it fall back to a direct connection.
            assert_eq!(server.connections(), 0, "{scheme} {protocol:?}");
        }
    }
}
