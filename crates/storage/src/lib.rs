//! Queues, schedule, quotas and history in SQLite, with secrets in the system keychain.

mod clients;
mod error;
mod export;
mod job;
mod limits;
mod manager;
mod scheduler;
mod store;
mod types;
mod vault;

pub use error::{Error, Result};
pub use export::{
    CategoryEntry, Counts, ImportSummary, MAX_FILE_SIZE, QueueEntry, QuotaEntry, RuleEntry,
    SettingsFile,
};
pub use manager::{Clock, Manager};
pub use types::*;
pub use vault::{KeyringVault, MemoryVault, SecretVault};
