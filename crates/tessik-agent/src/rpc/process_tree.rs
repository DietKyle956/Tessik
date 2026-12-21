//! Child process wrapper that tears down the whole process tree.
//!
//! On Unix the child starts in its own process group, so a group kill reaches
//! descendants even after the direct child has exited. On Windows the child is
//! assigned to a Job Object configured to kill its processes when the handle is
//! terminated or closed.

use std::io;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};

use crate::rpc::connection::RpcChildHandle;

/// A spawned child whose descendants are killed together on teardown.
pub struct ProcessTreeChild {
    child: Option<Child>,
    status: Option<ExitStatus>,
    #[cfg(unix)]
    pgid: i32,
    #[cfg(windows)]
    job: isize,
}

impl ProcessTreeChild {
    /// Spawns `command` in a fresh process tree.
    pub fn spawn(mut command: Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
            let mut child = command.spawn()?;
            let Ok(pgid) = i32::try_from(child.id()) else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "child process id does not fit in a process group id",
                ));
            };
            Ok(Self {
                child: Some(child),
                status: None,
                pgid,
            })
        }
        #[cfg(windows)]
        {
            let mut child = command.spawn()?;
            match windows_job::create_and_assign(&child) {
                Ok(job) => Ok(Self {
                    child: Some(child),
                    status: None,
                    job,
                }),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(error)
                }
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let child = command.spawn()?;
            Ok(Self {
                child: Some(child),
                status: None,
            })
        }
    }

    /// Takes the child's piped stdin, if configured.
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.as_mut()?.stdin.take()
    }

    /// Takes the child's piped stdout, if configured.
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.as_mut()?.stdout.take()
    }

    /// Takes the child's piped stderr, if configured.
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.as_mut()?.stderr.take()
    }
}

impl RpcChildHandle for ProcessTreeChild {
    fn kill(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use nix::errno::Errno;
            use nix::sys::signal::{Signal, killpg};
            use nix::unistd::Pid;

            // The process group outlives the direct child, so the group kill is
            // authoritative for descendants even after the child was reaped.
            let error = match killpg(Pid::from_raw(self.pgid), Signal::SIGKILL) {
                Ok(()) | Err(Errno::ESRCH) => None,
                Err(errno) => Some(io::Error::from(errno)),
            };
            if let Some(child) = self.child.as_mut() {
                // Best-effort direct fallback; a reaped child can refuse it.
                let _ = child.kill();
            }
            match error {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
        #[cfg(windows)]
        {
            windows_job::terminate(self.job, self.child.as_mut())
        }
        #[cfg(not(any(unix, windows)))]
        {
            match self.child.as_mut() {
                Some(child) => child.kill(),
                None => Ok(()),
            }
        }
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        match child.try_wait()? {
            Some(status) => {
                self.status = Some(status);
                Ok(Some(status))
            }
            None => Ok(None),
        }
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        let Some(child) = self.child.as_mut() else {
            return Err(io::Error::other("child process already reaped"));
        };
        let status = child.wait()?;
        self.status = Some(status);
        Ok(status)
    }
}

impl Drop for ProcessTreeChild {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use nix::sys::signal::{Signal, killpg};
            use nix::unistd::Pid;
            let _ = killpg(Pid::from_raw(self.pgid), Signal::SIGKILL);
        }
        #[cfg(windows)]
        {
            windows_job::close(self.job);
            self.job = 0;
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_job {
    use std::ffi::c_void;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    pub(super) fn create_and_assign(child: &Child) -> io::Result<isize> {
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        let assigned = if configured != 0 {
            let process_handle: HANDLE = child.as_raw_handle().cast();
            unsafe { AssignProcessToJobObject(job, process_handle) }
        } else {
            0
        };
        if configured == 0 || assigned == 0 {
            let error = io::Error::last_os_error();
            unsafe {
                CloseHandle(job);
            }
            return Err(error);
        }
        Ok(job as isize)
    }

    pub(super) fn terminate(job: isize, child: Option<&mut Child>) -> io::Result<()> {
        let mut error = None;
        if job != 0 {
            let terminated = unsafe { TerminateJobObject(job as HANDLE, 1) };
            if terminated == 0 {
                error = Some(io::Error::last_os_error());
            }
        }
        if let Some(child) = child {
            // Best-effort direct fallback; a reaped child can refuse it.
            if let Err(child_error) = child.kill()
                && job == 0
                && error.is_none()
                && child_error.kind() != io::ErrorKind::InvalidInput
            {
                error = Some(child_error);
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(super) fn close(job: isize) {
        if job != 0 {
            unsafe {
                CloseHandle(job as HANDLE);
            }
        }
    }
}
