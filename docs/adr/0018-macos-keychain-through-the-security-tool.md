# Secrets on macOS go through `/usr/bin/security`; a file is a setting

A keychain entry belongs to the program that made it, and macOS knows a program by its code signature. `redmine_tui` is built by its user (`cargo install`, Herdr), so its ad-hoc signature changes with every build: the new binary could neither read nor replace the tokens of the old one, and a login ended in "The specified item already exists in the keychain". A local self-signed identity avoided that, but only on a machine where somebody had made it.

On macOS every stored secret now goes through Apple's `/usr/bin/security`, as in `gh` and `glab`: its signature is stable, so entries survive rebuilds without prompts. Secrets are written through `security -i` on stdin, never in argv; its messages may quote the input and are never shown. An entry is deleted and made anew, not updated: an update keeps the list of trusted programs, so an entry of an older build would ask for the password at every read. Its lines are limited to 4096 bytes, so a longer value is refused, and tokens are then kept without their scope list. Other systems keep the `keyring` crate.

`secrets = "file"` in config.toml stores them in `secrets.json` next to it (0600) instead; `REDMINE_TUI_SECRET_FILE` still wins. Nothing is moved between the stores: log in again after changing it.

The price: any process of the same user can read the secrets without a prompt, from the keychain (through the same tool) as well as from the file. This is what `gh` and `glab` accept. A profile was never an isolation boundary (docs/security.md); an Agent that must not reach the Credentials needs another user or a sandbox.

Rejected: keeping the signing identity as a requirement (a manual step per machine that fails silently); the file as the default (plain text on disk and in backups).
