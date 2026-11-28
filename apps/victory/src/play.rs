//! `victory play`, and `victory` started with no command at all (a double
//! click): automatically detects host hardware (including GTX 1660 Super 6 GB /
//! 16 GB RAM / 6-core Ryzen CPUs), locates or asks once for `game_scarlett_master.exe`,
//! pre-warms GPU shaders on first launch, and starts the game with no manual setup.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The title's executable, looked for automatically or picked once via dialog.
const GAME: &str = "game_scarlett_master.exe";

/// `scripts\get-nvidia-sdks.ps1`, run by Windows PowerShell.
const FETCH: &str = include_str!("../../../scripts/get-nvidia-sdks.ps1");

/// Core settings shared across NVIDIA GPUs.
const SETTINGS: &[(&str, &str)] = &[
    // Submission and copy machinery (`VICTORY_PORT_CONSTANTS` stays off so the
    // GPU does not read the constants heap across PCIe).
    ("VICTORY_THIN", "1"),
    ("VICTORY_JOIN_PARTS", "8"),
    ("VICTORY_RELAY", "2"),
    ("VICTORY_RELAY_COPY", "1"),
    ("VICTORY_WIDE_BACK", "1"),
    ("VICTORY_CARD_REHASH_RUNS", "1"),
    ("VICTORY_JOIN_COPIES", "1"),
    ("VICTORY_CARD_STEPS", "2"),
    ("VICTORY_CARD_AWAKE", "1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "64"),
    ("VICTORY_INDIRECT_WINDOW", "1"),
    ("VICTORY_INDIRECT_BATCH", "2"),
    ("VICTORY_UPLOAD_AHEAD", "1"),
    ("VICTORY_SHOW_AFTER", "1"),
    ("VICTORY_MAP_THREADS", "1"),
    // Shader writes into big write-combined copies stay on the card
    ("VICTORY_WC_NO_BACK", "1"),
    ("VICTORY_WC_NO_BACK_MIN_KB", "1024"),
    // Native GTA PC mouse capture and WASD controls
    ("VICTORY_MOUSE_CAPTURE", "1"),
    // The title's page-mapping copies kept without Windows views
    ("VICTORY_SOFT_VIEWS", "copies"),
    // Textures
    ("VICTORY_TEXTURE_POOL", "1"),
    ("VICTORY_RIPE_BLOCKS", "0"),
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    ("VICTORY_TEXTURE_CATCHUP", "0"),
    ("VICTORY_TEXTURE_STAGE_MS", "16"),
    ("VICTORY_LEVELS_ON_DEMAND", "0"),
    ("VICTORY_PRELUDE_UPLOADS", "1"),
    ("VICTORY_SHOW_NEW_LATER", "1"),
    ("VICTORY_POOL_SMALL", "0"),
    ("VICTORY_TABLED_REREAD", "1"),
    ("VICTORY_QUEUE_HOST_TEXTURES", "0"),
    // Descriptor heaps' records
    ("VICTORY_HEAP_SYNC_FIRST", "1"),
    ("VICTORY_SYNC_IN_PLACE", "1"),
    ("VICTORY_SPANS_QUICK", "1"),
    ("VICTORY_SYNC_FINE", "1"),
    ("VICTORY_HEAP_SYNC_AT_SUBMIT", "1"),
    // Single-bounce indirect light stand-in (prevents runaway white overexposure & milky haze)
    ("VICTORY_AMBIENT", "0.8"),
    ("VICTORY_AMBIENT_ONCE", "1"),
    ("VICTORY_AMBIENT_FLOOR", "0.04"),
    ("VICTORY_AMBIENT_SHADE", "1,0.6"),
    ("VICTORY_AMBIENT_AIR", "1.5"),
    ("VICTORY_AMBIENT_SPECULAR", "0.6,0.2"),
    // Pixel programs keep the console's early depth test
    ("VICTORY_EARLY_DEPTH", "1"),
    // Left out: the decal heap's defragmentation and the heat-haze pass
    ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
    // Pipelines the title makes are written down, for `victory warm`
    ("VICTORY_PIPELINE_BOOK", "1"),
];

/// Path settings a start keeps from its surroundings; every other
/// `VICTORY_...` variable is cleared before the settings are put in.
const KEPT: &[&str] = &[
    "VICTORY_CACHE_DIR",
    "VICTORY_CONFIG",
    "VICTORY_DATA_DIR",
    "VICTORY_GAME_DIR",
    "VICTORY_STREAMLINE_DIR",
    "VICTORY_LOG",
    "VICTORY_NO_WARM",
];

const RESOLUTIONS: [&str; 3] = ["1440", "1080to1440", "4k"];
const DLSS_MODES: [&str; 5] = ["off", "dlaa", "quality", "balanced", "performance"];

#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Play {
    /// The title's executable. Without it: searched automatically or picked once.
    exe: Option<PathBuf>,
    /// Force the Series S profile (lighter targets, ideal for 6 GB VRAM GPUs).
    #[arg(long)]
    series_s: bool,
    /// Force the Series X profile even on 6 GB / non-RTX GPUs.
    #[arg(long)]
    series_x: bool,
    /// 1440: output and scene 2560x1440; 1080to1440: scene 1920x1080
    /// upscaled by the title; 4k: the stock 3840x2160 output.
    #[arg(long, default_value = "1440", value_parser = RESOLUTIONS)]
    res: String,
    /// Upscaler preset (`quality`, `balanced`, `performance`, `dlaa`, `off`).
    /// Auto picks `quality` (DLSS) on RTX cards and `off` (native console scaling) on non-RTX cards.
    #[arg(long, value_parser = DLSS_MODES)]
    dlss: Option<String>,
    /// DLSS frame generation on from the start: frames shown for each one
    /// rendered, 2 to 6. Without it, it is ready and the F1 menu switches it.
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..=6))]
    framegen: Option<u32>,
    /// Frame generation not made ready at the start.
    #[arg(long)]
    no_framegen_ready: bool,
    /// Percentage of game shaders to pre-compile before opening the game (1..=100; default 100).
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u8).range(1..=100))]
    preload: u8,
    /// Legacy alias kept for compatibility (preload is already enabled by default).
    #[arg(long, hide = true)]
    warm: bool,
    /// Skip automatic pre-launch shader & pipeline preload.
    #[arg(long)]
    no_warm: bool,
    /// Frames a second at most (30: the title's own rate; 1000: no cap).
    #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u32).range(1..=1000))]
    fps: u32,
    /// Add or override a switch, as often as needed: `--set VICTORY_X=1`.
    #[arg(long = "set", value_name = "NAME=VALUE")]
    more: Vec<String>,
}

/// Detected host hardware capabilities used to select safe defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HardwareProfile {
    gpu_name: String,
    supports_rtx_dlss: bool,
    vram_bytes: u64,
    ram_bytes: u64,
    logical_cores: usize,
}

impl HardwareProfile {
    fn detect() -> Self {
        let probe = victory_hle::probe_hardware();
        Self {
            supports_rtx_dlss: probe.supports_rtx_dlss(),
            gpu_name: probe.gpu_name,
            vram_bytes: probe.dedicated_vram_bytes,
            ram_bytes: probe.total_ram_bytes,
            logical_cores: probe.logical_cores,
        }
    }

    fn is_constrained_vram(&self) -> bool {
        const SIX_HALF_GIB: u64 = 6500 << 20;
        self.vram_bytes > 0 && self.vram_bytes <= SIX_HALF_GIB
    }

    fn is_eight_gb_vram(&self) -> bool {
        const SIX_HALF_GIB: u64 = 6500 << 20;
        const NINE_GIB: u64 = 9000 << 20;
        self.vram_bytes > SIX_HALF_GIB && self.vram_bytes <= NINE_GIB
    }

    fn is_constrained_ram(&self) -> bool {
        const SEVENTEEN_GIB: u64 = 17 << 30;
        self.ram_bytes > 0 && self.ram_bytes <= SEVENTEEN_GIB
    }

    fn is_six_core_or_less(&self) -> bool {
        self.logical_cores > 0 && self.logical_cores <= 12
    }

    fn prefer_series_s(&self) -> bool {
        self.is_constrained_vram() || self.is_eight_gb_vram() || !self.supports_rtx_dlss
    }

    fn label(&self) -> &'static str {
        if self.is_constrained_vram() || !self.supports_rtx_dlss {
            "6 GB / GTX Optimized (Series S + Sharpened Mips + 16 GB RAM Guard)"
        } else if self.is_eight_gb_vram() {
            "8 GB RTX Optimized (Series S + DLSS Quality + 16 MB Pools)"
        } else if self.is_constrained_ram() {
            "12+ GB RTX + 16 GB RAM Safe (Series X + Lazy Commit)"
        } else {
            "High-Spec RTX (Series X 1440p + DLSS)"
        }
    }
}

/// `%LOCALAPPDATA%\victory`.
fn home() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("no %LOCALAPPDATA% to keep settings and logs in")?;
    Ok(PathBuf::from(base).join("victory"))
}

/// Where `victory get-dlss` puts NVIDIA's files.
fn nvidia_home() -> Result<PathBuf> {
    Ok(home()?.join("nvidia-sdk"))
}

fn has_streamline(dir: &Path) -> bool {
    dir.join("sl.interposer.dll").is_file()
}

/// The folder with NVIDIA's files: the one `VICTORY_STREAMLINE_DIR` names,
/// where `get-dlss` puts them, or beside this program (a repository's
/// `nvidia-sdk`, or the files themselves).
fn streamline_dir(here: &Path) -> Option<PathBuf> {
    let named = std::env::var_os("VICTORY_STREAMLINE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let ours = nvidia_home().ok().map(|d| d.join("Streamline").join("bin").join("x64"));
    let beside = [here.join("nvidia-sdk").join("Streamline").join("bin").join("x64"), here.to_path_buf()];
    named.into_iter().chain(ours).chain(beside).find(|d| has_streamline(d))
}

/// The lines `NAME=value` of the menu's file.
fn parse_menu(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .filter(|(k, _)| {
            k.starts_with("VICTORY_") && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .collect()
}

/// The settings of a start and whether it is the Series S profile: the
/// options, what the menu saved over them (`menu`), `--set` over both.
/// `streamline`: the folder with NVIDIA's files, if there is one.
fn settings(
    o: &Play,
    menu: &[(String, String)],
    streamline: Option<&Path>,
    hw: &HardwareProfile,
) -> (BTreeMap<String, String>, bool) {
    let saved = |k: &str| menu.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let default_series_s = if o.series_s {
        true
    } else if o.series_x {
        false
    } else {
        hw.prefer_series_s()
    };
    let series_s = saved("VICTORY_MENU_CONSOLE").map_or(default_series_s, |c| c == "series-s");
    let res = saved("VICTORY_MENU_RES").filter(|r| RESOLUTIONS.contains(r)).unwrap_or(&o.res);
    let default_mode = o.dlss.as_deref().unwrap_or(if hw.supports_rtx_dlss { "quality" } else { "off" });
    let dlss = saved("VICTORY_MENU_DLSS")
        .filter(|d| DLSS_MODES.contains(d))
        .unwrap_or(default_mode);
    // 0: off; 2 to 6: that many frames shown for each one rendered (1, from an older file: 2).
    let (mut framegen, mut times) = (o.framegen.is_some(), o.framegen.unwrap_or(2));
    if let Some(saved) = saved("VICTORY_MENU_FRAMEGEN") {
        let n = saved.parse::<u32>().ok().filter(|n| (1..=6).contains(n));
        framegen = n.is_some();
        if let Some(n) = n.filter(|n| *n >= 2) {
            times = n;
        }
    }
    if hw.is_eight_gb_vram() || hw.is_constrained_vram() {
        times = times.min(2);
    }
    let fps = saved("VICTORY_MENU_FPS")
        .and_then(|f| f.parse::<u32>().ok())
        .filter(|f| (1..=1000).contains(f))
        .unwrap_or(o.fps);

    let mut s: BTreeMap<String, String> = SETTINGS.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));

    // Cap uncompiled world pipeline waits per frame (16 ms to protect 60 Hz frame pacing) while
    // keeping the screen/composite budget at 10 s so screen passes are never dropped.
    set("VICTORY_PIPELINE_WAIT_MS", "16");

    // 16 GB RAM hosts need demand-committed physical pages and physical-only residency checks.
    if hw.is_constrained_ram() {
        set("VICTORY_LAZY_PHYSICAL", "1");
        set("VICTORY_PRESSURE_PHYSICAL", "1");
        set("VICTORY_WAIT_RESIDENT", "textures");
        set("VICTORY_TEXTURE_KEEP_PERCENT", "72");
    }
    // Constrained VRAM / GTX cards keep ~64% texture keep target and card-local constants (never PCIe),
    // disable mip-on-demand (sharpness parity with Series S / foxhound), and apply foxhound ambient tuning.
    if hw.is_constrained_vram() || !hw.supports_rtx_dlss {
        set("VICTORY_LEVELS_ON_DEMAND", "0");
        set("VICTORY_WAIT_RESIDENT", "textures");
        set("VICTORY_TEXTURE_KEEP_PERCENT", "64");
        set("VICTORY_MEMORY_CARD_MB", "512");
        set("VICTORY_PORT_CONSTANTS", "0");
        set("VICTORY_AMBIENT_AIR", "1.5");
        set("VICTORY_AMBIENT_FLOOR", "0.04");
        set("VICTORY_AMBIENT_SHADE", "1,0.6");
    } else if hw.is_eight_gb_vram() {
        // 8 GB VRAM (e.g. RTX 5060 Ti 8 GB, ~6.2-7.1 GiB WDDM budget): shrink texture pool
        // blocks to 16 MiB, cap shadow buffers/arenas at 512 MiB, and keep idle textures
        // below 74% so Series S + DLSS Quality never hit Streamline error 39 or PCIe spill.
        set("VICTORY_WAIT_RESIDENT", "textures");
        set("VICTORY_TEXTURE_BLOCK_MB", "16");
        set("VICTORY_TEXTURE_KEEP_PERCENT", "74");
        set("VICTORY_CARD_BUFFERS_MB", "512");
        set("VICTORY_MEMORY_CARD_MB", "512");
        set("VICTORY_PLACED_ORDER", "1");
    }
    // 6-core / 12-thread CPUs (e.g. Ryzen 5 5500): accelerate per-frame list translation while keeping
    // background PSO compilation at lowest priority; 16+ thread CPUs unlock full worker pools.
    let cores = hw.logical_cores.max(4);
    if hw.is_six_core_or_less() {
        set("VICTORY_THIN_THREADS", &(cores / 2).clamp(3, 6).to_string());
        set("VICTORY_LAND_THREADS", &(cores / 4).clamp(2, 4).to_string());
        set("VICTORY_UNDER_THREADS", &(cores / 3).clamp(2, 4).to_string());
        set("VICTORY_PIPELINE_WORKERS", &(cores / 3).clamp(2, 4).to_string());
        set("VICTORY_PIPELINE_LOWEST", "1");
    } else {
        set("VICTORY_PLACED_ORDER", "1");
        set("VICTORY_THIN_THREADS", "12");
        set("VICTORY_UNDER_THREADS", "8");
        set("VICTORY_LAND_THREADS", if cores >= 24 { "8" } else { "6" });
        set("VICTORY_PIPELINE_LOWEST", "1");
    }

    if !series_s {
        match res {
            "1440" => set("VICTORY_NATIVE_1440P", "1"),
            "1080to1440" => set("VICTORY_RENDER_1080P", "1"),
            _ => {}
        }
    }
    let (mut dlss_on, mut framegen_x) = (false, None);
    let mut effective_upscale_menu = "off";
    let small_vram = hw.is_eight_gb_vram() || hw.is_constrained_vram();
    if dlss != "off" && hw.supports_rtx_dlss
        && let Some(dir) = streamline
    {
        dlss_on = true;
        effective_upscale_menu = dlss;
        set("VICTORY_DLSS", "1");
        set("VICTORY_DLSS_MODE", dlss);
        set("VICTORY_STREAMLINE_DIR", &dir.to_string_lossy());
        if framegen {
            framegen_x = Some(times);
        } else if !o.no_framegen_ready && !small_vram {
            framegen_x = Some(0); // ready, off on >=12 GB GPUs
        }
        if let Some(x) = framegen_x {
            set("VICTORY_FRAMEGEN", "1");
            set("VICTORY_FRAMEGEN_X", &x.to_string());
            // Frame generation reserves extra optical-flow/frame surfaces in VRAM: keep
            // extra texture headroom whenever FrameGen is active, especially on 8 GB GPUs.
            let room_pct = if framegen {
                if small_vram { "76" } else { "80" }
            } else if small_vram {
                "84"
            } else {
                "86"
            };
            set("VICTORY_TEXTURE_ROOM_PERCENT", room_pct);
        } else {
            // Without FrameGen, let Streamline's common plugin monitor Present directly
            // without loading sl.dlssg / retaining SwapChain FG buffers.
            set("VICTORY_STREAMLINE_PRESENT", "1");
            set("VICTORY_TEXTURE_ROOM_PERCENT", if small_vram { "84" } else { "86" });
        }
    }
    set("VICTORY_FRAME_INTERVAL_US", &(1_000_000.0 / f64::from(fps)).round().to_string());
    if fps > 30 {
        set("VICTORY_FRAME_INTERVAL_MS", "0");
        set("VICTORY_TITLE_FPS", &fps.min(60).to_string());
    }
    for (k, v) in menu.iter().filter(|(k, _)| !k.starts_with("VICTORY_MENU_")) {
        if v.is_empty() {
            s.remove(k);
        } else {
            s.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in o.more.iter().filter_map(|m| m.split_once('=')) {
        s.insert(k.trim().to_owned(), v.trim().to_owned());
    }
    // For the menu: what it shows as the current choices.
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    set("VICTORY_MENU_CONSOLE", if series_s { "series-s" } else { "series-x" });
    set("VICTORY_MENU_RES", res);
    set("VICTORY_MENU_DLSS", if dlss_on { effective_upscale_menu } else { "off" });
    set("VICTORY_MENU_FRAMEGEN", &framegen_x.unwrap_or(0).to_string());
    set("VICTORY_MENU_FPS", &fps.to_string());
    (s, series_s)
}

/// `year-month-day-hour-minute-second` (UTC) of `seconds` since 1970.
fn stamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // (Howard Hinnant's civil-from-days.)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// A new log file's name under `logs`, the ten newest of ours kept. The
/// process id is part of it: two starts in one second (a test beside a
/// player's own start, 2026-11-26) had the same name, and one of them was
/// left without a log.
fn log_file(logs: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(logs).with_context(|| format!("creating {}", logs.display()))?;
    let mut old: Vec<PathBuf> = std::fs::read_dir(logs)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("play-")))
        .collect();
    old.sort();
    for gone in old.iter().rev().skip(9) {
        let _ = std::fs::remove_file(gone);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Ok(logs.join(format!("play-{}-{}.log", stamp(now), std::process::id())))
}

/// Runs the fetcher: NVIDIA's files from NVIDIA's GitHub into `to`.
fn fetch(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-nvidia-sdks.ps1");
    std::fs::write(&script, FETCH).with_context(|| format!("writing {}", script.display()))?;
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-To")
        .arg(to)
        .status()
        .context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && has_streamline(&to.join("Streamline").join("bin").join("x64")),
        "NVIDIA's files did not arrive (see above); the title runs without DLSS and frame generation"
    );
    Ok(())
}

/// `victory get-dlss`.
pub(crate) fn get_dlss() -> Result<()> {
    let to = nvidia_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch(&to)
}

/// Asks once, at a start without NVIDIA's files, whether to fetch them.
fn offer_dlss() {
    let Ok(to) = nvidia_home() else { return };
    let declined = to.join("declined");
    if declined.exists() || !std::io::stdin().is_terminal() {
        println!("No NVIDIA files: running without DLSS and frame generation (`victory get-dlss` fetches them).");
        return;
    }
    println!("NVIDIA's DLSS and frame generation files are not on this PC yet. They are NVIDIA's own,");
    println!("under NVIDIA's licences, and come from github.com/NVIDIA-RTX/Streamline (about 70 MB, once).");
    println!("Arquivos DLSS / Frame Generation da NVIDIA (~70 MB, 1x) nao encontrados. Pressione Enter para baixar.");
    print!("Download them now? [Y/n] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if answer.trim().to_ascii_lowercase().starts_with('n') {
        let _ = std::fs::create_dir_all(&to);
        let _ = std::fs::write(&declined, "asked once; `victory get-dlss` fetches them\r\n");
        println!("Not downloaded. `victory get-dlss` does it later; the title runs with its own upscaling.");
    } else if let Err(e) = fetch(&to) {
        println!("{e:#}");
    }
}

/// Companion DLLs that must sit beside `game_scarlett_master.exe` for a playable package.
const COMPANION_DLLS: [&str; 4] = [
    "XboxBvhBuilder.dll",
    "amd_fidelityfx_loader_xbox.dll",
    "libHttpClient.GDK.dll",
    "Bink2Scarlett.dll",
];

/// Returns missing companion DLLs in `exe`'s folder (empty when the dump package is complete).
fn missing_package_dlls(exe: &Path) -> Vec<&'static str> {
    let Some(dir) = exe.parent() else {
        return COMPANION_DLLS.to_vec();
    };
    COMPANION_DLLS
        .iter()
        .copied()
        .filter(|dll| !dir.join(dll).is_file())
        .collect()
}

/// True when `exe` sits inside a complete title dump folder rather than a lone copied executable.
fn is_complete_game_exe(exe: &Path) -> bool {
    exe.is_file() && missing_package_dlls(exe).is_empty()
}

fn should_skip_scan_dir(dir: &Path) -> bool {
    dir.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
        matches!(
            name.to_ascii_lowercase().as_str(),
            "windows"
                | "program files"
                | "program files (x86)"
                | "programdata"
                | "$recycle.bin"
                | "system volume information"
                | "recovery"
                | "perflogs"
                | "msocache"
                | "appdata"
        )
    })
}

/// Looks quickly (depth <= 3) on local fixed drives for a complete `game_scarlett_master.exe` package.
fn scan_fixed_drives() -> Option<PathBuf> {
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    fn scan_dir(dir: &Path, depth: u8) -> Option<PathBuf> {
        let candidate = dir.join(GAME);
        if is_complete_game_exe(&candidate) {
            return Some(candidate);
        }
        if depth == 0 {
            return None;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return None;
        };
        for entry in entries.flatten() {
            let sub = entry.path();
            if sub.is_dir() && !should_skip_scan_dir(&sub)
                && let Some(found) = scan_dir(&sub, depth - 1)
            {
                return Some(found);
            }
        }
        None
    }

    const DRIVE_FIXED: u32 = 3;
    // SAFETY: parameterless query returning a drive bitmask.
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u8 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i) as char;
        let root_str = format!("{letter}:\\");
        let root_wide: Vec<u16> = root_str.encode_utf16().chain([0]).collect();
        // SAFETY: NUL-terminated drive root path.
        if unsafe { GetDriveTypeW(root_wide.as_ptr()) } != DRIVE_FIXED {
            continue;
        }
        if let Some(found) = scan_dir(&PathBuf::from(&root_str), 3) {
            return Some(found);
        }
    }
    None
}

/// Native Windows Open File Dialog so double-clicking `victory.exe` from anywhere
/// lets the user point once to `game_scarlett_master.exe`.
fn pick_game_exe_dialog() -> Option<PathBuf> {
    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: usize,
        h_instance: usize,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: isize,
        lpfn_hook: usize,
        lp_template_name: *const u16,
        pv_reserved: usize,
        dw_reserved: u32,
        flags_ex: u32,
    }
    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    let mut file_buf = vec![0u16; 4096];
    let filter: Vec<u16> = "GTA VI (game_scarlett_master.exe)\0game_scarlett_master.exe\0Executables (*.exe)\0*.exe\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Select game_scarlett_master.exe (saved automatically for future runs)\0"
        .encode_utf16()
        .collect();
    let mut ofn = OpenFileNameW {
        l_struct_size: size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        h_instance: 0,
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null_mut(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: file_buf.as_mut_ptr(),
        n_max_file: file_buf.len() as u32,
        lpstr_file_title: std::ptr::null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: std::ptr::null(),
        lpstr_title: title.as_ptr(),
        flags: OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: std::ptr::null(),
        l_cust_data: 0,
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
        pv_reserved: 0,
        dw_reserved: 0,
        flags_ex: 0,
    };
    // SAFETY: valid zero-terminated UTF-16 buffers and sized OPENFILENAMEW struct.
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
    let picked = PathBuf::from(String::from_utf16_lossy(&file_buf[..len]));
    picked.is_file().then_some(picked)
}

fn ensure_complete_package(exe: &Path) -> Result<()> {
    let missing = missing_package_dlls(exe);
    if missing.is_empty() {
        return Ok(());
    }
    let folder = exe.parent().unwrap_or(Path::new("."));
    anyhow::bail!(
        "A pasta {} contem {} sozinho/incompleto (faltando: {}).\n\
         Copie TODA a pasta do dump do jogo (incluindo as DLLs, MicrosoftGame.config e pacotes de dados) \
         para esse PC, ou selecione o {GAME} dentro da pasta completa do jogo.",
        folder.display(),
        GAME,
        missing.join(", "),
    );
}

fn find_game_exe(explicit: Option<&PathBuf>, here: &Path, home: &Path) -> Result<PathBuf> {
    if let Some(p) = explicit {
        anyhow::ensure!(p.is_file(), "no {}", p.display());
        ensure_complete_package(p)?;
        return Ok(p.clone());
    }
    if let Some(p) = [here.join(GAME), PathBuf::from(GAME)]
        .into_iter()
        .find(|p| is_complete_game_exe(p))
    {
        return Ok(p);
    }
    if let Ok(cfg) = victory_core::Config::load()
        && let Some(dir) = cfg.game_dir
        && is_complete_game_exe(&dir.join(GAME))
    {
        return Ok(dir.join(GAME));
    }
    let saved_file = home.join("game-path.txt");
    if let Ok(saved) = std::fs::read_to_string(&saved_file) {
        let p = PathBuf::from(saved.trim());
        if is_complete_game_exe(&p) {
            return Ok(p);
        }
        if p.is_file() {
            println!(
                "Ignorando caminho salvo incompleto ({}) — procurando uma pasta completa do jogo...",
                p.display()
            );
            let _ = std::fs::remove_file(&saved_file);
        }
    }
    if let Some(found) = scan_fixed_drives() {
        let _ = std::fs::create_dir_all(home);
        let _ = std::fs::write(&saved_file, format!("{}\r\n", found.display()));
        return Ok(found);
    }
    if std::io::stdin().is_terminal() {
        println!("Pasta completa do jogo nao encontrada automaticamente. Selecione o {GAME} dentro da pasta completa...");
        if let Some(picked) = pick_game_exe_dialog() {
            ensure_complete_package(&picked)?;
            let _ = std::fs::create_dir_all(home);
            let _ = std::fs::write(&saved_file, format!("{}\r\n", picked.display()));
            return Ok(picked);
        }
    }
    anyhow::bail!(
        "nenhuma pasta completa com {GAME} encontrada (faltam as DLLs do jogo como XboxBvhBuilder.dll / Bink2Scarlett.dll ao lado do exe)"
    );
}

/// Returns shader-bearing inputs in `exe`'s folder so first-time pre-warming
/// avoids reading tens of gigabytes of unrelated asset packs (`.ttpf`, world packs).
fn shader_warm_targets(exe: &Path) -> Vec<PathBuf> {
    let Some(game_dir) = exe.parent() else {
        return Vec::new();
    };
    let is_dedicated_shader_file = |path: &Path| {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let lower = name.to_ascii_lowercase();
        lower.contains("shader")
            || matches!(
                path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
                Some("sgd" | "sgd5" | "cso")
            )
    };
    let mut dedicated = Vec::new();
    let mut companions = Vec::new();
    if let Ok(entries) = std::fs::read_dir(game_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_file() {
                if is_dedicated_shader_file(&path) {
                    dedicated.push(path);
                } else if path == exe
                    || path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
                {
                    companions.push(path);
                }
            } else if ft.is_dir()
                && let Ok(sub) = std::fs::read_dir(&path)
            {
                for sub_entry in sub.flatten() {
                    let sub_path = sub_entry.path();
                    if sub_entry.file_type().is_ok_and(|t| t.is_file())
                        && is_dedicated_shader_file(&sub_path)
                    {
                        dedicated.push(sub_path);
                    }
                }
            }
        }
    }
    if dedicated.is_empty() {
        return vec![game_dir.to_path_buf()];
    }
    // Compile the title's own executable and runtime DLLs first, then `shaders.rpf`.
    companions.sort();
    dedicated.sort();
    companions.extend(dedicated);
    companions
}

fn ensure_shaders_warmed(program: &Path, exe: &Path, cores: usize, percent: u8) {
    let Ok(cfg) = victory_core::Config::load() else { return };
    let Ok(shaders_dir) = cfg.cache_subdir("shaders") else { return };
    let marker = shaders_dir.join("warmed-v2.txt");
    let exe_str = exe.to_string_lossy();
    let pct = percent.clamp(1, 100);
    if pct == 100
        && let Ok(prev) = std::fs::read_to_string(&marker)
        && prev.trim() == exe_str.as_ref()
    {
        return;
    }
    let targets = shader_warm_targets(exe);
    if targets.is_empty() {
        return;
    }
    println!();
    println!("Preloading game shaders ({pct}%) before opening the game (prevents 3 FPS stutters)...");
    println!("Pre-carregando shaders ({pct}%) antes de abrir o jogo (somente na 1a vez, evita quedas de FPS)...");
    let jobs = cores.clamp(2, 16).to_string();
    let pct_str = pct.to_string();
    match std::process::Command::new(program)
        .args(["shaders"])
        .args(&targets)
        .args(["--jobs", &jobs, "--percent", &pct_str])
        .status()
    {
        Ok(status) if status.success() => {
            if pct == 100 {
                let _ = std::fs::write(&marker, format!("{exe_str}\n"));
            }
            println!("Shaders preloaded! Continuing launch...");
        }
        Ok(status) => {
            println!("Shader preload exited with {status}; continuing launch...");
        }
        Err(e) => {
            println!("Could not preload shaders ({e}); continuing launch...");
        }
    }
}

fn ensure_pipelines_warmed(program: &Path, cores: usize, constrained_ram: bool) {
    let Ok(cfg) = victory_core::Config::load() else { return };
    let Ok(shaders_dir) = cfg.cache_subdir("shaders") else { return };
    let pipelines_dir = shaders_dir.with_file_name("pipelines");
    let early_file = pipelines_dir.join("early-pipelines.txt");
    let has_early = std::fs::read_to_string(&early_file)
        .is_ok_and(|s| s.lines().any(|l| !l.trim().is_empty()));
    let has_known = pipelines_dir
        .join("known-pipelines.bin")
        .metadata()
        .is_ok_and(|m| m.len() >= 24);
    if !has_early && !has_known {
        println!();
        println!("[Preload 2/2 - Pipelines DX12] Pipelines serao mapeados e cacheados durante o 1o carregamento do jogo.");
        return;
    }
    let jobs = if constrained_ram {
        (cores / 2).clamp(2, 6)
    } else {
        (cores * 2 / 3).clamp(2, 8)
    }
    .to_string();
    println!();
    println!("Preloading DirectX 12 pipelines for your GPU ({jobs} workers)...");
    println!("Pre-carregando pipelines DirectX 12 para sua placa de video...");
    let mut cmd = std::process::Command::new(program);
    cmd.arg("warm");
    if has_early {
        cmd.arg("--used");
    } else {
        cmd.args(["--limit", "250"]);
    }
    cmd.args(["--jobs", &jobs]);
    let _ = cmd.status();
}

/// One-time upgrade for existing 8 GB installations whose saved `victory-settings.txt`
/// carried over blurry `performance` scaling or 3x-6x FrameGen multipliers (which lock
/// 60 Hz outputs to <=15 FPS and overflow 8 GB VRAM). User F1 edits after migration stick.
fn migrate_eight_gb_menu_settings(home: &Path, menu_file: &Path, hw: &HardwareProfile) {
    if !hw.is_eight_gb_vram() {
        return;
    }
    let marker = home.join("eight-gb-v2.migrated");
    if marker.exists() {
        return;
    }
    if let Ok(text) = std::fs::read_to_string(menu_file) {
        let mut changed = false;
        let updated: Vec<String> = text
            .lines()
            .map(|line| {
                let Some((k, v)) = line.split_once('=') else {
                    return line.to_owned();
                };
                let key = k.trim();
                let val = v.trim();
                if key == "VICTORY_MENU_DLSS" && matches!(val, "performance" | "ultraperformance") {
                    changed = true;
                    "VICTORY_MENU_DLSS=quality".to_owned()
                } else if key == "VICTORY_MENU_FRAMEGEN" && val.parse::<u32>().is_ok_and(|n| n >= 1) {
                    changed = true;
                    "VICTORY_MENU_FRAMEGEN=0".to_owned()
                } else {
                    line.to_owned()
                }
            })
            .collect();
        if changed {
            let mut out = updated.join("\n");
            if text.ends_with('\n') {
                out.push('\n');
            }
            let _ = std::fs::write(menu_file, out);
        }
    }
    let _ = std::fs::write(marker, "migrated\n");
}

/// What a start needs once its settings are in the environment.
pub(crate) struct Ready {
    pub(crate) exe: PathBuf,
    pub(crate) series_s: bool,
}

/// Finds the title, puts the settings into the environment and names the
/// log file (`VICTORY_LOG_FILE`). Called first thing, before any thread of
/// ours is started and before logging is set up.
pub(crate) fn prepare(o: &Play) -> Result<Ready> {
    let program = std::env::current_exe().context("this program's own path")?;
    let here = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let home = home()?;
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;

    let exe = find_game_exe(o.exe.as_ref(), &here, &home)?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    // (Windows' own long form `\\?\C:\...` back to the plain one.)
    let exe = PathBuf::from(exe.to_string_lossy().trim_start_matches(r"\\?\").to_owned());

    let hw = HardwareProfile::detect();
    let vram_gb = hw.vram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let ram_gb = hw.ram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    println!(
        "Hardware       {} ({vram_gb:.1} GB VRAM) | {ram_gb:.1} GB RAM | {} threads",
        if hw.gpu_name.is_empty() { "Unknown GPU" } else { &hw.gpu_name },
        hw.logical_cores
    );
    println!("Profile        {}", hw.label());

    if !o.no_warm && std::env::var_os("VICTORY_NO_WARM").is_none_or(|v| v != "1") {
        ensure_shaders_warmed(&program, &exe, hw.logical_cores, o.preload);
        ensure_pipelines_warmed(&program, hw.logical_cores, hw.is_constrained_ram());
    }

    let menu_file = home.join("victory-settings.txt");
    migrate_eight_gb_menu_settings(&home, &menu_file, &hw);
    let menu = parse_menu(&std::fs::read_to_string(&menu_file).unwrap_or_default());
    let wants_dlss = hw.supports_rtx_dlss
        && menu
            .iter()
            .rev()
            .find(|(k, _)| k == "VICTORY_MENU_DLSS")
            .map_or(o.dlss.as_deref().unwrap_or("quality"), |(_, v)| v.as_str())
            != "off";
    if wants_dlss && streamline_dir(&here).is_none() {
        offer_dlss();
    }
    let streamline = if hw.supports_rtx_dlss { streamline_dir(&here) } else { None };
    let (mut s, series_s) = settings(o, &menu, streamline.as_deref(), &hw);
    // Where the menu saves, and how it starts the title again (`--set` is not carried over).
    let quoted = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
    s.insert("VICTORY_MENU_FILE".to_owned(), menu_file.to_string_lossy().into_owned());
    s.insert("VICTORY_MENU_PLAY".to_owned(), program.to_string_lossy().into_owned());
    s.insert(
        "VICTORY_MENU_ARGS".to_owned(),
        format!("play {}{}", quoted(&exe), if o.no_framegen_ready { " --no-framegen-ready" } else { "" }),
    );
    let log = log_file(&home.join("logs"))?;
    let console = if series_s { "series-s" } else { "series-x" };
    let line: Vec<String> = s.iter().map(|(k, v)| format!("{k}={v}")).collect();
    std::fs::write(&log, format!("# console={console} build=release switches: {}\n", line.join(" ")))
        .with_context(|| format!("writing {}", log.display()))?;
    println!("Log: {}", log.display());
    println!("In-game keys: WASD + Mouse = Move/Camera | Shift = Sprint | Space = Jump | F = Car | R = Reload | Tab = Weapons | M = Map | F8 = Mouse Lock | F1 = Menu | F3 = Stats");
    s.insert("VICTORY_LOG_FILE".to_owned(), log.to_string_lossy().into_owned());

    let leftover: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| k.starts_with("VICTORY_") && !KEPT.contains(&k.as_str()))
        .collect();
    // SAFETY: the first thing this process does: no other thread of ours runs yet.
    unsafe {
        for k in leftover {
            std::env::remove_var(k);
        }
        for (k, v) in &s {
            std::env::set_var(k, v);
        }
    }
    Ok(Ready { exe, series_s })
}

/// After a start that went wrong in a window of its own (a double click):
/// the text stays until a key is pressed.
pub(crate) fn hold_window() {
    if std::io::stdin().is_terminal() {
        print!("Press Enter to close this window.");
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Play {
        Play {
            exe: None,
            series_s: false,
            series_x: false,
            res: "1440".to_owned(),
            dlss: None,
            framegen: None,
            no_framegen_ready: false,
            preload: 100,
            warm: false,
            no_warm: false,
            fps: 1000,
            more: Vec::new(),
        }
    }

    fn high_end_hw() -> HardwareProfile {
        HardwareProfile {
            gpu_name: "NVIDIA GeForce RTX 4070 SUPER".to_owned(),
            supports_rtx_dlss: true,
            vram_bytes: 12 << 30,
            ram_bytes: 32 << 30,
            logical_cores: 16,
        }
    }

    fn gtx_1660_super_hw() -> HardwareProfile {
        HardwareProfile {
            gpu_name: "NVIDIA GeForce GTX 1660 SUPER".to_owned(),
            supports_rtx_dlss: false,
            vram_bytes: 6_255_804_416,
            ram_bytes: 16 << 30,
            logical_cores: 12,
        }
    }

    fn rtx_5060_ti_8gb_hw() -> HardwareProfile {
        HardwareProfile {
            gpu_name: "NVIDIA GeForce RTX 5060 Ti".to_owned(),
            supports_rtx_dlss: true,
            vram_bytes: 8 << 30,
            ram_bytes: 16 << 30,
            logical_cores: 16,
        }
    }

    #[test]
    fn a_plain_start_is_the_launchers() {
        let dir = Path::new(r"C:\nvidia");
        let (s, series_s) = settings(&options(), &[], Some(dir), &high_end_hw());
        assert!(!series_s);
        for (k, v) in SETTINGS {
            assert_eq!(s.get(*k).map(String::as_str), Some(*v), "{k}");
        }
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!(get("VICTORY_PORT_CONSTANTS"), None);
        assert_eq!(get("VICTORY_NATIVE_1440P"), Some("1"));
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_DLSS_MODE")), (Some("1"), Some("quality")));
        assert_eq!(get("VICTORY_STREAMLINE_DIR"), Some(r"C:\nvidia"));
        // frame generation ready, off, with a little memory held back for it
        assert_eq!((get("VICTORY_FRAMEGEN"), get("VICTORY_FRAMEGEN_X")), (Some("1"), Some("0")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("86"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("1000"));
        assert_eq!((get("VICTORY_MENU_DLSS"), get("VICTORY_MENU_FRAMEGEN")), (Some("quality"), Some("0")));
        assert_eq!((get("VICTORY_MENU_CONSOLE"), get("VICTORY_MENU_FPS")), (Some("series-x"), Some("1000")));
    }

    #[test]
    fn gtx_1660_super_16gb_ryzen_5500_gets_optimized_defaults() {
        let dir = Path::new(r"C:\nvidia");
        let (s, series_s) = settings(&options(), &[], Some(dir), &gtx_1660_super_hw());
        let get = |k: &str| s.get(k).map(String::as_str);
        assert!(series_s);
        assert_eq!(get("VICTORY_MENU_CONSOLE"), Some("series-s"));
        assert_eq!(get("VICTORY_LEVELS_ON_DEMAND"), Some("0"));
        assert_eq!(get("VICTORY_LAZY_PHYSICAL"), Some("1"));
        assert_eq!(get("VICTORY_PRESSURE_PHYSICAL"), Some("1"));
        assert_eq!(get("VICTORY_WAIT_RESIDENT"), Some("textures"));
        assert_eq!(get("VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS"), None);
        assert_eq!(get("VICTORY_TEXTURE_KEEP_PERCENT"), Some("64"));
        assert_eq!(get("VICTORY_MEMORY_CARD_MB"), Some("512"));
        assert_eq!(get("VICTORY_PORT_CONSTANTS"), Some("0"));
        assert_eq!(get("VICTORY_PLACED_ORDER"), None);
        assert_eq!(get("VICTORY_AMBIENT"), Some("0.8"));
        assert_eq!(get("VICTORY_AMBIENT_ONCE"), Some("1"));
        assert_eq!(get("VICTORY_AMBIENT_FLOOR"), Some("0.04"));
        assert_eq!(get("VICTORY_AMBIENT_AIR"), Some("1.5"));
        assert_eq!(get("VICTORY_AMBIENT_SHADE"), Some("1,0.6"));
        assert_eq!(get("VICTORY_MOUSE_CAPTURE"), Some("1"));
        // Uses stock Series S scaling without forcing incompatible FSR4/DLSS overrides.
        assert_eq!(get("VICTORY_FSR_PATH"), None);
        assert_eq!(get("VICTORY_DLSS_MODE"), None);
        assert_eq!(get("VICTORY_DLSS"), None);
        assert_eq!(get("VICTORY_MENU_DLSS"), Some("off"));
        // 12-thread Ryzen 5 5500 accelerates list workers while keeping PSO compilers at lowest priority.
        assert_eq!(get("VICTORY_THIN_THREADS"), Some("6"));
        assert_eq!(get("VICTORY_LAND_THREADS"), Some("3"));
        assert_eq!(get("VICTORY_UNDER_THREADS"), Some("4"));
        assert_eq!(get("VICTORY_PIPELINE_WORKERS"), Some("4"));
        assert_eq!(get("VICTORY_PIPELINE_LOWEST"), Some("1"));
        assert_eq!(get("VICTORY_PIPELINE_WAIT_MS"), Some("16"));
        assert_eq!(get("VICTORY_SCREEN_WAIT_MS"), None);

        // Even if an older config saved `balanced`, non-RTX skips `VICTORY_FSR_PATH`.
        let saved_balanced = parse_menu("VICTORY_MENU_DLSS=balanced\n");
        let (s2, _) = settings(&options(), &saved_balanced, Some(dir), &gtx_1660_super_hw());
        assert_eq!(s2.get("VICTORY_FSR_PATH"), None);
        assert_eq!(s2.get("VICTORY_DLSS_MODE"), None);
        assert_eq!(s2.get("VICTORY_MENU_DLSS").map(String::as_str), Some("off"));
    }

    #[test]
    fn rtx_5060_ti_8gb_gets_optimized_defaults() {
        let dir = Path::new(r"C:\nvidia");
        let (s, series_s) = settings(&options(), &[], Some(dir), &rtx_5060_ti_8gb_hw());
        let get = |k: &str| s.get(k).map(String::as_str);
        // 8 GB RTX picks Series S, 16 MiB texture blocks, 512 MiB card buffer caps, and Present hook without sl.dlssg overhead.
        assert!(series_s);
        assert_eq!(get("VICTORY_MENU_CONSOLE"), Some("series-s"));
        assert_eq!(get("VICTORY_NATIVE_1440P"), None);
        assert_eq!(get("VICTORY_PORT_CONSTANTS"), None);
        assert_eq!(get("VICTORY_TEXTURE_BLOCK_MB"), Some("16"));
        assert_eq!(get("VICTORY_TEXTURE_KEEP_PERCENT"), Some("74"));
        assert_eq!(get("VICTORY_CARD_BUFFERS_MB"), Some("512"));
        assert_eq!(get("VICTORY_MEMORY_CARD_MB"), Some("512"));
        assert_eq!(get("VICTORY_WAIT_RESIDENT"), Some("textures"));
        assert_eq!(get("VICTORY_PLACED_ORDER"), Some("1"));
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_DLSS_MODE")), (Some("1"), Some("quality")));
        assert_eq!((get("VICTORY_FRAMEGEN"), get("VICTORY_FRAMEGEN_X")), (None, None));
        assert_eq!(get("VICTORY_STREAMLINE_PRESENT"), Some("1"));
        assert_eq!(get("VICTORY_MENU_FRAMEGEN"), Some("0"));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("84"));
        assert_eq!(get("VICTORY_PIPELINE_WAIT_MS"), Some("16"));
        assert_eq!(get("VICTORY_PIPELINE_LOWEST"), Some("1"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_MS"), Some("0"));
        assert_eq!(get("VICTORY_TITLE_FPS"), Some("60"));
        assert_eq!(get("VICTORY_AMBIENT_AIR"), Some("1.5"));
        assert_eq!(get("VICTORY_AMBIENT_FLOOR"), Some("0.04"));
        assert_eq!(get("VICTORY_AMBIENT_SHADE"), Some("1,0.6"));
        assert_eq!(get("VICTORY_AMBIENT_SPECULAR"), Some("0.6,0.2"));
        assert_eq!(get("VICTORY_THIN_THREADS"), Some("12"));
        assert_eq!(get("VICTORY_UNDER_THREADS"), Some("8"));
        assert_eq!(get("VICTORY_LAND_THREADS"), Some("6"));

        // Explicit --framegen on 8 GB caps at 2x to protect 60 Hz pacing and leaves 24% headroom.
        let mut fg = options();
        fg.framegen = Some(4);
        let (s_fg, _) = settings(&fg, &[], Some(dir), &rtx_5060_ti_8gb_hw());
        assert_eq!(s_fg.get("VICTORY_FRAMEGEN").map(String::as_str), Some("1"));
        assert_eq!(s_fg.get("VICTORY_FRAMEGEN_X").map(String::as_str), Some("2"));
        assert_eq!(s_fg.get("VICTORY_STREAMLINE_PRESENT"), None);
        assert_eq!(s_fg.get("VICTORY_TEXTURE_ROOM_PERCENT").map(String::as_str), Some("76"));
    }

    #[test]
    fn migrates_stale_eight_gb_menu_settings_once() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TempDir(std::env::temp_dir().join(format!("victory-8gb-migrate-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        std::fs::create_dir_all(&root.0).unwrap();
        let menu_file = root.0.join("victory-settings.txt");
        std::fs::write(
            &menu_file,
            "# Saved by F1 menu\nVICTORY_MENU_DLSS=performance\nVICTORY_MENU_FRAMEGEN=4\nVICTORY_MENU_FPS=60\n",
        )
        .unwrap();

        migrate_eight_gb_menu_settings(&root.0, &menu_file, &rtx_5060_ti_8gb_hw());
        let migrated = std::fs::read_to_string(&menu_file).unwrap();
        assert!(migrated.contains("VICTORY_MENU_DLSS=quality\n"));
        assert!(migrated.contains("VICTORY_MENU_FRAMEGEN=0\n"));
        assert!(migrated.contains("VICTORY_MENU_FPS=60\n"));

        // Subsequent user edits via F1 menu persist once the migration marker is written.
        std::fs::write(&menu_file, "VICTORY_MENU_DLSS=balanced\nVICTORY_MENU_FRAMEGEN=2\n").unwrap();
        migrate_eight_gb_menu_settings(&root.0, &menu_file, &rtx_5060_ti_8gb_hw());
        let after = std::fs::read_to_string(&menu_file).unwrap();
        assert!(after.contains("VICTORY_MENU_DLSS=balanced\n"));
        assert!(after.contains("VICTORY_MENU_FRAMEGEN=2\n"));
    }

    #[test]
    fn shader_warm_targets_skips_unrelated_data_packs() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TempDir(std::env::temp_dir().join(format!("victory-shader-targets-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        std::fs::create_dir_all(&root.0).unwrap();

        let exe = root.0.join("game_scarlett_master.exe");
        let shaders = root.0.join("shaders.rpf");
        let dll = root.0.join("amd_fidelityfx_upscaler_xbox.dll");
        let big_pack = root.0.join("pack").join("world.rpf");
        std::fs::create_dir_all(big_pack.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"mz").unwrap();
        std::fs::write(&shaders, b"rpf").unwrap();
        std::fs::write(&dll, b"mz").unwrap();
        std::fs::write(&big_pack, b"huge").unwrap();

        let targets = shader_warm_targets(&exe);
        assert_eq!(targets, vec![dll, exe, shaders]);
    }

    #[test]
    fn without_nvidias_files_there_is_no_dlss() {
        let (s, _) = settings(&options(), &[], None, &high_end_hw());
        assert!(!s.contains_key("VICTORY_DLSS") && !s.contains_key("VICTORY_FRAMEGEN"));
        assert!(!s.contains_key("VICTORY_TEXTURE_ROOM_PERCENT"));
        assert_eq!(s.get("VICTORY_MENU_DLSS").map(String::as_str), Some("off"));
    }

    #[test]
    fn what_the_menu_saved_goes_over_the_options() {
        let menu = parse_menu(
            "# Saved by the F1 menu\r\nVICTORY_MENU_FRAMEGEN=6\r\nVICTORY_MENU_CONSOLE=series-s\r\n\
             VICTORY_MENU_DLSS=performance\r\nVICTORY_MENU_FPS=60\r\nVICTORY_BVH_BUILDER=\r\n\
             VICTORY_AMBIENT=0.5\r\nVICTORY_EARLY_DEPTH=\r\nnot a setting=1\r\n",
        );
        let (s, series_s) = settings(&options(), &menu, Some(Path::new("x")), &high_end_hw());
        let get = |k: &str| s.get(k).map(String::as_str);
        assert!(series_s);
        // the Series S profile has no picture size of its own
        assert_eq!(get("VICTORY_NATIVE_1440P"), None);
        assert_eq!((get("VICTORY_DLSS_MODE"), get("VICTORY_FRAMEGEN_X")), (Some("performance"), Some("6")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("80"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("16667"));
        // a switch with a value is set, an empty one unset; the menu's own choices are not switches
        assert_eq!((get("VICTORY_AMBIENT"), get("VICTORY_EARLY_DEPTH")), (Some("0.5"), None));
        assert_eq!(get("VICTORY_BVH_BUILDER"), None);
        assert_eq!(get("VICTORY_MENU_FRAMEGEN"), Some("6"));
    }

    #[test]
    fn options_and_set_are_applied() {
        let mut o = options();
        (o.res, o.dlss, o.framegen, o.fps) = ("1080to1440".to_owned(), Some("off".to_owned()), Some(4), 30);
        o.more = vec!["VICTORY_AMBIENT=0".to_owned(), "VICTORY_NEW = 2".to_owned()];
        let (s, _) = settings(&o, &[], Some(Path::new("x")), &high_end_hw());
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_RENDER_1080P"), get("VICTORY_NATIVE_1440P")), (Some("1"), None));
        // no DLSS, so no frame generation either
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_FRAMEGEN")), (None, None));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("33333"));
        assert_eq!((get("VICTORY_AMBIENT"), get("VICTORY_NEW")), (Some("0"), Some("2")));
    }

    #[test]
    fn incomplete_game_package_is_detected() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TempDir(std::env::temp_dir().join(format!("victory-pkg-check-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&root.0);
        std::fs::create_dir_all(&root.0).unwrap();

        let exe = root.0.join("game_scarlett_master.exe");
        std::fs::write(&exe, b"mz").unwrap();
        assert!(!is_complete_game_exe(&exe));
        assert_eq!(missing_package_dlls(&exe).len(), 4);
        let err = ensure_complete_package(&exe).unwrap_err().to_string();
        assert!(err.contains("Bink2Scarlett.dll"), "{err}");

        for dll in COMPANION_DLLS {
            std::fs::write(root.0.join(dll), b"mz").unwrap();
        }
        assert!(is_complete_game_exe(&exe));
        assert!(ensure_complete_package(&exe).is_ok());
    }

    #[test]
    fn stamps_are_dates() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_795_753_200), "20261127-042000");
        assert_eq!(stamp(951_782_400), "20000229-000000");
    }
}
