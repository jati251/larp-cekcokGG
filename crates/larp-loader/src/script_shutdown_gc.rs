//! Drains pending async script callbacks and multi-pass GC finalizers during session shutdown
//! (`+0x29D_FAF0(8)`, retail `1.0.2.1`) before custom script-object pools are torn down at
//! `+0x3E0_8E30`. Ported from PengVIn `script_shutdown_gc.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::site_util::holds;

const SHUTDOWN_GC_RVA: usize = 0x404_6C20;
const DRAIN_ASYNC_QUEUE_RVA: usize = 0x67_1F60;
const SHUTDOWN_GC_CALL_RVA: usize = 0x29D_FB69;
const SHUTDOWN_GC_CALL_BYTES: [u8; 5] = [0xE8, 0xB2, 0x70, 0x66, 0x01];
const MAX_GC_PASSES: u32 = 64;

const ANCHORS: [(usize, &str, &[u8]); 4] = [
    (
        0x29D_FB5A,
        "script session shutdown's single-pass ShutdownGC call before pool teardown",
        &[
            0xB9, 0x08, 0x00, 0x00, 0x00, 0xE8, 0x7C, 0x94, 0x85, 0xFF, 0xE8, 0x77, 0x62, 0xFF, 0xFF,
            0xE8, 0xB2, 0x70, 0x66, 0x01, 0xE8, 0xBD, 0x92, 0x42, 0x01, 0xE8, 0xC8, 0x70, 0x66, 0x01,
            0xE8, 0xE3, 0x21, 0x44, 0x01,
        ],
    ),
    (
        SHUTDOWN_GC_RVA,
        "script GC ShutdownGC helper",
        &[
            0x48, 0x83, 0xEC, 0x28, 0xB9, 0x01, 0x00, 0x00, 0x00, 0x31, 0xD2, 0xE8, 0xC0, 0xEB, 0x9B,
            0xFC, 0xE8, 0xBB, 0x64, 0xC9, 0xFC, 0x90, 0x48, 0x83, 0xC4, 0x28, 0xE9, 0x71, 0x9C, 0xD1,
            0xFD,
        ],
    ),
    (
        DRAIN_ASYNC_QUEUE_RVA,
        "pending async script-callback queue drainer",
        &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC,
            0x38, 0x8B, 0x05, 0xCE, 0x25, 0x46, 0x0A, 0x8B, 0x0D, 0xCC, 0x25, 0x46, 0x0A, 0x39, 0xC8,
            0x75, 0x11,
        ],
    ),
    (
        0x3E0_8E30,
        "script custom-pool teardown helper",
        &[
            0x48, 0x83, 0xEC, 0x28, 0xE8, 0xD7, 0x76, 0xFD, 0xFF, 0xE8, 0x22, 0x00, 0x00, 0x00, 0x48,
            0x8B, 0x0D, 0xF3, 0x89, 0xAB, 0x05, 0xE8, 0x36, 0xD7, 0x81, 0xFD, 0x90, 0x48, 0x83, 0xC4,
            0x28, 0xE9, 0x1C, 0x00, 0x00, 0x00,
        ],
    ),
];

type DrainAsyncQueue = unsafe extern "win64" fn();
type ShutdownGc = unsafe extern "win64" fn() -> u8;

static DRAIN_ASYNC_QUEUE: AtomicUsize = AtomicUsize::new(0);
static SHUTDOWN_GC: AtomicUsize = AtomicUsize::new(0);

extern "win64" fn drain_session_gc() -> u8 {
    let drain_addr = DRAIN_ASYNC_QUEUE.load(Ordering::Acquire);
    if drain_addr != 0 {
        // SAFETY: verified retail `+0x67_1F60`, invoked on shutdown thread in GC context 2.
        let drain: DrainAsyncQueue = unsafe { std::mem::transmute(drain_addr) };
        unsafe { drain() };
    }
    let gc_addr = SHUTDOWN_GC.load(Ordering::Acquire);
    if gc_addr == 0 {
        return 0;
    }
    // SAFETY: verified retail `+0x404_6C20`.
    let shutdown_gc: ShutdownGc = unsafe { std::mem::transmute(gc_addr) };
    let mut passes = 0u32;
    let mut last = 0u8;
    while passes < MAX_GC_PASSES {
        passes += 1;
        // SAFETY: as above.
        last = unsafe { shutdown_gc() };
        if last == 0 {
            break;
        }
    }
    if last != 0 {
        tracing::warn!(passes, "script session shutdown: GC finalizers remained active after pass limit");
    } else if passes > 1 {
        tracing::info!(passes, "script session shutdown: drained finalizer-rescued GC objects before pool teardown");
    }
    last
}

/// # Safety
/// `base..base + size` must be the mapped title image before title threads start.
pub unsafe fn install(hash: &str, base: usize, size: usize) -> bool {
    if hash != crate::RETAIL_BUILD {
        return false;
    }
    for (at, what, bytes) in ANCHORS {
        // SAFETY: bounds checked inside `holds`.
        if !unsafe { holds(base, size, at, bytes) } {
            tracing::warn!(what, at = %format_args!("+{at:#x}"), "script_shutdown_gc: site mismatch; left untouched");
            return false;
        }
    }
    DRAIN_ASYNC_QUEUE.store(base + DRAIN_ASYNC_QUEUE_RVA, Ordering::Release);
    SHUTDOWN_GC.store(base + SHUTDOWN_GC_RVA, Ordering::Release);
    let hook = drain_session_gc as *const () as usize;
    // SAFETY: call site verified above and targets published.
    match unsafe { crate::call_site(base + SHUTDOWN_GC_CALL_RVA, &SHUTDOWN_GC_CALL_BYTES, hook) } {
        Ok(()) => {
            tracing::info!("script_shutdown_gc: draining async callbacks and GC finalizers before pool teardown");
            true
        }
        Err(error) => {
            tracing::warn!(%error, "script_shutdown_gc: could not hook ShutdownGC call site");
            false
        }
    }
}
