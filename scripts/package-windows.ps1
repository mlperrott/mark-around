# Builds the MarkAround installer for Windows into dist\ (see
# packaging/README.md):
#   pwsh scripts/package-windows.ps1
# Needs the Rust MSVC toolchain, the Windows SDK (rc.exe, signtool.exe) and
# NSIS 3.08 or later (makensis).
#
# Every file is Authenticode-signed (SHA-256): markaround-app.exe, the
# command-line tool markaround.exe, the uninstaller and the installer. The certificate comes from:
#   WINDOWS_CERT_PFX, WINDOWS_CERT_PASSWORD
#       A base64 .pfx code-signing certificate and its password: a real
#       signature, timestamped by WINDOWS_TIMESTAMP_URL (default DigiCert's).
#   none
#       A throwaway self-signed certificate made for this run: a DEV
#       SIGNATURE. Windows shows an unknown publisher, as if unsigned.
# The release workflow maps its secrets onto these variables.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Say($message) { Write-Host "package-windows: $message" }
# A weaker signature than a release needs: an annotation in GitHub Actions.
function Warn($message) {
  if ($env:GITHUB_ACTIONS) { Write-Host "::warning::package-windows: $message" } else { Say $message }
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $root

$match = Select-String -Path Cargo.toml -Pattern '^version = "(.+)"$' | Select-Object -First 1
if (-not $match) { throw 'package-windows: no version in Cargo.toml' }
$version = $match.Matches[0].Groups[1].Value
# Windows version resources take four numbers: 1.2.3-beta.1 becomes 1.2.3.0.
$version4 = (($version -split '[-+]')[0]) + '.0'

# Through the pipeline: under StrictMode, reading .Source off a missing
# command's $null throws before the fallback runs. NSIS's installer (and
# choco's package) puts makensis in Program Files (x86)\NSIS, not on PATH.
$makensis = Get-Command makensis.exe -ErrorAction SilentlyContinue |
  Select-Object -First 1 -ExpandProperty Source
if (-not $makensis -and (Test-Path "${env:ProgramFiles(x86)}\NSIS\makensis.exe")) {
  $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
}
if (-not $makensis) { throw 'package-windows: makensis not found: install NSIS (winget install NSIS.NSIS)' }

# 1. Build. build.rs embeds the icon and version information.
# aws-lc (TLS for remote images) from its bundled source, never a system
# AWS-LC the build host happens to have.
$env:AWS_LC_SYS_USE_SYSTEM = '0'
cargo build --locked --profile dist -p markaround-app -p markaround-cli
if ($LASTEXITCODE -ne 0) { throw 'package-windows: cargo build failed' }
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$exe = Join-Path $targetDir 'dist\markaround-app.exe'
if (-not (Test-Path $exe)) { throw "package-windows: cargo wrote no $exe" }
# The command-line tool for Agents (PRD 4.9), installed beside the app.
$cli = Join-Path $targetDir 'dist\markaround.exe'
if (-not (Test-Path $cli)) { throw "package-windows: cargo wrote no $cli" }
Say "command-line tool: $((Get-Item $cli).Length) bytes"

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("markaround-sign-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
# Sign copies: signing target\dist in place would leave the signature (a
# throwaway one, without WINDOWS_CERT_PFX) on the files that
# scripts/package-msix.ps1 packs, which the Store signs itself.
$exe = (Copy-Item $exe -Destination $tmp -PassThru).FullName
$cli = (Copy-Item $cli -Destination $tmp -PassThru).FullName
$realCert = [bool]$env:WINDOWS_CERT_PFX
# No comma: in an X.500 name it separates attributes.
$devSubject = 'CN=MarkAround Development (untrusted self-signed)'
$devThumbprint = $null
try {
  # 2. The signing certificate, handed to packaging\windows\sign.ps1.
  $pfx = Join-Path $tmp 'signing.pfx'
  if ($realCert) {
    if (-not $env:WINDOWS_CERT_PASSWORD) { throw 'package-windows: WINDOWS_CERT_PFX is set but WINDOWS_CERT_PASSWORD is not' }
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_CERT_PFX))
    $env:MARKAROUND_SIGN_PASSWORD = $env:WINDOWS_CERT_PASSWORD
    $env:MARKAROUND_SIGN_TIMESTAMP = if ($env:WINDOWS_TIMESTAMP_URL) { $env:WINDOWS_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }
    Say 'signing with the certificate in WINDOWS_CERT_PFX'
  } else {
    Warn 'no WINDOWS_CERT_PFX: DEV SIGNATURE with a throwaway self-signed certificate (Windows shows an unknown publisher)'
    $cert = New-SelfSignedCertificate -Type CodeSigningCert `
      -Subject $devSubject `
      -CertStoreLocation 'Cert:\CurrentUser\My' -KeyAlgorithm RSA -KeyLength 3072 `
      -HashAlgorithm SHA256 -NotAfter (Get-Date).AddDays(7)
    $devThumbprint = $cert.Thumbprint
    $password = [guid]::NewGuid().ToString()
    try {
      Export-PfxCertificate -Cert $cert -FilePath $pfx `
        -Password (ConvertTo-SecureString $password -AsPlainText -Force) | Out-Null
    } finally {
      # Only the .pfx in $tmp outlives this step, until the cleanup below.
      Remove-Item -Path "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey
    }
    $env:MARKAROUND_SIGN_PASSWORD = $password
    $env:MARKAROUND_SIGN_TIMESTAMP = ''
  }
  $env:MARKAROUND_SIGN_PFX = $pfx
  $signScript = Join-Path $root 'packaging\windows\sign.ps1'

  # 3. Sign the app, then build the installer; makensis signs the
  #    uninstaller and the installer through sign.ps1.
  & $signScript $exe $cli
  New-Item -ItemType Directory -Force -Path (Join-Path $root 'dist') | Out-Null
  $installer = Join-Path $root "dist\MarkAround-$version-windows-x64-installer.exe"
  & $makensis /V3 /WX "/DVERSION=$version" "/DVERSION4=$version4" "/DROOT=$root" `
    "/DSOURCE_EXE=$exe" "/DSOURCE_CLI=$cli" "/DOUTFILE=$installer" "/DSIGN_SCRIPT=$signScript" `
    (Join-Path $root 'packaging\windows\markaround.nsi')
  if ($LASTEXITCODE -ne 0) { throw 'package-windows: makensis failed' }

  # 4. Check the signatures. A real certificate must verify as Valid. A dev
  #    signature chains to an untrusted root, which PowerShell reports as
  #    UnknownError (CERT_E_UNTRUSTEDROOT; NotTrusted is explicit distrust):
  #    accept only those, by the dev certificate, so a bad hash
  #    (HashMismatch) or a missing signature (NotSigned) still fails.
  $allowed = if ($realCert) { @('Valid') } else { @('Valid', 'UnknownError', 'NotTrusted') }
  foreach ($file in @($exe, $cli, $installer)) {
    $signature = Get-AuthenticodeSignature -FilePath $file
    if (-not $signature.SignerCertificate) { throw "package-windows: $file is not signed" }
    $status = $signature.Status.ToString()
    Say "$(Split-Path $file -Leaf): signed by $($signature.SignerCertificate.Subject), status $status ($($signature.StatusMessage))"
    if ($allowed -notcontains $status) { throw "package-windows: the signature on $file is not valid: $status" }
    if (-not $realCert -and $signature.SignerCertificate.Thumbprint -ne $devThumbprint) {
      throw "package-windows: $file is signed by $($signature.SignerCertificate.Subject), not the dev certificate"
    }
  }
  Say "wrote $installer"
} finally {
  Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
  Remove-Item Env:\MARKAROUND_SIGN_PFX, Env:\MARKAROUND_SIGN_PASSWORD, Env:\MARKAROUND_SIGN_TIMESTAMP -ErrorAction SilentlyContinue
}
