use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use aidm_ipc::{
    AddDownload, Context, Endpoint, Error, Request, Response, Server, read_frame, send_to,
    write_frame,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::oneshot,
    task::JoinHandle,
};

const ID: &str = "0b7c1f52-6d0e-4c5e-9a39-5f1d2c3b4a59";

/// The temporary folder gives the unique name on Windows and holds the socket elsewhere.
fn endpoint_path(directory: &TempDir) -> PathBuf {
    if cfg!(windows) {
        let name = directory.path().file_name().unwrap().to_str().unwrap();
        format!(r"\\.\pipe\aidm-test-{name}").into()
    } else {
        directory.path().join("s")
    }
}

#[cfg(windows)]
async fn raw_connect(path: &Path) -> impl AsyncRead + AsyncWrite + Unpin + use<> {
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            Ok(pipe) => break pipe,
            Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
}

#[cfg(unix)]
async fn raw_connect(path: &Path) -> impl AsyncRead + AsyncWrite + Unpin + use<> {
    tokio::net::UnixStream::connect(path).await.unwrap()
}

/// Answers the download with the received name, so the test can check the match.
fn start(endpoint: &Endpoint) -> (oneshot::Sender<()>, JoinHandle<()>) {
    let (stop, stopped) = oneshot::channel();
    let server = Server::bind(endpoint).unwrap();
    let task = tokio::spawn(server.serve(
        |request| async move {
            match request {
                Request::AddDownload(download) => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Response::error(download.context.file_name.unwrap())
                }
                _ => Response::Ok,
            }
        },
        async move {
            let _ = stopped.await;
        },
    ));
    (stop, task)
}

fn download(name: &str) -> Request {
    Request::AddDownload(AddDownload {
        id: ID.into(),
        url: "https://example.com/a".into(),
        kind: None,
        context: Context {
            file_name: Some(name.into()),
            ..Context::default()
        },
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_requests_single_instance_and_restart() {
    let directory = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::at(endpoint_path(&directory));
    assert!(matches!(
        send_to(&endpoint, &Request::Ping).await,
        Err(Error::NotRunning)
    ));

    let (stop, task) = start(&endpoint);
    assert!(matches!(
        Server::bind(&endpoint),
        Err(Error::AlreadyRunning)
    ));
    let clients: Vec<_> = (0..60)
        .map(|i| {
            let endpoint = endpoint.clone();
            tokio::spawn(async move {
                let name = format!("{i}.zip");
                let response = send_to(&endpoint, &download(&name)).await.unwrap();
                assert_eq!(response, Response::error(name));
            })
        })
        .collect();
    for client in clients {
        client.await.unwrap();
    }

    stop.send(()).unwrap();
    task.await.unwrap();
    assert!(matches!(
        send_to(&endpoint, &Request::Ping).await,
        Err(Error::NotRunning)
    ));
    let (_stop, _task) = start(&endpoint);
    assert_eq!(
        send_to(&endpoint, &Request::Ping).await.unwrap(),
        Response::Ok
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn server_rejects_bad_input_and_survives() {
    let directory = tempfile::tempdir().unwrap();
    let path = endpoint_path(&directory);
    let endpoint = Endpoint::at(&path);
    let (_stop, _task) = start(&endpoint);

    for body in [
        &b"garbage"[..],
        br#"{"type":"addDownload","url":"https://a.com"}"#,
        br#"{"type":"addDownload","id":"0b7c1f52-6d0e-4c5e-9a39-5f1d2c3b4a59","url":"file:///c:/a"}"#,
        br#"{"type":"addDownload","id":"0b7c1f52-6d0e-4c5e-9a39-5f1d2c3b4a59","url":"https://a.com","cookies":"a\r\nb"}"#,
        br#"{"type":"unknown"}"#,
    ] {
        let mut stream = raw_connect(&path).await;
        write_frame(&mut stream, body).await.unwrap();
        let response = read_frame(&mut stream).await.unwrap().unwrap();
        let response: Response = serde_json::from_slice(&response).unwrap();
        assert!(matches!(response, Response::Error { .. }));
    }

    // Size above the limit: refused without waiting for the body.
    let mut stream = raw_connect(&path).await;
    stream.write_all(&u32::MAX.to_ne_bytes()).await.unwrap();
    let response = read_frame(&mut stream).await.unwrap().unwrap();
    assert!(String::from_utf8(response).unwrap().contains("1 MiB"));

    // A message that never ends: the connection is closed by the deadline.
    let mut stream = raw_connect(&path).await;
    stream.write_all(&[1]).await.unwrap();
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), stream.read_to_end(&mut rest))
        .await
        .expect("the server must close the stalled connection");
    assert!(rest.is_empty());

    assert_eq!(
        send_to(&endpoint, &Request::Ping).await.unwrap(),
        Response::Ok
    );
}

#[cfg(unix)]
#[tokio::test]
async fn replaces_orphan_socket_with_private_one() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let path = endpoint_path(&directory);
    let endpoint = Endpoint::at(&path);
    // The socket file still exists after closing.
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists());
    assert!(matches!(
        send_to(&endpoint, &Request::Ping).await,
        Err(Error::NotRunning)
    ));

    let _server = Server::bind(&endpoint).unwrap();
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(directory.path()), 0o700);
}
