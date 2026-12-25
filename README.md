<div align="center">

![cekcokGG Banner](assets/banner.png)

# cekcokGG `v0.7.6`

<p>
  <a href="README.md"><img src="https://img.shields.io/badge/EN-6366f1?style=for-the-badge" alt="EN" /></a>
  <a href="README.id.md"><img src="https://img.shields.io/badge/ID-334155?style=for-the-badge" alt="ID" /></a>
</p>

**Windows x64 Xbox Series compatibility layer** (forked from **VODKA** / `larp`) focused on smooth frame rates, lower RAM/VRAM usage, NVIDIA RTX, AMD Radeon, Intel Arc UMA handhelds, experimental Linux (Proton/Wine), and built-in **Bahasa Indonesia (`id-ID`)** localization.

[![Version](https://img.shields.io/badge/version-v0.7.6-6366f1?style=flat-square)](CHANGELOG.md)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64%20%7C%20Linux%20(Proton%2FWine)-0ea5e9?style=flat-square)](#requirements)
[![GPU](https://img.shields.io/badge/GPU-NVIDIA%20%7C%20AMD%20Radeon%20%7C%20Intel%20Arc-10b981?style=flat-square)](#requirements)
[![Localization](https://img.shields.io/badge/id--ID-650%2C331%20entries-f59e0b?style=flat-square)](CHANGELOG.md)
[![License](https://img.shields.io/badge/license-see%20LICENSE-64748b?style=flat-square)](LICENSE)

---

### Navigation

[**Quick Start**](#quick-start-for-players) &nbsp;·&nbsp;
[**Profiles**](#console-profiles) &nbsp;·&nbsp;
[**Requirements**](#requirements) &nbsp;·&nbsp;
[**Setup Guide**](#detailed-setup-guide) &nbsp;·&nbsp;
[**Controls (F9/F10)**](#controls--overlays-f9--f10) &nbsp;·&nbsp;
[**Troubleshooting**](#troubleshooting--faq) &nbsp;·&nbsp;
[**Build from Source**](#build-from-source-developers) &nbsp;·&nbsp;
[**Changelog**](CHANGELOG.md)

</div>

---

> [!IMPORTANT]
> **No game files are included.** This repository and its release archives do not contain game binaries, assets, saves, caches, or proprietary SDK DLLs. You must provide your own legal copy of the Xbox Series title (`game_scarlett_master.exe`).

> [!WARNING]
> **Experimental project.** `cekcokGG` is an actively developed fork of **VODKA** (`larp`). Keep backups of your saves and extract `cekcokGG` into its **own subfolder** (for example `<game_folder>\cekcokGG\`) rather than mixing its files directly into the root folder containing `game_scarlett_master.exe`.

---

## Quick Start (For Players)

1. **Download & extract** `cekcokgg-win64.zip` into a **subfolder inside your game folder** (for example `C:\Games\Grand Theft Auto VI\cekcokGG\`).
   - Placing it in a subfolder inside the game directory lets `cekcokgg-launcher.exe` auto-detect `game_scarlett_master.exe` automatically.
   - Do **not** mix the extracted files directly into the same root folder as `game_scarlett_master.exe`.
   - Keep `cekcokgg.exe`, `cekcokgg-launcher.exe`, `shader-replace\`, and `scripts\` together.
2. **Open `cekcokgg-launcher.exe`.**
   - Select your game folder containing `game_scarlett_master.exe`.
   - Open **Setup** (**PC Setup**) to install required runtimes (D3D12 Agility SDK, SDL3, and DLSS / FSR / XeSS) and fix any driver/pagefile warnings.
3. **Pick your Profile & Language, then click Play.**
   - **Profile:** `Xbox S` *(default, balanced)*, `Low` *(best FPS for lower-end GPUs)*, or `Xbox X` *(highest quality)*.
   - **Language:** `English` or `Bahasa Indonesia (Mod)` *(built right into `cekcokgg.exe` — works offline, no extra JSON files needed)*.
   - *(Recommended before first launch)* Click **Prepare Shaders** to reduce in-game stutter.

[↑ Top](#cekcokgg-v076)

---

## What's New in v0.7.6

- **Smooth Memory & CPU Baseline:** Built on the stabilized `perf/memory-optimization` baseline — tightens default RAM/VRAM caches (including 12 GB GPUs), lazy-loads upscaler DLLs, trims thin workers, and defaults drawn-PSO preload.
- **25 Audited v0.9.0-rc.1 Engine Ports (cekcokGG UI intact):** Adaptive smooth frame pacing (`#2566`), DLSS-G resource release (`#4814`), opt-in zlib reclaim (`#4699`), pressure backoff decay (`#3040`), driver cache warm RAM gate (`#4708`), AVX2 shadow-memory scans, per-thread watch slots (`#3431`), background Ray Reconstruction conversion prep (`#4471`), non-cascading tiled HDR alias detachment (`#4803`), sparse/rectangle bounds fixes (`#4760`, `#4762`), bounded DirectStorage retries (`#4657`), opt-in secondary sampler mip bias (`#3853`), PlayStation Native input fix (`#4726`), and audio/mount/BOM/barrier fixes.
- **Major Workspace Refactor & Optimizations:** Extracted **143 inline `#[cfg(test)]` modules (~58,940 lines)** across 73 large files, split `host/twin_sync.rs`, unified `opt_flag`/`flag_opted_in` in `perf_flags.rs`, and eliminated redundant clones, double map lookups, and per-frame allocations (`std::mem::take`, `Vec::append`, `Entry` API, `fill(0)`). Verified with **2,684 passing unit tests** (`0 failed`).

<details>
<summary>Previous Highlights (v0.7.4 / v0.7.2)</summary>

- **v0.7.4:** RT local shadows (`rt_shadow_denoise.rs`, `rt_shadow_unpack.rs`), `temporal_resolve` Low GI / underwater glass / phone exposure / HDR calibration fixes, 4K sun shadow atlas, tree LOD, PS5/PS5 Pro presets, vehicle pool lock fix, and dynamic overlay version badge.
- **VODKA v0.7.7+ Engine Ports (zero cache rebuild, cekcokGG UI/id-ID intact):** Ported VRAM wave-1 fixes (`release_back`/owned borrows, ordered drain, DXCache warm-map, `0xC0000374` crash capture), 4 MiB producer-segregated copy slabs with GPU zero-fill, 16 MiB Geometry tile heaps + 32 MiB small card heaps + elastic pager shrink (#3521), copy-slab auto-gate removal, and compact title BLAS spills for 8 GB VRAM cards.
- **CPU/GPU Wave 2-3 Performance:** Batched texture descriptor remakes, L1 `StagedMemo`, raw SRV fast paths, bundle record caches, adaptive sendprep splitting, lock-free `mips::sent`, async-compute overlap restore, single-flush `CopyBatch`/`CardClock`, ordered barrier coalescing, AVX2+FMA DSP convolver/FFT, 64-bit XMA bit reservoir, and persisted plain-ZLIB DirectStorage store (8 GiB cap).
- **Shader Policy, Capture & Stability:** `vendor::HostPolicy` GPU quirk centralization, `TranslatorPolicy` + per-profile output-digest keying (5 profiles), Wave32 lane mask / native AMD glass rule, stale RT retirement, nonblocking device-removal diagnostics, native 1440p crash fix, NR/VRAM guardrails, nested shader-prep skip, and PSO crash journal.
- **HDR Picture & Controller Stick Controls:** Added live HDR peak brightness, black level, brightness, and HUD paper-white controls (Graphics tab + F10) with startup HDR refresh, plus per-stick sensitivity and linear/quadratic response curves (Keybinds tab + F10 Controls).
- **Auto Perf Alerts (F11), Live Limiter & F10 HDR & FX Split:** Ported Auto Perf Alerts (`auto`/`always`/`off`, dismiss with `F11`) and live `Limiter` diagnosis in F9 & F10; split F10 into `PICTURE` and `HDR & FX` tabs; defaulted Series S Auto upscaler mode to Quality (`2/3` scale).
- **Launcher VRAM Fit Bar & Named Profiles:** Added GPU architecture detection, live **Approx. VRAM fit** meter with **Trim to fit / Undo**, named & shareable JSON settings profiles (create/rename/delete/import/export), SMT/hybrid audio placement (`#416`), live HAGS check, GPU driver UMD telemetry logging, and updater GET retry.

</details>

<details>
<summary>Previous Highlights (v0.7.1)</summary>

- **VODKA v0.7.6 Core Engine, Streaming & Stability Ports:** driving texture streaming fix (#1896), PIX-driven CPU prep & frame-pacing overhaul, promoted-stage cache hardening, DXCache warm-map, SMT/hybrid audio hardening, subrender and ultrawide fixes.

</details>

<details>
<summary>Previous Highlights (v0.7.0)</summary>

- **VODKA v0.7.5 Rebase & Full Engine/Launcher Parity:** Rebased on VODKA v0.7.5 (`926b76c`) — keeping 100% cache compatibility (`v072_cache_compat`), Reflex 2 Frame Warp (`dlss-latewarp`) 1-click installer, DLSS 5 Neural Rendering, interactive F10 FOV slider, F9 `panel_scale`, Mods manager, redacted Diagnostics export, Window State persistence, Quick Play (`--play`), and Update Rollback History alongside cekcokGG's TrueType overlay, custom launcher UI, and embedded `id-ID` (`650,331` entries) localization.
- **Faster Pipeline Compilation & Smart Hot-Set:** Ported 16-shard append-only pipeline blob packfiles (`pack-00.bin`..`pack-0f.bin`, >25% dead-byte auto-compaction), 2-phase parallel unique shader pre-translation, LPT compute scheduling, `GfxLane` representative-first/O(1) conflict rotation, `RwLock` warm manifest, and `LARP_HOT_PIPELINES` Smart Hot-Set (with automatic `hot-pipelines.txt` migration).
- **Phase 1–2 GPU, CPU, Memory & DLSS/VRS Overhaul:** Ported zero-alloc `SmallVec` hot paths, targeted per-resource buffer UAV barriers, NVIDIA DRS ReBAR (`LARP_NV_REBAR`), `VODKA_BATCH_DETILE` default ON, async-compute prelude fence split, FXC `-O3` for internal RT passes, `texevents::SHAPES` cap, 4 ms native Windows guard hot grace, fast 256-bit readback hashing, Streamline `eValidUntilPresent` (skipping redundant full-res VRAM copies), DLSS-RR `R11G11B10_FLOAT` guide optimization, opt-in `LARP_VRS=adaptive` CAS-VRS Tier 2 (defaulting to crisp native `Mode::On`), and opt-in `LARP_SWEET_SPOT=1` / `LARP_MAX_FPS=1`.
- **Launcher & Deploy Fixes:** Wired `launchOnly` `resolution` properly via `data-option="resolution"` in both Play & Settings tabs, aligned `frame_rate` choices (`Auto, 20–60`), added legacy `perfOverlay` string-to-bool migration, synced local `SHADER_PACK_SHA256`, and filtered `RETIRED` shaders in `scripts/deploy.ps1`.

</details>

<details>
<summary>Previous Highlights (v0.6.9)</summary>

- **Faster Pipeline Compilation & Sharded Packfiles:** Added 16 sharded append-only pipeline blob packfiles (`pack-00.bin`..`pack-0f.bin`), 2-phase parallel unique shader pre-translation across all CPU cores, Longest-Processing-Time (LPT) compute scheduling, and lock-free/`RwLock` warm-manifest fast paths.
- **Full-Stack CPU, GPU & RAM/VRAM Optimizations:** Eliminated dead graphics root-arg shadow copies, sharded `SETTERS` 64-way with SSE2 SwissTable probing, added idle upload/DirectStorage/scratch trimming, parked idle XMA/rumble threads, paged-batched PE IAT `VirtualProtect`, paused hidden WebView2 UI/IPC overhead while gaming, and optimized DXIL `RayQuery` & `trace_shadow_rays.hlsli`.

</details>

<details>
<summary>Previous Highlights (v0.6.8)</summary>

- **Launcher Single-Instance Guard & Clean Exit Restore:** Added a Windows single-instance mutex to `cekcokgg-launcher.exe` (preventing duplicate launcher windows on game exit) and automatically restored the pre-Play Home view & controls when the game exits cleanly.
- **Core GPU, HLE & Localization Refinements:** Additional polish across D3D12 barriers, `cardmem`, `descriptor/host`, `draw`, `drs`, `mip_bias`, `residency`, `sharpen`, HLE settings, hooks, and localization.

</details>

<details>
<summary>Previous Highlights (v0.6.7)</summary>

- **Motion Blur Default Off:** `motion_blur` defaults to `off` across all console profiles (`Low`, `Xbox S`, and `Xbox X`) for cleaner visuals and better FPS during camera movement.
- **Core GPU, DXIL & Engine Audit Passes:** Added `async_residency`, `detile_gpu`, `perf_flags`, and `refill` subsystems, refined D3D12 barriers/queues/cardmem/rt/shader-cache, updated DXIL optimizer passes and replacement shaders, and polished HLE, ultrawide, and launcher process handling.
- **5th Localization Hook & Docs Polish:** Added `LookupTextToAtString` hook, prevented `SAPA`/`EJEK` revert, added Indonesian [`README.id.md`](README.id.md), updated subfolder install guidance, and documented GitHub Actions CI/release workflows.

</details>

<details>
<summary>Previous Highlights (v0.6.5)</summary>

- **Built-In Offline Indonesian (`id-ID`) Localization (`650,331` entries):** Built directly into `cekcokgg.exe` with 5 runtime hooks covering UI, Scaleform, Help Tips, 3D world prompts, dialogue, and cutscene subtitles.
- **Performance & Compatibility:** Fixed Launcher **Async Compute Queue** toggle (`LARP_ASYNC_COMPUTE=0|1`), `--console handheld` / `--console pascal-4gb` startup ordering, Enhanced Barrier compute sanitization, `submitahead` race, and enabled native RAGE VRS on Intel Arc.
- **v0.6.3–v0.6.4:** Disabled `LARP_RT_BEHIND_CULL` by default (fixing interior GI/shadow blotch flickering), precompiled Phone/Gallery/Snapmatic shaders at startup, and added gamepad F9/F10 chords.

</details>

<details>
<summary>Earlier Highlights (v0.6.0–v0.6.2)</summary>

- **AMD Radeon & Experimental Linux Support (Ported from VODKA v0.7.0–v0.7.1):** AMD Radeon shader/pipeline policies (`LARP_PLAIN_INTS`, `LARP_COHERENT_VIEWS`, `LARP_BVH_FENCES`, `LARP_HEAP_FIRST_LANE`, `LARP_NO_LIVE_QUADS`, `LARP_KILLS_GO_ON`, `LARP_AMD_FAST_FP`, `LARP_CLASSIFIER_UINT`, `LARP_HEAP_NONUNIFORM`, RDNA 2 / RX 9000 car glass prepass skip, `amdxc64.dll` SEH compiler guard, Wave64→Wave32 fallback), Python/Tk Linux launcher, Proton/Wine wrappers in [`linux/`](linux/README.md), and `--prepare-mode` (`full` / `balanced` / `fast`).
- **Core Foundation (`v0.6.0–v0.6.1`):** 3-tier console profiles (`Low` / `Xbox S` / `Xbox X`), warm startup pipeline reduction (`106k → 8k`), redesigned Launcher Home & F9/F10 overlay, and GTA VI internals docs in [`docs/game/`](docs/game/README.md).

</details>

See [`CHANGELOG.md`](CHANGELOG.md) for the full version history. &nbsp;|&nbsp; [↑ Top](#cekcokgg-v072)

---

## Console Profiles

Choose one of 3 unified tiers in the **Launcher**, **F9/F10**, `settings.ini` (`performance_profile`), `LARP_PROFILE`, or `--console <profile>`:

| Profile | CLI Flag | Default Upscale | Best For |
| --- | --- | --- | --- |
| **Low** | `--console low` | Performance (50%) | Entry-level / 6 GB GPUs & max FPS (`85%` draw scale, `50%` crowd/traffic, `low` BVH/RT shadows/volumetrics/water/hair/tessellation, `0.65×` imposters) |
| **Xbox S** *(Default)* | `--console xbox-s` | Balanced (58%) | Everyday PCs — 100% original Xbox Series S visuals with PC engine/VRAM/RT optimizations |
| **Xbox X** | `--console xbox-x` | Quality (67%) | High-end GPUs (12 GB+ VRAM) — 100% original Xbox Series X visuals with PC engine/VRAM/RT optimizations |

Dedicated CLI modes **`--console handheld`** (Intel Arc / UMA handhelds) and **`--console pascal-4gb`** (4 GB / legacy non-DXR fallback) are also supported. Any explicit setting you change in **F10** or `settings.ini` always overrides profile defaults.

> [!NOTE]
> Known visual/FPS traps (`LARP_RAM_TRIM`, `LARP_RTGI_ONLY`, Foveated `VRS+` on desktop, etc.) are documented in [`docs/THINGS_THAT_DONT_WORK.md`](docs/THINGS_THAT_DONT_WORK.md).

[↑ Top](#cekcokgg-v072)

---

## Requirements

- **OS:** Windows 10 or 11 (64-bit) *(or experimental x86-64 Linux via Proton / Wine + vkd3d-proton — see [`linux/README.md`](linux/README.md))*.
- **CPU:** x86-64-v3 (AVX2 support — most Intel Haswell / AMD Ryzen or newer CPUs).
- **GPU:** Direct3D 12 with Shader Model 6.6 & Resource Binding Tier 3:
  - **NVIDIA GeForce RTX 20 / 30 / 40 / 50** — DLSS SR/RR/FG, Reflex, hardware RTGI.
  - **AMD Radeon RX 6000 / 7000 / 9000 & Ryzen Z1/Z2 APUs** — AMD FSR 3.1/4, FSR Frame Gen, Radeon shader/compiler guards.
  - **Intel Arc / Core Ultra UMA Handhelds** — Intel XeSS + native RAGE VRS.
  - **4 GB / Legacy GPUs** — automatic low-VRAM / non-DXR fallback (`--console pascal-4gb`).
- **Runtimes:** Direct3D 12 Agility SDK `1.620.2`, SDL3, and your GPU's upscaler DLLs — downloaded automatically before launch by `cekcokgg-launcher.exe`, `cekcokgg.exe`, or `scripts\get-runtimes.ps1`.
- **Memory:** 16 GB RAM recommended (Windows pagefile enabled — the Launcher's **Setup** tab checks this for you).

[↑ Top](#cekcokgg-v072)

---

## Detailed Setup Guide

### Option A — GUI Launcher (`cekcokgg-launcher.exe`, Recommended)

1. *(Optional)* Verify your download hash in PowerShell:
   ```powershell
   Get-FileHash -Algorithm SHA256 .\cekcokgg-win64.zip
   ```
   Compare the output with `SHA256SUMS.txt`.
2. Extract `cekcokgg-win64.zip` into its own subfolder inside your game directory (e.g. `C:\Games\Grand Theft Auto VI\cekcokGG\`) so the launcher auto-detects `game_scarlett_master.exe` without mixing files into the root game folder.
3. Run **`cekcokgg-launcher.exe`**.
4. Point it to your game folder containing **`game_scarlett_master.exe`** (e.g. `C:\Games\Grand Theft Auto VI\game`).
5. Open the **Setup** tab (**PC Setup**) and apply any suggested fixes (Windows pagefile, driver version, runtime DLLs).
6. Choose your **Profile** (`Low`, `Xbox S`, or `Xbox X`) and **Game Language** (`English` or `Bahasa Indonesia (Mod)`).
7. Click **Prepare Shaders** before your first session to cut down first-run stutter.
8. Click **Play**.

### Option B — Command Line (`cekcokgg.exe`)

```powershell
# 1. (Optional) Download runtime DLLs manually (auto-runs before launch otherwise)
.\scripts\get-runtimes.ps1 -Components D3D12,DLSS,Streamline,MFG,XeSS,FSR,SDL3

# 2. (Optional) Pre-compile shaders offline
.\cekcokgg.exe prepare-shaders "C:\Games\Grand Theft Auto VI\game" --pipelines

# 3. Launch the game
.\cekcokgg.exe run "C:\Games\Grand Theft Auto VI\game\game_scarlett_master.exe" --execute --console xbox-s
```

- **Profiles:** `--console low`, `--console xbox-s` *(default)*, `--console xbox-x`, `--console handheld`, `--console pascal-4gb`.
- **Bahasa Indonesia from CLI:** set `$env:LARP_GAME_LANGUAGE = "id-ID"` before running `cekcokgg.exe`.
- **Check active folders:** `.\cekcokgg.exe config`.

### Option C — Linux (Experimental)

Linux x86-64 runs experimentally via **Proton (umu-launcher)** or **Wine + vkd3d-proton** with a Python/Tk desktop launcher (`linux/launcher.py`) and CLI scripts (`linux/setup.sh`, `linux/run.sh`). See [`linux/README.md`](linux/README.md).

### In-Game Setup, Saves & Mods

- **Recommended In-Game Controls:** Set **Pause → Settings → Controls** to **`Classic`** so `Shift` = Sprint, `Ctrl` = Crouch, `Space` = Jump/Handbrake, `R` = Reload, `Q` = Cover, and PC button prompts match immediately.
- **Saves & Settings:** `%LOCALAPPDATA%\cekcokgg\data`
- **Shader & Pipeline Cache:** `%LOCALAPPDATA%\cekcokgg\cache` *(safe to delete if troubleshooting)*
- **Import LarpCity Saves:** Available in the Launcher **Setup** tab.
- **Mods:** Put trusted `.dll` / `.asi` mods inside a `mods\` folder next to `cekcokgg.exe` (or set `LARP_MODS_DIR`; disable all with `LARP_NO_MODS=1`).

[↑ Top](#cekcokgg-v072)

---

## Controls & Overlays (F9 / F10)

Native 1:1 raw mouse aiming, context-aware driving/boat/aircraft controls, native RAGE actions (`H` headlights, `G` quick throw/detonate, `X` swap shoulder, `Ctrl` dive, `RMB` drive-by aim without braking, scroll-wheel weapon switch), and auto-switching PC / PlayStation / Xbox prompts.

| Key | Action |
| --- | --- |
| **`F9`** | Cycle performance HUD: **Off → Simple** (FPS, FG, frametime, 1% low) **→ Full** (graph, GPU/CPU, RAM/VRAM, pipelines) **→ Off** |
| **`F10`** | Open in-game **cekcokGG** settings & live **Controls** editor (resolution, profiles, upscaler, HDR, post-FX, keybinds) |
| **`F5`** | Force On-Foot control context toggle |
| **`F6`** | Lock / unlock cursor |
| **`F7`** | Toggle First-Person View |
| **`F8`** | Cycle vehicle camera auto-center (`auto` / `off` / `on`) |
| **`[` / `]`** | Adjust `AimSensitivity` live |
| **`Alt+Enter`** | Toggle Borderless Fullscreen / Windowed |

[↑ Top](#cekcokgg-v072)

---

## Troubleshooting & FAQ

<details>
<summary>Windows SmartScreen / antivirus warns about <code>cekcokgg.exe</code> or <code>cekcokgg-launcher.exe</code></summary>

Community release binaries are unsigned, so Windows SmartScreen may show *"Windows protected your PC"*. Verify the SHA-256 hash against `SHA256SUMS.txt`, then click **More info → Run anyway** (or add an exclusion for your `cekcokGG` folder).

</details>

<details>
<summary>Launcher opens blank or fails to start (missing WebView2)</summary>

`cekcokgg-launcher.exe` uses **Microsoft Edge WebView2 Runtime**. Install it from Microsoft's official WebView2 page, or run `cekcokgg.exe` directly via CLI.

</details>

<details>
<summary>Game crashes while loading shaders or runs out of memory</summary>

1. Open the Launcher **Setup** tab and increase your **Windows pagefile** (system-managed or ≥ 16–32 GB on an SSD).
2. Switch to the **`Low`** profile or close heavy background apps (browsers, overlays).
3. Run **Prepare Shaders** once before launching.

</details>

<details>
<summary>AMD driver reset / TDR or Intel Arc shader compile hang</summary>

- **AMD Radeon:** Toggle **Async Compute Queue** off in the Launcher (`LARP_ASYNC_COMPUTE=0`) if a driver update hits instability, and ensure you are on a recent Adrenalin driver.
- **Intel Arc:** `cekcokGG` automatically enables a 15-second per-pipeline wait cap (`LARP_PIPELINE_WAIT_TIMEOUT_SECS=15`) to avoid `igc-default64.dll` compile deadlocks.

</details>

<details>
<summary>Do I need extra <code>lang\id-ID\*.json</code> files for Bahasa Indonesia?</summary>

No. Starting from `v0.6.4`, the complete 650,331-entry Bahasa Indonesia (`id-ID`) translation is already built directly into `cekcokgg.exe` and works 100% offline.

</details>

<details>
<summary>Where are my logs when reporting a bug?</summary>

Check `%LOCALAPPDATA%\cekcokgg\data\<TITLE_ID>\crashes.log` and the **Console** drawer inside the Launcher Home screen.

</details>

[↑ Top](#cekcokgg-v072)

---

## Build from Source (Developers)

<details>
<summary>Prerequisites, release packaging & local deploy</summary>

### Prerequisites

- **Rust** via `rustup` (toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml))
- **Visual Studio Build Tools** with the **Desktop development with C++** (x64) workload and **Windows SDK**
- **DirectX Shader Compiler (`dxc.exe`, x64)** — auto-detected from `$env:DXC`, Windows Kits, `C:\VulkanSDK`, or `PATH`
- **Node.js** and **pnpm** (or `corepack`) for `cekcokgg-launcher.exe`

### One-Command Release Build & Package

```powershell
.\scripts\build-release.ps1
```

Creates:
- `dist\cekcokgg-win64\` (ready-to-run portable folder)
- `dist\cekcokgg-win64.zip` (portable release archive)
- `dist\SHA256SUMS.txt` (SHA-256 checksum)

Useful flags:
- `-AllowDirty` — build a local test archive with uncommitted changes.
- `-NativeCpu` — compile with `-C target-cpu=native` for maximum speed on your own CPU *(non-portable)*.
- `-Lto thin -CodegenUnits 16` — much faster local test compiles than default Fat LTO.
- `-PgoGenerate` / `-PgoUse <path>` — two-stage Profile-Guided Optimization build.
- `-TargetDir <path>` — place Cargo build artifacts on another drive/folder.
- `-SkipBuild` — re-package already built binaries from the same commit.

### Local Deploy Scripts

```powershell
# Deploy to Americas Launcher runner slot
.\scripts\deploy-americas.ps1 -Build

# Deploy both CLI + Launcher to local portable/shortcut targets
.\scripts\deploy.ps1 -Launcher
# or specify a custom portable folder:
.\scripts\deploy.ps1 -Launcher -PortableDir "C:\Games\cekcokGG"
```

For cross-building the Windows CLI on Linux, see [`linux/README.md`](linux/README.md) (`bash linux/build.sh`).

### GitHub Actions (CI & Automated Releases)

- **Windows Release (`.github/workflows/release.yml`):** Runs on `windows-2025` (auto-triggers on `v*` tag push or manually via **Actions → Release → Run workflow** with an optional `tag` input). Compiles `cekcokgg.exe` + `cekcokgg-launcher.exe`, packages `cekcokgg-win64.zip` + `SHA256SUMS.txt`, and publishes the GitHub Release.
- **Linux Checks (`.github/workflows/linux.yml`):** Runs on `ubuntu-24.04` on pull requests touching `linux/` or core build files (and via `workflow_dispatch`), running `shellcheck`, `linux/tests/launcher.sh`, and Python/Tk packaging tests.

</details>

[↑ Top](#cekcokgg-v072)

---

## Advanced Environment Controls

<details>
<summary>Expand environment variable reference (profiles, RT/VRS, VRAM, AMD Radeon, overlay)</summary>

| Variable | Values | Purpose |
| --- | --- | --- |
| `LARP_PROFILE` | `low` / `xbox-s` / `xbox-x` | Select console profile without editing `settings.ini` |
| `LARP_GAME_LANGUAGE` | `en-US` / `id-ID` | Enable built-in Bahasa Indonesia localization from CLI |
| `LARP_ASYNC_COMPUTE` | `1` / `0` | Force dual-queue async compute ON or OFF |
| `LARP_DRS` | unset / `<fps>` / `off` | Closed-loop HyperDRS (opt-in on desktop) |
| `LARP_VRS` | `auto` / `foveated-aggressive` / `foveated` / `on` / `off` | Auto: native content-aware RAGE VRS (including Intel Arc) |
| `LARP_RT_LITE` / `LARP_CHRONO_RT` | `1` / `0` | Opt-in Hybrid RT Lite & ChronoRT |
| `LARP_NO_RT_LIGHTWEIGHT` | `1` / `0` | Zero-RT Lightweight mode (24 zero-ray shaders + BVH skip) |
| `LARP_INTERLEAVED_PHASES` | `off` / `smart` / `safe` / `all` / `super-low` | Off-screen RenderPhase cadence |
| `LARP_IMPOSTER_SCALE` | `0.35`–`2.0` | Tree imposter switch distance scale |
| `LARP_BVH_MICRO_FILTER` | `0`–`256` | Min triangles for non-opaque RT BVH geometry |
| `LARP_2M_VIEWS` | `1` / `0` | Opt-in 2M descriptor heap (default capped to 1M for shader compatibility) |
| `LARP_ENABLE_NATIVE_GFX` | `1` / `0` | Native DXIL graphics shader replacements |
| `LARP_HOT_PIPELINES` | `1` / `0` | Smart Hot-Set startup precompile (default `1` on `Low`) |
| `LARP_AUDIO_LITE` | `1` / `0` | Acoustic convolution DSP bypass & audio worker caps |
| `LARP_RESIDENCY_PRIORITY` | `1` / `0` | DX12 `SetResidencyPriority` & D3D12MA pool residency diet |
| `LARP_RAM_TRIM` | `1` / `0` | Background process working-set & DirectStorage scratch trim |
| `LARP_ROOT_ARG_SKIP` | `1` / `0` | Redundant `SetGraphicsRoot*` elimination (opt-in; default OFF) |
| `LARP_PIPELINE_WAIT_TIMEOUT_SECS` | `15` (Intel) / `0` (off) | Per-pipeline wait cap against Intel compile deadlocks |
| `LARP_WAIT_PIPELINES` | `1` / `0` | Force wait vs non-blocking pipeline fallback |
| `LARP_KILLS_GO_ON` / `LARP_AMD_FAST_FP` / `LARP_AMD_GLASS_PREPASS` | `all`/`rdna-exclusions`/`0` · `0`/`1` | AMD Radeon shader kill policy, fast-FP, and glass prepass override |
| `LARP_COMPILER_GUARD` / `LARP_COPY_SLAB` | `1` / `0` | AMD `amdxc64.dll` SEH compiler guard / owned-copy slab placement |
| `LARP_NO_AUTO_RUNTIMES` | `1` / `0` | Disable automatic runtime DLL download before launch |
| `LARP_NO_MODS` / `LARP_MODS_DIR` | `1` / `<path>` | Disable or relocate `.dll` / `.asi` mods folder |
| `LARP_PERF_OVERLAY` | `0` / `mini` / `1` | Initial F9 overlay state |
| `LARP_OVERLAY_THEME` | `cekcok` / `vice` / `ember` / `obsidian` / `paper` / `zinc` / `chalk` / `ink` | Override F9/F10 overlay palette |

</details>

[↑ Top](#cekcokgg-v072)

---

## Workspace Architecture

<details>
<summary>Expand workspace crates & architecture diagram</summary>

```mermaid
flowchart LR
    L["launcher (Tauri)"] -->|"--console tier"| A["apps/larp (cekcokgg.exe)"]
    A -->|"profile flags"| C["larp-gpu console"]
    A --> H["hooks: RenderPhase, Tunables, Imposter, BVH, Localize"]
    A --> S["larp-hle settings: 3-tier defaults"]
    S --> G["RAGE 9 settings block"]
    C --> V["VRS / HyperDRS / RT TLAS / native DXIL"]
```

- `apps/larp/` — CLI/runtime entrypoint (`cekcokgg.exe`): profile resolution, retail hooks, weather/time-of-day, runtime auto-downloader.
- `crates/larp-gpu/` — D3D12 translation layer: pipelines & cache, VRS, HyperDRS, RT/TLAS, DXGI VRAM budgeting, vendor-aware queues, DLSS/FSR/XeSS, AMD SEH compiler guard, shader replacement, F9/F10 overlay.
- `crates/larp-hle/` — Xbox Series HLE: kernel, DirectStorage, audio, GameInput, 3-tier settings engine & F10 menu.
- `crates/larp-game/` — Title-specific tables: hook offsets, built-in `id-ID` localization (`localize.rs`), settings catalog.
- `crates/larp-shader/` — Xbox shader translation to DXIL, AMD Radeon workarounds, & bitcode optimizer.
- `crates/larp-core/` — Shared config, logging, policies.
- `launcher/` — Tauri 2 + TypeScript + Vite GUI launcher (`cekcokgg-launcher.exe`).
- `linux/` — Experimental Linux Python/Tk launcher & Proton/Wine wrappers.
- `shaders/replace/` — Replacement HLSL shaders compiled into `shader-replace\*.dxil`.
- `docs/` — Guides & audits: [`THINGS_THAT_DONT_WORK.md`](docs/THINGS_THAT_DONT_WORK.md), [`SERIES_S_CALLERS_AUDIT.md`](docs/SERIES_S_CALLERS_AUDIT.md), [`PC_OPTIMIZED_ROADMAP.md`](docs/PC_OPTIMIZED_ROADMAP.md), [`docs/game/`](docs/game/README.md).
- `scripts/` — Release packaging (`build-release.ps1`), local deploy (`deploy.ps1`, `deploy-americas.ps1`), runtime fetcher (`get-runtimes.ps1`).

</details>

[↑ Top](#cekcokgg-v072)

---

## License & Upstream Credits

- Forked from **VODKA** (by **skuza**) and upstream **`larp`**.
- Licensed under the terms in [`LICENSE`](LICENSE).
