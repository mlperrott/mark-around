# Adds a folder to, or removes it from, the user's own PATH
# (HKCU\Environment\Path), for the installer's command-line tool:
#   path.ps1 add|remove
# with the folder in the MARKAROUND_PATH_FOLDER environment variable: on a
# command line, a folder ending in a backslash (C:\) would escape the
# closing quote.
# The installer runs it, then tells running programs the environment
# changed (WM_SETTINGCHANGE). It reads and writes the value whole, through
# .NET, so a long PATH is never cut short (NSIS strings stop at 1024
# characters), and keeps %VARIABLES% unexpanded, writing REG_EXPAND_SZ as
# Windows does. Compatible with Windows PowerShell 5.1.
param(
  [Parameter(Mandatory = $true)][ValidateSet('add', 'remove')][string]$Action
)
$ErrorActionPreference = 'Stop'
$Folder = $env:MARKAROUND_PATH_FOLDER
if (-not $Folder) { throw 'path.ps1: MARKAROUND_PATH_FOLDER is not set' }

# A folder as PATH names it, for comparing only (other entries are kept as
# written): no spaces or quotes around it, and no trailing backslash except
# a drive root's (C:\ is not C:, the current folder on drive C).
function Normalize([string]$p) {
  $p = $p.Trim().Trim('"')
  if ($p -match '^[A-Za-z]:\\$') { return $p }
  return $p.TrimEnd('\')
}

$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
try {
  $old = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
  $want = Normalize $Folder
  # Every other entry stays, in order and as written; empty ones go.
  $kept = @($old -split ';' | Where-Object { $_.Trim() -and ((Normalize $_) -ine $want) })
  $entries = if ($Action -eq 'add') { $kept + $want } else { $kept }
  $new = $entries -join ';'
  if ($new -ceq $old) { exit 0 }
  if ($new) {
    $key.SetValue('Path', $new, [Microsoft.Win32.RegistryValueKind]::ExpandString)
  } else {
    $key.DeleteValue('Path', $false)
  }
} finally {
  $key.Close()
}
exit 0
