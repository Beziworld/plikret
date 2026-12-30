# Security

## Reporting a vulnerability

Use [a private report](https://github.com/Beziworld/plikret/security/advisories/new) and do not describe the problem in a public issue. Include the version, the protocol and the steps to reproduce it, without real addresses or passwords. Reports in Polish and English are welcome.

Fixes are released for the newest version only.

## Passwords

- The vault is a single file encrypted with XChaCha20-Poly1305.
- Its key is protected with the Windows account (DPAPI), a master password (Argon2id) or both.
- Profiles, plans, JSON output and the MCP server never contain passwords.
- Exports leave passwords out until the user asks for them.

A vault opened only with the Windows account cannot be read on another computer. Any program running on the same Windows account can ask Windows to open it, so a master password without the account gives stronger protection.

## Servers

- An unknown SSH key, or a certificate that Windows does not trust, stops the connection until the user accepts its fingerprint. No password is sent before that.
- A changed SSH key blocks the connection. The remembered one has to be removed first.
- WebDAV and S3 redirects are not followed, because they could send credentials to another server.
- Unencrypted FTP is refused for PROD profiles.

## Writes

Uploading, copying, deploying, restoring, returning an edited file and deleting go through a plan: preconditions, a backup of replaced and deleted files, consent and an entry in the journal. Sending only new files outside PROD needs no consent, and a rule for existing files chosen in the settings counts as consent outside PROD.

Renaming, changing permissions and creating a directory work at once and are recorded in the journal. Resuming a file adds to its end and makes no backup. The SSH terminal is outside this mechanism: commands typed there run on the server directly. Read-only profiles do not open a terminal.

## Agents

An MCP client sees only profiles with access set to `read` or `plan`. It gets no passwords and no shell, and files that may hold secrets are left out. A plan prepared by an agent runs only after a person approves it in the window or with `plikret consent approve`.

An agent that controls an interactive terminal or the desktop of the same Windows account could give that approval itself. Do not leave such an agent unattended.

## Updates

The program accepts only a release description signed with an Ed25519 key whose public part is built in, and a package with the SHA-256 checksum from that description. If the new version fails its self-test, the previous one returns.
