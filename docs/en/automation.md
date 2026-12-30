# Automation

[README](../../README.en.md) · [Guide](guide.md) · [Polski](../pl/automation.md)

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
| `projects`, `plan`, `show`, `apply`, `report`, `restore` | deployments and restoring |
| `consent`, `jobs`, `history` | plans waiting for consent, interrupted transfers, journal |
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

## Scripts

`--json` returns the result as JSON and `--non-interactive` turns questions off. Replacing files outside PROD then needs `--replace` or an `--existing` rule. Writing to PROD and deleting need a person at the terminal or in the program window.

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

An agent gets neither passwords nor a terminal, and files that may hold secrets are left out. Approve a plan in the **Consents** view or with `plikret consent approve`.

An agent that operates an interactive terminal on your Windows account could type that consent itself. Do not leave it unattended.
