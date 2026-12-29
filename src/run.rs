//! Finding and running other programs the same way on every system.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// Set from another thread to stop a check or a download.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// `name` from the PATH, ready to run in `dir`. A program inside `dir` is never picked:
/// the project being checked does not get to choose what runs.
pub fn command(name: &str, dir: &Path) -> Result<Command> {
    let path = trusted_path(dir, &std::env::var_os("PATH").unwrap_or_default());
    let program = path.iter().find_map(|p| program_in(p, name)).with_context(|| format!("{name} is not installed, or not on your PATH"))?;
    start_in(&program, dir, &path)
}

/// The project's own Gradle wrapper, the one program taken from the project itself.
pub fn gradlew(dir: &Path) -> Result<Command> {
    let path = trusted_path(dir, &std::env::var_os("PATH").unwrap_or_default());
    let file = if cfg!(windows) { "gradlew.bat" } else { "gradlew" };
    if !dir.join(file).is_file() {
        bail!("this project has no {file}");
    }
    // cmd.exe needs the same plain folder for the script as for the place it runs in.
    start_in(&working_folder(dir)?.join(file), dir, &path)
}

fn start_in(program: &Path, dir: &Path, path: &[PathBuf]) -> Result<Command> {
    let folder = working_folder(dir)?;
    let batch = program.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if cfg!(windows) && batch && folder.to_string_lossy().starts_with(r"\\") {
        // cmd.exe would quietly carry on in C:\Windows instead.
        bail!("{} cannot run in a network folder: give the folder a drive letter first", name_of(program));
    }
    let mut c = Command::new(program);
    c.current_dir(folder).env("PATH", std::env::join_paths(path).context("cannot use your PATH")?);
    // npm.cmd and friends look for node themselves, and cmd.exe would try the project folder first.
    if cfg!(windows) {
        c.env("NoDefaultCurrentDirectoryInExePath", "1");
    }
    Ok(c)
}

fn name_of(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// PATH without relative entries, which mean the current folder, and without folders inside the project.
fn trusted_path(dir: &Path, path: &OsStr) -> Vec<PathBuf> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let dir = real(dir);
    // A stray lockfile makes the whole home folder a "project". That is no reason to distrust everything in it.
    let holds_home = std::env::home_dir().is_some_and(|h| real(&h).starts_with(&dir));
    std::env::split_paths(path).filter(|p| p.is_absolute() && (holds_home || !real(p).starts_with(&dir))).collect()
}

#[cfg(unix)]
fn program_in(folder: &Path, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let file = folder.join(name);
    file.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).then_some(file)
}

/// npm, pnpm and yarn are `.cmd` files. The file named plain `npm` beside them is a shell script.
#[cfg(windows)]
fn program_in(folder: &Path, name: &str) -> Option<PathBuf> {
    const RUNNABLE: &str = ".com;.exe;.bat;.cmd";
    let order = std::env::var("PATHEXT").unwrap_or_default().to_lowercase();
    let mut ends: Vec<&str> = order.split(';').filter(|e| !e.is_empty() && RUNNABLE.split(';').any(|r| r == *e)).collect();
    if ends.is_empty() {
        ends = RUNNABLE.split(';').collect();
    }
    ends.iter().map(|e| folder.join(format!("{name}{e}"))).find(|f| f.is_file())
}

#[cfg(unix)]
fn working_folder(dir: &Path) -> Result<PathBuf> {
    Ok(dir.to_path_buf())
}

/// Windows cannot start a program in a `\\?\` folder or one with a path over 258 characters,
/// so spell it the plain way, or with short names.
#[cfg(windows)]
fn working_folder(dir: &Path) -> Result<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    const LONGEST: usize = 240;
    let len = |p: &Path| p.as_os_str().encode_wide().count();
    if len(dir) <= LONGEST && dir.is_absolute() && !is_verbatim(dir) {
        return Ok(dir.to_path_buf());
    }
    let full = dir.canonicalize().with_context(|| format!("cannot open {}", dir.display()))?;
    let plain = plain(&full);
    if len(&plain) <= LONGEST && !is_verbatim(&plain) {
        return Ok(plain);
    }
    let wide: Vec<u16> = full.as_os_str().encode_wide().chain([0]).collect();
    let mut out = vec![0u16; 32768];
    // SAFETY: both buffers are valid for the lengths given, and `wide` ends in 0.
    let n = unsafe { GetShortPathNameW(wide.as_ptr(), out.as_mut_ptr(), out.len() as u32) } as usize;
    let short = unprefixed(&PathBuf::from(std::ffi::OsString::from_wide(&out[..n.min(out.len())])));
    // The plain spelling of an odd name, like one ending in a dot, can mean another folder.
    if n == 0 || len(&short) > LONGEST || !short.canonicalize().is_ok_and(|s| s == full) {
        bail!("the path of this folder is too long or has a name other programs cannot open");
    }
    Ok(short)
}

#[cfg(windows)]
fn is_verbatim(p: &Path) -> bool {
    p.as_os_str().to_string_lossy().starts_with(r"\\?\")
}

#[cfg(windows)]
fn unprefixed(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match (s.strip_prefix(r"\\?\UNC\"), s.strip_prefix(r"\\?\")) {
        (Some(share), _) => format!(r"\\{share}").into(),
        (None, Some(rest)) => rest.into(),
        _ => p.to_path_buf(),
    }
}

/// The full path of a folder to search. On Windows it is not resolved further: that would turn
/// a drive letter for a network folder back into the `\\server` form that cmd.exe cannot use.
pub fn full(path: &Path) -> io::Result<PathBuf> {
    if cfg!(windows) {
        path.metadata()?;
        return Ok(plain(&std::path::absolute(path)?));
    }
    path.canonicalize()
}

/// The path as people write it, without the `\\?\` Windows puts in front of real paths.
pub fn plain(path: &Path) -> PathBuf {
    let simple = dunce::simplified(path).to_path_buf();
    #[cfg(windows)]
    if simple.to_string_lossy().starts_with(r"\\?\UNC\") {
        let share = unprefixed(&simple);
        if share.canonicalize().is_ok_and(|s| s == path) {
            return share;
        }
    }
    simple
}

/// Runs a command without a window and hands over each line as it comes. The answer is `None` if it was cancelled,
/// and then everything it started is stopped too.
pub fn live(cmd: &mut Command, cancel: Option<&Cancel>, line: &(dyn Fn(Stream, &str) + Sync)) -> io::Result<Option<ExitStatus>> {
    let cancelled = || cancel.is_some_and(Cancel::is_cancelled);
    if cancelled() {
        return Ok(None);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env("NO_COLOR", "1");
    let (mut child, tree) = Tree::spawn(cmd, cancel.is_some())?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    std::thread::scope(|s| {
        let readers = [
            s.spawn(move || out.map(|o| lines(o, |l| line(Stream::Out, l)))),
            s.spawn(move || err.map(|e| lines(e, |l| line(Stream::Err, l)))),
        ];
        let (mut status, mut ended, mut asked) = (None, None, None::<Instant>);
        loop {
            if status.is_none() {
                status = child.try_wait()?;
                ended = status.map(|_| Instant::now());
            }
            if status.is_some() && readers.iter().all(|r| r.is_finished()) {
                break;
            }
            // Something left running in the background would hold the output open for ever.
            let leftover = ended.is_some_and(|t| t.elapsed() > Duration::from_secs(1));
            if cancelled() || leftover {
                let since = *asked.get_or_insert_with(Instant::now);
                tree.stop(&mut child, since.elapsed() > Duration::from_secs(2));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        // Finished by itself just before the cancel arrived: still a real answer.
        Ok(if asked.is_some() && cancelled() { None } else { status })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

fn lines(mut from: impl Read, each: impl Fn(&str)) {
    let (mut buf, mut rest) = ([0u8; 8192], Vec::new());
    while let Ok(n @ 1..) = from.read(&mut buf) {
        for &b in &buf[..n] {
            // Progress bars rewrite their line with a lone \r.
            if b != b'\n' && b != b'\r' {
                rest.push(b);
            } else if !rest.is_empty() {
                each(&readable(&rest));
                rest.clear();
            }
        }
    }
    if !rest.is_empty() {
        each(&readable(&rest));
    }
}

/// Text without colour codes, for tools that ignore NO_COLOR.
fn readable(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' if chars.next_if_eq(&'[').is_some() => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A program and everything it starts, so that all of it can be stopped. npm, for one, is a script that starts node.
struct Tree {
    #[cfg(unix)]
    group: Option<i32>,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

#[cfg(unix)]
impl Tree {
    fn spawn(cmd: &mut Command, own_group: bool) -> io::Result<(Child, Self)> {
        use std::os::unix::process::CommandExt;
        // In its own group, Ctrl-C in a terminal would not reach it, so only when we are the ones to cancel.
        if own_group {
            cmd.process_group(0);
        }
        let child = cmd.spawn()?;
        let group = own_group.then_some(child.id() as i32);
        Ok((child, Self { group }))
    }

    fn stop(&self, child: &mut Child, now: bool) {
        match self.group {
            // SAFETY: only sends a signal to the group made for this child.
            Some(g) => unsafe {
                libc::kill(-g, if now { libc::SIGKILL } else { libc::SIGTERM });
            },
            None => drop(child.kill()),
        }
    }
}

#[cfg(windows)]
impl Tree {
    fn spawn(cmd: &mut Command, _: bool) -> io::Result<(Child, Self)> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::{JobObjects::*, Threading::*};
        // SAFETY: plain calls with handles that live until the end of this function or longer.
        let job = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            // If beforecut itself dies, the download goes with it.
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of_val(&limits) as u32;
            if SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) == 0 {
                return Err(io::Error::last_os_error());
            }
            job
        };
        // Held still until it is in the job, or it could start something outside it first.
        let mut child = cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED).spawn()?;
        // SAFETY: both handles are open.
        let joined = unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } != 0;
        let started = if joined { wake(child.id()) } else { Err(io::Error::last_os_error()) };
        if let Err(e) = started {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok((child, Self { job }))
    }

    fn stop(&self, _: &mut Child, _: bool) {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: the job handle is open as long as `self`.
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job.as_raw_handle(), 1) };
    }
}

/// Lets a process started with CREATE_SUSPENDED go. The standard library does not give us its thread.
#[cfg(windows)]
fn wake(process: u32) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::{Diagnostics::ToolHelp::*, Threading::*};
    // SAFETY: the entry has its size set as the call requires, and every handle is checked and closed.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut more = Thread32First(snapshot.as_raw_handle(), &mut entry);
        while more != 0 {
            if entry.th32OwnerProcessID == process {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if thread.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let thread = OwnedHandle::from_raw_handle(thread);
                return if ResumeThread(thread.as_raw_handle()) == u32::MAX { Err(io::Error::last_os_error()) } else { Ok(()) };
            }
            more = Thread32Next(snapshot.as_raw_handle(), &mut entry);
        }
    }
    Err(io::Error::other("the program did not start"))
}
