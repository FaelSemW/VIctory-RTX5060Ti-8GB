//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

#[cfg(windows)]
mod ambient;
#[cfg(all(windows, feature = "diagnostics"))]
mod capture;
#[cfg(windows)]
mod compose;
pub mod console;
#[cfg(all(windows, feature = "diagnostics"))]
mod copystat;
#[cfg(all(windows, feature = "diagnostics"))]
mod faultbook;
#[cfg(windows)]
mod cores;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod draw;
pub mod dxgi;
#[cfg(windows)]
mod external;
pub mod fence;
pub mod frame;
#[cfg(all(windows, feature = "diagnostics"))]
mod book;
#[cfg(windows)]
mod heap_marks;
#[cfg(windows)]
mod host;
/// The F1 settings menu is shown (`host/menu.rs`): the title gets no keyboard meanwhile
/// (read by the input module).
pub static SETTINGS_MENU_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(windows)]
mod indirect;
#[cfg(windows)]
mod inplace;
#[cfg(windows)]
mod port;
#[cfg(windows)]
mod land;
pub mod list;
pub mod object;
pub mod pipeline;
#[cfg(windows)]
mod picked;
#[cfg(windows)]
mod pool;
#[cfg(all(windows, feature = "diagnostics"))]
mod popwatch;
#[cfg(windows)]
mod primitive;
pub mod query;
pub mod queue;
#[cfg(all(windows, feature = "diagnostics"))]
pub mod replay;
#[cfg(windows)]
mod residency;
pub mod resource;
pub mod root;
#[cfg(windows)]
mod safecopy;
#[cfg(windows)]
mod sampler;
#[cfg(windows)]
pub mod shader_cache;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod shadow;
#[cfg(windows)]
mod tiles;
pub mod signature;
#[cfg(windows)]
pub mod streamline;
mod switch;
#[cfg(all(windows, feature = "diagnostics"))]
mod ab;
#[cfg(windows)]
mod tdr;
#[cfg(windows)]
mod texture;
pub mod timeline;
#[cfg(windows)]
pub mod titlewrite;
#[cfg(windows)]
mod upload;
#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod texback;

#[cfg(windows)]
pub use host::on_failure;

/// Whether `switch` is on now, if it is one of those `VICTORY_AB` turns on and
/// off while the title runs (`ab`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn switched(switch: &str) -> Option<bool> {
    ab::pick(switch)
}

/// What the frame is at (`copystat::phase`), for the sampling profiler.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn frame_phase() -> u32 {
    copystat::phase()
}

/// Frames the title has begun (its frame waits that ended), for logs.
pub fn frames_begun() -> u64 {
    frame::current()
}
#[cfg(windows)]
pub use inplace::{title_memory_freeing, title_memory_section, title_memory_section_gone, title_memory_view};
#[cfg(windows)]
pub use shadow::title_memory_write_combined;

/// Summary of the primary hardware adapter and host memory/CPU topology, used by
/// the launcher to pick safe defaults on 6 GB VRAM / 16 GB RAM / 6-core PCs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareProbe {
    pub gpu_name: String,
    pub vendor_id: u32,
    pub dedicated_vram_bytes: u64,
    pub total_ram_bytes: u64,
    pub logical_cores: usize,
}

impl HardwareProbe {
    /// Returns true when the adapter is an NVIDIA GPU whose name indicates RTX / Tensor cores.
    pub fn supports_rtx_dlss(&self) -> bool {
        let upper = self.gpu_name.to_ascii_uppercase();
        self.vendor_id == 0x10DE && (upper.contains("RTX") || upper.contains("TITAN V"))
    }
}

/// Probes the best available hardware DXGI adapter, physical RAM, and logical CPU count.
#[cfg(windows)]
pub fn probe_hardware() -> HardwareProbe {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };
    let mut gpu_name = String::new();
    let mut vendor_id = 0u32;
    let mut dedicated_vram_bytes = 0u64;
    // SAFETY: plain read-only DXGI enumeration of adapters.
    if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        let mut index = 0u32;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
            index += 1;
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let vram = desc.DedicatedVideoMemory as u64;
            if gpu_name.is_empty() || vram > dedicated_vram_bytes {
                let len = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                gpu_name = String::from_utf16_lossy(&desc.Description[..len]);
                vendor_id = desc.VendorId;
                dedicated_vram_bytes = vram;
            }
        }
    }
    let total_ram_bytes = residency::total_physical_ram_bytes().unwrap_or(0);
    let logical_cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    HardwareProbe {
        gpu_name,
        vendor_id,
        dedicated_vram_bytes,
        total_ram_bytes,
        logical_cores,
    }
}

#[cfg(not(windows))]
pub fn probe_hardware() -> HardwareProbe {
    HardwareProbe {
        gpu_name: String::new(),
        vendor_id: 0,
        dedicated_vram_bytes: 0,
        total_ram_bytes: 0,
        logical_cores: std::thread::available_parallelism().map_or(4, |n| n.get()),
    }
}
#[cfg(windows)]
pub use watch::{
    SoftViews, kernel_writing, soft_view_guards, title_memory_allocated, title_memory_freed, title_memory_made_real,
    title_memory_reading, title_memory_remapped, title_memory_remapping, title_memory_splitting, title_memory_unmapping,
    title_memory_written, use_lazy_views, use_soft_views, writing as kernel_will_write,
};
