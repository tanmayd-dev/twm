//! Comprehensive performance benchmark suite for twm-shell.
//!
//! Run with:
//!   TWM_BENCH_OUT=/path/to/out.json cargo bench --package twm-shell --bench perf_suite

use serde::Serialize;
use std::hint::black_box;
use std::time::Instant;
use twm_shell::ui::render::{
    decode_png_rgba, downsample_rgba_premul, render_frame, render_frame_into, write_png_rgba,
};
use twm_shell::ui::spotlight::SpotlightState;
use twm_shell::ui::sysmenu::{fuzzy_score, SysMenuItem, SysMenuState};
use twm_shell::wm::layout::{calculate_geometries_with_gaps, LayoutKind};
use twm_shell::wm::{find_top_visible, recompute_current_layout, update_focus};
use twm_shell::{OutputLayoutInfo, ShellState, WindowEntry};

#[derive(Serialize)]
struct BenchResult {
    name: String,
    category: String,
    unit: String,
    iterations: usize,
    mean_ns: f64,
    median_ns: f64,
    p95_ns: f64,
    p99_ns: f64,
    min_ns: f64,
    max_ns: f64,
    stddev_ns: f64,
    ops_per_sec: f64,
}

#[derive(Serialize)]
struct BenchReport {
    timestamp: String,
    results: Vec<BenchResult>,
}

fn bench<F: FnMut()>(name: &str, category: &str, warmup: usize, iterations: usize, mut f: F) -> BenchResult {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed().as_nanos() as f64);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = samples.len() as f64;
    let sum: f64 = samples.iter().sum();
    let mean = sum / n;
    let median = if samples.len() % 2 == 0 {
        (samples[samples.len() / 2 - 1] + samples[samples.len() / 2]) * 0.5
    } else {
        samples[samples.len() / 2]
    };
    let p95 = samples[((samples.len() as f64 * 0.95) as usize).min(samples.len() - 1)];
    let p99 = samples[((samples.len() as f64 * 0.99) as usize).min(samples.len() - 1)];
    let min = samples[0];
    let max = samples[samples.len() - 1];
    let var = samples.iter().map(|&x| (x - mean) * (x - mean)).sum::<f64>() / n;
    let stddev = var.sqrt();
    let ops_per_sec = if mean > 0.0 { 1e9 / mean } else { 0.0 };

    println!(
        "{:<42} | median {:>9.2} us | p95 {:>9.2} us | mean {:>9.2} us | {:>10.1} ops/s",
        name,
        median / 1000.0,
        p95 / 1000.0,
        mean / 1000.0,
        ops_per_sec
    );

    BenchResult {
        name: name.to_string(),
        category: category.to_string(),
        unit: "ns".to_string(),
        iterations,
        mean_ns: mean,
        median_ns: median,
        p95_ns: p95,
        p99_ns: p99,
        min_ns: min,
        max_ns: max,
        stddev_ns: stddev,
        ops_per_sec,
    }
}

fn make_windows(count: usize) -> Vec<WindowEntry> {
    (1..=count as u32)
        .map(|i| WindowEntry {
            id: i,
            title: format!("Terminal Session #{i} — nvim ~/src/twm/twm-shell/src/lib.rs"),
            app_id: if i % 3 == 0 {
                "zen-browser".into()
            } else if i % 2 == 0 {
                "foot".into()
            } else {
                "Alacritty".into()
            },
            pid: Some(1000 + i as i32),
            tag: 1 << ((i - 1) % 3),
            visible: (i - 1) % 3 == 0,
            focused: i == 1,
            floating: i % 5 == 0,
            fullscreen: false,
            geometry: [
                ((i as i32 * 137) % 1200),
                28 + ((i as i32 * 73) % 600),
                640,
                480,
            ],
            scratchpad: false,
            output_name: if i % 2 == 0 {
                "HDMI-A-1".into()
            } else {
                "eDP-1".into()
            },
            ..WindowEntry::default()
        })
        .collect()
}

fn make_shell_state(win_count: usize) -> ShellState {
    let mut state = ShellState {
        active_tags: 1,
        output_size: [1920, 1080],
        windows: make_windows(win_count),
        focused_id: 1,
        focus_stack: (1..=win_count as u32).rev().collect(),
        outputs: vec![
            OutputLayoutInfo {
                name: "eDP-1".into(),
                rect: [0, 0, 1920, 1080],
                work_area: Some([0, 28, 1920, 1052]),
            },
            OutputLayoutInfo {
                name: "HDMI-A-1".into(),
                rect: [1920, 0, 2560, 1440],
                work_area: Some([1920, 0, 2560, 1440]),
            },
        ],
        ..ShellState::default()
    };
    state.bar.visible = true;
    state.bar.geometry = [0, 0, 1920, 28];
    state
}

fn main() {
    let mut results = Vec::new();
    println!("Running twm-shell comprehensive benchmark suite...");
    println!("{:-<105}", "");

    // -----------------------------------------------------------------------
    // 1. Software Rasterization & Frame Rendering (1920x1080)
    // -----------------------------------------------------------------------
    let base_state = make_shell_state(8);
    results.push(bench("render_frame_1080p_windows_bar", "Rendering", 3, 25, || {
        let buf = render_frame(black_box(&base_state), 1920, 1080);
        black_box(buf);
    }));

    let mut dock_state = make_shell_state(0);
    dock_state.dock = twm_shell::ui::dock::DockState::new(1920, 1080);
    results.push(bench("render_frame_1080p_empty_dock", "Rendering", 3, 25, || {
        let buf = render_frame(black_box(&dock_state), 1920, 1080);
        black_box(buf);
    }));

    let mut spotlight_state = make_shell_state(6);
    spotlight_state.spotlight = SpotlightState::new(1920, 1080);
    spotlight_state.spotlight.show();
    spotlight_state.spotlight.query("ter", &spotlight_state.windows);
    results.push(bench("render_frame_1080p_spotlight_hud", "Rendering", 3, 20, || {
        let buf = render_frame(black_box(&spotlight_state), 1920, 1080);
        black_box(buf);
    }));

    let mut sysmenu_state = make_shell_state(6);
    sysmenu_state.sysmenu = SysMenuState::new(1920, 1080);
    sysmenu_state.sysmenu.show();
    results.push(bench("render_frame_1080p_sysmenu", "Rendering", 3, 20, || {
        let buf = render_frame(black_box(&sysmenu_state), 1920, 1080);
        black_box(buf);
    }));

    let mut radial_osk_state = make_shell_state(4);
    radial_osk_state.radial_menu = twm_shell::ui::radial::RadialMenuState::new();
    radial_osk_state.radial_menu.center = [960, 540];
    radial_osk_state.radial_menu.visible = true;
    radial_osk_state.osk = twm_shell::ui::osk::OskState::new(1920, 1080);
    radial_osk_state.osk.visible = true;
    radial_osk_state.battery.perimeter_border.active = true;
    results.push(bench("render_frame_1080p_radial_osk_bat", "Rendering", 3, 20, || {
        let buf = render_frame(black_box(&radial_osk_state), 1920, 1080);
        black_box(buf);
    }));

    let mut reusable_buf = Vec::with_capacity(1920 * 1080 * 4);
    results.push(bench("render_frame_into_1080p_reused", "Rendering", 3, 25, || {
        render_frame_into(&mut reusable_buf, black_box(&base_state), 1920, 1080);
        black_box(reusable_buf.len());
    }));

    // -----------------------------------------------------------------------
    // 2. PNG Encoding & Decoding (1920x1080 RGBA -> PNG -> RGBA -> thumbnail)
    // -----------------------------------------------------------------------
    let rgba_1080p = render_frame(&spotlight_state, 1920, 1080);
    let tmp_png = tempfile::NamedTempFile::new().expect("temp png");
    results.push(bench("write_png_rgba_1080p", "PNG Encoding", 2, 12, || {
        write_png_rgba(1920, 1080, black_box(&rgba_1080p), tmp_png.path()).unwrap();
    }));
    let png_bytes = std::fs::read(tmp_png.path()).expect("read encoded png");
    println!(
        "{:<42} | size {:>9} bytes",
        "write_png_rgba_1080p_output_size",
        png_bytes.len()
    );
    results.push(bench("decode_png_rgba_1080p", "PNG Decoding", 2, 10, || {
        let decoded = decode_png_rgba(black_box(&png_bytes)).unwrap();
        black_box(decoded.2.len());
    }));
    let (_, _, decoded_rgba) = decode_png_rgba(&png_bytes).unwrap();
    results.push(bench("downsample_rgba_premul_1080p_to_256", "PNG Decoding", 2, 10, || {
        let thumb = downsample_rgba_premul(black_box(&decoded_rgba), 1920, 1080, 256, 144);
        black_box(thumb.2.len());
    }));

    // -----------------------------------------------------------------------
    // 3. Layout & WM Core
    // -----------------------------------------------------------------------
    let win_list_20 = make_windows(20);
    let win_refs_20: Vec<&WindowEntry> = win_list_20.iter().collect();
    results.push(bench("layout_calc_20_windows_with_gaps", "WM & Layout", 50, 2000, || {
        let g = calculate_geometries_with_gaps(
            LayoutKind::Tile,
            black_box(&win_refs_20),
            [0, 0, 1920, 1080],
            28,
            0.55,
            1,
            8,
            12,
        );
        black_box(g);
    }));

    let mut layout_state = make_shell_state(24);
    results.push(bench("wm_recompute_current_layout_24_win", "WM & Layout", 20, 500, || {
        recompute_current_layout(black_box(&mut layout_state));
    }));

    let mut focus_state = make_shell_state(30);
    let observer = std::sync::Arc::new(twm_shell::ipc::observer::ObserverHub::new());
    let mut toggle = 1u32;
    results.push(bench("wm_update_focus_30_windows", "WM & Layout", 50, 2000, || {
        toggle = if toggle == 30 { 1 } else { toggle + 1 };
        update_focus(black_box(&mut focus_state), &observer, Some(toggle));
    }));

    results.push(bench("wm_find_top_visible_30_windows", "WM & Layout", 50, 3000, || {
        let res = find_top_visible(
            black_box(&focus_state.focus_stack),
            black_box(&focus_state.windows),
            1,
        );
        black_box(res);
    }));

    // -----------------------------------------------------------------------
    // 4. Fuzzy Search & Spotlight Query
    // -----------------------------------------------------------------------
    let candidates = [
        "Foot Terminal",
        "Zen Browser",
        "Toggle Status Bar",
        "Screenshot (Region)",
        "Clipboard History",
        "Lock Session",
        "twm-shell-workspace",
        "alacritty-floating-term",
        "neovim-project-finder",
        "firefox-developer-edition",
    ];
    results.push(bench("sysmenu_fuzzy_score_10_candidates", "Search & Filter", 100, 5000, || {
        let mut total = 0i32;
        for &c in &candidates {
            if let Some(s) = fuzzy_score(black_box("tmw"), black_box(c)) {
                total += s;
            }
            if let Some(s) = fuzzy_score(black_box("foot"), black_box(c)) {
                total += s;
            }
        }
        black_box(total);
    }));

    let mut menu_100 = SysMenuState::new(1920, 1080);
    let items_100: Vec<SysMenuItem> = (0..100)
        .map(|i| SysMenuItem::builtin(format!("item-{i}"), format!("Project Workspace Entry #{i}"), "Open in nvim"))
        .collect();
    menu_100.open_custom("Projects", items_100, 1920, 1080);
    results.push(bench("sysmenu_apply_filter_100_items", "Search & Filter", 20, 1000, || {
        menu_100.query = "proj9".to_string();
        menu_100.apply_filter(1920, 1080);
        black_box(menu_100.items.len());
    }));

    let mut spot = SpotlightState::new(1920, 1080);
    let spot_windows = make_windows(20);
    results.push(bench("spotlight_query_20_windows_catalog", "Search & Filter", 20, 1000, || {
        let res = spot.query(black_box("zen"), black_box(&spot_windows));
        black_box(res);
    }));

    // -----------------------------------------------------------------------
    // 5. State Serialization (IPC get_state hot path)
    // -----------------------------------------------------------------------
    let ipc_state = make_shell_state(20);
    results.push(bench("ipc_serialize_shell_state_20_win", "IPC & State", 20, 1000, || {
        let json = serde_json::to_string(black_box(&ipc_state)).unwrap();
        black_box(json);
    }));

    println!("{:-<105}", "");

    let out_path = std::env::var("TWM_BENCH_OUT").unwrap_or_else(|_| "/tmp/twm_bench.json".to_string());
    let report = BenchReport {
        timestamp: format!("{:?}", std::time::SystemTime::now()),
        results,
    };
    let json = serde_json::to_string_pretty(&report).unwrap();
    std::fs::write(&out_path, json).expect("write bench json");
    println!("Saved benchmark results to {out_path}");
}
