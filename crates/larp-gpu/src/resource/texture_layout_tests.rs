use super::*;
use texture::{Dimension, Swizzle, Texture, TextureDesc};

fn rgba() -> ResourceDesc {
    ResourceDesc {
        dimension: 3, alignment: 0, width: 128, height: 64, depth_or_array_size: 1,
        mip_levels: 1, format: 28, sample_count: 1, sample_quality: 0, layout: 0, flags: 0,
    }
}

#[test]
fn each_layout_input_distinguishes_even_same_shard_entries() {
    let d = rgba();
    let key = layout_key(&d).unwrap();
    for other in [
        ResourceDesc { dimension: 4, ..d },
        ResourceDesc { width: 129, ..d },
        ResourceDesc { height: 65, ..d },
        ResourceDesc { depth_or_array_size: 2, ..d },
        ResourceDesc { mip_levels: 2, ..d },
        ResourceDesc { format: 29, ..d }, // same element size
        ResourceDesc { sample_count: 2, ..d },
        ResourceDesc { layout: 0x109, ..d },
        ResourceDesc { flags: 1, ..d },
        ResourceDesc { flags: 2, ..d },
    ] {
        let other = layout_key(&other).unwrap();
        assert_ne!(key, other);
        let shard = RwLock::new(LayoutShard::new());
        let first = cached_layout(&shard, key).unwrap();
        let second = cached_layout(&shard, other).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(*second, Texture::new(&other).unwrap());
        assert!(Arc::ptr_eq(&first, &cached_layout(&shard, key).unwrap()));
    }
}

#[test]
fn aliases_share_layout_but_alignment_is_applied_per_allocation() {
    let d = rgba();
    let alias = ResourceDesc {
        sample_count: 0, sample_quality: 7, alignment: MIB_4, layout: 0x105, flags: 7, ..d
    };
    assert_eq!(layout_key(&d), layout_key(&alias));
    assert_eq!(footprint(&alias).unwrap(), AllocationInfo { size: MIB_4, alignment: MIB_4 });
    assert!(footprint(&d).unwrap().size < MIB_4);
    assert_eq!(layout_key(&ResourceDesc { mip_levels: 0, ..d }),
               layout_key(&ResourceDesc { mip_levels: 8, ..d }));
    assert_eq!(layout_key(&ResourceDesc { flags: 3, ..d }).unwrap().swizzle, Swizzle::SW_64KB_Z_X);
    assert_eq!(layout_key(&ResourceDesc { flags: 1, ..d }).unwrap().swizzle, Swizzle::SW_64KB_R_X);
    assert_eq!(layout_key(&ResourceDesc { dimension: 2, height: 1, flags: 3, ..d }).unwrap().swizzle,
               Swizzle::LINEAR);
    for bad in [
        ResourceDesc { dimension: BUFFER, ..d },
        ResourceDesc { width: u64::from(u32::MAX) + 129, ..d },
        ResourceDesc { layout: 0x205, ..d },
    ] {
        assert!(layout_key(&bad).is_none());
        assert!(texture_layout(&bad).is_none());
    }
}

#[test]
fn cached_planes_match_uncached_including_full_chains_and_failures() {
    let d = rgba();
    for (dimension, kind, height, depth) in [
        (2, Dimension::Tex1d, 1, 3),
        (3, Dimension::Tex2d, 73, 6),
        (4, Dimension::Tex3d, 33, 256),
    ] {
        for format in [28, 45, 71, 98, 118, u32::MAX] {
            for swizzle in [Swizzle::LINEAR, Swizzle::SW_4KB_S, Swizzle::SW_64KB_S, Swizzle(255)] {
                let desc = ResourceDesc {
                    dimension, height, depth_or_array_size: depth, mip_levels: 0,
                    format, layout: 0x100 | swizzle.0, ..d
                };
                let expected = Texture::new(&TextureDesc {
                    dimension: kind, width: 128, height, depth_or_array: u32::from(depth),
                    mips: 0, format, samples: 1, swizzle,
                }).ok();
                assert_eq!(texture_layout(&desc), expected);
                assert_eq!(shared_texture_layout(&desc).as_deref(), expected.as_ref());
            }
        }
    }
}

#[test]
fn shard_evicts_one_entry_at_a_time_and_bounds_negative_results() {
    let shard = RwLock::new(LayoutShard::new());
    let key = layout_key(&rgba()).unwrap();
    let held = cached_layout(&shard, key).unwrap();
    for i in 1..=LAYOUT_WAYS * 3 {
        let invalid = TextureDesc { format: u32::MAX - i as u32, ..key };
        assert!(cached_layout(&shard, invalid).is_none());
        let locked = shard.read().unwrap();
        assert!(matches!(locked.find(&invalid), Some(None)));
        assert_eq!(locked.entries.iter().flatten().count(), (i + 1).min(LAYOUT_WAYS));
        assert_eq!(locked.find(&key).is_some(), i < LAYOUT_WAYS);
    }
    let rebuilt = cached_layout(&shard, key).unwrap();
    assert!(!Arc::ptr_eq(&held, &rebuilt));
    assert_eq!(held, rebuilt);
}

#[test]
fn concurrent_misses_publish_one_layout_per_key() {
    let shard = RwLock::new(LayoutShard::new());
    let key = layout_key(&rgba()).unwrap();
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let readers = std::array::from_fn::<_, 4, _>(|_| scope.spawn(|| {
            start.wait();
            cached_layout(&shard, key).unwrap()
        }));
        let published = readers.map(|r| r.join().unwrap());
        assert!(published.iter().all(|t| Arc::ptr_eq(t, &published[0])));
    });
    assert_eq!(shard.read().unwrap().entries.iter().flatten().count(), 1);
}
