//! System tray icon (notification area, menu bar or panel).
//!
//! The menu lists the 10 most recent downloads, with optional thumbnails. On
//! Linux (AppIndicator) a click on the icon always opens the native menu, so
//! the list lives there and not in a window of its own.

use crate::i18n::text as tr;
use crate::state::{AppState, show_main};
use aidm_storage::{Download, Status};
use std::path::PathBuf;
use std::time::Duration;
use tauri::image::Image;
use tauri::menu::{IconMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Emitter, Manager as _};
use tauri_plugin_opener::OpenerExt as _;
use tokio::sync::Notify;

const TRAY: &str = "main";
/// Asks the interface to show and select a download (id in the payload).
pub const SELECT: &str = "aidm://select";
/// Items in the recent section.
const RECENT: usize = 10;
/// Name characters shown in the menu.
const NAME_MAX: usize = 40;
/// Minimum interval between two menu rebuilds.
const REBUILD_GAP: Duration = Duration::from_secs(2);
const RECENT_PREFIX: &str = "recent:";

/// Signals that the menu is stale. Several signals in a row become a single
/// rebuild.
static DIRTY: Notify = Notify::const_new();

pub fn create(app: &App) -> tauri::Result<()> {
    let menu = Menu::new(app)?;
    let none = MenuItem::with_id(app, "none", no_recent(), false, None::<&str>)?;
    menu.append(&none)?;
    append_actions(app.handle(), &menu)?;
    let mut builder = TrayIconBuilder::with_id(TRAY)
        .tooltip("All Internet Download Manager")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main(app),
            "pause" => all(app.clone(), true),
            "resume" => all(app.clone(), false),
            "quit" => quit(app.clone()),
            other => {
                if let Some(id) = recent_id(other) {
                    open_recent(app.clone(), id);
                }
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

fn no_recent() -> &'static str {
    tr("No recent downloads", "Nenhum download recente")
}

/// "Show all...", pause, resume and quit, after the recent items.
fn append_actions(app: &AppHandle, menu: &Menu<tauri::Wry>) -> tauri::Result<()> {
    let show = MenuItem::with_id(
        app,
        "show",
        tr("Show all...", "Ver todos..."),
        true,
        None::<&str>,
    )?;
    let pause = MenuItem::with_id(
        app,
        "pause",
        tr("Pause all", "Pausar todos"),
        true,
        None::<&str>,
    )?;
    let resume = MenuItem::with_id(
        app,
        "resume",
        tr("Resume all", "Retomar todos"),
        true,
        None::<&str>,
    )?;
    let exit = MenuItem::with_id(app, "quit", tr("Quit", "Sair"), true, None::<&str>)?;
    menu.append_items(&[
        &show,
        &PredefinedMenuItem::separator(app)?,
        &pause,
        &resume,
        &PredefinedMenuItem::separator(app)?,
        &exit,
    ])
}

/// Keeps the menu current: rebuilds on each [`refresh`] signal, at most once
/// every [`REBUILD_GAP`]. A signal during the wait triggers one more rebuild.
pub fn watch(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            DIRTY.notified().await;
            if let Err(error) = rebuild(&app).await {
                tracing::warn!(%error, "failed to build the tray menu");
            }
            tokio::time::sleep(REBUILD_GAP).await;
        }
    });
    refresh();
}

/// A download was added, changed status or was removed, or the preferences changed.
pub fn refresh() {
    DIRTY.notify_one();
}

async fn rebuild(app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<AppState>();
    let Some(manager) = state.try_manager() else {
        return Ok(());
    };
    let Some(tray) = app.tray_by_id(TRAY) else {
        return Ok(());
    };
    let list = match manager.list().await {
        Ok(list) => recent(list),
        Err(error) => {
            tracing::warn!(%error, "failed to list the downloads for the tray");
            return Ok(());
        }
    };
    let thumbnails = state.prefs().tray_thumbnails;
    let ffmpeg = if thumbnails {
        manager
            .settings()
            .await
            .ok()
            .and_then(|s| s.ffmpeg)
            .map(PathBuf::from)
    } else {
        None
    };
    let cache = crate::commands::thumbs_dir(app).ok();

    let menu = Menu::new(app)?;
    if list.is_empty() {
        let none = MenuItem::with_id(app, "none", no_recent(), false, None::<&str>)?;
        menu.append(&none)?;
    }
    for download in &list {
        let icon = if thumbnails {
            Some(icon(download, cache.as_deref(), ffmpeg.clone()).await)
        } else {
            None
        };
        let item = IconMenuItem::with_id(
            app,
            format!("{RECENT_PREFIX}{}", download.id),
            label(download, crate::i18n::pt()),
            true,
            icon,
            None::<&str>,
        )?;
        menu.append(&item)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    append_actions(app, &menu)?;
    tray.set_menu(Some(menu))
}

/// Small preview of the completed file or, without one, the file type icon.
async fn icon(
    download: &Download,
    cache: Option<&std::path::Path>,
    ffmpeg: Option<PathBuf>,
) -> Image<'static> {
    let name = download.file_name.as_deref();
    let preview = match (
        cache,
        crate::thumbs::source(download.status, &download.directory, name),
    ) {
        (Some(cache), Some(source)) => {
            crate::thumbs::thumbnail(cache, download.id, &source, ffmpeg)
                .await
                .and_then(|jpeg| crate::thumbs::menu_icon(&jpeg))
        }
        _ => None,
    };
    let side = crate::thumbs::MENU_ICON;
    Image::new_owned(
        preview.unwrap_or_else(|| crate::thumbs::swatch(name)),
        side,
        side,
    )
}

/// The last [`RECENT`] downloads added, newest first.
fn recent(mut list: Vec<Download>) -> Vec<Download> {
    list.sort_by_key(|d| std::cmp::Reverse((d.created_at, d.id)));
    list.truncate(RECENT);
    list
}

fn recent_id(menu_id: &str) -> Option<i64> {
    menu_id.strip_prefix(RECENT_PREFIX)?.parse().ok()
}

/// "shortened name · status". Never shows the URL. `pt` picks Portuguese.
fn label(download: &Download, pt: bool) -> String {
    let name = download
        .file_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(if pt { "(sem nome)" } else { "(no name)" });
    // `&` marks the keyboard shortcut in the menu: `&&` shows the character.
    let name = shorten(name, NAME_MAX).replace('&', "&&");
    format!("{name} · {}", status_text(download, pt))
}

fn status_text(download: &Download, pt: bool) -> String {
    let pick = |en: &str, pt_br: &str| if pt { pt_br } else { en }.to_owned();
    match download.status {
        Status::Completed => match download.total_bytes.unwrap_or(download.downloaded_bytes) {
            0 => pick("Completed", "Concluído"),
            bytes => size(bytes, pt),
        },
        Status::Running => match download.total_bytes {
            Some(total) if total > 0 => {
                let percent = download.downloaded_bytes.saturating_mul(100) / total;
                format!("{}%", percent.min(100))
            }
            _ => pick("Downloading", "Baixando"),
        },
        Status::Queued => pick("Queued", "Na fila"),
        Status::Paused => pick("Paused", "Pausado"),
        Status::Failed => pick("Failed", "Falhou"),
    }
}

/// Shortens in the middle, so the end (with the extension) stays visible.
fn shorten(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
    if chars.len() <= max {
        return chars.into_iter().collect();
    }
    let tail = max / 3;
    let head = max - tail - 1;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// Size with one decimal place. Portuguese uses a decimal comma.
fn size(bytes: u64, pt: bool) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = format!("{value:.1} {}", UNITS[unit]);
    if pt { text.replace('.', ",") } else { text }
}

/// Completed with the file in place: opens the file. Otherwise (or if the
/// file is gone) shows the window with the item selected.
fn open_recent(app: AppHandle, id: i64) {
    tauri::async_runtime::spawn(async move {
        let Some(manager) = app.state::<AppState>().try_manager().cloned() else {
            return;
        };
        let Ok(download) = manager.get(id).await else {
            return;
        };
        if download.status == Status::Completed
            && let Some(name) = &download.file_name
        {
            let path = PathBuf::from(&download.directory).join(name);
            if path.is_file()
                && app
                    .opener()
                    .open_path(path.to_string_lossy(), None::<&str>)
                    .is_ok()
            {
                return;
            }
        }
        let window_app = app.clone();
        let _ = app.run_on_main_thread(move || {
            show_main(&window_app);
            let _ = window_app.emit(SELECT, id);
        });
    });
}

/// Pauses or resumes every download in the list.
pub fn all(app: AppHandle, pause: bool) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let Ok(manager) = state.manager() else {
            return;
        };
        let Ok(list) = manager.list().await else {
            return;
        };
        for download in list {
            let result = match (pause, download.status) {
                (true, Status::Running | Status::Queued) => manager.pause(download.id).await,
                (false, Status::Paused) => manager.resume(download.id).await,
                _ => Ok(()),
            };
            if let Err(error) = result {
                tracing::warn!(id = download.id, %error, "failed to change the download");
            }
        }
    });
}

/// Shuts the manager down before exiting, so progress is saved.
pub fn quit(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Some(manager) = app.state::<AppState>().try_manager() {
            manager.shutdown().await;
        }
        app.exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn download(id: i64, created_at: i64, name: Option<&str>, status: Status) -> Download {
        Download {
            id,
            url: "https://example.com/secret".into(),
            directory: "/tmp".into(),
            file_name: name.map(Into::into),
            status,
            total_bytes: None,
            downloaded_bytes: 0,
            error: None,
            http_version: None,
            sha256: None,
            created_at,
            started_at: None,
            finished_at: None,
            priority: 0,
            position: 0,
            queue_id: 1,
            category_id: None,
            connections: None,
            protocol: None,
            speed_limit: None,
            forced: false,
            has_secrets: false,
            media: None,
            group_id: None,
            group_name: None,
        }
    }

    #[test]
    fn picks_the_ten_newest() {
        let list: Vec<Download> = (1..=15)
            .map(|id| download(id, 1000 + id % 5, Some("a.zip"), Status::Queued))
            .collect();
        let ids: Vec<i64> = recent(list).iter().map(|d| d.id).collect();
        assert_eq!(ids, [14, 9, 4, 13, 8, 3, 12, 7, 2, 11]);
        assert!(recent(Vec::new()).is_empty());
    }

    #[test]
    fn line_text() {
        let mut done = download(1, 0, Some("Report & accounts.pdf"), Status::Completed);
        done.total_bytes = Some(4_718_592);
        assert_eq!(label(&done, false), "Report && accounts.pdf · 4.5 MB");
        assert_eq!(label(&done, true), "Report && accounts.pdf · 4,5 MB");

        let mut running = download(2, 0, Some("v.mp4"), Status::Running);
        running.total_bytes = Some(200);
        running.downloaded_bytes = 124;
        assert_eq!(label(&running, false), "v.mp4 · 62%");
        running.total_bytes = None;
        assert_eq!(label(&running, false), "v.mp4 · Downloading");
        assert_eq!(label(&running, true), "v.mp4 · Baixando");

        assert_eq!(
            label(&download(3, 0, None, Status::Failed), false),
            "(no name) · Failed"
        );
        assert_eq!(
            label(&download(3, 0, None, Status::Failed), true),
            "(sem nome) · Falhou"
        );
        assert_eq!(
            label(&download(4, 0, Some("a"), Status::Queued), false),
            "a · Queued"
        );
        let long = "a very long file name that is far too long for the menu.tar.gz";
        let line = label(&download(5, 0, Some(long), Status::Paused), false);
        let name = line.strip_suffix(" · Paused").unwrap();
        assert_eq!(name.chars().count(), NAME_MAX);
        assert!(name.starts_with("a very long file") && name.ends_with("menu.tar.gz"));
        assert!(name.contains('…'));
        assert!(!line.contains("example.com"));
    }

    #[test]
    fn sizes_and_ids() {
        assert_eq!(size(512, false), "512 B");
        assert_eq!(size(1536, false), "1.5 KB");
        assert_eq!(size(1536, true), "1,5 KB");
        assert_eq!(size(3 * 1024 * 1024 * 1024, false), "3.0 GB");
        assert_eq!(recent_id("recent:42"), Some(42));
        assert_eq!(recent_id("recent:x"), None);
        assert_eq!(recent_id("show"), None);
    }
}
