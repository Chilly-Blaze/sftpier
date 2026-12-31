#requires -Version 7.0
# Inspect the uncompressed executable before packaging or driving its UI.
param(
    [Parameter(Mandatory)][string]$Binary,
    [switch]$Verification
)
$ErrorActionPreference = 'Stop'
$bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Binary).Path)
# Latin-1 is a one-to-one byte mapping, including unaligned wide strings.
$image = [Text.Encoding]::Latin1.GetString($bytes)
$markers = '--verify-ui', '--verify-server', 'loopback-fixture'
if ($Verification) {
    foreach ($marker in $markers) {
        if (!$image.Contains($marker)) {
            throw 'Capture requires an uncompressed build with --features verify-ui.'
        }
    }
    return
}

$root = Split-Path $PSScriptRoot -Parent
$forbidden = $markers + @(
    'SftPier-verify-edit', 'edit-isolated', 'SFTPIER_TEST_IDLE_MS', 'SFTPIER_LOCK_TEST_CHILD',
    'SFTPIER_PIPE_TEST_CHILD', 'SftPier.Test.', 'private-test-sentinel', 'SFTPIER_FIXTURE_', $root, $root.Replace('\', '/')
)
foreach ($marker in $forbidden) {
    foreach ($encoding in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode) {
        $needle = [Text.Encoding]::Latin1.GetString($encoding.GetBytes($marker))
        if ($image.Contains($needle, [StringComparison]::OrdinalIgnoreCase)) {
            throw "Release executable contains a verification marker or build path ($marker)."
        }
    }
}
