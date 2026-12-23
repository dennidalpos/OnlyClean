<div align="center">

# OnlyClean

### Free disk space on Windows, automatically and safely.

A Windows service that removes temp files, caches, error reports and old update downloads on a schedule you set, with a tray app, a command line and one MSI for every PC in the office.

[![CI](https://github.com/dennidalpos/OnlyClean/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/dennidalpos/OnlyClean/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/dennidalpos/OnlyClean)](https://github.com/dennidalpos/OnlyClean/releases/latest)
![Platform](https://img.shields.io/badge/Windows%2010%20%7C%2011%20%7C%20Server%202016%2B-x64-0078D4)
![Rust](https://img.shields.io/badge/Rust-stable-B7410E)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

**[⬇ Download the latest MSI](https://github.com/dennidalpos/OnlyClean/releases/latest)** · [Installation guide](docs/installation.md) · [Documentation](#documentation)

![The OnlyClean window after a scan](docs/images/preview.png)

</div>

## Why OnlyClean

Windows and the applications on it keep writing files they never take back: temp folders, browser and GPU shader caches, crash dumps, error reports, Windows Update downloads, setup logs. On a single PC that is a few gigabytes; on a terminal server or a fleet of office PCs it is a full disk and a help-desk ticket.

OnlyClean cleans them for you, in the background, without asking anyone to remember. It is built for the people who look after Windows machines:

- **Home users** who want a cleaner that runs by itself and never touches their documents.
- **IT administrators** who need one silent MSI, policy-friendly settings and a clean that works the same on Windows 11 and Windows Server.
- **Terminal server and shared PCs**, where every user's profile fills up on its own and only a service can keep up.

## Features

### Set and forget

- Cleans **at startup**, **when a user signs in**, **every N hours** or **when the system drive runs low**.
- Runs as a Windows service: nobody has to be signed in, nothing to keep open.
- Notifications tell you how much was freed; the history keeps the last 500 cleans.

### Three levels, 24 categories

- **Light**, **Standard** and **Deep**, each a superset of the one before.
- Every category can be switched on or off on its own, with a description of what it touches.
- Your own folders with **custom rules**: `%VAR%` paths, `*` wildcards, include and exclude patterns, minimum age and size, and a **Test rule** button that shows what would go before you save.

### See before you delete

- **Scan** shows what would be removed, by category and by largest file, with live progress and cancel.
- **Scan and clean...** from the tray menu opens the preview first and waits for **Confirm: clean now**.
- On the command line, `onlyclean scan` never deletes and `onlyclean clean` asks before it does.

### Built for administrators

- **One MSI** for interactive or silent installs, with the level and the tray as properties: ready for **GPO, Intune and SCCM**, and a `config.toml` you can copy to every PC.
- In-place upgrades keep the service settings.
- Each user cleans their own profile; settings, system categories and other profiles need an elevated administrator, and a non-elevated administrator gets an **Unlock settings** button that asks UAC once.
- Every clean is written to the **Windows Event Log**.

### Registry, only when you ask

- Conservative registry cleanup with a mandatory preview and a `.reg` backup of everything it removes, restorable from the window or the command line. It never runs on a schedule. See [Registry cleanup](docs/registry.md).

### English and Italian

- The window follows the Windows display language, and each user can switch it on the General page.

![Levels and categories](docs/images/categories.png)

## What it cleans

| Level | Categories |
|---|---|
| **Light** | User temp, Windows temp, Explorer thumbnails |
| **Standard** | + Explorer icon cache, Windows Internet cache, Edge/Chrome/Brave/Vivaldi/Opera caches, Firefox and Thunderbird caches, GPU shader caches (DirectX, NVIDIA, AMD, Intel), Microsoft Store app caches (WhatsApp and Teams included), Remote Desktop cache, error reports, Delivery Optimization, system logs and OneDrive/Google Drive logs older than 30 days |
| **Deep** | + crash dumps, Windows Update downloads older than 10 days, NVIDIA installer downloads older than 30 days, Recycle Bin |
| **By hand only** | npm cache, Prefetch |

Browser history, passwords, cookies and site data are never touched. Temp files younger than 24 hours are kept, so a setup that is still running does not lose its files. Every folder and filter is listed in the [configuration guide](docs/configuration.md#built-in-categories).

## Safe by design

OnlyClean deletes files as LocalSystem in folders that ordinary users can write to, so its rules are in the code and no setting can relax them:

- **Protected folders are hard-coded.** Drive roots, `Windows`, `System32`, `WinSxS`, `Program Files`, user profiles, Documents, Desktop and Pictures can never be a cleaning target. The guard also protects common OneDrive, Dropbox, Google Drive, iCloud and Box folders directly under each user profile; it cannot discover sync roots relocated elsewhere, so do not add those as custom rules.
- **Links are never followed.** Every folder is opened through a handle, its real path is checked, and listing and deleting go only through that handle. A folder swapped for a junction during a clean is refused.
- **Least privilege.** The tray never deletes anything itself; the service identifies each caller and cleans a user's folders with that user's own token.
- **Files in use are skipped**, never forced. A browser that is open keeps its cache.

Read the details in [Security](docs/security.md).

## OnlyClean and the Windows tools

| | Disk Cleanup | Storage Sense | OnlyClean |
|---|:---:|:---:|:---:|
| Runs by itself (schedule or low disk) | | ✓ | ✓ |
| Cleans at startup, before anyone signs in | | | ✓ |
| Cleans every user's profile on a shared PC or terminal server | | | ✓ |
| Chromium and Firefox caches, every profile | | | ✓ |
| GPU shader caches (DirectX, NVIDIA, AMD, Intel) | partly | partly | ✓ |
| Your own folders, with patterns, age and size filters | | Downloads only | ✓ |
| Preview of the largest files before deleting | | | ✓ |
| Silent MSI for GPO / Intune / SCCM | | | ✓ |

OnlyClean does not replace component store cleanup (`DISM /StartComponentCleanup`) or the removal of previous Windows installations: those stay with Windows.

## Install

Download `OnlyClean-<version>-x64.msi` from the [latest release](https://github.com/dennidalpos/OnlyClean/releases/latest) and run it, or install it silently:

```powershell
msiexec /i OnlyClean-0.2.9-x64.msi /qn LEVEL=standard LAUNCHTRAY=1
```

**Requirements:** Windows 10 1607 or later, Windows 11, or Windows Server 2016–2025, x64.

The MSI is not code-signed yet, so SmartScreen may ask for confirmation; each release has a `.sha256` file to check the download. All installer options are in the [installation guide](docs/installation.md).

## Quick start

After installing, the OnlyClean icon sits in the notification area and the service cleans at every startup at the Standard level.

1. **Open the window:** click the icon, or open **OnlyClean** from the Start menu.
2. **Pick a level and when to clean**, and add your own folders if you need them.
3. **Scan** to see what would go, then **Clean now**.

From the command line:

```powershell
onlyclean scan -v            # preview: nothing is deleted
onlyclean clean              # shows the preview and asks before deleting
onlyclean service status     # state, last run and settings of the service
```

## FAQ

**Will it delete my documents or downloads?**
No. Only the folders of the categories listed above are cleaned. Documents, Desktop, Pictures, the profile root and synced folders are protected in the code; Downloads is cleaned only if you add a custom rule for it, and a new rule starts as report-only.

**Will I be logged out of websites?**
No. Only browser caches are removed; cookies, history, passwords and site data stay.

**Does it slow the PC down?**
Cleaning is I/O only and runs at the moments you choose. Prefetch, the one category that would slow down the next application starts, is off at every level.

**Can I try it without deleting anything?**
Yes: **Scan** in the window and `onlyclean scan` only list what would go.

**How do I uninstall it?**
From **Settings › Apps** or with `msiexec /x`. The programs, the service and the shortcuts are removed; configuration, history and logs stay in `%ProgramData%\OnlyClean` until you delete it. See [Uninstall](docs/installation.md#uninstall).

**Is ARM64 supported?**
Not yet: the MSI is x64 only.

## Documentation

| Guide | What is in it |
|---|---|
| [Installation](docs/installation.md) | MSI options, silent deployment, upgrades, uninstall |
| [Tray app](docs/tray.md) | Icon menu, window pages, notifications, administrator actions |
| [Configuration](docs/configuration.md) | Levels, every built-in category, schedule, custom rules, `config.toml` |
| [Command line](docs/cli.md) | `onlyclean` commands, the service commands, exit codes |
| [Service](docs/service.md) | Triggers, data folder, Event Log, pipe permissions, progress and cancel |
| [Registry cleanup](docs/registry.md) | Categories, protections, backups and restore |
| [Security](docs/security.md) | What can never be cleaned and how links are handled |
| [Development](docs/development.md) | Crates, build, tests, debugging next to the installed service, releases |
| [Roadmap](docs/ROADMAP.md) · [Changelog](CHANGELOG.md) | Where the project is going and what changed |

## Support and contributing

Found a bug? [Open an issue](https://github.com/dennidalpos/OnlyClean/issues) with the OnlyClean and Windows versions, the steps and what you expected. Remove user names and paths from logs first. Security problems go through the [security policy](SECURITY.md), never a public issue. To work on the code, read [CONTRIBUTING.md](CONTRIBUTING.md) and the [development guide](docs/development.md).

## License

MIT, see [LICENSE](LICENSE). Copyright (c) 2026 Danny Perondi. The interface is built with [Slint](https://slint.dev) under its royalty-free license; other components are listed in [CREDITS.md](CREDITS.md).
