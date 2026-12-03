# Tests the Windows installer and the in-app update path end to end (release.yml runs it).
#
#   windows-installer-test.ps1 -Setup dist\Deskbridge-<version>-windows-x64-setup.exe
#
# 1. A silent install goes per user (no admin) into %LOCALAPPDATA%\Programs\Deskbridge, with the
#    desktop shortcut and "open when I sign in" ticked.
# 2. The installed app updates itself: deskbridge.exe --check-update --download --install against
#    a fake release list on 127.0.0.1 offering this same setup as v99.0.0. It must download it,
#    check it against SHA256SUMS.txt, run it with /UPDATE, and the setup must start
#    deskbridge.exe --updated. The startup choice and the shortcut must survive.
# 3. /UPDATE leaves the Run value alone when the app's own switch turned it off.
# 4. Uninstall removes the program, its shortcuts, its uninstall entry and the Run value.
# 5. /ALLUSERS still installs for everyone, into Program Files.
param([Parameter(Mandatory)] [string] $Setup)

$ErrorActionPreference = 'Stop'
$Setup = (Resolve-Path $Setup).Path
$AppId = '{AE78CCA8-CA23-4D0F-89A8-760FAF8A62E6}_is1'
$App = "$env:LOCALAPPDATA\Programs\Deskbridge"
$Exe = "$App\deskbridge.exe"
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$UserUninstall = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$AppId"
$MachineUninstall = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$AppId"
$StartMenuLink = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Deskbridge.lnk"
$DesktopLink = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Deskbridge.lnk'
$Logs = New-Item -ItemType Directory -Force (Join-Path $env:RUNNER_TEMP 'setup-logs')
$Expected = "`"$Exe`" --minimized"

function Step($m) { Write-Host "`n==> $m" -ForegroundColor Cyan }
function Ok($m) { Write-Host "ok: $m" -ForegroundColor Green }
function Fail($m) {
    foreach ($f in Get-ChildItem $Logs -Filter '*.log' -ErrorAction SilentlyContinue) {
        Write-Host "--- $($f.FullName)"; Get-Content $f.FullName -Tail 60
    }
    foreach ($f in Get-ChildItem $env:TEMP -Filter 'Setup Log*.txt' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -Last 2) {
        Write-Host "--- $($f.FullName)"; Get-Content $f.FullName -Tail 80
    }
    throw $m
}
function Check($cond, $m) { if ($cond) { Ok $m } else { Fail "FAILED: $m" } }
function RunValue { (Get-ItemProperty $RunKey -Name Deskbridge -ErrorAction SilentlyContinue).Deskbridge }
function Invoke-Setup([string] $File, [string[]] $Arguments, [string] $Log) {
    $p = Start-Process $File -PassThru -ArgumentList ($Arguments + "/LOG=$Logs\$Log")
    $p.WaitForExit()
    if ($p.ExitCode) { Fail "$Log`: setup exited with $($p.ExitCode)" }
}
# deskbridge.exe processes started with --updated (the app may not get a window on a runner and
# quit soon, so poll often and remember what was seen).
function Wait-Updated([int] $Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        $p = Get-CimInstance Win32_Process -Filter "Name = 'deskbridge.exe'" |
            Where-Object { $_.CommandLine -like '*--updated*' }
        if ($p) { return $p }
        Start-Sleep -Milliseconds 200
    }
}
function Stop-Deskbridge {
    Get-Process deskbridge -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 1
}
function Wait-Gone([string] $Path) {
    for ($i = 0; $i -lt 60 -and (Test-Path $Path); $i++) { Start-Sleep 1 }
    -not (Test-Path $Path)
}

# ---- 1. Per-user install ------------------------------------------------------------------
Step 'Silent install (default: just for this user), with both options ticked'
# /TASKS lists exactly what's ticked, so "Install Tailscale" isn't: the runner never installs it.
Invoke-Setup $Setup @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/TASKS=desktopicon,startup') 'install.log'
Get-ChildItem $App | Format-Table Name, Length | Out-String | Write-Host
Select-String -Path "$Logs\install.log" -Pattern 'install mode|Privileges|Dest filename: .*deskbridge.exe' | ForEach-Object { $_.Line } | Write-Host
Check (-not (Select-String -Path "$Logs\install.log" -Pattern 'tailscale-setup' -Quiet)) 'Tailscale not downloaded (task not ticked)'
Check (Test-Path $Exe) "installed in $App"
Check (Test-Path "$App\unins000.exe") 'uninstaller beside the app (what the updater looks for)'
Check (-not (Test-Path "$env:ProgramFiles\Deskbridge")) 'nothing in Program Files'
Check (Test-Path $UserUninstall) 'uninstall entry under HKCU'
Check (-not (Test-Path $MachineUninstall)) 'no uninstall entry under HKLM'
Check ((Select-String -Path "$Logs\install.log" -Pattern 'Administrative install mode: No' -Quiet)) 'Setup ran in non-administrative mode'
Check (Test-Path $StartMenuLink) 'Start menu shortcut (per user)'
Check (Test-Path $DesktopLink) 'desktop shortcut'
Check ((RunValue) -eq $Expected) "Run value is $Expected, as the app writes it"
(Get-ItemProperty $UserUninstall) | Format-List DisplayName, DisplayVersion, Publisher, InstallLocation | Out-String | Write-Host

# ---- 2. The app updates itself --------------------------------------------------------------
Step 'In-app update from a fake release list (v99.0.0) on 127.0.0.1'
$Feed = New-Item -ItemType Directory -Force (Join-Path $env:RUNNER_TEMP 'feed')
$Name = 'Deskbridge-99.0.0-windows-x64-setup.exe'
Copy-Item $Setup "$Feed\$Name"
$Hash = (Get-FileHash "$Feed\$Name" -Algorithm SHA256).Hash.ToLowerInvariant()
$NoBom = New-Object System.Text.UTF8Encoding $false
[IO.File]::WriteAllText("$Feed\SHA256SUMS.txt", "$Hash  $Name`n", $NoBom)
$Port = 8765
$Base = "http://127.0.0.1:$Port"
$Releases = ConvertTo-Json -Depth 5 -InputObject @(
    [ordered]@{
        tag_name = 'v99.0.0'; html_url = 'https://example.invalid/v99.0.0'; body = 'Test release'
        draft = $false; prerelease = $false
        assets = @(
            [ordered]@{ name = $Name; browser_download_url = "$Base/$Name"; size = (Get-Item "$Feed\$Name").Length }
            [ordered]@{ name = 'SHA256SUMS.txt'; browser_download_url = "$Base/SHA256SUMS.txt"; size = (Get-Item "$Feed\SHA256SUMS.txt").Length }
        )
    })
[IO.File]::WriteAllText("$Feed\releases.json", $Releases, $NoBom)
Get-Content "$Feed\releases.json" | Write-Host
$Server = Start-Process python -PassThru -WindowStyle Hidden -ArgumentList '-m', 'http.server', $Port, '--bind', '127.0.0.1', '--directory', $Feed
for ($i = 0; $i -lt 30; $i++) {
    try { Invoke-WebRequest "$Base/releases.json" -UseBasicParsing | Out-Null; break } catch { Start-Sleep 1 }
}

$RealAppData = $env:APPDATA
$TempAppData = New-Item -ItemType Directory -Force (Join-Path $env:RUNNER_TEMP 'appdata')
$env:APPDATA = $TempAppData
$env:DESKBRIDGE_UPDATE_FEED = "$Base/releases.json"
try {
    # A GUI-subsystem program: it prints nothing, so judge by what it does. Don't use
    # Start-Process -Wait, which also waits for the setup and the app it starts.
    $cli = Start-Process $Exe -PassThru -ArgumentList '--check-update', '--download', '--install'
    $cli.WaitForExit()
    Write-Host "deskbridge --check-update --download --install exited with $($cli.ExitCode)"
    $updated = Wait-Updated 180
} finally {
    $env:APPDATA = $RealAppData
    Remove-Item Env:DESKBRIDGE_UPDATE_FEED
}
$Downloaded = "$TempAppData\Deskbridge\updates\$Name"
Check (Test-Path $Downloaded) "downloaded to %APPDATA%\Deskbridge\updates"
if (Test-Path $Downloaded) {
    Check ((Get-FileHash $Downloaded -Algorithm SHA256).Hash.ToLowerInvariant() -eq $Hash) 'download matches SHA256SUMS.txt'
}
$log = Get-ChildItem $env:TEMP -Filter 'Setup Log*.txt' | Sort-Object LastWriteTime | Select-Object -Last 1
if ($log) {
    Write-Host "--- $($log.Name) (the update's own log, SetupLogging=yes)"
    Select-String -Path $log.FullName -Pattern 'command line|install mode|Ended Deskbridge|Filename: .*deskbridge.exe|Installation process succeeded|Exit code' |
        ForEach-Object { $_.Line } | Write-Host
}
if ($updated) { $updated | Format-List ProcessId, CommandLine | Out-String | Write-Host }
Check ($updated -and $updated.ExecutablePath -eq $Exe) 'the setup started the installed deskbridge.exe with --updated'
Check ((RunValue) -eq $Expected) 'startup choice survived the update'
Check (Test-Path $DesktopLink) 'desktop shortcut survived the update'
Check (Test-Path $UserUninstall) 'still installed per user'
Stop-Deskbridge
Stop-Process -Id $Server.Id -Force -ErrorAction SilentlyContinue

# ---- 3. /UPDATE doesn't undo the app's own switch -------------------------------------------
Step '/UPDATE after "Open when I sign in" was turned off in the app'
Remove-ItemProperty $RunKey -Name Deskbridge
Invoke-Setup $Setup @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/UPDATE') 'update-direct.log'
Check (-not (Select-String -Path "$Logs\update-direct.log" -Pattern 'tailscale-setup' -Quiet)) 'the update left Tailscale alone'
$updated = Wait-Updated 60
Check ($updated) 'deskbridge.exe --updated started again'
Check ($null -eq (RunValue)) 'Run value still off'
Stop-Deskbridge

# ---- 4. Uninstall ---------------------------------------------------------------------------
Step 'Uninstall'
Set-ItemProperty $RunKey -Name Deskbridge -Value $Expected # as if the app turned it back on
Start-Process "$App\unins000.exe" -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
Check (Wait-Gone $Exe) 'deskbridge.exe removed'
Check (Wait-Gone $UserUninstall) 'uninstall entry removed'
Check ($null -eq (RunValue)) 'Run value removed'
Check (-not (Test-Path $StartMenuLink)) 'Start menu shortcut removed'
Check (-not (Test-Path $DesktopLink)) 'desktop shortcut removed'

# ---- 5. All users ---------------------------------------------------------------------------
Step 'Silent install with /ALLUSERS'
$Machine = "$env:ProgramFiles\Deskbridge"
Invoke-Setup $Setup @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/ALLUSERS', '/MERGETASKS=!installtailscale') 'install-allusers.log'
Check (Test-Path "$Machine\deskbridge.exe") "installed in $Machine"
Check (Test-Path $MachineUninstall) 'uninstall entry under HKLM'
Check (Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Deskbridge.lnk") 'Start menu shortcut for all users'
Start-Process "$Machine\unins000.exe" -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
Check (Wait-Gone "$Machine\deskbridge.exe") 'removed again'

Write-Host "`nInstaller and update path: all checks passed" -ForegroundColor Green
