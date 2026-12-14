//! Host pipelines for title pipelines (decision 0007, step 3): the
//! title's graphics state with the translated shaders, under a root
//! signature of our own that the translated shaders' bindings define
//! (`larp_shader::emit`): per stage one block of root constants for the
//! user data, root views for the title's root views, static samplers for
//! the immediate samplers, and directly indexed heaps.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::sync::{Arc, LazyLock, OnceLock, RwLock};

use larp_shader::emit::{ROOT_CBV_SPACE, SAMPLER_SPACE, USER_DATA_SPACE};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, PCSTR};

use super::{Shader, Translated};
use crate::host::host;

#[cfg(test)]
#[path = "host/tests.rs"]
mod tests;

/// A stream's graphics state, owned (the title's stream lives only for the
/// creation call). Subobjects the stream leaves out keep D3D12's defaults.
pub(crate) struct GraphicsState {
    blend: D3D12_BLEND_DESC,
    sample_mask: u32,
    rasterizer: D3D12_RASTERIZER_DESC,
    depth: D3D12_DEPTH_STENCIL_DESC,
    depth_bounds: bool,
    /// Input elements, their names pointing into `names`.
    inputs: Vec<D3D12_INPUT_ELEMENT_DESC>,
    names: Vec<CString>,
    strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE,
    pub(crate) topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE,
    pub(crate) targets: D3D12_RT_FORMAT_ARRAY,
    depth_format: DXGI_FORMAT,
    samples: DXGI_SAMPLE_DESC,
}

// SAFETY: `inputs`'s `SemanticName` pointers reference the `CString` heap buffers owned by
// `names`; after construction the state is only read.
unsafe impl Send for GraphicsState {}
// SAFETY: as above.
unsafe impl Sync for GraphicsState {}

impl Default for GraphicsState {
    fn default() -> Self {
        let target = D3D12_RENDER_TARGET_BLEND_DESC {
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let keep = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        GraphicsState {
            blend: D3D12_BLEND_DESC {
                RenderTarget: [target; 8],
                ..Default::default()
            },
            sample_mask: u32::MAX,
            rasterizer: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_BACK,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            depth: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                DepthFunc: D3D12_COMPARISON_FUNC_LESS,
                StencilReadMask: 0xff,
                StencilWriteMask: 0xff,
                FrontFace: keep,
                BackFace: keep,
                ..Default::default()
            },
            depth_bounds: false,
            inputs: Vec::new(),
            names: Vec::new(),
            strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED,
            topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_UNDEFINED,
            targets: D3D12_RT_FORMAT_ARRAY::default(),
            depth_format: DXGI_FORMAT_UNKNOWN,
            samples: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
        }
    }
}

/// Integer render target formats: D3D12 cannot blend into them.
fn integer_format(f: DXGI_FORMAT) -> bool {
    matches!(
        f,
        DXGI_FORMAT_R32G32B32A32_UINT
            | DXGI_FORMAT_R32G32B32A32_SINT
            | DXGI_FORMAT_R32G32B32_UINT
            | DXGI_FORMAT_R32G32B32_SINT
            | DXGI_FORMAT_R16G16B16A16_UINT
            | DXGI_FORMAT_R16G16B16A16_SINT
            | DXGI_FORMAT_R32G32_UINT
            | DXGI_FORMAT_R32G32_SINT
            | DXGI_FORMAT_R10G10B10A2_UINT
            | DXGI_FORMAT_R8G8B8A8_UINT
            | DXGI_FORMAT_R8G8B8A8_SINT
            | DXGI_FORMAT_R16G16_UINT
            | DXGI_FORMAT_R16G16_SINT
            | DXGI_FORMAT_R32_UINT
            | DXGI_FORMAT_R32_SINT
            | DXGI_FORMAT_R8G8_UINT
            | DXGI_FORMAT_R8G8_SINT
            | DXGI_FORMAT_R16_UINT
            | DXGI_FORMAT_R16_SINT
            | DXGI_FORMAT_R8_UINT
            | DXGI_FORMAT_R8_SINT
    )
}

/// The title's blend state as the host takes it: blending off on integer
/// render targets. The console ignores blending there, and titles leave it
/// on (the world sets it on an `R8_UINT` target), but D3D12 does not allow
/// it: vkd3d-proton refuses such a pipeline with `E_INVALIDARG` ("using
/// integer format is not supported"), and its draws are lost. With one
/// description for every target, each target gets its own copy so the
/// others keep theirs.
fn host_blend(blend: &D3D12_BLEND_DESC, targets: &D3D12_RT_FORMAT_ARRAY) -> D3D12_BLEND_DESC {
    let count = (targets.NumRenderTargets as usize).min(8);
    let per_target = blend.IndependentBlendEnable.as_bool();
    let blends = |i: usize| {
        blend.RenderTarget[if per_target { i } else { 0 }]
            .BlendEnable
            .as_bool()
    };
    if !(0..count).any(|i| integer_format(targets.RTFormats[i]) && blends(i)) {
        return *blend;
    }
    let mut host = *blend;
    if !per_target {
        host.IndependentBlendEnable = true.into();
        host.RenderTarget = [blend.RenderTarget[0]; 8];
    }
    for i in 0..count {
        if integer_format(targets.RTFormats[i]) {
            host.RenderTarget[i].BlendEnable = false.into();
        }
    }
    host
}

impl GraphicsState {
    /// Whether a draw can set the quad sample mask with this pipeline (the
    /// title's dithered fade-in, `super::quad_pipeline`): depth-tested,
    /// depth format 20, triangles, one sample. Every quad mask variant seen
    /// in a catalog was of such a pipeline, but most pipelines of that kind
    /// never get one asked for.
    pub(crate) fn takes_quad_mask(&self) -> bool {
        self.depth.DepthEnable.as_bool() && self.depth_format.0 == 20 && self.topology.0 == 3 && self.samples.Count == 1
    }

    /// Takes in one subobject of a stream: its type, then its data at +4
    /// (+8 for those holding pointers). Whether it took anything from it.
    ///
    /// # Safety
    /// `at` points at a whole subobject of type `kind`.
    pub(crate) unsafe fn read(&mut self, kind: u32, at: *const u8) -> bool {
        // SAFETY: the caller passes a whole subobject.
        unsafe {
            let data = at.add(4);
            match kind {
                8 => self.blend = data.cast::<D3D12_BLEND_DESC>().read_unaligned(),
                9 => self.sample_mask = data.cast::<u32>().read_unaligned(),
                10 => self.rasterizer = data.cast::<D3D12_RASTERIZER_DESC>().read_unaligned(),
                11 => {
                    self.depth = data.cast::<D3D12_DEPTH_STENCIL_DESC>().read_unaligned();
                    self.depth_bounds = false;
                }
                21 => {
                    let d = data.cast::<D3D12_DEPTH_STENCIL_DESC1>().read_unaligned();
                    self.depth_bounds = d.DepthBoundsTestEnable.as_bool();
                    self.depth = D3D12_DEPTH_STENCIL_DESC {
                        DepthEnable: d.DepthEnable,
                        DepthWriteMask: d.DepthWriteMask,
                        DepthFunc: d.DepthFunc,
                        StencilEnable: d.StencilEnable,
                        StencilReadMask: d.StencilReadMask,
                        StencilWriteMask: d.StencilWriteMask,
                        FrontFace: d.FrontFace,
                        BackFace: d.BackFace,
                    };
                }
                12 => {
                    let layout = at.add(8).cast::<D3D12_INPUT_LAYOUT_DESC>().read_unaligned();
                    if layout.pInputElementDescs.is_null() {
                        return false;
                    }
                    let elements = std::slice::from_raw_parts(
                        layout.pInputElementDescs,
                        layout.NumElements as usize,
                    );
                    self.names = elements
                        .iter()
                        .map(|e| CStr::from_ptr(e.SemanticName.0.cast()).to_owned())
                        .collect();
                    self.inputs = elements
                        .iter()
                        .zip(&self.names)
                        .map(|(e, name)| D3D12_INPUT_ELEMENT_DESC {
                            SemanticName: PCSTR(name.as_ptr().cast()),
                            Format: DXGI_FORMAT(
                                crate::resource::pc_format(e.Format.0 as u32) as i32
                            ),
                            ..*e
                        })
                        .collect();
                }
                13 => {
                    self.strip_cut =
                        D3D12_INDEX_BUFFER_STRIP_CUT_VALUE(data.cast::<i32>().read_unaligned())
                }
                14 => {
                    self.topology =
                        D3D12_PRIMITIVE_TOPOLOGY_TYPE(data.cast::<i32>().read_unaligned())
                }
                15 => {
                    self.targets = data.cast::<D3D12_RT_FORMAT_ARRAY>().read_unaligned();
                    for f in &mut self.targets.RTFormats {
                        f.0 = crate::resource::target_format(crate::resource::pc_format(
                            f.0 as u32,
                        )) as i32;
                    }
                }
                16 => {
                    let f = data.cast::<u32>().read_unaligned();
                    self.depth_format = DXGI_FORMAT(crate::resource::pc_format(f) as i32);
                }
                17 => self.samples = data.cast::<DXGI_SAMPLE_DESC>().read_unaligned(),
                _ => return false,
            }
        }
        true
    }

    /// Installs input layout elements directly from owned semantic names and
    /// `[semantic_index, format, input_slot, aligned_byte_offset, input_slot_class, instance_data_step_rate]`
    /// records (matching `read(12, ...)` without an intermediate copy).
    pub(crate) fn set_input_layout(
        &mut self,
        names: Vec<CString>,
        fields: impl IntoIterator<Item = [u32; 6]>,
    ) {
        self.names = names;
        self.inputs = self
            .names
            .iter()
            .zip(fields)
            .map(|(name, f)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: f[0],
                Format: DXGI_FORMAT(crate::resource::pc_format(f[1]) as i32),
                InputSlot: f[2],
                AlignedByteOffset: f[3],
                InputSlotClass: D3D12_INPUT_CLASSIFICATION(f[4] as i32),
                InstanceDataStepRate: f[5],
            })
            .collect();
    }

    /// Everything the state holds, as text: part of a pipeline's name in
    /// its blob on disk and of the key a title pipeline has across runs.
    pub(crate) fn describe(&self) -> String {
        let inputs: Vec<String> = self
            .inputs
            .iter()
            .zip(&self.names)
            .map(|(e, name)| {
                format!(
                    "{name:?} {} {} {} {} {} {}",
                    e.SemanticIndex, e.Format.0, e.InputSlot, e.AlignedByteOffset, e.InputSlotClass.0, e.InstanceDataStepRate
                )
            })
            .collect();
        let bounds = if self.depth_bounds {
            " depth-bounds"
        } else {
            ""
        };
        format!(
            "{:?} {} {:?} {:?}{bounds} {inputs:?} {} {} {:?} {} {:?}",
            self.blend,
            self.sample_mask,
            self.rasterizer,
            self.depth,
            self.strip_cut.0,
            self.topology.0,
            self.targets,
            self.depth_format.0,
            self.samples
        )
    }

    fn depth1(&self) -> D3D12_DEPTH_STENCIL_DESC1 {
        let d = &self.depth;
        D3D12_DEPTH_STENCIL_DESC1 {
            DepthEnable: d.DepthEnable,
            DepthWriteMask: d.DepthWriteMask,
            DepthFunc: d.DepthFunc,
            StencilEnable: d.StencilEnable,
            StencilReadMask: d.StencilReadMask,
            StencilWriteMask: d.StencilWriteMask,
            FrontFace: d.FrontFace,
            BackFace: d.BackFace,
            DepthBoundsTestEnable: self.depth_bounds.into(),
        }
    }

    /// The vertex buffer slots the input layout reads.
    fn slots(&self) -> u32 {
        self.inputs
            .iter()
            .fold(0, |m, e| m | 1 << e.InputSlot.min(31))
    }

    /// The input elements with their byte offsets worked out.
    fn elements(&self) -> Vec<Input> {
        let mut next = [0u32; 32];
        self.inputs
            .iter()
            .map(|e| {
                let slot = e.InputSlot.min(31) as usize;
                let format = e.Format.0 as u32;
                let offset = if e.AlignedByteOffset == D3D12_APPEND_ALIGNED_ELEMENT {
                    next[slot]
                } else {
                    e.AlignedByteOffset
                };
                let bytes = crate::resource::element(format).map_or(0, |(b, _)| b as u32);
                // Saturating: a catalog record can name an offset near
                // u32::MAX, which wrapped (or panicked in debug) here.
                next[slot] = offset.saturating_add(bytes);
                Input {
                    slot: slot as u32,
                    offset,
                    format,
                    per_instance: e.InputSlotClass == D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                }
            })
            .collect()
    }
}

/// One input element: vertex buffer slot, byte offset, format.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Input {
    pub(crate) slot: u32,
    pub(crate) offset: u32,
    pub(crate) format: u32,
    pub(crate) per_instance: bool,
}

/// Keep per-vertex inputs contiguous by slot so rectangle draws can borrow
/// each slot's inputs without rebuilding a filtered heap vector. D3D12 limits
/// input layouts to 32 elements, so compact byte ranges are sufficient.
fn input_layout(mut inputs: Vec<Input>) -> (Arc<[Input]>, [(u8, u8); 32]) {
    inputs.retain(|input| !input.per_instance);
    inputs.sort_by_key(|input| input.slot);

    let mut ranges = [(0, 0); 32];
    let mut cursor = 0;
    for (slot, range) in ranges.iter_mut().enumerate() {
        let start = cursor;
        while cursor < inputs.len() && inputs[cursor].slot == slot as u32 {
            cursor += 1;
        }
        *range = (start as u8, cursor as u8);
    }

    (inputs.into(), ranges)
}

/// The console's own primitive topology types.
const RECTANGLES: i32 = 19;
const QUADS: i32 = 32;

/// One stage of a host pipeline and where its bindings go.
pub(crate) struct Stage {
    pub(crate) shader: Arc<Shader>,
    /// The root parameter of its user data, and its size in dwords.
    pub(crate) user_data: Option<(u32, u32)>,
    /// Root parameters of its root views: (title root parameter, ours).
    pub(crate) root_cbvs: Vec<(u8, u32)>,
    pub(crate) root_srvs: Vec<(u8, u32)>,
    /// Root UAVs: one-view tables.
    pub(crate) root_uavs: Vec<(u8, u32)>,
    /// The program walks structures by the sites table
    /// (`larp_shader::emit::sites::listed`) and binds no host structure
    /// view: what `crate::rt::walks_bound` is told of at each bind.
    pub(crate) walks_listed: bool,
    /// Its replacement picks structures from the view heap
    /// (`crate::shader_replace::heap_structures`): each bind keeps what the
    /// heap's structure slots show (`crate::rt::heap_structures`).
    pub(crate) heap_structures: bool,
    /// The stage runs its program's quad mask variant (`Shader::quad_translated`).
    pub(crate) quad: bool,
    /// Whether this stage uses the shader's cached unreplaced translation after
    /// its replacement was refused by host PSO creation.
    fallback: bool,
    /// Bitmask of title root slots `< 64` whose changes update `user_data`
    /// without altering tables (`USER_VIEW_BIAS` and root constants).
    pub(crate) user_slot_mask: u64,
    /// Bitmask of title root slots `< 64` bound via `root_cbvs` or title
    /// `root_srvs`.
    pub(crate) root_view_mask: u64,
    /// What a bind reads of the stage's program ([`Plan`]).
    pub(crate) plan: Plan,
}

/// Whether root SRV `slot` holds a layer-managed binding rather than a
/// title view.
pub(crate) fn is_internal_srv(slot: u8) -> bool {
    use larp_shader::emit::{SLOT_MEMORY, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, sites};
    slot == SLOT_MEMORY
        || sites::is_rtas_slot(slot)
        || slot == SLOT_TABLES
        || slot == SLOT_STRIDES
        || slot == SLOT_SHIFTS
}

/// What a bind of a stage reads of its program alone, laid out once when
/// the host pipeline is made (`crate::draw`'s `bind` and `table_lists`).
pub(crate) struct Plan {
    /// It reads its view tables through lists (`t<SLOT_TABLES>`).
    pub(crate) lists: bool,
    /// It reads title memory by address (`t<SLOT_MEMORY>`); it traces a
    /// host structure (a structure view's root SRV).
    pub(crate) memory: bool,
    pub(crate) structures: bool,
    /// The root SRV slots whose raw view's early bytes the shader adds
    /// (`USER_VIEW_BIAS`), one bit per slot.
    pub(crate) biased: [u64; 4],
    /// The user-data entry that holds structure view k's title address:
    /// (root parameter, dword).
    pub(crate) structure_user: [Option<(u8, u32)>; larp_shader::emit::sites::RTAS_VIEWS as usize],
    /// The used-resource entries read through tables.
    pub(crate) table_used: Vec<larp_shader::UsedResource>,
    /// The tables whose user-data dword the stage reads or whose entries it
    /// names, by root parameter in order.
    pub(crate) tables: Vec<TablePlan>,
}

/// One table of a [`Plan`].
pub(crate) struct TablePlan {
    pub(crate) slot: u8,
    /// Its used-resource entries.
    pub(crate) used: Vec<larp_shader::UsedResource>,
    /// The kind the stage names entry k as (its first used-resource entry
    /// there), for k up to the highest entry it names.
    pub(crate) named: Vec<Option<larp_shader::ResourceType>>,
    /// The entries it names, a bit each (entry k: bit k % 64 of word
    /// k / 64): what a bind tests a list's owed entries against.
    pub(crate) named_bits: Vec<u64>,
    /// The views it picks by a root constant (`root_indexed_views`).
    pub(crate) indexed: Vec<larp_shader::resource::RootIndexedView>,
    /// The entries the shader moves halves through (`half_views`), in order,
    /// each once; and their dwords as the shader gives them.
    pub(crate) halves: Vec<u32>,
    pub(crate) half_dwords: Vec<u32>,
    /// The entries whose dword the shader takes as a view's slot alone
    /// (`slot_views`), as bits (entry k is bit k % 64 of word k / 64);
    /// `every_slot`: every entry of the table. At the others a buffer
    /// view's bytes may be named by their place.
    pub(crate) slot_bits: Vec<u64>,
    pub(crate) every_slot: bool,
    /// The constant views in the table the shader reads (`constant_reads`):
    /// dword of the view, end of its reads at fixed offsets, reads at
    /// computed ones. Diagnostics builds.
    #[cfg(feature = "diagnostics")]
    pub(crate) constant_reads: Vec<(u32, u32, u32)>,
}

impl Plan {
    fn of(t: &Translated) -> Plan {
        use larp_shader::RootType;
        use larp_shader::emit::{SLOT_MEMORY, SLOT_TABLES, USER_VIEW_BIAS, sites};
        let host = &t.host;
        let mut biased = [0u64; 4];
        for u in host.user_data.iter().filter(|u| u.root == RootType::Other(USER_VIEW_BIAS)) {
            biased[usize::from(u.slot / 64)] |= 1 << (u.slot % 64);
        }
        let mut structure_user = [None; sites::RTAS_VIEWS as usize];
        for (k, user) in structure_user.iter_mut().enumerate() {
            *user = host
                .user_data
                .iter()
                .find(|u| u.root == RootType::Other(sites::USER_RTAS + k as u32))
                .map(|u| (u.slot, u.dword));
        }
        let table_used: Vec<_> = t.used.iter().filter(|u| u.root == RootType::Table).copied().collect();
        let mut slots: Vec<u8> = host
            .user_data
            .iter()
            .filter(|u| u.root == RootType::Table)
            .map(|u| u.slot)
            .chain(table_used.iter().map(|u| u.slot))
            .collect();
        slots.sort_unstable();
        slots.dedup();
        let tables = slots
            .into_iter()
            .map(|slot| {
                let used: Vec<_> = table_used.iter().filter(|u| u.slot == slot).copied().collect();
                let mut named = Vec::new();
                for u in &used {
                    let k = (u.table_offset_dwords / 8) as usize;
                    if named.len() <= k {
                        named.resize(k + 1, None);
                    }
                    named[k].get_or_insert(u.kind);
                }
                let mut named_bits = vec![0u64; named.len().div_ceil(64)];
                for (k, _) in named.iter().enumerate().filter(|(_, kind)| kind.is_some()) {
                    named_bits[k / 64] |= 1 << (k % 64);
                }
                let half_dwords: Vec<u32> = host.half_views.iter().filter(|h| h.0 == slot).map(|h| h.1).collect();
                let mut halves: Vec<u32> = half_dwords.iter().map(|d| d / 8).collect();
                halves.sort_unstable();
                halves.dedup();
                TablePlan {
                    slot,
                    used,
                    named,
                    named_bits,
                    indexed: host.root_indexed_views.iter().filter(|v| v.table_slot == slot).copied().collect(),
                    halves,
                    half_dwords,
                    slot_bits: {
                        let mut bits = Vec::new();
                        for v in host.slot_views.iter().filter(|v| v.0 == slot && v.1 != larp_shader::emit::EVERY_ENTRY) {
                            let at = v.1 as usize / 64;
                            if bits.len() <= at {
                                bits.resize(at + 1, 0u64);
                            }
                            bits[at] |= 1 << (v.1 % 64);
                        }
                        bits
                    },
                    every_slot: host.slot_views.contains(&(slot, larp_shader::emit::EVERY_ENTRY)),
                    #[cfg(feature = "diagnostics")]
                    constant_reads: host
                        .constant_reads
                        .iter()
                        .filter(|r| r.0 == slot)
                        .map(|&(_, dword, end, computed)| (dword, end, computed))
                        .collect(),
                }
            })
            .collect();
        Plan {
            lists: host.root_srvs.contains(&SLOT_TABLES),
            memory: host.root_srvs.contains(&SLOT_MEMORY),
            structures: host.root_srvs.iter().any(|&s| sites::is_rtas_slot(s)),
            biased,
            structure_user,
            table_used,
            tables,
        }
    }

    /// Whether the shader adds the early bytes of root SRV `slot`'s raw view.
    pub(crate) fn biased(&self, slot: u8) -> bool {
        self.biased[usize::from(slot / 64)] & 1 << (slot % 64) != 0
    }
}

impl Stage {
    pub(crate) fn translated(&self) -> &Translated {
        if self.fallback {
            return self
                .shader
                .translate_unreplaced(self.quad)
                .expect("fallback translation was cached before pipeline construction");
        }
        if self.quad { self.shader.quad_translated() } else { self.shader.translated() }
            .expect("host pipelines are made from translated shaders")
    }
}

fn should_retry_without_replacement(device_healthy: bool, any_replaced: bool) -> bool {
    device_healthy && any_replaced
}

enum BuildOutcome {
    PassedOver,
    Refused,
}

fn translation(s: &Shader, quad: bool) -> Option<&Translated> {
    if quad { s.quad_translated() } else { s.translated() }
}

/// Precomputed shader-role bitflags on [`HostPipeline::role_flags`] so hot
/// draw/dispatch paths (`draw.rs`) avoid scanning `stages` string hashes.
pub(crate) const PIPE_RR_CAMERA: u8 = 1 << 0;
pub(crate) const PIPE_RR_HIT_DISTANCE: u8 = 1 << 1;
pub(crate) const PIPE_HUD_RADAR_STENCIL: u8 = 1 << 2;
pub(crate) const PIPE_HUD_MINIMAP: u8 = 1 << 3;
pub(crate) const PIPE_NATIVE_FRONTEND: u8 = 1 << 4;

fn role_flags_for_hashes<'a>(hashes: impl IntoIterator<Item = &'a str>) -> u8 {
    let mut flags = 0u8;
    let (mut minimap_a, mut minimap_b) = (false, false);
    let (mut front_a, mut front_b) = (false, false);
    for h in hashes {
        match h {
            "71883e40620a567a" => flags |= PIPE_RR_CAMERA,
            "63381c3250b287fa" => flags |= PIPE_RR_HIT_DISTANCE,
            "2372f66e8b65736f" => flags |= PIPE_HUD_RADAR_STENCIL,
            "67e814f3c3be6dac" => minimap_a = true,
            "46447d58f4954cd1" => minimap_b = true,
            "0602c2384acbb3b2" => front_a = true,
            "a78d088fa55aa495" => front_b = true,
            _ => {}
        }
    }
    if minimap_a && minimap_b {
        flags |= PIPE_HUD_MINIMAP;
    }
    if front_a && front_b {
        flags |= PIPE_NATIVE_FRONTEND;
    }
    flags
}

pub(crate) struct HostPipeline {
    /// A compute pipeline (else graphics).
    pub(crate) compute: bool,
    /// A mesh pipeline (graphics without vertex input).
    pub(crate) mesh: bool,
    /// Precomputed [`PIPE_*`] role bits derived from stage shader hashes.
    pub(crate) role_flags: u8,
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) root: ID3D12RootSignature,
    /// Pre-cast `IUnknown` handles so `State::bind` skips COM `QueryInterface` per switch.
    pub(crate) pso_unk: Option<windows::core::IUnknown>,
    pub(crate) root_unk: Option<windows::core::IUnknown>,
    /// Vertex, then pixel stage, or the compute stage.
    pub(crate) stages: Vec<Stage>,
    /// The vertex buffer slots it reads (bit per slot).
    pub(crate) slots: u32,
    pub(crate) inputs: Arc<[Input]>,
    #[allow(dead_code)]
    pub(crate) input_ranges: [(u8, u8); 32],
    /// Has the geometry stage that completes the console's rectangles
    /// (`larp_shader::emit::rect_list_gs`): its rectangle draws go out
    /// as the title gives them, three vertices a rectangle.
    pub(crate) rects: bool,
    /// Its shaders, for reports of slow submissions.
    pub(crate) name: String,
    /// Its depth, stencil, cull and blend state in short, for the frame
    /// listing (empty for compute).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) state: String,
    /// The title's sample count and sample mask for it (1 and all enabled for
    /// compute): what the quad sample mask is compared with
    /// (`crate::draw::State::quad_class`).
    pub(crate) samples: u32,
    pub(crate) sample_mask: u32,
    /// A quad mask variant (`super::quad_pipeline`) of a title pipeline with
    /// no pixel stage, which it was given (`super::quad_mask_stage`).
    pub(crate) quad_stage: bool,
    /// What the card's time spent in it goes under (`crate::cardzones::pipeline`): made at its
    /// first mark and kept for the run.
    pub(crate) card_name: std::sync::OnceLock<&'static str>,
}

/// How [`with_rect_fallback`] ended.
#[derive(Debug)]
enum Fallback<T> {
    /// Made, with the rectangle geometry stage if the `bool`.
    Made(T, bool),
    /// Its blob is on disk: not made now (`super::blobs::unless_on_disk`),
    /// and not refused.
    PassedOver,
    /// The host refused it.
    Refused(windows::core::Error),
}

/// A graphics pipeline by `make(with_gs)`: with the rectangle geometry
/// stage if `gs`, once more without it (after `retrying`) if the host
/// refused that. A creation `passed_over` says was passed over, the first
/// or the one without the geometry stage, is neither tried again nor
/// refused.
fn with_rect_fallback<T>(
    gs: bool,
    mut make: impl FnMut(bool) -> windows::core::Result<T>,
    passed_over: impl Fn() -> bool,
    retrying: impl FnOnce(),
) -> Fallback<T> {
    let made = make(gs);
    if made.is_err() && passed_over() {
        return Fallback::PassedOver;
    }
    let (made, gs) = match made {
        Err(_) if gs => {
            retrying();
            (make(false), false)
        }
        made => (made, gs),
    };
    match made {
        Ok(pso) => Fallback::Made(pso, gs),
        Err(_) if passed_over() => Fallback::PassedOver,
        Err(e) => Fallback::Refused(e),
    }
}

/// Hardware exception captured by the native C SEH guard (`d3d12ma/seh.c`)
/// during a direct C COM D3D12 driver PSO compilation call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SehFault {
    pub(super) code: u32,
    pub(super) addr: usize,
    pub(super) module: &'static str,
    pub(super) module_offset: usize,
    pub(super) fault_addr: usize,
}

const DRIVER_COMPILER_MODULES: [&str; 3] = ["nvgpucomp64.dll", "nvwgf2umx.dll", "amdxc64.dll"];

fn seh_module_name(module_id: u32) -> &'static str {
    module_id
        .checked_sub(1)
        .and_then(|i| DRIVER_COMPILER_MODULES.get(i as usize).copied())
        .unwrap_or("driver")
}

thread_local! {
    static LAST_SEH_FAULT: std::cell::Cell<Option<SehFault>> = const { std::cell::Cell::new(None) };
}

pub(super) fn take_last_seh_fault() -> Option<SehFault> {
    LAST_SEH_FAULT.with(|f| f.replace(None))
}

fn clear_last_seh_fault() {
    LAST_SEH_FAULT.with(|f| f.set(None));
}

fn record_seh_fault(fault: SehFault) {
    LAST_SEH_FAULT.with(|f| f.set(Some(fault)));
}

/// Parses `LARP_PIPELINE_SEH`: enabled by default; `0`, `off`, `false`, or `no`
/// (case-insensitive, trimmed) disables the C SEH driver crash isolator.
fn parse_pipeline_seh(value: Option<&str>) -> bool {
    !value.is_some_and(|v| {
        matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

fn pipeline_seh_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_pipeline_seh(std::env::var("LARP_PIPELINE_SEH").ok().as_deref());
        if !on {
            tracing::info!("host pipeline: C SEH driver PSO crash isolator disabled (LARP_PIPELINE_SEH=0)");
        }
        on
    })
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct RawSehFault {
    code: u32,
    caught: u32,
    instruction: usize,
    module_base: usize,
    fault_address: usize,
    module_id: u32,
    _pad: u32,
}

#[cfg(windows)]
unsafe extern "C" {
    fn larp_guard_compute(
        device: *mut std::ffi::c_void,
        desc: *const D3D12_COMPUTE_PIPELINE_STATE_DESC,
        iid: *const windows::core::GUID,
        out: *mut *mut std::ffi::c_void,
        fault: *mut RawSehFault,
    ) -> windows::core::HRESULT;
    fn larp_guard_graphics(
        device: *mut std::ffi::c_void,
        desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC,
        iid: *const windows::core::GUID,
        out: *mut *mut std::ffi::c_void,
        fault: *mut RawSehFault,
    ) -> windows::core::HRESULT;
    fn larp_guard_stream(
        device: *mut std::ffi::c_void,
        desc: *const D3D12_PIPELINE_STATE_STREAM_DESC,
        iid: *const windows::core::GUID,
        out: *mut *mut std::ffi::c_void,
        fault: *mut RawSehFault,
    ) -> windows::core::HRESULT;
}

/// Preserves exact D3D12 HRESULTs on ordinary failure and takes ownership of a
/// successfully created `ID3D12PipelineState` interface pointer.
#[cfg(windows)]
unsafe fn finish_guarded_pso(
    hr: windows::core::HRESULT,
    out: *mut std::ffi::c_void,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Type;
    hr.ok()?;
    // SAFETY: a successful call returned the requested `ID3D12PipelineState`.
    unsafe { ID3D12PipelineState::from_abi(out) }
}

/// Translates the result of a direct C COM SEH guard call: records driver
/// faults in thread-local storage for `pipeline::make` (`warm-bad.txt`), logs
/// a warning with driver module + offset, and returns `Err(E_FAIL)` on fault.
#[cfg(windows)]
unsafe fn finish_seh_call(
    kind: &str,
    name: &str,
    hr: windows::core::HRESULT,
    out: *mut std::ffi::c_void,
    raw: RawSehFault,
) -> windows::core::Result<ID3D12PipelineState> {
    if raw.caught != 0 {
        let module = seh_module_name(raw.module_id);
        let module_offset = raw.instruction.saturating_sub(raw.module_base);
        let fault = SehFault {
            code: raw.code,
            addr: raw.instruction,
            module,
            module_offset,
            fault_addr: raw.fault_address,
        };
        record_seh_fault(fault);
        tracing::warn!(
            kind,
            blob_name = name,
            module = fault.module,
            at = format_args!("{}+{:#x}", fault.module, fault.module_offset),
            exception_code = format_args!("{:#010x}", fault.code),
            exception_addr = format_args!("{:#x}", fault.addr),
            fault_addr = format_args!("{:#x}", fault.fault_addr),
            "host pipeline: caught hardware exception in D3D12 driver PSO compiler"
        );
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            &format!(
                "D3D12 driver PSO compiler hardware exception {:#010x} at {}+{:#x} ({:#x})",
                fault.code, fault.module, fault.module_offset, fault.addr
            ),
        ));
    }
    // SAFETY: caller requested `ID3D12PipelineState`.
    unsafe { finish_guarded_pso(hr, out) }
}

/// Guards `ID3D12Device::CreateComputePipelineState` via the pure-C COM SEH
/// wrapper (`d3d12ma/seh.c`) when `LARP_PIPELINE_SEH` is enabled.
///
/// # Safety
/// `desc` and all bytecodes/blobs it references must remain live for the call.
unsafe fn guarded_create_compute(
    device: &ID3D12Device,
    desc: &D3D12_COMPUTE_PIPELINE_STATE_DESC,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if !pipeline_seh_enabled() {
        // SAFETY: caller upholds D3D12 descriptor lifetime preconditions.
        return unsafe { device.CreateComputePipelineState(desc) };
    }
    #[cfg(windows)]
    {
        let mut out = std::ptr::null_mut();
        let mut fault = RawSehFault::default();
        // SAFETY: `device` is a live `ID3D12Device`, `desc` points at live data,
        // and `larp_guard_compute` invokes only the C COM vtable entry without
        // calling back into Rust.
        let hr = unsafe {
            larp_guard_compute(device.as_raw(), desc, &ID3D12PipelineState::IID, &mut out, &mut fault)
        };
        // SAFETY: `larp_guard_compute` requested `ID3D12PipelineState`.
        unsafe { finish_seh_call("compute", name, hr, out, fault) }
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        // SAFETY: caller upholds D3D12 descriptor lifetime preconditions.
        unsafe { device.CreateComputePipelineState(desc) }
    }
}

/// Guards `ID3D12Device::CreateGraphicsPipelineState` via the pure-C COM SEH
/// wrapper (`d3d12ma/seh.c`) when `LARP_PIPELINE_SEH` is enabled.
///
/// # Safety
/// `desc` and all bytecodes/blobs/input elements it references must remain live for the call.
unsafe fn guarded_create_graphics(
    device: &ID3D12Device,
    desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if !pipeline_seh_enabled() {
        // SAFETY: caller upholds D3D12 descriptor lifetime preconditions.
        return unsafe { device.CreateGraphicsPipelineState(desc) };
    }
    #[cfg(windows)]
    {
        let mut out = std::ptr::null_mut();
        let mut fault = RawSehFault::default();
        // SAFETY: `device` is a live `ID3D12Device`, `desc` points at live data,
        // and `larp_guard_graphics` invokes only the C COM vtable entry without
        // calling back into Rust.
        let hr = unsafe {
            larp_guard_graphics(device.as_raw(), desc, &ID3D12PipelineState::IID, &mut out, &mut fault)
        };
        // SAFETY: `larp_guard_graphics` requested `ID3D12PipelineState`.
        unsafe { finish_seh_call("graphics", name, hr, out, fault) }
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        // SAFETY: caller upholds D3D12 descriptor lifetime preconditions.
        unsafe { device.CreateGraphicsPipelineState(desc) }
    }
}

/// Guards `ID3D12Device2::CreatePipelineState` via the pure-C COM SEH wrapper
/// (`d3d12ma/seh.c`) when `LARP_PIPELINE_SEH` is enabled.
///
/// # Safety
/// `desc` and its subobject stream must remain live for the call.
unsafe fn guarded_create_stream(
    device: &ID3D12Device2,
    desc: &D3D12_PIPELINE_STATE_STREAM_DESC,
    kind: &str,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    if !pipeline_seh_enabled() {
        // SAFETY: caller upholds D3D12 stream descriptor lifetime preconditions.
        return unsafe { device.CreatePipelineState(desc) };
    }
    #[cfg(windows)]
    {
        let mut out = std::ptr::null_mut();
        let mut fault = RawSehFault::default();
        // SAFETY: `device` is a live `ID3D12Device2`, `desc` points at a live
        // subobject stream, and `larp_guard_stream` invokes only the C COM
        // vtable entry without calling back into Rust.
        let hr = unsafe {
            larp_guard_stream(device.as_raw(), desc, &ID3D12PipelineState::IID, &mut out, &mut fault)
        };
        // SAFETY: `larp_guard_stream` requested `ID3D12PipelineState`.
        unsafe { finish_seh_call(kind, name, hr, out, fault) }
    }
    #[cfg(not(windows))]
    {
        let _ = (kind, name);
        // SAFETY: caller upholds D3D12 stream descriptor lifetime preconditions.
        unsafe { device.CreatePipelineState(desc) }
    }
}

/// Logs a pipeline that gets no host pipeline, once per reason.
fn refuse(reason: &'static str, shaders: &[Arc<Shader>]) -> Option<HostPipeline> {
    static SEEN: std::sync::Mutex<Vec<&str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&reason) {
        seen.push(reason);
        tracing::warn!(?shaders, "host pipeline: none for this pipeline, {reason}");
    }
    None
}

impl HostPipeline {
    /// Whether consecutive graphics draws using this pipeline with unchanged
    /// host list, bindings, descriptors, and buffers can safely reuse the
    /// prior `State::bind` setup without re-recording root arguments or
    /// scanning descriptor tables.
    pub(crate) fn can_reuse_bind(&self) -> bool {
        !self.compute
            && self.stages.iter().all(|stage| {
                !stage.translated().stores
                    && !stage.plan.memory
                    && !stage.plan.structures
                    && !stage.walks_listed
                    && !stage.heap_structures
                    && stage.root_uavs.is_empty()
            })
    }

    /// Whether a cached graphics bind can apply partial root constant and
    /// root CBV/SRV updates without rescanning descriptor tables.
    pub(crate) fn can_partial_bind(&self) -> bool {
        self.can_reuse_bind()
            && self
                .stages
                .iter()
                .all(|stage| stage.plan.tables.iter().all(|table| table.indexed.is_empty()))
    }

    /// A host pipeline for vertex and pixel shaders with the graphics
    /// state `g`, or for one compute shader. With `quad`, the quad mask
    /// variant of the graphics one (`super::quad_pipeline`).
    pub(crate) fn new(shaders: &[Arc<Shader>], g: Option<&GraphicsState>, quad: bool) -> Option<HostPipeline> {
        let host = host()?;
        static IS_AMD: OnceLock<bool> = OnceLock::new();
        let is_amd = *IS_AMD.get_or_init(|| host.is_amd());
        Self::make_on(
            &host.device,
            is_amd,
            host.mesh_shaders(),
            host.depth_bounds(),
            || {
                host.log_messages();
            },
            shaders,
            g,
            quad,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn make_on(
        device: &ID3D12Device,
        is_amd: bool,
        mesh_shaders: bool,
        depth_bounds_supported: bool,
        log_messages: impl Fn(),
        shaders: &[Arc<Shader>],
        g: Option<&GraphicsState>,
        quad: bool,
    ) -> Option<HostPipeline> {
        let _zone = larp_tracy::zone!("host pipeline", "{shaders:?}");
        clear_last_seh_fault();
        // For the report when the host device is removed: what this thread
        // has on disk from here on.
        super::blobs::label(format!("{shaders:?}"));
        let find = |stage| shaders.iter().find(|s| s.stage == stage);
        let compute = match shaders {
            [cs] if cs.stage == "compute" => Some(cs),
            _ => None,
        };
        if compute.is_none()
            && shaders
                .iter()
                .any(|s| !matches!(s.stage, "vertex" | "pixel" | "mesh"))
        {
            return refuse(
                "only vertex, mesh, pixel and compute stages are translated",
                shaders,
            );
        }
        let mesh = find("mesh");
        if quad && compute.is_some() {
            return refuse("a quad mask variant of a compute pipeline", shaders);
        }
        // The variant's pixel stage where the pipeline has none.
        let quad_stage = match (quad, find("pixel"), mesh.or(find("vertex"))) {
            (true, None, Some(first)) => Some(super::quad_mask_stage(first, false)?),
            _ => None,
        };
        // Each stage, and whether it runs its program's quad mask variant.
        let stages = if let Some(cs) = compute {
            vec![(cs, D3D12_SHADER_VISIBILITY_ALL, false)]
        } else {
            let first = match (mesh, find("vertex")) {
                (Some(ms), _) => (ms, D3D12_SHADER_VISIBILITY_MESH, false),
                (None, Some(vs)) => (vs, D3D12_SHADER_VISIBILITY_VERTEX, false),
                (None, None) => return refuse("no vertex or mesh shader", shaders),
            };
            let mut stages = vec![first];
            stages.extend(find("pixel").map(|ps| (ps, D3D12_SHADER_VISIBILITY_PIXEL, quad)));
            stages.extend(quad_stage.as_ref().map(|ps| (ps, D3D12_SHADER_VISIBILITY_PIXEL, false)));
            stages
        };
        if mesh.is_some() && !mesh_shaders {
            return refuse("the host GPU has no mesh shaders (or no shader model 6.6)", shaders);
        }
        for &(s, _, quad) in &stages {
            translation(s, quad)?;
        }
        // The synthetic pixel stage is last, after the first stage it matches.
        let quad_stage_index = quad_stage.as_ref().map(|_| stages.len() - 1);
        let try_build = |build_stages, fallbacks| {
            Self::build_once(
                device,
                is_amd,
                depth_bounds_supported,
                &log_messages,
                shaders,
                build_stages,
                compute.is_some(),
                mesh.is_some(),
                quad_stage.is_some(),
                g,
                quad,
                fallbacks,
            )
        };
        match try_build(&stages, None) {
            Ok(pso) => Some(pso),
            Err(BuildOutcome::PassedOver) => None,
            Err(BuildOutcome::Refused) => {
                let any_replaced = stages
                    .iter()
                    .any(|&(s, _, q)| translation(s, q).is_some_and(|t| t.replaced));
                // SAFETY: plain COM query on a live device.
                let healthy = unsafe { device.GetDeviceRemovedReason() }.is_ok();
                if !should_retry_without_replacement(healthy, any_replaced) {
                    return None;
                }
                let fallbacks: Vec<bool> = stages
                    .iter()
                    .map(|&(s, _, q)| {
                        translation(s, q).is_some_and(|t| t.replaced) && s.translate_unreplaced(q).is_some()
                    })
                    .collect();
                if !fallbacks.iter().any(|&fallback| fallback) {
                    return None;
                }
                // The synthetic pixel stage's input signature came from the
                // first stage. Rebuild it when that stage uses its fallback.
                let fallback_quad_stage = if quad_stage_index.is_some() && fallbacks[0] {
                    Some(super::quad_mask_stage(stages[0].0, true)?)
                } else {
                    None
                };
                let mut fallback_stages = stages.clone();
                if let (Some(index), Some(stage)) = (quad_stage_index, fallback_quad_stage.as_ref()) {
                    fallback_stages[index].0 = stage;
                }
                tracing::warn!(
                    ?shaders,
                    "host pipeline: refused with shader replacement on healthy device, retrying with translated stages"
                );
                try_build(&fallback_stages, Some(fallbacks)).ok()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_once(
        device: &ID3D12Device,
        is_amd: bool,
        depth_bounds_supported: bool,
        log_messages: &dyn Fn(),
        shaders: &[Arc<Shader>],
        stages: &[(&Arc<Shader>, D3D12_SHADER_VISIBILITY, bool)],
        is_compute: bool,
        is_mesh: bool,
        has_quad_stage: bool,
        g: Option<&GraphicsState>,
        quad: bool,
        fallbacks: Option<Vec<bool>>,
    ) -> Result<HostPipeline, BuildOutcome> {
        fn stage_translation<'a>(
            fallbacks: Option<&[bool]>,
            k: usize,
            shader: &'a Shader,
            quad: bool,
        ) -> Option<&'a Translated> {
            if fallbacks.is_some_and(|v| v[k]) {
                shader.translate_unreplaced(quad)
            } else {
                translation(shader, quad)
            }
        }
        let fb = fallbacks.as_deref();

        // A VS pipeline the title makes for rectangles gets a geometry stage
        // that completes each one from the three vertices the vertex shader
        // made. Computed before the root signature so GS root access is only
        // denied when no geometry shader is attached, and so unified root
        // signatures are never selected when a geometry shader is attached.
        let mut rect_gs = None;
        if !is_compute && !is_mesh && g.is_some_and(|g| g.topology.0 == RECTANGLES) {
            let ps = stages.get(1).and_then(|&(s, _, q)| stage_translation(fb, 1, s, q));
            let vs = &stage_translation(fb, 0, stages[0].0, stages[0].2)
                .ok_or(BuildOutcome::Refused)?
                .host
                .dxil;
            match larp_shader::emit::rect_list_gs(vs, ps.map(|t| &t.host.dxil[..])) {
                Ok(gs) => rect_gs = Some(gs),
                Err(e) => tracing::warn!(error = %e, ?shaders, "rectangle geometry stage: not made, the draws fall back"),
            }
        }
        let make_stage = |shader: &Arc<Shader>, translated: &Translated, quad: bool, fallback: bool| {
            let t = &translated.host;
            let user_slot_mask = t.user_data.iter().fold(0u64, |mask, u| {
                if u.slot < 64
                    && (u.root == larp_shader::RootType::Other(larp_shader::emit::USER_VIEW_BIAS)
                        || !matches!(u.root, larp_shader::RootType::Table | larp_shader::RootType::Other(_)))
                {
                    mask | (1u64 << u.slot)
                } else {
                    mask
                }
            });
            let root_view_mask = t.root_cbvs.iter().fold(0u64, |mask, &s| {
                if s < 64 { mask | (1u64 << s) } else { mask }
            }) | t.root_srvs.iter().fold(0u64, |mask, &s| {
                if s < 64 && !is_internal_srv(s) { mask | (1u64 << s) } else { mask }
            });
            Stage {
                shader: shader.clone(),
                user_data: None,
                root_cbvs: Vec::new(),
                root_srvs: Vec::new(),
                root_uavs: Vec::new(),
                walks_listed: !t.root_srvs.iter().any(|&s| larp_shader::emit::sites::is_rtas_slot(s))
                    && u64::from_str_radix(&shader.hash, 16).is_ok_and(larp_shader::emit::sites::listed),
                heap_structures: !fallback && crate::shader_replace::heap_structures(&shader.hash),
                quad,
                fallback,
                user_slot_mask,
                root_view_mask,
                plan: Plan::of(translated),
            }
        };
        // Keep AMD on its bespoke root-signature path; on non-AMD (NVIDIA + Intel),
        // use the 3 shared Unified Root Signatures.
        let unified_candidate = if is_amd {
            None
        } else if is_compute {
            Some(UnifiedKind::Compute)
        } else if is_mesh {
            Some(UnifiedKind::Mesh)
        } else if rect_gs.is_none() {
            Some(UnifiedKind::Vertex)
        } else {
            None
        };
        let unified = unified_candidate.filter(|&kind| {
            stages
                .iter()
                .enumerate()
                .all(|(k, &(s, vis, q))| stage_translation(fb, k, s, q).is_some_and(|t| unified_stage_fits(kind, vis, t)))
        });

        let mut bound = Vec::with_capacity(stages.len());
        let (root, root_blob) = if let Some(unified_kind) = unified {
            for (k, &(shader, visibility, quad)) in stages.iter().enumerate() {
                let fallback = fallbacks.as_ref().is_some_and(|v| v[k]);
                let translated = stage_translation(fb, k, shader, quad).ok_or(BuildOutcome::Refused)?;
                let t = &translated.host;
                let mut stage = make_stage(shader, translated, quad, fallback);
                let dwords = t.user_data_dwords();
                if dwords > 0 {
                    let (param, _) = unified_user_data_param(unified_kind, visibility).ok_or(BuildOutcome::Refused)?;
                    stage.user_data = Some((param, dwords));
                }
                for &slot in &t.root_srvs {
                    let param = unified_srv_param(unified_kind, visibility, slot).ok_or(BuildOutcome::Refused)?;
                    stage.root_srvs.push((slot, param));
                }
                for &slot in &t.root_uavs {
                    let param = unified_uav_param(unified_kind, visibility, slot).ok_or(BuildOutcome::Refused)?;
                    stage.root_uavs.push((slot, param));
                }
                bound.push(stage);
            }
            // All canonical static samplers are declared in the unified root
            // signature; record their primed places (and NVIDIA driver-cache
            // sentinel) before creating the root.
            let places = super::samplers::places(device, &super::samplers::title_samplers());
            let sentinel = super::samplers::sentinel(&places);
            let (root, mut root_blob) = match unified_root(device, unified_kind, sentinel) {
                Ok(root) => root,
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, kind = ?unified_kind, "unified host root signature: refused");
                    return Err(BuildOutcome::Refused);
                }
            };
            // Only names the cached blobs from here on.
            root_blob.extend(places);
            (root, root_blob)
        } else {
            // Bespoke root signature fallback (AMD or shaders outside the unified envelope).
            let mut params: Vec<D3D12_ROOT_PARAMETER1> = Vec::new();
            // The ranges table parameters point at, alive until the root
            // signature is made.
            let mut ranges: Vec<Box<D3D12_DESCRIPTOR_RANGE1>> = Vec::new();
            let mut samplers = Vec::new();
            // Where the driver keeps the static samplers (`super::samplers`).
            let mut places = Vec::new();
            for (k, &(shader, visibility, quad)) in stages.iter().enumerate() {
                let fallback = fallbacks.as_ref().is_some_and(|v| v[k]);
                let translated = stage_translation(fb, k, shader, quad).ok_or(BuildOutcome::Refused)?;
                let t = &translated.host;
                let mut stage = make_stage(shader, translated, quad, fallback);
                let dwords = t.user_data_dwords();
                if dwords > 0 {
                    stage.user_data = Some((params.len() as u32, dwords));
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            Constants: D3D12_ROOT_CONSTANTS {
                                ShaderRegister: 0,
                                RegisterSpace: USER_DATA_SPACE,
                                Num32BitValues: dwords,
                            },
                        },
                        ShaderVisibility: visibility,
                    });
                }
                for (slots, kind, out) in [
                    (
                        &t.root_cbvs,
                        D3D12_ROOT_PARAMETER_TYPE_CBV,
                        &mut stage.root_cbvs,
                    ),
                    (
                        &t.root_srvs,
                        D3D12_ROOT_PARAMETER_TYPE_SRV,
                        &mut stage.root_srvs,
                    ),
                    (
                        &t.root_uavs,
                        D3D12_ROOT_PARAMETER_TYPE_UAV,
                        &mut stage.root_uavs,
                    ),
                ] {
                    for &slot in slots {
                        let uav = kind == D3D12_ROOT_PARAMETER_TYPE_UAV;
                        // A one-view table: the title's root UAVs, a view of
                        // the buffer's host copy whose size bounds the shader's
                        // writes, and our table lists (`SLOT_TABLES`), which the
                        // view of the scratch chunk bounds. Everything else is a
                        // root descriptor: the title's root SRVs and constant
                        // views, at their bytes in the host copy
                        // (`crate::draw`), and ours (the tables of strides and
                        // of raw view shifts, the directory of title memory by
                        // address and its fault notes, ray tracing's).
                        let tabled = if uav {
                            !(slot == larp_shader::emit::SLOT_FAULTS
                                || slot == larp_shader::emit::sites::SLOT_RT_COUNTS
                                || crate::rt::is_positions_slot(slot))
                        } else {
                            kind == D3D12_ROOT_PARAMETER_TYPE_SRV && slot == larp_shader::emit::SLOT_TABLES
                        };
                        if tabled {
                            let flags = if uav {
                                D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE
                                    | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE
                            } else {
                                D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
                                    | D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS
                            };
                            ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                                RangeType: if uav {
                                    D3D12_DESCRIPTOR_RANGE_TYPE_UAV
                                } else {
                                    D3D12_DESCRIPTOR_RANGE_TYPE_SRV
                                },
                                NumDescriptors: 1,
                                BaseShaderRegister: u32::from(slot),
                                RegisterSpace: ROOT_CBV_SPACE,
                                Flags: flags,
                                OffsetInDescriptorsFromTableStart: 0,
                            }));
                            let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last().expect("just pushed");
                            out.push((slot, params.len() as u32));
                            params.push(D3D12_ROOT_PARAMETER1 {
                                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                                        NumDescriptorRanges: 1,
                                        pDescriptorRanges: range,
                                    },
                                },
                                ShaderVisibility: visibility,
                            });
                            continue;
                        }
                        out.push((slot, params.len() as u32));
                        params.push(D3D12_ROOT_PARAMETER1 {
                            ParameterType: kind,
                            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                                    ShaderRegister: u32::from(slot),
                                    RegisterSpace: ROOT_CBV_SPACE,
                                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                                },
                            },
                            ShaderVisibility: visibility,
                        });
                    }
                }
                places.extend(super::samplers::places(device, &t.static_samplers));
                // Translated shaders whose static samplers all map distinctly into
                // `TITLE_SAMPLERS` emit canonical `s<title_idx>` registers in DXIL;
                // replacement shaders and unlisted/duplicate sets emit sequential `s0..`.
                let canonical_regs = (!translated.replaced)
                    .then(|| larp_shader::emit::canonical_sampler_regs(&t.static_samplers))
                    .flatten();
                for (n, s) in t.static_samplers.iter().enumerate() {
                    let reg = canonical_regs.as_ref().map_or(n as u32, |r| r[n]);
                    samplers.push(D3D12_STATIC_SAMPLER_DESC {
                        Filter: D3D12_FILTER(s.filter as i32),
                        AddressU: D3D12_TEXTURE_ADDRESS_MODE(s.address[0] as i32),
                        AddressV: D3D12_TEXTURE_ADDRESS_MODE(s.address[1] as i32),
                        AddressW: D3D12_TEXTURE_ADDRESS_MODE(s.address[2] as i32),
                        MipLODBias: s.mip_lod_bias,
                        MaxAnisotropy: s.max_anisotropy,
                        ComparisonFunc: D3D12_COMPARISON_FUNC(s.comparison as i32),
                        BorderColor: D3D12_STATIC_BORDER_COLOR(s.border as i32),
                        MinLOD: s.min_lod,
                        MaxLOD: s.max_lod,
                        ShaderRegister: reg,
                        RegisterSpace: SAMPLER_SPACE,
                        ShaderVisibility: visibility,
                    });
                }
                bound.push(stage);
            }
            // Also carry the sampler places in the serialized root signature so
            // NVIDIA's driver cache cannot serve pre-#1858 entries (or another run's
            // places), and already-poisoned v1.2.2/v1.2.3 blobs are bypassed.
            samplers.extend(super::samplers::sentinel(&places));
            let root_kind = if is_compute {
                RootKind::Compute
            } else if is_mesh {
                RootKind::Mesh
            } else {
                RootKind::Vertex { has_gs: rect_gs.is_some() }
            };
            let (root, mut root_blob) = match root_signature(device, &params, &samplers, root_kind) {
                Ok(root) => root,
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, "host root signature: refused");
                    return Err(BuildOutcome::Refused);
                }
            };
            // Only names the cached blobs from here on.
            root_blob.extend(places);
            (root, root_blob)
        };
        let code = |i: usize| {
            bound.get(i).map_or(
                D3D12_SHADER_BYTECODE::default(),
                |s| {
                    let t = s.translated();
                    D3D12_SHADER_BYTECODE {
                        pShaderBytecode: t.host.dxil.as_ptr().cast(),
                        BytecodeLength: t.host.dxil.len(),
                    }
                },
            )
        };
        // The same code as bytes for the pipeline's name on disk, borrowed
        // (a stage's DXIL runs to hundreds of kilobytes).
        let dxil = |i: usize| code_slice(bound.get(i).map(Stage::translated));
        if is_compute {
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                // SAFETY: a borrowed pointer the description never releases.
                pRootSignature: unsafe { std::mem::transmute_copy(&root) },
                CS: code(0),
                ..Default::default()
            };
            let name = super::blobs::name("compute", &root_blob, &[dxil(0)], "");
            // Before the host compiles it: a crash in the driver's compiler
            // leaves this line without the "made" line after it.
            tracing::trace!(?shaders, "host pipeline: creating");
            let made = super::blobs::pipeline(
                &name,
                "compute",
                |cached| {
                    let desc = with_cached(&desc, cached, |d, c| d.CachedPSO = c);
                    // SAFETY: the description points at live data; the cached
                    // blob outlives the call; C SEH invokes the COM call directly.
                    unsafe { guarded_create_compute(device, &*desc, &name) }
                },
            );
            let pso = match made {
                Ok(pso) => {
                    clear_last_seh_fault();
                    pso
                }
                Err(_) if super::blobs::passed_over() => return Err(BuildOutcome::PassedOver),
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, "host pipeline: refused");
                    log_messages();
                    return Err(BuildOutcome::Refused);
                }
            };
            tracing::trace!(?shaders, "host pipeline: made");
            crate::host::name(&pso, || format!("{shaders:?}"));
            let pso_unk = pso.cast::<windows::core::IUnknown>().ok();
            let root_unk = root.cast::<windows::core::IUnknown>().ok();
            let role_flags = role_flags_for_hashes(bound.iter().map(|s| s.shader.hash.as_str()));
            return Ok(HostPipeline {
                compute: true,
                mesh: false,
                role_flags,
                pso,
                root,
                pso_unk,
                root_unk,
                stages: bound,
                name: format!("{shaders:?}"),
                slots: 0,
                inputs: Vec::new().into(),
                input_ranges: [(0, 0); 32],
                rects: false,
                state: String::new(),
                samples: 1,
                sample_mask: u32::MAX,
                quad_stage: false,
                card_name: std::sync::OnceLock::new(),
            });
        }
        let Some(g) = g else {
            refuse("graphics state not kept (plain description)", shaders);
            return Err(BuildOutcome::Refused);
        };
        let depth_bounds = if g.depth_bounds {
            if depth_bounds_supported {
                true
            } else {
                static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                    tracing::warn!(
                        "depth bounds test: a pipeline enables it and the host GPU does not support it, its draws pass \
                         at every depth"
                    );
                }
                false
            }
        } else {
            false
        };
        // The variant's sample mask: all enabled, the quad mask in its place.
        let sample_mask = if quad { u32::MAX } else { g.sample_mask };
        let state = if quad { format!("{} quad mask", g.describe()) } else { g.describe() };
        if is_mesh {
            // "triangles": the stream names its topology (`mesh_pipeline`).
            let name = super::blobs::name("mesh triangles", &root_blob, &[dxil(0), dxil(1)], &state);
            // Before the host compiles it: a crash in the driver's compiler
            // leaves this line without the "made" line after it.
            tracing::trace!(?shaders, "host pipeline: creating");
            let pso = match mesh_pipeline(device, &root, code(0), code(1), g, sample_mask, depth_bounds, &name) {
                Ok(pso) => {
                    clear_last_seh_fault();
                    pso
                }
                // Its blob is on disk: not made now (`super::blobs::unless_on_disk`).
                Err(_) if super::blobs::passed_over() => return Err(BuildOutcome::PassedOver),
                Err(e) => {
                    tracing::warn!(error = %e, ?shaders, "host mesh pipeline: refused");
                    log_messages();
                    return Err(BuildOutcome::Refused);
                }
            };
            tracing::trace!(?shaders, "host mesh pipeline: made");
            crate::host::name(&pso, || format!("{shaders:?}"));
            let pso_unk = pso.cast::<windows::core::IUnknown>().ok();
            let root_unk = root.cast::<windows::core::IUnknown>().ok();
            let role_flags = role_flags_for_hashes(bound.iter().map(|s| s.shader.hash.as_str()));
            return Ok(HostPipeline {
                compute: false,
                mesh: true,
                role_flags,
                pso,
                root,
                pso_unk,
                root_unk,
                stages: bound,
                name: format!("{shaders:?}"),
                slots: 0,
                inputs: Vec::new().into(),
                input_ranges: [(0, 0); 32],
                rects: false,
                state: String::new(),
                samples: g.samples.Count.max(1),
                sample_mask: g.sample_mask,
                quad_stage: has_quad_stage,
                card_name: std::sync::OnceLock::new(),
            });
        }

        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed pointer the description never releases.
            pRootSignature: unsafe { std::mem::transmute_copy(&root) },
            VS: code(0),
            PS: code(1),
            GS: rect_gs.as_ref().map_or(D3D12_SHADER_BYTECODE::default(), |gs| {
                D3D12_SHADER_BYTECODE {
                    pShaderBytecode: gs.as_ptr().cast(),
                    BytecodeLength: gs.len(),
                }
            }),
            BlendState: host_blend(&g.blend, &g.targets),
            SampleMask: sample_mask,
            RasterizerState: g.rasterizer,
            DepthStencilState: g.depth,
            InputLayout: D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: g.inputs.as_ptr(),
                NumElements: g.inputs.len() as u32,
            },
            IBStripCutValue: g.strip_cut,
            // The console's rectangle and quad types draw as triangles on
            // the host (see `draw`).
            PrimitiveTopologyType: match g.topology.0 {
                RECTANGLES | QUADS => D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                _ => g.topology,
            },
            NumRenderTargets: g.targets.NumRenderTargets,
            RTVFormats: g.targets.RTFormats,
            DSVFormat: g.depth_format,
            SampleDesc: g.samples,
            ..Default::default()
        };
        // A pipeline with the geometry stage has a name of its own on
        // disk; the others keep theirs.
        let name = |gs: Option<&Vec<u8>>| match gs {
            Some(gs) => super::blobs::name("graphics rectangles", &root_blob, &[dxil(0), dxil(1), &gs[..]], &state),
            None => super::blobs::name("graphics", &root_blob, &[dxil(0), dxil(1)], &state),
        };
        let make = |desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC, name: &str| {
            if depth_bounds {
                return graphics_depth_bounds_pipeline(device, &root, desc, g.depth1(), name);
            }
            super::blobs::pipeline(
                name,
                "graphics",
                |cached| {
                    let desc = with_cached(desc, cached, |d, c| d.CachedPSO = c);
                    // SAFETY: the description points at live data; the cached
                    // blob outlives the call; C SEH invokes the COM call directly.
                    unsafe { guarded_create_graphics(device, &*desc, name) }
                },
            )
        };
        // Before the host compiles it: a crash in the driver's compiler
        // leaves this line without the "made" line after it.
        tracing::trace!(?shaders, "host pipeline: creating");
        let made = with_rect_fallback(
            rect_gs.is_some(),
            |with_gs| {
                if !with_gs {
                    desc.GS = D3D12_SHADER_BYTECODE::default();
                }
                make(&desc, &name(rect_gs.as_ref().filter(|_| with_gs)))
            },
            super::blobs::passed_over,
            || {
                tracing::warn!(?shaders, "host pipeline: refused with the rectangle geometry stage, made again without it");
                log_messages();
            },
        );
        let pso = match made {
            Fallback::Made(pso, with_gs) => {
                clear_last_seh_fault();
                if !with_gs {
                    rect_gs = None;
                }
                pso
            }
            // Its blob is on disk: not made now (`super::blobs::unless_on_disk`).
            Fallback::PassedOver => return Err(BuildOutcome::PassedOver),
            Fallback::Refused(e) => {
                tracing::warn!(error = %e, ?shaders, "host pipeline: refused");
                log_messages();
                return Err(BuildOutcome::Refused);
            }
        };
        tracing::trace!(?shaders, "host pipeline: made");
        crate::host::name(&pso, || format!("{shaders:?}"));
        tracing::trace!(
            ?shaders,
            depth = ?g.depth,
            depth_bounds,
            dsv = g.depth_format.0,
            targets = ?&g.targets.RTFormats[..g.targets.NumRenderTargets.min(8) as usize],
            blend = ?g.blend.RenderTarget[0],
            cull = g.rasterizer.CullMode.0,
            "host pipeline: graphics state"
        );
        let (inputs, input_ranges) = input_layout(g.elements());
        let pso_unk = pso.cast::<windows::core::IUnknown>().ok();
        let root_unk = root.cast::<windows::core::IUnknown>().ok();
        let role_flags = role_flags_for_hashes(bound.iter().map(|s| s.shader.hash.as_str()));
        Ok(HostPipeline {
            compute: false,
            mesh: false,
            role_flags,
            pso,
            root,
            pso_unk,
            root_unk,
            stages: bound,
            name: format!("{shaders:?}"),
            slots: g.slots(),
            inputs,
            input_ranges,
            rects: rect_gs.is_some(),
            samples: g.samples.Count.max(1),
            sample_mask: g.sample_mask,
            quad_stage: has_quad_stage,
            card_name: std::sync::OnceLock::new(),
            state: {
                let (d, r, b) = (&g.depth, &g.rasterizer, &g.blend.RenderTarget[0]);
                let face = |f: &D3D12_DEPTH_STENCILOP_DESC| {
                    format!(
                        "fail {} depth-fail {} pass {} func {}",
                        f.StencilFailOp.0, f.StencilDepthFailOp.0, f.StencilPassOp.0, f.StencilFunc.0
                    )
                };
                let bounds = if depth_bounds { " bounds true" } else { "" };
                format!(
                    "depth {} write {} func {}{bounds}; stencil {} read {:#x} write {:#x} front [{}] back [{}]; cull {} front-ccw {}; blend {} src {} dst {} op {} mask {:#x}",
                    d.DepthEnable.as_bool(),
                    d.DepthWriteMask.0,
                    d.DepthFunc.0,
                    d.StencilEnable.as_bool(),
                    d.StencilReadMask,
                    d.StencilWriteMask,
                    face(&d.FrontFace),
                    face(&d.BackFace),
                    r.CullMode.0,
                    r.FrontCounterClockwise.as_bool(),
                    b.BlendEnable.as_bool(),
                    b.SrcBlend.0,
                    b.DestBlend.0,
                    b.BlendOp.0,
                    b.RenderTargetWriteMask
                )
            },
        })
    }
}

/// The host's cached pipeline in `cached` (none: an empty one), as a
/// description or a stream gives it at creation (`pipeline::blobs`).
fn cached_pso(cached: Option<&[u8]>) -> D3D12_CACHED_PIPELINE_STATE {
    cached.map_or(D3D12_CACHED_PIPELINE_STATE::default(), |bytes| D3D12_CACHED_PIPELINE_STATE {
        pCachedBlob: bytes.as_ptr().cast(),
        CachedBlobSizeInBytes: bytes.len(),
    })
}

/// A copy of `desc` with `cached` set in it by `set` (`pipeline::blobs`).
/// Bit for bit, and never dropped: the description's root signature is a
/// borrowed pointer that neither copy releases.
fn with_cached<D>(
    desc: &D,
    cached: Option<&[u8]>,
    set: impl FnOnce(&mut D, D3D12_CACHED_PIPELINE_STATE),
) -> std::mem::ManuallyDrop<D> {
    // SAFETY: a plain description; the copy is never dropped (above).
    let mut copy = std::mem::ManuallyDrop::new(unsafe { std::ptr::read(desc) });
    set(&mut copy, cached_pso(cached));
    copy
}

/// A stream subobject: its type, then its description, pointer-aligned.
#[repr(C, align(8))]
struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

fn stream_pipeline<S>(
    device: &ID3D12Device,
    stream: &mut S,
    name: &str,
    kind: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    /// The stream with a cached pipeline after its subobjects
    /// (`pipeline::blobs`).
    #[repr(C)]
    struct Cached<S> {
        stream: std::mem::ManuallyDrop<S>,
        cached: Sub<D3D12_CACHED_PIPELINE_STATE>,
    }
    let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
        SizeInBytes: size_of::<S>(),
        pPipelineStateSubobjectStream: std::ptr::from_mut(stream).cast(),
    };
    let cast;
    let device = match device2(device) {
        Some(device) => device,
        None => {
            cast = device.cast::<ID3D12Device2>()?;
            &cast
        }
    };
    super::blobs::pipeline(
        name,
        kind,
        |cached| match cached {
            // SAFETY: the stream holds whole subobjects pointing at live data;
            // C SEH invokes the COM call directly.
            None => unsafe { guarded_create_stream(device, &desc, kind, name) },
            Some(_) => {
                let mut with = Cached {
                    // SAFETY: subobjects of plain data and borrowed
                    // pointers, copied bit for bit and never dropped.
                    stream: std::mem::ManuallyDrop::new(unsafe { std::ptr::read(&*stream) }),
                    cached: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, cached_pso(cached)),
                };
                let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
                    SizeInBytes: size_of::<Cached<S>>(),
                    pPipelineStateSubobjectStream: std::ptr::from_mut(&mut with).cast(),
                };
                // SAFETY: as above; the cached blob outlives the call.
                unsafe { guarded_create_stream(device, &desc, kind, name) }
            }
        },
    )
}

/// The host device's `ID3D12Device2`, asked of it once rather than at each
/// stream pipeline (mesh pipelines and those with the depth bounds test).
/// Shared between threads: D3D12 devices are free-threaded (as `make`'s
/// `Pending` relies on), and the binding marks the interface `Send + Sync`.
struct Device2(ID3D12Device2);

/// The `ID3D12Device2` of `device` if it is the device the first stream
/// pipeline was made on and has one; `None` for any other (a test's second
/// device), whose caller asks it afresh. The kept interface holds a
/// reference on that device, so its address is never reused by another.
fn device2(device: &ID3D12Device) -> Option<&'static ID3D12Device2> {
    use windows::core::Interface;
    static DEVICE2: OnceLock<(usize, Option<Device2>)> = OnceLock::new();
    let raw = device.as_raw() as usize;
    let (saved, device2) = DEVICE2.get_or_init(|| (raw, device.cast::<ID3D12Device2>().ok().map(Device2)));
    if *saved == raw { device2.as_ref().map(|d| &d.0) } else { None }
}

/// A graphics pipeline enabling the depth bounds test: `D3D12_GRAPHICS_PIPELINE_STATE_DESC`
/// has no field for `DepthBoundsTestEnable`, so it is created and loaded as a
/// pipeline-state stream with `DEPTH_STENCIL1`.
fn graphics_depth_bounds_pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    d: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    depth: D3D12_DEPTH_STENCIL_DESC1,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    #[repr(C)]
    struct Stream {
        root: Sub<*mut std::ffi::c_void>,
        vs: Sub<D3D12_SHADER_BYTECODE>,
        ps: Sub<D3D12_SHADER_BYTECODE>,
        blend: Sub<D3D12_BLEND_DESC>,
        mask: Sub<u32>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D3D12_DEPTH_STENCIL_DESC1>,
        input: Sub<D3D12_INPUT_LAYOUT_DESC>,
        strip_cut: Sub<D3D12_INDEX_BUFFER_STRIP_CUT_VALUE>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        dsv: Sub<DXGI_FORMAT>,
        samples: Sub<DXGI_SAMPLE_DESC>,
    }
    #[repr(C)]
    struct StreamGs {
        base: Stream,
        gs: Sub<D3D12_SHADER_BYTECODE>,
    }
    let targets = D3D12_RT_FORMAT_ARRAY {
        RTFormats: d.RTVFormats,
        NumRenderTargets: d.NumRenderTargets,
    };
    let base = Stream {
        root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
        vs: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, d.VS),
        ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, d.PS),
        blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, d.BlendState),
        mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, d.SampleMask),
        raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, d.RasterizerState),
        depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, depth),
        input: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT, d.InputLayout),
        strip_cut: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE, d.IBStripCutValue),
        topology: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, d.PrimitiveTopologyType),
        targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, targets),
        dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, d.DSVFormat),
        samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, d.SampleDesc),
    };
    if d.GS.pShaderBytecode.is_null() {
        let mut stream = base;
        stream_pipeline(device, &mut stream, name, "graphics")
    } else {
        let mut stream = StreamGs {
            base,
            gs: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS, d.GS),
        };
        stream_pipeline(device, &mut stream, name, "graphics")
    }
}

/// A mesh pipeline from the title's graphics state: the pipeline-state
/// stream form (no input layout).
///
/// The stream names a triangle topology, which D3D12 does not need for a
/// mesh shader but the debug layer wants to agree with the shader (1323).
/// The translation makes triangle mesh shaders only (`mesh_prologue`
/// refuses others).
fn mesh_pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    ms: D3D12_SHADER_BYTECODE,
    ps: D3D12_SHADER_BYTECODE,
    g: &GraphicsState,
    sample_mask: u32,
    depth_bounds: bool,
    name: &str,
) -> windows::core::Result<ID3D12PipelineState> {
    use windows::core::Interface;
    #[repr(C)]
    struct Stream<D> {
        root: Sub<*mut std::ffi::c_void>,
        ms: Sub<D3D12_SHADER_BYTECODE>,
        ps: Sub<D3D12_SHADER_BYTECODE>,
        blend: Sub<D3D12_BLEND_DESC>,
        mask: Sub<u32>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        dsv: Sub<DXGI_FORMAT>,
        samples: Sub<DXGI_SAMPLE_DESC>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
    }
    let build = |depth: Sub<_>| {
        let mut stream = Stream {
            root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
            ms: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms),
            ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps),
            blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, host_blend(&g.blend, &g.targets)),
            mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask),
            raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, g.rasterizer),
            depth,
            targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, g.targets),
            dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, g.depth_format),
            samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, g.samples),
            topology: Sub(
                D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ),
        };
        stream_pipeline(device, &mut stream, name, "mesh")
    };
    if depth_bounds {
        let mut stream = Stream {
            root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
            ms: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms),
            ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps),
            blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, host_blend(&g.blend, &g.targets)),
            mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask),
            raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, g.rasterizer),
            depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, g.depth1()),
            targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, g.targets),
            dsv: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, g.depth_format),
            samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, g.samples),
            topology: Sub(
                D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ),
        };
        stream_pipeline(device, &mut stream, name, "mesh")
    } else {
        build(Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, g.depth))
    }
}

/// The bytes of a stage's shader code, borrowed from its translation (none
/// for an absent stage): what [`HostPipeline::new`]'s `code` points the
/// description at.
fn code_slice(t: Option<&Translated>) -> &[u8] {
    t.map_or(&[], |t| &t.host.dxil[..])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnifiedKind {
    /// Mesh + optional Pixel (50 DW, all canonical `TITLE_SAMPLERS`).
    Mesh,
    /// Vertex + optional Pixel without rectangle GS (52 DW, all canonical `TITLE_SAMPLERS`).
    Vertex,
    /// Compute (49 DW, all canonical `TITLE_SAMPLERS`).
    Compute,
}

fn uses_canonical_samplers(translated: &Translated) -> bool {
    let samplers = &translated.host.static_samplers;
    samplers.is_empty()
        || (!translated.replaced && larp_shader::emit::canonical_sampler_regs(samplers).is_some())
}

fn unified_user_data_param(kind: UnifiedKind, visibility: D3D12_SHADER_VISIBILITY) -> Option<(u32, u32)> {
    match (kind, visibility) {
        (UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_MESH) => Some((0, 20)),
        (UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_PIXEL) => Some((1, 20)),
        (UnifiedKind::Vertex, D3D12_SHADER_VISIBILITY_VERTEX) => Some((0, 20)),
        (UnifiedKind::Vertex, D3D12_SHADER_VISIBILITY_PIXEL) => Some((1, 20)),
        (UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL) => Some((0, 24)),
        _ => None,
    }
}

fn unified_srv_param(kind: UnifiedKind, visibility: D3D12_SHADER_VISIBILITY, slot: u8) -> Option<u32> {
    use larp_shader::emit::{SLOT_MEMORY, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, sites::SLOT_RTAS};
    const RTAS0: u8 = SLOT_RTAS;
    const RTAS1: u8 = SLOT_RTAS + 1;
    const RTAS2: u8 = SLOT_RTAS + 2;
    match (kind, visibility) {
        (UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_MESH) => match slot {
            SLOT_TABLES => Some(2),
            SLOT_SHIFTS => Some(4),
            SLOT_STRIDES => Some(5),
            2 => Some(6),
            3 => Some(7),
            _ => None,
        },
        (UnifiedKind::Vertex, D3D12_SHADER_VISIBILITY_VERTEX) => match slot {
            SLOT_TABLES => Some(2),
            SLOT_SHIFTS => Some(4),
            SLOT_STRIDES => Some(5),
            2 => Some(6),
            3 => Some(7),
            0 => Some(8),
            _ => None,
        },
        (UnifiedKind::Mesh | UnifiedKind::Vertex, D3D12_SHADER_VISIBILITY_PIXEL) => match slot {
            SLOT_TABLES => Some(3),
            SLOT_SHIFTS => Some(4),
            SLOT_STRIDES => Some(5),
            _ => None,
        },
        (UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL) => match slot {
            SLOT_TABLES => Some(1),
            SLOT_SHIFTS => Some(2),
            SLOT_STRIDES => Some(3),
            SLOT_MEMORY => Some(4),
            3 => Some(5),
            RTAS0 => Some(6),
            RTAS1 => Some(7),
            RTAS2 => Some(8),
            _ => None,
        },
        _ => None,
    }
}

fn unified_uav_param(kind: UnifiedKind, visibility: D3D12_SHADER_VISIBILITY, slot: u8) -> Option<u32> {
    use larp_shader::emit::{SLOT_FAULTS, sites::SLOT_RT_COUNTS};
    const INST0: u8 = crate::rt::SLOT_INSTANCES;
    const INST1: u8 = crate::rt::SLOT_INSTANCES + 1;
    const POOL: u8 = crate::rt::SLOT_POOL;
    match (kind, visibility) {
        (UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL) => match slot {
            SLOT_FAULTS => Some(9),
            INST0 => Some(10),
            INST1 => Some(11),
            SLOT_RT_COUNTS => Some(12),
            POOL => Some(13),
            _ => None,
        },
        _ => None,
    }
}

fn unified_stage_fits(kind: UnifiedKind, visibility: D3D12_SHADER_VISIBILITY, translated: &Translated) -> bool {
    let t = &translated.host;
    let Some((_, max_dwords)) = unified_user_data_param(kind, visibility) else {
        return false;
    };
    t.root_cbvs.is_empty()
        && t.user_data_dwords() <= max_dwords
        && uses_canonical_samplers(translated)
        && t.root_srvs.iter().all(|&s| unified_srv_param(kind, visibility, s).is_some())
        && t.root_uavs.iter().all(|&s| unified_uav_param(kind, visibility, s).is_some())
}

fn unified_static_samplers() -> Vec<D3D12_STATIC_SAMPLER_DESC> {
    larp_shader::emit::TITLE_SAMPLERS
        .iter()
        .enumerate()
        .map(|(n, w)| D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER(w[0] as i32),
            AddressU: D3D12_TEXTURE_ADDRESS_MODE(w[1] as i32),
            AddressV: D3D12_TEXTURE_ADDRESS_MODE(w[2] as i32),
            AddressW: D3D12_TEXTURE_ADDRESS_MODE(w[3] as i32),
            MipLODBias: f32::from_bits(w[4]),
            MaxAnisotropy: w[5],
            ComparisonFunc: D3D12_COMPARISON_FUNC(w[6] as i32),
            BorderColor: D3D12_STATIC_BORDER_COLOR(w[7] as i32),
            MinLOD: f32::from_bits(w[8]),
            MaxLOD: f32::from_bits(w[9]),
            ShaderRegister: n as u32,
            RegisterSpace: SAMPLER_SPACE,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        })
        .collect()
}

fn serialize_unified_root(
    kind: UnifiedKind,
    sentinel: Option<D3D12_STATIC_SAMPLER_DESC>,
) -> windows::core::Result<Vec<u8>> {
    use larp_shader::emit::{
        SLOT_FAULTS, SLOT_MEMORY, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES,
        sites::{SLOT_RT_COUNTS, SLOT_RTAS},
    };
    let table_range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: u32::from(SLOT_TABLES),
        RegisterSpace: ROOT_CBV_SPACE,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
            | D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS,
        OffsetInDescriptorsFromTableStart: 0,
    };
    let constants = |num_values: u32, vis: D3D12_SHADER_VISIBILITY| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Constants: D3D12_ROOT_CONSTANTS {
                ShaderRegister: 0,
                RegisterSpace: USER_DATA_SPACE,
                Num32BitValues: num_values,
            },
        },
        ShaderVisibility: vis,
    };
    let table = |vis: D3D12_SHADER_VISIBILITY| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                NumDescriptorRanges: 1,
                pDescriptorRanges: &table_range,
            },
        },
        ShaderVisibility: vis,
    };
    let root_desc = |ty: D3D12_ROOT_PARAMETER_TYPE, slot: u8, vis: D3D12_SHADER_VISIBILITY| D3D12_ROOT_PARAMETER1 {
        ParameterType: ty,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: u32::from(slot),
                RegisterSpace: ROOT_CBV_SPACE,
                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
            },
        },
        ShaderVisibility: vis,
    };
    let (params, root_kind): (Vec<D3D12_ROOT_PARAMETER1>, RootKind) = match kind {
        UnifiedKind::Mesh => (
            vec![
                constants(20, D3D12_SHADER_VISIBILITY_MESH),
                constants(20, D3D12_SHADER_VISIBILITY_PIXEL),
                table(D3D12_SHADER_VISIBILITY_MESH),
                table(D3D12_SHADER_VISIBILITY_PIXEL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_SHIFTS, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_STRIDES, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, 2, D3D12_SHADER_VISIBILITY_MESH),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, 3, D3D12_SHADER_VISIBILITY_MESH),
            ],
            RootKind::Mesh,
        ),
        UnifiedKind::Vertex => (
            vec![
                constants(20, D3D12_SHADER_VISIBILITY_VERTEX),
                constants(20, D3D12_SHADER_VISIBILITY_PIXEL),
                table(D3D12_SHADER_VISIBILITY_VERTEX),
                table(D3D12_SHADER_VISIBILITY_PIXEL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_SHIFTS, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_STRIDES, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, 2, D3D12_SHADER_VISIBILITY_VERTEX),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, 3, D3D12_SHADER_VISIBILITY_VERTEX),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, 0, D3D12_SHADER_VISIBILITY_VERTEX),
            ],
            RootKind::Vertex { has_gs: false },
        ),
        UnifiedKind::Compute => (
            vec![
                constants(24, D3D12_SHADER_VISIBILITY_ALL),
                table(D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_SHIFTS, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_STRIDES, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_MEMORY, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, 3, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_RTAS, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_RTAS + 1, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_SRV, SLOT_RTAS + 2, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_UAV, SLOT_FAULTS, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_UAV, crate::rt::SLOT_INSTANCES, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_UAV, crate::rt::SLOT_INSTANCES + 1, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_UAV, SLOT_RT_COUNTS, D3D12_SHADER_VISIBILITY_ALL),
                root_desc(D3D12_ROOT_PARAMETER_TYPE_UAV, crate::rt::SLOT_POOL, D3D12_SHADER_VISIBILITY_ALL),
            ],
            RootKind::Compute,
        ),
    };
    let mut samplers = unified_static_samplers();
    samplers.extend(sentinel);
    serialize_root_signature_with_kind(&params, &samplers, root_kind)
}

fn unified_root_bytes(kind: UnifiedKind) -> windows::core::Result<&'static [u8]> {
    static MESH: OnceLock<Vec<u8>> = OnceLock::new();
    static VERTEX: OnceLock<Vec<u8>> = OnceLock::new();
    static COMPUTE: OnceLock<Vec<u8>> = OnceLock::new();
    let cell = match kind {
        UnifiedKind::Mesh => &MESH,
        UnifiedKind::Vertex => &VERTEX,
        UnifiedKind::Compute => &COMPUTE,
    };
    if let Some(bytes) = cell.get() {
        return Ok(bytes.as_slice());
    }
    let bytes = serialize_unified_root(kind, None)?;
    let _ = cell.set(bytes);
    Ok(cell.get().expect("unified root signature bytes set").as_slice())
}

fn unified_root(
    device: &ID3D12Device,
    kind: UnifiedKind,
    sentinel: Option<D3D12_STATIC_SAMPLER_DESC>,
) -> windows::core::Result<(ID3D12RootSignature, Vec<u8>)> {
    if let Some(sentinel) = sentinel {
        static MESH: RwLock<Option<((u32, u32), Vec<u8>)>> = RwLock::new(None);
        static VERTEX: RwLock<Option<((u32, u32), Vec<u8>)>> = RwLock::new(None);
        static COMPUTE: RwLock<Option<((u32, u32), Vec<u8>)>> = RwLock::new(None);
        let cell = match kind {
            UnifiedKind::Mesh => &MESH,
            UnifiedKind::Vertex => &VERTEX,
            UnifiedKind::Compute => &COMPUTE,
        };
        let key = (sentinel.ShaderRegister, sentinel.RegisterSpace);
        if let Some((cached_key, bytes)) = cell.read().unwrap_or_else(|e| e.into_inner()).as_ref()
            && *cached_key == key
        {
            return Ok((cached_root(device, bytes)?, bytes.clone()));
        }
        let bytes = serialize_unified_root(kind, Some(sentinel))?;
        let root = cached_root(device, &bytes)?;
        *cell.write().unwrap_or_else(|e| e.into_inner()) = Some((key, bytes.clone()));
        return Ok((root, bytes));
    }
    let bytes = unified_root_bytes(kind)?;
    Ok((cached_root(device, bytes)?, bytes.to_vec()))
}

#[derive(Clone, Copy)]
enum RootKind {
    Compute,
    Mesh,
    Vertex { has_gs: bool },
}

fn root_flags(kind: RootKind) -> D3D12_ROOT_SIGNATURE_FLAGS {
    let stage_flags = match kind {
        RootKind::Compute => D3D12_ROOT_SIGNATURE_FLAG_NONE,
        RootKind::Mesh => {
            D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS
        }
        RootKind::Vertex { has_gs } => {
            let mut flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_AMPLIFICATION_SHADER_ROOT_ACCESS
                | D3D12_ROOT_SIGNATURE_FLAG_DENY_MESH_SHADER_ROOT_ACCESS;
            if !has_gs {
                flags |= D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS;
            }
            flags
        }
    };
    stage_flags
        | D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
        | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED
}

fn root_signature(
    device: &ID3D12Device,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    kind: RootKind,
) -> windows::core::Result<(ID3D12RootSignature, Vec<u8>)> {
    let bytes = serialize_root_signature_with_kind(params, samplers, kind)?;
    Ok((cached_root(device, &bytes)?, bytes))
}

/// The serialized root signature (version 1.1) of [`root_signature`]: no
/// device needed.
#[cfg(test)]
pub(super) fn serialize_root_signature(
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    compute: bool,
) -> windows::core::Result<Vec<u8>> {
    let kind = if compute {
        RootKind::Compute
    } else {
        RootKind::Vertex { has_gs: false }
    };
    serialize_root_signature_with_kind(params, samplers, kind)
}

fn serialize_root_signature_with_kind(
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    kind: RootKind,
) -> windows::core::Result<Vec<u8>> {
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: windows::Win32::Graphics::Direct3D12::D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: samplers.len() as u32,
                pStaticSamplers: samplers.as_ptr(),
                Flags: root_flags(kind),
            },
        },
    };
    // SAFETY: the description points at live arrays; the blob is read in
    // full before it is released.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut error: Option<ID3DBlob> = None;
        if let Err(e) = D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut error)) {
            if let Some(error) = error {
                let text = std::slice::from_raw_parts(
                    error.GetBufferPointer().cast::<u8>(),
                    error.GetBufferSize(),
                );
                tracing::warn!("host root signature: not serialized: {}", String::from_utf8_lossy(text));
            }
            return Err(e);
        }
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        Ok(std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()).to_vec())
    }
}

/// A root signature shared by every host pipeline whose serialized root
/// signature is the same. Made once, never changed after, and only read:
/// D3D12 root signatures are free-threaded immutable objects (as `make`'s
/// `Pending` relies on), and the binding marks the interface `Send + Sync`.
struct SharedRoot(ID3D12RootSignature);

/// The root signature `device` makes of the serialized `bytes`, made once
/// per device and bytes: many title pipelines translate to the same few
/// root signatures, and the host makes each anew otherwise. A failure is
/// not kept. Keyed by the device's address as well, so a second device (a
/// test's) never gets the first one's; the host itself makes one device for
/// the run (`crate::host::host`).
///
/// Keying by the raw address is sound although the map holds no reference
/// to the device itself: every root signature kept under an address is a
/// child of that device, and a D3D12 device child holds a reference on the
/// device that made it (`ID3D12DeviceChild::GetDevice` hands it back). The
/// entries are never removed, so a device with an entry here stays alive
/// for the process, and its address can never be freed and reused by
/// another device that would then be served the first one's root signatures.
fn cached_root(device: &ID3D12Device, bytes: &[u8]) -> windows::core::Result<ID3D12RootSignature> {
    use windows::core::Interface;
    type Roots = HashMap<usize, HashMap<Vec<u8>, SharedRoot>>;
    static ROOTS: LazyLock<RwLock<Roots>> = LazyLock::new(Default::default);
    let raw = device.as_raw() as usize;
    if let Some(root) = ROOTS.read().unwrap_or_else(|e| e.into_inner()).get(&raw).and_then(|roots| roots.get(bytes)) {
        return Ok(root.0.clone());
    }
    // Made outside the lock: the driver may take a while.
    // SAFETY: `bytes` is a whole serialized root signature.
    let made: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, bytes)? };
    let mut roots = ROOTS.write().unwrap_or_else(|e| e.into_inner());
    // Another thread may have made the same one meanwhile: every caller
    // takes the one kept first.
    let kept = roots.entry(raw).or_default().entry(bytes.to_vec()).or_insert(SharedRoot(made));
    Ok(kept.0.clone())
}

#[cfg(test)]
mod input_layout_tests {
    use super::{input_layout, Input};

    #[test]
    fn groups_per_vertex_inputs_by_slot_and_preserves_order() {
        let (inputs, ranges) = input_layout(vec![
            Input {
                slot: 2,
                offset: 20,
                format: 1,
                per_instance: false,
            },
            Input {
                slot: 0,
                offset: 0,
                format: 1,
                per_instance: false,
            },
            Input {
                slot: 1,
                offset: 8,
                format: 1,
                per_instance: true,
            },
            Input {
                slot: 2,
                offset: 24,
                format: 1,
                per_instance: false,
            },
            Input {
                slot: 1,
                offset: 12,
                format: 1,
                per_instance: false,
            },
        ]);

        assert_eq!(ranges[0], (0, 1));
        assert_eq!(ranges[1], (1, 2));
        assert_eq!(ranges[2], (2, 4));
        assert_eq!(ranges[3], (4, 4));
        let slot_two = usize::from(ranges[2].0);
        assert_eq!(inputs[slot_two].offset, 20);
        assert_eq!(inputs[slot_two + 1].offset, 24);
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn borrowed_code_names_blobs_as_copied_code_did() {
        let vs: Vec<u8> = (0..4096u32).map(|i| (i * 31 % 251) as u8).collect();
        let ps: Vec<u8> = (0..777u32).map(|i| (i * 7 % 13) as u8).collect();
        // The copies the names were made of before: a stage's bytes out of
        // its description, none for an absent stage.
        let copied = |code: Option<&[u8]>| -> Vec<u8> {
            let desc = code.map_or(D3D12_SHADER_BYTECODE::default(), |c| D3D12_SHADER_BYTECODE {
                pShaderBytecode: c.as_ptr().cast(),
                BytecodeLength: c.len(),
            });
            if desc.pShaderBytecode.is_null() {
                return Vec::new();
            }
            // SAFETY: points at `code`, alive here.
            unsafe { std::slice::from_raw_parts(desc.pShaderBytecode.cast::<u8>(), desc.BytecodeLength) }.to_vec()
        };
        let root = [9u8, 8, 7];
        let gs = [5u8; 33];
        for (kind, code, state) in [
            ("compute", vec![Some(&vs[..])], ""),
            ("graphics", vec![Some(&vs[..]), Some(&ps[..])], "state"),
            ("graphics", vec![Some(&vs[..]), None], "state"),
            ("mesh triangles", vec![Some(&ps[..]), Some(&vs[..])], "mesh state"),
        ] {
            let borrowed: Vec<&[u8]> = code.iter().map(|c| c.unwrap_or(&[])).collect();
            let copies: Vec<Vec<u8>> = code.iter().map(|&c| copied(c)).collect();
            let copies: Vec<&[u8]> = copies.iter().map(|c| &c[..]).collect();
            assert_eq!(
                super::super::blobs::name(kind, &root, &borrowed, state),
                super::super::blobs::name(kind, &root, &copies, state),
                "{kind}"
            );
            let mut with_gs = borrowed.clone();
            with_gs.push(&gs);
            let mut copies_gs = copies.clone();
            copies_gs.push(&gs);
            assert_eq!(
                super::super::blobs::name(kind, &root, &with_gs, state),
                super::super::blobs::name(kind, &root, &copies_gs, state),
            );
        }
        assert!(code_slice(None).is_empty());
    }

    /// A serialized root signature with `constants` root constants.
    fn serialized_root(constants: u32) -> Vec<u8> {
        let param = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: constants },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 { NumParameters: 1, pParameters: &param, ..Default::default() },
            },
        };
        let mut blob: Option<ID3DBlob> = None;
        // SAFETY: the description points at `param`, alive here.
        unsafe {
            D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).expect("serialized");
            let blob = blob.expect("blob");
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()).to_vec()
        }
    }

    #[test]
    #[ignore = "requires a D3D12 hardware adapter and WARP"]
    fn root_signatures_and_device2_are_kept_per_device() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
        use windows::core::Interface;
        let device = |adapter: Option<&windows::core::IUnknown>| {
            let mut device: Option<ID3D12Device> = None;
            // SAFETY: a plain device creation.
            unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device) }.expect("device");
            device.expect("device")
        };
        let hardware = device(None);
        // SAFETY: plain DXGI calls.
        let warp: IDXGIAdapter = unsafe { CreateDXGIFactory1::<IDXGIFactory4>().expect("factory").EnumWarpAdapter() }
            .expect("WARP");
        let warp = device(Some(&warp.cast().expect("IUnknown")));
        assert_ne!(hardware.as_raw(), warp.as_raw());

        let (four, eight) = (serialized_root(4), serialized_root(8));
        let a = cached_root(&hardware, &four).expect("made");
        let b = cached_root(&hardware, &four).expect("kept");
        assert_eq!(a.as_raw(), b.as_raw(), "one root signature per device and bytes");
        assert_ne!(a.as_raw(), cached_root(&hardware, &eight).expect("made").as_raw());
        let w = cached_root(&warp, &four).expect("made on WARP");
        assert_ne!(a.as_raw(), w.as_raw(), "another device makes its own");
        assert_eq!(w.as_raw(), cached_root(&warp, &four).expect("kept").as_raw());
        assert!(cached_root(&hardware, b"not a root signature").is_err());
        assert!(cached_root(&hardware, b"not a root signature").is_err(), "a failure is not kept");

        let first = device2(&hardware).expect("ID3D12Device2");
        assert!(std::ptr::eq(first, device2(&hardware).expect("kept")));
        assert!(device2(&warp).is_none(), "another device asks afresh");
    }
}

#[cfg(test)]
mod quad_mask_tests {
    use super::*;

    /// A state that takes the quad mask: depth test on, depth format 20
    /// (`DXGI_FORMAT_D32_FLOAT_S8X24_UINT`), triangles, one sample.
    fn eligible() -> GraphicsState {
        let mut g = GraphicsState::default();
        g.depth.DepthEnable = true.into();
        g.depth_format = DXGI_FORMAT(20);
        g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE(3);
        g.samples.Count = 1;
        g
    }

    #[test]
    fn takes_quad_mask_accepts_depth_tested_single_sample_triangles() {
        assert!(eligible().takes_quad_mask());
    }

    #[test]
    fn takes_quad_mask_rejects_each_other_case() {
        let mut g = eligible();
        g.depth.DepthEnable = false.into();
        assert!(!g.takes_quad_mask(), "depth test off");

        let mut g = eligible();
        g.depth_format = DXGI_FORMAT(40); // D32_FLOAT
        assert!(!g.takes_quad_mask(), "other depth format");
        g.depth_format = DXGI_FORMAT(0);
        assert!(!g.takes_quad_mask(), "no depth format");

        for topology in [0, 1, 2, 4] {
            let mut g = eligible();
            g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE(topology);
            assert!(!g.takes_quad_mask(), "topology type {topology}");
        }

        for count in [2, 4, 8] {
            let mut g = eligible();
            g.samples.Count = count;
            assert!(!g.takes_quad_mask(), "{count} samples");
        }
    }

    #[test]
    fn the_default_state_does_not_take_the_quad_mask() {
        // Topology undefined and no depth format: not prewarmed.
        assert!(!GraphicsState::default().takes_quad_mask());
    }

    #[test]
    fn slot_tables_static_descriptor_range_serializes_in_rs_1_1() {
        let range = D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: u32::from(larp_shader::emit::SLOT_TABLES),
            RegisterSpace: ROOT_CBV_SPACE,
            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
                | D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_STATIC_KEEPING_BUFFER_BOUNDS_CHECKS,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let param = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &range,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                    NumParameters: 1,
                    pParameters: &param,
                    NumStaticSamplers: 0,
                    pStaticSamplers: std::ptr::null(),
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
                },
            },
        };
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        // SAFETY: `desc`, `param`, and `range` live through the call.
        let res = unsafe { D3D12SerializeVersionedRootSignature(&desc, &mut blob, Some(&mut err)) };
        assert!(res.is_ok(), "SLOT_TABLES RS 1.1 serialization failed: {res:?}");
        let blob = blob.expect("serialized root signature blob");
        // SAFETY: valid COM blob.
        assert!(unsafe { blob.GetBufferSize() } > 0);
    }

    #[test]
    fn unified_root_signatures_serialize_and_stay_within_64_dwords() {
        let sentinel = super::super::samplers::sentinel(b"sampler places test");
        assert!(sentinel.is_some());
        for kind in [UnifiedKind::Mesh, UnifiedKind::Vertex, UnifiedKind::Compute] {
            let bytes = unified_root_bytes(kind).unwrap_or_else(|e| panic!("unified {kind:?} failed: {e:?}"));
            assert!(!bytes.is_empty(), "unified {kind:?} serialized empty");
            let with_sentinel = serialize_unified_root(kind, sentinel)
                .unwrap_or_else(|e| panic!("unified {kind:?} with sentinel failed: {e:?}"));
            assert_ne!(bytes, with_sentinel.as_slice(), "unified {kind:?} sentinel must distinguish root blob");
        }
        assert_eq!(unified_static_samplers().len(), larp_shader::emit::TITLE_SAMPLERS.len());
        assert_eq!(unified_user_data_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_MESH), Some((0, 20)));
        assert_eq!(unified_user_data_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_PIXEL), Some((1, 20)));
        assert_eq!(unified_user_data_param(UnifiedKind::Vertex, D3D12_SHADER_VISIBILITY_VERTEX), Some((0, 20)));
        assert_eq!(unified_user_data_param(UnifiedKind::Vertex, D3D12_SHADER_VISIBILITY_PIXEL), Some((1, 20)));
        assert_eq!(unified_user_data_param(UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL), Some((0, 24)));
        // Shared t253/t255 map to identical params across MS/VS and PS, while t252 stays per-stage.
        assert_eq!(unified_srv_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_MESH, 252), Some(2));
        assert_eq!(unified_srv_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_PIXEL, 252), Some(3));
        assert_eq!(unified_srv_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_MESH, 253), Some(4));
        assert_eq!(unified_srv_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_PIXEL, 253), Some(4));
        assert_eq!(unified_srv_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_MESH, 255), Some(5));
        assert_eq!(unified_srv_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_PIXEL, 255), Some(5));
        assert_eq!(unified_srv_param(UnifiedKind::Vertex, D3D12_SHADER_VISIBILITY_VERTEX, 0), Some(8));
        assert_eq!(unified_srv_param(UnifiedKind::Mesh, D3D12_SHADER_VISIBILITY_MESH, 0), None);
        // Compute root UAVs are non-tabled slots only; title root UAVs (e.g. u0) fall back to bespoke RS.
        assert_eq!(unified_uav_param(UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL, 253), Some(9));
        assert_eq!(unified_uav_param(UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL, 248), Some(10));
        assert_eq!(unified_uav_param(UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL, 249), Some(11));
        assert_eq!(unified_uav_param(UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL, 252), Some(12));
        assert_eq!(unified_uav_param(UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL, 254), Some(13));
        assert_eq!(unified_uav_param(UnifiedKind::Compute, D3D12_SHADER_VISIBILITY_ALL, 0), None);
    }
}

#[cfg(test)]
mod seh_tests {
    use super::*;

    #[test]
    fn pipeline_seh_env_defaults_on_and_honors_disable_values() {
        assert!(parse_pipeline_seh(None));
        assert!(parse_pipeline_seh(Some("")));
        assert!(parse_pipeline_seh(Some("1")));
        assert!(parse_pipeline_seh(Some(" 1 ")));
        assert!(parse_pipeline_seh(Some("on")));
        assert!(parse_pipeline_seh(Some("true")));
        assert!(parse_pipeline_seh(Some("yes")));
        assert!(!parse_pipeline_seh(Some("0")));
        assert!(!parse_pipeline_seh(Some(" 0 ")));
        assert!(!parse_pipeline_seh(Some("off")));
        assert!(!parse_pipeline_seh(Some("OFF")));
        assert!(!parse_pipeline_seh(Some("false")));
        assert!(!parse_pipeline_seh(Some("NO")));
    }

    #[cfg(windows)]
    #[test]
    fn seh_finish_preserves_failed_hresult_without_a_pipeline() {
        use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY};
        for hr in [E_FAIL, E_INVALIDARG, E_OUTOFMEMORY] {
            // SAFETY: failure HRESULTs never dereference `out`.
            let result = unsafe { finish_guarded_pso(hr, std::ptr::null_mut()) };
            assert_eq!(result.unwrap_err().code(), hr);
        }
    }

    #[cfg(windows)]
    #[test]
    fn seh_null_arguments_return_invalidarg_without_fault() {
        use windows::Win32::Foundation::E_INVALIDARG;
        let mut out = std::ptr::null_mut();
        let mut fault = RawSehFault::default();
        // SAFETY: null pointers are explicitly validated before any COM dereference.
        let hr = unsafe {
            larp_guard_compute(
                std::ptr::null_mut(),
                std::ptr::null(),
                &ID3D12PipelineState::IID,
                &mut out,
                &mut fault,
            )
        };
        assert_eq!(hr, E_INVALIDARG);
        assert_eq!(fault.caught, 0);
        assert!(out.is_null());
    }

    #[cfg(windows)]
    #[test]
    fn seh_filter_only_accepts_hardware_faults_inside_driver_compiler_images() {
        use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, HMODULE};
        use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

        const EXCEPTION_STACK_OVERFLOW: i32 = 0xC000_00FDu32 as i32;
        const EXCEPTION_BREAKPOINT: i32 = 0x8000_0003u32 as i32;

        unsafe extern "C" {
            fn larp_seh_filter_in_modules(
                record: *const EXCEPTION_RECORD,
                modules: *const HMODULE,
                module_count: usize,
                fault: *mut RawSehFault,
            ) -> i32;
        }

        // Use our own test executable's loaded MEM_IMAGE as a stand-in for each
        // driver compiler slot (nvgpucomp64.dll, nvwgf2umx.dll, amdxc64.dll).
        // SAFETY: null requests the current process executable image handle.
        let image = unsafe { GetModuleHandleW(std::ptr::null()) };
        assert!(!image.is_null());
        // SAFETY: NUL-terminated UTF-16 module name.
        let other = unsafe { GetModuleHandleW(windows::core::w!("ntdll.dll").as_ptr()) };
        assert!(!other.is_null() && other != image);

        let run_filter = |record: &EXCEPTION_RECORD, modules: &[HMODULE]| -> (i32, RawSehFault) {
            let mut fault = RawSehFault::default();
            // SAFETY: `record`, `modules`, and `fault` are valid stack objects.
            let verdict = unsafe {
                larp_seh_filter_in_modules(record, modules.as_ptr(), modules.len(), &mut fault)
            };
            (verdict, fault)
        };

        // SAFETY: `EXCEPTION_RECORD` is plain C data.
        let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
        record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
        record.ExceptionAddress = image.cast();
        record.NumberParameters = 2;
        record.ExceptionInformation[1] = 0x18;

        // Matches each of the 3 driver compiler slots (NVIDIA compiler, NVIDIA UMD, AMD compiler).
        for (slot, expected_name) in DRIVER_COMPILER_MODULES.iter().enumerate() {
            let mut modules = [std::ptr::null_mut(); 3];
            modules[slot] = image;
            let (verdict, fault) = run_filter(&record, &modules);
            assert_eq!(verdict, 1, "slot {slot} ({expected_name}) must be accepted");
            assert_eq!(fault.caught, 1);
            assert_eq!(fault.code, EXCEPTION_ACCESS_VIOLATION as u32);
            assert_eq!(fault.instruction, image as usize);
            assert_eq!(fault.module_base, image as usize);
            assert_eq!(fault.fault_address, 0x18);
            assert_eq!(seh_module_name(fault.module_id), *expected_name);
        }

        // Accepts EXCEPTION_STACK_OVERFLOW inside a driver module (clearing fault_address).
        record.ExceptionCode = EXCEPTION_STACK_OVERFLOW;
        record.NumberParameters = 0;
        let (verdict, fault) = run_filter(&record, &[image, std::ptr::null_mut(), std::ptr::null_mut()]);
        assert_eq!(verdict, 1);
        assert_eq!(fault.code, EXCEPTION_STACK_OVERFLOW as u32);
        assert_eq!(fault.fault_address, 0);

        // Rejects when no driver DLLs are loaded or when fault is in an unrelated DLL.
        record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
        record.NumberParameters = 2;
        assert_eq!(run_filter(&record, &[std::ptr::null_mut(); 3]).0, 0);
        assert_eq!(run_filter(&record, &[other, std::ptr::null_mut(), std::ptr::null_mut()]).0, 0);

        // Rejects non-MEM_IMAGE addresses (e.g. stack/private memory) even if modules are loaded.
        let mut stack_local = 0u64;
        record.ExceptionAddress = std::ptr::from_mut(&mut stack_local).cast();
        assert_eq!(run_filter(&record, &[image]).0, 0);
        record.ExceptionAddress = image.cast();

        // Rejects noncontinuable exceptions, C++ EH (0xE06D7363), and breakpoints.
        record.ExceptionFlags = 1;
        assert_eq!(run_filter(&record, &[image]).0, 0);
        record.ExceptionFlags = 0;
        record.ExceptionCode = 0xE06D_7363u32 as i32;
        assert_eq!(run_filter(&record, &[image]).0, 0);
        record.ExceptionCode = EXCEPTION_BREAKPOINT;
        assert_eq!(run_filter(&record, &[image]).0, 0);
    }
}

#[cfg(test)]
mod replacement_fallback_tests {
    use super::*;
    use larp_shader::{
        HwStage,
        emit::{HostShader, UserData},
    };
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::core::s;

    fn host_shader(stage: HwStage, dxil: Vec<u8>, user_data_count: u32) -> HostShader {
        HostShader {
            stage,
            dxil,
            user_data: (0..user_data_count)
                .map(|i| UserData {
                    index: i,
                    root: larp_shader::RootType::Table,
                    slot: 0,
                    dword: i,
                })
                .collect(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: Vec::new(),
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
        }
    }

    fn translated(stage: HwStage, dxil: Vec<u8>, user_data_count: u32, replaced: bool) -> Translated {
        Translated {
            host: host_shader(stage, dxil, user_data_count),
            used: Vec::new(),
            stores: false,
            stores_by_address: false,
            stores_images: false,
            depth_first: false,
            diag: None,
            threads: None,
            replaced,
        }
    }

    #[test]
    fn quad_mask_without_pixel_uses_fallback_vertex_translation() {
        let replaced_dxil = vec![1, 2, 3];
        let fallback_dxil = vec![4, 5, 6];
        // With no title pixel shader, quad=true synthesizes one from the
        // first (vertex/mesh) stage. Its source must follow that stage on retry.
        let vertex = Shader::for_test(
            "vertex",
            "0000000000000001",
            translated(HwStage::Vs, replaced_dxil.clone(), 0, true),
            Some(translated(HwStage::Vs, fallback_dxil.clone(), 0, false)),
        );
        assert_eq!(
            super::super::quad_mask_source(&vertex, false).unwrap().host.dxil,
            replaced_dxil
        );
        assert_eq!(
            super::super::quad_mask_source(&vertex, true).unwrap().host.dxil,
            fallback_dxil
        );
    }

    #[test]
    fn refused_replacement_falls_back_to_translated_stage_on_healthy_device() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("no D3D12 device: skipped");
            return;
        }
        let device = device.expect("device");
        let vs_code = crate::host::compile(
            "struct Out { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
             Out main(uint id : SV_VertexID) {
                 Out o; o.pos = float4(0, 0, 0, 1); o.uv = float2(0, 0); return o;
             }",
            s!("main"),
            s!("vs_5_1"),
        )
        .expect("vs");
        let ps_original = crate::host::compile(
            "float4 main(float4 pos : SV_Position, float2 uv : TEXCOORD0) : SV_Target {
                 return float4(uv, 0, 1);
             }",
            s!("main"),
            s!("ps_5_1"),
        )
        .expect("ps_original");
        let ps_mismatched = crate::host::compile(
            "float4 main(float4 pos : SV_Position, float2 uv : TEXCOORD1) : SV_Target {
                 return float4(uv, 0, 1);
             }",
            s!("main"),
            s!("ps_5_1"),
        )
        .expect("ps_mismatched");

        let vs = Shader::for_test("vertex", "0000000000000001", translated(HwStage::Vs, vs_code.clone(), 0, false), None);
        let ps = Shader::for_test(
            "pixel",
            "0000000000000002",
            translated(HwStage::Ps, ps_mismatched.clone(), 0, true),
            Some(translated(HwStage::Ps, ps_original.clone(), 1, false)),
        );

        let mut g = GraphicsState::default();
        g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        g.depth.DepthEnable = false.into();
        g.depth.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ZERO;
        g.targets.NumRenderTargets = 1;
        g.targets.RTFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;

        // Distinct user_data size on the translated fallback proves the retry
        // rebuilds bindings, root signature, and blob identity from it.
        let fallback_pso = HostPipeline::make_on(
            &device,
            false,
            false,
            false,
            || {},
            &[vs.clone(), ps.clone()],
            Some(&g),
            false,
        )
        .expect("healthy device should fall back to translated PS after replacement is refused");
        let fallback_blob = super::super::blobs::take_last_name().expect("fallback blob name");

        assert!(!fallback_pso.stages[1].translated().replaced);
        assert_eq!(fallback_pso.stages[1].translated().host.dxil, ps_original);
        // Unified Vertex root signature puts PS user_data at root param 1 (4 dwords).
        assert_eq!(fallback_pso.stages[1].user_data, Some((1, 4)));
        assert!(!fallback_pso.stages[1].heap_structures);
        let cached_fallback = ps.translate_unreplaced(false).expect("fallback translation cached on Shader");
        assert!(std::ptr::eq(fallback_pso.stages[1].translated(), cached_fallback));

        // A second distinct PSO for the same shader must share the cached translation.
        let original_sample_mask = g.sample_mask;
        g.sample_mask ^= 1;
        let repeated_pso = HostPipeline::make_on(
            &device,
            false,
            false,
            false,
            || {},
            &[vs.clone(), ps.clone()],
            Some(&g),
            false,
        )
        .expect("second PSO should reuse the cached fallback translation");
        assert!(std::ptr::eq(cached_fallback, repeated_pso.stages[1].translated()));
        g.sample_mask = original_sample_mask;

        // Compare against building directly with the unreplaced PS: blob identity must match.
        let direct_ps = Shader::for_test(
            "pixel",
            "0000000000000002",
            translated(HwStage::Ps, ps_original.clone(), 1, false),
            None,
        );
        let _direct_pso = HostPipeline::make_on(
            &device,
            false,
            false,
            false,
            || {},
            &[vs, direct_ps],
            Some(&g),
            false,
        )
        .expect("direct unreplaced PS builds");
        let direct_blob = super::super::blobs::take_last_name().expect("direct blob name");
        assert_eq!(fallback_blob, direct_blob, "fallback must use the translated stage's blob identity");

        // An unreplaced mismatch must not trigger a fallback translation.
        let unreplaced_ps = Shader::for_test(
            "pixel",
            "0000000000000003",
            translated(HwStage::Ps, ps_mismatched, 0, false),
            None,
        );
        let refused = HostPipeline::make_on(
            &device,
            false,
            false,
            false,
            || {},
            &[
                Shader::for_test("vertex", "0000000000000001", translated(HwStage::Vs, vs_code, 0, false), None),
                unreplaced_ps.clone(),
            ],
            Some(&g),
            false,
        );
        assert!(refused.is_none());
        assert!(unreplaced_ps.unreplaced.get().is_none(), "unreplaced mismatch must not attempt a fallback translation");
        assert!(!should_retry_without_replacement(false, true));
        assert!(!should_retry_without_replacement(true, false));
        assert!(should_retry_without_replacement(true, true));
    }
}
