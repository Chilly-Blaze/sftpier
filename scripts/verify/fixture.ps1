# Shared by regression and screenshot runs. A managed fixture exits on a
# private stop file, without relying on the Windows Python launcher PID.
function Invoke-LoopbackFixture {
    param(
        [Parameter(Mandatory)][string]$Python,
        [string]$Options,
        [Parameter(Mandatory)][scriptblock]$Run
    )
    $root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
    $oldPort = $env:SFTPIER_FIXTURE_PORT
    $oldKey = $env:SFTPIER_FIXTURE_KEY
    $base = ".work/fixture-$([Guid]::NewGuid().ToString('N'))"
    $folder = Join-Path $root $base
    $process = Start-Process -FilePath $Python -WindowStyle Hidden -PassThru -WorkingDirectory $root -ArgumentList "-B scripts/sftp-fixture.py $base --managed $Options"
    try {
        $port = ''
        for ($i = 0; $i -lt 300 -and !$port; $i++) {
            if ($process.HasExited) { throw "Fixture exited early ($Options)" }
            Start-Sleep -Milliseconds 100
            if (Test-Path -LiteralPath "$folder/port") { $port = Get-Content -LiteralPath "$folder/port" }
        }
        if (!$port) { throw "Fixture did not start ($Options)" }
        $env:SFTPIER_FIXTURE_PORT = $port
        $env:SFTPIER_FIXTURE_KEY = Join-Path $root "$base/fixture.pem"
        & $Run
    } finally {
        $env:SFTPIER_FIXTURE_PORT = $oldPort
        $env:SFTPIER_FIXTURE_KEY = $oldKey
        try {
            if (!$process.HasExited) {
                [void][IO.Directory]::CreateDirectory($folder)
                [IO.File]::WriteAllText((Join-Path $folder 'stop'), '')
                if (!$process.WaitForExit(15000)) { throw "Fixture did not shut down in $folder" }
            }
            if ($process.ExitCode) { throw "Loopback fixture failed ($Options)" }
        } finally {
            $process.Dispose()
        }
    }
    # Remove only this run's generated server, including its disposable keys.
    $path = (Resolve-Path -LiteralPath $folder).Path
    if ([IO.Path]::GetDirectoryName($path) -ne (Join-Path $root '.work') -or
        [IO.Path]::GetFileName($path) -notmatch '^fixture-[a-f0-9]{32}$') {
        throw "Unexpected fixture path $path"
    }
    Remove-Item -LiteralPath $path -Recurse -Force
}
