//! Lightweight local telemetry for `twm`.
//!
//! Collects:
//! - Feature & keybinding usage counts
//! - Active time spent per layout
//! - Latency histograms (microseconds) for render, layout, IPC, swallow, reload, etc.
//! - Deduplicated hidden errors & warnings (including `log::error!`/`log::warn!`)
//!
//! Overhead design:
//! - Hot-path calls only mutate in-memory counters / fixed-bucket histograms.
//! - Disk I/O happens at most once every 60 seconds (when dirty) and on
//!   `twm_shell_handoff` / `twm_shell_drop`, appending one compact JSON line to
//!   `$XDG_DATA_HOME/twm/telemetry/YYYY-MM-DD.ndjson`.
//! - Disabled for disk persistence in unit tests (`cfg!(test)`) and headless/CI
//!   backends unless `TWM_TELEMETRY=1` is explicitly set.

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryChunk {
    pub ts: u64,
    pub session_id: String,
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub layout_seconds: BTreeMap<String, u64>,
    #[serde(default)]
    pub latencies: BTreeMap<String, LatencyStats>,
    #[serde(default)]
    pub errors: Vec<ErrorRecord>,
}

#[derive(Debug)]
struct TelemetryStore {
    persist_enabled: bool,
    data_dir: PathBuf,
    session_id: String,
    counts: BTreeMap<String, u64>,
    layout_seconds: BTreeMap<String, u64>,
    active_layout: String,
    layout_since: Instant,
    latencies: BTreeMap<String, LatencyStats>,
    errors: BTreeMap<String, ErrorRecord>,
    last_flush: Instant,
    dirty: bool,
    total_flushed_chunks: u64,
}

static STORE: OnceLock<Mutex<TelemetryStore>> = OnceLock::new();
static LAST_FLUSH_EPOCH_SECS: AtomicU64 = AtomicU64::new(0);
static PERSIST_ACTIVE: AtomicBool = AtomicBool::new(false);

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
            layout_seconds: BTreeMap::new(),
            active_layout: "tile".to_string(),
            layout_since: now,
            latencies: BTreeMap::new(),
            errors: BTreeMap::new(),
            last_flush: now,
            dirty: false,
            total_flushed_chunks: 0,
        }
    }

    fn accumulate_layout_time(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.layout_since).as_secs();
        if elapsed > 0 {
            let entry = self
                .layout_seconds
                .entry(self.active_layout.clone())
                .or_insert(0);
            *entry = entry.saturating_add(elapsed);
            self.layout_since = now;
            self.dirty = true;
        }
    }

    fn take_chunk(&mut self) -> Option<TelemetryChunk> {
        let now = Instant::now();
        self.accumulate_layout_time(now);
        if !self.dirty
            && self.counts.is_empty()
            && self.layout_seconds.is_empty()
            && self.latencies.is_empty()
            && self.errors.is_empty()
        {
            return None;
        }
        let chunk = TelemetryChunk {
            ts: unix_now_secs(),
            session_id: self.session_id.clone(),
            counts: std::mem::take(&mut self.counts),
            layout_seconds: std::mem::take(&mut self.layout_seconds),
            latencies: std::mem::take(&mut self.latencies),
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
        let Some(chunk) = self.take_chunk() else {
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
pub fn init_session(backend_mode: u32, active_layout: &str) {
    let persist = should_persist_for_backend(backend_mode);
    let dir = default_telemetry_dir();
    if let Ok(mut s) = store().lock() {
        s.persist_enabled = persist;
        s.data_dir = dir;
        s.active_layout = active_layout.to_string();
        s.layout_since = Instant::now();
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

/// Update the active layout so time spent in the previous layout is accounted.
pub fn set_active_layout(layout: &str) {
    if let Ok(mut s) = store().try_lock() {
        let now = Instant::now();
        s.accumulate_layout_time(now);
        if s.active_layout != layout {
            s.active_layout = layout.to_string();
        }
    }
}

/// Record a latency sample (in microseconds) for a named operation.
pub fn record_latency_us(op: &str, us: u64) {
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

/// Record a deduplicated error or warning.
pub fn record_error(category: &str, message: &str) {
    let trimmed = message.trim();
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
/// Only acquires the mutex once every `FLUSH_INTERVAL_SECS` and writes off-thread.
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
            } else if let Some(chunk) = s.take_chunk() {
                s.total_flushed_chunks = s.total_flushed_chunks.saturating_add(1);
                Some((s.data_dir.clone(), chunk))
            } else {
                s.last_flush = Instant::now();
                None
            }
        } else {
            None
        };
        if let Some((dir, chunk)) = pending {
            let _ = std::thread::Builder::new()
                .name("twm-telemetry-flush".into())
                .spawn(move || {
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
    let Ok(mut s) = store().lock() else {
        return serde_json::json!({ "error": "telemetry lock poisoned" });
    };
    let now = Instant::now();
    s.accumulate_layout_time(now);
    serde_json::json!({
        "persist_enabled": s.persist_enabled,
        "data_dir": s.data_dir,
        "session_id": s.session_id,
        "active_layout": s.active_layout,
        "pending_counts": s.counts.len(),
        "pending_latencies": s.latencies.len(),
        "pending_errors": s.errors.len(),
        "flushed_chunks_this_session": s.total_flushed_chunks,
        "counts": s.counts,
        "layout_seconds": s.layout_seconds,
        "latencies": s.latencies,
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
    }
}
