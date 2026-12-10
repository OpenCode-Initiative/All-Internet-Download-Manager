//! Running a download: options, progress and publishing the finished file.

use crate::manager::Shared;
use crate::store::{Record, Sample};
use crate::types::*;
use crate::vault::Field;
use crate::{Error, Result};
use aidm_core::header::{self, HeaderMap, HeaderName, HeaderValue};
use aidm_core::{CancellationToken, DownloadRequest, HttpClient, Outcome, Progress, Url};
use aidm_media::{MediaProgress, MediaRequest};
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior, interval};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);

pub(crate) struct Done {
    pub name: String,
    pub size: u64,
    /// Media work folder, deleted once the result is in the database.
    pub temporary: Option<PathBuf>,
}

pub(crate) async fn run(
    shared: Arc<Shared>,
    record: Record,
    cancel: CancellationToken,
    finish: CancellationToken,
) -> Result<Done> {
    if record.download.media.is_some() {
        return run_media(shared, record, cancel, finish).await;
    }
    let mut tracker = Tracker::new(&record);
    let id = record.download.id;
    let record = shared
        .blocking(move |shared| shared.store.restage(id))
        .await?;
    let prepared = shared
        .blocking(move |shared| {
            if let Some(done) = recover(shared, &record)? {
                return Ok(Err(done));
            }
            prepare(shared, &record).map(Ok)
        })
        .await?;
    let (client, request) = match prepared {
        Ok(ready) => ready,
        Err(done) => return Ok(done),
    };

    let (sender, progress) = watch::channel(Progress::default());
    let mut engine = tokio::spawn(aidm_core::download(client, request, sender, cancel.clone()));
    let mut tick = interval(SAMPLE_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let result = loop {
        tokio::select! {
            result = &mut engine => break result,
            _ = tick.tick() => {
                let current = progress.borrow().clone();
                if let Err(error) = tracker.observe(&shared, current, None).await {
                    // Waits for the engine to release the files before returning the error.
                    cancel.cancel();
                    let _ = engine.await;
                    return Err(error);
                }
            }
        }
    };
    let result =
        result.map_err(|_| std::io::Error::other("the download task ended without a response"))?;
    let last = progress.borrow().clone();
    tracker.observe(&shared, last, result.as_ref().ok()).await?;
    let outcome = result?;
    shared
        .blocking(move |shared| publish(shared, id, &outcome.path))
        .await
}

struct Tracker {
    id: i64,
    pinned: bool,
    /// Progress saved by the previous run.
    saved: u64,
    seen: Option<u64>,
    received: u64,
    speed: f64,
    last: Instant,
}

impl Tracker {
    fn new(record: &Record) -> Self {
        Self {
            id: record.download.id,
            pinned: record.download.file_name.is_some(),
            saved: record.download.downloaded_bytes,
            seen: None,
            received: 0,
            speed: 0.0,
            last: Instant::now(),
        }
    }

    async fn observe(
        &mut self,
        shared: &Arc<Shared>,
        progress: Progress,
        outcome: Option<&Outcome>,
    ) -> Result<()> {
        let id = self.id;
        if !self.pinned && !progress.file_name.is_empty() {
            let name = progress.file_name.clone();
            shared
                .blocking(move |shared| shared.change(|store| store.pin_name(id, &name)))
                .await?;
            self.pinned = true;
        }
        if progress.total.is_none() && progress.downloaded == 0 && outcome.is_none() {
            return Ok(());
        }

        let downloaded = outcome.map_or(progress.downloaded, |outcome| outcome.size);
        let before = self.seen.unwrap_or(if progress.segments.is_empty() {
            0
        } else {
            self.saved.min(downloaded)
        });
        // If the value dropped, the engine restarted from zero.
        let mut delta = downloaded.checked_sub(before).unwrap_or(downloaded);
        if let Some(outcome) = outcome {
            let transferred = outcome.size - outcome.resumed_from;
            delta = delta.max(transferred.saturating_sub(self.received));
        }
        self.received += delta;

        let elapsed = self.last.elapsed().as_secs_f64().max(0.001);
        self.last = Instant::now();
        let current = delta as f64 / elapsed;
        self.speed = if self.speed == 0.0 {
            current
        } else {
            self.speed * 0.7 + current * 0.3
        };

        let total = outcome.map(|outcome| outcome.size).or(progress.total);
        let http_version = progress.version.map(|version| format!("{version:?}"));
        if self.seen != Some(downloaded) || outcome.is_some() {
            self.seen = Some(downloaded);
            let sample = Sample {
                downloaded,
                total,
                http_version: http_version.clone(),
                received: delta,
            };
            let exhausted = shared
                .blocking(move |shared| shared.store.sample(id, &sample, shared.now()))
                .await?;
            if exhausted {
                shared.wake.notify_one();
            }
        }
        shared.emit(Event::Progress {
            id,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed: self.speed as u64,
            segments: progress
                .segments
                .iter()
                .map(|segment| SegmentProgress {
                    start: segment.start,
                    position: segment.position,
                    end: segment.end,
                })
                .collect(),
            http_version,
            media: None,
        });
        Ok(())
    }
}

/// Address, headers and client of a download, with the rules applied.
pub(crate) struct Access {
    pub client: Arc<HttpClient>,
    pub url: Url,
    pub headers: HeaderMap,
    pub auth: Option<(String, String)>,
    pub connections: usize,
    pub settings: Settings,
}

/// Precedence: download, server rule and global settings.
fn prepare(shared: &Shared, record: &Record) -> Result<(Arc<HttpClient>, DownloadRequest)> {
    let access = access(shared, record)?;
    let download = &record.download;
    if download.file_name.is_none() {
        // Without the name there is no way to find the partial data again.
        remove_dir(&record.staging)?;
    }
    aidm_core::file::create_hidden_dir(&record.staging)?;
    let mut request = DownloadRequest::new(access.url, &record.staging);
    request.file_name = download.file_name.clone();
    request.headers = access.headers;
    request.auth = access.auth;
    request.connections = access.connections;
    request.limiters = vec![shared.limits.start(&shared.store, download.id)?];
    request.sha256 = download.sha256.as_deref().map(parse_sha256).transpose()?;
    request.max_retries = access.settings.max_retries;
    Ok((access.client, request))
}

pub(crate) fn access(shared: &Shared, record: &Record) -> Result<Access> {
    let download = &record.download;
    let credentials: Credentials = match &record.secret {
        Some(sealed) => {
            let json = shared.open(Field::Credentials(download.id), sealed)?;
            serde_json::from_str(&json).map_err(|_| Error::MissingSecret)?
        }
        None => Credentials::default(),
    };
    let url = match &record.url_secret {
        Some(sealed) => Url::parse(&shared.open(Field::Url(download.id), sealed)?),
        None => Url::parse(&download.url),
    }
    .map_err(|_| Error::Invalid("invalid URL"))?;
    resolve(
        shared,
        url,
        credentials,
        download.connections,
        download.protocol,
    )
}

/// Applies the server rule and the settings to an address.
pub(crate) fn resolve(
    shared: &Shared,
    url: Url,
    credentials: Credentials,
    connections: Option<u32>,
    protocol: Option<Protocol>,
) -> Result<Access> {
    let (settings, proxy_secret) = shared.store.settings()?;
    let found = best_rule(shared.store.rules()?, url.host_str().unwrap_or_default());
    let rule = found.as_ref().map(|found| &found.rule);

    let mut headers = HeaderMap::new();
    for Header { name, value } in &credentials.headers {
        let (Ok(name), Ok(mut value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) else {
            continue;
        };
        // These belong to the connection, which is not the browser's.
        if [
            header::HOST,
            header::CONNECTION,
            header::CONTENT_LENGTH,
            header::TRANSFER_ENCODING,
        ]
        .contains(&name)
        {
            continue;
        }
        value.set_sensitive(true);
        headers.append(name, value);
    }
    let user_agent = rule
        .and_then(|rule| rule.user_agent.as_ref())
        .or(settings.user_agent.as_ref());
    if let Some(value) = user_agent.and_then(|value| HeaderValue::from_str(value).ok())
        && !headers.contains_key(header::USER_AGENT)
    {
        headers.insert(header::USER_AGENT, value);
    }

    let auth = if headers.contains_key(header::AUTHORIZATION) {
        None
    } else if credentials.username.is_some() || credentials.password.is_some() {
        Some((
            credentials.username.unwrap_or_default(),
            credentials.password.unwrap_or_default(),
        ))
    } else if let Some(found) = &found
        && let Some(username) = &found.rule.username
    {
        let password = match &found.secret {
            Some(sealed) => shared.open(Field::Rule(found.rule.id), sealed)?,
            None => String::new(),
        };
        Some((username.clone(), password))
    } else {
        None
    };

    let connections = connections
        .or(rule.and_then(|rule| rule.connections))
        .unwrap_or(settings.connections) as usize;
    let protocol = protocol
        .or(rule.and_then(|rule| rule.protocol))
        .unwrap_or(settings.protocol);
    let proxy = match proxy_secret {
        Some(sealed) => Some(shared.open(Field::Proxy, &sealed)?),
        None => settings.proxy.clone(),
    };
    let client = shared
        .clients
        .get(protocol, proxy, settings.no_proxy, settings.ca_pem.clone())?;
    Ok(Access {
        client,
        url,
        headers,
        auth,
        connections,
        settings,
    })
}

pub(crate) fn parse_sha256(text: &str) -> Result<[u8; 32]> {
    let invalid = || Error::Invalid("invalid SHA-256");
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut hash = [0; 32];
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).map_err(|_| invalid())?;
    }
    Ok(hash)
}

/// Finishes what a crash interrupted between the end of the engine and the database record.
fn recover(shared: &Shared, record: &Record) -> Result<Option<Done>> {
    let Some(name) = &record.download.file_name else {
        return Ok(None);
    };
    let ready = record.staging.join(name);
    let has_partial = record.staging.join(format!("{name}.aidmpart")).exists();
    if ready.is_file() {
        if has_partial {
            // Name reserved by the engine, still without the content.
            fs::remove_file(&ready)?;
            return Ok(None);
        }
        if let Some(reserved) = &record.publishing {
            let path = Path::new(&record.download.directory).join(reserved);
            if fs::symlink_metadata(&path).is_ok_and(|data| data.is_file() && data.len() == 0) {
                fs::remove_file(path)?;
            }
        }
        return publish(shared, record.download.id, &ready).map(Some);
    }
    if !has_partial
        && let (Some(name), Some(size)) = (&record.publishing, record.download.total_bytes)
        && fs::symlink_metadata(Path::new(&record.download.directory).join(name))
            .is_ok_and(|data| data.is_file() && data.len() == size)
    {
        remove_dir(&record.staging)?;
        return Ok(Some(Done {
            name: name.clone(),
            size,
            temporary: None,
        }));
    }
    Ok(None)
}

/// Moves to the destination folder without overwriting anything.
fn publish(shared: &Shared, id: i64, source: &Path) -> Result<Done> {
    publish_as(shared, id, source, None)
}

/// Like [`publish`], with the chosen name instead of the one yt-dlp produced. The
/// extension is always the one of the produced file.
fn publish_as(shared: &Shared, id: i64, source: &Path, chosen: Option<&str>) -> Result<Done> {
    let record = shared.store.record(id)?;
    let directory = Path::new(&record.download.directory);
    fs::create_dir_all(directory)?;
    let size = fs::metadata(source)?.len();
    let mut wanted = source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if let Some(chosen) = chosen.map(str::trim).filter(|c| !c.is_empty()) {
        let extension = source
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = match chosen.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && ext.eq_ignore_ascii_case(&extension) => stem,
            _ => chosen,
        };
        wanted = if extension.is_empty() {
            stem.to_owned()
        } else {
            format!("{stem}.{extension}")
        };
    }
    let (name, target) = reserve(directory, &wanted)?;
    let moving = || {
        shared.emit(Event::Progress {
            id,
            downloaded_bytes: size,
            total_bytes: Some(size),
            speed: 0,
            segments: Vec::new(),
            http_version: None,
            media: Some(MediaStatus {
                stage: aidm_media::MediaStage::Moving,
                segments_done: 0,
                segments_total: 0,
                recorded_seconds: 0,
            }),
        });
    };
    let moved = shared
        .store
        .set_publishing(id, &name, size)
        .and_then(|()| Ok(aidm_core::file::move_file(source, &target, moving)?));
    if let Err(error) = moved {
        let _ = fs::remove_file(&target);
        return Err(error);
    }
    if let Err(error) = remove_dir(&record.staging) {
        tracing::warn!(%error, "could not delete the partial folder");
    }
    Ok(Done {
        name,
        size,
        temporary: None,
    })
}

/// Creates the empty file, so two downloads never pick the same name.
fn reserve(directory: &Path, wanted: &str) -> Result<(String, PathBuf)> {
    let (stem, extension) = match wanted.rfind('.') {
        Some(dot) if dot > 0 => wanted.split_at(dot),
        _ => (wanted, ""),
    };
    for index in 0..10_000 {
        let name = match index {
            0 => wanted.to_owned(),
            _ => format!("{stem} ({index}){extension}"),
        };
        let path = directory.join(&name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok((name, path)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(std::io::Error::from(ErrorKind::AlreadyExists).into())
}

pub(crate) fn remove_dir(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

enum Start {
    Ready(Arc<HttpClient>, Box<MediaRequest>),
    Done(Done),
}

/// Runs an HLS or DASH stream. The work folder is saved as soon as it
/// appears: after a restart, a finished result is reused without the network.
async fn run_media(
    shared: Arc<Shared>,
    record: Record,
    cancel: CancellationToken,
    finish: CancellationToken,
) -> Result<Done> {
    let id = record.download.id;
    let record = shared
        .blocking(move |shared| shared.store.restage(id))
        .await?;
    let mut saved_temporary = record.temporary.clone();
    let options = record.download.media.clone().unwrap_or_default();
    if let Some(format) = options.page_format.clone() {
        return run_page(shared, record, format, options.page_output, cancel).await;
    }
    let start = shared
        .blocking(move |shared| {
            let access = access(shared, &record)?;
            let directory = PathBuf::from(&record.download.directory);
            fs::create_dir_all(&directory)?;
            let mut request = MediaRequest::new(access.url, directory);
            request.file_name = record.download.file_name.clone();
            request.headers = access.headers;
            request.auth = access.auth;
            request.options = options;
            request.connections = access.connections;
            request.max_retries = access.settings.max_retries;
            request.ffmpeg = access.settings.ffmpeg.map(PathBuf::from);
            request.limiters = vec![shared.limits.start(&shared.store, id)?];
            // Older work folders in the destination are still honored.
            aidm_core::file::create_hidden_dir(&record.staging)?;
            request.work_root = Some(record.staging.clone());
            if let Some(temporary) = &record.temporary
                && let Some(outcome) = aidm_media::finished(&request, temporary)?
            {
                return Ok(Start::Done(media_done(outcome)));
            }
            Ok(Start::Ready(access.client, Box::new(request)))
        })
        .await?;
    let (client, request) = match start {
        Start::Ready(client, request) => (client, *request),
        Start::Done(done) => return Ok(done),
    };

    let (sender, progress) = watch::channel(MediaProgress::default());
    let mut engine = media_engine(client, request, sender, cancel, finish);
    let mut tracker = MediaTracker::new(id);
    let mut tick = interval(SAMPLE_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let result = loop {
        tokio::select! {
            result = &mut engine => break result,
            _ = tick.tick() => {
                let current = progress.borrow().clone();
                if current.temporary != saved_temporary
                    && let Some(path) = current.temporary.clone()
                {
                    let stored = path.clone();
                    shared
                        .blocking(move |shared| shared.store.set_temporary(id, Some(&stored)))
                        .await?;
                    saved_temporary = Some(path);
                }
                tracker.observe(&shared, current, None).await?;
            }
        }
    };
    let result =
        result.map_err(|_| std::io::Error::other("the media task ended without a response"))?;
    let last = progress.borrow().clone();
    let outcome = result?;
    tracker.observe(&shared, last, Some(outcome.size)).await?;
    Ok(media_done(outcome))
}

/// Web page video through yt-dlp. It downloads into the download's partial folder
/// (the `.part` files stay there and it resumes from them); at the end the file goes
/// to the destination under a free name, such as "Video (1).mp4", never overwriting another.
async fn run_page(
    shared: Arc<Shared>,
    record: Record,
    format: String,
    output: Option<String>,
    cancel: CancellationToken,
) -> Result<Done> {
    let id = record.download.id;
    let chosen = record.download.file_name.clone();
    let request = shared
        .blocking(move |shared| {
            let access = access(shared, &record)?;
            // "Artist - Title", as in Spotify tracks.
            let tags = record
                .download
                .file_name
                .as_deref()
                .filter(|_| aidm_media::audio_only(&format))
                .and_then(|name| name.split_once(" - "))
                .map(|(artist, title)| {
                    (
                        aidm_media::from_file_name(artist.trim()),
                        aidm_media::from_file_name(title.trim()),
                    )
                })
                .filter(|(artist, title)| !artist.is_empty() && !title.is_empty());
            aidm_core::file::create_hidden_dir(&record.staging)?;
            // Without a choice in the download, the settings default applies.
            let output = output.unwrap_or_else(|| {
                if aidm_media::audio_only(&format) {
                    access.settings.page_audio_output.clone()
                } else {
                    access.settings.page_video_output.clone()
                }
            });
            Ok(aidm_media::PageRequest {
                url: access.url,
                output: Some(output),
                format,
                directory: record.staging.clone(),
                yt_dlp: access.settings.yt_dlp.map(PathBuf::from),
                ffmpeg: access.settings.ffmpeg.map(PathBuf::from),
                tags,
            })
        })
        .await?;
    let (sender, progress) = watch::channel(MediaProgress::default());
    let mut engine =
        on_own_thread(
            move || async move { aidm_media::download_page(request, sender, cancel).await },
        );
    let mut tracker = MediaTracker::new(id);
    let mut tick = interval(SAMPLE_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let result = loop {
        tokio::select! {
            result = &mut engine => break result,
            _ = tick.tick() => {
                let current = progress.borrow().clone();
                tracker.observe(&shared, current, None).await?;
            }
        }
    };
    let result = result.map_err(|_| std::io::Error::other("yt-dlp ended without a response"))?;
    let last = progress.borrow().clone();
    let outcome = result?;
    tracker.observe(&shared, last, Some(outcome.size)).await?;
    shared
        .blocking(move |shared| publish_as(shared, id, &outcome.path, chosen.as_deref()))
        .await
}

type MediaResult = aidm_media::Result<aidm_media::MediaOutcome>;

fn media_engine(
    client: Arc<HttpClient>,
    request: MediaRequest,
    sender: watch::Sender<MediaProgress>,
    cancel: CancellationToken,
    finish: CancellationToken,
) -> tokio::sync::oneshot::Receiver<MediaResult> {
    on_own_thread(move || async move {
        aidm_media::download_media(&client, request, sender, cancel, finish).await
    })
}

/// Runs the future on its own thread with a single-threaded runtime. Futures from
/// `aidm-media` cannot be proven `Send` (higher-ranked lifetimes, a compiler
/// limitation), so they cannot go to `tokio::spawn` or to a Tauri task. If the
/// thread cannot be created, the receiver closes without a response.
pub(crate) fn on_own_thread<F, Fut>(make: F) -> tokio::sync::oneshot::Receiver<Fut::Output>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future,
    Fut::Output: Send + 'static,
{
    let (reply, result) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("aidm-media".into())
        .spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    let _ = reply.send(runtime.block_on(make()));
                }
                Err(error) => tracing::warn!(%error, "failed to create the media runtime"),
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "failed to create the media thread");
    }
    result
}

fn media_done(outcome: aidm_media::MediaOutcome) -> Done {
    Done {
        name: outcome
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        size: outcome.size,
        temporary: Some(outcome.temporary),
    }
}

/// The quota uses `received`, which restarts on every run. `bytes` is only displayed.
struct MediaTracker {
    id: i64,
    received: u64,
    speed: f64,
    last: Instant,
}

impl MediaTracker {
    fn new(id: i64) -> Self {
        Self {
            id,
            received: 0,
            speed: 0.0,
            last: Instant::now(),
        }
    }

    async fn observe(
        &mut self,
        shared: &Arc<Shared>,
        progress: MediaProgress,
        size: Option<u64>,
    ) -> Result<()> {
        let id = self.id;
        let delta = progress.received.saturating_sub(self.received);
        self.received = self.received.max(progress.received);
        let elapsed = self.last.elapsed().as_secs_f64().max(0.001);
        self.last = Instant::now();
        let current = delta as f64 / elapsed;
        self.speed = if self.speed == 0.0 {
            current
        } else {
            self.speed * 0.7 + current * 0.3
        };
        let downloaded = size.unwrap_or(progress.bytes);
        let total = size.or(progress.total);
        let sample = Sample {
            downloaded,
            total,
            http_version: None,
            received: delta,
        };
        let exhausted = shared
            .blocking(move |shared| shared.store.sample(id, &sample, shared.now()))
            .await?;
        if exhausted {
            shared.wake.notify_one();
        }
        shared.emit(Event::Progress {
            id,
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed: self.speed as u64,
            segments: Vec::new(),
            http_version: None,
            media: Some(MediaStatus {
                stage: progress.stage,
                segments_done: progress.segments_done,
                segments_total: progress.segments_total,
                recorded_seconds: progress.recorded_seconds,
            }),
        });
        Ok(())
    }
}
