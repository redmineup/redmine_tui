---
status: dormant — applies once an Extension is supported again; ordinary Issue data that the Server refuses is shown (see Refusal)
---

# Hide Extension data instead of reporting why it is missing

The specification wanted "not installed", "forbidden" and "unavailable" told apart on screen. In use that produced "permission denied" on issues that are simply not tickets. Redmine itself shows nothing it cannot show, so we do the same: a missing Extension, a non-ticket and a refused request all mean no section. Only a real connection failure is shown, quietly.

Whether the Adapter is consulted at all is a per-project Extension setting (auto, on, off), so a server where Helpdesk exists but a project does not use it can be silenced.
