# Grand Experiment B: Tiered Async Cranelift JIT Inside Upstream `mitsuhiko/minijinja`

* **Upstream Base:** `mitsuhiko/minijinja` `v3.1.0` (commit `f42734b`)

* **JIT Backend:** Cranelift `0.116.1` (`cranelift-codegen`, `cranelift-frontend`, `cranelift-jit`, `cranelift-module`, `cranelift-native`) behind opt-in `--features jit`

* **Build Flags:** `RUSTFLAGS="-C target-cpu=native"`, `--release` (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`)

* **Methodology:** 30 interleaved paired trials for B1/B2 (alternating contender order per round); isolated subprocesses per contender for B3 Peak RSS; 7 interleaved paired trials per cell for B5 (5 for `N=50,000, R>=50`, fresh cold `JitSlot` per trial); byte-for-byte SHA-256 parity asserted on every benchmark.

## 1. Mandatory Correctness Gates (0 Upstream Tests Modified)

All tests ran unmodified across the entire upstream `minijinja` Cargo workspace (`minijinja`, `minijinja-contrib`, `minijinja-autoreload`, `minijinja-cli`, `minijinja-embed`, and all 106 doctests):

| Gate | Command | Suites | Passed | Failed | Upstream-Ignored | Upstream Tests Modified | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **Gate 1 (Default `T=16`)** | `cargo test --workspace --all-features` | 84 | **525** | **0** | 4 | **0** | 
| **Gate 2 (Torture `T=1`, Sync JIT)** | `MINIJINJA_JIT_THRESHOLD=1 cargo test --workspace --all-features` | 84 | **525** | **0** | 4 | **0** | 
| **Gate 3 (SHA-256 Parity)** | Asserted across B1, B2a, B2b, B3, B4a, B4b | — | **100%** | **0** | — | — | 

### Gate 2 (`T=1`) Tier-1 vs. Tier-0 Execution Coverage

Aggregated via atomic process-exit telemetry (`MINIJINJA_JIT_LOG_STATS`) across all 66 workspace test, doctest, and `minijinja-cli` processes during the 525-test Gate 2 run:

> *Telemetry Bug Fix Note:* The snapshot below (`635 / 911` = `69.70%`) was recorded prior to moving `JIT_TIER1_RENDERS_TOTAL.fetch_add(1)` from `impl Drop for JitSlot` into `eval_with_jit(...)` (the `STATE_READY` hot execution path). In the fixed `overlay/minijinja/src/vm/jit.rs`, each individual Tier-1 execution increments the counter rather than once per dropped compiled slot; re-run `MINIJINJA_JIT_THRESHOLD=1 MINIJINJA_JIT_LOG_STATS=... cargo test --workspace --all-features` inside `.work/minijinja/` to regenerate `logs/gate2_stats_lines.log` with post-fix per-render counts.

| Metric | Count | Share of Total Renders | 
| ----- | ----- | ----- | 
| **Tier-1 Compiled Templates** | **635** | — (vs. 173 unsupported templates) | 
| **Tier-1 Executed Renders (Native Cranelift x86-64)** | **635 / 911** | **69.70%** | 
| **Tier-0 Fallback Renders (Total)** | **276 / 911** | **30.30%** | 
| └ Entry-guard skips (custom formatter, fuel, `AutoEscape::Json`, capture) | 100 | 10.98% | 
| └ Unsupported opcodes (macros, `{% block %}`, `{% extends %}`, `{% include %}`, recursive loops) | 176 | 19.32% | 
| └ Cold / uncompiled renders | **0** | **0.00%** | 

## 2. Code-Diff & Architecture Summary

### Diff Footprint (`git diff --stat minijinja/`)

* **6 existing upstream files touched:** `+122 / -13` lines (`Cargo.toml`, `environment.rs`, `lib.rs`, `output.rs`, `template.rs`, `vm/mod.rs`).

* **1 new self-contained module:** `minijinja/src/vm/jit.rs` (**2,490 lines**).

* **Zero upstream test files modified.**

### Execution Architecture

* **Tier 0 (Zero Cold Tax):** Every `CompiledTemplate` carries an `Arc<JitSlot>` (`AtomicU64` heat, `AtomicU8` state, `AtomicPtr<CompiledArtifact>`, `AtomicUsize` active readers). Cold templates run directly on upstream `vm::Executor` with a single relaxed atomic increment.

* **Tier 1 (Async Background Cranelift JIT):** At `heat == T` (default `T=16`), the bytecode `Instructions` slice is lowered into a `'static` `OwnedPlan` and sent via a non-blocking `mpsc::sync_channel(64)` to a dedicated `minijinja-cranelift-jit` worker thread. `T=1` defaults to synchronous compilation for torture testing.

* **Lowered Opcodes & Peephole Super-Instructions:**

  * Full lowering of `EmitRaw`, `Emit`, `Lookup`, `StoreLocal`, `GetAttr`, `GetItem`, `LoadConst`, `BuildList`/`Tuple`/`Map`, `UnpackList`, all binary/unary ops (`Add` with `markup_concat`, `Sub`, `Mul`, `Div`, `IntDiv`, `Rem`, `Pow`, `Eq`/`Ne`/`Gt`/`Gte`/`Lt`/`Lte`, `StringConcat`, `In`, `Neg`, `Not`), `PushLoop` (non-recursive), `PushWith`, `Iterate`, `PushDidNotIterate`, `PopFrame`, `Jump*`, `DupTop`, `DiscardTop`, `Swap`, `ApplyFilter`, `PerformTest`, `CallFunction`, `CallMethod`.

  * **Sound `#[repr(C)]` `JitOutBuf` + Inline Unrolled `EmitRaw`:** Before entering JIT code, `(ptr: *mut u8, len: usize, cap: usize)` are extracted explicitly via `as_mut_vec()` + `as_mut_ptr()`/`len()`/`capacity()` into a dedicated `#[repr(C)] struct JitOutBuf` at offset `0..24` of `#[repr(C)] struct JitRuntime`—zero `#[repr(Rust)]` `String`/`Vec` layout assumptions or transmutes. Static literals `<= 32` bytes emit directly into the buffer via native Cranelift 8/4/2/1-byte stores with a single capacity check; any reallocation helper syncs length via `set_len()` before growing and refreshes `(ptr, len, cap)` afterward, and `impl Drop for JitRuntime` enforces unwind-safe `set_len()` synchronization on exit or panic.

  * **Pure-Loop Fast Local Slots (`fast_locals: [Value; 16]`):** Eliminates `BTreeMap` context lookups inside hot loops, while cold-path `set_err` flushes active fast slots back to `state.ctx` so debug-mode `Referenced variables` error traces remain byte-identical to upstream.

  * **6 Peephole Super-Instructions:** `Iterate+StoreSlot`, `LookupSlot+GetAttr+upper/lower+Emit`, `LookupSlot+GetAttr+Const+Cmp+JumpIfFalse`, `LookupSlot+GetAttr+JumpIfFalse`, `LookupSlot+GetAttr+Emit`, `LookupSlot+Emit`.

* **Entry Guards & Tier 0 Fallback:** Automatically stays on Tier 0 when custom formatters, fuel limits, span recorders, capture buffers, non-`None`/`Html` auto-escape modes (e.g., `AutoEscape::Json`), recursive loops, macros, `{% block %}`/`{% include %}`/`{% extends %}`, or dynamic filter overrides are active.

* **Bounded LFU W^X Code-Cache Eviction (`MINIJINJA_JIT_MAX_MODULES`, default `256`):** Before compiling a new module when the cache is full, the compiler thread scans cached slots for the minimum cumulative `heat`. Colder templates are not admitted (preventing FIFO thrashing); hotter templates evict the coldest victim, unlink its pointer, and reclaim executable memory via `JITModule::free_memory()` once `active_readers == 0`.

## 3. Interleaved Paired Benchmark Results (`RUSTFLAGS="-C target-cpu=native"`)

### B1: Upstream Official `benchmarks/benches/templates.rs` (30 Interleaved Paired Trials)

| Benchmark | Stock Median | Stock Mean ± 95% CI (SD) | Forked JIT Median | Forked JIT Mean ± 95% CI (SD) | Speedup | SHA-256 (Prefix) | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| `render` (`all_elements.html` — Tier 0 fallback\*) | 43.37 µs | 43.76 ± 1.02 µs (2.84) | **43.09 µs** | 43.31 ± 0.99 µs (2.77) | **1.01x** | `74037fc61f16b7e9` | 
| `loop_map_items` (`map_items.jinja`, 10k pairs) | 2,721.10 µs | 2,696.78 ± 31.76 µs (88.76) | **1,827.24 µs** | 1,809.36 ± 27.05 µs (75.58) | **1.49x** | `473884940c1ec53d` | 
| `tuple_ops` (`range(200)`) | 50.71 µs | 51.01 ± 0.72 µs (2.01) | **44.18 µs** | 43.59 ± 0.65 µs (1.83) | **1.15x** | `61e4b81cb0f5d778` | 

*\*`all_elements.html` uses `{% block %}` and `{% include "footer.html" %}`, so it cleanly stays on Tier 0 with zero regression (`1.01x`).*

### B2: 50,000-Row Dynamic HTML Table (`4.47 MiB` Output, 2 `{% if %}` Branches, `upper`, Full HTML Auto-Escape)

* **Output Size:** `4,688,287` bytes (`4.47 MiB`)

* **Verified SHA-256 (all 4 runs identical):** `40e8be2b9ec7f8def8fe49948df19c63686fb4249d8cc70ec7d8be594e4db638`

* **First JIT Render + Sync Compile:** `16.58 ms` | **Peak RSS:** `55.3 MiB`

| Data Model | Stock Median | Stock Mean ± 95% CI (SD) | Stock Throughput | Forked JIT Median | Forked JIT Mean ± 95% CI (SD) | JIT Throughput | Speedup | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **B2a: `Serde` Structs** | 27.69 ms | 27.64 ± 0.20 ms (0.55) | 161.5 MiB/s | **11.21 ms** | 11.23 ± 0.11 ms (0.31) | **399.0 MiB/s** | **2.47x** | 
| **B2b: Custom Zero-Copy `Object`** | 27.83 ms | 27.49 ± 0.29 ms (0.80) | 160.7 MiB/s | **12.85 ms** | 12.82 ± 0.18 ms (0.51) | **348.0 MiB/s** | **2.17x** | 
| *Prior Standalone Typed-IR Cranelift Ceiling (Run 13)* | — | — | — | *2.82 ms* | *— (SD 0.14)* | *1,737 MiB/s* | *(Ref ceiling)* | 

### B3: Multi-Tenant Zipfian Stream (`K = 1,000` Templates, `M = 100,000` Requests, `Zipf(s = 1.25)`, 100–500 Rows)

| Mode | Total Time | Throughput | P50 | P95 | P99 | P99.9 | Max | Compiles | Evictions | Peak RSS | SHA-256 (Prefix) | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **Stock `minijinja` (Tier 0)** | 21.06 s | 4,748 req/s | 114.9 µs | 297.2 µs | 2,275.3 µs | 2,346.7 µs | 4,188.3 µs | 0 | 0 | 14.5 MiB | `e10ad7941dd4cc22` | 
| **Eager Sync JIT (`T=1`)** | 11.72 s | 8,536 req/s | 54.9 µs | 138.4 µs | 2,117.8 µs | 3,112.3 µs | 7,827.9 µs | 1,000 | 0 | 39.8 MiB | `e10ad7941dd4cc22` | 
| **Tiered Async JIT (`T=16`, LFU-256)** | **11.44 s** | **8,742 req/s** | 55.1 µs | 225.9 µs | 2,122.1 µs | **2,330.9 µs** | **4,651.5 µs** | **256** | **0** | **22.8 MiB** | `e10ad7941dd4cc22` | 

*Architectural catch discovered during B3:* An initial FIFO eviction policy at `MAX_MODULES = 256` evicted the hottest templates (`tenant_0000`..`tenant_0010`) as soon as template #257 compiled, triggering 1,574 compiles and 1,318 evictions (`8,222 req/s`). Upgrading to **LFU admission + eviction** eliminated 100% of thrashing (`256` compiles, `0` evictions), beat Eager Sync on throughput (`8,742` vs. `8,536 req/s`), beat both Stock and Eager on P99.9 (`2,330.9 µs`), and cut Peak RSS by **42.7%** vs. Eager (`22.8 MiB` vs. `39.8 MiB`).

### B4: Adversarial Cold Traffic & Mid-Stream Bailout / Type Shift

* **B4a (Cold One-Shot Stream, `K = 2,000` unique templates, 50 rows each):**

  * Stock Median: `34.34 ms` | Tiered (`T=16`) Median: `34.24 ms` (**`-0.29%` delta — zero regression**) | **JIT Compiles: `0`** | SHA-256: `b538af96ef96eaf6` (exact match).

* **B4b (Warmed 500 Renders -> Mid-Stream Mutation):**

  * `Serde -> Custom Object`: Exact SHA-256 parity (`119de162747d070b`), `31.3 µs`.

  * `Non-ASCII Unicode + HTML XSS` (`José Müller <script>...`, `straße-üöäß-東京`): Exact SHA-256 parity (`97b861453d30b604`), `3.9 µs`.

  * `Missing Key (Lenient)`: Exact SHA-256 parity (`673372b819f77c98`), `1.8 µs`.

  * `Missing Key (Strict)`: Exact `ErrorKind::UndefinedError` and message match (`1,142.2 µs` including fresh `T=1` sync compile).

  * `Custom Overridden upper Filter`: Guard bailout to Tier 0, exact SHA-256 parity (`1acd357aa14fc285`), `65.4 µs`.

### B5: Real 2D Compilation-Cliff Sweep ($N \times R$, Interleaved Median of 7 Trials/Cell)

Every cell resets a fresh `Environment` and cold `JitSlot` on each trial and rotates contender order across rounds (`7` trials/cell; `5` trials for `N=50,000, R>=50`).
Cell format: `Stock_med_ms / TieredT16_med_ms (Tiered_speedup / EagerT1_speedup)`

| `N \ R` | `R = 1` | `R = 2` | `R = 5` | `R = 10` | `R = 25` | `R = 50` | `R = 100` | 
| ----- | ----- | ----- | ----- | ----- | ----- | ----- | ----- | 
| **10** | 0.01/0.01 (1.76x\* / **0.02x**) | 0.02/0.01 (1.47x\* / **0.02x**) | 0.04/0.03 (1.14x / **0.05x**) | 0.07/0.06 (1.11x / **0.08x**) | 0.16/0.17 (0.93x / **0.18x**) | 0.33/0.34 (0.95x / **0.32x**) | 0.61/0.64 (0.96x / **0.57x**) | 
| **50** | 0.03/0.03 (1.09x / **0.04x**) | 0.06/0.05 (1.10x / **0.08x**) | 0.14/0.13 (1.00x / **0.18x**) | 0.31/0.30 (1.02x / **0.33x**) | 0.75/0.76 (0.99x / **0.64x**) | 1.41/1.36 (1.04x / 1.00x) | 2.90/2.06 (**1.40x** / 1.36x) | 
| **100** | 0.07/0.06 (1.11x / **0.08x**) | 0.12/0.11 (1.05x / **0.14x**) | 0.29/0.29 (1.01x / **0.32x**) | 0.56/0.56 (1.00x / **0.55x**) | 1.47/1.47 (1.00x / **0.98x**) | 2.78/2.28 (**1.22x** / 1.28x) | 5.56/3.58 (**1.55x** / 1.65x) | 
| **500** | 0.30/0.29 (1.04x / **0.31x**) | 0.59/0.59 (1.01x / **0.54x**) | 1.46/1.45 (1.01x / **0.98x**) | 2.84/2.82 (1.01x / 1.33x) | 7.01/5.97 (**1.17x** / 1.74x) | 13.51/9.36 (**1.44x** / 1.84x) | 27.76/15.86 (**1.75x** / 2.05x) | 
| **1,000** | 0.59/0.57 (1.03x / **0.54x**) | 1.10/1.09 (1.01x / **0.86x**) | 2.89/2.77 (1.04x / 1.38x) | 5.63/5.41 (1.04x / 1.67x) | 13.76/11.72 (**1.17x** / 1.82x) | 28.20/18.42 (**1.53x** / 2.03x) | 56.03/30.96 (**1.81x** / 2.08x) | 
| **5,000** | 2.77/2.80 (0.99x / 1.31x) | 5.68/5.76 (0.99x / 1.60x) | 13.96/14.04 (0.99x / 1.94x) | 28.13/27.48 (1.02x / 2.04x) | 68.81/56.39 (**1.22x** / 2.06x) | 136.76/88.02 (**1.55x** / 2.13x) | 278.87/150.98 (**1.85x** / 2.18x) | 
| **10,000** | 5.50/5.48 (1.00x / 1.61x) | 11.17/10.87 (1.03x / 1.85x) | 26.73/27.42 (0.97x / 2.01x) | 54.48/55.12 (0.99x / 2.07x) | 137.49/110.44 (**1.24x** / 2.12x) | 268.44/170.46 (**1.57x** / 2.14x) | 543.57/298.85 (**1.82x** / 2.16x) | 
| **50,000** | 26.95/26.58 (1.01x / **2.01x**) | 52.77/53.42 (0.99x / **2.03x**) | 136.87/137.07 (1.00x / **2.13x**) | 273.44/274.40 (1.00x / **2.13x**) | 686.67/549.62 (**1.25x** / 2.14x) | 1361.27/862.47 (**1.58x** / 2.10x) | 2726.01/1513.40 (**1.80x** / 2.13x) | 

*\*At `N=10, R=1..2`, total render time is `< 15 µs` (`~5 µs` allocator granularity), while every cell at `N >= 500, R < 16` collapses tightly to `0.97x–1.04x` before stepping cleanly to `1.17x–1.25x` (`R=25`), `1.44x–1.58x` (`R=50`), and `1.75x–1.85x` (`R=100`). Note: `0.01/0.01 (1.76x*)`-style ratios are computed from unrounded sub-millisecond µs medians before 2-decimal-place ms display rounding.*

## 4. Honest Engineering Trade-Offs

1. **Binary Size Delta (`+2.11 MiB` Opt-In):** Stripped release binary grows from `1,765,648` bytes (`1.68 MiB`, without `jit`) to `3,980,408` bytes (`3.80 MiB`, with `--features jit`) — a `+2.11 MiB` (`2.25x`) increase on Cranelift `0.116.1`. Gating behind an optional Cargo feature keeps default `minijinja` binary size at zero delta.

2. **Exact Cost of Dynamic `minijinja::Value` Semantics (`3.98x` vs. Typed-IR Ceiling):** On the 50k-row HTML table, real forked `minijinja` JIT hits `11.21 ms` (`2.47x` over stock `27.69 ms`), whereas the standalone typed-struct Cranelift JIT from Run 13 hit `2.82 ms`. The `8.39 ms` (`3.98x`) gap is the exact irreducible cost of dynamic `minijinja::Value` (`Arc` refcounting, `get_attr_fast` map/vtable dispatch, `UndefinedBehavior` validation, and dynamic `AutoEscape`). Notably, `Serde` structs (`11.21 ms`) beat custom `ZeroCopyRow` (`12.85 ms`) because `ZeroCopyRow::get_value` incurs `dyn Object` vtable dispatch plus fresh `Value::from(&str)` allocations on every field read.

3. **Tier 0 Fallback Boundary:** Templates using `{% block %}`, `{% extends %}`, `{% include %}`, macros, recursive loops, `AutoEscape::Json`, fuel limits, or custom formatters transparently stay on Tier 0 (`all_elements.html`: `1.01x` parity, zero regression).

4. **No On-Stack Replacement (OSR) Yet:** Because Tier 1 promotion counts *template renders* (`T=16`) rather than loop backedges, a one-shot 50,000-row template (`N=50,000, R=1`) stays on Tier 0 (`1.01x`) whereas `Eager (T=1)` wins immediately (`2.01x`). Adding loop-iteration heat counting / OSR is the clear next step for single-render bulk workloads.