use super::*;

#[test]
fn retained_levels_preserve_the_first_copy_and_missing_source_diagnostic() {
    assert_eq!(retained_levels(2, 2, (2, 2)).peek(), None);
    assert_eq!(retained_levels(2, 7, (2, 7)).peek(), None);
    let mut partial = retained_levels(1, 7, (1, 3));
    assert_eq!(partial.peek(), Some(&3));
    assert!(partial.eq(3..7));
    let mut missing = retained_levels(2, 5, (2, 2));
    assert_eq!(missing.peek(), Some(&2));
    assert_eq!(missing.collect::<Vec<_>>(), [2, 3, 4]);
}

fn piece(sub: u32) -> (u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT) {
    (sub, D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default())
}

#[test]
fn a_short_placement_keeps_only_the_detiled_level_readable_after_submission_and_compaction() {
    use larp_formats::texture::{Desc, Dimension, Layout, Swizzle};
    let layout = Layout::new(&Desc {
        dimension: Dimension::Tex2d,
        width: 64,
        height: 64,
        depth: 1,
        mips: 2,
        element_bytes: 4,
        block: 1,
        samples: 1,
        swizzle: Swizzle::LINEAR,
    }).unwrap();
    // Linear levels are placed smallest first. End exactly before mip 0.
    let placed = place(&layout, 0, 0).0;
    assert_eq!(place(&layout, 1, 0), (0, placed));
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        MipLevels: 2,
        DepthOrArraySize: 1,
        ..Default::default()
    };
    let mut readback = Readback::from_upload((), &[piece(1)], &desc);
    assert!(matches!(readback.for_parts(&[piece(0)]), Err(0)));
    assert!(matches!(readback.for_parts(&[piece(1)]), Ok(Readback::Upload(..))));
    for texture in [Arc::new(1), Arc::new(2)] {
        readback.submitted(&texture);
        assert!(matches!(readback.for_parts(&[piece(0)]), Err(0)));
        assert!(readback.for_parts(&[piece(1)]).unwrap().on_card(&texture));
    }
}

#[test]
fn a_missing_array_slice_rejects_the_whole_level_but_volume_depth_is_one_piece() {
    let mut desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        MipLevels: 2,
        DepthOrArraySize: 2,
        ..Default::default()
    };
    let texture = Arc::new(1);
    let mut readback = Readback::from_upload((), &[piece(0), piece(1), piece(2)], &desc);
    let check = |source: &Readback<i32, ()>| {
        assert!(source.for_parts(&[piece(0), piece(2)]).is_ok());
        assert!(matches!(source.for_parts(&[piece(1), piece(3)]), Err(3)));
    };
    check(&readback);
    readback.submitted(&texture);
    check(&readback);
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    let mut volume = Readback::from_upload((), &[piece(0), piece(1)], &desc);
    assert!(matches!(volume, Readback::Upload(_, None)));
    volume.submitted(&texture);
    assert!(matches!(volume, Readback::Card(_, None)));
}

#[test]
fn compaction_keeps_the_submitted_texture_readable_until_the_copy_is_sent() {
    let old = Arc::new(1);
    let replacement = Arc::new(2);
    let mut readback = Readback::from_upload((), &[piece(0)], &D3D12_RESOURCE_DESC::default());
    assert!(!readback.on_card(&old));
    readback.submitted(&old);
    // The handle now shows the replacement but the coalesced list is pending.
    assert!(!readback.on_card(&replacement));
    let Readback::Card(source, None) = &readback else { panic!("lost the original texture") };
    let reader = source.clone();
    assert!(Arc::ptr_eq(&reader, &old));
    readback.submitted(&replacement);
    assert!(readback.on_card(&replacement));
    assert!(!readback.on_card(&old));
    assert_eq!(Arc::strong_count(&old), 2, "only the in-flight reader retains the old texture");
}

#[test]
fn an_exchange_without_an_upload_cannot_publish_uninitialized_bytes() {
    let mut readback = Readback::from_upload((), &[], &D3D12_RESOURCE_DESC::default());
    readback.submitted(&Arc::new(1));
    assert!(matches!(readback, Readback::Unavailable));
}

#[test]
fn an_object_invalidates_saved_bytes_even_after_release() {
    let bytes = [42u8; 32];
    let handle = hand_out_loaded(&Loaded {
        texture: 0,
        desc: [0; 14],
        memory: bytes.as_ptr() as usize,
        size: bytes.len() as u64,
        row_prefix_len: bytes.len(),
    });
    field_names(handle, true);
    let held = memory_start(handle, bytes.len()).unwrap();
    // Simulate publication without requiring a D3D device.
    with_mips(|m| {
        let l = record(m, handle).unwrap().loaded.as_mut().unwrap();
        l.objects += 1;
        l.invalidate_rows();
    });
    let why = memory_start(handle, bytes.len()).unwrap_err();
    assert!(why.starts_with(PREMISE_NAMES[READ_OBJECT]), "{why}");
    object_gone(handle);
    let why = memory_start(handle, bytes.len()).unwrap_err();
    assert!(why.contains("no texture"), "{why}");
    field_names(handle, false);
    assert_eq!(&*held, &bytes);
}

#[test]
fn an_unknown_handle_reports_its_address_and_reason() {
    let why = memory_start(0x1234, 64).expect_err("no handle");
    assert!(why.starts_with(PREMISE_NAMES[UNKNOWN]), "{why}");
    assert!(why.contains("0x1234"), "{why}");
    assert!(level_image(0x1234, 0).is_none());
}
