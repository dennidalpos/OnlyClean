# Tray app

`onlyclean-tray` runs once per signed-in user, without privileges. It never deletes files itself: every scan and clean goes through the service, which identifies the user. The only exception is the user's own registry (HKCU), which the tray cleans and restores directly, with a backup.

The interface is in English or Italian, following the Windows display language; the **Language** list on the **General** page changes it for your account, at once (see [Configuration](configuration.md#language)). This page uses the English labels, with the Italian ones in parentheses.

## Icon

- **Click:** opens the window.
- **Menu:** **Open OnlyClean** (Apri OnlyClean), **Scan and clean...** (Analizza e pulisci...), **Scan** (Analizza), **Cancel** (Annulla, while something runs), **Pause for 24 hours** / **Resume automatic cleans** (Pausa per 24 ore / Riprendi le pulizie automatiche), **Exit** (Esci).
- **Tooltip:** the last clean and the space it freed.
- **Scan and clean...** does not delete straight away: it opens the window on **Preview** and scans. A framed box above the table says that the clean has not started yet: check the result, then press **Confirm: clean now** (Conferma: pulisci ora) there to clean, or **Cancel** (Annulla). Until you confirm nothing is deleted and no clean is recorded. If the scan is cancelled or fails, the confirmation stays off until a new scan finishes. The same happens if the level, the categories, the custom folders or **All users and system categories** change after the scan, so what is cleaned is always what the scan showed. The **Clean now** button on **Overview** cleans at once.
- While a scan or clean started from the window is running, **Scan** and **Scan and clean...** are greyed out in the menu.

Starting the tray again, for example from the Start menu, opens the window of the instance already running in that session.

## Notifications

When a clean ends while the tray is running, including automatic ones, a Windows notification shows the space freed, the number of files and the files skipped because they were in use. A clean that ended before the tray started, such as the startup clean before you sign in, shows only in the tooltip, on the **Overview** and in **History**.

After each clean, and when it starts, the tray also updates the recycle bin icon on the desktop, because the service empties the bin without Explorer knowing. If the tray is not running, the icon may stay full until the bin is opened.

## Window

![Levels and categories](images/categories.png)

The pane on the left lists the pages in groups, as in Windows Settings: **Home** (Overview, Preview), **Settings** (Impostazioni: Levels and categories, Schedule, Custom folders, General), **Tools** (Strumenti: Registry, History) and **About** at the bottom.

| Page | What it does |
|---|---|
| **Overview** (Panoramica) | The space the last scan found, in large type ("About X can be freed"), or a hint to scan first, with **Clean now** (Pulisci ora) and **Scan** (Analizza). Administrators can include all users and system categories. Then the free space with a bar of the used share of the system drive (red below the low-space threshold of the schedule, or 10%), pause or resume automatic cleaning, and the service state with the current user and last clean. If the service does not answer, **Try again** (Riprova) checks it again. |
| **Preview** (Anteprima) | Result of the last scan or clean by category, largest first, and the largest files of the selected category, name first and then folder (the largest category is selected after each run). Categories with nothing to clean are named in one line under the table; the **Deleted** (Eliminati) column appears only after a clean. After **Scan and clean...** from the icon menu, a framed box above the table holds **Confirm: clean now**, which starts the clean, and **Cancel**. |
| **Levels and categories** (Livelli e categorie) | The level, and a switch for each built-in category. A category the current level leaves out says which level turns it on, such as **From Deep** (Dal livello Profondo). One changed by hand is labelled **Custom** (Personalizzata); **Back to the level** (Torna al livello), shown only when there are some, undoes those changes. For a standard user the system categories are greyed out and labelled **Needs administrator** (Richiede amministratore). |
| **Schedule** (Pianificazione) | At startup, at each sign-in, every N hours, below a free-space threshold. |
| **Custom folders** (Cartelle personalizzate) | Rule editor: path (typed, or chosen with **Browse...** (Sfoglia...); a folder in your profile is written with `%USERPROFILE%`, `%LOCALAPPDATA%` or `%APPDATA%` so the rule applies to every user), include and exclude patterns, minimum age and size, action, subfolders. **Test rule** (Prova regola) lists the matching files with your own rights and deletes nothing. **Remove** (Rimuovi) takes the selected rule off the list. |
| **General** (Generale) | The **Language** (Lingua) of the interface: Automatic (as Windows), Italiano or English. It applies at once and only to your account, without **Save settings**. **Files in use** (File in uso): delete them at the next restart instead of skipping them. |
| **Registry** (Registro) | On-demand registry cleanup with backups and restore. See [Registry cleanup](registry.md). |
| **History** (Storico) | Past cleans: when, why, for whom, space freed, files, errors. A standard user sees their own cleans and those for every user; an administrator sees all. |
| **About** (Informazioni) | Version, licenses and the path of the configuration file. |

The window reads its data again each time it opens, every 30 seconds and after each clean.

In **Preview** and **History** a click on a column header sorts the table by that column; a second click reverses the order.

During a scan or clean started from the window, a progress bar with the current category and a **Cancel** (Annulla) button appear at the bottom on every page.

Settings changed in the window apply only after **Save settings** (Salva impostazioni). A page with unsaved changes shows • after its name in the left pane. Closing the window with unsaved changes asks first: **Save** (Salva), **Discard** (Scarta) or **Cancel** (Annulla).

## Administrator actions

Saving settings, pausing or resuming, cancelling a clean started by someone else, and cleaning or restoring the system registry (HKLM) need an elevated administrator.

When the tray is not elevated it starts an elevated copy of itself through UAC for that one request. The request travels on the command line, visible in the UAC details, never in a file. After an HKLM registry clean the tray reports how many entries were removed and the name of the backup.

### Unlock settings

An administrator whose window is not elevated (the usual case with UAC on) sees **Unlock settings** (Sblocca impostazioni), with the UAC shield, under **Settings** in the left pane, on every page. After one UAC confirmation the window reopens elevated on the same page, with the changes not yet saved, and this window hides. In the elevated window the system categories can be changed and everything is saved without further prompts; closing it ends it. The tray icon keeps running without privileges.

- The unsaved changes travel on the command line, like the requests above. If they are too many to fit (thousands of custom folders), nothing is unlocked and the window says so: save or discard them, then press **Unlock settings** again.
- A rule typed in the **Custom folders** editor but not yet added with **Apply** is applied first, so it travels too. If it is not valid, the window shows the error and nothing is unlocked. The editor of the window that hides is then emptied, so the rule is only in the elevated one.
- If the UAC prompt is declined, nothing changes and the window shows why.
- A standard user does not see the button: the system categories stay greyed out, and saving still asks for an administrator's credentials.

## Development

```powershell
cargo run -p onlyclean-tray -- --open
```

To try it next to the installed tray and service, see [Development](development.md#run-next-to-the-installed-service).
