use super::*;
use crate::emit::shader::Shader;

fn instruction(m: &Module, v: V) -> &Op {
    let V::Inst(i) = v else {
        panic!("expected an instruction")
    };
    &m.insts[i as usize].op
}

fn calls(m: &Module, b: usize, name: &str) -> Vec<V> {
    m.blocks[b]
        .body
        .iter()
        .copied()
        .map(V::Inst)
        .filter(|&v| m.call_args(v, name).is_some())
        .collect()
}

#[test]
fn guarded_selects_fold_through_shared_arithmetic_in_either_arm() {
    for holds in [true, false] {
        let mut m = Module::default();
        let (entry, left, right) = (m.new_block(), m.new_block(), m.new_block());
        let i32t = m.int(32);
        let ptr = m.global("varying", i32t, 3);
        let x = m.load(entry, ptr);
        let zero = m.i32(0);
        let one = m.i32(1);
        let two = m.i32(2);
        let guard = m.cmp(entry, pred::NE, x, zero);
        let choose_path = m.cmp(entry, pred::IUGT, x, two);
        let inner = m.select(entry, guard, x, one);
        let sum = m.bin(entry, Bin::Add, inner, two);
        m.terminate(entry, Term::CondBr(choose_path, left, right));
        let mut results = Vec::new();
        for (b, op) in [(left, Bin::Mul), (right, Bin::Sub)] {
            let v = m.bin(b, op, sum, x);
            let (yes, no) = if holds { (v, x) } else { (x, v) };
            let result = m.select(b, guard, yes, no);
            m.store(b, ptr, result);
            m.terminate(b, Term::Ret);
            results.push(result);
        }
        let values = [0, 1, 2, 3, 0x8000_0000, u32::MAX];
        let evaluate = |m: &Module| {
            values.map(|x| {
                results
                    .iter()
                    .map(|&v| eval_integer(m, v, x))
                    .collect::<Vec<_>>()
            })
        };
        let expected = evaluate(&m);
        m.optimise(GUARDS | DEAD);

        let chosen = if holds { x } else { one };
        assert!(matches!(instruction(&m, sum), Op::Bin(Bin::Add, v, _) if *v == chosen));
        assert!(matches!(inner, V::Inst(i) if !m.blocks[entry].body.contains(&i)));
        assert_eq!(evaluate(&m), expected);
    }
}

#[test]
fn guarded_selects_preserve_different_demands_effects_and_loop_edges() {
    for consumer in 0..6 {
        let mut s = Shader::new(false);
        let entry = s.entry;
        let ptr = s.m.global("varying", s.t.i32, 3);
        let x = s.m.load(entry, ptr);
        let zero = s.m.i32(0);
        let one = s.m.i32(1);
        let guard = s.m.cmp(entry, pred::NE, x, zero);
        let other_guard = s.m.cmp(entry, pred::SGT, x, one);
        let inner = s.m.select(entry, guard, x, one);
        let sum = s.m.bin(entry, Bin::Add, inner, one);
        let result = s.m.select(entry, guard, sum, x);
        s.m.store(entry, ptr, result);
        let end = match consumer {
            0 => {
                let result = s.m.select(entry, guard, x, sum);
                s.m.store(entry, ptr, result);
                entry
            }
            1 => {
                let result = s.m.select(entry, other_guard, sum, x);
                s.m.store(entry, ptr, result);
                entry
            }
            2 => {
                s.m.store(entry, ptr, sum);
                entry
            }
            3 => {
                let lane = s.op(
                    entry,
                    "waveReadLaneAt.i32",
                    Attr::NoUnwind,
                    s.t.i32,
                    117,
                    &[sum, zero],
                );
                let result = s.m.select(entry, guard, lane, x);
                s.m.store(entry, ptr, result);
                entry
            }
            4 => {
                let float = s.m.cast(entry, Cast::Bitcast, sum, s.t.f32);
                let deriv = s.op(entry, "unary.f32", Attr::ReadNone, s.t.f32, 83, &[float]);
                let bits = s.m.cast(entry, Cast::Bitcast, deriv, s.t.i32);
                let result = s.m.select(entry, guard, bits, x);
                s.m.store(entry, ptr, result);
                entry
            }
            _ => {
                let (header, exit) = (s.m.new_block(), s.m.new_block());
                s.m.terminate(entry, Term::Br(header));
                let p = s.m.phi(header, s.t.i32);
                let next = s.m.select(header, guard, sum, p);
                s.m.set_phi(p, vec![(sum, entry), (next, header)]);
                s.m.terminate(header, Term::CondBr(other_guard, header, exit));
                s.m.store(exit, ptr, p);
                exit
            }
        };
        s.m.terminate(end, Term::Ret);
        s.m.optimise(GUARDS | DEAD);
        assert!(matches!(instruction(&s.m, sum), Op::Bin(Bin::Add, v, _) if *v == inner));
        assert!(matches!(inner, V::Inst(i) if s.m.blocks[entry].body.contains(&i)));
    }
}

// Evaluate the small integer graphs emitted by the classification and
// lane-count tests. A load represents the varying input value.
fn eval_integer(m: &Module, v: V, input: u32) -> u32 {
    if let Some((_, k)) = m.int_k(v) {
        return k as u32;
    }
    let eval = |v| eval_integer(m, v, input);
    match instruction(m, v) {
        Op::Load(_) => input,
        &Op::Cast(Cast::Bitcast, x) => eval(x),
        &Op::Bin(op, a, b) => {
            let (a, b) = (eval(a), eval(b));
            match op {
                Bin::Add => a.wrapping_add(b),
                Bin::Sub => a.wrapping_sub(b),
                Bin::Mul => a.wrapping_mul(b),
                Bin::And => a & b,
                Bin::Or => a | b,
                Bin::Xor => a ^ b,
                Bin::LShr => a >> b,
                Bin::AShr => ((a as i32) >> b) as u32,
                Bin::Shl => a << b,
                _ => panic!("unexpected binary operation {op:?}"),
            }
        }
        &Op::Cmp(p, a, b) => {
            let (a, b) = (eval(a), eval(b));
            u32::from(match p {
                pred::EQ => a == b,
                pred::NE => a != b,
                pred::IUGE => a >= b,
                pred::IULT => a < b,
                _ => panic!("unexpected comparison {p}"),
            })
        }
        &Op::Select(c, a, b) => eval(if eval(c) != 0 { a } else { b }),
        Op::Call(_, args) => match eval(args[0]) {
            code @ 8..=11 => {
                let f = f32::from_bits(eval(args[1]));
                u32::from(match code {
                    8 => f.is_nan(),
                    9 => f.is_infinite(),
                    10 => f.is_finite(),
                    11 => f.is_normal(),
                    _ => unreachable!(),
                })
            }
            31 => eval(args[1]).count_ones(),
            39 => eval(args[1]).max(eval(args[2])),
            40 => eval(args[1]).min(eval(args[2])),
            op @ (51 | 52) => {
                let offset = eval(args[2]) & 31;
                let width = (eval(args[1]) & 31).min(32 - offset);
                if width == 0 {
                    0
                } else {
                    let mask = (1u32 << width) - 1;
                    let field = (eval(args[3]) >> offset) & mask;
                    if op == 51 && field >> (width - 1) != 0 {
                        field | !mask
                    } else {
                        field
                    }
                }
            }
            code => panic!("unexpected DXIL opcode {code}"),
        },
        op => panic!("unexpected instruction {op:?}"),
    }
}

#[test]
fn every_f32_class_mask_matches_the_gcn_bits() {
    use crate::emit::lower::emit_float_class;

    let cases: [&[u32]; 10] = [
        &[0x7f80_0001, 0xffbf_ffff],
        &[0x7fc0_0000, 0xffff_ffff],
        &[0xff80_0000],
        &[0x8080_0000, 0xff7f_ffff],
        &[0x8000_0001, 0x807f_ffff],
        &[0x8000_0000],
        &[0],
        &[1, 0x007f_ffff],
        &[0x0080_0000, 0x7f7f_ffff],
        &[0x7f80_0000],
    ];
    for native in [false, true] {
        let mut s = Shader::new(false);
        let block = s.entry;
        let ptr = s.m.global("bits", s.t.i32, 3);
        let x = s.m.load(block, ptr);
        for mask in 0..=0x3ff {
            let mask_value = s.m.i32(mask | 0xffff_fc00);
            let result = emit_float_class(&mut s, block, x, mask_value, false, native);
            for (class, bits) in cases.iter().enumerate() {
                for &bits in *bits {
                    assert_eq!(
                        eval_integer(&s.m, result, bits),
                        mask >> class & 1,
                        "mask={mask:#05x}, bits={bits:#010x}, native={native}"
                    );
                }
            }
        }
        let special = calls(&s.m, block, "dx.op.isSpecialFloat.f32");
        assert_eq!(special.is_empty(), !native);
    }
}

#[test]
fn f16_round_trip_folds_only_the_widening_use_and_only_with_fast_fp() {
    for fast in [false, true] {
        let mut s = Shader::new(false);
        s.m.set_fast_fp(fast);
        let b = s.entry;
        let float = s.m.global("f", s.t.f32, 3);
        let bits = s.m.global("i", s.t.i32, 3);
        let x = s.m.load(b, float);
        let old = s.m.load(b, bits);
        let half = s.op(b, "legacyF32ToF16", Attr::ReadNone, s.t.i32, 130, &[x]);
        let lo = s.m.i32(0xffff);
        let hi = s.m.i32(0xffff_0000);
        let shift = s.m.i32(16);
        let old_hi = s.m.bin(b, Bin::And, old, hi);
        let packed_lo = s.m.bin(b, Bin::Or, old_hi, half);
        let mask_lo = s.m.bin(b, Bin::And, packed_lo, lo);
        let old_lo = s.m.bin(b, Bin::And, lo, old);
        let new_hi = s.m.bin(b, Bin::Shl, half, shift);
        let packed_hi = s.m.bin(b, Bin::Or, new_hi, old_lo);
        let high = s.m.bin(b, Bin::LShr, packed_hi, shift);
        let unsafe_mix = s.m.bin(b, Bin::Or, old, half);
        let wrong_shift = s.m.i32(15);
        let wrong_high = s.m.bin(b, Bin::LShr, packed_hi, wrong_shift);
        for h in [half, packed_lo, mask_lo, high, unsafe_mix, wrong_high] {
            let widened = s.op(b, "legacyF16ToF32", Attr::ReadNone, s.t.f32, 131, &[h]);
            s.m.store(b, float, widened);
        }
        s.m.store(b, bits, packed_hi);
        s.m.terminate(b, Term::Ret);
        s.m.optimise(FOLD | DEAD | INT_RANGE | IDIOMS);
        let kept = calls(&s.m, b, "dx.op.legacyF16ToF32");
        assert_eq!(kept.len(), if fast { 2 } else { 6 });
        let stored: Vec<_> = s.m.blocks[b]
            .body
            .iter()
            .filter_map(|&i| match s.m.insts[i as usize].op {
                Op::Store(_, v) => Some(v),
                _ => None,
            })
            .collect();
        assert_eq!(
            stored.iter().filter(|&&v| v == x).count(),
            if fast { 4 } else { 0 }
        );
        assert_eq!(stored.last(), Some(&packed_hi));
        assert_eq!(calls(&s.m, b, "dx.op.legacyF32ToF16"), [half]);
    }
}

fn count_low_ones(s: &mut Shader, b: usize, x: V, saturate: bool) -> V {
    let n31 = s.m.i32(31);
    let shift = s.m.bin(b, Bin::And, x, n31);
    let one = s.m.i32(1);
    let shifted = s.m.bin(b, Bin::Shl, one, shift);
    let mut bits = s.m.bin(b, Bin::Sub, shifted, one);
    if saturate {
        let n32 = s.m.i32(32);
        let full = s.m.i32(u32::MAX);
        let test = s.m.cmp(b, pred::IUGE, x, n32);
        bits = s.m.select(b, test, full, bits);
    }
    s.op(b, "unaryBits.i32", Attr::ReadNone, s.t.i32, 31, &[bits])
}

#[test]
fn countbits_lane_masks_fold_at_every_boundary() {
    for bound in [31, 63, 64, u32::MAX] {
        let mut s = Shader::new(false);
        let b = s.entry;
        let ptr = s.m.global("x", s.t.i32, 3);
        let input = s.m.load(b, ptr);
        let x = if bound == u32::MAX {
            input
        } else {
            let max = s.m.i32(bound);
            s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[input, max])
        };
        let zero = s.m.i32(0);
        let n32 = s.m.i32(32);
        let sub = s.m.bin(b, Bin::Sub, x, n32);
        let test = s.m.cmp(b, pred::IULT, x, n32);
        let y = s.m.select(b, test, zero, sub);
        let low = count_low_ones(&mut s, b, x, true);
        let high = count_low_ones(&mut s, b, y, true);
        let unsaturated = count_low_ones(&mut s, b, input, false);
        let sum = s.m.bin(b, Bin::Add, high, low);
        s.m.store(b, ptr, low);
        s.m.store(b, ptr, unsaturated);
        s.m.store(b, ptr, sum);
        s.m.terminate(b, Term::Ret);
        s.m.optimise(FOLD | DEAD | INT_RANGE | IDIOMS);
        let stored: Vec<_> = s.m.blocks[b]
            .body
            .iter()
            .filter_map(|&i| match s.m.insts[i as usize].op {
                Op::Store(_, v) => Some(v),
                _ => None,
            })
            .collect();
        assert!(calls(&s.m, b, "dx.op.unaryBits.i32").is_empty());
        if bound <= 64 {
            assert_eq!(stored[2], x);
        } else {
            assert_eq!(s.m.umin_limit(instruction(&s.m, stored[2])), Some((x, 64)));
        }
        for n in [0, 1, 30, 31, 32, 33, 62, 63, 64, 65, u32::MAX] {
            assert_eq!(eval_integer(&s.m, stored[0], n), n.min(bound).min(32));
            assert_eq!(eval_integer(&s.m, stored[1], n), n & 31);
            assert_eq!(eval_integer(&s.m, stored[2], n), n.min(bound).min(64));
        }
    }
}

#[test]
fn uniform_lane_reads_drop_with_their_ballot_and_helper_fallback() {
    let mut s = Shader::new(true);
    let b = s.entry;
    let i32t = s.t.i32;
    let i1t = s.t.i1;
    let zero = s.m.i32(0);
    let yes = s.m.bool(true);
    let ptr = s.m.global("out", i32t, 3);
    let handle = s.user_data_handle();
    let cb_ty = s.m.named_struct("dx.types.CBufRet.i32", vec![i32t; 4]);
    let cb = s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        cb_ty,
        59,
        &[handle, zero],
    );
    let x = s.m.extract(b, cb, 1);
    let handle = s.root_srv_handle(0);
    let loaded = raw(&mut s, b, handle, x, false);
    let loaded = s.m.extract(b, loaded, 0);
    let varied = s.op(b, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
    let four = s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
    let ballot = s.op(b, "waveActiveBallot", Attr::NoUnwind, four, 116, &[yes]);
    let lo = s.m.extract(b, ballot, 0);
    let hi = s.m.extract(b, ballot, 1);
    let flo = s.op(b, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[lo]);
    let fhi = s.op(b, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[hi]);
    let n32 = s.m.i32(32);
    let fhi = s.m.bin(b, Bin::Add, fhi, n32);
    let in_lo = s.m.cmp(b, pred::NE, lo, zero);
    let in_hi = s.m.cmp(b, pred::NE, hi, zero);
    let any = s.m.bin(b, Bin::Or, in_lo, in_hi);
    let lane = s.m.select(b, in_lo, flo, fhi);
    let lane = s.m.select(b, any, lane, varied);
    let helper = s.op(b, "isHelperLane.i1", Attr::ReadOnly, i1t, 221, &[]);
    for input in [loaded, varied] {
        let first = s.op(
            b,
            "waveReadLaneFirst.i32",
            Attr::NoUnwind,
            i32t,
            118,
            &[input],
        );
        let at = s.op(
            b,
            "waveReadLaneAt.i32",
            Attr::NoUnwind,
            i32t,
            117,
            &[input, lane],
        );
        let picked = s.m.select(b, any, at, first);
        let guarded = s.m.select(b, helper, input, picked);
        s.m.store(b, ptr, guarded);
    }
    s.m.terminate(b, Term::Ret);
    s.m.optimise(FOLD | DEAD | IDIOMS);
    for (name, opcode) in [
        ("dx.op.waveReadLaneFirst.i32", 118),
        ("dx.op.waveReadLaneAt.i32", 117),
    ] {
        let kept = calls(&s.m, b, name);
        assert_eq!(kept.len(), 1);
        let args = s.m.call_args(kept[0], name).unwrap();
        assert_eq!((s.m.int_value(args[0]), args[1]), (Some(opcode), varied));
    }
    assert_eq!(calls(&s.m, b, "dx.op.waveActiveBallot"), [ballot]);
    assert!(
        s.m.blocks[b]
            .body
            .iter()
            .any(|&i| { matches!(s.m.insts[i as usize].op, Op::Store(_, v) if v == loaded) })
    );
}

#[test]
fn group_id_broadcast_folds_but_a_potentially_mutable_buffer_does_not() {
    let mut s = Shader::new(false);
    let b = s.entry;
    let i32t = s.t.i32;
    let ptr = s.m.global("out", i32t, 3);
    let zero = s.m.i32(0);
    let group = s.op(b, "groupId.i32", Attr::ReadNone, i32t, 94, &[zero]);
    let n128 = s.m.i32(128);
    let x = s.m.bin(b, Bin::Mul, group, n128);
    let broadcast = s.op(b, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[x]);
    s.m.store(b, ptr, broadcast);
    let handle = s.root_uav_handle(0);
    let loaded = raw(&mut s, b, handle, x, false);
    let loaded = s.m.extract(b, loaded, 0);
    let broadcast = s.op(
        b,
        "waveReadLaneFirst.i32",
        Attr::NoUnwind,
        i32t,
        118,
        &[loaded],
    );
    s.m.store(b, ptr, broadcast);
    let one = s.m.i8(1);
    let four = s.m.i32(4);
    let undef = s.m.undef(i32t);
    s.op(
        b,
        "rawBufferStore.i32",
        Attr::NoUnwind,
        s.t.void,
        140,
        &[handle, x, undef, zero, undef, undef, undef, one, four],
    );
    s.m.terminate(b, Term::Ret);
    s.m.optimise(FOLD | DEAD | IDIOMS);
    assert_eq!(calls(&s.m, b, "dx.op.waveReadLaneFirst.i32"), [broadcast]);
    assert!(
        s.m.blocks[b]
            .body
            .iter()
            .any(|&i| { matches!(s.m.insts[i as usize].op, Op::Store(_, v) if v == x) })
    );
}

#[test]
fn quad_differences_keep_the_exact_pair_and_require_a_whole_pixel_quad() {
    for (pixel, whole, split) in [
        (true, true, false),
        (false, false, false),
        (true, false, false),
        (true, true, true),
    ] {
        let mut s = Shader::new(pixel);
        let b = s.entry;
        let p = s.m.global("out", s.t.f32, 3);
        let f = s.m.load(b, p);
        let x = s.m.cast(b, Cast::Bitcast, f, s.t.i32);
        let lanes = std::array::from_fn::<_, 4, _>(|lane| {
            let lane = s.m.i32(lane as u32);
            let r = s.op(
                b,
                "quadReadLaneAt.i32",
                Attr::NoUnwind,
                s.t.i32,
                122,
                &[x, lane],
            );
            s.m.cast(b, Cast::Bitcast, r, s.t.f32)
        });
        let body = if split {
            let next = s.m.new_block();
            s.m.terminate(b, Term::Br(next));
            next
        } else {
            b
        };
        if whole {
            s.m.mark_whole_quad(b);
            s.m.mark_whole_quad(body);
        }
        let pairs = [(1, 0, 85), (2, 0, 86), (3, 2, 85), (3, 1, 86), (0, 1, 0)];
        for (a, z, _) in pairs {
            let difference = s.m.bin(body, Bin::Sub, lanes[a], lanes[z]);
            s.m.store(body, p, difference);
        }
        s.m.terminate(body, Term::Ret);
        s.m.optimise(FOLD | DEAD | IDIOMS);
        let broadcast = calls(&s.m, body, "dx.op.quadReadLaneAt.f32");
        if !whole || split {
            assert!(broadcast.is_empty());
            continue;
        }
        assert_eq!(broadcast.len(), 4);
        for (&broadcast, (_, lane, der)) in broadcast.iter().zip(pairs) {
            let &[opcode, fine, pair_lane] =
                s.m.call_args(broadcast, "dx.op.quadReadLaneAt.f32")
                    .unwrap()
            else {
                panic!("expected quad read");
            };
            assert_eq!(s.m.int_value(opcode), Some(122));
            assert_eq!(s.m.int_value(pair_lane), Some(lane as i64));
            let &[opcode, input] = s.m.call_args(fine, "dx.op.unary.f32").unwrap() else {
                panic!("expected derivative");
            };
            assert_eq!(s.m.int_value(opcode), Some(der));
            assert_eq!(input, f);
        }
    }
}

#[test]
fn float_phi_removes_round_trip_bitcasts_and_preserves_integer_consumers() {
    for integer_use in [false, true] {
        let mut m = Module::default();
        let (float, i32t) = (m.float(), m.int(32));
        let entry = m.new_block();
        let above = m.new_block();
        let below = m.new_block();
        let join = m.new_block();
        let floats = m.global("floats", float, 3);
        let ints = m.global("ints", i32t, 3);
        let selector = m.load(entry, ints);
        let zero = m.i32(0);
        let selector = m.cmp(entry, pred::NE, selector, zero);
        m.terminate(entry, Term::CondBr(selector, above, below));
        let f = m.load(above, floats);
        let cast = m.cast(above, Cast::Bitcast, f, i32t);
        let nan = m.i32(0xff80_0001);
        m.terminate(above, Term::Br(join));
        m.terminate(below, Term::Br(join));
        let p = m.phi(join, i32t);
        m.set_phi(p, vec![(cast, above), (nan, below)]);
        let widened = m.cast(join, Cast::Bitcast, p, float);
        m.store(join, floats, widened);
        if integer_use {
            m.store(join, ints, p);
        }
        m.terminate(join, Term::Ret);
        m.optimise(DEAD | IDIOMS);
        let Op::Phi(incoming) = instruction(&m, p) else {
            unreachable!()
        };
        if integer_use {
            assert_eq!(m.type_of(p), i32t);
            assert_eq!(incoming, &[(cast, above), (nan, below)]);
            assert!(m.blocks[above].body.iter().any(|&i| V::Inst(i) == cast));
            assert!(m.blocks[join].body.iter().any(|&i| V::Inst(i) == widened));
        } else {
            assert_eq!(m.type_of(p), float);
            assert_eq!(incoming[0], (f, above));
            assert_eq!(
                m.f32_value(incoming[1].0).map(f32::to_bits),
                Some(0xff80_0001)
            );
            assert!(!m.blocks[above].body.iter().any(|&i| V::Inst(i) == cast));
            assert!(
                matches!(m.insts[m.blocks[join].body[0] as usize].op, Op::Store(_, v) if v == p)
            );
        }
    }
}

#[test]
fn float_join_cycles_preserve_exact_bits_and_propagate_integer_uses() {
    for integer_use in [false, true] {
        let mut m = Module::default();
        let (f32t, i32t) = (m.float(), m.int(32));
        let (entry, header, latch, exit) =
            (m.new_block(), m.new_block(), m.new_block(), m.new_block());
        let floats = m.global("floats", f32t, 3);
        let ints = m.global("ints", i32t, 3);
        let undef = m.undef(i32t);
        let neg_zero = m.i32(0x8000_0000);
        let zero = m.i32(0);
        let f = m.load(entry, floats);
        let bits = m.cast(entry, Cast::Bitcast, f, i32t);
        m.terminate(entry, Term::Br(header));
        let p = m.phi(header, i32t);
        let v = m.load(header, ints);
        let c = m.cmp(header, pred::NE, v, zero);
        m.terminate(header, Term::CondBr(c, latch, exit));
        let s = m.select(latch, c, p, neg_zero);
        let next = m.select(latch, c, s, undef);
        m.set_phi(p, vec![(bits, entry), (next, latch)]);
        if integer_use {
            m.store(latch, ints, s);
        }
        m.terminate(latch, Term::Br(header));
        let narrowed = m.cast(exit, Cast::Bitcast, p, f32t);
        m.store(exit, floats, narrowed);
        let store = V::Inst(*m.blocks[exit].body.last().unwrap());
        m.terminate(exit, Term::Ret);

        m.optimise(DEAD | IDIOMS);

        let expected = if integer_use { i32t } else { f32t };
        for joined in [p, s, next] {
            assert_eq!(m.type_of(joined), expected);
        }
        let Op::Phi(incoming) = instruction(&m, p) else {
            unreachable!()
        };
        let Op::Select(_, _, sign) = *instruction(&m, s) else {
            unreachable!()
        };
        let Op::Select(_, _, missing) = *instruction(&m, next) else {
            unreachable!()
        };
        assert_eq!(incoming[1], (next, latch));
        assert!(m.undef_value(missing));
        assert_eq!(m.type_of(missing), expected);
        if integer_use {
            assert_eq!(incoming[0], (bits, entry));
            assert_eq!(sign, neg_zero);
            assert!(matches!(instruction(&m, store), Op::Store(_, v) if *v == narrowed));
        } else {
            assert_eq!(incoming[0], (f, entry));
            assert_eq!(m.f32_value(sign).unwrap().to_bits(), 0x8000_0000);
            assert!(matches!(instruction(&m, store), Op::Store(_, v) if *v == p));
        }
    }
}

#[test]
fn linear_block_merging_preserves_store_order_and_loop_phi_edges() {
    let mut m = Module::default();
    let i32t = m.int(32);
    let (entry, preheader, header, latch, exit) = (
        m.new_block(),
        m.new_block(),
        m.new_block(),
        m.new_block(),
        m.new_block(),
    );
    let ptr = m.global("memory", i32t, 3);
    let one = m.i32(1);
    let three = m.i32(3);
    let input = m.load(entry, ptr);
    m.store(entry, ptr, one);
    let first = V::Inst(*m.blocks[entry].body.last().unwrap());
    m.terminate(entry, Term::Br(preheader));
    let seed = m.phi(preheader, i32t);
    m.set_phi(seed, vec![(input, entry)]);
    m.store(preheader, ptr, seed);
    let second = V::Inst(*m.blocks[preheader].body.last().unwrap());
    m.terminate(preheader, Term::Br(header));
    let p = m.phi(header, i32t);
    let c = m.cmp(header, pred::NE, p, three);
    m.terminate(header, Term::CondBr(c, latch, exit));
    let next = m.bin(latch, Bin::Add, p, one);
    m.set_phi(p, vec![(seed, preheader), (next, latch)]);
    m.terminate(latch, Term::Br(header));
    m.terminate(exit, Term::Ret);

    m.merge_linear_blocks();

    assert_eq!(m.reached(), [true, false, true, true, true]);
    assert_eq!(
        m.blocks[entry]
            .body
            .iter()
            .copied()
            .map(V::Inst)
            .collect::<Vec<_>>(),
        [input, first, second]
    );
    assert!(matches!(instruction(&m, second), Op::Store(_, v) if *v == input));
    assert!(
        matches!(instruction(&m, p), Op::Phi(incoming) if incoming == &[(input, entry), (next, latch)])
    );
    assert!(matches!(m.blocks[entry].term, Some(Term::Br(to)) if to == header));
    assert!(
        matches!(m.blocks[header].term, Some(Term::CondBr(_, a, b)) if (a, b) == (latch, exit))
    );
}

#[test]
fn bitfield_extract_folds_signed_unsigned_and_bounded_dynamic_offsets() {
    let mut m = Module::default();
    let b = m.new_block();
    let i32t = m.int(32);
    let ptr = m.global("input", i32t, 3);
    let v = m.load(b, ptr);
    let mask31 = m.i32(31);
    let offset = m.bin(b, Bin::And, v, mask31);
    let shifted = m.bin(b, Bin::LShr, v, offset);
    let noncontiguous = m.i32(0x1d);
    let mut cases = vec![(m.bin(b, Bin::And, shifted, noncontiguous), false)];
    for width in 1..=31 {
        let mask = m.i32((1u32 << width) - 1);
        cases.push((m.bin(b, Bin::And, mask, shifted), true));
    }
    let unbounded = m.bin(b, Bin::LShr, v, v);
    let rejected = m.bin(b, Bin::And, unbounded, mask31);
    for l in 1..=31 {
        let sh = m.i32(l);
        let left = m.bin(b, Bin::Shl, v, sh);
        for r in [l - 1, l, 31] {
            let sh = m.i32(r);
            for op in [Bin::AShr, Bin::LShr] {
                cases.push((m.bin(b, op, left, sh), r >= l));
            }
        }
    }
    m.terminate(b, Term::Ret);
    let inputs = [
        0,
        1,
        0xfedc_ba98,
        0x8000_0000,
        0x7fff_ffff,
        0xffff_ffff,
        0x8000_0001,
    ];
    let expected: Vec<_> = cases
        .iter()
        .map(|&(v, _)| inputs.map(|x| eval_integer(&m, v, x)))
        .collect();

    m.optimise(IDIOMS);

    for ((v, folded), expected) in cases.into_iter().zip(expected) {
        assert_eq!(m.call_args(v, "dx.op.tertiary.i32").is_some(), folded);
        assert_eq!(inputs.map(|x| eval_integer(&m, v, x)), expected);
    }
    assert!(matches!(instruction(&m, rejected), Op::Bin(Bin::And, ..)));
}

fn raw(s: &mut Shader, b: usize, handle: V, address: V, float: bool) -> V {
    let unused = s.m.undef(s.t.i32);
    let one = s.m.i8(1);
    let four = s.m.i32(4);
    let (name, ret) = if float {
        ("rawBufferLoad.f32", s.t.res_ret)
    } else {
        (
            "rawBufferLoad.i32",
            s.m.ty(TypeDef::Struct(
                Some("dx.types.ResRet.i32".into()),
                vec![s.t.i32; 5],
            )),
        )
    };
    s.op(
        b,
        name,
        Attr::ReadOnly,
        ret,
        139,
        &[handle, address, unused, one, four],
    )
}

#[test]
fn hoists_shared_table_reads_and_uniform_heap_handles_out_of_a_loop() {
    let mut s = Shader::new(false);
    let entry = s.entry;
    let preheader = s.m.new_block();
    let header = s.m.new_block();
    let left = s.m.new_block();
    let right = s.m.new_block();
    let latch = s.m.new_block();
    let exit = s.m.new_block();
    let zero = s.m.i32(0);
    let one = s.m.i32(1);
    let two = s.m.i32(2);
    let five = s.m.i32(5);
    let offset = s.m.i32(64);
    let last = s.m.i32(SLOT_STRIDES_COUNT - 1);
    let udata = s.user_data_handle();
    let table = s.root_srv_handle(SLOT_TABLES);
    let shifts = s.root_srv_handle(SLOT_SHIFTS);
    let i = s.m.phi(header, s.t.i32);
    let condition = s.m.cmp(header, pred::IULT, i, two);
    let next = s.m.bin(latch, Bin::Add, i, one);
    s.m.set_phi(i, vec![(zero, preheader), (next, latch)]);
    s.m.terminate(entry, Term::Br(preheader));
    s.m.terminate(preheader, Term::Br(header));
    s.m.terminate(header, Term::CondBr(condition, left, right));
    s.m.terminate(left, Term::Br(latch));
    s.m.terminate(right, Term::Br(latch));
    let repeat = s.m.cmp(latch, pred::IULT, next, five);
    s.m.terminate(latch, Term::CondBr(repeat, header, exit));
    s.m.terminate(exit, Term::Ret);

    let mut reads = Vec::new();
    for b in [left, right] {
        let row = s.op(
            b,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[udata, zero],
        );
        let base = s.m.extract(b, row, 1);
        let at = s.m.bin(b, Bin::Add, base, offset);
        let slot = s.m.bin(b, Bin::LShr, at, five);
        let address = s.m.bin(b, Bin::Shl, slot, two);
        let slot = raw(&mut s, b, table, address, true);
        let word = s.m.extract(b, slot, 0);
        let index = s.m.cast(b, Cast::Bitcast, word, s.t.i32);
        let clamped = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[index, last]);
        let shift_address = s.m.bin(b, Bin::Shl, clamped, two);
        let shift = raw(&mut s, b, shifts, shift_address, true);
        let shift = s.m.extract(b, shift, 0);
        let shift = s.m.cast(b, Cast::Bitcast, shift, s.t.i32);
        let handle = s.heap_handle(b, index, false, false, (11, 0));
        reads.push(raw(&mut s, b, handle, shift, true));
        let varying = s.m.bin(b, Bin::Add, address, i);
        raw(&mut s, b, table, varying, true);
        s.heap_handle(b, i, false, false, (11, 0));
        s.heap_handle(b, index, false, true, (11, 0));
    }

    s.m.optimise(FIXED);

    let m = &s.m;
    assert_eq!(calls(m, preheader, "dx.op.cbufferLoadLegacy.i32").len(), 1);
    assert_eq!(calls(m, preheader, "dx.op.rawBufferLoad.f32").len(), 2);
    let heaps = calls(m, preheader, "dx.op.createHandleFromHeap");
    assert_eq!(heaps.len(), 1);
    let annotations = calls(m, preheader, "dx.op.annotateHandle");
    let annotations: Vec<_> = annotations
        .into_iter()
        .filter(|&a| m.call_args(a, "dx.op.annotateHandle").unwrap()[1] == heaps[0])
        .collect();
    assert_eq!(annotations.len(), 1);
    let first_read = m.call_args(reads[0], "dx.op.rawBufferLoad.f32").unwrap();
    let second_read = m.call_args(reads[1], "dx.op.rawBufferLoad.f32").unwrap();
    assert_eq!(first_read[1], annotations[0]);
    assert_eq!(second_read[1], annotations[0]);
    let shift_load = |args: &[V]| {
        let (address, _) = m.umin_limit(instruction(m, args[2])).unwrap();
        let Op::Cast(Cast::Bitcast, shift) = *instruction(m, address) else {
            panic!("expected a bitcast from the shift table");
        };
        let Op::Extract(load, 0) = *instruction(m, shift) else {
            panic!("expected the shift table's first component");
        };
        load
    };
    assert_eq!(shift_load(first_read), shift_load(second_read));
    for b in [left, right] {
        assert_eq!(calls(m, b, "dx.op.rawBufferLoad.f32").len(), 2);
        assert_eq!(calls(m, b, "dx.op.createHandleFromHeap").len(), 2);
    }
}

#[test]
fn coalesces_two_three_and_four_raw_dwords_with_original_extracts() {
    for float in [false, true] {
        for width in 2..=4 {
            let mut s = Shader::new(false);
            let b = s.entry;
            let handle = s.root_srv_handle(3);
            let ptr = s.m.global("offset", s.t.i32, 3);
            let at = s.m.load(b, ptr);
            let bound = s.m.i32(0xfffc);
            let base = s.m.bin(b, Bin::And, at, bound);
            let mut reads = Vec::new();
            let mut extracts = Vec::new();
            for n in 0..width {
                let delta = s.m.i32(4 * n);
                let at = if n == 0 {
                    base
                } else {
                    s.m.bin(b, Bin::Add, base, delta)
                };
                let read = raw(&mut s, b, handle, at, float);
                reads.push(read);
                extracts.push(s.m.extract(b, read, 0));
            }
            s.m.terminate(b, Term::Ret);

            s.m.optimise(LOADS);

            let name = if float {
                "dx.op.rawBufferLoad.f32"
            } else {
                "dx.op.rawBufferLoad.i32"
            };
            assert_eq!(calls(&s.m, b, name), [reads[0]]);
            let mask = s.m.call_args(reads[0], name).unwrap()[4];
            assert_eq!(s.m.int_k(mask), Some((8, (1 << width) - 1)));
            for (n, v) in extracts.into_iter().enumerate() {
                assert!(matches!(instruction(&s.m, v), Op::Extract(r, lane)
                    if *r == reads[0] && *lane == n as u32));
            }
        }
    }
}

#[test]
fn raw_widening_accepts_or_offsets_only_when_they_cannot_overlap() {
    for aligned in [false, true] {
        let mut s = Shader::new(false);
        let b = s.entry;
        let handle = s.root_srv_handle(3);
        let ptr = s.m.global("offset", s.t.i32, 3);
        let at = s.m.load(b, ptr);
        let bound = s.m.i32(if aligned { 0xfff0 } else { 0xfff8 });
        let base = s.m.bin(b, Bin::And, at, bound);
        let four = s.m.i32(4);
        let eight = s.m.i32(8);
        let twelve = s.m.i32(12);
        let b4 = s.m.bin(b, Bin::Add, base, four);
        let b8 = s.m.bin(b, Bin::Or, eight, base);
        let b12 = s.m.bin(b, Bin::Or, base, twelve);
        let first = raw(&mut s, b, handle, base, false);
        let second = raw(&mut s, b, handle, b4, false);
        let third = raw(&mut s, b, handle, b8, false);
        let fourth = raw(&mut s, b, handle, b12, false);
        let value = s.m.extract(b, fourth, 0);
        s.m.terminate(b, Term::Ret);

        s.m.optimise(LOADS);

        let name = "dx.op.rawBufferLoad.i32";
        let (remaining, mask, read, lane) = if aligned {
            (vec![first], 15, first, 3)
        } else {
            (vec![first, third, fourth], 3, fourth, 0)
        };
        assert!(!remaining.contains(&second));
        assert_eq!(calls(&s.m, b, name), remaining);
        assert_eq!(
            s.m.int_k(s.m.call_args(first, name).unwrap()[4]),
            Some((8, mask))
        );
        assert!(
            matches!(instruction(&s.m, value), Op::Extract(r, n) if (*r, *n) == (read, lane))
        );
    }
}

#[test]
fn raw_widening_can_continue_through_a_linear_edge_until_a_barrier() {
    for barrier in [false, true] {
        let mut s = Shader::new(false);
        let b = s.entry;
        let next = s.m.new_block();
        let handle = s.root_srv_handle(3);
        let zero = s.m.i32(0);
        let four = s.m.i32(4);
        let first = raw(&mut s, b, handle, zero, false);
        s.m.terminate(b, Term::Br(next));
        if barrier {
            s.op(next, "barrier", Attr::NoDuplicate, s.t.void, 80, &[four]);
        }
        let second = raw(&mut s, next, handle, four, false);
        let a = s.m.extract(next, first, 0);
        let z = s.m.extract(next, second, 0);
        let sum = s.m.bin(next, Bin::Add, a, z);
        let ptr = s.m.global("output", s.t.i32, 3);
        s.m.store(next, ptr, sum);
        s.m.terminate(next, Term::Ret);

        s.m.optimise(FOLD | DEAD | LOADS);

        assert!(!s.m.reached()[next]);
        let expected = if barrier { vec![first, second] } else { vec![first] };
        assert_eq!(calls(&s.m, b, "dx.op.rawBufferLoad.i32"), expected);
        let component = if barrier { (second, 0) } else { (first, 1) };
        assert!(matches!(instruction(&s.m, z), Op::Extract(r, n) if (*r, *n) == component));
    }
}

#[test]
fn joins_adjacent_masked_reads_and_offsets_each_extract() {
    let mut s = Shader::new(false);
    let b = s.entry;
    let handle = s.root_srv_handle(3);
    let zero = s.m.i32(0);
    let eight = s.m.i32(8);
    let mask2 = s.m.i8(3);
    let reads = [
        raw(&mut s, b, handle, zero, false),
        raw(&mut s, b, handle, eight, false),
    ];
    let mut extracts = Vec::new();
    for read in reads {
        let V::Inst(i) = read else { unreachable!() };
        let Op::Call(_, args) = &mut s.m.insts[i as usize].op else {
            unreachable!()
        };
        args[4] = mask2;
        extracts.push(s.m.extract(b, read, 0));
        extracts.push(s.m.extract(b, read, 1));
    }
    s.m.terminate(b, Term::Ret);

    s.m.optimise(LOADS);

    let name = "dx.op.rawBufferLoad.i32";
    assert_eq!(calls(&s.m, b, name), [reads[0]]);
    assert_eq!(
        s.m.int_k(s.m.call_args(reads[0], name).unwrap()[4]),
        Some((8, 15))
    );
    for (lane, v) in extracts.into_iter().enumerate() {
        assert!(matches!(instruction(&s.m, v), Op::Extract(r, n)
            if *r == reads[0] && *n == lane as u32));
    }
}

#[test]
fn late_reuse_requires_a_dominating_immutable_load() {
    for (dominating, immutable, enabled) in [
        (true, true, true),
        (true, true, false),
        (true, false, true),
        (false, true, true),
    ] {
        let mut s = Shader::new(false);
        let entry = s.entry;
        let left = s.m.new_block();
        let right = s.m.new_block();
        let first_block = if dominating { entry } else { left };
        let handle = s.root_srv_handle(if immutable { SLOT_TABLES } else { 3 });
        let ptr = s.m.global("varying", s.t.i32, 3);
        let i = s.m.load(entry, ptr);
        let bound = s.m.i32(252);
        let at = s.m.bin(entry, Bin::And, i, bound);
        let four = s.m.i32(4);
        let next = s.m.bin(entry, Bin::Add, at, four);
        let zero = s.m.i32(0);
        let cond = s.m.cmp(entry, pred::NE, i, zero);
        let first = raw(&mut s, first_block, handle, at, false);
        let mask2 = s.m.i8(3);
        let V::Inst(first_id) = first else { unreachable!() };
        let Op::Call(_, args) = &mut s.m.insts[first_id as usize].op else {
            unreachable!()
        };
        args[4] = mask2;
        let value = s.m.extract(first_block, first, 0);
        // The table stays immutable even with a store through an
        // arbitrary UAV. An ordinary raw resource may alias it.
        let uav = s.root_uav_handle(3);
        let mask1 = s.m.i8(1);
        let undef = s.m.undef(s.t.i32);
        s.op(
            first_block,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            s.t.void,
            140,
            &[uav, at, undef, value, undef, undef, undef, mask1, four],
        );
        s.m.terminate(entry, Term::CondBr(cond, left, right));
        s.m.terminate(left, Term::Ret);
        let a = raw(&mut s, right, handle, at, false);
        let b = raw(&mut s, right, handle, next, false);
        let x = s.m.extract(right, a, 0);
        let y = s.m.extract(right, b, 0);
        s.m.store(right, ptr, x);
        s.m.store(right, ptr, y);
        s.m.terminate(right, Term::Ret);

        let extra = if enabled { GUARDS } else { 0 };
        s.m.optimise(DEAD | FIXED | LOADS | REUSE | extra);

        let name = "dx.op.rawBufferLoad.i32";
        assert_eq!(calls(&s.m, first_block, name), [first]);
        if dominating && immutable && enabled {
            assert!(calls(&s.m, right, name).is_empty());
            assert!(matches!(instruction(&s.m, y), Op::Extract(r, 1) if *r == first));
        } else {
            assert_eq!(calls(&s.m, right, name), [a]);
            assert!(matches!(instruction(&s.m, y), Op::Extract(r, 1) if *r == a));
        }
    }
}

#[test]
fn raw_coalescing_respects_stores_atomics_barriers_and_status() {
    for hazard in 0..5 {
        let mut s = Shader::new(false);
        let b = s.entry;
        let index = s.m.i32(0);
        let four = s.m.i32(4);
        let handle = s.heap_handle(b, index, false, false, (11 | 0x1000, 0));
        let first = raw(&mut s, b, handle, index, true);
        s.m.extract(b, first, 0);
        let ptr = s.m.global("may_alias", s.t.i32, 3);
        match hazard {
            0 => s.m.store(b, ptr, four),
            1 => {
                s.m.atomic(b, super::super::Rmw::Add, ptr, four);
            }
            2 => {
                s.op(b, "barrier", Attr::NoDuplicate, s.t.void, 80, &[four]);
            }
            3 => {
                s.m.extract(b, first, 4);
            }
            _ => {
                s.m.extract(b, first, 1);
            }
        }
        let second = raw(&mut s, b, handle, four, true);
        s.m.extract(b, second, 0);
        s.m.terminate(b, Term::Ret);

        s.m.optimise(LOADS);

        assert_eq!(calls(&s.m, b, "dx.op.rawBufferLoad.f32"), [first, second]);
    }
}

#[test]
fn shifted_reads_share_one_bound_and_keep_per_lane_wrap() {
    const LIMIT: u32 = 0x7fff_ffc0;
    for mask in [12, 0x7fff_0000, LIMIT] {
        let mut s = Shader::new(false);
        let b = s.entry;
        let p = s.m.global("offset", s.t.i32, 3);
        let base = s.m.load(b, p);
        let bits = s.m.i32(mask);
        let shift = s.m.bin(b, Bin::And, base, bits);
        let limit = s.m.i32(LIMIT);
        for lane in 0..8 {
            let delta = s.m.i32(lane * 4);
            let off = s.m.bin(b, Bin::Add, base, delta);
            let sum = s.m.bin(b, Bin::Add, shift, off);
            let args = if lane % 2 == 0 {
                [off, sum]
            } else {
                [sum, off]
            };
            let max = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 39, &args);
            let addr = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[limit, max]);
            s.m.store(b, p, addr);
        }
        s.m.terminate(b, Term::Ret);
        s.m.optimise(INT_RANGE | GUARDS | REUSE | DEAD);
        let mut bounds = 0;
        let mut lanes = 0;
        for &id in &s.m.blocks[b].body {
            match s.m.insts[id as usize].op {
                Op::Bin(Bin::Sub, ..) => bounds += 1,
                Op::Store(_, addr) => {
                    for base in [
                        0u32,
                        4,
                        12,
                        LIMIT / 2,
                        LIMIT - 4,
                        LIMIT,
                        LIMIT + 4,
                        0x8000_0000,
                        0xffff_fff8,
                        u32::MAX,
                    ] {
                        let off = base.wrapping_add(lanes * 4);
                        let expected = off.max(off.wrapping_add(base & mask)).min(LIMIT);
                        assert_eq!(eval_integer(&s.m, addr, base), expected);
                    }
                    lanes += 1;
                }
                _ => {}
            }
        }
        assert_eq!((lanes, bounds), (8, 1));
    }
}

#[test]
fn shifted_reads_preserve_unbounded_shifts_and_shared_intermediates() {
    for (bounded, keep_sum, keep_max) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut s = Shader::new(false);
        let b = s.entry;
        let p = s.m.global("offset", s.t.i32, 3);
        let q = s.m.global("shift", s.t.i32, 3);
        let off = s.m.load(b, p);
        let input = s.m.load(b, q);
        let mask = s.m.i32(12);
        let shift = if bounded {
            s.m.bin(b, Bin::And, input, mask)
        } else {
            input
        };
        let sum = s.m.bin(b, Bin::Add, off, shift);
        let max = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 39, &[off, sum]);
        let limit = s.m.i32(0x7fff_ffc0);
        let addr = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[max, limit]);
        if keep_sum {
            s.m.store(b, p, sum);
        }
        if keep_max {
            s.m.store(b, p, max);
        }
        s.m.store(b, p, addr);
        s.m.terminate(b, Term::Ret);
        s.m.share_view_shift_bounds();
        assert!(matches!(instruction(&s.m, sum), Op::Bin(Bin::Add, ..)));
        assert_eq!(
            s.m.binary_i32_operands(instruction(&s.m, max), 39),
            Some((off, sum))
        );
        assert_eq!(
            s.m.binary_i32_operands(instruction(&s.m, addr), 40),
            Some((max, limit))
        );
    }
}

#[test]
fn raw_coalescing_does_not_assume_wrapping_or_saturating_adds_are_affine() {
    for bound in [u32::MAX - 3, 0x7fff_fffc] {
        let mut s = Shader::new(false);
        let b = s.entry;
        let handle = s.root_srv_handle(3);
        let ptr = s.m.global("offset", s.t.i32, 3);
        let at = s.m.load(b, ptr);
        let bound = s.m.i32(bound);
        let base = s.m.bin(b, Bin::And, at, bound);
        let four = s.m.i32(4);
        let address = s.m.bin(b, Bin::Add, base, four);
        let a = raw(&mut s, b, handle, base, true);
        let c = raw(&mut s, b, handle, address, true);
        s.m.terminate(b, Term::Ret);

        s.m.optimise(LOADS);

        assert_eq!(calls(&s.m, b, "dx.op.rawBufferLoad.f32"), [a, c]);
    }
}

#[test]
fn coalesces_guarded_offsets_from_tagged_heap_entries_and_view_shifts() {
    let mut s = Shader::new(false);
    let b = s.entry;
    let table = s.root_srv_handle(SLOT_TABLES);
    let shifts = s.root_srv_handle(SLOT_SHIFTS);
    let zero = s.m.i32(0);
    let two = s.m.i32(2);
    let four = s.m.i32(4);
    let top = s.m.i32(31);
    let last = s.m.i32(SLOT_STRIDES_COUNT - 1);
    let read = raw(&mut s, b, table, zero, true);
    let word = s.m.extract(b, read, 0);
    let word = s.m.cast(b, Cast::Bitcast, word, s.t.i32);
    let tag = s.m.bin(b, Bin::LShr, word, top);
    let in_heap = s.m.cmp(b, pred::NE, tag, zero);
    let heap_offset = s.m.bin(b, Bin::Shl, word, four);
    let index = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[word, last]);
    let address = s.m.bin(b, Bin::Shl, index, two);
    let shift = raw(&mut s, b, shifts, address, true);
    let bias = s.m.extract(b, shift, 0);
    let bias = s.m.cast(b, Cast::Bitcast, bias, s.t.i32);
    let base = s.m.select(b, in_heap, heap_offset, bias);
    let handle = s.heap_handle(b, word, false, false, (11, 0));
    let ptr = s.m.global("offset", s.t.i32, 3);
    let dynamic = s.m.load(b, ptr);
    let mask = s.m.i32(0x7ffc);
    let dynamic = s.m.bin(b, Bin::And, dynamic, mask);
    let mut loads = Vec::new();
    for k in [4, 8, 12, 16] {
        let delta = s.m.i32(k);
        let off = s.m.bin(b, Bin::Add, dynamic, delta);
        let sum = if k == 8 {
            s.m.bin(b, Bin::Add, off, base)
        } else {
            s.m.bin(b, Bin::Add, base, off)
        };
        let wrapped = s.m.cmp(b, pred::IULT, sum, base);
        let guarded = s.m.select(b, wrapped, off, sum);
        let load = raw(&mut s, b, handle, guarded, true);
        loads.push(load);
        s.m.extract(b, load, 0);
    }
    s.m.terminate(b, Term::Ret);

    s.m.optimise(LOADS);

    let name = "dx.op.rawBufferLoad.f32";
    assert_eq!(calls(&s.m, b, name), [read, shift, loads[0]]);
    assert_eq!(
        s.m.int_k(s.m.call_args(loads[0], name).unwrap()[4]),
        Some((8, 15))
    );
}

#[test]
fn proves_overflow_guards_with_bounded_phi_and_variable_arithmetic() {
    let mut m = Module::default();
    let entry = m.new_block();
    let left = m.new_block();
    let right = m.new_block();
    let join = m.new_block();
    let ty = m.int(32);
    let ptr = m.global("offsets", ty, 3);
    let x = m.load(entry, ptr);
    let y = m.load(entry, ptr);
    let limit = m.i32(15);
    let zero = m.i32(0);
    let flag = m.i32(32);
    let cond = m.cmp(entry, pred::NE, x, zero);
    m.terminate(entry, Term::CondBr(cond, left, right));
    let small = m.bin(left, Bin::And, x, limit);
    let bounded_or = m.bin(left, Bin::Or, small, flag);
    let other = m.bin(right, Bin::And, y, limit);
    m.terminate(left, Term::Br(join));
    m.terminate(right, Term::Br(join));
    let phi = m.phi(join, ty);
    m.set_phi(phi, vec![(bounded_or, left), (other, right)]);
    let ambiguous = m.phi(join, ty);
    m.set_phi(ambiguous, vec![(bounded_or, left), (y, right)]);
    let bound = m.bin(join, Bin::And, y, limit);
    let product = m.bin(join, Bin::Mul, phi, bound);
    let safe = m.bin(join, Bin::Add, product, phi);
    let unsafe_sum = m.bin(join, Bin::Add, ambiguous, bound);
    let high = m.i32(u32::MAX - 15);
    let at_limit = m.bin(join, Bin::Add, high, bound);
    let false_value = m.bool(false);
    for (sum, base, expected) in [
        (safe, phi, Some(false_value)),
        (safe, product, Some(false_value)),
        (safe, bound, None),
        (unsafe_sum, bound, None),
        (at_limit, bound, Some(false_value)),
    ] {
        let V::Inst(compare) = m.cmp(join, pred::IULT, sum, base) else {
            unreachable!()
        };
        assert_eq!(m.simplify_integer(compare, &mut false), expected);
    }
}

#[test]
fn preserves_overflow_fallback_only_when_it_can_change_the_address() {
    let mut s = Shader::new(false);
    let b = s.entry;
    let ptr = s.m.global("offset", s.t.i32, 3);
    let x = s.m.load(b, ptr);
    let mask = s.m.i32(255);
    let clipped = s.m.bin(b, Bin::And, x, mask);
    let bias = s.m.i32(12);
    let checked = s.m.bin(b, Bin::Add, clipped, bias);
    let unchecked = s.m.bin(b, Bin::Add, x, bias);
    let safe = s.op(
        b,
        "binary.i32",
        Attr::ReadNone,
        s.t.i32,
        39,
        &[clipped, checked],
    );
    let unsafe_addr = s.op(
        b,
        "binary.i32",
        Attr::ReadNone,
        s.t.i32,
        39,
        &[x, unchecked],
    );
    s.m.store(b, ptr, safe);
    s.m.store(b, ptr, unsafe_addr);
    s.m.terminate(b, Term::Ret);

    s.m.optimise(INT_RANGE | DEAD);

    let stores: Vec<_> = s.m.blocks[b]
        .body
        .iter()
        .filter_map(|&i| match s.m.insts[i as usize].op {
            Op::Store(_, v) => Some(v),
            _ => None,
        })
        .collect();
    assert_eq!(stores, [checked, unsafe_addr]);
}

#[test]
fn removes_alignment_masks_only_from_aligned_offsets() {
    let mut m = Module::default();
    let b = m.new_block();
    let ty = m.int(32);
    let ptr = m.global("address", ty, 3);
    let x = m.load(b, ptr);
    let four = m.i32(4);
    let twelve = m.i32(12);
    let mask = m.i32(!3);
    let base = m.bin(b, Bin::Shl, x, four);
    let aligned = m.bin(b, Bin::Add, base, twelve);
    let unknown = m.bin(b, Bin::Add, x, twelve);
    let a = m.bin(b, Bin::And, aligned, mask);
    let u = m.bin(b, Bin::And, unknown, mask);
    m.store(b, ptr, a);
    m.store(b, ptr, u);
    m.terminate(b, Term::Ret);

    m.optimise(INT_RANGE | DEAD);

    assert_eq!(m.blocks[b].body.len(), 7);
    assert!(
        m.blocks[b]
            .body
            .iter()
            .any(|&i| { matches!(m.insts[i as usize].op, Op::Store(_, v) if v == aligned) })
    );
    assert!(matches!(instruction(&m, u), Op::Bin(Bin::And, v, _) if *v == unknown));
}

#[test]
fn removes_descriptor_clamps_and_masks_that_cannot_change_the_address() {
    let mut m = Module::default();
    let b = m.new_block();
    let t = m.int(32);
    let f_ty = m.func_ty(t, vec![t; 3]);
    let umin = m.function("dx.op.binary.i32", f_ty, Some(Attr::ReadNone), false);
    let ptr = m.global("address", t, 3);
    let x = m.load(b, ptr);
    let opcode = m.i32(40);
    let tight = m.i32(606_782);
    let loose = m.i32(999_999);
    let five = m.i32(5);
    let two = m.i32(2);
    let max_byte = m.i32(2_147_483_584);
    let index = m.bin(b, Bin::LShr, x, five);
    let byte = m.bin(b, Bin::Shl, index, two);
    let redundant_byte_clamp = m.call(b, umin, vec![opcode, byte, max_byte]);
    let loose_clamp = m.call(b, umin, vec![opcode, index, loose]);
    let tight_clamp = m.call(b, umin, vec![opcode, tight, loose_clamp]);
    let redundant_slot_clamp = m.call(b, umin, vec![opcode, tight_clamp, loose]);
    let bounded = m.bin(b, Bin::Shl, redundant_slot_clamp, two);
    let all_possible_bits = m.i32(0x3f_ffff);
    let redundant_mask = m.bin(b, Bin::And, bounded, all_possible_bits);
    m.store(b, ptr, redundant_byte_clamp);
    m.store(b, ptr, redundant_mask);
    m.terminate(b, Term::Ret);

    m.optimise(INT_RANGE | DEAD);

    assert!(
        matches!(instruction(&m, tight_clamp), Op::Call(_, args) if args == &[opcode, tight, index])
    );
    assert!(matches!(instruction(&m, bounded), Op::Bin(Bin::Shl, v, _) if *v == tight_clamp));
    let stores: Vec<_> = m.blocks[b]
        .body
        .iter()
        .filter_map(|&i| match m.insts[i as usize].op {
            Op::Store(_, v) => Some(v),
            _ => None,
        })
        .collect();
    assert_eq!(stores, [byte, bounded]);
    assert_eq!(m.blocks[b].body.len(), 7);
}

#[test]
fn keeps_bounds_that_can_change_a_value_and_handles_wrapping_arithmetic() {
    let mut m = Module::default();
    let b = m.new_block();
    let t = m.int(32);
    let f_ty = m.func_ty(t, vec![t; 3]);
    let binary = m.function("dx.op.binary.i32", f_ty, Some(Attr::ReadNone), false);
    let ptr = m.global("address", t, 3);
    let x = m.load(b, ptr);
    let umin = m.i32(40);
    let umax = m.i32(39);
    let limit = m.i32(255);
    let mask_with_hole = m.i32(253);
    let upper = m.i32(1 << 31);
    let two = m.i32(2);
    let addend = m.i32(u32::MAX - 127);
    let clipped = m.bin(b, Bin::And, x, limit);
    let wrapping = m.bin(b, Bin::Add, clipped, addend);
    let clamp = m.call(b, binary, vec![umin, wrapping, limit]);
    let product = m.bin(b, Bin::Mul, clipped, upper);
    let product_clamp = m.call(b, binary, vec![umin, product, limit]);
    let unbounded = m.call(b, binary, vec![umax, clipped, upper]);
    let max_clamp = m.call(b, binary, vec![umin, unbounded, limit]);
    let mask = m.bin(b, Bin::And, clipped, mask_with_hole);
    let nonwrapping = m.bin(b, Bin::Mul, clipped, two);
    let exact_limit = m.i32(510);
    let redundant = m.call(b, binary, vec![umin, nonwrapping, exact_limit]);
    let constant_min = m.call(b, binary, vec![umin, exact_limit, limit]);

    for v in [clamp, product_clamp, max_clamp, mask] {
        let V::Inst(i) = v else { unreachable!() };
        let mut changed = false;
        assert_eq!(m.simplify_integer(i, &mut changed), None);
        assert!(!changed);
    }
    for (v, expected) in [(redundant, nonwrapping), (constant_min, limit)] {
        let V::Inst(i) = v else { unreachable!() };
        let mut changed = false;
        assert_eq!(m.simplify_integer(i, &mut changed), Some(expected));
        assert!(!changed);
    }
}

#[test]
fn drops_unused_intrinsic_declaration_with_integer_folding_alone() {
    let mut m = Module::default();
    let b = m.new_block();
    let t = m.int(32);
    let ty = m.func_ty(t, vec![t; 3]);
    let umin = m.function("dx.op.binary.i32", ty, Some(Attr::ReadNone), false);
    let opcode = m.i32(40);
    let zero = m.i32(0);
    let one = m.i32(1);
    m.call(b, umin, vec![opcode, one, zero]);
    m.terminate(b, Term::Ret);

    m.optimise(INT_RANGE);

    assert!(m.blocks[b].body.is_empty());
    assert!(m.funcs.is_empty());
}

#[test]
fn composes_integer_casts_without_changing_sign_bits() {
    let mut m = Module::default();
    let b = m.new_block();
    let t8 = m.int(8);
    let t16 = m.int(16);
    let t32 = m.int(32);
    let t64 = m.int(64);
    let ptr = m.global("word", t16, 3);
    let x = m.load(b, ptr);
    let zext = m.cast(b, Cast::ZExt, x, t32);
    let sext = m.cast(b, Cast::SExt, x, t32);
    let tests = [
        (m.cast(b, Cast::SExt, zext, t64), Cast::ZExt, x),
        (m.cast(b, Cast::ZExt, zext, t64), Cast::ZExt, x),
        (m.cast(b, Cast::SExt, sext, t64), Cast::SExt, x),
        (m.cast(b, Cast::ZExt, sext, t64), Cast::ZExt, sext),
        (m.cast(b, Cast::Trunc, sext, t8), Cast::Trunc, x),
    ];
    let wide = m.cast(b, Cast::SExt, x, t64);
    let narrower = m.cast(b, Cast::Trunc, wide, t32);
    let original = m.cast(b, Cast::Trunc, wide, t16);
    m.store(b, ptr, original);
    m.terminate(b, Term::Ret);

    m.optimise(INT_RANGE);

    for (result, cast, operand) in tests.into_iter().chain([(narrower, Cast::SExt, x)]) {
        assert!(
            matches!(instruction(&m, result), Op::Cast(c, v) if *c == cast && *v == operand)
        );
    }
    let last = *m.blocks[b].body.last().unwrap();
    assert!(matches!(m.insts[last as usize].op, Op::Store(_, v) if v == x));
}

#[test]
fn fast_fp_folds_identities_fmad_and_legacy_f16_mask() {
    let mut m = Module::default();
    m.set_fast_fp(true);
    let b = m.new_block();
    let f32t = m.float();
    let i32t = m.int(32);
    let ptr_f = m.global("x", f32t, 3);
    let x = m.load(b, ptr_f);
    let zero = m.f32(0.0f32.to_bits());
    let one = m.f32(1.0f32.to_bits());
    let two = m.f32(2.0f32.to_bits());
    let four = m.f32(4.0f32.to_bits());

    // Identities & constant folding
    let add0 = m.bin(b, Bin::Add, x, zero);
    let mul1 = m.bin(b, Bin::Mul, add0, one);
    let div4 = m.bin(b, Bin::SDiv, mul1, four);
    let kfold = m.bin(b, Bin::Mul, two, four);
    // FMad(x, 1.0, kfold) -> Add(x, 8.0)
    let fmad_ty = m.func_ty(f32t, vec![i32t, f32t, f32t, f32t]);
    let fmad_fn = m.function("dx.op.tertiary.f32", fmad_ty, Some(Attr::ReadNone), false);
    let op46 = m.i32(46);
    let fmad_id = m.call(b, fmad_fn, vec![op46, div4, one, kfold]);
    // legacyF32ToF16(f) & 0xFFFF -> legacyF32ToF16(f)
    let f16_ty = m.func_ty(i32t, vec![i32t, f32t]);
    let f16_fn = m.function("dx.op.legacyF32ToF16", f16_ty, Some(Attr::ReadNone), false);
    let op130 = m.i32(130);
    let h = m.call(b, f16_fn, vec![op130, fmad_id]);
    let mask16 = m.i32(0xFFFF);
    let masked = m.bin(b, Bin::And, h, mask16);
    let ptr_i = m.global("out", i32t, 3);
    m.store(b, ptr_f, div4);
    m.store(b, ptr_i, masked);
    m.terminate(b, Term::Ret);

    m.optimise(DEAD | FOLD | REUSE | INT_RANGE);

    // div4 became Mul(x, 0.25), fmad_id became Add(div4, 8.0), masked became h
    assert!(matches!(
        instruction(&m, div4),
        Op::Bin(Bin::Mul, a, c) if *a == x && m.f32_value(*c) == Some(0.25)
    ));
    assert!(matches!(
        instruction(&m, fmad_id),
        Op::Bin(Bin::Add, a, c) if *a == div4 && m.f32_value(*c) == Some(8.0)
    ));
    let last = *m.blocks[b].body.last().unwrap();
    assert!(matches!(m.insts[last as usize].op, Op::Store(_, v) if v == h));
    assert!(m.funcs.iter().all(|f| f.name != "dx.op.tertiary.f32"));
}

#[test]
fn retypes_selects_without_fast_math_or_changing_constant_bits() {
    let mut m = Module::default();
    let b = m.new_block();
    let f32t = m.float();
    let i32t = m.int(32);
    let fptr = m.global("floats", f32t, 3);
    let iptr = m.global("ints", i32t, 3);
    let x = m.load(b, fptr);
    let y = m.load(b, fptr);
    let z = m.load(b, iptr);
    let zero = m.i32(0);
    let cond = m.cmp(b, pred::NE, z, zero);
    let xi = m.cast(b, Cast::Bitcast, x, i32t);
    let yi = m.cast(b, Cast::Bitcast, y, i32t);
    let zf = m.cast(b, Cast::Bitcast, z, f32t);
    let both_bits = m.select(b, cond, xi, yi);
    let both = m.cast(b, Cast::Bitcast, both_bits, f32t);
    let signed_zero = m.i32(0x8000_0000);
    let mixed_bits = m.select(b, cond, signed_zero, yi);
    let mixed = m.cast(b, Cast::Bitcast, mixed_bits, f32t);
    let payload = m.f32(0x7fc0_1234);
    let floats = m.select(b, cond, zf, payload);
    let reversed = m.cast(b, Cast::Bitcast, floats, i32t);
    m.store(b, fptr, both);
    m.store(b, fptr, mixed);
    m.store(b, iptr, reversed);
    m.terminate(b, Term::Ret);

    m.optimise(FOLD | DEAD);

    assert!(
        matches!(instruction(&m, both), Op::Select(c, a, b) if (*c, *a, *b) == (cond, x, y))
    );
    assert!(matches!(instruction(&m, mixed), Op::Select(c, a, b)
        if *c == cond && *b == y && m.f32_value(*a).unwrap().to_bits() == 0x8000_0000));
    assert!(matches!(instruction(&m, reversed), Op::Select(c, a, b)
        if *c == cond && *a == z && m.int_k(*b) == Some((32, 0x7fc0_1234))));
    assert!(
        m.blocks[b]
            .body
            .iter()
            .all(|&i| !matches!(m.insts[i as usize].op, Op::Cast(..)))
    );
}

#[test]
fn scaled_integer_guard_requires_the_same_conversion_and_positive_scale() {
    for cast in [Cast::UiToFp, Cast::SiToFp] {
        for passes in [DEAD, FOLD | DEAD] {
            let mut s = Shader::new(false);
            let b = s.entry;
            let p = s.m.global("bits", s.t.i32, 3);
            let out = s.m.global("out", s.t.f32, 3);
            let raw = s.m.load(b, p);
            let x = s.m.cast(b, cast, raw, s.t.f32);
            let bits = s.m.cast(b, Cast::Bitcast, raw, s.t.f32);
            let zero = s.m.f32(0);
            let neg_zero = s.m.f32((-0.0f32).to_bits());
            let k = s.m.f32((1.0f32 / 255.0).to_bits());
            let check = s.m.cmp(b, pred::OEQ, x, zero);
            let other = s.m.cmp(b, pred::OEQ, zero, bits);
            let mut expected = Vec::new();
            for (test, z, a, bval, safe) in [
                (check, zero, x, k, true),
                (check, zero, k, x, true),
                (other, zero, x, k, false),
                (other, zero, bits, k, false),
                (check, neg_zero, x, k, false),
                (check, zero, x, bits, false),
            ] {
                let product = s.m.bin(b, Bin::Mul, a, bval);
                let guarded = s.m.select(b, test, z, product);
                s.m.store(b, out, guarded);
                expected.push(if safe && passes & FOLD != 0 {
                    product
                } else {
                    guarded
                });
            }
            for k in [-2.0, -0.0, f32::INFINITY, f32::NAN, f32::from_bits(1)] {
                let scale = s.m.f32(k.to_bits());
                let product = s.m.bin(b, Bin::Mul, x, scale);
                let guarded = s.m.select(b, check, zero, product);
                s.m.store(b, out, guarded);
                expected.push(guarded);
            }
            s.m.terminate(b, Term::Ret);
            s.m.optimise(passes);
            let stored: Vec<_> = s.m.blocks[b]
                .body
                .iter()
                .filter_map(|&i| match s.m.insts[i as usize].op {
                    Op::Store(_, value) => Some(value),
                    _ => None,
                })
                .collect();
            assert_eq!(stored, expected, "{cast:?} passes={passes}");
        }
    }
}

#[test]
fn discard_cleanup_does_not_change_a_clean_pixel_shader() {
    let mut s = Shader::new(true);
    let b = s.entry;
    let zero = s.m.i32(0);
    let col = s.m.i8(0);
    s.op(b, "storeOutput.i32", Attr::NoUnwind, s.t.void, 5, &[zero, zero, col, zero]);
    s.m.terminate(b, Term::Ret);
    let before = s.m.write();
    s.m.dedup_discards();
    assert_eq!(before, s.m.write());
}

#[test]
fn late_discards_are_exact_local_and_pixel_only() {
    for pixel in [true, false] {
        let mut s = Shader::new(pixel);
        let b = s.entry;
        let end = s.m.new_block();
        let p = s.m.global("input", s.t.i32, 3);
        let x = s.m.load(b, p);
        let zero = s.m.i32(0);
        let one = s.m.i32(1);
        let no = s.m.bool(false);
        let a = s.m.cmp(b, pred::NE, x, zero);
        let other = s.m.cmp(b, pred::NE, x, one);
        let value = s.m.select(b, a, x, one);
        let col = s.m.int(8);
        let col = s.m.int_const(col, 0);
        let void = s.t.void;
        let first = s.op(b, "discard", Attr::NoUnwind, void, 82, &[a]);
        let store = s.op(b, "storeOutput.i32", Attr::NoUnwind, void, 5, &[zero, zero, col, value]);
        let duplicate = s.op(b, "discard", Attr::NoUnwind, void, 82, &[a]);
        let different = s.op(b, "discard", Attr::NoUnwind, void, 82, &[other]);
        let never = s.op(b, "discard", Attr::NoUnwind, void, 82, &[no]);
        let store2 = s.op(b, "storeOutput.i32", Attr::NoUnwind, void, 5, &[one, zero, col, value]);
        s.m.terminate(b, Term::Br(end));
        let later = s.op(end, "discard", Attr::NoUnwind, void, 82, &[a]);
        s.m.terminate(end, Term::Ret);
        s.m.optimise(DEAD);
        let calls = |block: usize| s.m.blocks[block].body.iter().copied()
            .filter(|&id| matches!(s.m.insts[id as usize].op, Op::Call(..)))
            .map(V::Inst).collect::<Vec<_>>();
        if pixel {
            assert_eq!(calls(b), [first, store, different, store2]);
        } else {
            assert_eq!(calls(b), [first, store, duplicate, different, never, store2]);
        }
        assert_eq!(calls(end), [later]);
        for call in [store, store2] {
            assert!(matches!(s.m.op_of(call), Some(Op::Call(_, args)) if args[4] == value));
        }
    }
}

#[test]
fn scaled_integer_guard_does_not_introduce_explicit_fmad() {
    let mut s = Shader::new(false);
    let b = s.entry;
    let p = s.m.global("bits", s.t.i32, 3);
    let out = s.m.global("out", s.t.f32, 3);
    let raw = s.m.load(b, p);
    let x = s.m.cast(b, Cast::UiToFp, raw, s.t.f32);
    let zero = s.m.f32(0);
    let k = s.m.f32((1.0f32 / 255.0).to_bits());
    let bias = s.m.f32(0.5f32.to_bits());
    let test = s.m.cmp(b, pred::OEQ, zero, x);
    let product = s.m.bin(b, Bin::Mul, x, k);
    let guarded = s.m.select(b, test, zero, product);
    let sum = s.m.bin(b, Bin::Add, guarded, bias);
    s.m.store(b, out, sum);
    s.m.terminate(b, Term::Ret);
    s.m.set_fast_fp(true);
    s.m.set_allow_fmad_contract(true);
    s.m.optimise(FOLD | DEAD);

    let V::Inst(id) = sum else { unreachable!() };
    assert!(s.m.blocks[b].body.contains(&id));
    assert!(matches!(
        s.m.insts[id as usize].op,
        Op::Bin(Bin::Add, a, b) if a == product && b == bias
    ));
}

#[test]
fn fast_float_peep_holes_keep_strict_operations_and_nontrivial_clamps() {
    for fast in [false, true] {
        let mut s = Shader::new(false);
        let b = s.entry;
        s.m.set_fast_fp(fast);
        let ty = s.t.f32;
        let ptr = s.m.global("values", ty, 3);
        let x = s.m.load(b, ptr);
        let zero = s.m.f32(0);
        let negative_zero = s.m.f32(0x8000_0000);
        let negative = s.m.f32((-2f32).to_bits());
        let half = s.m.f32(0.5f32.to_bits());
        let one = s.m.f32(1f32.to_bits());
        let two = s.m.f32(2f32.to_bits());
        let neg = s.m.bin(b, Bin::Sub, negative_zero, x);
        let twice = s.m.bin(b, Bin::Sub, zero, neg);
        let abs = s.op(b, "unary.f32", Attr::ReadNone, ty, 6, &[neg]);
        let abs2 = s.op(b, "unary.f32", Attr::ReadNone, ty, 6, &[abs]);
        let lower = s.op(b, "binary.f32", Attr::ReadNone, ty, 35, &[zero, x]);
        let sat = s.op(b, "unary.f32", Attr::ReadNone, ty, 7, &[lower]);
        let max_zero = s.op(b, "binary.f32", Attr::ReadNone, ty, 35, &[sat, zero]);
        let max_negative = s.op(b, "binary.f32", Attr::ReadNone, ty, 35, &[negative, sat]);
        let min_one = s.op(b, "binary.f32", Attr::ReadNone, ty, 36, &[sat, one]);
        let min_two = s.op(b, "binary.f32", Attr::ReadNone, ty, 36, &[two, sat]);
        let min_half = s.op(b, "binary.f32", Attr::ReadNone, ty, 36, &[sat, half]);
        let original = [
            twice,
            abs2,
            max_zero,
            max_negative,
            min_one,
            min_two,
            min_half,
        ];
        for v in original {
            s.m.store(b, ptr, v);
        }
        s.m.terminate(b, Term::Ret);

        s.m.optimise(FOLD | DEAD);

        let stores: Vec<_> = s.m.blocks[b]
            .body
            .iter()
            .filter_map(|&i| match s.m.insts[i as usize].op {
                Op::Store(_, v) => Some(v),
                _ => None,
            })
            .collect();
        if fast {
            assert_eq!(stores, [x, abs, sat, sat, sat, sat, min_half]);
            assert_eq!(s.m.unary_float_arg(abs, 6), Some(x));
            assert_eq!(s.m.unary_float_arg(sat, 7), Some(x));
        } else {
            assert_eq!(stores, original);
            assert_eq!(s.m.unary_float_arg(abs, 6), Some(neg));
            assert_eq!(s.m.unary_float_arg(sat, 7), Some(lower));
        }
    }
}

#[test]
fn fast_fp_preserves_unfused_mul_add_for_depth_invariance() {
    for fast in [false, true] {
        let mut m = Module::default();
        let b = m.new_block();
        let next = m.new_block();
        m.set_fast_fp(fast);
        let ty = m.float();
        let ptr = m.global("args", ty, 3);
        let [x, y, z] = std::array::from_fn(|_| m.load(b, ptr));
        let single = m.bin(b, Bin::Mul, x, y);
        let shared = m.bin(b, Bin::Mul, y, z);
        let across = m.bin(b, Bin::Mul, z, x);
        let sum = m.bin(b, Bin::Add, z, single);
        let shared_sum = m.bin(b, Bin::Add, x, shared);
        m.store(b, ptr, sum);
        m.store(b, ptr, shared_sum);
        m.store(b, ptr, shared);
        m.terminate(b, Term::Br(next));
        let across_sum = m.bin(next, Bin::Add, across, y);
        m.store(next, ptr, across_sum);
        m.terminate(next, Term::Ret);

        m.optimise(FOLD | DEAD);

        // Never contract `fmul` + `fadd` into `FMad`, even under `fast_fp`, so
        // single-use depth pre-pass products match multi-use G-buffer products bit-for-bit.
        for v in [sum, shared_sum, across_sum] {
            assert!(matches!(instruction(&m, v), Op::Bin(Bin::Add, ..)));
        }
        assert!(m.funcs.iter().all(|f| f.name != "dx.op.tertiary.f32"));
    }
}

#[test]
fn inst_set_backward_shift_matches_hashmap_across_stress_ops() {
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    enum RefKey {
        Bin(u8, V, V),
        Cast(u8, Ty, V),
        Cmp(u8, V, V),
        Select(V, V, V),
        Extract(V, u32),
        Call(u32, Vec<V>),
        Gep(Ty, V, Vec<V>),
        Load(V),
    }

    let types = vec![TypeDef::Int(32), TypeDef::Float, TypeDef::Int(1)];
    let (i32t, f32t, i1t) = (Ty(0), Ty(1), Ty(2));
    let funcs = vec![
        Func { name: "dx.op.unary.i32".into(), ty: i32t, attr: None, body: false },
        Func { name: "dx.op.other.i32".into(), ty: i32t, attr: None, body: false },
        Func { name: "dx.op.helper.i32".into(), ty: i32t, attr: None, body: false },
    ];
    let consts = vec![(i32t, Const::Int(0)); 6];

    let ref_key = |insts: &[Inst], i: u32| -> Option<RefKey> {
        let inst = &insts[i as usize];
        Some(match &inst.op {
            Op::Bin(op, a, b) => {
                let commutes = matches!(op, Bin::Add | Bin::Mul | Bin::And | Bin::Or | Bin::Xor)
                    && matches!(types[inst.ty.0 as usize], TypeDef::Int(_));
                let (a, b) = if commutes && b < a { (*b, *a) } else { (*a, *b) };
                RefKey::Bin(*op as u8, a, b)
            }
            Op::Cast(op, v) => RefKey::Cast(*op as u8, inst.ty, *v),
            Op::Cmp(p, a, b) => RefKey::Cmp(*p, *a, *b),
            Op::Select(c, t, f) => RefKey::Select(*c, *t, *f),
            Op::Extract(a, n) => RefKey::Extract(*a, *n),
            Op::Call(f, args) => RefKey::Call(*f, args.clone()),
            Op::Gep(ty, p, idx) => RefKey::Gep(*ty, *p, idx.clone()),
            Op::Load(p) => RefKey::Load(*p),
            _ => return None,
        })
    };

    let mut insts = Vec::new();
    let vals = [V::Const(0), V::Const(1), V::Const(2), V::Const(3), V::Const(4), V::Const(5)];
    for round in 0..3 {
        for &a in &vals {
            for &b in &vals {
                let (x, y) = if round == 1 { (b, a) } else { (a, b) };
                insts.push(Inst { ty: i32t, op: Op::Bin(Bin::Add, x, y) });
                insts.push(Inst { ty: f32t, op: Op::Bin(Bin::Add, x, y) });
                insts.push(Inst { ty: i32t, op: Op::Bin(Bin::Sub, x, y) });
            }
        }
        for k in 0..16u32 {
            insts.push(Inst { ty: f32t, op: Op::Cast(Cast::Bitcast, vals[(k % 6) as usize]) });
            insts.push(Inst { ty: i1t, op: Op::Cmp(pred::EQ, vals[(k % 6) as usize], vals[((k + 1) % 6) as usize]) });
            insts.push(Inst { ty: i32t, op: Op::Select(vals[0], vals[(k % 6) as usize], vals[((k + 2) % 6) as usize]) });
            insts.push(Inst { ty: i32t, op: Op::Extract(vals[(k % 6) as usize], k % 4) });
            insts.push(Inst { ty: i32t, op: Op::Call(k % 3, vec![vals[0], vals[(k % 6) as usize], vals[((k + 3) % 6) as usize]]) });
            insts.push(Inst { ty: i32t, op: Op::Gep(i32t, V::Global(0), vec![vals[0], vals[(k % 6) as usize]]) });
            insts.push(Inst { ty: i32t, op: Op::Load(vals[(k % 6) as usize]) });
        }
        insts.push(Inst { ty: i32t, op: Op::Phi(vec![(vals[0], 0)]) });
        insts.push(Inst { ty: i32t, op: Op::Store(vals[0], vals[1]) });
    }

    let ctx = KeyCtx {
        insts: &insts,
        types: &types,
        funcs: &funcs,
        consts: &consts,
        fast_fp: false,
    };
    let mut set = InstSet::default();
    let mut ref_map: HashMap<RefKey, V> = HashMap::new();
    let mut active: Vec<(u64, u32, RefKey)> = Vec::new();
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    for step in 0..2_000 {
        let action = next() % 10;
        if action == 0 && !active.is_empty() && step % 37 == 0 {
            set.clear();
            ref_map.clear();
            active.clear();
            assert_eq!(set.len, 0);
        } else if action < 4 && !active.is_empty() {
            let pos = (next() as usize) % active.len();
            let (hash, idx, key) = active.swap_remove(pos);
            set.remove(hash, idx);
            let removed = ref_map.remove(&key);
            assert_eq!(removed, Some(V::Inst(idx)));
            assert_eq!(set.len, ref_map.len());
        } else {
            let idx = (next() as usize % insts.len()) as u32;
            let rk = ref_key(&insts, idx);
            match (set.get_or_insert(&ctx, idx), rk) {
                (Lookup::Unkeyable, None) => {}
                (Lookup::Hit(got), Some(key)) => {
                    assert_eq!(ref_map.get(&key).copied(), Some(got));
                }
                (Lookup::Inserted(hash), Some(key)) => {
                    assert!(ref_map.insert(key.clone(), V::Inst(idx)).is_none());
                    active.push((hash, idx, key));
                }
                other => panic!("InstSet/HashMap divergence at step {step}: {other:?}"),
            }
            assert_eq!(set.len, ref_map.len());
        }
    }
    while let Some((hash, idx, key)) = active.pop() {
        set.remove(hash, idx);
        assert_eq!(ref_map.remove(&key), Some(V::Inst(idx)));
    }
    assert_eq!(set.len, 0);
    assert!(ref_map.is_empty());
}

#[test]
#[ignore]
fn validate_audit_shaders() {
    let dir =
        std::env::var("LARP_AUDIT_DIR").unwrap_or_else(|_| r"F:\Temp\shader-audit".into());
    let out_dir = std::env::var("LARP_AUDIT_OUT").ok();
    if let Ok(wave) = std::env::var("LARP_AUDIT_MAX_WAVE") {
        crate::emit::set_host_max_wave(wave.parse().expect("valid adapter wave size"));
    }
    let val_path = crate::emit::validator::Validator::default_path();
    let mut validator =
        crate::emit::validator::Validator::load(val_path.as_deref()).expect("load dxil.dll");
    let mut count = 0usize;
    for entry in std::fs::read_dir(&dir).expect("read audit dir") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("cdxil") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        let mut host = crate::emit::translate(&bytes)
            .unwrap_or_else(|e| panic!("translate {:?}: {e}", path));
        validator
            .validate(&mut host.dxil)
            .unwrap_or_else(|e| panic!("validate {:?}: {e}", path));
        if let Some(ref out) = out_dir {
            std::fs::create_dir_all(out).unwrap();
            let stem = path.file_stem().unwrap().to_string_lossy();
            std::fs::write(format!("{out}/{stem}.dxil"), &host.dxil).unwrap();
        }
        println!(
            "OK {:?} ({} bytes DXIL)",
            path.file_name().unwrap(),
            host.dxil.len()
        );
        count += 1;
    }
    assert!(count > 0, "no .cdxil files found in {dir}");
    println!("Validated {count} real title shaders with dxil.dll!");
}
