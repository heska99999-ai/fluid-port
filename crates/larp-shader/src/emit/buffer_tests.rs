//! Typed buffer accesses as the console's buffer unit makes them, after
//! cool_fox 9a6c829d6 (whose `valu_tests` these follow):
//!
//! - Normalized buffer codes load as the float nearest their quotient
//!   (`lower.rs` `norm_quotient`, `exact_norm`; VIctory da82e444). The
//!   method itself is checked for every code of every width it takes, on
//!   the CPU, by a model of the emitted arithmetic (`u32` integers,
//!   conversions of integers below 2^24 to `f32`).
//! - d16 data through a typed view of an integer format the program picks
//!   from the view heap keeps its 16 bits (`lower.rs` `integer_view`,
//!   `shader.rs` `VIEW_INTEGER`; VIctory 4243a96a).
//!
//! On Windows, synthetic console programs are translated and run on the
//! host GPU and on WARP, their results compared bit for bit.

/// `(Q, r)`: `Q = floor(a * 2^32 / d)` as the translation computes it in
/// 32 bits, `d = 2^w - 1`, and the remainder of `a * (2^32 mod d)` by `d`.
fn quotient(a: u32, w: u32) -> (u32, u32) {
    let d = (1u64 << w) - 1;
    let (kk, r) = ((1u64 << 32) / d, (1u64 << 32) % d);
    let mut q = a.wrapping_mul(kk as u32);
    let mut rem = a;
    if r != 1 {
        let t = a.wrapping_mul(r as u32);
        q = q.wrapping_add(t / d as u32);
        rem = t % d as u32;
    }
    (q, rem)
}

/// A model of `Lower::norm_quotient` (widths but 11 and 12).
fn model_quotient(a: u32, w: u32) -> u32 {
    let (q, _) = quotient(a, w);
    let top = ((q >> 8) as f32).to_bits();
    let e = top >> 23;
    let shift = if q < 1 << 24 { 0 } else { e.wrapping_sub(127 + 15) };
    let up = (q << 1) >> shift & 1;
    let m = (q >> shift) + up;
    let scale = f32::from_bits((shift + 127 - 32) << 23);
    (m as f32 * scale).to_bits()
}

/// A model of `Lower::exact_norm`.
fn model_exact(a: u32, w: u32) -> u32 {
    let d = (1u64 << w) - 1;
    let kk = (1u64 << 32) / d;
    let (mut q, mut rem) = quotient(a, w);
    let mut bias = 127 + 23 - 32u32;
    if kk < 1 << 24 && q < 1 << 24 {
        let t = rem << 8;
        q = (q << 8) | (t / d as u32);
        rem = t % d as u32;
        bias = 127 + 23 - 40;
    }
    let shift = 1 + (25..32).filter(|&bit| q >= 1 << bit).count() as u32;
    let mant = q >> shift;
    let half = q >> (shift - 1) & 1;
    let rest = (q & ((1 << (shift - 1)) - 1)) | rem;
    let up = half & if rest != 0 { 1 } else { mant & 1 };
    let mant = mant + up;
    let carry = mant >> 24;
    let mant = mant >> carry;
    let bits = (bias + shift + carry) << 23 | (mant & 0x7F_FFFF);
    if a == 0 { 0 } else { bits }
}

/// The bits of the float nearest to `a / d`, ties to even, by exact
/// integer comparison of the candidates around the host's quotient.
fn nearest(a: u32, d: u32) -> u32 {
    if a == 0 {
        return 0;
    }
    let f = (f64::from(a) / f64::from(d)) as f32;
    // |m * 2^e * d - a| as an exact rational over 2^-e: compare
    // |m * d - a * 2^-e| at a common scale (the floats here lie in (0, 1)).
    let error = |bits: u32| -> u128 {
        let (exp, frac) = (bits >> 23 & 0xFF, bits & 0x7F_FFFF);
        let m = u128::from(frac | 0x80_0000);
        let k = 150 - exp; // value = m / 2^k
        let lhs = m * u128::from(d);
        let rhs = u128::from(a) << k;
        lhs.abs_diff(rhs)
    };
    let b = f.to_bits();
    let mut best = b;
    for c in [b - 1, b + 1] {
        let (ec, eb) = (error(c), error(best));
        if ec < eb || (ec == eb && c & 1 == 0) {
            best = c;
        }
    }
    best
}

/// Every code of every width from 2 to 16 gives the nearest float by the
/// method `norm_quotient` takes for its width, and by `exact_norm` for any.
#[test]
fn normalized_quotients_are_nearest_for_every_code() {
    for w in 2..=16u32 {
        let d = (1u32 << w) - 1;
        for a in 0..d {
            let want = nearest(a, d);
            let exact = model_exact(a, w);
            assert_eq!(exact, want, "exact_norm: {w}-bit code {a}: {exact:#010x}, want {want:#010x}");
            if !matches!(w, 11 | 12) {
                let got = model_quotient(a, w);
                assert_eq!(got, want, "norm_quotient: {w}-bit code {a}: {got:#010x}, want {want:#010x}");
            }
        }
    }
}

#[cfg(windows)]
pub(super) mod gpu {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;

    use super::super::host::Host;
    use super::super::{HostShader, lower, validator};
    use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
    use crate::{io, ir, resource, structure};

    const S_ENDPGM: u32 = 0xBF81_0000;

    /// SOP2 `op sdst, ssrc0, ssrc1`.
    const fn sop2(op: u8, sdst: u8, ssrc0: u8, ssrc1: u8) -> u32 {
        0x8000_0000
            | (op as u32 & 0x7F) << 23
            | (sdst as u32 & 0x7F) << 16
            | (ssrc1 as u32) << 8
            | ssrc0 as u32
    }

    /// SOPC `op ssrc0, ssrc1`.
    const fn sopc(op: u8, ssrc0: u8, ssrc1: u8) -> u32 {
        0xBF00_0000 | (op as u32 & 0x7F) << 16 | (ssrc1 as u32) << 8 | ssrc0 as u32
    }

    /// SOPP `op simm16` (signed branch offset in 32-bit words from PC+4).
    const fn sopp(op: u8, simm16: i16) -> u32 {
        0xBF80_0000 | (op as u32 & 0x7F) << 16 | (simm16 as u16) as u32
    }

    /// VOP3 `op dst, src0, src1, src2`.
    const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
        [
            0xD400_0000 | (op as u32 & 0x3FF) << 16 | vdst as u32,
            src0 as u32 & 0x1FF | (src1 as u32 & 0x1FF) << 9 | (src2 as u32 & 0x1FF) << 18,
        ]
    }

    /// SOP1 `s_mov_b32 sdst, src0`.
    const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
        0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
    }

    /// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0` (soffset = null).
    const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
        [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), 125 << 25]
    }

    /// VOP1 `op vdst, src0` (`src0`: 0..105 = SGPR, 256..511 = VGPR).
    const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
        0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
    }

    /// MUBUF `buffer_store_dword vdata, off, s[srsrc:srsrc+3], 0 offset:byte_off`.
    const fn buffer_store_dword(vdata: u8, srsrc: u8, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | 0x1C << 18 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8,
        ]
    }

    /// MTBUF `op vdata, off, s[srsrc:srsrc+3], 0 format:format` (at byte 0).
    const fn mtbuf(op: u8, vdata: u8, srsrc: u8, format: u8) -> [u32; 2] {
        [
            0x3A << 26 | (format as u32 & 0x7F) << 19 | (op as u32 & 7) << 16,
            0x80 << 24 | (op as u32 >> 3 & 1) << 21 | (srsrc as u32 >> 2 & 0x1F) << 16 | (vdata as u32) << 8,
        ]
    }

    const fn sgpr(n: u8) -> u16 {
        n as u16
    }

    const fn vgpr(n: u8) -> u16 {
        256 + n as u16
    }

    /// MUBUF `op vdata, vaddr, s[srsrc:srsrc+3], 0 [idxen] offset:byte_off`
    /// (soffset the inline constant 0).
    const fn mubuf(op: u8, vdata: u8, vaddr: u8, srsrc: u8, idxen: bool, byte_off: u16) -> [u32; 2] {
        [
            0x38 << 26 | (op as u32 >> 7 & 1) << 25 | (op as u32 & 0x7F) << 18 | (idxen as u32) << 13 | (byte_off as u32 & 0xFFF),
            0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdata as u32) << 8 | vaddr as u32,
        ]
    }

    /// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], s<soffset>`.
    const fn s_load_dwordx4_at(dst: u8, base: u8, soffset: u8) -> [u32; 2] {
        [0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1), (soffset as u32) << 25]
    }

    /// VOP2 `op vdst, src0, vsrc1` (`src0`: 0..105 = SGPR, 256..511 = VGPR).
    const fn vop2(op: u8, vdst: u8, src0: u16, vsrc1: u8) -> u32 {
        (op as u32) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
    }

    /// A one-thread console compute program: 4 dwords of root constants in
    /// `s0..s3` (copied to `v1..v4`), the descriptor of a raw buffer from a
    /// table (user data `s4`) in `s[8:11]`; runs `body`, then stores `v0` to
    /// byte 0 of the buffer. Translated, and validated where `dxil.dll` is.
    fn build_valu_cs(body: &[u32]) -> HostShader {
        build_cs(body, false)
    }

    /// [`build_valu_cs`], with `heap` the view heap's address in `s6` (a
    /// `ResourceHeap` parameter; the body sets `s7`), for descriptors the
    /// body picks from it.
    fn build_cs(body: &[u32], heap: bool) -> HostShader {
        build_cs_full(body, heap, test_cs_io([1, 1, 1]), false, false, None, (|_| {}, |_| {}))
    }

    /// [`build_cs`] with assertion hooks on tracked [`resource::Resources`]
    /// and [`lower::Lowered`].
    fn build_cs_checked(
        body: &[u32],
        heap: bool,
        check_res: impl FnOnce(&resource::Resources),
        check_lowered: impl FnOnce(&lower::Lowered),
    ) -> HostShader {
        build_cs_full(body, heap, test_cs_io([1, 1, 1]), false, false, None, (check_res, check_lowered))
    }

    /// [`build_cs`] for `threads`, a wave64 program with `wave64`; `emitted`: through
    /// [`super::super::emit`] (its retries included, such as taking per-lane branches
    /// wave-wide), else lowered once.
    fn build_cs_with(body: &[u32], heap: bool, threads: [u32; 3], wave64: bool, emitted: bool) -> HostShader {
        build_cs_full(body, heap, test_cs_io(threads), wave64, emitted, None, (|_| {}, |_| {}))
    }

    fn build_cs_with_table_entry(
        body: &[u32],
        heap: bool,
        extra_uav: Option<u32>,
        check: impl FnOnce(&lower::Lowered),
    ) -> HostShader {
        build_cs_full(body, heap, test_cs_io([1, 1, 1]), false, false, extra_uav, (|_| {}, check))
    }

    // A barrier can order global memory without using LDS. Only fixtures
    // accessing shared memory should request it in COMPUTE_PGM_RSRC2.
    fn test_cs_io(threads: [u32; 3]) -> ComputeIo {
        ComputeIo { rsrc2: 5 << 1, threads } // user SGPRs s0..s4
    }

    fn build_cs_full(
        body: &[u32],
        heap: bool,
        compute: ComputeIo,
        wave64: bool,
        emitted: bool,
        extra_uav: Option<u32>,
        checks: (impl FnOnce(&resource::Resources), impl FnOnce(&lower::Lowered)),
    ) -> HostShader {
        let mut words = vec![s_mov_b32(5, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(8, 4));
        for i in 0..4u8 {
            words.push(vop1(0x001, i + 1, sgpr(i)));
        }
        words.extend_from_slice(body);
        words.extend_from_slice(&buffer_store_dword(0, 8, 0));
        words.push(S_ENDPGM);
        let mut native = NativeProgram {
            stage: HwStage::Cs,
            wave64,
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
            io: StageIo::Cs(compute),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        if let Some(table_offset_dwords) = extra_uav {
            native.used.push(UsedResource { table_offset_dwords, ..native.used[0] });
        }
        if heap {
            native.layout.push(RootParam {
                root: RootType::ResourceHeap,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 6,
                slot: 2,
            });
            native.io = StageIo::Cs(ComputeIo {
                rsrc2: (compute.rsrc2 & !(0x1f << 1)) | (8 << 1), // user SGPRs s0..s7
                ..compute
            });
        }
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        (checks.0)(&res);
        let io = io::raise(&p, &native).expect("io::raise");
        if emitted {
            let c = crate::dxbc::Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
            let shader = super::super::emit(&c, &native, &p, &st, &io, &res).expect("emit");
            if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
                let mut copy = shader.dxil.clone();
                v.validate(&mut copy).expect("DXIL validation failed");
            }
            return shader;
        }
        let l = lower::lower(&lower::Parts {
            native: &native,
            p: &p,
            st: &st,
            io: &io,
            res: &res,
            inputs: Vec::new(),
            outputs: Vec::new(),
            prims: Vec::new(),
            mesh_stride: 0,
        })
        .expect("lower");
        (checks.1)(&l);
        let shader = HostShader {
            stage: HwStage::Cs,
            dxil: l.dxil,
            user_data: l.user_data,
            static_samplers: Vec::new(),
            samplers: l.samplers,
            root_cbvs: l.root_cbvs,
            root_srvs: l.root_srvs,
            root_uavs: l.root_uavs,
            root_indexed_views: res.root_indexed_views.clone(),
            half_views: l.half_views,
            half_accesses: l.half_accesses,
            lds_meetings: l.lds_meetings,
            constant_reads: l.constant_reads,
            slot_views: l.slot_views,
        };
        if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
        shader
    }

    /// Stores `v1` to the buffer, then reads it back into `v0` with the
    /// tbuffer load `op` in buffer format `format`.
    fn tbuffer_load_of_v1(op: u8, format: u8) -> HostShader {
        let mut body = buffer_store_dword(1, 8, 0).to_vec();
        body.extend(mtbuf(op, 0, 8, format));
        build_valu_cs(&body)
    }

    #[test]
    fn scalar_uint_table_uav_emits_integer_load_and_full_mask_store() {
        use super::super::by_hash::{Lowering, enter_lowering};

        let _lowering = enter_lowering(Lowering {
            uint_buffer: Some((4, 480)),
            ..Lowering::default()
        });
        for (dword, format, ty) in [(480, 0x105, "i32"), (484, 0x409, "f32")] {
            let mut body = vec![vop1(0x001, 5, 128)]; // element 0
            let mut descriptor = s_load_dwordx4(12, 4);
            descriptor[1] |= dword * 4;
            body.extend(descriptor);
            body.extend(mubuf(0x07, 1, 5, 12, true, 0));
            body.extend(mubuf(0x00, 0, 5, 12, true, 0));
            // Put the next descriptor inside the same declared UAV range; it is not the UINT view.
            build_cs_with_table_entry(&body, false, Some(480), |lowered| {
                assert_eq!(
                    lowered.typed_buffer_accesses,
                    [
                        (format!("dx.op.bufferStore.{ty}"), [0x100a, format], Some(15)),
                        (format!("dx.op.bufferLoad.{ty}"), [0x100a, format], None),
                    ],
                    "table dword {dword}"
                );
            });
        }
    }

    /// One GPU test at a time (several at once on WARP have hung or
    /// crashed the test process in cool_fox's runs).
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn device(warp: bool) -> Result<Host, String> {
        let err = |e: windows::core::Error| e.message().to_string();
        // SAFETY: plain D3D12/DXGI calls with valid out pointers.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(err)?;
            let mut device: Option<ID3D12Device> = None;
            if warp {
                let adapter: IDXGIAdapter = factory.EnumWarpAdapter().map_err(err)?;
                D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).map_err(err)?;
            } else {
                D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).map_err(err)?;
                if let Some(made) = &device
                    && let Ok(adapter) = factory.EnumAdapterByLuid::<IDXGIAdapter1>(made.GetAdapterLuid())
                    && let Ok(desc) = adapter.GetDesc1()
                    && (desc.Flags & 2 != 0 || (desc.VendorId == 0x1414 && desc.DeviceId == 0x8c))
                {
                    return Err("the default device is the software adapter".to_owned());
                }
            }
            let device = device.ok_or("no device")?;
            let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
            device
                .CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, (&raw mut sm).cast(), size_of_val(&sm) as u32)
                .map_err(err)?;
            if sm.HighestShaderModel.0 < D3D_SHADER_MODEL_6_6.0 {
                return Err(format!("SM {:#x} only", sm.HighestShaderModel.0));
            }
            Ok(Host { device })
        }
    }

    fn buffer(device: &ID3D12Device, bytes: u64, heap: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: if heap == D3D12_HEAP_TYPE_DEFAULT {
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
            } else {
                D3D12_RESOURCE_FLAG_NONE
            },
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        // SAFETY: valid descriptions and out pointer.
        unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r) }
            .expect("CreateCommittedResource");
        r.expect("a buffer")
    }

    fn transition(r: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // SAFETY: a borrowed pointer the barrier never releases.
                    pResource: unsafe { std::mem::transmute_copy(r) },
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: from,
                    StateAfter: to,
                }),
            },
        }
    }

    /// What the view heap holds besides the raw view of the buffer at slot
    /// 0: at `slot`, a view of `format` (`view` says which), and the host's
    /// table of strides by slot ([`super::super::SLOT_STRIDES`]) its
    /// `stride` there.
    #[derive(Clone, Copy)]
    struct Typed {
        slot: u32,
        format: DXGI_FORMAT,
        stride: u32,
        view: TestView,
    }

    /// The view at [`Typed::slot`].
    #[derive(Clone, Copy)]
    enum TestView {
        Store,
        Read([u32; 2]),
        Texture { width: u32, levels: u16 },
    }

    /// Runs `shader` once per case (the case in its root constants) on
    /// `host`; the dword it stores, per case. The table's list (t252), the
    /// shifts (t253) and every other root view the translation declares
    /// read zeros (the table's descriptor is the raw view at heap slot 0),
    /// but the table of strides, which holds `typed`'s.
    fn run(host: &Host, shader: &HostShader, cases: &[[u32; 4]], typed: Option<Typed>) -> Result<Vec<u32>, String> {
        run_and_read(host, shader, cases, typed, 1)
    }

    pub(in crate::emit) fn wave_hosts(width: u32) -> Vec<(String, Host)> {
        let mut hosts = Vec::new();
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory2(Default::default()).unwrap();
            for index in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(index) else { break };
                let desc = adapter.GetDesc1().unwrap();
                if desc.Flags & 2 != 0 {
                    continue;
                }
                let mut device: Option<ID3D12Device> = None;
                if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
                    continue;
                }
                let device = device.unwrap();
                let mut caps = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
                if device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS1,
                        (&raw mut caps).cast(),
                        size_of_val(&caps) as u32,
                    )
                    .is_err()
                    || !caps.WaveOps.as_bool()
                    || !(caps.WaveLaneCountMin..=caps.WaveLaneCountMax).contains(&width)
                {
                    continue;
                }
                let end = desc
                    .Description
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(desc.Description.len());
                hosts.push((String::from_utf16_lossy(&desc.Description[..end]), Host { device }));
            }
        }
        hosts
    }

    pub(in crate::emit) fn run_words(
        host: &Host,
        shader: &HostShader,
        case: [u32; 4],
        words: usize,
    ) -> Result<Vec<u32>, String> {
        run_and_read(host, shader, &[case], None, words)
    }

    fn run_and_read(
        host: &Host,
        shader: &HostShader,
        cases: &[[u32; 4]],
        typed: Option<Typed>,
        words: usize,
    ) -> Result<Vec<u32>, String> {
        assert!((1..=1024).contains(&words));
        let bytes = 4 * words as u64;
        let (root, pso) = host.compute_pipeline(shader)?;
        let device = &host.device;
        let n = cases.len() as u64;
        // SAFETY: D3D12 calls on live objects with valid descriptions; the
        // list's resources outlive its execution (waited for below).
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .map_err(|e| e.to_string())?;
            let alloc: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(|e| e.to_string())?;
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .map_err(|e| e.to_string())?;
            let target = buffer(device, bytes.max(256), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            let zeros = buffer(device, 1 << 16, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
            let back = buffer(device, bytes * n.max(1), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 16,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| e.to_string())?;
            let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: words.max(64) as u32,
                        Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                        ..Default::default()
                    },
                },
            };
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let cpu = heap.GetCPUDescriptorHandleForHeapStart();
            device.CreateUnorderedAccessView(&target, None, Some(&uav), cpu);
            for k in 1..16 {
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + k * step };
                device.CreateUnorderedAccessView(&target, None, Some(&uav), at);
            }
            let strides = buffer(device, 1 << 16, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
            let mut p = std::ptr::null_mut();
            strides.Map(0, None, Some(&mut p)).map_err(|e| e.to_string())?;
            std::ptr::write_bytes(p.cast::<u8>(), 0, 1 << 16);
            let mut _source = Vec::new();
            if let Some(t) = typed {
                p.cast::<u32>().add(t.slot as usize).write(t.stride);
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + t.slot as usize * step };
                match t.view {
                    TestView::Texture { width, levels } => {
                        let desc = D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                            Width: u64::from(width),
                            Height: 1,
                            DepthOrArraySize: 1,
                            MipLevels: levels,
                            Format: t.format,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            ..Default::default()
                        };
                        let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                        let mut tex: Option<ID3D12Resource> = None;
                        device
                            .CreateCommittedResource(
                                &props,
                                D3D12_HEAP_FLAG_NONE,
                                &desc,
                                D3D12_RESOURCE_STATE_COPY_DEST,
                                None,
                                &mut tex,
                            )
                            .map_err(|e| e.to_string())?;
                        let tex = tex.ok_or("a texture")?;
                        for mip in 0..levels {
                            let width = (width >> mip).max(1);
                            let pitch = (4 * width).next_multiple_of(256);
                            let up = buffer(
                                device,
                                u64::from(pitch),
                                D3D12_HEAP_TYPE_UPLOAD,
                                D3D12_RESOURCE_STATE_GENERIC_READ,
                            );
                            let mut q = std::ptr::null_mut();
                            up.Map(0, None, Some(&mut q)).map_err(|e| e.to_string())?;
                            for x in 0..width {
                                q.cast::<f32>().add(x as usize).write(x as f32);
                            }
                            up.Unmap(0, None);
                            let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                Offset: 0,
                                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                    Format: t.format,
                                    Width: width,
                                    Height: 1,
                                    Depth: 1,
                                    RowPitch: pitch,
                                },
                            };
                            let src = D3D12_TEXTURE_COPY_LOCATION {
                                pResource: std::mem::transmute_copy(&up),
                                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                            };
                            let dst = D3D12_TEXTURE_COPY_LOCATION {
                                pResource: std::mem::transmute_copy(&tex),
                                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: mip.into() },
                            };
                            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                            _source.push(up);
                        }
                        list.ResourceBarrier(&[transition(
                            &tex,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        )]);
                        device.CreateShaderResourceView(&tex, None, at);
                        _source.push(tex);
                    }
                    TestView::Store => {
                        let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                            Format: t.format,
                            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                                Buffer: D3D12_BUFFER_UAV { FirstElement: 8, NumElements: 4, ..Default::default() },
                            },
                        };
                        device.CreateUnorderedAccessView(&target, None, Some(&view), at);
                    }
                    TestView::Read(words) => {
                        let b = buffer(device, 256, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
                        let mut q = std::ptr::null_mut();
                        b.Map(0, None, Some(&mut q)).map_err(|e| e.to_string())?;
                        std::ptr::write_bytes(q.cast::<u8>(), 0, 256);
                        std::ptr::copy_nonoverlapping(words.as_ptr(), q.cast::<u32>(), 2);
                        b.Unmap(0, None);
                        let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                            Format: t.format,
                            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                                Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: 4, ..Default::default() },
                            },
                        };
                        device.CreateShaderResourceView(&b, Some(&view), at);
                        _source.push(b);
                    }
                }
            }
            strides.Unmap(0, None);
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            // Root views after the user data, by slot then kind, as
            // `Host::root_signature_for` declares them.
            let mut views: Vec<(u8, u8)> = shader
                .root_cbvs
                .iter()
                .map(|&r| (r, 0))
                .chain(shader.root_srvs.iter().map(|&r| (r, 1)))
                .chain(shader.root_uavs.iter().map(|&r| (r, 2)))
                .collect();
            views.sort_unstable();
            views.dedup();
            let zero_va = zeros.GetGPUVirtualAddress();
            let mut scratch = Vec::new();
            for (k, &(slot, kind)) in views.iter().enumerate() {
                let param = 1 + k as u32;
                match kind {
                    0 => list.SetComputeRootConstantBufferView(param, zero_va),
                    1 if slot == super::super::SLOT_STRIDES => {
                        list.SetComputeRootShaderResourceView(param, strides.GetGPUVirtualAddress())
                    }
                    1 if slot == super::super::SLOT_MEMORY => {
                        let pages = buffer(device, 256, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
                        let mut data = std::ptr::null_mut();
                        pages.Map(0, None, Some(&mut data)).map_err(|e| e.to_string())?;
                        data.cast::<[u32; 2]>().write([1, 0]);
                        pages.Unmap(0, None);
                        list.SetComputeRootShaderResourceView(param, pages.GetGPUVirtualAddress());
                        scratch.push(pages);
                    }
                    1 => list.SetComputeRootShaderResourceView(param, zero_va),
                    _ => {
                        let b = buffer(device, 1 << 16, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                        list.SetComputeRootUnorderedAccessView(param, b.GetGPUVirtualAddress());
                        scratch.push(b);
                    }
                }
            }
            let dwords = shader.user_data_dwords().max(1) as usize;
            for (i, case) in cases.iter().enumerate() {
                let mut ud = vec![0u32; dwords];
                for u in &shader.user_data {
                    ud[u.index as usize] = match (u.root, u.slot) {
                        (RootType::Constants, 0) => case[u.dword as usize],
                        (RootType::Table, 1) | (RootType::ResourceHeap, 2) => 0,
                        (RootType::Other(crate::emit::USER_MEMORY_BASE), 0) => 0,
                        (RootType::Other(crate::emit::USER_ZERO), 0) => 0,
                        other => return Err(format!("unexpected user data {other:?}")),
                    };
                }
                list.SetComputeRoot32BitConstants(0, ud.len() as u32, ud.as_ptr().cast(), 0);
                list.Dispatch(1, 1, 1);
                list.ResourceBarrier(&[transition(
                    &target,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list.CopyBufferRegion(&back, bytes * i as u64, &target, 0, bytes);
                list.ResourceBarrier(&[transition(
                    &target,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )]);
            }
            list.Close().map_err(|e| e.to_string())?;
            queue.ExecuteCommandLists(&[Some(list.cast().map_err(|e| e.to_string())?)]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(|e| e.to_string())?;
            queue.Signal(&fence, 1).map_err(|e| e.to_string())?;
            let start = std::time::Instant::now();
            while fence.GetCompletedValue() < 1 {
                if let Err(e) = device.GetDeviceRemovedReason() {
                    return Err(format!("device removed: {e}"));
                }
                if start.elapsed().as_secs() > 60 {
                    return Err("the dispatches did not complete".to_owned());
                }
                std::thread::yield_now();
            }
            let mut p = std::ptr::null_mut();
            back.Map(0, None, Some(&mut p)).map_err(|e| e.to_string())?;
            let out = std::slice::from_raw_parts(p.cast::<u32>(), words * cases.len()).to_vec();
            back.Unmap(0, None);
            Ok(out)
        }
    }

    /// [`run`] on the hardware adapter and WARP (those there are), checking
    /// each result with `check(backend, case, result)`.
    fn run_cases(shader: &HostShader, cases: &[[u32; 4]], check: impl FnMut(&str, [u32; 4], u32)) {
        run_cases_with(shader, cases, None, check);
    }

    /// [`run_cases`] with a typed view in the heap ([`Typed`]).
    fn run_cases_with(
        shader: &HostShader,
        cases: &[[u32; 4]],
        typed: Option<Typed>,
        mut check: impl FnMut(&str, [u32; 4], u32),
    ) {
        let _one = super::super::host::GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut ran = 0;
        for (label, warp) in [("hardware", false), ("warp", true)] {
            let host = match device(warp) {
                Ok(host) => host,
                Err(e) => {
                    eprintln!("no SM 6.6 {label} device ({e}); skipped");
                    continue;
                }
            };
            let got = run(&host, shader, cases, typed).unwrap_or_else(|e| panic!("{label}: {e}"));
            for (case, got) in cases.iter().zip(got) {
                check(label, *case, got);
            }
            ran += 1;
        }
        assert!(ran > 0, "no SM 6.6 device");
    }

    /// Codes of the normalized formats sampled below: every code of up to
    /// 10 bits; for 16 bits a stride, the RX 6700 XT's division misses
    /// (257, 261, ...) and the ends.
    fn normalized_codes(bits: u32) -> Vec<u32> {
        if bits <= 10 {
            return (0..1 << bits).collect();
        }
        let edges = [1, 2, 3, 255, 256, 257, 261, 265, 269, 511, 512, 1000, 0x7FFF, 0x8000, 0x8001, 0xFFFE, 0xFFFF];
        (0..=0xFFFF).step_by(257).chain(edges).collect()
    }

    /// A normalized format's ends load as exactly 1.0 and -1.0, the signed
    /// formats' two lowest codes both -1.0.
    #[test]
    fn normalized_buffer_formats_load_their_ends_exactly() {
        // tbuffer_load_format_x; (format, dword stored, value loaded).
        let cases: &[(u8, u32, f32)] = &[
            (1, 0xFF, 1.0),   // 8_UNORM
            (7, 0xFFFF, 1.0), // 16_UNORM
            (2, 0x7F, 1.0),   // 8_SNORM: the top, the one above the lowest, the lowest
            (2, 0x81, -1.0),
            (2, 0x80, -1.0),
            (8, 0x7FFF, 1.0), // 16_SNORM
            (8, 0x8001, -1.0),
            (8, 0x8000, -1.0),
        ];
        for &(format, stored, want) in cases {
            let shader = tbuffer_load_of_v1(0, format);
            run_cases(&shader, &[[stored, 0, 0, 0]], |backend, _, got| {
                assert_eq!(got, want.to_bits(), "{backend}: format {format} of {stored:#x} = {got:#010x}, want {want}");
            });
        }
    }

    /// Every normalized code loads as the float nearest its exact quotient,
    /// as the console's buffer unit converts it, not as the host divides:
    /// unsigned and signed, 8, 10 (the x channel of 2_10_10_10) and 16
    /// bits, the signed formats' two lowest codes -1.0.
    #[test]
    fn normalized_buffer_formats_load_correctly_rounded_quotients() {
        // (format, bits, signed): 8_UNORM, 16_UNORM, 8_SNORM, 16_SNORM,
        // 2_10_10_10_UNORM and _SNORM.
        for (format, bits, signed) in [(1u8, 8u32, false), (7, 16, false), (2, 8, true), (8, 16, true), (50, 10, false), (51, 10, true)] {
            let shader = tbuffer_load_of_v1(0, format);
            let cases: Vec<[u32; 4]> = normalized_codes(bits).iter().map(|&a| [a, 0, 0, 0]).collect();
            run_cases(&shader, &cases, |backend, [a, ..], got| {
                // The magnitude's nearest quotient, its sign; the ends 1.0
                // and -1.0 (and the lowest code -1.0 too).
                let (m, d, negative) = if signed {
                    let top = (1i32 << (bits - 1)) - 1;
                    let s = (((a << (32 - bits)) as i32) >> (32 - bits)).max(-top);
                    (s.unsigned_abs(), top as u32, s < 0)
                } else {
                    (a, (1u32 << bits) - 1, false)
                };
                let q = if m == d { 1.0f32.to_bits() } else { super::nearest(m, d) };
                let want = if negative { q | 0x8000_0000 } else { q };
                let sign = if signed { "signed" } else { "unsigned" };
                assert_eq!(got, want, "{backend}: {bits}-bit {sign} normalized {a:#x} loads as {got:#010x}, want {want:#010x}");
            });
        }
    }

    /// A title truncates `x * (2^n - 1)` back to the code it stored (a
    /// material index read from a vertex colour's alpha, as
    /// `v_mul_legacy_f32` by 255.0 then `v_cvt_u32_f32`): every code comes
    /// back as itself, which a quotient one ulp low breaks.
    #[test]
    fn normalized_codes_truncate_back_to_themselves() {
        for (format, bits) in [(1u8, 8u32), (7, 16)] {
            let scale = (((1u32 << bits) - 1) as f32).to_bits();
            let mut body = buffer_store_dword(1, 8, 0).to_vec();
            body.extend(mtbuf(0, 0, 8, format));
            // v_mul_legacy_f32 v0, literal, v0; v_cvt_u32_f32 v0, v0.
            body.extend([0x07 << 25 | 0xFF, scale]);
            body.push(vop1(0x07, 0, vgpr(0)));
            let shader = build_valu_cs(&body);
            let cases: Vec<[u32; 4]> = normalized_codes(bits).iter().map(|&a| [a, 0, 0, 0]).collect();
            run_cases(&shader, &cases, |backend, [a, ..], got| {
                assert_eq!(got, a, "{backend}: {bits}-bit code {a} comes back as {got}");
            });
        }
    }

    /// f32 bit patterns for the f16 narrowing tests: a sweep over all of them, and per sign
    /// and exponent the mantissas at each bit edge (ties, the denormal and overflow edges).
    fn f16_cases() -> Vec<u32> {
        let mut xs: Vec<u32> = (0..=u32::MAX).step_by(65_521).collect();
        for sign in [0, 0x8000_0000] {
            for e in 0..=255u32 {
                for j in 0..23 {
                    for m in [1u32 << j, (1 << j) - 1, (1 << j) | 1, 3 << j, 0x7F_FFFF >> j, 0x7F_FFFF ^ (1 << j)] {
                        xs.push(sign | e << 23 | (m & 0x7F_FFFF));
                    }
                }
            }
        }
        xs
    }

    /// `LARP_F16_SHORT`: the short f16 narrowing (the default) gives the bits of the long
    /// form (`LARP_F16_SHORT=0`) on the hardware and WARP, for every class of f32 and both
    /// roundings: toward zero (`v_cvt_pkrtz_f16_f32`, two inputs a case) and to nearest even
    /// (`v_cvt_f16_f32` under MODE's default).
    #[test]
    fn f16_short_form_matches_the_long_form() {
        let xs = f16_cases();
        let pairs: Vec<[u32; 4]> = xs.chunks(2).map(|p| [p[0], *p.get(1).unwrap_or(&0), 0, 0]).collect();
        let singles: Vec<[u32; 4]> = xs.iter().map(|&x| [x, 0, 0, 0]).collect();
        let prev_native_f16 = lower::TEST_HOST_NATIVE_F16.replace(Some(false));
        // v_cvt_pkrtz_f16_f32 v0, v1, v2; v_cvt_f16_f32 v0, v1
        for (what, body, cases) in [
            ("toward zero", vop2(0x2F, 0, vgpr(1), 2), &pairs),
            ("to nearest even", vop1(0x0A, 0, vgpr(1)), &singles),
        ] {
            let was = lower::TEST_F16_SHORT.replace(Some(false));
            let long = build_valu_cs(&[body]);
            lower::TEST_F16_SHORT.set(Some(true));
            let short = build_valu_cs(&[body]);
            lower::TEST_F16_SHORT.set(was);
            assert_ne!(long.dxil, short.dxil, "{what}: the switch changes nothing");
            let mut want = std::collections::HashMap::new();
            run_cases(&long, cases, |backend, case, got| {
                want.insert((backend.to_owned(), case), got);
            });
            let (mut bad, mut mismatches, mut checked) = (Vec::new(), 0usize, 0usize);
            run_cases(&short, cases, |backend, case, got| {
                let w = want[&(backend.to_owned(), case)];
                checked += 1;
                if got != w {
                    mismatches += 1;
                }
                if got != w && bad.len() < 40 {
                    bad.push(format!("{backend}: {:#010x} {:#010x}: short {got:#010x}, long {w:#010x}", case[0], case[1]));
                }
            });
            assert_eq!(mismatches, 0, "{what}: {mismatches} mismatches:\n{}", bad.join("\n"));
            eprintln!("{what}: {} cases, {checked} results compared", cases.len());
        }
        lower::TEST_HOST_NATIVE_F16.set(prev_native_f16);
    }

    /// d16 data through a typed view the program picks from the view heap,
    /// as the face network keeps its tensors (`R16G16B16A16_UINT`): stored
    /// (`buffer_store_format_d16_xyzw` at element 0 of the unordered view at
    /// slot 1, then the memory read back raw) and loaded
    /// (`buffer_load_format_d16_xyzw` of the view at slot 2), each channel's
    /// 16 bits through a view of an integer format, unsigned or signed, as
    /// they are; through a float view (`R16G16B16A16_FLOAT`) halves, as
    /// before.
    #[test]
    fn d16_data_of_integer_views_picked_from_the_heap_keeps_its_bits() {
        use super::super::{VIEW_INTEGER, VIEW_SIGNED};
        // s7 = 0, the heap address's high half; v_mov_b32 v5, 0: element 0;
        // s[12:15] the descriptor at byte s3 of the view heap.
        let program = |access: [u32; 2], out: [u32; 2]| {
            let mut body = vec![s_mov_b32(7, 0x80), vop1(0x001, 5, 128)];
            body.extend(s_load_dwordx4_at(12, 6, 3));
            body.extend(access);
            body.extend(out);
            build_cs(&body, true)
        };
        // buffer_store_format_d16_xyzw v[1:2], v5, s[12:15] idxen, then
        // buffer_load_dword v0, off, s[8:11] offset:64 / 68.
        let store = mubuf(0x87, 1, 5, 12, true, 0);
        let stores = [mubuf(0x0C, 0, 0, 8, false, 64), mubuf(0x0C, 0, 0, 8, false, 68)];
        // buffer_load_format_d16_xyzw v[6:7], v5, s[12:15] idxen, then
        // v_mov_b32 v0, v6 / v7 (and once more, for two words).
        let load = mubuf(0x83, 6, 5, 12, true, 0);
        let loads = [6, 7].map(|r| [vop1(0x001, 0, vgpr(r)), vop1(0x001, 0, vgpr(r))]);
        // (format, the table's dword, two dwords of data)
        let views = [
            (DXGI_FORMAT_R16G16B16A16_UINT, 8 | VIEW_INTEGER, [0xBEEF_1234u32, 0x8001_7FFF]),
            (DXGI_FORMAT_R16G16B16A16_SINT, 8 | VIEW_INTEGER | VIEW_SIGNED, [0xBEEF_1234, 0x8001_7FFF]),
            (DXGI_FORMAT_R16G16B16A16_FLOAT, 8, [0x4000_3C00, 0x3555_C200]),
        ];
        let mut wrong = Vec::new();
        for (format, stride, data) in views {
            for k in 0..2 {
                for (what, slot, access, out, view) in [
                    ("stored", 1u32, store, stores[k], TestView::Store),
                    ("loaded", 2, load, loads[k], TestView::Read(data)),
                ] {
                    let typed = Typed { slot, format, stride, view };
                    let case = [data[0], data[1], 0, 32 * slot];
                    run_cases_with(&program(access, out), &[case], Some(typed), |backend, _, got| {
                        let want = data[k];
                        if got != want {
                            wrong.push(format!(
                                "{backend}: {format:?} ({stride:#x}), dword {k} {what}: {got:#010x}, want {want:#010x}"
                            ));
                        }
                    });
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn point_samples_on_a_texel_edge_read_the_texel_after_it() {
        use super::super::by_hash::{Lowering, set_test_lowering};

        struct Restore(Option<Lowering>);
        impl Drop for Restore {
            fn drop(&mut self) {
                set_test_lowering(self.0);
            }
        }
        let listed = Lowering { rounded_points: true, ..Lowering::default() };
        let _restore = Restore(set_test_lowering(Some(listed)));
        let typed = Typed {
            slot: 1,
            format: DXGI_FORMAT_R32_FLOAT,
            stride: 0,
            view: TestView::Texture { width: 80, levels: 3 },
        };
        let mut wrong = Vec::new();
        for (lz, lod, bias, min_mip, max_mip, mip) in [
            (false, 0.0f32, 0, 0, 2, 0),
            (false, 2.0, 0, 0, 2, 2),
            (false, 0.5, 0, 0, 2, 1),
            (false, 0.0, 512, 0, 2, 2),
            (false, 0.0, 0, 2, 2, 2),
            (false, 2.0, 0, 0, 1, 1),
            (false, 8.0, 0, 0, 12, 2),
            (true, 0.0, 0, 0, 2, 0),
            (true, 0.0, 512, 0, 2, 2),
            (true, 0.0, 0, 2, 2, 2),
        ] {
            let mut body = vec![s_mov_b32(7, 0x80)];
            body.extend([0x3D << 26 | 0x03 << 18 | 12 << 6 | 6 >> 1, 3 << 25]);
            let words = [(20, 0x92), (21, min_mip << 8 | max_mip << 20), (22, 1 << 26 | bias)];
            for (reg, word) in words {
                body.extend([s_mov_b32(reg, 0xFF), word]);
            }
            body.push(s_mov_b32(23, 0x80));
            let op: u32 = if lz { 0x27 } else { 0x24 };
            body.extend([0x3C << 26 | op << 18 | 0x108, 1 | 3 << 16 | 5 << 21]);
            let shader = build_cs_full(&body, true, test_cs_io([1, 1, 1]), false, true, None, (|_| {}, |_| {}));

            let width = (80 >> mip) as u32;
            let w = width as f32;
            let case = |u: f32| [u.to_bits(), 0.5f32.to_bits(), lod.to_bits(), 32];
            let below = [1024.0, 560.0, 480.0, 256.0];
            let cases: Vec<_> = (0..width)
                .map(|n| case(n as f32 * (1.0 / w)))
                .chain((1..width).flat_map(|n| below.map(|d| case((n as f32 - 1.0 / d) / w))))
                .collect();
            let name = if lz { "_lz" } else { "_l" };
            run_cases_with(&shader, &cases, Some(typed), |backend, [u, ..], got| {
                let u = f32::from_bits(u);
                let scaled = f64::from(u) * f64::from(width);
                let texel = ((scaled * 256.0).round_ties_even() / 256.0).floor() as f32;
                if got != texel.to_bits() {
                    let got = f32::from_bits(got);
                    wrong.push(format!(
                        "{backend}: image_sample{name} lod={lod} bias={bias}/256 \
                         range={min_mip}..{max_mip} mip={mip} u={u}: read {got}, expected {texel}"
                    ));
                }
            });
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    fn integer_median_words(signed: bool, sources: [u16; 3]) -> [u32; 2] {
        let opcode = if signed { 0x158 } else { 0x159 };
        let [a, b, c] = sources.map(u32::from);
        [0x35 << 26 | opcode << 16, a | b << 9 | c << 18]
    }

    #[test]
    fn integer_median_with_one_extreme_matches_the_median_of_three() {
        let cases = [
            [0, u32::MAX, 0x8000_0000, 0],
            [0x7fff_ffff, 0x8000_0000, 1, 0],
            [5, 5, 3, 0],
            [3, 5, 5, 0],
            [5, 3, 5, 0],
            [u32::MAX; 4],
        ];
        for signed in [false, true] {
            let (floor, ceiling) = if signed {
                (i32::MIN as u32, i32::MAX as u32)
            } else {
                (0, u32::MAX)
            };
            for wave64 in [false, true] {
                for (slot, literal) in [
                    (0, None),
                    (1, Some(11)),
                    (0, Some(floor)),
                    (1, Some(floor)),
                    (2, Some(floor)),
                    (0, Some(ceiling)),
                    (1, Some(ceiling)),
                    (2, Some(ceiling)),
                ] {
                    let mut sources = [vgpr(1), vgpr(2), vgpr(3)];
                    if literal.is_some() {
                        sources[slot] = 255;
                    }
                    let mut body = integer_median_words(signed, sources).to_vec();
                    body.extend(literal);
                    let shader = build_cs_with(&body, false, [1, 1, 1], wave64, false);
                    run_cases(&shader, &cases, |backend, [a, b, c, _], got| {
                        let mut values = [a, b, c];
                        if let Some(k) = literal {
                            values[slot] = k;
                        }
                        values.sort_by_key(|&v| if signed { i64::from(v as i32) } else { i64::from(v) });
                        assert_eq!(got, values[1], "{backend} signed={signed} sources={sources:?} wave64={wave64}");
                    });
                }
            }
        }
    }

    #[test]
    fn integer_median_folds_constant_bounds_in_every_position() {
        let cases = [0x8000_0000, u32::MAX, 0, 3, 4, 5, 0x7fff_ffff].map(|x| [x, 0, 0, 0]);
        let (x, four, minus_one) = (vgpr(1), 132, 193);
        for wave64 in [false, true] {
            for signed in [false, true] {
                for sources in [
                    [x, four, minus_one],
                    [x, minus_one, four],
                    [four, x, minus_one],
                    [minus_one, x, four],
                    [four, minus_one, x],
                    [minus_one, four, x],
                ] {
                    let body = integer_median_words(signed, sources);
                    let shader = build_cs_with(&body, false, [1, 1, 1], wave64, false);
                    run_cases(&shader, &cases, |backend, [value, ..], got| {
                        let want = if signed {
                            (value as i32).clamp(-1, 4) as u32
                        } else {
                            value.max(4)
                        };
                        assert_eq!(got, want, "{backend} signed={signed} sources={sources:?} wave64={wave64}");
                    });
                }
                for (sources, expected) in [
                    ([four, x, four], 4),
                    ([four, minus_one, four], 4),
                    ([four, minus_one, 128], if signed { 0 } else { 4 }),
                ] {
                    let body = integer_median_words(signed, sources);
                    let shader = build_cs_with(&body, false, [1, 1, 1], wave64, false);
                    run_cases(&shader, &cases, |backend, _, got| {
                        assert_eq!(got, expected, "{backend} signed={signed} sources={sources:?} wave64={wave64}");
                    });
                }
                let body = integer_median_words(signed, [x, 128, minus_one]);
                let shader = build_cs_with(&body, false, [1, 1, 1], wave64, false);
                run_cases(&shader, &cases, |backend, [value, ..], got| {
                    let expected = if signed { (value as i32).clamp(-1, 0) as u32 } else { value };
                    assert_eq!(got, expected, "{backend} signed={signed} wave64={wave64}");
                });
            }
        }
    }

    #[test]
    fn med3_ieee_observes_signaling_nan_order_and_ignores_omod() {
        let snan = 0x7F81_2345;
        let neg_snan = 0xFF82_3456;
        let neg_one = (-1.0f32).to_bits();
        let neg_two = (-2.0f32).to_bits();
        let (zero, quarter, half, one) = (0, 0.25f32.to_bits(), 0.5f32.to_bits(), 1.0f32.to_bits());
        let samples = [
            ([snan, neg_one, one, 0], [neg_one, neg_two], one),
            ([neg_one, snan, one, 0], [neg_one, neg_two], one),
            ([neg_one, one, snan, 0], [neg_one, neg_two], 0x7FC1_2345),
            ([neg_snan, neg_one, one, 0], [neg_one, neg_two], one),
            ([neg_one, neg_snan, one, 0], [neg_one, neg_two], one),
            ([neg_one, one, neg_snan, 0], [neg_one, neg_two], 0xFFC2_3456),
            ([neg_one, quarter, one, 0], [quarter, half], quarter),
            ([neg_one, zero, one, 0], [zero, zero], zero),
        ];
        let inputs = samples.map(|(input, _, _)| input);
        let [op, sources] = vop3(0x157, 0, vgpr(1), vgpr(2), vgpr(3));
        for (guest_wave, wave64) in [(32, false), (64, true)] {
            for (scale, omod) in [0, 1 << 27].into_iter().enumerate() {
                for ieee in [0, 1] {
                    let body = [0xBA80_0241, ieee, 0xBF80_0007, op, sources | omod];
                    let shader = build_cs_with(&body, false, [1, 1, 1], wave64, true);
                    run_cases(&shader, &inputs, |backend, input, actual| {
                        let &(_, off, on) = samples.iter().find(|(bits, _, _)| *bits == input).unwrap();
                        let expected = if ieee == 0 { off[scale] } else { on };
                        assert_eq!(
                            actual, expected,
                            "{backend} guest wave{guest_wave} MODE.IEEE={ieee} scale={} inputs {input:08x?}: got {actual:08x}, expected {expected:08x}",
                            1 << scale,
                        );
                    });
                }
            }
        }
    }

    #[test]
    fn med3_ieee_follows_sgpr_mode_writes() {
        let one = 1.0f32.to_bits();
        let neg_one = (-1.0f32).to_bits();
        let snan = 0x7F81_2345;
        let neg_snan = 0xFF82_3456;
        let samples = [
            ([snan, neg_one, one, 0], neg_one),
            ([snan, neg_one, one, 1], one),
            ([snan, neg_one, one, 0], neg_one),
            ([snan, neg_one, one, 2], neg_one),
            ([snan, neg_one, one, 3], one),
            ([neg_one, one, neg_snan, 0], neg_one),
            ([neg_one, one, neg_snan, 1], 0xFFC2_3456),
        ];
        let inputs = samples.map(|(input, _)| input);
        let [med3, sources] = vop3(0x157, 0, vgpr(1), vgpr(2), vgpr(3));
        let write_ieee = 0xB983_0241;
        let wait = 0xBF80_0007;
        let arithmetic = [write_ieee, wait, med3, sources];
        let read_ieee = [write_ieee, wait, 0xB906_0241, vop1(0x001, 0, sgpr(6))];
        for (guest_wave, wave64) in [(32, false), (64, true)] {
            let build = |body: &[u32]| build_cs_with(body, false, [1, 1, 1], wave64, true);
            run_cases(&build(&arithmetic), &inputs, |backend, input, actual| {
                let &(_, expected) = samples.iter().find(|(bits, _)| *bits == input).unwrap();
                assert_eq!(
                    actual, expected,
                    "{backend} guest wave{guest_wave} MED3 inputs {input:08x?}: got {actual:08x}, expected {expected:08x}",
                );
            });
            run_cases(&build(&read_ieee), &inputs, |backend, input, actual| {
                assert_eq!(
                    actual,
                    input[3] & 1,
                    "{backend} guest wave{guest_wave} MODE.IEEE read after writing s3={:08x}",
                    input[3],
                );
            });
        }
    }

    mod lds_meet_all_tests {
        /// Restores the previous `LARP_LDS_MEET_ALL` test override on drop.
        struct ResetMeetAll(Option<bool>);
        impl Drop for ResetMeetAll {
            fn drop(&mut self) {
                crate::emit::lower::set_test_lds_meet_all(self.0);
            }
        }

        /// The test seam drives `lds_meet_all_enabled`, so translation tests can force the flag
        /// on or off without touching the process environment (its `OnceLock` reads the env once).
        #[test]
        fn test_seam_overrides_enabled() {
            let prev = crate::emit::lower::set_test_lds_meet_all(Some(true));
            let _guard = ResetMeetAll(prev);
            assert!(crate::emit::lower::lds_meet_all_enabled());
            crate::emit::lower::set_test_lds_meet_all(Some(false));
            assert!(!crate::emit::lower::lds_meet_all_enabled());
        }

        /// `LARP_LDS_MEET_ALL` changes translation output, so it must be in `SWITCHES`: that is
        /// what folds it into the shader-cache key (`shader_cache::build`) and the pipeline
        /// manifest (`translation_settings`). Without it, a warm cache serves DXIL translated
        /// under the other setting and toggling the flag does nothing until caches are cleared.
        #[test]
        fn in_switches_so_cache_key_covers_it() {
            assert!(
                crate::SWITCHES.contains(&"LARP_LDS_MEET_ALL"),
                "LARP_LDS_MEET_ALL must stay in SWITCHES or a warm cache serves stale DXIL when it is toggled",
            );
        }
    }

    const VCC_LO: u32 = 106;
    const EXEC_LO: u32 = 126;
    /// VOPC `v_cmp_eq_u32 vcc_lo, k, v0` (`k` an inline constant 0..=64; v0: the thread's id).
    const fn v_cmp_eq_v0(k: u32) -> u32 {
        0x7C00_0000 | 0xC2 << 17 | (128 + k)
    }
    /// SOP1 `s_and_saveexec_b32 s<sdst>, vcc_lo`.
    const fn s_and_saveexec_vcc(sdst: u32) -> u32 {
        0xBE80_0000 | sdst << 16 | 0x3C << 8 | VCC_LO
    }
    /// SOP2 `s_or_b32 exec_lo, exec_lo, s<s>`.
    const fn s_or_exec(s: u32) -> u32 {
        0x8000_0000 | 0x10 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO
    }
    /// SOPP `s_cbranch_execz` `skip` dwords ahead of the next instruction.
    const fn s_cbranch_execz(skip: u32) -> u32 {
        0xBF80_0000 | 8 << 16 | skip
    }

    /// SOPP `s_barrier`.
    const S_BARRIER: u32 = 0xBF8A_0000;
    /// SOP1 `s_and_saveexec_b64 s[sdst:sdst+1], vcc`.
    const fn s_and_saveexec_vcc64(sdst: u32) -> u32 {
        0xBE80_0000 | sdst << 16 | 0x24 << 8 | VCC_LO
    }
    /// SOP2 `s_or_b64 exec, exec, s[s:s+1]`.
    const fn s_or_exec64(s: u32) -> u32 {
        0x8000_0000 | 0x11 << 23 | EXEC_LO << 16 | s << 8 | EXEC_LO
    }

    /// The heap handles (`(sampler, nonuniform)`) that translating `body` (a wave64 program
    /// with `wave64`) in a group of `threads` as `emit` does makes, and how many branches it
    /// took wave-wide. `host_wave32`: on a host whose widest wave is 32 lanes.
    fn translated(body: &[u32], threads: u32, wave64: bool, host_wave32: bool) -> (Vec<(bool, bool)>, usize) {
        super::super::shader::HEAP_HANDLES.with(|h| h.borrow_mut().clear());
        super::super::WIDENED.set(0);
        let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
        build_cs_with(body, false, [threads, 1, 1], wave64, true);
        lower::TEST_HOST_WAVE32.set(was);
        let handles = super::super::shader::HEAP_HANDLES.with(|h| h.take());
        assert!(!handles.is_empty(), "no heap handle made");
        (handles, super::super::WIDENED.get())
    }

    /// [`translated`] for a wave32 program in a group of 32 threads.
    fn handles_of(body: &[u32]) -> (Vec<(bool, bool)>, usize) {
        translated(body, 32, false, false)
    }

    fn all_uniform(handles: &[(bool, bool)]) -> bool {
        handles.iter().all(|&(_, nonuniform)| !nonuniform)
    }

    fn all_non_uniform(handles: &[(bool, bool)]) -> bool {
        handles.iter().all(|&(_, nonuniform)| nonuniform)
    }

    /// A descriptor loaded again in a region that lanes skip on their own (`s_and_saveexec`
    /// of a per-lane compare, `s_cbranch_execz`), used after the join: a phi of two edges,
    /// the skip's and the region's.
    fn per_lane_skip() -> Vec<u32> {
        let mut body = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc(20), s_cbranch_execz(2)];
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        body.push(s_or_exec(20));
        body
    }

    /// [`per_lane_skip`] in wave64 form (`s_and_saveexec_b64`, `s_or_b64 exec`).
    fn per_lane_skip64() -> Vec<u32> {
        let mut body = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc64(20), s_cbranch_execz(2)];
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        body.push(s_or_exec64(20));
        body
    }

    /// [`per_lane_skip`]: the descriptor phi joins the skip's edge and the region's. On the
    /// console the region's scalar load runs once for the wave; the lowering asks for the skip
    /// to be the wave's, the retry takes that one branch wave-wide, and the joined descriptor
    /// is the wave's one, a uniform handle.
    #[test]
    fn a_descriptor_joined_from_two_edges_after_a_per_lane_skip_takes_the_skip_wave_wide() {
        let (handles, widened) = handles_of(&per_lane_skip());
        assert_eq!(widened, 1, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// Per-lane skips one inside the other, each loading the descriptor: both taken
    /// wave-wide, uniform.
    #[test]
    fn a_descriptor_joined_after_nested_per_lane_skips_takes_both_wave_wide() {
        let mut body = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc(20), s_cbranch_execz(8)];
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        body.extend([v_cmp_eq_v0(1), s_and_saveexec_vcc(21), s_cbranch_execz(2)]);
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        body.extend([s_or_exec(21), s_or_exec(20)]);
        let (handles, widened) = handles_of(&body);
        assert_eq!(widened, 2, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// A wave32 program on a wave32 host in a group of one wave: the console wave is the
    /// host's, the skip is taken wave-wide.
    #[test]
    fn a_wave32_join_on_a_wave32_host_takes_the_skip_wave_wide() {
        let (handles, widened) = translated(&per_lane_skip(), 32, false, true);
        assert_eq!(widened, 1, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// A wave64 program on a host of 64-lane waves in a group of one wave: the console wave is
    /// the host's, the skip is taken wave-wide.
    #[test]
    fn a_wave64_join_on_a_wave64_host_takes_the_skip_wave_wide() {
        let (handles, widened) = translated(&per_lane_skip64(), 64, true, false);
        assert_eq!(widened, 1, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// The same joins in groups of several console waves (four of 32 lanes, on either host;
    /// two of 64 on a wave64 host): each wave would take the skip on its own, so it is not
    /// taken wave-wide. Each lane keeps its own descriptor (non-uniform), nothing is asked of
    /// the retry, and the program is still translated.
    #[test]
    fn a_join_in_a_group_of_several_waves_falls_back_to_non_uniform() {
        for (body, threads, wave64, host_wave32) in [
            (per_lane_skip(), 128, false, true),
            (per_lane_skip(), 128, false, false),
            (per_lane_skip64(), 128, true, false),
        ] {
            let (handles, widened) = translated(&body, threads, wave64, host_wave32);
            let case = format!("{threads} threads, wave64 {wave64}, wave32 host {host_wave32}");
            assert_eq!(widened, 0, "{case}: {handles:?}");
            assert!(all_non_uniform(&handles), "{case}: {handles:?}");
        }
    }

    /// [`per_lane_skip`] with a group barrier (`s_barrier`) in the skipped region, in a group of
    /// four waves: taking the skip wave-wide would leave the barrier to the waves with a lane
    /// in the region, and the group would wait for the others forever. Not widened: each
    /// lane's own descriptor, non-uniform, and still a translation.
    #[test]
    fn a_join_after_a_skip_holding_a_group_barrier_in_several_waves_falls_back_to_non_uniform() {
        let mut body = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc(20), s_cbranch_execz(3)];
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        body.extend([S_BARRIER, s_or_exec(20)]);
        for host_wave32 in [true, false] {
            let (handles, widened) = translated(&body, 128, false, host_wave32);
            assert_eq!(widened, 0, "wave32 host {host_wave32}: {handles:?}");
            assert!(all_non_uniform(&handles), "wave32 host {host_wave32}: {handles:?}");
        }
    }

    /// A panic inside [`lower::with_split_joins`] (caught, as a compile worker does) leaves the
    /// setting it found: the next program on the thread is widened again, and inside an outer
    /// `with_split_joins` it stays per-lane.
    #[test]
    fn a_panic_inside_with_split_joins_restores_the_setting_before() {
        let caught = std::panic::catch_unwind(|| lower::with_split_joins(|| panic!("a lowering that panics")));
        assert!(caught.is_err());
        let (handles, widened) = handles_of(&per_lane_skip());
        assert_eq!(widened, 1, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
        lower::with_split_joins(|| {
            let caught = std::panic::catch_unwind(|| lower::with_split_joins(|| panic!("a lowering that panics")));
            assert!(caught.is_err());
            let (handles, widened) = handles_of(&per_lane_skip());
            assert_eq!(widened, 0, "{handles:?}");
            assert!(all_non_uniform(&handles), "{handles:?}");
        });
    }

    /// A console mesh program of one wave of 32 lanes with a raw buffer view in its table (user
    /// data 0, so `s8` after the 8 system SGPRs: [`HwStage::user_sgpr`]): `s[12:15]` holds the
    /// view's descriptor, the lane's number is in `v0`, then `body` runs and every lane stores
    /// `v0` through `s[12:15]`. It exports nothing. Translated as `emit` does, and validated
    /// where `dxil.dll` is. The heap handles it made.
    fn mesh_handles_of(body: &[u32]) -> Vec<(bool, bool)> {
        let shader = mesh_emit(body, 32);
        assert_eq!(super::super::WIDENED.get(), 0, "a mesh program is not widened");
        let _ = shader;
        let handles = super::super::shader::HEAP_HANDLES.with(|h| h.take());
        assert!(!handles.is_empty(), "no heap handle made");
        handles
    }

    /// The mesh program of [`mesh_handles_of`] with a console group of `threads`, translated
    /// as `emit` does and validated where `dxil.dll` is.
    fn mesh_emit(body: &[u32], threads: u32) -> HostShader {
        let mut words = vec![s_mov_b32(9, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(12, 8));
        // v_mbcnt_lo_u32_b32 v0, -1, 0
        words.extend([0xD765_0000, 193 | 128 << 9]);
        words.extend_from_slice(body);
        words.extend_from_slice(&buffer_store_dword(0, 12, 0));
        words.push(S_ENDPGM);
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
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 0,
                slot: 0,
            }],
            io: StageIo::Ms(crate::native::MeshIo {
                outputs: Vec::new(),
                clip_cntl: 0,
                threads,
                max_vertices: 3,
                max_primitives: 1,
                topology: 2,
                lds_bytes: 0,
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        let c = crate::dxbc::Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
        super::super::shader::HEAP_HANDLES.with(|h| h.borrow_mut().clear());
        super::super::WIDENED.set(0);
        let shader = super::super::emit(&c, &native, &p, &st, &io, &res).expect("emit");
        assert_eq!(shader.stage, HwStage::Ms);
        if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
        shader
    }

    /// The host group a mesh program is declared with (PSV0).
    fn declared_threads(dxil: &[u8]) -> Option<u32> {
        let c = crate::dxbc::Container::parse(dxil).expect("container");
        let psv = c.part(crate::dxbc::FourCC::PSV0).expect("PSV0").data;
        crate::dxbc::u32_at(psv, 4 + 36).ok()
    }

    /// Mesh programs in passes (`lower::mesh_group_of`): on an NVIDIA host of 32-lane waves,
    /// [`mesh_emit`] with a console group of 128 is declared with 32 threads by default, each
    /// running 4 passes, and validates; `LARP_MESH_GROUP=0` gives the form with 128 threads. A
    /// console group of 32 keeps its form. On a host of 64-lane waves, and on a host of 32-lane
    /// waves that is not NVIDIA's, the default is the form of `LARP_MESH_GROUP=0`, byte for byte.
    #[test]
    fn a_mesh_group_of_128_runs_in_passes_of_32_host_threads() {
        let was = (
            lower::TEST_HOST_WAVE32.replace(Some(true)),
            lower::TEST_MESH_GROUP.replace(None),
            lower::TEST_HOST_NVIDIA.replace(Some(true)),
        );
        let grouped = mesh_emit(&[], 128).dxil;
        assert_eq!(declared_threads(&grouped), Some(32));
        let plain32 = mesh_emit(&[], 32).dxil;
        lower::TEST_MESH_GROUP.set(Some(false));
        let off = mesh_emit(&[], 128).dxil;
        assert_eq!(declared_threads(&off), Some(128));
        assert_ne!(grouped, off);
        // a console group of 32: not more threads than the host group
        assert_eq!(mesh_emit(&[], 32).dxil, plain32);
        // a host of 64-lane waves: as with the switch off
        lower::TEST_HOST_WAVE32.set(Some(false));
        let wide_off = mesh_emit(&[], 128).dxil;
        lower::TEST_MESH_GROUP.set(None);
        let wide = mesh_emit(&[], 128).dxil;
        assert_eq!(wide, wide_off);
        assert_eq!(declared_threads(&wide), Some(128));
        // a host of 32-lane waves that is not NVIDIA's: as with the switch off
        lower::TEST_HOST_WAVE32.set(Some(true));
        lower::TEST_HOST_NVIDIA.set(Some(false));
        let other = mesh_emit(&[], 128).dxil;
        lower::TEST_MESH_GROUP.set(Some(false));
        assert_eq!(mesh_emit(&[], 128).dxil, other);
        assert_eq!(declared_threads(&other), Some(128));
        lower::TEST_HOST_WAVE32.set(was.0);
        lower::TEST_MESH_GROUP.set(was.1);
        lower::TEST_HOST_NVIDIA.set(was.2);
    }

    /// The hoist (`LARP_SHADER_OPT` bit 128, `bitcode::hoist`) leaves a program that writes
    /// memory as it is: [`mesh_emit`] (console group 128 on an NVIDIA host of 32-lane waves, in
    /// passes) stores to a buffer, and its translation is byte for byte the same with the bit
    /// and without; a program not in passes is the same with it or without too. (What it moves
    /// in a program that writes nothing: `bitcode::hoist`'s tests.)
    #[test]
    fn hoisting_leaves_a_program_that_writes_memory_and_one_not_in_passes_as_they_are() {
        use super::super::TEST_SHADER_OPT;
        use super::super::bitcode::opt::{ALL, HOIST};
        let was = (
            lower::TEST_HOST_WAVE32.replace(Some(true)),
            lower::TEST_MESH_GROUP.replace(None),
            lower::TEST_HOST_NVIDIA.replace(Some(true)),
            TEST_SHADER_OPT.replace(Some(ALL)),
        );
        let with_bit = mesh_emit(&[], 128).dxil;
        assert_eq!(declared_threads(&with_bit), Some(32));
        TEST_SHADER_OPT.set(Some(ALL & !HOIST));
        assert_eq!(mesh_emit(&[], 128).dxil, with_bit, "a program that stores was hoisted");
        // not in passes: the bit does nothing
        lower::TEST_MESH_GROUP.set(Some(false));
        let plain = mesh_emit(&[], 128).dxil;
        TEST_SHADER_OPT.set(Some(ALL));
        assert_eq!(mesh_emit(&[], 128).dxil, plain);
        lower::TEST_HOST_WAVE32.set(was.0);
        lower::TEST_MESH_GROUP.set(was.1);
        lower::TEST_HOST_NVIDIA.set(was.2);
        TEST_SHADER_OPT.set(was.3);
    }

    /// A console mesh program of `threads` lanes (waves of 64 lanes with `wave64`) that
    /// numbers its lanes with `v_mbcnt_lo/hi_u32_b32 v0, -1, ...` and exports `v0` as its
    /// position and as its primitive's indices, translated as `emit` does on a host whose
    /// widest wave is 32 lanes (`host_wave32`) or 64, and validated where `dxil.dll` is.
    /// Whether the translation folded it to one wave of 32 (`Shader::try_fold_mesh_wave32`).
    fn mesh_export_folds(threads: u32, wave64: bool, host_wave32: bool) -> bool {
        // v_mbcnt_lo_u32_b32 v0, -1, 0
        let mut words = vec![0xD765_0000, 193 | 128 << 9];
        if wave64 {
            // v_mbcnt_hi_u32_b32 v0, -1, v0
            words.extend([0xD766_0000, 193 | 256 << 9]);
        }
        // exp pos0 v0, v0, v0, v0 done; exp prim v0 done
        let exp = |target: u32, en: u32| [0xF800_0000 | 1 << 11 | target << 4 | en, 0];
        words.extend(exp(12, 0xF));
        words.extend(exp(20, 0x1));
        words.push(S_ENDPGM);
        let native = NativeProgram {
            stage: HwStage::Ms,
            wave64,
            vgprs: 8,
            layout: Vec::new(),
            used: Vec::new(),
            io: StageIo::Ms(crate::native::MeshIo {
                outputs: Vec::new(),
                clip_cntl: 0,
                threads,
                max_vertices: threads,
                max_primitives: threads,
                topology: 2,
                lds_bytes: 0,
            }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
        let folds_before = super::super::shader::MESH_FOLDS.get();
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))
            .expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        let c = crate::dxbc::Container {
            digest: [0; 16],
            version: (0, 0),
            size: 0,
            parts: Vec::new(),
            raw: &[],
        };
        let shader = super::super::emit(&c, &native, &p, &st, &io, &res);
        lower::TEST_HOST_WAVE32.set(was);
        let shader = shader.expect("emit");
        assert_eq!(shader.stage, HwStage::Ms);
        if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
        super::super::shader::MESH_FOLDS.get() > folds_before
    }

    /// A 128-lane console mesh program goes through `emit` into the fold on waves of 32, for
    /// console waves of 32 and of 64 (both arms of the `v_mbcnt` shortcut), and stays as it
    /// is on waves of 64; a group of one host wave has nothing to fold.
    #[test]
    fn a_console_mesh_program_of_128_lanes_folds_through_emit_on_waves_of_32() {
        for wave64 in [false, true] {
            assert!(mesh_export_folds(128, wave64, true), "wave64 {wave64}, host wave32");
            assert!(!mesh_export_folds(128, wave64, false), "wave64 {wave64}, host wave64");
        }
        assert!(!mesh_export_folds(32, false, true), "one host wave");
    }

    /// [`per_lane_skip`] in a mesh program (the descriptor `s[12:15]`, loaded again in the
    /// region from the table at `s[8:9]`): only compute programs take a skip wave-wide, so each
    /// lane keeps its own descriptor (non-uniform) and the mesh program still translates.
    #[test]
    fn a_descriptor_joined_after_a_per_lane_skip_in_a_mesh_program_is_non_uniform() {
        let mut body = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc(20), s_cbranch_execz(2)];
        body.extend_from_slice(&s_load_dwordx4(12, 8));
        body.push(s_or_exec(20));
        let handles = mesh_handles_of(&body);
        assert!(all_non_uniform(&handles), "{handles:?}");
    }

    /// The control for [`a_descriptor_joined_after_a_per_lane_skip_in_a_mesh_program_is_non_uniform`]:
    /// the same mesh program without the skip makes a uniform handle.
    #[test]
    fn a_descriptor_loaded_once_in_a_mesh_program_is_uniform() {
        let handles = mesh_handles_of(&[]);
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// A wave64 program on a wave32 host, in a group of one console wave and of two: each
    /// console wave is two host waves, and such programs go through the forms of their own
    /// (`emit_forms`), so the skip is not taken wave-wide. Each lane keeps its own descriptor
    /// (non-uniform), nothing is asked of the retry, and the program is still translated.
    #[test]
    fn a_wave64_join_split_across_wave32_halves_falls_back_to_non_uniform() {
        for threads in [64, 128] {
            let (handles, widened) = translated(&per_lane_skip64(), threads, true, true);
            assert_eq!(widened, 0, "{threads} threads: {handles:?}");
            assert!(all_non_uniform(&handles), "{threads} threads: {handles:?}");
        }
    }

    /// [`per_lane_skip`] where the skip is not taken wave-wide (the form after the retry
    /// failed): each lane's own descriptor, a non-uniform handle, and still a translation.
    #[test]
    fn a_descriptor_joined_after_a_skip_left_per_lane_falls_back_to_non_uniform() {
        let (handles, widened) = lower::with_split_joins(|| handles_of(&per_lane_skip()));
        assert_eq!(widened, 0, "{handles:?}");
        assert!(all_non_uniform(&handles), "{handles:?}");
    }

    /// The same join after a branch on SCC of a scalar compare: the whole wave goes one way;
    /// uniform, nothing asked.
    #[test]
    fn a_descriptor_joined_after_a_scalar_branch_stays_uniform() {
        let mut body = vec![
            // s_cmp_eq_u32 s0, 0
            0xBF00_0000 | 0x06 << 16 | 128 << 8,
            // s_cbranch_scc0 over the load
            0xBF80_0000 | 4 << 16 | 2,
        ];
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        let (handles, widened) = handles_of(&body);
        assert_eq!(widened, 0, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// [`per_lane_skip`] with another scalar the region writes (`s12`) read past the join: with
    /// the skip the wave's, every lane holds the wave's `s12` as on the console; uniform.
    #[test]
    fn a_descriptor_joined_beside_another_escaping_scalar_is_uniform_once_the_skip_is_the_waves() {
        let mut body = vec![s_mov_b32(12, 128), v_cmp_eq_v0(0), s_and_saveexec_vcc(20), s_cbranch_execz(3)];
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        body.extend([s_mov_b32(12, 133), s_or_exec(20), vop1(0x001, 0, sgpr(12))]);
        let (handles, widened) = handles_of(&body);
        assert_eq!(widened, 1, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// [`per_lane_skip`] taken by `s_cbranch_execnz` (the region runs only when no lane is left
    /// in the mask): wave-wide too, uniform.
    #[test]
    fn a_descriptor_joined_after_an_execnz_skip_is_uniform_once_the_skip_is_the_waves() {
        let mut body = vec![v_cmp_eq_v0(0), s_and_saveexec_vcc(20), 0xBF80_0000 | 9 << 16 | 2];
        body.extend_from_slice(&s_load_dwordx4(8, 4));
        body.push(s_or_exec(20));
        let (handles, widened) = handles_of(&body);
        assert_eq!(widened, 1, "{handles:?}");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    /// A one-group console compute program of 32 threads (wave32) with two raw buffer views in
    /// its table, at table bytes 0 and 32 (`s4` the table, `s0..s3` root constants): `s[8:11]`
    /// holds the first view's descriptor, then `body` runs. Translated as `emit` does, and
    /// validated where `dxil.dll` is.
    fn build_two_view_cs(body: &[u32]) -> HostShader {
        let mut words = vec![s_mov_b32(5, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(8, 4));
        words.extend_from_slice(body);
        words.push(S_ENDPGM);
        let used = |at: u32| UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: at,
            lower_bound: at / 8,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        };
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: false,
            vgprs: 8,
            layout: vec![
                RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
                RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
            ],
            used: vec![used(0), used(8)],
            io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [32, 1, 1] }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        };
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, &native).expect("io::raise");
        // (as `emit` translates it, its retries included)
        let c = crate::dxbc::Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
        let shader = super::super::emit(&c, &native, &p, &st, &io, &res).expect("emit");
        if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
        shader
    }

    /// A device as [`device`] makes it, with the debug layer and GPU-based validation on when
    /// `LARP_TEST_GBV` is set: then an error if either cannot be turned on or the device has no
    /// info queue (no debug layer on it), rather than a device without them.
    fn checked_device(warp: bool) -> Result<Host, String> {
        let gbv = std::env::var_os("LARP_TEST_GBV").is_some();
        if gbv {
            // SAFETY: a plain D3D12 call with a valid out pointer, before any device is made.
            unsafe {
                let mut debug: Option<ID3D12Debug1> = None;
                D3D12GetDebugInterface(&mut debug)
                    .map_err(|e| format!("LARP_TEST_GBV: no debug interface: {}", e.message()))?;
                let d = debug.ok_or("LARP_TEST_GBV: no ID3D12Debug1 for GPU-based validation")?;
                d.EnableDebugLayer();
                d.SetEnableGPUBasedValidation(true);
            }
        }
        let host = device(warp)?;
        if gbv {
            host.device
                .cast::<ID3D12InfoQueue>()
                .map_err(|e| format!("LARP_TEST_GBV: the device has no info queue: {}", e.message()))?;
        }
        Ok(host)
    }

    /// Forgets the debug layer's stored messages on `host`'s device.
    fn clear_debug_messages(host: &Host) {
        if let Ok(queue) = host.device.cast::<ID3D12InfoQueue>() {
            // SAFETY: a plain call on a live info queue.
            unsafe { queue.ClearStoredMessages() };
        }
    }

    /// The debug layer's stored messages on `host`'s device (none without it), each with its
    /// severity (`D3D12_MESSAGE_SEVERITY`: 0 corruption, 1 error, 2 warning, 3 info, 4 message).
    /// An error if the device has no info queue (no debug layer).
    fn debug_messages(host: &Host) -> Result<Vec<(i32, String)>, String> {
        let queue = host.device.cast::<ID3D12InfoQueue>().map_err(|e| format!("no info queue: {}", e.message()))?;
        let mut out = Vec::new();
        // SAFETY: the message is read into a buffer of the length the queue reports.
        unsafe {
            for i in 0..queue.GetNumStoredMessages() {
                let mut len = 0usize;
                let _ = queue.GetMessage(i, None, &mut len);
                let mut buffer = vec![0u64; len.div_ceil(8)];
                let m = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if queue.GetMessage(i, Some(m), &mut len).is_ok() {
                    let m = &*m;
                    let b = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength.saturating_sub(1));
                    out.push((m.Severity.0, String::from_utf8_lossy(b).into_owned()));
                }
            }
        }
        Ok(out)
    }

    /// Runs `shader` (from [`build_two_view_cs`]) as one group of 32 threads on `host`, the
    /// table's first view the raw buffer view of bytes 0..256 of a buffer (heap slot 0), the
    /// second that of bytes 256..512 (slot 1); the table's list (t252) names them. The buffer's
    /// 128 dwords after the run.
    fn run_two_views(host: &Host, shader: &HostShader) -> Result<Vec<u32>, String> {
        let (root, pso) = host.compute_pipeline(shader)?;
        let device = &host.device;
        // SAFETY: D3D12 calls on live objects with valid descriptions; the list's resources
        // outlive its execution (waited for below).
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .map_err(|e| e.to_string())?;
            let alloc: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(|e| e.to_string())?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).map_err(|e| e.to_string())?;
            let target = buffer(device, 512, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
            let zeros = buffer(device, 1 << 16, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
            let back = buffer(device, 512, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 2,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| e.to_string())?;
            // (the root signature indexes the sampler heap too: one must be bound)
            let samplers: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| e.to_string())?;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let cpu = heap.GetCPUDescriptorHandleForHeapStart();
            for k in 0..2u64 {
                let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV {
                            FirstElement: 64 * k,
                            NumElements: 64,
                            Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                            ..Default::default()
                        },
                    },
                };
                let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + k as usize * step };
                device.CreateUnorderedAccessView(&target, None, Some(&uav), at);
            }
            // the table's list: the descriptor at table byte b is the view at the slot in dword b / 32
            let lists = buffer(device, 256, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
            let mut p = std::ptr::null_mut();
            lists.Map(0, None, Some(&mut p)).map_err(|e| e.to_string())?;
            std::ptr::write_bytes(p.cast::<u8>(), 0, 256);
            p.cast::<u32>().add(1).write(1);
            lists.Unmap(0, None);
            list.SetDescriptorHeaps(&[Some(heap.clone()), Some(samplers.clone())]);
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            let mut views: Vec<(u8, u8)> = shader
                .root_cbvs
                .iter()
                .map(|&r| (r, 0))
                .chain(shader.root_srvs.iter().map(|&r| (r, 1)))
                .chain(shader.root_uavs.iter().map(|&r| (r, 2)))
                .collect();
            views.sort_unstable();
            views.dedup();
            let zero_va = zeros.GetGPUVirtualAddress();
            let mut scratch = Vec::new();
            for (k, &(slot, kind)) in views.iter().enumerate() {
                let param = 1 + k as u32;
                match kind {
                    0 => list.SetComputeRootConstantBufferView(param, zero_va),
                    1 if slot == super::super::SLOT_TABLES => list.SetComputeRootShaderResourceView(param, lists.GetGPUVirtualAddress()),
                    1 => list.SetComputeRootShaderResourceView(param, zero_va),
                    _ => {
                        let b = buffer(device, 1 << 16, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
                        list.SetComputeRootUnorderedAccessView(param, b.GetGPUVirtualAddress());
                        scratch.push(b);
                    }
                }
            }
            let dwords = shader.user_data_dwords().max(1) as usize;
            let mut ud = vec![0u32; dwords];
            for u in &shader.user_data {
                ud[u.index as usize] = match (u.root, u.slot) {
                    (RootType::Constants, 0) | (RootType::Table, 1) => 0,
                    (RootType::Other(crate::emit::USER_ZERO), 0) => 0,
                    other => return Err(format!("unexpected user data {other:?}")),
                };
            }
            list.SetComputeRoot32BitConstants(0, ud.len() as u32, ud.as_ptr().cast(), 0);
            list.Dispatch(1, 1, 1);
            list.ResourceBarrier(&[transition(&target, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.CopyBufferRegion(&back, 0, &target, 0, 512);
            list.Close().map_err(|e| e.to_string())?;
            queue.ExecuteCommandLists(&[Some(list.cast().map_err(|e| e.to_string())?)]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(|e| e.to_string())?;
            queue.Signal(&fence, 1).map_err(|e| e.to_string())?;
            let start = std::time::Instant::now();
            while fence.GetCompletedValue() < 1 {
                if let Err(e) = device.GetDeviceRemovedReason() {
                    return Err(format!("device removed: {e}"));
                }
                if start.elapsed().as_secs() > 60 {
                    return Err("the dispatch did not complete".to_owned());
                }
                std::thread::yield_now();
            }
            let mut p = std::ptr::null_mut();
            back.Map(0, None, Some(&mut p)).map_err(|e| e.to_string())?;
            let out = std::slice::from_raw_parts(p.cast::<u32>(), 128).to_vec();
            back.Unmap(0, None);
            Ok(out)
        }
    }

    /// Lanes 0..7 of a wave of 32 load the table's second descriptor in a region the others
    /// skip (`s_and_saveexec` of `v_cmp_gt_u32 8, v0`, `s_cbranch_execz`), and after the join
    /// every lane stores 1 at byte `4 * (lane + 1)` through `s[8:11]`. On the console the
    /// region's scalar load runs once for the wave, so every lane stores through the second
    /// view. Per backend (hardware, WARP): the view each lane stored through. With
    /// `LARP_TEST_GBV` (the debug layer and GPU-based validation) the hardware backend must run
    /// and the debug layer must report no corruption, error or warning; WARP may refuse the
    /// console's wave size.
    #[test]
    fn lanes_that_skipped_a_region_store_through_the_descriptor_it_loaded() {
        let gbv = std::env::var_os("LARP_TEST_GBV").is_some();
        const VCC_LO: u32 = 106;
        const EXEC_LO: u32 = 126;
        let body = [
            // v_cmp_gt_u32 vcc_lo, 8, v0
            0x7C00_0000 | 0xC4 << 17 | (128 + 8),
            // s_mov_b32 s13, 32
            s_mov_b32(13, 128 + 32),
            // s_and_saveexec_b32 s20, vcc_lo
            0xBE80_0000 | 20 << 16 | 0x3C << 8 | VCC_LO,
            // s_cbranch_execz over the load
            0xBF80_0000 | 8 << 16 | 2,
            // s_load_dwordx4 s[8:11], s[4:5], s13 (the table's second descriptor)
            s_load_dwordx4_at(8, 4, 13)[0],
            s_load_dwordx4_at(8, 4, 13)[1],
            // s_or_b32 exec_lo, exec_lo, s20
            0x8000_0000 | 0x10 << 23 | EXEC_LO << 16 | 20 << 8 | EXEC_LO,
            // v_lshlrev_b32 v1, 2, v0; v_add_nc_u32 v1, 4, v1; v_mov_b32 v2, 1
            0x1A << 25 | 1 << 17 | (128 + 2), // (vsrc1 v0: 0 in bits 9..17)
            0x25 << 25 | 1 << 17 | 1 << 9 | (128 + 4),
            vop1(0x001, 2, 128 + 1),
            // buffer_store_dword v2, v1, s[8:11], 0 offen
            0x38 << 26 | 0x1C << 18 | 1 << 12,
            0x80 << 24 | (8 >> 2) << 16 | 2 << 8 | 1,
        ];
        let shader = build_two_view_cs(&body);
        let mut wrong = Vec::new();
        let mut ran = Vec::new();
        let mut skipped = Vec::new();
        for (backend, warp) in [("hardware", false), ("WARP", true)] {
            let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
            let host = match checked_device(warp) {
                Ok(host) => host,
                Err(e) => {
                    eprintln!("{backend}: no device: {e}");
                    skipped.push(format!("{backend}: no device: {e}"));
                    continue;
                }
            };
            // (what the debug layer said of making the device, such as CheckFeatureSupport being
            // superseded under the Agility SDK, is not this program's)
            clear_debug_messages(&host);
            // (WARP's waves are not of 32 lanes: a pipeline that keeps the console's wave of 32
            // is refused there)
            if let Err(e) = host.compute_pipeline(&shader) {
                eprintln!("{backend}: no pipeline: {e}");
                skipped.push(format!("{backend}: no pipeline: {e}"));
                continue;
            }
            let got = run_two_views(&host, &shader);
            let messages = match debug_messages(&host) {
                Ok(messages) => messages,
                Err(e) if gbv => panic!("{backend}: LARP_TEST_GBV: {e}"),
                Err(_) => Vec::new(),
            };
            for (severity, m) in messages {
                eprintln!("{backend} debug layer ({severity}): {m}");
                if gbv && severity <= 2 {
                    wrong.push(format!("{backend}: debug layer message of severity {severity}: {m}"));
                }
            }
            ran.push(backend);
            let words = match got {
                Ok(words) => words,
                Err(e) => panic!("{backend}: {e}"),
            };
            let by: Vec<char> = (0..32)
                .map(|lane| match (words[lane + 1], words[64 + lane + 1]) {
                    (0, 1) => 'B',
                    (1, 0) => 'A',
                    (0, 0) => '-',
                    _ => '?',
                })
                .collect();
            let by: String = by.into_iter().collect();
            eprintln!("{backend}: lanes 0..31 stored through {by}");
            if by != "B".repeat(32) {
                wrong.push(format!("{backend}: a lane that skipped the region stored through another view: {by}"));
            }
        }
        if gbv {
            assert!(ran.contains(&"hardware"), "LARP_TEST_GBV: the hardware backend did not run ({})", skipped.join("; "));
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// MUBUF `buffer_atomic_add` (0x32) or `buffer_atomic_cmpswap` (0x31)
    /// `vdata, vaddr, s[srsrc:srsrc+3], 0 [idxen]`, returning the memory's
    /// value with `glc`.
    const fn buffer_atomic(op: u8, vdata: u8, vaddr: u8, srsrc: u8, idxen: bool, glc: bool) -> [u32; 2] {
        let [w0, w1] = mubuf(op, vdata, vaddr, srsrc, idxen, 0);
        [w0 | (glc as u32) << 14, w1]
    }

    /// A buffer atomic (`op`) through a view picked from the heap, at
    /// element 1 of the slot in root constant 3, or at byte 0 of the
    /// table's raw view (`heap` false): the `dx.op` calls and handles it
    /// emits.
    fn atomic_ops(op: u8, heap: bool) -> Vec<String> {
        // s7 = 0 (the heap's high dword), v5 = 1 (the element), v0 = 7, v1 = 3.
        let mut body = vec![s_mov_b32(7, 0x80), vop1(0x001, 5, 129), vop1(0x001, 0, 135), vop1(0x001, 1, 131)];
        let srsrc = if heap {
            body.extend(s_load_dwordx4_at(12, 6, 3));
            12
        } else {
            8
        };
        body.extend(buffer_atomic(op, 0, 5, srsrc, heap, true));
        let (_, ops) = super::super::shader::recording(|| build_cs(&body, heap));
        ops
    }

    fn after<'a>(ops: &'a [String], handle: &str) -> Vec<&'a str> {
        let at = ops.iter().position(|o| o == handle).unwrap_or_else(|| panic!("no {handle} in {ops:?}"));
        ops[at + 1..].iter().map(String::as_str).collect()
    }

    /// An atomic through a view the program picks from the heap is a typed
    /// one at the element where the host's table marks the slot's view as
    /// one of a 32-bit integer format (a typed view on the host, unsigned
    /// or signed as the table says), raw
    /// elsewhere; one through the table's view stays raw alone.
    #[test]
    fn heap_atomics_go_typed_through_integer_views_and_raw_elsewhere() {
        for (op, name) in [(0x32, "atomicBinOp.i32"), (0x31, "atomicCompareExchange.i32")] {
            let ops = atomic_ops(op, true);
            for handle in ["handle 0x100a 0x105", "handle 0x100a 0x104"] {
                let typed = after(&ops, handle);
                assert_eq!(typed.iter().find(|o| o.starts_with("atomic")), Some(&name), "{handle}: {ops:?}");
            }
            assert_eq!(ops.iter().filter(|o| *o == name).count(), 3, "two typed and a raw {name}: {ops:?}");
            assert!(ops.iter().any(|o| o == "handle 0x100b 0x0"), "the raw handle: {ops:?}");

            let ops = atomic_ops(op, false);
            assert!(!ops.iter().any(|o| o.starts_with("handle 0x100a")), "no typed handle: {ops:?}");
            assert_eq!(ops.iter().filter(|o| *o == name).count(), 1, "{ops:?}");
        }
    }

    #[test]
    fn scoped_reachability_witness() {
        let plain: Vec<u32> = Vec::new();
        let skip32 = per_lane_skip();
        let skip64 = per_lane_skip64();
        // `v_mbcnt_lo_u32_b32 v1, -1, 0`: crosses 32-lane halves so wave64>32 on a
        // wave32 host enters split-wave lowering and calls `own_bits::find`.
        let cross_half = [0xD765_0001u32, 193 | (128 << 9)];
        let mut saw_own_positive = false;
        for wave64 in [false, true] {
            let skip = if wave64 { &skip64 } else { &skip32 };
            let bodies: [(&str, &[u32]); 3] = [
                ("plain", &plain),
                ("per_lane_skip", skip),
                ("cross_half", &cross_half),
            ];
            for threads in [32u32, 64, 128] {
                for host_wave32 in [false, true] {
                    for (label, body) in bodies {
                        super::super::own_bits::FIND_HITS.set(0);
                        super::super::alike::FIND_HITS.set(0);
                        lower::rayquery::SYNTHETIC_HITS.set(0);
                        let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
                        let _ = build_cs_with(body, false, [threads, 1, 1], wave64, true);
                        lower::TEST_HOST_WAVE32.set(was);

                        let program = NativeProgram {
                            stage: HwStage::Cs,
                            wave64,
                            vgprs: 8,
                            layout: Vec::new(),
                            used: Vec::new(),
                            io: StageIo::Cs(ComputeIo { rsrc2: 0, threads: [threads, 1, 1] }),
                            code: Vec::new(),
                        };
                        let gate13 = super::super::by_hash::tag13_gate(&program, host_wave32);
                        let own_hits = super::super::own_bits::FIND_HITS.get();
                        let alike_hits = super::super::alike::FIND_HITS.get();
                        let syn_hits = lower::rayquery::SYNTHETIC_HITS.get();
                        assert!(
                            own_hits == 0 || gate13,
                            "own_bits ran without tag 13 gate ({label}, wave64={wave64}, threads={threads}, host32={host_wave32})"
                        );
                        if own_hits > 0 {
                            saw_own_positive = true;
                        }
                        assert_eq!(alike_hits, 0, "alike ran for unlisted shader");
                        assert_eq!(syn_hits, 0, "synthetic ran for unlisted shader");
                    }
                }
            }
        }
        assert!(saw_own_positive, "expected at least one wave64>32 on wave32-host case to run own_bits::find");
    }

    fn dot4_i8_reference(a: u32, b: u32, acc: u32) -> u32 {
        let byte = |x: u32, i: u32| i32::from((x >> (8 * i)) as u8 as i8);
        (0..4).fold(acc as i32, |s, i| s.wrapping_add(byte(a, i) * byte(b, i))) as u32
    }

    #[test]
    fn integer_dot4_adds_signed_byte_products_with_wraparound() {
        let dot4c = build_valu_cs(&[vop1(0x001, 0, vgpr(3)), 0x1A00_0501]);
        let dot4 = build_valu_cs(&[0xCC16_4000, 0x1C0E_0501]);
        let swapped = build_valu_cs(&[0xCC16_5000, 0x0C0E_0501]);
        let low_twice = build_valu_cs(&[0xCC16_4000, 0x0C0E_0501]);
        let cases: &[[u32; 4]] = &[
            [0x0102_0304, 0x0506_0708, 10, 0],
            [0x80FF_7F01, 0x80FF_7F01, 0, 0],
            [0x7F7F_7F7F, 0x7F7F_7F7F, 0x7FFF_FFFF, 0],
            [0x8080_8080, 0x7F7F_7F7F, 5, 0],
            [0x12F3_C47A, 0xE5D6_0B91, 0xFFFF_FF00, 0],
            [0x8080_8080, 0x8080_8080, 0, 0],
            [0x8080_8080, 0x8080_8080, 0x7FFF_FFFF, 0],
            [0x8000_0080, 0x80FF_8001, 0xFFFF_0000, 0],
        ];
        let shaders: [(&str, &HostShader, fn(u32) -> u32); 4] = [
            ("v_dot4c_i32_i8", &dot4c, |b| b),
            ("v_dot4_i32_i8", &dot4, |b| b),
            ("v_dot4_i32_i8 swapped", &swapped, |b| b.rotate_left(16)),
            ("v_dot4_i32_i8 low twice", &low_twice, |b| b & 0xFFFF | b << 16),
        ];
        for (label, shader, src1) in shaders {
            run_cases(shader, cases, |backend, [a, b, acc, _], got| {
                let want = dot4_i8_reference(a, src1(b), acc);
                assert_eq!(
                    got, want,
                    "{backend}: {label}({a:#010x}, {b:#010x}, {acc:#010x}) = {got:#010x}, want {want:#010x}",
                );
            });
        }
    }

    #[test]
    fn f16_narrowing_to_nearest_even_matches_its_model_on_the_gpu() {
        let mut inputs = vec![
            0x0000_0000, 0x0000_0001, 0x007F_FFFF, 0x0080_0000, 0x3300_0000, 0x3300_0001,
            0x3380_0000, 0x387F_E000, 0x387F_F000, 0x3880_0000, 0x3F80_0000, 0x477F_E000,
            0x477F_EFFF, 0x477F_F000, 0x4780_0000, 0x7F7F_FFFF, 0x7F80_0000, 0x7F80_0001,
            0x7FC0_0000, 0x7FBF_E000, 0x7FFF_FFFF, 0x7FA0_2000,
        ];
        for h in (0u32..0x7C00).step_by(37).chain([0x3FF, 0x400, 0x7BFF]) {
            let v = if h < 0x400 {
                (h as f32 * 2f32.powi(-24)).to_bits()
            } else {
                (h & 0x3FF | 0x400) << 13 & 0x7F_FFFF | ((h >> 10) + 112) << 23
            };
            let tie = ((f32::from_bits(v) as f64 + 2f64.powi(((h >> 10).max(1) as i32) - 26)) as f32).to_bits();
            for b in [v, tie] {
                inputs.extend([b.wrapping_sub(1), b, b + 1]);
            }
        }
        let inputs: Vec<u32> = inputs.iter().flat_map(|&x| [x, x | 0x8000_0000]).collect();
        let cases: Vec<[u32; 4]> = inputs.iter().map(|&x| [x, 0, 0, 0]).collect();
        let prev_native = lower::TEST_HOST_NATIVE_F16.replace(Some(false));
        let prev_short = lower::TEST_F16_SHORT.replace(Some(true));
        let shader = build_valu_cs(&[vop1(0x0A, 0, vgpr(1))]);
        lower::TEST_F16_SHORT.set(prev_short);
        lower::TEST_HOST_NATIVE_F16.set(prev_native);
        let mut wrong = Vec::new();
        run_cases(&shader, &cases, |label, [x, ..], got| {
            let want = crate::emit::lower::f16_bits_rne_model(x, false);
            if got & 0xFFFF != want && wrong.len() < 20 {
                wrong.push(format!("{label}: {x:#010x} -> {:#06x}, want {want:#06x}", got & 0xFFFF));
            }
        });
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn global_float_atomic_batch_preserves_bits_and_shrinks_cfg() {
        let build = |separate: bool, wave64: bool| {
            let mut body = Vec::new();
            for off in [4, 8, 12, 16] {
                body.extend(buffer_store_dword(3, 8, off));
            }
            body.push(sopp(10, 0));
            for (op, off, src) in [(63, 4, 4), (64, 8, 4), (63, 12, 4), (64, 16, 4), (64, 12, 3)] {
                if separate {
                    body.push(vop1(0x001, 4, sgpr(3)));
                }
                body.extend([(0x37 << 26) | (op << 18) | (2 << 14) | off, (125 << 16) | (src << 8) | 1]);
            }
            let mut counts = (0, 0);
            let (shader, ops) = super::super::shader::recording(|| {
                build_cs_full(
                    &body,
                    false,
                    test_cs_io([1, 1, 1]),
                    wave64,
                    false,
                    None,
                    (|_| {}, |l| counts = l.blocks_and_phis),
                )
            });
            let sites = ops.iter().filter(|op| *op == "atomicCompareExchange.i32").count();
            assert_eq!(sites, if separate { 5 } else { 1 });
            (shader, counts)
        };
        let values = [
            0, 0x80000000, 0x40400000, 0xc0000000, 0x7f800000,
            0xff800000, 1, 0x80000001, 0x7fc01234, 0xff801234,
        ];
        let cases: Vec<_> = values
            .into_iter()
            .flat_map(|a| values.into_iter().map(move |b| [0, 0, a, b]))
            .collect();
        let _one = super::super::host::GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for wave64 in [false, true] {
            let (single, before) = build(true, wave64);
            let (batch, after) = build(false, wave64);
            assert!(after.0 < before.0 && after.1 < before.1, "{before:?} -> {after:?}");
            let mut ran = 0;
            for (label, warp) in [("hardware", false), ("warp", true)] {
                let Ok(host) = device(warp) else { continue };
                let expected = run_and_read(&host, &single, &cases, None, 5).expect("single");
                let actual = run_and_read(&host, &batch, &cases, None, 5).expect("batch");
                for ((case, a), b) in cases
                    .iter()
                    .zip(expected.chunks_exact(5))
                    .zip(actual.chunks_exact(5))
                {
                    assert_eq!(&a[1..], &b[1..], "{label} {case:x?}");
                    if case[2..] == [0x40400000, 0xc0000000] {
                        assert_eq!(&b[1..], &[case[3], case[2], case[2], case[2]]);
                    }
                }
                ran += 1;
            }
            assert!(ran > 0, "no SM 6.6 device");
        }
    }

    #[test]
    fn p4_4_wave64_readfirstlane_cached_ballot_exec_halves() {
        let _gpu_lock = super::super::host::GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let sop1 = |op: u32, sdst: u8, src0: u8| -> u32 {
            0xBE80_0000 | (u32::from(sdst) << 16) | (op << 8) | u32::from(src0)
        };
        let vopc = |op: u32, vsrc1: u8, src0: u16| -> u32 {
            0x7C00_0000 | (op << 17) | (u32::from(vsrc1) << 9) | (u32::from(src0) & 0x1FF)
        };
        let body = |cmp: u32| -> Vec<u32> {
            vec![
                vopc(cmp, 0, 0),
                s_and_saveexec_vcc64(20),
                sop1(0x10, 23, 106),
                vop1(0x002, 22, vgpr(0)),
                sop1(0x04, 126, 20),
                sop2(0x1E, 23, 23, 128 + 8),
                sop2(0x10, 22, 22, 23),
                vop1(0x001, 0, sgpr(22)),
            ]
        };
        struct ResetWave32(Option<bool>);
        impl Drop for ResetWave32 {
            fn drop(&mut self) {
                lower::TEST_HOST_WAVE32.set(self.0);
            }
        }
        let _wave_reset = ResetWave32(lower::TEST_HOST_WAVE32.replace(Some(true)));
        let ge = super::super::shader::recording(|| {
            build_cs_with(&body(0xC3), false, [64, 1, 1], true, false)
        })
        .0;
        let lt = super::super::shader::recording(|| {
            build_cs_with(&body(0xC4), false, [64, 1, 1], true, false)
        })
        .0;
        let ge_cases = [[10u32, 0, 0, 0], [40, 0, 0, 0], [64, 0, 0, 0]];
        let ge_expected = [10u32 | (54 << 8), 40 | (24 << 8), 0];
        let lt_cases = [[20u32, 0, 0, 0], [0, 0, 0, 0], [64, 0, 0, 0]];
        let lt_expected = [20u32 << 8, 0, 64 << 8];
        let host = match device(false) {
            Ok(h) => h,
            Err(_) => return,
        };
        let mut opts1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        let supports_wave32 = unsafe {
            host.device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS1,
                    std::ptr::from_mut(&mut opts1).cast(),
                    std::mem::size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS1>() as u32,
                )
                .is_ok()
        } && opts1.WaveLaneCountMin <= 32
            && opts1.WaveLaneCountMax >= 32;
        if !supports_wave32 {
            return;
        }
        let got = run(&host, &ge, &ge_cases, None).expect("cached readfirstlane, s0 <= v0");
        assert_eq!(got, ge_expected, "cached-ballot readfirstlane, lanes s0..63");
        let got = run(&host, &lt, &lt_cases, None).expect("cached readfirstlane, s0 > v0");
        assert_eq!(got, lt_expected, "cached-ballot readfirstlane, lanes 0..s0");
    }

    #[test]
    fn entry_barrier_then_scalar_join_is_not_a_loop() {
        let words = [
            v_cmp_eq_v0(0),
            s_and_saveexec_vcc64(20),
            s_cbranch_execz(1),
            S_BARRIER,
            s_or_exec64(20),
            s_mov_b32(16, 129),
            v_cmp_eq_v0(32),
            s_and_saveexec_vcc64(20),
            s_cbranch_execz(1),
            s_mov_b32(16, 130),
            s_or_exec64(20),
            vop1(1, 0, 16),
        ];
        let code = words
            .iter()
            .copied()
            .chain([S_ENDPGM])
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let p = ir::build(&code, true, 8).unwrap();
        let mut rewritten = ir::reconverge_entry_barrier(&p).unwrap();
        let st = structure::structure(&rewritten).unwrap();
        let wide = lower::escaping_execz_branches(&rewritten, &st);
        assert_eq!(wide.len(), 1);
        assert!(!lower::unsafe_scalar_widening(&rewritten, &wide));
        let end = rewritten.blocks.iter_mut().find(|b| b.exit == ir::Exit::End).unwrap();
        end.exit = ir::Exit::Jump(0);
        assert!(lower::unsafe_scalar_widening(&rewritten, &wide));
        for wave32 in [true, false] {
            let was = lower::TEST_HOST_WAVE32.replace(Some(wave32));
            build_cs_with(&words, false, [128, 1, 1], true, true);
            lower::TEST_HOST_WAVE32.set(was);
        }
    }

    #[test]
    fn non_entry_scalar_join_cannot_widen_over_a_group_barrier() {
        let words = [
            s_mov_b32(16, 129),
            0xbf06_8000,
            0xbf84_0001,
            vop1(1, 2, 128),
            v_cmp_eq_v0(0),
            s_and_saveexec_vcc64(20),
            s_cbranch_execz(2),
            s_mov_b32(16, 130),
            S_BARRIER,
            s_or_exec64(20),
            vop1(1, 5, 16),
            S_ENDPGM,
        ];
        let native = NativeProgram {
            stage: HwStage::Cs,
            wave64: true,
            vgprs: 8,
            layout: vec![],
            used: vec![],
            io: StageIo::Cs(ComputeIo {
                threads: [128, 1, 1],
                rsrc2: 1 << 15,
            }),
            code: words.into_iter().flat_map(u32::to_le_bytes).collect(),
        };
        let p = ir::build(&native.code, true, 8).unwrap();
        assert!(ir::reconverge_entry_barrier(&p).is_none());
        let st = structure::structure(&p).unwrap();
        let wide = lower::escaping_execz_branches(&p, &st);
        assert_eq!(wide.len(), 1);
        assert!(!wide.contains(&0));
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
        let io = io::raise(&p, &native).unwrap();
        let c = crate::dxbc::Container {
            digest: [0; 16],
            version: (0, 0),
            size: 0,
            parts: Vec::new(),
            raw: &[],
        };
        for host_wave32 in [true, false] {
            let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
            let result = super::super::emit(&c, &native, &p, &st, &io, &res);
            lower::TEST_HOST_WAVE32.set(was);
            assert!(
                matches!(
                    result,
                    Err(crate::ShaderError::Unsupported {
                        what: "a wave-wide EXECZ branch can bypass a group barrier",
                        ..
                    })
                ),
                "host_wave32={host_wave32}: {:?}",
                result.err()
            );
        }
    }

    #[test]
    fn single_guard_scalar_and_barrier_preserve_both_wave_decisions() {
        let body = [
            s_mov_b32(16, 129),
            v_cmp_eq_v0(32),
            s_and_saveexec_vcc64(20),
            s_cbranch_execz(2),
            s_mov_b32(16, 130),
            S_BARRIER,
            s_or_exec64(20),
            vop1(1, 0, 16),
        ];
        for host_wave32 in [true, false] {
            let (_, widened) = translated(&body, 128, true, host_wave32);
            assert_eq!(widened, 2, "host_wave32={host_wave32}");
        }
    }

    #[test]
    fn execz_scalar_and_group_barrier_readback() {
        let _lock = super::super::host::GPU_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for width in [32, 64] {
            let hosts = wave_hosts(width);
            if hosts.is_empty() {
                eprintln!("EXECZ readback skipped: no D3D12 adapter supporting wave{width}");
                continue;
            }
            let previous = lower::TEST_HOST_WAVE32.replace(Some(width == 32));
            for (adapter, host) in hosts {
                for (selected, barrier) in [0, 32, 64, 255]
                    .into_iter()
                    .flat_map(|lane| [(lane, false), (lane, true)])
                {
                    let compare = if selected == 255 {
                        0x7d84_00c1
                    } else {
                        v_cmp_eq_v0(selected)
                    };
                    let mut words = vec![
                        s_mov_b32(16, 129),
                        compare,
                        s_and_saveexec_vcc64(20),
                        s_cbranch_execz(1 + u32::from(barrier)),
                        s_mov_b32(16, 130),
                    ];
                    if barrier {
                        words.push(S_BARRIER);
                    }
                    words.extend([s_or_exec64(20), vop1(1, 5, 16), 0x340c_0082]);
                    let mut store = mubuf(0x1c, 5, 6, 8, false, 4);
                    store[0] |= 1 << 12;
                    words.extend(store);
                    let shader = build_cs_with(&words, false, [128, 1, 1], true, true);
                    let result = run_words(&host, &shader, [0; 4], 129).unwrap();
                    for lane in 0..128 {
                        assert_eq!(
                            result[lane + 1],
                            if lane as u32 / 64 == selected / 64 { 2 } else { 1 },
                            "{adapter} {width} selected {selected} barrier {barrier} lane {lane}"
                        );
                    }
                }
                let mut body = vec![
                    0x340c_0082, 0x3a0e_00c0, 0x340e_0e82, 0xd834_0000, 0x0000_0006, 0x360a_0081,
                    0x7d84_0a80, s_and_saveexec_vcc64(20), s_cbranch_execz(1), S_BARRIER,
                    s_or_exec64(20), 0xd8d8_0000, 0x0500_0007, 0xbf8c_c07f,
                ];
                let mut store = mubuf(0x1c, 5, 6, 8, false, 4);
                store[0] |= 1 << 12;
                body.extend(store);
                let mut compute = test_cs_io([128, 1, 1]);
                compute.rsrc2 |= 1 << 15;
                let shader = build_cs_full(&body, false, compute, true, true, None, (|_| {}, |_| {}));
                let result = run_words(&host, &shader, [0; 4], 129).unwrap();
                for lane in 0..128 {
                    assert_eq!(result[lane + 1], (lane ^ 64) as u32, "{adapter} {width} lane {lane}");
                }
            }
            lower::TEST_HOST_WAVE32.set(previous);
        }
    }

    #[test]
    fn a_scalar_branch_inside_an_outer_per_lane_skip_stays_uniform_without_widening() {
        let mut cs_body = Vec::new();
        cs_body.extend_from_slice(&s_load_dwordx4(12, 4));
        cs_body.extend([
            v_cmp_eq_v0(0),
            s_and_saveexec_vcc(20),
            s_cbranch_execz(6),
            0xBF00_0000 | 0x06 << 16 | 128 << 8,
            0xBF80_0000 | 4 << 16 | 2,
        ]);
        cs_body.extend_from_slice(&s_load_dwordx4(12, 4));
        cs_body.extend_from_slice(&buffer_store_dword(0, 12, 4));
        cs_body.push(s_or_exec(20));

        for threads in [32, 128] {
            let (handles, widened) = translated(&cs_body, threads, false, true);
            assert_eq!(widened, 0, "{threads} threads: {handles:?}");
            assert!(all_uniform(&handles), "{threads} threads: {handles:?}");
        }

        let mut ms_body = Vec::new();
        ms_body.extend_from_slice(&s_load_dwordx4(16, 8));
        ms_body.extend([
            v_cmp_eq_v0(0),
            s_and_saveexec_vcc(20),
            s_cbranch_execz(6),
            0xBF00_0000 | 0x06 << 16 | 128 << 8 | 8,
            0xBF80_0000 | 4 << 16 | 2,
        ]);
        ms_body.extend_from_slice(&s_load_dwordx4(16, 8));
        ms_body.extend_from_slice(&buffer_store_dword(0, 16, 4));
        ms_body.push(s_or_exec(20));
        let ms_handles = mesh_handles_of(&ms_body);
        assert!(all_uniform(&ms_handles), "{ms_handles:?}");
    }

    #[test]
    fn a_branch_on_an_escaping_per_lane_scalar_is_not_mistaken_for_a_uniform_join() {
        let mut body = Vec::new();
        body.extend_from_slice(&s_load_dwordx4(12, 4));
        body.extend([
            s_mov_b32(16, 128),
            v_cmp_eq_v0(0),
            s_and_saveexec_vcc(20),
            s_cbranch_execz(1),
            s_mov_b32(16, 129),
            s_or_exec(20),
            v_cmp_eq_v0(1),
            s_and_saveexec_vcc(21),
            s_cbranch_execz(6),
            0xBF00_0000 | 0x06 << 16 | 128 << 8 | 16,
            0xBF80_0000 | 4 << 16 | 2,
        ]);
        body.extend_from_slice(&s_load_dwordx4(12, 4));
        body.extend_from_slice(&buffer_store_dword(0, 12, 4));
        body.push(s_or_exec(21));

        let (handles_1w, widened_1w) = translated(&body, 32, false, true);
        assert!(widened_1w >= 1, "expected widening on 1-wave CS: {handles_1w:?}");
        assert!(all_uniform(&handles_1w), "{handles_1w:?}");

        let (handles_4w, widened_4w) = translated(&body, 128, false, true);
        assert_eq!(widened_4w, 0, "{handles_4w:?}");
        assert!(
            handles_4w.iter().any(|&(_, nonuniform)| nonuniform),
            "expected non-uniform handle on multi-wave CS: {handles_4w:?}"
        );
    }

    #[test]
    fn multiple_sequential_per_lane_descriptor_joins_widen_in_a_single_pass() {
        let mut body = Vec::new();
        for k in 0..4u32 {
            body.extend([v_cmp_eq_v0(k), s_and_saveexec_vcc(20), s_cbranch_execz(2)]);
            body.extend_from_slice(&s_load_dwordx4(8, 4));
            body.push(s_or_exec(20));
            body.extend_from_slice(&buffer_store_dword(0, 8, (4 * (k + 1)) as u16));
        }
        super::super::WIDEN_PASSES.set(0);
        let (handles, widened) = handles_of(&body);
        assert_eq!(widened, 4, "{handles:?}");
        assert_eq!(super::super::WIDEN_PASSES.get(), 1, "expected 1 widened pass");
        assert!(all_uniform(&handles), "{handles:?}");
    }

    #[test]
    fn composite_slot_word_select_and_phi_cache_and_resolve_max_joins() {
        let scalar_select_body = |elem: u32, access: &[u32], out: &[u32]| {
            let mut body = vec![s_mov_b32(7, 0x80), vop1(0x001, 5, 128 + elem as u16)];
            body.extend(s_load_dwordx4_at(12, 6, 3));
            body.extend(s_load_dwordx4_at(16, 6, 2));
            body.push(sopc(0x07, 3, 0x80));
            for k in 0..4u8 {
                body.push(sop2(0x0A, 20 + k, 12 + k, 16 + k));
            }
            body.extend_from_slice(access);
            body.extend_from_slice(out);
            body
        };
        let scalar_phi_body = |elem: u32, access: &[u32], out: &[u32]| {
            let then_load = s_load_dwordx4_at(20, 6, 3);
            let else_load = s_load_dwordx4_at(20, 6, 2);
            let then_words = (then_load.len() + 1) as i16;
            let else_words = else_load.len() as i16;
            let mut body = vec![s_mov_b32(7, 0x80), vop1(0x001, 5, 128 + elem as u16)];
            body.push(sopc(0x07, 3, 0x80));
            body.push(sopp(0x04, then_words));
            body.extend(then_load);
            body.push(sopp(0x02, else_words));
            body.extend(else_load);
            body.extend_from_slice(access);
            body.extend_from_slice(out);
            body
        };
        let single_d16 = mubuf(0x83, 6, 5, 20, true, 0);
        let out = [vop1(0x001, 0, vgpr(6))];
        for (label, use_phi) in [("Select", false), ("Phi", true)] {
            let body = if use_phi {
                scalar_phi_body(0, &single_d16, &out)
            } else {
                scalar_select_body(0, &single_d16, &out)
            };
            build_cs_checked(
                &body,
                true,
                |res| {
                    assert!(
                        res.descriptors.iter().any(|d| if use_phi {
                            matches!(d.source, resource::Source::Phi { .. })
                        } else {
                            matches!(d.source, resource::Source::Select { .. })
                        }),
                        "{label}: unexpected descriptors {:?}",
                        res.descriptors
                    );
                },
                |lowered| {
                    assert_eq!(lowered.slot_word_composites_emitted, 1, "{label}");
                    assert_eq!(lowered.slot_word_loads_emitted, 2, "{label}");
                },
            );
        }
        let make_phi_chain = |levels: u8| {
            let mut body = vec![s_mov_b32(7, 0x80), vop1(0x001, 5, 128 + 1)];
            body.extend(s_load_dwordx4_at(20, 6, 2));
            for step in 0..levels {
                let then_load = s_load_dwordx4_at(20, 6, 3);
                body.push(sopc(0x07, 3, 0x80 + step));
                body.push(sopp(0x04, then_load.len() as i16));
                body.extend(then_load);
            }
            body.extend_from_slice(&mubuf(0x83, 6, 5, 20, true, 0));
            body.extend_from_slice(&[vop1(0x001, 0, vgpr(6)), vop1(0x001, 0, vgpr(6))]);
            body
        };
        build_cs_checked(
            &make_phi_chain(8),
            true,
            |res| {
                assert!(res.descriptors.iter().any(|d| matches!(d.source, resource::Source::Phi { .. })));
            },
            |lowered| {
                assert_eq!(lowered.slot_word_composites_emitted, 8);
            },
        );
    }

    mod div_chain_tests {
        use super::*;
        use crate::emit::{HostShader, host};

        const fn vop2(op: u32, vdst: u8, src0: u16, vsrc1: u8) -> u32 {
            ((op & 0x3F) << 25) | ((vdst as u32) << 17) | ((vsrc1 as u32) << 9) | (src0 as u32 & 0x1FF)
        }
        const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
            [
                (0x35 << 26) | ((op as u32 & 0x3FF) << 16) | vdst as u32,
                ((src2 as u32 & 0x1FF) << 18) | ((src1 as u32 & 0x1FF) << 9) | (src0 as u32 & 0x1FF),
            ]
        }
        const fn vop3_neg(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16, neg: u8) -> [u32; 2] {
            [
                (0x35 << 26) | ((op as u32 & 0x3FF) << 16) | vdst as u32,
                ((neg as u32 & 7) << 29)
                    | ((src2 as u32 & 0x1FF) << 18)
                    | ((src1 as u32 & 0x1FF) << 9)
                    | (src0 as u32 & 0x1FF),
            ]
        }
        const fn vop3b(op: u16, vdst: u8, sdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
            [
                (0x35 << 26) | ((op as u32 & 0x3FF) << 16) | ((sdst as u32 & 0x7F) << 8) | vdst as u32,
                ((src2 as u32 & 0x1FF) << 18) | ((src1 as u32 & 0x1FF) << 9) | (src0 as u32 & 0x1FF),
            ]
        }

        fn run_both_backends(sh: &HostShader, cases: &[[u32; 4]]) -> Vec<(&'static str, Vec<u32>)> {
            let _one = host::GPU_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (warp, label) in [(false, "hardware"), (true, "warp")] {
                if let Ok(host) = device(warp) {
                    let res = run(&host, sh, cases, None)
                        .unwrap_or_else(|e| panic!("{label} dispatch failed: {e}"));
                    out.push((label, res));
                }
            }
            assert!(!out.is_empty(), "neither hardware nor WARP D3D12 device available");
            out
        }

        #[test]
        fn div_chain_fold_matches_ieee_on_gpu() {
            // Full console RDNA 2 IEEE fdiv sequence: num = v1, den = v2 -> v0 = v1 / v2.
            // v5 = v_div_scale_f32(num, den, num) -> s12
            // v6 = v_div_scale_f32(den, den, num) -> vcc (106)
            // v7 = v_rcp_f32(v6)
            // v8 = v_fma_f32(-v6, v7, 1.0)
            // v7 = v_fma_f32(v8, v7, v7)
            // v8 = v_mul_f32(v5, v7)
            // v9 = v_fma_f32(-v6, v8, v5)
            // v8 = v_div_fmas_f32(v9, v7, v8) [reads vcc]
            // v0 = v_div_fixup_f32(v8, v2, v1)
            let mut body = Vec::new();
            body.extend_from_slice(&vop3b(0x16d, 5, 12, vgpr(1), vgpr(2), vgpr(1)));
            body.extend_from_slice(&vop3b(0x16d, 6, 106, vgpr(2), vgpr(2), vgpr(1)));
            body.push(vop1(0x02a, 7, vgpr(6)));
            body.extend_from_slice(&vop3_neg(0x14b, 8, vgpr(6), vgpr(7), 242, 1));
            body.extend_from_slice(&vop3(0x14b, 7, vgpr(8), vgpr(7), vgpr(7)));
            body.push(vop2(0x08, 8, vgpr(5), 7));
            body.extend_from_slice(&vop3_neg(0x14b, 9, vgpr(6), vgpr(8), vgpr(5), 1));
            body.extend_from_slice(&vop3(0x16f, 8, vgpr(9), vgpr(7), vgpr(8)));
            body.extend_from_slice(&vop3(0x15f, 0, vgpr(8), vgpr(2), vgpr(1)));

            // Unfolded control: breaks `v_div_scale` verification by feeding `v_div_fixup`
            // a perturbed `v_div_fmas` operand (extra `v_add_f32 v8, v8, 0.0` before fixup),
            // so it executes the exact software sequence without folding.
            let mut body_unfolded = body[..body.len() - 2].to_vec();
            body_unfolded.push(vop2(0x03, 8, 128, 8)); // v_add_f32 v8, 0.0, v8
            body_unfolded.extend_from_slice(&vop3(0x15f, 0, vgpr(8), vgpr(2), vgpr(1)));

            let sh_fold = build_valu_cs(&body);
            let sh_unfolded = build_valu_cs(&body_unfolded);
            assert!(
                sh_fold.dxil.len() + 400 < sh_unfolded.dxil.len(),
                "folded fdiv should shrink DXIL significantly: fold={} unfolded={}",
                sh_fold.dxil.len(),
                sh_unfolded.dxil.len()
            );

            let cases: Vec<[u32; 4]> = vec![
                [1.0f32.to_bits(), 3.0f32.to_bits(), 0, 0],
                [(-7.5f32).to_bits(), 2.25f32.to_bits(), 0, 0],
                [1e35f32.to_bits(), 1e-35f32.to_bits(), 0, 0],            // overflow -> +Inf
                [(-1e35f32).to_bits(), 1e-35f32.to_bits(), 0, 0],         // overflow -> -Inf
                [1e-35f32.to_bits(), 1e35f32.to_bits(), 0, 0],            // underflow -> +0
                [(-1e-35f32).to_bits(), 1e35f32.to_bits(), 0, 0],         // underflow -> -0
                [0x0040_0000, 2.0f32.to_bits(), 0, 0],                    // subnormal / 2.0
                [0x0080_0000, 4.0f32.to_bits(), 0, 0],                    // min normal -> subnormal
                [1.0f32.to_bits(), 0x0040_0000, 0, 0],                    // 1.0 / subnormal
                [0.0f32.to_bits(), 0.0f32.to_bits(), 0, 0],               // 0 / 0 -> NaN
                [f32::INFINITY.to_bits(), f32::INFINITY.to_bits(), 0, 0], // Inf / Inf -> NaN
                [1.0f32.to_bits(), 0.0f32.to_bits(), 0, 0],               // +1 / +0 -> +Inf
                [(-1.0f32).to_bits(), 0.0f32.to_bits(), 0, 0],            // -1 / +0 -> -Inf
                [1.0f32.to_bits(), (-0.0f32).to_bits(), 0, 0],            // +1 / -0 -> -Inf
                [0.0f32.to_bits(), (-2.0f32).to_bits(), 0, 0],            // +0 / -2 -> -0
                [(-0.0f32).to_bits(), (-2.0f32).to_bits(), 0, 0],         // -0 / -2 -> +0
                [1.0f32.to_bits(), f32::INFINITY.to_bits(), 0, 0],        // 1 / Inf -> +0
                [f32::INFINITY.to_bits(), (-2.0f32).to_bits(), 0, 0],     // Inf / -2 -> -Inf
                [0x7FC0_0000, 1.0f32.to_bits(), 0, 0],                    // NaN / 1 -> NaN
                [1.0f32.to_bits(), 0x7FC0_0000, 0, 0],                    // 1 / NaN -> NaN
            ];
            let base = run_both_backends(&sh_unfolded, &cases);
            let fold = run_both_backends(&sh_fold, &cases);
            for ((label, rb), (_, rf)) in base.iter().zip(fold.iter()) {
                for (&[n, d, ..], (&gb, &gf)) in cases.iter().zip(rb.iter().zip(rf.iter())) {
                    let fb = f32::from_bits(gb);
                    let ff = f32::from_bits(gf);
                    if fb.is_nan() {
                        assert!(ff.is_nan(), "{label} {n:#x}/{d:#x}: expected NaN, got {gf:#x}");
                    } else if fb.is_infinite() || gb == 0 || gb == 0x8000_0000 {
                        assert_eq!(gf, gb, "{label} {n:#x}/{d:#x}: got {gf:#x}, want {gb:#x}");
                    } else {
                        let ulp = gb.abs_diff(gf);
                        assert!(ulp <= 2, "{label} {n:#x}/{d:#x}: ulp={ulp} got {gf:#x} want {gb:#x}");
                    }
                }
            }
        }
    }

    mod bfe_tests {
        use super::*;
        use crate::emit::{HostShader, host};

        const fn vop3(op: u16, vdst: u8, src0: u16, src1: u16, src2: u16) -> [u32; 2] {
            [
                (0x35 << 26) | ((op as u32 & 0x3FF) << 16) | vdst as u32,
                ((src2 as u32 & 0x1FF) << 18) | ((src1 as u32 & 0x1FF) << 9) | (src0 as u32 & 0x1FF),
            ]
        }
        const fn sop2(op: u8, sdst: u8, src0: u8, src1: u8) -> u32 {
            (0x2 << 30)
                | ((op as u32 & 0x7F) << 23)
                | ((sdst as u32 & 0x7F) << 16)
                | ((src1 as u32) << 8)
                | src0 as u32
        }

        fn run_both_backends(sh: &HostShader, cases: &[[u32; 4]]) -> Vec<(&'static str, Vec<u32>)> {
            let _one = host::GPU_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (warp, label) in [(false, "hardware"), (true, "warp")] {
                if let Ok(host) = device(warp) {
                    let res = run(&host, sh, cases, None)
                        .unwrap_or_else(|e| panic!("{label} dispatch failed: {e}"));
                    out.push((label, res));
                }
            }
            assert!(!out.is_empty(), "neither hardware nor WARP D3D12 device available");
            out
        }

        #[test]
        fn bfe_ubfe_ibfe_and_sbfe_match_rdna2_on_gpu() {
            // Test v_bfe_u32 (0x148), v_bfe_i32 (0x149), s_bfe_u32 (0x27), s_bfe_i32 (0x28),
            // including dynamic and literal src1 forms for s_bfe.
            let ref_bfe = |a: u32, off: u32, w: u32, signed: bool| -> u32 {
                let off = off & 31;
                if w >= 32 {
                    if signed { ((a as i32) >> off) as u32 } else { a >> off }
                } else if w == 0 {
                    0
                } else if w + off < 32 {
                    if signed {
                        (((a << (32 - w - off)) as i32) >> (32 - w)) as u32
                    } else {
                        (a << (32 - w - off)) >> (32 - w)
                    }
                } else if signed {
                    ((a as i32) >> off) as u32
                } else {
                    a >> off
                }
            };

            let cases: Vec<[u32; 4]> = vec![
                [0xDEAD_BEEF, 0, 8, 0],
                [0xDEAD_BEEF, 4, 12, 0],
                [0xDEAD_BEEF, 24, 10, 0], // w + off >= 32, bit31=1
                [0x7EAD_BEEF, 24, 10, 0], // w + off >= 32, bit31=0
                [0x8000_0001, 0, 1, 0],
                [0x8000_0001, 31, 1, 0],
                [0xABCD_1234, 5, 0, 0],  // w == 0
                [0xABCD_1234, 3, 31, 0],
                [0xABCD_1234, 5, 32, 0], // v_bfe wraps 32 -> 0; s_bfe keeps all bits
                [0xF000_0000, 4, 48, 0], // v_bfe wraps 48 -> 16; s_bfe keeps all bits
            ];

            // 1. v_bfe_u32 & v_bfe_i32
            for (op, signed, label) in [(0x148u16, false, "v_bfe_u32"), (0x149u16, true, "v_bfe_i32")] {
                let body = vop3(op, 0, vgpr(1), vgpr(2), vgpr(3));
                let sh = build_valu_cs(&body);
                for (backend, res) in run_both_backends(&sh, &cases) {
                    for (&[a, off, w, _], &got) in cases.iter().zip(res.iter()) {
                        let want = ref_bfe(a, off, w & 31, signed);
                        assert_eq!(got, want, "{label} ({backend}) a={a:#x} off={off} w={w}");
                    }
                }
            }

            // 2. Dynamic s_bfe_u32 & s_bfe_i32 (src1 = (w << 16) | off passed in s1)
            let s_cases: Vec<[u32; 4]> = cases
                .iter()
                .map(|&[a, off, w, _]| [a, (w << 16) | (off & 31), 0, 0])
                .collect();
            for (op, signed, label) in [(0x27u8, false, "s_bfe_u32"), (0x28u8, true, "s_bfe_i32")] {
                let body = [sop2(op, 12, 0, 1), vop1(0x001, 0, sgpr(12))];
                let sh = build_valu_cs(&body);
                for (backend, res) in run_both_backends(&sh, &s_cases) {
                    for (&[a, off, w, _], &got) in cases.iter().zip(res.iter()) {
                        let want = ref_bfe(a, off, w & 0x7F, signed);
                        assert_eq!(got, want, "{label} ({backend}) a={a:#x} off={off} w={w}");
                    }
                }
            }

            // 3. Literal-operand s_bfe_u32 & s_bfe_i32 (tests both w < 32 and w >= 32 constant paths)
            let inputs: Vec<[u32; 4]> = vec![
                [0xDEAD_BEEF, 0, 0, 0],
                [0x7EAD_BEEF, 0, 0, 0],
                [0x8000_0001, 0, 0, 0],
                [0x0000_0000, 0, 0, 0],
            ];
            for (off, w) in [(5u32, 0u32), (24, 10), (5, 32), (4, 48)] {
                let lit = (w << 16) | (off & 31);
                for (op, signed, label) in [(0x27u8, false, "s_bfe_u32_lit"), (0x28u8, true, "s_bfe_i32_lit")] {
                    let body = [sop2(op, 12, 0, 0xFF), lit, vop1(0x001, 0, sgpr(12))];
                    let sh = build_valu_cs(&body);
                    for (backend, res) in run_both_backends(&sh, &inputs) {
                        for (&[a, ..], &got) in inputs.iter().zip(res.iter()) {
                            let want = ref_bfe(a, off, w, signed);
                            assert_eq!(got, want, "{label} ({backend}) a={a:#x} off={off} w={w}");
                        }
                    }
                }
            }
        }
    }

    mod ushort_mod4_tests {
        use super::*;
        use crate::emit::{HostShader, host};

        const fn vop2(op: u32, vdst: u8, src0: u16, vsrc1: u8) -> u32 {
            ((op & 0x3F) << 25) | ((vdst as u32) << 17) | ((vsrc1 as u32) << 9) | (src0 as u32 & 0x1FF)
        }

        fn run_both_backends(sh: &HostShader, cases: &[[u32; 4]]) -> Vec<(&'static str, Vec<u32>)> {
            let _one = host::GPU_TEST_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for (warp, label) in [(false, "hardware"), (true, "warp")] {
                if let Ok(host) = device(warp) {
                    let res = run(&host, sh, cases, None)
                        .unwrap_or_else(|e| panic!("{label} dispatch failed: {e}"));
                    out.push((label, res));
                }
            }
            assert!(!out.is_empty(), "neither hardware nor WARP D3D12 device available");
            out
        }

        #[test]
        fn buffer_load_ushort_aligned_and_straddling_match_on_gpu() {
            // MUBUF op=0x0A (buffer_load_ushort), offen=bit 12
            const fn buffer_load_ushort_offen(vdst: u8, vaddr: u8, srsrc: u8) -> [u32; 2] {
                [
                    0x38 << 26 | 0x0A << 18 | 1 << 12,
                    0x80 << 24 | ((srsrc as u32 >> 2) & 0x1F) << 16 | (vdst as u32) << 8 | vaddr as u32,
                ]
            }

            // 1. Provably even dynamic offset `(v1 << 1)` has smaller DXIL than arbitrary `v1`.
            let mut body_even = vec![vop2(0x1a, 5, 128 + 1, 1)]; // v5 = v1 << 1
            body_even.extend_from_slice(&buffer_load_ushort_offen(0, 5, 8));
            let body_any = buffer_load_ushort_offen(0, 1, 8);
            let sh_even = build_valu_cs(&body_even);
            let sh_any = build_valu_cs(&body_any);
            assert!(
                sh_even.dxil.len() < sh_any.dxil.len(),
                "provably even buffer_load_ushort should elide 2nd rawBufferLoad: even={} any={}",
                sh_even.dxil.len(),
                sh_any.dxil.len()
            );

            // 2. Live GPU + WARP check of even (off=0,2) and straddling (off=3) ushort loads:
            // Pre-store 0x3322_1100 at off 4 and 0x7766_5544 at off 8, then read at
            // off = 4 + (v1 << 1) (provably even) and off = 4 + v2 (may straddle).
            let mut body_live = Vec::new();
            body_live.extend_from_slice(&[vop1(0x001, 5, 0xFF), 0x3322_1100]);
            body_live.extend_from_slice(&[vop1(0x001, 6, 0xFF), 0x7766_5544]);
            body_live.extend_from_slice(&buffer_store_dword(5, 8, 4));
            body_live.extend_from_slice(&buffer_store_dword(6, 8, 8));
            // v5 = (v1 << 1) + 4  (provably even)
            body_live.push(vop2(0x1a, 5, 128 + 1, 1));
            body_live.push(vop2(0x25, 5, 128 + 4, 5));
            body_live.extend_from_slice(&buffer_load_ushort_offen(7, 5, 8));
            // v6 = v2 + 4  (may straddle at v2 == 3)
            body_live.push(vop2(0x25, 6, 128 + 4, 2));
            body_live.extend_from_slice(&buffer_load_ushort_offen(8, 6, 8));
            // v0 = v7 | (v8 << 16)
            body_live.push(vop2(0x1a, 8, 128 + 16, 8));
            body_live.push(vop2(0x1c, 0, vgpr(7), 8));
            let sh_live = build_valu_cs(&body_live);
            // Memory at [4..12]: bytes [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77]
            // v1=0 -> byte 4 -> 0x1100; v2=1 -> byte 5 -> 0x2211
            // v1=1 -> byte 6 -> 0x3322; v2=3 -> byte 7 (straddles) -> 0x4433
            // v1=2 -> byte 8 -> 0x5544; v2=2 -> byte 6 -> 0x3322
            let cases = [[0, 1, 0, 0], [1, 3, 0, 0], [2, 2, 0, 0]];
            let wants = [0x2211_1100u32, 0x4433_3322u32, 0x3322_5544u32];
            for (backend, res) in run_both_backends(&sh_live, &cases) {
                assert_eq!(res, wants, "buffer_load_ushort ({backend}) mismatch");
            }
        }
    }
}
