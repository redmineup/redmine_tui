# Contributing

Pull requests and issues are welcome.

1. Fork the repository and branch from `main`.
2. Read [AGENTS.md](./AGENTS.md) (build, test, architecture) and [GLOSSARY.md](./GLOSSARY.md) (the vocabulary the code and docs use).
3. Make the change with a test. A change is done when these pass:
   ```sh
   scripts/fmt-new.sh                     # rustfmt on the CLI files only; never run plain `cargo fmt`
   cargo clippy --all-targets -- -D warnings
   cargo test
   python3 scripts/smoke.py
   ```
   Enable the pre-commit hook with `git config core.hooksPath .githooks`.
4. Never run the binary against your real Redmine while testing: set `REDMINE_TUI_CONFIG_DIR` to a throwaway directory. Tests use the mock Redmine in `scripts/stand/`.
5. Open a pull request against `main` and describe what changed and why. Non-obvious decisions belong in `docs/adr/`.

Security issues: please do not open a public issue; see [SECURITY.md](./SECURITY.md).
