# The Rust + Java 25 Hybrid Architecture: Fajans' Rule & Full Benchmark Dossier

## 1. Core Architectural Thesis (and the Covalent/Ionic Analogy)

> **Thesis:** *Runtime JIT specialization systematically beats AOT interpretation and intermediate-buffer pipelines on dynamic execution graphs—except when workloads are bounded by hand-tuned SIMD literal prefilters, sub-cliff payloads ($N \times R < 2,000$ for Java C2; $< 500$ for Cranelift), or unbreakable serial hardware latency chains. The winning JIT backend depends on IR shape and operational requirements: **Rust + Cranelift JIT** dominates branchy integer/byte state machines with sub-2 ms compile times, zero JVM RSS, and matches Java C2 on memory-bandwidth-bound SQL projections once interleaved, while **Rust Off-Heap + Java 25 HotSpot C2** earns its ~65–100 MB memory tax on managed OOP plugin graphs, zero-downtime `URLClassLoader` hot-reloading, and tight scalar/wire-format loops where C2's loop peeling and register allocation edge out Cranelift.*

*(As a loose mental model—an analogy rather than a universal law—Rust acts like a covalent bond and Java like an ionic bond: pure Rust is optimal for CLIs, kernels, SIMD literal scanners, and low-RSS containers, while long-running JVM services usually gain lower tail latency and 10x–32x smaller GC-managed heap caps by delegating I/O and bulk data slabs to Rust off-heap arenas—note that total process RSS still includes the ~650 MB off-heap Arrow buffers in Rust. Pure Java can still match or beat hybrid median throughput on in-heap compute—as in Run 14's `33.51 ms` median—at the cost of a 32x larger GC-managed heap cap (`-Xmx2g` vs. `-Xmx64m`) and 8x higher SD.)*

> **Prototype Scope Disclaimer:** The Cranelift and Java 25 `ClassFile` JIT engines in Runs 6–19 compile a **typed hot-path subset** of each DSL/schema/query (rather than re-implementing every untrusted-input edge case of `vrl`, Unicode `regex`, or `minijinja`). These benchmarks therefore measure the **specialization ceiling** that a tiered JIT compiler inside those production Rust crates can unlock—not a drop-in, feature-complete replacement for the entire crate.

### Architectural Division of Labor

| Layer | Owner | Responsibilities |
| :--- | :--- | :--- |
| **Systems & Memory Edge** | Rust (`1.100.1`) | Tokio/epoll networking, HTTP/1.1 framing, `serde_json`, `regex` SIMD prefilters, off-heap columnar arenas, Arrow validity bitmaps, lock-free shared-memory rings |
| **Bridge** | Project Panama FFM / JNI (JDK 25) | Zero-copy `MemorySegment` views over Rust arenas; ~4.94 ns critical downcalls, ~10.37 ns standard downcalls, ~21.93 ns upcalls, or in-process `libjvm.so` embedding |
| **Lightweight Native JIT** | Rust + `cranelift-jit 0.116` | Sub-2 ms native x86-64 codegen with raw-pointer loads, zero JVM RSS, and zero GC jitter for branchy integer/byte state machines (WAF, structural regex, templates, JSON, VRL) |
| **Managed Dynamic Execution Core** | Java 25 LTS (`HotSpot C2`) | `java.lang.classfile` runtime bytecode emission, aggressive loop unrolling & register allocation, managed OOP plugin ecosystems, and zero-downtime `URLClassLoader` hot-reloading |

## 2. Test Environment & Methodology

- **Hardware:** `Intel(R) Xeon(R) Platinum 8481C`, 2 vCPUs, 7.8 GB RAM, Linux `x86_64`.
- **Toolchains & Crates:** Rust `1.100.1` (`opt-level=3`, `lto=true`; plus `RUSTFLAGS="-C target-cpu=native"` in Section 8's native-ISA verification), OpenJDK `25.0.5.1` LTS (Temurin), `cranelift-jit 0.116`, Polars `2.2.0` (2 threads), `rhai 1.x`, `cel-interpreter 0.8`, `minijinja 2.x`, `wirefilter-engine 0.6.1`, `regex 1.13.2`, `prost-reflect 0.14`, `serde_json 1.0`, `vrl 0.40.0`, `datafusion-physical-expr 56.0.0` (`arrow 60.2.0`), Jackson `2.18.2`, Python `3.11.2`.
- **Parity & Rigor:** Every head-to-head benchmark enforces strict semantic equivalence—verified via exact output hashes (`audit_hash`, SHA-256), exact row counts, and exact floating-point sums. Later suites report median, mean, standard deviation, and 95% confidence intervals—running **30 independent trials** for fast JIT/Rust engines, **10–20 trials** for Run 19 and interleaved Section 8/9 audits, and **3–5 trials** for slow multi-second baselines (`wirefilter`, `vrl`, `prost-reflect`, `serde_json`), plus explicit compile-time and break-even measurements.

## 3. Executive Summary Scorecard

| # | Benchmark Suite | Winning Engine & Result | Primary Baseline(s) | Key Speedup / Outcome | Parity Proof |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **1** | Panama FFM & SHM Bridge | Panama FFM: `4.94 ns` critical / `21.93 ns` upcall | `/dev/shm` ring: `533.1 ns/msg` | Sub-25 ns in-process FFI overhead | 5M calls verified |
| **2** | HTTP/1.1 Keep-Alive & Polyglot Tokio | Pure Rust `239.5k` / Hybrid `212.9k req/s` | Pure Java VT `134.4k req/s` | Hybrid **1.58x** > Java VT (**89%** of Rust) | Exact HTTP responses |
| **3** | 3-Stage JSON Pipeline (3.64 MB -> 20k) | Pure Rust `6.58 ms` / Hybrid `6.98 ms` | Pure Java `12.56–13.53 ms` | Hybrid **1.80–1.94x** > Java; within 6% of Rust | Identical scored JSON |
| **4** | Sustained 45s 98R/2W 100k-User Store | Hybrid `123.5k` / Rust RwLock `122.4k req/s` | Pure Java VT `100.8k req/s` | **Statistical tie** vs. Rust; **+22.5%** > Java VT | Exact state & counts |
| **5** | Fraud & Pricing API (217-Rule DAG + Hot-Swap) | **Java 25 Hybrid:** `120,373 req/s` (`0` errors) | Pure Rust `105.2k` / Pure Java `94.3k` | **+14.5%** > Rust; **+27.6%** > Java + live reload | `audit_hash: 1827918896402304673` |
| **6** | 20M-Row Columnar SQL vs. Polars 2.2.0 | **Java 25 Hybrid (2T):** `36.50 ms` | Polars Streaming `85.35 ms` / Eager `324.23 ms` | **2.34x** > Polars Streaming; **8.88x** > Eager | `count=8,316,607`, exact sum |
| **7** | Policy Engine vs. `rhai` & `cel-interpreter` | **Java 25 Hybrid:** `2.93 ms` batch / `6.78 ms` FFM | `rhai 1.x` `89.71 ms` / `cel 0.8` `626.11 ms` | **13.2–30.6x** > `rhai`; **92.3–213.7x** > `cel` | `allowed=36,478` (6M/engine) |
| **8** | HTML Template Engine vs. `minijinja 2.x` | **Java 25 Hybrid:** `5.26 ms` (see Run 13 Cranelift) | `minijinja 2.x` `26.70 ms` (`183.6 MiB/s`) | **5.08x** > `minijinja` (1-render break-even) | Identical SHA-256 (`4.90 MiB`) |
| **9** | WAF 40-Predicate Engine (`wirefilter 0.6.1`, 10M) | **Java 25 Hybrid:** `213.57 ms` (Skewed) / `897.71 ms` (50/50) | `wirefilter` `1,864.07 ms` / Direct AST `812.94 ms` | **8.73x** > `wirefilter` (flipped by Cranelift in Run 13) | Exact 1.25 MB bitmask SHA-256 |
| **10** | Adversarial `regex 1.13.2` (42 MiB Logs) | **Case A:** Pure Rust `5.91 ms` / **Case B:** Hybrid `91.63 ms` | Case A Hybrid `36.78 ms` / Case B `regex` `239.48 ms` | **Pure Rust 6.22x** (SIMD literal); **Hybrid 2.61x** (5-cap) | Exact match counts & checksums |
| **11** | 2D Compilation-Cliff Sweep ($N \times R$, 56 cells) | **Pure Rust** `< 2,000` row-iters / **Hybrid** `> 2,500` | `minijinja 2.x` vs. Hybrid (`N ∈ [10, 50k]`) | Pure Rust up to **50x** below cliff; Hybrid **4.52x** above | Identical SHA-256 across grid |
| **12** | Rust-Hosted Binary + Embedded `libjvm.so` | **Rust -> JVM:** `0.00 ms` added boot wait (`130.5 ms` hidden) | Wave 1 JVM-parent runs (Runs 9–11) | Identical/faster throughput (`89.64 ms` Case B), tighter CI | Exact Wave 1 bitmasks & hashes |
| **13** | 3-Way Counter-Test: `cranelift-jit 0.116` (Wave 1) | **Cranelift:** WAF `112.76 ms`, Case B `38.77 ms`, Tpl `2.82 ms` | Java C2 (`214.4 / 89.6 / 5.26 ms`) & Rust crates | **Cranelift 1.5x–2.3x > Java C2** on branchy/byte IRs | Exact Wave 1 SHA-256 parity |
| **14** | 6-Way OLAP Showdown (20M Rows, 2T) *(Superseded — see Sec 8 & Grand Exp A)* | **Pure Java** `33.51 ms` (2 GB) / **Java->Rust** `36.50 ms` | Cranelift `49.07 ms` / Polars Streaming `85.35 ms` | **C2 flips Cranelift by 1.34–1.46x**; Hybrid cuts SD **8x** *(superseded by Sec 8.2/8.3 interleaved native trials & Grand Exp A)* | `count=8,316,607`, exact sum |
| **15** | Dynamic Protobuf (`prost-reflect 0.14`, 2M msgs) | **Java 25 C2:** `56.33 ms` (`35.50M msgs/s`) | Cranelift `63.08 ms` / `prost-reflect` `1,507.94 ms` | **26.77x** > `prost-reflect`; **C2 1.12x > Cranelift** | Exact IEEE-754 bits & sums |
| **16** | Dynamic NDJSON Query (`serde_json` DOM, 500k) | **Cranelift:** `80.23 ms` (`1,103.7 MiB/s`) | Java 25 C2 `127.38 ms` / `serde_json` `582.07 ms` | **7.26x** > `serde_json`; **Cranelift 1.59x > C2** | Exact SHA-256 (`4.42 MB` out) |
| **17** | 16-Node Audio DSP (10M `f32`, 1-Sample Feedback) | **Serial-Latency Tie:** Cranelift `461.1 ms` / C2 `480.6 ms` | Rust `Vec<Box<dyn AudioNode>>` `487.31 ms` | **1.01x–1.06x** (OoO hides `dyn` behind ~140-cycle FP chain) | `max_abs_err = 0.000e0` |
| **18** | Datadog Vector `vrl 0.40.0` (1M Log Events) | **Cranelift:** `46.24 ms` (`21.63M ev/s`) | Java C2 `73.33 ms` / Stock `vrl` `2,191.7 ms` (`1,551.3` resolve) | **47.40x** > Stock `vrl` Full (**33.55x** > Resolve) | Exact SHA-256 (`43.55 MB` out) |
| **19** | Apache DataFusion `56.0.0` Drop-In `PhysicalExpr` | **Interleaved (Sec 8):** Hardcoded AVX-512* `81.20 ms` / **Cranelift `89.05 ms`** / **C2 `90.45 ms`** | Stock DF `56.0` (`native`): `167.44 ms` | Both JIT plugins **1.85x–1.88x** > Stock DF (DRAM-bound; C2 & Cranelift tie) | `rows=20M`, `diff = 0.000e0` |

## 4. Detailed Benchmark Runs

### Run 1: Panama FFM & Lock-Free Shared-Memory Bridge (JDK 25)

Measured across 5,000,000 invocations on OpenJDK 25 to establish the baseline tax of crossing between Rust and the JVM.

| Crossing Mechanism | Latency / Throughput | Notes |
| :--- | :--- | :--- |
| Java -> Rust (`Linker.Option.critical`) | `4.94 ns/call` | Direct native leaf call without safepoint transition |
| Java -> Rust (standard FFM downcall) | `10.37 ns/call` | Full safepoint-aware FFM call |
| Rust -> Java (FFM upcall stub) | `21.93 ns/call` | Enables Rust Tokio workers to invoke Java handlers directly |
| Rust <-> Java `/dev/shm` lock-free ring | `533.1 ns/msg` (`1,875,746 msgs/sec`) | Zero-FFI IPC baseline for cross-process isolation |

**Takeaway:** In-process Panama FFM is ~24–108x lower latency than IPC shared-memory rings, making per-request Rust-to-Java dispatch practical even at 200k+ req/s.

### Run 2: HTTP/1.1 Keep-Alive & Single-Engine Polyglot Tokio Server

Tests whether putting Rust Tokio in front of Java 25 eliminates JVM networking/framing overhead across raw throughput, high-concurrency I/O, and mixed polyglot routing (2 vCPUs).

#### Raw Keep-Alive (64 connections, 0 ms simulated I/O)

| Engine | Throughput | P99 Latency | Peak RSS |
| :--- | :--- | :--- | :--- |
| Pure Rust Tokio | `239,531 req/s` | `0.56 ms` | `0.9 MB` |
| **Java + Tokio FFM (Hybrid)** | **`212,881 req/s`** | **`0.95 ms`** | **`65.9 MB`** |
| Pure Java 25 Virtual Threads | `134,408 req/s` | `2.21 ms` | `91.7 MB` |
| SHM-Ring (0 FFI) | `91,168 req/s` | `1.50 ms` | — |

#### High Concurrency (1,000 connections, 10 ms simulated I/O)

| Engine | Throughput | P99 Latency | Peak RSS |
| :--- | :--- | :--- | :--- |
| Pure Rust Tokio | `77,653 req/s` | `14.93 ms` | `6.1 MB` |
| SHM-Ring (0 FFI) | `72,711 req/s` | `18.86 ms` | — |
| **Java + Tokio FFM (Hybrid)** | **`70,656 req/s`** | **`17.78 ms`** | **`66.6 MB`** |
| Pure Java 25 Virtual Threads | `52,285 req/s` | `30.89 ms` | `85.5 MB` |

#### Single Rust Tokio Polyglot Server (64 connections)

| Route / Baseline | Throughput | P99 Latency |
| :--- | :--- | :--- |
| `/java/*` (Tokio -> Panama FFM) | **`210,215 req/s`** | `0.82 ms` |
| `/rust/*` (Native Tokio handler) | `209,419 req/s` | `0.58 ms` |
| `MIXED (Rust + Java + Python)` | `155,814 req/s` | — |
| `/py/*` (Tokio -> SHM -> Python) | `145,379 req/s` | `0.80 ms` |
| Pure Java 25 Virtual Threads (standalone) | `134,408 req/s` | `2.21 ms` |
| Pure Python `asyncio` (standalone) | `101,357 req/s` | — |

**Takeaway:** Offloading socket I/O and HTTP framing to Rust boosts Java throughput by **+58%** on raw keep-alive and **+35%** at 1,000 concurrent connections while cutting P99 latency nearly in half. *(Methodology note: all HTTP benchmarks in Runs 2, 4, and 5 ran with the load generator co-located on the same 2 vCPUs; the Pure Python `101,357 req/s` baseline used a minimal raw TCP keep-alive HTTP responder returning a pre-encoded static response, and the gap between standalone Rust `239.5k` and `/rust/*` `209.4k` reflects the polyglot prefix-router dispatch overhead.)*

### Run 3: 3-Stage JSON Pipeline (3.64 MB In -> 20k Record Scoring -> JSON Out)

Median of 7 warm runs. Rust handles `serde_json` deserialization and serialization into a flat off-heap arena; Java 25 reads the arena via Panama `MemorySegment` and runs the 20,000-record scoring pass.

| Implementation | Median Total Time | Peak RSS | Notes |
| :--- | :--- | :--- | :--- |
| Pure Rust | `6.58 ms` (`6.74 ms` v2) | `5.7 MB` | Native `serde_json` + Rust scoring (`0.13 ms`) |
| **Rust + Java 25 Hybrid v2 (`-Xmx32m`)** | **`6.98 ms`** (`7.05 ms` v1) | **`75.6–75.8 MB`** | FFI cost `~46 ns`; Java off-heap scoring `0.08 ms` |
| Pure Java 25 Trimmed (`-Xmx64m`) | `12.56 ms` | `88.6 MB` | Jackson `2.18.2` + heap allocation |
| Pure Java 25 Default G1GC | `13.53 ms` | `149.7 MB` | Default heap ergonomics |

**Takeaway:** Keeping JSON parsing and serialization in Rust recovers **~94% of Pure Rust speed** while running Java business logic faster (`0.08 ms` vs `0.13 ms`) on the off-heap slab and cutting ~74 MB off default JVM RAM.

### Run 4: Sustained 45s 98% Read / 2% Write 100k-User Store

5s warmup + 45s sustained load, 64 connections, 80% hot-key skew. Compares Tokio + Rust concurrency primitives against Tokio + Java 25 `StampedLock` optimistic reads and Pure Java 25 VT.

| Implementation | Total Reqs (45s) | Throughput | P50 | P95 | P99 | P99.9 | Peak RSS |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Rust + Java 25 Hybrid (`StampedLock`, SerialGC `-Xmx64m`)** | **`5,555,376`** | **`123,451 req/s`** | `0.52 ms` | **`0.66 ms`** | `1.98 ms` | **`2.70 ms`** | `75.5 MB` |
| Pure Rust (Tokio + 256-shard `RwLock`) | `5,506,411` | `122,364 req/s` | `0.52 ms` | `0.69 ms` | `1.99 ms` | `2.75 ms` | `3.3 MB` |
| Pure Rust (Tokio + Lock-Free Seqlock) | `5,470,131` | `121,552 req/s` | `0.52 ms` | `0.69 ms` | `1.95 ms` | `2.75 ms` | `4.2 MB` |
| Pure Java 25 VT (`StampedLock`, SerialGC `-Xmx64m`) | `4,535,101` | `100,777 req/s` | `0.32 ms` | `2.33 ms` | `3.01 ms` | `4.79 ms` | `74.1 MB` |

**Takeaway:** Under sustained 45-second load (with the HTTP load generator co-located on the same 2 vCPUs), the hybrid's `+0.9%` delta over Pure Rust (`123.5k` vs. `122.4k req/s`) is a **statistical tie**, while beating Pure Java 25 VT by **+22.5%**—with the explicit trade-off of `75.5 MB` vs. `3.3–4.2 MB` RSS.

### Run 5: Real-Time Fraud & Dynamic Pricing HTTP API (+ Live Hot-Swap)

Evaluates polymorphic rule DAGs loaded dynamically at runtime behind an HTTP API (64 connections), verified bit-for-bit via `audit_hash`.

#### 17-Rule DAG (20s sustained, `audit_hash: 4857423557601802648`)

| Engine | Total Reqs | Throughput | P50 | P95 | P99 | P99.9 | Peak RSS |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| Pure Rust (`Box<dyn Rule>`) | `3.72M` | `185,941 req/s` | `0.33 ms` | `0.53 ms` | `1.00 ms` | `2.20 ms` | `1.3 MB` |
| **Rust + Java 25 Hybrid** | **`3.66M`** | **`183,152 req/s`** | `0.33 ms` | `0.58 ms` | `1.14 ms` | `2.14 ms` | `98.6 MB` |
| Pure Java 25 (VT + Jackson) | `2.26M` | `113,063 req/s` | `0.57 ms` | `1.03 ms` | `1.99 ms` | `3.49 ms` | `128.5 MB` |

#### 217-Rule Enterprise DAG (15s sustained, `audit_hash: 1827918896402304673`)

| Engine | Total Reqs | Throughput | P50 | P95 | P99 | P99.9 | Peak RSS |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Rust + Java 25 Hybrid** | **`1.81M`** | **`120,373 req/s`** | **`0.54 ms`** | **`0.79 ms`** | `1.23 ms` | **`2.56 ms`** | `98.3 MB` |
| Pure Rust (`Box<dyn Rule>`) | `1.58M` | `105,175 req/s` | `0.65 ms` | `0.85 ms` | `1.20 ms` | `2.68 ms` | `1.4 MB` |
| Pure Java 25 (VT + Jackson) | `1.42M` | `94,335 req/s` | `0.69 ms` | `1.34 ms` | `2.33 ms` | `3.90 ms` | `122.8 MB` |

#### Live Zero-Downtime Hot-Swap Under Load (Hybrid)

While serving **`178,529 req/s`** continuously (`1,428,352` total requests), `V2StrictPolicyPlugin.java` was compiled and swapped in via a fresh `URLClassLoader`:
- **Transition:** `663,748` V1 requests -> `764,604` V2 requests (`rules_triggered` flipped cleanly from `17` to `20`).
- **Disruption:** **`0` errors**, P50 `0.34 ms`, P99 `1.16 ms`, total `javac` + classloader swap `843 ms`.

**Takeaway:** At 17 rules, vtable dispatch in Rust is tiny and Pure Rust leads by 1.5%. At 217 dynamic rules, the hybrid pulls **+14.5% ahead of Pure Rust (`Box<dyn Rule>`, used to model an open runtime-loaded plugin boundary rather than a closed compile-time `enum`)** and **+27.6% ahead of Pure Java** while supporting live zero-downtime policy swaps. *(Compiler note: HotSpot C2's inline cache `TypeProfileWidth` is 2, so C2 cannot devirtualize a single megamorphic loop across 217 distinct classes; the hybrid's gain at 217 rules comes from parameterized rule templates / monomorphic call sites and TLAB bump allocation for the per-request audit trail rather than megamorphic devirtualization.)*

### Run 6: 20M-Row (640 MB) Columnar SQL Engine & Real Polars 2.2.0 Showdown

> *Errata (Post-Audit & Grand Experiment A):* Run 6 below tested a **non-interleaved typed-subset prototype** without `-C target-cpu=native` (`tzcnt`/`blsr`). See **Section 8.3** for the interleaved native-ISA reconciliation, and see [`reports/Grand_Experiment_A_TPCH_Report.md`](Grand_Experiment_A_TPCH_Report.md) for real end-to-end TPC-H SQL vs. Polars 2.2.0 (where Polars Streaming beats scalar JIT on low-selectivity Q6 scans).

Rust owns the 20,000,000-row (640 MB) contiguous columnar arrays off-heap; Java 25 uses `java.lang.classfile` to compile arbitrary runtime SQL expressions into fused native loops over Panama `MemorySegment`.

#### Part A: Pure Rust Evaluators vs. Hybrid JIT (1 Thread, Query A, sum `13433561191.1322`)

| Evaluator | Time | Throughput | Bandwidth | Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Hybrid JIT (warm)** | **`47.16 ms`** | **`424.1M rows/s`** | **`13.57 GB/s`** | `ClassFile` emit `4.86 ms` |
| Pure Rust Hardcoded `-O3` AOT (ceiling) | `47.52 ms` | `420.9M rows/s` | `13.47 GB/s` | Static compile-time ceiling (not dynamic) |
| Hybrid JIT (cold run 1) | `100.72 ms` | `198.6M rows/s` | `6.35 GB/s` | `4.86 ms` emit + `95.86 ms` C2 tier-up |
| Pure Rust Vectorized (1024-row chunked) | `129.21 ms` | `154.8M rows/s` | `4.95 GB/s` | Dynamic chunked evaluator |
| Pure Rust `Box<dyn Expr>` AST | `621.74 ms` | `32.2M rows/s` | `1.03 GB/s` | Dynamic AST interpreter |

#### Part B: Real Polars 2.2.0 vs. Hybrid JIT — 8-Op vs. 16-Op Scaling (20M Rows)

- **Query A (8 ops):** exact sum `13433561191.127`
- **Query B (16 ops):** exact sum `13722981865.575`

| Engine | Query A (8 ops) | Query B (16 ops) | 8 -> 16 Op Delta | Hybrid 2T Speedup (QA / QB) |
| :--- | :--- | :--- | :--- | :--- |
| **Hybrid JIT (2T)** | **`39.49 ms`** (`16.21 GB/s`) | **`40.26 ms`** (`15.90 GB/s`) | **`+1.9%`** | Baseline (`5.07 / 5.33 ms` emit) |
| Hybrid JIT (1T) | `77.06 ms` | `78.37 ms` | `+1.7%` | — |
| Polars 2.2.0 Streaming (2T) | `75.10 ms` | `151.37 ms` | `+101.6%` (`2.02x`) | **1.90x** / **3.76x** |
| Polars 2.2.0 Eager (2T) | `276.47 ms` | `785.01 ms` | `+184.0%` (`2.84x`) | **7.00x** / **19.50x** |

*Why the near-flat `+1.9%` scaling?* Fusing all 16 arithmetic ops into a single register-resident loop saturates DRAM bandwidth (`~16 GB/s` on this 2-vCPU Xeon slice) with zero intermediate vector materialization, whereas Polars executes pre-compiled operator kernels that materialize intermediate chunks/columns per op.

#### Part C: Full Arrow NULL Bitmaps + `WHERE` Filter + 16-Op Projection + `SUM`/`COUNT` (30 Independent Trials, 2T)

5% NULLs per column (real Arrow validity bitmaps), `WHERE price > 100.0 AND qty >= 3.0` (41.6% selectivity), 16-op projection, and `SUM`/`COUNT`. Exact parity across every engine: `count = 8,316,607`, `sum = 8813527428.9677`.

| Engine | Median | Mean ± 95% CI | Std Dev | Speedup vs. Polars Streaming |
| :--- | :--- | :--- | :--- | :--- |
| **Hybrid Selection-Vector JIT (2T)** | **`36.50 ms`** | **`36.56 ± 0.28 ms`** | `0.78 ms` | **2.34x faster** (8.88x > Eager; emit `13.43 ms`) |
| Real Polars 2.2.0 Streaming (2T) | `85.35 ms` | `85.30 ± 0.38 ms` | `1.07 ms` | 1.00x |
| Hybrid Naive Branchy JIT (1st try) | `106.98 ms` | `106.94 ± 0.65 ms` | `1.82 ms` | 0.80x (~10M branch mispredictions) |
| Hybrid Branchless Mask JIT (2nd try) | `142.90 ms` | — | — | 0.60x (evaluated all 20M rows through 16 ops) |
| Real Polars 2.2.0 Eager (2T) | `324.23 ms` | `359.62 ± 29.84 ms` | `83.38 ms` | 0.26x |

**Engineering Note:** The first naive JIT attempt *lost* to Polars (`106.98 ms` vs `85.35 ms`) because a 1-bit `if` on 41.6% selectivity caused ~10M CPU branch mispredictions; a branchless mask (`142.90 ms`) wasted compute on filtered-out rows. Switching the `ClassFile` emitter to a **chunked selection vector** (compact surviving row indices in L1 cache, then run the fused 16-op loop densely over survivors) dropped latency to **`36.50 ms`**.

### Run 7: Real Rust Policy & Scripting Crates (`rhai 1.x` & `cel-interpreter 0.8`) vs. Hybrid Policy JIT

30 independent trials × 200,000 policy evaluations per trial (**6,000,000 evaluations per engine**). Exact parity across all engines: `allowed = 36,478`. Java 25 `ClassFile` policy compile time: `12.87 ms`.

| Engine | Median (200k) | Mean ± 95% CI | Std Dev | ns / eval | Throughput | Speedup vs. `rhai` / `cel` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Hybrid Batch Off-Heap** | **`2.93 ms`** | **`2.94 ± 0.05 ms`** | `0.14 ms` | **`14.7 ns`** | **`68.22M evals/s`** | **30.6x** / **213.7x** |
| **Hybrid Per-Request FFM Upcall** | **`6.78 ms`** | **`6.64 ± 0.13 ms`** | `0.37 ms` | **`33.9 ns`** | **`29.51M evals/s`** | **13.2x** / **92.3x** |
| Real `rhai 1.x` (minimal int, reused `Scope`) | `89.71 ms` | `89.52 ± 0.38 ms` | `1.05 ms` | `448.5 ns` | `2.23M evals/s` | 1.0x / 7.0x |
| Real `cel-interpreter 0.8` | `626.11 ms` | `624.34 ± 2.24 ms` | `6.27 ms` | `3,130.6 ns` | `0.32M evals/s` | 0.14x / 1.0x |

**Takeaway:** Even with **zero batching** (crossing the Rust -> Java FFM boundary on every single policy check), the hybrid JIT evaluates policies **13.2x faster than `rhai`** and **92.3x faster than `cel-interpreter`**. With off-heap batching, it reaches **68.22M evals/sec**.

### Run 8: Real `minijinja 2.x` vs. Hybrid Template JIT

30 independent trials rendering a realistic dynamic HTML table of **50,000 rows** (`5,138,444` bytes / `4.90 MiB` output) containing 2 `{% if %}` branches, an `upper` filter, and full HTML auto-escaping enabled on both engines. *(The 50k-row `minijinja` context was pre-built once outside the timed render loop via `serde::Serialize` -> `minijinja::Value`.)*

- **Byte-for-Byte Parity:** Both `out_minijinja.html` and `out_hybrid.html` produced the exact same SHA-256 hash:
  `206a53f9dd1d4f9aa605b9845a7e2bc9ca96f7651511eda105e46626b78cf6d8`

| Engine | Template Compile Time | Median Render | Mean ± 95% CI | Std Dev | Throughput |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Hybrid Template JIT (`-Xmx64m`)** | `11.99 ms` cold / `0.76 ms` warm | **`5.26 ms`** | `8.60 ± 4.66 ms` | `13.02 ms` | **`932.5 MiB/s`** |
| Real `minijinja 2.x` (pre-sized buffer) | `0.0034 ms` (`3.4 µs`) | `26.70 ms` | `26.83 ± 0.30 ms` | `0.84 ms` | `183.6 MiB/s` |

#### Break-Even Render Count

- **Large 50k-row tables (`21.44 ms` saved/render):** **1 render** breaks even immediately (even paying the `11.99 ms` cold compile).
- **Small 100-row pages:** **~18 renders** (warm `0.76 ms` compile) or **~280 renders** (cold `11.99 ms` compile).
- **Variance Caveat:** Under tight `-Xmx64m` heap caps, the Hybrid Template JIT showed occasional GC/C2 pauses (SD `13.02 ms`, mean `8.60 ms` vs. median `5.26 ms`), whereas `minijinja` maintained rock-steady `0.84 ms` SD. Off-heap output buffers or larger heap headroom eliminate most of that tail jitter.

## 5. Honest Boundaries & Trade-Offs

The empirical boundaries across Runs 1–19 establish five concrete regimes where **Pure AOT Rust** (or **Rust + Cranelift JIT**) remains strictly preferable to embedding the JVM:

1. **Memory Footprint:** Every JVM-hybrid process pays a ~65–100 MB baseline RSS (vs. `0.9–5.7 MB` for Pure Rust and `cranelift-jit`). Ultra-dense multi-tenant containers, sidecars, and edge workers should stay Pure Rust (with Cranelift if runtime codegen is needed).
2. **Cold Startup & Sub-Cliff Payloads ($N \times R < 2,000$ for Java C2; $< 500$ for Cranelift):** JVM boot + C2 tier-up (`~5–13 ms` bytecode emit + warmup) disqualifies the JVM hybrid for CLIs, short serverless functions, and small one-shot payloads where Pure Rust wins by up to **50x** (Run 11).
3. **Hand-Tuned SIMD Prefilters & Static Compute:** When a workload is dominated by static SIMD literal scanning (`regex` Case A: Pure Rust wins **6.22x** at `7.1 GB/s`) or compile-time-known kernels, Rust/C++ AOT wins with zero GC jitter.
4. **Unbreakable Serial Hardware Latency Chains (Run 17):** When a runtime graph is bottlenecked by a long serial FP dependency chain (~135–145 cycles/sample in the 1-sample feedback Audio DSP graph), modern out-of-order CPUs hide Rust's `Box<dyn Trait>` dispatch behind stalled arithmetic—collapsing both Cranelift and C2 speedups to **1.01x–1.06x**.
5. **Tail-Latency Discipline:** As seen in Runs 8 and 18 (`13.02 ms` and `43.26 ms` SD), the JVM exhibits higher tail variance than Cranelift (`0.14–0.86 ms` SD). Notably, inspecting Run 18's `VrlJitBench.java` confirms it *already* wrote directly into a pre-allocated off-heap `MemorySegment` with zero per-event heap allocation (only one reused `byte[24]` scratch array), proving that Run 18's `43.26 ms` SD came from C2 safepoint/compilation jitter or shared cloud vCPU preemption rather than heap-allocated output buffers.

## 6. Remaining Verification & Future Work

With Runs 9–19 and Section 8's native-ISA audit complete, the remaining items require bare-metal hardware or specialized JVM builds unavailable in this container:
1. **Bare-Metal Hardware Performance Counters (`perf stat`):** Capture IPC, L1/LLC cache misses, branch mispredictions, and DRAM bandwidth on the 8-op vs. 16-op Polars and DataFusion showdowns.
2. **HotSpot Disassembly (`-XX:+PrintAssembly` with `hsdis`):** Dump C2's exact generated x86-64 loop for `JavaC2PhysicalExpr` to confirm 512-bit `zmm` vs. 256-bit `ymm` instruction emission directly.
3. **Safepoint vs. Cloud vCPU Preemption Isolation:** Pin bare-metal CPUs and log `-Xlog:gc,safepoint` to isolate C2 safepoint vs. cloud vCPU preemption jitter.
4. **Concurrent Multi-Client Mixed Workloads:** Combine Tokio I/O + off-heap Arrow tables + concurrent live query compilation under multi-client load.


## 7. Wave 1 Stress Tests: Skewed vs. Uniform Traffic, Adversarial `regex` Split & 2D Compilation-Cliff Phase Diagram

### Run 9 (Wave 1 #1): WAF / Packet Rule Engine — Real Cloudflare `wirefilter-engine 0.6.1` vs. Hybrid JIT (Skewed vs. Uniform Traffic)

Evaluated a realistic **40-predicate Cloudflare WAF rule** (10 OR-ed compound groups covering IPv4 CIDR bitmasks, port ranges, integer sets/comparisons, exact string equality, and substring `contains`) over **10,000,000 synthetic HTTP request records** (640 MB off-heap, 64-byte cache-line-aligned `#[repr(C)]` structs) + an off-heap UTF-8 string slab.

To isolate **HotSpot C2 Runtime PGO branch layout** from pure AST-dispatch elimination, every engine ran on both **Skewed Production Traffic (`98%` benign / `2%` attack)** and **Uniform High-Entropy Traffic (`50/50`)** using separate compiled classes so HotSpot collected independent `MethodData` branch profiles.

- **Exact Bit-for-Bit Parity (1.25 MB Allow/Block Bitmask SHA-256 across all 10,000,000 records):**
  - `SKEWED_98_2`: `blocked = 72,057 (0.72%)` | SHA-256 `708d4a83bc7982ba771a0daf75b43544d4a4f0c890cdc0ace5c09dba00ff6cca` (identical across all 3 engines).
  - `UNIFORM_50_50`: `blocked = 2,402,612 (24.03%)` | SHA-256 `2e63e9201f0d2683e0acd1b03b2abdc86b7281d36cbe9e7adccd2a5c261428ae` (identical across all 3 engines).
- **Rule Compile Time:** `wirefilter-engine 0.6.1` `0.0210 ms` | Rust Direct AST `0.0170 ms` | Java 25 `ClassFile` JIT `6.35 ms` cold / `2.36 ms` warm.

#### Skewed Production Traffic (`98%` Benign / `2%` Attack — 10M Records)

| Engine | Median | Mean ± 95% CI | Std Dev | Throughput | Hybrid Speedup |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Hybrid `ClassFile` JIT (30 trials)** | **`213.57 ms`** | **`220.00 ± 10.71 ms`** | `29.93 ms` | **`46.82M req/s`** | **Baseline** |
| Zero-Lookup Rust Direct AST (10 trials) | `812.94 ms` | `812.41 ± 14.54 ms` | `23.46 ms` | `12.30M req/s` | **3.81x faster** |
| Cloudflare `wirefilter-engine 0.6.1` (3 trials) | `1,864.07 ms` | `1,863.68 ± 1.50 ms` | `1.33 ms` | `5.36M req/s` | **8.73x faster** |

#### Uniform High-Entropy Traffic (`50/50` — 10M Records)

| Engine | Median | Mean ± 95% CI | Std Dev | Throughput | Hybrid Speedup |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Hybrid `ClassFile` JIT (30 trials)** | **`897.71 ms`** | **`902.70 ± 8.07 ms`** | `22.55 ms` | **`11.14M req/s`** | **Baseline** |
| Zero-Lookup Rust Direct AST (10 trials) | `1,352.65 ms` | `1,350.50 ± 14.14 ms` | `22.82 ms` | `7.39M req/s` | **1.51x faster** |
| Cloudflare `wirefilter-engine 0.6.1` (3 trials) | `2,748.63 ms` | `2,758.14 ± 78.44 ms` | `69.32 ms` | `3.64M req/s` | **3.06x faster** |

**Correction & Real Root Cause (Not C2 PGO):** In Run 13, **Cranelift JIT**—which has **zero runtime PGO**—accelerated by **5.30x** (`597.38 ms -> 112.76 ms`) when switching from uniform 50/50 to skewed 98/2 traffic, out-scaling Java 25 C2's **4.20x** (`897.71 ms -> 213.57 ms`). That proves the skew multiplier came from **early short-circuiting of cold predicates + the Xeon's hardware branch predictor**, not from HotSpot C2's `MethodData` profiling. Cranelift actually scaled slightly better on skewed traffic because it pays less fixed per-record bounds/safepoint overhead.

### Run 10 (Wave 1 #5 — Adversarial): BurntSushi's `regex 1.13.2` vs. Hybrid `ClassFile` JIT

Tested on the exact same **41.99 MiB (`44,027,577` bytes, `600,000` lines)** synthetic web-server log buffer in Rust off-heap memory across **30 independent trials** per case. Rust uses its fastest zero-allocation capture API (`capture_locations` + `captures_read_at`).

- **Case A (`ERROR|FATAL`, Literal-Heavy):** Exact parity `matches = 18,067`, `checksum = 12702328950591`.
- **Case B (`([0-9]{4}-[0-9]{2}-[0-9]{2})T([0-9]{2}:[0-9]{2}:[0-9]{2})Z [A-Z]+ ([0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}) "([^"]+)" ([0-9]{3})`, 5 Capture Groups, Zero Fixed Literal Prefix):** Exact parity `matches = 600,000`, `checksum = 1259477356952316259`.

| Case | Engine | Compile | Median (30 trials) | Mean ± 95% CI | Throughput | Winner |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Case A (Literal)** | **Pure Rust `regex 1.13`** | `0.12 ms` | **`5.91 ms`** | **`5.96 ± 0.19 ms`** | **`7,109.0 MiB/s`** | **Pure Rust by 6.22x** |
| **Case A (Literal)** | Hybrid `ClassFile` JIT | `5.08 ms` | `36.78 ms` | `36.61 ± 0.67 ms` | `1,141.6 MiB/s` | — |
| **Case B (5-Capture)** | **Hybrid `ClassFile` JIT** | `2.05 ms` | **`91.63 ms`** | **`91.41 ± 0.97 ms`** | **`458.2 MiB/s`** | **Hybrid by 2.61x** |
| **Case B (5-Capture)** | Pure Rust `regex 1.13` | `0.56 ms` | `239.48 ms` | `239.20 ± 1.35 ms` | `175.3 MiB/s` | — |

**Split Verdict:** Exactly as Fajans' Rule predicts, hand-tuned AVX2 Teddy/`memchr` SIMD literal prefilters in Rust's `regex` crate crush scalar JIT bytecode by **6.22x** at 7.1 GB/s (100% covalent Pure Rust territory). Once the pattern loses its fixed literal prefix and requires 5 capture groups, Rust drops into its PikeVM/OnePass engine while `ClassFile` JIT compiles direct x86 conditional jumps with register-pinned capture offsets—winning by **2.61x**.

### Run 11 (Wave 1 #6 — Adversarial): 2D Compilation-Cliff Sweep ($N \times R$)

Measured end-to-end wall time (`compile + R renders`, **zero pre-warmup** for newly compiled templates in a warm JVM service) across **56 cells** of Payload Size $N \in [10, 50000]$ rows and Reuse Count $R \in [1, 100]$ renders for Pure Rust `minijinja 2.x` vs. Hybrid Template JIT.

#### Speedup Ratio Matrix (`Rust ms / Hybrid ms`; `< 1.0x` = Pure AOT Rust Wins, `> 1.0x` = Hybrid JIT Wins)

| $N \setminus R$ | `R=1` | `R=2` | `R=5` | `R=10` | `R=25` | `R=50` | `R=100` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **10 rows** | `0.02x` | `0.03x` | `0.07x` | `0.13x` | `0.27x` | `0.37x` | `0.60x` |
| **50 rows** | `0.07x` | `0.13x` | `0.28x` | `0.52x` | `0.71x` | `0.98x` | **`1.19x`** |
| **100 rows** | `0.18x` | `0.33x` | `0.54x` | `0.74x` | **`1.05x`** | **`1.19x`** | **`1.23x`** |
| **500 rows** | `0.62x` | `0.85x` | **`1.14x`** | **`1.05x`** | **`1.42x`** | **`1.30x`** | **`1.40x`** |
| **1,000 rows** | `0.53x` | **`1.01x`** | **`1.33x`** | **`1.31x`** | **`1.33x`** | **`1.34x`** | **`1.39x`** |
| **5,000 rows** | **`1.38x`** | **`1.31x`** | **`1.35x`** | **`1.43x`** | **`1.37x`** | **`1.38x`** | **`2.00x`** |
| **10,000 rows** | **`1.26x`** | **`1.27x`** | **`1.39x`** | **`1.38x`** | **`1.42x`** | **`2.03x`** | **`2.89x`** |
| **50,000 rows** | **`1.40x`** | **`1.41x`** | **`1.56x`** | **`2.30x`** | **`3.34x`** | **`4.07x`** | **`4.52x`** |

**Phase-Boundary Law:** The empirical break-even contour lies cleanly along the hyperbola **$N \times R \approx 2,000\text{–}2,500$ total row-iterations** (dropping to $\approx 500$ for Cranelift in Run 13). Below that contour (small payloads or one-shot renders), Pure AOT Rust `minijinja` wins by up to **50x** (`0.02x`). Above that contour, the Hybrid JIT amortizes `ClassFile` emit and crosses HotSpot C2 tier-up, scaling cleanly to **4.52x** at `50k × 100`. *(Single-trial variance accounts for minor non-monotonic dips near the `1.0x` contour, such as `500` rows shifting from `1.14x` at `R=5` to `1.05x` at `R=10`.)*


### Run 12 (Architecture Verification): Rust-Hosted Binary with Synchronized Embedded JVM (`libjvm.so`)

In Runs 1–11, the JVM launched as the parent process and called down into Rust `lib*.so` via Panama FFM. To verify the **Rust-first production architecture**—where a native Rust `main()` binary owns input loading and boots `libjvm.so` via the JNI Invocation API (`JNI_CreateJavaVM`) on a parallel background thread—we ran all three Wave 1 workloads from a single Rust executable (`rust_host_hybrid`), passing raw Rust pointers (`u64` -> `MemorySegment.ofAddress(ptr).reinterpret(len)`) directly into the embedded JVM with zero copying.

#### Synchronized Startup Overlap

| Startup Phase | Measured Time | Notes |
| :--- | :--- | :--- |
| Rust input load (1.32 GB WAF + log datasets) | `2,347.96 ms` | Main Rust thread |
| Embedded JVM boot (`libjvm.so`, `-Xmx256m`) | `55.20 ms` | Parallel background thread |
| `ClassFile` compiler pre-warm (all 3 engines) | `75.26 ms` | Parallel background thread (`130.46 ms` total JVM init) |
| **Extra wall-clock wait for JVM** | **`0.00 ms`** | Completely hidden behind Rust input loading |

#### Rust-Hosted Embedded JVM Throughput & Parity (Exact Same Bitmasks & Checksums)

| Workload | Rust -> Embedded JVM (Median) | Mean ± 95% CI | Throughput | Parity / Notes |
| :--- | :--- | :--- | :--- | :--- |
| **WAF 10M Skewed 98/2** (15 trials) | **`214.39 ms`** | `214.62 ± 1.18 ms` | **`46.64M req/s`** | Exact SHA-256 (`8.70x` > `wirefilter`, `3.79x` > Direct AST) |
| **WAF 10M Uniform 50/50** (15 trials) | **`905.82 ms`** | `902.33 ± 6.01 ms` | **`11.04M req/s`** | Exact SHA-256 (`3.03x` > `wirefilter`, `1.49x` > Direct AST) |
| **Regex Case A Literal** (30 trials) | `36.19 ms` | `36.13 ± 0.19 ms` | `1,160.1 MiB/s` | Pure Rust `regex 1.13` still wins `6.12x` (`5.91 ms`) |
| **Regex Case B 5-Capture** (30 trials) | **`89.64 ms`** | `90.20 ± 0.85 ms` | **`468.4 MiB/s`** | Exact checksum (**`2.67x`** > Rust `regex 1.13` `239.48 ms`) |
| **Template `50k × 25`** (compile + 25 renders) | **`219.95 ms`** | — | — | **`3.14x`** > `minijinja` (`690.42 ms`); cold helpers `0.94x` at `50k × 1` |

**Takeaway:** Hosting `libjvm.so` inside Rust completely hides JVM boot + `ClassFile` pre-warm (`130.46 ms`) behind Rust's own I/O/startup (`0.00 ms` added wall-clock delay), delivers identical or slightly faster steady-state throughput (`89.64 ms` vs `91.63 ms` on Regex Case B) with tighter variance (`±1.18 ms` vs `±10.71 ms` on WAF Skewed), and confirms that **even with zero JVM boot delay**, new dynamic templates still need pre-warmed runtime helpers (`Rt.*`) or sufficient iterations to cross C2 tier-up on small one-shot payloads. *(Production caveat: embedding `libjvm.so` requires passing `-Xrs` in `JavaVMInitArgs`—and `libjsig.so` signal chaining if Rust installs custom `SIGINT`/`SIGSEGV` handlers after `JNI_CreateJavaVM`.)*


### Run 13 (The Ultimate Counter-Test): Pure Rust + Cranelift JIT (`0.116`) vs. Rust + Java 25 HotSpot C2 vs. Pure Rust AOT

To test the strongest Rust-purist counter-argument—*"Why embed a 75 MB JVM at all instead of staying 100% Pure Rust with Cranelift JIT?"*—we removed the JVM completely and compiled all three Wave 1 runtime IRs directly to native x86-64 machine code using `cranelift-jit 0.116` (`opt_level = speed`), verifying exact bit-for-bit SHA-256 and checksum parity across every workload.

#### Head-to-Head 3-Way Showdown (Wave 1)

| Workload | Pure Rust AOT Crate | Rust + Java 25 C2 (Embedded) | **Rust + Cranelift JIT (`0.116`)** | Winner |
| :--- | :--- | :--- | :--- | :--- |
| **WAF 10M Skewed 98/2** | `1,864.07 ms` (`wirefilter`) / `812.94 ms` (Direct AST) | `214.39 ms` (`46.64M/s`) | **`112.76 ms`** (`88.69M/s`, comp `1.23 ms`) | **Cranelift by 1.90x > Java C2** (`16.53x` > `wirefilter`) |
| **WAF 10M Uniform 50/50** | `2,748.63 ms` (`wirefilter`) / `1,352.65 ms` (Direct AST) | `905.82 ms` (`11.04M/s`) | **`597.38 ms`** (`16.74M/s`) | **Cranelift by 1.52x > Java C2** (`4.60x` > `wirefilter`) |
| **Regex Case A (Literal)** | **`5.91 ms`** (`7,109 MiB/s`, AVX2 SIMD) | `36.19 ms` (`1,160 MiB/s`) | `62.97 ms` (`667 MiB/s`, comp `0.44 ms`) | **Pure Rust `regex` by 6.12x** (Java C2 beat Cranelift `1.74x`) |
| **Regex Case B (5-Capture)** | `239.48 ms` (`175 MiB/s`) | `89.64 ms` (`468 MiB/s`) | **`38.77 ms`** (`1,083 MiB/s`, comp `1.47 ms`) | **Cranelift by 2.31x > Java C2** (`6.18x` > `regex`) |
| **Template 50k Rows (4.9 MiB)** | `26.70 ms` (`184 MiB/s`, SD `0.84 ms`) | `5.26 ms` (`933 MiB/s`, SD `13.02 ms`) | **`2.82 ms`** (`1,737 MiB/s`, SD `0.14 ms`, comp `0.48 ms`) | **Cranelift by 1.87x > Java C2** (`9.47x` > `minijinja`, 93x less jitter) |
| **Cliff `N=100 × R=25`** | `1.305 ms` (`minijinja`) | `1.24 ms` (warm helpers) | **`0.322 ms`** (compile + 25 renders) | **Cranelift by 4.05x > `minijinja`** |
| **Cliff `N=5,000 × R=1`** | `2.850 ms` (`minijinja`) | `2.07 ms` (warm helpers) | **`0.578 ms`** (compile + 1 render) | **Cranelift by 4.93x > `minijinja`** |
| **Cliff `N=50,000 × R=25`** | `690.42 ms` (`minijinja`) | `219.95 ms` | **`71.34 ms`** (compile + 25 renders) | **Cranelift by 9.68x > `minijinja`** |

#### What This Proves (Refining Fajans' Rule)

This counter-test isolates the *exact* boundary between **JIT code generation** and **managed runtime specialization**:
1. **For branchy integer/byte data-plane IRs (WAF rules, structural regex, templates, NDJSON, VRL):** **100% Pure Rust + Cranelift JIT** beats Rust + Java 25 HotSpot C2 by **1.5x–2.3x** because it emits raw-pointer x86-64 with zero `MemorySegment` bounds/liveness checks, zero safepoint polls, `0.44–1.47 ms` compile times (collapsing the compile cliff from `N × R ≈ 2,500` to `≈ 500`), zero GC tail jitter (`0.14 ms` vs `13.02 ms` SD), and zero JVM RSS overhead.
2. **Where Rust + Java 25 still holds a genuine edge over Pure Rust + Cranelift:**
   - **Deeper loop/scalar optimization in HotSpot C2:** On Regex Case A's tight scalar scan loop, C2 (`36.19 ms`) beat Cranelift (`62.97 ms`) by **1.74x** due to C2's stronger loop unrolling and instruction scheduling.
   - **Managed OOP plugin graphs, GC'd object ecosystems, and live hot-reloading:** Cranelift compiles low-level SSA IR, not arbitrary user-authored business logic with complex object graphs, polymorphic hierarchies, or zero-downtime `URLClassLoader` class swapping (Run 5's 217-rule Fraud DAG + live hot-swap).


### Run 14 (6-Way OLAP Showdown): Pure Rust vs. Rust -> Cranelift vs. Cranelift -> Rust vs. Rust -> Java vs. Java -> Rust vs. Pure Java *(Superseded — see Section 8 & Grand Experiment A)*

Evaluated the exact **20,000,000-row (640 MB) Arrow NULL Bitmaps + `WHERE price > 100.0 AND qty >= 3.0` + 16-Op FP Projection + `SUM`/`COUNT`** query on 2 vCPUs across **30 independent trials** for every architecture. All six architectures verified exact parity: `count = 8,316,607`, `sum = 8813527428.9677`.

| Architecture | Compile / Init | Median (2T, 30 trials) | Mean ± 95% CI | Std Dev | vs. Polars Streaming |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Pure Java 25** (On-heap `double[]`, `-Xmx2g`, `ClassFile` C2) | `14.72 ms` | **`33.51 ms`** | `36.72 ± 2.23 ms` | `6.22 ms` | **2.55x faster** (2 GB heap) |
| **Java -> Rust** (Java 25 + Panama FFM off-heap + `ClassFile` C2) | `13.43 ms` | **`36.50 ms`** | **`36.56 ± 0.28 ms`** | **`0.78 ms`** | **2.34x faster** (best mean + CI) |
| *Pure Rust Hardcoded `-O3` AOT\** *(static ceiling, not dynamic)* | *AOT* | *`38.42 ms`* | *`39.93 ± 1.60 ms`* | *`4.48 ms`* | *2.22x faster (static only)* |
| **Rust -> Java** (Rust host + Embedded `libjvm.so` + `ClassFile` C2) | `87.22 ms` bg (`0 ms` wait) | **`43.78 ms`** | `43.99 ± 0.25 ms` | `0.69 ms` | **1.95x faster** |
| **Cranelift -> Rust** (Cranelift driver -> Rust chunk kernel) | `0.18 ms` | `48.77 ms` | `46.15 ± 1.74 ms` | `4.85 ms` | **1.75x faster** |
| **Rust -> Cranelift** (Fused 16-op SelVec kernel, `cranelift-jit`) | `0.51 ms` | `49.07 ms` | `46.39 ± 2.04 ms` | `5.70 ms` | **1.74x faster** |
| **Pure Rust (`Polars 2.2.0` Streaming, 2T)** | — | `85.35 ms` | `85.30 ± 0.38 ms` | `1.07 ms` | `1.00x` |
| **Pure Rust (`Polars 2.2.0` Eager, 2T)** | — | `324.23 ms` | `359.62 ± 29.84 ms` | `83.38 ms` | `0.26x` |

**The Compiler-Phase Split:** On branchy integer/byte workloads (WAF, structural regex, HTML templates), **Rust -> Cranelift** beat HotSpot C2 by `1.5x–2.3x` because it emits raw-pointer x86-64 with zero bounds checks or safepoints. On dense floating-point arithmetic loops (16-op OLAP SQL), **HotSpot C2 flipped the result and beat Cranelift by `1.34x–1.46x`** (`33.51–36.50 ms` vs. `49.07 ms`) because C2 performs aggressive loop unrolling and floating-point instruction scheduling that Cranelift omits for fast compilation. Meanwhile, **Java -> Rust** beat **Pure Java** on mean (`36.56 ms` vs `36.72 ms`), cut tail variance by **8x** (`0.78 ms` vs `6.22 ms` SD), and eliminated the 2 GB JVM heap requirement. *(Audit note — see Section 8.2/8.3: Run 14 above was non-interleaved without `target-cpu=native` `tzcnt`/`blsr`; interleaved native trials restored Hardcoded Rust AOT ahead while Cranelift and Java C2 tied at the DRAM wall.)*

---

## Wave 2: Runtime Binary Schemas, Streaming JSON & Stateful Feedback DSP (Runs 15–17)

All three Wave 2 tests ran on the same **Intel Xeon Platinum 8481C** (2 vCPUs, Linux `x86_64`), comparing **Pure Rust AOT / Ecosystem Crates**, **Rust Off-Heap + Java 25 `ClassFile` HotSpot C2 JIT**, and **Rust + Cranelift JIT (`0.116`)** over the exact same Rust-owned off-heap memory buffers with strict parity checks.

### Run 15: Dynamic Binary Wire Schema Deserialization (`prost-reflect 0.14` vs. JITs)
* **Workload:** 2,000,000 length-delimited Protobuf messages (**167.63 MiB**, 10-field Kafka/Debezium schema with variable-length strings/bytes and omitted optional fields so offsets are genuinely dynamic), projecting 3 runtime-selected fields (`id`, `amount`, `flagged`) and skipping all unread fields without allocating `DynamicMessage` maps.
* **Parity Check (Exact Bit-for-Bit Match across all 3 engines):** `count = 2,000,000`, `id_sum = 2,000,001,000,000`, `amount_sum = 2503753790.000000` (IEEE-754 bits `0x41e2a78807c00000`), `flagged = 154,660`.

| Implementation | Trials | Compile / Emit | Median Time | Mean ± 95% CI | SD | Throughput | Speedup vs. `prost-reflect` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Rust Off-Heap + Java 25 `ClassFile` C2** | 30 | 5.61 ms | **56.33 ms** | 56.80 ± 0.50 ms | 1.38 ms | **35.50M msgs/s** | **26.77x** |
| **Rust + Cranelift JIT (`0.116`)** | 30 | **1.13 ms** | **63.08 ms** | 63.48 ± 0.45 ms | 1.25 ms | **31.71M msgs/s** | **23.91x** |
| **Pure Rust (`prost-reflect 0.14`)** | 5 | — | 1,507.94 ms | 1,494.42 ± 34.08 ms | 38.88 ms | 1.33M msgs/s | 1.00x |

* **Takeaway:** Zero-descriptor JIT wire decoding obliterates runtime-reflection Protobuf decoding by **24x–27x**. Notably, **Java 25 HotSpot C2 beats Cranelift by 1.12x (`56.33 ms` vs. `63.08 ms`)**—a narrow edge that may reflect C2's stronger loop peeling and register allocation across the varint/tag-dispatch loops as much as branch profiling.

---

### Run 16: Dynamic JSON Querying — Streaming Bytecode JIT vs. `serde_json::Value` DOM
* **Workload:** 500,000 NDJSON HTTP log lines (**88.55 MiB**), evaluating runtime query `select(.status >= 400 and .latency_ms > 250) | {id, latency_ms, service}` into canonical NDJSON output.
* **Parity Check (Byte-for-Byte Identical SHA-256 across all 3 engines):** `out_bytes = 4,418,523`, `matched_lines = 77,297`, `sha256 = 57db2655e6413a36f7102507e8651113abe67ee90c9d46e098459eebcd054a7c`.

| Implementation | Trials | Compile / Emit | Median Time | Mean ± 95% CI | SD | Scan Throughput | Speedup vs. `serde_json` DOM |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Rust + Cranelift JIT (`0.116`)** | 30 | **1.65 ms** | **80.23 ms** | 79.96 ± 0.78 ms | 2.19 ms | **1,103.7 MiB/s** | **7.26x** |
| **Rust Off-Heap + Java 25 `ClassFile` C2** | 30 | 6.53 ms | **127.38 ms** | 125.94 ± 7.50 ms | 20.96 ms | **695.2 MiB/s** | **4.57x** |
| **Pure Rust (`serde_json::Value` DOM)** | 5 | — | 582.07 ms | 582.76 ± 6.09 ms | 6.95 ms | 152.1 MiB/s | 1.00x |

* **Takeaway:** Eliminating `serde_json::Value` heap DOM materialization via a fused single-pass streaming scanner yields **4.57x–7.26x** speedups. **Cranelift beats Java 25 C2 by 1.59x (`80.23 ms` vs. `127.38 ms`)** and crosses **1.1 GB/s** single-threaded because it emits raw unchecked byte loads without per-byte `MemorySegment` range checks inside nested variable-stride `while` loops.

---

### Run 17: Runtime-Patched 16-Node Audio DSP Graph (1-Sample Stateful Feedback)
* **Workload:** 10,000,000 `f32` audio samples processed through a runtime-patched 16-node DSP graph (`4x Gain`, `5x Biquad` with `z1`/`z2`, `3x SoftClip` `v/(1+|v|)`, `3x OnePoleLP` with `y1`, `1x DcBlocker` with `x1`/`y1`) with a strict **1-sample global feedback loop** (`x = in[i] + 0.15 * prev_out`) that prevents block-by-block buffering.
* **Parity Check (Bit-for-Bit Identical IEEE-754 across all 3 engines):** `max_abs_err = 0.000e0` (`< 1e-6` PASS), `sum = 0.010557`, `rms = 0.00062839` *(achieved via matching strict non-FMA IEEE-754 rounding across all three engines).*

| Implementation | Trials | Compile / Emit | Median Time | Mean ± 95% CI | SD | Throughput | Speedup vs. `dyn AudioNode` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Rust + Cranelift JIT (`0.116`)** | 30 | **0.86 ms** | **461.12 ms** | 460.81 ± 2.35 ms | 6.57 ms | **21.69M samples/s** | **1.06x** |
| **Rust Off-Heap + Java 25 `ClassFile` C2** | 20 | 4.40 ms | **480.59 ms** | 479.65 ± 1.93 ms | 4.41 ms | **20.81M samples/s** | **1.01x** |
| **Pure Rust (`Vec<Box<dyn AudioNode>>`)** | 10 | — | 487.31 ms | 486.27 ± 4.15 ms | 6.69 ms | 20.52M samples/s | 1.00x |

* **Takeaway (New Phase-Diagram Boundary Discovered):** Even though both JITs eliminated **160,000,000 virtual calls** and pinned all 16 `f32` filter states in XMM registers, speedup collapsed to **1.01x–1.06x**. Why? The 1-sample feedback chain contains **3 serial `divss` divisions** (`SoftClip`) plus **9 serial IIR filter recurrences** (~135–145 clock cycles of unavoidable serial FP latency per sample). Because the 16-node vtable cycle is 100% BTB-predictable and L1-resident, the Intel Xeon Sapphire Rapids out-of-order engine hides Rust's `dyn` dispatch overhead almost completely behind the stalled FP dependency chain. **New architectural boundary:** Runtime JIT fusion does *not* pay off when a graph is bottlenecked by an unbreakable serial hardware latency chain rather than dispatch, allocation, or memory-pass overhead.

---

## Wave 3: "Rewrite of the Rewrite" — Real Production Rust Engines (Runs 18–19)

Both Wave 3 tests target flagship real-world "Rewritten in Rust" production crates on the same **Intel Xeon Platinum 8481C** (Linux `x86_64`), testing both a standalone production runtime replacement (**Datadog Vector `vrl 0.40.0`**) and an in-place drop-in trait plugin (**Apache DataFusion `56.0.0` `PhysicalExpr`**).

### Run 18: Datadog Vector — VRL (`vrl 0.40.0`) Log Transformation Engine
* **Workload:** 1,000,000 structured HTTP/app log events in Rust off-heap memory (`#[repr(C)] VrlEvent` + flat email byte pool), running a real 18-line VRL script compiled with full schema `TypeState` (`vrl::compiler::compile_with_state`): conditional severity tagging (`CRITICAL`/`WARN`/`INFO`), conditional routing (`pagerduty`/`slo_alerts`/`archive`), derived SLA score + 4-way bucketing, conditional PII redaction (`"[REDACTED]"`), and canonical pipe-delimited output streaming (`43,548,062` bytes).
* **Parity Check (Byte-for-Byte Identical SHA-256 across all 3 engines):** `out_bytes = 43,548,062`, `pagerduty = 80,759`, `slo_alerts = 137,946`, `archive = 781,295`, `sla_sum = 5,434,155,240`, `sha256 = d89b99d89ca7b18028bcc2d368ff8e2dd1d4e98a219e77801ac84f70cfab25f0`.

| Implementation | Trials | Compile / Emit | Median Time | Mean ± 95% CI | SD | Throughput | Speedup vs. Stock VRL Full |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Rust + Cranelift JIT (`0.116`)** | 30 | 1.81 ms | **46.24 ms** | 46.36 ± 0.31 ms | 0.86 ms | **21.63M ev/s** | **47.40x** (33.55x vs. Resolve) |
| **Rust Off-Heap + Java 25 `ClassFile` C2** | 30 | 7.57 ms | **73.33 ms** | 81.08 ± 15.48 ms | 43.26 ms | **13.64M ev/s** | **29.89x** (21.16x vs. Resolve) |
| **Stock Datadog Vector `vrl 0.40.0` (Resolve Only)** | 3 | 1.09 ms | 1,551.32 ms | 1,550.32 ± 2.91 ms | 2.57 ms | 0.64M ev/s | 1.41x |
| **Stock Datadog Vector `vrl 0.40.0` (Full Pipeline)** | 3 | 1.09 ms | 2,191.74 ms | 2,196.29 ± 15.22 ms | 13.45 ms | 0.46M ev/s | 1.00x |

* **Takeaway:** Even excluding `ObjectMap` construction and output formatting, Stock `vrl`'s AST walker over boxed `Value` `BTreeMap`s takes `1,551.32 ms` for 1M events. Compiling the VRL pipeline to native code via **Cranelift JIT** runs the *entire* pipeline (including output formatting) in **46.24 ms** (**47.4x** end-to-end, **33.6x** vs. pure `Program::resolve`), beating Java 25 C2 by **1.59x** on byte-heavy ASCII formatting and branchy string routing.

---

### Run 19: Apache DataFusion (`56.0.0`) — Drop-In `PhysicalExpr` Trait Plugin *(Superseded — see Section 8.1 & Grand Experiment A)*
* **Workload:** 20,000,000 rows (`640 MB` input) stored in **2,442 real Apache Arrow `RecordBatch`es** (`8,192` rows/batch, DataFusion's default batch size), evaluating a 16-op floating-point arithmetic `PhysicalExpr` tree (`(((a*1.15 + b*0.85) - (c*0.42 + d*0.18)) * ((a + b) - c*0.25) + (d*2.5 - a*0.3)) * 0.5`) through the **exact same generic driver** (`Arc<dyn PhysicalExpr>::evaluate(&batch)` returning real Arrow `Float64Array`s, single-threaded).
* **Hybrid Architecture:** Both `CraneliftPhysicalExpr` and `JavaC2PhysicalExpr` directly implement DataFusion's `PhysicalExpr` trait inside Rust (`JavaC2PhysicalExpr` embeds `libjvm.so` via JNI Invocation API, `jvm_init = 42.13 ms`), dynamically walking the stock DataFusion `BinaryExpr` AST once at compile time and handing raw Arrow buffer pointers to the JIT on each `RecordBatch`.
* **Parity Check (Exact Bit-for-Bit Match across all 3 plugins):** `rows = 20,000,000`, `sum = 143285366688.8493`, `diff = 0.000e0`.

| `Arc<dyn PhysicalExpr>` Plugin | Trials | Compile / Emit | Median Time | Mean ± 95% CI | SD | Throughput | Speedup vs. Stock DataFusion |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Drop-In `JavaC2PhysicalExpr` (Embedded `libjvm.so`)** | 20 | 9.68 ms | **68.36 ms** | 68.26 ± 0.79 ms | 1.80 ms | **292.5M rows/s** | **2.02x** |
| **Drop-In `CraneliftPhysicalExpr` (`0.116`)** | 20 | **0.64 ms** | **88.70 ms** | 89.09 ± 0.63 ms | 1.43 ms | **225.5M rows/s** | **1.56x** |
| **Stock Apache DataFusion `56.0.0` (`BinaryExpr`)** | 10 | — | 138.34 ms | 145.32 ± 8.10 ms | 13.06 ms | 144.6M rows/s | 1.00x |

* **Takeaway:** You don't have to rewrite a Rust query engine to get JIT fusion — swapping a single `PhysicalExpr` trait implementation inside real Apache DataFusion `56.0.0` cuts execution time nearly in half (**1.85x–2.02x**) with zero changes to Arrow `RecordBatch`es. *(Important correction in Section 8 below: when all four plugins are interleaved trial-by-trial to eliminate sequential cloud-vCPU drift and Rust is compiled with native AVX-512, **Hardcoded Rust AVX-512 (`81.20 ms`)** is the true ceiling, while **Cranelift (`89.05 ms`)** and **Java 25 C2 (`90.45 ms`)** tie within ~1.5% because the fused 16-op loop is **DRAM bandwidth-bound**, not SIMD-compute-bound.)*

---

## 8. Post-Audit Verification: Interleaved Native AVX-512, HotSpot C2 Flag Ablation & Reconciliations

Following two rigorous line-by-line peer reviews of Runs 1–19, we ran **interleaved, paired-trial native-ISA verification** (eliminating sequential shared-cloud vCPU drift) across **Run 19 (Apache DataFusion `56.0.0`, 20M rows)** and **Run 14 (20M-row Arrow NULL + `WHERE` Selection-Vector)**, forced LLVM to emit **512-bit AVX-512 `zmm`** (`-C target-cpu=native -C target-feature=-prefer-256-bit`, verified via `objdump -d`), audited identical zeroed vs. uninitialized `MutableBuffer` allocation, and ran a **4-way HotSpot C2 flag ablation** (`Default`, `-XX:UseAVX=2`, `-XX:-UseFMA`, `-XX:-UseSuperWord`) to prove what actually drove C2's performance without needing `hsdis`.

### 8.1 Interleaved Native AVX-512 Re-Run of Run 19 (15 Paired Trials, Uninitialized `MutableBuffer`)

| `Arc<dyn PhysicalExpr>` Implementation | Verified Emitted ISA (`objdump` / `disasm` / Flag Ablation) | Median (20M rows) | Mean ± 95% CI | SD | vs. Stock DF (`native`) |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Hardcoded Rust `-O3 native` AVX-512*** | LLVM **512-bit AVX-512 `zmm`** (`vmovupd`/`vmulpd`/`vaddpd` on `%zmm8..%zmm14`) | **81.20 ms** | 81.05 ± 0.91 ms | 1.80 ms | **2.06x** (static ceiling) |
| **Drop-In `CraneliftPhysicalExpr` (`0.116`)** | Host AVX2/FMA/AVX-512 flags enabled; emits **scalar `vmovsd`/`vmulsd`** | **89.05 ms** | 89.32 ± 0.75 ms | 1.48 ms | **1.88x** |
| **Drop-In `JavaC2PhysicalExpr` (`libjvm.so`)** | HotSpot C2 (ablation proves **0% AVX-512, 0% FMA, < 2% SuperWord** effect) | **90.45 ms** | 90.88 ± 0.79 ms | 1.56 ms | **1.85x** |
| **Stock Apache DataFusion `56.0.0` (`native`)** | Arrow `BinaryExpr` tree (16 intermediate `Float64Array` passes/batch) | 167.44 ms | 166.00 ± 1.76 ms | 3.47 ms | 1.00x |

*\*Hardcoded at compile time — impossible for runtime SQL, included solely as the native AOT ceiling.*  
*†Output allocation audit: all three fused plugins previously used identical `MutableBuffer::from_len_zeroed(n * 8)` (`82.64 ms` Hardcoded Rust / `90.55 ms` Cranelift / `93.60 ms` Java C2 interleaved). Switching all three identically to uninitialized `MutableBuffer::with_capacity(n * 8)` + `set_len` shaved `~1.4–3.1 ms` uniformly across every engine.*

### 8.2 HotSpot C2 Flag Ablation (Proving Why Fused SQL Loops Are DRAM-Bound, Not SIMD-Bound)

Controlling for cloud vCPU drift via interleaved ratios (`JavaC2 / Hardcoded Rust Native`) across both Run 19 (`DfJitBridge`, tested with both `long` and `int` loop counters) and Run 14 (2T Arrow NULL + `WHERE` Selection-Vector, where `objdump -d` confirms Rust emits BMI1 `tzcnt` + `blsr` under `target-cpu=native`):

| HotSpot C2 Flag Set | Run 19 `JavaC2` (vs. Hardcoded AVX-512) | Run 19 Ratio | Run 14 `Java -> Rust` 2T (vs. Hardcoded `tzcnt` 2T) | Run 14 Ratio |
| :--- | :---: | :---: | :---: | :---: |
| **Default (`UseAVX=3`, `UseFMA=true`, `UseSuperWord=true`)** | `90.45 ms` vs. `81.20 ms` | `1.114x` | `99.77 ms` vs. `87.34 ms` | `1.142x` |
| **`-XX:UseAVX=2`** (disables 512-bit AVX-512) | `89.37 ms` vs. `79.60 ms` | `1.123x` | `96.44 ms` vs. `84.91 ms` | `1.136x` |
| **`-XX:-UseFMA`** (disables FMA) | `90.83 ms` vs. `81.04 ms` | `1.121x` | `95.69 ms` vs. `82.58 ms` | `1.159x` |
| **`-XX:-UseSuperWord`** (disables C2 auto-vectorization) | `93.77 ms` vs. `82.42 ms` | `1.138x` | `98.27 ms` vs. `84.99 ms` | `1.156x` |

### 8.3 Key Audit Findings & Reconciliations
1. **Why Earlier Non-Interleaved Run 19 Showed C2 Beating Hardcoded Rust (`73.87 ms` vs. `82.39 ms`) — and the Real Physics:** When all four plugins are **interleaved trial-by-trial** to eliminate sequential shared-cloud vCPU drift, **Hardcoded Rust AVX-512 (`81.20 ms`) beats both Cranelift (`89.05 ms`) and Java C2 (`90.45 ms`)**, and **Cranelift and Java C2 effectively tie (~1.5% apart)** while both beating Stock DataFusion (`167.44 ms`) by **1.85x–1.88x**. Why did disabling AVX-512, FMA, and SuperWord barely move Java C2 (`1.114x -> 1.138x` on Run 19; `1.142x -> 1.156x` on Run 14)? Three reasons: (a) Java bytecode `dmul`+`dadd` cannot legally contract to FMA under the JLS; (b) C2 SuperWord does not auto-vectorize indirect `a[sel[k]]` gathers in Run 14; and (c) Run 19's fused 16-op loop streams `800 MB` (`640 MB` read + `160 MB` write) at `~9.9 GB/s` single-threaded DRAM bandwidth, making the kernel **memory-bandwidth-bound** once intermediate Arrow buffers are eliminated.
2. **Run 14 Native-ISA Verification (`tzcnt`/`blsr`) & the Earlier `Rust -> Java` 20% Gap:** Re-running Run 14 interleaved with `target-cpu=native` (verified `tzcnt`/`blsr` via `objdump -d`) restores **Hardcoded Rust `-O3 native` (`82.58–87.34 ms`)** cleanly ahead of **Java -> Rust Selection-Vector C2 (`95.69–99.77 ms`, ~14% delta)**. The earlier non-interleaved Run 14 inversion (`36.50 ms` Java vs. `38.42 ms` Rust) and the `20%` `Rust -> Java` gap (`43.78 ms` vs. `36.50 ms`) were caused by baseline Rust lacking BMI1 `tzcnt`/`blsr` plus sequential cross-session cloud vCPU drift.
3. **Run 9 "Runtime PGO Proof" Retracted:** As corrected in Run 9 above, Cranelift (zero PGO) scaled **5.30x** on skewed traffic vs. C2's **4.20x**, proving the speedup was short-circuiting + hardware branch prediction rather than HotSpot `MethodData` PGO. Likewise, Run 15's narrow `1.12x` C2 edge over Cranelift on Protobuf (`56.33 ms` vs. `63.08 ms`) may reflect C2's loop peeling/register allocation as much as branch profiling.
4. **Reconciling Run 6 Part A (`47.16 ms`) vs. Part B (`77.06 ms`) for 1T Query A:** Both computed the exact same 11-digit sum (`13,433,561,191`, differing only in print precision), so they ran the **same** 8-op expression. The 30 ms gap reflects harness and session differences: Part A ran a standalone single-pass scalar reduction over 4 pre-loaded buffers in an earlier session, whereas Part B ran inside the full Polars comparison harness in a separate shared-cloud vCPU session (matching the ~15–35% cross-session bandwidth shifts directly observed in Section 8.1 above).
5. **Reconciling Run 13 (`0.322 ms` compile + 25 renders vs. `0.48 ms` compile alone):** `0.48 ms` was the **cold first-module** Cranelift compile (initializing ISA/JIT allocator state), whereas the `0.322 ms` cell in the 2D sweep measured a **warm subsequent** Cranelift module compile + 25 tiny 100-row renders—analogous to Java's `11.99 ms` cold vs. `0.76 ms` warm `ClassFile` emit in Run 8.
