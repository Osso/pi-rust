# Tests update-windows-service.ps1 on Windows without elevation: the real task code runs as the
# current user against a temporary directory and a fake service. Exit 1 when a case fails.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\update-windows-service.ps1"
$TaskName = 'PiServerUpdateTest'

# Functions win over cmdlets of the same name, so the task code uses these.
$fakes = @'
function Record([string]$Text) { Add-Content -LiteralPath '@ROOT@\calls.log' -Encoding ASCII -Value $Text }
function Stop-Service { Record 'stop'; if ('@FAIL@' -eq 'stop') { throw 'stop refused' } }
function Start-Service {
    $path = Get-Content -LiteralPath '@ROOT@\service-path'
    $content = Get-Content -LiteralPath $path.Split('"')[1]
    Record "start $content"
    if ('@FAIL@' -eq 'start' -and $content -eq 'new') { throw 'start refused' }
}
function Get-Process { if ('@FAIL@' -eq 'wow') { 'Wow' } }
function Get-CimInstance {
    param($Class, $Filter)
    if ($Class -eq 'Win32_Service') { return [pscustomobject]@{ State = 'Running'; ProcessId = 1; PathName = Get-Content -LiteralPath '@ROOT@\service-path' } }
    $id = 7
    if ('@FAIL@' -eq 'crash') { $id = Get-Random }
    [pscustomobject]@{ ProcessId = $id }
}
function Invoke-CimMethod {
    param($InputObject, $MethodName, $Arguments)
    if ('@FAIL@' -eq 'path' -and $Arguments.PathName -like '*server.log*') { return [pscustomobject]@{ ReturnValue = 2 } }
    Set-Content -LiteralPath '@ROOT@\service-path' -Value $Arguments.PathName
    [pscustomobject]@{ ReturnValue = 0 }
}
'@

# With -FirstMove the service still runs a file outside the target directory.
function Test-Update([string]$Fail, [string]$Current, [string]$Calls, [string]$Result, [switch]$FirstMove) {
    $root = Join-Path ([IO.Path]::GetTempPath()) "pi-update-$([Guid]::NewGuid())"
    $target = "$root\target"
    New-Item -ItemType Directory "$target\logs" | Out-Null
    try {
        $running = if ($FirstMove) { "$root\user-pi.exe" } else { "$target\pi.exe" }
        Set-Content -LiteralPath $running -Value 'old'
        Set-Content -LiteralPath "$root\service-path" -Value "`"$running`" old arguments"
        Set-Content -LiteralPath "$root\staged" -Value 'new'
        $hash = (Get-FileHash "$root\staged").Hash
        if ($Fail -eq 'hash') { $hash = '0' * 64 }
        $code = $fakes.Replace('@ROOT@', $root).Replace('@FAIL@', $Fail) + "`n" +
            (Get-UpdateCode $target "$root\staged" 'someone' $hash 1)
        $user = New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive
        Start-UpdateTask $code $user
        $deadline = (Get-Date).AddSeconds(60)
        while (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
            if ((Get-Date) -gt $deadline) { throw "${Fail}: the task did not remove itself" }
            Start-Sleep -Milliseconds 300
        }
        $seen = @(if (Test-Path "$root\calls.log") { Get-Content "$root\calls.log" }) -join ','
        $last = (Get-Content "$target\logs\update.log")[-1]
        $path = Get-Content "$root\service-path"
        $file = Get-Content $path.Split('"')[1]
        $wantedPath = "`"$running`" old arguments"
        if ($Current -eq 'new') { $wantedPath = "`"$target\pi.exe`" server --windows-service someone `"$target\logs\server.log`"" }
        $good = $file -eq $Current -and $path -eq $wantedPath -and $seen -eq $Calls -and $last -like "*$Result"
        if ($good -and $Current -eq 'new' -and -not $FirstMove) { $good = (Get-Content "$target\pi.exe.rollback") -eq 'old' }
        "$(if ($good) { 'ok' } else { 'FAILED' }) $Fail$(if ($FirstMove) { ' (first move)' })"
        if (-not $good) { "  pi.exe=$file path=$path calls=$seen"; Get-Content "$target\logs\update.log"; $script:failed = $true }
    } finally {
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Item -Recurse -Force $root
    }
}

# The current user stands for the account that may only read.
function Test-LogDirectory {
    $logs = Join-Path ([IO.Path]::GetTempPath()) "pi-logs-$([Guid]::NewGuid())"
    New-Item -ItemType Directory $logs | Out-Null
    Set-Content -LiteralPath "$logs\server.log" -Value 'text'
    try {
        New-LogDirectory $logs ([Security.Principal.WindowsIdentity]::GetCurrent().Name)
        $good = (Get-Content "$logs\server.log") -eq 'text'
        foreach ($file in "$logs\server.log", "$logs\other") {
            try { Add-Content -LiteralPath $file -Value 'x' -ErrorAction Stop; $good = $false }
            catch [UnauthorizedAccessException] { }
        }
        "$(if ($good) { 'ok' } else { 'FAILED' }) log directory"
        if (-not $good) { icacls $logs; $script:failed = $true }
    } finally {
        icacls $logs /reset /T | Out-Null
        Remove-Item -Recurse -Force $logs
    }
}

$failed = $false
$old = 'RESULT not updated'
Test-Update 'none' 'new' 'stop,start new' 'RESULT updated'
Test-Update 'hash' 'old' '' $old
Test-Update 'wow' 'old' '' $old
Test-Update 'stop' 'old' 'stop,start old' $old
Test-Update 'start' 'old' 'stop,start new,stop,start old' $old
Test-Update 'crash' 'old' 'stop,start new,stop,start old' $old
Test-Update 'path' 'old' 'stop,stop,start old' $old
Test-Update 'none' 'new' 'stop,start new' 'RESULT updated' -FirstMove
Test-Update 'crash' 'old' 'stop,start new,stop,start old' $old -FirstMove
Test-LogDirectory
if ($failed) { exit 1 }
