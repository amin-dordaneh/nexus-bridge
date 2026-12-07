#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Cleanly stops and removes NexusBridgeService from Windows.
#>
$ErrorActionPreference = "Stop"

$ServiceName = "NexusBridgeService"
$Existing = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
if ($Existing) {
    Write-Host "Stopping $ServiceName..."
    Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2
    sc.exe delete $ServiceName | Out-Null
    Write-Host "$ServiceName removed."
} else {
    Write-Host "$ServiceName is not installed."
}

$InstallDir = "C:\Program Files\NexusBridge"
if (Test-Path $InstallDir) {
    Remove-Item -Path $InstallDir -Recurse -Force -ErrorAction SilentlyContinue
    Write-Host "Removed $InstallDir"
}
