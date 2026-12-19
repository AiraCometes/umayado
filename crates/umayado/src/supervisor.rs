//! The host side of the worker process.
//!
//! One supervisor owns one worker process. The worker gets two anonymous
//! pipes: commands from the host and events back to the host. Its standard
//! handles go to `NUL`, so stray output from a library cannot corrupt the
//! event stream. The process is placed in a job object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so dropping the supervisor kills any
//! worker that is still alive.

use std::io;
use std::path::Path;

use umayado_ui_model::protocol::{HostCommand, WorkerEvent};

/// A running worker process and the pipes its host talks to it over.
pub struct WorkerSupervisor {
    #[cfg(windows)]
    inner: win::Supervisor,
}

impl WorkerSupervisor {
    /// Starts `worker_exe` as a supervised worker.
    ///
    /// `on_event` is called from the reader thread for every event the worker
    /// sends. `on_exit` is called once after the last event, with the worker's
    /// exit code when it is available.
    ///
    /// # Errors
    ///
    /// Returns an error when the worker cannot be started or its pipes cannot
    /// be created. On non-Windows targets worker pipes are unsupported.
    pub fn spawn(
        worker_exe: &Path,
        on_event: impl Fn(WorkerEvent) + Send + 'static,
        on_exit: impl Fn(Option<i32>) + Send + 'static,
    ) -> io::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: win::Supervisor::spawn(worker_exe, Box::new(on_event), Box::new(on_exit))?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (worker_exe, on_event, on_exit);
            Err(unsupported())
        }
    }

    /// Sends one command to the worker.
    ///
    /// # Errors
    ///
    /// Returns an error when the command cannot be framed or written to the
    /// command pipe.
    pub fn send(&self, command: &HostCommand) -> io::Result<()> {
        #[cfg(windows)]
        {
            self.inner.send(command)
        }
        #[cfg(not(windows))]
        {
            let _ = command;
            Err(unsupported())
        }
    }

    /// Terminates the worker and everything in its job object.
    ///
    /// # Errors
    ///
    /// Returns an error when the job object cannot be terminated.
    pub fn force_kill(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            self.inner.force_kill()
        }
        #[cfg(not(windows))]
        {
            Err(unsupported())
        }
    }
}

impl Drop for WorkerSupervisor {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.inner.close();
    }
}

/// Takes ownership of the two pipe handles the worker inherited.
///
/// # Errors
///
/// Returns an error when either handle is not a valid handle, or on
/// non-Windows targets.
pub fn adopt_worker_pipes(
    command_handle: usize,
    event_handle: usize,
) -> io::Result<(std::fs::File, std::fs::File)> {
    #[cfg(windows)]
    {
        let commands = win::adopt_handle(command_handle)?;
        let events = win::adopt_handle(event_handle)?;
        Ok((commands, events))
    }
    #[cfg(not(windows))]
    {
        let _ = (command_handle, event_handle);
        Err(unsupported())
    }
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "worker pipes are only supported on Windows",
    )
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::mem::{size_of, size_of_val};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::sync::Mutex;
    use std::thread;

    use umayado_ui_model::protocol::{FrameDecoder, HostCommand, WorkerEvent, encode_frame};
    use windows::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS,
        INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0,
    };
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
        WaitForSingleObject,
    };
    use windows::core::{BOOL, PCWSTR, PWSTR};

    const FORCE_KILL_CODE: u32 = 0xDEAD;

    pub(super) struct Supervisor {
        commands: Mutex<File>,
        job: Option<OwnedHandle>,
    }

    impl Supervisor {
        pub(super) fn spawn(
            worker_exe: &Path,
            on_event: Box<dyn Fn(WorkerEvent) + Send>,
            on_exit: Box<dyn Fn(Option<i32>) + Send>,
        ) -> io::Result<Self> {
            let Spawned {
                commands,
                events,
                process,
                job,
            } = spawn_process(worker_exe)?;
            let reader = thread::Builder::new()
                .name(String::from("umayado-worker-events"))
                .spawn(move || {
                    read_loop(events, process, &*on_event, &*on_exit);
                })?;
            drop(reader);
            Ok(Self {
                commands: Mutex::new(commands.into_file()),
                job: Some(job),
            })
        }

        pub(super) fn send(&self, command: &HostCommand) -> io::Result<()> {
            let frame = encode_frame(command).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "worker command exceeds a frame",
                )
            })?;
            let mut writer = self
                .commands
                .lock()
                .map_err(|_| io::Error::other("worker command pipe lock is poisoned"))?;
            writer.write_all(&frame)?;
            writer.flush()
        }

        pub(super) fn force_kill(&self) -> io::Result<()> {
            let job = self
                .job
                .as_ref()
                .ok_or_else(|| io::Error::other("worker job is already closed"))?;
            unsafe { TerminateJobObject(job.raw(), FORCE_KILL_CODE) }.map_err(io::Error::from)
        }

        pub(super) fn close(&mut self) {
            drop(self.job.take());
        }
    }

    pub(super) fn adopt_handle(handle: usize) -> io::Result<File> {
        let raw = handle as *mut c_void;
        if raw.is_null() || raw == INVALID_HANDLE_VALUE.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "worker pipe handle is invalid",
            ));
        }
        Ok(unsafe { File::from_raw_handle(raw) })
    }

    struct OwnedHandle(HANDLE);

    // The handle is a kernel object handle. Closing it once is serialized by
    // ownership, and signalling or waiting on it is safe from any thread.
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}

    impl OwnedHandle {
        fn new(handle: HANDLE) -> io::Result<Self> {
            if handle.is_invalid() {
                return Err(io::Error::other("Win32 API returned an invalid handle"));
            }
            Ok(Self(handle))
        }

        fn raw(&self) -> HANDLE {
            self.0
        }

        fn into_file(self) -> File {
            let raw = self.0;
            std::mem::forget(self);
            unsafe { File::from_raw_handle(raw.0) }
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct Spawned {
        commands: OwnedHandle,
        events: OwnedHandle,
        process: OwnedHandle,
        job: OwnedHandle,
    }

    fn spawn_process(worker_exe: &Path) -> io::Result<Spawned> {
        let job = create_job()?;
        let (cmd_read, cmd_write) = create_pipe()?;
        let (evt_read, evt_write) = create_pipe()?;
        clear_inherit(&cmd_write)?;
        clear_inherit(&evt_read)?;
        mark_inherit(&cmd_read)?;
        mark_inherit(&evt_write)?;

        let nul_in = open_nul(GENERIC_READ.0)?;
        let nul_out = open_nul(GENERIC_WRITE.0)?;
        let nul_err = open_nul(GENERIC_WRITE.0)?;
        mark_inherit(&nul_in)?;
        mark_inherit(&nul_out)?;
        mark_inherit(&nul_err)?;

        let child_handles = [
            cmd_read.raw(),
            evt_write.raw(),
            nul_in.raw(),
            nul_out.raw(),
            nul_err.raw(),
        ];
        let jobs = [job.raw()];
        let attributes = AttrList::new(&child_handles, &jobs)?;

        let application: Vec<u16> = worker_exe
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut command_line: Vec<u16> = format!(
            "{} --worker-pipes {} {}",
            quote_arg(&worker_exe.to_string_lossy()),
            handle_card(cmd_read.raw()),
            handle_card(evt_write.raw()),
        )
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = nul_in.raw();
        startup.StartupInfo.hStdOutput = nul_out.raw();
        startup.StartupInfo.hStdError = nul_err.raw();
        startup.lpAttributeList = attributes.pointer;

        let mut info = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(PWSTR(command_line.as_mut_ptr())),
                None,
                None,
                true,
                CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                None,
                PCWSTR(std::ptr::null()),
                std::ptr::from_ref(&startup).cast::<STARTUPINFOW>(),
                &mut info,
            )
        }
        .map_err(io::Error::from)?;

        let process = OwnedHandle::new(info.hProcess)?;
        let thread = OwnedHandle::new(info.hThread)?;
        drop(attributes);
        drop(thread);
        drop(cmd_read);
        drop(evt_write);
        drop(nul_in);
        drop(nul_out);
        drop(nul_err);

        Ok(Spawned {
            commands: cmd_write,
            events: evt_read,
            process,
            job,
        })
    }

    fn read_loop(
        events: OwnedHandle,
        process: OwnedHandle,
        on_event: &(dyn Fn(WorkerEvent) + Send),
        on_exit: &(dyn Fn(Option<i32>) + Send),
    ) {
        let mut reader = events.into_file();
        let mut decoder = FrameDecoder::<WorkerEvent>::new();
        let mut buffer = [0_u8; 8192];
        let mut corrupt = false;
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if corrupt {
                        continue;
                    }
                    decoder.push(&buffer[..count]);
                    loop {
                        match decoder.next_message() {
                            Ok(Some(event)) => on_event(event),
                            Ok(None) => break,
                            Err(_) => {
                                corrupt = true;
                                break;
                            }
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if !corrupt {
            let _ = decoder.finish();
        }
        drop(reader);

        let mut exit_code = None;
        let wait = unsafe { WaitForSingleObject(process.raw(), INFINITE) };
        if wait == WAIT_OBJECT_0 {
            let mut code = 0_u32;
            if unsafe { GetExitCodeProcess(process.raw(), &mut code) }.is_ok() {
                exit_code = Some(code as i32);
            }
        }
        drop(process);
        on_exit(exit_code);
    }

    fn create_job() -> io::Result<OwnedHandle> {
        let job =
            unsafe { CreateJobObjectW(None, PCWSTR(std::ptr::null())) }.map_err(io::Error::from)?;
        let job = OwnedHandle::new(job)?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(io::Error::from)?;
        Ok(job)
    }

    fn security_attributes() -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: BOOL(1),
        }
    }

    fn create_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
        let attributes = security_attributes();
        let mut read = HANDLE::default();
        let mut write = HANDLE::default();
        unsafe {
            CreatePipe(
                &raw mut read,
                &raw mut write,
                Some(&raw const attributes),
                0,
            )
        }
        .map_err(io::Error::from)?;
        let read = OwnedHandle::new(read)?;
        let write = OwnedHandle::new(write)?;
        Ok((read, write))
    }

    fn clear_inherit(handle: &OwnedHandle) -> io::Result<()> {
        unsafe { SetHandleInformation(handle.raw(), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) }
            .map_err(io::Error::from)
    }

    fn mark_inherit(handle: &OwnedHandle) -> io::Result<()> {
        unsafe { SetHandleInformation(handle.raw(), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
            .map_err(io::Error::from)
    }

    fn open_nul(access: u32) -> io::Result<OwnedHandle> {
        let name: Vec<u16> = "NUL".encode_utf16().chain(std::iter::once(0)).collect();
        let attributes = security_attributes();
        let handle = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                Some(&raw const attributes),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(io::Error::from)?;
        OwnedHandle::new(handle)
    }

    struct AttrList {
        _buffer: Vec<usize>,
        pointer: LPPROC_THREAD_ATTRIBUTE_LIST,
    }

    impl AttrList {
        fn new(handles: &[HANDLE], jobs: &[HANDLE]) -> io::Result<Self> {
            let count = 2_u32;
            let mut bytes = 0_usize;
            unsafe {
                let _ = InitializeProcThreadAttributeList(None, count, None, &mut bytes);
            }
            if bytes == 0 {
                return Err(io::Error::other(
                    "InitializeProcThreadAttributeList did not report a size",
                ));
            }
            let words = bytes.div_ceil(size_of::<usize>());
            let mut buffer = vec![0_usize; words];
            let pointer = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
            unsafe { InitializeProcThreadAttributeList(Some(pointer), count, None, &mut bytes) }
                .map_err(io::Error::from)?;
            let list = Self {
                _buffer: buffer,
                pointer,
            };
            unsafe {
                UpdateProcThreadAttribute(
                    list.pointer,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(handles.as_ptr().cast()),
                    size_of_val(handles),
                    None,
                    None,
                )
            }
            .map_err(io::Error::from)?;
            unsafe {
                UpdateProcThreadAttribute(
                    list.pointer,
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    Some(jobs.as_ptr().cast()),
                    size_of_val(jobs),
                    None,
                    None,
                )
            }
            .map_err(io::Error::from)?;
            Ok(list)
        }
    }

    impl Drop for AttrList {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.pointer) };
        }
    }

    fn handle_card(handle: HANDLE) -> usize {
        handle.0 as usize
    }

    fn quote_arg(argument: &str) -> String {
        let needs_quotes =
            argument.is_empty() || argument.chars().any(|ch| matches!(ch, ' ' | '\t' | '"'));
        if !needs_quotes {
            return argument.to_owned();
        }
        let mut quoted = String::with_capacity(argument.len() + 2);
        quoted.push('"');
        let mut backslashes = 0_usize;
        for ch in argument.chars() {
            if ch == '\\' {
                backslashes += 1;
                continue;
            }
            if ch == '"' {
                quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
            } else {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push(ch);
            }
            backslashes = 0;
        }
        quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
        quoted.push('"');
        quoted
    }
}
