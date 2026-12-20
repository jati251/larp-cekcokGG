//! Pool 2 and transient (RT pool) page budget enlargement for high graphics
//! presets such as PS5 Pro (ported from PengVIn).
//!
//! Stock Xbox Series S / X budgets:
//! - Pool 2: 1,277 MiB (Series S) / 2,199 MiB (Series X)
//! - Transient pages (64 KiB each): 297 MiB (`0x1290`) / 710 MiB (`0x2c60`)
//!
//! PS5 Pro (`Ultra BVH` + RT sun/local shadows) requires ~3,840 MiB Pool 2
//! and ~896 MiB (`0x3800` pages) of transient RT pool pages. Because the
//! stock static page array at `+0x75eaee0` only holds `0x2c60` qwords, this
//! module relocates its four RIP-relative users to a fresh `near_data` array
//! before raising the transient page count past `0x2c60`.

use crate::detour::{DetourError, near_data, patch};

/// Retail title build verified for these sites.
pub const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

const MIB: u64 = 1 << 20;

pub const PS5_PRO_POOL_2_MB: u64 = 3840;
pub const PS5_PRO_TRANSIENT_MB: u64 = 896;

const POOL_2_S_RVA: usize = 0x618_6268;
const POOL_2_S_OLD: [u8; 8] = [0x00, 0x00, 0xd0, 0x4f, 0, 0, 0, 0];
const POOL_2_X_RVA: usize = 0x618_62b8;
const POOL_2_X_OLD: [u8; 8] = [0x00, 0x00, 0x70, 0x89, 0, 0, 0, 0];

const TRANSIENT_RVA: usize = 0x1d4_88ac;
const TRANSIENT_OLD: [u8; 10] = [0xb8, 0x90, 0x12, 0x00, 0x00, 0xbe, 0x60, 0x2c, 0x00, 0x00];

const PAGE_ARRAY_RVA: usize = 0x75e_aee0;
const PAGE_ARRAY_USERS: [usize; 4] = [0x247_3fa4, 0x247_407c, 0x247_40ef, 0x5eb_2790];
const STOCK_PAGES: usize = 0x2c60;

fn rel32(target: usize, next_ip: usize) -> Result<[u8; 4], DetourError> {
    let diff = target as i64 - next_ip as i64;
    let disp = i32::try_from(diff).map_err(|_| DetourError::Reach(target))?;
    Ok(disp.to_le_bytes())
}

fn transient_code(mb: u64) -> [u8; 10] {
    let pages = u32::try_from(mb * 16).expect("transient pages fit in u32");
    let mut code = [0u8; 10];
    code[0] = 0xb8; // mov eax, pages (Series S)
    code[1..5].copy_from_slice(&pages.to_le_bytes());
    code[5] = 0xbe; // mov esi, pages (Series X)
    code[6..10].copy_from_slice(&pages.to_le_bytes());
    code
}

/// Enlarges Pool 2 to `pool_2_mb` (clamped to `< 4096 MiB` for the stock 32-bit
/// offset allocator) and transient pages to `transient_mb` (relocating the
/// static page array at `+0x75eaee0` if still stock).
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(
    blake3_hex: &str,
    base: usize,
    size: usize,
    pool_2_mb: u64,
    transient_mb: u64,
) -> bool {
    if blake3_hex != BUILD {
        return false;
    }
    let pool_2_mb = pool_2_mb.min(4095);
    let pool_2_bytes = (pool_2_mb * MIB).to_le_bytes();

    let mut ok = true;
    for (label, rva, old) in [
        ("Series S pool 2", POOL_2_S_RVA, POOL_2_S_OLD),
        ("Series X pool 2", POOL_2_X_RVA, POOL_2_X_OLD),
    ] {
        if rva + 8 > size {
            tracing::warn!(label, "pool_sizes: RVA out of range");
            ok = false;
            continue;
        }
        // SAFETY: data word checked before writing, before any title thread runs.
        let cur = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, 8) };
        let cur_val = u64::from_le_bytes(cur.try_into().unwrap());
        if cur_val >= pool_2_mb * MIB {
            tracing::debug!(label, cur_mb = cur_val / MIB, "pool_sizes: already large enough");
            continue;
        }
        if cur != old {
            tracing::info!(label, cur_mb = cur_val / MIB, "pool_sizes: already customized; skipping");
            continue;
        }
        if let Err(err) = unsafe { patch(base + rva, &old, &pool_2_bytes) } {
            tracing::warn!(label, %err, "pool_sizes: failed to patch Pool 2");
            ok = false;
        } else {
            tracing::info!(label, pool_2_mb, "pool_sizes: enlarged Pool 2");
        }
    }

    let pages = (transient_mb * 16) as usize;
    if TRANSIENT_RVA + TRANSIENT_OLD.len() > size {
        return false;
    }
    // SAFETY: mapped image, checked above.
    let cur_transient =
        unsafe { std::slice::from_raw_parts((base + TRANSIENT_RVA) as *const u8, TRANSIENT_OLD.len()) };
    if cur_transient == TRANSIENT_OLD {
        let mut can_grow = pages <= STOCK_PAGES;
        if !can_grow {
            // Check whether all 4 RIP-relative operands still point at stock PAGE_ARRAY_RVA.
            let stock_users = PAGE_ARRAY_USERS.iter().all(|&rva| {
                if rva + 4 > size {
                    return false;
                }
                let Ok(expect) = rel32(PAGE_ARRAY_RVA, rva + 4) else {
                    return false;
                };
                // SAFETY: bounds checked above.
                let cur = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, 4) };
                cur == expect
            });
            if stock_users {
                let bytes = pages * 8;
                match near_data(base + PAGE_ARRAY_USERS[0], bytes) {
                    Ok(arr) => {
                        let mut relocated = true;
                        for &rva in &PAGE_ARRAY_USERS {
                            let Ok(old) = rel32(PAGE_ARRAY_RVA, rva + 4) else {
                                relocated = false;
                                break;
                            };
                            let Ok(new) = rel32(arr, base + rva + 4) else {
                                relocated = false;
                                break;
                            };
                            // SAFETY: RIP-relative displacement checked above, before title runs.
                            if let Err(err) = unsafe { patch(base + rva, &old, &new) } {
                                tracing::warn!(rva = format_args!("{rva:#x}"), %err, "pool_sizes: page array relocation failed");
                                relocated = false;
                                break;
                            }
                        }
                        can_grow = relocated;
                    }
                    Err(err) => {
                        tracing::warn!(%err, "pool_sizes: no near memory for relocated transient page array");
                    }
                }
            } else {
                tracing::info!("pool_sizes: transient page array already relocated or unrecognized; skipping transient growth");
            }
        }
        if can_grow {
            let new_code = transient_code(transient_mb);
            // SAFETY: exact 10-byte match verified before writing.
            if let Err(err) = unsafe { patch(base + TRANSIENT_RVA, &TRANSIENT_OLD, &new_code) } {
                tracing::warn!(%err, "pool_sizes: transient page count patch failed");
                ok = false;
            } else {
                tracing::info!(transient_mb, pages, "pool_sizes: enlarged transient RT page pool");
            }
        }
    } else {
        tracing::info!("pool_sizes: transient page site already patched; leaving as is");
    }

    ok
}

/// Applies the PS5 Pro preset memory budgets (`3,840 MiB` Pool 2, `896 MiB` transient pages).
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install_ps5_pro(blake3_hex: &str, base: usize, size: usize) -> bool {
    // SAFETY: forwarded caller contract.
    unsafe { install(blake3_hex, base, size, PS5_PRO_POOL_2_MB, PS5_PRO_TRANSIENT_MB) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_pool_constants_match_encoding() {
        assert_eq!((2199u64 * MIB).to_le_bytes(), POOL_2_X_OLD);
        assert_eq!((1277u64 * MIB).to_le_bytes(), POOL_2_S_OLD);
        assert_eq!(transient_code(PS5_PRO_TRANSIENT_MB)[1..5], (0x3800u32).to_le_bytes());
        assert_eq!(transient_code(PS5_PRO_TRANSIENT_MB)[6..10], (0x3800u32).to_le_bytes());
    }
}
