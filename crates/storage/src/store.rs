//! Synchronous SQLite access. Secrets are stored and read encrypted.

use crate::types::*;
use crate::vault::{Field, Secret};
use crate::{Error, Result};
use aidm_core::Url;
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// Each item takes the database from version `index` to the next. Never change a published one.
const MIGRATIONS: &[&str] = &[
    include_str!("schema.sql"),
    include_str!("media.sql"),
    include_str!("categories.sql"),
    include_str!("groups.sql"),
];

/// Columns of a download, plus the group name.
const DOWNLOAD_COLUMNS: &str =
    "*, (SELECT name FROM groups WHERE groups.id = downloads.group_id) AS group_name";

/// Accepted requests are remembered for 30 days, well past the 24 hours the extension
/// keeps resending them.
const REQUEST_LIFETIME: i64 = 30 * 24 * 3_600_000;

struct Open {
    connection: Connection,
    /// Cross-process lock, released on close.
    _lock: File,
}

pub(crate) struct Store(Mutex<Option<Open>>);

/// Download with the internal fields the UI does not need.
#[derive(Clone)]
pub(crate) struct Record {
    pub download: Download,
    /// Private folder for partial data, so equal names never collide.
    pub staging: PathBuf,
    /// Reserved final name, saved before moving the finished file.
    pub publishing: Option<String>,
    /// Full URL, if it has a query.
    pub url_secret: Option<Vec<u8>>,
    pub secret: Option<Vec<u8>>,
    /// Work folder of a media download, saved as soon as it appears.
    pub temporary: Option<PathBuf>,
}

#[derive(Clone)]
pub(crate) struct StoredRule {
    pub rule: ServerRule,
    pub secret: Option<Vec<u8>>,
}

impl std::borrow::Borrow<ServerRule> for StoredRule {
    fn borrow(&self) -> &ServerRule {
        &self.rule
    }
}

/// What the scheduler needs to know about a queued or running download.
pub(crate) struct Candidate {
    pub id: i64,
    pub queue_id: i64,
    pub forced: bool,
}

/// Validated download, ready to be saved.
pub(crate) struct Prepared {
    pub new: NewDownload,
    /// Full URL, if it has a query.
    pub url: Option<Secret>,
    pub credentials: Option<Secret>,
}

pub(crate) struct Sample {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub http_version: Option<String>,
    /// Bytes received since the last sample.
    pub received: u64,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let lock = private_file(Path::new(&lock_path))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::Busy),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        // Addresses and names are private: only the owner can read the database and the WAL,
        // which inherits the mode.
        drop(private_file(path)?);

        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.pragma_update(None, "secure_delete", true)?;
        migrate(&mut connection)?;
        // Interrupted by a crash: back to the queue, resuming from the partial data.
        connection.execute(
            "UPDATE downloads SET status = 'queued' WHERE status = 'running'",
            [],
        )?;
        Ok(Self(Mutex::new(Some(Open {
            connection,
            _lock: lock,
        }))))
    }

    /// SQLite checkpoints and deletes the WAL when the last connection closes.
    pub fn close(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// Runs in a transaction, rolled back if `action` fails.
    pub(crate) fn with<T>(&self, action: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let open = guard.as_mut().ok_or(Error::Closed)?;
        let transaction = open.connection.transaction()?;
        let value = action(&transaction)?;
        transaction.commit()?;
        Ok(value)
    }

    /// Saves all or none. An item error only matters for a new request: on a resend,
    /// the browser data may have changed.
    pub fn add(
        &self,
        items: Vec<(Option<String>, Result<Prepared>)>,
        now: i64,
    ) -> Result<Vec<Added>> {
        self.with(|c| {
            c.execute(
                "DELETE FROM requests WHERE created_at < ?",
                [now - REQUEST_LIFETIME],
            )?;
            let mut results = Vec::with_capacity(items.len());
            // Groups without a key only apply to this batch, one per name.
            let mut batch_groups = std::collections::HashMap::new();
            for (request, item) in items {
                if let Some(request) = &request
                    && let Some(known) = find_request(c, request)?
                {
                    results.push(known);
                    continue;
                }
                let item = item?;
                let group = match &item.new.group {
                    Some(group) => Some(match &group.key {
                        Some(key) => keyed_group(c, key, &group.name, now)?,
                        None => match batch_groups.get(&group.name) {
                            Some(&id) => id,
                            None => {
                                let id = new_group(c, None, &group.name, now)?;
                                batch_groups.insert(group.name.clone(), id);
                                id
                            }
                        },
                    }),
                    None => None,
                };
                let download = insert(c, &item, group, now)?;
                if let Some(request) = request {
                    c.execute(
                        "INSERT INTO requests (id, download_id, created_at) VALUES (?, ?, ?)",
                        params![request, download.id, now],
                    )?;
                }
                results.push(Added::Created(download));
            }
            Ok(results)
        })
    }

    pub fn record(&self, id: i64) -> Result<Record> {
        self.with(|c| record(c, id))
    }

    pub fn downloads(&self) -> Result<Vec<Download>> {
        self.with(|c| {
            let mut statement = c.prepare(&format!(
                "SELECT {DOWNLOAD_COLUMNS} FROM downloads ORDER BY queue_id, position, id"
            ))?;
            let rows = statement.query_map([], |row| Ok(read_record(row)?.download))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn history(&self, limit: u32, offset: u32) -> Result<Vec<Download>> {
        self.with(|c| {
            let mut statement = c.prepare(&format!(
                "SELECT {DOWNLOAD_COLUMNS} FROM downloads WHERE status = 'completed'
                 ORDER BY finished_at DESC, id DESC LIMIT ? OFFSET ?"
            ))?;
            let rows =
                statement.query_map([limit, offset], |row| Ok(read_record(row)?.download))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// In the order they should start.
    pub fn candidates(&self) -> Result<Vec<Candidate>> {
        self.with(|c| {
            let mut statement = c.prepare_cached(
                "SELECT id, queue_id, forced FROM downloads WHERE status IN ('queued', 'running')
                 ORDER BY forced DESC, priority DESC, position, id",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(Candidate {
                    id: row.get(0)?,
                    queue_id: row.get(1)?,
                    forced: row.get(2)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn begin(&self, id: i64, now: i64) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET status = 'running', error = NULL, finished_at = NULL,
                started_at = COALESCE(started_at, ?2) WHERE id = ?1",
            params![id, now],
        )
    }

    pub fn enqueue(&self, id: i64, forced: bool) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET status = 'queued', error = NULL, forced = ?2 WHERE id = ?1",
            params![id, forced],
        )
    }

    /// Puts a download stopped by the scheduler back in the queue.
    pub fn requeue(&self, id: i64) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET status = 'queued' WHERE id = ?1",
            params![id],
        )
    }

    /// No effect if it already finished or failed.
    pub fn pause(&self, id: i64) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET status = 'paused', forced = 0
             WHERE id = ?1 AND status IN ('queued', 'running')",
            params![id],
        )
    }

    /// The running download starts ignoring the schedule.
    pub fn set_forced(&self, id: i64) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET forced = 1 WHERE id = ?1",
            params![id],
        )
    }

    pub fn fail(&self, id: i64, error: &str, now: i64) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET status = 'failed', error = ?2, finished_at = ?3, forced = 0
             WHERE id = ?1",
            params![id, error, now],
        )
    }

    pub fn complete(&self, id: i64, name: &str, size: u64, now: i64) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET status = 'completed', file_name = ?2, total = ?3,
                downloaded = ?3, finished_at = ?4, publishing = NULL, error = NULL, forced = 0
             WHERE id = ?1",
            params![id, name, size, now],
        )
    }

    /// Back to the start, after the partial data was deleted.
    pub fn reset(&self, id: i64) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET status = 'queued', error = NULL, total = NULL, downloaded = 0,
                http_version = NULL, publishing = NULL, started_at = NULL, finished_at = NULL,
                temporary = NULL
             WHERE id = ?1",
            params![id],
        )
    }

    pub fn remove(&self, id: i64) -> Result<()> {
        self.with(|c| changed(c.execute("DELETE FROM downloads WHERE id = ?", [id])?))
    }

    /// Deletes the completed records and returns their ids.
    pub fn clear_history(&self) -> Result<Vec<i64>> {
        self.with(|c| {
            let mut statement =
                c.prepare("DELETE FROM downloads WHERE status = 'completed' RETURNING id")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Replaces the URL and the credentials together.
    ///
    /// Without new credentials, the old ones are kept only for the same origin.
    pub fn replace_url(
        &self,
        id: i64,
        url: &Url,
        url_secret: Option<&Secret>,
        credentials: Option<&Secret>,
    ) -> Result<Record> {
        self.with(|c| {
            let old = record(c, id)?;
            if old.download.status == Status::Completed {
                return Err(Error::Invalid("the download has already finished"));
            }
            let same = Url::parse(&old.download.url).is_ok_and(|old| old.origin() == url.origin());
            let secret = match seal(credentials, Field::Credentials(id))? {
                None if same => old.secret,
                new => new,
            };
            c.execute(
                "UPDATE downloads SET url = ?2, url_secret = ?3, secret = ?4, error = NULL,
                    status = CASE status WHEN 'failed' THEN 'queued' ELSE status END
                 WHERE id = ?1",
                params![id, url.as_str(), seal(url_secret, Field::Url(id))?, secret],
            )?;
            record(c, id)
        })
    }

    /// Pins the name reported by the engine and redoes the automatic category choice.
    pub fn pin_name(&self, id: i64, name: &str) -> Result<Record> {
        self.with(|c| {
            c.execute(
                "UPDATE downloads SET file_name = ?2 WHERE id = ?1",
                params![id, name],
            )?;
            if let Some(category) = find_category(c, name)? {
                let directory = category.directory.or(settings(c)?.0.default_directory);
                c.execute(
                    "UPDATE downloads SET category_id = ?2,
                        directory = CASE WHEN directory_fixed THEN directory
                            ELSE COALESCE(?3, directory) END
                     WHERE id = ?1 AND category_auto",
                    params![id, category.id, directory],
                )?;
            }
            record(c, id)
        })
    }

    /// Before starting: if nothing was downloaded yet, picks the partial folder again
    /// from the current temporary folder and destination. A download that already
    /// has data stays in the folder where it started.
    pub fn restage(&self, id: i64) -> Result<Record> {
        self.with(|c| {
            let old = record(c, id)?;
            if old.staging.exists()
                || old.temporary.is_some()
                || old.publishing.is_some()
                || old.download.downloaded_bytes > 0
            {
                return Ok(old);
            }
            let staging = staging_for(c, &old.download.directory)?;
            c.execute(
                "UPDATE downloads SET staging = ?2 WHERE id = ?1",
                params![id, staging.to_string_lossy()],
            )?;
            record(c, id)
        })
    }

    pub fn set_temporary(&self, id: i64, path: Option<&Path>) -> Result<()> {
        self.with(|c| {
            changed(c.execute(
                "UPDATE downloads SET temporary = ?2 WHERE id = ?1",
                params![id, path.map(|path| path.to_string_lossy().into_owned())],
            )?)
        })
    }

    pub fn set_publishing(&self, id: i64, name: &str, size: u64) -> Result<()> {
        self.with(|c| {
            changed(c.execute(
                "UPDATE downloads SET publishing = ?2, total = ?3 WHERE id = ?1",
                params![id, name, size],
            )?)
        })
    }

    /// Saves progress and usage. Returns whether any quota ran out.
    pub fn sample(&self, id: i64, sample: &Sample, now: i64) -> Result<bool> {
        self.with(|c| {
            c.prepare_cached(
                "UPDATE downloads SET downloaded = ?2, total = COALESCE(?3, total),
                    http_version = COALESCE(?4, http_version) WHERE id = ?1",
            )?
            .execute(params![
                id,
                sample.downloaded,
                sample.total,
                sample.http_version
            ])?;
            refresh_quotas(c, now)?;
            if sample.received > 0 {
                c.prepare_cached(
                    "UPDATE quotas SET used = used + ?1, period_start = COALESCE(period_start, ?2)",
                )?
                .execute(params![sample.received, now])?;
            }
            Ok(
                c.prepare_cached("SELECT EXISTS (SELECT 1 FROM quotas WHERE used >= bytes)")?
                    .query_row([], |row| row.get(0))?,
            )
        })
    }

    /// Completed downloads only: the caller has already moved the file.
    pub fn set_directory(&self, id: i64, directory: &str) -> Result<Record> {
        self.with(|c| {
            if record(c, id)?.download.status != Status::Completed {
                return Err(Error::Invalid("only a completed download can be moved"));
            }
            c.execute(
                "UPDATE downloads SET directory = ?2 WHERE id = ?1",
                params![id, directory],
            )?;
            record(c, id)
        })
    }

    pub fn set_priority(&self, id: i64, priority: i32) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET priority = ?2 WHERE id = ?1",
            params![id, priority],
        )
    }

    pub fn set_limits(
        &self,
        id: i64,
        connections: Option<u32>,
        speed_limit: Option<u64>,
    ) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET connections = ?2, speed_limit = ?3 WHERE id = ?1",
            params![id, connections, speed_limit],
        )
    }

    pub fn set_protocol(&self, id: i64, protocol: Option<Protocol>) -> Result<Record> {
        self.update(
            id,
            "UPDATE downloads SET protocol = ?2 WHERE id = ?1",
            params![id, protocol.as_ref().map(to_json)],
        )
    }

    /// Goes to the end of the other queue.
    pub fn move_to_queue(&self, id: i64, queue: i64) -> Result<Record> {
        self.with(|c| {
            check_queue(c, queue)?;
            c.execute(
                "UPDATE downloads SET queue_id = ?2, position = ?3 WHERE id = ?1",
                [id, queue, last_position(c, queue)? + 1],
            )?;
            record(c, id)
        })
    }

    /// Omitted ones go after, in their previous order.
    pub fn reorder(&self, queue: i64, ids: &[i64]) -> Result<()> {
        self.with(|c| {
            check_queue(c, queue)?;
            c.execute(
                "UPDATE downloads SET position = position + ?2 WHERE queue_id = ?1",
                params![queue, ids.len() as i64],
            )?;
            for (index, id) in ids.iter().enumerate() {
                changed(c.execute(
                    "UPDATE downloads SET position = ?3 WHERE id = ?1 AND queue_id = ?2",
                    params![id, queue, index as i64 + 1],
                )?)?;
            }
            Ok(())
        })
    }

    pub fn queues(&self) -> Result<Vec<Queue>> {
        self.with(|c| {
            let mut statement = c.prepare_cached("SELECT * FROM queues ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok(Queue {
                    id: row.get("id")?,
                    name: row.get("name")?,
                    max_concurrent: row.get("max_concurrent")?,
                    active: row.get("active")?,
                    schedule: optional_json(row, "schedule")?,
                    speed_limit: row.get("speed_limit")?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn save_queue(&self, queue: &Queue) -> Result<i64> {
        self.with(|c| {
            save(
                c,
                queue.id,
                "INSERT INTO queues (id, name, max_concurrent, active, schedule, speed_limit)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                "UPDATE queues SET name = ?2, max_concurrent = ?3, active = ?4, schedule = ?5,
                    speed_limit = ?6 WHERE id = ?1",
                params![
                    some_id(queue.id),
                    queue.name,
                    queue.max_concurrent,
                    queue.active,
                    queue.schedule.as_ref().map(to_json),
                    queue.speed_limit
                ],
            )
        })
    }

    /// The downloads go to the end of the main queue.
    pub fn delete_queue(&self, id: i64) -> Result<()> {
        if id == DEFAULT_QUEUE {
            return Err(Error::Invalid("the main queue cannot be deleted"));
        }
        self.with(|c| {
            c.execute(
                "UPDATE downloads SET queue_id = ?2, position = position + ?3 WHERE queue_id = ?1",
                [id, DEFAULT_QUEUE, last_position(c, DEFAULT_QUEUE)?],
            )?;
            changed(c.execute("DELETE FROM queues WHERE id = ?", [id])?)
        })
    }

    pub fn categories(&self) -> Result<Vec<Category>> {
        self.with(categories)
    }

    pub fn save_category(&self, category: &Category) -> Result<i64> {
        self.with(|c| {
            save(
                c,
                category.id,
                "INSERT INTO categories (id, name, extensions, directory, enabled)
                    VALUES (?1, ?2, ?3, ?4, ?5)",
                "UPDATE categories SET name = ?2, extensions = ?3, directory = ?4, enabled = ?5
                    WHERE id = ?1",
                params![
                    some_id(category.id),
                    category.name,
                    to_json(&category.extensions),
                    category.directory,
                    category.enabled
                ],
            )
        })
    }

    pub fn delete_category(&self, id: i64) -> Result<()> {
        self.with(|c| changed(c.execute("DELETE FROM categories WHERE id = ?", [id])?))
    }

    pub fn rules(&self) -> Result<Vec<StoredRule>> {
        self.with(rules)
    }

    /// Without a new password, the old one is kept only for the same server and user.
    pub fn save_rule(&self, rule: &ServerRule, password: Option<&Secret>) -> Result<i64> {
        self.with(|c| {
            let rules = rules(c)?;
            if rules
                .iter()
                .any(|other| other.rule.id != rule.id && other.rule.host == rule.host)
            {
                return Err(Error::Invalid("a rule for this server already exists"));
            }
            let kept = rules
                .into_iter()
                .find(|old| {
                    let old = &old.rule;
                    old.id == rule.id && old.host == rule.host && old.username == rule.username
                })
                .and_then(|old| old.secret);
            let id = save(
                c,
                rule.id,
                "INSERT INTO server_rules (id, host, connections, protocol, speed_limit,
                    user_agent, username) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                "UPDATE server_rules SET host = ?2, connections = ?3, protocol = ?4,
                    speed_limit = ?5, user_agent = ?6, username = ?7 WHERE id = ?1",
                params![
                    some_id(rule.id),
                    rule.host,
                    rule.connections,
                    rule.protocol.as_ref().map(to_json),
                    rule.speed_limit,
                    rule.user_agent,
                    rule.username
                ],
            )?;
            c.execute(
                "UPDATE server_rules SET secret = ?2 WHERE id = ?1",
                params![id, seal(password, Field::Rule(id))?.or(kept)],
            )?;
            Ok(id)
        })
    }

    pub fn delete_rule(&self, id: i64) -> Result<()> {
        self.with(|c| changed(c.execute("DELETE FROM server_rules WHERE id = ?", [id])?))
    }

    /// Discards the usage of finished periods first.
    pub fn quotas(&self, now: i64) -> Result<Vec<Quota>> {
        self.with(|c| {
            refresh_quotas(c, now)?;
            let mut statement = c.prepare_cached("SELECT * FROM quotas ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok(Quota {
                    id: row.get("id")?,
                    bytes: row.get("bytes")?,
                    hours: row.get("hours")?,
                    used_bytes: row.get("used")?,
                    period_start: row.get("period_start")?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Keeps the usage already recorded.
    pub fn save_quota(&self, quota: &Quota) -> Result<i64> {
        self.with(|c| {
            save(
                c,
                quota.id,
                "INSERT INTO quotas (id, bytes, hours) VALUES (?1, ?2, ?3)",
                "UPDATE quotas SET bytes = ?2, hours = ?3 WHERE id = ?1",
                params![some_id(quota.id), quota.bytes, quota.hours],
            )
        })
    }

    pub fn delete_quota(&self, id: i64) -> Result<()> {
        self.with(|c| changed(c.execute("DELETE FROM quotas WHERE id = ?", [id])?))
    }

    /// Settings and, if it has a user or password, the full proxy URL.
    pub fn settings(&self) -> Result<(Settings, Option<Vec<u8>>)> {
        self.with(settings)
    }

    /// Without `proxy`, the current user and password are kept only for the same address.
    pub fn save_settings(&self, new: &Settings, proxy: Option<&Secret>) -> Result<()> {
        self.with(|c| {
            let (old, old_secret) = settings(c)?;
            let secret = match seal(proxy, Field::Proxy)? {
                None if old.proxy == new.proxy => old_secret,
                new => new,
            };
            c.execute(
                "UPDATE settings SET value = ?1, proxy_secret = ?2",
                params![to_json(new), secret],
            )?;
            Ok(())
        })
    }

    fn update(&self, id: i64, sql: &str, values: impl rusqlite::Params) -> Result<Record> {
        self.with(|c| {
            c.execute(sql, values)?;
            record(c, id)
        })
    }
}

fn private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn migrate(connection: &mut Connection) -> Result<()> {
    let version: usize = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > MIGRATIONS.len() {
        return Err(Error::NewerDatabase);
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(sql)?;
        transaction.pragma_update(None, "user_version", index + 1)?;
        transaction.commit()?;
    }
    Ok(())
}

/// Without a configured folder, the user's Downloads folder.
fn downloads_folder() -> Option<String> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    let folder = Path::new(&home).join("Downloads");
    folder
        .is_dir()
        .then(|| folder.to_string_lossy().into_owned())
}

/// Private hidden folder of a download: in the configured temporary folder or,
/// without one, in the destination. If the configured folder is gone (removed
/// disk), it falls back to the destination.
fn staging_for(c: &Connection, directory: &str) -> Result<PathBuf> {
    let configured = settings(c)?.0.temp_dir;
    let root = match configured {
        Some(folder) if Path::new(&folder).is_dir() => folder,
        Some(folder) => {
            tracing::warn!(
                folder,
                "the temporary folder does not exist: using the destination"
            );
            directory.to_owned()
        }
        None => directory.to_owned(),
    };
    Ok(Path::new(&root).join(format!(".aidm-{}", random_name(c)?)))
}

fn random_name(c: &Connection) -> Result<String> {
    Ok(c.query_row("SELECT lower(hex(randomblob(8)))", [], |row| row.get(0))?)
}

fn seal(secret: Option<&Secret>, field: Field) -> Result<Option<Vec<u8>>> {
    secret.map(|secret| secret.seal(field)).transpose()
}

fn find_request(c: &Connection, request: &str) -> Result<Option<Added>> {
    let found: Option<Option<i64>> = c
        .query_row(
            "SELECT download_id FROM requests WHERE id = ?",
            [request],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match found {
        Some(Some(id)) => Some(Added::Existing(record(c, id)?.download)),
        Some(None) => Some(Added::Removed),
        None => None,
    })
}

fn new_group(c: &Connection, key: Option<&str>, name: &str, now: i64) -> Result<i64> {
    c.execute(
        "INSERT INTO groups (key, name, created_at) VALUES (?, ?, ?)",
        params![key, name, now],
    )?;
    Ok(c.last_insert_rowid())
}

/// Parts of a batch with the same key go into the same group.
fn keyed_group(c: &Connection, key: &str, name: &str, now: i64) -> Result<i64> {
    let found = c
        .query_row("SELECT id FROM groups WHERE key = ?", [key], |row| {
            row.get(0)
        })
        .optional()?;
    match found {
        Some(id) => Ok(id),
        None => new_group(c, Some(key), name, now),
    }
}

fn insert(c: &Connection, item: &Prepared, group: Option<i64>, now: i64) -> Result<Download> {
    let new = &item.new;
    let guess = match &new.file_name {
        Some(name) => name.clone(),
        None => Url::parse(&new.url)
            .map(|url| aidm_core::name::from_response(None, &url))
            .unwrap_or_default(),
    };
    let category = match new.category_id {
        Some(id) => Some(
            categories(c)?
                .into_iter()
                .find(|category| category.id == id)
                .ok_or(Error::NotFound)?,
        ),
        None => find_category(c, &guess)?,
    };
    // A relative folder ("Music\Soundtracks") goes inside the folder that would apply without it.
    // `join` keeps absolute paths and, on Windows, "\Folder" goes to the drive root.
    let base = category
        .as_ref()
        .and_then(|c| c.directory.clone())
        .or(settings(c)?.0.default_directory)
        .or_else(downloads_folder);
    let directory = match (&new.directory, base) {
        (Some(chosen), _) if Path::new(chosen).is_absolute() => chosen.clone(),
        (Some(chosen), Some(base)) => Path::new(&base).join(chosen).to_string_lossy().into_owned(),
        (None, Some(base)) => base,
        (_, None) => return Err(Error::Invalid("set the destination folder")),
    };
    let queue = new.queue_id.unwrap_or(DEFAULT_QUEUE);
    check_queue(c, queue)?;
    let staging = staging_for(c, &directory)?;
    c.execute(
        "INSERT INTO downloads (url, directory, directory_fixed, staging, file_name,
            status, sha256, created_at, priority, position, queue_id, category_id,
            category_auto, connections, protocol, speed_limit, kind, media, group_id)
         VALUES (:url, :directory, :fixed, :staging, :name, :status, :sha256, :now,
            :priority, :position, :queue, :category, :auto, :connections, :protocol, :limit,
            :kind, :media, :group)",
        named_params! {
            ":url": new.url,
            ":directory": directory,
            ":fixed": new.directory.is_some(),
            ":staging": staging.to_string_lossy(),
            ":name": new.file_name,
            ":status": if new.paused { "paused" } else { "queued" },
            ":sha256": new.sha256,
            ":now": now,
            ":priority": new.priority,
            ":position": last_position(c, queue)? + 1,
            ":queue": queue,
            ":category": category.map(|c| c.id),
            ":auto": new.category_id.is_none(),
            ":connections": new.connections,
            ":protocol": new.protocol.as_ref().map(to_json),
            ":limit": new.speed_limit,
            ":kind": if new.media.is_some() { "media" } else { "file" },
            ":media": new.media.as_ref().map(to_json),
            ":group": group,
        },
    )?;
    let id = c.last_insert_rowid();
    c.execute(
        "UPDATE downloads SET url_secret = ?2, secret = ?3 WHERE id = ?1",
        params![
            id,
            seal(item.url.as_ref(), Field::Url(id))?,
            seal(item.credentials.as_ref(), Field::Credentials(id))?
        ],
    )?;
    Ok(record(c, id)?.download)
}

fn record(c: &Connection, id: i64) -> Result<Record> {
    c.query_row(
        &format!("SELECT {DOWNLOAD_COLUMNS} FROM downloads WHERE id = ?"),
        [id],
        read_record,
    )
    .optional()?
    .ok_or(Error::NotFound)
}

fn read_record(row: &Row) -> rusqlite::Result<Record> {
    let secret: Option<Vec<u8>> = row.get("secret")?;
    Ok(Record {
        download: Download {
            id: row.get("id")?,
            url: row.get("url")?,
            directory: row.get("directory")?,
            file_name: row.get("file_name")?,
            status: match row.get_ref("status")?.as_str()? {
                "queued" => Status::Queued,
                "running" => Status::Running,
                "paused" => Status::Paused,
                "completed" => Status::Completed,
                _ => Status::Failed,
            },
            total_bytes: row.get("total")?,
            downloaded_bytes: row.get("downloaded")?,
            error: row.get("error")?,
            http_version: row.get("http_version")?,
            sha256: row.get("sha256")?,
            created_at: row.get("created_at")?,
            started_at: row.get("started_at")?,
            finished_at: row.get("finished_at")?,
            priority: row.get("priority")?,
            position: row.get("position")?,
            queue_id: row.get("queue_id")?,
            category_id: row.get("category_id")?,
            connections: row.get("connections")?,
            protocol: optional_json(row, "protocol")?,
            speed_limit: row.get("speed_limit")?,
            forced: row.get("forced")?,
            has_secrets: secret.is_some(),
            media: match row.get_ref("kind")?.as_str()? {
                "media" => Some(optional_json(row, "media")?.unwrap_or_default()),
                _ => None,
            },
            group_id: row.get("group_id")?,
            group_name: row.get("group_name")?,
        },
        staging: row.get::<_, String>("staging")?.into(),
        publishing: row.get("publishing")?,
        url_secret: row.get("url_secret")?,
        secret,
        temporary: row
            .get::<_, Option<String>>("temporary")?
            .map(PathBuf::from),
    })
}

fn last_position(c: &Connection, queue: i64) -> Result<i64> {
    Ok(c.query_row(
        "SELECT COALESCE(MAX(position), 0) FROM downloads WHERE queue_id = ?",
        [queue],
        |row| row.get(0),
    )?)
}

fn categories(c: &Connection) -> Result<Vec<Category>> {
    let mut statement = c.prepare("SELECT * FROM categories ORDER BY id")?;
    let rows = statement.query_map([], |row| {
        Ok(Category {
            id: row.get("id")?,
            name: row.get("name")?,
            extensions: json(row.get_ref("extensions")?.as_str()?)?,
            directory: row.get("directory")?,
            enabled: row.get("enabled")?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn find_category(c: &Connection, file_name: &str) -> Result<Option<Category>> {
    Ok(categories(c)?
        .into_iter()
        .find(|category| category.enabled && category.matches(file_name)))
}

fn rules(c: &Connection) -> Result<Vec<StoredRule>> {
    let mut statement = c.prepare("SELECT * FROM server_rules ORDER BY host")?;
    let rows = statement.query_map([], |row| {
        Ok(StoredRule {
            rule: ServerRule {
                id: row.get("id")?,
                host: row.get("host")?,
                connections: row.get("connections")?,
                protocol: optional_json(row, "protocol")?,
                speed_limit: row.get("speed_limit")?,
                user_agent: row.get("user_agent")?,
                username: row.get("username")?,
            },
            secret: row.get("secret")?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn settings(c: &Connection) -> Result<(Settings, Option<Vec<u8>>)> {
    Ok(
        c.query_row("SELECT value, proxy_secret FROM settings", [], |row| {
            Ok((json(row.get_ref(0)?.as_str()?)?, row.get(1)?))
        })?,
    )
}

fn refresh_quotas(c: &Connection, now: i64) -> Result<()> {
    c.prepare_cached(
        "UPDATE quotas SET used = 0, period_start = NULL
         WHERE period_start + hours * 3600000 <= ?",
    )?
    .execute([now])?;
    // If the clock went back, the period must not last longer than agreed.
    c.prepare_cached("UPDATE quotas SET period_start = ?1 WHERE period_start > ?1")?
        .execute([now])?;
    Ok(())
}

fn check_queue(c: &Connection, id: i64) -> Result<()> {
    c.query_row("SELECT 1 FROM queues WHERE id = ?", [id], |_| Ok(()))
        .optional()?
        .ok_or(Error::NotFound)
}

fn save(
    c: &Connection,
    id: i64,
    insert: &str,
    update: &str,
    values: impl rusqlite::Params,
) -> Result<i64> {
    if id == 0 {
        c.execute(insert, values)?;
        return Ok(c.last_insert_rowid());
    }
    changed(c.execute(update, values)?)?;
    Ok(id)
}

fn some_id(id: i64) -> Option<i64> {
    (id != 0).then_some(id)
}

fn changed(rows: usize) -> Result<()> {
    if rows == 0 {
        Err(Error::NotFound)
    } else {
        Ok(())
    }
}

fn to_json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).expect("simple types always serialize to JSON")
}

fn json<T: serde::de::DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, error.into())
    })
}

fn optional_json<T: serde::de::DeserializeOwned>(
    row: &Row,
    column: &str,
) -> rusqlite::Result<Option<T>> {
    match row.get_ref(column)?.as_str_or_null()? {
        Some(text) => Ok(Some(json(text)?)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An old database gains groups without losing downloads, and a group is deleted
    /// with its last item.
    #[test]
    fn groups_migration_keeps_old_downloads() {
        let groups = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE groups"))
            .unwrap();
        let mut c = Connection::open_in_memory().unwrap();
        c.pragma_update(None, "foreign_keys", true).unwrap();
        for sql in &MIGRATIONS[..groups] {
            c.execute_batch(sql).unwrap();
        }
        c.pragma_update(None, "user_version", groups).unwrap();
        c.execute(
            "INSERT INTO downloads (url, directory, directory_fixed, staging, status,
                created_at, priority, position, queue_id, category_auto)
             VALUES ('https://a.test/x', '/d', 0, '/d/.s', 'queued', 1, 0, 1, 1, 1)",
            [],
        )
        .unwrap();
        migrate(&mut c).unwrap();
        let old = record(&c, 1).unwrap().download;
        assert_eq!((old.group_id, old.group_name), (None, None));

        let id = keyed_group(&c, "k", "Chapter", 2).unwrap();
        assert_eq!(keyed_group(&c, "k", "Other", 3).unwrap(), id);
        c.execute("UPDATE downloads SET group_id = ? WHERE id = 1", [id])
            .unwrap();
        let grouped = record(&c, 1).unwrap().download;
        assert_eq!(grouped.group_name.as_deref(), Some("Chapter"));
        c.execute("DELETE FROM downloads WHERE id = 1", []).unwrap();
        let left: i64 = c
            .query_row("SELECT COUNT(*) FROM groups", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }
}
