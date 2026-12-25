//! Bounds, generation, null, and sentinel guards for the physics CCD pair-list worker pass
//! (`+0x573_7D0 -> +0x51C_3480 -> +0x2FE_AC0`, retail `1.0.2.1`). Ported from PengVIn
//! `ccd_pair_lookup.rs`.

use crate::site_util::{absolute_jump, holds};

const PH_LEVEL_RVA: usize = 0xABB_F348;

const WALKER_ADVANCE_AT: usize = 0x573_81C;
const WALKER_ADVANCE: [u8; 7] = [0x89, 0xC1, 0x44, 0x29, 0xF1, 0x76, 0x16];
const WALKER_LOOP_AT: usize = 0x573_823;
const WALKER_LOOP: [u8; 22] = [
    0x0F, 0xB7, 0xD5, 0x48, 0x8D, 0x14, 0xD2, 0xC1, 0xE2, 0x04, 0xFF, 0xC9, 0x0F, 0xB7, 0x6C, 0x13,
    0x4E, 0x75, 0xED, 0x41, 0x89, 0xC6,
];
const WALKER_CALL_AT: usize = 0x573_839;
const WALKER_CALL: [u8; 21] = [
    0x0F, 0xB7, 0xC5, 0x48, 0x89, 0xF2, 0x48, 0x8D, 0x0C, 0xC0, 0xC1, 0xE1, 0x04, 0x48, 0x01, 0xD9,
    0xE8, 0x32, 0xFC, 0xC4, 0x04,
];
const WALKER_EPILOGUE_AT: usize = 0x573_86C;
const WALKER_EPILOGUE: [u8; 11] = [
    0x48, 0x83, 0xC4, 0x20, 0x5B, 0x5D, 0x5F, 0x5E, 0x41, 0x5E, 0xC3,
];

const CCD_HEAD_AT: usize = 0x2FE_B2D;
const CCD_HEAD: [u8; 27] = [
    0x49, 0x89, 0xD2, 0x8B, 0x41, 0x04, 0x48, 0x8B, 0x15, 0x0E, 0x08, 0x8C, 0x0A, 0x4C, 0x89, 0x84,
    0x24, 0xA8, 0x00, 0x00, 0x00, 0x49, 0x89, 0xCE, 0x4C, 0x89, 0xCB,
];
const CCD_LOOKUP_1_AT: usize = 0x2FE_B48;
const CCD_LOOKUP_1: [u8; 6] = [0x0F, 0xB7, 0xC8, 0x41, 0x89, 0xC0];
const CCD_FLAG_TEST_AT: usize = 0x2FE_BA5;
const CCD_FLAG_TEST: [u8; 11] = [
    0x41, 0xF6, 0x46, 0x68, 0x04, 0x0F, 0x84, 0xB7, 0x05, 0x00, 0x00,
];
const CCD_CONT_AT: usize = 0x2FE_BB0;
const CCD_CONT: [u8; 11] = [
    0x41, 0x0F, 0xB7, 0x76, 0x5C, 0x81, 0xFE, 0xFF, 0xFF, 0x00, 0x00,
];
const CCD_EXIT_ZERO_AT: usize = 0x2FF_164;
const CCD_EXIT_ZERO: [u8; 12] = [
    0x45, 0x31, 0xE4, 0xC5, 0xF8, 0x28, 0xB4, 0x24, 0x10, 0x04, 0x00, 0x00,
];

const PROCESS_CALL_CCD_AT: usize = 0x51C_34D7;
const PROCESS_CALL_CCD: [u8; 5] = [0xE8, 0xE4, 0xB5, 0x13, 0xFB];
const PROCESS_LOOKUP_AT: usize = 0x51C_34DC;
const PROCESS_LOOKUP: [u8; 6] = [0x8B, 0x56, 0x04, 0x48, 0x89, 0xF1];
const PROCESS_LEVEL_LOAD_AT: usize = 0x51C_34E2;
const PROCESS_LEVEL_LOAD: [u8; 7] = [0x48, 0x8B, 0x35, 0x5F, 0xBE, 0x9F, 0x05];
const PROCESS_FAULT_SITE_AT: usize = 0x51C_350A;
const PROCESS_FAULT_SITE: [u8; 38] = [
    0x44, 0x0F, 0xB7, 0x09, 0x41, 0xC1, 0xE1, 0x04, 0x4A, 0x8B, 0x14, 0x0A, 0x80, 0xBA, 0x56, 0x01,
    0x00, 0x00, 0x03, 0x74, 0x26, 0x41, 0x80, 0xB8, 0x56, 0x01, 0x00, 0x00, 0x03, 0x75, 0x21, 0x48,
    0x8B, 0x52, 0x20, 0x41, 0xB0, 0x01,
];
const PROCESS_CLEAR_CALL_AT: usize = 0x51C_3534;
const PROCESS_CLEAR_CALL: [u8; 17] = [
    0xE8, 0x17, 0x01, 0x00, 0x00, 0x90, 0x48, 0x81, 0xC4, 0xB0, 0x00, 0x00, 0x00, 0x5B, 0x5F, 0x5E,
    0xC3,
];
const PROCESS_EPILOGUE_AT: usize = 0x51C_3539;
const PROCESS_HIT_CONT_AT: usize = 0x51C_3556;
const PROCESS_HIT_CONT: [u8; 13] = [
    0x48, 0x85, 0xD2, 0x41, 0x0F, 0x95, 0xC1, 0x45, 0x20, 0xC8, 0x83, 0xF8, 0x01,
];
const PROCESS_TAIL_IDX_AT: usize = 0x51C_3608;
const PROCESS_TAIL_IDX: [u8; 5] = [0x0F, 0xB7, 0xC1, 0x89, 0xCA];
const PROCESS_TAIL_TABLE_AT: usize = 0x51C_360D;
const PROCESS_TAIL_TABLE: [u8; 15] = [
    0x48, 0x8B, 0x4E, 0x28, 0xC1, 0xEA, 0x10, 0xC1, 0xE0, 0x04, 0x66, 0x39, 0x54, 0x01, 0x08,
];

const ANCHORS: [(usize, &[u8]); 17] = [
    (WALKER_ADVANCE_AT, &WALKER_ADVANCE),
    (WALKER_LOOP_AT, &WALKER_LOOP),
    (WALKER_CALL_AT, &WALKER_CALL),
    (WALKER_EPILOGUE_AT, &WALKER_EPILOGUE),
    (CCD_HEAD_AT, &CCD_HEAD),
    (CCD_LOOKUP_1_AT, &CCD_LOOKUP_1),
    (CCD_FLAG_TEST_AT, &CCD_FLAG_TEST),
    (CCD_CONT_AT, &CCD_CONT),
    (CCD_EXIT_ZERO_AT, &CCD_EXIT_ZERO),
    (PROCESS_CALL_CCD_AT, &PROCESS_CALL_CCD),
    (PROCESS_LOOKUP_AT, &PROCESS_LOOKUP),
    (PROCESS_LEVEL_LOAD_AT, &PROCESS_LEVEL_LOAD),
    (PROCESS_FAULT_SITE_AT, &PROCESS_FAULT_SITE),
    (PROCESS_CLEAR_CALL_AT, &PROCESS_CLEAR_CALL),
    (PROCESS_HIT_CONT_AT, &PROCESS_HIT_CONT),
    (PROCESS_TAIL_IDX_AT, &PROCESS_TAIL_IDX),
    (PROCESS_TAIL_TABLE_AT, &PROCESS_TAIL_TABLE),
];

fn patch_rel8(code: &mut [u8], pos: usize, target: usize) {
    let rel = isize::try_from(target)
        .expect("target fits isize")
        .checked_sub(isize::try_from(pos + 1).expect("pos fits isize"))
        .expect("rel8 diff fits isize");
    code[pos] = i8::try_from(rel).expect("rel8 in range") as u8;
}

fn patch_rel32(code: &mut [u8], pos: usize, target: usize) {
    let rel = isize::try_from(target)
        .expect("target fits isize")
        .checked_sub(isize::try_from(pos + 4).expect("pos fits isize"))
        .expect("rel32 diff fits isize");
    code[pos..pos + 4].copy_from_slice(&i32::try_from(rel).expect("rel32 in range").to_le_bytes());
}

fn walker_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(80);
    code.extend_from_slice(&[0x66, 0x85, 0xED, 0x74, 0x00]); // test bp, bp; je epilogue
    let je_ep1 = code.len() - 1;
    code.extend_from_slice(&[0x89, 0xC1, 0x44, 0x29, 0xF1, 0x76, 0x00]); // mov ecx, eax; sub ecx, r14d; jbe done
    let jbe_done = code.len() - 1;
    let loop_top = code.len();
    code.extend_from_slice(&[
        0x0F, 0xB7, 0xD5, 0x48, 0x8D, 0x14, 0xD2, 0xC1, 0xE2, 0x04, 0x0F, 0xB7, 0x6C, 0x13, 0x4E,
    ]);
    code.extend_from_slice(&[0x66, 0x85, 0xED, 0x74, 0x00]); // test bp, bp; je epilogue
    let je_ep2 = code.len() - 1;
    code.extend_from_slice(&[0xFF, 0xC9, 0x75, 0x00]); // dec ecx; jne loop_top
    let jne_loop = code.len() - 1;
    code.extend_from_slice(&[0x41, 0x89, 0xC6]);
    let done = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(WALKER_CALL_AT)));
    let epilogue = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(WALKER_EPILOGUE_AT)));
    patch_rel8(&mut code, je_ep1, epilogue);
    patch_rel8(&mut code, jbe_done, done);
    patch_rel8(&mut code, je_ep2, epilogue);
    patch_rel8(&mut code, jne_loop, loop_top);
    code
}

fn ccd_lookup_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(200);
    let mut to_zero = Vec::new();
    let emit_jcc_zero = |code: &mut Vec<u8>, to_zero: &mut Vec<usize>, op: [u8; 2]| {
        code.extend_from_slice(&op);
        to_zero.push(code.len());
        code.extend_from_slice(&[0; 4]);
    };

    code.extend_from_slice(&[0x41, 0xF6, 0x46, 0x68, 0x04]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x84]);
    code.extend_from_slice(&[0x48, 0x85, 0xD2]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x84]);
    code.extend_from_slice(&[0x44, 0x8B, 0x4A, 0x24, 0x4C, 0x8B, 0x5A, 0x28, 0x4D, 0x85, 0xDB]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x84]);

    code.extend_from_slice(&[0x0F, 0xB7, 0xC8, 0x44, 0x39, 0xC9]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x83]);
    code.extend_from_slice(&[
        0x41, 0x89, 0xC0, 0x41, 0xC1, 0xE8, 0x10, 0xC1, 0xE1, 0x04, 0x66, 0x45, 0x39, 0x44, 0x0B, 0x08,
    ]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x85]);
    code.extend_from_slice(&[0x4D, 0x8B, 0x3C, 0x0B, 0x4D, 0x85, 0xFF]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x84]);

    code.extend_from_slice(&[0x41, 0x8B, 0x16, 0x0F, 0xB7, 0xCA, 0x44, 0x39, 0xC9]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x83]);
    code.extend_from_slice(&[
        0xC1, 0xEA, 0x10, 0xC1, 0xE1, 0x04, 0x66, 0x41, 0x39, 0x54, 0x0B, 0x08,
    ]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x85]);
    code.extend_from_slice(&[0x4D, 0x8B, 0x2C, 0x0B, 0x4D, 0x85, 0xED]);
    emit_jcc_zero(&mut code, &mut to_zero, [0x0F, 0x84]);

    code.extend_from_slice(&[
        0x45, 0x31, 0xE4,
        0x4C, 0x89, 0x94, 0x24, 0xF0, 0x00, 0x00, 0x00,
        0x4C, 0x89, 0xAC, 0x24, 0x88, 0x00, 0x00, 0x00,
        0x4C, 0x89, 0xBC, 0x24, 0x90, 0x00, 0x00, 0x00,
    ]);
    code.extend_from_slice(&absolute_jump(base.wrapping_add(CCD_CONT_AT)));
    let exit_zero = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(CCD_EXIT_ZERO_AT)));
    for pos in to_zero {
        patch_rel32(&mut code, pos, exit_zero);
    }
    code
}

fn process_lookup_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(256);
    let mut to_epilogue = Vec::new();
    let emit_jcc_ep = |code: &mut Vec<u8>, to_epilogue: &mut Vec<usize>, op: [u8; 2]| {
        code.extend_from_slice(&op);
        to_epilogue.push(code.len());
        code.extend_from_slice(&[0; 4]);
    };

    code.extend_from_slice(&[0x48, 0x89, 0xF1, 0x85, 0xC0, 0x0F, 0x84, 0, 0, 0, 0]);
    let je_clear = code.len() - 4;

    code.extend_from_slice(&[0x48, 0xBE]);
    code.extend_from_slice(&(base.wrapping_add(PH_LEVEL_RVA) as u64).to_le_bytes());
    code.extend_from_slice(&[0x48, 0x8B, 0x36, 0x48, 0x85, 0xF6]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x84]);
    code.extend_from_slice(&[0x44, 0x8B, 0x56, 0x24, 0x4C, 0x8B, 0x5E, 0x28, 0x4D, 0x85, 0xDB]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x84]);

    code.extend_from_slice(&[0x8B, 0x51, 0x04, 0x44, 0x0F, 0xB7, 0xC2, 0x45, 0x39, 0xD0]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x83]);
    code.extend_from_slice(&[
        0x41, 0x89, 0xD1, 0x41, 0xC1, 0xE9, 0x10, 0x41, 0xC1, 0xE0, 0x04,
        0x66, 0x47, 0x39, 0x4C, 0x03, 0x08,
    ]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x85]);
    code.extend_from_slice(&[0x4F, 0x8B, 0x04, 0x03, 0x4D, 0x85, 0xC0]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x84]);

    code.extend_from_slice(&[0x44, 0x8B, 0x09, 0x41, 0x0F, 0xB7, 0xD1, 0x44, 0x39, 0xD2]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x83]);
    code.extend_from_slice(&[
        0x41, 0xC1, 0xE9, 0x10, 0xC1, 0xE2, 0x04, 0x66, 0x45, 0x39, 0x4C, 0x13, 0x08,
    ]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x85]);
    code.extend_from_slice(&[0x49, 0x8B, 0x14, 0x13, 0x48, 0x85, 0xD2]);
    emit_jcc_ep(&mut code, &mut to_epilogue, [0x0F, 0x84]);

    code.extend_from_slice(&[0x80, 0xBA, 0x56, 0x01, 0x00, 0x00, 0x03, 0x74, 0x00]);
    let je_inst0 = code.len() - 1;
    code.extend_from_slice(&[0x41, 0x80, 0xB8, 0x56, 0x01, 0x00, 0x00, 0x03, 0x75, 0x00]);
    let jne_none = code.len() - 1;
    code.extend_from_slice(&[0x48, 0x8B, 0x52, 0x20, 0x41, 0xB0, 0x01, 0xEB, 0x00]);
    let jmp_hit1 = code.len() - 1;

    let inst0_fixed = code.len();
    code.extend_from_slice(&[0x49, 0x8B, 0x50, 0x20, 0x41, 0xB0, 0x01, 0xEB, 0x00]);
    let jmp_hit2 = code.len() - 1;

    let no_fixed = code.len();
    code.extend_from_slice(&[0x45, 0x31, 0xC0, 0x31, 0xD2]);

    let hit_cont = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(PROCESS_HIT_CONT_AT)));
    let call_clear = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(PROCESS_CLEAR_CALL_AT)));
    let epilogue = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(PROCESS_EPILOGUE_AT)));

    patch_rel32(&mut code, je_clear, call_clear);
    for pos in to_epilogue {
        patch_rel32(&mut code, pos, epilogue);
    }
    patch_rel8(&mut code, je_inst0, inst0_fixed);
    patch_rel8(&mut code, jne_none, no_fixed);
    patch_rel8(&mut code, jmp_hit1, hit_cont);
    patch_rel8(&mut code, jmp_hit2, hit_cont);
    code
}

fn process_tail_guard_stub(base: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(48);
    code.extend_from_slice(&[0x0F, 0xB7, 0xC1, 0x89, 0xCA, 0x3B, 0x46, 0x24, 0x73, 0x00]);
    let jae_ep = code.len() - 1;
    code.extend_from_slice(&absolute_jump(base.wrapping_add(PROCESS_TAIL_TABLE_AT)));
    let epilogue = code.len();
    code.extend_from_slice(&absolute_jump(base.wrapping_add(PROCESS_EPILOGUE_AT)));
    patch_rel8(&mut code, jae_ep, epilogue);
    code
}

/// # Safety
/// `base..base + size` must be the mapped title image before title threads start.
pub unsafe fn install(hash: &str, base: usize, size: usize) -> bool {
    if hash != crate::RETAIL_BUILD {
        return false;
    }
    for (at, expected) in ANCHORS {
        if !unsafe { holds(base, size, at, expected) } {
            tracing::warn!(at = %format_args!("+{at:#x}"), "ccd_pair_lookup: site mismatch; left untouched");
            return false;
        }
    }
    let sites: [(usize, &[u8], Vec<u8>); 4] = [
        (WALKER_ADVANCE_AT, &WALKER_ADVANCE, walker_guard_stub(base)),
        (CCD_LOOKUP_1_AT, &CCD_LOOKUP_1, ccd_lookup_guard_stub(base)),
        (PROCESS_LOOKUP_AT, &PROCESS_LOOKUP, process_lookup_guard_stub(base)),
        (PROCESS_TAIL_IDX_AT, &PROCESS_TAIL_IDX, process_tail_guard_stub(base)),
    ];
    for (rva, displaced, stub) in &sites {
        if let Err(error) = unsafe { crate::jump_stub(base.wrapping_add(*rva), displaced, stub) } {
            tracing::warn!(%error, rva = %format_args!("+{rva:#x}"), "ccd_pair_lookup: could not place stub");
            return false;
        }
    }
    tracing::info!("ccd_pair_lookup: physics CCD pair-list and handle lookup guards placed");
    true
}
