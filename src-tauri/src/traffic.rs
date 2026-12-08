use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::time::sleep;

use crate::config::clash_port;
use crate::error::Result;
use crate::state::AppState;
use crate::{applog, session, tray, usage};

const HISTORY_LEN: usize = 60;
const CONNECT_ATTEMPTS: u32 = 10;
const RETRY_DELAY: Duration = Duration::from_millis(300);
/// Downstream throughput (bytes/sec) high enough to prove packets are actively returning through the tunnel.
pub const ACTIVE_DOWN_THRESHOLD: u64 = 512;

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Sample {
    pub up: u64,
    pub down: u64,
}

#[derive(Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Traffic {
    pub up: u64,
    pub down: u64,
    pub total_up: u64,
    pub total_down: u64,
}

#[derive(Default)]
pub struct TrafficState {
    current: Traffic,
    history: VecDeque<Sample>,
    last_active_at: Option<Instant>,
}

impl TrafficState {
    fn record(&mut self, sample: Sample) -> Traffic {
        self.record_at(sample, Instant::now())
    }

    pub(crate) fn record_at(&mut self, sample: Sample, now: Instant) -> Traffic {
        self.current = Traffic {
            up: sample.up,
            down: sample.down,
            total_up: self.current.total_up.saturating_add(sample.up),
            total_down: self.current.total_down.saturating_add(sample.down),
        };
        if sample.down >= ACTIVE_DOWN_THRESHOLD {
            self.last_active_at = Some(now);
        }
        self.history.push_back(sample);
        if self.history.len() > HISTORY_LEN {
            self.history.pop_front();
        }
        self.current
    }

    pub fn active_within(&self, window: Duration, now: Instant) -> bool {
        self.last_active_at.is_some_and(|at| now.saturating_duration_since(at) <= window)
    }

    pub fn snapshot(&self) -> (Traffic, Vec<Sample>) {
        (self.current, self.history.iter().copied().collect())
    }
}

/// True when the tunnel has received real downstream traffic within `window`.
pub fn has_recent_traffic(app: &AppHandle, window: Duration) -> bool {
    app.state::<AppState>().traffic.lock().unwrap().active_within(window, Instant::now())
}

pub fn spawn(app: AppHandle, pid: u32, secret: String) {
    tauri::async_runtime::spawn(async move {
        let streamed = match stream(&app, pid, &secret).await {
            Ok(streamed) => streamed,
            Err(error) => {
                applog::warn(format!("traffic stream failed (pid {pid}): {error}"));
                false
            }
        };
        let current = *app.state::<AppState>().pid.lock().unwrap();
        match current {
            Some(active) if active == pid => {
                applog::warn(format!("traffic stream ended while connected (pid {pid}, had data: {streamed})"));
                if streamed {
                    session::tunnel_lost(&app, pid).await;
                }
            }
            _ => reset(&app),
        }
    });
}

pub fn reset(app: &AppHandle) {
    let state = app.state::<AppState>();
    *state.traffic.lock().unwrap() = TrafficState::default();
    state.usage.flush();
    let _ = app.emit("traffic", Traffic::default());
    tray::set_speed(app, None);
}

async fn stream(app: &AppHandle, pid: u32, secret: &str) -> Result<bool> {
    let client = reqwest::Client::builder().no_proxy().build()?;
    let url = format!("http://127.0.0.1:{}/traffic", clash_port());

    let mut response = None;
    for _ in 0..CONNECT_ATTEMPTS {
        match client.get(&url).bearer_auth(secret).send().await {
            Ok(r) if r.status().is_success() => {
                response = Some(r);
                break;
            }
            _ => sleep(RETRY_DELAY).await,
        }
    }
    let Some(mut response) = response else { return Ok(false) };

    let state = app.state::<AppState>();
    let mut buffer = String::new();
    while let Some(chunk) = response.chunk().await? {
        if *state.pid.lock().unwrap() != Some(pid) {
            break;
        }
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buffer.find('\n') {
            let line: String = buffer.drain(..=end).collect();
            if let Ok(sample) = serde_json::from_str::<Sample>(line.trim()) {
                publish(app, sample);
            }
        }
    }
    Ok(true)
}

fn publish(app: &AppHandle, sample: Sample) {
    let state = app.state::<AppState>();
    record_usage(app, &sample);
    let traffic = state.traffic.lock().unwrap().record(sample);
    let _ = app.emit("traffic", traffic);
    tray::set_speed(app, Some(traffic));
}

fn record_usage(app: &AppHandle, sample: &Sample) {
    let state = app.state::<AppState>();
    if state.store.lock().unwrap().usage_settings().paused {
        return;
    }
    let mode = state.status.lock().unwrap().mode;
    state.usage.record_sample(&usage::collector::current_profile(app), mode.as_str(), sample.up, sample.down);
    if state.usage.flush_due() {
        state.usage.flush();
        usage::quota::check(app);
    }
}

#[cfg(test)]
#[path = "tests/traffic.rs"]
mod tests;
