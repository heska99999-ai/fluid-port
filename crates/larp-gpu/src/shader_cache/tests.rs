use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use super::*;

#[path = "../../../larp-shader/tests/page_boundaries/dispatch.rs"]
mod page_boundary;

#[allow(dead_code)]
#[path = "../../../larp-shader/tests/page_boundaries/page_boundary_input.rs"]
mod test_input;

/// Serializes tests that exercise `cached()` so assertions on the module's
/// `HITS` and `MISSES` counters (`counts()`) are deterministic across parallel
/// test threads.
static CACHED_COUNTS_LOCK: Mutex<()> = Mutex::new(());

fn lock_cached() -> MutexGuard<'static, ()> {
    CACHED_COUNTS_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

struct TempCacheDir(PathBuf);

impl TempCacheDir {
    fn new(tag: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "larp-shader-cache-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp shader cache dir");
        Self(path)
    }
}

impl Drop for TempCacheDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

static EMPTY_SWITCHES: BTreeMap<&str, Vec<u8>> = BTreeMap::new();

pub(crate) fn live_key() -> [u8; 32] {
    *build()
}

pub(crate) fn key_for_sources(sources: &[&str]) -> [u8; 32] {
    with_current_settings(|settings| {
        build_digest(&BuildKeyInputs {
            sources_digest: sources_digest_from(sources.iter().copied()),
            settings: *settings,
        })
    })
}

pub(crate) fn assert_key_reuse(initial: &[u8; 32], candidate: &[u8; 32], expected: bool) {
    let _guard = lock_cached();
    let dir = TempCacheDir::new("reuse");
    let cache = Cache::open(&dir.0).expect("open shader cache");
    let read = |key, dxil| {
        cached(&cache, "shader.dxil", key, false, false, &[0; 32], b"translation-key-matrix", |_| {
            let mut shader = minimal_shader();
            shader.dxil = vec![dxil];
            Ok(shader)
        })
        .expect("translate shader")
        .dxil
    };
    assert_eq!(read(initial, 1), [1]);
    assert_eq!(read(candidate, 2), [if expected { 1 } else { 2 }]);
}

fn base_settings() -> SettingsKeyInputs<'static> {
    SettingsKeyInputs {
        loop_limit: larp_shader::emit::DEFAULT_LOOP_LIMIT,
        view_heap_limit: 1_000_000,
        view_title_limit: 524_288,
        host_uses_wave32: true,
        host_nvidia: true,
        host_uses_native_f16: false,
        native_max_min: false,
        shader_opt: 0x7f,
        loop_report: false,
        mesh_edge_flags: false,
        extra_switches: &EMPTY_SWITCHES,
    }
}

fn base_inputs() -> BuildKeyInputs<'static> {
    BuildKeyInputs {
        sources_digest: [0x42; 32],
        settings: base_settings(),
    }
}

fn minimal_shader() -> HostShader {
    HostShader {
        stage: HwStage::Cs,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0, 0],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
    }
}

fn empty_meta() -> NativeMeta {
    NativeMeta {
        used: Vec::new(),
        stores: false,
        stores_by_address: false,
        stores_images: false,
        threads: None,
        depth_first: false,
        diag: None,
    }
}

fn corrupt_xbch_container(unpacked: u64) -> Vec<u8> {
    let write_u32 = |buf: &mut [u8], at: usize, v: u32| {
        buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    };
    const DXIL_PART: usize = 36;
    const PART_DATA: usize = DXIL_PART + 8;
    const XDAT: usize = PART_DATA + 24;
    const NATIVE_BLOB: usize = XDAT + 24;
    let junk_zlib = [0xFFu8; 16];
    let mut c = vec![0u8; NATIVE_BLOB];
    c[..4].copy_from_slice(b"DXBC");
    write_u32(&mut c, 20, 1);
    write_u32(&mut c, 28, 1);
    write_u32(&mut c, 32, DXIL_PART as u32);
    c[DXIL_PART..DXIL_PART + 4].copy_from_slice(b"DXIL");
    write_u32(&mut c, PART_DATA, 0x50066);
    c[PART_DATA + 8..PART_DATA + 12].copy_from_slice(b"DXIL");
    write_u32(&mut c, PART_DATA + 12, 0x106);
    c[XDAT..XDAT + 4].copy_from_slice(b"XDAT");
    write_u32(&mut c, XDAT + 4, 1);
    write_u32(&mut c, XDAT + 8, 0x24);
    write_u32(&mut c, XDAT + 12, 0x0d);
    write_u32(&mut c, XDAT + 16, (NATIVE_BLOB - PART_DATA) as u32);
    write_u32(&mut c, XDAT + 20, (24 + junk_zlib.len()) as u32);
    c.extend(b"XBCH");
    c.extend(3_u32.to_le_bytes());
    c.extend((junk_zlib.len() as u64).to_le_bytes());
    c.extend(unpacked.to_le_bytes());
    c.extend_from_slice(&junk_zlib);
    let size = c.len().next_multiple_of(4);
    c.resize(size, 0);
    write_u32(&mut c, 24, size as u32);
    write_u32(&mut c, DXIL_PART + 4, (size - PART_DATA) as u32);
    write_u32(&mut c, PART_DATA + 4, ((size - PART_DATA) / 4) as u32);
    c
}

fn sample_shader_and_meta() -> (HostShader, NativeMeta) {
    let shader = HostShader {
        stage: HwStage::Ps,
        dxil: vec![1, 2, 3, 4, 5],
        user_data: vec![
            UserData { index: 0, slot: 1, root: RootType::Constants, dword: 2 },
            UserData { index: 3, slot: 2, root: RootType::Other(7), dword: 0 },
        ],
        samplers: vec![[1, 2, 3, 4]],
        static_samplers: vec![StaticSampler::from_words([0x1122_3344, 0x5566_7788, 0, 0])],
        root_cbvs: vec![0, 2],
        root_srvs: vec![1],
        root_uavs: vec![3],
        root_indexed_views: vec![RootIndexedView {
            table_slot: 1,
            constant_slot: 0,
            constant_dword: 4,
            byte_offset: 32,
            shift: 5,
        }],
        half_views: vec![(2, 8)],
        half_accesses: 3,
        lds_meetings: [4, 2],
        constant_reads: vec![(0, 1, 64, 1)],
        slot_views: vec![(1, 0), (2, u32::MAX)],
    };
    let meta = NativeMeta {
        used: vec![
            UsedResource {
                kind: ResourceType::Srv,
                root: RootType::Table,
                table_offset_dwords: 4,
                lower_bound: 0,
                stride: 16,
                dwords: 8,
                user_data: 2,
                slot: 1,
            },
            UsedResource {
                kind: ResourceType::Other(9),
                root: RootType::ResourceHeap,
                table_offset_dwords: 0,
                lower_bound: 3,
                stride: 0,
                dwords: 4,
                user_data: 0,
                slot: 5,
            },
        ],
        stores: true,
        stores_by_address: false,
        stores_images: true,
        threads: Some([8, 8, 1]),
        depth_first: true,
        diag: Some((7, [1, 2, 3])),
    };
    (shader, meta)
}

#[allow(clippy::too_many_arguments)]
fn cached(
    cache: &Cache,
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
    translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
) -> Result<HostShader, String> {
    let mut translated = false;
    let result = cached_entry(
        cache,
        id,
        build,
        wave32,
        diagnostics,
        rules,
        container,
        |_| *rules,
        || {
            let shader = translate(container)?;
            translated = true;
            Ok((shader, empty_meta(), None, emit::ProgramFacts::from_bits(0).unwrap(), *rules))
        },
    );
    if translated {
        cache.wait_for_writes_for_test();
    }
    result.map(|(shader, _)| shader)
}

#[test]
fn every_typed_setting_changes_both_settings_and_build_digests() {
    type Flip = fn(&mut SettingsKeyInputs<'_>);
    let flips: [(&str, Flip); 10] = [
        ("loop_limit", |s| s.loop_limit ^= 1),
        ("view_heap_limit", |s| s.view_heap_limit ^= 1),
        ("view_title_limit", |s| s.view_title_limit ^= 1),
        ("host_uses_wave32", |s| s.host_uses_wave32 = !s.host_uses_wave32),
        ("host_nvidia", |s| s.host_nvidia = !s.host_nvidia),
        ("host_uses_native_f16", |s| s.host_uses_native_f16 = !s.host_uses_native_f16),
        ("native_max_min", |s| s.native_max_min = !s.native_max_min),
        ("shader_opt", |s| s.shader_opt ^= 1),
        ("loop_report", |s| s.loop_report = !s.loop_report),
        ("mesh_edge_flags", |s| s.mesh_edge_flags = !s.mesh_edge_flags),
    ];
    let base = base_inputs();
    let base_settings_digest = settings_digest_from(&base.settings);
    let base_build_digest = build_digest(&base);
    let mut seen_settings = std::collections::HashSet::from([base_settings_digest]);
    let mut seen_build = std::collections::HashSet::from([base_build_digest]);
    for (name, flip) in flips {
        let mut candidate = base;
        flip(&mut candidate.settings);
        assert!(seen_settings.insert(settings_digest_from(&candidate.settings)), "{name} collided in settings_digest");
        assert!(seen_build.insert(build_digest(&candidate)), "{name} collided in build_digest");
    }
}

#[test]
fn collect_extra_switches_canonicalizes_typed_and_unset_switches() {
    let env: HashMap<&str, &str> = HashMap::from([
        ("LARP_SHADER_LOOP_LIMIT", "128"),
        ("LARP_SHADER_OPT", "0"),
        ("LARP_LOOP_REPORT", "1"),
        ("LARP_MESH_EDGE_FLAGS", "1"),
        ("LARP_LDS_MEET_ALL", ""),
        ("LARP_LEGACY_FMA", "0"),
    ]);
    let extra = collect_extra_switches(larp_shader::SWITCHES, |name| {
        env.get(name).map(|v| OsString::from(v))
    });
    assert!(!extra.contains_key("LARP_SHADER_LOOP_LIMIT"));
    assert!(!extra.contains_key("LARP_SHADER_OPT"));
    assert!(!extra.contains_key("LARP_LOOP_REPORT"));
    assert!(!extra.contains_key("LARP_MESH_EDGE_FLAGS"));
    assert_eq!(extra.get("LARP_LDS_MEET_ALL").map(Vec::as_slice), Some(&b""[..]));
    assert_eq!(extra.get("LARP_LEGACY_FMA").map(Vec::as_slice), Some(&b"0"[..]));
    assert!(!extra.contains_key("LARP_F16_NATIVE"));

    // Unset extra switches do not perturb the digest, while present-empty does.
    let base = base_inputs();
    let mut with_empty = BTreeMap::new();
    with_empty.insert("LARP_LDS_MEET_ALL", Vec::new());
    let mut changed = base;
    changed.settings.extra_switches = &with_empty;
    assert_ne!(build_digest(&base), build_digest(&changed));
}

#[test]
fn vsh2_encode_decode_round_trips_all_fields() {
    let (shader, meta) = sample_shader_and_meta();
    let code_key = Some((704, 0x38bf_6bf8_a176_2414));
    let rules = [0x5Au8; 32];
    let facts = emit::ProgramFacts::from_bits(0b1_0101).expect("valid facts");
    let encoded = encode_entry(&shader, &meta, code_key, facts, &rules);
    assert_eq!(&encoded[..4], b"VSH2");

    let decoded = decode_entry(&encoded).expect("valid VSH2 must decode");
    assert_eq!(decoded.shader, shader);
    assert_eq!(decoded.meta, meta);
    assert_eq!(decoded.code_key, code_key);
    assert_eq!(decoded.facts, facts);
    assert_eq!(decoded.rules, rules);

    // Corruptions / older headers must be rejected cleanly.
    let mut bad_magic = encoded.clone();
    bad_magic[3] = b'1';
    assert!(decode_entry(&bad_magic).is_none());
    assert!(decode_entry(&encoded[..encoded.len() - 1]).is_none());
    let mut trailing = encoded.clone();
    trailing.push(0);
    assert!(decode_entry(&trailing).is_none());
}

#[test]
fn scoped_rules_invalidation_preserves_unaffected_cache_entries() {
    let _guard = lock_cached();
    let dir = TempCacheDir::new("scoped");
    let cache = Cache::open(&dir.0).expect("open scoped cache");

    let stub = |tag: u8| -> HostShader {
        let mut s = minimal_shader();
        s.dxil = vec![0x44, 0x58, 0x42, 0x43, tag];
        s
    };

    let build_digest = [0xAAu8; 32];
    let containers: [&[u8]; 4] = [
        b"bucket-rayquery",
        b"bucket-alike",
        b"bucket-own-bits",
        b"bucket-plain",
    ];
    let base_rules: [[u8; 32]; 4] = [[1u8; 32], [2u8; 32], [3u8; 32], [0u8; 32]];

    let run_pass = |rules: &[[u8; 32]; 4]| -> usize {
        let misses = AtomicUsize::new(0);
        for (i, &c) in containers.iter().enumerate() {
            let tag = i as u8;
            let got = cached(&cache, "shader.dxil", &build_digest, true, false, &rules[i], c, |_| {
                misses.fetch_add(1, Ordering::Relaxed);
                Ok(stub(tag))
            })
            .expect("cached lookup");
            assert_eq!(got.dxil, vec![0x44, 0x58, 0x42, 0x43, tag]);
        }
        misses.load(Ordering::Relaxed)
    };

    assert_eq!(run_pass(&base_rules), 4);
    assert_eq!(run_pass(&base_rules), 0);

    for bucket in 0..3 {
        let mut mutated = base_rules;
        mutated[bucket][0] ^= 0xFF;
        assert_eq!(run_pass(&mutated), 1, "bucket {bucket} flip must miss exactly 1 entry");
        assert_eq!(run_pass(&mutated), 0);
    }

    assert_eq!(run_pass(&base_rules), 0);
}

#[test]
fn vsh2_warm_hit_skips_decompression_and_isa_decode() {
    let _guard = lock_cached();
    let dir = TempCacheDir::new("warm-hit");
    let cache = Cache::open(&dir.0).unwrap();

    // 1) Real compute container with s_endpgm: cold miss -> flush -> warm hit without calling translate.
    let container = test_input::boundary_container(&[0xBF81_0000], 4, 0, [8, 8, 1]);
    let c = Container::parse(&container).unwrap();
    let h = emit::container_hash(&c);
    let b = [0x11u8; 32];

    let before = counts();
    let (shader1, meta1) = cached_with(
        &cache,
        "shader.dxil",
        &b,
        true,
        false,
        &c,
        h,
        &container,
        || translate_cold(&c, h, false, false, None),
    )
    .unwrap();
    assert_eq!(counts().1, before.1 + 1);
    assert_eq!(meta1.threads, Some([8, 8, 1]));
    assert!(!meta1.stores);

    cache.wait_for_writes_for_test();
    let reopened = Cache::open(&dir.0).unwrap();
    let (shader2, meta2) = cached_with(
        &reopened,
        "shader.dxil",
        &b,
        true,
        false,
        &c,
        h,
        &container,
        || panic!("warm hit must not invoke translate"),
    )
    .unwrap();
    assert_eq!(counts().0, before.0 + 1);
    assert_eq!(shader2, shader1);
    assert_eq!(meta2, meta1);

    // 2) Corrupt-XBCH container with unpacked = 16384 >= 704: any zlib_rs or gfx10::decode call would fail.
    let corrupt = corrupt_xbch_container(16384);
    let cc = Container::parse(&corrupt).unwrap();
    let ch = emit::container_hash(&cc);
    let ck = Some((2048u32, 0xCAFE_BABEu64));
    let facts = emit::ProgramFacts::from_bits(0).expect("no facts");
    let expected_rules = emit::rules_for_with_code(&cc, ch, ck, facts);
    let (sample_shader, sample_meta) = sample_shader_and_meta();
    let vsh2 = encode_entry(&sample_shader, &sample_meta, ck, facts, &expected_rules);

    let key = CacheKey::from_parts(
        &KeyConverter { id: "shader.dxil" },
        &[&b, &[1u8], &[0u8], &emit::static_rules_for(&cc, ch), &corrupt],
    );
    let path = reopened.path_for(&key);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &vsh2).unwrap();

    let (warm_shader, warm_meta) = cached_with(
        &reopened,
        "shader.dxil",
        &b,
        true,
        false,
        &cc,
        ch,
        &corrupt,
        || panic!("warm VSH2 hit touched XBCH or translate"),
    )
    .unwrap();
    assert_eq!(warm_shader, sample_shader);
    assert_eq!(warm_meta, sample_meta);

    // 3) Stale stored rules digest invalidates the entry even on warm path.
    let stale = encode_entry(&sample_shader, &sample_meta, ck, facts, &[0x99u8; 32]);
    std::fs::write(&path, &stale).unwrap();
    let translated = AtomicUsize::new(0);
    let (updated_shader, _) = cached_with(
        &reopened,
        "shader.dxil",
        &b,
        true,
        false,
        &cc,
        ch,
        &corrupt,
        || {
            translated.fetch_add(1, Ordering::Relaxed);
            Ok((sample_shader.clone(), sample_meta.clone(), ck, facts, expected_rules))
        },
    )
    .unwrap();
    assert_eq!(translated.load(Ordering::Relaxed), 1);
    assert_eq!(updated_shader, sample_shader);
    reopened.wait_for_writes_for_test();
}

#[test]
fn vsh2_cold_miss_returns_in_memory_and_persists_in_background() {
    let _guard = lock_cached();
    let dir = TempCacheDir::new("cold-async");
    let cache = Cache::open(&dir.0).unwrap();
    let container = test_input::boundary_container(&[0xBF81_0000], 2, 0, [4, 4, 1]);
    let c = Container::parse(&container).unwrap();
    let h = emit::container_hash(&c);
    let b = [0x22u8; 32];
    let static_rules = emit::static_rules_for(&c, h);
    let key = CacheKey::from_parts(
        &KeyConverter { id: "shader.dxil" },
        &[&b, &[1u8], &[0u8], &static_rules, &container],
    );
    let path = cache.path_for(&key);

    let (shader, meta) = cached_with(
        &cache,
        "shader.dxil",
        &b,
        true,
        false,
        &c,
        h,
        &container,
        || translate_cold(&c, h, false, false, None),
    )
    .unwrap();
    assert_eq!(meta.threads, Some([4, 4, 1]));

    // Second lookup immediately succeeds without re-translating (pending map or disk).
    let (shader2, meta2) = cached_with(
        &cache,
        "shader.dxil",
        &b,
        true,
        false,
        &c,
        h,
        &container,
        || panic!("must be served from pending memory or disk"),
    )
    .unwrap();
    assert_eq!(shader2, shader);
    assert_eq!(meta2, meta);

    cache.wait_for_writes_for_test();
    assert!(path.is_file(), "background writer must persist VSH2 file on flush");
    let disk_entry = decode_entry(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(disk_entry.shader, shader);
    assert_eq!(disk_entry.meta, meta);
}

#[test]
#[ignore = "requires D3D12 with shader model 6.6"]
fn page_boundary_shader_cache_replays_dispatch() {
    use larp_shader::emit::{self, host::Host};

    let _guard = lock_cached();
    let host = Host::new().expect("D3D12 host");
    let dir = TempCacheDir::new("boundary");
    let cache = Cache::open(&dir.0).expect("create empty shader cache");
    let lookup = |cache: &Cache, container: &[u8], translate_fn: fn(&[u8]) -> Result<HostShader, String>| {
        let build = build();
        let c = Container::parse(container).unwrap();
        let h = emit::container_hash(&c);
        cached_with(
            cache,
            "shader.dxil",
            build,
            emit::host_uses_wave32(),
            emit::differs_by_diagnostics_hash(h),
            &c,
            h,
            container,
            || {
                let shader = translate_fn(container)?;
                Ok((shader, empty_meta(), None, emit::ProgramFacts::from_bits(0).expect("no facts"), [0; 32]))
            },
        )
        .expect("load shader translation")
        .0
    };

    let before = counts();
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |bytes| emit::translate(bytes).map_err(|e| e.to_string()))
    });
    assert_eq!(counts(), (before.0, before.1 + 1), "cold dispatch must translate");

    cache.wait_for_writes_for_test();
    let cache = Cache::open(&dir.0).expect("reopen populated shader cache");
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |_| panic!("disk cache did not serve the translation"))
    });
    assert_eq!(counts(), (before.0 + 1, before.1 + 1), "warm dispatch must load from disk");
}
