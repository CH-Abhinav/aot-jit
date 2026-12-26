# Empirical Benchmark Suites (`Apache-2.0`)

> **License:** All source code, benchmark harnesses, build configurations, and helper scripts in `experiments/`, `scripts/`, `Makefile`, and `.github/` are licensed under the **[Apache License, Version 2.0](../LICENSE-APACHE)**.
> All research papers, proofs, reports, figures, and saved datasets in `research/`, `docs/`, `reports/`, and `results/` are licensed separately under the **[MIT License](../LICENSE-MIT)**.

Each subdirectory below is a standalone benchmark suite with its own `Cargo.toml` / `Cargo.lock` (no root Cargo workspace):

- [`grand_exp_a_datafusion/`](grand_exp_a_datafusion/) — Drop-in Apache DataFusion 56 whole-stage JIT (`WholeStageJitRule`) vs. Polars 2.2 & DuckDB 2.0 on TPC-H SF=1.
- [`grand_exp_b_minijinja/`](grand_exp_b_minijinja/) — Tiered async Cranelift JIT patch and overlay for `mitsuhiko/minijinja` v3.1.0 plus `mj_bench/` (`B1–B5`) and Gate 1/2 logs.
- [`realworld_web/`](realworld_web/) — 8-way Axum / Javalin / Cranelift / Panama FFM SQLite WAL HTTP server matrix.
- [`run20_tiered_zipf/`](run20_tiered_zipf/) — Tiered AOT + JIT Zipfian multi-tenant benchmark (`tiered_zipf/` and `cranelift/`).
- [`run21_pgo_deopt/`](run21_pgo_deopt/) — Speculative PGO & deoptimization cliff benchmark (Rust `&dyn`/`enum`/Cranelift vs. Java 25 C2).
- [`run22_simd_showdown/`](run22_simd_showdown/) — SIMD vector-width & DRAM bandwidth showdown (Rust AOT / Cranelift vs. Java 25 Panama Vector API).
