//! Cooperation with the operating system: starting after sign-in and messages
//! between running copies of the program.
//!
//! Plikret has no Windows service on purpose. A service runs under another
//! account, so it could open the vault only if the vault were weakened. Work
//! in the background is done by the program itself in the user's session.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::store::Store;
use crate::{Error, Result};

/// Setting: the program keeps working after its window is closed.
pub const BACKGROUND: &str = "background";
/// Setting: how updates are handled.
pub const UPDATES: &str = "updates";
/// Argument that starts the program without showing its window.
pub const HIDDEN: &str = "--background";

/// The user decides whether the program may contact the update server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Updates {
    /// Nothing is checked unless the user asks for it.
    #[default]
    Off,
    /// New versions are announced and installed on request.
    Notify,
    /// New versions are downloaded and installed when nothing is running.
    Auto,
}

impl Updates {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Notify, Self::Off];

    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Notify => "notify",
            Self::Auto => "auto",
        }
    }
}

/// Message for the running copy that uses the same data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Show,
    Quit,
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForMultipleObjects,
    };
    use windows::core::{HSTRING, PCWSTR};

    use super::{HIDDEN, Path, Result, Signal};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Plikret";
    /// Entry of the installer in the list of installed programs.
    const INSTALLED: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{B7E3C1D4-5A0F-4C62-9E1B-2F6D8A94C7E5}_is1";

    fn read(key: &str, name: &str) -> Result<Option<String>> {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let mut buffer = vec![0_u16; 2048];
        let mut size = u32::try_from(buffer.len() * 2).unwrap_or(u32::MAX);
        let mut kind = REG_VALUE_TYPE::default();
        // SAFETY: the size describes the buffer and all pointers are live.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                RRF_RT_REG_SZ,
                Some(&mut kind),
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        code.ok().map_err(std::io::Error::from)?;
        buffer.truncate(size as usize / 2);
        Ok(Some(String::from_utf16_lossy(&buffer).trim_end_matches('\0').to_owned()))
    }

    fn write(key: &str, name: &str, value: &str) -> Result<()> {
        let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let size = u32::try_from(text.len() * 2).unwrap_or(u32::MAX);
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        // SAFETY: the size describes the text and all pointers are live.
        let code =
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_SZ.0, Some(text.as_ptr().cast()), size) };
        Ok(code.ok().map_err(std::io::Error::from)?)
    }

    fn command(program: &Path) -> String {
        format!("\"{}\" {HIDDEN}", program.display())
    }

    pub fn starts_with_system(program: &Path) -> Result<bool> {
        Ok(read(RUN, NAME)?.is_some_and(|c| c.eq_ignore_ascii_case(&command(program))))
    }

    pub fn start_with_system(program: &Path, enabled: bool) -> Result<()> {
        if enabled {
            return write(RUN, NAME, &command(program));
        }
        // Another copy of the program keeps its own entry.
        if starts_with_system(program)? {
            // SAFETY: both names are live strings.
            let code = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN), &HSTRING::from(NAME)) };
            code.ok().map_err(std::io::Error::from)?;
        }
        Ok(())
    }

    pub fn note_version(install_dir: &Path, version: &str) -> Result<()> {
        let place = read(INSTALLED, "InstallLocation")?;
        let same = |p: &str| p.trim_end_matches('\\').eq_ignore_ascii_case(&install_dir.display().to_string());
        if place.is_some_and(|p| same(&p)) {
            write(INSTALLED, "DisplayVersion", version)?;
        }
        Ok(())
    }

    fn event_name(data: &Path, signal: Signal) -> HSTRING {
        use sha2::{Digest, Sha256};
        let full = data.canonicalize().unwrap_or_else(|_| data.to_path_buf());
        let id = hex::encode(&Sha256::digest(full.to_string_lossy().to_lowercase())[..12]);
        HSTRING::from(format!(r"Local\Plikret-{id}-{signal:?}"))
    }

    pub fn send(data: &Path, signal: Signal) -> bool {
        // SAFETY: the name is a live string and the handle is closed once.
        unsafe {
            let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &event_name(data, signal)) else { return false };
            let sent = SetEvent(event).is_ok();
            let _ = CloseHandle(event);
            sent
        }
    }

    /// Handles of events, which may be used by any thread.
    struct Events([HANDLE; 2]);
    // SAFETY: event handles are not bound to the thread that created them.
    unsafe impl Send for Events {}

    pub fn listen(data: &Path, notify: impl Fn(Signal) + Send + 'static) -> Result<()> {
        const SIGNALS: [Signal; 2] = [Signal::Show, Signal::Quit];
        let create = |signal| {
            let name = event_name(data, signal);
            // SAFETY: the name is a live string.
            unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())) }
        };
        let [show, quit] = SIGNALS.map(create);
        let events = Events([show.map_err(std::io::Error::from)?, quit.map_err(std::io::Error::from)?]);
        std::thread::Builder::new().name("signals".into()).spawn(move || {
            let events = events;
            loop {
                // SAFETY: the handles stay open until the process ends.
                let woken = unsafe { WaitForMultipleObjects(&events.0, false, INFINITE) };
                match SIGNALS.get(woken.0.wrapping_sub(WAIT_OBJECT_0.0) as usize) {
                    Some(signal) => notify(*signal),
                    None => return,
                }
            }
        })?;
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{Error, Path, Result, Signal};

    pub fn starts_with_system(_: &Path) -> Result<bool> {
        Ok(false)
    }
    pub fn start_with_system(_: &Path, enabled: bool) -> Result<()> {
        if enabled { Err(Error::Unsupported(msg!("system.autostart"))) } else { Ok(()) }
    }
    pub fn note_version(_: &Path, _: &str) -> Result<()> {
        Ok(())
    }
    pub fn send(_: &Path, _: Signal) -> bool {
        false
    }
    pub fn listen(_: &Path, _: impl Fn(Signal) + Send + 'static) -> Result<()> {
        Ok(())
    }
}

/// Whether this copy of the program starts after the user signs in.
pub fn starts_with_system(program: &Path) -> Result<bool> {
    platform::starts_with_system(program)
}

/// Adds or removes the entry that starts the program after signing in.
pub fn start_with_system(program: &Path, enabled: bool) -> Result<()> {
    platform::start_with_system(program, enabled)
}

/// Changes how the program works without a window. Starting after sign-in makes
/// sense only together with work in the background.
pub fn configure(store: &Store, program: &Path, background: Option<bool>, autostart: Option<bool>) -> Result<()> {
    let background = background.or(autostart.filter(|on| *on));
    if background == Some(false) && autostart == Some(true) {
        return Err(Error::invalid(msg!("system.needs_background")));
    }
    if let Some(on) = background {
        store.set_setting(BACKGROUND, &on)?;
    }
    match autostart.or(background.filter(|on| !*on)) {
        Some(on) => start_with_system(program, on),
        None => Ok(()),
    }
}

/// Corrects the version shown in the list of installed programs.
pub fn note_version(install_dir: &Path, version: &str) -> Result<()> {
    platform::note_version(install_dir, version)
}

/// Sends a message to the copy that uses this data directory. Returns `false`
/// when no copy is listening.
pub fn send(data: &Path, signal: Signal) -> bool {
    platform::send(data, signal)
}

/// Receives messages until the process ends.
pub fn listen(data: &Path, notify: impl Fn(Signal) + Send + 'static) -> Result<()> {
    platform::listen(data, notify)
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    #[test]
    fn signals_reach_only_the_copy_with_the_same_data() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert!(!send(a.path(), Signal::Show), "nobody is listening yet");
        let (out, inbox) = channel();
        listen(a.path(), move |s| out.send(s).unwrap()).unwrap();
        assert!(!send(b.path(), Signal::Quit));
        for signal in [Signal::Quit, Signal::Show] {
            assert!(send(a.path(), signal));
            assert_eq!(inbox.recv_timeout(Duration::from_secs(5)).unwrap(), signal);
        }
    }

    #[test]
    fn a_copy_never_removes_the_entry_of_another_one() {
        // Reads only: the entry of the real user must not change in a test.
        let program = Path::new(r"X:\nowhere\plikret-app.exe");
        assert!(!starts_with_system(program).unwrap());
        start_with_system(program, false).unwrap();
    }
}
