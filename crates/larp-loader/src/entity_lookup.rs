//! Swiss-table probe termination fix for the draw-list entity lookup at `+0x50E_B750`
//! (retail `1.0.2.1`), preventing 30 s hang-watchdog freezes when a deleted/recycled entity
//! is probed against an empty or missing table slot. Ported from PengVIn `entity_lookup.rs`.

use crate::site_util::{absolute_jump, holds};

const CAP_LOAD_AT: usize = 0x50E_B7B1;
const CAP_LOAD: [u8; 7] = [0x44, 0x8B, 0x15, 0x90, 0x44, 0x68, 0x03];
const DEC_CAP_AT: usize = 0x50E_B7DD;
const DEC_CAP: [u8; 3] = [0x41, 0xFF, 0xCA];
const PTR_LOAD_AT: usize = 0x50E_B7F4;
const PTR_LOAD: [u8; 7] = [0x48, 0x8B, 0x15, 0x55, 0x44, 0x68, 0x03];
const SETUP_XMM0_AT: usize = 0x50E_B805;
const SETUP_XMM0: [u8; 10] = [0xC4, 0xC1, 0x79, 0x6E, 0xC3, 0xC4, 0xE2, 0x79, 0x78, 0xC0];
const LOOP_HEAD_AT: usize = 0x50E_B80F;
const LOOP_HEAD: [u8; 29] = [
    0x44, 0x21, 0xD0, 0x48, 0x8D, 0x1C, 0xC0, 0x48, 0xC1, 0xE3, 0x04, 0xC5, 0xF9, 0x74, 0x0C,
    0x1A, 0xC5, 0x79, 0xD7, 0xD9, 0x45, 0x85, 0xDB, 0x0F, 0x84, 0xA5, 0x01, 0x00, 0x00,
];
const EPILOGUE_AT: usize = 0x50E_B910;
const EPILOGUE: [u8; 17] = [
    0x48, 0x83, 0xC4, 0x28, 0x5B, 0x5D, 0x5F, 0x5E, 0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41,
    0x5F, 0xC3,
];
const MISS_TAIL_AT: usize = 0x50E_B9C6;
const MISS_TAIL: [u8; 18] = [
    0xC4, 0xC2, 0x08, 0xF3, 0xCE, 0x0F, 0x85, 0x62, 0xFE, 0xFF, 0xFF, 0xFF, 0xC0, 0xE9, 0x37,
    0xFE, 0xFF, 0xFF,
];
const MISS_NEXT_AT: usize = 0x50E_B9D1;
const MISS_NEXT: [u8; 7] = [0xFF, 0xC0, 0xE9, 0x37, 0xFE, 0xFF, 0xFF];

const ANCHORS: [(usize, &[u8]); 7] = [
    (CAP_LOAD_AT, &CAP_LOAD),
    (DEC_CAP_AT, &DEC_CAP),
    (PTR_LOAD_AT, &PTR_LOAD),
    (SETUP_XMM0_AT, &SETUP_XMM0),
    (LOOP_HEAD_AT, &LOOP_HEAD),
    (EPILOGUE_AT, &EPILOGUE),
    (MISS_TAIL_AT, &MISS_TAIL),
];

fn entry_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(64);
    code.extend_from_slice(&[0x48, 0x85, 0xD2, 0x74, 0x00]); // test rdx, rdx; je epilogue
    let je_null = code.len() - 1;
    code.extend_from_slice(&[0x41, 0x83, 0xFA, 0xFF, 0x74, 0x00]); // cmp r10d, -1; je epilogue
    let je_empty = code.len() - 1;
    code.extend_from_slice(&SETUP_XMM0);
    code.extend_from_slice(&absolute_jump(base.wrapping_add(LOOP_HEAD_AT)));
    let epilogue = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(EPILOGUE_AT)));
    code[je_null] = (epilogue - (je_null + 1)) as u8;
    code[je_empty] = (epilogue - (je_empty + 1)) as u8;
    code
}

fn miss_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(64);
    code.extend_from_slice(&[
        0x48, 0x8D, 0x1C, 0xC0, // lea rbx, [rax + rax*8]
        0x48, 0xC1, 0xE3, 0x04, // shl rbx, 4
        0xC5, 0xF9, 0x6F, 0x0C, 0x1A, // vmovdqa xmm1, xmmword ptr [rdx + rbx]
        0xC4, 0xE2, 0x71, 0x08, 0xC9, // vpsignb xmm1, xmm1, xmm1
        0xC5, 0x79, 0xD7, 0xD9, // vpmovmskb r11d, xmm1
        0x45, 0x85, 0xDB, // test r11d, r11d
        0x75, 0x00, // jne epilogue
    ]);
    let jne_epilogue = code.len() - 1;
    code.extend_from_slice(&[0xFF, 0xC0]); // inc eax
    code.extend_from_slice(&absolute_jump(base.wrapping_add(LOOP_HEAD_AT)));
    let epilogue = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(EPILOGUE_AT)));
    code[jne_epilogue] = (epilogue - (jne_epilogue + 1)) as u8;
    code
}

/// # Safety
/// `base..base + size` must be the mapped title image before title threads start.
pub unsafe fn install(hash: &str, base: usize, size: usize) -> bool {
    if hash != crate::RETAIL_BUILD {
        return false;
    }
    for (at, bytes) in ANCHORS {
        // SAFETY: bounds checked inside `holds`.
        if !unsafe { holds(base, size, at, bytes) } {
            tracing::warn!(at = %format_args!("+{at:#x}"), "entity_lookup: site mismatch; left untouched");
            return false;
        }
    }
    let miss = miss_guard_stub(base);
    let entry = entry_guard_stub(base);
    // SAFETY: exact retail bytes verified above; no title thread executes yet.
    if let Err(error) = unsafe { crate::jump_stub(base.wrapping_add(MISS_NEXT_AT), &MISS_NEXT, &miss) } {
        tracing::warn!(%error, "entity_lookup: could not place empty-slot probe guard");
        return false;
    }
    // SAFETY: exact retail bytes verified above; restore MISS_NEXT on failure.
    if let Err(error) = unsafe { crate::jump_stub(base.wrapping_add(SETUP_XMM0_AT), &SETUP_XMM0, &entry) } {
        tracing::warn!(%error, "entity_lookup: could not place empty-table guard, leaving probe guard off");
        let _ = unsafe {
            let mut jmp_bytes = [0u8; 7];
            jmp_bytes.copy_from_slice(std::slice::from_raw_parts(base.wrapping_add(MISS_NEXT_AT) as *const u8, 7));
            crate::patch(base.wrapping_add(MISS_NEXT_AT), &jmp_bytes, &MISS_NEXT)
        };
        return false;
    }
    tracing::info!("entity_lookup: Swiss-table probe guard placed");
    true
}
