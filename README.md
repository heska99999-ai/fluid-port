<h1 align="center">Fluid Port</h1>

<p align="center">
  Fork ottimizzato su base <strong>larp v1.2.5+</strong> per eseguire su Windows x64 una specifica build Xbox Series X|S, con patch originali e oltre 75 migliorie lossless a <strong>zero perdita di qualità grafica</strong>
</p>

<p align="center">
  <img alt="Licenza GPL-3.0" src="https://img.shields.io/badge/licenza-GPL--3.0-4e5084">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024%20edition-ef91ab?logo=rust&logoColor=white">
  <img alt="Windows" src="https://img.shields.io/badge/Windows-x64-5878a9?logo=windows&logoColor=white">
  <img alt="Direct3D 12" src="https://img.shields.io/badge/Graphics-D3D12-9988b5">
  <img alt="Base" src="https://img.shields.io/badge/base-larp%20v1.2.5%2B-3fb950">
  <img alt="Zero Binaries" src="https://img.shields.io/badge/policy-text--only%20(0%20eccezioni)-fca28d">
</p>

<p align="center">
  <a href="#panoramica">Panoramica</a> ·
  <a href="#cosa-ha-fluid-port-in-più-rispetto-agli-altri-progetti">Differenze e novità</a> ·
  <a href="#dettaglio-delle-ottimizzazioni">Dettaglio tecnico</a> ·
  <a href="#limiti-noti-e-stato-9-dicembre-2026">Limiti noti</a> ·
  <a href="#profilo-consigliato">Profilo PC</a> ·
  <a href="#compilazione-e-verifiche">Compilazione</a> ·
  <a href="#come-si-gioca">Come si gioca</a> ·
  <a href="#licenze-e-crediti">Licenze</a>
</p>

---

## Panoramica

Fluid Port esegue su Windows x64 una specifica build Xbox Series X|S di un titolo, di cui l'utente deve possedere una copia ottenuta legittimamente. Carica il codice x86-64 nel processo Windows, implementa i servizi della console, traduce D3D12X in D3D12 e gli shader della console in DXIL. Non è un emulatore della console né un prodotto ufficiale.

Il branch **`main`** è allineato a **[`larpcity/larp`](https://github.com/larpcity/larp)** (`v1.2.5+`), fork GPL-3.0 di [VIctory](https://github.com/Marvisak/VIctory). I nomi interni restano quelli di `larp` (`larp.exe`, crate `larp-*`, variabili `LARP_*`) per mantenere compatibilità diretta con profili, launcher e aggiornamenti upstream.

> [!IMPORTANT]
> Fluid Port non è affiliato, approvato o supportato dall'editore del titolo, da Microsoft/Xbox, da NVIDIA o da AMD. Il repository è **100% solo testo** e non distribuisce il gioco né parti di esso, né eseguibili, né SDK proprietari, né shader, né `bcpack-tables.bin`: `cargo xtask policy` verifica automaticamente ogni commit con **0 eccezioni binarie**.

---

## Cosa ha Fluid Port in più rispetto agli altri progetti

**Regola guida:** massime prestazioni, fluidità e stabilità con **zero perdita di qualità grafica** (nessun effetto visivo spento o abbassato) e **zero patch non verificate su Windows**.

### 1. Modifiche originali ed esclusive di Fluid Port
- **Sharding custom di `subrender.rs` (64 bucket cache-line-aligned):** `TRACK` e `SHADOW_VIEWS` sono divisi in 64 shard allineati a cache line (`#[repr(align(64))]`) per azzerare la contesa sui lock globali tra gli 8 thread di recording CPU. *Non presente in `larp` ufficiale né negli altri fork.*
- **Profiler di fase zero-overhead (`LARP_STAGE_PROFILE`):** misura in autonomia il breakdown per fase del thread di recording/submit senza impattare le run normali quando spento.
- **Caricamento esterno di `bcpack-tables.bin` a runtime:** il decoder BCPack AVX2 non incorpora tabelle proprietarie nel sorgente; le carica a runtime da percorso fornito dall'utente (`LARP_BCPACK_TABLES` o accanto a `larp.exe`) con hashing blake3 integrato nella cache DirectStorage.
- **Integrazione sinergica e adattamento dei sottosistemi critici:**
  - **Pack 7B+ (9 dicembre 2026):** consolidamento di ottimizzazioni shader/GPU/CPU (`#3656` SM 6.2 FP16 nativo, Darner `#878` Blackwell trims, `#2586` tiled shadows, `#3043` ExecuteIndirect, `#3635` detile parallelo, `#4434` deduplica compilazioni, `#4418`/`#4420` fix DLSS-FG/Streamline, audio AVX2 XMA/DSP, k-way `heapfeed` merge).
  - `SpaYco/OceanDrive` (`direct_table` persistente con invalidazione per pagina, `State::bind` reuse, `dirty_roots`, `TableCtx`, fix sRGB su placed textures) integrato senza conflitti con il fix NVIDIA `#2811`, `LARP_DESCRIPTOR_STRIPES` e la cache TLS a 16 slot di `shadow`.
  - Interfaccia italiana completa (`locales/it.json`, `#2224`) estesa e allineata a tutte le chiavi VRAM del pannello `F9` (`#2220`, 492/492 chiavi).
- **Profilo calibrato su hardware reale + gate di qualità rigoroso:** calibrato su **RTX 5070 12 GB (Blackwell) + Ryzen 7 5700X (8c/16t) + 32 GB DDR4**, con ogni integrazione validata su Windows da **`cargo xtask policy`** (0 eccezioni) e dalla suite completa di test automatici.

### 2. Confronto diretto: Fluid Port vs `larp` ufficiale vs altri fork

| Area / Miglioria | `larp` ufficiale (`main`) | Altri fork (`OceanDrive`, `Darner`, `Gimzzy`, `Bad3r`) | **Fluid Port (`main`)** |
| --- | :---: | :---: | :---: |
| **Sharding 64-bucket `subrender.rs`** *(originale)* + **`LARP_STAGE_PROFILE`** | ❌ | ❌ | ✅ |
| **Repo pubblico 100% solo testo** (`bcpack-tables.bin` esterno a runtime, 0 eccezioni) | ❌ | ❌ | ✅ |
| **Fix definitivo NVIDIA oggetti/facce neri** (`#2811` `USER_ZERO`, stop `#433` senza `SETTLE_AT_PRESENT`) | ❌ *(PR aperta)* | ❌ | ✅ |
| **Fix SSR & Wave32/RT completi:** `#3251` SSR 4×4, `#4059` SSR WaveWide, `#3832`/`#3586`, `#432`+`ffc5094a` tiled shadows, `#2206` anti-stale `DXCache`, `#1691` | Parziale | Parziale | ✅ |
| **Shader bit-exact & SM 6.2 FP16:** `#3656` native FP16, `LARP_F16_NATIVE`, `v_interp_p2_f16`, `LARP_MESH_DYNAMIC_COUNTS`, `#3883`/`#3887`/`#3505`/`#3908`, Darner `#878` | ❌ | Parziale | ✅ |
| **Recording & descriptor fast-path:** `direct_table` per-page invalidation, 16-slot shadow TLS, `dirty_roots`, `TableCtx`, lock-free `buffer_slot_freed`, Darner `#793`, `#4136`/`#2839`/`#3072`/`#2950`, `#4434` compile dedup | ❌ | Parziale | ✅ |
| **CPU & audio sblocco GPU:** `#3201` swapchain/pacer, `#3858` audio off-thread + **AVX2 XMA & AVX2/FMA DSP**, MiniXS `#482` MMCSS/spin, k-way `heapfeed` merge, dirty-span `bufobj`, `#3740` cap 2 worker | ❌ *(PR aperte)* | Parziale | ✅ |
| **Streaming & DLSS-FG:** BCPack **AVX2** + cache `zlib` (`#3629`) + detile parallelo (`#3635`/`#1716`) + `#3951` dstorage + `#4418`/`#4420` Streamline/bumper flicker | ❌ | Parziale | ✅ |
| **Fix meteo dinamico** (`LARP_WEATHER_FIX=1`) + **protezione culling** (`LARP_CULL_FIRST`) + **UI italiana completa** (`#2224`/`#2220`) | ❌ | Parziale | ✅ |
| **Regola zero perdita grafica + test verdi su Windows** | ✅ | ⚠️ Spesso downgrade grafici o non testati su Win | ✅ |

---

## Dettaglio delle ottimizzazioni

Hardware di riferimento: **NVIDIA GeForce RTX 5070 12 GB (Blackwell)**, **AMD Ryzen 7 5700X (8c/16t, singolo CCD)**, **32 GB DDR4**, Resizable BAR (`GPU_UPLOAD`), monitor **2560×1440 164 Hz VRR**.

### 1. NVIDIA Blackwell (RTX 5070 12 GB), Shader & Fix visivi
- **Fix definitivo oggetti/facce neri e sfarfallanti su NVIDIA (`#2811`):** aggira alla radice il bug driver NVIDIA sulle letture `cbufferLoadLegacy` a riga costante nei pixel shader delle mesh-shader pipeline aggiungendo il dword host `USER_ZERO` (`#433`/`#1938`/`#1340`). Elimina la necessità del workaround `LARP_SETTLE_AT_PRESENT`, restituendo pieno pipelining GPU.
- **Fix riflessi SSR, ombre Wave32 e RT:**
  - `#3251` (arrotondamento esatto di `v_rcp_f32` nei siti letti da `ceil`/`floor`/`trunc`/cast per eliminare i blocchi 4×4 su acqua, barche e vetri) + `#4059` (SSR WaveWide pre-passes).
  - `#432` + `ffc5094a` (wave32 tiled shadow parked-pair webs), `#2586` (tiled shadows), `#3832`/`#3586` (fix wave32/RT), `#4293` (rifiuto codici scalari VALU ≥ 128), Darner `#849`.
  - 25 static sampler deterministici + sentinel root signature (`#1858` + `#2206`, bypass automatico `DXCache` NVIDIA) + fix wave32 acqua/probe/ombre (`#1691`).
- **Ottimizzazioni shader bit-exact & SM 6.2 FP16 (zero perdita grafica):**
  - **SM 6.2 native FP16 (`#3656`)** e **Darner `#878` exact Blackwell trims**.
  - **`LARP_F16_NATIVE`** (attivo di default, `=0` per disattivare): sostituisce le 43 istruzioni software di narrowing `f32 → f16` con una sequenza compatta **bit-for-bit identica** su ogni input, affiancata dal fix `v_interp_p2_f16` (high half, clamp, output modifier).
  - **`LARP_MESH_DYNAMIC_COUNTS`** (attivo di default, `=0` per disattivare): emette i conteggi reali `(v_out, p_out)` via `setMeshOutputCounts` con broadcast LDS sicuro e pre-culling delle primitive non scritte.
  - **Pack 7B+ shader opts (`#3883`, `#3887`, `#3505`, `#3908`):** split eager di `wave_base` e ordinamento phi `take_entry`, più igiene delle chiavi di cache scoped (`#3099`, `#3683`, `#3875`, `#3755`).
- **Colori sRGB, culling stabile, meteo & anti-TDR:**
  - Fix formati sRGB su placed textures (`srgb_typeless` + fallback `title_format()` da `OceanDrive`), protezione catena di culling (`cullfirst.rs`, `LARP_CULL_FIRST`), fix meteo dinamico (`weather.rs`, `LARP_WEATHER_FIX=1`).
  - Anti-freeze / TDR NVIDIA (`#2404`, `#2410`, `#553`, `#4179` controllo `D3D12_FORMAT_SUPPORT1_BUFFER` + typed UAV, guard rebuild table-list `fe21e45c`, `u64 vertices_fit` in rettangoli `fab4a9d7`).
- **DLSS 4 + Frame Generation & VRAM 12 GB:** DLSS Preset K, **DLSS Frame Generation 2x–6x** (HUDless), fix `#4418` (rinuncia pulita su NGX `FeatureNotSupported`/`FeatureNotFound`), fix `#4420` (trasformazioni camera Streamline per `#3838` bumper flicker + `#4191` avviso runtime mancante), priorità WDDM (`#1450`), prestito `stream_budget` (`#2203`), overflow guard del pager (`#2434`), piccole copie in shared heap (`#1717`), target VRAM residuo in `F9` (`#2220`).

### 2. CPU (Ryzen 7 5700X 8c/16t), GPU Submit, Audio & Streaming
- **Recording & descriptor hot-path:**
  - Persistent **`direct_table`** (`LARP_DIRECT_TABLES`) con **invalidazione per pagina**, **cache TLS a 16 slot su `shadow`**, **`State::bind` reuse**, partial **`dirty_roots`**, hoisting di `TableCtx`, dual-layout `SlotTable::alt`, `LATE_MOST=512`.
  - **Lock-free `buffer_slot_freed`** + fix `sampler fill_null`, **upload dei soli dirty span su `bufobj`** e diff diretto, **clipped copy waves**, **k-way `heapfeed` merge** su 8 shard (`#3859` + `#3753` pad/gap fill) con coalescing cross-shard order-preserving.
  - **Pack 7B+ CPU/GPU (`#4136`, `#2839`, `#3072`, `#2950`, `#4434` compile dedup in `Queue::pop`)**, **Darner `#793`** (recording/descriptor/subrender), **`#3043` ExecuteIndirect**, **`#3945` batching sicuro**, **MiniXS `#482`** (MMCSS/spin pacing), **`LARP_STAGE_PROFILE`** profiler di fase zero-overhead.
  - **Sharding custom 64-bucket di `subrender.rs`**, cache thread-local `SHADOWS_GEN` su `pieces::answer`, hashed descriptor lock striping 1.024 lock (`#1064`), zero cast COM `QueryInterface` per-draw (`#2416`), `finals.rs` (`#1025`), `Picks::by_watch` (`#2252`), copy-queue uploads ahead (`#2253`), `BufferIndex` segment tree $O(\log n)$ (`#2009`), lock-free fence Acquire (`#1969`).
- **Audio & swapchain:**
  - **Audio off-thread (`#3858`) + AVX2 XMA window/PCM + silent-block & AVX2/FMA DSP convolution**, decodifica XMA parallela (`#2458`), DSP real-FFT 1024-pt (`#1824`), guard sentinel `0x7fff` (`#2428`), `LARP_AUDIO_LOCK=1`.
  - **Sblocco swapchain (`#3201`):** 3/4 back buffer + pacer submission-fence quando `LARP_REFLEX_SLEEP=0` (senza DLSS FG; con DLSS FG 2x lasciare Reflex attivo per evitare lockstep con Streamline).
  - **Deferred command lists opzionali (`#3863`, `LARP_DEFER_LISTS=0/1/auto`):** traduzione asincrona su worker (su 5700X il percorso inline + `direct_table` resta più veloce).
- **Compiler workers adattivi & caricamenti rapidi:**
  - Auto-cap dei compiler worker a **2** a caricamento finito (`#3740`), mantenendo **12** thread pieni durante menu/world load.
  - **Decoder BCPack AVX2** bit-exact (`crates/larp-formats/src/bcpack/avx2.rs`, `LARP_BCPACK_SCALAR=1` per disattivare, tabelle esterne a runtime) + **detile parallelo (`#3635`)** e macro-tile (`#1716`) + **cache DirectStorage anche per `zlib` (`#3629`)** + fix `#4031`/`#3438`/`#3951` dstorage.
  - Riuso catalogo di avvio su primo salvataggio (`#2407`), traduzione shader velocizzata (`#1769` + `#2233`), writer parallelo sharded blob (`#1684`), `LARP_KEEP_WORLD_LOAD=1` (`#967`), `LARP_UPLOAD_PRERESERVE=on` (`#2774`), `LARP_QUAD_PREWARM` (`#970`), commit guard con pagefile (`#2469`).

### 3. Input, Risoluzione & Interfaccia
- **Risoluzione nativa 1440p (e ultrawide `3440x1440` / `5120x1440`):** `resolution = 2560x1440` patcha automaticamente il pool UI.
- **Mouse & tastiera nativi** (Raw Input, telecamera diretta opzionale, mappa mondo con mouse) + **DualSense/DS4 nativi** (grilletti adattivi, lightbar, haptics USB).
- **Menu `F10` e pannello `F9` completamente in italiano** (`locales/it.json`, `#2224`, 492/492 chiavi).

---

## Limiti noti e stato (9 dicembre 2026)

### Superati
- ~~Oggetti, auto, terreno e facce neri o sfarfallanti su NVIDIA dopo 10–25 min (`#433`/`#1938`)~~ → **risolto alla radice** (`#2811`, senza bisogno di `LARP_SETTLE_AT_PRESENT`).
- ~~Riflessi SSR a quadretti 4×4 e artefatti wave32 su acqua, barche, vetri e ombre~~ → **risolto** (`#3251`, `#4059`, `#432`, `#2586`, `#1858`, `#2206`, `#1691`).
- ~~Sfarfallio bumper/camera con DLSS Frame Generation (`#3838`)~~ → **risolto** (`#4420`).
- ~~Risoluzione F10 bloccata su `default` (4K)~~ → **risolto:** `2560x1440` e ultrawide nativi con auto-patch del pool UI.
- ~~Niente mouse (solo emulazione pad)~~ → **risolto:** supporto nativo mouse + tastiera (Raw Input + mappa mondo).
- ~~Niente modalità DLAA / Ultra Quality~~ → **risolto:** `native` (DLAA 1:1), `ultra quality`, `quality`, `balanced`, `performance`, `ultra performance` + DLSS 4 Preset K + FG 2x–6x HUDless.

### Limiti noti attuali
- **Sperimentale e specifico per una sola build:** diversi hook (prima persona, telecamera guida, patch `tint` `#553`, meteo dinamico `weather.rs`) si attivano solo verificando l'hash esatto della build retail.
- **Tabelle BCPack esterne obbligatorie a runtime:** per mantenere il repository 100% open-source e privo di file binari di terzi, `bcpack-tables.bin` non è incluso nel sorgente e va fornito dall'utente a runtime (vedi [Come si gioca](#come-si-gioca)).
- **Ricostruzione cache una tantum dopo aggiornamenti shader:** il primo avvio dopo un aggiornamento che tocca `larp-shader` ricompila automaticamente la cache shader/pipeline una volta sola (~5–10 minuti con 12 thread); ogni avvio successivo resta intorno ai **~20 secondi**. Le build `Cache: NONE` mantengono invece la cache intatta al 100%.
- **NVIDIA Shader Heap (impostazione driver):** il driver Windows usa `512 MiB` di default e un aggiornamento driver può resettarlo; va mantenuto a **`2048 MiB`** (`bin\larp.exe nv-profile --mb 2048` da terminale Amministratore) per prevenire crash `0x887A0005` Device Lost.
- **Salvataggi:** il titolo salva solo ai propri checkpoint; conviene salvare manualmente dal menu e tenere una copia della cartella `data\`.

---

## Profilo consigliato

Configurazione validata per **RTX 5070 12 GB + Ryzen 7 5700X + 32 GB DDR4** (zero perdita grafica):

- **`options.ini`:** `frame_rate = 60`, `stream_budget = default`
- **`data\<title-id>\settings.ini` (non-default):**
  - `resolution = 2560x1440`, `upscaler = dlss`, `upscaler_mode = quality`, `upscaler_sharpening = 0.4`
  - `frame_generation = 2x`, `frame_generator = dlss`, `reflex = on` *(portato a `boost` da env)*
  - `manual_mip_bias = -0.5`, `motion_blur = off`, tutti gli altri parametri grafici a `default`
- **`user-env.ps1` (caricato da `bin\launch.ps1`):**
  ```powershell
  $env:LARP_PIPELINE_WAIT_MS = '8'
  $env:LARP_KEEP_WORLD_LOAD = '1'
  $env:LARP_UPLOAD_PRERESERVE = 'on'
  $env:LARP_DESCRIPTOR_STRIPES = '1'
  $env:LARP_PRELOAD_THREADS = '12'   # #3740 scende automaticamente a 2 worker a caricamento finito
  $env:LARP_DSTORAGE_WORKERS = '4'
  $env:LARP_DSTORAGE_STAGING_MB = '128'
  $env:LARP_KEPT_MIPS_MB = '512'
  $env:LARP_AUDIO_LOCK = '1'
  $env:LARP_REFLEX = 'boost'
  # $env:LARP_REFLEX_SLEEP = '0'     # usare solo senza DLSS FG (con FG 2x va in lockstep con #3201)
  $env:LARP_DLSS_PRESET = 'K'
  $env:LARP_WEATHER_FIX = '1'        # fix meteo dinamico e stagioni (0 per disattivare)
  $env:LARP_DEFER_LISTS = '0'        # inline + direct_table più veloce su 8c 5700X (1/auto opzionale)
  # $env:LARP_STAGE_PROFILE = '1'    # profiler di fase opt-in (0 di default, zero overhead)
  # $env:LARP_BCPACK_TABLES = 'D:\Larp\bin\bcpack-tables.bin' # opzionale se già in bin\ o root
  ```
- **Switch attivi di default (disattivabili con `= '0'` per A/B):** `LARP_DIRECT_TABLES`, `LARP_CULL_FIRST`, `LARP_F16_NATIVE`, `LARP_MESH_DYNAMIC_COUNTS`, `LARP_AUDIO_ASYNC`, `LARP_RESIDENCY_PRIORITY` (`LARP_BCPACK_SCALAR=1` per disattivare AVX2).
- **Pre-cache offline (una tantum):** avviare `larp.exe` con `LARP_PRELOAD=1`, `LARP_QUAD_PREWARM=1` e `LARP_PRELOAD_THREADS=12` per pre-compilare la cache in autonomia ed uscire al termine.

---

## Compilazione e verifiche

Requisiti: Windows 10/11 x64, Rust (`rust-toolchain.toml`), Visual Studio Build Tools C++ e `dxc`.

```powershell
# 1. Verifica policy asset (repository 100% solo testo, 0 eccezioni binarie)
cargo xtask policy

# 2. Suite test completa (workspace + check diagnostics)
cargo test --workspace --locked
cargo check --workspace --features diagnostics --locked

# 3. Build release
cargo build --release --locked -p larp
```

L'eseguibile esce in `target\release\larp.exe`. Per attivare l'hook automatico sui commit: `cargo xtask install-hooks`.

---

## Come si gioca

In una cartella esterna al repository (es. `D:\Larp`):

```text
D:\Larp\
  configure.cmd, series-x.cmd, series-s.cmd
  options.ini, user-env.ps1, game-dir.txt
  bin\
    larp.exe              <- da target\release\larp.exe
    bcpack-tables.bin     <- fornito dall'utente (o via LARP_BCPACK_TABLES)
    launch.ps1
    dlss\, fsr\, D3D12\, shader-replace\
  cache\, data\, logs\
```

### Ordine di ricerca per `bcpack-tables.bin`
A runtime, il modulo DirectStorage cerca automaticamente `bcpack-tables.bin` in questo ordine:
1. Variabile d'ambiente `LARP_BCPACK_TABLES` (percorso completo del file, se impostata)
2. Accanto all'eseguibile (`<cartella_exe>\bcpack-tables.bin`, es. `D:\Larp\bin\bcpack-tables.bin`)
3. Cartella padre dell'eseguibile (`<cartella_exe>\..\bcpack-tables.bin`, es. `D:\Larp\bcpack-tables.bin`)
4. `LARP_DATA_DIR\bcpack-tables.bin` oppure `LARP_HOME\bcpack-tables.bin`
5. Cartella di lavoro corrente (`.\bcpack-tables.bin`)

Se il file manca, `play.log` registra un avviso chiaro con i percorsi attesi.

Documentazione dettagliata:
- [Guida rapida e setup](docs/setup-and-quickstart.md)
- [Variabili d'ambiente (`LARP_*`)](docs/environment-variables.md)
- [Controlli, mouse e DualSense](docs/controls-and-input.md)
- [Risoluzione problemi e crash](docs/troubleshooting-and-crashes.md)
- [FAQ](docs/faq.md)

---

## Struttura del repository

| Cartella | Cosa contiene |
| --- | --- |
| `apps/larp` | eseguibile CLI/launcher, `nv-profile`, `zip-logs`, `mods`, `weather`, hook |
| `crates/larp-*` | core/i18n, loader, HLE console, GPU D3D12, traduttore shader DXIL, pipeline, formati (incl. `bcpack/avx2`) |
| `locales/` | traduzioni UI (`F9`/`F10`), incluso italiano (`locales/it.json`) |
| `xtask` | controllo policy asset (`cargo xtask policy`) |
| `tools/` | benchmark e analisi frame-timing (`frame-report`, `measure`, `descriptor_locks.rs`) |
| `docs/` | guide (`setup-and-quickstart.md`, `environment-variables.md`, `faq.md`, ecc.) |

---

## Licenze e crediti

Il codice è **GPL-3.0-or-later** ([LICENSE](LICENSE)). La licenza non concede diritti su materiali di terzi.

- **[VIctory](https://github.com/Marvisak/VIctory)** di Marvisak e contributori.
- **[larp](https://github.com/larpcity/larp)**: base upstream su cui poggia questo fork.
- **Port & contributi comunitari GPL-3.0-or-later:** `SpaYco/OceanDrive`, `Darner`, `MiniXS`, `Bad3r/larp`, `GimzzyLarpV4` / `DropItLikeItsHot` / `readmet3xt-lab/foxhound` (decoder BCPack AVX2), `sov87/larp-weather-fix`.
- **[XCL](https://github.com/ivall/xcl)** di ivall (GPL-2.0-only).
- **Librerie di terzi:** AMD D3D12 Memory Allocator e NVIDIA Image Scaling (MIT).

`bcpack-tables.bin` è materiale di terzi non coperto dalla GPL e **non è incluso** in questo repository. DLSS, Streamline, FSR e gli altri marchi appartengono ai rispettivi titolari.
