//! Offset writes to the output file, temporary folders, and the final move to
//! the destination, on Windows, Linux, and macOS.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

/// A file that accepts concurrent writes at different positions.
///
/// Operations block: in async code, run them on a dedicated thread.
#[derive(Debug)]
pub struct OutputFile {
    file: File,
}

impl OutputFile {
    /// Opens or creates the file with exclusive access across processes, without truncating.
    ///
    /// Returns `WouldBlock` if another download is using the file.
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Discards the content and sets the size, without guaranteeing space is reserved.
    pub fn reset(&self, size: u64) -> io::Result<()> {
        self.file.set_len(0)?;
        self.file.set_len(size)
    }

    pub fn size(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    pub fn write_all_at(&self, data: &[u8], offset: u64) -> io::Result<()> {
        write_all_at(&self.file, data, offset)
    }

    /// Flushes the data to disk. Call it before persisting progress.
    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }
}

/// Creates the folder and its parents. On Linux and macOS, the leading dot in
/// the name already hides it; on Windows it gets the hidden attribute. Failing
/// to hide it is not an error.
pub fn create_hidden_dir(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    hide(path);
    Ok(())
}

#[cfg(windows)]
fn hide(path: &Path) {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    // No flashing console window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = Command::new("attrib")
        .arg("+h")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    if !status.is_ok_and(|status| status.success()) {
        tracing::debug!("could not hide the temporary folder");
    }
}

#[cfg(not(windows))]
fn hide(_: &Path) {}

/// Moves `source` to `target`, which may be an empty reservation created by the
/// caller (its content is replaced).
///
/// On the same volume it is just a `rename`. Across volumes, `copying` is
/// called, free space is checked, and the file is copied to a hidden name next
/// to the destination, synced, and swapped in; only then is the source removed.
/// If anything fails, the source stays intact.
pub fn move_file(source: &Path, target: &Path, copying: impl FnOnce()) -> io::Result<()> {
    match fs::rename(source, target) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {}
        result => return result,
    }
    copying();
    let size = fs::metadata(source)?.len();
    let folder = target.parent().unwrap_or(Path::new("."));
    // The empty reservation takes no space.
    if let Ok(free) = fs4::available_space(folder)
        && free < size
    {
        return Err(no_space(size - free));
    }
    copy_then_remove(source, target)
}

fn no_space(missing: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::StorageFull,
        format!("not enough space at the destination to move the file ({missing} bytes short)"),
    )
}

/// The cross-volume part of [`move_file`].
fn copy_then_remove(source: &Path, target: &Path) -> io::Result<()> {
    let mut name = OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(".aidm-copy");
    let temporary = target.with_file_name(name);
    let copied = fs::copy(source, &temporary)
        .and_then(|_| OpenOptions::new().write(true).open(&temporary)?.sync_all())
        .and_then(|()| fs::rename(&temporary, target));
    if let Err(error) = copied {
        let _ = fs::remove_file(&temporary);
        return Err(match error.kind() {
            io::ErrorKind::StorageFull => no_space(0),
            _ => error,
        });
    }
    fs::remove_file(source)
}

#[cfg(unix)]
fn write_all_at(file: &File, data: &[u8], offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(data, offset)
}

#[cfg(windows)]
fn write_all_at(file: &File, mut data: &[u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        match file.seek_write(data, offset) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                data = &data[written..];
                offset += written as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_out_of_order_and_reopens_without_truncating() {
        let path = std::env::temp_dir().join(format!("aidm-core-file-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);

        let file = OutputFile::open(&path).unwrap();
        file.reset(6).unwrap();
        file.write_all_at(b"def", 3).unwrap();
        file.sync().unwrap();
        let busy = OutputFile::open(&path).unwrap_err();
        assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
        drop(file);

        let file = OutputFile::open(&path).unwrap();
        assert_eq!(file.size().unwrap(), 6);
        file.write_all_at(b"abc", 0).unwrap();
        drop(file);

        assert_eq!(std::fs::read(&path).unwrap(), b"abcdef");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn moves_between_folders_and_over_the_reservation() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join(".aidm-x");
        create_hidden_dir(&work).unwrap();
        create_hidden_dir(&work).unwrap();
        let source = work.join("a.bin");
        fs::write(&source, b"data").unwrap();
        let target = root.path().join("a.bin");
        fs::write(&target, b"").unwrap();
        let mut copied = false;
        move_file(&source, &target, || copied = true).unwrap();
        assert!(!copied, "same volume: rename only");
        assert_eq!(fs::read(&target).unwrap(), b"data");
        assert!(!source.exists());
    }

    /// The path taken when `rename` fails with EXDEV.
    #[test]
    fn copy_between_volumes_is_complete_before_removing_the_source() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("partial");
        fs::write(&source, vec![7; 300_000]).unwrap();
        let target = root.path().join("final.bin");
        fs::write(&target, b"").unwrap();
        copy_then_remove(&source, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), vec![7; 300_000]);
        assert!(!source.exists());
        assert!(!root.path().join(".final.bin.aidm-copy").exists());

        // Without the source, nothing changes at the destination.
        let missing = root.path().join("gone");
        let other = root.path().join("other.bin");
        assert!(copy_then_remove(&missing, &other).is_err());
        assert!(!other.exists());
        assert!(!root.path().join(".other.bin.aidm-copy").exists());
    }
}
