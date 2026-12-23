# Changelog

The notes of each GitHub release are the section of its version. The MSIs are not signed yet: Windows SmartScreen may ask for confirmation when you open one. The `.sha256` file attached to each release checks the download:

```powershell
(Get-FileHash .\OnlyClean-<version>-x64.msi -Algorithm SHA256).Hash
```

## 0.3.0 (2026-12-23)

- New category **npm cache**, off at every level: it empties the package cache of npm (Node.js), often more than 1 GB on a developer's PC. npm downloads the packages again when it needs them.
- New category **Thunderbird cache**, from the Standard level: it is skipped while Thunderbird is open, like a browser's, and never touches mail.
- New category **Store app web caches**, from the Standard level: the caches of Microsoft Store apps built on WebView2, such as WhatsApp and Teams, which can take hundreds of MB. An app that is open keeps its cache; chats, sign-ins and other data are never touched.
- **Crash dumps (system)**, at the Deep level, now also removes `C:\Windows\MEMORY.DMP`, the full dump of the last blue screen, which can take several GB. The Windows folder itself stays protected.
- New category **Icon cache**, from the Standard level: File Explorer's `iconcache_*.db` files, rebuilt by Windows. Those in use are skipped.
- New category **OneDrive and Google Drive logs**, from the Standard level: log files older than 30 days of the two programs. Synced files are never touched.
- **Edge, Chrome and similar caches** now also removes the temporary usage statistics in `User Data\BrowserMetrics`, with the browser closed.
- New category **NVIDIA installer downloads**, at the Deep level: driver packages downloaded by GeForce Experience or NVIDIA App, or extracted by the installer, more than 30 days ago. The installed driver is not touched.
- Registry: new category **User PATH**, which proposes the entries of your PATH whose folder no longer exists. As for the rest of the registry it works only on request, with a preview and a backup. The machine's PATH is never touched.

## 0.2.9 (2026-12-23)

- Service, command line: files and folders whose path is longer than about 260 characters, or whose name ends with a dot or a space, are now cleaned. Before, such files were counted as found but stayed on the disk, and deeper folders were not even listed, with no error.
- Command line: a custom rule with the `recycle_bin` action never deletes a file for good any more. On a drive without a recycle bin, such as a network or USB drive, or when the file is too large for the bin, Windows deleted it permanently and the clean reported it as moved. Now the file stays and the report shows an error.
- Registry: installed programs are no longer proposed as orphans when their command has no quotes and its folder has a space in the name (for example `C:\Program Files\App\remove.bat /S`). When it is not clear which file a command runs, the entry is not proposed.
- Registry: restoring a backup, or cleaning, no longer stops on some key names with accented or other non-English letters.
- Command line, registry backups and custom rules: five error messages that were always in Italian now follow the language.
- Service: when free space runs low during a pause, the clean now starts at the first check after the pause. Before, it could wait up to 6 more hours, and the log said it had started.
- Service: emptying the recycle bin no longer leaves behind folders that contained a `desktop.ini` file, such as a deleted copy of Pictures.
- Tray: after **Scan and clean...**, changing the level, the categories, the custom folders or **All users** turns the confirmation off until a new scan. Before, it stayed on and the clean could remove more than the scan had shown.
- Service: `service.log` and the Event Log are now always in English, including the notes and errors of a clean, which followed the language of whoever started it. Folders refused by the protection rules are no longer listed in the Event Log, which every user can read: it gives only their number, and `service.log` has the details.

## 0.2.8 (2026-12-23)

- Browser caches: a browser that is open keeps its cache, and the clean stops touching it if the browser starts meanwhile. Before, files were deleted under it, which could leave pages without styles or images until they were reloaded. The report and `logs\service.log` name the browsers left alone; closed browsers are cleaned as before.
- Browser caches: the cache of current Opera versions, now inside a profile folder, is found and cleaned again. Before, it was skipped.
- Tray: the desktop's recycle bin icon is updated after each clean and when the tray starts. The service empties the bin without Explorer knowing, so the icon stayed full until the bin was opened.
- Tray: **Clean now...** in the icon menu is now **Scan and clean...**, and on **Preview** the confirmation is in a framed box above the table that says the clean has not started yet. **Clean now** on **Overview** still cleans at once. After a cancelled or failed scan the confirmation stays off until a scan finishes.
- English texts say "1 file", "1 error", "1 entry" instead of "1 files", "1 errors", "1 entries". Italian texts do the same: "1 voce", "1 errore", "1 valore", "1 cartella".
- Tray: **History** shows Freed, Files and Errors in full (they were cut to "..."), and at the minimum window size the **Preview** columns and the **Custom folders** form are no longer cut off. The largest files show their name first, then the folder. The progress bar no longer swells to the height of the Cancel button.
- Tray: simpler pages and shorter texts. **Overview** starts with the space to free and the disk; the configuration path is now on **About**. **Levels and categories** names a level only on the categories the current one leaves out, and **Back to the level** (was **Use the level only**) shows only when a category was changed by hand. **Registry** shows its selection and backup buttons only when there is something to act on. The **Refresh** buttons are gone: the window reads its data again when it opens.
- Command line: `onlyclean registry backups` lists the system registry (HKLM) backups to every user, as the tray does; it used to say they were visible to administrators only. Restoring them still needs an administrator.
- Tray, **Custom folders**: after **Unlock settings**, **Discard** or **Discard changes** the rule editor is emptied. The rule stayed there, so the next **Unlock settings** carried it again, or stopped with a duplicate name if it had been saved in the administrator window.
- Custom rules: the `custom:` id is now in lower case for non-ASCII letters too ("Àrea" is `custom:àrea`, before `custom:Àrea`), as documented. Scripts that use `--only` with an id containing an upper-case non-ASCII letter must be updated. Two rules whose names differ only in the case of such letters now count as a duplicate name.
- Tray: an administrator whose window is not elevated can press **Unlock settings** (with the UAC shield) in the left pane. After one UAC confirmation the window reopens elevated on the same page, keeping the unsaved changes: the system categories can be changed and saved without further prompts. A rule typed in the **Custom folders** editor but not yet applied is applied first and travels too. The tray icon stays unprivileged; standard users see no change.
- Service, privacy: a standard user sees only their own cleans and those for every user in **History**, in the last clean of the **Overview** and in `onlyclean service history`; an administrator still sees all. `state.json`, `history.jsonl` and `logs\` in `%ProgramData%\OnlyClean` are now readable only by SYSTEM and Administrators, existing files included.
- Service: after a clean, `logs\service.log` lists the files and folders that could not be cleaned and why (at most 20 per category). Until now only their number was recorded, in the Event Log and in **History**.
- Service: after a clean, `logs\service.log` also says what each category freed (files, size, files in use, errors) and which categories found nothing, so you can tell, for example, whether the startup clean emptied the recycle bin. The Event Log keeps the totals only.
- Service, command line: a file that a program has mapped in memory, such as the thumbnail caches while Explorer is running, now counts as in use instead of as an "Access is denied" error. The startup clean used to report such errors at every start. The same goes for a file already deleted that a program still holds open: Windows removes it when the program closes it.
- Service, command line, security: deleting a read-only file that has another name elsewhere (a hard link) no longer clears the read-only attribute of the file that stays. Before Windows 10 1809 and Windows Server 2019 such a file is left alone and reported as an error.
- Service, security: `service.log` is written only once the data folder has been verified. If the folder is refused at startup (for example because it is a link), the reason is only in the Event Log.
- Service: `history.jsonl` always keeps the last 500 runs. It used to drop to 250 once it went over 500.
- Installer: an upgrade now also removes OnlyClean 0.2.5 or earlier. Those versions had an Italian package, so upgrades from them to 0.2.6 or 0.2.7 left a second OnlyClean entry in **Installed apps**; installing this version removes it.
- Installer: the tray started by the **Finish** button is never elevated, even when the MSI was started from an administrator prompt.
- Command line: `onlyclean clean --json` no longer deletes without asking. It asks on stderr like `clean` does and, if the answer is no, prints the preview as JSON; scripts pass `--yes` as before.
- Service, security: on startup the permissions of `config.toml` are reset so only SYSTEM and Administrators can change it (Users can read it). A `config.toml` whose owner cannot be verified, or that is not a regular file, is now ignored in favour of the defaults.
- Service, security: on startup `%ProgramData%\OnlyClean`, `logs\` and `backups\` are given to Administrators with their permissions, a link in place of one of them stops the start, and links or hard links among their files are removed. A standard user may create that folder before the install, and as its owner could have made the service write or change the permissions of other files. The file a removed hard link pointed to keeps its content and permissions. A registry backup not owned by SYSTEM or Administrators is no longer restored.
- Command line, security: the default `config.toml` is used only if it belongs to SYSTEM, Administrators, TrustedInstaller or the user running the command; otherwise the command stops with an error. Without the service, another user could have put there custom folders for an administrator to clean. A file given with `--config` is not checked.
- Service: a client that stops reading progress no longer holds a scan or clean: the write times out and the run stops. Two registry cleans at the same moment no longer overwrite each other's backup file.
- Service: the **Every N hours** clean now counts from the service start, as documented. After a restart, or a power-on after a long time off, it used to run again right after the startup clean.
- Command line: an invalid configuration file is described once; its error used to be printed twice.
- Docs: `ONLYCLEAN_LANG` does not change the messages that `onlyclean service ...` receives from the service, which follow the user's language. Docs: how the `custom:` id of a custom rule is written, and that a clean ended before the tray started (such as the startup clean) shows no notification.
- Docs: `onlyclean service clean` deletes at once, with no preview, question or `--yes`; run `onlyclean service scan` first to see what it would clean.
- Docs: synced folders are protected by name only when they sit directly under a user profile (OneDrive, Dropbox, Google Drive, iCloud, Box); sync roots moved elsewhere are not detected and must not be added as custom rules.
- Docs: the startup clean empties the recycle bin before sign-in, so a file a sync client moves there afterwards stays until the next clean; **Scan and clean...** from the tray menu deletes nothing until **Confirm: clean now**, while **Clean now** on **Overview** cleans at once.
- Development: `scripts\tray-uia-check.ps1` now checks sorting on History too, on three made-up runs written to the throwaway history of the test service, and that **Unlock settings** shows only for an administrator whose tray is not elevated.

## 0.2.7 (2026-12-15)

- Tray: the eight tabs are replaced by a pane on the left, as in Windows Settings, with the pages in groups: **Home** (Overview, Preview), **Settings** (Levels and categories, Schedule, Custom folders, General), **Tools** (Registry, History) and **About**. The **Overview** starts with the cleaning: the space the last scan found in large type, or a hint to scan, with **Clean now** and **Scan**. A new **General** page holds the **Language** (moved from About) and **Files in use** (moved from Levels and categories).
- Tray, accessibility: secondary text (hints, descriptions, labels, empty lists) uses the Windows 11 secondary text colour, readable at 4.5:1 or more in light and dark mode. Screen readers name each registry entry's check box, and the labels of the Overview facts widen for longer translations instead of being cut.
- Tray: the **Overview** and the rule editor of **Custom folders** are split into framed groups (Service, Cleaning, Automatic cleans; Rule, Which files, What to do). The progress bar moves on its own while a scan is still counting, and a spinner shows while the registry is scanned.
- Tray: a click on a column header sorts **Preview** and **History**, a second click reverses the order. Sizes, file counts and dates sort by their value, not by their text (10 MB comes after 9 KB), and in Preview the selected category stays selected.
- Tray: categories, **Files in use** and the **Schedule** options are on/off switches instead of check boxes. Check boxes stay where you pick items, such as registry entries.
- Tray: a tab with unsaved settings shows • after its title, and closing the window with unsaved settings asks first: **Save**, **Discard** or **Cancel**. In **Custom folders** the button that takes a rule off the list is now **Remove rule**, so it is not confused with the **Delete** action of a rule.
- Tray, **Levels and categories**: scope and level of each category are shown as a small label (Per user · from Standard), and a category changed by hand is labelled **Custom** instead of marked with •. For a standard user the system categories are greyed out and labelled **Needs administrator**, and **Use the level only** leaves them as they are.
- Tray, **Preview**: categories are sorted largest first and the largest one is selected, so its biggest files show at once. Categories with nothing to clean are listed in one line under the table instead of rows of zeros. The **Deleted** column appears only after a clean, and the result of a scan is no longer repeated at the bottom of the window.
- Translations: the last messages that stayed in Italian with the English interface are now translated: a folder outside its user's profile, the current user's recycle bin in the report, a failed move to the recycle bin, and a value outside a key in a `.reg` file.

## 0.2.6 (2026-12-14)

- Categories: new standard Windows 10/11 paths. Windows temp now includes `%WINDIR%\SystemTemp` (the SYSTEM temp folder introduced by the 2024 updates) and the temp folders of the LocalService and NetworkService accounts. Old system logs also include WindowsUpdate, waasmedic, SIH, NetSetup and DPX.
- Categories: the Chromium browser cache also covers the Beta, Dev and Canary channels of Edge and Chrome, Brave, Vivaldi and Opera, plus the GPU shader caches (GrShaderCache, ShaderCache, Dawn). Firefox also includes its startup cache. The shader cache includes the NVIDIA, AMD and Intel driver caches.
- New categories (Standard level): Microsoft Store app caches (caches and temp files of Store apps older than 24 hours) and the Remote Desktop cache.
- Configuration: an unknown category in `[providers]` (for example from another version) is ignored with a warning in the service log and in `onlyclean config check`. Before, it invalidated the whole file and the service fell back to the default settings.
- Tray: while a scan or clean started from the window is running, Scan and Clean now are greyed out in the icon menu. Before, a second request got "the service is already cleaning" and hid the progress of the first.
- Tray: shorter window (minimum height 520 px, the Overview tab scrolls), error messages readable in dark mode too, accessible labels for screen readers on fields and selectors, "Deselect all" in the Registry tab, the UAC hint only for non-administrators.
- Documentation in English, with the README as a landing page and the guides in `docs/`.
- Languages: groundwork for an Italian and English interface. The language follows Windows (`it-*` gives Italian, anything else English), a per-user choice in `HKCU\Software\OnlyClean\Language` overrides it, and the `ONLYCLEAN_LANG` variable forces it for tests.
- Tray in English and Italian: the window, the icon menu, the notifications, the category names and descriptions and the registry cleanup. The **About** tab has a **Language** list (Automatic, Italiano, English) that applies at once. Category names in previews and progress are shown in the tray's language, whatever the service's language.
- Command line and service in English and Italian: `onlyclean` follows the same language as the tray; the service answers each user in their own language and uses the system language for automatic cleans. The service log and the Event Log are now always in English. Error messages of the configuration, the engine and the pipe are translated too. With `--json`, text values (category names, notes) follow the language; field names and ids do not change.
- Tray: empty lists now say what to do instead of showing a blank area: "No cleans recorded yet" in History, "Press Scan to see what would be cleaned" in Preview, "No rules yet: press New" in Custom folders and "Press "Scan the registry"" in Registry before the first registry scan.
- Tray: **Clean now...** in the icon menu no longer deletes straight away. It opens the window on **Preview**, scans, and cleans only when you press **Confirm: clean now**.
- Command line: `--help` and the help of every subcommand are in Italian too when the language is Italian. So are the common parsing errors (unknown option or subcommand, missing or invalid value, missing argument, options that cannot go together), with the usage line and the hint to `--help`; rarer ones stay in English. The exit code does not change.
- Tray: the **Overview** shows a bar with the used share of the system drive, red when free space is below the low-space threshold of the schedule (10% when that trigger is off), and "About X can be freed (last scan)" after a scan.
- Installer: the setup pages, error messages, service description and Start menu shortcut are in English (before, Italian). There is still one MSI; the programs follow the Windows language.
- Tray: **Browse...** next to the folder of a custom rule opens the Windows folder picker. A folder in your profile is written with `%USERPROFILE%`, `%LOCALAPPDATA%` or `%APPDATA%`, so the rule applies to every user, and a note says so.
- Development: `scripts\tray-capture.ps1` regenerates the tray screenshots of the documentation and `scripts\tray-uia-check.ps1` checks the tabs, the disk bar and a scan through UI Automation, both against a debug console service that never cleans. Debug builds of the tray accept `ONLYCLEAN_COLOR_SCHEME=light|dark`.
- Command line: the free space line no longer shows a double colon ("Free space on C:: ..."); it now reads "Free space on drive C: 316.8 GB of 464.6 GB", with "(after the clean)" at the end after a clean.

## 0.2.5 (2026-12-13)

- Installer: silent upgrades (GPO, Intune, SCCM with `msiexec /qn` as SYSTEM) close the tray and the command line in every signed-in user's session, besides the service, so no file stays locked.
- Service: on its first start after an install or upgrade it waits for Windows Installer to finish and restarts the tray, without privileges, in every open user session where it is not running. A tray of the previous version left open is replaced. This happens once per installed package: a reboot or a service restart does not open it again. The service log lists the sessions found and the trays started.
- Installer: reinstalling the same package no longer closes the tray and the command line; a new build of the same version upgrades the installed one instead of installing next to it.

## 0.2.4 (2026-12-13)

- Service: the final answer has a time limit too (30 seconds). A client that does not read it no longer ties up a thread and one of its 8 slots.
- Service: the log records when the user of a client process cannot be read; that client then joins the shared "?" connection group.
- Service: if it cannot create a new pipe instance, it attaches to a following instance only while one of its own is still open. It can no longer end up on a pipe created by someone else, and stays reachable during a long clean.
- Tray, custom folders: with the "Move to recycle bin" action the window explains that the service's cleans (automatic and "Clean now") only list the files, without moving them. The recycle bin works only with `onlyclean clean` from a prompt without privileges. The note in the report is clearer too.

## 0.2.3 (2026-12-12)

- Service: a client has 10 seconds to send its request, then the connection is closed; at most 8 open connections per user; requests are limited to 1 MB and memory grows only with the data received. A user can no longer make the service unreachable for the others.
- Service: a client slow to write its request is no longer discarded as "unidentifiable".

## 0.2.2 (2026-12-12)

Security fixes: please upgrade. In 0.2.1 and earlier a standard user could make the service delete files outside the intended folders.

- Cleaning by handle: every folder and file is opened without following links, its real path is checked and the deletion goes through that handle. A folder swapped for a junction during a clean is refused.
- No links in the path of a root (except moved system folders); per-user categories stay inside the user's profile and every profile of the PC is protected.
- The service cleans the folders of a signed-in user with that user's token.
- With privileges (service or elevated command line) the "recycle bin" action only reports, and deletion at restart is scheduled only on paths no non-administrator can change.

## 0.2.1 (2026-12-12)

- Tray, system registry (HKLM): after the UAC prompt it reports how many entries were removed and the name of the backup created; after a restore it names the backup used.
- Tray, system registry: when every proposed entry of a category is selected, the request names the category, so one UAC prompt is enough even with hundreds of SharedDLLs entries. With too many single entries a message explains how to proceed.
- Protocol: `RegistryClean` accepts an optional list of categories. Service, command line and tray must be updated together (the MSI does it).
- Engine: a custom rule with an invalid pattern follows the same path as the other categories in the progress totals.
- Development: in debug builds `ONLYCLEAN_PIPE_NAME` runs the console service, the command line and the tray on a separate pipe, next to the installed service.
- Faster CI when only the versions of the internal crates change.

## 0.2.0 (2026-12-12)

- Live progress and cancel for scans and cleans (protocol 2): Ctrl+C in the command line, a progress bar and Cancel in the tray, "Cancel the clean in progress" in the menu.
- Conservative, on-demand registry cleanup (phase 5): five categories, preview, `.reg` backup and restore; HKCU from the user's process, HKLM through the service for administrators only. `onlyclean registry` commands and a Registry tab in the tray.
- Smaller executables (release profile optimized for size).

## 0.1.4 (2026-12-12)

- The MSI starts the tray at the end of the installation (`LAUNCHTRAY`; with `/qn` only if `LAUNCHTRAY=1`).

## 0.1.3 (2026-12-12)

- Per-user tray with a settings window (Slint), notifications and administrator requests through UAC (phase 4).

## 0.1.2 (2026-12-11)

- Service and MSI fixes from real-machine tests; the clients refuse a pipe not owned by LocalSystem.

## 0.1.1 (2026-12-11)

- The level chosen at install time stays in effect when `config.toml` does not set `level`.

## 0.1.0 (2026-12-11)

- Model, cleaning engine and command line (phases 1–2), Windows service with a named pipe (phase 3), MSI installer with WiX 5.
