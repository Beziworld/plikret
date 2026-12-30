//! Runs the window against local servers with generated data and saves
//! pictures of its views.
//!
//! `PLIKRET_APP` is the program built with the feature `screenshots` and
//! `PLIKRET_PICTURES` an existing directory for the pictures. For the
//! documentation, `PLIKRET_DOCS_LOCAL` and `PLIKRET_DOCS_REMOTE` are empty
//! directories with neutral paths and `PLIKRET_DOCS_PATH` is the second one as
//! seen by the SSH server.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{FtpServer, SshServer, content, temp};
use plikret_core::location::DataDir;
use plikret_core::model::{Environment, Profile, Project, Protocol, Target};
use plikret_core::store::Store;
use plikret_core::templates::Template;
use plikret_core::vault::Vault;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "opens a window"]
async fn pictures() {
    let (program, out) = (std::env::var_os("PLIKRET_APP").unwrap(), std::env::var_os("PLIKRET_PICTURES").unwrap());
    let (ssh, ftp, dir) = (SshServer::start(), FtpServer::start().await, temp());
    // Directories with names that say nothing about this computer.
    let site = dir.path().join("Projects/clients/acme/web/shop");
    let server = format!("{}/srv/www/acme/shop/public_html", ssh.root());
    let remote = ssh.dir.path().join("root/srv/www/acme/shop/public_html");
    for root in [&site, &remote, &ftp.dir.path().join("root")] {
        for name in ["app/Http", "config", "public/css", "storage"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        for (name, size) in [("artisan", 1_686), ("composer.json", 2_410), ("public/css/app.css", 48_000)] {
            std::fs::write(root.join(name), content(size)).unwrap();
        }
    }
    for (name, size) in [("README.md", 3_200), ("package.json", 910), ("archive.zip", 3_000_000)] {
        std::fs::write(site.join(name), content(size)).unwrap();
    }
    // Large directories for the measurement of memory.
    let count: usize = std::env::var("PLIKRET_ENTRIES").map_or(0, |n| n.parse().unwrap());
    std::thread::scope(|scope| {
        for root in [site.clone(), remote.clone()] {
            for part in 0..8 {
                let root = root.clone();
                scope.spawn(move || {
                    for i in (part..count).step_by(8) {
                        std::fs::write(root.join(format!("image-{i:06}-product-gallery.webp")), []).unwrap();
                    }
                });
            }
        }
    });
    let text = "{\n    \"name\": \"acme/shop\",\n    \"type\": \"project\"\n}\n";
    std::fs::write(site.join("composer.json"), text).unwrap();
    std::fs::write(remote.join("composer.json"), text.replace("shop", "store")).unwrap();

    let docs = ["LOCAL", "REMOTE", "PATH"].map(|n| std::env::var(format!("PLIKRET_DOCS_{n}")).ok());
    let (site, server) = match docs {
        [Some(local), Some(remote), Some(path)] => {
            documentation(Path::new(&local), Path::new(&remote));
            (PathBuf::from(local), path)
        }
        _ => (site, server),
    };

    let data = DataDir::open(dir.path().join("data")).unwrap();
    let store = Store::open(&data.database()).unwrap();
    let mut first = ssh.profile();
    (first.name, first.folder, first.environment) = ("Shop".into(), "Acme".into(), Environment::Test);
    first.remote_root = server.clone();
    let mut second = ftp.profile();
    (second.name, second.folder, second.environment) = ("Shop live".into(), "Acme".into(), Environment::Prod);
    let third = Profile::new("Files", Protocol::WebDav, "files.example.com");
    Vault::open(&data.vault()).unwrap().put(&second.secret_id(), "tajne").unwrap();
    let rules = Template::by_id("laravel").unwrap().rules();
    let target =
        |p: &Profile, root: String| Target { profile: p.id, root, rules: rules.clone(), steps: Default::default() };
    let targets =
        BTreeMap::from([("test".to_owned(), target(&first, server)), ("live".to_owned(), target(&second, "/".into()))]);
    for p in [first, second, third] {
        store.save_profile(&p).unwrap();
    }
    let project = Project {
        id: Uuid::new_v4(),
        name: "Shop".into(),
        local_root: site.to_string_lossy().into_owned(),
        template: Some("laravel".into()),
        targets,
    };
    store.save_project(&project).unwrap();
    drop(store);

    let report = data.root().join("controls.txt");
    let mut child = Command::new(program)
        .arg("--screenshots")
        .arg(PathBuf::from(out))
        .env("PLIKRET_DATA", data.root())
        .env("PLIKRET_DEMO", &site)
        .stdout(std::fs::File::create(&report).unwrap())
        .spawn()
        .unwrap();
    let mut memory = 0;
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(180);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        memory = memory.max(working_set(child.id()));
        if std::time::Instant::now() > limit {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the window did not close");
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert!(status.success());
    let report = std::fs::read_to_string(report).unwrap();
    assert!(!report.contains("nameless"), "controls without a name for screen readers:\n{report}");
    println!("entries: {count}, highest working set: {} MiB", memory / 1024 / 1024);
}

/// Creates two versions of a small Laravel project.
fn documentation(local: &Path, remote: &Path) {
    const HOUR: u64 = 3600;
    let now = std::time::SystemTime::now();
    let put = |root: &Path, name: &str, size: usize, hours: u64| {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, content(size)).unwrap();
        let file = std::fs::File::options().write(true).open(file).unwrap();
        file.set_modified(now - std::time::Duration::from_secs(hours * HOUR)).unwrap();
    };
    for (name, size) in [
        ("app/Http/Kernel.php", 2_900),
        ("config/app.php", 4_600),
        ("public/css/app.css", 48_300),
        ("resources/views/home.blade.php", 6_100),
        ("routes/web.php", 1_250),
        ("artisan", 1_686),
        ("vite.config.js", 640),
    ] {
        put(local, name, size, 170);
        put(remote, name, size, 170);
    }
    for (name, size, hours) in [
        ("composer.json", 2_612, 2),
        ("composer.lock", 301_480, 2),
        ("package.json", 948, 5),
        ("README.md", 3_204, 26),
        ("app/Http/Controllers/CartController.php", 5_340, 3),
        ("public/images/banner.webp", 1_864_000, 4),
    ] {
        put(local, name, size, hours);
    }
    for (name, size, hours) in [
        ("composer.json", 2_410, 170),
        ("composer.lock", 296_114, 170),
        ("package.json", 910, 170),
        ("maintenance.html", 1_120, 400),
    ] {
        put(remote, name, size, hours);
    }
}

/// Memory of a process in bytes, or 0 when it has just ended.
fn working_set(id: u32) -> u64 {
    let query = format!("(Get-Process -Id {id} -ErrorAction SilentlyContinue).WorkingSet64");
    let output = Command::new("powershell").args(["-NoProfile", "-Command", &query]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).trim().parse().unwrap_or(0)
}
