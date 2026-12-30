# Data formats

[README](../../README.en.md) · [Automation](automation.md) · [Polski](../pl/formats.md)

| Data | Where | Version |
|:--|:--|:--|
| Database: profiles, projects, history, tasks | `data/plikret.db` | 1 |
| Password vault | `data/vault.json` | 1 |
| Plan | file from `plikret plan --out` | 1 |
| Backup and sync of the site manager | the chosen file or folder | 1 |
| Encrypted copy of a site | the chosen folder | 1 |
| Exported profiles and project description | JSON | 1 |

## Rules for changes

1. A newer program reads the data of every earlier version, starting with 0.1. A test on data created by version 0.1 guards this.
2. A new field has a default value and does not change the version number.
3. The number grows when an older program would misunderstand the data. The older program then refuses to open them and changes nothing.
4. Release notes describe every change of the number.

Copy the `data` folder before you return to an older version of the program. An older program may skip fields it does not know and lose them when it saves.

## `--json` output

- Existing fields do not disappear or change their meaning or type within one major version of the program. Before 1.0 such a change is possible, but release notes will describe it.
- New fields and new values may appear. A script should skip those it does not know.
- Exit codes are fixed. The texts of messages may change, so a script should not depend on them.
