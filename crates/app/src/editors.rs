//! Text editors installed on this computer.
//!
//! Files are always passed to a chosen editor as an argument. The programs
//! associated with file types are not used, because for a script this could
//! mean running it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use plikret_core::{Error, Result, msg};

/// Setting with the path of the chosen editor.
pub const EDITOR: &str = "editor";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Editor {
    pub name: String,
    pub program: PathBuf,
}

/// Beginning of the name in the list of installed programs, and the program.
const KNOWN: [(&str, &str); 19] = [
    ("Microsoft Visual Studio Code", "Code.exe"),
    ("VSCodium", "VSCodium.exe"),
    ("Cursor", "Cursor.exe"),
    ("Windsurf", "Windsurf.exe"),
    ("Zed", "Zed.exe"),
    ("PhpStorm", "phpstorm64.exe"),
    ("WebStorm", "webstorm64.exe"),
    ("IntelliJ IDEA", "idea64.exe"),
    ("PyCharm", "pycharm64.exe"),
    ("RustRover", "rustrover64.exe"),
    ("GoLand", "goland64.exe"),
    ("CLion", "clion64.exe"),
    ("Rider", "rider64.exe"),
    ("JetBrains Rider", "rider64.exe"),
    ("RubyMine", "rubymine64.exe"),
    ("Notepad++", "notepad++.exe"),
    ("Sublime Text", "sublime_text.exe"),
    ("Kate", "kate.exe"),
    ("Vim", "gvim.exe"),
];

/// Finds the program of a known editor from its entry in the system.
fn recognize(name: &str, icon: &str, folder: &str) -> Option<Editor> {
    let (_, exe) = KNOWN.iter().find(|(start, _)| {
        name.strip_prefix(start).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric()))
    })?;
    let icon = icon.trim_start_matches('"').split(['"', ',']).next().unwrap_or_default();
    let folder = Path::new(folder.trim_matches('"'));
    let program = [PathBuf::from(icon), folder.join(exe), folder.join("bin").join(exe)]
        .into_iter()
        .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(exe)) && p.is_file())?;
    let name = name.split(" (").next().unwrap_or(name).trim_start_matches("Microsoft ").to_owned();
    Some(Editor { name, program })
}

#[cfg(windows)]
fn find() -> Vec<Editor> {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
    const LISTS: [&str; 2] = [
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    let mut found = Vec::new();
    for (root, list) in [CURRENT_USER, LOCAL_MACHINE].into_iter().flat_map(|root| LISTS.map(|list| (root, list))) {
        let Ok(list) = root.open(list) else { continue };
        let Ok(names) = list.keys() else { continue };
        for key in names.filter_map(|name| list.open(name).ok()) {
            let text = |name: &str| key.get_string(name).unwrap_or_default();
            found.extend(recognize(&text("DisplayName"), &text("DisplayIcon"), &text("InstallLocation")));
        }
    }
    if let Some(windows) = std::env::var_os("SystemRoot") {
        let program = Path::new(&windows).join("System32").join("notepad.exe");
        if program.is_file() {
            found.push(Editor { name: "Notepad".into(), program });
        }
    }
    found
}

#[cfg(not(windows))]
fn find() -> Vec<Editor> {
    Vec::new()
}

/// Editors found when they were needed for the first time.
pub fn installed() -> &'static [Editor] {
    static FOUND: OnceLock<Vec<Editor>> = OnceLock::new();
    FOUND.get_or_init(|| {
        let mut found = find();
        found.sort_by_key(|e| (e.name == "Notepad", e.name.to_lowercase()));
        found.dedup_by(|a, b| a.program == b.program);
        found
    })
}

/// Items of a list with editors, including one chosen from the disk.
pub fn choices(chosen: &str) -> Vec<(String, String)> {
    let mut items: Vec<_> =
        installed().iter().map(|e| (e.program.to_string_lossy().into_owned(), e.name.clone())).collect();
    if !chosen.is_empty() && !items.iter().any(|(program, _)| program == chosen) {
        let name = Path::new(chosen).file_stem().map_or_else(|| chosen.into(), |n| n.to_string_lossy().into_owned());
        items.push((chosen.into(), name));
    }
    items
}

/// Lets the user point at the program of an editor.
pub fn browse() -> Option<String> {
    let dialog = rfd::FileDialog::new();
    let dialog = if cfg!(windows) { dialog.add_filter("EXE", &["exe"]) } else { dialog };
    dialog.pick_file().map(|p| p.to_string_lossy().into_owned())
}

fn start(program: &str, arguments: &[&std::ffi::OsStr]) -> Result<()> {
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().map(drop).map_err(|e| Error::NotFound(msg!("app.editor_failed", path = program, error = e)))
}

pub fn open(program: &str, file: &Path) -> Result<()> {
    start(program, &[file.as_os_str()])
}

/// Option that shows two files side by side; other editors open both files.
fn comparing(program: &str) -> Option<&'static str> {
    let name = Path::new(program).file_stem()?.to_string_lossy().to_lowercase();
    match name.as_str() {
        "code" | "vscodium" | "cursor" | "windsurf" | "zed" => Some("--diff"),
        "gvim" => Some("-d"),
        "phpstorm64" | "webstorm64" | "idea64" | "pycharm64" | "rustrover64" | "goland64" | "clion64" | "rider64"
        | "rubymine64" => Some("diff"),
        _ => None,
    }
}

pub fn compare(program: &str, first: &Path, second: &Path) -> Result<()> {
    let option = comparing(program).map(std::ffi::OsStr::new);
    let arguments: Vec<_> = option.into_iter().chain([first.as_os_str(), second.as_os_str()]).collect();
    start(program, &arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editors_are_recognized_by_name_and_program() {
        let dir = std::env::current_exe().unwrap().parent().unwrap().join("editors-test");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        for file in ["Code.exe", "bin/phpstorm64.exe", "unins000.exe"] {
            std::fs::write(dir.join(file), []).unwrap();
        }
        let text = |file: &str| dir.join(file).to_string_lossy().into_owned();
        let folder = dir.to_string_lossy();
        let code = recognize("Microsoft Visual Studio Code (User)", &text("Code.exe"), "").unwrap();
        assert_eq!((code.name.as_str(), code.program), ("Visual Studio Code", dir.join("Code.exe")));
        // The icon may belong to the uninstaller or have an index.
        assert!(recognize("PhpStorm 2025.2.4", &text("unins000.exe"), &folder).is_some());
        assert!(recognize("Microsoft Visual Studio Code", &format!("\"{}\",0", text("Code.exe")), "").is_some());
        assert!(recognize("Zedge", &text("Code.exe"), &folder).is_none());
        assert!(recognize("Cursor", "", &folder).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
