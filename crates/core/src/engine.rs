//! Coordinates network, segments, disk, and resumption.

use crate::file::{self, OutputFile};
use crate::segment::{Segment, SegmentPlanner};
use crate::state::{Identity, State};
use crate::transport::{Route, check_status, text};
use crate::{Error, HttpClient, Limiter, Result, name};
use bytes::Bytes;
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Response, StatusCode, Url, Version};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::{Instant, interval, sleep};
use tokio_util::sync::CancellationToken;

const BUFFER: usize = 256 * 1024;
const FLUSH_INTERVAL: Duration = Duration::from_millis(500);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct DownloadRequest {
    pub url: Url,
    pub directory: PathBuf,
    /// Overrides the name suggested by the server.
    pub file_name: Option<String>,
    pub headers: HeaderMap,
    /// User name and password for basic authentication.
    pub auth: Option<(String, String)>,
    pub connections: usize,
    pub min_segment: u64,
    /// All of them apply. The same limiter can serve several downloads.
    pub limiters: Vec<Arc<Limiter>>,
    pub sha256: Option<[u8; 32]>,
    /// Consecutive retries without any progress.
    pub max_retries: u32,
    /// Ignores saved progress.
    pub restart: bool,
    /// Folder for the partial file and its state. Without it, they sit next to
    /// the destination. At the end, the file moves to `directory` (copied if it
    /// is on another volume), and the folder is removed if left empty. An
    /// existing partial next to the destination keeps being used until the end.
    pub work_dir: Option<PathBuf>,
}

impl DownloadRequest {
    pub fn new(url: Url, directory: impl Into<PathBuf>) -> Self {
        Self {
            url,
            directory: directory.into(),
            file_name: None,
            headers: HeaderMap::new(),
            auth: None,
            connections: 8,
            min_segment: 1024 * 1024,
            limiters: Vec::new(),
            sha256: None,
            max_retries: 5,
            restart: false,
            work_dir: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub file_name: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub segments: Vec<Segment>,
    /// Version of the most recent response.
    pub version: Option<Version>,
    /// The finished file is being copied to the destination on another volume.
    pub moving: bool,
}

#[derive(Debug)]
pub struct Outcome {
    pub path: PathBuf,
    pub size: u64,
    /// Bytes reused from a previous run.
    pub resumed_from: u64,
    pub version: Version,
}

enum Probe {
    Ranged {
        identity: Identity,
        /// After redirects.
        url: Url,
    },
    /// The server ignored `Range`: the response already holds the whole file.
    Stream(Response),
    Empty,
}

struct Context {
    client: Arc<HttpClient>,
    request: DownloadRequest,
    stop: CancellationToken,
    progress: watch::Sender<Progress>,
}

struct Body {
    response: Response,
    /// Received, but not yet released by the limiters.
    pending: Bytes,
}

struct Plan {
    planner: SegmentPlanner,
    workers: usize,
}

struct Job {
    context: Arc<Context>,
    identity: Identity,
    routes: Vec<Route>,
    /// Where the redirects of the request URL lead. Segments go straight to it,
    /// with the token it may carry; refused, it is fetched again.
    target: Mutex<Url>,
    file: Arc<OutputFile>,
    plan: Mutex<Plan>,
}

/// Downloads a file. If it is cancelled or fails, progress is saved when the
/// server allows resuming.
pub async fn download(
    client: Arc<HttpClient>,
    request: DownloadRequest,
    progress: watch::Sender<Progress>,
    cancel: CancellationToken,
) -> Result<Outcome> {
    if !matches!(request.url.scheme(), "http" | "https") {
        return Err(Error::InvalidOption(
            "the URL must use http or https".into(),
        ));
    }
    if request.connections == 0 {
        return Err(Error::InvalidOption("use at least one connection".into()));
    }
    let context = Arc::new(Context {
        client,
        request,
        stop: cancel.child_token(),
        progress,
    });
    // If this future is dropped, the tasks stop too.
    let _guard = context.stop.clone().drop_guard();

    let (probe, suggested, content_type, version) = probe(&context).await?;
    let name = match &context.request.file_name {
        // A given name without extension (the last part of an extension-less
        // URL) gets the one of the content type.
        Some(name) => name::with_type_extension(name::sanitize(name), content_type.as_deref()),
        None => suggested,
    };
    fs::create_dir_all(&context.request.directory)?;
    let target = available_path(&context.request.directory, &name)?;
    // An existing partial next to the destination stays there until it finishes.
    let beside = with_suffix(&target, ".aidmpart").is_file();
    let work_dir = context.request.work_dir.clone().filter(|_| !beside);
    let base = match &work_dir {
        Some(folder) => {
            file::create_hidden_dir(folder)?;
            // The requested name, not the free one at the destination: resuming finds it again.
            folder.join(&name)
        }
        None => target.clone(),
    };
    let partial = with_suffix(&base, ".aidmpart");
    let state_path = with_suffix(&base, ".aidmpart.json");
    let file = Arc::new(OutputFile::open(&partial).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            Error::Busy
        } else {
            error.into()
        }
    })?);
    context.progress.send_modify(|p| {
        p.file_name = target
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        p.version = Some(version);
    });

    let (size, resumed_from) = match probe {
        Probe::Empty => {
            file.reset(0)?;
            (0, 0)
        }
        Probe::Stream(response) => {
            remove_if_exists(&state_path)?;
            (stream(&context, &file, response).await?, 0)
        }
        Probe::Ranged { identity, url } => {
            let size = identity.size;
            let many = context.request.connections > 1 && size > context.request.min_segment;
            let planner = prepare(&context.request, &identity, &file, &state_path)?;
            let resumed = downloaded(planner.segments());
            let job = Arc::new(Job {
                routes: context.client.routes(&url, many),
                target: Mutex::new(url),
                context: context.clone(),
                identity,
                file: file.clone(),
                plan: Mutex::new(Plan {
                    planner,
                    workers: context.request.connections,
                }),
            });
            run(job, &state_path).await?;
            (size, resumed)
        }
    };

    let version = context.progress.borrow().version.unwrap_or(version);
    let expected = context.request.sha256;
    let directory = context.request.directory.clone();
    let reporter = context.clone();
    let path = spawn_blocking(move || {
        file.sync()?;
        // On Windows, the lock prevents reading through another handle.
        drop(file);
        if let Some(expected) = expected {
            let actual = hash_file(&partial)?;
            if actual != expected {
                remove_if_exists(&state_path)?;
                return Err(Error::Checksum {
                    expected: hex(&expected),
                    actual: hex(&actual),
                });
            }
        }
        let path = publish(&partial, &directory, &name, || {
            reporter.progress.send_modify(|p| p.moving = true);
        })?;
        remove_if_exists(&state_path)?;
        if let Some(folder) = &work_dir {
            // Only if empty: it may belong to other downloads.
            let _ = fs::remove_dir(folder);
        }
        Ok(path)
    })
    .await
    .map_err(io::Error::from)??;
    Ok(Outcome {
        path,
        size,
        resumed_from,
        version,
    })
}

/// Requests only the first byte: `HEAD` does not always reflect how `GET` behaves.
async fn probe(context: &Context) -> Result<(Probe, String, Option<String>, Version)> {
    let routes = context.client.routes(&context.request.url, false);
    let (mut route, mut failures) = (0, 0);
    let response = loop {
        let mut headers = base_headers(&context.request);
        headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-0"));
        let result = match send(context, routes[route], 0, headers).await {
            Ok(response) if response.status() == StatusCode::RANGE_NOT_SATISFIABLE => Ok(response),
            Ok(response) => check_status(response),
            Err(error) => Err(error),
        };
        match result {
            Ok(response) => break response,
            Err(error) => {
                let other = error.suggests_other_protocol() && route + 1 < routes.len();
                if !other {
                    failures += 1;
                    if !error.is_transient() || failures > context.request.max_retries {
                        return Err(error);
                    }
                    pause(context, error.retry_delay(failures)).await?;
                }
                route = (route + 1) % routes.len();
            }
        }
    };

    let headers = response.headers();
    let version = response.version();
    let name = name::from_reply(
        headers
            .get(header::CONTENT_DISPOSITION)
            .map(HeaderValue::as_bytes),
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        &context.request.url,
        response.url(),
    );
    let content_type = text(headers, header::CONTENT_TYPE);
    tracing::debug!(?version, status = %response.status(), "server responded");
    let range = text(headers, header::CONTENT_RANGE);
    let probe = match response.status() {
        StatusCode::PARTIAL_CONTENT => {
            let (start, end, size) = range
                .as_deref()
                .and_then(parse_content_range)
                .ok_or(Error::InvalidResponse("missing or invalid Content-Range"))?;
            if (start, end) != (0, 0) {
                return Err(Error::InvalidResponse(
                    "range differs from the one requested",
                ));
            }
            Probe::Ranged {
                identity: Identity {
                    size,
                    etag: text(headers, header::ETAG),
                    last_modified: text(headers, header::LAST_MODIFIED),
                    url_hash: hex(&Sha256::digest(context.request.url.as_str().as_bytes())),
                },
                url: response.url().clone(),
            }
        }
        StatusCode::OK => Probe::Stream(response),
        StatusCode::RANGE_NOT_SATISFIABLE if range.as_deref() == Some("bytes */0") => Probe::Empty,
        status => {
            return Err(Error::Status {
                code: status.as_u16(),
                retry_after: None,
            });
        }
    };
    Ok((probe, name, content_type, version))
}

fn prepare(
    request: &DownloadRequest,
    identity: &Identity,
    file: &OutputFile,
    state_path: &Path,
) -> Result<SegmentPlanner> {
    if !request.restart
        && let Some(state) = State::load(state_path)
        && file.size()? == identity.size
        && identity.can_resume(&state.identity)
        && let Some(planner) =
            SegmentPlanner::restore(identity.size, request.min_segment, &state.segments)
    {
        return Ok(planner);
    }
    // The old state goes before the data, so it never describes erased bytes.
    remove_if_exists(state_path)?;
    file.reset(identity.size)?;
    Ok(SegmentPlanner::new(identity.size, request.min_segment))
}

async fn run(job: Arc<Job>, state_path: &Path) -> Result<()> {
    let mut workers = JoinSet::new();
    for index in 0..job.context.request.connections {
        workers.spawn(worker(job.clone(), index));
    }
    let mut report = interval(PROGRESS_INTERVAL);
    let mut save = interval(CHECKPOINT_INTERVAL);
    let mut failure = None;
    loop {
        tokio::select! {
            joined = workers.join_next() => match joined {
                None => break,
                Some(result) => {
                    if let Err(error) = result.map_err(io::Error::from)? {
                        // The others stop and write what they already received.
                        job.context.stop.cancel();
                        failure.get_or_insert(error);
                    }
                }
            },
            _ = report.tick() => publish_progress(&job),
            _ = save.tick() => {
                if let Err(error) = checkpoint(&job, state_path).await {
                    job.context.stop.cancel();
                    failure.get_or_insert(error);
                }
            }
        }
    }
    let saved = checkpoint(&job, state_path).await;
    publish_progress(&job);
    if let Some(error) = failure {
        return Err(error);
    }
    saved?;
    if job.plan.lock().unwrap().planner.is_complete() {
        Ok(())
    } else {
        Err(Error::Truncated)
    }
}

/// Copies the positions, syncs the data, and only then saves the progress.
async fn checkpoint(job: &Job, path: &Path) -> Result<()> {
    let segments = job
        .plan
        .lock()
        .unwrap()
        .planner
        .segments()
        .iter()
        .map(|s| (s.start, s.position, s.end))
        .collect();
    let state = State::new(job.identity.clone(), segments);
    let (file, path) = (job.file.clone(), path.to_owned());
    spawn_blocking(move || {
        file.sync()?;
        state.save(&path)
    })
    .await
    .map_err(io::Error::from)??;
    Ok(())
}

async fn worker(job: Arc<Job>, index: usize) -> Result<()> {
    let (mut route, mut failures) = (0, 0);
    loop {
        let segment = {
            let mut plan = job.plan.lock().unwrap();
            match plan.planner.claim() {
                Some(segment) => segment,
                None => {
                    plan.workers -= 1;
                    return Ok(());
                }
            }
        };
        let result = fetch(&job, &segment, job.routes[route], index).await;
        let delay = {
            let mut plan = job.plan.lock().unwrap();
            plan.planner.release(segment.id);
            if plan.planner.segments()[segment.id].position > segment.position {
                failures = 0;
            }
            let Err(error) = result else { continue };
            if leaves_http3(&error, &job.routes, route) {
                tracing::debug!(%error, "HTTP/3 failed, continuing over TCP");
                route = (route + 1) % job.routes.len();
                continue;
            }
            let status = matches!(error, Error::Status { .. });
            if !status && !error.is_transient() {
                return Err(error);
            }
            failures += 1;
            let other = error.suggests_other_protocol() && job.routes.len() > 1;
            let exhausted = failures > job.context.request.max_retries;
            // Servers often refuse excess connections: continue with fewer.
            if plan.workers > 1 && ((status && !other) || exhausted) {
                plan.workers -= 1;
                tracing::debug!(%error, remaining = plan.workers, "connection closed");
                return Ok(());
            }
            if exhausted || !(error.is_transient() || other) {
                return Err(error);
            }
            if other {
                route = (route + 1) % job.routes.len();
            }
            tracing::debug!(%error, failures, "retrying");
            error.retry_delay(failures)
        };
        pause(&job.context, delay).await?;
    }
}

/// Over QUIC, any transport failure justifies falling back to TCP. It does not
/// count as a retry, since the other routes have not failed yet.
fn leaves_http3(error: &Error, routes: &[Route], route: usize) -> bool {
    routes.len() > 1
        && routes[route] == Route::Http3
        && matches!(error, Error::Http(_) | Error::Timeout | Error::Truncated)
}

async fn fetch(job: &Job, segment: &Segment, route: Route, index: usize) -> Result<()> {
    let context = &job.context;
    let mut headers = base_headers(&context.request);
    let range = format!("bytes={}-{}", segment.position, segment.end - 1);
    headers.insert(header::RANGE, header_value(&range)?);
    let validator = job
        .identity
        .strong_etag()
        .or(job.identity.last_modified.as_deref());
    if let Some(validator) = validator {
        headers.insert(header::IF_RANGE, header_value(validator)?);
    }

    let response = check_status(send_segment(job, route, index, headers).await?)?;
    validate_range(&response, segment, &job.identity)?;
    let version = response.version();
    context.progress.send_modify(|p| p.version = Some(version));

    let mut body = Body::new(response);
    let mut buffer = Vec::with_capacity(BUFFER);
    let mut flushed = Instant::now();
    loop {
        let chunk = body.next(context).await;
        if let Ok(Some(chunk)) = &chunk {
            buffer.extend_from_slice(chunk);
            if buffer.len() < BUFFER && flushed.elapsed() < FLUSH_INTERVAL {
                continue;
            }
        }
        // Also writes before returning an error, to keep what arrived.
        let finished = write_segment(job, segment.id, &mut buffer).await?;
        flushed = Instant::now();
        if finished {
            context.client.finished(&body.response);
            return Ok(());
        }
        if chunk?.is_none() {
            return Err(Error::Truncated);
        }
    }
}

/// Writes the buffer and reports whether the segment is finished.
async fn write_segment(job: &Job, id: usize, buffer: &mut Vec<u8>) -> Result<bool> {
    let (offset, remaining) = {
        let plan = job.plan.lock().unwrap();
        let segment = &plan.planner.segments()[id];
        (segment.position, segment.remaining())
    };
    // The segment may have been split, or the server may have sent too much.
    buffer.truncate(usize::try_from(remaining).unwrap_or(usize::MAX));
    let written = buffer.len() as u64;
    write(&job.file, buffer, offset).await?;
    let mut plan = job.plan.lock().unwrap();
    plan.planner.advance(id, written);
    Ok(plan.planner.segments()[id].remaining() == 0)
}

async fn write(file: &Arc<OutputFile>, buffer: &mut Vec<u8>, offset: u64) -> Result<()> {
    if buffer.is_empty() {
        return Ok(());
    }
    let (file, mut data) = (file.clone(), std::mem::take(buffer));
    *buffer = spawn_blocking(move || {
        file.write_all_at(&data, offset)?;
        data.clear();
        io::Result::Ok(data)
    })
    .await
    .map_err(io::Error::from)??;
    Ok(())
}

/// Sequential download for servers without `Range`. A failure starts over from zero.
async fn stream(context: &Context, file: &Arc<OutputFile>, first: Response) -> Result<u64> {
    let routes = context.client.routes(&context.request.url, false);
    let mut response = Some(first);
    let (mut route, mut failures) = (0, 0);
    loop {
        let current = match response.take() {
            Some(response) => Ok(response),
            None => send(context, routes[route], 0, base_headers(&context.request))
                .await
                .and_then(check_status),
        };
        let result = match current {
            Ok(response) if response.status() == StatusCode::OK => {
                stream_once(context, file, response).await
            }
            Ok(_) => Err(Error::InvalidResponse("expected status 200")),
            Err(error) => Err(error),
        };
        match result {
            Ok(size) => return Ok(size),
            Err(error) if leaves_http3(&error, &routes, route) => {
                route = (route + 1) % routes.len();
            }
            Err(error) => {
                failures += 1;
                if !error.is_transient() || failures > context.request.max_retries {
                    return Err(error);
                }
                if error.suggests_other_protocol() {
                    route = (route + 1) % routes.len();
                }
                pause(context, error.retry_delay(failures)).await?;
            }
        }
    }
}

async fn stream_once(context: &Context, file: &Arc<OutputFile>, response: Response) -> Result<u64> {
    file.reset(0)?;
    let total = response.content_length();
    let version = response.version();
    let mut body = Body::new(response);
    let mut offset = 0;
    let mut buffer = Vec::with_capacity(BUFFER);
    let mut flushed = Instant::now();
    loop {
        let chunk = body.next(context).await?;
        if let Some(chunk) = &chunk {
            buffer.extend_from_slice(chunk);
            if buffer.len() < BUFFER && flushed.elapsed() < FLUSH_INTERVAL {
                continue;
            }
        }
        let written = buffer.len() as u64;
        write(file, &mut buffer, offset).await?;
        offset += written;
        flushed = Instant::now();
        context.progress.send_modify(|p| {
            p.downloaded = offset;
            p.total = total;
            p.version = Some(version);
        });
        if chunk.is_none() {
            return match total {
                Some(total) if total != offset => Err(Error::Truncated),
                _ => Ok(offset),
            };
        }
    }
}

/// First straight to where the redirects led: repeating them for every segment
/// would hit the original URL once per connection, which some servers refuse.
/// If that address is refused (an expired token, for example), asks the request
/// URL again and keeps the new address for all segments.
async fn send_segment(
    job: &Job,
    route: Route,
    index: usize,
    headers: HeaderMap,
) -> Result<Response> {
    let context = &job.context;
    let request = &context.request;
    let target = job.target.lock().unwrap().clone();
    if target != request.url {
        let response = context.client.get_redirected(
            route,
            index,
            &request.url,
            &target,
            headers.clone(),
            request.auth.as_ref(),
        );
        let response = tokio::select! {
            biased;
            () = context.stop.cancelled() => return Err(Error::Cancelled),
            response = response => response?,
        };
        if !refused(response.status()) {
            return Ok(response);
        }
        tracing::debug!(status = %response.status(), "redirect target refused, asking again");
    }
    let response = send(context, route, index, headers).await?;
    if response.status().is_success() {
        *job.target.lock().unwrap() = response.url().clone();
    }
    Ok(response)
}

/// Answers that a fresh pass through the request URL may fix.
fn refused(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::GONE
    )
}

async fn send(
    context: &Context,
    route: Route,
    index: usize,
    headers: HeaderMap,
) -> Result<Response> {
    let request = &context.request;
    let response = context
        .client
        .get(route, index, &request.url, headers, request.auth.as_ref());
    tokio::select! {
        biased;
        () = context.stop.cancelled() => Err(Error::Cancelled),
        response = response => response,
    }
}

impl Body {
    fn new(response: Response) -> Self {
        Self {
            response,
            pending: Bytes::new(),
        }
    }

    /// Next released bytes. With a limit, a large network chunk is released in
    /// slices, since it may hold several seconds of download.
    async fn next(&mut self, context: &Context) -> Result<Option<Bytes>> {
        let next = async {
            if self.pending.is_empty() {
                match context.client.chunk(&mut self.response).await? {
                    Some(chunk) => self.pending = chunk,
                    None => return Ok(None),
                }
            }
            let limiters = &context.request.limiters;
            let slice = limiters.iter().filter_map(|limiter| limiter.slice()).min();
            let length = slice.map_or(self.pending.len(), |slice| slice.min(self.pending.len()));
            for limiter in limiters {
                limiter.acquire(length).await;
            }
            Ok(Some(self.pending.split_to(length)))
        };
        tokio::select! {
            biased;
            () = context.stop.cancelled() => Err(Error::Cancelled),
            chunk = next => chunk,
        }
    }
}

async fn pause(context: &Context, delay: Duration) -> Result<()> {
    tokio::select! {
        biased;
        () = context.stop.cancelled() => Err(Error::Cancelled),
        () = sleep(delay) => Ok(()),
    }
}

fn base_headers(request: &DownloadRequest) -> HeaderMap {
    let mut headers = request.headers.clone();
    // Controlled by the engine: changing them would corrupt the offsets.
    headers.remove(header::IF_RANGE);
    headers.remove(header::RANGE);
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    headers
}

fn header_value(value: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(value).map_err(|_| Error::InvalidResponse("invalid validator"))
}

fn validate_range(response: &Response, segment: &Segment, identity: &Identity) -> Result<()> {
    if response.status() == StatusCode::OK {
        return Err(Error::Changed);
    }
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Err(Error::InvalidResponse("expected status 206"));
    }
    let (start, end, size) = text(response.headers(), header::CONTENT_RANGE)
        .as_deref()
        .and_then(parse_content_range)
        .ok_or(Error::InvalidResponse("missing or invalid Content-Range"))?;
    let etag = text(response.headers(), header::ETAG);
    if size != identity.size || (etag.is_some() && etag != identity.etag) {
        return Err(Error::Changed);
    }
    if start != segment.position || end >= segment.end {
        return Err(Error::InvalidResponse(
            "range differs from the one requested",
        ));
    }
    Ok(())
}

/// Parses `bytes start-end/total`, with an inclusive end.
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (unit, rest) = value.split_once(' ')?;
    let (range, size) = rest.trim().split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, size) = (start.parse().ok()?, end.parse().ok()?, size.parse().ok()?);
    (unit.eq_ignore_ascii_case("bytes") && start <= end && end < size).then_some((start, end, size))
}

fn downloaded(segments: &[Segment]) -> u64 {
    segments.iter().map(|s| s.position - s.start).sum()
}

fn publish_progress(job: &Job) {
    let segments = job.plan.lock().unwrap().planner.segments().to_vec();
    job.context.progress.send_modify(|p| {
        p.downloaded = downloaded(&segments);
        p.total = Some(job.identity.size);
        p.segments = segments;
    });
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// `name.ext`, `name (1).ext`, `name (2).ext`...
fn candidates(directory: &Path, name: &str) -> impl Iterator<Item = PathBuf> {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    std::iter::once(directory.join(name))
        .chain((1..10_000).map(move |n| directory.join(format!("{stem} ({n}){extension}"))))
}

fn available_path(directory: &Path, name: &str) -> Result<PathBuf> {
    for path in candidates(directory, name) {
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists).into())
}

/// Moves to the final name without overwriting files created during the download.
fn publish(
    partial: &Path,
    directory: &Path,
    name: &str,
    copying: impl FnOnce(),
) -> io::Result<PathBuf> {
    for path in candidates(directory, name) {
        // Reserves the name atomically, then replaces the reservation.
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(reserved) => drop(reserved),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
        if let Err(error) = file::move_file(partial, &path, copying) {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn hash_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hasher.finalize().into()),
            read => hasher.update(&buffer[..read]),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_range() {
        assert_eq!(parse_content_range("bytes 0-0/10"), Some((0, 0, 10)));
        for invalid in [
            "bytes 0-10/10",
            "bytes 5-4/10",
            "bytes 0-0/*",
            "items 0-0/1",
            "",
        ] {
            assert_eq!(parse_content_range(invalid), None, "{invalid}");
        }
    }
}
