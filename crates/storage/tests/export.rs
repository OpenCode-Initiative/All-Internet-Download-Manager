//! Exporting and importing settings between two databases.

use aidm_storage::*;
use chrono::Local;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Folder deleted at the end of the test.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "aidm-export-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn folder(&self, name: &str) -> String {
        let path = self.0.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path.to_str().unwrap().into()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn open(directory: &TempDir, name: &str) -> (Manager, Arc<MemoryVault>) {
    let vault = Arc::new(MemoryVault::default());
    let clock: Clock = Arc::new(|| Local::now().fixed_offset());
    let manager = Manager::with(directory.0.join(name), vault.clone(), clock)
        .await
        .unwrap();
    (manager, vault)
}

/// Source with a bit of everything, passwords included.
async fn source(directory: &TempDir) -> Manager {
    let (manager, _) = open(directory, "source.db").await;
    let settings = Settings {
        default_directory: Some(directory.folder("downloaded")),
        connections: 4,
        proxy: Some("http://ana:proxy-password@proxy.local:3128".into()),
        user_agent: Some("Test/1.0".into()),
        ffmpeg: Some("/opt/ffmpeg/ffmpeg".into()),
        ..manager.settings().await.unwrap()
    };
    manager.save_settings(settings).await.unwrap();

    let mut main = manager.queues().await.unwrap().remove(0);
    main.name = "Main renamed".into();
    main.max_concurrent = 5;
    manager.save_queue(main).await.unwrap();
    manager
        .save_queue(Queue {
            id: 0,
            name: "Night".into(),
            max_concurrent: 2,
            active: true,
            schedule: Some(Schedule {
                days: vec![1, 2, 3],
                start_minute: 22 * 60,
                end_minute: 6 * 60,
            }),
            speed_limit: Some(100_000),
        })
        .await
        .unwrap();

    manager
        .save_category(Category {
            id: 0,
            name: "Books".into(),
            extensions: vec!["epub".into(), "mobi".into()],
            directory: Some(directory.folder("books")),
            enabled: true,
        })
        .await
        .unwrap();
    manager
        .save_category(Category {
            id: 0,
            name: "Images".into(),
            extensions: vec!["png".into()],
            directory: Some(directory.0.join("missing").to_str().unwrap().into()),
            enabled: true,
        })
        .await
        .unwrap();

    manager
        .save_rule(
            ServerRule {
                id: 0,
                host: "*.example.com".into(),
                connections: Some(3),
                protocol: Some(Protocol::Http2),
                speed_limit: None,
                user_agent: None,
                username: Some("ana".into()),
            },
            Some("rule-password".into()),
        )
        .await
        .unwrap();
    manager
        .save_quota(Quota {
            id: 0,
            bytes: 1 << 30,
            hours: 24,
            used_bytes: 0,
            period_start: None,
        })
        .await
        .unwrap();
    manager
}

fn without_ids<T>(items: Vec<T>, clear: impl Fn(&mut T)) -> Vec<T> {
    items
        .into_iter()
        .map(|mut item| {
            clear(&mut item);
            item
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn round_trip_reproduces_everything_but_secrets() {
    let directory = TempDir::new();
    let from = source(&directory).await;
    let data = from.export_settings().await.unwrap().to_json();
    let text = String::from_utf8(data.clone()).unwrap();
    for secret in ["proxy-password", "rule-password", "/opt/ffmpeg"] {
        assert!(!text.contains(secret), "{secret} in the exported file");
    }

    let (to, vault) = open(&directory, "target.db").await;
    let file = SettingsFile::parse(&data).unwrap();
    let preview = to.preview_import(file.clone()).await.unwrap();
    // The preview changes nothing.
    assert_eq!(to.queues().await.unwrap().len(), 1);
    let summary = to.import_settings(file).await.unwrap();
    assert_eq!(preview, summary);
    assert!(summary.settings);
    assert_eq!(
        summary.queues,
        Counts {
            created: 1,
            updated: 1
        }
    );
    // The five default categories already exist (updated); Books and Images are new.
    assert_eq!(
        summary.categories,
        Counts {
            created: 2,
            updated: 5
        }
    );
    assert_eq!(
        summary.rules,
        Counts {
            created: 1,
            updated: 0
        }
    );
    assert_eq!(
        summary.quotas,
        Counts {
            created: 1,
            updated: 0
        }
    );
    assert_eq!(summary.rules_without_password, 1);
    assert_eq!(summary.warnings.len(), 1, "{:?}", summary.warnings);
    assert!(summary.warnings[0].contains("Images"));

    let clear_queue = |q: &mut Queue| q.id = 0;
    assert_eq!(
        without_ids(to.queues().await.unwrap(), clear_queue),
        without_ids(from.queues().await.unwrap(), clear_queue)
    );
    assert_eq!(to.queues().await.unwrap()[0].name, "Main renamed");

    let clear_category = |c: &mut Category| c.id = 0;
    let mut expected = without_ids(from.categories().await.unwrap(), clear_category);
    expected.last_mut().unwrap().directory = None;
    assert_eq!(
        without_ids(to.categories().await.unwrap(), clear_category),
        expected
    );

    let clear_rule = |r: &mut ServerRule| r.id = 0;
    assert_eq!(
        without_ids(to.rules().await.unwrap(), clear_rule),
        without_ids(from.rules().await.unwrap(), clear_rule)
    );
    let quotas = to.quotas().await.unwrap();
    assert_eq!((quotas[0].bytes, quotas[0].hours), (1 << 30, 24));

    let settings = to.settings().await.unwrap();
    let original = from.settings().await.unwrap();
    assert_eq!(settings.proxy.as_deref(), Some("http://proxy.local:3128/"));
    assert_eq!(settings.connections, 4);
    assert_eq!(settings.default_directory, original.default_directory);
    assert_eq!(settings.user_agent.as_deref(), Some("Test/1.0"));
    assert_eq!(settings.ffmpeg, None);
    // No password ended up in the target keychain.
    assert!(vault.values().is_empty());

    from.shutdown().await;
    to.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_updates_by_name_and_deletes_nothing() {
    let directory = TempDir::new();
    let from = source(&directory).await;
    let file = from.export_settings().await.unwrap();
    from.shutdown().await;

    let (to, _) = open(&directory, "target.db").await;
    to.save_queue(Queue {
        id: 0,
        name: "Night".into(),
        max_concurrent: 1,
        active: false,
        schedule: None,
        speed_limit: None,
    })
    .await
    .unwrap();
    to.save_queue(Queue {
        id: 0,
        name: "Local only".into(),
        max_concurrent: 1,
        active: true,
        schedule: None,
        speed_limit: None,
    })
    .await
    .unwrap();
    // Same server and user: this machine's password is kept.
    to.save_rule(
        ServerRule {
            id: 0,
            host: "*.example.com".into(),
            connections: None,
            protocol: None,
            speed_limit: None,
            user_agent: None,
            username: Some("ana".into()),
        },
        Some("local-password".into()),
    )
    .await
    .unwrap();

    let summary = to.import_settings(file).await.unwrap();
    assert_eq!(
        summary.queues,
        Counts {
            created: 0,
            updated: 2
        }
    );
    assert_eq!(
        summary.rules,
        Counts {
            created: 0,
            updated: 1
        }
    );
    assert_eq!(summary.rules_without_password, 0);

    let queues = to.queues().await.unwrap();
    let names: Vec<&str> = queues.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(names, ["Main renamed", "Night", "Local only"]);
    let night = &queues[1];
    assert_eq!((night.max_concurrent, night.active), (2, true));
    assert!(night.schedule.is_some());
    let rules = to.rules().await.unwrap();
    assert_eq!(rules[0].connections, Some(3));

    // Importing again duplicates nothing.
    let again = to
        .import_settings(to.export_settings().await.unwrap())
        .await
        .unwrap();
    assert_eq!(again.queues.created + again.categories.created, 0);
    assert_eq!(to.queues().await.unwrap().len(), 3);
    to.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_files_change_nothing() {
    let directory = TempDir::new();
    let (manager, _) = open(&directory, "aidm.db").await;
    let before = (
        manager.queues().await.unwrap(),
        manager.categories().await.unwrap(),
        manager.settings().await.unwrap(),
    );

    let too_big = vec![b' '; MAX_FILE_SIZE + 1];
    assert!(SettingsFile::parse(&too_big).is_err());
    assert!(SettingsFile::parse(b"none of this").is_err());
    assert!(SettingsFile::parse(br#"{"format":"other","version":1}"#).is_err());
    let newer = br#"{"format":"aidm-settings","version":2}"#;
    assert!(
        SettingsFile::parse(newer)
            .err()
            .unwrap()
            .to_string()
            .contains("newer version")
    );
    assert!(SettingsFile::parse(br#"{"format":"aidm-settings","version":1,"queues":5}"#).is_err());

    // Valid format, but with a queue without slots after good items.
    let bad = br#"{"format":"aidm-settings","version":1,
        "settings":{"connections":3},
        "categories":[{"name":"New","extensions":["x"]}],
        "queues":[{"name":"Good","maxConcurrent":1,"active":true},
                  {"name":"Bad","maxConcurrent":0,"active":true}]}"#;
    let file = SettingsFile::parse(bad).unwrap();
    assert!(manager.preview_import(file.clone()).await.is_err());
    assert!(manager.import_settings(file).await.is_err());

    let bad_proxy = br#"{"format":"aidm-settings","version":1,
        "settings":{"proxy":"not a url","connections":3}}"#;
    let file = SettingsFile::parse(bad_proxy).unwrap();
    assert!(manager.import_settings(file).await.is_err());

    let after = (
        manager.queues().await.unwrap(),
        manager.categories().await.unwrap(),
        manager.settings().await.unwrap(),
    );
    assert_eq!(before, after);
    manager.shutdown().await;
}

/// The temporary folder goes in the file. If it does not exist on the other machine,
/// temporary data goes back next to the destination, with a warning.
#[tokio::test(flavor = "multi_thread")]
async fn temporary_folder_travels_and_falls_back_when_missing() {
    let directory = TempDir::new();
    let (from, _) = open(&directory, "source.db").await;
    let temporary = directory.folder("temporary");
    let settings = Settings {
        temp_dir: Some(temporary.clone()),
        ..from.settings().await.unwrap()
    };
    from.save_settings(settings).await.unwrap();
    let data = from.export_settings().await.unwrap().to_json();

    let (to, _) = open(&directory, "target.db").await;
    let summary = to
        .import_settings(SettingsFile::parse(&data).unwrap())
        .await
        .unwrap();
    assert!(summary.warnings.is_empty(), "{:?}", summary.warnings);
    assert_eq!(
        to.settings().await.unwrap().temp_dir,
        Some(temporary.clone())
    );

    std::fs::remove_dir(&temporary).unwrap();
    let (other, _) = open(&directory, "other.db").await;
    let summary = other
        .import_settings(SettingsFile::parse(&data).unwrap())
        .await
        .unwrap();
    assert_eq!(summary.warnings.len(), 1, "{:?}", summary.warnings);
    assert!(summary.warnings[0].contains("temporary folder"));
    assert_eq!(other.settings().await.unwrap().temp_dir, None);

    from.shutdown().await;
    to.shutdown().await;
    other.shutdown().await;
}
