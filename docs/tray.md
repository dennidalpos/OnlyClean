# Tray app

`onlyclean-tray` runs once per signed-in user, without privileges. It never deletes files itself: every scan and clean goes through the service, which identifies the user. The only exception is the user's own registry (HKCU), which the tray cleans and restores directly, with a backup.

The interface is in English or Italian, following the Windows display language; the **Language** list in the **About** tab changes it for your account, at once (see [Configuration](configuration.md#language)). This page uses the English labels, with the Italian ones in parentheses.

## Icon

- **Click:** opens the window.
- **Menu:** **Open OnlyClean** (Apri OnlyClean), **Clean now...** (Pulisci ora...), **Scan** (Analizza), **Cancel** (Annulla, while something runs), **Pause for 24 hours** / **Resume automatic cleans** (Pausa per 24 ore / Riprendi le pulizie automatiche), **Exit** (Esci).
- **Tooltip:** the last clean and the space it freed.
- **Clean now...** does not delete straight away: it opens the window on **Preview** and scans. Check the result, then press **Confirm: clean now** (Conferma: pulisci ora) to clean, or **Cancel** (Annulla).
- While a scan or clean started from the window is running, Scan and Clean now are greyed out in the menu.

Starting the tray again, for example from the Start menu, opens the window of the instance already running in that session.

## Notifications

When a clean ends, including automatic ones, a Windows notification shows the space freed, the number of files and the files skipped because they were in use.

## Window

![Levels and categories](images/categories.png)

| Tab | What it does |
|---|---|
| **Overview** (Panoramica) | Service state, current user, last clean, free space with a bar of the used share of the system drive (red below the low-space threshold of the schedule, or 10%) and the space the last scan found; Scan, Clean now, pause or resume automatic cleaning. Administrators can include all users and system categories. |
| **Levels and categories** (Livelli e categorie) | The level, and a switch for each built-in category with its scope and level. A category changed by hand is labelled **Custom** (Personalizzata) until you go back to the level only. For a standard user the system categories are greyed out and labelled **Needs administrator** (Richiede amministratore). Also: delete files in use at the next restart. |
| **Schedule** (Pianificazione) | At startup, at each sign-in, every N hours, below a free-space threshold. |
| **Custom folders** (Cartelle personalizzate) | Rule editor: path (typed, or chosen with **Browse...** (Sfoglia...); a folder in your profile is written with `%USERPROFILE%`, `%LOCALAPPDATA%` or `%APPDATA%` so the rule applies to every user), include and exclude patterns, minimum age and size, action, subfolders. **Test rule** (Prova regola) lists the matching files with your own rights and deletes nothing. **Remove rule** (Rimuovi regola) takes the selected rule off the list. |
| **Preview** (Anteprima) | Result of the last scan or clean by category, largest first, and the largest files of the selected category (the largest category is selected after each run). Categories with nothing to clean are named in one line under the table; the **Deleted** (Eliminati) column appears only after a clean. After **Clean now...** from the icon menu, the **Confirm: clean now** button starts the clean. |
| **History** (Storico) | Past cleans: when, why, for whom, space freed, files, errors. |
| **Registry** (Registro) | On-demand registry cleanup with backups and restore. See [Registry cleanup](registry.md). |
| **About** (Informazioni) | Version, licenses and the **Language** (Lingua) of the interface: Automatic (as Windows), Italiano or English. |

In **Preview** and **History** a click on a column header sorts the table by that column; a second click reverses the order.

During a scan or clean started from the window, a progress bar with the current category and a **Cancel** (Annulla) button appear at the bottom on every tab.

Settings changed in the window apply only after **Save settings** (Salva impostazioni). A tab with unsaved changes shows • after its title. Closing the window with unsaved changes asks first: **Save** (Salva), **Discard** (Scarta) or **Cancel** (Annulla).

## Administrator actions

Saving settings, pausing or resuming, cancelling a clean started by someone else, and cleaning or restoring the system registry (HKLM) need an elevated administrator.

When the tray is not elevated it starts an elevated copy of itself through UAC for that one request. The request travels on the command line, visible in the UAC details, never in a file. After an HKLM registry clean the tray reports how many entries were removed and the name of the backup.

## Development

```powershell
cargo run -p onlyclean-tray -- --open
```

To try it next to the installed tray and service, see [Development](development.md#run-next-to-the-installed-service).
