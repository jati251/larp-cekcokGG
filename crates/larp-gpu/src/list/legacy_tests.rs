use super::*;

#[test]
fn alias_resolution_commits_both_owners_or_neither() {
    let a = Arc::new(1u8);
    let b = Arc::new(2u8);
    let weak = [Arc::downgrade(&a), Arc::downgrade(&b)];
    let alias = Barrier {
        kind: 1,
        flags: 3,
        first: Arc::as_ptr(&a).cast(),
        second: Arc::as_ptr(&b) as u64,
        last: 7,
    };
    let mut held = Vec::new();
    let mut hold = |owner: Arc<u8>| {
        let ptr = Arc::as_ptr(&owner).cast();
        held.push(owner);
        ptr
    };
    let missing = |r, _| (r == alias.first).then(|| a.clone());
    assert!(legacy_barrier(&alias, missing, &mut hold).is_none());
    assert_eq!(Arc::strong_count(&a), 1);
    let mapped = legacy_barrier(
        &alias,
        |r, uav| {
            assert!(!uav);
            Some(if r == alias.first {
                a.clone()
            } else {
                b.clone()
            })
        },
        hold,
    )
    .unwrap();
    assert_eq!(
        (mapped.first, mapped.second, mapped.flags, mapped.last),
        (alias.first, alias.second, 3, 7)
    );
    drop((a, b));
    assert!(weak.iter().all(|w| w.strong_count() == 1));
    drop(held);
    assert!(weak.iter().all(|w| w.upgrade().is_none()));
}

#[test]
fn only_uavs_prefer_the_twin_and_null_operands_stay_global() {
    let twin = Arc::new(1u8);
    let weak = Arc::downgrade(&twin);
    let mut held = None;
    let uav = Barrier {
        first: Arc::as_ptr(&twin).cast(),
        ..UAV_BARRIER
    };
    let mapped = legacy_barrier(
        &uav,
        |_, prefer| prefer.then(|| twin.clone()),
        |owner| {
            let ptr = Arc::as_ptr(&owner).cast();
            held = Some(owner);
            ptr
        },
    )
    .unwrap();
    assert_eq!(mapped.first, uav.first);
    drop(twin);
    assert_eq!(weak.strong_count(), 1);
    drop(held);
    assert!(weak.upgrade().is_none());
    for kind in [1, 2] {
        let global = Barrier {
            kind,
            ..UAV_BARRIER
        };
        let mapped = legacy_barrier(&global, LegacyOperand::resolve, |op| {
            assert!(matches!(op, LegacyOperand::Global));
            std::ptr::null()
        })
        .unwrap();
        assert!(mapped.first.is_null() && mapped.second == 0);
    }
    assert!(legacy_barrier::<()>(&uav, |_, _| None, |_| unreachable!()).is_none());
}

#[test]
#[ignore = "requires an isolated D3D12 device with enhanced barriers"]
fn depth_uav_retains_only_the_colour_twin_when_the_title_releases_before_submit() {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::core::Interface;

    let host = crate::host::host().unwrap();
    let list = host.new_list().unwrap();
    let mut backing = vec![0u8; 65536];
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 32,
        Height: 32,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_D32_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL
            | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut title = std::ptr::null();
    assert_eq!(
        crate::resource::create_at_address(
            std::ptr::null(),
            backing.as_mut_ptr() as u64,
            (&raw const desc).cast(),
            0,
            std::ptr::null(),
            &PAGEABLE_IIDS[0],
            &mut title,
        ),
        S_OK
    );
    let (depth, twin) = crate::resource::host_side(title).unwrap();
    let twin = twin.unwrap();
    let weak = Arc::downgrade(&twin);
    let ordinary = Arc::downgrade(&depth);
    let alias = Barrier {
        kind: 1,
        first: title,
        ..UAV_BARRIER
    };
    assert!(host_barrier(&list, &alias).unwrap().first.is_null());
    assert_eq!(Arc::strong_count(&twin), 2);
    let uav = Barrier {
        first: title,
        ..UAV_BARRIER
    };
    let native = host_barrier(&list, &uav).unwrap();
    assert_eq!(
        native.first,
        twin.colour.texture.as_raw().cast_const().cast()
    );
    list.note_gpu_work();
    // SAFETY: same borrowed barrier layout as in barrier(), on an open list.
    // The resource owns a live reference and slot 2 is its Release method.
    unsafe {
        list.list
            .ResourceBarrier(std::slice::from_raw_parts((&raw const native).cast(), 1));
        let release: extern "system" fn(This) -> u32 =
            std::mem::transmute(*(*title).table().add(2));
        assert_eq!(release(title), 0);
    }
    drop((depth, twin));
    assert!(ordinary.upgrade().is_none());
    assert_eq!(weak.strong_count(), 1);
    list.close();
    host.execute(&[&list]);
    assert_eq!(weak.strong_count(), 1);
    list.reset();
    assert!(weak.upgrade().is_none());
    list.close();
}

#[test]
#[ignore = "requires a D3D12 adapter with enhanced barriers"]
fn real_list_retains_legacy_resources_until_completed_or_abandoned_reset() {
    use crate::resource::HostTexture;
    use windows::core::Interface;
    let host = crate::host::host().unwrap();
    let list = host.new_list().unwrap();
    for submit in [false, true] {
        let buffer = host
            .read_back_buffer(crate::hostmem::Pool::Diagnostics, 256)
            .unwrap();
        let raw = buffer.as_raw();
        let copy = Arc::new(HostTexture::own(buffer, 0));
        let weak = Arc::downgrade(&copy);
        assert_eq!(
            LegacyOperand::Copy(copy).hold(&list),
            raw.cast_const().cast()
        );
        list.close();
        assert_eq!(weak.strong_count(), 1);
        if submit {
            host.execute(&[&list]);
            assert_eq!(weak.strong_count(), 1);
        }
        list.reset();
        assert!(weak.upgrade().is_none());
    }
    list.close();
}
