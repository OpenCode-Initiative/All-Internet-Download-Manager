//! State shared by commands, tasks and the tray.

use aidm_storage::Manager as Downloads;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager as _};

/// Interface-only preferences. The engine ones live in `Settings`, in the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub notifications: bool,
    /// Offers to download links copied to the clipboard.
    pub clipboard: bool,
    /// Closing the window only hides the app in the tray.
    pub close_to_tray: bool,
    /// Minimizing the window hides it in the tray.
    pub minimize_to_tray: bool,
    /// A page video from the browser opens the "Add" dialog (folder and
    /// format) instead of going straight to the queue.
    pub confirm_page: bool,
    /// Thumbnails of the recent downloads in the tray menu.
    pub tray_thumbnails: bool,
    /// Interface language: "auto" (follows the system), "en" or "pt-BR".
    pub language: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            notifications: true,
            clipboard: false,
            close_to_tray: true,
            minimize_to_tray: true,
            confirm_page: true,
            tray_thumbnails: true,
            language: "auto".to_owned(),
        }
    }
}

pub struct AppState {
    manager: OnceLock<Downloads>,
    prefs: Mutex<Prefs>,
    prefs_path: OnceLock<PathBuf>,
    /// Qualities already listed: the extension asks before the click and the
    /// "Add" dialog asks again right after.
    pages: Mutex<HashMap<String, (Instant, aidm_storage::PageInfo)>>,
}

/// How long a quality list stays valid. yt-dlp URLs expire within hours; the
/// list is fetched again at download time anyway.
const PAGE_TTL: Duration = Duration::from_secs(10 * 60);
const PAGE_CACHE_MAX: usize = 64;

impl AppState {
    pub fn new() -> Self {
        Self {
            manager: OnceLock::new(),
            prefs: Mutex::new(Prefs::default()),
            prefs_path: OnceLock::new(),
            pages: Mutex::default(),
        }
    }

    pub fn set_manager(&self, manager: Downloads) {
        let _ = self.manager.set(manager);
    }

    pub fn manager(&self) -> Result<&Downloads, String> {
        self.manager
            .get()
            .ok_or_else(|| "the download manager is not available".to_owned())
    }

    pub fn try_manager(&self) -> Option<&Downloads> {
        self.manager.get()
    }

    /// Qualities of a page from yt-dlp, with a short per-URL cache.
    pub async fn inspect_page(&self, url: url::Url) -> Result<aidm_storage::PageInfo, String> {
        let key = url.to_string();
        if let Ok(pages) = self.pages.lock()
            && let Some((when, info)) = pages.get(&key)
            && when.elapsed() < PAGE_TTL
        {
            return Ok(info.clone());
        }
        let manager = self.manager()?.clone();
        let info = manager.inspect_page(url).await.map_err(|e| e.to_string())?;
        if let Ok(mut pages) = self.pages.lock() {
            pages.retain(|_, (when, _)| when.elapsed() < PAGE_TTL);
            if pages.len() >= PAGE_CACHE_MAX {
                pages.clear();
            }
            pages.insert(key, (Instant::now(), info.clone()));
        }
        Ok(info)
    }

    pub fn prefs(&self) -> Prefs {
        self.prefs.lock().map(|p| p.clone()).unwrap_or_default()
    }

    /// Reads the saved preferences. An unreadable file falls back to the defaults.
    pub fn load_prefs(&self, path: PathBuf) {
        let loaded = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Prefs>(&data).ok())
            .unwrap_or_default();
        crate::i18n::set_language(&loaded.language);
        if let Ok(mut prefs) = self.prefs.lock() {
            *prefs = loaded;
        }
        let _ = self.prefs_path.set(path);
    }

    pub fn save_prefs(&self, new: Prefs) -> Result<(), String> {
        if let Some(path) = self.prefs_path.get() {
            let data = serde_json::to_vec_pretty(&new).map_err(|e| e.to_string())?;
            let temporary = path.with_extension("json.tmp");
            std::fs::write(&temporary, data).map_err(|e| e.to_string())?;
            std::fs::rename(&temporary, path).map_err(|e| e.to_string())?;
        }
        crate::i18n::set_language(&new.language);
        if let Ok(mut prefs) = self.prefs.lock() {
            *prefs = new;
        }
        // The thumbnails and language preferences change the tray menu.
        crate::tray::refresh();
        Ok(())
    }
}

/// Shows and focuses the main window.
pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
