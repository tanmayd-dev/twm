//! Native System Monitor (`twm-sysmon`) bar telemetry, history graphs, and task killer popup.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::OnceLock;

pub const HISTORY_LEN: usize = 60;
pub const MAX_PROCESS_ROWS: usize = 8;
pub const POPUP_WIDTH: i32 = 420;
pub const POPUP_HEIGHT: i32 = 434;
pub const ROW_HEIGHT: i32 = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SysMonSort {
    #[default]
    Cpu,
    Mem,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessEntry {
    pub pid: i32,
    pub cpu: f32,
    pub mem: f32,
    pub comm: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysMonHit {
    SortCpu,
    SortMem,
    ProcessRow(usize),
    Panel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SysMonState {
    pub visible: bool,
    pub geometry: [i32; 4],
    pub cpu_percent: u8,
    pub mem_percent: u8,
    pub mem_used_gb: f32,
    pub mem_total_gb: f32,
    pub gpu_percent: Option<u8>,
    pub vram_used_gb: Option<f32>,
    pub vram_total_gb: Option<f32>,
    pub cpu_cores: usize,
    pub cpu_history: VecDeque<u8>,
    pub mem_history: VecDeque<u8>,
    pub gpu_history: VecDeque<Option<u8>>,
    pub processes: Vec<ProcessEntry>,
    pub sort_by: SysMonSort,
    #[serde(skip)]
    pub hovered_row: Option<usize>,
    #[serde(skip)]
    prev_cpu_times: Option<(u64, u64)>,
    #[serde(skip)]
    prev_proc_ticks: HashMap<i32, u64>,
    #[serde(skip)]
    last_proc_total_jiffies: Option<u64>,
}

impl Default for SysMonState {
    fn default() -> Self {
        Self {
            visible: false,
            geometry: [1100, 28, POPUP_WIDTH, POPUP_HEIGHT],
            cpu_percent: 0,
            mem_percent: 0,
            mem_used_gb: 0.0,
            mem_total_gb: 0.0,
            gpu_percent: None,
            vram_used_gb: None,
            vram_total_gb: None,
            cpu_cores: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            cpu_history: VecDeque::with_capacity(HISTORY_LEN),
            mem_history: VecDeque::with_capacity(HISTORY_LEN),
            gpu_history: VecDeque::with_capacity(HISTORY_LEN),
            processes: Vec::new(),
            sort_by: SysMonSort::Cpu,
            hovered_row: None,
            prev_cpu_times: None,
            prev_proc_ticks: HashMap::new(),
            last_proc_total_jiffies: None,
        }
    }
}

struct GpuSysfsPaths {
    busy: PathBuf,
    vram_used: Option<PathBuf>,
    vram_total: Option<PathBuf>,
}

fn cached_gpu_paths() -> Option<&'static GpuSysfsPaths> {
    static PATHS: OnceLock<Option<GpuSysfsPaths>> = OnceLock::new();
    PATHS
        .get_or_init(|| {
            let entries = std::fs::read_dir("/sys/class/drm").ok()?;
            for entry in entries.flatten() {
                let p = entry.path();
                let name = p.file_name()?.to_str()?;
                if !name.starts_with("card") || name.contains('-') {
                    continue;
                }
                let dev = p.join("device");
                let busy = dev.join("gpu_busy_percent");
                if busy.exists() {
                    let vram_used = dev.join("mem_info_vram_used");
                    let vram_total = dev.join("mem_info_vram_total");
                    return Some(GpuSysfsPaths {
                        busy,
                        vram_used: vram_used.exists().then_some(vram_used),
                        vram_total: vram_total.exists().then_some(vram_total),
                    });
                }
            }
            None
        })
        .as_ref()
}

fn read_proc_stat_totals() -> Option<(u64, u64)> {
    let contents = std::fs::read_to_string("/proc/stat").ok()?;
    let line = contents.lines().find(|l| l.starts_with("cpu "))?;
    let mut nums = line.split_whitespace().skip(1).filter_map(|s| s.parse::<u64>().ok());
    let user = nums.next()?;
    let nice = nums.next()?;
    let system = nums.next()?;
    let idle = nums.next()?;
    let iowait = nums.next().unwrap_or(0);
    let irq = nums.next().unwrap_or(0);
    let softirq = nums.next().unwrap_or(0);
    let steal = nums.next().unwrap_or(0);
    let idle_all = idle.saturating_add(iowait);
    let total = user
        .saturating_add(nice)
        .saturating_add(system)
        .saturating_add(idle_all)
        .saturating_add(irq)
        .saturating_add(softirq)
        .saturating_add(steal);
    Some((total, idle_all))
}

fn read_proc_meminfo() -> Option<(u8, u64, f32, f32)> {
    let contents = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    let mut free_kb: Option<u64> = None;
    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemFree:") {
            free_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        }
        if total_kb.is_some() && avail_kb.is_some() {
            break;
        }
    }
    let total = total_kb?;
    if total == 0 {
        return None;
    }
    let avail = avail_kb.or(free_kb).unwrap_or(0).min(total);
    let used = total.saturating_sub(avail);
    let pct = ((used.saturating_mul(100)) / total).min(100) as u8;
    let used_gb = used as f32 / (1024.0 * 1024.0);
    let total_gb = total as f32 / (1024.0 * 1024.0);
    Some((pct, total, used_gb, total_gb))
}

fn read_gpu_stats() -> (Option<u8>, Option<f32>, Option<f32>) {
    let Some(paths) = cached_gpu_paths() else {
        return (None, None, None);
    };
    let pct = std::fs::read_to_string(&paths.busy)
        .ok()
        .and_then(|s| s.trim().parse::<u8>().ok())
        .map(|v| v.min(100));
    let vram_total = paths.vram_total.as_ref().and_then(|p| {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|b| b as f32 / (1024.0 * 1024.0 * 1024.0))
    });
    // Hide APU UMA carveouts (< 1 GiB) since they are shared system RAM, not dedicated VRAM.
    if vram_total.is_some_and(|t| t < 1.0) {
        return (pct, None, None);
    }
    let vram_used = paths.vram_used.as_ref().and_then(|p| {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|b| b as f32 / (1024.0 * 1024.0 * 1024.0))
    });
    (pct, vram_used, vram_total)
}

fn page_size_kb() -> u64 {
    static PAGE_KB: OnceLock<u64> = OnceLock::new();
    *PAGE_KB.get_or_init(|| {
        let bytes = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        ((bytes.max(4096)) as u64) / 1024
    })
}

fn parse_proc_stat_line(stat_str: &str) -> Option<(&str, u64, u64)> {
    let open = stat_str.find('(')?;
    let close = stat_str.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = &stat_str[open + 1..close];
    let rest = stat_str.get(close + 2..)?;
    let mut fields = rest.split_whitespace();
    // Fields after ") ": 0=state, ..., 11=utime, 12=stime, ..., 21=rss
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    let rss_pages: u64 = fields.nth(8)?.parse().ok()?;
    Some((comm, utime.saturating_add(stime), rss_pages))
}

#[inline]
fn parse_pid_bytes(bytes: &[u8]) -> Option<i32> {
    if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let s = std::str::from_utf8(bytes).ok()?;
    let pid = s.parse::<i32>().ok()?;
    (pid > 0).then_some(pid)
}

fn sample_processes_from_proc(
    sort_by: SysMonSort,
    limit: usize,
    total_mem_kb: u64,
    cpu_cores: usize,
    d_total_jiffies: u64,
    prev_ticks: &mut HashMap<i32, u64>,
) -> Vec<ProcessEntry> {
    use std::io::Read;
    use std::os::unix::ffi::OsStrExt;

    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let page_kb = page_size_kb();
    let mut next_ticks = HashMap::with_capacity(prev_ticks.len().max(128));
    let mut list: Vec<ProcessEntry> = Vec::with_capacity(128);
    let mut stat_buf = String::with_capacity(512);
    let mut path_buf = PathBuf::with_capacity(32);

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid) = parse_pid_bytes(fname.as_bytes()) else {
            continue;
        };
        path_buf.clear();
        path_buf.push("/proc");
        path_buf.push(&fname);
        path_buf.push("stat");
        let Ok(mut f) = std::fs::File::open(&path_buf) else {
            continue;
        };
        stat_buf.clear();
        if f.read_to_string(&mut stat_buf).is_err() {
            continue;
        }
        let Some((comm, ticks, rss_pages)) = parse_proc_stat_line(&stat_buf) else {
            continue;
        };
        next_ticks.insert(pid, ticks);
        let cpu = if d_total_jiffies > 0 {
            if let Some(&prev) = prev_ticks.get(&pid) {
                let d_proc = ticks.saturating_sub(prev);
                ((d_proc as f32 / d_total_jiffies as f32) * 100.0 * cpu_cores as f32)
                    .min(100.0 * cpu_cores as f32)
            } else {
                0.0
            }
        } else {
            0.0
        };
        let mem = if total_mem_kb > 0 {
            ((rss_pages.saturating_mul(page_kb)) as f32 / total_mem_kb as f32) * 100.0
        } else {
            0.0
        };
        list.push(ProcessEntry {
            pid,
            cpu,
            mem,
            comm: comm.to_string(),
        });
    }

    *prev_ticks = next_ticks;

    let cmp = |a: &ProcessEntry, b: &ProcessEntry| match sort_by {
        SysMonSort::Cpu => b
            .cpu
            .partial_cmp(&a.cpu)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.mem.partial_cmp(&a.mem).unwrap_or(std::cmp::Ordering::Equal)),
        SysMonSort::Mem => b
            .mem
            .partial_cmp(&a.mem)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal)),
    };
    if list.len() > limit && limit > 0 {
        list.select_nth_unstable_by(limit, cmp);
        list.truncate(limit);
    }
    list.sort_by(cmp);
    list
}

fn push_sample<T>(buf: &mut VecDeque<T>, value: T) {
    if buf.len() >= HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(value);
}

#[derive(Debug, Clone)]
pub struct SysMonSample {
    pub cpu_percent: Option<u8>,
    pub mem_percent: u8,
    pub mem_used_gb: f32,
    pub mem_total_gb: f32,
    pub gpu_percent: Option<u8>,
    pub vram_used_gb: Option<f32>,
    pub vram_total_gb: Option<f32>,
    pub processes: Option<Vec<ProcessEntry>>,
}

impl SysMonState {
    pub fn sample_now(&mut self, include_processes: bool) -> SysMonSample {
        let cur_stat = read_proc_stat_totals();
        let cpu_percent = if let Some((total, idle)) = cur_stat {
            let pct = if let Some((prev_total, prev_idle)) = self.prev_cpu_times {
                let d_total = total.saturating_sub(prev_total);
                let d_idle = idle.saturating_sub(prev_idle);
                d_total
                    .saturating_sub(d_idle)
                    .saturating_mul(100)
                    .checked_div(d_total)
                    .map(|v| v.min(100) as u8)
            } else {
                None
            };
            self.prev_cpu_times = Some((total, idle));
            pct
        } else {
            None
        };

        let (mem_percent, total_mem_kb, mem_used_gb, mem_total_gb) = read_proc_meminfo()
            .unwrap_or((self.mem_percent, 0, self.mem_used_gb, self.mem_total_gb));
        let (gpu_percent, vram_used_gb, vram_total_gb) = read_gpu_stats();

        let processes = if include_processes {
            let cur_total = cur_stat.map(|(t, _)| t).unwrap_or(0);
            let d_proc_total = self
                .last_proc_total_jiffies
                .map(|prev| cur_total.saturating_sub(prev))
                .unwrap_or(0);
            self.last_proc_total_jiffies = Some(cur_total);
            Some(sample_processes_from_proc(
                self.sort_by,
                MAX_PROCESS_ROWS,
                total_mem_kb,
                self.cpu_cores,
                d_proc_total,
                &mut self.prev_proc_ticks,
            ))
        } else {
            None
        };

        SysMonSample {
            cpu_percent,
            mem_percent,
            mem_used_gb,
            mem_total_gb,
            gpu_percent,
            vram_used_gb,
            vram_total_gb,
            processes,
        }
    }

    pub fn apply_sample(&mut self, sample: SysMonSample) {
        if let Some(cpu) = sample.cpu_percent {
            self.cpu_percent = cpu;
            push_sample(&mut self.cpu_history, cpu);
        } else if !self.cpu_history.is_empty() {
            push_sample(&mut self.cpu_history, self.cpu_percent);
        }
        self.mem_percent = sample.mem_percent;
        self.mem_used_gb = sample.mem_used_gb;
        self.mem_total_gb = sample.mem_total_gb;
        self.gpu_percent = sample.gpu_percent;
        self.vram_used_gb = sample.vram_used_gb;
        self.vram_total_gb = sample.vram_total_gb;
        push_sample(&mut self.mem_history, sample.mem_percent);
        push_sample(&mut self.gpu_history, sample.gpu_percent);
        if let Some(procs) = sample.processes {
            self.processes = procs;
            if let Some(hov) = self.hovered_row {
                if hov >= self.processes.len() {
                    self.hovered_row = None;
                }
            }
        }
    }

    pub fn bar_text(&self) -> &'static str {
        "SYS"
    }

    pub fn toggle(&mut self, output_w: i32, bar_h: i32) {
        self.visible = !self.visible;
        if self.visible {
            self.hovered_row = None;
            self.reposition(output_w, bar_h);
            let sample = self.sample_now(true);
            self.apply_sample(sample);
        }
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.hovered_row = None;
    }

    pub fn reposition(&mut self, output_w: i32, bar_h: i32) {
        let x = (output_w - POPUP_WIDTH - 420).max(8);
        let y = bar_h + 6;
        self.geometry = [x, y, POPUP_WIDTH, POPUP_HEIGHT];
    }

    pub fn set_sort(&mut self, sort_by: SysMonSort) {
        if self.sort_by != sort_by {
            self.sort_by = sort_by;
            let sample = self.sample_now(true);
            self.apply_sample(sample);
        }
    }

    pub fn sort_cpu_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + gw - 106, gy + 10, 44, 20]
    }

    pub fn sort_mem_rect(&self) -> [i32; 4] {
        let [gx, gy, gw, _] = self.geometry;
        [gx + gw - 58, gy + 10, 44, 20]
    }

    pub fn process_list_y(&self) -> i32 {
        self.geometry[1] + 244
    }

    pub fn hit_test(&self, x: f64, y: f64) -> Option<SysMonHit> {
        if !self.visible {
            return None;
        }
        let [gx, gy, gw, gh] = self.geometry;
        if x < gx as f64 || x >= (gx + gw) as f64 || y < gy as f64 || y >= (gy + gh) as f64 {
            return None;
        }
        if in_rect(x, y, self.sort_cpu_rect()) {
            return Some(SysMonHit::SortCpu);
        }
        if in_rect(x, y, self.sort_mem_rect()) {
            return Some(SysMonHit::SortMem);
        }
        let list_y = self.process_list_y();
        if (y as i32) >= list_y {
            let idx = ((y as i32 - list_y) / ROW_HEIGHT) as usize;
            if idx < self.processes.len().min(MAX_PROCESS_ROWS) {
                return Some(SysMonHit::ProcessRow(idx));
            }
        }
        Some(SysMonHit::Panel)
    }

    pub fn update_hover(&mut self, x: f64, y: f64) -> bool {
        let next = match self.hit_test(x, y) {
            Some(SysMonHit::ProcessRow(idx)) => Some(idx),
            _ => None,
        };
        if next != self.hovered_row {
            self.hovered_row = next;
            true
        } else {
            false
        }
    }
}

fn in_rect(x: f64, y: f64, r: [i32; 4]) -> bool {
    x >= r[0] as f64
        && x < (r[0] + r[2]) as f64
        && y >= r[1] as f64
        && y < (r[1] + r[3]) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_text_is_compact_label() {
        let mut s = SysMonState::default();
        assert_eq!(s.bar_text(), "SYS");
        s.cpu_percent = 100;
        s.mem_percent = 99;
        s.gpu_percent = Some(100);
        assert_eq!(s.bar_text(), "SYS");
        assert!(s.prev_cpu_times.is_none());
    }

    #[test]
    fn hit_test_covers_sort_buttons_and_process_rows() {
        let mut s = SysMonState::default();
        s.reposition(1920, 24);
        s.visible = true;
        s.processes = vec![
            ProcessEntry { pid: 100, cpu: 25.0, mem: 4.0, comm: "firefox".into() },
            ProcessEntry { pid: 200, cpu: 10.0, mem: 2.0, comm: "alacritty".into() },
        ];
        let [cx, cy, _, _] = s.sort_cpu_rect();
        assert_eq!(s.hit_test(cx as f64 + 5.0, cy as f64 + 5.0), Some(SysMonHit::SortCpu));
        let [mx, my, _, _] = s.sort_mem_rect();
        assert_eq!(s.hit_test(mx as f64 + 5.0, my as f64 + 5.0), Some(SysMonHit::SortMem));
        let ly = s.process_list_y();
        assert_eq!(
            s.hit_test(s.geometry[0] as f64 + 20.0, ly as f64 + 4.0),
            Some(SysMonHit::ProcessRow(0))
        );
        assert_eq!(
            s.hit_test(s.geometry[0] as f64 + 20.0, (ly + ROW_HEIGHT) as f64 + 4.0),
            Some(SysMonHit::ProcessRow(1))
        );
        assert_eq!(s.hit_test(0.0, 0.0), None);
    }

    #[test]
    fn parse_proc_stat_handles_spaces_and_parens_in_comm() {
        let line = "1234 (Isolated Web Co) S 100 1234 1234 0 -1 4194304 10 0 0 0 250 50 0 0 20 0 4 0 1000 1000000 512 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0";
        let (comm, ticks, rss) = parse_proc_stat_line(line).unwrap();
        assert_eq!(comm, "Isolated Web Co");
        assert_eq!(ticks, 300);
        assert_eq!(rss, 512);
    }
}
