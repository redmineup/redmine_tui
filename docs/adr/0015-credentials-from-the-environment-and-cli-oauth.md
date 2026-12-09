# Credentials come from the environment first, then the stored secret; OAuth is driven from the CLI

A headless host (container, CI, a runner that confines an Agent) has no OS keyring and no TUI. Three decisions make the CLI usable there without weakening the model of ADR-0005 (an Agent never receives a Credential).

**1. Secret sources and precedence: environment, then the store.** For each secret kind of a Connection the CLI reads a per-Connection environment variable first and falls back to the stored secret only when the variable is unset or empty. A non-empty variable is final: a wrong key in the environment fails with the Server's refusal, it is never papered over by an older keyring entry (the alternative, an explicit `--credentials env|keyring` flag, was rejected: one more switch, and in a runner the environment is already the thing the operator controls). Each kind is resolved on its own, so the client secret may come from the environment and the tokens from the store.

| Kind | Variable (per Connection) | Content |
|---|---|---|
| API key | `REDMINE_API_KEY_<NAME>` | the key |
| OAuth client secret | `REDMINE_OAUTH_CLIENT_SECRET_<NAME>` | the secret |
| OAuth tokens | `REDMINE_OAUTH_TOKENS_<NAME>` | the JSON the store holds (`{"access":..,"refresh":..,"expires_at":..}`), or a bare access token (no refresh) |

`<NAME>` is the Connection name upper-cased with every other character as `_`. There is deliberately no unsuffixed fallback for a saved Connection: one shared `REDMINE_API_KEY` would be sent to whichever Connection is selected, so two Servers could receive one key by accident. Two names that map to the same suffix (`a-b`, `a_b`) share variables; avoid that. The unsuffixed names (`REDMINE_API_KEY`, `REDMINE_OAUTH_CLIENT_SECRET`, `REDMINE_OAUTH_TOKENS`) belong to the env-only Connection alone.

**2. Env-only Connection.** `REDMINE_URL` defines a Connection named `env` that needs no `config.toml`: key from `REDMINE_API_KEY`; OAuth when `REDMINE_OAUTH_CLIENT_ID` is also set (`REDMINE_OAUTH_SCOPES`, `REDMINE_OAUTH_PORT` optional). When `REDMINE_URL` is set it is the default Connection (the operator set it on purpose); `--connection NAME` still selects a saved one. It is never saved (`connection use` cannot select it, config.toml is never written with it). The HTTPS rule is unchanged: plain http needs `REDMINE_ALLOW_HTTP=1` and a loopback host. There is no `--url` flag.

**3. Persisting tokens.** A refresh (on 401 or when the access token is about to expire) writes the new tokens to the store when they came from the store. Tokens that came from the environment are refreshed in memory for that process only and the CLI says so on stderr naming the variable (never a value): an environment variable cannot be rewritten by a child, and Redmine rotates refresh tokens, so the operator must update the variable. A refused refresh is `auth_failed` with "run 'auth login'".

**4. `auth login` / `auth logout`.** `auth login` runs the existing flow of ADR-0002 (confidential client, PKCE S256, fixed loopback port) without the TUI: it prints `Authorize at: <url>` to stderr, optionally opens a browser (`--no-browser` for a headless host), waits for the redirect on the loopback port (forward it with `ssh -L` from another machine) and stores the tokens in the store; result on stdout carries `expires_at` only. `auth logout` deletes the stored tokens (the client secret stays) and does not revoke them on the Server; tokens from the environment are reported (`env_tokens_set`) and not touched. Both need `connections.use` (operator, full), checked before any request, listener or file access, exactly like `--store-secret`; `auth status` stays read-only (`discovery`). A Redmine without `/oauth/authorize` (older than 6.1) is refused with `oauth_unsupported` (exit 10) and a pointer to the API key. Neither is a batch operation or available to an extension.

**5. Opt-in file store.** `REDMINE_TUI_SECRET_FILE=<path>` replaces the OS keyring for every stored secret (`--store-secret`, `auth login`, refresh, the TUI): a JSON map written 0600 (temp file then rename). Reason: `auth login` has to persist tokens somewhere, a headless host has no keyring, and the test stands must not read or write a developer's keychain. The keyring is never touched while it is set. The file is as protected as its directory and the process environment, no better; it is a convenience for hosts where the alternative is the environment, not a hardened store. Off by default; one `#[ignore]`d test (`keychain_round_trip`) covers the real keychain and is run by hand.

## Consequences

- Secrets never appear in argv (tokens/keys are variables or stdin), stdout, stderr, logs or error details; tests grep every output for the secret values. `auth status` shows the source (`env`/`keyring`), the variable name, expiry and whether a refresh is possible, never a value.
- The TUI and Herdr plugin are unchanged except that they also honour these variables and the file store (the same `Client` is used); nothing else about them moved.
- The Agent boundary is unchanged: an Agent that can read its own environment can read these variables, exactly as it could run `--store-secret` readers today. The runner must keep Credentials out of the Agent's environment (docs/security.md).
- Verified against the mock Redmine only; OAuth against a real Redmine 6.1 is not verified (docs/compat-matrix.md).

## Addendum: names

The OS keyring service is `redmine-tui` (it was `herdr-redmine`); reads fall back to the old service so stored secrets survive, writes use the new one. The product-level variables are `REDMINE_TUI_*` (`REDMINE_TUI_CONFIG_DIR`, `REDMINE_TUI_SECRET_FILE`, `REDMINE_TUI_PROFILE`); the `HERDR_*` ones are Herdr's own and are read only for the optional Herdr mode (ADR-0014).
