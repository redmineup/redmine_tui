# Associations live locally, keyed by Agent session

An Association is stored only on the user's machine, per Workspace, and identifies the Agent by the Agent session id Herdr reports, not by pane. Panes move and restart; the session id is what Herdr itself restores. Nothing is written to Redmine, so there is no second source of truth and nothing for teammates to see.

If the session id cannot be found the Association is shown as unavailable and waits for an explicit Relink, because guessing by pane could attach an Issue to an unrelated process.
