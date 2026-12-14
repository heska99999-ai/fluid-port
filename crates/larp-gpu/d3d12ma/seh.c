/*
 * Native Windows MSVC C SEH (__try/__except) guard for isolating hardware
 * exceptions raised inside D3D12 driver PSO compilers
 * (nvgpucomp64.dll, nvwgf2umx.dll, amdxc64.dll).
 *
 * Keeps the complete SEH frame in pure C: no Rust closure or trampoline ever
 * runs inside __try, so an SEH unwind never crosses a Rust stack frame.
 * Compiled as pure C via a separate cc::Build in crates/larp-gpu/build.rs
 * so MSVC emits standard x64 .pdata/.xdata C SEH unwind tables without
 * C++ exception-handling conflicts.
 */

#define COBJMACROS
#include <windows.h>
#include <d3d12.h>
#include <malloc.h>
#include <stddef.h>
#include <stdint.h>

typedef struct LarpSehFault {
    uint32_t code;
    uint32_t caught;
    uintptr_t instruction;
    uintptr_t module_base;
    uintptr_t fault_address;
    uint32_t module_id;
    uint32_t _pad;
} LarpSehFault;

static void larp_seh_zero_fault(LarpSehFault *fault) {
    if (fault != NULL) {
        fault->code = 0;
        fault->caught = 0;
        fault->instruction = 0;
        fault->module_base = 0;
        fault->fault_address = 0;
        fault->module_id = 0;
        fault->_pad = 0;
    }
}

/*
 * Filters a hardware exception record against an explicit list of loaded
 * driver compiler module handles. Also exercised directly by Rust unit tests
 * with synthetic EXCEPTION_RECORDs.
 *
 * Accepts only continuable hardware faults whose ExceptionAddress resides in
 * a MEM_IMAGE mapping belonging to one of `modules[0..module_count]`.
 * Deliberately leaves debugger/runtime exceptions (STATUS_BREAKPOINT, C++ EH
 * 0xE06D7363, SetThreadName, etc.) and faults outside driver compiler DLLs
 * untouched (EXCEPTION_CONTINUE_SEARCH).
 */
int larp_seh_filter_in_modules(
    const EXCEPTION_RECORD *record,
    const HMODULE *modules,
    size_t module_count,
    LarpSehFault *fault
) {
    MEMORY_BASIC_INFORMATION region;
    DWORD code;
    size_t i;

    if (record == NULL || modules == NULL || module_count == 0 || fault == NULL) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if (record->ExceptionFlags != 0) {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    code = record->ExceptionCode;
    switch (code) {
    case EXCEPTION_ACCESS_VIOLATION:
    case EXCEPTION_IN_PAGE_ERROR:
    case EXCEPTION_ILLEGAL_INSTRUCTION:
    case EXCEPTION_PRIV_INSTRUCTION:
    case EXCEPTION_INT_DIVIDE_BY_ZERO:
    case EXCEPTION_INT_OVERFLOW:
    case EXCEPTION_DATATYPE_MISALIGNMENT:
    case EXCEPTION_ARRAY_BOUNDS_EXCEEDED:
    case EXCEPTION_STACK_OVERFLOW:
        break;
    default:
        return EXCEPTION_CONTINUE_SEARCH;
    }

    if (!VirtualQuery(record->ExceptionAddress, &region, sizeof(region)) ||
        region.Type != MEM_IMAGE || region.AllocationBase == NULL) {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    for (i = 0; i < module_count; ++i) {
        if (modules[i] != NULL && region.AllocationBase == (void *)modules[i]) {
            fault->code = (uint32_t)code;
            fault->caught = 1;
            fault->instruction = (uintptr_t)record->ExceptionAddress;
            fault->module_base = (uintptr_t)modules[i];
            fault->fault_address =
                ((code == EXCEPTION_ACCESS_VIOLATION || code == EXCEPTION_IN_PAGE_ERROR) &&
                 record->NumberParameters >= 2)
                    ? (uintptr_t)record->ExceptionInformation[1]
                    : 0;
            fault->module_id = (uint32_t)(i + 1);
            fault->_pad = 0;
            return EXCEPTION_EXECUTE_HANDLER;
        }
    }

    return EXCEPTION_CONTINUE_SEARCH;
}

#if defined(_MSC_VER)
/*
 * Resolve driver compiler DLLs lazily on fault only; never load a DLL or
 * alter its reference count.
 * 1-based module_id matches DRIVER_COMPILER_MODULES in pipeline/host.rs:
 *   1: nvgpucomp64.dll (NVIDIA shader compiler)
 *   2: nvwgf2umx.dll   (NVIDIA D3D12 UMD)
 *   3: amdxc64.dll     (AMD D3D12 shader compiler)
 */
static LONG larp_seh_filter(EXCEPTION_POINTERS *ep, LarpSehFault *fault) {
    HMODULE modules[3];

    if (ep == NULL || ep->ExceptionRecord == NULL || fault == NULL) {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    modules[0] = GetModuleHandleW(L"nvgpucomp64.dll");
    modules[1] = GetModuleHandleW(L"nvwgf2umx.dll");
    modules[2] = GetModuleHandleW(L"amdxc64.dll");

    return (LONG)larp_seh_filter_in_modules(ep->ExceptionRecord, modules, 3, fault);
}
#endif

/*
 * Only the direct C COM vtable call runs inside __try. Descriptors, caching,
 * logging, and warm-bad.txt recording remain in Rust. On a caught driver
 * fault, *out is cleared to NULL, _resetstkoflw() restores the stack guard
 * page after EXCEPTION_STACK_OVERFLOW, and E_FAIL is returned.
 */
#if defined(_MSC_VER)
#define LARP_GUARDED_CREATE(fn_name, device_type, desc_type, com_method)                 \
    HRESULT fn_name(                                                                     \
        device_type *device,                                                             \
        const desc_type *desc,                                                           \
        REFIID iid,                                                                      \
        void **out,                                                                      \
        LarpSehFault *fault                                                              \
    ) {                                                                                  \
        LarpSehFault local_fault;                                                        \
        HRESULT hr = E_FAIL;                                                             \
        larp_seh_zero_fault(fault);                                                      \
        if (out != NULL) {                                                               \
            *out = NULL;                                                                 \
        }                                                                                \
        if (device == NULL || desc == NULL || iid == NULL || out == NULL) {              \
            return E_INVALIDARG;                                                         \
        }                                                                                \
        larp_seh_zero_fault(&local_fault);                                               \
        __try {                                                                          \
            hr = com_method(device, desc, iid, out);                                     \
        } __except (larp_seh_filter(GetExceptionInformation(), &local_fault)) {          \
            *out = NULL;                                                                 \
            hr = E_FAIL;                                                                 \
        }                                                                                \
        if (local_fault.caught != 0) {                                                   \
            if (local_fault.code == (uint32_t)EXCEPTION_STACK_OVERFLOW) {                \
                (void)_resetstkoflw();                                                   \
            }                                                                            \
            if (fault != NULL) {                                                         \
                *fault = local_fault;                                                    \
            }                                                                            \
            return E_FAIL;                                                               \
        }                                                                                \
        return hr;                                                                       \
    }
#else
#define LARP_GUARDED_CREATE(fn_name, device_type, desc_type, com_method)                 \
    HRESULT fn_name(                                                                     \
        device_type *device,                                                             \
        const desc_type *desc,                                                           \
        REFIID iid,                                                                      \
        void **out,                                                                      \
        LarpSehFault *fault                                                              \
    ) {                                                                                  \
        larp_seh_zero_fault(fault);                                                      \
        if (out != NULL) {                                                               \
            *out = NULL;                                                                 \
        }                                                                                \
        if (device == NULL || desc == NULL || iid == NULL || out == NULL) {              \
            return E_INVALIDARG;                                                         \
        }                                                                                \
        return com_method(device, desc, iid, out);                                       \
    }
#endif

LARP_GUARDED_CREATE(
    larp_guard_compute,
    ID3D12Device,
    D3D12_COMPUTE_PIPELINE_STATE_DESC,
    ID3D12Device_CreateComputePipelineState
)
LARP_GUARDED_CREATE(
    larp_guard_graphics,
    ID3D12Device,
    D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    ID3D12Device_CreateGraphicsPipelineState
)
LARP_GUARDED_CREATE(
    larp_guard_stream,
    ID3D12Device2,
    D3D12_PIPELINE_STATE_STREAM_DESC,
    ID3D12Device2_CreatePipelineState
)
