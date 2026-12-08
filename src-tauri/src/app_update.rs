use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};
use tokio::time::sleep;

use crate::app_config::{self, APP_UPDATE_FEED, APP_UPDATE_PUBKEY};
use crate::downloads::{self, DownloadProvider, Guard, Kind, Reporter, Stage, UpdatePolicy};
use crate::error::{AppError, Result};
use crate::session::State as Conn;
use crate::state::AppState;

const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
const CANCEL_POLL: Duration = Duration::from_millis(150);
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a download may go without receiving a single byte before it is given up on.
const STALL_AFTER: Duration = Duration::from_secs(30);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppUpdateSettings {
    pub policy: UpdatePolicy,
    pub last_check: u64,
}

impl Default for AppUpdateSettings {
    fn default() -> Self {
        Self { policy: UpdatePolicy::Ask, last_check: 0 }
    }
}

/// The feed and key, or `None` when this build has app updates switched off.
fn configured() -> Option<(&'static str, &'static str)> {
    Some((APP_UPDATE_FEED?, APP_UPDATE_PUBKEY?))
}

fn failure(e: tauri_plugin_updater::Error) -> AppError {
    match e {
        tauri_plugin_updater::Error::ReleaseNotFound => {
            AppError::Launch("update check failed: no published release was found at the update address yet".into())
        }
        e => AppError::Launch(format!("update check failed: {e}")),
    }
}

fn build_updater<R: Runtime>(app: &AppHandle<R>, feed: &str, key: &str) -> Result<Updater> {
    build_updater_via(app, feed, key, None)
}

fn build_updater_via<R: Runtime>(app: &AppHandle<R>, feed: &str, key: &str, proxy: Option<&str>) -> Result<Updater> {
    let feed = feed.parse().map_err(|_| AppError::Invalid("the update feed address is not valid".into()))?;
    let mut builder = app.updater_builder().endpoints(vec![feed]).map_err(failure)?.pubkey(key).timeout(CHECK_TIMEOUT);
    if let Some(proxy) = proxy.and_then(|p| p.parse().ok()) {
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(failure)
}

async fn check_for_update(app: &AppHandle) -> Result<Option<Update>> {
    let (feed, key) = configured().ok_or_else(|| AppError::Invalid("app updates are not set up in this build".into()))?;
    if let Some(proxy) = crate::session::tunnel_proxy(app) {
        if let Ok(found) = build_updater_via(app, feed, key, Some(&proxy))?.check().await {
            return Ok(found);
        }
    }
    build_updater(app, feed, key)?.check().await.map_err(failure)
}

/// Downloads and installs the app's own new version.
pub struct AppProvider {
    pub app: AppHandle,
}

impl DownloadProvider for AppProvider {
    type Release = Update;

    fn id(&self) -> String {
        "app".into()
    }

    fn kind(&self) -> Kind {
        Kind::App
    }

    fn name(&self) -> String {
        app_config::APP_NAME.into()
    }

    fn version_of(&self, release: &Update) -> String {
        release.version.clone()
    }

    fn success_message(&self, version: &str) -> String {
        format!("Version {version} is installed. Restart to start using it.")
    }

    async fn resolve(&self, _version: Option<&str>) -> Result<Update> {
        check_for_update(&self.app).await?.ok_or_else(|| AppError::Invalid("you already have the latest version".into()))
    }

    async fn install(&self, _app: &AppHandle, release: &Update, reporter: &Reporter) -> Result<()> {
        let started = Instant::now();
        let last_progress = Arc::new(AtomicU64::new(0));
        let progress = last_progress.clone();
        let mut received = 0u64;
        let download = release.download(
            move |chunk, total| {
                received += chunk as u64;
                progress.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
                reporter.report(Stage::Download, received, total.unwrap_or(0));
            },
            || reporter.report(Stage::Verify, 0, 0),
        );
        let watchdog = async {
            loop {
                sleep(CANCEL_POLL).await;
                if reporter.cancelled() {
                    return AppError::Launch("download cancelled".into());
                }
                let idle = started.elapsed().as_millis() as u64 - last_progress.load(Ordering::Relaxed);
                if Duration::from_millis(idle) >= STALL_AFTER {
                    return AppError::Launch("the update download stalled, check your connection and try again".into());
                }
            }
        };
        let bytes = tokio::select! {
            result = download => result.map_err(|e| AppError::Launch(format!("update download failed: {e}")))?,
            error = watchdog => return Err(error),
        };

        reporter.report(Stage::Install, 0, 0);
        release.install(bytes).map_err(|e| AppError::Launch(format!("could not install the update: {e}")))?;
        reporter.report(Stage::Done, 0, 0);
        Ok(())
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn stamp_check(state: &AppState) {
    let mut store = state.store.lock().unwrap();
    let mut settings = store.app_update();
    settings.last_check = now_secs();
    let _ = store.set_app_update(settings);
}

pub fn spawn_background_check(app: AppHandle) {
    if configured().is_none() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let settings = state.store.lock().unwrap().app_update();
        if settings.policy == UpdatePolicy::Off || now_secs().saturating_sub(settings.last_check) < CHECK_INTERVAL_SECS {
            return;
        }
        let Ok(Some(update)) = check_for_update(&app).await else {
            stamp_check(&state);
            return;
        };
        let provider = AppProvider { app: app.clone() };
        match settings.policy {
            UpdatePolicy::Auto => {
                if let Ok(guard) = Guard::acquire(&app) {
                    downloads::run_guarded(&app, &provider, Some(&update.version), guard).await;
                }
            }
            _ => downloads::announce_available(&app, &provider, &update.version),
        }
        stamp_check(&state);
    });
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInfo {
    version: String,
    notes: Option<String>,
}

#[tauri::command]
pub async fn app_update_check(state: State<'_, AppState>, app: AppHandle) -> Result<Option<AppUpdateInfo>> {
    let found = check_for_update(&app).await?;
    stamp_check(&state);
    Ok(found.map(|u| AppUpdateInfo { version: u.version, notes: u.body }))
}

#[tauri::command]
pub fn app_update_install(app: AppHandle) -> Result<()> {
    downloads::spawn_install(app.clone(), AppProvider { app }, None)
}

#[tauri::command]
pub fn app_update_settings(state: State<AppState>) -> AppUpdateSettings {
    state.store.lock().unwrap().app_update()
}

#[tauri::command]
pub fn set_app_update_policy(state: State<AppState>, policy: UpdatePolicy) -> Result<()> {
    let mut store = state.store.lock().unwrap();
    let mut settings = store.app_update();
    settings.policy = policy;
    store.set_app_update(settings)
}

#[cfg(target_os = "macos")]
fn app_bundle_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // Inside a macOS bundle: <Name>.app/Contents/MacOS/<binary>
    let macos_dir = exe.parent()?;
    let contents_dir = macos_dir.parent()?;
    let bundle = contents_dir.parent()?;
    (macos_dir.file_name()? == "MacOS"
        && contents_dir.file_name()? == "Contents"
        && bundle.extension().and_then(|e| e.to_str()) == Some("app"))
    .then(|| bundle.to_path_buf())
}

fn relaunch_after_exit(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        if let Some(bundle) = app_bundle_path() {
            let spawned = std::process::Command::new("/bin/sh")
                .args(["-c", "sleep 0.6; open -n \"$1\"", "_"])
                .arg(&bundle)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            if spawned.is_ok() {
                app.exit(0);
                return;
            }
        }
        app.restart();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(exe) = std::env::current_exe() {
            let script = format!("timeout /t 1 /nobreak > nul && start \"\" \"{}\"", exe.display());
            let spawned = std::process::Command::new("cmd")
                .args(["/C", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            if spawned.is_ok() {
                app.exit(0);
                return;
            }
        }
        app.restart();
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        app.restart();
    }
}

#[tauri::command]
pub fn app_restart(app: AppHandle, state: State<AppState>, force: bool) -> Result<()> {
    if !force && state.status.lock().unwrap().state != Conn::Disconnected {
        return Err(AppError::Invalid("restarting will disconnect the VPN".into()));
    }
    tauri::async_runtime::spawn(async move {
        let _ = crate::session::disconnect(&app).await;
        relaunch_after_exit(&app);
    });
    Ok(())
}

#[cfg(test)]
#[path = "tests/app_update.rs"]
mod tests;
