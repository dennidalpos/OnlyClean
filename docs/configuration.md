# Configuration

The service reads `%ProgramData%\OnlyClean\config.toml`. Edit it from the tray window, which saves it through the service, or apply a file with `onlyclean service apply config.toml` (administrator). The command line can also use another file with `--config`.

Without a `config.toml`, the defaults apply: the level chosen at install time (`LEVEL`, Standard if not set) and a clean at every startup.

## Language

The tray, the command line and the notifications follow the Windows display language: Italian if it is Italian, English otherwise. Each user can choose another language; the choice is stored in `HKCU\Software\OnlyClean\Language` (`auto`, `it` or `en`; another value means `auto`). The `ONLYCLEAN_LANG` environment variable (`it` or `en`) overrides both.

## Levels

Each level includes the categories of the levels below it.

| Level | Adds |
|---|---|
| `light` | User temp, Windows temp, SYSTEM temp (`SystemTemp`) and service temp (older than 24 h), thumbnails |
| `standard` (default) | Icon cache, Internet cache, browser caches (Edge, Chrome, Brave, Vivaldi, Opera, Firefox), Thunderbird cache, DirectX and video driver shader caches, Microsoft Store app caches (older than 24 h) and web caches, Remote Desktop cache, error reports, Delivery Optimization, system logs and OneDrive/Google Drive logs older than 30 days |
| `deep` | Windows Update downloads older than 10 days, NVIDIA installer downloads older than 30 days, crash dumps, recycle bin |

`npm_cache` and `prefetch` are never enabled by a level, only by hand. Any category can be forced on or off in `[providers]`.

## Built-in categories

"Per user" categories are cleaned in each user's profile; every user may clean their own. "System" categories need an elevated administrator or the service.

| Id | Name in the window (Italian) | Scope | Level | Folders | Filter |
|---|---|---|---|---|---|
| `user_temp` | User temp (Temp utente) | per user | light | `%LOCALAPPDATA%\Temp` | older than 24 h |
| `windows_temp` | Windows temp (Temp di Windows) | system | light | `%WINDIR%\Temp`, `%WINDIR%\SystemTemp`, `ServiceProfiles\LocalService` and `NetworkService` `\AppData\Local\Temp` | older than 24 h |
| `thumbnails` | Thumbnails (Miniature) | per user | light | `%LOCALAPPDATA%\Microsoft\Windows\Explorer` | `thumbcache_*.db` only |
| `icon_cache` | Icon cache (Cache delle icone) | per user | standard | `%LOCALAPPDATA%\Microsoft\Windows\Explorer` | `iconcache_*.db` only. Files in use are skipped. While the user is signed in, Explorer writes the cache again soon after a clean, so little space is gained. |
| `inet_cache` | Windows Internet cache (Cache Internet di Windows) | per user | standard | `%LOCALAPPDATA%\Microsoft\Windows\INetCache` | older than 24 h |
| `browser_chromium` | Edge, Chrome and similar caches (Cache Edge, Chrome e simili) | per user | standard | `Cache`, `Code Cache`, `GPUCache` and Dawn caches of every profile, plus `GrShaderCache`, `ShaderCache` and `BrowserMetrics` (temporary usage statistics), for Edge and Chrome (stable, Beta, Dev, Canary), Brave and Vivaldi. For Opera only those below `%LOCALAPPDATA%`, in current versions `Cache`: the others are in its `%APPDATA%` profile and are left alone | everything; skipped while that browser is open |
| `browser_firefox` | Firefox cache (Cache Firefox) | per user | standard | `cache2` and `startupCache` of every profile | everything; skipped while Firefox is open |
| `mail_thunderbird` | Thunderbird cache (Cache Thunderbird) | per user | standard | `cache2` and `startupCache` of every profile below `%LOCALAPPDATA%\Thunderbird`; never mail, which is in `%APPDATA%` | everything; skipped while Thunderbird is open |
| `shader_cache` | Shader cache (Cache shader) | per user | standard | `%LOCALAPPDATA%\D3DSCache`, NVIDIA `DXCache`/`GLCache`, AMD `DxCache`/`DxcCache`/`VkCache`/`GLCache`, Intel `LocalLow\Intel\ShaderCache` | everything |
| `store_apps` | Microsoft Store app caches (Cache app di Microsoft Store) | per user | standard | `%LOCALAPPDATA%\Packages\*\AC\INetCache`, `AC\Temp`, `TempState` | older than 24 h |
| `webview_apps` | Store app web caches (Cache web delle app dello Store) | per user | standard | in the packages of `%LOCALAPPDATA%\Packages`, the same caches as a Chromium browser below `LocalCache\EBWebView`, `LocalState\EBWebView` and, for Teams, `LocalCache\Microsoft\MSTeams\EBWebView`; never chats, sign-ins or other app data. WebView2 programs installed outside the Store are not covered | everything; skipped while that app is open. Some parts of Windows use WebView2 too and are always open after sign-in: the clean at startup gets them. |
| `rdp_cache` | Remote Desktop cache (Cache Desktop remoto) | per user | standard | `%LOCALAPPDATA%\Microsoft\Terminal Server Client\Cache` | everything |
| `wer_user` | Error reporting (user) (Segnalazione errori (utente)) | per user | standard | `%LOCALAPPDATA%\Microsoft\Windows\WER` | everything |
| `wer_system` | Error reporting (system) (Segnalazione errori (sistema)) | system | standard | `%PROGRAMDATA%\Microsoft\Windows\WER\ReportArchive`, `ReportQueue`, `Temp` | everything |
| `delivery_optimization` | Delivery Optimization (Ottimizzazione recapito) | system | standard | Delivery Optimization cache of the NetworkService profile | everything |
| `old_logs` | Old system logs (Log di sistema vecchi) | system | standard | `%WINDIR%\Logs\CBS`, `DISM`, `MoSetup`, `WindowsUpdate`, `waasmedic`, `SIH`, `NetSetup`, `DPX` | `*.log`, `*.cab`, `*.etl` older than 30 days |
| `cloud_logs` | OneDrive and Google Drive logs (Log di OneDrive e Google Drive) | per user | standard | `%LOCALAPPDATA%\Microsoft\OneDrive\logs` and `setup\logs`, `%LOCALAPPDATA%\Google\DriveFS\Logs`; never the synced folders | `*.odl`, `*.odlgz`, `*.odlsent`, `*.aodl`, `*.log`, `structured_log_*`, `drive_fs*.txt` older than 30 days |
| `crash_dumps_user` | Crash dumps (user) (Dump arresti (utente)) | per user | deep | `%LOCALAPPDATA%\CrashDumps` | `*.dmp` |
| `crash_dumps_system` | Crash dumps (system) (Dump arresti (sistema)) | system | deep | `%WINDIR%\Minidump`, `%WINDIR%\LiveKernelReports` and the file `%WINDIR%\MEMORY.DMP`, the full dump of the last blue screen; one that Windows is set to write elsewhere is not found | `*.dmp` |
| `wu_download` | Windows Update downloads (Download di Windows Update) | system | deep | `%WINDIR%\SoftwareDistribution\Download` | older than 10 days; skipped while the Windows Update service is running |
| `nvidia_installers` | NVIDIA installer downloads (Installer NVIDIA scaricati) | system | deep | the subfolders of `%PROGRAMDATA%\NVIDIA Corporation\Downloader`, `%PROGRAMDATA%\NVIDIA Corporation\NVIDIA App\UpdateFramework\ota-artifacts`, `%SYSTEMDRIVE%\NVIDIA\DisplayDriver`; never `Installer2` in Program Files, needed to repair or uninstall the driver | older than 30 days |
| `recycle_bin` | Recycle bin (Cestino) | per user | deep | the recycle bin on every fixed drive | everything |
| `npm_cache` | npm cache (Cache npm) | per user | by hand only | `%LOCALAPPDATA%\npm-cache\_cacache`, npm's default folder; a cache moved with `npm config set cache` is not found | everything. npm downloads the packages again when it needs them. |
| `prefetch` | Prefetch | system | by hand only | `%WINDIR%\Prefetch` | `*.pf`. Not recommended: the first start of each application gets slower. |

A file's age is the newest of its creation and modification times, so an old file just extracted into a temp folder is not deleted right away. Empty subfolders are removed in most categories, never the category's own folder.

The recycle bin is emptied by the clean that runs: at startup the service empties it before you sign in. A file put in the bin afterwards stays until the next clean, for example one that a sync client such as Google Drive or OneDrive moves there when it syncs after sign-in. To check what a clean did, `logs\service.log` has one line per category, such as `Recycle bin: freed ...`, and one line naming the categories that found nothing (see [Service](service.md#data)).

A browser that is open keeps its cache, in scans too, and the report names it: files deleted under a running browser could leave pages without styles or images. If it starts during a clean, the clean leaves the rest of its cache alone. Whether it is open is read from the lock file in its profile, for each user and channel, so a browser that stays in the background after its windows are closed counts as open. Thunderbird and the Store apps with web caches work the same way. Custom rules on these folders do not have this check.

`onlyclean providers` lists the categories and whether each is active.

## `config.toml`

```toml
level = "standard"
schedule_locked_on_reboot = false   # files in use: delete them at the next restart instead of skipping them

[providers]
recycle_bin = true                  # force a category on or off

[triggers]
on_boot = true
on_logon = false
interval_hours = 24
low_disk_free_percent = 10

[[custom_rule]]
name = "Old downloads"
path = '%USERPROFILE%\Downloads'    # %VAR% and * segments allowed
include = ["*.zip", "*.msi", "*.iso"]
exclude = ["important"]
min_age_days = 60
min_size_kb = 0
recursive = true
remove_empty_dirs = false
action = "recycle_bin"              # delete | recycle_bin | report_only (default)
```

`onlyclean config check <file>` validates a file. An unknown category id in `[providers]`, for example from another version, is ignored with a warning in the service log and in `config check`; the rest of the file still applies. Any other error makes the service fall back to the defaults and log the reason.

A `config.toml` whose owner is not an administrator, SYSTEM or TrustedInstaller is ignored. On service startup, its permissions are reset so SYSTEM and Administrators can change it and Users can only read it. The service also ignores a config path that is not a regular file or whose owner cannot be verified.

## Schedule

| Key | When |
|---|---|
| `on_boot` | At Windows startup, within 15 minutes of power-on: every profile and the system categories. |
| `on_logon` | When a user signs in, also over Remote Desktop: only that user's per-user categories. |
| `interval_hours` | Every N hours while the machine runs (at least 1; the window offers up to 720). It counts from the service start, so a restart does not trigger an extra clean. |
| `low_disk_free_percent` | When free space on `%SystemDrive%` falls below this percentage (1–90), at most every 6 hours. |

Automatic cleaning can be paused, for example for 24 hours from the tray menu.

## Custom rules

Each `[[custom_rule]]` adds a folder with its own filter. Two names that differ only in upper and lower case, spaces or punctuation count as the same ("Àrea" and "àrea" are both `custom:àrea`), and the file is then invalid.

- **Path:** a folder; `%VAR%` variables and `*` wildcard segments are allowed. A path with `%USERPROFILE%`, `%LOCALAPPDATA%`, `%APPDATA%`, `%TEMP%` or `%USERSID%` applies to every user profile, and every user may clean it for themselves through the service.
- **Fixed paths** (for example `C:\AppLogs`) are system rules: through the service only an elevated administrator cleans them, unless the rule has `allow_users = true` (default `false`). Then standard users may clean it too, but do not see the file names.
- **include / exclude:** case-insensitive glob patterns. A pattern without `\` or `/` matches the file name, otherwise the path relative to the folder. Empty `include` means every file.
- **action:** `delete`, `recycle_bin` or `report_only` (the default: only count and list).

`recycle_bin` works only when the clean runs without privileges, that is `onlyclean clean` from a normal prompt. From the service or an elevated process the rule only lists the files, because moving to the recycle bin goes by path and a link could redirect it. Where a file cannot go to the bin (network and many removable drives, a bin switched off, a file too large for it) Windows would delete it for good: OnlyClean leaves it where it is and reports an error. Use `delete` to free space through the service.

The guard of the [security rules](security.md) applies to custom rules too: they can never point at a protected folder.
