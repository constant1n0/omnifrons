//! Windows Job Object containment (`docs/spike-log.md` § Windows Job
//! Objects): one job per supervised child, created before the spawn, the
//! child assigned to it right after, with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! so the OS kills every process in the job when the last handle to it
//! closes -- on `Stop`, when the supervisor drops the entry, and when this
//! process crashes (the kernel closes its handles then).
//!
//! No breakaway is allowed: neither `JOB_OBJECT_LIMIT_BREAKAWAY_OK` nor
//! `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK` is set, and the supervisor never
//! passes `CREATE_BREAKAWAY_FROM_JOB`, so a descendant cannot leave the job.
//!
//! A Job Object is containment, not a sandbox and not authorization
//! (`docs/threat-model.md`): it bounds which processes a run leaves behind,
//! nothing about what they may do while they run.
//!
//! This module holds the Windows build's only `unsafe` code (the third
//! explicit `#[allow(unsafe_code)]` of this crate, on its `mod job`
//! declaration, after `pty.rs` and `demo.rs`), because every Win32 call is `unsafe fn`. Each block carries
//! its `SAFETY` comment, and the unsafety does not leave this file: [`Job`]
//! is a safe RAII type.

use std::io;
use std::mem;
use std::os::windows::io::RawHandle;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};

/// `size_of::<T>()` as the `u32` the job APIs take. Every record passed here
/// is far below `u32::MAX`; a value that did not fit would be refused by the
/// OS as a wrong size, never read past.
fn size_u32<T>() -> u32 {
    u32::try_from(mem::size_of::<T>()).unwrap_or(u32::MAX)
}

/// An owned Job Object handle, closed on drop.
///
/// Closing the last handle kills every process still in the job
/// (`KILL_ON_JOB_CLOSE`), so dropping a `Job` is itself a termination of the
/// tree it contains.
pub(crate) struct Job {
    handle: HANDLE,
    /// Set when the child exited before it could be assigned to this job
    /// (`windows::contain`): the job then holds nothing, yet it proves
    /// nothing about what that child may have started before it exited.
    unproven: AtomicBool,
}

// SAFETY: a Job Object handle is a kernel object reference, usable from any
// thread; every call this type makes on it is thread-safe in the kernel, and
// the handle is closed exactly once, by `Drop`. The raw pointer type is the
// only reason these are not derived.
unsafe impl Send for Job {}
// SAFETY: as above; `&self` methods only pass the handle to thread-safe
// kernel calls and never mutate it.
unsafe impl Sync for Job {}

impl Job {
    /// Create an unnamed job that kills its members when its last handle
    /// closes.
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: both arguments are null (default security, no name), which
        // `CreateJobObjectW` documents as valid; the returned handle is
        // checked below before it is used.
        let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // From here `Drop` closes the handle on every early return.
        let job = Self {
            handle,
            unproven: AtomicBool::new(false),
        };

        // SAFETY: an all-zero `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a
        // valid value (integers and a plain struct of integers).
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job.handle` is the live job created above; the pointer
        // and length describe `info`, which outlives the call.
        let ok = unsafe {
            SetInformationJobObject(
                job.handle,
                JobObjectExtendedLimitInformation,
                ptr::addr_of!(info).cast(),
                size_u32::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Record that the child left before it was assigned: this job cannot
    /// vouch for its descendants, so the run's verdict is never a clean exit.
    pub(crate) fn mark_unproven(&self) {
        self.unproven.store(true, Ordering::Release);
    }

    /// Whether [`mark_unproven`](Self::mark_unproven) was called.
    pub(crate) fn is_unproven(&self) -> bool {
        self.unproven.load(Ordering::Acquire)
    }

    /// Put the process `process` (a handle with `PROCESS_SET_QUOTA` and
    /// `PROCESS_TERMINATE` access, as the one `std`/Tokio keep for a child
    /// they spawned) in this job. Its later descendants join it.
    pub(crate) fn assign(&self, process: RawHandle) -> io::Result<()> {
        // SAFETY: `self.handle` is a live job; `process` is a handle the
        // caller holds open for the duration of the call.
        let ok = unsafe { AssignProcessToJobObject(self.handle, process) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Terminate every process in the job at once, each with `exit_code`.
    pub(crate) fn terminate(&self, exit_code: u32) -> io::Result<()> {
        // SAFETY: `self.handle` is a live job.
        let ok = unsafe { TerminateJobObject(self.handle, exit_code) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// How many processes the job still holds (`ActiveProcesses`).
    pub(crate) fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: an all-zero accounting record is a valid value (integers).
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { mem::zeroed() };
        // SAFETY: `self.handle` is a live job; the pointer and length
        // describe `info`, which outlives the call; a null return-length
        // pointer is documented as allowed.
        let ok = unsafe {
            QueryInformationJobObject(
                self.handle,
                JobObjectBasicAccountingInformation,
                ptr::addr_of_mut!(info).cast(),
                size_u32::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>(),
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(info.ActiveProcesses)
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is live and owned by this value, and this is
        // the only place it is closed. A failure is not actionable here.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}
