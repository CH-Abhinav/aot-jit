# AOT vs. JIT Systems Benchmark Suite

Reproducible benchmark suite comparing **Pure Rust AOT**, **Rust + Cranelift 0.116 JIT**, **Rust + Embedded OpenJDK 25 C2 JIT**, and **Pure Java 25 (Virtual Threads / Panama FFM / ClassFile API)** across analytical SQL, template compilation, web services, polymorphic dispatch, and SIMD kernels.

## Prerequisites

- **Rust:** `rustc >= 1.86` (tested on `1.100.1`) + `cargo`
- **Java:** OpenJDK 25 LTS (`java >= 25`, `javac`) with `java.lang.classfile` and Panama FFM
- **Maven:** `mvn` (for `realworld_web` Javalin + SQLite JDBC dependencies)
- **Python:** `python3 >= 3.11` (for orchestrators, Polars, and DuckDB baselines)
- **Git + Bash:** required for `setup-minijinja`

Verify your toolchain:

```bash
make check-env
```

## Environment Setup

Create a local Python virtual environment and install pinned dependencies (`polars==2.2.0`, `duckdb==2.0.1`):

```bash
make setup
```

For **Grand Experiment B** (Tiered Async Cranelift JIT inside MiniJinja), clone upstream `mitsuhiko/minijinja` (`f42734b`) into `.work/minijinja` and apply the patch + `jit.rs` overlay:

```bash
make setup-minijinja
```

## Repository Layout

- `experiments/grand_exp_a_datafusion/` — **Grand Experiment A**: Drop-in `PhysicalOptimizerRule` whole-stage JIT inside Apache DataFusion 56 (Cranelift 0.116 & Embedded Java 25 C2) vs. Stock DataFusion 56, Polars 2.2.0 (Streaming & Eager), and DuckDB 2.0.1 on TPC-H SF=1.
- `experiments/grand_exp_b_minijinja/` — **Grand Experiment B**: Minimal patch (`minijinja_tiered_jit.patch`), `overlay/minijinja/src/vm/jit.rs`, `setup_minijinja.sh`, `mj_bench/` (B1–B5 interleaved benchmarks), and raw Gate 1/2 + B1–B5 `logs/`.
- `experiments/realworld_web/` — **Real-World Part 2B Web Matrix**: 8-way HTTP benchmark (`run_all_8.py`) comparing Axum + Tokio, Javalin + Virtual Threads, Cranelift, and Embedded/FFM Java 25 C2 over a 200-op rule × 200-row SQLite WAL dashboard.
- `experiments/run20_tiered_zipf/` — **Run 20**: Tiered AOT+JIT Zipfian multi-tenant benchmark (`tiered_zipf/` for Rust AOT vs. Java 25 C2 ClassFile JIT + `DumpWorkloads`, and `cranelift/` for Rust AOT vs. Cranelift 0.116).
- `experiments/run21_pgo_deopt/` — **Run 21**: Speculative PGO & deoptimization cliff across monomorphic, bimorphic, and megamorphic phases (Rust `dyn`/enum/Cranelift vs. Java 25 C2).
- `experiments/run22_simd_showdown/` — **Run 22**: SIMD vector-width & DRAM bandwidth showdown (Rust scalar/explicit AVX vs. Java 25 C2 AutoVec & Panama Vector API).
- `reports/` — Saved markdown reports and figures (`Grand_Experiment_A_TPCH_Report.md`, `minijinja_tiered_jit_report.md`, `rust_java_hybrid_benchmarks.md`, `compile_cliff_phase_diagram.png`).
- `results/` — Saved benchmark results (`grand_exp_a_xeon_linux.json` from the 2-vCPU Xeon Sapphire Rapids AVX-512 run, and `grand_exp_a_windows_avx2.json` from the Windows AVX2 replication run). New runs write to `results/grand_exp_a_results.json`.

## Running Experiments

> All Rust targets automatically compile with `RUSTFLAGS="-C target-cpu=native"` (plus `-Wl,-rpath,$JAVA_HOME/lib/server` on Linux for JNI-embedding targets).

### Grand Experiment A (DataFusion Whole-Stage JIT vs. Polars & DuckDB)

`make exp-a` automatically generates normalized TPC-H SF=1 Parquet files (`lineitem.parquet`, `orders.parquet`, `lineitem_nulls.parquet`) via DuckDB (`generate_tpch_sf1.py`) into `$TPCH_DATA_DIR` (defaults to system temp dir `/tmp/tpch_sf1`) if not already present, then verifies parity and runs the suite:

```bash
make exp-a
```

Results are written to `results/grand_exp_a_results.json`.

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

And upstream workspace correctness gates inside `.work/minijinja/`:

```bash
cargo test --workspace --all-features
MINIJINJA_JIT_THRESHOLD=1 cargo test --workspace --all-features
```

### Real-World Web 8-Way Matrix (Part 2B)

```bash
make web
```

### Run 20, Run 21, Run 22

```bash
make run20
make run21
make run22
```

## Cleanup

```bash
make clean
```
