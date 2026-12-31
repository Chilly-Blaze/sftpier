# Use the installed toolchain while confining all project writes to this checkout.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$env:CARGO_HOME = Join-Path $root '.cargo-home'
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
$env:TEMP = Join-Path $root '.work\tmp'
$env:TMP = $env:TEMP
[void][IO.Directory]::CreateDirectory($env:TEMP)

if (!$env:RC -and !(Get-Command rc.exe -ErrorAction SilentlyContinue)) {
    $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $env:RC = Get-Item "$sdk\*\x64\rc.exe" -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}

# Let LINK discard unreferenced data from libssh2 and zlib in release builds.
if ($args -contains '--release') {
    # Cargo merges these flags with the target cfg in .cargo/config.toml.
    # A TOML string keeps spaces in the checkout path inside one argument.
    $flags = @(
        "--remap-path-prefix=$root=."
        "--remap-path-prefix=$env:CARGO_HOME\registry\src=deps"
    ) | ConvertTo-Json -Compress
    # Keep all --config values on the same side of Cargo's subcommand.
    $release = [array]::IndexOf($args, '--release')
    $options = [Collections.Generic.List[string]]::new([string[]]$args)
    $options.Insert($release, "--config=target.x86_64-pc-windows-msvc.rustflags=$flags")
    $args = $options.ToArray()
    $env:CFLAGS_x86_64_pc_windows_msvc = "/Gw /Zc:inline $env:CFLAGS_x86_64_pc_windows_msvc".Trim()
}

$rustup = Get-Command rustup.exe -ErrorAction SilentlyContinue
if ($rustup) {
    $rustupExe = $rustup.Source
} else {
    $rustupExe = Join-Path ([Environment]::GetFolderPath('UserProfile')) '.cargo\bin\rustup.exe'
}
if (Test-Path -LiteralPath $rustupExe) {
    $cargo = & $rustupExe which --toolchain stable-x86_64-pc-windows-msvc cargo
    if ($LASTEXITCODE -ne 0) { throw 'An installed stable x64 MSVC Rust toolchain is required.' }
} else {
    $cargo = (Get-Command cargo.exe).Source
}
$env:PATH = "$(Split-Path $cargo);$env:PATH"
Push-Location $root
try {
    & $cargo @args
    $result = $LASTEXITCODE
} finally {
    Pop-Location
}
exit $result
