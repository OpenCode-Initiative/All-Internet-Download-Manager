CREATE TABLE queues (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    max_concurrent INTEGER NOT NULL,
    active INTEGER NOT NULL,
    schedule TEXT,
    speed_limit INTEGER
);
CREATE TABLE categories (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    extensions TEXT NOT NULL,
    directory TEXT
);
-- The "secret" columns are encrypted with the key kept in the system keychain.
CREATE TABLE server_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host TEXT NOT NULL UNIQUE,
    connections INTEGER,
    protocol TEXT,
    speed_limit INTEGER,
    user_agent TEXT,
    username TEXT,
    secret BLOB
);
CREATE TABLE quotas (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bytes INTEGER NOT NULL,
    hours INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0,
    period_start INTEGER
);
CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    value TEXT NOT NULL,
    proxy_secret BLOB
);
CREATE TABLE downloads (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Without the query: if there is one, the full URL is in "url_secret".
    url TEXT NOT NULL,
    url_secret BLOB,
    directory TEXT NOT NULL,
    directory_fixed INTEGER NOT NULL,
    staging TEXT NOT NULL,
    file_name TEXT,
    publishing TEXT,
    status TEXT NOT NULL,
    total INTEGER,
    downloaded INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    http_version TEXT,
    sha256 TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    priority INTEGER NOT NULL,
    position INTEGER NOT NULL,
    queue_id INTEGER NOT NULL REFERENCES queues(id),
    category_id INTEGER REFERENCES categories(id) ON DELETE SET NULL,
    category_auto INTEGER NOT NULL,
    connections INTEGER,
    protocol TEXT,
    speed_limit INTEGER,
    forced INTEGER NOT NULL DEFAULT 0,
    secret BLOB
);
-- Requests already accepted. They stay here after the download is deleted, so a
-- resend from the browser does not create it again.
CREATE TABLE requests (
    id TEXT PRIMARY KEY,
    download_id INTEGER REFERENCES downloads(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX requests_by_download ON requests(download_id);
CREATE INDEX requests_by_date ON requests(created_at);
CREATE INDEX downloads_by_status ON downloads(status);
CREATE INDEX downloads_by_queue ON downloads(queue_id, position);
CREATE INDEX downloads_by_category ON downloads(category_id);

INSERT INTO settings (id, value) VALUES (1, '{}');
INSERT INTO queues (name, max_concurrent, active) VALUES ('Main', 3, 1);
INSERT INTO categories (name, extensions) VALUES
    ('Compressed', '["zip","rar","7z","tar","gz","bz2","xz","zst","tgz"]'),
    ('Documents', '["pdf","doc","docx","xls","xlsx","ppt","pptx","odt","ods","epub","txt"]'),
    ('Music', '["mp3","flac","wav","aac","ogg","opus","m4a"]'),
    ('Video', '["mp4","mkv","webm","avi","mov","wmv","m4v"]'),
    ('Programs', '["exe","msi","msix","dmg","pkg","deb","rpm","appimage","apk"]');
