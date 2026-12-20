<#
.SYNOPSIS
Plan-by-default publisher for Suzu (GitHub Releases, crates.io, npm).

.EXAMPLE
.\scripts\publish.ps1 prepare-npm
.\scripts\publish.ps1 crate                       # Dry-run crates.io package + verify
.\scripts\publish.ps1 crate --execute             # Publish to crates.io
.\scripts\publish.ps1 github                      # Print GitHub Release plan
.\scripts\publish.ps1 github --execute            # Create GitHub draft release
.\scripts\publish.ps1 npm                         # Print npm publish plan
.\scripts\publish.ps1 npm --execute --otp 123456  # Publish to npm
#>
[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$PassThruArgs
)

$ErrorActionPreference = 'Stop'
$RepoRoot = Split-Path -Parent $PSScriptRoot

$py = $null
foreach ($candidate in @(
    (Get-Command python3 -ErrorAction SilentlyContinue | ForEach-Object Source),
    (Get-Command python -ErrorAction SilentlyContinue | ForEach-Object Source)
)) {
    if ($candidate) {
        try {
            & $candidate -c "import sys; assert sys.version_info >= (3, 10)" 2>$null
            if ($LASTEXITCODE -eq 0) { $py = $candidate; break }
        } catch {}
    }
}
if (-not $py) {
    throw "Python 3.10+ not found on PATH."
}

& $py "$RepoRoot\tools\publish.py" @PassThruArgs
exit $LASTEXITCODE
