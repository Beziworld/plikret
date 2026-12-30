//! Behaviour of the program run as a separate process.
#![allow(dead_code)]

#[path = "../../net/tests/common/ssh.rs"]
mod ssh;

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, Instant};

use plikret_core::store::Store;
use serde_json::{Value, json};
use ssh::{SshServer, temp};
use tempfile::TempDir;

struct Cli {
    dir: TempDir,
}

struct Outcome {
    code: i32,
    out: String,
    err: String,
}

impl Outcome {
    fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|e| panic!("{e}: {} {}", self.out, self.err))
    }
}

impl From<Output> for Outcome {
    fn from(o: Output) -> Self {
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        Self { code: o.status.code().unwrap_or(-1), out: text(o.stdout), err: text(o.stderr) }
    }
}

impl Cli {
    fn new() -> Self {
        Self { dir: temp() }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_plikret"));
        c.args(args).env("PLIKRET_DATA", self.dir.path().join("data")).current_dir(self.dir.path());
        c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    fn run(&self, args: &[&str]) -> Outcome {
        self.command(args).output().unwrap().into()
    }

    fn ok(&self, args: &[&str]) -> Outcome {
        let o = self.run(args);
        assert_eq!(o.code, 0, "{args:?}: {} {}", o.out, o.err);
        o
    }

    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    fn add(&self, name: &str, server: &SshServer, more: &[&str]) {
        let p = server.profile();
        let (port, key) = (p.port.to_string(), server.dir.path().join("user"));
        let mut args = vec!["sites", "add", name, "--host", "127.0.0.1", "--port", &port, "--user", &p.user];
        args.extend(["--key", key.to_str().unwrap(), "--root", &p.remote_root]);
        args.extend(more);
        self.ok(&args);
    }

    /// Trusts the server after comparing the fingerprint, as a script would.
    fn trust(&self, name: &str, server: &SshServer) {
        let listing = Command::new(ssh::git("bin/ssh-keygen.exe"))
            .args(["-l", "-f", &ssh::unix(&server.dir.path().join("host.pub"))])
            .output()
            .unwrap();
        let text = String::from_utf8(listing.stdout).unwrap();
        self.ok(&["trust", "add", name, "--fingerprint", text.split(' ').nth(1).unwrap()]);
    }
}

fn on_server(server: &SshServer, name: &str) -> PathBuf {
    server.dir.path().join("root").join(name)
}

#[test]
fn language_is_polish_until_changed() {
    let cli = Cli::new();
    assert!(cli.ok(&["--help"]).out.contains("Profile serwerów"));
    assert!(cli.ok(&["--lang", "en", "--help"]).out.contains("Server profiles"));
    cli.ok(&["config", "language", "en"]);
    assert!(cli.ok(&["sites", "add", "--help"]).out.contains("Add a profile"));
    let wrong = cli.run(&["unknown"]);
    assert_eq!((wrong.code, wrong.err.contains("Unknown command")), (2, true), "{}", wrong.err);
    assert_eq!(cli.run(&["put", "a"]).code, 2);
    let json = cli.run(&["--json", "ls", "missing:/"]);
    assert_ne!(json.code, 0);
    assert_eq!(json.json()["code"], json.code);
}

#[test]
fn unknown_and_changed_servers_are_refused() {
    let (cli, mut server) = (Cli::new(), SshServer::start());
    cli.add("test", &server, &[]);
    let first = cli.run(&["ls", "test:"]);
    assert_eq!(first.code, 3, "{}", first.err);
    assert!(cli.ok(&["--json", "trust"]).json().as_array().unwrap().is_empty());

    assert_eq!(cli.run(&["trust", "add", "test"]).code, 5);
    assert_ne!(cli.run(&["trust", "add", "test", "--fingerprint", "SHA256:other"]).code, 0);
    cli.trust("test", &server);
    cli.ok(&["ls", "test:"]);

    server.restart_with_new_key();
    assert_eq!(cli.run(&["ls", "test:"]).code, 3);
}

#[test]
fn transfers_respect_existing_files_and_protection() {
    let (cli, server) = (Cli::new(), SshServer::start());
    cli.add("test", &server, &["--env", "test"]);
    cli.trust("test", &server);
    cli.file("strona/index.html", b"nowa");
    cli.file("strona/css/a.css", b"a{}");

    let sent = cli.ok(&["--json", "put", "strona", "test:", "--verify"]).json();
    assert_eq!(
        sent["items"].as_array().unwrap().iter().filter(|i| i["state"] == "done").count(),
        sent["items"].as_array().unwrap().len()
    );
    assert_eq!(std::fs::read(on_server(&server, "strona/css/a.css")).unwrap(), b"a{}");

    std::fs::write(on_server(&server, "strona/index.html"), b"zmieniona na serwerze").unwrap();
    let refused = cli.run(&["put", "strona", "test:"]);
    assert_eq!(refused.code, 4, "{} {}", refused.out, refused.err);
    assert_eq!(std::fs::read(on_server(&server, "strona/index.html")).unwrap(), b"zmieniona na serwerze");
    cli.ok(&["put", "strona", "test:", "--skip-existing"]);
    assert_eq!(std::fs::read(on_server(&server, "strona/index.html")).unwrap(), b"zmieniona na serwerze");
    cli.ok(&["put", "strona", "test:", "--replace"]);
    assert_eq!(std::fs::read(on_server(&server, "strona/index.html")).unwrap(), b"nowa");

    std::fs::write(on_server(&server, "strona/index.html"), b"zmieniona na serwerze").unwrap();
    cli.ok(&["put", "strona/index.html", "test:strona", "--existing", "rename"]);
    assert_eq!(std::fs::read(on_server(&server, "strona/index.html")).unwrap(), b"zmieniona na serwerze");
    assert_eq!(std::fs::read(on_server(&server, "strona/index (1).html")).unwrap(), b"nowa");
    std::fs::remove_file(on_server(&server, "strona/index (1).html")).unwrap();
    // The stored choice works without options, and an option goes before it.
    cli.ok(&["config", "set", "--existing-upload", "size"]);
    assert_eq!(cli.run(&["put", "strona/index.html", "test:strona", "--existing", "ask"]).code, 5);
    cli.ok(&["put", "strona/index.html", "test:strona"]);
    assert_eq!(std::fs::read(on_server(&server, "strona/index.html")).unwrap(), b"nowa");

    std::fs::create_dir(cli.dir.path().join("pobrane")).unwrap();
    cli.ok(&["get", "test:strona", "pobrane"]);
    assert_eq!(std::fs::read(cli.dir.path().join("pobrane/strona/css/a.css")).unwrap(), b"a{}");
    assert_eq!(cli.run(&["get", "strona", "pobrane"]).code, 2);
    cli.ok(&["diff", "strona/index.html", "test:strona/index.html"]);

    // Production needs a person even for new files, and a script cannot
    // remove that protection.
    cli.add("produkcja", &server, &["--env", "prod"]);
    cli.file("nowy.txt", b"x");
    assert_eq!(cli.run(&["put", "nowy.txt", "produkcja:", "--replace"]).code, 5);
    assert_eq!(cli.run(&["put", "strona/index.html", "produkcja:strona", "--existing", "replace"]).code, 0);
    std::fs::write(on_server(&server, "strona/index.html"), b"wersja produkcyjna").unwrap();
    assert_eq!(cli.run(&["put", "strona/index.html", "produkcja:strona", "--existing", "replace"]).code, 5);
    assert_eq!(std::fs::read(on_server(&server, "strona/index.html")).unwrap(), b"wersja produkcyjna");
    assert_eq!(cli.run(&["sites", "edit", "produkcja", "--env", "dev"]).code, 5);
    let waiting = cli.ok(&["--json", "consent"]).json();
    let id = waiting.as_array().unwrap().iter().find(|w| w.to_string().contains("produkcja")).unwrap()["plan"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(cli.run(&["consent", "approve", &id]).code, 5);
    assert_eq!(cli.run(&["apply", "--id", &id, "--replace"]).code, 5);

    cli.ok(&["sites", "edit", "test", "--read-only", "true"]);
    assert_ne!(cli.run(&["put", "nowy.txt", "test:"]).code, 0);
    assert!(!on_server(&server, "nowy.txt").exists());
}

#[test]
fn project_plan_is_executed_reported_and_restored() {
    let (cli, server) = (Cli::new(), SshServer::start());
    cli.add("test", &server, &["--env", "test"]);
    cli.trust("test", &server);
    cli.file("sklep/index.php", b"<?php // 2");
    cli.file("sklep/.env", b"SECRET=1");
    std::fs::create_dir(on_server(&server, "www")).unwrap();
    std::fs::write(on_server(&server, "www/index.php"), b"<?php // stara wersja").unwrap();
    let root = format!("{}/www", server.root());
    cli.ok(&["projects", "add", "sklep", "sklep"]);
    cli.ok(&["projects", "target", "sklep", "test", "test", &root]);
    cli.ok(&["projects", "rule", "sklep", "test", "protect", "/.env"]);

    let of = ["--project", "sklep", "--target", "test"];
    cli.ok(&[&["plan"], &of[..], &["--out", "plan.json"]].concat());
    let shown = cli.ok(&["show", "--plan", "plan.json"]);
    assert!(shown.out.contains("index.php"), "{}", shown.out);

    let text = std::fs::read_to_string(cli.dir.path().join("plan.json")).unwrap();
    std::fs::write(cli.dir.path().join("altered.json"), text.replace("index.php", "other.php")).unwrap();
    assert_eq!(cli.run(&["apply", "--plan", "altered.json", "--replace"]).code, 4);

    let unresolved = cli.run(&["apply", "--plan", "plan.json"]);
    assert!([4, 5].contains(&unresolved.code), "{}", unresolved.err);
    assert_eq!(std::fs::read(on_server(&server, "www/index.php")).unwrap(), b"<?php // stara wersja");
    let done = cli.run(&["apply", "--plan", "plan.json", "--replace"]);
    assert_eq!(done.code, 0, "{} {}", done.out, done.err);
    assert_eq!(std::fs::read(on_server(&server, "www/index.php")).unwrap(), b"<?php // 2");
    assert!(!on_server(&server, "www/.env").exists());
    assert_ne!(cli.run(&["apply", "--plan", "plan.json", "--replace"]).code, 0);

    let report = cli.ok(&[&["report"], &of[..], &["--last", "--json"]].concat()).json();
    let id = report["id"].as_str().unwrap();
    assert_eq!(cli.run(&["restore", id]).code, 5);
    cli.ok(&["restore", id, "--replace"]);
    assert_eq!(std::fs::read(on_server(&server, "www/index.php")).unwrap(), b"<?php // stara wersja");
    assert!(cli.ok(&["history"]).out.contains("index.php"));
}

#[test]
fn interrupted_transfer_continues() {
    let (cli, server) = (Cli::new(), SshServer::start());
    cli.add("test", &server, &["--limit", "2048"]);
    cli.trust("test", &server);
    let data: Vec<u8> = (0..12_000_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    cli.file("duzy.bin", &data);

    let mut child = cli.command(&["put", "duzy.bin", "test:"]).spawn().unwrap();
    let part = || {
        let found = std::fs::read_dir(server.dir.path().join("root")).unwrap().next()?;
        Some(found.unwrap().metadata().unwrap().len())
    };
    let started = Instant::now();
    while part().is_none_or(|size| size < 3_000_000) {
        assert!(started.elapsed() < Duration::from_secs(30) && child.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!on_server(&server, "duzy.bin").exists());
    let jobs = cli.ok(&["--json", "jobs"]).json();
    assert_eq!(jobs.as_array().unwrap().len(), 1, "{jobs}");

    // Starting again would shorten the partial file or create another one.
    let mut child = cli.command(&["put", "duzy.bin", "test:", "--verify"]).spawn().unwrap();
    let (mut smallest, mut samples) = (u64::MAX, 0);
    let status = loop {
        let root = std::fs::read_dir(server.dir.path().join("root")).unwrap();
        let sizes: Vec<_> = root.filter_map(|e| e.ok()?.metadata().ok()).map(|m| m.len()).collect();
        // Publishing gives the complete file its name before the part disappears.
        assert!(sizes.len() <= 1 || sizes.iter().all(|s| *s == data.len() as u64), "{sizes:?}");
        if let Some(size) = sizes.first() {
            (smallest, samples) = (smallest.min(*size), samples + 1);
        }
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    assert!(samples > 20 && smallest >= 2_000_000, "{samples} {smallest}");
    assert!(std::fs::read(on_server(&server, "duzy.bin")).unwrap() == data);
    assert_eq!(std::fs::read_dir(server.dir.path().join("root")).unwrap().count(), 1);
    assert!(cli.ok(&["--json", "jobs"]).json().as_array().unwrap().is_empty());
}

#[test]
fn profiles_travel_to_filezilla_and_back() {
    let (cli, other) = (Cli::new(), Cli::new());
    cli.ok(&["sites", "add", "sklep", "--host", "example.test", "--user", "jan", "--folder", "Klienci"]);
    cli.ok(&["sites", "edit", "sklep", "--protocol", "ftp", "--ftp-mode", "active", "--bypass-proxy", "true"]);
    assert_eq!(cli.run(&["export", "filezilla", "z-haslami.xml", "--passwords"]).code, 5);
    cli.ok(&["export", "filezilla", "sites.xml"]);
    assert_eq!(cli.run(&["export", "filezilla", "sites.xml"]).code, 4);
    let file = cli.dir.path().join("sites.xml");
    let file = file.to_str().unwrap();
    other.ok(&["import", file, "--dry-run"]);
    assert!(other.ok(&["--json", "sites"]).json().as_array().unwrap().is_empty());
    other.ok(&["import", file]);
    other.ok(&["import", file]);
    let sites = other.ok(&["--json", "sites"]).json();
    assert_eq!((sites.as_array().unwrap().len(), sites[0]["folder"].as_str()), (1, Some("Klienci")));
    assert_eq!((sites[0]["ftp_mode"].as_str(), sites[0]["bypass_proxy"].as_bool()), (Some("active"), Some(true)));
}

#[test]
fn connection_settings_are_checked_and_shown() {
    let cli = Cli::new();
    assert_eq!(cli.run(&["config", "proxy", "socks5"]).code, 2);
    cli.ok(&["config", "proxy", "socks5", "--host", "brama.test"]);
    cli.ok(&["config", "ftp-proxy", "custom", "--host", "ftp.test", "--command", "USER %u@%h", "--command", "PASS %p"]);
    cli.ok(&["config", "set", "--ftp-active", "true", "--transfer-type", "auto"]);
    let shown = cli.ok(&["--json", "config"]).json();
    assert_eq!((shown["proxy"]["kind"].as_str(), shown["proxy"]["port"].as_u64()), (Some("socks5"), Some(1080)));
    assert_eq!(shown["ftpProxy"]["commands"], "USER %u@%h\nPASS %p");
    assert_eq!((shown["ftpActive"].as_bool(), shown["transferType"].as_str()), (Some(true), Some("auto")));
    cli.ok(&["config", "proxy", "none"]);
    assert_eq!(cli.ok(&["--json", "config"]).json()["proxy"]["kind"], "none");
}

/// Agent connected through the standard streams.
struct Agent {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    last: u64,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Agent {
    fn start(cli: &Cli) -> Self {
        let work = cli.dir.path().join("praca");
        std::fs::create_dir_all(&work).unwrap();
        let mut child =
            cli.command(&["mcp"]).current_dir(work).stdin(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let (input, output) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut agent = Self { child, input, output, last: 0 };
        let info = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}});
        let hello = agent.request("initialize", &info);
        assert_eq!(hello["result"]["serverInfo"]["name"], "plikret", "{hello}");
        agent.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        agent
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.last += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": self.last, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.output.read_line(&mut line).unwrap() > 0, "server ended");
            let value: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
            if value["id"] == self.last {
                return value;
            }
        }
    }

    /// Calls a tool; an error is returned as its exit code.
    fn call(&mut self, tool: &str, arguments: &Value) -> Result<Value, i64> {
        let answer = self.request("tools/call", &json!({"name": tool, "arguments": arguments}));
        let result = &answer["result"];
        let value = result["structuredContent"].clone();
        if result["isError"] == true { Err(value["code"].as_i64().unwrap()) } else { Ok(value) }
    }
}

#[test]
fn agent_works_only_within_granted_access() {
    let (cli, server) = (Cli::new(), SshServer::start());
    cli.add("sklep", &server, &["--env", "test"]);
    cli.add("ukryty", &server, &[]);
    cli.trust("sklep", &server);
    std::fs::create_dir(on_server(&server, "www")).unwrap();
    std::fs::write(on_server(&server, "www/index.php"), b"<?php\necho 1;\n").unwrap();
    std::fs::write(on_server(&server, "www/.env"), b"DB_PASSWORD=sekret").unwrap();
    let outside = server.root().replace("/root", "/user");

    // Access is granted by a person; a script cannot do it.
    assert_eq!(cli.run(&["sites", "agent", "sklep", "read"]).code, 5);
    let store = Store::open(&database(&cli)).unwrap();
    let id = store.find_profile("sklep").unwrap().id;
    let grant = |access: &str| store.set_setting("agent-access", &json!({id.to_string(): access})).unwrap();

    let mut agent = Agent::start(&cli);
    let tools = agent.request("tools/list", &json!({}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 11);
    assert_eq!(agent.call("list_sites", &json!({})).unwrap()["sites"], json!([]));
    assert_eq!(agent.call("list_directory", &json!({"site": "sklep"})), Err(5));

    grant("read");
    let sites = agent.call("list_sites", &json!({})).unwrap();
    assert_eq!((sites["sites"].as_array().unwrap().len(), sites.to_string().contains("ukryty")), (1, false));
    let list = agent.call("list_directory", &json!({"site": "sklep", "path": "www"})).unwrap();
    assert_eq!(list["total"], 2);
    let text = agent.call("read_file", &json!({"site": "sklep", "path": "www/index.php", "offset": 1})).unwrap();
    assert_eq!((text["text"].as_str(), text["totalLines"].as_u64()), (Some("echo 1;\n"), Some(2)));
    assert!(agent.call("read_file", &json!({"site": "sklep", "path": "www/.env"})).is_err());
    assert!(agent.call("read_file", &json!({"site": "sklep", "path": outside})).is_err());
    assert!(agent.call("list_directory", &json!({"site": "sklep", "path": "../"})).is_err());
    assert_eq!(agent.call("list_directory", &json!({"site": "ukryty"})), Err(5));
    let found = agent.call("find_files", &json!({"site": "sklep", "name": "*.php"})).unwrap();
    assert_eq!((found["found"].as_array().unwrap().len(), found["complete"].as_bool()), (1, Some(true)));

    let got = agent.call("download", &json!({"site": "sklep", "path": "www", "directory": "."})).unwrap();
    assert_eq!(got["state"], "done", "{got}");
    assert!(got["withheld"].to_string().contains(".env"));
    let work = cli.dir.path().join("praca");
    assert!(work.join("www/index.php").exists() && !work.join("www/.env").exists());
    assert!(agent.call("download", &json!({"site": "sklep", "path": "www", "directory": ".."})).is_err());

    std::fs::write(work.join("nowy.txt"), b"od agenta").unwrap();
    cli.file("poza.txt", b"x");
    let upload = |file: &str| json!({"sources": [file], "target_site": "sklep", "target_directory": "www"});
    assert_eq!(agent.call("prepare_transfer", &upload("nowy.txt")), Err(5));
    grant("plan");
    assert!(agent.call("prepare_transfer", &upload("../poza.txt")).is_err());
    let plan = agent.call("prepare_transfer", &upload("nowy.txt")).unwrap();
    let plan = json!({"plan": plan["plan"]});
    assert_eq!(agent.call("execute_plan", &plan), Err(5));
    assert!(!on_server(&server, "www/nowy.txt").exists());
    // The command available to a script does not replace the person.
    let number = plan["plan"].as_str().unwrap();
    assert_eq!(cli.run(&["consent", "approve", number]).code, 5);
    assert_eq!(cli.run(&["apply", "--id", number, "--replace"]).code, 5);

    let stored = store.plan(number.parse().unwrap()).unwrap();
    store.decide_plan(stored.plan.plan_id, &stored.digest, true).unwrap();
    assert_eq!(agent.call("plan_status", &plan).unwrap()["state"], "approved");
    let done = agent.call("execute_plan", &plan).unwrap();
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(std::fs::read(on_server(&server, "www/nowy.txt")).unwrap(), b"od agenta");
    std::fs::remove_file(on_server(&server, "www/nowy.txt")).unwrap();
    assert_eq!(agent.call("execute_plan", &plan).unwrap()["state"], "done");
    assert!(!on_server(&server, "www/nowy.txt").exists());

    let restore = agent.call("prepare_restore", &json!({"deployment": done["deployment"]})).unwrap();
    assert_eq!(restore["plan"], Value::Null, "{restore}");
    grant("none");
    assert_eq!(agent.call("list_directory", &json!({"site": "sklep"})), Err(5));
}

fn database(cli: &Cli) -> PathBuf {
    let data = plikret_core::location::DataDir::open(cli.dir.path().join("data")).unwrap();
    data.database()
}
