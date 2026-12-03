# Goes through the installer's wizard and saves a screenshot of each page (release.yml runs it),
# then uninstalls again. It presses Enter on each page, which picks the default button (Just for
# me, Next, Install, Finish).
#
#   windows-wizard-screenshots.ps1 -Setup dist\Deskbridge-<version>-windows-x64-setup.exe -Out screenshots -Theme dark
param(
    [Parameter(Mandatory)] [string] $Setup,
    [Parameter(Mandatory)] [string] $Out,
    [ValidateSet('light', 'dark')] [string] $Theme = 'dark'
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ShotWin {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr p);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr h, System.Text.StringBuilder s, int n);
    // Visible top-level windows, as "handle|class|title" lines.
    public static string[] List() {
        var list = new System.Collections.Generic.List<string>();
        EnumWindows((h, p) => {
            RECT r;
            if (!IsWindowVisible(h) || !GetWindowRect(h, out r) || r.R - r.L < 100 || r.B - r.T < 100) return true;
            var t = new System.Text.StringBuilder(256); GetWindowText(h, t, 256);
            var c = new System.Text.StringBuilder(256); GetClassName(h, c, 256);
            list.Add(h.ToInt64() + "|" + c + "|" + t);
            return true;
        }, IntPtr.Zero);
        return list.ToArray();
    }
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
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

# The setup's windows are titled "Install Deskbridge": first the who-is-it-for dialog, then the
# wizard (class TWizardForm), and message boxes. Returns 0 if none shows up in time.
function Wait-Window([bool] $Wizard, [int] $Seconds = 60) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        foreach ($line in [ShotWin]::List()) {
            $h, $class, $title = $line.Split('|', 3)
            if (($title -in @('Install Deskbridge', 'Setup')) -and (($class -eq 'TWizardForm') -eq $Wizard)) { return [IntPtr][long]$h }
        }
        Start-Sleep -Milliseconds 250
    }
    [ShotWin]::List() | Write-Host
    [IntPtr]::Zero
}
function Need-Window([bool] $Wizard, [int] $Seconds = 60) {
    $h = Wait-Window $Wizard $Seconds
    if ($h -eq [IntPtr]::Zero) { throw "no setup window (wizard: $Wizard) within $Seconds s" }
    $h
}
function Save-Window([IntPtr] $Handle, [string] $Name) {
    [ShotWin]::SetForegroundWindow($Handle) | Out-Null
    Start-Sleep -Milliseconds 1200 # let the page finish drawing
    $r = New-Object ShotWin+RECT
    [ShotWin]::DwmGetWindowAttribute($Handle, 9, [ref]$r, 16) | Out-Null # DWMWA_EXTENDED_FRAME_BOUNDS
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
function Press-Enter([IntPtr] $Handle) {
    [ShotWin]::SetForegroundWindow($Handle) | Out-Null
    Start-Sleep -Milliseconds 300
    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
    Start-Sleep -Milliseconds 1200
}

$proc = Start-Process $Setup -PassThru
try {
    $who = Need-Window $false
    Save-Window $who '1-who'
    Press-Enter $who                    # Just for me (the default)
    $w = Need-Window $true
    Save-Window $w '2-welcome'
    Press-Enter $w                      # Next
    Save-Window $w '3-folder'
    Press-Enter $w                      # Next
    Save-Window $w '4-options'
    Press-Enter $w                      # Install
    # With "Install Tailscale" ticked (Tailscale isn't on the runner) the download page shows.
    # release.yml points pkgs.tailscale.com at an address that never answers, so the download
    # times out and Setup says so and carries on, and nothing is installed.
    Start-Sleep -Seconds 2
    Save-Window $w '5-downloading-tailscale'
    $msg = Wait-Window $false 240
    if ($msg -ne [IntPtr]::Zero) {
        Save-Window $msg '6-tailscale-not-downloaded'
        Press-Enter $msg                # OK
    }
    Start-Sleep -Seconds 8              # installing takes a second or two
    Save-Window $w '7-finished'
    Press-Enter $w                      # Finish (opens Deskbridge)
    $proc.WaitForExit(60000) | Out-Null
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
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Get-Process | Where-Object { $_.ProcessName -like 'Deskbridge-*-setup*' } | Stop-Process -Force -ErrorAction SilentlyContinue
    Set-ItemProperty $personalize AppsUseLightTheme 1
    Set-ItemProperty $personalize SystemUsesLightTheme 1
}
