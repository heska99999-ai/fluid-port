// The layer's use of D3D12 Memory Allocator (D3D12MemAlloc.h, D3D12MemAlloc.cpp: AMD's, v3.3.0, as
// released but for one change marked `larp:`, a narrower search with the same result; LICENSE.txt,
// NOTICES.txt), as C functions for `larp_gpu::texheap`.
//
// A texture is placed in a piece of a heap of one of three pools of the allocator's: by what the heap
// may hold (textures that are targets, and those that are not: as the lowest heap tier wants them),
// and the textures placed on 4 KiB apart from the others (below).
// The pools have a fixed heap size. That is what keeps the allocator's own budget rule out: in its
// default pools, and in a pool that sizes its heaps itself, an allocation made while the process is
// over the system's budget gets a heap of its own before the heaps there are looked at
// (`CalcAllocationParams`, `AllocateMemory`), so their free space is never taken again and every
// texture is a heap. A pool with a fixed heap size has no such path. Whether a pool may make a heap
// is the caller's word (`grow`).
//
// A small texture is placed on 4 KiB where the host allows it (`on_4k`): at the default alignment
// every texture takes a multiple of 64 KiB, and most streamed textures are smaller than that. The
// allocator asks for it only on its own `CreateResource` path, which would own the texture; here
// the caller's `AllocateMemory` is given the sizes the device answers. These textures have heaps of
// their own: tens of thousands of pieces of a few KiB, taken and given back among pieces of
// megabytes, leave free space in which no large texture fits, and a heap is then made for one with
// hundreds of megabytes free (a drive as a Series S: 12 heaps made so with 600 to 870 MB free).
//
// The piece is the texture's private data, so it goes back to the allocator when the host destroys
// the texture, whoever held it last.
#include "D3D12MemAlloc.h"
#include <atomic>
#include <cstdlib>
#include <cstring>
#include <new>
#include <vector>

// `LARP_TEXHEAP_FAST` (LarpCeption / NoxVI f23fa82): per-thread bounded cache of
// `ID3D12Device::GetResourceAllocationInfo` results keyed by device + allocator +
// full `D3D12_RESOURCE_DESC` fields. Default ON; `0`/`off`/`false`/`no` disables.
static bool texheap_fast_disabled(const char* v) {
    if (!v) return false;
    while (*v == ' ' || *v == '\t' || *v == '\r' || *v == '\n') ++v;
    const char* end = v + std::strlen(v);
    while (end > v && (end[-1] == ' ' || end[-1] == '\t' || end[-1] == '\r' || end[-1] == '\n')) --end;
    const size_t len = static_cast<size_t>(end - v);
    auto eq_ci = [&](const char* lit) {
        if (len != std::strlen(lit)) return false;
        for (size_t i = 0; i < len; ++i) {
            char c = v[i];
            if (c >= 'A' && c <= 'Z') c = static_cast<char>(c - 'A' + 'a');
            if (c != lit[i]) return false;
        }
        return true;
    };
    return eq_ci("0") || eq_ci("off") || eq_ci("false") || eq_ci("no");
}

static bool texheap_fast() {
    static const bool enabled = !texheap_fast_disabled(std::getenv("LARP_TEXHEAP_FAST"));
    return enabled;
}

// {5C2E8E1B-93F4-4B0C-A6D1-3E7F0B2A9C44}
static const GUID PIECE = { 0x5c2e8e1b, 0x93f4, 0x4b0c, { 0xa6, 0xd1, 0x3e, 0x7f, 0x0b, 0x2a, 0x9c, 0x44 } };

static const UINT64 MEDIUM_MOST = 1ULL << 20;   // 1 MiB
static const UINT64 LARGE_MOST  = 4ULL << 20;   // 4 MiB
static const UINT64 XLARGE_MOST = 16ULL << 20;  // 16 MiB

// Per-ID3D12Heap ref-counted atomic byte & piece counter stored directly in each
// `Piece`, eliminating exclusive `SRWLOCK` + `std::unordered_map` churn on hot
// texture allocations and releases.
struct HeapCounter {
    ID3D12Heap* heap;
    UINT64 heap_id;
    std::atomic<UINT64> used_bytes;
    std::atomic<UINT32> live_pieces;
    // 1 held by `HeapTable` while `in_table` is true, plus 1 per live `Piece`.
    std::atomic<UINT32> refs;
    bool is_rt;
    bool in_table;

    HeapCounter(ID3D12Heap* h, UINT64 id, bool rt)
        : heap(h), heap_id(id), used_bytes(0), live_pieces(0), refs(1), is_rt(rt), in_table(true) {}

    void add_ref() {
        refs.fetch_add(1, std::memory_order_relaxed);
    }

    void release_ref() {
        if (refs.fetch_sub(1, std::memory_order_acq_rel) == 1) {
            delete this;
        }
    }
};

// Flat open-addressed hash table with backward-shift deletion (zero tombstones,
// zero per-entry node malloc/free). Hot `Piece::Release` never takes `lock`
// unless a heap empties completely (`live_pieces: 1 -> 0`); hot `acquire` on an
// existing heap only takes `SRWLockShared` and updates `HeapCounter` atomically.
struct HeapTable {
    struct Slot {
        UINT64 key;
        HeapCounter* val;
    };

    SRWLOCK lock;
    Slot* slots;
    size_t cap;
    size_t count;

    static size_t hash_u64(UINT64 k) {
        k ^= k >> 33;
        k *= 0xff51afd7ed558ccdULL;
        k ^= k >> 33;
        k *= 0xc4ceb9fe1a85ec53ULL;
        k ^= k >> 33;
        return static_cast<size_t>(k);
    }

    void init() {
        InitializeSRWLock(&lock);
        slots = nullptr;
        cap = 0;
        count = 0;
    }

    void destroy() {
        AcquireSRWLockExclusive(&lock);
        if (slots) {
            for (size_t i = 0; i < cap; ++i) {
                if (slots[i].key != 0) {
                    HeapCounter* c = slots[i].val;
                    c->in_table = false;
                    c->release_ref();
                }
            }
            std::free(slots);
            slots = nullptr;
        }
        cap = 0;
        count = 0;
        ReleaseSRWLockExclusive(&lock);
    }

    HeapCounter* find_locked(UINT64 key) const {
        if (cap == 0 || key == 0) return nullptr;
        const size_t mask = cap - 1;
        size_t i = hash_u64(key) & mask;
        while (slots[i].key != 0) {
            if (slots[i].key == key) return slots[i].val;
            i = (i + 1) & mask;
        }
        return nullptr;
    }

    bool grow_locked() {
        const size_t next_cap = cap ? (cap * 2) : 64;
        Slot* next = static_cast<Slot*>(std::calloc(next_cap, sizeof(Slot)));
        if (!next) return false;
        const size_t mask = next_cap - 1;
        for (size_t i = 0; i < cap; ++i) {
            if (slots[i].key != 0) {
                size_t j = hash_u64(slots[i].key) & mask;
                while (next[j].key != 0) j = (j + 1) & mask;
                next[j] = slots[i];
            }
        }
        std::free(slots);
        slots = next;
        cap = next_cap;
        return true;
    }

    bool insert_locked(UINT64 key, HeapCounter* val) {
        if ((count + 1) * 2 > cap) {
            if (!grow_locked()) return false;
        }
        const size_t mask = cap - 1;
        size_t i = hash_u64(key) & mask;
        while (slots[i].key != 0) {
            i = (i + 1) & mask;
        }
        slots[i].key = key;
        slots[i].val = val;
        ++count;
        return true;
    }

    void erase_locked(UINT64 key) {
        if (cap == 0 || key == 0) return;
        const size_t mask = cap - 1;
        size_t i = hash_u64(key) & mask;
        while (slots[i].key != 0 && slots[i].key != key) {
            i = (i + 1) & mask;
        }
        if (slots[i].key != key) return;
        slots[i].key = 0;
        slots[i].val = nullptr;
        --count;
        // Backward-shift deletion preserves probe chains without tombstones.
        size_t gap = i;
        size_t cur = (i + 1) & mask;
        while (slots[cur].key != 0) {
            const size_t home = hash_u64(slots[cur].key) & mask;
            if (((gap - home) & mask) < ((cur - home) & mask)) {
                slots[gap] = slots[cur];
                slots[cur].key = 0;
                slots[cur].val = nullptr;
                gap = cur;
            }
            cur = (cur + 1) & mask;
        }
    }

    // Registers a new allocation of `bytes` in `heap` (`heap_id != 0`) and returns
    // a ref-counted `HeapCounter*` for the owning `Piece` to hold directly.
    HeapCounter* acquire(ID3D12Heap* heap, UINT64 heap_id, UINT64 bytes, bool is_rt) {
        if (heap_id == 0 || bytes == 0) return nullptr;
        // Fast path: existing heap under shared lock (concurrent allocations proceed in parallel).
        AcquireSRWLockShared(&lock);
        HeapCounter* existing = find_locked(heap_id);
        if (existing) {
            existing->add_ref();
            existing->live_pieces.fetch_add(1, std::memory_order_acq_rel);
            existing->used_bytes.fetch_add(bytes, std::memory_order_release);
            ReleaseSRWLockShared(&lock);
            return existing;
        }
        ReleaseSRWLockShared(&lock);

        // Slow path: first live allocation in a newly created heap.
        AcquireSRWLockExclusive(&lock);
        HeapCounter* c = find_locked(heap_id);
        if (!c) {
            c = new HeapCounter(heap, heap_id, is_rt);
            if (!insert_locked(heap_id, c)) {
                c->in_table = false;
                delete c;
                ReleaseSRWLockExclusive(&lock);
                return nullptr;
            }
        }
        c->add_ref();
        c->live_pieces.fetch_add(1, std::memory_order_acq_rel);
        c->used_bytes.fetch_add(bytes, std::memory_order_release);
        ReleaseSRWLockExclusive(&lock);
        return c;
    }

    // Releases a `Piece`'s share of `bytes` on `c`. Completely lock-free unless
    // this was the last live piece in the heap (`live_pieces: 1 -> 0`).
    void release(HeapCounter* c, UINT64 bytes) {
        if (!c) return;
        c->used_bytes.fetch_sub(bytes, std::memory_order_acq_rel);
        const UINT32 rem = c->live_pieces.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (rem == 0) {
            bool drop_table_ref = false;
            AcquireSRWLockExclusive(&lock);
            if (c->in_table && c->live_pieces.load(std::memory_order_acquire) == 0) {
                erase_locked(c->heap_id);
                c->in_table = false;
                drop_table_ref = true;
            }
            ReleaseSRWLockExclusive(&lock);
            if (drop_table_ref) {
                c->release_ref();
            }
        }
        c->release_ref();
    }

    UINT64 used(UINT64 heap_id) {
        if (heap_id == 0) return 0;
        AcquireSRWLockShared(&lock);
        HeapCounter* c = find_locked(heap_id);
        const UINT64 bytes = c ? c->used_bytes.load(std::memory_order_acquire) : 0;
        ReleaseSRWLockShared(&lock);
        return bytes;
    }

    // Collects AddRef'd `ID3D12Heap*` pointers for all live RT/DS heaps.
    // Safe because `Piece::Release` unlinks an emptied `HeapCounter` under
    // `SRWLockExclusive` BEFORE calling `alloc_->Release()`.
    void collect_rt_heaps(std::vector<ID3D12Heap*>& out) {
        AcquireSRWLockShared(&lock);
        for (size_t i = 0; i < cap; ++i) {
            if (slots[i].key != 0) {
                HeapCounter* c = slots[i].val;
                if (c->is_rt && c->heap != nullptr) {
                    c->heap->AddRef();
                    out.push_back(c->heap);
                }
            }
        }
        ReleaseSRWLockShared(&lock);
    }
};

static std::atomic<bool> g_residency_supported{ true };

static void set_heaps_priority(ID3D12Device* device, ID3D12Pageable* const* pageables, UINT32 count, UINT32 raw_priority) {
    if (!device || !pageables || count == 0 || raw_priority == 0) return;
    if (!g_residency_supported.load(std::memory_order_relaxed)) return;
    ID3D12Device1* dev1 = nullptr;
    if (FAILED(device->QueryInterface(IID_PPV_ARGS(&dev1))) || !dev1) {
        g_residency_supported.store(false, std::memory_order_relaxed);
        return;
    }
    const D3D12_RESIDENCY_PRIORITY prio = static_cast<D3D12_RESIDENCY_PRIORITY>(raw_priority);
    HRESULT hr;
    if (count == 1) {
        hr = dev1->SetResidencyPriority(1, pageables, &prio);
    } else {
        std::vector<D3D12_RESIDENCY_PRIORITY> prios(count, prio);
        hr = dev1->SetResidencyPriority(count, pageables, prios.data());
    }
    if (hr == E_NOTIMPL || hr == E_NOINTERFACE) {
        g_residency_supported.store(false, std::memory_order_relaxed);
    }
    dev1->Release();
}

static void set_heap_priority(ID3D12Device* device, ID3D12Heap* heap, UINT32 raw_priority) {
    if (!heap) return;
    ID3D12Pageable* pageable = heap;
    set_heaps_priority(device, &pageable, 1, raw_priority);
}

// A description as a key: every field, no padding.
struct InfoKey {
    UINT64 words[6];
    bool operator==(const InfoKey& other) const { return std::memcmp(words, other.words, sizeof words) == 0; }
};

static InfoKey key_of(const D3D12_RESOURCE_DESC* d) {
    InfoKey k;
    k.words[0] = static_cast<UINT64>(d->Dimension) | static_cast<UINT64>(d->Layout) << 32;
    k.words[1] = d->Alignment;
    k.words[2] = d->Width;
    k.words[3] = static_cast<UINT64>(d->Height) | static_cast<UINT64>(d->DepthOrArraySize) << 32 |
                 static_cast<UINT64>(d->MipLevels) << 48;
    k.words[4] = static_cast<UINT64>(d->Format) | static_cast<UINT64>(d->Flags) << 32;
    k.words[5] = static_cast<UINT64>(d->SampleDesc.Count) | static_cast<UINT64>(d->SampleDesc.Quality) << 32;
    return k;
}

static size_t hash_of(const InfoKey& key) {
    UINT64 h = 0xcbf29ce484222325ull;
    for (UINT64 w : key.words) {
        h ^= w;
        h *= 0x100000001b3ull;
        h ^= h >> 29;
    }
    return static_cast<size_t>(h);
}

// What the device answered for a description (`allocation_info`), in the slot of the description's
// hash: a later description of the same slot takes it over. No allocation after the allocator's.
struct InfoSlot {
    InfoKey key;
    D3D12_RESOURCE_ALLOCATION_INFO info;
    bool kept;
};
static constexpr size_t INFO_SLOTS = 4096;

struct Heaps {
    D3D12MA::Allocator* allocator;
    // When `pack` is true (`LARP_TEXHEAP_PACK`, default ON), 5 size-segregated pools:
    //   [0] medium non-RT (<= 1 MiB, 64 KiB aligned)       -> block / 2 (16 MiB on <=12 GB, 32 MiB on 16+ GB)
    //   [1] RT / DS targets (<= block)                      -> block     (32 MiB on <=12 GB, 64 MiB on 16+ GB)
    //   [2] tiny 4 KiB-aligned non-RT (<= 128 KiB)          -> block / 4 ( 8 MiB on <=12 GB, 16 MiB on 16+ GB)
    //   [3] large non-RT (1 MiB < size <= 4 MiB)            -> block / 2 (16 MiB on <=12 GB, 32 MiB on 16+ GB)
    //   [4] xlarge non-RT (> 4 MiB)                         -> block     (32 MiB on <=12 GB, 64 MiB on 16+ GB)
    // When `pack` is false (`LARP_TEXHEAP_PACK=0`/`off`), 3 legacy pools of `block` bytes:
    //   [0] non-RT textures, [1] targets, [2] 4 KiB non-RT textures.
    D3D12MA::Pool* pools[5];
    int pool_count;
    UINT64 block;
    bool pack;
    // WDDM residency priorities (0 = leave WDDM default NORMAL).
    UINT32 rt_priority;
    UINT32 uav_priority;
    // Per-ID3D12Heap live allocation bytes & RT-heap index (`LARP_KEPT_BY_HEAP` / `#4684`).
    HeapTable used_by_heap;
    // Shared 4096-slot `GetResourceAllocationInfo` cache across all threads (L2 behind
    // `LARP_TEXHEAP_FAST`'s lock-free TLS L1 cache; zero heap allocations after create).
    SRWLOCK info_lock;
    InfoSlot infos[INFO_SLOTS];
};

// Private-data COM wrapper that binds a D3D12MA::Allocation to its ID3D12Resource,
// holds a direct `HeapCounter*` for lock-free byte accounting, and releases the
// counter right before releasing the underlying allocation when the resource dies.
class Piece final : public IUnknown {
public:
    Piece(Heaps* heaps, D3D12MA::Allocation* alloc, HeapCounter* counter, UINT64 heap_id, UINT64 bytes)
        : ref_count_(1), heaps_(heaps), alloc_(alloc), counter_(counter), heap_id_(heap_id), bytes_(bytes) {}

    UINT64 heap_id() const { return heap_id_; }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == __uuidof(IUnknown)) {
            *ppv = static_cast<IUnknown*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    ULONG STDMETHODCALLTYPE AddRef() override {
        return ref_count_.fetch_add(1, std::memory_order_relaxed) + 1;
    }

    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG next = ref_count_.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (next == 0) {
            // Decrement/unlink before releasing `alloc_` so the ID3D12Heap* cannot be
            // destroyed and its address recycled before the counter drops to 0.
            if (heaps_ && counter_) {
                heaps_->used_by_heap.release(counter_, bytes_);
            }
            if (alloc_) alloc_->Release();
            delete this;
        }
        return next;
    }

private:
    std::atomic<ULONG> ref_count_;
    Heaps* heaps_;
    D3D12MA::Allocation* alloc_;
    HeapCounter* counter_;
    UINT64 heap_id_;
    UINT64 bytes_;
};

static D3D12_HEAP_FLAGS holds(int target) {
    return target ? D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES : D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
}

// The allocator and its pools of heaps (size-segregated best-fit when `pack` is non-zero).
// `rt_priority` sets `D3D12MA::POOL_DESC::ResidencyPriority` on Pool [1] (RT/DS) and
// dedicated RT/DS heaps; `uav_priority` tags dedicated UAV texture heaps (0 = leave default).
extern "C" HRESULT larp_d3d12ma_create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, BOOL pack,
                                       UINT32 rt_priority, UINT32 uav_priority, Heaps** heaps) {
    *heaps = nullptr;
    D3D12MA::ALLOCATOR_DESC desc = {};
    desc.pDevice = device;
    desc.pAdapter = adapter;
    // A heap is not zeroed at its making: a piece holds what the texture before it held anyway.
    desc.Flags = D3D12MA::ALLOCATOR_FLAG_DEFAULT_POOLS_NOT_ZEROED;
    Heaps* made = new (std::nothrow) Heaps{};
    if (!made) return E_OUTOFMEMORY;
    made->used_by_heap.init();
    InitializeSRWLock(&made->info_lock);
    made->block = block;
    made->pack = pack != FALSE;
    made->rt_priority = rt_priority;
    made->uav_priority = uav_priority;
    made->pool_count = made->pack ? 5 : 3;
    const UINT64 tiny_block = block >= (16ULL << 20) ? (block / 4) : block;
    const UINT64 med_block  = block >= (16ULL << 20) ? (block / 2) : block;
    const UINT64 pack_sizes[5] = { med_block, block, tiny_block, med_block, block };
    HRESULT hr = D3D12MA::CreateAllocator(&desc, &made->allocator);
    for (int i = 0; SUCCEEDED(hr) && i < made->pool_count; ++i) {
        D3D12MA::POOL_DESC pool = {};
        if (made->pack) {
            pool.Flags = D3D12MA_RECOMMENDED_POOL_FLAGS;
        }
        pool.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
        pool.HeapFlags = holds(i == 1) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
        pool.BlockSize = made->pack ? pack_sizes[i] : block;
        pool.MinBlockCount = 0;
        pool.MaxBlockCount = 0;
        // Protect RT/DS pool [1] with HIGH/Critical residency priority while
        // leaving streamed non-RT texture pools at WDDM default NORMAL.
        if (i == 1 && rt_priority != 0) {
            pool.ResidencyPriority = static_cast<D3D12_RESIDENCY_PRIORITY>(rt_priority);
        }
        hr = made->allocator->CreatePool(&pool, &made->pools[i]);
    }
    if (FAILED(hr)) {
        for (int i = 0; i < made->pool_count; ++i)
            if (made->pools[i]) made->pools[i]->Release();
        if (made->allocator) made->allocator->Release();
        made->used_by_heap.destroy();
        delete made;
        return hr;
    }
    *heaps = made;
    return S_OK;
}

// The most a texture takes at the default alignment for the small alignment to be asked for it.
// The host allows 4 KiB for a texture whose most detailed level is 64 KiB at most, and such a
// texture with all its levels takes under 128 KiB; the device says whether one asked is allowed.
static const UINT64 SMALL_MOST = 128 << 10;

// DirectX-Headers exposes the COM return buffer explicitly on Windows GNU.
static D3D12_RESOURCE_ALLOCATION_INFO ask_device(ID3D12Device* device, const D3D12_RESOURCE_DESC* desc) {
#if defined(_MSC_VER) || !defined(_WIN32)
    return device->GetResourceAllocationInfo(0, 1, desc);
#else
    D3D12_RESOURCE_ALLOCATION_INFO info = {};
    device->GetResourceAllocationInfo(&info, 0, 1, desc);
    return info;
#endif
}

// What `desc` takes, as the device answers (the same for the same description on one device), kept
// in `heaps`' 4096-slot shared table across threads. An answer the device refused is not kept.
static D3D12_RESOURCE_ALLOCATION_INFO allocation_info(Heaps* heaps, ID3D12Device* device,
                                                      const D3D12_RESOURCE_DESC* desc) {
    const InfoKey key = key_of(desc);
    InfoSlot& slot = heaps->infos[hash_of(key) & (INFO_SLOTS - 1)];
    AcquireSRWLockShared(&heaps->info_lock);
    if (slot.kept && slot.key == key) {
        const D3D12_RESOURCE_ALLOCATION_INFO hit = slot.info;
        ReleaseSRWLockShared(&heaps->info_lock);
        return hit;
    }
    ReleaseSRWLockShared(&heaps->info_lock);

    const D3D12_RESOURCE_ALLOCATION_INFO info = ask_device(device, desc);
    if (info.SizeInBytes == UINT64_MAX || info.SizeInBytes == 0 || info.Alignment == 0) return info;
    AcquireSRWLockExclusive(&heaps->info_lock);
    slot.key = key;
    slot.info = info;
    slot.kept = true;
    ReleaseSRWLockExclusive(&heaps->info_lock);
    return info;
}

// Whether two descriptions are one key of `allocation_info`'s: for the layer's tests.
extern "C" int larp_d3d12ma_info_key_equal(const D3D12_RESOURCE_DESC* a, const D3D12_RESOURCE_DESC* b) {
    return key_of(a) == key_of(b) ? 1 : 0;
}

// What `desc` takes placed on 4 KiB, where that is allowed and is less than `whole` (what it takes
// at the default alignment): `desc` then names that alignment, as the placed texture's description
// must. Not for a target (the host allows those only the default) nor a texture of several samples.
// A host that cannot place on 4 KiB answers with the default alignment, with a size made larger so
// that it can align the texture itself (vkd3d-proton, where the driver wants more), or with no
// size: each leaves `desc` as it was.
static bool on_4k(Heaps* heaps, ID3D12Device* device, D3D12_RESOURCE_DESC* desc,
                  D3D12_RESOURCE_ALLOCATION_INFO* whole, bool use_cache) {
    if (whole->SizeInBytes > SMALL_MOST || desc->Alignment != 0 || desc->SampleDesc.Count != 1 ||
        desc->Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN || desc->Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
        (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)))
        return false;
    desc->Alignment = D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT;
    const D3D12_RESOURCE_ALLOCATION_INFO on = use_cache ? allocation_info(heaps, device, desc) : ask_device(device, desc);
    if (on.SizeInBytes != UINT64_MAX && on.SizeInBytes > 0 &&
        on.Alignment == D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT &&
        on.SizeInBytes < whole->SizeInBytes) {
        *whole = on;
        return true;
    }
    desc->Alignment = 0;
    return false;
}

// Per-thread L1 cache of `GetResourceAllocationInfo` (both default and 4 KiB alignments),
// keyed by `ID3D12Device*`, `Heaps*`, and all 11 fields of `D3D12_RESOURCE_DESC`, backed
// by `Heaps::infos[4096]` shared across threads on L1 miss.
// Only positive valid `(SizeInBytes > 0 && Alignment > 0)` entries are cached.
struct TextureRequirements {
    const ID3D12Device* device;
    const Heaps* heaps;
    D3D12_RESOURCE_DESC desc;
    D3D12_RESOURCE_ALLOCATION_INFO whole;
    D3D12_RESOURCE_ALLOCATION_INFO small_info;
    bool has_small;
};

static constexpr UINT32 REQUIREMENT_SLOTS = 256;
static thread_local TextureRequirements g_requirements[REQUIREMENT_SLOTS] = {};

static bool same_description(const D3D12_RESOURCE_DESC& a, const D3D12_RESOURCE_DESC& b) {
    return a.Dimension == b.Dimension && a.Alignment == b.Alignment && a.Width == b.Width &&
           a.Height == b.Height && a.DepthOrArraySize == b.DepthOrArraySize && a.MipLevels == b.MipLevels &&
           a.Format == b.Format && a.SampleDesc.Count == b.SampleDesc.Count &&
           a.SampleDesc.Quality == b.SampleDesc.Quality && a.Layout == b.Layout && a.Flags == b.Flags;
}

static TextureRequirements texture_requirements(Heaps* heaps, ID3D12Device* device,
                                                const D3D12_RESOURCE_DESC& desc) {
    if (!texheap_fast()) {
        TextureRequirements next = {};
        next.whole = ask_device(device, &desc);
        if (next.whole.SizeInBytes != UINT64_MAX) {
            D3D12_RESOURCE_DESC small_desc = desc;
            next.small_info = next.whole;
            next.has_small = on_4k(heaps, device, &small_desc, &next.small_info, false);
        }
        return next;
    }

    const UINT64 fields[] = {
        reinterpret_cast<UINT64>(device),
        static_cast<UINT64>(desc.Dimension),
        desc.Alignment,
        desc.Width,
        desc.Height,
        desc.DepthOrArraySize,
        desc.MipLevels,
        static_cast<UINT64>(desc.Format),
        desc.SampleDesc.Count,
        desc.SampleDesc.Quality,
        static_cast<UINT64>(desc.Layout),
        static_cast<UINT64>(desc.Flags),
    };
    UINT64 hash = 14695981039346656037ull;
    for (UINT64 value : fields) hash = (hash ^ value) * 1099511628211ull;
    TextureRequirements& entry = g_requirements[(hash ^ (hash >> 32)) & (REQUIREMENT_SLOTS - 1)];
    if (entry.device == device && entry.heaps == heaps && same_description(entry.desc, desc)) {
        return entry;
    }

    TextureRequirements next = {};
    next.device = device;
    next.heaps = heaps;
    next.desc = desc;
    next.whole = allocation_info(heaps, device, &desc);
    if (next.whole.SizeInBytes != UINT64_MAX) {
        D3D12_RESOURCE_DESC small_desc = desc;
        next.small_info = next.whole;
        next.has_small = on_4k(heaps, device, &small_desc, &next.small_info, true);
        if (next.whole.SizeInBytes > 0 && next.whole.Alignment > 0 &&
            (!next.has_small || (next.small_info.SizeInBytes > 0 && next.small_info.Alignment > 0))) {
            entry = next;
        }
    }
    return next;
}

// A texture of `desc` in `state`, placed in a piece of `info`'s size and alignment (what the device
// answered for `desc`) of a heap, of the pool of the textures on 4 KiB with `on_small`; `how` as
// `larp_d3d12ma_texture`'s, without the 4.
static HRESULT place(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                     const D3D12_RESOURCE_ALLOCATION_INFO* info, bool on_small, D3D12_RESOURCE_STATES state, BOOL grow,
                     ID3D12Resource** texture, UINT32* how) {
    *texture = nullptr;
    *how = 0;
    const int target = (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)) != 0;
    D3D12MA::Allocation* piece = nullptr;
    HRESULT hr;
    const UINT64 compact_block = 32ULL << 20;
    // Pack 21A #2: route >=12 MiB RT/DS textures directly to dedicated committed
    // heaps so a single large 1440p render target never wastes 16-20 MiB of slack
    // inside a 32 MiB RT/DS pool block (preserves rt_priority & used_by_heap below).
    const UINT64 rt_dedicated_min = 12ULL << 20;
    const bool dedicated = heaps->pack
        ? ((target && info->SizeInBytes >= rt_dedicated_min) ||
           info->SizeInBytes > (target || heaps->block <= compact_block ? heaps->block : XLARGE_MOST) ||
           desc->SampleDesc.Count > 1)
        : (info->SizeInBytes > heaps->block);
    if (dedicated) {
        D3D12MA::ALLOCATION_DESC own = {};
        own.HeapType = D3D12_HEAP_TYPE_DEFAULT;
        own.ExtraHeapFlags = holds(target);
        own.Flags = D3D12MA::ALLOCATION_FLAG_COMMITTED;
        hr = heaps->allocator->AllocateMemory(&own, info, &piece);
        *how = 2;
    } else {
        int pool_idx;
        if (!heaps->pack) {
            pool_idx = on_small ? 2 : target;
        } else if (target) {
            pool_idx = 1;
        } else if (on_small) {
            pool_idx = 2;
        } else if (info->SizeInBytes <= MEDIUM_MOST) {
            pool_idx = 0;
        } else if (info->SizeInBytes <= LARGE_MOST) {
            pool_idx = 3;
        } else {
            pool_idx = 4;
        }
        const D3D12MA::ALLOCATION_FLAGS strategy = heaps->pack
            ? D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY
            : D3D12MA::ALLOCATION_FLAG_NONE;
        D3D12MA::ALLOCATION_DESC in = {};
        in.CustomPool = heaps->pools[pool_idx];
        in.Flags = strategy | (grow ? D3D12MA::ALLOCATION_FLAG_NONE : D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE);
        hr = heaps->allocator->AllocateMemory(&in, info, &piece);
        if (FAILED(hr) && !grow) {
            // Pack 21A #3: before growing a brand-new heap past target, try existing
            // free space in compatible non-RT 64 KiB-aligned texture pools ([0], [3], [4];
            // never [1] RT/DS or [2] 4 KiB tiny pool) without allocating a new heap.
            if (heaps->pack && !target && !on_small) {
                static const int alt_pools[3] = { 0, 3, 4 };
                for (int alt : alt_pools) {
                    if (alt == pool_idx) continue;
                    D3D12MA::ALLOCATION_DESC cross = {};
                    cross.CustomPool = heaps->pools[alt];
                    cross.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY
                        | D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE;
                    hr = heaps->allocator->AllocateMemory(&cross, info, &piece);
                    if (SUCCEEDED(hr)) break;
                }
            }
            if (FAILED(hr)) {
                in.Flags = strategy;
                hr = heaps->allocator->AllocateMemory(&in, info, &piece);
                *how = 1;
            }
        }
    }
    if (FAILED(hr)) return hr;
    ID3D12Heap* heap = piece->GetHeap();
    if (dedicated && heap != nullptr) {
        const UINT32 prio = target
            ? heaps->rt_priority
            : ((desc->Flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) ? heaps->uav_priority : 0);
        if (prio != 0) {
            set_heap_priority(device, heap, prio);
        }
    }
    const UINT64 heap_id = reinterpret_cast<UINT64>(heap);
    const UINT64 piece_bytes = piece->GetSize();
    hr = device->CreatePlacedResource(heap, piece->GetOffset(), desc, state, nullptr, IID_PPV_ARGS(texture));
    if (FAILED(hr)) {
        piece->Release();
        return hr;
    }
    HeapCounter* counter = heaps->used_by_heap.acquire(heap, heap_id, piece_bytes, target != 0);
    Piece* wrapped = new Piece(heaps, piece, counter, heap_id, piece_bytes);
    hr = (*texture)->SetPrivateDataInterface(PIECE, wrapped);
    // The texture holds `wrapped` (and through it `piece`) now; where it does not,
    // this drops the refcount to 0, rolling back `used_by_heap` and releasing `piece`.
    wrapped->Release();
    if (FAILED(hr) && *texture) {
        (*texture)->Release();
        *texture = nullptr;
    }
    return hr;
}

// A texture of `asked` in `state`, placed in a piece of a heap; `bytes` is the piece's size. With
// `grow` its pool may make a heap for it; without, it is placed in the heaps there are, and only
// where none has room is a heap made all the same (`how` 1: the texture is needed). A texture
// larger than a heap gets a heap of its own (`how` 2). `how` has 4 added for a texture placed on
// 4 KiB, and `saved` is what that took less than the default alignment would have. A texture the
// device said it places on 4 KiB and then does not is placed at the default alignment.
extern "C" HRESULT larp_d3d12ma_texture(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                                           D3D12_RESOURCE_STATES state, BOOL grow, ID3D12Resource** texture,
                                           UINT64* bytes, UINT32* how, UINT64* saved) {
    *texture = nullptr;
    *how = 0;
    *saved = 0;
    D3D12_RESOURCE_DESC desc = *asked;
    const TextureRequirements req = texture_requirements(heaps, device, desc);
    if (req.whole.SizeInBytes == UINT64_MAX) return E_INVALIDARG;
    if (req.has_small) {
        desc.Alignment = D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT;
        *bytes = req.small_info.SizeInBytes;
        if (SUCCEEDED(place(heaps, device, &desc, &req.small_info, true, state, grow, texture, how))) {
            *how += 4;
            *saved = req.whole.SizeInBytes - req.small_info.SizeInBytes;
            return S_OK;
        }
        desc.Alignment = asked->Alignment;
    }
    *bytes = req.whole.SizeInBytes;
    return place(heaps, device, &desc, &req.whole, false, state, grow, texture, how);
}

// The bytes of the allocator's heaps of the card's own memory, and those of them in pieces taken (the
// allocator's own counts; no pass over its heaps).
extern "C" void larp_d3d12ma_bytes(Heaps* heaps, UINT64* all, UINT64* taken) {
    D3D12MA::Budget own = {};
    heaps->allocator->GetBudget(&own, nullptr);
    *all = own.Stats.BlockBytes;
    *taken = own.Stats.AllocationBytes;
}

// The pools' heaps: their count and bytes (a pass over them, for a line said now and then). What
// `larp_d3d12ma_bytes` counts beyond these bytes is in heaps of one texture.
extern "C" void larp_d3d12ma_blocks(Heaps* heaps, UINT64* count, UINT64* bytes) {
    *count = 0;
    *bytes = 0;
    for (int i = 0; i < heaps->pool_count; ++i) {
        D3D12MA::Statistics s = {};
        heaps->pools[i]->GetStatistics(&s);
        *count += s.BlockCount;
        *bytes += s.BlockBytes;
    }
}

// The ID3D12Heap* identifier (as a non-zero integer) of the heap `texture` was
// placed in, or 0 if `texture` was not placed through this allocator.
extern "C" UINT64 larp_d3d12ma_heap_of(ID3D12Resource* texture) {
    if (!texture) return 0;
    IUnknown* unk = nullptr;
    UINT sz = sizeof(unk);
    if (FAILED(texture->GetPrivateData(PIECE, &sz, &unk)) || !unk || sz != sizeof(unk)) {
        return 0;
    }
    const UINT64 heap_id = static_cast<Piece*>(unk)->heap_id();
    unk->Release();
    return heap_id;
}

// Total live allocation bytes currently placed in `heap`, or 0 if unknown/empty.
extern "C" UINT64 larp_d3d12ma_heap_used(Heaps* heaps, UINT64 heap) {
    if (!heaps || heap == 0) return 0;
    return heaps->used_by_heap.used(heap);
}

// Refreshes WDDM residency priority and synchronously repromotes all live RT/DS
// D3D12MA heaps back into local VRAM after a transient pressure event (`#4684`).
// Balances `MakeResident` with an immediate `Evict` on success (0 residency
// refcount leak) and releases all temporary `ID3D12Heap` COM refs.
extern "C" UINT32 larp_d3d12ma_repromote_rt_heaps(Heaps* heaps, ID3D12Device* device) {
    if (!heaps || !device || heaps->rt_priority == 0) return 0;
    std::vector<ID3D12Heap*> rt_heaps;
    heaps->used_by_heap.collect_rt_heaps(rt_heaps);
    if (rt_heaps.empty()) return 0;

    const UINT32 count = static_cast<UINT32>(rt_heaps.size());
    std::vector<ID3D12Pageable*> pageables;
    pageables.reserve(count);
    for (ID3D12Heap* h : rt_heaps) {
        pageables.push_back(h);
    }

    set_heaps_priority(device, pageables.data(), count, heaps->rt_priority);
    const HRESULT hr = device->MakeResident(count, pageables.data());
    if (SUCCEEDED(hr)) {
        // Balance the residency refcount (`2 -> 1`); heaps stay resident at creation refcount 1.
        (void)device->Evict(count, pageables.data());
    }

    for (ID3D12Heap* h : rt_heaps) {
        h->Release();
    }
    return SUCCEEDED(hr) ? count : 0;
}

// Unit-test hook for `HeapTable` (pure CPU, no D3D12 objects): returns 0 on
// success or a non-zero error code identifying any failed invariant.
extern "C" INT32 larp_d3d12ma_selftest_heap_table() {
    HeapTable table;
    table.init();

    // 1. Insert 200 heaps (> initial cap 64 to exercise growth/rehash),
    //    2 pieces each, and verify exact byte sums.
    std::vector<HeapCounter*> a_refs(200, nullptr);
    std::vector<HeapCounter*> b_refs(200, nullptr);
    for (UINT64 i = 0; i < 200; ++i) {
        const UINT64 id = (i + 1) * 0x1000ULL;
        const bool is_rt = (i % 5) == 0;
        a_refs[i] = table.acquire(nullptr, id, 4096, is_rt);
        b_refs[i] = table.acquire(nullptr, id, 8192, is_rt);
        if (!a_refs[i] || a_refs[i] != b_refs[i]) {
            table.destroy();
            return 1;
        }
        if (table.used(id) != 12288) {
            table.destroy();
            return 2;
        }
    }

    // 2. Release one piece from each heap (lock-free path: rem == 1 -> stays in table).
    for (UINT64 i = 0; i < 200; ++i) {
        const UINT64 id = (i + 1) * 0x1000ULL;
        table.release(a_refs[i], 4096);
        if (table.used(id) != 8192) {
            table.destroy();
            return 3;
        }
    }

    // 3. Release second piece on every odd heap (triggers backward-shift erase)
    //    and verify even heaps remain reachable with exact counts.
    for (UINT64 i = 1; i < 200; i += 2) {
        const UINT64 id = (i + 1) * 0x1000ULL;
        table.release(b_refs[i], 8192);
        b_refs[i] = nullptr;
        if (table.used(id) != 0) {
            table.destroy();
            return 4;
        }
    }
    for (UINT64 i = 0; i < 200; i += 2) {
        const UINT64 id = (i + 1) * 0x1000ULL;
        if (table.used(id) != 8192) {
            table.destroy();
            return 5;
        }
    }

    // 4. Re-insert a previously erased heap_id (ABA / recycled heap address)
    //    and release all remaining pieces cleanly.
    const UINT64 recycled = 2 * 0x1000ULL;
    HeapCounter* fresh = table.acquire(nullptr, recycled, 65536, true);
    if (!fresh || table.used(recycled) != 65536) {
        table.destroy();
        return 6;
    }
    table.release(fresh, 65536);
    if (table.used(recycled) != 0) {
        table.destroy();
        return 7;
    }

    for (UINT64 i = 0; i < 200; i += 2) {
        const UINT64 id = (i + 1) * 0x1000ULL;
        table.release(b_refs[i], 8192);
        if (table.used(id) != 0) {
            table.destroy();
            return 8;
        }
    }
    if (table.count != 0) {
        table.destroy();
        return 9;
    }

    table.destroy();
    return 0;
}
