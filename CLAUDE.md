# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

A Herdr plugin (`herdr-plugin.toml`, id `bkv.redmine`): a ratatui TUI, one Rust binary, to browse Redmine issues and hand them to coding agents running in other Herdr panes. Herdr builds it with `cargo install --path . --root . --locked`, so the binary lands in `bin/herdr-redmine` (gitignored, as is `target`).

## Commands

`cargo` is not on the agent shell's `PATH`: prepend `~/.rustup/toolchains/stable-aarch64-apple-darwin/bin`.

**Done** means `cargo clippy -- -D warnings`, `cargo test` and `python3 scripts/smoke.py` pass AND `bin/` is rebuilt with `cargo install --path . --root . --locked`. Herdr runs `bin/herdr-redmine`, never `target/`, and a running pane keeps its old binary until reopened: tell the user to reopen it. A git pre-commit hook (`.githooks`, enabled with `git config core.hooksPath .githooks`) runs clippy and tests.

- Build: `cargo build` (smoke test expects `target/debug/herdr-redmine`)
- Unit tests: `cargo test` (single: `cargo test <name>`); tests live inline in `rich.rs`, `tree.rs`, `context.rs`
- End-to-end smoke: `python3 scripts/smoke.py` — mock Redmine on localhost plus the real TUI in a pty. Uses the macOS keychain (API-key auth), so it is macOS-only.
- CLI entry points besides the TUI: `--action open` (opens the plugin pane via the `herdr` CLI), `--store-secret <conn> <kind>` (secret on stdin, never argv)

Runtime env set by Herdr: `HERDR_PLUGIN_CONFIG_DIR`, `HERDR_WORKSPACE_ID`, `HERDR_PANE_ID`, `HERDR_BIN_PATH`.

## Architecture

- `app.rs` (the bulk): the `App` state machine — views, filters, forms, pickers, modals, hit-testing for mouse. Event loop is `App::run`.
- `ui.rs`: ratatui rendering of `App` state. `rich.rs`: Textile/Markdown → styled text (pulldown-cmark, syntect).
- `rm.rs`: Redmine REST client (ureq). `auth.rs`: OAuth authorization-code flow on a fixed loopback port (+ API-key mode). `cfg.rs`: saved Connections (TOML) and secrets in the OS keyring.
- `store.rs`: local SQLite (rusqlite) holding Associations between an Issue and an Agent session. `agent.rs`: shells out to the `herdr` CLI to list live agents/panes and send text. `context.rs`: builds the Context handed to an agent. `tree.rs`: project tree. `select.rs`: mouse text selection in the Detail pane (positions are wrapped-line/column of the content; `ui::detail` publishes the drawn lines to `App.dtext`; copy goes through `agent::copy` to pbcopy/wl-copy/xclip/xsel).
- Text search is a `subject ~` filter in `/issues.json` (`app::issue_params`); with `f[]` filters Redmine ignores the short params, so status and "mine" are restated as `f[]` there.

## Domain docs — read before changing behavior

`GLOSSARY.md` defines the vocabulary (Server, Connection, Association, Context, Refusal, …); use those terms exactly. `docs/domain-model.md` has the ownership rules and invariants; `docs/adr/` holds the non-obvious decisions; `docs/compat-matrix.md` records source-verified Redmine/Herdr API facts. Constraints that bite:

- Redmine OAuth apps are always confidential: client secret required, auth-code flow only, exact-match loopback redirect (ADR-0002). Redmine < 6.1 uses the API key.
- Agents get text only — never a Credential or Redmine write access; Issue text is wrapped as untrusted content (ADR-0005). Do not add an agent → Redmine path.
- Redmine is the source of truth: a write counts as done only when the reloaded Server copy shows it. Server Refusals are shown with the Server's reason, never hidden.
- Associations are local only, keyed by Agent session id, not pane (ADR-0004).
- Helpdesk/extension support is deferred; `email_note.json` cannot set To/CC/BCC, so never fake recipient fields (ADR-0003, compat-matrix).

## Agent skills

### Issue tracker

Issues and specs are local markdown files under `.scratch/<feature>/`. See `docs/agents/issue-tracker.md`.

### Triage labels

Default five-role vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context; the rules for reading `GLOSSARY.md` and `docs/adr/` are in `docs/agents/domain.md`, and the constraints that bite are under "Domain docs" above.
