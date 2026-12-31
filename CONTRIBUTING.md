# Contributing

Issues are welcome in Polish and English. Code, comments and commit messages are in English.

## Building

You need Windows 10 or 11 and [Rust](https://rustup.rs) 1.101.0 or newer with the MSVC tools. The installer also needs [Inno Setup 6](https://jrsoftware.org/isdl.php).

```
cargo run -p plikret-app
cargo run -p plikret-cli -- --help
pwsh packaging/build.ps1
```

The last command puts the installer and the portable package in `dist`.

| Crate | Contents |
|---|---|
| `crates/core` | profiles, vault, plans, rules, import and export, translations |
| `crates/net` | protocols, transfer engine, deployments, updates |
| `crates/app` | the window |
| `crates/cli` | the `plikret` command and the MCP server |
| `crates/release` | packing and signing releases |

## Checks

```
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

GitHub checks the code with Rust 1.101.0. A newer clippy may report additional problems.

The tests start their own servers on `127.0.0.1` and never connect to saved profiles.

SFTP tests need `sshd.exe`, which Git for Windows contains only up to version 2.45. With a newer Git, this script unpacks a portable copy into `target` and the variable points the tests to it:

```
$env:PLIKRET_TEST_SSH = ./.github/ssh-server.ps1
```

## Rules for changes

- File contents are written and deleted only through a plan: preconditions, a backup, consent and the journal. Do not add another way.
- Passwords belong only in the vault. They must not reach logs, error messages, JSON output or the MCP server.
- Texts shown to people are in `crates/core/locales/pl.toml` and `en.toml`. A test checks that both files have the same keys.
- A change in behaviour comes with a test.
- Do not put real addresses, user names or passwords in tests, issues or pictures.

Work on a branch and open a pull request to `master`. Commit subjects follow Conventional Commits, for example `fix: keep the selection after refreshing a folder`.

## Documentation

`README.md` and `docs/pl` have English counterparts in `README.en.md` and `docs/en`. Change both.

`docs/pictures.ps1` creates the pictures in both languages from generated data, without names or paths from your computer.

Report vulnerabilities as described in [SECURITY.md](SECURITY.md).

## Releases

1. Change `version` in `Cargo.toml` and add `packaging/notes/<version>.pl.txt` and `.en.txt`.
2. Push the tag `v<version>`. The `Release` workflow builds, signs and publishes the files.

The signing key is the secret `PLIKRET_SIGNING_KEY` in the environment `release`. The public key is in `crates/net/update-keys.txt`. Without the private key no update can be released for installed copies, so keep a backup of it outside the computer.

`packaging/build.ps1` also makes Authenticode signatures when `PLIKRET_CERTIFICATE` holds the thumbprint of a code signing certificate. The release workflow does not set it, because the step that gives the runner access to the certificate depends on its provider.

After a release is published, `packaging/winget.ps1` creates and validates the manifest for `winget`. Start the `Winget` workflow by hand before submitting it: it installs, starts and removes the published version on a clean computer.

[Data formats](docs/en/formats.md) lists the rules for changing stored data and JSON output. Files in `crates/core/tests/data` were made by released versions, so never regenerate them.
