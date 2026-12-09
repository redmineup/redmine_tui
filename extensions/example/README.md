# example extension

The smallest working extension (`acme.hello`): no Redmine access, about 30 lines. Copy it as a starting point; the full guide is [docs/extensions.md](../../docs/extensions.md).

```sh
redmine_tui --profile operator ext register acme "$PWD/extensions/example/acme"
redmine_tui ext run acme.hello --args '{"who":"world"}'
```
