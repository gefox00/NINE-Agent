Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class J {
    [DllImport("kernel32.dll", SetLastError=true)] public static extern IntPtr CreateJobObjectW(IntPtr a, string n);
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool SetInformationJobObject(IntPtr j, int cls, IntPtr info, uint len);
    [DllImport("kernel32.dll", SetLastError=true)] public static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool AssignProcessToJobObject(IntPtr j, IntPtr p);
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll", SetLastError=true)] public static extern bool IsProcessInJob(IntPtr h, IntPtr j, out bool r);
    [StructLayout(LayoutKind.Sequential)] public struct BasicLimitInformation {
        public long PerProcessUserTimeLimit; public long PerJobUserTimeLimit;
        public uint LimitFlags; public uint MinimumWorkingSetSize; public uint MaximumWorkingSetSize;
        public uint ActiveProcessLimit; public IntPtr AffinityMask; public uint PriorityClass; public uint SchedulingClass;
    }
    [StructLayout(LayoutKind.Sequential)] public struct ExtendedLimitInformation {
        public BasicLimitInformation BasicLimitInformation;
        public long IoRateControlInformation;
        public IntPtr ProcessMemoryLimit; public IntPtr JobMemoryLimit; public IntPtr PeakProcessMemoryUsed; public IntPtr PeakJobMemoryUsed;
        public uint CurrentProcessUsed; public uint CurrentJobUsed;
        public IntPtr IoRateControlInformation2;
    }
}
'@
$job = [J]::CreateJobObjectW([IntPtr]::Zero, $null)
Write-Output "job=$job err=$([System.Runtime.InteropServices.Marshal]::GetLastWin32Error())"
$info = New-Object J+ExtendedLimitInformation
$info.BasicLimitInformation.LimitFlags = 0x2000
$ptr = [System.Runtime.InteropServices.Marshal]::AllocHGlobal([System.Runtime.InteropServices.Marshal]::SizeOf($info))
[System.Runtime.InteropServices.Marshal]::StructureToPtr($info, $ptr, $false)
$ok = [J]::SetInformationJobObject($job, 9, $ptr, [uint32][System.Runtime.InteropServices.Marshal]::SizeOf($info))
Write-Output "SetInfo ok=$ok err=$([System.Runtime.InteropServices.Marshal]::GetLastWin32Error())"
$p = Start-Process -NoNewWindow -PassThru -FilePath cmd.exe -ArgumentList '/c','ping -n 30 127.0.0.1'
Start-Sleep -Milliseconds 500
$h = [J]::OpenProcess(0x0200, $false, $p.Id)
Write-Output "OpenProcess h=$h err=$([System.Runtime.InteropServices.Marshal]::GetLastWin32Error())"
$ok = [J]::AssignProcessToJobObject($job, $h)
Write-Output "Assign ok=$ok err=$([System.Runtime.InteropServices.Marshal]::GetLastWin32Error())"
$r=$false; [J]::IsProcessInJob($h, [IntPtr]::Zero, [ref]$r) | Out-Null; Write-Output "in_job=$r"
[J]::CloseHandle($h)
[J]::CloseHandle($job)
Start-Sleep -Milliseconds 500
Write-Output "after close, ping alive: $([bool](Get-Process ping -ErrorAction SilentlyContinue))"
