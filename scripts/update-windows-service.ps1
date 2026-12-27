# Replaces pi.exe of the PiServer Windows service with the staged pi.exe.new.
# See docs/specs/windows-service.md. Stopping the service ends every process of the server, so a
# one-time SYSTEM task does the work; this script only registers and starts it.
[CmdletBinding()]
param(
    [string]$ExpectedSha256,
    [string]$Install = 'C:\Users\adeia\Projects\pi-native-worker\install',
    [switch]$Help
)

$TaskName = 'PiServerUpdate'

# Runs inside the task. It must not use anything from outside its own body.
function Update-PiServer {
    param([string]$Install, [string]$ExpectedSha256, [string]$TaskName, [int]$ObserveSeconds)
    $ErrorActionPreference = 'Stop'
    $current = "$Install\bin\pi.exe"
    $staged = "$Install\bin\pi.exe.new"
    $rollback = "$Install\bin\pi.exe.rollback"
    $log = "$Install\update.log"
    function Write-Log([string]$Text) {
        Add-Content -LiteralPath $log -Encoding ASCII -Value "$((Get-Date).ToUniversalTime().ToString('o')) $Text"
    }
    function Assert-Sha256([string]$Path) {
        $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
        if ($actual -ne $ExpectedSha256) { throw "$Path has SHA-256 $actual, expected $ExpectedSha256" }
    }
    function Get-ServerPid {
        $service = Get-CimInstance Win32_Service -Filter "Name='PiServer'"
        if ($service.State -ne 'Running') { return $null }
        (Get-CimInstance Win32_Process -Filter "ParentProcessId=$($service.ProcessId) AND Name='pi.exe'").ProcessId
    }
    function Assert-ServerStays {
        Start-Sleep -Seconds $ObserveSeconds
        $first = Get-ServerPid
        Start-Sleep -Seconds $ObserveSeconds
        if (-not $first -or $first -ne (Get-ServerPid)) { throw 'the new server does not stay running' }
        Write-Log "server pid $first stays running"
    }

    $stopped = $false
    $saved = $false
    try {
        Write-Log 'update started'
        Assert-Sha256 $staged
        if (Get-Process -Name Wow -ErrorAction SilentlyContinue) { throw 'Wow.exe runs' }
        $stopped = $true
        Stop-Service PiServer
        Move-Item -Force -LiteralPath $current -Destination $rollback
        $saved = $true
        Move-Item -LiteralPath $staged -Destination $current
        Assert-Sha256 $current
        Start-Service PiServer
        Assert-ServerStays
        Write-Log 'RESULT updated'
    } catch {
        Write-Log "failed: $_"
        try {
            if ($saved) {
                Stop-Service PiServer
                if (Test-Path -LiteralPath $current) {
                    Move-Item -Force -LiteralPath $current -Destination "$Install\bin\pi.exe.failed"
                }
                Move-Item -LiteralPath $rollback -Destination $current
                Write-Log 'old pi.exe restored'
            }
        } catch { Write-Log "restore failed: $_" }
        try {
            if ($stopped) { Start-Service PiServer }
            Write-Log 'RESULT not updated'
        } catch { Write-Log "RESULT service start failed: $_" }
    } finally {
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    }
}

# The task holds the code itself, so a later change of this file cannot change what runs.
function Start-UpdateTask([string]$Code, $Principal) {
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Code))
    $action = New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" `
        -Argument "-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand $encoded"
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit (New-TimeSpan -Minutes 10)
    Register-ScheduledTask -TaskName $TaskName -Action $action -Principal $Principal -Settings $settings `
        -ErrorAction Stop | Out-Null
    Start-ScheduledTask -TaskName $TaskName -ErrorAction Stop
}

function Get-UpdateCode([string]$Install, [string]$ExpectedSha256, [int]$ObserveSeconds) {
    "function Update-PiServer {$(${function:Update-PiServer})}`n" +
        "Update-PiServer -Install '$Install' -ExpectedSha256 '$ExpectedSha256' -TaskName '$TaskName' -ObserveSeconds $ObserveSeconds"
}

# The test loads the functions with `. script`.
if ($MyInvocation.InvocationName -eq '.') { return }

if ($Help) {
    'Usage: update-windows-service.ps1 -ExpectedSha256 <hash of bin\pi.exe.new> [-Install <directory>]'
    'Run elevated. Result: the last line of <directory>\update.log.'
    exit 0
}
if ($ExpectedSha256 -notmatch '^[0-9A-Fa-f]{64}$') { throw 'Pass -ExpectedSha256 with 64 hex digits; see -Help' }
$identity = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script in an elevated PowerShell'
}
$system = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
Start-UpdateTask (Get-UpdateCode $Install $ExpectedSha256 5) $system
"Started task $TaskName. Result: last line of $Install\update.log"
