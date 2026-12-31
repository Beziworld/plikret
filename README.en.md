<div align="center">

<img src="crates/app/assets/logo.png" width="96" alt="">

# Plikret

**An SFTP, FTP, WebDAV and S3 client for Windows that shows a plan before it replaces or deletes files on a server.**

[![Checks](https://github.com/Beziworld/plikret/actions/workflows/checks.yml/badge.svg)](https://github.com/Beziworld/plikret/actions/workflows/checks.yml)
[![MIT licence](https://img.shields.io/badge/licence-MIT-0e8a6d)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20and%2011-3b6ea8)

[Download](https://github.com/Beziworld/plikret/releases/latest) &nbsp;·&nbsp; [Guide](docs/en/guide.md) &nbsp;·&nbsp; [Automation](docs/en/automation.md) &nbsp;·&nbsp; [Polski](README.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/window-light.en.png">
  <img src="docs/images/window-dark.en.png" alt="The Plikret window after comparing a local folder with a test server. Five uploaded files are listed below the panels.">
</picture>

</div>

Use Plikret to transfer, compare, edit and deploy files on servers. It is free and open source, with one edition that has all the features. It needs no account, sends no telemetry and keeps profiles and passwords in its own folder.

## Plan, consent, backup

<img src="docs/images/plan.en.png" alt="A plan for uploading five files to a TEST server: three new and two replaced, with a choice of action for each replaced file.">

Plikret compares both sides before it uploads, deploys or deletes. When something would be replaced or deleted, it lists all the changes and waits for your consent. New files alone are sent right away, unless the server is marked as PROD.

- Just before writing, it checks whether someone has changed the file on the server in the meantime. If so, it stops and reports a conflict.
- It keeps a copy of replaced and deleted files, and you can restore them from the history.
- On a server marked as PROD, it asks you to retype the profile name.

## Features

| Area | What you get |
|:--|:--|
| **Protocols** | SFTP, explicit and implicit FTPS, FTP, WebDAV, S3 and compatible storage |
| **Sign-in** | password, SSH key, SSH agent, one-time code, SSH jump host |
| **Several servers** | a tab for each connection, copying between servers without saving to disk |
| **Transfers** | several files at once, waiting for the network, resuming, a speed limit, size or SHA-256 verification |
| **Synchronisation** | panel comparison, update, mirror, two-way mode with conflict detection |
| **Projects** | TEST and PROD targets with protection rules, SSH commands, releases, templates for Laravel, Symfony, Next.js, WordPress and PrestaShop |
| **Server files** | search, permissions of a whole tree, archives, preview, renaming many files, SSH tunnels |
| **Second computer** | encrypted backup and sync of the site manager through a Google Drive, OneDrive or Dropbox folder |
| **Site copies** | tasks at a chosen time, encrypted versions, MySQL and PostgreSQL dumps |
| **Editing** | a server file opened in your own editor, changes sent back after you save |
| **Network** | HTTP, SOCKS 4, SOCKS 5 and FTP proxies, active and passive mode, ASCII and binary transfers |
| **Moving profiles** | import and export: FileZilla, WinSCP, OpenSSH, Cyberduck |
| **Automation** | the `plikret` command with JSON output, an MCP server for Claude Code and other agents |

### An SSH terminal next to your files

``Ctrl+` `` opens a shell in the folder shown in the panel. It uses the SFTP connection you already have, so you do not sign in twice.

<img src="docs/images/terminal.en.png" alt="An SSH terminal below the file panels, listing the files in /srv/www/acme/shop.">

## Installation

Download one of these files from the [releases](https://github.com/Beziworld/plikret/releases/latest):

| File | Use it for |
|:--|:--|
| `Plikret-x.y.z-setup.exe` | An installer with a choice of folders, background work and updates |
| `Plikret-x.y.z-windows-x86_64.zip` | A portable version to unpack in any folder you can write to |

You need 64-bit Windows 10 or 11. The files have no Authenticode certificate yet, so SmartScreen may show a warning. The [guide](docs/en/guide.md#silent-installation) covers silent installation.

The program starts in Polish. Choose English in the installer or in the settings.

## First connection

1. Click **New connection** or import your profiles from FileZilla.
2. Compare the key fingerprint with the one from your server administrator and accept it.
3. Drag files between the panels and approve the plan.

The [guide](docs/en/guide.md) covers shortcuts, synchronisation and network settings.

## Security

| Area | Solution |
|:--|:--|
| Passwords | an XChaCha20-Poly1305 vault, opened with your Windows account (DPAPI), a master password (Argon2id) or both |
| Servers | an unknown SSH key or certificate needs your decision, a changed key blocks the connection |
| Production | unencrypted FTP is blocked for PROD profiles |
| Updates | an Ed25519 signature and a SHA-256 checksum, a return to the previous version if the new one does not start |
| Agents | access only to the profiles you choose, no passwords or terminal, writes after a person agrees |

Profiles, the vault, the journal and backups are by default in the `data` folder next to the program. Plikret writes nothing to AppData. For details and reporting vulnerabilities, see [SECURITY.md](SECURITY.md).

## Memory use

Plikret draws its window without a browser engine or OpenGL.

| Empty window, no connections | Private memory in RAM | Committed memory | Working set |
|:--|--:|--:|--:|
| Plikret 0.1.0 | 6.7 MB | 8.4 MB | 26.4 MB |
| FileZilla 3.72.1 | 11.6 MB | 16.9 MB | 50.7 MB |

Measured on one Windows 11 computer. Both programs use more with open connections and large folders, and we have not compared those states yet.

Version 0.2.0 with an open connection, after going through every view, used at most 75 MiB of working set. It uploaded to a local SFTP server at 64 MiB/s, downloaded at 40 MiB/s and sent 1000 small files in 6 seconds. These are single measurements from the same computer, without the effect of a real network.

## Project status

Version 0.2. Automated tests run against local SFTP, FTP, FTPS, WebDAV and S3 servers. We have not tested any [hosting provider](docs/en/hosting.md) on a live account yet. If something does not work with your server, [report it](https://github.com/Beziworld/plikret/issues) with the protocol and the server software, without addresses or passwords.

To build the program or change it, start with [CONTRIBUTING.md](CONTRIBUTING.md).

## Author

Plikret is made by **Kamil Ćwiertnia**, Beziworld. You can support its development with a [donation](https://suppi.pl/kamilcwiertnia).

The code is available under the [MIT](LICENSE) licence. Library licences are in `THIRD-PARTY.txt`, included in the releases.
