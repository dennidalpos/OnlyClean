# Installation

OnlyClean ships as one MSI per release: `OnlyClean-<version>-x64.msi`, on the [releases page](https://github.com/dennidalpos/OnlyClean/releases).

**Requirements:** Windows 10 1607 or later, Windows 11, or Windows Server 2016–2025, x64.

## Check the download

The MSI is not signed yet, so Windows SmartScreen may ask for confirmation when you open it. Each release has a `.sha256` file next to the MSI; the hash below must match its content:

```powershell
(Get-FileHash .\OnlyClean-<version>-x64.msi -Algorithm SHA256).Hash
```

## Install

```powershell
msiexec /i OnlyClean-0.2.7-x64.msi                       # interactive (asks for UAC)
msiexec /i OnlyClean-0.2.7-x64.msi /qn LEVEL=light       # silent, for GPO / Intune / SCCM
msiexec /i OnlyClean-0.2.7-x64.msi /qn LAUNCHTRAY=1      # silent, and start the tray right away
msiexec /x OnlyClean-0.2.7-x64.msi /qn                   # uninstall
```

Replace the file name with the version you downloaded or built.

### Properties

| Property | Values | Effect |
|---|---|---|
| `LEVEL` | `light`, `standard` (default), `deep` | Level used until a `config.toml` exists. Saved in `HKLM\SOFTWARE\OnlyClean\DefaultLevel` and kept across upgrades. |
| `LAUNCHTRAY` | `0`, `1` | Starts the tray at the end of the installation. Interactive installs do it unless `LAUNCHTRAY=0`; silent installs only with `LAUNCHTRAY=1`. The tray starts without privileges, even when the installer was started from an administrator prompt. |

## What the MSI does

- Copies `onlyclean.exe`, `onlyclean-service.exe` and `onlyclean-tray.exe` to `C:\Program Files\OnlyClean` and adds the folder to the system `PATH`.
- Starts the tray at every sign-in (`HKLM\...\Run`) and creates the **OnlyClean** Start menu shortcut, which opens the window.
- Installs and starts the `OnlyClean` service: LocalSystem, automatic start, restarted after 60 seconds if it stops unexpectedly.
- Registers the `OnlyClean` Event Log source.
- Creates `%ProgramData%\OnlyClean` with protected permissions before the service starts.
- Shows the MIT license during setup and copies it to `C:\Program Files\OnlyClean\LICENSE.txt`.
- The setup pages, messages and the service description are in English. The installed programs follow the Windows display language (Italian or English).

## Upgrades

A new MSI upgrades the installed version in place, with no duplicate entries. A new build of the same version also replaces the installed one.

During an upgrade the installer closes the service, and the tray and command line in every user session, including silent upgrades that run as SYSTEM through GPO, Intune or SCCM while users are signed in. When the installation ends, the service restarts the tray, without privileges, in each open user session. This happens once per installed package: a later reboot or service restart does not open it again. A reinstall of the same package leaves the tray and command line running.

Client and service must be the same version; the MSI updates them together.

## Uninstall

Uninstalling removes the programs, the service and the shortcuts. Configuration, history and logs stay in `%ProgramData%\OnlyClean`; delete that folder by hand to remove them too.

If you registered the service by hand with `onlyclean-service install` (development), remove it with `onlyclean-service uninstall` before installing the MSI.

## Build the MSI yourself

See [Development](development.md#build-the-msi).
