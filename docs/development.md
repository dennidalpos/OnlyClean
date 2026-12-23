# Development

Requires stable Rust with the MSVC toolchain (see `rust-toolchain.toml`) on Windows x64.

## Crates

| Crate | Role |
|---|---|
| `crates/core` (`onlyclean-core`) | Levels, built-in categories, custom rules, TOML configuration, reports. No system I/O. |
| `crates/i18n` (`onlyclean-i18n`) | Language choice (Italian or English) and code-side translations: the `t!` macro and key tables. |
| `crates/engine` (`onlyclean-engine`) | User profiles, `%VAR%` and `*` expansion, path guard, scan and clean. |
| `crates/ipc` (`onlyclean-ipc`) | Protocol between the service and its clients on `\\.\pipe\OnlyClean`. |
| `crates/registry` (`onlyclean-registry`) | On-demand registry cleanup: scan, key allow-list, `.reg` backup and restore. |
| `crates/service` (`onlyclean-service`) | Windows service (LocalSystem): triggers, pipe, history, logs, Event Log. |
| `crates/cli` (`onlyclean`) | Command line: preview, clean, categories, configuration, service commands. |
| `crates/tray` (`onlyclean-tray`) | Notification-area icon and settings window (Slint), per user and without privileges. |

## Build and test

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo build --release -p onlyclean-cli
```

CI runs format, clippy, tests and a release build with the MSI on every push to `main` and on every pull request; a second job runs `cargo audit`.

`cargo audit` (`cargo install cargo-audit --locked`), run from the repository root, fails on any vulnerability, unmaintained, unsound or yanked crate not accepted in `.cargo/audit.toml`. When it fails, update the crate; if there is no fixed version, add the advisory id there with the reason.

Tests that need an elevated administrator, such as those on the owner and permissions of the service's files and on hard links planted in its data folder, run in CI. In an ordinary prompt they return at once and still show as passed.

## Translations

OnlyClean speaks Italian and English. The language comes from, in order: the `ONLYCLEAN_LANG` variable (`it` or `en`), the per-user choice in `HKCU\Software\OnlyClean\Language`, the Windows display language (`it-*` gives Italian, anything else English). The service uses the system language for its own text and the user's language for the notifications it shows in a session.

- **Tray window:** the strings in `crates/tray/ui/main.slint` are Italian, wrapped in `@tr("...")`. Their English translation is in `crates/tray/lang/en/LC_MESSAGES/onlyclean-tray.po` (no `msgctxt`), compiled into the executable.
- **Rust code:** `onlyclean_i18n::t!("italiano {n}", "English {n}")` formats in the current language; `pick` chooses between two static strings; `tr` and `Entry` tables translate by key; `plural(n, "voce", "voci")` or `plural(n, "file", "files")` gives the noun that goes with a count, in either language. In the `.slint` file use the plural form of `@tr`.
- **Messages of a report** (notes, errors, refused folders): `Msg::new(|| t!(...))` keeps both languages, because the service logs them in English and sends them to the client in its own language. It reads as text in the current language, and is sent as plain text.

`ONLYCLEAN_LANG` works in every build, which helps tests and screenshots. It changes only the process that has it: the service answers each client in the language stored for that user (tray choice or Windows), not in the client's `ONLYCLEAN_LANG`.

```powershell
$env:ONLYCLEAN_LANG = 'en'
cargo run -p onlyclean-tray -- --open
```

## Run next to the installed service

Debug builds only; release builds ignore these variables.

- `ONLYCLEAN_PIPE_NAME=OnlyCleanDev` makes the console service, the command line and the tray use `\\.\pipe\OnlyCleanDev` instead of `\\.\pipe\OnlyClean`, and accept a pipe not owned by SYSTEM. You can then test without stopping the installed service; the test tray is a separate instance.
- `ONLYCLEAN_DEV_PIPE=1` makes the clients accept the console service's pipe, which is not owned by SYSTEM.

```powershell
$env:ONLYCLEAN_PIPE_NAME = 'OnlyCleanDev'
cargo run -p onlyclean-service -- console --data-dir $env:TEMP\onlyclean-dev
cargo run -p onlyclean-cli -- service status       # in another terminal, with the same variable
cargo run -p onlyclean-tray -- --open
```

> The console service cleans at startup with the default configuration, on your real profile. Put a `config.toml` without `on_boot` in the data folder first.

`ONLYCLEAN_COLOR_SCHEME=light` or `dark` (debug builds only) draws the tray window in that theme whatever the Windows one. `ONLYCLEAN_HIDE_PROFILE=1` (debug builds only) shows the profile folder as `%USERPROFILE%` and the current account as `PC\user`; `tray-capture.ps1` sets it so no user or computer name ends up in a screenshot.

## Tray scripts

Two scripts drive a debug tray through UI Automation. Each starts its own console service on `OnlyCleanDev` with a throwaway data folder and every automatic trigger off, and stops it at the end. They press only **Scan** and, in `tray-uia-check.ps1`, **Discard** in the close prompt, so nothing is deleted or saved, and they refuse to capture the **Overview**, which shows the computer and user names, unless `ONLYCLEAN_HIDE_PROFILE` was set at the start. To check sorting, `tray-uia-check.ps1` also clicks the **Files** column header of Preview and History with the real mouse (History shows three made-up runs written to the throwaway history before the start, so no clean is needed), since the table headers have no UI Automation pattern: the window is made topmost first, the click happens only if `WindowFromPoint` finds the tray window at that point, and the cursor goes back afterwards. It also leaves a schedule change unsaved and a rule name typed on **Custom folders**, closes the window, discards and checks that the rule editor is empty when the window opens again. Don't move the mouse while it runs.

```powershell
pwsh scripts\tray-capture.ps1     # docs\images\categories.png and preview.png, English, light, 1350 x 930
pwsh scripts\tray-uia-check.ps1   # every page, the disk bar, a scan from the Overview, sorting and unsaved settings; exit code 1 on a failure
```

`-Language it`, `-Theme dark` (capture), `-OutDir <folder>` (capture) and `-NoBuild` change the defaults. The window takes the Windows accent colour, and the Preview's Scan button may show its keyboard focus outline. Start them from PowerShell, not Git Bash, whose own `whoami` makes the **Unlock settings** check fail. Run them without administrator rights, as for the published screenshots: the system categories are then listed as skipped.

Look at `preview.png` before publishing it: it lists the largest files of the first category, and when that is **User temp** it shows the names of your own temporary files.

## Build the MSI

Needs the .NET SDK for WiX v5, installed as a local tool from `dotnet-tools.json`.

```powershell
pwsh scripts\build-msi.ps1     # -> artifacts\OnlyClean-<version>-x64.msi
```

When you test an installed build, remember that the service runs the startup clean whenever it starts within 15 minutes of the Windows start, so also after an install or a restart of the service in that time.

To compare with an older version without installing it, `msiexec /a <old msi> /qn TARGETDIR=<empty folder>` only unpacks its files; run the `onlyclean.exe` found there.

WiX stays on v5 on purpose: from v6 its use requires accepting the "Open Source Maintenance Fee" license.

## Release

1. Update the version in the workspace `Cargo.toml` (and the internal dependencies), then `cargo update --workspace --offline`.
2. Turn `## Unreleased` in [CHANGELOG.md](../CHANGELOG.md) into `## X.Y.Z (date)`: the release notes are that section. Update the MSI file names in the [README](../README.md) and the [installation guide](installation.md), and the version in [CREDITS](../CREDITS.md).
3. Commit and push, build the MSI and test it on a real machine as administrator.
4. When CI is green on that commit, `git tag -a vX.Y.Z -m "OnlyClean X.Y.Z"` and `git push origin vX.Y.Z`. The `Release` workflow builds the MSI and publishes the release with its `.sha256` file and the notes.
5. Check the release page: the MSI, the notes, and the value in the `.sha256` file against the digest GitHub shows for the MSI. It differs from the hash of an MSI built locally from the same commit.
