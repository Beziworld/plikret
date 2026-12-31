PRAGMA user_version = 1;
BEGIN TRANSACTION;
CREATE TABLE backups (id TEXT PRIMARY KEY, job TEXT NOT NULL, created INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE baselines (
    pair TEXT NOT NULL, path TEXT NOT NULL, source TEXT NOT NULL, target TEXT NOT NULL,
    PRIMARY KEY (pair, path)
) WITHOUT ROWID;
CREATE TABLE deployments (
    id TEXT PRIMARY KEY, project TEXT, target TEXT, started INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE TABLE events (
    id INTEGER PRIMARY KEY, time INTEGER NOT NULL, job TEXT, profile TEXT, operation TEXT NOT NULL,
    path TEXT NOT NULL, size INTEGER NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL
);
CREATE TABLE hosts (host TEXT PRIMARY KEY, key TEXT NOT NULL, fingerprint TEXT NOT NULL, added INTEGER NOT NULL);
CREATE TABLE plans (
    id TEXT PRIMARY KEY, created INTEGER NOT NULL, origin TEXT NOT NULL, state TEXT NOT NULL,
    digest TEXT NOT NULL, data TEXT NOT NULL
);
CREATE TABLE profiles (id TEXT PRIMARY KEY, data TEXT NOT NULL);
INSERT INTO "profiles" VALUES('deae36a7-3827-44ae-aceb-1b8a9544784a','{"id":"deae36a7-3827-44ae-aceb-1b8a9544784a","name":"Shop","folder":"Acme","protocol":"sftp","host":"shop.example","port":22,"user":"deploy","auth":{"kind":"key","path":"C:\\keys\\id"},"environment":"test","read_only":false,"remote_root":"/srv/www","local_root":"","tags":[],"favorite":false,"encoding":null,"max_connections":null,"jump":null,"limit_kib":0,"ftp_mode":"default","bypass_proxy":false,"s3":{"region":"us-east-1","bucket":"","path_style":false},"notes":""}');
INSERT INTO "profiles" VALUES('503ba5ed-406d-4f01-87b2-acc27352ba1a','{"id":"503ba5ed-406d-4f01-87b2-acc27352ba1a","name":"Files","folder":"","protocol":"ftps","host":"files.example","port":21,"user":"web","auth":{"kind":"ask"},"environment":"dev","read_only":false,"remote_root":"","local_root":"","tags":[],"favorite":false,"encoding":null,"max_connections":null,"jump":null,"limit_kib":500,"ftp_mode":"active","bypass_proxy":false,"s3":{"region":"us-east-1","bucket":"","path_style":false},"notes":""}');
INSERT INTO "profiles" VALUES('62871797-8860-4dae-bce4-4b4e4a6c424b','{"id":"62871797-8860-4dae-bce4-4b4e4a6c424b","name":"Behind","folder":"","protocol":"sftp","host":"10.0.0.5","port":22,"user":"deploy","auth":{"kind":"agent"},"environment":"private","read_only":true,"remote_root":"","local_root":"","tags":[],"favorite":false,"encoding":null,"max_connections":null,"jump":"deae36a7-3827-44ae-aceb-1b8a9544784a","limit_kib":0,"ftp_mode":"default","bypass_proxy":false,"s3":{"region":"us-east-1","bucket":"","path_style":false},"notes":""}');
CREATE TABLE projects (id TEXT PRIMARY KEY, data TEXT NOT NULL);
INSERT INTO "projects" VALUES('41d3c53f-fbce-4735-895e-adc0b9dfef9a','{"id":"41d3c53f-fbce-4735-895e-adc0b9dfef9a","name":"Site","local_root":"C:\\sites\\site","template":"laravel","targets":{"test":{"profile":"deae36a7-3827-44ae-aceb-1b8a9544784a","root":"/srv/www/site","rules":{"protect":[{"pattern":"storage","reason":{"key":"rule.storage"}},{"pattern":"public/storage","reason":{"key":"rule.storage_link"}},{"pattern":"auth.json","reason":{"key":"rule.composer"}},{"pattern":".env*","reason":{"key":"rule.env"}},{"pattern":"**/*.key","reason":{"key":"rule.key"}},{"pattern":"**/*.pem","reason":{"key":"rule.pem"}},{"pattern":"**/.htaccess","reason":{"key":"rule.hosting"}},{"pattern":"**/web.config","reason":{"key":"rule.hosting"}}],"exclude":[{"pattern":"bootstrap/cache/*.php","reason":{"key":"rule.config_cache"}},{"pattern":"tests","reason":{"key":"rule.tests"}},{"pattern":"public/hot","reason":{"key":"rule.vite"}},{"pattern":".git","reason":{"key":"rule.git"}},{"pattern":".idea","reason":{"key":"rule.editor"}},{"pattern":".vscode","reason":{"key":"rule.editor"}},{"pattern":"**/node_modules","reason":{"key":"rule.build"}},{"pattern":"**/*.plikret-part","reason":{"key":"rule.part"}},{"pattern":"**/.DS_Store","reason":{"key":"rule.system"}},{"pattern":"**/Thumbs.db","reason":{"key":"rule.system"}}]}}}}');
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
INSERT INTO "settings" VALUES('existing-upload','"newer"');
INSERT INTO "settings" VALUES('updates','"notify"');
CREATE TABLE transfers (
    id TEXT PRIMARY KEY, job TEXT NOT NULL, owner TEXT NOT NULL, state TEXT NOT NULL,
    priority INTEGER NOT NULL, created INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE INDEX transfers_state ON transfers (owner, state);
CREATE INDEX events_time ON events (time);
CREATE INDEX backups_job ON backups (job);
COMMIT;
