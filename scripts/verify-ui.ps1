#requires -Version 7.0
# Drive a previously built verify-ui executable against disposable servers.
param(
    [string]$Stage = 'check',
    [string]$Binary = 'target/debug/sftpier.exe',
    [string]$Python = "$PSScriptRoot/../.work/python/Scripts/python.exe",
    [string[]]$Views
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:TEMP = Join-Path $root '.work/tmp'
$env:TMP = $env:TEMP
$env:PYTHONUTF8 = '1'
[void][IO.Directory]::CreateDirectory($env:TEMP)
$Python = (Resolve-Path -LiteralPath $Python).Path
. "$PSScriptRoot/verify/fixture.ps1"
$capture = Join-Path $PSScriptRoot 'capture.ps1'
$all = (Get-Command $capture).Parameters['View'].Attributes |
    Where-Object { $_ -is [Management.Automation.ValidateSetAttribute] } |
    Select-Object -ExpandProperty ValidValues
if (!$Views) { $Views = $all }
foreach ($view in $Views) {
    if ($view -notin $all) { throw "Unknown capture view $view" }
}

function Invoke-Scenes([string[]]$Scenes, [string]$Options) {
    if (!$Scenes) { return }
    Invoke-LoopbackFixture -Python $Python -Options $Options -Run {
        foreach ($scene in $Scenes) {
            Write-Output "Checking $scene"
            & pwsh -NoProfile -File $capture -Stage $Stage -View $scene -Binary $Binary `
                -FixturePort $env:SFTPIER_FIXTURE_PORT -IsolatedEditor -VerifyEdit | Out-Null
            if ($LASTEXITCODE) { throw "Capture failed for $scene" }
        }
    }
}

# Force the directory to become ready after the initial animation. The
# create-file command must wait for SFTP even if monitoring is unavailable.
$slow = 'remote-new', 'monitor-unavailable'
$long = 'folder'
Invoke-Scenes ($Views | Where-Object { $_ -in $slow }) '--login-delay 1.2'
Invoke-Scenes ($Views | Where-Object { $_ -eq $long }) '--long-list --monitor'
Invoke-Scenes ($Views | Where-Object { $_ -notin $slow -and $_ -ne $long }) '--terminal --monitor --jump'
