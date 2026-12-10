//! Serves the native host over the local channel. Answers `Ok` only after the
//! download is saved in the database, because the browser drops its own copy
//! right after. The handler deadline is short, so nothing here waits for the
//! user.

use crate::i18n::text as tr;
use crate::state::{AppState, show_main};
use aidm_ipc::{
    AddDownload, AddMedia, Context, ItemResult, MediaKind, PageFormat, Request, Response, Server,
};
use aidm_storage::{Credentials, Header, MediaOptions, NewDownload, NewGroup};
use tauri::{AppHandle, Emitter, Manager as _};

/// Asks the interface to open the "Add" dialog with the URL from the browser.
pub const OPEN_ADD: &str = "aidm://open-add";
use tauri_plugin_notification::NotificationExt;

pub fn serve(app: AppHandle, server: Server) {
    tauri::async_runtime::spawn(async move {
        let handler_app = app.clone();
        let handler = move |request: Request| {
            let app = handler_app.clone();
            async move { handle(&app, request).await }
        };
        // Ends only with the process.
        server.serve(handler, std::future::pending()).await;
    });
}

async fn handle(app: &AppHandle, request: Request) -> Response {
    match request {
        Request::Ping => Response::Ok,
        Request::ShowApp => {
            let window_app = app.clone();
            let _ = app.run_on_main_thread(move || show_main(&window_app));
            Response::Ok
        }
        Request::OpenAdd(open) => {
            let window_app = app.clone();
            let _ = app.run_on_main_thread(move || {
                show_main(&window_app);
                let _ = window_app.emit(OPEN_ADD, open.url);
            });
            Response::Ok
        }
        Request::AddDownload(item) => single(app, file(item)).await,
        // Page video: nothing is lost in the browser, so the user picks folder
        // and format in the dialog before it is queued. Part of a batch (with a
        // group) is queued directly: it would be one dialog per item. With
        // `chosen`, the choice was already made in the browser (or the user
        // asked to download directly).
        Request::AddMedia(item)
            if item.kind == MediaKind::Page
                && item.group.is_none()
                && !item.chosen
                && app.state::<AppState>().prefs().confirm_page =>
        {
            let window_app = app.clone();
            let payload = serde_json::json!({ "url": item.url, "format": item.format });
            let _ = app.run_on_main_thread(move || {
                show_main(&window_app);
                let _ = window_app.emit(OPEN_ADD, payload);
            });
            Response::Ok
        }
        Request::AddMedia(item) => single(app, media(item)).await,
        Request::InspectPage(page) => {
            let state = app.state::<AppState>();
            let Ok(url) = url::Url::parse(&page.url) else {
                return Response::error("invalid URL");
            };
            let started = std::time::Instant::now();
            let result = state.inspect_page(url).await;
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                ok = result.is_ok(),
                "quality request served"
            );
            match result {
                Ok(info) => Response::Formats {
                    title: info.title,
                    formats: info
                        .formats
                        .into_iter()
                        .map(|f| PageFormat {
                            label: f.label,
                            format: f.format,
                            size: f.size,
                            container: f.container,
                        })
                        .collect(),
                },
                Err(error) => Response::error(error),
            }
        }
        Request::AddBatch(batch) => {
            let state = app.state::<AppState>();
            let manager = match state.manager() {
                Ok(manager) => manager,
                Err(message) => return Response::error(message),
            };
            // A single-item batch becomes a group only if it is part of a larger batch.
            let group = batch
                .group
                .filter(|_| batch.items.len() > 1 || batch.group_key.is_some())
                .map(|name| NewGroup {
                    name,
                    key: batch.group_key,
                });
            let items: Vec<NewDownload> = batch
                .items
                .into_iter()
                .map(|item| NewDownload {
                    group: group.clone(),
                    ..file(item)
                })
                .collect();
            let count = items.len();
            match manager.add_batch(items).await {
                Ok(added) => {
                    received(app, count);
                    Response::Batch {
                        // All three forms of `Added` mean the request is saved.
                        results: added.iter().map(|_| ItemResult::Ok).collect(),
                    }
                }
                Err(error) => Response::error(error),
            }
        }
    }
}

async fn single(app: &AppHandle, new: NewDownload) -> Response {
    let state = app.state::<AppState>();
    let manager = match state.manager() {
        Ok(manager) => manager,
        Err(message) => return Response::error(message),
    };
    match manager.add(new).await {
        Ok(_) => {
            received(app, 1);
            Response::Ok
        }
        Err(error) => Response::error(error),
    }
}

fn received(app: &AppHandle, count: usize) {
    if !app.state::<AppState>().prefs().notifications {
        return;
    }
    let body = match (count, crate::i18n::pt()) {
        (1, false) => "A download from the browser was queued.".to_owned(),
        (1, true) => "Um download do navegador entrou na fila.".to_owned(),
        (_, false) => format!("{count} downloads from the browser were queued."),
        (_, true) => format!("{count} downloads do navegador entraram na fila."),
    };
    let _ = app
        .notification()
        .builder()
        .title(tr("Download received", "Download recebido"))
        .body(body)
        .show();
}

fn file(item: AddDownload) -> NewDownload {
    request(item.id, item.url, item.context, None)
}

/// Media from a browser batch carries the batch group: the key is the same as
/// the other items, so they all land in the same group.
fn media(item: AddMedia) -> NewDownload {
    // The IPC already rejected output formats outside the fixed list.
    let (page_format, page_output) = match item.kind {
        MediaKind::Page => (item.format, item.output),
        MediaKind::Hls | MediaKind::Dash => (None, None),
    };
    let options = MediaOptions {
        page_format,
        page_output,
        ..MediaOptions::default()
    };
    let group = item.group.zip(item.group_key).map(|(name, key)| NewGroup {
        name,
        key: Some(key),
    });
    NewDownload {
        group,
        ..request(item.id, item.url, item.context, Some(options))
    }
}

fn request(id: String, url: String, context: Context, media: Option<MediaOptions>) -> NewDownload {
    NewDownload {
        url,
        file_name: context.file_name.clone(),
        // Relative: goes inside the category folder or the default one.
        directory: context.subfolder.as_deref().map(|path| {
            path.split('/')
                .collect::<std::path::PathBuf>()
                .to_string_lossy()
                .into_owned()
        }),
        credentials: credentials(&context),
        request_id: Some(id),
        media,
        ..NewDownload::default()
    }
}

/// The context becomes headers stored encrypted, only for the download origin.
fn credentials(context: &Context) -> Credentials {
    let mut headers = Vec::new();
    let mut push = |name: &str, value: &Option<String>| {
        if let Some(value) = value {
            headers.push(Header {
                name: name.to_owned(),
                value: value.clone(),
            });
        }
    };
    push("Referer", &context.referrer);
    push("User-Agent", &context.user_agent);
    push("Cookie", &context.cookies);
    for (name, value) in &context.headers {
        headers.push(Header {
            name: name.clone(),
            value: value.clone(),
        });
    }
    Credentials {
        headers,
        ..Credentials::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_becomes_headers_and_request_id() {
        let context = Context {
            referrer: Some("https://example.com/page".into()),
            cookies: Some("a=1".into()),
            file_name: Some("file.zip".into()),
            ..Context::default()
        };
        let new = request(
            "request-1".into(),
            "https://example.com/a.zip".into(),
            context,
            None,
        );
        assert_eq!(new.request_id.as_deref(), Some("request-1"));
        assert_eq!(new.file_name.as_deref(), Some("file.zip"));
        let names: Vec<_> = new
            .credentials
            .headers
            .iter()
            .map(|h| h.name.as_str())
            .collect();
        assert_eq!(names, ["Referer", "Cookie"]);
        assert!(new.media.is_none());
    }

    #[test]
    fn media_keeps_the_batch_group() {
        let key = "0b7c1f52-6d0e-4c5e-9a39-5f1d2c3b4a59";
        let item = |group: Option<&str>, key: Option<&str>| AddMedia {
            id: "request-2".into(),
            url: "https://example.com/v.m3u8".into(),
            kind: MediaKind::Hls,
            format: None,
            group: group.map(Into::into),
            group_key: key.map(Into::into),
            output: None,
            chosen: false,
            context: Context::default(),
        };
        let new = media(item(Some("Chapter 5"), Some(key)));
        let group = new.group.expect("has a group");
        assert_eq!(group.name, "Chapter 5");
        assert_eq!(group.key.as_deref(), Some(key));
        assert!(new.media.is_some());
        assert!(media(item(None, None)).group.is_none());
        // Without a key it cannot join the other items: no group.
        assert!(media(item(Some("a"), None)).group.is_none());
    }

    /// Choice made in the browser panel: quality, output format and subfolder
    /// reach the job.
    #[test]
    fn page_choice_reaches_the_job() {
        let new = media(AddMedia {
            id: "request-3".into(),
            url: "https://example.com/watch?v=1".into(),
            kind: MediaKind::Page,
            format: Some("ba[ext=m4a]/ba".into()),
            group: None,
            group_key: None,
            output: Some("mp3".into()),
            chosen: true,
            context: Context {
                subfolder: Some("Music/New".into()),
                ..Context::default()
            },
        });
        let options = new.media.expect("is media");
        assert_eq!(options.page_format.as_deref(), Some("ba[ext=m4a]/ba"));
        assert_eq!(options.page_output.as_deref(), Some("mp3"));
        let expected: std::path::PathBuf = ["Music", "New"].iter().collect();
        assert_eq!(new.directory.as_deref(), expected.to_str());
    }

    /// The IPC list is the same one the app's yt-dlp accepts.
    #[test]
    fn ipc_outputs_match_the_media_crate() {
        assert_eq!(aidm_ipc::MEDIA_OUTPUTS, aidm_media::PAGE_OUTPUTS);
    }
}
