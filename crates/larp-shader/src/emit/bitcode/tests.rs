use super::*;

fn is_strict(strict: &[bool], value: V) -> bool {
    let V::Inst(i) = value else { unreachable!() };
    strict[i as usize]
}

#[test]
fn strict_fp_traces_denominator_through_division() {
    let mut m = Module::default();
    let b = m.new_block();
    let float = m.float();
    let ptr = m.global("in", float, 3);
    let [a, x, y] = std::array::from_fn(|_| m.load(b, ptr));
    let one = m.f32(1.0f32.to_bits());
    let product = m.bin(b, Bin::Mul, a, x);
    let denominator = m.bin(b, Bin::Add, product, y);
    let reciprocal = m.bin(b, Bin::SDiv, one, denominator);
    m.cmp(b, pred::UNO, reciprocal, one);

    let strict = m.strict_fp_insts();
    assert!(is_strict(&strict, reciprocal));
    assert!(is_strict(&strict, denominator));
    assert!(is_strict(&strict, product));
}

#[test]
fn strict_fp_traces_both_inputs_of_guarded_output_consumers() {
    for op in [Bin::Add, Bin::Sub, Bin::Mul] {
        let mut s = crate::emit::shader::Shader::new(false);
        let b = s.entry;
        let ptr = s.m.global("in", s.t.f32, 3);
        let [x, y] = std::array::from_fn(|_| s.m.load(b, ptr));
        let one = s.m.f32(1.0f32.to_bits());
        let denominator = s.m.bin(b, Bin::Add, x, one);
        let reciprocal = s.m.bin(b, Bin::SDiv, one, denominator);
        let scale = s.m.bin(b, Bin::Mul, x, y);
        let output = s.m.bin(b, op, reciprocal, scale);
        let zero = s.m.i32(0);
        let col = s.m.i8(0);
        s.op(
            b,
            "storeOutput.f32",
            Attr::NoUnwind,
            s.t.void,
            5,
            &[zero, zero, col, output],
        );
        s.m.set_strict_outputs(vec![0]);

        let strict = s.m.strict_fp_insts();
        assert!(is_strict(&strict, output));
        assert!(is_strict(&strict, denominator));
        assert!(is_strict(&strict, scale));

        // Ordinary shading keeps the local guards without making their inputs strict.
        s.m.set_strict_outputs(vec![]);
        let local = s.m.strict_fp_insts();
        assert!(is_strict(&local, reciprocal));
        assert!(is_strict(&local, output));
        assert!(!is_strict(&local, denominator));
        assert!(!is_strict(&local, scale));
    }
}

#[test]
fn writer_record_bytes_and_finish_match_reference() {
    let payloads: &[(&[u64], &[u8])] = &[
        (&[], b""),
        (&[], b"dxil-ms-dx"),
        (&[0], b"dbg"),
        (&[42, 999], b"dx.op.rawBufferLoad.i32"),
        (
            &[],
            b"e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64",
        ),
    ];
    for &(prefix, bytes) in payloads {
        let mut w_new = Writer::with_capacity(16);
        w_new.enter(MODULE_BLOCK, 3);
        w_new.record_bytes(6, prefix, bytes);
        w_new.exit();
        let got = w_new.finish();

        let mut w_ref = Writer::default();
        w_ref.enter(MODULE_BLOCK, 3);
        let mut ops = prefix.to_vec();
        ops.extend(bytes.iter().map(|&b| u64::from(b)));
        w_ref.record(6, &ops);
        w_ref.exit();
        w_ref.align();
        let expected: Vec<u8> = w_ref.words.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(got, expected);
    }
}

#[test]
fn primitive_type_cache_preserves_insertion_order_and_single_latches() {
    let mut m = Module::default();
    let f = m.float();
    let i32t = m.int(32);
    let i1t = m.int(1);
    let i8t = m.int(8);
    let void = m.void();
    assert_eq!(
        m.types,
        vec![
            TypeDef::Float,
            TypeDef::Int(32),
            TypeDef::Int(1),
            TypeDef::Int(8),
            TypeDef::Void,
        ]
    );
    assert_eq!(m.float(), f);
    assert_eq!(m.int(32), i32t);
    assert_eq!(m.int(1), i1t);
    assert_eq!(m.int(8), i8t);
    assert_eq!(m.void(), void);

    // Nested loop with shared latch (triggers split_shared_latches + unify_latches).
    let fty = m.func_ty(void, vec![]);
    m.ptr(fty);
    let _main = m.function("main", fty, None, true);
    let entry = m.new_block();
    let outer = m.new_block();
    let inner = m.new_block();
    let latch = m.new_block();
    let exit = m.new_block();
    let zero = m.i32(0);
    let one = m.i32(1);
    let p_outer = m.phi(outer, i32t);
    let p_inner = m.phi(inner, i32t);
    let next = m.bin(latch, Bin::Add, p_inner, one);
    let c1 = m.cmp(latch, pred::IULT, next, one);
    let c2 = m.cmp(outer, pred::EQ, p_outer, zero);
    m.terminate(entry, Term::Br(outer));
    m.terminate(outer, Term::CondBr(c2, inner, exit));
    m.terminate(inner, Term::Br(latch));
    m.terminate(latch, Term::CondBr(c1, inner, outer));
    m.terminate(exit, Term::Ret);
    m.set_phi(p_outer, vec![(zero, entry), (next, latch)]);
    m.set_phi(p_inner, vec![(p_outer, outer), (next, latch)]);

    m.skip_empty_edges();
    m.single_latches();
    let bytes = m.write();
    assert!(bytes.starts_with(b"BC\xC0\xDE"));
}

#[test]
fn empty_edge_blocks_are_left_out() {
    let mut m = Module::default();
    let i32t = m.int(32);
    let void = m.void();
    let fty = m.func_ty(i32t, vec![i32t, i32t]);
    let f = m.function("dx.op.synthetic", fty, Some(Attr::ReadNone), false);
    let main_ty = m.func_ty(void, vec![]);
    m.function("main", main_ty, None, true);
    let (b0, e1, b2, e2, j, e3, k) = (
        m.new_block(),
        m.new_block(),
        m.new_block(),
        m.new_block(),
        m.new_block(),
        m.new_block(),
        m.new_block(),
    );
    let (zero, one) = (m.i32(0), m.i32(1));
    let c = m.cmp(b0, pred::EQ, zero, one);
    m.terminate(b0, Term::CondBr(c, e1, b2));
    m.terminate(e1, Term::Br(j));
    let x = m.call(b2, f, vec![zero, one]);
    m.terminate(b2, Term::Br(e2));
    m.terminate(e2, Term::Br(j));
    let p = m.phi(j, i32t);
    m.set_phi(p, vec![(zero, e1), (x, e2)]);
    // j also reaches k directly: its edge block on the other side stays
    m.terminate(j, Term::CondBr(c, e3, k));
    m.terminate(e3, Term::Br(k));
    let q = m.phi(k, i32t);
    m.set_phi(q, vec![(p, e3), (one, j)]);
    let _ = m.call(k, f, vec![q, p]);
    m.terminate(k, Term::Ret);
    m.skip_empty_edges();
    assert!(matches!(m.blocks[b0].term, Some(Term::CondBr(_, t, f)) if t == j && f == b2));
    assert!(matches!(m.blocks[b2].term, Some(Term::Br(t)) if t == j));
    let V::Inst(pi) = p else { unreachable!() };
    let Op::Phi(inc) = &m.insts[pi as usize].op else { panic!() };
    assert_eq!(inc.iter().map(|&(_, b)| b).collect::<Vec<_>>(), [b0, b2]);
    assert!(matches!(m.blocks[j].term, Some(Term::CondBr(_, t, f)) if t == e3 && f == k));
    assert!(matches!(m.blocks[e3].term, Some(Term::Br(t)) if t == k));
    let _ = m.write();
}

#[test]
fn empty_chains_keep_entry_phis_and_cycles() {
    for (first, second) in [(1, 2), (2, 1)] {
        let mut m = Module::default();
        for _ in 0..5 { m.new_block(); }
        m.terminate(0, Term::Br(first));
        m.terminate(first, Term::Br(second));
        m.terminate(second, Term::Br(3));
        let ty = m.int(32);
        let z = m.i32(0);
        let phi = m.phi(3, ty);
        m.set_phi(phi, vec![(z, second)]);
        m.terminate(3, Term::Br(4));
        m.terminate(4, Term::Br(4));
        m.skip_empty_edges();
        assert_eq!(m.reachable_graph().0, [0, 3, 4]);
        assert!(matches!(m.blocks[1].term, Some(Term::Ret)));
        assert!(matches!(m.blocks[2].term, Some(Term::Ret)));
        let V::Inst(id) = phi else { unreachable!() };
        assert!(matches!(&m.insts[id as usize].op, Op::Phi(v) if v == &[(z, 0)]));
    }
    let mut m = Module::default();
    for _ in 0..3 { m.new_block(); }
    let c = m.bool(true);
    m.terminate(0, Term::CondBr(c, 1, 1));
    m.terminate(1, Term::Br(2));
    m.terminate(2, Term::Br(1));
    m.skip_empty_edges();
    assert_eq!(m.reachable_graph().0, [0, 1, 2]);
}

#[test]
fn bypassed_back_edge_is_repaired_before_loop_shaping() {
    let mut m = Module::default();
    for _ in 0..7 { m.new_block(); }
    let c = m.bool(true);
    let z = m.i32(0);
    let one = m.i32(1);
    let ty = m.int(32);
    let phi = m.phi(1, ty);
    m.set_phi(phi, vec![(z, 0), (z, 4), (one, 5)]);
    m.terminate(0, Term::Br(1));
    m.terminate(1, Term::CondBr(c, 2, 3));
    m.terminate(2, Term::CondBr(c, 4, 6));
    m.terminate(3, Term::CondBr(c, 6, 5));
    m.terminate(4, Term::Br(1));
    m.terminate(5, Term::Br(1));
    m.terminate(6, Term::Ret);
    m.skip_empty_edges();
    assert_eq!(m.reachable_graph().1[1].len(), 3);
    m.single_latches();
    assert_eq!(m.reachable_graph().1[1].len(), 2);
    m.shape_loops_now();
    let (order, preds) = m.reachable_graph();
    for b in order {
        assert!(!matches!(b, 4 | 5));
        for &id in &m.blocks[b].phis {
            let Op::Phi(inputs) = &m.insts[id as usize].op else { unreachable!() };
            assert!(inputs.iter().all(|(_, from)| preds[b].contains(from)));
        }
    }
}
