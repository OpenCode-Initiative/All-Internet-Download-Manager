//! Settings export and import, to take them to another machine.
//!
//! The file never holds passwords or tokens: the keychain, the proxy password and
//! the rule passwords are left out. Downloads, history and quota usage are left
//! out too. Importing replaces the general settings and merges the rest, without
//! deleting anything, in a single transaction.

use crate::manager::{Shared, check_certificates, clean_settings};
use crate::types::*;
use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Identifies the file.
const FORMAT: &str = "aidm-settings";
/// Current format version. Files with a higher version are rejected.
const VERSION: u32 = 1;
/// The file comes from outside: anything larger is not even read.
pub const MAX_FILE_SIZE: usize = 1024 * 1024;
/// Items per list.
const MAX_ITEMS: usize = 1000;

/// Contents of the exported file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsFile {
    pub format: String,
    pub version: u32,
    /// Unix milliseconds.
    #[serde(default)]
    pub exported_at: i64,
    #[serde(default)]
    pub settings: Option<Settings>,
    /// UI preferences, stored by the app.
    #[serde(default)]
    pub app: Option<serde_json::Value>,
    #[serde(default)]
    pub queues: Vec<QueueEntry>,
    #[serde(default)]
    pub categories: Vec<CategoryEntry>,
    #[serde(default)]
    pub rules: Vec<RuleEntry>,
    #[serde(default)]
    pub quotas: Vec<QuotaEntry>,
}

/// Queue without an id. The main one is recognized by `main`, even if renamed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueEntry {
    pub name: String,
    #[serde(default)]
    pub main: bool,
    pub max_concurrent: u32,
    pub active: bool,
    #[serde(default)]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub speed_limit: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryEntry {
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub directory: Option<String>,
    #[serde(default)]
    pub enabled: bool,
}

/// Rule without a password. The user is included.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleEntry {
    pub host: String,
    #[serde(default)]
    pub connections: Option<u32>,
    #[serde(default)]
    pub protocol: Option<Protocol>,
    #[serde(default)]
    pub speed_limit: Option<u64>,
    #[serde(default)]
    pub user_agent: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
}

/// Only the limit and the period, without the usage.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaEntry {
    pub bytes: u64,
    pub hours: u32,
}

/// Items created and updated in a list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub created: usize,
    pub updated: usize,
}

/// What the import does (or did).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    /// The general and proxy settings will be replaced.
    pub settings: bool,
    pub queues: Counts,
    pub categories: Counts,
    pub rules: Counts,
    pub quotas: Counts,
    /// Rules with a user: the password must be entered again.
    pub rules_without_password: usize,
    /// Warnings to show before confirming, such as folders that do not exist here.
    pub warnings: Vec<String>,
}

impl SettingsFile {
    /// Reads and checks the file, which is untrusted input.
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() > MAX_FILE_SIZE {
            return Err(Error::Invalid(
                "the settings file is too large (1 MB maximum)",
            ));
        }
        let value: serde_json::Value = serde_json::from_slice(data)
            .map_err(|_| Error::Invalid("the file is not valid JSON"))?;
        if value.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
            return Err(Error::Invalid("the file is not an AIDM settings export"));
        }
        match value.get("version").and_then(|v| v.as_u64()) {
            Some(version) if version == u64::from(VERSION) => {}
            Some(version) if version > u64::from(VERSION) => {
                return Err(Error::Invalid(
                    "the file was created by a newer version of the app",
                ));
            }
            _ => {
                return Err(Error::Invalid("unknown settings file version"));
            }
        }
        let file: Self = serde_json::from_value(value)
            .map_err(|_| Error::Invalid("the settings file has invalid fields"))?;
        if [
            file.queues.len(),
            file.categories.len(),
            file.rules.len(),
            file.quotas.len(),
        ]
        .into_iter()
        .any(|count| count > MAX_ITEMS)
        {
            return Err(Error::Invalid("the settings file has too many items"));
        }
        Ok(file)
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).expect("simple types always serialize to JSON")
    }

    /// `aidm-settings-YYYY-MM-DD.json`, with the local date.
    pub fn suggested_name() -> String {
        format!(
            "aidm-settings-{}.json",
            chrono::Local::now().format("%Y-%m-%d")
        )
    }
}

pub(crate) fn export(shared: &Shared) -> Result<SettingsFile> {
    let store = &shared.store;
    let (mut settings, _) = store.settings()?;
    // The proxy is already stored without user and password. Program paths
    // only apply to this machine, and the app ships its own.
    settings.ffmpeg = None;
    settings.yt_dlp = None;
    Ok(SettingsFile {
        format: FORMAT.into(),
        version: VERSION,
        exported_at: shared.now(),
        settings: Some(settings),
        app: None,
        queues: store
            .queues()?
            .into_iter()
            .map(|queue| QueueEntry {
                main: queue.id == DEFAULT_QUEUE,
                name: queue.name,
                max_concurrent: queue.max_concurrent,
                active: queue.active,
                schedule: queue.schedule,
                speed_limit: queue.speed_limit,
            })
            .collect(),
        categories: store
            .categories()?
            .into_iter()
            .map(|category| CategoryEntry {
                name: category.name,
                extensions: category.extensions,
                directory: category.directory,
                enabled: category.enabled,
            })
            .collect(),
        rules: store
            .rules()?
            .into_iter()
            .map(|stored| RuleEntry {
                host: stored.rule.host,
                connections: stored.rule.connections,
                protocol: stored.rule.protocol,
                speed_limit: stored.rule.speed_limit,
                user_agent: stored.rule.user_agent,
                username: stored.rule.username,
            })
            .collect(),
        quotas: store
            .quotas(shared.now())?
            .into_iter()
            .map(|quota| QuotaEntry {
                bytes: quota.bytes,
                hours: quota.hours,
            })
            .collect(),
    })
}

/// Items already validated, without duplicates.
struct Checked {
    settings: Option<Settings>,
    queues: Vec<(bool, Queue)>,
    categories: Vec<Category>,
    rules: Vec<ServerRule>,
    quotas: Vec<Quota>,
    warnings: Vec<String>,
}

/// Validates everything before touching the database. With `apply` false, only summarizes.
pub(crate) fn import(shared: &Shared, file: SettingsFile, apply: bool) -> Result<ImportSummary> {
    let checked = check(file)?;
    if let Some(settings) = &checked.settings {
        check_certificates(settings.ca_pem.as_deref())?;
    }
    shared.store.with(|c| merge(c, checked, apply))
}

fn check(file: SettingsFile) -> Result<Checked> {
    let mut warnings = Vec::new();
    let settings = match file.settings {
        Some(mut settings) => {
            settings.ffmpeg = None;
            settings.yt_dlp = None;
            settings.default_directory = local_directory(
                settings.default_directory.take(),
                "The default folder",
                &mut warnings,
            );
            settings.temp_dir = native_directory(settings.temp_dir.take()).and_then(|folder| {
                let path = Path::new(&folder);
                if path.is_absolute() && path.is_dir() {
                    return Some(folder);
                }
                warnings.push(format!(
                    "The temporary folder ({folder}) does not exist on this machine: running \
                     downloads will be kept next to the destination."
                ));
                None
            });
            // A proxy with a password in the file was edited by hand: the password is discarded.
            clean_settings(&mut settings)?;
            Some(settings)
        }
        None => None,
    };

    let mut queues = Vec::new();
    // Only one queue can be the main one.
    let key = |q: &QueueEntry| (!q.main).then(|| q.name.trim().to_owned());
    for entry in last_of_each(file.queues, key) {
        let mut queue = Queue {
            id: 0,
            name: entry.name,
            max_concurrent: entry.max_concurrent,
            active: entry.active,
            schedule: entry.schedule,
            speed_limit: entry.speed_limit,
        };
        queue.normalize()?;
        queues.push((entry.main, queue));
    }

    let mut categories = Vec::new();
    for entry in last_of_each(file.categories, |c| c.name.trim().to_owned()) {
        let label = format!("The folder of category \"{}\"", entry.name.trim());
        let mut category = Category {
            id: 0,
            directory: local_directory(entry.directory, &label, &mut warnings),
            name: entry.name,
            extensions: entry.extensions,
            enabled: entry.enabled,
        };
        category.normalize()?;
        categories.push(category);
    }

    let mut rules = Vec::new();
    for entry in file.rules {
        let mut rule = ServerRule {
            id: 0,
            host: entry.host,
            connections: entry.connections,
            protocol: entry.protocol,
            speed_limit: entry.speed_limit,
            user_agent: entry.user_agent,
            username: entry.username.filter(|name| !name.trim().is_empty()),
        };
        rule.normalize()?;
        rules.push(rule);
    }
    let rules = last_of_each(rules, |rule| rule.host.clone());

    let mut quotas = Vec::new();
    for entry in last_of_each(file.quotas, |quota| quota.hours) {
        let quota = Quota {
            id: 0,
            bytes: entry.bytes,
            hours: entry.hours,
            used_bytes: 0,
            period_start: None,
        };
        quota.normalize()?;
        quotas.push(quota);
    }

    Ok(Checked {
        settings,
        queues,
        categories,
        rules,
        quotas,
        warnings,
    })
}

/// Keeps the last occurrence of each key, in file order.
fn last_of_each<T, K: PartialEq>(items: Vec<T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let mut kept: Vec<(K, T)> = Vec::new();
    for item in items.into_iter().rev() {
        let item_key = key(&item);
        if !kept.iter().any(|(k, _)| *k == item_key) {
            kept.push((item_key, item));
        }
    }
    kept.into_iter().rev().map(|(_, item)| item).collect()
}

/// A folder that does not exist on this machine (or belongs to another system) falls back to the default.
fn local_directory(
    directory: Option<String>,
    label: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let directory = native_directory(directory)?;
    let path = Path::new(&directory);
    if path.is_absolute() && path.is_dir() {
        return Some(directory);
    }
    warnings.push(format!(
        "{label} ({directory}) does not exist on this machine: the default folder will be used."
    ));
    None
}

fn merge(c: &Connection, checked: Checked, apply: bool) -> Result<ImportSummary> {
    let mut summary = ImportSummary {
        settings: checked.settings.is_some(),
        warnings: checked.warnings,
        ..ImportSummary::default()
    };

    if let Some(settings) = checked.settings
        && apply
    {
        let (old, old_secret): (String, Option<Vec<u8>>) =
            c.query_row("SELECT value, proxy_secret FROM settings", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        let old_proxy = serde_json::from_str::<Settings>(&old)
            .ok()
            .and_then(|old| old.proxy);
        // Same proxy: the stored user and password still apply.
        let secret = old_secret.filter(|_| old_proxy == settings.proxy);
        c.execute(
            "UPDATE settings SET value = ?1, proxy_secret = ?2",
            params![json(&settings), secret],
        )?;
    }

    for (main, queue) in checked.queues {
        let existing: Option<i64> = if main {
            Some(DEFAULT_QUEUE)
        } else {
            c.query_row(
                "SELECT id FROM queues WHERE name = ?1 ORDER BY id LIMIT 1",
                [&queue.name],
                |row| row.get(0),
            )
            .optional()?
        };
        let schedule = queue.schedule.as_ref().map(json);
        match existing {
            Some(id) => {
                summary.queues.updated += 1;
                if apply {
                    c.execute(
                        "UPDATE queues SET name = ?2, max_concurrent = ?3, active = ?4,
                            schedule = ?5, speed_limit = ?6 WHERE id = ?1",
                        params![
                            id,
                            queue.name,
                            queue.max_concurrent,
                            queue.active,
                            schedule,
                            queue.speed_limit
                        ],
                    )?;
                }
            }
            None => {
                summary.queues.created += 1;
                if apply {
                    c.execute(
                        "INSERT INTO queues (name, max_concurrent, active, schedule, speed_limit)
                            VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            queue.name,
                            queue.max_concurrent,
                            queue.active,
                            schedule,
                            queue.speed_limit
                        ],
                    )?;
                }
            }
        }
    }

    for category in checked.categories {
        let existing: Option<i64> = c
            .query_row(
                "SELECT id FROM categories WHERE name = ?1 ORDER BY id LIMIT 1",
                [&category.name],
                |row| row.get(0),
            )
            .optional()?;
        let extensions = json(&category.extensions);
        match existing {
            Some(id) => {
                summary.categories.updated += 1;
                if apply {
                    c.execute(
                        "UPDATE categories SET extensions = ?2, directory = ?3, enabled = ?4
                            WHERE id = ?1",
                        params![id, extensions, category.directory, category.enabled],
                    )?;
                }
            }
            None => {
                summary.categories.created += 1;
                if apply {
                    c.execute(
                        "INSERT INTO categories (name, extensions, directory, enabled)
                            VALUES (?1, ?2, ?3, ?4)",
                        params![
                            category.name,
                            extensions,
                            category.directory,
                            category.enabled
                        ],
                    )?;
                }
            }
        }
    }

    for rule in checked.rules {
        if rule.username.is_some() {
            summary.rules_without_password += 1;
        }
        let existing: Option<(i64, Option<String>, bool)> = c
            .query_row(
                "SELECT id, username, secret IS NOT NULL FROM server_rules WHERE host = ?1",
                [&rule.host],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let protocol = rule.protocol.as_ref().map(json);
        match existing {
            Some((id, username, has_secret)) => {
                summary.rules.updated += 1;
                // Same user: this machine's password still applies.
                if has_secret && username == rule.username && rule.username.is_some() {
                    summary.rules_without_password -= 1;
                }
                if apply {
                    c.execute(
                        "UPDATE server_rules SET connections = ?2, protocol = ?3,
                            speed_limit = ?4, user_agent = ?5, username = ?6,
                            secret = CASE WHEN username IS ?6 THEN secret END
                            WHERE id = ?1",
                        params![
                            id,
                            rule.connections,
                            protocol,
                            rule.speed_limit,
                            rule.user_agent,
                            rule.username
                        ],
                    )?;
                }
            }
            None => {
                summary.rules.created += 1;
                if apply {
                    c.execute(
                        "INSERT INTO server_rules (host, connections, protocol, speed_limit,
                            user_agent, username) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            rule.host,
                            rule.connections,
                            protocol,
                            rule.speed_limit,
                            rule.user_agent,
                            rule.username
                        ],
                    )?;
                }
            }
        }
    }

    for quota in checked.quotas {
        let existing: Option<i64> = c
            .query_row(
                "SELECT id FROM quotas WHERE hours = ?1 ORDER BY id LIMIT 1",
                [quota.hours],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            Some(id) => {
                summary.quotas.updated += 1;
                if apply {
                    c.execute(
                        "UPDATE quotas SET bytes = ?2 WHERE id = ?1",
                        params![id, quota.bytes],
                    )?;
                }
            }
            None => {
                summary.quotas.created += 1;
                if apply {
                    c.execute(
                        "INSERT INTO quotas (bytes, hours) VALUES (?1, ?2)",
                        params![quota.bytes, quota.hours],
                    )?;
                }
            }
        }
    }

    Ok(summary)
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("simple types always serialize to JSON")
}
