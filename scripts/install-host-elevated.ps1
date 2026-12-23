<#
.SYNOPSIS
    Installs (or uninstalls) Velox Windows Host as an elevated Windows Task Scheduler entry
    with Windows Defender Firewall rules so remote input works over Administrator windows
    (UIPI-safe, like Parsec) without prompting UAC on every launch.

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
    [switch]$NoTray,
    [switch]$NoStartNow,
    [switch]$Uninstall,
    [switch]$PauseOnExit
)

$ErrorActionPreference = "Stop"

$taskName = "VeloxHost"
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
    if ($NoTray) { $argList += "-NoTray" }
    if ($NoStartNow) { $argList += "-NoStartNow" }
    if ($Uninstall) { $argList += "-Uninstall" }
    $argList += "-PauseOnExit"

    Start-Process -FilePath "powershell.exe" -ArgumentList $argList -Verb RunAs
    exit 0
}

try {

$repoRoot = Split-Path -Parent $PSScriptRoot
$hostExe = Join-Path $repoRoot "target\release\velox-host.exe"

if ($Uninstall) {
    Write-Host "Stopping and removing Scheduled Task '$taskName'..." -ForegroundColor Yellow
    Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
    Get-Process -Name "velox-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Remove-NetFirewallRule -DisplayName "Velox Host*" -ErrorAction SilentlyContinue
    Write-Host "Velox Host elevated task and firewall rules removed." -ForegroundColor Green
    exit 0
}

if (-not (Test-Path -LiteralPath $hostExe)) {
    throw "Release binary not found at '$hostExe'. Build first with: cargo build --release -p velox-host-windows"
}

# Stop any running non-elevated instance before switching to the elevated task.
Get-Process -Name "velox-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

# Configure Windows Defender Firewall inbound UDP rule scoped specifically to velox-host.exe.
Write-Host "Configuring Windows Firewall inbound UDP rule '$fwRuleName'..." -ForegroundColor Cyan
Remove-NetFirewallRule -DisplayName "Velox Host*" -ErrorAction SilentlyContinue
New-NetFirewallRule `
    -DisplayName $fwRuleName `
    -Direction Inbound `
    -Action Allow `
    -Protocol UDP `
    -LocalPort $Port `
    -Program $hostExe `
    -Profile Any `
    -Description "Allow Velox native QUIC remote desktop traffic on UDP $Port." | Out-Null

# Build host arguments.
$hostArgs = @("--serve", "--port", $Port, "--codec", $Codec, "--fps", $Fps, "--bitrate-kbps", $BitrateKbps)
if ($NoAudio) { $hostArgs += "--no-audio" }
if ($NoTray) { $hostArgs += "--no-tray" }
$argString = $hostArgs -join " "

$currentUser = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$action = New-ScheduledTaskAction -Execute $hostExe -Argument $argString -WorkingDirectory $repoRoot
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
    -Description "Velox native ultra-low-latency remote desktop host (elevated for UIPI input compatibility)." `
    -Force | Out-Null

if (-not $NoStartNow) {
    Write-Host "Starting elevated Velox Host now..." -ForegroundColor Cyan
    Start-ScheduledTask -TaskName $taskName
    Start-Sleep -Seconds 1
    $proc = Get-Process -Name "velox-host" -ErrorAction SilentlyContinue
    if ($proc) {
        Write-Host "Velox Host is running elevated (PID $($proc.Id))." -ForegroundColor Green
        Write-Host "Tip: Right-click the Velox icon in the System Tray to copy the Pairing URI or PIN." -ForegroundColor Gray
    } else {
        Write-Warning "Task started, but velox-host process was not detected yet. Check Task Scheduler history for '$taskName'."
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
