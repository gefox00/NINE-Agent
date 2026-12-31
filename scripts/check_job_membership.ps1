Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class J {
    [DllImport("kernel32.dll", SetLastError=true)]
    public static extern bool IsProcessInJob(IntPtr h, IntPtr j, out bool r);
}
'@
$r = $false
$ok = [J]::IsProcessInJob([IntPtr]::new(-1), [IntPtr]::Zero, [ref]$r)
Write-Output "IsProcessInJob ok=$ok in_job=$r err=$([System.Runtime.InteropServices.Marshal]::GetLastWin32Error())"
