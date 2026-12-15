#!/usr/bin/env python3
"""Generate publication-grade PNG + SVG figures for aot-jit/reports/figures/."""

import json
import os
import pathlib
import tempfile

os.environ.setdefault("MPLCONFIGDIR", tempfile.gettempdir())

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
FIG_DIR = REPO_ROOT / "reports" / "figures"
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

        ax.set_title(title, pad=10)
        ax.set_xticks(x)
        ax.set_xticklabels(q_labels)
        ax.set_ylabel("Warm Median Latency (ms) — lower is better")
        ax.set_ylim(0, max(mode_data[q][e[0]]["median_ms"] for q in queries for e in engines) * 1.24)
        ax.spines["top"].set_visible(False)
        ax.spines["right"].set_visible(False)

    handles, labels = axes[0].get_legend_handles_labels()
    fig.legend(handles, labels, loc="upper center", ncol=5, bbox_to_anchor=(0.5, 0.99))
    fig.suptitle(
        "Grand Experiment A: TPC-H SF=1 Drop-In DataFusion Whole-Stage JIT vs. Polars & DuckDB (Xeon 2T)",
        fontsize=12.5,
        fontweight="bold",
        y=1.05,
    )
    fig.tight_layout(rect=[0, 0, 1, 0.91])
    for ext in ("png", "svg"):
        fig.savefig(FIG_DIR / f"exp_a_tpch_q1_q6_q12.{ext}", dpi=300, bbox_inches="tight")
    plt.close(fig)


def chart_run20():
    # Measured Run 20 TieredZipfBench results (Windows x86-64 AVX2, JDK 25, exact parity across all 4 engines)
    regimes = [
        "Regime 1\nZipf B=512\n(M=200k)",
        "Regime 2\nZipf B=2048\n(M=60k)",
        "Regime 3\nZipf B=8192\n(M=20k)",
        "Regime 4\nUniform Cold\n(K=4k, B=512)",
    ]
    engines = [
        ("Pure Rust AOT (0-FFI)", [59987, 17275, 1951, 20890], [66.10, 143.60, 14009.70, 2841.60], "#4D4D4D"),
        ("Pure Java 25 C2 (Eager)", [22804, 6182, 841, 2662], [720.00, 1254.70, 37014.20, 16512.30], "#D95F02"),
        ("Tiered AOT+C2 (Async, no gate)", [66164, 14265, 2131, 35540], [246.20, 1249.90, 21049.10, 384.50], "#7570B3"),
        ("Tiered AOT+C2 (Latency-Gated)", [89186, 21802, 2421, 39592], [45.80, 178.70, 21539.50, 177.10], "#1B6CA8"),
    ]

    x = np.arange(len(regimes))
    width = 0.19
    offsets = (np.arange(len(engines)) - (len(engines) - 1) / 2.0) * width

    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(13.5, 5.2))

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
                bar.get_height() + 1.5,
                lbl,
                ha="center",
                va="bottom",
                fontsize=7.2,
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
            lbl = f"{v/1000:.1f}ms" if v >= 1000 else f"{v:.0f}"
            ax2.text(
                bar.get_x() + bar.get_width() / 2.0,
                v * 1.15,
                lbl,
                ha="center",
                va="bottom",
                fontsize=7.0,
                rotation=90,
            )

    ax1.set_title("Throughput (req/s) — higher is better", pad=10)
    ax1.set_xticks(x)
    ax1.set_xticklabels(regimes)
    ax1.set_ylabel("Throughput (k req/s)")
    ax1.set_ylim(0, 108)
    ax1.spines["top"].set_visible(False)
    ax1.spines["right"].set_visible(False)

    ax2.set_title("Tail Latency P99.9 (µs, log scale) — lower is better", pad=10)
    ax2.set_xticks(x)
    ax2.set_xticklabels(regimes)
    ax2.set_yscale("log")
    ax2.set_ylabel("P99.9 Latency (µs, log scale)")
    ax2.set_ylim(20, 140000)
    ax2.spines["top"].set_visible(False)
    ax2.spines["right"].set_visible(False)

    handles, labels = ax1.get_legend_handles_labels()
    fig.legend(handles, labels, loc="upper center", ncol=4, bbox_to_anchor=(0.5, 0.98))
    fig.suptitle(
        "Run 20: Zipfian Multi-Tenant & Adversarial Cold Streams — Why Eager JIT Loses and Tiering Wins",
        fontsize=12.2,
        fontweight="bold",
        y=1.04,
    )
    fig.tight_layout(rect=[0, 0, 1, 0.90])
    for ext in ("png", "svg"):
        fig.savefig(FIG_DIR / f"run20_zipfian_tiering.{ext}", dpi=300, bbox_inches="tight")
    plt.close(fig)


def chart_run21():
    # Measured Run 21 Phase-Shift & Deoptimization Cliff (Windows x86-64 AVX2, JDK 25)
    phases = [
        "Phase 1\nMonomorphic\n(P50)",
        "Transition\n1 -> 2\n(Spike)",
        "Phase 2\nBimorphic\n(P50)",
        "Transition\n2 -> 3\n(Spike)",
        "Phase 3\nMegamorphic\n(P50)",
    ]
    x = np.arange(len(phases))

    series = [
        ("Java 25 C2 (interface Op[])", [17.70, 816.90, 17.70, 863.50, 61.90], "#D95F02", "o", "-"),
        ("Rust + Cranelift 0.116 (0 PGO)", [25.30, 30.80, 26.70, 31.10, 28.60], "#1B6CA8", "s", "-"),
        ("Pure Rust AOT (&dyn Op)", [26.50, 33.60, 27.10, 52.50, 27.40], "#4D4D4D", "^", "--"),
        ("Pure Rust AOT (Closed enum)", [16.20, 16.90, 16.10, 16.60, 16.30], "#2CA02C", "D", "-."),
    ]

    fig, ax = plt.subplots(figsize=(10.8, 5.2))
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
        "C2 Deopt Spike #1\n816.9 µs (46.2x vs Phase 1)",
        xy=(1, 816.90),
        xytext=(1.18, 610),
        arrowprops=dict(arrowstyle="->", color="#D95F02", lw=1.2),
        fontsize=8.5,
        color="#A63603",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.25", fc="white", ec="none", alpha=0.85),
    )
    ax.annotate(
        "C2 Deopt Spike #2\n863.5 µs (48.8x vs Phase 2)",
        xy=(3, 863.50),
        xytext=(2.12, 920),
        arrowprops=dict(arrowstyle="->", color="#D95F02", lw=1.2),
        fontsize=8.5,
        color="#A63603",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.25", fc="white", ec="none", alpha=0.85),
    )
    ax.annotate(
        "C2 Megamorphic\n61.9 µs (2.26x slower than &dyn Op)",
        xy=(4, 61.90),
        xytext=(3.02, 135.0),
        arrowprops=dict(arrowstyle="->", color="#D95F02", lw=1.1),
        fontsize=8.2,
        color="#A63603",
        bbox=dict(boxstyle="round,pad=0.25", fc="white", ec="none", alpha=0.85),
    )
    ax.annotate(
        "Cranelift (0 PGO): flat 25.3–31.1 µs",
        xy=(2, 26.70),
        xytext=(1.55, 62.0),
        arrowprops=dict(arrowstyle="->", color="#1B6CA8", lw=1.1),
        fontsize=8.3,
        color="#1B6CA8",
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.25", fc="white", ec="none", alpha=0.85),
    )

    ax.set_yscale("log")
    ax.set_ylim(10, 1600)
    ax.set_xticks(x)
    ax.set_xticklabels(phases)
    ax.set_ylabel("Batch Latency (µs, log scale) — 10k rows/batch")
    ax.set_title("Run 21: Speculative PGO & Deoptimization Cliffs vs. Flat AOT/Cranelift Dispatch", pad=12)
    ax.legend(loc="upper left", ncol=2)
    ax.spines["top"].set_visible(False)
    ax.spines["right"].set_visible(False)

    fig.tight_layout()
    for ext in ("png", "svg"):
        fig.savefig(FIG_DIR / f"run21_pgo_deopt_cliff.{ext}", dpi=300, bbox_inches="tight")
    plt.close(fig)


def main():
    FIG_DIR.mkdir(parents=True, exist_ok=True)
    chart_exp_a()
    chart_run20()
    chart_run21()
    print("Generated charts in", FIG_DIR.as_posix())


if __name__ == "__main__":
    main()
