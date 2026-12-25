use super::{allowed_overlap, incompatible_float_alias, incompatible_tiled_2d_pair, isolate_tiled_conflicts, tile_layout, PAGE};

#[test]
fn shoreline_float_views_cannot_share_a_partial_allocation() {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    let storage = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let target = D3D12_RESOURCE_DESC {
        Format: DXGI_FORMAT_R11G11B10_FLOAT,
        Flags: storage.Flags | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..storage
    };
    let full = 4 << 20;
    let part = 960 << 10;
    assert!(incompatible_float_alias((&storage, full), (&target, part), part));
    assert!(incompatible_float_alias((&target, part), (&storage, full), part));
    assert!(!incompatible_float_alias((&storage, full), (&target, full), full));
    assert!(incompatible_tiled_2d_pair((&storage, full), (&target, part), || part));
    assert!(!incompatible_tiled_2d_pair((&storage, full), (&target, full), || full));
    let mask = D3D12_RESOURCE_DESC { Format: DXGI_FORMAT_R8_UNORM, ..target };
    assert!(!incompatible_float_alias((&storage, full), (&mask, part), part));
    let sampled = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..target };
    assert!(!incompatible_float_alias((&storage, full), (&sampled, part), part));
}

#[test]
fn tiled_hdr_float_cross_format_pairs_cannot_partially_alias() {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    let hdr16 = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let hdr11 = D3D12_RESOURCE_DESC {
        Format: DXGI_FORMAT_R11G11B10_FLOAT,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..hdr16
    };
    let hdr32 = D3D12_RESOURCE_DESC {
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..hdr16
    };
    let full = 4 << 20;
    let part = 1 << 20;
    assert!(incompatible_tiled_2d_pair((&hdr16, full), (&hdr11, part), || panic!("unequal sizes")));
    assert!(incompatible_tiled_2d_pair((&hdr11, part), (&hdr16, full), || part));
    assert!(incompatible_tiled_2d_pair((&hdr32, full), (&hdr16, part), || part));
    assert!(incompatible_tiled_2d_pair((&hdr32, full), (&hdr11, full), || part));
    // Full overlap or same-format pairs are still allowed to share tiles.
    assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&hdr11, full), || full));
    assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&hdr16, part), || part));
    // HDR paired with non-HDR UNORM stays shared to keep the tiled heap compact.
    let r8 = D3D12_RESOURCE_DESC { Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..hdr11 };
    let sampled = D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..hdr11 };
    let volume = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D, ..hdr11 };
    for other in [r8, sampled, volume] {
        assert!(!incompatible_tiled_2d_pair((&hdr16, full), (&other, full), || panic!("unneeded page scan")));
    }
    // Placed heaps retain the narrower shoreline rule.
    assert!(!incompatible_float_alias((&hdr16, full), (&hdr11, part), part));
}

#[test]
fn detached_tiled_partner_gets_disjoint_tiles_when_shares_cleared() {
    let p = PAGE as u64;
    let sizes = [(4 * p, p), (2 * p, p)];
    let whole = [false, false];
    // Member 1 detached from shared guest page indices and `shares` cleared.
    let pages_of = vec![vec![[0, 0], [0, 1], [0, 2], [0, 3]], Vec::new()];
    let shares = vec![vec![false; 2]; 2];
    let (_offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares);
    let a = maps[0].as_ref().unwrap();
    let b = maps[1].as_ref().unwrap();
    assert_eq!(a.len(), 4);
    assert_eq!(b.len(), 2);
    assert!(b.iter().all(|t| !a.contains(t)), "incompatible pair must not share tiles: {a:?} vs {b:?}");
    assert_eq!(top, 6);
}

#[test]
fn isolate_tiled_conflicts_prevents_cascading_detachments_and_clears_shares() {
    // B (index 0, 8 MiB) conflicts with C (index 1, 4 MiB) and with A (index 2, 16 MiB).
    // C also shares pages compatibly with D (index 3, 4 MiB).
    // Raw address order lists (0, 1) before (0, 2); descending smaller-size order must
    // resolve (0, 2) first, detaching B once without cascading onto C.
    let sizes = [8 << 20, 4 << 20, 16 << 20, 4 << 20];
    let mut conflicts = [(0, 1), (0, 2)];
    let mut pages_of = vec![
        vec![[0, 0], [0, 1]],
        vec![[0, 0]],
        vec![[0, 0], [0, 1], [0, 2], [0, 3]],
        vec![[0, 0]],
    ];
    let mut shares = vec![vec![false; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            shares[i][j] = i != j;
        }
    }
    let isolated = isolate_tiled_conflicts(&sizes, &mut conflicts, &mut pages_of, &mut shares);
    assert_eq!(isolated, 1);
    assert!(pages_of[0].is_empty(), "intermediate texture B should be detached");
    assert!(!pages_of[1].is_empty(), "smaller texture C must not be detached by B");
    assert!(!pages_of[2].is_empty(), "largest texture A remains shared");
    assert!(!pages_of[3].is_empty(), "compatible texture D remains shared");
    for k in 0..4 {
        assert!(!shares[0][k] && !shares[k][0], "detached B row/col must be cleared");
    }
    assert!(shares[1][3] && shares[3][1], "compatible C/D pair stays shared");
}

#[test]
fn allowed_overlap_scales_common_console_bytes_to_host_size() {
    // 1 MiB shared out of a 4 MiB (host 4 MiB) and 2 MiB (host 3 MiB) member -> min(1 MiB, 1.5 MiB) = 1 MiB.
    assert_eq!(allowed_overlap(1 << 20, 4 << 20, 4 << 20, 2 << 20, 3 << 20), 1 << 20);
    // Zero common bytes allows zero host overlap even if pages touch.
    assert_eq!(allowed_overlap(0, 4 << 20, 4 << 20, 2 << 20, 2 << 20), 0);
    // Full overlap caps at the smaller member's host size.
    assert_eq!(allowed_overlap(2 << 20, 4 << 20, 4 << 20, 2 << 20, 2 << 20), 2 << 20);
}
