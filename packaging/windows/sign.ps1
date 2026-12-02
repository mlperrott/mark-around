# Authenticode-signs the files it is given with signtool (SHA-256). Run by
# scripts/package-windows.ps1 and, through !finalize, by makensis. Reads:
#   MARKAROUND_SIGN_PFX        the .pfx certificate
#   MARKAROUND_SIGN_PASSWORD   its password
#   MARKAROUND_SIGN_TIMESTAMP  optional: an RFC 3161 timestamp server
# Compatible with Windows PowerShell 5.1, which makensis starts.
param([Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)][string[]]$Files)
$ErrorActionPreference = 'Stop'

if (-not $env:MARKAROUND_SIGN_PFX) { throw 'sign.ps1: MARKAROUND_SIGN_PFX is not set' }

# Through the pipeline: under StrictMode, which package-windows.ps1 passes
# on to this script, reading .Source off a missing command's $null throws.
$signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue |
  Select-Object -First 1 -ExpandProperty Source
if (-not $signtool) {
  # The newest Windows SDK's x64 signtool.
  $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $signtool) { throw 'sign.ps1: signtool.exe not found: install the Windows SDK' }

foreach ($file in $Files) {
  $arguments = @('sign', '/fd', 'SHA256', '/d', 'MarkAround', '/f', $env:MARKAROUND_SIGN_PFX)
  if ($env:MARKAROUND_SIGN_PASSWORD) { $arguments += @('/p', $env:MARKAROUND_SIGN_PASSWORD) }
  if ($env:MARKAROUND_SIGN_TIMESTAMP) { $arguments += @('/tr', $env:MARKAROUND_SIGN_TIMESTAMP, '/td', 'SHA256') }
  & $signtool @arguments $file
  if ($LASTEXITCODE -ne 0) { throw "sign.ps1: signtool failed on $file" }
}
exit 0
