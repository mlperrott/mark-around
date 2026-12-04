# Adds a folder to, or removes it from, the user's own PATH
# (HKCU\Environment\Path), for the installer's command-line tool:
#   path.ps1 add <folder>
#   path.ps1 remove <folder>
# The installer runs it, then tells running programs the environment
# changed (WM_SETTINGCHANGE). It reads and writes the value whole, through
# .NET, so a long PATH is never cut short (NSIS strings stop at 1024
# characters), and keeps %VARIABLES% unexpanded, writing REG_EXPAND_SZ as
# Windows does. Compatible with Windows PowerShell 5.1.
param(
  [Parameter(Mandatory = $true)][ValidateSet('add', 'remove')][string]$Action,
  [Parameter(Mandatory = $true)][string]$Folder
)
$ErrorActionPreference = 'Stop'

$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
try {
  $old = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
  $want = $Folder.TrimEnd('\')
  # Every other entry stays, in order and as written; empty ones go.
  $kept = @($old -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ine $want) })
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
