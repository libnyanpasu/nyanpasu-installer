# Loaded only by guest.ps1 after its WDAGUtilityAccount/mapping checks.
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
public static class WindowProbe {
    public struct RECT { public int Left, Top, Right, Bottom; }
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc fn, IntPtr param);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    public static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, p) => { uint owner; GetWindowThreadProcessId(h, out owner);
            RECT r; GetClientRect(h, out r);
            if (owner == pid && IsWindowVisible(h) && r.Right >= 400 && r.Bottom >= 100) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static FileStream Locked;
    public static Task LockDuringExtraction(string install) {
        return Task.Run(() => {
            var deadline = DateTime.UtcNow.AddSeconds(60);
            while (DateTime.UtcNow < deadline) {
                foreach (var work in Directory.GetDirectories(install, ".nyanpasu-txn-*")) {
                    if (Directory.Exists(Path.Combine(work, "staging"))) {
                        Locked = new FileStream(Path.Combine(install, "resources", "sub", "settings.txt"), FileMode.Open, FileAccess.Read, FileShare.None);
                        return;
                    }
                }
                Thread.Sleep(1);
            }
            throw new Exception("No staging directory for failure injection");
        });
    }
}
'@
[WindowProbe]::SetProcessDPIAware() | Out-Null
function Wait-Condition([scriptblock]$Condition, [string]$Description) {
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    while (-not (& $Condition)) {
        if ([DateTime]::UtcNow -gt $deadline) { throw "Timed out: $Description" }
        Start-Sleep -Milliseconds 20
    }
}
function Wait-Window($Process) {
    $script:window = [IntPtr]::Zero
    Wait-Condition { $script:window = [WindowProbe]::Find($Process.Id); $script:window -ne [IntPtr]::Zero } 'visible installer window'
    return $script:window
}
function Click-Client([IntPtr]$Handle, [int]$X, [int]$Y) {
    $r = New-Object WindowProbe+RECT
    [WindowProbe]::GetClientRect($Handle, [ref]$r) | Out-Null
    # Layout is 640x480 logical pixels; scale client coordinates for the guest DPI.
    $point = [IntPtr](([int]($Y * $r.Bottom / 480) -shl 16) -bor [int]($X * $r.Right / 640))
    [WindowProbe]::PostMessage($Handle, 0x200, [IntPtr]::Zero, $point) | Out-Null
    [WindowProbe]::PostMessage($Handle, 0x201, [IntPtr]1, $point) | Out-Null
    [WindowProbe]::PostMessage($Handle, 0x202, [IntPtr]::Zero, $point) | Out-Null
}
function Shot([IntPtr]$Handle, [string]$Name, [int]$SettleMs = 150) {
    Start-Sleep -Milliseconds $SettleMs
    for ($attempt=0; $attempt -lt 100; $attempt++) {
        $r = New-Object WindowProbe+RECT
        [WindowProbe]::GetClientRect($Handle, [ref]$r) | Out-Null
        if ($r.Right -le 0 -or $r.Bottom -le 0) { throw "No client area for $Name" }
        $bitmap = New-Object Drawing.Bitmap $r.Right, $r.Bottom
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $dc = $graphics.GetHdc()
        try {
            # PW_CLIENTONLY | PW_RENDERFULLCONTENT; no CopyFromScreen/occlusion dependence.
            if (-not [WindowProbe]::PrintWindow($Handle, $dc, 3)) { throw "PrintWindow failed: $Name" }
        } finally { $graphics.ReleaseHdc($dc); $graphics.Dispose() }
        try {
            $colors = @{}
            for ($y=10; $y -lt $r.Bottom; $y+=15) { for ($x=10; $x -lt $r.Right; $x+=15) { $colors[$bitmap.GetPixel($x,$y).ToArgb()] = $true } }
            if ($colors.Count -ge 5) {
                $bitmap.Save("C:\e2e-output\$Name.png")
                Write-Output "PrintWindow $Name $($r.Right)x$($r.Bottom), sampled colors=$($colors.Count)"
                return
            }
        } finally { $bitmap.Dispose() }
        Start-Sleep -Milliseconds 16
    }
    throw "No nonblank first frame: $Name"
}
