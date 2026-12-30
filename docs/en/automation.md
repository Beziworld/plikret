# Automation

[README](../../README.en.md) · [Guide](guide.md) · [Data formats](formats.md) · [Polski](../pl/automation.md)

The `plikret` command uses the same profiles, vault and rules as the program window. Each command has a description in `--help`. Add `--lang en` or run `plikret config language en` for English.

## Basics

```
plikret sites add shop --protocol sftp --host example.com --user deploy --auth key --key C:\keys\id_ed25519 --env test
plikret trust add shop --fingerprint SHA256:...
plikret put dist\ shop:/var/www/shop --dry-run
plikret put dist\ shop:/var/www/shop --existing newer --verify
plikret copy old:/var/www/files new:/var/www/files
```

Write a place on a server as `profile:path`.

| Commands | Scope |
|:--|:--|
| `sites`, `trust`, `vault` | profiles, trusted servers, password vault |
| `ls`, `get`, `put`, `copy`, `diff` | working with files |
| `find`, `size`, `chmod`, `rename`, `pack`, `unpack` | search, sizes, permissions, names, archives |
| `tunnel`, `link` | SSH tunnel, temporary link to a file in S3 |
| `projects`, `plan`, `show`, `apply`, `report`, `restore`, `releases` | deployments, restoring, releases |
| `consent`, `jobs`, `history` | plans waiting for consent, interrupted transfers, journal |
| `backup`, `sync` | backup and sync of the site manager |
| `tasks`, `copies` | tasks at a chosen time, encrypted copies of sites |
| `import`, `export` | moving profiles |
| `config`, `update`, `mcp` | settings, updates, server for agents |

## Deploying with a plan

```
plikret projects add Shop C:\projects\shop --template laravel
plikret projects target Shop test shop /var/www/shop
plikret plan --project Shop --target test --out plan.json
plikret show --plan plan.json
plikret apply --plan plan.json
```

A plan records the state of files at the time of comparison. If a file on the server changes, `apply` reports a conflict.

Commands, releases and the site check belong to a target. A shared folder must exist on the server before the first release.

```
plikret projects steps Shop test --releases true --keep-releases 5 --shared storage --after "php artisan migrate --force" --check https://test.example.com --check-text Shop
plikret plan --project Shop --target test --commits v1.0..HEAD --out plan.json
plikret releases return --project Shop --target test
plikret projects save Shop
plikret projects load C:\projects\shop
```

## Scripts

`--json` returns the result as JSON and `--non-interactive` turns questions off. Replacing files outside PROD then needs `--replace` or an `--existing` rule. `--replace` also approves the commands of the deployment. Writing to PROD and deleting need a person at the terminal or in the program window.

| Code | Meaning |
|:--|:--|
| 0 | done |
| 1 | internal or disk error |
| 2 | invalid command or data |
| 3 | connection, sign-in or server identity error |
| 4 | conflict |
| 5 | a person has to decide |
| 6 | partly done |
| 7 | content does not match after the transfer |
| 8 | cancelled |
| 9 | files were sent, but a command or the site check failed |

## Backup and sync

```
plikret backup save D:\copies\plikret.copy
plikret backup load D:\copies\plikret.copy --dry-run
plikret sync on "C:\Users\me\Google Drive\Plikret" --name laptop
plikret sync run --json
```

The program reads the password of the copy from the terminal, or from standard input with `--stdin`. Changing or removing existing items while loading needs `--overwrite`. When an item was changed on two computers, choose the version: `plikret sync choose <item> mine` or `theirs`. Items from a newer version of the program that this one cannot use are left out and listed in `skipped`.

## Tasks and site copies

```
plikret tasks add night --from shop:/var/www/shop --archive D:\copies --database mysql://shop@localhost/shop --at 03:30 --days 1-5 --keep 14
plikret tasks run night
plikret copies list night
plikret copies check night
plikret copies restore night C:\restored
```

Tasks are run by the open program window, also in the background. Without a window use Windows Task Scheduler and `plikret tasks run --due`. Copying from PROD is allowed, while writing to PROD and deletions wait for consent in `plikret consent`. Consent does not start the plan: `plikret consent approve` prints the `plikret apply` command that executes it.

`copies check` and `copies restore` end with code 6 when some files are damaged or left out.

## Settings

`plikret config set` changes, among others, the number of attempts, the time to wait for the network, speed limits, the address and ports of active FTP and how long backups from deployments are kept:

```
plikret config set --limit-kib 2048 --hours 22:00-06:00 --hours-kib 0 --wait-minutes 30 --backup-days 90
```

## Agents (MCP)

```
claude mcp add plikret -- "D:\Program Files\Plikret\plikret.exe" mcp
plikret sites agent shop plan
```

Set the access for each profile:

| Access | What the agent can do |
|:--|:--|
| `none` | does not see the profile (default) |
| `read` | lists folders, reads and downloads files |
| `plan` | also prepares plans for uploads, deployments and restoring |

An agent gets neither passwords nor a terminal, and files that may hold secrets are left out. It does see the deployment commands in a plan, so do not put passwords in them. Approve a plan in the **Consents** view or with `plikret consent approve`.

An agent that operates an interactive terminal on your Windows account could type that consent itself. Do not leave it unattended.
