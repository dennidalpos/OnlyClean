<#
.SYNOPSIS
    Shared helpers of tray-capture.ps1 and tray-uia-check.ps1. Dot-source it.

.DESCRIPTION
    Starts a debug console service on its own pipe (OnlyCleanDev) with a
    throwaway data folder and a config.toml whose automatic triggers are all
    off, then a debug tray with its window open, and drives the window
    through UI Automation.

    Safety rules, enforced here:
    - the console service never cleans on its own (on_boot and on_logon off,
      no interval, no low-disk trigger);
    - the only button these helpers press is "Scan" (never Clean or
      "Clean now", never anything in the Registry tab); tray-uia-check.ps1
      also presses "Discard" in the close prompt, which saves nothing;
    - the Overview tab, which shows the computer and user names, is never
      captured.
#>

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
if (-not ('OnlyCleanDev.Native' -as [type])) {
    Add-Type -Namespace OnlyCleanDev -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
[DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
[DllImport("dwmapi.dll")] public static extern int DwmSetWindowAttribute(IntPtr hWnd, int attr, ref int value, int size);
[StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
'@
}
# Physical pixels everywhere: window size and capture.
[void][OnlyCleanDev.Native]::SetProcessDPIAware()

$script:Uia = [System.Windows.Automation.AutomationElement]
$script:Tree = [System.Windows.Automation.TreeScope]
$script:Repo = Split-Path -Parent $PSScriptRoot
$script:PipeName = 'OnlyCleanDev'

function Start-DevTray {
    <# Builds the debug binaries, starts the console service and the tray. #>
    param(
        [ValidateSet('en', 'it')] [string] $Language = 'en',
        [ValidateSet('light', 'dark', 'windows')] [string] $Theme = 'light',
        [int] $Width = 1350,
        [int] $Height = 930,
        [switch] $NoBuild
    )
    if (-not $NoBuild) {
        & cargo build -p onlyclean-service -p onlyclean-tray --manifest-path (Join-Path $script:Repo 'Cargo.toml')
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    }
    $bin = Join-Path $script:Repo 'target\debug'
    if (Test-Path "\\.\pipe\$script:PipeName") {
        throw "\\.\pipe\$script:PipeName already exists: another test service is running."
    }

    $dataDir = Join-Path ([IO.Path]::GetTempPath()) ("onlyclean-dev-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Path $dataDir | Out-Null
    # Every automatic trigger off: the console service would otherwise clean
    # the real profile at startup.
    Set-Content -Path (Join-Path $dataDir 'config.toml') -Encoding utf8NoBOM -Value @'
level = "standard"

[triggers]
on_boot = false
on_logon = false
'@

    $env:ONLYCLEAN_PIPE_NAME = $script:PipeName
    $env:ONLYCLEAN_LANG = $Language
    if ($Theme -eq 'windows') { Remove-Item Env:ONLYCLEAN_COLOR_SCHEME -ErrorAction SilentlyContinue }
    else { $env:ONLYCLEAN_COLOR_SCHEME = $Theme }

    $session = [pscustomobject]@{ DataDir = $dataDir; Service = $null; Tray = $null; Window = $null; Hwnd = [IntPtr]::Zero }
    try {
        $session.Service = Start-Process -FilePath (Join-Path $bin 'onlyclean-service.exe') -PassThru -WindowStyle Hidden `
            -ArgumentList 'console', '--data-dir', "`"$dataDir`"", '--seconds', '3600' `
            -RedirectStandardOutput (Join-Path $dataDir 'console.out') -RedirectStandardError (Join-Path $dataDir 'console.err')
        $deadline = (Get-Date).AddSeconds(30)
        while (-not (Test-Path "\\.\pipe\$script:PipeName")) {
            if ($session.Service.HasExited) { throw "console service exited: $(Get-Content -Raw (Join-Path $dataDir 'console.err'))" }
            if ((Get-Date) -gt $deadline) { throw 'console service pipe did not appear' }
            Start-Sleep -Milliseconds 200
        }

        $session.Tray = Start-Process -FilePath (Join-Path $bin 'onlyclean-tray.exe') -ArgumentList '--open' -PassThru
        $cond = New-Object System.Windows.Automation.PropertyCondition($script:Uia::ProcessIdProperty, $session.Tray.Id)
        $deadline = (Get-Date).AddSeconds(30)
        while (-not $session.Window) {
            if ((Get-Date) -gt $deadline) { throw 'tray window did not appear' }
            Start-Sleep -Milliseconds 300
            $session.Window = $script:Uia::RootElement.FindAll($script:Tree::Children, $cond) |
                Where-Object { $_.Current.Name -eq 'OnlyClean' -and $_.Current.ControlType -eq [System.Windows.Automation.ControlType]::Window } |
                Select-Object -First 1
        }
        $session.Hwnd = [IntPtr]$session.Window.Current.NativeWindowHandle
        if ($Theme -ne 'windows') {
            # Windows draws the title bar: match it to the forced theme
            # (DWMWA_USE_IMMERSIVE_DARK_MODE).
            $dark = [int]($Theme -eq 'dark')
            [void][OnlyCleanDev.Native]::DwmSetWindowAttribute($session.Hwnd, 20, [ref]$dark, 4)
        }
        # SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED
        [void][OnlyCleanDev.Native]::SetWindowPos($session.Hwnd, [IntPtr]::Zero, 40, 40, $Width, $Height, 0x34)
        $deadline = (Get-Date).AddSeconds(20)
        while (@(Get-TrayTabs $session).Count -lt 8) {
            if ((Get-Date) -gt $deadline) { throw 'tray tabs did not appear' }
            Start-Sleep -Milliseconds 300
        }
        # First answers of the service (state, configuration).
        Start-Sleep -Seconds 2
        return $session
    } catch {
        Stop-DevTray $session
        throw
    }
}

function Stop-DevTray {
    <# Stops the tray and console service started by Start-DevTray, removes its data folder. #>
    param($Session)
    if (-not $Session) { return }
    foreach ($p in @($Session.Tray, $Session.Service)) {
        if ($p -and -not $p.HasExited) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
            $p.WaitForExit(5000) | Out-Null
        }
    }
    if ($Session.DataDir -and (Test-Path $Session.DataDir)) {
        Remove-Item -Recurse -Force $Session.DataDir -ErrorAction SilentlyContinue
    }
    Remove-Item Env:ONLYCLEAN_PIPE_NAME, Env:ONLYCLEAN_LANG, Env:ONLYCLEAN_COLOR_SCHEME -ErrorAction SilentlyContinue
}

function Get-TrayElements {
    param($Session, [System.Windows.Automation.ControlType] $Type)
    $cond = New-Object System.Windows.Automation.PropertyCondition($script:Uia::ControlTypeProperty, $Type)
    $Session.Window.FindAll($script:Tree::Descendants, $cond)
}

function Get-TrayTabs {
    param($Session)
    Get-TrayElements $Session ([System.Windows.Automation.ControlType]::TabItem)
}

function Get-SelectedTrayTab {
    param($Session)
    foreach ($t in Get-TrayTabs $Session) {
        if ($t.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected) {
            return $t.Current.Name
        }
    }
}

function Select-TrayTab {
    <# Selects a tab by its visible name through SelectionItemPattern. #>
    param($Session, [string] $Name)
    $tab = Get-TrayTabs $Session | Where-Object { $_.Current.Name -eq $Name } | Select-Object -First 1
    if (-not $tab) { throw "tab '$Name' not found" }
    $tab.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
    Start-Sleep -Milliseconds 600
    if ((Get-SelectedTrayTab $Session) -ne $Name) { throw "tab '$Name' did not get selected" }
}

function Invoke-TrayScan {
    <# Presses the visible "Scan" button of the current tab. Nothing else is ever pressed. #>
    param($Session)
    $buttons = Get-TrayElements $Session ([System.Windows.Automation.ControlType]::Button) |
        Where-Object { -not $_.Current.IsOffscreen -and $_.Current.Name -in @('Scan', 'Analizza') }
    $button = $buttons | Select-Object -First 1
    if (-not $button) { throw 'no visible Scan button' }
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}

function Get-TrayDiskBar {
    <# Value of the Overview disk bar (a progress indicator), such as "33%". #>
    param($Session, [int] $TimeoutSeconds = 20)
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ($true) {
        $bar = Get-TrayElements $Session ([System.Windows.Automation.ControlType]::ProgressBar) |
            Where-Object { -not $_.Current.IsOffscreen } | Select-Object -First 1
        if ($bar) {
            $value = $null
            if ($bar.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$value)) {
                return $value.Current.Value
            }
            if ($bar.TryGetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern, [ref]$value)) {
                return "$([math]::Round($value.Current.Value))%"
            }
            return $bar.Current.Name
        }
        if ((Get-Date) -gt $deadline) { throw 'no disk bar on the Overview' }
        Start-Sleep -Milliseconds 500
    }
}

function Get-TrayText {
    <# Names of every visible element of the window (texts, labels, buttons). #>
    param($Session)
    $Session.Window.FindAll($script:Tree::Descendants, [System.Windows.Automation.Condition]::TrueCondition) |
        Where-Object { -not $_.Current.IsOffscreen -and $_.Current.Name } |
        ForEach-Object { $_.Current.Name }
}

function Wait-TrayText {
    <# Waits for a visible element whose name matches the regex; returns it. #>
    param($Session, [string] $Pattern, [int] $TimeoutSeconds = 120)
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ($true) {
        $hit = Get-TrayText $Session | Where-Object { $_ -match $Pattern } | Select-Object -First 1
        if ($hit) { return $hit }
        if ((Get-Date) -gt $deadline) { throw "no text matching '$Pattern' after $TimeoutSeconds s" }
        Start-Sleep -Milliseconds 500
    }
}

function Save-TrayWindow {
    <# Captures the window to a PNG with PrintWindow. Refuses the Overview tab. #>
    param($Session, [string] $Path)
    $tab = Get-SelectedTrayTab $Session
    if ($tab -in @('Overview', 'Panoramica')) { throw 'the Overview tab shows the computer and user names: not captured' }
    $rect = New-Object OnlyCleanDev.Native+RECT
    [void][OnlyCleanDev.Native]::GetWindowRect($Session.Hwnd, [ref]$rect)
    $w = $rect.Right - $rect.Left
    $h = $rect.Bottom - $rect.Top
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    try {
        # PW_RENDERFULLCONTENT: content drawn by the GPU too.
        if (-not [OnlyCleanDev.Native]::PrintWindow($Session.Hwnd, $hdc, 2)) { throw 'PrintWindow failed' }
    } finally {
        $g.ReleaseHdc($hdc)
        $g.Dispose()
    }
    $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    [pscustomobject]@{ Path = $Path; Width = $w; Height = $h; Tab = $tab }
}
