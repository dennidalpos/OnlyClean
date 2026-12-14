# Tray app

`onlyclean-tray` runs once per signed-in user, without privileges. It never deletes files itself: every scan and clean goes through the service, which identifies the user. The only exception is the user's own registry (HKCU), which the tray cleans and restores directly, with a backup.

The interface is in Italian; English translations are given in parentheses.

## Icon

- **Click:** opens the window.
- **Menu:** **Apri OnlyClean** (Open), **Pulisci ora** (Clean now), **Analizza** (Scan), **Annulla** (Cancel, while something runs), **Pausa per 24 ore** / **Riprendi** (Pause for 24 hours / Resume), **Esci** (Exit).
- **Tooltip:** the last clean and the space it freed.
- While a scan or clean started from the window is running, Scan and Clean now are greyed out in the menu.

Starting the tray again, for example from the Start menu, opens the window of the instance already running in that session.

## Notifications

When a clean ends, including automatic ones, a Windows notification shows the space freed, the number of files and the files skipped because they were in use.

## Window

![Levels and categories](images/categories.png)

| Tab | What it does |
|---|---|
| **Panoramica** (Overview) | Service state, current user, last clean, free space; Scan, Clean now, pause or resume automatic cleaning. Administrators can include all users and system categories. |
| **Livelli e categorie** (Levels and categories) | The level, and a switch for each built-in category. A category changed by hand is marked with • until you go back to the level only. Also: delete files in use at the next restart. |
| **Pianificazione** (Schedule) | At startup, at each sign-in, every N hours, below a free-space threshold. |
| **Cartelle personalizzate** (Custom folders) | Rule editor: path, include and exclude patterns, minimum age and size, action, subfolders. **Prova regola** (Test rule) lists the matching files with your own rights and deletes nothing. |
| **Anteprima** (Preview) | Result of the last scan or clean by category, and the largest files of the selected category. |
| **Storico** (History) | Past cleans: when, why, for whom, space freed, files, errors. |
| **Registro** (Registry) | On-demand registry cleanup with backups and restore. See [Registry cleanup](registry.md). |
| **Informazioni** (About) | Version and licenses. |

During a scan or clean started from the window, a progress bar with the current category and a **Annulla** (Cancel) button appear at the bottom on every tab.

Settings changed in the window apply only after **Salva impostazioni** (Save settings).

## Administrator actions

Saving settings, pausing or resuming, cancelling a clean started by someone else, and cleaning or restoring the system registry (HKLM) need an elevated administrator.

When the tray is not elevated it starts an elevated copy of itself through UAC for that one request. The request travels on the command line, visible in the UAC details, never in a file. After an HKLM registry clean the tray reports how many entries were removed and the name of the backup.

## Development

```powershell
cargo run -p onlyclean-tray -- --open
```

To try it next to the installed tray and service, see [Development](development.md#run-next-to-the-installed-service).
