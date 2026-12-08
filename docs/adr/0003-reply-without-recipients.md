---
status: accepted — applies to the `helpdesk.reply` Extension executable (extensions/helpdesk); the TUI has no Helpdesk
---

# Replies cannot set To, CC or BCC

The Helpdesk endpoint that sends an email reads only the body, an optional status and attachments; the Server picks the recipients. The specification asked for editable To/CC/BCC, but offering fields the Server ignores would be a lie, so the Review screen shows only an Expected recipient and says the Server decides. Adding recipient fields needs a change to the Helpdesk extension itself.
