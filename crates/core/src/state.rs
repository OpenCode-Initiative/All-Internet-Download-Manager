//! Progress persisted next to the partial file.

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

const VERSION: u32 = 1;

/// Identifies the version of the remote file. The URL is stored only as a hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Identity {
    pub size: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub url_hash: String,
}

impl Identity {
    pub fn strong_etag(&self) -> Option<&str> {
        self.etag.as_deref().filter(|tag| tag.starts_with('"'))
    }

    /// Allows resuming only with evidence that the content is the same.
    pub fn can_resume(&self, saved: &Self) -> bool {
        if self.size != saved.size {
            return false;
        }
        match (self.strong_etag(), saved.strong_etag()) {
            (Some(current), Some(previous)) => current == previous,
            (None, None) => {
                self.url_hash == saved.url_hash
                    && self.etag == saved.etag
                    && self.last_modified.is_some()
                    && self.last_modified == saved.last_modified
            }
            _ => false,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct State {
    version: u32,
    pub identity: Identity,
    /// `(start, position, exclusive end)`.
    pub segments: Vec<(u64, u64, u64)>,
}

impl State {
    pub fn new(identity: Identity, segments: Vec<(u64, u64, u64)>) -> Self {
        Self {
            version: VERSION,
            identity,
            segments,
        }
    }

    pub fn load(path: &Path) -> Option<Self> {
        let state: Self = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        (state.version == VERSION).then_some(state)
    }

    /// Replaces the file atomically, so a crash never leaves a half-written state.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let temporary = path.with_extension("json.tmp");
        let mut file = File::create(&temporary)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(temporary, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(etag: Option<&str>, modified: Option<&str>, url: &str) -> Identity {
        Identity {
            size: 10,
            etag: etag.map(Into::into),
            last_modified: modified.map(Into::into),
            url_hash: url.into(),
        }
    }

    #[test]
    fn resumes_only_with_matching_validators() {
        let strong = identity(Some("\"a\""), None, "1");
        assert!(strong.can_resume(&identity(Some("\"a\""), None, "2")));
        assert!(!strong.can_resume(&identity(Some("\"b\""), None, "1")));
        let dated = identity(None, Some("d"), "1");
        assert!(dated.can_resume(&dated));
        assert!(!dated.can_resume(&identity(None, Some("d"), "2")));
        let unknown = identity(None, None, "1");
        assert!(!unknown.can_resume(&unknown));
    }
}
