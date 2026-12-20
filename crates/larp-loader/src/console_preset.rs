//! Console graphics preset selection (`CSystemSettings_SelectConsolePreset`,
//! ported from PengVIn).
//!
//! At `+0x5b56bd1`, the title selects either the Xbox Series X preset key
//! (`0xBEEFBABE`) or the Series S key (`0xDEADBEEF`) from `presets.zmt`.
//! The archive also carries the PS5 (`0xCAFED00D`) and PS5 Pro (`0xCAFEBABE`)
//! presets; PS5 Pro enables Ultra BVH, RT sun shadows, RT local shadows,
//! RT distant light shadows, High GI, and High alpha shadow quality.
//!
//! Pool 2 and transient/RT pool pages must be enlarged for PS5 Pro before the
//! title starts (`crate::pool_sizes`).

use crate::detour::{DetourError, patch};

/// Retail title build verified for this site.
pub const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// `cmp eax, 2; mov eax, 0xbeefbabe; mov edx, 0xdeadbeef; mov rcx, rdi;
/// mov r8, rsi; cmove edx, eax; mov [rsi+0x6f0], edx`.
const SELECT_RVA: usize = 0x5b5_6bd1;
const SELECT_OLD: [u8; 28] = [
    0x83, 0xf8, 0x02, 0xb8, 0xbe, 0xba, 0xef, 0xbe, 0xba, 0xef, 0xbe, 0xad, 0xde, 0x48, 0x89, 0xf9,
    0x49, 0x89, 0xf0, 0x0f, 0x44, 0xd0, 0x89, 0x96, 0xf0, 0x06, 0x00, 0x00,
];

/// Keys stored in `presets.zmt`.
pub const SERIES_S: u32 = 0xDEAD_BEEF;
pub const SERIES_X: u32 = 0xBEEF_BABE;
pub const PS5: u32 = 0xCAFE_D00D;
pub const PS5_PRO: u32 = 0xCAFE_BABE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsolePreset {
    SeriesS,
    SeriesX,
    Ps5,
    Ps5Pro,
}

impl ConsolePreset {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "series_s" | "seriess" | "xss" | "s" => Some(Self::SeriesS),
            "series_x" | "seriesx" | "xsx" | "x" => Some(Self::SeriesX),
            "ps5" => Some(Self::Ps5),
            "ps5_pro" | "ps5pro" | "pro" => Some(Self::Ps5Pro),
            _ => None,
        }
    }

    pub const fn key(self) -> u32 {
        match self {
            Self::SeriesS => SERIES_S,
            Self::SeriesX => SERIES_X,
            Self::Ps5 => PS5,
            Self::Ps5Pro => PS5_PRO,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::SeriesS => "Xbox Series S",
            Self::SeriesX => "Xbox Series X",
            Self::Ps5 => "PS5",
            Self::Ps5Pro => "PS5 Pro",
        }
    }

    pub const fn needs_larger_pools(self) -> bool {
        matches!(self, Self::Ps5Pro)
    }
}

/// Reads optional `LARP_CONSOLE_PRESET` from the environment.
pub fn requested_from_env() -> Option<ConsolePreset> {
    let raw = std::env::var("LARP_CONSOLE_PRESET").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") || trimmed.eq_ignore_ascii_case("default") {
        return None;
    }
    match ConsolePreset::parse(trimmed) {
        Some(p) => Some(p),
        None => {
            tracing::warn!(value = %trimmed, "console_preset: unrecognized LARP_CONSOLE_PRESET; ignoring");
            None
        }
    }
}

/// Patches `CSystemSettings_SelectConsolePreset` to load `preset` regardless
/// of the spoofed console type.
///
/// # Safety
/// `base..base + size` is the mapped title image and no title thread is running.
pub unsafe fn install(
    blake3_hex: &str,
    base: usize,
    size: usize,
    preset: ConsolePreset,
) -> Result<bool, DetourError> {
    if blake3_hex != BUILD {
        return Ok(false);
    }
    if SELECT_RVA + SELECT_OLD.len() > size {
        return Err(DetourError::OtherCode(base + SELECT_RVA));
    }
    let key = preset.key();
    let mut code = SELECT_OLD;
    code[4..8].copy_from_slice(&key.to_le_bytes());
    code[9..13].copy_from_slice(&key.to_le_bytes());
    // SAFETY: exact 28-byte match verified by `patch` before writing.
    unsafe { patch(base + SELECT_RVA, &SELECT_OLD, &code) }?;
    tracing::info!(
        preset = preset.name(),
        key = format_args!("{key:#x}"),
        rva = format_args!("{SELECT_RVA:#x}"),
        "console_preset: overridden presets.zmt selection"
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_offsets_match_mov_immediates() {
        assert_eq!(&SELECT_OLD[4..8], &SERIES_X.to_le_bytes());
        assert_eq!(&SELECT_OLD[9..13], &SERIES_S.to_le_bytes());
    }

    #[test]
    fn parses_preset_aliases() {
        assert_eq!(ConsolePreset::parse("ps5-pro"), Some(ConsolePreset::Ps5Pro));
        assert_eq!(ConsolePreset::parse("PS5_PRO"), Some(ConsolePreset::Ps5Pro));
        assert_eq!(ConsolePreset::parse("ps5pro"), Some(ConsolePreset::Ps5Pro));
        assert_eq!(ConsolePreset::parse("ps5"), Some(ConsolePreset::Ps5));
        assert_eq!(ConsolePreset::parse("series_x"), Some(ConsolePreset::SeriesX));
        assert_eq!(ConsolePreset::parse("series-s"), Some(ConsolePreset::SeriesS));
        assert_eq!(ConsolePreset::parse("invalid"), None);
        assert!(ConsolePreset::Ps5Pro.needs_larger_pools());
        assert!(!ConsolePreset::SeriesX.needs_larger_pools());
    }
}
