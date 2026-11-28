# RTX 5060 Ti 8 GB + 32 GB RAM — Measurements & Tuning Notes

This document records the measured telemetry from real sessions on an **8 GB RTX 5060 Ti** test system and explains the fixes implemented in this fork to fit within Windows WDDM 8 GB local VRAM budgets while maintaining image quality and frame pacing.

> Status: **Active optimization (WIP)** — baseline bottleneck logs are documented below; post-patch live gameplay telemetry is being collected as tuning continues toward 20–30+ FPS and beyond.

---

## Test Rig Specifications

| Component | Observed / Reported Spec |
|---|---|
| **GPU** | NVIDIA GeForce RTX 5060 Ti (8 GB GDDR7) |
| **System RAM** | 32 GB (`15,147 MB` DXGI shared GPU budget) |
| **OS / Driver** | Windows 11 (`OS 10.0.26300`), NVIDIA Driver `621.14` |
| **DLSS / Streamline** | Streamline SDK `2.14.16` (NGX `310.9.16`) |
| **DXGI Local VRAM Budget** | `7,123 MB` at startup → `6,137–6,454 MB` during 3D rendering |
| **Profile** | Xbox Series S (`series-s`), `1920x1080` SDR output |

---

## Baseline Log Telemetry (Pre-Fix Run)

Captured from a **22m 23s** continuous session (`04:30:32Z`–`04:52:55Z`, build prior to the `16 MiB` pool and FrameGen pacing fixes, with legacy saved menu settings `VICTORY_MENU_DLSS=performance` and `VICTORY_MENU_FRAMEGEN=4` on a 60 Hz display):

| Phase / Metric | Measured Value |
|---|---|
| **Menus / loading screens** | `30.0–64.9 FPS` (`15.4–33.4 ms/frame`, title limiter capped menus at 30 FPS) |
| **3D gameplay & cutscenes (`draws >= 500`, `n = 195`)** | **Avg `13.4 FPS`** · Min `5.9 FPS` · Max `16.2 FPS` (`avg 4,057 draws/frame`, peak `12,169`) |
| **Heavy 3D scenes (`draws >= 1500`, `n = 166`)** | **Avg `13.3 FPS`** · Locked mainly at **`13.4–14.0 FPS`** (`71.3–74.8 ms/frame`) |
| **GPU busy (logged 3D samples)** | Avg `5.1 ms` · Peak `70.6 ms` (during PCIe VRAM spill) |
| **Present thread stall** | `63.6–64.9 ms` in `Present` (`0` generated frames shown despite `FRAMEGEN=4`) |
| **Peak DXGI local VRAM `in use`** | `7,190–7,191 MB` against `6,368–6,441 MB` budget |
| **Peak shared system RAM spill** | `5,763 MB` |
| **Free space trapped in `64 MiB` texture blocks** | `1,447–1,453 MB` (`~1.4–1.6 GB` unfreeable inside partial heaps) |
| **Default `shadow::card_limits`** | `card_buffers_max_mb = 1282` |
| **Streamline DLSS errors** | `13,653` × `out of VRAM (39)` after stopping at `136` upscalings |
| **Texture queue state** | `244,981` uploaded (`13,236 MB`), `89,898–90,009` passed over unmapped (`no room, new textures wait`) |

For reference on smaller VRAM cards, an earlier Series S test log on a `5,198 MB` DXGI budget GPU measured `30.0–60.0 FPS` in menus/loading and `5.1–7.8 FPS` (`128.7–196.5 ms/frame`, `1,639–3,268 draws/frame`) in early 3D gameplay.

---

## Root Causes Identified

1. **`64 MiB` texture pool blocks & masked eviction math (`crates/victory-gpu/src/pool.rs`, `resource.rs`):**
   - `64 MiB` texture heaps pinned `~1.45–1.67 GB` of unfreeable free holes inside partially used blocks.
   - `resource::room()` and `resource::let_go_idle()` subtracted `pool::texture_room()` directly from DXGI `used`, hiding real VRAM oversubscription until Streamline ran out of memory (`error 39`) and stalled DXGI allocation.
2. **Unbounded card-buffer copies (`crates/victory-gpu/src/shadow.rs`):**
   - Without an explicit `VICTORY_CARD_BUFFERS_MB` limit, `card_limits()` reserved up to `18%` of startup budget (`1,282 MB`), crowding out render targets and DLSS.
3. **14 FPS / `Present` pacing lock & overexposed indoor speculars (`apps/victory/src/play.rs`):**
   - `VICTORY_MENU_FRAMEGEN=4` on a 60 Hz display forces a `60 / 4 = 15 Hz` (`14.0 FPS`) cadence while `sl.dlssg.dll` blocked `Present` for `63.6–64.9 ms` (`0` frames generated).
   - `VICTORY_FRAME_INTERVAL_MS` / `VICTORY_TITLE_FPS` were unset, leaving the title's internal 30 FPS limiter active.
   - `VICTORY_AMBIENT_SPECULAR=1` injected 100% reflected radiance estimate on `CS_RayMiss`, blowing out specular highlights once DLSS auto-exposure stalled.

---

## Optimizations Implemented in Current Build

- **16 MiB texture blocks (`pool.rs`):** Automatic `16 MiB` block sizing (`TEXTURE_BLOCK_SMALL`) on `<= 8.5 GiB` DXGI budgets (`VICTORY_TEXTURE_BLOCK_MB=16`) with tight idle empty-block limits (`SPARE_CONSTRAINED = 6`, dropping to `SPARE = 2` at `>= 80%`).
- **Hard 94% DXGI admission ceiling & honest eviction (`resource.rs`, `host.rs`):** Stops admitting new host textures once real DXGI usage hits `94%`, and prevents fragmented pool holes from masking real DXGI pressure when `VICTORY_TEXTURE_KEEP_PERCENT` is active or `used >= 85%`.
- **8 GB RTX profile (`play.rs` → `HardwareProfile::is_eight_gb_vram()`):**
  - `VICTORY_CARD_BUFFERS_MB=512` & `VICTORY_MEMORY_CARD_MB=512` (saves ~560–590 MB VRAM)
  - `VICTORY_TEXTURE_KEEP_PERCENT=74`, `VICTORY_TEXTURE_ROOM_PERCENT=84` (`76` when FrameGen is enabled)
  - `VICTORY_PIPELINE_WAIT_MS=16`, `VICTORY_AMBIENT_SPECULAR=0.6,0.2`
  - Uses `VICTORY_STREAMLINE_PRESENT=1` (direct `sl.common` monitoring without `sl.dlssg` SwapChain overhead by default; caps opt-in FrameGen at `2X` on 8 GB GPUs)
  - Unlocks the game's 30 FPS limiter via `VICTORY_FRAME_INTERVAL_MS=0` + `VICTORY_TITLE_FPS=60`
  - One-time `victory-settings.txt` migration (`eight-gb-v2.migrated`) to upgrade legacy `performance` / `FRAMEGEN=4` configs to `quality` / `FRAMEGEN=0` while preserving subsequent F1 menu edits.
- **Static CRT release build:** Compiled with `RUSTFLAGS="-C target-feature=+crt-static"` (`260` imports across `20` standard Windows system DLLs — no external VC++ runtime DLLs required).

---

## Next Steps (Ongoing Work)

- Collect live gameplay logs and F3 frametime/VRAM readouts from the patched build on the **RTX 5060 Ti 8 GB + 32 GB RAM** rig.
- Profile CPU preparation (`preparing` ms) vs GPU pass costs under clean VRAM headroom to push beyond 20–30+ FPS smoothly without texture pop-in or stutters.
