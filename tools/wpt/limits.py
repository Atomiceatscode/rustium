"""Keeps this process and its children in a Windows job: a memory limit for
each, and all of them end with this one. Does nothing on other systems."""
import ctypes
import sys


def limit(megabytes=1536):
    if sys.platform != "win32":
        return None
    from ctypes import wintypes as w

    class Basic(ctypes.Structure):
        _fields_ = [("process_time", ctypes.c_int64), ("job_time", ctypes.c_int64), ("flags", w.DWORD),
                    ("min_set", ctypes.c_size_t), ("max_set", ctypes.c_size_t), ("processes", w.DWORD),
                    ("affinity", ctypes.c_size_t), ("priority", w.DWORD), ("scheduling", w.DWORD)]

    class Extended(ctypes.Structure):
        _fields_ = [("basic", Basic), ("io", ctypes.c_uint64 * 6), ("process_memory", ctypes.c_size_t),
                    ("job_memory", ctypes.c_size_t), ("peak_process", ctypes.c_size_t), ("peak_job", ctypes.c_size_t)]

    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.CreateJobObjectW.restype = k.GetCurrentProcess.restype = w.HANDLE
    job, info = w.HANDLE(k.CreateJobObjectW(None, None)), Extended()
    info.basic.flags = 0x100 | 0x2000  # memory of each process; end with the job
    info.process_memory = megabytes << 20
    ok = k.SetInformationJobObject(job, 9, ctypes.byref(info), ctypes.sizeof(info))
    if not ok or not k.AssignProcessToJobObject(job, w.HANDLE(k.GetCurrentProcess())):
        print("no memory limit: error", ctypes.get_last_error(), file=sys.stderr)
    return job
