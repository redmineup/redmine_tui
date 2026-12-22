# Stage 0 compatibility matrix (read-only, source-verified)

Sources: redmine_6 (6.1.5, Doorkeeper 5.8.2), /Users/bkv/dev/plugins/*, herdr 0.9.5. Items marked LIVE need a real server probe.

## Auth
| Finding | Consequence |
|---|---|
| Doorkeeper `grant_flows ['authorization_code']` only (config/initializers/30-redmine.rb) | Auth code flow only. No device/password flow. |
| Every Redmine OAuth app is **confidential** (redmineup_agent README; admin form has no public toggle) | A client secret is needed, unless the application was made non-confidential in the database (ADR-0002). "Public client + PKCE" is not available. Send PKCE S256 anyway (Doorkeeper 5.8 supports it) as well. Spec §2.1 public-client path = dropped. |
| `force_ssl_in_redirect_uri` exempts localhost/127.0.0.1 | `http://127.0.0.1:<port>/callback` loopback works. Doorkeeper 5.8 ignores the port of a loopback IP (`URIChecker.matches?`, RFC 8252), so only host and path must match; `localhost` needs the exact port. |
| Scopes = Redmine permission names (+`admin`), `enforce_configured_scopes` | One requested scope the application lacks refuses the whole request (`ScopeChecker`), rendered on Redmine's page (`handle_auth_errors` is `:render`); no scope gives only public permissions. The application's list is visible to administrators only, but the token response names the granted ones. See ADR-0017. |
| redmineup_agent publishes `/.well-known/oauth-authorization-server`; its `/mcp/authorize` intersects the requested scopes with the application's | Used for the automatic scopes. Metadata seen live on redmineup.com; the login through it is not verified. |
| Tokens hashed server-side | Refresh token expiry/rotation: LIVE (not in config; check `use_refresh_token`). |
| Redmine <6.1 | API key header `X-Redmine-API-Key`. |

## Helpdesk (redmine_contacts_helpdesk)
| Finding | Consequence |
|---|---|
| `GET /helpdesk_tickets/:id.json` → `render_api_helpdesk_ticket`: from/to/cc_address, source, is_incoming, contact, `journal_messages` (only with `include=journal_messages`), each with from/to/cc/**bcc**_address, is_incoming, journal_id, message_file; plus `journals` | Timeline classification: journal with matching `journal_messages.journal_id` → Incoming/Outgoing by `is_incoming`; journal without → Internal note / Change. Spec §3.1 satisfied. |
| `POST /helpdesk/email_note.json` reads only `message[issue_id,content,status_id]` + `attachments`/`issue[uploads]` | **To/CC/BCC cannot be set.** Recipients come from the contact / existing journal_message. Needs server enhancement or composer limited to body+attachments+status. Risk #2 confirmed. Never fake To/CC/BCC fields. |
| email_note needs `send_response` permission; returns 201 + ticket, or `render_api_errors` when mail failed | Failure vs success distinguishable; ambiguous timeout (60s `Timeout` in send_note) must be treated as unknown → re-fetch ticket, check journal_messages before any retry. |
| `message[status_id]` lets the reply change status | Confirmation must show status change (spec §3.2). |
| Internal note = standard `PUT /issues/:id.json` `notes` + `private_notes` | No email. Verify LIVE that no mail leaves for contact-linked issues. |

## Checklists (redmine_checklists)
| Finding | Consequence |
|---|---|
| `GET /issues/:id/checklists.json`: id, subject, is_done, position, is_section | Read OK, ordered by position. |
| `PUT /checklists/:id.json` (update; `accept_api_auth`, needs `edit_checklists`) and `PUT /checklists/:id/done` (`done_checklists`, `is_done=true|false`) | `/done` is not in `accept_api_auth` and only answers js/html (`ChecklistsController#done`), so REST cannot reach it. The extension toggles with `PUT /checklists/:id.json` and a body of only `{checklist:{is_done}}`: other attributes untouched, but `edit_checklists` is required. |
| 404 = plugin absent; 403 = unauthorized | Capability probe per spec §7. |

## Tags (redmineup_tags)
| Finding | Consequence |
|---|---|
| `TagsController` has api index/show/create/update/destroy/merge — tag *catalog*, no per-issue endpoint found | Issue tags: source-verified (redmineup_tags): `tag_list`/`add_tag_list`/`remove_tag_list` are accepted on `PUT /issues/:id.json`, but no JSON view returns them, so the Tags extension has no per-issue command (needs a core `--tag-list` on `issue update`). Not LIVE-checked. Old note: manual fallback needed if not. |

## GitLab (redmineup_gitlab)
| Finding | Consequence |
|---|---|
| Field format string `gitlab_merge_request`; webhook controller finds fields via `CustomField.where(field_format:)` | Non-admin `GET /issues/:id.json` custom_fields give name/id/value only; format likely absent → **manual field-id mapping in connection config** (risk #3). Auto-detect fallback: value looks like `group/project!123` path or `.../merge_requests/N` URL. LIVE confirm. |
| Plugin stores GitLab token per field | Herdr must use own `glab` auth; never reuse. |

## Herdr (0.9.5)
| Finding | Consequence |
|---|---|
| Manifest: panes (split/tab/zoomed/overlay), actions, events; commands resolve against plugin root | Same layout as herdr-reviewr. |
| Env in every pane: HERDR_PANE_ID / WORKSPACE_ID / TAB_ID / SOCKET_PATH; `herdr plugin config-dir <id>` | Workspace-scoped state keyed by HERDR_WORKSPACE_ID. |
| `herdr agent {list,get,start,prompt,wait,read,focus}`, `pane split/run/send-text`, `pane report-agent-session` | Start/prompt/attach agents without core changes. |
| **Persisted `agent_session = {source, agent, kind:"id", value:<uuid>}` per pane in session.json** | **Durable agent identity exists** (Claude session uuid). Store `(agent, value)` in association; pane id only as cache. Relink when `agent list` has no match. Risk #4 mostly resolved; LIVE: verify after full herdr restart that value is unchanged and `agent list` exposes it. |
| `herdr` server socket API (`herdr api`, subscriptions per reviewr notes) | Prefer CLI for MVP; socket later. |

## Toolchain
- `cargo` missing; `rustup` at /opt/homebrew/bin. Need `rustup default stable`. Reviewr pins via rust-toolchain.toml.

## Open LIVE checks (need a server; read-only GETs only)
1. Refresh-token behaviour / expiry. 2. Tags on issue API (source-verified: write-only, see the Tags section). 3. gitlab MR custom field shape. 4. internal note on helpdesk ticket sends no mail (needs write; skipped for MVP, covered by test later). 5. `agent list` identity after herdr restart.

## Decisions taken in Stage 1 (Rust)
- OAuth: confidential client only (client ID + secret), PKCE S256 sent anyway, loopback `http://127.0.0.1:<port>/callback` (default 53682).
- Reply composer ships WITHOUT To/CC/BCC: body, attachments, optional status; review screen states recipients are server-resolved. Needs `Y` to send.
- Agent identity = herdr `agent_session.value`; pane id is only a cache. Missing session → shown "unavailable", relink with `l`.
- Credentials: OS store via `keyring`; presence cached, never queried per frame. `--store-secret <conn> <kind>` reads the secret from stdin.
- Tested: `cargo test` (timeline direction, sanitising, context/redaction/budget, association persistence) and `scripts/smoke.py` (mock Redmine+Helpdesk, real TUI in a pty, API-key auth).
- NOT yet tested live: OAuth against a real Redmine 6.1, `herdr plugin link`/open action, agent start/prompt/relink against real panes, attachment upload/download, email_note with attachments.

## Core read (P0-4, source-verified against redmine_6 6.1.5)
| Finding | Consequence |
|---|---|
| `GET /issues.json` with any `f[]` ignores the short params (`status_id`, `assigned_to_id`, ...); no status filter means open only | The CLI always sends status, assignee, tracker, priority, parent, date and custom field filters as `f[]`/`op[]`/`v[][]`, with an explicit default of `open`. |
| `IssueQuery#add_filter` silently drops unknown filter names (for example a nonexistent `cf_N`) | Custom field filters are verified against `/custom_fields.json` first; that endpoint is admin-only, so for other users `--cf` is a capability error (exit 10), never an ignored filter. |
| `query_id` loads the saved query and ignores every other criterion; a project query is found only when `project_id` matches (`retrieve_query`) | `issue list --query` runs it alone (project taken from the query for project queries); any other filter or `--sort` is a capability error (exit 10). `/queries.json` lists id, name, is_public, project_id only: there is no REST way to read a query's filters. |
| `/search.json`: `q`, per-type flags (`issues`, `wiki_pages`, ...; none = all allowed types), `open_issues`, `titles_only`, `offset`/`limit`; project scope is the route `/projects/:id/search.json`; result rows: id, title, type, url, description, datetime; `total_count` | `search all` / `issue search` page with the Server total; no types means every type the user may search. |
| `GET /issues/:id.json` includes journals/relations/attachments/children/allowed_statuses only with `include=`; `allowed_statuses` exists in Redmine 5.0+ | `issue get` requests only the sections asked for; a missing `allowed_statuses` key is a capability error (exit 10). Journals carry `notes` and `private_notes`; a "note" is a journal with non-empty notes. |
| `/users.json` and `/custom_fields.json` are administrator-only | `user list` surfaces the Server's 403 (exit 4); `field list` reports a capability error (exit 10). |
| Names (status, tracker, priority, project, user) are resolved client-side: a number is an id, an exact case-insensitive name wins, a partial match is an ambiguity error (exit 6) with alternatives, no match is exit 5 | Nothing is guessed from a partial name. |

## Core write (P0-5) — from the Redmine REST docs and the mock; status codes and `private_notes` source-verified in P0-6 (see below), the rest NOT yet verified or run against a live Server
| Assumption | Consequence |
|---|---|
| `POST /issues.json` answers 201 with the issue; `PUT /issues/:id.json` answers 204; `DELETE` 204 | Create returns the id from the POST body; every write is then reloaded (`GET`) and `verified` is true, false (with `mismatched`) or `"unknown"` when the reload fails. |
| `PUT` with `notes` adds a journal; `private_notes: true` makes it private; journals list `private_notes` | A note counts as verified only if a journal newer than the highest id seen before the write carries the text, so an older identical note never counts. The note write is never retried. |
| `assigned_to_id`, `parent_issue_id`, `category_id`, `fixed_version_id` accept `""` to clear; Redmine omits empty associations in JSON | `none` sends `""`; a cleared value is verified by absence. |
| `allowed_statuses` (Redmine 5.0+) is the workflow for the current user | A status outside it is `invalid_status` (exit 2) with the allowed list, before any write. Without the key the Server decides (a 422 shows as `rejected_by_server`). |
| Project members are readable at `/projects/:id/memberships.json`; versions and categories at `/projects/:id/versions.json` and `/issue_categories.json`; `/users.json` is admin-only | Assignee names resolve against the project's members, version and category names against the issue's project; ambiguity is exit 6. |
| `POST /issues/:id/relations.json` answers 201 with `relation.id`; `GET`/`DELETE /relations/:id.json` | Relation ids are distinct from issue ids; `delay` is only accepted for precedes/follows. |
| Not done: `--if-updated-at` (no conditional write on a stock Server), attachments on create, watchers | Updates are last-write-wins on the fields sent; verification reports what the Server shows afterwards. |

## P0 release gate (P0-6) — what is verified and how

Source-verified in redmine_6 (`issues_controller.rb`, `issue_relations_controller.rb`, `application_controller.rb`, `issue.rb`, `issue_relation.rb`):
| Finding | Consequence |
|---|---|
| `IssuesController#create` renders 201 (`:status => :created`); `update` and `destroy` use `render_api_ok` = 204 | Matches the CLI's expectations; the id of a created issue comes from the 201 body. |
| `IssueRelationsController#create` 201, `destroy` 204 | Relation ids come from the 201 body. |
| `private_notes` is a safe attribute delegated to the current journal; `show.api` emits `allowed_statuses` only when requested | `--private` is a plain request attribute; the workflow check needs `include=allowed_statuses`. |
| `IssueRelation` keeps `delay` only for precedes/follows (nil otherwise) | `--delay` on another type is a validation error before sending. |

Covered by tests, against the mock only (`tests/cli.rs`, `scripts/stand/p0-*.sh`): acceptance scenarios A-F and I, error codes and exit codes, output snapshots, policy before network, ambiguous writes sent once, per-Connection isolation, `--action open` through a stub `herdr`.

NOT verified:
- Any CLI operation against a live Redmine (5, 6 or 7): version differences (`allowed_statuses` needs 5.0+) are handled by capability errors, not probed.
- OAuth against a real Redmine 6.1: `auth login`/refresh/logout (P2-3, #46273) are exercised by `tests/cli.rs` `p23_*` and `scripts/stand/p2-3.sh` against the mock's OAuth endpoints only (authorize redirect, PKCE S256 check, confidential client secret, rotating refresh tokens as Doorkeeper does). The real Server's behaviour, scopes, token lifetime and the `/oauth/authorize` 404 probe used for "Redmine < 6.1 has no OAuth" are source-reasoned, not observed.
- The real Herdr: `--action open` is tested against a stub that records the `herdr` arguments; the TUI is exercised by `smoke.py` in a pty, not inside Herdr.
- Linux: the keyring-based tests and stands run on macOS only.

## P1-1 Time entries, versions, issue categories (source-verified against redmine_6 6.1, mock-tested; NOT run against a live Server)

Checked in `timelog_controller.rb`, `time_entry.rb`, `time_entry_query.rb`, `versions_controller.rb`, `version.rb`, `issue_categories_controller.rb`, their `*.api.rsb` views and `application_controller.rb#api_offset_and_limit`.
| Finding | Consequence |
|---|---|
| `GET /time_entries.json` is a `TimeEntryQuery`: filters come as `f[]`/`op[]`/`v[][]` (`spent_on`, `project_id`, `issue_id`, `user_id` with `me`, `activity_id`); the response carries `total_count`/`offset`/`limit`; one page is capped at 100 (`api_offset_and_limit`) | `time list` and `time summary` send every supplied filter as `f[]` (never the short params) and sort `spent_on:desc,id:desc`. `spent_on` uses `><` (from and to), `>=` or `<=`. `project_id` matches that project only. |
| `time summary` has no Server-side aggregate in the REST API (`/time_entries/report` is HTML/CSV only) | The CLI pages through the entries (100 per request) and sums hundredths locally. `complete` and `sections.entries` compare the fetched rows with `total_count`; short of it (`--max-entries`, default 5000) means `meta.complete=false`, and `--strict` exits 13. Totals then cover only the fetched rows. |
| `POST /time_entries.json` (`time_entry`: `issue_id` or `project_id`, `hours`, `activity_id`, `spent_on`, `comments`, `user_id`) answers 201 with `show.api`; `PUT` and `DELETE /time_entries/:id.json` answer 204 (`render_api_ok`); the user needs `log_time` (else 403) | `time log` returns the new id and reloads the entry for `verified`. `time update`/`delete` verify by reload / by 404. |
| `TimeEntry` validates hours numeric and >= 0 (0 only with `timelog_accept_0_hours`), `timelog_max_hours_per_day`, `timelog_accept_future_dates`, `timelog_accept_closed_issues`, comments <= 1024, the activity being enabled for the project, issue in the project | These are Server settings the CLI cannot see: a refusal is `rejected_by_server` with the Server's reason. The CLI itself checks decimal hours, `YYYY-MM-DD`, comments length. `hours` is sent as a JSON number (Redmine would also accept `1:30` strings, deliberately not offered). |
| Activities: `GET /enumerations/time_entry_activities.json` (system level; a project may override with its own ids) | Activity names resolve against that list (exact match, ambiguity is exit 6); pass an id for a project-specific activity. |
| `GET /projects/:id/versions.json` is `@project.shared_versions` with no paging (`total_count` is the list size); `GET /versions/:id.json` adds `estimated_hours`/`spent_hours` only with `view_time_entries` | `version list` fetches the whole list and applies `--limit/--offset` locally; names resolve inside that list, so a version name needs `--project`. |
| `POST /projects/:id/versions.json` 201 (`version`: `name`, `description`, `status` open/locked/closed, `sharing` none/descendants/hierarchy/tree/system, `due_date` = `effective_date`, `wiki_page_title`); `PUT /versions/:id.json` 204; both silently drop a `sharing` outside `allowed_sharings` (`system` needs an administrator) | A dropped sharing is caught by the reload: `verified` false with `mismatched:["sharing"]`. `--due none` sends `""`. |
| `DELETE /versions/:id.json` answers 204, or a bodiless 422 when `deletable?` is false (issues, attachments or a custom field reference it) | `version delete` reports `rejected_by_server` with the reason spelled out, since the Server sends none. |
| `GET /projects/:id/issue_categories.json` is unpaged; `POST` 201, `PUT`/`DELETE` 204 (`issue_category`: `name`, `assigned_to_id`); `DELETE ?reassign_to_id=N` moves the issues (API requests never ask for a todo), without it they lose the category | `category delete --reassign-to` resolves the target inside the category's own project and sends the query on the DELETE; without it the issues become uncategorised. |
| Permissions: Redmine needs `manage_versions` / `manage_categories` for the writes and `view_time_entries` to read time | Effective rights = Redmine rights AND the profile (ADR-0011): `time.read` readonly; `time.write` developer; `time.delete`, `projects.write` operator. A Server 403 is `server_denied`. |

Covered by tests against the mock only: `src/resources.rs` units (fake `Api`), `tests/cli.rs` `p11_*`, `scripts/stand/p1-1.sh`. Not done: custom fields on time entries and versions, `wiki_page_title`, bulk time edits, `time report` crosstabs, version `--with-subprojects`.

## P1-2 Wiki pages and attachments (source-verified against redmine_6 6.1, mock-tested; NOT run against a live Server)

Checked in `wiki_controller.rb` (`update`, `destroy`, `show`, `index`), `wiki_content.rb`, `wiki_page.rb`, `attachments_controller.rb` (`upload`, `show`, `download`, `destroy`), `acts_as_attachable.rb` (`save_attachments`), `attachments_helper.rb`, the `wiki/*.api.rsb` and `uploads` views and `config/routes.rb`.
| Finding | Consequence |
|---|---|
| `GET /projects/:id/wiki/index.json` (`wiki_pages`: `title`, `parent.title`, `version`, `created_on`, `updated_on`) is unpaged | `wiki list` fetches the whole index and windows it locally; `total` is the full count. |
| `GET /projects/:id/wiki/:title.json[?version=N][&include=attachments]` returns `wiki_page` with `text`, `version`, `author`, `comments`, `created_on`, `updated_on`; a version needs `view_wiki_edits` (else 403), an unknown page or version is 404 | `wiki get` returns the JSON as stored: `text` is never cleaned or converted. |
| `PUT /projects/:id/wiki/:title.json` (`wiki_page`: `text`, `comments`, `version`) creates a missing page (201 with the page) or updates (204). `WikiContent` locks on `version` (`locking_column`): a `version` that differs from the stored one is `StaleObjectError`, answered `409`; without `version` the write silently overwrites | `wiki update` requires `--version N`, `--create` or `--overwrite`; 409 becomes `conflict` (exit 7) and the current version is read for `details`. `--create` is a read-then-write (the stock API has no create-only flag). Verification reloads the page and compares text (CRLF-normalised) and comments. |
| `DELETE /projects/:id/wiki/:title.json` 204; children are `nullify`-ed (`acts_as_tree`), an API call never asks for a todo. Deleting a single version (`destroy_version`) is not an API action (`accept_api_auth` lists `index show update destroy`) | `wiki delete` has no version guard; children become top-level pages; no per-version delete. |
| Editing needs `edit_wiki_pages` and an unprotected page (`editable_by?`), deleting `delete_wiki_pages`; a project without the wiki module answers 404 | A Server 403 is `server_denied`; effective rights = Redmine rights AND the profile (`wiki.read` readonly, `wiki.write` operator). |
| `GET /attachments/:id.json` (`attachment`: `id`, `filename`, `filesize`, `content_type`, `description`, `content_url`, `thumbnail_url`, `author`, `created_on`; no digest or download counter) | `attachment get` exposes those; `content_url` is built from the Server's `host_name` setting and may name another host, so the CLI never fetches it. |
| `GET /attachments/download/:id` (and `/:id/:filename`) streams the file and accepts API auth; the filename in the URL is ignored | `attachment download` fetches `/attachments/download/ID`, so a hostile filename never reaches a URL. `Accept: */*` is sent. |
| `POST /uploads.json?filename=&content_type=` needs `Content-Type: application/octet-stream` (else 406), answers 201 `{"upload":{"id","token"}}`; the token is `<attachment id>.<digest>`; size over `attachment_max_size` is 422 with the reason; unattached uploads are pruned after one day | `attachment upload` streams the file body with an explicit `Content-Length`; a timeout after sending is `ambiguous_write`. The id inside the token is how the association is verified. |
| `PUT /issues/:id.json` with `issue.uploads:[{token, filename, description, content_type}]` answers 204 even when a token is unknown: `save_attachments` counts it in `@failed_attachment_count` and skips it | `attachment attach` / `upload --issue` reload the issue with `include=attachments` and report `associated` only when the attachment id is there; otherwise `not_associated` (exit 12) with `uploaded:true` in `details`. Adding attachments needs the issue edit right. |
| `DELETE /attachments/:id.json` 204 (needs the container's `attachments_deletable?`) | `attachment delete` verifies by 404. |
| Attachment filenames are at most 255 characters and, like description (255), free text | Downloads sanitize the name locally; descriptions are marked untrusted. |

Covered by tests against the mock only: `src/wiki.rs` and `src/attachments.rs` units (fake `Api`/`WriteApi`), `tests/cli.rs` `p12_*`, `scripts/stand/p1-2.sh`. Not done: attachments on wiki pages (read with `wiki get --attachments`, no upload to a page), attachment rename/description update (`PATCH /attachments/:id.json`), per-version wiki delete, wiki rename/protect, section edits, wiki export, `Content-Type` sniffing, resumable or parallel transfers, live Server.

## P1-3 Memberships and roles (source-verified against redmine_6 6.1, mock-tested; NOT run against a live Server)

Checked in `members_controller.rb` (`index`, `show`, `create`, `update`, `destroy`), `member.rb` (`set_editable_role_ids`, `role_ids=`, `deletable?`, `validate_role`), `roles_controller.rb` (`index`, `show`), `users_controller.rb` (`require_admin`), `sudo_mode.rb`, the `members/*.api.rsb` and `roles/*.api.rsb` views, `lib/redmine/preparation.rb` and `config/routes.rb`.

| Finding | Consequence |
|---|---|
| `GET /projects/:id/memberships.json` (`memberships`: `id`, `project`, `user` OR `group`, `roles[{id,name,inherited?}]`; `total_count`, `offset`, `limit`) is paged (`api_offset_and_limit`, default 25, max 100) and needs `view_members` (a public permission) or `manage_members`; `GET /memberships/:id.json` has the same shape | `membership list` uses the Server's paging and total; the `user`/`group` key is normalized into `principal.type`. A member whose `principal` is a group appears under `group`. |
| `POST /projects/:id/memberships.json` takes `membership.user_id` (a user OR group id: the `principal`) and `membership.role_ids`; `set_editable_role_ids` silently drops role ids the caller may not manage (`managed_roles`); 201 with the membership, 422 with messages (`User or Group cannot be blank`, `User has already been taken`, `Role cannot be empty`) | `add` resolves roles to ids first, refuses an existing member (`already_member`) before posting, and reloads the membership: `verified` needs the exact requested roles, so a silently dropped role is `verified:false`. A group is added by its id. |
| `PUT /memberships/:id.json` takes `membership.role_ids` only and REPLACES the set: `role_ids=` removes the old roles, keeps inherited ones (`member_roles` with `inherited_from`) and, via `set_editable_role_ids`, the roles the caller may not manage; 204, or 422 with messages. `user_id` is not updatable | `update --role` replaces; `--add-role`/`--remove-role` are computed client-side from the membership read first and sent as the resulting `role_ids`. An inherited role can never be removed here; an unmanaged role the caller wants gone stays and is reported by `verified`. |
| `DELETE /memberships/:id.json` 204; a member with an inherited role, or roles the caller may not manage, is `deletable? == false` and answered `422` with an EMPTY body (`head :unprocessable_content`) | `remove` maps an empty 422 to `rejected_by_server` with the likely reasons; `verified` is a 404 check. `before_destroy` clears the member's category auto-assignment and the project's default assignee, issues stay assigned. |
| `GET /roles.json` (`roles[{id,name}]`) lists `Role.givable` (builtin Non member / Anonymous excluded) and answers any API request (`require_admin_or_api_request`); `GET /roles/:id.json` adds `assignable`, the three `*_visibility` settings and `permissions` | Role names resolve against `roles.json` with exit 6 on ambiguity; `role get` shows the permissions. |
| `GET /users.json` is `require_admin` (403 for everyone else); `GET /users/current.json` works for any user | A user NAME resolves through `users.json` only for an administrator; otherwise only among the project's existing members (which can only yield `already_member` for `add`); anything else is `user_lookup_unavailable` (exit 4) and the caller passes the id. `@me` uses `users/current.json`. |
| `require_sudo_mode` on `create`/`update`/`destroy` is skipped for API requests (`controller.api_request?`) | No sudo handling is needed for the CLI. |
| Group membership: adding a group creates a `Member` for the group and inherited `MemberRole`s for each of its users | A user's inherited roles show with `inherited:true`; `add` of a user who already has an inherited membership is `already_member`. Which users a group contains is not exposed by the CLI. |
| `manage_members` (needed for add/update/remove) is a project permission; an administrator manages every role | A Server 403 is `server_denied` (exit 4); effective rights = Redmine rights AND the profile (`projects.read` readonly, `memberships.write` operator). |

Covered by tests against the mock only: `src/memberships.rs` units (fake `Api`/`WriteApi`), `tests/cli.rs` `p13_*`, `scripts/stand/p1-3.sh`. Not done: membership of a user in several projects at once (`/users/:id/memberships` is `principal_memberships_controller`, which has no `accept_api_auth`), group management (`/groups.json`), bulk add (`membership.user_ids` is not used), changing the inherited roles, a live Server.

## P1-4 Delta and batch (source-verified against redmine_6 6.1, mock-tested; NOT run against a live Server)

Checked in `issue.rb` (`visible_journals_with_index`), `issues_controller.rb#show`, `issues/show.api.rsb`, `journal.rb` (`visible_details`, `visible_notes_condition`), `user.rb` (`wants_comments_in_reverse_order?`), `query.rb` (`sql_for_field`, `date_clause`, `parse_date`) and `issue_query.rb` (`sql_for_updated_on_field`).
| Finding | Consequence |
|---|---|
| `Issue#visible_journals_with_index` orders `created_on, id`, then drops private notes the user may not see (`view_private_notes`; the user's own stay), then keeps only journals with notes or at least one visible detail (custom fields and relations the user cannot see are hidden) | The delta sees only what the caller may see: hidden journals leave id gaps that nothing marks; journals of a deleted issue are gone with the issue (`dependent: :destroy`, the id is 404). `issue changes` documents this as "not universal change capture". |
| `IssuesController#show` does `@journals.reverse! if User.current.wants_comments_in_reverse_order?` (preference `comments_sorting == 'desc'`) | The API order depends on the caller's preference, so the CLI re-sorts by `(created_on, id)` (`--since`) or `id` (`--after-journal`) and never trusts the Server's order. |
| `show.api.rsb` journals: `id`, `user`, `notes`, `created_on`, `updated_on`, `updated_by`, `private_notes`, `details[{property,name,old_value,new_value}]`; there is no paging or filter parameter for journals, only `include=journals` | `issue changes` is one request and cuts locally; no bandwidth is saved. `updated_on` differing from `created_on` is an edited note: only `--since` (which also tests `updated_on`) can see an edit, the id cursor cannot. Journal ids come from the table's auto-increment, so they follow insertion order and an id cursor never skips one that a `--limit` cut off. |
| Timestamps are stored and returned with second precision (`2026-11-10T12:00:00Z`) | Many journals can share a second, so `--since` is inclusive (`>=`): none is missed, the boundary journal can be delivered twice; the id cursor is the exactly-once one. |
| `Query#parse_date`: a value matching `\d{4}-\d{2}-\d{2}T` is parsed with `Time.parse` (a zone-less time would use the Server's local zone), anything else with `Date.parse`. For `>=` on a `:date_past` field (`updated_on`, `IssueQuery#add_available_filter "updated_on"`) `date_clause` for a Time uses `field > (value - 1 second)`, which is inclusive at the second, and for a Date `> end of the previous day in the user's time zone` | `issue list --updated-since` sends `updated_on >= YYYY-MM-DDTHH:MM:SSZ` (always UTC with `Z`, a bare date becomes 00:00:00Z) so the boundary never depends on the Server's or the user's zone. Datetime values in this filter are not verified for Redmine releases before the source checked here. |
| `sql_for_updated_on_field`: `*` / `!*` mean updated after / never since creation; every other operator goes through `sql_for_field` on `issues.updated_on`, which any issue change touches (including changes without a journal) | A listed issue may have changed in a way no journal shows; `--updated-since` is a pointer, `issue changes` the detail. A delta defaults to all statuses because the issue list otherwise shows open issues only and would hide a closure. |

Batch has no Redmine counterpart (the REST API offers no batch endpoint): it is a client-side loop. Findings that shape it: one request per read, no transaction or snapshot across requests (Redmine offers none), `Client` holds per-instance OAuth tokens that refresh in place (so OAuth Connections run serially), and a page is capped at 100 rows (`api_offset_and_limit`), which is how a list is counted against `--max-requests`.

Covered by tests against the mock only: `src/delta.rs` and `src/batch.rs` units, `tests/cli.rs` `p14_*` and scenario `g_*`, `scripts/stand/p1-4.sh` (a mock issue lists its journals newest first with two journals in one second, a hidden id and an edited note). Not done: `--since` for several issues at once or project-wide (no REST endpoint lists journals across issues), reading the `comments_sorting` preference, a live Server, parallel requests against OAuth Connections.
