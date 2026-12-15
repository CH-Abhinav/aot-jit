# An Analytical Cost Model for AOT vs. JIT vs. Tiered (AOT + JIT) Execution

Rather than treating AOT vs. JIT as a language preference, every win, tie, and failure across all 26 experiments is consistent with **five composable equations** built on amortization, the hardware roofline model, Amdahl's Law, Zipfian workloads, and speculative deoptimization.

---

## 1. The Single-Graph Break-Even Hyperbola ($N \times R$)

Consider a runtime-dynamic graph (SQL query, template, WAF rule, or VRL script) executed $R$ times over a payload of $N$ elements (rows, records, or samples):

* $c_{\text{AOT}}$: per-element dynamic execution time on the AOT interpreter or un-fused vectorized engine.
* $c_{\text{JIT}}$: per-element steady-state execution time after JIT specialization.
* $t_{\text{fixed}}$: non-dynamic per-invocation overhead (HTTP framing, DB I/O, Parquet decode, unfused joins).
* $C_{\text{comp}}$: one-time JIT compilation cost ($\approx 0.25\text{--}2.3\ \text{ms}$ for Cranelift; $\approx 5\text{--}15\ \text{ms}$ for JDK 25 `ClassFile` emit).
* $W_{\text{tier}}$: interpreter-valley / tier-up warmup penalty before steady-state native code installs ($W_{\text{tier}} = 0$ for Cranelift; $W_{\text{tier}} \approx 150\text{--}450\ \text{ms}$ for cold HotSpot C2).

The total wall time for Pure AOT and Pure Eager JIT are:

$$T_{\text{AOT}}(N, R) = R \cdot \left(t_{\text{fixed}} + N \cdot c_{\text{AOT}}\right)$$

$$T_{\text{JIT}}(N, R) = C_{\text{comp}} + W_{\text{tier}} + R \cdot \left(t_{\text{fixed}} + N \cdot c_{\text{JIT}}\right)$$

Eager JIT beats Pure AOT if and only if $T_{\text{JIT}} < T_{\text{AOT}}$, which cancels $t_{\text{fixed}}$ and yields the **Phase-Boundary Hyperbola**:

$$\Delta c \equiv c_{\text{AOT}} - c_{\text{JIT}} > 0 \quad \text{and} \quad N \cdot R > \frac{C_{\text{comp}} + W_{\text{tier}}}{c_{\text{AOT}} - c_{\text{JIT}}}$$

This single inequality explains two immediate regimes:
1. **No-Win Static Dominance ($\Delta c \le 0$):** Whenever AOT already has lower per-element cost (e.g., hand-tuned AVX2 literal prefilters in `regex` Case A or SIMD bitmask scans in TPC-H Q6), no finite $N \cdot R$ can ever amortize JIT.
2. **The Compile Cliff ($\Delta c > 0$):** Below the hyperbolic contour $N \cdot R = \frac{C_{\text{comp}} + W_{\text{tier}}}{\Delta c}$, Pure AOT wins—by up to $50\times$ on tiny one-shots.

### Empirical Verification (MiniJinja B5 & Run 13)
* **Real Forked `minijinja v3.1.0` (Exp B2a & B5):** Measured $c_{\text{AOT}} = 554\ \text{ns/row}$ (`27.69 ms / 50k`), $c_{\text{JIT}} = 224\ \text{ns/row}$ (`11.21 ms / 50k`), so $\Delta c = 330\ \text{ns/row}$. With Cranelift $C_{\text{comp}} \approx 0.80\ \text{ms}$ and $W_{\text{tier}} = 0$:
  $$N \cdot R > \frac{800{,}000\ \text{ns}}{330\ \text{ns/row}} \approx 2{,}424\ \text{row-iterations}$$
  **Measured B5 Eager (`T=1`) break-even contour across one order of magnitude of $N$ ($N = 50$ to $500$):**
  * $N=50,\ R=50 \implies N \cdot R = 2{,}500$: **$1.00\times$** (exact break-even)
  * $N=100,\ R=25 \implies N \cdot R = 2{,}500$: **$0.98\times$** (exact break-even)
  * $N=500,\ R=5 \implies N \cdot R = 2{,}500$: **$0.98\times$** (exact break-even)
  * $N=5{,}000,\ R=1 \implies N \cdot R = 5{,}000$: **$1.31\times$** (cleanly above cliff)
* **Standalone Typed-IR Cranelift (Run 13):** $c_{\text{AOT}} = 554\ \text{ns/row}$, $c_{\text{JIT}} = 56\ \text{ns/row}$ ($\Delta c = 498\ \text{ns/row}$), warm $C_{\text{comp}} \approx 0.25\ \text{ms}$:
  $$N \cdot R > \frac{250{,}000}{498} \approx 502\ \text{row-iterations} \quad (\text{measured: } \approx 500)$$

---

## 2. The Hardware Roofline & Serial-Latency Floor (When $\Delta c \to 0$)

To prove *why* $\Delta c$ collapses on certain workloads even after eliminating millions of virtual calls or adding 512-bit SIMD, model per-element execution time $c$ by its three hardware bottlenecks:

$$c = \max\!\left(\underbrace{\frac{b_{\text{elem}}}{B_{\text{DRAM}}}}_{\text{Memory Wall}},\;\; \underbrace{\frac{L_{\text{serial}}}{f_{\text{clk}}}}_{\text{Serial Latency Wall}},\;\; \underbrace{\frac{I_{\text{dyn}}}{\text{IPC} \cdot f_{\text{clk}}}}_{\text{Frontend / Dispatch / Compute}}\right)$$

where $b_{\text{elem}}$ is bytes moved to/from DRAM per element, $B_{\text{DRAM}}$ is effective memory bandwidth, $L_{\text{serial}}$ is the unbreakable loop-carried dependency chain in clock cycles, $I_{\text{dyn}}$ is dynamic instructions per element (dispatch, boxing, bounds checks, arithmetic), and $f_{\text{clk}}$ is clock frequency.

Runtime JIT fusion directly slashes $I_{\text{dyn}}$ (eliminating AST/bytecode dispatch) and eliminates intermediate-buffer memory passes ($b_{\text{AOT}} \to b_{\text{JIT}}$). It **cannot** break the first two terms:

1. **Serial Latency Wall (Run 17 — Audio DSP):** With 3 serial `divss` divisions and 9 IIR recurrences per sample, $L_{\text{serial}} \approx 140\ \text{cycles/sample}$ dominates both AOT and JIT. Because Sapphire Rapids' out-of-order engine hides predictable `dyn AudioNode` vtables behind stalled FP latency:
   $$c_{\text{AOT}} \approx c_{\text{JIT}} \approx \frac{L_{\text{serial}}}{f_{\text{clk}}} \implies \Delta c \to 0 \implies S_{\text{kern}} = \frac{c_{\text{AOT}}}{c_{\text{JIT}}} \approx 1.01\times\text{--}1.06\times$$
2. **DRAM Bandwidth Wall (Run 22 — 16-Op Raw Slab):** Streaming `40 bytes/row` (`32 B` read + `8 B` write) at $B_{\text{DRAM}} \approx 15.2\ \text{GB/s}$ fixes the floor at $\frac{40}{15.2 \times 10^9} \approx 2.63\ \text{ns/row}$ ($52.6\ \text{ms}$ for 20M rows). Once fused, upgrading from 256-bit AVX2 to 512-bit AVX-512 reduces $I_{\text{dyn}}$ but cannot move the memory floor (`53.13 ms` vs. `52.77 ms`, $+0.68\%$).
3. **Fusion Win (DataFusion Q1 & Polars 16-Op):** Stock vectorized engines materialize intermediate Arrow columns per operator, inflating $b_{\text{AOT}} \gg b_{\text{JIT}}$ *and* $I_{\text{dyn}}$. Whole-stage fusion cuts both simultaneously, unlocking $S_{\text{kern}} = 2.65\times$ on TPC-H Q1.

---

## 3. End-to-End Amdahl Attenuation (Why Full Apps Shrink Kernel Speedups)

Let $f_{\text{dyn}} \in [0, 1]$ be the fraction of total AOT request time spent inside the dynamic engine, and $S_{\text{kern}} = \frac{c_{\text{AOT}}}{c_{\text{JIT}}}$ be the isolated kernel speedup. In steady state, end-to-end speedup is strictly bounded by Amdahl's Law:

$$S_{\text{e2e}} = \frac{1}{(1 - f_{\text{dyn}}) + \dfrac{f_{\text{dyn}}}{S_{\text{kern}}}}$$

### Empirical Verification Across Full-Stack Workloads
* **Web Part 1 (SQLite CRUD, 640 ops/req):** HTTP + SQLite consume $>95\%$ of request time ($f_{\text{dyn}} \approx 0.03$), so even a large kernel speedup yields $S_{\text{e2e}} = 1.017\times$ (`30.8k` $\to$ `31.3k req/s`).
* **Web Part 2B (40k-op Dashboard):** Raising dynamic compute pushes $f_{\text{dyn}} \approx 0.14$, widening Cranelift's end-to-end lead to $S_{\text{e2e}} = 1.094\times$ (`7.16k` $\to$ `7.83k req/s`).
* **DataFusion TPC-H Q1 (Parquet Mode B):** With $S_{\text{kern}} = 2.65\times$ (Mode A), the measured $\approx 50\ \text{ms}$ of shared Snappy/Parquet decoding out of Stock DataFusion's `151.78 ms` ($\approx 33\%$ fixed overhead, $f_{\text{dyn}} \approx 0.67$) predicts $S_{\text{e2e}} = \frac{1}{0.33 + 0.67 / 2.65} = 1.72\times$, within $\sim 7\%$ of the measured `151.78 / 94.33 = 1.61x` (which corresponds to an effective fitted $f_{\text{dyn}} \approx 0.61$ once Parquet batch-scheduling overhead is included).
* **DataFusion TPC-H Q12 (Join-Dominated):** Unfused `HashJoinExec` consumes $>95\%$ of wall time ($f_{\text{dyn}} < 0.05$), bounding $S_{\text{e2e}} \le 1.04\times$ (measured: $1.04\times$).

---

## 4. Multi-Tenant Zipfian Tiering & Optimal Promotion Threshold $T^*$

Now consider a production service handling $M$ total requests across $K$ distinct tenant graphs (rules or templates), sorted by frequency $R_1 \ge R_2 \ge \dots \ge R_K$ with $\sum_{i=1}^{K} R_i = M$ and bounded W^X LFU code-cache capacity $C_{\text{max}}$:

* **Pure AOT Total Cost:**
  $$T_{\text{AOT}}^{\text{total}} = M \cdot N \cdot c_{\text{AOT}}$$
* **Pure Eager JIT Total Cost:**
  $$T_{\text{Eager}}^{\text{total}} = K \cdot (C_{\text{comp}} + W_{\text{tier}}) + M \cdot N \cdot c_{\text{JIT}}$$
* **Tiered AOT + Async JIT (threshold $T$, LFU cap $C_{\text{max}}$):** Let the promoted hot set be $H(T) = \{i : R_i > T \text{ and } i \le C_{\text{max}}\}$, and let $\alpha \in [0, 1]$ capture background-thread CPU contention ($\alpha \approx 0$ with spare cores; $\alpha > 0$ on saturated 2-vCPU hosts):
  $$T_{\text{Tiered}}^{\text{total}}(T) = \sum_{i \notin H(T)} R_i N c_{\text{AOT}} + \sum_{i \in H(T)} \Big( T N c_{\text{AOT}} + (R_i - T) N c_{\text{JIT}} + \alpha (C_{\text{comp}} + W_{\text{tier}}) \Big)$$

### Proof That Tiered (AOT + JIT) Strictly Dominates Both Extremes

1. **Optimal Promotion Threshold ($T^*$):** Promoting graph $i$ reduces total work if and only if its remaining $(R_i - T)$ executions pay back its compilation and warmup cost:
   $$(R_i - T) \cdot N \cdot \Delta c > C_{\text{comp}} + W_{\text{tier}} \implies T^* = \left\lceil \frac{C_{\text{comp}} + W_{\text{tier}}}{N \cdot (c_{\text{AOT}} - c_{\text{JIT}})} \right\rceil$$
2. **Tiered vs. Pure AOT (Zipfian Traffic, $s > 1$):** Whenever $H(T^*) \neq \emptyset$, every graph $i \in H(T^*)$ satisfies $R_i > T^*$ and contributes strictly positive net savings, so:
   $$T_{\text{Tiered}}^{\text{total}}(T^*) < T_{\text{AOT}}^{\text{total}}$$
   while on **all-cold adversarial traffic** ($\max_i R_i < T^*$), $H(T^*) = \emptyset$ and $T_{\text{Tiered}}^{\text{total}} = T_{\text{AOT}}^{\text{total}}$ (zero regression).
3. **Tiered vs. Pure Eager JIT:** Subtracting $T_{\text{Tiered}}$ from $T_{\text{Eager}}$ shows Pure Eager JIT loses whenever the cold tail ($i \notin H$) wastes more compile time than the hot head ($i \in H$) loses during its first $T^*$ Tier-0 runs:
   $$\sum_{i \notin H(T^*)} \Big((C_{\text{comp}} + W_{\text{tier}}) - R_i N \Delta c\Big) > \sum_{i \in H(T^*)} T^* N \Delta c$$
   Because Zipfian distributions ($s \approx 1.25$) place $80\%\text{--}95\%$ of unique keys $K$ in the long tail where $R_i \ll T^*$, the left-hand side dominates massively—and **LFU admission** ($i \le C_{\text{max}}$) guarantees zero cache thrashing when $K > C_{\text{max}}$.

### Empirical Verification of $T^*$ (Run 20 — 16-Op Filtered Rules)
Using Cranelift $C_{\text{comp}} \approx 250\ \mu\text{s}$, $W_{\text{tier}} = 0$, and measured per-batch savings $N \cdot \Delta c$:

| Batch Size $B$ | Rust AOT P50 | Cranelift P50 | Saving $N \cdot \Delta c$ | Formula $T^* = \lceil 250 / (N\Delta c) \rceil$ | Empirical Sweet Spot (Run 20) |
| :--- | :---: | :---: | :---: | :---: | :---: |
| $B = 512$ | $8.28\ \mu\text{s}$ | $3.55\ \mu\text{s}$ | $4.73\ \mu\text{s}$ | **$53$** | $T = 30\text{--}100$ (`228.8k req/s`) |
| $B = 2{,}048$ | $34.79\ \mu\text{s}$ | $12.49\ \mu\text{s}$ | $22.30\ \mu\text{s}$ | **$12$** | $T = 15$ (`62.3k req/s`) |
| $B = 8{,}192$ | $133.10\ \mu\text{s}$ | $47.62\ \mu\text{s}$ | $85.48\ \mu\text{s}$ | **$3$** | $T = 5$ (`16.8k req/s`) |

For **Java 25 C2** at $B = 512$, the Tier-0 interpreter valley plus C2 compile adds $C_{\text{comp}} + W_{\text{tier}} \approx 1{,}500\ \mu\text{s}$ with $\Delta = 3.33\ \mu\text{s}$, predicting $T_{\text{C2}}^* \approx 450$—explaining why `T=300` was right at the break-even edge (`1,781 ms` vs. Rust AOT `1,709–1,744 ms`) while Cranelift ($T^* \approx 53$) ran $2.04\times$ faster.

---

## 5. Speculative PGO vs. Deoptimization Inequality (Cranelift vs. HotSpot C2)

For an open polymorphic call site observing $k$ distinct receiver types over $M$ batches with $D$ runtime type-shift (deoptimization) events:

$$k \le 2 \quad \text{and} \quad M \cdot \left(t_{\text{indirect}} - t_{\text{spec}}\right) > D \cdot C_{\text{deopt}} + W_{\text{C2}}$$

* **If $k \le 2$ (Monomorphic / Bimorphic):** HotSpot C2 beats non-PGO Cranelift `call_indirect` whenever the steady-state devirtualization gain outweighs the uncommon-trap deoptimization cost $C_{\text{deopt}}$.
  * **Run 21 Verification:** $t_{\text{indirect}} = 24.48\ \mu\text{s}$, $t_{\text{spec}} = 6.17\ \mu\text{s}$ ($\Delta = 18.31\ \mu\text{s/batch}$), and each phase shift costs $C_{\text{deopt}} \approx 434\text{--}616\ \mu\text{s}$ spike plus $\sim 5$ interpreter batches ($\approx 1{,}600\ \mu\text{s}$ total). Amortizing one deopt event requires only:
    $$M_{\text{recover}} = \left\lceil \frac{1{,}600}{18.31} \right\rceil \approx 88\ \text{batches}$$
    —whereas any latency-critical SLA that cannot tolerate $70\times\text{--}99\times$ tail spikes ($434\text{--}616\ \mu\text{s}$) must reject speculative deoptimization regardless of mean throughput.
* **If $k > 2$ (Megamorphic):** HotSpot exceeds its `TypeProfileWidth = 2` inline cache and falls back to virtual dispatch ($t_{\text{C2,mega}} = 26.51\ \mu\text{s} > t_{\text{indirect}} = 24.60\ \mu\text{s}$), making non-PGO Cranelift strictly faster with zero deopt spikes.

---

## Summary Decision Rule (At a Glance)

| Condition | Optimal Paradigm |
| :--- | :--- |
| $\Delta c \le 0$ *(SIMD prefilter)* **or** $c \approx \max(b/B_{\text{DRAM}}, L_{\text{serial}}/f_{\text{clk}})$ **or** $f_{\text{dyn}} \ll 1$ **or** $N \cdot R < \frac{C_{\text{comp}}}{\Delta c}$ | **Pure AOT (Rust / C++)** |
| $\Delta c > 0$ **and** $f_{\text{dyn}}$ significant **and** ($K$ multi-tenant / unknown $R_i$ / cold risk) **and** self-contained data-plane IR | **Tiered Rust AOT + Async Cranelift** with $T^* = \left\lceil\frac{C_{\text{comp}}}{N\Delta c}\right\rceil$ & LFU cache |
| Open polymorphic OOP hierarchy with $k \le 2$ hot receivers, $M > D \cdot C_{\text{deopt}} / \Delta t$, or live `URLClassLoader` hot-swap (with Rust at the network/memory edge) | **Rust Front-Door + Embedded Java 25 C2** |
