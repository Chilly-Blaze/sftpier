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

$special = @(
    @{ Filter = 'packed_upload_resumes'; Options = '--tar ok --tar-pause 14' }
    @{ Filter = 'stalled_archive'; Options = '--tar ok --tar-pause 20'; Idle = '800' }
    @{ Filter = 'cancelling_sftp_cleanup'; Options = '--no-cleanup --remove-delay 0.03' }
)
$exclude = foreach ($case in $special) { '--skip'; $case.Filter }

function Invoke-FixtureTests {
    param([string]$Options, [string]$Filter, [string]$Idle, [string]$Tar)
    $base = ".work/fixture-$([Guid]::NewGuid().ToString('N'))"
    $process = Start-Process -FilePath $Python -WindowStyle Hidden -PassThru -WorkingDirectory $root -ArgumentList "-B scripts/sftp-fixture.py $base $Options"
    try {
        $port = ''
        for ($i = 0; $i -lt 300 -and !$port; $i++) {
            if ($process.HasExited) { throw "Fixture exited early ($Options)" }
            Start-Sleep -Milliseconds 100
            if (Test-Path -LiteralPath "$base/port") { $port = Get-Content -LiteralPath "$base/port" }
        }
        if (!$port) { throw "Fixture did not start ($Options)" }
        $env:SFTPIER_FIXTURE_PORT = $port
        $env:SFTPIER_FIXTURE_KEY = Join-Path $root "$base/fixture.pem"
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
        if ($LASTEXITCODE) { throw "Tests failed ($Options), fixture retained in $base" }
    } finally {
        if (!$process.HasExited) { $process.Kill($true); $process.WaitForExit() }
        $process.Dispose()
    }
    # Remove only this run's generated server, including its disposable keys.
    $path = (Resolve-Path -LiteralPath $base).Path
    if ([IO.Path]::GetDirectoryName($path) -ne (Join-Path $root '.work') -or
        [IO.Path]::GetFileName($path) -notmatch '^fixture-[a-f0-9]{32}$') {
        throw "Unexpected fixture path $path"
    }
    Remove-Item -LiteralPath $path -Recurse -Force
}

Push-Location $root
try {
    Invoke-FixtureTests -Options '--terminal --monitor --jump'
    foreach ($case in $special) { Invoke-FixtureTests @case }
    foreach ($mode in 'ok', 'fail') { Invoke-FixtureTests -Options "--tar $mode" -Tar $mode }
} finally {
    Pop-Location
}
