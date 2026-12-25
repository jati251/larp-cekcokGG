//! Guards UI page transitions when a page moved to another screen so stale animation pointers
//! cannot crash the title (retail `1.0.2.1`). Ported from PengVIn `page_transitions.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::site_util::holds;

const PLAY_AT: usize = 0x2a2_ecf0;
const PLAY_BYTES: [u8; 91] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48, 0x89, 0xcb, 0x48, 0x89,
    0xd1, 0x44, 0x89, 0xc7, 0x48, 0x89, 0xd6, 0xe8, 0x42, 0x3f, 0xad, 0xfe, 0x48, 0x8b, 0x8b, 0x08, 0x03, 0x00,
    0x00, 0xe8, 0x26, 0xd3, 0xff, 0xff, 0x48, 0x85, 0xc0, 0x0f, 0x84, 0x94, 0x00, 0x00, 0x00, 0x8b, 0x8b, 0xd8,
    0x02, 0x00, 0x00, 0x48, 0x8b, 0x93, 0xe0, 0x02, 0x00, 0x00, 0x49, 0x89, 0xc7, 0x4c, 0x8d, 0xb3, 0xd8, 0x02,
    0x00, 0x00, 0xe8, 0x61, 0x91, 0xb6, 0xfd, 0x84, 0xc0, 0x74, 0x08, 0x4c, 0x89, 0xf1, 0xe8, 0x75, 0x59, 0x00,
    0xff,
];
const ENTERS_AT: usize = 0x2a2_e99a;
const ENTERS_BYTES: [u8; 5] = [0xe8, 0x51, 0x03, 0x00, 0x00];
const LEAVES_AT: usize = 0x2a2_ebee;
const LEAVES_BYTES: [u8; 5] = [0xe8, 0xfd, 0x00, 0x00, 0x00];
const WIDGET_OF_AT: usize = 0x2a2_c040;
const WIDGET_OF_BYTES: [u8; 17] = [
    0x48, 0x85, 0xc9, 0x74, 0x09, 0x48, 0x8b, 0x49, 0x08, 0xe9, 0x12, 0x53, 0xb6, 0xfd, 0x31, 0xc0, 0xc3,
];
const ANIMATIONS_OF_AT: usize = 0x1a3_47f0;
const ANIMATIONS_OF_BYTES: [u8; 21] = [
    0x48, 0x83, 0xec, 0x28, 0xe8, 0x77, 0x77, 0xd3, 0xfe, 0x48, 0x89, 0xc1, 0x48, 0x83, 0xc4, 0x28, 0xe9, 0x6b,
    0x8c, 0x8d, 0x03,
];

const PLAYING: usize = 0x2d8;
const ANIMATED: usize = 0x308;

#[repr(C)]
struct Playing {
    id: u32,
    animations: usize,
}

const NOTHING: Playing = Playing { id: u32::MAX, animations: 0 };

type Play = unsafe extern "win64" fn(usize, usize, u32);
type Lookup = unsafe extern "win64" fn(usize) -> usize;

static BASE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "win64" fn play(container: usize, started: usize, name: u32) {
    let base = BASE.load(Ordering::Acquire);
    let widget_of = unsafe { std::mem::transmute::<usize, Lookup>(base + WIDGET_OF_AT) };
    let animations_of = unsafe { std::mem::transmute::<usize, Lookup>(base + ANIMATIONS_OF_AT) };
    let original = unsafe { std::mem::transmute::<usize, Play>(base + PLAY_AT) };
    unsafe {
        let animated = widget_of(*((container + ANIMATED) as *const usize));
        let playing = (container + PLAYING) as *mut Playing;
        if animated != 0 && (*playing).animations != 0 && (*playing).animations != animations_of(animated) {
            *playing = NOTHING;
            tracing::info!("page_transitions: forgot stale animation after screen move");
        }
        original(container, started, name);
    }
}

/// # Safety
/// `base..base + size` must be the mapped title image before title threads start.
pub unsafe fn install(hash: &str, base: usize, size: usize) -> bool {
    if hash != crate::RETAIL_BUILD {
        return false;
    }
    let anchors: [(usize, &[u8]); 5] = [
        (PLAY_AT, &PLAY_BYTES),
        (ENTERS_AT, &ENTERS_BYTES),
        (LEAVES_AT, &LEAVES_BYTES),
        (WIDGET_OF_AT, &WIDGET_OF_BYTES),
        (ANIMATIONS_OF_AT, &ANIMATIONS_OF_BYTES),
    ];
    for (at, bytes) in anchors {
        if !unsafe { holds(base, size, at, bytes) } {
            tracing::warn!(at = %format_args!("+{at:#x}"), "page_transitions: site mismatch; left untouched");
            return false;
        }
    }
    BASE.store(base, Ordering::Release);
    let mut ok = true;
    for (at, bytes) in [(ENTERS_AT, &ENTERS_BYTES), (LEAVES_AT, &LEAVES_BYTES)] {
        if let Err(error) = unsafe { crate::call_site(base + at, bytes, play as *const () as usize) } {
            tracing::warn!(%error, at = %format_args!("+{at:#x}"), "page_transitions: could not redirect call");
            ok = false;
        }
    }
    if ok {
        tracing::info!("page_transitions: stale animation guard placed");
    }
    ok
}
