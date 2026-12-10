//! Temporary folder of a download: names, lock, resumable join and cleanup.

use crate::plan::Part;
use crate::{Error, Result};
use aidm_core::CancellationToken;
use aidm_core::file::OutputFile;
use serde::Serialize;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PREFIX: &str = "aidm-media-";
/// Disk space is freed after each joined batch, once it is synced.
const BATCH: u64 = 32 * 1024 * 1024;

pub(crate) struct Work {
    path: PathBuf,
    /// File locked while the folder is in use.
    lock: OutputFile,
}

/// A piece already joined: a range of the continuous file.
pub(crate) struct Stored {
    path: PathBuf,
    start: u64,
    length: u64,
}

impl Stored {
    pub fn length(&self) -> u64 {
        self.length
    }

    pub fn open(&self) -> io::Result<impl Read + use<>> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.start))?;
        Ok(file.take(self.length))
    }
}

impl Work {
    /// Work folder inside `root`. A folder from the older layout, directly in
    /// the destination `directory`, is still used until the download ends.
    pub fn folder(root: &Path, directory: &Path, id: &str) -> PathBuf {
        let path = root.join(format!("{PREFIX}{id}"));
        if path.exists() {
            return path;
        }
        let old = directory.join(format!("{PREFIX}{id}"));
        if old != path && is_work_folder(&old) {
            return old;
        }
        path
    }

    pub fn open(path: PathBuf) -> Result<Self> {
        fs::create_dir_all(&path)?;
        let lock = OutputFile::open(&path.join("lock")).map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock => Error::Busy,
            _ => Error::Io(error),
        })?;
        Ok(Self { path, lock })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Numeric names: nothing from the manifest becomes a path.
    pub fn piece(&self, track: usize, piece: usize) -> PathBuf {
        self.path.join(format!("{track}-{piece}.seg"))
    }

    /// Whether the track has any segment not joined yet.
    pub fn has_pieces(&self, track: usize) -> Result<bool> {
        let prefix = format!("{track}-");
        for entry in fs::read_dir(&self.path)? {
            let name = entry?.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) && name.ends_with(".seg") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn part_name(track: usize, part: usize) -> String {
        format!("{track}-{part}.part")
    }

    fn joined_path(&self, track: usize, part: usize) -> PathBuf {
        self.path.join(format!("{track}-{part}.joined"))
    }

    pub fn read(&self, name: &str) -> Result<Option<String>> {
        match fs::read_to_string(self.path.join(name)) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            // Unexpected content counts as missing: starting over is safe.
            Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes atomically.
    pub fn write(&self, name: &str, value: &impl Serialize) -> Result<()> {
        let temporary = self.path.join(format!("{name}.tmp"));
        let mut file = File::create(&temporary)?;
        file.write_all(&serde_json::to_vec(value).map_err(io::Error::from)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(temporary, self.path.join(name))?;
        Ok(())
    }

    /// End offsets of the pieces already in the continuous file.
    fn offsets(&self, track: usize, part: usize, count: usize) -> Result<Vec<u64>> {
        let data = match fs::read(self.joined_path(track, part)) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let (records, _) = data.as_chunks::<8>();
        let size =
            fs::metadata(self.path.join(Self::part_name(track, part))).map_or(0, |data| data.len());
        // A record that does not match the file invalidates the following ones.
        let mut last = 0;
        Ok(records
            .iter()
            .map(|end| u64::from_le_bytes(*end))
            .take(count)
            .take_while(|end| (std::mem::replace(&mut last, *end)..=size).contains(end))
            .collect())
    }

    /// Pieces of the track already on disk, joined or not.
    ///
    /// An initialization shared by several parts only counts if it is missing
    /// from none of them.
    pub fn stored(&self, track: usize, parts: &[Part]) -> Result<HashMap<usize, Stored>> {
        let mut found = HashMap::new();
        let mut missing = Vec::new();
        for (p, part) in parts.iter().enumerate() {
            let offsets = self.offsets(track, p, part.pieces.len())?;
            let mut start = 0;
            for (index, piece) in part.pieces.iter().enumerate() {
                if let Some(end) = offsets.get(index) {
                    let path = self.path.join(Self::part_name(track, p));
                    found.entry(*piece).or_insert(Stored {
                        path,
                        start,
                        length: end - start,
                    });
                    start = *end;
                    continue;
                }
                let path = self.piece(track, *piece);
                match fs::metadata(&path) {
                    Ok(data) => {
                        let stored = Stored {
                            path,
                            start: 0,
                            length: data.len(),
                        };
                        found.insert(*piece, stored);
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => missing.push(*piece),
                    Err(error) => return Err(error.into()),
                }
            }
        }
        for piece in missing {
            found.remove(&piece);
        }
        Ok(found)
    }

    /// Joins the pieces into continuous files, deleting each batch once it is
    /// safely on disk. Can be interrupted at any time and repeated.
    pub fn join(&self, track: usize, parts: &[Part], cancel: &CancellationToken) -> Result<()> {
        self.join_batches(track, parts, cancel, BATCH)
    }

    fn join_batches(
        &self,
        track: usize,
        parts: &[Part],
        cancel: &CancellationToken,
        batch: u64,
    ) -> Result<()> {
        let mut last_use = HashMap::new();
        for (p, part) in parts.iter().enumerate() {
            for piece in &part.pieces {
                last_use.insert(*piece, p);
            }
        }
        for (p, part) in parts.iter().enumerate() {
            let offsets = self.offsets(track, p, part.pieces.len())?;
            let mut end = offsets.last().copied().unwrap_or_default();
            let mut output = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.path.join(Self::part_name(track, p)))?;
            // Anything past the last record came from an interrupted batch.
            output.set_len(end)?;
            output.seek(SeekFrom::Start(end))?;
            let mut journal = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(self.joined_path(track, p))?;
            let recorded = offsets.len() as u64 * 8;
            journal.set_len(recorded)?;
            journal.seek(SeekFrom::Start(recorded))?;

            let remove = |pieces: &[usize]| {
                for piece in pieces {
                    if last_use[piece] == p {
                        match fs::remove_file(self.piece(track, *piece)) {
                            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                                return Err(error);
                            }
                            _ => {}
                        }
                    }
                }
                Ok(())
            };
            remove(&part.pieces[..offsets.len()])?;
            let mut safe = offsets.len();
            let mut records = Vec::new();
            let mut batch_start = end;
            for (index, piece) in part.pieces.iter().enumerate().skip(offsets.len()) {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                end += io::copy(&mut File::open(self.piece(track, *piece))?, &mut output)?;
                records.extend(end.to_le_bytes());
                if end - batch_start >= batch || index + 1 == part.pieces.len() {
                    output.sync_data()?;
                    journal.write_all(&records)?;
                    journal.sync_data()?;
                    remove(&part.pieces[safe..=index])?;
                    safe = index + 1;
                    records.clear();
                    batch_start = end;
                }
            }
        }
        Ok(())
    }

    /// Deletes everything this module created, except the lock.
    pub fn clear(&self) -> Result<()> {
        self.clear_except("lock")
    }

    /// Like [`clear`](Self::clear), also keeping the file `kept`.
    pub fn clear_except(&self, kept: &str) -> Result<()> {
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            let name = entry.file_name();
            if name != "lock"
                && name != kept
                && entry.file_type()?.is_file()
                && name.to_str().is_some_and(is_ours)
            {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// Removes the folder, unless it holds foreign files.
    pub fn remove(self) -> Result<()> {
        self.clear()?;
        // Still locked, so nobody starts using the folder in the meantime.
        fs::remove_file(self.path.join("lock"))?;
        drop(self.lock);
        fs::remove_dir(&self.path)?;
        Ok(())
    }
}

fn is_ours(name: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if [
        "lock",
        "origin",
        "origin.tmp",
        "plan",
        "closed",
        "closed.tmp",
        "check.tmp",
        "output.tmp",
        "done",
        "done.tmp",
    ]
    .contains(&name)
    {
        return true;
    }
    match name.split_once('.') {
        Some((stem, "seg" | "tmp" | "part" | "joined")) => stem
            .split_once('-')
            .is_some_and(|(track, index)| number(track) && number(index)),
        Some((stem, "ffconcat" | "vtt")) => number(stem),
        _ => false,
    }
}

pub(crate) fn is_work_folder(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| {
            let name = name.to_str()?;
            name.strip_prefix(PREFIX)
        })
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        && fs::symlink_metadata(path).is_ok_and(|data| data.is_dir())
        && path.join("lock").is_file()
}

/// Removes the temporary folder of an abandoned or already registered download,
/// as reported in [`MediaProgress::temporary`](crate::MediaProgress) and
/// [`MediaOutcome::temporary`](crate::MediaOutcome).
///
/// Returns [`Error::Busy`] if it is in use and refuses other folders.
pub fn remove_temporary(path: &Path) -> Result<()> {
    if !is_work_folder(path) {
        return Err(Error::InvalidOption("not a temporary media folder"));
    }
    Work::open(path.to_owned())?.remove()
}

/// Removes from `directory` the temporary folders idle for more than `max_age`
/// and returns how many were removed. Folders in use are kept.
pub fn clean_leftovers(directory: &Path, max_age: Duration) -> Result<usize> {
    let Some(limit) = SystemTime::now().checked_sub(max_age) else {
        return Ok(0);
    };
    let mut removed = 0;
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if is_work_folder(&path) && newest(&path).is_ok_and(|time| time < limit) {
            match remove_temporary(&path) {
                Ok(()) => removed += 1,
                Err(error) => tracing::debug!(%error, "leftover kept"),
            }
        }
    }
    Ok(removed)
}

fn newest(path: &Path) -> io::Result<SystemTime> {
    let mut time = fs::metadata(path)?.modified()?;
    for entry in fs::read_dir(path)? {
        time = time.max(entry?.metadata()?.modified()?);
    }
    Ok(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the temporary root outside the destination, an older folder in the
    /// destination is still found; without it, the new one goes under the root.
    #[test]
    fn folder_under_the_temporary_root_keeps_old_layouts() {
        let destination = tempfile::tempdir().unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join(".aidm-0011");
        let new = root.join(format!("{PREFIX}{ID}"));
        assert_eq!(Work::folder(&root, destination.path(), ID), new);

        let old = destination.path().join(format!("{PREFIX}{ID}"));
        fs::create_dir(&old).unwrap();
        fs::write(old.join("lock"), "").unwrap();
        assert!(is_work_folder(&old));
        assert_eq!(Work::folder(&root, destination.path(), ID), old);
        remove_temporary(&old).unwrap();
        assert!(!old.exists());
        // The new folder, already in use, wins over the old one.
        let work = Work::open(new.clone()).unwrap();
        let old = destination.path().join(format!("{PREFIX}{ID}"));
        fs::create_dir(&old).unwrap();
        fs::write(old.join("lock"), "").unwrap();
        assert_eq!(Work::folder(&root, destination.path(), ID), new);
        work.remove().unwrap();
    }
    use std::sync::atomic::{AtomicBool, Ordering};

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn part(pieces: &[usize]) -> Part {
        Part {
            pieces: pieces.to_vec(),
            duration: 0.0,
            timeline: 0,
            shift: 0.0,
            start: None,
        }
    }

    fn open(root: &Path) -> Work {
        Work::open(Work::folder(root, root, ID)).unwrap()
    }

    fn size(path: &Path) -> u64 {
        fs::read_dir(path)
            .unwrap()
            .filter_map(|entry| Some(entry.ok()?.metadata().ok()?.len()))
            .sum()
    }

    #[test]
    fn interrupted_join_resumes_from_the_last_record() {
        let root = tempfile::tempdir().unwrap();
        let work = open(root.path());
        // Piece 0 is the initialization of both parts.
        let parts = [part(&[0, 1, 2]), part(&[0, 3])];
        for (index, text) in ["I", "one", "two", "three"].iter().enumerate() {
            fs::write(work.piece(0, index), text).unwrap();
        }
        // Crash after recording "I" and "one", with a half-written batch.
        fs::write(work.path().join("0-0.part"), "Ionetw").unwrap();
        let mut journal = Vec::new();
        journal.extend(1_u64.to_le_bytes());
        journal.extend(4_u64.to_le_bytes());
        journal.extend([9, 9, 9]);
        fs::write(work.path().join("0-0.joined"), journal).unwrap();
        fs::remove_file(work.piece(0, 1)).unwrap();

        let stored = work.stored(0, &parts).unwrap();
        assert_eq!(stored.len(), 4);
        let mut text = String::new();
        stored[&1]
            .open()
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "one");
        drop(stored);

        let cancel = CancellationToken::new();
        for _ in 0..2 {
            work.join_batches(0, &parts, &cancel, 1).unwrap();
            let read = |name| fs::read_to_string(work.path().join(name)).unwrap();
            assert_eq!(
                (read("0-0.part"), read("0-1.part")),
                ("Ionetwo".into(), "Ithree".into())
            );
        }
        assert!((0..4).all(|index| !work.piece(0, index).exists()));
        assert_eq!(work.stored(0, &parts).unwrap().len(), 4);
    }

    #[test]
    fn join_does_not_duplicate_the_content_on_disk() {
        const PIECE: u64 = 1024 * 1024;
        let root = tempfile::tempdir().unwrap();
        let work = open(root.path());
        let parts = [part(&(0..16).collect::<Vec<_>>())];
        for index in 0..16 {
            fs::write(work.piece(0, index), vec![7; PIECE as usize]).unwrap();
        }
        let (done, mut peak) = (AtomicBool::new(false), 0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let cancel = CancellationToken::new();
                let result = work.join_batches(0, &parts, &cancel, PIECE);
                done.store(true, Ordering::SeqCst);
                result.unwrap();
            });
            while !done.load(Ordering::SeqCst) {
                peak = peak.max(size(work.path()));
            }
        });
        // Reads during the file swap may count one extra piece.
        assert!(peak <= 19 * PIECE, "peak of {peak} bytes");
        assert!(size(work.path()) < 17 * PIECE);
    }

    #[test]
    fn cleaning_spares_folders_in_use_recent_or_foreign() {
        let root = tempfile::tempdir().unwrap();
        let work = open(root.path());
        fs::write(work.piece(0, 0), "x").unwrap();
        let path = work.path().to_owned();
        let other = root.path().join("aidm-media-photos");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("lock"), "x").unwrap();

        let clean = |age| clean_leftovers(root.path(), Duration::from_secs(age)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(clean(0), 0, "folder in use");
        assert!(matches!(remove_temporary(&path), Err(Error::Busy)));
        drop(work);
        assert_eq!(clean(3600), 0, "recent folder");
        assert_eq!(clean(0), 1);
        assert!(!path.exists() && other.exists());
        assert!(remove_temporary(&other).is_err());

        // A foreign file keeps the folder.
        let work = open(root.path());
        fs::write(path.join("photo.jpg"), "x").unwrap();
        fs::write(work.piece(0, 0), "x").unwrap();
        assert!(work.remove().is_err());
        assert!(path.join("photo.jpg").exists() && !path.join("0-0.seg").exists());
    }
}
