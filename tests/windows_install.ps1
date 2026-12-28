# Load only function definitions. Registry, the scheduler, the network and devices stay untouched.
$ErrorActionPreference = 'Stop'
$scriptFile = Resolve-Path "$PSScriptRoot/../packaging/windows/install.ps1"
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($scriptFile, [ref]$null, [ref]$errors)
if ($errors) { throw $errors[0] }
foreach ($fn in $ast.FindAll({param($node) $node -is [System.Management.Automation.Language.FunctionDefinitionAst]}, $false)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}
function Expect-Failure($Action,$Pattern) {
    try { & $Action } catch { if ("$_" -match $Pattern) { return }; throw }
    throw "Expected failure matching $Pattern"
}
function Get-ScheduledTask { $script:taskFixture }
function Get-Process { $script:processFixture }
function Start-ScheduledTask {}
function Start-Sleep {}
function Invoke-RestMethod { $script:response }
function Get-CimInstance { @{CommandLine=('"'+$DestExe+'" serve')} }
function Send-SuzuInterrupt { $script:signal = $args[0] }
$TaskName = 'SuzuServe'
$InstallDir = Join-Path ([IO.Path]::GetTempPath()) ("suzu-ps-test-"+[guid]::NewGuid())
[void][IO.Directory]::CreateDirectory($InstallDir)
$DestExe = Join-Path $InstallDir 'suzu.exe'
try {
    [IO.File]::WriteAllText($DestExe,'fixture')
    Assert-OwnedFile $DestExe (Get-FileHash $DestExe).Hash $null
    Expect-Failure { Assert-OwnedFile $DestExe 'wrong' $null } 'Unrecognized executable'
    $taskFixture = @{Actions=@(@{Execute='other'; Arguments='serve'}); State='Running'}
    Expect-Failure { Get-OwnedTask } 'Unrecognized'
    $taskFixture.Actions[0].Execute = $DestExe
    $processFixture = @(@{Path='other'})
    Stop-OwnedServer (Get-OwnedTask)
    if ($signal) { throw 'Unrelated process signalled' }
    $process = [pscustomobject]@{Path=$DestExe;Id=42;HasExited=$false}
    $process | Add-Member ScriptMethod WaitForExit { param($ms) if ($ms -ne 300000) { throw 'wrong timeout' }; return $false }
    $processFixture += $process
    Expect-Failure { Stop-OwnedServer $null } 'Ctrl\+C'
    Expect-Failure { Stop-OwnedServer (Get-OwnedTask) } 'draining'
    if ($signal -ne 42) { throw 'Wrong process' }
    $response = @{started_at_unix_ms=1; version='1.2.3'; last_sample_age_ms=5}
    Expect-Failure { Start-VerifiedTask 'suzu 1.2.3' } 'readiness'
    $response.started_at_unix_ms = [long]::MaxValue
    Expect-Failure { Start-VerifiedTask 'suzu 1.2.4' } 'readiness'
    Start-VerifiedTask 'suzu 1.2.3'
    # Rehearse atomic replacement and a failed managed start on temporary files.
    function Read-SuzuVersion { return 'suzu 1.2.3' }
    $taskFixture.State = 'Ready'
    $processFixture = @()
    $src = Join-Path $InstallDir 'fixture'
    [IO.File]::WriteAllText($src,'candidate')
    try {
        Expect-Failure { Set-InstalledBinary $src $taskFixture $true } 'readiness'
        if ([IO.File]::ReadAllText($DestExe) -ne 'fixture') { throw 'Previous executable not restored' }
        Set-InstalledBinary $src $taskFixture $false
        if ([IO.File]::ReadAllText($DestExe) -ne 'candidate') { throw 'Replacement failed' }
    } finally { Remove-Item -LiteralPath $src }
    if ((Get-Content $scriptFile -Raw) -match 'Stop-Process|Stop-ScheduledTask|Remove-Item.*-Recurse.*\$InstallDir') {
        throw 'Unsafe removal'
    }
    Write-Output 'Windows ownership, isolated stop, timeout, readiness and rollback tests passed'
} finally {
    Remove-Item -LiteralPath $DestExe -Force
    [IO.Directory]::Delete($InstallDir)
}
