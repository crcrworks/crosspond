//! Ending a run's whole process tree, not only the program it started.
//!
//! A program a plugin runs may start children that inherit its stdout/stderr
//! pipes (a shell, an interpreter, a batch shim, a daemonizing CLI). At a
//! timeout, killing only the direct child leaves those descendants holding the
//! pipes open, so the reader threads never see EOF and the run outlives its
//! timeout. Here the child is put in a tree that can be ended as a unit:
//! a process group on Unix, a Job Object on Windows.

use std::process::{Child, Command};

pub(super) struct ProcessTree {
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl ProcessTree {
    pub(super) fn new() -> Self {
        #[cfg(windows)]
        {
            use std::os::windows::io::{FromRawHandle, OwnedHandle};
            use windows_sys::Win32::System::JobObjects::{
                CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject,
            };
            // SAFETY: null security attributes create a non-inheritable, unnamed job.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            let job = if handle.is_null() {
                None
            } else {
                // SAFETY: CreateJobObjectW returned an owned, valid handle.
                let job = unsafe { OwnedHandle::from_raw_handle(handle) };
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                // SAFETY: the job and fixed-size information buffer are valid for the call.
                let set = unsafe {
                    SetInformationJobObject(
                        handle,
                        JobObjectExtendedLimitInformation,
                        (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                        std::mem::size_of_val(&limits) as u32,
                    )
                };
                (set != 0).then_some(job)
            };
            Self { job }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }

    /// Put `command` where [`Self::terminate`] can reach everything it starts.
    pub(super) fn configure(&self, command: &mut Command) {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Its own process group (pgid = its pid), so a timeout can signal
            // the group and not just the one process.
            command.process_group(0);
        }
        let _ = command;
    }

    /// Adopt a freshly spawned child. Best effort: if assignment fails the
    /// direct child is still killed and the bounded pipe wait still ends `run`.
    pub(super) fn adopt(&mut self, child: &Child) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
            let assigned = self.job.as_ref().is_some_and(|job| {
                // SAFETY: both handles are live for the call.
                (unsafe { AssignProcessToJobObject(job.as_raw_handle() as _, child.as_raw_handle() as _) }) != 0
            });
            if !assigned {
                self.job = None;
            }
        }
        let _ = child;
    }

    /// End the child and everything it started.
    pub(super) fn terminate(&self, child: &mut Child) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            if let Some(job) = &self.job {
                // SAFETY: the job handle is live; it owns the child's tree.
                if unsafe { TerminateJobObject(job.as_raw_handle() as _, 1) } != 0 {
                    return;
                }
            }
        }
        #[cfg(unix)]
        {
            let pid = child.id();
            if pid != 0 {
                // SAFETY: killpg on our own child's new process group; a group
                // that already emptied is ESRCH and harmless.
                unsafe {
                    libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
                }
            }
        }
        // Fallback (and direct-child kill when the group/job is unavailable).
        let _ = child.kill();
    }
}
