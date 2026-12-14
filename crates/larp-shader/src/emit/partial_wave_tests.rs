//! Wave-size classification regression tests for `v_permlane16_b32` and
//! `v_permlanex16_b32` on hosts of 32-lane and 64-lane waves (PR #6294).

use super::{HostShader, lower};
use crate::dxbc::{Container, FourCC};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// SOP1 `s_mov_b32 sdst, src0`.
const fn s_mov_b32(sdst: u32, src0: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | 0x03 << 8 | src0
}

/// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0`.
const fn s_load_dwordx4(dst: u32, base: u32) -> [u32; 2] {
    [0x3D << 26 | 0x02 << 18 | dst << 6 | base >> 1, 125 << 25]
}

/// VOP1 `op vdst, src0` (`src0`: 0..105 an SGPR, 256.. a VGPR).
const fn vop1(op: u32, vdst: u32, src0: u32) -> u32 {
    0x7E00_0000 | vdst << 17 | op << 9 | src0
}

/// VOP3 `op vdst, src0, src1, src2`.
const fn vop3(op: u32, vdst: u32, src0: u32, src1: u32, src2: u32) -> [u32; 2] {
    [0xD400_0000 | op << 16 | vdst, src0 | src1 << 9 | src2 << 18]
}

/// MUBUF `buffer_store_dword v<vdata>, off, s[srsrc:srsrc+3], 0`.
const fn buffer_store_dword(vdata: u32, srsrc: u32) -> [u32; 2] {
    [
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | (srsrc >> 2 & 0x1F) << 16 | vdata << 8,
    ]
}

/// Translates `body` as a wave64 compute shader on a host whose waves have
/// 32 lanes (`host_wave32 == true`) or 64 lanes (`host_wave32 == false`).
fn translated_on(body: &[u32], host_wave32: bool) -> Result<HostShader, ShaderError> {
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    words.extend_from_slice(body);
    words.extend_from_slice(&buffer_store_dword(1, 8));
    words.push(S_ENDPGM);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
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
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
    let r = (|| {
        let p = ir::build(&native.code, native.wave64, native.vgprs)?;
        let st = structure::structure(&p)?;
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
        let io = io::raise(&p, &native)?;
        let c = Container {
            digest: [0; 16],
            version: (0, 0),
            size: 0,
            parts: Vec::new(),
            raw: &[],
        };
        super::emit(&c, &native, &p, &st, &io, &res)
    })();
    lower::TEST_HOST_WAVE32.set(was);
    r
}

/// The DXIL operations (`dx.op.*`) a translation calls.
fn ops(dxil: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = lower::int_image_load_tests::dxil_names(dxil)
        .into_iter()
        .filter(|n| n.starts_with("dx.op."))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The wave size range `PSV0` declares (its info block, offsets 16 and 20): the wave size the
/// shader requires of the host's waves, or 0 and the maximum where it requires none.
fn wave_size_range(dxil: &[u8]) -> (u32, u32) {
    let psv = Container::parse(dxil)
        .expect("the translation emits a DXBC container")
        .part(FourCC::PSV0)
        .expect("the container declares its pipeline state")
        .data;
    (
        u32::from_le_bytes(psv[20..24].try_into().expect("PSV0 holds the minimum")),
        u32::from_le_bytes(psv[24..28].try_into().expect("PSV0 holds the maximum")),
    )
}

/// The permlane-only body: a move, the two permlane instructions, and the move of the result.
fn permlane_only() -> Vec<u32> {
    let mut body = vec![vop1(0x01, 6, 256)]; // v_mov_b32 v6, v0
    body.extend_from_slice(&vop3(0x377, 7, 256 + 6, 128, 128)); // v_permlane16_b32 v7, v6, 0, 0
    body.extend_from_slice(&vop3(0x378, 8, 256 + 7, 128, 128)); // v_permlanex16_b32 v8, v7, 0, 0
    body.push(vop1(0x01, 1, 256 + 8)); // v_mov_b32 v1, v8
    body
}

#[test]
fn a_permlane_only_wave64_program_translates_on_a_host_of_32_lane_waves() {
    let shader = translated_on(&permlane_only(), true).expect("the permlane-only program");
    let names = ops(&shader.dxil);
    assert!(
        names.iter().any(|o| o.starts_with("dx.op.waveGetLaneIndex")),
        "{names:?}"
    );
    assert_eq!(
        wave_size_range(&shader.dxil),
        (32, 32),
        "the wave size the container declares"
    );
}

#[test]
fn a_permlane_only_wave64_program_translates_on_a_host_of_64_lane_waves() {
    let shader = translated_on(&permlane_only(), false).expect("the permlane-only program");
    let names = ops(&shader.dxil);
    assert!(
        names.iter().any(|o| o.starts_with("dx.op.waveGetLaneIndex")),
        "{names:?}"
    );
    assert_eq!(
        wave_size_range(&shader.dxil),
        (64, 64),
        "the wave size the container declares"
    );
}
