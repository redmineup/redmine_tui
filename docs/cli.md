# Using the CLI

`redmine_tui` (`cargo install --path . --root . --locked` gives `bin/redmine_tui`, `cargo build` gives `target/debug/redmine_tui`; Herdr builds the same binary when it hosts the plugin) reads and changes Redmine issues without raw REST calls. Exact output shapes and exit codes: [cli-contract.md](./cli-contract.md). Safety model: [security.md](./security.md). An Agent should load [skills/redmine/SKILL.md](../skills/redmine/SKILL.md) instead.

## Setup

The CLI reuses the TUI's Connections (`config.toml` in the config dir `REDMINE_TUI_CONFIG_DIR`, else `~/.config/redmine-tui`; the TUI uses the same dir in every mode, see [ADR-0014](./adr/0014-herdr-is-optional-for-the-tui.md)) and the OS keyring for secrets, unless the environment supplies them (below). A Connection is created in the TUI, or by hand for an API key:

```sh
printf %s "$KEY" | redmine_tui --store-secret work api_key   # secret on stdin, never argv
redmine_tui connection list
redmine_tui --connection work auth status
```

### Headless: credentials from the environment, OAuth login without the TUI

No keyring and no TUI needed ([ADR-0015](./adr/0015-credentials-from-the-environment-and-cli-oauth.md)). A secret is taken from a per-Connection variable first, else from the stored one; `<NAME>` is the Connection name upper-cased, other characters as `_` (`work` gives `REDMINE_API_KEY_WORK`):

| Variable | Used for |
|---|---|
| `REDMINE_API_KEY_<NAME>` | API key |
| `REDMINE_OAUTH_OOB` | `1`: the env-only Connection uses the out-of-band redirect `urn:ietf:wg:oauth:2.0:oob` (paste the code; see `auth login`) |
| `REDMINE_OAUTH_PASSIVE` | `1`: login starts from the Redmine application page (its Authorize button); no browser is opened, no `state`/PKCE is sent. With the loopback redirect the port takes the redirect; with `OOB=1` the shown `Authorization code:` is pasted |
| `REDMINE_OAUTH_CLIENT_SECRET_<NAME>` | OAuth client secret (optional: omit it for a non-confidential app) |
| `REDMINE_OAUTH_TOKENS_<NAME>` | OAuth tokens: the stored JSON `{"access":..,"refresh":..,"expires_at":..}` or a bare access token |
| `REDMINE_URL` (+ `REDMINE_API_KEY`, or `REDMINE_OAUTH_CLIENT_ID` + the two OAuth variables without suffix) | env-only Connection named `env`, no config file; the default while `REDMINE_URL` is set. `REDMINE_ALLOW_HTTP=1` for a plain-http loopback Server |
| `REDMINE_OAUTH_SCOPES` | fixed scope list of the env-only Connection (unset: automatic) |
| `REDMINE_TUI_SECRET_FILE` | path of a 0600 JSON file used instead of the OS keyring for stored secrets (headless hosts, test stands) |

```sh
REDMINE_URL=https://redmine.example.com REDMINE_API_KEY=... redmine_tui issue list
export REDMINE_OAUTH_CLIENT_SECRET_WORK=...                          # never on a command line
redmine_tui --profile operator --connection work auth login --no-browser   # prints "Authorize at: <url>" on stderr; open it, approve; the loopback port receives the redirect
printf '%s\n' "$SECRET" | redmine_tui --profile operator connection add work --url https://redmine.example.com --client-id UID --secret-stdin   # save and log in
redmine_tui --profile operator --connection work auth login --oob                    # paste the code Redmine shows; the application needs the redirect URI urn:ietf:wg:oauth:2.0:oob
redmine_tui --profile operator --connection work auth login --app-page               # administrators: press Authorize on the application page
redmine_tui --profile operator --connection work auth login --scopes "view_issues log_time"   # a fixed list, remembered; `--scopes auto` drops it
redmine_tui --connection work auth status                          # source, expiry, refreshable; never a value
redmine_tui --profile operator --connection work auth logout       # deletes the stored tokens (not revoked on the Server)
```

`auth login` and `auth logout` need the `operator` profile (`connections.use`, like `--store-secret`), checked before anything is contacted; `auth status` works under `readonly`. A 401 or an expiring access token refreshes headless; new tokens are saved where the old ones came from (the store). Tokens supplied by `REDMINE_OAUTH_TOKENS_<NAME>` are refreshed in memory only and a note on stderr says to update the variable. Redmine older than 6.1 has no OAuth: `auth login` answers `oauth_unsupported` (exit 10); use an API key. Not verified against a real Redmine 6.1, only the mock.

Scopes need not be named ([ADR-0017](./adr/0017-oauth-scopes-are-found-out-at-login.md)). A Server that narrows the request itself (it publishes `/.well-known/oauth-authorization-server` with its own authorization endpoint) grants what the application has, except `admin`. Any other Redmine does not tell: `auth login` answers `scopes_unknown` (exit 10), and you use `--app-page` or `--scopes`. The granted scopes are in the login result and in `auth status` (`credentials.scopes`). After the application got new scopes, log in again.

Every command takes `--connection NAME`; without it the active Connection is used (`connection use NAME` changes it and needs the `operator` profile). Connections never share issues, caches or credentials: issue #5 on two Servers is two different issues.

Behind a proxy, the TUI and the CLI read `HTTPS_PROXY` (`HTTP_PROXY` for plain http), else `ALL_PROXY`, in either case, and skip the hosts in `NO_PROXY`; loopback is always direct. Only HTTP proxies: a `socks5://` value is passed over.

## Reading

```sh
redmine_tui commands --resource issue
redmine_tui schema issue.update
redmine_tui issue list --project development --status open --assignee @me --fields id,subject,status --format compact
redmine_tui issue get 45997 --view standard
redmine_tui issue get 45997 --section notes --last 5
redmine_tui issue search "printer" --limit 10
redmine_tui search all "printer" --type wiki_pages
redmine_tui project list | status list | tracker list | priority list | query list
```

`issue list` defaults to open issues and always states its filters explicitly (Redmine otherwise ignores short parameters once `f[]` filters are present). `--query ID` runs a saved query alone; combining it with another filter is exit 10, because the REST API cannot read a query's criteria. `--cf ID=VALUE` needs the custom-field list, which only administrators can read; otherwise exit 10 rather than a silently ignored filter.

## Writing

Writes need a profile above `readonly` (see [security.md](./security.md)):

```sh
export REDMINE_TUI_PROFILE=developer
redmine_tui issue update 45997 --status Resolved --assignee @me
redmine_tui issue create --project development --subject "Example" --description-file description.md
redmine_tui issue note add 45997 --file note.md          # or text as the argument, `-` for stdin
redmine_tui issue relation add 45997 --target 46001 --type blocks
redmine_tui --dry-run issue update 45997 --subject "New"   # preview only, not a guarantee
redmine_tui --profile operator issue delete 45997
```

### Custom fields

A custom field is addressed by its numeric id, never by name.

* **Find the id.** `issue get ID --section custom_fields` lists `{id, name, value}` of the fields that have a value on that issue (empty ones are left out to save tokens, so the id of a field that is still empty is not there: take it from another issue that has it, or ask an administrator, who can run `field list`; for a non-administrator this is the only read: `field list` reads `/custom_fields.json`, which only administrators may). Only fields that the issue's tracker and project use, and that your role may see, are there.
* **Set.** `--cf ID=VALUE` on `issue create` and `issue update`, repeatable (`--custom-field` is an alias): `issue update 45997 --cf 98=https://example.com/pr/1 --cf 12=High`. Nothing else is touched.
* **Several values** (a multi-value list or key/value field): repeat the same id, `--cf 7=a --cf 7=b`. Values are compared as sets when `verified` is decided.
* **Clear.** An empty value: `--cf 98=`.
* **Value forms.** Text as is; dates `YYYY-MM-DD`; booleans `1` or `0`; a list field takes the stored value (the id for user, version and similar fields, the exact text for a plain list). A value the field refuses (a URL format, a list value that is not allowed) is `rejected_by_server` with the Server's reason, and nothing else in the same call is saved.
* **A note in the same call.** `issue note add` takes no `--cf`. To change a field and leave a note, run `issue update ... --cf` and then `issue note add`: they are two journals.
* **Filter.** `issue list --cf ID=VALUE` needs administrator rights (see Reading).
* **Plugin data** (story points, sprint, tags, checklists) is not a custom field and is not in `issue get`: use the extension's own commands (`ext list`).

Read `verified` in the result. On exit 9 the write may or may not have happened: `issue get` it before trying again.

## Time, versions, categories

```sh
redmine_tui time list --user @me --from 2026-03-01 --to 2026-03-31 --fields id,issue.id,hours,spent_on,comments --format compact
redmine_tui time summary --project development --from 2026-03-01 --to 2026-03-31 --by user     # pages through every entry; check meta.complete
redmine_tui time activity list
redmine_tui --profile developer time log --issue 45997 --hours 1.5 --activity Development --date 2026-03-02 --comments "fix"
redmine_tui --profile developer time update 5001 --hours 2
redmine_tui --profile operator time delete 5001
redmine_tui version list --project development
redmine_tui version get 2.0 --project development        # a number is an id; a name needs --project
redmine_tui --profile operator version create --project development --name 3.0 --due 2026-09-01 --status open
redmine_tui --profile operator version update 3.0 --project development --due none
redmine_tui category list --project development
redmine_tui --profile operator category create --project development --name Docs --assignee "Ann Lee"
redmine_tui --profile operator category delete UI --project development --reassign-to API
```

Time `--user NAME` outside a project needs Redmine administrator rights (it uses `/users.json`); use `@me` or an id otherwise. `time summary` says when it is incomplete (`meta.complete=false`); raise `--max-entries` or narrow the filters. Version and category writes need the `operator` profile.

## Wiki and attachments

```sh
redmine_tui wiki list --project development --format compact
redmine_tui wiki get Home --project development --fields version,text      # raw source + the version to guard with
redmine_tui wiki get Home --project development --version 2                  # an older version
redmine_tui --profile operator wiki update Home --project development --file home.textile --version 7 --comments "fix typo"
redmine_tui --profile operator wiki update NewPage --project development --file new.md --create
redmine_tui --profile operator wiki delete OldPage --project development
redmine_tui attachment get 31
redmine_tui attachment download 31 --dir ./downloads                         # sanitized name, never overwrites
redmine_tui --profile operator attachment upload ./log.txt --issue 45997 --description "server log"
redmine_tui --profile operator attachment upload ./log.txt                   # token only; attach it later
redmine_tui --profile operator attachment attach 45997 --token 41.0123abcd
redmine_tui --profile operator attachment delete 31
```

A wiki update always names its guard (`--version N`, `--create` or `--overwrite`); a stale `--version` is exit 7 and nothing is written. The text is sent and returned exactly as stored, with no Textile/Markdown conversion. `attachment upload --issue` reports `uploaded` and `associated` separately; check `associated`. Wiki and attachment writes need the `operator` profile.

## Memberships and roles

```sh
redmine_tui role list --format compact                                       # roles that can be given
redmine_tui role get Developer                                               # permissions of one role
redmine_tui membership list --project development --format compact          # users and groups, with roles
redmine_tui membership get "Ann Lee" --project development                   # by exact name; or by membership id: membership get 12
redmine_tui --profile operator membership add --project development --user 8 --role Developer --role Reporter
redmine_tui --profile operator membership update 12 --role Manager           # REPLACES the whole set
redmine_tui --profile operator membership update 12 --add-role Reporter --remove-role Developer
redmine_tui --profile operator --dry-run membership update 12 --role Manager # before/after preview, sends nothing
redmine_tui --profile operator membership remove 12
```

`MEMBER` is the membership id (the `id` in `membership list`, not the user id), or an exact member name with `--project`. `membership update --role` replaces the whole role set; `--add-role` and `--remove-role` change the current set instead, and the two forms cannot be mixed. Results show `before` and `after` (the reloaded roles) and `verified`: Redmine silently ignores roles the token may not manage, which shows up as `verified:false` with `mismatched:["roles"]`. A user is an id, `@me`, or a name; `users.json` is administrator-only, so a name works only for an administrator or someone already in the project, otherwise `user_lookup_unavailable` (exit 4): pass the id. A group is a member like a user (`principal.type:"group"`; add it by its id); roles a user inherits from a group are flagged `inherited:true` and cannot be removed from the user's own membership. Reads need nothing beyond `readonly`; add, update and remove need `operator` (`memberships.write`).

## Delta and batch

```sh
redmine_tui issue changes 45997 --since 2026-11-10T12:00:00Z                 # journals created or edited at or after (inclusive), oldest first
redmine_tui issue changes 45997 --after-journal 7703 --limit 50             # exactly-once: feed back next_cursor.after_journal
redmine_tui issue list --project development --updated-since 2026-11-10T12:00:00Z --fields id,subject,status,updated_on --format compact
redmine_tui batch --input operations.json                                    # or --input - ; read operations only
```

`operations.json` is `[{"id":"a","args":["issue","get","45997","--section","notes","--last","3"]},{"id":"b","args":["project","list"]}]`: each `args` is an ordinary command line. Results come back in input order, each with its own `ok`, `result` or `error`; any failed item makes the exit code 11 (the results are still on stdout, `partial_failure` on stderr lists the failed indexes). Writes in a batch are refused per item (`write_not_allowed`), `--concurrency` (default 4, max 8) and `--max-requests` (default 200) bound the load, and there is no atomicity or snapshot across items.

`issue changes` and `--updated-since` are deltas over what Redmine shows you, not change capture: deleted issues, private notes and details you may not see, and unjournaled changes are invisible, and a journal id gap means nothing. Prefer `--after-journal` for exactly-once; `--since` is inclusive and may repeat the boundary journal, so dedupe by `id`.

## Context for an agent

```sh
redmine_tui context issue 45997 --preset coding --max-notes 5 --max-output-chars 8000
redmine_tui context issue 45997 --include description,notes,relations --format text   # the document itself, not JSON
```

`context issue ID` builds the text you hand to an agent from one Issue read (one request): the subject and metadata, the description, the newest notes, relations and children, and (for `review`/`full`) attachment names. No LLM, no clock, no randomness: the same Server data gives the same bytes (notes are ordered by creation time and journal id, never by the Server's order). Presets: `minimal` (metadata and description), `coding` (default: plus the newest 5 notes and relations), `review` (plus attachments, newest 10 notes), `full` (everything, all notes); `--include metadata,description,notes,relations,attachments` replaces the preset's list and `--max-notes N` its note count. `--max-output-chars` (default 8000) bounds the document in `data.text`: whole old notes and lines are dropped, the newest notes are kept first, only a description can be cut (visibly). Everything between `<redmine-data>` tags is Untrusted content; a closing tag inside it is neutralised. E-mail addresses and phone numbers are redacted unless `--no-redact`. The document never contains a Credential.

What was left out is in the result: `sections.notes` is `{total, returned, complete, omitted, by_max_notes, by_budget}`, a cut section makes `meta.complete` false (`--strict`: exit 13), and the document ends with an `(Omitted from this context: ...)` line. `not_included` lists sections the preset left out on purpose. With `--format text` (the default on a terminal) the document is printed as is. A read: needs only `readonly`, works in a batch.

How much this saves against the raw API is measured, not assumed: `docs/benchmarks.md`, reproduced with `python3 scripts/bench/bench.py`.

## Extensions

The core knows no extension by name. An extension executable (ADR-0013) is registered by absolute path and **declares everything about itself** when it is registered: its commands (`<name>.<op>`, with inputs and `caveats`, its own help), and the Redmine endpoints it needs from the host (`rest`: method, path, the query names and request-body fields it may send). Until it is registered its commands do not exist in `commands`, `schema` or `--help`; once registered they do, and `schema <command>` carries the extension's own caveats. `ext register` prints the `rest` scope it declared (`ext list` shows it later): that is what the program may do to the Server, so read it before you approve; it is pinned to the executable's hash and a changed file is not run until it is registered again. Nothing outside that declaration is reachable, whatever the program asks for; the host also refuses `key`, `api_key`, `_method`, `format`, `callback` and paths that do not end in `.json`.

```sh
redmine_tui --profile operator ext register NAME /absolute/path/to/executable
redmine_tui ext list                    # status, commands, rest
redmine_tui commands --resource NAME
redmine_tui schema NAME.operation
redmine_tui ext run NAME.operation --args '{"id":1}'
```

To write your own, see [extensions.md](./extensions.md). Extensions shipped in this repository live in `extensions/<name>/`, each with its own README (what it does, its commands, its limits). Writes of an extension need `operator`. Tests: `tests/ext_*.rs`.

## Stands and the gate

`scripts/stand/p0-N.sh` and `p1-N.sh` start a mock Redmine, run the commands of one ticket against it and print the real output. `scripts/stand/shell.sh` opens a shell with a `redmine` alias against the same mock. `scripts/stand/p0-gate.sh` is the P0 release gate (fmt, clippy, `cargo test` including `tests/cli.rs`, `smoke.py`, every stand) and ends with a PASS/FAIL table for acceptance scenarios A-F and I. `scripts/stand/p1-gate.sh` runs the same checks plus the P1 stands (`p1-1.sh`: time entries, versions, categories; `p1-2.sh`: wiki pages and attachments; `p1-3.sh`: memberships and roles; `p1-4.sh`: delta boundaries and the 20-operation batch of scenario G; `p1-5.sh`: deterministic context of scenario H and a short benchmark run; `p1-6.sh`: extension protocol, scenario J) and prints a PASS/FAIL table for acceptance scenarios G, H and J. macOS only, because API keys go through the keychain.

## Not built yet

An extension for the Agile plugin.
