//! Whether the card's BAR is large (Resizable BAR / Smart Access Memory on), asked of Vulkan:
//! a heap of card memory the CPU can map larger than the classic 256 MiB window. D3D12 says it
//! only through GPU upload heaps, which need Windows 11 24H2 (WDDM 3.2) and a recent driver, and
//! NVIDIA's NVAPI query only when CPU-visible VRAM is asked for; Vulkan's memory heaps say it on
//! every Windows with any vendor's driver. `vulkan-1.dll` comes with the video driver; without
//! it, or with no matching card, the answer is unknown.

#[cfg(any(windows, test))]
/// A mappable card-memory heap above this is a large BAR (the classic window is 256 MiB; some
/// drivers show a little less).
const LARGE_BAR_BYTES: u64 = 512 << 20;

#[cfg(any(windows, test))]
const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
#[cfg(any(windows, test))]
const VK_MEMORY_PROPERTY_DEVICE_LOCAL: u32 = 0x1;
#[cfg(any(windows, test))]
const VK_MEMORY_PROPERTY_HOST_VISIBLE: u32 = 0x2;
#[cfg(any(windows, test))]
const VK_MEMORY_HEAP_DEVICE_LOCAL: u32 = 0x1;

#[cfg(any(windows, test))]
#[repr(C)]
struct InstanceCreateInfo {
    s_type: u32,
    p_next: *const std::ffi::c_void,
    flags: u32,
    p_application_info: *const std::ffi::c_void,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const u8,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const u8,
}

#[cfg(any(windows, test))]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MemoryType {
    property_flags: u32,
    heap_index: u32,
}

#[cfg(any(windows, test))]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MemoryHeap {
    size: u64,
    flags: u32,
}

#[cfg(any(windows, test))]
#[repr(C)]
struct MemoryProperties {
    memory_type_count: u32,
    memory_types: [MemoryType; 32],
    memory_heap_count: u32,
    memory_heaps: [MemoryHeap; 16],
}

/// `VkPhysicalDeviceProperties` is 824 bytes on 64-bit; only its first four words are read
/// (apiVersion, driverVersion, vendorID, deviceID). Room to spare.
#[cfg(windows)]
#[repr(C, align(8))]
struct DeviceProperties([u32; 512]);

/// The largest heap of card memory the CPU can map, given a device's memory properties.
#[cfg(any(windows, test))]
fn mappable_card_bytes(p: &MemoryProperties) -> u64 {
    let types = &p.memory_types[..(p.memory_type_count as usize).min(32)];
    let heaps = &p.memory_heaps[..(p.memory_heap_count as usize).min(16)];
    types
        .iter()
        .filter(|t| {
            let want = VK_MEMORY_PROPERTY_DEVICE_LOCAL | VK_MEMORY_PROPERTY_HOST_VISIBLE;
            t.property_flags & want == want
        })
        .filter_map(|t| heaps.get(t.heap_index as usize))
        .filter(|h| h.flags & VK_MEMORY_HEAP_DEVICE_LOCAL != 0)
        .map(|h| h.size)
        .max()
        .unwrap_or(0)
}

/// Whether the card `vendor`:`device` (PCI ids) cannot have a large BAR at all, whatever the
/// BIOS says: NVIDIA's before the GeForce RTX 30 (Ampere's ids start at 0x2200; the RTX 20, GTX
/// 16 and older never got Resizable BAR). Only cards known to lack it: others may have it.
pub fn card_lacks_bar(vendor: u32, device: u32) -> bool {
    vendor == 0x10de && device < 0x2200
}

/// Primary hardware GPU identity queried via System32 `dxgi.dll`.
#[cfg(windows)]
#[derive(Debug, Clone)]
pub struct AdapterId {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Queries the highest-VRAM hardware DXGI adapter directly from System32 `dxgi.dll`
/// (avoiding any proxy `dxgi.dll` beside `larp.exe`).
#[cfg(windows)]
pub fn primary_adapter() -> Option<AdapterId> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: [u32; 2],
        flags: u32,
    }

    type CreateDxgiFactory1Fn = unsafe extern "system" fn(*const Guid, *mut *mut c_void) -> i32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type EnumAdapters1Fn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetDesc1Fn = unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32;

    const IID_IDXGIFACTORY1: Guid = Guid {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };
    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

    struct LibGuard(windows_sys::Win32::Foundation::HMODULE);
    impl Drop for LibGuard {
        fn drop(&mut self) {
            // SAFETY: owns the handle returned by `LoadLibraryExW`.
            unsafe { FreeLibrary(self.0) };
        }
    }

    let dll_name = to_wide_null("dxgi.dll");
    // SAFETY: loading System32 `dxgi.dll` and invoking standard COM vtable entries.
    unsafe {
        let module = LoadLibraryExW(
            dll_name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            return None;
        }
        let _lib = LibGuard(module);
        let proc = GetProcAddress(module, b"CreateDXGIFactory1\0".as_ptr())?;
        let create_factory: CreateDxgiFactory1Fn = std::mem::transmute(proc);
        let mut factory: *mut c_void = std::ptr::null_mut();
        if create_factory(&IID_IDXGIFACTORY1, &mut factory) < 0 || factory.is_null() {
            return None;
        }

        let f_vtable = *(factory as *const *const *const c_void);
        let enum_adapters1: EnumAdapters1Fn = std::mem::transmute(*f_vtable.add(12));
        let f_release: ReleaseFn = std::mem::transmute(*f_vtable.add(2));

        let mut best: Option<(u64, AdapterId)> = None;
        for idx in 0..16u32 {
            let mut adapter: *mut c_void = std::ptr::null_mut();
            if enum_adapters1(factory, idx, &mut adapter) < 0 || adapter.is_null() {
                break;
            }
            let a_vtable = *(adapter as *const *const *const c_void);
            let get_desc1: GetDesc1Fn = std::mem::transmute(*a_vtable.add(10));
            let a_release: ReleaseFn = std::mem::transmute(*a_vtable.add(2));

            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            if get_desc1(adapter, &mut desc) >= 0 && (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) == 0 {
                let end = desc
                    .description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.description.len());
                let name = String::from_utf16_lossy(&desc.description[..end])
                    .trim()
                    .to_owned();
                let vram = desc.dedicated_video_memory as u64;
                if best.as_ref().is_none_or(|(best_vram, _)| vram > *best_vram) {
                    best = Some((
                        vram,
                        AdapterId {
                            name,
                            vendor_id: desc.vendor_id,
                            device_id: desc.device_id,
                        },
                    ));
                }
            }
            a_release(adapter);
        }

        f_release(factory);
        best.map(|(_, id)| id)
    }
}

/// Whether the card `vendor`:`device` (PCI ids, as DXGI gives them) has a large BAR; `None`
/// when Vulkan cannot say.
#[cfg(windows)]
pub fn large_bar(vendor: u32, device: u32) -> Option<bool> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };

    type CreateInstance =
        unsafe extern "system" fn(*const InstanceCreateInfo, *const c_void, *mut usize) -> i32;
    type DestroyInstance = unsafe extern "system" fn(usize, *const c_void);
    type EnumerateDevices = unsafe extern "system" fn(usize, *mut u32, *mut usize) -> i32;
    type GetProperties = unsafe extern "system" fn(usize, *mut DeviceProperties);
    type GetMemoryProperties = unsafe extern "system" fn(usize, *mut MemoryProperties);

    struct LibGuard(windows_sys::Win32::Foundation::HMODULE);
    impl Drop for LibGuard {
        fn drop(&mut self) {
            // SAFETY: owns the handle returned by `LoadLibraryExW`.
            unsafe { FreeLibrary(self.0) };
        }
    }

    let dll_name = to_wide_null("vulkan-1.dll");
    // SAFETY: vulkan-1.dll from System32, its exported entry points called with structures of
    // their C layout; the instance is destroyed before returning.
    unsafe {
        let lib = LoadLibraryExW(
            dll_name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if lib.is_null() {
            return None;
        }
        let _guard = LibGuard(lib);
        let get = |name: &[u8]| GetProcAddress(lib, name.as_ptr());
        let create: CreateInstance = std::mem::transmute(get(b"vkCreateInstance\0")?);
        let destroy: DestroyInstance = std::mem::transmute(get(b"vkDestroyInstance\0")?);
        let enumerate: EnumerateDevices =
            std::mem::transmute(get(b"vkEnumeratePhysicalDevices\0")?);
        let properties: GetProperties =
            std::mem::transmute(get(b"vkGetPhysicalDeviceProperties\0")?);
        let memory: GetMemoryProperties =
            std::mem::transmute(get(b"vkGetPhysicalDeviceMemoryProperties\0")?);
        let info = InstanceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            p_application_info: std::ptr::null(),
            enabled_layer_count: 0,
            pp_enabled_layer_names: std::ptr::null(),
            enabled_extension_count: 0,
            pp_enabled_extension_names: std::ptr::null(),
        };
        let mut instance = 0usize;
        if create(&info, std::ptr::null(), &mut instance) != 0 || instance == 0 {
            return None;
        }
        let mut count = 0u32;
        let mut answer = None;
        if enumerate(instance, &mut count, std::ptr::null_mut()) >= 0 && count > 0 {
            let mut devices = vec![0usize; count as usize];
            if enumerate(instance, &mut count, devices.as_mut_ptr()) >= 0 {
                for &d in devices.iter().take(count as usize) {
                    let mut p = DeviceProperties([0; 512]);
                    properties(d, &mut p);
                    if p.0[2] != vendor || p.0[3] != device {
                        continue;
                    }
                    let mut m = MemoryProperties {
                        memory_type_count: 0,
                        memory_types: [MemoryType::default(); 32],
                        memory_heap_count: 0,
                        memory_heaps: [MemoryHeap::default(); 16],
                    };
                    memory(d, &mut m);
                    let bytes = mappable_card_bytes(&m);
                    answer = Some(answer.unwrap_or(false) || bytes > LARGE_BAR_BYTES);
                }
            }
        }
        destroy(instance, std::ptr::null());
        answer
    }
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn large_bar(_vendor: u32, _device: u32) -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(types: &[(u32, u32)], heaps: &[(u64, u32)]) -> MemoryProperties {
        let mut m = MemoryProperties {
            memory_type_count: types.len() as u32,
            memory_types: [MemoryType::default(); 32],
            memory_heap_count: heaps.len() as u32,
            memory_heaps: [MemoryHeap::default(); 16],
        };
        for (i, &(property_flags, heap_index)) in types.iter().enumerate() {
            m.memory_types[i] = MemoryType {
                property_flags,
                heap_index,
            };
        }
        for (i, &(size, flags)) in heaps.iter().enumerate() {
            m.memory_heaps[i] = MemoryHeap { size, flags };
        }
        m
    }

    #[test]
    fn nvidia_cards_before_the_rtx_30_lack_it() {
        assert!(card_lacks_bar(0x10de, 0x1f06)); // RTX 2060 SUPER
        assert!(card_lacks_bar(0x10de, 0x2184)); // GTX 1660
        assert!(!card_lacks_bar(0x10de, 0x2204)); // RTX 3090
        assert!(!card_lacks_bar(0x10de, 0x2d05)); // RTX 5060
        assert!(!card_lacks_bar(0x1002, 0x1000)); // not NVIDIA: not said
    }

    #[test]
    fn the_layout_is_vulkans() {
        assert_eq!(std::mem::size_of::<MemoryProperties>(), 520);
        assert_eq!(std::mem::size_of::<InstanceCreateInfo>(), 64);
    }

    #[test]
    fn the_classic_window_is_small_and_a_resized_one_large() {
        // Without ReBAR/SAM: a 256 MiB device-local, host-visible heap beside the card's 16 GiB.
        let small = props(
            &[(0x1, 0), (0x6, 1), (0x7, 2)],
            &[(16 << 30, 1), (32 << 30, 0), (256 << 20, 1)],
        );
        assert!(mappable_card_bytes(&small) <= LARGE_BAR_BYTES);
        // With ReBAR/SAM: the whole card is mappable.
        let large = props(
            &[(0x1, 0), (0x6, 1), (0x7, 0)],
            &[(16 << 30, 1), (32 << 30, 0)],
        );
        assert!(mappable_card_bytes(&large) > LARGE_BAR_BYTES);
        // Host-visible system memory is not card memory.
        let none = props(&[(0x1, 0), (0x6, 1)], &[(16 << 30, 1), (32 << 30, 0)]);
        assert_eq!(mappable_card_bytes(&none), 0);
    }
}
