<#
.SYNOPSIS
    Regenerates the tray screenshots of the documentation.

.DESCRIPTION
    Starts a debug console service on the OnlyCleanDev pipe (throwaway data
    folder, automatic triggers off) and a debug tray in English and in the
    light theme, then saves:
      docs\images\categories.png   Levels and categories tab
      docs\images\preview.png      Preview tab after a Scan (nothing is deleted)
    Window of 1350 x 930 physical pixels. The Overview tab is never captured:
    it shows the computer and user names; in Preview the profile folder of
    the largest files is shown as %USERPROFILE%. Runs without administrator rights,
    so the system categories are reported as skipped.

.EXAMPLE
    pwsh scripts\tray-capture.ps1
.EXAMPLE
    pwsh scripts\tray-capture.ps1 -Theme dark -OutDir $env:TEMP\shots
#>
param(
    [string] $OutDir = (Join-Path (Split-Path -Parent $PSScriptRoot) 'docs\images'),
    [ValidateSet('light', 'dark', 'windows')] [string] $Theme = 'light',
    [ValidateSet('en', 'it')] [string] $Language = 'en',
    [switch] $NoBuild
)

. (Join-Path $PSScriptRoot 'tray-dev.ps1')

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
# Preview lists the largest files: the profile folder is shown as
# %USERPROFILE% (debug builds only), so no user name ends up in a picture.
$env:ONLYCLEAN_HIDE_PROFILE = '1'
$session = Start-DevTray -Language $Language -Theme $Theme -NoBuild:$NoBuild
try {
    $names = if ($Language -eq 'en') {
        @{ Categories = 'Levels and categories'; Preview = 'Preview'; Done = '^Scan: .+ in \d+ files?$' }
    } else {
        @{ Categories = 'Livelli e categorie'; Preview = 'Anteprima'; Done = '^Analisi: .+ in \d+ file$' }
    }

    Select-TrayTab $session $names.Categories
    Save-TrayWindow $session (Join-Path $OutDir 'categories.png')

    # Selecting the tab gives Scan the keyboard focus (and its outline in
    # the picture); UIA cannot move it elsewhere.
    Select-TrayTab $session $names.Preview
    Invoke-TrayScan $session
    Wait-TrayText $session $names.Done -TimeoutSeconds 300 | Out-Null
    Start-Sleep -Seconds 1
    Save-TrayWindow $session (Join-Path $OutDir 'preview.png')
} finally {
    Stop-DevTray $session
    Remove-Item Env:ONLYCLEAN_HIDE_PROFILE -ErrorAction SilentlyContinue
}
