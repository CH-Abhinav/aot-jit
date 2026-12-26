# Research Compendium (`MIT License`)

> **License:** All research documents, proofs, notes, reports, figures, and saved datasets in `research/`, `docs/`, `reports/`, and `results/` are licensed under the **[MIT License](../LICENSE-MIT)**.
> All source code, benchmark harnesses, scripts, build files, and CI workflows (`experiments/`, `scripts/`, `Makefile`, `.github/`) are licensed under the **[Apache License, Version 2.0](../LICENSE-APACHE)**.

This directory keeps the two theoretical papers **strictly bifurcated** from each other and from the empirical systems benchmark suite in [`../experiments/`](../experiments/).

## Paper Tracks

| Track | Document | Status | Scope |
| :--- | :--- | :--- | :--- |
| **Paper 1** | [`paper1_hybrid_partition_law/universal_hybrid_partition_law_v83.md`](paper1_hybrid_partition_law/universal_hybrid_partition_law_v83.md) | **Final Locked (v8.3)** | *The Universal Hybrid Partition Law of AOT-JIT Systems* — $S(\phi)$, exact discrete-primary theory, $s=1$ and $s=2$ phase transitions, Poissonized stability floor, Yao unknown-horizon floor vs. known-horizon ETC, heterogeneous $(\Omega_k, q_k)$, multi-tier collapse, offline QKP, Z3 SMT (35/35 UNSAT), and canonical Xeon 8481C 5-suite validation. |
| **Paper 2** | [`paper2_causal_specialization/laws_of_causal_specialization.md`](paper2_causal_specialization/laws_of_causal_specialization.md) | **In Progress (Draft / WIP)** | *The Laws of Causal Specialization* — **Still in process.** Information-theoretic foresight limits $\eta^*(s, B)$ (Computational Light Cone Law, $B_{\text{crit}}(s)$, Event-Horizon freeze, inverse-square law), Dynamical World Drift & Lindy Survival ($\binom{\gamma}{1/s}\gamma^{-1/s}$, $s\cdot\gamma=1$ hyperbola, freezing phase transition), blind HiGHS LP verification, and initial Xeon 8481C Cranelift validation. |

## Related Research & Empirical Artifacts (Also MIT-Licensed)

- [`../docs/analytical_cost_model.md`](../docs/analytical_cost_model.md) — Concise 5-equation engineering cost model linked to the benchmark suite.
- [`../reports/Grand_Experiment_A_TPCH_Report.md`](../reports/Grand_Experiment_A_TPCH_Report.md) — Apache DataFusion 56.0 `WholeStageJitRule` vs. Polars & DuckDB (TPC-H SF=1).
- [`../reports/minijinja_tiered_jit_report.md`](../reports/minijinja_tiered_jit_report.md) — Forked `minijinja` v3.1.0 tiered async Cranelift JIT (525/525 upstream tests, LFU-256, B5 sweep).
- [`../reports/rust_java_hybrid_benchmarks.md`](../reports/rust_java_hybrid_benchmarks.md) — Archived Runs 1–19 and Section 8 native-ISA/flag audits.
- [`../results/`](../results/) — Saved Grand Experiment A JSON datasets (`grand_exp_a_xeon_linux.json`, `grand_exp_a_windows_avx2.json`).

## Reproducibility Note on New Theoretical Harnesses

The theory documents reference external verification/benchmark artifacts (`verify_v8.py`, `m1_xeon_v82.json`, `verify_light_cone.py`, `light_cone_silicon_bench.rs`, `verify_world_drift.py`, `Phase1.lean`–`Phase3.lean`) from the research drafts. Those scripts and raw JSON outputs have **not** yet been vendored into this repository; only the empirical systems suites under `experiments/` are currently built and gated in CI.
