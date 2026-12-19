//! Lightweight high-signal local telemetry for `twm`.
//!
//! Flushes at most once every 60 seconds (off-thread) into
//! `$XDG_DATA_HOME/twm/telemetry/YYYY-MM-DD.ndjson`:
//! - `health`: 1/min snapshot of `rss_kb`, `pss_kb`, `private_dirty_kb`, `open_fds`,
//!   and battery `%` / discharge `mW` (catches memory/FD leaks & idle drain)
//! - `frame_pacing`: `frames_total`, `frames_over_8ms`, `frames_over_16ms`, `frames_over_33ms`
//! - `counts`: high-signal usage counters (spawns, overlays, keybinds, events)
//! - `latencies`: bucketed microsecond histograms
//! - `markers`: rare lifecycle markers (e.g. VT switch, suspend/resume)
//! - `errors`: deduplicated warnings/errors (interactive app exits filtered out)
//!
//! Disabled for disk persistence in unit tests (`cfg!(test)`) and headless/CI
//! backends unless `TWM_TELEMETRY=1` is explicitly set.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const FLUSH_INTERVAL_SECS: u64 = 60;
const MAX_ERRORS_PER_FLUSH: usize = 200;
const MAX_ERROR_MSG_LEN: usize = 240;

/// Microsecond upper bounds for the 10 latency histogram buckets.
/// Bucket 0: <= 100 us
/// Bucket 1: <= 500 us
/// Bucket 2: <= 1_000 us (1 ms)
/// Bucket 3: <= 2_000 us (2 ms)
/// Bucket 4: <= 4_000 us (4 ms)
/// Bucket 5: <= 8_000 us (8 ms)
/// Bucket 6: <= 16_000 us (16 ms)
/// Bucket 7: <= 33_000 us (33 ms)
/// Bucket 8: <= 100_000 us (100 ms)
/// Bucket 9: > 100_000 us
pub const LATENCY_BUCKET_BOUNDS_US: [u64; 9] = [
    100, 500, 1_000, 2_000, 4_000, 8_000, 16_000, 33_000, 100_000,
];

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LatencyStats {
    pub count: u64,
    pub total_us: u64,
    pub max_us: u64,
    pub buckets: [u64; 10],
}

impl LatencyStats {
    pub fn record(&mut self, us: u64) {
        self.count = self.count.saturating_add(1);
        self.total_us = self.total_us.saturating_add(us);
        if us > self.max_us {
            self.max_us = us;
        }
        let idx = LATENCY_BUCKET_BOUNDS_US
            .iter()
            .position(|&bound| us <= bound)
            .unwrap_or(9);
        self.buckets[idx] = self.buckets[idx].saturating_add(1);
    }

    pub fn merge(&mut self, other: &LatencyStats) {
        self.count = self.count.saturating_add(other.count);
        self.total_us = self.total_us.saturating_add(other.total_us);
        if other.max_us > self.max_us {
            self.max_us = other.max_us;
        }
        for (dst, src) in self.buckets.iter_mut().zip(other.buckets.iter()) {
            *dst = dst.saturating_add(*src);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorRecord {
    pub category: String,
    pub message: String,
    pub count: u64,
    pub first_ts: u64,
    pub last_ts: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FramePacing {
    pub frames_total: u64,
    pub frames_over_8ms: u64,
    pub frames_over_16ms: u64,
    pub frames_over_33ms: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthSnapshot {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rss_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pss_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_dirty_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_fds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_mw: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryChunk {
    pub ts: u64,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<HealthSnapshot>,
    #[serde(default)]
    pub frame_pacing: FramePacing,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub latencies: BTreeMap<String, LatencyStats>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<String>,
    #[serde(default)]
    pub errors: Vec<ErrorRecord>,
}

#[derive(Debug)]
struct TelemetryStore {
    persist_enabled: bool,
    data_dir: PathBuf,
    session_id: String,
    counts: BTreeMap<String, u64>,
    latencies: BTreeMap<String, LatencyStats>,
    markers: Vec<String>,
    errors: BTreeMap<String, ErrorRecord>,
    last_flush: Instant,
    dirty: bool,
    total_flushed_chunks: u64,
}

static STORE: OnceLock<Mutex<TelemetryStore>> = OnceLock::new();
static LAST_FLUSH_EPOCH_SECS: AtomicU64 = AtomicU64::new(0);
static PERSIST_ACTIVE: AtomicBool = AtomicBool::new(false);
static FRAMES_TOTAL: AtomicU64 = AtomicU64::new(0);
static FRAMES_OVER_8MS: AtomicU64 = AtomicU64::new(0);
static FRAMES_OVER_16MS: AtomicU64 = AtomicU64::new(0);
static FRAMES_OVER_33MS: AtomicU64 = AtomicU64::new(0);

fn parse_smaps_kb(content: &str, key: &str) -> Option<u64> {
    content.lines().find_map(|line| {
        let rest = line.strip_prefix(key)?;
        rest.split_whitespace().next()?.parse::<u64>().ok()
    })
}

fn sample_battery() -> (Option<u8>, Option<u64>) {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return (None, None);
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("BAT") {
            continue;
        }
        let dir = entry.path();
        let pct = fs::read_to_string(dir.join("capacity"))
            .ok()
            .and_then(|s| s.trim().parse::<u8>().ok());
        let power_mw = fs::read_to_string(dir.join("power_now"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|uw| uw / 1000)
            .or_else(|| {
                let current_ua = fs::read_to_string(dir.join("current_now"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())?;
                let voltage_uv = fs::read_to_string(dir.join("voltage_now"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())?;
                Some((current_ua.saturating_mul(voltage_uv)) / 1_000_000_000)
            });
        return (pct, power_mw);
    }
    (None, None)
}

fn sample_health() -> HealthSnapshot {
    let smaps = fs::read_to_string("/proc/self/smaps_rollup").ok();
    let (rss_kb, pss_kb, private_dirty_kb) = match smaps.as_deref() {
        Some(text) => (
            parse_smaps_kb(text, "Rss:"),
            parse_smaps_kb(text, "Pss:"),
            parse_smaps_kb(text, "Private_Dirty:"),
        ),
        None => (None, None, None),
    };
    let open_fds = fs::read_dir("/proc/self/fd")
        .ok()
        .map(|it| it.count() as u64);
    let (battery_pct, power_mw) = sample_battery();
    HealthSnapshot {
        rss_kb,
        pss_kb,
        private_dirty_kb,
        open_fds,
        battery_pct,
        power_mw,
    }
}

fn take_frame_pacing() -> FramePacing {
    FramePacing {
        frames_total: FRAMES_TOTAL.swap(0, Ordering::Relaxed),
        frames_over_8ms: FRAMES_OVER_8MS.swap(0, Ordering::Relaxed),
        frames_over_16ms: FRAMES_OVER_16MS.swap(0, Ordering::Relaxed),
        frames_over_33ms: FRAMES_OVER_33MS.swap(0, Ordering::Relaxed),
    }
}

fn peek_frame_pacing() -> FramePacing {
    FramePacing {
        frames_total: FRAMES_TOTAL.load(Ordering::Relaxed),
        frames_over_8ms: FRAMES_OVER_8MS.load(Ordering::Relaxed),
        frames_over_16ms: FRAMES_OVER_16MS.load(Ordering::Relaxed),
        frames_over_33ms: FRAMES_OVER_33MS.load(Ordering::Relaxed),
    }
}

fn is_noisy_spawn_exit(category: &str, message: &str) -> bool {
    if category != "spawn_nonzero_exit" {
        return false;
    }
    const IGNORE_SUBSTRS: &[&str] = &[
        "footclient",
        "foot-${WAYLAND_DISPLAY",
        "twm-screenshot",
        "steam exited",
        "heroic",
    ];
    IGNORE_SUBSTRS.iter().any(|pat| message.contains(pat))
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Convert a Unix timestamp (seconds) to `YYYY-MM-DD` (UTC).
pub fn format_utc_date(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    // Howard Hinnant's civil_from_days
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

pub fn default_telemetry_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TWM_TELEMETRY_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("twm").join("telemetry");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("twm")
            .join("telemetry");
    }
    PathBuf::from("/tmp/twm-telemetry")
}

fn should_persist_for_backend(backend_mode: u32) -> bool {
    if cfg!(test) {
        return false;
    }
    if let Ok(val) = std::env::var("TWM_TELEMETRY") {
        let v = val.trim().to_ascii_lowercase();
        if v == "0" || v == "false" || v == "off" || v == "no" {
            return false;
        }
        if v == "1" || v == "true" || v == "on" || v == "yes" {
            return true;
        }
    }
    // Auto-enable for interactive backends (0 = DRM, 2 = Winit),
    // skip for Headless (1) and HeadlessGpu (3) test/CI runs.
    backend_mode == 0 || backend_mode == 2
}

impl TelemetryStore {
    fn new(persist_enabled: bool, data_dir: PathBuf) -> Self {
        let now_secs = unix_now_secs();
        let now = Instant::now();
        LAST_FLUSH_EPOCH_SECS.store(now_secs, Ordering::Relaxed);
        PERSIST_ACTIVE.store(persist_enabled, Ordering::Relaxed);
        TelemetryStore {
            persist_enabled,
            data_dir,
            session_id: format!("{now_secs}-{}", std::process::id()),
            counts: BTreeMap::new(),
            latencies: BTreeMap::new(),
            markers: Vec::new(),
            errors: BTreeMap::new(),
            last_flush: now,
            dirty: false,
            total_flushed_chunks: 0,
        }
    }

    fn take_chunk(&mut self, include_health: bool) -> Option<TelemetryChunk> {
        let now = Instant::now();
        let frame_pacing = take_frame_pacing();
        if !include_health
            && !self.dirty
            && frame_pacing.frames_total == 0
            && self.counts.is_empty()
            && self.latencies.is_empty()
            && self.markers.is_empty()
            && self.errors.is_empty()
        {
            return None;
        }
        let chunk = TelemetryChunk {
            ts: unix_now_secs(),
            session_id: self.session_id.clone(),
            health: include_health.then(sample_health),
            frame_pacing,
            counts: std::mem::take(&mut self.counts),
            latencies: std::mem::take(&mut self.latencies),
            markers: std::mem::take(&mut self.markers),
            errors: std::mem::take(&mut self.errors).into_values().collect(),
        };
        self.dirty = false;
        self.last_flush = now;
        Some(chunk)
    }

    fn flush_to_disk(&mut self) -> bool {
        if !self.persist_enabled {
            return false;
        }
        let Some(chunk) = self.take_chunk(true) else {
            self.last_flush = Instant::now();
            return false;
        };
        if let Err(e) = write_chunk_to_dir(&self.data_dir, &chunk) {
            eprintln!("twm telemetry flush error: {e}");
            return false;
        }
        self.total_flushed_chunks = self.total_flushed_chunks.saturating_add(1);
        true
    }
}

fn write_chunk_to_dir(dir: &PathBuf, chunk: &TelemetryChunk) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let filename = format!("{}.ndjson", format_utc_date(chunk.ts));
    let path = dir.join(filename);
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let line = serde_json::to_string(chunk).map_err(std::io::Error::other)?;
    writeln!(file, "{line}")?;
    Ok(())
}

fn store() -> &'static Mutex<TelemetryStore> {
    STORE.get_or_init(|| {
        let persist = !cfg!(test)
            && std::env::var("TWM_TELEMETRY")
                .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
                .unwrap_or(false);
        Mutex::new(TelemetryStore::new(persist, default_telemetry_dir()))
    })
}

/// Initialize telemetry for the compositor session.
pub fn init_session(backend_mode: u32, _active_layout: &str) {
    let persist = should_persist_for_backend(backend_mode);
    let dir = default_telemetry_dir();
    if let Ok(mut s) = store().lock() {
        s.persist_enabled = persist;
        s.data_dir = dir;
        s.last_flush = Instant::now();
        PERSIST_ACTIVE.store(persist, Ordering::Relaxed);
    }
}

/// Increment a named counter by 1.
pub fn inc(name: &str) {
    inc_by(name, 1);
}

/// Increment a named counter by `delta`.
pub fn inc_by(name: &str, delta: u64) {
    if delta == 0 {
        return;
    }
    if let Ok(mut s) = store().try_lock() {
        if let Some(entry) = s.counts.get_mut(name) {
            *entry = entry.saturating_add(delta);
        } else {
            s.counts.insert(name.to_string(), delta);
        }
        s.dirty = true;
    }
}

/// No-op kept for caller compatibility (only `tile` layout exists).
pub fn set_active_layout(_layout: &str) {}

/// Record a rare lifecycle marker (e.g. `"vt_switch"`, `"suspend"`, `"resume"`).
#[allow(dead_code)]
pub fn record_marker(label: &str) {
    if let Ok(mut s) = store().try_lock() {
        if s.markers.len() < 32 {
            s.markers.push(label.to_string());
            s.dirty = true;
        }
    }
}

/// Record a latency sample (in microseconds) for a named operation.
pub fn record_latency_us(op: &str, us: u64) {
    if op == "render.gpu_frame" {
        FRAMES_TOTAL.fetch_add(1, Ordering::Relaxed);
        if us > 8_000 {
            FRAMES_OVER_8MS.fetch_add(1, Ordering::Relaxed);
        }
        if us > 16_000 {
            FRAMES_OVER_16MS.fetch_add(1, Ordering::Relaxed);
        }
        if us > 33_000 {
            FRAMES_OVER_33MS.fetch_add(1, Ordering::Relaxed);
        }
    }
    if let Ok(mut s) = store().try_lock() {
        if let Some(stats) = s.latencies.get_mut(op) {
            stats.record(us);
        } else {
            let mut stats = LatencyStats::default();
            stats.record(us);
            s.latencies.insert(op.to_string(), stats);
        }
        s.dirty = true;
    }
}

/// Record a deduplicated error or warning (skips noisy interactive app exits).
pub fn record_error(category: &str, message: &str) {
    let trimmed = message.trim();
    if is_noisy_spawn_exit(category, trimmed) {
        return;
    }
    let truncated: String = trimmed.chars().take(MAX_ERROR_MSG_LEN).collect();
    let key = format!("{category}:{truncated}");
    let now_ts = unix_now_secs();
    if let Ok(mut s) = store().try_lock() {
        if let Some(existing) = s.errors.get_mut(&key) {
            existing.count = existing.count.saturating_add(1);
            existing.last_ts = now_ts;
            s.dirty = true;
        } else if s.errors.len() < MAX_ERRORS_PER_FLUSH {
            s.errors.insert(
                key,
                ErrorRecord {
                    category: category.to_string(),
                    message: truncated,
                    count: 1,
                    first_ts: now_ts,
                    last_ts: now_ts,
                },
            );
            s.dirty = true;
        }
    }
}

/// Fast periodic check called from `twm_shell_tick`.
/// Samples health & flushes once every `FLUSH_INTERVAL_SECS` on a background thread.
pub fn maybe_flush() {
    if !PERSIST_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let now_secs = unix_now_secs();
    let last = LAST_FLUSH_EPOCH_SECS.load(Ordering::Relaxed);
    if now_secs.saturating_sub(last) < FLUSH_INTERVAL_SECS {
        return;
    }
    if LAST_FLUSH_EPOCH_SECS
        .compare_exchange(last, now_secs, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        let pending = if let Ok(mut s) = store().try_lock() {
            if !s.persist_enabled {
                None
            } else if let Some(chunk) = s.take_chunk(false) {
                s.total_flushed_chunks = s.total_flushed_chunks.saturating_add(1);
                Some((s.data_dir.clone(), chunk))
            } else {
                // Always emit a 1/min health snapshot even when completely idle.
                s.total_flushed_chunks = s.total_flushed_chunks.saturating_add(1);
                Some((
                    s.data_dir.clone(),
                    TelemetryChunk {
                        ts: now_secs,
                        session_id: s.session_id.clone(),
                        health: None,
                        frame_pacing: FramePacing::default(),
                        counts: BTreeMap::new(),
                        latencies: BTreeMap::new(),
                        markers: Vec::new(),
                        errors: Vec::new(),
                    },
                ))
            }
        } else {
            None
        };
        if let Some((dir, mut chunk)) = pending {
            let _ = std::thread::Builder::new()
                .name("twm-telemetry-flush".into())
                .spawn(move || {
                    chunk.health = Some(sample_health());
                    if let Err(e) = write_chunk_to_dir(&dir, &chunk) {
                        eprintln!("twm telemetry flush error: {e}");
                    }
                });
        }
    }
}

/// Immediately flush pending telemetry to disk (if persistence is enabled).
pub fn flush_now() -> bool {
    let now_secs = unix_now_secs();
    LAST_FLUSH_EPOCH_SECS.store(now_secs, Ordering::Relaxed);
    if let Ok(mut s) = store().lock() {
        s.flush_to_disk()
    } else {
        false
    }
}

/// Return a JSON snapshot of the current telemetry status (for `twmctl telemetry status`).
pub fn status_json() -> serde_json::Value {
    let Ok(s) = store().lock() else {
        return serde_json::json!({ "error": "telemetry lock poisoned" });
    };
    let health = sample_health();
    serde_json::json!({
        "persist_enabled": s.persist_enabled,
        "data_dir": s.data_dir,
        "session_id": s.session_id,
        "health": health,
        "frame_pacing": peek_frame_pacing(),
        "pending_counts": s.counts.len(),
        "pending_latencies": s.latencies.len(),
        "pending_markers": s.markers.len(),
        "pending_errors": s.errors.len(),
        "flushed_chunks_this_session": s.total_flushed_chunks,
        "counts": s.counts,
        "latencies": s.latencies,
        "markers": s.markers,
        "errors": s.errors.values().collect::<Vec<_>>(),
    })
}

/// `log::Log` wrapper that forwards to `env_logger` while capturing `twm_*`
/// warnings/errors and all `Error`-level logs into telemetry.
pub struct TelemetryLogger {
    inner: env_logger::Logger,
}

impl TelemetryLogger {
    pub fn new(inner: env_logger::Logger) -> Self {
        Self { inner }
    }
}

impl log::Log for TelemetryLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        self.inner.enabled(metadata)
    }

    fn log(&self, record: &log::Record) {
        self.inner.log(record);
        let level = record.level();
        if level == log::Level::Error
            || (level == log::Level::Warn && record.target().starts_with("twm_"))
        {
            let category = if level == log::Level::Error {
                "log_error"
            } else {
                "log_warn"
            };
            record_error(category, &format!("[{}] {}", record.target(), record.args()));
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn utc_date_formatting_is_accurate() {
        // 2026-12-07T00:00:00Z = 1796601600? Let's test known epoch dates:
        assert_eq!(format_utc_date(0), "1970-01-01");
        assert_eq!(format_utc_date(1_700_000_000), "2023-11-14");
    }

    #[test]
    fn latency_stats_records_buckets_and_merges() {
        let mut a = LatencyStats::default();
        a.record(50);
        a.record(250);
        a.record(20_000);
        assert_eq!(a.count, 3);
        assert_eq!(a.total_us, 20_300);
        assert_eq!(a.max_us, 20_000);
        assert_eq!(a.buckets[0], 1); // <= 100
        assert_eq!(a.buckets[1], 1); // <= 500
        assert_eq!(a.buckets[7], 1); // <= 33_000

        let mut b = LatencyStats::default();
        b.record(150_000);
        a.merge(&b);
        assert_eq!(a.count, 4);
        assert_eq!(a.max_us, 150_000);
        assert_eq!(a.buckets[9], 1); // > 100_000
    }

    #[test]
    fn store_flushes_ndjson_chunk_to_custom_dir() {
        let dir = tempdir().unwrap();
        let mut s = TelemetryStore::new(true, dir.path().to_path_buf());
        *s.counts.entry("feature.layout.dwindle".into()).or_insert(0) += 3;
        s.latencies
            .entry("wm.recompute_layout".into())
            .or_default()
            .record(420);
        s.errors.insert(
            "spawn_failed:foo".into(),
            ErrorRecord {
                category: "spawn_failed".into(),
                message: "foo not found".into(),
                count: 1,
                first_ts: 100,
                last_ts: 100,
            },
        );
        s.dirty = true;

        assert!(s.flush_to_disk());
        assert!(!s.dirty);
        assert!(s.counts.is_empty());

        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
        let file_path = entries[0].as_ref().unwrap().path();
        let content = fs::read_to_string(file_path).unwrap();
        let parsed: TelemetryChunk = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(parsed.counts.get("feature.layout.dwindle"), Some(&3));
        assert_eq!(
            parsed
                .latencies
                .get("wm.recompute_layout")
                .map(|l| l.max_us),
            Some(420)
        );
        assert_eq!(parsed.errors.len(), 1);
        assert!(parsed.health.is_some());
    }

    #[test]
    fn smaps_and_noisy_spawn_filter_work() {
        let sample = "55a0-55b0 ---p 0 0:0 0 [rollup]\nRss:               84884 kB\nPss:               60382 kB\nPrivate_Dirty:     30412 kB\n";
        assert_eq!(parse_smaps_kb(sample, "Rss:"), Some(84884));
        assert_eq!(parse_smaps_kb(sample, "Pss:"), Some(60382));
        assert_eq!(parse_smaps_kb(sample, "Private_Dirty:"), Some(30412));
        assert!(is_noisy_spawn_exit("spawn_nonzero_exit", "twm-screenshot exited with 1"));
        assert!(!is_noisy_spawn_exit("log_error", "GL_INVALID_VALUE"));
    }
}
