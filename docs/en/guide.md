# Guide

[README](../../README.en.md) · [Automation](automation.md) · [Polski](../pl/guide.md)

- [Silent installation](#silent-installation)
- [Connections](#connections)
- [Copying files](#copying-files)
- [Synchronisation and projects](#synchronisation-and-projects)
- [Working on server files](#working-on-server-files)
- [Editing files](#editing-files)
- [SSH terminal](#ssh-terminal)
- [The same servers on another computer](#the-same-servers-on-another-computer)
- [Site copies and tasks](#site-copies-and-tasks)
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

In passive mode Plikret makes the connection, which works behind a router. In active mode the server connects to your computer, so the firewall must allow it. Set the mode globally or per profile. Through a proxy the mode is always passive.

For active mode you can set the external IP address and the port range that your router and firewall let through.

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

### Lost connection and the queue

When the network disappears, a transfer waits for it and continues from where it stopped. Set the number of attempts, the delay and the waiting time in the settings. In S3 a large file returns to the last confirmed part.

The total speed limit can be different in chosen hours. Drag waiting transfers to change their order. After the queue ends, Plikret can show a notification or put the computer to sleep or shut it down, with a minute to cancel.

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
| Symfony | `config/secrets/prod/prod.decrypt.private.php`, `public/uploads`, `var/log` |
| Next.js | `public/uploads` |
| Static site | `.well-known` |

You can find each deployment in the **History** and restore the files from before it.

### Commands, releases and a site check

You find these settings at each target of a project. Commands and releases work on SSH servers, the site check with every protocol.

- **Commands** before and after the upload, for example `php artisan migrate --force`. The plan shows them and you approve them together with it. The history records them, so do not put passwords in them.
- **Releases**: each deployment goes to a new folder in `releases`, and the `current` link switches only after all files have been sent. The web server must point at `current`. **Previous release** switches it back. A release interrupted during the upload cannot be chosen, and the next successful deployment removes it.
- **Site check**: an address, a response code and a text. When the site does not answer correctly, Plikret reports an error and offers to restore the files.

A plan can cover only the files changed between two Git commits. The file icon in the plan window shows the differences in the contents.

**Restoring brings back files. It does not undo changes in a database or other effects of commands.**

**Save the description to a file** creates `plikret.json` in the project folder: targets and rules without passwords. You can keep it in the repository, and somebody else can load the project from it.

## Working on server files

These functions are in the **Tools** menu and in the right-click menu.

| Function | Where it works |
|:--|:--|
| Search by name, size and date | everywhere |
| Search for text inside files | SSH and this computer |
| Permissions of a whole tree, separately for files and folders | SFTP, and FTP if the server allows it |
| Packing and unpacking on the server | SSH |
| Folder sizes | everywhere; free space only when the server reports it |
| Preview of pictures and text | everywhere |
| Renaming many files with a preview | everywhere, with the limits of S3 |
| Temporary link to a file | S3, 7 days at most |
| Tunnel, for example to a database | SSH |

An archive is always unpacked to a new folder, so it replaces nothing. Only programs on this computer can use a tunnel.

## Editing files

`F4` downloads a file and opens it in the editor you choose. After you save, Plikret shows a plan for sending it back or, if you set it so, sends it by itself. On PROD servers and on a conflict it always asks.

## SSH terminal

``Ctrl+` `` opens a shell in the folder from the panel and, inside the terminal, returns to the files. It works for SFTP profiles. `Ctrl+Shift+C` copies the selected text.

Commands typed in the terminal run on the server at once, without a plan or a backup.

Keep the commands you use often in **Saved commands**. The chosen one goes to the terminal, but only Enter runs it.

## The same servers on another computer

A copy of the site manager is one encrypted file: profiles with folders, passwords, projects, favourites and trusted server keys. SSH key files and program settings can be added.

1. On the first computer open **Settings → Server backup and sync**, choose a folder of Google Drive, OneDrive, Dropbox or Syncthing, or a network drive, and set the password of the copy.
2. On the second computer wait until the cloud program downloads the file, choose the same folder and type the same password.
3. Check the list of changes and approve it.

Later changes are exchanged automatically. When the same server was changed on two computers, you choose the version. Local folders and key paths are set on each computer separately.

When you choose only some folders, the other servers do not leave the computer. Changing or removing them stays on it as well.

Plikret does not sign in to the cloud. Without synchronisation you can save a copy to a file and load it elsewhere. Before each load the current state goes to a local copy, from which you can restore it.

**The password of the copy cannot be recovered.** Keep it somewhere outside this computer.

## Site copies and tasks

A task in the **Tasks** view runs at a chosen time on chosen days:

| Kind | What it does |
|:--|:--|
| Encrypted copies with versions | copies a folder from a server and databases to this computer; reads only the files changed since the previous copy |
| Plain copying | copies files to this computer or to another server |

A dump of a MySQL or PostgreSQL database needs SSH and the program `mysqldump` or `pg_dump` on the server. Plikret must be running, also in the background, and the vault must be open. A task whose time has passed runs after the program starts.

A task deletes nothing and never changes a PROD server without a person. Such a plan waits up to 7 days in the **Consents** view. The next run or a change of the task withdraws it. A file that is back in the source is not deleted by an old plan.

The number of kept versions applies to one task and one source folder. After you rename the task or change its source, the earlier versions stay until you delete them.

### Restoring a site

1. Choose **Copies** in the task. **Check** reads the whole copy without writing files and lists damaged ones. The next run of the task saves them again if they are still on the server.
2. Restore a version to a new folder. Files are in `files` and databases in `databases`. The program leaves out and lists damaged files and restores the rest.
3. Upload the contents of `files` to the server.
4. Upload the `.sql` file outside the folder of the site and load it in the terminal: `mysql -u USER -p DATABASE < file.sql` or `psql -U USER DATABASE < file.sql`. Then delete it from the server.

Without the password of the copy nobody can read it, including you.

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
