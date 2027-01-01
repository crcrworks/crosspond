# Windows single-instance Named Pipe check (issue #1197, section 4).
#
# Crosspond's beta build sets application id "sh.crosspond.app" (apps/zgx/src/
# main.rs), so Windows keeps one inbound pipe per logon session at
# \\.\pipe\sh.crosspond.app.<session> (zgx-desktop native_events.rs
# CreateNamedPipeW with FILE_FLAG_FIRST_PIPE_INSTANCE). While the app runs the
# pipe exists; after it quits the pipe must be gone so the next launch starts.
#
# Usage:
#   powershell -File checks\windows-named-pipe.ps1 -Expect Present   # app running
#   powershell -File checks\windows-named-pipe.ps1 -Expect Absent    # after quit
param(
  [Parameter(Mandatory = $true)]
  [ValidateSet('Present', 'Absent')]
  [string]$Expect
)
$ErrorActionPreference = 'Stop'
$pipes = [System.IO.Directory]::GetFiles('\\.\pipe\') |
  ForEach-Object { Split-Path $_ -Leaf } |
  Where-Object { $_ -like 'sh.crosspond.app.*' }
$found = @($pipes).Count -gt 0
Write-Output ("matching pipes: " + ($(if ($found) { $pipes -join ', ' } else { '(none)' })))
if ($Expect -eq 'Present' -and -not $found) {
  Write-Error "expected \\.\pipe\sh.crosspond.app.<session> while the app runs"
  exit 1
}
if ($Expect -eq 'Absent' -and $found) {
  Write-Error "pipe still present after quit: $($pipes -join ', ')"
  exit 1
}
Write-Output "OK ($Expect)"
