Status: superseded by [ADR-0009](./0009-controlled-agent-access.md). The text below is the original decision, kept as history.

# Agents get text, never access

Agents receive a Context and nothing else: no Credential, no API, no way to write to Redmine. The Context is wrapped as untrusted data because Customer messages can contain instructions. Every Write an Agent might want has to come back through the user (and later through the Change set), so a hostile ticket cannot make an Agent change Redmine or send email. This rules out letting the Agent call Redmine directly, which would be simpler and is the thing to resist.
