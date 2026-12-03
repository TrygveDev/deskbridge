# Clicks through the installer's wizard and saves a screenshot of each page (release.yml runs it
# in Windows PowerShell, for UI Automation), then uninstalls again.
#
#   windows-wizard-screenshots.ps1 -Setup dist\Deskbridge-<version>-windows-x64-setup.exe -Out screenshots -Theme dark
param(
    [Parameter(Mandatory)] [string] $Setup,
    [Parameter(Mandatory)] [string] $Out,
    [ValidateSet('light', 'dark')] [string] $Theme = 'dark'
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ShotWin {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int size);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
'@
[ShotWin]::SetProcessDPIAware() | Out-Null
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path

# The wizard's dynamic style follows the apps' light or dark setting, read once at start.
$personalize = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
if (-not (Test-Path $personalize)) { New-Item $personalize | Out-Null }
Set-ItemProperty $personalize AppsUseLightTheme ([int]($Theme -eq 'light'))
Set-ItemProperty $personalize SystemUsesLightTheme ([int]($Theme -eq 'light'))

$AE = [System.Windows.Automation.AutomationElement]
$Scope = [System.Windows.Automation.TreeScope]
$Title = 'Install Deskbridge'

function Get-SetupWindows {
    $cond = New-Object System.Windows.Automation.PropertyCondition($AE::NameProperty, $Title)
    @($AE::RootElement.FindAll($Scope::Children, $cond))
}
# Waits for a button whose name matches, in any of the setup's windows; returns window and button.
function Wait-Button([string] $Like, [int] $Seconds = 60) {
    $cond = New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::Button)
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        foreach ($w in Get-SetupWindows) {
            try {
                foreach ($b in $w.FindAll($Scope::Descendants, $cond)) {
                    if ($b.Current.Name -like $Like -and $b.Current.IsEnabled -and -not $b.Current.IsOffscreen) { return @($w, $b) }
                }
            } catch { }
        }
        Start-Sleep -Milliseconds 300
    }
    throw "no '$Like' button within $Seconds s"
}
function Save-Screenshot([System.Windows.Automation.AutomationElement] $Window, [string] $Name) {
    $h = [IntPtr]$Window.Current.NativeWindowHandle
    [ShotWin]::SetForegroundWindow($h) | Out-Null
    Start-Sleep -Milliseconds 900 # let the page finish drawing
    $r = New-Object ShotWin+RECT
    [ShotWin]::DwmGetWindowAttribute($h, 9, [ref]$r, 16) | Out-Null # DWMWA_EXTENDED_FRAME_BOUNDS
    $bmp = New-Object System.Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size)
    $file = Join-Path $Out "wizard-$Theme-$Name.png"
    $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
    Write-Host "saved $file"
}
function Save-Screen([string] $Name) {
    $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)
    $bmp.Save((Join-Path $Out "wizard-$Theme-$Name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
}
function Invoke-Button($Button) {
    $Button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 700
}

Add-Type -AssemblyName System.Windows.Forms
$setup = Start-Process $Setup -PassThru
try {
    $w, $b = Wait-Button '*for*me*'
    Save-Screenshot $w '1-who'
    Invoke-Button $b
    $w, $b = Wait-Button '*Next*'
    Save-Screenshot $w '2-welcome'
    Invoke-Button $b
    $w, $b = Wait-Button '*Next*'
    Save-Screenshot $w '3-folder'
    Invoke-Button $b
    $w, $b = Wait-Button 'Install'
    Save-Screenshot $w '4-options'
    Invoke-Button $b
    $w, $b = Wait-Button '*Finish*' 180
    Save-Screenshot $w '5-finished'
    Invoke-Button $b
    $setup.WaitForExit(60000) | Out-Null
} catch {
    Save-Screen 'error'
    throw
} finally {
    Start-Sleep 2
    Get-Process deskbridge -ErrorAction SilentlyContinue | Stop-Process -Force
    $un = "$env:LOCALAPPDATA\Programs\Deskbridge\unins000.exe"
    if (Test-Path $un) {
        Start-Process $un -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
        for ($i = 0; $i -lt 60 -and (Test-Path "$env:LOCALAPPDATA\Programs\Deskbridge\deskbridge.exe"); $i++) { Start-Sleep 1 }
    }
    Set-ItemProperty $personalize AppsUseLightTheme 1
    Set-ItemProperty $personalize SystemUsesLightTheme 1
}
