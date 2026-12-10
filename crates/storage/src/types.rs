//! Types exchanged with the UI. Dates are Unix milliseconds in UTC.

use crate::{Error, Result};
use aidm_core::header::{HeaderName, HeaderValue};
use aidm_core::{ProtocolMode, Url};
pub use aidm_media::{
    AudioTrack, MediaInfo, MediaKind, MediaOptions, MediaStage, PageEntry, PageFormat, PageInfo,
    SubtitleOutput, SubtitleTrack, TrackChoice, VideoQuality,
};
use chrono::{DateTime, Datelike, FixedOffset, Timelike};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Queue created with the database. It cannot be deleted.
pub const DEFAULT_QUEUE: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// Waiting for a free slot, the queue schedule or a quota.
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: i64,
    /// For display: without user, password, query or fragment, which may hold secrets.
    pub url: String,
    pub directory: String,
    /// Unknown until the server responds, unless it was chosen.
    pub file_name: Option<String>,
    pub status: Status,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub error: Option<String>,
    pub http_version: Option<String>,
    pub sha256: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// Higher starts first.
    pub priority: i32,
    /// Order within the queue, among equal priorities.
    pub position: i64,
    pub queue_id: i64,
    pub category_id: Option<i64>,
    pub connections: Option<u32>,
    /// `None` inherits from the rule or the global setting.
    pub protocol: Option<Protocol>,
    /// Bytes per second. `0` means no limit and `None` inherits from the rule or the global setting.
    pub speed_limit: Option<u64>,
    /// Started manually: ignores the schedule and the queue pause.
    pub forced: bool,
    /// Headers, user or password are stored.
    pub has_secrets: bool,
    /// Present for an HLS or DASH stream, with the chosen tracks.
    pub media: Option<MediaOptions>,
    /// Group of downloads made together (gallery, batch, playlist).
    pub group_id: Option<i64>,
    pub group_name: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// Headers and password of a download. They are encrypted and never returned.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Credentials {
    pub headers: Vec<Header>,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl Credentials {
    pub(crate) fn is_empty(&self) -> bool {
        self.headers.is_empty() && self.username.is_none() && self.password.is_none()
    }
}

/// Only `url` is required.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NewDownload {
    pub url: String,
    /// Without a value, uses the category folder or the default one.
    pub directory: Option<String>,
    pub file_name: Option<String>,
    pub queue_id: Option<i64>,
    /// Without a value, it is chosen by the file extension.
    pub category_id: Option<i64>,
    pub priority: i32,
    pub connections: Option<u32>,
    pub protocol: Option<Protocol>,
    pub speed_limit: Option<u64>,
    pub sha256: Option<String>,
    pub credentials: Credentials,
    /// Adds it paused instead of queuing it.
    pub paused: bool,
    /// Identifies the request: repeating the same id does not create another download.
    pub request_id: Option<String>,
    /// Downloads as an HLS or DASH stream, with these choices.
    pub media: Option<MediaOptions>,
    /// Adds this download to a group.
    pub group: Option<NewGroup>,
}

/// Group of a new download.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NewGroup {
    /// Display name, up to 200 characters.
    pub name: String,
    /// Joins batches sent in parts. Without a key, there is one group per name in the same batch.
    pub key: Option<String>,
}

/// Result of adding a download.
#[derive(Clone, Serialize)]
#[serde(tag = "result", content = "download", rename_all = "camelCase")]
pub enum Added {
    Created(Download),
    /// The request had already been accepted. The data is the current download state.
    Existing(Download),
    /// The request had already been accepted and the download was deleted later.
    Removed,
}

/// Window in local time. If `end_minute <= start_minute`, it ends on the next day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    /// Days on which the window starts: 0 is Sunday and 6 is Saturday.
    pub days: Vec<u8>,
    /// Minutes since midnight.
    pub start_minute: u16,
    pub end_minute: u16,
}

impl Schedule {
    pub fn contains(&self, now: DateTime<FixedOffset>) -> bool {
        let today = now.weekday().num_days_from_sunday() as u8;
        let minute = (now.hour() * 60 + now.minute()) as u16;
        let starts = |day| self.days.contains(&day);
        if self.start_minute < self.end_minute {
            return starts(today) && (self.start_minute..self.end_minute).contains(&minute);
        }
        (starts(today) && minute >= self.start_minute)
            || (starts((today + 6) % 7) && minute < self.end_minute)
    }
}

/// `id` 0 creates a record, here and in the other settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queue {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub max_concurrent: u32,
    pub active: bool,
    pub schedule: Option<Schedule>,
    /// Cap on the sum of the queue's downloads, in bytes per second.
    pub speed_limit: Option<u64>,
}

impl Queue {
    pub(crate) fn is_open(&self, now: DateTime<FixedOffset>) -> bool {
        self.active && self.schedule.as_ref().is_none_or(|s| s.contains(now))
    }

    pub(crate) fn normalize(&mut self) -> Result<()> {
        required(&mut self.name)?;
        if self.max_concurrent == 0 {
            return Err(Error::Invalid("the queue needs at least one slot"));
        }
        if let Some(schedule) = &self.schedule
            && (schedule.days.is_empty()
                || schedule.days.iter().any(|day| *day > 6)
                || schedule.start_minute >= 1440
                || schedule.end_minute >= 1440)
        {
            return Err(Error::Invalid("invalid schedule"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    /// Without a leading dot. Accepts compound extensions, such as `tar.gz`.
    pub extensions: Vec<String>,
    pub directory: Option<String>,
    /// When disabled, the category sorts nothing: the file goes to the default folder.
    #[serde(default)]
    pub enabled: bool,
}

impl Category {
    pub(crate) fn normalize(&mut self) -> Result<()> {
        required(&mut self.name)?;
        for extension in &mut self.extensions {
            *extension = extension.trim().trim_start_matches('.').to_lowercase();
        }
        self.extensions.retain(|extension| !extension.is_empty());
        self.directory = native_directory(self.directory.take());
        check_directory(self.directory.as_deref())
    }

    pub(crate) fn matches(&self, file_name: &str) -> bool {
        let name = file_name.to_lowercase();
        self.extensions.iter().any(|extension| {
            name.strip_suffix(extension.as_str())
                .is_some_and(|stem| stem.ends_with('.'))
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Protocol {
    #[default]
    Auto,
    Http1,
    Http2,
    Http3,
}

impl From<Protocol> for ProtocolMode {
    fn from(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Auto => Self::Auto,
            Protocol::Http1 => Self::Http1,
            Protocol::Http2 => Self::Http2,
            Protocol::Http3 => Self::Http3,
        }
    }
}

/// Fields without a value inherit from the global settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRule {
    #[serde(default)]
    pub id: i64,
    /// Exact name or `*.domain`, which applies to subdomains.
    pub host: String,
    pub connections: Option<u32>,
    pub protocol: Option<Protocol>,
    pub speed_limit: Option<u64>,
    pub user_agent: Option<String>,
    /// The password is encrypted and never returned.
    pub username: Option<String>,
}

impl ServerRule {
    pub(crate) fn normalize(&mut self) -> Result<()> {
        let host = self.host.trim();
        let (prefix, name) = match host.strip_prefix("*.") {
            Some(name) => ("*.", name),
            None => ("", host),
        };
        let invalid = || Error::Invalid("invalid server: use an exact name or *.domain");
        if name.contains(['/', '@', '*', '?', '#']) {
            return Err(invalid());
        }
        let url = Url::parse(&format!("http://{name}/")).map_err(|_| invalid())?;
        if url.port().is_some() {
            return Err(invalid());
        }
        self.host = format!("{prefix}{}", url.host_str().ok_or_else(invalid)?);
        check_connections(self.connections)?;
        check_user_agent(self.user_agent.as_deref())
    }
}

/// The exact rule wins, then the one for the most specific domain.
pub(crate) fn best_rule<T: std::borrow::Borrow<ServerRule>>(
    rules: Vec<T>,
    host: &str,
) -> Option<T> {
    let score = |rule: &ServerRule| match rule.host.strip_prefix('*') {
        Some(suffix) => {
            (host.len() > suffix.len() && host.ends_with(suffix)).then_some(suffix.len())
        }
        None => (rule.host == host).then_some(usize::MAX),
    };
    rules
        .into_iter()
        .filter_map(|rule| Some((score(rule.borrow())?, rule)))
        .max_by_key(|(score, _)| *score)
        .map(|(_, rule)| rule)
}

/// Applies to the sum of all downloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    #[serde(default)]
    pub id: i64,
    pub bytes: u64,
    pub hours: u32,
    /// Ignored when saving.
    #[serde(default)]
    pub used_bytes: u64,
    /// The period starts at the first downloaded byte. Ignored when saving.
    #[serde(default)]
    pub period_start: Option<i64>,
}

impl Quota {
    pub(crate) fn normalize(&self) -> Result<()> {
        if self.bytes == 0 || self.hours == 0 {
            return Err(Error::Invalid("the quota needs a size and a period"));
        }
        Ok(())
    }

    pub(crate) fn releases_at(&self) -> Option<i64> {
        Some(self.period_start? + i64::from(self.hours) * 3_600_000)
    }
}

/// Speed limits apply immediately. The rest applies to downloads started afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub default_directory: Option<String>,
    /// Fixed folder for the data of running downloads, each one in a hidden
    /// `.aidm-…` folder. Without a value, the hidden folder sits in the destination.
    /// Applies to downloads that have not started yet: the others finish where they are.
    pub temp_dir: Option<String>,
    pub connections: u32,
    pub protocol: Protocol,
    /// Default limit for each download, in bytes per second.
    pub speed_limit: Option<u64>,
    /// Cap on the sum of all downloads, in bytes per second.
    pub total_speed_limit: Option<u64>,
    pub user_agent: Option<String>,
    /// Overrides the system proxy. User and password in the URL are encrypted and
    /// never returned. Saving the same address without them keeps them.
    pub proxy: Option<String>,
    /// Connects directly, ignoring the system proxy. Only applies without `proxy`.
    pub no_proxy: bool,
    /// Root certificates accepted in addition to the system ones, in PEM.
    pub ca_pem: Option<String>,
    pub max_retries: u32,
    /// ffmpeg executable. Without a value, uses the one on the PATH.
    pub ffmpeg: Option<String>,
    /// yt-dlp executable, for videos on web pages. Without a value, uses the one on the PATH.
    pub yt_dlp: Option<String>,
    /// Default output format for videos on web pages: `auto`, `mp4` or `mkv`.
    pub page_video_output: String,
    /// Default output format for "audio only": `auto`, `m4a`, `mp3` or `opus`.
    pub page_audio_output: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_directory: None,
            temp_dir: None,
            connections: 8,
            protocol: Protocol::Auto,
            speed_limit: None,
            total_speed_limit: None,
            user_agent: None,
            proxy: None,
            no_proxy: false,
            ca_pem: None,
            max_retries: 5,
            ffmpeg: None,
            yt_dlp: None,
            page_video_output: "mp4".into(),
            page_audio_output: "auto".into(),
        }
    }
}

impl Settings {
    pub(crate) fn validate(&self) -> Result<()> {
        check_directory(self.default_directory.as_deref())?;
        check_directory(self.temp_dir.as_deref())?;
        check_connections(Some(self.connections))?;
        check_user_agent(self.user_agent.as_deref())?;
        if self.protocol == Protocol::Http3 && self.proxy.is_some() {
            return Err(Error::Invalid("HTTP/3 cannot be used with a proxy"));
        }
        if !matches!(self.page_video_output.as_str(), "auto" | "mp4" | "mkv") {
            return Err(Error::Invalid("invalid video output format"));
        }
        if !matches!(
            self.page_audio_output.as_str(),
            "auto" | "m4a" | "mp3" | "opus"
        ) {
            return Err(Error::Invalid("invalid audio output format"));
        }
        Ok(())
    }
}

/// State that is not in the records: it depends on the clock and the usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    /// Queues that are active and within their schedule.
    pub open_queues: Vec<i64>,
    pub quota_exhausted: bool,
    pub quota_releases_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentProgress {
    pub start: u64,
    pub position: u64,
    /// Exclusive.
    pub end: u64,
}

/// Progress of a media download. For live streams, `segments_total` grows over time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaStatus {
    pub stage: MediaStage,
    pub segments_done: usize,
    pub segments_total: usize,
    pub recorded_seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConfigScope {
    Queues,
    Categories,
    Rules,
    Quotas,
    Settings,
}

/// If the channel reports a lag (`Lagged`), reload the lists.
#[derive(Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    DownloadAdded {
        download: Download,
    },
    DownloadUpdated {
        download: Download,
    },
    DownloadRemoved {
        id: i64,
    },
    /// About five per second for each running download.
    Progress {
        id: i64,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        /// Bytes per second, smoothed.
        speed: u64,
        /// Empty if the server does not allow segments.
        segments: Vec<SegmentProgress>,
        http_version: Option<String>,
        /// Media only.
        media: Option<MediaStatus>,
    },
    /// Reload the list: several positions changed.
    OrderChanged {
        queue_id: i64,
    },
    ConfigChanged {
        scope: ConfigScope,
    },
    /// The queue opened or closed, through the schedule or `active`.
    QueueWindowChanged {
        queue_id: i64,
        open: bool,
    },
    QuotaExhausted {
        releases_at: Option<i64>,
    },
    QuotaReleased,
    /// New addresses with a query and new credentials only last until the app
    /// closes, or the old ones could not be read.
    VaultUnavailable {
        message: String,
    },
    StorageError {
        message: String,
    },
}

fn required(name: &mut String) -> Result<()> {
    *name = name.trim().to_owned();
    if name.is_empty() {
        return Err(Error::Invalid("enter a name"));
    }
    Ok(())
}

/// Trims spaces and replaces any slash with the system one. Empty becomes `None`.
pub(crate) fn native_directory(directory: Option<String>) -> Option<String> {
    directory
        .map(|directory| {
            let directory = directory.trim();
            if cfg!(windows) {
                directory.replace('/', "\\")
            } else {
                directory.replace('\\', "/")
            }
        })
        .filter(|directory| !directory.is_empty())
}

/// Folder of a new download: absolute, or relative to the default folder, without `..`.
pub(crate) fn check_target_directory(directory: Option<&str>) -> Result<()> {
    match directory {
        Some(directory)
            if Path::new(directory)
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir)) =>
        {
            Err(Error::Invalid("the folder cannot contain \"..\""))
        }
        _ => Ok(()),
    }
}

pub(crate) fn check_directory(directory: Option<&str>) -> Result<()> {
    match directory {
        Some(directory) if !Path::new(directory).is_absolute() => {
            Err(Error::Invalid("the folder must be an absolute path"))
        }
        _ => Ok(()),
    }
}

pub(crate) fn check_connections(connections: Option<u32>) -> Result<()> {
    match connections {
        Some(count) if !(1..=64).contains(&count) => {
            Err(Error::Invalid("use 1 to 64 connections per download"))
        }
        _ => Ok(()),
    }
}

pub(crate) fn check_headers(headers: &[Header]) -> Result<()> {
    for header in headers {
        if HeaderName::from_bytes(header.name.as_bytes()).is_err()
            || HeaderValue::from_bytes(header.value.as_bytes()).is_err()
        {
            return Err(Error::Invalid("invalid header"));
        }
    }
    Ok(())
}

fn check_user_agent(value: Option<&str>) -> Result<()> {
    match value {
        Some(value) if HeaderValue::from_str(value).is_err() => {
            Err(Error::Invalid("invalid user agent"))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(&format!("{text}:00-03:00")).unwrap()
    }

    #[test]
    fn schedule_covers_same_day_and_midnight() {
        // 2026-12-07 is a Monday.
        let day = Schedule {
            days: vec![1],
            start_minute: 8 * 60,
            end_minute: 18 * 60,
        };
        assert!(day.contains(at("2026-12-07T08:00")));
        assert!(!day.contains(at("2026-12-07T18:00")));
        assert!(!day.contains(at("2026-12-08T09:00")));

        let night = Schedule {
            days: vec![1],
            start_minute: 22 * 60,
            end_minute: 6 * 60,
        };
        assert!(!night.contains(at("2026-12-07T05:00")));
        assert!(night.contains(at("2026-12-07T22:00")));
        assert!(night.contains(at("2026-12-08T05:59")));
        assert!(!night.contains(at("2026-12-08T06:00")));
        assert!(!night.contains(at("2026-12-08T22:00")));

        // Saturday also carries over into Sunday.
        let saturday = Schedule {
            days: vec![6],
            ..night
        };
        assert!(saturday.contains(at("2026-12-13T01:00")));
    }

    fn rule(host: &str) -> ServerRule {
        let mut rule = ServerRule {
            id: 0,
            host: host.into(),
            connections: None,
            protocol: None,
            speed_limit: None,
            user_agent: None,
            username: None,
        };
        rule.normalize().unwrap();
        rule
    }

    #[test]
    fn most_specific_rule_wins() {
        let rules = || vec![rule("*.A.com"), rule("*.b.a.com"), rule("x.b.a.com")];
        let host = |host| best_rule(rules(), host).map(|rule| rule.host);
        assert_eq!(host("x.b.a.com").as_deref(), Some("x.b.a.com"));
        assert_eq!(host("y.b.a.com").as_deref(), Some("*.b.a.com"));
        assert_eq!(host("c.a.com").as_deref(), Some("*.a.com"));
        assert_eq!(host("a.com"), None);
        assert_eq!(host("bada.com"), None);
        for invalid in ["", "a/b", "u@a.com", "a.*.com", "a.com:80/", "a.com:81"] {
            let mut rule = rule("a");
            rule.host = invalid.into();
            assert!(rule.normalize().is_err(), "{invalid}");
        }
    }

    #[test]
    fn category_matches_whole_extensions() {
        let mut category = Category {
            id: 0,
            name: "c".into(),
            extensions: vec![".ZIP".into(), "tar.gz".into(), " ".into()],
            directory: None,
            enabled: true,
        };
        category.normalize().unwrap();
        assert!(category.matches("a.Zip") && category.matches("a.tar.gz"));
        assert!(!category.matches("azip") && !category.matches("a.gz") && !category.matches("a."));
    }
}
