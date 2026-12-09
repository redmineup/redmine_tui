# helpdesk extension

Helpdesk plugin (`redmine_contacts_helpdesk`): tickets, their Messages and the Reply to the Customer. Register by absolute path:

```sh
redmine_tui --profile operator ext register helpdesk "$PWD/extensions/helpdesk/helpdesk"
redmine_tui commands --resource helpdesk
```

| Command | Access | What it does | Caveats |
|---|---|---|---|
| `helpdesk.ticket` | read | Customer, source, addresses, Messages (Direction, no bodies); argument `id` is the issue id | Not a ticket (or plugin absent): `is_ticket:false`, not an error |
| `helpdesk.timeline` | read | Journals oldest first, each a `message`, `internal_note` or `change` | Bodies, names and addresses are Untrusted content |
| `helpdesk.reply_preview` | read | The exact text, the *expected* recipient and a `review` token; sends nothing | The Server picks the recipients |
| `helpdesk.reply` | write | One `POST /helpdesk/email_note.json` (`message.issue_id/content/status_id`, uploads) | Needs the token of a preview over the same text; returns `accepted:true, verified:false`, read `helpdesk.timeline` to confirm; an unanswered request is `ambiguous_write`, never retried |

The `review` token only guards against sending text that was not previewed; it does not prove a person looked at it (`docs/security.md`).

**Limits:** no To/CC/BCC (ADR-0003, `email_note.json` cannot set them); no internal-note creation.

**Declared host access:** `GET /helpdesk_tickets/:id.json` (query `include`) and `POST /helpdesk/email_note.json` with only `message.issue_id`, `message.content`, `message.status_id` and `attachments[].token`, so recipients can never be set by the extension.

Tests: `tests/ext_helpdesk.rs`.
