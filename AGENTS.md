# AGENTS.md

This file provides guidance to coding agents when working with code in this repository.

## What this is

A Redmine client: one Rust binary, optionally run as a Herdr plugin (`herdr-plugin.toml`, id `bkv.redmine`), that is both a ratatui TUI (no arguments) to browse Redmine issues and hand them to coding agents in other Herdr panes, and a CLI (`redmine_tui <resource> <operation>`) that agents and scripts use to read and change issues. Herdr builds it with `cargo install --path . --root . --locked`, so the binary lands in `bin/redmine_tui` (gitignored, as is `target`).

## Commands

`cargo` is not on the agent shell's `PATH`: prepend `~/.rustup/toolchains/stable-aarch64-apple-darwin/bin`.

**Done** means `scripts/fmt-new.sh` (rustfmt on the CLI files only: the TUI files are not reformatted, so never run plain `cargo fmt`), `cargo clippy --all-targets -- -D warnings`, `cargo test` and `python3 scripts/smoke.py` pass (`scripts/stand/p0-gate.sh` runs all of them plus every stand and prints the A-F, I scenario table) AND `bin/` is rebuilt with `cargo install --path . --root . --locked`. No signing is needed: the keychain is reached through `/usr/bin/security` (ADR-0018). Herdr runs `bin/redmine_tui`, never `target/`, and a running pane keeps its old binary until reopened: tell the user to reopen it. A git pre-commit hook (`.githooks`, enabled with `git config core.hooksPath .githooks`) runs clippy and tests.

- Build: `cargo build` (smoke test expects `target/debug/redmine_tui`)
- Unit tests: `cargo test` (single: `cargo test <name>`); tests live inline in each module. `tests/cli.rs` runs the real binary against the mock Redmine (`scripts/stand/mock_redmine.py`), test names start with the spec scenario letter (`a_`..`f_`, `i_`, `p23_`); macOS only. Tests, stands, smoke and bench keep secrets in a per-run file store (`REDMINE_TUI_SECRET_FILE`, ADR-0015) and never touch the OS keychain; the one keychain test is `#[ignore]`d, run it by hand only
- Stands: `scripts/stand/p0-N.sh`, `p1-N.sh`, `p2-N.sh` print the real output of one ticket against the mock; `scripts/stand/shell.sh` is an interactive shell with a `redmine` alias.
- End-to-end smoke: `python3 scripts/smoke.py` — mock Redmine on localhost plus the real TUI in a pty (API-key auth through the file store).
- CLI: see `docs/cli.md` and `docs/cli-contract.md`; agents load `skills/redmine/SKILL.md`. Every operation lives in the registry (`ops::REGISTRY`) and needs a `Contract` in `discovery.rs`. Never run the binary without `REDMINE_TUI_CONFIG_DIR` pointing at a throwaway dir in tests or experiments: it would use the real Connections
- Other entry points: `--action open` (opens the plugin pane via the `herdr` CLI), `--store-secret <conn> <kind>` (secret on stdin, never argv)

Runtime env set by Herdr (only when it hosts the pane): `HERDR_WORKSPACE_ID`, `HERDR_PANE_ID`, `HERDR_BIN_PATH`.

**Two modes (ADR-0014).** The TUI runs in *Herdr mode* (inside a Herdr pane) or *standalone mode*. `herdr_env::detect` is the only place that decides: `HERDR_PANE_ID` and `HERDR_WORKSPACE_ID` both set and the `herdr` CLI reachable; `main` calls it once and passes the result to `App::new` as `App.herdr`. Never read `HERDR_*` elsewhere to gate a feature. Standalone hides everything agent-related (3 Agents section, `g`, `a`, their footer hints, Help entries, mouse targets), never runs the `herdr` binary. The config dir is the same in both modes and for the CLI: `REDMINE_TUI_CONFIG_DIR`, else `~/.config/redmine-tui` (`cfg::dir`); Herdr's `HERDR_PLUGIN_CONFIG_DIR` is ignored and Herdr is never asked. Keyring service is `redmine-tui` (reads fall back to the old `herdr-redmine`). A new agent feature must be gated on `App.herdr`, in key handling and in rendering/hit-testing. Stand `scripts/stand/p2-1.sh` shows both modes; `scripts/stand/p2-gate.sh` runs everything (P1 gate plus the P2 stands).

## Branches and CI

On GitHub: `feature/<name>` and `fix/<name>` branch from `dev` and return to it by pull request; `dev` goes to `master` (default) by pull request. `.github/workflows/ci.yml` runs on every pull request to `dev` or `master` and on pushes to `master`: fmt, clippy, tests, smoke and all stands on macOS; clippy, unit tests and smoke on Linux. A new stand named `p<N>-<N>.sh` is picked up by itself.

## Architecture

- `app.rs` (the bulk): the `App` state machine — views, filters, forms, pickers, modals, hit-testing for mouse. Event loop is `App::run`.
- `ui.rs`: ratatui rendering of `App` state. A bottom-bar hint whose key cannot act now is hidden by `ui::usable`. `popup.rs`: the frame every modal is drawn in; `help.rs`: the Help modal; a new or changed key goes into its `SECTIONS`. `theme.rs`: every TUI color (Herdr's Catppuccin Mocha); take colors from it, not `Color::` literals (exceptions: syntax highlighting, the lightgreen Board color). `rich.rs`: Textile/Markdown → styled text (pulldown-cmark, syntect).
- `proxy.rs`: every HTTP client is built by `proxy::agent(url)` (`HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`, `NO_PROXY`, loopback always direct); never `ureq::AgentBuilder::new()`.
- `jobs.rs`: background reads (ADR-0019). A read goes through `App::read` or `pick_later` and applies its result on the main loop; never call the Server for a read on the UI thread. Writes stay blocking (`reload_now`).
- `rm.rs`: Redmine REST client (ureq). `auth.rs`: OAuth authorization-code flow on a loopback port, and which scopes to ask for (ADR-0017) (+ API-key mode). `cfg.rs`: saved Connections (TOML) and secrets in the OS keyring.
- `conns.rs`, `conns_ui.rs`: the Connections popup (`C`), a layer under the modals (`App.conns`), its background Connection status checks and the Granted scopes viewer. The module table in `conns.rs` only labels scopes; never grant or infer from it.
- `store.rs`: local SQLite (rusqlite) holding Associations between an Issue and an Agent session. `agent.rs`: shells out to the `herdr` CLI to list live agents/panes and send text. `context.rs`: builds the Context handed to an agent. `tree.rs`: project tree. `select.rs`: mouse text selection in the Detail pane (positions are wrapped-line/column of the content; `ui::detail` publishes the drawn lines to `App.dtext`; copy goes through `agent::copy` to pbcopy/wl-copy/xclip/xsel).
- CLI layers (ADR-0008): `cli.rs` parses and prints; `session.rs` picks the Connection, resolves the Profile and checks `policy.rs` before any network; `ops.rs` holds `Request`/`Error`/`REGISTRY` (no Ratatui, no printing); `reads.rs` and `writes.rs` execute over the `Api`/`WriteApi` seam; `output.rs` does projection, paging, budget and the formats; `discovery.rs` builds `commands`/`schema`/`capabilities`. The TUI (`app.rs`) does not use these, except for extension Screens, Scopes and Moves (below).
- `ext.rs`: CLI extension executables (registered by path, hashed, JSON-lines protocol, scrubbed env, read-only broker; ADR-0013). The core knows no extension by name: an extension declares its commands, `caveats` and its `host.rest` endpoints itself (`rest` in its `commands` answer, recorded at registration); never add an extension's name, path or endpoint to `src/`. Shipped extensions and their docs: `extensions/<name>/`. `session::run_paged` hands `ext` requests to it and `commands`/`schema`/`capabilities` through `ext::discover`. The TUI reaches it only through `screens.rs` (ADR-0016): `screens::call` is the one place that builds an `ExtRun` for the TUI (reads under `readonly`, a declared Move under `developer`, `REDMINE_TUI_PROFILE` overrides); never spawn the binary, never run an extension command from `app.rs` directly.
- `screens.rs`, `screens_ui.rs`: what extensions declare as `screens` (a `board` or a `series`), `scopes` (a named set of a Project's Issues, narrows the list through its Server `f[]` filter) and `move` commands, parsed and drawn generically (ratatui blocks and the Braille chart). They must stay free of any extension's name, path or endpoint. Server text in them is data: `screens::text` strips control characters. Keys: `S` Scope, `B` Screens (gated on `App.ui_scopes`/`App.ui_screens`, so absent when nothing is declared); a Move runs without a confirmation and a card changes column only when the answer is `verified` (ADR-0016).
- Text search is a `subject ~` filter in `/issues.json` (`app::issue_params`); with `f[]` filters Redmine ignores the short params, so status and "mine" are restated as `f[]` there.

## Domain docs — read before changing behavior

`GLOSSARY.md` defines the vocabulary (Server, Connection, Association, Context, Refusal, …); use those terms exactly. `docs/domain-model.md` has the ownership rules and invariants; `docs/adr/` holds the non-obvious decisions; `docs/compat-matrix.md` records source-verified Redmine/Herdr API facts. Constraints that bite:

- Redmine OAuth apps are always confidential: auth-code flow only, loopback redirect (ADR-0002); scopes are found out at login, never a default list (ADR-0017). Redmine < 6.1 uses the API key.
- Agents never get a Credential; they may use the CLI under a policy profile, `readonly` by default (ADR-0009, supersedes ADR-0005); Issue text stays wrapped as untrusted content. Policy is checked before any request and `--dry-run` never bypasses it; do not add a bypass flag. A profile is not an isolation boundary (`docs/security.md`).
- A write is never retried after an unanswered request (ADR-0012); `verified` comes only from a reload.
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
