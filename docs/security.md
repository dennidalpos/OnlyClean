# Security

OnlyClean deletes files as LocalSystem, in folders that ordinary users can write to. These rules live in the code and the configuration cannot relax them.

## What can never be cleaned

- A drive root, `C:\Windows`, `C:\Users`, `ProgramData`, `C:\Users\Public`, a user profile, `AppData\Local` or `AppData\Roaming`, `AppData\Local\Microsoft`, `AppData\Local\Packages`, Documents, Desktop, Pictures, Videos, Music, Favorites, Contacts, Saved Games, or any folder that contains one of them.
- Anything inside `System32`, `SysWOW64`, `SysArm32`, `WinSxS`, `servicing`, `Installer`, `Boot`, `assembly`, `Microsoft.NET`, `Fonts`, `INF`, `CSC`, `Program Files`, `System Volume Information`, `Recovery`, or a synced folder (OneDrive, Dropbox, Google Drive, iCloud, Box).

One file is cleaned without its folder being a target: the full memory dump `%WINDIR%\MEMORY.DMP`. Its path is in the code, no setting can add another, and it goes through the same checks on links as the rest.

## Links

- Cleaning roots are canonicalized, and no component of their path may be a symlink, junction or mount point, except system folders that were moved (such as `C:\Users` on another disk).
- A per-user category stays inside that user's profile once links are resolved, and every profile of the PC is protected, not only the ones being cleaned.
- Every folder is opened without following links, its real path is read back from the handle and compared with the expected one, and listing and deleting go only through that handle. A folder swapped for a junction during a clean is refused, never followed.
- Symlinks, junctions and cloud placeholders are never followed or deleted.
- Of a hard link only the name in the cleaned folder is deleted: the file stays under its other names with its attributes unchanged. Where Windows cannot delete a read-only file without clearing its attribute (before Windows 10 1809 and Windows Server 2019), a read-only file with other names is left alone and reported as an error. FAT and exFAT drives have the same limit but no hard links, so read-only files there are deleted.
- Common OneDrive, Dropbox, Google Drive, iCloud and Box folders directly under a user profile are protected by name. Custom sync roots elsewhere are not discovered; do not configure them as cleaning targets.

## Least privilege

- The tray never deletes files itself. Requests go to the service, which identifies the caller from the pipe and lets a standard user clean only their own profile. See [Service](service.md#permissions-on-the-pipe). The command line's direct `clean` runs with the rights of whoever starts it.
- The service cleans a signed-in user's folders with that user's token, as a second line of defense.
- The pipe belongs to SYSTEM and clients check its owner before talking, so another user cannot impersonate the service.
- The data folder `%ProgramData%\OnlyClean` cannot be taken over by a user who created it before the install: the service gives it to Administrators on startup, refuses a link in place of its folders and removes links among its files. Until that check has passed it does not write `service.log`, only the Event Log. The command line ignores a default `config.toml` that belongs to another user.
- A standard user does not see other users' cleans: the service filters the history and the last clean it sends by the user's SID (by name only for runs recorded by 0.2.7 or earlier), and `state.json`, `history.jsonl` and `logs\` are readable only by SYSTEM and Administrators. The Event Log still names who cleaned, for the administrators.

## Files in use

Files in use are skipped, including those only mapped in memory, such as Explorer's thumbnail caches or the file of a running program. A file already deleted that a program still holds open counts as in use too, and goes away when the program closes it. With `schedule_locked_on_reboot` they are deleted at the next restart, but only where no non-administrator can change any folder of their path, because a delete at restart goes by path.

With privileges (the service or an elevated prompt), the `recycle_bin` action only lists files, because the move goes through the shell by path.

## File age

A file's age is the newest of its creation and modification times: an old file just extracted into a temp folder is not deleted right away.
