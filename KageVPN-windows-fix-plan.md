# KageVPN — Fixing the Windows build

**Branch audited:** `feature/windows-tun` (commit `c182ea9`)
**Reference:** `2dust/v2rayN` (commit `ba269f1`, `main`)
**Symptom you reported:** the macOS build connects; the Windows build does not.

This document compares how the two apps spawn and supervise `sing-box`, lists the concrete Windows bugs in KageVPN, gives a fix snippet for each one (next to the matching v2rayN code that does it right), and ends with an ordered remediation plan and a test checklist.

---

## 1. Executive summary

Both apps do the same thing at the high level: ship a precompiled `sing-box` binary, write a JSON config, spawn that binary as a child process with no console window, and kill it when the parent exits. The difference is in the **tolerance** of each step.

v2rayN treats the child-process supervision as best-effort: the Job Object assignment is wrapped in `try { } catch { }`, the working directory is set explicitly, the binary is bundled in the installer so discovery never fails, and on Windows the GUI itself runs elevated for TUN mode so sing-box is just a normal child — no helper service, no per-connect UAC, no IPC.

KageVPN's macOS path is mature (a shell supervisor that polls the parent pid, a root helper that copies and re-checks the config, a pfctl kill switch). The Windows port reuses the Job Object idea but makes every step **fatal**: a failed `AssignProcessToJobObject` aborts the connect; the working directory is left as whatever the launcher set; sing-box is not bundled so first-run discovery depends on a heuristic path search; TUN mode routes through a SYSTEM helper service whose elevated PowerShell installer loses its own stderr; and the cancel flag is ignored for ~20 seconds of the TUN connect window.

The fixes below are ordered: the first three (Job Object tolerance, working directory, binary bundling) fix **Proxy mode** — the common case. The next four fix **TUN mode**. The last two close pid-reuse and graceful-stop races that affect both modes.

---

## 2. How v2rayN does it (the reference)

| Concern | v2rayN implementation | File |
|---|---|---|
| Binary discovery | `sing-box.exe` is **bundled in the MSI** at `bin/sing_box/sing-box.exe` and resolved by `CoreInfoManager.GetCoreExecFile` | `ServiceLib/Manager/CoreInfoManager.cs:32` |
| Spawn | `Process.Start()` with `CreateNoWindow=true`, redirected stdout/stderr → UI log | `ServiceLib/Services/ProcessService.cs:24-40` |
| Working directory | `Utils.GetBinConfigPath()` (the config/bin folder) — **explicit** | `ServiceLib/Manager/CoreManager.cs:371` |
| Lifetime tie | Windows Job Object, `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (`0x2000`) | `ServiceLib/Services/WindowsJobService.cs` |
| Job failure handling | **`try { _processJob?.AddProcess(handle); } catch { }`** — swallowed | `ServiceLib/Manager/CoreManager.cs:396-401` |
| Windows TUN privilege | The GUI app runs elevated (`ProcUtils.RebootAsAdmin`); sing-box is a normal child. No helper service, no per-connect UAC | `ServiceLib/Manager/CoreManager.cs:324-329, 360-389` |
| Stop | `_processService.StopAsync()` → `Process.Kill(true)` then `Kill()` | `ServiceLib/Services/ProcessService.cs:73-117` |
| Child handle kept | The `Process` instance is held in `_processService` for the run's lifetime → pid cannot be reused | `ServiceLib/Manager/CoreManager.cs:201, 236` |

The key word is **tolerance**: every Win32 call that can fail is either wrapped in `try/catch` or has a fallback. The architecture is "spawn a child, tie it to a Job, kill it on exit" — nothing more.

---

## 3. How KageVPN does it today

### macOS (`src-tauri/src/runner/`, works)

- **Proxy mode:** writes `supervisor.sh` to the data dir, spawns `/bin/sh supervisor.sh <bin> <config> <stop> <parent-pid> ...` detached. The supervisor runs sing-box, polls the parent pid every 0.5s, and kills sing-box if the parent dies. (`runner/mod.rs:156-172`, `runner/supervisor.sh:34-68`)
- **TUN mode:** one `osascript` admin prompt per app launch starts a root helper (`helper.sh`) that copies the engine to a root-only folder, re-checks its SHA-256, validates the config with `plutil`, then runs sing-box as root. Stop/down/ready/block files drive a pfctl kill switch. (`runner/mod.rs:52-154`, `runner/helper.sh`)
- The helper polls `helper.start`/`stop`/`down`/`ready`/`block`/`quit` files; nothing is trusted in the user's data dir.

### Windows (`src-tauri/src/runner_windows/`, broken)

- **Proxy mode:** `Command::new(binary).args(["run","-c"]).arg(config).creation_flags(CREATE_NO_WINDOW).spawn()`, stdout/stderr redirected to a file, then tied to a Job Object. A `watch()` thread polls a stop file every 500ms. (`runner_windows/mod.rs:72-143`)
- **TUN mode:** install a Windows Service (`KageHelper`) via one UAC prompt; the service runs `kage-vpn.exe --service`, listens on a named pipe, receives the config over the pipe, validates it, spawns sing-box as SYSTEM into its own Job Object, and kills it when the pipe closes. (`runner_windows/daemon.rs`, `service.rs`, `client.rs`)
- The service entry point is dispatched in `main.rs:5-9`:
  ```rust
  #[cfg(windows)]
  if std::env::args().any(|a| a == "--service") {
      let _ = kage_vpn_lib::run_service();
      return;
  }
  ```

### Side-by-side

| Concern | v2rayN (works) | KageVPN macOS (works) | KageVPN Windows (broken) |
|---|---|---|---|
| Binary on disk | Bundled in installer | `/opt/homebrew/bin` + managed download | `system_paths = &[]` + heuristic search + managed download |
| Spawn flags | `CreateNoWindow` | `Stdio::null()` in `/bin/sh` | `CREATE_NO_WINDOW` ✓ |
| CWD | `Utils.GetBinConfigPath()` | inherited; config uses absolute paths | **inherited — not set** |
| Job Object | `try/catch` (tolerant) | n/a (pid polling) | **fatal `?` propagation** |
| Windows TUN | GUI runs elevated; child = sing-box | n/a | SYSTEM helper service + named pipe |
| Per-connect UAC | None | One osascript prompt per launch | One `Start-Process -Verb RunAs` per install |
| Stop | `Process.Kill(true)` direct | stop file polled at 500ms | stop file polled at 500ms (proxy) / pipe `Stop` (TUN) |
| Child handle | `Process` instance held | pid from `$!` | **pid stored as `u32`; handle dropped** |
| Cancel during connect | n/a (no async connect) | `cancel` checked in `wait_cancellable` | **`cancel` ignored after `daemon::install`** |

---

## 4. Root causes and fixes

Each subsection names a bug, shows the buggy KageVPN code, shows the v2rayN code that does it right, and gives a drop-in fix.

### Bug 1 — Job Object assignment is fatal (blocks Proxy mode under nested jobs)

**Symptom:** the connect aborts with `"could not tie sing-box to the app"` whenever `AssignProcessToJobObject` returns 0. This happens when the app is itself inside a Job that doesn't allow breakaway (Visual Studio debugging, some corporate AppLocker silos, `tauri-plugin-single-instance` on some setups, Job-object-aware launchers). On Windows 7 it happens unconditionally for any process already in a job.

**Buggy code** — `src-tauri/src/runner_windows/mod.rs:95-115`:

```rust
fn job_for(child: &Child) -> Result<Job> {
    use std::os::windows::io::AsRawHandle;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(AppError::Launch("could not create a job object for sing-box".into()));
        }
        let job = Job(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        if SetInformationJobObject(job.0, JobObjectExtendedLimitInformation,
                                  (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size) == 0
            || AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) == 0
        {
            return Err(AppError::Launch("could not tie sing-box to the app".into()));  // ← fatal
        }
        Ok(job)
    }
}
```

and the caller in `start_plain`:

```rust
let pid = child.id();
*JOB.lock().unwrap() = Some(job_for(&child)?);   // ← ? propagates and kills the connect
```

**v2rayN does it right** — `ServiceLib/Manager/CoreManager.cs:391-402`:

```csharp
private void AddProcessJob(nint processHandle)
{
    if (Utils.IsWindows())
    {
        _processJob ??= new();
        try
        {
            _processJob?.AddProcess(processHandle);
        }
        catch { }   // ← a failed assignment NEVER aborts the connection
    }
}
```

**Fix** — separate the create-fail (fatal) from the assign-fail (tolerable), and log instead of aborting:

```rust
fn job_for(child: &Child) -> Result<Option<Job>> {
    use std::os::windows::io::AsRawHandle;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            // Real failure: log and continue without a job. The watch() thread still
            // kills sing-box on stop; we just lose the auto-kill-on-app-crash safety net.
            crate::applog::warn("could not create a job object for sing-box; crash cleanup is best-effort");
            return Ok(None);
        }
        let job = Job(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        if SetInformationJobObject(job.0, JobObjectExtendedLimitInformation,
                                  (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size) == 0
            || AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) == 0
        {
            // Nested-job / breakaway-denied case. v2rayN swallows this. Drop the job
            // so its handle doesn't leak; the child keeps running under its parent job.
            crate::applog::warn(format!(
                "could not tie sing-box to the app's job object (err={}); continuing without it",
                windows_sys::Win32::Foundation::GetLastError()
            ));
            return Ok(None);
        }
        Ok(Some(job))
    }
}
```

and the caller:

```rust
let pid = child.id();
*JOB.lock().unwrap() = job_for(&child)?;   // Option<Job>: None is fine
```

Update the `JOB` static to `Mutex<Option<Job>>` (it already is) and the `Drop` impl stays the same.

### Bug 2 — No working directory set on the sing-box child

**Symptom:** sing-box starts but immediately fails with `open geoip-cn.srs: no such file or directory` (or silently routes everything direct) because the config's `route.rule_set[].path` is relative and resolved against the wrong CWD. On Windows the CWD inherited by a GUI app launched from Explorer is usually `C:\Windows\System32` (for elevated launch) or the install dir — neither is where KageVPN keeps its `.srs` files.

**Buggy code** — `src-tauri/src/runner_windows/mod.rs:79-86`:

```rust
let child = Command::new(binary)
    .args(["run", "-c"])
    .arg(paths.config_file())
    .stdin(Stdio::null())
    .stdout(out.try_clone()?)
    .stderr(out)
    .creation_flags(CREATE_NO_WINDOW)
    .spawn()?;                          // ← no .current_dir(...)
```

**v2rayN sets it explicitly** — `ServiceLib/Manager/CoreManager.cs:360-376`:

```csharp
var procService = new ProcessService(
    fileName: fileName,
    arguments: string.Format(coreInfo.Arguments, ...),
    workingDirectory: Utils.GetBinConfigPath(),   // ← the config/bin folder
    ...
);
```

**Fix** — set the CWD to the data dir (where `config.json`, `rule-sets/`, and `sing-box.log` all live):

```rust
let child = Command::new(binary)
    .args(["run", "-c"])
    .arg(paths.config_file())
    .current_dir(paths.data_dir())          // ← so relative rule_set paths resolve
    .stdin(Stdio::null())
    .stdout(out.try_clone()?)
    .stderr(out)
    .creation_flags(CREATE_NO_WINDOW)
    .spawn()?;
```

Apply the same fix to the service side at `src-tauri/src/runner_windows/service.rs:175-184` (it already sets `current_dir(&run_dir)` there, which is correct — verify the config sent to the service uses absolute `.srs` paths, see Bug 6).

### Bug 3 — sing-box is not bundled; first-run discovery fails

**Symptom:** on a fresh Windows install with no system-wide sing-box, `core::locate(spec)` walks an empty `system_paths`, a handful of `windows_locations()` guesses, and `PATH`. If none match it returns `AppError::SingBoxMissing` and the connect button does nothing. The managed download only triggers from the Downloads UI, not from the connect flow.

**Buggy code** — `src-tauri/src/app_config.rs:77-86`:

```rust
pub const SING_BOX: CoreSpec = CoreSpec {
    id: "sing-box",
    name: "sing-box",
    releases_api: "https://api.github.com/repos/SagerNet/sing-box/releases?per_page=15",
    binary_name: if cfg!(windows) { "sing-box.exe" } else { "sing-box" },
    version_args: &["version"],
    min_version: "1.12.0",
    required_features: &["with_clash_api", "with_utls"],
    system_paths: if cfg!(windows) { &[] } else { &["/opt/homebrew/bin/sing-box", "/usr/local/bin/sing-box"] },
    // ← Windows: nothing bundled, nothing system-wide
};
```

**v2rayN bundles it in the installer** — `package-windows.ps1:533, 567-571`:

```powershell
Download-OfficialCore $singRelease 'SagerNet/sing-box' $singAsset 'sing-box.exe' $singDest $map.Machine @('libcronet.dll') (Join-Path $coreScratch 'sing-box')
...
$binDest = Join-Path $out 'bin'
Copy-Item -Path (Join-Path $binSource '*') -Destination $binDest -Recurse -Force
foreach ($core in @('xray/xray.exe', 'sing_box/sing-box.exe')) {
    $corePath = Join-Path $binDest $core
    if (-not (Test-Path -LiteralPath $corePath)) { throw "Required native core missing: $corePath" }
    Assert-Machine $corePath $map.Machine
}
```

So the user never has to find sing-box themselves.

**Fix (pick one):**

**Option A — bundle it (recommended, matches v2rayN).** In `src-tauri/tauri.conf.json`, add a bundle resource that ships `sing-box.exe` next to the app, and add the install dir to `windows_locations()`:

```rust
#[cfg(windows)]
fn windows_locations(binary: &str) -> Vec<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let under = |var: &str, rest: &str| std::env::var_os(var).map(|base| PathBuf::from(base).join(rest));
    let mut folders: Vec<PathBuf> = vec![];
    // 1. The app's own install folder (bundled engine). Highest priority.
    if let Some(dir) = exe_dir.as_ref() {
        folders.push(dir.join("bin").join(binary));      // .\bin\sing-box.exe
        folders.push(dir.join(binary));                   // .\sing-box.exe
    }
    folders.extend([
        under("ProgramFiles", "sing-box"),
        under("LOCALAPPDATA", r"Programs\sing-box"),
        under("LOCALAPPDATA", r"Microsoft\WinGet\Links"),
        under("USERPROFILE", r"scoop\shims"),
        under("ProgramData", r"chocolatey\bin"),
    ].into_iter().flatten());
    // ... keep the Downloads\sing-box-* fallback
    folders.into_iter().map(|folder| folder.join(binary)).collect()
}
```

**Option B — auto-trigger the managed download.** In the connect command, if `core::resolve()` returns `AppError::SingBoxMissing`, kick off the managed install (the same flow the Downloads UI uses) before reporting failure. This is what v2rayN effectively avoids by bundling.

### Bug 4 — TUN mode: elevated PowerShell installer loses its own stderr

**Symptom:** the helper service install fails (e.g. `sc.exe` denied, antivirus blocks script execution, `Set-Content` ACL issue) but the user sees only `"installing the Kage helper service failed (1)"` — no actionable detail. The `run_elevated` code captures the **launcher's** stderr, not the elevated script's, because `Start-Process -Verb RunAs` runs the elevated process in a separate session whose stdout/stderr don't come back.

**Buggy code** — `src-tauri/src/runner_windows/daemon.rs:95-128`:

```rust
async fn run_elevated(script: &str, cancel: Option<&AtomicBool>) -> Result<()> {
    let launcher = format!(
        "$p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden \
         -ArgumentList '-NoProfile','-EncodedCommand','{}'; exit $p.ExitCode",
        winservice::encode_script(script)
    );
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &launcher])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())        // ← captures the LAUNCHER's stderr, not the elevated script's
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    // ...
    return Err(if text.to_lowercase().contains("canceled") || text.to_lowercase().contains("cancelled") {
        AppError::Cancelled
    } else {
        AppError::Launch(format!("installing the Kage helper service failed ({status})"))  // ← no detail
    });
}
```

**v2rayN captures everything by writing to a log file.** It doesn't use `Start-Process -Verb RunAs` for the core install; it relies on the MSI (which runs elevated via the Burn bootstrapper) and writes verbose logs to a known path. For runtime elevation it uses `ProcUtils.RebootAsAdmin()` — the whole app restarts elevated, so child stderr comes back naturally.

**Fix** — write the elevated script's output to a temp file and read it back:

```rust
async fn run_elevated(script: &str, cancel: Option<&AtomicBool>) -> Result<()> {
    // The elevated process can't pipe back through Start-Process -Verb RunAs, so it writes
    // its transcript to a temp file the user can read and the app can show.
    let log_path = std::env::temp_dir().join(format!("kage-install-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log_path);
    let wrapper = format!(
        "$ErrorActionPreference = 'Continue'; \
         Start-Transcript -Path {log} -Force | Out-Null; \
         try {{\n{script}\n}} catch {{\n  Write-Output \"ERROR: $($_.Exception.Message)\";\n  exit 1;\n}} finally {{\n  Stop-Transcript | Out-Null;\n}}",
        log = ps_quote(&log_path.to_string_lossy()),
        script = script,
    );
    let launcher = format!(
        "$p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden \
         -ArgumentList '-NoProfile','-EncodedCommand','{enc}'; exit $p.ExitCode",
        enc = winservice::encode_script(&wrapper)
    );
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &launcher])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;

    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            // Read what the elevated script actually said.
            let detail = std::fs::read_to_string(&log_path).unwrap_or_default();
            let last_error = detail.lines()
                .rev()
                .find(|l| l.starts_with("ERROR:"))
                .map(|l| l.trim_start_matches("ERROR: ").to_string())
                .unwrap_or_else(|| detail.lines().last().unwrap_or("(no output)").to_string());
            return Err(AppError::Launch(format!(
                "installing the Kage helper service failed ({status}): {last_error}"
            )));
        }
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            let _ = child.kill();
            return Err(AppError::Cancelled);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
```

### Bug 5 — TUN mode: cancel is ignored after `daemon::install`

**Symptom:** the user clicks Disconnect during the ~20-second window where the app is starting the service (`ensure_running`, up to 10s) or connecting to the pipe (`client::start`, up to 10s). The `cancel` flag is checked only inside `daemon::install`, so the connect runs to completion and then immediately stops — or worse, hangs the full 20s before failing.

**Buggy code** — `src-tauri/src/runner_windows/mod.rs:63-70`:

```rust
async fn start_tun(paths: &AppPaths, binary: &Path, cancel: &AtomicBool) -> Result<u32> {
    if !daemon::installed() || !daemon::binary_current(binary) {
        daemon::install(paths, binary, Some(cancel)).await?;
    }
    daemon::ensure_running()?;                    // ← cancel not checked, up to 10s
    let config = serde_json::from_slice(&std::fs::read(paths.config_file())?).map_err(...)?;
    client::start(config)                         // ← cancel not checked, up to 10s pipe retry
}
```

**v2rayN polls cancellation throughout its async wait** — see `CoreManager.WaitForProxyPort` which loops on `rootToken.IsCancellationRequested` (`CoreManager.cs:264-311`).

**Fix** — thread `cancel` through and check it between every step:

```rust
async fn start_tun(paths: &AppPaths, binary: &Path, cancel: &AtomicBool) -> Result<u32> {
    if !daemon::installed() || !daemon::binary_current(binary) {
        daemon::install(paths, binary, Some(cancel)).await?;
    }
    if cancel.load(Ordering::SeqCst) { return Err(AppError::Cancelled); }
    daemon::ensure_running()?;
    if cancel.load(Ordering::SeqCst) { return Err(AppError::Cancelled); }
    let config = serde_json::from_slice(&std::fs::read(paths.config_file())?)
        .map_err(|e| AppError::Launch(format!("unreadable configuration: {e}")))?;
    // client::start already retries the pipe for 10s; pass cancel so it can bail early.
    client::start(config, cancel)
}
```

and update `client::start` / `connect` to take the flag:

```rust
pub fn start(config: serde_json::Value, cancel: &AtomicBool) -> Result<u32> {
    let mut pipe = connect(cancel)?;
    let reply = ask(&mut pipe, &Request::Start { config })?;
    let pid = reply.pid.ok_or_else(|| AppError::Launch("the helper did not report sing-box's pid".into()))?;
    *PIPE.lock().unwrap() = Some(pipe);
    Ok(pid)
}

fn connect(cancel: &AtomicBool) -> Result<File> {
    let started = Instant::now();
    loop {
        if cancel.load(Ordering::SeqCst) { return Err(AppError::Cancelled); }
        match OpenOptions::new().read(true).write(true).open(PIPE_NAME) {
            Ok(pipe) => return Ok(pipe),
            Err(error) if started.elapsed() < CONNECT_WAIT => {
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(error) => return Err(AppError::Launch(format!("could not reach the Kage helper service: {error}"))),
        }
    }
}
```

### Bug 6 — TUN config sent to the service must use absolute `.srs` paths

**Symptom:** the service validates the config (`winservice::validate_config`) and rejects any `route.rule_set[].path` that isn't an absolute Windows `.srs` path. If the app generates the config with Mac-style absolute paths (`/Users/.../rule-sets/geoip-cn.srs`) or relative paths (`geoip-cn.srs`), the service refuses with `"a rule set path is not allowed"` and the connect fails.

**The validator** — `src-tauri/src/winservice.rs:80-93, 114-117`:

```rust
if let Some(sets) = object.get("route").and_then(|r| r.get("rule_set")).and_then(Value::as_array) {
    for set in sets {
        match set.get("type").and_then(Value::as_str) {
            Some("local") => {
                let path = set.get("path").and_then(Value::as_str).unwrap_or_default();
                if !is_absolute_windows_path(path) || !path.to_ascii_lowercase().ends_with(".srs") || path.contains("..") {
                    return Err(format!("a rule set path is not allowed: {path}"));
                }
            }
            _ => return Err("only local rule sets are allowed".into()),
        }
    }
}

fn is_absolute_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}
```

This is correct on the service side. The bug is on the **generator** side: the config builder must emit Windows-style absolute paths when running on Windows.

**Fix** — in whichever module builds `route.rule_set[].path` (search `src-tauri/src/` for `rule_set` / `rule-sets`), normalize the path:

```rust
#[cfg(windows)]
fn rule_set_path(paths: &AppPaths, file: &str) -> String {
    // Always absolute, always backslash, always .srs — what winservice::validate_config expects.
    paths.rule_sets_dir().join(file).with_extension("srs")
        .to_string_lossy().replace('/', r"\")
}

#[cfg(not(windows))]
fn rule_set_path(paths: &AppPaths, file: &str) -> String {
    paths.rule_sets_dir().join(file).with_extension("srs")
        .to_string_lossy()
}
```

Verify by searching the codebase for where the config is generated:

```bash
grep -rn "rule_set\|rule-sets\|\.srs" src-tauri/src/ | grep -v test
```

and replacing every emitted path with the helper above.

### Bug 7 — `request_stop` writes a stop file that the TUN service never reads

**Symptom:** during the brief window between `daemon::install` returning and `client::start` succeeding, `client::is_connected()` is false, so `request_stop` writes `paths.stop_file()` — but the TUN service doesn't watch any stop file, it only watches the pipe. The stop is lost.

**Buggy code** — `src-tauri/src/runner_windows/mod.rs:145-152`:

```rust
pub fn request_stop(paths: &AppPaths) -> Result<()> {
    if client::is_connected() {
        client::stop();
        return Ok(());
    }
    std::fs::write(paths.stop_file(), b"")?;    // ← only the proxy watch() thread reads this
    Ok(())
}
```

**Fix** — set a flag the connect loop checks; if the pipe later comes up, send `Stop` immediately:

```rust
use std::sync::atomic::{AtomicBool as StopRequested, Ordering};

static STOP_REQUESTED: StopRequested = StopRequested::new(false);

pub fn request_stop(paths: &AppPaths) -> Result<()> {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    if client::is_connected() {
        client::stop();
    } else {
        // No pipe yet: the connect loop will see STOP_REQUESTED and bail.
        let _ = std::fs::write(paths.stop_file(), b"");
    }
    Ok(())
}
```

and clear it at the start of `start_tun`:

```rust
async fn start_tun(paths: &AppPaths, binary: &Path, cancel: &AtomicBool) -> Result<u32> {
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    // ... rest as in Bug 5 fix
}
```

Check `STOP_REQUESTED` in the connect loop between `daemon::install`, `ensure_running`, and `client::start`.

### Bug 8 — `is_alive(pid)` is a pid-reuse race

**Symptom:** after sing-box exits, Windows may reuse its pid for an unrelated process. `is_alive(sing_box_pid)` then returns `true` for that unrelated process, so the UI shows "connected" while no tunnel exists.

**Buggy code** — `src-tauri/src/runner_windows/mod.rs:168-180`:

```rust
pub fn is_alive(pid: u32) -> bool {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() { return false; }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32     // ← after exit, pid can be reused
    }
}
```

**v2rayN avoids this by holding the `Process` instance** — `ServiceLib/Manager/CoreManager.cs:201, 236`:

```csharp
_processService = proc;   // Process instance kept alive → handle stays open → pid cannot be reused
```

**Fix** — keep the `Child` (which holds the handle) in a static, mirroring the service's `RUN: Mutex<Option<(Child, Job)>>`:

```rust
use std::sync::Mutex;
static CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);

fn start_plain(paths: &AppPaths, binary: &Path) -> Result<u32> {
    // ... spawn as today ...
    let pid = child.id();
    // Hold the Child so its handle stays open and the pid cannot be reused
    // while we might still be asked about it.
    *CHILD.lock().unwrap() = Some(child_try_clone(&child)?);  // see note
    // ... but the watch() thread needs the real Child to wait on it.
    // Simplest: store the Child in CHILD, and have watch() take it out.
}
```

Cleaner restructure: store the `Child` in `CHILD`, have `watch()` take ownership via `CHILD.lock().unwrap().take()`, and have `is_alive` check the stored handle instead of re-opening by pid:

```rust
pub fn is_alive(_pid: u32) -> bool {
    let mut guard = CHILD.lock().unwrap();
    match guard.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(None) => true,
            _ => { *guard = None; false }
        },
        None => false,
    }
}
```

This matches the service-side pattern at `runner_windows/service.rs:32` and `:153-158`.

### Bug 9 — Graceful stop has up to 500 ms latency and no fallback

**Symptom:** `request_stop` writes a file; the `watch()` thread polls every 500 ms. If the thread panicked or is stalled, sing-box keeps running and holds the SOCKS port, so a reconnect fails with "address in use". On macOS the supervisor polls at the same rate, but the shell `kill` is unconditional on exit.

**Buggy code** — `src-tauri/src/runner_windows/mod.rs:118-129`:

```rust
fn watch(mut child: Child, stop: &Path, errlog: &Path, paths: &AppPaths) {
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() { break Some(status); }
        if stop.exists() {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(POLL);          // ← 500 ms latency
    };
    // ...
}
```

**v2rayN kills directly** — `ServiceLib/Services/ProcessService.cs:73-117`:

```csharp
public async Task StopAsync() {
    if (_process.HasExited) return;
    try { _process.CancelOutputRead(); } catch { }
    try { _process.CancelErrorRead(); } catch { }
    try { if (Utils.IsNonWindows()) _process.Kill(true); } catch { }
    try { _process.Kill(); } catch { }
    await Task.Delay(100);
}
```

**Fix** — expose a direct kill alongside the stop-file watcher:

```rust
/// Direct kill, called by request_stop for an immediate disconnect.
pub fn kill_child() {
    if let Some(mut child) = CHILD.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    *JOB.lock().unwrap() = None;   // drops the Job, which would kill the child anyway
}

pub fn request_stop(paths: &AppPaths) -> Result<()> {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    if client::is_connected() {
        client::stop();
        return Ok(());
    }
    kill_child();                                   // ← immediate, no 500 ms wait
    let _ = std::fs::write(paths.stop_file(), b"");
    Ok(())
}
```

Keep the `watch()` thread as a backstop for the case where the app crashes before `kill_child` runs (the Job Object handles that too, but the watch thread also restores the system proxy via `sysproxy::restore_after_crash`).

---

## 5. Consider the simpler v2rayN approach for Windows TUN

Your Windows TUN architecture (SYSTEM helper service + named pipe + config validation) is **more secure** than v2rayN's: sing-box runs as SYSTEM only when needed, the service re-hashes the engine at every start, and the config is vetted against a forbidden-keys list. But it has ~6 moving parts that each add a failure mode (Bugs 4–7 above).

v2rayN's Windows TUN is dramatically simpler and is what "just works" for most users:

- The GUI app runs elevated when TUN is on (`ProcUtils.RebootAsAdmin()`).
- sing-box is spawned as a **direct child** of the elevated GUI, tied to a Job Object.
- No helper service, no named pipe, no per-connect UAC, no `whoami /user` SID lookup, no SDDL.
- The Job Object kills sing-box if the GUI dies.

If you want the Windows build to ship sooner, consider an **Option C** for Bug 4–7: drop the helper service entirely for Windows TUN and do what v2rayN does — prompt the user once to relaunch the app as admin (or detect TUN enable and `RebootAsAdmin`), then spawn sing-box directly into a Job Object. You keep the macOS root helper (it's needed for pfctl) and the Windows Proxy mode (no elevation needed). The trade-off is that sing-box runs with the elevated user's full token, not as SYSTEM — which is fine for a personal VPN client.

Sketch:

```rust
// runner_windows/mod.rs — TUN mode without a helper service
async fn start_tun(paths: &AppPaths, binary: &Path, cancel: &AtomicBool) -> Result<u32> {
    // 1. Ensure we're elevated. If not, return a special error the UI turns into
    //    "Relaunch as administrator to use TUN mode."
    if !is_elevated() {
        return Err(AppError::NeedsElevation);
    }
    // 2. Remove any stale wintun adapter (v2rayN does this in WindowsUtils.RemoveTunDevice).
    remove_tun_device()?;
    // 3. Same spawn path as Proxy mode, just with the TUN config.
    start_plain(paths, binary)
}

fn is_elevated() -> bool {
    // windows-sys: OpenProcessToken + GetTokenInformation(TokenElevation)
    // ...
}
```

This collapses Bugs 4, 5, 6, 7 into "already handled by the Proxy path you've already fixed with Bugs 1–3." You can keep the helper-service code behind a `feature = "system-service"` flag for users who want the harder-security mode later.

---

## 6. Remediation plan (ordered)

Priority is "what makes the most Windows installs connect, fastest."

| # | Fix | Mode | Effort | Impact |
|---|---|---|---|---|
| 1 | Bug 1: tolerate Job Object assignment failure | Proxy | S | Unblocks users running under nested jobs / VS debugger |
| 2 | Bug 2: set `current_dir(paths.data_dir())` | Proxy | S | Fixes "no such file" routing failures |
| 3 | Bug 3: bundle `sing-box.exe` in the installer (Option A) | Both | M | Eliminates first-run "sing-box missing" |
| 4 | Bug 8: hold `Child` handle, fix `is_alive` | Both | S | Removes pid-reuse false "connected" |
| 5 | Bug 9: direct `kill_child()` in `request_stop` | Both | S | Removes "address in use" on reconnect |
| 6 | Bug 4: capture elevated PowerShell transcript | TUN | M | Makes install failures actionable |
| 7 | Bug 6: emit absolute Windows `.srs` paths in config | TUN | S | Stops service-side config rejection |
| 8 | Bug 5: thread `cancel` through `start_tun` | TUN | S | Honors Disconnect during connect |
| 9 | Bug 7: `STOP_REQUESTED` flag for the no-pipe window | TUN | S | Honors Disconnect during pipe retry |
| 10 | (Optional) Section 5: drop the helper service, do v2rayN-style elevated child | TUN | M | Removes Bugs 4–7 entirely; ship faster |

After 1–5, **Proxy mode should connect on Windows** in all the common cases. After 6–9 (or 10), **TUN mode** should too.

---

## 7. Test checklist

Run each on a clean Windows 10 and Windows 11 VM, standard user account, UAC at default level.

**Proxy mode**
- [ ] Install, click Connect with no system sing-box → app either bundles one (Bug 3 fix) or auto-downloads it.
- [ ] Connect with a `route.rule_set` containing a relative path → resolves against `data_dir`, no "no such file" in `sing-box.stderr.log` (Bug 2).
- [ ] Launch the app from within a Job (e.g. `cmd /c start /wait KageVPN.exe` from a `cmd` launched by `explorer`) → connect still succeeds; `applog` shows the "continuing without job" warning (Bug 1).
- [ ] Disconnect → `sing-box.exe` gone from Task Manager within 100 ms (Bug 9).
- [ ] Kill `kage-vpn.exe` from Task Manager → `sing-box.exe` gone within 1 s (Job Object).
- [ ] Connect, wait 10 s, disconnect, connect again → no "address already in use" (Bug 9).

**TUN mode**
- [ ] First TUN connect → UAC prompt appears once; service installs; `KageHelper` visible in `services.msc`.
- [ ] Force the install script to fail (e.g. set `%ProgramData%` read-only first) → error message includes the actual PowerShell error line, not just "(1)" (Bug 4).
- [ ] Click Disconnect during the UAC prompt → connect aborts promptly, not after 20 s (Bug 5).
- [ ] Click Disconnect during the 10 s pipe-connect window → connect aborts promptly (Bugs 5, 7).
- [ ] Inspect the generated config at `%ProgramData%\Kage\run\config.json` → every `route.rule_set[].path` is an absolute `C:\...\*.srs` (Bug 6).
- [ ] TUN connect, kill `kage-vpn.exe` → service sees pipe close, kills sing-box within 1 s.
- [ ] TUN connect, then `sc stop KageHelper` → sing-box dies (Job Object inside the service).

**Cross-mode**
- [ ] Switch Proxy → TUN → Proxy without restarting the app → no orphaned `sing-box.exe` (Bug 9).
- [ ] `is_alive(pid)` returns false within 1 s of sing-box exiting, and stays false after pid reuse (Bug 8).

---

## 8. Files to change

| File | Bugs |
|---|---|
| `src-tauri/src/runner_windows/mod.rs` | 1, 2, 5, 7, 8, 9 |
| `src-tauri/src/runner_windows/daemon.rs` | 4 |
| `src-tauri/src/runner_windows/client.rs` | 5 |
| `src-tauri/src/winservice.rs` | (no change; validator is correct — Bug 6 is on the generator) |
| `src-tauri/src/app_config.rs` | 3 (Option A: add install dir to `windows_locations`) |
| `src-tauri/tauri.conf.json` | 3 (Option A: bundle `sing-box.exe` as a resource) |
| config generator (search `grep -rn "rule_set" src-tauri/src/`) | 6 |
| `src-tauri/src/main.rs` | (no change; `--service` dispatch is correct) |

---

## 9. What v2rayN gets right that's worth copying verbatim

1. **`try { } catch { }` around every Win32 call that can fail.** KageVPN's `?` propagation turns recoverable Win32 quirks into fatal connect failures.
2. **Bundle the core in the installer.** Discovery is never a user problem.
3. **Set the working directory.** One line (`Utils.GetBinConfigPath()`) eliminates a whole class of relative-path bugs.
4. **Hold the `Process` instance.** The handle stays open, the pid can't be reused, and `HasExited` is reliable.
5. **On Windows, run the GUI elevated for TUN.** No helper service, no IPC, no per-connect UAC. The Job Object handles cleanup.
6. **`CreateNoWindow = true` + redirected stdout/stderr into the UI log.** KageVPN already does this — keep it.

The macOS port already follows patterns 1 (shell `|| true`), 4 (`$!` polled), and 6 (`>>"$errlog" 2>&1`). The Windows port just needs the same tolerance applied to the Win32 calls.
