# Contributing to OnlyClean

Thank you for your interest in OnlyClean.

## Before you start

- Read [README.md](README.md) for what the project does and the supported Windows versions, and [docs/development.md](docs/development.md) for the crates, the build, the tests and how to debug next to the installed service.
- For a bug or an idea, open an [issue](https://github.com/dennidalpos/OnlyClean/issues) first, so the change can be discussed before work starts.
- Security problems are never reported in public issues: follow [SECURITY.md](SECURITY.md).

## Making a change

1. Keep the change focused on a single topic.
2. Run the checks that CI runs and make sure they pass:

   ```powershell
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

3. Changes to what can be deleted need a test, and must keep every rule in [docs/security.md](docs/security.md).
4. User-facing text goes in English and Italian; documentation is in English only.
5. Add a line to the `## Unreleased` section of [CHANGELOG.md](CHANGELOG.md) for anything a user would notice.
6. Use synthetic or redacted data only: no secrets, real user names, machine names or raw logs in code, tests, screenshots or issues.
7. Open a pull request against `main` and describe what changed and how you tested it.

## Licensing

OnlyClean is released under the [MIT License](LICENSE). By submitting a contribution you agree that it is licensed under the same terms, and you confirm that you have the right to license it.

Participation is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).
