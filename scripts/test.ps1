#requires -Version 7.0
# Run the full offline regression suite against disposable loopback servers.
param(
    [string]$CargoScript = "$PSScriptRoot/cargo.ps1",
    [string]$Python = "$PSScriptRoot/../.work/python/Scripts/python.exe"
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:TEMP = Join-Path $root '.work/tmp'
$env:TMP = $env:TEMP
$env:PYTHONUTF8 = '1'
[void][IO.Directory]::CreateDirectory($env:TEMP)
$CargoScript = (Resolve-Path -LiteralPath $CargoScript).Path
$Python = (Resolve-Path -LiteralPath $Python).Path

. "$PSScriptRoot/verify/fixture.ps1"

$special = @(
    @{ Filter = 'packed_upload_resumes'; Options = '--tar ok --tar-pause 14' }
    @{ Filter = 'stalled_archive'; Options = '--tar ok --tar-pause 20'; Idle = '800' }
    @{ Filter = 'cancelling_sftp_cleanup'; Options = '--no-cleanup --remove-delay 0.03' }
)
$exclude = foreach ($case in $special) { '--skip'; $case.Filter }

function Invoke-FixtureTests {
    param([string]$Options, [string]$Filter, [string]$Idle, [string]$Tar)
    Invoke-LoopbackFixture -Python $Python -Options $Options -Run {
        $env:SFTPIER_FIXTURE_TAR = $Tar
        $env:SFTPIER_TEST_IDLE_MS = $Idle
        $selection = if ($Filter) {
            @($Filter, '--', '--ignored')
        } elseif ($Tar) {
            @('transfer::', '--', '--ignored') + $exclude
        } else {
            @('--', '--include-ignored') + $exclude
        }
        Write-Output "Loopback fixture $Options"
        & pwsh -NoProfile -File $CargoScript test --locked --offline @selection --test-threads=1
        if ($LASTEXITCODE) { throw "Tests failed ($Options), fixture retained in $folder" }
    }
}

Push-Location $root
try {
    & $Python -B "$PSScriptRoot/test_size_report.py"
    if ($LASTEXITCODE) { throw 'Size report tests failed.' }
    Invoke-FixtureTests -Options '--terminal --monitor --jump'
    foreach ($case in $special) { Invoke-FixtureTests @case }
    foreach ($mode in 'ok', 'fail') { Invoke-FixtureTests -Options "--tar $mode" -Tar $mode }
} finally {
    Pop-Location
}
