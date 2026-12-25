//! Persist original translations by verified per-profile output when possible.
//! Otherwise use the complete translator source and settings fingerprint.
//! Both paths include variant, per-program rules, strips and container.
//! Manifest framework adapted from ka1qux / Clancy. VSH5 stays key-bound.

use larp_shader::emit::{
    self,
    key::{self, Covered, Expected, Manifest},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::sync::{Once, OnceLock};

use larp_pipeline::{Cache, CacheKey};
use larp_shader::emit::{HostShader, StaticSampler, Strips, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

static CACHE: ShaderCache = ShaderCache::new();

struct ShaderCache {
    disk: OnceLock<Opened>,
    canaries: Canaries,
    hits: AtomicU64,
    misses: AtomicU64,
    store_failures: AtomicU64,
    warn_open: Once,
    warn_write: Once,
}

impl ShaderCache {
    const fn new() -> Self {
        Self {
            disk: OnceLock::new(),
            canaries: Canaries::new(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            store_failures: AtomicU64::new(0),
            warn_open: Once::new(),
            warn_write: Once::new(),
        }
    }

    fn open(&self, dir: PathBuf) {
        match Cache::open(dir.clone()) {
            Ok(cache) => {
                let _ = self.disk.set(Opened {
                    cache,
                    root: dir,
                    trusts: Mutex::new(Vec::new()),
                });
            }
            Err(e) => self.warn_open.call_once(|| {
                self.store_failures.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    error = %e,
                    "shader cache: cannot be opened, every shader is translated afresh"
                );
            }),
        }
    }
}

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    CACHE.open(dir);
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (
        CACHE.hits.load(Ordering::Relaxed),
        CACHE.misses.load(Ordering::Relaxed),
    )
}

/// Failed shader publications since startup, plus one if a requested cache
/// could not be opened. Running without requesting a cache is not a failure.
pub fn store_failures() -> u64 {
    CACHE.store_failures.load(Ordering::Relaxed)
}

/// Resolve the same adapter, wave width and heap limits as Play before
/// computing any persistent shader keys, including for Fast preparation.
fn cache_hardware() -> Result<&'static crate::host::Host, &'static str> {
    let host = crate::host::offline_host()?;
    crate::descriptor::host::probe_view_limit();
    Ok(host)
}

/// Fast skips pipeline checks but still needs the hardware translation settings.
pub fn prepare_host_for_cache() -> Result<(), &'static str> {
    cache_hardware().map(|_| ())
}

// Offline preparation owns the process. Only a successful software device
// selection isolates later cache lookups. The environment alone is not
// sufficient since Fast and Play always use hardware.
static OFFLINE_WARP: OnceLock<()> = OnceLock::new();

pub(crate) fn offline_warp() -> bool {
    OFFLINE_WARP.get().is_some()
}

/// Offline pipeline compilation must use the same adapter and translation
/// settings as gameplay, including on hybrid laptops. WARP remains an
/// explicit option for offline validation only.
pub fn pipeline_host() -> Result<larp_shader::emit::host::Host, String> {
    if std::env::var_os("LARP_WARP").is_some_and(|v| v == "1") {
        let device = larp_shader::emit::host::Host::new()?;
        let _ = OFFLINE_WARP.set(());
        return Ok(device);
    }
    let host = cache_hardware()?;
    // SAFETY: the offline creator synchronously submits the supplied
    // descriptor to its own device, just like the runtime creator.
    Ok(unsafe {
        larp_shader::emit::host::Host::with_creator(
            host.device.clone(),
            crate::pipeline::host::compiler_guard::offline,
        )
    })
}

/// Translates `container` through the disk shader cache using the exact same
/// cache key as `larp run`.
pub fn warm_container(container: &[u8]) -> Result<HostShader, String> {
    let hex = blake3::hash(container).to_hex();
    if replacement_abi(container, &hex[..16], None) {
        host_shader_unpromoted(container)
    } else {
        host_shader(container)
    }
}

/// Replacement code expects the original unpromoted bindings. A stripped
/// program keeps the translated code and its ordinary ABI in both paths.
pub(crate) fn replacement_abi(container: &[u8], hash: &str, stage: Option<&str>) -> bool {
    use_replacement_abi(
        stage,
        |stage| crate::shader_replace::has(hash, stage),
        || {
            let c = larp_shader::Container::parse(container).ok()?;
            let programs = larp_shader::native_programs(c.part(larp_shader::FourCC::DXIL)?.data).ok()?;
            programs.iter().find_map(|p| crate::shader_replace::stage_name(p.stage))
        },
        || postfx_strips(container).any(),
    )
}

fn use_replacement_abi(
    stage: Option<&str>,
    has: impl Fn(&str) -> bool,
    discover: impl FnOnce() -> Option<&'static str>,
    stripped: impl FnOnce() -> bool,
) -> bool {
    // Offline discovery has no stage. Decode native programs only for
    // candidate hashes, then verify the actual stage just as gameplay does.
    let stage = stage.or_else(|| {
        if ["vertex", "pixel", "compute", "mesh"].into_iter().any(&has) {
            discover()
        } else {
            None
        }
    });
    stage.is_some_and(has) && !stripped()
}

/// Shaders found in the disk cache and newly translated during this process.
pub fn stats() -> (u64, u64) {
    counts()
}

/// Feeds a Rust source file into `hash` with comments (`//...`, `/*...*/`) and
/// inconsequential whitespace stripped. The separate complete source stamp
/// also covers the rule tables and conservatively detects local edits.
fn hash_source_normalized(hash: &mut blake3::Hasher, source: &str) {
    let bytes = source.as_bytes();
    let mut norm = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    let mut in_char = false;
    let mut block_depth = 0usize;
    let mut last_ws = true;
    while i < bytes.len() {
        let b = bytes[i];
        if block_depth > 0 {
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
            } else if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
                if block_depth == 0 && !last_ws {
                    norm.push(b' ');
                    last_ws = true;
                }
            } else {
                i += 1;
            }
            continue;
        }
        if in_str {
            norm.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                norm.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            last_ws = false;
            i += 1;
            continue;
        }
        if in_char {
            norm.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                norm.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'\'' {
                in_char = false;
            }
            last_ws = false;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        if b.is_ascii_whitespace() {
            if !last_ws {
                norm.push(b' ');
                last_ws = true;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
        } else if b == b'\'' && i + 2 < bytes.len() && (bytes[i + 1] == b'\\' || bytes[i + 2] == b'\'') {
            in_char = true;
        }
        norm.push(b);
        last_ws = false;
        i += 1;
    }
    while norm.last() == Some(&b' ') {
        norm.pop();
    }
    hash.update(&(norm.len() as u64).to_le_bytes());
    hash.update(&norm);
}

struct BuildState {
    generation: u64,
    warp: bool,
    settings: emit::EffectiveSettings,
    signature: [u8; 16],
    settings_hash: [u8; 32],
    source: [u8; 32],
    profile: Option<u16>,
    ready: bool,
}

fn source_stamp(settings: &[u8; 32], warp: bool) -> [u8; 32] {
    static NORMALIZED: OnceLock<[u8; 32]> = OnceLock::new();
    let normalized = NORMALIZED.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        for file in larp_shader::sources().iter().copied().chain([
            include_str!("../../larp-shader/translation_format.rs"),
            include_str!("shader_cache.rs"),
        ]) {
            hash_source_normalized(&mut hash, file);
        }
        *hash.finalize().as_bytes()
    });
    let mut hash = blake3::Hasher::new();
    hash.update(b"vodka source\0");
    hash.update(normalized);
    hash.update(&key::unhex::<32>(key::SOURCES_DIGEST).unwrap());
    hash.update(settings);
    hash.update(&[u8::from(warp)]);
    *hash.finalize().as_bytes()
}

fn matching_profile(
    table: Option<&Manifest>,
    sources: &str,
    s: &emit::EffectiveSettings,
    signature: &[u8; 16],
    eligible: bool,
) -> Option<u16> {
    if !eligible
        || s.diagnostics
        || s.custom()
        || !matches!(s.max_wave, 32 | 64)
        || s.view_heap == 0
        || s.view_title == 0
    {
        return None;
    }
    table?.profile_for(sources, signature, &s.text())
}

// Host selection and the view probe have their own publication barriers.
// The generation only invalidates snapshots after those barriers complete.
fn build() -> Arc<BuildState> {
    static STATE: RwLock<Option<Arc<BuildState>>> = RwLock::new(None);
    loop {
        let warp = offline_warp();
        let selected = crate::vendor::selected();
        if selected && !warp {
            crate::descriptor::host::probe_view_limit();
        }
        let generation = emit::settings_generation();
        if let Some(state) = STATE.read().unwrap().as_ref().filter(|s| s.generation == generation && s.warp == warp) {
            return state.clone();
        }
        let settings = emit::effective_settings();
        let ready = warp || (selected && settings.view_heap != 0 && settings.view_title != 0);
        let settings_hash = emit::settings_hash(&settings);
        let signature = settings_hash[..16].try_into().unwrap();
        let eligible = ready
            && !warp
            && key::release_build()
            && !cfg!(feature = "diagnostics")
            && crate::vendor::policy().translation_supported;
        let profile = matching_profile(key::manifest(), key::SOURCES_DIGEST, &settings, &signature, eligible);
        let source = source_stamp(&settings_hash, warp);
        let state = Arc::new(BuildState {
            generation,
            warp,
            settings,
            signature,
            settings_hash,
            source,
            profile,
            ready,
        });
        if generation != emit::settings_generation() || warp != offline_warp() || selected != crate::vendor::selected()
        {
            continue;
        }
        if ready {
            let mut cache = STATE.write().unwrap();
            if generation != emit::settings_generation() || warp != offline_warp() {
                continue;
            }
            if let Some(current) = cache.as_ref().filter(|s| s.generation == generation && s.warp == warp) {
                return current.clone();
            }
            let reason = if !eligible {
                "host or build"
            } else if state.settings.custom() {
                "custom settings"
            } else if key::manifest().is_none() {
                "missing or invalid manifest"
            } else if profile.is_none() {
                "source or settings mismatch"
            } else {
                "verified table"
            };
            tracing::info!(?profile,signature=%key::hex(&signature),reason,"shader cache: translation identity");
            *cache = Some(state.clone());
        }
        return state;
    }
}

pub(crate) fn translation_settings() -> [u8; 32] {
    build().settings_hash
}

pub(crate) fn warm_index_allowed() -> bool {
    let state = build();
    if !state.ready || offline_warp() {
        return false;
    }
    if state.profile.is_some() {
        let Some(opened) = CACHE.disk.get() else { return false };
        if !opened.trust(state.signature).trusted() {
            return false;
        }
    }
    state.generation == emit::settings_generation()
}

pub(crate) fn check_warm_index() -> bool {
    let state = build();
    if state.profile.is_some()
        && let Some(disk) = CACHE.disk.get()
    {
        disk.trust(state.signature).check_marker();
    }
    warm_index_allowed() && state.generation == emit::settings_generation()
}

pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::Base)
}
pub(crate) fn host_shader_unpromoted(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::BaseUnpromoted)
}
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::Quad)
}
pub(crate) fn host_shader_quad_unpromoted(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::QuadUnpromoted)
}

fn translate_uncached(c: &[u8], variant: Variant, strips: Strips) -> Result<HostShader, String> {
    let translate = || match variant {
        Variant::Base | Variant::BaseUnpromoted => emit::translate(c),
        Variant::Quad | Variant::QuadUnpromoted => emit::translate_quad_masked(c),
    };
    emit::with_postfx_strips(strips, || match variant {
        Variant::BaseUnpromoted | Variant::QuadUnpromoted => emit::with_promote_cbvs_disabled(translate),
        _ => translate(),
    })
    .map_err(|e| e.to_string())
}

#[derive(Clone, Copy)]
enum Variant {
    Base,
    Quad,
    BaseUnpromoted,
    QuadUnpromoted,
}

fn variant_id(variant: Variant) -> &'static str {
    match variant {
        Variant::Base => "shader.dxil",
        Variant::Quad => "shader-quad-mask.dxil",
        Variant::BaseUnpromoted => "shader-replace-base.dxil",
        Variant::QuadUnpromoted => "shader-quad-mask-lean.dxil",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyBasis {
    Source,
    Output {
        profile: u16,
        signature: [u8; 16],
        digest: u64,
    },
}

#[derive(Clone)]
struct Lookup {
    key: CacheKey,
    source: CacheKey,
    basis: KeyBasis,
    generation: u64,
    trust: Option<Arc<Trust>>,
}

impl Lookup {
    fn current(&self) -> bool {
        self.generation == emit::settings_generation()
    }
    fn allowed(&self) -> bool {
        self.current() && self.trust.as_ref().is_none_or(|t| t.trusted())
    }
}

fn basis(state: &BuildState, table: Option<&Manifest>, container: &[u8], variant: Variant, strips: Strips) -> KeyBasis {
    let Some(profile) = state.profile else {
        return KeyBasis::Source;
    };
    if !state.ready || strips.any() {
        return KeyBasis::Source;
    }
    let covered = match variant {
        Variant::Base => Covered::Base,
        Variant::Quad => Covered::Quad,
        Variant::BaseUnpromoted | Variant::QuadUnpromoted => return KeyBasis::Source,
    };
    match table.and_then(|m| m.expected(profile, blake3::hash(container).as_bytes(), covered)) {
        Some(Expected::Digest(digest)) => KeyBasis::Output {
            profile,
            signature: state.signature,
            digest,
        },
        _ => KeyBasis::Source,
    }
}

fn output_key(
    id: &str,
    signature: &[u8; 16],
    digest: u64,
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
) -> CacheKey {
    let input = [
        b"vodka out\0".as_slice(),
        &FORMAT.to_le_bytes(),
        signature,
        &digest.to_be_bytes(),
        &[u8::from(wave32), u8::from(diagnostics)],
        rules,
        container,
    ]
    .concat();
    CacheKey::for_version(id, 3, &input)
}

fn translation_key(state: &BuildState, container: &[u8], variant: Variant, strips: Strips) -> Lookup {
    let id = variant_id(variant);
    let wave32 = state.settings.wave32;
    let diagnostics = emit::differs_by_diagnostics(container);
    let rules = postfx_key(emit::rules_for(container), strips);
    let source = cache_key(id, &state.source, wave32, diagnostics, &rules, container);
    let mut lookup = Lookup {
        key: source,
        source,
        basis: KeyBasis::Source,
        generation: state.generation,
        trust: None,
    };
    let basis = basis(state, key::manifest(), container, variant, strips);
    if let KeyBasis::Output { signature, digest, .. } = basis
        && let Some(disk) = CACHE.disk.get()
    {
        let trust = disk.trust(signature);
        if trust.trusted() {
            lookup.key = output_key(id, &signature, digest, wave32, diagnostics, &rules, container);
            lookup.basis = basis;
            lookup.trust = Some(trust);
        }
    }
    lookup
}

/// Probe persistence before shedding DXIL. A miss must never translate,
/// repair an entry or contribute to gameplay hit/miss counts.
pub(crate) fn cached_dxil(container: &[u8], quad: bool) -> Option<Vec<u8>> {
    cached_dxil_variant(container, quad, false)
}

/// Variant-aware persistence probe (promoted vs unpromoted fallback).
pub(crate) fn cached_dxil_variant(container: &[u8], quad: bool, unpromoted: bool) -> Option<Vec<u8>> {
    let variant = match (quad, unpromoted) {
        (false, false) => Variant::Base,
        (true, false) => Variant::Quad,
        (false, true) => Variant::BaseUnpromoted,
        (true, true) => Variant::QuadUnpromoted,
    };
    CACHE.disk.get()?;
    let state = build();
    if !state.ready {
        return None;
    }
    CACHE.cached_dxil(|| translation_key(&state, container, variant, postfx_strips(container)))
}

fn translation(container: &[u8], variant: Variant) -> Result<HostShader, String> {
    let strips = postfx_strips(container);
    let translate = |c: &[u8]| translate_uncached(c, variant, strips);
    let out = loop {
        if CACHE.disk.get().is_none() {
            break translate(container);
        }
        let state = build();
        if !state.ready {
            break translate(container);
        }
        let result = CACHE.cached(
            container,
            variant,
            || translation_key(&state, container, variant, strips),
            translate,
        );
        if state.generation == emit::settings_generation() {
            break result;
        }
    };
    if strips.any() {
        stripped(container, variant_id(variant), strips, &out);
    }
    out
}

/// Whether each screen effect is kept, as the settings asked ([`ask_depth_of_field`],
/// [`ask_vignette`], [`ask_dark_edges`], [`ask_heat_haze`]); kept unless asked otherwise.
static KEEP_DEPTH_OF_FIELD: AtomicBool = AtomicBool::new(true);
static KEEP_VIGNETTE: AtomicBool = AtomicBool::new(true);
static KEEP_DARK_EDGES: AtomicBool = AtomicBool::new(true);
static KEEP_HEAT_HAZE: AtomicBool = AtomicBool::new(true);

/// The screen effects left out, as they were asked at the first translation ([`postfx_asked`]).
static ASKED: OnceLock<Strips> = OnceLock::new();

/// Keeps the title's depth of field (`kept`) or leaves it out of the programs that work out a
/// circle of confusion (the `F10` `depth_of_field` row, `LARP_DEPTH_OF_FIELD`). Given by
/// `larp_hle::settings` when it loads, before the title runs: read once, at the first
/// translation, so a later ask changes nothing until the next start.
pub fn ask_depth_of_field(kept: bool) {
    ask(&KEEP_DEPTH_OF_FIELD, kept, "depth_of_field", |s| s.dof);
}

/// Keeps the vignette of the title's final composite (`kept`) or leaves it out (the `F10`
/// `vignette` row, `LARP_VIGNETTE`); as [`ask_depth_of_field`].
pub fn ask_vignette(kept: bool) {
    ask(&KEEP_VIGNETTE, kept, "vignette", |s| s.vignette);
}

/// Keeps the screen gradient behind the dark screen edges (`kept`) or leaves it out of the
/// composite and of the local-exposure grid together (the `F10` `dark_edges` row,
/// `LARP_DARK_EDGES`); as [`ask_depth_of_field`].
pub fn ask_dark_edges(kept: bool) {
    ask(&KEEP_DARK_EDGES, kept, "dark_edges", |s| s.gradient);
}

/// Keeps the heat-haze shimmer distortion (`kept`) or takes the built-in zero-heat-haze skip
/// path in `PS_EarlyComposite_HeatHaze_*` and `CS_*ApplyDiffusionInScattering_HeatHaze` (the
/// `F10` `heat_haze` row, `LARP_HEAT_HAZE`); as [`ask_depth_of_field`].
pub fn ask_heat_haze(kept: bool) {
    ask(&KEEP_HEAT_HAZE, kept, "heat_haze", |s| s.heat_haze);
}

fn ask(keep: &AtomicBool, kept: bool, row: &str, left_out: fn(Strips) -> bool) {
    keep.store(kept, Ordering::Relaxed);
    if let Some(&asked) = ASKED.get()
        && left_out(asked) == kept
    {
        tracing::warn!(
            row,
            kept,
            "screen effects: asked after the first translation, it takes effect at the next start"
        );
    }
}

/// The strips for the screen effects kept or not.
fn strips_of(depth_of_field: bool, vignette: bool, dark_edges: bool, heat_haze: bool) -> Strips {
    Strips {
        vignette: !vignette,
        gradient: !dark_edges,
        dof: !depth_of_field,
        heat_haze: !heat_haze,
    }
}

/// The screen effects left out, read once at the first translation (the settings ask before
/// the title runs, [`ask_depth_of_field`]) and said then when any is. Ported from Darner's
/// `darner-gpu` `shader_cache` (GPL-3.0-or-later, release v2026.12.04.01). The translator reads
/// none of them, so they are not in `larp_shader::SWITCHES`: only the programs they change get
/// keys of their own ([`postfx_key`]).
pub(crate) fn postfx_asked() -> Strips {
    *ASKED.get_or_init(|| {
        let asked = strips_of(
            KEEP_DEPTH_OF_FIELD.load(Ordering::Relaxed),
            KEEP_VIGNETTE.load(Ordering::Relaxed),
            KEEP_DARK_EDGES.load(Ordering::Relaxed),
            KEEP_HEAT_HAZE.load(Ordering::Relaxed),
        );
        if asked.any() {
            tracing::info!(
                depth_of_field = !asked.dof,
                vignette = !asked.vignette,
                dark_edges = !asked.gradient,
                heat_haze = !asked.heat_haze,
                "screen effects left out (F10 depth_of_field / vignette / dark_edges / heat_haze, \
                 LARP_DEPTH_OF_FIELD / LARP_VIGNETTE / LARP_DARK_EDGES / LARP_HEAT_HAZE = 0): \
                 the programs they change are translated without them"
            );
        }
        asked
    })
}

/// Which of the screen effects asked to be left out ([`postfx_asked`]) change the program of
/// `container` (`larp_shader::emit::postfx_strips_for`: only a program of exactly the shape
/// looked for); none when none is asked, without a look at the container.
pub(crate) fn postfx_strips(container: &[u8]) -> Strips {
    let asked = postfx_asked();
    if !asked.any() {
        return Strips::default();
    }
    larp_shader::emit::postfx_strips_for(container, asked)
}

/// The key part of a program's rules by hash (`larp_shader::emit::rules_for`), with the screen
/// effects left out of it: `rules` unchanged when none is, so every other program keeps its
/// entry, whatever the options; else a digest of its own for each set of them, so a
/// translation is never served to a run that leaves out other effects.
fn postfx_key(rules: [u8; 32], strips: Strips) -> [u8; 32] {
    if !strips.any() {
        return rules;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&rules);
    hasher.update(b"postfx strips");
    hasher.update(&[
        u8::from(strips.vignette),
        u8::from(strips.gradient),
        u8::from(strips.dof),
        u8::from(strips.heat_haze),
    ]);
    *hasher.finalize().as_bytes()
}

/// Says that a program was given out with screen effects left out: a warning when it does not
/// translate without them.
fn stripped(container: &[u8], id: &'static str, strips: Strips, out: &Result<HostShader, String>) {
    let hash = blake3::hash(container).to_hex();
    let hash = &hash[..16];
    match out {
        Err(e) => tracing::warn!(
            hash,
            entry = id,
            ?strips,
            error = %e,
            "screen effects left out: the program does not translate without them"
        ),
        Ok(_) => tracing::debug!(hash, entry = id, ?strips, "screen effects left out of this program"),
    }
}

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`larp_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`larp_shader::emit::rules_for`).
fn cache_key(
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
) -> CacheKey {
    let _zone = larp_tracy::zone!("cache: look up");
    let input = [
        &build[..],
        &[u8::from(wave32)],
        &[u8::from(diagnostics)],
        &rules[..],
        container,
    ]
    .concat();
    // Version 2 distinguishes translations made for 32-lane hosts.
    CacheKey::for_version(id, 2, &input)
}

struct Opened {
    cache: Cache,
    root: PathBuf,
    trusts: Mutex<Vec<([u8; 16], Arc<Trust>)>>,
}
impl Opened {
    fn trust(&self, signature: [u8; 16]) -> Arc<Trust> {
        let find =
            |list: &Vec<([u8; 16], Arc<Trust>)>| list.iter().find(|(s, _)| *s == signature).map(|(_, t)| t.clone());
        if let Some(t) = find(&self.trusts.lock().unwrap()) {
            return t;
        }
        let trust = Arc::new(Trust::new(&self.root, key::SOURCES_DIGEST, signature));
        let mut list = self.trusts.lock().unwrap();
        if let Some(t) = find(&list) {
            return t;
        }
        list.push((signature, trust.clone()));
        trust
    }
}
struct Trust {
    marker: PathBuf,
    rejected: AtomicBool,
    publication: Mutex<()>,
}
impl Trust {
    fn new(root: &Path, sources: &str, signature: [u8; 16]) -> Self {
        let marker = root.join(format!(
            "translation-distrust-{}-{}",
            &sources[..16],
            key::hex(&signature)
        ));
        let trust = Self {
            marker,
            rejected: AtomicBool::new(false),
            publication: Mutex::new(()),
        };
        trust.check_marker();
        trust
    }
    fn trusted(&self) -> bool {
        !self.rejected.load(Ordering::Acquire)
    }
    fn check_marker(&self) {
        if !matches!(std::fs::symlink_metadata(&self.marker),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            let _guard = self.publication.lock().unwrap();
            self.rejected.store(true, Ordering::Release);
        }
    }
    fn reject(&self, container: &[u8], variant: Variant, basis: KeyBasis, actual: Option<u64>) {
        let KeyBasis::Output {
            profile,
            signature,
            digest,
        } = basis
        else {
            return;
        };
        {
            let _guard = self.publication.lock().unwrap();
            if self.rejected.swap(true, Ordering::AcqRel) {
                return;
            }
        }
        tracing::warn!(id=key::program_id(container),variant=variant_id(variant),profile,
            signature=%key::hex(&signature),expected=digest,?actual,"shader cache: output verification failed");
        if let Err(error) = std::fs::File::create_new(&self.marker)
            && error.kind() != std::io::ErrorKind::AlreadyExists
        {
            tracing::warn!(%error,"shader cache: cannot persist distrust marker");
        }
    }
}

fn read_shader(path: &Path, lookup: &Lookup) -> Option<HostShader> {
    let _zone = larp_tracy::zone!("shader cache: read");
    let bytes = std::fs::read(path).ok()?;
    let shader = decode(&lookup.key, &bytes)?;
    if let KeyBasis::Output { digest, .. } = lookup.basis
        && digest_body_bytes(&bytes[..bytes.len() - blake3::OUT_LEN]) != digest
    {
        return None;
    }
    lookup.allowed().then_some(shader)
}

impl ShaderCache {
    fn cached_dxil(&self, key: impl FnOnce() -> Lookup) -> Option<Vec<u8>> {
        let disk = self.disk.get()?;
        let lookup = key();
        let shader = read_shader(&disk.cache.path_for(&lookup.key), &lookup)?;
        lookup.allowed().then_some(shader.dxil)
    }

    fn cached(
        &self,
        container: &[u8],
        variant: Variant,
        key: impl FnOnce() -> Lookup,
        translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
    ) -> Result<HostShader, String> {
        let Some(disk) = self.disk.get() else {
            return translate(container);
        };
        let lookup = key();
        if let Some(shader) = read_shader(&disk.cache.path_for(&lookup.key), &lookup) {
            let _guard = lookup.trust.as_ref().map(|t| t.publication.lock().unwrap());
            if lookup.allowed() {
                if lookup.trust.is_some() {
                    self.canaries.enqueue(container, variant, &lookup, &disk.cache);
                }
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(shader);
            }
        }
        if !lookup.current() {
            return Err("translation settings changed".into());
        }
        let shader = translate(container).inspect_err(|_| {
            if lookup.current()
                && let Some(t) = &lookup.trust
            {
                t.reject(container, variant, lookup.basis, None)
            }
        })?;
        if !lookup.current() {
            return Ok(shader);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let body = encode_body(&shader);
        if let KeyBasis::Output { digest, .. } = lookup.basis
            && let Some(t) = &lookup.trust
        {
            let actual = digest_body_bytes(&body);
            if actual != digest && lookup.current() {
                t.reject(container, variant, lookup.basis, Some(actual))
            }
        }
        // Only the final decision is serialized. A store already in flight
        // when trust is withdrawn can no longer be read through this profile.
        let key = {
            let _guard = lookup.trust.as_ref().map(|t| t.publication.lock().unwrap());
            if !lookup.current() {
                return Ok(shader);
            }
            if lookup.allowed() { lookup.key } else { lookup.source }
        };
        if let Err(error) = disk.cache.store(&key, &bind_body(&key, body)) {
            self.store_failures.fetch_add(1, Ordering::Relaxed);
            self.warn_write
                .call_once(|| tracing::warn!(%error,"shader cache: write failed, using the translation in memory"));
        }
        Ok(shader)
    }
}

const CANARY_LIMIT: usize = 8;
struct Canary {
    container: Vec<u8>,
    variant: Variant,
    lookup: Lookup,
    cache: Cache,
}
impl Canary {
    /// Returns `Ok(true)` if verified, `Ok(false)` if stale/invalidated and
    /// discarded, or `Err` on a real digest mismatch or cache-write failure.
    fn replay(&self, translate: impl FnOnce() -> Result<HostShader, String>) -> Result<bool, String> {
        let lookup = &self.lookup;
        if !lookup.allowed() {
            return Ok(false);
        }
        let KeyBasis::Output { digest, .. } = lookup.basis else {
            return Ok(false);
        };
        let body = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| translate().map(|s| encode_body(&s))))
            .ok()
            .and_then(Result::ok);
        if !lookup.current() {
            return Ok(false);
        }
        let actual = body.as_deref().map(digest_body_bytes);
        if actual != Some(digest) {
            lookup
                .trust
                .as_ref()
                .unwrap()
                .reject(&self.container, self.variant, lookup.basis, actual);
            if let Some(bytes) = body {
                self.cache
                    .store(&lookup.source, &bind_body(&lookup.source, bytes))
                    .map_err(|e| e.to_string())?;
            }
            return Err("translation canary mismatch".into());
        }
        Ok(true)
    }
}
struct Worker {
    tx: std::sync::mpsc::SyncSender<Canary>,
    join: std::thread::JoinHandle<Result<usize, String>>,
}
impl Worker {
    fn start() -> Result<Self, String> {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        let (tx, rx) = std::sync::mpsc::sync_channel::<Canary>(CANARY_LIMIT);
        let join = crate::pipeline::worker_builder()
            .name("translation-canary".into())
            .spawn(move || {
                // SAFETY: only change the current background worker's priority.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let mut completed = 0;
                for job in rx.into_iter().take(CANARY_LIMIT) {
                    if job.replay(|| translate_uncached(&job.container, job.variant, Strips::default()))? {
                        completed += 1;
                    }
                }
                Ok(completed)
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, join })
    }
}

struct Canaries {
    eligible: std::sync::atomic::AtomicUsize,
    worker: Mutex<Option<Result<Worker, String>>>,
    result: OnceLock<Result<usize, String>>,
}
impl Canaries {
    const fn new() -> Self {
        Self {
            eligible: std::sync::atomic::AtomicUsize::new(0),
            worker: Mutex::new(None),
            result: OnceLock::new(),
        }
    }
    fn enqueue(&self, container: &[u8], variant: Variant, lookup: &Lookup, cache: &Cache) {
        if self.eligible.fetch_add(1, Ordering::Relaxed) >= CANARY_LIMIT {
            return;
        }
        let mut worker = self.worker.lock().unwrap();
        if let Ok(worker) = worker.get_or_insert_with(Worker::start) {
            let job = Canary {
                container: container.to_vec(),
                variant,
                lookup: lookup.clone(),
                cache: cache.clone(),
            };
            if worker.tx.try_send(job).is_err() {
                tracing::warn!("translation canary worker stopped early");
            }
        }
    }
    // Offline only, after all producers have returned. Never join on a hit.
    fn finish(&self) -> Result<usize, String> {
        self.result
            .get_or_init(|| {
                let expected = self.eligible.load(Ordering::Acquire).min(CANARY_LIMIT);
                let worker = self.worker.lock().unwrap().take().transpose()?;
                let completed = if let Some(Worker { tx, join }) = worker {
                    drop(tx);
                    join.join().map_err(|_| "translation canary panicked")??
                } else {
                    0
                };
                if completed != expected {
                    return Err(format!("incomplete translation canaries: {completed}/{expected}"));
                }
                Ok(completed)
            })
            .clone()
    }
}
pub fn finish_canaries() -> Result<usize, String> {
    let count = CACHE.canaries.finish()?;
    if let Some(disk) = CACHE.disk.get()
        && disk.trusts.lock().unwrap().iter().any(|(_, t)| !t.trusted())
    {
        return Err("translation manifest distrusted".into());
    }
    Ok(count)
}

/// The cache file format's name. `VSH5`: adds promoted root/table bindings,
/// `raw_uav_shift_base`, and `packed_shifts` (with VODKA's BLAKE3 entry digest);
/// older formats are ignored and translated again.
const MAGIC: &[u8; 4] = b"VSH5";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Bind the complete entry, including its magic, to the requested conversion.
/// A valid shader copied from another variant must also fail verification.
fn entry_digest(key: &CacheKey, body: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(key.as_bytes());
    hash.update(body);
    hash.finalize()
}

pub const FORMAT: u32 = key::BODY_FORMAT;

fn digest_body_bytes(body: &[u8]) -> u64 {
    let mut hash = blake3::Hasher::new();
    hash.update(b"vodka translation body\0");
    hash.update(&FORMAT.to_le_bytes());
    hash.update(body);
    u64::from_be_bytes(hash.finalize().as_bytes()[..8].try_into().unwrap())
}

pub fn body_digest(shader: &HostShader) -> u64 {
    digest_body_bytes(&encode_body(shader))
}

pub fn abi_digest(shader: &HostShader) -> [u8; 32] {
    let mut abi = shader.clone();
    abi.dxil.clear();
    let mut hash = blake3::Hasher::new();
    hash.update(b"vodka translation abi\0");
    hash.update(&encode_body(&abi));
    *hash.finalize().as_bytes()
}

fn encode_body(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for value in [u32::from(slot), dword, end, computed] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, s.promoted_cbvs.len() as u32);
    for &(b_reg, slot, entry) in &s.promoted_cbvs {
        word(&mut out, u32::from(b_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, s.promoted_srvs.len() as u32);
    for &(t_reg, slot, entry, max_bytes) in &s.promoted_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, max_bytes);
    }
    word(&mut out, s.promoted_table_srvs.len() as u32);
    for &(t_reg, slot, entry, shape) in &s.promoted_table_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }
    word(&mut out, u32::from(s.promoted_bundle));
    word(&mut out, s.promoted_samplers.len() as u32);
    for &(s_reg, slot, first, count) in &s.promoted_samplers {
        word(&mut out, u32::from(s_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, first);
        word(&mut out, u32::from(count));
    }
    word(&mut out, s.promoted_table_uavs.len() as u32);
    for &(u_reg, slot, entry, shape) in &s.promoted_table_uavs {
        word(&mut out, u32::from(u_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }
    word(&mut out, u32::from(s.packed_shifts));
    word(&mut out, u32::from(s.raw_uav_shift_base));
    out
}

#[cfg(test)]
fn encode(key: &CacheKey, s: &HostShader) -> Vec<u8> {
    bind_body(key, encode_body(s))
}

fn bind_body(key: &CacheKey, mut out: Vec<u8>) -> Vec<u8> {
    let digest = entry_digest(key, &out);
    out.extend_from_slice(digest.as_bytes());
    out
}

fn decode(key: &CacheKey, bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let (body, digest) = bytes.split_last_chunk::<{ blake3::OUT_LEN }>()?;
    let payload = body.strip_prefix(MAGIC)?;
    if entry_digest(key, body).as_bytes() != digest {
        return None;
    }
    let mut r = Reader(payload);
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];
    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((u8::try_from(r.word()?).ok()?, r.word()?, r.word()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut promoted_cbvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_cbvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_srvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_srvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            r.word()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_table_srvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_table_srvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let promoted_bundle = u8::try_from(r.word()?).ok()?;
    let n = r.word()? as usize;
    let mut promoted_samplers = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_samplers.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_table_uavs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_table_uavs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let packed_shifts = r.word()? != 0;
    let raw_uav_shift_base = u8::try_from(r.word()?).ok()?;
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
        promoted_cbvs,
        promoted_srvs,
        promoted_table_srvs,
        promoted_bundle,
        promoted_samplers,
        promoted_table_uavs,
        raw_uav_shift_base,
        packed_shifts,
    })
}

#[cfg(test)]
mod tests;
