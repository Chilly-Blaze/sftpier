#requires -Version 7.0
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:TEMP = Join-Path $root '.work/tmp'
$env:TMP = $env:TEMP
[void][IO.Directory]::CreateDirectory($env:TEMP)

& pwsh -NoProfile -File (Join-Path $PSScriptRoot 'cargo.ps1') build --release --locked
if ($LASTEXITCODE) { throw 'Release build failed.' }

$version = '5.3.1'
$name = "upx-$version-win64"
$url = "https://github.com/upx/upx/releases/download/v$version/$name.zip"
$zipHash = '9ff51d1646153b33e8c595b02a4f042fe76be6e7f0abcb752918373ac1f9af04'
$exeHash = 'ec61b675940c2dae13d1fbff06dfce064f189ec046eb80a2319812f0a13956cb'
$tools = Join-Path $root '.work/tools'
$upx = Join-Path $tools "$name/upx.exe"
$native = Join-Path $root 'target/release/sftpier.exe'
$dist = Join-Path $root 'target/dist'
$output = Join-Path $dist 'sftpier.exe'
[void][IO.Directory]::CreateDirectory($dist)
$pending = Join-Path $dist "sftpier-$PID.exe"
$zip = Join-Path $env:TEMP "$name-$PID.zip"
try {
    if (!(Test-Path -LiteralPath $upx)) {
        Invoke-WebRequest -Uri $url -OutFile $zip -TimeoutSec 120
        if ((Get-FileHash -LiteralPath $zip).Hash -ne $zipHash) { throw 'UPX archive hash mismatch.' }
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $tools, $true)
    }
    if ((Get-FileHash -LiteralPath $upx).Hash -ne $exeHash) { throw 'UPX executable hash mismatch.' }

    & $upx -q --best --lzma -o $pending $native
    if ($LASTEXITCODE) { throw 'UPX compression failed.' }
    & $upx -q -t $pending
    if ($LASTEXITCODE) { throw 'UPX integrity check failed.' }
    $size = (Get-Item -LiteralPath $pending).Length
    if ($size -ge 1000000) { throw "Packed executable exceeds the size budget ($size bytes)." }
    [IO.File]::Move($pending, $output, $true)
    Write-Output "$output ($size bytes)"
} finally {
    Remove-Item -LiteralPath $pending, $zip -Force -ErrorAction SilentlyContinue
}
