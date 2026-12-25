use super::*;
use crate::emit::bitcode::{Bin, Term};

fn slow_op(
    s: &mut Shader,
    block: usize,
    name: &str,
    attr: Attr,
    ret: Ty,
    opcode: u32,
    args: &[V],
) -> V {
    let mut params = vec![s.t.i32];
    params.extend(args.iter().map(|&a| s.m.type_of(a)));
    let fty = s.m.func_ty(ret, params);
    s.m.ptr(fty);
    let f = s.m.function(&format!("dx.op.{name}"), fty, Some(attr), false);
    let mut all = vec![s.m.i32(opcode)];
    all.extend(args);
    s.m.call(block, f, all)
}

fn build_shader(use_fast: bool) -> Vec<u8> {
    let mut s = Shader::new(false);
    s.threads = Some([64, 1, 1]);
    let b = s.entry;
    let h_srv = s.root_srv_handle(0);
    let h_uav = s.root_uav_handle(1);
    let zero = s.m.i32(0);
    let one = s.m.i32(1);
    let undef = s.m.undef(s.t.i32);
    let four = s.m.i32(4);
    let mask = s.m.i8(15);
    let i32t = s.t.i32;
    let res_ret = s.t.res_ret;
    let voidt = s.t.void;
    let mut acc = zero;
    for step in 0..16u32 {
        let off = s.m.i32(step * 4);
        let loaded = if use_fast {
            s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, res_ret, 139, &[h_srv, off, undef, mask, four])
        } else {
            let last = s.m.i32(0x7fff_ffc0);
            let clamped = slow_op(&mut s, b, "binary.i32", Attr::ReadNone, i32t, 40, &[off, last]);
            slow_op(&mut s, b, "rawBufferLoad.i32", Attr::ReadOnly, res_ret, 139, &[h_srv, clamped, undef, mask, four])
        };
        let v0 = s.m.extract(b, loaded, 0);
        let sum = if use_fast {
            s.op(b, "binary.i32", Attr::ReadNone, i32t, 40, &[v0, acc])
        } else {
            slow_op(&mut s, b, "binary.i32", Attr::ReadNone, i32t, 40, &[v0, acc])
        };
        acc = s.m.bin(b, Bin::Add, sum, one);
    }
    let store_off = s.m.i32(64);
    if use_fast {
        s.op(b, "rawBufferStore.i32", Attr::NoUnwind, voidt, 140, &[h_uav, store_off, undef, acc, acc, acc, acc, mask, four]);
    } else {
        let last = s.m.i32(0x7fff_ffc0);
        let clamped = slow_op(&mut s, b, "binary.i32", Attr::ReadNone, i32t, 40, &[store_off, last]);
        slow_op(&mut s, b, "rawBufferStore.i32", Attr::NoUnwind, voidt, 140, &[h_uav, clamped, undef, acc, acc, acc, acc, mask, four]);
    }
    s.m.terminate(b, Term::Ret);
    s.finish()
}

#[test]
fn shader_op_fast_path_matches_slow_path_bit_exact() {
    assert_eq!(build_shader(true), build_shader(false));
}

#[test]
fn early_depth_recover_rejects_discard_uav_rov_depth_export_and_quad_mask() {
    let check = |pixel: bool, quad_mask: bool, configure: fn(&mut Shader, usize), extra_kind: Option<u8>| -> bool {
        let mut s = Shader::new(pixel);
        s.quad_mask = quad_mask;
        let b = s.entry;
        if pixel {
            s.outputs.push(SigElement {
                name: "SV_Target".into(),
                index: 0,
                kind: 0,
                cols: 4,
                row: Some(0),
                col: 0,
                interp: 0,
                comp: 3,
                usage: 0b1111,
                half: false,
            });
            if let Some(kind) = extra_kind {
                s.outputs.push(SigElement {
                    name: "SV_Depth".into(),
                    index: 0,
                    kind,
                    cols: 1,
                    row: Some(1),
                    col: 0,
                    interp: 0,
                    comp: 3,
                    usage: 0b0001,
                    half: false,
                });
            }
        } else {
            s.threads = Some([64, 1, 1]);
        }
        configure(&mut s, b);
        s.m.terminate(b, Term::Ret);
        let used = s.m.usage();
        let recovered = s.can_recover_early_depth(&used);
        let dxbc = s.finish();
        assert_eq!(&dxbc[..4], b"DXBC");
        recovered
    };

    // Clean pixel shader recovers EARLY_DEPTH.
    assert!(check(true, false, |_, _| {}, None));
    // Non-pixel stage never recovers EARLY_DEPTH.
    assert!(!check(false, false, |_, _| {}, None));
    // Quad-masked pixel shader rejects EARLY_DEPTH.
    assert!(!check(true, true, |_, _| {}, None));
    // Discard rejects EARLY_DEPTH.
    assert!(!check(
        true,
        false,
        |s, b| {
            let cond = s.m.bool(true);
            let voidt = s.t.void;
            s.op(b, "discard", Attr::NoUnwind, voidt, 82, &[cond]);
        },
        None,
    ));
    // UAV store rejects EARLY_DEPTH.
    assert!(!check(
        true,
        false,
        |s, b| {
            let h = s.root_uav_handle(0);
            let zero = s.m.i32(0);
            let undef = s.m.undef(s.t.i32);
            let mask = s.m.i8(1);
            let four = s.m.i32(4);
            let voidt = s.t.void;
            s.op(b, "rawBufferStore.i32", Attr::NoUnwind, voidt, 140, &[h, zero, undef, zero, zero, zero, zero, mask, four]);
        },
        None,
    ));
    // ROVs reject EARLY_DEPTH.
    let rov_s = Shader::new(true);
    let mut rov_used = rov_s.m.usage();
    rov_used.rovs = true;
    assert!(!rov_s.can_recover_early_depth(&rov_used));
    // Depth / depth-GE / depth-LE / coverage / stencil-ref exports reject EARLY_DEPTH.
    for kind in [14u8, 17, 18, 19, 20] {
        assert!(!check(true, false, |_, _| {}, Some(kind)), "kind {kind} must reject EARLY_DEPTH");
    }
}
