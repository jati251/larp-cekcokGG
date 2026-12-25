use super::*;

/// `main` with one block and a function of each kind of effect.
struct Kit {
    m: Module,
    b: usize,
    pure: V,
    reads: V,
    writes: V,
}

fn kit() -> Kit {
    let mut m = Module::default();
    let i32t = m.int(32);
    let void = m.void();
    let fty = m.func_ty(i32t, vec![i32t, i32t]);
    m.ptr(fty);
    let pure = m.function("dx.op.binary.i32", fty, Some(Attr::ReadNone), false);
    let reads = m.function("dx.op.bufferLoad.i32", fty, Some(Attr::ReadOnly), false);
    let writes = m.function("dx.op.bufferStore.i32", fty, Some(Attr::NoUnwind), false);
    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    m.function("main", main_ty, None, true);
    let b = m.new_block();
    Kit {
        m,
        b,
        pure,
        reads,
        writes,
    }
}

fn body(m: &Module, b: usize) -> usize {
    m.blocks[b].body.len()
}

#[test]
fn unread_results_without_effect_are_dropped() {
    let Kit {
        mut m,
        b,
        pure,
        reads,
        writes,
    } = kit();
    let (one, two) = (m.i32(1), m.i32(2));
    let used = m.call(b, reads, vec![one, two]);
    let dead = m.call(b, reads, vec![two, one]);
    let chain = m.bin(b, Bin::Add, dead, one);
    let _unread = m.call(b, pure, vec![chain, two]);
    // A store's result is unread and stays, with what it reads.
    let kept = m.bin(b, Bin::Add, used, two);
    m.call(b, writes, vec![kept, one]);
    m.terminate(b, Term::Ret);
    m.optimise(DEAD);
    assert_eq!(body(&m, b), 3, "the load, the add and the store");
    m.write();
}

#[test]
fn branch_conditions_and_phi_cycles() {
    let Kit {
        mut m,
        b,
        reads,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let (zero, one) = (m.i32(0), m.i32(1));
    let (head, exit) = (m.new_block(), m.new_block());
    m.terminate(b, Term::Br(head));
    // A counter that decides the branch, and a register that only
    // feeds itself round the loop.
    let count = m.phi(head, i32t);
    let idle = m.phi(head, i32t);
    let next = m.bin(head, Bin::Add, count, one);
    let idle_next = m.call(head, reads, vec![idle, one]);
    let more = m.cmp(head, pred::IULT, next, one);
    m.terminate(head, Term::CondBr(more, head, exit));
    m.set_phi(count, vec![(zero, b), (next, head)]);
    m.set_phi(idle, vec![(zero, b), (idle_next, head)]);
    m.call(exit, writes, vec![zero, one]);
    m.terminate(exit, Term::Ret);
    m.optimise(DEAD);
    assert_eq!(m.blocks[head].phis.len(), 1, "the counter");
    assert_eq!(body(&m, head), 2, "the step and the test");
    assert_eq!(body(&m, exit), 1);
    m.write();
}

#[test]
fn wave_operations_have_no_effect_of_their_own() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let first = k.m.function(
        "dx.op.waveReadLaneFirst.i32",
        fty,
        Some(Attr::NoUnwind),
        false,
    );
    let barrier =
        k.m.function("dx.op.barrier", fty, Some(Attr::NoDuplicate), false);
    let one = k.m.i32(1);
    k.m.call(k.b, first, vec![one, one]);
    k.m.call(k.b, barrier, vec![one, one]);
    k.m.terminate(k.b, Term::Ret);
    k.m.optimise(DEAD);
    assert_eq!(body(&k.m, k.b), 1, "the barrier");
    // The declarations nothing calls any more are gone, and the call
    // that stayed names its function by the new number.
    let names: Vec<&str> = k.m.funcs.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["main", "dx.op.barrier"]);
    let Op::Call(f, _) = k.m.insts[k.m.blocks[k.b].body[0] as usize].op else {
        panic!("a call");
    };
    assert_eq!(k.m.funcs[f as usize].name, "dx.op.barrier");
    k.m.write();
}

/// The operands of each store left in block `b`.
fn stores(m: &Module, b: usize) -> Vec<Vec<V>> {
    m.blocks[b]
        .body
        .iter()
        .filter_map(|&i| match &m.insts[i as usize].op {
            Op::Call(g, args) if m.funcs[*g as usize].name.contains("Store") => {
                Some(args.clone())
            }
            _ => None,
        })
        .collect()
}

// Adapted from hodenbaer's ped_searches fixture in skuza-oss/vodka#1489
// (44b30536e3cb58bc90af7e2ae3f7816ff3a7c020). AMD skinning issue:
// LeagueRaINi (larp-amd#1026) and VGLALALA (vodka#1162).
const PED_VELOCITY: u64 = 0xdd24_ff46_af3a_e6ee;

// The loop and the later write request identical non-uniform handles.
// The second store operand tags the loop (1), work (2) or wrong arm (3).
fn ped_searches(inverted: bool, repeat: bool, bypass: bool) -> (Module, [V; 4]) {
    let Kit {
        mut m,
        b: entry,
        reads,
        writes,
        ..
    } = kit();
    let [skip, start, header, latch, join, body, wrong, work, exit] =
        [(); 9].map(|_| m.new_block());
    let i32t = m.int(32);
    let i1t = m.int(1);
    let ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    m.ptr(ty);
    let heap = m.function("dx.op.createHandleFromHeap", ty, Some(Attr::ReadNone), false);
    let (zero, one, two, three) = (m.i32(0), m.i32(1), m.i32(2), m.i32(3));
    let missing = m.i32(u32::MAX);
    let count = m.call(entry, reads, vec![zero, zero]);
    let heap_args = [m.i32(218), count, m.bool(false), m.bool(true)];
    let predicate = if inverted { pred::NE } else { pred::EQ };
    let branch = |c, empty, nonempty| {
        if inverted {
            Term::CondBr(c, nonempty, empty)
        } else {
            Term::CondBr(c, empty, nonempty)
        }
    };
    let test = m.cmp(entry, predicate, count, zero);
    m.terminate(entry, branch(test, skip, start));
    if bypass {
        let x = m.call(skip, reads, vec![one, one]);
        let direct = m.cmp(skip, pred::EQ, x, zero);
        m.terminate(skip, Term::CondBr(direct, body, join));
    } else {
        m.terminate(skip, Term::Br(join));
    }
    m.terminate(start, Term::Br(header));
    let index = m.phi(header, i32t);
    let first = m.call(header, heap, heap_args.to_vec());
    m.call(header, writes, vec![first, one]);
    let result = m.call(header, reads, vec![index, count]);
    let more = m.cmp(header, pred::IULT, index, count);
    m.terminate(header, Term::CondBr(more, latch, join));
    let next = m.bin(latch, Bin::Add, index, one);
    m.set_phi(index, vec![(zero, start), (next, latch)]);
    m.terminate(latch, Term::Br(header));

    let record = m.phi(join, i32t);
    m.set_phi(record, vec![(missing, skip), (result, header)]);
    let sentinel = m.cmp(join, predicate, missing, record);
    m.terminate(join, branch(sentinel, exit, body));
    let again = if repeat {
        test
    } else {
        m.cmp(body, predicate, count, three)
    };
    m.terminate(body, branch(again, wrong, work));
    m.call(wrong, writes, vec![count, three]);
    m.terminate(wrong, Term::Br(exit));
    let second = m.call(work, heap, heap_args.to_vec());
    m.call(work, writes, vec![second, two]);
    m.terminate(work, Term::Br(exit));
    m.terminate(exit, Term::Ret);
    (m, heap_args)
}

// Inspect reachable uses after optimisation, independent of block numbering
// or join placement. Keep duplicate tags visible.
fn ped_writes(m: &Module) -> Vec<(u64, V)> {
    let mut writes: Vec<_> = m
        .dominator_tree()
        .order
        .into_iter()
        .flat_map(|b| stores(m, b))
        .map(|args| {
            let Some((32, tag)) = m.int_k(args[1]) else {
                panic!("expected an i32 store tag, got {args:?}");
            };
            (tag, args[0])
        })
        .collect();
    writes.sort_unstable_by_key(|&(tag, _)| tag);
    writes
}

fn check_ped_searches(passes: u32, inverted: bool) {
    let (mut m, heap_args) = ped_searches(inverted, true, false);
    m.optimise_with_branches(passes, AmdBranches::for_shader(true, PED_VELOCITY));
    let writes = ped_writes(&m);
    let [(1, first), (2, second)] = writes[..] else {
        panic!("expected only the loop and work stores [1, 2], got {writes:?}");
    };
    for handle in [first, second] {
        assert_eq!(
            m.call_args(handle, "dx.op.createHandleFromHeap"),
            Some(heap_args.as_slice()),
            "each store must use a non-uniform heap handle indexed by count"
        );
    }
    assert_ne!(first, second, "the loop supplied the later store's handle");
    m.write();
}

#[test]
fn ped_searches_fold_facts_eq() {
    check_ped_searches(FOLD | FACTS, false);
}

#[test]
fn ped_searches_fold_facts_ne() {
    check_ped_searches(FOLD | FACTS, true);
}

#[test]
fn ped_searches_all_eq() {
    check_ped_searches(ALL, false);
}

#[test]
fn ped_searches_all_ne() {
    check_ped_searches(ALL, true);
}

#[test]
fn ped_searches_keep_both_successors_without_the_gate_or_proof() {
    for (passes, amd, hash, repeat, bypass) in [
        (ALL, false, PED_VELOCITY, true, false),
        (ALL, true, PED_VELOCITY ^ 1, true, false),
        (ALL, true, 0, true, false),
        (ALL & !FACTS, true, PED_VELOCITY, true, false),
        (ALL, true, PED_VELOCITY, false, false),
        (ALL, true, PED_VELOCITY, true, true),
    ] {
        let (mut m, _) = ped_searches(false, repeat, bypass);
        m.optimise_with_branches(passes, AmdBranches::for_shader(amd, hash));
        let writes = ped_writes(&m);
        assert!(
            matches!(writes[..], [(1, _), (2, _), (3, _)]),
            "passes={passes:#x} amd={amd} hash={hash:#x} repeat={repeat} bypass={bypass}: {writes:?}"
        );
        m.write();
    }
}

#[test]
fn constants_and_identities_fold() {
    let Kit {
        mut m,
        b,
        reads,
        writes,
        ..
    } = kit();
    let (i32t, f32t) = (m.int(32), m.float());
    let (zero, one, all) = (m.i32(0), m.i32(1), m.i32(u32::MAX));
    let x = m.call(b, reads, vec![one, one]);
    // x + 0, -1 & x, x >> 0, x * 1, x | x: all x.
    let a = m.bin(b, Bin::Add, x, zero);
    let a = m.bin(b, Bin::And, all, a);
    let a = m.bin(b, Bin::LShr, a, zero);
    let a = m.bin(b, Bin::Mul, a, one);
    let a = m.bin(b, Bin::Or, a, a);
    // There and back.
    let f = m.cast(b, Cast::Bitcast, a, f32t);
    let a = m.cast(b, Cast::Bitcast, f, i32t);
    // Constants: (262168 >> 16) & 127 = 4, 7 & 31 = 7, -8 >>s 1 = -4.
    let k = m.i32(262168);
    let sixteen = m.i32(16);
    let k = m.bin(b, Bin::LShr, k, sixteen);
    let k127 = m.i32(127);
    let k = m.bin(b, Bin::And, k, k127);
    let minus8 = m.i32(-8i32 as u32);
    let s = m.bin(b, Bin::AShr, minus8, one);
    // A shift by the width is left alone.
    let k32 = m.i32(32);
    let wide = m.bin(b, Bin::Shl, one, k32);
    // A select between a value and itself, and on a constant.
    let c = m.cmp(b, pred::IULT, zero, one);
    let sel = m.select(b, c, a, wide);
    let same = m.select(b, c, sel, sel);
    m.call(b, writes, vec![same, k]);
    m.call(b, writes, vec![s, wide]);
    m.terminate(b, Term::Ret);
    m.optimise(FOLD | DEAD);
    assert_eq!(body(&m, b), 4, "the read, the wide shift and two stores");
    let four = m.i32(4);
    let minus4 = m.i32(-4i32 as u32);
    let stores = stores(&m, b);
    assert_eq!(stores, [vec![x, four], vec![minus4, wide]]);
    m.write();
}

#[test]
fn float_arithmetic_is_not_folded() {
    let Kit {
        mut m, b, writes, ..
    } = kit();
    let f32t = m.float();
    let fty = m.func_ty(f32t, vec![f32t, f32t]);
    let input = m.function("dx.op.loadInput.f32", fty, Some(Attr::ReadNone), false);
    let (zero, one, two) = (m.f32(0), m.f32(1.0f32.to_bits()), m.f32(2.0f32.to_bits()));
    let x = m.call(b, input, vec![zero, zero]);
    let y = m.call(b, input, vec![one, one]);
    let a = m.bin(b, Bin::Add, x, zero);
    let p = m.bin(b, Bin::Mul, a, one);
    // The same sum the other way round is another instruction.
    let xy = m.bin(b, Bin::Add, x, y);
    let yx = m.bin(b, Bin::Add, y, x);
    // Constants compare here: 1 < 2, and nothing equals a NaN.
    let nan = m.f32(f32::NAN.to_bits());
    let lt = m.cmp(b, pred::OLT, one, two);
    let eq = m.cmp(b, pred::OEQ, nan, nan);
    let une = m.cmp(b, pred::UNE, nan, one);
    let sel = m.select(b, lt, xy, yx);
    let sel = m.select(b, eq, p, sel);
    let sel = m.select(b, une, sel, p);
    m.call(b, writes, vec![sel, p]);
    m.terminate(b, Term::Ret);
    m.optimise(ALL);
    // Two inputs, x + 0.0, * 1.0, x + y and the store: y + x and the
    // selects are gone.
    assert_eq!(body(&m, b), 6);
    assert_eq!(stores(&m, b), [[xy, p]]);
    m.write();
}

/// entry: `c = x < y`, branch to `then` or `other`, which join.
struct Diamond {
    k: Kit,
    x: V,
    y: V,
    c: V,
    then: usize,
    other: usize,
    join: usize,
}

fn diamond() -> Diamond {
    let mut k = kit();
    let (one, two) = (k.m.i32(1), k.m.i32(2));
    let x = k.m.call(k.b, k.reads, vec![one, one]);
    let y = k.m.call(k.b, k.reads, vec![two, two]);
    let c = k.m.cmp(k.b, pred::IULT, x, y);
    let (then, other, join) = (k.m.new_block(), k.m.new_block(), k.m.new_block());
    k.m.terminate(k.b, Term::CondBr(c, then, other));
    k.m.terminate(then, Term::Br(join));
    k.m.terminate(other, Term::Br(join));
    k.m.terminate(join, Term::Ret);
    Diamond {
        k,
        x,
        y,
        c,
        then,
        other,
        join,
    }
}

#[test]
fn a_value_is_reused_below_its_block_and_not_beside_it() {
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                pure,
                writes,
                ..
            },
        x,
        y,
        then,
        other,
        join,
        ..
    } = diamond();
    // The entry's value again in a branch; a branch's value again in
    // the other branch and in the join (neither is on every path).
    let top = m.call(b, pure, vec![x, y]);
    m.call(b, writes, vec![top, top]);
    let again = m.call(then, pure, vec![x, y]);
    let side = m.bin(then, Bin::Add, y, x);
    m.call(then, writes, vec![again, side]);
    let beside = m.bin(other, Bin::Add, x, y);
    m.call(other, writes, vec![beside, beside]);
    let after = m.bin(join, Bin::Add, x, y);
    m.call(join, writes, vec![after, after]);
    m.optimise(REUSE);
    assert_eq!(stores(&m, then), [[top, side]]);
    assert_eq!(body(&m, then), 2);
    assert_eq!(body(&m, other), 2);
    assert_eq!(body(&m, join), 2);
    m.write();
}

#[test]
fn a_branch_taken_says_what_its_condition_is() {
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                reads,
                writes,
                ..
            },
        x,
        y,
        c,
        then,
        other,
        join,
    } = diamond();
    let three = m.i32(3);
    let d = m.call(b, reads, vec![three, three]);
    let d = m.cmp(b, pred::NE, d, three);
    let both = m.bin(b, Bin::And, c, d);
    // Behind the branch: the condition again (a guard), its opposite
    // comparison, and a guarded write.
    let guard = m.bin(then, Bin::And, c, d);
    let old = m.select(then, guard, x, y);
    let not = m.cmp(then, pred::IUGE, x, y);
    let new = m.select(then, not, y, old);
    m.call(then, writes, vec![new, new]);
    let kept = m.select(other, c, x, y);
    m.call(other, writes, vec![kept, kept]);
    // After the join nothing is known.
    let open = m.select(join, c, x, y);
    m.call(join, writes, vec![open, open]);
    m.optimise(FOLD | FACTS);
    // then: select(d, x, y) and the store; other: y is stored.
    assert_eq!(body(&m, then), 2);
    let V::Inst(sel) = stores(&m, then)[0][0] else {
        panic!()
    };
    assert!(matches!(m.insts[sel as usize].op, Op::Select(g, a, z) if (g, a, z) == (d, x, y)));
    assert_eq!(stores(&m, other), [[y, y]]);
    assert_eq!(body(&m, join), 2);
    let _ = both;
    m.write();

    // Both terms of an `and` that held hold behind it.
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                reads,
                writes,
                ..
            },
        x,
        y,
        c,
        ..
    } = diamond();
    let three = m.i32(3);
    let d = m.call(b, reads, vec![three, three]);
    let d = m.cmp(b, pred::NE, d, three);
    let both = m.bin(b, Bin::And, c, d);
    let (inner, out) = (m.new_block(), m.new_block());
    m.terminate(b, Term::CondBr(both, inner, out));
    let a = m.select(inner, c, x, y);
    let z = m.select(inner, d, a, y);
    m.call(inner, writes, vec![z, z]);
    m.terminate(inner, Term::Br(out));
    // Where the `and` did not hold either term may.
    let w = m.select(out, d, x, y);
    m.call(out, writes, vec![w, w]);
    m.terminate(out, Term::Ret);
    m.optimise(FOLD | FACTS);
    assert_eq!(stores(&m, inner), [[x, x]]);
    assert_eq!(body(&m, out), 2);
    m.write();
}

#[test]
fn a_branch_on_a_constant_goes_one_way() {
    let Diamond {
        k: Kit {
            mut m, b, writes, ..
        },
        x,
        y,
        c,
        then,
        other,
        join,
    } = diamond();
    let i32t = m.int(32);
    // Behind the branch the same test again: its other side is never
    // run, and the join behind it has one value.
    let (deep, never, meet) = (m.new_block(), m.new_block(), m.new_block());
    m.terminate(then, Term::CondBr(c, deep, never));
    m.terminate(deep, Term::Br(meet));
    m.call(never, writes, vec![y, y]);
    m.terminate(never, Term::Br(meet));
    let p = m.phi(meet, i32t);
    m.set_phi(p, vec![(x, deep), (y, never)]);
    m.call(meet, writes, vec![p, p]);
    m.terminate(meet, Term::Br(join));
    let q = m.phi(join, i32t);
    m.set_phi(q, vec![(p, meet), (y, other)]);
    m.call(join, writes, vec![q, q]);
    m.optimise(ALL);
    // `then -> deep -> meet` collapses into `then` after `never` is pruned and
    // `simplify_cfg` coalesces the single-predecessor chain straight to `join`.
    assert!(matches!(m.blocks[then].term, Some(Term::Br(t)) if t == join));
    assert_eq!(stores(&m, then), [[x, x]]);
    assert!(m.blocks[meet].phis.is_empty());
    assert_eq!(body(&m, never), 0, "emptied: nothing reaches it");
    let Op::Phi(incoming) = &m.insts[m.blocks[join].phis[0] as usize].op else {
        panic!()
    };
    assert_eq!(incoming, &vec![(x, then), (y, other)]);
    let _ = b;
    m.write();
}

#[test]
fn a_read_is_reused_within_its_block_until_a_store() {
    let Diamond {
        k:
            Kit {
                mut m,
                b,
                reads,
                writes,
                ..
            },
        x,
        y,
        then,
        ..
    } = diamond();
    let i32t = m.int(32);
    // The entry reads (1, 1) for x: again in the entry it is x; in the
    // next block it is read again.
    let one = m.i32(1);
    let again = m.call(b, reads, vec![one, one]);
    m.call(b, writes, vec![again, y]);
    let after = m.call(b, reads, vec![one, one]);
    let twice = m.call(b, reads, vec![one, one]);
    let sum = m.bin(b, Bin::Add, after, twice);
    m.call(b, writes, vec![sum, sum]);
    let below = m.call(then, reads, vec![one, one]);
    m.call(then, writes, vec![below, below]);
    // A constant buffer cannot change: one load for the function.
    let cfty = m.func_ty(i32t, vec![i32t, i32t]);
    let cb = m.function(
        "dx.op.cbufferLoadLegacy.i32",
        cfty,
        Some(Attr::ReadOnly),
        false,
    );
    let top = m.call(b, cb, vec![one, one]);
    m.call(b, writes, vec![top, top]);
    let under = m.call(then, cb, vec![one, one]);
    m.call(then, writes, vec![under, under]);
    m.optimise(REUSE | LOADS);
    let stores = stores(&m, b);
    assert_eq!(stores[0], [x, y], "the second read is the first");
    let V::Inst(sum) = stores[1][0] else { panic!() };
    assert!(
        matches!(m.insts[sum as usize].op, Op::Bin(Bin::Add, a, z) if a == after && z == after),
        "read again after the store, once"
    );
    assert_eq!(stores[2], [top, top]);
    assert_eq!(
        self::stores(&m, then),
        [vec![below, below], vec![top, top]]
    );
    m.write();
}

#[test]
fn raw_srv_reuse_requires_dominance_and_an_unbroken_memory_region() {
    for (uav, write, back_edge, different_offset, same) in [
        (false, false, false, false, true),
        (false, true, false, false, false),
        (false, false, true, false, false),
        (true, false, false, false, false),
        (false, false, false, true, false),
    ] {
        let Diamond {
            k: Kit {
                mut m, b, writes, ..
            },
            then,
            other,
            join,
            x,
            y,
            c,
        } = diamond();
        let i32t = m.int(32);
        let props = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let ty = m.func_ty(i32t, vec![i32t, i32t, props]);
        let annotate = m.function("dx.op.annotateHandle", ty, Some(Attr::ReadNone), false);
        let ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let load = m.function("dx.op.rawBufferLoad.i32", ty, Some(Attr::ReadOnly), false);
        let (op, zero) = (m.i32(216), m.i32(0));
        let kind = m.i32(if uav { 0x100b } else { 11 });
        let desc = m.aggregate(props, &[kind, zero]);
        let h = m.call(b, annotate, vec![op, x, desc]);
        let op = m.i32(139);
        let first = m.call(b, load, vec![op, h, x]);
        if write {
            m.call(other, writes, vec![x, y]);
        }
        if back_edge {
            let tail = m.new_block();
            m.terminate(join, Term::CondBr(c, then, tail));
            m.terminate(tail, Term::Ret);
            // The next iteration observes this store before reaching join.
            m.call(then, writes, vec![y, x]);
        }
        let second = m.call(
            join,
            load,
            vec![op, h, if different_offset { y } else { x }],
        );
        m.call(join, writes, vec![first, second]);
        m.optimise(DOM_LOADS);
        assert_eq!(
            stores(&m, join),
            [vec![first, if same { first } else { second }]]
        );
    }
}

#[test]
fn host_table_raw_srv_reads_are_reused_across_writes_and_back_edges() {
    for (slot, space, kind, expected_pure) in [
        (u32::from(SLOT_STRIDES), ROOT_CBV_SPACE, 0i8, true),
        (u32::from(SLOT_SHIFTS), ROOT_CBV_SPACE, 0i8, true),
        (u32::from(SLOT_TABLES), ROOT_CBV_SPACE, 0i8, true),
        (u32::from(SLOT_MEMORY), ROOT_CBV_SPACE, 0i8, true),
        // SLOT_FAULTS shares slot 253 with SLOT_SHIFTS, but is a UAV (kind 2), not an SRV.
        (u32::from(SLOT_SHIFTS), ROOT_CBV_SPACE, 2i8, false),
        (u32::from(SLOT_STRIDES), 0, 0i8, false),
        (10, ROOT_CBV_SPACE, 0i8, false),
    ] {
        let Diamond {
            k: Kit {
                mut m, b, writes, ..
            },
            then,
            join,
            x,
            y,
            c,
            ..
        } = diamond();
        let i8t = m.int(8);
        let i1t = m.int(1);
        let i32t = m.int(32);
        let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
        let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
        let create_ty = m.func_ty(i32t, vec![i32t, bind_ty, i32t, i1t]);
        let create = m.function(
            "dx.op.createHandleFromBinding",
            create_ty,
            Some(Attr::ReadNone),
            false,
        );
        let ann_ty = m.func_ty(i32t, vec![i32t, i32t, props_ty]);
        let annotate = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
        let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
        let load = m.function("dx.op.rawBufferLoad.i32", load_ty, Some(Attr::ReadOnly), false);

        let slot_c = m.i32(slot);
        let space_c = m.i32(space);
        let srv_kind = m.i8(kind as u8);
        let bind = m.aggregate(bind_ty, &[slot_c, slot_c, space_c, srv_kind]);
        let zero = m.i32(0);
        let eleven = m.i32(11);
        let props = m.aggregate(props_ty, &[eleven, zero]);
        let op_create = m.i32(217);
        let op_ann = m.i32(216);
        let op_load = m.i32(139);
        let non_unif = m.bool(false);

        let raw_h = m.call(b, create, vec![op_create, bind, slot_c, non_unif]);
        let h = m.call(b, annotate, vec![op_ann, raw_h, props]);
        let first = m.call(b, load, vec![op_load, h, x]);
        let tail = m.new_block();
        m.terminate(join, Term::CondBr(c, then, tail));
        m.terminate(tail, Term::Ret);
        m.call(then, writes, vec![y, x]);
        let second = m.call(join, load, vec![op_load, h, x]);
        m.call(join, writes, vec![first, second]);
        m.optimise(REUSE);
        assert_eq!(
            stores(&m, join),
            [vec![first, if expected_pure { first } else { second }]]
        );
    }
}

#[test]
fn contiguous_scalar_raw_srv_loads_coalesce_unless_separated_by_write() {
    let Diamond {
        k: Kit {
            mut m, b, writes, ..
        },
        x,
        y,
        ..
    } = diamond();
    let i1t = m.int(1);
    let i8t = m.int(8);
    let i32t = m.int(32);
    let f32t = m.float();
    let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let ret_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let create_ty = m.func_ty(i32t, vec![i32t, bind_ty, i32t, i1t]);
    let create = m.function(
        "dx.op.createHandleFromBinding",
        create_ty,
        Some(Attr::ReadNone),
        false,
    );
    let ann_ty = m.func_ty(i32t, vec![i32t, i32t, props_ty]);
    let annotate = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let load_ty = m.func_ty(ret_ty, vec![i32t, i32t, i32t, i32t, i8t, i32t]);
    let load = m.function("dx.op.rawBufferLoad.f32", load_ty, Some(Attr::ReadOnly), false);

    let zero = m.i32(0);
    let srv_kind = m.i8(0);
    let bind = m.aggregate(bind_ty, &[zero, zero, zero, srv_kind]);
    let eleven = m.i32(11);
    let props = m.aggregate(props_ty, &[eleven, zero]);
    let op_create = m.i32(217);
    let op_ann = m.i32(216);
    let op_load = m.i32(139);
    let undef = m.undef(i32t);
    let mask1 = m.i8(1);
    let align4 = m.i32(4);
    let non_unif = m.bool(false);
    let raw_h = m.call(b, create, vec![op_create, bind, zero, non_unif]);
    let h = m.call(b, annotate, vec![op_ann, raw_h, props]);

    // Give the fixture a proven range. An arbitrary u32 could wrap
    // at +4 and must be kept scalar for 32-bit wrap safety.
    let bounded = m.i32(0x00ff_fff0);
    let x = m.bin(b, Bin::And, x, bounded);
    let y = m.bin(b, Bin::And, y, bounded);

    // Out-of-order base offsets (x + 12, x + 0, x + 8, x + 4) coalesce to one mask=15 load.
    let o12 = m.i32(12);
    let o8 = m.i32(8);
    let o4 = m.i32(4);
    let a12 = m.bin(b, Bin::Add, x, o12);
    let l12 = m.call(b, load, vec![op_load, h, a12, undef, mask1, align4]);
    let l0 = m.call(b, load, vec![op_load, h, x, undef, mask1, align4]);
    let a8 = m.bin(b, Bin::Add, x, o8);
    let l8 = m.call(b, load, vec![op_load, h, a8, undef, mask1, align4]);
    let a4 = m.bin(b, Bin::Add, x, o4);
    let l4 = m.call(b, load, vec![op_load, h, a4, undef, mask1, align4]);
    let e12 = m.extract(b, l12, 0);
    let e0 = m.extract(b, l0, 0);
    let e8 = m.extract(b, l8, 0);
    let e4 = m.extract(b, l4, 0);
    let v12 = m.cast(b, Cast::Bitcast, e12, i32t);
    let v0 = m.cast(b, Cast::Bitcast, e0, i32t);
    let v8 = m.cast(b, Cast::Bitcast, e8, i32t);
    let v4 = m.cast(b, Cast::Bitcast, e4, i32t);
    m.call(b, writes, vec![v0, v4]);
    m.call(b, writes, vec![v8, v12]);

    // Constant offsets separated by a write stay two separate loads.
    let c0 = m.i32(64);
    let c4 = m.i32(68);
    let lc0 = m.call(b, load, vec![op_load, h, c0, undef, mask1, align4]);
    m.call(b, writes, vec![x, y]);
    let lc4 = m.call(b, load, vec![op_load, h, c4, undef, mask1, align4]);
    let ec0 = m.extract(b, lc0, 0);
    let ec4 = m.extract(b, lc4, 0);
    let vc0 = m.cast(b, Cast::Bitcast, ec0, i32t);
    let vc4 = m.cast(b, Cast::Bitcast, ec4, i32t);
    m.call(b, writes, vec![vc0, vc4]);

    // Loads separated by a 1-dword gap (y + 16, y + 24) merge into mask=7 (lanes 0 and 2).
    let o16 = m.i32(16);
    let o24 = m.i32(24);
    let g16 = m.bin(b, Bin::Add, y, o16);
    let g24 = m.bin(b, Bin::Add, y, o24);
    let lg16 = m.call(b, load, vec![op_load, h, g16, undef, mask1, align4]);
    let lg24 = m.call(b, load, vec![op_load, h, g24, undef, mask1, align4]);
    let eg16 = m.extract(b, lg16, 0);
    let eg24 = m.extract(b, lg24, 0);
    let vg16 = m.cast(b, Cast::Bitcast, eg16, i32t);
    let vg24 = m.cast(b, Cast::Bitcast, eg24, i32t);
    m.call(b, writes, vec![vg16, vg24]);

    m.optimise(WIDE | DEAD | FOLD | REUSE);

    let raw_loads: Vec<_> = m.blocks[b]
        .body
        .iter()
        .filter_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.rawBufferLoad.f32" => {
                Some((args[2], m.int_k(args[4]).unwrap().1))
            }
            _ => None,
        })
        .collect();
    assert_eq!(raw_loads, vec![(x, 15), (c0, 1), (c4, 1), (g16, 7)]);
    let lanes: Vec<_> = m.blocks[b]
        .body
        .iter()
        .filter_map(|&id| match m.insts[id as usize].op {
            Op::Extract(V::Inst(_), lane) => Some(lane),
            _ => None,
        })
        .collect();
    assert_eq!(lanes, vec![3, 0, 2, 1, 0, 0, 0, 2]);
}

#[test]
fn binary_umin_and_const_heap_handle_fold() {
    let Kit { mut m, b, writes, .. } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let bin_fn = m.function("dx.op.binary.i32", bin_ty, Some(Attr::ReadNone), false);
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let heap_fn = m.function(
        "dx.op.createHandleFromHeap",
        heap_ty,
        Some(Attr::ReadNone),
        false,
    );
    let op_bin = m.i32(40); // UMin
    let c75 = m.i32(75);
    let c2047 = m.i32(2047);
    let clamped = m.call(b, bin_fn, vec![op_bin, c75, c2047]);
    let op_heap = m.i32(218);
    let f_false = m.bool(false);
    let f_true = m.bool(true);
    let h = m.call(b, heap_fn, vec![op_heap, clamped, f_false, f_true]);
    m.call(b, writes, vec![h, clamped]);
    m.terminate(b, Term::Ret);
    m.optimise(FOLD | DEAD);

    let heap_args = m.blocks[b]
        .body
        .iter()
        .find_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, args) if m.funcs[*f as usize].name == "dx.op.createHandleFromHeap" => {
                Some(args.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(m.int_k(heap_args[1]), Some((32, 75)));
    assert_eq!(m.int_k(heap_args[3]), Some((1, 0)));
}

#[test]
fn loop_invariant_handles_and_host_table_reads_hoist_to_preheader() {
    let Kit { mut m, b: pre, writes, .. } = kit();
    let i1t = m.int(1);
    let i8t = m.int(8);
    let i32t = m.int(32);
    let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let create_ty = m.func_ty(i32t, vec![i32t, bind_ty, i32t, i1t]);
    let create = m.function(
        "dx.op.createHandleFromBinding",
        create_ty,
        Some(Attr::ReadNone),
        false,
    );
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let create_heap = m.function(
        "dx.op.createHandleFromHeap",
        heap_ty,
        Some(Attr::ReadNone),
        false,
    );
    let ann_ty = m.func_ty(i32t, vec![i32t, i32t, props_ty]);
    let annotate = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let load_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let load = m.function("dx.op.rawBufferLoad.i32", load_ty, Some(Attr::ReadOnly), false);

    let slot_c = m.i32(u32::from(SLOT_MEMORY));
    let space_c = m.i32(ROOT_CBV_SPACE);
    let srv_kind = m.i8(0);
    let bind = m.aggregate(bind_ty, &[slot_c, slot_c, space_c, srv_kind]);
    let zero = m.i32(0);
    let one = m.i32(1);
    let limit = m.i32(4);
    let eleven = m.i32(11);
    let props = m.aggregate(props_ty, &[eleven, zero]);
    let op_create = m.i32(217);
    let op_heap = m.i32(218);
    let op_ann = m.i32(216);
    let op_load = m.i32(139);
    let f_false = m.bool(false);
    let f_true = m.bool(true);

    let hdr = m.new_block();
    let exit = m.new_block();
    let gid_ty = m.func_ty(i32t, vec![i32t]);
    let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);
    let idx = m.call(pre, gid_fn, vec![zero]);
    m.terminate(pre, Term::Br(hdr));

    let iv = m.phi(hdr, i32t);
    let raw_tbl = m.call(hdr, create, vec![op_create, bind, slot_c, f_false]);
    let tbl = m.call(hdr, annotate, vec![op_ann, raw_tbl, props]);
    let inv_read = m.call(hdr, load, vec![op_load, tbl, idx]);
    let var_read = m.call(hdr, load, vec![op_load, tbl, iv]);
    let raw_heap = m.call(hdr, create_heap, vec![op_heap, inv_read, f_false, f_false]);
    let h_heap = m.call(hdr, annotate, vec![op_ann, raw_heap, props]);
    m.call(hdr, writes, vec![h_heap, var_read]);
    // Non-uniform heap handle with variant index must stay in the loop.
    let raw_nu = m.call(hdr, create_heap, vec![op_heap, idx, f_false, f_true]);
    m.call(hdr, writes, vec![raw_nu, var_read]);
    let next_iv = m.bin(hdr, Bin::Add, iv, one);
    m.set_phi(iv, vec![(zero, pre), (next_iv, hdr)]);
    let cond = m.cmp(hdr, pred::IULT, next_iv, limit);
    m.terminate(hdr, Term::CondBr(cond, hdr, exit));
    m.terminate(exit, Term::Ret);

    m.optimise(REUSE);

    let pre_calls: Vec<&str> = m.blocks[pre]
        .body
        .iter()
        .filter_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, _) => Some(m.funcs[*f as usize].name.as_str()),
            _ => None,
        })
        .collect();
    assert!(pre_calls.contains(&"dx.op.createHandleFromBinding"));
    assert!(pre_calls.contains(&"dx.op.rawBufferLoad.i32"));
    assert!(pre_calls.contains(&"dx.op.createHandleFromHeap"));
    assert_eq!(
        pre_calls.iter().filter(|&&n| n == "dx.op.annotateHandle").count(),
        2
    );
    // Only the variant table read and non-uniform handle call remain in hdr.
    let hdr_loads = m.blocks[hdr]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.rawBufferLoad.i32"))
        .count();
    assert_eq!(hdr_loads, 1);
}

#[test]
fn a_constant_read_from_a_heap_slot_stays_in_its_branch_of_a_loop() {
    let Kit {
        mut m,
        b: pre,
        writes,
        ..
    } = kit();
    let i1t = m.int(1);
    let i8t = m.int(8);
    let i32t = m.int(32);
    let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let create_ty = m.func_ty(i32t, vec![i32t, bind_ty, i32t, i1t]);
    let create = m.function(
        "dx.op.createHandleFromBinding",
        create_ty,
        Some(Attr::ReadNone),
        false,
    );
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let create_heap = m.function(
        "dx.op.createHandleFromHeap",
        heap_ty,
        Some(Attr::ReadNone),
        false,
    );
    let ann_ty = m.func_ty(i32t, vec![i32t, i32t, props_ty]);
    let annotate = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let cb_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    let cbuffer = m.function(
        "dx.op.cbufferLoadLegacy.i32",
        cb_ty,
        Some(Attr::ReadOnly),
        false,
    );
    let gid_ty = m.func_ty(i32t, vec![i32t]);
    let gid_fn = m.function("dx.op.groupId.i32", gid_ty, Some(Attr::ReadNone), false);

    let zero = m.i32(0);
    let one = m.i32(1);
    let four = m.i32(4);
    let cbv_kind = m.i8(2);
    let bind = m.aggregate(bind_ty, &[zero, zero, zero, cbv_kind]);
    let thirteen = m.i32(13);
    let size = m.i32(0x1_0000);
    let props = m.aggregate(props_ty, &[thirteen, size]);
    let op_create = m.i32(217);
    let op_heap = m.i32(218);
    let op_ann = m.i32(216);
    let op_cb = m.i32(59);
    let f_false = m.bool(false);

    let hdr = m.new_block();
    let arm = m.new_block();
    let latch = m.new_block();
    let exit = m.new_block();
    let slot = m.call(pre, gid_fn, vec![zero]);
    let raw_heap = m.call(pre, create_heap, vec![op_heap, slot, f_false, f_false]);
    let heap = m.call(pre, annotate, vec![op_ann, raw_heap, props]);
    let raw_bound = m.call(pre, create, vec![op_create, bind, zero, f_false]);
    let bound = m.call(pre, annotate, vec![op_ann, raw_bound, props]);
    m.terminate(pre, Term::Br(hdr));

    let iv = m.phi(hdr, i32t);
    let constant_view = m.cmp(hdr, pred::EQ, slot, zero);
    m.terminate(hdr, Term::CondBr(constant_view, arm, latch));

    let from_heap = m.call(arm, cbuffer, vec![op_cb, heap, zero]);
    let from_bound = m.call(arm, cbuffer, vec![op_cb, bound, zero]);
    m.call(arm, writes, vec![from_heap, from_bound]);
    m.terminate(arm, Term::Br(latch));

    let next_iv = m.bin(latch, Bin::Add, iv, one);
    m.set_phi(iv, vec![(zero, pre), (next_iv, latch)]);
    let more = m.cmp(latch, pred::IULT, next_iv, four);
    m.terminate(latch, Term::CondBr(more, hdr, exit));
    m.terminate(exit, Term::Ret);

    m.optimise(REUSE);

    let reads_in = |b: usize| -> Vec<V> {
        m.blocks[b]
            .body
            .iter()
            .filter(|&&id| {
                matches!(m.insts[id as usize].op, Op::Call(f, _) if m.funcs[f as usize].name == "dx.op.cbufferLoadLegacy.i32")
            })
            .map(|&id| V::Inst(id))
            .collect()
    };
    assert_eq!(
        reads_in(arm),
        vec![from_heap],
        "the heap slot's constant read stays behind its check"
    );
    assert_eq!(
        reads_in(pre),
        vec![from_bound],
        "the bound constant view's read leaves the loop"
    );
}

#[test]
fn a_join_of_one_value_and_two_equal_joins() {
    let Diamond {
        k: Kit { mut m, writes, .. },
        x,
        y,
        then,
        other,
        join,
        ..
    } = diamond();
    let i32t = m.int(32);
    let one = m.phi(join, i32t);
    m.set_phi(one, vec![(x, then), (x, other)]);
    let p = m.phi(join, i32t);
    m.set_phi(p, vec![(x, then), (y, other)]);
    let q = m.phi(join, i32t);
    m.set_phi(q, vec![(y, other), (x, then)]);
    m.call(join, writes, vec![one, p]);
    let sum = m.bin(join, Bin::Add, p, q);
    m.call(join, writes, vec![sum, q]);
    m.optimise(FOLD | REUSE);
    assert_eq!(
        m.blocks[join].phis,
        [match p {
            V::Inst(i) => i,
            _ => unreachable!(),
        }]
    );
    let stores = stores(&m, join);
    assert_eq!(stores[0], [x, p]);
    assert_eq!(stores[1][1], p);
    m.write();
}

// ---- the passes against an interpreter, on random programs ----

/// Runs `m` on `inputs`: the stores it makes, in order (and how it
/// ended). Reads a value before its definition ran: a panic.
fn run(m: &Module, inputs: &[u32]) -> Vec<(String, Vec<u64>)> {
    let mut vals: Vec<Option<u64>> = vec![None; m.insts.len()];
    let mut memory = [0u64; 16];
    let mut trace = Vec::new();
    let eval = |vals: &[Option<u64>], v: V| -> u64 {
        match v {
            V::Inst(i) => vals[i as usize].expect("a value defined before its use"),
            V::Const(c) => {
                match (&m.consts[c as usize].1, m.int_bits(m.consts[c as usize].0)) {
                    (Const::Int(x), Some(bits)) => *x as u64 & mask(bits),
                    (Const::Float(bits), _) => u64::from(*bits),
                    _ => 0,
                }
            }
            _ => panic!("a global or function as a value"),
        }
    };
    let (mut b, mut from) = (0usize, usize::MAX);
    for _ in 0..4000 {
        let blk = &m.blocks[b];
        // Joins take their values together, before any is assigned.
        let joined: Vec<(u32, u64)> = blk
            .phis
            .iter()
            .map(|&p| {
                let Op::Phi(incoming) = &m.insts[p as usize].op else {
                    panic!("a join")
                };
                let v = incoming
                    .iter()
                    .find(|x| x.1 == from)
                    .expect("a value for the edge taken");
                (p, eval(&vals, v.0))
            })
            .collect();
        for (p, x) in joined {
            vals[p as usize] = Some(x);
        }
        for &i in &blk.body {
            let inst = &m.insts[i as usize];
            let bits = m.int_bits(inst.ty);
            let float = |x: u64| f32::from_bits(x as u32);
            let r = match &inst.op {
                Op::Bin(op, x, y) => {
                    let (x, y) = (eval(&vals, *x), eval(&vals, *y));
                    match bits {
                        Some(bits) => {
                            let r = match op {
                                Bin::Add => x.wrapping_add(y),
                                Bin::Sub => x.wrapping_sub(y),
                                Bin::Mul => x.wrapping_mul(y),
                                Bin::And => x & y,
                                Bin::Or => x | y,
                                Bin::Xor => x ^ y,
                                Bin::Shl => x << y,
                                Bin::LShr => x >> y,
                                Bin::AShr => (signed(bits, x) >> y) as u64,
                                _ => panic!("no divisions here"),
                            };
                            r & mask(bits)
                        }
                        None => {
                            let (x, y) = (float(x), float(y));
                            let r = match op {
                                Bin::Add => x + y,
                                Bin::Sub => x - y,
                                _ => x * y,
                            };
                            u64::from(r.to_bits())
                        }
                    }
                }
                Op::Cmp(p, x, y) => {
                    let wide = m.int_bits(m.type_of(*x));
                    let (x, y) = (eval(&vals, *x), eval(&vals, *y));
                    let holds = match wide {
                        Some(bits) => {
                            let (sx, sy) = (signed(bits, x), signed(bits, y));
                            match *p {
                                pred::EQ => x == y,
                                pred::NE => x != y,
                                pred::IUGT => x > y,
                                pred::IUGE => x >= y,
                                pred::IULT => x < y,
                                pred::IULE => x <= y,
                                pred::SGT => sx > sy,
                                pred::SGE => sx >= sy,
                                pred::SLT => sx < sy,
                                _ => sx <= sy,
                            }
                        }
                        None => {
                            let (x, y) = (float(x), float(y));
                            if x.is_nan() || y.is_nan() {
                                p & 8 != 0
                            } else {
                                (p & 1 != 0 && x == y)
                                    || (p & 2 != 0 && x > y)
                                    || (p & 4 != 0 && x < y)
                            }
                        }
                    };
                    u64::from(holds)
                }
                Op::Select(c, t, f) => {
                    if eval(&vals, *c) != 0 {
                        eval(&vals, *t)
                    } else {
                        eval(&vals, *f)
                    }
                }
                Op::Cast(op, x) => {
                    let from_bits = m.int_bits(m.type_of(*x));
                    let x = eval(&vals, *x);
                    match (op, from_bits, bits) {
                        (Cast::Bitcast, _, _) => x,
                        (Cast::ZExt, _, _) => x,
                        (Cast::SExt, Some(f), Some(t)) => signed(f, x) as u64 & mask(t),
                        (Cast::Trunc, _, Some(t)) => x & mask(t),
                        _ => panic!("a cast the generator does not make"),
                    }
                }
                Op::Call(f, args) => {
                    let a: Vec<u64> = args.iter().map(|&v| eval(&vals, v)).collect();
                    let name = m.funcs[*f as usize].name.as_str();
                    match name {
                        "dx.op.loadInput.i32" => {
                            u64::from(inputs[(a[0] ^ a[1]) as usize % inputs.len()])
                        }
                        "dx.op.unaryBits.i32" if a[0] == 31 => {
                            u64::from((a[1] as u32).count_ones())
                        }
                        "dx.op.tertiary.i32" if matches!(a[0], 51 | 52) => {
                            let width = (a[1] as u32) & 31;
                            let offset = (a[2] as u32) & 31;
                            let val = a[3] as u32;
                            let res = if width == 0 {
                                0
                            } else if width + offset < 32 {
                                let shl = val << (32 - width - offset);
                                if a[0] == 51 {
                                    ((shl as i32) >> (32 - width)) as u32
                                } else {
                                    shl >> (32 - width)
                                }
                            } else if a[0] == 51 {
                                ((val as i32) >> offset) as u32
                            } else {
                                val >> offset
                            };
                            u64::from(res)
                        }
                        "dx.op.binary.i32" => a[0].min(a[1]),
                        "dx.op.cbufferLoadLegacy.i32" => u64::from(
                            inputs[a[0] as usize % inputs.len()].rotate_left(a[1] as u32 & 31),
                        ),
                        "dx.op.bufferLoad.i32" => memory[(a[0] ^ a[1]) as usize % 16],
                        "dx.op.waveReadLaneFirst.i32" => a[0] ^ a[1],
                        _ => {
                            memory[a[0] as usize % 16] = a[1];
                            trace.push((name.to_owned(), a));
                            0
                        }
                    }
                }
                _ => panic!("an instruction the generator does not make"),
            };
            vals[i as usize] = Some(r);
        }
        from = b;
        b = match blk.term.expect("a terminator") {
            Term::Ret => {
                trace.push(("ret".into(), Vec::new()));
                return trace;
            }
            Term::Br(t) => t,
            Term::CondBr(c, t, f) => {
                if eval(&vals, c) != 0 {
                    t
                } else {
                    f
                }
            }
        };
    }
    trace.push(("still running".into(), Vec::new()));
    trace
}

/// A random structured program over a few registers, as the lowering
/// makes them: every register joined at every join, conditions tested
/// again behind their branch, values computed again.
struct Gen {
    k: Kit,
    rng: u64,
    regs: Vec<V>,
    conds: Vec<V>,
    cur: usize,
    input: V,
    table: V,
    wave: V,
    /// The operands of the block's last read (to read the place again,
    /// and to store to it).
    last: Option<(V, V)>,
}

impl Gen {
    fn next(&mut self, n: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) % n
    }

    fn reg(&mut self) -> V {
        let n = self.next(self.regs.len() as u64) as usize;
        self.regs[n]
    }

    /// A register or a small constant.
    fn value(&mut self) -> V {
        match self.next(4) {
            0 => {
                let k = [0u32, 1, 2, 31, u32::MAX, 0x8000_0000, 7][self.next(7) as usize];
                self.k.m.i32(k)
            }
            _ => self.reg(),
        }
    }

    fn cond(&mut self) -> V {
        let c = self.cur;
        let made = match self.next(6) {
            0 if !self.conds.is_empty() => {
                let n = self.next(self.conds.len() as u64) as usize;
                return self.conds[n];
            }
            1 if self.conds.len() > 1 => {
                let (a, b) = (
                    self.next(self.conds.len() as u64),
                    self.next(self.conds.len() as u64),
                );
                let op = [Bin::And, Bin::Or, Bin::Xor][self.next(3) as usize];
                self.k
                    .m
                    .bin(c, op, self.conds[a as usize], self.conds[b as usize])
            }
            2 if !self.conds.is_empty() => {
                let n = self.next(self.conds.len() as u64) as usize;
                let t = self.k.m.bool(true);
                self.k.m.bin(c, Bin::Xor, self.conds[n], t)
            }
            _ => {
                let p = pred::EQ + self.next(10) as u8;
                let (x, y) = (self.reg(), self.value());
                self.k.m.cmp(c, p, x, y)
            }
        };
        self.conds.push(made);
        made
    }

    fn statement(&mut self) {
        let c = self.cur;
        let d = self.next(self.regs.len() as u64) as usize;
        let i32t = self.k.m.int(32);
        let f32t = self.k.m.float();
        let r = match self.next(14) {
            0..=3 => {
                let op = [Bin::Add, Bin::Sub, Bin::Mul, Bin::And, Bin::Or, Bin::Xor]
                    [self.next(6) as usize];
                let (x, y) = (self.value(), self.value());
                self.k.m.bin(c, op, x, y)
            }
            4 => {
                let op = [Bin::Shl, Bin::LShr, Bin::AShr][self.next(3) as usize];
                let x = self.value();
                let by = self.next(32) as u32;
                let by = self.k.m.i32(by);
                self.k.m.bin(c, op, x, by)
            }
            5 | 6 => {
                // A guarded write: the old value where the guard fails.
                let g = self.cond();
                let x = self.value();
                self.k.m.select(self.cur, g, x, self.regs[d])
            }
            7 => {
                let (x, y) = (self.value(), self.value());
                let f = [self.k.pure, self.input, self.table, self.wave][self.next(4) as usize];
                self.k.m.call(c, f, vec![x, y])
            }
            8 | 9 => {
                let again = self.next(2) == 0;
                let (x, y) = match self.last {
                    Some(last) if again => last,
                    _ => (self.value(), self.value()),
                };
                self.last = Some((x, y));
                self.k.m.call(c, self.k.reads, vec![x, y])
            }
            10 => {
                // A store, half the time to the place read last.
                let (mut x, y) = (self.value(), self.value());
                let there = self.next(2) == 0;
                if let Some((a, b)) = self.last
                    && there
                {
                    x = self.k.m.bin(c, Bin::Xor, a, b);
                }
                self.k.m.call(c, self.k.writes, vec![x, y]);
                return;
            }
            11 => {
                // Float arithmetic, read back as bits.
                let (x, y) = (self.value(), self.value());
                let (x, y) = (
                    self.k.m.cast(c, Cast::Bitcast, x, f32t),
                    self.k.m.cast(c, Cast::Bitcast, y, f32t),
                );
                let op = [Bin::Add, Bin::Sub, Bin::Mul][self.next(3) as usize];
                let f = self.k.m.bin(c, op, x, y);
                if self.next(2) == 0 {
                    let p = self.next(16) as u8;
                    let t = self.k.m.cmp(c, p, f, y);
                    self.conds.push(t);
                }
                self.k.m.cast(c, Cast::Bitcast, f, i32t)
            }
            12 => {
                let g = self.cond();
                self.k.m.cast(self.cur, Cast::ZExt, g, i32t)
            }
            _ => {
                let x = self.value();
                let f = self.k.m.cast(c, Cast::Bitcast, x, f32t);
                self.k.m.cast(c, Cast::Bitcast, f, i32t)
            }
        };
        self.regs[d] = r;
    }

    fn code(&mut self, depth: u32) {
        for _ in 0..1 + self.next(6) {
            match self.next(8) {
                0 | 1 if depth > 0 => self.branch(depth - 1),
                2 if depth > 0 => self.repeat(depth - 1),
                _ => self.statement(),
            }
        }
    }

    /// if / else, every register joined.
    fn branch(&mut self, depth: u32) {
        let c = self.cond();
        let i32t = self.k.m.int(32);
        let (then, other, join) = (
            self.k.m.new_block(),
            self.k.m.new_block(),
            self.k.m.new_block(),
        );
        self.k.m.terminate(self.cur, Term::CondBr(c, then, other));
        let (before, known) = (self.regs.clone(), self.conds.len());
        self.cur = then;
        self.last = None;
        self.code(depth);
        let (then_regs, then_end) = (std::mem::replace(&mut self.regs, before), self.cur);
        self.k.m.terminate(then_end, Term::Br(join));
        self.conds.truncate(known);
        self.cur = other;
        self.last = None;
        if self.next(3) != 0 {
            self.code(depth);
        }
        let other_end = self.cur;
        self.k.m.terminate(other_end, Term::Br(join));
        self.conds.truncate(known);
        for (r, &t) in then_regs.iter().enumerate() {
            let p = self.k.m.phi(join, i32t);
            self.k
                .m
                .set_phi(p, vec![(t, then_end), (self.regs[r], other_end)]);
            self.regs[r] = p;
        }
        self.cur = join;
        self.last = None;
    }

    /// A loop that runs at most a few times, every register joined at
    /// its head.
    fn repeat(&mut self, depth: u32) {
        let i32t = self.k.m.int(32);
        let (head, exit) = (self.k.m.new_block(), self.k.m.new_block());
        let before = self.cur;
        self.k.m.terminate(before, Term::Br(head));
        let entering = self.regs.clone();
        let joins: Vec<V> = (0..self.regs.len())
            .map(|_| self.k.m.phi(head, i32t))
            .collect();
        let count = self.k.m.phi(head, i32t);
        self.regs = joins.clone();
        let known = self.conds.len();
        self.cur = head;
        self.last = None;
        self.code(depth);
        let one = self.k.m.i32(1);
        let next = self.k.m.bin(self.cur, Bin::Add, count, one);
        let limit = 1 + self.next(3) as u32;
        let limit = self.k.m.i32(limit);
        let mut more = self.k.m.cmp(self.cur, pred::IULT, next, limit);
        if self.next(2) == 0 {
            let c = self.cond();
            more = self.k.m.bin(self.cur, Bin::And, more, c);
        }
        let latch = self.cur;
        self.k.m.terminate(latch, Term::CondBr(more, head, exit));
        for (r, &p) in joins.iter().enumerate() {
            self.k
                .m
                .set_phi(p, vec![(entering[r], before), (self.regs[r], latch)]);
        }
        let zero = self.k.m.i32(0);
        self.k.m.set_phi(count, vec![(zero, before), (next, latch)]);
        self.conds.truncate(known);
        self.cur = exit;
        self.last = None;
    }
}

fn random_program(seed: u64) -> Module {
    let mut k = kit();
    let i32t = k.m.int(32);
    let fty = k.m.func_ty(i32t, vec![i32t, i32t]);
    let input =
        k.m.function("dx.op.loadInput.i32", fty, Some(Attr::ReadNone), false);
    let table = k.m.function(
        "dx.op.cbufferLoadLegacy.i32",
        fty,
        Some(Attr::ReadOnly),
        false,
    );
    let wave = k.m.function(
        "dx.op.waveReadLaneFirst.i32",
        fty,
        Some(Attr::NoUnwind),
        false,
    );
    let b = k.b;
    let mut g = Gen {
        k,
        rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        regs: Vec::new(),
        conds: Vec::new(),
        cur: b,
        input,
        table,
        wave,
        last: None,
    };
    for r in 0..5 {
        let (x, y) = (g.k.m.i32(r), g.k.m.i32(r * 3));
        let v = g.k.m.call(b, input, vec![x, y]);
        g.regs.push(v);
    }
    g.code(3);
    g.code(2);
    // Every register is read at the end.
    for r in 0..g.regs.len() {
        let at = g.k.m.i32(r as u32);
        g.k.m.call(g.cur, g.k.writes, vec![at, g.regs[r]]);
    }
    g.k.m.terminate(g.cur, Term::Ret);
    g.k.m
}

#[test]
fn redundant_barriers_collapse_unless_separated_by_memory_ops() {
    let mut k = kit();
    let i32t = k.m.int(32);
    let void = k.m.void();
    let fty = k.m.func_ty(void, vec![i32t, i32t]);
    k.m.ptr(fty);
    let barrier = k
        .m
        .function("dx.op.barrier", fty, Some(Attr::NoDuplicate), false);
    let op80 = k.m.i32(80);
    let m9 = k.m.i32(9);
    let m1 = k.m.i32(1);
    let zero = k.m.i32(0);
    k.m.call(k.b, barrier, vec![op80, m1]);
    k.m.call(k.b, barrier, vec![op80, m9]);
    k.m.call(k.b, barrier, vec![op80, m9]);
    k.m.call(k.b, k.writes, vec![zero, zero]);
    k.m.call(k.b, barrier, vec![op80, m9]);
    k.m.terminate(k.b, Term::Ret);
    k.m.optimise(DEAD);
    let barriers: Vec<u32> = k.m.blocks[k.b]
        .body
        .iter()
        .filter_map(|&idx| k.m.barrier_mode(idx))
        .collect();
    assert_eq!(barriers, vec![9, 9]);
    k.m.write();
}

#[test]
fn every_pass_leaves_what_random_programs_store() {
    let mut removed = 0;
    for seed in 1..=400u64 {
        let plain = random_program(seed);
        let inputs: Vec<Vec<u32>> = (0..6u32)
            .map(|n| {
                (0..7u32)
                    .map(|i| match n {
                        0 => 0,
                        1 => i,
                        2 => u32::MAX - i,
                        _ => {
                            (seed as u32 ^ n)
                                .wrapping_mul(0x9E37_79B9)
                                .rotate_left(i * 5)
                                ^ (i << 28)
                        }
                    })
                    .collect()
            })
            .collect();
        let expected: Vec<_> = inputs.iter().map(|i| run(&plain, i)).collect();
        let written: usize = plain
            .blocks
            .iter()
            .map(|b| b.body.len() + b.phis.len())
            .sum();
        for passes in [
            DEAD,
            FOLD,
            REUSE,
            FACTS,
            LOADS,
            FIXED,
            DOM_LOADS,
            WIDE,
            FOLD | FACTS,
            FOLD | REUSE | DEAD,
            ALL,
        ] {
            let mut m = random_program(seed);
            m.optimise(passes);
            for (i, want) in inputs.iter().zip(&expected) {
                assert_eq!(&run(&m, i), want, "seed {seed}, passes {passes}");
            }
            if passes == ALL {
                let left: usize = m.blocks.iter().map(|b| b.body.len() + b.phis.len()).sum();
                removed += written - left;
            }
            m.write();
        }
    }
    // The programs are of the wasteful kind: the passes find work.
    assert!(removed > 4000, "{removed} instructions removed");
}

#[test]
fn countbits_mask_lt_pair_folds_to_console_lane() {
    let Kit {
        mut m,
        b: entry,
        pure: _,
        reads: _,
        writes,
    } = kit();
    let i32t = m.int(32);
    let fty = m.func_ty(i32t, vec![i32t, i32t]);
    let load_input = m.function("dx.op.loadInput.i32", fty, Some(Attr::ReadNone), false);
    let unary_bits = m.function("dx.op.unaryBits.i32", fty, Some(Attr::ReadNone), false);
    let k63 = m.i32(63);
    let k32 = m.i32(32);
    let k31 = m.i32(31);
    let k1 = m.i32(1);
    let k0 = m.i32(0);
    let km1 = m.i32(u32::MAX);
    let k_cb = m.i32(31);

    let tid = m.call(entry, load_input, vec![k0, k0]);
    let cl = m.bin(entry, Bin::And, tid, k63);
    // Low half mask < cl
    let sh_lo = m.bin(entry, Bin::And, cl, k31);
    let s1_lo = m.bin(entry, Bin::Shl, k1, sh_lo);
    let sub_lo = m.bin(entry, Bin::Sub, s1_lo, k1);
    let uge_lo = m.cmp(entry, pred::IUGE, cl, k32);
    let sel_lo = m.select(entry, uge_lo, km1, sub_lo);
    let cnt_lo = m.call(entry, unary_bits, vec![k_cb, sel_lo]);
    // High half mask < cl
    let ult_cl = m.cmp(entry, pred::IULT, cl, k32);
    let cl_m32 = m.bin(entry, Bin::Sub, cl, k32);
    let below_hi = m.select(entry, ult_cl, k0, cl_m32);
    let sh_hi = m.bin(entry, Bin::And, below_hi, k31);
    let s1_hi = m.bin(entry, Bin::Shl, k1, sh_hi);
    let sub_hi = m.bin(entry, Bin::Sub, s1_hi, k1);
    let uge_hi = m.cmp(entry, pred::IUGE, below_hi, k32);
    let sel_hi = m.select(entry, uge_hi, km1, sub_hi);
    let cnt_hi = m.call(entry, unary_bits, vec![k_cb, sel_hi]);
    let total = m.bin(entry, Bin::Add, cnt_hi, cnt_lo);
    m.call(entry, writes, vec![total, k0]);
    m.terminate(entry, Term::Ret);

    let expected: Vec<_> = [0u32, 1, 17, 31, 32, 45, 63, 64, 127]
        .into_iter()
        .map(|x| run(&m, &[x])[0].1[0])
        .collect();
    m.optimise(ALL);
    let kept: Vec<_> = m.blocks[entry]
        .body
        .iter()
        .filter_map(|&id| match &m.insts[id as usize].op {
            Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.unaryBits.i32" => Some(id),
            _ => None,
        })
        .collect();
    assert!(kept.is_empty(), "expected Countbits pair to fold away: {kept:?}");
    for (x, want) in [0u32, 1, 17, 31, 32, 45, 63, 64, 127].into_iter().zip(expected) {
        assert_eq!(want, (x & 63) as u64);
        assert_eq!(run(&m, &[x])[0].1[0], want);
    }
}

#[test]
fn shared_sibling_heap_handles_hoist_to_lca() {
    let Diamond {
        k: Kit {
            mut m,
            b: entry,
            pure,
            reads: _,
            writes,
        },
        x: base,
        y: _,
        c: _,
        then: left,
        other: right,
        join: _,
    } = diamond();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let heap_ty = m.func_ty(i32t, vec![i32t, i32t, i1t, i1t]);
    let heap = m.function("dx.op.createHandleFromHeap", heap_ty, Some(Attr::ReadNone), false);
    let ann_ty = m.func_ty(i32t, vec![i32t, i32t, props_ty]);
    let ann = m.function("dx.op.annotateHandle", ann_ty, Some(Attr::ReadNone), false);
    let (k11, k0, k448, k5, k40, k999999, k218, k216) = (
        m.i32(11),
        m.i32(0),
        m.i32(448),
        m.i32(5),
        m.i32(40),
        m.i32(999999),
        m.i32(218),
        m.i32(216),
    );
    let f_false = m.bool(false);
    let props = m.aggregate(props_ty, &[k11, k0]);

    for b in [left, right] {
        let sum = m.bin(b, Bin::Add, base, k448);
        let idx = m.bin(b, Bin::LShr, sum, k5);
        let clamped = m.call(b, pure, vec![k40, idx, k999999]);
        let h = m.call(b, heap, vec![k218, clamped, f_false, f_false]);
        let ah = m.call(b, ann, vec![k216, h, props]);
        let bk = m.i32(b as u32);
        m.call(b, writes, vec![ah, bk]);
    }

    m.optimise(ALL);
    let count_in = |blk: usize, op_name: &str| {
        m.blocks[blk]
            .body
            .iter()
            .filter(|&&id| match &m.insts[id as usize].op {
                Op::Call(f, _) => m.funcs[*f as usize].name == op_name,
                _ => false,
            })
            .count()
    };
    assert_eq!(count_in(entry, "dx.op.createHandleFromHeap"), 1);
    assert_eq!(count_in(entry, "dx.op.annotateHandle"), 1);
    assert_eq!(count_in(left, "dx.op.createHandleFromHeap"), 0);
    assert_eq!(count_in(right, "dx.op.createHandleFromHeap"), 0);
}

#[test]
fn bitcast_select_and_guarded_select_chains_collapse() {
    let Kit {
        mut m,
        b: entry,
        pure: _,
        reads,
        writes,
    } = kit();
    let f32t = m.float();
    let i32t = m.int(32);
    let zero_i = m.i32(0);
    let one_i = m.i32(1);
    let half_f = m.f32(0.5f32.to_bits());
    let scale_f = m.f32(2.0f32.to_bits());

    let raw_a = m.call(entry, reads, vec![zero_i, zero_i]);
    let raw_b = m.call(entry, reads, vec![one_i, one_i]);
    let cond = m.cmp(entry, pred::NE, raw_a, zero_i);
    let a_f = m.cast(entry, Cast::Bitcast, raw_a, f32t);
    let sel1_i = m.select(entry, cond, raw_a, zero_i);
    let sel1_f = m.cast(entry, Cast::Bitcast, sel1_i, f32t);
    let sum_f = m.bin(entry, Bin::Add, sel1_f, half_f);
    let sum_i = m.cast(entry, Cast::Bitcast, sum_f, i32t);
    let sel2_i = m.select(entry, cond, sum_i, raw_b);
    let sel2_f = m.cast(entry, Cast::Bitcast, sel2_i, f32t);
    let prod_f = m.bin(entry, Bin::Mul, scale_f, sel2_f);
    let prod_i = m.cast(entry, Cast::Bitcast, prod_f, i32t);
    let final_i = m.select(entry, cond, prod_i, zero_i);
    let _ = a_f;
    m.call(entry, writes, vec![final_i, zero_i]);
    m.terminate(entry, Term::Ret);

    let expected: Vec<_> = [(0u32, 7u32), (1065353216, 99)]
        .into_iter()
        .map(|(a, b)| run(&m, &[a, b])[0].1[0])
        .collect();
    m.optimise(ALL);
    let selects = m.blocks[entry]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
        .count();
    assert_eq!(selects, 1, "expected intermediate guarded selects to collapse");
    for ((a, b), want) in [(0u32, 7u32), (1065353216, 99)].into_iter().zip(expected) {
        assert_eq!(run(&m, &[a, b])[0].1[0], want);
    }
}

#[test]
fn narrow_guarded_selects_skips_dead_select_sharing_operand_with_live_arm() {
    // Regression test for red smoke / explosions in 6a17862db2c70793:
    // When `outer = select(cond, mid, fallback)` narrows `mid = select(cond, op(v), v)`
    // away (`uses[mid] -> 0`), `drop_dead_uses` drops `uses[v]` from 2 to 1 (its only
    // remaining use is inside the live TRUE arm `op(v)`). Visiting the now-dead `mid`
    // used to see `uses[v] == 1` on `mid`'s false arm and mutate `v = bitcast(sel1)`
    // to the false arm of `sel1`, silently corrupting the live true arm.
    let Kit {
        mut m,
        b: entry,
        pure: _,
        reads,
        writes,
    } = kit();
    let f32t = m.float();
    let i32t = m.int(32);
    let zero_i = m.i32(0);
    let one_i = m.i32(1);
    let two_i = m.i32(2);
    let add_f = m.f32(1.5f32.to_bits());

    let cond_src = m.call(entry, reads, vec![zero_i, zero_i]);
    let new_val = m.call(entry, reads, vec![one_i, one_i]);
    let old_val = m.call(entry, reads, vec![two_i, two_i]);
    let cond = m.cmp(entry, pred::NE, cond_src, zero_i);

    let sel1_i = m.select(entry, cond, new_val, old_val);
    let v_f = m.cast(entry, Cast::Bitcast, sel1_i, f32t);
    let updated_f = m.bin(entry, Bin::Add, v_f, add_f);
    let mid_f = m.select(entry, cond, updated_f, v_f);
    let mid_i = m.cast(entry, Cast::Bitcast, mid_f, i32t);
    let outer_i = m.select(entry, cond, mid_i, zero_i);
    m.call(entry, writes, vec![outer_i, zero_i]);
    m.terminate(entry, Term::Ret);

    let cases = [
        [0u32, 2.0f32.to_bits(), 100.0f32.to_bits()],
        [1u32, 2.0f32.to_bits(), 100.0f32.to_bits()],
        [1u32, 0.25f32.to_bits(), 50.0f32.to_bits()],
    ];
    let expected: Vec<_> = cases.iter().map(|c| run(&m, c)[0].1[0]).collect();

    m.optimise(DEAD | FOLD | REUSE);

    for (case, want) in cases.iter().zip(expected) {
        assert_eq!(
            run(&m, case)[0].1[0],
            want,
            "dead inner select must not rewrite shared bitcast operand to false arm"
        );
    }
}

#[test]
fn uniform_wave_read_lane_first_folds() {
    let mut m = Module::default();
    let void = m.void();
    let i32t = m.int(32);
    let fty = m.func_ty(void, vec![]);
    m.ptr(fty);
    let main = m.function("main", fty, None, true);
    let entry = m.new_block();
    let k0 = m.i32(0);
    let k5 = m.i32(5);
    let gid = m.emit_dx_op(entry, "groupId.i32", Attr::ReadNone, i32t, 94, &[k0]);
    let scaled = m.bin(entry, Bin::Shl, gid, k5);
    let rd = m.emit_dx_op(
        entry,
        "waveReadLaneFirst.i32",
        Attr::NoUnwind,
        i32t,
        118,
        &[scaled],
    );
    let (_, _, writes, _) = {
        let _ = main;
        let write_ty = m.func_ty(void, vec![i32t, i32t]);
        m.ptr(write_ty);
        let wf = m.function("test.write", write_ty, Some(Attr::NoUnwind), false);
        ((), (), wf, ())
    };
    m.call(entry, writes, vec![rd, k0]);
    m.terminate(entry, Term::Ret);
    m.optimise(ALL);
    assert!(
        !m.blocks[entry].body.iter().any(|&id| {
            matches!(&m.insts[id as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.waveReadLaneFirst.i32")
        }),
        "uniform waveReadLaneFirst should fold away"
    );
}

#[test]
fn wave32_cooperative_interval_scan_rewrites_176b_lookup() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let i8t = m.int(8);
    let f32t = m.float();
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k4 = m.i32(4);
    let k5 = m.i32(5);
    let k64 = m.i32(64);
    let k176 = m.i32(176);
    let k4096 = m.i32(4096);
    let kneg1 = m.i32((-1i32) as u32);
    let bfalse = m.bool(false);
    let undef32 = m.undef(i32t);
    let k3_i8 = m.k(i8t, 8, 3);
    let res_ty = m.named_struct(
        "dx.types.ResRet.f32",
        vec![f32t, f32t, f32t, f32t, i32t],
    );
    let handle = m.emit_dx_op(
        entry,
        "createHandleFromHeap",
        Attr::ReadOnly,
        i32t,
        218,
        &[k0, k0, bfalse, bfalse],
    );
    let gid = m.emit_dx_op(entry, "groupId.i32", Attr::ReadNone, i32t, 94, &[k0]);
    let lid = m.emit_dx_op(entry, "threadIdInGroup.i32", Attr::ReadNone, i32t, 95, &[k0]);
    let gbase = m.bin(entry, Bin::Shl, gid, k5);
    let tid = m.bin(entry, Bin::Add, gbase, lid);
    let base = k4;
    let cbuf_ty = m.named_struct("dx.types.CBufRet.i32", vec![i32t; 4]);
    let cbuf = m.emit_dx_op(
        entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        cbuf_ty,
        59,
        &[handle, k0],
    );
    let count = m.extract(entry, cbuf, 0);
    let pre = m.new_block();
    let hdr = m.new_block();
    let latch = m.new_block();
    let found = m.new_block();
    let miss = m.new_block();
    let join = m.new_block();

    m.terminate(entry, Term::Br(pre));
    m.terminate(pre, Term::Br(hdr));

    let k_phi = m.phi(hdr, i32t);
    let i_phi = m.phi(hdr, i32t);
    let idx = m.bin(hdr, Bin::Add, i_phi, base);
    let off_mul = m.bin(hdr, Bin::Mul, idx, k176);
    let byte_off = m.bin(hdr, Bin::Add, off_mul, k64);
    let raw = m.emit_dx_op(
        hdr,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        res_ty,
        139,
        &[handle, byte_off, undef32, k3_i8, k4],
    );
    let fs = m.extract(hdr, raw, 0);
    let start = m.cast(hdr, Cast::Bitcast, fs, i32t);
    let fl = m.extract(hdr, raw, 1);
    let len = m.cast(hdr, Cast::Bitcast, fl, i32t);
    let end = m.bin(hdr, Bin::Add, start, len);
    let c1 = m.cmp(hdr, pred::IULE, start, tid);
    let c2 = m.cmp(hdr, pred::IUGT, end, tid);
    let hit = m.bin(hdr, Bin::And, c1, c2);
    m.terminate(hdr, Term::CondBr(hit, found, latch));

    let next_i = m.bin(latch, Bin::Add, i_phi, k1);
    let dc = m.cmp(latch, pred::IUGE, next_i, count);
    let next_k = m.bin(latch, Bin::Add, k_phi, k1);
    let dl = m.cmp(latch, pred::IUGE, next_k, k4096);
    let exit = m.bin(latch, Bin::Or, dc, dl);
    m.terminate(latch, Term::CondBr(exit, miss, hdr));

    m.terminate(found, Term::Br(join));
    m.terminate(miss, Term::Br(join));
    let res = m.phi(join, i32t);
    m.set_phi(k_phi, vec![(k0, pre), (next_k, latch)]);
    m.set_phi(i_phi, vec![(k0, pre), (next_i, latch)]);
    m.set_phi(res, vec![(idx, found), (kneg1, miss)]);
    m.call(join, writes, vec![res, k0]);
    m.terminate(join, Term::Ret);

    m.optimise(ALL);
    assert!(
        m.funcs.iter().any(|f| f.name == "dx.op.waveActiveBallot"),
        "expected cooperative interval scan rewrite to introduce waveActiveBallot"
    );
}

#[test]
fn invariant_wave_waterfall_loop_collapses() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let i64t = m.int(64);
    let f32t = m.float();
    let bfalse = m.bool(false);
    let btrue = m.bool(true);
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k32 = m.k(i64t, 64, 32);
    let k256 = m.i32(256);
    let h_ty = m.named_struct("dx.types.Handle", vec![i32t]);
    let res_ty = m.named_struct("dx.types.ResRet.f32", vec![f32t, f32t, f32t, f32t, i32t]);
    let coord = m.emit_dx_op(entry, "loadInput.f32", Attr::ReadNone, f32t, 4, &[k0, k0]);
    let d0 = m.emit_dx_op(entry, "loadInput.i32", Attr::ReadNone, i32t, 4, &[k1, k0]);
    let d1 = m.emit_dx_op(entry, "loadInput.i32", Attr::ReadNone, i32t, 4, &[k1, k1]);
    let d2 = m.emit_dx_op(entry, "loadInput.i32", Attr::ReadNone, i32t, 4, &[k0, k1]);
    let d3 = m.emit_dx_op(entry, "loadInput.i32", Attr::ReadNone, i32t, 4, &[k0, k0]);
    let srv = m.emit_dx_op(
        entry,
        "createHandleFromHeap",
        Attr::ReadOnly,
        h_ty,
        218,
        &[k0, k0, bfalse, bfalse],
    );
    let smp = m.emit_dx_op(
        entry,
        "createHandleFromHeap",
        Attr::ReadOnly,
        h_ty,
        218,
        &[k1, btrue, bfalse, bfalse],
    );
    let z0 = m.cast(entry, Cast::ZExt, d0, i64t);
    let z1 = m.cast(entry, Cast::ZExt, d1, i64t);
    let s1 = m.bin(entry, Bin::Shl, z1, k32);
    let p0 = m.bin(entry, Bin::Or, z0, s1);
    let z2 = m.cast(entry, Cast::ZExt, d2, i64t);
    let z3 = m.cast(entry, Cast::ZExt, d3, i64t);
    let s3 = m.bin(entry, Bin::Shl, z3, k32);
    let p1 = m.bin(entry, Bin::Or, z2, s3);

    let hdr = m.new_block();
    let exit = m.new_block();
    m.terminate(entry, Term::Br(hdr));

    let i_phi = m.phi(hdr, i32t);
    let acc0 = m.phi(hdr, i32t);
    let acc1 = m.phi(hdr, i32t);
    let r0 = m.emit_dx_op(hdr, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[d0]);
    let r1 = m.emit_dx_op(hdr, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[d1]);
    let r2 = m.emit_dx_op(hdr, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[d2]);
    let r3 = m.emit_dx_op(hdr, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[d3]);
    let rz0 = m.cast(hdr, Cast::ZExt, r0, i64t);
    let rz1 = m.cast(hdr, Cast::ZExt, r1, i64t);
    let rs1 = m.bin(hdr, Bin::Shl, rz1, k32);
    let rp0 = m.bin(hdr, Bin::Or, rz0, rs1);
    let eq0 = m.cmp(hdr, pred::EQ, rp0, p0);
    let rz2 = m.cast(hdr, Cast::ZExt, r2, i64t);
    let rz3 = m.cast(hdr, Cast::ZExt, r3, i64t);
    let rs3 = m.bin(hdr, Bin::Shl, rz3, k32);
    let rp1 = m.bin(hdr, Bin::Or, rz2, rs3);
    let eq1 = m.cmp(hdr, pred::EQ, rp1, p1);
    let mcond = m.bin(hdr, Bin::And, eq0, eq1);
    let samp = m.emit_dx_op(
        hdr,
        "sampleLevel.f32",
        Attr::ReadOnly,
        res_ty,
        62,
        &[srv, smp, coord, coord, coord, coord, k0, k0, k0, coord],
    );
    let ex0 = m.extract(hdr, samp, 0);
    let ex1 = m.extract(hdr, samp, 1);
    let b0 = m.cast(hdr, Cast::Bitcast, ex0, i32t);
    let b1 = m.cast(hdr, Cast::Bitcast, ex1, i32t);
    let upd0 = m.select(hdr, mcond, b0, acc0);
    let upd1 = m.select(hdr, mcond, b1, acc1);
    let neg1 = m.bin(hdr, Bin::Xor, eq1, btrue);
    let nomatch = m.select(hdr, eq0, neg1, btrue);
    let i_next = m.bin(hdr, Bin::Add, i_phi, k1);
    let bound = m.cmp(hdr, pred::IULT, i_next, k256);
    let cont = m.bin(hdr, Bin::And, nomatch, bound);
    m.terminate(hdr, Term::CondBr(cont, hdr, exit));
    m.set_phi(i_phi, vec![(k0, entry), (i_next, hdr)]);
    m.set_phi(acc0, vec![(k0, entry), (upd0, hdr)]);
    m.set_phi(acc1, vec![(k1, entry), (upd1, hdr)]);

    let sum = m.bin(exit, Bin::Add, upd0, upd1);
    let _w = m.call(exit, writes, vec![sum, k0]);
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);
    let reached = m.reached();
    assert!(!reached[hdr], "waterfall loop header should be bypassed");
    let has_rlf = (0..m.blocks.len())
        .filter(|&b| reached[b])
        .flat_map(|b| m.blocks[b].body.iter().copied())
        .any(|id| m.wave_rlf_arg(V::Inst(id)).is_some());
    assert!(!has_rlf, "collapsed waterfall should leave no waveReadLaneFirst");
}

#[test]
fn empty_wave_waterfall_spinloop_collapses() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k4096 = m.i32(4096);
    let idx = m.emit_dx_op(entry, "loadInput.i32", Attr::ReadNone, i32t, 4, &[k0, k0]);
    let hdr = m.new_block();
    let exit = m.new_block();
    m.terminate(entry, Term::Br(hdr));

    let i_phi = m.phi(hdr, i32t);
    let rlf = m.emit_dx_op(hdr, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[idx]);
    let eq = m.cmp(hdr, pred::EQ, rlf, idx);
    let i_next = m.bin(hdr, Bin::Add, i_phi, k1);
    let bound = m.cmp(hdr, pred::IUGE, i_next, k4096);
    let exit_cond = m.bin(hdr, Bin::Or, eq, bound);
    m.terminate(hdr, Term::CondBr(exit_cond, exit, hdr));
    m.set_phi(i_phi, vec![(k0, entry), (i_next, hdr)]);

    let _w = m.call(exit, writes, vec![idx, k0]);
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);
    let reached = m.reached();
    assert!(!reached[hdr], "empty waterfall spinloop should collapse");
}

#[test]
fn folds_add_sub_shift_mask_bfrev_float_ops_and_uniform_heap_nu() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let f32t = m.float();
    let h_ty = m.named_struct("dx.types.Handle", vec![i32t]);
    let r_ty = m.named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);
    let cbuf_ty = m.named_struct("dx.types.CBufRet.i32", vec![i32t; 4]);
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k4 = m.i32(4);
    let k8 = m.i32(8);
    let k16 = m.i32(16);
    let k255 = m.i32(255);
    let k65535 = m.i32(65535);
    let k17336 = m.i32(17336);
    let bfalse = m.bool(false);
    let btrue = m.bool(true);

    let tid = m.emit_dx_op(
        entry,
        "threadId.i32",
        Attr::ReadNone,
        i32t,
        93,
        &[k0],
    );
    // (tid + 17336) - 17336 -> tid
    let add_k = m.bin(entry, Bin::Add, tid, k17336);
    let cancel_k = m.bin(entry, Bin::Sub, add_k, k17336);
    // zext(tid < 10) + (tid & 255) <= 256 -> ((x << 16) >> 16) -> x
    let cmp = m.cmp(entry, pred::IULT, cancel_k, k8);
    let z = m.cast(entry, Cast::ZExt, cmp, i32t);
    let lo = m.bin(entry, Bin::And, cancel_k, k255);
    let sum_bounded = m.bin(entry, Bin::Add, z, lo);
    let shl16 = m.bin(entry, Bin::Shl, sum_bounded, k16);
    let lshr16 = m.bin(entry, Bin::LShr, shl16, k16);
    // ((tid << 16) >> 16) & 65535 -> tid & 65535
    let shl_u = m.bin(entry, Bin::Shl, tid, k16);
    let lshr_u = m.bin(entry, Bin::LShr, shl_u, k16);
    let masked = m.bin(entry, Bin::And, lshr_u, k65535);
    // Bfrev(1) -> 0x80000000
    let bfrev = m.emit_dx_op(entry, "unary.i32", Attr::ReadNone, i32t, 30, &[k1]);

    // FMax / FMin / FMad
    let f1 = m.f32(1.0f32.to_bits());
    let f2 = m.f32(2.0f32.to_bits());
    let f3 = m.f32(3.0f32.to_bits());
    let fmax_const = m.emit_dx_op(entry, "binary.f32", Attr::ReadNone, f32t, 35, &[f1, f2]);
    let fmad_const =
        m.emit_dx_op(entry, "tertiary.f32", Attr::ReadNone, f32t, 46, &[f2, f3, fmax_const]);
    let f_in = m.cast(entry, Cast::SiToFp, tid, f32t);
    let fmax1 = m.emit_dx_op(entry, "binary.f32", Attr::ReadNone, f32t, 35, &[f_in, f1]);
    let fmax2 = m.emit_dx_op(entry, "binary.f32", Attr::ReadNone, f32t, 35, &[fmax1, f2]);
    let fmin1 = m.emit_dx_op(entry, "binary.f32", Attr::ReadNone, f32t, 36, &[fmax2, fmad_const]);
    let fmin2 = m.emit_dx_op(entry, "binary.f32", Attr::ReadNone, f32t, 36, &[fmin1, fmad_const]);
    let f_bits = m.cast(entry, Cast::Bitcast, fmin2, i32t);

    // Uniform heap handle with nonUniformIndex = true -> cleared to false
    let cbuf_h = m.emit_dx_op(
        entry,
        "createHandleFromHeap",
        Attr::ReadNone,
        h_ty,
        218,
        &[k0, bfalse, bfalse],
    );
    let cb_load = m.emit_dx_op(
        entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        cbuf_ty,
        59,
        &[cbuf_h, k0],
    );
    let cb_w = m.extract(entry, cb_load, 0);
    let cb_idx = m.bin(entry, Bin::Add, cb_w, k4);
    let nu_h = m.emit_dx_op(
        entry,
        "createHandleFromHeap",
        Attr::ReadNone,
        h_ty,
        218,
        &[cb_idx, bfalse, btrue],
    );
    let ann = m.emit_dx_op(
        entry,
        "annotateHandle",
        Attr::ReadNone,
        h_ty,
        216,
        &[nu_h, k0],
    );
    let mask1 = m.i8(1);
    let buf = m.emit_dx_op(
        entry,
        "rawBufferLoad.i32",
        Attr::ReadOnly,
        r_ty,
        139,
        &[ann, lshr16, k0, mask1, k4],
    );
    let bw = m.extract(entry, buf, 0);

    let a1 = m.bin(entry, Bin::Add, bw, masked);
    let a2 = m.bin(entry, Bin::Add, a1, bfrev);
    let a3 = m.bin(entry, Bin::Add, a2, f_bits);
    let _w = m.call(entry, writes, vec![a3, k0]);
    m.terminate(entry, Term::Ret);
    let _ = i1t;

    m.optimise(ALL);

    let mut heap_calls = 0usize;
    let mut heap_nu_true = 0usize;
    let mut shl_count = 0usize;
    let mut lshr_count = 0usize;
    let mut bfrev_count = 0usize;
    let mut fmax_count = 0usize;
    let mut fmin_count = 0usize;
    let mut fmad_count = 0usize;
    let mut has_80000000 = false;
    let mut has_17336 = false;
    for &id in &m.blocks[entry].body {
        match &m.insts[id as usize].op {
            Op::Bin(Bin::Shl, _, _) => shl_count += 1,
            Op::Bin(Bin::LShr, _, _) => lshr_count += 1,
            Op::Bin(Bin::Add, _, k) | Op::Bin(Bin::Sub, _, k) => {
                if m.int_k(*k) == Some((32, 0x8000_0000)) {
                    has_80000000 = true;
                }
                if m.int_k(*k) == Some((32, 17336)) {
                    has_17336 = true;
                }
            }
            Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
                "dx.op.createHandleFromHeap" => {
                    heap_calls += 1;
                    if args.get(3).is_some_and(|&nu| m.int_k(nu) == Some((1, 1))) {
                        heap_nu_true += 1;
                    }
                }
                "dx.op.unary.i32" => bfrev_count += 1,
                "dx.op.binary.f32" => {
                    if m.int_k(args[0]) == Some((32, 35)) {
                        fmax_count += 1;
                    } else if m.int_k(args[0]) == Some((32, 36)) {
                        fmin_count += 1;
                    }
                }
                "dx.op.tertiary.f32" => fmad_count += 1,
                _ => {}
            },
            _ => {}
        }
    }
    assert!(!has_17336, "17336 add/sub pair should cancel");
    assert_eq!(shl_count, 0, "both shl(16) should fold away");
    assert_eq!(lshr_count, 0, "both lshr(16) should fold away");
    assert_eq!(bfrev_count, 0, "Bfrev(1) should constant fold");
    assert!(has_80000000, "folded Bfrev(1) constant 0x80000000 should be used");
    assert_eq!(fmax_count, 1, "nested FMax should collapse to one");
    assert_eq!(fmin_count, 1, "redundant FMin should collapse to one");
    assert_eq!(fmad_count, 0, "constant FMad should fold");
    assert!(heap_calls >= 1);
    assert_eq!(heap_nu_true, 0, "wave-uniform heap handle should clear nonUniformIndex");
}

#[test]
fn folds_urem_pow2_add_low_mask_umin_cmp0_and_bool_selects() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let k0 = m.i32(0);
    let kneg1 = m.k(i32t, 32, u64::from(u32::MAX));
    let kneg32 = m.k(i32t, 32, u64::from((-32i32) as u32));
    let k32 = m.i32(32);
    let k4096 = m.i32(4096);
    let bfalse = m.bool(false);
    let btrue = m.bool(true);

    let tid = m.emit_dx_op(entry, "threadId.i32", Attr::ReadNone, i32t, 93, &[k0]);
    let lane = m.emit_dx_op(entry, "waveGetLaneIndex", Attr::ReadNone, i32t, 111, &[]);
    // ((tid & -32) + (lane & 31)) % 32 -> (lane & 31)
    let aligned = m.bin(entry, Bin::And, tid, kneg32);
    let k31 = m.k(i32t, 32, 31);
    let lane_bound = m.bin(entry, Bin::And, lane, k31);
    let sum = m.bin(entry, Bin::Add, aligned, lane_bound);
    let urem = m.bin(entry, Bin::URem, sum, k32);

    // cmp ne (UMin(tid, 4096)), 0 inside known != 0 branch -> folds
    let not_zero = m.cmp(entry, pred::EQ, tid, k0);
    let nz_blk = m.new_block();
    let join = m.new_block();
    m.terminate(entry, Term::CondBr(not_zero, join, nz_blk));

    let umin_z = m.emit_dx_op(nz_blk, "binary.i32", Attr::ReadNone, i32t, 40, &[tid, k4096]);
    let cmp_umin = m.cmp(nz_blk, pred::NE, umin_z, k0);
    // select(c, -1, 0) == -1 -> c, plus select(c, false, true), select(c, true, x), select(c, x, false)
    let extra_c = m.cmp(nz_blk, pred::IULT, tid, k32);
    let neg_or_zero = m.select(nz_blk, cmp_umin, kneg1, k0);
    let is_neg = m.cmp(nz_blk, pred::EQ, neg_or_zero, kneg1);
    let inv = m.select(nz_blk, is_neg, bfalse, btrue);
    let or_x = m.select(nz_blk, inv, btrue, extra_c);
    let and_x = m.select(nz_blk, or_x, extra_c, bfalse);
    let sel_z = m.cast(nz_blk, Cast::ZExt, and_x, i32t);
    m.terminate(nz_blk, Term::Br(join));

    let phi_b = m.phi(join, i1t);
    m.set_phi(phi_b, vec![(btrue, entry), (and_x, nz_blk)]);
    let phi_res = m.phi(join, i32t);
    m.set_phi(phi_res, vec![(k0, entry), (sel_z, nz_blk)]);
    let out = m.bin(join, Bin::Add, urem, phi_res);
    let _w = m.call(join, writes, vec![out, k0]);
    m.terminate(join, Term::Ret);

    m.optimise(ALL);

    let reached = m.reached();
    for (bi, blk) in m.blocks.iter().enumerate() {
        if !reached[bi] {
            continue;
        }
        for &id in &blk.body {
            assert!(
                !matches!(m.insts[id as usize].op, Op::Bin(Bin::URem, _, _)),
                "URem pow2 should lower to And"
            );
            if matches!(m.insts[id as usize].op, Op::Select(..)) {
                panic!("i1 selects and cmp_umin select should all simplify away");
            }
        }
    }
}

#[test]
fn folds_pow2_udiv_xor_select_unary_bits_and_wave32_ballot() {
    let before = crate::emit::lower::TEST_HOST_WAVE32.replace(Some(true));
    let result = std::panic::catch_unwind(|| {
        let Kit {
            mut m,
            b: entry,
            writes,
            ..
        } = kit();
        let i32t = m.int(32);
        let four = m.named_struct("dx.types.fouri32", vec![i32t; 4]);
        let k0 = m.i32(0);
        let k1 = m.i32(1);
        let k8 = m.i32(8);
        let k32 = m.i32(32);
        let k_dead = m.k(i32t, 32, 0x0000_00F0);
        let btrue = m.bool(true);
        let bfalse = m.bool(false);

        let tid = m.emit_dx_op(entry, "threadId.i32", Attr::ReadNone, i32t, 93, &[k0]);
        let tid2 = m.emit_dx_op(entry, "threadId.i32", Attr::ReadNone, i32t, 93, &[k1]);
        let lane = m.emit_dx_op(entry, "waveGetLaneIndex", Attr::ReadNone, i32t, 111, &[]);
        let lane_uge_32 = m.cmp(entry, pred::IUGE, lane, k32);
        let div8 = m.bin(entry, Bin::UDiv, tid, k8);

        let ballot = m.emit_dx_op(entry, "waveActiveBallot", Attr::NoUnwind, four, 116, &[btrue]);
        let hi = m.extract(entry, ballot, 1);
        let lo = m.extract(entry, ballot, 0);
        let c = m.cmp(entry, pred::IULT, tid, k32);
        let s0 = m.select(entry, c, k0, lo);
        let s1 = m.select(entry, c, lo, k0);
        let cb0 = m.emit_dx_op(entry, "unaryBits.i32", Attr::ReadNone, i32t, 31, &[s0]);
        let cb1 = m.emit_dx_op(entry, "unaryBits.i32", Attr::ReadNone, i32t, 31, &[s1]);
        let sum_cb = m.bin(entry, Bin::Add, cb0, cb1);
        let any_set = m.cmp(entry, pred::NE, sum_cb, k0);

        let c_neg = m.bin(entry, Bin::Xor, c, btrue);
        let c2 = m.cmp(entry, pred::IULT, tid2, k32);
        let sel_not = m.select(entry, c_neg, bfalse, c2);
        let sel_not_neg = m.bin(entry, Bin::Xor, sel_not, btrue);
        let taut = m.bin(entry, Bin::Or, sel_not, sel_not_neg);

        let fbl0 = m.emit_dx_op(entry, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[k0]);
        let fbl4 = m.emit_dx_op(entry, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[k_dead]);

        let sel_not_i = m.cast(entry, Cast::ZExt, sel_not, i32t);
        let any_set_i = m.cast(entry, Cast::ZExt, any_set, i32t);
        let lane_guard_i = m.select(entry, lane_uge_32, k32, k8);
        let taut_i = m.select(entry, taut, k1, hi);

        let _w0 = m.call(entry, writes, vec![div8, hi]);
        let _w1 = m.call(entry, writes, vec![any_set_i, sel_not_i]);
        let _w2 = m.call(entry, writes, vec![lane_guard_i, taut_i]);
        let _w3 = m.call(entry, writes, vec![fbl0, fbl4]);
        m.terminate(entry, Term::Ret);

        m.optimise(ALL);

        let mut saw_lshr = false;
        let body = &m.blocks[entry].body;
        for &id in body {
            let op = &m.insts[id as usize].op;
            if let Op::Bin(Bin::LShr, _, sh) = op
                && m.int_k(*sh) == Some((32, 3))
            {
                saw_lshr = true;
            }
            assert!(!matches!(op, Op::Bin(Bin::UDiv, _, _)), "pow2 UDiv should lower to LShr");
            assert!(!matches!(op, Op::Extract(_, 1)), "Wave32 ballot extract 1 should fold to 0");
            if let Op::Call(f, args) = op
                && m.funcs[*f as usize].name == "dx.op.unaryBits.i32"
            {
                panic!("all unaryBits (countbits + const FirstbitLo) should fold or be eliminated, found {:?}", args);
            }
            assert!(!matches!(op, Op::Select(..)), "inverted/constant i1 select and lane_uge_32 select should fold");
        }
        assert!(saw_lshr, "div8 should become lshr by 3");
    });
    crate::emit::lower::TEST_HOST_WAVE32.set(before);
    result.unwrap();
}

#[test]
fn wave_uniform_tracks_srv_loads_and_uniform_phis_and_rejects_divergent_phis() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let h_ty = m.named_struct("dx.types.Handle", vec![i32t]);
    let r_ty = m.named_struct("dx.types.ResRet.i32", vec![i32t; 5]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let i8t = m.int(8);
    let k8_0 = m.i8(0);
    let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k11 = m.i32(11);
    let u_undef = m.undef(i32t);
    let mask1 = m.i8(1);
    let k4 = m.i32(4);
    let k32 = m.i32(32);
    let bfalse = m.bool(false);
    let btrue = m.bool(true);
    let props = m.aggregate(props_ty, &[k11, k0]);
    let bind = m.aggregate(bind_ty, &[k0, k0, k0, k8_0]);

    let gid = m.emit_dx_op(entry, "groupId.i32", Attr::ReadNone, i32t, 94, &[k0]);
    let tid = m.emit_dx_op(entry, "threadId.i32", Attr::ReadNone, i32t, 93, &[k0]);
    let srv_b = m.emit_dx_op(entry, "createHandleFromBinding", Attr::ReadNone, h_ty, 217, &[bind, k0, bfalse]);
    let srv_h = m.emit_dx_op(entry, "annotateHandle", Attr::ReadNone, h_ty, 216, &[srv_b, props]);

    // Uniform diamond: uniform groupId branch + uniform SRV rawBufferLoad -> Phi -> uniform heap index.
    let uni_c = m.cmp(entry, pred::NE, gid, k0);
    let u_left = m.new_block();
    let u_right = m.new_block();
    let u_join = m.new_block();
    m.terminate(entry, Term::CondBr(uni_c, u_left, u_right));

    let off_l = m.bin(u_left, Bin::Shl, gid, k4);
    let load_l = m.emit_dx_op(u_left, "rawBufferLoad.i32", Attr::ReadOnly, r_ty, 139, &[srv_h, off_l, u_undef, mask1, k4]);
    let val_l = m.extract(u_left, load_l, 0);
    m.terminate(u_left, Term::Br(u_join));

    let load_r = m.emit_dx_op(u_right, "rawBufferLoad.i32", Attr::ReadOnly, r_ty, 139, &[srv_h, k32, u_undef, mask1, k4]);
    let val_r = m.extract(u_right, load_r, 0);
    m.terminate(u_right, Term::Br(u_join));

    let phi_u = m.phi(u_join, i32t);
    m.set_phi(phi_u, vec![(val_l, u_left), (val_r, u_right)]);
    let nu_cleared = m.emit_dx_op(u_join, "createHandleFromHeap", Attr::ReadNone, h_ty, 218, &[phi_u, bfalse, btrue]);
    let ann_u = m.emit_dx_op(u_join, "annotateHandle", Attr::ReadNone, h_ty, 216, &[nu_cleared, props]);
    let use_u = m.emit_dx_op(u_join, "rawBufferLoad.i32", Attr::ReadOnly, r_ty, 139, &[ann_u, k0, u_undef, mask1, k4]);
    let use_u0 = m.extract(u_join, use_u, 0);

    // Divergent diamond: divergent threadId branch joining constant inputs -> Phi must stay non-uniform.
    let div_c = m.cmp(u_join, pred::NE, tid, k0);
    let d_left = m.new_block();
    let d_right = m.new_block();
    let d_join = m.new_block();
    m.terminate(u_join, Term::CondBr(div_c, d_left, d_right));
    m.terminate(d_left, Term::Br(d_join));
    m.terminate(d_right, Term::Br(d_join));

    let phi_d = m.phi(d_join, i32t);
    m.set_phi(phi_d, vec![(k0, d_left), (k1, d_right)]);
    let nu_kept = m.emit_dx_op(d_join, "createHandleFromHeap", Attr::ReadNone, h_ty, 218, &[phi_d, bfalse, btrue]);
    let ann_d = m.emit_dx_op(d_join, "annotateHandle", Attr::ReadNone, h_ty, 216, &[nu_kept, props]);
    let use_d = m.emit_dx_op(d_join, "rawBufferLoad.i32", Attr::ReadOnly, r_ty, 139, &[ann_d, k0, u_undef, mask1, k4]);
    let use_d0 = m.extract(d_join, use_d, 0);
    let _w = m.call(d_join, writes, vec![use_u0, use_d0]);
    m.terminate(d_join, Term::Ret);

    m.optimise(ALL);

    let heap_nu_flag = |b_idx: usize| -> Option<bool> {
        m.blocks[b_idx].body.iter().find_map(|&id| {
            if let Op::Call(f, args) = &m.insts[id as usize].op
                && m.funcs[*f as usize].name == "dx.op.createHandleFromHeap"
                && let Some(&nu) = args.get(3)
                && let Some((1, v)) = m.int_k(nu)
            {
                return Some(v != 0);
            }
            None
        })
    };
    assert_eq!(heap_nu_flag(u_join), Some(false), "uniform SRV + uniform Phi should clear nonUniformIndex");
    assert_eq!(heap_nu_flag(d_join), Some(true), "divergent diamond Phi must keep nonUniformIndex=true");
}

#[test]
fn wave_uniform_and_rlf_fold_collapse_helper_lane_select() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k8 = m.i32(8);

    let lp = m.new_block();
    let exit = m.new_block();
    m.terminate(entry, Term::Br(lp));

    let idx = m.phi(lp, i32t);
    let rlf = m.emit_dx_op(lp, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[idx]);
    let helper = m.emit_dx_op(lp, "isHelperLane.i1", Attr::ReadNone, i1t, 221, &[]);
    let sel = m.select(lp, helper, idx, rlf);
    let next = m.bin(lp, Bin::Add, sel, k1);
    m.set_phi(idx, vec![(k0, entry), (next, lp)]);
    let done = m.cmp(lp, pred::IULT, next, k8);
    m.terminate(lp, Term::CondBr(done, lp, exit));

    let _w = m.call(exit, writes, vec![next, k0]);
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);

    for b in [entry, lp, exit] {
        for &id in &m.blocks[b].body {
            if let Op::Call(f, _) = &m.insts[id as usize].op {
                let name = &m.funcs[*f as usize].name;
                assert!(
                    !name.starts_with("dx.op.waveReadLaneFirst"),
                    "uniform helper-lane RLF select should fold away, found {name}"
                );
                assert_ne!(name, "dx.op.isHelperLane.i1", "isHelperLane guard should fold away");
            }
        }
    }
}

#[test]
fn select_facts_and_or_pairs_collapse_exec_chains() {
    let Kit {
        mut m,
        b: entry,
        reads,
        writes,
        ..
    } = kit();
    let kt = m.bool(true);
    let kf = m.bool(false);
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k2 = m.i32(2);

    let guard = m.call(entry, reads, vec![k0, k1]);
    let a = m.cmp(entry, pred::NE, guard, k0);
    let b = m.cmp(entry, pred::NE, guard, k1);
    let not_b = m.bin(entry, Bin::Xor, b, kt);
    // !a || !b == false on false branch => both `a` and `b` hold.
    let exit_cond = m.select(entry, a, not_b, kt);
    let body = m.new_block();
    let early = m.new_block();
    m.terminate(entry, Term::CondBr(exit_cond, early, body));
    m.terminate(early, Term::Ret);

    let g2 = m.call(body, reads, vec![k1, k0]);
    let p = m.cmp(body, pred::EQ, g2, k0);
    let q = m.cmp(body, pred::EQ, g2, k1);
    let not_q = m.bin(body, Bin::Xor, q, kt);
    // !p && !q == false on false branch => `p || q` holds.
    let pair_cond = m.select(body, p, kf, not_q);
    let inner = m.new_block();
    m.terminate(body, Term::CondBr(pair_cond, early, inner));

    let x = m.call(inner, reads, vec![k2, k0]);
    let flag = m.cmp(inner, pred::EQ, x, k2);
    let and_inner = m.bin(inner, Bin::And, q, flag);
    let sel_or = m.select(inner, p, flag, and_inner);
    let exec_and = m.bin(inner, Bin::And, b, sel_or);
    let exec_final = m.bin(inner, Bin::And, a, exec_and);
    let out = m.select(inner, exec_final, x, k0);
    let _w = m.call(inner, writes, vec![out, k0]);
    m.terminate(inner, Term::Ret);

    m.optimise(ALL);

    let writes_arg = m.blocks[inner]
        .body
        .iter()
        .rev()
        .find_map(|&id| match &m.insts[id as usize].op {
            Op::Call(_, args) => Some(args[0]),
            _ => None,
        })
        .unwrap();
    let V::Inst(si) = writes_arg else { panic!("expected select") };
    assert!(
        matches!(m.insts[si as usize].op, Op::Select(c, t, f) if c == flag && t == x && f == k0),
        "expected select and or-pair chain to collapse directly to `flag`"
    );
}

#[test]
fn reconvergent_divergent_branch_in_loop_preserves_uniform_counter_phi() {
    let Kit {
        mut m,
        b: entry,
        reads,
        writes,
        ..
    } = kit();
    let i1t = m.int(1);
    let i32t = m.int(32);
    let k0 = m.i32(0);
    let k1 = m.i32(1);

    let start = m.emit_dx_op(entry, "waveActiveOp.i32", Attr::NoUnwind, i32t, 119, &[k0]);
    let limit = m.emit_dx_op(entry, "waveActiveOp.i32", Attr::NoUnwind, i32t, 119, &[k1]);
    let hdr = m.new_block();
    let body = m.new_block();
    let arm_t = m.new_block();
    let arm_f = m.new_block();
    let latch = m.new_block();
    let exit = m.new_block();
    m.terminate(entry, Term::Br(hdr));

    let idx = m.phi(hdr, i32t);
    let rlf = m.emit_dx_op(hdr, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[idx]);
    let helper = m.emit_dx_op(hdr, "isHelperLane.i1", Attr::ReadNone, i1t, 221, &[]);
    let uni_idx = m.select(hdr, helper, idx, rlf);
    let next = m.bin(hdr, Bin::Add, uni_idx, k1);
    let more = m.cmp(hdr, pred::IULT, uni_idx, limit);
    m.terminate(hdr, Term::CondBr(more, body, exit));

    // Divergent if/else diamond inside loop that reconverges cleanly at `latch`.
    let lane_val = m.call(body, reads, vec![uni_idx, k0]);
    let div_cond = m.cmp(body, pred::EQ, lane_val, k0);
    m.terminate(body, Term::CondBr(div_cond, arm_t, arm_f));
    let _wt = m.call(arm_t, writes, vec![uni_idx, k0]);
    m.terminate(arm_t, Term::Br(latch));
    let _wf = m.call(arm_f, writes, vec![uni_idx, k1]);
    m.terminate(arm_f, Term::Br(latch));
    m.terminate(latch, Term::Br(hdr));

    m.set_phi(idx, vec![(start, entry), (next, latch)]);
    m.terminate(exit, Term::Ret);

    m.optimise(ALL);

    for b in [entry, hdr, body, arm_t, arm_f, latch, exit] {
        for &id in &m.blocks[b].body {
            if let Op::Call(f, _) = &m.insts[id as usize].op {
                let name = &m.funcs[*f as usize].name;
                assert!(
                    !name.starts_with("dx.op.waveReadLaneFirst"),
                    "uniform loop counter Phi with reconvergent inner branch should fold {name}"
                );
            }
        }
    }
}

#[test]
fn divergent_cbuffer_load_keeps_wave_read_lane_first() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let cbuf_ty = m.named_struct("dx.types.CBufRet.i32", vec![i32t; 4]);
    let h_ty = m.named_struct("dx.types.Handle", vec![i32t]);
    let k0 = m.i32(0);
    let bfalse = m.bool(false);

    let tid = m.emit_dx_op(entry, "threadId.i32", Attr::ReadNone, i32t, 93, &[k0]);
    let h = m.emit_dx_op(entry, "createHandleFromHeap", Attr::ReadNone, h_ty, 218, &[k0, bfalse, bfalse]);
    let cb = m.emit_dx_op(entry, "cbufferLoadLegacy.i32", Attr::ReadOnly, cbuf_ty, 59, &[h, tid]);
    let w0 = m.extract(entry, cb, 0);
    let rlf = m.emit_dx_op(entry, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[w0]);
    let _w = m.call(entry, writes, vec![rlf, k0]);
    m.terminate(entry, Term::Ret);

    m.optimise(ALL);
    let has_rlf = m.blocks[entry]
        .body
        .iter()
        .any(|&id| m.wave_rlf_arg(V::Inst(id)).is_some());
    assert!(has_rlf, "divergent cbufferLoadLegacy row must not fold waveReadLaneFirst");
}

#[test]
fn fixed_reuses_reads_across_blocks_only_without_buffer_stores() {
    for has_store in [false, true] {
        let Diamond {
            k: Kit { mut m, b, reads, writes, .. },
            x,
            y,
            other,
            join,
            ..
        } = diamond();
        let i32t = m.int(32);
        let fty = m.func_ty(i32t, vec![i32t, i32t]);
        let store_out = m.function("dx.op.storeOutput.i32", fty, Some(Attr::NoUnwind), false);
        let first = m.call(b, reads, vec![x, y]);
        if has_store {
            m.call(other, writes, vec![x, y]);
        }
        let second = m.call(join, reads, vec![x, y]);
        m.call(join, store_out, vec![first, second]);
        m.optimise(FIXED);
        let out_args = m.blocks[join]
            .body
            .iter()
            .find_map(|&i| match &m.insts[i as usize].op {
                Op::Call(g, args) if m.funcs[*g as usize].name == "dx.op.storeOutput.i32" => {
                    Some(args.clone())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(out_args, vec![first, if has_store { second } else { first }]);
    }
}

#[test]
fn divergent_guarded_interval_scan_is_not_rewritten() {
    let Kit {
        mut m,
        b: entry,
        writes,
        ..
    } = kit();
    let i32t = m.int(32);
    let i8t = m.int(8);
    let f32t = m.float();
    let k0 = m.i32(0);
    let k1 = m.i32(1);
    let k4 = m.i32(4);
    let k5 = m.i32(5);
    let k64 = m.i32(64);
    let k176 = m.i32(176);
    let kneg1 = m.i32((-1i32) as u32);
    let bfalse = m.bool(false);
    let undef32 = m.undef(i32t);
    let k3_i8 = m.k(i8t, 8, 3);
    let res_ty = m.named_struct(
        "dx.types.ResRet.f32",
        vec![f32t, f32t, f32t, f32t, i32t],
    );
    let handle = m.emit_dx_op(
        entry,
        "createHandleFromHeap",
        Attr::ReadOnly,
        i32t,
        218,
        &[k0, k0, bfalse, bfalse],
    );
    let gid = m.emit_dx_op(entry, "groupId.i32", Attr::ReadNone, i32t, 94, &[k0]);
    let lid = m.emit_dx_op(entry, "threadIdInGroup.i32", Attr::ReadNone, i32t, 95, &[k0]);
    let gbase = m.bin(entry, Bin::Shl, gid, k5);
    let tid = m.bin(entry, Bin::Add, gbase, lid);
    let cbuf_ty = m.named_struct("dx.types.CBufRet.i32", vec![i32t; 4]);
    let cbuf = m.emit_dx_op(
        entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        cbuf_ty,
        59,
        &[handle, k0],
    );
    let count = m.extract(entry, cbuf, 0);
    let div_guard = m.cmp(entry, pred::NE, lid, k0);
    let pre = m.new_block();
    let hdr = m.new_block();
    let latch = m.new_block();
    let found = m.new_block();
    let miss = m.new_block();
    let join = m.new_block();
    let outer_exit = m.new_block();

    m.terminate(entry, Term::CondBr(div_guard, pre, outer_exit));
    m.terminate(pre, Term::Br(hdr));

    let i_phi = m.phi(hdr, i32t);
    let idx = m.bin(hdr, Bin::Add, i_phi, k4);
    let off_mul = m.bin(hdr, Bin::Mul, idx, k176);
    let byte_off = m.bin(hdr, Bin::Add, off_mul, k64);
    let raw = m.emit_dx_op(
        hdr,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        res_ty,
        139,
        &[handle, byte_off, undef32, k3_i8, k4],
    );
    let fs = m.extract(hdr, raw, 0);
    let start = m.cast(hdr, Cast::Bitcast, fs, i32t);
    let fl = m.extract(hdr, raw, 1);
    let len = m.cast(hdr, Cast::Bitcast, fl, i32t);
    let end = m.bin(hdr, Bin::Add, start, len);
    let c1 = m.cmp(hdr, pred::IULE, start, tid);
    let c2 = m.cmp(hdr, pred::IUGT, end, tid);
    let hit = m.bin(hdr, Bin::And, c1, c2);
    m.terminate(hdr, Term::CondBr(hit, found, latch));

    let next_i = m.bin(latch, Bin::Add, i_phi, k1);
    let dc = m.cmp(latch, pred::IUGE, next_i, count);
    m.terminate(latch, Term::CondBr(dc, miss, hdr));

    m.terminate(found, Term::Br(join));
    m.terminate(miss, Term::Br(join));
    let res = m.phi(join, i32t);
    m.set_phi(i_phi, vec![(k0, pre), (next_i, latch)]);
    m.set_phi(res, vec![(idx, found), (kneg1, miss)]);
    m.call(join, writes, vec![res, k0]);
    m.terminate(join, Term::Br(outer_exit));
    m.terminate(outer_exit, Term::Ret);

    m.optimise(ALL);
    assert!(
        !m.funcs.iter().any(|f| f.name == "dx.op.waveActiveBallot"),
        "divergent-guarded interval scan must not be rewritten to waveActiveBallot"
    );
}

fn build_random_module(seed: u64) -> Module {
    let mut rng = seed ^ 0x517c_c1b7_2722_0a95;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    let mut m = Module::default();
    let void = m.void();
    let i1t = m.int(1);
    let i8t = m.int(8);
    let i32t = m.int(32);
    let f32t = m.float();
    let bind_ty = m.named_struct("dx.types.ResBind", vec![i32t, i32t, i32t, i8t]);
    let props_ty = m.named_struct("dx.types.ResourceProperties", vec![i32t, i32t]);
    let ptr_i8 = m.ptr(i8t);
    let handle_ty = m.named_struct("dx.types.Handle", vec![ptr_i8]);
    let res_ret = m.named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);

    let main_ty = m.func_ty(void, vec![]);
    m.ptr(main_ty);
    let _main = m.function("main", main_ty, None, true);

    let f_bind_ty = m.func_ty(handle_ty, vec![i32t, bind_ty, i32t, i1t]);
    m.ptr(f_bind_ty);
    let f_bind = m.function("dx.op.createHandleFromBinding", f_bind_ty, Some(Attr::ReadNone), false);

    let f_ann_ty = m.func_ty(handle_ty, vec![i32t, handle_ty, props_ty]);
    m.ptr(f_ann_ty);
    let f_ann = m.function("dx.op.annotateHandle", f_ann_ty, Some(Attr::ReadNone), false);

    let f_load_ty = m.func_ty(res_ret, vec![i32t, handle_ty, i32t, i32t, i8t, i32t]);
    m.ptr(f_load_ty);
    let f_load = m.function("dx.op.rawBufferLoad.i32", f_load_ty, Some(Attr::ReadOnly), false);

    let f_store_ty = m.func_ty(void, vec![i32t, handle_ty, i32t, i32t, i32t, i32t, i32t, i32t, i8t, i32t]);
    m.ptr(f_store_ty);
    let f_store = m.function("dx.op.rawBufferStore.i32", f_store_ty, Some(Attr::NoUnwind), false);

    let f_bin_ty = m.func_ty(i32t, vec![i32t, i32t, i32t]);
    m.ptr(f_bin_ty);
    let f_bin = m.function("dx.op.binary.i32", f_bin_ty, Some(Attr::ReadNone), false);

    let f_wave_ty = m.func_ty(i32t, vec![i32t, i32t]);
    m.ptr(f_wave_ty);
    let f_wave = m.function("dx.op.waveReadLaneFirst.i32", f_wave_ty, Some(Attr::ReadOnly), false);

    // Unused function + unused constant table to exercise DEAD cleanup.
    let f_dead_ty = m.func_ty(i32t, vec![i32t]);
    m.ptr(f_dead_ty);
    let _f_dead = m.function("dx.op.unusedHelper", f_dead_ty, Some(Attr::ReadNone), false);
    let arr_ty = m.array(4, i32t);
    let c0 = m.i32(0);
    let c1 = m.i32(1);
    let c2 = m.i32(2);
    let c3 = m.i32(3);
    let tbl_init = m.aggregate(arr_ty, &[c0, c1, c2, c3]);
    let live_tbl = m.constant_global("live_tbl", tbl_init);
    let _dead_tbl = m.constant_global("dead_tbl", tbl_init);
    let lds = m.global("lds", arr_ty, 3);

    let b_entry = m.new_block();
    let b_then = m.new_block();
    let b_else = m.new_block();
    let b_join = m.new_block();
    let b_loop = m.new_block();
    let b_exit = m.new_block();

    let slot = m.i32(u32::from(SLOT_TABLES));
    let space = m.i32(ROOT_CBV_SPACE);
    let srv_cls = m.i8(0);
    let uav_cls = m.i8(1);
    let bind_srv = m.aggregate(bind_ty, &[slot, slot, space, srv_cls]);
    let bind_uav = m.aggregate(bind_ty, &[c1, c1, space, uav_cls]);
    let c11 = m.i32(11);
    let c16 = m.i32(16);
    let op_bind = m.i32(217);
    let op_ann = m.i32(216);
    let op_load = m.i32(139);
    let op_store = m.i32(140);
    let op_bin = m.i32(40);
    let op_wave = m.i32(118);
    let b_false = m.bool(false);
    let props = m.aggregate(props_ty, &[c11, c0]);
    let h_raw = m.call(b_entry, f_bind, vec![op_bind, bind_srv, slot, b_false]);
    let h_srv = m.call(b_entry, f_ann, vec![op_ann, h_raw, props]);
    let h_uav_raw = m.call(b_entry, f_bind, vec![op_bind, bind_uav, c1, b_false]);
    let h_uav = m.call(b_entry, f_ann, vec![op_ann, h_uav_raw, props]);

    let undef = m.undef(i32t);
    let mask15 = m.i8(15);
    let four = m.i32(4);
    let mut pool: Vec<V> = vec![c0, c1, c2, c3];

    // Entry: fixed loads, ALU, branch facts (And / Cmp).
    for k in 0..8 {
        let off = m.i32(((next() % 4) as u32) * 4);
        let r = m.call(b_entry, f_load, vec![op_load, h_srv, off, undef, mask15, four]);
        let v = m.extract(b_entry, r, (k % 4) as u32);
        pool.push(v);
    }
    let cmp_a = m.cmp(b_entry, pred::IULT, pool[4], pool[5]);
    let cmp_b = m.cmp(b_entry, pred::NE, pool[6], c0);
    let cond = m.bin(b_entry, Bin::And, cmp_a, cmp_b);
    m.terminate(b_entry, Term::CondBr(cond, b_then, b_else));

    // Both branches emit redundant ALU, opposite compares, selects, casts, GEPs, loads, waves.
    let mut branch_out = [c0; 2];
    for (bi, &blk) in [b_then, b_else].iter().enumerate() {
        let mut local = pool.clone();
        for _ in 0..24 {
            let a = local[next() as usize % local.len()];
            let b = local[next() as usize % local.len()];
            let v = match next() % 8 {
                0 => m.bin(blk, Bin::Add, a, b),
                1 => m.bin(blk, Bin::Xor, a, b),
                2 => m.bin(blk, Bin::And, a, b),
                3 => {
                    let f = m.cast(blk, Cast::Bitcast, a, f32t);
                    m.cast(blk, Cast::Bitcast, f, i32t)
                }
                4 => {
                    let c = m.cmp(blk, pred::IUGE, pool[4], pool[5]);
                    m.select(blk, c, a, b)
                }
                5 => {
                    let off = m.i32(((next() % 4) as u32) * 4);
                    let r = m.call(blk, f_load, vec![op_load, h_srv, off, undef, mask15, four]);
                    m.extract(blk, r, 0)
                }
                6 => m.call(blk, f_bin, vec![op_bin, a, b]),
                _ => {
                    let p = m.element(blk, live_tbl, c1);
                    m.load(blk, p)
                }
            };
            local.push(v);
        }
        let last_v = *local.last().unwrap();
        let w1 = m.call(blk, f_wave, vec![op_wave, last_v]);
        let w2 = m.call(blk, f_wave, vec![op_wave, last_v]);
        let sum = m.bin(blk, Bin::Add, w1, w2);
        if bi == 0 && seed.is_multiple_of(2) {
            let p = m.element(blk, lds, c0);
            m.store(blk, p, sum);
        }
        branch_out[bi] = sum;
        m.terminate(blk, Term::Br(b_join));
    }

    // Duplicate phis in join block -> REUSE deduplicates them.
    let p1 = m.phi(b_join, i32t);
    let p2 = m.phi(b_join, i32t);
    m.set_phi(p1, vec![(branch_out[0], b_then), (branch_out[1], b_else)]);
    m.set_phi(p2, vec![(branch_out[1], b_else), (branch_out[0], b_then)]);
    let joined = m.bin(b_join, Bin::Add, p1, p2);
    // Constant branch on some seeds to exercise prune().
    if seed.is_multiple_of(3) {
        let always = m.bool(true);
        m.terminate(b_join, Term::CondBr(always, b_loop, b_exit));
    } else {
        m.terminate(b_join, Term::Br(b_loop));
    }

    // Loop with induction phi + invariant table read.
    let l_phi = m.phi(b_loop, i32t);
    let inv_r = m.call(b_loop, f_load, vec![op_load, h_srv, c0, undef, mask15, four]);
    let inv_v = m.extract(b_loop, inv_r, 0);
    let l_next = m.bin(b_loop, Bin::Add, l_phi, inv_v);
    let l_cmp = m.cmp(b_loop, pred::IULT, l_next, c16);
    m.set_phi(l_phi, vec![(joined, b_join), (l_next, b_loop)]);
    m.terminate(b_loop, Term::CondBr(l_cmp, b_loop, b_exit));

    let exit_phi = m.phi(b_exit, i32t);
    if seed.is_multiple_of(3) {
        m.set_phi(exit_phi, vec![(joined, b_join), (l_next, b_loop)]);
    } else {
        m.set_phi(exit_phi, vec![(l_next, b_loop)]);
    }
    m.call(
        b_exit,
        f_store,
        vec![op_store, h_uav, c0, undef, exit_phi, exit_phi, exit_phi, exit_phi, mask15, four],
    );
    m.terminate(b_exit, Term::Ret);
    m
}

#[test]
fn optimise_usage_and_write_are_deterministic_across_random_modules() {
    for seed in 0..50u64 {
        let mut m1 = build_random_module(seed);
        let mut m2 = build_random_module(seed);
        m1.optimise(ALL);
        m2.optimise(ALL);
        assert_eq!(m1.usage(), m2.usage());
        m1.single_latches();
        m2.single_latches();
        let b1 = m1.write();
        let b2 = m2.write();
        assert_eq!(b1, b2, "non-deterministic output on seed {seed}");
        assert!(b1.starts_with(b"BC\xC0\xDE"));
        // Unused helper function & unused constant table must be dropped.
        assert!(!m1.funcs.iter().any(|f| f.name == "dx.op.unusedHelper"));
        assert!(!m1.globals.iter().any(|g| g.name == "dead_tbl"));
    }
}

#[test]
#[ignore = "release microbenchmark"]
fn benchmark_bitcode_opt_and_write() {
    use std::hint::black_box;
    use std::time::Instant;

    // 1) Print combined digest of 50 seeded modules (for cross-branch bit-exact checks).
    let mut digest = blake3::Hasher::new();
    for seed in 0..50u64 {
        let mut m = build_random_module(seed);
        m.optimise(ALL);
        let u = m.usage();
        m.single_latches();
        let bytes = m.write();
        digest.update(&[
            u8::from(u.wave_ops),
            u8::from(u.int64),
            u8::from(u.typed_uav_loads),
            u8::from(u.heap_views),
            u8::from(u.heap_samplers),
            u8::from(u.atomic64),
        ]);
        digest.update(&(bytes.len() as u64).to_le_bytes());
        digest.update(&bytes);
    }
    println!("50-module blake3={}", digest.finalize().to_hex());

    // 2) Benchmark building + optimising + writing 2,000 complex modules.
    let t0 = Instant::now();
    let mut total_bytes = 0usize;
    for seed in 0..2_000u64 {
        let mut m = build_random_module(seed);
        m.optimise(ALL);
        let _ = black_box(m.usage());
        m.single_latches();
        total_bytes += black_box(m.write()).len();
    }
    let elapsed_mod = t0.elapsed();

    // 3) Benchmark large single-shader lowering + opt + write (200 shaders Г— 400 loop steps).
    let mut big_digest = blake3::Hasher::new();
    let t1 = Instant::now();
    let mut big_bytes = 0usize;
    for k in 0..200u32 {
        let mut s = crate::emit::shader::Shader::new(false);
        s.threads = Some([64, 1, 1]);
        let b = s.entry;
        let h_srv = s.root_srv_handle(0);
        let h_uav = s.root_uav_handle(1);
        let undef = s.m.undef(s.t.i32);
        let mask = s.m.i8(15);
        let four = s.m.i32(4);
        let mut acc = s.m.i32(k);
        for step in 0..400u32 {
            let off = s.m.i32((step % 32) * 4);
            let r = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, s.t.res_ret, 139, &[h_srv, off, undef, mask, four]);
            let v0 = s.m.extract(b, r, 0);
            let v1 = s.m.extract(b, r, 1);
            let m0 = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[v0, v1]);
            let m1 = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[v0, v1]);
            let sum = s.m.bin(b, Bin::Add, m0, m1);
            acc = s.m.bin(b, Bin::Xor, acc, sum);
        }
        let out_off = s.m.i32(0);
        s.op(b, "rawBufferStore.i32", Attr::NoUnwind, s.t.void, 140, &[h_uav, out_off, undef, acc, acc, acc, acc, mask, four]);
        s.m.terminate(b, Term::Ret);
        let dxil = black_box(s.finish());
        if k < 4 {
            big_digest.update(&dxil);
        }
        big_bytes += dxil.len();
    }
    let elapsed_big = t1.elapsed();
    println!("large-shader blake3={}", big_digest.finalize().to_hex());

    println!(
        "2000 complex modules (build+opt+usage+write): {:.2}ms ({total_bytes} bytes)",
        elapsed_mod.as_secs_f64() * 1e3
    );
    println!(
        "200 large shaders (Shader::op+opt+write+md5): {:.2}ms ({big_bytes} bytes)",
        elapsed_big.as_secs_f64() * 1e3
    );
}

#[test]
fn folds_binary_i32_identities_pow2_mul_and_ubfe_of_shl() {
    let mut s = crate::emit::shader::Shader::new(false);
    s.threads = Some([64, 1, 1]);
    let b = s.entry;
    let h_srv = s.root_srv_handle(0);
    let h_uav = s.root_uav_handle(1);
    let undef = s.m.undef(s.t.i32);
    let m1 = s.m.i8(1);
    let m15 = s.m.i8(15);
    let k0 = s.m.i32(0);
    let k4 = s.m.i32(4);
    let k24 = s.m.i32(24);
    let k128 = s.m.i32(128);
    let kmask = s.m.i32(0xFFFC);
    let kmax = s.m.i32(u32::MAX);
    let kimin = s.m.i32(0x8000_0000);
    let kimax = s.m.i32(0x7FFF_FFFF);

    let res_i32 = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    // Load a dynamic base x bounded below MAX_BYTE so Shader::op's MAX_BYTE clamp folds too.
    let r_in = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, res_i32, 139, &[h_srv, k0, undef, m1, k4]);
    let raw_x = s.m.extract(b, r_in, 0);
    let x = s.m.bin(b, Bin::And, raw_x, kmask);
    let umax0 = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 39, &[k0, x]);
    let umin_max = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[umax0, kmax]);
    let imax_min = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 37, &[umin_max, kimin]);
    let imin_max = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 38, &[imax_min, kimax]);
    // Two adjacent loads at imin_max (= x) and x + 4 should coalesce via WIDE!
    let l0 = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, res_i32, 139, &[h_srv, imin_max, undef, m1, k4]);
    let x4 = s.m.bin(b, Bin::Add, x, k4);
    let l1 = s.op(b, "rawBufferLoad.i32", Attr::ReadOnly, res_i32, 139, &[h_srv, x4, undef, m1, k4]);
    let v0 = s.m.extract(b, l0, 0);
    let v1 = s.m.extract(b, l1, 0);

    // mul(v0, 128) -> shl(v0, 7)
    let prod = s.m.bin(b, Bin::Mul, v0, k128);

    // Ubfe(4, 24, v1 << 24) -> v1 & 15
    let sh = s.m.bin(b, Bin::Shl, v1, k24);
    let ubfe = s.op(b, "tertiary.i32", Attr::ReadNone, s.t.i32, 52, &[k4, k24, sh]);

    s.op(b, "rawBufferStore.i32", Attr::NoUnwind, s.t.void, 140, &[h_uav, k0, undef, prod, ubfe, v0, v1, m15, k4]);
    s.m.terminate(b, Term::Ret);

    s.m.optimise(ALL);

    let body = &s.m.blocks[b].body;
    let has_binary_i32 = body.iter().any(|&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.binary.i32"));
    let has_mul = body.iter().any(|&id| matches!(s.m.insts[id as usize].op, Op::Bin(Bin::Mul, _, _)));
    let has_ubfe = body.iter().any(|&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.tertiary.i32"));
    let raw_loads = body.iter().filter(|&&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.rawBufferLoad.i32")).count();

    assert!(!has_binary_i32, "all binary.i32 identity clamps should fold away");
    assert!(!has_mul, "power-of-two mul should strength-reduce to shl");
    assert!(!has_ubfe, "Ubfe(4, 24, x << 24) should fold to x & 15");
    assert_eq!(raw_loads, 2, "initial load + coalesced 2-dword load at x");
}

#[test]
fn selective_fast_fp_preserves_sv_position_and_contracts_shading() {
    let mut s = crate::emit::shader::Shader::new(false);
    let b = s.entry;
    let f32t = s.t.f32;
    let i32t = s.t.i32;
    let i8t = s.m.int(8);
    let ptr = s.m.global("in", f32t, 3);
    let [a, x, c] = std::array::from_fn(|_| s.m.load(b, ptr));

    // SV_Position (sigId 0) computation: must stay strictly unfused and strict IEEE!
    let pos_mul = s.m.bin(b, Bin::Mul, a, x);
    let pos_add = s.m.bin(b, Bin::Add, pos_mul, c);

    // TEXCOORD0 (sigId 1) shading computation: safe to contract to FMad and mark `fast`!
    let tex_mul = s.m.bin(b, Bin::Mul, x, c);
    let tex_add = s.m.bin(b, Bin::Add, tex_mul, a);

    let k0 = s.m.i32(0);
    let k1 = s.m.i32(1);
    let c0 = s.m.int_const(i8t, 0);
    let void = s.t.void;
    s.op(b, "storeOutput.f32", Attr::NoUnwind, void, 5, &[k0, k0, c0, pos_add]);
    s.op(b, "storeOutput.f32", Attr::NoUnwind, void, 5, &[k1, k0, c0, tex_add]);
    s.m.terminate(b, Term::Ret);

    s.m.set_fast_fp(true);
    s.m.set_strict_outputs(vec![0]);
    s.m.set_allow_fmad_contract(true);
    s.m.optimise(FOLD | DEAD);

    // SV_Position backward slice must remain strict and unfused.
    let strict = s.m.strict_fp_insts();
    let V::Inst(pm) = pos_mul else { unreachable!() };
    let V::Inst(pa) = pos_add else { unreachable!() };
    let V::Inst(ta) = tex_add else { unreachable!() };
    assert!(strict[pm as usize], "SV_Position fmul must be strict");
    assert!(strict[pa as usize], "SV_Position fadd must be strict");
    assert!(matches!(s.m.insts[pa as usize].op, Op::Bin(Bin::Add, ..)));

    // Non-position TEXCOORD0 must contract to FMad and not be marked strict.
    assert!(!strict[ta as usize], "TEXCOORD0 must not be strict");
    assert!(matches!(
        &s.m.insts[ta as usize].op,
        Op::Call(f, args) if s.m.funcs[*f as usize].name == "dx.op.tertiary.f32"
            && s.m.int_value(args[0]) == Some(46)
    ));
    let _ = i32t;
}

#[test]
fn post_shift_fixed_table_offset_hoists_duplicate_t252_loads() {
    let mut s = crate::emit::shader::Shader::new(false);
    let entry = s.entry;
    let left = s.m.new_block();
    let right = s.m.new_block();
    let join = s.m.new_block();

    let i32t = s.t.i32;
    let ud_h = s.user_data_handle();
    let k0 = s.m.i32(0);
    let k2 = s.m.i32(2);
    let k4 = s.m.i32(4);
    let k5 = s.m.i32(5);
    let k20 = s.m.i32(20);
    let m1 = s.m.i8(1);
    let undef = s.m.undef(i32t);
    let cbuf = s.op(entry, "cbufferLoadLegacy.i32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[ud_h, k0]);
    let tbl_base = s.m.extract(entry, cbuf, 0);
    let cond = s.m.cmp(entry, pred::NE, tbl_base, k0);
    let t252 = s.root_srv_handle(SLOT_TABLES);
    s.m.terminate(entry, Term::CondBr(cond, left, right));

    let emit_t252_load = |s: &mut crate::emit::shader::Shader, blk: usize| -> V {
        let shr = s.m.bin(blk, Bin::LShr, tbl_base, k5);
        let shl = s.m.bin(blk, Bin::Shl, shr, k2);
        let off = s.m.bin(blk, Bin::Add, shl, k20);
        let ld = s.op(blk, "rawBufferLoad.i32", Attr::ReadOnly, s.t.res_ret, 139, &[t252, off, undef, m1, k4]);
        s.m.extract(blk, ld, 0)
    };
    let v_left = emit_t252_load(&mut s, left);
    s.m.terminate(left, Term::Br(join));
    let v_right = emit_t252_load(&mut s, right);
    s.m.terminate(right, Term::Br(join));

    let phi = s.m.phi(join, i32t);
    s.m.set_phi(phi, vec![(v_left, left), (v_right, right)]);
    let ptr = s.m.global("out", i32t, 3);
    s.m.store(join, ptr, phi);
    s.m.terminate(join, Term::Ret);

    s.m.optimise(ALL);

    let total_t252: usize = s
        .m
        .blocks
        .iter()
        .flat_map(|blk| blk.body.iter())
        .filter(|&&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.rawBufferLoad.i32"))
        .count();
    assert_eq!(total_t252, 1, "duplicate post-shift t252 loads must hoist and deduplicate to 1");
}

#[test]
fn select_trees_collapse_and_factor_common_guards() {
    let mut m = Module::default();
    let b = m.new_block();
    let i1t = m.int(1);
    let ptr = m.global("in", i1t, 3);
    let [c1, c2, c3, d, x, y] = std::array::from_fn(|_| m.load(b, ptr));
    let fls = m.bool(false);

    // Two branches with duplicated 2-step `select(c2, select(c1, false, v), v)` guards
    let a1 = m.select(b, c1, fls, x);
    let a2 = m.select(b, c2, a1, x);
    let a3 = m.select(b, c3, a2, x);
    let b1 = m.select(b, c1, fls, y);
    let b2 = m.select(b, c2, b1, y);
    let b3 = m.select(b, c3, b2, y);
    let out = m.select(b, d, a3, b3);
    m.store(b, ptr, out);
    m.terminate(b, Term::Ret);

    m.optimise(DEAD | FOLD | REUSE);

    let select_count = m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(m.insts[id as usize].op, Op::Select(..)))
        .count();
    // Original had 7 selects; collapsing + factoring leaves only 2 selects:
    // `select(c3 & c2 & c1, false, select(d, x, y))`!
    assert_eq!(select_count, 2, "7 nested duplicated selects should collapse to 2");
}

#[test]
fn raw_load_mask_narrows_trailing_lanes_and_keeps_leading_ones() {
    let mut s = crate::emit::shader::Shader::new(false);
    let b = s.entry;
    let h = s.root_srv_handle(3);
    let undef = s.m.undef(s.t.i32);
    let k4 = s.m.i32(4);
    let k32 = s.m.i32(32);
    let k64 = s.m.i32(64);
    let m15 = s.m.i8(15);

    // Load 1: mask=15 at 32, only lane 0 extracted -> narrows to mask=1 at 32.
    let l0 = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, k32, undef, m15, k4]);
    let e0 = s.m.extract(b, l0, 0);

    // Load 2: mask=15 at 64, only lane 2 extracted -> mask=7, still at 64 and still lane 2:
    // the load is not moved forward to 72.
    let l1 = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, k64, undef, m15, k4]);
    let e1 = s.m.extract(b, l1, 2);

    let ptr = s.m.global("out", s.t.f32, 3);
    s.m.store(b, ptr, e0);
    s.m.store(b, ptr, e1);
    s.m.terminate(b, Term::Ret);

    s.m.optimise(DEAD | FOLD | LOADS);

    let args0 = s.m.call_args(l0, "dx.op.rawBufferLoad.f32").unwrap();
    assert_eq!(s.m.int_k(args0[4]), Some((8, 1)));
    let args1 = s.m.call_args(l1, "dx.op.rawBufferLoad.f32").unwrap();
    assert_eq!(s.m.int_k(args1[2]), Some((32, 64)));
    assert_eq!(s.m.int_k(args1[4]), Some((8, 7)));
    assert!(matches!(s.m.op_of(e1), Some(Op::Extract(src, 2)) if *src == l1));
}

#[test]
fn folds_and_of_ubfe_and_med3_constant_clamp() {
    let mut s = crate::emit::shader::Shader::new(false);
    let b = s.entry;
    let ptr_i = s.m.global("in_i", s.t.i32, 3);
    let ptr_f = s.m.global("in_f", s.t.f32, 3);
    let iv = s.m.load(b, ptr_i);
    let fv = s.m.load(b, ptr_f);

    // and(Ubfe(16, 8, iv), 255) -> Ubfe(8, 8, iv)
    let k16 = s.m.i32(16);
    let k8 = s.m.i32(8);
    let k255 = s.m.i32(255);
    let ubfe = s.op(b, "tertiary.i32", Attr::ReadNone, s.t.i32, 52, &[k16, k8, iv]);
    let masked = s.m.bin(b, Bin::And, ubfe, k255);

    // med3(fv, 0.0, 1.0) = FMax(FMin(fv, 0.0), FMin(FMax(fv, 0.0), 1.0)) -> Saturate(fv)
    let f0 = s.m.f32(0.0f32.to_bits());
    let f1 = s.m.f32(1.0f32.to_bits());
    let mn0 = s.op(b, "binary.f32", Attr::ReadNone, s.t.f32, 36, &[fv, f0]);
    let mx0 = s.op(b, "binary.f32", Attr::ReadNone, s.t.f32, 35, &[fv, f0]);
    let mn1 = s.op(b, "binary.f32", Attr::ReadNone, s.t.f32, 36, &[mx0, f1]);
    let med = s.op(b, "binary.f32", Attr::ReadNone, s.t.f32, 35, &[mn0, mn1]);

    s.m.store(b, ptr_i, masked);
    s.m.store(b, ptr_f, med);
    s.m.terminate(b, Term::Ret);

    s.m.set_fast_fp(true);
    s.m.optimise(DEAD | FOLD | REUSE);

    assert!(matches!(
        s.m.call_args(masked, "dx.op.tertiary.i32"),
        Some([op, w, off, val]) if s.m.int_value(*op) == Some(52)
            && s.m.int_value(*w) == Some(8)
            && s.m.int_value(*off) == Some(8)
            && *val == iv
    ));
    let has_binary_f32 = s.m.blocks[b]
        .body
        .iter()
        .any(|&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.binary.f32"));
    let has_sat = s.m.blocks[b]
        .body
        .iter()
        .any(|&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, args) if s.m.funcs[*f as usize].name == "dx.op.unary.f32" && s.m.int_value(args[0]) == Some(7)));
    assert!(!has_binary_f32, "med3(x, 0.0, 1.0) should collapse all FMin/FMax calls");
    assert!(has_sat, "med3(x, 0.0, 1.0) should fold to Saturate(x)");
}

#[test]
fn profile_wide_loads_coalesces_aligned_add_or_offsets() {
    let mut s = crate::emit::shader::Shader::new(false);
    let b = s.entry;
    let h = s.root_srv_handle(3);
    let undef = s.m.undef(s.t.i32);
    let k4 = s.m.i32(4);
    let k8 = s.m.i32(8);
    let k12 = s.m.i32(12);
    let k16 = s.m.i32(16);
    let m1 = s.m.i8(1);

    let tid = s.op(b, "threadIdInGroup.i32", Attr::ReadNone, s.t.i32, 95, &[k4]);
    // (tid << 4) is 16-byte aligned; ((tid << 4) + 16) | 4 / 8 / 12 reassociates
    // cleanly under WideLoads into contiguous offsets 16, 20, 24, 28 -> single mask=15.
    let aligned = s.m.bin(b, Bin::Shl, tid, k4);
    let base = s.m.bin(b, Bin::Add, aligned, k16);
    let a0 = base;
    let a1 = s.m.bin(b, Bin::Or, base, k4);
    let a2 = s.m.bin(b, Bin::Or, base, k8);
    let a3 = s.m.bin(b, Bin::Or, base, k12);

    let l0 = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, a0, undef, m1, k4]);
    let l1 = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, a1, undef, m1, k4]);
    let l2 = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, a2, undef, m1, k4]);
    let l3 = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, a3, undef, m1, k4]);
    let e0 = s.m.extract(b, l0, 0);
    let e1 = s.m.extract(b, l1, 0);
    let e2 = s.m.extract(b, l2, 0);
    let e3 = s.m.extract(b, l3, 0);
    let s01 = s.m.bin(b, Bin::Add, e0, e1);
    let s23 = s.m.bin(b, Bin::Add, e2, e3);
    let sum = s.m.bin(b, Bin::Add, s01, s23);
    let ptr = s.m.global("out", s.t.f32, 3);
    s.m.store(b, ptr, sum);
    s.m.terminate(b, Term::Ret);

    s.m.optimise_with_profile(DEAD | FOLD | LOADS | WIDE, crate::emit::by_hash::OptProfile::WideLoads);

    let loads: Vec<V> = s.m.blocks[b]
        .body
        .iter()
        .copied()
        .filter(|&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.rawBufferLoad.f32"))
        .map(V::Inst)
        .collect();
    assert_eq!(loads.len(), 1, "expected 4 aligned add/or loads to coalesce into 1");
    let args = s.m.call_args(loads[0], "dx.op.rawBufferLoad.f32").unwrap();
    assert_eq!(s.m.int_k(args[4]), Some((8, 15)));
}

#[test]
fn abi_wide_fuses_same_cbuffer_row_loads() {
    let mut s = crate::emit::shader::Shader::new(false);
    let b = s.entry;
    let h = s.root_cbv_handle(0);
    let k0 = s.m.i32(0);
    let k4 = s.m.i32(4);
    let k16 = s.m.i32(16);
    let k20 = s.m.i32(20);
    let tid = s.op(b, "threadIdInGroup.i32", Attr::ReadNone, s.t.i32, 95, &[k0]);
    // Two byte offsets in the same 16-byte row: (tid << 4) + 16 and (tid << 4) + 20.
    // Shifting each right by 4 produces two distinct row SSA values that
    // `fuse_cbuffer_rows` proves map to the same constant-buffer row.
    let base = s.m.bin(b, Bin::Shl, tid, k4);
    let at0 = s.m.bin(b, Bin::Add, base, k16);
    let at1 = s.m.bin(b, Bin::Add, base, k20);
    let row0 = s.m.bin(b, Bin::LShr, at0, k4);
    let row1 = s.m.bin(b, Bin::LShr, at1, k4);
    let c0 = s.op(b, "cbufferLoadLegacy.f32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[h, row0]);
    let c1 = s.op(b, "cbufferLoadLegacy.f32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[h, row1]);
    let x = s.m.extract(b, c0, 0);
    let y = s.m.extract(b, c1, 1);
    let sum = s.m.bin(b, Bin::Add, x, y);
    let ptr = s.m.global("out", s.t.f32, 3);
    s.m.store(b, ptr, sum);
    s.m.terminate(b, Term::Ret);

    s.m.set_abi_wide(true);
    s.m.optimise_with_profile(DEAD | FOLD | WIDE, crate::emit::by_hash::OptProfile::Balanced);

    let cb_loads = s.m.blocks[b]
        .body
        .iter()
        .filter(|&&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.cbufferLoadLegacy.f32"))
        .count();
    assert_eq!(cb_loads, 1);
}

#[test]
fn gfx_reg_sinks_pixel_stage_input_into_branch() {
    let mut s = crate::emit::shader::Shader::new(true);
    let b0 = s.entry;
    let b1 = s.m.new_block();
    let b2 = s.m.new_block();

    let k0 = s.m.i32(0);
    let k0_8 = s.m.i8(0);
    let undef = s.m.undef(s.t.i32);
    let cond_ptr = s.m.global("cond", s.t.i32, 3);
    let cond_v = s.m.load(b0, cond_ptr);
    let cond = s.m.cmp(b0, pred::NE, cond_v, k0);
    let inp = s.op(b0, "loadInput.f32", Attr::ReadNone, s.t.f32, 4, &[k0, k0, k0_8, undef]);
    s.m.terminate(b0, Term::CondBr(cond, b1, b2));

    let void = s.t.void;
    s.op(b1, "storeOutput.f32", Attr::NoUnwind, void, 5, &[k0, k0, k0_8, inp]);
    s.m.terminate(b1, Term::Br(b2));
    s.m.terminate(b2, Term::Ret);

    s.m.set_gfx_reg(true);
    s.m.optimise_with_profile(DEAD | FOLD | REUSE, crate::emit::by_hash::OptProfile::Balanced);

    let in_b0 = s.m.blocks[b0]
        .body
        .iter()
        .filter(|&&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.loadInput.f32"))
        .count();
    let in_b1 = s.m.blocks[b1]
        .body
        .iter()
        .filter(|&&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.loadInput.f32"))
        .count();
    assert_eq!(in_b0, 0);
    assert_eq!(in_b1, 1);
}

#[test]
fn wave_uniform_folds_uniform_read_lane_first_only() {
    let mut s = crate::emit::shader::Shader::new(false);
    let b = s.entry;
    let k0 = s.m.i32(0);
    let h = s.root_cbv_handle(0);
    let cb = s.op(b, "cbufferLoadLegacy.f32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[h, k0]);
    let uni_f = s.m.extract(b, cb, 0);
    let uni_val = s.m.cast(b, Cast::Bitcast, uni_f, s.t.i32);
    let lane_val = s.op(b, "threadIdInGroup.i32", Attr::ReadNone, s.t.i32, 95, &[k0]);

    let rlf_uni = s.op(b, "waveReadLaneFirst.i32", Attr::NoUnwind, s.t.i32, 118, &[uni_val]);
    let rlf_div = s.op(b, "waveReadLaneFirst.i32", Attr::NoUnwind, s.t.i32, 118, &[lane_val]);
    let sum = s.m.bin(b, Bin::Add, rlf_uni, rlf_div);
    let ptr = s.m.global("out", s.t.i32, 3);
    s.m.store(b, ptr, sum);
    s.m.terminate(b, Term::Ret);

    s.m.set_wave_uniform(true, true);
    s.m.optimise_with_profile(DEAD | FOLD | REUSE, crate::emit::by_hash::OptProfile::Auto);

    let rlfs: Vec<V> = s.m.blocks[b]
        .body
        .iter()
        .copied()
        .filter(|&id| matches!(&s.m.insts[id as usize].op, Op::Call(f, _) if s.m.funcs[*f as usize].name == "dx.op.waveReadLaneFirst.i32"))
        .map(V::Inst)
        .collect();
    assert_eq!(rlfs.len(), 1, "uniform waveReadLaneFirst should fold, divergent must stay");
    assert_eq!(rlfs[0], rlf_div);
}
