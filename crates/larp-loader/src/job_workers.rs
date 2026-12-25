//! Marks job workers idle before polling both queues so producers cannot miss a wakeup
//! (retail `1.0.2.1`, ported from PengVIn `job_workers.rs`).

use crate::site_util::holds;

const BEFORE_SLEEP_AT: usize = 0x221_c381;
const BEFORE_SLEEP_BYTES: [u8; 51] = [
    0x48, 0x8b, 0x4f, 0x30, 0x48, 0x85, 0xc9, 0x74, 0x0e, 0xe8, 0x61, 0x16, 0xb8, 0x02,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0xd2, 0xfe, 0xff, 0xff, 0x31, 0xc0, 0x87, 0x46, 0x10,
    0x48, 0x89, 0xf9, 0xe8, 0x4b, 0x16, 0xb8, 0x02, 0x48, 0x85, 0xc0, 0x74, 0x0f,
    0x48, 0x89, 0xc3, 0xc7, 0x46, 0x10, 1, 0, 0, 0,
];

const IDLE_BEFORE_BOTH_POLLS: [u8; 28] = [
    0x31, 0xc0, 0x87, 0x46, 0x10,
    0x48, 0x8b, 0x4f, 0x30, 0x48, 0x85, 0xc9, 0x74, 0x0e, 0xe8, 0x5c, 0x16, 0xb8, 0x02,
    0x48, 0x85, 0xc0, 0x0f, 0x85, 0x0d, 0, 0, 0,
];

/// # Safety
/// `base..base + size` must be the mapped title image before title threads start.
pub unsafe fn install(hash: &str, base: usize, size: usize) -> bool {
    if hash != crate::RETAIL_BUILD {
        return false;
    }
    // SAFETY: bounds checked inside `holds`.
    if !unsafe { holds(base, size, BEFORE_SLEEP_AT, &BEFORE_SLEEP_BYTES) } {
        tracing::warn!("job_workers: site mismatch at +{BEFORE_SLEEP_AT:#x}; left untouched");
        return false;
    }
    let slice = &BEFORE_SLEEP_BYTES[..IDLE_BEFORE_BOTH_POLLS.len()];
    // SAFETY: verified retail bytes and no title thread executes yet.
    match unsafe { crate::patch(base + BEFORE_SLEEP_AT, slice, &IDLE_BEFORE_BOTH_POLLS) } {
        Ok(()) => {
            tracing::info!("job_workers: idle flag moved before both queue polls");
            true
        }
        Err(error) => {
            tracing::warn!(%error, "job_workers: could not patch idle worker sequence");
            false
        }
    }
}
