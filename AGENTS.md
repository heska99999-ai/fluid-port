# AGENTS.md — Coordinamento Multi-Agente (`Fluid Port` / `larp`)

Regole essenziali per coordinare la pianificazione in `docs/plans/` e l'esecuzione atomica in `agy`, preservando igiene del contesto e invarianti del repository.

## 1. Flusso Multi-Agente (`docs/plans/` → `agy`)

### Pianificazione (`docs/plans/<task>.md`)
- Ogni modifica multi-file, architetturale o critica parte da un piano Markdown in `docs/plans/`.
- Il piano deve essere suddiviso in **step atomici e sequenziali**; ogni step dichiara obbligatoriamente:
  - **Obiettivo**: modifica puntuale e criterio di completamento.
  - **Impatto Cache**: `Cache: NONE` oppure `Cache: FULL` (se tocca `crates/larp-shader/`, `shaders/` o `crates/larp-gpu/src/shader_cache.rs`).
  - **File target**: elenco esatto dei file autorizzati in lettura/modifica.
  - **NON TOCCARE**: file, moduli o invarianti fuori perimetro.
  - **Verifica**: comando esatto di test/check da eseguire a fine step.

### Esecuzione (`agy`)
- Implementa **un solo step del piano alla volta**, seguendo l'ordine definito.
- Lavora esclusivamente sui file elencati in `File target` e rispetta tassativamente `NON TOCCARE` (zero refactoring collaterali o formattazioni fuori scope).
- **Stop fuori perimetro**: se emerge una dipendenza su file non dichiarati nello step attivo, fermati e segnalala prima di editarli.
- **Verifica reale e filtro output**: chiudi lo step solo dopo aver eseguito il comando in `Verifica` e riportato l'esito reale, filtrando log e output di compilazione lunghi per non saturare il contesto.

## 2. Esclusioni Obbligatorie per `grep` e `read`

Non eseguire **mai** `grep`, `read` o scansioni non filtrate su directory di build, asset binari o video/media. Limita sempre le ricerche ai soli percorsi sorgente testuali (`crates/`, `apps/`, `tools/fluid-launcher/src/`, `xtask/`, `shaders/`, `docs/`, `locales/`).

- **Cartelle di build e output (ESCLUDERE)**:
  `target/`, `tools/fluid-launcher/target/`, `xsemu-runner/target/`, `bin/`, `build/`, `dist/`, `out/`, `**/*.rs.bk`.
- **Asset binari, cache, dump e runtime (ESCLUDERE)**:
  `assets/`, `tools/fluid-launcher/assets/` (salvo editing esplicito di `.svg` testuali), `data/`, `cache/`, `nv-dxcache/`, `dxcache/`, `backups/`, `tools/fluid-launcher/backups/`, `logs/`, `dumps/`, `dlss/`, `fsr/`, `D3D12/`, `crates/larp-formats/src/bcpack-tables.bin`, `xsemu-runner/crates/victory-formats/src/bcpack-tables.bin` e qualsiasi file `.bin`, `.exe`, `.dll`, `.pdb`, `.lib`, `.obj`, `.dxil`, `.cso`, `.nvph`, `.dds`, `.png`, `.jpg`, `.webp`, `.ico`, `.zip`, `.7z`, `.rar`, `.xvd`, `.iso`, `.dmp`.
- **Cartelle e formati video/media (ESCLUDERE)**:
  `video/`, `videos/`, `media/`, `captures/`, `recordings/` e file `.mp4`, `.mkv`, `.webm`, `.avi`, `.mov`, `.bk2`, `.bik`, `.wav`, `.opus`, `.xma`.
- **File testuali voluminosi**:
  evita `read`/`grep` integrali su `Cargo.lock` o interi `locales/*.json`; usa sempre ricerche mirate o `offset`/`limit`.

## 3. Invarianti Hard (Mai Violare)

- **100% Lossless & Windows NVIDIA `main`**: nessun `FAST_FP` né tagli lossy su HLSL/LOD/RT. Workaround specifici AMD o Linux/Wine vanno sempre isolati dietro `is_amd()` / `on_wine()`.
- **PSO Blob Scoping (PR #376, `crates/larp-gpu/src/pipeline/blobs.rs`)**: mai indebolire lo scoping nativo Windows per adapter/driver/PIX; `legacy_windows_blobs_are_ignored_and_incomplete_identity_reuses_only_memory` deve passare.
- **Asset Policy (`cargo xtask policy`)**: vietato committare binari, archivi, asset proprietari, titoli registrati, file fuori allowlist (es. niente `.gitkeep`) o sequenze hex/base64 > 512 caratteri. `locales/*.json` deve restare JSON UTF-8 valido; LF puro (`0` byte CR) obbligatorio su `crates/larp-shader/src/**/*.rs`, `crates/larp-gpu/src/shader_cache.rs` ed eventuali `linux/*.sh` / `linux/*.env`.
- **Disciplina Cache & Warm Manifest**:
  - Nuovi moduli in `crates/larp-shader/src/` (fuori da `emit/by_hash/*.rs` e `emit/sites/table.rs`) vanno registrati in `larp_shader::sources()` (`crates/larp-shader/src/lib.rs`).
  - Nuovi switch `LARP_*` puramente runtime vanno aggiunti a `RUNTIME_ONLY` (`crates/larp-gpu/src/pipeline/manifest.rs`).

## 4. Comandi di Verifica Essenziali

- Policy asset: `cargo xtask policy`
- Check workspace + diagnostica: `cargo check --workspace --features diagnostics`
- Test crate singolo: `cargo test -p <crate> --locked`
- Invariante PSO blobs: `cargo test -p larp-gpu --lib legacy_windows_blobs_are_ignored_and_incomplete_identity_reuses_only_memory --locked`
- Suite `larp-gpu`: `cargo test -p larp-gpu --locked -- --test-threads=1`
- Suite launcher: `cargo test --manifest-path tools/fluid-launcher/Cargo.toml --locked`
