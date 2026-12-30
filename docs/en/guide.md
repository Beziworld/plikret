# Guide

[README](../../README.en.md) · [Automation](automation.md) · [Polski](../pl/guide.md)

- [Silent installation](#silent-installation)
- [Connections](#connections)
- [Copying files](#copying-files)
- [Synchronisation and projects](#synchronisation-and-projects)
- [Editing files](#editing-files)
- [SSH terminal](#ssh-terminal)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Program data](#program-data)
- [Background work and updates](#background-work-and-updates)

## Silent installation

```
Plikret-x.y.z-setup.exe /VERYSILENT /DATADIR="D:\Data" /MODE=background /UPDATES=auto
```

| Parameter | Values | Default |
|:--|:--|:--|
| `/DIR` | program folder | `Program Files\Plikret` on the first drive other than the system one |
| `/DATADIR` | data folder | `data` in the program folder |
| `/MODE` | `window`: runs while the window is open<br>`background`: keeps running after the window is closed<br>`autostart`: runs from sign-in | `window` |
| `/UPDATES` | `auto`, `notify`, `off` | `auto` |

Windows asks for administrator consent only when the folder is protected and does not exist yet. Installing again keeps settings and data. A silent uninstall leaves the data in place.

## Connections

Add a profile with **New connection** or `Ctrl+N`. Import profiles from FileZilla, WinSCP, OpenSSH and Cyberduck in the connections view. Passwords are included only if you select them.

Mark a profile as DEV, TEST or PROD. For PROD, the program asks you to retype the name before writing and does not allow unencrypted FTP. A **read-only** profile refuses writes and does not open a terminal.

### FTP mode

In passive mode Plikret makes the connection, which works behind a router. In active mode the server connects to your computer, so the firewall must allow it. Set the mode globally or per profile. Through a proxy the mode is always passive. An external IP address and a port range for active mode cannot be set.

### Proxy

![Settings for copying files and proxies](../images/network.en.png)

| Type | Notes |
|:--|:--|
| HTTP, SOCKS 5 | for every protocol |
| SOCKS 4 | for every protocol; WebDAV, S3 and updates without a user name |
| FTP proxy | unencrypted FTP only; use HTTP or SOCKS for FTPS |

A profile can skip the proxy. Changing the proxy settings closes open connections.

## Copying files

Drag files between the panels or use `Ctrl+→` and `Ctrl+←`. Both panels can show servers: Plikret then passes the data through your computer without saving it to disk.

### Existing files

Choose a rule in the settings, separately for uploads and downloads. In the plan window you can change it for all files or for one.

| Rule | Action |
|:--|:--|
| Ask | shows the plan and waits for a decision |
| Replace | replaces the file and keeps a copy |
| Newer, different size | replaces only files that meet the condition |
| Resume | adds the missing end if the last 1 MiB of the existing part matches |
| New name | saves next to it, for example `report (1).csv` |
| Skip | leaves the existing file |

A rule other than "Ask" works without further questions. PROD servers always need confirmation. Resuming makes no backup, because it overwrites nothing. It is not available for WebDAV and S3.

### FTP transfer type

The default is **binary**, and files arrive unchanged. In **ASCII** mode line endings may change, so the checksum cannot be verified. **Automatic** mode decides by the extension. Deployments and edited files are always binary.

## Synchronisation and projects

`F9` compares the open folders and `F8` synchronises them with their subfolders.

| Mode | Action |
|:--|:--|
| Update | adds and replaces, deletes nothing |
| Mirror | also deletes files missing from the source |
| Two-way | carries changes both ways and points out conflicts |

A **project** links a local folder with targets, for example `test` and `live`, and remembers rules. Protected and excluded files stay out of the plan. Templates come with rules:

| Template | Examples of protected paths |
|:--|:--|
| Laravel | `storage`, `public/storage`, `auth.json` |
| WordPress | `wp-config.php`, `wp-content/uploads` |
| PrestaShop | `app/config/parameters.php`, `img`, `upload`, `download` |

You can find each deployment in the **History** and restore the files from before it.

## Editing files

`F4` downloads a file and opens it in the editor you choose. After you save, Plikret shows a plan for sending it back or, if you set it so, sends it by itself. On PROD servers and on a conflict it always asks.

## SSH terminal

``Ctrl+` `` opens a shell in the folder from the panel and, inside the terminal, returns to the files. It works for SFTP profiles. `Ctrl+Shift+C` copies the selected text.

Commands typed in the terminal run on the server at once, without a plan or a backup.

## Keyboard shortcuts

| Key | Action | Key | Action |
|:--|:--|:--|:--|
| `Ctrl+P` | search connections and commands | `Ctrl+N` | new connection |
| `Ctrl+→` | copy to the right panel | `Ctrl+←` | copy to the left panel |
| `F2` | rename | `F4` | edit |
| `F5` | refresh | `F7` | new folder |
| `F8` | synchronise | `F9` | compare |
| `Delete` | delete | `Backspace` | folder above |
| `Ctrl+F` | filter files | `Ctrl+L` | type a path |
| `Ctrl+D` | add to favourites | `Ctrl+U` | swap panels |
| `Ctrl+Tab` | next tab | `Ctrl+W` | close tab |
| `Ctrl+B` | sidebar | `Ctrl+J` | transfers panel |

## Program data

Profiles, the vault, the journal and backups are in one folder, by default `data` next to the program. Move it in the settings or with `plikret config data`. The registry holds only the installer entry and, if you want them, starting with Windows and the PATH variable.

A vault opened with the Windows account does not open on another computer. Set a master password before you move it.

## Background work and updates

Plikret can keep running after its window is closed, with an icon next to the clock. It does not install a Windows service: a service runs on another account and could open the vault only if its protection were weakened.

In `auto` mode a new version is installed when the window is closed, nothing is being transferred and no terminal is open.

```
plikret config set --background true --autostart true --updates auto
plikret update --install
```
