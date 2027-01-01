//! Job objects, and starting processes in and out of them.

#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED,
    GetCurrentProcess, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    ResumeThread, THREAD_SUSPEND_RESUME, TerminateProcess, WaitForSingleObject,
};

/// What a killed process ends with.
const KILLED: u32 = 1;

/// The size of `T` as Windows wants it.
fn size<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or(u32::MAX)
}

/// A job object: the processes in it, and every one they start.
#[derive(Debug)]
pub(super) struct Job(OwnedHandle);

impl Job {
    fn new(limits: JOB_OBJECT_LIMIT) -> io::Result<Self> {
        // SAFETY: no name and no security attributes, so no child inherits the handle (one that did
        // would keep the job open). A handle that is not null is open and ours to close.
        let job = unsafe {
            let handle = CreateJobObjectW(null(), null());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            Self(OwnedHandle::from_raw_handle(handle))
        };
        job.limit(limits)?;
        Ok(job)
    }

    fn limit(&self, limits: JOB_OBJECT_LIMIT) -> io::Result<()> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = limits;
        // SAFETY: the handle is open, and `info` is the structure this class takes, of that size.
        let set = unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(),
            )
        };
        done(set)
    }

    /// Put the suspended process `pid` in a job of its own and let it run.
    pub(super) fn adopt(pid: u32) -> io::Result<Self> {
        let process = open(pid)?;
        let adopted = Self::new(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE).and_then(|job| {
            job.assign(&process)?;
            resume(pid)?;
            Ok(job)
        });
        if adopted.is_err() {
            // SAFETY: the handle is open and may terminate. Suspended, it would stay for ever.
            unsafe { TerminateProcess(process.as_raw_handle(), KILLED) };
        }
        adopted
    }

    pub(super) fn adopt_running(pid: u32) -> io::Result<Self> {
        let job = Self::new(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        job.assign(&open(pid)?)?;
        Ok(job)
    }

    fn assign(&self, process: &OwnedHandle) -> io::Result<()> {
        // SAFETY: both handles are open.
        done(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) })
    }

    pub(super) fn is_alive(&self) -> bool {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the handle is open, and `info` is the structure this class fills, of that size.
        let read = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>(),
                std::ptr::null_mut(),
            )
        };
        read != 0 && info.ActiveProcesses > 0
    }

    pub(super) fn members(&self) -> Vec<(u32, Option<String>)> {
        /// `JOBOBJECT_BASIC_PROCESS_ID_LIST` with room for a terminal's worth of processes.
        #[repr(C)]
        struct Ids {
            assigned: u32,
            listed: u32,
            ids: [usize; 256],
        }
        let mut found = Ids {
            assigned: 0,
            listed: 0,
            ids: [0; 256],
        };
        // SAFETY: the handle is open, and `found` is laid out as this class fills it, of that size.
        // With more processes than fit the call fails, having filled in the first ones.
        unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicProcessIdList,
                (&raw mut found).cast(),
                size::<Ids>(),
                std::ptr::null_mut(),
            )
        };
        let listed = usize::try_from(found.listed).unwrap_or(0);
        found
            .ids
            .iter()
            .take(listed)
            .filter_map(|id| u32::try_from(*id).ok())
            .map(|pid| (pid, name(pid)))
            .collect()
    }

    pub(super) fn kill(&self) {
        // SAFETY: the handle is open. An empty job is fine.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), KILLED) };
    }

    pub(super) fn let_go(self) {
        // A failure leaves the limit, and closing the job then ends what is in it.
        let _ = self.limit(0);
    }
}

fn done(result: windows_sys::core::BOOL) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The process `pid`, to be put in a job or ended.
fn open(pid: u32) -> io::Result<OwnedHandle> {
    // SAFETY: plain values in; a handle that is not null is open and ours to close.
    unsafe {
        let handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(OwnedHandle::from_raw_handle(handle))
        }
    }
}

/// The name of the program `pid` runs, without its ending.
fn name(pid: u32) -> Option<String> {
    let mut path = [0_u16; 1024];
    let mut length = u32::try_from(path.len()).ok()?;
    // SAFETY: plain values in; a handle that is not null is open and ours to close. `path` has room
    // for `length` units, and the call says how many it wrote.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let process = OwnedHandle::from_raw_handle(handle);
        let into = path.as_mut_ptr();
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, into, &raw mut length) == 0 {
            return None;
        }
    }
    let path = OsString::from_wide(path.get(..usize::try_from(length).ok()?)?);
    crate::program::name_of(&PathBuf::from(path)).map(str::to_owned)
}

/// Let the threads of `pid`, started suspended, run. Neither std nor tokio hands out the first
/// thread of a tokio child, so it is looked up.
fn resume(pid: u32) -> io::Result<()> {
    // SAFETY: plain values in; a valid handle is open and ours to close.
    let threads = unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(handle)
    };
    let mut entry = THREADENTRY32 {
        dwSize: size::<THREADENTRY32>(),
        ..THREADENTRY32::default()
    };
    let mut resumed = false;
    // SAFETY: the handle is open, and `entry` says its own size.
    let mut more = unsafe { Thread32First(threads.as_raw_handle(), &raw mut entry) };
    while more != 0 {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: plain values in; a handle that is not null is open and ours to close.
            unsafe {
                let handle = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !handle.is_null() {
                    let thread = OwnedHandle::from_raw_handle(handle);
                    resumed |= ResumeThread(thread.as_raw_handle()) != u32::MAX;
                }
            }
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(threads.as_raw_handle(), &raw mut entry) };
    }
    if resumed {
        Ok(())
    } else {
        Err(io::Error::other(
            "the new process has no thread that can run",
        ))
    }
}

/// Start `command` suspended, for [`Job::adopt`], with a console of its own that is never shown: a
/// Ctrl-C where this process runs is not for it, and no window pops up.
pub(super) fn prepare_tree(command: &mut Command) {
    command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
}

pub(super) fn hide_console(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

/// The job this process put itself in. Closed by the system when the process ends.
static CONTAINER: OnceLock<Job> = OnceLock::new();

pub(super) fn is_contained() -> bool {
    CONTAINER.get().is_some()
}

pub(super) fn contain() -> io::Result<()> {
    if is_contained() {
        return Ok(());
    }
    let job = Job::new(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK)?;
    // SAFETY: the handle is open; this process's own handle needs no closing.
    done(unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), GetCurrentProcess()) })?;
    // Dropping a second one would end this process, so it is never made by two threads at once.
    if let Err(second) = CONTAINER.set(job) {
        second.let_go();
    }
    Ok(())
}

/// Give `command` a console of its own, never shown: one that shares this one's ends when its
/// window is closed. And keep this process's input and output out of it: Windows hands a child
/// every handle marked so, and a program that reads our output to its end would wait for the
/// child too. With `breakaway` it is not part of this process's [`contain`] job.
pub(super) fn prepare_detached(command: &mut Command, breakaway: bool) {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: takes a handle by its number, and changes only whether children get it. A
        // missing one makes the second call fail, which leaves nothing to keep.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
    let breakaway = if breakaway {
        CREATE_BREAKAWAY_FROM_JOB
    } else {
        0
    };
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | breakaway);
}

/// Ask the program `pid` to close as its window's cross does. `false` when it has no window or
/// cannot be asked.
#[must_use]
pub fn close_politely(pid: u32) -> bool {
    taskkill(&["/PID", &pid.to_string()])
}

/// End `pid` and everything it started that is still its child, for a process that is in no
/// [`super::Tree`] because it is to outlive this one.
pub fn kill_with_children(pid: u32) {
    let _ = taskkill(&["/F", "/T", "/PID", &pid.to_string()]);
}

fn taskkill(args: &[&str]) -> bool {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Command::new(PathBuf::from(system).join(r"System32\taskkill.exe"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|status| status.success())
}

/// A process of this user, watched for its end. Its id cannot go to another one meanwhile.
#[derive(Debug)]
pub struct Watched(OwnedHandle);

impl Watched {
    /// `None` when there is no process `pid`, or it may not be watched.
    #[must_use]
    pub fn new(pid: u32) -> Option<Self> {
        // SAFETY: plain values in; a handle that is not null is open and ours to close.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            (!handle.is_null()).then(|| Self(OwnedHandle::from_raw_handle(handle)))
        }
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        // SAFETY: the handle is open. Zero: look, do not wait.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
}
