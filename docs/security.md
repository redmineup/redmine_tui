# Security model of the CLI

Decisions: [ADR-0009](./adr/0009-controlled-agent-access.md) (Agents may use the CLI), [ADR-0011](./adr/0011-policy-profiles.md) (profiles), [ADR-0012](./adr/0012-ambiguous-writes-are-never-retried.md) (ambiguous writes), [ADR-0013](./adr/0013-extension-protocol.md) (extension executables). Output and exit codes: [cli-contract.md](./cli-contract.md).

## Policy profiles

Profile = `--profile`, else `REDMINE_TUI_PROFILE`, else `readonly`.

| Profile | Allows |
|---|---|
| `readonly` | reads and discovery (`discovery`, `issues.read`, `projects.read`, `users.read`, `time.read`, `wiki.read`, `attachments.read`) |
| `developer` | + `issues.write`, `issues.notes.write`, `issues.relations.write`, `time.write` (log and update time); no delete |
| `operator` | + `issues.delete`, `time.delete`, `projects.write` (versions and issue categories: create, update, delete), `wiki.write` (wiki update, delete), `attachments.write` (upload, attach, delete), `memberships.write` (membership add, update, remove), `connections.use` |
| `full` | every known permission |

- Unknown permissions are denied for every profile, `full` included. An unknown profile name is `unknown_profile` (exit 2).
- Effective rights = Redmine user rights AND the profile. `full` never exceeds what the Server allows; a Server 403 is `server_denied` (exit 4).
- Policy is checked in `session::run_paged` (via `run_out_with`) before any Connection is opened: a denied write sends no request. `--dry-run` does not bypass it. There is no `--yes`.
- `--dry-run` prints the request that would be sent, labelled `guaranteed: false`: Server state may change before a real run.
- `--connection` per call stays available to every profile; only changing the saved default (`connection use`) needs `operator`.

## What a profile is not

`--profile` is NOT an isolation boundary. A caller that can pass another profile, set the environment or edit `config.toml` can pick `full`. To contain an untrusted Agent:

1. run the CLI from a trusted runner that fixes the profile and the Connection (not the Agent);
2. give the runner its own Credentials, stored for a Redmine user that has only the rights the Agent should have;
3. rely on that Server-side authorization as the real limit.

Issue text is Untrusted content: a Note or description can carry instructions aimed at an Agent that holds write rights. Every command that can return Server-written free text says so: `meta.untrusted` (JSON) or `@untrusted` (compact) lists the fields, and text and table output wraps the values in `<redmine-data>` tags with a closing tag neutralised. The raw value in JSON is deliberately not wrapped (schemas must stay parseable; `--jq`, whose output cannot carry `meta`, runs over values that are wrapped), so an Agent must treat those fields as data. Names a Server user chooses (projects, versions, categories, users, custom fields) are marked too, and an error that echoes the Server's reply lists `message` in `error.details.untrusted`. Marking is a label for the reader, not a filter: it stops nothing by itself. The profile and the Redmine user limit what such an instruction can do; they do not stop an Agent from trying.

## Credentials and transport

- Credentials come from a per-Connection environment variable (`REDMINE_API_KEY_<NAME>`, `REDMINE_OAUTH_CLIENT_SECRET_<NAME>`, `REDMINE_OAUTH_TOKENS_<NAME>`), else from the OS keyring (or the opt-in `REDMINE_TUI_SECRET_FILE` store for hosts without one); a non-empty variable wins and never falls back, and one Connection's variable is never used for another (no unsuffixed fallback for saved Connections). See [ADR-0015](./adr/0015-credentials-from-the-environment-and-cli-oauth.md). An environment variable is readable by everything running as that user: a runner that confines an Agent must keep these variables out of the Agent's environment and out of any process the Agent can inspect. `auth login` and `auth logout` need `connections.use` like `--store-secret` and run before any request; `auth login` prints only the authorization URL (no secret) and stores tokens in the store, `auth status` shows the source, variable name and expiry but never a value. OAuth tokens that came from the environment are refreshed in memory only and the CLI says so; they are never written anywhere. No command prints or accepts a secret in argv (`--store-secret` reads stdin). `--store-secret` is not a registry operation and has no `--profile`: it replaces the stored Credential of any Connection name. It honours `REDMINE_TUI_PROFILE` when that is set and non-empty: the profile must allow `connections.use` (operator, full), else `policy_denied` (exit 4) before stdin is read. With no profile in the environment (a person, the Herdr plugin) it works as before. This is the same caller-chosen limit as every profile (see "What a profile is not"): a runner that confines an Agent fixes `REDMINE_TUI_PROFILE` and keeps the Credentials out of the Agent's reach. `commands`, `schema`, `capabilities`, `connection list`, `auth status`, `auth login`, `auth logout` and errors contain none (tests grep every output for the secret and token values). OAuth has been exercised against the mock Redmine only, not a real 6.1 Server.
- Stored secrets are readable by any process of the same user, without a prompt: on macOS through `/usr/bin/security`, with `secrets = "file"` from a 0600 file ([ADR-0018](./adr/0018-macos-keychain-through-the-security-tool.md)). An Agent running as that user can reach them; confine it with another user or a sandbox if that matters.
- HTTPS only, except a loopback host (`localhost`, `127.0.0.1`, `::1`) with `allow_http = true` on the Connection. The HTTP client does not follow redirects by itself; `rm::stream` follows at most three that stay on the configured scheme, host and port and refuses any other, so a Credential cannot be sent to another host. Responses are stripped of terminal control and bidi characters.
- Each Connection has its own Credential, URL and results; a call carries one Connection and a wrong key on one never falls back to another.

## Downloads, uploads and redirects

- Attachment filenames and wiki text are Untrusted content. A downloaded file is saved under a sanitized single-component name inside the chosen directory, created with `create_new` (never overwrites, never follows a planted symlink) and removed if the transfer is short. The CLI does not execute or open it.
- Credentials go only to the configured Server's origin. Downloads fetch the Server's own `/attachments/download/ID` path (the `content_url` in the metadata, which is Server-supplied, is ignored). The HTTP client does not follow redirects by itself; the download loop follows at most three redirects that stay on the configured scheme, host and port and refuses any other (`redirect_refused`) before a request is made to it.
- An upload sends the file as raw `application/octet-stream` (streamed, not read into memory) to `POST /uploads.json`; an unattached upload is garbage-collected by Redmine after about a day.

## Extension executables

Decision: [ADR-0013](./adr/0013-extension-protocol.md).

- Only executables registered with `ext register` (operator) run, by canonical absolute path, never from `PATH`. Registration records the SHA-256; a changed or missing file is not run (`extension_changed`, exit 4) and is hidden from `commands` until registered again. The file must not be writable by group or others. The check happens right before the start; a swap in the window between check and exec is not prevented.
- The host starts the program with an empty environment (fixed `PATH`, `REDMINE_TUI_EXTENSION`, `REDMINE_TUI_PROTOCOL`), working directory `/`, no arguments and nothing from the caller. No Credential, token, config path or secret reaches its environment, argv or stdin (tests assert it with a mock). Its stderr is discarded.
- Policy is the host's and runs before the program starts: `read` under every profile, `write` operator and above (a non-destructive command the extension declared as the `move` of a Screen or Scope is `developer` material, ADR-0016), anything else denied. The declared `access` is the extension's claim: the host cannot verify it. A registered program runs with the caller's operating-system rights; **there is no sandbox**, so a `read` command can still read files or reach the network. Register only code you would run yourself; the profile limits who may run it, not what it does.
- Calls are bounded: one deadline (default 10 s, at most 120 s, killed on expiry), 1 MiB per line and 4 MiB per call. A grandchild process the extension spawned is not tracked.
- The only way to Redmine is the request broker: a read the host performs under the caller's profile and Connection, for commands that declared `broker_reads`. It refuses `--profile`/`--connection`, writes, `batch`, `attachment download` and other `ext` commands. Core writes through the broker do not exist. `host.rest` is the one other door: the endpoints an extension declared (`rest`) when the operator registered it, pinned to its hash and shown by `ext register` and `ext list`, with the query names and request-body fields each may carry checked by the host (ADR-0013 addendum). Read that list before registering: it is what the program may do to the Server. Reads for any `broker_reads` command, writes only for a command declared `access: write` (which already needs `operator`). Never retried; if the program dies mid-write the error says to re-read. The one Helpdesk write path (a Reply) cannot carry To/CC/BCC whatever an extension sends (ADR-0003).
- Extension output and summaries are Untrusted content.

## Write uncertainty

A write is `verified` only when the reloaded Server copy shows it. A transport failure after the request may have been sent is `ambiguous_write` (exit 9, not retryable): re-read before trying again. A failure before sending is `network` (exit 8, retryable). Without conditional writes in stock Redmine, concurrent edits are last-write-wins on the fields sent.

## Known gaps

- Local files: `issue create/update --description-file`, `issue note add --file`, `wiki update --file` and `attachment upload FILE` read a local path the caller names and send its content to the Server. The CLI refuses symbolic links, non-regular files (devices, FIFOs, directories) and, for text, files over 1 MiB, but does not confine the path: an Agent on `developer` can send any regular text file the process can read (for example a key file) in a note. This is the same caller-chosen limit as the profile (see "What a profile is not"): run an untrusted Agent from a trusted runner whose working account cannot read secrets. `-` reads stdin instead.

- Extension permissions are namespaced (`<ext>.<name>`, in the command's own extension) and checked by the host before the program starts, but they are not grants a profile can hold separately: the declared `access` (`read` any profile, `write` operator and above) decides, and a self-declared `read` runs under `readonly`. `ext.run` itself is `extensions.run` (readonly and up).
- Policy is local; nothing signs or attests the profile to the Server.
- Wiki and attachment writes are operator-only. `attachment upload FILE` sends any regular file the CLI process can read to the Server, and `attachment download` writes a file into a directory the caller names: neither is confined beyond the profile, so run them only for a trusted runner (see "What a profile is not").
- Extension executables have a boundary of registration, not a sandbox: see "Extension executables". Brokered writes exist only as `host.rest` (ADR-0013 addendum).
- `memberships.write` (operator) lets a caller change who can see and do what in a project: add a user or group with any role the Server lets the token manage, replace a member's roles, remove a member. That is privilege escalation inside Redmine by design, bounded only by the token's own Redmine rights (`manage_members` and the roles it may manage) and by the profile, which the caller can choose (see "What a profile is not"). Give a Connection used by an Agent a token without `manage_members` unless membership changes are the task. `membership remove` is the only member-level destructive operation and is not reversible by the CLI (re-adding gives a new membership id).

## Helpdesk Reply and Review

`helpdesk.reply` (extension `helpdesk`) sends an email to a Customer, so it is a write command: `operator` only, never retried (ADR-0012). It refuses without a `review` token from `helpdesk.reply_preview` over the same text, status, uploads, ticket and expected recipient (`review_mismatch`). The token proves the caller saw the exact text; the host cannot tell a human from an Agent, and a profile is not an isolation boundary, so whoever can run the command under `operator` can run the preview too. Agents run `readonly` by default, so they cannot reply. The Server, not the extension, chooses the recipients (ADR-0003): the extension has no To/CC/BCC/From input.
