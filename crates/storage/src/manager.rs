//! Async interface used by the app.

use crate::clients::Clients;
use crate::job::parse_sha256;
use crate::limits::Limits;
use crate::scheduler::{Action, Command, Message, Scheduler};
use crate::store::{Prepared, Record, Store};
use crate::types::*;
use crate::vault::{Field, KeyringVault, Sealer, Secret, SecretVault, Secrets};
use crate::{Error, Result};
use aidm_core::{ClientOptions, HttpClient, Url};
use chrono::{DateTime, FixedOffset, Local};
use percent_encoding::percent_decode_str;
use std::cell::LazyCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tokio::task::spawn_blocking;

/// Local time, replaceable in schedule and quota tests.
pub type Clock = Arc<dyn Fn() -> DateTime<FixedOffset> + Send + Sync>;

/// State shared by the `Manager`, the scheduler and the downloads. Methods block.
pub(crate) struct Shared {
    pub store: Store,
    pub wake: Notify,
    pub limits: Limits,
    secrets: Secrets,
    /// Shared, to reuse what is already known about each server.
    pub clients: Clients,
    clock: Clock,
    events: broadcast::Sender<Event>,
    /// Keeps events in the same order as the writes.
    order: Mutex<()>,
}

impl Shared {
    pub async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        action: impl FnOnce(&Shared) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let shared = self.clone();
        spawn_blocking(move || action(&shared))
            .await
            .map_err(std::io::Error::from)?
    }

    pub fn emit(&self, event: Event) {
        // Only fails if nobody is listening.
        let _ = self.events.send(event);
    }

    pub fn storage_error(&self, error: &Error) {
        self.emit(Event::StorageError {
            message: error.to_string(),
        });
    }

    pub fn now(&self) -> i64 {
        (self.clock)().timestamp_millis()
    }

    /// Changes a download and notifies the UI.
    pub fn change(&self, action: impl FnOnce(&Store) -> Result<Record>) -> Result<Record> {
        let _order = self.order.lock().unwrap_or_else(PoisonError::into_inner);
        let record = action(&self.store)?;
        self.emit(Event::DownloadUpdated {
            download: record.download.clone(),
        });
        Ok(record)
    }

    /// Deletes downloads and notifies the UI.
    pub fn removed(&self, action: impl FnOnce(&Store) -> Result<Vec<i64>>) -> Result<()> {
        let _order = self.order.lock().unwrap_or_else(PoisonError::into_inner);
        for id in action(&self.store)? {
            self.emit(Event::DownloadRemoved { id });
        }
        Ok(())
    }

    pub fn overview(&self) -> Result<Overview> {
        let now = (self.clock)();
        let queues = self.store.queues()?;
        let exhausted: Vec<Quota> = self
            .store
            .quotas(now.timestamp_millis())?
            .into_iter()
            .filter(|quota| quota.used_bytes >= quota.bytes)
            .collect();
        Ok(Overview {
            open_queues: queues
                .iter()
                .filter(|queue| queue.is_open(now))
                .map(|queue| queue.id)
                .collect(),
            quota_exhausted: !exhausted.is_empty(),
            quota_releases_at: exhausted.iter().filter_map(Quota::releases_at).max(),
        })
    }

    /// Going on without the credential would download, for example, a login page.
    pub fn open(&self, field: Field, sealed: &[u8]) -> Result<String> {
        self.secrets
            .open(field, sealed)
            .and_then(|value| String::from_utf8(value).map_err(|_| "invalid text".into()))
            .map_err(|message| {
                self.emit(Event::VaultUnavailable { message });
                Error::MissingSecret
            })
    }

    /// Fetches the key before the transaction, so the keychain never holds up the database.
    fn sealer(&self) -> Sealer {
        let (sealer, reason) = self.secrets.sealer();
        if let Some(message) = reason {
            self.emit(Event::VaultUnavailable { message });
        }
        sealer
    }

    fn protect(&self, value: Option<String>) -> Result<Option<Secret>> {
        value
            .map(|value| self.sealer().secret(value.into_bytes()))
            .transpose()
    }

    fn configured(&self, scope: ConfigScope) {
        self.emit(Event::ConfigChanged { scope });
        self.wake.notify_one();
    }
}

/// Runs the queues. Clones share the same manager.
///
/// Call `shutdown` before closing the app, to save progress.
#[derive(Clone)]
pub struct Manager {
    shared: Arc<Shared>,
    messages: mpsc::Sender<Message>,
}

impl Manager {
    /// Opens or creates the database and resumes pending downloads.
    pub async fn open(database: impl Into<PathBuf>) -> Result<Self> {
        Self::with(
            database,
            Arc::new(KeyringVault),
            Arc::new(|| Local::now().fixed_offset()),
        )
        .await
    }

    pub async fn with(
        database: impl Into<PathBuf>,
        vault: Arc<dyn SecretVault>,
        clock: Clock,
    ) -> Result<Self> {
        let database = database.into();
        let store = spawn_blocking(move || Store::open(&database))
            .await
            .map_err(std::io::Error::from)??;
        let shared = Arc::new(Shared {
            store,
            wake: Notify::new(),
            limits: Limits::new(),
            secrets: Secrets::new(vault)?,
            clients: Clients::default(),
            clock,
            events: broadcast::channel(1024).0,
            order: Mutex::default(),
        });
        let (messages, receiver) = mpsc::channel(64);
        tokio::spawn(Scheduler::new(shared.clone()).run(receiver));
        Ok(Self { shared, messages })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.shared.events.subscribe()
    }

    pub async fn add(&self, new: NewDownload) -> Result<Added> {
        let mut results = self.add_batch(vec![new]).await?;
        Ok(results.remove(0))
    }

    /// Adds all or none, with the results in the same order. Repeated requests
    /// neither create another download nor block the new ones.
    pub async fn add_batch(&self, items: Vec<NewDownload>) -> Result<Vec<Added>> {
        if items.iter().any(|new| {
            let id = new.request_id.as_deref();
            id.is_some_and(|id| id.is_empty() || id.len() > 64)
        }) {
            return Err(Error::Invalid("invalid request id"));
        }
        self.shared
            .blocking(move |shared| {
                // One keychain lookup for the whole batch, and only if there is a secret.
                let sealer = LazyCell::new(|| shared.sealer());
                let items = items
                    .into_iter()
                    .map(|mut new| (new.request_id.take(), prepare(new, &sealer)))
                    .collect();
                let order = shared.order.lock().unwrap_or_else(PoisonError::into_inner);
                let results = shared.store.add(items, shared.now())?;
                for result in &results {
                    if let Added::Created(download) = result {
                        shared.emit(Event::DownloadAdded {
                            download: download.clone(),
                        });
                    }
                }
                drop(order);
                shared.wake.notify_one();
                Ok(results)
            })
            .await
    }

    pub async fn get(&self, id: i64) -> Result<Download> {
        self.shared
            .blocking(move |shared| Ok(shared.store.record(id)?.download))
            .await
    }

    /// All downloads, in queue order.
    pub async fn list(&self) -> Result<Vec<Download>> {
        self.shared
            .blocking(|shared| shared.store.downloads())
            .await
    }

    /// Completed ones, newest first.
    pub async fn history(&self, limit: u32, offset: u32) -> Result<Vec<Download>> {
        self.shared
            .blocking(move |shared| shared.store.history(limit, offset))
            .await
    }

    /// Forgets the completed ones without deleting the files.
    pub async fn clear_history(&self) -> Result<()> {
        self.shared
            .blocking(|shared| shared.removed(Store::clear_history))
            .await
    }

    /// Starts even if the queue is paused or outside its schedule. Still honors the
    /// free slots and the quota.
    pub async fn start(&self, id: i64) -> Result<()> {
        self.send(id, Action::Start).await
    }

    /// Returns once the files are released and the progress is saved.
    pub async fn pause(&self, id: i64) -> Result<()> {
        self.send(id, Action::Pause).await
    }

    /// Puts a paused or failed download back in the queue.
    pub async fn resume(&self, id: i64) -> Result<()> {
        self.send(id, Action::Resume).await
    }

    /// Ends a running live recording and builds the file. To stop without building
    /// it, use `pause`: the segments are kept to continue later.
    pub async fn finish(&self, id: i64) -> Result<()> {
        self.send(id, Action::Finish).await
    }

    /// Qualities, tracks and subtitles of an HLS or DASH stream, with the server
    /// rules and the proxy applied.
    pub async fn inspect(
        &self,
        url: String,
        mut credentials: Credentials,
    ) -> Result<aidm_media::MediaInfo> {
        let (clean, full) = clean_url(&url, &mut credentials)?;
        let full = match full {
            Some(full) => Url::parse(&full).map_err(|_| Error::Invalid("invalid URL"))?,
            None => clean,
        };
        let access = self
            .shared
            .blocking(move |shared| crate::job::resolve(shared, full, credentials, None, None))
            .await?;
        let info = crate::job::on_own_thread(move || async move {
            aidm_media::inspect(
                &access.client,
                &access.url,
                &access.headers,
                access.auth.as_ref(),
            )
            .await
        });
        Ok(info.await.map_err(|_| no_answer())??)
    }

    /// Version of the configured ffmpeg, or an error if it is not found.
    pub async fn check_ffmpeg(&self) -> Result<String> {
        let settings = self.settings().await?;
        let path = settings.ffmpeg.map(std::path::PathBuf::from);
        let version = crate::job::on_own_thread(move || async move {
            aidm_media::check_ffmpeg(path.as_deref()).await
        });
        Ok(version.await.map_err(|_| no_answer())??)
    }

    /// Version of the configured yt-dlp, or an error if it is not found.
    pub async fn check_yt_dlp(&self) -> Result<String> {
        let settings = self.settings().await?;
        let path = settings.yt_dlp.map(std::path::PathBuf::from);
        let version = crate::job::on_own_thread(move || async move {
            aidm_media::check_yt_dlp(path.as_deref()).await
        });
        Ok(version.await.map_err(|_| no_answer())??)
    }

    /// Video qualities of a web page, through yt-dlp.
    pub async fn inspect_page(&self, url: aidm_core::Url) -> Result<aidm_media::PageInfo> {
        let settings = self.settings().await?;
        let path = settings.yt_dlp.map(std::path::PathBuf::from);
        // Spotify: the tracks come from the public page and the audio from YouTube.
        if let Some(link) = aidm_media::spotify_link(&url) {
            let access = self
                .shared
                .blocking(move |shared| {
                    crate::job::resolve(shared, url, Credentials::default(), None, None)
                })
                .await?;
            let client = access.client;
            let info = crate::job::on_own_thread(move || async move {
                aidm_media::inspect_spotify(&client, path.as_deref(), &link).await
            });
            return Ok(info.await.map_err(|_| no_answer())??);
        }
        let info = crate::job::on_own_thread(move || async move {
            aidm_media::inspect_page(path.as_deref(), &url).await
        });
        Ok(info.await.map_err(|_| no_answer())??)
    }

    /// Discards the partial data and downloads again.
    pub async fn restart(&self, id: i64) -> Result<()> {
        self.send(id, Action::Restart).await
    }

    /// Partial data is always deleted. `delete_files` also deletes the completed
    /// file.
    pub async fn remove(&self, id: i64, delete_files: bool) -> Result<()> {
        self.send(id, Action::Remove { delete_files }).await
    }

    /// Replaces an expired address and keeps the progress if the server sends the same
    /// strong `ETag`. Without new credentials, the current ones are kept for the same origin.
    pub async fn replace_url(
        &self,
        id: i64,
        url: String,
        mut credentials: Credentials,
    ) -> Result<()> {
        let (url, full_url) = clean_url(&url, &mut credentials)?;
        let credentials = encode(&credentials)?;
        let action = self
            .shared
            .blocking(move |shared| {
                Ok(Action::ReplaceUrl {
                    url,
                    url_secret: shared.protect(full_url)?,
                    credentials: shared.protect(credentials)?,
                })
            })
            .await?;
        self.send(id, action).await
    }

    /// Higher starts first. Does not interrupt the ones already running.
    pub async fn set_priority(&self, id: i64, priority: i32) -> Result<()> {
        self.change(move |store| store.set_priority(id, priority))
            .await
    }

    /// The speed applies immediately and the connections from the next start. `None`
    /// inherits from the rule or the global setting.
    pub async fn set_limits(
        &self,
        id: i64,
        connections: Option<u32>,
        speed_limit: Option<u64>,
    ) -> Result<()> {
        check_connections(connections)?;
        self.change(move |store| store.set_limits(id, connections, speed_limit))
            .await
    }

    /// Applies from the next start. `None` inherits from the rule or the global setting.
    pub async fn set_protocol(&self, id: i64, protocol: Option<Protocol>) -> Result<()> {
        self.change(move |store| store.set_protocol(id, protocol))
            .await
    }

    /// Records the new folder of a completed download, after the file was moved.
    pub async fn set_directory(&self, id: i64, directory: String) -> Result<()> {
        self.change(move |store| store.set_directory(id, &directory))
            .await
    }

    pub async fn move_to_queue(&self, id: i64, queue_id: i64) -> Result<()> {
        self.change(move |store| store.move_to_queue(id, queue_id))
            .await
    }

    /// Sets the queue order. Omitted ones go after.
    pub async fn reorder(&self, queue_id: i64, ids: Vec<i64>) -> Result<()> {
        self.shared
            .blocking(move |shared| {
                shared.store.reorder(queue_id, &ids)?;
                shared.emit(Event::OrderChanged { queue_id });
                shared.wake.notify_one();
                Ok(())
            })
            .await
    }

    pub async fn queues(&self) -> Result<Vec<Queue>> {
        self.shared.blocking(|shared| shared.store.queues()).await
    }

    /// Creates if `id` is 0 and returns the id, like the other `save_*`.
    pub async fn save_queue(&self, mut queue: Queue) -> Result<i64> {
        queue.normalize()?;
        self.configure(ConfigScope::Queues, move |shared| {
            shared.store.save_queue(&queue)
        })
        .await
    }

    /// The downloads go to the main queue.
    pub async fn delete_queue(&self, id: i64) -> Result<()> {
        self.configure(ConfigScope::Queues, move |shared| {
            shared.store.delete_queue(id)?;
            shared.emit(Event::OrderChanged {
                queue_id: DEFAULT_QUEUE,
            });
            Ok(())
        })
        .await
    }

    pub async fn categories(&self) -> Result<Vec<Category>> {
        self.shared
            .blocking(|shared| shared.store.categories())
            .await
    }

    pub async fn save_category(&self, mut category: Category) -> Result<i64> {
        category.normalize()?;
        self.configure(ConfigScope::Categories, move |shared| {
            shared.store.save_category(&category)
        })
        .await
    }

    /// The downloads are left without a category.
    pub async fn delete_category(&self, id: i64) -> Result<()> {
        self.configure(ConfigScope::Categories, move |shared| {
            shared.store.delete_category(id)
        })
        .await
    }

    pub async fn rules(&self) -> Result<Vec<ServerRule>> {
        self.shared
            .blocking(|shared| {
                let rules = shared.store.rules()?;
                Ok(rules.into_iter().map(|stored| stored.rule).collect())
            })
            .await
    }

    /// Without `password`, the current password is kept if the server and the user do not change.
    pub async fn save_rule(&self, mut rule: ServerRule, password: Option<String>) -> Result<i64> {
        rule.normalize()?;
        if rule.username.is_none() && password.is_some() {
            return Err(Error::Invalid("enter the user for the password"));
        }
        self.configure(ConfigScope::Rules, move |shared| {
            let password = shared.protect(password)?;
            shared.store.save_rule(&rule, password.as_ref())
        })
        .await
    }

    pub async fn delete_rule(&self, id: i64) -> Result<()> {
        self.configure(ConfigScope::Rules, move |shared| {
            shared.store.delete_rule(id)
        })
        .await
    }

    pub async fn quotas(&self) -> Result<Vec<Quota>> {
        self.shared
            .blocking(|shared| shared.store.quotas(shared.now()))
            .await
    }

    pub async fn save_quota(&self, quota: Quota) -> Result<i64> {
        quota.normalize()?;
        self.configure(ConfigScope::Quotas, move |shared| {
            shared.store.save_quota(&quota)
        })
        .await
    }

    pub async fn delete_quota(&self, id: i64) -> Result<()> {
        self.configure(ConfigScope::Quotas, move |shared| {
            shared.store.delete_quota(id)
        })
        .await
    }

    pub async fn settings(&self) -> Result<Settings> {
        self.shared
            .blocking(|shared| Ok(shared.store.settings()?.0))
            .await
    }

    pub async fn save_settings(&self, mut settings: Settings) -> Result<()> {
        let secret = clean_settings(&mut settings)?;
        self.configure(ConfigScope::Settings, move |shared| {
            check_certificates(settings.ca_pem.as_deref())?;
            let secret = shared.protect(secret)?;
            shared.store.save_settings(&settings, secret.as_ref())
        })
        .await
    }

    /// Settings without passwords or tokens, to take to another machine.
    pub async fn export_settings(&self) -> Result<crate::SettingsFile> {
        self.shared.blocking(crate::export::export).await
    }

    /// Tells what `import_settings` would do, without changing anything.
    pub async fn preview_import(&self, file: crate::SettingsFile) -> Result<crate::ImportSummary> {
        self.shared
            .blocking(move |shared| crate::export::import(shared, file, false))
            .await
    }

    /// Replaces the general settings and merges queues, categories, rules and
    /// quotas, all or nothing. Nothing is deleted.
    pub async fn import_settings(&self, file: crate::SettingsFile) -> Result<crate::ImportSummary> {
        self.shared
            .blocking(move |shared| {
                let summary = crate::export::import(shared, file, true)?;
                shared.limits.update(&shared.store)?;
                for scope in [
                    ConfigScope::Settings,
                    ConfigScope::Queues,
                    ConfigScope::Categories,
                    ConfigScope::Rules,
                    ConfigScope::Quotas,
                ] {
                    shared.configured(scope);
                }
                Ok(summary)
            })
            .await
    }

    pub async fn overview(&self) -> Result<Overview> {
        self.shared.blocking(Shared::overview).await
    }

    /// Stops the downloads, saves the progress and closes the database. The ones that
    /// were running continue on the next launch.
    pub async fn shutdown(&self) {
        let (reply, done) = oneshot::channel();
        if self.messages.send(Message::Shutdown(reply)).await.is_ok() {
            let _ = done.await;
        }
        // If another call was already shutting down, waits for the scheduler to end.
        self.messages.closed().await;
    }

    async fn send(&self, id: i64, action: Action) -> Result<()> {
        let (reply, result) = oneshot::channel();
        let command = Command { id, action, reply };
        self.messages
            .send(Message::Command(command))
            .await
            .map_err(|_| Error::Closed)?;
        result.await.map_err(|_| Error::Closed)?
    }

    async fn change(
        &self,
        action: impl FnOnce(&Store) -> Result<Record> + Send + 'static,
    ) -> Result<()> {
        self.shared
            .blocking(move |shared| {
                shared.change(action)?;
                shared.limits.update(&shared.store)?;
                shared.wake.notify_one();
                Ok(())
            })
            .await
    }

    async fn configure<T: Send + 'static>(
        &self,
        scope: ConfigScope,
        action: impl FnOnce(&Shared) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.shared
            .blocking(move |shared| {
                let value = action(shared)?;
                shared.limits.update(&shared.store)?;
                shared.configured(scope);
                Ok(value)
            })
            .await
    }
}

fn prepare(
    mut new: NewDownload,
    sealer: &LazyCell<Sealer, impl FnOnce() -> Sealer>,
) -> Result<Prepared> {
    let (url, full_url) = clean_url(&new.url, &mut new.credentials)?;
    new.url = url.into();
    new.file_name = new
        .file_name
        .filter(|name| !name.trim().is_empty())
        .map(|name| aidm_core::name::sanitize(&name));
    new.directory = native_directory(new.directory);
    check_target_directory(new.directory.as_deref())?;
    check_connections(new.connections)?;
    new.group = new.group.map(clean_group).transpose()?;
    if let Some(hash) = &mut new.sha256 {
        *hash = hash.trim().to_lowercase();
        parse_sha256(hash)?;
    }
    let protect = |value: Option<String>| {
        value
            .map(|value| sealer.secret(value.into_bytes()))
            .transpose()
    };
    Ok(Prepared {
        url: protect(full_url)?,
        credentials: protect(encode(&new.credentials)?)?,
        new,
    })
}

/// The name comes from the page: no control characters and up to 200 characters.
fn clean_group(mut group: NewGroup) -> Result<NewGroup> {
    let name: String = group
        .name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    group.name = match name.chars().count() {
        0 => "Group".to_owned(),
        1..=200 => name,
        _ => name.chars().take(200).collect(),
    };
    if group.key.as_deref().is_some_and(|key| {
        key.is_empty()
            || key.len() > 64
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return Err(Error::Invalid("invalid group key"));
    }
    Ok(group)
}

fn no_answer() -> Error {
    Error::Io(std::io::Error::other(
        "the media task ended without a response",
    ))
}

/// Validates and moves the user and password from the URL to the credentials. Explicit
/// ones win.
///
/// Returns the URL without the query, which may hold tokens, and the full one if different.
fn clean_url(text: &str, credentials: &mut Credentials) -> Result<(Url, Option<String>)> {
    let mut url = Url::parse(text.trim()).map_err(|_| Error::Invalid("invalid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::Invalid("the URL must use http or https"));
    }
    if credentials.username.is_none() && credentials.password.is_none() {
        let decode = |text: &str| percent_decode_str(text).decode_utf8_lossy().into_owned();
        credentials.username = Some(url.username()).filter(|u| !u.is_empty()).map(decode);
        credentials.password = url.password().map(decode);
    }
    strip_user(&mut url)?;
    url.set_fragment(None);
    let full = url.query().is_some().then(|| url.as_str().to_owned());
    url.set_query(None);
    Ok((url, full))
}

/// Validates the general settings. Returns the proxy URL with user and password,
/// if any, which goes to the keychain; the one in the settings is left without them.
pub(crate) fn clean_settings(settings: &mut Settings) -> Result<Option<String>> {
    let mut secret = None;
    let no_proxy = settings.no_proxy;
    settings.proxy = settings
        .proxy
        .take()
        .filter(|proxy| !no_proxy && !proxy.trim().is_empty());
    if let Some(proxy) = &mut settings.proxy {
        let invalid = || Error::Invalid("invalid proxy: use scheme://server:port");
        let mut url = Url::parse(proxy.trim()).map_err(|_| invalid())?;
        if url.host_str().is_none_or(str::is_empty) {
            return Err(invalid());
        }
        url.set_query(None);
        url.set_fragment(None);
        if !url.username().is_empty() || url.password().is_some() {
            secret = Some(url.as_str().to_owned());
            strip_user(&mut url)?;
        }
        *proxy = url.into();
    }
    settings.ca_pem = settings.ca_pem.take().filter(|pem| !pem.trim().is_empty());
    settings.default_directory = native_directory(settings.default_directory.take());
    settings.temp_dir = native_directory(settings.temp_dir.take());
    settings.validate()?;
    Ok(secret)
}

/// Builds a client like the downloads' one, which rejects malformed certificates.
/// Must be called inside a Tokio runtime.
pub(crate) fn check_certificates(pem: Option<&str>) -> Result<()> {
    let Some(pem) = pem else { return Ok(()) };
    if pem.len() > 256 * 1024 {
        return Err(Error::Invalid("the certificates are too large"));
    }
    // The file may have come with the key, which must not stay in the database.
    if pem.contains("PRIVATE KEY-----") {
        return Err(Error::Invalid(
            "send only the certificates, without the private key",
        ));
    }
    if !pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err(Error::Invalid("no PEM certificate found"));
    }
    let options = ClientOptions {
        protocol: Protocol::Http1.into(),
        ca_pem: vec![pem.into()],
        ..ClientOptions::default()
    };
    HttpClient::new(&options)
        .map(drop)
        .map_err(|_| Error::Invalid("invalid root certificate"))
}

fn strip_user(url: &mut Url) -> Result<()> {
    url.set_username("")
        .and_then(|()| url.set_password(None))
        .map_err(|()| Error::Invalid("invalid URL"))
}

/// Not even seemingly ordinary headers are kept in clear text: any of them may hold a token.
fn encode(credentials: &Credentials) -> Result<Option<String>> {
    check_headers(&credentials.headers)?;
    if credentials.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        serde_json::to_string(credentials).expect("text always serializes to JSON"),
    ))
}
