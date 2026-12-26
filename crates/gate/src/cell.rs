//! Starting a process that cannot do harm: Windows calls it an app container.
//! It has no network, sees none of the user's files, and starts nothing.

use std::ffi::c_void;
use std::fs::File;
use std::sync::OnceLock;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use windows::core::{Result, HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, SetHandleInformation, ERROR_ACCESS_DENIED, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_W};
use windows::Win32::Security::Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName};
use windows::Win32::Security::{GetSecurityDescriptorDacl, GetTokenInformation, SetTokenInformation, TokenDefaultDacl, TokenUser, SECURITY_ATTRIBUTES, TOKEN_ADJUST_DEFAULT, TOKEN_DEFAULT_DACL, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Security::{FreeSid, ACE_FLAGS, ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_CAPABILITIES};
use windows::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::*;

/// What the processes are called for the system.
const NAME: &str = "rustium.page";

/// A process that was started, with the ways from and to it. It ends when this
/// is dropped.
pub struct Started {
    pub from: File,
    pub to: File,
    process: HANDLE,
    job: HANDLE,
}
// SAFETY: handles may be used by any thread.
unsafe impl Send for Started {}
// SAFETY: see above.
unsafe impl Sync for Started {}
impl Started {
    pub fn id(&self) -> u32 {
        // SAFETY: the handle is open for as long as `self` lives.
        unsafe { GetProcessId(self.process) }
    }
    /// Waits for its end, and returns its exit code.
    pub fn wait(&self) -> u32 {
        let mut code = 1;
        // SAFETY: the handle is open for as long as `self` lives.
        unsafe {
            if WaitForSingleObject(self.process, INFINITE) == WAIT_OBJECT_0 {
                let _ = GetExitCodeProcess(self.process, &mut code);
            }
        }
        code
    }
    /// The two files for a `Gate`.
    pub fn ways(&self) -> std::io::Result<(File, File)> {
        Ok((self.from.try_clone()?, self.to.try_clone()?))
    }
}
impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: both are ours, and nobody uses them any more. Closing the
        // job ends the process.
        unsafe {
            let _ = CloseHandle(self.process);
            let _ = CloseHandle(self.job);
        }
    }
}

/// The ways from and to whoever started this process, as `start` has named
/// them in its arguments.
pub fn joined(names: &str) -> Option<(File, File)> {
    let (from, to) = names.split_once(',')?;
    let file = |n: &str| Some(n.parse::<usize>().ok().filter(|n| *n != 0)? as *mut c_void);
    let (from, to) = (file(from)?, file(to)?);
    // SAFETY: whoever starts us with this argument gives us these handles.
    Some(unsafe { (File::from_raw_handle(from), File::from_raw_handle(to)) })
}

/// Starts this program once more, shut in. The arguments are followed by one
/// for `joined`, `--FLAG=FROM,TO`.
pub fn start(args: &[String], flag: &str) -> Result<Started> {
    let program = std::env::current_exe()?;
    // SAFETY: a name goes in and an ID comes out, which is freed below.
    let sid = unsafe {
        let _ = CreateAppContainerProfile(&HSTRING::from(NAME), &HSTRING::from("Rustium"), &HSTRING::from("Pages of the Rustium browser"), None);
        DeriveAppContainerSidFromAppContainerName(&HSTRING::from(NAME))?
    };
    let path = program.to_string_lossy().into_owned();
    let mut r = spawn(&path, args, flag, sid);
    // It has to be able to read the program itself.
    if r.as_ref().is_err_and(|e| e.code() == ERROR_ACCESS_DENIED.to_hresult()) && let_in(&path, sid).is_ok() {
        r = spawn(&path, args, flag, sid);
    }
    // SAFETY: nothing refers to it any more.
    unsafe { FreeSid(sid) };
    r
}

/// Allows the processes to read a file.
fn let_in(path: &str, sid: PSID) -> Result<()> {
    let path = HSTRING::from(path);
    let (mut old, mut new, mut whole) = (std::ptr::null_mut::<ACL>(), std::ptr::null_mut::<ACL>(), PSECURITY_DESCRIPTOR::default());
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: (FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).0,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: ACE_FLAGS(0),
        Trustee: TRUSTEE_W { TrusteeForm: TRUSTEE_IS_SID, ptstrName: PWSTR(sid.0 as *mut u16), ..Default::default() },
    };
    // SAFETY: all pointers are to variables of this function, or to what the
    // system has put there. Its two lists stay allocated: this happens once.
    unsafe {
        GetNamedSecurityInfoW(&path, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(&mut old), None, &mut whole).ok()?;
        SetEntriesInAclW(Some(&[access]), Some(old), &mut new).ok()?;
        SetNamedSecurityInfoW(&path, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(new), None).ok()
    }
}

/// A lock for the process and its threads that opens to the user and the
/// system but not to other processes in the container, which would otherwise be
/// able to reach into it.
fn private() -> Result<PSECURITY_DESCRIPTOR> {
    // SAFETY: the buffer is as long as the system wants it and aligned, what
    // it points to is in it, and the lock stays allocated: it is made once.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut user = [0u64; 32];
        let r = GetTokenInformation(token, TokenUser, Some(user.as_mut_ptr().cast()), size_of_val(&user) as u32, &mut 0);
        let _ = CloseHandle(token);
        r?;
        let mut name = PWSTR::null();
        ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut name)?;
        let text = format!("D:P(A;;GA;;;SY)(A;;GA;;;{})", name.to_string().unwrap_or_default());
        let mut lock = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(text), 1, &mut lock, None)?;
        Ok(lock)
    }
}
/// Has what a process makes, such as its other threads, locked like that.
fn lock_up(process: HANDLE, lock: PSECURITY_DESCRIPTOR) -> Result<()> {
    // SAFETY: the list of the lock lives as long as it, which is for ever.
    unsafe {
        let (mut there, mut list) = (false.into(), TOKEN_DEFAULT_DACL::default());
        GetSecurityDescriptorDacl(lock, &mut there, &mut list.DefaultDacl, &mut false.into())?;
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_ADJUST_DEFAULT, &mut token)?;
        let r = SetTokenInformation(token, TokenDefaultDacl, (&raw const list).cast(), size_of_val(&list) as u32);
        let _ = CloseHandle(token);
        r
    }
}

/// A pipe, whose first or second end the new process gets.
fn pipe(give_second: bool) -> Result<(File, File)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: makes two handles, which are owned from here on.
    unsafe {
        CreatePipe(&mut read, &mut write, None, 1 << 16)?;
        let ends = (File::from_raw_handle(read.0), File::from_raw_handle(write.0));
        SetHandleInformation(if give_second { write } else { read }, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
        Ok(ends)
    }
}

/// An argument as programs take it apart again.
fn quoted(a: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in a.chars() {
        if c == '"' {
            out.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out + "\""
}

// What the process may not do (see `UpdateProcThreadAttribute`): run data as
// code, load libraries from the network or from places that programs like it
// can write to, load fonts from files, or have other programs hook into it.
static MITIGATIONS: u64 = 1 | 1 << 8 | 1 << 12 | 1 << 16 | 1 << 20 | 1 << 32 | 1 << 48 | 1 << 52 | 1 << 56;
static NO_CHILDREN: u32 = 1;

fn spawn(program: &str, args: &[String], flag: &str, sid: PSID) -> Result<Started> {
    let (from, their_out) = pipe(true)?;
    let (their_in, to) = pipe(false)?;
    let mut line = quoted(program);
    for a in args.iter().chain([&format!("--{flag}={},{}", their_in.as_raw_handle() as usize, their_out.as_raw_handle() as usize)]) {
        line.push(' ');
        line += &quoted(a);
    }
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let mut handles = vec![HANDLE(their_in.as_raw_handle()), HANDLE(their_out.as_raw_handle())];
    let caps = SECURITY_CAPABILITIES { AppContainerSid: sid, ..Default::default() };
    // SAFETY: everything that the list of attributes points to lives until the
    // process has been made; its size is what the system asks for.
    unsafe {
        let std = |which| GetStdHandle(which).ok().filter(|h| !h.is_invalid() && *h != INVALID_HANDLE_VALUE);
        let (out, err) = (std(STD_OUTPUT_HANDLE), std(STD_ERROR_HANDLE));
        for h in [out, err].into_iter().flatten() {
            if !handles.contains(&h) && SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT).is_ok() {
                handles.push(h);
            }
        }
        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 4, None, &mut size);
        let mut room = vec![0u64; size.div_ceil(8)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 4, None, &mut size)?;
        let set = |what: u32, value: *const c_void, size: usize| UpdateProcThreadAttribute(list, 0, what as usize, Some(value), size, None, None);
        set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, (&raw const caps).cast(), size_of_val(&caps))?;
        set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles.as_ptr().cast(), size_of_val(&handles[..]))?;
        set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, (&raw const MITIGATIONS).cast(), 8)?;
        set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, (&raw const NO_CHILDREN).cast(), 4)?;
        let mut how = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
        how.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        if out.is_some() || err.is_some() {
            how.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            (how.StartupInfo.hStdOutput, how.StartupInfo.hStdError) = (out.unwrap_or_default(), err.unwrap_or_default());
        }
        let mut made = PROCESS_INFORMATION::default();
        static LOCK: OnceLock<usize> = OnceLock::new();
        let lock = match LOCK.get() {
            Some(l) => *l,
            None => *LOCK.get_or_init({
                let l = private()?.0 as usize;
                move || l
            }),
        };
        let locked = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: lock as *mut c_void, bInheritHandle: false.into() };
        let r = CreateProcessW(None, Some(PWSTR(line.as_mut_ptr())), Some(&locked), Some(&locked), true, EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED, None, None, &how.StartupInfo, &mut made);
        DeleteProcThreadAttributeList(list);
        r?;
        // It ends with us, whatever happens.
        let job = CreateJobObjectW(None, None)?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        let held = SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32)
            .and_then(|_| AssignProcessToJobObject(job, made.hProcess))
            .and_then(|_| lock_up(made.hProcess, PSECURITY_DESCRIPTOR(lock as *mut c_void)));
        if held.is_ok() {
            ResumeThread(made.hThread);
        } else {
            let _ = TerminateProcess(made.hProcess, 1);
        }
        let _ = CloseHandle(made.hThread);
        let s = Started { from, to, process: made.hProcess, job };
        held.map(|_| s)
    }
}

#[cfg(test)]
mod tests {
    use super::quoted;

    #[test]
    fn arguments() {
        assert_eq!(quoted(r#"a "b" c\"#), r#""a \"b\" c\\""#);
        assert_eq!(quoted(r#"\\"x"#), r#""\\\\\"x""#);
    }
}
