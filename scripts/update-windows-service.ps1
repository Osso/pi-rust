# Installs a staged pi.exe for the PiServer Windows service in a directory that only administrators
# and SYSTEM can write, and points the service to it.
# See docs/specs/windows-service.md. Stopping the service ends every process of the server, so a
# one-time SYSTEM task does the work; this script only registers and starts it.
[CmdletBinding()]
param(
    [string]$ExpectedSha256,
    [string]$Staged = 'C:\Users\adeia\Projects\pi-native-worker\install\bin\pi.exe.new',
    [string]$User = 'adeia',
    [switch]$Help
)

$TaskName = 'PiServerUpdate'
$Target = "$env:ProgramFiles\PiServer"

# Runs inside the task. It must not use anything from outside its own body.
function Update-PiServer {
    param([string]$Target, [string]$Staged, [string]$User, [string]$ExpectedSha256, [string]$TaskName, [int]$ObserveSeconds)
    $ErrorActionPreference = 'Stop'
    $current = "$Target\pi.exe"
    $new = "$Target\pi.exe.new"
    $rollback = "$Target\pi.exe.rollback"
    $log = "$Target\logs\update.log"
    function Write-Log([string]$Text) {
        Add-Content -LiteralPath $log -Encoding ASCII -Value "$((Get-Date).ToUniversalTime().ToString('o')) $Text"
    }
    function Assert-Sha256([string]$Path) {
        $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
        if ($actual -ne $ExpectedSha256) { throw "$Path has SHA-256 $actual, expected $ExpectedSha256" }
    }
    # Not Win32_Service: one query took 30 s on alessio-desktop.
    function Get-ServicePath { Get-ItemPropertyValue 'HKLM:\SYSTEM\CurrentControlSet\Services\PiServer' -Name ImagePath }
    function Set-ServicePath([string]$CommandLine) {
        # Windows PowerShell passes inner quotes to a program only when they are escaped.
        $output = sc.exe config PiServer binPath= $CommandLine.Replace('"', '\"')
        if ((Get-ServicePath) -ne $CommandLine) { throw "changing the service path failed: $output" }
        Write-Log "service path: $CommandLine"
    }
    function Get-ServerPid {
        $servicePid = [regex]::Match("$(sc.exe queryex PiServer)", 'PID\s*:\s*(\d+)').Groups[1].Value
        (Get-CimInstance Win32_Process -Filter "ParentProcessId=$servicePid AND Name='pi.exe'").ProcessId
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
    $installed = $false
    try {
        Write-Log 'update started'
        $oldPath = Get-ServicePath
        # Check the copy: the user can change the staged file at any time.
        Copy-Item -Force -LiteralPath $Staged -Destination $new
        Assert-Sha256 $new
        Write-Log 'staged file copied, hash correct'
        if (Get-Process -Name Wow -ErrorAction SilentlyContinue) { throw 'Wow.exe runs' }
        $stopped = $true
        Stop-Service PiServer
        Write-Log 'service stopped'
        if (Test-Path -LiteralPath $current) {
            Move-Item -Force -LiteralPath $current -Destination $rollback
            $saved = $true
        }
        Move-Item -LiteralPath $new -Destination $current
        $installed = $true
        Set-ServicePath "`"$current`" server --windows-service $User `"$Target\logs\server.log`""
        Start-Service PiServer
        Write-Log 'service started'
        Assert-ServerStays
        Write-Log 'RESULT updated'
    } catch {
        Write-Log "failed: $_"
        try {
            if ($installed) {
                Stop-Service PiServer
                Move-Item -Force -LiteralPath $current -Destination "$Target\pi.exe.failed"
                Set-ServicePath $oldPath
            }
            if ($saved) { Move-Item -LiteralPath $rollback -Destination $current }
            Write-Log 'old pi.exe in place'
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

# SYSTEM writes the logs; the user can only read them, other accounts cannot.
function New-LogDirectory([string]$Path, [string]$User) {
    New-Item -ItemType Directory -Force $Path | Out-Null
    icacls $Path /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' "${User}:(OI)(CI)RX" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "icacls failed for $Path" }
}

function Get-UpdateCode([string]$Target, [string]$Staged, [string]$User, [string]$ExpectedSha256, [int]$ObserveSeconds) {
    "function Update-PiServer {$(${function:Update-PiServer})}`n" +
        "Update-PiServer -Target '$Target' -Staged '$Staged' -User '$User' -ExpectedSha256 '$ExpectedSha256' -TaskName '$TaskName' -ObserveSeconds $ObserveSeconds"
}

# The test loads the functions with `. script`.
if ($MyInvocation.InvocationName -eq '.') { return }

if ($Help) {
    'Usage: update-windows-service.ps1 -ExpectedSha256 <hash of the staged file> [-Staged <file>] [-User <account>]'
    "Run elevated. Result: the last line of $Target\logs\update.log."
    exit 0
}
if ($ExpectedSha256 -notmatch '^[0-9A-Fa-f]{64}$') { throw 'Pass -ExpectedSha256 with 64 hex digits; see -Help' }
$identity = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script in an elevated PowerShell'
}
$system = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
New-LogDirectory "$Target\logs" $User
Start-UpdateTask (Get-UpdateCode $Target $Staged $User $ExpectedSha256 5) $system
"Started task $TaskName. Result: last line of $Target\logs\update.log"
