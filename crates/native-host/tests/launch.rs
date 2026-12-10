//! Runs the real host over stdio. The host is copied to a temporary folder,
//! because it looks for the app next to itself and must not open the real one. A
//! copy of this executable, called with `--hidden`, plays the role of the app.

use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

use aidm_ipc::{ENDPOINT_ENV, Endpoint, ItemResult, Request, Response, Server};
use serde_json::{Value, json};

const ID: &str = "0b7c1f52-6d0e-4c5e-9a39-5f1d2c3b4a59";
/// File where the fake app records the received download.
const RECORD_ENV: &str = "AIDM_TEST_RECORD";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if env::args().any(|arg| arg == "--hidden") {
        fake_app(Endpoint::current_user().unwrap(), Duration::from_secs(4)).await;
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let bin = directory.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let exe = |name: &str| bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    let host = exe("aidm-native-host");
    fs::copy(env!("CARGO_BIN_EXE_aidm-native-host"), &host).unwrap();
    let record = directory.path().join("received");
    let host = Host {
        exe: host,
        endpoint: if cfg!(windows) {
            let name = directory.path().file_name().unwrap().to_str().unwrap();
            format!(r"\\.\pipe\aidm-test-{name}").into()
        } else {
            directory.path().join("s")
        },
        record: record.clone(),
    };
    let download = json!({
        "type": "addDownload",
        "id": ID,
        "url": "https://example.com/a.zip",
        "cookies": "sid=1",
        "fileName": "a.zip",
    });

    println!("no app: error, and the host keeps serving");
    let mut child = host.start();
    assert_error(&child.ask(&json!({"type": "ping"})), "is not running");
    assert_error(&child.ask(&download), "was not found");
    assert_error(&child.ask(&json!({"type": "other"})), "invalid message");
    let file = json!({"type": "addDownload", "id": ID, "url": "file:///a"});
    assert_error(&child.ask(&file), "http");
    child.finish();

    println!("message above the limit: error and exit");
    let mut child = host.start();
    child.write(&u32::MAX.to_ne_bytes());
    assert_error(&child.read(), "1 MiB");
    child.finish();

    println!("with a running server: forwards the response");
    let endpoint = Endpoint::at(&host.endpoint);
    let thread = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(serve(
                endpoint,
                Duration::from_secs(2),
                |request| match request {
                    Request::AddDownload(d) => {
                        assert_eq!(d.context.cookies.as_deref(), Some("sid=1"));
                        Response::Ok
                    }
                    Request::AddMedia(_) | Request::InspectPage(_) | Request::OpenAdd(_) => {
                        Response::error("refused")
                    }
                    Request::AddBatch(batch) => Response::Batch {
                        results: batch.items.iter().map(|_| ItemResult::Ok).collect(),
                    },
                    Request::Ping | Request::ShowApp => Response::Ok,
                },
            ));
    });
    host.wait_server().await;
    let mut child = host.start();
    assert_eq!(child.ask(&json!({"type": "ping"})), json!({"status": "ok"}));
    assert_eq!(child.ask(&download), json!({"status": "ok"}));
    let media = json!({
        "type": "addMedia",
        "id": ID,
        "kind": "dash",
        "url": "https://example.com/a.mpd",
    });
    assert_error(&child.ask(&media), "refused");
    let item = |id: &str| json!({"id": id, "url": "https://example.com/a.png", "kind": "image"});
    let items = [item(ID), item(&ID.replace('0', "1"))];
    let ok = json!({"status": "ok"});
    assert_eq!(
        child.ask(&json!({"type": "addBatch", "items": items})),
        json!({"status": "batch", "results": [ok, ok]})
    );
    assert_eq!(child.ask(&json!({"type": "showApp"})), ok);
    child.finish();
    thread.join().unwrap();

    println!("with the app next to it: only the download starts it");
    fs::copy(env::current_exe().unwrap(), exe("aidm")).unwrap();
    let mut child = host.start();
    assert_error(&child.ask(&json!({"type": "ping"})), "is not running");
    assert_eq!(child.ask(&download), json!({"status": "ok"}));
    assert_eq!(fs::read_to_string(&record).unwrap(), "a.zip");
    child.finish();

    // The fake app exits on its own and releases the temporary files.
    while aidm_ipc::send_to(&Endpoint::at(&host.endpoint), &Request::Ping)
        .await
        .is_ok()
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("ok");
}

async fn serve(
    endpoint: Endpoint,
    duration: Duration,
    handler: impl Fn(Request) -> Response + Send + Sync + 'static,
) {
    Server::bind(&endpoint)
        .unwrap()
        .serve(
            move |request| std::future::ready(handler(request)),
            tokio::time::sleep(duration),
        )
        .await;
}

async fn fake_app(endpoint: Endpoint, duration: Duration) {
    // Simulates the window opening, to exercise the host's wait.
    tokio::time::sleep(Duration::from_millis(500)).await;
    serve(endpoint, duration, |request| {
        if let Request::AddDownload(download) = request {
            let name = download.context.file_name.unwrap();
            fs::write(env::var_os(RECORD_ENV).unwrap(), name).unwrap();
        }
        Response::Ok
    })
    .await;
}

fn assert_error(response: &Value, text: &str) {
    assert_eq!(response["status"], "error", "{response}");
    assert!(
        response["message"].as_str().unwrap().contains(text),
        "{response}"
    );
}

struct Host {
    exe: PathBuf,
    endpoint: PathBuf,
    record: PathBuf,
}

impl Host {
    fn start(&self) -> Process {
        let child = Command::new(&self.exe)
            // The same arguments Chrome uses.
            .args(["chrome-extension://abc/", "--parent-window=0"])
            .env(ENDPOINT_ENV, &self.endpoint)
            .env(RECORD_ENV, &self.record)
            .current_dir(self.exe.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Process(child)
    }

    async fn wait_server(&self) {
        let endpoint = Endpoint::at(&self.endpoint);
        while aidm_ipc::send_to(&endpoint, &Request::Ping).await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

struct Process(Child);

impl Process {
    fn write(&mut self, bytes: &[u8]) {
        let stdin = self.0.stdin.as_mut().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        let stdout = self.0.stdout.as_mut().unwrap();
        let mut length = [0; 4];
        stdout.read_exact(&mut length).unwrap();
        let mut body = vec![0; u32::from_ne_bytes(length) as usize];
        stdout.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn ask(&mut self, message: &Value) -> Value {
        let body = message.to_string();
        self.write(&(body.len() as u32).to_ne_bytes());
        self.write(body.as_bytes());
        self.read()
    }

    /// Closes the input. The host must exit without error and without writing anything else.
    fn finish(mut self) {
        drop(self.0.stdin.take());
        assert!(self.0.wait().unwrap().success());
        let mut rest = Vec::new();
        self.0
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut rest)
            .unwrap();
        assert!(rest.is_empty());
    }
}
