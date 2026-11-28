# Launches the app in the webOS TV 25 simulator, using the portable tools in
# ..\kits (see README "Toolchain"). Works from any clone location.
$ErrorActionPreference = 'Stop'
$Kits = Join-Path (Split-Path -Parent $PSScriptRoot) 'kits'
$CliNode = Get-ChildItem $Kits -Directory -Filter 'node-v2*-win-x64' -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if ($CliNode) { $env:PATH = "$($CliNode.FullName);$env:PATH" }
$Simulator = Get-ChildItem $Kits -Directory -Filter 'webOS_TV_25_Simulator_*' -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if (-not $Simulator) { throw "webOS TV 25 simulator not found in $Kits" }
ares-launch -s 25 -sp $Simulator.FullName (Join-Path $PSScriptRoot 'app')
