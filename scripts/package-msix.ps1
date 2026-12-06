# Builds the Microsoft Store package for Windows into dist\ (see
# packaging/README.md):
#   pwsh scripts/package-msix.ps1
# Needs the Rust MSVC toolchain and the Windows SDK (makeappx.exe).
#
# The package is NOT signed: the Store signs what you submit, with the
# publisher identity in packaging/windows/msix/AppxManifest.xml, so no
# certificate is needed. It is not installable by hand either; upload it in
# Partner Center (Product > Submission > Packages). To sideload a build, sign
# a copy with a certificate whose subject is the manifest's Publisher.
#   MSIX_VERSION  optional: the package version, four numbers with the last
#                 0 (the Store reserves it). Default: the Cargo.toml version
#                 as w.x.y.0.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Say($message) { Write-Host "package-msix: $message" }

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $root

$match = Select-String -Path Cargo.toml -Pattern '^version = "(.+)"$' | Select-Object -First 1
if (-not $match) { throw 'package-msix: no version in Cargo.toml' }
$version = $match.Matches[0].Groups[1].Value
# 1.2.3-beta.1 becomes 1.2.3.0.
$version4 = if ($env:MSIX_VERSION) { $env:MSIX_VERSION } else { (($version -split '[-+]')[0]) + '.0' }
if ($version4 -notmatch '^\d+\.\d+\.\d+\.0$') {
  throw "package-msix: the package version $version4 is not major.minor.patch.0"
}

# Through the pipeline: under StrictMode, reading .Source off a missing
# command's $null throws before the fallback runs.
$makeappx = Get-Command makeappx.exe -ErrorAction SilentlyContinue |
  Select-Object -First 1 -ExpandProperty Source
if (-not $makeappx) {
  # The newest Windows SDK's x64 makeappx.
  $makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $makeappx) { throw 'package-msix: makeappx.exe not found: install the Windows SDK' }

# 1. Build (a no-op after package-windows.ps1 with the same profile).
cargo build --profile dist -p markaround-app -p markaround-cli
if ($LASTEXITCODE -ne 0) { throw 'package-msix: cargo build failed' }
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$exe = Join-Path $targetDir 'dist\markaround-app.exe'
$cli = Join-Path $targetDir 'dist\markaround.exe'
foreach ($file in @($exe, $cli)) {
  if (-not (Test-Path $file)) { throw "package-msix: cargo wrote no $file" }
}

# 2. Lay the package out: the executables, the images and the manifest.
$source = Join-Path $root 'packaging\windows\msix'
$layout = Join-Path ([IO.Path]::GetTempPath()) ("markaround-msix-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $layout | Out-Null
try {
  Copy-Item $exe, $cli -Destination $layout
  Copy-Item (Join-Path $source 'Assets') -Destination $layout -Recurse
  $manifest = (Get-Content -Raw -Path (Join-Path $source 'AppxManifest.xml')).Replace('@VERSION@', $version4)
  if ($manifest.Contains('@VERSION@')) { throw 'package-msix: unreplaced @VERSION@' }
  # No BOM: makeappx reads UTF-8 either way, and this keeps the diff of a
  # manifest change readable.
  [IO.File]::WriteAllText((Join-Path $layout 'AppxManifest.xml'), $manifest, (New-Object Text.UTF8Encoding($false)))

  # 3. Pack. makeappx validates the manifest and that every file it names exists.
  New-Item -ItemType Directory -Force -Path (Join-Path $root 'dist') | Out-Null
  $package = Join-Path $root "dist\MarkAround-$version-windows-x64.msix"
  Remove-Item -Force -Path $package -ErrorAction SilentlyContinue
  & $makeappx pack /o /d $layout /p $package
  if ($LASTEXITCODE -ne 0) { throw 'package-msix: makeappx failed' }
  Say "package version $version4, unsigned: the Store signs it"
  Say "wrote $package"
} finally {
  Remove-Item -Recurse -Force -Path $layout -ErrorAction SilentlyContinue
}
