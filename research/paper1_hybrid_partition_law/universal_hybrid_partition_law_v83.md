# The Universal Hybrid Partition Law of AOT-JIT Systems
## Complete Plain-English Guide, Audit-Clean Proofs, Formal Verification & Xeon Silicon Validation (v8.3 — Final Locked)

> **Status: FINAL LOCKED (v8.3)** — This is **Paper 1**, kept strictly separate from **Paper 2** ([`laws_of_causal_specialization.md`](../paper2_causal_specialization/laws_of_causal_specialization.md), which is **in progress**).
>
> **License:** Licensed under the **[MIT License](../../LICENSE-MIT)** (all research content). Code and benchmark harnesses in this repository are licensed separately under the **[Apache License, Version 2.0](../../LICENSE-APACHE)**.

> **Document Scope & Launch Note:** This is the complete master technical reference and plain-English study guide uniting the frozen `v8.2` mathematical theory, all formal/Monte Carlo verification results, and the canonical zero-throttle **Intel Xeon Platinum 8481C** 5-suite silicon run (`m1_xeon_v82.json`). *(For the 12-page SIGMETRICS / ASPLOS / PLDI LaTeX submission, the casual plain-English intuition boxes here become 1–2 sentence Remarks, Part 0.2 condenses into a notation table, and Part IV offline QKP moves to an Appendix—while these intuition boxes directly power the companion engineering blog post and GitHub README.)*
>
> **Final v8.3 Audit-Clean Verification:**
> * **All 11 Theorems, Lemmas, Propositions & Proofs Line-Checked:** Every formula, sign, domain condition, and boundary qualifier verified by hand (`v8.2` frozen) + **35/35 Z3 SMT (UNSAT)** + **SymPy/C/Java** + **5/5 `verify_v8.py` PASS** *(Lean 4 scripts `Phase1.lean`–`Phase3.lean` drafted with zero `sorry`s, pending local `lake build`).*
> * **All 5 Empirical Referee Clarifications Applied:** Corrected $\Omega_k$ (`+76.5%`) vs. $N_k$ (`+58.4%` at $s = 1$, `+64.1%` continuous / `+63.5%` sampled at $s = 1.25$) weighting in Section 3.3; added explicit finite-$\rho$ and $\rho \to \infty$ reference columns to Suites `m1a` and `m1b`; explained the `E2EReg` vs. `CmpReg` (`q_live > q_cal`) gap, $s = 0.50$ (`106.88%`), `Alg1` outperforming `Formula`, and `sphi` `T=720` flat peak; and framed `m1b_pois` honestly as a qualitative silicon check alongside `verify_v8.py`'s exact quantitative proof.

---

# PART 0: Plain-English Master Map (Understand the Whole Paper in 5 Minutes)

## 0.1 The Core Idea in 3 Sentences

1. **Amdahl's Law (1967)** treats accelerating part of your program as free, so it always advises *"accelerate 100% of whatever you can."*
2. **In real AOT + JIT software, JIT is NOT free:** every function, SQL query, or HTML template you JIT-compile costs compile time ($\Omega$) and warmup delay (running slow AOT hits while you wait to be sure it is hot). If you JIT too much of the cold tail, net speedup drops **below $1\times$ (slower than Pure AOT)**.
3. **Our Universal AOT-JIT Proportion Law $S(\phi)$** gives the exact formula for speedup as a function of how much work ($\phi$) you route to JIT vs. AOT ($1 - \phi$)—proving where the speedup curve peaks, two phase transitions ($s = 1$ and $s = 2$) that govern online tiering, an unbreakable unknown-horizon lower bound (Yao Minimax), and how **Known-Horizon Explore-Then-Compile** shatters that bound on real silicon.

### Side-by-Side Comparison to Famous Scaling Laws

| Scaling Law | Knob You Turn | What Pulls Performance Down | Shape of the Curve |
| :--- | :--- | :--- | :--- |
| **Amdahl's Law (1967)** | Number of CPUs $P$ | Serial fraction $1 - p$ | Strictly increasing; never collapses. |
| **Gunther's USL (1993)** | Number of CPUs $P$ | Contention + cache coherency | Peaks at $P^*$, then bends down. |
| **Universal AOT-JIT Proportion Law** | JIT work share $\phi \in [0, p]$ | Warmup tax $\phi_{\text{warm}}(\phi)$ + compile blowup $\epsilon_0 k(\phi)$ | **Peaks at optimal split $(1 - \phi^*, \phi^*)$, then crashes below $1\times$ as $\phi \to p$.** |

---

## 0.2 Plain-English Symbol Dictionary

| Symbol | Name | Plain-English Meaning | Example From Our Xeon Run |
| :--- | :--- | :--- | :--- |
| $K$ | Catalog size | Total number of distinct queries / templates / rules | $K = 20{,}000$ rules |
| $M$ | Total traffic | Total requests across all $K$ rules in the window | $M = 1{,}000{,}000$ requests |
| $R_k$ | Frequency of rank $k$ | How many times the $k$-th hottest rule runs | $R_1 = 100{,}000$, $R_{10000} = 2$ |
| $s$ | Zipf skew exponent | How concentrated traffic is. Small $s$ ($0.5$) = flat/spread out; $s = 1$ = classic 80/20; big $s$ ($2.0$) = top few rules dominate. | Swept $s \in [0.0, 2.5]$ |
| $c_{\text{AOT}}, c_{\text{JIT}}$ | Per-unit cost | CPU time per row in AOT vs. JIT | `AOT = 1.30 us`, `JIT = 0.10 us` |
| $S_0$ (or $S_{\text{kern}}$) | Kernel speedup | Steady-state JIT speedup once compiled ($c_{\text{AOT}}/c_{\text{JIT}}$) | $S_{\text{kern}} = 12.53\times$ |
| $q$ | Savings per call | Time saved per call once compiled ($N(c_{\text{AOT}} - c_{\text{JIT}})$) | $q = 1.19\,\mu\text{s/call}$ |
| $\Omega$ | Compile tax | One-time CPU cost to JIT-compile a rule (+ tier-up/deopt tax) | $\Omega = 141.5\,\mu\text{s}$ |
| $\theta = \Omega / q$ | **Break-even hits** | Calls a rule needs just to pay back its compile cost | $\theta = 141.5 / 1.19 \approx 119$ hits |
| $\rho = A / \theta$ | **Profitability ratio** | How many times hotter the #1 rule ($A = R_1$) is than break-even $\theta$ | $\rho = 40$ to $10{,}000$ |
| $p$ | Specializable share | Fraction of total app CPU time that *could* benefit from JIT ($1 - p$ is pinned I/O, DRAM wall, or SIMD) | DataFusion Q1 Parquet: $p \approx 0.67$ |
| $\phi \in [0, p]$ | **JIT bundle share** | Fraction of total app work routed to JIT (leaving $1 - \phi$ in AOT) | $s = 1.50$ peak: $\phi^* = 0.944$ |
| $T$ | Promotion threshold | Rule: *"Run in AOT for the first $T$ hits; JIT-compile on hit $T + 1$."* | Optimal $T_{\text{asy}} = \theta / s$ |
| $\beta = \hat{T} / T_{\text{asy}}$ | Threshold error factor | Multiplicative threshold error ($\beta < 1$ = too eager; $\beta > 1$ = too conservative) | Swept $\beta \in [0.1, 10.0]$ |
| $\lambda_{\text{asy}}^*$ | Minimax safety shift | Multiplier hedging an uncertain threshold ($> 1$ leans AOT; $< 1$ leans JIT) | At $s = 1.25, R_u = 3$: $\lambda^* = 1.125$ |

---

## 0.3 All 11 Theorems & Canonical Xeon 8481C Silicon Evidence (One-Glance Map)

| Theorem | Plain-English Takeaway | Canonical Xeon 8481C Silicon / Formal Proof (v8.3) |
| :--- | :--- | :--- |
| **Thm 1.0 & Cor 1.1** *(Proportion Law $S(\phi)$)* | Speedup peaks at an optimal AOT/JIT split $(1 - \phi^*, \phi^*)$ and crashes below $1\times$ if you eagerly JIT the cold tail. At $s = 1$ you get an interior split; for $s < 1$, online warmup traps $(1 - s^{1/s})$ of oracle JIT work in AOT forever. | **`sphi` suite:** Peaks at `1.465x` ($s = 1.0$) and `4.000x` ($s = 1.5$), then Pure Eager collapses to `0.632x`, `0.220x`, and `0.655x` (matching blind formula within `2.66%–5.44%`). |
| **Lem 2.1 & Thm 2.2** *(Exact Discrete & Continuous Optima)* | The best discrete threshold always sits on a frequency boundary $R_{k+1}$ ($T = 0$ feasible iff $C_{\max} = K$). Even for $0 < s < 1$, discrete marginal gains are strictly unimodal, guaranteeing a clean finite global candidate set. | Verified by **Z3 SMT (UNSAT)**, **SymPy/C**, and `Phase2.lean`/`Phase3.lean` (drafted, `0 sorry`). |
| **Thm 2.3a/b & Cor 2.3c** *($s = 1$ Efficiency Transition)* | Online thresholding sets $T^* \approx \theta/s$. For $s \ge 1$, relative regret vs. an offline oracle drops to $0\%$; for $0 < s < 1$, an irreducible gap $1 - s^{1/s}$ remains forever ($75\%$ at $s = 0.5$). | **`m1a` suite:** Relative regret plunges from `106.88%` ($s = 0.50$, finite-$\rho$ pred `77.7%`) $\to$ `26.77%` ($s = 1.00$) $\to$ `0.85%` ($s = 2.00$); zero-prior **Alg 1** hits `0.71%`. |
| **Thm 2.4** *($s = 2$ Asymmetry Flip & Minimax)* | Guessing $T$ too eager ($\beta < 1$) hurts strictly worse at leading order for $0 < s < 2$; at $s = 2$ both errors hurt equally ($1.000\times$ as $\rho \to \infty$); for $s > 2$ it **flips** and being too conservative hurts worse. | **`m1b` suite ($r = 10\times$):** `CmpReg` Eager/Cons flips `5.298x` (`0.80`) $\to$ `1.918x` (`1.25`) $\to$ `0.961x` (`2.00`, realized-$\beta$ pred `0.968x`, `-0.7%` err) $\to$ **`0.866x`** (`2.50`; raw E2E `0.597x`). |
| **Thm 3.1** *(Poissonized Stochastic Law & Stability Floor)* | Under random Poisson traffic, the exact best integer threshold is $T_{\text{Pois}}^* = \lfloor \theta/s \rfloor$ for any finite $\theta$. Setting $T \le 1/s - 1$ triggers a diverging cold-tail compile storm; finite $\theta$ adds an $O(\theta^{-1})$ negative tilt at $s = 2$. | **Quantitative:** `verify_v8.py` exact Mellin + Monte Carlo (`z = 0.99`, exact stability floor divergence). **Qualitative silicon check (`m1b_pois`):** E2E = `0.984x`, CmpReg = `0.985x` (directionally $< 1\times$ within `live_omega` drift). |
| **Thm 3.2** *(Yao Minimax Impossibility vs. ETC)* | Without knowing total horizon $M$, **no causal randomized global-clock algorithm** can beat $1 - s^{1/s}$ for $0 < s < 1$. When $M$ is known (batch/ETL), **Explore-Then-Compile (ETC)** shatters the wall and drives regret to $0\%$ as $\sqrt{2(1 - s)/(s^3 \theta)}$. | **`m1a` ETC live on silicon:** Shatters $s < 1$ wall by `2.74x–4.24x`: `106.88% -> 39.01%` ($s = 0.50$), `71.52% -> 16.87%` ($s = 0.70$), `42.01% -> 11.17%` ($s = 0.85$). |
| **Thm 3.3** *(Heterogeneous Costs & AM-GM Penalty)* | Normalizing each rule's threshold ($T_k = \theta_k/s$) preserves all laws identically under arbitrary $(\Omega_k, q_k)$ heterogeneity. Forcing one global threshold pays a strict Jensen / AM-GM penalty ($\ln(\text{AM}_q / \text{GM}_q)$ at $s = 1$). | **`m1c` suite (`LogUniform[32, 3200]`):** Work-weighted tiering cuts regret `16.75% -> 9.52%`: empirical global penalty **`+75.8%`** vs. **`+64.1%`** continuous exact (`+63.5%` finite sample). |
| **Thm 3.4** *(Multi-Tier JIT & Tier Collapse)* | An $L$-tier ladder decouples into $L$ independent 2-tier problems when $\theta_1 < \cdots < \theta_L$. For profile-independent ladders, any tier violating $\theta_m < \theta_{m+1}$ collapses to **zero window**—deleting it strictly increases net gain. | **`verify_v8.py` Test 5:** Exact decoupling (`0.00` err) and exact collapse `(112, 112)` with `+28,191` skip gain ($\ge N(T^*)\Omega_1 = +22,920$). |
| **Props 1.0, 1.1 & Thm 1.2** *(Offline Constrained Partitioning)* | With known frequencies, RAM budgets, tail SLAs, and cross-region interactions, partitioning is a 0-1 QKP with a $2\varepsilon_3$ residual bound, a correlation-safe SLA union bound, and exact **LFU** optimality under homogeneity. | **DataFusion 56** (`2.65x` Q1), **MiniJinja 3.1** (`525/525` tests, LFU-256 `0` evictions, `1.84x` Zipf), **Z3 SMT** (`11/11` UNSAT). |

---

# PART I: The Universal AOT-JIT Proportion Law ($S(\phi)$)

## 1.1 General Distribution-Agnostic Derivation

> **Plain-English Intuition (Theorem 1.0):** Suppose your whole application takes `100 s` in Pure AOT, and you JIT-compile a subset $U$ covering fraction $\phi = 60\%$ (`60 s`) of that work at $S_0 = 10\times$ steady-state speedup.
> * **Amdahl's Law** predicts $40 + 60/10 = 46\text{ s}$ ($2.17\times$).
> * **Theorem 1.0** accounts for the two real JIT bills: (1) **Online Warmup Tax** $(1 - S_0^{-1})\phi_{\text{warm}}$ while hot regions run slow AOT before crossing $T$, and (2) **Compilation Tax** $\epsilon_0 k(\phi)$ across all $k(\phi)$ compiled regions (minus any fusion synergy $\gamma_{\text{int}}$). Pushing $\phi \to p$ explodes $k(\phi)$ into the cold tail and bends speedup below $1\times$.

### Axiom 1.1 (Exclusive Self-Time Accounting)
Decompose an application over a stationary workload window into a roofline-pinned baseline work $W_{\text{fixed}} \ge 0$ (I/O, DRAM bandwidth, or serial latency chains where specialization yields $\Delta c \le 0$) plus $K \ge 1$ **mutually exclusive execution regions** $\mathcal{U} = \{1, \ldots, K\}$. Every CPU cycle in a nested call chain is attributed strictly to the innermost active region, preventing double-counting.

For each region $i \in \mathcal{U}$, let $R_i \ge 0$ be its invocation count, $N_i > 0$ its average work units per invocation, $c_i^{\text{AOT}} > 0$ and $c_i^{\text{JIT}} > 0$ its steady-state exclusive CPU service times per unit under AOT and JIT, $\Delta c_i \equiv c_i^{\text{AOT}} - c_i^{\text{JIT}}$, and $\Omega_i \ge 0$ its total specialization tax (compilation CPU work, tier-up penalty, and expected deoptimization recovery). Total pure-AOT CPU service work is:
$$W_{\text{AOT}} = W_{\text{fixed}} + \sum_{i=1}^{K} R_i N_i c_i^{\text{AOT}}$$
Define the specializable workload fraction $p \equiv \frac{1}{W_{\text{AOT}}} \sum_{i=1}^{K} R_i N_i c_i^{\text{AOT}} \in (0, 1]$ and per-region AOT work shares $w_i \equiv R_i N_i c_i^{\text{AOT}} / W_{\text{AOT}}$, so $\sum_{i=1}^{K} w_i = p$.

### Theorem 1.0 (Universal AOT-JIT Proportion Law)
Suppose a hybrid partition promotes a subset $U \subseteq \mathcal{U}$ covering **JIT bundle proportion** $\phi \equiv \sum_{i \in U} w_i \in [0, p]$ of total application work (leaving proportion $1 - \phi$ strictly in AOT), where each promoted region $i \in U$ executes $T_i \in [0, R_i]$ warmup invocations in AOT before switching to JIT. Let $\Gamma_{\text{net}}(U)$ denote the net cross-region interaction gain (positive for fusion/inlining synergy, negative for I-cache or compiler-thread interference).

1. **General Heterogeneous Form:** With per-region steady-state speedups $S_i \equiv c_i^{\text{AOT}}/c_i^{\text{JIT}}$, warmup share $w_i^{\text{warm}} \equiv T_i N_i c_i^{\text{AOT}}/W_{\text{AOT}}$, normalized compile tax $\epsilon_i \equiv \Omega_i / W_{\text{AOT}}$, and normalized interaction $\gamma_{\text{int}}(U) \equiv \Gamma_{\text{net}}(U)/W_{\text{AOT}}$, aggregate CPU-work speedup is:
   $$S(U) = \frac{W_{\text{AOT}}}{W_{\text{hybrid}}(U)} = \frac{1}{(1 - \phi) + \sum_{i \in U} \frac{w_i}{S_i} + \sum_{i \in U} \left(1 - \frac{1}{S_i}\right) w_i^{\text{warm}} + \sum_{i \in U} \epsilon_i - \gamma_{\text{int}}(U)}$$
2. **Homogeneous Prefix-Threshold Proportion Form:** Assume promoted and candidate regions share homogeneous steady-state speedup $S_0 \equiv c_{\text{AOT}}/c_{\text{JIT}} > 1$, unit compile-cost fraction $\epsilon_0 \equiv \Omega / W_{\text{AOT}} > 0$, uniform threshold $T_i = T$, and **homogeneous per-invocation AOT work $N_i c_i^{\text{AOT}} = \bar{w}_{\text{hit}}$**. *(Scope qualifier: ordering $U$ as the hottest frequency prefix is guaranteed optimal for a fixed bundle proportion $\phi$ only under homogeneous $N_i c_i^{\text{AOT}}$; when $N_i c_i^{\text{AOT}}$ varies across regions, $U$ must instead be ordered by work share $w_i = R_i N_i c_i^{\text{AOT}}/W_{\text{AOT}}$, as proved in Theorem 3.3 and validated in M1-C.)* Letting $k(\phi) \equiv |U|$ be the minimum number of regions required to cover work proportion $\phi$ (the inverse concentration curve of the workload) and $\phi_{\text{warm}}(\phi) \equiv \sum_{i \in U} w_i^{\text{warm}}$:
   $$\boxed{\;S(\phi) = \frac{1}{\underbrace{(1 - \phi) + \frac{\phi}{S_0}}_{\text{Amdahl Baseline}} + \underbrace{\left(1 - \frac{1}{S_0}\right)\phi_{\text{warm}}(\phi)}_{\text{Online Warmup Tax}} + \underbrace{\epsilon_0\,k(\phi)}_{\text{Compilation Tax}} - \underbrace{\gamma_{\text{int}}(\phi)}_{\text{Interaction}}}\;}$$

**Proof.** By Axiom 1.1, total hybrid CPU work equals pure-AOT work minus steady-state savings over post-warmup invocations plus compilation taxes minus net cross-region synergy:
$$W_{\text{hybrid}}(U) = W_{\text{AOT}} - \sum_{i \in U} (R_i - T_i) N_i \big(c_i^{\text{AOT}} - c_i^{\text{JIT}}\big) + \sum_{i \in U} \Omega_i - \Gamma_{\text{net}}(U)$$
Dividing both sides by $W_{\text{AOT}}$ and substituting $\frac{R_i N_i (c_i^{\text{AOT}} - c_i^{\text{JIT}})}{W_{\text{AOT}}} = w_i(1 - S_i^{-1})$, $\frac{T_i N_i (c_i^{\text{AOT}} - c_i^{\text{JIT}})}{W_{\text{AOT}}} = w_i^{\text{warm}}(1 - S_i^{-1})$, and $1 - \sum_{i \in U} w_i = 1 - \phi$ yields:
$$\frac{W_{\text{hybrid}}(U)}{W_{\text{AOT}}} = (1 - \phi) + \sum_{i \in U} \frac{w_i}{S_i} + \sum_{i \in U} w_i^{\text{warm}}\left(1 - \frac{1}{S_i}\right) + \sum_{i \in U} \epsilon_i - \gamma_{\text{int}}(U)$$
Inverting gives Part (1). Under homogeneous $S_i = S_0$, $\epsilon_i = \epsilon_0$, and $N_i c_i^{\text{AOT}} = \bar{w}_{\text{hit}}$, each region's share $w_i \propto R_i$ is strictly monotone in $R_i$, so minimizing $k(\phi) = |U|$ (and simultaneously $\phi_{\text{warm}}(\phi) \propto k(\phi)T$) selects the hottest frequency prefix, yielding Part (2). Taking $\epsilon_0 \to 0$, $\phi_{\text{warm}} \to 0$, and $\gamma_{\text{int}} = 0$ recovers Amdahl's Law identically. $\blacksquare$

---

## 1.2 Analytic Zipf($s$) Proportion Law & Optimal Bundle Split $(1 - \phi^*, \phi^*)$

> **Plain-English Intuition (Corollary 1.1):** Plugging Zipf($s$) traffic into $S(\phi)$ prescribes the exact AOT/JIT bundle split:
> * **$s > 1$ (skewed API):** Compile a vanishing sliver of rules ($i_+/K \to 0$) and execute nearly 100% of specializable work in JIT.
> * **$s = 1$ (classic 80/20):** Clean interior split—e.g., $K = 10^6, \rho = 10^3$ prescribes an exact 50% AOT / 50% JIT split by compiling only 0.1% (1,000) of rules.
> * **$0 < s < 1$ (flat tail):** Warmup consumes fraction $(1 - s)$ of even promoted rules, trapping online JIT execution at fraction $s^{1/s}$ of the oracle (25% at $s = 0.5$).
> * **Pure Eager Collapse:** Compiling all $K$ rules at $T = 0$ falls below $1\times$ iff $K - 1 > \rho^{(c)} H_{K,s}^{(c)}$.

Consider the self-consistent continuous Zipf($s$) workload ($s > 0$, $K > 1$, $\gamma_{\text{int}} = 0$, homogeneous $N_i c_i^{\text{AOT}}$) with invocation density $R^{(c)}(x) = A^{(c)} x^{-s}$ on $x \in [1, K]$, harmonic integral $H_{K,s}^{(c)} = \int_1^K x^{-s}\,dx$, amplitude $A^{(c)} = M / H_{K,s}^{(c)}$, and cache capacity $C_{\max} \in [1, K]$ ($K_{\text{eff}} = \min(K, C_{\max})$).

Define $\tilde{\phi} \equiv \phi / p \in [0, 1]$ (subject to $\tilde{\phi} \le H_{K_{\text{eff}}, s}^{(c)} / H_{K,s}^{(c)}$). Promoting $[1, i]$ covers $\tilde{\phi}(i) = H_{i,s}^{(c)} / H_{K,s}^{(c)}$; inverting yields:
$$i(\tilde{\phi}) = \begin{cases} \big(1 + \tilde{\phi}(K^{1-s} - 1)\big)^{\frac{1}{1-s}}, & s \ne 1 \\ K^{\tilde{\phi}}, & s = 1 \end{cases}$$
At threshold $T = A^{(c)} i^{-s}$, warmup share is $\phi_{\text{warm}}(\phi) = p\,\tilde{\phi}_{\text{warm}}(\phi/p)$ with $\tilde{\phi}_{\text{warm}}(\tilde{\phi}) = \frac{(i(\tilde{\phi}) - 1)\,i(\tilde{\phi})^{-s}}{H_{K,s}^{(c)}}$. Substituting $k_{\text{cont}}(\phi) = i(\phi/p) - 1$ into Theorem 1.0 yields the **Analytic Zipf($s$) Proportion Law**:
$$S_{\text{cont}}(\phi) = \frac{1}{(1 - \phi) + \frac{\phi}{S_0} + \left(1 - \frac{1}{S_0}\right) p\,\tilde{\phi}_{\text{warm}}\!\left(\frac{\phi}{p}\right) + \epsilon_0 \left(i\!\left(\frac{\phi}{p}\right) - 1\right)}$$
With $p W_{\text{AOT}} = N c_{\text{AOT}} A^{(c)} H_{K,s}^{(c)}$ and $q \equiv N c_{\text{AOT}}(1 - S_0^{-1})$, we have $\rho^{(c)} \equiv \frac{A^{(c)} q}{\Omega} = \frac{p(1 - S_0^{-1})}{H_{K,s}^{(c)} \epsilon_0}$ and $1 - S_{\text{cont}}(\phi)^{-1} = J^{(c)}(T)/W_{\text{AOT}}$ identically, proving equivalence with maximizing $J^{(c)}(T)$ in Theorem 2.2.

### Corollary 1.1 (Universal Bundle Split, The $s^{1/s}$ Execution Ceiling & Exact Retrograde Collapse Boundary)
Define $\phi_{\text{exec}} \equiv \phi - \phi_{\text{warm}}(\phi)$ and $\tilde{\phi}_{\text{exec}} \equiv \phi_{\text{exec}}/p$. Under Joint Interior Asymptotic Scaling ($\rho^{(c)} \to \infty$, $\eta \equiv (\rho^{(c)})^{1/s}/K_{\text{eff}} \to 0$), where $i_{\text{orc}} = (\rho^{(c)})^{1/s}$ and $i_+ \sim (s\rho^{(c)})^{1/s}$:
1. **Heavy-Tailed ($s > 1$):** $1 - \tilde{\phi}^* \sim (s\rho^{(c)})^{-(s-1)/s} \to 0$ and $1 - \tilde{\phi}_{\text{exec}}^{\text{online}} \sim s(s\rho^{(c)})^{-(s-1)/s} \to 0$.
2. **Critical Zipf ($s = 1$):** $\tilde{\phi}^* = \frac{\ln \rho^{(c)} + O((\rho^{(c)})^{-1})}{\ln K}$ and $\tilde{\phi}_{\text{exec}}^{\text{online}} = \frac{\ln \rho^{(c)} - 1 + O((\rho^{(c)})^{-1})}{\ln K}$.
3. **Broad-Tail ($0 < s < 1$):** $\tilde{\phi}_{\text{warm}}(\tilde{\phi}) \sim (1 - s)\tilde{\phi}$ and $\dfrac{\phi_{\text{exec}}^{\text{online}}}{\phi_{\text{exec}}^{\text{oracle}}} \sim s \cdot s^{(1-s)/s} = s^{1/s} < 1$.
4. **Exact Retrograde Collapse Boundary Under Pure Eager JIT ($\phi = p, C_{\max} = K, T = 0$):**
   $$S_{\text{eager}}(p) = \frac{1}{(1 - p) + \frac{p}{S_0} + \epsilon_0(K - 1)} < 1 \iff \epsilon_0(K - 1) > p\left(1 - \frac{1}{S_0}\right) \iff K - 1 > \rho^{(c)} H_{K,s}^{(c)}$$
   * $0 < s < 1$: Asymptotically $\eta < (1 - s)^{1/s}$, so $\eta \to 0$ automatically forces $S_{\text{eager}}(p) \to 0 < 1$.
   * $s = 1$: Requires $\eta \ln K < 1 - 1/K$ ($S_{\text{eager}}(p) \to 0 \iff K \gg \rho^{(c)} \ln K$).
   * $s > 1$: Requires $K - 1 > \rho^{(c)} \frac{1 - K^{1-s}}{s - 1}$ ($S_{\text{eager}}(p) \to 0 \iff K/\rho^{(c)} \to \infty$, strictly stronger than $\eta \to 0$; e.g., at $s = 2, \rho^{(c)} = 10^5, K = 10^4$, $\eta = 0.0316 \ll 1$ yet $S_{\text{eager}} = 2.36\times > 1$, whereas at $K = 2 \times 10^5$, $S_{\text{eager}} = 0.61\times < 1$).

**Proof.** Substitute $i_+ \sim (s\rho^{(c)})^{1/s}$ and $i_{\text{orc}} = (\rho^{(c)})^{1/s}$ (Theorem 2.3a) into $\tilde{\phi}(i) = H_{i,s}^{(c)}/H_{K,s}^{(c)}$ and $\tilde{\phi}_{\text{warm}}(i) = (i - 1)i^{-s}/H_{K,s}^{(c)}$: for $s > 1$, $H_{K,s}^{(c)} \sim \frac{1}{s-1}$ gives $1 - \tilde{\phi}(i_+) \sim i_+^{1-s}$ and $\tilde{\phi}_{\text{warm}}(i_+) \sim (s-1)i_+^{1-s}$; for $s = 1$, $H_{K,1}^{(c)} = \ln K$ gives $\frac{\ln i_+}{\ln K}$ and $\frac{1 - 1/i_+}{\ln K}$; for $0 < s < 1$, $H_{K,s}^{(c)} \sim \frac{K^{1-s}}{1-s}$ gives $\tilde{\phi}_{\text{exec}}(i) \sim s(i/K)^{1-s}$, dividing by $\tilde{\phi}_{\text{exec}}^{\text{oracle}} \sim (i_{\text{orc}}/K)^{1-s}$ to yield $s^{1/s}$. Part (4) substitutes $\epsilon_0 = \frac{p(1 - S_0^{-1})}{\rho^{(c)} H_{K,s}^{(c)}}$ into $\epsilon_0(K - 1) > p(1 - S_0^{-1})$. $\blacksquare$

---

# PART II: Exact Discrete-Primary Theory & The Two Phase Transitions (v7.4 Core)

We treat the **discrete Zipf($s$) model** as the primary optimization model, keep the **self-consistent continuous model** separate, and connect them via an explicit **shape-matched continuous surrogate**.

## 2.1 Policy Classes & Model-Level vs. Operational Capacity Feasibility

> **Plain-English Intuition:** With cache capacity $C_{\max} < K$ and no eviction (**Policy Class 1**), setting $T = 0$ overflows the cache because all $K$ keys cross $T = 0$. Enforcing $N(T) \le C_{\max}$ restricts feasible thresholds to $[R_{C_{\max}+1}, \infty)$. A live controller estimating $R_{C_{\max}+1}$ online and evicting via LFU is **Policy Class 2** (Section 5.1).

Consider $K \ge 1$ regions with homogeneous per-hit gain $q \equiv N\Delta c > 0$, tax $\Omega > 0$, break-even $\theta \equiv \Omega/q > 0$, and cache capacity $C_{\max} \in \{1, \ldots, K\}$ ($K_{\text{eff}} \equiv \min(K, C_{\max})$). Let $R_1 \ge R_2 \ge \cdots \ge R_K > R_{K+1} \equiv 0$ be the true sorted frequencies ($\sum_{k=1}^K R_k = M$), and let $N(T) \equiv |\{j \in \{1, \ldots, K\} : R_j > T\}|$.

* **Policy Class 1 (Static Non-Evicting Capacity-Feasible Threshold Policy — Lemmas/Theorems 2.1–2.4):** Fixes $T$ and compiles every region with $R_k > T$ without eviction. Its **model-level capacity-feasible domain** is:
  $$\mathcal{F}_{\text{disc}}(C_{\max}) \equiv \{T \ge 0 : N(T) \le C_{\max}\} = [R_{K_{\text{eff}}+1}, \infty)$$
  *(Valid even with ties: $T \ge R_{K_{\text{eff}}+1} \implies N(T) \le K_{\text{eff}} \le C_{\max}$; if $C_{\max} < K$ and $T < R_{C_{\max}+1}$, then $R_1, \ldots, R_{C_{\max}+1} > T \implies N(T) \ge C_{\max} + 1 > C_{\max}$.)*
* **Policy Class 2 (Adaptive Operational Controller with Estimation & LFU Replacement — Section 5.1):** Enforces estimated operational feasibility via $\hat{R}_{C_{\max}+1}$ and resolves overflow via LFU replacement.

For $T \in \mathcal{F}_{\text{disc}}(C_{\max})$, the Policy Class 1 objective and the capacity-constrained clairvoyant offline oracle are:
$$J_{\text{disc}}(T) = \sum_{j: R_j > T} \big[(R_j - T)q - \Omega\big], \qquad J_{\text{oracle}}^{\text{disc}}(C_{\max}) = \max_{|S| \le C_{\max}} \sum_{i \in S} (q R_i - \Omega) = \sum_{j=1}^{\min(k_{\text{orc}}, C_{\max})} (q R_j - \Omega)$$
where $k_{\text{orc}} \equiv |\{j \in \{1, \ldots, K\} : q R_j > \Omega\}|$. For discrete Zipf($s$), $H_{K,s} = \sum_{j=1}^K j^{-s}$, $A = M/H_{K,s}$, $R_k = A k^{-s}$ ($s > 0$, strictly decreasing), $\rho \equiv qA/\Omega = A/\theta$, and $\operatorname{Regret}_{\text{disc}}(T) \equiv J_{\text{oracle}}^{\text{disc}}(C_{\max}) - J_{\text{disc}}(T)$.

---

## 2.2 Lemma 2.1: Boundary Optimality, Exact Marginal Gain & Unimodality for All $s > 0$

> **Plain-English Intuition:** Between two adjacent frequencies $R_{k+1}$ and $R_k$, the exact same $k$ keys get compiled—so lowering $T$ to the left edge $R_{k+1}$ cuts warmup waste for free. Stepping $T$ from $R_k$ down to $R_{k+1}$ saves $(R_k - R_{k+1})q$ on each of the $k$ hottest keys while paying one new compile $\Omega$: exact marginal gain $= k q (R_k - R_{k+1}) - \Omega$.

### Statement
1. **Capacity-Feasible Boundary Optimality:** For any sorted $R_1 \ge \cdots \ge R_K > R_{K+1} \equiv 0$, every global maximizer of $J_{\text{disc}}(T)$ over $\mathcal{F}_{\text{disc}}(C_{\max}) = [R_{K_{\text{eff}}+1}, \infty)$ lies in $\{R_{K_{\text{eff}}+1}, \ldots, R_2, R_1\}$. Thus $T = 0$ (Pure Eager JIT) is feasible iff $C_{\max} = K$; when $C_{\max} < K$, the minimum feasible boundary is $T_{\text{cap}} = R_{C_{\max}+1} > 0$.
2. **Exact Marginal Gain Identity:** For strictly decreasing $R_1 > \cdots > R_K > R_{K+1} \equiv 0$, define $\tilde{J}(0) \equiv 0$ and $\tilde{J}(k) \equiv J_{\text{disc}}(R_{k+1})$ for $1 \le k \le K_{\text{eff}}$. Then:
   * Interior ranks $1 \le k \le \min(K - 1, C_{\max})$: $\Delta_k \tilde{J} \equiv \tilde{J}(k) - \tilde{J}(k - 1) = k q (R_k - R_{k+1}) - \Omega$.
   * Exceptional eager endpoint ($k = K$, iff $C_{\max} = K$): $\tilde{J}(K) - \tilde{J}(K - 1) = K q R_K - \Omega$ and $\tilde{J}(K) = M q - K \Omega$.
3. **Monotonicity ($s \ge 1$) and Strict Unimodality ($0 < s < 1$):** For discrete Zipf($s$), $\Delta_k \tilde{J}/(qA) = f(k) - \rho^{-1}$ on $1 \le k \le \min(K - 1, C_{\max})$, where $f(x) \equiv x(x^{-s} - (x + 1)^{-s})$:
   * If $s \ge 1$: $f'(x) < 0$ for all $x > 0$ ($\tilde{J}(k)$ strictly discrete-concave).
   * If $0 < s < 1$: $f(x)$ is strictly unimodal on $(0, \infty)$ with unique peak $x_* \in (0, 1/s)$.

### Proof
1. On $[R_1, \infty)$, $J_{\text{disc}}(T) = 0 = J_{\text{disc}}(R_1)$. On each non-empty $[R_{k+1}, R_k)$, $\{j : R_j > T\} = \{1, \ldots, k\}$ is constant and $J_{\text{disc}}(T) = \sum_{j=1}^k (q R_j - \Omega) - k q T$ has slope $-k q < 0$, uniquely maximized at $T = R_{k+1}$.
2. Direct subtraction of $\tilde{J}(k - 1)$ from $\tilde{J}(k)$ yields $k q (R_k - R_{k+1}) - \Omega$; setting $k = K, R_{K+1} = 0$ gives the eager jump.
3. Differentiating $f(x) = x^{1-s} - x(x + 1)^{-s}$ and substituting $t \equiv \frac{x}{x+1} \in (0, 1)$ yields $x^s f'(x) = (1 - s) - t^s + s t^{s+1} \equiv g(t)$, with $g'(t) = s t^{s-1}((s + 1)t - 1)$ vanishing uniquely at $t_0 = \frac{1}{s+1}$. Since $g(1) = 0$ and $g$ increases on $(t_0, 1)$, $g(t) < 0$ on $[t_0, 1)$. For $s \ge 1$, $g(0) = 1 - s \le 0 \implies g < 0$ everywhere. For $0 < s < 1$, $g(0) > 0 > g(t_0)$ yields a unique root $t_* \in (0, t_0)$, corresponding to $x_* = \frac{t_*}{1 - t_*} < \frac{1}{s}$. $\blacksquare$

---

## 2.3 Theorem 2.2: Continuous Candidate-Set Global Characterization

> **Plain-English Intuition:** Replacing sums with a smooth integral shows that below critical profitability $\rho_{\text{crit}}(s) = (1 + 1/s)^{s+1}$ (e.g., $\rho \le 4$ at $s = 1$), no interior peak exists. Above $\rho_{\text{crit}}$, there is exactly one valley ($i_-$) and one mountain peak ($i_+$), so the global optimum must lie in a finite candidate set $\mathcal{C}$ of at most 3 points (Pure AOT, $T_+$, or the lower boundary $T = 0 / T_{\text{cap}}$).

For $K > 1$ and any continuous amplitude $A_{\text{base}} > 0$ ($A^{(c)} = M/H_{K,s}^{(c)}$ or $A = M/H_{K,s}$), let $\rho_{\text{base}} \equiv A_{\text{base}} q / \Omega$ and $T_{\min} \equiv A_{\text{base}} K_{\text{eff}}^{-s}$. Define $\mathcal{F}_{\text{cont}}(C_{\max}) = [0, \infty)$ if $C_{\max} = K$ and $[T_{\min}, \infty)$ if $C_{\max} < K$, with:
$$J_{\text{cont}}(T) = \begin{cases} 0, & T \ge A_{\text{base}} \\ \int_1^{i(T)} \big[(A_{\text{base}} x^{-s} - T)q - \Omega\big]\,dx, & T \in [T_{\min}, A_{\text{base}}), \quad i(T) \equiv (A_{\text{base}}/T)^{1/s} \\ \int_1^K \big[(A_{\text{base}} x^{-s} - T)q - \Omega\big]\,dx, & T \in [0, T_{\min}) \quad (\text{iff } C_{\max} = K) \end{cases}$$

### Statement
Define $\rho_{\text{crit}}(s) \equiv (1 + 1/s)^{s+1}$.
1. **Stationary Equation & Concavity:** On $(T_{\min}, A_{\text{base}})$, $J'_{\text{cont}}(T) = \frac{\Omega i(T)}{s T} - q(i(T) - 1)$ and $\frac{d J_{\text{cont}}}{di} = q A_{\text{base}}(s(i - 1)i^{-s-1} - \rho_{\text{base}}^{-1})$. Any stationary point satisfies $T^* = \frac{\Omega}{sq}\frac{i^*}{i^* - 1}$ and $J''_{\text{cont}}(T^*) = \frac{q}{T^*}(\frac{1}{s} - (i^* - 1))$, strictly concave iff $i^* > 1 + 1/s$.
2. **Root Classification:** For $\rho_{\text{base}} < \rho_{\text{crit}}(s)$, $\frac{dJ_{\text{cont}}}{di} < 0$ on $[1, \infty)$. At $\rho_{\text{base}} = \rho_{\text{crit}}(s)$, $i_{\text{peak}} = 1 + 1/s$ is a degenerate stationary point with $\frac{dJ_{\text{cont}}}{di} \le 0$. For $\rho_{\text{base}} > \rho_{\text{crit}}(s)$, there are exactly two roots $1 < i_- < 1 + 1/s < i_+$ ($i_-$ strict local minimum, $i_+$ strict local maximum).
3. **Capacity-Feasible Global Candidate Set:** Every global maximizer on $\mathcal{F}_{\text{cont}}(C_{\max})$ lies in:
   $$\mathcal{C} = \{T_{\text{AOT}} \equiv A_{\text{base}}\} \cup \{T_{\text{eager}} \equiv 0 \text{ if } C_{\max} = K\} \cup \{T_{\text{cap}} \equiv T_{\min} \text{ if } C_{\max} < K\} \cup \{T_+ \equiv A_{\text{base}} i_+^{-s} \text{ if } \rho_{\text{base}} > \rho_{\text{crit}}(s) \text{ and } i_+ < K_{\text{eff}}\}$$

### Proof
1. By Leibniz's rule ($A_{\text{base}} i(T)^{-s} - T = 0$), $J'_{\text{cont}}(T) = \frac{\Omega i(T)}{s T} - q(i(T) - 1)$ and $\frac{dJ_{\text{cont}}}{di} = q A_{\text{base}}(s h(i) - \rho_{\text{base}}^{-1})$ where $h(i) = (i - 1)i^{-s-1}$. Differentiating again and substituting $\frac{\Omega i^*}{s T^*} = q(i^* - 1)$ gives $J''_{\text{cont}}(T^*) = \frac{q}{T^*}(\frac{1}{s} - (i^* - 1))$.
2. $h'(i) = i^{-s-2}(s + 1 - s i)$ peaks uniquely at $i_{\text{peak}} = 1 + 1/s$ with $s h(i_{\text{peak}}) = \rho_{\text{crit}}(s)^{-1}$, yielding the three regimes.
3. On $[A_{\text{base}}, \infty)$, $J_{\text{cont}} = 0$. When $C_{\max} = K$, $J'_{\text{cont}}(T) = -(K - 1)q < 0$ on $[0, T_{\min}]$, so $T_{\text{eager}} = 0$ dominates $(0, T_{\min}]$. On $[T_{\min}, A_{\text{base}}]$, checking $K_{\text{eff}} \le i_-$, $i_- < K_{\text{eff}} \le i_+$, and $i_+ < K_{\text{eff}}$ restricts all maxima to $\mathcal{C}$. $\blacksquare$

---

## 2.4 Theorem 2.3a: Continuous Regret Expansion & The $s = 1$ Efficiency Transition

> **Plain-English Intuition (The $s = 1$ Phase Transition):** Compare our online threshold ($T^* \approx \theta/s$) against a **Clairvoyant Oracle** that compiles profitable rules at hit #0. When $s > 1$, almost all work sits in mega-hot keys whose fixed warmup $T^*$ shrinks to a tiny fraction as traffic grows (**no-regret $\to 0\%$**). When $0 < s < 1$, the warmup tax grows at the exact same power law as the oracle gain, leaving an unbreakable competitive gap $1 - s^{1/s}$ ($75\%$ at $s = 0.5$). Right at $s = 1$, regret vanishes logarithmically as $1/\ln \rho$.

Fix $s > 0$ under the **Joint Interior Asymptotic Scaling Regime**: $\rho \to \infty$ with $\eta \equiv \rho^{1/s}/K_{\text{eff}} \to 0$.

### Statement
1. **Exact Interior Peak & Unique Break-Even $\rho_*(s)$:** For $\rho > \rho_{\text{crit}}(s)$ with $i_+ < K_{\text{eff}}$:
   $$\frac{J_{\text{cont}}(T_+)}{q A_{\text{base}}} = \begin{cases} \dfrac{1 - s^2 i_+^{1-s}}{s - 1} + (s + 1)i_+^{-s} + \dfrac{1}{\rho}, & s \ne 1 \\ \ln i_+ - 2 + \dfrac{2}{i_+} + \dfrac{1}{\rho}, & s = 1 \end{cases}$$
   There exists a unique break-even $\rho_*(s) > \rho_{\text{crit}}(s)$ solving $J_{\text{cont}}(T_+(\rho_*)) = 0$ (at $s = 1$, $\rho_{\text{crit}}(1) = 4$ gives $\ln 2 - \frac{3}{4} \approx -0.0569$, while $i_+ \approx 3.1626$ gives $\rho_*(1) \approx 4.625$). Thus for $\rho \ge \rho_*(s)$ (when $T_{\text{eager}}$ does not dominate), $\operatorname{Regret}_{\text{cont}} = J_{\text{oracle}}^{\text{cont}} - J_{\text{cont}}(T_+)$.
2. **Three-Term Asymptotic Expansion (Strictly Ordered for Fixed $s > 0$):**
   $$\frac{\operatorname{Regret}_{\text{cont}}(A_{\text{base}}, \rho)}{q A_{\text{base}}} = \kappa(s)\,\rho^{\frac{1-s}{s}} - \frac{1}{s\rho} - \frac{1}{2}(s\rho)^{-1 - \frac{1}{s}} + O_s\!\left(\rho^{-1 - \frac{2}{s}}\right), \qquad \kappa(s) = \begin{cases} \dfrac{s(s^{1/s} - 1)}{s - 1}, & s \ne 1 \\ 1, & s = 1 \end{cases}$$
3. **Asymptotic Efficiency Transition at $s = 1$:**
   $$\frac{\operatorname{Regret}_{\text{cont}}}{J_{\text{oracle}}^{\text{cont}}} \;\sim\; \begin{cases} s(s^{1/s} - 1)\rho^{-\frac{s-1}{s}} \longrightarrow 0, & s > 1 \quad (\text{Power-Law No-Regret}) \\ \dfrac{1}{\ln \rho} \longrightarrow 0, & s = 1 \quad (\text{Critical Logarithmic Decay}) \\ 1 - s^{1/s} > 0, & 0 < s < 1 \quad (\text{Irreducible Competitive Gap}) \end{cases}$$

### Proof
1. Evaluate $\int_1^{i_+} (x^{-s} - i_+^{-s} - \rho^{-1})\,dx$ and substitute $-\frac{i_+ - 1}{\rho} = -s(i_+ - 1)^2 i_+^{-s-1} = -s i_+^{1-s} + s i_+^{-s} + \rho^{-1}$. At $\rho_{\text{crit}}$, $\frac{dJ}{di} \le 0 \implies J(T_{\text{peak}}) < 0$; the envelope derivative $\frac{d}{d\rho}(J(T_+)/(q A_{\text{base}})) = \frac{i_+ - 1}{\rho^2} > 0$ yields unique $\rho_*(s) > \rho_{\text{crit}}(s)$.
2. Set $u \equiv (s\rho)^{-1/s}$ and $\varepsilon \equiv i_+^{-1}$. Bootstrapping $\varepsilon = u(1 - \varepsilon)^{-1/s}$ gives $\varepsilon = u + \frac{1}{s} u^2 + \frac{s+3}{2s^2} u^3 + O_s(u^4)$. Expanding $-\frac{s^2}{s-1}\varepsilon^{s-1} + (s+1)\varepsilon^s$ and subtracting from $J_{\text{oracle}}^{\text{cont}}/(q A_{\text{base}})$ cancels $\frac{1}{s-1} + \frac{1}{\rho}$ identically and gives the three-term series (analogously $1 - u - \frac{1}{2} u^2 + O(u^3)$ at $s = 1$).
3. Divide Part (2) by $J_{\text{oracle}}^{\text{cont}}/(q A_{\text{base}})$ for $s > 1$, $s = 1$, and $0 < s < 1$. $\blacksquare$

---

## 2.5 Lemma 2.3, Theorem 2.3b & Corollary 2.3c: Discrete-to-Continuous Correspondence

> **Plain-English Intuition (Euler–Maclaurin Bridge):** Real systems have discrete keys $k = 1, 2, 3, \ldots$, not smooth integrals. Lemma 2.3 bounds the sum-vs-integral gap uniformly ($|E_s(k)| \le \frac{s}{12} k^{-s-1}$), and when you subtract online gain from oracle gain, the discrete offset ($\zeta(s)$ or $\gamma$) cancels out identically—leaving the exact same leading regret $\kappa(s)\rho^{(1-s)/s}$ and only a tiny $\frac{1 - s}{2s\rho}$ second-order difference.

### Lemma 2.3 (Uniform Euler-Maclaurin Expansion for All $s > 0$)
For every fixed $s > 0$ and every integer $k \ge 1$:
$$\sum_{j=1}^{k} j^{-s} = \begin{cases} \zeta(s) - \dfrac{k^{1-s}}{s - 1} + \dfrac{1}{2} k^{-s} - \dfrac{s}{12} k^{-s-1} + E_s(k), & s \ne 1 \\ \gamma + \ln k + \dfrac{1}{2} k^{-1} - \dfrac{1}{12} k^{-2} + E_1(k), & s = 1 \end{cases}, \qquad |E_s(k)| \le \frac{s}{12} k^{-s-1}$$
where for $0 < s < 1$, $\zeta(s)$ is the analytic continuation of the Riemann zeta function, and $\gamma \approx 0.57721566$.

**Proof.** Order-2 Euler-Maclaurin on $h(t) = t^{-s}$ with $|\tilde{B}_2(t)| = |\{t\}^2 - \{t\} + \frac{1}{6}| \le \frac{1}{6}$, splitting $\int_1^k = \int_1^\infty - \int_k^\infty$ (convergent for all $s > 0$), bounds $|E_s(k)| \le \frac{s(s+1)}{12} \cdot \frac{k^{-s-1}}{s+1} = \frac{s}{12} k^{-s-1}$. $\blacksquare$

### Theorem 2.3b (Discrete Global Optimizer & Euler-Maclaurin Regret Bridge)
Fix any $s > 0$ in the primary discrete Zipf($s$) model under Joint Interior Scaling ($\rho \to \infty$, $\eta = \rho^{1/s}/K_{\text{eff}} \to 0$).
1. **Global Optimality for All $s > 0$:** $f(x) = x(x^{-s} - (x + 1)^{-s})$ crosses $\rho^{-1}$ uniquely on its descending branch at $x_+ = (s\rho)^{1/s} - \frac{s+1}{2s} + O_s(\rho^{-1/s})$. A global maximizer over $\mathcal{F}_{\text{disc}}(C_{\max})$ (beating Pure AOT and Pure Eager $T = 0$) is attained at $T_{\text{disc}}^* = R_{k_+ + 1}$ with $k_+ = \lfloor x_+ \rfloor$ (tied with $x_+ - 1$ if $x_+ \in \mathbb{Z}$).
2. **Discrete Regret Expansion ($\zeta(s)$ and $\gamma$ Cancellation):**
   $$\frac{\operatorname{Regret}_{\text{disc}}(T_{\text{disc}}^*)}{q A} = \kappa(s)\,\rho^{\frac{1-s}{s}} - \frac{s + 1}{2 s \rho} + O_s\!\left(\rho^{-1 - \frac{1}{s}}\right)$$
3. **Shape-Matched Surrogate Difference:** Against $\operatorname{Regret}_{\text{surr}}(A, \rho) \equiv \operatorname{Regret}_{\text{cont}}(A, \rho)$:
   $$\frac{\operatorname{Regret}_{\text{disc}} - \operatorname{Regret}_{\text{surr}}(A, \rho)}{q A} = \frac{1 - s}{2 s \rho} + O_s\!\left(\rho^{-1 - \frac{1}{s}}\right)$$
4. **Self-Consistent Continuous Model Conversion:** When the self-consistent continuous model ($A^{(c)} = M/H_{K,s}^{(c)}$) also satisfies its interior scaling regime:
   $$\frac{\operatorname{Regret}_{\text{cont}}(A^{(c)}, \rho^{(c)})}{\operatorname{Regret}_{\text{disc}}} \sim \left(\frac{H_{K,s}}{H_{K,s}^{(c)}}\right)^{1/s} \xrightarrow{K \to \infty} \begin{cases} [(s - 1)\zeta(s)]^{1/s} > 1, & s > 1 \\ 1, & 0 < s \le 1 \text{ (slow } \gamma/\ln K \text{ at } s = 1\text{)} \end{cases}$$

**Proof.** Expand $f(x) = s x^{-s}(1 - \frac{s+1}{2x} + O_s(x^{-2}))$; Lemma 2.1(3) gives optimality of $k_+ = \lfloor x_+ \rfloor$ on $\{0, \ldots, K_{\text{eff}} - 1\}$ while $K/\rho = \eta^{-1}\rho^{(1-s)/s}$ eliminates $\tilde{J}(K)$ when $C_{\max} = K$. Applying Lemma 2.3 to $\Phi(x)$ with curvature $|\Phi''(\xi)| = O_s(\rho^{-1-1/s})$ around $(s\rho)^{1/s}$ and subtracting from the oracle analog $\Psi_{\text{orc}}(k_{\text{orc}})$ cancels $\zeta(s)$ (or $\gamma$) identically. Part (4) follows from $\operatorname{Regret} \sim q\kappa(s)\theta^{1-1/s} A^{1/s}$. $\blacksquare$

### Corollary 2.3c (Exact Cache-Saturated Regret Outside Interior Scaling)
Suppose $C_{\max} < K$ and strict boundary separation $R_{C_{\max}} > R_{C_{\max}+1}$ holds (automatic for discrete Zipf($s$), $s > 0$). Whenever both $k_{\text{orc}} \ge C_{\max}$ and $k_+ \ge C_{\max}$ *(asymptotically $k_+/k_{\text{orc}} \to s^{1/s}$, so $k_{\text{orc}} \ge C_{\max}$ is the binding condition for $s > 1$ while $k_+ \ge C_{\max}$ binds for $0 < s < 1$)*, the unique optimal capacity-feasible threshold in $\mathcal{F}_{\text{disc}}(C_{\max})$ is $T^* = T_{\text{cap}} = R_{C_{\max}+1}$, both oracle and Policy Class 1 promote $\{1, \ldots, C_{\max}\}$, and exact discrete regret is:
$$\operatorname{Regret}_{\text{cap}}^{\text{disc}}(T_{\text{cap}}) = C_{\max}\,q A (C_{\max} + 1)^{-s}$$

**Proof.** By Lemma 2.1(3), $k_+ \ge C_{\max} \implies \Delta_k \tilde{J} > 0$ for $1 \le k \le C_{\max}$, uniquely maximizing $\tilde{J}$ at $k = C_{\max}$; both policies promote $\{1, \ldots, C_{\max}\}$, differing strictly by warmup $C_{\max} q R_{C_{\max}+1}$. $\blacksquare$

---

## 2.6 Theorem 2.4: The $s = 2$ Misspecification-Asymmetry Transition & Minimax Convergence

> **Plain-English Intuition (Why Asymmetry Flips Right at $s = 2$):** Suppose you misestimate $T_{\text{asy}} = \theta/s$ by $10\times$ too eager ($\beta = 0.1$) vs. $10\times$ too conservative ($\beta = 10$).
> * **When $0 < s < 2$ (typical web/SaaS skews):** A dense wall of lukewarm tail keys sits just below $T$. Erring too eager triggers thousands of wasted compiles (`2,826 ms` vs. `534 ms` on Xeon at $s = 0.80$). **Hedge toward AOT ($\lambda^* > 1$)!**
> * **When $s > 2$ (ultra-skewed):** The cold tail is nearly empty, so eager compiles barely hurt (`19.4 ms` at $s = 2.50$), while conservative warmup bleeds hot keys (`22.4 ms`). **The sign FLIPS—hedge toward JIT ($\lambda^* < 1$)!**
> * **Right at $s = 2$:** $g_2(\beta) = \sqrt{2}(\sqrt{\beta} + 1/\sqrt{\beta}) - 2$ is strictly symmetric under $\beta \leftrightarrow 1/\beta$ at leading order.

Let $T_{\text{asy}} \equiv \frac{\Omega}{sq} = \frac{\theta}{s}$ and deploy $\hat{T} = \beta T_{\text{asy}}$ for $\beta \in [\underline{\beta}, \bar{\beta}] \subset (0, \infty)$ under Joint Interior Scaling ($\rho \to \infty$, $\underline{\beta}^{-1/s} \rho^{1/s}/K_{\text{eff}} \to 0$). Define $\Psi_s(\beta; \rho) \equiv \operatorname{Regret}(\beta T_{\text{asy}})/\operatorname{Regret}(T_{\text{asy}})$.

### Statement
1. **Uniform Leading-Order Misspecified Regret:** Uniformly for $\beta \in [\underline{\beta}, \bar{\beta}]$, both the discrete Zipf($s$) model and shape-matched surrogate satisfy:
   $$\frac{\operatorname{Regret}(\beta T_{\text{asy}})}{q A} = g_s(\beta)\,\rho^{\frac{1-s}{s}} + O_{s,\underline{\beta},\bar{\beta}}(\rho^{-1}), \qquad \Psi_s(\beta; \rho) = \frac{g_s(\beta)}{\kappa(s)} + O_{s,\underline{\beta},\bar{\beta}}(\rho^{-\frac{1}{s}})$$
   where
   $$g_s(\beta) = \begin{cases} \dfrac{s^{1/s}\beta^{-1/s}(\beta + s - 1) - s}{s - 1}, & s \ne 1 \\ \beta^{-1} + \ln \beta, & s = 1 \end{cases}, \qquad g_2(\beta) = \sqrt{2}\big(\beta^{1/2} + \beta^{-1/2}\big) - 2$$
   with $g'_s(\beta) = s^{1/s - 1}\beta^{-1/s}(1 - \beta^{-1})$, uniquely minimized at $\beta = 1$ ($g_s(1) = \kappa(s)$).
2. **Asymptotic Misspecification-Asymmetry Transition at $s = 2$:** For every multiplicative error factor $r > 1$, $A_s(r) \equiv g_s(1/r) - g_s(r)$ satisfies:
   $$A_s(r) \begin{cases} > 0, & 0 < s < 2 \quad (\text{eager error costlier at leading order}) \\ = 0, & s = 2 \quad (\text{exact leading-order symmetry}) \\ < 0, & s > 2 \quad (\text{conservative error costlier at leading order}) \end{cases}$$
3. **Asymptotic Minimax Threshold & Exact Finite-$\rho$ Convergence:** Fix uncertainty bound $R_u > 1$ and compact $\Lambda \equiv [1/R_u, R_u]$. Suppose nominal estimate $T_0 = \xi T_{\text{asy}}$ for unknown $\xi \in [1/R_u, R_u]$; deploying $\hat{T} = \lambda T_0$ ($\lambda \in \Lambda$) gives $\beta = \lambda \xi \in [1/R_u^2, R_u^2]$. Define $M_{\text{asy}}(\lambda) \equiv \max_{\xi \in [1/R_u, R_u]} g_s(\lambda \xi)/\kappa(s)$ and $M_\rho(\lambda) \equiv \sup_{\xi \in [1/R_u, R_u]} \Psi_s(\lambda \xi; \rho)$. Then:
   * $M_{\text{asy}}$ is continuous on $\Lambda$ with unique minimizer $\lambda_{\text{asy}}^*(s, R_u) \in (1/R_u, R_u)$ solving $g_s(\lambda_{\text{asy}}^*/R_u) = g_s(\lambda_{\text{asy}}^* R_u)$, obeying $\lambda_{\text{asy}}^* > 1$ ($0 < s < 2$), $= 1$ ($s = 2$), and $< 1$ ($s > 2$).
   * For all large $\rho$, $M_\rho$ attains its minimum on $\Lambda$ at some $\lambda_\rho^* \in \arg\min_{\lambda \in \Lambda} M_\rho(\lambda)$, and every sequence of exact minimizers satisfies $\lim_{\rho \to \infty} \lambda_\rho^* = \lambda_{\text{asy}}^*(s, R_u)$.

### Proof
1. Substitute $k(\beta) = \lfloor (s\rho/\beta)^{1/s} \rfloor = (s\rho/\beta)^{1/s} + O(1)$ into Lemma 2.3 and subtract from $J_{\text{oracle}}^{\text{disc}}/(qA)$ to cancel $\zeta(s)$ (or $\gamma$) identically. Differentiating yields $g'_s(\beta) = s^{1/s - 1}\beta^{-1/s}(1 - \beta^{-1})$.
2. $A'_s(r) = -\frac{1}{r^2} g'_s(1/r) - g'_s(r) = s^{1/s - 1}(r - 1)r^{-1/s - 1}(r^{2/s - 1} - 1)$ with $A_s(1) = 0$ yields the exact sign flip at $s = 2$.
3. $M_{\text{asy}}(\lambda) = \max\{g_s(\lambda/R_u), g_s(\lambda R_u)\}/\kappa(s)$ is continuous on compact $\Lambda$ with unique crossing $\lambda_{\text{asy}}^*$. Part (1) yields $\sup_{\lambda \in \Lambda} |M_\rho(\lambda) - M_{\text{asy}}(\lambda)| \to 0$. Because $J_{\text{disc}}(T)$ is right-continuous with downward left-limit drops $-m_k \Omega < 0$, it is upper semicontinuous; hence $M_\rho(\lambda)$ is lower semicontinuous on compact $\Lambda$, attaining $\lambda_\rho^*$ by Weierstrass's theorem. Any convergent subsequence $\lambda_{\rho_n}^* \to \tilde{\lambda}$ obeys $M_{\text{asy}}(\tilde{\lambda}) = \lim M_{\rho_n}(\lambda_{\rho_n}^*) \le \lim M_{\rho_n}(\lambda_{\text{asy}}^*) = M_{\text{asy}}(\lambda_{\text{asy}}^*)$, forcing $\tilde{\lambda} = \lambda_{\text{asy}}^*$. $\blacksquare$

---

# PART III: Foundational Realism & Impossibility Extensions (v8.2)

Part II assumed deterministic frequencies $R_k = A k^{-s}$, static thresholds, homogeneous $(\Omega, q)$, and a single JIT tier. The four theorems below close every one of these realism gaps.

## 3.1 Theorem 3.1: Exact Stochastic Poissonized Law & Cold-Tail Stability Floor

> **Plain-English Intuition (Real Random Traffic):** Under random Poisson arrivals, two things happen: (1) setting $T \le 1/s - 1$ (e.g., $T = 1$ at $s = 0.5$) triggers an unbounded cold-tail compile storm as $K \to \infty$ (**Cold-Tail Stability Floor $T > 1/s - 1$**); (2) above that floor, exact Mellin analysis proves the optimal integer threshold for *every* finite $\theta$ is simply $T_{\text{Pois}}^* = \lfloor \theta/s \rfloor$, with per-key $O(\theta^{-1/2})$ Poisson noise canceling across the Zipf curve down to a tight $O(\theta^{-1})$ correction.

### Setup
Draw total traffic $M_{\text{rand}} \sim \operatorname{Poisson}(M)$ with Zipf($s$) probabilities $p_k = k^{-s}/H_{K,s}$. By Poisson thinning, realized counts $X_1, \ldots, X_K$ are independent with $X_k \sim \operatorname{Poisson}(\mu_k)$, $\mu_k = A k^{-s}$. Under on-entry integer thresholding (`if ++count > T`, $T \in \mathbb{Z}_{\ge 0}$), key $k$ achieves $Y_k(T) = q[(X_k - T)_+ - \theta\,\mathbf{1}_{\{X_k \ge T+1\}}]$, compared against the **realized-sample clairvoyant oracle** $J_{\text{oracle}}^{\text{real}} = q \sum_{k=1}^K (X_k - \theta)_+$. Let $m_\theta \equiv \lfloor \theta \rfloor$ and $\alpha \equiv 1/s$.

### Statement
Fix $s > 0$, $\theta > 0$, and $T \in \mathbb{Z}_{\ge 0}$ in Joint Interior Scaling ($\rho = A/\theta \to \infty$, $\eta = \rho^{1/s}/K_{\text{eff}} \to 0$).
1. **Cold-Tail Stability Floor:** Expected cold-tail compilations $\mathbb{E}[\sum_{k=1}^K \mathbf{1}_{\{X_k \ge T+1\}}]$ remain finite as $K \to \infty$ (fixed $A$, any $\theta > 0$) **iff $T > \frac{1}{s} - 1$**. Otherwise compiles diverge as $\Omega(K^{1 - s(T+1)})$ (or $\Theta(\ln K)$ at equality), overflowing any $C_{\max} = o(K)$ cache; expected realized regret also diverges at the same rate except at the degenerate boundary $T = 0, 0 < \theta \le 1$ (where $(X_k - \theta)\mathbf{1}_{\{X_k \ge 1\}} = (X_k - \theta)_+$ gives zero uncapped regret despite diverging compiles).
2. **Exact Finite-$\theta$ Stochastic Regret:** For every integer $T > \frac{1}{s} - 1$ and $m_\theta > \frac{1}{s} - 1$ (with cache overflow probability $\le \exp(-\Omega(C_{\max})) \to 0$):
   $$\frac{\mathbb{E}[J_{\text{oracle}}^{\text{real}} - J_{\text{Pois}}(T)]}{q A} = A^{\frac{1-s}{s}}\,D_s(T, \theta) + O_{s, T, \theta}\!\left(A^{-1} + A^{\frac{1-s}{s}}\,\eta^{s(\min(T, m_\theta)+1) - 1}\right)$$
   $$D_s(T, \theta) = \begin{cases} \dfrac{\Gamma(T + 1 - 1/s)}{\Gamma(T + 1)}\left(\dfrac{s}{s - 1} T + \theta\right) - \dfrac{\Gamma(m_\theta + 1 - 1/s)}{\Gamma(m_\theta + 1)}\left(\dfrac{m_\theta}{s - 1} + \theta\right), & s \ne 1 \\ \dfrac{\theta}{T} + H_{T-1} - H_{m_\theta - 1} + \dfrac{m_\theta - \theta}{m_\theta} \quad (H_0 \equiv 0), & s = 1 \end{cases}$$
3. **Exact Optimal Integer Threshold:** $D_s(T + 1, \theta) - D_s(T, \theta) = \frac{\Gamma(T + 1 - 1/s)}{\Gamma(T + 2)}(T + 1 - \theta/s)$, uniquely minimized over cache-stable integers $T > \frac{1}{s} - 1$ at:
   $$\boxed{\;T_{\text{Pois}}^* = \left\lfloor \frac{\theta}{s} \right\rfloor \quad \left(\text{tied with } \frac{\theta}{s} - 1 \text{ whenever } \frac{\theta}{s} \in \mathbb{Z} \text{ and } \theta > 1\right)\;}$$
4. **Fluid Limit & Tight $O_s(\theta^{-1})$ Correction:** As $\theta \to \infty$ ($\theta \in \mathbb{Z}$) with $T = \beta\theta/s \in \mathbb{Z}$:
   $$\frac{A^{\frac{1-s}{s}} D_s(\beta\theta/s, \theta)}{\rho^{\frac{1-s}{s}}} = g_s(\beta) + \frac{1 - s^{1/s}\beta^{-1 - 1/s}(\beta + s - 1)}{2 s \theta} + O_s(\theta^{-2})$$
   At $s = 2$, finite integer $\theta$ adds a small negative tilt $A_{2,\text{Pois}}(r) = -\frac{\sqrt{2}}{4\theta}[(r^{1/2} + r^{3/2}) - (r^{-1/2} + r^{-3/2})] < 0 \to 0$.

### Proof
With $f_T(\mu) \equiv \mu[\mathbb{P}(X_\mu \ge m_\theta) - \mathbb{P}(X_\mu \ge T)] + (T + \theta)\mathbb{P}(X_\mu \ge T + 1) - \theta\mathbb{P}(X_\mu \ge m_\theta + 1)$: (1) $\mathbb{P}(X_k \ge T + 1) = \Theta_T(A^{T+1} k^{-s(T+1)})$ is summable iff $s(T + 1) > 1$. (2) Tonelli's theorem on $\mathbb{P}(X_\mu \ge n) = \frac{1}{\Gamma(n)}\int_0^\mu u^{n-1} e^{-u}\,du$ yields Mellin transform $\frac{\Gamma(n - \alpha)}{\Gamma(n)}$; telescoping $a_k = k\Gamma(k + 1 - \alpha)/\Gamma(k + 1)$ yields $D_s(T, \theta)$, bridged to $\sum_k f_T(A k^{-s})$ via order-1 Euler-Maclaurin total-variation invariance and Chernoff overflow bound. (3) $\frac{\Gamma(T + 2 - \alpha)}{\Gamma(T + 2)} = \frac{T + 1 - \alpha}{T + 1}\frac{\Gamma(T + 1 - \alpha)}{\Gamma(T + 1)}$ gives the exact forward difference. (4) Tricomi–Erdélyi $\frac{\Gamma(z + 1 - \alpha)}{\Gamma(z + 1)} = z^{-\alpha}(1 - \frac{s-1}{2s^2 z} + O(z^{-2}))$ cancels $(s - 1)$ identically. $\blacksquare$

---

## 3.2 Theorem 3.2: Universal Unknown-Horizon Impossibility (Yao Minimax) vs. Known-Horizon Explore-Then-Compile

> **Plain-English Intuition (Impossibility vs. Breakthrough):**
> * **Unknown Horizon $M$ (Yao Minimax):** If your server does not know when traffic ends, **no causal algorithm**—not even randomized or doubling-epoch global-clock algorithms with exact knowledge of $s$ and all timestamps—can beat $1 - s^{1/s}$ for $0 < s < 1$.
> * **Known Horizon $M$ (Explore-Then-Compile):** In batch/ETL jobs where $M$ is known, watch the first tiny $u^* = \sqrt{\frac{1 - s}{2s\theta}}$ fraction in AOT, compile every key seen $\ge \tau^*$ times, and run the rest in JIT—shattering the $75\%$ barrier down to $\sqrt{\frac{2(1 - s)}{s^3 \theta}} \to 0\%$ (validated live on Xeon: `106.88% -> 39.01%` at $s = 0.50$!).

### Statement
Fix $0 < s < 1$ ($\alpha \equiv 1/s > 1$). Consider the Poissonized Zipf($s$) stream on $[0, M]$ with independent Poisson processes $N_k(t)$ of rate $p_k = k^{-s}/H_{K,s}$.
1. **Part (1a) — Per-Key Count-Stationary Impossibility (Fixed $M$):** Any policy compiling key $k$ after random count $T_k \sim \mu$ (independent of clock $t$ and horizon $M$) satisfies $\liminf_{\rho \to \infty} \operatorname{Regret}(\pi)/J_{\text{oracle}} \ge 1 - s^{1/s}$.
2. **Part (1b) — Universal Global-Clock Unknown-Horizon Impossibility (Yao Minimax Theorem):** For every $\delta_0 > 0$, there exist $(K, C_{\max}, \theta, M_0, M_{\max})$ with $C_{\max} = \Theta(K)$ and $M_0 \ll M_{\max}$ such that every $M \in [M_0, M_{\max}]$ lies inside Joint Interior Scaling ($\rho(M) \to \infty, \eta(M) \to 0$), and for **every** causal randomized global-clock policy $\pi$—even given full knowledge of $s, K, \theta, M_0, M_{\max}, (p_1, \ldots, p_K)$, clock $t$, and full arrival history up to $t$—there exists $M^* \in [M_0, M_{\max}]$ on which:
   $$\frac{\mathbb{E}[\operatorname{Regret}^{\text{real}}(\pi, M^*)]}{\mathbb{E}[J_{\text{oracle}}^{\text{real}}(M^*)]} \ge 1 - s^{1/s} - \delta_0$$
3. **Part (2) — Exact Bayesian Posterior & Known-Horizon Explore-Then-Compile (ETC) Breakthrough:** When exact horizon $M$ is known (normalized time $t \in [0, 1]$):
   * Under prior $\pi(\mu) \propto \mu^{-1 - 1/s}$, observing $C_u = c > 1/s$ by time $u \in (0, 1)$ yields posterior $\mu \mid (C_u = c) \sim \operatorname{Gamma}(c - 1/s, u)$ and $\mathbb{E}[C_{\text{rem}} \mid C_u = c] = \frac{1 - u}{u}(c - 1/s)$.
   * **ETC** runs AOT on $[0, u]$, compiles at $t = u$ all keys with $C_{u,k} \ge \tau$ ($\tau > 1/s$), and stops compiling on $(u, 1]$, achieving gain:
     $$\frac{\mathbb{E}[J_{\text{ETC}}(u, \tau)]}{q A} \sim A^{\frac{1-s}{s}}\,u^{\frac{1}{s}}\,\frac{\Gamma(\tau - 1/s)}{\Gamma(\tau)}\left[\frac{1 - u}{u}\frac{\tau - 1/s}{1 - s} - \theta\right]$$
   * Choosing $u^* = \sqrt{\frac{1 - s}{2s\theta}}$ and $\tau^* = \lceil \frac{u^*\theta}{1 - u^*} \rceil$ ($\theta > \frac{2}{s(1-s)}$) keeps expected compiles $\sim \rho^{1/s} = o(C_{\max})$ (Chernoff overflow $\le \exp(-\Omega(C_{\max}))$) and drives relative regret to zero:
     $$\lim_{\rho \to \infty} \frac{\mathbb{E}[J_{\text{oracle}}^{\text{real}} - J_{\text{ETC}}(u^*, \tau^*)]}{\mathbb{E}[J_{\text{oracle}}^{\text{real}}]} = \sqrt{\frac{2(1 - s)}{s^3 \theta}} + O_s(\theta^{-1}) \xrightarrow{\theta \to \infty} 0$$

### Complete Proof
**Part (1a):** Fubini's theorem gives $\mathbb{E}_\mu[J(T)] \le \sup_T J(T)$, followed by Theorems 2.3b and 3.1.

**Part (1b) (Yao Minimax):** Set $\beta = 1/s + \epsilon$ ($\epsilon > 0$), $L = e^{1/\epsilon^2}$, $M_{\max} = L M_0$, $\delta = L^{-1/2} < 1/4$, and draw $M$ independently from truncated Pareto($\beta$) on $[M_0, M_{\max}]$ with density $c_0 \beta m^{-\beta - 1}$ ($c_0 = \frac{M_0^\beta}{1 - L^{-\beta}}$).
* *Step 1 (Martingale Reduction):* For any causal stopping time $\tau_k$, Doob's optional stopping theorem on $N_k(t) - p_k t$ at $\tau_k \wedge m$ plus Fubini yields $\mathbb{E}_M[\mathbb{E}[G_k(\pi, M)]]/q = \mathbb{E}_{\tau_k}[F_{\text{trunc}}(\tau_k)] \le \sup_{t \ge 0} F_{\text{trunc}}(t)$, where $F_{\text{trunc}}(t) = c_0 \int_{\max(t, M_0)}^{M_{\max}} ((m - t)p_k - \theta)\beta m^{-\beta - 1}\,dm$ for $t \le M_{\max}$ (and $0$ for $t > M_{\max}$). *(On-entry trigger shifts $\theta \mapsto \theta - 1$, negligible as $\theta \to \infty$.)*
* *Step 2 (Oracle Bounds):* Taking $M_0 = \theta K^{1 - s/2}$ and $K^{s/4} \ge L$ keeps every $M \in [M_0, M_{\max}]$ strictly interior. Jensen gives $\mathbb{E}_M[\mathbb{E}[J_{\text{oracle}}^{\text{real}}(M)]]/q \ge \frac{1}{2}\frac{s}{1-s}\theta \rho_0^{1/s} c_0 \beta M_0^{-\beta} \frac{1 - L^{-\epsilon}}{\epsilon}$, while splitting at $k_1 = \lfloor (2A/\theta)^{1/s} \rfloor$ and applying Poisson Chernoff ($\mathbb{P}(X_\mu \ge m_\theta) \le (0.85)^{m_\theta}$ for $\mu < \theta/2$, $\theta \ge \max(20, 2/s)$) yields uniform upper bound $C'_s \theta \rho(M)^{1/s}$.
* *Step 3 (Three Bands):*
  * **Band 1** ($p_k \ge \frac{\beta - 1}{\beta}\frac{\theta}{M_0}$): Bounding gain by $\mathbb{E}_M[M p_k]$ gives ratio $\le \frac{2}{s(\beta - 1)}(\frac{\beta}{\beta - 1})^{1/s - 1}\frac{\epsilon}{1 - e^{-1/\epsilon}} \to 0$.
  * **Band 2** ($\frac{\theta}{2\delta M_{\max}} \le p_k < \frac{\beta - 1}{\beta}\frac{\theta}{M_0}$): Untruncated counterparts satisfy $\sup_{t > 0} F_{\text{untrunc}}(t)/O_{k,\text{untrunc}} = \beta^{-\beta}$ exactly. Any positive maximizer $t_k^*$ of $F_{\text{trunc}}$ lies in $(M_0, M_{\max})$ with $x^* = t_k^*/M_{\max} \le x_0 = (\beta + 1)^{-1/\beta} < \frac{\beta}{\beta + 1}$ (since $(\beta - 1)\ln(1 + 1/\beta) < 1 - 1/\beta < \ln \beta$ for $\beta > 1$) and $t_k^* p_k \ge \beta\theta$, ensuring $(m - t_k^*)p_k - \theta > 0$ for all $m \ge M_{\max}$. Hence $F_{\text{trunc}}(t_k^*) \le F_{\text{untrunc}}(t_k^*) \le \beta^{-\beta} O_{k,\text{untrunc}}$. Since $\frac{O_{k,\text{untrunc}} - O_{k,\text{trunc}}}{O_{k,\text{untrunc}}} \le \beta(2\delta)^{\beta - 1} \to 0$, Band 2's share is $\le \frac{\beta^{-\beta}}{1 - \beta(2\delta)^{\beta - 1}} \to s^{1/s}$.
  * **Band 3** ($p_k < \frac{\theta}{2\delta M_{\max}}$): On $\{M > \delta M_{\max}\}$ share is $O_s((e^{1/(2\epsilon)} + 1)^{-1}) \to 0$; on $\{M \le \delta M_{\max}\}$ every key has $\mu_k < \theta/2$, bounded by $O_s((0.85)^{m_\theta}) \to 0$.
  Choosing small $\epsilon$, then large $\theta$, then large $K$ makes total algorithmic share $\le s^{1/s} + \delta_0$, giving $M^* \in [M_0, M_{\max}]$ via expectation.

**Part (2) (ETC):** Gamma posterior follows by Bayes' rule; independent Poisson increments plus Theorem 3.1's Euler-Maclaurin bridge yield the Mellin gain and Chernoff cache bound. Setting $\tau = \frac{u\theta}{1 - u} + \delta$ ($\delta \in [0, 1)$) cancels $\delta$ identically, leaving relative regret $\frac{u}{s} + \frac{1 - s}{2 s^2 u \theta} + O_s(u^2 + \theta^{-1} + (u\theta)^{-2})$, minimized at $u^* = \sqrt{\frac{1 - s}{2s\theta}}$. $\blacksquare$

---

## 3.3 Theorem 3.3: Heterogeneous $(\Omega_k, q_k)$ & The Exact Price of Global Thresholding

> **Plain-English Intuition (Exact Price of a Global Threshold — Both Weighting Cases Checked):** Real queries and templates vary widely in compile cost $\Omega_k$ and row count $N_k$.
> * If you normalize each rule's threshold by its own cost ratio ($T_k^* = \theta_k/s$, i.e., **cost/work-weighted tiering**), every single law ($s = 1, s = 2, T^* = \theta/s$) stays 100% intact.
> * If instead you force one global hit counter $T$ across all rules (like HotSpot's `-XX:CompileThreshold=10000`), even the best global threshold $T_{\text{global}}^* = \mathbb{E}[\Omega]/(s\mathbb{E}[q])$ pays a strictly positive $q$-weighted Jensen / AM-GM regret penalty:
>   * $100\times$ LogUniform spread in compile cost $\Omega_k$ (constant $q_k$, so $\mathbb{E}_q = \mathbb{E}$) at $s = 1$: unweighted $\ln(\text{AM}/\text{GM}) = \ln\!\left(\frac{99/\ln 100}{10}\right) = \mathbf{+76.5\%}$ extra regret.
>   * $100\times$ LogUniform spread in rule size $N_k$ (constant $\Omega$, so $q_k \propto N_k$ and $\theta_k \propto 1/N_k$): $q$-weighted $\ln(\text{AM}_q/\text{GM}_q) = \mathbf{+58.4\%}$ at $s = 1$, and $\mathbf{+64.1\%}$ at $s = 1.25$ (`+63.5%` on the finite $K = 20{,}000$ draw in Suite `m1c`, where Xeon measured **`+75.8%`**!).

Suppose $(\Omega_k, q_k)$ are identically distributed across ranks $k$ (**independent of rank $k$**), with $\theta_k \equiv \Omega_k/q_k \in [\theta_{\min}, \theta_{\max}] \subset (0, \infty)$ and $0 < \mathbb{E}[q] < \infty$. Define $\bar{\theta}_q \equiv \frac{\mathbb{E}[\Omega]}{\mathbb{E}[q]}$ and $\mathbb{E}_q[h(\theta)] \equiv \frac{\mathbb{E}[q\,h(\theta)]}{\mathbb{E}[q]}$. *(Scope: if $(\Omega_k, q_k)$ correlates with rank $k$, $T_{\text{global}}^*$ shifts toward the conditional distribution near the cutoff rank $k \approx (s\rho)^{1/s}$.)*

### Statement
Under Joint Interior Scaling ($A/\theta_{\max} \to \infty$, $(A/\theta_{\min})^{1/s}/K_{\text{eff}} \to 0$):
1. **Cost-Normalized Tiering Invariance:** $T_k = \beta\theta_k/s$ yields $\mathbb{E}[\operatorname{Regret}_{\text{norm}}(\beta)]/A^{1/s} = g_s(\beta)\mathbb{E}[q\,\theta^{1 - 1/s}] + O_{s,\underline{\beta},\bar{\beta}}(A^{-1/s})$—preserving $T_k^* = \theta_k/s$, the $s = 1$ ceiling, and the $s = 2$ flip identically.
2. **Optimal Global Threshold:** $T_{\text{global}}^* = \dfrac{\bar{\theta}_q}{s} = \dfrac{1}{s}\cdot\dfrac{\mathbb{E}[\Omega]}{\mathbb{E}[q]}$.
3. **Exact Price of Global Thresholding (Jensen / AM-GM Penalty):**
   $$\lim_{A \to \infty} \frac{\mathbb{E}[\operatorname{Regret}_{\text{global}}^*] - \mathbb{E}[\operatorname{Regret}_{\text{norm}}^*]}{\mathbb{E}[\operatorname{Regret}_{\text{norm}}^*]} = \begin{cases} \dfrac{s^{1/s}}{s^{1/s} - 1}\left(\dfrac{\bar{\theta}_q^{1 - 1/s}}{\mathbb{E}_q[\theta^{1 - 1/s}]} - 1\right) > 0, & s \ne 1 \\ \ln\!\left(\dfrac{\operatorname{AM}_q(\theta)}{\operatorname{GM}_q(\theta)}\right) > 0, & s = 1 \end{cases}$$

**Proof.** Compact $[\theta_{\min}, \theta_{\max}]$ makes $C_{\max}$ non-binding on every sample path for large $A$, permitting additive decoupling and linearity of expectation. Differentiating $L(T) = \mathbb{E}[q\,\theta^{1 - 1/s} g_s(sT/\theta)]$ cancels all powers of $s$ and $\theta$, giving $L'(T) = T^{-1/s}(\mathbb{E}[q] - \mathbb{E}[\Omega]/(sT)) = 0 \iff T_{\text{global}}^* = \bar{\theta}_q/s$. Substituting back and applying strict Jensen's inequality gives Part (3). $\blacksquare$

---

## 3.4 Theorem 3.4: Multi-Tier JIT Decoupling & The Tier-Collapse Criterion

> **Plain-English Intuition (Why Java Needs C1 While Rust + Cranelift Skips It):** In an $L$-tier ladder ($0 \to 1 \to \cdots \to L$), each step has incremental break-even $\theta_m = \Omega_m/(N(c_{m-1} - c_m))$. If $\theta_1 < \cdots < \theta_L$, every tier decouples to $T_m^* \approx \theta_m/s$. If an intermediate profile-independent tier violates $\theta_m < \theta_{m+1}$, its optimal window collapses to **zero** ($T_m^* = T_{m+1}^*$) and deleting it strictly increases net gain.

Consider progressive tiers $0 \to 1 \to \cdots \to L$ ($c_0 > c_1 > \cdots > c_L > 0$, $q_m \equiv N(c_{m-1} - c_m) > 0$, $\Omega_m > 0$, $\theta_m \equiv \Omega_m/q_m$) with monotonic thresholds $0 \le T_1 \le \cdots \le T_L$.

### Statement
1. **Exact Additive Decoupling:** $G_k(T_1, \ldots, T_L) = \sum_{m=1}^L \mathbf{1}_{\{R_k > T_m\}}[(R_k - T_m)q_m - \Omega_m]$.
2. **Pareto-Ordered Thresholds:** If $\theta_1 < \cdots < \theta_L$, under Joint Interior Scaling $T_m^* \sim \frac{\theta_m}{s}$ independently.
3. **Tier-Collapse Criterion (*Profile-Independent Ladders*):** *(Assumes skipping Tier $m$ does not degrade $c_{m+1}$ or $\Omega_{m+1}$—exact for non-speculative ladders; speculative PGO tiers like C1$\to$C2 can still earn value from type profiling.)* Whenever $\theta_m \ge \theta_{m+1}$ in the progressive continuous model ($\rho_m > \rho_*(s)$), every constrained optimum forces $T_m^* = T_{m+1}^*$ (zero window for Tier $m$), and deleting Tier $m$ strictly increases gain by at least $N(T_m^*)\Omega_m > 0$.
4. **Multi-Tier Invariance of the $s = 1$ Ceiling:** For $0 < s < 1$, progressive $L$-tiering captures fraction $s^{1/s}$ of the progressive $L$-tier oracle on every transition (hence incurs relative regret $\ge 1 - s^{1/s}$ against any direct-jump oracle).

**Proof.** (1) Summation by parts on $R_k c_0 - [T_1 c_0 + \sum_{m=1}^{r-1}(T_{m+1} - T_m)c_m + (R_k - T_r)c_r]$. (2) Theorem 2.3b preserves strict ordering. (3) Valley-safe proof: $\theta_{m+1} \le \theta_m$ gives monotone dominance $J^{(m)}(T)/q_m \le J^{(m+1)}(T)/q_{m+1}$, so collapsed $(T_m^{\text{unc}}, T_m^{\text{unc}})$ has strictly positive sum, while root ordering gives $T_{m+1}^{\text{unc}} \le T_m^{\text{unc}} < T_0(m + 1) < T_-(m + 1) < A$ (where $T_0(m + 1)$ is the unique zero of $J^{(m+1)}$ on $(T_{m+1}^{\text{unc}}, T_-(m + 1))$). For any $T_{\min} \le T_m < T_{m+1} \le A$: if $T_m \ge T_0(m + 1)$, both terms are $\le 0$ (beaten by collapsed witness); if $T_m < T_m^{\text{unc}}$, raising $T_m$ increases $J^{(m)}$; if $T_m^{\text{unc}} \le T_m < T_0(m + 1)$, setting $T_{m+1} := T_m$ strictly increases $J^{(m+1)}$. Thus $T_m^* = T_{m+1}^*$, and skipping Tier $m$ saves $N(T_m^*)\Omega_m > 0$. (4) Direct from Part (1) and Theorem 2.3a. $\blacksquare$

---

# PART IV: Constrained Offline Hybrid Partitioning (Topic 1 — Complete Proofs)

> **Plain-English Intuition (Offline Constrained Partitioning):** Given an offline profile of a heterogeneous app with a hard RAM budget $M_{\text{budget}}$ and tail SLA $\tau_{\max}$, separate **Aggregate CPU Work** (throughput capacity), **Request Latency** (SLAs), and **Batch Makespan**; pin DRAM- or serial-latency-bound regions in AOT; solve the exact **0-1 QKP** (not greedy ratio sorting); control 3-way+ residuals via Proposition 1.0's $2\varepsilon_3$ gap; guarantee SLAs under arbitrary correlation via Proposition 1.1's union bound; and recover **LFU** exactly under homogeneous costs (Theorem 1.2).

## 4.1 Three Performance Objectives & Qualified Hardware Roofline Floor

1. **Objective 1 (Aggregate CPU Work — Throughput Capacity):** $W(j, \mathbf{x}) = W_{\text{AOT}} - G^{\text{work}}(\mathbf{x}, j)$ ($\alpha = 1$). Minimizing $W$ maximizes sustainable throughput capacity $P/\bar{W}_{\text{req}}$ on a CPU-saturated $P$-core server.
2. **Objective 2 (Single-Request Critical-Path Latency — Tail SLAs):** $L_r(\mathbf{x}, j) = L_{r,\text{fixed}} + L_{r,\text{queue}}(\mathbf{x}, j) + \sum_{i \in P_r} L_{r,i}(x_i, j)$.
3. **Objective 3 (Parallel Batch Makespan on $P$ Cores):** Work-span lower bound and Brent's (1974) upper bound:
   $$\max\!\left(\frac{W(j, \mathbf{x})}{P},\; T_{\text{crit}}(j, \mathbf{x})\right) \le T_{\text{makespan}}(j, \mathbf{x}) \le \frac{W(j, \mathbf{x}) - T_{\text{crit}}(j, \mathbf{x})}{P} + T_{\text{crit}}(j, \mathbf{x})$$
4. **Qualified Hardware Roofline Lower Bound:** $c_i \ge \max\!\left(\frac{b_i}{B_{\text{DRAM}}}, \frac{L_i^{\text{serial}}}{f_{\text{clk}}}, \frac{I_i}{\text{IPC}_i^{\max}\cdot f_{\text{clk}}}\right)$.

## 4.2 Master Constrained Program, Propositions 1.0 & 1.1, and Theorem 1.2

Maximize $\tilde{G}(\mathbf{x}, j) = \sum_{i=1}^K x_i G_i(j) + \sum_{1 \le i < k \le K} x_i x_k \Gamma_{ik}(j)$ over $\mathcal{F}(j) \subseteq \{0, 1\}^K$ subject to memory budget $\mathbb{I}(\sum_i x_i > 0)M_0(j) + \sum_i x_i m_i(j) \le M_{\text{budget}}$ ($M_{\text{rem}}(j) \equiv M_{\text{budget}} - M_0(j)$) and tail SLAs $Q_{1-\delta}(L_r(\mathbf{x}, j)) \le \tau_{\max}^{(r)}$ ($Q_p(Z) \equiv \inf\{z \in \mathbb{R} : \mathbb{P}(Z \le z) \ge p\}$), where $G(\mathbf{x}, j) = \tilde{G}(\mathbf{x}, j) + \mathcal{R}_{\ge 3}(\mathbf{x}, j)$ and $G_i(j) = (R_i - T_i)N_i \Delta c_i(j) - \Omega_i(j)$. *(Fortet–Glover exact linearization replaces $x_i x_k$ with $y_{ik} \in \{0, 1\}$, $y_{ik} \le x_i$, $y_{ik} \le x_k$, $y_{ik} \ge x_i + x_k - 1$.)*

* **Proposition 1.0 (Truncated QKP Perturbation & Exact Recovery):** If $\sup_{\mathbf{x} \in \mathcal{F}(j)} |\mathcal{R}_{\ge 3}(\mathbf{x}, j)| \le \varepsilon_3$, then (1) $0 \le G(\mathbf{x}^*, j) - G(\tilde{\mathbf{x}}^*, j) \le 2\varepsilon_3$, and (2) unique margin $\Delta_{\text{gap}} > 2\varepsilon_3$ implies $\tilde{\mathbf{x}}^* = \mathbf{x}^*$. *(Proof: $G(\mathbf{x}^*) \le \tilde{G}(\mathbf{x}^*) + \varepsilon_3 \le \tilde{G}(\tilde{\mathbf{x}}^*) + \varepsilon_3 \le G(\tilde{\mathbf{x}}^*) + 2\varepsilon_3$; $G(\tilde{\mathbf{x}}^*) - G(\mathbf{x}) \ge \Delta_{\text{gap}} - 2\varepsilon_3 > 0$.)* $\blacksquare$
* **Proposition 1.1 (Correlation-Safe Sufficient SLA Condition):** For any $\delta_{r,0} + \sum_{i \in P_r} \delta_{r,i} \le \delta$, $Q_{1-\delta_{r,0}}(L_{r,\text{fixed}} + L_{r,\text{queue}}(\mathbf{x}, j)) + \sum_{i \in P_r} [(1 - x_i)Q_{1-\delta_{r,i}}(L_{r,i}^{\text{AOT}}) + x_i Q_{1-\delta_{r,i}}(L_{r,i}^{\text{JIT}}(j))] \le \tau_{\max}^{(r)}$ guarantees $Q_{1-\delta}(L_r(\mathbf{x}, j)) \le \tau_{\max}^{(r)}$ under arbitrary dependence *(replace queue quantile with conservative $\bar{q}_{r,0}(j)$ or piecewise-linear envelope for linear ILP). (Proof: CDF right-continuity + Boole's union bound.)* $\blacksquare$
* **Theorem 1.2 (Homogeneous LFU Optimality):** Under separability, non-binding SLA differentials, and homogeneous $(m_i, N_i, \Delta c_i, \Omega_i, T_i)$ with $C_{\max} = \lfloor M_{\text{rem}}(j)/\bar{m} \rfloor$, selecting the top $\min(C_{\max}, |\{i : G_i > 0\}|)$ regions by descending $R_i$ is globally optimal. *(Proof: direct exchange argument.)* $\blacksquare$

*(Offline Solver Portfolio: Separable page-quantized DP runs exact in $O(K_+ \lfloor M_{\text{rem}}/P_{\text{page}} \rfloor)$ time; continuous capacities use Branch-and-Bound or Lawler 1979 $O(K_+ \log(1/\epsilon) + \epsilon^{-4})$ / Kellerer–Pferschy 2004 $O(K_+ \log(1/\epsilon) + \epsilon^{-3}\log^2(1/\epsilon))$ FPTAS; non-separable QKP uses linearized ILP without pre-filtering $G_i \le 0$ when $\Gamma_{ik} > 0$.)*

---

# PART V: Operational Controller, Formal Verification & Canonical Xeon Silicon Validation (v8.3)

## 5.1 Policy Class 2: Zero-Prior Adaptive Controller (Algorithm 1)

In live services where $(s, \theta_k, R_{C_{\max}+1})$ are unknown a priori, **Algorithm 1** estimates $\hat{\theta}_{k,t} = \hat{\Omega}_{k,t}/\hat{q}_{k,t}$ online from timed compiles and AOT/JIT samples, tracks $\hat{s}_t$, $R_u$, and $\hat{R}_{C_{\max}+1}$ via a 1/16-subsampled 512-slot Space-Saving sketch, updates:
$$\hat{T}_{k,t} = \max\!\left(\left\lceil \lambda_{\text{asy}}^*(\hat{s}_t, R_u) \cdot \frac{\hat{\theta}_{k,t}}{\hat{s}_t} \right\rceil,\; \left\lfloor \frac{1}{\hat{s}_t} \right\rfloor,\; \hat{R}_{C_{\max}+1}\right)$$
(enforcing Theorem 3.1(1)'s Cold-Tail Stability Floor $\lfloor 1/\hat{s}_t \rfloor > 1/\hat{s}_t - 1$), and enforces $C_{\max}$ operationally via LFU replacement.

---

## 5.2 Complete Formal, Symbolic & Monte Carlo Verification Ledger

| Verification Track | Scope Covered | Result | Scope / Honesty Note |
| :--- | :--- | :--- | :--- |
| **Z3 SMT (`nlsat`, Phases 1–3)** | Break-even, Fortet–Glover, Prop 1.0, Prop 1.1, Greedy counterexample, Thm 1.2 (LFU), Layer 3, Lem 2.1(1–3), Cor 2.3c, Thm 2.2, Thm 2.3a/b, Lem 2.3 $B_2$, Thm 2.4 ($s = 2$ flip) | **35 / 35 UNSAT (Proved)** | Mechanizes algebraic, convexity, derivative & sign-flip cores; asymptotic remainders checked via SymPy/C. |
| **SymPy + C (`gcc -O2`) + Java 17** | Exact symbolic series, Euler–Maclaurin integrals, 3rd-order residuals ($> 20\times$ tighter), discrete vs. continuous bounds | **100% PASS** | Executed live with exit code 0. |
| **Lean 4 / Mathlib 4 Scripts** | `Phase1.lean`, `Phase2.lean`, `Phase3.lean` (zero `sorry`s) | **Provided (pending local build)** | Run `lake build` against Mathlib 4 before claiming "Lean-verified" in a published PDF. |
| **`verify_v8.py` (NumPy 2.1.3)** | **All 5 v8.2 Extensions:** Thm 1.0/Cor 1.1 (`2.78e-16`), Thm 3.1 Mellin + Monte Carlo (`z = 0.99`) + $\theta = 1, 2$ stability floors, Thm 3.2 Yao global-clock + ETC (`22.00%` vs `77.34%` static), Thm 3.3 AM-GM (`0.01%–1.15%`), Thm 3.4 Tier Collapse `(112, 112)` | **5 / 5 Suites PASS** | Carries the exact quantitative verification of Theorem 3.1(4) and Theorem 3.4. |

---

## 5.3 Canonical Zero-Throttle Xeon Platinum 8481C Silicon Validation (`m1_xeon_v82.json`)

**Hardware & Hygiene Provenance:**
* **CPU:** `Intel(R) Xeon(R) Platinum 8481C` (Sapphire Rapids), Linux x86-64, pinned to Core 0 (`taskset -c 0`).
* **Binary:** `m1_phase_transitions_v2` (`rustc 1.100.1 -C target-cpu=native`, `cranelift-jit 0.116.1`, `SharedJitSession`), `--suite all --rounds 3`.
* **Zero Throttling Confirmed:** `cgroup_throttled_delta = (0, 0 us)` (0 throttled periods, 0 $\mu$s throttled; sustained 5-round burn spread `0.6%`, `cpu/wall = 1.000`).
* **Memory & Parity:** Peak RSS (`VmHWM`) = `175.96 MB`; **100% output parity (`rel_err <= 1e-10`)** across all 5 suites.

### Suite 1 (`sphi`): Theorem 1.0 $S(\phi)$ Peak & Retrograde Collapse ($< 1.00\times$)
*16-op Calibration (pre-warmed, interleaved L1I):* `B = 38 rows`, $\Omega = 141.5\,\mu\text{s}$, `AOT = 1.30 us`, `JIT = 0.10 us`, $q = 1.19\,\mu\text{s}$, $\theta = 118.60$, $S_{\text{kern}} = 12.53\times$.

| Skew $s$ | Peak Measured $S(\phi^*)$ ($T, \phi$, compiles) | Blind Thm 1.0 Pred | Pure Eager $S_{\text{eager}}(1.0)$ (compiles) | Blind Eager Pred | Eager Err% |
| ---: | :--- | ---: | :--- | ---: | ---: |
| `0.50` | **`1.016x`** (`T=720`, $\phi=0.043$, 24 comp)* | `1.013x` (`0.25%`) | **`0.632x`** (10,000 comp; `T=24` hits `0.510x`) | `0.616x` | `2.66%` |
| `1.00` | **`1.465x`** (`T=117`, $\phi=0.601$, 201 comp) | `1.575x` (`7.04%`) | **`0.220x`** (10,000 comp — $4.5\times$ slower!) | `0.209x` | `5.30%` |
| `1.50` | **`4.000x`** (`T=76`, $\phi=0.944$, 133 comp) | `4.789x` (`16.49%`)* | **`0.655x`** (3,831 comp) | `0.692x` | `5.44%` |

*\*Residual notes:* (1) At $s = 1.50$, the ~15–20 ns/call outer dispatch loop (`hits[idx] += 1` + indirect jump across 133 compiled functions) represents ~15% of the 100 ns JIT call time. (2) At $s = 0.50$ ($\rho = 30$), the theoretical curve between `T = 720` (`1.013x`) and `T = 240` (`1.029x`) is nearly flat (`1.6%` apart), so compiling 218 rules at `T = 240` incurs slightly higher live dispatch/L1I overhead than 24 rules at `T = 720`, shifting the flat empirical peak left by one grid step. Everywhere else—including the exact $s = 1.0, 1.5$ peak locations and all retrograde collapse endpoints—the blind closed-form law tracks silicon within `0.25%–7.04%`.

### Suite 2 (`m1a`): Theorem 2.3b ($s = 1$ Cliff), Zero-Prior Algorithm 1 & Theorem 3.2 (ETC Breakthrough)
*Catalog $K = 20{,}000$ rules, strictly interior ($\eta \le 0.080 \ll 1$), zero thermal inversion:*

| Skew $s$ | $M$ | $\rho$ | AOT (ms) | Orc (ms) | Form (ms) | Alg1 (ms) | **ETC (ms)** | Asy $1 - s^{1/s}$ | Finite-$\rho$ Pred | Form Rel-Reg | Alg1 Rel-Reg | **ETC Rel-Reg** |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `0.00` | `1,180,000` | `0.5` | `1,882.3` | `1,888.4` | `1,922.0` | `1,936.6` | — | — | — | `N/A (0c)` | `N/A (0c)` | — |
| `0.50` | `1,334,980` | `40.0` | `2,084.6` | `1,877.7` | `2,098.9` | `2,120.1` | **`1,958.5`** | `75.0%` | `77.7%` | `106.88%*` | `117.14%*` | **`39.01%` (`2.74×` cut)** |
| `0.70` | `738,568` | `100.0` | `1,145.3` | `926.7` | `1,083.0` | `1,087.0` | **`963.6`** | `39.9%` | `47.7%` | `71.52%` | `73.33%` | **`16.87%` (`4.24×` cut)** |
| `0.85` | `553,737` | `200.0` | `858.8` | `588.5` | `702.0` | `698.8` | **`618.7`** | `17.4%` | `30.0%` | `42.01%` | `40.83%` | **`11.17%` (`3.76×` cut)** |
| `1.00` | `621,244` | `499.8` | `910.3` | `485.8` | `599.4` | `595.8` | — | `0.0%` | `17.2%` | `26.77%` | `25.92%` | — |
| `1.25` | `607,269` | `1,202.3` | `827.2` | `255.5` | `316.7` | `320.2` | — | `0.0%` | `7.0%` | `10.71%` | `11.32%` | — |
| `1.50` | `768,180` | `2,492.9` | `998.8` | `175.7` | `216.5` | `223.5` | — | `0.0%` | `2.9%` | `4.96%` | `5.81%` | — |
| `2.00` | `1,560,134` | `7,997.2` | `1,943.2` | `226.5` | `241.0` | `238.7` | — | `0.0%` | `0.57%` | `0.85%` | `0.71%` | — |

*\*Footnotes on `m1a`:* (1) *Why static `FormRel%` exceeds 100% at $s = 0.50$ (`2,098.87 ms` vs. `2,084.64 ms` AOT):* `75.0%` ($1 - 0.5^2$) is the $\rho \to \infty$ asymptote; at moderate $\rho = 40$, the finite-$\rho$ discrete theoretical regret is already `77.7%` of the `206.9 ms` oracle gain (~161 ms), and the remaining ~60 ms (~45 ns/call over `1.335M` calls) of live hit-counter + dispatch overhead across 20k rules pushes static thresholding slightly past Pure AOT—making Known-Horizon ETC's drop to `1,958.45 ms` (`39.01%`) an even sharper contrast. (2) *Why `Alg1` slightly beats `Formula` at $s = 0.85, 1.00, 2.00$ (`40.83%` vs `42.01%`, `25.92%` vs `26.77%`, `0.71%` vs `0.85%`):* `Alg1` adapts online to live `theta_live` (capturing live dispatch/cache timing rather than 50-rule held-out `theta_cal`), within ~0.5% 3-round median variance.

### Suite 3 (`m1b`): Theorem 2.4 $s = 2$ Misspecification-Asymmetry Flip (64-Op High-SNR)
*64-op Calibration:* `B = 18 rows`, $\Omega = 272.4\,\mu\text{s}$, `AOT = 2.23 us`, `JIT = 0.19 us`, $q = 2.04\,\mu\text{s}$, $\theta = 133.55$, $S_{\text{kern}} = 11.67\times$.  
*Exact `CmpReg` formula logged in JSON:* `CmpReg = (compile_ns_pol - compile_ns_orc) + (aot_calls_pol - aot_calls_orc) * q_cal_ns`.

| Skew $s$ | $r = 10\times$ (`0.10` vs. `10.0`) `CmpReg` (ms) | Measured `CmpReg` Ratio | Realized-$\beta$ Pred (Thm 2.4) | Asymptotic $\rho \to \infty$ ($r = 10$) | `CmpReg` Err vs. Realized Pred | Measured Raw `E2EReg` Ratio |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| `0.80` | `2,826.32` vs. `533.51` | **`5.298x`** (eager worse) | `5.460x` | `5.601x` | `-3.0%` | `3.581x` |
| `1.25` | `646.08` vs. `336.78` | **`1.918x`** (eager worse) | `1.953x` | `2.009x` | `-1.8%` | `1.337x` |
| `2.00` | `77.78` vs. `80.95` *(at `2×`: `1.036x`; `5×`: `1.029x`)* | **`0.961x`** (symmetric) | `0.968x` | `1.000x` | `-0.7%` | `0.701x*` |
| `2.50` | `19.38` vs. `22.39` | **`0.866x` (FLIPPED)** | `0.836x` | `0.803x` | `+3.6%` | `0.597x` (`12.18` vs. `20.40 ms`)* |

*\*Why raw `E2EReg` (`0.701x` at $s = 2.00$, `0.597x` at $s = 2.50$) sits ~27–31% below `CmpReg` (`0.961x`, `0.866x`):* Calibration measures `q_cal = 2.04 us` in a hot-cache loop over 50 rules, whereas in the shuffled 50,000-rule trace each AOT warmup call touches a much larger instruction/data footprint (`q_live > q_cal`). Because conservative runs ($\beta = 10.0$) execute far more AOT calls than the oracle (`aot_calls_pol - aot_calls_orc > 0`, adding `+20.0 ms` above `CmpReg` at $s = 2.00$), while eager runs ($\beta = 0.10$) compile more rules and execute fewer AOT calls than the oracle (`aot_calls_pol - aot_calls_orc < 0`, subtracting `-7.0 ms` relative to `CmpReg`), the single offset `(aot_calls_pol - aot_calls_orc) * (q_live - q_cal)` pushes raw `E2EReg` upward on conservative runs and downward on eager runs across every skew (`3.58x` vs `5.30x` at $s = 0.80$, `1.34x` vs `1.92x` at $s = 1.25$, `0.70x` vs `0.96x` at $s = 2.00$, and `0.60x` vs `0.87x` at $s = 2.50$).

### Suite 4 (`m1b_pois` — Qualitative Silicon Check) & Suite 5 (`m1c` — Theorem 3.3 Penalty)
* **Suite 4 (`m1b_pois` — True Poissonized $s = 2.00$, 12 seeds, `cal_theta = 19.35`, `live_theta = 22.1`):** Measured $r = 5\times$ (`T=2` vs. `T=48`) ratios are `0.984x` (E2E: `48.47` vs. `49.23 ms`) and `0.985x` (`CmpReg`: `46.84` vs. `47.54 ms`). Because live per-compile cost drifted from `260.0 us` calibrated to `286.8–306.3 us` live (`theta_live = 22.1`), shifting the discrete Mellin prediction from `0.862x` (`cal_theta`) to `1.043x` (`live_theta`), we treat `m1b_pois` strictly as a **qualitative silicon check** (directionally $< 1.000\times$ within calibration drift), while `verify_v8.py` (exact Mellin + Monte Carlo `z = 0.99`) carries the quantitative verification of Theorem 3.1(4).
* **Suite 5 (`m1c` — Theorem 3.3 `LogUniform[32, 3200]`, $K = 20{,}000$, $s = 1.25$, $M = 40{,}027$):**
  * Pure AOT: `623.86 ms`; Offline Oracle: `183.55 ms` (`323 comp`).
  * Optimal Global Threshold ($T_{\text{global}}^* = 5$): `257.29 ms` (`399 comp`, **`16.75%`** rel regret).
  * Cost-Normalized Work-Weighted ($W = 3{,}605$ rows): **`225.49 ms`** (`369 comp`, **`9.52%`** rel regret).
  * **Price of Global Thresholding:** Measured **`+75.8%`** vs. Theorem 3.3's **`+64.1%`** exact continuous `LogUniform[32, 3200]` prediction (`+63.5%` evaluated on the exact finite $K = 20{,}000$ sample draw).

---

## 5.4 Companion Production Engine Anchors (Same Canonical Xeon 8481C Host)

* **Apache DataFusion 56.0 (`WholeStageJitRule`, TPC-H SF=1, Float64):** Q1 in-memory **`2.65x`** (`115.06 -> 43.37 ms`), Q1 Parquet **`1.61x`** (`151.78 -> 94.33 ms`, `+0.1 MB` RSS), matching Theorem 1.0's $(1 - p)$ Parquet decode dilution within `7%`; honestly loses Q6 (`1.9%` sel.) to Polars SIMD and Q12 to DuckDB's unfused hash join.
* **Forked MiniJinja 3.1 (`--features jit`):** `525/525` unmodified upstream tests pass (`T=16` & `T=1`); 50k-row HTML **`2.47x`** (`27.69 -> 11.21 ms`); B5 hyperbola ($N \times R \approx 2{,}424$: `50x50 = 1.00x`, `100x25 = 0.98x`); B3 LFU-256 (`256` compiles, `0` evictions, `-42.7%` RSS, `8,742 req/s = 1.84x` over Stock vs. FIFO thrashing at `1,574` compiles).
* **Roofline Floors & Edge Ownership:** Run 17 Audio DSP (140-cycle serial FP floor $\implies$ `1.01x–1.06x`); Run 22 DRAM wall (`15.2 GB/s`); Run 21 C2 speculative devirtualization (`6.17 us` vs. `70x–99x` deopt cliffs); 8-way SQLite WAL Web Stack (`Rust -> Java` beats `Java -> Rust` by `+35.6%–40.5%` RPS and `2.3x–4.0x` P99).

---

## 5.5 Final Launch Checklist (Stop Iterating — Ship!)

| Deliverable | Status | Next Action |
| :--- | :--- | :--- |
| **Theory & Proofs (`v8.3` Final Locked)** | **LOCKED** | Zero remaining math or referee issues — do not add new versions |
| **Formal & Numerical Verification** | **DONE** | 35/35 Z3 SMT UNSAT, SymPy/C/Java, 5/5 `verify_v8.py` PASS *(Lean 4 scripts provided pending local `lake build`)* |
| **Canonical Xeon 8481C Silicon Data** | **DONE** | All 5 suites in `results/m1_xeon_v82.json` (`cgroup_throttled_delta = (0, 0 us)`) |
| **4 Camera-Ready Vector Charts** | **READY** | Run `python3 plot_v82_figures.py results/m1_xeon_v82.json --outdir figures_v82` |
| **Option B (12-Page arXiv / Conference LaTeX PDF)** | **NEXT** | Export Parts I–III + Part V (with Part IV in Appendix, compact remarks) to `main.tex` |
| **Option A (Engineering Blog + `aot-jit-planner`)** | **NEXT** | Reuse Part 0 intuition boxes + 4 Xeon charts for HN / r/systems / r/Compilers |
