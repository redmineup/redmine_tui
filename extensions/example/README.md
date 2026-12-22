# example extension

The smallest working extension (`acme.hello`): no Redmine access, about 30 lines. Copy it as a starting point; the full guide is [docs/extensions.md](../../docs/extensions.md).

```sh
redmine_tui --profile operator ext register acme "$PWD/extensions/example/acme"
redmine_tui ext run acme.hello --args '{"who":"world"}'
```

It also declares one **Screen**, `acme.trend` (a `series` chart): with it registered, `B` in the TUI (after picking a project) opens the chart. Screens, Scopes and Moves are described in the guide, section "Screens, Scopes and Moves for the TUI".
