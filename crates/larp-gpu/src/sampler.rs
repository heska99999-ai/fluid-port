//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)

use std::sync::{Once, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// Resolves the anisotropic filtering floor from `LARP_ANISOTROPY`:
/// - `0 | off | default | console` (case-insensitive) -> `1` (console value untouched).
/// - valid integer `n` -> `n.clamp(1, 16)`.
/// - unset / empty -> `16` on native discrete GPUs (>= 6 GiB VRAM), else `1`.
pub(crate) fn anisotropy_floor_from(env: Option<&str>, discrete_native: bool) -> u32 {
    let Some(raw) = env.map(str::trim).filter(|s| !s.is_empty()) else {
        return if discrete_native { 16 } else { 1 };
    };
    if raw.eq_ignore_ascii_case("0")
        || raw.eq_ignore_ascii_case("off")
        || raw.eq_ignore_ascii_case("default")
        || raw.eq_ignore_ascii_case("console")
    {
        return 1;
    }
    raw.parse::<u32>().map_or(1, |n| n.clamp(1, 16))
}

fn anisotropy_floor() -> u32 {
    static ENV: OnceLock<Option<String>> = OnceLock::new();
    let env = ENV.get_or_init(|| std::env::var("LARP_ANISOTROPY").ok());
    let discrete_native = !crate::host::on_wine()
        && crate::host::host_if_initialized().is_some_and(|h| h.adapter_memory() >= (6u64 << 30));
    let floor = anisotropy_floor_from(env.as_deref(), discrete_native);
    if floor > 1 {
        static SAID: Once = Once::new();
        SAID.call_once(|| {
            tracing::info!(
                anisotropy = floor,
                "sampler: anisotropic filtering floor raised to {floor}x (LARP_ANISOTROPY=off for console default)"
            );
        });
    }
    floor
}

fn adjust_host_anisotropy_with(mut desc: D3D12_SAMPLER_DESC, floor: u32) -> D3D12_SAMPLER_DESC {
    if (desc.Filter.0 & 0x55) == 0x55
        && ((desc.Filter.0 >> 7) & 3) == 0
        && desc.ComparisonFunc == D3D12_COMPARISON_FUNC_NEVER
    {
        desc.MaxAnisotropy = desc.MaxAnisotropy.max(floor).clamp(1, 16);
    }
    desc
}

/// Raises `MaxAnisotropy` to [`anisotropy_floor`] on plain anisotropic
/// `CreateSampler` descriptors while leaving point, linear, comparison, and
/// min/max reduction samplers untouched.
pub(crate) fn adjust_host_anisotropy(desc: D3D12_SAMPLER_DESC) -> D3D12_SAMPLER_DESC {
    adjust_host_anisotropy_with(desc, anisotropy_floor())
}

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

impl Fields {
    fn host(&self) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        let aniso = self.mag >= 2 || self.min >= 2;
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let filter = if aniso {
            0x55
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: D3D12_TEXTURE_ADDRESS_MODE(self.address[0] as i32),
            AddressV: D3D12_TEXTURE_ADDRESS_MODE(self.address[1] as i32),
            AddressW: D3D12_TEXTURE_ADDRESS_MODE(self.address[2] as i32),
            MipLODBias: self.bias,
            MaxAnisotropy: if aniso {
                self.anisotropy.max(anisotropy_floor()).clamp(1, 16)
            } else {
                1
            },
            ComparisonFunc: D3D12_COMPARISON_FUNC(self.compare.max(1) as i32),
            BorderColor: self.border,
            MinLOD: self.min_lod,
            // Without a mip filter the console samples mip 0 only.
            MaxLOD: if self.mip == 0 {
                self.min_lod
            } else {
                self.max_lod
            },
        }
    }
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
pub(crate) fn console(words: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: f(11),
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anisotropy_floor_from_respects_env_and_discrete_native() {
        assert_eq!(anisotropy_floor_from(None, true), 16);
        assert_eq!(anisotropy_floor_from(Some(""), true), 16);
        assert_eq!(anisotropy_floor_from(Some("   "), true), 16);
        assert_eq!(anisotropy_floor_from(None, false), 1);
        assert_eq!(anisotropy_floor_from(Some(""), false), 1);

        for off in ["0", "off", "OFF", "default", "DEFAULT", "console", " Console "] {
            assert_eq!(anisotropy_floor_from(Some(off), true), 1, "off={off:?}");
        }
        assert_eq!(anisotropy_floor_from(Some("8"), false), 8);
        assert_eq!(anisotropy_floor_from(Some("16"), false), 16);
        assert_eq!(anisotropy_floor_from(Some("32"), false), 16);
        assert_eq!(anisotropy_floor_from(Some("1"), true), 1);
        assert_eq!(anisotropy_floor_from(Some("bogus"), true), 1);
    }

    #[test]
    fn adjust_host_anisotropy_upgrades_only_plain_anisotropic_samplers() {
        let base = |filter: D3D12_FILTER, cmp: D3D12_COMPARISON_FUNC, aniso: u32| D3D12_SAMPLER_DESC {
            Filter: filter,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            MipLODBias: 0.0,
            MaxAnisotropy: aniso,
            ComparisonFunc: cmp,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };

        // Plain anisotropic sampler gets raised to floor 16.
        let aniso = adjust_host_anisotropy_with(
            base(D3D12_FILTER_ANISOTROPIC, D3D12_COMPARISON_FUNC_NEVER, 4),
            16,
        );
        assert_eq!(aniso.MaxAnisotropy, 16);

        // Point, linear, comparison, min/max reduction, and non-NEVER comparison func stay untouched.
        for (filter, cmp, aniso_in) in [
            (D3D12_FILTER_MIN_MAG_MIP_POINT, D3D12_COMPARISON_FUNC_NEVER, 1),
            (D3D12_FILTER_MIN_MAG_MIP_LINEAR, D3D12_COMPARISON_FUNC_NEVER, 1),
            (D3D12_FILTER_COMPARISON_ANISOTROPIC, D3D12_COMPARISON_FUNC_LESS_EQUAL, 4),
            (D3D12_FILTER_COMPARISON_ANISOTROPIC, D3D12_COMPARISON_FUNC_NEVER, 4),
            (D3D12_FILTER_MINIMUM_ANISOTROPIC, D3D12_COMPARISON_FUNC_NEVER, 4),
            (D3D12_FILTER_MAXIMUM_ANISOTROPIC, D3D12_COMPARISON_FUNC_NEVER, 4),
            (D3D12_FILTER_ANISOTROPIC, D3D12_COMPARISON_FUNC_LESS, 4),
        ] {
            let out = adjust_host_anisotropy_with(base(filter, cmp, aniso_in), 16);
            assert_eq!(out.MaxAnisotropy, aniso_in, "filter={filter:?} cmp={cmp:?}");
        }
    }
}
