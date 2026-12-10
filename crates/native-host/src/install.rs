//! Host registration in browsers: for the current user or, on Linux, system-wide
//! (used by the `.deb` package).

use std::{
    env, fmt, fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

pub const HOST_NAME: &str = "com.aidm.host";

/// Default extension IDs. The same file generates the extension manifests, so
/// changing an ID means editing only `extension/ids.json` (see `extension/manifest.mjs`).
#[derive(Deserialize)]
struct DefaultIds {
    chromium: String,
    firefox: String,
}

impl DefaultIds {
    fn load() -> Self {
        serde_json::from_str(include_str!("../../../extension/ids.json"))
            .expect("ids.json is checked in the tests")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Browser {
    Chrome,
    Edge,
    Chromium,
    Brave,
    Firefox,
}

impl Browser {
    pub const ALL: [Self; 5] = [
        Self::Chrome,
        Self::Edge,
        Self::Chromium,
        Self::Brave,
        Self::Firefox,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Chromium => "Chromium",
            Self::Brave => "Brave",
            Self::Firefox => "Firefox",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtensionId {
    Chromium(String),
    Firefox(String),
}

impl ExtensionId {
    /// Chromium IDs have 32 letters from `a` to `p`. Firefox IDs look like
    /// `name@domain` or `{guid}`.
    pub fn parse(value: &str) -> Result<Self, String> {
        if value.len() == 32 && value.bytes().all(|b| matches!(b, b'a'..=b'p')) {
            return Ok(Self::Chromium(value.into()));
        }
        let allowed = |c: char| c.is_ascii_alphanumeric() || "-._@{}".contains(c);
        if value.chars().all(allowed)
            && (value.contains('@') || (value.starts_with('{') && value.ends_with('}')))
        {
            return Ok(Self::Firefox(value.into()));
        }
        Err("invalid extension ID".into())
    }
}

/// Where to write the registrations. Tests use a temporary folder.
pub struct Locations {
    /// Windows: manifest folder. Linux: configuration folder. macOS:
    /// `~/Library/Application Support`.
    data: PathBuf,
    /// Only Firefox on Linux uses the home folder.
    #[cfg_attr(not(all(unix, not(target_os = "macos"))), expect(dead_code))]
    home: PathBuf,
    /// Key, under `HKEY_CURRENT_USER`, that plays the role of `Software`.
    /// `None` leaves the Registry untouched.
    #[cfg(windows)]
    registry: Option<String>,
    /// Linux: system-wide registration. `data` is then the root (`/`).
    #[cfg(all(unix, not(target_os = "macos")))]
    system: bool,
}

impl Locations {
    pub fn current_user() -> anyhow::Result<Self> {
        let directory = |name: &str| {
            env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let home = directory(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .context("user folder not found")?;
        #[cfg(windows)]
        {
            let local = directory("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
            Ok(Self {
                data: local.join("aidm").join("native-messaging"),
                home,
                registry: Some("Software".into()),
            })
        }
        #[cfg(not(windows))]
        {
            let data = if cfg!(target_os = "macos") {
                home.join("Library/Application Support")
            } else {
                directory("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"))
            };
            Ok(Self {
                data,
                home,
                #[cfg(all(unix, not(target_os = "macos")))]
                system: false,
            })
        }
    }

    /// System-wide registration, read by all users. Requires root.
    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn system() -> Self {
        Self::system_at(PathBuf::from("/"))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn system_at(root: PathBuf) -> Self {
        Self {
            data: root.clone(),
            home: root,
            system: true,
        }
    }

    #[cfg(windows)]
    fn manifest(&self, browser: Browser) -> PathBuf {
        windows_manifest(&self.data, browser)
    }

    #[cfg(not(windows))]
    fn manifest(&self, browser: Browser) -> PathBuf {
        self.manifest_named(browser, HOST_NAME)
    }

    #[cfg(target_os = "macos")]
    fn manifest_named(&self, browser: Browser, name: &str) -> PathBuf {
        self.data
            .join(match browser {
                Browser::Chrome => "Google/Chrome",
                Browser::Edge => "Microsoft Edge",
                Browser::Chromium => "Chromium",
                Browser::Brave => "BraveSoftware/Brave-Browser",
                Browser::Firefox => "Mozilla",
            })
            .join("NativeMessagingHosts")
            .join(format!("{name}.json"))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn manifest_named(&self, browser: Browser, name: &str) -> PathBuf {
        if self.system {
            // Brave reads the Chrome folder, so both share the manifest.
            let directory = match browser {
                Browser::Chrome | Browser::Brave => "etc/opt/chrome/native-messaging-hosts",
                Browser::Edge => "etc/opt/edge/native-messaging-hosts",
                Browser::Chromium => "etc/chromium/native-messaging-hosts",
                Browser::Firefox => "usr/lib/mozilla/native-messaging-hosts",
            };
            return self.data.join(directory).join(format!("{name}.json"));
        }
        let directory = match browser {
            Browser::Chrome => self.data.join("google-chrome/NativeMessagingHosts"),
            Browser::Edge => self.data.join("microsoft-edge/NativeMessagingHosts"),
            Browser::Chromium => self.data.join("chromium/NativeMessagingHosts"),
            Browser::Brave => self
                .data
                .join("BraveSoftware/Brave-Browser/NativeMessagingHosts"),
            Browser::Firefox => self.home.join(".mozilla/native-messaging-hosts"),
        };
        directory.join(format!("{name}.json"))
    }
}

/// On Windows the manifests live in a folder of our own, named after the browser.
#[cfg(windows)]
fn windows_manifest(data: &Path, browser: Browser) -> PathBuf {
    // Brave reads the Chrome key, so both share the manifest.
    data.join(match browser {
        Browser::Chrome | Browser::Brave => "chrome.json",
        Browser::Edge => "edge.json",
        Browser::Chromium => "chromium.json",
        Browser::Firefox => "firefox.json",
    })
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    name: String,
    description: String,
    path: PathBuf,
    r#type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allowed_origins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allowed_extensions: Vec<String>,
}

/// The given IDs replace the default for the browser family.
pub fn install(
    locations: &Locations,
    browser: Browser,
    host: &Path,
    ids: &[ExtensionId],
) -> anyhow::Result<()> {
    let mut origins: Vec<_> = ids
        .iter()
        .filter_map(|id| match id {
            ExtensionId::Chromium(id) => Some(format!("chrome-extension://{id}/")),
            ExtensionId::Firefox(_) => None,
        })
        .collect();
    let mut extensions: Vec<_> = ids
        .iter()
        .filter_map(|id| match id {
            ExtensionId::Firefox(id) => Some(id.clone()),
            ExtensionId::Chromium(_) => None,
        })
        .collect();
    if browser == Browser::Firefox {
        origins.clear();
        if extensions.is_empty() {
            extensions.push(DefaultIds::load().firefox);
        }
    } else {
        extensions.clear();
        if origins.is_empty() {
            origins.push(format!(
                "chrome-extension://{}/",
                DefaultIds::load().chromium
            ));
        }
    }
    let manifest = Manifest {
        name: HOST_NAME.into(),
        description: "All Internet Download Manager (AIDM) bridge".into(),
        path: host.into(),
        r#type: "stdio".into(),
        allowed_origins: origins,
        allowed_extensions: extensions,
    };
    let path = locations.manifest(browser);
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)
            .with_context(|| format!("could not create {}", directory.display()))?;
    }
    fs::write(&path, serde_json::to_vec_pretty(&manifest)?)
        .with_context(|| format!("could not write {}", path.display()))?;
    #[cfg(windows)]
    registry::write(locations, browser, &path)?;
    Ok(())
}

/// On Windows, Chrome and Brave share a single registration, and removing one
/// would disable the other. So removal is only accepted for both together.
#[cfg(windows)]
pub fn check_removal(browsers: &[Browser]) -> anyhow::Result<()> {
    if browsers.contains(&Browser::Chrome) != browsers.contains(&Browser::Brave) {
        bail!(
            "on Windows, Chrome and Brave use the same registration, and removal affects both. \
             Nothing was removed. To continue, use --browser chrome,brave"
        );
    }
    Ok(())
}

pub fn uninstall(locations: &Locations, browser: Browser) -> anyhow::Result<()> {
    #[cfg(windows)]
    registry::remove(locations, browser, HOST_NAME)?;
    remove_manifest(&locations.manifest(browser))
}

fn remove_manifest(path: &Path) -> anyhow::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("could not remove {}", path.display()));
        }
        _ => {}
    }
    // On Windows the manifests live in a folder of our own: if it is now empty, it goes too.
    // On other systems the folder belongs to the browser and is left alone.
    #[cfg(windows)]
    for directory in path.ancestors().skip(1).take(2) {
        if fs::remove_dir(directory).is_err() {
            break;
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Installed(PathBuf),
    /// The manifest exists, but points to an executable that no longer exists.
    MissingHost(PathBuf),
    NotInstalled,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Installed(path) => write!(f, "registered at {}", path.display()),
            Self::MissingHost(path) => write!(
                f,
                "registered, but the executable does not exist: {}",
                path.display()
            ),
            Self::NotInstalled => f.write_str("not registered"),
        }
    }
}

pub fn status(locations: &Locations, browser: Browser) -> anyhow::Result<Status> {
    let path = locations.manifest(browser);
    #[cfg(windows)]
    if !registry::points_to(locations, browser, &path)? {
        return Ok(Status::NotInstalled);
    }
    let content = match fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Status::NotInstalled),
        content => content.with_context(|| format!("could not read {}", path.display()))?,
    };
    let manifest: Manifest = serde_json::from_slice(&content)
        .with_context(|| format!("invalid manifest at {}", path.display()))?;
    if manifest.name != HOST_NAME {
        bail!("unexpected manifest at {}", path.display());
    }
    Ok(if manifest.path.is_file() {
        Status::Installed(manifest.path)
    } else {
        Status::MissingHost(manifest.path)
    })
}

#[cfg(windows)]
mod registry {
    use windows_registry::CURRENT_USER;

    use super::*;

    const ERROR_FILE_NOT_FOUND: i32 = 0x8007_0002_u32 as i32;

    fn key(locations: &Locations, browser: Browser, name: &str) -> Option<String> {
        let vendor = match browser {
            Browser::Chrome | Browser::Brave => r"Google\Chrome",
            Browser::Edge => r"Microsoft\Edge",
            Browser::Chromium => "Chromium",
            Browser::Firefox => "Mozilla",
        };
        let root = locations.registry.as_ref()?;
        Some(format!(r"{root}\{vendor}\NativeMessagingHosts\{name}"))
    }

    pub fn write(locations: &Locations, browser: Browser, manifest: &Path) -> anyhow::Result<()> {
        let Some(key) = key(locations, browser, HOST_NAME) else {
            return Ok(());
        };
        let manifest = manifest
            .to_str()
            .context("the manifest path is not valid Unicode")?;
        CURRENT_USER
            .create(&key)
            .and_then(|key| key.set_string("", manifest))
            .with_context(|| format!(r"could not write HKCU\{key}"))
    }

    pub fn remove(locations: &Locations, browser: Browser, name: &str) -> anyhow::Result<()> {
        let Some(key) = key(locations, browser, name) else {
            return Ok(());
        };
        match CURRENT_USER.remove_tree(&key) {
            Err(e) if e.code().0 != ERROR_FILE_NOT_FOUND => {
                Err(e).with_context(|| format!(r"could not remove HKCU\{key}"))
            }
            _ => Ok(()),
        }
    }

    pub fn points_to(
        locations: &Locations,
        browser: Browser,
        manifest: &Path,
    ) -> anyhow::Result<bool> {
        let Some(key) = key(locations, browser, HOST_NAME) else {
            return Ok(true);
        };
        match CURRENT_USER.open(&key).and_then(|key| key.get_string("")) {
            Ok(value) => Ok(Path::new(&value) == manifest),
            Err(e) if e.code().0 == ERROR_FILE_NOT_FOUND => Ok(false),
            Err(e) => Err(e).with_context(|| format!(r"could not read HKCU\{key}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locations(directory: &Path) -> Locations {
        Locations {
            data: directory.join("data"),
            home: directory.join("home"),
            #[cfg(windows)]
            registry: None,
            #[cfg(all(unix, not(target_os = "macos")))]
            system: false,
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn installs_and_removes_system_wide() {
        let directory = tempfile::tempdir().unwrap();
        let locations = Locations::system_at(directory.path().to_owned());
        round_trip(&locations);
        let host = env::current_exe().unwrap();
        install(&locations, Browser::Edge, &host, &[]).unwrap();
        install(&locations, Browser::Firefox, &host, &[]).unwrap();
        let root = directory.path();
        assert!(
            root.join("etc/opt/edge/native-messaging-hosts/com.aidm.host.json")
                .is_file()
        );
        assert!(
            root.join("usr/lib/mozilla/native-messaging-hosts/com.aidm.host.json")
                .is_file()
        );
        // Nothing goes to the home folder.
        assert!(!root.join(".mozilla").exists() && !root.join(".config").exists());
    }

    fn read(locations: &Locations, browser: Browser) -> serde_json::Value {
        serde_json::from_slice(&fs::read(locations.manifest(browser)).unwrap()).unwrap()
    }

    fn round_trip(locations: &Locations) {
        let host = env::current_exe().unwrap();
        for browser in Browser::ALL {
            assert_eq!(status(locations, browser).unwrap(), Status::NotInstalled);
            // Removing what does not exist is not an error.
            uninstall(locations, browser).unwrap();
            install(locations, browser, &host, &[]).unwrap();
            assert_eq!(
                status(locations, browser).unwrap(),
                Status::Installed(host.clone())
            );
            uninstall(locations, browser).unwrap();
            assert_eq!(status(locations, browser).unwrap(), Status::NotInstalled);
        }
    }

    #[test]
    fn installs_and_removes_in_temporary_directory() {
        let directory = tempfile::tempdir().unwrap();
        round_trip(&locations(directory.path()));
    }

    /// Writes to a throwaway Registry key, so it only runs on request.
    #[cfg(windows)]
    #[test]
    #[ignore = "modifies HKCU\\Software\\aidm-tests"]
    fn installs_and_removes_in_test_registry_key() {
        let directory = tempfile::tempdir().unwrap();
        let mut locations = locations(directory.path());
        locations.registry = Some(r"Software\aidm-tests".into());
        round_trip(&locations);
        windows_registry::CURRENT_USER
            .remove_tree(r"Software\aidm-tests")
            .unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn shared_registration_is_only_removed_for_both() {
        use Browser::*;
        for browsers in [&[Chrome][..], &[Brave], &[Edge, Brave]] {
            assert!(check_removal(browsers).is_err(), "{browsers:?}");
        }
        for browsers in [&[Brave, Chrome][..], &[Edge], &Browser::ALL] {
            assert!(check_removal(browsers).is_ok(), "{browsers:?}");
        }
    }

    #[test]
    fn manifest_content() {
        let directory = tempfile::tempdir().unwrap();
        let locations = locations(directory.path());
        let host = directory.path().join("missing");
        install(&locations, Browser::Edge, &host, &[]).unwrap();
        let edge = read(&locations, Browser::Edge);
        assert_eq!(edge["name"], HOST_NAME);
        assert_eq!(edge["type"], "stdio");
        assert_eq!(
            edge["allowed_origins"],
            serde_json::json!([format!(
                "chrome-extension://{}/",
                DefaultIds::load().chromium
            )])
        );
        // Firefox rejects the Chromium field and vice versa.
        assert!(edge.get("allowed_extensions").is_none());
        assert_eq!(
            status(&locations, Browser::Edge).unwrap(),
            Status::MissingHost(host.clone())
        );

        let ids = [
            ExtensionId::parse(&"a".repeat(32)).unwrap(),
            ExtensionId::parse("other@example.com").unwrap(),
        ];
        install(&locations, Browser::Chrome, &host, &ids).unwrap();
        install(&locations, Browser::Firefox, &host, &ids).unwrap();
        assert_eq!(
            read(&locations, Browser::Chrome)["allowed_origins"],
            serde_json::json!([format!("chrome-extension://{}/", "a".repeat(32))])
        );
        let firefox = read(&locations, Browser::Firefox);
        assert_eq!(
            firefox["allowed_extensions"],
            serde_json::json!(["other@example.com"])
        );
        assert!(firefox.get("allowed_origins").is_none());
    }

    #[test]
    fn validates_extension_ids() {
        let DefaultIds { chromium, firefox } = DefaultIds::load();
        assert_eq!(
            ExtensionId::parse(&chromium),
            Ok(ExtensionId::Chromium(chromium.clone()))
        );
        assert_eq!(
            ExtensionId::parse(&firefox),
            Ok(ExtensionId::Firefox(firefox.clone()))
        );
        for invalid in ["", "*", "abc", "a b@c", "z\"@x"] {
            assert!(ExtensionId::parse(invalid).is_err(), "{invalid}");
        }
        // An ID with letters outside `a` to `p` is not a Chromium ID.
        assert!(ExtensionId::parse(&"z".repeat(32)).is_err());
    }
}
