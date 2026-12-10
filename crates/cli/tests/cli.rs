//! Binary tests against a minimal HTTP/1.1 server on 127.0.0.1.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const SIZE: usize = 8 * 1024 * 1024;

struct Server {
    url: String,
    content: Arc<Vec<u8>>,
    sent: Arc<AtomicU64>,
    /// Pause between 16 KiB chunks, in milliseconds.
    delay: Arc<AtomicU64>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(delay: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let content = (0..SIZE / 4).flat_map(|n| (n as u32).to_le_bytes());
        let server = Self {
            url: format!("http://{}/file.bin", listener.local_addr().unwrap()),
            content: Arc::new(content.collect()),
            sent: Arc::default(),
            delay: Arc::new(AtomicU64::new(delay)),
            requests: Arc::default(),
        };
        let (content, sent, delay, requests) = (
            server.content.clone(),
            server.sent.clone(),
            server.delay.clone(),
            server.requests.clone(),
        );
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (content, sent, delay, requests) = (
                    content.clone(),
                    sent.clone(),
                    delay.clone(),
                    requests.clone(),
                );
                // A write error only means the client went away.
                thread::spawn(move || serve(stream, &content, &sent, &delay, &requests));
            }
        });
        server
    }
}

fn serve(
    mut stream: TcpStream,
    content: &[u8],
    sent: &AtomicU64,
    delay: &AtomicU64,
    requests: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if reader.read_line(&mut head)? == 0 {
                return Ok(());
            }
        }
        let head = head.to_ascii_lowercase();
        let range = head
            .lines()
            .find_map(|line| line.strip_prefix("range: bytes="))
            .unwrap();
        let (start, end) = range.split_once('-').unwrap();
        let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
        requests.lock().unwrap().push(head);
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Length: {}\r\n\
             Content-Range: bytes {start}-{end}/{}\r\n\r\n",
            end + 1 - start,
            content.len()
        )?;
        for chunk in content[start..=end].chunks(16 * 1024) {
            stream.write_all(chunk)?;
            sent.fetch_add(chunk.len() as u64, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(delay.load(Ordering::SeqCst)));
        }
    }
}

fn aidm(server: &Server, directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aidm-cli"));
    command
        .args([&server.url, "--connections", "4", "--dir"])
        .arg(directory)
        .env_remove("AIDM_PASSWORD")
        .env_remove("RUST_LOG")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Waits until the saved progress has at least one started segment.
fn wait_for_checkpoint(directory: &Path) {
    let state = directory.join("file.bin.aidmpart.json");
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        // The first save is immediate and has no data yet. The second one does.
        if let Ok(text) = std::fs::read_to_string(&state)
            && !text.contains("[[0,0,")
        {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("progress was not saved");
}

fn sha256(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(data);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn resumes_after_process_is_killed() {
    let server = Server::start(50);
    let directory = TempDir::new().unwrap();
    let mut child = aidm(&server, directory.path()).spawn().unwrap();
    wait_for_checkpoint(directory.path());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!directory.path().join("file.bin").exists());

    server.delay.store(0, Ordering::SeqCst);
    // Lets the killed process's responses end with an error.
    thread::sleep(Duration::from_millis(500));
    let hash = sha256(&server.content);
    let output = aidm(&server, directory.path())
        .args(["--sha256", &hash])
        .output()
        .unwrap();
    let errors = stderr(&output);
    assert!(output.status.success(), "{errors}");
    assert!(errors.contains("reused"), "{errors}");

    let path = directory.path().join("file.bin");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        path.to_str().unwrap()
    );
    assert!(std::fs::read(path).unwrap() == *server.content);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn ctrl_c_saves_progress_and_exits_with_130() {
    let server = Server::start(50);
    let directory = TempDir::new().unwrap();
    let child = aidm(&server, directory.path()).spawn().unwrap();
    wait_for_checkpoint(directory.path());
    let kill = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(kill.success());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130));
    assert!(stderr(&output).contains("Progress saved"));
}

#[test]
fn password_comes_from_environment_and_secrets_stay_out_of_logs() {
    let server = Server::start(0);
    let directory = TempDir::new().unwrap();
    let output = aidm(&server, directory.path())
        .args(["--user", "ana", "-H", "X-Api-Key: secret-key"])
        .env("AIDM_PASSWORD", "secret-password")
        .env("RUST_LOG", "trace")
        .output()
        .unwrap();
    let errors = stderr(&output);
    assert!(output.status.success(), "{errors}");
    for request in server.requests.lock().unwrap().iter() {
        // "ana:secret-password" in Base64, lowercased like the rest.
        assert!(request.contains("authorization: basic yw5honnly3jldc1wyxnzd29yza=="));
        assert!(request.contains("x-api-key: secret-key"));
    }
    // Proves that logging was on.
    assert!(errors.contains("aidm_core"), "{errors}");
    for secret in ["secret-", "YW5hOnNlY3JldC1wYXNzd29yZA"] {
        assert!(!errors.contains(secret), "{errors}");
    }
}

#[test]
fn rejects_password_in_arguments() {
    let server = Server::start(0);
    let directory = TempDir::new().unwrap();
    for user in ["ana:secret", "ana"] {
        let output = aidm(&server, directory.path())
            .args(["--user", user])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(stderr(&output).contains("AIDM_PASSWORD"));
        assert!(!stderr(&output).contains("secret"));
    }
    assert!(server.requests.lock().unwrap().is_empty());
}
