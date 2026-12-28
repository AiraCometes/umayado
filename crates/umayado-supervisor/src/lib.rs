//! The host side of the worker process.
//!
//! One supervisor owns one worker process. The worker gets two anonymous
//! pipes: commands from the host and events back to the host. Its standard
//! handles go to `NUL`, so stray output from a library cannot corrupt the
//! event stream. The process is placed in a job object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so dropping the supervisor kills any
//! worker that is still alive.

mod local_time;

use std::ffi::OsStr;

pub use local_time::local_time;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use umayado_ui_model::protocol::{HostCommand, WorkerEvent};

static INHERITED_PIPES_ADOPTED: AtomicBool = AtomicBool::new(false);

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

/// Marks the exact open file behind `file` for deletion when its last handle
/// closes, without touching a newer file at the same path.
///
/// # Errors
///
/// Returns an error when the handle does not grant delete access or the
/// system rejects the disposition request.
#[cfg(all(windows, not(miri)))]
pub fn delete_open_file(file: &File) -> io::Result<()> {
    win::delete_open_file(file)
}

/// Takes ownership of the worker pipe handles named on this process's command
/// line, at most once per process.
///
/// Returns `Ok(None)` when the process was not started with `--worker-pipes`.
///
/// # Errors
///
/// Returns an error when the arguments are malformed, the handles are not
/// distinct inheritable pipes, or worker pipes are unsupported on this
/// platform.
pub fn adopt_inherited_worker_pipes() -> io::Result<Option<(File, File)>> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().as_deref() != Some(OsStr::new("--worker-pipes")) {
        return Ok(None);
    }
    if INHERITED_PIPES_ADOPTED.swap(true, Ordering::SeqCst) {
        return Err(io::Error::other("worker pipes were already adopted"));
    }
    let (Some(command), Some(event)) = (arguments.next(), arguments.next()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--worker-pipes requires two handle values",
        ));
    };
    if arguments.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--worker-pipes takes exactly two handle values",
        ));
    }
    let parse = |value: &OsStr| {
        value
            .to_str()
            .and_then(|text| text.parse::<usize>().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--worker-pipes handle value is invalid",
                )
            })
    };
    let command = parse(&command)?;
    let event = parse(&event)?;
    #[cfg(windows)]
    {
        win::adopt_pipes(command, event).map(Some)
    }
    #[cfg(not(windows))]
    {
        let _ = (command, event);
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
    use std::marker::PhantomData;
    use std::mem::{size_of, size_of_val};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use umayado_ui_model::protocol::{FrameDecoder, HostCommand, WorkerEvent, encode_frame};
    use windows::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, GENERIC_READ, GENERIC_WRITE,
        GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
        WAIT_OBJECT_0,
    };
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_PIPE,
        GetFileType, OPEN_EXISTING,
    };
    #[cfg(not(miri))]
    use windows::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    use windows::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
        WaitForSingleObject,
    };
    use windows::core::{BOOL, PCWSTR, PWSTR};

    const FORCE_KILL_CODE: u32 = 0xDEAD;

    struct CommandWriter {
        frames: Option<Sender<Vec<u8>>>,
    }

    impl CommandWriter {
        fn spawn(commands: File, job: Arc<Mutex<Option<OwnedHandle>>>) -> io::Result<Self> {
            let (frames, inbox) = mpsc::channel();
            thread::Builder::new()
                .name(String::from("umayado-worker-commands"))
                .spawn(move || write_loop(commands, inbox, &job))?;
            Ok(Self {
                frames: Some(frames),
            })
        }

        fn send(&self, command: &HostCommand) -> io::Result<()> {
            let frame = encode_frame(command).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "worker command exceeds a frame",
                )
            })?;
            let frames = self.frames.as_ref().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "worker command writer is closed")
            })?;
            frames.send(frame).map_err(|_| {
                io::Error::new(io::ErrorKind::BrokenPipe, "worker command writer stopped")
            })
        }

        fn close(&mut self) {
            self.frames.take();
        }
    }

    fn write_loop(mut writer: File, inbox: Receiver<Vec<u8>>, job: &Mutex<Option<OwnedHandle>>) {
        while let Ok(frame) = inbox.recv() {
            let mut rest = frame.as_slice();
            while !rest.is_empty() {
                match writer.write(rest) {
                    Ok(0) => {
                        let _ = terminate(job);
                        return;
                    }
                    Ok(count) => rest = &rest[count..],
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        let _ = terminate(job);
                        return;
                    }
                }
            }
        }
    }

    pub(super) struct Supervisor {
        commands: CommandWriter,
        job: Arc<Mutex<Option<OwnedHandle>>>,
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
            let job = Arc::new(Mutex::new(Some(job)));
            let reader_job = Arc::clone(&job);
            thread::Builder::new()
                .name(String::from("umayado-worker-events"))
                .spawn(move || {
                    read_loop(events, process, &*on_event, &*on_exit, &reader_job);
                })?;
            let commands = CommandWriter::spawn(commands.into_file(), Arc::clone(&job))?;
            Ok(Self { commands, job })
        }

        pub(super) fn send(&self, command: &HostCommand) -> io::Result<()> {
            self.commands.send(command)
        }

        pub(super) fn force_kill(&self) -> io::Result<()> {
            terminate(&self.job)
        }

        pub(super) fn close(&mut self) {
            self.commands.close();
            if let Ok(mut job) = self.job.lock() {
                drop(job.take());
            }
        }
    }

    #[cfg(not(miri))]
    pub(super) fn delete_open_file(file: &File) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;

        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: `file` owns a live handle opened with DELETE access, and
        // `info` lives for the call, so Windows marks that exact file for
        // deletion when the handle closes.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        }
        .map_err(io::Error::from)
    }

    fn terminate(job: &Mutex<Option<OwnedHandle>>) -> io::Result<()> {
        let job = job
            .lock()
            .map_err(|_| io::Error::other("worker job lock is poisoned"))?;
        let job = job
            .as_ref()
            .ok_or_else(|| io::Error::other("worker job is already closed"))?;
        // SAFETY: `job` is a live job object handle held by the guard; terminating
        // it signals every process in the job and does not consume the handle.
        unsafe { TerminateJobObject(job.raw(), FORCE_KILL_CODE) }.map_err(io::Error::from)
    }

    pub(super) fn adopt_pipes(command: usize, event: usize) -> io::Result<(File, File)> {
        if command == event {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "worker pipe handles must be distinct",
            ));
        }
        let command = validate_pipe(command)?;
        let event = validate_pipe(event)?;
        Ok((adopt_pipe(command)?, adopt_pipe(event)?))
    }

    fn adopt_pipe(raw: HANDLE) -> io::Result<File> {
        let process = {
            // SAFETY: `GetCurrentProcess` returns a pseudo handle to this
            // process and consumes nothing.
            unsafe { GetCurrentProcess() }
        };
        let mut duplicate = HANDLE::default();
        // SAFETY: `process` is the current-process pseudo handle, `raw` was
        // validated as a live pipe handle, and `duplicate` is a writable
        // local. The call creates a fresh non-inheritable handle owned
        // exclusively by the returned `File`; the original is never closed.
        unsafe {
            DuplicateHandle(
                process,
                raw,
                process,
                &mut duplicate,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .map_err(io::Error::from)?;
        // SAFETY: `duplicate` is a brand-new handle produced by `DuplicateHandle`
        // exclusively for this `File`, so it is closed exactly once on drop.
        Ok(unsafe { File::from_raw_handle(duplicate.0) })
    }

    fn validate_pipe(raw: usize) -> io::Result<HANDLE> {
        let handle = HANDLE(raw as *mut c_void);
        if handle.is_invalid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "worker pipe handle is invalid",
            ));
        }
        let mut flags = 0_u32;
        // SAFETY: `GetHandleInformation` only queries flags for the given handle
        // value; it does not dereference it or transfer ownership.
        unsafe { GetHandleInformation(handle, &mut flags) }.map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "worker pipe handle is not open",
            )
        })?;
        if flags & HANDLE_FLAG_INHERIT.0 == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "worker pipe handle is not inheritable",
            ));
        }
        // SAFETY: `GetFileType` only queries the object kind for this handle and
        // consumes no ownership.
        if unsafe { GetFileType(handle) } != FILE_TYPE_PIPE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "worker pipe handle is not a pipe",
            ));
        }
        Ok(handle)
    }

    struct OwnedHandle(HANDLE);

    // SAFETY: the handle is a kernel object handle; ownership serializes its
    // single close and Win32 handle operations are safe from any thread.
    unsafe impl Send for OwnedHandle {}
    // SAFETY: `OwnedHandle` exposes no interior mutation, and the Win32
    // operations called on a shared handle are thread-safe.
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
            // SAFETY: `self` is forgotten so the handle is transferred to `File`
            // and closed exactly once by its new owner.
            unsafe { File::from_raw_handle(raw.0) }
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: this owns the only close of a live handle; the check
                // keeps invalid handles from being passed to `CloseHandle`.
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
            raw_handle_value(cmd_read.raw()),
            raw_handle_value(evt_write.raw()),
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
        // SAFETY: all pointers passed to `CreateProcessW` refer to live,
        // NUL-terminated buffers or structures for the duration of the call,
        // and the attribute list owns the handles it references.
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
        let _thread = OwnedHandle::new(info.hThread)?;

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
        job: &Mutex<Option<OwnedHandle>>,
    ) {
        let mut reader = events.into_file();
        let terminate_on_corrupt = || {
            let _ = terminate(job);
        };
        read_events(&mut reader, on_event, &terminate_on_corrupt);
        drop(reader);

        let mut exit_code = None;
        // SAFETY: `process` is a live process handle owned by this thread, and
        // waiting on it does not consume or invalidate the handle.
        let wait = unsafe { WaitForSingleObject(process.raw(), INFINITE) };
        if wait == WAIT_OBJECT_0 {
            let mut code = 0_u32;
            // SAFETY: `process` is a live process handle and `code` is a writable
            // local that the call only writes.
            if unsafe { GetExitCodeProcess(process.raw(), &mut code) }.is_ok() {
                exit_code = Some(code as i32);
            }
        }
        drop(process);
        on_exit(exit_code);
    }

    fn read_events(
        reader: &mut File,
        on_event: &(dyn Fn(WorkerEvent) + Send),
        on_corrupt: &dyn Fn(),
    ) {
        let mut decoder = FrameDecoder::<WorkerEvent>::new();
        let mut buffer = [0_u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    decoder.push(&buffer[..count]);
                    loop {
                        match decoder.next_message() {
                            Ok(Some(event)) => on_event(event),
                            Ok(None) => break,
                            Err(_) => {
                                on_corrupt();
                                return;
                            }
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break,
                Err(_) => {
                    on_corrupt();
                    return;
                }
            }
        }
        if decoder.finish().is_err() {
            on_corrupt();
        }
    }

    fn create_job() -> io::Result<OwnedHandle> {
        let job =
            // SAFETY: `CreateJobObjectW` receives no security descriptor or name and
            // returns a fresh handle that is checked before being stored.
            unsafe { CreateJobObjectW(None, PCWSTR(std::ptr::null())) }.map_err(io::Error::from)?;
        let job = OwnedHandle::new(job)?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job` is live and the limits structure is valid for the call;
        // the extended limit info class matches the structure passed.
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
        // SAFETY: the output handles are writable locals and the attributes
        // structure is valid for the call; handles are checked once returned.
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
        // SAFETY: `handle` is a live handle owned by the caller, and this only
        // clears its inheritance flag.
        unsafe { SetHandleInformation(handle.raw(), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) }
            .map_err(io::Error::from)
    }

    fn mark_inherit(handle: &OwnedHandle) -> io::Result<()> {
        // SAFETY: `handle` is a live handle owned by the caller, and this only
        // sets its inheritance flag.
        unsafe { SetHandleInformation(handle.raw(), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
            .map_err(io::Error::from)
    }

    fn open_nul(access: u32) -> io::Result<OwnedHandle> {
        let name: Vec<u16> = "NUL".encode_utf16().chain(std::iter::once(0)).collect();
        let attributes = security_attributes();
        // SAFETY: `name` is a live NUL-terminated buffer and `attributes` is
        // valid for the call; the returned handle is checked by `OwnedHandle`.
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

    struct AttrList<'a> {
        _buffer: Vec<usize>,
        pointer: LPPROC_THREAD_ATTRIBUTE_LIST,
        _lifetime: PhantomData<&'a [HANDLE]>,
    }

    impl<'a> AttrList<'a> {
        fn new(handles: &'a [HANDLE], jobs: &'a [HANDLE]) -> io::Result<Self> {
            let count = 2_u32;
            let mut bytes = 0_usize;
            // SAFETY: a null attribute-list pointer asks the API for the needed
            // size and only writes into `bytes`.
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
            // SAFETY: `buffer` holds at least `bytes` bytes, aligned for the
            // attribute list, and stays alive alongside the returned value.
            unsafe { InitializeProcThreadAttributeList(Some(pointer), count, None, &mut bytes) }
                .map_err(io::Error::from)?;
            let list = Self {
                _buffer: buffer,
                pointer,
                _lifetime: PhantomData,
            };
            // SAFETY: `list` owns an initialized attribute list and the handle
            // slice stays alive through the call.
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
            // SAFETY: `list` owns an initialized attribute list and the job
            // slice stays alive through the call.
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

    impl Drop for AttrList<'_> {
        fn drop(&mut self) {
            // SAFETY: `self.pointer` was initialized by this value and is
            // deleted exactly once here before its backing buffer drops.
            unsafe { DeleteProcThreadAttributeList(self.pointer) };
        }
    }

    fn raw_handle_value(handle: HANDLE) -> usize {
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

    #[cfg(all(test, not(miri)))]
    mod tests {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use super::*;

        #[test]
        fn a_corrupt_event_frame_asks_to_terminate_and_returns_promptly() {
            let (read, write) = create_pipe().expect("pipe");
            let mut reader = read.into_file();
            let mut writer = write.into_file();
            writer
                .write_all(&0_u32.to_le_bytes())
                .expect("corrupt frame");
            writer.flush().expect("flush");
            let corrupt = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&corrupt);
            let (done_tx, done_rx) = mpsc::channel();
            thread::spawn(move || {
                let on_event = |_: WorkerEvent| {};
                let on_corrupt = || seen.store(true, Ordering::SeqCst);
                read_events(&mut reader, &on_event, &on_corrupt);
                let _ = done_tx.send(());
            });
            done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("read loop did not stop on a corrupt frame");
            assert!(corrupt.load(Ordering::SeqCst));
            drop(writer);
        }

        #[test]
        fn a_truncated_trailing_event_frame_asks_to_terminate() {
            let (read, write) = create_pipe().expect("pipe");
            let mut reader = read.into_file();
            let mut writer = write.into_file();
            let frame = encode_frame(&WorkerEvent::Ready).expect("encode ready");
            writer
                .write_all(&frame[..frame.len() - 1])
                .expect("truncated frame");
            writer.flush().expect("flush");
            drop(writer);
            let corrupt = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&corrupt);
            let (done_tx, done_rx) = mpsc::channel();
            thread::spawn(move || {
                let on_event = |_: WorkerEvent| {};
                let on_corrupt = || seen.store(true, Ordering::SeqCst);
                read_events(&mut reader, &on_event, &on_corrupt);
                let _ = done_tx.send(());
            });
            done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("read loop did not stop at a truncated tail");
            assert!(corrupt.load(Ordering::SeqCst));
        }

        #[test]
        fn adopted_pipe_handles_must_be_distinct_inheritable_pipes() {
            let (read, write) = create_pipe().expect("pipe");
            let read_value = raw_handle_value(read.raw());
            let write_value = raw_handle_value(write.raw());
            assert!(validate_pipe(read_value).is_ok());
            assert!(validate_pipe(write_value).is_ok());
            assert!(adopt_pipes(read_value, read_value).is_err());
            assert!(validate_pipe(0).is_err());
            let nul = open_nul(GENERIC_READ.0).expect("nul");
            assert!(validate_pipe(raw_handle_value(nul.raw())).is_err());

            let (adopted_read, adopted_write) =
                adopt_pipes(read_value, write_value).expect("adopt pipes");
            let mut writer = adopted_write;
            writer.write_all(b"ok").expect("write duplicate");
            drop(write);
            drop(read);
            let mut reader = adopted_read;
            let mut buffer = [0_u8; 2];
            reader.read_exact(&mut buffer).expect("read duplicate");
            assert_eq!(&buffer, b"ok");
        }

        #[test]
        fn sending_a_large_frame_does_not_block_when_the_worker_never_reads() {
            use umayado_ui_model::protocol::{
                JobPath, JobSpec, JournalPlace, ModelChoice, ModelSelection,
            };

            let (read, write) = create_pipe().expect("pipe");
            let job = Arc::new(Mutex::new(None));
            let writer = CommandWriter::spawn(write.into_file(), job).expect("command writer");
            let model = ModelChoice::File(JobPath::from("model.gguf".to_owned()));
            let spec = JobSpec {
                input: JobPath::from("input.wav".to_owned()),
                output: JobPath::from("output.txt".to_owned()),
                models: ModelSelection {
                    asr: ModelChoice::Managed {
                        folder: JobPath::from("models".to_owned()),
                        selector: "a".repeat(64 * 1024),
                    },
                    vad: model.clone(),
                    diarization: Some(model),
                },
                threads: std::num::NonZeroU32::MIN,
                journal: JournalPlace::BesideOutput,
                vocabulary: umayado_ui_model::vocabulary::Vocabulary::new(),
            };
            let started = Instant::now();
            writer
                .send(&HostCommand::Start(Box::new(spec)))
                .expect("enqueue a large frame");
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "send blocked for {:?}",
                started.elapsed()
            );
            drop(read);
        }
    }
}
