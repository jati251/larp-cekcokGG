use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

use super::{
    RTV_CACHE_SLOTS, RTV_PIN_WINDOW, ViewSlotCache, dsv_desc_key, rtv_desc_key, shadow_sets_disjoint,
};

#[test]
fn retirement_only_invalidates_target_capable_resources() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let epoch = AtomicU64::new(1);
    let retire = |dimension, flags| {
        let desc = D3D12_RESOURCE_DESC { Dimension: dimension, Flags: flags, ..Default::default() };
        super::invalidate_retired_target(&desc, &epoch);
        epoch.load(Ordering::Acquire)
    };
    assert_eq!(retire(D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_NONE), 1);
    // Ray-tracing acceleration structures use UAV buffers.
    assert_eq!(retire(D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), 1);
    assert_eq!(retire(D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_NONE), 1);
    assert_eq!(retire(D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), 1);
    assert_eq!(retire(D3D12_RESOURCE_DIMENSION_TEXTURE3D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET), 2);
    assert_eq!(retire(D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL), 3);
    assert_eq!(retire(D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET), 4);
}

#[test]
fn raw_targets_are_invalidated_before_reaper_startup_or_fallback() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_TYPELESS;

    for worker_started in [false, true] {
        let epoch = AtomicU64::new(0);
        let mut queued = Vec::new();
        let resources = [
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, flags)| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Format: DXGI_FORMAT_R32_TYPELESS,
                Flags: flags,
                ..Default::default()
            };
            (i, desc)
        });
        let handoff = |items| {
            assert_eq!(epoch.load(Ordering::Acquire), 2);
            if worker_started {
                queued = items;
            }
            // A failed start drops the whole batch without iterating it.
        };
        super::retire_raw(resources, &epoch, |i, _| i, Some(handoff));
        assert_eq!(queued.len(), if worker_started { 4 } else { 0 });
        assert_eq!(epoch.load(Ordering::Acquire), 2);
    }
}

#[test]
fn view_slot_cache_hits_and_reuses_slots() {
    let mut cache: ViewSlotCache<u32, 8, 4> = ViewSlotCache::new();
    let (s1, hit1) = cache.lookup_or_alloc(10);
    assert!(!hit1);
    let (s2, hit2) = cache.lookup_or_alloc(20);
    assert!(!hit2);
    assert_ne!(s1, s2);

    let (s1_again, hit1_again) = cache.lookup_or_alloc(10);
    assert!(hit1_again);
    assert_eq!(s1_again, s1);
}

#[test]
fn view_slot_cache_never_evicts_recently_hit_slot_within_same_draw_batch() {
    let mut cache: ViewSlotCache<u32, RTV_CACHE_SLOTS, RTV_PIN_WINDOW> = ViewSlotCache::new();
    for k in 0..RTV_CACHE_SLOTS as u32 {
        let (slot, hit) = cache.lookup_or_alloc(k);
        assert!(!hit);
        assert_eq!(slot, k as usize);
    }
    let mut batch_slots = Vec::new();
    let (s0, hit0) = cache.lookup_or_alloc(0);
    assert!(hit0);
    assert_eq!(s0, 0);
    batch_slots.push(s0);
    for extra in 1000..1007u32 {
        let (s, hit) = cache.lookup_or_alloc(extra);
        assert!(!hit);
        assert!(!batch_slots.contains(&s), "batch slot {s} collided with earlier MRT handle {batch_slots:?}");
        batch_slots.push(s);
    }
}

#[test]
fn view_slot_cache_epoch_clear_preserves_recent_slot_pins() {
    let mut cache: ViewSlotCache<u32, RTV_CACHE_SLOTS, RTV_PIN_WINDOW> = ViewSlotCache::new();
    let mut batch_slots = Vec::new();
    for i in 0..8u32 {
        cache.clear();
        let (s, hit) = cache.lookup_or_alloc(i);
        assert!(!hit);
        assert!(!batch_slots.contains(&s), "mid-draw epoch clear overwrote earlier MRT slot {s}");
        batch_slots.push(s);
    }
}

#[test]
fn rtv_and_dsv_desc_keys_ignore_union_tail_bytes_and_distinguish_fields() {
    let mut rtv_a = D3D12_RENDER_TARGET_VIEW_DESC {
        Format: DXGI_FORMAT(28),
        ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    let mut rtv_b = rtv_a;
    rtv_b.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_RTV {
        MipSlice: 1,
        FirstArraySlice: 99,
        ArraySize: 77,
        PlaneSlice: 0,
    };
    rtv_a.Anonymous.Texture2D = D3D12_TEX2D_RTV { MipSlice: 1, PlaneSlice: 0 };
    rtv_b.Anonymous.Texture2D = D3D12_TEX2D_RTV { MipSlice: 1, PlaneSlice: 0 };
    assert_eq!(rtv_desc_key(&rtv_a), rtv_desc_key(&rtv_b));

    rtv_b.Anonymous.Texture2D.MipSlice = 2;
    assert_ne!(rtv_desc_key(&rtv_a), rtv_desc_key(&rtv_b));

    let mut dsv_a = D3D12_DEPTH_STENCIL_VIEW_DESC {
        Format: DXGI_FORMAT(40),
        ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
        Flags: D3D12_DSV_FLAG_NONE,
        ..Default::default()
    };
    let mut dsv_b = dsv_a;
    dsv_b.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_DSV {
        MipSlice: 0,
        FirstArraySlice: 55,
        ArraySize: 12,
    };
    dsv_a.Anonymous.Texture2D = D3D12_TEX2D_DSV { MipSlice: 0 };
    dsv_b.Anonymous.Texture2D = D3D12_TEX2D_DSV { MipSlice: 0 };
    assert_eq!(dsv_desc_key(&dsv_a), dsv_desc_key(&dsv_b));

    dsv_b.Flags = D3D12_DSV_FLAG_READ_ONLY_DEPTH;
    assert_ne!(dsv_desc_key(&dsv_a), dsv_desc_key(&dsv_b));
}

#[test]
fn shadow_sets_disjoint_detects_overlap_on_src_or_dst() {
    assert!(shadow_sets_disjoint(&[], &[(1, 2)]));
    assert!(shadow_sets_disjoint(&[1, 2], &[]));
    assert!(shadow_sets_disjoint(&[1, 2, 3], &[(4, 5), (6, 7)]));
    assert!(!shadow_sets_disjoint(&[1, 2, 3], &[(4, 2)]));
    assert!(!shadow_sets_disjoint(&[1, 2, 3], &[(3, 9)]));

    let large_dirty: Vec<usize> = (1..=32).collect();
    assert!(shadow_sets_disjoint(&large_dirty, &[(100, 200), (300, 400)]));
    assert!(!shadow_sets_disjoint(&large_dirty, &[(100, 200), (17, 400)]));
}
