//! Manager tests with a local HTTP server, an in-memory keychain and a controlled clock.

use aidm_storage::*;
use chrono::{DateTime, FixedOffset, TimeDelta};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout};

const MIB: usize = 1024 * 1024;
const BLOCK: usize = 16 * 1024;

/// Folder deleted at the end of the test.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "aidm-storage-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.0.join("out"))
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Log {
    /// Request line and headers, lowercased except for the values.
    requests: Vec<(String, HashMap<String, String>)>,
    /// Body bytes sent.
    sent: u64,
}

/// Routes: `/<size>/<delay in ms per block>/<name>`.
struct Server {
    address: String,
    log: Arc<Mutex<Log>>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let log = Arc::new(Mutex::new(Log::default()));
        let shared = log.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, shared.clone()));
            }
        });
        Self { address, log }
    }

    fn url(&self, size: usize, delay: u64, name: &str) -> String {
        format!("http://{}/{size}/{delay}/{name}", self.address)
    }

    fn sent(&self) -> u64 {
        self.log.lock().unwrap().sent
    }

    /// Headers of the requests for the file, in order.
    fn requests(&self, name: &str) -> Vec<HashMap<String, String>> {
        let log = self.log.lock().unwrap();
        log.requests
            .iter()
            .filter(|(path, _)| path.contains(name))
            .map(|(_, headers)| headers.clone())
            .collect()
    }
}

async fn serve(mut stream: impl AsyncRead + AsyncWrite + Unpin, log: Arc<Mutex<Log>>) {
    let mut pending = Vec::new();
    loop {
        let end = loop {
            if let Some(end) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
            let mut buffer = [0; 4096];
            match stream.read(&mut buffer).await {
                Ok(read) if read > 0 => pending.extend_from_slice(&buffer[..read]),
                _ => return,
            }
        };
        let head = String::from_utf8(pending.drain(..end).collect()).unwrap();
        let mut lines = head.lines();
        let path = lines.next().unwrap().split(' ').nth(1).unwrap().to_owned();
        let headers: HashMap<String, String> = lines
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_lowercase(), value.to_owned()))
            .collect();
        log.lock()
            .unwrap()
            .requests
            .push((path.clone(), headers.clone()));

        let mut parts = path.split('/').skip(1);
        let size: usize = parts.next().unwrap().parse().unwrap();
        let delay: u64 = parts.next().unwrap().parse().unwrap();
        if path.contains("expired") {
            let response = "HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n";
            if stream.write_all(response.as_bytes()).await.is_err() {
                return;
            }
            continue;
        }
        let range = headers["range"].strip_prefix("bytes=").unwrap();
        let (start, last) = range.split_once('-').unwrap();
        let start: usize = start.parse().unwrap();
        let last = last.parse().unwrap_or(size - 1).min(size - 1);
        let response = format!(
            "HTTP/1.1 206 Partial Content\r\ncontent-length: {}\r\n\
             content-range: bytes {start}-{last}/{size}\r\netag: \"v{size}\"\r\n\r\n",
            last + 1 - start
        );
        if stream.write_all(response.as_bytes()).await.is_err() {
            return;
        }
        // Built block by block: the large files never sit whole in memory.
        for from in (start..=last).step_by(BLOCK) {
            let block: Vec<u8> = (from..(from + BLOCK).min(last + 1)).map(byte).collect();
            if stream.write_all(&block).await.is_err() {
                return;
            }
            log.lock().unwrap().sent += block.len() as u64;
            if delay > 0 && block.len() > 1 {
                sleep(Duration::from_millis(delay)).await;
            }
        }
    }
}

fn byte(i: usize) -> u8 {
    (i * 31 + i / 251) as u8
}

fn content(size: usize) -> Vec<u8> {
    (0..size).map(byte).collect()
}

struct Bench {
    directory: TempDir,
    vault: Arc<MemoryVault>,
    now: Arc<Mutex<DateTime<FixedOffset>>>,
    server: Server,
}

impl Bench {
    async fn new() -> Self {
        Self {
            directory: TempDir::new(),
            vault: Arc::default(),
            // Monday.
            now: Arc::new(Mutex::new(
                DateTime::parse_from_rfc3339("2026-12-07T12:00:00-03:00").unwrap(),
            )),
            server: Server::start().await,
        }
    }

    async fn open(&self) -> Manager {
        self.open_with(self.vault.clone()).await
    }

    async fn open_with(&self, vault: Arc<dyn SecretVault>) -> Manager {
        let now = self.now.clone();
        let clock: Clock = Arc::new(move || *now.lock().unwrap());
        let path = self.directory.0.join("aidm.db");
        let manager = Manager::with(path, vault, clock).await.unwrap();
        let settings = Settings {
            default_directory: Some(self.out().to_str().unwrap().into()),
            protocol: Protocol::Http1,
            connections: 2,
            max_retries: 0,
            ..manager.settings().await.unwrap()
        };
        manager.save_settings(settings).await.unwrap();
        manager
    }

    fn out(&self) -> PathBuf {
        self.directory.0.join("out")
    }

    fn advance(&self, time: TimeDelta) {
        *self.now.lock().unwrap() += time;
    }

    fn check(&self, name: &str, size: usize) {
        let data = std::fs::read(self.out().join(name)).unwrap();
        assert!(data == content(size), "wrong content in {name}");
    }
}

fn new(url: String) -> NewDownload {
    NewDownload {
        url,
        ..NewDownload::default()
    }
}

async fn add(manager: &Manager, new: NewDownload) -> Download {
    match manager.add(new).await.unwrap() {
        Added::Created(download) => download,
        _ => panic!("the download already existed"),
    }
}

/// Browser request, paused so it does not depend on the server.
fn request(bench: &Bench, id: &str) -> NewDownload {
    NewDownload {
        paused: true,
        request_id: Some(id.into()),
        ..new(bench.server.url(1000, 0, &format!("{id}.bin")))
    }
}

fn existing(added: Added) -> i64 {
    match added {
        Added::Existing(download) => download.id,
        Added::Created(_) => panic!("created another one"),
        Added::Removed => panic!("reported as removed"),
    }
}

async fn until<F: Future<Output = bool>>(what: &str, mut condition: impl FnMut() -> F) {
    let wait = async {
        while !condition().await {
            sleep(Duration::from_millis(20)).await;
        }
    };
    if timeout(Duration::from_secs(30), wait).await.is_err() {
        panic!("timed out: {what}");
    }
}

async fn wait(manager: &Manager, id: i64, status: Status) -> Download {
    until(&format!("{id} in {status:?}"), async || {
        let download = manager.get(id).await.unwrap();
        assert!(
            status == Status::Failed || download.status != Status::Failed,
            "failed: {:?}",
            download.error
        );
        download.status == status
    })
    .await;
    manager.get(id).await.unwrap()
}

async fn wait_bytes(manager: &Manager, id: i64, bytes: u64) {
    until("progress", async || {
        manager.get(id).await.unwrap().downloaded_bytes >= bytes
    })
    .await;
}

async fn set_queue(manager: &Manager, change: impl FnOnce(&mut Queue)) {
    let mut queue = manager.queues().await.unwrap().remove(0);
    change(&mut queue);
    manager.save_queue(queue).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn queues_and_partial_data_survive_reopening() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let queue = Queue {
        id: 0,
        name: "Night".into(),
        max_concurrent: 2,
        active: false,
        schedule: Some(Schedule {
            days: vec![1, 2],
            start_minute: 1320,
            end_minute: 360,
        }),
        speed_limit: Some(1000),
    };
    let queue_id = manager.save_queue(queue.clone()).await.unwrap();
    let waiting = NewDownload {
        queue_id: Some(queue_id),
        priority: 7,
        ..new(bench.server.url(10, 0, "waiting.zip"))
    };
    let waiting = add(&manager, waiting).await;
    let url = bench.server.url(4 * MIB, 20, "a.zip");
    let active = add(&manager, new(url)).await.id;
    wait_bytes(&manager, active, MIB as u64).await;

    let path = bench.directory.0.join("aidm.db");
    let second = Manager::with(
        path,
        bench.vault.clone(),
        Arc::new(|| DateTime::UNIX_EPOCH.fixed_offset()),
    );
    assert!(matches!(second.await, Err(Error::Busy)));

    manager.shutdown().await;
    assert!(matches!(manager.list().await, Err(Error::Closed)));
    assert!(matches!(manager.start(active).await, Err(Error::Closed)));

    let before = bench.server.sent();
    let manager = bench.open().await;
    let stored = manager.queues().await.unwrap().pop().unwrap();
    assert_eq!(
        stored,
        Queue {
            id: queue_id,
            ..queue
        }
    );
    let loaded = manager.get(waiting.id).await.unwrap();
    assert_eq!((loaded.status, loaded.priority), (Status::Queued, 7));
    let done = wait(&manager, active, Status::Completed).await;
    assert_eq!(done.downloaded_bytes, 4 * MIB as u64);
    bench.check("a.zip", 4 * MIB);
    assert!(bench.server.sent() - before < (3 * MIB + MIB / 2) as u64);
    assert_eq!(bench.directory.files(), ["a.zip"]);

    manager.delete_queue(queue_id).await.unwrap();
    assert!(manager.delete_queue(DEFAULT_QUEUE).await.is_err());
    wait(&manager, waiting.id, Status::Completed).await;
    let history = manager.history(10, 0).await.unwrap();
    assert_eq!(history.len(), 2);
    manager.clear_history().await.unwrap();
    assert!(manager.list().await.unwrap().is_empty());
    assert_eq!(bench.directory.files(), ["a.zip", "waiting.zip"]);
    manager.shutdown().await;
}

/// Without `shutdown`: the runtime dies with the download marked as running.
#[test]
fn crash_returns_running_downloads_to_the_queue() {
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let servers = runtime();
    let bench = servers.block_on(Bench::new());
    let first = runtime();
    let id = first.block_on(async {
        let manager = bench.open().await;
        let url = bench.server.url(4 * MIB, 20, "crash.bin");
        let id = add(&manager, new(url)).await.id;
        // The engine saves its state every two seconds.
        wait_bytes(&manager, id, 3 * MIB as u64).await;
        assert_eq!(manager.get(id).await.unwrap().status, Status::Running);
        id
    });
    drop(first);
    let before = bench.server.sent();
    servers.block_on(async {
        let manager = bench.open().await;
        wait(&manager, id, Status::Completed).await;
        bench.check("crash.bin", 4 * MIB);
        assert!(bench.server.sent() - before < 4 * MIB as u64);
        manager.shutdown().await;
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn respects_concurrency_priority_and_order() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    set_queue(&manager, |queue| {
        queue.active = false;
        queue.max_concurrent = 2;
    })
    .await;
    let mut ids = Vec::new();
    for index in 0..6 {
        let url = bench.server.url(MIB / 4, 10, &format!("f{index}.bin"));
        ids.push(add(&manager, new(url)).await.id);
    }
    // Expected: 5 by priority, then 3 and 1 by order, then the omitted ones.
    manager.set_priority(ids[5], 1).await.unwrap();
    manager
        .reorder(DEFAULT_QUEUE, vec![ids[3], ids[1]])
        .await
        .unwrap();
    assert!(
        manager
            .list()
            .await
            .unwrap()
            .iter()
            .all(|download| download.status == Status::Queued)
    );

    let mut events = manager.subscribe();
    set_queue(&manager, |queue| queue.active = true).await;
    let (mut started, mut running, mut peak, mut finished) = (Vec::new(), Vec::new(), 0, 0);
    while finished < 6 {
        let event = timeout(Duration::from_secs(30), events.recv()).await;
        let Event::DownloadUpdated { download } = event.unwrap().unwrap() else {
            continue;
        };
        match download.status {
            Status::Running if !started.contains(&download.id) => {
                started.push(download.id);
                running.push(download.id);
                peak = peak.max(running.len());
            }
            Status::Completed => {
                running.retain(|id| *id != download.id);
                finished += 1;
            }
            _ => {}
        }
    }
    assert_eq!(peak, 2);
    assert_eq!(started, [5, 3, 1, 0, 2, 4].map(|index| ids[index]));
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn schedule_starts_and_stops_by_itself() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    // Monday, from 22:00 to 06:00. It is 12:00 now.
    set_queue(&manager, |queue| {
        queue.schedule = Some(Schedule {
            days: vec![1],
            start_minute: 1320,
            end_minute: 360,
        });
    })
    .await;
    let url = bench.server.url(4 * MIB, 20, "schedule.bin");
    let id = add(&manager, new(url)).await.id;
    sleep(Duration::from_millis(1300)).await;
    assert_eq!(manager.get(id).await.unwrap().status, Status::Queued);
    assert!(manager.overview().await.unwrap().open_queues.is_empty());

    let mut events = manager.subscribe();
    bench.advance(TimeDelta::hours(13));
    wait_bytes(&manager, id, MIB as u64 / 2).await;
    bench.advance(TimeDelta::hours(6));
    let stopped = wait(&manager, id, Status::Queued).await;
    assert!(stopped.downloaded_bytes > 0);
    let mut windows = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Event::QueueWindowChanged { open, .. } = event {
            windows.push(open);
        }
    }
    assert_eq!(windows, [true, false]);

    // A manual start ignores the schedule.
    manager.start(id).await.unwrap();
    wait(&manager, id, Status::Completed).await;
    bench.check("schedule.bin", 4 * MIB);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_pauses_persists_and_releases() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let quota = Quota {
        id: 0,
        bytes: MIB as u64,
        hours: 2,
        used_bytes: 0,
        period_start: None,
    };
    manager.save_quota(quota).await.unwrap();
    let mut events = manager.subscribe();
    let url = bench.server.url(3 * MIB, 20, "quota.bin");
    let id = add(&manager, new(url)).await.id;
    until("quota exhausted", async || {
        manager.overview().await.unwrap().quota_exhausted
    })
    .await;
    let stopped = wait(&manager, id, Status::Queued).await;
    assert!(stopped.downloaded_bytes < 3 * MIB as u64);
    let used = manager.quotas().await.unwrap()[0].used_bytes;
    assert!(used >= MIB as u64 && used == stopped.downloaded_bytes);
    // Not even a manual start overrides the quota.
    manager.start(id).await.unwrap();
    manager.shutdown().await;

    let manager_again = bench.open().await;
    let overview = manager_again.overview().await.unwrap();
    assert!(overview.quota_exhausted && overview.quota_releases_at.is_some());
    sleep(Duration::from_millis(200)).await;
    assert_eq!(manager_again.get(id).await.unwrap().status, Status::Queued);

    manager_again
        .save_quota(Quota {
            bytes: 10 * MIB as u64,
            ..manager_again.quotas().await.unwrap().remove(0)
        })
        .await
        .unwrap();
    wait_bytes(&manager_again, id, used + 1).await;
    wait(&manager_again, id, Status::Completed).await;
    bench.check("quota.bin", 3 * MIB);
    assert_eq!(
        manager_again.quotas().await.unwrap()[0].used_bytes,
        3 * MIB as u64
    );
    bench.advance(TimeDelta::hours(2));
    assert_eq!(manager_again.quotas().await.unwrap()[0].used_bytes, 0);
    let mut warned = false;
    while let Ok(event) = events.try_recv() {
        warned |= matches!(event, Event::QuotaExhausted { .. });
    }
    assert!(warned);
    manager_again.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_period_end_resumes_downloads() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let quota = Quota {
        id: 0,
        bytes: MIB as u64,
        hours: 1,
        used_bytes: 0,
        period_start: None,
    };
    manager.save_quota(quota).await.unwrap();
    let url = bench.server.url(MIB + MIB / 2, 20, "period.bin");
    let id = add(&manager, new(url)).await.id;
    until("quota exhausted", async || {
        manager.overview().await.unwrap().quota_exhausted
    })
    .await;
    wait(&manager, id, Status::Queued).await;
    let mut events = manager.subscribe();
    bench.advance(TimeDelta::hours(1));
    wait(&manager, id, Status::Completed).await;
    bench.check("period.bin", MIB + MIB / 2);
    let mut released = false;
    while let Ok(event) = events.try_recv() {
        released |= matches!(event, Event::QuotaReleased);
    }
    assert!(released);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn download_beats_rule_and_rule_beats_global() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let settings = Settings {
        user_agent: Some("global".into()),
        // With this limit the test would time out.
        speed_limit: Some(1),
        ..manager.settings().await.unwrap()
    };
    manager.save_settings(settings).await.unwrap();
    let rule = ServerRule {
        id: 0,
        host: "127.0.0.1".into(),
        connections: Some(1),
        protocol: None,
        speed_limit: Some(0),
        user_agent: Some("rule".into()),
        username: Some("ana".into()),
    };
    manager
        .save_rule(rule, Some("rule-password".into()))
        .await
        .unwrap();

    let size = 4 * MIB;
    let ruled = new(bench.server.url(size, 2, "rule.bin"));
    let ruled = add(&manager, ruled).await.id;
    let own = NewDownload {
        connections: Some(4),
        credentials: Credentials {
            headers: vec![Header {
                name: "User-Agent".into(),
                value: "own".into(),
            }],
            username: Some("bia".into()),
            password: Some("x".into()),
        },
        ..new(bench.server.url(size, 2, "own.bin"))
    };
    let own = add(&manager, own).await.id;
    wait(&manager, ruled, Status::Completed).await;
    wait(&manager, own, Status::Completed).await;

    let requests = bench.server.requests("rule.bin");
    // One probe request and one per connection.
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request["user-agent"], "rule");
        assert_eq!(request["authorization"], "Basic YW5hOnJ1bGUtcGFzc3dvcmQ=");
    }
    let requests = bench.server.requests("own.bin");
    assert!(requests.len() >= 5);
    for request in &requests {
        assert_eq!(request["user-agent"], "own");
        assert_eq!(request["authorization"], "Basic YmlhOng=");
    }
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pauses_and_resumes_with_correct_bytes() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let mut events = manager.subscribe();
    let mut category = manager.categories().await.unwrap().remove(0);
    category.enabled = true;
    manager.save_category(category.clone()).await.unwrap();
    let url = bench.server.url(4 * MIB, 20, "pause.zip");
    let added = add(&manager, new(url)).await;
    let id = added.id;
    assert_eq!(added.category_id, Some(category.id));
    wait_bytes(&manager, id, MIB as u64).await;
    manager.pause(id).await.unwrap();
    let paused = manager.get(id).await.unwrap();
    assert_eq!(paused.status, Status::Paused);
    assert_eq!(paused.file_name.as_deref(), Some("pause.zip"));
    let sent = bench.server.sent();

    manager.resume(id).await.unwrap();
    let done = wait(&manager, id, Status::Completed).await;
    assert_eq!(done.http_version.as_deref(), Some("HTTP/1.1"));
    bench.check("pause.zip", 4 * MIB);
    // Only what was missing, with slack for the probe and the connection buffers.
    let rest = 4 * MIB as u64 - paused.downloaded_bytes;
    assert!(bench.server.sent() - sent <= rest + MIB as u64 / 2);

    let mut segmented = false;
    while let Ok(event) = events.try_recv() {
        if let Event::Progress {
            speed, segments, ..
        } = event
        {
            segmented |= speed > 0 && segments.len() >= 2;
        }
    }
    assert!(segmented);
    assert!(manager.resume(id).await.is_err());
    manager.shutdown().await;
}

fn entries(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// With a fixed temporary folder, the partial data stays there and the destination
/// only receives the finished file. Changing the setting midway does not move a
/// download that has already started, and removing it deletes its folder.
#[tokio::test(flavor = "multi_thread")]
async fn fixed_temporary_folder_holds_the_partial_data() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let temporary = bench.directory.0.join("temporary");
    std::fs::create_dir_all(&temporary).unwrap();
    let fixed = Settings {
        temp_dir: Some(temporary.to_str().unwrap().into()),
        ..manager.settings().await.unwrap()
    };
    manager.save_settings(fixed.clone()).await.unwrap();

    let url = bench.server.url(4 * MIB, 20, "fixed.zip");
    let id = add(&manager, new(url)).await.id;
    wait_bytes(&manager, id, MIB as u64).await;
    manager.pause(id).await.unwrap();
    let paused = manager.get(id).await.unwrap();
    let sent = bench.server.sent();
    assert!(bench.directory.files().is_empty());
    let staging = entries(&temporary);
    assert_eq!(staging.len(), 1);
    assert!(staging[0].starts_with(".aidm-"), "{staging:?}");
    assert!(entries(&temporary.join(&staging[0])).contains(&"fixed.zip.aidmpart".to_owned()));

    // Back to the default: this download stays in the folder where it started.
    let beside = Settings {
        temp_dir: None,
        ..fixed.clone()
    };
    manager.save_settings(beside).await.unwrap();
    manager.resume(id).await.unwrap();
    wait(&manager, id, Status::Completed).await;
    bench.check("fixed.zip", 4 * MIB);
    let rest = 4 * MIB as u64 - paused.downloaded_bytes;
    assert!(bench.server.sent() - sent <= rest + MIB as u64 / 2);
    assert_eq!(bench.directory.files(), ["fixed.zip"]);
    assert!(entries(&temporary).is_empty());

    manager.save_settings(fixed).await.unwrap();
    let url = bench.server.url(8 * MIB, 20, "removed.zip");
    let id = add(&manager, new(url)).await.id;
    wait_bytes(&manager, id, 1).await;
    assert_eq!(entries(&temporary).len(), 1);
    manager.remove(id, false).await.unwrap();
    assert!(entries(&temporary).is_empty());
    assert_eq!(bench.directory.files(), ["fixed.zip"]);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn equal_names_never_mix_and_removal_deletes_files() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let first = bench.server.url(2 * MIB, 20, "same.bin");
    let first = add(&manager, new(first)).await.id;
    let second = bench.server.url(3 * MIB, 20, "same.bin");
    let second = add(&manager, new(second)).await.id;
    let third = bench.server.url(8 * MIB, 20, "same.bin");
    let third = add(&manager, new(third)).await.id;
    wait_bytes(&manager, third, 1).await;
    // Removing during the download deletes the partial data.
    manager.remove(third, false).await.unwrap();
    assert!(matches!(manager.get(third).await, Err(Error::NotFound)));
    manager.pause(first).await.unwrap();
    wait(&manager, second, Status::Completed).await;
    manager.resume(first).await.unwrap();
    wait(&manager, first, Status::Completed).await;
    bench.check("same.bin", 3 * MIB);
    bench.check("same (1).bin", 2 * MIB);
    assert_eq!(bench.directory.files(), ["same (1).bin", "same.bin"]);

    manager.remove(first, true).await.unwrap();
    assert_eq!(bench.directory.files(), ["same.bin"]);
    manager.remove(second, false).await.unwrap();
    assert_eq!(bench.directory.files(), ["same.bin"]);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn replaces_expired_url_without_losing_progress() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let url = bench.server.url(4 * MIB, 20, "swap.bin?t=1");
    let id = add(&manager, new(url)).await.id;
    wait_bytes(&manager, id, 2 * MIB as u64).await;
    let expired = bench.server.url(4 * MIB, 20, "expired");
    manager
        .replace_url(id, expired, Credentials::default())
        .await
        .unwrap();
    let failed = wait(&manager, id, Status::Failed).await;
    assert!(failed.error.unwrap().contains("403"));
    assert!(failed.downloaded_bytes >= 2 * MIB as u64);

    let sent = bench.server.sent();
    let fresh = bench.server.url(4 * MIB, 0, "other-name.bin?t=2");
    manager
        .replace_url(id, fresh, Credentials::default())
        .await
        .unwrap();
    until("completed", async || {
        manager.get(id).await.unwrap().status == Status::Completed
    })
    .await;
    bench.check("swap.bin", 4 * MIB);
    assert!(bench.server.sent() - sent <= 2 * MIB as u64 + MIB as u64 / 2);
    manager.shutdown().await;
}

fn assert_no_secret(directory: &Path, secrets: &[&str]) {
    let mut files = 0;
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        // The lock has no content and cannot be read on Windows.
        if !path.is_file() || name.ends_with(".lock") {
            continue;
        }
        let data = std::fs::read(&path).unwrap();
        files += usize::from(!data.is_empty());
        for secret in secrets {
            let found = data.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "{secret} in {name}");
        }
    }
    assert!(files > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_stay_out_of_the_database() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let cookie = format!("session=SECRET-COOKIE{}", "z".repeat(6000));
    let url = bench.server.url(1000, 0, "secret.bin?token=SECRET-QUERY");
    let url = url.replace("http://", "http://SECRET-USER:SECRET%2DPASSWORD@");
    let download = NewDownload {
        credentials: Credentials {
            headers: vec![Header {
                name: "Cookie".into(),
                value: cookie.clone(),
            }],
            ..Credentials::default()
        },
        paused: true,
        ..new(url)
    };
    let mut events = manager.subscribe();
    let added = add(&manager, download).await;
    assert!(added.has_secrets);
    assert_eq!(added.url, bench.server.url(1000, 0, "secret.bin"));
    let rule = ServerRule {
        id: 0,
        host: "*.example.com".into(),
        connections: None,
        protocol: None,
        speed_limit: None,
        user_agent: None,
        username: Some("ana".into()),
    };
    let rule = manager
        .save_rule(rule, Some("SECRET-RULE".into()))
        .await
        .unwrap();
    let original = manager.settings().await.unwrap();
    let settings = Settings {
        proxy: Some("http://me:SECRET-PROXY@127.0.0.1:9/".into()),
        ..original.clone()
    };
    manager.save_settings(settings).await.unwrap();
    let proxy = manager.settings().await.unwrap().proxy;
    assert_eq!(proxy.as_deref(), Some("http://127.0.0.1:9/"));

    let secrets = [
        "SECRET-COOKIE",
        "SECRET-USER",
        "SECRET-PASSWORD",
        "SECRET%2DPASSWORD",
        "SECRET-RULE",
        "SECRET-PROXY",
        "SECRET-QUERY",
    ];
    // While open, with the WAL still on disk, and after closing.
    let wal = std::fs::metadata(bench.directory.0.join("aidm.db-wal")).unwrap();
    assert!(wal.len() > 0);
    assert_no_secret(&bench.directory.0, &secrets);
    manager.save_settings(original).await.unwrap();
    manager.shutdown().await;
    assert_no_secret(&bench.directory.0, &secrets);

    let manager = bench.open().await;
    manager.resume(added.id).await.unwrap();
    wait(&manager, added.id, Status::Completed).await;
    while let Ok(event) = events.try_recv() {
        let json = serde_json::to_string(&event).unwrap();
        assert!(!secrets.iter().any(|secret| json.contains(secret)));
    }
    let requests = bench.server.requests("secret.bin?token=SECRET-QUERY");
    assert!(!requests.is_empty());
    assert_eq!(requests.len(), bench.server.requests("secret.bin").len());
    for request in requests {
        assert_eq!(request["cookie"], cookie);
        assert_eq!(
            request["authorization"],
            "Basic U0VDUkVULVVTRVI6U0VDUkVULVBBU1NXT1JE"
        );
    }
    // The keychain only holds the key, and the database keeps nothing removed, not even encrypted.
    let keys = bench.vault.values();
    assert!(keys.len() == 1 && keys[0].len() == 32);
    let path = bench.directory.0.join("aidm.db");
    let blobs = |path: &Path| -> Vec<Vec<u8>> {
        let database = rusqlite::Connection::open(path).unwrap();
        let mut query = database
            .prepare(
                "SELECT url_secret FROM downloads WHERE url_secret IS NOT NULL
                 UNION ALL SELECT secret FROM downloads WHERE secret IS NOT NULL
                 UNION ALL SELECT secret FROM server_rules WHERE secret IS NOT NULL
                 UNION ALL SELECT proxy_secret FROM settings WHERE proxy_secret IS NOT NULL",
            )
            .unwrap();
        let rows = query.query_map([], |row| row.get(0)).unwrap();
        rows.map(|row| row.unwrap()).collect()
    };
    let sealed = blobs(&path);
    assert_eq!(sealed.len(), 3);
    manager.remove(added.id, false).await.unwrap();
    manager.delete_rule(rule).await.unwrap();
    manager.shutdown().await;
    assert!(blobs(&path).is_empty());
    let data = std::fs::read(&path).unwrap();
    for blob in sealed {
        assert!(!data.windows(32).any(|window| window == &blob[..32]));
    }
}

struct BrokenVault;

impl SecretVault for BrokenVault {
    fn set(&self, _: &str, _: &[u8]) -> std::result::Result<(), String> {
        Err("no keychain".into())
    }
    fn get(&self, _: &str) -> std::result::Result<Option<Vec<u8>>, String> {
        Err("no keychain".into())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unavailable_vault_keeps_secrets_in_memory() {
    let bench = Bench::new().await;
    let manager = bench.open_with(Arc::new(BrokenVault)).await;
    let mut events = manager.subscribe();
    let download = |name: &str, paused| NewDownload {
        credentials: Credentials {
            username: Some("ana".into()),
            password: Some("SECRET-MEMORY".into()),
            ..Credentials::default()
        },
        paused,
        ..new(bench.server.url(1000, 0, name))
    };
    let id = add(&manager, download("one.bin", false)).await.id;
    assert!(matches!(
        events.recv().await.unwrap(),
        Event::VaultUnavailable { .. }
    ));
    wait(&manager, id, Status::Completed).await;
    assert!(bench.server.requests("one.bin")[0].contains_key("authorization"));
    let lost = add(&manager, download("two.bin", true)).await.id;
    let query = NewDownload {
        paused: true,
        ..new(bench.server.url(1000, 0, "three.bin?t=SECRET-QUERY"))
    };
    while events.try_recv().is_ok() {}
    let query = add(&manager, query).await.id;
    assert!(matches!(
        events.recv().await.unwrap(),
        Event::VaultUnavailable { .. }
    ));
    assert_no_secret(&bench.directory.0, &["SECRET-MEMORY", "SECRET-QUERY"]);
    manager.shutdown().await;

    // On the next start the secret is gone: it fails instead of going on without it.
    let manager = bench.open().await;
    manager.resume(lost).await.unwrap();
    wait(&manager, lost, Status::Failed).await;
    assert!(bench.server.requests("two.bin").is_empty());
    manager.resume(query).await.unwrap();
    wait(&manager, query, Status::Failed).await;
    assert!(bench.server.requests("three.bin").is_empty());
    // Entering the URL again fixes it.
    let fresh = bench.server.url(1000, 0, "three.bin?t=2");
    manager
        .replace_url(query, fresh, Credentials::default())
        .await
        .unwrap();
    until("completed", async || {
        manager.get(query).await.unwrap().status == Status::Completed
    })
    .await;
    assert_eq!(
        bench.server.requests("three.bin").len(),
        bench.server.requests("three.bin?t=2").len()
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn category_directory_and_input_validation() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let videos = bench.out().join("videos");
    let mut category = manager.categories().await.unwrap().remove(3);
    category.directory = Some(videos.to_str().unwrap().into());
    category.enabled = true;
    manager.save_category(category.clone()).await.unwrap();
    let url = bench.server.url(1000, 0, "movie.MP4");
    let id = add(&manager, new(url.clone())).await.id;
    let done = wait(&manager, id, Status::Completed).await;
    assert_eq!(done.category_id, Some(category.id));
    assert!(videos.join("movie.MP4").is_file());
    manager.delete_category(category.id).await.unwrap();
    assert_eq!(manager.get(id).await.unwrap().category_id, None);

    let json = serde_json::to_value(Event::DownloadUpdated { download: done }).unwrap();
    assert_eq!(json["type"], "downloadUpdated");
    assert_eq!(json["download"]["totalBytes"], 1000);

    let escaped = NewDownload {
        file_name: Some("../outside.bin".into()),
        paused: true,
        ..new(url.clone())
    };
    let name = add(&manager, escaped).await.file_name.unwrap();
    assert!(!name.contains(['/', '\\']));
    for invalid in [
        new("ftp://example.com/a".into()),
        new("nothing".into()),
        NewDownload {
            directory: Some("../outside".into()),
            ..new(url.clone())
        },
        NewDownload {
            sha256: Some("abc".into()),
            ..new(url.clone())
        },
        NewDownload {
            connections: Some(0),
            ..new(url.clone())
        },
        new(format!("{url}?{}", "a".repeat(200_000))),
        NewDownload {
            queue_id: Some(99),
            ..new(url)
        },
    ] {
        assert!(manager.add(invalid).await.is_err());
    }
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn protocol_of_the_download_beats_rule_and_global() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let set_global = async |protocol| {
        let settings = Settings {
            protocol,
            ..manager.settings().await.unwrap()
        };
        manager.save_settings(settings).await.unwrap();
    };
    // The server only speaks HTTP/1.1: the other protocols fail.
    set_global(Protocol::Http2).await;
    let own = NewDownload {
        protocol: Some(Protocol::Http1),
        ..new(bench.server.url(1000, 0, "own.bin"))
    };
    let own = add(&manager, own).await;
    assert_eq!(own.protocol, Some(Protocol::Http1));
    wait(&manager, own.id, Status::Completed).await;
    let id = add(&manager, new(bench.server.url(1000, 0, "inherits.bin")))
        .await
        .id;
    wait(&manager, id, Status::Failed).await;

    set_global(Protocol::Http1).await;
    let rule = ServerRule {
        id: 0,
        host: "127.0.0.1".into(),
        connections: None,
        protocol: Some(Protocol::Http2),
        speed_limit: None,
        user_agent: None,
        username: None,
    };
    manager.save_rule(rule, None).await.unwrap();
    manager.resume(id).await.unwrap();
    until("fails because of the rule", async || {
        let download = manager.get(id).await.unwrap();
        assert_ne!(download.status, Status::Completed);
        download.status == Status::Failed
    })
    .await;
    manager
        .set_protocol(id, Some(Protocol::Http1))
        .await
        .unwrap();
    manager.resume(id).await.unwrap();
    until("completed", async || {
        manager.get(id).await.unwrap().status == Status::Completed
    })
    .await;
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn root_certificates_are_validated_when_saved() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let save = async |pem: String| {
        let settings = Settings {
            ca_pem: Some(pem),
            ..manager.settings().await.unwrap()
        };
        manager.save_settings(settings).await
    };
    let certified = rcgen::generate_simple_self_signed(vec!["root.test".into()]).unwrap();
    let pem = certified.cert.pem();
    for invalid in [
        "nothing".to_owned(),
        pem.replace("-----END CERTIFICATE-----", ""),
        "-----BEGIN CERTIFICATE-----\nbGl4bw==\n-----END CERTIFICATE-----\n".into(),
        format!("{pem}{}", certified.signing_key.serialize_pem()),
        pem.repeat(1000),
    ] {
        let start: String = invalid.chars().take(60).collect();
        assert!(save(invalid).await.is_err(), "{start}");
        assert_eq!(manager.settings().await.unwrap().ca_pem, None);
    }
    save(pem.repeat(2)).await.unwrap();
    let saved = manager.settings().await.unwrap().ca_pem;
    assert_eq!(saved, Some(pem.repeat(2)));
    save(" \n".into()).await.unwrap();
    assert_eq!(manager.settings().await.unwrap().ca_pem, None);
    manager.shutdown().await;
}

/// Progress advances in steps: the measurement needs much more than one of them.
const SLOW: u64 = 256 * 1024;

/// Bytes per second of all the downloads together, after the change settles.
async fn speed(manager: &Manager, ids: &[i64]) -> u64 {
    let total = async || {
        let mut total = 0;
        for id in ids {
            let download = manager.get(*id).await.unwrap();
            assert_eq!(download.status, Status::Running);
            total += download.downloaded_bytes;
        }
        total
    };
    // What arrived before the change is still in the buffers and counts after it.
    sleep(Duration::from_secs(2)).await;
    let (before, start) = (total().await, std::time::Instant::now());
    sleep(Duration::from_secs(2)).await;
    ((total().await - before) as f64 / start.elapsed().as_secs_f64()) as u64
}

/// Up to twice the cap: on Windows, a write far into the preallocated file waits while NTFS
/// zero-fills the gap, and the download catches up in a burst inside the measured window.
/// Uncapped downloads still run several times faster than this bound.
#[track_caller]
fn assert_limited(speed: u64, limit: u64) {
    assert!((limit / 2..limit * 2).contains(&speed), "{speed} B/s");
}

/// The files are large enough that no download finishes while uncapped: at most 8 connections
/// of one 16 KiB block per 5 ms each, for the ~8 s a download runs without a cap in a test.
async fn add_running(manager: &Manager, bench: &Bench, names: [&str; 2]) -> [i64; 2] {
    let mut ids = [0; 2];
    for (id, name) in ids.iter_mut().zip(names) {
        let url = bench.server.url(512 * MIB, 5, name);
        *id = add(manager, new(url)).await.id;
        wait_bytes(manager, *id, 1).await;
    }
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn queue_limit_is_shared_and_changes_while_running() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    set_queue(&manager, |queue| {
        queue.max_concurrent = 4;
        queue.speed_limit = Some(SLOW);
    })
    .await;
    let ids = add_running(&manager, &bench, ["one.bin", "two.bin"]).await;
    assert_limited(speed(&manager, &ids).await, SLOW);
    // Alone, it uses the whole cap, not the share of one slot.
    manager.pause(ids[1]).await.unwrap();
    assert_limited(speed(&manager, &ids[..1]).await, SLOW);
    let requests = bench.server.requests("one.bin").len();
    set_queue(&manager, |queue| queue.speed_limit = None).await;
    assert!(speed(&manager, &ids[..1]).await > 2 * SLOW);

    manager.set_limits(ids[0], None, Some(SLOW)).await.unwrap();
    assert_limited(speed(&manager, &ids[..1]).await, SLOW);
    manager.set_limits(ids[0], None, None).await.unwrap();
    assert!(speed(&manager, &ids[..1]).await > 2 * SLOW);
    // Nothing was restarted.
    assert_eq!(bench.server.requests("one.bin").len(), requests);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn global_limit_and_queue_change_apply_while_running() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let slow = Queue {
        id: 0,
        name: "Slow".into(),
        speed_limit: Some(SLOW),
        ..manager.queues().await.unwrap().remove(0)
    };
    let slow = manager.save_queue(slow).await.unwrap();
    let ids = add_running(&manager, &bench, ["one.bin", "two.bin"]).await;
    let requests = bench.server.requests(".bin").len();
    assert!(speed(&manager, &ids).await > 2 * SLOW);

    for id in ids {
        manager.move_to_queue(id, slow).await.unwrap();
    }
    assert_limited(speed(&manager, &ids).await, SLOW);
    // In different queues, only the global cap limits the total.
    manager.move_to_queue(ids[0], DEFAULT_QUEUE).await.unwrap();
    assert!(speed(&manager, &ids[..1]).await > 2 * SLOW);
    let set_total = async |limit| {
        let settings = Settings {
            total_speed_limit: limit,
            ..manager.settings().await.unwrap()
        };
        manager.save_settings(settings).await.unwrap();
    };
    set_total(Some(SLOW)).await;
    assert_limited(speed(&manager, &ids).await, SLOW);
    set_total(None).await;
    // Deleting the queue moves the downloads to the main one, which has no cap.
    manager.delete_queue(slow).await.unwrap();
    assert!(speed(&manager, &ids[1..]).await > 2 * SLOW);
    assert_eq!(bench.server.requests(".bin").len(), requests);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_trust_the_saved_root_certificate() {
    use tokio_rustls::{TlsAcceptor, rustls};

    let bench = Bench::new().await;
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key.into())
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(stream) = acceptor.accept(stream).await {
                    serve(stream, Arc::default()).await;
                }
            });
        }
    });

    let manager = bench.open().await;
    let url = format!("https://localhost:{port}/1000/0/tls.bin");
    let id = add(&manager, new(url)).await.id;
    wait(&manager, id, Status::Failed).await;
    // The existing client must not stay in use.
    let settings = Settings {
        ca_pem: Some(certified.cert.pem()),
        ..manager.settings().await.unwrap()
    };
    manager.save_settings(settings).await.unwrap();
    manager.resume(id).await.unwrap();
    until("completed", async || {
        manager.get(id).await.unwrap().status == Status::Completed
    })
    .await;
    bench.check("tls.bin", 1000);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_request_returns_the_same_download() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let mut events = manager.subscribe();
    let calls = (0..16).map(|_| {
        let (manager, new) = (manager.clone(), request(&bench, "a"));
        tokio::spawn(async move { manager.add(new).await.unwrap() })
    });
    let (mut created, mut repeated) = (Vec::new(), Vec::new());
    for call in calls.collect::<Vec<_>>() {
        match call.await.unwrap() {
            Added::Created(download) => created.push(download.id),
            added => repeated.push(existing(added)),
        }
    }
    assert_eq!(created.len(), 1);
    assert_eq!(repeated, [created[0]; 15]);
    let mut announced = 0;
    while let Ok(event) = events.try_recv() {
        announced += usize::from(matches!(event, Event::DownloadAdded { .. }));
    }
    assert_eq!(announced, 1);
    // Without an id, or with another one, the same URL is a new request.
    let other = NewDownload {
        request_id: None,
        ..request(&bench, "a")
    };
    add(&manager, other.clone()).await;
    add(&manager, other).await;
    manager.shutdown().await;

    let manager = bench.open().await;
    // Only the id counts: on a resend, the cookies may even have become too large.
    let mut changed = request(&bench, "a");
    changed.credentials.password = Some("x".repeat(200_000));
    assert_eq!(existing(manager.add(changed).await.unwrap()), created[0]);
    assert_eq!(manager.list().await.unwrap().len(), 3);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_request_does_not_take_the_id() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    for invalid in [
        new("nothing".into()),
        // Only rejected inside the transaction.
        NewDownload {
            queue_id: Some(99),
            ..request(&bench, "a")
        },
    ] {
        let invalid = NewDownload {
            request_id: Some("a".into()),
            ..invalid
        };
        assert!(manager.add(invalid).await.is_err());
    }
    for id in [String::new(), "a".repeat(65)] {
        assert!(manager.add(request(&bench, &id)).await.is_err());
    }
    add(&manager, request(&bench, "a")).await;
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn request_is_remembered_after_completion_and_removal() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let removed = async |id: &str| {
        let added = manager.add(request(&bench, id)).await.unwrap();
        assert!(matches!(added, Added::Removed), "{id}");
    };
    let id = add(&manager, request(&bench, "a")).await.id;
    manager.resume(id).await.unwrap();
    wait(&manager, id, Status::Completed).await;
    assert_eq!(
        existing(manager.add(request(&bench, "a")).await.unwrap()),
        id
    );
    manager.clear_history().await.unwrap();
    removed("a").await;

    let id = add(&manager, request(&bench, "b")).await.id;
    manager.remove(id, true).await.unwrap();
    removed("b").await;
    assert!(manager.list().await.unwrap().is_empty());
    manager.shutdown().await;

    let manager = bench.open().await;
    let added = manager.add(request(&bench, "b")).await.unwrap();
    assert_eq!(
        serde_json::to_value(added).unwrap(),
        serde_json::json!({"result": "removed"})
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn old_requests_are_forgotten() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let id = add(&manager, request(&bench, "a")).await.id;
    manager.remove(id, true).await.unwrap();
    bench.advance(TimeDelta::days(29));
    let added = manager.add(request(&bench, "a")).await.unwrap();
    assert!(matches!(added, Added::Removed));
    bench.advance(TimeDelta::days(2));
    add(&manager, request(&bench, "a")).await;
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_skips_repeated_items_and_is_atomic() {
    let bench = Bench::new().await;
    let manager = bench.open_with(Arc::new(BrokenVault)).await;
    let first = add(&manager, request(&bench, "a")).await.id;
    let batch = |ids: &[&str]| -> Vec<_> { ids.iter().map(|id| request(&bench, id)).collect() };

    let mut invalid = batch(&["a", "b", "c"]);
    invalid[2].queue_id = Some(99);
    let mut events = manager.subscribe();
    assert!(manager.add_batch(invalid).await.is_err());
    assert!(events.try_recv().is_err());
    assert_eq!(manager.list().await.unwrap().len(), 1);

    let mut items = batch(&["b", "a", "c", "b"]);
    for item in &mut items {
        item.url += "?t=1";
    }
    let results = manager.add_batch(items).await.unwrap();
    let [Added::Created(b), a, Added::Created(c), again] =
        <[_; 4]>::try_from(results).unwrap_or_else(|_| panic!("one result per item"))
    else {
        panic!("\"b\" and \"c\" are new");
    };
    assert_eq!(existing(a), first);
    assert_eq!(existing(again), b.id);
    let ids: Vec<i64> = manager.list().await.unwrap().iter().map(|d| d.id).collect();
    assert_eq!(ids, [first, b.id, c.id]);
    // The unavailable keychain is reported once, not per item.
    let mut warnings = 0;
    while let Ok(event) = events.try_recv() {
        warnings += usize::from(matches!(event, Event::VaultUnavailable { .. }));
    }
    assert_eq!(warnings, 1);
    assert!(manager.add_batch(Vec::new()).await.unwrap().is_empty());
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn media_options_survive_reopening() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let options = MediaOptions {
        subtitles: vec!["pt".into()],
        max_live_seconds: Some(60),
        ..MediaOptions::default()
    };
    let media = NewDownload {
        paused: true,
        media: Some(options.clone()),
        ..new(bench.server.url(10, 0, "playlist.m3u8"))
    };
    let media = add(&manager, media).await;
    let plain = add(&manager, request(&bench, "plain")).await;
    assert_eq!(media.media.as_ref(), Some(&options));
    assert!(plain.media.is_none());
    assert!(matches!(
        manager.finish(media.id).await,
        Err(Error::Invalid(_))
    ));
    manager.shutdown().await;

    let manager = bench.open().await;
    assert_eq!(manager.get(media.id).await.unwrap().media, Some(options));
    assert!(manager.get(plain.id).await.unwrap().media.is_none());
    manager.shutdown().await;
}

#[tokio::test]
async fn relative_folder_stays_inside_the_default() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let url = bench.server.url(10, 0, "relative.bin");
    let relative = NewDownload {
        paused: true,
        directory: Some("Tracks/Movies".into()),
        ..new(url.clone())
    };
    let download = add(&manager, relative).await;
    assert_eq!(
        PathBuf::from(&download.directory),
        bench.out().join("Tracks").join("Movies")
    );

    let absolute = bench.directory.0.join("other");
    let fixed = NewDownload {
        paused: true,
        directory: Some(absolute.to_str().unwrap().into()),
        ..new(bench.server.url(10, 0, "absolute.bin"))
    };
    assert_eq!(
        PathBuf::from(add(&manager, fixed).await.directory),
        absolute
    );

    let escape = NewDownload {
        directory: Some("../outside".into()),
        ..new(bench.server.url(10, 0, "outside.bin"))
    };
    assert!(manager.add(escape).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn batches_with_the_same_key_share_a_group() {
    let bench = Bench::new().await;
    let manager = bench.open().await;
    let grouped = |id: &str, key: Option<&str>| NewDownload {
        group: Some(NewGroup {
            name: " Chapter\n5 ".into(),
            key: key.map(Into::into),
        }),
        ..request(&bench, id)
    };
    let created = |results: Vec<Added>| -> Vec<Download> {
        results
            .into_iter()
            .map(|added| match added {
                Added::Created(download) => download,
                _ => panic!("should have created"),
            })
            .collect()
    };
    let key = "0b7c1f52-6d0e-4c5e-9a39-5f1d2c3b4a59";
    let first = created(
        manager
            .add_batch(vec![grouped("a", Some(key)), grouped("b", Some(key))])
            .await
            .unwrap(),
    );
    let second = created(
        manager
            .add_batch(vec![grouped("c", Some(key))])
            .await
            .unwrap(),
    );
    let group = first[0].group_id.expect("has a group");
    assert_eq!(first[1].group_id, Some(group));
    assert_eq!(second[0].group_id, Some(group));
    assert_eq!(first[0].group_name.as_deref(), Some("Chapter 5"));

    // Without a key: a new group per batch.
    let other = created(
        manager
            .add_batch(vec![grouped("d", None), grouped("e", None)])
            .await
            .unwrap(),
    );
    assert_eq!(other[0].group_id, other[1].group_id);
    assert_ne!(other[0].group_id, Some(group));
    let plain = add(&manager, request(&bench, "f")).await;
    assert_eq!(plain.group_id, None);

    // A video from the same batch arrives alone (addMedia) with the key: it joins the group.
    let single = add(&manager, grouped("m", Some(key))).await;
    assert_eq!(single.group_id, Some(group));
    manager.remove(single.id, true).await.unwrap();

    let invalid = NewDownload {
        group: Some(NewGroup {
            name: "x".into(),
            key: Some("invalid key".into()),
        }),
        ..request(&bench, "g")
    };
    assert!(manager.add(invalid).await.is_err());

    // The group goes away with its last item: the same key creates another one.
    for download in first.iter().chain(&second) {
        manager.remove(download.id, true).await.unwrap();
    }
    let again = created(
        manager
            .add_batch(vec![grouped("h", Some(key))])
            .await
            .unwrap(),
    );
    assert_ne!(again[0].group_id, Some(group));
    manager.shutdown().await;
}
