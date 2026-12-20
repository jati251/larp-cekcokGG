//! The performance panel, in the output's top left corner
//! ([`super::show_in_corner`]): the title's frame rate and frame time over
//! the last second (with the rate frame generation presents at, while it
//! runs, in brackets after the title's) and a graph of the last frames'
//! times, the same pair
//! for the slowest hundredth and thousandth of the last minute's frames and
//! for its longest frame, how busy the card is and what a frame copies, how
//! busy the processors are (this process and the whole PC), the
//! process's and the card's memory (the card's as use / the limit of the
//! kept textures / budget), what of the card's memory each of the layer's
//! pools holds (`crate::hostmem`), and the host pipelines made and being
//! made. Toggled with F9 (`larp_hle`'s
//! gameinput), shown from the start with `LARP_PERF_OVERLAY=1`. The
//! settings menu, in the middle, shows beside it.
//!
//! Hidden, a present reads one atomic here. Shown, each of the title's
//! frames at the host's present notes its time ([`frame`]), and four times a
//! second a worker makes and draws the panel from the recorded times, the
//! frame line's figures ([`second`]), and the system's memory queries.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static APP_VERSION: OnceLock<String> = OnceLock::new();

/// Sets the version shown in the overlay title badge (e.g. from `apps/larp`'s
/// `env!("CARGO_PKG_VERSION")`).
pub fn set_version(version: &str) {
    let trimmed = version.trim().trim_start_matches('v');
    if !trimmed.is_empty() {
        let _ = APP_VERSION.set(format!("[v{trimmed}]"));
    }
}

fn version_badge() -> &'static str {
    APP_VERSION
        .get()
        .map(String::as_str)
        .unwrap_or(concat!("[v", env!("CARGO_PKG_VERSION"), "]"))
}

/// The panel's size: off, simple (FPS, frame time, 1% low), or full.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Off = 0,
    Simple = 1,
    Full = 2,
}

impl Size {
    pub fn of(n: u32) -> Size {
        match n % 3 {
            1 => Size::Simple,
            2 => Size::Full,
            _ => Size::Off,
        }
    }
}

/// Presses of F9 so far (`Size::of(TOGGLES)` cycles Off -> Simple -> Full -> Off);
/// [`UNREAD`] until the environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

/// [`TOGGLES`], read from the environment the first time.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let start = match std::env::var("LARP_PERF_OVERLAY").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" => Size::Off,
        "mini" | "small" | "simple" => Size::Simple,
        _ => Size::Full,
    };
    let _ = TOGGLES.compare_exchange(UNREAD, start as u32, Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// Whether the panel shows (simple or full).
pub(super) fn panel_open() -> bool {
    Size::of(toggles()) != Size::Off
}

/// Cycles the performance overlay: Off -> Simple -> Full -> Off.
pub fn toggle() {
    toggles();
    // Under the sampler's lock, so that a panel being made as it is hidden
    // is not shown after.
    let mut held = sampler::lock();
    let next = TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    match Size::of(next) {
        Size::Off => {
            *held = None;
            sampler::clear();
            super::hide_corner();
        }
        Size::Simple | Size::Full => {
            // Preserve collected frame history when switching Simple -> Full
            // and force an immediate redraw on the next frame.
            if let Some(s) = held.as_mut() {
                s.switch_session(next);
            }
        }
    }
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// Frames shown by a present beyond the one it was given: those Streamline's
/// frame generation adds to it.
pub(crate) fn presented_more(n: u64) {
    PRESENTS.fetch_add(n, Ordering::Relaxed);
}

/// The frame line's figures of its last second, as f32 bits (NaN before
/// the first): the card's busy share in percent, and the megabytes of title
/// memory a frame copied.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

/// The frame line's figures of the second just counted (`host`'s meter).
/// Starts the advisor's worker the first time.
pub(crate) fn second(busy_percent: f64, copied_mb: f64) {
    BUSY.store((busy_percent as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
    super::advisor::start();
}

/// The card's busy share of the last second, percent; `None` before the
/// first.
pub(super) fn gpu_busy() -> Option<f32> {
    Some(f32::from_bits(BUSY.load(Ordering::Relaxed))).filter(|b| !b.is_nan())
}

/// Enabled only by the standalone UI viewer so every HUD row renders with
/// realistic sample data even without a D3D12 host.
static PREVIEW_DUMMY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Returns the current performance overlay size (`Off`, `Simple`, or `Full`).
pub fn current_size() -> Size {
    Size::of(toggles())
}

/// Steps the performance sampler for the standalone UI previewer and publishes
/// its panel to the corner slot without needing a D3D12 host.
pub fn preview_tick(busy_percent: f64, copied_mb: f64) {
    PREVIEW_DUMMY.store(true, Ordering::Relaxed);
    second(busy_percent, copied_mb);
    presented();
    sampler::preview_frame();
}

/// Each thread of this process: its id and kernel + user time (100 ns units).
/// Uses `NtQuerySystemInformation(SystemProcessInformation)` directly instead
/// of `CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD)` so it avoids mapping and
/// unmapping a kernel section (`ZwUnmapViewOfSection`) and ~100 OpenThread
/// syscalls every second while the F9 overlay is open.
#[cfg(all(windows, target_arch = "x86_64"))]
fn process_thread_times() -> Vec<(u32, u64)> {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            class: u32,
            info: *mut c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004
    static BUF: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let mut buf = BUF.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if buf.len() < 256 * 1024 {
        buf.resize(256 * 1024, 0);
    }
    let mut ret_len = 0u32;
    let mut ok = false;
    for _ in 0..4 {
        // SAFETY: querying SystemProcessInformation into a reusable buffer.
        let st = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
        if st >= 0 {
            ok = true;
            break;
        }
        if st == STATUS_INFO_LENGTH_MISMATCH {
            let next_len = (ret_len as usize).max(buf.len() * 2).min(32 * 1024 * 1024);
            buf.resize(next_len, 0);
        } else {
            break;
        }
    }
    let mut out = Vec::new();
    if !ok {
        return out;
    }
    // SAFETY: plain process ID query.
    let me = unsafe { GetCurrentProcessId() } as usize;
    let mut off = 0usize;
    while off + 0x100 <= buf.len() {
        let next_off = u32::from_ne_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
        let num_threads = u32::from_ne_bytes(buf[off + 4..off + 8].try_into().unwrap()) as usize;
        // x64 SYSTEM_PROCESS_INFORMATION::UniqueProcessId is at offset 0x50
        // (0x68 is UniqueProcessKey, which is 0/kernel-only and never equals PID).
        let pid = usize::from_ne_bytes(buf[off + 0x50..off + 0x58].try_into().unwrap());
        if pid == me {
            out.reserve(num_threads);
            let threads_base = off + 0x100;
            for i in 0..num_threads {
                let t_off = threads_base + i * 0x50;
                if t_off + 0x50 > buf.len() {
                    break;
                }
                let kernel = i64::from_ne_bytes(buf[t_off..t_off + 8].try_into().unwrap()).max(0) as u64;
                let user = i64::from_ne_bytes(buf[t_off + 8..t_off + 16].try_into().unwrap()).max(0) as u64;
                let tid = usize::from_ne_bytes(buf[t_off + 0x30..t_off + 0x38].try_into().unwrap()) as u32;
                if tid != 0 {
                    out.push((tid, kernel.saturating_add(user)));
                }
            }
            break;
        }
        if next_off == 0 {
            break;
        }
        off = off.saturating_add(next_off);
    }
    out
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn process_thread_times() -> Vec<(u32, u64)> {
    Vec::new()
}

type CpuPercentages = (f32, f32, Option<f32>);

/// CPU use over the last second or more: this process's and the whole PC's,
/// in percent of all the PC's logical processors, and the busiest thread of
/// this process, in percent of one processor (near 100% that thread is what
/// holds the frame rate back). `None` until two readings a second apart.
fn cpu_percent() -> Option<CpuPercentages> {
    use std::sync::Mutex;
    use std::time::Instant;

    /// One reading: when, this process's kernel + user time, and the PC's
    /// idle and kernel + user time (all in 100 ns units).
    #[derive(Clone, Copy)]
    struct Reading {
        at: Instant,
        process: u64,
        idle: u64,
        total: u64,
    }
    /// The last reading, the figures of the last full second, and each
    /// thread's kernel + user time at the last reading.
    static LAST: Mutex<(Option<Reading>, Option<CpuPercentages>, Vec<(u32, u64)>)> = Mutex::new((None, None, Vec::new()));

    #[cfg(windows)]
    fn read() -> Option<Reading> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
        let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        let (mut idle, mut sys_kernel, mut sys_user) = (zero, zero, zero);
        // SAFETY: plain queries filling the FILETIMEs given.
        let ok = unsafe {
            GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) != 0
                && GetSystemTimes(&mut idle, &mut sys_kernel, &mut sys_user) != 0
        };
        // The PC's kernel time includes its idle time.
        ok.then(|| Reading {
            at: Instant::now(),
            process: ticks(kernel) + ticks(user),
            idle: ticks(idle),
            total: ticks(sys_kernel) + ticks(sys_user),
        })
    }
    #[cfg(not(windows))]
    fn read() -> Option<Reading> {
        None
    }

    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(before) = last.0
        && before.at.elapsed().as_secs_f32() < 1.0
    {
        return last.1;
    }
    let now = read()?;
    match last.0 {
        Some(before) if now.at.duration_since(before.at).as_secs_f32() >= 1.0 => {
            let total = now.total.saturating_sub(before.total);
            let wall = now.at.duration_since(before.at).as_secs_f64() * 1e7;
            let threads = process_thread_times();
            if total > 0 {
                let busy = total.saturating_sub(now.idle.saturating_sub(before.idle));
                let process = now.process.saturating_sub(before.process);
                let pct = |part: u64| (part as f64 * 100.0 / total as f64).clamp(0.0, 100.0) as f32;
                let busiest = threads
                    .iter()
                    .filter_map(|&(id, t)| last.2.iter().find(|p| p.0 == id).map(|p| t.saturating_sub(p.1)))
                    .max();
                let one_core = busiest.map(|t| (t as f64 * 100.0 / wall).clamp(0.0, 100.0) as f32);
                last.1 = Some((pct(process), pct(busy), one_core));
            }
            last.0 = Some(now);
            last.2 = threads;
        }
        Some(_) => {}
        None => {
            last.0 = Some(now);
            last.2 = process_thread_times();
        }
    }
    last.1
}

pub(crate) use sampler::frame;
pub(super) use sampler::{drawn, off_present};

/// Frame times (ms) for the 1% low, 0.1% low, and longest frame. Uses
/// `select_nth_unstable_by` for the mean duration of the slowest fraction.
pub(super) fn frame_lows(times: impl ExactSizeIterator<Item = f32>) -> Option<[f32; 3]> {
    let count = times.len();
    if count < 100 {
        return None;
    }
    let mut samples: Vec<_> = times.collect();
    let one = count.div_ceil(100);
    let tenth = count.div_ceil(1000);
    let descending = |a: &f32, b: &f32| b.total_cmp(a);
    samples.select_nth_unstable_by(one - 1, descending);
    let tail = &mut samples[..one];
    tail.sort_unstable_by(descending);
    Some([
        tail.iter().sum::<f32>() / one as f32,
        tail[..tenth].iter().sum::<f32>() / tenth as f32,
        tail[0],
    ])
}

#[cfg(test)]
#[test]
fn frame_lows_match_the_sorted_tail_across_cutoffs_and_ties() {
    for n in [0usize, 99, 100, 101, 200, 999, 1000, 1001, 3600] {
        let mut times: Vec<_> = (0..n).map(|i| (i * 37 % 53 + 5) as f32).collect();
        let got = frame_lows(times.iter().copied());
        if n < 100 {
            assert_eq!(got, None);
            continue;
        }
        times.sort_by(|a, b| b.total_cmp(a));
        let mean = |k: usize| times[..k].iter().sum::<f32>() / k as f32;
        assert_eq!(got, Some([mean(n.div_ceil(100)), mean(n.div_ceil(1000)), times[0]]));
    }
}

mod sampler {
    use std::collections::VecDeque;
    use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    use super::super::{Band, CornerOutput, Panel, Place as OverlayPlace, Prepared, Row, Span, Tone, mark_shown, prepare_corner};
    use crate::hostmem::{Place, Pool};
    use super::{BUSY, COPIED, Ordering, PRESENTS, Size, TOGGLES, toggles};

    /// The panel's width in characters. The graph has a bar for each three
    /// pixels of it before scaling ([`GRAPH`] frames).
    const COLUMNS: u16 = 30;
    const GRAPH: usize = COLUMNS as usize * 4;
    /// How often the panel is made anew.
    const REFRESH: Duration = Duration::from_millis(250);
    /// The frames the rate and the time are of: the last second's.
    const RATE_OVER_MS: f32 = 1000.0;
    /// The frames the lows and the longest frame are of: the last minute's.
    const LOWS_OVER_MS: f32 = 60_000.0;
    /// The samples of the presents' count the presented rate is over (the
    /// last second's, at [`REFRESH`]).
    const PRESENT_SAMPLES: usize = 5;

    /// What the panel is made from, kept while it shows.
    pub(super) struct Sampler {
        /// The [`TOGGLES`] it was started at: shown again, it starts anew.
        toggles: u32,
        last: Instant,
        /// The last frames' times, milliseconds, oldest first.
        times: VecDeque<f32>,
        /// The times of the last [`LOWS_OVER_MS`] of frames, oldest first,
        /// and their sum.
        minute: VecDeque<f32>,
        minute_ms: f32,
        refreshed: Option<Instant>,
        /// The presents' count at the last refreshes, oldest first.
        presents: VecDeque<(Instant, u64)>,
    }

    impl Sampler {
        fn new(toggles: u32, now: Instant) -> Self {
            Self {
                toggles,
                last: now,
                times: VecDeque::with_capacity(GRAPH + 1),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
            }
        }

        pub(super) fn switch_session(&mut self, toggles: u32) {
            self.toggles = toggles;
            // Force refresh on the very next present without discarding samples.
            self.refreshed = Some(self.last.checked_sub(REFRESH).unwrap_or(self.last));
        }

        /// Copies into previously used buffers when the worker has returned them.
        fn copy_from(&mut self, from: &Self) {
            self.toggles = from.toggles;
            self.last = from.last;
            self.minute_ms = from.minute_ms;
            self.refreshed = from.refreshed;
            self.times.clone_from(&from.times);
            self.minute.clone_from(&from.minute);
            self.presents.clone_from(&from.presents);
        }
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The latest work and last prepared upload for the current show of F9.
    /// Rasterization, memory queries, and D3D12 allocation all run outside
    /// this lock.
    #[derive(Default)]
    struct Work {
        session: u32,
        output: Option<CornerOutput>,
        pending: Option<Sampler>,
        spare: Option<Sampler>,
        drawn: Option<Prepared>,
        changed: bool,
    }

    static WORK: Mutex<Work> = Mutex::new(Work {
        session: 0,
        output: None,
        pending: None,
        spare: None,
        drawn: None,
        changed: false,
    });
    static WAKE: Condvar = Condvar::new();
    static WORKER: OnceLock<bool> = OnceLock::new();

    pub(in crate::overlay) fn off_present() -> bool {
        WORKER.get().copied().unwrap_or(false)
    }

    fn start_worker() -> bool {
        *WORKER.get_or_init(|| {
            match std::thread::Builder::new().name("larp-perf-overlay".into()).spawn(draw_panels) {
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(%error, "performance overlay: falling back to drawing on present");
                    false
                }
            }
        })
    }

    pub(in crate::overlay) fn drawn(output: CornerOutput) -> Option<Prepared> {
        let mut work = WORK.lock().unwrap_or_else(|e| e.into_inner());
        if Size::of(work.session) == Size::Off {
            return None;
        }
        if work.output == Some(output) {
            return work.drawn.clone();
        }
        let previous_output = work.output.replace(output);
        work.changed = true;
        WAKE.notify_one();
        if previous_output.is_some_and(|old| old.only_white_changed(output)) {
            return work.drawn.clone();
        }
        let previous = work.drawn.take();
        drop(work);
        drop(previous);
        None
    }

    pub(super) fn clear() {
        let previous = {
            let mut work = WORK.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *work)
        };
        drop(previous);
    }

    fn stage(sampler: &Sampler) {
        let mut work = WORK.lock().unwrap_or_else(|e| e.into_inner());
        let new_session = work.session != sampler.toggles;
        work.session = sampler.toggles;
        let mut figures = work.pending.take().or_else(|| work.spare.take())
            .unwrap_or_else(|| Sampler::new(sampler.toggles, sampler.last));
        figures.copy_from(sampler);
        work.pending = Some(figures);
        work.changed = true;
        WAKE.notify_one();
        drop(work);
        if new_session {
            mark_shown(OverlayPlace::Corner);
        }
    }

    fn draw_panels() {
        let mut panel = None;
        loop {
            let (session, output, figures) = {
                let work = WORK.lock().unwrap_or_else(|e| e.into_inner());
                let mut work = WAKE.wait_while(work, |work| !work.changed).unwrap_or_else(|e| e.into_inner());
                work.changed = false;
                (work.session, work.output, work.pending.take())
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(figures) = &figures {
                    panel = Some((session, figures.panel()));
                }
                let (made_for, panel) = panel.as_ref()?;
                if *made_for != session {
                    return None;
                }
                prepare_corner(panel, output?)
            }));
            let ready = result.unwrap_or_else(|_| {
                tracing::warn!("performance overlay: drawing panicked");
                None
            });
            let previous = {
                let mut work = WORK.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(figures) = figures
                    && work.spare.is_none()
                {
                    work.spare = Some(figures);
                }
                // A larger panel can fail to fit at the same output size.
                // Clear the previous upload even when preparation returns None.
                if work.session == session && work.output == output {
                    std::mem::replace(&mut work.drawn, ready)
                } else {
                    ready
                }
            };
            drop(previous);
        }
    }

    fn push_sample(s: &mut Sampler, ms: f32) {
        s.times.push_back(ms);
        if s.times.len() > GRAPH {
            s.times.pop_front();
        }
        s.minute.push_back(ms);
        s.minute_ms += ms;
        while s.minute.len() > 1 && s.minute_ms - s.minute[0] >= LOWS_OVER_MS {
            s.minute_ms -= s.minute.pop_front().unwrap_or(0.0);
        }
    }

    fn record_frame(preview: bool) {
        if Size::of(toggles()) == Size::Off {
            return;
        }
        let mut held = lock();
        let t = TOGGLES.load(Ordering::Acquire);
        if Size::of(t) == Size::Off {
            return;
        }
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.toggles != t) {
            let mut s = Sampler::new(t, now);
            if preview {
                for i in 0..240usize {
                    let wave = (i as f32 * 0.23).sin() * 1.9 + (i as f32 * 0.07).cos() * 0.9;
                    let hitch = if i % 47 == 19 { 11.5 } else if i % 29 == 7 { 4.8 } else { 0.0 };
                    push_sample(&mut s, (14.4 + wave + hitch).clamp(9.0, 34.0));
                }
            }
            *held = Some(s);
        }
        let s = held.as_mut().expect("made above");
        if s.refreshed.is_some() {
            let ms = if preview {
                let idx = s.minute.len();
                let wave = (idx as f32 * 0.31).sin() * 1.8 + (idx as f32 * 0.11).cos() * 0.8;
                let hitch = if idx.is_multiple_of(53) { 10.5 } else { 0.0 };
                (14.4 + wave + hitch).clamp(9.0, 34.0)
            } else {
                now.duration_since(s.last).as_secs_f32() * 1000.0
            };
            push_sample(s, ms);
        }
        s.last = now;
        if s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        s.refreshed = Some(now);
        s.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
        if s.presents.len() > PRESENT_SAMPLES {
            s.presents.pop_front();
        }
        if !preview && start_worker() {
            stage(s);
        } else {
            super::super::show_in_corner(s.panel());
        }
    }

    /// One of the title's frames reached the host's present (on either
    /// path). Hidden, this is a counter add and one atomic read.
    pub(crate) fn frame() {
        super::super::advisor::frame();
        record_frame(false);
    }

    /// Samples a synthetic frame and publishes the corner panel directly
    /// without needing a D3D12 host (used by the standalone UI previewer).
    pub(super) fn preview_frame() {
        record_frame(true);
    }

    fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
        Span {
            column,
            text: text.into(),
            tone,
        }
    }

    /// A span that ends at the panel's right edge.
    fn right(text: impl Into<String>, tone: Tone) -> Span {
        let text = text.into();
        span(COLUMNS.saturating_sub(text.chars().count() as u16), text, tone)
    }

    /// A row of a label at the left and its value at the right.
    fn line(label: &str, value: impl Into<String>, tone: Tone) -> Row {
        Row {
            band: Band::Plain,
            spans: vec![span(0, label, Tone::Dim), right(value, tone)],
        }
    }

    fn profile_header(console: crate::console::Console) -> &'static str {
        match console {
            crate::console::Console::SeriesS => "cekcokGG · Series S",
            crate::console::Console::SeriesX => "cekcokGG · Series X",
        }
    }

    fn vram_rows(used: u64, target: Option<u64>, budget: u64) -> [Row; 2] {
        let tone = if used > budget { Tone::Fixed } else { Tone::Value };
        let used = gb(used);
        let usage = match target.map(gb) {
            Some(target) => {
                let precision = usize::from(used.max(target) < 99.95);
                format!("used {used:.precision$}  target {target:.precision$} GB")
            }
            None => format!("used {used:.1} GB"),
        };
        [line("VRAM", usage, tone), line("DXGI budget", format!("{:.1} GB", gb(budget)), Tone::Value)]
    }

    fn framewarp_rows(fw: crate::framewarp::OverlayStats) -> Vec<(&'static str, String, Tone)> {
        use crate::framewarp::WarpState;
        let mut out = Vec::with_capacity(3);
        let blocked = match fw.state {
            WarpState::MissingDll => Some(("no latewarp DLL", Tone::Fixed)),
            WarpState::NgxFailed => Some(("NGX failed", Tone::Fixed)),
            WarpState::BlockedByFg if !fw.with_fg => Some(("off with FG (env)", Tone::Dim)),
            WarpState::BlockedByFg => Some(("FG unsupported", Tone::Fixed)),
            WarpState::FieldRefused => Some(("field refused", Tone::Fixed)),
            WarpState::Stretched => Some(("off: stretched", Tone::Dim)),
            WarpState::CalibratingMouse => Some(("calibrating mouse", Tone::Dim)),
            WarpState::Ready | WarpState::Active => None,
        };
        if let Some((text, tone)) = blocked {
            out.push(("frame warp", text.into(), tone));
            return out;
        }
        if fw.state == WarpState::Ready {
            out.push(("frame warp", "Reflex 2 ready".into(), Tone::Dim));
            return out;
        }
        out.push(("frame warp", "Reflex 2".into(), Tone::Rgb(super::super::ok_rgb())));
        out.push(("input age", format!("{:.1} ms", fw.age_ms), Tone::Value));
        let gpu_ms = fw.gpu_us as f64 / 1000.0;
        out.push(("warp gpu", format!("{gpu_ms:.2} ms  {:.1} deg", fw.warp_deg), Tone::Value));
        out
    }

    /// A frame time as the rate it makes and itself, in the columns every
    /// such row shares: "<rate> fps  <time> ms", the time with a decimal
    /// under 100 ms.
    fn rate_and_time(ms: f32) -> String {
        let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
        format!("{:>3.0} fps {time:>6} ms", 1000.0 / ms.max(0.001))
    }

    fn gb(bytes: u64) -> f64 {
        bytes as f64 / f64::from(1u32 << 30)
    }

    /// A size as the pools' rows give it: GB with a decimal from 1 GB on,
    /// else MB.
    fn size(bytes: u64) -> String {
        if bytes >= 1 << 30 { format!("{:.1} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) }
    }

    /// A pool's colour, harmonized with the cekcokGG volcanic-obsidian / ember / cyan palette.
    fn colour(pool: Pool) -> [u8; 3] {
        match pool {
            Pool::Streamed => [0xff, 0x6b, 0x2b],          // Molten ember orange
            Pool::Textures => [0xff, 0xb8, 0x30],          // Volcanic amber
            Pool::Copies => [0x2e, 0xe6, 0xa6],            // Cyber emerald
            Pool::FedHeap => [0x00, 0xe5, 0xff],           // Electric vice cyan
            Pool::Geometry => [0xc0, 0x84, 0xfc],          // Neon violet
            Pool::RayTracing => [0xff, 0x4d, 0x6d],        // Coral crimson
            Pool::Bind => [0x2d, 0xd4, 0xbf],              // Teal
            Pool::FrameGen => [0xff, 0x2e, 0x93],          // Vice magenta
            Pool::Sharpen => [0x86, 0xef, 0xac],           // Mint
            Pool::RayReconstruction => [0x81, 0x8c, 0xf8], // Periwinkle
            Pool::Upload => [0xa3, 0xe6, 0x35],            // Lime
            Pool::ReadBack => [0xd6, 0xb2, 0x8a],          // Warm sand
            Pool::Diagnostics => [0x9e, 0xa5, 0xba],       // Slate
            Pool::AliasPool => [0xfd, 0xe0, 0x47],         // Bright gold
        }
    }

    /// A pool with less than this on the card has no row of its own.
    const ROW_LEAST: u64 = 64 << 20;

    /// The card's memory by the layer's pools, under the `VRAM` row: a bar
    /// of the pools and the free space of the layer's heaps stacked,
    /// largest first, and the memory no pool names after them, on a scale
    /// whose whole width is the larger of `budget` and `used` (or of what
    /// the pools hold), with a mark at the budget; then, largest first, a
    /// row for each of these of [`ROW_LEAST`] or more, its name in its
    /// colour and its size, with a bar of its share of the same scale
    /// under it; the smaller ones, whatever they are, in one row.
    fn memory_parts(rows: &mut Vec<Row>, budget: u64, used: u64, mut parts: Vec<(&str, u64, [u8; 3])>, named: u64) {
        let other = super::super::other_rgb();
        let unnamed_c = super::super::unnamed_rgb();
        parts.sort_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
        let unnamed = used.saturating_sub(named);
        let scale = budget.max(used).max(named).max(1);
        let share = |bytes: u64| (u128::from(bytes) * u128::from(u16::MAX) / u128::from(scale)) as u16;
        let meter = |parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8| Row {
            band: Band::Meter { parts, mark, thick },
            spans: Vec::new(),
        };
        let stacked = parts.iter().map(|&(_, bytes, c)| (share(bytes), c)).chain([(share(unnamed), unnamed_c)]).collect();
        rows.push(meter(stacked, Some(share(budget)), 5));
        if unnamed > 0 {
            let at = parts.iter().position(|p| p.1 < unnamed).unwrap_or(parts.len());
            parts.insert(at, ("untracked", unnamed, unnamed_c));
        }
        let mut small: u64 = parts.iter().filter(|p| p.1 < ROW_LEAST).map(|p| p.1).sum();
        parts.retain(|p| p.1 >= ROW_LEAST);
        const MAX_POOL_ROWS: usize = 4;
        if parts.len() > MAX_POOL_ROWS {
            for &(_, bytes, _) in &parts[MAX_POOL_ROWS..] {
                small += bytes;
            }
            parts.truncate(MAX_POOL_ROWS);
        }
        if small > 0 {
            parts.push(("other pools", small, other));
        }
        for (name, bytes, c) in parts {
            let tone = if c == unnamed_c || c == other { Tone::Dim } else { Tone::Rgb(c) };
            let spans = vec![span(0, name, tone), right(size(bytes), Tone::Text)];
            rows.push(Row { band: Band::Plain, spans });
            rows.push(meter(vec![(share(bytes), c)], None, 2));
        }
    }

    fn memory(rows: &mut Vec<Row>, budget: u64, used: u64) {
        let free = super::super::free_rgb();
        let a = crate::hostmem::now();
        let mut parts: Vec<(&str, u64, [u8; 3])> =
            a.largest(Place::Card).into_iter().map(|(p, bytes)| (p.name(), bytes, colour(p))).collect();
        if a.free[Place::Card as usize] > 0 {
            parts.push(("heaps' free space", a.free[Place::Card as usize], free));
        }
        memory_parts(rows, budget, used, parts, a.total(Place::Card));
    }

    impl Sampler {
        fn panel(&self) -> Panel {
            // The title's frames: the last second's rate, large, and its
            // frame time; after the rate, in brackets, what the swap chain
            // was given while frame generation runs.
            let each = crate::dlssfg::generated_each();
            let xess = crate::xefg::status().map(|(_, shown_each)| shown_each);
            let shown = match (self.presents.front(), self.presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if (each > 0 || xess.is_some()) && t1 > t0 => {
                    let rate = (c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64();
                    Some(match xess {
                        Some(shown_each) => rate * f64::from(shown_each),
                        None => rate,
                    })
                }
                _ => None,
            };
            let (mut n, mut sum) = (0u32, 0.0f32);
            // At high frame rates the graph covers less than one second.
            for &ms in self.minute.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            let longest = self.times.iter().copied().fold(0.0f32, f32::max);
            let mut head = Vec::new();
            let dummy = super::PREVIEW_DUMMY.load(Ordering::Relaxed);
            if n > 0 {
                let fps_val = n as f32 * 1000.0 / sum;
                let rate = format!("{fps_val:.0}");
                let mut after = rate.chars().count() as u16 * 2 + 1;
                head.push(span(0, rate, Tone::Heading));
                let shown_val = shown.or_else(|| dummy.then_some(f64::from(fps_val) * 2.0));
                if let Some(shown) = shown_val {
                    let shown = format!("({shown:.0})");
                    let width = shown.chars().count() as u16;
                    head.push(span(after, shown, Tone::Rgb(super::super::secondary_rgb())));
                    after += width + 1;
                }
                head.push(span(after, "fps", Tone::Dim));
                head.push(right(format!("{:.1} ms", sum / n as f32), Tone::Value));
            } else {
                head.push(span(0, "-", Tone::Dim));
                head.push(span(3, "fps", Tone::Dim));
            }
            let hdr = profile_header(crate::console::current());
            let mut title_spans = if let Some(rest) = hdr.strip_prefix("cekcokGG") {
                vec![
                    span(0, "cekcokGG", Tone::Rgb(super::super::accent_rgb())),
                    span(8, rest, Tone::Heading),
                ]
            } else {
                vec![span(0, hdr, Tone::Heading)]
            };
            title_spans.push(right(super::version_badge(), Tone::Dim));
            let mut rows = vec![
                Row { band: Band::Title, spans: title_spans },
                Row { band: Band::Head, spans: head },
            ];
            if let Some([rw, rh, ow, oh]) = crate::dlss::dispatch_sizes() {
                rows.push(line("Render", format!("{rw}x{rh} > {ow}x{oh}"), Tone::Value));
            }
            let limiter = super::super::advisor::latest();
            if Size::of(self.toggles) == Size::Simple {
                if let Some([one, _, _]) = super::frame_lows(self.minute.iter().copied()) {
                    rows.push(line("1% low", rate_and_time(one), Tone::Value));
                } else {
                    rows.push(line("1% low", "-", Tone::Dim));
                }
                // The simple panel stays small: only a memory problem.
                if let Some(d) = limiter.filter(|d| d.is_memory()) {
                    limiter_rows(&mut rows, &d);
                }
                return Panel { columns: COLUMNS, rows };
            }
            // The frames' times, a bar each, the top of the graph the
            // longest (at least 33.3 ms, a frame at 30 fps); one more than
            // half again as long as the median is a hitch.
            let mut sorted: Vec<f32> = self.times.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
            let top = longest.max(1000.0 / 30.0);
            let bars = self
                .times
                .iter()
                .map(|&ms| {
                    let tone = if ms > 1.5 * median { Tone::Fixed } else { Tone::Value };
                    ((ms / top * 255.0).clamp(0.0, 255.0) as u8, tone)
                })
                .collect();
            rows.push(Row {
                band: Band::Bars(bars),
                spans: Vec::new(),
            });
            // The last minute's frames: the slowest hundredth and the
            // slowest thousandth of them, each as the mean of those
            // frames' times (at least one frame), and the longest.
            if let Some([one, tenth, longest]) = super::frame_lows(self.minute.iter().copied()) {
                rows.push(line("1% low", rate_and_time(one), Tone::Value));
                rows.push(line("0.1% low", rate_and_time(tenth), Tone::Value));
                rows.push(line("longest", rate_and_time(longest), Tone::Dim));
            } else {
                for label in ["1% low", "0.1% low", "longest"] {
                    rows.push(line(label, "-", Tone::Dim));
                }
            }
            // The card's last second, from the frame line.
            let section = |label: &'static str| Row {
                band: Band::Section,
                spans: vec![span(0, label, Tone::Dim)],
            };
            rows.push(section("SYSTEM"));
            let [busy, copied] = [&BUSY, &COPIED].map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
            let gpu_busy = (!busy.is_nan()).then_some(busy);
            if let Some(b) = gpu_busy {
                rows.push(line("GPU", format!("{b:.0}%  {copied:.0} MB/f"), Tone::Value));
            }
            if let Some(fw) = crate::framewarp::overlay_stats() {
                for (label, value, tone) in framewarp_rows(fw) {
                    rows.push(line(label, value, tone));
                }
            }
            // The processors: this process's share of all of them, and the
            // whole PC's (near 100% the PC is the limit, not the card).
            let mut cpu_pc_sample: Option<f32> = None;
            let mut main_thread_sample: Option<f32> = None;
            if let Some((own, pc, busiest)) = super::cpu_percent() {
                let (own, pc, busiest) = if dummy && own < 5.0 { (18.0, 34.0, Some(62.0)) } else { (own, pc, busiest) };
                cpu_pc_sample = Some(pc);
                main_thread_sample = busiest;
                let tone = if pc >= 90.0 { Tone::Fixed } else { Tone::Value };
                rows.push(line("CPU", format!("{own:.0}%  PC {pc:.0}%"), tone));
                match busiest {
                    Some(b) => {
                        let tone = if b >= 90.0 { Tone::Fixed } else { Tone::Value };
                        rows.push(line("Main thread", format!("{b:.0}%"), tone));
                    }
                    None => rows.push(line("Main thread", "-", Tone::Dim)),
                }
            } else if dummy {
                cpu_pc_sample = Some(34.0);
                main_thread_sample = Some(62.0);
                rows.push(line("CPU", "18%  PC 34%", Tone::Value));
                rows.push(line("Main thread", "62%", Tone::Value));
            }
            if let Some((bound_label, bound_tone)) =
                classify_bottleneck(gpu_busy, cpu_pc_sample, main_thread_sample)
            {
                rows.push(line("Bound", bound_label, bound_tone));
            }
            if let Some(d) = limiter {
                limiter_rows(&mut rows, &d);
            }
            rows.push(section("MEMORY"));
            // Memory: the process's private memory in the PC's physical
            // memory (`crate::host::private_resident`); the card's own memory in
            // use, the target the layer aims to stay under
            // (`crate::cardmem`) and the budget, then that memory by the
            // layer's pools ([`memory`]); and the PC's memory shared with
            // the card once it is used.
            let ram_bytes = crate::host::private_resident();
            let ram_gb = if dummy && ram_bytes < (128 << 20) { 4.2 } else { gb(ram_bytes) };
            rows.push(line("RAM", format!("{ram_gb:.1} GB"), Tone::Value));
            if let Some(g) = crate::host::host().and_then(|h| h.video_memory_groups()) {
                let over = |group: [u64; 4]| if group[1] > group[0] { Tone::Fixed } else { Tone::Value };
                let target = crate::cardmem::figures().map(|f| f.target());
                rows.extend(vram_rows(g[0][1], target, g[0][0]));
                memory(&mut rows, g[0][0], g[0][1]);
                if g[1][1] >= 1 << 29 {
                    rows.push(line("shared", format!("{:.1} / {:.1} GB", gb(g[1][1]), gb(g[1][0])), over(g[1])));
                }
            } else if dummy {
                let gib = 1u64 << 30;
                let mib = 1u64 << 20;
                let budget = 8 * gib;
                let target = (72 * gib) / 10;
                let used = (63 * gib) / 10;
                rows.extend(vram_rows(used, Some(target), budget));
                let parts = vec![
                    (Pool::Textures.name(), 2450 * mib, colour(Pool::Textures)),
                    (Pool::Streamed.name(), 1540 * mib, colour(Pool::Streamed)),
                    (Pool::Geometry.name(), 860 * mib, colour(Pool::Geometry)),
                    (Pool::RayTracing.name(), 640 * mib, colour(Pool::RayTracing)),
                    (Pool::FedHeap.name(), 420 * mib, colour(Pool::FedHeap)),
                    (Pool::FrameGen.name(), 210 * mib, colour(Pool::FrameGen)),
                    ("heaps' free space", 190 * mib, super::super::free_rgb()),
                    (Pool::Upload.name(), 48 * mib, colour(Pool::Upload)),
                    (Pool::Bind.name(), 32 * mib, colour(Pool::Bind)),
                ];
                let named: u64 = parts.iter().map(|p| p.1).sum();
                memory_parts(&mut rows, budget, used.max(named + 120 * mib), parts, named);
                rows.push(line("shared", "0.8 / 16.0 GB", Tone::Value));
            }
            rows.push(section("PIPELINES"));
            // Host pipelines made and loaded so far; and, while any is being
            // made, those being made now and those queued behind them (the
            // queue's count holds both).
            let [made, loaded, making, waiting] = crate::pipeline::host_counts();
            if dummy && made + loaded == 0 {
                rows.push(line("Ready", "1482", Tone::Value));
                rows.push(line("Compiling", "4 active, 12 queued", Tone::Later));
            } else {
                rows.push(line("Ready", format!("{}", made + loaded), Tone::Value));
                if waiting > 0 {
                    rows.push(pipeline_progress(making, waiting));
                }
            }
            Panel { columns: COLUMNS, rows }
        }
    }

    fn pipeline_progress(making: u64, waiting: u64) -> Row {
        let queued = waiting.saturating_sub(making);
        let label = "Compiling";
        let room = usize::from(COLUMNS) - label.len() - 1;
        let mut value = format!("{making} active, {queued} queued");
        if value.len() > room {
            value = format!("{making} + {queued} queued");
        }
        if value.len() > room {
            value = if waiting > 999_999_999 { "999M+ left".into() } else { format!("{waiting} left") };
        }
        line(label, value, Tone::Later)
    }

    /// What limits the frame rate (`super::super::advisor`): the figure,
    /// and under it what helps.
    fn limiter_rows(rows: &mut Vec<Row>, d: &super::super::advisor::Diagnosis) {
        rows.push(line("Limiter", d.short(), d.tone()));
        if let Some(tip) = d.tip() {
            rows.push(Row { band: Band::Plain, spans: vec![right(tip, Tone::Dim)] });
        }
    }

    /// Classifies the current frame bottleneck from GPU busy %, whole-PC CPU %,
    /// and busiest single-core (main thread) % for the F9 Full overlay.
    fn classify_bottleneck(
        gpu_busy: Option<f32>,
        cpu_pc: Option<f32>,
        main_thread: Option<f32>,
    ) -> Option<(&'static str, Tone)> {
        let gpu = gpu_busy?;
        let pc = cpu_pc.unwrap_or(0.0);
        let main = main_thread.unwrap_or(0.0);
        let gpu_high = gpu >= 92.0;
        let cpu_high = pc >= 90.0 || main >= 88.0;
        let result = match (gpu_high, cpu_high) {
            (true, true) => ("GPU+CPU", Tone::Fixed),
            (true, false) => ("GPU-bound", Tone::Value),
            (false, true) => ("CPU-bound", Tone::Fixed),
            (false, false) if gpu < 85.0 && pc < 80.0 && main < 80.0 => ("Capped / Idle", Tone::Dim),
            (false, false) => ("Balanced", Tone::Value),
        };
        Some(result)
    }

    #[cfg(all(test, windows, target_arch = "x86_64"))]
    #[test]
    fn system_process_info_reads_current_process_threads() {
        // Ensures `UniqueProcessId` offset (0x50) locates this process so
        // F9's "Main thread" readout is live rather than stuck at 0%.
        let _ = super::cpu_percent();
        // Verify directly via a second call that threads() finds >= 1 thread
        // (including the test runner's main thread).
        let me = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let tids = super::process_thread_times();
        assert!(!tids.is_empty(), "NtQuerySystemInformation must locate current PID at offset 0x50");
        assert!(tids.iter().any(|&(tid, _)| tid == me), "current thread {me} should be listed");
    }

    #[cfg(test)]
    #[test]
    fn bottleneck_classifier_identifies_gpu_cpu_balanced_and_capped() {
        assert_eq!(classify_bottleneck(None, Some(50.0), Some(60.0)), None);
        assert_eq!(classify_bottleneck(Some(98.0), Some(40.0), Some(65.0)), Some(("GPU-bound", Tone::Value)));
        assert_eq!(classify_bottleneck(Some(96.0), Some(92.0), Some(95.0)), Some(("GPU+CPU", Tone::Fixed)));
        assert_eq!(classify_bottleneck(Some(72.0), Some(55.0), Some(91.0)), Some(("CPU-bound", Tone::Fixed)));
        assert_eq!(classify_bottleneck(Some(60.0), Some(30.0), Some(45.0)), Some(("Capped / Idle", Tone::Dim)));
        assert_eq!(classify_bottleneck(Some(88.0), Some(65.0), Some(82.0)), Some(("Balanced", Tone::Value)));
    }

    #[cfg(test)]
    #[test]
    fn profile_headers_fit_alongside_version_badge() {
        use crate::console::Console;
        let badge_len = super::version_badge().chars().count() as u16;
        for console in [Console::SeriesS, Console::SeriesX] {
            let left = profile_header(console).chars().count() as u16;
            assert!(
                left + 1 + badge_len <= COLUMNS,
                "{console:?} header overflows {COLUMNS} columns"
            );
        }
        assert_eq!(profile_header(Console::SeriesS), "cekcokGG · Series S");
        assert_eq!(profile_header(Console::SeriesX), "cekcokGG · Series X");
    }

    #[test]
    fn limiter_rows_fit_columns_and_the_simple_panel_shows_only_memory() {
        use crate::overlay::advisor::{Diagnosis, GpuFix, Usage, VramFix};
        let cases = [
            Diagnosis::Measuring,
            Diagnosis::VramFull {
                usage: Some(Usage { used: 9999 << 30, budget: 9999 << 30 }),
                fix: VramFix::NeuralRendering,
            },
            Diagnosis::VramFull {
                usage: Some(Usage { used: 9999 << 30, budget: 9999 << 30 }),
                fix: VramFix::RayReconstruction,
            },
            Diagnosis::VramFull { usage: None, fix: VramFix::TextureDetail },
            Diagnosis::LowMemory { left: 1 << 30, shared: true },
            Diagnosis::CompilingShaders { left: u64::MAX },
            Diagnosis::FrameCap { cap: 240 },
            Diagnosis::GpuBound { busy: 100.0, fix: GpuFix::NeuralRendering },
            Diagnosis::CpuBound { busy: 54.0, frame_generation: false },
        ];
        for d in cases {
            let mut rows = Vec::new();
            limiter_rows(&mut rows, &d);
            assert_eq!(rows.len(), 1 + usize::from(d.tip().is_some()));
            let figure = &rows[0].spans[1];
            assert!(rows[0].spans[0].text.len() < figure.column as usize, "{d:?}");
            for row in &rows {
                for span in &row.spans {
                    assert!(span.column as usize + span.text.chars().count() <= COLUMNS as usize, "{d:?}");
                }
            }
        }
    }

    #[test]
    fn pipeline_queue_fits_the_expanded_panel() {
        for waiting in [42, 123_456, u64::MAX] {
            let row = pipeline_progress(2, waiting);
            let [label, value] = row.spans.as_slice() else { panic!("expected label and value") };
            assert_eq!(label.text, "Compiling");
            assert!(label.text.len() < usize::from(value.column));
            assert_eq!(usize::from(value.column) + value.text.len(), usize::from(COLUMNS));
            if waiting == 42 {
                assert_eq!(value.text, "2 active, 40 queued");
            } else if waiting == 123_456 {
                assert_eq!(value.text, "2 + 123454 queued");
            }
        }
    }
}
