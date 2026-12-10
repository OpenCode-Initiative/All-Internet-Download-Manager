//! Forwards the manager events to the window and notifies finished downloads.

use crate::i18n::text as tr;
use crate::state::AppState;
use aidm_storage::{Download, Event, Manager as Downloads, Status};
use std::collections::HashMap;
use tauri::{AppHandle, Emitter, Manager as _};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::broadcast::error::RecvError;

pub const EVENT: &str = "aidm://event";
/// The window must reload its lists: events were lost.
pub const RELOAD: &str = "aidm://reload";

pub fn forward(app: AppHandle, manager: Downloads) {
    tauri::async_runtime::spawn(async move {
        let mut events = manager.subscribe();
        let mut statuses: HashMap<i64, Status> = manager
            .list()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|d| (d.id, d.status))
            .collect();
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Event::DownloadUpdated { download } = &event {
                        let before = statuses.insert(download.id, download.status);
                        if before.is_some_and(|before| before != download.status) {
                            finished(&app, download);
                            crate::tray::refresh();
                        }
                    } else if let Event::DownloadAdded { download } = &event {
                        statuses.insert(download.id, download.status);
                        crate::tray::refresh();
                    } else if let Event::DownloadRemoved { id } = &event {
                        statuses.remove(id);
                        crate::tray::refresh();
                    }
                    let _ = app.emit(EVENT, &event);
                }
                Err(RecvError::Lagged(_)) => {
                    if let Ok(list) = manager.list().await {
                        statuses = list.into_iter().map(|d| (d.id, d.status)).collect();
                    }
                    let _ = app.emit(RELOAD, ());
                    crate::tray::refresh();
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

fn finished(app: &AppHandle, download: &Download) {
    if !app.state::<AppState>().prefs().notifications {
        return;
    }
    let name = download
        .file_name
        .as_deref()
        .unwrap_or_else(|| tr("file", "arquivo"));
    let (title, body) = match download.status {
        Status::Completed => (
            tr("Download completed", "Download concluído"),
            name.to_owned(),
        ),
        Status::Failed => (
            tr("Download failed", "Download com erro"),
            format!(
                "{name}: {}",
                download
                    .error
                    .as_deref()
                    .unwrap_or_else(|| tr("failed", "falha"))
            ),
        ),
        _ => return,
    };
    let _ = app.notification().builder().title(title).body(body).show();
}
