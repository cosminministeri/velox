<#
.SYNOPSIS
    Installs (or uninstalls) Velox native Windows App (`Velox.exe`) as a `LocalSystem` Windows
    Service (`VeloxService`, automatic startup) installed under `C:\Program Files\Velox\Velox.exe`
    with hardened ACLs, Admin / UAC Secure Desktop / Lock Screen / remote `Ctrl+Alt+Del` (`SendSAS`)
    support, Windows Defender Firewall rules, and a Desktop shortcut for the Companion Dashboard.

    Pass `-TaskOnly` to install the legacy elevated Scheduled Task (`VeloxHost`) instead.

.EXAMPLE
    .\scripts\install-host-elevated.ps1
    .\scripts\install-host-elevated.ps1 -Port 47984 -Codec h264 -Fps 60 -BitrateKbps 12000
    .\scripts\install-host-elevated.ps1 -TaskOnly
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

    [switch]$TaskOnly,
    [switch]$NoAudio,
    [switch]$NoStartNow,
    [switch]$NoDesktopShortcut,
    [switch]$Uninstall,
    [switch]$PauseOnExit
)

$ErrorActionPreference = "Stop"

$serviceName = "VeloxService"
$serviceDisplayName = "Velox Remote Desktop Service"
$taskName = "VeloxHost"
$discoveryPort = 47986
$updatePort = 47987
$fwRuleName = "Velox Host (UDP $Port)"

$programFilesRoot = if ($env:ProgramFiles) { $env:ProgramFiles } else { "C:\Program Files" }
$serviceInstallDir = Join-Path $programFilesRoot "Velox"
$serviceInstallExe = Join-Path $serviceInstallDir "Velox.exe"

$programDataRoot = if ($env:ProgramData) { $env:ProgramData } else { "C:\ProgramData" }
$sharedConfigDir = Join-Path $programDataRoot "Velox"
$sharedUpdatesDir = Join-Path $sharedConfigDir "updates"
$serviceModeMarker = Join-Path $sharedConfigDir "service.mode"
$liveStatusFile = Join-Path $sharedConfigDir "live_status.json"
$userAppDataRoot = if ($env:APPDATA) { $env:APPDATA } else { [Environment]::GetFolderPath("ApplicationData") }
$userConfigDir = Join-Path $userAppDataRoot "Velox"

function Test-IsAdministrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Invoke-NativeCommand {
    param(
        [Parameter(Mandatory = $true)]
        [string]$FilePath,
        [Parameter(Mandatory = $true)]
        [string]$Arguments,
        [switch]$IgnoreExitCode
    )

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.Arguments = $Arguments
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true

    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    [void]$proc.Start()
    $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
    $stderrTask = $proc.StandardError.ReadToEndAsync()
    $proc.WaitForExit()
    $stdout = $stdoutTask.GetAwaiter().GetResult()
    $stderr = $stderrTask.GetAwaiter().GetResult()
    $code = $proc.ExitCode
    $proc.Dispose()

    if (-not $IgnoreExitCode -and $code -ne 0) {
        $detail = ($stdout + "`n" + $stderr).Trim()
        throw "'$FilePath $Arguments' failed with exit code $code. $detail"
    }
    return $code
}

function Stop-VeloxServiceIfPresent {
    $svc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
    if (-not $svc) {
        return
    }
    if ($svc.Status -ne [System.ServiceProcess.ServiceControllerStatus]::Stopped) {
        Write-Host "Stopping Windows Service '$serviceName'..." -ForegroundColor Cyan
        Invoke-NativeCommand -FilePath "sc.exe" -Arguments "stop $serviceName" -IgnoreExitCode | Out-Null
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        while ([DateTime]::UtcNow -lt $deadline) {
            $svc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
            if (-not $svc -or $svc.Status -eq [System.ServiceProcess.ServiceControllerStatus]::Stopped) {
                break
            }
            Start-Sleep -Milliseconds 250
        }
    }
}

function Remove-VeloxServiceIfPresent {
    $svc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
    if (-not $svc) {
        return
    }
    Stop-VeloxServiceIfPresent
    Write-Host "Removing Windows Service '$serviceName'..." -ForegroundColor Cyan
    Invoke-NativeCommand -FilePath "sc.exe" -Arguments "delete $serviceName" -IgnoreExitCode | Out-Null

    $deadline = [DateTime]::UtcNow.AddSeconds(8)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (-not (Get-Service -Name $serviceName -ErrorAction SilentlyContinue)) {
            break
        }
        Start-Sleep -Milliseconds 250
    }
}

function Stop-AllVeloxInstances {
    Stop-VeloxServiceIfPresent
    Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
    Get-Process -Name "Velox","velox-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 600
}

function Install-HardenedServiceBinary {
    param(
        [Parameter(Mandatory = $true)]
        [string]$SourceExe
    )

    if (-not (Test-Path -LiteralPath $serviceInstallDir)) {
        Write-Host "Creating protected service directory '$serviceInstallDir'..." -ForegroundColor Cyan
        New-Item -ItemType Directory -Path $serviceInstallDir -Force | Out-Null
    }

    # Lock Program Files\Velox BEFORE placing the binary:
    # *S-1-5-18 = NT AUTHORITY\SYSTEM, *S-1-5-32-544 = BUILTIN\Administrators, *S-1-5-32-545 = BUILTIN\Users.
    # Users get Read & Execute only (no write, no DLL sideloading, no binary swap LPE).
    $dirAclArgs = "`"$serviceInstallDir`" /inheritance:r /grant:r `"*S-1-5-18:(OI)(CI)F`" `"*S-1-5-32-544:(OI)(CI)F`" `"*S-1-5-32-545:(OI)(CI)RX`""
    Invoke-NativeCommand -FilePath "icacls.exe" -Arguments $dirAclArgs | Out-Null

    $srcFull = [System.IO.Path]::GetFullPath($SourceExe)
    $dstFull = [System.IO.Path]::GetFullPath($serviceInstallExe)
    if (-not $srcFull.Equals($dstFull, [System.StringComparison]::OrdinalIgnoreCase)) {
        Write-Host "Installing Velox binary to '$serviceInstallExe'..." -ForegroundColor Cyan
        $tmpDst = "$serviceInstallExe.new"
        if (Test-Path -LiteralPath $tmpDst) {
            Remove-Item -LiteralPath $tmpDst -Force -ErrorAction SilentlyContinue
        }
        Copy-Item -LiteralPath $SourceExe -Destination $tmpDst -Force
        Move-Item -LiteralPath $tmpDst -Destination $serviceInstallExe -Force
    }

    # Enforce explicit read-only-for-users DACL on the installed executable itself.
    $exeAclArgs = "`"$serviceInstallExe`" /inheritance:r /grant:r `"*S-1-5-18:F`" `"*S-1-5-32-544:F`" `"*S-1-5-32-545:RX`""
    Invoke-NativeCommand -FilePath "icacls.exe" -Arguments $exeAclArgs | Out-Null

    return $serviceInstallExe
}

function Register-VeloxFirewallRules {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ProgramPath
    )

    Write-Host "Configuring Fortress Windows Firewall inbound rules for '$ProgramPath'..." -ForegroundColor Cyan
    Remove-NetFirewallRule -DisplayName "Velox Host*" -ErrorAction SilentlyContinue
    Remove-NetFirewallRule -DisplayName "Velox Service*" -ErrorAction SilentlyContinue

    New-NetFirewallRule `
        -DisplayName "Velox Host LAN (UDP $Port)" `
        -Direction Inbound `
        -Action Allow `
        -Protocol UDP `
        -LocalPort "$Port" `
        -RemoteAddress "LocalSubnet" `
        -Program $ProgramPath `
        -Profile Any `
        -Description "Allow Velox native QUIC remote desktop traffic strictly on LocalSubnet (UDP $Port, Private and Public Wi-Fi/Ethernet)." | Out-Null

    New-NetFirewallRule `
        -DisplayName "Velox Host Tailscale (UDP $Port)" `
        -Direction Inbound `
        -Action Allow `
        -Protocol UDP `
        -LocalPort "$Port" `
        -RemoteAddress "100.64.0.0/10" `
        -Program $ProgramPath `
        -Profile Any `
        -Description "Allow Velox native QUIC remote desktop traffic exclusively from Tailscale CGNAT (UDP $Port)." | Out-Null

    if ($Port -ne $discoveryPort) {
        New-NetFirewallRule `
            -DisplayName "Velox Host Discovery LAN (UDP $discoveryPort)" `
            -Direction Inbound `
            -Action Allow `
            -Protocol UDP `
            -LocalPort "$discoveryPort" `
            -RemoteAddress "LocalSubnet" `
            -Program $ProgramPath `
            -Profile Any `
            -Description "Allow Velox LAN peer discovery strictly on LocalSubnet (UDP $discoveryPort, Private and Public Wi-Fi/Ethernet)." | Out-Null

        New-NetFirewallRule `
            -DisplayName "Velox Host Discovery Tailscale (UDP $discoveryPort)" `
            -Direction Inbound `
            -Action Allow `
            -Protocol UDP `
            -LocalPort "$discoveryPort" `
            -RemoteAddress "100.64.0.0/10" `
            -Program $ProgramPath `
            -Profile Any `
            -Description "Allow Velox Tailscale peer discovery exclusively from Tailscale CGNAT (UDP $discoveryPort)." | Out-Null
    }

    New-NetFirewallRule `
        -DisplayName "Velox Host mDNS LAN (UDP 5353)" `
        -Direction Inbound `
        -Action Allow `
        -Protocol UDP `
        -LocalPort "5353" `
        -RemoteAddress "LocalSubnet" `
        -Program $ProgramPath `
        -Profile Any `
        -Description "Allow Velox mDNS LAN peer discovery strictly on LocalSubnet (UDP 5353, Private and Public Wi-Fi/Ethernet)." | Out-Null

    New-NetFirewallRule `
        -DisplayName "Velox Host Updater Tailscale (TCP $updatePort)" `
        -Direction Inbound `
        -Action Allow `
        -Protocol TCP `
        -LocalPort "$updatePort" `
        -RemoteAddress "100.64.0.0/10" `
        -Program $ProgramPath `
        -Profile Any `
        -Description "Allow Velox Tailscale peer-to-peer update server exclusively from Tailscale CGNAT (TCP $updatePort)." | Out-Null
}

function Copy-UserConfigToSharedDir {
    if (-not (Test-Path -LiteralPath $userConfigDir)) {
        return
    }

    Write-Host "Checking existing Velox config in '$userConfigDir' for migration..." -ForegroundColor Cyan
    $filesToMigrate = @(
        "host_cert.der",
        "host_key.der",
        "access.key",
        "friends.json",
        "github.token",
        "signaling.conf",
        "inbox_ecdh.key",
        "cloud_owner.token"
    )

    foreach ($fileName in $filesToMigrate) {
        $src = Join-Path $userConfigDir $fileName
        $dst = Join-Path $sharedConfigDir $fileName
        if ((Test-Path -LiteralPath $src) -and -not (Test-Path -LiteralPath $dst)) {
            Copy-Item -LiteralPath $src -Destination $dst -Force
            Write-Host "  Migrated $fileName -> $sharedConfigDir" -ForegroundColor Gray
        }
    }

    $srcUpdates = Join-Path $userConfigDir "updates"
    if (Test-Path -LiteralPath $srcUpdates) {
        if (-not (Test-Path -LiteralPath $sharedUpdatesDir)) {
            New-Item -ItemType Directory -Path $sharedUpdatesDir -Force | Out-Null
        }
        Get-ChildItem -LiteralPath $srcUpdates -Force -ErrorAction SilentlyContinue | ForEach-Object {
            $dstChild = Join-Path $sharedUpdatesDir $_.Name
            if (-not (Test-Path -LiteralPath $dstChild)) {
                Copy-Item -LiteralPath $_.FullName -Destination $dstChild -Recurse -Force
                Write-Host "  Migrated updates\$($_.Name) -> $sharedUpdatesDir" -ForegroundColor Gray
            }
        }
    }
}

function Set-SharedConfigAcls {
    Write-Host "Configuring hardened ACLs on '$sharedConfigDir'..." -ForegroundColor Cyan
    # Universal well-known SIDs (language-independent):
    # *S-1-5-18 = NT AUTHORITY\SYSTEM, *S-1-5-32-544 = BUILTIN\Administrators, *S-1-5-11 = Authenticated Users.
    # Root grants non-inherited traverse/list (RX) to Authenticated Users; all new children default to SYSTEM+Admins ONLY.
    $dirArgs = "`"$sharedConfigDir`" /inheritance:r /grant:r `"*S-1-5-18:(OI)(CI)F`" `"*S-1-5-32-544:(OI)(CI)F`" `"*S-1-5-11:(RX)`""
    Invoke-NativeCommand -FilePath "icacls.exe" -Arguments $dirArgs | Out-Null

    # Create and lock updates\ strictly to SYSTEM + Administrators (zero non-Admin write/junction poisoning).
    if (Test-Path -LiteralPath $sharedUpdatesDir) {
        $updatesItem = Get-Item -LiteralPath $sharedUpdatesDir -Force
        if (($updatesItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "Refusing to use reparse point / junction at '$sharedUpdatesDir'."
        }
    } else {
        New-Item -ItemType Directory -Path $sharedUpdatesDir -Force | Out-Null
    }
    $updatesArgs = "`"$sharedUpdatesDir`" /inheritance:r /grant:r `"*S-1-5-18:(OI)(CI)F`" `"*S-1-5-32-544:(OI)(CI)F`""
    Invoke-NativeCommand -FilePath "icacls.exe" -Arguments $updatesArgs | Out-Null
    if (Get-ChildItem -LiteralPath $sharedUpdatesDir -Force -ErrorAction SilentlyContinue) {
        Invoke-NativeCommand -FilePath "icacls.exe" -Arguments "`"$sharedUpdatesDir\*`" /reset /T" | Out-Null
    }

    # Public non-secret files: read-only (*S-1-5-11:R) so non-elevated Companion Dashboard can read status/certs.
    $publicReadOnlyFiles = @(
        "service.mode",
        "host_cert.der",
        "live_status.json",
        "signaling.conf"
    )
    foreach ($name in $publicReadOnlyFiles) {
        $filePath = Join-Path $sharedConfigDir $name
        if (Test-Path -LiteralPath $filePath) {
            $pubArgs = "`"$filePath`" /inheritance:r /grant:r `"*S-1-5-18:F`" `"*S-1-5-32-544:F`" `"*S-1-5-11:R`""
            Invoke-NativeCommand -FilePath "icacls.exe" -Arguments $pubArgs | Out-Null
        }
    }

    # Secret files: strictly SYSTEM + Administrators only (zero non-Admin read/write).
    $secretFiles = @(
        "host_key.der",
        "access.key",
        "friends.json",
        "live_pin.secret",
        "github.token",
        "security_audit.log",
        "security_audit.log.1",
        "pending_approval.json",
        "pending_decision.json",
        "inbox_ecdh.key",
        "cloud_owner.token",
        "pending_friend_requests.json",
        "cloud_friend_toast.json",
        "sent_friend_requests.json",
        "handled_friend_requests.json"
    )
    foreach ($name in $secretFiles) {
        $filePath = Join-Path $sharedConfigDir $name
        if (Test-Path -LiteralPath $filePath) {
            $secArgs = "`"$filePath`" /inheritance:r /grant:r `"*S-1-5-18:F`" `"*S-1-5-32-544:F`""
            Invoke-NativeCommand -FilePath "icacls.exe" -Arguments $secArgs | Out-Null
        }
    }
}

function Enable-SoftwareSasPolicy {
    Write-Host "Enabling Windows SoftwareSASGeneration policy (Ctrl+Alt+Del via SendSAS)..." -ForegroundColor Cyan
    $sasRegPath = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System"
    if (-not (Test-Path -LiteralPath $sasRegPath)) {
        New-Item -Path $sasRegPath -Force | Out-Null
    }
    New-ItemProperty -Path $sasRegPath -Name "SoftwareSASGeneration" -PropertyType DWord -Value 3 -Force | Out-Null
}

function New-VeloxDesktopShortcut {
    param(
        [Parameter(Mandatory = $true)]
        [string]$TargetPath,
        [Parameter(Mandatory = $true)]
        [string]$WorkingDirectory,
        [Parameter(Mandatory = $true)]
        [string]$ShortcutPath
    )

    $desktopDir = Split-Path -Parent $ShortcutPath
    if (-not $NoDesktopShortcut -and $desktopDir -and (Test-Path -LiteralPath $desktopDir)) {
        Write-Host "Creating Desktop shortcut '$ShortcutPath'..." -ForegroundColor Cyan
        $wsh = New-Object -ComObject WScript.Shell
        $sc = $wsh.CreateShortcut($ShortcutPath)
        $sc.TargetPath = $TargetPath
        $sc.WorkingDirectory = $WorkingDirectory
        $sc.Description = "Velox - Native Remote Desktop"
        $sc.Save()
    }
}

if (-not (Test-IsAdministrator)) {
    $modeLabel = if ($Uninstall) {
        "uninstall Velox Service/Task & Firewall rules"
    } elseif ($TaskOnly) {
        "configure elevated Scheduled Task & Firewall rules"
    } else {
        "install VeloxService (LocalSystem), Secure Desktop SAS & Firewall rules"
    }
    Write-Host "Elevation required (UAC) to $modeLabel..." -ForegroundColor Cyan
    $argList = @(
        "-NoProfile",
        "-ExecutionPolicy", "Bypass",
        "-File", "`"$PSCommandPath`"",
        "-Port", $Port,
        "-Codec", $Codec,
        "-Fps", $Fps,
        "-BitrateKbps", $BitrateKbps
    )
    if ($TaskOnly) { $argList += "-TaskOnly" }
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
        Write-Host "Uninstalling Velox Service, Scheduled Task, Firewall rules, installed binary, and Desktop shortcut..." -ForegroundColor Yellow
        Remove-VeloxServiceIfPresent
        Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
        Get-Process -Name "Velox","velox-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 400
        Remove-NetFirewallRule -DisplayName "Velox Host*" -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $serviceModeMarker) {
            Remove-Item -LiteralPath $serviceModeMarker -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $liveStatusFile) {
            Remove-Item -LiteralPath $liveStatusFile -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $shortcutPath) {
            Remove-Item -LiteralPath $shortcutPath -Force -ErrorAction SilentlyContinue
        }
        foreach ($binArtifact in @($serviceInstallExe, "$serviceInstallExe.new", "$serviceInstallExe.bak")) {
            if (Test-Path -LiteralPath $binArtifact) {
                Remove-Item -LiteralPath $binArtifact -Force -ErrorAction SilentlyContinue
            }
        }
        if ((Test-Path -LiteralPath $serviceInstallDir) -and -not (Get-ChildItem -LiteralPath $serviceInstallDir -Force -ErrorAction SilentlyContinue)) {
            Remove-Item -LiteralPath $serviceInstallDir -Force -ErrorAction SilentlyContinue
        }
        Write-Host "Velox Windows Service, Scheduled Task, Program Files binary, service.mode marker, Firewall rules, and Desktop shortcut removed." -ForegroundColor Green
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

    # Stop any running service, task, or Velox process before replacing binaries or reconfiguring.
    Stop-AllVeloxInstances

    # If an updated binary was staged while Velox.exe was running, promote it atomically now.
    if (Test-Path -LiteralPath $stagedAppExe) {
        Write-Host "Applying staged Velox.exe update..." -ForegroundColor Cyan
        Move-Item -LiteralPath $stagedAppExe -Destination $appExe -Force
        $targetExe = $appExe
    }

    $currentUser = [Security.Principal.WindowsIdentity]::GetCurrent().Name

    if ($TaskOnly) {
        # Legacy Scheduled Task mode (user-session elevated, no UAC/Lock Screen SYSTEM service).
        Remove-VeloxServiceIfPresent
        if (Test-Path -LiteralPath $serviceModeMarker) {
            Remove-Item -LiteralPath $serviceModeMarker -Force -ErrorAction SilentlyContinue
        }

        Register-VeloxFirewallRules -ProgramPath $targetExe

        $isGuiBin = [System.IO.Path]::GetFileName($targetExe).Equals("Velox.exe", [System.StringComparison]::OrdinalIgnoreCase)
        $workDir = Split-Path -Parent $targetExe
        $hostArgs = if ($isGuiBin) {
            @("--port", $Port, "--codec", $Codec, "--fps", $Fps, "--bitrate-kbps", $BitrateKbps)
        } else {
            @("--serve", "--port", $Port, "--codec", $Codec, "--fps", $Fps, "--bitrate-kbps", $BitrateKbps, "--gui")
        }
        if ($NoAudio) { $hostArgs += "--no-audio" }
        $argString = $hostArgs -join " "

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

        New-VeloxDesktopShortcut -TargetPath $targetExe -WorkingDirectory $workDir -ShortcutPath $shortcutPath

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
    } else {
        # Default mode: Windows Service (`VeloxService`, LocalSystem, Automatic startup)
        # installed into locked `C:\Program Files\Velox\Velox.exe` to prevent non-Admin LPE.
        Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue

        $installedExe = Install-HardenedServiceBinary -SourceExe $targetExe
        $isGuiBin = [System.IO.Path]::GetFileName($installedExe).Equals("Velox.exe", [System.StringComparison]::OrdinalIgnoreCase)

        Register-VeloxFirewallRules -ProgramPath $installedExe

        if (-not (Test-Path -LiteralPath $sharedConfigDir)) {
            Write-Host "Creating shared service config directory '$sharedConfigDir'..." -ForegroundColor Cyan
            New-Item -ItemType Directory -Path $sharedConfigDir -Force | Out-Null
        }

        # Lock directory and updates\ ACLs BEFORE migrating secrets (eliminates TOCTOU window).
        Set-SharedConfigAcls
        Copy-UserConfigToSharedDir
        [System.IO.File]::WriteAllText($serviceModeMarker, "VeloxService`r`n", [System.Text.Encoding]::ASCII)
        Set-SharedConfigAcls
        Enable-SoftwareSasPolicy

        Remove-VeloxServiceIfPresent

        $svcArgs = @("--service", "--port", $Port, "--codec", $Codec, "--fps", $Fps, "--bitrate-kbps", $BitrateKbps)
        if ($NoAudio) { $svcArgs += "--no-audio" }
        $svcArgString = $svcArgs -join " "

        Write-Host "Registering Windows Service '$serviceName' (LocalSystem, Automatic) -> '$installedExe'..." -ForegroundColor Cyan
        $scCreateArgs = "create $serviceName binPath= `"\`"$installedExe\`" $svcArgString`" start= auto obj= LocalSystem DisplayName= `"$serviceDisplayName`""
        Invoke-NativeCommand -FilePath "sc.exe" -Arguments $scCreateArgs | Out-Null

        $scDescArgs = "description $serviceName `"Velox native ultra-low-latency remote desktop host (LocalSystem service with Admin, UAC, Lock Screen, and Ctrl+Alt+Del support).`""
        Invoke-NativeCommand -FilePath "sc.exe" -Arguments $scDescArgs -IgnoreExitCode | Out-Null

        $scFailureArgs = "failure $serviceName reset= 86400 actions= restart/3000/restart/5000/restart/10000"
        Invoke-NativeCommand -FilePath "sc.exe" -Arguments $scFailureArgs | Out-Null
        Invoke-NativeCommand -FilePath "sc.exe" -Arguments "failureflag $serviceName 1" -IgnoreExitCode | Out-Null

        New-VeloxDesktopShortcut -TargetPath $installedExe -WorkingDirectory $serviceInstallDir -ShortcutPath $shortcutPath

        if (-not $NoStartNow) {
            Write-Host "Starting Windows Service '$serviceName'..." -ForegroundColor Cyan
            Start-Service -Name $serviceName
            $deadline = [DateTime]::UtcNow.AddSeconds(10)
            $running = $false
            while ([DateTime]::UtcNow -lt $deadline) {
                $svcState = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
                if ($svcState -and $svcState.Status -eq [System.ServiceProcess.ServiceControllerStatus]::Running) {
                    $running = $true
                    break
                }
                Start-Sleep -Milliseconds 300
            }

            if ($running) {
                Write-Host "Windows Service '$serviceName' is RUNNING as NT AUTHORITY\SYSTEM." -ForegroundColor Green
                Write-Host "Binary: $installedExe | Config: $sharedConfigDir | SendSAS (Ctrl+Alt+Del): Enabled" -ForegroundColor Gray
                # Give --system-host a brief moment to signal VeloxSystemHostAlive and publish live_status.json.
                Start-Sleep -Milliseconds 1200
            } else {
                Write-Warning "Service '$serviceName' did not report Running within 10s. Check Event Viewer / sc query $serviceName."
            }

            if ($isGuiBin) {
                Write-Host "Opening Velox Companion Dashboard..." -ForegroundColor Cyan
                Start-Process -FilePath $installedExe -WorkingDirectory $serviceInstallDir
            }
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
