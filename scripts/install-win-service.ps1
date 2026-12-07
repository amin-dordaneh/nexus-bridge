#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Installs NexusBridgeService (Session 0, NT AUTHORITY\SYSTEM) and enables SoftwareSASGeneration.
#>
param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release"
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$BinSrc = Join-Path $RepoRoot "target\$Profile"
if (-not (Test-Path (Join-Path $BinSrc "nexus-win-service.exe"))) {
    $Fallback = if ($Profile -eq "release") { "debug" } else { "release" }
    $AltSrc = Join-Path $RepoRoot "target\$Fallback"
    if (Test-Path (Join-Path $AltSrc "nexus-win-service.exe")) {
        $BinSrc = $AltSrc
    } else {
        throw "nexus-win-service.exe not found in target\release or target\debug. Run 'cargo build --release -p nexus-win-service -p nexus-win-worker' first."
    }
}

$InstallDir = "C:\Program Files\NexusBridge"
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

$ServiceName = "NexusBridgeService"
$Existing = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
if ($Existing) {
    Write-Host "Stopping existing $ServiceName..."
    Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2
    sc.exe delete $ServiceName | Out-Null
    Start-Sleep -Seconds 1
}

Copy-Item (Join-Path $BinSrc "nexus-win-service.exe") (Join-Path $InstallDir "nexus-win-service.exe") -Force
Copy-Item (Join-Path $BinSrc "nexus-win-worker.exe")  (Join-Path $InstallDir "nexus-win-worker.exe")  -Force

# Enable SoftwareSASGeneration so SendSAS(FALSE) can inject Ctrl+Alt+Del
$PolPath = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System"
if (-not (Test-Path $PolPath)) { New-Item -Path $PolPath -Force | Out-Null }
Set-ItemProperty -Path $PolPath -Name "SoftwareSASGeneration" -Type DWord -Value 1
Write-Host "Set SoftwareSASGeneration = 1 at $PolPath"

$ExePath = Join-Path $InstallDir "nexus-win-service.exe"
sc.exe create $ServiceName binPath= "`"$ExePath`"" start= auto obj= "LocalSystem" DisplayName= "NexusBridge Remote Service" | Out-Null
sc.exe description $ServiceName "NexusBridge zero-LAN remote control service (pre-login, Winlogon, UAC, SAS)" | Out-Null
sc.exe failure $ServiceName reset= 86400 actions= restart/3000/restart/3000/restart/5000 | Out-Null

Start-Service -Name $ServiceName
Write-Host "$ServiceName installed and started."

$PairingFile = Join-Path $env:ProgramData "NexusBridge\pairing_info.json"
Start-Sleep -Seconds 2
if (Test-Path $PairingFile) {
    Write-Host "`n--- Pairing Info ($PairingFile) ---"
    Get-Content $PairingFile
}
