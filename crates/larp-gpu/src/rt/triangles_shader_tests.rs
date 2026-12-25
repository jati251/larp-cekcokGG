use super::*;

#[test]
fn triangles_shader_hoists_transform_loads_and_compiles() {
    let loop_pos = TRIANGLES.find("for (uint t = id.x;").expect("triangle loop present");
    let (before_loop, in_loop) = TRIANGLES.split_at(loop_pos);
    assert!(before_loop.contains("if (transform != 0u && id.x < triangles)"));
    assert_eq!(before_loop.matches("tf.Load4(").count(), 3);
    assert_eq!(in_loop.matches("tf.Load4(").count(), 0);

    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: static source string and entry/target literals live for the call.
    let res = unsafe {
        D3DCompile(
            TRIANGLES.as_ptr().cast(),
            TRIANGLES.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    assert!(res.is_ok(), "TRIANGLES shader failed to compile: {res:?}");
    let blob = code.expect("compiled DXBC blob");
    // SAFETY: valid COM blob returned by D3DCompile.
    assert!(unsafe { blob.GetBufferSize() } > 0);
}

#[test]
fn update_compatible_rejects_flag_and_geometry_mismatches() {
    let make_tri = |vcount, icount, ifmt, transform, flags| D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: flags,
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                Transform3x4: transform,
                IndexFormat: ifmt,
                VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                IndexCount: icount,
                VertexCount: vcount,
                IndexBuffer: 0,
                VertexBuffer: Default::default(),
            },
        },
    };

    let base_geom = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
    let sig_base = geom_signature(false, 1, &base_geom);
    let existing = (false, true, 0x05, sig_base);

    assert!(update_compatible(existing, false, 0x25, sig_base));
    assert!(update_compatible((false, true, 0x07, sig_base), false, 0x25, sig_base));
    assert!(!update_compatible(existing, false, 0x29, sig_base));
    assert!(!update_compatible(existing, true, 0x25, sig_base));
    assert!(!update_compatible((false, false, 0x05, sig_base), false, 0x25, sig_base));

    let diff_vcount = [make_tri(101, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
    let diff_icount = [make_tri(100, 303, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
    let diff_ifmt = [make_tri(100, 300, DXGI_FORMAT_R32_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
    let diff_xform = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0x1000, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
    let uploaded = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0x8000, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
    assert_eq!(geom_signature(false, 1, &diff_xform), geom_signature(false, 1, &uploaded));
    let diff_gflag = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_NONE)];
    for alt in [&diff_vcount, &diff_icount, &diff_ifmt, &diff_xform, &diff_gflag] {
        assert!(!update_compatible(existing, false, 0x25, geom_signature(false, 1, alt)));
    }

    let tlas_sig_10 = geom_signature(true, 10, &[]);
    let tlas_sig_11 = geom_signature(true, 11, &[]);
    assert!(update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_10));
    assert!(!update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_11));
}
