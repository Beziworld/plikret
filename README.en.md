<div align="center">

<img src="crates/app/assets/logo.png" width="112" alt="">

# Plikret

**SFTP, FTPS, FTP, WebDAV and S3 client for Windows**

Shows a plan before it changes files on a server and keeps a copy of what it replaces.<br>
Works locally, with no account, telemetry or paid edition.

[![Checks](https://github.com/Beziworld/plikret/actions/workflows/checks.yml/badge.svg)](https://github.com/Beziworld/plikret/actions/workflows/checks.yml)
[![MIT licence](https://img.shields.io/badge/licence-MIT-0e8a6d)](LICENSE)

[Download](https://github.com/Beziworld/plikret/releases/latest) · [First steps](#first-steps) · [Security](#security) · [Polski](README.md)

</div>

![Two panels: a local folder and a test server after comparison, with finished transfers below](docs/window-dark.png)

The program starts in Polish. English is available in the settings, in the installer and with `plikret --lang en`.

## What it does

| | |
|---|---|
| **Connections** | SFTP, FTPS (explicit and implicit), FTP, WebDAV, S3 and compatible storage. Sign in with a password, a key, an SSH agent or a one-time code, also through an SSH jump host. |
| **Tabs** | Every server has its own tab, and the connection stays open when you switch. |
| **Transfers** | Several files at once, resuming, a speed limit, size or checksum verification. |
| **Existing files** | Ask, or a fixed rule: replace, replace older or differently sized files, resume, save under a new name, skip. |
| **Network** | HTTP, SOCKS 4 and SOCKS 5 proxies, FTP proxies, active and passive mode, automatic, ASCII and binary transfers. |
| **Between servers** | Copy from one server to another, panel to panel, without saving the files on your disk. |
| **Editing** | `F4` opens a file in your editor. After you save, Plikret sends the changes back and warns if someone changed the file on the server in the meantime. |
| **SSH terminal** | ``Ctrl+` `` opens a shell in the current folder of an SFTP server, without signing in again. |
| **Compare and synchronise** | Update, mirror or both ways, with conflict detection. |
| **Projects** | A local folder with TEST and PROD targets and rules about what must not be touched. Ready rules for Laravel, WordPress and PrestaShop. |
| **Moving profiles** | Import and export: FileZilla, WinSCP, OpenSSH, Cyberduck. |
| **Automation** | The `plikret` command with JSON output, and an MCP server for Claude Code and similar tools. |

<details>
<summary>Light theme</summary>

![The same window in the light theme](docs/window-light.png)

</details>

## A plan before every change

Uploading, deleting, deploying and returning a file from an editor all take the same path:

1. Plikret compares both sides and shows what will be created, replaced and deleted.
2. Just before writing, it checks that the file on the server is still the one from the plan. If not, it stops at a conflict.
3. It keeps a copy of replaced and deleted files. You can restore them from the history.

A server marked as PROD also requires you to retype the profile name. A read-only profile refuses every write and does not open a terminal.

## Installation

Windows 10 or 11 (64-bit) is required. The files are on the [releases](https://github.com/Beziworld/plikret/releases/latest) page:

- **`Plikret-x.y.z-setup.exe`**: the installer. It asks about the program and data folders, background work and updates. By default it chooses `Program Files\Plikret` on the first drive other than the system one.
- **`Plikret-x.y.z-windows-x86_64.zip`**: the portable version. Unpack it in a folder you can write to.

The files have no Authenticode certificate, so SmartScreen may show a warning on the first start.

<details>
<summary>Silent installation</summary>

```
Plikret-x.y.z-setup.exe /VERYSILENT /DATADIR="D:\Data" /MODE=background /UPDATES=auto
```

| Parameter | Values | Default |
|---|---|---|
| `/DIR` | program folder | `Program Files\Plikret` |
| `/DATADIR` | data folder | `data` in the program folder |
| `/MODE` | `window`: runs while the window is open<br>`background`: keeps running after the window is closed<br>`autostart`: runs from sign-in | `window` |
| `/UPDATES` | `auto`, `notify`, `off` | `auto` |

Windows asks for administrator consent only when the folder is protected and does not exist yet. Installing again keeps settings and data. A silent uninstall leaves the data in place.

</details>

## First steps

1. **Add a server** with "New connection", or import your sites from FileZilla.
2. **Check the key fingerprint** on the first connection and accept it. The files appear right away.
3. **Drag files** between the panels, or select them and use the upload and download buttons.

| Key | Action |
|---|---|
| `Ctrl+P` | search connections and commands |
| `Ctrl+→`, `Ctrl+←` | copy the selection to the right or left panel |
| `F4` | edit a file |
| `F8`, `F9` | synchronise, compare |
| ``Ctrl+` `` | SSH terminal, and back to files from the terminal |
| `Ctrl+Tab`, `Ctrl+W` | next tab, close tab |

The Help menu has the full list.

### Connections and copying

The settings cover existing files, the FTP transfer type, the connection mode and proxies. The FTP mode and skipping the proxy can also be chosen per profile.

- A rule other than "Ask" works without another question. PROD servers always require confirmation.
- The default transfer type is binary, so files arrive unchanged. In ASCII mode line endings may change and the checksum cannot be verified.
- Active mode requires the server to be able to connect to your computer. Through a proxy the mode is always passive.
- An FTP proxy works only without encryption. For FTPS use an HTTP or SOCKS proxy.
- WebDAV and S3 do not pass a user name to a SOCKS 4 proxy.

## Security

- **Passwords** are kept in a vault encrypted with XChaCha20-Poly1305. It is opened by your Windows account (DPAPI), a master password (Argon2id) or both. You can also save no passwords and type them for each connection.
- **The identity of the server** is always checked. An unknown SSH key and a certificate that Windows does not trust need your decision. A changed key blocks the connection.
- **Unencrypted FTP** is not allowed for PROD servers.
- **Exports** leave passwords out until you select them.
- **Updates** carry an Ed25519 signature and a SHA-256 checksum. If a new version does not start, the previous one returns.

### Where the data is

Profiles, the vault, the journal and backups are in one folder, by default `data` next to the program. You can move it in the settings. Plikret writes nothing to AppData. The registry holds only the installer entry and, if you want them, starting with Windows and the PATH variable.

The vault is tied to your Windows account. Set a master password before you move it to another computer.

## Memory

Plikret draws its window itself, without a browser engine or OpenGL. Measured on one Windows 11 computer, an empty window without connections:

| | Private memory in RAM | Committed memory | Working set |
|---|---:|---:|---:|
| Plikret 0.1 | 6.7 MB | 8.4 MB | 26.4 MB |
| FileZilla 3.72.1 | 11.6 MB | 16.9 MB | 50.7 MB |

Usage grows with open connections and the size of folders. Those states have not been compared yet.

## Command line

```
plikret sites add shop --protocol sftp --host example.com --user deploy --auth key --key C:\keys\id_ed25519 --env test
plikret put dist\ shop:/var/www/shop --dry-run
plikret copy old:/var/www/files new:/var/www/files --verify
plikret put report.csv shop:/var/www/data --existing newer
plikret config proxy socks5 --host proxy.example.com --port 1080
plikret plan --project Shop --target test --out plan.json
plikret apply --plan plan.json
```

`--json` returns results for scripts and `--non-interactive` turns questions off. Missing consent then ends with code 5, a conflict with code 4. Every command has `--help`.

## Claude Code and other agents

```
claude mcp add plikret -- "D:\Program Files\Plikret\plikret.exe" mcp
```

An agent sees only the profiles you give it access to, and gets neither passwords nor the SSH terminal. It prepares file changes as a plan. A person approves them in the program window or with `plikret consent`.

An agent with access to an interactive terminal on your computer could type that consent itself, so do not leave it there unattended.

## Background work and updates

Plikret can keep running after its window is closed, with an icon next to the clock. It does not install a Windows service: a service runs on another account and could open the vault only if its protection were weakened.

In `auto` mode a new version is installed when the window is closed, nothing is being transferred and no terminal session is open.

```
plikret config set --background true --autostart true --updates auto
plikret update --install
```

## Project status

Version 0.1. Automated tests run against local SFTP, FTP, FTPS, WebDAV and S3 servers. Compatibility with particular hosting providers is still being confirmed, so reports are very helpful.

Report bugs and ideas in [Issues](https://github.com/Beziworld/plikret/issues). Include the protocol and the server software, and remove addresses, user names and passwords. Building from source and the rules for changes are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Author and support

Plikret is made by **Kamil Ćwiertnia** at Beziworld. If it saves you time, you can [make a donation](https://suppi.pl/kamilcwiertnia). It is voluntary and unlocks nothing, because every feature is already available.

## Licence

[MIT](LICENSE). Licences of the libraries used are in `THIRD-PARTY.txt` in every release.
