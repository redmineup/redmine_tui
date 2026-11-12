# Agents may use the CLI, under a policy profile

Status: supersedes [ADR-0005](./0005-agents-get-no-redmine-access.md).

ADR-0005 gave Agents text only. That blocked the main use of this program: an Agent that reads an Issue, moves its status and adds a Note without a human retyping each step. Agents now call the CLI themselves, and what they may do is decided by a **Profile** ([ADR-0011](./0011-policy-profiles.md)): `readonly` by default, writes only when a trusted runner selects a broader one. What stays from ADR-0005: an Agent never receives a Credential (the CLI reads it from the keyring, no command prints or accepts one in argv), and Issue text stays Untrusted content: the **Context** wraps it between `<redmine-data>` tags, and every other command output marks it (JSON `meta.untrusted`, compact `@untrusted`) or, in text and table formats, wraps it the same way. The machine formats keep the raw value so schemas and `--jq` stay parseable; the marker names which fields to distrust ([cli-contract.md](../cli-contract.md)).

What changes: an Issue text can now try to steer an Agent that holds write rights, so the defence moves from "no way to write" to "the Profile limits the damage and the Server's own permissions limit it further". A Profile is not an isolation boundary against an Agent that can pick its own flags, environment or config; real containment needs a trusted runner and a Redmine user that has only the rights the Agent should have ([docs/security.md](../security.md)). Helpdesk email stays unreachable (ADR-0003, deferred).

Rejected: keeping ADR-0005 and making the Agent ask the user for every write (the Change set). It is safer but makes unattended Agent work impossible, and the Profile gives the same stop with no UI.
