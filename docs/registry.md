# Registry cleanup

On request only, never automatic. Every change is previewed first and backed up to a `.reg` file you can restore.

## Categories

| Category | Where | Proposed when |
|---|---|---|
| Orphaned uninstall entries | `...\CurrentVersion\Uninstall` (HKLM, also WOW6432Node, and HKCU) | Neither the uninstaller nor the install folder exists. Never Windows Installer packages, system components or updates. |
| App Paths | `HKLM\...\App Paths` | The executable does not exist. |
| SharedDLLs | `HKLM\...\SharedDLLs` (also WOW6432Node) | The counted file does not exist; only that value is removed. |
| File associations | `HKCU\Software\Classes\<type>\shell\<verb>` | The command opens a program that does not exist. Never CLSIDs, COM or `DelegateExecute` commands. |
| Recent items (MRU) | Explorer: Run, typed paths, recent documents, Open/Save dialogs | It has entries: this is privacy, not clutter. |
| User PATH | The `Path` value of `HKCU\Environment` | The folder of an entry does not exist. Never the machine's PATH, which is in `HKLM\SYSTEM`. |

## Protections

- A file counts as missing only when Windows answers that it does not exist (not on "access denied"), on a local fixed disk, outside `%windir%` and `WindowsApps`. Removable and network drives never count.
- A command without quotes counts as broken only when none of the programs Windows would try for it exists, and only when it names an `.exe`, `.com`, `.bat` or `.cmd` file. When in doubt it is not proposed.
- **User PATH:** only the chosen entries are taken out of the value; the others keep their order and their exact text, `%VAR%` included. Not proposed: entries on removable or network drives, behind a link, inside `%windir%`, or with a variable that is unknown or was changed after OnlyClean started; and nothing at all if the value contains quotes. If PATH changes between the backup and the write, it is left alone. Programs already open keep the old PATH until they restart.
- Only an allow-list of keys is touched: never `HKLM\SYSTEM`, services, drivers or COM registrations.
- Before removing an entry, a fresh scan must propose it again. Then the `.reg` backup is written; if that fails, nothing changes.
- **HKCU** is changed by the user's own process, with backups in `%LOCALAPPDATA%\OnlyClean\backups`.
- **HKLM** is changed only for an administrator, by the service, with backups in `%ProgramData%\OnlyClean\backups`.
- From the tray, when every proposed entry of an HKLM category is selected, the request names the category instead of each entry, so one UAC prompt is enough even for hundreds of SharedDLLs. The service scans again and removes what it still proposes.

## Backups and restore

Backups are ordinary `.reg` files and open in regedit too. OnlyClean's restore writes keys and values back with identical types and bytes, and accepts only keys of the categories above.

Restoring a **User PATH** backup brings the whole value back. Entries added to PATH after that backup are kept, at the end, and named in the result.

Every user can list the HKLM backups, in the tray and with `onlyclean registry backups`, and read their files; only an administrator can restore them.

## From the tray

The **Registro** (Registry) page scans, lets you select entries, asks for confirmation, removes them and lists the backups to restore. HKLM entries need an administrator: the tray asks for UAC.

## From the command line

```powershell
onlyclean registry scan                     # numbered list, no changes
onlyclean registry clean --pick 1,3         # back up, then remove entries 1 and 3 (asks first)
onlyclean registry clean --category mru     # or --id <id>, --all; --yes to skip the question
onlyclean registry backups
onlyclean registry restore registro-hkcu-20261212-101500.reg
```

Categories for `--category`: `uninstall`, `app_paths`, `shared_dlls`, `file_assoc`, `mru`, `user_path`.
