//! Page videos (YouTube and similar) through an external yt-dlp installed by
//! the user. The URL always goes after `--`, so it never becomes an option.

use crate::download::{MediaOutcome, MediaProgress, MediaStage};
use crate::{Error, Result};
use aidm_core::CancellationToken;
use aidm_core::Url;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

const VERSION_TIMEOUT: Duration = Duration::from_secs(15);
const INSPECT_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_MESSAGE: usize = 400;
/// Videos listed from a playlist.
const MAX_ENTRIES: usize = 1000;
/// Tail of stderr kept for the error message.
const MAX_ERRORS: usize = 64 * 1024;
const PROGRESS: &str = "download:aidm-progress %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s";

/// Qualities offered for a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    pub title: String,
    pub formats: Vec<PageFormat>,
    /// Playlist videos, in playlist order. Empty for a single-video page.
    #[serde(default)]
    pub entries: Vec<PageEntry>,
    /// Tracks without a match (Spotify links), to warn the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// A video in a playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageEntry {
    pub title: String,
    pub url: String,
    pub duration_seconds: Option<u64>,
    /// File name, without extension, when the video title does not fit
    /// (Spotify tracks found on YouTube).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// Video that will actually be downloaded, when it differs from the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageFormat {
    /// Text for the user, such as "MP4 1080p".
    pub label: String,
    /// yt-dlp selector, sent back in the download request.
    pub format: String,
    /// Estimate, when the site provides one.
    pub size: Option<u64>,
    /// Likely format of the final file, such as "MP4", "MKV" or "M4A". The site
    /// may change the list between inspection and download.
    #[serde(default)]
    pub container: Option<String>,
}

/// What to download with [`download_page`].
#[derive(Debug, Clone)]
pub struct PageRequest {
    pub url: Url,
    pub format: String,
    pub directory: PathBuf,
    /// When unset, uses `yt-dlp` from PATH.
    pub yt_dlp: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    /// Final format, one of [`PAGE_OUTPUTS`]. `None` or "auto": as the site delivers it.
    pub output: Option<String>,
    /// Artist and title written to the tags of an audio-only download.
    pub tags: Option<(String, String)>,
}

/// Accepted final formats. Video only changes the container (no re-encoding);
/// audio extracts the track and converts only when the codec differs.
pub const PAGE_OUTPUTS: [&str; 6] = ["auto", "mp4", "mkv", "m4a", "mp3", "opus"];

/// The selector asks for audio only, like the "Audio only" one.
pub fn audio_only(format: &str) -> bool {
    format.starts_with("ba")
}

/// yt-dlp arguments for the final format. The value already comes from the closed list.
fn output_args(output: Option<&str>, format: &str) -> Result<Vec<&'static str>> {
    let audio = audio_only(format);
    Ok(match output.unwrap_or("auto") {
        "auto" => vec!["--merge-output-format", "mp4/mkv"],
        "mp4" if !audio => vec!["--merge-output-format", "mp4", "--remux-video", "mp4"],
        "mkv" if !audio => vec!["--merge-output-format", "mkv", "--remux-video", "mkv"],
        "m4a" => vec!["-x", "--audio-format", "m4a", "--audio-quality", "0"],
        "mp3" => vec!["-x", "--audio-format", "mp3", "--audio-quality", "0"],
        "opus" => vec!["-x", "--audio-format", "opus", "--audio-quality", "0"],
        // Video container requested for an audio-only download: keep it as delivered.
        "mp4" | "mkv" => vec![],
        _ => return Err(Error::InvalidOption("final format")),
    })
}

/// Accepted selector: only the characters used by the list generated here.
pub fn valid_format(format: &str) -> bool {
    !format.is_empty()
        && format.len() <= 200
        && !format.starts_with('-')
        && format
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/[]=<>*_.-!?^$:,".contains(&b))
}

/// Checks that yt-dlp runs and returns its version.
pub async fn check_yt_dlp(path: Option<&Path>) -> Result<String> {
    let output = command(path)?
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let output = tokio::time::timeout(VERSION_TIMEOUT, output)
        .await
        .map_err(|_| Error::YtDlp("the executable did not respond".into()))?
        .map_err(spawn_error)?;
    let text = String::from_utf8_lossy(&output.stdout);
    match text.lines().next() {
        Some(line) if output.status.success() && !line.trim().is_empty() => {
            Ok(format!("yt-dlp {}", line.trim()))
        }
        _ => Err(Error::YtDlp("the given executable is not yt-dlp".into())),
    }
}

/// Lists the qualities of the page video.
pub async fn inspect_page(path: Option<&Path>, url: &Url) -> Result<PageInfo> {
    match inspect_once(path, url, None).await {
        Err(Error::YtDlp(error)) => match impersonation(&error) {
            Some(extractor) => {
                tracing::info!("yt-dlp hit a bot challenge, listing again with impersonation");
                inspect_once(path, url, Some(&extractor)).await
            }
            None => Err(Error::YtDlp(error)),
        },
        result => result,
    }
}

async fn inspect_once(path: Option<&Path>, url: &Url, extractor: Option<&str>) -> Result<PageInfo> {
    let started = std::time::Instant::now();
    let mut command = command(path)?;
    command
        // For a playlist, only the list (fast); "watch?v=...&list=..." is a single video.
        .args(["-J", "--no-playlist", "--flat-playlist", "--no-warnings"])
        .args(["--playlist-end", &MAX_ENTRIES.to_string()]);
    if let Some(extractor) = extractor {
        command.arg("--extractor-args").arg(extractor);
    }
    let output = command
        .arg("--")
        .arg(url.as_str())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = tokio::time::timeout(INSPECT_TIMEOUT, output)
        .await
        .map_err(|_| Error::YtDlp("the page took too long to respond".into()))?
        .map_err(spawn_error)?;
    if !output.status.success() {
        tracing::info!(
            ms = started.elapsed().as_millis() as u64,
            "yt-dlp failed to list formats"
        );
        return Err(Error::YtDlp(message(&output.stderr)));
    }
    let info: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| Error::YtDlp("unexpected response from yt-dlp".into()))?;
    let info = page_info(&info);
    tracing::info!(
        host = url.host_str().unwrap_or(""),
        ms = started.elapsed().as_millis() as u64,
        formats = info.formats.len(),
        "yt-dlp listed the qualities"
    );
    Ok(info)
}

fn page_info(info: &serde_json::Value) -> PageInfo {
    if info["_type"].as_str() == Some("playlist") {
        return playlist_info(info);
    }
    let title = info["title"].as_str().unwrap_or("video").to_owned();
    let empty = Vec::new();
    let formats = info["formats"].as_array().unwrap_or(&empty);
    let size = |f: &serde_json::Value| f["filesize"].as_u64().or(f["filesize_approx"].as_u64());
    let has = |f: &serde_json::Value, key: &str| f[key].as_str().is_some_and(|c| c != "none");
    let ext = |f: &serde_json::Value| f["ext"].as_str().unwrap_or("").to_ascii_lowercase();
    let audios: Vec<&serde_json::Value> = formats
        .iter()
        .filter(|f| has(f, "acodec") && !has(f, "vcodec"))
        .collect();
    let audio = audios.iter().filter_map(|f| size(f)).max();
    let m4a = audios.iter().any(|f| ext(f) == "m4a");
    // Largest size per height, for the estimate.
    let mut heights: BTreeMap<u64, Option<u64>> = BTreeMap::new();
    for format in formats.iter().filter(|f| has(f, "vcodec")) {
        if let Some(height) = format["height"].as_u64().filter(|h| *h > 0) {
            let entry = heights.entry(height).or_default();
            *entry = (*entry).max(size(format));
        }
    }
    // Same order as the selector: MP4 with M4A, then any video and audio
    // (merged into MKV by "--merge-output-format mp4/mkv") and finally the single file.
    let container = |height: u64| -> Option<String> {
        let at: Vec<_> = formats
            .iter()
            .filter(|f| has(f, "vcodec") && f["height"].as_u64() == Some(height))
            .collect();
        let only_video: Vec<_> = at.iter().filter(|f| !has(f, "acodec")).collect();
        if m4a && only_video.iter().any(|f| ext(f) == "mp4") {
            return Some("MP4".into());
        }
        if !audios.is_empty() && !only_video.is_empty() {
            return Some("MKV".into());
        }
        at.iter()
            .map(|f| ext(f))
            .find(|e| !e.is_empty())
            .map(|e| e.to_ascii_uppercase())
    };
    let mut list: Vec<PageFormat> = heights
        .into_iter()
        .rev()
        .map(|(height, video)| PageFormat {
            label: format!("Video {height}p"),
            format: format!(
                "bv*[height={height}][ext=mp4]+ba[ext=m4a]/bv*[height={height}]+ba/b[height={height}]"
            ),
            size: video.map(|v| v + audio.unwrap_or(0)),
            container: container(height),
        })
        .collect();
    if list.is_empty() && !formats.is_empty() {
        list.push(PageFormat {
            label: "Best quality".into(),
            format: "bv*+ba/b".into(),
            size: None,
            container: None,
        });
    }
    if !audios.is_empty() {
        let container = if m4a {
            Some("M4A".into())
        } else {
            audios
                .iter()
                .map(|f| ext(f))
                .find(|e| !e.is_empty())
                .map(|e| e.to_ascii_uppercase())
        };
        list.push(PageFormat {
            label: "Audio only".into(),
            format: "ba[ext=m4a]/ba".into(),
            size: audio,
            container,
        });
    }
    PageInfo {
        title,
        formats: list,
        entries: Vec::new(),
        missing: Vec::new(),
    }
}

/// Playlist: the videos and qualities by height limit, which apply to all of them.
fn playlist_info(info: &serde_json::Value) -> PageInfo {
    let title = info["title"].as_str().unwrap_or("playlist").to_owned();
    let empty = Vec::new();
    let entries = info["entries"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|entry| {
            let url = entry["url"]
                .as_str()
                .or(entry["webpage_url"].as_str())
                .filter(|u| u.starts_with("https://") || u.starts_with("http://"))?;
            let title = entry["title"].as_str().unwrap_or("video");
            // Removed or private videos stay in the YouTube list.
            if matches!(title, "[Private video]" | "[Deleted video]") {
                return None;
            }
            Some(PageEntry {
                title: title.to_owned(),
                url: url.to_owned(),
                duration_seconds: entry["duration"].as_f64().map(|d| d.max(0.0) as u64),
                file_name: None,
                source: None,
            })
        })
        .take(MAX_ENTRIES)
        .collect();
    let mut formats = vec![PageFormat {
        label: "Best quality".into(),
        format: "bv*[ext=mp4]+ba[ext=m4a]/bv*+ba/b".into(),
        size: None,
        container: None,
    }];
    for height in [1080, 720, 480, 360] {
        formats.push(PageFormat {
            label: format!("Up to {height}p"),
            format: format!(
                "bv*[height<={height}][ext=mp4]+ba[ext=m4a]/bv*[height<={height}]+ba/b[height<={height}]"
            ),
            size: None,
            container: None,
        });
    }
    formats.push(PageFormat {
        label: "Audio only".into(),
        format: "ba[ext=m4a]/ba".into(),
        size: None,
        container: None,
    });
    PageInfo {
        title,
        formats,
        entries,
        missing: Vec::new(),
    }
}

/// Downloads and merges the tracks into the requested folder. Cancelling kills
/// the process; the `.part` files stay and yt-dlp resumes from them next time.
pub async fn download_page(
    request: PageRequest,
    progress: watch::Sender<MediaProgress>,
    cancel: CancellationToken,
) -> Result<MediaOutcome> {
    // The challenge stops yt-dlp while it reads the page, before any byte.
    match download_once(&request, &progress, &cancel, None).await {
        Err(Error::YtDlp(error)) => match impersonation(&error) {
            Some(extractor) => {
                tracing::info!("yt-dlp hit a bot challenge, downloading again with impersonation");
                download_once(&request, &progress, &cancel, Some(&extractor)).await
            }
            None => Err(Error::YtDlp(error)),
        },
        result => result,
    }
}

/// `--extractor-args` value that yt-dlp suggests after a bot challenge, such
/// as `generic:impersonate`. It imitates a browser's connection, which needs
/// the optional `curl_cffi` in yt-dlp. Only an extractor name is accepted.
fn impersonation(error: &str) -> Option<String> {
    let at = error.find("--extractor-args")?;
    let rest = &error[at..];
    let end = rest.find(":impersonate")?;
    let extractor: String = rest[..end]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (!extractor.is_empty()).then(|| format!("{extractor}:impersonate"))
}

async fn download_once(
    request: &PageRequest,
    progress: &watch::Sender<MediaProgress>,
    cancel: &CancellationToken,
    extractor: Option<&str>,
) -> Result<MediaOutcome> {
    if !valid_format(&request.format) {
        return Err(Error::InvalidOption("video format"));
    }
    let output = request.output.as_deref();
    let output_args = output_args(output, &request.format)?;
    // Opus requested: YouTube already has the track in Opus, so nothing is converted.
    let format = if output == Some("opus") && audio_only(&request.format) {
        "ba[acodec=opus]/ba"
    } else {
        request.format.as_str()
    };
    let mut command = command(request.yt_dlp.as_deref())?;
    command
        .args(["--no-playlist", "--newline", "--no-simulate", "--progress"])
        .args(["--windows-filenames", "--no-mtime", "--no-colors"])
        .args(output_args)
        // As JSON the path is pure ASCII: on Windows the output uses the console
        // code page and loses characters such as "｜".
        .args(["--print", "after_move:aidm-file %(filepath)j"])
        .args(["--progress-template", PROGRESS])
        .args(["-o", "%(title).150B [%(id)s].%(ext)s"])
        .arg("-P")
        .arg(&request.directory)
        .arg("-f")
        .arg(format);
    if audio_only(&request.format) {
        command.arg("--embed-metadata");
        // Cover art only where the container accepts it without extra conversion.
        if matches!(output, Some("m4a" | "mp3")) {
            command.args(["--embed-thumbnail", "--convert-thumbnails", "jpg"]);
        }
        if let Some((artist, title)) = &request.tags {
            command
                .arg("--parse-metadata")
                .arg(tag_rule(artist, "meta_artist"))
                .arg("--parse-metadata")
                .arg(tag_rule(title, "meta_title"));
        }
    }
    if let Some(ffmpeg) = &request.ffmpeg {
        command
            .arg("--ffmpeg-location")
            .arg(std::path::absolute(ffmpeg)?);
    }
    if let Some(extractor) = extractor {
        command.arg("--extractor-args").arg(extractor);
    }
    command
        .arg("--")
        .arg(request.url.as_str())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = std::time::Instant::now();
    let mut child = command.spawn().map_err(spawn_error)?;
    let mut first_byte = true;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no output"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("no output"))?;
    // Both outputs live: with `--print` yt-dlp is quiet and progress may go
    // to stderr. Read as bytes, since the rest may not be UTF-8.
    let mut out = BufReader::new(stdout).split(b'\n');
    let mut err = BufReader::new(stderr).split(b'\n');
    let (mut out_open, mut err_open) = (true, true);
    let mut errors = Vec::new();
    // Until the first byte yt-dlp is analyzing the page (sometimes for
    // several seconds): the UI shows "Preparing" instead of 0%.
    let mut state = MediaProgress::default();
    progress.send_replace(state.clone());
    // Bytes of files already finished (video before audio).
    let (mut base, mut last) = (0u64, 0u64);
    let mut file = None;
    while out_open || err_open {
        let (line, from_err) = tokio::select! {
            line = out.next_segment(), if out_open => (line?, false),
            line = err.next_segment(), if err_open => (line?, true),
            () = cancel.cancelled() => {
                let _ = child.kill().await;
                return Err(Error::Cancelled);
            }
        };
        let Some(line) = line else {
            if from_err {
                err_open = false;
            } else {
                out_open = false;
            }
            continue;
        };
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end();
        if let Some(rest) = line.strip_prefix("aidm-progress ") {
            if first_byte {
                first_byte = false;
                state.stage = MediaStage::Downloading;
                tracing::info!(
                    ms = started.elapsed().as_millis() as u64,
                    "yt-dlp started downloading"
                );
            }
            let mut parts = rest.split_whitespace().map(|p| {
                p.parse::<f64>()
                    .ok()
                    .filter(|n| *n >= 0.0)
                    .map(|n| n as u64)
            });
            let downloaded = parts.next().flatten().unwrap_or(0);
            let (total, estimate) = (parts.next().flatten(), parts.next().flatten());
            if downloaded < last {
                base += last;
            }
            last = downloaded;
            state.bytes = base + downloaded;
            state.received = state.bytes;
            // Current file only: the total grows when the audio starts.
            state.total = total.or(estimate).map(|t| base + t.max(downloaded));
            progress.send_replace(state.clone());
        } else if let Some(path) = line.strip_prefix("aidm-file ") {
            file = serde_json::from_str::<String>(path).ok().map(PathBuf::from);
        } else if line.starts_with("[Merger]") || line.starts_with("[ExtractAudio]") {
            state.stage = MediaStage::Muxing;
            progress.send_replace(state.clone());
        } else if from_err {
            errors.extend_from_slice(line.as_bytes());
            errors.push(b'\n');
            if errors.len() > MAX_ERRORS {
                errors.drain(..errors.len() - MAX_ERRORS);
            }
        }
    }
    let status = child.wait().await?;
    tracing::info!(
        ms = started.elapsed().as_millis() as u64,
        ok = status.success(),
        file = file.is_some(),
        "yt-dlp finished the download"
    );
    if !status.success() {
        return Err(Error::YtDlp(message(&errors)));
    }
    let path = file.ok_or_else(|| Error::YtDlp("yt-dlp did not report the output file".into()))?;
    let size = std::fs::metadata(&path)?.len();
    state.stage = MediaStage::Finished;
    state.bytes = size;
    progress.send_replace(state);
    Ok(MediaOutcome {
        temporary: request.directory.join(".aidm-no-folder"),
        path,
        size,
        resumed_segments: 0,
        subtitles: Vec::new(),
        skipped_subtitles: Vec::new(),
        gap_seconds: 0,
        live_stop: None,
    })
}

/// `--parse-metadata` rule that writes a fixed text into a field. The source
/// side is an output template: `%` and `:` need escaping.
fn tag_rule(value: &str, field: &str) -> String {
    let value: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect::<String>()
        .replace('%', "%%")
        .replace(':', "\\:");
    format!("= {value}:(?s)= (?P<{field}>.+)")
}

pub(crate) fn command(path: Option<&Path>) -> Result<Command> {
    let program = match path {
        None => crate::tools::find("yt-dlp").unwrap_or_else(|| PathBuf::from("yt-dlp")),
        Some(path) if path.components().count() == 1 && !path.has_root() => path.to_owned(),
        Some(path) => std::path::absolute(path)?,
    };
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).kill_on_drop(true);
    // yt-dlp looks for ffmpeg and deno in PATH.
    if let Some(path) = crate::tools::child_path() {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    Ok(command)
}

pub(crate) fn spawn_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => Error::YtDlpMissing,
        _ => Error::Io(error),
    }
}

/// Last error line, without URLs (they may carry tokens).
pub(crate) fn message(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .find(|l| l.starts_with("ERROR"))
        .or_else(|| text.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("failure without a message");
    let line: String = line
        .split_whitespace()
        .map(|w| if w.contains("://") { "<url>" } else { w })
        .collect::<Vec<_>>()
        .join(" ");
    line.chars().take(MAX_MESSAGE).collect()
}

/// yt-dlp error in user-friendly words. Messages we wrote ourselves (without
/// the "ERROR" prefix) pass through unchanged.
pub(crate) fn friendly(raw: &str) -> String {
    if !raw.starts_with("ERROR") {
        return raw.to_owned();
    }
    let text = raw.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&[
        "authentication",
        "login",
        "sign in",
        "cookies",
        "private",
        "members-only",
    ]) {
        "this video requires signing in to the site and cannot be downloaded by the app".into()
    } else if has(&[
        "unsupported url",
        "no video",
        "no media",
        "unable to extract",
        "no formats",
    ]) {
        "no video found on this page".into()
    } else if has(&["drm"]) {
        "this video is protected (DRM) and cannot be downloaded".into()
    } else if has(&["geo", "not available in your country"]) {
        "this video is not available in your country".into()
    } else if has(&["removed", "unavailable", "404", "not found", "deleted"]) {
        "the video is no longer available".into()
    } else if has(&["timed out", "connection", "network", "resolve"]) {
        "connection failed while reading the page; try again".into()
    } else if has(&["429", "too many requests", "rate"]) {
        "the site is rate limiting requests; try again later".into()
    } else {
        "could not read the video on this page".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn friendly_messages() {
        let reddit = "ERROR: [Reddit] 19d10an: Account authentication is required. Use --cookies-from-browser";
        assert_eq!(
            friendly(reddit),
            "this video requires signing in to the site and cannot be downloaded by the app"
        );
        assert_eq!(
            friendly("ERROR: Unsupported URL: <url>"),
            "no video found on this page"
        );
        assert_eq!(
            friendly("ERROR: something odd"),
            "could not read the video on this page"
        );
        assert_eq!(
            friendly("the page took too long to respond"),
            "the page took too long to respond"
        );
    }

    #[test]
    fn lists_heights_and_audio() {
        let info = json!({
            "title": "Test",
            "formats": [
                {"format_id": "140", "vcodec": "none", "acodec": "mp4a", "filesize": 100},
                {"format_id": "137", "vcodec": "avc1", "acodec": "none", "height": 1080, "filesize": 1000},
                {"format_id": "22", "vcodec": "avc1", "acodec": "mp4a", "height": 720},
            ]
        });
        let page = page_info(&info);
        assert_eq!(page.title, "Test");
        let labels: Vec<_> = page.formats.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["Video 1080p", "Video 720p", "Audio only"]);
        assert_eq!(page.formats[0].size, Some(1100));
        assert!(page.formats.iter().all(|f| valid_format(&f.format)));
    }

    #[test]
    fn guesses_the_container() {
        let info = json!({
            "title": "Test",
            "formats": [
                {"vcodec": "none", "acodec": "mp4a", "ext": "m4a"},
                {"vcodec": "none", "acodec": "opus", "ext": "webm"},
                {"vcodec": "av01", "acodec": "none", "ext": "mp4", "height": 1080},
                {"vcodec": "vp9", "acodec": "none", "ext": "webm", "height": 2160},
                {"vcodec": "avc1", "acodec": "mp4a", "ext": "mp4", "height": 360},
            ]
        });
        let page = page_info(&info);
        let found: Vec<_> = page
            .formats
            .iter()
            .map(|f| f.container.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(found, ["MKV", "MP4", "MP4", "M4A"]);
    }

    #[test]
    fn lists_playlist_videos() {
        let info = json!({
            "_type": "playlist",
            "title": "List",
            "entries": [
                {"title": "One", "url": "https://www.youtube.com/watch?v=a", "duration": 61.0},
                {"title": "[Private video]", "url": "https://www.youtube.com/watch?v=b"},
                {"title": "Three", "url": "javascript:alert(1)"},
                {"title": "Four", "url": "https://www.youtube.com/watch?v=d"},
            ]
        });
        let page = page_info(&info);
        assert_eq!(page.title, "List");
        let titles: Vec<_> = page.entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["One", "Four"]);
        assert_eq!(page.entries[0].duration_seconds, Some(61));
        assert!(page.formats.iter().all(|f| valid_format(&f.format)));
    }

    #[test]
    fn maps_the_final_format() {
        let video = "bv*+ba/b";
        let audio = "ba[ext=m4a]/ba";
        assert_eq!(
            output_args(None, video).unwrap(),
            ["--merge-output-format", "mp4/mkv"]
        );
        assert!(
            output_args(Some("mp4"), video)
                .unwrap()
                .contains(&"--remux-video")
        );
        assert!(output_args(Some("mp4"), audio).unwrap().is_empty());
        assert_eq!(
            output_args(Some("mp3"), audio).unwrap()[..3],
            ["-x", "--audio-format", "mp3"]
        );
        assert!(output_args(Some("--exec"), video).is_err());
        for output in PAGE_OUTPUTS {
            assert!(output_args(Some(output), video).is_ok());
        }
    }

    #[test]
    fn rejects_option_like_formats() {
        assert!(!valid_format("--exec rm"));
    }

    #[test]
    fn impersonation_comes_only_from_the_suggestion() {
        let challenge = "ERROR: [generic] Got HTTP Error 403 caused by Cloudflare anti-bot \
            challenge; try again with  --extractor-args \"generic:impersonate\"";
        assert_eq!(
            impersonation(challenge).as_deref(),
            Some("generic:impersonate")
        );
        assert_eq!(impersonation("ERROR: Unsupported URL: <url>"), None);
        assert_eq!(
            impersonation("ERROR: use --extractor-args \"x;rm:impersonate\""),
            Some("rm:impersonate".into())
        );
        assert_eq!(
            impersonation("ERROR: --extractor-args \":impersonate\""),
            None
        );
        assert!(!valid_format("best;rm"));
        assert!(valid_format("bv*[height=720]+ba/b"));
    }

    #[test]
    fn hides_urls_in_errors() {
        let text = b"WARNING: x\nERROR: failed at https://x.com/?t=secret now\n";
        assert_eq!(message(text), "ERROR: failed at <url> now");
    }
}
