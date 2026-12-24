<#
.SYNOPSIS
    Installs (or uninstalls) Velox native Windows App (`Velox.exe`) as an elevated Windows Task
    Scheduler entry with Windows Defender Firewall rules and a Desktop shortcut so remote input
    works over Administrator windows (UIPI-safe, like Parsec) with a real click-to-open GUI.

.EXAMPLE
    .\scripts\install-host-elevated.ps1
    .\scripts\install-host-elevated.ps1 -Port 47984 -Codec h264 -Fps 60 -BitrateKbps 12000
    .\scripts\install-host-elevated.ps1 -Uninstall
#>
[CmdletBinding()]
param(
    [ValidateRange(1, 65535)]
    [int]$Port = 47984,

    [ValidateSet("h264", "hevc")]
    [string]$Codec = "h264",

    [ValidateRange(1, 240)]
    [int]$Fps = 60,

    [ValidateRange(500, 150000)]
    [int]$BitrateKbps = 12000,

    [switch]$NoAudio,
    [switch]$NoStartNow,
    [switch]$NoDesktopShortcut,
    [switch]$Uninstall,
    [switch]$PauseOnExit
)

$ErrorActionPreference = "Stop"

$taskName = "VeloxHost"
$discoveryPort = 47986
$updatePort = 47987
$fwRuleName = "Velox Host (UDP $Port)"

function Test-IsAdministrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

if (-not (Test-IsAdministrator)) {
    Write-Host "Elevation required (UAC) to configure elevated Scheduled Task & Firewall rule..." -ForegroundColor Cyan
    $argList = @(
        "-NoProfile",
        "-ExecutionPolicy", "Bypass",
        "-File", "`"$PSCommandPath`"",
        "-Port", $Port,
        "-Codec", $Codec,
        "-Fps", $Fps,
        "-BitrateKbps", $BitrateKbps
    )
    if ($NoAudio) { $argList += "-NoAudio" }
    if ($NoStartNow) { $argList += "-NoStartNow" }
    if ($NoDesktopShortcut) { $argList += "-NoDesktopShortcut" }
    if ($Uninstall) { $argList += "-Uninstall" }
    $argList += "-PauseOnExit"

    Start-Process -FilePath "powershell.exe" -ArgumentList $argList -Verb RunAs
    exit 0
}

try {
$repoRoot = Split-Path -Parent $PSScriptRoot
$localAppExe = Join-Path $PSScriptRoot "Velox.exe"
$localStagedExe = Join-Path $PSScriptRoot "Velox-update.exe"
$appExe = if ((Test-Path -LiteralPath $localAppExe) -or (Test-Path -LiteralPath $localStagedExe)) {
    $localAppExe
} else {
    Join-Path $repoRoot "target\release\Velox.exe"
}
$stagedAppExe = Join-Path (Split-Path -Parent $appExe) "Velox-update.exe"
$legacyHostExe = Join-Path $repoRoot "target\release\velox-host.exe"
$desktopDir = [Environment]::GetFolderPath("Desktop")
$shortcutPath = Join-Path $desktopDir "Velox.lnk"

if ($Uninstall) {
    Write-Host "Stopping and removing Scheduled Task '$taskName'..." -ForegroundColor Yellow
    Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
    Get-Process -Name "Velox","velox-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Remove-NetFirewallRule -DisplayName "Velox Host*" -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $shortcutPath) {
        Remove-Item -LiteralPath $shortcutPath -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Velox elevated task, firewall rules, and Desktop shortcut removed." -ForegroundColor Green
    if ($PauseOnExit) {
        Write-Host ""
        Read-Host "Press Enter to close"
    }
    exit 0
}

$targetExe = if (Test-Path -LiteralPath $appExe) {
    $appExe
} elseif (Test-Path -LiteralPath $stagedAppExe) {
    $stagedAppExe
} elseif (Test-Path -LiteralPath $legacyHostExe) {
    $legacyHostExe
} else {
    $null
}
if (-not $targetExe) {
    throw "Release binary not found at '$appExe'. Build first with: cargo build --release -p velox-host-windows"
}

# Stop any running old velox-host or Velox instance before switching to the elevated app.
Get-Process -Name "Velox","velox-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

# If an updated binary was staged while Velox.exe was running, promote it atomically now.
if (Test-Path -LiteralPath $stagedAppExe) {
    Write-Host "Applying staged Velox.exe update..." -ForegroundColor Cyan
    Move-Item -LiteralPath $stagedAppExe -Destination $appExe -Force
    $targetExe = $appExe
}

# Configure Windows Defender Firewall inbound UDP rules scoped specifically to Velox.exe.
Write-Host "Configuring Windows Firewall inbound UDP rules..." -ForegroundColor Cyan
Remove-NetFirewallRule -DisplayName "Velox Host*" -ErrorAction SilentlyContinue
New-NetFirewallRule `
    -DisplayName $fwRuleName `
    -Direction Inbound `
    -Action Allow `
    -Protocol UDP `
    -LocalPort "$Port" `
    -Program $targetExe `
    -Profile Any `
    -Description "Allow Velox native QUIC remote desktop traffic on UDP $Port." | Out-Null

if ($Port -ne $discoveryPort) {
    New-NetFirewallRule `
        -DisplayName "Velox Host Discovery LAN (UDP $discoveryPort)" `
        -Direction Inbound `
        -Action Allow `
        -Protocol UDP `
        -LocalPort "$discoveryPort" `
        -Program $targetExe `
        -Profile Private,Domain `
        -Description "Allow Velox LAN peer discovery on Private/Domain networks (UDP $discoveryPort)." | Out-Null

    New-NetFirewallRule `
        -DisplayName "Velox Host Discovery Tailscale (UDP $discoveryPort)" `
        -Direction Inbound `
        -Action Allow `
        -Protocol UDP `
        -LocalPort "$discoveryPort" `
        -RemoteAddress "100.64.0.0/10" `
        -Program $targetExe `
        -Profile Any `
        -Description "Allow Velox Tailscale peer discovery exclusively from Tailscale CGNAT (UDP $discoveryPort)." | Out-Null
}

New-NetFirewallRule `
    -DisplayName "Velox Host Updater LAN (TCP $updatePort)" `
    -Direction Inbound `
    -Action Allow `
    -Protocol TCP `
    -LocalPort "$updatePort" `
    -Program $targetExe `
    -Profile Private,Domain `
    -Description "Allow Velox LAN peer-to-peer update server on Private/Domain networks (TCP $updatePort)." | Out-Null

New-NetFirewallRule `
    -DisplayName "Velox Host Updater Tailscale (TCP $updatePort)" `
    -Direction Inbound `
    -Action Allow `
    -Protocol TCP `
    -LocalPort "$updatePort" `
    -RemoteAddress "100.64.0.0/10" `
    -Program $targetExe `
    -Profile Any `
    -Description "Allow Velox Tailscale peer-to-peer update server exclusively from Tailscale CGNAT (TCP $updatePort)." | Out-Null

# Build arguments (Velox.exe opens dashboard on start unless --minimized is passed).
$isGuiBin = [System.IO.Path]::GetFileName($targetExe).Equals("Velox.exe", [System.StringComparison]::OrdinalIgnoreCase)
$hostArgs = if ($isGuiBin) {
    @("--port", $Port, "--codec", $Codec, "--fps", $Fps, "--bitrate-kbps", $BitrateKbps)
} else {
    @("--serve", "--port", $Port, "--codec", $Codec, "--fps", $Fps, "--bitrate-kbps", $BitrateKbps, "--gui")
}
if ($NoAudio) { $hostArgs += "--no-audio" }
$argString = $hostArgs -join " "

$workDir = Split-Path -Parent $targetExe
$currentUser = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$action = New-ScheduledTaskAction -Execute $targetExe -Argument $argString -WorkingDirectory $workDir
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $currentUser
$principal = New-ScheduledTaskPrincipal -UserId $currentUser -LogonType Interactive -RunLevel Highest
$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -MultipleInstances IgnoreNew `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1)

Write-Host "Registering elevated Scheduled Task '$taskName' for user '$currentUser'..." -ForegroundColor Cyan
Register-ScheduledTask `
    -TaskName $taskName `
    -Action $action `
    -Trigger $trigger `
    -Principal $principal `
    -Settings $settings `
    -Description "Velox native ultra-low-latency remote desktop app (elevated for UIPI input compatibility)." `
    -Force | Out-Null

if (-not $NoDesktopShortcut -and $desktopDir -and (Test-Path -LiteralPath $desktopDir)) {
    Write-Host "Creating Desktop shortcut '$shortcutPath'..." -ForegroundColor Cyan
    $wsh = New-Object -ComObject WScript.Shell
    $sc = $wsh.CreateShortcut($shortcutPath)
    $sc.TargetPath = $targetExe
    $sc.WorkingDirectory = $workDir
    $sc.Description = "Velox - Native Remote Desktop"
    $sc.Save()
}

if (-not $NoStartNow) {
    Write-Host "Starting elevated Velox Desktop App now..." -ForegroundColor Cyan
    Start-ScheduledTask -TaskName $taskName
    Start-Sleep -Seconds 1
    $proc = Get-Process -Name "Velox","velox-host" -ErrorAction SilentlyContinue
    if ($proc) {
        Write-Host "Velox is running elevated (PID $($proc.Id))." -ForegroundColor Green
        Write-Host "Click the Velox icon in the System Tray (or the Desktop shortcut) anytime to open the dashboard." -ForegroundColor Gray
    } else {
        Write-Warning "Task started, but Velox process was not detected yet. Check Task Scheduler history for '$taskName'."
    }
}

Write-Host ""
Write-Host "Done! To uninstall later, run:" -ForegroundColor Green
Write-Host "  .\scripts\install-host-elevated.ps1 -Uninstall" -ForegroundColor White
} catch {
    Write-Host ""
    Write-Host "ERROR: $_" -ForegroundColor Red
    if ($PauseOnExit) {
        Read-Host "Press Enter to close"
    }
    exit 1
}

if ($PauseOnExit) {
    Write-Host ""
    Read-Host "Press Enter to close"
}
