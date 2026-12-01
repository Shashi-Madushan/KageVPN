//! Running sing-box on Windows. Proxy Only mode runs it as a hidden child of the app inside a Job
//! Object that kills it when the app's last handle closes, so a crashed app never leaves a proxy
//! running. A watcher thread does what `supervisor.sh` does on macOS: it ends the run when the
//! stop file appears, notes how sing-box exited, and puts the system proxy back if sing-box died
//! on its own. TUN mode needs administrator rights, so it goes through the helper service
//! (`service.rs`, installed by `daemon.rs`, reached by `client.rs`).

pub mod daemon;
mod client;
pub mod service;

use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

use crate::applog;
use crate::config::Mode;
use crate::error::{AppError, Result};
use crate::paths::AppPaths;

/// No console window for sing-box.
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const POLL: Duration = Duration::from_millis(500);
const MAX_STDERR_LOG: u64 = 1_000_000;

/// The Job Object of the current run. Kept open for the run's lifetime: when the app exits, Windows
/// closes it and the job kills sing-box.
struct Job(HANDLE);
// SAFETY: a job handle is a kernel object handle, usable from any thread; it is only closed in Drop.
unsafe impl Send for Job {}
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);
static CHILD: Mutex<Option<Child>> = Mutex::new(None);
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Nothing to forget: Windows has no once-per-launch service repairs yet.
pub fn forget_repair_attempts() {}

pub async fn start(paths: &AppPaths, binary: &Path, mode: Mode, _kill_switch_ips: Option<String>, cancel: &AtomicBool) -> Result<u32> {
    match mode {
        Mode::Tun => start_tun(paths, binary, cancel).await,
        Mode::Proxy => start_plain(paths, binary),
    }
}

/// TUN: make sure the helper service is installed and up to date, then hand it the configuration.
async fn start_tun(paths: &AppPaths, binary: &Path, cancel: &AtomicBool) -> Result<u32> {
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    if !daemon::installed() || !daemon::binary_current(binary) {
        daemon::install(paths, binary, Some(cancel)).await?;
    }
    if cancel.load(Ordering::SeqCst) || STOP_REQUESTED.load(Ordering::SeqCst) {
        return Err(AppError::Cancelled);
    }
    daemon::ensure_running()?;
    if cancel.load(Ordering::SeqCst) || STOP_REQUESTED.load(Ordering::SeqCst) {
        return Err(AppError::Cancelled);
    }
    let config = serde_json::from_slice(&std::fs::read(paths.config_file())?).map_err(|e| AppError::Launch(format!("unreadable configuration: {e}")))?;
    let pid = client::start(config, cancel)?;
    if STOP_REQUESTED.load(Ordering::SeqCst) {
        client::stop();
        return Err(AppError::Cancelled);
    }
    Ok(pid)
}

fn start_plain(paths: &AppPaths, binary: &Path) -> Result<u32> {
    let _ = std::fs::remove_file(paths.stop_file());
    let errlog = paths.config_file().with_file_name("sing-box.stderr.log");
    if std::fs::metadata(&errlog).is_ok_and(|m| m.len() > MAX_STDERR_LOG) {
        let _ = std::fs::remove_file(&errlog);
    }
    let out = OpenOptions::new().create(true).append(true).open(&errlog)?;
    let child = Command::new(binary)
        .args(["run", "-c"])
        .arg(paths.config_file())
        .current_dir(paths.data_dir())
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let pid = child.id();
    *JOB.lock().unwrap() = job_for(&child)?;
    *CHILD.lock().unwrap() = Some(child);
    let (stop, errlog, restore) = (paths.stop_file(), errlog.clone(), paths.clone());
    std::thread::spawn(move || watch(&stop, &errlog, &restore));
    Ok(pid)
}

/// A job that kills its processes when its last handle closes, with `child` in it.
fn job_for(child: &Child) -> Result<Option<Job>> {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: plain Win32 calls on a job handle this function owns and the child's live process
    // handle; the limit struct is zeroed and then filled in before it is passed by pointer.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            applog::warn("could not create a job object for sing-box; crash cleanup is best-effort");
            return Ok(None);
        }
        let job = Job(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        if SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size) == 0
            || AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) == 0
        {
            // SAFETY: reads the calling thread's last error code.
            let code = windows_sys::Win32::Foundation::GetLastError();
            applog::warn(format!("could not tie sing-box to the app's job object (error {code}); continuing without it"));
            return Ok(None);
        }
        Ok(Some(job))
    }
}

/// Waits for the run to end, by the stop file or by sing-box exiting, and tidies up after it.
fn watch(stop: &Path, errlog: &Path, paths: &AppPaths) {
    let status = loop {
        {
            let mut guard = CHILD.lock().unwrap();
            let Some(child) = guard.as_mut() else { break None };
            if let Ok(Some(status)) = child.try_wait() {
                guard.take();
                break Some(status);
            }
        }
        if stop.exists() {
            kill_child();
            break None;
        }
        std::thread::sleep(POLL);
    };
    if let Some(status) = status {
        let stopped = stop.exists();
        let line = format!("{} sing-box exited with {status} (stop requested: {})\n", chrono::Local::now().format("%F %T"), if stopped { "yes" } else { "no" });
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(errlog) {
            let _ = file.write_all(line.as_bytes());
        }
        if !stopped {
            applog::warn(line.trim_end());
            crate::sysproxy::restore_after_crash(paths);
        }
    }
    JOB.lock().unwrap().take();
    let _ = std::fs::remove_file(stop);
}

pub fn request_stop(paths: &AppPaths) -> Result<()> {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    if client::is_connected() {
        client::stop();
        return Ok(());
    }
    kill_child();
    std::fs::write(paths.stop_file(), b"")?;
    Ok(())
}

fn kill_child() {
    if let Some(mut child) = CHILD.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    JOB.lock().unwrap().take();
}

/// There is no kill-switch block to keep on Windows yet, so this is a plain stop.
pub fn request_down(paths: &AppPaths) -> Result<()> {
    request_stop(paths)
}

/// Only the TUN helper holds a kill-switch block; there is none on Windows yet.
pub fn signal_ready(_paths: &AppPaths) -> Result<()> {
    Ok(())
}

pub fn signal_block(_paths: &AppPaths) -> Result<()> {
    Ok(())
}

/// Whether a Windows process with `pid` is still running.
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: OpenProcess returns a handle we check for null and close once; GetExitCodeProcess
    // writes a single u32 into `code`.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

pub fn is_alive(_pid: u32) -> bool {
    let mut guard = CHILD.lock().unwrap();
    match guard.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(None) => true,
            _ => {
                guard.take();
                JOB.lock().unwrap().take();
                false
            }
        },
        None => client::is_running(),
    }
}

/// Shell commands as administrator are a macOS thing (the kill switch); the Windows kill switch
/// comes with phase 3.
pub(crate) async fn run_admin_script(_command: &str, _prompt: &str) -> Result<String> {
    Err(AppError::Launch("this is not available on Windows yet".into()))
}
