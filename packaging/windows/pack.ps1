<#
 Build the Velopack Windows installer.
   pwsh packaging/windows/pack.ps1 -Version 0.1.0 -OutDir dist
 Needs: cargo, vpk (dotnet tool install vpk --version 1.3.39-g8d2844f [--tool-path DIR, then put DIR on PATH]; keep equal to the velopack crate).
 -ExePath skips cargo (use a prebuilt net-watch.exe).
#>
param(
  [Parameter(Mandatory)][string]$Version,
  [Parameter(Mandatory)][string]$OutDir,
  [string]$ExePath = ''
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$ico = Join-Path $PSScriptRoot 'net-watch.ico'
if (-not (Test-Path $OutDir)) { New-Item -ItemType Directory -Path $OutDir | Out-Null }
$OutDir = (Resolve-Path $OutDir).Path
if (-not $ExePath) {
  Push-Location (Join-Path $root 'rust')
  try {
    cargo build --release -p nw-app
    if ($LASTEXITCODE) { throw "cargo build failed ($LASTEXITCODE)" }
    $td = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
  } finally { Pop-Location }
  $ExePath = Join-Path $td 'release\net-watch.exe'
}
if (-not (Test-Path $ExePath)) { throw "missing $ExePath" }
$stage = Join-Path $OutDir 'stage'
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item $ExePath (Join-Path $stage 'net-watch.exe')
New-Item -ItemType Directory -Path (Join-Path $stage 'assets') | Out-Null
Copy-Item (Join-Path $root 'app\assets\pets') (Join-Path $stage 'assets\pets') -Recurse
vpk pack --packId NetWatch --packVersion $Version --packDir $stage --mainExe net-watch.exe `
  --icon $ico --channel win --outputDir $OutDir
if ($LASTEXITCODE) { throw "vpk pack failed ($LASTEXITCODE)" }
# vpk names it <packId>-<channel>-Setup.exe already; copy only if it differs
$setup = Join-Path $OutDir 'NetWatch-win-Setup.exe'
if (-not (Test-Path $setup)) {
  $f = Get-ChildItem $OutDir -Filter '*Setup.exe' | Select-Object -First 1
  if (-not $f) { throw 'no Setup.exe produced' }
  Copy-Item $f.FullName $setup
}
Write-Host "OK $setup"
