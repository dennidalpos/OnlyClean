# Roadmap

1. **Foundations:** Cargo workspace, CI, `onlyclean-core` (configuration, levels, rules). ✅
2. **Engine and command line:** built-in categories, path guard, preview and clean, `onlyclean`. ✅
3. **Windows service** (`onlyclean-service`, LocalSystem, automatic start): triggers at startup, at sign-in (`SERVICE_CONTROL_SESSIONCHANGE`), on an interval and on low disk space; Event Log; named-pipe IPC with ACLs (machine settings for administrators only). ✅
   - Startup and sign-in triggers as LocalSystem, Event Log. ✅ (verified on a real machine with the MSI)
   - To verify on a real machine as administrator: `onlyclean-service install` and `uninstall` by hand, without the MSI.
4. **Tray and Slint interface** (`onlyclean-tray`, without privileges): Overview, Levels and categories, Schedule, Custom folders, Preview, Registry, History. Saving settings needs an elevated administrator: the tray restarts itself through UAC for that action only. ✅ (tray with Slint's SystemTrayIcon element; the Registry tab came with phase 5)
   - Start at sign-in, notifications, UAC. ✅ (verified on a real machine with the MSI)
5. **Registry (on request only):** conservative categories (orphaned uninstall entries, missing App Paths, MRU, missing SharedDLLs, associations to missing executables), mandatory preview, `.reg` backup, restore. Never `HKLM\SYSTEM`, drivers, services, COM. ✅ (0.2.0: `onlyclean-registry` crate, Registry tab in the tray, `onlyclean registry`, HKLM requests to the service for administrators only)
   - Cleaning and restoring HKLM entries through the service, from an administrator command line. ✅ (verified on a real machine)
   - To verify on a real machine with the MSI: the same from the tray, through UAC.
   - Outcome of HKLM operations through UAC in the tray, and whole categories by name (no command-line length limit). ✅ (0.2.1)
6. **MSI installer (WiX):** service, tray at sign-in, ACLs on `%ProgramData%\OnlyClean`, silent install with a level property, clean uninstall. ✅ (done before phase 4)
   - Silent upgrade (`/qn`) of an installed version: service and tray running again, configuration kept. ✅ (verified on a real machine)
   - To verify on a real machine with the published package: clean install, uninstall, `/qn LEVEL=...` (install and uninstall were last done with 0.1.0).
   - Tray in the MSI with start at sign-in and a Start menu shortcut. ✅
   - Tray started right at the end of the installation (`LAUNCHTRAY`). ✅ (0.1.4)
   - Streaming progress and Cancel for scans and cleans (protocol 2). ✅ (0.2.0)
7. **Publishing and code signing.**
   - GitHub release from the `vX.Y.Z` tag with the MSI, SHA-256 and notes from `CHANGELOG.md`. ✅ (0.2.1)
   - Silent upgrades as SYSTEM: tray and command line closed in every session, tray restarted by the service. ✅ (0.2.5)
   - Authenticode signing of the executables and the MSI: the certificate is still to be chosen.
8. **Security of cleaning as SYSTEM:** deletion through verified handles, no links in root paths, impersonation of the signed-in user, recycle bin and restart deletion limited when privileged. ✅ (0.2.2)
   - Files in use scheduled with `schedule_locked_on_reboot` are gone after a restart; those in a folder other users can change are not scheduled. ✅ (verified on a real machine with the command line)
   - Service pipe: request time limit, at most 8 connections per user, requests up to 1 MB read in chunks. ✅ (0.2.3)
   - Data folder of the service protected at every start: owner and permissions, no links, hard links removed without touching their target. ✅ (0.2.8, verified on an installed service)
   - The installer sets permissions on the data folder only: files reached through a hard link in it keep theirs. ✅ (verified with a small test MSI that has the same rule)
   - Read-only files where Windows cannot ignore the attribute. ✅ (0.2.8, verified on an exFAT volume; still to verify on Windows 10 before 1809 or Windows Server 2016)
   - Time limit on the answer too, log of clients without a readable SID, pipe fallback only on its own instances. ✅ (0.2.4)
9. **Audit and standard paths:** more Windows 10/11 folders (SystemTemp, service temp, Store apps, Remote Desktop, more browsers and shader caches), configuration tolerant of unknown categories, accessibility of the window, English documentation. ✅ (0.2.6)
   - The new system categories, cleaned by the service at startup without errors. ✅ (verified on a real machine)
   - Messages in empty lists, and "Clean now..." from the tray scans first and waits for a confirmation. ✅ (0.2.6)
   - Disk usage bar and space found by the last scan on the Overview. ✅ (0.2.6)
   - Folder picker for custom rules. ✅ (0.2.6)
   - The tray menu item is now "Scan and clean...", with the confirmation in a framed box on Preview. ✅ (0.2.8, verified with the MSI)
   - **Unlock settings** reopens the window elevated after one UAC confirmation; simpler pages and shorter texts. ✅ (0.2.8, verified with the MSI)
   - An open browser keeps its cache, read from the lock file of its profile. ✅ (0.2.8, verified with the MSI by a scan with Chrome open, and in daily use: pages display correctly after a clean, also with the browser opened during the startup clean)
   - The same with real Firefox and Opera, whose current versions keep the cache in a profile folder. ✅ (0.2.8, verified by scans with each browser open and closed)
   - On hold: Opera's caches below `%APPDATA%` (`Code Cache`, `GPUCache`, `ShaderCache`), not cleaned today.
   - Recycle bin icon updated by the tray after a clean. ✅ (0.2.8, verified with the MSI)
   - `cargo audit` in CI, with the accepted advisories in `.cargo/audit.toml`. ✅
   - Second audit, nine fixes (0.2.9, see the changelog). ✅
     - Paths over 260 characters and names ending with a dot or a space are cleaned.
     - The `recycle_bin` action keeps the file where there is no bin (verified with the real bin and on a drive without one).
     - Registry: commands without quotes are no longer taken for missing programs; key names with non-English letters.
     - Low disk space during a pause; `desktop.ini` folders left in the recycle bin.
     - The tray confirmation turns off when the settings change after a scan (verified in the tray window).
     - Logs always in English, no refused paths in the Event Log (verified with the console service).
   - Upgrade from 0.2.8 to 0.2.9 with the MSI: service, tray, configuration and a scan. ✅ (verified on a real machine)
   - A clean on request by the installed service, and its Event Log entry. ✅ (0.3.0, verified on a real machine)
   - To verify on a real machine: a clean at startup by the installed version, and `service.log`.
10. **More applications:** caches and logs of programs other than browsers, chosen from what general cleaners offer. ✅ (0.3.0)
   - Store apps built on WebView2 (WhatsApp, Teams), Thunderbird, npm, Explorer icons, OneDrive and Google Drive logs, NVIDIA installer downloads, `MEMORY.DMP`. ✅ (verified with tests and previews)
   - Registry: entries of the user's PATH whose folder is gone. ✅ (verified with tests and a scan)
   - Upgrade from 0.2.9 to 0.3.0 with the MSI, then a clean of the icon cache and of a closed Store app, whose data stayed. ✅ (verified on a real machine)
   - GitHub release 0.3.0 with the MSI, SHA-256 and notes. ✅
   - Not covered: WebView2 programs installed outside the Store.
   - To decide: the level of the icon cache. With the user signed in, Explorer wrote it again at once, at the same size.
   - To verify on a real machine: WhatsApp and Thunderbird closed, npm, and the user's PATH with its restore; Teams and the NVIDIA folders on a PC that has them.
