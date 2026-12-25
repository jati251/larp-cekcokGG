use super::{build_barriers, scoped_uav_barriers, uav_barrier, uav_barriers_or_global};
use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_TYPE_UAV, ID3D12Resource};

/// Whether `barrier` is the global UAV barrier (`pResource` null).
fn is_global(barrier: &D3D12_RESOURCE_BARRIER) -> bool {
    // SAFETY: every barrier here was just built as a UAV barrier.
    unsafe { barrier.Anonymous.UAV.pResource.is_none() }
}

#[test]
fn inter_build_barrier_falls_back_to_global_for_unknown_scratch() {
    // The fallback is exactly one global UAV barrier (`pResource` null).
    let fallback = uav_barriers_or_global(std::iter::empty::<&ID3D12Resource>());
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0].Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
    assert!(is_global(&fallback[0]));
    assert!(scoped_uav_barriers(std::iter::empty::<&ID3D12Resource>()).is_empty());
    let global = uav_barrier();
    assert_eq!(global.Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
    assert!(is_global(&global));
    // A build on the title's scratch (resource unknown) stays global too.
    let titled = build_barriers(&[], None, true);
    assert_eq!(titled.len(), 1);
    assert!(is_global(&titled[0]));
    let no_scratch = build_barriers(&[], None, false);
    assert_eq!(no_scratch.len(), 1);
    assert!(is_global(&no_scratch[0]));
}
