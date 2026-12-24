# redmine_tui

A Herdr plugin that lets a developer browse and work Redmine issues from a terminal workspace and hand them to coding agents, without ever giving the agents Redmine access.

## Language

### Redmine access

**Server**:
A Redmine installation, reached only through its public REST API.
_Avoid_: instance, host, backend

**Connection**:
The saved setup for one Server and the way the user signs in to it; exactly one is the **Active connection** at a time, and every list, search and action runs against it.
_Avoid_: account, site (and Profile, which is a policy)

**Connection status**:
What the last check of a Connection found: checking, connected, unauthorized, forbidden, unreachable, server error or not logged in. It says nothing about which Connection is active, and a good status never switches it.
_Avoid_: health, state, Status (that is an Issue's workflow state)

**Auth mode**:
How a Connection signs in: **OAuth** (Redmine 6.1+) or **API key** (older Redmine).
_Avoid_: login type

**OAuth application**:
The confidential application an administrator registers on the Server, giving the Connection its client ID, client secret, redirect address and granted scopes.
_Avoid_: OAuth client, app

**Scope**:
A Redmine permission name that an OAuth application may use on the user's behalf; the user's own permissions still apply on top. **Granted scopes** are those the Server gave at Login.
_Avoid_: role, access level

**Credential**:
Any secret that proves identity to a Server (API key, client secret, access/refresh token); read from a per-Connection environment variable first, else kept in the operating system's credential store (or the opt-in `REDMINE_TUI_SECRET_FILE` store on a host without one), and never shown to an Agent (ADR-0015).
_Avoid_: password, token (when meaning all of them)

**Login**:
The act of obtaining a Credential for a Connection (in the TUI, or `auth login` from the CLI); **Logout** removes it while keeping the Connection.
_Avoid_: session, authenticate

**Refusal**:
The Server declining a request (for example "permission denied", HTTP 403); it is always shown with the Server's reason on the next load or refresh, never hidden.
_Avoid_: error (too general), failure

### Work on issues

**Project**:
A Redmine container of issues, nested under a parent project; never tied to a Git repository.
_Avoid_: repo, workspace

**Issue**:
A unit of work on the Server, with a subject, status, priority, tracker, assignee, custom fields and a history.
_Avoid_: task, ticket, card, bug

**Status**:
The workflow state of an Issue; which statuses it may move to is decided by the Server's workflow, not by us.
_Avoid_: state, stage

**Assignee**:
The user or group an Issue is assigned to.
_Avoid_: owner, responsible

**Custom field**:
An extra field an administrator defined on Issues; every non-empty one is shown in the Overview.
_Avoid_: extra field, property

**Journal**:
One dated entry in an Issue's history: an optional **Note** plus the **Changes** made at that moment.
_Avoid_: comment, history entry, log

**Note**:
Free text written in a Journal; shown as-is, with the Server's private flag displayed when set. Private only when the caller explicitly asks for it.
_Avoid_: comment, message

**Change**:
A recorded modification of an Issue field inside a Journal; part of the history and not shown in the Conversation.
_Avoid_: edit, diff

**Attachment**:
A file stored on an Issue; downloaded only to a path the user approves.
_Avoid_: upload, file

**Related issue**:
Another Issue connected to this one as a relation, a child or the parent; each is a **Link**.
_Avoid_: linked ticket, dependency

**Link**:
A reference to another Issue — a `#123` in any text, or a Related issue — that opens it when chosen or clicked.
_Avoid_: hyperlink, reference

**Trail**:
The chain of Issues opened one from another through Links; **Back** walks it in reverse and leaving to the list ends it.
_Avoid_: history, breadcrumb

**Conflict**:
The state where the Server's copy of an Issue is newer than the one the user is looking at; any write is refused until the user reloads and decides again.
_Avoid_: stale write, race

**Write**:
Any change sent to the Server (field change or Note); it counts as done only when the reloaded Server copy shows it.
_Avoid_: save, update, submit

**Ambiguous write**:
A Write that got no answer, so it may or may not have been applied; never retried automatically.
_Avoid_: timeout, failed write

**Verified**:
The state of a Write whose effect the reloaded Server copy shows; otherwise it is reported as not verified, with the fields that differ, or as unknown when the reload failed.
_Avoid_: succeeded, saved

**Dry run**:
A preview of the request a Write would send, with nothing sent and no guarantee the Server will behave the same later.
_Avoid_: simulation, test run

**Draft**:
Unsent Note text kept after cancelling or after a failed or ambiguous Write.
_Avoid_: unsaved text

### Finding issues

**Issue list**:
The page of Issues that matches the current **Filters**, shown in a chosen order and optional grouping.
_Avoid_: table, results

**Filters**:
The combination of project, saved query, search text, status, "assigned to me", sort and group that defines the Issue list; shown as **Chips**.
_Avoid_: view, scope, settings

**Saved query**:
A filter set stored on the Server by a user, public or private, applied as the Server defines it.
_Avoid_: custom query, report

**Search**:
Finding Issues by number, or by text contained in the subject; an ordinary Filter that narrows the Issue list together with project, status, "assigned to me", sort and group. A Saved query is dropped when Search is set; an Issue number overrides every other Filter.
_Avoid_: find, lookup

**Reset**:
Clearing every Filter back to "all open issues".
_Avoid_: clear all, default

**Sort**:
The order of the Issue list, always applied by the Server; changed from a picker or by clicking a column header.
_Avoid_: order by

**Group**:
A field by which consecutive Issues on the page are shown under a collapsible **Group row**; the Server sorts by it first, and group counts cover only the current page.
_Avoid_: bucket, category

**Page**:
A slice of the Issue list sized to however many rows fit the list pane; when that is more than the Server returns at once, several requests make up one Page.
_Avoid_: batch, chunk

**Project tree**:
The expandable, filterable hierarchy of Projects used to choose a project; a project whose parent the user cannot see appears as a root.
_Avoid_: project picker, project list

### Presentation

**Chip**:
A small indicator of one active Filter; clicking it changes the Filter and its ✕ removes it.
_Avoid_: tag, badge

**List pane**, **Detail pane**:
The two regions of the expanded layout: the Issue list on the left, the full Issue on the right.
_Avoid_: left panel, sidebar

**Focus**:
Which pane receives the keys; Tab moves it between the List pane and the Detail pane.
_Avoid_: active pane

**Divider**:
The draggable border between the List pane and the Detail pane.
_Avoid_: splitter

**Layout**:
**Expanded** (List pane beside the Detail pane; the list shows only number and subject) or **Compact** (one pane at a time; the list is full width and shows status, assignee and date).
_Avoid_: mode (collides with Auth mode)

**Section**:
One of the Detail pane's views, chosen with 1, 2, 3: **Overview**, **Conversation**, **Agents**.
_Avoid_: tab, page

**Conversation**:
The Notes of an Issue, oldest first, each with author and date and separated by horizontal rules; field changes are not part of it.
_Avoid_: thread, timeline, history

**Follow selection**:
The Detail pane showing the full Issue of whichever row is selected, without being asked.
_Avoid_: preview, auto-open

**Text selection**:
Text marked with the mouse in the Detail pane (drag, double click for a word, triple click for a line) and copied to the system clipboard at once; unrelated to the list's selected row and to the selection of Context items.
_Avoid_: highlight, copy mode

**Rich text**:
Textile or Markdown shown rendered — tables fitted to the pane, code highlighted, `#123` as Links; always on.
_Avoid_: HTML mode, formatted text

**Text format**:
Whether an Issue's text is read as Textile or Markdown; guessed unless the user fixes it, because the Server does not say.
_Avoid_: markup, syntax

### Agents

**Herdr**:
The terminal workspace manager this program runs inside as a plugin.
_Avoid_: multiplexer

**Herdr mode** / **Standalone mode**:
The TUI is in Herdr mode when it runs in a Herdr pane (pane and workspace env set and the `herdr` CLI reachable), otherwise in Standalone mode, where it is a plain Redmine client with no Agents, Associations or Context handoff; the mode is decided once at startup.
_Avoid_: headless, plain mode

**Workspace**:
A Herdr workspace; every Association and every new Agent session belongs to exactly one.
_Avoid_: project, tab

**Plugin pane**:
The Herdr pane in which this program runs.
_Avoid_: window, terminal

**Agent**:
A coding agent (Claude Code, Codex) running in a Herdr pane.
_Avoid_: bot, assistant, AI

**Agent session**:
The durable identity of one agent conversation as Herdr reports it; it survives the pane moving or Herdr restarting, unlike the pane itself.
_Avoid_: pane, process, terminal, session (alone)

**Association**:
A local record that an Issue (of one Connection) and an Agent session belong together within a Workspace; many-to-many, optionally **Primary** for the Issue.
_Avoid_: link (that is an Issue reference), binding, assignment

**Unavailable association**:
An Association whose Agent session Herdr can no longer find; it is shown as such and fixed only by **Relink**, never silently attached to another process.
_Avoid_: broken link, orphan

**Work with agent**:
Giving an Agent the **Context** of an Issue, in a new Agent session or an existing one, and recording the Association.
_Avoid_: handoff, delegate, assign to AI

**Context**:
The text an Agent receives about an Issue, assembled from selectable **Context items** and shown in full before it is sent.
_Avoid_: prompt, payload, brief

**Copy Context**:
The `Y` key: the Context of the selected Issue (in the Context preview, exactly the text shown) put on the system clipboard instead of sent to an Agent; same build path, budget, redaction and untrusted wrapper; available in Herdr and Standalone mode.

**Context item**:
One selectable piece of Context: the description, a single Note, metadata, related issues or an attachment.
_Avoid_: section (a Section is a Detail pane view), chunk

**Context preset**:
A named choice of Context items for the CLI's `context issue` (`minimal`, `coding`, `review`, `full`), with a default count of newest Notes; the CLI builds the same Context deterministically, without selection by a human, and reports what it left out.
_Avoid_: profile (a Profile is a Policy profile), template

**Redaction**:
Replacing email addresses and phone numbers in the Context with placeholders.
_Avoid_: anonymization, masking

**Size budget**:
The maximum length of the Context; what does not fit is dropped and said so, and the user can raise it.
_Avoid_: limit, quota

**Untrusted content**:
Any text that did not come from the user — Notes, descriptions, attachments — handed to an Agent strictly as data, with no authority to grant permissions or give commands.
_Avoid_: input, user content

### CLI

**CLI**:
The command-line entry to the same Connections that the TUI uses, for Agents and scripts; it never needs Herdr.
_Avoid_: API, tool

**Operation**:
One named, typed action the CLI offers (for example `issue.update`), with declared inputs, output, required permission and whether it is destructive.
_Avoid_: command (a command is how it is typed), endpoint

**Profile**:
A named set of permissions that limits what the CLI may do on a Connection: **readonly** (default), **developer**, **operator**, **full**. It narrows the Server's own rights and never widens them.
_Avoid_: role, mode, connection profile

**Permission**:
One local right an Operation requires, such as reading issues or deleting them; unknown ones are denied by every Profile.
_Avoid_: scope (that is an OAuth term), privilege

**Policy denial**:
The CLI refusing an Operation because the Profile lacks its Permission; decided locally before any request, unlike a Refusal, which comes from the Server.
_Avoid_: access denied, 403

**Membership**:
A user or group taking part in a Server project with one or more **Member roles**; the CLI addresses it by its own id (not the user's id). Roles a user inherits from a group are shown as inherited and cannot be removed from the user's own Membership.
_Avoid_: member record, assignment

**Member role**:
A Redmine role (Manager, Developer, ...) given to a Membership; it decides what that member may do on the Server. Unrelated to a Profile, which limits the CLI.
_Avoid_: role (alone, it is ambiguous with Profile and Scope), permission

**Delta**:
What an Issue's journals show as changed after a cursor (a timestamp, inclusive, or a journal id, exclusive); only what Redmine shows the caller, so it is not a complete change log (deleted Issues, hidden private notes and unjournaled edits are invisible).
_Avoid_: sync, changelog, change feed

**Batch**:
Several read Operations run in one CLI call, each with its own result in input order; read-only, not atomic, partial failure is exit 11.
_Avoid_: bulk (bulk implies writes), transaction

**Extension executable**:
An external program the operator registered by absolute path (`ext register`). It declares itself: its commands (`<name>.<op>`, permission `<name>.<perm>`, own `caveats`) join `commands`, `schema` and the help only while it is registered, and the Redmine endpoints it needs (`rest`, shown at registration and pinned to its hash); the core knows no extension by name. It runs through `ext run` under a **Profile**, with no **Credential** and a scrubbed environment, speaks the line-based JSON protocol of ADR-0013, may ask the host for Redmine reads (the **request broker**) and for the endpoints it declared (`host.rest`, writes only for a command declared `access: write`). Not a Redmine **Extension**.
_Avoid_: plugin, extension (alone: that is a RedmineUP plugin on the Server), add-on

**Config directory**:
The one directory holding `config.toml` (the **Connections**, the active one), the local database and the extension registry: `REDMINE_TUI_CONFIG_DIR`, else `~/.config/redmine-tui`. The same for the TUI, the CLI and Agents, in and out of Herdr; Herdr is never asked for it (ADR-0014).
_Avoid_: plugin config dir, herdr config

**Screen**:
A read-only view an **Extension executable** declares (`screens` in its `commands` answer) and the TUI draws: a **Board** or a **Series**. It takes the selected **Scope** of the Project. The core draws only what was declared and knows no extension by name (ADR-0016).
_Avoid_: page, dashboard, report

**Board**:
The kind of Screen that shows Issues in columns; each item may carry a short badge and a **Board color**. Items can be moved by a **Move** the extension declares. A column the user or the extension has folded shows only its title and count.
_Avoid_: Kanban (the Agile plugin's word)

**Series**:
The kind of Screen that shows one chart: labelled x values and named number rows drawn as line, area or bar. Its numbers are computed by the extension and may differ from the plugin's own charts; the Screen says so.
_Avoid_: graph, plot

**Scope**:
A named set of a Project's Issues that an **Extension executable** declares (title, a read command listing the choices, the Server filter that selects its Issues). The user picks one in the Project context; it narrows the Issue list and is the parameter of Screens. The Agile extension declares its **Sprints** as a Scope.
_Avoid_: filter (a Scope is chosen from a declared list), group

**Move**:
A change of an Issue that an extension declares for a Board (to another column) or a Scope (to another choice): a write command that takes the Issue and the target value. A Board Move may also set the card's place among the cards of a column. The TUI writes without asking, under the `developer` Profile, never retries an unanswered write and shows the reloaded Server copy (ADR-0012).
_Avoid_: drag, transition

### Deferred (decided, not built)

**Extension**:
A RedmineUP plugin installed on the Server (Helpdesk, Checklists, Tags). Supported through **Extension executables**; what an executable declares as **Screens** and **Scopes** the TUI draws.
_Avoid_: plugin (ambiguous with Herdr plugins), addon

**Helpdesk ticket**:
An Issue that the Helpdesk extension ties to a **Customer** (their CRM record is the **Contact**); with it come **Messages** having a **Direction**, the **Internal note** (never emailed) and the **Reply** (an email sent only after **Review**).
_Avoid_: ticket (for an ordinary Issue), support request

**Proposed change**:
A Write an Agent suggests; it takes effect only after the user approves it individually or as a group.
_Avoid_: agent edit, suggestion

**Publish summary**:
An editable Note summarising an Agent session's work, posted only after confirmation.
_Avoid_: report, status update

**Checklist item**, **Tag**:
Extension data on an Issue: items whose done state can be toggled, and labels that can be attached or removed. Both exist as **Extension executables** (CLI only so far); a Tag is not in the issue JSON, so a Tag write is checked through the `issue_tags` filter.
_Avoid_: subtask, label

**Sprint**:
A time-boxed set of Issues of a Project, defined by the Agile extension (name, start and end date, status open, active or closed, sharing with other Projects). An Issue is in at most one Sprint.
_Avoid_: iteration, milestone (a Version is a different thing)

**Card**:
An Issue as drawn on an Agile board; it carries **Story points**, a **Sprint** and a **Board color**. The word is only for the board: elsewhere it is an Issue.
_Avoid_: ticket, task

**Story points**:
A whole number (0 or more) estimating the size of a Card, kept by the Agile extension, not in the issue JSON.
_Avoid_: estimate, points (estimated hours are a different field)

**Board color**:
The color of a Card on an Agile board, one of a fixed set, or none.
_Avoid_: label, tag (a **Tag** is a different thing)
