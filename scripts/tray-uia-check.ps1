<#
.SYNOPSIS
    Checks the tray window through UI Automation, without screenshots.

.DESCRIPTION
    Starts a debug console service on the OnlyCleanDev pipe (throwaway data
    folder, automatic triggers off) and a debug tray, then:
      - selects every page of the navigation pane (UIA tab items) through
        SelectionItemPattern and checks it is selected;
      - on the Overview, reads the used share of the disk bar (its UIA value,
        such as "33%"), presses Scan and waits for
        "About ... can be freed (last scan)";
      - on Preview, checks there is no Deleted column after the scan and
        that the largest files show without a click, then clicks the Files
        column header twice with the real mouse (only after the window is
        topmost and WindowFromPoint confirms the point is on it) and checks
        the rows go ascending, then descending; History the same, on three
        made-up runs written to the throwaway history before the start;
      - on Schedule, turns on "Every N hours" (in memory only), checks the •
        after the tab title, types a rule name on Custom folders without
        applying it, closes the window and presses "Discard" in the prompt,
        then opens the window again and checks the rule editor is empty;
      - on Levels and categories, checks "Unlock settings" is there only for
        an administrator whose tray is not elevated (never pressed).
    Only "Scan" and "Discard" are pressed, plus column headers that only
    sort: nothing is deleted or saved. The Overview is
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
        Tabs = 'Overview', 'Preview', 'Levels and categories', 'Schedule', 'Custom folders', 'General', 'Registry', 'History', 'About'
        Freed = '^About .+ can be freed \(last scan\)$'
        Deleted = 'Deleted'
        FilesColumn = 'Files'
        HistoryFiles = 'Files'
        Size = 'Size'
        EveryBox = 'Every'
        Unsaved = 'Unsaved settings'
        Discard = 'Discard'
        PickCategory = 'Select a category to see its largest files'
        RuleName = 'Name'
        Unlock = 'Unlock settings'
    }
} else {
    @{
        Tabs = 'Panoramica', 'Anteprima', 'Livelli e categorie', 'Pianificazione', 'Cartelle personalizzate', 'Generale', 'Registro', 'Storico', 'Informazioni'
        Freed = '^Recuperabili circa .+ \(ultima analisi\)$'
        Deleted = 'Eliminati'
        FilesColumn = 'File'
        HistoryFiles = 'File'
        Size = 'Dimensione'
        EveryBox = 'Ogni'
        Unsaved = 'Impostazioni non salvate'
        Discard = 'Scarta'
        PickCategory = 'Seleziona una categoria per vedere i suoi file più grandi'
        RuleName = 'Nome'
        Unlock = 'Sblocca impostazioni'
    }
}

$failures = 0
function Write-Check([string] $Name, [bool] $Ok, [string] $Detail = '') {
    $mark = if ($Ok) { 'ok  ' } else { $script:failures++; 'FAIL' }
    Write-Host "$mark $Name $Detail"
}

function Get-RuleNameBox {
    # The name field of the rule editor on Custom folders.
    $box = Get-TrayElements $session ([System.Windows.Automation.ControlType]::Edit) |
        Where-Object { -not $_.Current.IsOffscreen -and $_.Current.Name -eq $expected.RuleName } | Select-Object -First 1
    if (-not $box) { throw "no '$($expected.RuleName)' field on $($expected.Tabs[4])" }
    $box.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
}

$session = Start-DevTray -Language $Language -Theme windows -NoBuild:$NoBuild -SeedHistory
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

    # "Unlock settings" shows only for an administrator whose tray is not
    # elevated: Administrators is in the token (deny-only) but not active.
    # Never pressed: it would open a UAC prompt.
    try {
        $inAdmins = [bool](whoami /groups /fo csv | ConvertFrom-Csv | Where-Object { $_.PSObject.Properties.Value -contains 'S-1-5-32-544' })
        $elevated = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
        $wanted = $inAdmins -and -not $elevated
        Select-TrayTab $session $expected.Tabs[2]
        Start-Sleep -Milliseconds 500
        $unlock = @(Get-TrayElements $session ([System.Windows.Automation.ControlType]::Button) |
            Where-Object { -not $_.Current.IsOffscreen -and $_.Current.Name -eq $expected.Unlock })
        $detail = "$($unlock.Count) button(s); administrator not elevated: $wanted"
        Write-Check "unlock button $(if ($wanted) { 'shown' } else { 'hidden' })" ($(if ($wanted) { $unlock.Count -ge 1 } else { $unlock.Count -eq 0 })) $detail
    } catch {
        Write-Check 'unlock button' $false $_.Exception.Message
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
        Select-TrayTab $session $expected.Tabs[1]
        Start-Sleep -Milliseconds 500
        $texts = @(Get-TrayText $session)
        Write-Check 'preview: column headers readable' ($texts -contains $expected.Size)
        Write-Check 'preview: no Deleted column after a scan' (-not ($texts -contains $expected.Deleted))
        Write-Check 'preview: largest files shown' (-not ($texts -contains $expected.PickCategory))
    } catch {
        Write-Check 'preview after scan' $false $_.Exception.Message
    }

    # Sorting by a click on a column header. The headers of Slint's
    # StandardTableView have no UIA pattern, so the click is a real mouse
    # click, made only once the window is topmost and the point is on it.
    function Test-HeaderSort([string] $Page, [string] $Header, [switch] $Required) {
        $first = @(Get-TrayTableColumn $session $Header)
        if ($first.Count -lt 2) {
            if ($Required) { Write-Check "$Page sort" $false "fewer than 2 rows ($($first.Count))" }
            else { Write-Host "skip $Page sort: fewer than 2 rows" }
            return
        }
        foreach ($order in 'ascending', 'descending') {
            if (-not (Invoke-TrayHeaderClick $session $Header)) {
                Write-Host "skip $Page sort by '$Header' ($order): the header could not be clicked safely"
                return
            }
            # Right after a build the table can repaint late: reread (never
            # click again, that reverses the order) until sorted or timed out.
            $clock = [System.Diagnostics.Stopwatch]::StartNew()
            while ($true) {
                $values = @(Get-TrayTableColumn $session $Header | ForEach-Object { [long]($_ -replace '[^\d]', '') })
                $sorted = @($values | Sort-Object -Descending:($order -eq 'descending'))
                # All the rows first read: an empty or partial column is not sorted.
                $ok = $values.Count -eq $first.Count -and ($values -join ',') -eq ($sorted -join ',')
                if ($ok -or $clock.ElapsedMilliseconds -ge 3000) { break }
                Start-Sleep -Milliseconds 250
            }
            Write-Check "$Page sort by '$Header' $order" $ok "[$($values -join ', ')]"
        }
    }
    try {
        Test-HeaderSort 'preview' $expected.FilesColumn
    } catch {
        Write-Check 'preview sort' $false $_.Exception.Message
    }
    try {
        Select-TrayTab $session $expected.Tabs[7]
        Start-Sleep -Milliseconds 500
        Test-HeaderSort 'history' $expected.HistoryFiles -Required
    } catch {
        Write-Check 'history sort' $false $_.Exception.Message
    }

    # Unsaved settings: a • on the changed tab, then closing the window asks
    # first. Only "Discard" is pressed: nothing is saved.
    try {
        Select-TrayTab $session $expected.Tabs[3]
        # A switch: found by name, whatever control type UIA gives it.
        $box = $session.Window.FindAll($script:Tree::Descendants, [System.Windows.Automation.Condition]::TrueCondition) |
            Where-Object { -not $_.Current.IsOffscreen -and $_.Current.Name -eq $expected.EveryBox } | Select-Object -First 1
        if (-not $box) { throw "no '$($expected.EveryBox)' box on $($expected.Tabs[3])" }
        $box.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
        Start-Sleep -Milliseconds 300
        # A rule typed but not applied: Discard must empty the editor too.
        Select-TrayTab $session $expected.Tabs[4]
        (Get-RuleNameBox).SetValue('left behind')
        Start-Sleep -Milliseconds 300
        if ((Get-RuleNameBox).Current.Value -ne 'left behind') { throw 'the rule name was not typed' }
        Select-TrayTab $session "$($expected.Tabs[3]) •"
        Start-Sleep -Milliseconds 600
        $names = @(Get-TrayTabs $session | ForEach-Object { $_.Current.Name })
        Write-Check 'unsaved: • on the changed tab' ($names -contains "$($expected.Tabs[3]) •") "[$($names -join ', ')]"

        $session.Window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
        Wait-TrayText $session "^$([regex]::Escape($expected.Unsaved))$" -TimeoutSeconds 10 | Out-Null
        Write-Check 'unsaved: close asks first' $true
        $discard = Get-TrayElements $session ([System.Windows.Automation.ControlType]::Button) |
            Where-Object { -not $_.Current.IsOffscreen -and $_.Current.Name -eq $expected.Discard } | Select-Object -First 1
        if (-not $discard) { throw "no '$($expected.Discard)' button" }
        $discard.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        Start-Sleep -Milliseconds 800
        Write-Check 'unsaved: discard hides the window' ($session.Window.Current.IsOffscreen -or -not [OnlyCleanDev.Native]::IsWindowVisible($session.Hwnd))

        # Another launch asks the running tray to open its window again.
        Start-Process -FilePath (Join-Path $PSScriptRoot '..\target\debug\onlyclean-tray.exe') -ArgumentList '--open' -Wait
        Start-Sleep -Milliseconds 1200
        Select-TrayTab $session $expected.Tabs[4]
        $left = (Get-RuleNameBox).Current.Value
        Write-Check 'unsaved: discard empties the rule editor' ($left -eq '') "'$left'"
    } catch {
        Write-Check 'unsaved settings' $false $_.Exception.Message
    }
} finally {
    Stop-DevTray $session
}

if ($failures) {
    Write-Host "$failures check(s) failed"
    exit 1
}
Write-Host 'all checks passed'
