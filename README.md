<div align="center">

# OnlyClean

**Automatic temp and cache cleanup for Windows: a service, a tray app and a command line, in Rust.**

[![CI](https://github.com/dennidalpos/OnlyClean/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/dennidalpos/OnlyClean/actions/workflows/ci.yml)
[![Release](https://img.shields.io/badge/release-0.2.6-blue)](https://github.com/dennidalpos/OnlyClean/releases)
![Platform](https://img.shields.io/badge/Windows%2010%20%7C%2011%20%7C%20Server%202016%2B-x64-0078D4)
![Rust](https://img.shields.io/badge/Rust-stable-B7410E)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

![The OnlyClean window after a scan](docs/images/preview.png)

</div>

OnlyClean frees disk space by removing the files Windows and applications leave behind: temp folders, browser and shader caches, error reports, old update downloads and logs. It runs as a Windows service, cleans on the schedule you choose and never follows a link out of the folders it is meant to clean.

> The tray window follows the Windows display language: Italian on Italian Windows, English everywhere else. Each user can switch it on the General page.

## Highlights

- **Set and forget.** Cleans at startup, when a user signs in, every N hours or when the system drive runs low on space.
- **Three levels.** Light, Standard and Deep, with 18 built-in categories that you can switch one by one.
- **Your own folders.** Custom rules with `%VAR%` paths, `*` wildcards, include/exclude patterns, minimum age and size, and a dry-run "test rule" button.
- **Safe by design.** Protected folders are hard-coded, every folder and file is opened and deleted through a verified handle, and links are never followed. See [Security](docs/security.md).
- **Least privilege.** Every signed-in user cleans their own profile. Settings, system categories and other profiles need an elevated administrator (UAC).
- **Preview first.** Scan to see what would go, by category and largest files, with live progress and cancel.
- **Registry, on request only.** Conservative registry cleanup with mandatory preview and `.reg` backups you can restore.
- **Ready to deploy.** One MSI for interactive or silent installs (GPO, Intune, SCCM), with in-place upgrades.

## Install

Download `OnlyClean-<version>-x64.msi` from the [latest release](https://github.com/dennidalpos/OnlyClean/releases) and run it, or install it silently:

```powershell
msiexec /i OnlyClean-0.2.6-x64.msi /qn LEVEL=standard LAUNCHTRAY=1
```

Requirements: Windows 10 1607 or later, Windows 11, or Windows Server 2016–2025, x64. The MSI is not signed yet, so SmartScreen may ask for confirmation; each release has a `.sha256` file to check the download. All installer options are in the [installation guide](docs/installation.md).

## Quick start

After installing, the OnlyClean icon sits in the notification area and the service cleans at every startup at the Standard level.

- **Window:** click the icon, or open **OnlyClean** from the Start menu. Pick a level, choose when to clean, add folders and preview a clean.
- **Clean now:** right-click the icon and choose **Clean now...** (Pulisci ora...): the window shows what would be cleaned and **Confirm: clean now** (Conferma: pulisci ora) starts the clean. **Scan** (Analizza) only previews.
- **Command line:**

```powershell
onlyclean scan -v            # preview: nothing is deleted
onlyclean clean              # shows the preview and asks before deleting
onlyclean service status     # state, last run and settings of the service
```

![Levels and categories](docs/images/categories.png)

## Documentation

| Guide | What is in it |
|---|---|
| [Installation](docs/installation.md) | MSI options, silent deployment, upgrades, uninstall |
| [Tray app](docs/tray.md) | Icon menu, window tabs, notifications, administrator actions |
| [Configuration](docs/configuration.md) | Levels, every built-in category, schedule, custom rules, `config.toml` |
| [Command line](docs/cli.md) | `onlyclean` commands, the service commands, exit codes |
| [Service](docs/service.md) | Triggers, data folder, Event Log, pipe permissions, progress and cancel |
| [Registry cleanup](docs/registry.md) | Categories, protections, backups and restore |
| [Security](docs/security.md) | What can never be cleaned and how links are handled |
| [Development](docs/development.md) | Crates, build, tests, debugging next to the installed service, releases |
| [Roadmap](docs/ROADMAP.md) · [Changelog](CHANGELOG.md) | Where the project is going and what changed |

## License

MIT, see [LICENSE](LICENSE). Copyright (c) 2026 Danny Perondi. The interface is built with [Slint](https://slint.dev) under its royalty-free license.
