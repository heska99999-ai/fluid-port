//! Wave-uniform descriptor join analysis inside per-lane regions (#5982).
//!
//! Extracted from `emit/lower.rs` to keep `emit/lower.rs` comfortably under the
//! repository 1 MiB file-size limit while preserving bit-identical lowering.

use std::collections::{HashMap, HashSet};

use super::{CONSOLE_BRANCHES, LANE_PAIRS, LOCAL_WAVES, Parts, Site, host_uses_wave32, made_on};
use crate::gfx10::{Fields, NULL, Operand};
use crate::io::Input;
use crate::ir::{EXEC, Inst, Program, Reg, Value};
use crate::native::{HwStage, ResourceType, RootType, UsedResource};
use crate::resource::{Address, MEMORY, Source};
use crate::structure::{Atom, LaneExit, Structured};

/// Pure, deterministic scalar instructions whose outputs are provably wave-uniform whenever
/// every scalar operand they read is wave-uniform (and the site is not a waterfall load).
/// Any scalar instruction not in this explicit allowlist fails closed as non-uniform.
fn is_uniform_scalar_op(inst: &Inst) -> bool {
    match inst.fields {
        Fields::Sop { .. } => matches!(
            inst.name(),
            "s_getpc_b64"
                | "s_mov_b32"
                | "s_movk_i32"
                | "s_cselect_b32"
                | "s_cselect_b64"
                | "s_sext_i32_i8"
                | "s_sext_i32_i16"
                | "s_brev_b32"
                | "s_not_b32"
                | "s_not_b64"
                | "s_add_u32"
                | "s_add_i32"
                | "s_addk_i32"
                | "s_sub_u32"
                | "s_sub_i32"
                | "s_addc_u32"
                | "s_subb_u32"
                | "s_mul_i32"
                | "s_mulk_i32"
                | "s_mul_hi_u32"
                | "s_mul_hi_i32"
                | "s_flbit_i32_b32"
                | "s_flbit_i32"
                | "s_bcnt0_i32_b32"
                | "s_bcnt1_i32_b32"
                | "s_ff1_i32_b32"
                | "s_bcnt0_i32_b64"
                | "s_bcnt1_i32_b64"
                | "s_ff1_i32_b64"
                | "s_bfe_u32"
                | "s_bfe_i32"
                | "s_bfm_b32"
                | "s_bitset0_b32"
                | "s_bitset1_b32"
                | "s_and_b32"
                | "s_or_b32"
                | "s_xor_b32"
                | "s_andn2_b32"
                | "s_orn2_b32"
                | "s_nand_b32"
                | "s_nor_b32"
                | "s_xnor_b32"
                | "s_and_b64"
                | "s_or_b64"
                | "s_xor_b64"
                | "s_andn2_b64"
                | "s_orn2_b64"
                | "s_nand_b64"
                | "s_nor_b64"
                | "s_xnor_b64"
                | "s_lshl_b32"
                | "s_lshr_b32"
                | "s_ashr_i32"
                | "s_lshl_b64"
                | "s_lshr_b64"
                | "s_ashr_i64"
                | "s_lshl1_add_u32"
                | "s_lshl2_add_u32"
                | "s_lshl3_add_u32"
                | "s_lshl4_add_u32"
                | "s_min_u32"
                | "s_max_u32"
                | "s_min_i32"
                | "s_max_i32"
                | "s_abs_i32"
                | "s_bitcmp0_b32"
                | "s_bitcmp1_b32"
                | "s_bitcmp0_b64"
                | "s_bitcmp1_b64"
                | "s_cmp_eq_u64"
                | "s_cmp_lg_u64"
                | "s_cmp_eq_i32"
                | "s_cmp_lg_i32"
                | "s_cmp_gt_i32"
                | "s_cmp_ge_i32"
                | "s_cmp_lt_i32"
                | "s_cmp_le_i32"
                | "s_cmp_eq_u32"
                | "s_cmp_lg_u32"
                | "s_cmp_gt_u32"
                | "s_cmp_ge_u32"
                | "s_cmp_lt_u32"
                | "s_cmp_le_u32"
                | "s_cmpk_eq_i32"
                | "s_cmpk_lg_i32"
                | "s_cmpk_gt_i32"
                | "s_cmpk_ge_i32"
                | "s_cmpk_lt_i32"
                | "s_cmpk_le_i32"
                | "s_cmpk_eq_u32"
                | "s_cmpk_lg_u32"
                | "s_cmpk_gt_u32"
                | "s_cmpk_ge_u32"
                | "s_cmpk_lt_u32"
                | "s_cmpk_le_u32"
        ),
        Fields::Smem { .. } => matches!(
            inst.name(),
            "s_load_dword"
                | "s_load_dwordx2"
                | "s_load_dwordx4"
                | "s_load_dwordx8"
                | "s_load_dwordx16"
                | "s_buffer_load_dword"
                | "s_buffer_load_dwordx2"
                | "s_buffer_load_dwordx4"
                | "s_buffer_load_dwordx8"
                | "s_buffer_load_dwordx16"
        ),
        _ => false,
    }
}

/// Pure, deterministic, lane-independent vector ALU instructions whose full VGPR destination
/// is provably identical across every lane whenever all read operands are wave-uniform (no
/// DPP/SDWA, no carry-out/VCC/M0/EXEC dependency, no partial 16-bit destination preservation,
/// and no cross-lane/interpolation/movrel/memory/LDS op).
fn is_uniform_valu_op(inst: &Inst) -> bool {
    let Fields::Valu(v) = &inst.fields else {
        return false;
    };
    if v.dpp.is_some()
        || v.sdwa.is_some()
        || v.carry.is_some()
        || (v.opsel & 8) != 0
        || !matches!(v.dst, Some(Operand::Vector { .. }))
    {
        return false;
    }
    matches!(
        inst.name(),
        "v_mov_b32"
            | "v_add_f32"
            | "v_sub_f32"
            | "v_subrev_f32"
            | "v_mul_f32"
            | "v_mul_legacy_f32"
            | "v_rcp_f32"
            | "v_rcp_iflag_f32"
            | "v_rsq_f32"
            | "v_sqrt_f32"
            | "v_exp_f32"
            | "v_log_f32"
            | "v_sin_f32"
            | "v_cos_f32"
            | "v_ldexp_f32"
            | "v_max_f32"
            | "v_min_f32"
            | "v_min3_f32"
            | "v_max3_f32"
            | "v_med3_f32"
            | "v_fma_f32"
            | "v_mad_f32"
            | "v_mad_legacy_f32"
            | "v_madmk_f32"
            | "v_madak_f32"
            | "v_fmamk_f32"
            | "v_fmaak_f32"
            | "v_fma_mix_f32"
            | "v_floor_f32"
            | "v_trunc_f32"
            | "v_rndne_f32"
            | "v_ceil_f32"
            | "v_fract_f32"
            | "v_frexp_exp_i32_f32"
            | "v_frexp_mant_f32"
            | "v_cvt_f32_u32"
            | "v_cvt_f32_i32"
            | "v_cvt_u32_f32"
            | "v_cvt_i32_f32"
            | "v_cvt_rpi_i32_f32"
            | "v_cvt_flr_i32_f32"
            | "v_cvt_f32_f16"
            | "v_cvt_f32_ubyte0"
            | "v_cvt_f32_ubyte1"
            | "v_cvt_f32_ubyte2"
            | "v_cvt_f32_ubyte3"
            | "v_cvt_pkrtz_f16_f32"
            | "v_cvt_pknorm_i16_f32"
            | "v_cvt_pknorm_u16_f32"
            | "v_cvt_pk_u16_u32"
            | "v_cvt_pk_i16_i32"
            | "v_pack_b32_f16"
            | "v_add_nc_u32"
            | "v_sub_nc_u32"
            | "v_subrev_nc_u32"
            | "v_add_nc_i32"
            | "v_sub_nc_i32"
            | "v_mul_lo_u32"
            | "v_mul_hi_u32"
            | "v_mul_lo_i32"
            | "v_mul_hi_i32"
            | "v_mul_i32_i24"
            | "v_mul_hi_i32_i24"
            | "v_mul_u32_u24"
            | "v_mul_hi_u32_u24"
            | "v_mad_i32_i24"
            | "v_mad_u32_u24"
            | "v_mad_u32_u16"
            | "v_mad_i32_i16"
            | "v_lshlrev_b32"
            | "v_lshrrev_b32"
            | "v_ashrrev_i32"
            | "v_and_b32"
            | "v_or_b32"
            | "v_xor_b32"
            | "v_xnor_b32"
            | "v_not_b32"
            | "v_bfrev_b32"
            | "v_bfe_u32"
            | "v_bfe_i32"
            | "v_bfi_b32"
            | "v_bfm_b32"
            | "v_alignbit_b32"
            | "v_alignbyte_b32"
            | "v_perm_b32"
            | "v_xad_u32"
            | "v_lshl_add_u32"
            | "v_add_lshl_u32"
            | "v_add3_u32"
            | "v_lshl_or_b32"
            | "v_and_or_b32"
            | "v_or3_b32"
            | "v_xor3_b32"
            | "v_min_u32"
            | "v_max_u32"
            | "v_min_i32"
            | "v_max_i32"
            | "v_min3_u32"
            | "v_max3_u32"
            | "v_med3_u32"
            | "v_min3_i32"
            | "v_max3_i32"
            | "v_med3_i32"
            | "v_ffbh_u32"
            | "v_ffbl_b32"
            | "v_ffbh_i32"
            | "v_bcnt_u32_b32"
            | "v_add_f64"
            | "v_mul_f64"
            | "v_fma_f64"
            | "v_min_f64"
            | "v_max_f64"
            | "v_lshlrev_b64"
            | "v_lshrrev_b64"
            | "v_ashrrev_i64"
            | "v_cvt_f64_i32"
            | "v_cvt_f64_u32"
            | "v_cvt_f64_f32"
            | "v_cvt_i32_f64"
            | "v_cvt_u32_f64"
            | "v_cvt_f32_f64"
    )
}

/// The [`UsedResource`] entry for a leaf descriptor [`Source`] (`Built`, `Loaded`, or `Fetched`).
pub(super) fn used_kind_of_leaf<'a>(
    x: &'a Parts<'a>,
    scalar: &HashMap<Site, Address>,
    leaf: &Source,
) -> Option<&'a UsedResource> {
    if let Source::Built { address, .. } = leaf {
        let rp = x.native.layout.get(address.param)?;
        return x
            .native
            .used
            .iter()
            .find(|u| u.root == RootType::Descriptor && u.user_data == rp.user_data);
    }
    let (Source::Loaded { load, first } | Source::Fetched { load, first }) = leaf else {
        return None;
    };
    let a = scalar.get(load)?;
    let rp = x.native.layout.get(a.param)?;
    if rp.root != RootType::Table {
        return None;
    }
    let dword = (a.offset / 4) + u32::from(*first);
    x.native
        .used
        .iter()
        .filter(|u| {
            u.root == RootType::Table
                && u.user_data == rp.user_data
                && u.table_offset_dwords <= dword
        })
        .max_by_key(|u| u.table_offset_dwords)
}

/// Whether `x` is being lowered in its plain, one-host-wave-per-console-wave form (no stripped
/// branches, no wave64-on-wave32 emulation, no lane pairs, no local-waves mode, and no
/// console-branch/made rewrite). Shared by [`super::Fixed::uniform_joins`] and [`super::Lower::split_join`].
pub(super) fn plain_wave_form(x: &Parts) -> bool {
    x.st.left.is_empty()
        && !(x.native.wave64 && host_uses_wave32())
        && !LANE_PAIRS.get()
        && !LOCAL_WAVES.get()
        && !made_on()
        && !CONSOLE_BRANCHES.get()
}

/// Control-flow and scalar-uniformity facts proving that an acyclic [`Source::Phi`] inside an
/// outer per-lane region still resolves to a single wave-wide descriptor across every lane
/// reaching its use ([`super::Lower::joined_alike_at`]).
pub(super) struct UniformJoins {
    rpo: Vec<usize>,
    idom: Vec<usize>,
    succ: Vec<Vec<usize>>,
    /// SGPR and SCC values computed solely from uniform inputs, constants, allowlisted uniform
    /// scalar operations/loads, and uniform joins.
    pub(super) wave_uniform: HashSet<Value>,
}

impl UniformJoins {
    pub(super) fn of<'a>(
        x: &'a Parts<'a>,
        scalar: &HashMap<Site, Address>,
        descriptors: &HashMap<(Site, bool), &'a Source>,
    ) -> Self {
        let (p, st, res) = (x.p, x.st, x.res);
        let n = p.blocks.len();
        let order = crate::ir::reverse_postorder(&p.blocks);
        let mut rpo = vec![usize::MAX; n];
        for (idx, &b) in order.iter().enumerate() {
            rpo[b] = idx;
        }
        let idom = crate::ir::idoms(&p.blocks, &order, &rpo);
        let mut succ = vec![Vec::new(); n];
        for (b, e) in st.exits.iter().enumerate() {
            match *e {
                LaneExit::Jump(t) => succ[b].push(t),
                LaneExit::Branch { taken, not_taken, .. } => {
                    succ[b].push(taken);
                    if not_taken != taken {
                        succ[b].push(not_taken);
                    }
                }
                LaneExit::End | LaneExit::Indirect => {}
            }
        }
        let in_loop: Vec<bool> = (0..n).map(|b| Self::can_reach(b, b, &succ)).collect();
        let is_mask = |v: Value| st.masks.contains_key(&v) || st.highs.contains_key(&v);
        let is_scalar_val = |reg: Reg, v: Value| {
            (matches!(reg, Reg::S(c) if c != EXEC && c != EXEC + 1) || reg == Reg::Scc)
                && !is_mask(v)
                && !st.scc_some.contains_key(&v)
        };
        let mut wave_uniform = HashSet::new();
        for &(reg, v) in &p.inputs {
            if matches!(reg, Reg::S(c) if c != EXEC && c != EXEC + 1 && c != 106 && c != 107 && c != 124)
                && !is_mask(v)
                && !st.scc_some.contains_key(&v)
                && !x
                    .io
                    .inputs
                    .iter()
                    .any(|&(iv, kind)| {
                        iv == v && matches!(kind, Input::MergedWaveInfo | Input::GroupInfo)
                    })
            {
                wave_uniform.insert(v);
            }
        }
        let mut vgpr_uniform = HashSet::new();
        for &(_, v) in &p.inputs {
            if x.io
                .inputs
                .iter()
                .any(|&(iv, kind)| iv == v && matches!(kind, Input::MeshGroup))
            {
                vgpr_uniform.insert(v);
            }
        }
        // Fail closed on any lane-mask read (`EXEC`, `VCC`, `st.masks`, `st.highs`, `st.scc_some`).
        let read_is_uniform = |reg: Reg, rv: Value, wu: &HashSet<Value>| -> bool {
            is_scalar_val(reg, rv) && wu.contains(&rv)
        };
        let scalar_op_is_uniform = |inst: &Inst, op: &Operand, wu: &HashSet<Value>| -> bool {
            match *op {
                Operand::Scalar { code, .. } if code == NULL => true,
                Operand::Scalar { code, dwords } => (0..dwords).all(|k| {
                    inst.read(Reg::S(code + k))
                        .is_some_and(|rv| read_is_uniform(Reg::S(code + k), rv, wu))
                }),
                Operand::Const(253) => inst
                    .read(Reg::Scc)
                    .is_some_and(|rv| read_is_uniform(Reg::Scc, rv, wu)),
                Operand::Const(k) => crate::resource::inline(k).is_some(),
                Operand::Literal(_) => true,
                _ => false,
            }
        };
        let ps_src0_is_uniform = |inst: &Inst,
                                  op: &Operand,
                                  wu: &HashSet<Value>,
                                  vu: &HashSet<Value>|
         -> bool {
            match *op {
                Operand::Vector { reg, dwords } => (0..dwords).all(|k| {
                    inst.read(Reg::V(reg + k))
                        .is_some_and(|rv| vu.contains(&rv))
                }),
                _ => scalar_op_is_uniform(inst, op, wu),
            }
        };
        fn smem_src_ok(x: &Parts, scalar: &HashMap<Site, Address>, src: &Source) -> bool {
            match src {
                Source::Phi { args, .. } | Source::Select { args, .. } => {
                    !args.is_empty() && args.iter().all(|a| smem_src_ok(x, scalar, a))
                }
                Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => false,
                Source::Loaded { .. } | Source::Built { .. } | Source::Constant(_) => {
                    used_kind_of_leaf(x, scalar, src).is_none_or(|u| u.kind != ResourceType::Uav)
                }
            }
        }
        loop {
            let mut changed = false;
            for &b in &order {
                for phi in &p.blocks[b].phis {
                    if !wave_uniform.contains(&phi.value) && is_scalar_val(phi.reg, phi.value) {
                        let args_ok = p.blocks[b]
                            .preds
                            .iter()
                            .enumerate()
                            .filter(|&(_, &q)| rpo[q] != usize::MAX)
                            .all(|(k, _)| read_is_uniform(phi.reg, phi.args[k], &wave_uniform));
                        if args_ok
                            && Self::hammock_is_uniform(
                                p,
                                st,
                                &rpo,
                                &idom,
                                &succ,
                                &wave_uniform,
                                b,
                                None,
                            )
                        {
                            changed |= wave_uniform.insert(phi.value);
                        }
                    } else if !vgpr_uniform.contains(&phi.value) && matches!(phi.reg, Reg::V(_)) {
                        let args_ok = p.blocks[b]
                            .preds
                            .iter()
                            .enumerate()
                            .filter(|&(_, &q)| rpo[q] != usize::MAX)
                            .all(|(k, _)| vgpr_uniform.contains(&phi.args[k]));
                        if args_ok
                            && Self::hammock_is_uniform(
                                p,
                                st,
                                &rpo,
                                &idom,
                                &succ,
                                &wave_uniform,
                                b,
                                None,
                            )
                        {
                            changed |= vgpr_uniform.insert(phi.value);
                        }
                    }
                }
                for (i, inst) in p.blocks[b].insts.iter().enumerate() {
                    let name = inst.name();
                    if let Fields::Sop { src, .. } = &inst.fields
                        && name == "s_mov_b64"
                        && inst.writes.len() == 2
                    {
                        if let Some(&Operand::Scalar { code, .. }) = src.first()
                            && code != NULL
                        {
                            if code != EXEC && code != EXEC + 1 {
                                for (h, &(wreg, wv)) in inst.writes.iter().enumerate() {
                                    let src_reg = Reg::S(code + h as u8);
                                    if is_scalar_val(wreg, wv)
                                        && inst
                                            .read(src_reg)
                                            .is_some_and(|rv| read_is_uniform(src_reg, rv, &wave_uniform))
                                    {
                                        changed |= wave_uniform.insert(wv);
                                    }
                                }
                            }
                        } else if src
                            .first()
                            .is_some_and(|op| scalar_op_is_uniform(inst, op, &wave_uniform))
                            && inst
                                .reads
                                .iter()
                                .all(|&(reg, rv)| read_is_uniform(reg, rv, &wave_uniform))
                        {
                            for &(wreg, wv) in &inst.writes {
                                if is_scalar_val(wreg, wv) {
                                    changed |= wave_uniform.insert(wv);
                                }
                            }
                        }
                        continue;
                    }
                    let smem_ok = |cache: &crate::gfx10::Cache| -> bool {
                        if cache.glc {
                            return false;
                        }
                        if name.starts_with("s_buffer_load_") {
                            let Some(&src) = descriptors.get(&((b, i), false)) else {
                                return false;
                            };
                            return smem_src_ok(x, scalar, src);
                        }
                        let Some(a) = scalar.get(&(b, i)) else {
                            return false;
                        };
                        if a.param == MEMORY {
                            return false;
                        }
                        if let Some(rp) = x.native.layout.get(a.param)
                            && rp.root == RootType::Descriptor
                            && x.native.used.iter().any(|u| {
                                u.root == RootType::Descriptor
                                    && u.user_data == rp.user_data
                                    && u.kind == ResourceType::Uav
                            })
                        {
                            return false;
                        }
                        true
                    };
                    let sop_or_smem = is_uniform_scalar_op(inst)
                        && !res.waterfall.loads.contains(&(b, i))
                        && !inst
                            .writes
                            .iter()
                            .any(|&(r, _)| matches!(r, Reg::S(c) if c == EXEC || c == EXEC + 1))
                        && match &inst.fields {
                            Fields::Sop { src, .. } => src
                                .iter()
                                .all(|op| scalar_op_is_uniform(inst, op, &wave_uniform)),
                            Fields::Smem { cache, .. } => smem_ok(cache),
                            _ => false,
                        }
                        && inst
                            .reads
                            .iter()
                            .all(|&(reg, rv)| read_is_uniform(reg, rv, &wave_uniform));
                    let lane_to_scalar = match &inst.fields {
                        Fields::Valu(v)
                            if v.dpp.is_none()
                                && v.sdwa.is_none()
                                && name == "v_readfirstlane_b32" =>
                        {
                            !inst
                                .writes
                                .first()
                                .is_some_and(|w| res.waterfall.reads.contains(&w.1))
                                && ((x.native.stage != HwStage::Ps && !in_loop[b])
                                    || v.src.first().is_some_and(|op| {
                                        ps_src0_is_uniform(inst, op, &wave_uniform, &vgpr_uniform)
                                    }))
                        }
                        Fields::Valu(v)
                            if v.dpp.is_none()
                                && v.sdwa.is_none()
                                && name == "v_readlane_b32" =>
                        {
                            !inst
                                .writes
                                .first()
                                .is_some_and(|w| res.waterfall.reads.contains(&w.1))
                                && v.src.get(1).is_some_and(|op| {
                                    scalar_op_is_uniform(inst, op, &wave_uniform)
                                })
                                && ((x.native.stage != HwStage::Ps && !in_loop[b])
                                    || v.src.first().is_some_and(|op| {
                                        ps_src0_is_uniform(inst, op, &wave_uniform, &vgpr_uniform)
                                    }))
                        }
                        _ => false,
                    };
                    if sop_or_smem || lane_to_scalar {
                        for &(wreg, wv) in &inst.writes {
                            if is_scalar_val(wreg, wv) {
                                changed |= wave_uniform.insert(wv);
                            }
                        }
                    } else if let Fields::Valu(v) = &inst.fields
                        && st.guards[b][i].is_none()
                        && is_uniform_valu_op(inst)
                        && !inst.writes.is_empty()
                        && inst.writes.iter().all(|&(wreg, _)| matches!(wreg, Reg::V(_)))
                        && v.src.iter().all(|op| {
                            ps_src0_is_uniform(inst, op, &wave_uniform, &vgpr_uniform)
                        })
                        && inst.reads.iter().all(|&(reg, rv)| match reg {
                            Reg::V(r) => {
                                let is_dst_only = matches!(
                                    v.dst,
                                    Some(Operand::Vector { reg: d, dwords })
                                        if r >= d && r - d < dwords
                                ) && !v.src.iter().any(|op| {
                                    matches!(
                                        *op,
                                        Operand::Vector { reg: s, dwords }
                                            if r >= s && r - s < dwords
                                    )
                                });
                                is_dst_only || vgpr_uniform.contains(&rv)
                            }
                            Reg::S(c) if c == EXEC || c == EXEC + 1 => true,
                            Reg::S(106 | 107 | 124) => false,
                            _ => read_is_uniform(reg, rv, &wave_uniform),
                        })
                    {
                        for &(_, wv) in &inst.writes {
                            changed |= vgpr_uniform.insert(wv);
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        UniformJoins {
            rpo,
            idom,
            succ,
            wave_uniform,
        }
    }

    fn can_reach(from: usize, target: usize, succ: &[Vec<usize>]) -> bool {
        let mut seen = vec![false; succ.len()];
        let mut stack: Vec<usize> = succ[from].clone();
        while let Some(b) = stack.pop() {
            if b == target {
                return true;
            }
            if !std::mem::replace(&mut seen[b], true) {
                stack.extend_from_slice(&succ[b]);
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn hammock_is_uniform(
        p: &Program,
        st: &Structured,
        rpo: &[usize],
        idom: &[usize],
        succ: &[Vec<usize>],
        wave_uniform: &HashSet<Value>,
        join: usize,
        use_block: Option<usize>,
    ) -> bool {
        let mut preds = Vec::new();
        for &q in &p.blocks[join].preds {
            if rpo[q] != usize::MAX {
                if rpo[q] >= rpo[join] {
                    return false;
                }
                preds.push(q);
            }
        }
        if preds.len() <= 1 {
            return true;
        }
        if preds.len() > 64 {
            return false;
        }
        let dom = idom[join];
        if dom == join || dom == usize::MAX {
            return false;
        }
        let mut masks: HashMap<usize, u64> = HashMap::new();
        let mut stack = Vec::new();
        for (k, &q) in preds.iter().enumerate() {
            let bit = 1u64 << k;
            if masks.get(&q).copied().unwrap_or(0) & bit == 0 {
                *masks.entry(q).or_insert(0) |= bit;
                stack.push(q);
            }
            while let Some(b) = stack.pop() {
                if b == dom {
                    continue;
                }
                if b == join {
                    return false;
                }
                for &pred in &p.blocks[b].preds {
                    if rpo[pred] == usize::MAX {
                        continue;
                    }
                    let entry = masks.entry(pred).or_insert(0);
                    if *entry & bit == 0 {
                        *entry |= bit;
                        stack.push(pred);
                    }
                }
            }
        }
        // Strict acyclicity: reject any cycle inside the hammock (including self-loops,
        // back-edges to `dom`, and internal cycles not passing through `dom` or `join`)
        // via 3-color DFS (1 = visiting/on-stack, 2 = done) over nodes in `masks`.
        let mut color: HashMap<usize, u8> = HashMap::with_capacity(masks.len());
        let mut dfs: Vec<(usize, usize)> = Vec::new();
        for &start in masks.keys() {
            if color.contains_key(&start) {
                continue;
            }
            color.insert(start, 1);
            dfs.push((start, 0));
            while let Some((u, idx)) = dfs.last_mut() {
                let u_node = *u;
                if *idx < succ[u_node].len() {
                    let s = succ[u_node][*idx];
                    *idx += 1;
                    if !masks.contains_key(&s) {
                        continue;
                    }
                    match color.get(&s).copied() {
                        Some(1) => return false,
                        Some(2) => {}
                        _ => {
                            color.insert(s, 1);
                            dfs.push((s, 0));
                        }
                    }
                } else {
                    color.insert(u_node, 2);
                    dfs.pop();
                }
            }
        }
        // Reject side-exit cycles leaving the hammock (`dom ->* b -> s ->* dom`, `s ∉ masks`,
        // `s != join`): lanes taking the side exit can re-enter `dom` and diverge.
        for &b in masks.keys() {
            for &s in &succ[b] {
                if !masks.contains_key(&s)
                    && s != join
                    && (s == dom || Self::can_reach(s, dom, succ))
                {
                    return false;
                }
            }
        }
        if Self::can_reach(join, dom, succ) {
            let Some(u) = use_block else {
                return false;
            };
            if u != join {
                if rpo[u] == usize::MAX || rpo[join] >= rpo[u] {
                    return false;
                }
                let mut between = HashSet::from([u]);
                let mut back = vec![u];
                while let Some(b) = back.pop() {
                    if b == join {
                        continue;
                    }
                    for &pred in &p.blocks[b].preds {
                        if rpo[pred] == usize::MAX {
                            continue;
                        }
                        if rpo[pred] >= rpo[b] {
                            return false;
                        }
                        if between.insert(pred) {
                            back.push(pred);
                        }
                    }
                }
                for &b in &between {
                    if b == u {
                        continue;
                    }
                    for &s in &succ[b] {
                        if !between.contains(&s) && (s == dom || Self::can_reach(s, dom, succ)) {
                            return false;
                        }
                    }
                }
            }
        }
        for (&b, &mask) in &masks {
            if mask.count_ones() <= 1 {
                continue;
            }
            match st.exits[b] {
                LaneExit::Branch { when, .. } => {
                    let uniform_branch = st.wide.contains(&b)
                        || st.bools.support(when).into_iter().all(|a| {
                            matches!(a, Atom::Uniform(v) if wave_uniform.contains(&v))
                        });
                    if !uniform_branch {
                        return false;
                    }
                }
                LaneExit::Jump(_) => {}
                LaneExit::End | LaneExit::Indirect => return false,
            }
        }
        true
    }

    pub(super) fn is_uniform_join(&self, p: &Program, st: &Structured, join: usize, use_block: usize) -> bool {
        Self::hammock_is_uniform(
            p,
            st,
            &self.rpo,
            &self.idom,
            &self.succ,
            &self.wave_uniform,
            join,
            Some(use_block),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Fixed, IeeeUses, Lower, Parts};
    use super::*;
    use crate::native::{ComputeIo, MeshIo, NativeProgram, RootParam, StageIo};
    use crate::resource::Resources;
    use crate::{io, ir, resource, structure};

    /// Unknown or non-allowlisted scalar ops (such as `s_wqm_b32`, `s_quadmask_b32`,
    /// `s_get_waveid_in_workgroup`, `s_memtime`, `s_getreg_b32`, `s_absdiff_i32`) fail closed as
    /// non-uniform in [`UniformJoins`], and a missing `res.scalar` address record for a
    /// `Source::Loaded` descriptor leaf fails closed in [`Lower::leaves_wave_uniform`].
    #[test]
    fn uniform_joins_scalar_op_allowlist_and_missing_address_record_fail_closed() {
        const S_ENDPGM: u32 = 0xBF81_0000;
        const VCC_LO: u32 = 106;
        const EXEC_LO: u32 = 126;
        let s_mov_b32 = |sdst: u32, ssrc: u32| 0xBE80_0000 | sdst << 16 | 0x03 << 8 | ssrc;
        let s_load_dwordx4 =
            |sdst: u32, sbase: u32| [0x3D << 26 | 0x02 << 18 | sdst << 6 | (sbase >> 1), 125 << 25];
        let v_cmp_eq_v0 = |k: u32| 0x7C00_0000 | 0xC2 << 17 | (128 + k);
        let s_and_saveexec_vcc = |sdst: u32| 0xBE80_0000 | sdst << 16 | 0x3C << 8 | VCC_LO;
        let s_or_exec = |s: u32| 0x8000_0000 | 0x10 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO;
        let s_cbranch_execz = |skip: u32| 0xBF80_0000 | 8 << 16 | skip;
        let buffer_store_dword = |vdata: u32, srsrc: u32, byte_off: u32| {
            [
                0x38 << 26 | 0x1C << 18 | (byte_off & 0xFFF),
                0x80 << 24 | ((srsrc >> 2) & 0x1F) << 16 | vdata << 8,
            ]
        };

        let make_native = |words: &[u32]| NativeProgram {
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
            ],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            }],
            io: StageIo::Cs(ComputeIo {
                rsrc2: 5 << 1,
                threads: [128, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };

        // 1. Unknown / non-allowlisted scalar ops fail closed (`is_uniform_scalar_op == false`,
        //    output not in `wave_uniform`, and descriptor join inside per-lane skip rejected).
        let rejected_ops: [(&str, Vec<u32>); 4] = [
            // SOP1 0x009: s_wqm_b32 s16, s0
            ("s_wqm_b32", vec![0xBE80_0000 | 16 << 16 | 0x09 << 8]),
            // SOP1 0x02c: s_quadmask_b32 s16, s0
            ("s_quadmask_b32", vec![0xBE80_0000 | 16 << 16 | 0x2C << 8]),
            // SOP2 0x02c: s_absdiff_i32 s16, s0, s1
            ("s_absdiff_i32", vec![0x8000_0000 | 0x2C << 23 | 16 << 16 | 1 << 8]),
            // SMEM 0x02a: s_get_waveid_in_workgroup s16
            ("s_get_waveid_in_workgroup", vec![0x3D << 26 | 0x2A << 18 | 16 << 6, 0]),
        ];

        for (label, op_words) in rejected_ops {
            let mut words = vec![s_mov_b32(5, 0x80)];
            words.extend_from_slice(&s_load_dwordx4(12, 4));
            words.extend([
                v_cmp_eq_v0(0),
                s_and_saveexec_vcc(20),
                s_cbranch_execz(6 + op_words.len() as u32),
            ]);
            words.extend_from_slice(&op_words);
            words.extend([
                // s_cmp_eq_u32 s16, 0; s_cbranch_scc0 +2
                0xBF00_0000 | 0x06 << 16 | 128 << 8 | 16,
                0xBF80_0000 | 4 << 16 | 2,
            ]);
            words.extend_from_slice(&s_load_dwordx4(12, 4));
            words.extend_from_slice(&buffer_store_dword(0, 12, 4));
            words.push(s_or_exec(20));
            words.push(S_ENDPGM);

            let native = make_native(&words);
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st))
                .expect("resource::track");
            let stage_io = io::raise(&p, &native).expect("io::raise");
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &stage_io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let fixed = Fixed::new(&parts);
            let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

            let op_inst = p
                .blocks
                .iter()
                .flat_map(|b| &b.insts)
                .find(|inst| inst.name() == label)
                .unwrap_or_else(|| panic!("expected {label} in IR"));
            assert!(!is_uniform_scalar_op(op_inst), "{label} must not be allowlisted");
            let s16_val = op_inst.write(Reg::S(16)).expect("writes s16");
            assert!(
                !uj.wave_uniform.contains(&s16_val),
                "{label} output must fail closed as non-uniform"
            );
            let join_desc = res
                .descriptors
                .iter()
                .find(|d| matches!(d.source, Source::Phi { .. }))
                .expect("descriptor phi");
            let Source::Phi { block, .. } = join_desc.source else {
                unreachable!()
            };
            assert!(
                !uj.is_uniform_join(&p, &st, block, join_desc.site.0),
                "{label}: join fed by non-allowlisted scalar op must not be uniform"
            );
        }

        // 2. Missing address record (`res.scalar` entry absent for a `Source::Loaded` leaf)
        //    must fail closed as non-uniform in `Lower::leaves_wave_uniform` / `joined_alike_at`.
        let mut words = vec![s_mov_b32(5, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(12, 4));
        words.extend([
            v_cmp_eq_v0(0),
            s_and_saveexec_vcc(20),
            s_cbranch_execz(6),
            // s_cmp_eq_u32 s0, 0; s_cbranch_scc0 +2
            0xBF00_0000 | 0x06 << 16 | 128 << 8,
            0xBF80_0000 | 4 << 16 | 2,
        ]);
        words.extend_from_slice(&s_load_dwordx4(12, 4));
        words.extend_from_slice(&buffer_store_dword(0, 12, 4));
        words.push(s_or_exec(20));
        words.push(S_ENDPGM);

        let native = make_native(&words);
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let join_desc = res
            .descriptors
            .iter()
            .find(|d| matches!(d.source, Source::Phi { .. }))
            .expect("descriptor phi");
        let first_load = join_desc
            .source
            .leaves()
            .into_iter()
            .find_map(|leaf| match leaf {
                Source::Loaded { load, .. } => Some(*load),
                _ => None,
            })
            .expect("loaded leaf");

        let check_joined_alike = |res_ref: &Resources| -> bool {
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &stage_io,
                res: res_ref,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let fixed = Fixed::new(&parts);
            let empty_ieee = IeeeUses::default();
            let empty_bad = HashMap::new();
            let empty_set = HashSet::new();
            let mut lower = Lower::new(
                &parts,
                &fixed,
                &empty_ieee,
                &empty_bad,
                &empty_set,
                &empty_set,
                &empty_set,
                None,
            );
            let order = ir::reverse_postorder(&p.blocks);
            for (idx, &b) in order.iter().enumerate() {
                lower.rpo[b] = idx;
            }
            let desc = res_ref
                .descriptors
                .iter()
                .find(|d| matches!(d.source, Source::Phi { .. }))
                .expect("descriptor phi");
            lower.joined_alike_at(&desc.source, desc.site.0)
        };

        assert!(
            check_joined_alike(&res),
            "control: complete address records should prove the uniform join"
        );
        let mut res_missing = res;
        let before_len = res_missing.scalar.len();
        res_missing.scalar.retain(|&(site, _)| site != first_load);
        assert!(res_missing.scalar.len() < before_len, "removed one address record");
        assert!(
            !check_joined_alike(&res_missing),
            "missing address record for a Source::Loaded leaf must fail closed as non-uniform"
        );
    }

    /// Regression test (Medium #4): `Source::Select { scc, .. }` with a non-uniform `scc`
    /// reachable inside a `Source::Phi` must be rejected by `Lower::joined_alike_at`, while
    /// a uniform `scc` inside the same `Source::Phi` stays accepted.
    #[test]
    fn source_select_with_nonuniform_scc_inside_phi_is_rejected_by_joined_alike_at() {
        const S_ENDPGM: u32 = 0xBF81_0000;
        const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
            0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
        }
        const fn s_cselect_b64(sdst: u8, src0: u8, src1: u8) -> u32 {
            0x8000_0000 | 0x0B << 23 | (sdst as u32) << 16 | (src1 as u32) << 8 | src0 as u32
        }
        const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
            [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), 125 << 25]
        }
        const fn s_load_dwordx4_at(dst: u8, base: u8, soffset: u8) -> [u32; 2] {
            [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), (soffset as u32) << 25]
        }
        const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
            [
                0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
                0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
            ]
        }
        const fn v_cmp_eq_v0(k: u32) -> u32 {
            0x7C00_0000 | 0xC2 << 17 | (128 + k)
        }
        const fn s_and_saveexec_vcc(sdst: u8) -> u32 {
            0xBE80_0000 | (sdst as u32) << 16 | 0x3C << 8 | 106
        }
        const fn s_cbranch_execz(dwords: i16) -> u32 {
            0xBF80_0000 | 8 << 16 | (dwords as u16) as u32
        }
        const fn s_or_exec(src0: u8) -> u32 {
            0x8000_0000 | 0x10 << 23 | 126 << 16 | 126 << 8 | src0 as u32
        }

        let check = |nonuniform_scc: bool| -> bool {
            let mut words = vec![s_mov_b32(5, 0x80), s_mov_b32(23, 128 + 32)];
            words.extend_from_slice(&s_load_dwordx4(12, 4));
            words.extend_from_slice(&s_load_dwordx4_at(16, 4, 23));
            words.extend([
                s_mov_b32(22, 128),
                v_cmp_eq_v0(0),
                s_and_saveexec_vcc(20),
                s_cbranch_execz(1),
                s_mov_b32(22, 129),
                s_or_exec(20),
                v_cmp_eq_v0(1),
                s_and_saveexec_vcc(21),
                s_cbranch_execz(7),
                // Uniform branch creating a `Source::Phi` whose fallthrough arm builds a `Source::Select`:
                0xBF00_0000 | 0x06 << 16 | 128 << 8,
                0xBF80_0000 | 4 << 16 | 3,
                // Select condition: non-uniform `s22` vs uniform `s1`.
                0xBF00_0000 | 0x06 << 16 | 128 << 8 | if nonuniform_scc { 22 } else { 1 },
                s_cselect_b64(12, 16, 12),
                s_cselect_b64(14, 18, 14),
            ]);
            words.extend_from_slice(&buffer_store_dword(0, 12, 4));
            words.push(s_or_exec(21));
            words.push(S_ENDPGM);

            let native = NativeProgram {
                stage: HwStage::Cs,
                wave64: false,
                vgprs: 8,
                layout: vec![
                    RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
                    RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
                ],
                used: vec![
                    UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 0, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
                    UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 8, lower_bound: 1, stride: 0, dwords: 4, user_data: 4, slot: 1 },
                ],
                io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [128, 1, 1] }),
                code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            };
            let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
            let st = structure::structure(&p).expect("structure");
            let res = resource::track(&p, &native.layout, native.stage, Some(&st))
                .expect("resource::track");
            let stage_io = io::raise(&p, &native).expect("io::raise");
            let parts = Parts {
                native: &native,
                p: &p,
                st: &st,
                io: &stage_io,
                res: &res,
                inputs: Vec::new(),
                outputs: Vec::new(),
                prims: Vec::new(),
                mesh_stride: 0,
            };
            let fixed = Fixed::new(&parts);
            let empty_ieee = IeeeUses::default();
            let empty_bad = HashMap::new();
            let empty_set = HashSet::new();
            let mut lower = Lower::new(
                &parts,
                &fixed,
                &empty_ieee,
                &empty_bad,
                &empty_set,
                &empty_set,
                &empty_set,
                None,
            );
            let order = ir::reverse_postorder(&p.blocks);
            for (idx, &b) in order.iter().enumerate() {
                lower.rpo[b] = idx;
            }
            let desc = res
                .descriptors
                .iter()
                .find(|d| {
                    matches!(
                        &d.source,
                        Source::Phi { args, .. }
                            if args.iter().any(|a| matches!(a, Source::Select { .. }))
                    )
                })
                .expect("test setup: expected Source::Phi containing Source::Select");
            lower.joined_alike_at(&desc.source, desc.site.0)
        };

        assert!(
            check(false),
            "control: uniform Source::Select scc inside Source::Phi should stay uniform"
        );
        assert!(
            !check(true),
            "non-uniform Source::Select scc inside Source::Phi must be rejected by joined_alike_at"
        );
    }

    /// Regression test (Round 2 High #1): `v_readfirstlane_b32` and `v_readlane_b32` inside a
    /// per-lane loop in CS (`in_loop[b] == true`) must be excluded from `wave_uniform` when
    /// `src0` is not in `vgpr_uniform`, while a uniform `src0` VGPR remains allowed.
    #[test]
    fn loop_readfirstlane_and_readlane_require_uniform_src0_in_cs() {
        const S_ENDPGM: u32 = 0xBF81_0000;
        const VCC_LO: u32 = 106;
        const EXEC_LO: u32 = 126;
        let s_mov_b32 = |sdst: u32, src0: u32| 0xBE80_0000 | sdst << 16 | 0x03 << 8 | src0;
        let v_mov_b32 = |vdst: u32, src0: u32| 0x7E00_0000 | vdst << 17 | 0x01 << 9 | src0;
        let v_readfirstlane = |sdst: u32, vsrc: u32| 0x7E00_0000 | sdst << 17 | 0x02 << 9 | (256 + vsrc);
        let v_readlane = |sdst: u32, vsrc: u32, lane: u32| {
            [0xD400_0000 | 0x360 << 16 | sdst, (256 + vsrc) | (lane << 9)]
        };
        let v_cmp_eq_v0 = |k: u32| 0x7C00_0000 | 0xC2 << 17 | (128 + k);
        let s_andn2_exec_vcc = 0x8000_0000 | 0x14 << 23 | EXEC_LO << 16 | VCC_LO << 8 | EXEC_LO;
        let s_or_exec = |s: u32| 0x8000_0000 | 0x10 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO;
        let s_cbranch_execnz = |off: i16| 0xBF80_0000 | 9 << 16 | (off as u16) as u32;

        // Prologue: save exec, copy uniform s0 -> v2.
        // Loop body (9 dwords): readfirstlane/readlane on divergent v0 (s16, s17) and uniform v2
        // (s18, s19), mask off matching lanes, and branch back while EXEC != 0.
        let mut words = vec![s_mov_b32(20, EXEC_LO), v_mov_b32(2, 0)];
        words.push(v_readfirstlane(16, 0));
        words.extend_from_slice(&v_readlane(17, 0, 128));
        words.push(v_readfirstlane(18, 2));
        words.extend_from_slice(&v_readlane(19, 2, 128));
        words.extend([
            v_cmp_eq_v0(0),
            s_andn2_exec_vcc,
            s_cbranch_execnz(-9),
            s_or_exec(20),
            S_ENDPGM,
        ]);

        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Cs(ComputeIo {
                rsrc2: 4 << 1,
                threads: [64, 1, 1],
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let parts = Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        };
        let fixed = Fixed::new(&parts);
        let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

        let find_write = |sgpr: u8| {
            p.blocks
                .iter()
                .enumerate()
                .find_map(|(b, blk)| {
                    blk.insts
                        .iter()
                        .find_map(|inst| inst.write(Reg::S(sgpr)).map(|v| (b, v)))
                })
                .unwrap_or_else(|| panic!("expected write to s{sgpr}"))
        };

        let (b_rf_div, s16) = find_write(16);
        let (b_rl_div, s17) = find_write(17);
        let (b_rf_uni, s18) = find_write(18);
        let (b_rl_uni, s19) = find_write(19);
        assert!(
            UniformJoins::can_reach(b_rf_div, b_rf_div, &uj.succ),
            "test setup: v_readfirstlane_b32 block must be in a loop"
        );
        assert!(
            UniformJoins::can_reach(b_rl_div, b_rl_div, &uj.succ),
            "test setup: v_readlane_b32 block must be in a loop"
        );
        assert_eq!(b_rf_div, b_rf_uni);
        assert_eq!(b_rl_div, b_rl_uni);
        assert!(!res.waterfall.reads.contains(&s16), "test setup: not a waterfall read");
        assert!(!res.waterfall.reads.contains(&s17), "test setup: not a waterfall read");

        assert!(
            !uj.wave_uniform.contains(&s16),
            "loop v_readfirstlane_b32 on non-uniform v0 must be excluded from wave_uniform"
        );
        assert!(
            !uj.wave_uniform.contains(&s17),
            "loop v_readlane_b32 on non-uniform v0 must be excluded from wave_uniform"
        );
        assert!(
            uj.wave_uniform.contains(&s18),
            "control: loop v_readfirstlane_b32 on uniform v2 should stay in wave_uniform"
        );
        assert!(
            uj.wave_uniform.contains(&s19),
            "control: loop v_readlane_b32 on uniform v2 should stay in wave_uniform"
        );
    }

    /// Regression test (Round 2 High #2): a Wave32 Mesh Shader reading `Input::MergedWaveInfo`
    /// (`s3`) must exclude `s3` (and values derived from it) from `wave_uniform`.
    #[test]
    fn mesh_shader_merged_wave_info_s3_is_excluded_from_wave_uniform() {
        const S_ENDPGM: u32 = 0xBF81_0000;
        let s_mov_b32 = |sdst: u32, src0: u32| 0xBE80_0000 | sdst << 16 | 0x03 << 8 | src0;
        // s_lshr_b32 s16, s3, 24; s_mov_b32 s17, s8; s_endpgm
        let s_lshr_b32 = |sdst: u32, src0: u32, src1: u32| {
            0x8000_0000 | 0x20 << 23 | sdst << 16 | src1 << 8 | src0
        };
        let words = [s_lshr_b32(16, 3, 128 + 24), s_mov_b32(17, 8), S_ENDPGM];

        let native = NativeProgram {
            stage: HwStage::Ms,
            wave64: false,
            vgprs: 8,
            layout: vec![RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Ms(MeshIo {
                outputs: Vec::new(),
                clip_cntl: 0,
                threads: 32,
                max_vertices: 3,
                max_primitives: 1,
                topology: 2,
                lds_bytes: 0,
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let parts = Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        };
        let fixed = Fixed::new(&parts);
        let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

        let s3_in = p
            .inputs
            .iter()
            .find_map(|&(reg, v)| (reg == Reg::S(3)).then_some(v))
            .expect("test setup: s3 input");
        assert!(
            stage_io
                .inputs
                .iter()
                .any(|&(v, kind)| v == s3_in && matches!(kind, Input::MergedWaveInfo)),
            "test setup: s3 must be raised as Input::MergedWaveInfo"
        );
        let s16 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(16)))
            .expect("s16 write");
        let s17 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(17)))
            .expect("s17 write");

        assert!(
            !uj.wave_uniform.contains(&s3_in),
            "Input::MergedWaveInfo (s3) must be excluded from wave_uniform"
        );
        assert!(
            !uj.wave_uniform.contains(&s16),
            "value derived from Input::MergedWaveInfo (s3) must not be in wave_uniform"
        );
        assert!(
            uj.wave_uniform.contains(&s17),
            "control: normal Mesh Shader user-data SGPR (s8) should remain in wave_uniform"
        );
    }

    /// Regression test (Round 2 Medium #3): `v_mov_b32 v255, s0` and 64-bit `v[254:255]` VALU
    /// ops inside `UniformJoins::of` must execute without `u8` addition overflow panic in
    /// `is_dst_only`.
    #[test]
    fn uniform_joins_handles_v255_and_v254_255_without_u8_overflow() {
        const S_ENDPGM: u32 = 0xBF81_0000;
        let v_mov_b32 = |vdst: u32, src0: u32| 0x7E00_0000 | vdst << 17 | 0x01 << 9 | src0;
        let v_cvt_f64_u32 = |vdst: u32, src0: u32| 0x7E00_0000 | vdst << 17 | 0x16 << 9 | src0;
        let v_lshlrev_b64 = |vdst: u32, shift: u32, vsrc1: u32| {
            [0xD400_0000 | 0x2FF << 16 | vdst, shift | ((256 + vsrc1) << 9)]
        };
        let v_readfirstlane = |sdst: u32, vsrc: u32| 0x7E00_0000 | sdst << 17 | 0x02 << 9 | (256 + vsrc);

        // Exercise `v.dst` and `v.src` at the top of the `u8` VGPR range (`v255` and `v[254:255]`)
        // in a PS where `v_readfirstlane_b32` requires `vgpr_uniform` propagation to succeed.
        let mut words = vec![
            v_mov_b32(255, 0),
            v_mov_b32(253, 256 + 255),
            v_cvt_f64_u32(254, 0),
        ];
        words.extend_from_slice(&v_lshlrev_b64(254, 129, 254));
        words.extend([
            v_readfirstlane(16, 255),
            v_readfirstlane(17, 254),
            S_ENDPGM,
        ]);

        let native = NativeProgram {
            stage: HwStage::Ps,
            wave64: false,
            vgprs: 256,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Ps {
                inputs: Vec::new(),
                input_addr: 0,
                db_shader_control: 0,
                cb_shader_mask: 0xf,
                patches: Vec::new(),
            },
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let stage_io = io::raise(&p, &native).expect("io::raise");
        let parts = Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &stage_io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        };
        let fixed = Fixed::new(&parts);
        let uj = UniformJoins::of(&parts, &fixed.scalar, &fixed.descriptors);

        let s16 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(16)))
            .expect("s16 write");
        let s17 = p
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|inst| inst.write(Reg::S(17)))
            .expect("s17 write");
        assert!(
            uj.wave_uniform.contains(&s16),
            "v255 copied from uniform s0 should propagate through vgpr_uniform without overflow"
        );
        assert!(
            uj.wave_uniform.contains(&s17),
            "v[254:255] computed from uniform s0 should propagate through vgpr_uniform without overflow"
        );
    }
}
