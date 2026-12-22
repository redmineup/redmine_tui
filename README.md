<p align="center">
  <a href="https://www.redmineup.com/?utm_source=github&utm_medium=readme&utm_campaign=redmine_tui">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/redmineup-logo-light.svg">
      <img alt="RedmineUP" src="assets/redmineup-logo-dark.svg" width="180">
    </picture>
  </a>
</p>

# redmine_tui

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

A terminal UI and CLI for [Redmine](https://www.redmine.org), made by [RedmineUP](https://www.redmineup.com/?utm_source=github&utm_medium=readme&utm_campaign=redmine_tui). Browse and update issues from the terminal, and let coding agents read and change them under a permission policy.

One Rust binary, `redmine_tui`, that is both:

* a terminal UI (no arguments) to browse Redmine issues, reply, change status, and hand an issue to a coding agent in another Herdr pane;
* a CLI (`redmine_tui <resource> <operation>`) that agents and scripts use to read and change issues, with a policy profile (`readonly` by default) and untrusted-content marking.

The TUI and the CLI are the product and share one config. Running as a Herdr plugin (`herdr-plugin.toml`, id `bkv.redmine`) is optional: without Herdr the agent features are hidden.

Terms (Server, Connection, Association, Context, Refusal, ...) are defined in [GLOSSARY.md](./GLOSSARY.md). Agent instructions for working on this repository: [AGENTS.md](./AGENTS.md).

## Screenshots

Fictional demo data (a made-up IT studio on a Redmine 7 with RedmineUP plugins), real TUI.

![Issue list and the issue overview](docs/screenshots/issue-overview.png)

| | |
|---|---|
| ![Conversation tab](docs/screenshots/issue-conversation.png) | ![Project tree picker](docs/screenshots/project-picker.png) |
| Comments of the selected issue | Pick a project from the tree |
| ![Subject search](docs/screenshots/search.png) | ![Status filter](docs/screenshots/status-filter.png) |
| Search by issue number or subject | Filter by status |

## Build

Requires a Rust toolchain (`rust-toolchain.toml` pins `stable`, edition 2024) and, on Linux, `pkg-config` and `libdbus-1-dev` (keyring).

```sh
cargo build                                    # target/debug/redmine_tui
cargo install --path . --root . --locked       # bin/redmine_tui (what Herdr runs)
```

Herdr builds the plugin itself with the second command, so the binary ends up in `bin/redmine_tui`. `bin/` and `target/` are gitignored. A running Herdr pane keeps its old binary until it is reopened.

## Run

```sh
bin/redmine_tui                                # TUI
bin/redmine_tui issue list --assignee @me --format compact
bin/redmine_tui commands                       # every CLI operation and the permission it needs
```

CLI reference: [docs/cli.md](./docs/cli.md) (walkthrough), [docs/cli-contract.md](./docs/cli-contract.md) (output shapes, exit codes). Agents load [skills/redmine/SKILL.md](./skills/redmine/SKILL.md).

## Extensions

Plugin support is not built in: it comes from **extensions**, small registered programs that add commands (`tags.set`, `checklists.add`, `helpdesk.reply`, ...) with the same policy profiles and output as the core. Three RedmineUP plugins are covered in [`extensions/`](./extensions) (Tags, Checklists, Helpdesk), and you can write one for any Redmine plugin in an afternoon: [docs/extensions.md](./docs/extensions.md) is the guide, [`extensions/example`](./extensions/example) a 30-line starting point.

```sh
redmine_tui --profile operator ext register tags "$PWD/extensions/tags/tags"
redmine_tui ext run tags.find --args '{"tag":"urgent"}'
```

## Where settings and credentials live

| What | Where |
|---|---|
| Config dir | `$REDMINE_TUI_CONFIG_DIR`, else `~/.config/redmine-tui`: the same for the TUI, the CLI and agents, in and out of Herdr. Herdr is never asked, and its own `HERDR_PLUGIN_CONFIG_DIR` is ignored |
| Connections and UI settings | `<config dir>/config.toml` (`[[connection]]`: name, url, auth `oauth`\|`apikey`, client_id, scopes, port, allow_http, oob, passive; plus `active`, `split`, `text_format`, ...) |
| Associations (issue <-> agent session) | `<config dir>/state.db` (SQLite, local only) |
| Secrets (API key, OAuth client secret, tokens) | OS keyring, service `redmine-tui` (the older `herdr-redmine` is still read), account `<connection>:<kind>` (`api_key`, `client_secret`, `tokens`) |
| Secrets in a file instead of the keyring | `secrets = "file"` in `config.toml`: `secrets.json` next to it, 0600 ([ADR-0018](./docs/adr/0018-macos-keychain-through-the-security-tool.md)); log in again after changing it |
| Secrets without a keyring (CI, containers, tests) | `REDMINE_TUI_SECRET_FILE=<path>`: a 0600 JSON file used instead of the keyring |
| Secrets from the environment | `REDMINE_API_KEY_<NAME>`, `REDMINE_OAUTH_CLIENT_SECRET_<NAME>`, `REDMINE_OAUTH_TOKENS_<NAME>`; a non-empty variable wins and never falls back. `REDMINE_URL` (+ `REDMINE_API_KEY`) defines an env-only Connection `env` |

Store a secret without putting it in argv: `printf %s "$KEY" | redmine_tui --store-secret <connection> api_key`.

Herdr sets `HERDR_WORKSPACE_ID`, `HERDR_PANE_ID`, `HERDR_BIN_PATH`. `REDMINE_TUI_PROFILE` (or `--profile`) picks the policy profile: `readonly` (default), `developer`, `operator`, `full`.

## Authentication

* **API key** (any Redmine): My account -> API access key; the REST API must be enabled.
* **OAuth** (Redmine 6.1+): Administration -> Applications, then pick the redirect:
  * `loopback` (default): redirect URI `http://127.0.0.1:<port>/callback` (port 53682 unless set; Redmine ignores the port of a 127.0.0.1 redirect);
  * `oob`: redirect URI `urn:ietf:wg:oauth:2.0:oob`, you paste the code the Server shows (`oob = true`);
  * `authorize` / `authorize-oob` (`passive = true`): you press Authorize on the application page; no `state`/PKCE is sent.

  You need the address, the client ID and the secret. The scopes are found out at login; when the Redmine does not publish them, an administrator presses Authorize on the application page, or you paste the list ([ADR-0017](./docs/adr/0017-oauth-scopes-are-found-out-at-login.md)). The port and a fixed scope list are under `Ctrl+A` in the form.

  The client secret is optional: with a confidential application store it, with an application made non-confidential in the Redmine database the client ID alone is enough. Log in from the TUI (`l` in Connections, or `o` to paste the code when the application has the `oob` redirect) or `redmine_tui auth login`; `connection add` creates a Connection without the TUI.

Details: [ADR-0002](./docs/adr/0002-confidential-oauth-only.md), [ADR-0015](./docs/adr/0015-credentials-from-the-environment-and-cli-oauth.md), [docs/security.md](./docs/security.md).

## Test

macOS-only tests (`tests/cli.rs`) and the stands run the real binary against a mock Redmine (`scripts/stand/mock_redmine.py`, needs `python3`). Secrets in tests go to a per-run file store; the OS keychain is never touched (the one keychain test is `#[ignore]`d). Never run the binary without `REDMINE_TUI_CONFIG_DIR` pointing to a throwaway dir in experiments: it would use your real Connections.

```sh
cargo test                           # unit tests + tests/cli.rs (macOS)
cargo clippy --all-targets -- -D warnings
scripts/fmt-new.sh                   # rustfmt --check, CLI files only (never run plain `cargo fmt`: the TUI files are not reformatted)
python3 scripts/smoke.py             # mock Redmine + the real TUI in a pty
scripts/stand/p2-gate.sh             # everything above plus every stand (what CI runs)
scripts/stand/shell.sh               # interactive shell against the mock
```

A change is done when fmt, clippy, `cargo test`, `smoke.py` pass and `bin/` is rebuilt. A git pre-commit hook runs clippy and the tests: enable it with `git config core.hooksPath .githooks`.

## Contributing

Issues and pull requests are welcome: see [CONTRIBUTING.md](./CONTRIBUTING.md). There is no hosted CI yet; everything is tested locally with `scripts/stand/p2-gate.sh`.

## License

[MIT](./LICENSE) © [RedmineUP](https://www.redmineup.com/?utm_source=github&utm_medium=readme&utm_campaign=redmine_tui)

## Layout

```
src/app.rs, ui.rs, rich.rs      TUI state machine, rendering, Textile/Markdown
src/rm.rs, auth.rs, cfg.rs      Redmine REST client, OAuth flow, Connections and secrets
src/cli.rs, session.rs, ops.rs, reads.rs, writes.rs, output.rs, discovery.rs, policy.rs
                                CLI: parsing, Connection and profile, registry, execution, output, schemas
src/ext.rs                      CLI extension executables (ADR-0013)
src/store.rs, agent.rs, context.rs, tree.rs, select.rs
docs/                           domain model, ADRs, compatibility matrix, security, CLI
scripts/                        smoke test, stands, benchmarks
tests/cli.rs                    CLI integration tests against the mock
```
