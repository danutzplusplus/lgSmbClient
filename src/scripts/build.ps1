<#
.SYNOPSIS
  Builds the Rust SMB core to wasm, copies it into the JS service and
  packages app + service into an .ipk with the webOS CLI.

.PARAMETER Install
  Also install and launch on the given ares device (e.g. -Install tv).

.PARAMETER SkipWasm
  Reuse the existing service/pkg output.

.EXAMPLE
  .\scripts\build.ps1
  .\scripts\build.ps1 -Install tv
#>
param(
    [string]$Install,
    [switch]$SkipWasm
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Kits = Join-Path (Split-Path -Parent $Root) 'kits'
# Node 16 matches the JS service runtime on webOS 24/25 and is used to check
# that the wasm loads there; the webOS CLI itself needs Node >= 20.
$Node16 = Join-Path $Kits 'node-v16.20.2-win-x64/node.exe'
if (-not (Test-Path $Node16)) { $Node16 = 'node' }
$CliNode = Get-ChildItem $Kits -Directory -Filter 'node-v2*-win-x64' -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if ($CliNode) { $env:PATH = "$($CliNode.FullName);$env:PATH" }
$AppId = 'com.dpp.smbexplorer'

function Run($exe, [string[]]$argv) {
    # Native tools log progress on stderr; only the exit code means failure.
    $ErrorActionPreference = 'Continue'
    & $exe @argv
    if ($LASTEXITCODE -ne 0) { throw "$exe failed with exit code $LASTEXITCODE" }
}

Push-Location $Root
try {
    if (-not $SkipWasm) {
        Write-Host '== wasm (MVP features, std rebuilt for Node 16 on webOS 24/25)'
        # Rust's prebuilt wasm std uses reference-types / overlong call_indirect
        # encodings that Node 16 (V8 9.4) rejects, so std is rebuilt for MVP
        # plus the post-MVP features V8 9.4 supports.
        $env:RUSTFLAGS = '-C target-cpu=mvp -C target-feature=+mutable-globals,+sign-ext,+nontrapping-fptoint,+bulk-memory'
        try {
            Run cargo @('+nightly', 'build', '-Z', 'build-std=std,panic_abort', '-p', 'smb-wasm',
                '--target', 'wasm32-unknown-unknown', '--release', '--target-dir', 'target/wasm-mvp')
        } finally {
            Remove-Item Env:RUSTFLAGS
        }
        Run wasm-bindgen @('--target', 'nodejs', '--no-typescript', '--out-dir', 'service/pkg',
            'target/wasm-mvp/wasm32-unknown-unknown/release/smb_wasm.wasm')
        Run $Node16 @('-e', "require('./service/pkg/smb_wasm.js'); console.log('wasm loads on node ' + process.version)")
    }

    Write-Host '== package'
    New-Item -ItemType Directory -Force dist | Out-Null
    Run ares-package @('--no-minify', '-o', 'dist', 'app', 'service')
    $ipk = Get-ChildItem dist -Filter "$AppId*.ipk" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    Write-Host "built $($ipk.FullName)"

    if ($Install) {
        Write-Host "== install on $Install"
        Run ares-install @('--device', $Install, $ipk.FullName)
        Run ares-launch @('--device', $Install, $AppId)
    }
}
finally {
    Pop-Location
}
