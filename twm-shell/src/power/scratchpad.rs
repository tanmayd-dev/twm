use serde::{Deserialize, Serialize};

pub const MIN_AVAILABLE_KIB: u64 = 1_048_576;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScratchpadState {
    pub prewarmed: bool,
    pub visible: bool,
    pub app_id: String,
    pub available_memory_kib: Option<u64>,
}

impl ScratchpadState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn prewarm(&mut self, available_kib: Option<u64>) -> bool {
        self.available_memory_kib = available_kib;
        self.prewarmed = available_kib
            .map(|n| n >= MIN_AVAILABLE_KIB)
            .unwrap_or(false);
        if self.prewarmed {
            self.app_id = "zen-browser".into();
        } else {
            self.visible = false;
            self.app_id.clear();
        }
        self.prewarmed
    }

    pub fn toggle(&mut self) -> bool {
        if self.prewarmed {
            self.visible = !self.visible;
        }
        self.visible
    }
}

pub fn available_memory_kib() -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    meminfo.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        if parts.next()? == "MemAvailable:" {
            parts.next()?.parse().ok()
        } else {
            None
        }
    })
}
