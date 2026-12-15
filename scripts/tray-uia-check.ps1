<#
.SYNOPSIS
    Checks the tray window through UI Automation, without screenshots.

.DESCRIPTION
    Starts a debug console service on the OnlyCleanDev pipe (throwaway data
    folder, automatic triggers off) and a debug tray, then:
      - selects every tab through SelectionItemPattern and checks it is selected;
      - on the Overview, reads the used share of the disk bar (its UIA value,
        such as "33%"), presses Scan and waits for
        "About ... can be freed (last scan)";
      - on Preview, checks there is no Deleted column after the scan and
        that the largest files show without a click.
    Only the "Scan" button is pressed: nothing is deleted. The Overview is
    read as text and never captured. Exit code 0 when every check passes.

.EXAMPLE
    pwsh scripts\tray-uia-check.ps1
.EXAMPLE
    pwsh scripts\tray-uia-check.ps1 -Language it
#>
param(
    [ValidateSet('en', 'it')] [string] $Language = 'en',
    [switch] $NoBuild
)

. (Join-Path $PSScriptRoot 'tray-dev.ps1')

$expected = if ($Language -eq 'en') {
    @{
        Tabs = 'Overview', 'Levels and categories', 'Schedule', 'Custom folders', 'Preview', 'History', 'Registry', 'About'
        Freed = '^About .+ can be freed \(last scan\)$'
        Deleted = 'Deleted'
        Size = 'Size'
        PickCategory = 'Select a category to see its largest files'
    }
} else {
    @{
        Tabs = 'Panoramica', 'Livelli e categorie', 'Pianificazione', 'Cartelle personalizzate', 'Anteprima', 'Storico', 'Registro', 'Informazioni'
        Freed = '^Recuperabili circa .+ \(ultima analisi\)$'
        Deleted = 'Eliminati'
        Size = 'Dimensione'
        PickCategory = 'Seleziona una categoria per vedere i suoi file più grandi'
    }
}

$failures = 0
function Write-Check([string] $Name, [bool] $Ok, [string] $Detail = '') {
    $mark = if ($Ok) { 'ok  ' } else { $script:failures++; 'FAIL' }
    Write-Host "$mark $Name $Detail"
}

$session = Start-DevTray -Language $Language -Theme windows -NoBuild:$NoBuild
try {
    $tabs = @(Get-TrayTabs $session | ForEach-Object { $_.Current.Name })
    Write-Check 'tabs' (($tabs -join '|') -eq ($expected.Tabs -join '|')) "[$($tabs -join ', ')]"

    foreach ($name in $expected.Tabs) {
        try {
            Select-TrayTab $session $name
            Write-Check "select '$name'" $true
        } catch {
            Write-Check "select '$name'" $false $_.Exception.Message
        }
    }

    Select-TrayTab $session $expected.Tabs[0]
    try {
        $disk = Get-TrayDiskBar $session
        Write-Check 'disk bar' ($disk -match '^\d{1,3}%$') "'$disk' used"
    } catch {
        Write-Check 'disk bar' $false $_.Exception.Message
    }

    try {
        Invoke-TrayScan $session
        $freed = Wait-TrayText $session $expected.Freed -TimeoutSeconds 300
        Write-Check 'scan from Overview' $true "'$freed'"
    } catch {
        Write-Check 'scan from Overview' $false $_.Exception.Message
    }

    # Preview after a scan: no "Deleted" column, the largest category is
    # selected so its files show without a click.
    try {
        Select-TrayTab $session $expected.Tabs[4]
        Start-Sleep -Milliseconds 500
        $texts = @(Get-TrayText $session)
        Write-Check 'preview: column headers readable' ($texts -contains $expected.Size)
        Write-Check 'preview: no Deleted column after a scan' (-not ($texts -contains $expected.Deleted))
        Write-Check 'preview: largest files shown' (-not ($texts -contains $expected.PickCategory))
    } catch {
        Write-Check 'preview after scan' $false $_.Exception.Message
    }
} finally {
    Stop-DevTray $session
}

if ($failures) {
    Write-Host "$failures check(s) failed"
    exit 1
}
Write-Host 'all checks passed'
