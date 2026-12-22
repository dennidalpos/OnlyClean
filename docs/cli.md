# Command line

`onlyclean` uses the same cleaning engine as the service. It is useful on Server Core, in scripts and for testing. The MSI adds it to the system `PATH`.

Messages, prompts and errors follow the Windows display language (Italian or English) or the choice made in the tray; set `ONLYCLEAN_LANG=it` or `en` to force one (see [Configuration](configuration.md#language)). `ONLYCLEAN_LANG` changes only the text of the command line itself: with `onlyclean service ...` the category names, notes and errors written by the service follow your choice in the tray, otherwise your Windows display language (see [Service](service.md#event-log)). Confirmation prompts accept `y`/`yes` as well as `s`/`sì`. `--help` follows the same language, and so do the common parsing errors (an unknown option or subcommand, a missing or invalid value, a missing argument, options that cannot go together); rarer parser errors stay in English. The exit code of a parsing error is 2 in both languages. With `--json` the field names, ids and numbers never change; text values (category names, notes, errors) are in the chosen language, so scripts should match categories by `id`.

All commands accept `--config <file>`; the default is `%ProgramData%\OnlyClean\config.toml`. The default file is used only if it belongs to SYSTEM, Administrators, TrustedInstaller or to you: without the service, any user can create that folder, and a configuration of theirs would choose what an administrator cleans. Otherwise the command stops with an error; a file given with `--config` is not checked.

## Clean directly

These commands run in your own process, with your own rights: as a standard user they clean your profile only and skip the system categories.

```powershell
onlyclean scan -v                       # preview: nothing is deleted
onlyclean scan --level deep --json      # preview at another level, as JSON
onlyclean clean                         # shows the preview and asks before deleting
onlyclean clean --yes --users all       # every profile, no question (elevated administrator)
onlyclean clean --only user_temp,thumbnails
onlyclean providers                     # categories and whether they are active
onlyclean providers --level deep
```

| Option | Meaning |
|---|---|
| `--level light\|standard\|deep` | Use this level instead of the configured one. |
| `--users current\|all\|none` | Your profile (default), every profile (administrator), or system categories only. |
| `--only <ids>` | Only these categories, comma separated (ids from `onlyclean providers`, `custom:<name>` for custom rules, with the name in lower case and every character other than letters and digits written as `_`: "Old downloads" is `custom:old_downloads`). |
| `--json` | Print the report as JSON. |
| `-v`, `--verbose` | Folders, largest files and errors per category. |
| `-y`, `--yes` | `clean` only: do not ask for confirmation. Without it, `clean --json` asks on stderr too and, when the answer is no, prints the preview as JSON. |

Ctrl+C stops a scan or clean between two files and the report says "cancelled"; a second Ctrl+C exits at once.

## Through the service

These commands ask the running service. You can scan and clean your own profile; the rest needs an elevated administrator.

```powershell
onlyclean service status                # state, last run and your permissions
onlyclean service history --limit 20
onlyclean service scan -v               # your profile + preview of the system categories
onlyclean service clean [--all-users]   # Ctrl+C cancels
onlyclean service apply config.toml     # administrator
onlyclean service pause --hours 24      # administrator
onlyclean service resume                # administrator
```

`service scan` and `service clean` accept `--level`, `--only`, `--all-users` (administrator), `--json` and `-v`. Unlike `onlyclean clean`, `service clean` deletes at once, with no preview, no question and no `--yes`, so run `onlyclean service scan` first to see what it would clean. Ctrl+C stops it between two files, but what was already deleted stays deleted.

## Configuration file

```powershell
onlyclean config path                   # where the configuration is
onlyclean config show                   # the effective configuration
onlyclean config init                   # write a default file if none exists
onlyclean config check <file>           # validate a file without applying it
```

## Registry

```powershell
onlyclean registry scan                     # numbered list, no changes
onlyclean registry clean --pick 1,3         # back up, then remove entries 1 and 3 (asks first)
onlyclean registry clean --category mru     # or --id <id>, --all; --yes to skip the question
onlyclean registry backups
onlyclean registry restore registro-hkcu-20261212-101500.reg
```

`--hive user|machine|all` limits `scan` and `clean` to HKCU or HKLM. See [Registry cleanup](registry.md).

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Completed with errors |
| `2` | Start-up or configuration error |
