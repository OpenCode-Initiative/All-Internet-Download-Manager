//! Watches the clipboard and offers to download copied links.

use crate::state::AppState;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager as _};
use tauri_plugin_clipboard_manager::ClipboardExt;

pub const EVENT: &str = "aidm://clipboard";

/// Extensions that are usually downloads, not pages.
const EXTENSIONS: &[&str] = &[
    "7z", "aac", "apk", "avi", "bin", "bz2", "deb", "dmg", "doc", "docx", "epub", "exe", "flac",
    "gz", "img", "iso", "jar", "m3u8", "m4a", "m4v", "mkv", "mov", "mp3", "mp4", "mpd", "msi",
    "ogg", "pdf", "pkg", "ppt", "pptx", "rar", "rpm", "tar", "tgz", "wav", "webm", "xls", "xlsx",
    "xz", "zip", "zst",
];

pub fn watch(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        // Whatever was already copied when the app opened does not count.
        let mut last = app.clipboard().read_text().ok();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            if !app.state::<AppState>().prefs().clipboard {
                continue;
            }
            let Ok(text) = app.clipboard().read_text() else {
                continue;
            };
            if last.as_deref() == Some(text.as_str()) {
                continue;
            }
            last = Some(text.clone());
            if let Some(url) = downloadable(&text) {
                let _ = app.emit(EVENT, url);
            }
        }
    });
}

/// Returns the link if the text is only an http(s) URL of a file.
pub fn downloadable(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() > 8192 || text.contains(char::is_whitespace) {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let last = url.path_segments()?.next_back()?;
    let (_, extension) = last.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    EXTENSIONS
        .contains(&extension.as_str())
        .then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::downloadable;

    #[test]
    fn accepts_only_file_links() {
        assert!(downloadable(" https://example.com/a/b.ZIP?x=1 ").is_some());
        assert!(downloadable("https://example.com/video.m3u8").is_some());
        assert!(downloadable("https://example.com/page.html").is_none());
        assert!(downloadable("https://example.com/").is_none());
        assert!(downloadable("ftp://example.com/a.zip").is_none());
        assert!(downloadable("see https://example.com/a.zip").is_none());
    }
}
