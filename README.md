# AOT Is What You Want, JIT Is What You Get, AOT + JIT Is What You Need

[![CI](../../actions/workflows/ci.yml/badge.svg)](../../actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

This repository measures the exact boundary between ahead-of-time native binaries, lightweight embedded JIT compilation (`cranelift-jit`), and managed speculative JIT (`OpenJDK 25 HotSpot C2`) across 26 experiments, 9 production Rust crates, and 2 drop-in upstream engine integrations (**Apache DataFusion 56.0** and **`mitsuhiko/minijinja` v3.1.0**). Runtime specialization beats AOT interpretation when it eliminates dispatch, allocation, and intermediate-buffer passes—until workloads hit vectorized SIMD prefilters, sub-cliff payloads, DRAM bandwidth saturation, or serial latency chains. Neither pure AOT nor eager JIT survives multi-tenant Zipfian traffic alone; tiered **AOT cold-path + latency-gated async JIT hot-path** wins both throughput and P99.9 tail latency.

### 4-Regime Architecture Decision Matrix

| Workload Regime | Recommended Architecture | Why It Wins | Key Trade-Off |
| :--- | :--- | :--- | :--- |
| **Static kernels, SIMD prefilters, cold/one-shot payloads** (`N * R < 500`) | **Pure Rust AOT** (`-C target-cpu=native`) | Zero compile tax, `< 5 MB` RSS, full LLVM AVX2/AVX-512 auto-vectorization | Cannot fuse unseen runtime expressions/templates |
| **Dynamic SQL, templates, WAF, VRL, NDJSON, multi-tenant streams** | **Tiered Rust AOT + Async Cranelift** (`0.116`) | `0.4–2.3 ms` compile, `+0.1 MB` RSS, raw pointer codegen, zero cold tax | No managed OOP runtime or live Java class hot-swap |
| **Open OOP rule graphs, hot-reloaded plugins, tight scalar/wire loops** | **Rust Front-Door + Embedded Java 25 C2** (`Panama FFM` / `JNI`) | Rust Tokio I/O + off-heap arenas (`-Xmx64m`), C2 loop peeling & `URLClassLoader` swap | `~28–86 ms` JVM boot, `+50–98 MB` RSS, C2 warmup & deopt cliffs |
| **Pure managed business services (no native/off-heap bottleneck)** | **Pure Java 25 (Virtual Threads)** | Single toolchain, zero FFI boundary | Higher heap/GC RSS and lower HTTP framing throughput than Tokio |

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

- **Cold Query #1 & RSS:** Cranelift compiles in `1.3–2.3 ms` at `+0.1 MB` RSS overhead, beating Stock DF, Polars, and DuckDB even on Cold Q1 (`93.27 ms` vs. `125.75 ms` DuckDB / `140.31 ms` Stock DF). 1-thread DF + Cranelift (`71.22 ms`) beats 2-thread DuckDB (`154.00 ms`) and 2-thread Stock DF (`115.06 ms`) on Q1.
- **Cross-OS Replication:** Verified on Windows AVX2 with real `K32GetProcessMemoryInfo` Peak RSS in [`results/grand_exp_a_windows_avx2.json`](results/grand_exp_a_windows_avx2.json) alongside the primary Xeon Sapphire Rapids dataset [`results/grand_exp_a_xeon_linux.json`](results/grand_exp_a_xeon_linux.json).

![Grand Experiment A TPC-H SF=1 Comparison](reports/figures/exp_a_tpch_q1_q6_q12.png)

Full `EXPLAIN` plans, ISA disassembly, 5%-NULL Arrow validity checks, and Amdahl breakdown: [`reports/Grand_Experiment_A_TPCH_Report.md`](reports/Grand_Experiment_A_TPCH_Report.md).

---

### 2. Upstream `mitsuhiko/minijinja` v3.1.0 Tiered Async Cranelift JIT

Opt-in `--features jit` inside upstream `minijinja` (`+122 / -13` lines across 6 existing files plus [`overlay/minijinja/src/vm/jit.rs`](experiments/grand_exp_b_minijinja/overlay/minijinja/src/vm/jit.rs), zero upstream tests modified):

- **Upstream Correctness Gates:** `525 / 525` unmodified upstream tests pass across all 84 workspace suites (`minijinja`, `minijinja-contrib`, `minijinja-autoreload`, `minijinja-cli`, `minijinja-embed`, and 106 doctests) at both `T=16` and `T=1` sync torture mode. *(Note: the `JIT_TIER1_RENDERS_TOTAL` telemetry counter was fixed to count actual `eval_with_jit` Tier-1 executions rather than `Drop for JitSlot`; re-run Gate 2 with `MINIJINJA_JIT_LOG_STATS` to refresh the archived pre-fix `635 / 911` coverage count.)*
- **Throughput & Parity (SHA-256 identical):** `2.47x` on a 50k-row HTML table (`11.21 ms` vs. `27.69 ms` stock `Serde`), `1.49x` on upstream `loop_map_items`, and `1.01x` (`all_elements.html`, clean Tier 0 fallback).
- **Zipfian Cache & RSS (`B3`, `K=1,000`, `M=100,000`):** Upgrading from FIFO (`1,574` compiles, `1,318` evictions) to **LFU-256 admission/eviction** achieved `8,742 req/s` (`1.84x` over Stock `4,748 req/s`), `0` evictions, lower P99.9 than both Stock and Eager (`2,330.9 µs` vs. `3,112.3 µs`), and `-42.7%` Peak RSS vs. Eager (`22.8 MiB` vs. `39.8 MiB`).
- **Irreducible Semantics Cost:** Real `minijinja::Value` (`Arc` refcounting, `get_attr_fast`, `UndefinedBehavior`, dynamic `AutoEscape`) costs `3.98x` (`11.21 ms` vs. `2.82 ms` for the standalone typed-struct Cranelift JIT in Run 13).

Full 2D compilation-cliff sweep (`B5`) and trade-off analysis: [`reports/minijinja_tiered_jit_report.md`](reports/minijinja_tiered_jit_report.md).

---

### 3. Why Pure AOT and Pure Eager JIT Both Lose Under Multi-Tenant Traffic (Run 20 & Run 21)

- **Run 20 (`experiments/run20_tiered_zipf/`):** Eager JIT collapses on cold/long-tail rules (Regime 4 Uniform Cold: `2.7k req/s`, `16.5 ms` P99.9 vs. Pure Rust AOT `20.9k req/s`), and naive async C2 promotion exposes requests to the JVM **Interpreter Valley** before C2 finishes. Latency-gated background promotion (`Tiered AOT+C2`) keeps cold rules on native Rust AOT and promotes hot rules only after off-critical-path warmup, winning all 4 regimes (`89.2k` vs. `60.0k` Pure Rust / `22.8k` Eager C2 in Regime 1; `39.6k` vs. `2.7k` Eager C2 in Regime 4).
- **Run 21 (`experiments/run21_pgo_deopt/`):** Java 25 HotSpot C2 speculatively devirtualizes monomorphic and bimorphic `interface Op[]` loops (`17.7 µs` vs. Rust `&dyn Op` `26.5 µs`), but phase transitions trigger **46x–49x deoptimization cliffs** (`816.9 µs` and `863.5 µs` on Windows AVX2) and megamorphic fallback (`61.9 µs`), whereas Cranelift (`0 PGO`) stays flat at `25.3–31.1 µs` and closed Rust `enum` stays flat at `16.1–16.9 µs`.

![Run 20 Zipfian Tiering](reports/figures/run20_zipfian_tiering.png)

![Run 21 Speculative PGO & Deoptimization Cliffs](reports/figures/run21_pgo_deopt_cliff.png)

---

### 4. Real-World 8-Way SQLite Web Stack (`experiments/realworld_web/`)

An 8-way HTTP matrix (`Axum + Tokio + rusqlite`, `Javalin Virtual Threads + sqlite-jdbc`, `Cranelift 0.116`, and `Panama FFM` / `JNI` bridges) over a 95R/5W SQLite WAL dashboard (`run_all_8.py` runs Part 2B's 200-op dynamic pricing rule × 200 rows/request):

- **Front-Door & Amdahl Laws:** Putting Rust Tokio in front of Java (`Rust -> Java`) consistently outperforms `Java VT -> Rust` on HTTP framing and tail latency, while Amdahl's Law bounds total end-to-end JIT gains when SQLite WAL I/O and HTML serialization dominate over rule compute (as detailed across Runs 2, 4, 5, and Part 1/2B in [`reports/rust_java_hybrid_benchmarks.md`](reports/rust_java_hybrid_benchmarks.md)).

---

## What Broke Our Own Early Claims (Self-Corrections)

1. **Retracted Run 9 "Runtime PGO Proof":** Our initial Run 9 WAF report attributed C2's skewed-traffic speedup to HotSpot `MethodData` branch profiling. Testing zero-PGO Cranelift (`Run 13`) scaled **5.30x** vs. C2's **4.20x** on the exact same skewed stream—proving the gain came from short-circuiting and hardware branch prediction, not JVM PGO.
2. **Non-Interleaved Cloud Drift & `target-cpu=native` (`Runs 14, 19, 22`):** Earlier non-interleaved runs without `target-cpu=native` (`tzcnt`/`blsr`) showed Java C2 beating Hardcoded Rust AOT. Interleaved native-ISA re-runs (`Section 8.1–8.3`) restored Hardcoded Rust AVX-512 (`81.20 ms`) ahead of Cranelift (`89.05 ms`) and Java C2 (`90.45 ms`), while `-XX:UseAVX=2` / `-XX:-UseFMA` / `-XX:-UseSuperWord` ablations and `Run 22` proved fused 16-op SQL loops hit the **~10–16 GB/s DRAM wall** rather than SIMD width limits.
3. **Serial-Latency Wall (`Run 17`):** Eliminating 160M virtual calls in a 16-node stateful feedback audio DSP graph yielded only **1.01x–1.06x** because ~135–145 cycles of unbreakable serial FP recurrence/division hide L1-resident `dyn` vtable dispatch behind out-of-order execution.
4. **FIFO Cache Thrashing (`Experiment B3`):** A naive FIFO cap at 256 modules evicted the hottest Zipfian templates (`1,574` compiles, `1,318` evictions); switching to LFU admission/eviction eliminated thrashing (`256` compiles, `0` evictions, `-42.7%` RSS vs. Eager).

---

## Repository Layout & Scope

- `experiments/` holds the **6 canonical, interleaved, cross-platform suites** (each with its own independent `Cargo.toml` and `Cargo.lock` — no root Cargo workspace):
  - [`experiments/grand_exp_a_datafusion/`](experiments/grand_exp_a_datafusion/) — Drop-in DataFusion 56 whole-stage JIT (`PhysicalOptimizerRule`) vs. Polars 2.2.0 & DuckDB 2.0.1 on TPC-H SF=1.
  - [`experiments/grand_exp_b_minijinja/`](experiments/grand_exp_b_minijinja/) — Minimal patch, `overlay/minijinja/src/vm/jit.rs`, `setup_minijinja.sh`, `mj_bench/` (`B1–B5`), and Gate 1/2 + B1–B5 `logs/`.
  - [`experiments/realworld_web/`](experiments/realworld_web/) — 8-way Axum / Javalin / Cranelift / Panama FFM SQLite WAL HTTP server matrix (`run_all_8.py`).
  - [`experiments/run20_tiered_zipf/`](experiments/run20_tiered_zipf/) — Tiered AOT+JIT Zipfian multi-tenant benchmark (`tiered_zipf/` & `cranelift/`).
  - [`experiments/run21_pgo_deopt/`](experiments/run21_pgo_deopt/) — Speculative PGO & deoptimization cliff (`Rust &dyn/enum/Cranelift` vs. `Java 25 C2`).
  - [`experiments/run22_simd_showdown/`](experiments/run22_simd_showdown/) — SIMD vector-width & DRAM bandwidth showdown (`Rust AOT` / `Cranelift` vs. `Java 25 Panama Vector API`).
- [`docs/analytical_cost_model.md`](docs/analytical_cost_model.md) — Analytical cost model deriving the $N \times R$ break-even hyperbola, hardware roofline bounds, Amdahl attenuation, optimal Zipfian threshold $T^*$, and speculative deoptimization inequality.
- [`reports/`](reports/) — Published reports, figures, and [`reports/rust_java_hybrid_benchmarks.md`](reports/rust_java_hybrid_benchmarks.md) (archiving the earlier exploratory Runs 1–19 and Section 8 native-ISA/flag audits).
- [`results/`](results/) — Saved Grand Experiment A JSONs (`grand_exp_a_xeon_linux.json` and `grand_exp_a_windows_avx2.json`).
- [`scripts/generate_charts.py`](scripts/generate_charts.py) — Deterministic matplotlib figure generator for [`reports/figures/`](reports/figures/).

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

This project is dual-licensed under either of:

- **MIT License** ([LICENSE-MIT](LICENSE-MIT))
- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE))

at your option.
