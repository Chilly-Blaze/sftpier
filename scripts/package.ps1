#requires -Version 7.0
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:TEMP = Join-Path $root '.work/tmp'
$env:TMP = $env:TEMP
[void][IO.Directory]::CreateDirectory($env:TEMP)

$cargo = Join-Path $PSScriptRoot 'cargo.ps1'
$target = 'x86_64-pc-windows-msvc'

# ssh2 0.9.7 unwraps non-UTF-8 paths on Windows. Before using panic=abort,
# handle invalid bytes in a package-local copy. An empty path is
# rejected by browse and counted as a skipped entry by entries_checked.
$metadata = & pwsh -NoProfile -File $cargo metadata --format-version 1 --filter-platform $target --locked
if ($LASTEXITCODE) { throw 'Cargo metadata failed.' }
$ssh = ($metadata | ConvertFrom-Json).packages | Where-Object name -eq 'ssh2'
if ($ssh.version -ne '0.9.7') { throw 'Review Windows path decoding before packaging this ssh2 version.' }
$source = Split-Path $ssh.manifest_path -Parent
$override = ".work/package/ssh2-$($ssh.version)"
$local = Join-Path $root $override
$util = 'src/util.rs'
$original = [IO.File]::ReadAllText((Join-Path $source $util))
$patched = $original.Replace('str::from_utf8(bytes).unwrap()', 'str::from_utf8(bytes).unwrap_or_default()')
if ($patched -eq $original) { throw 'Unexpected ssh2 Windows path conversion.' }
# Publish only a complete copy so repeated or concurrent builds can reuse it.
if (!(Test-Path -LiteralPath $local)) {
    $stage = Join-Path $env:TEMP "ssh2-$PID"
    [void][IO.Directory]::CreateDirectory($stage)
    [void][IO.Directory]::CreateDirectory((Split-Path $local -Parent))
    Copy-Item -LiteralPath $ssh.manifest_path,(Join-Path $source 'src') -Destination $stage -Recurse -Force
    [IO.File]::WriteAllText((Join-Path $stage $util), $patched)
    try {
        [IO.Directory]::Move($stage, $local)
    } catch [IO.IOException] {
        if (!(Test-Path -LiteralPath $local)) { throw }
    }
}
if ([IO.File]::ReadAllText((Join-Path $local $util)) -cne $patched) {
    throw "Stale ssh2 package override. Remove $local and rebuild."
}

# SftPier never enables SSH transport compression. Leave its unused zlib
# implementation out of the link. Remote tar transfers are independent.
$previous = $env:CFLAGS_x86_64_pc_windows_msvc
try {
    $env:CFLAGS_x86_64_pc_windows_msvc = "$previous /O1 /Os /Gy /GF /ULIBSSH2_HAVE_ZLIB"
    & pwsh -NoProfile -File $cargo build --release --locked --config "paths=['$override']" --config "profile.release.panic='abort'"
    if ($LASTEXITCODE) { throw 'Release build failed.' }
} finally {
    $env:CFLAGS_x86_64_pc_windows_msvc = $previous
}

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
& "$PSScriptRoot/check-binary.ps1" -Binary $native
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
    [IO.File]::Move($pending, $output, $true)
    Write-Output "$output ($size bytes)"
} finally {
    Remove-Item -LiteralPath $pending, $zip -Force -ErrorAction SilentlyContinue
}
