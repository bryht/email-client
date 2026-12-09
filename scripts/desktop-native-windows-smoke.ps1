param([string]$Binary = "target/debug/letterdesk-desktop.exe")

$ErrorActionPreference = "Stop"
$Binary = (Resolve-Path $Binary).Path

Add-Type -Namespace Parley -Name DesktopSmoke -MemberDefinition @'
    private delegate bool WindowVisitor(IntPtr hwnd, IntPtr data);
    [DllImport("user32.dll")] private static extern bool EnumWindows(WindowVisitor visitor, IntPtr data);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetWindowText(IntPtr hwnd, System.Text.StringBuilder buffer, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetClassName(IntPtr hwnd, System.Text.StringBuilder buffer, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr FindWindow(string windowClass, string title);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);

    public static IntPtr ParleyWindow(int pid, bool tray) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, data) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner != pid) return true;
            var label = new System.Text.StringBuilder(64);
            if (tray) {
                GetClassName(hwnd, label, label.Capacity);
                if (label.ToString() != "tray_icon_app") return true;
            } else {
                GetWindowText(hwnd, label, label.Capacity);
                if (label.ToString() != "Parley") return true;
            }
            found = hwnd;
            return false;
        }, IntPtr.Zero);
        return found;
    }
'@

function Wait-ForWindow($App, [bool]$Visible, [switch]$TrayReady) {
    $stopwatch = [Diagnostics.Stopwatch]::StartNew()
    while ($stopwatch.Elapsed.TotalSeconds -lt 15) {
        if ($App.HasExited) { throw "Parley exited early with code $($App.ExitCode)." }
        $hwnd = [Parley.DesktopSmoke]::ParleyWindow($App.Id, $false)
        if ($hwnd -ne [IntPtr]::Zero -and [Parley.DesktopSmoke]::IsWindowVisible($hwnd) -eq $Visible -and
            (!$TrayReady -or [Parley.DesktopSmoke]::ParleyWindow($App.Id, $true) -ne [IntPtr]::Zero)) {
            return $hwnd
        }
        Start-Sleep -Milliseconds 150
    }
    throw "Parley never reached window visibility $Visible."
}

$profile = Join-Path ([IO.Path]::GetTempPath()) "parley-native-$([Guid]::NewGuid().ToString('N'))"
New-Item $profile -ItemType Directory | Out-Null
$savedConfig = $env:LETTERDESK_CONFIG_DIR
$savedInterval = $env:LETTERDESK_SYNC_INTERVAL_SECONDS
$env:LETTERDESK_CONFIG_DIR = $profile
$env:LETTERDESK_SYNC_INTERVAL_SECONDS = "0"
$processes = @()

function Start-Preview($Label, [string[]]$Arguments) {
    Start-Process -FilePath $Binary -ArgumentList $Arguments -PassThru `
        -RedirectStandardOutput (Join-Path $profile "$Label.txt") `
        -RedirectStandardError (Join-Path $profile "$Label-errors.txt")
}

function Wait-ForExit($Process, $Label) {
    if (!$Process.WaitForExit(15000) -or $Process.ExitCode -ne 0) {
        throw "$Label did not exit successfully."
    }
}

try {
    $check = Start-Preview "selftest" @("--selftest")
    $processes += $check
    Wait-ForExit $check "Native selftest"
    Get-Content (Join-Path $profile "selftest.txt")

    $app = Start-Preview "visible" @("--ui-lang", "en")
    $processes += $app
    $hwnd = Wait-ForWindow $app $true
    Write-Output "Native preview opened its Win32 window."

    if ([Parley.DesktopSmoke]::FindWindow("Shell_TrayWnd", $null) -eq [IntPtr]::Zero) {
        Write-Output "The current Windows desktop has no taskbar shell. Tray interaction needs an interactive Windows session."
        return
    }
    $null = Wait-ForWindow $app $true -TrayReady
    if (![Parley.DesktopSmoke]::PostMessage($hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)) {
        throw "Could not send WM_CLOSE to the test window."
    }
    $null = Wait-ForWindow $app $false
    $second = Start-Preview "second" @("--ui-lang", "en")
    $processes += $second
    Wait-ForExit $second "Second Parley instance"
    if ((Wait-ForWindow $app $true) -ne $hwnd) { throw "The original window was not restored." }
    Write-Output "Closing the window hid it, and a second launch restored the same window."

    $app.Kill()
    $null = $app.WaitForExit(5000)
    $hidden = Start-Preview "hidden" @("--hidden", "--ui-lang", "en")
    $processes += $hidden
    $hiddenWindow = Wait-ForWindow $hidden $false -TrayReady
    Start-Sleep -Milliseconds 600
    if ([Parley.DesktopSmoke]::IsWindowVisible($hiddenWindow)) { throw "The autostart window became visible." }
    $show = Start-Preview "show" @("--ui-lang", "en")
    $processes += $show
    Wait-ForExit $show "Parley activation"
    if ((Wait-ForWindow $hidden $true) -ne $hiddenWindow) { throw "The autostart window was not restored." }
    Write-Output "Starting with --hidden kept the window in the tray until activation."
} catch {
    Get-ChildItem $profile -Filter "*-errors.txt" | Get-Content
    throw
} finally {
    foreach ($process in $processes) {
        if (!$process.HasExited) {
            $process.Kill()
            $null = $process.WaitForExit(5000)
        }
    }
    $env:LETTERDESK_CONFIG_DIR = $savedConfig
    $env:LETTERDESK_SYNC_INTERVAL_SECONDS = $savedInterval
    Remove-Item -Recurse -Force $profile
}
