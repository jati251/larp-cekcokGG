use super::*;
use windows::Win32::Graphics::Direct3D12::*;

fn volume(width: u32, height: u32, depth: u32) -> [u32; 14] {
    // RGBA8, implicit full chain, SW_64KB_S.
    [
        TEXTURE_3D, 0, 0, 0, width, 0, height, depth, 28, 1, 0, 0x109, 0, 0,
    ]
}

fn streamed(key: &[u32; 14], first: u32) -> D3D12_RESOURCE_DESC {
    let shape = crate::texevents::handle_shape(key, first).unwrap();
    let (base, held) = shape.levels();
    assert_eq!((base, held), (first, first));
    let words = placed_desc_from(key, base, shape.layout().desc.mips);
    placed_host_desc(&words).unwrap()
}

#[test]
fn volume_upload_fills_exactly_the_rebased_depth() {
    let key = volume(64, 64, 32);
    let layout = placed_layout(&key).unwrap();
    let host = streamed(&key, 1);
    assert_eq!(host.Dimension, D3D12_RESOURCE_DIMENSION_TEXTURE3D);
    assert_eq!((host.Width, host.Height), (32, 32));
    assert_eq!((host.DepthOrArraySize, host.MipLevels), (16, 6));

    // The read still holds the full tiled image. Mark the first texel
    // in each source slice and detile into a simulated host footprint.
    let mut tiled = vec![0; layout.size as usize];
    for z in 0..layout.subresource_depth(1) {
        tiled[layout.offset(1, 0, 0, z).unwrap() as usize] = (z + 1) as u8;
    }
    let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
        Offset: 0,
        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
            Format: host.Format,
            Width: host.Width as u32,
            Height: host.Height,
            Depth: u32::from(host.DepthOrArraySize),
            RowPitch: 256,
        },
    };
    let part = crate::texture::Part {
        mip: 1,
        slice: 0,
        footprint,
        rows: host.Height,
    };
    let stride = 256 * host.Height as usize;
    let mut upload = vec![0; stride * usize::from(host.DepthOrArraySize)];
    assert!(crate::texture::detile_into(
        &layout,
        &tiled,
        upload.as_mut_ptr(),
        &[part]
    ));
    for (z, slice) in upload.chunks_exact(stride).enumerate() {
        assert_eq!(slice[0], (z + 1) as u8);
    }
}

#[test]
fn retained_volume_levels_match_in_both_streaming_directions() {
    for key in [volume(61, 53, 31), volume(4, 4, 64), volume(64, 32, 3)] {
        let layout = placed_layout(&key).unwrap();
        let mips = layout.desc.mips;
        let extent = |host: &D3D12_RESOURCE_DESC, level: u32| {
            (
                (host.Width >> level).max(1),
                (host.Height >> level).max(1),
                (u32::from(host.DepthOrArraySize) >> level).max(1),
            )
        };
        for (before, after) in [(0, 1), (1, 3), (3, 1), (1, 0), (0, mips - 1)] {
            let from = streamed(&key, before);
            let to = streamed(&key, after);
            assert_eq!(u32::from(to.MipLevels), mips - after);
            for level in before.max(after)..mips {
                let mip = &layout.mips[level as usize];
                let expected = (u64::from(mip.width), mip.height, mip.depth);
                assert_eq!(extent(&from, level - before), expected);
                assert_eq!(extent(&to, level - after), expected);
            }
        }
    }
}

#[test]
fn explicit_full_chain_and_array_layers_survive_rebasing() {
    for (dimension, height, layers) in [(2, 1, 7), (3, 32, 12), (TEXTURE_3D, 32, 15)] {
        let packed = (7 << 16) | layers;
        let key = [dimension, 0, 0, 0, 64, 0, height, packed, 28, 1, 0, 1, 0, 0];
        assert_eq!(placed_desc_from(&key, 0, 7), key);
        let host = streamed(&key, 3);
        let expected = if dimension == TEXTURE_3D { 1 } else { layers };
        assert_eq!(u32::from(host.DepthOrArraySize), expected);
        assert_eq!(
            (host.Width, host.Height, host.MipLevels),
            (8, (height >> 3).max(1), 4)
        );
    }
}
