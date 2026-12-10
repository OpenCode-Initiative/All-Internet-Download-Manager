//! Locates the external programs (yt-dlp, ffmpeg and deno). The installer puts
//! them next to the app (yt-dlp on Windows in a `yt-dlp` subfolder); then come
//! the PATH and the package manager folders, because the app inherits the PATH
//! of whoever started it (the browser, for example), which may predate the
//! program's installation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Maximum depth when searching inside a WinGet package.
const PACKAGE_DEPTH: usize = 3;

/// Path of the program `name`, or `None` if it is not found.
pub(crate) fn find(name: &str) -> Option<PathBuf> {
    let file = executable(name);
    // Programs shipped as a folder (yt-dlp on Windows) live in a subfolder of
    // the same name next to the app.
    let folder = app_dir().map(|dir| dir.join(name));
    folder
        .into_iter()
        .chain(search_dirs())
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
        .or_else(|| winget_package(name, &file))
}

/// PATH for child processes: the app folder and the ffmpeg and deno folders
/// first, so yt-dlp finds them even outside the inherited PATH.
pub(crate) fn child_path() -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = app_dir().into_iter().collect();
    for name in ["ffmpeg", "deno"] {
        if let Some(dir) = find(name).and_then(|path| path.parent().map(Path::to_path_buf))
            && !dirs.contains(&dir)
        {
            dirs.push(dir);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    std::env::join_paths(dirs).ok()
}

fn executable(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

fn app_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = app_dir().into_iter().collect();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.extend(known_dirs());
    dirs
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

#[cfg(windows)]
fn known_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(local) = env_dir("LOCALAPPDATA") {
        dirs.push(local.join(r"Microsoft\WinGet\Links"));
        dirs.extend(python_scripts(&local.join(r"Programs\Python")));
    }
    if let Some(roaming) = env_dir("APPDATA") {
        dirs.extend(python_scripts(&roaming.join("Python")));
    }
    if let Some(home) = env_dir("USERPROFILE") {
        dirs.push(home.join(r"scoop\shims"));
        dirs.push(home.join(r".deno\bin"));
    }
    if let Some(data) = env_dir("ProgramData") {
        dirs.push(data.join(r"chocolatey\bin"));
    }
    dirs
}

#[cfg(not(windows))]
fn known_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = env_dir("HOME") {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".deno/bin"));
    }
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/snap/bin",
    ] {
        dirs.push(PathBuf::from(dir));
    }
    dirs
}

/// `Scripts` of each installed Python 3 (where pip puts yt-dlp).
#[cfg(windows)]
fn python_scripts(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("python3")
        })
        .map(|entry| entry.path().join("Scripts"))
        .collect()
}

/// "Portable" WinGet package that has no shortcut in `Links` yet.
fn winget_package(name: &str, file: &str) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let root = env_dir("LOCALAPPDATA")?.join(r"Microsoft\WinGet\Packages");
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains(name)
        })
        .find_map(|entry| search(&entry.path(), file, PACKAGE_DEPTH))
}

fn search(dir: &Path, file: &str, depth: usize) -> Option<PathBuf> {
    let candidate = dir.join(file);
    if candidate.is_file() {
        return Some(candidate);
    }
    if depth == 0 {
        return None;
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .find_map(|entry| search(&entry.path(), file, depth - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_nested_folders_up_to_the_limit() {
        let root = tempfile::tempdir().unwrap();
        let deep = root.path().join("a").join("b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("tool"), b"").unwrap();
        assert_eq!(search(root.path(), "tool", 2), Some(deep.join("tool")));
        assert_eq!(search(root.path(), "tool", 1), None);
    }
}
