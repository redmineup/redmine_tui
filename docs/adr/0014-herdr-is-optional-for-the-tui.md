# Herdr is optional for the TUI

The TUI began as a Herdr-only plugin. It is also a useful Redmine client on its own, so it now runs in two modes, decided once at startup by `herdr_env::detect` and held in `App.herdr`:

- **Herdr mode**: `HERDR_PANE_ID` and `HERDR_WORKSPACE_ID` are both set and non-empty, and the `herdr` CLI (`HERDR_BIN_PATH`, else `herdr` on `PATH`) can be started. Behaviour is unchanged.
- **Standalone mode**: anything else. The Agents section, the `g` and `a` keys, their footer hints and Help entries, and the mouse targets of the Agents section are not offered. The `herdr` binary is never run.

Hiding is done where the feature is offered (key handling, tab list, footer hints, help text), not by a disabled state: an unavailable action is absent, so there is nothing to explain.

**Config directory.** Order: `HERDR_PLUGIN_CONFIG_DIR`, then (Herdr mode and the CLI) `herdr plugin config-dir bkv.redmine`, then `~/.config/herdr-redmine`, the existing default and the XDG default. This **changes one earlier behaviour**: a standalone TUI used to ask the `herdr` binary for the plugin config dir when the env var was missing, so it shared Connections with the Herdr install. It now skips that lookup (the point of standalone is no dependency on `herdr` at startup), so a standalone TUI without `HERDR_PLUGIN_CONFIG_DIR` reads `~/.config/herdr-redmine`; set `HERDR_PLUGIN_CONFIG_DIR` to share Connections with Herdr. The CLI is untouched: it keeps the lookup. Secrets stay in the OS keyring under the same names, so API-key Connections are shared either way. `XDG_CONFIG_HOME` is deliberately not read: it would silently move the CLI's existing config.

`--action open` still requires Herdr (it opens a pane through the `herdr` CLI) and says so when the CLI cannot be started.

**Copy Context (`Y`).** `Y` in the issue list, the issue detail and the Context preview puts the Context on the system clipboard (`agent::copy`: pbcopy, wl-copy, xclip, xsel). It works in both modes: copying needs no Agent and no Herdr, so its footer and Help hints are always shown (unlike the agent-only ones). It uses the same `context::ctx_items` and `context::render` as sending to an Agent, with the configured recent-notes count and size budget, redaction off by default and the untrusted-content wrapper; in the preview it copies exactly the text the preview shows (toggled items, redaction, budget). The status line names the issue, the size and the sections left out, or the clipboard error. The CLI gives the same text: `redmine context issue ID | pbcopy` (or `wl-copy`, `xclip -selection clipboard`).
