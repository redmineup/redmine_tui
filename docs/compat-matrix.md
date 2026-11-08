# Stage 0 compatibility matrix (read-only, source-verified)

Sources: redmine_6 (6.1.5, Doorkeeper 5.8.2), /Users/bkv/dev/plugins/*, herdr 0.9.5. Items marked LIVE need a real server probe.

## Auth
| Finding | Consequence |
|---|---|
| Doorkeeper `grant_flows ['authorization_code']` only (config/initializers/30-redmine.rb) | Auth code flow only. No device/password flow. |
| Every Redmine OAuth app is **confidential** (redmineup_agent README; admin form has no public toggle) | **Client secret is mandatory** for OAuth. "Public client + PKCE" is not available. Send PKCE S256 anyway (Doorkeeper 5.8 supports it) but the secret is still required. Spec §2.1 public-client path = dropped. |
| `force_ssl_in_redirect_uri` exempts localhost/127.0.0.1 | `http://127.0.0.1:<port>/callback` loopback works. Admin must register the exact URI; fixed port needed (Doorkeeper matches exact URI). Pick default port, make configurable. |
| Scopes = Redmine permission names (+`admin`), `enforce_configured_scopes` | Request scopes per feature (view_issues, edit_issues, add_issue_notes, ...). Granted scopes may be fewer. |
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
| `PUT /checklists/:id.json` (update) and `PUT /checklists/:id/done` (needs `done_checklists` perm, `is_done=true|false`) | Use `/done` for toggle: structure untouched, own permission. |
| 404 = plugin absent; 403 = unauthorized | Capability probe per spec §7. |

## Tags (redmineup_tags)
| Finding | Consequence |
|---|---|
| `TagsController` has api index/show/create/update/destroy/merge — tag *catalog*, no per-issue endpoint found | Issue tags: LIVE-check whether `tag_list` is accepted in `PUT /issues/:id.json` and returned in `GET /issues/:id.json`. Stage 2 item; manual fallback needed if not. |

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
1. Refresh-token behaviour / expiry. 2. Tags on issue API. 3. gitlab MR custom field shape. 4. internal note on helpdesk ticket sends no mail (needs write; skipped for MVP, covered by test later). 5. `agent list` identity after herdr restart.

## Decisions taken in Stage 1 (Rust)
- OAuth: confidential client only (client ID + secret), PKCE S256 sent anyway, loopback `http://127.0.0.1:<port>/callback` (default 53682).
- Reply composer ships WITHOUT To/CC/BCC: body, attachments, optional status; review screen states recipients are server-resolved. Needs `Y` to send.
- Agent identity = herdr `agent_session.value`; pane id is only a cache. Missing session → shown "unavailable", relink with `l`.
- Credentials: OS store via `keyring`; presence cached, never queried per frame. `--store-secret <conn> <kind>` reads the secret from stdin.
- Tested: `cargo test` (timeline direction, sanitising, context/redaction/budget, association persistence) and `scripts/smoke.py` (mock Redmine+Helpdesk, real TUI in a pty, API-key auth).
- NOT yet tested live: OAuth against a real Redmine 6.1, `herdr plugin link`/open action, agent start/prompt/relink against real panes, attachment upload/download, email_note with attachments.
