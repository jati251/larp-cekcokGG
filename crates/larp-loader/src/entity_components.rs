//! Null guards on entity inactive component test, ped writhing state, and inherited opacity
//! (retail `1.0.2.1`). Ported from PengVIn `entity_components.rs`.

use crate::site_util::{absolute_jump, holds};

const INACTIVE_AT: usize = 0x69_af23;
const INACTIVE_BYTES: [u8; 7] = [0xf6, 0x40, 0x20, 1, 0x0f, 0x94, 0xc0];
const WRITHE_AT: usize = 0x44f_41a4;
const WRITHE_BYTES: [u8; 11] = [0x8a, 0x80, 0x5d, 0x0e, 0, 0, 0x24, 0x40, 0xc0, 0xe8, 6];
const INHERIT_AT: usize = 0x8_f25b;
const INHERIT_BYTES: [u8; 19] = [
    0x45, 0x84, 0xff, 0x4c, 0x8d, 0xaf, 0xc4, 0, 0, 0, 0x4c, 0x0f, 0x44, 0xe3, 0x49, 0x8b, 0x44, 0x24, 0x28,
];
const LOCAL_AT: usize = 0x8_f2cd;
const LOCAL_BYTES: [u8; 9] = [0x48, 0x85, 0xf6, 0x0f, 0x84, 0xec, 0, 0, 0];

fn component_test(bytes: &[u8], read_len: u8) -> Vec<u8> {
    let mut code = vec![0x48, 0x85, 0xc0, 0x74, read_len];
    code.extend_from_slice(bytes);
    code.push(0xc3);
    code
}

fn opacity(base: usize) -> Vec<u8> {
    let (test, rest) = INHERIT_BYTES.split_at(3);
    let (destination, source) = rest.split_at(7);
    let local = absolute_jump(base + LOCAL_AT);
    let mut code = test.to_vec();
    code.extend_from_slice(source);
    code.extend_from_slice(&[0x48, 0x85, 0xc0, 0x75, local.len() as u8]);
    code.extend_from_slice(&local);
    code.extend_from_slice(destination);
    code.extend_from_slice(&absolute_jump(base + INHERIT_AT + INHERIT_BYTES.len()));
    code
}

/// # Safety
/// `base..base + size` must be the mapped title image before title threads start.
pub unsafe fn install(hash: &str, base: usize, size: usize) -> usize {
    if hash != crate::RETAIL_BUILD {
        return 0;
    }
    let mut installed = 0usize;
    for (at, bytes, read_len, what) in [
        (INACTIVE_AT, &INACTIVE_BYTES[..], 4u8, "inactive component test"),
        (WRITHE_AT, &WRITHE_BYTES[..], 6u8, "ped writhing state"),
    ] {
        if !unsafe { holds(base, size, at, bytes) } {
            tracing::warn!(what, "entity_components: site mismatch; left untouched");
            continue;
        }
        let code = component_test(bytes, read_len);
        if let Err(error) = unsafe { crate::call_stub(base + at, bytes, &code) } {
            tracing::warn!(%error, what, "entity_components: could not install stub");
        } else {
            installed += 1;
        }
    }
    if unsafe { holds(base, size, INHERIT_AT, &INHERIT_BYTES) && holds(base, size, LOCAL_AT, &LOCAL_BYTES) } {
        if let Err(error) = unsafe { crate::jump_stub(base + INHERIT_AT, &INHERIT_BYTES, &opacity(base)) } {
            tracing::warn!(%error, "entity_components: could not guard opacity source");
        } else {
            installed += 1;
        }
    } else {
        tracing::warn!("entity_components: opacity site mismatch; left untouched");
    }
    if installed > 0 {
        tracing::info!(installed, "entity_components: null guards installed");
    }
    installed
}
