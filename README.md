# AOT Is What You Want, JIT Is What You Get, AOT + JIT Is What You Need

[![CI](https://github.com/ch-abhinav/aot-jit/actions/workflows/ci.yml/badge.svg)](https://github.com/ch-abhinav/aot-jit/actions/workflows/ci.yml)
[![Code License: Apache-2.0](https://img.shields.io/badge/code%20license-Apache--2.0-blue.svg)](LICENSE-APACHE)
[![Research License: MIT](https://img.shields.io/badge/research%20license-MIT-green.svg)](LICENSE-MIT)

> **In Progress (Rewriting This):** This README and the companion write-up ([ch-abhinav.github.io/aot-jit](https://ch-abhinav.github.io/aot-jit/)) are currently being rewritten to integrate two formal theory tracks alongside the empirical systems benchmarks. Code and research are now **bifurcated** with split licensing (**Apache-2.0** for all code, **MIT** for all research).
>
> **Read the companion write-up:** [ch-abhinav.github.io/aot-jit](https://ch-abhinav.github.io/aot-jit/)

### TL;DR

- **What I built:** A drop-in Whole-Stage JIT (`PhysicalOptimizerRule`) inside **Apache DataFusion 56.0**, an opt-in async Cranelift JIT (`--features jit`, `+122 / -13` lines across 6 existing files plus a `2,640`-line `jit.rs` module) in a fork of **`mitsuhiko/minijinja` v3.1.0**, and 26 experiments across 7 local benchmark crates and 10 ecosystem Rust crates comparing Pure Rust AOT, `cranelift-jit` `0.116`, and embedded `OpenJDK 25` HotSpot C2.
- **What it beat:** DataFusion + Cranelift beats Stock DataFusion (`2.65x`), Polars 2.2 Streaming (`2.76x`), and DuckDB 2.0 (`3.55x`) on in-memory TPC-H Q1—and beats all three even on Cold Query #1 (`40.68 ms` in-memory / `93.27 ms` Parquet). MiniJinja JIT passes `525 / 525` unmodified upstream tests, runs `2.47x` faster on a 50k-row HTML table, and Tiered AOT + Async Cranelift beats Pure Rust AOT by `1.96x–2.24x` on Zipfian traffic with `0` compiles on cold streams.
- **Where it lost:** Low-selectivity SIMD scans (TPC-H Q6: Polars wins), join-bound plans (TPC-H Q12: DuckDB wins), serial FP latency chains (Run 17 audio DSP: `1.01x–1.06x`), DRAM bandwidth saturation (Run 22), and JVM C2 phase shifts (`70x–99x` deoptimization spikes in Run 21).
- **The $N \times R$ rule of thumb:** Pure AOT wins below the $N \cdot R > C_{\text{comp}} / \Delta c$ break-even hyperbola and on hardware memory/latency walls; **Tiered AOT + Async Cranelift** dominates multi-tenant Zipfian data-plane IR; **Rust Edge + Embedded Java 25 C2** fits open OOP rule graphs and live class hot-swapping.

### 4-Regime Architecture Decision Matrix

| Workload Regime | Recommended Architecture | Why It Wins | Key Trade-Off |
| :--- | :--- | :--- | :--- |
| **Static kernels, SIMD prefilters, cold/one-shot payloads** (`N * R < 500`) | **Pure Rust AOT** (`-C target-cpu=native`) | Zero compile tax, `< 5 MB` RSS, full LLVM AVX2/AVX-512 auto-vectorization | Cannot fuse unseen runtime expressions/templates |
| **Dynamic SQL, templates, WAF, VRL, NDJSON, multi-tenant streams** | **Tiered Rust AOT + Async Cranelift** (`0.116`) | `0.4–2.3 ms` compile, `+0.1 MB` RSS, raw pointer codegen, zero cold tax | No managed OOP runtime or live Java class hot-swap |
| **Open OOP rule graphs, hot-reloaded plugins, tight scalar/wire loops** | **Rust Front-Door + Embedded Java 25 C2** (`Panama FFM` / `JNI`) | Rust Tokio I/O + off-heap arenas (`-Xmx64m`), C2 loop peeling & `URLClassLoader` swap | `~24–87 ms` JVM boot, `+50–98 MB` RSS, C2 warmup & deopt cliffs |
| **Pure managed business services (no native/off-heap bottleneck)** | **Pure Java 25 (Virtual Threads)** | Single toolchain, zero FFI boundary | Higher heap/GC RSS and lower HTTP framing throughput than Tokio |

![Analytical Break-Even Phase Space](reports/figures/decision_phase_space.png)

![4-Regime Architecture Selector](reports/figures/decision_architecture_selector.png)

Full mathematical derivation and empirical verification of all 5 equations: [docs/analytical_cost_model.md](docs/analytical_cost_model.md).

---

## Headline Results

### 1. Upstream Apache DataFusion Whole-Stage JIT vs. Polars & DuckDB (TPC-H SF=1)

A real `PhysicalOptimizerRule` (`WholeStageJitRule`) inside **Apache DataFusion 56.0** walks SQL-planned `ExecutionPlan` trees with zero hardcoded queries and fuses `AggregateExec(Partial/Single) -> [CoalesceBatchesExec] -> [ProjectionExec] -> [FilterExec]` into Cranelift 0.116 or Embedded Java 25 `ClassFile` C2 kernels over Arrow buffers.

| Query (2 Threads, Warm Median, Xeon) | Mode | Stock DataFusion | **DF + Cranelift JIT** | **DF + Java 25 C2** | Polars 2.2 Streaming | DuckDB 2.0 | Outcome |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **TPC-H Q1** (8 aggs, 98.5% sel.) | In-Memory | 115.06 ms | **43.37 ms** | 65.33 ms | 119.77 ms | 154.00 ms | **DF + Cranelift wins (2.65x DF, 2.76x Polars, 3.55x DuckDB)** |
| **TPC-H Q1** (8 aggs, 98.5% sel.) | Parquet | 151.78 ms | **94.33 ms** | 119.70 ms | 170.75 ms | 118.25 ms | **DF + Cranelift wins (1.61x DF, 1.25x DuckDB)** |
| **Q_ADHOC** (12-op unseen SQL) | In-Memory | 67.50 ms | **41.67 ms** | 61.05 ms | 59.22 ms | 88.19 ms | **DF + Cranelift wins (1.62x DF, 1.42x Polars, 2.12x DuckDB)** |
| **Q_ADHOC** (12-op unseen SQL) | Parquet | 98.23 ms | **88.76 ms** | 107.97 ms | 118.78 ms | 91.14 ms | **DF + Cranelift wins (1.11x DF, 1.03x DuckDB)** |
| **TPC-H Q6** (1.9% sel. filter) | In-Memory | 22.14 ms | 20.00 ms | 33.52 ms | **13.49 ms** | 19.00 ms | **Loss:** SIMD filter-scan bound (`Polars Streaming` wins) |
| **TPC-H Q12** (Join + `CASE WHEN`) | In-Memory | 69.72 ms | 67.36 ms | 67.13 ms | 59.17 ms | **41.68 ms** | **Loss:** `HashJoinExec` > 95% of runtime (`DuckDB` wins) |

- **Cold Query #1 & RSS:** Cranelift compiles in `1.3–2.3 ms` at `+0.1 MB` RSS overhead, beating Stock DF, Polars, and DuckDB even on Cold Q1—both **In-Memory Cold Q1 (`40.68 ms` vs. `106.26 ms` Polars / `111.04 ms` Stock DF / `118.02 ms` DuckDB)** and **Parquet Cold Q1 (`93.27 ms` vs. `125.75 ms` DuckDB / `140.31 ms` Stock DF)**. 1-thread DF + Cranelift (`71.22 ms`) beats 2-thread DuckDB (`154.00 ms`) and 2-thread Stock DF (`115.06 ms`) on Q1.
- **Cross-OS Replication:** Verified on Windows AVX2 with real `K32GetProcessMemoryInfo` Peak RSS in [`results/grand_exp_a_windows_avx2.json`](results/grand_exp_a_windows_avx2.json) alongside the primary Xeon Sapphire Rapids dataset [`results/grand_exp_a_xeon_linux.json`](results/grand_exp_a_xeon_linux.json).

![Grand Experiment A TPC-H SF=1 Comparison](reports/figures/exp_a_tpch_q1_q6_q12.png)

Full `EXPLAIN` plans, ISA disassembly, 5%-NULL Arrow validity checks, and Amdahl breakdown: [`reports/Grand_Experiment_A_TPCH_Report.md`](reports/Grand_Experiment_A_TPCH_Report.md).

---

### 2. Forked `mitsuhiko/minijinja` v3.1.0 Tiered Async Cranelift JIT

Opt-in `--features jit` in a fork of `minijinja` (`+122 / -13` lines across 6 existing files plus [`overlay/minijinja/src/vm/jit.rs`](experiments/grand_exp_b_minijinja/overlay/minijinja/src/vm/jit.rs), zero upstream tests modified):

- **Upstream Correctness Gates:** `525 / 525` unmodified upstream tests pass across all 84 workspace suites (`minijinja`, `minijinja-contrib`, `minijinja-autoreload`, `minijinja-cli`, `minijinja-embed`, and 106 doctests) at both `T=16` and `T=1` sync torture mode.
- **Throughput & Parity (SHA-256 identical):** `2.47x` on a 50k-row HTML table (`11.21 ms` vs. `27.69 ms` stock `Serde`), `1.49x` on upstream `loop_map_items`, and `1.01x` (`all_elements.html`, clean Tier 0 fallback).
- **Zipfian Cache & RSS (`B3`, `K=1,000`, `M=100,000`):** Upgrading from FIFO (`1,574` compiles, `1,318` evictions) to **LFU-256 admission/eviction** achieved `8,742 req/s` (`1.84x` over Stock `4,748 req/s`), `0` evictions, lower P99.9 than both Stock and Eager (`2,330.9 µs` vs. `3,112.3 µs`), and `-42.7%` Peak RSS vs. Eager (`22.8 MiB` vs. `39.8 MiB`).
- **Irreducible Semantics Cost:** Real `minijinja::Value` (`Arc` refcounting, `get_attr_fast`, `UndefinedBehavior`, dynamic `AutoEscape`) costs `3.98x` (`11.21 ms` vs. `2.82 ms` for the standalone typed-struct Cranelift JIT in Run 13).

Full 2D compilation-cliff sweep (`B5`) and trade-off analysis: [`reports/minijinja_tiered_jit_report.md`](reports/minijinja_tiered_jit_report.md).

---

### 3. Why Pure AOT and Pure Eager JIT Both Lose Under Multi-Tenant Traffic (Run 20 & Run 21)

- **Run 20 (`experiments/run20_tiered_zipf/`, Xeon 2 vCPUs):** Pure Rust AOT (`117.0k / 28.5k / 7.5k req/s` across Regimes 1–3) is stable on cold traffic (`107.3k req/s`), whereas Pure Eager Java 25 C2 (`39.9k` in Regime 1) collapses **7.8x** on Uniform Cold (`13.8k req/s`) and Pure Eager Cranelift collapses **4.1x** (`26.4k req/s`). Latency-Gated Tiered AOT+Java C2 recovers throughput (`112.3k / 31.2k / 8.5k req/s`) and P50/P95, but still suffers `1.5–2.3 ms` P99.9 contention spikes. **Tiered Rust AOT + Async Cranelift** sweeps every regime—**`228.8k / 62.3k / 16.8k req/s`** (**1.96x–2.24x** over Pure Rust AOT while beating AOT on P50, P99, P99.9, and Max) and holds **`104.7k` vs. `107.3k req/s`** (`0` compiles) on all-cold adversarial traffic inside a `3.0 MB` binary.
- **Run 21 (`experiments/run21_pgo_deopt/`, Xeon):** Java 25 HotSpot C2 speculatively devirtualizes monomorphic and bimorphic `interface Op[]` loops (`6.17 µs` Mono / `6.21 µs` Bi — **7.89x** over Rust `&dyn Op` `48.69 µs` and **3.97x** over Cranelift `24.48 µs`, matching closed Rust `enum` `6.10 µs`), but phase transitions trigger **70x–99x deoptimization spikes** (`433.7 µs` and `615.5 µs`) and megamorphic fallback (`26.51 µs` vs. Cranelift's flat `24.60 µs`).

![Run 20 Zipfian Tiering](reports/figures/run20_zipfian_tiering.png)

![Run 21 Speculative PGO & Deoptimization Cliffs](reports/figures/run21_pgo_deopt_cliff.png)

---

### 4. Real-World 8-Way SQLite Web Stack (`experiments/realworld_web/`)

An 8-way HTTP matrix (`Axum + Tokio + rusqlite`, `Javalin Virtual Threads + sqlite-jdbc`, `Cranelift 0.116`, and `Panama FFM` / `JNI` bridges) over a 95R/5W SQLite WAL database (`run_all_8.py` runs Part 2B's 200-op dynamic pricing rule × 200 rows/request on Xeon 2 vCPUs):

| Benchmark Part | Architecture | Throughput | P99 Latency | Key Finding |
| :--- | :--- | ---: | ---: | :--- |
| **Part 1 (SQLite CRUD, 640 ops/req)** | **Rust + Cranelift JIT** (`9.4 MB` RSS) | **31,313 req/s** | **2.00** vs. 2.05 ms | **+1.7%** over Pure Rust AOT (`30,784 req/s`) — Amdahl-bounded by SQLite I/O |
| **Part 1 (SQLite CRUD)** | **Rust -> Java 25 C2** (`Axum`) vs. `Java -> Rust` (`Javalin`) | **28,046** vs. 19,963 req/s | **2.30** vs. 5.19 ms | Combined HTTP+FFI edge: **+40.5% RPS** and **2.3x** lower P99 with Tokio at the edge |
| **Part 2B (40k-op Dashboard)** | **Rust + Cranelift JIT** vs. Rust AOT / Pure Java | **7,830 req/s** | **7.44** vs. 7.84 / 36.36 ms | **+9.4%** over Pure Rust AOT (`7,159`) and **2.05x** over Pure Java (`3,818 req/s`) |
| **Part 2B (40k-op Dashboard)** | **Rust -> Java C2** (`Axum`) vs. `Java C2 -> Rust SQLite` (`Javalin`) | **7,268** vs. 5,359 req/s | **8.05** vs. 32.37 ms | Combined HTTP+FFI edge: **+35.6% RPS**, **4.0x** lower P99, and **7.4x** lower P99.9 (`Rust -> Java` wins) |

*(Earlier exploratory HTTP/FFM baselines and hybrid runs are archived in [`reports/rust_java_hybrid_benchmarks.md`](reports/rust_java_hybrid_benchmarks.md).)*

---

## What Broke Our Own Early Claims (Self-Corrections)

1. **Retracted Run 9 "Runtime PGO Proof":** Our initial Run 9 WAF report attributed C2's skewed-traffic speedup to HotSpot `MethodData` branch profiling. Testing zero-PGO Cranelift (`Run 13`) scaled **5.30x** vs. C2's **4.20x** on the exact same skewed stream—proving the gain came from short-circuiting and hardware branch prediction, not JVM PGO.
2. **Non-Interleaved Cloud Drift & `target-cpu=native` (`Runs 14, 19, 22`):** Earlier non-interleaved runs without `target-cpu=native` (`tzcnt`/`blsr`) showed Java C2 beating Hardcoded Rust AOT. Interleaved native-ISA re-runs (`Section 8.1–8.3`) restored Hardcoded Rust AVX-512 (`81.20 ms`) ahead of Cranelift (`89.05 ms`) and Java C2 (`90.45 ms`), while `-XX:UseAVX=2` / `-XX:-UseFMA` / `-XX:-UseSuperWord` ablations and `Run 22` proved fused 16-op SQL loops hit the **~10–16 GB/s DRAM wall** rather than SIMD width limits.
3. **Serial-Latency Wall (`Run 17`):** Eliminating 160M virtual calls in a 16-node stateful feedback audio DSP graph yielded only **1.01x–1.06x** because ~135–145 cycles of unbreakable serial FP recurrence/division hide L1-resident `dyn` vtable dispatch behind out-of-order execution.
4. **FIFO Cache Thrashing (`Experiment B3`):** A naive FIFO cap at 256 modules evicted the hottest Zipfian templates (`1,574` compiles, `1,318` evictions); switching to LFU admission/eviction eliminated thrashing (`256` compiles, `0` evictions, `-42.7%` RSS vs. Eager).

---

## Research Tracks (Bifurcated Theory & Papers — MIT License)

Formal theory and papers live in [`research/`](research/), kept strictly separate from each other and from the empirical benchmark code in [`experiments/`](experiments/):

| Track | Paper | Status | Summary |
| :--- | :--- | :--- | :--- |
| **Paper 1** | [`research/paper1_hybrid_partition_law/universal_hybrid_partition_law_v83.md`](research/paper1_hybrid_partition_law/universal_hybrid_partition_law_v83.md) | **Final Locked (v8.3)** | *The Universal Hybrid Partition Law of AOT-JIT Systems* — $S(\phi)$ proportion law, discrete-primary theory, $s=1$ efficiency cliff & $s=2$ asymmetry flip, Poissonized stability floor, Yao unknown-horizon bound vs. ETC, heterogeneous $(\Omega_k, q_k)$, multi-tier collapse, offline QKP, 35/35 Z3 SMT proofs, and canonical Xeon 8481C 5-suite validation. |
| **Paper 2** | [`research/paper2_causal_specialization/laws_of_causal_specialization.md`](research/paper2_causal_specialization/laws_of_causal_specialization.md) | **In Progress (Draft / WIP)** | *The Laws of Causal Specialization* — **Still in process.** Information-theoretic foresight limits $\eta^*(s, B)$ (Computational Light Cone Law, $B_{\text{crit}}(s)$, Event-Horizon freeze, inverse-square law), Dynamical World Drift & Lindy Survival ($\binom{\gamma}{1/s}\gamma^{-1/s}$, $s\cdot\gamma=1$ hyperbola, freezing transition), blind HiGHS LP checks, and initial Xeon 8481C Cranelift validation. |

*(Note: Verification scripts and raw JSON logs referenced inside Paper 1 and Paper 2 drafts—such as `verify_v8.py`, `m1_xeon_v82.json`, `verify_light_cone.py`, `light_cone_silicon_bench.rs`, `verify_world_drift.py`, and `Phase1.lean`–`Phase3.lean`—have not yet been vendored into this repository.)*

---

## Repository Layout & Scope

The repository is split cleanly between **Apache-2.0 code** and **MIT research**:

- **Code (`Apache-2.0`):**
  - [`experiments/`](experiments/) — **6 canonical, interleaved, cross-platform benchmark suites** (each with its own independent `Cargo.toml` and `Cargo.lock` — no root Cargo workspace):
    - [`experiments/grand_exp_a_datafusion/`](experiments/grand_exp_a_datafusion/) — Drop-in DataFusion 56 whole-stage JIT (`PhysicalOptimizerRule`) vs. Polars 2.2.0 & DuckDB 2.0.1 on TPC-H SF=1.
    - [`experiments/grand_exp_b_minijinja/`](experiments/grand_exp_b_minijinja/) — Minimal patch, `overlay/minijinja/src/vm/jit.rs`, `setup_minijinja.sh`, `mj_bench/` (`B1–B5`), and Gate 1/2 + B1–B5 `logs/`.
    - [`experiments/realworld_web/`](experiments/realworld_web/) — 8-way Axum / Javalin / Cranelift / Panama FFM SQLite WAL HTTP server matrix (`run_all_8.py`).
    - [`experiments/run20_tiered_zipf/`](experiments/run20_tiered_zipf/) — Tiered AOT+JIT Zipfian multi-tenant benchmark (`tiered_zipf/` & `cranelift/`).
    - [`experiments/run21_pgo_deopt/`](experiments/run21_pgo_deopt/) — Speculative PGO & deoptimization cliff (`Rust &dyn/enum/Cranelift` vs. `Java 25 C2`).
    - [`experiments/run22_simd_showdown/`](experiments/run22_simd_showdown/) — SIMD vector-width & DRAM bandwidth showdown (`Rust AOT` / `Cranelift` vs. `Java 25 Panama Vector API`).
  - [`scripts/generate_charts.py`](scripts/generate_charts.py), [`Makefile`](Makefile), `.github/` — Figure generation, build targets, and CI parity gates.
- **Research (`MIT`):**
  - [`research/`](research/) — Bifurcated theory compendiums: **Paper 1** (`v8.3` Final Locked) and **Paper 2** (*Laws of Causal Specialization*, **In Progress**).
  - [`docs/analytical_cost_model.md`](docs/analytical_cost_model.md) — Concise 5-equation analytical cost model deriving the $N \times R$ break-even hyperbola, hardware roofline bounds, Amdahl attenuation, optimal Zipfian threshold $T^*$, and speculative deoptimization inequality.
  - [`docs/index.html`](docs/index.html) & `docs/figures/` — Companion engineering write-up (**in progress / being rewritten**).
  - [`reports/`](reports/) — Published reports, figures, and [`reports/rust_java_hybrid_benchmarks.md`](reports/rust_java_hybrid_benchmarks.md) (archiving the earlier exploratory Runs 1–19 and Section 8 native-ISA/flag audits).
  - [`results/`](results/) — Saved Grand Experiment A JSONs (`grand_exp_a_xeon_linux.json` and `grand_exp_a_windows_avx2.json`).

---

## Prerequisites & Environment Setup

- **Rust:** `rustc >= 1.86` (tested on `1.100.1`) + `cargo`
- **Java:** OpenJDK 25 LTS (`java >= 25`, `javac`) with `java.lang.classfile` and Panama FFM
- **Maven:** `mvn` (for `realworld_web` Javalin + SQLite JDBC dependencies)
- **Python:** `python3 >= 3.11` (for orchestrators, DuckDB/Polars baselines, and chart generation)
- **Git + Bash:** required for `setup-minijinja`

```bash
make check-env
make setup
make setup-minijinja
```

## Running Experiments

> All Rust targets automatically compile with `RUSTFLAGS="-C target-cpu=native"` (plus `-Wl,-rpath,$JAVA_HOME/lib/server` on Linux for JNI-embedding targets).

### Grand Experiment A (DataFusion Whole-Stage JIT vs. Polars & DuckDB)

`make exp-a` generates normalized TPC-H SF=1 Parquet files (`lineitem.parquet`, `orders.parquet`, `lineitem_nulls.parquet`) via DuckDB (`generate_tpch_sf1.py`) into `$TPCH_DATA_DIR` (defaults to system temp dir `/tmp/tpch_sf1`) if missing, runs `--verify`, and executes the 20-round suite (writing to `results/grand_exp_a_results.json`):

```bash
make exp-a
```

### Grand Experiment B (Tiered Cranelift JIT inside MiniJinja)

```bash
make exp-b
```

Additional `mj_bench` modes inside `experiments/grand_exp_b_minijinja/mj_bench/`:

```bash
./target/release/mj_bench --b3 stock
./target/release/mj_bench --b3 eager
./target/release/mj_bench --b3 tiered
./target/release/mj_bench --only-b5
```

Upstream workspace correctness gates inside `.work/minijinja/`:

```bash
cargo test --workspace --all-features
MINIJINJA_JIT_THRESHOLD=1 cargo test --workspace --all-features
```

### Real-World Web 8-Way Matrix, Run 20, Run 21, Run 22 & Cleanup

```bash
make web
make run20
make run21
make run22
make clean
```

## License

This repository splits licensing between **code** and **research**:

| Work Category | Paths | License |
| :--- | :--- | :--- |
| **All Code** (benchmarks, harnesses, patches, scripts, build & CI files) | `experiments/`, `scripts/`, `Makefile`, `.github/` | **[Apache License, Version 2.0](LICENSE-APACHE)** (`Apache-2.0`) |
| **All Research** (papers, proofs, write-ups, reports, figures, saved datasets) | `research/`, `docs/`, `reports/`, `results/` | **[MIT License](LICENSE-MIT)** (`MIT`) |
