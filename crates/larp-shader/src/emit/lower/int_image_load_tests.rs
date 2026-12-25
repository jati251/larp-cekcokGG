use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

pub(super) const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
}

const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
    [
        0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
        125 << 25,
    ]
}

pub(super) const fn s_load_dwordx8(dst: u8, base: u8) -> [u32; 2] {
    [
        0x3D << 26 | 0x03 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
        125 << 25,
    ]
}

pub(super) const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

pub(super) const fn vop2(op: u8, vdst: u8, vsrc1: u8, src0: u16) -> u32 {
    (op as u32) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
}

pub(super) const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
    [
        0x35 << 26 | (op as u32 & 0x3FF) << 16 | vdst as u32,
        (src2 as u32 & 0x1FF) << 18 | (src1 as u32 & 0x1FF) << 9 | (src0 as u32 & 0x1FF),
    ]
}

const fn s_cmp_eq_u32(src0: u8, src1: u8) -> u32 {
    0xBF00_0000 | 0x06 << 16 | (src1 as u32) << 8 | src0 as u32
}

const fn s_cbranch_scc0(rel_dwords: i16) -> u32 {
    0xBF80_0000 | 0x04 << 16 | (rel_dwords as u16) as u32
}

pub(super) const fn image_load_2d(vdata: u8, vaddr: u8, srsrc: u8, dmask: u8) -> [u32; 2] {
    [
        0x3C << 26 | (dmask as u32 & 0xF) << 8 | 1 << 3,
        ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
    ]
}

const fn image_load_mip_2d(vdata: u8, vaddr: u8, srsrc: u8, dmask: u8) -> [u32; 2] {
    [
        0x3C << 26 | 1 << 18 | (dmask as u32 & 0xF) << 8 | 1 << 3,
        ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
    ]
}

const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
        0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
    ]
}

pub(super) fn image_program(body: &[u32]) -> NativeProgram {
    // s0..s3: root constants -> v1..v4 (v1,v2 = 2D coords, v3 = mip/aux, v4 = aux2)
    // s4: UAV output table -> s[8:11]
    // s6: SRV image table  -> s[16:23]
    let mut words = vec![s_mov_b32(5, 0x80), s_mov_b32(7, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    words.extend_from_slice(&s_load_dwordx8(16, 6));
    for i in 0..4u8 {
        words.push(vop1(0x001, i + 1, i as u16));
    }
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(0, 8, 0));
    words.push(S_ENDPGM);

    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 8,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 6,
                slot: 2,
            },
        ],
        used: vec![
            UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            },
            UsedResource {
                kind: ResourceType::Srv,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 8,
                user_data: 6,
                slot: 2,
            },
        ],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 7 << 1,
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

pub(super) fn emit_program(native: &NativeProgram, p: &ir::Program) -> Vec<u8> {
    emit_with_limits(native, p, super::super::loop_limit(), super::super::loop_report())
}

fn emit_with_limits(native: &NativeProgram, p: &ir::Program, limit: u32, report: bool) -> Vec<u8> {
    let st = structure::structure(p).expect("structure");
    let res = resource::track(p, &native.layout, native.stage, Some(&st))
        .expect("resource::track");
    let stage_io = io::raise(p, native).expect("io::raise");
    let lowered = super::lower_with_limits(&super::Parts {
        native,
        p,
        st: &st,
        io: &stage_io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    }, limit, report)
    .expect("lower");
    lowered.dxil
}

fn emit_image_load_cs_with(load: [u32; 2], body: &[u32]) -> Vec<u8> {
    let native = image_program(&[&load[..], body].concat());
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    emit_program(&native, &p)
}

pub(super) fn emit_image_load_cs(body: &[u32]) -> Vec<u8> {
    emit_image_load_cs_with(image_load_2d(5, 1, 16, 1), body)
}

/// Visit the unabbreviated LLVM 3.7 records produced by emit::bitcode::Module.
pub(super) fn dxil_records(dxil: &[u8], mut visit: impl FnMut(u64, u64, &[u64])) {
    // Bitcode begins at the `BC\xc0\xde` magic inside the DXIL part.
    let start = dxil
        .windows(4)
        .position(|w| w == b"BC\xc0\xde")
        .expect("BC magic in DXIL");
    let bc = &dxil[start + 4..];
    struct Bits<'a> {
        data: &'a [u8],
        pos: usize,
    }
    impl Bits<'_> {
        fn read(&mut self, n: usize) -> u64 {
            let mut v = 0u64;
            for i in 0..n {
                let byte = self.data[self.pos / 8];
                let bit = (byte >> (self.pos % 8)) & 1;
                v |= u64::from(bit) << i;
                self.pos += 1;
            }
            v
        }
        fn vbr(&mut self, width: usize) -> u64 {
            let mask = (1u64 << (width - 1)) - 1;
            let mut v = 0u64;
            let mut shift = 0;
            loop {
                let chunk = self.read(width);
                v |= (chunk & mask) << shift;
                if chunk >> (width - 1) == 0 {
                    return v;
                }
                shift += width - 1;
            }
        }
        fn align32(&mut self) {
            let rem = self.pos % 32;
            if rem != 0 {
                self.pos += 32 - rem;
            }
        }
    }
    let mut b = Bits { data: bc, pos: 0 };
    let mut stack: Vec<(u64, usize)> = Vec::new();
    while b.pos + 2 <= bc.len() * 8 {
        let width = stack.last().map_or(2, |s| s.1);
        let abbrev = b.read(width);
        match abbrev {
            0 => {
                b.align32();
                if stack.pop().is_none() {
                    break;
                }
            }
            1 => {
                let id = b.vbr(8);
                let new_width = b.vbr(4) as usize;
                b.align32();
                let _len_words = b.read(32);
                stack.push((id, new_width));
            }
            3 => {
                let code = b.vbr(6);
                let n = b.vbr(6) as usize;
                let mut ops = Vec::with_capacity(n);
                for _ in 0..n {
                    ops.push(b.vbr(6));
                }
                visit(stack.last().unwrap().0, code, &ops);
            }
            _ => break,
        }
    }
}

pub(in crate::emit) fn dxil_names(dxil: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    dxil_records(dxil, |block, code, ops| {
        let chars = match (block, code) {
            (14, 1) => &ops[1..], // VALUE_SYMTAB entry
            (17, 19) => ops,      // STRUCT_NAME
            _ => return,
        };
        names.push(chars.iter().map(|&c| c as u8 as char).collect());
    });
    names
}

#[test]
fn uniform_first_lane_is_independent_and_survives_optimisation() {
    // A uniform image load, then v_readfirstlane_b32. An unused readlane
    // asks for console lanes, enabling the alike analysis on Wave32.
    let mut body = vec![vop1(0x002, 2, 256 + 5), vop1(0x001, 0, 2)];
    body.extend_from_slice(&vop3(0x360, 3, 256 + 1, 128, 0));
    for loop_exit in [false, true] {
        for uniform_first_lane in [false, true] {
            let facts = crate::emit::TranslatorFacts { loop_exit, uniform_first_lane, ..Default::default() };
            let names = crate::emit::with_facts(facts, || dxil_names(&emit_image_load_cs(&body)));
            assert_eq!(names.iter().any(|n| n.starts_with("dx.op.waveReadLaneFirst")), uniform_first_lane);
        }
    }
}

mod loop_limit_tests {
    use super::*;
    use crate::emit::{TranslatorFacts, with_facts, bitcode::{Bin, pred}};
    use crate::structure::{Bool, LaneExit};
    use std::collections::HashMap;

    #[test]
    fn only_a_dominated_natural_exit_can_fold() {
        use ir::Exit::{Jump as J, End};
        let branch = |taken, not_taken| ir::Exit::Branch { taken, not_taken };
        let plan = |edges: &[ir::Exit], header| {
            let mut p = ir::Program {
                wave64: false, vgprs: 0, inputs: vec![],
                blocks: edges.iter().map(|&exit| ir::Block {
                    offset: 0, preds: vec![], phis: vec![], insts: vec![], exit,
                }).collect(),
            };
            let mut exits = Vec::new();
            for (b, exit) in edges.iter().enumerate() {
                for t in exit.successors() { p.blocks[t].preds.push(b); }
                exits.push(match *exit {
                    J(t) => LaneExit::Jump(t),
                    ir::Exit::Branch { taken, not_taken } => LaneExit::Branch { when: Bool::TRUE, taken, not_taken },
                    End => LaneExit::End,
                    ir::Exit::Indirect => unreachable!(),
                });
            }
            let mut rpo = vec![usize::MAX; edges.len()];
            for (i, b) in ir::reverse_postorder(&p.blocks).into_iter().enumerate() { rpo[b] = i; }
            super::super::plan_latches(&p, &exits, &rpo, |h| h == header)
        };
        // Both arms reach the header, via separate back edges.
        assert!(plan(&[J(1), branch(2, 3), J(1), J(4), J(1)], 1).is_empty());
        // Entry can bypass H and reach the predecessor despite the RPO order.
        assert!(plan(&[branch(1, 2), J(2), branch(3, 4), J(1), End], 1).is_empty());
        // Inner loop exits to an uncounted outer back edge, or a forward block.
        assert!(plan(&[J(1), J(2), branch(3, 1), J(2)], 2).is_empty());
        let nested = plan(&[J(1), J(2), branch(3, 4), J(2), J(1)], 2);
        assert_eq!(nested[&2].latch, 3);
        assert!(plan(&[J(1), J(1)], 1).is_empty());
        assert!(plan(&[J(1), branch(2, 3), branch(3, 4), J(1), End], 1).is_empty());
        assert!(plan(&[J(1), branch(2, 2), J(1)], 1).is_empty());
    }

    // Decode just the integer expressions needed to execute the final
    // guards, using the same bitcode reader as the pixel tests.
    #[derive(Clone, Copy, Debug)]
    enum Expr {
        Const(u64),
        Phi,
        Binary(u64, u64, u64),
        Cmp(u8, u64, u64),
        Select(u64, u64, u64),
    }

    #[derive(Default, Debug)]
    struct Guards {
        expr: HashMap<u64, Expr>,
        branches: Vec<(u64, u64)>,
        stores: Vec<u64>,
        returns: usize,
        incoming: HashMap<u64, Vec<u64>>,
    }

    impl Guards {
        fn eval(&self, id: u64, cond: u64, value: bool, phi: u64) -> u64 {
            if id == cond { return u64::from(value); }
            let eval = |v| self.eval(v, cond, value, phi);
            match self.expr[&id] {
                Expr::Const(n) => n,
                Expr::Phi => phi,
                Expr::Binary(op, a, b) if op == Bin::Add as u64 => eval(a) + eval(b),
                Expr::Binary(op, a, b) if op == Bin::And as u64 => eval(a) & eval(b),
                Expr::Binary(op, a, b) if op == Bin::Or as u64 => eval(a) | eval(b),
                Expr::Cmp(pred::IUGE, a, b) => u64::from(eval(a) >= eval(b)),
                Expr::Cmp(pred::IULT, a, b) => u64::from(eval(a) < eval(b)),
                Expr::Select(c, t, f) => eval(if eval(c) != 0 { t } else { f }),
                other => panic!("unexpected loop operation {other:?}"),
            }
        }
    }

    fn decode(dxil: &[u8]) -> Guards {
        let mut d = Guards::default();
        let (mut id, mut block) = (0, 0);
        let mut store = None;
        dxil_records(dxil, |section, code, ops| {
            let arg = |i: usize| id - ops[i];
            let expr = match (section, code) {
                (8, 7 | 8) | (11, 3 | 6 | 7) => { id += 1; return; }
                (11, 4) => Expr::Const(ops[0] >> 1),
                (14, 1) => {
                    let name: Vec<_> = ops[1..].iter().map(|&c| c as u8).collect();
                    if name == b"dx.op.rawBufferStore.i32" { store = Some(ops[0]); }
                    return;
                }
                (12, 2) => Expr::Binary(ops[2], arg(0), arg(1)),
                (12, 16) => {
                    // Phi value references are signed and may point forward.
                    d.incoming.insert(id, ops[1..].chunks_exact(2).map(|pair| {
                        let n = pair[0] >> 1;
                        if pair[0] & 1 == 0 { id - n } else { id + n }
                    }).collect());
                    Expr::Phi
                }
                (12, 28) => Expr::Cmp(ops[2] as u8, arg(0), arg(1)),
                (12, 29) => Expr::Select(arg(2), arg(0), arg(1)),
                (12, 34) if Some(arg(3)) == store => { d.stores.push(block); return; }
                (12, 10 | 11) => {
                    if code == 10 { d.returns += 1; }
                    if ops.len() == 3 { d.branches.push((arg(2), ops[0])); }
                    block += 1;
                    return;
                }
                (12, 1) => return,
                // All other calls in this fixture return a value.
                (12, _) => { id += 1; return; }
                _ => return,
            };
            d.expr.insert(id, expr);
            id += 1;
        });
        d
    }

    fn fixture(body: bool, invert: bool) -> NativeProgram {
        let mut words = image_load_2d(5, 1, 16, 1).to_vec();
        words.push(vop1(0x001, 6, 256 + 5));
        let header = words.len();
        let add = vop2(0x25, 6, 6, 256 + 3);
        if !body { words.push(add); }
        words.extend_from_slice(&vop3(0x360, 2, 256 + 6, 128, 0));
        words.push(s_cmp_eq_u32(2, 128));
        words.push(s_cbranch_scc0(if body { 2 } else { 1 }) | (u32::from(invert) << 16));
        if body { words.push(add); }
        words.push(0xbf82_0000 | ((header as i16 - words.len() as i16 - 1) as u16 as u32));
        words.push(vop1(0x001, 0, 256 + 6));
        image_program(&words)
    }

    #[test]
    fn folded_guard_runs_exact_body_count_and_reports_only_forced_exits() {
        use Expr::*;
        let mut polarities = [false; 2];
        for body in [false, true] {
            for invert in [false, true] {
                let native = fixture(body, invert);
                let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
                let emit = |limit, report| emit_with_limits(&native, &p, limit, report);
                let original = with_facts(TranslatorFacts::default(), || emit(3, false));
                // Loop shaping funnels ordinary aborts through one return.
                let shaped = std::env::var("LARP_LOOP_SHAPE").is_ok_and(|v| v.trim() == "1");
                assert_eq!(decode(&original).returns, if shaped { 1 } else { 2 });
                for limit in [1, 3] {
                    for join_edges in [false, true] {
                        let facts = TranslatorFacts {
                            loop_exit: true,
                            join_edges,
                            wine: join_edges,
                            ..Default::default()
                        };
                        let mut dxil = with_facts(facts, || emit(limit, true));
                        let d = decode(&dxil);
                        assert_eq!(d.returns, 1);
                        let (&guard, on_true, cond, compare) = d.branches.iter().rev().find_map(|(id, _)| {
                            let Binary(op, cond, cmp) = *d.expr.get(id)? else { return None };
                            (op == Bin::And as u64 || op == Bin::Or as u64).then_some((id, op == Bin::And as u64, cond, cmp))
                        }).unwrap_or_else(|| panic!("{d:?}"));
                        polarities[on_true as usize] = true;
                        let Cmp(test, checked, k) = d.expr[&compare] else { panic!("{d:?}") };
                        assert_eq!(test, if on_true { pred::IULT } else { pred::IUGE });
                        assert!(matches!(d.expr[&k], Const(n) if n == u64::from(limit)));
                        let before = match d.expr[&checked] {
                            Phi => true,
                            Binary(op, a, b) => {
                                assert_eq!(op, Bin::Add as u64);
                                assert!(matches!(d.expr[&a], Phi) && matches!(d.expr[&b], Const(1)));
                                false
                            }
                            _ => panic!("{d:?}"),
                        };
                        assert_eq!(before, body);
                        let &(report, target) = d.branches.iter().find(|(id, _)| *id != guard).unwrap();
                        assert!(d.stores.contains(&target));
                        let over = match d.expr[&report] {
                            Select(want, yes, no) if want == cond => {
                                let (over, never) = if on_true { (yes, no) } else { (no, yes) };
                                assert!(matches!(d.expr[&never], Const(0)));
                                over
                            }
                            // The boolean simplifier folds select(c, x, false) to c & x.
                            Binary(op, want, over) if on_true && op == Bin::And as u64 && want == cond => over,
                            _ => panic!("{d:?}"),
                        };
                        assert!(matches!(d.expr[&over], Cmp(pred::IUGE, a, b) if a == checked && b == k));
                        assert!(!d.expr.values().any(|v| matches!(v, Binary(op, ..) if *op == Bin::Xor as u64)));
                        let counter = match d.expr[&checked] {
                            Binary(_, a, _) => a,
                            _ => checked,
                        };
                        let inputs = &d.incoming[&counter];
                        assert_eq!(inputs.len(), 2);
                        assert!(inputs.iter().any(|v| matches!(d.expr[v], Const(0))));
                        // Loop shaping can insert a dedicated latch carrying a
                        // one-input phi between the increment and the header.
                        let next = inputs.iter().copied().find(|v| !matches!(d.expr[v], Const(0))).unwrap();
                        let next = match d.incoming.get(&next).map(Vec::as_slice) {
                            Some(&[value]) => value,
                            _ => next,
                        };
                        assert!(matches!(d.expr[&next], Binary(op, a, b)
                            if op == Bin::Add as u64 && a == counter && matches!(d.expr[&b], Const(1))));
                        let (mut phi, mut work) = (0, 0);
                        for _ in 0..=limit {
                            if !body { work += 1; }
                            // A natural exit, including at the limit, must never report.
                            assert_eq!(d.eval(report, cond, !on_true, phi), 0);
                            assert_ne!(d.eval(guard, cond, !on_true, phi) != 0, on_true);
                            let stay = (d.eval(guard, cond, on_true, phi) != 0) == on_true;
                            assert_eq!(d.eval(report, cond, on_true, phi), u64::from(!stay));
                            if !stay { break; }
                            if body { work += 1; }
                            phi = d.eval(next, cond, on_true, phi);
                        }
                        assert_eq!(work, limit);
                        #[cfg(windows)]
                        if let Some(path) = crate::emit::validator::Validator::default_path() {
                            crate::emit::validator::Validator::load(Some(&path)).unwrap().validate(&mut dxil).unwrap();
                        }
                    }
                }
            }
        }
        assert_eq!(polarities, [true, true]);
    }
}

// Evaluate the straight-line lane-number fixture up to its first
// storeOutput. The high-half-only case can fold to a float constant.
fn lane_output(dxil: &[u8], lane: u32) -> u32 {
    let mut values = Vec::<u32>::new();
    let mut output = None;
    dxil_records(dxil, |block, code, ops| {
        if output.is_some() { return; }
        let arg = |i: usize| values[values.len() - ops[i] as usize];
        let value = match (block, code) {
            (8, 7 | 8) | (11, 3 | 7) => 0,
            (11, 4) => {
                let magnitude = (ops[0] >> 1) as u32;
                if ops[0] & 1 != 0 { magnitude.wrapping_neg() } else { magnitude }
            }
            (11, 6) => ops[0] as u32,
            (12, 2) => match ops[2] {
                0 => arg(0).wrapping_add(arg(1)),
                1 => arg(0).wrapping_sub(arg(1)),
                7 => arg(0) << arg(1),
                10 => arg(0) & arg(1),
                op => panic!("unexpected lane operation {op}"),
            },
            (12, 3) if ops[2] == 5 => (arg(0) as f32).to_bits(),
            (12, 28) => match ops[2] {
                35 => u32::from(arg(0) >= arg(1)),
                36 => u32::from(arg(0) < arg(1)),
                op => panic!("unexpected lane compare {op}"),
            },
            (12, 29) => if arg(2) != 0 { arg(0) } else { arg(1) },
            (12, 34) => match arg(4) {
                111 => lane,
                31 => arg(5).count_ones(),
                5 => { output = Some(f32::from_bits(arg(8)) as u32); return; }
                op => panic!("unexpected lane intrinsic {op}"),
            },
            _ => return,
        };
        values.push(value);
    });
    output.expect("pixel export")
}

/// A pixel program that writes its lane's own number to its target, as a
/// console wave of 32 or of 64 lanes: the count of all lanes below this one
/// in the wave's low half (`lo`), in its high half (`hi`), or in both, which
/// is how the number of a lane of a 64-lane wave is taken.
fn emit_lane_number_ps(wave64: bool, lo: bool, hi: bool, add: u16) -> Vec<u8> {
    // (v_mbcnt_lo_u32_b32 v4, -1, 0;) (v_mbcnt_hi_u32_b32 v4, -1, 0 or v4;)
    // v_cvt_f32_u32 v4, v4; exp mrt0 v4, v4, v4, v4 done vm
    let mut words = Vec::new();
    if lo {
        words.extend_from_slice(&vop3(0x365, 4, 193, 128 + add, 128));
    }
    if hi {
        words.extend_from_slice(&vop3(0x366, 4, 193, if lo { 256 + 4 } else { 128 + add }, 128));
    }
    words.extend_from_slice(&[vop1(0x006, 4, 256 + 4), 0xF800_180F, 0x0404_0404, S_ENDPGM]);
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64,
        vgprs: 8,
        layout: Vec::new(),
        used: Vec::new(),
        io: StageIo::Ps {
            inputs: Vec::new(),
            input_addr: 0,
            db_shader_control: 0,
            cb_shader_mask: 0xF,
            patches: Vec::new(),
        },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))
        .expect("resource::track");
    let stage_io = io::raise(&p, &native).expect("io::raise");
    let target = super::SigElement {
        name: "SV_Target".into(),
        index: 0,
        kind: 16,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 15,
        half: false,
    };
    let lowered = super::lower(&super::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &stage_io,
        res: &res,
        inputs: Vec::new(),
        outputs: vec![target],
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower");
    lowered.dxil
}

#[test]
fn wave32_pixel_lane_number_stays_in_the_console_wave() {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            super::TEST_HOST_WAVE32.set(self.0);
        }
    }
    let _restore = Restore(super::TEST_HOST_WAVE32.replace(Some(false)));
    for add in [0, 7] {
        for (lo, hi) in [(true, false), (false, true), (true, true)] {
            let emit = |host32, wave64| {
                super::TEST_HOST_WAVE32.set(Some(host32));
                emit_lane_number_ps(wave64, lo, hi, add)
            };
            let wide = emit(false, false);
            let original = emit(false, true);
            assert_eq!(emit(true, false), emit(true, true));
            for lane in [0u32, 31, 32, 63] {
                let base = u32::from(add);
                assert_eq!(lane_output(&wide, lane), base + if lo { lane & 31 } else { 0 });
                let low = if lo { lane.min(32) } else { 0 };
                let high = if hi { lane.saturating_sub(32) } else { 0 };
                assert_eq!(lane_output(&original, lane), base + low + high);
            }
        }
    }
}

#[test]
fn int_image_load_emits_texture_load_i32() {
    // v_cvt_f32_u32 v0, v5
    let names = dxil_names(&emit_image_load_cs(&[vop1(0x006, 0, 256 + 5)]));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    assert!(names.iter().any(|n| n == "dx.types.ResRet.i32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
}

#[test]
fn int_image_load_signed_cvt_emits_texture_load_i32() {
    // v_cvt_f32_i32 v0, v5
    let names = dxil_names(&emit_image_load_cs(&[vop1(0x005, 0, 256 + 5)]));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
}

#[test]
fn int_image_load_mip_emits_texture_load_i32() {
    // image_load_mip v5, v[1:3], s[16:23] dmask:0x1; v_cvt_f32_u32 v0, v5
    let names = dxil_names(&emit_image_load_cs_with(
        image_load_mip_2d(5, 1, 16, 1),
        &[vop1(0x006, 0, 256 + 5)],
    ));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
}

#[test]
fn int_image_load_sparse_dmask_emits_texture_load_i32() {
    // image_load v[5:6], v[1:2], s[16:23] dmask:0xA (G, A); v_add_nc_u32 v0, v5, v6
    let names = dxil_names(&emit_image_load_cs_with(
        image_load_2d(5, 1, 16, 0xA),
        &[vop2(0x25, 0, 6, 256 + 5)],
    ));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
}

#[test]
fn int_image_load_through_bitwise_mask_emits_texture_load_i32() {
    // v_and_b32 v6, 0xff, v5 (literal); v_cvt_f32_u32 v0, v6
    let names = dxil_names(&emit_image_load_cs(&[
        vop2(0x1b, 6, 5, 255),
        0xff,
        vop1(0x006, 0, 256 + 6),
    ]));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
}

#[test]
fn int_image_load_through_permlanex16_wave_or_emits_texture_load_i32() {
    // Matches deferred PBR 3D light-grid bitmask reduction:
    // v_or_b32 v6, v5, v3; v_permlanex16_b32 v7, v6, 0, 0;
    // v_or_b32 v6, v7, v6; v_readlane_b32 s2, v6, 0;
    // s_cmp_eq_u32 s2, 0; v_cvt_f32_u32 v0, s2
    let mut body = vec![vop2(0x1c, 6, 3, 256 + 5)];
    body.extend_from_slice(&vop3(0x378, 7, 256 + 6, 128, 128));
    body.push(vop2(0x1c, 6, 6, 256 + 7));
    body.extend_from_slice(&vop3(0x360, 2, 256 + 6, 128, 0));
    body.push(s_cmp_eq_u32(2, 128));
    body.push(vop1(0x006, 0, 2));
    let names = dxil_names(&emit_image_load_cs(&body));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
}

#[test]
fn int_image_load_through_branch_phi_emits_texture_load_i32() {
    // s_cmp_eq_u32 s0, 0; s_cbranch_scc0 +1; v_mov_b32 v5, v3;
    // (phi on v5) -> v_cvt_f32_u32 v0, v5
    let names = dxil_names(&emit_image_load_cs(&[
        s_cmp_eq_u32(0, 128),
        s_cbranch_scc0(1),
        vop1(0x001, 5, 256 + 3),
        vop1(0x006, 0, 256 + 5),
    ]));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
}

#[test]
fn float_image_load_stays_texture_load_f32() {
    // v_add_f32 v0, v5, v3
    let names = dxil_names(&emit_image_load_cs(&[vop2(0x03, 0, 3, 256 + 5)]));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
}

#[test]
fn float_abs_bit_hack_stays_texture_load_f32() {
    // v_and_b32 v6, 0x7fffffff, v5; v_add_f32 v0, v6, v3
    let names = dxil_names(&emit_image_load_cs(&[
        vop2(0x1b, 6, 5, 255),
        0x7fff_ffff,
        vop2(0x03, 0, 3, 256 + 6),
    ]));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
}

#[test]
fn float_bfi_and_or_sign_ops_stay_texture_load_f32() {
    // copysign idiom: v_bfi_b32 v6, 0x7fffffff, v5, v3; v_add_f32 v0, v6, v4
    let mut bfi_body = Vec::new();
    bfi_body.extend_from_slice(&vop3(0x14a, 6, 255, 256 + 5, 256 + 3));
    bfi_body.push(0x7fff_ffff);
    bfi_body.push(vop2(0x03, 0, 4, 256 + 6));
    let names = dxil_names(&emit_image_load_cs(&bfi_body));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");

    // sign-bit injection: v_and_or_b32 v6, v5, 0x7fffffff, v3; v_add_f32 v0, v6, v4
    let mut and_or_body = Vec::new();
    and_or_body.extend_from_slice(&vop3(0x371, 6, 256 + 5, 255, 256 + 3));
    and_or_body.push(0x7fff_ffff);
    and_or_body.push(vop2(0x03, 0, 4, 256 + 6));
    let names = dxil_names(&emit_image_load_cs(&and_or_body));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
}

#[test]
fn mixed_shift_and_float_stays_texture_load_f32() {
    // v_lshrrev_b32 v6, 16, v5; v_add_f32 v0, v5, v6
    let names = dxil_names(&emit_image_load_cs(&[
        vop2(0x16, 6, 5, 128 + 16),
        vop2(0x03, 0, 6, 256 + 5),
    ]));
    assert!(names.iter().any(|n| n == "dx.op.textureLoad.f32"), "{names:?}");
    assert!(!names.iter().any(|n| n == "dx.op.textureLoad.i32"), "{names:?}");
}
