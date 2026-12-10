/*
 * Native Windows MSVC C SEH (__try/__except) trampoline for isolating
 * hardware exceptions raised inside D3D12 driver PSO compilers
 * (nvgpucomp64.dll, amdxc64.dll, nvwgf2umx.dll).
 *
 * Compiled as pure C via a separate cc::Build in crates/larp-gpu/build.rs
 * so MSVC emits standard x64 .pdata/.xdata C SEH unwind tables without
 * C++ exception-handling conflicts.
 */

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <malloc.h>
#include <stdint.h>

typedef void (*larp_seh_fn)(void *ctx);

#if defined(_MSC_VER)
static LONG larp_seh_filter(
    EXCEPTION_POINTERS *ep,
    uint32_t *exc_code,
    uintptr_t *exc_addr
) {
    DWORD code = 0;
    uintptr_t addr = 0;

    if (ep != NULL && ep->ExceptionRecord != NULL) {
        code = ep->ExceptionRecord->ExceptionCode;
        addr = (uintptr_t)ep->ExceptionRecord->ExceptionAddress;
    }

    /*
     * Catch hardware faults that driver shader compilers can trigger.
     * Deliberately leave debugger/runtime exceptions (STATUS_BREAKPOINT,
     * C++ EH 0xE06D7363, SetThreadName, etc.) untouched.
     */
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
        if (exc_code != NULL) {
            *exc_code = (uint32_t)code;
        }
        if (exc_addr != NULL) {
            *exc_addr = addr;
        }
        return EXCEPTION_EXECUTE_HANDLER;
    default:
        return EXCEPTION_CONTINUE_SEARCH;
    }
}
#endif

/*
 * Invokes `fn(ctx)` inside a Windows SEH __try/__except block.
 *
 * Returns:
 *   0 if `fn(ctx)` returned normally (`exc_code` and `exc_addr` untouched),
 *   1 if a hardware exception was caught (`exc_code` and `exc_addr` populated).
 */
int larp_seh_call(
    larp_seh_fn fn,
    void *ctx,
    uint32_t *exc_code,
    uintptr_t *exc_addr
) {
    if (fn == NULL) {
        return 0;
    }

#if defined(_MSC_VER)
    {
        uint32_t code = 0;
        uintptr_t addr = 0;
        int caught = 0;

        __try {
            fn(ctx);
        } __except (larp_seh_filter(GetExceptionInformation(), &code, &addr)) {
            caught = 1;
        }

        if (caught) {
            if (code == (uint32_t)EXCEPTION_STACK_OVERFLOW) {
                (void)_resetstkoflw();
            }
            if (exc_code != NULL) {
                *exc_code = code;
            }
            if (exc_addr != NULL) {
                *exc_addr = addr;
            }
            return 1;
        }
        return 0;
    }
#else
    (void)exc_code;
    (void)exc_addr;
    fn(ctx);
    return 0;
#endif
}

/*
 * Controlled fault trigger for unit tests: performs a volatile 32-bit load
 * from `addr` (NULL in tests) in C so debug-mode Rust pointer preconditions
 * do not panic before the CPU raises EXCEPTION_ACCESS_VIOLATION.
 */
#if defined(_MSC_VER)
__declspec(noinline)
#endif
void larp_seh_test_read(void *addr) {
    volatile const uint32_t *p = (volatile const uint32_t *)addr;
    volatile uint32_t sink = *p;
    (void)sink;
}
