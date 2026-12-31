import ctypes, ctypes.wintypes as w, subprocess, time, os
k32 = ctypes.WinDLL("kernel32", use_last_error=True)
CREATE_SUSPENDED = 0x00000004
class STARTUPINFO(ctypes.Structure):
    _fields_ = [("cb", w.DWORD), ("lpReserved", w.LPWSTR), ("lpDesktop", w.LPWSTR),
                ("lpTitle", w.LPWSTR), ("dwX", w.DWORD), ("dwY", w.DWORD),
                ("dwXSize", w.DWORD), ("dwYSize", w.DWORD), ("dwXShow", w.DWORD),
                ("dwFlags", w.DWORD), ("wShowWindow", w.WORD), ("cbReserved2", w.WORD),
                ("lpReserved2", ctypes.POINTER(ctypes.c_ubyte)), ("hStdInput", w.HANDLE),
                ("hStdOutput", w.HANDLE), ("hStdError", w.HANDLE)]
class PROCESS_INFORMATION(ctypes.Structure):
    _fields_ = [("hProcess", w.HANDLE), ("hThread", w.HANDLE), ("dwProcessId", w.DWORD), ("dwThreadId", w.DWORD)]
si = STARTUPINFO(); si.cb = ctypes.sizeof(si)
pi = PROCESS_INFORMATION()
cmdline = ctypes.create_unicode_buffer("cmd.exe /c ping -n 30 127.0.0.1")
ok = k32.CreateProcessW(None, cmdline, None, None, False, CREATE_SUSPENDED, None, None, ctypes.byref(si), ctypes.byref(pi))
print("CreateProcess", ok, "err", ctypes.get_last_error(), "pid", pi.dwProcessId, "tid", pi.dwThreadId)
job = k32.CreateJobObjectW(None, None)
print("CreateJobObject", job, "err", ctypes.get_last_error())
info = JOBOBJECT_BASIC_LIMIT_INFORMATION()
info.LimitFlags = 0x00002000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
ok = k32.SetInformationJobObject(job, 2, ctypes.byref(info), ctypes.sizeof(info))  # JobObjectBasicLimitInformation=2
print("SetInformation(basic, before assign)", ok, "err", ctypes.get_last_error(), "size", ctypes.sizeof(info))
ok = k32.AssignProcessToJobObject(job, pi.hProcess)
print("Assign", ok, "err", ctypes.get_last_error())
r = k32.ResumeThread(pi.hThread)
print("ResumeThread", r, "err", ctypes.get_last_error())
time.sleep(0.5)
print("poll before close:", subprocess.run(["tasklist","/FI",f"PID eq {pi.dwProcessId}","/FO","CSV"],capture_output=True,text=True).stdout)
k32.CloseHandle(job)
time.sleep(0.5)
print("poll after close:", subprocess.run(["tasklist","/FI",f"PID eq {pi.dwProcessId}","/FO","CSV"],capture_output=True,text=True).stdout)
k32.CloseHandle(pi.hProcess); k32.CloseHandle(pi.hThread)
