//! Recover structured fast-skip branches around expensive private lighting,
//! shadow, and material dependency cones feeding one or more `Select` ops.
//!
//! Supports:
//! - Statically wave-uniform predicates (`CondBr(cond, ...)`), merging via
//!   direct `Phi([(taken, arm), (bypass, pre)])`.
//! - Spatially coherent per-lane predicates on Wave32 hosts (`LARP_WAVE_FAST_SKIP`,
//!   default on for compute shaders): emits `dx.op.waveAnyTrue(113, pred)` so an
//!   entire Wave32 skips heavy texture/buffer/ALU evaluation when no active lane
//!   needs it, while preserving exact per-lane `Select(cond, t, f)` inside `arm`
//!   when mixed lanes are active. Wave64 hosts use statically wave-uniform
//!   predicates only (`allow_wave_skip = false`).
//!
//! Safety invariants:
//! - Only pure ALU/math intrinsics and explicit-LOD read-only resource loads
//!   (`textureLoad`, `sampleLevel`, `sampleCmpLevelZero`, `textureGather`,
//!   `textureGatherCmp`, `rawBufferLoad`, `bufferLoad`, `cbufferLoadLegacy`,
//!   `cbufferLoad`) may move into the gated arm.
//! - Implicit-LOD `sample`/`sampleBias`/`sampleCmp`/`sampleGrad`, derivatives
//!   (`DerivCoarse`/`DerivFine`), quad ops, wave ops, UAV/memory stores,
//!   atomics, barriers, and `discard` are never moved and act as hard fences.

use super::{
    Attr, Bin, Effect, FxHashMap, Inst, Module, Op, Term, TypeDef, V, env_switch_default_on,
    for_each_operand, successors,
};

/// Weighted cost thresholds for hoisting a private dependency cone into a branch.
const UNIFORM_MIN_COST: u32 = 16;
const UNIFORM_MIN_PURE_INSTS: usize = 10;
const WAVE_SKIP_MIN_COST: u32 = 24;
const WAVE_SKIP_MIN_PURE_INSTS: usize = 18;
const MAX_GROUP_SELECTS: usize = 16;
const MAX_SCAN_BACK: usize = 192;
const MAX_GATES_PER_SHADER: usize = 16;
const MAX_BLOCKS_FOR_GATING: usize = 2048;

struct Gate {
    condition: V,
    take_true: bool,
    /// True when `condition` is per-lane and requires `dx.op.waveAnyTrue` + in-arm `Select`.
    dynamic_uniform: bool,
    start: usize,
    end: usize,
    moved: Vec<u32>,
}

#[derive(Clone, Copy)]
struct ConeStats {
    cost: u32,
    tex_ops: u32,
    mem_ops: u32,
    insts: usize,
}

/// Conservative wave-uniformity analysis for guarded branch predicates.
struct WaveUniform {
    uni: Vec<bool>,
    block_of: Vec<usize>,
    loops_of: Vec<Vec<u32>>,
    loops: Vec<Vec<bool>>,
    apart: Vec<bool>,
}

impl WaveUniform {
    fn together(&self, made: usize, read: usize) -> bool {
        made == read
            || made == usize::MAX
            || read == usize::MAX
            || !self.loops_of[made]
                .iter()
                .any(|&l| self.apart[l as usize] && !self.loops[l as usize][read])
    }

    fn at(&self, v: V, read: usize) -> bool {
        match v {
            V::Const(_) | V::Global(_) | V::Func(_) => true,
            V::Inst(i) => self.uni[i as usize] && self.together(self.block_of[i as usize], read),
        }
    }
}

pub(crate) fn lighting_gates_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_switch_default_on("LARP_LIGHTING_GATES"))
}

pub(crate) fn wave_fast_skip_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| env_switch_default_on("LARP_WAVE_FAST_SKIP"))
}

impl Module {
    fn is_compute_module(&self) -> bool {
        let mut has_compute_id = false;
        for f in &self.funcs {
            let name = f.name.strip_prefix("dx.op.").unwrap_or(&f.name);
            let short = name.split('.').next().unwrap_or(name);
            if matches!(
                short,
                "loadInput"
                    | "storeOutput"
                    | "storeVertexOutput"
                    | "storePrimitiveOutput"
                    | "emitIndices"
                    | "setMeshOutputCounts"
                    | "emitStream"
                    | "cutStream"
                    | "discard"
                    | "evalSnapped"
                    | "evalSampleIndex"
                    | "evalCentroid"
            ) {
                return false;
            }
            if matches!(
                short,
                "threadId" | "groupId" | "threadIdInGroup" | "flattenedThreadIdInGroup"
            ) {
                has_compute_id = true;
            }
        }
        has_compute_id
    }

    /// Conservative forward wave-uniformity analysis over reachable blocks.
    fn wave_uniformity(&self) -> WaveUniform {
        let nb = self.blocks.len();
        let ni = self.insts.len();
        let tree = self.dominator_tree();
        let nat_loops = self.natural_loops(&tree);
        let mut loops: Vec<Vec<bool>> = Vec::with_capacity(nat_loops.len());
        let mut loops_of: Vec<Vec<u32>> = vec![Vec::new(); nb];
        for (li, l) in nat_loops.into_iter().enumerate() {
            for b in 0..nb {
                if l.in_loop[b] {
                    loops_of[b].push(li as u32);
                }
            }
            loops.push(l.in_loop);
        }

        let mut block_of = vec![usize::MAX; ni];
        for &b in &tree.order {
            for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                block_of[id as usize] = b;
            }
        }

        let mut uni = vec![false; ni];
        let is_uni_val = |uni: &[bool], v: V| -> bool {
            match v {
                V::Const(_) | V::Global(_) | V::Func(_) => true,
                V::Inst(i) => uni[i as usize],
            }
        };

        for &b in &tree.order {
            for &id in &self.blocks[b].body {
                let is_u = match &self.insts[id as usize].op {
                    Op::Bin(_, a, b_op) | Op::Cmp(_, a, b_op) => {
                        is_uni_val(&uni, *a) && is_uni_val(&uni, *b_op)
                    }
                    Op::Cast(_, a) | Op::Extract(a, _) => is_uni_val(&uni, *a),
                    Op::Select(c, t, f) => {
                        is_uni_val(&uni, *c) && is_uni_val(&uni, *t) && is_uni_val(&uni, *f)
                    }
                    Op::Gep(_, p, idx) => {
                        is_uni_val(&uni, *p) && idx.iter().all(|&x| is_uni_val(&uni, x))
                    }
                    Op::Call(f, args) => {
                        let full = self.funcs[*f as usize].name.as_str();
                        let name = full.strip_prefix("dx.op.").unwrap_or(full);
                        let short = name.split('.').next().unwrap_or(name);
                        match short {
                            "groupId"
                            | "waveReadLaneFirst"
                            | "waveAnyTrue"
                            | "waveAllTrue"
                            | "waveActiveBallot"
                            | "waveActiveAllEqual"
                            | "waveActiveOp"
                            | "waveActiveBit" => true,
                            "createHandleFromHeap" => {
                                args.get(1).is_some_and(|&idx| is_uni_val(&uni, idx))
                                    && args.get(3).is_some_and(|&nu| self.int_k(nu) == Some((1, 0)))
                            }
                            "createHandleFromBinding"
                            | "annotateHandle"
                            | "getDimensions"
                            | "cbufferLoadLegacy"
                            | "cbufferLoad"
                            | "rawBufferLoad"
                            | "bufferLoad"
                            | "textureLoad"
                            | "sampleLevel"
                            | "sampleCmpLevelZero"
                            | "binary"
                            | "tertiary"
                            | "unaryBits"
                            | "dot2"
                            | "dot3"
                            | "dot4"
                            | "isSpecialFloat"
                            | "legacyF16ToF32"
                            | "legacyF32ToF16"
                            | "makeDouble"
                            | "splitDouble" => args.iter().all(|&a| is_uni_val(&uni, a)),
                            "unary" => {
                                args.first()
                                    .and_then(|&v| self.int_k(v))
                                    .is_some_and(|(_, code)| (6..=29).contains(&code))
                                    && args.iter().all(|&a| is_uni_val(&uni, a))
                            }
                            _ => false,
                        }
                    }
                    _ => false,
                };
                uni[id as usize] = is_u;
            }
        }

        let mut apart = vec![false; loops.len()];
        for (li, in_loop) in loops.iter().enumerate() {
            for (b, &member) in in_loop.iter().enumerate() {
                if member
                    && let Some(Term::CondBr(c, t, f)) = self.blocks[b].term
                    && t != f
                    && !is_uni_val(&uni, c)
                {
                    apart[li] = true;
                    break;
                }
            }
        }

        WaveUniform {
            uni,
            block_of,
            loops_of,
            loops,
            apart,
        }
    }

    pub(crate) fn guard_material_work(&mut self) {
        if !lighting_gates_enabled()
            || crate::emit::by_hash::current_hash() == 0
            || self.blocks.is_empty()
            || self.blocks.len() > MAX_BLOCKS_FOR_GATING
            || !self.is_compute_module()
        {
            return;
        }
        // Platform gating (AGENTS.md §1 & §3): Wave32 (NVIDIA) allows dynamic
        // `dx.op.waveAnyTrue` fast-skip (with `shader.rs` setting `flags::WAVE_OPS`
        // from `Module::usage().wave_ops`); Wave64 (AMD) uses statically
        // wave-uniform predicates only (`allow_wave_skip = false`).
        let allow_wave_skip = crate::emit::host_uses_wave32() && wave_fast_skip_enabled();
        self.guard_material_work_with(true, allow_wave_skip, true);
    }

    pub(crate) fn guard_material_work_with(
        &mut self,
        allow_uniform: bool,
        allow_wave_skip: bool,
        allow_loops: bool,
    ) {
        if self.blocks.is_empty() || self.blocks.len() > MAX_BLOCKS_FOR_GATING {
            return;
        }
        if !allow_uniform && !allow_wave_skip {
            return;
        }
        let facts = self.wave_uniformity();
        let effects = self.effects();
        let mut uses = vec![0usize; self.insts.len()];
        for block in &self.blocks {
            for &id in block.phis.iter().chain(&block.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(i) = v {
                        uses[i as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(i), ..)) = block.term {
                uses[i as usize] += 1;
            }
        }

        let mut remaining = MAX_GATES_PER_SHADER;
        let orig_blocks = self.blocks.len();
        for b in 0..orig_blocks {
            if remaining == 0 {
                break;
            }
            if (!allow_loops && !facts.loops_of[b].is_empty()) || self.blocks[b].term.is_none() {
                continue;
            }
            let body = &self.blocks[b].body;
            let mut best: Option<(u32, Gate)> = None;
            let mut start = 0;
            while start < body.len() {
                let Op::Select(cond @ V::Inst(_), _, _) = self.insts[body[start] as usize].op else {
                    start += 1;
                    continue;
                };
                let mut end = start + 1;
                while end < body.len()
                    && end - start < MAX_GROUP_SELECTS
                    && matches!(self.insts[body[end] as usize].op, Op::Select(c, ..) if c == cond)
                {
                    end += 1;
                }
                let types_ok = body[start..end].iter().all(|&id| {
                    matches!(
                        self.types[self.insts[id as usize].ty.0 as usize],
                        TypeDef::Int(32) | TypeDef::Int(1) | TypeDef::Float | TypeDef::Half
                    )
                });
                if types_ok {
                    let is_uniform = allow_uniform && facts.at(cond, b);
                    if is_uniform || allow_wave_skip {
                        let dynamic_uniform = !is_uniform;
                        for take_true in [true, false] {
                            if let Some((moved, stats)) = self.private_material_arm(
                                body,
                                start,
                                end,
                                take_true,
                                dynamic_uniform,
                                &uses,
                                &effects,
                            ) && best.as_ref().is_none_or(|(c, _)| stats.cost > *c)
                            {
                                best = Some((
                                    stats.cost,
                                    Gate {
                                        condition: cond,
                                        take_true,
                                        dynamic_uniform,
                                        start,
                                        end,
                                        moved,
                                    },
                                ));
                            }
                        }
                    }
                }
                start = end;
            }
            if let Some((_, gate)) = best {
                self.split_material_arm(b, gate);
                remaining -= 1;
            }
        }
    }

    /// Returns `(cost, is_tex, is_mem)` if `id` is a side-effect-free,
    /// derivative-free, wave-independent operation safe to move into a
    /// guarded branch arm. Returns `None` for implicit-LOD sampling,
    /// derivatives, wave/quad ops, stores, atomics, barriers, or unknown calls.
    fn safe_speculative_op(&self, id: u32, effects: &[Effect]) -> Option<(u32, bool, bool)> {
        if matches!(self.class(effects, id), Effect::Writes | Effect::Lanes) {
            return None;
        }
        match &self.insts[id as usize].op {
            Op::Bin(Bin::SDiv | Bin::UDiv | Bin::URem, ..) => Some((2, false, false)),
            Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Extract(..) | Op::Select(..) => {
                Some((1, false, false))
            }
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                if name.starts_with("dx.op.textureLoad.")
                    || name.starts_with("dx.op.sampleLevel.")
                    || name.starts_with("dx.op.sampleCmpLevelZero.")
                    || name.starts_with("dx.op.textureGather.")
                    || name.starts_with("dx.op.textureGatherCmp.")
                {
                    return Some((10, true, true));
                }
                if name.starts_with("dx.op.rawBufferLoad.") || name.starts_with("dx.op.bufferLoad.")
                {
                    return Some((4, false, true));
                }
                if name.starts_with("dx.op.cbufferLoadLegacy.")
                    || name.starts_with("dx.op.cbufferLoad.")
                {
                    return Some((2, false, true));
                }
                if matches!(
                    name,
                    "dx.op.createHandleFromBinding"
                        | "dx.op.createHandleFromHeap"
                        | "dx.op.annotateHandle"
                        | "dx.op.getDimensions"
                ) {
                    return Some((1, false, false));
                }
                if matches!(
                    name,
                    "dx.op.dot2.f32"
                        | "dx.op.dot3.f32"
                        | "dx.op.dot4.f32"
                        | "dx.op.tertiary.f32"
                        | "dx.op.tertiary.f16"
                ) {
                    return Some((2, false, false));
                }
                if matches!(name, "dx.op.unary.f32" | "dx.op.unary.f16") {
                    // Pure per-lane scalar float ops ONLY (6..=29); strictly reject
                    // quad derivatives (DerivCoarse/Fine = 83..=86).
                    let code = args.first().and_then(|&v| self.int_k(v)).map(|(_, k)| k)?;
                    if !(6..=29).contains(&code) {
                        return None;
                    }
                    let cost = if (12..=25).contains(&code) { 2 } else { 1 };
                    return Some((cost, false, false));
                }
                if matches!(
                    name,
                    "dx.op.binary.f32"
                        | "dx.op.binary.f16"
                        | "dx.op.unary.i32"
                        | "dx.op.binary.i32"
                        | "dx.op.tertiary.i32"
                        | "dx.op.unaryBits.i32"
                        | "dx.op.isSpecialFloat.f32"
                        | "dx.op.isSpecialFloat.f16"
                        | "dx.op.legacyF16ToF32"
                        | "dx.op.legacyF32ToF16"
                        | "dx.op.makeDouble"
                        | "dx.op.splitDouble"
                ) {
                    return Some((1, false, false));
                }
                None
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn private_material_arm(
        &self,
        body: &[u32],
        start: usize,
        end: usize,
        take_true: bool,
        dynamic_uniform: bool,
        uses: &[usize],
        effects: &[Effect],
    ) -> Option<(Vec<u32>, ConeStats)> {
        let mut needed: FxHashMap<u32, usize> = FxHashMap::default();
        for &id in &body[start..end] {
            let Op::Select(_, t, f) = self.insts[id as usize].op else {
                return None;
            };
            // All results become parallel PHIs at the join. A later select in this
            // group cannot consume an earlier result in the same group.
            if [t, f]
                .iter()
                .any(|v| matches!(v, V::Inst(i) if body[start..end].contains(i)))
            {
                return None;
            }
            let chosen = if take_true { t } else { f };
            if let V::Inst(src) = chosen {
                *needed.entry(src).or_default() += 1;
            }
        }
        if needed.is_empty() {
            return None;
        }
        let mut moved = Vec::new();
        let mut cost = 0u32;
        let mut tex_ops = 0u32;
        let mut mem_ops = 0u32;
        for &id in body[..start].iter().rev().take(MAX_SCAN_BACK) {
            let Some((op_cost, is_tex, is_mem)) = self.safe_speculative_op(id, effects) else {
                // Hard fence: never move loads or expressions across stores,
                // barriers, wave ops, derivatives, implicit-LOD samples, or unknown calls.
                break;
            };
            // Only move instructions whose EVERY user in the entire function is
            // already inside this private arm (external uses pin the def in `b`).
            if needed.get(&id) != Some(&uses[id as usize]) {
                continue;
            }
            moved.push(id);
            cost = cost.saturating_add(op_cost);
            tex_ops += u32::from(is_tex);
            mem_ops += u32::from(is_mem);
            for_each_operand(&self.insts[id as usize].op, |v| {
                if let V::Inst(src) = v {
                    *needed.entry(src).or_default() += 1;
                }
            });
        }
        let stats = ConeStats {
            cost,
            tex_ops,
            mem_ops,
            insts: moved.len(),
        };
        let worthwhile = if dynamic_uniform {
            stats.cost >= WAVE_SKIP_MIN_COST
                && (stats.tex_ops >= 1
                    || stats.mem_ops >= 3
                    || stats.insts >= WAVE_SKIP_MIN_PURE_INSTS)
        } else {
            stats.cost >= UNIFORM_MIN_COST
                && (stats.mem_ops >= 1 || stats.insts >= UNIFORM_MIN_PURE_INSTS)
        };
        if !worthwhile {
            return None;
        }
        moved.reverse();
        Some((moved, stats))
    }

    fn split_material_arm(&mut self, b: usize, gate: Gate) {
        let arm = self.new_block();
        let join = self.new_block();
        let mut body = std::mem::take(&mut self.blocks[b].body);
        self.blocks[join].body = body.split_off(gate.end);
        let selects = body.split_off(gate.start);
        let mut moving = gate.moved.iter().copied().peekable();
        body.retain(|id| moving.next_if_eq(id).is_none());
        self.blocks[b].body = body;
        self.blocks[arm].body = gate.moved;

        // Retarget outgoing edges of `b` (including self-loops `b -> b`) so PHIs
        // in successors receive incoming edges from `join`.
        let term = self.blocks[b].term.take();
        for &succ in successors(term).iter() {
            for &phi in &self.blocks[succ].phis {
                if let Op::Phi(ref mut incoming) = self.insts[phi as usize].op {
                    for (_, pred) in incoming {
                        if *pred == b {
                            *pred = join;
                        }
                    }
                }
            }
        }
        self.blocks[join].term = term;
        self.blocks[arm].term = Some(Term::Br(join));

        if gate.dynamic_uniform {
            // Emit `pred = take_true ? cond : !cond`, `any = waveAnyTrue(pred)`,
            // `CondBr(any, arm, join)`. Inside `arm`, keep exact per-lane
            // `Select(cond, t, f)` so inactive lanes in a mixed wave still
            // produce `bypass` identically.
            let i1_ty = self.int(1);
            let i32_ty = self.int(32);
            let vote_pred = if gate.take_true {
                gate.condition
            } else {
                let true_v = self.bool(true);
                let not_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty: i1_ty,
                    op: Op::Bin(Bin::Xor, gate.condition, true_v),
                });
                self.blocks[b].body.push(not_id);
                V::Inst(not_id)
            };
            let sig = self.func_ty(i1_ty, vec![i32_ty, i1_ty]);
            let V::Func(f_any) =
                self.function("dx.op.waveAnyTrue", sig, Some(Attr::NoUnwind), false)
            else {
                unreachable!()
            };
            let op_any = self.i32(113);
            let any_id = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: i1_ty,
                op: Op::Call(f_any, vec![op_any, vote_pred]),
            });
            self.blocks[b].body.push(any_id);
            self.blocks[b].term = Some(Term::CondBr(V::Inst(any_id), arm, join));

            for &id in &selects {
                let ty = self.insts[id as usize].ty;
                let Op::Select(cond, t, f) = self.insts[id as usize].op else {
                    unreachable!()
                };
                let bypass = if gate.take_true { f } else { t };
                let arm_sel_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty,
                    op: Op::Select(cond, t, f),
                });
                self.blocks[arm].body.push(arm_sel_id);
                self.insts[id as usize].op =
                    Op::Phi(vec![(V::Inst(arm_sel_id), arm), (bypass, b)]);
            }
        } else {
            let (yes, no) = if gate.take_true {
                (arm, join)
            } else {
                (join, arm)
            };
            self.blocks[b].term = Some(Term::CondBr(gate.condition, yes, no));
            for &id in &selects {
                let Op::Select(_, t, f) = self.insts[id as usize].op else {
                    unreachable!()
                };
                let (taken, bypass) = if gate.take_true { (t, f) } else { (f, t) };
                self.insts[id as usize].op = Op::Phi(vec![(taken, arm), (bypass, b)]);
            }
        }
        self.blocks[join].phis = selects;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::pred;

    #[test]
    fn wave32_fast_skip_emits_wave_any_true_and_sets_usage_wave_ops() {
        let mut s = crate::emit::shader::Shader::new(false);
        let b = s.entry;
        let ptr_x = s.m.global("gx", s.t.f32, 3);
        let ptr_o0 = s.m.global("go0", s.t.f32, 3);
        let ptr_o1 = s.m.global("go1", s.t.f32, 3);
        let zero_i = s.m.i32(0);
        let tid = s.op(b, "threadId.i32", Attr::ReadNone, s.t.i32, 93, &[zero_i]);
        let x = s.m.load(b, ptr_x);
        let cond = s.m.cmp(b, pred::NE, tid, zero_i);
        // Build an expensive private RGB cone (18 pure ALU/FMad ops) feeding two selects.
        let one = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..16 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one]);
        }
        let r0 = s.op(b, "unary.f32", Attr::ReadNone, s.t.f32, 24, &[acc]);
        let r1 = s.m.bin(b, Bin::Mul, acc, one);
        let zero_f = s.m.f32(0.0f32.to_bits());
        let sel0 = s.m.select(b, cond, r0, zero_f);
        let sel1 = s.m.select(b, cond, r1, zero_f);
        s.m.store(b, ptr_o0, sel0);
        s.m.store(b, ptr_o1, sel1);
        s.m.terminate(b, Term::Ret);

        assert!(!s.m.usage().wave_ops, "module should not use wave ops before gating");
        let before_blocks = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before_blocks + 2, "expected arm + join blocks");
        let any_calls: usize = s.m.blocks[b]
            .body
            .iter()
            .filter(|&&id| s.m.call_args(V::Inst(id), "dx.op.waveAnyTrue").is_some())
            .count();
        assert_eq!(any_calls, 1, "per-lane gate must emit dx.op.waveAnyTrue");
        assert!(
            s.m.usage().wave_ops,
            "Module::usage() must detect emitted dx.op.waveAnyTrue and set wave_ops = true"
        );
        // Verify arm preserves exact per-lane Select(cond, t, f) for mixed waves.
        let arm = before_blocks;
        let arm_selects = s.m.blocks[arm]
            .body
            .iter()
            .filter(|&&id| matches!(s.m.insts[id as usize].op, Op::Select(c, _, _) if c == cond))
            .count();
        assert_eq!(arm_selects, 2, "arm must preserve per-lane selects for mixed waves");
        let join = before_blocks + 1;
        assert_eq!(s.m.blocks[join].phis.len(), 2);
    }

    #[test]
    fn wave64_uniform_only_gates_uniform_and_skips_divergent() {
        // Divergent predicate (`threadId`) with `allow_wave_skip = false` must NOT split.
        let mut s_div = crate::emit::shader::Shader::new(false);
        let b = s_div.entry;
        let ptr_x = s_div.m.global("dx", s_div.t.f32, 3);
        let ptr_o = s_div.m.global("do", s_div.t.f32, 3);
        let zero_i = s_div.m.i32(0);
        let zero_f = s_div.m.f32(0.0f32.to_bits());
        let tid = s_div.op(b, "threadId.i32", Attr::ReadNone, s_div.t.i32, 93, &[zero_i]);
        let cond = s_div.m.cmp(b, pred::NE, tid, zero_i);
        let x = s_div.m.load(b, ptr_x);
        let one = s_div.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s_div.op(b, "tertiary.f32", Attr::ReadNone, s_div.t.f32, 46, &[acc, x, one]);
        }
        let sel = s_div.m.select(b, cond, acc, zero_f);
        s_div.m.store(b, ptr_o, sel);
        s_div.m.terminate(b, Term::Ret);

        let before = s_div.m.blocks.len();
        s_div.m.guard_material_work_with(true, false, true);
        assert_eq!(s_div.m.blocks.len(), before, "Wave64 mode must not emit waveAnyTrue on divergent pred");
        assert!(!s_div.m.usage().wave_ops);

        // Statically wave-uniform predicate (`groupId`) with `allow_wave_skip = false` MUST split cleanly without wave ops.
        let mut s_uni = crate::emit::shader::Shader::new(false);
        let b = s_uni.entry;
        let ptr_x = s_uni.m.global("ux", s_uni.t.f32, 3);
        let ptr_o = s_uni.m.global("uo", s_uni.t.f32, 3);
        let zero_i = s_uni.m.i32(0);
        let zero_f = s_uni.m.f32(0.0f32.to_bits());
        let gid = s_uni.op(b, "groupId.i32", Attr::ReadNone, s_uni.t.i32, 94, &[zero_i]);
        let cond = s_uni.m.cmp(b, pred::NE, gid, zero_i);
        let x = s_uni.m.load(b, ptr_x);
        let one = s_uni.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..12 {
            acc = s_uni.op(b, "tertiary.f32", Attr::ReadNone, s_uni.t.f32, 46, &[acc, x, one]);
        }
        let sel = s_uni.m.select(b, cond, acc, zero_f);
        s_uni.m.store(b, ptr_o, sel);
        s_uni.m.terminate(b, Term::Ret);

        let before = s_uni.m.blocks.len();
        s_uni.m.guard_material_work_with(true, false, true);
        assert_eq!(s_uni.m.blocks.len(), before + 2, "uniform predicate must split on Wave64");
        assert!(!s_uni.m.usage().wave_ops, "uniform gate must not emit waveAnyTrue");
        assert!(matches!(s_uni.m.blocks[b].term, Some(Term::CondBr(c, _, _)) if c == cond));
    }

    #[test]
    fn implicit_lod_sample_and_derivatives_never_move_into_guarded_arm() {
        // Implicit-LOD `dx.op.sample.f32` acts as a hard fence and must never move.
        let mut s = crate::emit::shader::Shader::new(false);
        let b = s.entry;
        let ptr_x = s.m.global("sx", s.t.f32, 3);
        let ptr_o = s.m.global("so", s.t.f32, 3);
        let zero_i = s.m.i32(0);
        let zero_f = s.m.f32(0.0f32.to_bits());
        let tid = s.op(b, "threadId.i32", Attr::ReadNone, s.t.i32, 93, &[zero_i]);
        let cond = s.m.cmp(b, pred::NE, tid, zero_i);
        let x = s.m.load(b, ptr_x);
        let one = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one]);
        }
        let sampled = s.op(b, "sample.f32", Attr::ReadOnly, s.t.f32, 60, &[acc]);
        let sel = s.m.select(b, cond, sampled, zero_f);
        s.m.store(b, ptr_o, sel);
        s.m.terminate(b, Term::Ret);

        let before = s.m.blocks.len();
        s.m.guard_material_work_with(true, true, true);
        assert_eq!(s.m.blocks.len(), before, "implicit-LOD sample must block guarded motion");

        // Quad derivative (`DerivCoarseX` = 83 on `dx.op.unary.f32`) must also block motion.
        let mut sd = crate::emit::shader::Shader::new(false);
        let b = sd.entry;
        let ptr_x = sd.m.global("dx", sd.t.f32, 3);
        let ptr_o = sd.m.global("do", sd.t.f32, 3);
        let zero_i = sd.m.i32(0);
        let zero_f = sd.m.f32(0.0f32.to_bits());
        let tid = sd.op(b, "threadId.i32", Attr::ReadNone, sd.t.i32, 93, &[zero_i]);
        let cond = sd.m.cmp(b, pred::NE, tid, zero_i);
        let x = sd.m.load(b, ptr_x);
        let one = sd.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = sd.op(b, "tertiary.f32", Attr::ReadNone, sd.t.f32, 46, &[acc, x, one]);
        }
        let deriv = sd.op(b, "unary.f32", Attr::ReadNone, sd.t.f32, 83, &[acc]);
        let sel = sd.m.select(b, cond, deriv, zero_f);
        sd.m.store(b, ptr_o, sel);
        sd.m.terminate(b, Term::Ret);

        let before = sd.m.blocks.len();
        sd.m.guard_material_work_with(true, true, true);
        assert_eq!(sd.m.blocks.len(), before, "quad derivative must block guarded motion");
    }

    #[test]
    fn inverted_polarity_and_loop_retargeting_work_cleanly() {
        let mut s = crate::emit::shader::Shader::new(false);
        let entry = s.entry;
        let loop_b = s.m.new_block();
        let exit_b = s.m.new_block();
        let ptr_x = s.m.global("lx", s.t.f32, 3);
        let ptr_o = s.m.global("lo", s.t.f32, 3);
        let x = s.m.load(entry, ptr_x);
        let zero_i = s.m.i32(0);
        let one_i = s.m.i32(1);
        let four_i = s.m.i32(4);
        s.m.terminate(entry, Term::Br(loop_b));

        let iv = s.m.phi(loop_b, s.t.i32);
        let tid = s.op(loop_b, "threadId.i32", Attr::ReadNone, s.t.i32, 93, &[zero_i]);
        let cond = s.m.cmp(loop_b, pred::EQ, tid, iv);
        let one_f = s.m.f32(1.0f32.to_bits());
        let mut acc = x;
        for _ in 0..18 {
            acc = s.op(loop_b, "tertiary.f32", Attr::ReadNone, s.t.f32, 46, &[acc, x, one_f]);
        }
        let zero_f = s.m.f32(0.0f32.to_bits());
        // Heavy cone on FALSE arm (`take_true == false`).
        let sel = s.m.select(loop_b, cond, zero_f, acc);
        s.m.store(loop_b, ptr_o, sel);
        let next_iv = s.m.bin(loop_b, Bin::Add, iv, one_i);
        let keep = s.m.cmp(loop_b, pred::IULT, next_iv, four_i);
        s.m.set_phi(iv, vec![(zero_i, entry), (next_iv, loop_b)]);
        s.m.terminate(loop_b, Term::CondBr(keep, loop_b, exit_b));
        s.m.terminate(exit_b, Term::Ret);

        let before = s.m.blocks.len();
        s.m.guard_material_work_with(false, true, true);
        assert_eq!(s.m.blocks.len(), before + 2, "loop block must split when allow_loops=true");
        let join = before + 1;
        let has_not = s.m.blocks[loop_b]
            .body
            .iter()
            .any(|&id| matches!(s.m.insts[id as usize].op, Op::Bin(Bin::Xor, c, _) if c == cond));
        assert!(has_not, "false-arm wave skip must negate cond before waveAnyTrue");
        let V::Inst(iv_id) = iv else { unreachable!() };
        let Op::Phi(ref inc) = s.m.insts[iv_id as usize].op else { unreachable!() };
        assert!(inc.contains(&(zero_i, entry)));
        assert!(inc.contains(&(next_iv, join)));
        assert!(!inc.iter().any(|&(_, p)| p == loop_b));
    }
}
