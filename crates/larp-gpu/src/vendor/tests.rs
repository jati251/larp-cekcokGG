use super::*;

#[test]
fn new_mappings_default_to_copy_ordering_only_on_amd() {
    for setting in [None, Some(""), Some("unknown")] {
        assert!(new_tiles_after_copies(true, setting));
        assert!(!new_tiles_after_copies(false, setting));
    }
}

#[test]
fn new_mappings_allow_explicit_copy_ordering_overrides() {
    for amd in [false, true] {
        assert!(!new_tiles_after_copies(amd, Some(" 0 ")));
        assert!(new_tiles_after_copies(amd, Some(" 1 ")));
    }
}

#[test]
fn unbuilt_rt_guard_defaults_to_radeon_only() {
    assert!(drop_unbuilt_for(true, None));
    assert!(!drop_unbuilt_for(false, None));
    assert!(!drop_unbuilt_for(true, Some(" OFF ")));
    assert!(drop_unbuilt_for(false, Some("1")));
    assert!(!drop_unbuilt_for(false, Some("invalid")));
}

#[test]
fn portable_layout_on_wine_and_radeon() {
    assert!(probe_large_heap(false, false, None));
    assert!(!probe_large_heap(false, true, None));
    assert!(probe_large_heap(false, true, Some("1")));
    assert!(!probe_large_heap(true, false, None));
    assert!(!probe_large_heap(true, true, Some("1")));
}

#[test]
fn compiler_guard_only_on_native_amd_unless_disabled() {
    for value in [None, Some("1"), Some(" ON "), Some("true"), Some("unknown")] {
        assert!(compiler_guard(true, false, value));
        assert!(!compiler_guard(false, false, value));
        assert!(!compiler_guard(true, true, value));
    }
    for value in ["0", " Off ", "FALSE"] {
        assert!(!compiler_guard(true, false, Some(value)));
    }
}

#[test]
fn shadow_guard_requires_native_blackwell_and_an_affected_driver() {
    fn needs_shadow_od(vendor: u32, wine: bool, name: &str, umd: impl FnOnce() -> Option<u64>) -> bool {
        HostPolicy::defaults(Vendor::from(vendor), 0, name, wine, umd).shadow_od
    }
    let name = "NVIDIA GeForce RTX 5070 Ti";
    let umd = |revision: u64| (32u64 << 48) | (16u64 << 16) | revision;
    for (revision, expected) in [(1599, false), (1600, true), (1692, true), (2099, true), (2100, false)] {
        assert_eq!(needs_shadow_od(0x10de, false, name, || Some(umd(revision))), expected);
    }
    assert!(!needs_shadow_od(0x10de, false, name, || None));
    assert!(!needs_shadow_od(0x10de, false, name, || Some((15 << 16) | 9144)));
    assert!(!needs_shadow_od(0x10de, true, name, || panic!("Wine")));
    assert!(!needs_shadow_od(0x1002, false, name, || panic!("AMD")));
    for other in [
        "RTX 4090",
        "Quadro RTX 5000",
        "RTX 5000 Ada Generation",
        "RTX 500",
        "RTX 50000",
    ] {
        assert!(!needs_shadow_od(0x10de, false, other, || panic!("{other}")));
    }
    for model in [
        "RTX 5060 Ti",
        "RTX 5070TI",
        "RTX 5090 Laptop GPU",
        "RTX PRO 6000 Blackwell",
    ] {
        assert!(needs_shadow_od(0x10de, false, model, || Some(umd(1692))));
    }
}

#[test]
fn glass_prepass_defaults_to_known_rdna3_devices() {
    for id in [0x744C, 0x747E, 0x73F0, 0x7480, 0x7483, 0x7499, 0x749F] {
        assert!(!defaults(AMD, id, false).skip_amd_glass_prepass, "{id:#06x}");
    }
    // Navi 21-24 were previously enabled. The compiler can hang during preparation.
    for id in [0x73A5, 0x73AF, 0x73BF, 0x73DF, 0x73EF, 0x73FF, 0x7424, 0x743F] {
        assert!(defaults(AMD, id, false).skip_glass("cad3ecfdcdcf2a7d"), "{id:#06x}");
    }
    // Unset, APU, RDNA 1, USB, Instinct, unknown, RX 9070 and RX 9060.
    for id in [0, 0x164E, 0x731F, 0x73A4, 0x7408, 0x74A1, 0x74FF, 0x7550, 0x7590] {
        assert!(defaults(AMD, id, false).skip_amd_glass_prepass, "{id:#06x}");
    }
}

#[test]
fn glass_prepass_overrides_only_affect_the_amd_glass_shader() {
    let glass = "CAD3ECFDCDCF2A7D";
    for (device, default_skip) in [(0x73df, true), (0x73f0, false), (0x7550, true)] {
        for (value, label, skip) in [
            (Err(std::env::VarError::NotPresent), "absent", default_skip),
            (
                Err(std::env::VarError::NotUnicode("bad".into())),
                "invalid",
                default_skip,
            ),
            (Ok("".into()), "invalid", default_skip),
            (Ok("true".into()), "invalid", default_skip),
            (Ok(" 0 ".into()), "0", true),
            (Ok(" 1 ".into()), "1", false),
        ] {
            assert_eq!(glass_override(value.clone()).1, label);
            let p = HostPolicy::detect(
                Vendor::Amd,
                device,
                "",
                false,
                || None,
                |key| {
                    if key == "LARP_AMD_GLASS_PREPASS" {
                        value.clone()
                    } else {
                        Err(VarError::NotPresent)
                    }
                },
            );
            assert!(!defaults(NVIDIA, device, false).skip_glass(glass));
            assert!(!p.skip_glass("cad3ecfdcdcf2a7e"));
            assert_eq!(p.skip_glass(glass), skip);
            assert_eq!(p.skip_glass("cad3ecfdcdcf2a7d"), skip);
        }
    }
}

fn defaults(vendor: u32, id: u32, wine: bool) -> HostPolicy {
    HostPolicy::defaults(Vendor::from(vendor), id, "", wine, || None)
}

#[test]
fn adapter_classification_is_vendor_scoped() {
    use GpuFamily::*;
    for (pci, device, name, vendor, family) in [
        (AMD, 0x73df, "RX 6700 XT", Vendor::Amd, Rdna2),
        (AMD, 0x73f0, "RX 7600M XT", Vendor::Amd, Rdna3),
        (AMD, 0x744c, "RX 7900 XT", Vendor::Amd, Rdna3),
        (AMD, 0x7550, "RX 9070 XT", Vendor::Amd, Rdna4),
        (AMD, 0x7590, "RX 9060 XT", Vendor::Amd, Rdna4),
        (AMD, 0xffff, "Blackwell", Vendor::Amd, Other),
        (NVIDIA, 0x7550, "RTX 4090", Vendor::Nvidia, Other),
        (NVIDIA, 0x73df, "GeForce RTX 5080", Vendor::Nvidia, NvidiaBlackwell),
        (0x8086, 0x73f0, "Intel Arc", Vendor::Intel, Other),
        (0x1414, 0x8c, "WARP", Vendor::Other(0x1414), Other),
    ] {
        let p = HostPolicy::defaults(Vendor::from(pci), device, name, false, || None);
        assert_eq!((p.vendor, p.device_id, p.family), (vendor, device, family));
        assert_eq!(p.vendor.id(), pci);
    }
    for id in 0..=0xffff {
        let family = GpuFamily::detect(Vendor::Amd, id, "");
        assert_eq!(family == Rdna2, emit::rdna2_device(id), "{id:#06x}");
        assert_eq!(family == Rdna4, matches!(id, 0x7550 | 0x7590), "{id:#06x}");
    }
}

#[test]
fn startup_journal_follows_the_selected_adapter() {
    for pci in [AMD, NVIDIA, 0x8086, 0x1234] {
        for wine in [false, true] {
            let p = defaults(pci, 0, wine);
            assert_eq!(p.journal_startup_psos, pci == AMD && wine);
        }
    }
}

#[test]
fn compaction_default_follows_the_vendor_policy_and_the_variable() {
    for (pci, id) in [
        (NVIDIA, 0x2684), (AMD, 0x73df), (AMD, 0x744c), (AMD, 0x7550),
        (AMD, 0xffff), (0x8086, 0x7550), (0x1234, 0),
    ] {
        for wine in [false, true] {
            let default = pci == NVIDIA && !wine;
            assert_eq!(defaults(pci, id, wine).compact_prebuilt_rt, default);
            for (value, expected) in [(" 1 ", true), ("0", false), ("unknown", default)] {
                let p = HostPolicy::detect(Vendor::from(pci), id, "", wine, || None, |key| {
                    (key == "LARP_RT_COMPACT_PREBUILT").then(|| value.to_owned()).ok_or(VarError::NotPresent)
                });
                assert_eq!(p.compact_prebuilt_rt, expected);
            }
        }
    }
}

#[test]
fn tiled_alias_requires_explicit_native_radeon_opt_in() {
    for (pci, id) in [(AMD, 0x73df), (NVIDIA, 0x2684)] {
        for wine in [false, true] {
            let default = pci == NVIDIA && !wine;
            assert_eq!(defaults(pci, id, wine).tiled_alias_allowed, default);
            for (value, expected) in [(" 1 ", !wine), ("0", false), ("unknown", default)] {
                let p = HostPolicy::detect(Vendor::from(pci), id, "", wine, || None, |key| {
                    (key == "LARP_ALIAS_TILED").then(|| value.to_owned()).ok_or(VarError::NotPresent)
                });
                assert_eq!(p.tiled_alias_allowed, expected);
            }
        }
    }
}

#[test]
fn vendor_defaults_preserve_native_and_wine_paths() {
    for (pci, id, amd, nv, skip) in [
        (AMD, 0x73df, true, false, true),
        (AMD, 0x744c, true, false, false),
        (AMD, 0x7550, true, false, true),
        (AMD, 0x7590, true, false, true),
        (AMD, 0xffff, true, false, true),
        (NVIDIA, 0x2684, false, true, false),
        (0x8086, 0x7550, false, false, false),
        (0x1234, 0x73df, false, false, false),
    ] {
        for wine in [false, true] {
            let p = defaults(pci, id, wine);
            assert_eq!(p.skip_amd_glass_prepass, skip);
            assert_eq!(p.pipeline_worker_cap, amd.then_some(8));
            assert_eq!(
                p.compiler_guard,
                amd && !wine && cfg!(all(windows, target_env = "msvc", target_arch = "x86_64"))
            );
            assert_eq!(p.probe_large_heap, !wine && !amd);
            assert_eq!(p.tiled_alias_allowed, !wine && !amd);
            assert_eq!(p.static_sampler_order_nvidia, nv && !wine);
            assert_eq!(p.adaptive_driver_cache, nv && !wine);
            assert!(!p.shadow_od);
            for flag in [
                p.bvh_fences,
                p.radeon_descriptor_holds,
                p.cbv_stride_word,
                p.drop_unbuilt_rt,
                p.keep_blas_compaction,
                p.tiles_after_copies,
            ] {
                assert_eq!(flag, amd);
            }
            for flag in [
                p.limit_pager_budget,
                p.whole_buffers,
                p.keep_updatable_rt_whole,
                p.order_rt_position_copies,
            ] {
                assert_eq!(flag, nv && wine);
            }
        }
    }
}

#[test]
fn overrides_keep_their_individual_parsing_rules() {
    let p = HostPolicy::detect(
        Vendor::Amd,
        0x7550,
        "",
        false,
        || None,
        |key| {
            Ok(match key {
                "LARP_TILES_AFTER_COPIES" => "off",
                "LARP_DROP_UNBUILT_RT" => "off",
                "LARP_COMPILER_GUARD" => "FALSE",
                "LARP_WINE_NO_SPARSE" => "false",
                "LARP_UNCAPPED_VIEWS" => " 1 ",
                _ => "",
            }
            .to_owned())
        },
    );
    assert!(p.tiles_after_copies && p.whole_buffers && p.probe_large_heap);
    assert!(!p.drop_unbuilt_rt && !p.compiler_guard);
    let nv = HostPolicy::detect(
        Vendor::Nvidia,
        0,
        "",
        true,
        || None,
        |key| {
            assert_ne!(key, "LARP_AMD_GLASS_PREPASS");
            Ok(" 0 ".to_owned())
        },
    );
    assert!(!nv.whole_buffers && nv.limit_pager_budget);
}

#[test]
fn selection_publishes_once_even_after_an_early_probe() {
    // Isolate process-global translator settings from other library tests.
    const CHILD: &str = "TEST_VENDOR_POLICY_CHILD";
    let Ok(index) = std::env::var(CHILD) else {
        for i in 0..4 {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "vendor::tests::selection_publishes_once_even_after_an_early_probe",
                ])
                .env(CHILD, i.to_string())
                .env("LARP_BVH_FENCES", "0")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && stdout.contains("1 passed"),
                "child {i}: {stdout}\n{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        return;
    };
    let (vendor, device) =
        [(AMD, 0x73df), (AMD, 0x7550), (NVIDIA, 0x2684), (0x8086, 0x7550)][index.parse::<usize>().unwrap()];
    assert_eq!(policy().vendor, Vendor::Other(0));
    assert!(!policy().journal_startup_psos);
    let selected = init(vendor, device, "", Some(32), || None);
    assert!(std::ptr::eq(selected, policy()));
    assert!(std::ptr::eq(selected, init(0, 0, "", Some(64), || panic!())));
    assert_eq!(selected.vendor, Vendor::from(vendor));
    assert_eq!(selected.journal_startup_psos, vendor == AMD && crate::host::on_wine());
    assert_eq!(emit::host_nvidia(), vendor == NVIDIA);
    assert_eq!(emit::host_is_amd(), vendor == AMD);
    assert_eq!(emit::host_is_rdna2(), selected.family == GpuFamily::Rdna2);
    assert_eq!(emit::host_max_wave(), 32);
    assert!(!selected.bvh_fences);
}

#[test]
fn translator_switches_are_strict() {
    for value in ["0", " Off ", "false", "NO", "", "bad"] {
        let facts = TranslatorPolicy::resolve(true, false, GpuFamily::Other, |_| Ok(value.into()));
        assert!(!facts.join_edges && !facts.loop_exit && !facts.uniform_first_lane);
        assert!(!facts.promoted_cbv_shift && facts.kill_exclusions.is_empty() && facts.wine);
    }
    for value in ["1", " On ", "true", "YES"] {
        let facts = TranslatorPolicy::resolve(false, false, GpuFamily::Other, |_| Ok(value.into()));
        assert!(facts.promoted_cbv_shift);
        assert_eq!(facts.join_edges, value == "1");
    }
    assert_eq!(GpuFamily::detect(Vendor::Amd, 0x73f0, ""), GpuFamily::Rdna3);
    assert_eq!(
        TranslationProfile::ALL.map(TranslationProfile::name),
        emit::key::PROFILES
    );
    assert!(TranslationProfile::parse("unknown").is_none());
}

#[test]
fn join_edges_overrides_do_not_enable_loop_experiments() {
    for (vendor, wine) in [(Vendor::Amd, false), (Vendor::Amd, true), (Vendor::Nvidia, false)] {
        for setting in [" 0 ", "1", "bad"] {
            let facts = HostPolicy::detect(vendor, 0x744c, "", wine, || None, |name| {
                if name == "LARP_JOIN_EDGES" { Ok(setting.into()) } else { Err(VarError::NotPresent) }
            }).translator;
            assert_eq!(facts.join_edges, setting == "1" || (setting == "bad" && vendor == Vendor::Amd && !wine));
            assert!(!facts.loop_exit && !facts.uniform_first_lane);
        }
    }
}

#[test]
fn tool_and_runtime_publish_same_settings() {
    const CHILD: &str = "TEST_TRANSLATION_FIXTURE";
    if let Ok(name) = std::env::var(CHILD) {
        let profile = TranslationProfile::parse(&name).unwrap();
        let fixture = profile.fixture();
        let early = emit::effective_settings();
        assert!(!selected());
        stand_in_for(profile).unwrap();
        assert!(stand_in_for(profile).is_err());
        assert!(!selected());
        let simulated = emit::effective_settings();
        assert_ne!(simulated, early);
        assert_eq!((simulated.view_heap, simulated.view_title), (999_999, 606_782));
        assert_eq!(simulated.facts.wine, fixture.wine);
        use TranslationProfile::*;
        assert_eq!(simulated.facts.join_edges, matches!(profile, Amd | AmdRdna2 | AmdRdna4));
        assert!(!simulated.facts.loop_exit && !simulated.facts.uniform_first_lane);
        let excluded: &[u64] = if matches!(profile, Amd | AmdRdna4) { &[0xc5d4_ff74_b695_d1f2] } else { &[] };
        assert_eq!(simulated.facts.kill_exclusions, excluded);
        assert_eq!(simulated.kills.as_deref(), match profile {
            Amd | AmdRdna4 => Some("all-but:c5d4ff74b695d1f2"),
            AmdWine => Some("all"),
            Nvidia | AmdRdna2 => None,
        });
        assert_eq!(simulated.max_wave, fixture.max_wave);
        assert_eq!(simulated.rdna2, profile == TranslationProfile::AmdRdna2);
        assert_eq!(simulated.rx9000, profile == TranslationProfile::AmdRdna4);
        let defaults = HostPolicy::defaults(
            Vendor::from(fixture.vendor_id),
            fixture.device_id,
            "",
            fixture.wine,
            || None,
        );
        publish_translator_facts(&defaults, Some(0), Some(2_097_151));
        let alternate = emit::effective_settings();
        assert_eq!((alternate.view_title, alternate.max_wave), (1_703_934, 0));
        publish_translator_facts(&defaults, Some(fixture.max_wave), None);
        crate::descriptor::translate_as_host(fixture.null_slot);
        assert_eq!(simulated, emit::effective_settings());
        return;
    }
    for profile in TranslationProfile::ALL {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        for name in larp_shader::SWITCHES
            .iter()
            .chain(emit::key::LATER_SWITCHES)
            .chain(emit::key::EMULATION)
        {
            cmd.env_remove(name);
        }
        let result = cmd
            .args(["--exact", "vendor::tests::tool_and_runtime_publish_same_settings"])
            .env(CHILD, profile.name())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && stdout.contains("1 passed"), "{stdout}");
    }
}

// Preserve line numbers, quoted strings and code following nested comments.
fn without_comments(source: &str) -> String {
    let mut bytes = source.as_bytes().to_vec();
    let (mut i, mut depth, mut string) = (0, 0, false);
    while i < bytes.len() {
        if string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                string = false;
            }
        } else if bytes[i..].starts_with(b"/*") {
            depth += 1;
            bytes[i..i + 2].fill(b' ');
            i += 2;
            continue;
        } else if depth > 0 {
            if bytes[i..].starts_with(b"*/") {
                depth -= 1;
                bytes[i..i + 2].fill(b' ');
                i += 2;
                continue;
            }
            if bytes[i] != b'\n' {
                bytes[i] = b' ';
            }
        } else if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                bytes[i] = b' ';
                i += 1;
            }
            continue;
        } else if bytes[i] == b'"' && !bytes[i..].starts_with(b"\"'") {
            string = true;
        }
        i += 1;
    }
    String::from_utf8(bytes).unwrap()
}

// Skip indented test bodies, resuming at the next item even when a test
// appears in the middle of a production module.
fn production_lines(source: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut test_attr = false;
    let mut test_indent = None;
    source.lines().enumerate().filter_map(move |(i, line)| {
        let code = line.trim_end();
        let trimmed = code.trim_start();
        let indent = code.len() - trimmed.len();
        if trimmed.is_empty() || test_indent.is_some_and(|start| indent > start) {
            return None;
        }
        test_indent = None;
        if trimmed.starts_with("#[") {
            test_attr |= matches!(trimmed, "#[test]" | "#[cfg(test)]");
        } else if std::mem::take(&mut test_attr) {
            if trimmed.ends_with('{') {
                test_indent = Some(indent);
            }
            return None;
        }
        Some((i + 1, trimmed))
    })
}

fn policy_violation<'a>(
    file: &str,
    source: &'a str,
    exceptions: &mut Vec<(&str, &str)>,
) -> Option<(usize, &'a str)> {
    let mut previous = "";
    let mut quoted = false;
    for (number, line) in production_lines(source) {
        if let Some(index) = exceptions.iter().position(|&pair| pair == (file, line)) {
            exceptions.swap_remove(index);
            previous = "";
            continue;
        }
        // Match identifiers across whitespace and line breaks, including
        // unqualified imports of the translator's host selectors.
        for word in line
            .split_inclusive('"')
            .filter(|s| {
                let include = !quoted || s.contains("wine_get_version");
                if s.ends_with('"') {
                    quoted = !quoted;
                }
                include
            })
            .flat_map(|s| s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
            .filter(|s| !s.is_empty())
        {
            let value = word.split(['u', 'i']).next().unwrap().replace('_', "");
            let number_id = if let Some(hex) = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")) {
                u32::from_str_radix(hex, 16)
            } else {
                value.parse::<u32>()
            };
            let forbidden = matches!(
                word,
                "host_amd"
                    | "host_is_amd"
                    | "host_nvidia"
                    | "host_rdna2"
                    | "host_is_rdna2"
                    | "rdna2_device"
                    | "rx_9000_device"
                    | "host_rx_9000"
                    | "set_translator_facts"
                    | "set_view_heap_limit"
                    | "set_view_title_limit"
                    | "on_wine"
                    | "wine_get_version"
                    | "GpuFamily"
                    | "amd_switch"
                    | "HOST_IS_AMD"
                    | "HOST_NVIDIA"
                    | "HOST_RDNA2"
                    | "RX_9000"
                    | "kills_go_on_default_for"
                    | "driver_labels"
                    | "TranslatorPolicy"
                    | "publish_translator_facts"
                    | "Rdna2"
                    | "Rdna3"
                    | "Rdna4"
                    | "NvidiaBlackwell"
                    | "Amd"
                    | "Nvidia"
                    | "Intel"
                    | "AMD"
                    | "NVIDIA"
                    | "INTEL"
            ) || word.starts_with("set_host_")
                || matches!(
                    (previous, word),
                    ("HostPolicy", "detect" | "defaults") | ("policy", "family" | "translator")
                )
                || matches!(number_id, Ok(AMD | NVIDIA | INTEL | 0x73f0 | 0x7550 | 0x7590));
            if forbidden {
                return Some((number, word));
            }
            previous = word;
        }
    }
    None
}

#[test]
fn policy_lint_rejects_direct_vendor_checks() {
    for source in [
        "4318u32",
        "4_098",
        "32_902",
        "use crate::vendor::{self, AMD as X};",
        "use crate::vendor::Vendor::{Other, Nvidia as Card};",
        "use crate::vendor::GpuFamily as Family;",
        "set_translator_facts(facts)",
        "host::on_wine()",
        "policy().translator.join_edges",
        "0x10de",
        "0X10DE",
        "0x10_Deu32",
        "0x1002",
        "0X1002",
        "0x8086",
        "0X8086",
        "emit::rdna2_device(id)",
        "crate::vendor::AMD",
        "crate::vendor::NVIDIA",
        "crate::vendor::INTEL",
        "Vendor::Amd",
        "Vendor::Nvidia",
        "Vendor::Intel",
        "crate::vendor::Vendor::\n    Amd",
    ] {
        assert!(policy_violation("other.rs", source, &mut vec![]).is_some(), "{source}");
    }
    let source = "#[test]\nfn check() {\n    let _ = Vendor::Intel;\n}\n0x10020\nVendor::Amd";
    assert_eq!(policy_violation("other.rs", source, &mut vec![]), Some((6, "Amd")));
    let mut exceptions = vec![("dxgi.rs", "vendor: crate::vendor::AMD,")];
    let duplicate = "vendor: crate::vendor::AMD,\nvendor: crate::vendor::AMD,";
    assert_eq!(
        policy_violation("dxgi.rs", duplicate, &mut exceptions),
        Some((2, "AMD"))
    );
}

#[test]
fn only_vendor_module_selects_host_policy() {
    use std::{fs, path::Path};
    // Each exact exception can occur only once.
    let mut exceptions = vec![
        // Exact existing selector reads and publication sites.
        ("host.rs", "crate::vendor::driver_labels(vendor, version)"),
        ("aftermath.rs", "if crate::host::on_wine() {"),
        (
            "allocators.rs",
            "let after = retirement_limit(asked.as_deref(), crate::host::on_wine());",
        ),
        (
            "descriptor/host.rs",
            "larp_shader::emit::set_view_heap_limit(views - 1);",
        ),
        ("descriptor/host.rs", "larp_shader::emit::set_view_title_limit(end);"),
        ("descriptor.rs", "larp_shader::emit::set_view_heap_limit(null_slot);"),
        (
            "descriptor.rs",
            "larp_shader::emit::set_view_title_limit(host::title_end(null_slot.saturating_add(1)));",
        ),
        (
            "dlss/nr/runtime.rs",
            "let card = card(Vendor::from(desc.VendorId), crate::host::on_wine(), &model)",
        ),
        ("drivercache.rs", "if crate::host::on_wine() {"),
        (
            "host.rs",
            "fn driver_labels(vendor: u32, version: Option<u64>) -> (String, Option<String>) {",
        ),
        ("host.rs", "let (umd, driver_source) = if on_wine() {"),
        (
            "host.rs",
            "let (driver_umd, release) = driver_labels(desc.VendorId, umd);",
        ),
        ("host.rs", "rdna2 = policy.family == crate::vendor::GpuFamily::Rdna2,"),
        ("host.rs", "&& !on_wine()"),
        ("host.rs", "pub(crate) fn on_wine() -> bool {"),
        (
            "host.rs",
            "!ntdll.is_null() && GetProcAddress(ntdll, c\"wine_get_version\".as_ptr().cast()).is_some()",
        ),
        ("host.rs", "let wine = on_wine();"),
        ("host.rs", "let wine = on_wine();"),
        ("nvprofile.rs", "if crate::host::on_wine() {"),
        ("pipeline/blobs.rs", "if !crate::host::on_wine() {"),
        (
            "pipeline/blobs.rs",
            "if DIR.get().is_none() || !crate::host::on_wine() {",
        ),
        (
            "pipeline/make.rs",
            "let mode = parse_preload_no_depth_mode(env.as_deref(), crate::host::on_wine());",
        ),
        ("pipeline/samplers.rs", "if crate::host::on_wine() || !nvidia(device) {"),
        (
            "pipeline.rs",
            "let mb = worker_stack_mb(crate::host::on_wine(), std::env::var(\"LARP_WORKER_STACK_MB\").ok().as_deref());",
        ),
        ("shader_replace.rs", "crate::host::on_wine(),"),
        ("streamline.rs", "if !crate::host::on_wine() {"),
        ("watch.rs", "None if crate::host::on_wine() => 20.0,"),
        (
            "shader/emit/bitcode/opt.rs",
            "if hash == 0 || !crate::emit::lower::host_nvidia() {",
        ),
        (
            "shader/emit/bitcode/opt.rs",
            ".unwrap_or_else(|| (wave_uniform_opt(), crate::emit::lower::host_nvidia()))",
        ),
        ("shader/emit/bitcode/opt.rs", "crate::emit::host_is_amd(),"),
        ("shader/emit/by_hash.rs", "asked.unwrap_or_else(super::host_is_amd)"),
        (
            "shader/emit/key.rs",
            "pub fn set_translator_facts(facts: TranslatorFacts) {",
        ),
        ("shader/emit/key.rs", "amd: host_is_amd(),"),
        ("shader/emit/key.rs", "rdna2: host_is_rdna2(),"),
        ("shader/emit/key.rs", "rx9000: host_rx_9000(),"),
        ("shader/emit/key.rs", "nvidia: host_nvidia(),"),
        (
            "shader/emit/lower.rs",
            "static HOST_NVIDIA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
        ),
        (
            "shader/emit/lower.rs",
            "static HOST_IS_AMD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
        ),
        ("shader/emit/lower.rs", "pub fn set_host_amd(on: bool) {"),
        (
            "shader/emit/lower.rs",
            "HOST_IS_AMD.store(on, std::sync::atomic::Ordering::Relaxed);",
        ),
        ("shader/emit/lower.rs", "pub fn host_is_amd() -> bool {"),
        (
            "shader/emit/lower.rs",
            "HOST_IS_AMD.load(std::sync::atomic::Ordering::Relaxed)",
        ),
        (
            "shader/emit/lower.rs",
            "static HOST_RDNA2: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
        ),
        ("shader/emit/lower.rs", "pub fn set_host_rdna2(on: bool) {"),
        (
            "shader/emit/lower.rs",
            "HOST_RDNA2.store(on, std::sync::atomic::Ordering::Relaxed);",
        ),
        ("shader/emit/lower.rs", "pub fn host_is_rdna2() -> bool {"),
        (
            "shader/emit/lower.rs",
            "HOST_RDNA2.load(std::sync::atomic::Ordering::Relaxed)",
        ),
        ("shader/emit/lower.rs", "fn amd_switch(name: &str) -> bool {"),
        ("shader/emit/lower.rs", "_ => host_is_amd(),"),
        ("shader/emit/lower.rs", "amd_switch(\"LARP_PLAIN_INTS\")"),
        ("shader/emit/lower.rs", "amd_switch(\"LARP_COHERENT_VIEWS\")"),
        ("shader/emit/lower.rs", "amd_switch(\"LARP_BVH_FENCES\")"),
        ("shader/emit/lower.rs", "amd_switch(\"LARP_HEAP_FIRST_LANE\")"),
        ("shader/emit/lower.rs", "pub fn set_host_nvidia(on: bool) {"),
        (
            "shader/emit/lower.rs",
            "HOST_NVIDIA.store(on, std::sync::atomic::Ordering::Relaxed);",
        ),
        ("shader/emit/lower.rs", "pub fn host_nvidia() -> bool {"),
        (
            "shader/emit/lower.rs",
            "HOST_NVIDIA.load(std::sync::atomic::Ordering::Relaxed)",
        ),
        ("shader/emit/lower.rs", "user_zero_for(host_nvidia(), stage)"),
        (
            "shader/emit/lower.rs",
            "resolve_host_float_bits(bits, HOST_NVIDIA.load(std::sync::atomic::Ordering::Relaxed))",
        ),
        ("shader/emit/lower.rs", "pub fn set_host_max_wave(lanes: u32) {"),
        (
            "shader/emit/lower.rs",
            "let (is_buffer, cbv) = heap_load_kind(&mut self.s, self.cur, stride, host_is_amd());",
        ),
        ("shader/emit/lower.rs", "&& host_is_amd()"),
        (
            "shader/emit/mod.rs",
            "EffectiveSettings, TranslatorFacts, effective_settings, set_translator_facts,",
        ),
        (
            "shader/emit/mod.rs",
            "host_float_bits, host_max_wave, host_uses_wave32, set_host_max_wave, host_nvidia,",
        ),
        (
            "shader/emit/mod.rs",
            "set_host_nvidia, promote_bindings_enabled, root_budget_guard, with_promote_cbvs_disabled,",
        ),
        (
            "shader/emit/mod.rs",
            "pub use lower::{bvh_fences_enabled, coherent_views_enabled, heap_first_lane_enabled, host_is_amd, set_host_amd};",
        ),
        ("shader/emit/mod.rs", "pub use lower::{host_is_rdna2, set_host_rdna2};"),
        (
            "shader/emit/mod.rs",
            "VIEW_STRIDE_BITS, heap_view_slot, set_view_heap_limit, set_view_title_limit,",
        ),
        (
            "shader/emit/mod.rs",
            "static RX_9000: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
        ),
        (
            "shader/emit/mod.rs",
            "fn rx_9000_device(vendor: u32, device: u32) -> bool {",
        ),
        (
            "shader/emit/mod.rs",
            "vendor == 0x1002 && matches!(device, 0x7550 | 0x7590)",
        ),
        (
            "shader/emit/mod.rs",
            "pub fn set_host_rx_9000(vendor: u32, device: u32) -> bool {",
        ),
        ("shader/emit/mod.rs", "let selected = rx_9000_device(vendor, device);"),
        (
            "shader/emit/mod.rs",
            "RX_9000.store(selected, std::sync::atomic::Ordering::Relaxed);",
        ),
        ("shader/emit/mod.rs", "pub fn host_rx_9000() -> bool {"),
        (
            "shader/emit/mod.rs",
            "RX_9000.load(std::sync::atomic::Ordering::Relaxed)",
        ),
        ("shader/emit/mod.rs", "if !host_is_amd() {"),
        (
            "shader/emit/mod.rs",
            "} else if RX_9000.load(std::sync::atomic::Ordering::Relaxed) {",
        ),
        (
            "shader/emit/mod.rs",
            "if matches!(first, Err(ShaderError::Unsupported { .. })) && host_is_amd() && lower::host_runs_wave64() && !host_uses_wave32() {",
        ),
        (
            "shader/emit/mod.rs",
            "if kills_go_on_takes(kills_go_on(), lower::host_is_amd(), kills_go_on_default(), by_hash::hash(c))",
        ),
        ("shader/emit/mod.rs", "_ => lower::host_is_amd(),"),
        (
            "shader/emit/mod.rs",
            "kills_go_on_default_for(lower::host_is_amd(), lower::host_is_rdna2())",
        ),
        (
            "shader/emit/mod.rs",
            "fn kills_go_on_default_for(is_amd: bool, rdna2: bool) -> bool {",
        ),
        ("shader/emit/mod.rs", "pub fn rdna2_device(device: u32) -> bool {"),
        (
            "shader/emit/mod.rs",
            "device != 0x73F0 && matches!(device, 0x73A0..=0x73FF | 0x7420..=0x743F)",
        ),
        (
            "shader/emit/mod.rs",
            "kills_go_on_key_of(no_live_quads(), kills_go_on(), lower::host_is_amd(), kills_go_on_default())",
        ),
        (
            "shader/emit/mod.rs",
            "(!lower::host_is_amd()).then(|| kills_go_on().key(false)).flatten()",
        ),
        ("shader/emit/shader/nonuniform.rs", "lower::host_is_amd(),"),
        ("shader/emit/shader/nonuniform.rs", "lower::host_is_rdna2(),"),
        ("shader/emit/shader.rs", "pub fn set_view_heap_limit(null_slot: u32) {"),
        ("shader/emit/shader.rs", "pub fn set_view_title_limit(null_slot: u32) {"),
        ("pipeline/samplers.rs", ".is_ok_and(|d| d.VendorId == 0x10de)"),
        ("shader_replace.rs", "larp_shader::emit::host_is_amd(),"),
        // Guest adapter identity, candidate selection and device setup.
        ("dxgi.rs", "vendor: crate::vendor::AMD,"),
        (
            "host.rs",
            "if crate::vendor::Vendor::from(vendor) == crate::vendor::Vendor::Nvidia {",
        ),
        (
            "host.rs",
            "if crate::vendor::Vendor::from(desc.VendorId) != crate::vendor::Vendor::Amd",
        ),
        ("host.rs", "if policy.vendor == crate::vendor::Vendor::Nvidia {"),
        // Vendor-specific SDK eligibility and replay adapter verification.
        (
            "dlss.rs",
            "if crate::vendor::policy().vendor != crate::vendor::Vendor::Nvidia {",
        ),
        ("dlss/nr/runtime.rs", "if vendor != Vendor::Nvidia || wine {"),
        (
            "reflex.rs",
            "if crate::vendor::policy().vendor != crate::vendor::Vendor::Nvidia {",
        ),
        (
            "sharpen/replay/telemetry.rs",
            "if crate::vendor::Vendor::from(desc.VendorId) == crate::vendor::Vendor::Nvidia {",
        ),
    ];
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (root, prefix) in [(base.join("src"), ""), (base.join("../larp-shader/src"), "shader/")] {
        let mut all_files = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if !path.extension().is_some_and(|e| e == "rs") {
                    continue;
                }
                let file = format!(
                    "{prefix}{}",
                    path.strip_prefix(&root).unwrap().to_str().unwrap().replace('\\', "/")
                );
                let source = fs::read_to_string(&path).unwrap();
                all_files.push((file, source));
            }
        }
        // Extracted `#[cfg(test)] mod name;` files carry the same test exemption
        // they had when declared inline inside their parent module.
        let mut test_only = std::collections::HashSet::new();
        for (file, source) in &all_files {
            let parent_dir = match file.rsplit_once('/') {
                Some((dir, name)) if matches!(name, "mod.rs" | "lib.rs" | "main.rs") => dir.to_string(),
                Some((_, _)) => file.strip_suffix(".rs").unwrap().to_string(),
                None if matches!(file.as_str(), "mod.rs" | "lib.rs" | "main.rs") => String::new(),
                None => file.strip_suffix(".rs").unwrap().to_string(),
            };
            let mut prev_cfg_test = false;
            for line in source.lines() {
                let t = line.trim();
                if t == "#[cfg(test)]" {
                    prev_cfg_test = true;
                } else if prev_cfg_test {
                    prev_cfg_test = false;
                    if let Some(rest) = t.strip_prefix("mod ").and_then(|s| s.strip_suffix(';')) {
                        let name = rest.trim();
                        if parent_dir.is_empty() {
                            test_only.insert(format!("{name}.rs"));
                        } else {
                            test_only.insert(format!("{parent_dir}/{name}.rs"));
                        }
                    }
                }
            }
        }
        for (file, source) in &all_files {
            if matches!(
                file.as_str(),
                "vendor.rs" | "vendor/tests.rs" | "framewarp/field/tests.rs" | "host/wait_test_support.rs"
            ) || test_only.contains(file)
            {
                continue;
            }
            let clean = without_comments(source);
            if let Some((number, word)) = policy_violation(file, &clean, &mut exceptions) {
                panic!("{file}:{number}: use crate::vendor for {word}");
            }
        }
    }
    assert!(exceptions.is_empty(), "stale policy exceptions: {exceptions:?}");
}
