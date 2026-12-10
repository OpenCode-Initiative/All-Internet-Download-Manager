//! Commands called by the interface. Errors are returned as English text.

use crate::i18n::text as tr;
use crate::state::{AppState, Prefs};
use aidm_storage::{
    Added, Category, Credentials, Download, MediaInfo, NewDownload, Overview, Protocol, Queue,
    Quota, ServerRule, Settings,
};
use std::path::PathBuf;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_dialog::DialogExt as _;
use tauri_plugin_opener::OpenerExt as _;

type Answer<T> = Result<T, String>;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

macro_rules! call {
    ($state:expr, |$m:ident| $body:expr) => {{
        let $m = $state.manager()?;
        $body.await.map_err(text)
    }};
}

#[tauri::command]
pub async fn list(state: State<'_, AppState>) -> Answer<Vec<Download>> {
    call!(state, |m| m.list())
}

#[tauri::command]
pub async fn history(state: State<'_, AppState>, limit: u32, offset: u32) -> Answer<Vec<Download>> {
    call!(state, |m| m.history(limit, offset))
}

#[tauri::command]
pub async fn clear_history(state: State<'_, AppState>) -> Answer<()> {
    call!(state, |m| m.clear_history())
}

#[tauri::command]
pub async fn add(state: State<'_, AppState>, new: NewDownload) -> Answer<Added> {
    call!(state, |m| m.add(new))
}

#[tauri::command]
pub async fn add_batch(state: State<'_, AppState>, items: Vec<NewDownload>) -> Answer<Vec<Added>> {
    call!(state, |m| m.add_batch(items))
}

#[tauri::command]
pub async fn start(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.start(id))
}

#[tauri::command]
pub async fn pause(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.pause(id))
}

#[tauri::command]
pub async fn resume(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.resume(id))
}

/// Ends a live recording and keeps what was recorded.
#[tauri::command]
pub async fn finish(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.finish(id))
}

#[tauri::command]
pub async fn restart(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.restart(id))
}

#[tauri::command]
pub async fn remove(
    app: AppHandle,
    state: State<'_, AppState>,
    id: i64,
    delete_files: bool,
) -> Answer<()> {
    call!(state, |m| m.remove(id, delete_files))?;
    if let Ok(cache) = thumbs_dir(&app) {
        crate::thumbs::forget(&cache, id);
    }
    Ok(())
}

/// Folder of the Tiles view previews, inside the app data folder.
pub(crate) fn thumbs_dir(app: &AppHandle) -> Answer<PathBuf> {
    use tauri::Manager as _;
    Ok(app.path().app_data_dir().map_err(text)?.join("previas"))
}

/// Preview of a completed download as `data:image/jpeg;base64,...`, or
/// `None` if there is none. The file path comes from the database, never
/// from the UI.
#[tauri::command]
pub async fn thumbnail(
    app: AppHandle,
    state: State<'_, AppState>,
    id: i64,
) -> Answer<Option<String>> {
    use base64::Engine as _;
    let manager = state.manager()?;
    let download = manager.get(id).await.map_err(text)?;
    let Some(source) = crate::thumbs::source(
        download.status,
        &download.directory,
        download.file_name.as_deref(),
    ) else {
        return Ok(None);
    };
    let ffmpeg = manager
        .settings()
        .await
        .ok()
        .and_then(|s| s.ffmpeg)
        .map(PathBuf::from);
    let cache = thumbs_dir(&app)?;
    let jpeg = crate::thumbs::thumbnail(&cache, id, &source, ffmpeg).await;
    Ok(jpeg.map(|data| {
        let encoded = base64::engine::general_purpose::STANDARD.encode(data);
        format!("data:image/jpeg;base64,{encoded}")
    }))
}

#[tauri::command]
pub async fn replace_url(
    state: State<'_, AppState>,
    id: i64,
    url: String,
    credentials: Credentials,
) -> Answer<()> {
    call!(state, |m| m.replace_url(id, url, credentials))
}

#[tauri::command]
pub async fn set_priority(state: State<'_, AppState>, id: i64, priority: i32) -> Answer<()> {
    call!(state, |m| m.set_priority(id, priority))
}

#[tauri::command]
pub async fn set_limits(
    state: State<'_, AppState>,
    id: i64,
    connections: Option<u32>,
    speed_limit: Option<u64>,
) -> Answer<()> {
    call!(state, |m| m.set_limits(id, connections, speed_limit))
}

#[tauri::command]
pub async fn set_protocol(
    state: State<'_, AppState>,
    id: i64,
    protocol: Option<Protocol>,
) -> Answer<()> {
    call!(state, |m| m.set_protocol(id, protocol))
}

#[tauri::command]
pub async fn move_to_queue(state: State<'_, AppState>, id: i64, queue_id: i64) -> Answer<()> {
    call!(state, |m| m.move_to_queue(id, queue_id))
}

#[tauri::command]
pub async fn reorder(state: State<'_, AppState>, queue_id: i64, ids: Vec<i64>) -> Answer<()> {
    call!(state, |m| m.reorder(queue_id, ids))
}

#[tauri::command]
pub async fn queues(state: State<'_, AppState>) -> Answer<Vec<Queue>> {
    call!(state, |m| m.queues())
}

#[tauri::command]
pub async fn save_queue(state: State<'_, AppState>, queue: Queue) -> Answer<i64> {
    call!(state, |m| m.save_queue(queue))
}

#[tauri::command]
pub async fn delete_queue(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.delete_queue(id))
}

#[tauri::command]
pub async fn categories(state: State<'_, AppState>) -> Answer<Vec<Category>> {
    call!(state, |m| m.categories())
}

#[tauri::command]
pub async fn save_category(state: State<'_, AppState>, category: Category) -> Answer<i64> {
    call!(state, |m| m.save_category(category))
}

#[tauri::command]
pub async fn delete_category(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.delete_category(id))
}

#[tauri::command]
pub async fn rules(state: State<'_, AppState>) -> Answer<Vec<ServerRule>> {
    call!(state, |m| m.rules())
}

#[tauri::command]
pub async fn save_rule(
    state: State<'_, AppState>,
    rule: ServerRule,
    password: Option<String>,
) -> Answer<i64> {
    call!(state, |m| m.save_rule(rule, password))
}

#[tauri::command]
pub async fn delete_rule(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.delete_rule(id))
}

#[tauri::command]
pub async fn quotas(state: State<'_, AppState>) -> Answer<Vec<Quota>> {
    call!(state, |m| m.quotas())
}

#[tauri::command]
pub async fn save_quota(state: State<'_, AppState>, quota: Quota) -> Answer<i64> {
    call!(state, |m| m.save_quota(quota))
}

#[tauri::command]
pub async fn delete_quota(state: State<'_, AppState>, id: i64) -> Answer<()> {
    call!(state, |m| m.delete_quota(id))
}

#[tauri::command]
pub async fn settings(state: State<'_, AppState>) -> Answer<Settings> {
    call!(state, |m| m.settings())
}

#[tauri::command]
pub async fn save_settings(state: State<'_, AppState>, settings: Settings) -> Answer<()> {
    if let Some(folder) = settings.temp_dir.as_deref() {
        check_temp_dir(std::path::Path::new(folder))?;
    }
    call!(state, |m| m.save_settings(settings))
}

/// A fixed temporary folder must exist and accept files now: an error here is
/// better than downloads stopping later.
fn check_temp_dir(folder: &std::path::Path) -> Answer<()> {
    if !folder.is_absolute() {
        return Err("The temporary folder must be an absolute path.".into());
    }
    if !folder.is_dir() {
        return Err(format!(
            "The temporary folder {} does not exist.",
            folder.display()
        ));
    }
    let probe = folder.join(format!(".aidm-probe-{}", std::process::id()));
    std::fs::File::create_new(&probe)
        .map_err(|error| format!("Cannot write to the temporary folder: {error}"))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

#[tauri::command]
pub async fn overview(state: State<'_, AppState>) -> Answer<Overview> {
    call!(state, |m| m.overview())
}

/// Qualities and tracks of a stream. DRM comes back as a protected content error.
#[tauri::command]
pub async fn inspect(
    state: State<'_, AppState>,
    url: String,
    credentials: Credentials,
) -> Answer<MediaInfo> {
    call!(state, |m| m.inspect(url, credentials))
}

/// Qualities of a video page (YouTube and similar), listed by yt-dlp.
#[tauri::command]
pub async fn inspect_page(
    state: State<'_, AppState>,
    url: String,
) -> Answer<aidm_storage::PageInfo> {
    let url = url::Url::parse(url.trim()).map_err(|_| "invalid URL".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("use an http or https URL".into());
    }
    state.inspect_page(url).await
}

/// ffmpeg version, or an error if it is not found.
#[tauri::command]
pub async fn check_ffmpeg(state: State<'_, AppState>) -> Answer<String> {
    call!(state, |m| m.check_ffmpeg())
}

/// yt-dlp version, or an error if it is not found.
#[tauri::command]
pub async fn check_yt_dlp(state: State<'_, AppState>) -> Answer<String> {
    call!(state, |m| m.check_yt_dlp())
}

async fn path_of(state: &AppState, id: i64) -> Answer<PathBuf> {
    let download = state.manager()?.get(id).await.map_err(text)?;
    let directory = PathBuf::from(&download.directory);
    Ok(match download.file_name {
        Some(name) => directory.join(name),
        None => directory,
    })
}

#[tauri::command]
pub async fn open_file(app: AppHandle, state: State<'_, AppState>, id: i64) -> Answer<()> {
    let path = path_of(&state, id).await?;
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(text)
}

#[tauri::command]
pub async fn open_folder(app: AppHandle, state: State<'_, AppState>, id: i64) -> Answer<()> {
    let path = path_of(&state, id).await?;
    if path.is_file() {
        app.opener().reveal_item_in_dir(path).map_err(text)
    } else {
        let folder = if path.is_dir() {
            path
        } else {
            path.parent().map(PathBuf::from).unwrap_or(path)
        };
        app.opener()
            .open_path(folder.to_string_lossy(), None::<&str>)
            .map_err(text)
    }
}

/// Moves the file of a completed download to another folder.
#[tauri::command]
pub async fn move_file(state: State<'_, AppState>, id: i64, directory: String) -> Answer<()> {
    let manager = state.manager()?;
    let download = manager.get(id).await.map_err(text)?;
    if download.status != aidm_storage::Status::Completed {
        return Err("only a completed download can be moved".into());
    }
    let name = download.file_name.ok_or("the download has no file name")?;
    let from = PathBuf::from(&download.directory).join(&name);
    let to = PathBuf::from(&directory).join(&name);
    if to.exists() {
        return Err(format!("{name} already exists in the destination"));
    }
    let (source, target) = (from.clone(), to.clone());
    tauri::async_runtime::spawn_blocking(move || {
        // rename fails across disks: copy, then delete the source.
        std::fs::rename(&source, &target).or_else(|_| {
            std::fs::copy(&source, &target)?;
            std::fs::remove_file(&source)
        })
    })
    .await
    .map_err(text)?
    .map_err(text)?;
    manager.set_directory(id, directory).await.map_err(text)
}

#[tauri::command]
pub fn pause_all(app: AppHandle) {
    crate::tray::all(app, true);
}

#[tauri::command]
pub fn resume_all(app: AppHandle) {
    crate::tray::all(app, false);
}

#[tauri::command]
pub fn prefs(state: State<'_, AppState>) -> Prefs {
    state.prefs()
}

#[tauri::command]
pub fn save_prefs(state: State<'_, AppState>, prefs: Prefs) -> Answer<()> {
    state.save_prefs(prefs)
}

#[tauri::command]
pub fn autostart(app: AppHandle) -> Answer<bool> {
    app.autolaunch().is_enabled().map_err(text)
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Answer<()> {
    let launcher = app.autolaunch();
    if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    }
    .map_err(text)
}

#[tauri::command]
pub fn quit(app: AppHandle) {
    crate::tray::quit(app);
}

/// Folder picker. Blocks only this task, never the window thread.
#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Option<String> {
    app.dialog()
        .file()
        .blocking_pick_folder()
        .and_then(|folder| folder.into_path().ok())
        .map(|path| path.to_string_lossy().into_owned())
}

/// Asks where to save and writes the settings, without passwords or tokens.
/// Returns the path, or `None` if the user cancels.
#[tauri::command]
pub async fn export_settings(app: AppHandle, state: State<'_, AppState>) -> Answer<Option<String>> {
    let mut file = state.manager()?.export_settings().await.map_err(text)?;
    file.app = Some(serde_json::to_value(state.prefs()).map_err(text)?);
    let Some(path) = app
        .dialog()
        .file()
        .set_file_name(aidm_storage::SettingsFile::suggested_name())
        .add_filter(tr("AIDM settings", "Configurações do AIDM"), &["json"])
        .blocking_save_file()
        .and_then(|path| path.into_path().ok())
    else {
        return Ok(None);
    };
    // Writes next to it and swaps, so an old file is never left half written.
    let mut temporary = path.clone().into_os_string();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, file.to_json()).map_err(text)?;
    std::fs::rename(&temporary, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        text(error)
    })?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Summary of a file chosen for import, before confirming.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    path: String,
    summary: aidm_storage::ImportSummary,
    /// The file carries the interface preferences.
    prefs: bool,
}

/// Picks the file and tells what the import would do, without changing anything.
#[tauri::command]
pub async fn preview_settings_import(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Answer<Option<ImportPreview>> {
    let Some(path) = app
        .dialog()
        .file()
        .add_filter(tr("AIDM settings", "Configurações do AIDM"), &["json"])
        .blocking_pick_file()
        .and_then(|path| path.into_path().ok())
    else {
        return Ok(None);
    };
    let file = read_settings_file(&path)?;
    let prefs = settings_prefs(&file)?.is_some();
    let summary = state.manager()?.preview_import(file).await.map_err(text)?;
    Ok(Some(ImportPreview {
        path: path.to_string_lossy().into_owned(),
        summary,
        prefs,
    }))
}

/// Applies the confirmed file. It is read and validated again.
#[tauri::command]
pub async fn import_settings(
    state: State<'_, AppState>,
    path: String,
) -> Answer<aidm_storage::ImportSummary> {
    let file = read_settings_file(std::path::Path::new(&path))?;
    let prefs = settings_prefs(&file)?;
    let summary = state.manager()?.import_settings(file).await.map_err(text)?;
    if let Some(prefs) = prefs {
        state.save_prefs(prefs)?;
    }
    Ok(summary)
}

/// The file comes from outside: its size is checked before reading.
fn read_settings_file(path: &std::path::Path) -> Answer<aidm_storage::SettingsFile> {
    let size = std::fs::metadata(path).map_err(text)?.len();
    if size > aidm_storage::MAX_FILE_SIZE as u64 {
        return Err("the settings file is too large (1 MB maximum)".into());
    }
    let data = std::fs::read(path).map_err(text)?;
    aidm_storage::SettingsFile::parse(&data).map_err(text)
}

fn settings_prefs(file: &aidm_storage::SettingsFile) -> Answer<Option<Prefs>> {
    file.app
        .clone()
        .map(serde_json::from_value::<Prefs>)
        .transpose()
        .map_err(|_| "the preferences in the file are invalid".to_owned())
}
