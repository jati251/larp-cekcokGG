use super::Gate;

#[test]
fn the_gate_answers_what_went_in_and_stops_late_patches() {
    // Settled before the patcher wrote: no patches, and none later.
    let g = Gate::new();
    assert!(!g.settle());
    assert!(g.closed());
    assert!(!g.begin());
    assert!(!g.settle());
    // Settled after every write: in.
    let g = Gate::new();
    assert!(g.begin());
    g.finish();
    assert!(g.settle());
    assert!(!g.closed());
    // Settled mid-write: waits for the last write, then in.
    let g = std::sync::Arc::new(Gate::new());
    assert!(g.begin());
    let host = std::thread::spawn({
        let g = g.clone();
        move || g.settle()
    });
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(!host.is_finished());
    g.finish();
    assert!(host.join().unwrap());
}

#[test]
fn game_version_is_read_from_the_header_and_the_config() {
    let mut img = vec![0u8; 0x200];
    img[0x3c] = 0x80;
    img[0x80..0x84].copy_from_slice(b"PE\0\0");
    img[0x88..0x8c].copy_from_slice(&0x6AF783D4u32.to_le_bytes());
    img[0xd0..0xd4].copy_from_slice(&0xB06D000u32.to_le_bytes());
    let read = |rva: usize, n: usize| img.get(rva..rva + n).map(|b| b.to_vec());
    assert_eq!(super::image_id(&read), Some((super::BUILDS[0].0, super::BUILDS[0].1)));
    let cfg = r#"<Game><Identity Name="x" Publisher="CN=y" Version="1.0.2.1" /><ExecutableList Version="9"/>"#;
    assert_eq!(super::identity_version(cfg).as_deref(), Some("1.0.2.1"));
    assert_eq!(super::offsets(&(1..=10).collect::<Vec<_>>()), "0x1, 0x2, 0x3, 0x4, 0x5, 0x6, 0x7, 0x8 and 2 more");
}

/// Where Windows put the game when the HUD scale was lost: 176 MB from the end of the address space.
const HIGH_BASE: usize = 0x7fff_f4f8_0000;
/// The end of what a process can allocate.
const USER_END: usize = 0x7fff_ffff_0000;

#[test]
fn memory_near_the_game_is_looked_for_below_it_too() {
    let size = super::BUILDS[0].1 as usize;
    for (base, bytes) in [(HIGH_BASE, super::HUD_MEM), (HIGH_BASE, super::PAGES_MEM), (0x1_4000_0000, super::PAGES_MEM), (0x2_0000, 0x1000)] {
        let all: Vec<usize> = super::near_addresses(base, size, bytes).collect();
        assert!(all[0] >= base + size, "above the game first");
        assert!(all.iter().all(|a| *a >= 0x10000 && a % 0x10000 == 0 && (a + bytes <= base || *a >= base + size)));
        // rel32 reaches both ways between any byte of the block and any byte of the image.
        let (low, high) = (*all.iter().min().unwrap(), all.iter().max().unwrap() + bytes);
        assert!(base + size - low.min(base) < 1 << 31 && high - base < 1 << 31);
    }
    let usable: Vec<usize> = super::near_addresses(HIGH_BASE, size, super::HUD_MEM)
        .filter(|a| a + super::HUD_MEM <= USER_END).collect();
    assert!(!usable.is_empty() && usable.iter().all(|a| *a < HIGH_BASE), "nothing fits above: {:#x?}", usable.first());
}

#[cfg(windows)]
#[test]
fn a_game_at_the_top_of_the_address_space_still_gets_its_memory() {
    // A header with only the image size; alloc_near reads nothing else.
    let size = super::BUILDS[0].1;
    let read = |rva: usize, _: usize| Some(match rva { 0x3c => 0x80u32, 0xd0 => size, _ => 0 }.to_le_bytes().to_vec());
    let at = super::alloc_near(HIGH_BASE, &read, super::HUD_MEM).expect("memory near the game");
    assert!(at + super::HUD_MEM <= HIGH_BASE);
    let byte = at as *mut u8;
    // SAFETY: the block just allocated, and nothing else has it.
    unsafe {
        byte.write_volatile(0xc3);
        assert_eq!(byte.read_volatile(), 0xc3);
    }
}

#[test]
fn the_hud_stubs_reach_the_game_from_below_it() {
    let (w, h, k) = (1920, 1200, 2.0);
    let base = HIGH_BASE;
    let dest = |at: usize, code: &[u8], i: usize| { // where the rel32 at code[i] leads
        let next = base.wrapping_add(at) + i + 4;
        next.wrapping_add_signed(i32::from_le_bytes(code[i..i + 4].try_into().unwrap()) as isize)
    };
    for block in [base - 0x10000, base - 0x4000 * 0x10000, base + super::BUILDS[0].1 as usize + 0x3000] {
        let at = block.wrapping_sub(base);
        let (code, sites) = super::hud_stubs(w, h, k, at);
        let mut stubs = 0;
        for (site, old, new) in sites.iter().filter(|s| super::HUD_SITES.iter().any(|h| h.0 == s.0)) {
            let stub = dest(*site, new, 1);
            assert!((block..block + code.len()).contains(&stub), "{site:#x} jumps to {stub:#x}");
            // Each stub ends with the game's own load, then the jump back past it.
            let back = (stub - block..code.len().saturating_sub(4)).find(|&i| code[i] == 0xe9 && dest(at, &code, i + 1) == base + site + old.len());
            assert!(back.is_some(), "{site:#x} never returns");
            stubs += 1;
        }
        assert_eq!(stubs, super::HUD_SITES.len());
    }
}

#[test]
fn pools_grow_only_past_what_was_verified() {
    let o = |res, hud_scale, disable| crate::options::Options { res: Some(res), hud_scale, disable_upscaling: if disable { crate::options::DisableUpscaling::Full } else { crate::options::DisableUpscaling::Off }, ..Default::default() };
    assert_eq!(super::pool_px(&o((3440, 1440), None, false)), None, "default 4K-proportion UI");
    assert_eq!(super::pool_px(&o((3440, 1440), Some(0.8), false)), None, "6450x2700 UI ran on the stock pools");
    assert!(super::pool_px(&o((3840, 1080), Some(0.8), false)).is_some(), "9600x2700 UI on 32:9");
    assert!(super::pool_px(&o((3440, 1440), None, true)).is_some(), "native render");
    assert!(super::pool_px(&o((7680, 4320), None, false)).is_some());
    assert_eq!(super::hud_k(&o((7680, 1080), Some(0.8), false)), Some(16384.0 / 7680.0), "UI target capped at 16384 wide");
    assert_eq!(super::hud_k(&o((3440, 1440), None, false)), Some(1.5));
    assert_eq!(super::hud_k(&o((5120, 2160), None, false)), Some(1.01));
    assert_eq!(super::hud_k(&o((5120, 2160), Some(0.8), false)), Some(1.25));
    assert_eq!(super::hud_k(&o((3840, 2160), None, false)), None);
    assert_eq!(super::hud_k(&o((1440, 1080), None, false)), Some(3840.0 / 1440.0), "4:3: 3840 wide, not 2160 high");
}

#[test]
fn vodka_hosts_the_toggle_where_its_capacities_cover_it() {
    use crate::options::{DisableUpscaling, Options};
    let o = |res, disable| Options {
        res: Some(res),
        disable_upscaling: if disable { DisableUpscaling::Full } else { DisableUpscaling::Off },
        ..Default::default()
    };
    assert!(super::host_covers(&o((3440, 1440), false)), "21:9 1440p: stock pools");
    assert!(super::host_covers(&o((5120, 1440), false)), "32:9 1440p");
    assert!(super::host_covers(&o((5120, 2160), false)), "21:9 2160p: render-target heap ~2.9 GB, under 3840 MB");
    assert!(!super::host_covers(&o((7680, 2160), false)), "32:9 2160p: past VODKA's heap");
    assert!(super::host_covers(&o((2560, 1440), true)));
    assert!(!super::host_covers(&o((2562, 1440), true)));
    assert!(!super::host_covers(&o((3440, 1440), true)), "native render: the page pool stays with the mod");
    assert!(!super::host_covers(&Options { disable_upscaling: DisableUpscaling::Game, ..o((3440, 1440), false) }));
    assert!(super::host_covers(&Options::default()), "no resolution: nothing to grow");
}

#[test]
fn native_scale_outside_16_9_uses_the_pause_map_hooks() {
    let mut o = crate::options::Options { res: Some((5120, 2160)), ..Default::default() };
    let has_map = |o: &crate::options::Options| super::memory_only(o, Some(0xB100000), None)
        .iter().any(|patch| patch.0 == super::MAP_CAM.0);
    assert_eq!(super::ui_size(&o), Some((5171, 2182)));
    assert!(has_map(&o));
    o.res = Some((3840, 2160));
    assert_eq!(super::ui_size(&o), Some((3840, 2160)));
    assert!(!has_map(&o));
}

#[test]
fn full_render_scale_only_on_the_title_bytes() {
    let at = |b: &'static str| move |_: usize, _: usize| Some(super::hex(b));
    let p = super::full_render_scale(&at("c78190000000abaa2a3f")).unwrap();
    assert_eq!(p[0].2[6..], 1.0f32.to_le_bytes());
    assert!(super::full_render_scale(&at("c781900000000000803f")).unwrap().is_empty(), "a fork already did it");
    assert!(super::full_render_scale(&at("90909090909090909090")).is_none(), "another image");
}

#[test]
fn menu_cave_dump() {
    let c = super::menu_cave(3440, 1440, 1.5, 0x1122334455667788);
    assert_eq!(&c[c.len() - 11..c.len() - 5], &super::hex("56574883ec68")[..]);
}

#[test]
fn menu_cave_scale_follows_the_hud_factor() {
    let has = |c: &[u8], k: f32| c.windows(4).any(|w| w == k.to_le_bytes());
    let (a, b) = (super::menu_cave(3440, 1440, 1.5, 1), super::menu_cave(3440, 1440, 1.25, 1));
    assert!(has(&a, 1.5) && !has(&a, 1.25) && has(&b, 1.25) && !has(&b, 1.5));
}

#[test]
fn lighting_is_only_hooked_past_4096_render_px() {
    let n = |w, native| super::lighting(&crate::options::Options { res: Some((w, 1440)), ..Default::default() }, native, 1).len();
    assert_eq!((n(4096, true), n(4097, true), n(5120, false), n(6144, false), n(7680, false)), (0, 2, 0, 0, 2));
    let p = super::lighting(&crate::options::Options { res: Some((5120, 1440)), ..Default::default() }, true, 1);
    assert_eq!(p[1].1, super::hex("ff25923e8500"), "the thunk as the game has it");
}

#[test]
fn fit_cave_hooks_the_design_getter() {
    let c = super::fit_cave();
    // ends in jmp to the getter the replaced call went to, and the replaced bytes are the game's
    let end = super::FIT_CAVE + c.len();
    assert_eq!(i32::from_le_bytes(c[c.len() - 4..].try_into().unwrap()) as i64, super::DESIGN_GETTER as i64 - end as i64);
    let o = crate::options::Options { res: Some((3440, 1440)), ..Default::default() };
    let p = super::memory_only(&o, None, None);
    assert!(p.iter().any(|(at, old, new)| *at == super::FIT_HOOK && *old == super::hex("e8497d51ff") && new[0] == 0xe8));
}

#[test]
fn loading_art_is_fitted_unless_fill() {
    let (c, _) = super::showall_cave();
    assert!(super::SHOWALL_CAVE + c.len() <= super::MENU_CAVE);
    assert!(super::FIT_CAVE + super::fit_cave().len() <= super::SHOWALL_CAVE);
    let o = |fill| crate::options::Options { res: Some((3440, 1440)), loading_fill: fill, ..Default::default() };
    let hooked = |p: Vec<super::Patch>| p.iter().any(|x| x.0 == super::SCALE_MODE_READ && x.1 == super::hex("8b86f0000000"));
    assert!(hooked(super::memory_only(&o(false), None, None)));
    assert!(!hooked(super::memory_only(&o(true), None, None)));
}

#[test]
fn hud_stubs_dump() {
    let at = 0xB100000;
    let (c, p) = super::hud_stubs(3440, 1440, 1.5, at);
    assert_eq!(p.len(), 78 + super::MAP_CAM_SIZE.len() + super::HUD_DEPTH.len());
    assert_eq!(&c[0x20..0x28], &[0x28, 0x14, 0, 0, 0x70, 0x08, 0, 0]); // 5160 x 2160
    let cam = |a: &usize| super::MAP_CAM_SIZE.iter().any(|m| m.0 == *a) || super::HUD_DEPTH.iter().any(|d| d.0 == *a); // in-place edits, not hooks
    assert!(p.iter().all(|(a, old, new)| old.len() == new.len() && *a < at && (cam(a) || new[0] == 0xe9)));
}

#[test]
fn non_game_large_dlls_are_skipped_by_is_game_image() {
    let mut img = vec![0u8; 0x400];
    img[0x3c] = 0x80;
    img[0x80..0x84].copy_from_slice(b"PE\0\0");
    img[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // 1 section
    img[0x94..0x96].copy_from_slice(&240u16.to_le_bytes()); // optional header size
    // Export directory at RVA 0x200, Name RVA 0x240
    img[0x80 + 24 + 112..0x80 + 24 + 116].copy_from_slice(&0x200u32.to_le_bytes());
    img[0x200 + 12..0x200 + 16].copy_from_slice(&0x240u32.to_le_bytes());
    img[0x240..0x240 + 16].copy_from_slice(b"nvgpucomp64.dll\0");
    // Section 0 at 0x80 + 24 + 240 = 0x188: .text
    img[0x188..0x188 + 6].copy_from_slice(b".text\0");
    let read = |rva: usize, n: usize| img.get(rva..rva + n).map(|b| b.to_vec());
    // Unknown build with .dll export and no .xbld must be rejected (e.g. 6ae0fbe3-6e46000)
    assert!(!super::is_game_image((0x6ae0fbe3, 0x6e46000), &read));
    // Known build is accepted even without scanning sections
    assert!(super::is_game_image((0x6AF783D4, 0xB06D000), &read));
    // Unknown build with .exe export name is accepted
    img[0x240..0x240 + 25].copy_from_slice(b"game_scarlett_master.exe\0");
    assert!(super::is_game_image((0x11111111, 0xB06D000), &|rva, n| img.get(rva..rva + n).map(|b| b.to_vec())));
    // Unknown build with .xbld section is accepted even without export name
    img[0x240..0x240 + 16].copy_from_slice(b"nvgpucomp64.dll\0");
    img[0x188..0x188 + 6].copy_from_slice(b".xbld\0");
    assert!(super::is_game_image((0x11111111, 0xB06D000), &|rva, n| img.get(rva..rva + n).map(|b| b.to_vec())));
}

#[test]
fn full_render_scale_accepts_a_fork_scale() {
    let at_perf = |_: usize, _: usize| Some(super::hex("c781900000000000003f"));
    let p = super::full_render_scale(&at_perf).unwrap();
    assert_eq!(p[0].2[6..], 1.0f32.to_le_bytes());
}

#[test]
fn disable_fsr_4k_reverts_active_upscaler_patch() {
    let read = |rva: usize, _n: usize| match rva {
        0x007e_9421 => Some(super::hex("b807000000909090")),
        0x028e_f69a => Some(super::hex("b80300000041898690000000eb0a")),
        0x028e_f6a8 => Some(super::hex("c5fa10050000003feb08")),
        0x028e_f6b2 => Some(super::hex("c5fa1005f0ffffff")),
        _ => None,
    };
    let patches = super::disable_fsr_4k(&read, true);
    assert_eq!(patches.len(), 5);
    assert_eq!(patches[0], (0x007e_9421, super::hex("b807000000"), super::hex("b806000000")));
    assert_eq!(patches[1], (0x007e_9426, super::hex("909090"), super::hex("0f45c1")));
    assert_eq!(patches[2].0, 0x028e_f69a);
    assert_eq!(super::disable_fsr_4k(&read, false).len(), 4);
}
