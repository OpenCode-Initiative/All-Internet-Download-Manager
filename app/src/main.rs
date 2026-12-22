//! Desktop application. One instance per user: a second one asks the first
//! to show its window and exits.

// No extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod clipboard;
mod commands;
mod events;
mod i18n;
mod state;
mod thumbs;
#[cfg(target_os = "linux")]
mod titlebar;
mod tray;

use aidm_ipc::{Endpoint, Error as IpcError, Request, Server};
use aidm_storage::{Error as StorageError, Manager as Downloads};
use state::{AppState, show_main};
use tauri::{Manager as _, RunEvent, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_dialog::{DialogExt as _, MessageDialogKind};

/// Database file inside the app data folder.
const DATABASE: &str = "aidm.db";
/// Interface preferences file inside the app data folder.
const PREFS: &str = "preferencias.json";

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("AIDM_LOG")
                // Debug builds (`make dev`) show the app timings.
                .unwrap_or_else(|_| {
                    if cfg!(debug_assertions) {
                        "warn,aidm_app=info,aidm_media=info,aidm_storage=info".into()
                    } else {
                        "warn".into()
                    }
                }),
        )
        .with_writer(std::io::stderr)
        .init();

    let hidden = std::env::args().skip(1).any(|arg| arg == "--hidden");
    let server = match bind() {
        Ok(server) => server,
        Err(IpcError::AlreadyRunning) => {
            if !hidden {
                let _ = tauri::async_runtime::block_on(aidm_ipc::send(&Request::ShowApp));
            }
            return;
        }
        Err(error) => {
            // Without the channel the browser cannot hand over downloads, but
            // the window still works.
            tracing::warn!(%error, "local channel unavailable");
            None
        }
    };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::list,
            commands::history,
            commands::clear_history,
            commands::add,
            commands::add_batch,
            commands::start,
            commands::pause,
            commands::resume,
            commands::finish,
            commands::restart,
            commands::remove,
            commands::replace_url,
            commands::set_priority,
            commands::set_limits,
            commands::set_protocol,
            commands::move_to_queue,
            commands::reorder,
            commands::queues,
            commands::save_queue,
            commands::delete_queue,
            commands::categories,
            commands::save_category,
            commands::delete_category,
            commands::rules,
            commands::save_rule,
            commands::delete_rule,
            commands::quotas,
            commands::save_quota,
            commands::delete_quota,
            commands::settings,
            commands::save_settings,
            commands::overview,
            commands::inspect,
            commands::inspect_page,
            commands::check_ffmpeg,
            commands::check_yt_dlp,
            commands::open_file,
            commands::open_folder,
            commands::move_file,
            commands::pause_all,
            commands::resume_all,
            commands::prefs,
            commands::save_prefs,
            commands::autostart,
            commands::set_autostart,
            commands::quit,
            commands::pick_folder,
            commands::export_settings,
            commands::preview_settings_import,
            commands::import_settings,
            commands::thumbnail,
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::Resized(_) = event {
                let app = window.app_handle();
                if app.state::<AppState>().prefs().minimize_to_tray
                    && window.is_minimized().unwrap_or(false)
                {
                    let _ = window.hide();
                }
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                if app.state::<AppState>().prefs().close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    api.prevent_close();
                    tray::quit(app.clone());
                }
            }
        })
        .setup(move |app| {
            let data = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data)?;
            let state = app.state::<AppState>();
            state.load_prefs(data.join(PREFS));
            tray::create(app)?;
            #[cfg(target_os = "linux")]
            if let Some(window) = app.get_webview_window("main") {
                titlebar::let_clicks_through(&window);
            }

            let handle = app.handle().clone();
            match tauri::async_runtime::block_on(Downloads::open(data.join(DATABASE))) {
                Ok(manager) => {
                    state.set_manager(manager.clone());
                    events::forward(handle.clone(), manager);
                    tray::watch(handle.clone());
                    if let Some(server) = server {
                        bridge::serve(handle.clone(), server);
                    }
                }
                Err(error) => {
                    let message = match error {
                        StorageError::Busy => i18n::text(
                            "The database is in use by another AIDM process. \
                             Close it and open the app again.",
                            "O banco de dados está em uso por outro processo do AIDM. \
                             Feche-o e abra o aplicativo de novo.",
                        )
                        .to_owned(),
                        other => format!(
                            "{}: {other}",
                            i18n::text(
                                "Could not open the database",
                                "Não foi possível abrir o banco de dados"
                            )
                        ),
                    };
                    let exit = handle.clone();
                    app.dialog()
                        .message(message)
                        .title("All Internet Download Manager")
                        .kind(MessageDialogKind::Error)
                        .show(move |_| exit.exit(1));
                    return Ok(());
                }
            }
            clipboard::watch(handle.clone());
            if !hidden {
                show_main(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to start the interface");

    app.run(|app, event| {
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = event
        {
            // With no visible window the app keeps running in the tray.
            api.prevent_exit();
        } else if let RunEvent::Exit = event
            && let Some(manager) = app.state::<AppState>().try_manager()
        {
            tauri::async_runtime::block_on(manager.shutdown());
        }
    });
}

/// Binds the local channel inside the Tauri runtime, the same one the tasks use.
fn bind() -> Result<Option<Server>, IpcError> {
    tauri::async_runtime::block_on(async {
        let endpoint = Endpoint::current_user()?;
        Server::bind(&endpoint).map(Some)
    })
}
