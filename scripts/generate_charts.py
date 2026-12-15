#!/usr/bin/env python3
"""Generate 4 publication-grade PNG + SVG figures for aot-jit/reports/figures/."""

import json
import os
import pathlib
import shutil
import tempfile

os.environ.setdefault("MPLCONFIGDIR", tempfile.gettempdir())

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.patches import Polygon, Rectangle
import numpy as np

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
FIG_DIR = REPO_ROOT / "reports" / "figures"
DOCS_FIG_DIR = REPO_ROOT / "docs" / "figures"
XEON_JSON = REPO_ROOT / "results" / "grand_exp_a_xeon_linux.json"

plt.rcParams.update({
    "figure.facecolor": "white",
    "axes.facecolor": "white",
    "axes.edgecolor": "#333333",
    "axes.linewidth": 0.9,
    "axes.grid": True,
    "grid.color": "#E2E6EA",
    "grid.linestyle": "--",
    "grid.linewidth": 0.7,
    "font.family": "DejaVu Sans",
    "font.size": 10,
    "axes.titlesize": 11.5,
    "axes.titleweight": "bold",
    "axes.labelsize": 10,
    "xtick.labelsize": 9,
    "ytick.labelsize": 9,
    "legend.fontsize": 8.5,
    "legend.frameon": True,
    "legend.facecolor": "white",
    "legend.edgecolor": "#CCCCCC",
})


def chart_exp_a():
    data = json.loads(XEON_JSON.read_text(encoding="utf-8"))
    queries = ["Q1", "Q_ADHOC", "Q6", "Q12"]
    q_labels = [
        "Q1\n(8 aggs, 98.5% sel.)",
        "Q_ADHOC\n(12-op unseen SQL)",
        "Q6\n(1.9% sel. filter)",
        "Q12\n(HashJoin + CASE)",
    ]
    engines = [
        ("stock_df", "Stock DataFusion 56", "#7F8C8D"),
        ("df_cranelift", "DF + Cranelift JIT", "#1B6CA8"),
        ("df_java25_c2", "DF + Java 25 C2", "#D95F02"),
        ("polars_streaming", "Polars 2.2 Streaming", "#2CA02C"),
        ("duckdb", "DuckDB 2.0", "#8E44AD"),
    ]

    fig, axes = plt.subplots(1, 2, figsize=(13.5, 5.4), sharey=False)
    panels = [
        ("warm_mem_2t", "Mode A: In-Memory (2 Threads, Warm Median)"),
        ("warm_parquet_2t", "Mode B: End-to-End Parquet (2 Threads, Warm Median)"),
    ]

    x = np.arange(len(queries))
    width = 0.155
    offsets = (np.arange(len(engines)) - (len(engines) - 1) / 2.0) * width

    for ax, (mode_key, title) in zip(axes, panels):
        mode_data = data[mode_key]
        for idx, (eng_key, eng_label, color) in enumerate(engines):
            vals = [mode_data[q][eng_key]["median_ms"] for q in queries]
            bars = ax.bar(
                x + offsets[idx],
                vals,
                width=width * 0.94,
                label=eng_label,
                color=color,
                edgecolor="#222222",
                linewidth=0.45,
                zorder=3,
            )
            for bar, v in zip(bars, vals):
                ax.text(
                    bar.get_x() + bar.get_width() / 2.0,
                    v + 2.5,
                    f"{v:.1f}",
                    ha="center",
                    va="bottom",
                    fontsize=7.2,
                    rotation=90,
                    color="#222222",
                )

        ax.set_title(title, pad=8)
        ax.set_xticks(x)
        ax.set_xticklabels(q_labels)
        ax.set_ylabel("Warm Median Latency (ms) — lower is better")
        ax.set_ylim(0, max(mode_data[q][e[0]]["median_ms"] for q in queries for e in engines) * 1.24)
        ax.spines["top"].set_visible(False)
        ax.spines["right"].set_visible(False)

    handles, labels = axes[0].get_legend_handles_labels()
    fig.legend(handles, labels, loc="upper center", ncol=5, bbox_to_anchor=(0.5, 0.97))
    fig.suptitle(
        "Grand Experiment A: TPC-H SF=1 Drop-In DataFusion Whole-Stage JIT vs. Polars & DuckDB (Xeon 2T)",
        fontsize=12.5,
        fontweight="bold",
        y=1.02,
    )
    fig.tight_layout(rect=[0, 0, 1, 0.93])
    for ext in ("png", "svg"):
        fig.savefig(FIG_DIR / f"exp_a_tpch_q1_q6_q12.{ext}", dpi=300, bbox_inches="tight")
    plt.close(fig)


def chart_run20():
    # Canonical 5-engine Intel Xeon Platinum 8481C (Linux, 2 vCPUs) Run 20 dataset
    regimes = [
        "Regime 1\nZipf B=512\n(M=200k)",
        "Regime 2\nZipf B=2048\n(M=60k)",
        "Regime 3\nZipf B=8192\n(M=20k)",
        "Regime 4\nUniform Cold\n(K=4k, B=512)",
    ]
    engines = [
        ("Pure Rust AOT (native)", [117013, 28501, 7502, 107257], [18.34, 64.64, 191.40, 17.85], "#4D4D4D"),
        ("Pure Java 25 C2 (Eager)", [39906, 11893, 3365, 13844], [377.53, 1522.23, 2887.35, 202.48], "#D95F02"),
        ("Tiered AOT + Java C2 (Gated)", [112275, 31228, 8460, 100424], [1581.89, 2048.88, 2305.53, 19.71], "#7570B3"),
        ("Pure Cranelift 0.116 (Eager)", [178903, 51211, 16104, 26445], [258.35, 302.18, 360.07, 266.13], "#66A61E"),
        ("Tiered AOT + Async Cranelift", [228834, 62272, 16822, 104650], [18.21, 47.65, 171.80, 17.94], "#1B6CA8"),
    ]

    x = np.arange(len(regimes))
    width = 0.155
    offsets = (np.arange(len(engines)) - (len(engines) - 1) / 2.0) * width

    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(14.0, 5.4))

    for idx, (label, rps, p999, color) in enumerate(engines):
        b1 = ax1.bar(
            x + offsets[idx],
            [v / 1000.0 for v in rps],
            width=width * 0.94,
            label=label,
            color=color,
            edgecolor="#222222",
            linewidth=0.45,
            zorder=3,
        )
        for bar, v in zip(b1, rps):
            lbl = f"{v/1000:.1f}k" if v >= 1000 else f"{v}"
            ax1.text(
                bar.get_x() + bar.get_width() / 2.0,
                bar.get_height() + 3.5,
                lbl,
                ha="center",
                va="bottom",
                fontsize=7.0,
                rotation=90,
            )

        b2 = ax2.bar(
            x + offsets[idx],
            p999,
            width=width * 0.94,
            label=label,
            color=color,
            edgecolor="#222222",
            linewidth=0.45,
            zorder=3,
        )
        for bar, v in zip(b2, p999):
            lbl = f"{v/1000:.2f}ms" if v >= 1000 else f"{v:.1f}"
            ax2.text(
                bar.get_x() + bar.get_width() / 2.0,
                v * 1.15,
                lbl,
                ha="center",
                va="bottom",
                fontsize=7.0,
                rotation=90,
            )

    ax1.set_title("Throughput (k req/s) — higher is better", pad=8)
    ax1.set_xticks(x)
    ax1.set_xticklabels(regimes)
    ax1.set_ylabel("Throughput (k req/s)")
    ax1.set_ylim(0, 275)
    ax1.spines["top"].set_visible(False)
    ax1.spines["right"].set_visible(False)

    ax2.set_title("Tail Latency P99.9 (µs, log scale) — lower is better", pad=8)
    ax2.set_xticks(x)
    ax2.set_xticklabels(regimes)
    ax2.set_yscale("log")
    ax2.set_ylabel("P99.9 Latency (µs, log scale)")
    ax2.set_ylim(10, 9000)
    ax2.spines["top"].set_visible(False)
    ax2.spines["right"].set_visible(False)

    handles, labels = ax1.get_legend_handles_labels()
    fig.legend(handles, labels, loc="upper center", ncol=5, bbox_to_anchor=(0.5, 0.97))
    fig.suptitle(
        "Run 20: Zipfian Multi-Tenant & Adversarial Cold Streams (Xeon 2 vCPUs) — Tiered AOT+Cranelift Sweeps Every Regime",
        fontsize=12.0,
        fontweight="bold",
        y=1.02,
    )
    fig.tight_layout(rect=[0, 0, 1, 0.93])
    for ext in ("png", "svg"):
        fig.savefig(FIG_DIR / f"run20_zipfian_tiering.{ext}", dpi=300, bbox_inches="tight")
    plt.close(fig)


def chart_run21():
    # Canonical Xeon Linux Run 21 dataset (matching docs/analytical_cost_model.md Section 5)
    phases = [
        "Phase 1\nMonomorphic\n(P50)",
        "Transition\n1 -> 2\n(Spike)",
        "Phase 2\nBimorphic\n(P50)",
        "Transition\n2 -> 3\n(Spike)",
        "Phase 3\nMegamorphic\n(P50)",
    ]
    x = np.arange(len(phases))

    series = [
        ("Java 25 C2 (interface Op[])", [6.17, 433.72, 6.21, 615.54, 26.51], "#D95F02", "o", "-"),
        ("Rust + Cranelift 0.116 (0 PGO)", [24.48, 26.11, 24.27, 22.04, 24.60], "#1B6CA8", "s", "-"),
        ("Pure Rust AOT (&dyn Op)", [48.69, 47.38, 45.76, 46.30, 45.55], "#4D4D4D", "^", "--"),
        ("Pure Rust AOT (Closed enum)", [6.10, 6.09, 6.10, 6.49, 6.10], "#2CA02C", "D", "-."),
    ]

    fig, ax = plt.subplots(figsize=(11.2, 5.4))
    for label, ys, color, marker, ls in series:
        ax.plot(
            x,
            ys,
            label=label,
            color=color,
            marker=marker,
            linestyle=ls,
            linewidth=2.2,
            markersize=7,
            zorder=4,
        )

    ax.annotate(
        "C2 Deopt Spike #1\n433.7 µs (70x vs Mono)",
        xy=(1, 433.72),
        xytext=(1.18, 340.0),
        arrowprops=dict(arrowstyle="->", color="#D95F02", lw=1.2),
        fontsize=8.5,
        color="#A63603",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.25", fc="white", ec="none", alpha=0.9),
    )
    ax.annotate(
        "C2 Deopt Spike #2\n615.5 µs (99x vs Bi)",
        xy=(3, 615.54),
        xytext=(2.05, 820.0),
        arrowprops=dict(arrowstyle="->", color="#D95F02", lw=1.2),
        fontsize=8.5,
        color="#A63603",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.25", fc="white", ec="none", alpha=0.9),
    )
    ax.annotate(
        "C2 Speculative Devirt:\n6.17 µs (7.89x > &dyn Op)",
        xy=(2, 6.21),
        xytext=(1.70, 3.85),
        ha="center",
        va="center",
        arrowprops=dict(arrowstyle="->", color="#D95F02", lw=1.1),
        fontsize=8.3,
        color="#A63603",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.2", fc="white", ec="none", alpha=0.9),
    )
    ax.annotate(
        "Cranelift (0 PGO): flat ~24.5 µs\nBeats C2 once megamorphic",
        xy=(4, 24.60),
        xytext=(3.15, 11.0),
        ha="center",
        va="center",
        arrowprops=dict(arrowstyle="->", color="#1B6CA8", lw=1.1),
        fontsize=8.3,
        color="#1B6CA8",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.2", fc="white", ec="none", alpha=0.9),
    )

    ax.set_yscale("log")
    ax.set_ylim(2.8, 1500)
    ax.set_xticks(x)
    ax.set_xticklabels(phases)
    ax.set_ylabel("Batch Latency (µs, log scale) — 10k rows/batch")
    ax.set_title("Run 21: Speculative PGO & Deoptimization Cliffs vs. Flat AOT/Cranelift Dispatch (Xeon)", pad=12)
    ax.legend(loc="upper left", ncol=2)
    ax.spines["top"].set_visible(False)
    ax.spines["right"].set_visible(False)

    fig.tight_layout()
    for ext in ("png", "svg"):
        fig.savefig(FIG_DIR / f"run21_pgo_deopt_cliff.{ext}", dpi=300, bbox_inches="tight")
    plt.close(fig)


def chart_decision_map():
    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(14.4, 5.8))

    # --- Panel A: Analytical Break-Even Phase Space (N vs R) ---
    N = np.logspace(1, 5, 400)
    r_cl_typed = 500.0 / N
    r_mj_real = 2424.0 / N
    r_java_c2 = 25000.0 / N

    # Shade Pure AOT Wins (N * R < 500)
    n_poly = np.concatenate([[10.0], N, [1e5, 10.0]])
    r_poly_low = np.concatenate([[1.0], np.clip(r_cl_typed, 1.0, 1e4), [1.0, 1.0]])
    ax1.fill(n_poly, r_poly_low, color="#F2F4F4", zorder=1)

    # Shade Tiered AOT + Async Cranelift (N * R >= 500)
    n_poly_hi = np.concatenate([[10.0], N, [1e5, 10.0]])
    r_poly_hi = np.concatenate([[1e4], np.clip(r_cl_typed, 1.0, 1e4), [1e4, 1e4]])
    ax1.fill(n_poly_hi, r_poly_hi, color="#EBF5FB", zorder=1)

    ax1.plot(N, r_cl_typed, "--", color="#1B6CA8", linewidth=2.0, label=r"Cranelift Typed-IR Cliff ($N \cdot R = 500$, Run 13)", zorder=3)
    ax1.plot(N, r_mj_real, "-", color="#0F4C81", linewidth=2.2, label=r"MiniJinja v3.1 Cranelift Cliff ($N \cdot R = 2{,}424$, Exp B5)", zorder=3)
    ax1.plot(N, r_java_c2, ":", color="#D95F02", linewidth=2.0, label=r"Java 25 HotSpot C2 Cliff ($N \cdot R = 25{,}000$)", zorder=3)

    # Verification markers on hyperbola
    pts = [
        (50, 50, "B5 (50x50: 1.00x)", (18, 180), "#0F4C81"),
        (100, 25, "B5 (100x25: 0.98x)", (180, 58), "#0F4C81"),
        (500, 5, "B5 (500x5: 0.98x)", (1050, 14), "#0F4C81"),
        (50000, 1.15, "B2a (50k x 1: 2.01x Eager)", (2200, 5.2), "#1B6CA8"),
    ]
    for px, py, lbl, (tx, ty), col in pts:
        ax1.scatter([px], [py], color=col, edgecolor="white", s=55, zorder=5)
        ax1.annotate(
            lbl,
            xy=(px, py),
            xytext=(tx, ty),
            arrowprops=dict(arrowstyle="->", color=col, lw=1.0),
            fontsize=8.0,
            color="#1A252F",
            fontweight="bold",
            bbox=dict(boxstyle="round,pad=0.18", fc="white", ec="#CCCCCC", alpha=0.92),
            zorder=6,
        )

    # TPC-H Q1 arrow near R=1 at bottom-right (pointing off-scale toward N=6M, R=1)
    ax1.annotate(
        "TPC-H Q1 (N=6M, R=1: 2.65x) ->",
        xy=(96000, 1.42),
        xytext=(5200, 2.05),
        va="center",
        arrowprops=dict(arrowstyle="->", color="#1B6CA8", lw=1.4),
        fontsize=7.7,
        color="#1B6CA8",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.20", fc="white", ec="#1B6CA8", alpha=0.94),
        zorder=6,
    )

    ax1.text(
        12.5, 5.6,
        "Pure AOT Rust / C++\n(Zero compile tax;\nup to 50x faster on one-shots)",
        fontsize=7.4,
        color="#333333",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.20", fc="white", ec="#BDC3C7", alpha=0.92),
        zorder=4,
    )
    ax1.text(
        260, 3200,
        "Tiered AOT + Async Cranelift\n(Sub-2 ms compile, 0 interpreter valley)",
        fontsize=8.6,
        color="#0F4C81",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.25", fc="white", ec="#85C1E9", alpha=0.92),
        zorder=4,
    )

    ax1.set_xscale("log")
    ax1.set_yscale("log")
    ax1.set_xlim(10, 1e5)
    ax1.set_ylim(1, 1e4)
    ax1.set_xlabel(r"Payload Size $N$ (elements / rows per invocation, log scale)")
    ax1.set_ylabel(r"Reuse Count $R$ (invocations per graph, log scale)")
    ax1.set_title("Panel A: Analytical Break-Even Phase Space ($N \\times R$)", pad=10)
    ax1.legend(loc="lower left", fontsize=7.2)
    ax1.spines["top"].set_visible(False)
    ax1.spines["right"].set_visible(False)

    # --- Panel B: 4-Regime Architecture Selector ---
    # L-shaped Pure AOT region: left band (0..3.0, 0..100) + bottom Amdahl floor (3.0..10.0, 0..12)
    aot_poly = Polygon(
        [(0.0, 0.0), (10.0, 0.0), (10.0, 12.0), (3.0, 12.0), (3.0, 100.0), (0.0, 100.0)],
        closed=True, facecolor="#F2F4F4", edgecolor="#7F8C8D", linewidth=1.0, zorder=1,
    )
    ax2.add_patch(aot_poly)

    # Tiered AOT + Async Cranelift: x=3.0..7.2, y=12..88
    ax2.add_patch(Rectangle((3.0, 12.0), 4.2, 76.0, facecolor="#EBF5FB", edgecolor="#1B6CA8", linewidth=1.1, zorder=1))

    # Rust Edge + Embedded Java 25 C2: x=7.2..10.0, y=12..88
    ax2.add_patch(Rectangle((7.2, 12.0), 2.8, 76.0, facecolor="#FDF2E9", edgecolor="#D95F02", linewidth=1.1, zorder=1))

    # Pure JIT-Only top strip: x=3.0..10.0, y=88..100
    ax2.add_patch(Rectangle((3.0, 88.0), 7.0, 12.0, facecolor="#FEF5E7", edgecolor="#B9770E", linestyle="--", linewidth=1.2, zorder=2))

    # Region Headers
    ax2.text(1.5, 93.5, "Pure AOT\n(Rust / C++)", ha="center", va="top", fontsize=9.0, fontweight="bold", color="#333333", zorder=4)
    ax2.text(5.1, 84.5, "Tiered AOT + Async Cranelift", ha="center", va="top", fontsize=9.0, fontweight="bold", color="#0F4C81", zorder=4)
    ax2.text(8.6, 84.5, "Rust Edge +\nJava 25 C2", ha="center", va="top", fontsize=8.8, fontweight="bold", color="#A63603", zorder=4)
    ax2.text(
        6.5, 94.0,
        "Pure JIT Only: Narrow niche (known-hot, long-lived compute).\nFails 4x-8x on cold / Zipfian tails.",
        ha="center", va="center", fontsize=6.5, fontweight="bold", color="#7E5109", zorder=4,
    )
    ax2.text(
        6.5, 2.1,
        "Amdahl / DRAM / Serial-Latency Floor (JIT cannot break hardware walls)",
        ha="center", va="center", fontsize=6.6, style="italic", color="#4D5656", zorder=4,
    )

    # Plotted markers with clean non-overlapping offsets (y=14% for Web Part 2B, y=5% for Web Part 1 CRUD)
    markers = [
        # Pure AOT
        (1.4, 72, "regex Literal (6.22x)", (1.4, 76.5), "#4D4D4D"),
        (1.6, 51, "TPC-H Q6 (1.9% sel.)", (1.6, 55.5), "#4D4D4D"),
        (1.5, 31, "Audio DSP (140-cyc serial)", (1.5, 35.5), "#4D4D4D"),
        (4.5, 5.0, "Web Part 1 CRUD (+1.7%)", (4.5, 7.6), "#4D4D4D"),
        (8.1, 5.0, "TPC-H Q12 (Join-bound)", (8.1, 7.6), "#4D4D4D"),
        # Tiered AOT + Async Cranelift
        (4.1, 69, "DataFusion Q1 (2.65x)", (4.1, 73.5), "#1B6CA8"),
        (6.0, 66, "Datadog VRL (47.4x)", (6.0, 70.5), "#1B6CA8"),
        (4.1, 48, "MiniJinja v3.1 (2.47x)", (4.1, 52.5), "#1B6CA8"),
        (6.0, 44, "Run 20 Zipfian (2.24x)", (6.0, 48.5), "#1B6CA8"),
        (5.1, 14.0, "Web Part 2B (+9.4%)", (5.1, 18.2), "#1B6CA8"),
        # Rust Edge + Java 25 C2
        (8.6, 58, "Run 21 Mono/Bi\nPGO (7.89x)", (8.6, 62.5), "#D95F02"),
        (8.6, 33, "Run 5 217-Rule\nHot-Swap", (8.6, 38.0), "#D95F02"),
    ]
    for mx, my, mlbl, (tx, ty), mcol in markers:
        ax2.scatter([mx], [my], color=mcol, edgecolor="white", s=48, zorder=5)
        ax2.text(
            tx, ty, mlbl,
            ha="center", va="bottom",
            fontsize=7.3, fontweight="bold", color="#1C2833",
            bbox=dict(boxstyle="round,pad=0.14", fc="white", ec="none", alpha=0.82),
            zorder=6,
        )

    ax2.set_xlim(0, 10)
    ax2.set_ylim(0, 100)
    ax2.set_xticks([1.5, 5.1, 8.6])
    ax2.set_xticklabels(["Static / Closed", "Data-Plane IR\n(SQL, HTML, VRL)", "Open OOP\n(Plugins, Hot-Swap)"])
    ax2.set_xlabel("Workload Runtime Dynamism & Type Openness")
    ax2.set_ylabel(r"Dynamic Compute Share $f_{\mathrm{dyn}}$ (% of wall time)")
    ax2.set_title(r"Panel B: 4-Regime Architecture Selector (Dynamism vs. Amdahl $f_{\mathrm{dyn}}$)", pad=10)
    ax2.grid(False)
    ax2.spines["top"].set_visible(False)
    ax2.spines["right"].set_visible(False)

    fig.suptitle(
        "Empirical Decision Map: When to Use Pure AOT vs. Tiered AOT+JIT (Cranelift / C2) vs. Pure JIT",
        fontsize=12.5,
        fontweight="bold",
        y=1.01,
    )
    fig.tight_layout(rect=[0, 0, 1, 0.96])
    for ext in ("png", "svg"):
        fig.savefig(FIG_DIR / f"aot_vs_jit_decision_map.{ext}", dpi=300, bbox_inches="tight")
    plt.close(fig)


def export_docs_figures():
    DOCS_FIG_DIR.mkdir(parents=True, exist_ok=True)
    assets = [
        "exp_a_tpch_q1_q6_q12.svg",
        "exp_a_tpch_q1_q6_q12.png",
        "run20_zipfian_tiering.svg",
        "run21_pgo_deopt_cliff.svg",
        "aot_vs_jit_decision_map.svg",
    ]
    for name in assets:
        shutil.copy2(FIG_DIR / name, DOCS_FIG_DIR / name)
    print("Exported", len(assets), "figures to", DOCS_FIG_DIR.as_posix())


def main():
    FIG_DIR.mkdir(parents=True, exist_ok=True)
    chart_exp_a()
    chart_run20()
    chart_run21()
    chart_decision_map()
    print("Generated 4 charts in", FIG_DIR.as_posix())
    export_docs_figures()


if __name__ == "__main__":
    main()
