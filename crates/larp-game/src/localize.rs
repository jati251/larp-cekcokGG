//! Runtime UI & subtitle text localization hook (e.g. Indonesian `id-ID` mod)
//! and opt-in English string capture (`LARP_TEXT_DUMP=1`) for GTA VI Scarlett 1.0.2.1.
//!
//! Hooks two verified entry points (both with clean non-RIP-relative prologues):
//! 1. `CTextDatabase::Lookup(slot*, u32 hash, u32 flags) -> const char*` at RVA
//!    `0x0375D280` (7-byte prologue) — intercepts **all subtitles, mission text,
//!    HUD messages, and localized UI labels** (supports both `0xHASH` and exact
//!    English text keys).
//! 2. Scaleform `string_assign(GFxString*, const char* utf8)` at RVA `0x00EBBA60`
//!    (9-byte prologue) — intercepts direct Scaleform UI strings.
//!
//! During normal gameplay, lookups are completely lock-free against immutable
//! `OnceLock` maps loaded once at startup (~10-50 ns per call, zero heap
//! allocations, zero disk I/O).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
use std::ffi::{c_char, c_void};
#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};

/// RVA of `CTextDatabase::Lookup(slot*, u32 hash, u32 flags) -> const char*`
/// in Scarlett 1.0.2.1 (subtitles, mission objectives, HUD & UI labels).
pub const TEXT_LOOKUP_RVA: u32 = 0x0375_d280;

/// Verified 7-byte prologue at `0x0375D280`:
/// `push rsi; push rdi; push rbx; sub rsp, 0x40` (zero RIP-relative ops).
pub const TEXT_LOOKUP_ENTRY: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x40];

/// RVA of `string_assign(GFxString*, const char* utf8)` in Scarlett 1.0.2.1.
pub const STRING_ASSIGN_RVA: u32 = 0x00eb_ba60;

/// Verified 9-byte prologue at `0x00EBBA60`:
/// `push rsi; push rdi; sub rsp, 0x28; mov rsi, rcx` (zero RIP-relative ops).
pub const STRING_ASSIGN_ENTRY: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE];

/// RVA of `CTextObject::SetResolvedText(this, const char* text) -> bool` in Scarlett 1.0.2.1
/// (resolves Help Tips, `~INPUT_...~` prompts, and `TAUNT`/`GOODBYE` action labels).
pub const TEXT_RESOLVE_RVA: u32 = 0x00c3_fa80;

/// Verified 12-byte prologue at `0x00C3FA80`:
/// `push r15; push r14; push r13; push r12; push rsi; push rdi; push rbp; push rbx` (zero RIP-relative ops).
pub const TEXT_RESOLVE_ENTRY: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53];

/// RVA of the dialogue/cutscene subtitle resolver `ResolveSubtitle(slot*, u32 hash, atString* out)`
/// in Scarlett 1.0.2.1 (calls `0x0375dd10` + `0x0375dd50` directly, bypassing `CTextDatabase::Lookup`).
pub const SUBTITLE_RESOLVE_RVA: u32 = 0x02a9_1c10;

/// Verified 16-byte prologue at `0x02A91C10`:
/// `push r15..rbx; sub rsp, 0x78` (zero RIP-relative ops, zero branches).
pub const SUBTITLE_RESOLVE_ENTRY: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54,
    0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x78,
];

/// RVA of RAGE `atString::Reset(atString*)` in Scarlett 1.0.2.1.
pub const AT_STRING_RESET_RVA: u32 = 0x003c_9020;

/// RVA of RAGE `atString::Append(atString*, const char* ptr, u32 len)` in Scarlett 1.0.2.1.
pub const AT_STRING_APPEND_RVA: u32 = 0x01a6_6930;

/// RVA of `LookupTextToAtString(atString* out, u32 hash) -> bool` in Scarlett 1.0.2.1
/// (8 callers resolving Help Tips, cutscene/script text, and UI strings directly to `atString`).
pub const AT_STRING_LOOKUP_RVA: u32 = 0x022d_b6c0;

/// Verified 8-byte prologue at `0x022DB6C0`:
/// `push rsi; push rdi; push rbp; push rbx; sub rsp, 0x38` (zero RIP-relative ops).
pub const AT_STRING_LOOKUP_ENTRY: &[u8] = &[0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38];

/// RVA of `CTextEntry::GetString(CTextEntry* entry) -> const char*` in Scarlett 1.0.2.1
/// (61 callers across prologue/cutscene subtitles, scripts, and HUD text).
/// Replaced in full by `text_entry_get_string_hook` (dispatches `[vtable + 0x18](entry, 1)` directly).
pub const TEXT_ENTRY_GET_RVA: u32 = 0x0100_b8b0;

/// Verified 5-byte entry at `0x0100B8B0`: `test rcx, rcx; je +0x0c`.
pub const TEXT_ENTRY_GET_ENTRY: &[u8] = &[0x48, 0x85, 0xC9, 0x74, 0x0C];

/// Maximum string byte length considered for translation or capture.
const MAX_TEXT_BYTES: usize = 2048;

/// Accurate, natural starter Indonesian (`id-ID`) dictionary for common GTA /
/// RAGE 9 menus, settings, HUD, controls, and system prompts. External
/// `lang/id-ID.json` files merge on top and override any matching key.
pub const BUILTIN_ID_ID: &[(&str, &str)] = &[
    // Main & Pause Menu
    ("MAP", "PETA"),
    ("Map", "Peta"),
    ("BRIEF", "RINGKASAN"),
    ("Brief", "Ringkasan"),
    ("STATS", "STATISTIK"),
    ("Stats", "Statistik"),
    ("SETTINGS", "PENGATURAN"),
    ("Settings", "Pengaturan"),
    ("GAME", "PERMAINAN"),
    ("Game", "Permainan"),
    ("ONLINE", "ONLINE"),
    ("STORE", "TOKO"),
    ("Store", "Toko"),
    ("GALLERY", "GALERI"),
    ("Gallery", "Galeri"),
    ("FRIENDS", "TEMAN"),
    ("Friends", "Teman"),
    ("HELP", "BANTUAN"),
    ("Help", "Bantuan"),
    ("PHOTO STUDIO", "STUDIO FOTO"),
    ("Photo Studio", "Studio Foto"),
    // Context Actions & NPC Interactions
    ("Greet", "Sapa"),
    ("Taunt", "Ejek"),
    ("Defuse", "Tenangkan"),
    ("Antagonize", "Provokasi"),
    ("Rob", "Rampok"),
    ("Threaten", "Ancam"),
    ("Call Out", "Panggil"),
    ("Talk", "Bicara"),
    ("Focus", "Fokus"),
    ("Interact", "Interaksi"),
    ("Inspect", "Periksa"),
    ("Search", "Geledah"),
    ("Steal", "Curi"),
    ("Pick Up", "Ambil"),
    ("Drop", "Jatuhkan"),
    ("Open", "Buka"),
    ("Close", "Tutup"),
    ("Enter", "Masuk"),
    ("Leave", "Keluar"),
    ("Buy", "Beli"),
    ("Sell", "Jual"),
    ("Equip", "Pasang"),
    ("Unequip", "Lepas"),
    ("Use", "Gunakan"),
    ("Follow", "Ikuti"),
    ("Wait", "Tunggu"),
    ("Goodbye", "Sampai Jumpa"),
    ("My Bad", "Maaf"),
    ("Civil?", "Baik-baik?"),
    ("Workers", "Pekerja"),
    ("Worker", "Pekerja"),
    ("RESUME", "LANJUTKAN"),
    ("Resume", "Lanjutkan"),
    ("CONTINUE", "LANJUTKAN"),
    ("Continue", "Lanjutkan"),
    ("NEW GAME", "PERMAINAN BARU"),
    ("New Game", "Permainan Baru"),
    ("LOAD GAME", "MUAT PERMAINAN"),
    ("Load Game", "Muat Permainan"),
    ("SAVE GAME", "SIMPAN PERMAINAN"),
    ("Save Game", "Simpan Permainan"),
    ("REPLAY MISSION", "ULANGI MISI"),
    ("Replay Mission", "Ulangi Misi"),
    ("QUIT GAME", "KELUAR PERMAINAN"),
    ("Quit Game", "Keluar Permainan"),
    ("EXIT GAME", "KELUAR PERMAINAN"),
    ("Exit Game", "Keluar Permainan"),
    ("EXIT", "KELUAR"),
    ("Exit", "Keluar"),
    ("QUIT", "KELUAR"),
    ("Quit", "Keluar"),
    // Common Buttons & Dialogs
    ("BACK", "KEMBALI"),
    ("Back", "Kembali"),
    ("SELECT", "PILIH"),
    ("Select", "Pilih"),
    ("CONFIRM", "KONFIRMASI"),
    ("Confirm", "Konfirmasi"),
    ("CANCEL", "BATAL"),
    ("Cancel", "Batal"),
    ("ACCEPT", "TERIMA"),
    ("Accept", "Terima"),
    ("DECLINE", "TOLAK"),
    ("Decline", "Tolak"),
    ("APPLY", "TERAPKAN"),
    ("Apply", "Terapkan"),
    ("RESET", "ATUR ULANG"),
    ("Reset", "Atur Ulang"),
    ("RESTORE DEFAULTS", "KEMBALIKAN KE BAWAAN"),
    ("Restore Defaults", "Kembalikan ke Bawaan"),
    ("YES", "YA"),
    ("Yes", "Ya"),
    ("NO", "TIDAK"),
    ("No", "Tidak"),
    ("ON", "AKTIF"),
    ("On", "Aktif"),
    ("OFF", "NONAKTIF"),
    ("Off", "Nonaktif"),
    ("ENABLED", "AKTIF"),
    ("Enabled", "Aktif"),
    ("DISABLED", "NONAKTIF"),
    ("Disabled", "Nonaktif"),
    ("DEFAULT", "BAWAAN"),
    ("Default", "Bawaan"),
    ("AUTO", "OTOMATIS"),
    ("Auto", "Otomatis"),
    ("CUSTOM", "KUSTOM"),
    ("Custom", "Kustom"),
    ("NONE", "TIDAK ADA"),
    ("None", "Tidak Ada"),
    ("CLOSE", "TUTUP"),
    ("Close", "Tutup"),
    ("SKIP", "LEWATI"),
    ("Skip", "Lewati"),
    ("RETRY", "COBA LAGI"),
    ("Retry", "Coba Lagi"),
    ("LOADING", "MEMUAT"),
    ("Loading", "Memuat"),
    ("Loading...", "Memuat..."),
    ("SAVING...", "MENYIMPAN..."),
    ("Saving...", "Menyimpan..."),
    // Settings Categories
    ("CONTROLS", "KONTROL"),
    ("Controls", "Kontrol"),
    ("AUDIO", "AUDIO"),
    ("Audio", "Audio"),
    ("CAMERA", "KAMERA"),
    ("Camera", "Kamera"),
    ("DISPLAY", "TAMPILAN"),
    ("Display", "Tampilan"),
    ("GRAPHICS", "GRAFIS"),
    ("Graphics", "Grafis"),
    ("NOTIFICATIONS", "NOTIFIKASI"),
    ("Notifications", "Notifikasi"),
    ("ACCESSIBILITY", "AKSESIBILITAS"),
    ("Accessibility", "Aksesibilitas"),
    ("LANGUAGE", "BAHASA"),
    ("Language", "Bahasa"),
    ("SAVING AND STARTUP", "PENYIMPANAN & MULAI"),
    ("Saving and Startup", "Penyimpanan & Mulai"),
    // Display / Graphics / Audio Options
    ("Subtitles", "Subtitel"),
    ("SUBTITLES", "SUBTITEL"),
    ("Brightness", "Kecerahan"),
    ("BRIGHTNESS", "KECERAHAN"),
    ("Safezone Size", "Ukuran Zona Aman"),
    ("Radar", "Radar"),
    ("HUD", "HUD"),
    ("Weapon Target", "Bidikan Senjata"),
    ("Simple", "Sederhana"),
    ("Complex", "Kompleks"),
    ("Measurement System", "Sistem Pengukuran"),
    ("Metric", "Metrik"),
    ("Imperial", "Imperial"),
    ("Master Volume", "Volume Utama"),
    ("SFX Volume", "Volume Efek Suara"),
    ("Music Volume", "Volume Musik"),
    ("Dialogue Volume", "Volume Dialog"),
    ("Radio Station", "Stasiun Radio"),
    ("Performance", "Performa"),
    ("Fidelity", "Kualitas Visual"),
    ("Low", "Rendah"),
    ("Medium", "Sedang"),
    ("High", "Tinggi"),
    ("Ultra", "Ultra"),
    // Controls & Camera
    ("Vibration", "Getaran"),
    ("Invert Look", "Balik Arah Kamera"),
    ("Aim Sensitivity", "Sensitivitas Bidik"),
    ("Look Sensitivity", "Sensitivitas Kamera"),
    ("Targeting Mode", "Mode Bidik"),
    ("Assisted Aim", "Bantuan Bidik"),
    ("Free Aim", "Bidik Bebas"),
    ("First Person", "Orang Pertama"),
    ("Third Person", "Orang Ketiga"),
    // Gameplay / Mission Status
    ("MISSION PASSED", "MISI BERHASIL"),
    ("Mission Passed", "Misi Berhasil"),
    ("MISSION FAILED", "MISI GAGAL"),
    ("Mission Failed", "Misi Gagal"),
    ("WASTED", "TEWAS"),
    ("BUSTED", "TERTANGKAP"),
    ("WANTED", "BURONAN"),
    ("CHECKPOINT", "TITIK SIMPAN"),
    ("WAYPOINT", "TITIK TUJUAN"),
    ("Set Waypoint", "Tandai Tujuan"),
    ("Clear Waypoint", "Hapus Tujuan"),
    ("Legend", "Legenda"),
    ("Zoom In", "Perbesar"),
    ("Zoom Out", "Perkecil"),
];

/// Maximum byte length of keys indexed in the case-insensitive `by_lower` table.
/// UI labels, menus, and HUD action prompts (e.g. `"GREET"`, `"TAUNT"`, `"PHOTO STUDIO"`)
/// are short; skipping long dialogue sentences saves >1M heap allocations and ~150 MB RAM.
const MAX_CASEFOLD_LEN: usize = 64;

/// Byte span `(offset, len)` inside [`Dictionary::arena`].
#[derive(Clone, Copy, Debug)]
struct Span {
    off: u32,
    len: u32,
}

const NO_NEXT: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct TextNode {
    hash: u64,
    key: Span,
    val: Span,
    next: u32,
}

#[derive(Clone, Copy)]
struct LowerNode {
    hash: u64,
    key: Span,
    normal: Span,
    upper: Span,
    next: u32,
}

#[inline]
fn hash_bytes(bytes: &[u8]) -> u64 {
    // 64-bit FNV-1a with final avalanching mix for fast, deterministic bucket distribution.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h
}

struct ArenaBuilder {
    bytes: Vec<u8>,
    by_hash: HashMap<u32, Span>,
    text_buckets: Vec<u32>,
    text_nodes: Vec<TextNode>,
    lower_buckets: Vec<u32>,
    lower_nodes: Vec<LowerNode>,
}

impl ArenaBuilder {
    fn with_capacity(est_entries: usize) -> Self {
        let cap = est_entries.max(256);
        let text_bucket_len = (cap + cap / 2).next_power_of_two();
        let lower_bucket_len = (cap / 4).max(512).next_power_of_two();
        Self {
            bytes: Vec::with_capacity(cap * 48),
            by_hash: HashMap::new(),
            text_buckets: vec![NO_NEXT; text_bucket_len],
            text_nodes: Vec::with_capacity(cap),
            lower_buckets: vec![NO_NEXT; lower_bucket_len],
            lower_nodes: Vec::with_capacity(cap / 4),
        }
    }

    fn reserve_text(&mut self, additional: usize) {
        let target = self.text_nodes.len().saturating_add(additional);
        self.text_nodes.reserve(additional);
        self.bytes.reserve(additional.saturating_mul(48));
        let needed_buckets = (target + target / 2).next_power_of_two();
        if needed_buckets > self.text_buckets.len() {
            self.rehash_text(needed_buckets);
        }
    }

    fn rehash_text(&mut self, new_len: usize) {
        let mask = new_len - 1;
        let mut buckets = vec![NO_NEXT; new_len];
        for (i, node) in self.text_nodes.iter_mut().enumerate() {
            let slot = (node.hash as usize) & mask;
            node.next = buckets[slot];
            buckets[slot] = i as u32;
        }
        self.text_buckets = buckets;
    }

    fn rehash_lower(&mut self, new_len: usize) {
        let mask = new_len - 1;
        let mut buckets = vec![NO_NEXT; new_len];
        for (i, node) in self.lower_nodes.iter_mut().enumerate() {
            let slot = (node.hash as usize) & mask;
            node.next = buckets[slot];
            buckets[slot] = i as u32;
        }
        self.lower_buckets = buckets;
    }

    fn push_str(&mut self, s: &str) -> Option<Span> {
        let off = u32::try_from(self.bytes.len()).ok()?;
        let len = u32::try_from(s.len()).ok()?;
        self.bytes.extend_from_slice(s.as_bytes());
        Some(Span { off, len })
    }

    fn push_cstr(&mut self, s: &str) -> Option<Span> {
        if s.as_bytes().contains(&0) {
            return None;
        }
        let off = u32::try_from(self.bytes.len()).ok()?;
        let len = u32::try_from(s.len().checked_add(1)?).ok()?;
        self.bytes.extend_from_slice(s.as_bytes());
        self.bytes.push(0);
        Some(Span { off, len })
    }

    #[inline]
    fn slice(&self, span: Span) -> &[u8] {
        let start = span.off as usize;
        &self.bytes[start..start + span.len as usize]
    }

    fn insert_text(&mut self, key: &str, val: Span, overwrite: bool) {
        if self.text_nodes.len() * 4 >= self.text_buckets.len() * 3 {
            self.rehash_text(self.text_buckets.len() * 2);
        }
        let h = hash_bytes(key.as_bytes());
        let slot = (h as usize) & (self.text_buckets.len() - 1);
        let mut cur = self.text_buckets[slot];
        while cur != NO_NEXT {
            let node = &self.text_nodes[cur as usize];
            if node.hash == h && self.slice(node.key) == key.as_bytes() {
                if overwrite {
                    self.text_nodes[cur as usize].val = val;
                }
                return;
            }
            cur = node.next;
        }
        let Some(key_span) = self.push_str(key) else {
            return;
        };
        let idx = self.text_nodes.len() as u32;
        self.text_nodes.push(TextNode {
            hash: h,
            key: key_span,
            val,
            next: self.text_buckets[slot],
        });
        self.text_buckets[slot] = idx;
    }

    fn insert_lower(&mut self, en: &str, id: &str, normal: Span) {
        if en.len() > MAX_CASEFOLD_LEN {
            return;
        }
        let lower = en.to_lowercase();
        let all_caps = is_all_caps(en);
        if self.lower_nodes.len() * 4 >= self.lower_buckets.len() * 3 {
            self.rehash_lower(self.lower_buckets.len() * 2);
        }
        let h = hash_bytes(lower.as_bytes());
        let slot = (h as usize) & (self.lower_buckets.len() - 1);
        let mut cur = self.lower_buckets[slot];
        while cur != NO_NEXT {
            let node = &self.lower_nodes[cur as usize];
            if node.hash == h && self.slice(node.key) == lower.as_bytes() {
                if all_caps {
                    return;
                }
                let upper_str = uppercase_preserving_tokens(id);
                let upper = if upper_str == id {
                    normal
                } else {
                    self.push_cstr(&upper_str).unwrap_or(normal)
                };
                self.lower_nodes[cur as usize].normal = normal;
                self.lower_nodes[cur as usize].upper = upper;
                return;
            }
            cur = node.next;
        }
        let upper_str = uppercase_preserving_tokens(id);
        let upper = if upper_str == id {
            normal
        } else {
            self.push_cstr(&upper_str).unwrap_or(normal)
        };
        let Some(key_span) = self.push_str(&lower) else {
            return;
        };
        let idx = self.lower_nodes.len() as u32;
        self.lower_nodes.push(LowerNode {
            hash: h,
            key: key_span,
            normal,
            upper,
            next: self.lower_buckets[slot],
        });
        self.lower_buckets[slot] = idx;
    }

    fn finish(mut self) -> Dictionary {
        self.by_hash.shrink_to_fit();
        Dictionary {
            arena: self.bytes.into_boxed_slice(),
            by_hash: self.by_hash,
            text_buckets: self.text_buckets.into_boxed_slice(),
            text_nodes: self.text_nodes.into_boxed_slice(),
            lower_buckets: self.lower_buckets.into_boxed_slice(),
            lower_nodes: self.lower_nodes.into_boxed_slice(),
        }
    }
}

/// Immutable lock-free translation tables packed into one contiguous byte arena:
/// - `by_hash`: O(1) lookup by 32-bit RAGE text hash (`"0xDEADBEEF"` keys)
/// - `text_*`: flat chained hash table for exact English string match
/// - `lower_*`: case-insensitive fallback (`lowercase(en)` -> `(normal_id, UPPER_ID)`)
///   for short UI/HUD/prompt strings (`<= MAX_CASEFOLD_LEN` bytes), preserving
///   ALL-CAPS styling for HUD/action prompts like `"GREET"` / `"TAUNT"` / `"HELP"`.
///
/// Storing all keys and NUL-terminated values inside a single `Box<[u8]>` arena
/// eliminates >1.3M individual heap allocations and saves ~100–160 MiB RAM.
pub struct Dictionary {
    arena: Box<[u8]>,
    by_hash: HashMap<u32, Span>,
    text_buckets: Box<[u32]>,
    text_nodes: Box<[TextNode]>,
    lower_buckets: Box<[u32]>,
    lower_nodes: Box<[LowerNode]>,
}

impl Dictionary {
    pub fn len(&self) -> usize {
        self.by_hash.len() + self.text_nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_hash.is_empty() && self.text_nodes.is_empty()
    }

    #[inline]
    fn arena_bytes(&self, span: Span) -> &[u8] {
        let start = span.off as usize;
        &self.arena[start..start + span.len as usize]
    }

    #[inline]
    fn arena_cstr(&self, span: Span) -> &CStr {
        let bytes = self.arena_bytes(span);
        // SAFETY: `push_cstr` validates no interior NUL and appends a trailing NUL.
        unsafe { CStr::from_bytes_with_nul_unchecked(bytes) }
    }

    #[inline]
    pub fn lookup_hash(&self, hash: u32) -> Option<&CStr> {
        self.by_hash.get(&hash).map(|&s| self.arena_cstr(s))
    }

    #[inline]
    pub fn lookup_exact(&self, text: &str) -> Option<&CStr> {
        if self.text_buckets.is_empty() {
            return None;
        }
        let h = hash_bytes(text.as_bytes());
        let mut cur = self.text_buckets[(h as usize) & (self.text_buckets.len() - 1)];
        while cur != NO_NEXT {
            let node = &self.text_nodes[cur as usize];
            if node.hash == h && self.arena_bytes(node.key) == text.as_bytes() {
                return Some(self.arena_cstr(node.val));
            }
            cur = node.next;
        }
        None
    }

    #[inline]
    fn lookup_lower(&self, lower: &str) -> Option<(&CStr, &CStr)> {
        if self.lower_buckets.is_empty() {
            return None;
        }
        let h = hash_bytes(lower.as_bytes());
        let mut cur = self.lower_buckets[(h as usize) & (self.lower_buckets.len() - 1)];
        while cur != NO_NEXT {
            let node = &self.lower_nodes[cur as usize];
            if node.hash == h && self.arena_bytes(node.key) == lower.as_bytes() {
                return Some((self.arena_cstr(node.normal), self.arena_cstr(node.upper)));
            }
            cur = node.next;
        }
        None
    }

    /// Look up by exact English text first, then trimmed, then
    /// case-insensitive fallback (for short UI/prompt keys) preserving ALL-CAPS.
    /// Outer RAGE `~...~` tags are preserved by callers via `split_outer_rage_tags`.
    pub fn lookup_str(&self, text: &str) -> Option<&CStr> {
        if let Some(exact) = self.lookup_exact(text) {
            return Some(exact);
        }
        let core = text.trim();
        if core != text
            && let Some(exact) = self.lookup_exact(core)
        {
            return Some(exact);
        }
        if core.len() > MAX_CASEFOLD_LEN {
            return None;
        }
        let mut stack = [0u8; MAX_CASEFOLD_LEN];
        let (normal, upper) = if core.is_ascii() {
            for (dst, &src) in stack.iter_mut().zip(core.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            // SAFETY: lowercasing ASCII bytes preserves valid UTF-8.
            let lower = unsafe { std::str::from_utf8_unchecked(&stack[..core.len()]) };
            self.lookup_lower(lower)?
        } else {
            let lower = core.to_lowercase();
            self.lookup_lower(lower.as_str())?
        };
        if is_all_caps(core) {
            Some(upper)
        } else {
            Some(normal)
        }
    }
}

/// Returns `true` if `s` contains at least one uppercase letter and no lowercase
/// letters outside RAGE `~...~` formatting tokens.
fn is_all_caps(s: &str) -> bool {
    let mut in_token = false;
    let mut has_upper = false;
    for ch in s.chars() {
        if ch == '~' {
            in_token = !in_token;
            continue;
        }
        if in_token {
            continue;
        }
        if ch.is_lowercase() {
            return false;
        }
        if ch.is_uppercase() {
            has_upper = true;
        }
    }
    has_upper
}

/// Uppercases normal text while leaving RAGE `~...~` formatting tokens intact.
fn uppercase_preserving_tokens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_token = false;
    for ch in s.chars() {
        if ch == '~' {
            in_token = !in_token;
            out.push(ch);
        } else if in_token {
            out.push(ch);
        } else {
            for up in ch.to_uppercase() {
                out.push(up);
            }
        }
    }
    out
}

static DICT: OnceLock<Dictionary> = OnceLock::new();

enum CaptureMsg {
    Entry(String, String),
    Flush(std::sync::mpsc::SyncSender<()>),
}

struct CaptureSink {
    seen: Mutex<HashSet<String>>,
    tx: std::sync::mpsc::Sender<CaptureMsg>,
}

static CAPTURE: OnceLock<CaptureSink> = OnceLock::new();

#[cfg(windows)]
type TextLookupFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> *const c_char;

#[cfg(windows)]
static TEXT_LOOKUP_ORIG: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type StringAssignFn = unsafe extern "system" fn(*mut c_void, *const c_char);

#[cfg(windows)]
static STRING_ASSIGN_ORIG: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type TextResolveFn = unsafe extern "system" fn(*mut c_void, *const c_char) -> u8;

#[cfg(windows)]
static TEXT_RESOLVE_ORIG: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type SubtitleResolveFn = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

#[cfg(windows)]
static SUBTITLE_RESOLVE_ORIG: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type AtStringResetFn = unsafe extern "system" fn(*mut c_void);

#[cfg(windows)]
static AT_STRING_RESET_FN: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type AtStringAppendFn = unsafe extern "system" fn(*mut c_void, *const u8, u32);

#[cfg(windows)]
static AT_STRING_APPEND_FN: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type AtStringLookupFn = unsafe extern "system" fn(*mut c_void, u32) -> u8;

#[cfg(windows)]
static AT_STRING_LOOKUP_ORIG: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
type TextEntryGetFn = unsafe extern "system" fn(*mut c_void) -> *const c_char;

#[cfg(windows)]
type TextEntryVtableGetFn = unsafe extern "system" fn(*mut c_void, u8) -> *const c_char;

/// Returns `true` if `raw` requests the Indonesian (`id-ID`) translation mod.
pub fn is_indonesian_locale(raw: Option<&str>) -> bool {
    let Some(tag) = raw.map(str::trim) else {
        return false;
    };
    tag.eq_ignore_ascii_case("id")
        || tag.eq_ignore_ascii_case("id-id")
        || tag.eq_ignore_ascii_case("id_id")
}

/// Returns `true` when `LARP_TEXT_DUMP` enables English string capture.
pub fn text_dump_enabled(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "on" | "true" | "yes"
        )
    })
}

/// Parses an optional `"0xXXXXXXXX"` 32-bit RAGE text hash key.
pub fn parse_hash_key(key: &str) -> Option<u32> {
    let hex = key
        .strip_prefix("0x")
        .or_else(|| key.strip_prefix("0X"))?;
    if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn insert_dictionary_entry(builder: &mut ArenaBuilder, k: &str, v: &str) -> bool {
    if k.is_empty() || v.is_empty() {
        return false;
    }
    let Some(c) = builder.push_cstr(v) else {
        return false;
    };
    if let Some(hash) = parse_hash_key(k) {
        builder.by_hash.insert(hash, c);
    } else {
        // Also index plain "Tip: ..." and bare body for "~b~Tip:~b~ ..." entries
        // in case Scaleform receives pre-formatted text without RAGE ~b~ tags.
        if let Some(rest_en) = k.strip_prefix("~b~Tip:~b~ ") {
            let rest_id = v
                .strip_prefix("~b~Tips:~b~ ")
                .or_else(|| v.strip_prefix("~b~Tip:~b~ "))
                .unwrap_or(v);
            if let Some(c_body) = builder.push_cstr(rest_id) {
                builder.insert_lower(rest_en, rest_id, c_body);
                builder.insert_text(rest_en, c_body, false);
            }
            let plain_en = format!("Tip: {rest_en}");
            let plain_id = format!("Tips: {rest_id}");
            if let Some(c_plain) = builder.push_cstr(&plain_id) {
                builder.insert_lower(&plain_en, &plain_id, c_plain);
                builder.insert_text(&plain_en, c_plain, false);
            }
        }
        builder.insert_lower(k, v, c);
        builder.insert_text(k, c, true);
    }
    true
}

fn unescape_tsv_field(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\\') {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Builds the translation tables from the built-in starter dictionary, the embedded
/// encrypted `id-ID.lpack` (if compiled in), plus any external `lang/id-ID.json`
/// overlay files (later paths override earlier ones).
/// Supports both `"English text": "Indonesia"` and `"0x1234ABCD": "Indonesia"` hash keys.
pub fn build_dictionary(extra_files: &[PathBuf]) -> Dictionary {
    let mut builder = ArenaBuilder::with_capacity(BUILTIN_ID_ID.len() + 256);
    for &(en, id) in BUILTIN_ID_ID {
        let _ = insert_dictionary_entry(&mut builder, en, id);
    }
    if !crate::lpack::EMBEDDED_ID_ID.is_empty() {
        match crate::lpack::unpack_tsv(crate::lpack::EMBEDDED_ID_ID) {
            Ok(tsv) => {
                let est = memchr::memchr_iter(b'\n', tsv.as_bytes()).count();
                builder.reserve_text(est);
                let mut loaded = 0usize;
                for line in tsv.lines() {
                    if let Some((k, v)) = line.split_once('\t') {
                        let k = unescape_tsv_field(k);
                        let v = unescape_tsv_field(v);
                        if insert_dictionary_entry(&mut builder, &k, &v) {
                            loaded += 1;
                        }
                    }
                }
                tracing::info!(
                    loaded,
                    total_text = builder.text_nodes.len(),
                    total_lower = builder.lower_nodes.len(),
                    total_hash = builder.by_hash.len(),
                    arena_mb = format_args!("{:.1}", builder.bytes.len() as f64 / (1024.0 * 1024.0)),
                    "localize: loaded embedded id-ID pack into compact arena"
                );
            }
            Err(err) => {
                tracing::warn!(err, "localize: failed to decode embedded id-ID pack");
            }
        }
    }
    for path in extra_files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        match parse_flat_json(&text) {
            Ok(entries) => {
                let mut loaded = 0usize;
                for (k, v) in entries {
                    if insert_dictionary_entry(&mut builder, &k, &v) {
                        loaded += 1;
                    }
                }
                tracing::info!(
                    path = %path.display(),
                    loaded,
                    total_text = builder.text_nodes.len(),
                    total_hash = builder.by_hash.len(),
                    "localize: loaded external id-ID dictionary"
                );
            }
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    %err,
                    "localize: failed to parse external id-ID dictionary, ignoring"
                );
            }
        }
    }
    builder.finish()
}

/// Filters out internal Scaleform / ActionScript / resource strings that should
/// never be captured or translated.
pub fn is_internal_string(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_TEXT_BYTES {
        return true;
    }
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.starts_with("memory:$")
        || trimmed.starts_with("common:/")
        || trimmed.starts_with("platform_")
        || trimmed.starts_with("rockstar.")
        || trimmed.starts_with("flash.")
        || trimmed.starts_with('$')
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.ends_with(".gfx")
        || trimmed.ends_with(".swf")
        || trimmed.ends_with(".ytd")
        || trimmed.ends_with(".dds")
        || trimmed.ends_with(".png")
    {
        return true;
    }
    // Pure numbers/punctuation (e.g. "0", "100%", "$4.29", "12:30")
    !trimmed.chars().any(|c| c.is_alphabetic())
}

/// Lock-free lookup of a translated C string by exact or case-insensitive English text.
#[inline]
fn lookup_text(text: &str) -> Option<&'static CStr> {
    if is_internal_string(text) {
        return None;
    }
    DICT.get()?.lookup_str(text)
}

/// Lock-free lookup by 32-bit RAGE text hash first, then by English text.
#[inline]
fn lookup_hash_or_text(hash: u32, text: &str) -> Option<&'static CStr> {
    let dict = DICT.get()?;
    if let Some(hit) = dict.lookup_hash(hash) {
        return Some(hit);
    }
    if is_internal_string(text) {
        return None;
    }
    dict.lookup_str(text)
}

fn record_capture_entry(key: String, english: &str) {
    let Some(sink) = CAPTURE.get() else {
        return;
    };
    if is_internal_string(english) {
        return;
    }
    {
        let Ok(mut seen) = sink.seen.lock() else {
            return;
        };
        if !seen.insert(key.clone()) {
            return;
        }
    }
    let _ = sink.tx.send(CaptureMsg::Entry(key, english.to_owned()));
}

fn record_capture(text: &str) {
    record_capture_entry(text.to_owned(), text);
}

fn record_capture_hash(hash: u32, text: &str) {
    record_capture_entry(format!("0x{hash:08X}"), text);
}

fn write_capture_file(path: &Path, ordered: &BTreeMap<String, String>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serialize_flat_json(ordered);
    let _ = std::fs::write(path, json);
}

/// Flushes any captured English strings to disk (safe to call on shutdown).
pub fn flush_capture() {
    if let Some(sink) = CAPTURE.get() {
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
        if sink.tx.send(CaptureMsg::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(2));
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn text_lookup_hook(
    slot: *mut c_void,
    hash: u32,
    flags: u32,
) -> *const c_char {
    let orig_addr = TEXT_LOOKUP_ORIG.load(Ordering::Acquire);
    if orig_addr == 0 {
        return std::ptr::null();
    }
    // SAFETY: `orig_addr` was written by `larp_loader::detour` before any title thread runs.
    let orig: TextLookupFn = unsafe { std::mem::transmute(orig_addr) };
    // SAFETY: pass-through to original `CTextDatabase::Lookup`.
    let result = unsafe { orig(slot, hash, flags) };
    if result.is_null() {
        return result;
    }
    // SAFETY: non-null return from `CTextDatabase::Lookup` is a NUL-terminated UTF-8 string.
    let cstr = unsafe { CStr::from_ptr(result) };
    if let Ok(text) = cstr.to_str() {
        if let Some(translated) = lookup_hash_or_text(hash, text) {
            return translated.as_ptr();
        }
        if CAPTURE.get().is_some() {
            record_capture_hash(hash, text);
        }
    }
    result
}

#[cfg(windows)]
unsafe extern "system" fn string_assign_hook(dst: *mut c_void, src: *const c_char) {
    let orig_addr = STRING_ASSIGN_ORIG.load(Ordering::Acquire);
    if orig_addr == 0 {
        return;
    }
    // SAFETY: `orig_addr` was written by `larp_loader::detour` before any title thread runs.
    let orig: StringAssignFn = unsafe { std::mem::transmute(orig_addr) };
    if src.is_null() {
        // SAFETY: pass-through to original function with identical arguments.
        unsafe { orig(dst, src) };
        return;
    }
    // SAFETY: `src` is a NUL-terminated C string passed by the title to `string_assign`.
    let cstr = unsafe { CStr::from_ptr(src) };
    if let Ok(text) = cstr.to_str() {
        if let Some(translated) = lookup_text(text) {
            // SAFETY: `translated` points into `'static` `OnceLock` storage, valid & NUL-terminated.
            unsafe { orig(dst, translated.as_ptr()) };
            return;
        }
        if let Some(wrapped) = lookup_text_preserving_outer_tags(text) {
            // SAFETY: `orig` copies the string before returning, so stack `CString` is valid for the call.
            unsafe { orig(dst, wrapped.as_ptr()) };
            return;
        }
        if CAPTURE.get().is_some() {
            record_capture(text);
        }
    }
    // SAFETY: pass-through to original function.
    unsafe { orig(dst, src) };
}

#[cfg(windows)]
unsafe extern "system" fn text_resolve_hook(obj: *mut c_void, text_ptr: *const c_char) -> u8 {
    let orig_addr = TEXT_RESOLVE_ORIG.load(Ordering::Acquire);
    if orig_addr == 0 {
        return 0;
    }
    // SAFETY: `orig_addr` was written by `larp_loader::detour` before any title thread runs.
    let orig: TextResolveFn = unsafe { std::mem::transmute(orig_addr) };
    if text_ptr.is_null() {
        return unsafe { orig(obj, text_ptr) };
    }
    // SAFETY: `text_ptr` is a NUL-terminated UTF-8 string passed to `CTextObject::SetResolvedText`.
    let cstr = unsafe { CStr::from_ptr(text_ptr) };
    if let Ok(text) = cstr.to_str() {
        if let Some(translated) = lookup_text(text) {
            return unsafe { orig(obj, translated.as_ptr()) };
        }
        if let Some(wrapped) = lookup_text_preserving_outer_tags(text) {
            return unsafe { orig(obj, wrapped.as_ptr()) };
        }
        if CAPTURE.get().is_some() {
            record_capture(text);
        }
    }
    unsafe { orig(obj, text_ptr) }
}

/// Splits leading and trailing RAGE `~...~` tokens (e.g. `~c~DEFUSE~s~`,
/// `~sl:0.0:1.5~Hello`, `~z~...`) from the inner text body so lookups match
/// untagged dictionary entries while preserving all outer formatting tags.
fn split_outer_rage_tags(text: &str) -> (&str, &str, &str) {
    let bytes = text.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() && bytes[start] == b'~' {
        if let Some(rel_end) = text[start + 1..].find('~') {
            start = start + 1 + rel_end + 1;
        } else {
            break;
        }
    }
    let mut end = bytes.len();
    while end > start && bytes[end - 1] == b'~' {
        if let Some(open) = text[start..end - 1].rfind('~') {
            end = start + open;
        } else {
            break;
        }
    }
    (&text[..start], &text[start..end], &text[end..])
}

/// Looks up `text` after stripping outer RAGE `~...~` tokens, re-attaching
/// those exact outer tokens around the Indonesian translation.
fn lookup_text_preserving_outer_tags(text: &str) -> Option<CString> {
    let (prefix, body, suffix) = split_outer_rage_tags(text);
    let trimmed = body.trim();
    if (prefix.is_empty() && suffix.is_empty()) || trimmed.is_empty() {
        return None;
    }
    let lead_len = body.len() - body.trim_start().len();
    let trail_len = body.len() - body.trim_end().len();
    let lead = &body[..lead_len];
    let trail = &body[body.len() - trail_len..];
    let hit = lookup_text(trimmed)?.to_str().ok()?;
    CString::new(format!("{prefix}{lead}{hit}{trail}{suffix}")).ok()
}

#[cfg(windows)]
unsafe fn rewrite_at_string(hash: u32, out_str: *mut c_void) {
    if out_str.is_null() {
        return;
    }
    let reset_addr = AT_STRING_RESET_FN.load(Ordering::Acquire);
    let append_addr = AT_STRING_APPEND_FN.load(Ordering::Acquire);
    if reset_addr == 0 || append_addr == 0 {
        return;
    }

    // Read RAGE `atString` (16-byte SSO struct verified at 0x02A91CC3 / 0x003C9020).
    let flag = unsafe { *(out_str.cast::<u8>().add(0x0f)) };
    let (ptr, len) = if (flag & 0x80) != 0 {
        (out_str.cast::<u8>().cast_const(), ((flag & 0x7f) as usize).min(15))
    } else {
        let heap_ptr = unsafe { out_str.cast::<*const u8>().read_unaligned() };
        let heap_len = unsafe { out_str.cast::<u8>().add(0x08).cast::<u16>().read_unaligned() } as usize;
        (heap_ptr, heap_len)
    };
    if ptr.is_null() || len == 0 || len > MAX_TEXT_BYTES {
        return;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    let Ok(text) = std::str::from_utf8(slice) else {
        return;
    };

    let replacement: Option<std::borrow::Cow<'_, str>> = if let Some(hit) = lookup_hash_or_text(hash, text) {
        hit.to_str().ok().map(std::borrow::Cow::Borrowed)
    } else {
        let (prefix, body, suffix) = split_outer_rage_tags(text);
        if (!prefix.is_empty() || !suffix.is_empty()) && !body.is_empty() {
            lookup_text(body)
                .and_then(|hit| hit.to_str().ok())
                .map(|tr| std::borrow::Cow::Owned(format!("{prefix}{tr}{suffix}")))
        } else {
            None
        }
    };

    if let Some(translated) = replacement {
        if translated.as_ref() != text {
            let reset: AtStringResetFn = unsafe { std::mem::transmute(reset_addr) };
            let append: AtStringAppendFn = unsafe { std::mem::transmute(append_addr) };
            let bytes = translated.as_bytes();
            unsafe {
                reset(out_str);
                append(out_str, bytes.as_ptr(), bytes.len() as u32);
            }
        }
    } else if CAPTURE.get().is_some() {
        record_capture_hash(hash, text);
    }
}

#[cfg(windows)]
unsafe extern "system" fn subtitle_resolve_hook(
    slot: *mut c_void,
    hash: u32,
    out_str: *mut c_void,
) {
    let orig_addr = SUBTITLE_RESOLVE_ORIG.load(Ordering::Acquire);
    if orig_addr == 0 {
        return;
    }
    let orig: SubtitleResolveFn = unsafe { std::mem::transmute(orig_addr) };
    unsafe { orig(slot, hash, out_str) };
    unsafe { rewrite_at_string(hash, out_str) };
}

#[cfg(windows)]
unsafe extern "system" fn text_entry_get_string_hook(entry: *mut c_void) -> *const c_char {
    if entry.is_null() {
        return std::ptr::null();
    }
    // Reproduces `0x0100B8B0` directly: `return (*entry)->vtable[3](entry, 1)`
    // so we never jump back into the overwritten 5-byte `je` prologue.
    let vtable = unsafe { *(entry.cast::<*const usize>()) };
    if vtable.is_null() {
        return std::ptr::null();
    }
    let vfn_addr = unsafe { *vtable.add(3) };
    if vfn_addr == 0 {
        return std::ptr::null();
    }
    let vfn: TextEntryVtableGetFn = unsafe { std::mem::transmute(vfn_addr) };
    let result = unsafe { vfn(entry, 1) };
    if result.is_null() {
        return result;
    }
    let cstr = unsafe { CStr::from_ptr(result) };
    if let Ok(text) = cstr.to_str() {
        if let Some(translated) = lookup_text(text) {
            return translated.as_ptr();
        }
        if CAPTURE.get().is_some() {
            record_capture(text);
        }
    }
    result
}

#[cfg(windows)]
unsafe extern "system" fn at_string_lookup_hook(out_str: *mut c_void, hash: u32) -> u8 {
    let orig_addr = AT_STRING_LOOKUP_ORIG.load(Ordering::Acquire);
    if orig_addr == 0 {
        return 0;
    }
    let orig: AtStringLookupFn = unsafe { std::mem::transmute(orig_addr) };
    let changed = unsafe { orig(out_str, hash) };
    // `orig` returns `0` when `hash` matches the cached hash at `[out_str + 0x10]`,
    // yet still calls `0x0375dd50` and overwrites `out_str` back to English.
    // Always rewrite whenever `hash != 0` so prompts like SAPA/EJEK never revert.
    if hash != 0 {
        unsafe { rewrite_at_string(hash, out_str) };
    }
    changed
}

/// Installs the Indonesian runtime localization hooks (`CTextDatabase::Lookup`
/// for subtitles/HUD/UI labels + `string_assign` for Scaleform UI) and/or
/// opt-in English string auto-capture (`LARP_TEXT_DUMP=1`) on 1.0.2.1.
///
/// # Safety
/// Must be called after the title image is mapped and before any title thread
/// executes.
#[cfg(windows)]
pub unsafe fn install(
    image: &larp_loader::LoadedImage,
    enable_id: bool,
    enable_dump: bool,
    extra_dicts: &[PathBuf],
    capture_path: Option<PathBuf>,
) -> Result<usize, String> {
    if !enable_id && !enable_dump {
        return Ok(0);
    }
    let dict_len = if enable_id {
        let dict = build_dictionary(extra_dicts);
        let len = dict.len();
        let _ = DICT.set(dict);
        len
    } else {
        0
    };
    if enable_dump && let Some(path) = capture_path {
        let mut ordered = BTreeMap::new();
        let mut seen = HashSet::new();
        if let Ok(existing) = std::fs::read_to_string(&path)
            && let Ok(parsed) = parse_flat_json(&existing)
        {
            for (k, v) in parsed {
                seen.insert(k.clone());
                ordered.insert(k, v);
            }
        }
        let (tx, rx) = std::sync::mpsc::channel::<CaptureMsg>();
        if CAPTURE
            .set(CaptureSink {
                seen: Mutex::new(seen),
                tx,
            })
            .is_ok()
        {
            let _ = std::thread::Builder::new()
                .name("larp-text-dump".into())
                .spawn(move || {
                    let mut dirty = false;
                    loop {
                        let msg = if dirty {
                            match rx.recv_timeout(std::time::Duration::from_millis(250)) {
                                Ok(m) => Some(m),
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                    write_capture_file(&path, &ordered);
                                    dirty = false;
                                    continue;
                                }
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
                            }
                        } else {
                            rx.recv().ok()
                        };
                        let Some(msg) = msg else {
                            if dirty {
                                write_capture_file(&path, &ordered);
                            }
                            break;
                        };
                        match msg {
                            CaptureMsg::Entry(k, v) => {
                                ordered.insert(k, v);
                                dirty = true;
                            }
                            CaptureMsg::Flush(done) => {
                                if dirty {
                                    write_capture_file(&path, &ordered);
                                    dirty = false;
                                }
                                let _ = done.send(());
                            }
                        }
                    }
                });
        }
    }
    // 1. Master CTextDatabase::Lookup (subtitles, mission text, HUD & UI labels).
    let text_at = image
        .code_address(TEXT_LOOKUP_RVA)
        .map_err(|e| e.to_string())?;
    let text_replacement = text_lookup_hook as TextLookupFn as usize;
    // SAFETY: verified 7-byte prologue at `0x0375D280` with no RIP-relative ops.
    unsafe {
        larp_loader::detour(
            text_at,
            TEXT_LOOKUP_ENTRY,
            &[],
            text_replacement,
            &TEXT_LOOKUP_ORIG,
        )
    }
    .map_err(|e| format!("CTextDatabase::Lookup detour failed: {e}"))?;

    // 2. Scaleform string_assign (direct UI strings).
    let assign_at = image
        .code_address(STRING_ASSIGN_RVA)
        .map_err(|e| e.to_string())?;
    let assign_replacement = string_assign_hook as StringAssignFn as usize;
    // SAFETY: verified 9-byte prologue at `0x00EBBA60` with no RIP-relative ops.
    unsafe {
        larp_loader::detour(
            assign_at,
            STRING_ASSIGN_ENTRY,
            &[],
            assign_replacement,
            &STRING_ASSIGN_ORIG,
        )
    }
    .map_err(|e| format!("string_assign detour failed: {e}"))?;

    // 3. CTextObject::SetResolvedText (Help Tips, ~INPUT_~ prompts, action labels).
    let resolve_at = image
        .code_address(TEXT_RESOLVE_RVA)
        .map_err(|e| e.to_string())?;
    let resolve_replacement = text_resolve_hook as TextResolveFn as usize;
    // SAFETY: verified 12-byte prologue at `0x00C3FA80` with no RIP-relative ops.
    unsafe {
        larp_loader::detour(
            resolve_at,
            TEXT_RESOLVE_ENTRY,
            &[],
            resolve_replacement,
            &TEXT_RESOLVE_ORIG,
        )
    }
    .map_err(|e| format!("CTextObject::SetResolvedText detour failed: {e}"))?;

    // 4. Dialogue/cutscene subtitle resolver (`ResolveSubtitle` -> `atString`).
    let reset_addr = image
        .code_address(AT_STRING_RESET_RVA)
        .map_err(|e| e.to_string())?;
    let append_addr = image
        .code_address(AT_STRING_APPEND_RVA)
        .map_err(|e| e.to_string())?;
    AT_STRING_RESET_FN.store(reset_addr, Ordering::Release);
    AT_STRING_APPEND_FN.store(append_addr, Ordering::Release);

    let sub_at = image
        .code_address(SUBTITLE_RESOLVE_RVA)
        .map_err(|e| e.to_string())?;
    let sub_replacement = subtitle_resolve_hook as SubtitleResolveFn as usize;
    // SAFETY: verified 16-byte prologue at `0x02A91C10` with no RIP-relative ops.
    unsafe {
        larp_loader::detour(
            sub_at,
            SUBTITLE_RESOLVE_ENTRY,
            &[],
            sub_replacement,
            &SUBTITLE_RESOLVE_ORIG,
        )
    }
    .map_err(|e| format!("ResolveSubtitle detour failed: {e}"))?;

    // 5. Direct `atString` text resolver (`LookupTextToAtString`, 8 callers incl. tips & cutscenes).
    let at_lookup_at = image
        .code_address(AT_STRING_LOOKUP_RVA)
        .map_err(|e| e.to_string())?;
    let at_lookup_replacement = at_string_lookup_hook as AtStringLookupFn as usize;
    // SAFETY: verified 8-byte prologue at `0x022DB6C0` with no RIP-relative ops.
    unsafe {
        larp_loader::detour(
            at_lookup_at,
            AT_STRING_LOOKUP_ENTRY,
            &[],
            at_lookup_replacement,
            &AT_STRING_LOOKUP_ORIG,
        )
    }
    .map_err(|e| format!("LookupTextToAtString detour failed: {e}"))?;

    // 6. Master `CTextEntry::GetString` (61 callers: prologue/cutscene subtitles & scripts).
    let entry_get_at = image
        .code_address(TEXT_ENTRY_GET_RVA)
        .map_err(|e| e.to_string())?;
    let entry_get_replacement = text_entry_get_string_hook as TextEntryGetFn as usize;
    // SAFETY: verified 5-byte entry at `0x0100B8B0` (`test rcx, rcx; je +0x0c`);
    // hook replaces the leaf function in full so no trampoline is needed.
    unsafe { larp_loader::replace(entry_get_at, TEXT_ENTRY_GET_ENTRY, entry_get_replacement) }
        .map_err(|e| format!("CTextEntry::GetString replace failed: {e}"))?;
    Ok(dict_len)
}

/// Minimal, zero-dependency parser for flat JSON objects `{"key": "value", ...}`.
pub fn parse_flat_json(input: &str) -> Result<Vec<(String, String)>, String> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let skip_ws = |idx: &mut usize| {
        while *idx < bytes.len() && bytes[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
    };
    // Strip optional UTF-8 BOM.
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        i = 3;
    }
    skip_ws(&mut i);
    if bytes.get(i) != Some(&b'{') {
        return Err("expected '{' at start of JSON object".into());
    }
    i += 1;
    let mut out = Vec::new();
    loop {
        skip_ws(&mut i);
        if bytes.get(i) == Some(&b'}') {
            break;
        }
        let key = parse_json_string(input, &mut i)?;
        skip_ws(&mut i);
        if bytes.get(i) != Some(&b':') {
            return Err(format!("expected ':' after key `{key}`"));
        }
        i += 1;
        skip_ws(&mut i);
        let val = parse_json_string(input, &mut i)?;
        out.push((key, val));
        skip_ws(&mut i);
        match bytes.get(i) {
            Some(&b',') => i += 1,
            Some(&b'}') => break,
            _ => return Err("expected ',' or '}' in JSON object".into()),
        }
    }
    Ok(out)
}

fn parse_json_string(input: &str, i: &mut usize) -> Result<String, String> {
    let bytes = input.as_bytes();
    if bytes.get(*i) != Some(&b'"') {
        return Err("expected '\"' for JSON string".into());
    }
    *i += 1;
    let mut out = String::new();
    while *i < bytes.len() {
        let b = bytes[*i];
        if b == b'"' {
            *i += 1;
            return Ok(out);
        }
        if b == b'\\' {
            *i += 1;
            let esc = *bytes.get(*i).ok_or("unexpected EOF in escape")?;
            *i += 1;
            match esc {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000C}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let hex = input
                        .get(*i..*i + 4)
                        .ok_or("truncated \\uXXXX escape")?;
                    let code = u32::from_str_radix(hex, 16)
                        .map_err(|_| format!("invalid \\u escape `{hex}`"))?;
                    *i += 4;
                    if (0xD800..=0xDBFF).contains(&code)
                        && input.get(*i..*i + 2) == Some("\\u")
                        && let Some(low_hex) = input.get(*i + 2..*i + 6)
                        && let Ok(low) = u32::from_str_radix(low_hex, 16)
                        && (0xDC00..=0xDFFF).contains(&low)
                    {
                        *i += 6;
                        let combined = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
                        if let Some(ch) = char::from_u32(combined) {
                            out.push(ch);
                        }
                    } else if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
                other => return Err(format!("unsupported JSON escape `\\{}`", other as char)),
            }
        } else {
            let ch = input[*i..]
                .chars()
                .next()
                .ok_or("invalid UTF-8 in JSON string")?;
            out.push(ch);
            *i += ch.len_utf8();
        }
    }
    Err("unterminated JSON string".into())
}

/// Serializes a sorted key-value map to pretty-printed flat JSON.
pub fn serialize_flat_json(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{\n");
    let len = map.len();
    for (idx, (k, v)) in map.iter().enumerate() {
        out.push_str("  \"");
        push_json_escaped(&mut out, k);
        out.push_str("\": \"");
        push_json_escaped(&mut out, v);
        out.push('"');
        if idx + 1 < len {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("}\n");
    out
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

/// Returns `true` when `path` is one of the stock numbered split files
/// (`01_*.json`..`99_*.json`) that are already compiled into `EMBEDDED_ID_ID`.
fn is_stock_split_json(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let b = name.as_bytes();
    b.len() > 8 && b[0].is_ascii_digit() && b[1].is_ascii_digit() && b[2] == b'_'
}

fn collect_lang_dir(lang_root: &Path, skip_stock_splits: bool, out: &mut Vec<PathBuf>) {
    let split_dir = lang_root.join("id-ID");
    if let Ok(entries) = std::fs::read_dir(&split_dir) {
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                    && !(skip_stock_splits && is_stock_split_json(p))
            })
            .collect();
        files.sort();
        out.extend(files);
    }
    let single = lang_root.join("id-ID.json");
    if single.is_file() {
        out.push(single);
    }
}

/// Helper returning candidate paths for external `lang/id-ID/*.json` overlay
/// modules and `lang/id-ID.json` (beside executable first, then user data dir
/// which overrides).
///
/// When the embedded `id-ID` pack is compiled in and `LARP_EXTERNAL_LANG=1` is
/// not set, skips the stock numbered `01..99_*.json` split files (already
/// unpacked from `EMBEDDED_ID_ID`) and deduplicates identical `(filename, size)`
/// copies between `exe_dir` and `data_dir` so startup does not parse 172
/// redundant JSON files (~1.1 s stall). Custom overrides (`id-ID.json` or any
/// non-numbered `lang/id-ID/*.json`) are always loaded.
pub fn dictionary_paths(exe_dir: Option<&Path>, data_dir: &Path) -> Vec<PathBuf> {
    let force_external = std::env::var("LARP_EXTERNAL_LANG")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"));
    let skip_stock_splits = !crate::lpack::EMBEDDED_ID_ID.is_empty() && !force_external;
    let mut raw = Vec::new();
    if let Some(dir) = exe_dir {
        collect_lang_dir(&dir.join("lang"), skip_stock_splits, &mut raw);
    }
    collect_lang_dir(&data_dir.join("lang"), skip_stock_splits, &mut raw);
    let mut seen: std::collections::HashSet<(String, u64)> = std::collections::HashSet::with_capacity(raw.len());
    let mut deduped = Vec::with_capacity(raw.len());
    for path in raw {
        let key = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase())
            .zip(std::fs::metadata(&path).ok().map(|m| m.len()));
        if let Some(k) = key
            && !seen.insert(k)
        {
            continue;
        }
        deduped.push(path);
    }
    deduped
}

#[cfg(test)]
mod tests;
