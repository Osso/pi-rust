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
    $content = Get-Content -LiteralPath '@ROOT@\bin\pi.exe'
    Record "start $content"
    if ('@FAIL@' -eq 'start' -and $content -eq 'new') { throw 'start refused' }
}
function Get-Process { if ('@FAIL@' -eq 'wow') { 'Wow' } }
function Get-CimInstance {
    param($Class, $Filter)
    if ($Class -eq 'Win32_Service') { return [pscustomobject]@{ State = 'Running'; ProcessId = 1 } }
    $id = 7
    if ('@FAIL@' -eq 'crash') { $id = Get-Random }
    [pscustomobject]@{ ProcessId = $id }
}
'@

function Test-Update([string]$Fail, [string]$Current, [string]$Calls, [string]$Result) {
    $root = Join-Path ([IO.Path]::GetTempPath()) "pi-update-$([Guid]::NewGuid())"
    New-Item -ItemType Directory "$root\bin" | Out-Null
    try {
        Set-Content -LiteralPath "$root\bin\pi.exe" -Value 'old'
        Set-Content -LiteralPath "$root\bin\pi.exe.new" -Value 'new'
        $hash = (Get-FileHash "$root\bin\pi.exe.new").Hash
        if ($Fail -eq 'hash') { $hash = '0' * 64 }
        $code = $fakes.Replace('@ROOT@', $root).Replace('@FAIL@', $Fail) + "`n" + (Get-UpdateCode $root $hash 1)
        $user = New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType Interactive
        Start-UpdateTask $code $user
        $deadline = (Get-Date).AddSeconds(60)
        while (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
            if ((Get-Date) -gt $deadline) { throw "${Fail}: the task did not remove itself" }
            Start-Sleep -Milliseconds 300
        }
        $seen = @(if (Test-Path "$root\calls.log") { Get-Content "$root\calls.log" }) -join ','
        $last = (Get-Content "$root\update.log")[-1]
        $file = Get-Content "$root\bin\pi.exe"
        $good = $file -eq $Current -and $seen -eq $Calls -and $last -like "*$Result"
        if ($good -and $Fail -eq 'none') { $good = (Get-Content "$root\bin\pi.exe.rollback") -eq 'old' }
        "$(if ($good) { 'ok' } else { 'FAILED' }) $Fail"
        if (-not $good) { "  pi.exe=$file calls=$seen"; Get-Content "$root\update.log"; $script:failed = $true }
    } finally {
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Item -Recurse -Force $root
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
if ($failed) { exit 1 }
